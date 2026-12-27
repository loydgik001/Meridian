use multiplayer_sdk::{Backend, Result, Transport};
use serde::Serialize;
use std::{collections::HashMap, mem::size_of, net::Ipv4Addr, path::Path};
use windows_sys::Win32::{
    Foundation::{CloseHandle, ERROR_INSUFFICIENT_BUFFER},
    NetworkManagement::IpHelper::*,
    System::{ProcessStatus::*, RemoteDesktop::ProcessIdToSessionId, Threading::*},
};

#[derive(Serialize)]
pub struct Process {
    pub path: String,
    pub name: String,
    pub pid: u32,
    pub memory: usize,
    pub background: bool,
    pub ports: Vec<Backend>,
}

fn process(pid: u32) -> Option<Process> {
    // Query only the executable and working set for local socket owners.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return None;
        }
        let mut buf = vec![0u16; 32768];
        let mut len = buf.len() as u32;
        let found = QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut len) != 0;
        let mut counters: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
        counters.cb = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        K32GetProcessMemoryInfo(handle, &mut counters, counters.cb);
        CloseHandle(handle);
        if !found {
            return None;
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        let name = Path::new(&path).file_name()?.to_string_lossy().into_owned();
        let mut session = 0;
        ProcessIdToSessionId(pid, &mut session);
        Some(Process {
            path,
            name,
            pid,
            memory: counters.WorkingSetSize,
            background: session == 0,
            ports: Vec::new(),
        })
    }
}

fn table(protocol: Transport) -> Result<Vec<(u32, Backend)>> {
    let mut size = 0;
    let mut words = Vec::<u32>::new();
    loop {
        let buffer = if size == 0 {
            std::ptr::null_mut()
        } else {
            words.as_mut_ptr().cast()
        };
        let status = unsafe {
            match protocol {
                Transport::Tcp => {
                    GetExtendedTcpTable(buffer, &mut size, 0, 2, TCP_TABLE_OWNER_PID_LISTENER, 0)
                }
                Transport::Udp => {
                    GetExtendedUdpTable(buffer, &mut size, 0, 2, UDP_TABLE_OWNER_PID, 0)
                }
            }
        };
        if status == 0 {
            break;
        }
        if status != ERROR_INSUFFICIENT_BUFFER {
            return Err("processes");
        }
        words.resize(size.div_ceil(4) as usize, 0);
    }
    let mut rows = Vec::new();
    let mut add = |pid, address: u32, network_port: u32| {
        if let Some(port) = std::num::NonZeroU16::new(u16::from_be(network_port as u16)) {
            let addr = Ipv4Addr::from(address.to_ne_bytes());
            if addr.is_unspecified()
                || addr.is_loopback()
                || addr.is_private()
                || addr.is_link_local()
            {
                let address = if addr.is_unspecified() {
                    Ipv4Addr::LOCALHOST
                } else {
                    addr
                }
                .to_string();
                rows.push((
                    pid,
                    Backend {
                        protocol,
                        address,
                        port,
                        exposed: port,
                    },
                ));
            }
        }
    };
    // Both OWNER_PID tables start with one DWORD followed by DWORD-aligned rows.
    let count = words[0] as usize;
    match protocol {
        Transport::Tcp => {
            let entries = unsafe {
                std::slice::from_raw_parts(
                    words[1..].as_ptr().cast::<MIB_TCPROW_OWNER_PID>(),
                    count,
                )
            };
            for row in entries {
                add(row.dwOwningPid, row.dwLocalAddr, row.dwLocalPort);
            }
        }
        Transport::Udp => {
            let entries = unsafe {
                std::slice::from_raw_parts(
                    words[1..].as_ptr().cast::<MIB_UDPROW_OWNER_PID>(),
                    count,
                )
            };
            for row in entries {
                add(row.dwOwningPid, row.dwLocalAddr, row.dwLocalPort);
            }
        }
    }
    Ok(rows)
}

pub fn snapshot() -> Result<Vec<Process>> {
    let mut processes = HashMap::new();
    for proto in [Transport::Tcp, Transport::Udp] {
        for (pid, port) in table(proto)? {
            if let Some(owner) = processes.entry(pid).or_insert_with(|| process(pid))
                && !owner.ports.contains(&port)
            {
                owner.ports.push(port);
            }
        }
    }
    let mut rows = processes.into_values().flatten().collect::<Vec<_>>();
    rows.sort_by_key(|r| std::cmp::Reverse(r.memory));
    for row in &mut rows {
        row.ports
            .sort_by_key(|p| (p.port, p.protocol == Transport::Udp));
    }
    Ok(rows)
}
