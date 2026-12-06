use std::collections::HashSet;
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};

/// An active local IPv4 LAN interface suitable for device-to-PC WebSocket connections.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LanInterface {
    pub name: String,
    pub ip: Ipv4Addr,
    pub broadcast: Option<Ipv4Addr>,
}

/// Returns `true` if `ip` is a usable host LAN IPv4 address (not loopback, link-local,
/// multicast, broadcast, or RFC 2544 benchmark/TUN proxy range `198.18.0.0/15`).
pub fn is_routable_lan_ipv4(ip: Ipv4Addr) -> bool {
    if ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_multicast()
        || ip.is_documentation()
    {
        return false;
    }
    let octets = ip.octets();
    // Filter RFC 2544 benchmark range (198.18.0.0/15), commonly used by Clash/Surge/VPN TUNs.
    if octets[0] == 198 && (octets[1] == 18 || octets[1] == 19) {
        return false;
    }
    // Filter CGNAT / Tailscale virtual range (100.64.0.0/10) only if not private; keep if needed
    // but deprioritize via interface rank.
    true
}

fn is_virtual_interface_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let prefixes = [
        "lo", "utun", "tun", "tap", "ppp", "docker", "br-", "veth", "vmnet", "vboxnet", "virbr",
        "awdl", "llw", "anpi", "bridge", "gif", "stf", "wg", "tailscale", "zt",
    ];
    prefixes.iter().any(|p| lower.starts_with(p))
}

fn interface_rank(iface: &LanInterface) -> (u8, u8, String) {
    let virtual_penalty = if is_virtual_interface_name(&iface.name) {
        1
    } else {
        0
    };
    let octets = iface.ip.octets();
    // Prefer standard RFC 1918 LAN addresses: 192.168.x.x > 10.x.x.x > 172.16-31.x.x > others.
    let ip_rank = if octets[0] == 192 && octets[1] == 168 {
        0
    } else if octets[0] == 10 {
        1
    } else if octets[0] == 172 && (16..=31).contains(&octets[1]) {
        2
    } else {
        3
    };
    (virtual_penalty, ip_rank, iface.name.clone())
}

/// Discovers active local IPv4 LAN interfaces (IP + subnet broadcast), excluding loopback,
/// point-to-point VPN/TUN tunnels, and non-routable ranges.
pub fn discover_lan_interfaces() -> Vec<LanInterface> {
    let mut list = discover_platform_interfaces();

    // Fallback: ask OS routing table for default outbound interface if enumeration found nothing.
    if list.is_empty() {
        if let Some(ip) = probe_default_route_ipv4() {
            if is_routable_lan_ipv4(ip) {
                let octets = ip.octets();
                list.push(LanInterface {
                    name: "default".to_string(),
                    ip,
                    broadcast: Some(Ipv4Addr::new(octets[0], octets[1], octets[2], 255)),
                });
            }
        }
    }

    list.sort_by_key(interface_rank);
    let mut seen = HashSet::new();
    list.retain(|iface| seen.insert(iface.ip));
    list
}

/// Advertise only addresses served by this listener. Wildcard IPv4 listeners
/// track interface changes, while a specific bind has at most one candidate.
pub fn bound_lan_ws_urls(addr: SocketAddr, path: &str) -> Vec<String> {
    if addr.port() == 0 || addr.ip().to_canonical().is_loopback() {
        return Vec::new();
    }
    if addr.ip().is_unspecified() {
        return if addr.is_ipv4() {
            local_lan_ws_urls(addr.port(), path)
        } else {
            Vec::new()
        };
    }
    let slash = if path.starts_with('/') { "" } else { "/" };
    vec![format!("ws://{addr}{slash}{path}")]
}

/// Returns ordered candidate `ws://<ip>:<port><path>` URLs for this PC on the local network.
pub fn local_lan_ws_urls(ws_port: u16, ws_path: &str) -> Vec<String> {
    if ws_port == 0 {
        return Vec::new();
    }
    let normalized_path = if ws_path.starts_with('/') {
        ws_path.to_string()
    } else {
        format!("/{ws_path}")
    };
    discover_lan_interfaces()
        .into_iter()
        .filter(|iface| !is_virtual_interface_name(&iface.name))
        .map(|iface| format!("ws://{}:{ws_port}{normalized_path}", iface.ip))
        .collect()
}

/// Returns directed subnet broadcast addresses (e.g. `192.168.1.255`) for all real LAN interfaces.
pub fn local_lan_broadcast_addrs() -> Vec<Ipv4Addr> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for iface in discover_lan_interfaces() {
        if is_virtual_interface_name(&iface.name) {
            continue;
        }
        if let Some(brd) = iface.broadcast {
            if !brd.is_unspecified() && !brd.is_loopback() && seen.insert(brd) {
                out.push(brd);
            }
        }
    }
    out
}

fn probe_default_route_ipv4() -> Option<Ipv4Addr> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("8.8.8.8:80").ok()?;
    match socket.local_addr().ok()? {
        SocketAddr::V4(v4) => Some(*v4.ip()),
        SocketAddr::V6(_) => None,
    }
}

#[cfg(unix)]
fn discover_platform_interfaces() -> Vec<LanInterface> {
    use std::ffi::CStr;

    let mut result = Vec::new();
    let mut ifap: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: POSIX getifaddrs allocates a linked list freed below via freeifaddrs.
    if unsafe { libc::getifaddrs(&mut ifap) } != 0 || ifap.is_null() {
        return result;
    }

    let mut cursor = ifap;
    while !cursor.is_null() {
        // SAFETY: cursor is a valid node in the list returned by getifaddrs.
        let ifa = unsafe { &*cursor };
        cursor = ifa.ifa_next;

        let flags = ifa.ifa_flags as i32;
        let is_up = (flags & libc::IFF_UP) != 0;
        let is_running = (flags & libc::IFF_RUNNING) != 0;
        let is_loopback = (flags & libc::IFF_LOOPBACK) != 0;
        let is_p2p = (flags & libc::IFF_POINTOPOINT) != 0;
        if !is_up || !is_running || is_loopback || is_p2p {
            continue;
        }
        if ifa.ifa_addr.is_null() || ifa.ifa_name.is_null() {
            continue;
        }

        // SAFETY: ifa_addr is non-null and starts with sa_family.
        let family = unsafe { (*ifa.ifa_addr).sa_family as i32 };
        if family != libc::AF_INET {
            continue;
        }

        // SAFETY: family == AF_INET guarantees sockaddr_in layout.
        let addr_in = unsafe { &*(ifa.ifa_addr as *const libc::sockaddr_in) };
        let ip = Ipv4Addr::from(u32::from_be(addr_in.sin_addr.s_addr));
        if !is_routable_lan_ipv4(ip) {
            continue;
        }

        // SAFETY: ifa_name is a NUL-terminated C string from getifaddrs.
        let name = unsafe { CStr::from_ptr(ifa.ifa_name) }
            .to_string_lossy()
            .into_owned();

        let broadcast = extract_broadcast(ifa, ip);
        result.push(LanInterface {
            name,
            ip,
            broadcast,
        });
    }

    // SAFETY: frees the list allocated by getifaddrs above.
    unsafe { libc::freeifaddrs(ifap) };
    result
}

#[cfg(unix)]
fn extract_broadcast(ifa: &libc::ifaddrs, ip: Ipv4Addr) -> Option<Ipv4Addr> {
    let flags = ifa.ifa_flags as i32;
    if (flags & libc::IFF_BROADCAST) != 0 {
        #[cfg(any(
            target_os = "macos",
            target_os = "ios",
            target_os = "freebsd",
            target_os = "netbsd",
            target_os = "openbsd"
        ))]
        let brd_ptr = ifa.ifa_dstaddr;
        #[cfg(not(any(
            target_os = "macos",
            target_os = "ios",
            target_os = "freebsd",
            target_os = "netbsd",
            target_os = "openbsd"
        )))]
        let brd_ptr = ifa.ifa_ifu;

        if !brd_ptr.is_null() {
            // SAFETY: pointer is non-null from getifaddrs.
            let fam = unsafe { (*brd_ptr).sa_family as i32 };
            if fam == libc::AF_INET {
                // SAFETY: AF_INET guarantees sockaddr_in layout.
                let b_in = unsafe { &*(brd_ptr as *const libc::sockaddr_in) };
                let brd = Ipv4Addr::from(u32::from_be(b_in.sin_addr.s_addr));
                if !brd.is_unspecified() && !brd.is_loopback() {
                    return Some(brd);
                }
            }
        }
    }

    // Fallback: compute broadcast from IP + netmask.
    if !ifa.ifa_netmask.is_null() {
        // SAFETY: netmask is non-null from getifaddrs.
        let fam = unsafe { (*ifa.ifa_netmask).sa_family as i32 };
        if fam == libc::AF_INET {
            // SAFETY: AF_INET guarantees sockaddr_in layout.
            let m_in = unsafe { &*(ifa.ifa_netmask as *const libc::sockaddr_in) };
            let mask = u32::from_be(m_in.sin_addr.s_addr);
            if mask != 0 && mask != u32::MAX {
                let brd = Ipv4Addr::from(u32::from(ip) | !mask);
                return Some(brd);
            }
        }
    }
    None
}

#[cfg(not(unix))]
fn discover_platform_interfaces() -> Vec<LanInterface> {
    let mut out = Vec::new();
    if let Some(ip) = probe_default_route_ipv4() {
        if is_routable_lan_ipv4(ip) {
            let o = ip.octets();
            out.push(LanInterface {
                name: "default".to_string(),
                ip,
                broadcast: Some(Ipv4Addr::new(o[0], o[1], o[2], 255)),
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_loopback_link_local_and_tun_benchmark_ips() {
        assert!(!is_routable_lan_ipv4(Ipv4Addr::new(127, 0, 0, 1)));
        assert!(!is_routable_lan_ipv4(Ipv4Addr::new(169, 254, 10, 5)));
        assert!(!is_routable_lan_ipv4(Ipv4Addr::new(198, 18, 0, 1)));
        assert!(!is_routable_lan_ipv4(Ipv4Addr::new(198, 19, 255, 2)));
        assert!(!is_routable_lan_ipv4(Ipv4Addr::UNSPECIFIED));
        assert!(is_routable_lan_ipv4(Ipv4Addr::new(192, 168, 50, 187)));
        assert!(is_routable_lan_ipv4(Ipv4Addr::new(10, 0, 1, 22)));
        assert!(is_routable_lan_ipv4(Ipv4Addr::new(172, 16, 4, 8)));
    }

    #[test]
    fn ranks_private_physical_interfaces_ahead_of_virtual_ones() {
        let mut list = vec![
            LanInterface {
                name: "utun6".into(),
                ip: Ipv4Addr::new(10, 1, 0, 1),
                broadcast: None,
            },
            LanInterface {
                name: "en0".into(),
                ip: Ipv4Addr::new(192, 168, 50, 187),
                broadcast: Some(Ipv4Addr::new(192, 168, 50, 255)),
            },
            LanInterface {
                name: "en1".into(),
                ip: Ipv4Addr::new(10, 20, 30, 40),
                broadcast: Some(Ipv4Addr::new(10, 20, 30, 255)),
            },
        ];
        list.sort_by_key(interface_rank);
        assert_eq!(list[0].name, "en0");
        assert_eq!(list[1].name, "en1");
        assert_eq!(list[2].name, "utun6");
    }

    #[test]
    fn candidates_follow_the_bound_address() {
        for addr in ["127.0.0.1:9527", "[::1]:9527", "[::ffff:127.0.0.1]:9527"] {
            assert!(bound_lan_ws_urls(addr.parse().unwrap(), "/ws").is_empty());
        }
        for addr in ["192.168.1.4:52", "[fd00::4]:52"] {
            assert_eq!(
                bound_lan_ws_urls(addr.parse().unwrap(), "ws"),
                [format!("ws://{addr}/ws")]
            );
        }
    }

    #[test]
    fn formats_ws_urls_cleanly() {
        assert!(local_lan_ws_urls(0, "/ws").is_empty());
        let urls = local_lan_ws_urls(9527, "ws");
        for u in urls {
            assert!(u.starts_with("ws://"));
            assert!(u.ends_with(":9527/ws"));
        }
    }
}
