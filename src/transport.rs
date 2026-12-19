//! Encrypted device-to-device messaging over TCP.
//!
//! One message = one short connection:
//! 1. Noise `XX` handshake (both sides prove their long-term key, each sends a
//!    [`HandshakeHello`] inside the encrypted handshake);
//! 2. the receiver answers with a gate (`ok` or why not, e.g. a changed key);
//! 3. the sender sends the [`WireMessage`] header and, for images, the body in
//!    encrypted chunks (progress is reported on both sides);
//! 4. the receiver answers with an [`Ack`] — that is "Delivered" in the UI.

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use crossbeam_channel::Sender;
use snow::{Builder, HandshakeState, TransportState};

use crate::crypto::{Identity, NOISE_PARAMS, PROLOGUE};
use crate::discovery::Waker;
use crate::protocol::{Ack, CHUNK, HandshakeHello, MAX_BODY, MAX_FILE, MsgKind, WireMessage};

/// device id -> pinned public key, shared by the network threads and the UI.
pub type TrustMap = Arc<Mutex<HashMap<String, Vec<u8>>>>;

/// Things that happened on the network.
#[derive(Debug, Clone)]
pub enum NodeEvent {
    Listening { port: u16 },
    ListenFailed { port: u16, error: String, in_use: bool },
    /// First contact with a device: its key has been pinned (not yet verified by the person).
    NewPeerPinned { hello: HandshakeHello, ip: IpAddr, key: Vec<u8> },
    /// A known device showed up with a different key; its messages are refused.
    KeyMismatch { hello: HandshakeHello, ip: IpAddr, key: Vec<u8> },
    /// Someone started sending us something (images report progress).
    IncomingStarted { msg_id: String, device_id: String, kind: MsgKind, total: u64 },
    IncomingProgress { msg_id: String, device_id: String, received: u64, total: u64 },
    IncomingFailed { msg_id: String, device_id: String, error: String },
    /// A complete message arrived.
    /// For files (`MsgKind::File`) `body` is empty and `file` is where it was saved.
    Incoming { from: HandshakeHello, ip: IpAddr, key: Vec<u8>, msg: WireMessage, body: Vec<u8>, file: Option<PathBuf> },
    SendProgress { msg_id: String, device_id: String, sent: u64, total: u64 },
    SendDone { msg_id: String, device_id: String, result: Result<(), SendFailure> },
    /// Someone asks to see (and control) this screen. `channel` stays open for the session.
    RemoteRequest { from: HandshakeHello, ip: IpAddr, key: Vec<u8>, request: String, channel: RemoteChannel },
}

/// Why a message could not be delivered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendFailure {
    /// The PC answered but nothing is listening (app closed, wrong port).
    Refused,
    /// No answer at all (offline, firewall, different network).
    Timeout,
    /// The device's security key differs from the one we trusted.
    KeyChanged,
    /// A different device answered at that address.
    WrongDevice,
    /// The receiver refused (with its reason).
    Rejected(String),
    Other(String),
}

impl SendFailure {
    /// Plain-language explanation for the person.
    pub fn friendly(&self, name: &str) -> String {
        match self {
            SendFailure::Refused => format!(
                "{name} isn't accepting messages right now. LAN Command Chat may be closed on that PC."
            ),
            SendFailure::Timeout => format!(
                "Couldn't reach {name}. It may be switched off, on another network, or its firewall may be blocking LAN Command Chat (open Network check on that PC)."
            ),
            SendFailure::KeyChanged => format!(
                "Not sent: {name}'s security key has changed. Open the conversation and confirm the new safety code before sending."
            ),
            SendFailure::WrongDevice => format!(
                "Not sent: a different computer now answers at {name}'s address. Wait a moment for the device list to refresh."
            ),
            SendFailure::Rejected(r) if r == "key_changed" => format!(
                "{name} refused the message because this PC's security key changed. Ask them to confirm your new safety code."
            ),
            SendFailure::Rejected(r) => format!("{name} refused the message: {r}"),
            SendFailure::Other(e) => format!("Sending to {name} failed: {e}"),
        }
    }

    /// Short label for the status line.
    pub fn short(&self) -> &'static str {
        match self {
            SendFailure::Refused => "App closed on that PC",
            SendFailure::Timeout => "PC not reachable",
            SendFailure::KeyChanged => "Security key changed",
            SendFailure::WrongDevice => "Different PC at that address",
            SendFailure::Rejected(_) => "Refused by receiver",
            SendFailure::Other(_) => "Failed",
        }
    }
}

/// Where to send a message.
#[derive(Debug, Clone)]
pub struct SendTarget {
    pub device_id: String,
    pub addr: SocketAddr,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Gate {
    ok: bool,
    #[serde(default)]
    reason: String,
}

/// The messaging service of this PC.
pub struct Node {
    identity: Arc<Identity>,
    hello: Arc<Mutex<HandshakeHello>>,
    trust: TrustMap,
    events: Sender<NodeEvent>,
    waker: Waker,
    stop: Arc<AtomicBool>,
    listening: Arc<AtomicBool>,
    /// Where incoming files are written while they arrive.
    incoming_dir: Arc<Mutex<PathBuf>>,
    /// Connect timeout for outgoing messages.
    pub connect_timeout: Duration,
}

/// What follows a message header: bytes in memory (images) or a file streamed from disk.
#[derive(Debug, Clone)]
pub enum Body {
    Bytes(Arc<Vec<u8>>),
    File(PathBuf),
}

impl Body {
    pub fn empty() -> Body {
        Body::Bytes(Arc::new(Vec::new()))
    }
    /// Size in bytes (0 if a file can't be read).
    pub fn len(&self) -> u64 {
        match self {
            Body::Bytes(b) => b.len() as u64,
            Body::File(p) => std::fs::metadata(p).map(|m| m.len()).unwrap_or(0),
        }
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Default folder for files that are still arriving.
pub fn default_incoming_dir() -> PathBuf {
    std::env::temp_dir().join("lan-command-chat-incoming")
}

impl Node {
    /// Start listening on `bind`. If the port can't be opened a `ListenFailed`
    /// event is sent, but sending still works.
    pub fn start(
        bind: SocketAddr,
        identity: Identity,
        hello: Arc<Mutex<HandshakeHello>>,
        trust: TrustMap,
        events: Sender<NodeEvent>,
        waker: Waker,
    ) -> Node {
        let node = Node {
            identity: Arc::new(identity),
            hello,
            trust,
            events,
            waker,
            stop: Arc::new(AtomicBool::new(false)),
            listening: Arc::new(AtomicBool::new(false)),
            incoming_dir: Arc::new(Mutex::new(default_incoming_dir())),
            connect_timeout: Duration::from_secs(4),
        };
        match TcpListener::bind(bind).and_then(|l| l.set_nonblocking(true).map(|_| l)) {
            Ok(listener) => {
                let port = listener.local_addr().map(|a| a.port()).unwrap_or(bind.port());
                node.listening.store(true, Ordering::Relaxed);
                node.emit(NodeEvent::Listening { port });
                let ctx = node.ctx();
                let stop = node.stop.clone();
                let listening = node.listening.clone();
                let _ = thread::Builder::new().name("node-accept".into()).spawn(move || {
                    while !stop.load(Ordering::Relaxed) {
                        match listener.accept() {
                            Ok((stream, peer)) => {
                                let ctx = ctx.clone();
                                let _ = thread::Builder::new().name("node-in".into()).spawn(move || {
                                    ctx.handle_incoming(stream, peer.ip());
                                });
                            }
                            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                                thread::sleep(Duration::from_millis(40));
                            }
                            Err(_) => thread::sleep(Duration::from_millis(200)),
                        }
                    }
                    listening.store(false, Ordering::Relaxed);
                });
            }
            Err(e) => {
                node.emit(NodeEvent::ListenFailed {
                    port: bind.port(),
                    in_use: e.kind() == io::ErrorKind::AddrInUse,
                    error: e.to_string(),
                });
            }
        }
        node
    }

    /// Default bind address for a port: all adapters.
    pub fn lan_bind(port: u16) -> SocketAddr {
        SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), port)
    }

    pub fn is_listening(&self) -> bool {
        self.listening.load(Ordering::Relaxed)
    }

    /// Where files being received are written (then handed over in the `Incoming` event).
    pub fn set_incoming_dir(&self, dir: PathBuf) {
        *self.incoming_dir.lock().unwrap() = dir;
    }

    /// Send a message in the background. Progress and the result arrive as events.
    pub fn send(&self, target: SendTarget, msg: WireMessage, body: Arc<Vec<u8>>) {
        self.send_body(target, msg, Body::Bytes(body));
    }

    /// Send a file, streamed from disk (kind `File`).
    pub fn send_file(&self, target: SendTarget, msg: WireMessage, path: PathBuf) {
        self.send_body(target, msg, Body::File(path));
    }

    /// Open a remote screen-sharing session with a device (blocking: call it from a
    /// worker thread). The other side answers on the returned channel.
    pub fn open_remote(&self, target: &SendTarget, request: &str) -> Result<RemoteChannel, SendFailure> {
        self.ctx().open_remote(target, request, self.connect_timeout)
    }

    /// Like [`Node::open_remote`], in a background thread; `done` gets the result there.
    pub fn open_remote_with(
        &self,
        target: SendTarget,
        request: String,
        done: impl FnOnce(Result<RemoteChannel, SendFailure>) + Send + 'static,
    ) {
        let ctx = self.ctx();
        let timeout = self.connect_timeout;
        let _ = thread::Builder::new().name("remote-open".into()).spawn(move || {
            done(ctx.open_remote(&target, &request, timeout));
        });
    }

    /// Send a message with any kind of body.
    pub fn send_body(&self, target: SendTarget, msg: WireMessage, body: Body) {
        let ctx = self.ctx();
        let timeout = self.connect_timeout;
        let _ = thread::Builder::new().name("node-out".into()).spawn(move || {
            let result = ctx.send_blocking(&target, &msg, &body, timeout);
            ctx.emit(NodeEvent::SendDone {
                msg_id: msg.msg_id.clone(),
                device_id: target.device_id.clone(),
                result,
            });
        });
    }

    /// Stop accepting connections (in-flight transfers finish on their own).
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    fn emit(&self, ev: NodeEvent) {
        let _ = self.events.send(ev);
        (self.waker)();
    }

    fn ctx(&self) -> Ctx {
        Ctx {
            identity: self.identity.clone(),
            hello: self.hello.clone(),
            trust: self.trust.clone(),
            events: self.events.clone(),
            waker: self.waker.clone(),
            incoming_dir: self.incoming_dir.clone(),
        }
    }
}

impl Drop for Node {
    fn drop(&mut self) {
        self.stop();
    }
}

/// What a network thread needs.
#[derive(Clone)]
struct Ctx {
    identity: Arc<Identity>,
    hello: Arc<Mutex<HandshakeHello>>,
    trust: TrustMap,
    events: Sender<NodeEvent>,
    waker: Waker,
    incoming_dir: Arc<Mutex<PathBuf>>,
}

enum TrustResult {
    Known,
    New,
    Mismatch,
}

impl Ctx {
    fn emit(&self, ev: NodeEvent) {
        let _ = self.events.send(ev);
        (self.waker)();
    }

    /// Pin on first use, accept a matching key, refuse a changed one.
    fn check_trust(&self, device_id: &str, key: &[u8]) -> TrustResult {
        let mut t = self.trust.lock().unwrap();
        match t.get(device_id) {
            Some(k) if k.as_slice() == key => TrustResult::Known,
            Some(_) => TrustResult::Mismatch,
            None => {
                t.insert(device_id.to_string(), key.to_vec());
                TrustResult::New
            }
        }
    }

    fn builder(&self) -> Result<Builder<'_>, snow::Error> {
        let params = NOISE_PARAMS.parse().expect("valid noise params");
        Builder::new(params)
            .local_private_key(&self.identity.private)?
            .prologue(PROLOGUE)
    }

    fn send_blocking(
        &self,
        target: &SendTarget,
        msg: &WireMessage,
        body: &Body,
        timeout: Duration,
    ) -> Result<(), SendFailure> {
        if let Body::File(p) = body
            && !p.is_file()
        {
            return Err(SendFailure::Other("the file is no longer there".into()));
        }
        if msg.kind == MsgKind::File && body.len() > MAX_FILE {
            return Err(SendFailure::Other("the file is larger than 4 GB".into()));
        }
        let io_err = |e: io::Error| match e.kind() {
            io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => SendFailure::Timeout,
            _ => SendFailure::Other(e.to_string()),
        };
        let mut sec = self.connect_secure(target, timeout)?;
        self.send_over(&mut sec, target, msg, body, io_err)
    }

    /// Connect, run the encrypted handshake, check the device's key and pass the gate.
    fn open_remote(&self, target: &SendTarget, request: &str, timeout: Duration) -> Result<RemoteChannel, SendFailure> {
        let mut sec = self.connect_secure(target, timeout)?;
        let mut header = WireMessage::delete_notice("");
        header.kind = MsgKind::Remote;
        header.text = request.to_string();
        header.edit_of = None;
        sec.send(&serde_json::to_vec(&header).unwrap()).map_err(|e| SendFailure::Other(e.to_string()))?;
        RemoteChannel::from_secure(sec).map_err(|e| SendFailure::Other(e.to_string()))
    }

    fn connect_secure(&self, target: &SendTarget, timeout: Duration) -> Result<Secure, SendFailure> {
        let stream = TcpStream::connect_timeout(&target.addr, timeout).map_err(|e| match e.kind() {
            io::ErrorKind::ConnectionRefused => SendFailure::Refused,
            io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => SendFailure::Timeout,
            io::ErrorKind::HostUnreachable | io::ErrorKind::NetworkUnreachable => SendFailure::Timeout,
            _ => SendFailure::Other(e.to_string()),
        })?;
        let io_err = |e: io::Error| match e.kind() {
            io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => SendFailure::Timeout,
            _ => SendFailure::Other(e.to_string()),
        };
        let noise_err = |e: snow::Error| SendFailure::Other(format!("encryption error: {e}"));
        stream.set_nodelay(true).ok();
        stream.set_read_timeout(Some(Duration::from_secs(20))).map_err(io_err)?;
        stream.set_write_timeout(Some(Duration::from_secs(20))).map_err(io_err)?;
        let mut stream = stream;

        // Handshake: -> e ; <- e, ee, s, es ; -> s, se
        let mut hs: HandshakeState = self.builder().and_then(|b| b.build_initiator()).map_err(noise_err)?;
        let mut buf = vec![0u8; 65535];
        let mut payload = vec![0u8; 65535];
        let n = hs.write_message(&[], &mut buf).map_err(noise_err)?;
        write_frame(&mut stream, &buf[..n]).map_err(io_err)?;
        let frame = read_frame(&mut stream).map_err(io_err)?;
        let n = hs.read_message(&frame, &mut payload).map_err(noise_err)?;
        let their: HandshakeHello = serde_json::from_slice(&payload[..n])
            .map_err(|_| SendFailure::Other("unexpected handshake".into()))?;
        let key = hs.get_remote_static().map(|k| k.to_vec()).unwrap_or_default();
        if their.device_id != target.device_id {
            return Err(SendFailure::WrongDevice);
        }
        let peer_ip = target.addr.ip();
        match self.check_trust(&their.device_id, &key) {
            TrustResult::Known => {}
            TrustResult::New => self.emit(NodeEvent::NewPeerPinned { hello: their.clone(), ip: peer_ip, key: key.clone() }),
            TrustResult::Mismatch => {
                self.emit(NodeEvent::KeyMismatch { hello: their.clone(), ip: peer_ip, key: key.clone() });
                return Err(SendFailure::KeyChanged);
            }
        }
        let mine = serde_json::to_vec(&*self.hello.lock().unwrap()).unwrap();
        let n = hs.write_message(&mine, &mut buf).map_err(noise_err)?;
        write_frame(&mut stream, &buf[..n]).map_err(io_err)?;
        let ts = hs.into_transport_mode().map_err(noise_err)?;
        let mut sec = Secure { stream, ts, buf };

        // Gate.
        let gate: Gate = serde_json::from_slice(&sec.recv().map_err(io_err)?)
            .map_err(|_| SendFailure::Other("unexpected reply".into()))?;
        if !gate.ok {
            return Err(SendFailure::Rejected(gate.reason));
        }
        Ok(sec)
    }

    /// Send one message (header, body, then wait for the delivery receipt).
    fn send_over(
        &self,
        sec: &mut Secure,
        target: &SendTarget,
        msg: &WireMessage,
        body: &Body,
        io_err: impl Fn(io::Error) -> SendFailure + Copy,
    ) -> Result<(), SendFailure> {
        // Header + body.
        let total = body.len();
        let mut header = msg.clone();
        header.body_len = total;
        sec.send(&serde_json::to_vec(&header).unwrap()).map_err(io_err)?;
        let mut sent = 0u64;
        let mut last_report = std::time::Instant::now();
        let mut report = |ctx: &Ctx, sent: u64| {
            // At most ~10 progress updates a second (and always the last one).
            if sent == total || last_report.elapsed() >= Duration::from_millis(100) {
                last_report = std::time::Instant::now();
                ctx.emit(NodeEvent::SendProgress {
                    msg_id: msg.msg_id.clone(),
                    device_id: target.device_id.clone(),
                    sent,
                    total,
                });
            }
        };
        match body {
            Body::Bytes(bytes) => {
                for chunk in bytes.chunks(CHUNK) {
                    sec.send(chunk).map_err(io_err)?;
                    sent += chunk.len() as u64;
                    report(self, sent);
                }
            }
            Body::File(path) => {
                let mut file = std::fs::File::open(path)
                    .map_err(|e| SendFailure::Other(format!("can't read the file: {e}")))?;
                let mut chunk = vec![0u8; CHUNK];
                while sent < total {
                    let want = CHUNK.min((total - sent) as usize);
                    file.read_exact(&mut chunk[..want])
                        .map_err(|e| SendFailure::Other(format!("can't read the file: {e}")))?;
                    sec.send(&chunk[..want]).map_err(io_err)?;
                    sent += want as u64;
                    report(self, sent);
                }
            }
        }

        // Delivery receipt.
        let ack: Ack = serde_json::from_slice(&sec.recv().map_err(io_err)?)
            .map_err(|_| SendFailure::Other("unexpected receipt".into()))?;
        if ack.ok && ack.msg_id == msg.msg_id {
            Ok(())
        } else {
            Err(SendFailure::Rejected(ack.reason))
        }
    }

    fn handle_incoming(&self, stream: TcpStream, ip: IpAddr) {
        let _ = self.handle_incoming_inner(stream, ip);
    }

    fn handle_incoming_inner(&self, stream: TcpStream, ip: IpAddr) -> Result<(), String> {
        let mut stream = stream;
        stream.set_nonblocking(false).map_err(|e| e.to_string())?;
        stream.set_nodelay(true).ok();
        stream.set_read_timeout(Some(Duration::from_secs(5))).map_err(|e| e.to_string())?;
        stream.set_write_timeout(Some(Duration::from_secs(20))).map_err(|e| e.to_string())?;
        if crate::apkshare::looks_like_http(&stream) {
            let _ = crate::apkshare::serve(&mut stream);
            (self.waker)();
            return Ok(());
        }
        stream.set_read_timeout(Some(Duration::from_secs(20))).map_err(|e| e.to_string())?;
        let mut hs = self
            .builder()
            .and_then(|b| b.build_responder())
            .map_err(|e| e.to_string())?;
        let mut buf = vec![0u8; 65535];
        let mut payload = vec![0u8; 65535];

        let frame = read_frame(&mut stream).map_err(|e| e.to_string())?;
        hs.read_message(&frame, &mut payload).map_err(|e| e.to_string())?;
        let mine = serde_json::to_vec(&*self.hello.lock().unwrap()).unwrap();
        let n = hs.write_message(&mine, &mut buf).map_err(|e| e.to_string())?;
        write_frame(&mut stream, &buf[..n]).map_err(|e| e.to_string())?;
        let frame = read_frame(&mut stream).map_err(|e| e.to_string())?;
        let n = hs.read_message(&frame, &mut payload).map_err(|e| e.to_string())?;
        let their: HandshakeHello = serde_json::from_slice(&payload[..n]).map_err(|e| e.to_string())?;
        let key = hs.get_remote_static().map(|k| k.to_vec()).unwrap_or_default();
        let ts = hs.into_transport_mode().map_err(|e| e.to_string())?;
        let mut sec = Secure { stream, ts, buf };

        let trust = self.check_trust(&their.device_id, &key);
        match trust {
            TrustResult::Known => {}
            TrustResult::New => self.emit(NodeEvent::NewPeerPinned { hello: their.clone(), ip, key: key.clone() }),
            TrustResult::Mismatch => {
                self.emit(NodeEvent::KeyMismatch { hello: their.clone(), ip, key: key.clone() });
                let g = Gate { ok: false, reason: "key_changed".into() };
                let _ = sec.send(&serde_json::to_vec(&g).unwrap());
                return Ok(());
            }
        }
        sec.send(&serde_json::to_vec(&Gate { ok: true, reason: String::new() }).unwrap())
            .map_err(|e| e.to_string())?;

        let header = sec.recv().map_err(|e| e.to_string())?;
        let msg: WireMessage = serde_json::from_slice(&header).map_err(|e| e.to_string())?;
        if msg.kind == MsgKind::Remote {
            // A remote screen-sharing request: the connection stays open and is handed
            // to the app, which asks the person (or checks the master password).
            let channel = RemoteChannel::from_secure(sec).map_err(|e| e.to_string())?;
            self.emit(NodeEvent::RemoteRequest { from: their, ip, key, request: msg.text, channel });
            return Ok(());
        }
        let is_file = msg.kind == MsgKind::File;
        let limit = if is_file { MAX_FILE } else { MAX_BODY };
        if msg.body_len > limit {
            let reason = if is_file { "file too large" } else { "image too large" };
            let ack = Ack { msg_id: msg.msg_id.clone(), ok: false, reason: reason.into() };
            let _ = sec.send(&serde_json::to_vec(&ack).unwrap());
            return Ok(());
        }
        let total = msg.body_len;
        if total > 0 {
            self.emit(NodeEvent::IncomingStarted {
                msg_id: msg.msg_id.clone(),
                device_id: their.device_id.clone(),
                kind: msg.kind,
                total,
            });
        }
        // Files go straight to disk; images and text stay in memory.
        let mut file_out: Option<(PathBuf, std::fs::File)> = None;
        if is_file {
            let dir = self.incoming_dir.lock().unwrap().clone();
            let safe_id: String = msg.msg_id.chars().filter(|c| c.is_ascii_alphanumeric()).take(64).collect();
            let path = dir.join(format!("{safe_id}.part"));
            let f = std::fs::create_dir_all(&dir).and_then(|_| std::fs::File::create(&path));
            match f {
                Ok(f) => file_out = Some((path, f)),
                Err(e) => {
                    let ack = Ack { msg_id: msg.msg_id.clone(), ok: false, reason: format!("can't save the file: {e}") };
                    let _ = sec.send(&serde_json::to_vec(&ack).unwrap());
                    return Ok(());
                }
            }
        }
        let mut body = Vec::new();
        let mut received = 0u64;
        let mut last_report = std::time::Instant::now();
        while received < total {
            let chunk = match sec.recv() {
                Ok(c) if !c.is_empty() => c,
                Ok(_) => continue,
                Err(e) => {
                    if let Some((p, _)) = file_out.take() {
                        let _ = std::fs::remove_file(p);
                    }
                    self.emit(NodeEvent::IncomingFailed {
                        msg_id: msg.msg_id.clone(),
                        device_id: their.device_id.clone(),
                        error: e.to_string(),
                    });
                    return Err(e.to_string());
                }
            };
            received += chunk.len() as u64;
            match &mut file_out {
                Some((_, f)) => {
                    if let Err(e) = f.write_all(&chunk) {
                        if let Some((p, _)) = file_out.take() {
                            let _ = std::fs::remove_file(p);
                        }
                        let ack = Ack { msg_id: msg.msg_id.clone(), ok: false, reason: format!("can't save the file: {e}") };
                        let _ = sec.send(&serde_json::to_vec(&ack).unwrap());
                        return Err(e.to_string());
                    }
                }
                None => body.extend_from_slice(&chunk),
            }
            if received >= total || last_report.elapsed() >= Duration::from_millis(100) {
                last_report = std::time::Instant::now();
                self.emit(NodeEvent::IncomingProgress {
                    msg_id: msg.msg_id.clone(),
                    device_id: their.device_id.clone(),
                    received,
                    total,
                });
            }
        }
        if received != total {
            return Err("body length mismatch".into());
        }
        let file = match file_out {
            Some((p, f)) => {
                f.sync_all().ok();
                drop(f);
                Some(p)
            }
            None => None,
        };
        let ack = Ack { msg_id: msg.msg_id.clone(), ok: true, reason: String::new() };
        self.emit(NodeEvent::Incoming { from: their, ip, key, msg, body, file });
        let _ = sec.send(&serde_json::to_vec(&ack).unwrap());
        Ok(())
    }
}

/// Encrypted, length-prefixed frames over a TCP stream.
struct Secure {
    stream: TcpStream,
    ts: TransportState,
    buf: Vec<u8>,
}

impl Secure {
    fn send(&mut self, plain: &[u8]) -> io::Result<()> {
        debug_assert!(plain.len() <= CHUNK);
        let n = self
            .ts
            .write_message(plain, &mut self.buf)
            .map_err(|e| io::Error::other(e.to_string()))?;
        write_frame(&mut self.stream, &self.buf[..n])
    }

    fn recv(&mut self) -> io::Result<Vec<u8>> {
        let frame = read_frame(&mut self.stream)?;
        let mut out = vec![0u8; frame.len()];
        let n = self
            .ts
            .read_message(&frame, &mut out)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
        out.truncate(n);
        Ok(out)
    }
}

/// A long-lived encrypted connection for a remote screen-sharing session. One thread
/// can send while another receives: the cipher state is shared under a lock, and the
/// send/receive directions have their own counters, so they don't interfere.
#[derive(Clone)]
pub struct RemoteChannel {
    inner: Arc<ChannelInner>,
}

struct ChannelInner {
    state: Mutex<TransportState>,
    reader: Mutex<TcpStream>,
    writer: Mutex<TcpStream>,
    /// Unlocked handle used only to close the connection (unblocks a waiting receive).
    ctl: TcpStream,
}

impl std::fmt::Debug for RemoteChannel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RemoteChannel")
    }
}

impl RemoteChannel {
    fn from_secure(sec: Secure) -> io::Result<RemoteChannel> {
        // Send small messages (mouse moves, keys, acknowledgements) at once instead of
        // waiting to bundle them: this is what keeps remote control responsive.
        let _ = sec.stream.set_nodelay(true);
        let reader = sec.stream.try_clone()?;
        let ctl = sec.stream.try_clone()?;
        Ok(RemoteChannel {
            inner: Arc::new(ChannelInner {
                state: Mutex::new(sec.ts),
                reader: Mutex::new(reader),
                writer: Mutex::new(sec.stream),
                ctl,
            }),
        })
    }

    /// How long a receive may wait before giving up (None = forever).
    pub fn set_read_timeout(&self, t: Option<Duration>) {
        // Socket options are shared by every handle of the connection; using the
        // unlocked one means this never waits for a receive in progress.
        let _ = self.inner.ctl.set_read_timeout(t);
    }

    fn send_frame(&self, writer: &mut TcpStream, plain: &[u8]) -> io::Result<()> {
        let mut buf = vec![0u8; plain.len() + 64];
        let n = self
            .inner
            .state
            .lock()
            .unwrap()
            .write_message(plain, &mut buf)
            .map_err(|e| io::Error::other(e.to_string()))?;
        write_frame(writer, &buf[..n])
    }

    fn recv_frame(&self, reader: &mut TcpStream) -> io::Result<Vec<u8>> {
        let frame = read_frame(reader)?;
        let mut out = vec![0u8; frame.len()];
        let n = self
            .inner
            .state
            .lock()
            .unwrap()
            .read_message(&frame, &mut out)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
        out.truncate(n);
        Ok(out)
    }

    /// Send one session message: a tag, a small JSON part and optional binary data
    /// (split over as many encrypted frames as needed).
    pub fn send_msg(&self, tag: u8, json: &[u8], data: &[u8]) -> io::Result<()> {
        if json.len() > 16_000 {
            return Err(io::Error::other("message header too large"));
        }
        let mut writer = self.inner.writer.lock().unwrap();
        let mut first = Vec::with_capacity(CHUNK);
        first.push(tag);
        first.extend_from_slice(&(json.len() as u16).to_be_bytes());
        first.extend_from_slice(json);
        first.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let room = CHUNK - first.len();
        let take = room.min(data.len());
        first.extend_from_slice(&data[..take]);
        self.send_frame(&mut writer, &first)?;
        for chunk in data[take..].chunks(CHUNK) {
            self.send_frame(&mut writer, chunk)?;
        }
        Ok(())
    }

    /// Receive one session message: (tag, JSON part, data).
    pub fn recv_msg(&self) -> io::Result<(u8, Vec<u8>, Vec<u8>)> {
        let mut reader = self.inner.reader.lock().unwrap();
        let first = self.recv_frame(&mut reader)?;
        let bad = || io::Error::new(io::ErrorKind::InvalidData, "bad session message");
        if first.len() < 7 {
            return Err(bad());
        }
        let tag = first[0];
        let jlen = u16::from_be_bytes([first[1], first[2]]) as usize;
        if first.len() < 3 + jlen + 4 {
            return Err(bad());
        }
        let json = first[3..3 + jlen].to_vec();
        let p = 3 + jlen;
        let dlen = u32::from_be_bytes([first[p], first[p + 1], first[p + 2], first[p + 3]]) as usize;
        if dlen > 64 * 1024 * 1024 {
            return Err(bad());
        }
        let mut data = Vec::with_capacity(dlen);
        data.extend_from_slice(&first[p + 4..]);
        while data.len() < dlen {
            let more = self.recv_frame(&mut reader)?;
            data.extend_from_slice(&more);
        }
        if data.len() != dlen {
            return Err(bad());
        }
        Ok((tag, json, data))
    }

    /// Close the connection (both directions).
    pub fn close(&self) {
        let _ = self.inner.ctl.shutdown(std::net::Shutdown::Both);
    }
}

fn write_frame(stream: &mut TcpStream, data: &[u8]) -> io::Result<()> {
    let len = u16::try_from(data.len()).map_err(|_| io::Error::other("frame too large"))?;
    let mut out = Vec::with_capacity(data.len() + 2);
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(data);
    stream.write_all(&out)
}

fn read_frame(stream: &mut TcpStream) -> io::Result<Vec<u8>> {
    let mut len = [0u8; 2];
    stream.read_exact(&mut len)?;
    let len = u16::from_be_bytes(len) as usize;
    let mut data = vec![0u8; len];
    stream.read_exact(&mut data)?;
    Ok(data)
}
