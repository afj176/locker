//! Per-launch Desktop tools. The host never opens a guest path or executes
//! a shell. Only the restricted namespace init can dispatch these requests.
use super::{Guest, check};
use anyhow::{Context, Result, ensure};
use serde_json::json;
use std::{
    collections::BTreeSet,
    fs::File,
    io::{self, BufRead, BufReader, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{
            net::{UnixListener, UnixStream},
            process::CommandExt,
        },
    },
    process::Command,
    time::{Duration, Instant},
};

mod files;

pub(super) struct Server {
    socket: UnixListener,
    main: Option<File>,
    helpers: BTreeSet<i32>,
}

fn watch(fd: i32, events: i16) -> libc::pollfd {
    libc::pollfd {
        fd,
        events,
        revents: 0,
    }
}

impl Server {
    pub fn new(socket: UnixListener, pid: i32) -> Self {
        // SAFETY: pidfd_open returns a new descriptor on success. Older
        // kernels can still use the bounded waitpid polling interval.
        let main = unsafe {
            check(libc::syscall(libc::SYS_pidfd_open, pid, 0) as i32)
                .ok()
                .map(|fd| File::from_raw_fd(fd))
        };
        Self {
            socket,
            main,
            helpers: BTreeSet::new(),
        }
    }

    pub fn reap(&mut self, pid: i32) {
        self.helpers.remove(&pid);
    }

    pub fn poll(&mut self, guest: &Guest, delay: Duration) {
        let mut fds = [
            watch(self.socket.as_raw_fd(), libc::POLLIN),
            watch(
                self.main.as_ref().map_or(-1, AsRawFd::as_raw_fd),
                libc::POLLIN,
            ),
        ];
        let timeout = if self.main.is_some() {
            delay.as_millis() as i32
        } else {
            25.min(delay.as_millis() as i32)
        };
        // SAFETY: fds contains two initialized entries for the call.
        if unsafe { libc::poll(fds.as_mut_ptr(), 2, timeout) } <= 0 || fds[0].revents == 0 {
            return;
        }
        let Ok((mut stream, _)) = self.socket.accept() else {
            return;
        };
        if self.helpers.len() >= 4 {
            return;
        }
        // PID 1 is single threaded. File I/O and slow clients must never
        // block health checks, exit detection or the private status pipe.
        match unsafe { libc::fork() } {
            0 => {
                let _ = serve(guest, &mut stream);
                // SAFETY: no inherited cleanup or status-pipe flush.
                unsafe { libc::_exit(0) }
            }
            pid if pid > 0 => {
                self.helpers.insert(pid);
            }
            _ => {}
        }
    }
}

fn serve(guest: &Guest, stream: &mut UnixStream) -> Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.set_write_timeout(Some(Duration::from_secs(15)))?;
    let mut input = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    input.by_ref().take(24577).read_line(&mut line)?;
    ensure!(line.ends_with('\n'), "missing request");
    if let Some(path) = serde_json::from_str::<Option<String>>(&line)? {
        let reply = files::browse(&path).unwrap_or_else(|err| json!({"error":format!("{err:#}")}));
        serde_json::to_writer(stream, &reply)?;
    } else if let Err(err) = terminal(guest, input, stream) {
        write!(stream, "\r\nLocker: {err:#}\r\n")?;
    }
    Ok(())
}

#[derive(serde::Deserialize)]
#[serde(untagged)]
enum Input {
    Data(String),
    Resize { rows: u16, cols: u16 },
}

fn resize(master: &File, rows: u16, cols: u16) -> io::Result<()> {
    let size = libc::winsize {
        ws_row: rows.clamp(1, 500),
        ws_col: cols.clamp(2, 1000),
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: TIOCSWINSZ reads a single winsize from a valid pointer.
    check(unsafe { libc::ioctl(master.as_raw_fd(), libc::TIOCSWINSZ, &size) })?;
    Ok(())
}

fn terminal(guest: &Guest, input: BufReader<UnixStream>, out: &mut UnixStream) -> Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut master = File::options()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOCTTY | libc::O_NONBLOCK)
        .open("/dev/pts/ptmx")
        .context("opening the private terminal")?;
    let fd = master.as_raw_fd();
    // SAFETY: unlock this PTY, then acquire its paired slave directly.
    let slave = unsafe {
        check(libc::ioctl(fd, libc::TIOCSPTLCK, &0i32))?;
        File::from_raw_fd(check(libc::ioctl(
            fd,
            libc::TIOCGPTPEER,
            libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC,
        ))?)
    };
    resize(&master, 24, 80)?;
    let mut command = Command::new("/bin/sh");
    command
        .arg("-i")
        .env_clear()
        .envs(&guest.env)
        .env("TERM", "xterm-256color")
        .current_dir(&guest.cwd)
        .stdin(slave.try_clone()?)
        .stdout(slave.try_clone()?)
        .stderr(slave);
    // SAFETY: no allocation after fork. fd 0 is the new PTY slave.
    unsafe {
        command.pre_exec(|| {
            check(libc::setsid())?;
            check(libc::ioctl(0, libc::TIOCSCTTY, 0))?;
            Ok(())
        });
    }
    let mut shell = command
        .spawn()
        .context("could not start /bin/sh in this image")?;
    drop(command);
    let result = relay(input, out, &mut master, &mut shell);
    // The shell remains our direct child until wait; never signal the
    // application. Closing the master also hangs up the foreground job.
    drop(master);
    let _ = shell.kill();
    let _ = shell.wait();
    result
}

fn relay(
    mut input: BufReader<UnixStream>,
    out: &mut UnixStream,
    pty: &mut File,
    shell: &mut std::process::Child,
) -> Result<()> {
    let mut bytes = [0; 8192];
    let mut pending = Vec::new();
    let mut resume = Instant::now();
    loop {
        // BusyBox ash can consume the next keystrokes as part of a cursor
        // position reply until its escape parser times out. Leave a gap
        // after that reply, still draining output and watching for EOF.
        let pause = resume.saturating_duration_since(Instant::now());
        let reading = pending.is_empty() && pause.is_zero();
        let buffered = reading && !input.buffer().is_empty();
        let mut fds = [
            watch(
                out.as_raw_fd(),
                libc::POLLRDHUP | if reading { libc::POLLIN } else { 0 },
            ),
            watch(
                pty.as_raw_fd(),
                libc::POLLIN | if pending.is_empty() { 0 } else { libc::POLLOUT },
            ),
        ];
        // SAFETY: descriptors stay open for this poll.
        let wait = if buffered {
            0
        } else if !pause.is_zero() {
            pause.as_millis() as i32 + 1
        } else {
            500
        };
        check(unsafe { libc::poll(fds.as_mut_ptr(), 2, wait) })?;
        if fds[0].revents & (libc::POLLRDHUP | libc::POLLHUP | libc::POLLERR) != 0 {
            break;
        }
        if fds[1].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 {
            match pty.read(&mut bytes) {
                Ok(0) => break,
                Ok(n) => out.write_all(&bytes[..n])?,
                Err(e) if e.raw_os_error() == Some(libc::EIO) => break,
                Err(e) => return Err(e.into()),
            }
        } else if shell.try_wait()?.is_some() {
            break;
        }
        if buffered || fds[0].revents & libc::POLLIN != 0 {
            let mut line = String::new();
            input.by_ref().take(8193).read_line(&mut line)?;
            if !line.ends_with('\n') {
                break;
            }
            match serde_json::from_str(&line)? {
                Input::Data(data) => pending = data.into_bytes(),
                Input::Resize { rows, cols } => resize(pty, rows, cols)?,
            }
        }
        if !pending.is_empty() {
            match pty.write(&pending) {
                Ok(n) => {
                    if n == pending.len()
                        && pending.starts_with(b"\x1b[")
                        && pending.ends_with(b"R")
                        && pending[2..n - 1]
                            .iter()
                            .all(|c| c.is_ascii_digit() || *c == b';')
                    {
                        resume = Instant::now() + Duration::from_millis(100);
                    }
                    pending.drain(..n);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => (),
                Err(e) => return Err(e.into()),
            }
        }
    }
    Ok(())
}
