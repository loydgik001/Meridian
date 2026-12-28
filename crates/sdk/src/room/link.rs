use super::{Connection, Input, Rejection};
use crate::{Event, Link, LinkInfo, LinkRoute, Packet, Result, emit};
use tokio::sync::{mpsc, oneshot, watch};

// Distinct from room controls (0xff), IPv4, forwarding and handshake messages.
const REJECT: u8 = 0xfe;
const REASONS: &[Rejection] = &[
    Rejection::Invite,
    Rejection::Locked,
    Rejection::Full,
    Rejection::FriendsOnly,
    Rejection::AnonymousDenied,
    Rejection::Retry,
    Rejection::Kicked,
    Rejection::Banned,
];

fn rejection(bytes: &[u8]) -> Option<Rejection> {
    let [REJECT, code] = bytes else { return None };
    REASONS.get(usize::from(*code)).copied()
}

/// Wrap a message transport that already authenticates each remote endpoint.
/// The bridge must deliver reliable frames only until admission, and reserve 0xfe
/// for disconnect reasons. Route changes are local observations, never peer claims.
pub struct LinkConnection {
    link: Link,
    routes: watch::Receiver<Option<LinkRoute>>,
    admission: Option<oneshot::Sender<()>>,
}

impl LinkConnection {
    pub fn new(link: Link, routes: watch::Receiver<Option<LinkRoute>>) -> Self {
        Self {
            link,
            routes,
            admission: None,
        }
    }

    pub fn on_admitted(mut self, signal: oneshot::Sender<()>) -> Self {
        self.admission = Some(signal);
        self
    }
}

async fn report_routes(
    mut listed: watch::Receiver<Option<u64>>,
    routes: &mut watch::Receiver<Option<LinkRoute>>,
) {
    let Ok(member) = listed
        .wait_for(Option::is_some)
        .await
        .map(|value| value.unwrap())
    else {
        return;
    };
    loop {
        emit(Event::Link(LinkInfo {
            id: member.to_string(),
            route: *routes.borrow_and_update(),
            ..Default::default()
        }));
        if routes.changed().await.is_err() {
            return;
        }
    }
}

impl Connection for LinkConnection {
    fn send(&mut self, bytes: &[u8]) -> Result<()> {
        self.link
            .tx
            .try_send(Packet::Reliable(bytes.to_vec()))
            .map_err(|_| "disconnected")
    }

    async fn receive(&mut self) -> Result<Vec<u8>> {
        let bytes = self.link.rx.recv().await.ok_or("disconnected")?;
        if let Some(reason) = rejection(&bytes) {
            return Err(reason.error());
        }
        if bytes.len() > 1024 {
            return Err("protocol");
        }
        Ok(bytes)
    }

    fn reject(mut self, reason: Rejection) {
        let code = REASONS.iter().position(|&kind| kind == reason).unwrap() as u8;
        let _ = self.send(&[REJECT, code]);
    }

    async fn pump(
        &mut self,
        mut input: Input,
        mut output: mpsc::Receiver<Packet>,
    ) -> Option<Rejection> {
        if let Some(signal) = self.admission.take() {
            let _ = signal.send(());
        }
        let listed = input.listed_peer.subscribe();
        let sink = input.data.clone();
        let receive = async {
            while let Some(bytes) = self.link.rx.recv().await {
                if let Some(reason) = rejection(&bytes) {
                    return Some(reason);
                }
                if bytes.first() == Some(&super::CONTROL) {
                    input.try_send(&bytes).ok()?;
                } else {
                    if bytes.len() > 65_536 {
                        return None;
                    }
                    input.data.send(bytes).await.ok()?;
                }
            }
            None
        };
        let send = async {
            while let Some(packet) = output.recv().await {
                self.link.tx.send(packet).await.ok()?;
            }
            None
        };
        tokio::select! {
            _ = sink.closed() => None,
            result = receive => result,
            result = send => result,
            // A transport may have only a single route sample for the entire session.
            _ = async { report_routes(listed, &mut self.routes).await; std::future::pending::<()>().await } => unreachable!(),
        }
    }
}
