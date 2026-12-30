use crate::{Link, Packet, Result};
use std::{net::Ipv4Addr, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};

fn io_failure(stage: &'static str) -> impl FnOnce(std::io::Error) -> &'static str {
    move |error| {
        if let Some(code) = error.raw_os_error() {
            eprintln!("[lan.adapter] stage={stage} win32={code}");
        } else {
            eprintln!("[lan.adapter] stage={stage} error={:?}", error.kind());
        }
        "adapter"
    }
}

#[cfg(windows)]
fn launch(args: String) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::GetLastError;

    let helper = std::env::current_exe()
        .map_err(io_failure("helper_path"))?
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
        let code = unsafe { GetLastError() };
        eprintln!(
            "[lan.adapter] stage=elevation status={} win32={code}",
            status as isize
        );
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
        .map_err(io_failure("helper_bind"))?;
    let port = listener
        .local_addr()
        .map_err(io_failure("helper_address"))?
        .port();
    let token = Uuid::new_v4();
    let (tx, rx) = oneshot::channel();
    std::thread::spawn(move || {
        let _ = tx.send(launch(format!("{port} {token} {ip} {discovery} {mtu}")));
    });
    rx.await.map_err(|_| {
        eprintln!("[lan.adapter] stage=elevation error=worker_closed");
        "adapter"
    })??;
    let (mut socket, _) = listener
        .accept()
        .await
        .map_err(io_failure("helper_accept"))?;
    let mut nonce = [0; 16];
    socket
        .read_exact(&mut nonce)
        .await
        .map_err(io_failure("helper_handshake"))?;
    if &nonce != token.as_bytes() {
        eprintln!("[lan.adapter] stage=helper_handshake error=mismatch");
        return Err("adapter");
    }
    socket
        .write_u8(1)
        .await
        .map_err(io_failure("helper_confirm"))?;
    if let Some((stage, cause)) = read_reply(&mut socket)
        .await
        .map_err(io_failure("helper_reply"))?
    {
        eprintln!("[lan.adapter] stage={stage:?} error={cause:?}");
        return Err("adapter");
    }
    Ok(socket)
}

#[cfg(any(windows, test))]
async fn read_reply(
    reader: &mut (impl tokio::io::AsyncRead + Unpin),
) -> std::io::Result<Option<(super::setup::Stage, super::setup::Cause)>> {
    let size = reader.read_u8().await?;
    if size == 1 {
        return Ok(None);
    }
    let mut report = [0; u8::MAX as usize];
    let payload = &mut report[..usize::from(size)];
    reader.read_exact(payload).await?;
    Ok(Some(
        serde_json::from_slice(payload).map_err(|_| std::io::ErrorKind::InvalidData)?,
    ))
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
        .map_err(|_| {
            eprintln!("[lan.adapter] stage=adapter_start error=timeout");
            "timeout"
        })??;
    let (mut reader, mut writer) = socket.split();
    let (nic, input, mut output) = Link::channel(128);
    let read = async {
        loop {
            let n = reader
                .read_u16()
                .await
                .map_err(io_failure("frame_header"))?;
            if !(20..=mtu).contains(&n) {
                eprintln!("[lan.adapter] stage=frame_header error=invalid_length");
                return Err("adapter");
            }
            let mut bytes = vec![0; usize::from(n)];
            reader
                .read_exact(&mut bytes)
                .await
                .map_err(io_failure("frame_read"))?;
            input.send(bytes).await.map_err(|_| "adapter")?;
        }
    };
    let write = async {
        while let Some(Packet::Datagram(bytes)) = output.recv().await {
            writer
                .write_u16(bytes.len() as u16)
                .await
                .map_err(io_failure("frame_write"))?;
            writer
                .write_all(&bytes)
                .await
                .map_err(io_failure("frame_write"))?;
        }
        Err("adapter")
    };
    // The helper releases Wintun on EOF. Dropping the session closes both halves even mid-write.
    tokio::select! {
        result = read => result,
        result = write => result,
        result = route(nic) => result,
    }
}

#[cfg(test)]
#[tokio::test]
async fn setup_reply_preserves_frames_and_only_accepts_typed_diagnostics() {
    use super::setup::{Cause, Stage};

    let mut success = &[1, 0, 20][..];
    assert_eq!(read_reply(&mut success).await.unwrap(), None);
    assert_eq!(success, [0, 20]);
    let failure = (Stage::NetshAddress, Cause::Exit(u32::MAX));
    let body = serde_json::to_vec(&failure).unwrap();
    let mut reply = vec![u8::try_from(body.len()).unwrap()];
    reply.extend(body);
    assert_eq!(
        read_reply(&mut reply.as_slice()).await.unwrap(),
        Some(failure)
    );
    assert!(read_reply(&mut &[2, b'[', b']'][..]).await.is_err());
    assert!(read_reply(&mut &[255, b'['][..]).await.is_err());
}
