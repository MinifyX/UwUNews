//! "Mit UwUMail anmelden", the same way the UwUMail client does it (UwUMail-Client
//! `crates/uwumail-core/src/uwumail_login.rs`, UwUMail-Server `docs/oauth.md`): the app registers
//! itself (RFC 7591), signs in through the browser with PKCE and the scope `app-password`, and
//! trades the access token once for an app password. All the app keeps is that app password, which
//! the person sees and revokes under *Sicherheit* in the portal.
//!
//! Metadata, registration, token and app password only ever go to the server's own https origin.

use crate::jmap::{network, read_json};
use crate::{NewsError, Result};
use base64::Engine as _;
use reqwest::Url;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

pub const SCOPE: &str = "app-password";
/// A private-use scheme in reverse-DNS form (RFC 8252 7.1); `ios/project.yml` registers it.
pub const REDIRECT_URI: &str = "app.uwunews:/oauth";
pub const CALLBACK_SCHEME: &str = "app.uwunews";

fn auth(message: impl Into<String>) -> NewsError {
    NewsError::SignIn {
        message: message.into(),
    }
}

/// `https://host[:port]` of what the person typed: a host, an address or an URL.
pub fn origin_of(server: &str) -> Result<String> {
    let server = server.trim().trim_end_matches('/');
    let with_scheme = if server.contains("://") {
        server.to_string()
    } else {
        format!("https://{server}")
    };
    let url = Url::parse(&with_scheme).map_err(|_| auth("Das ist keine Serveradresse."))?;
    if url.scheme() != "https"
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(auth("Der Server muss über https erreichbar sein."));
    }
    Ok(url.origin().ascii_serialization())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoints {
    pub issuer: String,
    pub authorize: String,
    pub token: String,
    pub register: String,
}

/// Checks the server's metadata (RFC 8414): it offers `app-password`, names itself, and keeps
/// every endpoint on its own origin.
pub fn check_metadata(origin: &str, meta: &Value) -> Result<Endpoints> {
    let offers = meta
        .get("scopes_supported")
        .and_then(Value::as_array)
        .is_some_and(|s| s.iter().any(|s| s.as_str() == Some(SCOPE)));
    if !offers {
        return Err(auth(
            "Dieser Server bietet die Anmeldung mit UwUMail nicht an.",
        ));
    }
    let issuer = meta
        .get("issuer")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim_end_matches('/');
    if issuer != origin {
        return Err(auth(
            "Die Anmeldedaten des Servers passen nicht zu seiner Adresse.",
        ));
    }
    let on_origin = |key: &str| {
        meta.get(key)
            .and_then(Value::as_str)
            .and_then(|u| Url::parse(u).ok())
            .filter(|u| u.scheme() == "https" && u.origin().ascii_serialization() == origin)
            .map(String::from)
            .ok_or_else(|| auth("Die Anmeldung zeigt auf einen anderen Server."))
    };
    Ok(Endpoints {
        issuer: issuer.to_string(),
        authorize: on_origin("authorization_endpoint")?,
        token: on_origin("token_endpoint")?,
        register: on_origin("registration_endpoint")?,
    })
}

pub fn random_token(bytes: usize) -> String {
    use rand::RngCore;
    let mut buf = vec![0u8; bytes];
    rand::rngs::OsRng.fill_bytes(&mut buf);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(buf)
}

pub fn pkce_challenge(verifier: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// A sign-in between opening the browser and its answer.
#[derive(Debug, Clone)]
pub struct Pending {
    pub endpoints: Endpoints,
    pub client_id: String,
    pub verifier: String,
    pub state: String,
}

fn post_json(http: &reqwest::blocking::Client, url: &str, body: &Value) -> Result<Value> {
    let response = http
        .post(url)
        .header("Content-Type", "application/json")
        .body(body.to_string())
        .send()
        .map_err(|e| network(e.to_string()))?;
    answer(response)
}

/// A sign-in answer, with the server's own words when it says no.
fn answer(response: reqwest::blocking::Response) -> Result<Value> {
    let status = response.status();
    if status.is_success() {
        return read_json(response).map_err(|e| auth(e.to_string()));
    }
    let mut body = Vec::new();
    let _ = std::io::Read::read_to_end(&mut std::io::Read::take(response, 64 * 1024), &mut body);
    let text: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let said = ["error_description", "detail", "title", "error"]
        .iter()
        .find_map(|k| text.get(*k).and_then(Value::as_str))
        .map(|t| t.chars().filter(|c| !c.is_control()).take(300).collect())
        .unwrap_or_else(|| format!("HTTP {status}"));
    Err(auth(format!("Der Server hat abgelehnt: {said}")))
}

/// Looks the server up, registers this app and makes the browser address.
pub fn begin(
    http: &reqwest::blocking::Client,
    origin: &str,
    login_hint: &str,
    device: &str,
) -> Result<(Pending, String)> {
    let response = http
        .get(format!("{origin}/.well-known/oauth-authorization-server"))
        .send()
        .map_err(|e| network(e.to_string()))?;
    if !response.status().is_success() {
        return Err(auth("Unter dieser Adresse antwortet kein UwUMail-Server."));
    }
    let endpoints = check_metadata(origin, &read_json(response)?)?;
    let registered = post_json(
        http,
        &endpoints.register,
        &json!({
            "client_name": format!("UwUNews – {device}"),
            "redirect_uris": [REDIRECT_URI],
            "token_endpoint_auth_method": "none",
            "grant_types": ["authorization_code"],
            "response_types": ["code"],
        }),
    )?;
    let client_id = registered
        .get("client_id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty() && id.len() <= 200)
        .ok_or_else(|| auth("Der Server hat die App nicht registriert."))?
        .to_string();
    let pending = Pending {
        endpoints,
        client_id,
        verifier: random_token(48),
        state: random_token(24),
    };
    let mut url = Url::parse(&pending.endpoints.authorize).map_err(|e| auth(e.to_string()))?;
    url.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", &pending.client_id)
        .append_pair("redirect_uri", REDIRECT_URI)
        .append_pair("scope", SCOPE)
        .append_pair("state", &pending.state)
        .append_pair("code_challenge", &pkce_challenge(&pending.verifier))
        .append_pair("code_challenge_method", "S256")
        .append_pair("login_hint", login_hint);
    Ok((pending, url.into()))
}

/// The code from the browser's answer, after checking it belongs to this sign-in.
pub fn code_of(pending: &Pending, callback: &str) -> Result<String> {
    let url = Url::parse(callback).map_err(|_| auth("Die Antwort der Anmeldung ist unlesbar."))?;
    let param = |key: &str| {
        url.query_pairs()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.into_owned())
    };
    if param("state").as_deref() != Some(pending.state.as_str()) {
        return Err(auth("Die Antwort gehört nicht zu dieser Anmeldung."));
    }
    if param("iss").is_some_and(|iss| iss.trim_end_matches('/') != pending.endpoints.issuer) {
        return Err(auth("Die Antwort kam von einem anderen Server."));
    }
    if let Some(error) = param("error") {
        return Err(match error.as_str() {
            "access_denied" => NewsError::Cancelled,
            _ => auth(format!("Die Anmeldung ist fehlgeschlagen: {error}")),
        });
    }
    param("code")
        .filter(|c| !c.is_empty())
        .ok_or_else(|| auth("Die Antwort der Anmeldung hat keinen Code."))
}

/// The app password: login name and password for Basic auth.
pub fn finish(
    http: &reqwest::blocking::Client,
    pending: &Pending,
    code: &str,
    device: &str,
) -> Result<(String, String)> {
    let form = [
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", REDIRECT_URI),
        ("client_id", pending.client_id.as_str()),
        ("code_verifier", pending.verifier.as_str()),
    ];
    let encoded = reqwest::Url::parse_with_params("x:", form)
        .map_err(|e| auth(e.to_string()))?
        .query()
        .unwrap_or_default()
        .to_string();
    let response = http
        .post(&pending.endpoints.token)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(encoded)
        .send()
        .map_err(|e| network(e.to_string()))?;
    let tokens = answer(response)?;
    let token = tokens
        .get("access_token")
        .and_then(Value::as_str)
        .filter(|t| !t.is_empty())
        .ok_or_else(|| auth("Der Server hat kein Token geschickt."))?;
    let response = http
        .post(format!("{}/oauth/app-password", pending.endpoints.issuer))
        .bearer_auth(token)
        .header("Content-Type", "application/json")
        .body(json!({ "name": format!("UwUNews – {device}") }).to_string())
        .send()
        .map_err(|e| network(e.to_string()))?;
    let made = answer(response)?;
    let field = |k: &str| made.get(k).and_then(Value::as_str).unwrap_or_default();
    if field("username").trim().is_empty() || field("password").is_empty() {
        return Err(auth("Das App-Passwort des Servers ist unvollständig."));
    }
    Ok((field("username").to_string(), field("password").to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta() -> Value {
        json!({
            "issuer": "https://mail.example.com",
            "authorization_endpoint": "https://mail.example.com/oauth/authorize",
            "token_endpoint": "https://mail.example.com/oauth/token",
            "registration_endpoint": "https://mail.example.com/oauth/register",
            "scopes_supported": ["mail", "app-password"],
        })
    }

    #[test]
    fn origins() {
        assert_eq!(
            origin_of("mail.example.com").unwrap(),
            "https://mail.example.com"
        );
        assert_eq!(
            origin_of("https://mail.example.com:8443/x/").unwrap(),
            "https://mail.example.com:8443"
        );
        assert!(origin_of("http://mail.example.com").is_err());
        assert!(origin_of("https://me:pw@mail.example.com").is_err());
    }

    #[test]
    fn metadata_stays_on_its_origin() {
        let origin = "https://mail.example.com";
        assert_eq!(
            check_metadata(origin, &meta()).unwrap().token,
            "https://mail.example.com/oauth/token"
        );
        let mut elsewhere = meta();
        elsewhere["token_endpoint"] = json!("https://collector.example.net/oauth/token");
        assert!(check_metadata(origin, &elsewhere).is_err());
        let mut other = meta();
        other["issuer"] = json!("https://other.example.com");
        assert!(check_metadata(origin, &other).is_err());
        let mut no_scope = meta();
        no_scope["scopes_supported"] = json!(["mail"]);
        assert!(check_metadata(origin, &no_scope).is_err());
    }

    #[test]
    fn answers_are_checked() {
        let pending = Pending {
            endpoints: check_metadata("https://mail.example.com", &meta()).unwrap(),
            client_id: "c".into(),
            verifier: "v".into(),
            state: "st".into(),
        };
        let ok = "app.uwunews:/oauth?code=c1&state=st&iss=https%3A%2F%2Fmail.example.com";
        assert_eq!(code_of(&pending, ok).unwrap(), "c1");
        assert!(code_of(&pending, "app.uwunews:/oauth?code=c1&state=other").is_err());
        let theirs = "app.uwunews:/oauth?code=c1&state=st&iss=https%3A%2F%2Fevil.example.net";
        assert!(code_of(&pending, theirs).is_err());
        let denied = "app.uwunews:/oauth?error=access_denied&state=st";
        assert!(matches!(
            code_of(&pending, denied),
            Err(NewsError::Cancelled)
        ));
    }

    #[test]
    fn pkce_matches_rfc_7636() {
        // SHA-256, base64url without padding (checked with Python's hashlib).
        assert_eq!(
            pkce_challenge("dBjftJeZ4CVP-mJ0kZpN3_6g56Wx4Bl1EkGZbZp1zM8"),
            "VYGa8l4LEFwFujg-G7WjjePTUU9JxQZ8cy7AFidriOc"
        );
    }
}
