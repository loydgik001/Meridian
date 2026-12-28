use crate::{
    Commands, Request, Result, Role, Room,
    forwarding::{self, Guest},
    lan::Lan,
    ready,
};
use tokio::sync::{mpsc, oneshot};

fn activate(signal: oneshot::Sender<()>) -> impl FnOnce() {
    move || {
        let _ = signal.send(());
    }
}

/// Drive a room over either shared ports or an IPv4 LAN. The transport stays
/// alive until this future completes. A LAN host is published only after setup.
pub async fn run(
    request: &Request,
    commands: Commands,
    address: &str,
    open: impl AsyncFnOnce(Commands) -> Result<(Room, oneshot::Sender<()>)>,
) -> Result<()> {
    match (request.role, request.lan) {
        (Role::Host, true) => {
            Lan::new(request)?
                .host_when_ready(async {
                    let (Room::Host { code, incoming, .. }, signal) = open(commands).await? else {
                        return Err("protocol");
                    };
                    Ok((code, incoming, activate(signal)))
                })
                .await
        }
        (Role::Join, true) => {
            let lan = Lan::new(request)?;
            let (Room::Guest(link), signal) = open(commands).await? else {
                return Err("protocol");
            };
            lan.join(link, activate(signal)).await
        }
        (Role::Host, false) => {
            let (
                Room::Host {
                    code,
                    incoming,
                    ports,
                },
                signal,
            ) = open(commands).await?
            else {
                return Err("protocol");
            };
            ready(Some(&code), address);
            activate(signal)();
            forwarding::host_room(incoming, ports).await
        }
        (Role::Join, false) => {
            let (controls, room_commands) = mpsc::channel(8);
            let guest = Guest::new(request, commands)?;
            let (Room::Guest(link), signal) = open(room_commands).await? else {
                return Err("protocol");
            };
            guest.run(link, activate(signal), Some(controls)).await
        }
    }
}
