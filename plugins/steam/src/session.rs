use crate::{
    account::Login,
    invite::{Invite, is_anonymous, is_user},
    lobby::{Listing, player_name},
};
use multiplayer_sdk::{
    Friend, Invitations, Member, Result,
    room::{self, PeerKind, Platform},
};
use std::{ffi::CString, rc::Rc};
use steamworks::{FriendFlags, FriendState, SteamId, sys};

pub(crate) struct Session {
    pub login: Rc<Login>,
    pub invite: Invite,
}

impl Platform for Session {
    fn id(&self) -> u64 {
        self.login.id
    }

    fn name(&self) -> &str {
        &self.login.name
    }

    fn version(&self) -> Option<&str> {
        Some(env!("CARGO_PKG_VERSION"))
    }

    fn supports_probe(&self, version: Option<&str>) -> bool {
        version.is_some_and(|v| !v.starts_with("0.1."))
    }

    fn profile_url(&self, id: u64) -> Option<String> {
        (self.peer_kind(id) == Some(PeerKind::Account))
            .then(|| format!("https://steamcommunity.com/profiles/{id}"))
    }

    fn peer_kind(&self, id: u64) -> Option<PeerKind> {
        if is_user(id) {
            Some(PeerKind::Account)
        } else if is_anonymous(id) {
            Some(PeerKind::Anonymous)
        } else {
            None
        }
    }

    fn is_friend(&self, id: u64) -> bool {
        self.login.social().is_some_and(|client| {
            client
                .friends()
                .get_friend(SteamId::from_raw(id))
                .has_friend(FriendFlags::IMMEDIATE)
        })
    }

    fn display_name(&self, id: u64) -> Option<String> {
        let client = self.login.social().filter(|_| is_user(id))?;
        Some(player_name(
            client.friends().get_friend(SteamId::from_raw(id)).name(),
            id,
        ))
    }

    fn track_avatars(&self, members: &[Member]) {
        self.login.track_avatars(members);
    }

    fn refresh_avatars(&self) {
        self.login.refresh_avatars();
    }

    fn invitations(&self) -> Option<&dyn Invitations> {
        self.login.social()?;
        Some(self)
    }

    async fn create_listing(&self, limit: u16) -> Result<Box<dyn room::Listing>> {
        let client = self.login.social().ok_or("config")?;
        Ok(Box::new(Listing::create(client, limit).await?))
    }
}

impl Session {
    fn contacts(&self) -> Vec<steamworks::Friend> {
        self.login
            .social()
            .unwrap()
            .friends()
            .get_friends(FriendFlags::IMMEDIATE)
    }
}

impl Invitations for Session {
    fn friends(&self) -> Result<Vec<Friend>> {
        let mut friends: Vec<_> = self
            .contacts()
            .into_iter()
            .map(|f| {
                let id = f.id().raw();
                Friend {
                    id: id.to_string(),
                    name: player_name(f.name(), id),
                    online: Some(f.state() != FriendState::Offline),
                }
            })
            .collect();
        friends.sort_by(|a, b| b.online.cmp(&a.online).then_with(|| a.name.cmp(&b.name)));
        Ok(friends)
    }

    fn invite(&self, id: &str) -> Result<bool> {
        // A Steam game-launch invitation would start App 480, not this plugin.
        let message = CString::new(self.invite.code.as_str()).unwrap();
        Ok(self
            .contacts()
            .into_iter()
            .find(|f| f.id().raw().to_string() == id)
            .is_some_and(|f| unsafe {
                let api = sys::SteamAPI_SteamFriends_v018();
                !api.is_null()
                    && sys::SteamAPI_ISteamFriends_ReplyToFriendMessage(
                        api,
                        f.id().raw(),
                        message.as_ptr(),
                    )
            }))
    }
}
