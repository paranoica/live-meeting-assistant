use std::net::Ipv4Addr;

#[cfg(unix)]
pub fn ipv4_interfaces() -> Vec<(String, Ipv4Addr)> {
    let mut out = Vec::new();
    let mut head: *mut libc::ifaddrs = std::ptr::null_mut();

    unsafe {
        if libc::getifaddrs(&mut head) != 0 {
            return out;
        }
        let mut cur = head;
        while !cur.is_null() {
            let ifa = &*cur;
            let up = ifa.ifa_flags & (libc::IFF_UP as u32) != 0;
            let tunnel = ifa.ifa_flags & (libc::IFF_POINTOPOINT as u32) != 0;
            if up
                && !tunnel
                && !ifa.ifa_addr.is_null()
                && i32::from((*ifa.ifa_addr).sa_family) == libc::AF_INET
            {
                let sin = &*(ifa.ifa_addr as *const libc::sockaddr_in);
                let ip = Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr));
                let name = std::ffi::CStr::from_ptr(ifa.ifa_name).to_string_lossy().into_owned();
                out.push((name, ip));
            }
            cur = ifa.ifa_next;
        }
        libc::freeifaddrs(head);
    }
    out
}

#[cfg(windows)]
pub fn ipv4_interfaces() -> Vec<(String, Ipv4Addr)> {
    use windows::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, NO_ERROR};
    use windows::Win32::NetworkManagement::IpHelper::{
        GAA_FLAG_INCLUDE_GATEWAYS, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER,
        GAA_FLAG_SKIP_MULTICAST, GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH,
    };
    use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
    use windows::Win32::Networking::WinSock::{AF_INET, SOCKADDR_IN};

    let flags = GAA_FLAG_SKIP_ANYCAST
        | GAA_FLAG_SKIP_MULTICAST
        | GAA_FLAG_SKIP_DNS_SERVER
        | GAA_FLAG_INCLUDE_GATEWAYS;
    let mut size: u32 = 16 * 1024;
    for _ in 0..4 {
        let mut buf = vec![0u64; (size as usize).div_ceil(8)];
        let head = buf.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        let rc = unsafe {
            GetAdaptersAddresses(u32::from(AF_INET.0), flags, None, Some(head), &mut size)
        };
        if rc == ERROR_BUFFER_OVERFLOW.0 {
            continue;
        }
        if rc != NO_ERROR.0 {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut cur = head;
        while !cur.is_null() {
            let a = unsafe { &*cur };
            if a.OperStatus == IfOperStatusUp {
                let name = unsafe { a.FriendlyName.to_string() }.unwrap_or_default();
                let routed = !a.FirstGatewayAddress.is_null();
                let mut u = a.FirstUnicastAddress;
                while !u.is_null() {
                    let ua = unsafe { &*u };
                    let sa = ua.Address.lpSockaddr;
                    if !sa.is_null() && unsafe { (*sa).sa_family } == AF_INET {
                        let sin = unsafe { &*sa.cast::<SOCKADDR_IN>() };
                        let raw = unsafe { sin.sin_addr.S_un.S_addr };
                        let ip = Ipv4Addr::from(u32::from_be(raw));
                        out.push(Adapter { name: name.clone(), ip, kind: a.IfType, routed });
                    }
                    u = ua.Next;
                }
            }
            cur = a.Next;
        }
        return lan_view(out);
    }
    Vec::new()
}

#[cfg(any(windows, test))]
struct Adapter {
    name: String,
    ip: Ipv4Addr,
    kind: u32,
    routed: bool,
}

#[cfg(any(windows, test))]
fn lan_view(all: Vec<Adapter>) -> Vec<(String, Ipv4Addr)> {
    const PPP: u32 = 23;
    const LOOPBACK: u32 = 24;
    const PROP_VIRTUAL: u32 = 53;
    const TUNNEL: u32 = 131;
    let real: Vec<Adapter> =
        all.into_iter().filter(|a| ![PPP, PROP_VIRTUAL, TUNNEL].contains(&a.kind)).collect();
    let any_routed = real.iter().any(|a| a.kind != LOOPBACK && a.routed);
    real.into_iter()
        .filter(|a| a.kind == LOOPBACK || a.routed || !any_routed)
        .map(|a| if a.kind == LOOPBACK { (String::from("lo"), a.ip) } else { (a.name, a.ip) })
        .collect()
}

#[cfg(not(any(unix, windows)))]
pub fn ipv4_interfaces() -> Vec<(String, Ipv4Addr)> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(name: &str, ip: [u8; 4], kind: u32, routed: bool) -> Adapter {
        Adapter { name: name.into(), ip: Ipv4Addr::from(ip), kind, routed }
    }

    fn names(v: &[(String, Ipv4Addr)]) -> Vec<&str> {
        v.iter().map(|(n, _)| n.as_str()).collect()
    }

    #[test]
    fn lan_view_keeps_routed_adapters_and_drops_virtual_ones() {
        let all = || {
            vec![
                a("Loopback Pseudo-Interface 1", [127, 0, 0, 1], 24, false),
                a("vEthernet (Default Switch)", [172, 25, 0, 1], 6, false),
                a("VirtualBox Host-Only Network", [192, 168, 56, 1], 6, false),
                a("ZeroTier One [8056c2e21c000001]", [192, 168, 191, 7], 6, false),
                a("WireGuard", [10, 8, 0, 2], 53, true),
                a("OpenVPN Wintun", [10, 9, 0, 2], 131, true),
                a("Office VPN", [10, 7, 0, 2], 23, true),
                a("vEthernet (External)", [192, 168, 1, 20], 6, true),
            ]
        };
        assert_eq!(names(&lan_view(all())), ["lo", "vEthernet (External)"]);
        let mut offline = all();
        offline.pop();
        assert_eq!(
            names(&lan_view(offline)),
            [
                "lo",
                "vEthernet (Default Switch)",
                "VirtualBox Host-Only Network",
                "ZeroTier One [8056c2e21c000001]"
            ]
        );
        assert_eq!(names(&lan_view(vec![a("Wi-Fi", [10, 0, 0, 5], 71, true)])), ["Wi-Fi"]);
        assert!(lan_view(Vec::new()).is_empty());
    }

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn ipv4_interfaces_include_loopback_and_are_up() {
        let all = ipv4_interfaces();
        assert!(all.iter().any(|(n, ip)| n == "lo" && *ip == Ipv4Addr::LOCALHOST), "{all:?}");
        assert!(all.iter().all(|(n, ip)| !n.is_empty() && !ip.is_unspecified()), "{all:?}");
    }
}
