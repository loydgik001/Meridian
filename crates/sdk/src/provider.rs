use crate::{
    Command, Commands, Event, Friend, Lobby, MAX_LINE, Relay, Request, Result, emit, session,
};

#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AccountMode {
    Profile,
    Client,
    Managed,
}

impl AccountMode {
    pub fn supports(self, action: AccountAction) -> bool {
        match self {
            Self::Profile => false,
            Self::Client => action != AccountAction::Logout,
            Self::Managed => true,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AccountAction {
    Account,
    Login,
    Logout,
}

impl AccountAction {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Account => "account",
            Self::Login => "login",
            Self::Logout => "logout",
        }
    }
}

impl std::str::FromStr for AccountAction {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self> {
        match value {
            "account" => Ok(Self::Account),
            "login" => Ok(Self::Login),
            "logout" => Ok(Self::Logout),
            _ => Err("protocol"),
        }
    }
}

impl TryFrom<&str> for AccountAction {
    type Error = &'static str;

    fn try_from(value: &str) -> Result<Self> {
        value.parse()
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AccountAvatar {
    /// Hex-encoded 32×32 RGBA, in the same format as a member avatar.
    Rgba(String),
    Url(String),
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Identity {
    pub online: bool,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar: Option<AccountAvatar>,
}

/// Queries run on the same local executor as a session so native handles can stay thread-affine.
pub trait Provider {
    fn account(&self, _action: AccountAction) -> impl Future<Output = Result<Identity>> {
        async { Err("protocol") }
    }
    fn browse(&self) -> impl Future<Output = Result<Vec<Lobby>>> {
        async { Err("protocol") }
    }
    fn relays(&self) -> impl Future<Output = Result<Vec<Relay>>> {
        async { Err("protocol") }
    }
    /// Called after the session future is dropped, including on supervisor EOF.
    /// Transports with an asynchronous close handshake can drain their links here.
    fn shutdown(&self) -> impl Future<Output = ()> {
        std::future::ready(())
    }
}
impl Provider for () {}

/// The adapter resolves platform identities and sends the actual invitation.
pub trait Invitations {
    fn friends(&self) -> Result<Vec<Friend>>;
    fn invite(&self, id: &str) -> Result<bool>;

    fn handle(&self, command: Command) -> Result<()> {
        match command {
            Command::Friends => emit_friends(self.friends()?, emit)?,
            Command::Invite { id } => emit(Event::Invited {
                sent: self.invite(&id)?,
                id,
            }),
            _ => return Err("protocol"),
        }
        Ok(())
    }
}

fn emit_friends(friends: Vec<Friend>, send: impl FnMut(Event)) -> Result<()> {
    emit_batches(friends, |items, more| Event::Friends { items, more }, send)
}

pub(crate) fn emit_batches<T: serde::Serialize>(
    values: impl IntoIterator<Item = T>,
    event: impl Fn(Vec<T>, bool) -> Event,
    mut send: impl FnMut(Event),
) -> Result<()> {
    let mut encoded = serde_json::to_vec(&event(Vec::new(), true)).unwrap();
    let capacity = MAX_LINE as usize - encoded.len();
    let mut items = Vec::new();
    let mut used = 0;
    for value in values {
        encoded.clear();
        serde_json::to_writer(&mut encoded, &value).unwrap();
        // Each item accounts for one comma or the final newline.
        let size = encoded.len() + 1;
        if size > capacity {
            return Err("protocol");
        }
        if used + size > capacity {
            send(event(std::mem::take(&mut items), true));
            used = 0;
        }
        used += size;
        items.push(value);
    }
    send(event(items, false));
    Ok(())
}

/// DLL entry points pass the action supplied by the isolated library host.
pub fn dispatch<F: Future<Output = Result<()>>>(
    action: &str,
    provider: impl Provider,
    start: impl FnOnce(Request, Commands) -> F,
) -> Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "runtime")?;
    tokio::task::LocalSet::new().block_on(&runtime, async {
        let response = match action {
            "start" => {
                let result = session(start).await;
                provider.shutdown().await;
                return result;
            }
            "browse" => Event::Rooms {
                items: provider.browse().await?,
            },
            "relays" => Event::Relays {
                items: provider.relays().await?,
            },
            action => Event::Account(provider.account(action.parse()?).await?),
        };
        emit(response);
        Ok(())
    })
}

pub fn fail(code: &str) -> ! {
    emit(Event::Error { code: code.into() });
    std::process::exit(1);
}

pub fn run_plugin<F: Future<Output = Result<()>>>(
    provider: impl Provider,
    start: impl FnOnce(Request, Commands) -> F,
) {
    let action = std::env::args().nth(1);
    if let Err(code) = dispatch(action.as_deref().unwrap_or("start"), provider, start) {
        fail(code);
    }
}

pub fn run<F: Future<Output = Result<()>>>(start: impl FnOnce(Request, Commands) -> F) {
    run_plugin((), start);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn friend_batches_fit_the_wire_limit_and_keep_presence_and_order() {
        let friends = (0..1200)
            .map(|i| Friend {
                id: i.to_string(),
                name: "好友\"\\".repeat(16),
                online: Some(i < 600),
            })
            .collect();
        let mut received = 0;
        emit_friends(friends, |event| {
            let line = serde_json::to_vec(&event).unwrap();
            assert!(line.len() < MAX_LINE as usize);
            let Event::Friends { items, more } = serde_json::from_slice(&line).unwrap() else {
                panic!()
            };
            for friend in items {
                assert_eq!(friend.id, received.to_string());
                assert_eq!(friend.online, Some(received < 600));
                received += 1;
            }
            assert_eq!(more, received < 1200);
        })
        .unwrap();
        assert_eq!(received, 1200);
    }

    #[test]
    fn friends_without_presence_or_continuation_use_the_original_wire_format() {
        let line = r#"{"event":"friends","items":[{"id":"1","name":"A"}]}"#;
        let event: Event = serde_json::from_str(line).unwrap();
        assert_eq!(serde_json::to_string(&event).unwrap(), line);
    }
}
