//! The Milestone HTTP client: `/me`, push, the device code and the team's skills. The only file
//! that knows URLs. Every request has a 10 s timeout (60 s for the skills themselves); any HTTP status comes back as a [`Response`] (errors are
//! only for requests that got no answer).

use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::time::Duration;

const ME: &str = "/api/agent-usage/me";
const PUSH: &str = "/api/agent-usage";
const HEALTH: &str = "/api/agent-usage/health";
const DEVICE: &str = "/api/agent-usage/device";
const DEVICE_TOKEN: &str = "/api/agent-usage/device/token";
const SKILLS: &str = "/api/librarian/skills";
const SKILLS_BUNDLE: &str = "/api/librarian/skills/bundle";
pub const TIMEOUT: Duration = Duration::from_secs(10);
/// A health report runs while the session waits to start.
const HEALTH_TIMEOUT: Duration = Duration::from_secs(5);
/// The skills are a few megabytes.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(60);
const DOWNLOAD_LIMIT: u64 = 50 * 1024 * 1024;

/// An answer from Milestone: its status and JSON body (`null` when the body is not JSON).
#[derive(Debug, Clone)]
pub struct Response {
    pub status: u16,
    pub body: Value,
}

impl Response {
    pub fn ok(&self) -> bool {
        self.status == 200
    }

    /// The body's `error`, or the status.
    pub fn error_message(&self) -> String {
        match self.body.get("error").and_then(Value::as_str) {
            Some(e) => format!("{e} (HTTP {})", self.status),
            None => format!("HTTP {}", self.status),
        }
    }
}

pub struct Client {
    base: String,
    agent: ureq::Agent,
}

impl Client {
    pub fn new(base: &str) -> Self {
        let agent: ureq::Agent = crate::http::config()
            .timeout_global(Some(TIMEOUT))
            .http_status_as_error(false)
            .build()
            .into();
        Self { base: base.trim_end_matches('/').to_string(), agent }
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    fn read(&self, result: Result<ureq::http::Response<ureq::Body>, ureq::Error>, what: &str) -> Result<Response> {
        let mut resp = result.with_context(|| format!("Could not reach Milestone at {} ({what})", self.base))?;
        let status = resp.status().as_u16();
        let text = resp.body_mut().read_to_string().unwrap_or_default();
        let body = serde_json::from_str(&text).unwrap_or(Value::Null);
        Ok(Response { status, body })
    }

    /// `GET /api/agent-usage/me`: who the token belongs to.
    pub fn me(&self, token: &str) -> Result<Response> {
        let r = self.agent.get(&self.url(ME)).header("Authorization", &format!("Bearer {token}")).call();
        self.read(r, "GET /me")
    }

    /// `POST /api/agent-usage` with a payload already serialized.
    pub fn push(&self, token: &str, body: &str) -> Result<Response> {
        let r = self
            .agent
            .post(&self.url(PUSH))
            .header("Authorization", &format!("Bearer {token}"))
            .header("Content-Type", "application/json")
            .send(body);
        self.read(r, "push")
    }

    /// `POST /api/agent-usage/health`: how a cloud session started.
    pub fn health(&self, token: &str, body: &str) -> Result<Response> {
        let r = self
            .agent
            .post(&self.url(HEALTH))
            .config()
            .timeout_global(Some(HEALTH_TIMEOUT))
            .build()
            .header("Authorization", &format!("Bearer {token}"))
            .header("Content-Type", "application/json")
            .send(body);
        self.read(r, "health")
    }

    /// `GET /api/librarian/skills`: which version of the team's skills Milestone has.
    pub fn skills_version(&self, token: &str) -> Result<Response> {
        let r = self.agent.get(&self.url(SKILLS)).header("Authorization", &format!("Bearer {token}")).call();
        self.read(r, "skills")
    }

    /// `GET /api/librarian/skills/bundle`: the skills, or the answer when it is not 200.
    pub fn skills_bundle(&self, token: &str) -> Result<std::result::Result<Vec<u8>, Response>> {
        let r = self
            .agent
            .get(&self.url(SKILLS_BUNDLE))
            .config()
            .timeout_global(Some(DOWNLOAD_TIMEOUT))
            .build()
            .header("Authorization", &format!("Bearer {token}"))
            .call();
        match r {
            Ok(mut resp) if resp.status().as_u16() == 200 => resp
                .body_mut()
                .with_config()
                .limit(DOWNLOAD_LIMIT)
                .read_to_vec()
                .map(Ok)
                .with_context(|| format!("The skills download from Milestone at {} stopped", self.base)),
            other => self.read(other, "skills").map(Err),
        }
    }

    /// `POST /api/agent-usage/device`: start a device-code approval. The key reads the team's
    /// skills too; a Milestone from before that ignores `scope`.
    pub fn device_start(&self, name: &str) -> Result<Response> {
        let body = json!({ "v": 1, "name": name, "scope": "librarian" }).to_string();
        let r = self.agent.post(&self.url(DEVICE)).header("Content-Type", "application/json").send(&body);
        self.read(r, "device code")
    }

    /// `POST /api/agent-usage/device/token`: has the code been approved?
    pub fn device_poll(&self, device_code: &str) -> Result<Response> {
        let body = json!({ "device_code": device_code }).to_string();
        let r = self.agent.post(&self.url(DEVICE_TOKEN)).header("Content-Type", "application/json").send(&body);
        self.read(r, "device code")
    }
}
