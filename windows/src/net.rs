//! HTTP with the Windows TLS stack, and the errors the sources report.

use std::sync::OnceLock;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq)]
pub enum FetchError {
    /// No GitHub token: neither a saved one nor a `gh` login in Windows or WSL.
    NoGitHubToken,
    Unauthorized(&'static str),
    Http(u16),
    Offline,
    Timeout,
    Decoding(String),
    GraphQL(Vec<String>),
    Other(String),
}

impl FetchError {
    /// Short user-facing text, shown next to a section.
    pub fn message(&self) -> String {
        match self {
            FetchError::NoGitHubToken => {
                "No GitHub login — run “gh auth login” (Windows or WSL) or add a token in Settings".into()
            }
            FetchError::Unauthorized(what) => format!("{what} rejected"),
            FetchError::Http(code) => format!("HTTP {code}"),
            FetchError::Offline => "Offline".into(),
            FetchError::Timeout => "Request timed out".into(),
            FetchError::Decoding(_) => "Unexpected response".into(),
            FetchError::GraphQL(messages) => {
                messages.first().cloned().unwrap_or_else(|| "GitHub returned an error".into())
            }
            FetchError::Other(text) => text.clone(),
        }
    }
}

fn agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        let tls = ureq::tls::TlsConfig::builder().provider(ureq::tls::TlsProvider::NativeTls).build();
        ureq::Agent::config_builder()
            .tls_config(tls)
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(30)))
            .user_agent("DevPulse-Windows")
            .build()
            .into()
    })
}

fn transport_error(error: ureq::Error) -> FetchError {
    match error {
        ureq::Error::Timeout(_) => FetchError::Timeout,
        ureq::Error::HostNotFound | ureq::Error::ConnectionFailed => FetchError::Offline,
        ureq::Error::Io(e) => match e.kind() {
            std::io::ErrorKind::TimedOut => FetchError::Timeout,
            std::io::ErrorKind::ConnectionRefused
            | std::io::ErrorKind::ConnectionReset
            | std::io::ErrorKind::ConnectionAborted
            | std::io::ErrorKind::NotConnected => FetchError::Offline,
            _ => FetchError::Other(e.to_string()),
        },
        other => FetchError::Other(other.to_string()),
    }
}

/// Sends a request; returns the status and the body text.
pub fn send(method: &str, url: &str, headers: &[(&str, &str)], body: Option<&str>) -> Result<(u16, String), FetchError> {
    let agent = agent();
    let result = match method {
        "POST" => {
            let mut request = agent.post(url);
            for (k, v) in headers {
                request = request.header(*k, *v);
            }
            request.send(body.unwrap_or(""))
        }
        _ => {
            let mut request = agent.get(url);
            for (k, v) in headers {
                request = request.header(*k, *v);
            }
            request.call()
        }
    };
    let mut response = result.map_err(transport_error)?;
    let status = response.status().as_u16();
    let text = response.body_mut().read_to_string().map_err(transport_error)?;
    Ok((status, text))
}

/// Percent-encodes a query value.
pub fn encode(value: &str) -> String {
    let mut out = String::new();
    for b in value.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}
