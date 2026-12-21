//! Local WebSocket server that the ASPM Bridge Chrome extension connects to.
//!
//! The extension's service worker connects to ws://127.0.0.1:PORT; the app pushes "run"
//! requests down that socket and the extension streams back progress and the result.

use crate::compat::{ClientVersion, Ide};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tungstenite::{Message, WebSocket};

pub const PORT: u16 = 47821; // must match PORT in chrome-extension/background.js
pub const IDE_CLIENT_HEADER: &str = "x-aspm-client";
/// OpenIDEA closes the socket on a frame above 1 MiB, so longer messages reach it in parts.
const PART_BYTES: usize = 512 << 10;
/// OpenIDEA also closes it once 8 MiB wait for the plugin.
const MAX_OPENIDEA_MESSAGE: usize = 6 << 20;
const PING_INTERVAL: Duration = Duration::from_secs(20); // keeps the extension's service worker awake

pub enum BridgeEvent {
    /// Ids of the Chrome profiles currently connected
    Clients(Vec<u64>),
    /// A progress/result message from one of them
    Message(Value),
    /// A local IDE plugin (e.g. WebStorm) connected and needs the initial state snapshot
    PeerConnected(u64),
    /// A JSON command from a connected IDE plugin
    PeerCommand { peer_id: u64, msg: Value },
}

struct Client {
    id: u64,
    outbox: Sender<String>,
    script_ids: HashSet<String>, // Apps Script projects open in this Chrome's tabs
    last_focus: f64,             // when one of this Chrome's windows was last focused (ms)
    connected_at: Instant,
    version: ClientVersion, // extension version from its "hello" (build None until then)
}

struct Peer {
    id: u64,
    outbox: Sender<String>,
    ide: Ide,
    version: ClientVersion, // plugin version from the x-aspm-client(-public)-version headers
}

#[derive(Clone)]
pub struct Bridge {
    clients: Arc<Mutex<Vec<Client>>>,
    peers: Arc<Mutex<Vec<Peer>>>,
}

pub struct Target {
    pub client_id: u64,
    pub has_tab: bool,
    outbox: Sender<String>,
}

impl Target {
    pub fn send(&self, msg: &Value) -> bool {
        self.outbox.send(msg.to_string()).is_ok()
    }
}

impl Bridge {
    /// Fails if the port is already taken (e.g. a second copy of the app).
    pub fn start(port: u16, events: Sender<BridgeEvent>, wake: impl Fn() + Send + Sync + 'static) -> std::io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", port))?;
        let bridge = Bridge {
            clients: Arc::new(Mutex::new(Vec::new())),
            peers: Arc::new(Mutex::new(Vec::new())),
        };
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
        let server = bridge.clone();
        thread::spawn(move || {
            let mut next_id = 1u64;
            for stream in listener.incoming().flatten() {
                let (server, events, wake, id) = (server.clone(), events.clone(), wake.clone(), next_id);
                next_id += 1;
                thread::spawn(move || server.serve(stream, id, events, wake));
            }
        });
        Ok(bridge)
    }

    /// Prefer a Chrome that already has the project open, else the most recently focused one.
    pub fn pick(&self, script_id: &str) -> Option<Target> {
        let clients = self.clients.lock().unwrap();
        let rank = |c: &&Client| (c.last_focus, std::cmp::Reverse(c.connected_at.elapsed()));
        let with_tab: Vec<&Client> = clients.iter().filter(|c| c.script_ids.contains(script_id)).collect();
        let best = if with_tab.is_empty() {
            clients.iter().max_by(|a, b| rank(a).partial_cmp(&rank(b)).unwrap())
        } else {
            with_tab.into_iter().max_by(|a, b| rank(a).partial_cmp(&rank(b)).unwrap())
        }?;
        Some(Target { client_id: best.id, has_tab: best.script_ids.contains(script_id), outbox: best.outbox.clone() })
    }

    /// Sends to every connected Chrome; returns how many accepted it.
    pub fn broadcast(&self, msg: &Value) -> usize {
        let text = msg.to_string();
        self.clients.lock().unwrap().iter().filter(|c| c.outbox.send(text.clone()).is_ok()).count()
    }

    /// Sends to one Chrome by id; false if it is gone.
    pub fn send_to_client(&self, client_id: u64, msg: &Value) -> bool {
        let clients = self.clients.lock().unwrap();
        clients.iter().find(|c| c.id == client_id).is_some_and(|c| c.outbox.send(msg.to_string()).is_ok())
    }

    /// The IDE a connected plugin runs in.
    pub fn peer_ide(&self, peer_id: u64) -> Ide {
        self.peers.lock().unwrap().iter().find(|p| p.id == peer_id).map(|p| p.ide).unwrap_or_default()
    }

    /// The version a connected IDE plugin reported (None: too old to report one).
    pub fn peer_version(&self, peer_id: u64) -> ClientVersion {
        self.peers.lock().unwrap().iter().find(|p| p.id == peer_id).map(|p| p.version.clone()).unwrap_or_default()
    }

    /// Versions of the connected Chrome extensions (None until their "hello" arrives, or too old).
    pub fn client_versions(&self) -> Vec<(u64, ClientVersion)> {
        self.clients.lock().unwrap().iter().map(|c| (c.id, c.version.clone())).collect()
    }

    fn client_ids(&self) -> Vec<u64> {
        self.clients.lock().unwrap().iter().map(|c| c.id).collect()
    }

    fn serve(&self, mut stream: TcpStream, id: u64, events: Sender<BridgeEvent>, wake: Arc<dyn Fn() + Send + Sync>) {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        match peek_request(&stream) {
            Some(head) if is_websocket_upgrade(&head) => {}
            Some(head) if head.starts_with("GET ") => {
                // Plain request: the extension checks the app is running before opening the socket
                let mut buf = [0u8; 8192];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                return;
            }
            _ => return,
        }

        // Browsers always send Origin and web pages can't fake it, nor set custom WS headers.
        // Accept Chrome extensions (Origin: chrome-extension://...) or local IDE plugins (no Origin + X-ASPM-Client).
        let peer_ide = Arc::new(Mutex::new(None));
        let peer_ide_cb = peer_ide.clone();
        let peer_version = Arc::new(Mutex::new(ClientVersion::default()));
        let peer_version_cb = peer_version.clone();
        let check_origin = move |req: &Request, resp: Response| -> Result<Response, ErrorResponse> {
            let ide = req.headers().get(IDE_CLIENT_HEADER).and_then(|v| v.to_str().ok()).and_then(Ide::from_header);
            let origin = req.headers().get("origin").and_then(|v| v.to_str().ok()).unwrap_or("");
            if origin.starts_with("chrome-extension://") {
                Ok(resp)
            } else if origin.is_empty() && ide.is_some() {
                *peer_ide_cb.lock().unwrap() = ide;
                let header = |name: &str| req.headers().get(name).and_then(|v| v.to_str().ok());
                *peer_version_cb.lock().unwrap() = ClientVersion::new(
                    header(crate::compat::CLIENT_VERSION_HEADER),
                    header(crate::compat::CLIENT_PUBLIC_VERSION_HEADER),
                );
                Ok(resp)
            } else {
                let mut err = ErrorResponse::new(Some("Forbidden".into()));
                *err.status_mut() = tungstenite::http::StatusCode::FORBIDDEN;
                Err(err)
            }
        };
        let Ok(mut ws) = tungstenite::accept_hdr(stream, check_origin) else { return };
        if ws.get_mut().set_nonblocking(true).is_err() {
            return;
        }

        let ide = *peer_ide.lock().unwrap();
        if let Some(ide) = ide {
            let version = std::mem::take(&mut *peer_version.lock().unwrap());
            self.serve_peer(&mut ws, id, ide, version, &events, &*wake);
            return;
        }

        let (outbox, inbox) = mpsc::channel();
        self.clients.lock().unwrap().push(Client {
            id,
            outbox,
            script_ids: HashSet::new(),
            last_focus: 0.0,
            connected_at: Instant::now(),
            version: ClientVersion::default(),
        });
        let _ = events.send(BridgeEvent::Clients(self.client_ids()));
        wake();

        self.client_loop(&mut ws, id, &inbox, &events, &*wake);

        self.clients.lock().unwrap().retain(|c| c.id != id);
        let _ = events.send(BridgeEvent::Clients(self.client_ids()));
        wake();
    }

    pub fn send_to_peer(&self, peer_id: u64, msg: &Value) {
        let mut text = msg.to_string();
        if let Some(peer) = self.peers.lock().unwrap().iter().find(|p| p.id == peer_id) {
            if peer.ide == Ide::OpenIdea && text.len() > MAX_OPENIDEA_MESSAGE {
                let error = "The answer is too large for OpenIDEA. Do this in the ASPM window instead.";
                text = json!({"type": "cmd_result", "reqId": msg["reqId"], "ok": false, "error": error}).to_string();
            }
            let _ = peer.outbox.send(text);
        }
    }

    pub fn broadcast_to_peers(&self, msg: &Value) {
        let peers = self.peers.lock().unwrap();
        if peers.is_empty() {
            return;
        }
        let text = msg.to_string();
        for peer in peers.iter() {
            let _ = peer.outbox.send(text.clone());
        }
    }

    fn serve_peer(
        &self,
        ws: &mut WebSocket<TcpStream>,
        peer_id: u64,
        ide: Ide,
        version: ClientVersion,
        events: &Sender<BridgeEvent>,
        wake: &(dyn Fn() + Send + Sync),
    ) {
        let (outbox, inbox) = mpsc::channel();
        self.peers.lock().unwrap().push(Peer { id: peer_id, outbox, ide, version });
        let _ = events.send(BridgeEvent::PeerConnected(peer_id));
        wake();

        let mut last_ping = Instant::now();
        loop {
            let mut busy = false;
            match ws.read() {
                // OpenIDEA plugins can only send binary frames
                Ok(frame @ (Message::Text(_) | Message::Binary(_))) => {
                    busy = true;
                    if let Ok(msg) = serde_json::from_slice::<Value>(&frame.into_data()) {
                        if msg["cmd"].as_str() == Some("ping") {
                            self.send_to_peer(peer_id, &json!({"type": "pong"}));
                        } else {
                            let _ = events.send(BridgeEvent::PeerCommand { peer_id, msg });
                            wake();
                        }
                    }
                }
                Ok(Message::Close(_)) => break,
                Ok(_) => busy = true,
                Err(tungstenite::Error::Io(e)) if e.kind() == ErrorKind::WouldBlock => {}
                Err(_) => break,
            }
            let mut outgoing: Vec<String> = inbox.try_iter().collect();
            if last_ping.elapsed() >= PING_INTERVAL {
                outgoing.push(json!({"type": "ping"}).to_string());
                last_ping = Instant::now();
            }
            for text in outgoing {
                busy = true;
                for frame in peer_frames(ide, text) {
                    match ws.send(frame) {
                        Ok(()) => {}
                        Err(tungstenite::Error::Io(e)) if e.kind() == ErrorKind::WouldBlock => {}
                        Err(_) => {
                            self.peers.lock().unwrap().retain(|p| p.id != peer_id);
                            return;
                        }
                    }
                }
            }
            match ws.flush() {
                Ok(()) => {}
                Err(tungstenite::Error::Io(e)) if e.kind() == ErrorKind::WouldBlock => {}
                Err(_) => break,
            }
            if !busy {
                thread::sleep(Duration::from_millis(15));
            }
        }
        self.peers.lock().unwrap().retain(|p| p.id != peer_id);
    }

    fn client_loop(
        &self,
        ws: &mut WebSocket<TcpStream>,
        id: u64,
        inbox: &Receiver<String>,
        events: &Sender<BridgeEvent>,
        wake: &(dyn Fn() + Send + Sync),
    ) {
        let mut last_ping = Instant::now();
        loop {
            let mut busy = false;
            match ws.read() {
                Ok(Message::Text(text)) => {
                    busy = true;
                    if let Ok(msg) = serde_json::from_str::<Value>(text.as_str()) {
                        if self.handle(id, &msg) {
                            let _ = events.send(BridgeEvent::Message(msg));
                            wake();
                        }
                    }
                }
                Ok(Message::Close(_)) => return,
                Ok(_) => busy = true, // pings are answered by tungstenite itself
                Err(tungstenite::Error::Io(e)) if e.kind() == ErrorKind::WouldBlock => {}
                Err(_) => return,
            }
            let mut outgoing: Vec<String> = inbox.try_iter().collect();
            if last_ping.elapsed() >= PING_INTERVAL {
                outgoing.push(json!({"type": "ping"}).to_string());
                last_ping = Instant::now();
            }
            for text in outgoing {
                busy = true;
                match ws.send(Message::text(text)) {
                    Ok(()) => {}
                    Err(tungstenite::Error::Io(e)) if e.kind() == ErrorKind::WouldBlock => {} // queued
                    Err(_) => return,
                }
            }
            match ws.flush() {
                Ok(()) => {}
                Err(tungstenite::Error::Io(e)) if e.kind() == ErrorKind::WouldBlock => {}
                Err(_) => return,
            }
            if !busy {
                thread::sleep(Duration::from_millis(15));
            }
        }
    }

    /// Bookkeeping messages update the client; returns true for messages the UI should see.
    fn handle(&self, id: u64, msg: &Value) -> bool {
        let mut clients = self.clients.lock().unwrap();
        let Some(client) = clients.iter_mut().find(|c| c.id == id) else { return false };
        match msg["type"].as_str().unwrap_or("") {
            "hello" | "tabs" => {
                let hello = msg["type"] == "hello";
                if hello {
                    client.version = ClientVersion::new(msg["version"].as_str(), msg["publicVersion"].as_str());
                    // Lets the extension warn when the app is too old for it, or it for the app
                    let _ = client.outbox.send(
                        json!({
                            "type": "welcome",
                            "appVersion": crate::compat::APP_VERSION,
                            "appPublicVersion": crate::compat::APP_PUBLIC_VERSION,
                            "minExtensionVersion": crate::compat::MIN_EXTENSION_VERSION,
                            "minExtensionPublicVersion": crate::compat::MIN_EXTENSION_PUBLIC_VERSION,
                        })
                        .to_string(),
                    );
                }
                client.script_ids = msg["scriptIds"]
                    .as_array()
                    .map(|ids| ids.iter().filter_map(|v| v.as_str().map(String::from)).collect())
                    .unwrap_or_default();
                client.last_focus = client.last_focus.max(msg["focusedAt"].as_f64().unwrap_or(0.0));
                hello // the UI checks the version
            }
            "focus" => {
                client.last_focus = msg["at"].as_f64().unwrap_or(0.0);
                false
            }
            "pong" => false,
            _ => true,
        }
    }
}

/// Reads the HTTP request head without consuming it, so tungstenite can still do the handshake.
fn peek_request(stream: &TcpStream) -> Option<String> {
    let mut buf = [0u8; 8192];
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let n = stream.peek(&mut buf).ok()?;
        if n == 0 {
            return None;
        }
        let text = String::from_utf8_lossy(&buf[..n]);
        if let Some(end) = text.find("\r\n\r\n") {
            return Some(text[..end].to_string());
        }
        if n == buf.len() || Instant::now() > deadline {
            return None;
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn is_websocket_upgrade(head: &str) -> bool {
    head.lines().skip(1).any(|line| {
        let (name, value) = line.split_once(':').unwrap_or((line, ""));
        name.trim().eq_ignore_ascii_case("upgrade") && value.trim().eq_ignore_ascii_case("websocket")
    })
}

/// One text frame, or for a long message to OpenIDEA several binary ones: a byte 1 (more follows)
/// or 0 (last part), then a slice of the JSON's bytes. JSON never starts with either byte.
fn peer_frames(ide: Ide, text: String) -> Vec<Message> {
    if ide != Ide::OpenIdea || text.len() <= PART_BYTES {
        return vec![Message::text(text)];
    }
    let count = text.len().div_ceil(PART_BYTES);
    let parts = text.as_bytes().chunks(PART_BYTES).enumerate();
    parts.map(|(i, part)| Message::binary([&[u8::from(i + 1 < count)], part].concat())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tungstenite::client::IntoClientRequest;

    fn connect(port: u16, origin: Option<&str>) -> Result<WebSocket<TcpStream>, String> {
        let mut req = format!("ws://127.0.0.1:{port}").into_client_request().unwrap();
        if let Some(o) = origin {
            req.headers_mut().insert("Origin", o.parse().unwrap());
        }
        let stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        tungstenite::client(req, stream).map(|(ws, _)| ws).map_err(|e| e.to_string())
    }

    fn send(ws: &mut WebSocket<TcpStream>, v: Value) {
        ws.send(Message::text(v.to_string())).unwrap();
    }

    #[test]
    fn handshake_routing_and_messages() {
        let port = 47898;
        let (tx, rx) = mpsc::channel();
        let bridge = Bridge::start(port, tx, || {}).unwrap();
        assert!(Bridge::start(port, mpsc::channel().0, || {}).is_err(), "second server must fail to bind");

        // Plain GET (the extension's probe) answers 204 without registering a client
        let mut probe = TcpStream::connect(("127.0.0.1", port)).unwrap();
        probe.write_all(b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").unwrap();
        let mut resp = String::new();
        probe.read_to_string(&mut resp).unwrap();
        assert!(resp.starts_with("HTTP/1.1 204"), "{resp}");

        // Web pages (and clients without Origin) are refused
        assert!(connect(port, Some("https://evil.example")).unwrap_err().contains("403"));
        assert!(connect(port, None).unwrap_err().contains("403"));

        let mut a = connect(port, Some("chrome-extension://aaa")).unwrap();
        let mut b = connect(port, Some("chrome-extension://bbb")).unwrap();
        send(&mut a, json!({"type": "hello", "version": "1.3.0", "publicVersion": "1.0.0", "scriptIds": ["S1"], "focusedAt": 1000}));
        send(&mut b, json!({"type": "hello", "scriptIds": [], "focusedAt": 5000}));
        thread::sleep(Duration::from_millis(300));

        let ids = match rx.try_iter().filter_map(|e| if let BridgeEvent::Clients(ids) = e { Some(ids) } else { None }).last() {
            Some(ids) => ids,
            None => panic!("no client events"),
        };
        assert_eq!(ids.len(), 2);
        let (id_a, id_b) = (ids[0], ids[1]);
        assert_eq!(bridge.pick("S1").unwrap().client_id, id_a, "Chrome with the tab open wins");
        assert!(bridge.pick("S1").unwrap().has_tab);
        assert_eq!(bridge.pick("S2").unwrap().client_id, id_b, "otherwise most recently focused");
        send(&mut a, json!({"type": "focus", "at": 9000}));
        thread::sleep(Duration::from_millis(200));
        assert_eq!(bridge.pick("S2").unwrap().client_id, id_a);

        // Extension -> app: bookkeeping is swallowed, progress/results are forwarded (large ones too)
        send(&mut a, json!({"type": "pong"}));
        send(&mut a, json!({"type": "result", "id": "x", "logs": ["y".repeat(70_000)]}));
        thread::sleep(Duration::from_millis(300));
        let forwarded: Vec<Value> = rx.try_iter().filter_map(|e| if let BridgeEvent::Message(m) = e { Some(m) } else { None }).collect();
        // ("hello" is forwarded too, so the app can check the extension's version)
        let results: Vec<&Value> = forwarded.iter().filter(|m| m["type"] != "hello").collect();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0]["logs"][0].as_str().unwrap().len(), 70_000);
        let mut versions: Vec<(Option<String>, Option<String>)> =
            bridge.client_versions().into_iter().map(|(_, v)| (v.build, v.public)).collect();
        versions.sort();
        assert_eq!(versions, [(None, None), (Some("1.3.0".to_string()), Some("1.0.0".to_string()))]);

        // App -> extension
        assert!(bridge.pick("S1").unwrap().send(&json!({"type": "run", "id": "r1", "functionName": "é".repeat(100)})));
        a.get_mut().set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        // The app answered "hello" with its version first
        let welcome: Value = serde_json::from_str(a.read().unwrap().to_text().unwrap()).unwrap();
        assert_eq!(welcome["type"], "welcome");
        assert_eq!(welcome["appVersion"], crate::compat::APP_VERSION);
        let got: Value = serde_json::from_str(a.read().unwrap().to_text().unwrap()).unwrap();
        assert_eq!(got["id"], "r1");
        assert_eq!(got["functionName"].as_str().unwrap().chars().count(), 100);

        // Broadcast reaches every Chrome
        assert_eq!(bridge.broadcast(&json!({"type": "refresh", "scriptId": "S1"})), 2);
        b.get_mut().set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        for ws in [&mut a, &mut b] {
            let got: Value = loop {
                let v: Value = serde_json::from_str(ws.read().unwrap().to_text().unwrap()).unwrap();
                if v["type"] != "ping" && v["type"] != "welcome" {
                    break v;
                }
            };
            assert_eq!(got["type"], "refresh");
        }

        // Disconnect is noticed
        b.close(None).unwrap();
        let _ = b.flush();
        thread::sleep(Duration::from_millis(400));
        let last = rx.try_iter().filter_map(|e| if let BridgeEvent::Clients(ids) = e { Some(ids) } else { None }).last();
        assert_eq!(last, Some(vec![id_a]));

        // IDE peer: connects with X-ASPM-Client header, emits PeerConnected & PeerCommand, receives send_to_peer
        let mut req = format!("ws://127.0.0.1:{port}").into_client_request().unwrap();
        req.headers_mut().insert(IDE_CLIENT_HEADER, "webstorm".parse().unwrap());
        req.headers_mut().insert(crate::compat::CLIENT_VERSION_HEADER, "1.8.0".parse().unwrap());
        req.headers_mut().insert(crate::compat::CLIENT_PUBLIC_VERSION_HEADER, "1.4.0".parse().unwrap());
        let stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let (mut peer, _) = tungstenite::client(req, stream).unwrap();
        peer.get_mut().set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        thread::sleep(Duration::from_millis(200));

        let peer_id = rx
            .try_iter()
            .find_map(|e| if let BridgeEvent::PeerConnected(pid) = e { Some(pid) } else { None })
            .expect("PeerConnected event");
        assert_eq!(bridge.peer_version(peer_id), ClientVersion::new(Some("1.8.0"), Some("1.4.0")));

        send(&mut peer, json!({"cmd": "ping"}));
        let pong: Value = serde_json::from_str(peer.read().unwrap().to_text().unwrap()).unwrap();
        assert_eq!(pong, json!({"type": "pong"}));

        send(&mut peer, json!({"cmd": "push", "id": "S1"}));
        thread::sleep(Duration::from_millis(200));
        let got_cmd = rx
            .try_iter()
            .find_map(|e| if let BridgeEvent::PeerCommand { peer_id: p, msg } = e { Some((p, msg)) } else { None })
            .expect("PeerCommand event");
        assert_eq!(got_cmd, (peer_id, json!({"cmd": "push", "id": "S1"})));

        bridge.send_to_peer(peer_id, &json!({"type": "state", "ok": true}));
        let reply: Value = loop {
            let v: Value = serde_json::from_str(peer.read().unwrap().to_text().unwrap()).unwrap();
            if v["type"] != "ping" {
                break v;
            }
        };
        assert_eq!(reply, json!({"type": "state", "ok": true}));
    }

    #[test]
    fn openidea_sends_binary_and_gets_long_messages_in_parts() {
        let port = 47897;
        let (tx, rx) = mpsc::channel();
        let bridge = Bridge::start(port, tx, || {}).unwrap();
        let connect = |ide: &str| {
            let mut req = format!("ws://127.0.0.1:{port}").into_client_request().unwrap();
            req.headers_mut().insert(IDE_CLIENT_HEADER, ide.parse().unwrap());
            req.headers_mut().insert(crate::compat::CLIENT_VERSION_HEADER, "0.2.0".parse().unwrap());
            let stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            tungstenite::client(req, stream).map(|(ws, _)| ws).map_err(|e| e.to_string())
        };
        assert!(connect("other").is_err());
        let mut peer = connect("openidea").unwrap();
        let wait = Duration::from_secs(5);
        let Ok(BridgeEvent::PeerConnected(id)) = rx.recv_timeout(wait) else { panic!("not connected") };
        assert_eq!(bridge.peer_ide(id), Ide::OpenIdea);

        peer.send(Message::binary(json!({"cmd": "push", "path": "D:\\日本"}).to_string().into_bytes())).unwrap();
        let Ok(BridgeEvent::PeerCommand { msg, .. }) = rx.recv_timeout(wait) else { panic!("no command") };
        assert_eq!(msg, json!({"cmd": "push", "path": "D:\\日本"}));

        // Three bytes per character, so parts end inside one
        let long = json!({"type": "diff", "reqId": "1", "text": "日".repeat(500_000)});
        bridge.send_to_peer(id, &long);
        let (mut got, mut parts) = (Vec::new(), 0);
        loop {
            let frame = peer.read().unwrap().into_data();
            assert!(frame.len() <= 1 << 20);
            got.extend_from_slice(&frame[1..]);
            parts += 1;
            if frame[0] == 0 {
                break;
            }
            assert_eq!(frame[0], 1);
        }
        assert_eq!(parts, 3);
        assert_eq!(serde_json::from_slice::<Value>(&got).unwrap(), long);

        bridge.send_to_peer(id, &json!({"type": "diff", "reqId": "2", "text": "x".repeat(MAX_OPENIDEA_MESSAGE)}));
        let refused: Value = serde_json::from_str(peer.read().unwrap().to_text().unwrap()).unwrap();
        assert_eq!((&refused["reqId"], &refused["ok"]), (&json!("2"), &json!(false)));
    }

    /// Manual: keeps a server on the real port so a real Chrome can connect.
    /// cargo test live_server -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_server() {
        let (tx, rx) = mpsc::channel();
        let port = std::env::var("ASPM_TEST_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(PORT);
        let bridge = Bridge::start(port, tx, || {}).unwrap();
        println!("listening on {port}");
        let end = Instant::now() + Duration::from_secs(25);
        while Instant::now() < end {
            if let Ok(BridgeEvent::Clients(ids)) = rx.recv_timeout(Duration::from_millis(200)) {
                let clients = bridge.clients.lock().unwrap().iter().map(|c| format!("{}:{:?}", c.id, c.script_ids)).collect::<Vec<_>>();
                println!("clients: {} {:?}", ids.len(), clients);
            }
        }
    }
}
