use crate::manifest::{Entry, EntryKind};
use multiplayer_sdk::Result;
use std::{path::Path, process::Stdio, time::Duration};
use tokio::{
    process::{Child, Command},
    time::timeout,
};

pub fn command(dir: &Path, entry: &Entry) -> Result<Command> {
    let path = dir.join(&entry.path);
    let mut cmd = match entry.kind {
        EntryKind::Exe => Command::new(path),
        EntryKind::Dll => {
            let mut host = Command::new(std::env::current_exe().map_err(|_| "runtime")?);
            host.arg("dll").arg(path);
            host
        }
    };
    cmd.current_dir(dir)
        .creation_flags(0x08000000)
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    Ok(cmd)
}

pub fn spawn(command: &mut Command) -> Result<Child> {
    command.kill_on_drop(true).spawn().map_err(|error| {
        eprintln!("[plugin.launch] {error}");
        "launch"
    })
}

pub async fn finish(child: &mut Child, unexpected: bool) {
    match timeout(Duration::from_secs(3), child.wait()).await {
        Ok(Ok(status)) if unexpected || !status.success() => match status.code() {
            Some(code) => eprintln!("[plugin.exit] status={code}"),
            None => eprintln!("[plugin.exit] {status}"),
        },
        Ok(Ok(_)) => (),
        Ok(Err(error)) => eprintln!("[plugin.wait] {error}"),
        Err(_) => {
            eprintln!("[plugin.stop] timeout");
            let _ = child.kill().await;
        }
    }
}

// The DLL lives in a dedicated child process. Its entry point owns stdin/stdout until it returns.
pub fn run_library(path: &Path, action: Option<&str>) -> Result<()> {
    if !path.is_absolute() || path.extension().is_none_or(|e| e != "dll") {
        return Err("launch");
    }
    let action = match action {
        None => c"start",
        Some("browse") => c"browse",
        Some("relays") => c"relays",
        Some("account") => c"account",
        Some("login") => c"login",
        Some("logout") => c"logout",
        _ => return Err("protocol"),
    };
    // SAFETY: ABI v1 is a synchronous C function. The library and NUL-terminated action
    // outlive the call. No callback or pointer crosses the process boundary.
    let status = unsafe {
        let lib = libloading::Library::new(path).map_err(|error| {
            eprintln!("[plugin.dll] load={error}");
            "launch"
        })?;
        let entry = lib
            .get::<unsafe extern "C" fn(*const std::ffi::c_char) -> i32>(b"flsl_multiplayer_v1\0")
            .map_err(|error| {
                eprintln!("[plugin.dll] export={error}");
                "launch"
            })?;
        entry(action.as_ptr())
    };
    if status == 0 {
        Ok(())
    } else {
        eprintln!("[plugin.dll] abi_status={status}");
        Err("exited")
    }
}
