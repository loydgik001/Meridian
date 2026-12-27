#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
fn start() -> Result<(), Box<dyn std::error::Error>> {
    use multiplayer_sdk::lan::network::{MAX_MTU, parse_mtu};
    use std::{
        io::{Read, Write},
        net::{Ipv4Addr, TcpStream},
        os::windows::process::CommandExt,
        process::Command,
        sync::Arc,
        time::Duration,
    };
    use uuid::Uuid;

    let mut args = std::env::args().skip(1);
    let port: u16 = args.next().ok_or("port")?.parse()?;
    let token: Uuid = args.next().ok_or("token")?.parse()?;
    let ip: Ipv4Addr = args.next().ok_or("address")?.parse()?;
    let discovery: bool = args.next().ok_or("discovery")?.parse()?;
    let mtu = parse_mtu(&args.next().ok_or("mtu")?)?;
    if !matches!(ip.octets(), [10, 214, _, 1..=254]) || args.next().is_some() {
        return Err("adapter".into());
    }
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port))?;
    stream.set_nodelay(true)?;
    stream.write_all(token.as_bytes())?;
    let mut response = [0];
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.read_exact(&mut response)?;
    if response != [1] {
        return Err("handshake".into());
    }
    stream.set_read_timeout(None)?;
    // Load only the packaged, signed AMD64 driver library next to this helper.
    let dll = std::env::current_exe()?.with_file_name("wintun.dll");
    let driver = unsafe { wintun::load_from_path(dll) }?;
    let adapter = wintun::Adapter::create(&driver, "Meridian LAN", "Meridian", None)?;
    let session = Arc::new(adapter.start_session(0x400000)?);
    let index = adapter.get_adapter_index()?.to_string();
    let netsh = std::path::PathBuf::from(std::env::var_os("SystemRoot").ok_or("Windows")?)
        .join("System32/netsh.exe");
    let configure = |args: &[&str]| -> std::io::Result<()> {
        let result = Command::new(&netsh)
            .args(["interface", "ipv4", "set"])
            .args(args)
            .creation_flags(0x08000000)
            .output()?;
        if result.status.success() {
            Ok(())
        } else {
            Err(std::io::Error::other("netsh"))
        }
    };
    configure(&[
        "address",
        &index,
        "static",
        &ip.to_string(),
        "255.255.255.0",
        "store=active",
    ])?;
    let metric = if discovery { "metric=1" } else { "metric=500" };
    configure(&["interface", &index, metric, "store=active"])?;
    configure(&[
        "subinterface",
        &index,
        &format!("mtu={mtu}"),
        "store=active",
    ])?;
    stream.write_all(&[1])?;
    let mut writer = stream.try_clone()?;
    let rx = session.clone();
    let reader = std::thread::spawn(move || {
        while let Ok(packet) = rx.receive_blocking() {
            let bytes = packet.bytes();
            if bytes.first().map(|b| b >> 4) != Some(4) || bytes.len() > usize::from(mtu) {
                continue;
            }
            if writer
                .write_all(&(bytes.len() as u16).to_be_bytes())
                .and_then(|_| writer.write_all(bytes))
                .is_err()
            {
                break;
            }
        }
        let _ = writer.shutdown(std::net::Shutdown::Both);
    });
    let mut size = [0; 2];
    while stream.read_exact(&mut size).is_ok() {
        let len = u16::from_be_bytes(size);
        if !(20..=MAX_MTU).contains(&len) {
            break;
        }
        let mut buf = [0; MAX_MTU as usize];
        let data = &mut buf[..len as usize];
        if stream.read_exact(data).is_err() {
            break;
        }
        if let Ok(mut packet) = session.allocate_send_packet(len) {
            packet.bytes_mut().copy_from_slice(data);
            session.send_packet(packet);
        }
    }
    let _ = stream.shutdown(std::net::Shutdown::Both);
    let _ = session.shutdown();
    let _ = reader.join();
    Ok(())
}

fn main() -> std::process::ExitCode {
    #[cfg(windows)]
    if start().is_ok() {
        return std::process::ExitCode::SUCCESS;
    }
    std::process::ExitCode::FAILURE
}
