//! Start the unprivileged packet forwarder *outside* a private network.
//! Only a TAP descriptor crosses the boundary. No host routes, firewall
//! rules, privileged port forwards or namespace handles go to the guest.
use crate::link;
use anyhow::{Context, Result, ensure};
use std::{
    fs::File,
    io::{self, Read},
    os::{
        fd::AsRawFd,
        unix::{net::UnixStream, process::CommandExt},
    },
    process::{Child, Command, Stdio},
    thread,
    time::Duration,
};

pub const RESOLVER: &str = "nameserver 10.0.2.3\noptions timeout:2 attempts:2\n";

pub struct Uplink(Child);

impl Uplink {
    pub fn start(tap: File) -> Result<Self> {
        let (mut ready, signal) = UnixStream::pair()?;
        ready.set_read_timeout(Some(Duration::from_secs(5)))?;
        let tap_fd = tap.as_raw_fd();
        let ready_fd = signal.as_raw_fd();
        let net = locker_images::sibling("net")?;
        let mut cmd = if net.is_dir() {
            // Run the bundled musl binary on both glibc and musl hosts.
            let mut cmd = Command::new(net.join("ld-musl.so.1"));
            cmd.arg("--library-path")
                .arg(&net)
                .arg(net.join("slirp4netns"));
            cmd
        } else {
            Command::new("/usr/bin/slirp4netns")
        };
        cmd.env_clear()
            .current_dir("/")
            .args([
                "--netns-type=tapfd",
                "--disable-host-loopback",
                "--enable-seccomp",
                "--exit-fd=0",
                &format!("--ready-fd={ready_fd}"),
                &tap_fd.to_string(),
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null());
        // SAFETY: only async-signal-safe syscalls between fork and exec.
        // The parent keeps both descriptors open until spawn completes.
        unsafe {
            cmd.pre_exec(move || {
                if libc::fcntl(tap_fd, libc::F_SETFD, 0) < 0
                    || libc::fcntl(ready_fd, libc::F_SETFD, 0) < 0
                    || libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) < 0
                {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut uplink = Self(
            cmd.spawn()
                .context("starting slirp4netns (run scripts/deploy.ps1)")?,
        );
        drop(signal);
        drop(tap);
        let mut ack = [0];
        ready
            .read_exact(&mut ack)
            .context("waiting for the private uplink")?;
        ensure!(
            ack[0] == b'1' && uplink.0.try_wait()?.is_none(),
            "uplink startup failed"
        );
        Ok(uplink)
    }

    /// Single-command runs use a temporary thread to create the namespace.
    /// It exits before we create the PID namespace or fork its init.
    pub fn standalone() -> Result<Self> {
        let (ns, tap) = thread::spawn(|| -> Result<_> {
            // SAFETY: only the temporary thread changes network namespaces.
            if unsafe { libc::unshare(libc::CLONE_NEWNET) } < 0 {
                return Err(io::Error::last_os_error().into());
            }
            link::configure(&[])?;
            Ok((File::open("/proc/thread-self/ns/net")?, link::uplink()?))
        })
        .join()
        .map_err(|_| anyhow::anyhow!("network setup thread exited"))??;
        let link = Self::start(tap)?;
        // SAFETY: ns is a live handle to the namespace created above.
        if unsafe { libc::setns(ns.as_raw_fd(), libc::CLONE_NEWNET) } < 0 {
            return Err(io::Error::last_os_error().into());
        }
        Ok(link)
    }

    pub fn alive(&mut self) -> Result<bool> {
        Ok(self.0.try_wait()?.is_none())
    }
}

impl Drop for Uplink {
    fn drop(&mut self) {
        // Also exits on EOF when the owner dies without running Drop.
        drop(self.0.stdin.take());
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
