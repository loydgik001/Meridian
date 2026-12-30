mod account;
mod invite;
mod lobby;
mod network;
mod session;
mod steam;

use multiplayer_sdk::{
    AccountAction, Commands, Event, Identity, Lobby, Provider, Relay, Request, Result, Role, emit,
    room, run_plugin,
};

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
        let account = account::identity().await;
        if action == AccountAction::Login && !account.online {
            emit(Event::Authorize {
                url: "steam://open/main".into(),
            });
        }
        Ok(account)
    }

    async fn browse(&self) -> Result<Vec<Lobby>> {
        lobby::browse()
    }

    async fn relays(&self) -> Result<Vec<Relay>> {
        network::relays().await
    }
}

async fn start(request: Request, commands: Commands) -> Result<()> {
    if request.plugin != PLUGIN_ID {
        return Err("protocol");
    }
    if request.value("mode")? != mode_name(request.lan) {
        return Err("config");
    }
    let session = steam::prepare(&request).await?;
    let login = session.login.clone();
    let result = room::run(&request, commands, "127.0.0.1", async |controls| {
        steam::open(session, &request, controls).await
    })
    .await;
    // A stopped listener closes the shared room's incoming channel.
    if request.role == Role::Host && result == Err("disconnected") {
        login.check_session()?;
    }
    result
}

fn main() {
    run_plugin(SteamProvider, start);
}
