//! Sync transport against a fake Google token endpoint + Drive v3 (`drive_server.py`, Python):
//! loopback OAuth with PKCE, token exchange, folder create/find, multipart create, media update,
//! paged list, download, refresh on 401 and on expiry. Needs `python3` on PATH.
#![cfg(feature = "sync-drive")]

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use ferrow_core::drive::{self, DriveClient, DriveError, Loopback, OAuthConfig, Pkce, Tokens};
use ferrow_core::sync::{self, Record, Snapshot};
use serde_json::{Value, json};

const SERVER: &str = include_str!("drive_server.py");

struct Server {
    child: Child,
    port: u16,
    log: PathBuf,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Server {
    fn start() -> Server {
        let dir = std::env::temp_dir().join(format!("ferrow-drive-it-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("drive_server.py");
        std::fs::write(&script, SERVER).unwrap();
        let port_file = dir.join("port");
        let log = dir.join("server.log");
        let child = Command::new("python3").arg(&script).arg(&port_file).arg(&log).stdout(Stdio::null()).spawn().expect("python3");
        let mut srv = Server { child, port: 0, log };
        let t = Instant::now();
        loop {
            if let Ok(port) = std::fs::read_to_string(&port_file).map(|s| s.trim().parse::<u16>()) {
                if let Ok(port) = port {
                    srv.port = port;
                    return srv;
                }
            }
            assert!(t.elapsed() < Duration::from_secs(15), "server did not start");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn base(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    fn log(&self) -> Vec<Value> {
        std::fs::read_to_string(&self.log).unwrap_or_default().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
    }

    fn post(&self, path: &str) {
        raw(self.port, &format!("POST {path} HTTP/1.1\r\nHost: x\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"));
    }
}

fn raw(port: u16, req: &str) -> String {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.write_all(req.as_bytes()).unwrap();
    let mut out = String::new();
    let _ = s.read_to_string(&mut out);
    out
}

fn snapshot(device: &str, note: &str) -> Vec<u8> {
    let s = Snapshot {
        device: device.into(),
        name: device.into(),
        platform: "macos".into(),
        written: 1,
        records: vec![Record::new("note", "n1", 5, json!({"text": note}))],
        locked_passwords: 0,
    };
    sync::encode(&s, None).unwrap()
}

#[test]
fn drive_transport_end_to_end() {
    for k in ["http_proxy", "https_proxy", "all_proxy", "HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"] {
        // SAFETY: the only test in this binary; no other thread reads the environment.
        unsafe { std::env::remove_var(k) };
    }
    let srv = Server::start();
    let base = srv.base();
    let cfg = OAuthConfig { client_id: "cid".into(), client_secret: Some("csec".into()), auth_url: format!("{base}/auth"), token_url: format!("{base}/token") };

    // 1. Link: loopback redirect + PKCE + token exchange.
    let lb = Loopback::bind().unwrap();
    let pkce = Pkce::new().unwrap();
    let state = drive::random_state().unwrap();
    let url = drive::auth_url(&cfg, &lb.redirect_uri(), &pkce, &state);
    assert!(url.starts_with(&format!("{base}/auth?")));
    let port = lb.port();
    let st = state.clone();
    let browser = std::thread::spawn(move || raw(port, &format!("GET /?state={st}&code=good-code&scope=x HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")));
    let code = lb.wait(&state, Duration::from_secs(10)).unwrap();
    assert!(browser.join().unwrap().contains("Ferrow is linked"));
    assert_eq!(code, "good-code");
    let tokens = drive::exchange_code(&cfg, &code, &pkce.verifier, &lb.redirect_uri()).unwrap();
    assert_eq!(tokens.refresh_token.as_deref(), Some("rt-1"));
    assert_eq!(tokens.email.as_deref(), Some("user@example.com"));
    assert!(tokens.expires_at > 0);
    let t = Tokens::from_json(&tokens.to_json()).unwrap();
    assert_eq!(t, tokens);
    let log = srv.log();
    let form = &log.last().unwrap()["form"];
    assert_eq!(form["grant_type"], "authorization_code");
    assert_eq!(form["code_verifier"], pkce.verifier.as_str());
    assert_eq!(form["redirect_uri"], lb.redirect_uri().as_str());
    assert_eq!(form["client_id"], "cid");
    assert_eq!(form["client_secret"], "csec");
    let first_token = tokens.access_token.clone();

    // Account photo: address from the ID token, or from userinfo; the download sends no token and
    // takes images only.
    let photo = tokens.picture.clone().unwrap();
    assert_eq!(photo, format!("{base}/photo.png"));
    let img = drive::fetch_photo(&photo, Some(&base)).unwrap();
    assert_eq!(drive::photo_type(&img), Some("image/png"));
    let last = srv.log().pop().unwrap();
    assert_eq!((last["path"].as_str(), last["auth"].is_null()), (Some("/photo.png"), true));
    assert!(matches!(drive::fetch_photo(&format!("{base}/photo.svg"), Some(&base)), Err(DriveError::BadResponse(_))));
    assert!(drive::fetch_photo(&photo, None).is_err(), "plain http only for the test server");
    assert_eq!(drive::userinfo_picture(&first_token, Some(&base)).unwrap().as_deref(), Some(photo.as_str()));
    assert!(matches!(drive::userinfo_picture("wrong", Some(&base)), Err(DriveError::Http { status: 401, .. })));

    let mut c = DriveClient::new(cfg.clone(), tokens).with_bases(&format!("{base}/drive/v3"), &format!("{base}/upload/drive/v3"));

    // 2. Folder: created once, then found.
    let folder = c.find_or_create_folder(drive::FOLDER_NAME).unwrap();
    assert_eq!(c.find_or_create_folder(drive::FOLDER_NAME).unwrap(), folder);
    let log = srv.log();
    let creates: Vec<_> = log.iter().filter(|e| e["method"] == "POST" && e["path"] == "/drive/v3/files").collect();
    assert_eq!(creates.len(), 1);
    assert_eq!(creates[0]["meta"]["name"], "Ferrow Sync");
    assert_eq!(creates[0]["meta"]["mimeType"], "application/vnd.google-apps.folder");
    let lookup = log.iter().find(|e| e["method"] == "GET" && e["path"] == "/drive/v3/files").unwrap();
    assert_eq!(lookup["query"]["q"], "mimeType='application/vnd.google-apps.folder' and name='Ferrow Sync' and trashed=false");
    assert_eq!(lookup["auth"], format!("Bearer {first_token}"));

    // 3. Create device files (multipart), list them across pages (server pages by 2).
    assert!(c.list(&folder).unwrap().is_empty());
    let a1 = snapshot("dev-a", "first");
    let fa = c.put_device_file(&folder, &[], "dev-a", &a1).unwrap();
    assert_eq!(fa.name, "ferrow-dev-a.sync");
    assert_eq!(fa.size, Some(a1.len() as u64));
    c.put_device_file(&folder, &[], "dev-b", &snapshot("dev-b", "b")).unwrap();
    c.put_device_file(&folder, &[], "dev-c", &snapshot("dev-c", "c")).unwrap();
    let files = c.list(&folder).unwrap();
    assert_eq!(files.len(), 3);
    assert!(files.iter().all(|f| f.md5.as_deref().is_some_and(|m| m.len() == 32) && !f.modified_time.is_empty()));
    let mut devs: Vec<_> = files.iter().filter_map(|f| drive::device_of(&f.name)).collect();
    devs.sort();
    assert_eq!(devs, ["dev-a", "dev-b", "dev-c"]);
    let log = srv.log();
    let up: Vec<_> = log.iter().filter(|e| e["path"] == "/upload/drive/v3/files").collect();
    assert_eq!(up.len(), 3);
    assert_eq!(up[0]["meta"]["parents"], json!([folder]));
    assert_eq!(up[0]["meta"]["name"], "ferrow-dev-a.sync");
    assert!(up[0]["content_type"].as_str().unwrap().starts_with("multipart/related; boundary="));
    let lists: Vec<_> = log.iter().filter(|e| e["method"] == "GET" && e["query"]["q"] == format!("'{folder}' in parents and trashed=false")).collect();
    assert!(lists.iter().any(|e| e["query"]["pageToken"] == "2"), "second page requested");

    // 4. Update dev-a in place (PATCH, same id, no new create), then download.
    let a2 = snapshot("dev-a", "second");
    let fa2 = c.put_device_file(&folder, &files, "dev-a", &a2).unwrap();
    assert_eq!(fa2.id, fa.id);
    assert_ne!(fa2.md5, fa.md5);
    let log = srv.log();
    let patch = log.iter().rev().find(|e| e["method"] == "PATCH").unwrap();
    assert_eq!(patch["path"], format!("/upload/drive/v3/files/{}", fa.id));
    assert_eq!(patch["query"]["uploadType"], "media");
    assert_eq!(patch["content_type"], "application/octet-stream");
    assert_eq!(log.iter().filter(|e| e["path"] == "/upload/drive/v3/files").count(), 3, "no second create");
    let got = c.download(&fa.id).unwrap();
    assert_eq!(got, a2);
    assert_eq!(sync::decode(&got, None).unwrap().records[0].data["text"], "second");

    // 5. Refresh on 401: revoke all access tokens, the next call refreshes once and retries.
    srv.post("/_expire");
    let before = srv.log().len();
    assert_eq!(c.list(&folder).unwrap().len(), 3);
    let after = &srv.log()[before..];
    assert_eq!(after[0]["status"], 401);
    assert_eq!(after[1]["path"], "/token");
    assert_eq!(after[1]["form"]["grant_type"], "refresh_token");
    assert_eq!(after[1]["form"]["refresh_token"], "rt-1");
    assert_eq!(after[2]["status"], 200);
    assert_ne!(c.tokens().access_token, first_token);
    assert_eq!(c.tokens().refresh_token.as_deref(), Some("rt-1"), "refresh keeps the refresh token");
    assert_eq!(c.tokens().email.as_deref(), Some("user@example.com"));
    assert!(c.tokens().picture.is_some(), "a refresh keeps the photo address");

    // 6. Refresh before the call when the token is about to expire.
    let mut stale = c.tokens().clone();
    stale.expires_at = 0;
    let mut c2 = DriveClient::new(cfg.clone(), stale).with_bases(&format!("{base}/drive/v3"), &format!("{base}/upload/drive/v3"));
    let before = srv.log().len();
    c2.download(&fa.id).unwrap();
    let after = &srv.log()[before..];
    assert_eq!(after[0]["path"], "/token");
    assert_eq!(after[1]["status"], 200);
    assert_eq!(after.len(), 2);

    // 7. Revoked refresh token and a token without refresh: clear errors.
    assert!(matches!(drive::refresh(&cfg, "bad"), Err(DriveError::Auth { error, .. }) if error == "invalid_grant"));
    let r = drive::refresh(&cfg, "rt-1").unwrap();
    assert_eq!(r.refresh_token.as_deref(), Some("rt-1"));
    srv.post("/_expire");
    let mut c3 = DriveClient::new(cfg, Tokens { access_token: "dead".into(), refresh_token: None, expires_at: i64::MAX, ..Tokens::default() })
        .with_bases(&format!("{base}/drive/v3"), &format!("{base}/upload/drive/v3"));
    assert!(matches!(c3.list(&folder), Err(DriveError::Http { status: 401, .. })));
}
