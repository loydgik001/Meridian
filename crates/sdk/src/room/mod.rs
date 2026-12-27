//! Optional shared room protocol. The transport authenticates the numeric peer ID
//! and delivers ordered, reliable handshake messages. After the handshake the
//! application receives a game-only Link. The SDK owns membership and chat.
mod guest;
mod host;
mod settings;
#[cfg(test)]
mod tests;

pub use guest::join;
pub use host::host;
pub use settings::{RoomSettings, Visibility, valid_limit, valid_name};

use crate::{Invitations, Link, Member, Packet, Result};
use std::{cell::Cell, rc::Rc, time::Duration};
use tokio::sync::mpsc;

pub const MAX_PEERS: usize = 16;
const HANDSHAKE: Duration = Duration::from_secs(12);
// Game protocols using this room reserve the first byte 0xff for reliable controls.
const CONTROL: u8 = 0xff;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeerKind {
    Account,
    Anonymous,
}

/// Local identity, policy lookups and optional social integrations. A transport
/// with only authenticated accounts can supply just id and name.
pub trait Platform: 'static {
    fn id(&self) -> u64;
    fn name(&self) -> &str;

    /// Return None for an identifier outside this platform's address space.
    fn peer_kind(&self, _id: u64) -> Option<PeerKind> {
        Some(PeerKind::Account)
    }
    fn is_friend(&self, _id: u64) -> bool {
        false
    }
    fn display_name(&self, _id: u64) -> Option<String> {
        None
    }
    fn profile_url(&self, _id: u64) -> Option<String> {
        None
    }
    fn version(&self) -> Option<&str> {
        None
    }
    fn track_avatars(&self, _members: &[Member]) {}
    fn refresh_avatars(&self) {}
    fn invitations(&self) -> Option<&dyn Invitations> {
        None
    }
    fn create_listing(&self, _limit: u16) -> impl Future<Output = Result<Box<dyn Listing>>> {
        async { Err("config") }
    }
}

impl Member {
    // Local identity and links are always derived from the authenticated roster.
    fn identify(&mut self, platform: &impl Platform, id: u64, kind: PeerKind) {
        self.is_self = id == platform.id();
        self.anonymous = kind == PeerKind::Anonymous;
        self.profile_url = match kind {
            PeerKind::Account => platform.profile_url(id),
            PeerKind::Anonymous => None,
        };
        if self.is_self {
            self.version = platform.version().map(str::to_owned);
        }
    }
}

/// Create hidden, publish once the settings are final and unlist on drop.
pub trait Listing {
    fn publish(&self, settings: &RoomSettings, host: &str, code: &str, count: usize) -> Result<()>;
    fn update_count(&self, count: usize);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rejection {
    Invite,
    Locked,
    Full,
    FriendsOnly,
    AnonymousDenied,
    Retry,
    Kicked,
    Banned,
}

impl Rejection {
    pub fn error(self) -> &'static str {
        match self {
            Self::Invite => "invite",
            Self::Locked => "locked",
            Self::Full => "full",
            Self::FriendsOnly => "friendsOnly",
            Self::AnonymousDenied => "anonymousDenied",
            Self::Retry => "retry",
            Self::Kicked => "kicked",
            Self::Banned => "banned",
        }
    }
}

/// Each peer starts with reliable messages of at most 1024 bytes. The transport
/// skips early datagrams and maps remote rejections to Rejection::error.
/// Once admitted, pump transfers packets until either side closes the link,
/// returning a remote rejection if present. The host can cancel pump to reject a peer.
pub trait Connection: 'static {
    fn send(&mut self, bytes: &[u8]) -> Result<()>;
    fn receive(&mut self) -> impl Future<Output = Result<Vec<u8>>>;
    fn reject(self, reason: Rejection);
    fn pump(
        &mut self,
        input: Input,
        output: mpsc::Receiver<Packet>,
    ) -> impl Future<Output = Option<Rejection>>;
}

type Control = dyn FnMut(&[u8]) -> Result<()>;

/// Admit at most capacity() packets per batch. Stop the pump on a closed link
/// or an invalid frame so no game packets survive a rejected control message.
pub struct Input {
    data: mpsc::Sender<Vec<u8>>,
    control: Box<Control>,
    listed_peer: Rc<Cell<Option<u64>>>,
}

impl Input {
    /// The authenticated peer becomes eligible for local link events once listed.
    pub fn member_id(&self) -> Option<u64> {
        self.listed_peer.get()
    }

    pub fn is_closed(&self) -> bool {
        self.data.is_closed()
    }
    pub async fn closed(&self) {
        self.data.closed().await;
    }
    pub fn capacity(&self) -> usize {
        self.data.capacity()
    }
    pub fn try_send(&mut self, bytes: &[u8]) -> Result<()> {
        if bytes.len() > 65_536 {
            return Err("protocol");
        }
        if let Some(payload) = bytes.strip_prefix(&[CONTROL]) {
            (self.control)(payload)
        } else {
            self.data
                .try_send(bytes.to_vec())
                .map_err(|_| "disconnected")
        }
    }
}

fn channel(
    control: impl FnMut(&[u8]) -> Result<()> + 'static,
) -> (Link, Input, mpsc::Receiver<Packet>) {
    let (link, data, output) = Link::channel(128);
    let input = Input {
        data,
        control: Box::new(control),
        listed_peer: Rc::default(),
    };
    (link, input, output)
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Hello {
    code: String,
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    version: Option<String>,
}

fn challenge(host: u64, guest: u64, code: &str, nonce: &[u8]) -> Vec<u8> {
    [
        host.to_be_bytes().as_slice(),
        guest.to_be_bytes().as_slice(),
        code.as_bytes(),
        nonce,
    ]
    .concat()
}

fn valid_chat(text: &str) -> bool {
    !text.trim().is_empty() && text.len() <= 1024 && !text.chars().any(char::is_control)
}
