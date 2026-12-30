use crate::{
    PLUGIN_ID,
    account::social_client,
    invite::{Invite, is_user},
    mode_name,
    steam::{APP_ID, TICK},
};
use multiplayer_sdk::room::{self, RoomSettings, Visibility, valid_limit, valid_name};
use multiplayer_sdk::{Lobby, MAX_LINE, Result};
use std::{
    collections::{HashMap, HashSet},
    sync::mpsc,
    time::{Duration, Instant},
};
use steamworks::{
    CallbackResult, Client, DistanceFilter, FriendFlags, LobbyDataUpdate, LobbyId, LobbyKey,
    LobbyType, StringFilter, StringFilterKind, sys,
};

const PLUGIN: &str = "meridian_plugin";
const DETAILS: &str = "meridian_room";
const COUNT: &str = "meridian_count";
const WAIT: Duration = Duration::from_secs(8);
const MAX_ROOMS: usize = 50;

fn matchmaking_api() -> Result<*mut sys::ISteamMatchmaking> {
    let api = unsafe { sys::SteamAPI_SteamMatchmaking_v009() };
    if api.is_null() {
        eprintln!("[steam.lobby] SteamMatchmaking unavailable");
        return Err("lobby");
    }
    Ok(api)
}

fn checked(success: bool, operation: &str) -> Result<()> {
    if !success {
        eprintln!("[steam.lobby] {operation} failed");
        return Err("lobby");
    }
    Ok(())
}

pub(crate) fn player_name(name: String, id: u64) -> String {
    if valid_name(&name) && name != "[unknown]" {
        name
    } else {
        id.to_string()
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Details {
    name: String,
    host: String,
    code: String,
    limit: u16,
    locked: bool,
    friends_only: bool,
    allow_anonymous: bool,
}

pub(crate) struct Listing {
    client: Client,
    id: LobbyId,
}

impl Listing {
    pub async fn create(client: &Client, limit: u16) -> Result<Self> {
        matchmaking_api()?;
        let mm = client.matchmaking();
        let (tx, mut rx) = tokio::sync::oneshot::channel();
        // Start private so a new lobby cannot be discovered before its policy is ready.
        mm.create_lobby(LobbyType::Private, limit.into(), move |result| {
            // A timed-out live update can still receive LobbyCreated later.
            if let Err(Ok(id)) = tx.send(result)
                && let Ok(api) = matchmaking_api()
            {
                unsafe { sys::SteamAPI_ISteamMatchmaking_LeaveLobby(api, id.raw()) };
            }
        });
        let id = tokio::time::timeout(WAIT, async {
            let mut tick = tokio::time::interval(TICK);
            loop {
                tokio::select! {
                    res = &mut rx => return res,
                    _ = tick.tick() => crate::steam::poll(client),
                }
            }
        })
        .await
        .map_err(|_| {
            eprintln!("[steam.lobby] CreateLobby timeout");
            "lobby"
        })?
        .map_err(|_| {
            eprintln!("[steam.lobby] CreateLobby callback closed");
            "lobby"
        })?
        .map_err(|error| {
            eprintln!("[steam.lobby] CreateLobby={error:?}");
            "lobby"
        })?;
        let listing = Self {
            client: client.clone(),
            id,
        };
        checked(
            mm.set_lobby_data(id, PLUGIN, PLUGIN_ID),
            "SetLobbyData(plugin)",
        )?;
        Ok(listing)
    }

    // Steam lists the host. The player count tracks authenticated P2P links.
    fn set_count(&self, count: usize) -> Result<()> {
        checked(
            self.client
                .matchmaking()
                .set_lobby_data(self.id, COUNT, &count.to_string()),
            "SetLobbyData(count)",
        )
    }
}

impl room::Listing for Listing {
    fn publish(&self, settings: &RoomSettings, host: &str, code: &str, count: usize) -> Result<()> {
        let details = Details {
            name: settings.name.clone(),
            host: host.into(),
            code: code.into(),
            limit: settings.limit,
            locked: settings.locked(),
            friends_only: settings.visibility == Visibility::FriendsOnly,
            allow_anonymous: settings.allow_anonymous
                && settings.visibility != Visibility::FriendsOnly,
        };
        let kind = if details.friends_only {
            sys::ELobbyType::k_ELobbyTypeFriendsOnly
        } else {
            sys::ELobbyType::k_ELobbyTypePublic
        };
        // steamworks-rs 0.13.1 only wraps the lobby creation parameters. The
        // live setters operate on this owner's existing matchmaking handle.
        let api = matchmaking_api()?;
        let limited = unsafe {
            sys::SteamAPI_ISteamMatchmaking_SetLobbyMemberLimit(
                api,
                self.id.raw(),
                settings.limit.into(),
            )
        };
        checked(limited, "SetLobbyMemberLimit")?;
        self.set_count(count)?;
        checked(
            self.client.matchmaking().set_lobby_data(
                self.id,
                DETAILS,
                &serde_json::to_string(&details).unwrap(),
            ),
            "SetLobbyData(details)",
        )?;
        checked(
            unsafe { sys::SteamAPI_ISteamMatchmaking_SetLobbyType(api, self.id.raw(), kind) },
            "SetLobbyType",
        )
    }

    fn update_count(&self, count: usize) {
        let _ = self.set_count(count);
    }
}

impl Drop for Listing {
    fn drop(&mut self) {
        self.client.matchmaking().leave_lobby(self.id);
    }
}

fn parse(id: LobbyId, json: &str, count: &str, friend_id: Option<u64>) -> Option<Lobby> {
    let room: Details = serde_json::from_str(json).ok()?;
    let count = count.parse().ok()?;
    let invite = Invite::parse(&room.code, None).ok()?;
    let friend = friend_id == Some(invite.host);
    if !is_user(invite.host)
        || !valid_limit(room.limit)
        || !(1..=room.limit).contains(&count)
        || !valid_name(&room.host)
        || !valid_name(&room.name)
        || (room.friends_only && !friend)
    {
        return None;
    }
    Some(Lobby {
        id: id.raw().to_string(),
        host: room.host,
        name: room.name,
        limit: room.limit,
        code: invite.code,
        mode: Some(mode_name(invite.lan).into()),
        locked: room.locked,
        count,
        friend,
    })
}

#[derive(Default)]
struct LobbySearch {
    pending: HashSet<LobbyId>,
    answered: HashSet<LobbyId>,
    visible: Vec<LobbyId>,
}

impl LobbySearch {
    fn update(&mut self, event: LobbyDataUpdate) {
        if event.member.raw() != event.lobby.raw() || !self.pending.remove(&event.lobby) {
            return;
        }
        // Steam can still return cached metadata after reporting that a lobby is gone.
        self.answered.insert(event.lobby);
        if event.success {
            self.visible.push(event.lobby);
        }
    }

    fn finish(mut self, public: &[LobbyId]) -> Vec<LobbyId> {
        self.visible.extend(
            public
                .iter()
                .copied()
                .filter(|id| self.answered.insert(*id)),
        );
        self.visible
    }
}

pub(crate) fn browse() -> Result<Vec<Lobby>> {
    let (client, _) = social_client()?;
    let api = matchmaking_api()?;
    let mm = client.matchmaking();
    let friends: HashMap<_, _> = client
        .friends()
        .get_friends(FriendFlags::IMMEDIATE)
        .into_iter()
        .filter_map(|f| {
            let game = f.game_played()?;
            (game.game.app_id().0 == APP_ID && game.lobby.raw() != 0)
                .then(|| (game.lobby, f.id().raw()))
        })
        .collect();
    // steamworks-rs 0.13.1 exposes LobbyDataUpdate but not RequestLobbyData.
    let mut search = LobbySearch::default();
    for &id in friends.keys() {
        if unsafe { sys::SteamAPI_ISteamMatchmaking_RequestLobbyData(api, id.raw()) } {
            search.pending.insert(id);
        }
    }
    let (tx, rx) = mpsc::channel();
    mm.add_request_lobby_list_string_filter(StringFilter(
        LobbyKey::new(PLUGIN),
        PLUGIN_ID,
        StringFilterKind::Equal,
    ))
    .set_request_lobby_list_distance_filter(DistanceFilter::Worldwide)
    .set_request_lobby_list_result_count_filter(MAX_ROOMS as u64)
    .request_lobby_list(move |result| {
        let _ = tx.send(result);
    });
    let started = Instant::now();
    let mut public = None;
    while started.elapsed() < WAIT {
        client.process_callbacks(|event| match event {
            CallbackResult::LobbyDataUpdate(update) => search.update(update),
            other => crate::steam::observe(other),
        });
        if let Ok(result) = rx.try_recv() {
            public = Some(result);
        }
        if public.is_some()
            && (search.pending.is_empty() || started.elapsed() > Duration::from_secs(3))
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let public = match public {
        Some(result) => result
            .inspect_err(|error| eprintln!("[steam.lobby] RequestLobbyList={error:?}"))
            .ok(),
        None => {
            eprintln!("[steam.lobby] RequestLobbyList timeout");
            None
        }
    };
    let mut remaining = MAX_LINE as usize - 64;
    let items: Vec<_> = search
        .finish(public.as_deref().unwrap_or_default())
        .into_iter()
        .filter_map(|id| {
            if mm.lobby_data(id, PLUGIN)? != PLUGIN_ID {
                return None;
            }
            let item = parse(
                id,
                &mm.lobby_data(id, DETAILS)?,
                &mm.lobby_data(id, COUNT)?,
                friends.get(&id).copied(),
            )?;
            remaining = remaining.checked_sub(serde_json::to_vec(&item).ok()?.len() + 1)?;
            Some(item)
        })
        .take(MAX_ROOMS)
        .collect();
    if public.is_none() && items.is_empty() {
        return Err("lobby");
    }
    Ok(items)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn friend_rooms_require_a_successful_lobby_refresh_or_a_public_result() {
        let [active, closed, waiting, public] = [1, 2, 3, 4].map(LobbyId::from_raw);
        let mut search = LobbySearch::default();
        search.pending.extend([active, closed, waiting]);
        search.update(LobbyDataUpdate {
            lobby: waiting,
            member: steamworks::SteamId::from_raw(99),
            success: true,
        });
        for (lobby, success) in [(active, true), (closed, false)] {
            search.update(LobbyDataUpdate {
                lobby,
                member: steamworks::SteamId::from_raw(lobby.raw()),
                success,
            });
        }
        assert_eq!(search.finish(&[closed, public, active]), [active, public]);
    }

    #[test]
    fn room_listing_reports_invite_mode_and_checks_owner_and_membership_limits() {
        let id = LobbyId::from_raw(1);
        let owner = 76561198000000000;
        let mut details = Details {
            name: "测试".into(),
            host: "Host".into(),
            // Fixed codes pin the mode bit independently of the current encoder.
            code: "67704QJC00".into(),
            limit: 5,
            locked: true,
            friends_only: true,
            allow_anonymous: false,
        };
        let json = serde_json::to_string(&details).unwrap();
        let room = parse(id, &json, "3", Some(owner)).unwrap();
        assert!(room.friend);
        assert_eq!(room.mode.as_deref(), Some("ports"));
        assert!(parse(id, &json, "3", Some(owner + 1)).is_none());
        assert!(parse(id, &json, "3", None).is_none());
        assert!(parse(id, &json, "6", Some(owner)).is_none());

        details.code = "67704QJC01".into();
        details.friends_only = false;
        let json = serde_json::to_string(&details).unwrap();
        let room = parse(id, &json, "3", None).unwrap();
        assert!(!room.friend);
        assert_eq!(room.mode.as_deref(), Some("lan"));
    }
}
