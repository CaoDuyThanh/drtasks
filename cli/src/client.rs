//! Blocking HTTP client for the drtasks server (ureq, plain http, JSON).

use crate::config::Config;
use serde_json::Value;
use std::fmt;
use std::time::Duration;

#[derive(Debug)]
pub enum Error {
    /// Could not connect, or the connection broke or timed out.
    Unreachable(String),
    /// The server answered with an error status; `message` is its `{"error": ...}` text.
    Api { status: u16, message: String },
    /// Anything else (for example an answer that is not JSON).
    Other(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Unreachable(m) => write!(f, "server unreachable: {m}"),
            Error::Api { message, .. } => write!(f, "{message}"),
            Error::Other(m) => write!(f, "{m}"),
        }
    }
}

pub struct Client {
    agent: ureq::Agent,
    wait_agent: ureq::Agent,
    hold_agent: ureq::Agent,
    url: String,
    token: String,
}

impl Client {
    pub fn new(cfg: &Config, wait_timeout: Duration) -> Client {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(5))
            .timeout(Duration::from_secs(30))
            .build();
        let wait_agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(5))
            .timeout(wait_timeout)
            .build();
        // a hold is a heartbeat that may stay open for hours; the server ends it by itself
        let hold_agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(5))
            .timeout(Duration::from_secs(25 * 3600))
            .build();
        Client {
            agent,
            wait_agent,
            hold_agent,
            url: cfg.url.clone(),
            token: cfg.token.clone(),
        }
    }

    fn send(
        &self,
        agent: &ureq::Agent,
        method: &str,
        path: &str,
        query: &[(&str, &str)],
        body: Option<Value>,
    ) -> Result<Value, Error> {
        let mut req = agent
            .request(method, &format!("{}{}", self.url, path))
            .set("Authorization", &format!("Bearer {}", self.token));
        for (k, v) in query {
            req = req.query(k, v);
        }
        let result = match body {
            Some(b) => req.send_json(b),
            None => req.call(),
        };
        self.finish(result)
    }

    fn finish(&self, result: Result<ureq::Response, ureq::Error>) -> Result<Value, Error> {
        match result {
            Ok(resp) => resp
                .into_json::<Value>()
                .map_err(|e| Error::Other(format!("unreadable answer from server: {e}"))),
            Err(ureq::Error::Status(status, resp)) => {
                let text = resp.into_string().unwrap_or_default();
                let message = serde_json::from_str::<Value>(&text)
                    .ok()
                    .and_then(|v| v["error"].as_str().map(str::to_string))
                    .unwrap_or_else(|| {
                        if text.trim().is_empty() {
                            format!("server answered HTTP {status}")
                        } else {
                            text.trim().to_string()
                        }
                    });
                Err(Error::Api { status, message })
            }
            Err(ureq::Error::Transport(t)) => Err(Error::Unreachable(t.to_string())),
        }
    }

    pub fn get(&self, path: &str, query: &[(&str, &str)]) -> Result<Value, Error> {
        self.send(&self.agent, "GET", path, query, None)
    }

    /// The address of the server, for the download address of a file.
    pub fn base_url(&self) -> &str {
        &self.url
    }

    /// Send raw bytes as the request body (a file to attach).
    pub fn post_bytes(&self, path: &str, query: &[(&str, &str)], body: &[u8]) -> Result<Value, Error> {
        let mut req = self
            .agent
            .post(&format!("{}{}", self.url, path))
            .set("Authorization", &format!("Bearer {}", self.token))
            .set("Content-Type", "application/octet-stream");
        for (k, v) in query {
            req = req.query(k, v);
        }
        self.finish(req.send_bytes(body))
    }

    pub fn delete(&self, path: &str, query: &[(&str, &str)]) -> Result<Value, Error> {
        self.send(&self.agent, "DELETE", path, query, None)
    }

    pub fn post(&self, path: &str, body: Value) -> Result<Value, Error> {
        self.send(&self.agent, "POST", path, &[], Some(body))
    }

    /// One POST that gives up after `secs` seconds in all (the hook must never keep Claude waiting).
    pub fn post_within(&self, path: &str, body: Value, secs: u64) -> Result<Value, Error> {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(secs))
            .timeout(Duration::from_secs(secs))
            .build();
        self.send(&agent, "POST", path, &[], Some(body))
    }

    pub fn patch(&self, path: &str, body: Value) -> Result<Value, Error> {
        self.send(&self.agent, "PATCH", path, &[], Some(body))
    }

    /// The heartbeat of a session that works an item; answers when the hold ends.
    pub fn hold(&self, name: &str, task: &str, key: Option<&str>, model: Option<&str>) -> Result<Value, Error> {
        let mut query = vec![("name", name), ("task", task)];
        if let Some(k) = key {
            query.push(("session_key", k));
        }
        if let Some(m) = model {
            query.push(("model", m));
        }
        self.send(&self.hold_agent, "GET", "/api/hold", &query, None)
    }

    /// The long poll. Uses the long timeout (server wait + 60 s). `secs` asks for a window shorter than
    /// the server's (an older server ignores it).
    pub fn wait(&self, name: &str, key: Option<&str>, secs: Option<u64>, model: Option<&str>) -> Result<Value, Error> {
        let secs_text = secs.map(|n| n.to_string());
        let mut query = vec![("name", name)];
        if let Some(k) = key {
            query.push(("session_key", k));
        }
        if let Some(n) = secs_text.as_deref() {
            query.push(("secs", n));
        }
        if let Some(m) = model {
            query.push(("model", m));
        }
        self.send(&self.wait_agent, "GET", "/api/wait", &query, None)
    }
}
