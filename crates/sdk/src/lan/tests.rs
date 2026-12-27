use super::*;
use crate::Role;

pub(super) fn request(options: &[(&str, &str)]) -> Request {
    let defaults = [
        ("mtu", "1280"),
        ("discovery", "true"),
        ("broadcast", "true"),
        ("multicast", "true"),
        ("icmp", "true"),
        ("firewall", "true"),
        ("allowOnly", "false"),
        ("blockSharing", "true"),
        ("blockRemote", "true"),
        ("blockNames", "true"),
        ("blockServices", "true"),
    ];
    Request {
        protocol: crate::PROTOCOL,
        plugin: "virtual-lan".into(),
        role: Role::Host,
        ports: vec![],
        lan: true,
        purposes: Default::default(),
        room: None,
        forwarding: None,
        config: defaults
            .iter()
            .chain(options)
            .map(|&(k, v)| (k.into(), v.into()))
            .collect(),
    }
}

pub(super) fn udp(source: u8, target: u8, from: u16, to: u16) -> [u8; 28] {
    let mut bytes = [0u8; 28];
    bytes[0] = 0x45;
    bytes[3] = 28;
    bytes[9] = 17;
    bytes[12..20].copy_from_slice(&[10, 214, 8, source, 10, 214, 8, target]);
    bytes[20..22].copy_from_slice(&from.to_be_bytes());
    bytes[22..24].copy_from_slice(&to.to_be_bytes());
    bytes[25] = 8;
    bytes
}

#[tokio::test]
async fn an_early_discovery_frame_cannot_replace_the_assigned_address() {
    let (tx, mut rx) = mpsc::channel(3);
    let mut discovery = vec![0x45; 28];
    discovery[16..20].fill(255);
    tx.try_send(discovery).unwrap();
    tx.try_send(vec![10, 214, 255, 3]).unwrap();
    tx.try_send(vec![10, 214, 8, 1]).unwrap();
    drop(tx);
    assert_eq!(assignment(&mut rx).await, Ok((255, 3)));
    assert_eq!(assignment(&mut rx).await, Err("protocol"));
}

async fn add_peer(
    incoming: &mpsc::Sender<Link>,
    id: u8,
) -> (mpsc::Sender<Vec<u8>>, mpsc::Receiver<Packet>) {
    let (link, input, mut output) = Link::channel(1);
    incoming.send(link).await.unwrap();
    assert!(
        matches!(output.recv().await, Some(Packet::Reliable(bytes)) if bytes == [10, 214, 8, id])
    );
    (input, output)
}

async fn expect_packet(output: &mut mpsc::Receiver<Packet>, expected: [u8; 28]) {
    let Some(Packet::Datagram(bytes)) = output.recv().await else {
        panic!("missing LAN packet");
    };
    assert_eq!(bytes, expected);
}

#[tokio::test]
async fn host_routes_around_a_stalled_peer_and_reuses_disconnected_addresses() {
    timeout(Duration::from_secs(3), async {
        let lan = Lan::new(&request(&[("blockPorts", "27015")])).unwrap();
        let (nic, local, mut host) = Link::channel(4);
        let (incoming, clients) = mpsc::channel(4);
        let server = tokio::spawn(lan.route_host(8, nic, clients));
        let (alice, mut first) = add_peer(&incoming, 2).await;
        let (bob, mut second) = add_peer(&incoming, 3).await;
        let (_slow, _unread) = add_peer(&incoming, 4).await;

        let direct = udp(2, 3, 50000, 27015);
        alice.send(udp(4, 3, 50000, 27015).to_vec()).await.unwrap();
        alice.send(direct.to_vec()).await.unwrap();
        expect_packet(&mut second, direct).await;
        alice.send(udp(2, 1, 50000, 27015).to_vec()).await.unwrap();
        for destination in [[10, 214, 8, 255], [255; 4], [239, 1, 2, 3]] {
            let mut discovery = udp(2, 255, 50000, 27016);
            discovery[16..20].copy_from_slice(&destination);
            alice.send(discovery.to_vec()).await.unwrap();
            expect_packet(&mut host, discovery).await;
            expect_packet(&mut second, discovery).await;
        }

        drop(alice);
        assert!(first.recv().await.is_none());
        let (replacement, mut new_guest) = add_peer(&incoming, 2).await;
        let reply = udp(1, 2, 27015, 50000);
        local.send(reply.to_vec()).await.unwrap();
        expect_packet(&mut new_guest, reply).await;
        drop(local);
        assert_eq!(server.await.unwrap(), Err("adapter"));
        assert!(bob.is_closed() && replacement.is_closed());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn guest_forwards_its_own_packets_and_only_matching_replies_in_strict_mode() {
    timeout(Duration::from_secs(3), async {
        let mut config = request(&[("allowOnly", "true")]);
        config.role = Role::Join;
        let lan = Lan::new(&config).unwrap();
        let (nic, local, mut inbound) = Link::channel(4);
        let (link, remote, mut outbound) = Link::channel(4);
        let client = tokio::spawn(lan.route_guest(8, 2, nic, link));
        let request = udp(2, 1, 50000, 27015);
        local.send(udp(3, 1, 50000, 27015).to_vec()).await.unwrap();
        local.send(request.to_vec()).await.unwrap();
        expect_packet(&mut outbound, request).await;
        let reply = udp(1, 2, 27015, 50000);
        remote.send(udp(1, 3, 27015, 50000).to_vec()).await.unwrap();
        remote.send(udp(1, 2, 27016, 50000).to_vec()).await.unwrap();
        remote.send(reply.to_vec()).await.unwrap();
        expect_packet(&mut inbound, reply).await;
        drop(remote);
        assert_eq!(client.await.unwrap(), Err("disconnected"));
        assert!(local.is_closed());
    })
    .await
    .unwrap();
}
