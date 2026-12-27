use crate::manifest::{Entry, EntryKind};
use multiplayer_sdk::Result;
use std::{path::Path, process::Stdio};
use tokio::process::Command;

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
        .stderr(Stdio::null());
    Ok(cmd)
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
        let lib = libloading::Library::new(path).map_err(|_| "launch")?;
        let entry = lib
            .get::<unsafe extern "C" fn(*const std::ffi::c_char) -> i32>(b"flsl_multiplayer_v1\0")
            .map_err(|_| "launch")?;
        entry(action.as_ptr())
    };
    if status == 0 { Ok(()) } else { Err("exited") }
}
