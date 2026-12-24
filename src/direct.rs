//! A Windows listener per new publication. Start it before WSL can claim
//! the port. The hidden child exits on cancelled up, route removal or guest
//! disconnect. No workstation-wide service, network adapter or firewall rule.
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use ring::{
    hmac,
    rand::{SecureRandom, SystemRandom},
};
use std::{
    fs,
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};
use std::{
    io::{self, BufRead, Read, Write},
    net::{Ipv4Addr, Shutdown, TcpListener, TcpStream},
    os::windows::{io::FromRawSocket, process::CommandExt},
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
    time::Duration,
};
use windows_sys::Win32::{Networking::WinSock as ws, System::Registry as reg};

const HELPER: &str = "__locker_port_link_v1";

fn vm() -> Option<u128> {
    const COMPUTE_SYSTEMS: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\HostComputeService\VolatileStore\ComputeSystem";
    let path: Vec<_> = COMPUTE_SYSTEMS.encode_utf16().chain([0]).collect();
    let mut key = std::ptr::null_mut();
    let mut name = [0u16; 64];
    let mut len = name.len() as u32;
    let mut next = [0u16; 64];
    let mut n = next.len() as u32;
    // SAFETY: all buffers are initialized, lengths are in UTF-16 units,
    // and the opened read-only handle is closed on both enumeration paths.
    unsafe {
        if reg::RegOpenKeyExW(
            reg::HKEY_LOCAL_MACHINE,
            path.as_ptr(),
            0,
            reg::KEY_ENUMERATE_SUB_KEYS,
            &mut key,
        ) != 0
        {
            return None;
        }
        let first = reg::RegEnumKeyExW(
            key,
            0,
            name.as_mut_ptr(),
            &mut len,
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
        let second = reg::RegEnumKeyExW(
            key,
            1,
            next.as_mut_ptr(),
            &mut n,
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
        reg::RegCloseKey(key);
        // Ambiguous VM selection is left to WSL's native forwarding.
        if first != 0 || second != 259 {
            return None;
        }
    }
    u128::from_str_radix(
        &String::from_utf16(&name[..len as usize])
            .ok()?
            .replace('-', ""),
        16,
    )
    .ok()
}
#[derive(Clone, Copy)]
struct Guest {
    vm: u128,
    port: u32,
    cookie: u128,
}
impl Guest {
    fn open(self, port: u16, kind: u8) -> Result<TcpStream> {
        use windows_sys::core::GUID;
        #[repr(C)]
        struct Address {
            family: u16,
            reserved: u16,
            vm: GUID,
            service: GUID,
        }
        let address = Address {
            family: ws::AF_HYPERV,
            reserved: 0,
            vm: GUID::from_u128(self.vm),
            service: GUID::from_u128(
                (u128::from(self.port) << 96) | 0xfacb_11e6_bd58_6400_6a79_86d3,
            ),
        };
        // SAFETY: TcpListener has initialized Winsock. This connected stream
        // uses only generic Winsock reads, writes, shutdown and closesocket.
        let mut socket = unsafe {
            let fd = ws::socket(ws::AF_HYPERV as i32, ws::SOCK_STREAM, 1);
            ensure!(fd != ws::INVALID_SOCKET, "Hyper-V socket unavailable");
            let stream = TcpStream::from_raw_socket(fd as _);
            ensure!(
                ws::connect(fd, (&raw const address).cast(), size_of::<Address>() as i32) == 0,
                "Hyper-V connection failed: {}",
                ws::WSAGetLastError()
            );
            stream
        };
        let _ = socket.set_read_timeout(Some(Duration::from_secs(3)));
        let mut id = [0; 16];
        socket.read_exact(&mut id)?;
        ensure!(u128::from_le_bytes(id) == self.cookie, "unexpected guest");
        socket.write_all(&port.to_le_bytes())?;
        socket.write_all(&[kind])?;
        if kind == 0 {
            let mut ok = [0];
            socket.read_exact(&mut ok)?;
            ensure!(ok == [1], "route unavailable");
        }
        let _ = socket.set_read_timeout(None);
        Ok(socket)
    }
}

static CLIENTS: AtomicUsize = AtomicUsize::new(0);
fn relay(client: TcpStream, guest: Guest, port: u16) {
    let Ok(server) = guest.open(port, 1) else {
        return;
    };
    let _ = client.set_nodelay(true);
    thread::scope(|scope| {
        scope.spawn(|| {
            let _ = io::copy(&mut &client, &mut &server);
            let _ = server.shutdown(Shutdown::Write);
        });
        let _ = io::copy(&mut &server, &mut &client);
        let _ = client.shutdown(Shutdown::Write);
    });
}

fn serve(
    listener: TcpListener,
    guest: Guest,
    port: u16,
    mut watch: TcpStream,
    _session: Option<fs::File>,
) {
    let done = Arc::new(AtomicBool::new(false));
    let stop = done.clone();
    thread::spawn(move || {
        let _ = watch.read(&mut [0]);
        stop.store(true, Ordering::Release);
        let _ = TcpStream::connect((Ipv4Addr::LOCALHOST, port));
    });
    for client in listener.incoming() {
        if done.load(Ordering::Acquire) {
            break;
        }
        let Ok(client) = client else {
            continue;
        };
        if CLIENTS.fetch_add(1, Ordering::Relaxed) >= 256 {
            CLIENTS.fetch_sub(1, Ordering::Relaxed);
            continue;
        }
        thread::spawn(move || {
            relay(client, guest, port);
            CLIENTS.fetch_sub(1, Ordering::Relaxed);
        });
    }
}

pub fn is_helper() -> bool {
    std::env::args_os().nth(1).is_some_and(|a| a == HELPER)
}
pub fn worker() -> Result<()> {
    let vm = vm().context("no unique WSL VM")?;
    let mut input = io::stdin().lock();
    let mut line = String::new();
    input.read_line(&mut line)?;
    let mut listeners = vec![];
    for p in line.split_whitespace() {
        let port = p.parse::<u16>()?;
        listeners.push((port, TcpListener::bind((Ipv4Addr::LOCALHOST, port))?));
    }
    io::stdout().write_all(&[1])?;
    io::stdout().flush()?;
    line.clear();
    input.read_line(&mut line)?;
    let mut fields = line.split_whitespace();
    let port = fields.next().context("cancelled")?;
    let cookie = fields.next().context("missing identity")?;
    let key = fields.next().unwrap_or_default();
    let guest = Guest {
        vm,
        port: port.parse()?,
        cookie: cookie.parse()?,
    };
    let mut threads = vec![];
    for (port, listener) in listeners {
        let watch = guest.open(port, 0)?;
        let session = publish(guest, port, key).ok();
        threads.push(thread::spawn(move || {
            serve(listener, guest, port, watch, session)
        }));
    }
    io::stdout().write_all(&[1])?;
    io::stdout().flush()?;
    for t in threads {
        let _ = t.join();
    }
    Ok(())
}

pub struct Pending(Child);
impl Pending {
    pub fn prepare(project: &locker_core::Project, busy: &[u16]) -> Option<Self> {
        let ports: Vec<_> = project
            .workload()
            .services
            .values()
            .flat_map(|s| &s.ports)
            .map(|p| p.host)
            .filter(|p| !busy.contains(p))
            .map(|p| p.to_string())
            .collect();
        if ports.is_empty() {
            return None;
        }
        // The shell may hold inheritable pipeline handles open in the CLI.
        // Never keep those pipes alive after this invocation returns.
        use std::os::windows::io::AsRawHandle;
        for fd in [
            io::stdin().as_raw_handle(),
            io::stdout().as_raw_handle(),
            io::stderr().as_raw_handle(),
        ] {
            // SAFETY: these are borrowed standard handles. Only inheritance changes.
            unsafe {
                windows_sys::Win32::Foundation::SetHandleInformation(
                    fd,
                    windows_sys::Win32::Foundation::HANDLE_FLAG_INHERIT,
                    0,
                );
            }
        }
        let mut child = Command::new(std::env::current_exe().ok()?)
            .arg(HELPER)
            .creation_flags(0x08000000)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        writeln!(child.stdin.as_mut()?, "{}", ports.join(" ")).ok()?;
        child.stdout.as_mut()?.read_exact(&mut [0]).ok()?;
        Some(Self(child))
    }
    pub fn finish(mut self, trailer: &str) -> io::Result<()> {
        writeln!(self.0.stdin.take().unwrap(), "{trailer}")?;
        self.0.stdout.as_mut().unwrap().read_exact(&mut [0])
    }
}

fn session(port: u16) -> Result<PathBuf> {
    let home = std::env::var_os("LOCALAPPDATA").context("missing application data path")?;
    Ok(PathBuf::from(home)
        .join("Locker")
        .join("live")
        .join(format!("{port}.link")))
}

// Windows deletes this file when the listener's last handle closes, even
// after a crash. It grants only the ability to ask about an exact repeat.
fn publish(guest: Guest, port: u16, key: &str) -> Result<fs::File> {
    let path = session(port)?;
    fs::create_dir_all(path.parent().unwrap())?;
    let mut file = fs::File::options()
        .create_new(true)
        .write(true)
        .custom_flags(0x04000000 | 0x100) // FILE_FLAG_DELETE_ON_CLOSE | FILE_ATTRIBUTE_TEMPORARY
        .open(path)?;
    write!(file, "{} {} {} {key}", guest.vm, guest.port, guest.cookie)?;
    Ok(file)
}

pub fn unchanged(
    bundle: &locker_core::Bundle,
    wire: &[u8],
    dir: &Path,
    busy: &[u16],
) -> Result<String> {
    let port = *busy.first().context("no listener")?;
    ensure!(
        bundle
            .project
            .workload()
            .services
            .values()
            .map(|s| s.ports.len())
            .sum::<usize>()
            == busy.len(),
        "new publication"
    );
    let mut endpoint = String::new();
    fs::File::open(session(port)?)?
        .take(256)
        .read_to_string(&mut endpoint)?;
    let mut fields = endpoint.split_whitespace();
    let guest = Guest {
        vm: fields.next().context("VM")?.parse()?,
        port: fields.next().context("address")?.parse()?,
        cookie: fields.next().context("identity")?.parse()?,
    };
    let secret = STANDARD.decode(fields.next().context("key")?)?;
    ensure!(secret.len() == 32, "unknown link");
    let key = hmac::Key::new(hmac::HMAC_SHA256, &secret);
    let mut nonce = [0u8; 16];
    SystemRandom::new()
        .fill(&mut nonce)
        .map_err(|_| anyhow::anyhow!("nonce unavailable"))?;
    let mut mac = hmac::Context::with_key(&key);
    mac.update(&nonce);
    let builds = bundle
        .project
        .workload()
        .services
        .values()
        .filter(|s| s.build.is_some());
    let budget = if builds.clone().next().is_some() {
        crate::context::budget()?
    } else {
        0
    };
    mac.update(&budget.to_le_bytes());
    let mut size = 4;
    let mut frame = |data: &[u8]| -> Result<()> {
        size += 4 + data.len();
        ensure!(size <= locker_core::LIVE_CHECK_LIMIT, "large request");
        mac.update(&(data.len() as u32).to_le_bytes());
        mac.update(data);
        Ok(())
    };
    frame(wire)?;
    for svc in builds {
        let build = svc.build.as_ref().unwrap();
        let path = crate::compose_env::scoped(dir, &build.context)?;
        frame(&crate::context::encode(&path, build, &svc.image, false)?)?;
    }
    let tag = mac.sign();
    let query = [nonce.as_slice(), tag.as_ref()].concat();
    let mut stream = guest.open(port, 2)?;
    stream.set_read_timeout(Some(Duration::from_millis(250)))?;
    stream.write_all(&query)?;
    let mut response = String::new();
    stream.take(65536).read_to_string(&mut response)?;
    let (signature, report) = response.split_once(' ').context("miss")?;
    let signed = [b"answer".as_slice(), &query, report.as_bytes()].concat();
    hmac::verify(&key, &signed, &STANDARD.decode(signature)?)
        .map_err(|_| anyhow::anyhow!("invalid acknowledgment"))?;
    Ok(report.into())
}
