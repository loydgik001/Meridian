use super::{Forward, LIST, Out, forward, listen_tcp, listen_udp, until_closed};
use crate::{
    Command, Commands, Endpoint, Event, Link, Offer, Request, Result, Transport,
    capabilities::Forwarding, emit, ready,
};
use std::{
    collections::{HashMap, HashSet},
    net::Ipv4Addr,
    num::NonZeroU16,
    sync::{Arc, atomic::AtomicU32},
};
use tokio::{
    net::{TcpListener, UdpSocket},
    sync::mpsc,
};

/// Owns this session's offers, decisions, listeners, and active game flows.
pub struct Guest {
    commands: Commands,
    capabilities: Forwarding,
    address: Ipv4Addr,
    auto_approve: bool,
    remember: bool,
    choices: HashMap<Endpoint, Option<NonZeroU16>>,
    offers: Vec<Offer>,
    routes: HashMap<Endpoint, Forward>,
    // Late packets from a previous binding must not reach a newly mapped game.
    next_flow: Arc<AtomicU32>,
}

impl Guest {
    /// Read binding options before connecting to the room.
    pub fn new(request: &Request, commands: Commands) -> Result<Self> {
        let config = &request.config;
        let capabilities = request.forwarding.ok_or("config")?;
        let address = config
            .get("bindAddress")
            .map_or("127.0.0.1", String::as_str)
            .parse::<Ipv4Addr>()
            .map_err(|_| "config")?;
        if !(address.is_loopback() || address.is_private() || address.is_link_local()) {
            return Err("config");
        }
        let flag = |key: &str, default| {
            config.get(key).map_or(Ok(default), |value| {
                value.parse::<bool>().map_err(|_| "config")
            })
        };
        Ok(Self {
            commands,
            capabilities,
            address,
            auto_approve: !capabilities.approval || flag("autoApprove", false)?,
            remember: capabilities.approval && flag("rememberApprovals", true)?,
            choices: HashMap::new(),
            offers: Vec::new(),
            routes: HashMap::new(),
            next_flow: Arc::new(AtomicU32::new(1)),
        })
    }

    async fn update(&mut self, bytes: &[u8], out: &Out) -> Result<()> {
        let mut endpoints: Vec<Endpoint> = serde_json::from_slice(bytes).map_err(|_| "protocol")?;
        let mut added: HashSet<_> = endpoints.iter().copied().collect();
        if self.capabilities.check_count(endpoints.len()).is_err()
            || (self.capabilities.port_selection == crate::capabilities::PortSelection::Fixed
                && !self.offers.is_empty()
                && (self.offers.len() != endpoints.len()
                    || self
                        .offers
                        .iter()
                        .any(|offer| !added.contains(&offer.endpoint))))
            || added.len() != endpoints.len()
            || endpoints
                .iter()
                .any(|e| !self.capabilities.supports(e.protocol))
        {
            return Err("protocol");
        }
        for offer in &self.offers {
            if !added.contains(&offer.endpoint)
                && let Some(route) = self.routes.remove(&offer.endpoint)
            {
                route.close().await;
            }
        }
        self.offers.retain(|offer| added.remove(&offer.endpoint));
        // A remembered remap gets first choice of its port over new automatic bindings.
        endpoints.sort_unstable_by_key(|endpoint| !self.choices.contains_key(endpoint));
        for endpoint in endpoints {
            if !added.contains(&endpoint) {
                continue;
            }
            self.offers.push(Offer {
                endpoint,
                local: None,
                failed: false,
                declined: self.choices.get(&endpoint) == Some(&None),
            });
            let local = self
                .choices
                .get(&endpoint)
                .copied()
                .unwrap_or(self.auto_approve.then_some(endpoint.port));
            if local.is_some() {
                self.bind(endpoint, local, out).await;
            }
        }
        self.offers.sort_unstable_by_key(|offer| {
            (
                offer.endpoint.port,
                offer.endpoint.protocol == Transport::Udp,
            )
        });
        Ok(())
    }

    async fn bind(&mut self, endpoint: Endpoint, local: Option<NonZeroU16>, out: &Out) {
        let Some(offer) = self
            .offers
            .iter_mut()
            .find(|offer| offer.endpoint == endpoint)
        else {
            return;
        };
        offer.declined = local.is_none();
        offer.failed = false;
        if offer.local != local {
            // Keep the working listener until its replacement owns the new port.
            let previous = if let Some(port) = local {
                let Ok(route) = Forward::listen(
                    endpoint,
                    (self.address, port.get()),
                    out.clone(),
                    self.next_flow.clone(),
                )
                .await
                else {
                    offer.failed = true;
                    return;
                };
                self.routes.insert(endpoint, route)
            } else {
                self.routes.remove(&endpoint)
            };
            if let Some(previous) = previous {
                previous.close().await;
            }
            offer.local = local;
        }
        if self.remember {
            if self.auto_approve && local == Some(endpoint.port) {
                self.choices.remove(&endpoint);
            } else {
                self.choices.insert(endpoint, local);
            }
        }
    }

    fn bindings(&self) -> Vec<Endpoint> {
        self.offers
            .iter()
            .filter_map(|offer| {
                Some(Endpoint {
                    protocol: offer.endpoint.protocol,
                    port: offer.local?,
                })
            })
            .collect()
    }

    /// Invoke `on_ready` after publishing the first ready event. Optional room controls
    /// receive commands unrelated to local port approval.
    pub async fn run(
        self,
        link: Link,
        on_ready: impl FnOnce(),
        controls: Option<mpsc::Sender<Command>>,
    ) -> Result<()> {
        until_closed(link.tx.clone(), self.listen(link, Some(on_ready), controls)).await
    }

    /// Attach to an established room without announcing a second ready event.
    pub async fn attach(self, link: Link) -> Result<()> {
        until_closed(link.tx.clone(), self.listen(link, None::<fn()>, None)).await
    }

    async fn listen(
        mut self,
        mut link: Link,
        mut activate: Option<impl FnOnce()>,
        controls: Option<mpsc::Sender<Command>>,
    ) -> Result<()> {
        loop {
            tokio::select! {
                data = link.rx.recv() => {
                    let data = data.ok_or("disconnected")?;
                    let Some(list) = data.strip_prefix(&[LIST]) else {
                        forward(&self.routes, &data).await?;
                        continue;
                    };
                    self.update(list, &link.tx).await?;
                    if let Some(on_ready) = activate.take() {
                        ready(None, &self.address.to_string());
                        on_ready();
                    }
                }
                command = self.commands.recv(), if activate.is_none() => {
                    match command.ok_or("disconnected")? {
                        Command::Bind { endpoint, local } => self.bind(endpoint, local, &link.tx).await,
                        other => {
                            controls.as_ref().ok_or("protocol")?.send(other).await.map_err(|_| "disconnected")?;
                            continue;
                        }
                    }
                }
            }
            if self.capabilities.approval {
                emit(Event::Offers {
                    items: self.offers.clone(),
                });
            }
            emit(Event::Bindings {
                ports: self.bindings(),
            });
        }
    }
}

impl Forward {
    async fn listen(
        endpoint: Endpoint,
        local: (Ipv4Addr, u16),
        out: Out,
        next: Arc<AtomicU32>,
    ) -> std::io::Result<Self> {
        let (input, rx) = mpsc::channel(64);
        let port = endpoint.port.get();
        Ok(match endpoint.protocol {
            Transport::Tcp => Self::spawn(
                input,
                listen_tcp(TcpListener::bind(local).await?, port, out, rx, next),
            ),
            Transport::Udp => Self::spawn(
                input,
                listen_udp(UdpSocket::bind(local).await?, port, out, rx, next),
            ),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn guest(options: &[(&str, &str)]) -> Result<Guest> {
        Guest::new(&super::super::tests::request(options), mpsc::channel(1).1)
    }

    fn tcp(listener: &TcpListener) -> Endpoint {
        Endpoint {
            protocol: Transport::Tcp,
            port: listener.local_addr().unwrap().port().try_into().unwrap(),
        }
    }

    #[test]
    fn accepts_only_local_or_lan_ipv4_and_boolean_flags() {
        let defaults = guest(&[]).unwrap();
        assert_eq!(defaults.address, Ipv4Addr::LOCALHOST);
        assert!(defaults.remember && !defaults.auto_approve);
        for address in ["192.168.1.8", "169.254.8.8"] {
            assert!(guest(&[("bindAddress", address)]).is_ok());
        }
        for invalid in ["0.0.0.0", "203.0.113.1", "localhost", "::1"] {
            assert!(guest(&[("bindAddress", invalid)]).is_err());
        }
        assert!(guest(&[("autoApprove", "yes")]).is_err());
    }

    #[tokio::test]
    async fn remap_survives_conflicts_and_withdrawal_until_revoked() {
        let mut guest = guest(&[]).unwrap();
        let (out, _packets) = mpsc::channel(8);
        let blocker = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let remote = tcp(&blocker);
        let local = tcp(&TcpListener::bind("127.0.0.1:0").await.unwrap());
        let list = serde_json::to_vec(&[remote]).unwrap();
        guest.update(&list, &out).await.unwrap();
        assert!(!guest.offers[0].failed && guest.bindings().is_empty());
        guest.bind(remote, Some(remote.port), &out).await;
        assert!(guest.offers[0].failed && guest.bindings().is_empty());
        guest.bind(remote, Some(local.port), &out).await;
        assert!(!guest.offers[0].failed);
        assert_eq!(guest.bindings(), [local]);
        guest.bind(remote, Some(remote.port), &out).await;
        assert!(guest.offers[0].failed);
        assert_eq!(guest.bindings(), [local]);
        guest.update(b"[]", &out).await.unwrap();
        assert!(guest.offers.is_empty());
        guest.bind(remote, Some(remote.port), &out).await;
        guest.update(&list, &out).await.unwrap();
        assert_eq!(guest.bindings(), [local]);
        guest.bind(remote, None, &out).await;
        guest.update(b"[]", &out).await.unwrap();
        guest.update(&list, &out).await.unwrap();
        assert!(guest.bindings().is_empty());
        assert!(guest.offers[0].declined);
        TcpListener::bind((Ipv4Addr::LOCALHOST, local.port.get()))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn repeated_lists_keep_decisions_but_session_memory_is_optional() {
        let (out, _packets) = mpsc::channel(8);
        let remote = tcp(&TcpListener::bind("127.0.0.1:0").await.unwrap());
        let list = serde_json::to_vec(&[remote]).unwrap();
        let mut manual = guest(&[("rememberApprovals", "false")]).unwrap();
        manual.update(&list, &out).await.unwrap();
        manual.bind(remote, Some(remote.port), &out).await;
        manual.update(&list, &out).await.unwrap();
        assert_eq!(manual.bindings(), [remote]);
        manual.update(b"[]", &out).await.unwrap();
        manual.update(&list, &out).await.unwrap();
        assert!(manual.bindings().is_empty());

        let mut auto = guest(&[("autoApprove", "true")]).unwrap();
        auto.update(&list, &out).await.unwrap();
        assert_eq!(auto.bindings(), [remote]);
        auto.bind(remote, None, &out).await;
        auto.update(&list, &out).await.unwrap();
        assert!(auto.bindings().is_empty());
        auto.update(b"[]", &out).await.unwrap();
        auto.update(&list, &out).await.unwrap();
        assert!(auto.bindings().is_empty());
    }
}
