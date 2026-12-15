//! Wake-on-LAN: turning an offline PC on with a "magic packet" sent on the LAN.

use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};

/// The magic packet: 6 × 0xFF, then the MAC address 16 times.
pub fn magic_packet(mac: [u8; 6]) -> [u8; 102] {
    let mut p = [0xFFu8; 102];
    for i in 0..16 {
        p[6 + i * 6..12 + i * 6].copy_from_slice(&mac);
    }
    p
}

/// "AA:BB:CC:DD:EE:FF", "aa-bb-cc-dd-ee-ff" or "aabbccddeeff".
pub fn parse_mac(s: &str) -> Option<[u8; 6]> {
    if s.chars().any(|c| !(c.is_ascii_hexdigit() || matches!(c, ':' | '-' | '.'))) {
        return None;
    }
    let hex: Vec<u8> = s.chars().filter_map(|c| c.to_digit(16)).map(|d| d as u8).collect();
    if hex.len() != 12 || hex.iter().all(|b| *b == 0) {
        return None;
    }
    let mut mac = [0u8; 6];
    for (i, b) in mac.iter_mut().enumerate() {
        *b = hex[i * 2] << 4 | hex[i * 2 + 1];
    }
    Some(mac)
}

/// "AA:BB:CC:DD:EE:FF".
pub fn mac_string(mac: [u8; 6]) -> String {
    mac.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(":")
}

/// Broadcast the magic packet to the last known IPv4 address's subnet (assumed /24) and to
/// 255.255.255.255, on ports 9 and 7. Returns how many datagrams went out (0 = failed).
pub fn wake(mac: [u8; 6], last_ip: Option<Ipv4Addr>) -> usize {
    let packet = magic_packet(mac);
    let mut targets = vec![Ipv4Addr::BROADCAST];
    if let Some(ip) = last_ip {
        let b = crate::discovery::directed_broadcast(ip, Ipv4Addr::new(255, 255, 255, 0));
        if !targets.contains(&b) {
            targets.push(b);
        }
    }
    let Ok(socket) = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)) else { return 0 };
    if socket.set_broadcast(true).is_err() {
        return 0;
    }
    let mut sent = 0;
    for ip in targets {
        for port in [9u16, 7] {
            if socket.send_to(&packet, SocketAddr::new(IpAddr::V4(ip), port)).is_ok() {
                sent += 1;
            }
        }
    }
    sent
}

/// The MAC address of the adapter that carries this PC's LAN address (Windows only;
/// phones and other systems send none).
#[cfg(windows)]
pub fn own_mac() -> Option<String> {
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GAA_FLAG_INCLUDE_PREFIX, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST,
        GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH,
    };
    use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_UNSPEC, SOCKADDR_IN};

    // `primary_ipv4` is the address we announce first; fall back to the first LAN adapter.
    let want = crate::discovery::primary_ipv4();
    let mut size = 16 * 1024u32;
    let mut buf: Vec<u8> = Vec::new();
    let first = unsafe {
        GetAdaptersAddresses(
            AF_UNSPEC as u32,
            GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER | GAA_FLAG_INCLUDE_PREFIX,
            std::ptr::null(),
            std::ptr::null_mut(),
            &mut size,
        )
    };
    if first != 0 && size == 0 {
        return None;
    }
    buf.resize(size as usize, 0);
    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER | GAA_FLAG_INCLUDE_PREFIX;
    let rc = unsafe {
        GetAdaptersAddresses(
            AF_UNSPEC as u32,
            flags,
            std::ptr::null(),
            buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH,
            &mut size,
        )
    };
    if rc != 0 {
        return None;
    }
    let mut fallback: Option<String> = None;
    let mut a = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
    while !a.is_null() {
        let ad = unsafe { &*a };
        let mac = ad.PhysicalAddress;
        let ok_len = ad.PhysicalAddressLength == 6;
        // Skip loopback, tunnels and adapters that aren't up.
        let up = ad.OperStatus == windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;
        if ok_len && up && ad.IfType != windows_sys::Win32::NetworkManagement::IpHelper::IF_TYPE_SOFTWARE_LOOPBACK {
            let mut u = ad.FirstUnicastAddress;
            while !u.is_null() {
                let addr = unsafe { &(*u).Address };
                if addr.lpSockaddr.is_null() {
                    break;
                }
                let sa = unsafe { &*(addr.lpSockaddr as *const SOCKADDR_IN) };
                if unsafe { (*addr.lpSockaddr).sa_family } == AF_INET {
                    let o = unsafe { sa.sin_addr.S_un.S_un_b };
                    let ip = Ipv4Addr::new(o.s_b1, o.s_b2, o.s_b3, o.s_b4);
                    if !ip.is_loopback() && !ip.is_link_local() {
                        let s = mac_string([mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]]);
                        if Some(ip) == want {
                            return Some(s);
                        }
                        if fallback.is_none() {
                            fallback = Some(s);
                        }
                        break;
                    }
                }
                u = unsafe { (*u).Next };
            }
        }
        a = ad.Next;
    }
    fallback
}

/// No MAC announced on phones and other systems.
#[cfg(not(windows))]
pub fn own_mac() -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn magic_packet_has_the_mac_sixteen_times() {
        let mac = [0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF];
        let p = magic_packet(mac);
        assert_eq!(p.len(), 102);
        assert!(p[..6].iter().all(|b| *b == 0xFF));
        for i in 0..16 {
            assert_eq!(&p[6 + i * 6..12 + i * 6], &mac);
        }
    }

    #[test]
    fn macs_are_read_from_strings() {
        let mac = [0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF];
        assert_eq!(parse_mac("AA:BB:CC:DD:EE:FF"), Some(mac));
        assert_eq!(parse_mac("aa-bb-cc-dd-ee-ff"), Some(mac));
        assert_eq!(parse_mac("aabbccddeeff"), Some(mac));
        assert_eq!(mac_string(mac), "AA:BB:CC:DD:EE:FF");
        assert_eq!(parse_mac(""), None);
        assert_eq!(parse_mac("zz:bb:cc:dd:ee:ff"), None);
        assert_eq!(parse_mac("00:00:00:00:00:00"), None);
    }
}
