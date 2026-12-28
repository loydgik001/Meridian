use crate::{account::Login, invite::Invite, network, session::Session};
use multiplayer_sdk::{
    Commands, Event, LinkInfo, LinkRoute, Packet, Request, Result, Role, Room,
    capabilities::Purpose,
    emit,
    room::{self, Connection, Input, Rejection},
};
use std::{
    mem::{align_of, size_of},
    rc::Rc,
    time::Duration,
};
use steamworks::{
    SteamError, SteamId,
    networking_sockets::{NetConnection, NetworkingSockets},
    networking_types::{
        AppNetConnectionEnd, ListenSocketEvent, NetConnectionEnd, NetConnectionInfo,
        NetworkingConnectionState as State, SendFlags,
    },
    sys,
};
use tokio::{
    sync::{mpsc, oneshot},
    task::spawn_local,
    time::{Instant, MissedTickBehavior, interval, timeout},
};

pub(crate) const APP_ID: u32 = 480;
pub(crate) const TICK: Duration = Duration::from_millis(4);

pub async fn prepare(request: &Request) -> Result<Session> {
    let invite = match request.role {
        Role::Host => None,
        Role::Join => {
            let field = request.purpose(Purpose::InviteCode).ok_or("config")?;
            Some(Invite::parse(request.value(field)?, Some(request.lan))?)
        }
    };
    let login = Rc::new(Login::start(request).await?);
    network::configure(request)?;
    login
        .callbacks
        .networking_utils()
        .init_relay_network_access();
    if invite
        .as_ref()
        .is_some_and(|invite| invite.host == login.id)
    {
        return Err("self");
    }
    let invite = invite.unwrap_or_else(|| Invite::new(login.id, request.lan));
    Ok(Session { login, invite })
}

pub async fn open(
    session: Session,
    request: &Request,
    commands: Commands,
) -> Result<(Room, oneshot::Sender<()>)> {
    let virtual_port = if request.lan { 32072 } else { 32071 };
    let login = session.login.clone();
    let code = session.invite.code.clone();
    let sockets = Rc::new(login.sockets());
    let mut clock = interval(TICK);
    clock.set_missed_tick_behavior(MissedTickBehavior::Skip);
    if request.role == Role::Join {
        let host = session.invite.host;
        let connection = sockets
            .connect_p2p(SteamId::from_raw(host).into(), virtual_port, [])
            .map_err(|_| "steam")?;
        timeout(Duration::from_secs(65), async {
            loop {
                clock.tick().await;
                login.callbacks.run_callbacks();
                match state(&connection)? {
                    State::Connected => return Ok(()),
                    State::Connecting | State::FindingRoute => (),
                    _ => return Err(disconnect_error(&connection)),
                }
            }
        })
        .await
        .map_err(|_| "timeout")??;
        let callbacks = Rc::downgrade(&login);
        spawn_local(async move {
            loop {
                clock.tick().await;
                let Some(login) = callbacks.upgrade() else {
                    return;
                };
                login.callbacks.run_callbacks();
            }
        });
        return room::join(
            session,
            host,
            code,
            Peer {
                connection,
                sockets,
            },
            request,
            commands,
        )
        .await;
    }
    if request.lan {
        // Elevation can outlast the Steam login used to generate the invite.
        login.callbacks.run_callbacks();
        if !login.connected() {
            return Err("disconnected");
        }
    }
    let listener = sockets
        .create_listen_socket_p2p(virtual_port, [])
        .map_err(|_| "steam")?;
    let (pending, connections) = mpsc::channel(room::MAX_PEERS);
    let room = room::host(session, code, connections, request, commands).await?;
    spawn_local(async move {
        loop {
            clock.tick().await;
            login.callbacks.run_callbacks();
            if !login.connected() || pending.is_closed() {
                return;
            }
            while let Some(event) = listener.try_receive_event() {
                match event {
                    ListenSocketEvent::Connecting(req) if pending.capacity() > 0 => {
                        let _ = req.accept();
                    }
                    ListenSocketEvent::Connected(event) => {
                        if let Some(id) = event.remote().steam_id() {
                            let peer = Peer {
                                connection: event.take_connection(),
                                sockets: sockets.clone(),
                            };
                            let _ = pending.try_send((id.raw(), peer));
                        }
                    }
                    _ => (),
                }
            }
        }
    });
    Ok(room)
}

fn state(connection: &NetConnection) -> Result<State> {
    connection
        .info()
        .map_err(|_| "disconnected")?
        .state()
        .map_err(|_| "disconnected")
}

const REJECTIONS: [(i32, Rejection); 8] = [
    (1110, Rejection::Invite),
    (1111, Rejection::Locked),
    (1112, Rejection::Full),
    (1113, Rejection::FriendsOnly),
    (1114, Rejection::AnonymousDenied),
    (1115, Rejection::Retry),
    (1116, Rejection::Banned),
    (1117, Rejection::Kicked),
];

fn rejection(connection: &NetConnection) -> Option<Rejection> {
    let NetConnectionEnd::App(code) = connection.info().ok()?.end_reason()? else {
        return None;
    };
    REJECTIONS
        .into_iter()
        .find_map(|(value, reason)| (value == code.code()).then_some(reason))
}

fn disconnect_error(connection: &NetConnection) -> &'static str {
    rejection(connection).map_or("disconnected", Rejection::error)
}

struct Peer {
    connection: NetConnection,
    sockets: Rc<NetworkingSockets>,
}

fn quality_percent(value: f32) -> Option<u8> {
    (0.0..=1.0)
        .contains(&value)
        .then(|| (value * 100.0).round() as u8)
}

fn link_route(info: NetConnectionInfo) -> Option<LinkRoute> {
    if !matches!(info.state(), Ok(State::Connected)) {
        return None;
    }
    const {
        assert!(size_of::<NetConnectionInfo>() == size_of::<sys::SteamNetConnectionInfo_t>());
        assert!(align_of::<NetConnectionInfo>() == align_of::<sys::SteamNetConnectionInfo_t>());
    }
    // SAFETY: steamworks 0.13.1 wraps a single SteamNetConnectionInfo_t with no
    // flags accessor. Equal size puts that field at offset zero.
    let raw = std::ptr::from_ref(&info).cast::<sys::SteamNetConnectionInfo_t>();
    let flags = unsafe { (*raw).m_nFlags };
    if flags & sys::k_nSteamNetworkConnectionInfoFlags_Relayed != 0 {
        Some(LinkRoute::Relay)
    } else {
        Some(LinkRoute::Direct)
    }
}

impl Peer {
    fn link_info(&self, id: u64) -> LinkInfo {
        let mut info = LinkInfo {
            id: id.to_string(),
            route: self.connection.info().ok().and_then(link_route),
            ..Default::default()
        };
        if let Ok((status, _)) = self
            .sockets
            .get_realtime_connection_status(&self.connection, 0)
        {
            info.ping = u32::try_from(status.ping()).ok();
            info.local_quality = quality_percent(status.connection_quality_local());
            info.remote_quality = quality_percent(status.connection_quality_remote());
        }
        info
    }
}

impl Connection for Peer {
    fn send(&mut self, bytes: &[u8]) -> Result<()> {
        self.connection
            .send_message(bytes, SendFlags::RELIABLE_NO_NAGLE)
            .map(|_| ())
            .map_err(|_| disconnect_error(&self.connection))
    }

    fn reject(self, reason: Rejection) {
        let (code, _) = REJECTIONS
            .into_iter()
            .find(|&(_, value)| value == reason)
            .unwrap();
        self.connection.close(
            NetConnectionEnd::App(AppNetConnectionEnd::normal(code)),
            None,
            false,
        );
    }

    async fn receive(&mut self) -> Result<Vec<u8>> {
        let connection = &mut self.connection;
        let mut tick = interval(TICK);
        loop {
            tick.tick().await;
            if state(connection)? != State::Connected {
                return Err(disconnect_error(connection));
            }
            if let Some(message) = connection
                .receive_messages(1)
                .map_err(|_| disconnect_error(connection))?
                .first()
            {
                // Game datagrams may arrive before the reliable room handshake.
                if !message.send_flags().contains(SendFlags::RELIABLE) {
                    continue;
                }
                if message.data().len() > 1024 {
                    return Err("protocol");
                }
                return Ok(message.data().to_vec());
            }
        }
    }

    async fn pump(
        &mut self,
        mut input: Input,
        mut output: mpsc::Receiver<Packet>,
    ) -> Option<Rejection> {
        let mut clock = interval(TICK);
        clock.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut next_sample = Instant::now();
        let mut last_sample = None;
        let mut pending = None;
        let mut bandwidth = network::Bandwidth::new();
        loop {
            let now = clock.tick().await;
            if input.is_closed() || !matches!(state(&self.connection), Ok(State::Connected)) {
                return rejection(&self.connection);
            }
            if now >= next_sample
                && let Some(id) = input.member_id()
            {
                next_sample = now + Duration::from_secs(2);
                let sample = self.link_info(id);
                if last_sample.as_ref() != Some(&sample) {
                    last_sample = Some(sample.clone());
                    emit(Event::Link(sample));
                }
            }
            let connection = &mut self.connection;
            let available = if bandwidth.receiving() {
                input.capacity().min(bandwidth.batch_size())
            } else {
                0
            };
            if available > 0 {
                let Ok(batch) = connection.receive_messages(available) else {
                    return rejection(connection);
                };
                for message in batch {
                    let data = message.data();
                    bandwidth.received(data.len());
                    input.try_send(data).ok()?;
                }
            }
            for _ in 0..64 {
                if !bandwidth.sending() {
                    break;
                }
                let Some(packet) = pending.take().or_else(|| output.try_recv().ok()) else {
                    break;
                };
                let (data, flags) = match &packet {
                    Packet::Reliable(data) => (data, network::flags(true)),
                    Packet::Datagram(data) => (data, network::flags(false)),
                };
                match connection.send_message(data, flags) {
                    Ok(_) => bandwidth.sent(data.len()),
                    Err(SteamError::LimitExceeded) => {
                        if matches!(packet, Packet::Reliable(_)) {
                            pending = Some(packet);
                        }
                        break;
                    }
                    Err(_) => return rejection(connection),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sys::ESteamNetworkingConnectionState as ConnectionState;

    #[test]
    fn route_follows_the_relay_bit_only_after_connection() {
        // Zero initializes an invalid identity and the None connection state.
        let mut raw: sys::SteamNetConnectionInfo_t = unsafe { std::mem::zeroed() };
        raw.m_eState = ConnectionState::k_ESteamNetworkingConnectionState_FindingRoute;
        assert_eq!(link_route(raw.into()), None);

        raw.m_eState = ConnectionState::k_ESteamNetworkingConnectionState_Connected;
        raw.m_nFlags = sys::k_nSteamNetworkConnectionInfoFlags_DualWifi;
        assert_eq!(link_route(raw.into()), Some(LinkRoute::Direct));
        raw.m_nFlags |= sys::k_nSteamNetworkConnectionInfoFlags_Relayed;
        assert_eq!(link_route(raw.into()), Some(LinkRoute::Relay));
    }
}
