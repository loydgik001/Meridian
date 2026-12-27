mod account;
mod invite;
mod lobby;
mod network;
mod session;
mod steam;

use multiplayer_sdk::{
    AccountAction, Commands, Event, Identity, Lobby, Provider, Relay, Request, Result, Role, Room,
    emit,
    forwarding::{self, Guest},
    lan::Lan,
    ready, run_plugin,
};
use tokio::sync::{mpsc, oneshot};

const PLUGIN_ID: &str = "steam";

fn mode_name(lan: bool) -> &'static str {
    if lan { "lan" } else { "ports" }
}

struct SteamProvider;

impl Provider for SteamProvider {
    async fn account(&self, action: AccountAction) -> Result<Identity> {
        if action == AccountAction::Logout {
            return Err("protocol");
        }
        let account = account::account_name();
        if action == AccountAction::Login && account.is_none() {
            emit(Event::Authorize {
                url: "steam://open/main".into(),
            });
        }
        Ok(Identity {
            online: account.is_some(),
            name: account.unwrap_or_default(),
        })
    }

    async fn browse(&self) -> Result<Vec<Lobby>> {
        lobby::browse()
    }

    async fn relays(&self) -> Result<Vec<Relay>> {
        network::relays().await
    }
}

fn activate_room(activate: oneshot::Sender<()>) -> impl FnOnce() {
    move || {
        let _ = activate.send(());
    }
}

async fn start(request: Request, mut commands: Commands) -> Result<()> {
    if request.plugin != PLUGIN_ID {
        return Err("protocol");
    }
    if request.value("mode")? != mode_name(request.lan) {
        return Err("config");
    }
    let lan = request.lan.then(|| Lan::new(&request)).transpose()?;
    let mut guest = None;
    if !request.lan && request.role == Role::Join {
        let (controls, room_commands) = mpsc::channel(8);
        guest = Some((Guest::new(&request, commands)?, controls));
        commands = room_commands;
    }
    let session = steam::prepare(&request).await?;
    let open = steam::open(session, &request, commands);
    if request.role == Role::Host
        && let Some(lan) = lan
    {
        return lan
            .host_when_ready(async {
                let (Room::Host { code, incoming, .. }, activate) = open.await? else {
                    unreachable!()
                };
                Ok((code, incoming, activate_room(activate)))
            })
            .await;
    }
    let (room, activate) = open.await?;
    let on_ready = activate_room(activate);
    match room {
        Room::Guest(link) => {
            if let Some(lan) = lan {
                return lan.join(link, on_ready).await;
            }
            let (guest, controls) = guest.unwrap();
            guest.run(link, on_ready, Some(controls)).await
        }
        Room::Host {
            code,
            incoming,
            ports,
        } => {
            ready(Some(&code), "127.0.0.1");
            on_ready();
            forwarding::host_room(incoming, ports).await
        }
    }
}

fn main() {
    run_plugin(SteamProvider, start);
}
