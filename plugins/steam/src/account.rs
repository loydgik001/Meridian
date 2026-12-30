use crate::{
    invite::{is_anonymous, is_user},
    lobby::player_name,
    steam::{APP_ID, TICK},
};
use multiplayer_sdk::{
    AccountAvatar, Event, Identity, Member, Request, Result, emit, room::valid_name,
};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    fmt::Write,
    net::Ipv4Addr,
    time::Duration,
};
use steamworks::{
    CallbackResult, Client, QUERY_PORT_SHARED, Server, ServerMode, SteamId,
    networking_sockets::NetworkingSockets, sys,
};
use tokio::time::{interval, timeout};

// Client::init_app uses SteamAPI_InitFlat. The Rust accessors only debug-assert
// their interface pointers, which can still be null while Steam is starting.
pub(crate) fn desktop_client() -> Result<Client> {
    if !unsafe { sys::SteamAPI_IsSteamRunning() } {
        eprintln!("[steam.login] SteamAPI_IsSteamRunning=false");
        return Err("steam");
    }
    let client = Client::init_app(APP_ID).map_err(|error| {
        eprintln!("[steam.login] SteamAPI_Init app={APP_ID} {error:?}");
        "steam"
    })?;
    if unsafe { sys::SteamAPI_SteamUser_v023().is_null() } {
        eprintln!("[steam.login] SteamUser unavailable");
        return Err("steam");
    }
    if !client.user().logged_on() {
        eprintln!("[steam.login] BLoggedOn=false");
        return Err("steamOffline");
    }
    Ok(client)
}

pub(crate) fn social_client() -> Result<(Client, u64)> {
    let client = desktop_client()?;
    let id = client.user().steam_id().raw();
    if !is_user(id) || unsafe { sys::SteamAPI_SteamFriends_v018().is_null() } {
        eprintln!(
            "[steam.login] valid_user={} SteamFriends required",
            is_user(id)
        );
        return Err("steam");
    }
    Ok((client, id))
}

fn small_avatar(client: &Client, user: SteamId) -> Option<String> {
    let bytes = client.friends().get_friend(user).small_avatar()?;
    let mut rgba = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(rgba, "{byte:02x}").unwrap();
    }
    Some(rgba)
}

pub(crate) async fn identity() -> Identity {
    let Ok((client, id)) = social_client() else {
        return Identity::default();
    };
    let mut account = Identity {
        online: true,
        name: player_name(client.friends().name(), id),
        avatar: None,
    };
    if unsafe { sys::SteamAPI_SteamUtils_v010().is_null() } {
        return account;
    }
    let user = SteamId::from_raw(id);
    let pending = client.friends().request_user_information(user, false);
    // Steam can return the name before the avatar has reached its local cache.
    account.avatar = timeout(Duration::from_millis(750), async {
        loop {
            crate::steam::poll(&client);
            let avatar = small_avatar(&client, user);
            if avatar.is_some() || !pending {
                return avatar.map(AccountAvatar::Rgba);
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .unwrap_or_default();
    account
}

pub(crate) struct Login {
    pub id: u64,
    pub name: String,
    pub callbacks: Client,
    server: Option<Server>,
    avatars: RefCell<HashMap<SteamId, bool>>,
}

impl Login {
    pub async fn start(request: &Request) -> Result<Self> {
        if request.value("anonymous") == Ok("true") {
            return Self::anonymous(request.value("guestName").unwrap_or("").trim()).await;
        }
        let (client, id) = social_client()?;
        if unsafe {
            sys::SteamAPI_SteamNetworkingSockets_SteamAPI_v012().is_null()
                || sys::SteamAPI_SteamUtils_v010().is_null()
        } {
            eprintln!("[steam.login] SteamNetworkingSockets or SteamUtils unavailable");
            return Err("steam");
        }
        Ok(Self {
            id,
            name: player_name(client.friends().name(), id),
            callbacks: client,
            server: None,
            avatars: RefCell::default(),
        })
    }

    pub(crate) async fn anonymous(name: &str) -> Result<Self> {
        if !name.is_empty() && !valid_name(name) {
            return Err("config");
        }
        // SteamGameServer_Init reads the app ID from the process environment.
        // This plugin runs in an isolated Windows process where set_var is thread-safe.
        unsafe {
            std::env::set_var("SteamAppId", APP_ID.to_string());
            std::env::set_var("SteamGameId", APP_ID.to_string());
        }
        let (server, callbacks) = Server::init(
            Ipv4Addr::UNSPECIFIED,
            0,
            QUERY_PORT_SHARED,
            ServerMode::NoAuthentication,
            concat!(env!("CARGO_PKG_VERSION"), ".0"),
        )
        .map_err(|error| {
            eprintln!("[steam.anonymous] SteamGameServer_Init {error:?}");
            "anonymous"
        })?;
        server.set_product(&APP_ID.to_string());
        server.set_game_description("Meridian");
        server.set_dedicated_server(true);
        server.log_on_anonymous();
        timeout(Duration::from_secs(30), async {
            let mut tick = interval(TICK);
            loop {
                tick.tick().await;
                let mut result = None;
                callbacks.process_callbacks(|event| match event {
                    CallbackResult::SteamServersConnected(_) => result = Some(Ok(())),
                    CallbackResult::SteamServerConnectFailure(e) => {
                        eprintln!(
                            "[steam.anonymous] connect={:?} retrying={}",
                            e.reason, e.still_retrying
                        );
                        if !e.still_retrying {
                            result = Some(Err("anonymous"));
                        }
                    }
                    CallbackResult::SteamServersDisconnected(e) => {
                        eprintln!("[steam.anonymous] disconnected={:?}", e.reason)
                    }
                    _ => (),
                });
                if let Some(result) = result {
                    return result;
                }
            }
        })
        .await
        .map_err(|_| {
            eprintln!("[steam.anonymous] login timeout 30s");
            "timeout"
        })??;
        let id = server.steam_id().raw();
        if !is_anonymous(id) {
            eprintln!("[steam.anonymous] invalid server identity");
            return Err("anonymous");
        }
        Ok(Self {
            id,
            name: if name.is_empty() {
                format!("Guest-{:04}", id % 10_000)
            } else {
                name.into()
            },
            callbacks,
            server: Some(server),
            avatars: RefCell::default(),
        })
    }

    // Server::init returns a Client for dispatching callbacks. Friends and
    // matchmaking interfaces are available only for a signed-in desktop user.
    pub fn social(&self) -> Option<&Client> {
        self.server.is_none().then_some(&self.callbacks)
    }

    pub fn sockets(&self) -> NetworkingSockets {
        match &self.server {
            Some(server) => server.networking_sockets(),
            None => self.callbacks.networking_sockets(),
        }
    }

    pub fn check_session(&self) -> Result<()> {
        match &self.server {
            Some(server) if server.steam_id().raw() != self.id => Err("anonymousLost"),
            None if !self.callbacks.user().logged_on() => Err("steamOffline"),
            _ => Ok(()),
        }
    }

    pub fn track_avatars(&self, members: &[Member]) {
        let Some(client) = self.social() else { return };
        let users: HashSet<_> = members
            .iter()
            .map(|m| m.id.parse::<u64>().unwrap())
            .filter(|&id| is_user(id))
            .map(SteamId::from_raw)
            .collect();
        let mut avatars = self.avatars.borrow_mut();
        avatars.retain(|id, _| users.contains(id));
        for id in users {
            avatars.entry(id).or_insert_with(|| {
                client.friends().request_user_information(id, false);
                false
            });
        }
    }

    pub fn refresh_avatars(&self) {
        let Some(client) = self.social() else { return };
        for (&user, loaded) in self.avatars.borrow_mut().iter_mut() {
            if *loaded {
                continue;
            }
            if let Some(rgba) = small_avatar(client, user) {
                emit(Event::Avatar {
                    id: user.raw().to_string(),
                    rgba,
                });
                *loaded = true;
            }
        }
    }
}
