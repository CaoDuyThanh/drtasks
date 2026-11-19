//! The host side of a Codex app-server (T-66): a WebSocket client over the daemon's Unix control
//! socket, with the standard library only. It answers one question for the bridge: can this thread
//! be read now? Presence is only that: the bridge does not resume threads or start turns here
//! (delivery is a later task).

use serde_json::{json, Value};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Whether a Codex thread can be reached right now.
pub trait CodexLink {
    fn reachable(&mut self, thread: &str) -> bool;
}

/// `DRTASKS_CODEX_SOCKET`, else the default control socket of the Codex app-server daemon.
pub fn default_socket_path() -> Option<PathBuf> {
    if let Some(p) = std::env::var("DRTASKS_CODEX_SOCKET").ok().filter(|p| !p.trim().is_empty()) {
        return Some(PathBuf::from(p));
    }
    let home = std::env::var("HOME").ok().filter(|h| !h.trim().is_empty())?;
    Some(PathBuf::from(home).join(".codex/app-server-control/app-server-control.sock"))
}

// ---------- WebSocket frames (RFC 6455), enough for JSON text messages ----------

const OP_TEXT: u8 = 0x1;
const OP_CLOSE: u8 = 0x8;
const OP_PING: u8 = 0x9;
const OP_PONG: u8 = 0xA;

/// One frame from the client: always masked, as the protocol requires.
pub fn encode_client_frame(opcode: u8, payload: &[u8], mask: [u8; 4]) -> Vec<u8> {
    let mut out = vec![0x80 | opcode];
    let n = payload.len();
    if n < 126 {
        out.push(0x80 | n as u8);
    } else if n <= u16::MAX as usize {
        out.push(0x80 | 126);
        out.extend_from_slice(&(n as u16).to_be_bytes());
    } else {
        out.push(0x80 | 127);
        out.extend_from_slice(&(n as u64).to_be_bytes());
    }
    out.extend_from_slice(&mask);
    out.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
    out
}

/// One frame from the server (usually unmasked). `Ok(None)` when more bytes are needed; otherwise
/// the opcode, the unmasked payload and how many bytes the frame used.
pub fn decode_frame(buf: &[u8]) -> Result<Option<(u8, Vec<u8>, usize)>, String> {
    if buf.len() < 2 {
        return Ok(None);
    }
    let opcode = buf[0] & 0x0F;
    let masked = buf[1] & 0x80 != 0;
    let mut len = (buf[1] & 0x7F) as usize;
    let mut off = 2;
    if len == 126 {
        if buf.len() < 4 {
            return Ok(None);
        }
        len = u16::from_be_bytes([buf[2], buf[3]]) as usize;
        off = 4;
    } else if len == 127 {
        if buf.len() < 10 {
            return Ok(None);
        }
        let mut b = [0u8; 8];
        b.copy_from_slice(&buf[2..10]);
        len = usize::try_from(u64::from_be_bytes(b)).map_err(|_| "frame too long".to_string())?;
        off = 10;
    }
    if len > 16 * 1024 * 1024 {
        return Err("frame too long".to_string());
    }
    let mask = if masked {
        if buf.len() < off + 4 {
            return Ok(None);
        }
        let m = [buf[off], buf[off + 1], buf[off + 2], buf[off + 3]];
        off += 4;
        Some(m)
    } else {
        None
    };
    if buf.len() < off + len {
        return Ok(None);
    }
    let mut payload = buf[off..off + len].to_vec();
    if let Some(m) = mask {
        for (i, b) in payload.iter_mut().enumerate() {
            *b ^= m[i % 4];
        }
    }
    Ok(Some((opcode, payload, off + len)))
}

fn base64(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(T[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Random bytes without a crate: the std hash seed is randomised per process and per call.
fn random_bytes<const N: usize>() -> [u8; N] {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    let mut out = [0u8; N];
    for (i, chunk) in out.chunks_mut(8).enumerate() {
        let mut h = RandomState::new().build_hasher();
        h.write_usize(i);
        let v = h.finish().to_le_bytes();
        chunk.copy_from_slice(&v[..chunk.len()]);
    }
    out
}

// ---------- the connection ----------

struct Conn {
    stream: UnixStream,
    buf: Vec<u8>,
    next_id: u64,
}

impl Conn {
    fn open(path: &Path) -> Result<Conn, String> {
        let mut stream = UnixStream::connect(path).map_err(|e| format!("cannot connect to {}: {e}", path.display()))?;
        stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
        stream.set_write_timeout(Some(Duration::from_secs(5))).ok();
        let key = base64(&random_bytes::<16>());
        let req = format!(
            "GET / HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
        );
        stream.write_all(req.as_bytes()).map_err(|e| e.to_string())?;
        let mut buf = Vec::new();
        let head_end = loop {
            if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break i + 4;
            }
            let mut chunk = [0u8; 1024];
            let n = stream.read(&mut chunk).map_err(|e| format!("handshake: {e}"))?;
            if n == 0 {
                return Err("handshake: the socket closed".to_string());
            }
            buf.extend_from_slice(&chunk[..n]);
        };
        let status = String::from_utf8_lossy(&buf[..head_end]).lines().next().unwrap_or("").to_string();
        if !status.contains(" 101 ") {
            return Err(format!("handshake refused: {status}"));
        }
        let rest = buf.split_off(head_end);
        let mut conn = Conn { stream, buf: rest, next_id: 1 };
        conn.request("initialize", json!({"clientInfo": {"name": "drtasks-bridge", "title": "drtasks bridge", "version": env!("CARGO_PKG_VERSION")}, "capabilities": {"experimentalApi": true}}))?;
        conn.send(&json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}))?;
        Ok(conn)
    }

    fn send(&mut self, msg: &Value) -> Result<(), String> {
        let mask = random_bytes::<4>();
        let frame = encode_client_frame(OP_TEXT, msg.to_string().as_bytes(), mask);
        self.stream.write_all(&frame).map_err(|e| e.to_string())
    }

    /// The next text message of the server, answering pings; an error when the connection ends.
    fn next_message(&mut self) -> Result<Value, String> {
        loop {
            if let Some((op, payload, used)) = decode_frame(&self.buf)? {
                self.buf.drain(..used);
                match op {
                    OP_TEXT => return serde_json::from_slice(&payload).map_err(|e| format!("bad message: {e}")),
                    OP_PING => {
                        let mask = random_bytes::<4>();
                        let pong = encode_client_frame(OP_PONG, &payload, mask);
                        self.stream.write_all(&pong).map_err(|e| e.to_string())?;
                    }
                    OP_CLOSE => return Err("the app-server closed the connection".to_string()),
                    _ => {}
                }
                continue;
            }
            let mut chunk = [0u8; 8192];
            let n = self.stream.read(&mut chunk).map_err(|e| format!("read: {e}"))?;
            if n == 0 {
                return Err("the app-server closed the connection".to_string());
            }
            self.buf.extend_from_slice(&chunk[..n]);
        }
    }

    /// A request and its answer; notifications that arrive in between are skipped.
    fn request(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))?;
        loop {
            let msg = self.next_message()?;
            if msg.get("id") == Some(&json!(id)) {
                return Ok(msg);
            }
        }
    }
}

/// The real link: one connection to the app-server, opened when needed and dropped on any error.
pub struct AppServerLink {
    path: PathBuf,
    conn: Option<Conn>,
}

impl AppServerLink {
    pub fn new(path: PathBuf) -> AppServerLink {
        AppServerLink { path, conn: None }
    }
}

impl CodexLink for AppServerLink {
    fn reachable(&mut self, thread: &str) -> bool {
        if self.conn.is_none() {
            self.conn = Conn::open(&self.path).ok();
        }
        let Some(conn) = self.conn.as_mut() else { return false };
        match conn.request("thread/read", json!({"threadId": thread, "includeTurns": false})) {
            // an answer with a result: the thread can be read
            Ok(msg) if msg.get("result").is_some() => true,
            // an answer with an error: the thread cannot be read now, but the connection is fine
            Ok(_) => false,
            // the connection broke: drop it, the next check connects again
            Err(_) => {
                self.conn = None;
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    #[test]
    fn a_masked_client_frame_decodes_back_to_its_payload() {
        for payload in [b"hi".to_vec(), vec![b'x'; 300], vec![b'y'; 70_000]] {
            let frame = encode_client_frame(OP_TEXT, &payload, [1, 2, 3, 4]);
            let (op, got, used) = decode_frame(&frame).unwrap().unwrap();
            assert_eq!((op, got.len(), used), (OP_TEXT, payload.len(), frame.len()));
            assert_eq!(got, payload);
        }
        // a partial frame asks for more bytes
        let frame = encode_client_frame(OP_TEXT, b"hello", [9, 9, 9, 9]);
        assert!(decode_frame(&frame[..3]).unwrap().is_none());
    }

    #[test]
    fn base64_matches_the_standard_alphabet() {
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64(&[0u8; 16]).len(), 24);
    }

    /// A fake app-server on `path`, one connection after the other: connection `i` answers
    /// `rounds[i]` requests and then closes. It answers `initialize`, and `thread/read`: a thread
    /// named `good` can be read, any other is an error answer.
    fn fake_server(listener: UnixListener, rounds: Vec<usize>) -> std::thread::JoinHandle<()> {
        std::thread::spawn(move || {
            for answers in rounds {
                let (mut s, _) = listener.accept().unwrap();
                let mut head = Vec::new();
                let mut b = [0u8; 1];
                while !head.ends_with(b"\r\n\r\n") {
                    s.read_exact(&mut b).unwrap();
                    head.push(b[0]);
                }
                s.write_all(b"HTTP/1.1 101 Switching Protocols\r\nupgrade: websocket\r\nconnection: Upgrade\r\n\r\n").unwrap();
                let mut answered = 0;
                let mut buf = Vec::new();
                'conn: while answered < answers {
                    let mut chunk = [0u8; 4096];
                    let n = match s.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => n,
                    };
                    buf.extend_from_slice(&chunk[..n]);
                    while let Some((_op, payload, used)) = decode_frame(&buf).unwrap() {
                        buf.drain(..used);
                        let req: Value = serde_json::from_slice(&payload).unwrap();
                        let Some(id) = req.get("id").cloned() else { continue };
                        let reply = match req["method"].as_str().unwrap() {
                            "initialize" => json!({"id": id, "result": {"userAgent": "fake"}}),
                            "thread/read" if req["params"]["threadId"] == "good" => json!({"id": id, "result": {"thread": {"id": "good"}}}),
                            _ => json!({"id": id, "error": {"code": -32600, "message": "thread not loaded"}}),
                        };
                        // an unmasked text frame, as a server sends it
                        let body = reply.to_string().into_bytes();
                        let mut frame = vec![0x80 | OP_TEXT, body.len() as u8];
                        frame.extend(body);
                        s.write_all(&frame).unwrap();
                        answered += 1;
                        if answered == answers {
                            break 'conn;
                        }
                    }
                }
                drop(s);
            }
        })
    }

    fn socket_in_tmp(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        std::env::temp_dir().join(format!("drtasks-codex-{tag}-{}-{nanos}.sock", std::process::id()))
    }

    #[test]
    fn a_readable_thread_is_reachable_an_error_answer_is_not_and_a_dropped_link_reconnects() {
        let path = socket_in_tmp("link");
        // connection 1 answers initialize, good, bad and then closes; connection 2 answers initialize and good
        // bound before the client can connect (the server thread only accepts)
        let listener = UnixListener::bind(&path).unwrap();
        let server = fake_server(listener, vec![3, 2]);
        let mut link = AppServerLink::new(path.clone());
        assert!(link.reachable("good"), "readable");
        assert!(!link.reachable("bad"), "an error answer means not readable");
        assert!(!link.reachable("good"), "the server closed the connection: not reachable");
        assert!(link.reachable("good"), "the next check connects again and is reachable");
        server.join().unwrap();
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn no_socket_means_not_reachable() {
        let path = socket_in_tmp("missing");
        let mut link = AppServerLink::new(path);
        assert!(!link.reachable("good"));
    }
}
