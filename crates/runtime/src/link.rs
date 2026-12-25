//! Small rtnetlink client for project bridges and uplinks. All sockets here are
//! opened after entering a private network namespace, never on the WSL host.
use anyhow::{Context, Result, ensure};
use std::{
    ffi::CString,
    fs, io,
    net::Ipv4Addr,
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    time::Duration,
};

fn attr(buf: &mut Vec<u8>, kind: u16, data: &[u8]) {
    buf.extend_from_slice(&((4 + data.len()) as u16).to_ne_bytes());
    buf.extend_from_slice(&kind.to_ne_bytes());
    buf.extend_from_slice(data);
    buf.resize(buf.len().next_multiple_of(4), 0);
}
fn text(buf: &mut Vec<u8>, kind: u16, value: &str) {
    attr(buf, kind, CString::new(value).unwrap().as_bytes_with_nul());
}

fn request(kind: u16, create: bool, body: Vec<u8>) -> Result<()> {
    let mut flags = libc::NLM_F_REQUEST | libc::NLM_F_ACK;
    if create {
        flags |= libc::NLM_F_CREATE | libc::NLM_F_EXCL;
    }
    // nlmsghdr. A fresh unicast socket per transaction has just one pending ACK.
    let mut packet = Vec::with_capacity(16 + body.len());
    packet.extend_from_slice(&((body.len() + 16) as u32).to_ne_bytes());
    packet.extend_from_slice(&kind.to_ne_bytes());
    packet.extend_from_slice(&(flags as u16).to_ne_bytes());
    packet.extend_from_slice(&1u32.to_ne_bytes());
    packet.extend_from_slice(&0u32.to_ne_bytes());
    packet.extend_from_slice(&body);
    // SAFETY: owned socket, fixed initialized sockaddr_nl for the kernel and
    // live buffers with explicit lengths. Only parse the fixed ACK fields.
    unsafe {
        let fd = libc::socket(
            libc::AF_NETLINK,
            libc::SOCK_RAW | libc::SOCK_CLOEXEC,
            libc::NETLINK_ROUTE,
        );
        if fd < 0 {
            return Err(io::Error::last_os_error().into());
        }
        let socket = OwnedFd::from_raw_fd(fd);
        let mut peer: libc::sockaddr_nl = std::mem::zeroed();
        peer.nl_family = libc::AF_NETLINK as _;
        let n = libc::sendto(
            socket.as_raw_fd(),
            packet.as_ptr().cast(),
            packet.len(),
            0,
            (&raw const peer).cast(),
            size_of::<libc::sockaddr_nl>() as _,
        );
        if n < 0 {
            return Err(io::Error::last_os_error().into());
        }
        let mut wait = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        ensure!(
            libc::poll(&mut wait, 1, Duration::from_secs(3).as_millis() as i32) > 0,
            "rtnetlink timeout"
        );
        let mut reply = [0u8; 4096];
        let n = libc::recv(fd, reply.as_mut_ptr().cast(), reply.len(), 0);
        ensure!(
            n >= 20 && u16::from_ne_bytes([reply[4], reply[5]]) == libc::NLMSG_ERROR as u16,
            "invalid rtnetlink acknowledgement"
        );
        let error = i32::from_ne_bytes(reply[16..20].try_into().unwrap());
        if error < 0 {
            return Err(io::Error::from_raw_os_error(-error).into());
        }
    }
    Ok(())
}

fn index(name: &str) -> Result<u32> {
    let name = CString::new(name)?;
    // SAFETY: the NUL-terminated name outlives this lookup.
    let idx = unsafe { libc::if_nametoindex(name.as_ptr()) };
    ensure!(idx != 0, "interface {name:?} unavailable");
    Ok(idx)
}
fn activate(name: &str, master: Option<u32>) -> Result<()> {
    set_up(name, master, true)
}

pub fn set_bridge(net: u8, up: bool) -> Result<()> {
    set_up(&format!("br{net}"), None, up)
}

fn set_up(name: &str, master: Option<u32>, up: bool) -> Result<()> {
    // ifinfomsg: family, pad, type, index, flags, change mask.
    let mut msg = vec![0; 4];
    msg.extend_from_slice(&index(name)?.to_ne_bytes());
    let mask = libc::IFF_UP as u32;
    msg.extend_from_slice(&(if up { mask } else { 0 }).to_ne_bytes());
    msg.extend_from_slice(&mask.to_ne_bytes());
    if let Some(idx) = master {
        attr(&mut msg, libc::IFLA_MASTER, &idx.to_ne_bytes());
    }
    request(libc::RTM_NEWLINK, false, msg).with_context(|| format!("setting link state for {name}"))
}
pub fn address(name: &str, addr: Ipv4Addr) -> Result<()> {
    // ifaddrmsg: family, prefix length, flags, scope, index.
    let mut msg = vec![libc::AF_INET as u8, 24, 0, 0];
    msg.extend_from_slice(&index(name)?.to_ne_bytes());
    attr(&mut msg, libc::IFA_LOCAL, &addr.octets());
    attr(&mut msg, libc::IFA_ADDRESS, &addr.octets());
    request(libc::RTM_NEWADDR, true, msg).with_context(|| format!("assigning {addr}"))
}
pub fn no_forwarding() -> Result<()> {
    const PATH: &str = "/proc/sys/net/ipv4/ip_forward";
    if fs::read_to_string(PATH)?.trim() != "0" {
        fs::write(PATH, "0\n").context("disabling routing inside the private namespace")?;
    }
    ensure!(
        fs::read_to_string(PATH)?.trim() == "0",
        "unexpected routing between networks"
    );
    Ok(())
}
pub fn bridge(net: u8) -> Result<()> {
    let name = format!("br{net}");
    let mut msg = vec![0; 16];
    text(&mut msg, libc::IFLA_IFNAME, &name);
    // A bridge must keep its identity when the lowest-address peer leaves.
    attr(&mut msg, libc::IFLA_ADDRESS, &[0x02, 0x4c, 0x4b, 0, net, 1]);
    let mut info = vec![];
    text(&mut info, libc::IFLA_INFO_KIND, "bridge");
    attr(&mut msg, libc::IFLA_LINKINFO, &info);
    request(libc::RTM_NEWLINK, true, msg).context("creating isolated Linux bridge")?;
    activate(&name, None)?;
    address(&name, Ipv4Addr::new(10, 219, net, 1))
}
pub fn pair(host: &str, peer: &str, ip: Ipv4Addr, fd: i32) -> Result<()> {
    let [_, _, net, member] = ip.octets();
    const VETH_INFO_PEER: u16 = 1;
    let master = index(&format!("br{net}"))?;
    let mut other = vec![0; 16];
    text(&mut other, libc::IFLA_IFNAME, peer);
    // Reusing an address after rollback must also reuse its neighbour entry.
    // Network namespaces isolate equivalent addresses in different projects.
    attr(
        &mut other,
        libc::IFLA_ADDRESS,
        &[0x02, 0x4c, 0x4b, 0, net, member],
    );
    attr(&mut other, libc::IFLA_NET_NS_FD, &fd.to_ne_bytes());
    let mut data = vec![];
    attr(&mut data, VETH_INFO_PEER, &other);
    let mut info = vec![];
    text(&mut info, libc::IFLA_INFO_KIND, "veth");
    attr(&mut info, libc::IFLA_INFO_DATA, &data);
    let mut msg = vec![0; 16];
    text(&mut msg, libc::IFLA_IFNAME, host);
    attr(&mut msg, libc::IFLA_LINKINFO, &info);
    request(libc::RTM_NEWLINK, true, msg).context("creating service veth pair")?;
    activate(host, Some(master))
}
pub fn configure(addresses: &[Ipv4Addr]) -> Result<()> {
    no_forwarding()?;
    activate("lo", None)?;
    for (i, ip) in addresses.iter().enumerate() {
        let peer = format!("eth{i}");
        activate(&peer, None)?;
        address(&peer, *ip)?;
    }
    Ok(())
}

/// Only in a fresh network namespace. A more specific connected /24 takes
/// precedence over the unreachable project pool, even with a default route.
pub fn uplink() -> Result<fs::File> {
    let tap = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/net/tun")?;
    const NAME: &str = "uplink0";
    // SAFETY: zeroed ifreq, a short NUL-terminated name and the flags union member.
    unsafe {
        let mut req: libc::ifreq = std::mem::zeroed();
        for (dest, b) in req.ifr_name.iter_mut().zip(NAME.bytes()) {
            *dest = b as _;
        }
        req.ifr_ifru.ifru_flags = (libc::IFF_TAP | libc::IFF_NO_PI) as _;
        if libc::ioctl(tap.as_raw_fd(), libc::TUNSETIFF as _, &mut req) < 0 {
            return Err(io::Error::last_os_error()).context("creating Locker TAP");
        }
    }
    activate(NAME, None)?;
    address(NAME, Ipv4Addr::new(10, 0, 2, 100))?;
    let route = |prefix, kind| {
        vec![
            libc::AF_INET as u8,
            prefix,
            0,
            0,
            libc::RT_TABLE_MAIN,
            libc::RTPROT_STATIC,
            libc::RT_SCOPE_UNIVERSE,
            kind,
            0,
            0,
            0,
            0,
        ]
    };
    let mut private = route(16, libc::RTN_UNREACHABLE);
    attr(&mut private, libc::RTA_DST, &[10, 219, 0, 0]);
    request(libc::RTM_NEWROUTE, true, private).context("protecting private networks")?;
    let mut default = route(0, libc::RTN_UNICAST);
    attr(&mut default, libc::RTA_GATEWAY, &[10, 0, 2, 2]);
    attr(&mut default, libc::RTA_OIF, &index(NAME)?.to_ne_bytes());
    request(libc::RTM_NEWROUTE, true, default).context("adding default route")?;
    Ok(tap)
}
