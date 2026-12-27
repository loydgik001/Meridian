use crate::{Link, Packet, Result};
use std::{net::Ipv4Addr, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};

#[cfg(windows)]
fn launch(args: String) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;

    let helper = std::env::current_exe()
        .map_err(|_| "adapter")?
        .with_file_name("lan_adapter.exe");
    let exe: Vec<u16> = helper.as_os_str().encode_wide().chain([0]).collect();
    let params: Vec<u16> = args.encode_utf16().chain([0]).collect();
    // Only the adapter helper runs elevated. The transport keeps its original integrity level.
    let status = unsafe {
        windows_sys::Win32::UI::Shell::ShellExecuteW(
            std::ptr::null_mut(),
            windows_sys::core::w!("runas"),
            exe.as_ptr(),
            params.as_ptr(),
            std::ptr::null(),
            0,
        )
    };
    if status as isize <= 32 {
        return Err("elevation");
    }
    Ok(())
}

#[cfg(windows)]
async fn connect(ip: Ipv4Addr, discovery: bool, mtu: u16) -> Result<TcpStream> {
    use tokio::{net::TcpListener, sync::oneshot};
    use uuid::Uuid;

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .map_err(|_| "adapter")?;
    let port = listener.local_addr().map_err(|_| "adapter")?.port();
    let token = Uuid::new_v4();
    let (tx, rx) = oneshot::channel();
    std::thread::spawn(move || {
        let _ = tx.send(launch(format!("{port} {token} {ip} {discovery} {mtu}")));
    });
    rx.await.map_err(|_| "adapter")??;
    let (mut socket, _) = listener.accept().await.map_err(|_| "adapter")?;
    let mut nonce = [0; 16];
    socket.read_exact(&mut nonce).await.map_err(|_| "adapter")?;
    if &nonce != token.as_bytes() {
        return Err("adapter");
    }
    socket.write_u8(1).await.map_err(|_| "adapter")?;
    if socket.read_u8().await.map_err(|_| "adapter")? != 1 {
        return Err("adapter");
    }
    Ok(socket)
}

#[cfg(not(windows))]
async fn connect(_: Ipv4Addr, _: bool, _: u16) -> Result<TcpStream> {
    Err("adapter")
}

pub(super) async fn run<F: Future<Output = Result<()>>>(
    ip: Ipv4Addr,
    discovery: bool,
    mtu: u16,
    route: impl FnOnce(Link) -> F,
) -> Result<()> {
    let mut socket = timeout(Duration::from_secs(80), connect(ip, discovery, mtu))
        .await
        .map_err(|_| "timeout")??;
    let (mut reader, mut writer) = socket.split();
    let (nic, input, mut output) = Link::channel(128);
    let read = async {
        while let Ok(n) = reader.read_u16().await {
            if !(20..=mtu).contains(&n) {
                break;
            }
            let mut bytes = vec![0; usize::from(n)];
            if reader.read_exact(&mut bytes).await.is_err() || input.send(bytes).await.is_err() {
                break;
            }
        }
    };
    let write = async {
        while let Some(Packet::Datagram(bytes)) = output.recv().await {
            if writer.write_u16(bytes.len() as u16).await.is_err()
                || writer.write_all(&bytes).await.is_err()
            {
                break;
            }
        }
    };
    // The helper releases Wintun on EOF. Dropping the session closes both halves even mid-write.
    tokio::select! {
        _ = read => Err("adapter"),
        _ = write => Err("adapter"),
        result = route(nic) => result,
    }
}
