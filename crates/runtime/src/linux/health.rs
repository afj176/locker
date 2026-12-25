//! Periodic probes run as children of the guest init, after pivot_root and
//! capability drop. The application never receives the status pipe.
use super::{CHILD, Guest, check};
use anyhow::Result;
use locker_core::HealthCheck;
use std::{
    io::{self, Write},
    os::unix::process::CommandExt,
    process::{Command, Stdio},
    sync::atomic::Ordering,
    thread,
    time::{Duration, Instant},
};

pub(super) fn report(event: u8) -> Result<()> {
    let mut output = io::stdout().lock();
    output.write_all(&[event])?;
    output.flush()?;
    Ok(())
}

struct Probe {
    config: HealthCheck,
    pid: Option<i32>,
    deadline: Instant,
    grace: Instant,
    failures: u32,
    health: Option<bool>,
    timed_out: bool,
    in_grace: bool,
}

impl Probe {
    fn new(config: HealthCheck) -> Self {
        let now = Instant::now();
        let grace = now + config.start_period;
        let delay = if now < grace {
            config.start_interval.min(config.start_period)
        } else {
            config.interval
        };
        Self {
            config,
            pid: None,
            deadline: now + delay,
            grace,
            failures: 0,
            health: None,
            timed_out: false,
            in_grace: false,
        }
    }
    fn finish(&mut self, success: bool) -> Result<()> {
        if let Some(pid) = self.pid.take() {
            // The probe owns a separate process group. Reap helper processes
            // left by shells without ever signalling the service group.
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
            }
        }
        let prev = self.health;
        if success && !self.timed_out {
            self.failures = 0;
            self.health = Some(true);
        } else if !self.in_grace {
            self.failures = self.failures.saturating_add(1);
            if self.failures >= self.config.retries {
                self.health = Some(false);
            }
        }
        if self.health != prev {
            if self.health == Some(false) {
                eprintln!("locker: unhealthy after {} failed checks", self.failures);
            }
            report(if self.health == Some(true) {
                b'H'
            } else {
                b'U'
            })?;
        }
        let now = Instant::now();
        self.deadline = now
            + if self.health.is_none() && now < self.grace {
                self.config.start_interval.min(self.grace - now)
            } else {
                self.config.interval
            };
        Ok(())
    }

    fn tick(&mut self, guest: &Guest) -> Result<()> {
        let now = Instant::now();
        if now >= self.deadline {
            if let Some(pid) = self.pid {
                if !self.timed_out {
                    self.timed_out = true;
                    eprintln!("locker: healthcheck timed out");
                    // SAFETY: this is the unreaped child in its own process group.
                    unsafe {
                        libc::kill(-pid, libc::SIGKILL);
                        libc::kill(pid, libc::SIGKILL);
                    }
                }
            } else {
                self.timed_out = false;
                self.in_grace = self.health.is_none() && now < self.grace;
                let args = &self.config.command;
                match Command::new(&args[0])
                    .args(&args[1..])
                    .env_clear()
                    .envs(&guest.env)
                    .current_dir(&guest.cwd)
                    .process_group(0)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                {
                    Ok(child) => {
                        self.pid = Some(child.id() as i32);
                        self.deadline = Instant::now() + self.config.timeout;
                    }
                    Err(e) => {
                        eprintln!("locker: healthcheck launch failed: {e}");
                        self.finish(false)?;
                    }
                }
            }
        }
        Ok(())
    }
}

pub(super) fn supervise(
    main: i32,
    guest: &Guest,
    config: Option<HealthCheck>,
    listener: Option<std::os::unix::net::UnixListener>,
) -> Result<u8> {
    CHILD.store(main, Ordering::Relaxed);
    let mut probe = config.map(Probe::new);
    let mut tools = listener.map(|l| super::tools::Server::new(l, main));
    loop {
        let mut status = 0;
        // SAFETY: the status buffer remains valid for the synchronous syscall.
        match check(unsafe { libc::waitpid(-1, &mut status, libc::WNOHANG) }) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
            Ok(pid) if pid == main => {
                CHILD.store(0, Ordering::Relaxed);
                return Ok(if libc::WIFEXITED(status) {
                    libc::WEXITSTATUS(status) as u8
                } else {
                    (128 + libc::WTERMSIG(status)) as u8
                });
            }
            Ok(0) => {
                let delay = if let Some(probe) = &mut probe {
                    probe.tick(guest)?;
                    let delay = probe.deadline.saturating_duration_since(Instant::now());
                    let cap = Duration::from_millis(if probe.pid.is_some() { 10 } else { 75 });
                    delay.clamp(Duration::from_millis(1), cap)
                } else {
                    Duration::from_millis(500)
                };
                if let Some(server) = &mut tools {
                    server.poll(guest, delay);
                } else {
                    thread::sleep(delay);
                }
            }
            Ok(pid) => {
                if let Some(probe) = probe.as_mut().filter(|p| p.pid == Some(pid)) {
                    probe.finish(libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0)?
                } else if let Some(server) = &mut tools {
                    server.reap(pid);
                }
            }
        }
    }
}
