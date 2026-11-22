//! The host side of a Codex app-server (T-66): a WebSocket client over the daemon's Unix control
//! socket, with the standard library only. It answers one question for the bridge: can this thread
//! be read now? Presence is only that: the bridge does not resume threads or start turns here
//! (delivery is a later task).

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Fork metadata recorded in the first Codex rollout line for a thread.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ForkMetadata {
    pub forked_from_id: Option<String>,
    pub subagent: bool,
}

/// Read the metadata from the rollout header for exactly this thread. Codex stores sessions under
/// `<CODEX_HOME>/sessions/YYYY/MM/DD/rollout-<timestamp>-<thread-id>.jsonl`.
pub fn fork_metadata_from_thread(thread_id: &str, codex_home: &Path) -> Option<ForkMetadata> {
    if thread_id.trim().is_empty() || thread_id.contains(['/', '\\']) || thread_id.contains("..") {
        return None;
    }
    let suffix = format!("-{thread_id}.jsonl");
    let mut dirs = vec![codex_home.join("sessions")];
    while let Some(dir) = dirs.pop() {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                dirs.push(path);
            } else if kind.is_file() {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if name.starts_with("rollout-") && name.ends_with(&suffix) {
                    let Ok(file) = std::fs::File::open(path) else {
                        continue;
                    };
                    let mut first_line = String::new();
                    if BufReader::new(file).read_line(&mut first_line).is_err() {
                        continue;
                    }
                    let Ok(header) = serde_json::from_str::<Value>(&first_line) else {
                        continue;
                    };
                    let payload = &header["payload"];
                    let text = |key: &str| {
                        payload
                            .get(key)
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|v| !v.is_empty())
                            .map(str::to_string)
                    };
                    let parent_thread = text("parent_thread_id");
                    return Some(ForkMetadata {
                        forked_from_id: text("forked_from_id"),
                        subagent: payload["source"] == "subagent" && parent_thread.is_some(),
                    });
                }
            }
        }
    }
    None
}

/// What the app-server says about a readable thread. A value it does not report stays `None`
/// (unknown): nothing is guessed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reading {
    pub model: Option<String>,
    pub effort: Option<String>,
}

/// The reading of a `thread/read` answer (`result`): the model and the reasoning effort of the thread,
/// `None` when the answer has no thread. Empty strings count as unknown.
pub fn reading_from(result: &Value) -> Option<Reading> {
    let thread = result.get("thread")?;
    let text = |key: &str| {
        thread
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    Some(Reading {
        model: text("model"),
        effort: text("reasoningEffort"),
    })
}

/// The environment variable that Codex sets for the commands an agent runs in its shell tool (the thread id).
/// The MCP server process that Codex starts does NOT have it (checked against the real Codex, T-113): it is
/// started once, before a thread exists.
pub const THREAD_ENV: &str = "CODEX_THREAD_ID";

/// The thread id that Codex puts in every MCP `tools/call` (T-113): `params._meta.threadId`, else
/// `params._meta["x-codex-turn-metadata"].thread_id`. A client that is not Codex sends neither: `None`.
pub fn thread_in_call(params: &Value) -> Option<String> {
    let meta = params.get("_meta")?;
    let text = |v: Option<&Value>| {
        v.and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    text(meta.get("threadId")).or_else(|| {
        text(
            meta.get("x-codex-turn-metadata")
                .and_then(|m| m.get("thread_id")),
        )
    })
}

/// The Codex thread a registering session works in: the one it was given (`--codex-thread`), else the one
/// Codex put in the tool call, else `CODEX_THREAD_ID` of the shell. A blank value counts as not given, so a
/// Claude session (none of the three) has no thread.
pub fn thread_for_register(
    explicit: Option<&str>,
    from_call: Option<&str>,
    from_env: Option<&str>,
) -> Option<String> {
    [explicit, from_call, from_env]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|t| !t.is_empty())
        .map(str::to_string)
}

/// Whether a Codex thread can be read right now, and what the app-server says about it.
pub trait CodexLink {
    /// Whether the thread can be read now.
    fn reachable(&mut self, thread: &str) -> bool;

    /// The reading of a thread that can be read (its model and effort); `None` when it cannot be read now.
    /// A link that only knows reachability reports no values: they are unknown.
    fn reading(&mut self, thread: &str) -> Option<Reading> {
        self.reachable(thread).then(Reading::default)
    }

    /// The account's rate limits as the app-server answers now (`accountId` and `rateLimits`), read-only;
    /// `None` when they cannot be read now (the stored reading then goes stale; nothing is deleted).
    fn read_limits(&mut self) -> Option<Value> {
        None
    }

    /// The `rateLimits` of the notifications that arrived since the last call.
    fn limit_updates(&mut self) -> Vec<Value> {
        Vec::new()
    }
}

/// `DRTASKS_CODEX_SOCKET`, else the default control socket of the Codex app-server daemon.
pub fn default_socket_path() -> Option<PathBuf> {
    if let Some(p) = std::env::var("DRTASKS_CODEX_SOCKET")
        .ok()
        .filter(|p| !p.trim().is_empty())
    {
        return Some(PathBuf::from(p));
    }
    let home = std::env::var("HOME")
        .ok()
        .filter(|h| !h.trim().is_empty())?;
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
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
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

/// The notification that says the account's rate limits changed (T-95).
const LIMITS_UPDATED: &str = "account/rateLimits/updated";

struct Conn {
    stream: UnixStream,
    buf: Vec<u8>,
    next_id: u64,
    /// the `rateLimits` of the notifications that arrived (kept until the bridge takes them)
    limit_updates: Vec<Value>,
}

impl Conn {
    fn open(path: &Path) -> Result<Conn, String> {
        let mut stream = UnixStream::connect(path)
            .map_err(|e| format!("cannot connect to {}: {e}", path.display()))?;
        stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
        stream.set_write_timeout(Some(Duration::from_secs(5))).ok();
        let key = base64(&random_bytes::<16>());
        let req = format!(
            "GET / HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
        );
        stream
            .write_all(req.as_bytes())
            .map_err(|e| e.to_string())?;
        let mut buf = Vec::new();
        let head_end = loop {
            if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break i + 4;
            }
            let mut chunk = [0u8; 1024];
            let n = stream
                .read(&mut chunk)
                .map_err(|e| format!("handshake: {e}"))?;
            if n == 0 {
                return Err("handshake: the socket closed".to_string());
            }
            buf.extend_from_slice(&chunk[..n]);
        };
        let status = String::from_utf8_lossy(&buf[..head_end])
            .lines()
            .next()
            .unwrap_or("")
            .to_string();
        if !status.contains(" 101 ") {
            return Err(format!("handshake refused: {status}"));
        }
        let rest = buf.split_off(head_end);
        let mut conn = Conn {
            stream,
            buf: rest,
            next_id: 1,
            limit_updates: Vec::new(),
        };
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
                    OP_TEXT => {
                        return serde_json::from_slice(&payload)
                            .map_err(|e| format!("bad message: {e}"));
                    }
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
            let n = self
                .stream
                .read(&mut chunk)
                .map_err(|e| format!("read: {e}"))?;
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
            self.keep_limit_update(&msg);
        }
    }

    /// A notification that the rate limits changed is kept for the bridge; anything else is not.
    fn keep_limit_update(&mut self, msg: &Value) {
        if msg.get("method").and_then(Value::as_str) == Some(LIMITS_UPDATED) {
            if let Some(limits) = msg["params"].get("rateLimits") {
                self.limit_updates.push(limits.clone());
            }
        }
    }

    /// Reads what has arrived now, without waiting for more than a moment: the notifications are kept,
    /// the answers to nothing are dropped. An error ends the connection.
    fn read_some(&mut self) -> Result<(), String> {
        self.stream
            .set_read_timeout(Some(Duration::from_millis(20)))
            .ok();
        let result = self.read_available();
        self.stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .ok();
        result
    }

    fn read_available(&mut self) -> Result<(), String> {
        let mut chunk = [0u8; 8192];
        // the end of the connection is reported only after the frames that arrived before it (T-107: a
        // notification that came with an answer, followed by the end, used to be dropped with the connection)
        let ended = match self.stream.read(&mut chunk) {
            Ok(0) => true,
            Ok(n) => {
                self.buf.extend_from_slice(&chunk[..n]);
                false
            }
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                false
            }
            Err(e) => return Err(format!("read: {e}")),
        };
        while let Some((op, payload, used)) = decode_frame(&self.buf)? {
            self.buf.drain(..used);
            match op {
                OP_TEXT => {
                    if let Ok(msg) = serde_json::from_slice::<Value>(&payload) {
                        self.keep_limit_update(&msg);
                    }
                }
                OP_PING => {
                    let pong = encode_client_frame(OP_PONG, &payload, random_bytes::<4>());
                    self.stream.write_all(&pong).map_err(|e| e.to_string())?;
                }
                OP_CLOSE => return Err("the app-server closed the connection".to_string()),
                _ => {}
            }
        }
        if ended {
            return Err("the app-server closed the connection".to_string());
        }
        Ok(())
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
        self.reading(thread).is_some()
    }

    fn read_limits(&mut self) -> Option<Value> {
        if self.conn.is_none() {
            self.conn = Conn::open(&self.path).ok();
        }
        let conn = self.conn.as_mut()?;
        match conn.request("account/rateLimits/read", json!({})) {
            // the answer carries the account (`accountId`) and its windows (`rateLimits`)
            Ok(msg) => msg
                .get("result")
                .filter(|r| r.get("rateLimits").is_some())
                .cloned(),
            Err(_) => {
                self.conn = None;
                None
            }
        }
    }

    fn limit_updates(&mut self) -> Vec<Value> {
        let Some(conn) = self.conn.as_mut() else {
            return Vec::new();
        };
        let failed = conn.read_some().is_err();
        // the notifications that arrived are kept even when the connection has ended after them (T-107)
        let updates = std::mem::take(&mut conn.limit_updates);
        if failed {
            self.conn = None;
        }
        updates
    }

    fn reading(&mut self, thread: &str) -> Option<Reading> {
        if self.conn.is_none() {
            self.conn = Conn::open(&self.path).ok();
        }
        let conn = self.conn.as_mut()?;
        match conn.request(
            "thread/read",
            json!({"threadId": thread, "includeTurns": false}),
        ) {
            // an answer with a result: the thread can be read, and its model and effort are in it
            Ok(msg) => msg.get("result").and_then(reading_from),
            // the connection broke: drop it, the next check connects again
            Err(_) => {
                self.conn = None;
                None
            }
        }
    }
}

// ---------- delivery (T-67): queue with timeout-based retry, without reading thread history ----------
/// Everything the bridge asks of Codex: reachability and reading (through the app-server, read-only),
/// and the version and `codex queue` (through the `codex` command). A fake implements it in tests.
pub trait Codex: CodexLink {
    /// The Codex version, as `codex --version` says it.
    fn version(&mut self) -> Result<String, String>;
    /// Whether this version has `codex queue` (checked at startup).
    fn has_queue(&mut self) -> bool;
    /// `codex queue --thread <id> --message <text>`, with `--resume` when asked (a best effort: its
    /// warning does not fail the command). Exit status 0 is only "accepted", never "delivered".
    fn queue(&mut self, thread: &str, text: &str, resume: bool) -> Result<(), String>;
    /// A bounded activity signal from the end of the thread rollout; thread content is never loaded.
    fn activity(&mut self, thread: &str) -> Result<crate::codex_activity::Activity, String>;
    /// The latest cumulative token snapshot from this thread's rollout, when it is readable.
    fn token_usage(&mut self, _thread: &str) -> Option<crate::codex_usage::TokenCounts> {
        None
    }
}

/// `DRTASKS_CODEX_BIN`, else `codex` on PATH.
pub fn codex_bin() -> String {
    std::env::var("DRTASKS_CODEX_BIN")
        .ok()
        .filter(|b| !b.trim().is_empty())
        .unwrap_or_else(|| "codex".to_string())
}

/// The `codex` command. Arguments go to the program as a list, never through a shell.
pub struct CodexCli {
    pub bin: String,
}

impl CodexCli {
    fn run(&self, args: &[&str]) -> Result<std::process::Output, String> {
        let mut cmd = std::process::Command::new(&self.bin);
        cmd.args(args).stdin(std::process::Stdio::null());
        crate::launch::output(&mut cmd).map_err(|e| format!("cannot run {}: {e}", self.bin))
    }

    pub fn version(&self) -> Result<String, String> {
        let out = self.run(&["--version"])?;
        if !out.status.success() {
            return Err(format!(
                "{} --version failed: {}",
                self.bin,
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    pub fn has_queue(&self) -> bool {
        self.run(&["queue", "--help"])
            .map(|o| o.status.success())
            .unwrap_or(false)
    }

    pub fn queue(&self, thread: &str, text: &str, resume: bool) -> Result<(), String> {
        let mut args = vec!["queue", "--thread", thread, "--message", text];
        if resume {
            args.push("--resume");
        }
        let out = self.run(&args)?;
        if out.status.success() {
            Ok(())
        } else {
            Err(format!(
                "codex queue refused: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ))
        }
    }
}

impl AppServerLink {
}

/// The real Codex: the app-server for reading and reachability, the `codex` command for queueing.
pub struct RealCodex {
    pub link: AppServerLink,
    pub cli: CodexCli,
    pub usage_readers: std::collections::HashMap<String, crate::codex_usage::Reader>,
}

impl CodexLink for RealCodex {
    fn reachable(&mut self, thread: &str) -> bool {
        self.link.reachable(thread)
    }

    fn reading(&mut self, thread: &str) -> Option<Reading> {
        self.link.reading(thread)
    }

    fn read_limits(&mut self) -> Option<Value> {
        self.link.read_limits()
    }

    fn limit_updates(&mut self) -> Vec<Value> {
        self.link.limit_updates()
    }
}

impl Codex for RealCodex {
    fn version(&mut self) -> Result<String, String> {
        self.cli.version()
    }
    fn has_queue(&mut self) -> bool {
        self.cli.has_queue()
    }
    fn queue(&mut self, thread: &str, text: &str, resume: bool) -> Result<(), String> {
        self.cli.queue(thread, text, resume)
    }
    fn activity(&mut self, thread: &str) -> Result<crate::codex_activity::Activity, String> {
        let home = crate::codex_usage::codex_home_from(
            std::env::var("CODEX_HOME").ok().as_deref(),
            std::env::var("HOME").ok().as_deref(),
        ).ok_or_else(|| "CODEX_HOME and HOME are unset".to_string())?;
        crate::codex_activity::read_activity(thread, &home)
    }

    fn token_usage(&mut self, thread: &str) -> Option<crate::codex_usage::TokenCounts> {
        if !self.usage_readers.contains_key(thread) {
            let home = crate::codex_usage::codex_home_from(
                std::env::var("CODEX_HOME").ok().as_deref(),
                std::env::var("HOME").ok().as_deref(),
            )?;
            self.usage_readers.insert(thread.to_string(), crate::codex_usage::Reader::new(thread, home));
        }
        self.usage_readers.get_mut(thread)?.read()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fork_metadata_reads_the_real_rollout_header_and_distinguishes_subagents() {
        let root = std::env::temp_dir().join(format!(
            "drtasks-codex-header-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let day = root.join("sessions/2026/11/22");
        std::fs::create_dir_all(&day).unwrap();
        let user_thread = "child-user-thread";
        let user_header = r#"{"timestamp":"2026-11-22T00:00:00Z","type":"session_meta","payload":{"id":"child-user-thread","forked_from_id":"parent-thread","source":"exec","thread_source":"user","parent_thread_id":null}}"#;
        std::fs::write(
            day.join(format!("rollout-2026-11-22T000000-{user_thread}.jsonl")),
            format!("{user_header}\n{{\"type\":\"event\"}}\n"),
        )
        .unwrap();
        assert_eq!(
            fork_metadata_from_thread(user_thread, &root),
            Some(ForkMetadata {
                forked_from_id: Some("parent-thread".into()),
                subagent: false
            })
        );

        let subagent = "child-subagent-thread";
        let subagent_header = r#"{"timestamp":"2026-11-22T00:00:00Z","type":"session_meta","payload":{"id":"child-subagent-thread","forked_from_id":"parent-thread","source":"subagent","thread_source":"subagent","parent_thread_id":"parent-thread"}}"#;
        std::fs::write(
            day.join(format!("rollout-2026-11-22T000001-{subagent}.jsonl")),
            format!("{subagent_header}\n"),
        )
        .unwrap();
        assert_eq!(
            fork_metadata_from_thread(subagent, &root),
            Some(ForkMetadata {
                forked_from_id: Some("parent-thread".into()),
                subagent: true
            })
        );
        assert_eq!(fork_metadata_from_thread("unknown-thread", &root), None);
        let _ = std::fs::remove_dir_all(root);
    }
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

    /// An unmasked text frame as a server sends it: the length in one byte up to 125, else in 2 or 8 more.
    fn server_frame(body: &[u8]) -> Vec<u8> {
        let mut frame = vec![0x80 | OP_TEXT];
        match body.len() {
            n if n < 126 => frame.push(n as u8),
            n if n <= 0xffff => {
                frame.push(126);
                frame.extend((n as u16).to_be_bytes());
            }
            n => {
                frame.push(127);
                frame.extend((n as u64).to_be_bytes());
            }
        }
        frame.extend_from_slice(body);
        frame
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
                        let Some(id) = req.get("id").cloned() else {
                            continue;
                        };
                        let reply = match req["method"].as_str().unwrap() {
                            "initialize" => json!({"id": id, "result": {"userAgent": "fake"}}),
                            "thread/read" if req["params"]["threadId"] == "good" => {
                                json!({"id": id, "result": {"thread": {"id": "good", "model": "m-good", "reasoningEffort": "high"}}})
                            }
                            "account/rateLimits/read" => {
                                json!({"id": id, "result": {"accountId": "acc-1", "rateLimits": {"primary": {"usedPercent": 40, "windowDurationMins": 300, "resetsAt": 1795000000}, "secondary": {"usedPercent": 12, "windowDurationMins": 10080, "resetsAt": null}}}})
                            }
                            _ => {
                                json!({"id": id, "error": {"code": -32600, "message": "thread not loaded"}})
                            }
                        };
                        // an unmasked text frame, as a server sends it
                        let body = reply.to_string().into_bytes();
                        s.write_all(&server_frame(&body)).unwrap();
                        if req["method"] == "account/rateLimits/read" {
                            // then a notification that the limits changed, as the server sends it (extended length)
                            let body = json!({"method": "account/rateLimits/updated", "params": {"rateLimits": {"primary": {"usedPercent": 41, "windowDurationMins": 300, "resetsAt": 1795000000}}}}).to_string().into_bytes();
                            s.write_all(&server_frame(&body)).unwrap();
                        }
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
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "drtasks-codex-{tag}-{}-{nanos}.sock",
            std::process::id()
        ))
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
        assert!(
            !link.reachable("good"),
            "the server closed the connection: not reachable"
        );
        assert!(
            link.reachable("good"),
            "the next check connects again and is reachable"
        );
        server.join().unwrap();
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn the_thread_of_a_tool_call_is_read_from_the_codex_meta() {
        let tid = "01a1fc17-044d-73f0-ad1e-491c5f6677ce";
        // as Codex 0.166 sends it (T-113): both places carry the id
        let call = json!({"name": "drtasks_register", "_meta": {"callId": "x", "threadId": tid, "x-codex-turn-metadata": {"thread_id": "other"}}});
        assert_eq!(thread_in_call(&call).as_deref(), Some(tid), "threadId wins");
        let only_turn = json!({"_meta": {"x-codex-turn-metadata": {"thread_id": tid}}});
        assert_eq!(thread_in_call(&only_turn).as_deref(), Some(tid));
        // a client that is not Codex sends no thread: none, and blank is none
        assert_eq!(
            thread_in_call(&json!({"name": "drtasks_register", "arguments": {}})),
            None
        );
        assert_eq!(
            thread_in_call(&json!({"_meta": {"progressToken": 1}})),
            None
        );
        assert_eq!(thread_in_call(&json!({"_meta": {"threadId": "  "}})), None);
        assert_eq!(thread_in_call(&json!({"_meta": {"threadId": 7}})), None);
    }

    #[test]
    fn a_registering_session_takes_its_thread_from_the_flag_then_the_call_then_the_environment() {
        assert_eq!(
            thread_for_register(Some("flag"), Some("call"), Some("env")).as_deref(),
            Some("flag"),
            "an explicit thread wins"
        );
        assert_eq!(
            thread_for_register(None, Some("call"), Some("env")).as_deref(),
            Some("call")
        );
        assert_eq!(
            thread_for_register(None, None, Some(" env ")).as_deref(),
            Some("env"),
            "trimmed"
        );
        assert_eq!(
            thread_for_register(Some("  "), None, Some("env")).as_deref(),
            Some("env"),
            "a blank flag is not given"
        );
        assert_eq!(
            thread_for_register(None, None, None),
            None,
            "a Claude session has no thread"
        );
        assert_eq!(thread_for_register(None, Some(""), Some("")), None);
    }

    #[test]
    fn the_reading_is_the_model_and_the_effort_of_the_thread_and_unknown_stays_unknown() {
        let r = reading_from(
            &json!({"thread": {"id": "fake-thread", "model": " m1 ", "reasoningEffort": "high", "status": {"type": "notLoaded"}}}),
        )
        .unwrap();
        assert_eq!(
            r,
            Reading {
                model: Some("m1".into()),
                effort: Some("high".into())
            }
        );
        // null or empty values are unknown, and a thread without the fields is still readable
        let r = reading_from(&json!({"thread": {"id": "t", "model": null, "reasoningEffort": ""}}))
            .unwrap();
        assert_eq!(r, Reading::default());
        // an answer without a thread is not a reading
        assert!(reading_from(&json!({"other": 1})).is_none());
    }

    #[test]
    fn the_link_returns_the_model_and_effort_the_app_server_reports() {
        let path = socket_in_tmp("reading");
        let listener = UnixListener::bind(&path).unwrap();
        let server = fake_server(listener, vec![2]);
        let mut link = AppServerLink::new(path.clone());
        assert_eq!(
            link.reading("good"),
            Some(Reading {
                model: Some("m-good".into()),
                effort: Some("high".into())
            })
        );
        drop(link);
        server.join().unwrap();
        let _ = std::fs::remove_file(&path);
    }

    /// A notification that arrived with an answer, followed by the end of the connection, is still taken: the end
    /// is reported after the frames before it (T-107). Deterministic: the frame is already in the buffer and the
    /// peer has gone, so the next read is the end.
    #[test]
    fn a_notification_before_the_end_of_the_connection_is_taken_and_the_ended_connection_dropped() {
        let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        drop(theirs);
        let mut conn = Conn {
            stream: ours,
            buf: Vec::new(),
            next_id: 1,
            limit_updates: Vec::new(),
        };
        let note = json!({"method": LIMITS_UPDATED, "params": {"rateLimits": {"primary": {"usedPercent": 41}}}});
        conn.buf.extend(server_frame(note.to_string().as_bytes()));
        let mut link = AppServerLink {
            path: PathBuf::new(),
            conn: Some(conn),
        };
        let updates = link.limit_updates();
        assert_eq!(updates.len(), 1, "the notification before the end is taken");
        assert_eq!(updates[0]["primary"]["usedPercent"], 41);
        assert!(link.conn.is_none(), "the ended connection is dropped");
    }

    /// The account limits come from the read, and the notification that follows it is taken within a deadline
    /// (5 s): a test never waits longer than that, whatever the server does.
    #[test]
    fn the_link_reads_the_account_limits_and_then_takes_the_notification() {
        let path = socket_in_tmp("limits");
        let listener = UnixListener::bind(&path).unwrap();
        let server = fake_server(listener, vec![2]); // initialize, then the limits read
        let mut link = AppServerLink::new(path.clone());
        let read = link.read_limits().expect("the account limits");
        assert_eq!(read["accountId"], "acc-1");
        assert_eq!(read["rateLimits"]["primary"]["usedPercent"], 40);
        assert_eq!(read["rateLimits"]["primary"]["windowDurationMins"], 300);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut updates = Vec::new();
        while updates.is_empty() && std::time::Instant::now() < deadline {
            updates = link.limit_updates();
            if updates.is_empty() {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        assert_eq!(
            updates.len(),
            1,
            "the notification arrives before the deadline"
        );
        assert_eq!(updates[0]["primary"]["usedPercent"], 41);
        drop(link);
        server.join().unwrap();
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn no_socket_means_not_reachable() {
        let path = socket_in_tmp("missing");
        let mut link = AppServerLink::new(path);
        assert!(!link.reachable("good"));
    }

    // ---------- the `codex` command (T-67) ----------

    /// A `codex` stand-in that records its arguments, one per line, in `args.txt` next to it, and
    /// answers `--version`, `queue --help` and `queue` (with the given exit status).
    fn fake_codex(tag: &str, queue_exit: i32) -> (PathBuf, PathBuf) {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "drtasks-fake-codex-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let args = dir.join("args.txt");
        let script = dir.join("codex");
        let body = r#"#!/bin/sh
printf '%s\n' "$@" > "ARGS_FILE"
case "$1" in
  --version) echo "codex-cli 0.166.0"; exit 0 ;;
  queue)
    if [ "$2" = "--help" ]; then exit 0; fi
    echo "Queued message for thread." >&2
    exit QUEUE_EXIT ;;
  *) exit 2 ;;
esac
"#
        .replace("ARGS_FILE", &args.display().to_string())
        .replace("QUEUE_EXIT", &queue_exit.to_string());
        crate::launch::write_script(&script, &body).unwrap();
        (script, args)
    }

    #[test]
    fn a_message_is_queued_with_the_thread_and_its_text_as_one_argument_and_resume_only_when_asked()
    {
        let (script, args) = fake_codex("queue", 0);
        let cli = CodexCli {
            bin: script.display().to_string(),
        };
        let text = "[drtasks delivery d1]\nTASK T-1 (dev, p1): it's \"quoted\" $HOME; rm -rf";
        cli.queue("thr-1", text, false).unwrap();
        let recorded = std::fs::read_to_string(&args).unwrap();
        let lines: Vec<&str> = recorded.lines().collect();
        assert_eq!(
            &lines[..4],
            ["queue", "--thread", "thr-1", "--message"],
            "{recorded:?}"
        );
        // the text is one argument: its newline is kept and nothing is expanded
        assert_eq!(lines[4], "[drtasks delivery d1]");
        assert_eq!(
            lines[5],
            "TASK T-1 (dev, p1): it's \"quoted\" $HOME; rm -rf"
        );
        assert!(
            !recorded.contains("--resume"),
            "no --resume the first time: {recorded:?}"
        );

        cli.queue("thr-1", "again", true).unwrap();
        assert!(
            std::fs::read_to_string(&args).unwrap().contains("--resume"),
            "the retry asks for --resume"
        );
    }

    #[test]
    fn a_refused_queue_is_an_error_with_its_words_and_the_version_and_the_queue_command_are_checked()
     {
        let (script, _) = fake_codex("refused", 3);
        let cli = CodexCli {
            bin: script.display().to_string(),
        };
        let err = cli.queue("thr-1", "x", false).unwrap_err();
        assert!(
            err.contains("codex queue refused") && err.contains("Queued message"),
            "{err}"
        );
        assert_eq!(cli.version().unwrap(), "codex-cli 0.166.0");
        assert!(cli.has_queue());
        let missing = CodexCli {
            bin: "/nonexistent/codex".into(),
        };
        assert!(!missing.has_queue());
        assert!(missing.version().unwrap_err().contains("cannot run"));
    }
}
