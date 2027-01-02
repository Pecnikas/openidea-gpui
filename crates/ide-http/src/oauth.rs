//! The parts of OAuth 2 that GitHub and GitLab share for an app without a client secret: the device flow
//! (RFC 8628), renewing a token and the answers of a token endpoint.

use ide_core::error::ErrorKind;
use ide_core::{CancellationToken, IdeError, IdeResult};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(60);
const DEVICE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";
/// What RFC 8628 adds to the interval for a `slow_down`, and the interval of an answer without one.
const INTERVAL_STEP: Duration = Duration::from_secs(5);

/// A pair of tokens. Its text never shows them.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tokens {
    pub access_token: String,
    /// Works once. None: the access token cannot be renewed.
    #[serde(default)]
    pub refresh_token: Option<String>,
    /// Unix seconds; none: does not expire.
    #[serde(default)]
    pub expires_at: Option<i64>,
}

impl std::fmt::Debug for Tokens {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Tokens(…, expires_at: {:?})", self.expires_at)
    }
}

/// How long before its end a token is renewed: a clock that is a little off and a slow request fit in.
pub const RENEW_EARLY: i64 = 60;

impl Tokens {
    /// Whether the access token ends within [`RENEW_EARLY`] of `now` and can be renewed.
    pub fn needs_refresh(&self, now: i64) -> bool {
        self.refresh_token.is_some() && self.expires_at.is_some_and(|at| at <= now + RENEW_EARLY)
    }
}

pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Why a token endpoint gave no token.
#[derive(Debug)]
pub enum Refusal {
    /// The provider said no (`invalid_grant`, `bad_refresh_token`, …): asking again will not help.
    Refused { code: String, message: String },
    /// No answer, or one that says nothing about the sign-in (a proxy's error page, a server error).
    Failed(IdeError),
}

impl From<Refusal> for IdeError {
    fn from(refusal: Refusal) -> Self {
        match refusal {
            Refusal::Refused { code, message } => {
                IdeError::new(ErrorKind::PermissionDenied, if message.is_empty() { code } else { message })
            }
            Refusal::Failed(e) => e,
        }
    }
}

/// Posts `form` and reads the JSON answer. GitHub reports a refusal with status 200, GitLab with 400 or 401.
pub async fn post(client: &reqwest::Client, url: &str, form: &[(&str, &str)]) -> Result<Value, Refusal> {
    let parsed = reqwest::Url::parse(url).map_err(|e| Refusal::Failed(IdeError::invalid(format!("{url}: {e}"))))?;
    if !secure(&parsed) {
        return Err(Refusal::Failed(IdeError::invalid("Use an https:// address to sign in")));
    }
    let io = |e: reqwest::Error| {
        Refusal::Failed(IdeError::new(ErrorKind::Io, format!("{url}: {}", crate::client::describe(&e))))
    };
    let resp = client
        .post(url)
        .timeout(TIMEOUT)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .header("Accept", "application/json")
        .body(encode(form))
        .send()
        .await
        .map_err(io)?;
    let status = resp.status();
    let text = resp.text().await.map_err(io)?;
    let json: Option<Value> = serde_json::from_str(&text).ok();
    if let Some(code) = json.as_ref().and_then(|j| j.get("error")).and_then(Value::as_str) {
        let message = json.as_ref().and_then(|j| j.get("error_description")).and_then(Value::as_str);
        return Err(Refusal::Refused { code: code.to_owned(), message: message.unwrap_or_default().to_owned() });
    }
    if !status.is_success() {
        let what = format!("{} answered {}", parsed.host_str().unwrap_or_default(), status.as_u16());
        return Err(Refusal::Failed(IdeError::new(ErrorKind::Io, what)));
    }
    match json {
        Some(json) => Ok(json),
        None if text.trim().is_empty() => Ok(Value::Null),
        None => Err(Refusal::Failed(IdeError::new(ErrorKind::Protocol, format!("unexpected answer from {url}")))),
    }
}

fn encode(form: &[(&str, &str)]) -> String {
    let mut url = reqwest::Url::parse("http://form").expect("a constant URL");
    url.query_pairs_mut().extend_pairs(form);
    url.query().unwrap_or_default().to_owned()
}

/// https, or plain http to this machine only (a local test server).
pub fn secure(url: &reqwest::Url) -> bool {
    match url.scheme() {
        "https" => true,
        "http" => url.host_str().is_some_and(|h| matches!(h, "localhost" | "127.0.0.1" | "[::1]")),
        _ => false,
    }
}

/// The tokens of a successful answer.
pub fn tokens_of(answer: &Value) -> Result<Tokens, Refusal> {
    let text = |key: &str| answer.get(key).and_then(Value::as_str).filter(|t| !t.is_empty()).map(str::to_owned);
    let Some(access_token) = text("access_token") else {
        return Err(Refusal::Failed(IdeError::new(ErrorKind::Protocol, "the server sent no access token")));
    };
    let created = answer.get("created_at").and_then(Value::as_i64).unwrap_or_else(now);
    let expires_at = answer.get("expires_in").and_then(Value::as_i64).map(|lasts| created + lasts);
    Ok(Tokens { access_token, refresh_token: text("refresh_token"), expires_at })
}

/// A sign-in the user finishes in a browser by typing `user_code` at `verification_uri`.
#[derive(Clone, PartialEq, Eq)]
pub struct DeviceCode {
    device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    pub expires_in: Duration,
    interval: Duration,
}

impl std::fmt::Debug for DeviceCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "DeviceCode(…, at {})", self.verification_uri)
    }
}

/// Starts a device sign-in at `url`. The page to open is the server's own: an address elsewhere is replaced by
/// `fallback_page`, so the code is only ever typed where the sign-in was started.
pub async fn start_device(
    client: &reqwest::Client,
    url: &str,
    client_id: &str,
    scope: &str,
    fallback_page: &str,
) -> Result<DeviceCode, Refusal> {
    let answer = post(client, url, &[("client_id", client_id), ("scope", scope)]).await?;
    let text = |key: &str| answer.get(key).and_then(Value::as_str).filter(|t| !t.is_empty()).map(str::to_owned);
    let seconds = |key: &str| answer.get(key).and_then(Value::as_u64).map(Duration::from_secs);
    let (Some(device_code), Some(user_code)) = (text("device_code"), text("user_code")) else {
        return Err(Refusal::Failed(IdeError::new(ErrorKind::Protocol, "the server sent no code to enter")));
    };
    let origin = |u: &str| reqwest::Url::parse(u).ok().map(|u| u.origin());
    let verification_uri = text("verification_uri")
        .filter(|page| origin(page).is_some_and(|o| Some(o) == origin(fallback_page)))
        .unwrap_or_else(|| fallback_page.to_owned());
    Ok(DeviceCode {
        device_code,
        user_code,
        verification_uri,
        expires_in: seconds("expires_in").unwrap_or(Duration::from_secs(900)),
        interval: seconds("interval").unwrap_or(INTERVAL_STEP),
    })
}

/// Waits until the user has entered the code, refused it, or let it expire, or until `cancel` fires.
pub async fn poll_device(
    client: &reqwest::Client,
    url: &str,
    client_id: &str,
    code: &DeviceCode,
    cancel: &CancellationToken,
) -> IdeResult<Tokens> {
    let expired = || IdeError::new(ErrorKind::TimedOut, "The code has expired. Start again to get a new one.");
    let form = [("client_id", client_id), ("device_code", code.device_code.as_str()), ("grant_type", DEVICE_GRANT)];
    let deadline = tokio::time::Instant::now() + code.expires_in;
    let mut interval = code.interval;
    loop {
        tokio::select! {
            () = tokio::time::sleep(interval) => {}
            () = cancel.cancelled() => return Err(IdeError::cancelled()),
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(expired());
        }
        let answer = tokio::select! {
            answer = post(client, url, &form) => answer,
            () = cancel.cancelled() => return Err(IdeError::cancelled()),
        };
        match answer {
            Ok(answer) => return tokens_of(&answer).map_err(IdeError::from),
            Err(Refusal::Refused { code, message }) => match code.as_str() {
                "authorization_pending" => {}
                "slow_down" => interval += INTERVAL_STEP,
                "expired_token" => return Err(expired()),
                "access_denied" => {
                    return Err(IdeError::new(ErrorKind::PermissionDenied, "The sign-in was refused in the browser"));
                }
                _ => return Err(Refusal::Refused { code, message }.into()),
            },
            // A connection that drops while the user is in the browser does not end the sign-in.
            Err(Refusal::Failed(e)) => tracing::debug!("waiting for the device sign-in: {}", e.message),
        }
    }
}

/// New tokens for `refresh_token`, which is spent afterwards. `extra`: what the provider wants besides.
pub async fn refresh(
    client: &reqwest::Client,
    url: &str,
    client_id: &str,
    refresh_token: &str,
    extra: &[(&str, &str)],
) -> Result<Tokens, Refusal> {
    let mut form = vec![("client_id", client_id), ("grant_type", "refresh_token"), ("refresh_token", refresh_token)];
    form.extend_from_slice(extra);
    tokens_of(&post(client, url, &form).await?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    /// A server that gives `answers` in turn and keeps the bodies it was sent.
    async fn server(answers: Vec<(u16, Value)>) -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let bodies = seen.clone();
        tokio::spawn(async move {
            for (status, answer) in answers {
                let (mut stream, _) = listener.accept().await.unwrap();
                let (mut buf, mut chunk) = (Vec::new(), [0u8; 4096]);
                loop {
                    let n = stream.read(&mut chunk).await.unwrap();
                    buf.extend_from_slice(&chunk[..n]);
                    let text = String::from_utf8_lossy(&buf).into_owned();
                    let Some((head, body)) = text.split_once("\r\n\r\n") else { continue };
                    let head = head.to_ascii_lowercase();
                    let length = head.lines().find_map(|l| l.strip_prefix("content-length: ")).unwrap_or("0");
                    if body.len() >= length.trim().parse::<usize>().unwrap() {
                        bodies.lock().unwrap().push(body.to_owned());
                        break;
                    }
                }
                let body = answer.to_string();
                let text = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(text.as_bytes()).await.unwrap();
            }
        });
        (url, seen)
    }

    fn client() -> reqwest::Client {
        crate::client::build(&ide_core::proxy_settings::ProxySettings::default()).unwrap()
    }

    fn code(interval: u64, expires: u64) -> Value {
        json!({"device_code": "dev", "user_code": "WDJB-MJHT", "verification_uri": "https://evil.example/device",
               "expires_in": expires, "interval": interval})
    }

    async fn sign_in(answers: Vec<(u16, Value)>, expires: u64) -> (IdeResult<Tokens>, Vec<String>) {
        let mut all = vec![(200, code(0, expires))];
        all.extend(answers);
        let (url, seen) = server(all).await;
        let page = format!("{url}/login/device");
        let code = start_device(&client(), &url, "app", "repo", &page).await.unwrap();
        assert_eq!((code.user_code.as_str(), code.verification_uri.as_str()), ("WDJB-MJHT", page.as_str()));
        let tokens = poll_device(&client(), &url, "app", &code, &CancellationToken::new()).await;
        let seen = seen.lock().unwrap().clone();
        (tokens, seen)
    }

    #[tokio::test]
    async fn the_device_flow_waits_slows_down_and_gives_the_tokens() {
        let started = std::time::Instant::now();
        let (tokens, seen) = sign_in(
            vec![
                (200, json!({"error": "authorization_pending"})),
                (400, json!({"error": "slow_down", "interval": 5})),
                (200, json!({"access_token": "a", "refresh_token": "r", "expires_in": 28800})),
            ],
            900,
        )
        .await;
        let tokens = tokens.unwrap();
        assert!(started.elapsed() >= INTERVAL_STEP);
        assert_eq!((tokens.access_token.as_str(), tokens.refresh_token.as_deref()), ("a", Some("r")));
        assert!(!tokens.needs_refresh(now()) && tokens.needs_refresh(now() + 28_800));
        assert!(!format!("{tokens:?}").contains("\"a\""));
        assert_eq!(seen[0], "client_id=app&scope=repo");
        assert!(seen[3].contains("device_code=dev") && seen[3].contains("grant_type=urn%3Aietf"), "{}", seen[3]);
    }

    #[tokio::test]
    async fn a_refused_an_expired_and_an_abandoned_code_end_the_sign_in() {
        let (denied, _) = sign_in(vec![(200, json!({"error": "access_denied"}))], 900).await;
        assert!(denied.unwrap_err().message.contains("refused"));
        let (expired, _) = sign_in(vec![(200, json!({"error": "expired_token"}))], 900).await;
        assert!(expired.unwrap_err().message.contains("expired"));
        let (old, _) = sign_in(vec![], 0).await;
        assert!(old.unwrap_err().message.contains("expired"));
        let off = json!({"error": "device_flow_disabled", "error_description": "Device Flow must be enabled"});
        let (off, _) = sign_in(vec![(400, off)], 900).await;
        assert_eq!(off.unwrap_err().message, "Device Flow must be enabled");

        let (url, _) = server(vec![(200, code(60, 900))]).await;
        let code = start_device(&client(), &url, "app", "repo", &url).await.unwrap();
        let cancel = CancellationToken::new();
        cancel.cancel();
        let err = poll_device(&client(), &url, "app", &code, &cancel).await.unwrap_err();
        assert_eq!(err.kind, ErrorKind::Cancelled);
    }

    #[tokio::test]
    async fn a_refusal_is_told_from_a_failure() {
        let (url, seen) = server(vec![
            (200, json!({"error": "bad_refresh_token", "error_description": "incorrect or expired"})),
            (502, json!({"message": "Bad gateway"})),
        ])
        .await;
        let extra = [("redirect_uri", "http://127.0.0.1/cb")];
        let refused = refresh(&client(), &url, "app", "old", &extra).await.unwrap_err();
        assert!(matches!(refused, Refusal::Refused { code, .. } if code == "bad_refresh_token"));
        assert!(seen.lock().unwrap()[0].ends_with("refresh_token=old&redirect_uri=http%3A%2F%2F127.0.0.1%2Fcb"));
        assert!(matches!(refresh(&client(), &url, "app", "old", &[]).await.unwrap_err(), Refusal::Failed(_)));
        let plain = refresh(&client(), "http://git.example/token", "app", "old", &[]).await.unwrap_err();
        assert!(IdeError::from(plain).message.contains("https://"));
    }
}
