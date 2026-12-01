//! The session host daemon behind `graveyard pty-host`.
//!
//! It owns the pty master, keeps a bounded replay of recent output, and serves
//! any number of viewport clients over a private Unix socket. Output is queued
//! per client and input is queued toward the pty, so a slow side applies
//! back-pressure instead of losing bytes: the host stops reading a source while
//! its sink is full, and a client that falls too far behind gets a fresh replay.

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

use super::{FRAME_INPUT, FRAME_RESIZE, PtyMeta};
use crate::{Result, files, invalid, native};

/// Recent output kept for a client that attaches later.
const MAX_REPLAY_BYTES: usize = 131_072;
/// A client whose queue passes this is resynchronised from the replay instead.
const MAX_CLIENT_QUEUE: usize = 4 * 1024 * 1024;
/// Clients are not read while this much input is still waiting for the pty.
const INPUT_HIGH_WATER: usize = 262_144;
/// Chunks read from the pty per loop turn, so input and new clients are not starved.
const MASTER_READS_PER_TURN: usize = 8;
/// How often the socket's times are refreshed. The system clears temporary
/// files nobody has used for days, and a session can run longer than that.
const SOCKET_KEEP_INTERVAL: std::time::Duration = std::time::Duration::from_secs(3600);
const DEFAULT_COLS: u16 = 110;
const DEFAULT_ROWS: u16 = 34;
const CLEAR_VIEWPORT: &[u8] = b"\x1b[0m\x1b[?25h\x1b[2J\x1b[H";

static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn on_stop(_: libc::c_int) {
    STOP.store(true, Ordering::SeqCst);
}

extern "C" fn on_wake(_: libc::c_int) {}

/// Installs a handler without `SA_RESTART`, so a blocked `poll` returns.
fn handle(signal: libc::c_int, handler: extern "C" fn(libc::c_int)) {
    // SAFETY: the struct is zero-initialised and fully set before use; both
    // handlers only store to an atomic or return, which is async-signal-safe.
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = handler as usize;
        libc::sigemptyset(&mut action.sa_mask);
        action.sa_flags = 0;
        libc::sigaction(signal, &action, std::ptr::null_mut());
    }
}

fn os_error() -> crate::Error {
    io::Error::last_os_error().into()
}

fn set_nonblocking(fd: libc::c_int) -> Result<()> {
    // SAFETY: fd is an open descriptor owned by this process.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    // SAFETY: as above; only the status flags change.
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(os_error());
    }
    Ok(())
}

fn set_cloexec(fd: libc::c_int) -> Result<()> {
    // SAFETY: fd is an open descriptor owned by this process.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    // SAFETY: as above; only the descriptor flags change.
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) } < 0 {
        return Err(os_error());
    }
    Ok(())
}

/// Starts the daemon and returns in the launcher once the daemon is ready.
///
/// The launcher forks before any thread or database handle exists. The child
/// becomes the daemon in its own session; the launcher waits for one line on a
/// pipe and exits, which leaves the daemon owned by init and nothing to reap.
pub fn run_host(
    state_dir: &Path,
    pty_id: &str,
    cwd: &Path,
    label: &str,
    command: &[String],
) -> Result<()> {
    let pty_id = super::valid_pty_id(pty_id)?;
    let mut pipe = [-1 as libc::c_int; 2];
    // SAFETY: pipe writes two descriptors into the array.
    if unsafe { libc::pipe(pipe.as_mut_ptr()) } != 0 {
        return Err(os_error());
    }
    // SAFETY: both descriptors were just created and are owned here.
    let (reader, writer) =
        unsafe { (OwnedFd::from_raw_fd(pipe[0]), OwnedFd::from_raw_fd(pipe[1])) };
    set_cloexec(reader.as_raw_fd())?;
    set_cloexec(writer.as_raw_fd())?;
    // SAFETY: this process is single-threaded here, so the child may keep running Rust code.
    match unsafe { libc::fork() } {
        -1 => Err(os_error()),
        0 => {
            drop(reader);
            let outcome = daemon(state_dir, &pty_id, cwd, label, command, writer);
            std::process::exit(i32::from(outcome.is_err()));
        }
        _ => {
            drop(writer);
            let mut report = String::new();
            std::fs::File::from(reader)
                .take(4096)
                .read_to_string(&mut report)?;
            match report.trim() {
                "ready" => Ok(()),
                "" => Err(invalid("the session host exited before it was ready")),
                message => Err(invalid(message.to_owned())),
            }
        }
    }
}

/// Tells the launcher how startup went. A launcher that is already gone means
/// nobody will use this session, so the caller must not continue.
fn report(writer: OwnedFd, message: &str) -> bool {
    let mut file = std::fs::File::from(writer);
    file.write_all(message.as_bytes()).is_ok() && file.flush().is_ok()
}

fn detach_stdio() {
    // SAFETY: the path is a NUL-terminated literal; dup2 onto 0..=2 replaces
    // descriptors this process owns.
    unsafe {
        let null = libc::open(c"/dev/null".as_ptr(), libc::O_RDWR);
        if null >= 0 {
            for fd in 0..=2 {
                libc::dup2(null, fd);
            }
            if null > 2 {
                libc::close(null);
            }
        }
    }
}

fn daemon(
    state_dir: &Path,
    pty_id: &str,
    cwd: &Path,
    label: &str,
    command: &[String],
    ready: OwnedFd,
) -> Result<()> {
    // SAFETY: setsid has no memory-safety preconditions. A forked child is never
    // a group leader, so it succeeds and detaches from the launcher's terminal.
    unsafe { libc::setsid() };
    detach_stdio();
    handle(libc::SIGTERM, on_stop);
    handle(libc::SIGHUP, on_stop);
    handle(libc::SIGINT, on_stop);
    handle(libc::SIGCHLD, on_wake);

    let started = start(state_dir, pty_id, cwd, label, command);
    let mut session = match started {
        Ok(session) => session,
        Err(error) => {
            report(ready, &error.to_string());
            return Err(error);
        }
    };
    if !report(ready, "ready") {
        session.shutdown(state_dir);
        return Err(invalid("launcher exited before the session host was ready"));
    }
    session.serve();
    if !STOP.load(Ordering::SeqCst) {
        // The session ended by itself. A stop request or a crash leaves no marker.
        crate::runtime::resume::mark_exited(state_dir, pty_id);
    }
    session.shutdown(state_dir);
    Ok(())
}

struct Client {
    stream: UnixStream,
    inbox: Vec<u8>,
    outbox: VecDeque<u8>,
}

struct Session {
    master: OwnedFd,
    child: Child,
    listener: UnixListener,
    meta: PtyMeta,
    size: libc::winsize,
    clients: Vec<Client>,
    replay: VecDeque<u8>,
    modes: Modes,
    to_master: VecDeque<u8>,
}

fn start(
    state_dir: &Path,
    pty_id: &str,
    cwd: &Path,
    label: &str,
    command: &[String],
) -> Result<Session> {
    let mut size = libc::winsize {
        ws_row: DEFAULT_ROWS,
        ws_col: DEFAULT_COLS,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    let (mut master, mut slave) = (-1 as libc::c_int, -1 as libc::c_int);
    // The window size parameter is a mutable pointer on macOS and a const one on
    // Linux. A mutable raw pointer satisfies both.
    let window: *mut libc::winsize = &mut size;
    // SAFETY: openpty fills both descriptors and applies the provided window size.
    let opened = unsafe {
        libc::openpty(
            &mut master,
            &mut slave,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            window,
        )
    };
    if opened != 0 {
        return Err(invalid(format!(
            "could not allocate a pty: {}",
            io::Error::last_os_error()
        )));
    }
    // SAFETY: openpty succeeded, so both descriptors are open and owned here.
    let (master, slave) = unsafe { (OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) };
    set_nonblocking(master.as_raw_fd())?;
    set_cloexec(master.as_raw_fd())?;
    // The session's command gets the slave as its standard streams and nothing
    // else: the descriptor itself is closed when the command starts.
    set_cloexec(slave.as_raw_fd())?;
    let slave_tty = tty_name(slave.as_raw_fd());

    // Everything that can fail is done before the session's command starts, so
    // a failed start never leaves an agent running without a host.
    let host = native::brief(std::process::id())?;
    files::private_dir(&super::ptys_dir(state_dir))?;
    let socket = super::new_socket_path(state_dir, pty_id)?;
    let listener = listen(&socket)?;
    let mut child = match spawn_child(slave, state_dir, pty_id, &host.key(), cwd, command) {
        Ok(child) => child,
        Err(error) => {
            let _ = std::fs::remove_file(&socket);
            return Err(error);
        }
    };
    let child_key = native::brief(child.id())
        .map(|brief| brief.key())
        .unwrap_or_default();

    let meta = PtyMeta {
        pty_id: pty_id.to_owned(),
        host_pid: host.pid,
        child_pid: child.id(),
        host_key: host.key(),
        child_key,
        socket: Some(socket),
        slave_tty,
        cwd: cwd.to_path_buf(),
        label: label.to_owned(),
        created_at: super::unix_now(),
    };
    if let Err(error) = super::write_meta(state_dir, &meta) {
        if !meta.child_key.is_empty() {
            native::signal_group(&meta.child_key, libc::SIGHUP);
        }
        let _ = child.kill();
        let _ = child.wait();
        if let Some(socket) = &meta.socket {
            let _ = std::fs::remove_file(socket);
        }
        return Err(error);
    }
    Ok(Session {
        master,
        child,
        listener,
        meta,
        size,
        clients: Vec::new(),
        replay: VecDeque::with_capacity(16_384),
        modes: Modes::default(),
        to_master: VecDeque::new(),
    })
}

/// Binds the session's private socket. A failure leaves no file behind.
fn listen(socket: &Path) -> Result<UnixListener> {
    let _ = std::fs::remove_file(socket);
    let listener = UnixListener::bind(socket)
        .map_err(|error| invalid(format!("could not listen on {}: {error}", socket.display())))?;
    let prepared = (|| -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;
        Ok(())
    })();
    if let Err(error) = prepared {
        let _ = std::fs::remove_file(socket);
        return Err(error);
    }
    Ok(listener)
}

fn tty_name(fd: libc::c_int) -> String {
    let mut buf = [0 as libc::c_char; 128];
    // SAFETY: ttyname_r writes a NUL-terminated path into buf on success.
    if unsafe { libc::ttyname_r(fd, buf.as_mut_ptr(), buf.len()) } != 0 {
        return String::new();
    }
    // SAFETY: buf holds a NUL-terminated string after a successful call.
    let name = unsafe { std::ffi::CStr::from_ptr(buf.as_ptr()) }.to_string_lossy();
    name.strip_prefix("/dev/").unwrap_or(&name).to_owned()
}

fn user_shell() -> String {
    std::env::var("SHELL")
        .ok()
        .filter(|shell| shell.starts_with('/') && !shell.chars().any(char::is_control))
        .unwrap_or_else(|| "/bin/zsh".into())
}

/// Runs the session command as the leader of a new session on the pty slave.
fn spawn_child(
    slave: OwnedFd,
    state_dir: &Path,
    pty_id: &str,
    host_key: &str,
    cwd: &Path,
    command: &[String],
) -> Result<Child> {
    let mut launch = match command {
        [] => {
            let mut shell = Command::new(user_shell());
            shell.arg("-l").arg("-i");
            shell
        }
        // One argument is a shell command line; several are an exact argv.
        [line] => {
            let mut shell = Command::new("/bin/sh");
            shell.arg("-c").arg(line);
            shell
        }
        [program, args @ ..] => {
            let mut exact = Command::new(program);
            exact.args(args);
            exact
        }
    };
    launch
        .stdin(Stdio::from(slave.try_clone()?))
        .stdout(Stdio::from(slave.try_clone()?))
        .stderr(Stdio::from(slave))
        .current_dir(cwd)
        .env("GRAVEYARD_TERMINAL_KEY", pty_id)
        .env("GRAVEYARD_HOST_KEY", host_key)
        .env("GRAVEYARD_STATE_DIR", state_dir)
        .env("TERM", "xterm-256color")
        .env("COLORTERM", "truecolor");
    // SAFETY: the closure runs between fork and exec and calls only setsid and
    // ioctl, which are async-signal-safe. Descriptor 0 is the pty slave by then.
    unsafe {
        launch.pre_exec(|| {
            if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    launch
        .spawn()
        .map_err(|error| invalid(format!("could not start the session command: {error}")))
}

impl Session {
    fn serve(&mut self) {
        let mut chunk = [0u8; 16_384];
        let mut kept = std::time::Instant::now();
        while !STOP.load(Ordering::SeqCst) {
            if kept.elapsed() >= SOCKET_KEEP_INTERVAL {
                kept = std::time::Instant::now();
                if let Some(socket) = &self.meta.socket {
                    super::keep_socket(socket);
                }
            }
            let mut fds = Vec::with_capacity(2 + self.clients.len());
            fds.push(libc::pollfd {
                fd: self.master.as_raw_fd(),
                events: libc::POLLIN
                    | if self.to_master.is_empty() {
                        0
                    } else {
                        libc::POLLOUT
                    },
                revents: 0,
            });
            fds.push(libc::pollfd {
                fd: self.listener.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            });
            let accept_input = self.to_master.len() < INPUT_HIGH_WATER;
            for client in &self.clients {
                let mut events = 0;
                if accept_input {
                    events |= libc::POLLIN;
                }
                if !client.outbox.is_empty() {
                    events |= libc::POLLOUT;
                }
                fds.push(libc::pollfd {
                    fd: client.stream.as_raw_fd(),
                    events,
                    revents: 0,
                });
            }
            // SAFETY: fds is a valid slice of open descriptors. The timeout is a
            // safety net; data, hangups and signals all wake the call earlier.
            let ready = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, 1000) };
            if ready < 0 && io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
                // The host failed, not the session. It must not be recorded as
                // having ended by itself.
                STOP.store(true, Ordering::SeqCst);
                break;
            }

            let master_events = fds[0].revents;
            let mut finished = false;
            if master_events & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 {
                finished = self.read_master(&mut chunk);
            }
            if master_events & libc::POLLOUT != 0 {
                self.flush_master();
            }
            if fds[1].revents & libc::POLLIN != 0 {
                self.accept();
            }
            self.serve_clients(&fds[2..]);
            if finished || matches!(self.child.try_wait(), Ok(Some(_))) {
                break;
            }
        }
    }

    /// Reads a bounded amount of pty output. Returns true at end of stream.
    fn read_master(&mut self, chunk: &mut [u8]) -> bool {
        for _ in 0..MASTER_READS_PER_TURN {
            // SAFETY: chunk is a writable buffer of the stated length.
            let count = unsafe {
                libc::read(
                    self.master.as_raw_fd(),
                    chunk.as_mut_ptr().cast(),
                    chunk.len(),
                )
            };
            if count > 0 {
                let bytes = &chunk[..count as usize];
                self.replay.extend(bytes);
                let excess = self.replay.len().saturating_sub(MAX_REPLAY_BYTES);
                if excess > 0 {
                    // Modes set by output that leaves the window still hold
                    // where the window now begins.
                    let dropped: Vec<u8> = self.replay.drain(..excess).collect();
                    self.modes.scan(&dropped);
                }
                for index in 0..self.clients.len() {
                    self.queue_output(index, bytes);
                }
                continue;
            }
            if count == 0 {
                return true;
            }
            return !matches!(
                io::Error::last_os_error().kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
            );
        }
        false
    }

    fn flush_master(&mut self) {
        while !self.to_master.is_empty() {
            let (front, _) = self.to_master.as_slices();
            // SAFETY: front is a readable slice of the queue's bytes.
            let count =
                unsafe { libc::write(self.master.as_raw_fd(), front.as_ptr().cast(), front.len()) };
            if count > 0 {
                self.to_master.drain(..count as usize);
            } else if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                continue;
            } else {
                // A full pty input queue: keep the bytes and wait for POLLOUT.
                break;
            }
        }
    }

    fn accept(&mut self) {
        for _ in 0..4 {
            let Ok((stream, _)) = self.listener.accept() else {
                break;
            };
            if stream.set_nonblocking(true).is_err() {
                continue;
            }
            let mut client = Client {
                stream,
                inbox: Vec::with_capacity(512),
                outbox: VecDeque::new(),
            };
            client.outbox.extend(self.snapshot());
            flush_client(&mut client);
            self.clients.push(client);
        }
    }

    /// The terminal modes in effect where the replay begins, then the replay
    /// from a safe boundary. Playing it back sets every later mode by itself.
    fn snapshot(&self) -> Vec<u8> {
        let (front, back) = self.replay.as_slices();
        let mut replay = Vec::with_capacity(self.replay.len());
        replay.extend_from_slice(front);
        replay.extend_from_slice(back);
        let start = if self.replay.len() >= MAX_REPLAY_BYTES {
            // The window was trimmed mid-stream. Resume at an escape or line
            // start so no partial sequence or UTF-8 tail is replayed.
            replay
                .iter()
                .take(1024)
                .position(|byte| *byte == 0x1b || *byte == b'\n')
                .unwrap_or(0)
        } else {
            0
        };
        let mut modes = self.modes.clone();
        modes.scan(&replay[..start]);
        let mut out = modes.preamble();
        out.extend_from_slice(&replay[start..]);
        out
    }

    fn queue_output(&mut self, index: usize, bytes: &[u8]) {
        if self.clients[index].outbox.len() + bytes.len() > MAX_CLIENT_QUEUE {
            // Too far behind to catch up byte by byte: redraw from the replay,
            // which already includes these bytes.
            let snapshot = self.snapshot();
            let client = &mut self.clients[index];
            client.outbox.clear();
            client.outbox.extend(CLEAR_VIEWPORT);
            client.outbox.extend(snapshot);
        } else {
            self.clients[index].outbox.extend(bytes);
        }
        flush_client(&mut self.clients[index]);
    }

    fn serve_clients(&mut self, fds: &[libc::pollfd]) {
        let mut index = 0;
        let mut polled = 0;
        while index < self.clients.len() {
            // Clients accepted this turn have no poll entry yet.
            let events = fds.get(polled).map_or(0, |fd| fd.revents);
            polled += 1;
            let hung_up = events & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0;
            let mut drop_client = hung_up;
            if events & libc::POLLIN != 0 || hung_up {
                // A client that hung up may have sent input first. It is read to
                // its end before the client is dropped.
                loop {
                    let mut buffer = [0u8; 4096];
                    match self.clients[index].stream.read(&mut buffer) {
                        Ok(0) => {
                            drop_client = true;
                            break;
                        }
                        Ok(count) => {
                            self.clients[index]
                                .inbox
                                .extend_from_slice(&buffer[..count]);
                            self.read_frames(index);
                            if !hung_up {
                                break;
                            }
                        }
                        Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                        Err(_) => {
                            drop_client = true;
                            break;
                        }
                    }
                }
            }
            if events & libc::POLLOUT != 0 && !flush_client(&mut self.clients[index]) {
                drop_client = true;
            }
            if drop_client {
                self.clients.remove(index);
            } else {
                index += 1;
            }
        }
        self.flush_master();
    }

    fn read_frames(&mut self, index: usize) {
        loop {
            let inbox = &self.clients[index].inbox;
            let Some(&tag) = inbox.first() else {
                break;
            };
            match tag {
                FRAME_INPUT => {
                    if inbox.len() < 3 {
                        break;
                    }
                    let length = usize::from(u16::from_be_bytes([inbox[1], inbox[2]]));
                    if inbox.len() < 3 + length {
                        break;
                    }
                    self.to_master.extend(&inbox[3..3 + length]);
                    self.clients[index].inbox.drain(..3 + length);
                }
                FRAME_RESIZE => {
                    if inbox.len() < 5 {
                        break;
                    }
                    let cols = u16::from_be_bytes([inbox[1], inbox[2]]).max(10);
                    let rows = u16::from_be_bytes([inbox[3], inbox[4]]).max(4);
                    self.clients[index].inbox.drain(..5);
                    self.resize(cols, rows);
                }
                _ => {
                    // Not a frame start; drop one byte to find the next one.
                    self.clients[index].inbox.drain(..1);
                }
            }
        }
    }

    fn resize(&mut self, cols: u16, rows: u16) {
        self.size.ws_col = cols;
        self.size.ws_row = rows;
        let master = self.master.as_raw_fd();
        // SAFETY: master is the open pty master and size is a valid winsize. The
        // foreground group id comes from this pty, so the signal reaches only
        // programs running in this session.
        unsafe {
            libc::ioctl(master, libc::TIOCSWINSZ, &self.size as *const libc::winsize);
            let group = libc::tcgetpgrp(master);
            if group > 1 {
                libc::kill(-group, libc::SIGWINCH);
            }
        }
    }

    fn shutdown(mut self, state_dir: &Path) {
        // Give each viewport a short, bounded chance to show the session's last output.
        for client in &mut self.clients {
            let _ = client.stream.set_nonblocking(false);
            let _ = client
                .stream
                .set_write_timeout(Some(std::time::Duration::from_millis(200)));
            let (front, back) = client.outbox.as_slices();
            let _ = client
                .stream
                .write_all(front)
                .and_then(|()| client.stream.write_all(back));
        }
        if matches!(self.child.try_wait(), Ok(None)) {
            if !self.meta.child_key.is_empty() {
                native::signal_group(&self.meta.child_key, libc::SIGHUP);
            }
            let _ = self.child.kill();
        }
        let Session {
            master,
            mut child,
            meta,
            ..
        } = self;
        // Closing the master hangs up the terminal for whatever is still on it.
        // Held open and unread, it could keep the session's first process from
        // finishing its exit, and this host from finishing with it.
        drop(master);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while matches!(child.try_wait(), Ok(None)) && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        super::remove_session_files(state_dir, &meta);
    }
}

/// Writes as much queued output as the socket takes. Returns false when the client is gone.
fn flush_client(client: &mut Client) -> bool {
    while !client.outbox.is_empty() {
        let (front, _) = client.outbox.as_slices();
        match client.stream.write(front) {
            Ok(0) => return false,
            Ok(count) => {
                client.outbox.drain(..count);
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => return true,
            Err(_) => return false,
        }
    }
    true
}

/// Private terminal modes worth restoring for a client that attaches late:
/// application cursor keys, cursor visibility, alternate screen, mouse
/// reporting and its encodings, focus events, and bracketed paste.
const TRACKED_MODES: [u16; 12] = [
    1, 25, 47, 1000, 1002, 1003, 1004, 1006, 1015, 1047, 1049, 2004,
];

/// Follows `CSI ? Pm h` and `CSI ? Pm l` in the output stream across chunk boundaries.
#[derive(Clone, Default)]
struct Modes {
    stage: Stage,
    params: Vec<u8>,
    state: [Option<bool>; TRACKED_MODES.len()],
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Stage {
    #[default]
    Text,
    Escape,
    Bracket,
    Private,
}

impl Modes {
    fn scan(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.stage = match (self.stage, byte) {
                (_, 0x1b) => Stage::Escape,
                (Stage::Escape, b'[') => Stage::Bracket,
                // A full reset returns every mode to its default.
                (Stage::Escape, b'c') => {
                    self.state = Default::default();
                    Stage::Text
                }
                (Stage::Bracket, b'?') => {
                    self.params.clear();
                    Stage::Private
                }
                (Stage::Private, b'0'..=b'9' | b';') if self.params.len() < 64 => {
                    self.params.push(byte);
                    Stage::Private
                }
                (Stage::Private, b'h' | b'l') => {
                    self.apply(byte == b'h');
                    Stage::Text
                }
                _ => Stage::Text,
            };
        }
    }

    fn apply(&mut self, enabled: bool) {
        for field in self.params.split(|byte| *byte == b';') {
            let Some(mode) = std::str::from_utf8(field)
                .ok()
                .and_then(|text| text.parse::<u16>().ok())
            else {
                continue;
            };
            if let Some(index) = TRACKED_MODES.iter().position(|tracked| *tracked == mode) {
                self.state[index] = Some(enabled);
            }
        }
    }

    /// Sequences that put a fresh terminal into the modes the program last set.
    fn preamble(&self) -> Vec<u8> {
        let mut out = Vec::new();
        // Alternate screen first, so the replay paints onto the right buffer.
        let ordered = TRACKED_MODES
            .iter()
            .enumerate()
            .filter(|(_, mode)| matches!(**mode, 47 | 1047 | 1049))
            .chain(
                TRACKED_MODES
                    .iter()
                    .enumerate()
                    .filter(|(_, mode)| !matches!(**mode, 47 | 1047 | 1049)),
            );
        for (index, mode) in ordered {
            if let Some(enabled) = self.state[index] {
                out.extend_from_slice(
                    format!("\x1b[?{mode}{}", if enabled { 'h' } else { 'l' }).as_bytes(),
                );
            }
        }
        out
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn modes_follow_sets_and_resets_across_chunks() {
        let mut modes = Modes::default();
        modes.scan(b"hello\x1b[?1049h\x1b[?10");
        modes.scan(b"00;1006h text \x1b[?25l");
        assert_eq!(
            String::from_utf8(modes.preamble()).unwrap(),
            "\x1b[?1049h\x1b[?25l\x1b[?1000h\x1b[?1006h"
        );
        modes.scan(b"\x1b[?1049l\x1b[?1000l");
        assert_eq!(
            String::from_utf8(modes.preamble()).unwrap(),
            "\x1b[?1049l\x1b[?25l\x1b[?1000l\x1b[?1006h"
        );
    }

    #[test]
    fn modes_ignore_other_sequences() {
        let mut modes = Modes::default();
        modes.scan(b"\x1b[31m\x1b[2J\x1b[?9999h\x1b]0;title\x07\x1b[?h");
        assert!(modes.preamble().is_empty());
    }
}
