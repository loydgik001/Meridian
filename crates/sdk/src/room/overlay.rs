//! Carry Meridian room connections over a plugin's loopback TCP/UDP bridge.
//! The bridge supplies peer identity and transport routes, the room authenticates
//! players, and a per-connection token associates UDP return paths with TCP.
use super::{LinkConnection, MAX_PEERS};
use crate::{Link, LinkRoute, Packet, Result};
use ring::rand::{SecureRandom, SystemRandom};
use std::{
    collections::HashMap,
    io,
    net::{Ipv4Addr, SocketAddr},
    rc::Rc,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{
        TcpListener, TcpStream, UdpSocket,
        tcp::{ReadHalf, WriteHalf},
    },
    sync::{mpsc, oneshot, watch},
    task::JoinSet,
    time::{Instant, MissedTickBehavior, interval, timeout},
};

const WAIT: Duration = Duration::from_secs(15);
type Token = [u8; 16];
// A 1280-byte overlay MTU minus the IPv4 and UDP headers and the link token.
const UDP_PAYLOAD: usize = 1280 - 20 - 8 - size_of::<Token>();
// Stop using a learned return address before the bridge's 90 s UDP idle timeout.
const UDP_RETURN_WINDOW: Duration = Duration::from_secs(60);

pub use crate::forwarding::loopback_sockets as sockets;

fn greeting(key: Token, lan: bool) -> [u8; 21] {
    let mut hello = [0; 21];
    hello[..4].copy_from_slice(b"MRD1");
    hello[4] = u8::from(lan);
    hello[5..].copy_from_slice(&key);
    hello
}

async fn accept(mut socket: TcpStream, key: Token, lan: bool) -> Result<(TcpStream, Token)> {
    let mut hello = [0; 21];
    socket
        .read_exact(&mut hello)
        .await
        .map_err(|_| "unreachable")?;
    if hello != greeting(key, lan) {
        return Err("invite");
    }
    let mut token = [0; 16];
    SystemRandom::new()
        .fill(&mut token)
        .map_err(|_| "transport")?;
    socket.write_all(&token).await.map_err(|_| "unreachable")?;
    Ok((socket, token))
}

async fn dial(remote: SocketAddr, key: Token, lan: bool) -> Result<(TcpStream, Token)> {
    let mut socket = TcpStream::connect(remote)
        .await
        .map_err(|_| "unreachable")?;
    socket
        .write_all(&greeting(key, lan))
        .await
        .map_err(|_| "unreachable")?;
    let mut token = [0; 16];
    socket
        .read_exact(&mut token)
        .await
        .map_err(|_| "unreachable")?;
    Ok((socket, token))
}

async fn read_frame(socket: &mut ReadHalf<'_>) -> io::Result<Vec<u8>> {
    let len = socket.read_u16().await?;
    let mut frame = vec![0; usize::from(len)];
    socket.read_exact(&mut frame).await?;
    Ok(frame)
}

async fn write_frame(socket: &mut WriteHalf<'_>, frame: &[u8]) -> io::Result<()> {
    let len = u16::try_from(frame.len()).map_err(|_| io::ErrorKind::InvalidInput)?;
    socket.write_u16(len).await?;
    socket.write_all(frame).await
}

async fn relay(
    mut socket: TcpStream,
    token: Token,
    incoming: mpsc::Sender<Vec<u8>>,
    mut outgoing: mpsc::Receiver<Packet>,
    datagrams: mpsc::Sender<(Token, Vec<u8>)>,
) -> Result<()> {
    let _ = socket.set_nodelay(true);
    let (mut reader, mut writer) = socket.split();
    // Read and write independently: cancelling a partial length-prefixed read
    // when an outbound packet arrives would lose the stream boundary.
    let receive = async {
        while let Ok(Ok(frame)) = timeout(WAIT * 3, read_frame(&mut reader)).await {
            if !frame.is_empty() && incoming.send(frame).await.is_err() {
                // The SDK may have queued a rejection before dropping its Link.
                return false;
            }
        }
        true
    };
    let send = async {
        let mut heartbeat = interval(WAIT);
        heartbeat.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            let bytes = tokio::select! {
                _ = heartbeat.tick() => Vec::new(),
                packet = outgoing.recv() => match packet {
                    // Both forwarded UDP messages and virtual IP packets can exceed the overlay MTU.
                    Some(Packet::Datagram(data)) if data.len() > UDP_PAYLOAD => data,
                    Some(Packet::Datagram(data)) => {
                        let _ = datagrams.try_send((token, data));
                        continue;
                    }
                    Some(Packet::Reliable(data)) => data,
                    None => break,
                }
            };
            if !matches!(
                timeout(WAIT, write_frame(&mut writer, &bytes)).await,
                Ok(Ok(()))
            ) {
                break;
            }
        }
    };
    tokio::select! {
        true = receive => (),
        _ = send => (),
    }
    Err("unreachable")
}

struct Route {
    peer: Option<(SocketAddr, Instant)>,
    stream: mpsc::WeakSender<Packet>,
    incoming: mpsc::Sender<Vec<u8>>,
    registration: Option<oneshot::Sender<()>>,
    admitted: Option<oneshot::Receiver<()>>,
}

struct Router {
    socket: UdpSocket,
    lan: bool,
    routes: HashMap<Token, Route>,
    send: mpsc::Sender<(Token, Vec<u8>)>,
    replies: mpsc::Receiver<(Token, Vec<u8>)>,
}

impl Router {
    fn new(socket: UdpSocket, lan: bool) -> Self {
        let (send, replies) = mpsc::channel(128);
        Self {
            socket,
            lan,
            routes: HashMap::new(),
            send,
            replies,
        }
    }

    fn attach(
        &mut self,
        socket: TcpStream,
        token: Token,
        peer: Option<SocketAddr>,
        routes: watch::Receiver<Option<LinkRoute>>,
    ) -> (
        impl Future<Output = Result<LinkConnection>> + use<>,
        impl Future<Output = Result<()>> + use<>,
    ) {
        let (link, incoming, outgoing) = Link::channel(128);
        let lan = self.lan;
        let (registration, registered) = oneshot::channel();
        let (admit, admitted) = oneshot::channel();
        self.routes.insert(
            token,
            Route {
                peer: peer.map(|addr| (addr, Instant::now())),
                stream: link.tx.downgrade(),
                incoming: incoming.clone(),
                registration: lan.then_some(registration),
                admitted: Some(admitted),
            },
        );
        let establish = async move {
            if lan {
                timeout(WAIT, registered)
                    .await
                    .map_err(|_| "unreachable")?
                    .map_err(|_| "unreachable")?;
            }
            Ok(LinkConnection::new(link, routes).on_admitted(admit))
        };
        let transport = relay(socket, token, incoming, outgoing, self.send.clone());
        (establish, transport)
    }

    async fn datagrams(&mut self, guest_token: Option<Token>) -> Result<()> {
        let mut buf = vec![0; 65535];
        let mut probe = interval(WAIT);
        probe.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                // The guest may only listen for broadcasts. Open the bridge's UDP path
                // before admitting the link, then refresh it within the 90 s idle limit.
                _ = probe.tick(), if self.lan && guest_token.is_some() => {
                    let token = guest_token.unwrap();
                    self.socket.send(&token).await.map_err(|_| "unreachable")?;
                    if self.routes[&token].registration.is_some() {
                        probe.reset_after(Duration::from_millis(300));
                    }
                }
                received = self.socket.recv_from(&mut buf) => {
                    let (n, peer) = received.map_err(|_| "transport")?;
                    let Some((token, data)) = buf[..n].split_first_chunk::<16>() else { continue; };
                    if let Some(route) = self.routes.get_mut(token) {
                        if self.lan && data.is_empty() {
                            if guest_token.is_none() && self.socket.send_to(token, peer).await.is_err() {
                                continue;
                            }
                            route.peer = Some((peer, Instant::now()));
                            if let Some(registered) = route.registration.take() {
                                let _ = registered.send(());
                            }
                        } else if data.len() <= UDP_PAYLOAD && game_datagram(self.lan, data) {
                            // UDP cannot carry a room handshake, control frame or rejection.
                            if let Some(admitted) = route.admitted.as_mut() {
                                if admitted.try_recv().is_err() { continue; }
                                route.admitted = None;
                            }
                            // The bridge can reassign the source port after its UDP idle timeout.
                            route.peer = Some((peer, Instant::now()));
                            let _ = route.incoming.try_send(data.to_vec());
                        }
                    }
                }
                Some((token, data)) = self.replies.recv() => {
                    let Some(route) = self.routes.get(&token) else { continue; };
                    if let Some((peer, seen)) = route.peer
                        && (guest_token.is_some() || seen.elapsed() < UDP_RETURN_WINDOW)
                    {
                        let packet = [token.as_slice(), data.as_slice()].concat();
                        let _ = self.socket.send_to(&packet, peer).await;
                    } else if let Some(stream) = route.stream.upgrade() {
                        // A large request may arrive over TCP before the host learns any UDP peer.
                        let _ = stream.try_send(Packet::Reliable(data));
                    }
                }
            }
        }
    }
}

fn game_datagram(lan: bool, data: &[u8]) -> bool {
    if lan {
        data.first().is_some_and(|header| header >> 4 == 4)
    } else {
        data.first() == Some(&crate::forwarding::UDP)
    }
}

/// Resolve each authenticated bridge connection after exchanging the UDP token,
/// before either side starts the SDK room handshake. Run inside the plugin LocalSet.
pub async fn host(
    tcp: TcpListener,
    udp: UdpSocket,
    key: [u8; 16],
    lan: bool,
    connections: mpsc::Sender<(u64, LinkConnection)>,
    identify: impl AsyncFn(&mut TcpStream) -> Result<(u64, watch::Receiver<Option<LinkRoute>>)>
    + 'static,
) -> Result<()> {
    let identify = Rc::new(identify);
    let mut pending = JoinSet::new();
    let mut clients = JoinSet::new();
    let mut router = Router::new(udp, lan);
    loop {
        tokio::select! {
            result = router.datagrams(None) => return result,
            result = tcp.accept(), if pending.len() + clients.len() < MAX_PEERS * 2 => {
                let (socket, _) = result.map_err(|_| "transport")?;
                let identify = identify.clone();
                pending.spawn_local(async move {
                    timeout(WAIT, async {
                        let (mut socket, token) = accept(socket, key, lan).await.ok()?;
                        let (id, routes) = identify(&mut socket).await.ok()?;
                        Some((socket, token, id, routes))
                    }).await.ok().flatten()
                });
            }
            Some(result) = pending.join_next(), if !pending.is_empty() => {
                let Some((socket, token, id, routes)) = result.map_err(|_| "transport")? else { continue; };
                let (establish, transport) = router.attach(socket, token, None, routes);
                let connections = connections.clone();
                clients.spawn_local(async move {
                    tokio::pin!(transport);
                    let admit = async {
                        let connection = establish.await?;
                        connections.send((id, connection)).await.map_err(|_| "transport")
                    };
                    tokio::select! {
                        _ = &mut transport => (),
                        result = admit => if result.is_ok() { let _ = transport.await; },
                    }
                    token
                });
            }
            Some(result) = clients.join_next(), if !clients.is_empty() => {
                router.routes.remove(&result.map_err(|_| "transport")?);
            }
        }
    }
}

/// Keep the bridge alive throughout guest admission and gameplay.
pub async fn join(
    remote: SocketAddr,
    key: [u8; 16],
    lan: bool,
    identify: impl AsyncFnOnce(&mut TcpStream) -> Result<(u64, watch::Receiver<Option<LinkRoute>>)>,
    guest: impl AsyncFnOnce(u64, LinkConnection) -> Result<()>,
) -> Result<()> {
    let (mut socket, token) = timeout(WAIT, dial(remote, key, lan))
        .await
        .map_err(|_| "unreachable")??;
    let (host, routes) = timeout(WAIT, identify(&mut socket))
        .await
        .map_err(|_| "unreachable")??;
    let udp = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .map_err(|_| "bind")?;
    udp.connect(remote).await.map_err(|_| "unreachable")?;
    let mut router = Router::new(udp, lan);
    let (establish, transport) = router.attach(socket, token, Some(remote), routes);
    let session = async { guest(host, establish.await?).await };
    tokio::pin!(session);
    tokio::select! {
        result = router.datagrams(Some(token)) => result,
        result = &mut session => result,
        _ = transport => {
            // Let the SDK consume a final rejection queued immediately before EOF.
            drop(router);
            session.await
        }
    }
}
