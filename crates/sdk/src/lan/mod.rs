//! Shared IPv4 LAN over authenticated links. The host owns the subnet and each guest's address.
mod adapter;
pub mod network;
#[cfg(test)]
mod tests;
mod traffic;

use crate::{Event, Link, Packet, Request, Result, emit, peers, ready};
use std::{collections::VecDeque, future::poll_fn, net::Ipv4Addr, task::Poll, time::Duration};
use tokio::{sync::mpsc, time::timeout};
use traffic::{Frame, Policy};
use uuid::Uuid;

// Success is one byte (1). A failure is a one-byte length followed by a typed JSON pair.
#[cfg(any(windows, test))]
#[doc(hidden)]
pub mod setup {
    use serde::{Deserialize, Serialize};

    #[derive(Debug, Copy, Clone, Serialize, Deserialize, PartialEq)]
    pub enum Stage {
        WintunLoad,
        AdapterCreate,
        SessionStart,
        AdapterIndex,
        SystemRoot,
        NetshAddress,
        NetshMetric,
        NetshMtu,
    }

    #[derive(Debug, Serialize, Deserialize, PartialEq)]
    pub enum Cause {
        Win32(u32),
        Exit(u32),
        Unavailable,
    }

    impl From<std::io::Error> for Cause {
        fn from(error: std::io::Error) -> Self {
            match error.raw_os_error() {
                Some(code) if code != 0 => Self::Win32(code as u32),
                _ => Self::Unavailable,
            }
        }
    }
}

pub struct Lan {
    policy: Policy,
}

impl Lan {
    pub fn new(request: &Request) -> Result<Self> {
        if !request.lan {
            return Err("config");
        }
        Ok(Self {
            policy: Policy::read(request)?,
        })
    }

    /// Activate the room only after the host adapter is configured.
    pub async fn host(
        self,
        code: String,
        incoming: mpsc::Receiver<Link>,
        on_ready: impl FnOnce(),
    ) -> Result<()> {
        self.host_when_ready(async { Ok((code, incoming, on_ready)) })
            .await
    }

    /// Open a discoverable room only once the adapter can accept players.
    pub async fn host_when_ready<C: FnOnce()>(
        self,
        open: impl Future<Output = Result<(String, mpsc::Receiver<Link>, C)>>,
    ) -> Result<()> {
        let net = self
            .policy
            .subnet
            .unwrap_or_else(|| Uuid::new_v4().as_bytes()[0]);
        let ip = Ipv4Addr::new(10, 214, net, 1);
        adapter::run(
            ip,
            self.policy.discovery,
            self.policy.mtu,
            |nic| async move {
                let (code, incoming, on_ready) = open.await?;
                ready(Some(&code), &ip.to_string());
                emit(Event::Lan {
                    local: ip,
                    peers: Vec::new(),
                });
                on_ready();
                self.route_host(net, nic, incoming).await
            },
        )
        .await
    }

    /// Wait for the assigned address and report the host's game address.
    pub async fn join(self, mut remote: Link, on_ready: impl FnOnce()) -> Result<()> {
        let (net, id) = timeout(Duration::from_secs(12), assignment(&mut remote.rx))
            .await
            .unwrap_or(Err("timeout"))
            .inspect_err(|error| eprintln!("[lan.adapter] stage=assignment error={error}"))?;
        let ip = Ipv4Addr::new(10, 214, net, id);
        let host = remote.tx.clone();
        let mut stage = "elevation_or_setup";
        let session = adapter::run(ip, self.policy.discovery, self.policy.mtu, |nic| {
            stage = "routing";
            async move {
                let host = Ipv4Addr::new(10, 214, net, 1);
                ready(None, &host.to_string());
                emit(Event::Lan {
                    local: ip,
                    peers: vec![host],
                });
                on_ready();
                self.route_guest(net, id, nic, remote).await
            }
        });
        // The host can leave while Windows is waiting for elevation.
        tokio::select! {
            biased;
            _ = host.closed() => Err("disconnected"),
            result = session => result,
        }
        .inspect_err(|error| {
            if *error == "disconnected" {
                eprintln!("[lan.adapter] stage={stage} error=host_disconnected");
            }
        })
    }

    async fn route_host(
        mut self,
        net: u8,
        nic: Link,
        mut incoming: mpsc::Receiver<Link>,
    ) -> Result<()> {
        let mut links = VecDeque::from([(1, nic)]);
        loop {
            tokio::select! {
                peer = incoming.recv() => {
                    let link = peer.ok_or_else(|| {
                        eprintln!("[lan.adapter] stage=host_routing error=incoming_closed");
                        "disconnected"
                    })?;
                    let Some(id) = (2..=254).find(|id| !links.iter().any(|(other, _)| other == id)) else { continue; };
                    let assignment = Packet::Reliable(vec![10, 214, net, id]);
                    if link.tx.try_send(assignment).is_ok() {
                        links.push_back((id, link));
                        report_links(net, &links);
                    }
                }
                (from, packet) = next_packet(&mut links) => {
                    let Some(bytes) = packet else {
                        if from == 1 { return Err("adapter"); }
                        links.retain(|(id, _)| *id != from);
                        self.policy.disconnected(from);
                        report_links(net, &links);
                        continue;
                    };
                    let Some(frame) = Frame::parse(&bytes, net, Some(from)) else { continue; };
                    if from == 1 && !self.policy.allows(&frame) { continue; }
                    let mut sent = false;
                    for (id, link) in &links {
                        // Local inbound rules apply only to packets entering our own adapter.
                        if frame.targets(*id) && (*id != 1 || self.policy.receives(&frame)) {
                            sent |= link.tx.try_send(Packet::Datagram(bytes.clone())).is_ok();
                        }
                    }
                    if from == 1 && sent {
                        self.policy.sent(&frame);
                    }
                }
            }
        }
    }

    async fn route_guest(mut self, net: u8, id: u8, mut nic: Link, mut remote: Link) -> Result<()> {
        loop {
            tokio::select! {
                bytes = nic.rx.recv() => {
                    let bytes = bytes.ok_or("adapter")?;
                    if let Some(frame) = Frame::parse(&bytes, net, Some(id))
                        && self.policy.allows(&frame)
                        && remote.tx.try_send(Packet::Datagram(bytes)).is_ok()
                    {
                        self.policy.sent(&frame);
                    }
                }
                bytes = remote.rx.recv() => {
                    let bytes = bytes.ok_or("disconnected")?;
                    if let Some(frame) = Frame::parse(&bytes, net, None)
                        && frame.targets(id)
                        && self.policy.receives(&frame)
                    {
                        let _ = nic.tx.try_send(Packet::Datagram(bytes));
                    }
                }
            }
        }
    }
}

fn report_links(net: u8, links: &VecDeque<(u8, Link)>) {
    let mut addresses = links
        .iter()
        .filter(|(id, _)| *id != 1)
        .map(|(id, _)| Ipv4Addr::new(10, 214, net, *id))
        .collect::<Vec<_>>();
    addresses.sort_unstable();
    peers(addresses.len());
    emit(Event::Lan {
        local: Ipv4Addr::new(10, 214, net, 1),
        peers: addresses,
    });
}

// Round-robin polling gives busy peers equal turns and drops all receivers with the router.
async fn next_packet(links: &mut VecDeque<(u8, Link)>) -> (u8, Option<Vec<u8>>) {
    poll_fn(|cx| {
        for _ in 0..links.len() {
            links.rotate_left(1);
            let (id, link) = links.front_mut().unwrap();
            if link.tx.is_closed() {
                return Poll::Ready((*id, None));
            }
            if let Poll::Ready(packet) = link.rx.poll_recv(cx) {
                return Poll::Ready((*id, packet));
            }
        }
        Poll::Pending
    })
    .await
}

async fn assignment(input: &mut mpsc::Receiver<Vec<u8>>) -> Result<(u8, u8)> {
    // An unreliable game announcement can arrive before the reliable assignment.
    while let Some(message) = input.recv().await {
        match message[..] {
            [10, 214, net, id @ 2..=254] => return Ok((net, id)),
            [0x45, ..] if message.len() >= 28 => continue,
            _ => return Err("protocol"),
        }
    }
    Err("disconnected")
}
