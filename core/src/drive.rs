//! Google account link + Drive v3 transport for sync (desktop). Android does HTTP and OAuth in Kotlin
//! and only uses `sync.rs`.
//!
//! OAuth for installed apps: PKCE (S256) + loopback redirect on `127.0.0.1:<random port>`. Order:
//! [`Loopback::bind`] (the port is part of the redirect URI), [`auth_url`] (open in the browser),
//! [`Loopback::wait`] (returns the code), [`exchange_code`]. Scope = `drive.file` (only files Ferrow
//! made) + `openid email profile` (to show the linked account and its photo; links made before
//! `profile` was added keep working, they only have no photo). Client id/secret come from the caller.
//!
//! Drive: one visible folder "Ferrow Sync" in My Drive with one file per device,
//! `ferrow-<device>.sync` ([`device_file_name`]). [`DriveClient`] refreshes the access token when it
//! is about to expire or on a 401 (once); persist [`DriveClient::tokens`] after use.

use std::fmt;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// OAuth scopes requested at link time.
pub const SCOPE: &str = "https://www.googleapis.com/auth/drive.file openid email profile";
/// Name of the Drive folder holding the device files.
pub const FOLDER_NAME: &str = "Ferrow Sync";
const FOLDER_MIME: &str = "application/vnd.google-apps.folder";
const GOOGLE_AUTH: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const GOOGLE_TOKEN: &str = "https://oauth2.googleapis.com/token";
const DRIVE_API: &str = "https://www.googleapis.com/drive/v3";
const DRIVE_UPLOAD: &str = "https://www.googleapis.com/upload/drive/v3";
const FILE_FIELDS: &str = "id,name,modifiedTime,md5Checksum,size";
const GOOGLE_USERINFO: &str = "https://www.googleapis.com/oauth2/v3/userinfo";
/// Largest account photo read.
const MAX_PHOTO: u64 = 1024 * 1024;
/// Largest response body read (a sync file with 50 000 history entries is a few MB).
const MAX_BODY: u64 = 512 * 1024 * 1024;
/// Refresh this long before the access token expires.
const EXPIRY_MARGIN_MS: i64 = 60_000;

/// Errors from OAuth and Drive calls.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DriveError {
    /// No connection, DNS, TLS or timeout.
    Network(String),
    /// The OAuth server refused (e.g. `invalid_grant`: the refresh token was revoked, link again;
    /// `access_denied`: the user said no on the consent screen).
    Auth { error: String, description: String },
    /// The redirect came back with another `state` (not our request).
    StateMismatch,
    /// No redirect arrived in time.
    Timeout,
    /// A Drive call failed with this HTTP status.
    Http { status: u16, body: String },
    /// A 2xx answer that is not the expected JSON.
    BadResponse(String),
    /// Local socket or random-number error.
    Io(String),
}

impl fmt::Display for DriveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DriveError::Network(m) => write!(f, "network error: {m}"),
            DriveError::Auth { error, description } => write!(f, "Google sign-in failed: {error} {description}"),
            DriveError::StateMismatch => write!(f, "sign-in answer does not match the request"),
            DriveError::Timeout => write!(f, "sign-in timed out"),
            DriveError::Http { status, body } => write!(f, "Drive error {status}: {body}"),
            DriveError::BadResponse(m) => write!(f, "unexpected Drive answer: {m}"),
            DriveError::Io(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for DriveError {}

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

fn random_b64(n: usize) -> Result<String, DriveError> {
    let mut b = vec![0u8; n];
    getrandom::getrandom(&mut b).map_err(|e| DriveError::Io(e.to_string()))?;
    Ok(URL_SAFE_NO_PAD.encode(b))
}

/// Percent-encoding for query values and path segments (RFC 3986 unreserved kept).
fn enc(s: &str) -> String {
    let mut o = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            o.push(b as char);
        } else {
            o.push_str(&format!("%{b:02X}"));
        }
    }
    o
}

fn dec(s: &str) -> String {
    let b = s.as_bytes();
    let mut o = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => o.push(b' '),
            b'%' if i + 2 < b.len() => {
                match std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()).ok_or(()) {
                    Ok(v) => {
                        o.push(v);
                        i += 2;
                    }
                    Err(_) => o.push(b'%'),
                }
            }
            c => o.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&o).into_owned()
}

fn query_pairs(q: &str) -> Vec<(String, String)> {
    q.split('&')
        .filter(|p| !p.is_empty())
        .map(|p| match p.split_once('=') {
            Some((k, v)) => (dec(k), dec(v)),
            None => (dec(p), String::new()),
        })
        .collect()
}

/// OAuth client and endpoints. [`OAuthConfig::google`] for production; tests swap the URLs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuthConfig {
    pub client_id: String,
    /// Google "Desktop app" clients have a (non-secret) secret; `None` sends none.
    pub client_secret: Option<String>,
    pub auth_url: String,
    pub token_url: String,
}

impl OAuthConfig {
    pub fn google(client_id: &str, client_secret: Option<&str>) -> OAuthConfig {
        OAuthConfig {
            client_id: client_id.into(),
            client_secret: client_secret.map(Into::into),
            auth_url: GOOGLE_AUTH.into(),
            token_url: GOOGLE_TOKEN.into(),
        }
    }
}

/// PKCE pair: send `challenge` in the auth URL, `verifier` in the token exchange.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pkce {
    pub verifier: String,
    pub challenge: String,
}

impl Pkce {
    pub fn new() -> Result<Pkce, DriveError> {
        let verifier = random_b64(32)?; // 43 chars
        Ok(Pkce::from_verifier(verifier))
    }

    pub fn from_verifier(verifier: String) -> Pkce {
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        Pkce { verifier, challenge }
    }
}

/// Random value for the OAuth `state` parameter.
pub fn random_state() -> Result<String, DriveError> {
    random_b64(16)
}

/// Consent page URL. `access_type=offline` + `prompt=consent` so Google returns a refresh token;
/// `select_account` shows the account picker even when the browser is signed in to Google, so
/// every profile can link a different account.
pub fn auth_url(cfg: &OAuthConfig, redirect_uri: &str, pkce: &Pkce, state: &str) -> String {
    let params = [
        ("client_id", cfg.client_id.as_str()),
        ("redirect_uri", redirect_uri),
        ("response_type", "code"),
        ("scope", SCOPE),
        ("code_challenge", pkce.challenge.as_str()),
        ("code_challenge_method", "S256"),
        ("state", state),
        ("access_type", "offline"),
        ("prompt", "select_account consent"),
    ];
    let q: Vec<String> = params.iter().map(|(k, v)| format!("{k}={}", enc(v))).collect();
    let sep = if cfg.auth_url.contains('?') { '&' } else { '?' };
    format!("{}{sep}{}", cfg.auth_url, q.join("&"))
}

/// Local listener for the OAuth redirect on 127.0.0.1 (random port).
pub struct Loopback {
    listener: TcpListener,
    port: u16,
}

const DONE_PAGE: &str = "<!doctype html><meta charset=utf-8><title>Ferrow</title><body style=\"font:16px system-ui;margin:40px\">\
<h2>Ferrow is linked</h2><p>You can close this tab and go back to Ferrow.</p>";
const FAIL_PAGE: &str = "<!doctype html><meta charset=utf-8><title>Ferrow</title><body style=\"font:16px system-ui;margin:40px\">\
<h2>Sign-in did not finish</h2><p>Close this tab and try again in Ferrow.</p>";

impl Loopback {
    pub fn bind() -> Result<Loopback, DriveError> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(|e| DriveError::Io(e.to_string()))?;
        let port = listener.local_addr().map_err(|e| DriveError::Io(e.to_string()))?.port();
        Ok(Loopback { listener, port })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// Redirect URI to put in [`auth_url`] and [`exchange_code`] (must be identical in both).
    pub fn redirect_uri(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    /// Waits for the browser redirect and returns the authorization code. Requests without
    /// `code`/`error` (favicon, probes) are answered 404 and ignored.
    pub fn wait(&self, state: &str, timeout: Duration) -> Result<String, DriveError> {
        let deadline = Instant::now() + timeout;
        self.listener.set_nonblocking(true).map_err(|e| DriveError::Io(e.to_string()))?;
        loop {
            match self.listener.accept() {
                Ok((stream, _)) => {
                    if let Some(r) = handle_redirect(stream, state) {
                        return r;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    if Instant::now() >= deadline {
                        return Err(DriveError::Timeout);
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err(e) => return Err(DriveError::Io(e.to_string())),
            }
        }
    }
}

fn respond(stream: &mut TcpStream, status: &str, body: &str) {
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.flush();
}

/// `None` = not the redirect (keep waiting).
fn handle_redirect(mut stream: TcpStream, state: &str) -> Option<Result<String, DriveError>> {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut buf = Vec::new();
    let mut chunk = [0u8; 2048];
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") && buf.len() < 16 * 1024 {
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    }
    let head = String::from_utf8_lossy(&buf);
    let target = head.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("");
    let query = target.split_once('?').map(|(_, q)| q).unwrap_or("");
    let pairs = query_pairs(query);
    let get = |k: &str| pairs.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
    let (code, error) = (get("code"), get("error"));
    if code.is_none() && error.is_none() {
        respond(&mut stream, "404 Not Found", "");
        return None;
    }
    if get("state").as_deref() != Some(state) {
        respond(&mut stream, "400 Bad Request", FAIL_PAGE);
        return Some(Err(DriveError::StateMismatch));
    }
    if let Some(error) = error {
        respond(&mut stream, "200 OK", FAIL_PAGE);
        return Some(Err(DriveError::Auth { error, description: get("error_description").unwrap_or_default() }));
    }
    respond(&mut stream, "200 OK", DONE_PAGE);
    Some(Ok(code.unwrap_or_default()))
}

/// OAuth tokens. Persist them (the refresh token is the account link).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Tokens {
    pub access_token: String,
    pub refresh_token: Option<String>,
    /// Access token expiry, ms since the epoch.
    pub expires_at: i64,
    /// Linked account, from the ID token (when Google sent one).
    pub email: Option<String>,
    /// Address of the account photo, from the ID token (needs the `profile` scope).
    pub picture: Option<String>,
}

impl Tokens {
    pub fn to_json(&self) -> Value {
        json!({"access_token": self.access_token, "refresh_token": self.refresh_token, "expires_at": self.expires_at, "email": self.email, "picture": self.picture})
    }

    pub fn from_json(v: &Value) -> Option<Tokens> {
        let s = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
        Some(Tokens { access_token: s("access_token")?, refresh_token: s("refresh_token"), expires_at: v.get("expires_at").and_then(Value::as_i64).unwrap_or(0), email: s("email"), picture: s("picture") })
    }
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_connect(Some(Duration::from_secs(20)))
        .timeout_recv_response(Some(Duration::from_secs(60)))
        .timeout_per_read(Some(Duration::from_secs(60)))
        .build()
        .into()
}

type Resp = ureq::http::Response<ureq::Body>;

fn net(e: ureq::Error) -> DriveError {
    DriveError::Network(e.to_string())
}

fn body(mut r: Resp) -> Result<Vec<u8>, DriveError> {
    r.body_mut().with_config().limit(MAX_BODY).read_to_vec().map_err(net)
}

fn json_body(r: Resp) -> Result<Value, DriveError> {
    let b = body(r)?;
    serde_json::from_slice(&b).map_err(|e| DriveError::BadResponse(e.to_string()))
}

/// Claims of an ID token (payload only; it came straight from Google over TLS).
fn id_token_claims(id_token: &str) -> Option<Value> {
    let payload = id_token.split('.').nth(1)?;
    let bytes = URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn token_call(agent: &ureq::Agent, cfg: &OAuthConfig, form: &[(&str, &str)], old_refresh: Option<&str>) -> Result<Tokens, DriveError> {
    let mut f: Vec<(&str, &str)> = form.to_vec();
    f.push(("client_id", &cfg.client_id));
    if let Some(s) = &cfg.client_secret {
        f.push(("client_secret", s));
    }
    let r = agent.post(&cfg.token_url).send_form(f).map_err(net)?;
    let status = r.status().as_u16();
    let v = json_body(r).unwrap_or(Value::Null);
    let text = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
    if status != 200 {
        return Err(match text("error") {
            Some(error) => DriveError::Auth { error, description: text("error_description").unwrap_or_default() },
            None => DriveError::Http { status, body: v.to_string() },
        });
    }
    let access_token = text("access_token").ok_or_else(|| DriveError::BadResponse("no access_token".into()))?;
    let expires_in = v.get("expires_in").and_then(Value::as_i64).unwrap_or(3600);
    let claims = text("id_token").as_deref().and_then(id_token_claims).unwrap_or(Value::Null);
    let claim = |k: &str| claims.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
    Ok(Tokens {
        access_token,
        // A refresh response normally has no refresh token: keep the old one.
        refresh_token: text("refresh_token").or(old_refresh.map(str::to_owned)),
        expires_at: now_ms().saturating_add(expires_in.saturating_mul(1000)),
        email: claim("email"),
        picture: claim("picture"),
    })
}

/// Exchanges the code from [`Loopback::wait`] for tokens.
pub fn exchange_code(cfg: &OAuthConfig, code: &str, verifier: &str, redirect_uri: &str) -> Result<Tokens, DriveError> {
    token_call(&agent(), cfg, &[("grant_type", "authorization_code"), ("code", code), ("code_verifier", verifier), ("redirect_uri", redirect_uri)], None)
}

/// New access token from a refresh token. `DriveError::Auth { error: "invalid_grant", .. }` = link revoked.
pub fn refresh(cfg: &OAuthConfig, refresh_token: &str) -> Result<Tokens, DriveError> {
    token_call(&agent(), cfg, &[("grant_type", "refresh_token"), ("refresh_token", refresh_token)], Some(refresh_token))
}

/// Photo address from Google's userinfo endpoint, for a sign-in whose ID token had none.
/// `base` = test server (`<base>/userinfo`).
pub fn userinfo_picture(access_token: &str, base: Option<&str>) -> Result<Option<String>, DriveError> {
    let url = base.map_or_else(|| GOOGLE_USERINFO.to_string(), |b| format!("{b}/userinfo"));
    let r = agent().get(&url).header("Authorization", format!("Bearer {access_token}")).call().map_err(net)?;
    let status = r.status().as_u16();
    let v = json_body(r).unwrap_or(Value::Null);
    if status != 200 {
        return Err(DriveError::Http { status, body: v.to_string() });
    }
    Ok(v.get("picture").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned))
}

/// MIME type of a photo by its first bytes; `None` = not a PNG, JPEG or WebP (SVG and HTML are
/// refused, the bytes are served from Ferrow's own origin).
pub fn photo_type(b: &[u8]) -> Option<&'static str> {
    if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if b.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if b.len() > 12 && b.starts_with(b"RIFF") && &b[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

/// Google photo addresses end in a size (`=s96-c`): asks for 192 px, sharp on 2x screens.
fn photo_url(url: &str) -> String {
    match url.rsplit_once("=s") {
        Some((head, size)) if size.strip_suffix("-c").unwrap_or(size).bytes().all(|b| b.is_ascii_digit()) && !size.is_empty() => format!("{head}=s192-c"),
        _ => url.to_string(),
    }
}

/// Downloads an account photo. Https only (or the test server `base`); no token is sent along.
pub fn fetch_photo(url: &str, base: Option<&str>) -> Result<Vec<u8>, DriveError> {
    let test = base.is_some_and(|b| url.starts_with(b));
    if !test && !url.starts_with("https://") {
        return Err(DriveError::BadResponse("photo address is not https".into()));
    }
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .https_only(!test)
        .timeout_global(Some(Duration::from_secs(30)))
        .build()
        .into();
    let mut r = agent.get(photo_url(url)).call().map_err(net)?;
    let status = r.status().as_u16();
    if status != 200 {
        return Err(DriveError::Http { status, body: String::new() });
    }
    let bytes = r.body_mut().with_config().limit(MAX_PHOTO).read_to_vec().map_err(net)?;
    if photo_type(&bytes).is_none() {
        return Err(DriveError::BadResponse("not a photo".into()));
    }
    Ok(bytes)
}

/// A Drive file (metadata).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DriveFile {
    pub id: String,
    pub name: String,
    /// RFC 3339, as Drive sends it.
    pub modified_time: String,
    pub md5: Option<String>,
    pub size: Option<u64>,
}

impl DriveFile {
    fn from_json(v: &Value) -> Option<DriveFile> {
        let s = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
        Some(DriveFile {
            id: s("id")?,
            name: s("name").unwrap_or_default(),
            modified_time: s("modifiedTime").unwrap_or_default(),
            md5: s("md5Checksum"),
            size: s("size").and_then(|x| x.parse().ok()),
        })
    }
}

/// Name of a device's sync file.
pub fn device_file_name(device: &str) -> String {
    format!("ferrow-{device}.sync")
}

/// Device id from a sync file name, if it is one.
pub fn device_of(file_name: &str) -> Option<&str> {
    file_name.strip_prefix("ferrow-")?.strip_suffix(".sync").filter(|d| !d.is_empty())
}

/// Drive v3 client for the sync folder.
pub struct DriveClient {
    cfg: OAuthConfig,
    tokens: Tokens,
    api: String,
    upload: String,
    agent: ureq::Agent,
}

fn quote(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\'', "\\'")
}

impl DriveClient {
    pub fn new(cfg: OAuthConfig, tokens: Tokens) -> DriveClient {
        DriveClient { cfg, tokens, api: DRIVE_API.into(), upload: DRIVE_UPLOAD.into(), agent: agent() }
    }

    /// Other API bases (tests): `api` like `.../drive/v3`, `upload` like `.../upload/drive/v3`.
    pub fn with_bases(mut self, api: &str, upload: &str) -> DriveClient {
        self.api = api.trim_end_matches('/').into();
        self.upload = upload.trim_end_matches('/').into();
        self
    }

    /// Current tokens (they change when the client refreshes); save them after use.
    pub fn tokens(&self) -> &Tokens {
        &self.tokens
    }

    fn refresh_now(&mut self) -> Result<(), DriveError> {
        let Some(rt) = self.tokens.refresh_token.clone() else {
            return Err(DriveError::Auth { error: "no_refresh_token".into(), description: "link the account again".into() });
        };
        let (email, picture) = (self.tokens.email.clone(), self.tokens.picture.clone());
        let mut t = token_call(&self.agent, &self.cfg, &[("grant_type", "refresh_token"), ("refresh_token", &rt)], Some(&rt))?;
        if t.email.is_none() {
            t.email = email;
        }
        if t.picture.is_none() {
            t.picture = picture;
        }
        self.tokens = t;
        Ok(())
    }

    /// Sends with a fresh token; one refresh + retry on 401. Non-2xx = [`DriveError::Http`].
    fn call(&mut self, send: &dyn Fn(&ureq::Agent, &str) -> Result<Resp, ureq::Error>) -> Result<Resp, DriveError> {
        if self.tokens.refresh_token.is_some() && self.tokens.expires_at.saturating_sub(EXPIRY_MARGIN_MS) <= now_ms() {
            self.refresh_now()?;
        }
        let mut retried = false;
        loop {
            let bearer = format!("Bearer {}", self.tokens.access_token);
            let r = send(&self.agent, &bearer).map_err(net)?;
            let status = r.status().as_u16();
            if status == 401 && !retried && self.tokens.refresh_token.is_some() {
                retried = true;
                self.refresh_now()?;
                continue;
            }
            if !(200..300).contains(&status) {
                let b = body(r).unwrap_or_default();
                return Err(DriveError::Http { status, body: String::from_utf8_lossy(&b).chars().take(2000).collect() });
            }
            return Ok(r);
        }
    }

    fn files_query(&mut self, q: &str, order: Option<&str>) -> Result<Vec<DriveFile>, DriveError> {
        let mut out = Vec::new();
        let mut page: Option<String> = None;
        loop {
            let url = format!("{}/files", self.api);
            let fields = format!("nextPageToken,files({FILE_FIELDS})");
            let p = page.clone();
            let r = self.call(&|a, bearer| {
                let mut req = a.get(&url).header("Authorization", bearer).query("q", q).query("fields", &fields).query("pageSize", "1000").query("spaces", "drive");
                if let Some(o) = order {
                    req = req.query("orderBy", o);
                }
                if let Some(t) = &p {
                    req = req.query("pageToken", t);
                }
                req.call()
            })?;
            let v = json_body(r)?;
            let files = v.get("files").and_then(Value::as_array).ok_or_else(|| DriveError::BadResponse("no files".into()))?;
            out.extend(files.iter().filter_map(DriveFile::from_json));
            match v.get("nextPageToken").and_then(Value::as_str) {
                Some(t) if !t.is_empty() => page = Some(t.into()),
                _ => return Ok(out),
            }
        }
    }

    /// Id of the folder `name` (oldest when there are several), created in My Drive when missing.
    pub fn find_or_create_folder(&mut self, name: &str) -> Result<String, DriveError> {
        let q = format!("mimeType='{FOLDER_MIME}' and name='{}' and trashed=false", quote(name));
        if let Some(f) = self.files_query(&q, Some("createdTime"))?.into_iter().next() {
            return Ok(f.id);
        }
        let url = format!("{}/files?fields=id", self.api);
        let meta = json!({"name": name, "mimeType": FOLDER_MIME}).to_string();
        let r = self.call(&|a, bearer| a.post(&url).header("Authorization", bearer).header("Content-Type", "application/json; charset=UTF-8").send(meta.as_bytes()))?;
        let v = json_body(r)?;
        v.get("id").and_then(Value::as_str).map(str::to_owned).ok_or_else(|| DriveError::BadResponse("no folder id".into()))
    }

    /// Files in a folder (not trashed), all pages.
    pub fn list(&mut self, folder_id: &str) -> Result<Vec<DriveFile>, DriveError> {
        self.files_query(&format!("'{}' in parents and trashed=false", quote(folder_id)), None)
    }

    /// File content.
    pub fn download(&mut self, file_id: &str) -> Result<Vec<u8>, DriveError> {
        let url = format!("{}/files/{}?alt=media", self.api, enc(file_id));
        let r = self.call(&|a, bearer| a.get(&url).header("Authorization", bearer).call())?;
        body(r)
    }

    /// New file `name` in `folder_id` (multipart upload).
    pub fn create(&mut self, folder_id: &str, name: &str, bytes: &[u8]) -> Result<DriveFile, DriveError> {
        let boundary = format!("ferrow-{}", random_b64(12)?.replace(['-', '_'], "x"));
        let meta = json!({"name": name, "parents": [folder_id], "mimeType": "application/octet-stream"}).to_string();
        let mut b = Vec::with_capacity(bytes.len() + meta.len() + 256);
        write!(b, "--{boundary}\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n{meta}\r\n--{boundary}\r\nContent-Type: application/octet-stream\r\n\r\n").ok();
        b.extend_from_slice(bytes);
        write!(b, "\r\n--{boundary}--\r\n").ok();
        let url = format!("{}/files?uploadType=multipart&fields={FILE_FIELDS}", self.upload);
        let ct = format!("multipart/related; boundary={boundary}");
        let r = self.call(&|a, bearer| a.post(&url).header("Authorization", bearer).header("Content-Type", &ct).send(&b[..]))?;
        DriveFile::from_json(&json_body(r)?).ok_or_else(|| DriveError::BadResponse("no file id".into()))
    }

    /// Replaces a file's content (media upload).
    pub fn update(&mut self, file_id: &str, bytes: &[u8]) -> Result<DriveFile, DriveError> {
        let url = format!("{}/files/{}?uploadType=media&fields={FILE_FIELDS}", self.upload, enc(file_id));
        let r = self.call(&|a, bearer| a.patch(&url).header("Authorization", bearer).header("Content-Type", "application/octet-stream").send(bytes))?;
        DriveFile::from_json(&json_body(r)?).ok_or_else(|| DriveError::BadResponse("no file id".into()))
    }

    /// Deletes a file or folder for good (not to the trash). 404 counts as done.
    pub fn delete(&mut self, file_id: &str) -> Result<(), DriveError> {
        let url = format!("{}/files/{}", self.api, enc(file_id));
        match self.call(&|a, bearer| a.delete(&url).header("Authorization", bearer).call()) {
            Ok(_) | Err(DriveError::Http { status: 404, .. }) => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// Finds the folder `name` without creating it (oldest match, not trashed).
    pub fn find_folder(&mut self, name: &str) -> Result<Option<String>, DriveError> {
        let q = format!("mimeType='{FOLDER_MIME}' and name='{}' and trashed=false", quote(name));
        Ok(self.files_query(&q, Some("createdTime"))?.into_iter().next().map(|f| f.id))
    }

    /// Writes this device's sync file: updates `ferrow-<device>.sync` when it exists in `files`
    /// (from [`DriveClient::list`]), otherwise creates it.
    pub fn put_device_file(&mut self, folder_id: &str, files: &[DriveFile], device: &str, bytes: &[u8]) -> Result<DriveFile, DriveError> {
        let name = device_file_name(device);
        match files.iter().find(|f| f.name == name) {
            Some(f) => self.update(&f.id, bytes),
            None => self.create(folder_id, &name, bytes),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auth_url_has_pkce_scope_and_offline() {
        let cfg = OAuthConfig::google("cid.apps.googleusercontent.com", Some("sec"));
        let p = Pkce::from_verifier("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk".into());
        // RFC 7636 appendix B test vector.
        assert_eq!(p.challenge, "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
        let u = auth_url(&cfg, "http://127.0.0.1:5555", &p, "st8");
        assert!(u.starts_with(GOOGLE_AUTH));
        let pairs = query_pairs(u.split_once('?').unwrap().1);
        let get = |k: &str| pairs.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        assert_eq!(get("scope"), Some("https://www.googleapis.com/auth/drive.file openid email profile"));
        assert_eq!(get("redirect_uri"), Some("http://127.0.0.1:5555"));
        assert_eq!(get("code_challenge"), Some(p.challenge.as_str()));
        assert_eq!(get("code_challenge_method"), Some("S256"));
        assert_eq!(get("access_type"), Some("offline"));
        assert_eq!(get("prompt"), Some("select_account consent"));
        assert_eq!(get("state"), Some("st8"));
        assert_eq!(get("client_id"), Some("cid.apps.googleusercontent.com"));
        assert!(!u.contains("sec"), "secret never goes into the browser URL");
        assert_eq!(Pkce::new().unwrap().verifier.len(), 43);
    }

    #[test]
    fn names_and_escaping() {
        assert_eq!(device_file_name("d1"), "ferrow-d1.sync");
        assert_eq!(device_of("ferrow-d1.sync"), Some("d1"));
        assert_eq!(device_of("ferrow-.sync"), None);
        assert_eq!(device_of("other.txt"), None);
        assert_eq!(quote("a'b\\c"), "a\\'b\\\\c");
        assert_eq!(dec(&enc("a b/ç?&=")), "a b/ç?&=");
        assert_eq!(dec("100%"), "100%");
        assert_eq!(dec("%zz"), "%zz");
        let jwt = format!("x.{}.y", URL_SAFE_NO_PAD.encode(br#"{"email":"me@example.com"}"#));
        let claims = id_token_claims(&jwt).unwrap();
        assert_eq!(claims["email"], "me@example.com");
    }

    fn get(port: u16, path: &str) -> String {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        write!(s, "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n").unwrap();
        let mut out = String::new();
        let _ = s.read_to_string(&mut out);
        out
    }

    #[test]
    fn photo_addresses_and_types() {
        assert_eq!(photo_url("https://lh3.googleusercontent.com/a/AbC=s96-c"), "https://lh3.googleusercontent.com/a/AbC=s192-c");
        assert_eq!(photo_url("https://x.example/p.png"), "https://x.example/p.png");
        assert_eq!(photo_url("https://x.example/?a=start"), "https://x.example/?a=start");
        assert_eq!(photo_type(b"\x89PNG\r\n\x1a\n...."), Some("image/png"));
        assert_eq!(photo_type(&[0xFF, 0xD8, 0xFF, 0xE0]), Some("image/jpeg"));
        assert_eq!(photo_type(b"<svg xmlns='x' onload='x()'/>"), None);
        assert!(matches!(fetch_photo("http://example.com/a.png", None), Err(DriveError::BadResponse(_))));
    }

    #[test]
    fn tokens_saved_before_the_photo_still_load() {
        let old: Value = serde_json::from_str(r#"{"access_token":"a","refresh_token":"r","expires_at":5,"email":"me@example.com"}"#).unwrap();
        let t = Tokens::from_json(&old).unwrap();
        assert_eq!((t.refresh_token.as_deref(), t.email.as_deref(), t.picture), (Some("r"), Some("me@example.com"), None));
    }

    #[test]
    fn loopback_returns_code_and_checks_state() {
        let lb = Loopback::bind().unwrap();
        assert_eq!(lb.redirect_uri(), format!("http://127.0.0.1:{}", lb.port()));
        let port = lb.port();
        let t = std::thread::spawn(move || {
            let fav = get(port, "/favicon.ico");
            let ok = get(port, "/?state=s%201&code=4%2F0Abc&scope=email");
            (fav, ok)
        });
        assert_eq!(lb.wait("s 1", Duration::from_secs(10)).unwrap(), "4/0Abc");
        let (fav, ok) = t.join().unwrap();
        assert!(fav.starts_with("HTTP/1.1 404"));
        assert!(ok.starts_with("HTTP/1.1 200") && ok.contains("Ferrow is linked"));

        let lb = Loopback::bind().unwrap();
        let port = lb.port();
        let t = std::thread::spawn(move || get(port, "/?state=evil&code=x"));
        assert_eq!(lb.wait("good", Duration::from_secs(10)), Err(DriveError::StateMismatch));
        t.join().unwrap();

        let lb = Loopback::bind().unwrap();
        let port = lb.port();
        let t = std::thread::spawn(move || get(port, "/?state=s&error=access_denied"));
        assert!(matches!(lb.wait("s", Duration::from_secs(10)), Err(DriveError::Auth { error, .. }) if error == "access_denied"));
        t.join().unwrap();

        let lb = Loopback::bind().unwrap();
        assert_eq!(lb.wait("s", Duration::from_millis(100)), Err(DriveError::Timeout));
    }
}
