#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
use multiplayer_sdk::lan::setup::{Cause, Stage};

#[cfg(windows)]
fn start() -> Result<(), Box<dyn std::error::Error>> {
    use multiplayer_sdk::lan::network::{MAX_MTU, parse_mtu};
    use std::{
        io::{Read, Write},
        net::{Ipv4Addr, TcpStream},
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
    let session = match configure(ip, discovery, mtu) {
        Ok(session) => Arc::new(session),
        Err(failure) => {
            let report = serde_json::to_vec(&failure)?;
            stream.write_all(&[u8::try_from(report.len())?])?;
            stream.write_all(&report)?;
            return Err("adapter setup failed".into());
        }
    };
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

#[cfg(windows)]
fn configure(
    ip: std::net::Ipv4Addr,
    discovery: bool,
    mtu: u16,
) -> Result<wintun::Session, (Stage, Cause)> {
    use std::{error::Error, io, os::windows::process::CommandExt, process::Command};

    fn driver_error(error: wintun::Error) -> Cause {
        match error {
            wintun::Error::Io(error) => error.into(),
            // Wintun wraps CreateAdapter and StartSession failures in plain strings.
            wintun::Error::String(_) => io::Error::last_os_error().into(),
            _ => error
                .source()
                .and_then(|source| source.downcast_ref::<io::Error>())
                .and_then(io::Error::raw_os_error)
                .map_or(Cause::Unavailable, |code| Cause::Win32(code as u32)),
        }
    }

    // Load only the packaged, signed AMD64 driver library next to this helper.
    let dll = std::env::current_exe()
        .map_err(|error| (Stage::WintunLoad, error.into()))?
        .with_file_name("wintun.dll");
    let driver = unsafe { wintun::load_from_path(dll) }
        .map_err(|error| (Stage::WintunLoad, driver_error(error)))?;
    let adapter = wintun::Adapter::create(&driver, "Meridian LAN", "Meridian", None)
        .map_err(|error| (Stage::AdapterCreate, driver_error(error)))?;
    let session = adapter
        .start_session(0x400000)
        .map_err(|error| (Stage::SessionStart, driver_error(error)))?;
    let index = adapter
        .get_adapter_index()
        .map_err(|error| (Stage::AdapterIndex, driver_error(error)))?
        .to_string();
    let root = std::env::var_os("SystemRoot").ok_or((Stage::SystemRoot, Cause::Unavailable))?;
    let netsh = std::path::PathBuf::from(root).join("System32/netsh.exe");
    let set = |stage, args: &[&str]| {
        let result = Command::new(&netsh)
            .args(["interface", "ipv4", "set"])
            .args(args)
            .creation_flags(0x08000000)
            .output()
            .map_err(|error| (stage, Cause::from(error)))?;
        if result.status.success() {
            Ok(())
        } else {
            Err((
                stage,
                result
                    .status
                    .code()
                    .map_or(Cause::Unavailable, |code| Cause::Exit(code as u32)),
            ))
        }
    };
    set(
        Stage::NetshAddress,
        &[
            "address",
            &index,
            "static",
            &ip.to_string(),
            "255.255.255.0",
            "store=active",
        ],
    )?;
    let metric = if discovery { "metric=1" } else { "metric=500" };
    set(
        Stage::NetshMetric,
        &["interface", &index, metric, "store=active"],
    )?;
    set(
        Stage::NetshMtu,
        &[
            "subinterface",
            &index,
            &format!("mtu={mtu}"),
            "store=active",
        ],
    )?;
    Ok(session)
}

fn main() -> std::process::ExitCode {
    #[cfg(windows)]
    if start().is_ok() {
        return std::process::ExitCode::SUCCESS;
    }
    std::process::ExitCode::FAILURE
}
