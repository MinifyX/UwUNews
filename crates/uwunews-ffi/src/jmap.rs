//! The UwUMail server over JMAP: the session and method calls with the app password, nothing
//! else. Only `urn:uwumail:jmap:news` is used (UwUMail-Server `docs/news.md`).

use crate::{NewsError, Result};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

pub const NEWS: &str = "urn:uwumail:jmap:news";
const CORE: &str = "urn:ietf:params:jmap:core";
/// JMAP answers of the size this app asks for; anything bigger is not one.
const MAX_ANSWER: u64 = 32 * 1024 * 1024;

/// One HTTP client for everything: TLS with the built-in roots, no redirects followed (the
/// password and the sign-in codes go to the server's own address only), no cookies.
pub fn http() -> Result<reqwest::blocking::Client> {
    let roots: rustls::RootCertStore = webpki_roots::TLS_SERVER_ROOTS.iter().cloned().collect();
    let tls = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|e| network(e.to_string()))?
    .with_root_certificates(roots)
    .with_no_client_auth();
    reqwest::blocking::Client::builder()
        .tls_backend_preconfigured(tls)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(60))
        .connect_timeout(Duration::from_secs(15))
        .user_agent(concat!("UwUNews/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| network(e.to_string()))
}

pub fn network(message: impl Into<String>) -> NewsError {
    NewsError::Network {
        message: message.into(),
    }
}

pub fn server(message: impl Into<String>) -> NewsError {
    NewsError::Server {
        message: message.into(),
    }
}

/// Reads an answer up to `MAX_ANSWER`, as JSON.
pub fn read_json(response: reqwest::blocking::Response) -> Result<Value> {
    use std::io::Read;
    let status = response.status();
    if status == 401 || status == 403 {
        return Err(NewsError::SignedOut {
            message: "Der UwUMail-Server nimmt das App-Passwort nicht mehr an.".into(),
        });
    }
    if !status.is_success() {
        return Err(server(format!("HTTP {status}")));
    }
    let mut body = Vec::new();
    response
        .take(MAX_ANSWER + 1)
        .read_to_end(&mut body)
        .map_err(|e| network(e.to_string()))?;
    if body.len() as u64 > MAX_ANSWER {
        return Err(server("Die Antwort des Servers ist zu groß."));
    }
    serde_json::from_slice(&body).map_err(|_| server("Die Antwort des Servers ist nicht lesbar."))
}

/// What the session says, as far as this app needs it.
#[derive(Debug, Clone)]
pub struct Session {
    pub api_url: String,
    pub upload_url: String,
    pub download_url: String,
    /// The account with News, when the server has it switched on.
    pub account_id: Option<String>,
}

pub struct Client {
    pub http: reqwest::blocking::Client,
    pub username: String,
    pub password: String,
}

impl Client {
    fn get(&self, url: &str) -> Result<reqwest::blocking::Response> {
        self.http
            .get(url)
            .basic_auth(&self.username, Some(&self.password))
            .send()
            .map_err(|e| network(e.to_string()))
    }

    pub fn session(&self, url: &str) -> Result<Session> {
        let value = read_json(self.get(url)?)?;
        let text = |key: &str| {
            value
                .get(key)
                .and_then(Value::as_str)
                .map(String::from)
                .ok_or_else(|| server(format!("Der Session fehlt {key}.")))
        };
        let account_id = value
            .pointer("/primaryAccounts")
            .and_then(|p| p.get(NEWS))
            .and_then(Value::as_str)
            .filter(|_| {
                value
                    .pointer("/capabilities")
                    .and_then(|c| c.get(NEWS))
                    .is_some()
            })
            .map(String::from);
        Ok(Session {
            api_url: same_origin(url, &text("apiUrl")?)?,
            upload_url: same_origin(url, &text("uploadUrl")?)?,
            download_url: same_origin(url, &text("downloadUrl")?)?,
            account_id,
        })
    }

    /// Sends method calls and hands back their answers in order. A method's error becomes the
    /// call's error.
    pub fn call(&self, session: &Session, calls: Vec<Value>) -> Result<Vec<Value>> {
        let body = json!({ "using": [CORE, NEWS], "methodCalls": calls });
        let response = self
            .http
            .post(&session.api_url)
            .basic_auth(&self.username, Some(&self.password))
            .header("Content-Type", "application/json")
            .body(body.to_string())
            .send()
            .map_err(|e| network(e.to_string()))?;
        let value = read_json(response)?;
        let answers = value
            .get("methodResponses")
            .and_then(Value::as_array)
            .ok_or_else(|| server("Der Server hat keine Antworten geschickt."))?;
        answers
            .iter()
            .map(|answer| {
                let name = answer.get(0).and_then(Value::as_str).unwrap_or_default();
                let args = answer.get(1).cloned().unwrap_or(Value::Null);
                if name == "error" {
                    let kind = args.get("type").and_then(Value::as_str).unwrap_or("error");
                    return Err(method_error(kind, &args));
                }
                Ok(args)
            })
            .collect()
    }

    pub fn upload(&self, session: &Session, account: &str, data: Vec<u8>) -> Result<String> {
        let url = session.upload_url.replace("{accountId}", account);
        let response = self
            .http
            .post(url)
            .basic_auth(&self.username, Some(&self.password))
            .header("Content-Type", "text/x-opml")
            .body(data)
            .send()
            .map_err(|e| network(e.to_string()))?;
        read_json(response)?
            .get("blobId")
            .and_then(Value::as_str)
            .map(String::from)
            .ok_or_else(|| server("Der Upload hat keine blobId."))
    }

    pub fn download(&self, session: &Session, account: &str, blob: &str) -> Result<Vec<u8>> {
        use std::io::Read;
        let url = session
            .download_url
            .replace("{accountId}", account)
            .replace("{blobId}", blob)
            .replace("{name}", "UwUNews.opml")
            .replace("{type}", "text%2Fx-opml");
        let response = self.get(&url)?;
        if !response.status().is_success() {
            return Err(server(format!("HTTP {}", response.status())));
        }
        let mut body = Vec::new();
        response
            .take(MAX_ANSWER)
            .read_to_end(&mut body)
            .map_err(|e| network(e.to_string()))?;
        Ok(body)
    }
}

pub fn method_error(kind: &str, args: &Value) -> NewsError {
    let description = args
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or_default();
    match kind {
        "accountNotSupportedByMethod" | "unknownCapability" => NewsError::NotEnabled,
        "feedNotFound" => NewsError::NotAFeed {
            message: description.into(),
        },
        "alreadyExists" => NewsError::Invalid {
            message: "Diese Quelle hast du schon.".into(),
        },
        "overQuota" => NewsError::Invalid {
            message: "Mehr Quellen oder Sammlungen lässt der Server nicht zu.".into(),
        },
        _ if description.is_empty() => server(kind),
        _ => server(format!("{kind}: {description}")),
    }
}

/// The error of a `/set` call for one object, if it has one.
pub fn set_error(answer: &Value, field: &str, id: &str) -> Option<NewsError> {
    let error = answer.get(field)?.get(id)?;
    let kind = error.get("type").and_then(Value::as_str).unwrap_or("error");
    Some(method_error(kind, error))
}

/// `path` made absolute against the session URL `base`, accepted only on the same origin: the
/// app password goes with every request to it. The account's server is https (sign-in checks
/// that), so this also keeps it off plain http; only the Rust tests connect over http.
fn same_origin(base: &str, path: &str) -> Result<String> {
    let url = absolute(base, path);
    let origin = |u: &str| {
        reqwest::Url::parse(u)
            .ok()
            .map(|u| u.origin())
            .filter(|o| o.is_tuple())
    };
    match (origin(base), origin(&url)) {
        (Some(a), Some(b)) if a == b => Ok(url),
        _ => Err(server("Session zeigt auf eine andere Adresse")),
    }
}

/// `path` relative to the server of `base` (a session URL); absolute ones as they are.
pub fn absolute(base: &str, path: &str) -> String {
    if !path.starts_with('/') || path.starts_with("//") {
        return path.to_string();
    }
    match reqwest::Url::parse(base) {
        Ok(url) => format!("{}{path}", url.origin().ascii_serialization()),
        Err(_) => path.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_urls_stay_on_the_session_origin() {
        let base = "https://mail.example.com/jmap/session";
        assert_eq!(
            same_origin(base, "/jmap/api").unwrap(),
            "https://mail.example.com/jmap/api"
        );
        assert!(same_origin(base, "https://mail.example.com/jmap/upload/{accountId}/").is_ok());
        for bad in [
            "http://mail.example.com/jmap/api",
            "https://internal.example.net/jmap/api",
            "https://mail.example.com:8443/jmap/api",
            "//internal.example.net/jmap/api",
            "jmap/api",
        ] {
            assert!(same_origin(base, bad).is_err(), "{bad}");
        }
    }
}
