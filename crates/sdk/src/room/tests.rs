#[cfg(feature = "overlay")]
mod overlay;

use super::*;
use crate::{
    Command, Request, Role, Room,
    capabilities::{Implementation, Purpose, RoomCapabilities},
};
use std::collections::HashMap;
use tokio::{task::LocalSet, time::timeout};

struct Player(u64);

impl Platform for Player {
    fn id(&self) -> u64 {
        self.0
    }
    fn name(&self) -> &str {
        "Player"
    }
}

struct Pipe {
    tx: mpsc::UnboundedSender<Result<Vec<u8>>>,
    rx: mpsc::UnboundedReceiver<Result<Vec<u8>>>,
}

impl Connection for Pipe {
    fn send(&mut self, bytes: &[u8]) -> Result<()> {
        self.tx.send(Ok(bytes.to_vec())).map_err(|_| "disconnected")
    }

    async fn receive(&mut self) -> Result<Vec<u8>> {
        self.rx.recv().await.ok_or("disconnected")?
    }

    fn reject(self, reason: Rejection) {
        let _ = self.tx.send(Err(reason.error()));
    }

    async fn pump(
        &mut self,
        mut input: Input,
        mut output: mpsc::Receiver<Packet>,
    ) -> Option<Rejection> {
        loop {
            tokio::select! {
                _ = input.closed() => return None,
                incoming = self.receive() => match incoming {
                    Ok(bytes) => input.try_send(&bytes).ok()?,
                    Err("kicked") => return Some(Rejection::Kicked),
                    Err("banned") => return Some(Rejection::Banned),
                    Err(_) => return None,
                },
                outgoing = output.recv() => {
                    let (Packet::Reliable(bytes) | Packet::Datagram(bytes)) = outgoing?;
                    self.send(&bytes).ok()?;
                }
            }
        }
    }
}

fn request(role: Role, password: &str) -> Request {
    Request {
        protocol: crate::PROTOCOL,
        plugin: "pipe".into(),
        role,
        ports: Vec::new(),
        lan: false,
        purposes: HashMap::from([(Purpose::RoomPassword, "pin".into())]),
        room: Some(RoomCapabilities {
            implementation: Implementation::Core,
            members: true,
            latency: true,
            moderation: true,
            chat: true,
            password: true,
        }),
        forwarding: None,
        config: HashMap::from([
            ("pin".into(), password.into()),
            ("passwordAttempts".into(), "1".into()),
        ]),
    }
}

async fn connect(peers: &mpsc::Sender<(u64, Pipe)>, id: u64, password: &str) -> Result<Link> {
    let (tx, host_rx) = mpsc::unbounded_channel();
    let (host_tx, rx) = mpsc::unbounded_channel();
    peers
        .send((
            id,
            Pipe {
                tx: host_tx,
                rx: host_rx,
            },
        ))
        .await
        .map_err(|_| "disconnected")?;
    let (_, commands) = mpsc::channel(1);
    let (room, activate) = join(
        Player(id),
        1,
        "game".into(),
        Pipe { tx, rx },
        &request(Role::Join, password),
        commands,
    )
    .await?;
    let Room::Guest(link) = room else { panic!() };
    activate.send(()).unwrap();
    Ok(link)
}

#[tokio::test]
async fn protected_room_releases_a_disconnected_player_and_keeps_other_ids_independent() {
    let session = async {
        let (peers, pending) = mpsc::channel(4);
        let (send, commands) = mpsc::channel(4);
        let (room, activate) = host(
            Player(1),
            "game".into(),
            pending,
            &request(Role::Host, "123"),
            commands,
        )
        .await
        .unwrap();
        let Room::Host {
            mut incoming,
            mut ports,
            ..
        } = room
        else {
            panic!()
        };
        activate.send(()).unwrap();
        // Commands can have been queued before an invitation provider goes offline.
        send.send(Command::Friends).await.unwrap();
        send.send(Command::Invite { id: "2".into() }).await.unwrap();
        send.send(Command::Ports { ports: vec![] }).await.unwrap();
        ports.changed().await.unwrap();
        assert!(matches!(connect(&peers, 2, "wrong").await, Err("locked")));
        assert!(matches!(connect(&peers, 2, "123").await, Err("retry")));
        let mut guest = connect(&peers, 3, "123").await.unwrap();
        let mut host = incoming.recv().await.unwrap();
        assert!(matches!(connect(&peers, 3, "123").await, Err("full")));
        send.send(Command::Chat {
            text: "hello".into(),
        })
        .await
        .unwrap();
        host.tx.send(Packet::Reliable(vec![42])).await.unwrap();
        assert_eq!(guest.rx.recv().await, Some(vec![42]));
        drop(guest);
        assert_eq!(host.rx.recv().await, None);
        send.send(Command::Configure {
            config: HashMap::from([("pin".into(), "456".into())]),
        })
        .await
        .unwrap();
        send.send(Command::Ports { ports: vec![] }).await.unwrap();
        ports.changed().await.unwrap();
        let _rejoined = connect(&peers, 3, "456").await.unwrap();
        assert!(incoming.recv().await.is_some());
    };
    timeout(Duration::from_secs(3), LocalSet::new().run_until(session))
        .await
        .unwrap();
}

#[tokio::test]
async fn removal_closes_only_the_target_and_bans_block_reentry_until_revoked() {
    let session = async {
        let (peers, pending) = mpsc::channel(4);
        let (send, commands) = mpsc::channel(4);
        let (room, activate) = host(
            Player(1),
            "game".into(),
            pending,
            &request(Role::Host, "123"),
            commands,
        )
        .await
        .unwrap();
        let Room::Host {
            mut incoming,
            mut ports,
            ..
        } = room
        else {
            panic!()
        };
        activate.send(()).unwrap();
        let mut other = connect(&peers, 2, "123").await.unwrap();
        let other_host = incoming.recv().await.unwrap();
        let mut guest = connect(&peers, 3, "123").await.unwrap();
        let mut guest_host = incoming.recv().await.unwrap();
        for id in ["1", "02", "missing"] {
            send.send(Command::Ban { id: id.into() }).await.unwrap();
        }
        send.send(Command::Kick { id: "3".into() }).await.unwrap();
        assert_eq!(guest_host.rx.recv().await, None);
        assert_eq!(guest.rx.recv().await, None);
        assert!(guest_host.tx.is_closed() && guest.tx.is_closed());

        let mut rejoined = connect(&peers, 3, "123").await.unwrap();
        let mut rejoined_host = incoming.recv().await.unwrap();
        send.send(Command::Ban { id: "3".into() }).await.unwrap();
        assert_eq!(rejoined.rx.recv().await, None);
        assert_eq!(rejoined_host.rx.recv().await, None);
        assert!(matches!(connect(&peers, 3, "123").await, Err("banned")));
        other_host
            .tx
            .send(Packet::Reliable(vec![42]))
            .await
            .unwrap();
        assert_eq!(other.rx.recv().await, Some(vec![42]));

        send.send(Command::Unban { id: "3".into() }).await.unwrap();
        send.send(Command::Ports { ports: vec![] }).await.unwrap();
        ports.changed().await.unwrap();
        let mut allowed = connect(&peers, 3, "123").await.unwrap();
        let _allowed_host = incoming.recv().await.unwrap();
        drop(incoming);
        assert_eq!(allowed.rx.recv().await, None);
        assert_eq!(other.rx.recv().await, None);
    };
    timeout(Duration::from_secs(3), LocalSet::new().run_until(session))
        .await
        .unwrap();
}
