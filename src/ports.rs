use anyhow::{Context, Result, ensure};
use netstat2::{AddressFamilyFlags, ProtocolFlags, ProtocolSocketInfo, TcpState, get_sockets_info};
use std::collections::BTreeMap;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Owner {
    pub pid: u32,
    pub name: String,
    pub started: u64,
}
#[derive(Clone, Debug)]
pub struct Snapshot {
    pub port: u16,
    pub occupied: bool,
    pub owners: Vec<Owner>,
    pub unidentified: bool,
}

pub fn query(port: u16) -> Result<Snapshot> {
    ensure!(port > 0, "端口必须在 1–65535 之间");
    let sockets = get_sockets_info(
        AddressFamilyFlags::IPV4 | AddressFamilyFlags::IPV6,
        ProtocolFlags::TCP,
    )
    .context("无法读取 TCP 监听表")?;
    let mut occupied = false;
    let mut unidentified = false;
    let mut pids = BTreeMap::new();
    for socket in sockets {
        if let ProtocolSocketInfo::Tcp(tcp) = socket.protocol_socket_info
            && tcp.local_port == port
            && tcp.state == TcpState::Listen
        {
            occupied = true;
            unidentified |= socket.associated_pids.is_empty();
            for pid in socket.associated_pids {
                pids.insert(pid, ());
            }
        }
    }
    let mut system = System::new();
    let ids: Vec<_> = pids.keys().map(|p| Pid::from_u32(*p)).collect();
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&ids),
        true,
        ProcessRefreshKind::nothing(),
    );
    let owners: Vec<Owner> = pids
        .keys()
        .filter_map(|pid| {
            system.process(Pid::from_u32(*pid)).map(|p| Owner {
                pid: *pid,
                name: p.name().to_string_lossy().into_owned(),
                started: p.start_time(),
            })
        })
        .collect();
    unidentified |= ids.len() != owners.len();
    Ok(Snapshot {
        port,
        occupied,
        owners,
        unidentified,
    })
}
pub fn terminate(expected: &Snapshot) -> Result<()> {
    let current = query(expected.port)?;
    if !current.occupied {
        return Ok(());
    }
    ensure!(
        !current.owners.is_empty() && !current.unidentified,
        "端口被占用，但无法识别进程；请手动释放"
    );
    ensure!(
        current.owners == expected.owners,
        "端口占用已变化，请重新查询"
    );
    for owner in &current.owners {
        ensure!(
            owner.pid > 1 && owner.pid != std::process::id(),
            "拒绝结束系统进程或启动器自身"
        );
    }
    for owner in &current.owners {
        #[cfg(unix)]
        {
            // Revalidate the process identity immediately before signalling.
            let mut sys = System::new();
            let pid = Pid::from_u32(owner.pid);
            sys.refresh_processes_specifics(
                ProcessesToUpdate::Some(&[pid]),
                true,
                ProcessRefreshKind::nothing(),
            );
            ensure!(
                sys.process(pid)
                    .is_some_and(|p| p.start_time() == owner.started),
                "PID 已变化，请重新查询"
            );
            ensure!(
                unsafe { libc::kill(owner.pid as i32, libc::SIGKILL) } == 0,
                "结束进程失败：{}",
                std::io::Error::last_os_error()
            );
        }
        #[cfg(windows)]
        {
            use windows_sys::Win32::{
                Foundation::CloseHandle,
                System::Threading::{
                    OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
                    TerminateProcess,
                },
            };
            unsafe {
                let handle = OpenProcess(
                    PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION,
                    0,
                    owner.pid,
                );
                ensure!(
                    !handle.is_null(),
                    "无法打开进程：{}",
                    std::io::Error::last_os_error()
                );
                let mut sys = System::new();
                let pid = Pid::from_u32(owner.pid);
                sys.refresh_processes_specifics(
                    ProcessesToUpdate::Some(&[pid]),
                    true,
                    ProcessRefreshKind::nothing(),
                );
                let matches = sys
                    .process(pid)
                    .is_some_and(|p| p.start_time() == owner.started);
                let result = if matches {
                    TerminateProcess(handle, 1)
                } else {
                    0
                };
                CloseHandle(handle);
                ensure!(result != 0, "进程已变化或结束失败，请重新查询");
            }
        }
    }
    Ok(())
}
