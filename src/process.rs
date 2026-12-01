//! Bounded subprocess execution without background reader threads.
use crate::{Result, invalid};
use std::io::{self, Read};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const MAX_OUTPUT: usize = 1_048_576;

/// What a program left behind once it exited, whatever its exit status.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finished {
    pub success: bool,
    /// The exit status in words, such as `exit status: 1`.
    pub status: String,
    pub stdout: String,
    pub stderr: String,
}

/// A child that is killed and reaped when dropped. With `group`, the child leads
/// its own process group and the whole group is killed, so helpers it started
/// do not outlive a timeout.
struct OwnedChild {
    child: Child,
    group: bool,
}

impl Drop for OwnedChild {
    fn drop(&mut self) {
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            #[cfg(unix)]
            if self.group
                && let Ok(pid) = i32::try_from(self.child.id())
                && pid > 1
            {
                // SAFETY: the child was spawned as the leader of a new group and
                // has not been reaped, so the group id still names that group.
                unsafe { libc::kill(-pid, libc::SIGKILL) };
            }
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

#[cfg(unix)]
fn nonblocking(pipe: &impl std::os::fd::AsRawFd) -> Result<()> {
    let descriptor = pipe.as_raw_fd();
    // SAFETY: both fcntl calls operate on the live pipe descriptor we own.
    let flags = unsafe { libc::fcntl(descriptor, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(descriptor, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0
    {
        return Err(io::Error::last_os_error().into());
    }
    Ok(())
}

fn drain(pipe: &mut impl Read, bytes: &mut Vec<u8>, limit: usize) -> Result<bool> {
    let mut buffer = [0u8; 8192];
    for _ in 0..16 {
        match pipe.read(&mut buffer) {
            Ok(0) => return Ok(true),
            Ok(count) => {
                if bytes.len() + count > limit {
                    return Err(invalid(format!(
                        "subprocess output exceeded the {} MiB limit",
                        limit / 1_048_576
                    )));
                }
                bytes.extend_from_slice(&buffer[..count]);
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(false),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error.into()),
        }
    }
    Ok(false)
}

#[cfg(unix)]
pub fn output(program: &str, args: &[&str], timeout: Duration) -> Result<String> {
    output_with(program, args, &[], timeout)
}

#[cfg(unix)]
pub fn output_with(
    program: &str,
    args: &[&str],
    env: &[(&str, &str)],
    timeout: Duration,
) -> Result<String> {
    run(program, args, env, timeout, false)
}

/// Like [`output`], for a program whose output can be larger than the usual
/// limit. `limit` is in bytes.
#[cfg(unix)]
pub fn output_up_to(
    program: &str,
    args: &[&str],
    timeout: Duration,
    limit: usize,
) -> Result<String> {
    let done = run_to_end(program, args, &[], timeout, false, limit)?;
    if !done.success {
        return Err(invalid(format!(
            "{program} failed ({}): {}",
            done.status,
            done.stderr.trim()
        )));
    }
    Ok(done.stdout)
}

/// Like [`output_with`], but the program runs in its own process group and the
/// whole group is killed if the deadline passes.
#[cfg(unix)]
pub fn output_group(
    program: &str,
    args: &[&str],
    env: &[(&str, &str)],
    timeout: Duration,
) -> Result<String> {
    run(program, args, env, timeout, true)
}

/// Like [`output_group`], for a program whose output matters even when it
/// exits with a failure: the caller reads the status and both streams.
#[cfg(unix)]
pub fn finished_group(
    program: &str,
    args: &[&str],
    env: &[(&str, &str)],
    timeout: Duration,
) -> Result<Finished> {
    run_to_end(program, args, env, timeout, true, MAX_OUTPUT)
}

#[cfg(unix)]
fn run(
    program: &str,
    args: &[&str],
    env: &[(&str, &str)],
    timeout: Duration,
    group: bool,
) -> Result<String> {
    let done = run_to_end(program, args, env, timeout, group, MAX_OUTPUT)?;
    if !done.success {
        return Err(invalid(format!(
            "{program} failed ({}): {}",
            done.status,
            done.stderr.trim()
        )));
    }
    Ok(done.stdout)
}

#[cfg(unix)]
fn run_to_end(
    program: &str,
    args: &[&str],
    env: &[(&str, &str)],
    timeout: Duration,
    group: bool,
    limit: usize,
) -> Result<Finished> {
    use std::os::fd::AsRawFd;
    use std::os::unix::process::CommandExt;
    let started = Instant::now();
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (key, value) in env {
        command.env(key, value);
    }
    if group {
        command.process_group(0);
    }
    let mut child = OwnedChild {
        child: command.spawn()?,
        group,
    };
    let mut stdout = child
        .child
        .stdout
        .take()
        .ok_or_else(|| invalid("missing subprocess stdout"))?;
    let mut stderr = child
        .child
        .stderr
        .take()
        .ok_or_else(|| invalid("missing subprocess stderr"))?;
    nonblocking(&stdout)?;
    nonblocking(&stderr)?;
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let (mut out_done, mut err_done) = (false, false);
    let status = loop {
        if !out_done {
            out_done = drain(&mut stdout, &mut out, limit)?;
        }
        if !err_done {
            err_done = drain(&mut stderr, &mut err, MAX_OUTPUT)?;
        }
        if let Some(status) = child.child.try_wait()?
            && out_done
            && err_done
        {
            break status;
        }
        if started.elapsed() >= timeout {
            return Err(crate::fault(
                crate::FaultKind::Timeout,
                format!("{program} timed out after {} ms", timeout.as_millis()),
            ));
        }
        // Sleep until either pipe has data or closes. The short cap keeps the
        // exit check and the deadline responsive when a pipe stays quiet.
        let mut fds = [
            libc::pollfd {
                fd: if out_done { -1 } else { stdout.as_raw_fd() },
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: if err_done { -1 } else { stderr.as_raw_fd() },
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        // SAFETY: fds is a valid two-element array; a negative fd is ignored by poll.
        unsafe { libc::poll(fds.as_mut_ptr(), 2, 20) };
    };
    Ok(Finished {
        success: status.success(),
        status: status.to_string(),
        stdout: String::from_utf8(out)?,
        stderr: String::from_utf8_lossy(&err).into_owned(),
    })
}

#[cfg(not(unix))]
pub fn output(_program: &str, _args: &[&str], _timeout: Duration) -> Result<String> {
    output_with(_program, _args, &[], _timeout)
}

#[cfg(not(unix))]
pub fn output_group(
    program: &str,
    args: &[&str],
    env: &[(&str, &str)],
    timeout: Duration,
) -> Result<String> {
    output_with(program, args, env, timeout)
}

#[cfg(not(unix))]
pub fn output_up_to(
    program: &str,
    args: &[&str],
    timeout: Duration,
    _limit: usize,
) -> Result<String> {
    output_with(program, args, &[], timeout)
}

#[cfg(not(unix))]
pub fn finished_group(
    _program: &str,
    _args: &[&str],
    _env: &[(&str, &str)],
    _timeout: Duration,
) -> Result<Finished> {
    Err(invalid(
        "native process execution currently supports Unix platforms",
    ))
}

#[cfg(not(unix))]
pub fn output_with(
    _program: &str,
    _args: &[&str],
    _env: &[(&str, &str)],
    _timeout: Duration,
) -> Result<String> {
    Err(invalid(
        "native process execution currently supports Unix platforms",
    ))
}
