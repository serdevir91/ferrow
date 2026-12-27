//! Passkeys of a phone (macOS): the QR code other browsers show for "use a phone or tablet". Apple offers this
//! only to apps with the entitlement `passkey.rs` tells about, so Ferrow speaks the protocol itself: FIDO's
//! hybrid transport ("caBLE v2"), the computer's side of it.
//!
//! 1. The QR code holds a fresh public key and a secret, both for one request.
//! 2. The phone sends a Bluetooth advert only the holder of the secret can read. It proves that the phone is
//!    near (a code shown on a phishing page far away does not work) and names a relay server.
//! 3. Both meet on Apple's or Google's relay. The traffic is encrypted end to end (Noise): the relay learns
//!    neither the site nor the answer.
//! 4. The phone asks its owner and signs. Its private key stays there; nothing is saved here.
//!
//! This file is the protocol; Bluetooth and the window with the code are in `hybrid_mac.rs`.

use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use aes::cipher::{generic_array::GenericArray, BlockDecrypt, KeyInit};
use hmac::{Hmac, Mac};
use p256::elliptic_curve::sec1::ToEncodedPoint;
use sha2::{Digest, Sha256};
use tungstenite::{stream::MaybeTlsStream, Message, WebSocket};
use zeroize::Zeroizing;

/// The whole request, from the code on the screen to the answer.
pub const LIMIT: Duration = Duration::from_secs(180);
const NOISE: &str = "Noise_KNpsk0_P256_AESGCM_SHA256";
/// A Noise message is never longer.
const FRAME: usize = 65535;

/// Why there is no answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// The user pressed Cancel, or the page went away.
    Stopped,
    TimedOut,
    BluetoothOff,
    BluetoothRefused,
    BluetoothFailed,
    /// The relay cannot be reached or hung up.
    Network,
    /// The phone speaks something else than expected.
    Protocol,
    NoPasskey,
    /// Refused on the phone.
    Refused,
}

impl End {
    pub fn text(self) -> &'static str {
        match self {
            End::Stopped => "Cancelled.",
            End::TimedOut => "This took too long. Close this and try again.",
            End::BluetoothOff => "Bluetooth is off on this Mac. Turn it on and try again: it proves that your phone is near.",
            End::BluetoothRefused => "Ferrow may not use Bluetooth. Allow it in System Settings > Privacy & Security > Bluetooth, then try again.",
            End::BluetoothFailed => "Bluetooth does not work on this Mac right now.",
            End::Network => "The connection to your phone was lost. Check the internet on both and try again.",
            End::Protocol => "Your phone sent an answer Ferrow does not understand.",
            End::NoPasskey => "Your phone has no passkey for this site.",
            End::Refused => "The request was refused on your phone.",
        }
    }
}

/// What the site asks: relying party, SHA-256 of the client data, credential ids it accepts (empty = any).
pub struct Request {
    pub rp: String,
    pub client_hash: [u8; 32],
    pub allow: Vec<Vec<u8>>,
}

/// The phone's answer.
#[derive(Debug, PartialEq, Eq)]
pub struct Signed {
    pub id: Vec<u8>,
    pub auth: Vec<u8>,
    pub sig: Vec<u8>,
    pub user: Option<Vec<u8>>,
}

// ---- CBOR: the part CTAP2 uses

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Cbor {
    /// Integers, negative ones too.
    Int(i64),
    Bytes(Vec<u8>),
    Text(String),
    List(Vec<Cbor>),
    Map(BTreeMap<Cbor, Cbor>),
    Bool(bool),
    /// null, floats: read, never used.
    Other,
}

fn head(out: &mut Vec<u8>, major: u8, n: u64) {
    let m = major << 5;
    match n {
        0..=23 => out.push(m | n as u8),
        24..=0xff => out.extend([m | 24, n as u8]),
        0x100..=0xffff => {
            out.push(m | 25);
            out.extend((n as u16).to_be_bytes());
        }
        0x1_0000..=0xffff_ffff => {
            out.push(m | 26);
            out.extend((n as u32).to_be_bytes());
        }
        _ => {
            out.push(m | 27);
            out.extend(n.to_be_bytes());
        }
    }
}

impl Cbor {
    /// Maps are written in the order of their keys, which is CTAP2's own for the small numbers and for
    /// `id` before `type`.
    fn write(&self, out: &mut Vec<u8>) {
        match self {
            Cbor::Int(n) if *n >= 0 => head(out, 0, *n as u64),
            Cbor::Int(n) => head(out, 1, !*n as u64),
            Cbor::Bytes(b) => {
                head(out, 2, b.len() as u64);
                out.extend(b);
            }
            Cbor::Text(t) => {
                head(out, 3, t.len() as u64);
                out.extend(t.as_bytes());
            }
            Cbor::List(l) => {
                head(out, 4, l.len() as u64);
                l.iter().for_each(|x| x.write(out));
            }
            Cbor::Map(m) => {
                head(out, 5, m.len() as u64);
                m.iter().for_each(|(k, v)| {
                    k.write(out);
                    v.write(out);
                });
            }
            Cbor::Bool(b) => out.push(if *b { 0xf5 } else { 0xf4 }),
            Cbor::Other => out.push(0xf6),
        }
    }

    fn bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        self.write(&mut out);
        out
    }

    /// The first item of `b`; what follows (padding) is left in `b`. The bytes come from outside: lengths are
    /// checked against what is there, and nesting is limited.
    fn read(b: &mut &[u8], depth: u8) -> Option<Cbor> {
        fn take<'a>(b: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
            let (a, rest) = b.split_at_checked(n)?;
            *b = rest;
            Some(a)
        }
        let first = *take(b, 1)?.first()?;
        let (major, low) = (first >> 5, first & 31);
        let n = match low {
            0..=23 => low as u64,
            24..=27 => take(b, 1 << (low - 24))?.iter().fold(0, |n, x| n << 8 | *x as u64),
            _ => return None,
        };
        let deeper = || depth.checked_sub(1);
        Some(match major {
            0 => Cbor::Int(i64::try_from(n).ok()?),
            1 => Cbor::Int(!i64::try_from(n).ok()?),
            2 => Cbor::Bytes(take(b, usize::try_from(n).ok()?)?.to_vec()),
            3 => Cbor::Text(String::from_utf8(take(b, usize::try_from(n).ok()?)?.to_vec()).ok()?),
            4 => {
                let d = deeper()?;
                // No reserve: `n` is not trusted, reading stops at the end of the bytes.
                Cbor::List((0..n).map(|_| Cbor::read(b, d)).collect::<Option<_>>()?)
            }
            5 => {
                let d = deeper()?;
                Cbor::Map((0..n).map(|_| Some((Cbor::read(b, d)?, Cbor::read(b, d)?))).collect::<Option<_>>()?)
            }
            7 if first == 0xf4 || first == 0xf5 => Cbor::Bool(first == 0xf5),
            7 => Cbor::Other,
            _ => return None,
        })
    }

    fn parse(mut b: &[u8]) -> Option<Cbor> {
        Cbor::read(&mut b, 8)
    }

    fn at(&self, key: Cbor) -> Option<&Cbor> {
        match self {
            Cbor::Map(m) => m.get(&key),
            _ => None,
        }
    }

    fn blob(&self) -> Option<&[u8]> {
        match self {
            Cbor::Bytes(b) => Some(b),
            _ => None,
        }
    }
}

fn text(s: &str) -> Cbor {
    Cbor::Text(s.into())
}

// ---- the code on the screen, the keys and the advert

/// Bytes as digits, 7 bytes in 17 digits: the QR code's number mode is denser than text.
fn digits(b: &[u8]) -> String {
    b.chunks(7)
        .map(|c| {
            let mut n = [0; 8];
            n[..c.len()].copy_from_slice(c);
            let width = [0, 3, 5, 8, 10, 13, 15, 17][c.len()];
            format!("{:0width$}", u64::from_le_bytes(n))
        })
        .collect()
}

fn derive(secret: &[u8], salt: Option<&[u8]>, purpose: u32) -> Zeroizing<[u8; 64]> {
    let mut out = Zeroizing::new([0; 64]);
    hkdf::Hkdf::<Sha256>::new(salt, secret).expand(&purpose.to_le_bytes(), out.as_mut_slice()).expect("64 bytes fit");
    out
}

/// The relay a phone names by number.
fn relay(n: u16) -> Option<String> {
    match n {
        0 => return Some("cable.ua5v.com".into()),
        1 => return Some("cable.auth.com".into()),
        2..=255 => return None,
        _ => {}
    }
    let mut seed = b"caBLEv2 tunnel server domain".to_vec();
    seed.extend(n.to_le_bytes());
    seed.push(0);
    let mut v = u64::from_le_bytes(Sha256::digest(seed)[..8].try_into().ok()?);
    let tld = [".com", ".org", ".net", ".info"][(v & 3) as usize];
    v >>= 2;
    let mut name = String::from("cable.");
    while v != 0 {
        name.push(b"abcdefghijklmnopqrstuvwxyz234567"[(v & 31) as usize] as char);
        v >>= 5;
    }
    Some(name + tld)
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// One code on the screen.
pub struct Code {
    key: p256::SecretKey,
    secret: Zeroizing<[u8; 16]>,
}

/// What a phone's advert says once it is read.
#[derive(Debug, PartialEq, Eq)]
struct Advert {
    plain: [u8; 16],
    relay: String,
    route: [u8; 3],
}

impl Code {
    pub fn new() -> Option<Code> {
        let seed = Zeroizing::new(crate::vault::random::<32>().ok()?);
        Some(Code { key: p256::SecretKey::from_slice(seed.as_slice()).ok()?, secret: Zeroizing::new(crate::vault::random::<16>().ok()?) })
    }

    /// Text of the QR code; `now` = Unix time.
    pub fn text(&self, now: u64) -> String {
        let map = [
            Cbor::Bytes(self.key.public_key().to_encoded_point(true).as_bytes().to_vec()),
            Cbor::Bytes(self.secret.to_vec()),
            Cbor::Int(2), // relays known by number
            Cbor::Int(now as i64),
            Cbor::Bool(false), // no linking of this computer for later
            text("ga"),        // sign in, not create
        ];
        let map = Cbor::Map(map.into_iter().enumerate().map(|(i, v)| (Cbor::Int(i as i64), v)).collect());
        format!("FIDO:/{}", digits(&map.bytes()))
    }

    /// Reads a Bluetooth advert; None when it is not from the phone that saw this code.
    fn advert(&self, data: &[u8]) -> Option<Advert> {
        let (sealed, tag) = data.get(..20)?.split_at(16);
        let keys = derive(&*self.secret, None, 1);
        let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(&keys[32..]).ok()?;
        mac.update(sealed);
        mac.verify_truncated_left(tag).ok()?;
        let mut block = GenericArray::clone_from_slice(sealed);
        aes::Aes256::new(GenericArray::from_slice(&keys[..32])).decrypt_block(&mut block);
        let plain: [u8; 16] = block.into();
        if plain[0] != 0 {
            return None;
        }
        Some(Advert { plain, relay: relay(u16::from_le_bytes([plain[14], plain[15]]))?, route: plain[11..14].try_into().ok()? })
    }

    pub fn hears(&self, data: &[u8]) -> bool {
        self.advert(data).is_some()
    }

    /// Path of this request on the relay.
    fn path(&self, a: &Advert) -> String {
        format!("/cable/connect/{}/{}", hex(&a.route), hex(&derive(&*self.secret, None, 2)[..16]))
    }
}

// ---- talking to the phone

/// Whole messages over the relay.
trait Pipe {
    fn send(&mut self, m: Vec<u8>) -> Result<(), End>;
    fn recv(&mut self) -> Result<Vec<u8>, End>;
}

/// The request as the phone's CTAP2 command `authenticatorGetAssertion`.
fn command(r: &Request, verify: bool) -> Vec<u8> {
    let mut m = BTreeMap::from([(Cbor::Int(1), text(&r.rp)), (Cbor::Int(2), Cbor::Bytes(r.client_hash.to_vec()))]);
    if !r.allow.is_empty() {
        let one = |id: &Vec<u8>| Cbor::Map(BTreeMap::from([(text("id"), Cbor::Bytes(id.clone())), (text("type"), text("public-key"))]));
        m.insert(Cbor::Int(3), Cbor::List(r.allow.iter().map(one).collect()));
    }
    if verify {
        m.insert(Cbor::Int(5), Cbor::Map(BTreeMap::from([(text("uv"), Cbor::Bool(true))])));
    }
    let mut out = vec![2];
    Cbor::Map(m).write(&mut out);
    out
}

/// The phone's answer to `command`: a status byte, then the map.
fn answer(r: &Request, b: &[u8]) -> Result<Signed, End> {
    match b.split_first() {
        Some((0, map)) => {
            let map = Cbor::parse(map).ok_or(End::Protocol)?;
            let blob = |n: i64| map.at(Cbor::Int(n)).and_then(Cbor::blob).map(<[u8]>::to_vec);
            let id = map.at(Cbor::Int(1)).and_then(|c| c.at(text("id"))).and_then(Cbor::blob).map(<[u8]>::to_vec);
            // A phone may leave the id out when the site named only one.
            let id = id.or_else(|| (r.allow.len() == 1).then(|| r.allow[0].clone())).ok_or(End::Protocol)?;
            let (auth, sig) = (blob(2).ok_or(End::Protocol)?, blob(3).ok_or(End::Protocol)?);
            let user = map.at(Cbor::Int(4)).and_then(|u| u.at(text("id"))).and_then(Cbor::blob).map(<[u8]>::to_vec);
            // For this site, with the user present, and a passkey the site asked for.
            let mine = auth.len() >= 37 && auth[..32] == Sha256::digest(r.rp.as_bytes())[..] && auth[32] & 1 == 1;
            if !mine || !(r.allow.is_empty() || r.allow.contains(&id)) {
                return Err(End::Protocol);
            }
            Ok(Signed { id, auth, sig, user })
        }
        // CTAP2_ERR_NO_CREDENTIALS
        Some((0x2e, _)) => Err(End::NoPasskey),
        // Denied, cancelled, no operation, timed out, not allowed, user verification failed.
        Some((0x27 | 0x2d | 0x2a | 0x2f | 0x30 | 0x3a | 0x3b | 0x3c, _)) => Err(End::Refused),
        _ => Err(End::Protocol),
    }
}

/// Handshake, request, answer. `connected` runs once the phone has proved that it saw the code.
fn talk(p: &mut dyn Pipe, code: &Code, a: &Advert, r: &Request, connected: &dyn Fn()) -> Result<Signed, End> {
    let bad = |_| End::Protocol;
    let psk = derive(&*code.secret, Some(&a.plain), 3);
    let psk: &[u8; 32] = psk[..32].try_into().expect("32 of 64");
    let key = Zeroizing::new(<[u8; 32]>::from(code.key.to_bytes()));
    let mut noise = snow::Builder::new(NOISE.parse().map_err(bad)?)
        .prologue(&[1])
        .and_then(|b| b.local_private_key(key.as_slice()))
        .and_then(|b| b.psk(0, psk))
        .and_then(|b| b.build_initiator())
        .map_err(bad)?;
    let mut buf = Zeroizing::new(vec![0; FRAME]);
    let n = noise.write_message(&[], &mut buf).map_err(bad)?;
    p.send(buf[..n].to_vec())?;
    noise.read_message(&p.recv()?, &mut buf).map_err(bad)?;
    let mut noise = noise.into_transport_mode().map_err(bad)?;

    // First what the phone can do, padded.
    let n = noise.read_message(&p.recv()?, &mut buf).map_err(bad)?;
    let info = Cbor::parse(&buf[..n]).and_then(|m| Cbor::parse(m.at(Cbor::Int(1))?.blob()?));
    let verify = info.as_ref().and_then(|i| i.at(Cbor::Int(4))?.at(text("uv"))) == Some(&Cbor::Bool(true));
    connected();

    // Frames: type (0 end, 1 CTAP, 2 news for later), content, zeros, number of zeros.
    let send = |noise: &mut snow::TransportState, p: &mut dyn Pipe, kind: u8, content: &[u8]| {
        let mut m = Zeroizing::new(vec![kind]);
        m.extend(content);
        let extra = 32 - m.len() % 32;
        let len = m.len() + extra;
        m.resize(len, 0);
        m[len - 1] = extra as u8 - 1;
        if len + 16 > FRAME {
            return Err(End::Protocol);
        }
        let mut out = vec![0; len + 16];
        let n = noise.write_message(&m, &mut out).map_err(bad)?;
        out.truncate(n);
        p.send(out)
    };
    send(&mut noise, p, 1, &command(r, verify))?;
    loop {
        let n = noise.read_message(&p.recv()?, &mut buf).map_err(bad)?;
        let zeros = *buf[..n].last().ok_or(End::Protocol)? as usize + 1;
        let m = n.checked_sub(zeros).and_then(|n| buf[..n].split_first()).ok_or(End::Protocol)?;
        match m {
            (1, content) => {
                let out = answer(r, content);
                let _ = send(&mut noise, p, 0, &[]);
                return out;
            }
            (2, _) => {}
            (0, _) => return Err(End::Refused),
            _ => return Err(End::Protocol),
        }
    }
}

struct Relay {
    ws: WebSocket<MaybeTlsStream<TcpStream>>,
    stop: Arc<AtomicBool>,
    until: Instant,
}

impl Pipe for Relay {
    fn send(&mut self, m: Vec<u8>) -> Result<(), End> {
        self.ws.send(Message::Binary(m.into())).map_err(|_| End::Network)
    }

    fn recv(&mut self) -> Result<Vec<u8>, End> {
        loop {
            if self.stop.load(Ordering::Relaxed) {
                return Err(End::Stopped);
            }
            if Instant::now() > self.until {
                return Err(End::TimedOut);
            }
            match self.ws.read() {
                Ok(Message::Binary(b)) => return Ok(b.to_vec()),
                Ok(Message::Close(_)) => return Err(End::Network),
                Ok(_) => {}
                // The read timeout: a chance to look at `stop`.
                Err(tungstenite::Error::Io(e)) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                Err(_) => return Err(End::Network),
            }
        }
    }
}

fn connect(host: &str, path: &str, test: Option<&str>, stop: Arc<AtomicBool>, until: Instant) -> Option<Relay> {
    let (at, url) = match test {
        Some(at) => (at.to_string(), format!("ws://{at}{path}")),
        None => (format!("{host}:443"), format!("wss://{host}{path}")),
    };
    let limit = Duration::from_secs(15);
    let tcp = at.to_socket_addrs().ok()?.find_map(|a| TcpStream::connect_timeout(&a, limit).ok())?;
    let _ = tcp.set_nodelay(true);
    tcp.set_read_timeout(Some(limit)).ok()?;
    tcp.set_write_timeout(Some(limit)).ok()?;
    let mut ask = tungstenite::client::IntoClientRequest::into_client_request(url).ok()?;
    ask.headers_mut().insert("Sec-WebSocket-Protocol", "fido.cable".parse().ok()?);
    let limits = tungstenite::protocol::WebSocketConfig::default().max_message_size(Some(FRAME)).max_frame_size(Some(FRAME));
    let (ws, _) = tungstenite::client_tls_with_config(ask, tcp, Some(limits), None).ok()?;
    let tcp = match ws.get_ref() {
        MaybeTlsStream::Plain(s) => s,
        MaybeTlsStream::NativeTls(s) => s.get_ref(),
        _ => return None,
    };
    tcp.set_read_timeout(Some(Duration::from_millis(500))).ok()?;
    Some(Relay { ws, stop, until })
}

/// Goes on from the advert the phone answered the code with. `test`: address of a made-up relay.
pub fn finish(code: &Code, advert: &[u8], r: &Request, test: Option<&str>, stop: Arc<AtomicBool>, until: Instant, connected: &dyn Fn()) -> Result<Signed, End> {
    let a = code.advert(advert).ok_or(End::Protocol)?;
    let mut relay = connect(&a.relay, &code.path(&a), test, stop, until).ok_or(End::Network)?;
    let out = talk(&mut relay, code, &a, r, connected);
    let _ = relay.ws.close(None);
    let _ = relay.ws.flush();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use aes::cipher::BlockEncrypt;
    use std::sync::mpsc::{channel, Receiver, Sender};

    struct Ends(Sender<Vec<u8>>, Receiver<Vec<u8>>);
    impl Pipe for Ends {
        fn send(&mut self, m: Vec<u8>) -> Result<(), End> {
            self.0.send(m).map_err(|_| End::Network)
        }
        fn recv(&mut self) -> Result<Vec<u8>, End> {
            self.1.recv().map_err(|_| End::Network)
        }
    }

    fn code() -> Code {
        Code { key: p256::SecretKey::from_slice(&[7; 32]).unwrap(), secret: Zeroizing::new([9; 16]) }
    }

    fn sealed(c: &Code, plain: [u8; 16]) -> Vec<u8> {
        let k = derive(&*c.secret, None, 1);
        let mut b = GenericArray::from(plain);
        aes::Aes256::new(GenericArray::from_slice(&k[..32])).encrypt_block(&mut b);
        let mut m = <Hmac<Sha256> as Mac>::new_from_slice(&k[32..]).unwrap();
        m.update(&b);
        let mut out = b.to_vec();
        out.extend(&m.finalize().into_bytes()[..4]);
        out
    }

    fn ask(allow: Vec<Vec<u8>>) -> Request {
        Request { rp: "example.com".into(), client_hash: [5; 32], allow }
    }

    #[test]
    fn code_text() {
        assert_eq!(digits(b"hello world"), "335311851610699281684828783");
        let t = code().text(1_700_000_000);
        assert!(t.starts_with("FIDO:/") && t[6..].bytes().all(|b| b.is_ascii_digit()), "{t}");
        // Back to bytes: a map of six, the public key first.
        let mut b = Vec::new();
        let d = &t[6..];
        for c in d.as_bytes().chunks(17) {
            let n: u64 = std::str::from_utf8(c).unwrap().parse().unwrap();
            let len = [0, 3, 5, 8, 10, 13, 15, 17].iter().position(|w| *w == c.len()).unwrap();
            b.extend(&n.to_le_bytes()[..len]);
        }
        let Some(Cbor::Map(m)) = Cbor::parse(&b) else { panic!() };
        assert_eq!(m.len(), 6);
        assert_eq!(m[&Cbor::Int(0)].blob().unwrap().len(), 33);
        assert_eq!((&m[&Cbor::Int(3)], &m[&Cbor::Int(5)]), (&Cbor::Int(1_700_000_000), &text("ga")));
    }

    #[test]
    fn relays() {
        assert_eq!(relay(0).as_deref(), Some("cable.ua5v.com"));
        assert_eq!(relay(1).as_deref(), Some("cable.auth.com"));
        assert_eq!(relay(2), None);
        // From Chromium's own test of this function.
        assert_eq!(relay(266).as_deref(), Some("cable.wufkweyy3uaxb.com"));
    }

    #[test]
    fn adverts() {
        let c = code();
        let mut plain = [0; 16];
        plain[1..11].copy_from_slice(&[3; 10]);
        plain[11..14].copy_from_slice(&[0xa, 0xb, 0xc]);
        plain[14] = 1;
        let mut ad = sealed(&c, plain);
        let a = c.advert(&ad).unwrap();
        assert_eq!((a.relay.as_str(), a.route), ("cable.auth.com", [0xa, 0xb, 0xc]));
        assert!(c.path(&a).starts_with("/cable/connect/0a0b0c/") && c.path(&a).len() == 22 + 32);
        ad.push(1);
        assert!(c.hears(&ad), "bytes after the advert do not matter");
        ad[0] ^= 1;
        assert!(!c.hears(&ad) && !c.hears(&ad[..19]) && !c.hears(&[]));
        plain[0] = 1;
        assert!(!c.hears(&sealed(&c, plain)));
        assert!(!Code::new().unwrap().hears(&sealed(&c, [0; 16])), "another code's phone");
    }

    #[test]
    fn cbor_from_outside() {
        for b in [&[][..], &[0x1f], &[0x5a, 0xff, 0xff, 0xff, 0xff, 1], &[0x9b, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff], &[0x81; 40], &[0x61, 0xff], &[0xa1, 1], &[0xc0, 0]] {
            assert_eq!(Cbor::parse(b), None, "{b:x?}");
        }
        assert_eq!(Cbor::parse(&[0x38, 0x18, 0, 0]), Some(Cbor::Int(-25)));
        for n in [0, 23, 24, 255, 256, 65535, 65536, 1 << 33, -1, -300] {
            assert_eq!(Cbor::parse(&Cbor::Int(n).bytes()), Some(Cbor::Int(n)));
        }
    }

    #[test]
    fn answers() {
        let r = ask(vec![vec![1, 2]]);
        let mut auth = Sha256::digest(b"example.com").to_vec();
        auth.extend([5, 0, 0, 0, 0]);
        let map = |id: Option<&[u8]>, auth: &[u8]| {
            let mut m = BTreeMap::from([(Cbor::Int(2), Cbor::Bytes(auth.to_vec())), (Cbor::Int(3), Cbor::Bytes(vec![8]))]);
            if let Some(id) = id {
                m.insert(Cbor::Int(1), Cbor::Map(BTreeMap::from([(text("id"), Cbor::Bytes(id.to_vec()))])));
            }
            [vec![0], Cbor::Map(m).bytes()].concat()
        };
        assert_eq!(answer(&r, &map(None, &auth)).unwrap().id, [1, 2], "one passkey was asked for: its id may be missing");
        assert_eq!(answer(&ask(vec![]), &map(None, &auth)), Err(End::Protocol));
        assert_eq!(answer(&r, &map(Some(&[3]), &auth)), Err(End::Protocol), "not the passkey asked for");
        assert_eq!(answer(&ask(vec![]), &map(Some(&[3]), &auth)).unwrap().user, None);
        auth[0] ^= 1;
        assert_eq!(answer(&r, &map(None, &auth)), Err(End::Protocol), "another site");
        assert_eq!(answer(&r, &[0x2e]), Err(End::NoPasskey));
        assert_eq!(answer(&r, &[0x27]), Err(End::Refused));
        assert_eq!(answer(&r, &[]), Err(End::Protocol));
    }

    /// A phone made of the same library: the frames, the padding and the order of messages.
    #[test]
    fn whole_talk() {
        let c = code();
        let mut plain = [0; 16];
        plain[14] = 1;
        let a = c.advert(&sealed(&c, plain)).unwrap();
        let (to_phone, phone_in) = channel();
        let (to_mac, mac_in) = channel();
        let phone = std::thread::spawn(move || {
            let c = code();
            let mut p = Ends(to_mac, phone_in);
            let k = derive(&*c.secret, Some(&plain), 3);
            let public = c.key.public_key().to_encoded_point(false).as_bytes().to_vec();
            let mut n = snow::Builder::new(NOISE.parse().unwrap()).prologue(&[1]).unwrap().remote_public_key(&public).unwrap().psk(0, k[..32].try_into().unwrap()).unwrap().build_responder().unwrap();
            let mut buf = vec![0; FRAME];
            n.read_message(&p.recv().unwrap(), &mut buf).unwrap();
            let len = n.write_message(&[], &mut buf).unwrap();
            p.send(buf[..len].to_vec()).unwrap();
            let mut n = n.into_transport_mode().unwrap();
            let say = |n: &mut snow::TransportState, p: &mut Ends, m: &[u8]| {
                let mut out = vec![0; m.len() + 16];
                n.write_message(m, &mut out).unwrap();
                p.send(out).unwrap();
            };
            let info = Cbor::Map(BTreeMap::from([(Cbor::Int(4), Cbor::Map(BTreeMap::from([(text("uv"), Cbor::Bool(true))])))])).bytes();
            let mut first = Cbor::Map(BTreeMap::from([(Cbor::Int(1), Cbor::Bytes(info))])).bytes();
            first.extend([0; 9]);
            say(&mut n, &mut p, &first);
            say(&mut n, &mut p, &[2, 0xa0, 0]);
            let mut buf = vec![0; FRAME];
            let len = n.read_message(&p.recv().unwrap(), &mut buf).unwrap();
            assert_eq!((len % 32, buf[0], buf[1]), (0, 1, 2));
            let m = Cbor::parse(&buf[2..len]).unwrap();
            assert_eq!(m.at(Cbor::Int(5)).unwrap().at(text("uv")), Some(&Cbor::Bool(true)));
            let mut auth = Sha256::digest(b"example.com").to_vec();
            auth.extend([5, 0, 0, 0, 0]);
            let user = Cbor::Map(BTreeMap::from([(text("id"), Cbor::Bytes(vec![4]))]));
            let map = BTreeMap::from([(Cbor::Int(2), Cbor::Bytes(auth)), (Cbor::Int(3), Cbor::Bytes(vec![8])), (Cbor::Int(4), user)]);
            say(&mut n, &mut p, &[vec![1, 0], Cbor::Map(map).bytes(), vec![0, 0, 2]].concat());
            let len = n.read_message(&p.recv().unwrap(), &mut buf).unwrap();
            assert_eq!((len, buf[0]), (32, 0), "the end is said");
        });
        let seen = AtomicBool::new(false);
        let s = talk(&mut Ends(to_phone, mac_in), &c, &a, &ask(vec![vec![1; 16]]), &|| seen.store(true, Ordering::Relaxed)).unwrap();
        phone.join().unwrap();
        assert_eq!((s.id, s.sig, s.user), (vec![1; 16], vec![8], Some(vec![4])));
        assert!(seen.into_inner());
    }
}
