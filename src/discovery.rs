//! Automatic discovery of other PCs running LAN Command Chat.
//!
//! Each PC broadcasts a small JSON "hello" over UDP every few seconds to the
//! limited broadcast address and to the directed broadcast address of every
//! network adapter. On start it also sends a "query" so others answer at once,
//! and on exit a "bye" so it's shown offline immediately. Nothing leaves the LAN:
//! broadcasts are not routed beyond the local network.

use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use crossbeam_channel::Sender;

use crate::protocol::{Announce, AnnounceKind};

/// Called after an event is queued so the UI can redraw.
pub type Waker = Arc<dyn Fn() + Send + Sync>;

/// Something the discovery service noticed.
#[derive(Debug, Clone)]
pub enum DiscoveryEvent {
    /// A PC announced itself (or answered our query).
    Seen { announce: Announce, ip: IpAddr },
    /// A PC said goodbye.
    Gone { device_id: String },
}

/// How discovery runs.
#[derive(Debug, Clone)]
pub struct DiscoveryConfig {
    /// Where to listen, normally `0.0.0.0:47820`.
    pub bind: SocketAddr,
    /// Broadcast to every adapter on the LAN.
    pub use_broadcast: bool,
    /// Extra addresses that always receive our announcements (tests, PCs added by address).
    pub targets: Vec<SocketAddr>,
    /// Time between announcements.
    pub interval: Duration,
}

impl DiscoveryConfig {
    pub fn lan(port: u16) -> Self {
        DiscoveryConfig {
            bind: SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), port),
            use_broadcast: true,
            targets: Vec::new(),
            interval: Duration::from_secs(3),
        }
    }
}

/// Running discovery service. Stops (and says goodbye) when [`Discovery::stop`] is called or it is dropped.
pub struct Discovery {
    socket: Arc<UdpSocket>,
    me: Arc<Mutex<Announce>>,
    extra: Arc<Mutex<Vec<SocketAddr>>>,
    stop: Arc<AtomicBool>,
    use_broadcast: bool,
    port: u16,
}

impl Discovery {
    /// Bind the UDP socket and start the listen and announce threads.
    pub fn start(cfg: DiscoveryConfig, me: Announce, tx: Sender<DiscoveryEvent>, waker: Waker) -> std::io::Result<Discovery> {
        let socket = UdpSocket::bind(cfg.bind)?;
        socket.set_broadcast(true)?;
        socket.set_read_timeout(Some(Duration::from_millis(400)))?;
        let socket = Arc::new(socket);
        let me = Arc::new(Mutex::new(me));
        let extra = Arc::new(Mutex::new(cfg.targets.clone()));
        let stop = Arc::new(AtomicBool::new(false));
        let port = cfg.bind.port();

        let d = Discovery {
            socket: socket.clone(),
            me: me.clone(),
            extra: extra.clone(),
            stop: stop.clone(),
            use_broadcast: cfg.use_broadcast,
            port,
        };

        // Listener.
        {
            let socket = socket.clone();
            let me = me.clone();
            let stop = stop.clone();
            thread::Builder::new()
                .name("discovery-rx".into())
                .spawn(move || {
                    let mut buf = [0u8; 2048];
                    while !stop.load(Ordering::Relaxed) {
                        let (n, from) = match socket.recv_from(&mut buf) {
                            Ok(v) => v,
                            Err(e) => {
                                if e.kind() != std::io::ErrorKind::WouldBlock && e.kind() != std::io::ErrorKind::TimedOut {
                                    thread::sleep(Duration::from_millis(250));
                                }
                                continue;
                            }
                        };
                        let Some(a) = Announce::decode(&buf[..n]) else { continue };
                        let mine = me.lock().unwrap().clone();
                        if a.device_id == mine.device_id {
                            continue;
                        }
                        match a.kind {
                            AnnounceKind::Bye => {
                                let _ = tx.send(DiscoveryEvent::Gone { device_id: a.device_id });
                            }
                            AnnounceKind::Query | AnnounceKind::Hello => {
                                if a.kind == AnnounceKind::Query {
                                    let mut reply = mine.clone();
                                    reply.kind = AnnounceKind::Hello;
                                    let _ = socket.send_to(&reply.encode(), from);
                                }
                                let _ = tx.send(DiscoveryEvent::Seen { announce: a, ip: from.ip() });
                            }
                        }
                        waker();
                    }
                })?;
        }

        // Announcer.
        {
            let d2 = Discovery {
                socket,
                me,
                extra,
                stop: stop.clone(),
                use_broadcast: cfg.use_broadcast,
                port,
            };
            let interval = cfg.interval;
            thread::Builder::new()
                .name("discovery-tx".into())
                .spawn(move || {
                    d2.send_all(AnnounceKind::Query);
                    let mut elapsed = Duration::ZERO;
                    let step = Duration::from_millis(100);
                    while !d2.stop.load(Ordering::Relaxed) {
                        if elapsed >= interval {
                            d2.send_all(AnnounceKind::Hello);
                            elapsed = Duration::ZERO;
                        }
                        thread::sleep(step);
                        elapsed += step;
                    }
                    // Don't let the drop of this clone send a second goodbye.
                    std::mem::forget(d2);
                })?;
        }
        Ok(d)
    }

    /// Change what we announce (name or port) and tell everyone right away.
    pub fn update(&self, f: impl FnOnce(&mut Announce)) {
        f(&mut self.me.lock().unwrap());
        self.send_all(AnnounceKind::Hello);
    }

    /// Ask a specific address (a PC added by IP) who it is, and keep announcing to it.
    pub fn probe(&self, ip: IpAddr) {
        let addr = SocketAddr::new(ip, self.port);
        {
            let mut extra = self.extra.lock().unwrap();
            if !extra.contains(&addr) {
                extra.push(addr);
            }
        }
        let mut q = self.me.lock().unwrap().clone();
        q.kind = AnnounceKind::Query;
        let _ = self.socket.send_to(&q.encode(), addr);
    }

    /// Announce now (e.g. after the network changed).
    pub fn announce_now(&self) {
        self.send_all(AnnounceKind::Query);
    }

    /// Say goodbye and stop the threads.
    pub fn stop(&self) {
        if !self.stop.swap(true, Ordering::Relaxed) {
            self.send_all(AnnounceKind::Bye);
        }
    }

    fn send_all(&self, kind: AnnounceKind) {
        // Our current addresses go along (they change when cables or Wi-Fi come and go).
        let addrs = own_addrs();
        let mut a = {
            let mut me = self.me.lock().unwrap();
            me.addrs = addrs;
            me.clone()
        };
        a.kind = kind;
        let bytes = a.encode();
        let mut targets: Vec<SocketAddr> = self.extra.lock().unwrap().clone();
        if self.use_broadcast {
            targets.extend(broadcast_targets(self.port));
        }
        for t in targets {
            let _ = self.socket.send_to(&bytes, t);
        }
    }
}

impl Drop for Discovery {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The limited broadcast address plus the directed broadcast of every IPv4 adapter.
pub fn broadcast_targets(port: u16) -> Vec<SocketAddr> {
    let mut out = vec![SocketAddr::new(IpAddr::V4(Ipv4Addr::BROADCAST), port)];
    for (_, ip, mask) in local_ipv4() {
        let b = directed_broadcast(ip, mask);
        let sa = SocketAddr::new(IpAddr::V4(b), port);
        if !out.contains(&sa) {
            out.push(sa);
        }
    }
    out
}

/// This PC's usable IPv4 addresses as text (at most 8), for announcements.
pub fn own_addrs() -> Vec<String> {
    local_ipv4().into_iter().take(8).map(|(_, ip, _)| ip.to_string()).collect()
}

/// `ip | !mask`
pub fn directed_broadcast(ip: Ipv4Addr, mask: Ipv4Addr) -> Ipv4Addr {
    Ipv4Addr::from(u32::from(ip) | !u32::from(mask))
}

/// Usable IPv4 addresses of this PC: (adapter name, address, netmask).
/// Loopback, link-local (169.254.x.x) and adapters that are down are skipped.
pub fn local_ipv4() -> Vec<(String, Ipv4Addr, Ipv4Addr)> {
    let Ok(ifs) = if_addrs::get_if_addrs() else { return Vec::new() };
    let mut out = Vec::new();
    for i in ifs {
        if i.is_loopback() || !i.is_oper_up() {
            continue;
        }
        if let if_addrs::IfAddr::V4(v4) = &i.addr {
            if v4.ip.is_link_local() {
                continue;
            }
            out.push((i.name.clone(), v4.ip, v4.netmask));
        }
    }
    // Prefer private LAN ranges first so the UI shows the most useful address.
    out.sort_by_key(|(_, ip, _)| if ip.is_private() { 0 } else { 1 });
    out
}

/// Is this adapter a Wi-Fi (or phone hotspot) interface? Used by the Android app,
/// which works only on local Wi-Fi and never over mobile data.
pub fn is_wifi_interface(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    ["wlan", "swlan", "ap", "softap", "wifi", "wl"].iter().any(|p| n.starts_with(p))
}

/// IPv4 addresses on Wi-Fi interfaces only.
pub fn wifi_ipv4() -> Vec<(String, Ipv4Addr, Ipv4Addr)> {
    local_ipv4().into_iter().filter(|(name, _, _)| is_wifi_interface(name)).collect()
}

/// Is `ip` inside the subnet `net`/`mask`?
pub fn in_subnet(ip: Ipv4Addr, net: Ipv4Addr, mask: Ipv4Addr) -> bool {
    u32::from(ip) & u32::from(mask) == u32::from(net) & u32::from(mask)
}

/// The best LAN address to show for this PC.
pub fn primary_ipv4() -> Option<Ipv4Addr> {
    local_ipv4().first().map(|(_, ip, _)| *ip)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wifi_interfaces_and_subnets() {
        assert!(is_wifi_interface("wlan0"));
        assert!(is_wifi_interface("swlan0"));
        assert!(!is_wifi_interface("rmnet_data0"));
        assert!(!is_wifi_interface("ccmni0"));
        let mask = Ipv4Addr::new(255, 255, 255, 0);
        assert!(in_subnet(Ipv4Addr::new(192, 168, 1, 40), Ipv4Addr::new(192, 168, 1, 20), mask));
        assert!(!in_subnet(Ipv4Addr::new(10, 0, 0, 5), Ipv4Addr::new(192, 168, 1, 20), mask));
    }

    #[test]
    fn directed_broadcast_math() {
        assert_eq!(
            directed_broadcast(Ipv4Addr::new(192, 168, 1, 42), Ipv4Addr::new(255, 255, 255, 0)),
            Ipv4Addr::new(192, 168, 1, 255)
        );
        assert_eq!(
            directed_broadcast(Ipv4Addr::new(10, 1, 2, 3), Ipv4Addr::new(255, 255, 0, 0)),
            Ipv4Addr::new(10, 1, 255, 255)
        );
    }
}
