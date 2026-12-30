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
    CallbackResult, Client, SteamError, SteamId,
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

pub(crate) fn poll(client: &Client) {
    client.process_callbacks(observe);
}

pub(crate) fn observe(event: CallbackResult) {
    match event {
        CallbackResult::SteamServersDisconnected(event) => {
            eprintln!("[steam.login] disconnected={:?}", event.reason);
        }
        CallbackResult::SteamServerConnectFailure(event) => {
            eprintln!(
                "[steam.login] connect={:?} retrying={}",
                event.reason, event.still_retrying
            );
        }
        // No Peer exists yet when an incoming connection fails during negotiation.
        CallbackResult::NetConnectionStatusChanged(event)
            if matches!(event.old_state, State::Connecting | State::FindingRoute)
                && event.connection_info.listen_socket().is_some()
                && matches!(
                    event.connection_info.state(),
                    Ok(State::ClosedByPeer | State::ProblemDetectedLocally)
                ) =>
        {
            eprintln!(
                "[steam.accept] from={:?} {}",
                event.old_state,
                connection_detail(&event.connection_info)
            );
        }
        _ => (),
    }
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
            .map_err(|error| {
                eprintln!("[steam.connect] port={virtual_port} {error:?}");
                "connect"
            })?;
        timeout(Duration::from_secs(65), async {
            loop {
                clock.tick().await;
                poll(&login.callbacks);
                if state(&connection, "connect").map_err(disconnect_error)? == State::Connected {
                    return Ok(());
                }
            }
        })
        .await
        .map_err(|_| {
            connection_failure(&connection, "connect", "timeout 65s");
            "timeout"
        })??;
        let callbacks = Rc::downgrade(&login);
        spawn_local(async move {
            loop {
                clock.tick().await;
                let Some(login) = callbacks.upgrade() else {
                    return;
                };
                poll(&login.callbacks);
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
        .await
        .inspect_err(|error| eprintln!("[room.join] handshake={error}"));
    }
    if request.lan {
        // Elevation can outlast the Steam login used to generate the invite.
        poll(&login.callbacks);
        login.check_session().inspect_err(|error| {
            eprintln!("[steam.listen] after_adapter={error} port={virtual_port}")
        })?;
    }
    let listener = sockets
        .create_listen_socket_p2p(virtual_port, [])
        .map_err(|error| {
            eprintln!("[steam.listen] port={virtual_port} {error:?}");
            "listen"
        })?;
    let (pending, connections) = mpsc::channel(room::MAX_PEERS);
    let room = room::host(session, code, connections, request, commands)
        .await
        .inspect_err(|error| eprintln!("[room.host] setup={error}"))?;
    spawn_local(async move {
        loop {
            clock.tick().await;
            poll(&login.callbacks);
            if pending.is_closed() {
                return;
            }
            if let Err(error) = login.check_session() {
                eprintln!("[steam.listen] stopped={error} port={virtual_port}");
                return;
            }
            while let Some(event) = listener.try_receive_event() {
                match event {
                    ListenSocketEvent::Connecting(req) => {
                        if pending.capacity() == 0 {
                            eprintln!("[steam.accept] pending queue full");
                            req.reject(rejection_end(Rejection::Full), None);
                        } else if let Err(error) = req.accept() {
                            eprintln!("[steam.accept] AcceptConnection={error:?}");
                        }
                    }
                    ListenSocketEvent::Connected(event) => {
                        if let Some(id) = event.remote().steam_id() {
                            let peer = Peer {
                                connection: event.take_connection(),
                                sockets: sockets.clone(),
                            };
                            match pending.try_send((id.raw(), peer)) {
                                Ok(()) => (),
                                Err(mpsc::error::TrySendError::Full((_, peer))) => {
                                    peer.reject(Rejection::Full)
                                }
                                Err(mpsc::error::TrySendError::Closed(_)) => return,
                            }
                        } else {
                            eprintln!("[steam.accept] missing Steam identity");
                        }
                    }
                    ListenSocketEvent::Disconnected(_) => (),
                }
            }
        }
    });
    Ok(room)
}

fn state(connection: &NetConnection, stage: &str) -> std::result::Result<State, Option<Rejection>> {
    let info = connection.info().map_err(|error| {
        eprintln!("[steam.{stage}] GetConnectionInfo={error:?}");
        None
    })?;
    match info.state() {
        Ok(state @ (State::Connected | State::Connecting | State::FindingRoute)) => Ok(state),
        _ => {
            eprintln!("[steam.{stage}] {}", connection_detail(&info));
            Err(rejection(&info))
        }
    }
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

fn rejection_end(reason: Rejection) -> NetConnectionEnd {
    let (code, _) = REJECTIONS
        .into_iter()
        .find(|&(_, value)| value == reason)
        .unwrap();
    NetConnectionEnd::App(AppNetConnectionEnd::normal(code))
}

fn rejection(info: &NetConnectionInfo) -> Option<Rejection> {
    let NetConnectionEnd::App(code) = info.end_reason()? else {
        return None;
    };
    REJECTIONS
        .into_iter()
        .find_map(|(value, reason)| (value == code.code()).then_some(reason))
}

fn disconnect_error(reason: Option<Rejection>) -> &'static str {
    reason.map_or("disconnected", Rejection::error)
}

fn connection_failure(
    connection: &NetConnection,
    stage: &str,
    error: impl std::fmt::Debug,
) -> Option<Rejection> {
    match connection.info() {
        Ok(info) => {
            eprintln!(
                "[steam.{stage}] error={error:?} {}",
                connection_detail(&info)
            );
            rejection(&info)
        }
        Err(query) => {
            eprintln!("[steam.{stage}] error={error:?} GetConnectionInfo={query:?}");
            None
        }
    }
}

fn connection_detail(info: &NetConnectionInfo) -> String {
    let state = info.state().unwrap_or(State::None);
    let reason = info.end_reason().unwrap_or(NetConnectionEnd::Invalid);
    let mut detail = format!(
        "state={state:?} end_reason={} ({reason:?})",
        i32::from(reason)
    );
    // ClosedByPeer can carry arbitrary text supplied by the other player.
    if state == State::ProblemDetectedLocally {
        let bytes = raw_info(info).m_szEndDebug.map(|v| v as u8);
        let text = bytes.split(|b| *b == 0).next().unwrap();
        if !text.is_empty() {
            detail.push_str(" debug=");
            detail.push_str(&String::from_utf8_lossy(text).replace(char::is_control, " "));
        }
    }
    detail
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

fn raw_info(info: &NetConnectionInfo) -> &sys::SteamNetConnectionInfo_t {
    const {
        assert!(size_of::<NetConnectionInfo>() == size_of::<sys::SteamNetConnectionInfo_t>());
        assert!(align_of::<NetConnectionInfo>() == align_of::<sys::SteamNetConnectionInfo_t>());
    }
    // SAFETY: steamworks 0.13.1 wraps a single SteamNetConnectionInfo_t with no
    // accessors for flags or end debug. Equal size puts that field at offset zero.
    unsafe { &*std::ptr::from_ref(info).cast::<sys::SteamNetConnectionInfo_t>() }
}

fn link_route(info: NetConnectionInfo) -> Option<LinkRoute> {
    if !matches!(info.state(), Ok(State::Connected)) {
        return None;
    }
    let flags = raw_info(&info).m_nFlags;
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
            .map_err(|error| {
                disconnect_error(connection_failure(
                    &self.connection,
                    "handshake.send",
                    error,
                ))
            })
    }

    fn reject(self, reason: Rejection) {
        let end = rejection_end(reason);
        let closed = self.connection.close(end, None, false);
        eprintln!(
            "[steam.reject] reason={} end_reason={} closed={closed}",
            reason.error(),
            i32::from(end)
        );
    }

    async fn receive(&mut self) -> Result<Vec<u8>> {
        let connection = &mut self.connection;
        let mut tick = interval(TICK);
        loop {
            tick.tick().await;
            if state(connection, "handshake").map_err(disconnect_error)? != State::Connected {
                return Err("disconnected");
            }
            if let Some(message) = connection
                .receive_messages(1)
                .map_err(|error| {
                    disconnect_error(connection_failure(connection, "handshake.receive", error))
                })?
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
            if input.is_closed() {
                return self.connection.info().ok().as_ref().and_then(rejection);
            }
            match state(&self.connection, "peer") {
                Ok(State::Connected) => (),
                Ok(_) => return None,
                Err(reason) => return reason,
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
                let batch = match connection.receive_messages(available) {
                    Ok(batch) => batch,
                    Err(error) => return connection_failure(connection, "receive", error),
                };
                for message in batch {
                    let data = message.data();
                    bandwidth.received(data.len());
                    if let Err(error) = input.try_send(data) {
                        eprintln!("[steam.peer] input={error}");
                        return None;
                    }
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
                    Err(error) => return connection_failure(connection, "send", error),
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
    fn disconnections_keep_the_steam_reason_and_only_local_debug_text() {
        let mut raw: sys::SteamNetConnectionInfo_t = unsafe { std::mem::zeroed() };
        raw.m_eState = ConnectionState::k_ESteamNetworkingConnectionState_ProblemDetectedLocally;
        raw.m_eEndReason = i32::from(NetConnectionEnd::RemoteTimeout);
        for (slot, byte) in raw.m_szEndDebug.iter_mut().zip(b"route\nlost") {
            *slot = *byte as _;
        }
        let info: NetConnectionInfo = raw.into();
        let detail = connection_detail(&info);
        assert!(detail.contains("state=ProblemDetectedLocally"));
        assert!(detail.contains("end_reason=4001 (RemoteTimeout)"));
        assert!(detail.ends_with("debug=route lost"));
        assert_eq!(disconnect_error(rejection(&info)), "disconnected");

        raw.m_eState = ConnectionState::k_ESteamNetworkingConnectionState_ClosedByPeer;
        for (code, reason) in REJECTIONS {
            raw.m_eEndReason = code;
            let info = raw.into();
            assert_eq!(rejection(&info), Some(reason));
            assert_eq!(i32::from(rejection_end(reason)), code);
            assert!(!connection_detail(&info).contains("route"));
        }
    }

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
