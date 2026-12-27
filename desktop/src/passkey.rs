//! Ferrow's own passkeys (macOS). WKWebView only reaches the system's passkeys in apps that carry Apple's
//! `web-browser.public-key-credential` entitlement, which an ad-hoc signed build cannot have, so sites
//! that ask for a passkey failed at once. Ferrow keeps passkeys itself, next to the passwords: the
//! private key is sealed in the vault, and every use asks the system who is at the computer.
//!
//! The page script only carries requests and answers. The origin comes from the webview, the client
//! data is built here, and nothing is offered in incognito tabs, frames or plain-http pages.
//! A sign-in Ferrow has no passkey for can use the one of a phone (`hybrid.rs`); every other request goes on
//! to WebKit unchanged.

use crate::pw_ui::PwEv;
use crate::secure::{self, Check};
use crate::vault::{self, Passkey, Vault};
use crate::App;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use base64::Engine;
use p256::ecdsa::{signature::Signer, Signature, SigningKey};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

const ES256: i64 = -7;
/// Refused prompts per page load before the page gets no more of them.
const MAX_NO: u32 = 3;

/// SubjectPublicKeyInfo header of an uncompressed P-256 point.
const SPKI: [u8; 26] = [
    0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x03,
    0x42, 0x00,
];

/// Top frame of tabs and popup windows, before the page's own scripts.
const SCRIPT: &str = r#"(function(){
if(window.top!==window||!window.isSecureContext||!window.PublicKeyCredential||!navigator.credentials||!(window.webkit&&webkit.messageHandlers&&webkit.messageHandlers.ipc))return;
var C=CredentialsContainer.prototype,get0=C.get,create0=C.create,P=PublicKeyCredential,wait={},n=0,port=webkit.messageHandlers.ipc,post=port.postMessage.bind(port);
function u8(b){return b instanceof ArrayBuffer?new Uint8Array(b):new Uint8Array(b.buffer,b.byteOffset,b.byteLength)}
function enc(b){var a=u8(b),s='',i;for(i=0;i<a.length;i++)s+=String.fromCharCode(a[i]);return btoa(s).replace(/\+/g,'-').replace(/\//g,'_').replace(/=+$/,'')}
function dec(t){var s=atob(t.replace(/-/g,'+').replace(/_/g,'/')),a=new Uint8Array(s.length),i;for(i=0;i<s.length;i++)a[i]=s.charCodeAt(i);return a.buffer}
function ids(l){return Array.prototype.map.call(l||[],function(c){return enc(c.id)})}
// Can a phone hold one of these, or is a key on the USB port meant?
function phone(l){return !l||!l.length||Array.prototype.some.call(l,function(c){var t=c.transports;return !t||!t.length||t.indexOf('hybrid')>=0||t.indexOf('internal')>=0})}
function err(name,text){return new DOMException(text||'The operation either timed out or was not allowed.',name)}
function def(o,m){Object.keys(m).forEach(function(k){Object.defineProperty(o,k,{value:m[k],enumerable:true})});return o}
function ask(kind,data,signal){return new Promise(function(ok,no){
 if(signal&&signal.aborted)return no(signal.reason||err('AbortError','Aborted'));
 var id=++n;wait[id]={ok:ok,no:no};
 if(signal)signal.addEventListener('abort',function(){if(wait[id]){delete wait[id];post(JSON.stringify({t:'pk',k:'stop',id:id}));no(signal.reason||err('AbortError','Aborted'))}});
 post(JSON.stringify({t:'pk',k:kind,id:id,data:JSON.stringify(data)}))})}
Object.defineProperty(window,'__ferrowPk',{value:function(origin,id,r){var w=wait[id];if(!w||origin!==location.origin)return;delete wait[id];w.ok(r)}});
function cred(r,proto,resp,json){
 var from=r.cross?'cross-platform':'platform',raw=dec(r.id),x=Object.create(P.prototype),y=Object.create(proto);def(y,resp);
 def(x,{id:r.id,rawId:raw,type:'public-key',authenticatorAttachment:from,response:y,
  getClientExtensionResults:function(){return r.ext||{}},
  toJSON:function(){return {id:r.id,rawId:r.id,type:'public-key',authenticatorAttachment:from,response:json,clientExtensionResults:r.ext||{}}}});return x}
C.get=function get(o){var self=this,p=o&&o.publicKey;
 if(!p)return get0.call(self,o);
 // Autofill sign-in is not offered: like a browser without a matching passkey, wait until the page aborts.
 if(o.mediation==='conditional')return new Promise(function(ok,no){var g=o.signal;if(!g)return;
  function stop(){no(g.reason||err('AbortError','Aborted'))}if(g.aborted)stop();else g.addEventListener('abort',stop)});
 return ask('get',{rp:p.rpId||location.hostname,challenge:enc(p.challenge),allow:ids(p.allowCredentials),phone:phone(p.allowCredentials)},o.signal).then(function(r){
  if(r.none)return get0.call(self,o);
  if(r.error)throw err(r.error,r.text);
  return cred(r,AuthenticatorAssertionResponse.prototype,{clientDataJSON:dec(r.client),authenticatorData:dec(r.auth),signature:dec(r.sig),userHandle:r.user?dec(r.user):null},
   {clientDataJSON:r.client,authenticatorData:r.auth,signature:r.sig,userHandle:r.user||undefined})})};
C.create=function create(o){var self=this,p=o&&o.publicKey;
 if(!p)return create0.call(self,o);
 var s=p.authenticatorSelection||{};
 return ask('create',{rp:(p.rp&&p.rp.id)||location.hostname,challenge:enc(p.challenge),user:enc(p.user.id),name:String(p.user.name||''),
  algs:Array.prototype.map.call(p.pubKeyCredParams||[],function(a){return a.alg}),exclude:ids(p.excludeCredentials),
  cross:s.authenticatorAttachment==='cross-platform',props:!!(p.extensions&&p.extensions.credProps)},o.signal).then(function(r){
  if(r.none)return create0.call(self,o);
  if(r.error)throw err(r.error,r.text);
  var t=['internal'];
  return cred(r,AuthenticatorAttestationResponse.prototype,{clientDataJSON:dec(r.client),attestationObject:dec(r.att),getTransports:function(){return t.slice()},
   getAuthenticatorData:function(){return dec(r.auth)},getPublicKey:function(){return dec(r.spki)},getPublicKeyAlgorithm:function(){return -7}},
   {clientDataJSON:r.client,attestationObject:r.att,authenticatorData:r.auth,publicKey:r.spki,publicKeyAlgorithm:-7,transports:t})})};
P.isUserVerifyingPlatformAuthenticatorAvailable=function(){return Promise.resolve(true)};
// Google refuses to create passkeys in a Safari-like browser that answers false here.
P.isConditionalMediationAvailable=function(){return Promise.resolve(true)};
})();"#;

/// Script for a new tab. The Windows engine has the system's passkeys already.
pub fn page_script(private: bool) -> Option<&'static str> {
    (cfg!(target_os = "macos") && !private).then_some(SCRIPT)
}

#[derive(Deserialize)]
struct Get {
    rp: String,
    challenge: String,
    #[serde(default)]
    allow: Vec<String>,
    /// The site accepts passkeys of other devices.
    #[serde(default)]
    #[cfg_attr(not(all(target_os = "macos", feature = "phone")), allow(dead_code))]
    phone: bool,
}

#[derive(Deserialize)]
struct Create {
    rp: String,
    challenge: String,
    user: String,
    name: String,
    algs: Vec<i64>,
    #[serde(default)]
    exclude: Vec<String>,
    #[serde(default)]
    cross: bool,
    #[serde(default)]
    props: bool,
}

/// May a page of `origin` use passkeys of `rp`? Its own host or a parent domain that is not a public suffix.
fn rp_ok(origin: &str, rp: &str) -> bool {
    let host = vault::host(origin);
    let local = host == "localhost" && origin.starts_with("http://");
    if !(origin.starts_with("https://") || local) || rp.is_empty() || host.parse::<std::net::IpAddr>().is_ok() {
        return false;
    }
    host == rp || (host.ends_with(&format!(".{rp}")) && vault::site(rp).is_some())
}

fn no(name: &str, text: &str) -> Value {
    json!({"error": name, "text": text})
}

pub fn refused() -> Value {
    no("NotAllowedError", "The operation either timed out or was not allowed.")
}

/// Names come from the site: one short line in the system's dialog.
fn plain(s: &str) -> String {
    s.chars().filter(|c| !c.is_control() && !matches!(*c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')).take(64).collect()
}

fn client_data(kind: &str, challenge: &str, origin: &str) -> Option<Vec<u8>> {
    let c = B64.decode(challenge).ok().filter(|c| !c.is_empty())?;
    Some(format!(r#"{{"type":"{kind}","challenge":"{}","origin":{},"crossOrigin":false}}"#, B64.encode(c), json!(origin)).into_bytes())
}

/// RP hash, flags, counter 0 (Ferrow keeps none).
fn auth_data(rp: &str, flags: u8) -> Vec<u8> {
    let mut a = Sha256::digest(rp.as_bytes()).to_vec();
    a.push(flags);
    a.extend_from_slice(&[0; 4]);
    a
}

fn signing_key(hex: &str) -> Option<SigningKey> {
    let mut b = Zeroizing::new([0u8; 32]);
    if hex.len() != 64 || !hex.is_ascii() {
        return None;
    }
    for (i, x) in b.iter_mut().enumerate() {
        *x = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()?;
    }
    SigningKey::from_slice(b.as_slice()).ok()
}

fn point(k: &SigningKey) -> Vec<u8> {
    k.verifying_key().to_encoded_point(false).as_bytes().to_vec()
}

/// Everything a new passkey answers with; `id` is the raw credential id.
fn attest(k: &SigningKey, id: &[u8], rp: &str, client: &[u8]) -> Value {
    let p = point(k);
    let mut auth = auth_data(rp, 0x45); // present, verified, attested data
    auth.extend_from_slice(&[0; 16]);
    auth.extend_from_slice(&(id.len() as u16).to_be_bytes());
    auth.extend_from_slice(id);
    // COSE key {1: 2, 3: -7, -1: 1, -2: x, -3: y}
    auth.extend_from_slice(&[0xa5, 0x01, 0x02, 0x03, 0x26, 0x20, 0x01, 0x21, 0x58, 0x20]);
    auth.extend_from_slice(&p[1..33]);
    auth.extend_from_slice(&[0x22, 0x58, 0x20]);
    auth.extend_from_slice(&p[33..65]);
    // CBOR {"fmt": "none", "attStmt": {}, "authData": bytes}
    let mut att = vec![0xa3, 0x63];
    att.extend_from_slice(b"fmt\x64none\x67attStmt\xa0\x68authData\x58");
    att.push(auth.len() as u8);
    att.extend_from_slice(&auth);
    let mut spki = SPKI.to_vec();
    spki.extend_from_slice(&p);
    json!({"id": B64.encode(id), "client": B64.encode(client), "auth": B64.encode(&auth), "att": B64.encode(att), "spki": B64.encode(spki)})
}

fn assert(k: &SigningKey, pk: &Passkey, client: &[u8]) -> Value {
    let auth = auth_data(&pk.rp, 0x05);
    let mut signed = auth.clone();
    signed.extend_from_slice(&Sha256::digest(client));
    let sig: Signature = k.sign(&signed);
    json!({"id": pk.cred, "client": B64.encode(client), "auth": B64.encode(auth), "sig": B64.encode(sig.to_der().as_bytes()), "user": pk.user})
}

/// Answers a `get`. `ask` is the system's user check and gets what the user is about to do.
fn get(v: &mut Vault, origin: &str, r: Get, ask: &mut dyn FnMut(&str) -> bool) -> Value {
    if !rp_ok(origin, &r.rp) {
        return no("SecurityError", "The relying party ID is not a registrable domain suffix of, nor equal to the current domain.");
    }
    let Some(client) = client_data("webauthn.get", &r.challenge, origin) else { return refused() };
    let all = v.passkeys(Some(&r.rp)).unwrap_or_default();
    // Last used first; a site that names passkeys gets only one of those.
    let Some(pk) = all.into_iter().find(|p| r.allow.is_empty() || r.allow.contains(&p.cred)) else { return json!({"none": true}) };
    if !ask(&format!("sign in to {} with the passkey of {}", vault::host(origin), plain(&pk.name))) {
        return refused();
    }
    let Some(k) = v.passkey_secret(pk.id).ok().and_then(|s| signing_key(&s)) else { return refused() };
    let out = assert(&k, &pk, &client);
    v.passkey_used(pk.id);
    out
}

/// Offer a phone for this request? `Some(true)` = this Mac has a passkey too, but the site names others as
/// well: only the user knows which one works (Google accepts a new passkey for some steps only after days).
#[cfg(all(target_os = "macos", feature = "phone"))]
fn phone(v: Option<&mut Vault>, origin: &str, r: &Get) -> Option<bool> {
    if !r.phone || !rp_ok(origin, &r.rp) || client_data("webauthn.get", &r.challenge, origin).is_none() {
        return None;
    }
    let here = v.and_then(|v| v.passkeys(Some(&r.rp)).ok()).unwrap_or_default();
    let has = |id: &String| here.iter().any(|p| p.cred == *id);
    if r.allow.is_empty() {
        return here.is_empty().then_some(false);
    }
    if r.allow.iter().any(has) { (!r.allow.iter().all(has)).then_some(true) } else { Some(false) }
}

#[cfg(all(target_os = "macos", feature = "phone"))]
pub fn hash(b: &[u8]) -> [u8; 32] {
    Sha256::digest(b).into()
}

/// A phone's answer for the page.
#[cfg(all(target_os = "macos", feature = "phone"))]
pub fn signed(client: &[u8], s: &crate::hybrid::Signed) -> Value {
    let mut out = json!({"id": B64.encode(&s.id), "client": B64.encode(client), "auth": B64.encode(&s.auth), "sig": B64.encode(&s.sig), "cross": true});
    if let Some(u) = &s.user {
        out["user"] = json!(B64.encode(u));
    }
    out
}

fn create(v: &mut Vault, origin: &str, r: Create, ask: &mut dyn FnMut(&str) -> bool) -> Value {
    if !rp_ok(origin, &r.rp) {
        return no("SecurityError", "The relying party ID is not a registrable domain suffix of, nor equal to the current domain.");
    }
    // Security keys and other algorithms: WebKit's own way.
    if r.cross || !(r.algs.is_empty() || r.algs.contains(&ES256)) {
        return json!({"none": true});
    }
    let Some(client) = client_data("webauthn.create", &r.challenge, origin) else { return refused() };
    if B64.decode(&r.user).map_or(true, |u| u.is_empty() || u.len() > 64) || r.name.len() > 512 {
        return no("TypeError", "The user id is not valid.");
    }
    if !ask(&format!("save a passkey for {} on {}", plain(&r.name), vault::host(origin))) {
        return refused();
    }
    let known = v.passkeys(Some(&r.rp)).unwrap_or_default();
    if known.iter().any(|p| r.exclude.contains(&p.cred)) {
        return no("InvalidStateError", "A passkey of this account is already saved.");
    }
    let (Ok(id), Ok(seed)) = (vault::random::<16>(), vault::random::<32>().map(Zeroizing::new)) else { return refused() };
    let Ok(k) = SigningKey::from_slice(seed.as_slice()) else { return refused() };
    let hex = Zeroizing::new(seed.iter().map(|b| format!("{b:02x}")).collect::<String>());
    if v.passkey_add(&B64.encode(id), &r.rp, &r.user, &r.name, &hex).is_err() {
        return refused();
    }
    let mut out = attest(&k, &id, &r.rp, &client);
    if r.props {
        out["ext"] = json!({"credProps": {"rk": true}});
    }
    out
}

impl App {
    /// Message `pk` of the page script: `k` get/create, `id` the page's request, `data` its options.
    pub fn on_pk_msg(&mut self, tab: u32, kind: &str, id: u32, data: &str, uri: &str) {
        let Some(origin) = self.pk_origin(tab) else { return };
        if vault::origin(uri).as_deref() != Some(origin.as_str()) || data.len() > 64 * 1024 {
            return;
        }
        if kind == "stop" {
            #[cfg(all(target_os = "macos", feature = "phone"))]
            self.phone_gone(tab, Some(id));
            return;
        }
        // One at a time, so a page cannot line up prompts.
        if self.pk_busy(tab, true) {
            return self.pk_answer(tab, &origin, id, &no("NotAllowedError", "Another passkey request is open."));
        }
        #[cfg(not(all(target_os = "macos", feature = "phone")))]
        let phone = false;
        // Only for the page the user looks at.
        #[cfg(all(target_os = "macos", feature = "phone"))]
        let phone = crate::hybrid_mac::ready() && (crate::page_popup::view(tab).is_some() || crate::page_popup::FRONT.load(std::sync::atomic::Ordering::Relaxed) == tab);
        self.pk_run(tab, origin, id, kind.to_string(), data.to_string(), phone);
    }

    /// Answers a request from the store; `phone` = or with a phone.
    pub fn pk_run(&mut self, tab: u32, origin: String, id: u32, kind: String, data: String, phone: bool) {
        let blocked = self.pk_refused(tab, false) >= MAX_NO;
        self.pw_job(move |w| {
            #[cfg(all(target_os = "macos", feature = "phone"))]
            if let Some((r, choose)) = (phone && !blocked && kind == "get").then(|| serde_json::from_str::<Get>(&data).ok()).flatten().and_then(|r| {
                let choose = self::phone(w.vault().ok(), &origin, &r)?;
                Some((r, choose))
            }) {
                let client = client_data("webauthn.get", &r.challenge, &origin).unwrap_or_default();
                let allow = r.allow.iter().filter_map(|a| B64.decode(a).ok()).collect();
                let need = crate::hybrid_mac::Need { tab, id, data, host: vault::host(&origin).to_string(), rp: r.rp, client, allow, origin };
                return w.send(PwEv::Phone(crate::hybrid_mac::PhoneEv::Need(Box::new(need), choose)));
            }
            #[cfg(not(all(target_os = "macos", feature = "phone")))]
            let _ = phone;
            let mut said_no = false;
            let window = w.window;
            let mut ask = |why: &str| {
                let ok = !blocked && secure::check_user(why, window) == Check::Ok;
                said_no |= !ok;
                ok
            };
            let out = match w.vault() {
                Ok(v) => match kind.as_str() {
                    "get" => serde_json::from_str(&data).map(|r| get(v, &origin, r, &mut ask)),
                    "create" => serde_json::from_str(&data).map(|r| create(v, &origin, r, &mut ask)),
                    _ => Ok(refused()),
                }
                .unwrap_or_else(|_| refused()),
                // No store: as if Ferrow had no passkeys.
                Err(_) => json!({"none": true}),
            };
            w.send(PwEv::Passkey(tab, origin, id, out, said_no));
            if kind == "create" {
                w.push();
            }
        });
    }

    pub fn on_pk_done(&mut self, tab: u32, origin: &str, id: u32, out: &Value, said_no: bool) {
        self.pk_busy(tab, false);
        if said_no {
            self.pk_refused(tab, true);
        }
        self.pk_answer(tab, origin, id, out);
    }

    /// The answer goes only to a page of the origin that asked.
    fn pk_answer(&self, tab: u32, origin: &str, id: u32, out: &Value) {
        if self.pk_origin(tab).as_deref() != Some(origin) {
            return;
        }
        let js = format!("window.__ferrowPk&&window.__ferrowPk({},{id},{out})", json!(origin));
        #[cfg(target_os = "macos")]
        if let Some((v, _)) = crate::page_popup::view(tab) {
            // SAFETY: plain call on the main thread, no completion block.
            return unsafe { v.evaluateJavaScript_completionHandler(&objc2_foundation::NSString::from_str(&js), None) };
        }
        if let Some((v, _)) = self.pw_tab(tab) {
            let _ = v.evaluate_script(&js);
        }
    }

    /// The origin a tab or popup window shows now.
    pub fn pk_origin(&self, tab: u32) -> Option<String> {
        #[cfg(target_os = "macos")]
        if let Some((_, url)) = crate::page_popup::view(tab) {
            return vault::origin(&url).filter(|o| !crate::is_internal(o));
        }
        self.pw_tab(tab).map(|(_, o)| o)
    }

    /// The window that shows a tab or popup.
    #[cfg(all(target_os = "macos", feature = "phone"))]
    pub fn pk_window(&self, tab: u32) -> Option<objc2::rc::Retained<objc2_app_kit::NSWindow>> {
        use wry::WebViewExtMacOS;
        match crate::page_popup::view(tab) {
            Some((v, _)) => v.window(),
            None => self.pw_tab(tab)?.0.webview().window(),
        }
    }

    /// Message of a popup window: passkeys only.
    #[cfg(target_os = "macos")]
    pub fn on_popup_ipc(&mut self, id: u32, body: &str, uri: &str) {
        if let Ok(m) = serde_json::from_str::<crate::Msg>(body) {
            if m.t == "pk" {
                self.on_pk_msg(id, &m.k, m.id, &m.data, uri);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::{tests::*, Vault};
    use p256::ecdsa::{signature::Verifier, VerifyingKey};

    fn store(name: &str) -> Vault {
        Vault::open(&tmp(name), Box::new(MemKeys::default())).unwrap()
    }

    fn new(rp: &str, exclude: Vec<String>) -> Create {
        Create { rp: rp.into(), challenge: "AAECAw".into(), user: "dXNlcg".into(), name: "a@b.c".into(), algs: vec![-257, -7], exclude, cross: false, props: true }
    }

    #[test]
    fn relying_parties() {
        for (o, rp, ok) in [
            ("https://accounts.google.com", "google.com", true),
            ("https://accounts.google.com", "accounts.google.com", true),
            ("https://google.com", "accounts.google.com", false),
            ("https://evilgoogle.com", "google.com", false),
            ("https://a.co.uk", "co.uk", false),
            ("https://alice.github.io", "github.io", false),
            ("https://a.com", "com", false),
            ("https://a.com", "", false),
            ("http://a.com", "a.com", false),
            ("https://127.0.0.1", "127.0.0.1", false),
            ("http://localhost:8000", "localhost", true),
        ] {
            assert_eq!(rp_ok(o, rp), ok, "{o} {rp}");
        }
    }

    #[test]
    fn create_then_sign_in() {
        let mut w = store("pk-round");
        let (mut said, mut yes) = (Vec::new(), |_: &str| true);
        let c = create(&mut w, "https://accounts.example.com", new("example.com", vec![]), &mut |why| {
            said.push(why.to_string());
            true
        });
        assert_eq!(said, ["save a passkey for a@b.c on accounts.example.com"]);
        let (auth, spki) = (B64.decode(c["auth"].as_str().unwrap()).unwrap(), B64.decode(c["spki"].as_str().unwrap()).unwrap());
        assert_eq!(auth.len(), 37 + 16 + 2 + 16 + 77);
        assert_eq!(&auth[..32], Sha256::digest(b"example.com").as_slice());
        assert!(B64.decode(c["att"].as_str().unwrap()).unwrap().ends_with(&auth));
        assert_eq!(c["ext"]["credProps"]["rk"], true);

        let ask = |allow: Vec<String>| Get { rp: "example.com".into(), challenge: "_-8".into(), allow, phone: true };
        let g = get(&mut w, "https://www.example.com", ask(vec![c["id"].as_str().unwrap().into()]), &mut yes);
        let client = B64.decode(g["client"].as_str().unwrap()).unwrap();
        let v: Value = serde_json::from_slice(&client).unwrap();
        assert_eq!((v["type"].as_str(), v["challenge"].as_str(), v["origin"].as_str()), (Some("webauthn.get"), Some("_-8"), Some("https://www.example.com")));
        assert_eq!(g["user"], "dXNlcg");
        let mut signed = B64.decode(g["auth"].as_str().unwrap()).unwrap();
        signed.extend_from_slice(&Sha256::digest(&client));
        let key = VerifyingKey::from_sec1_bytes(&spki[26..]).unwrap();
        key.verify(&signed, &Signature::from_der(&B64.decode(g["sig"].as_str().unwrap()).unwrap()).unwrap()).unwrap();

        // Not this passkey, not this site: WebKit goes on. A second one for the account: refused by name.
        assert_eq!(get(&mut w, "https://www.example.com", ask(vec!["AAAA".into()]), &mut yes)["none"], true);
        assert_eq!(get(&mut w, "https://other.com", ask(vec![]), &mut yes)["error"], "SecurityError");
        let again = create(&mut w, "https://example.com", new("example.com", vec![c["id"].as_str().unwrap().into()]), &mut yes);
        assert_eq!(again["error"], "InvalidStateError");
    }

    #[test]
    fn nothing_without_the_user() {
        let mut w = store("pk-no");
        let (mut yes, mut never) = (|_: &str| true, |_: &str| false);
        assert_eq!(create(&mut w, "https://a.com", new("a.com", vec![]), &mut never)["error"], "NotAllowedError");
        assert!(w.passkeys(None).unwrap().is_empty());
        create(&mut w, "https://a.com", new("a.com", vec![]), &mut yes);
        let g = get(&mut w, "https://a.com", Get { rp: "a.com".into(), challenge: "AA".into(), allow: vec![], phone: true }, &mut never);
        assert_eq!((g["error"].as_str(), g.get("sig")), (Some("NotAllowedError"), None));
    }

    #[test]
    fn names_stay_on_one_line() {
        assert_eq!(plain("a\n\u{202e}b"), "ab");
        assert_eq!(plain(&"x".repeat(500)).len(), 64);
        assert!(page_script(true).is_none(), "incognito gets no script");
    }
}
