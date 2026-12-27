use super::*;
use crate::{
    Command, PROTOCOL, Request, Role,
    capabilities::{Forwarding, Implementation},
};
use tokio::sync::oneshot;

pub(super) fn request(options: &[(&str, &str)]) -> Request {
    Request {
        protocol: PROTOCOL,
        plugin: "example".into(),
        role: Role::Join,
        ports: vec![],
        room: None,
        forwarding: Some(Forwarding {
            implementation: Implementation::Core,
            tcp: true,
            udp: true,
            approval: true,
            remapping: true,
        }),
        lan: false,
        purposes: HashMap::new(),
        config: options.iter().map(|&(k, v)| (k.into(), v.into())).collect(),
    }
}

async fn bridge(mut rx: mpsc::Receiver<Packet>, tx: mpsc::Sender<Vec<u8>>) {
    while let Some(Packet::Reliable(data) | Packet::Datagram(data)) = rx.recv().await {
        if tx.send(data).await.is_err() {
            break;
        }
    }
}

#[tokio::test]
async fn remaps_tcp_and_udp_then_withdraws_both_sockets() {
    timeout(Duration::from_secs(4), async {
        let game = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let game_addr = game.local_addr().unwrap();
        let datagrams = UdpSocket::bind(game_addr).await.unwrap();
        let public = TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap()
            .local_addr()
            .unwrap();
        let rules = [Transport::Tcp, Transport::Udp].map(|protocol| Backend {
            protocol,
            address: "127.0.0.1".into(),
            port: game_addr.port().try_into().unwrap(),
            exposed: public.port().try_into().unwrap(),
        });
        let (tx, rx) = watch::channel(vec![]);
        let (host_link, host_input, host_output) = Link::channel(32);
        let (guest_link, guest_input, guest_output) = Link::channel(32);
        let mut links = JoinSet::new();
        links.spawn(bridge(host_output, guest_input.clone()));
        links.spawn(bridge(guest_output, host_input.clone()));
        let server = tokio::spawn(host(host_link, rx));
        let (activate, ready) = oneshot::channel();
        let (commands, rx) = mpsc::channel(8);
        let (control, mut room) = mpsc::channel(8);
        let config = request(&[("autoApprove", "true")]);
        let guest = Guest::new(&config, rx).unwrap();
        let client = tokio::spawn(guest.run(
            guest_link,
            move || activate.send(()).unwrap(),
            Some(control),
        ));
        ready.await.unwrap();
        tx.send(rules.to_vec()).unwrap();
        let _original = loop {
            if let Ok(s) = TcpStream::connect(public).await {
                break s;
            }
            tokio::task::yield_now().await;
        };
        let (mut original_target, _) = game.accept().await.unwrap();
        let mapped = TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap()
            .local_addr()
            .unwrap();
        for rule in &rules {
            commands
                .send(Command::Bind {
                    endpoint: rule.endpoint(),
                    local: Some(mapped.port().try_into().unwrap()),
                })
                .await
                .unwrap();
        }
        commands
            .send(Command::Chat { text: "hi".into() })
            .await
            .unwrap();
        assert!(matches!(room.recv().await, Some(Command::Chat { text }) if text == "hi"));
        assert_eq!(original_target.read(&mut [0]).await.unwrap(), 0);
        let mut socket = TcpStream::connect(mapped).await.unwrap();
        let (mut target, _) = game.accept().await.unwrap();
        socket.write_all(b"ping").await.unwrap();
        socket.shutdown().await.unwrap();
        let mut body = Vec::new();
        target.read_to_end(&mut body).await.unwrap();
        assert_eq!(body, b"ping");
        target.write_all(b"pong").await.unwrap();
        target.shutdown().await.unwrap();
        body.clear();
        socket.read_to_end(&mut body).await.unwrap();
        assert_eq!(body, b"pong");
        let user = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        user.send_to(b"test", mapped).await.unwrap();
        let mut data = [0; 4];
        let (_, sender) = datagrams.recv_from(&mut data).await.unwrap();
        assert_eq!(&data, b"test");
        datagrams.send_to(b"back", sender).await.unwrap();
        user.recv_from(&mut data).await.unwrap();
        assert_eq!(&data, b"back");
        let mut previous = TcpStream::connect(mapped).await.unwrap();
        let (_old, _) = game.accept().await.unwrap();
        let replacement = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut revised = rules.to_vec();
        revised[0].port = replacement.local_addr().unwrap().port().try_into().unwrap();
        tx.send(revised).unwrap();
        assert_eq!(previous.read(&mut [0]).await.unwrap(), 0);
        let _next = TcpStream::connect(mapped).await.unwrap();
        replacement.accept().await.unwrap();
        tx.send(vec![]).unwrap();
        while TcpListener::bind(mapped).await.is_err() || UdpSocket::bind(mapped).await.is_err() {
            tokio::task::yield_now().await;
        }
        assert!(!server.is_finished() && !client.is_finished());
        // Revoking output must end both forwarders even while input is still open.
        links.shutdown().await;
        assert_eq!(server.await.unwrap(), Err("disconnected"));
        assert_eq!(client.await.unwrap(), Err("disconnected"));
        assert!(host_input.is_closed() && guest_input.is_closed());
    })
    .await
    .unwrap();
}
