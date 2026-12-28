//! TCP streams and UDP datagrams over an authenticated, message-oriented link.
//! The host publishes only exposed endpoints. Each guest owns its local listeners.
mod guest;

pub use guest::Guest;

use crate::{Backend, Command, Commands, Endpoint, Link, Packet, Result, Transport, peers};
use std::{
    collections::HashMap,
    net::{Ipv4Addr, SocketAddr},
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream, UdpSocket},
    sync::{mpsc, watch},
    task::JoinSet,
    time::timeout,
};

const LIST: u8 = 0;
const OPEN: u8 = 1;
const DATA: u8 = 2;
const FIN: u8 = 3;
const CLOSE: u8 = 4;
pub(crate) const UDP: u8 = 5;
const HEADER: usize = 7;
const MAX_FLOWS: usize = 128;
const TCP_CHUNK: usize = 16384;
const MAX_DATAGRAM: usize = 65507;
const IDLE: Duration = Duration::from_secs(90);

/// Reserve both protocols on a single loopback port. Windows can assign a TCP
/// port that UDP has already reserved or excluded from its dynamic range.
pub async fn loopback_sockets() -> Result<(TcpListener, UdpSocket, SocketAddr)> {
    for _ in 0..8 {
        let tcp = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .map_err(|_| "bind")?;
        let addr = tcp.local_addr().map_err(|_| "bind")?;
        match UdpSocket::bind(addr).await {
            Ok(udp) => return Ok((tcp, udp, addr)),
            Err(err)
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::AddrInUse | std::io::ErrorKind::PermissionDenied
                ) =>
            {
                continue;
            }
            Err(_) => return Err("bind"),
        }
    }
    Err("bind")
}

type Out = mpsc::Sender<Packet>;

struct Frame {
    kind: u8,
    id: u32,
    bytes: Vec<u8>,
}

fn packet(kind: u8, port: u16, id: u32, bytes: &[u8]) -> Packet {
    let mut data = Vec::with_capacity(HEADER + bytes.len());
    data.push(kind);
    data.extend(port.to_be_bytes());
    data.extend(id.to_be_bytes());
    data.extend(bytes);
    if kind == UDP {
        Packet::Datagram(data)
    } else {
        Packet::Reliable(data)
    }
}

fn parse(bytes: &[u8]) -> Result<(Endpoint, Frame)> {
    let payload = bytes.get(HEADER..).ok_or("protocol")?;
    let kind = bytes[0];
    let protocol = match kind {
        OPEN | FIN | CLOSE if payload.is_empty() => Transport::Tcp,
        DATA if !payload.is_empty() && payload.len() <= TCP_CHUNK => Transport::Tcp,
        UDP if payload.len() <= MAX_DATAGRAM => Transport::Udp,
        _ => return Err("protocol"),
    };
    let port = u16::from_be_bytes([bytes[1], bytes[2]])
        .try_into()
        .map_err(|_| "protocol")?;
    let id = u32::from_be_bytes(bytes[3..HEADER].try_into().unwrap());
    Ok((
        Endpoint { protocol, port },
        Frame {
            kind,
            id,
            bytes: payload.to_vec(),
        },
    ))
}

async fn tcp(
    mut socket: TcpStream,
    port: u16,
    id: u32,
    out: &Out,
    mut input: mpsc::Receiver<Frame>,
) -> Result<()> {
    let _ = socket.set_nodelay(true);
    let mut buf = [0; TCP_CHUNK];
    let mut reading = true;
    let mut writing = true;
    while reading || writing {
        tokio::select! {
            n = socket.read(&mut buf), if reading => {
                let n = n.map_err(|_| "socket")?;
                reading = n != 0;
                let kind = if reading { DATA } else { FIN };
                out.send(packet(kind, port, id, &buf[..n])).await.map_err(|_| "disconnected")?;
            }
            frame = input.recv() => match frame {
                Some(frame) if frame.kind == DATA && writing => {
                    socket.write_all(&frame.bytes).await.map_err(|_| "socket")?;
                }
                Some(frame) if frame.kind == FIN && writing => {
                    writing = false;
                    socket.shutdown().await.map_err(|_| "socket")?;
                }
                _ => break,
            }
        }
    }
    Ok(())
}

async fn udp(target: &Backend, out: &Out, id: u32, mut input: mpsc::Receiver<Frame>) -> Result<()> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))
        .await
        .map_err(|_| "socket")?;
    socket
        .connect((target.address.as_str(), target.port.get()))
        .await
        .map_err(|_| "socket")?;
    let mut buf = vec![0; MAX_DATAGRAM];
    loop {
        tokio::select! {
            n = socket.recv(&mut buf) => {
                let n = n.map_err(|_| "socket")?;
                let _ = out.try_send(packet(UDP, target.exposed.get(), id, &buf[..n]));
            }
            frame = input.recv() => {
                let Some(frame) = frame else { break; };
                socket.send(&frame.bytes).await.map_err(|_| "socket")?;
            }
            _ = tokio::time::sleep(IDLE) => break,
        }
    }
    Ok(())
}

struct Forward {
    input: mpsc::Sender<Frame>,
    worker: JoinSet<()>,
}

impl Forward {
    fn spawn(input: mpsc::Sender<Frame>, task: impl Future<Output = ()> + Send + 'static) -> Self {
        let mut worker = JoinSet::new();
        worker.spawn(task);
        Self { input, worker }
    }

    async fn close(mut self) {
        drop(self.input);
        // Allow the listener to report closed TCP flows even when its port stays published.
        if timeout(Duration::from_secs(1), self.worker.join_next())
            .await
            .is_err()
        {
            self.worker.shutdown().await;
        }
    }
}

async fn connect(target: Backend, out: Out, id: u32, rx: mpsc::Receiver<Frame>) -> u32 {
    if target.protocol == Transport::Udp {
        let _ = udp(&target, &out, id, rx).await;
    } else {
        let port = target.exposed.get();
        let connect = TcpStream::connect((target.address.as_str(), target.port.get()));
        if let Ok(Ok(socket)) = timeout(Duration::from_secs(5), connect).await {
            let _ = tcp(socket, port, id, &out, rx).await;
        }
        let _ = out.send(packet(CLOSE, port, id, &[])).await;
    }
    id
}

async fn serve(target: Backend, out: Out, mut input: mpsc::Receiver<Frame>) {
    let mut flows = HashMap::<u32, mpsc::Sender<Frame>>::new();
    let mut tasks = JoinSet::new();
    loop {
        tokio::select! {
            Some(Ok(id)) = tasks.join_next(), if !tasks.is_empty() => {
                flows.remove(&id);
            }
            item = input.recv() => {
                let Some(frame) = item else { break; };
                let id = frame.id;
                if frame.kind == OPEN && flows.len() >= MAX_FLOWS && !flows.contains_key(&id) {
                    let _ = out.send(packet(CLOSE, target.exposed.get(), id, &[])).await;
                    continue;
                }
                if matches!(frame.kind, OPEN | UDP) && flows.len() < MAX_FLOWS {
                    flows.entry(id).or_insert_with(|| {
                        let (send, rx) = mpsc::channel(32);
                        tasks.spawn(connect(target.clone(), out.clone(), id, rx));
                        send
                    });
                }
                if frame.kind != OPEN && let Some(send) = flows.get(&id) {
                    if frame.kind == UDP {
                        let _ = send.try_send(frame);
                    } else {
                        let _ = send.send(frame).await;
                    }
                }
            }
        }
    }
    if target.protocol == Transport::Tcp {
        close_tcp(tasks, flows, &out, target.exposed.get()).await;
    }
}

async fn listen_tcp(
    listener: TcpListener,
    port: u16,
    out: Out,
    mut input: mpsc::Receiver<Frame>,
    next: Arc<AtomicU32>,
) {
    let mut flows = HashMap::<u32, mpsc::Sender<Frame>>::new();
    let mut tasks = JoinSet::new();
    loop {
        tokio::select! {
            Some(Ok(id)) = tasks.join_next(), if !tasks.is_empty() => {
                flows.remove(&id);
                let _ = out.send(packet(CLOSE, port, id, &[])).await;
            }
            result = listener.accept(), if flows.len() < MAX_FLOWS => {
                let Ok((socket, _)) = result else { break; };
                let id = next.fetch_add(1, Ordering::Relaxed);
                let (tx, rx) = mpsc::channel(32);
                flows.insert(id, tx);
                if out.send(packet(OPEN, port, id, &[])).await.is_err() {
                    break;
                }
                let out = out.clone();
                tasks.spawn(async move {
                    let _ = tcp(socket, port, id, &out, rx).await;
                    id
                });
            }
            item = input.recv() => {
                let Some(frame) = item else { break; };
                if let Some(send) = flows.get(&frame.id) {
                    let _ = send.send(frame).await;
                }
            }
        }
    }
    close_tcp(tasks, flows, &out, port).await;
}

async fn close_tcp(
    mut tasks: JoinSet<u32>,
    flows: HashMap<u32, mpsc::Sender<Frame>>,
    out: &Out,
    port: u16,
) {
    tasks.shutdown().await;
    for id in flows.into_keys() {
        if out.send(packet(CLOSE, port, id, &[])).await.is_err() {
            break;
        }
    }
}

async fn listen_udp(
    socket: UdpSocket,
    port: u16,
    out: Out,
    mut input: mpsc::Receiver<Frame>,
    next: Arc<AtomicU32>,
) {
    let mut senders = HashMap::<u32, (SocketAddr, Instant)>::new();
    let mut buf = vec![0; MAX_DATAGRAM];
    loop {
        tokio::select! {
            result = socket.recv_from(&mut buf) => {
                let Ok((n, from)) = result else { break; };
                senders.retain(|_, (_, seen)| seen.elapsed() < IDLE);
                let id = match senders.iter().find(|(_, (addr, _))| *addr == from) {
                    Some((&id, _)) => id,
                    None if senders.len() < MAX_FLOWS => next.fetch_add(1, Ordering::Relaxed),
                    None => continue,
                };
                senders.insert(id, (from, Instant::now()));
                let _ = out.try_send(packet(UDP, port, id, &buf[..n]));
            }
            item = input.recv() => {
                let Some(frame) = item else { break; };
                if let Some((addr, seen)) = senders.get_mut(&frame.id) {
                    *seen = Instant::now();
                    let _ = socket.send_to(&frame.bytes, *addr).await;
                }
            }
        }
    }
}

async fn forward(map: &HashMap<Endpoint, Forward>, bytes: &[u8]) -> Result<()> {
    let (key, frame) = parse(bytes)?;
    if let Some(route) = map.get(&key) {
        if frame.kind == UDP {
            let _ = route.input.try_send(frame);
        } else {
            route.input.send(frame).await.map_err(|_| "socket")?;
        }
    }
    Ok(())
}

// A revoked peer may have filled a TCP queue. Drop the routes even if the
// game stops reading and pending writes would prevent a return to link.rx.
async fn until_closed(out: Out, task: impl Future<Output = Result<()>>) -> Result<()> {
    tokio::select! {
        biased;
        _ = out.closed() => Err("disconnected"),
        result = task => result,
    }
}

/// Share ports on a custom transport that receives port commands directly from the engine.
pub async fn share_ports(
    initial: Vec<Backend>,
    incoming: mpsc::Receiver<Link>,
    mut commands: Commands,
) -> Result<()> {
    let (selection, ports) = watch::channel(initial);
    let updates = async {
        while let Some(command) = commands.recv().await {
            let Command::Ports { ports } = command else {
                return Err("protocol");
            };
            selection.send_replace(ports);
        }
        Ok(())
    };
    tokio::select! {
        result = updates => result,
        result = host_room(incoming, ports) => result,
    }
}

/// Serve authenticated links from a room. A departed guest only closes its own flows.
pub async fn host_room(
    mut incoming: mpsc::Receiver<Link>,
    ports: watch::Receiver<Vec<Backend>>,
) -> Result<()> {
    let mut clients = JoinSet::new();
    loop {
        tokio::select! {
            peer = incoming.recv() => {
                clients.spawn(host(peer.ok_or("disconnected")?, ports.clone()));
            }
            _ = clients.join_next(), if !clients.is_empty() => (),
        }
        peers(clients.len());
    }
}

/// Serve one authenticated guest. Replacing the selection withdraws omitted routes
/// and stops flows whose target changed, leaving other games connected.
pub async fn host(link: Link, selection: watch::Receiver<Vec<Backend>>) -> Result<()> {
    until_closed(link.tx.clone(), serve_peer(link, selection)).await
}

async fn serve_peer(mut link: Link, mut selection: watch::Receiver<Vec<Backend>>) -> Result<()> {
    let mut routes = HashMap::<Endpoint, Forward>::new();
    let mut previous = Vec::<Backend>::new();
    loop {
        let ports = selection.borrow_and_update().clone();
        for old in &previous {
            if !ports.contains(old)
                && let Some(route) = routes.remove(&old.endpoint())
                && old.protocol == Transport::Tcp
                && ports.iter().any(|p| p.endpoint() == old.endpoint())
            {
                route.close().await;
            }
        }
        for rule in &ports {
            routes.entry(rule.endpoint()).or_insert_with(|| {
                let (input, rx) = mpsc::channel(64);
                Forward::spawn(input, serve(rule.clone(), link.tx.clone(), rx))
            });
        }
        let mut list = vec![LIST];
        let endpoints: Vec<_> = ports.iter().map(Backend::endpoint).collect();
        serde_json::to_writer(&mut list, &endpoints).unwrap();
        previous = ports;
        link.tx
            .send(Packet::Reliable(list))
            .await
            .map_err(|_| "disconnected")?;
        loop {
            tokio::select! {
                result = selection.changed() => {
                    result.map_err(|_| "disconnected")?;
                    break;
                }
                frame = link.rx.recv() => {
                    forward(&routes, &frame.ok_or("disconnected")?).await?;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
