//! Operating-system process identity. Never infer identity from a directory.
use crate::{Result, invalid};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Process {
    pub pid: u32,
    pub parent: u32,
    pub started_us: u64,
    pub name: String,
    pub executable: PathBuf,
    pub argv: Vec<String>,
}

impl Process {
    pub fn key(&self) -> String {
        format!("{}:{}", self.pid, self.started_us)
    }
    pub fn agent_argv(&self, _agent: crate::sessions::Agent) -> &[String] {
        &self.argv
    }
    pub fn is_shell(&self) -> bool {
        matches!(
            self.name.trim_start_matches('-'),
            "zsh" | "bash" | "fish" | "sh"
        )
    }
}

pub fn parse_argv(bytes: &[u8]) -> Result<Vec<String>> {
    if bytes.len() < 4 {
        return Err(invalid("truncated process arguments"));
    }
    let count = i32::from_ne_bytes(bytes[..4].try_into()?);
    if !(1..=65536).contains(&count) {
        return Err(invalid("invalid process argument count"));
    }
    let mut offset = 4;
    while offset < bytes.len() && bytes[offset] != 0 {
        offset += 1;
    }
    while offset < bytes.len() && bytes[offset] == 0 {
        offset += 1;
    }
    let mut args = Vec::new();
    for _ in 0..count {
        let end = bytes
            .get(offset..)
            .and_then(|tail| tail.iter().position(|b| *b == 0))
            .map(|length| offset + length)
            .ok_or_else(|| invalid("truncated process argument"))?;
        args.push(std::str::from_utf8(&bytes[offset..end])?.to_owned());
        offset = end + 1;
    }
    // Deliberately ignore the environment following argv: it can contain secrets.
    Ok(args)
}

#[cfg(target_os = "macos")]
fn wipe(bytes: &mut [u8]) {
    for byte in bytes {
        // SAFETY: the byte is in this owned buffer. Volatile stores keep the wipe
        // from being deleted as a dead store. The buffer holds another process's
        // environment, which can contain secrets.
        unsafe { std::ptr::write_volatile(byte, 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

#[cfg(target_os = "macos")]
pub fn process(pid: u32) -> Result<Process> {
    read_process(pid, true)
}

/// PID, parent, birth time, name, and executable. Does not copy argv or the environment.
#[cfg(target_os = "macos")]
pub fn process_identity(pid: u32) -> Result<Process> {
    read_process(pid, false)
}

#[cfg(target_os = "macos")]
fn read_process(pid: u32, with_argv: bool) -> Result<Process> {
    if pid <= 1 || pid > i32::MAX as u32 {
        return Err(invalid("invalid process ID"));
    }
    let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::zeroed();
    let size = std::mem::size_of::<libc::proc_bsdinfo>();
    // SAFETY: writable buffer has exactly the size required by PROC_PIDTBSDINFO.
    let result = unsafe {
        libc::proc_pidinfo(
            pid as i32,
            libc::PROC_PIDTBSDINFO,
            0,
            info.as_mut_ptr().cast(),
            size as i32,
        )
    };
    if result != size as i32 {
        return Err(std::io::Error::last_os_error().into());
    }
    // SAFETY: libproc initialized the full structure, verified above.
    let info = unsafe { info.assume_init() };
    let name: Vec<u8> = info
        .pbi_comm
        .iter()
        .take_while(|c| **c != 0)
        .map(|c| *c as u8)
        .collect();
    let mut path = vec![0u8; 4096];
    // SAFETY: buffer is writable for its advertised length; libproc reads only this PID.
    let length =
        unsafe { libc::proc_pidpath(pid as i32, path.as_mut_ptr().cast(), path.len() as u32) };
    if length <= 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let end = path.iter().position(|b| *b == 0).unwrap_or(length as usize);
    let executable = PathBuf::from(std::str::from_utf8(&path[..end])?);
    if !with_argv {
        return Ok(Process {
            pid,
            parent: info.pbi_ppid,
            started_us: info
                .pbi_start_tvsec
                .saturating_mul(1_000_000)
                .saturating_add(info.pbi_start_tvusec),
            name: String::from_utf8(name)?,
            executable,
            argv: Vec::new(),
        });
    }
    let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid as i32];
    let mut length = 0usize;
    // SAFETY: size-only sysctl query; mib is valid and no values are changed.
    let size_result = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            3,
            std::ptr::null_mut(),
            &mut length,
            std::ptr::null_mut(),
            0,
        )
    };
    let mut buffer = vec![
        0u8;
        if size_result == 0 && length <= 2 * 1024 * 1024 {
            length
        } else {
            0
        }
    ];
    // SAFETY: mib and byte buffer have valid lengths; no new value is supplied to sysctl.
    let result = if buffer.is_empty() {
        -1
    } else {
        unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                3,
                buffer.as_mut_ptr().cast(),
                &mut length,
                std::ptr::null_mut(),
                0,
            )
        }
    };
    let argv = if result == 0 {
        let parsed = parse_argv(&buffer[..length]);
        wipe(&mut buffer);
        parsed?
    } else {
        wipe(&mut buffer);
        Vec::new()
    };
    Ok(Process {
        pid,
        parent: info.pbi_ppid,
        started_us: info
            .pbi_start_tvsec
            .saturating_mul(1_000_000)
            .saturating_add(info.pbi_start_tvusec),
        name: String::from_utf8(name)?,
        executable,
        argv,
    })
}

#[cfg(not(target_os = "macos"))]
pub fn process(_pid: u32) -> Result<Process> {
    Err(invalid("native process inspection requires macOS"))
}

#[cfg(not(target_os = "macos"))]
pub fn process_identity(pid: u32) -> Result<Process> {
    process(pid)
}

/// One `ps` of pid, parent, and controlling tty.
pub struct ProcessTable {
    pub children: std::collections::HashMap<u32, Vec<u32>>,
    pub parent: std::collections::HashMap<u32, u32>,
    pub tty: std::collections::HashMap<u32, String>,
}

pub fn process_table() -> Result<ProcessTable> {
    let text = crate::process::output(
        "/bin/ps",
        &["-axo", "pid=,ppid=,tty="],
        std::time::Duration::from_secs(2),
    )?;
    let mut children = std::collections::HashMap::new();
    let mut parent = std::collections::HashMap::new();
    let mut tty = std::collections::HashMap::new();
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let Some(pid) = parts.next().and_then(|value| value.parse::<u32>().ok()) else {
            continue;
        };
        let Some(ppid) = parts.next().and_then(|value| value.parse::<u32>().ok()) else {
            continue;
        };
        let device = parts.next().unwrap_or("");
        children.entry(ppid).or_insert_with(Vec::new).push(pid);
        parent.insert(pid, ppid);
        if !device.is_empty() && !matches!(device, "?" | "??") {
            tty.insert(pid, device.to_owned());
        }
    }
    Ok(ProcessTable {
        children,
        parent,
        tty,
    })
}

/// One process-table read. The value is parent pid to child pids.
pub fn process_tree() -> Result<std::collections::HashMap<u32, Vec<u32>>> {
    Ok(process_table()?.children)
}

pub fn shell_ancestor(owner: &Process) -> Result<Process> {
    let mut parent = owner.parent;
    for _ in 0..32 {
        let current = process_identity(parent)?;
        if current.is_shell() {
            return Ok(current);
        }
        parent = current.parent;
    }
    Err(invalid("no owning interactive shell found"))
}

pub fn alive(key: &str) -> bool {
    key.split_once(':')
        .and_then(|(pid, _)| pid.parse().ok())
        .and_then(|pid| process_identity(pid).ok())
        .is_some_and(|p| p.key() == key)
}

pub fn has_ancestor_key(start_pid: u32, target_key: &str) -> bool {
    if target_key.is_empty() {
        return false;
    }
    let Ok(mut cur) = process_identity(start_pid) else {
        return false;
    };
    for _ in 0..32 {
        if cur.key() == target_key {
            return true;
        }
        if cur.parent <= 1 {
            break;
        }
        let Ok(next) = process_identity(cur.parent) else {
            break;
        };
        cur = next;
    }
    false
}

/// Full key match. A shared pid prefix is not the same process.
pub fn same_process(saved: &str, live: &str) -> bool {
    !saved.is_empty() && saved == live
}
