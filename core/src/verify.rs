//! Signatures: CRX3 packages (RSA / ECDSA P-256 with SHA-256) and Ferrow's own release sums (Ed25519).

use ring::signature::{self, UnparsedPublicKey};

/// Public half of the release key. The private key is never on GitHub or in CI: only someone with
/// the owner's key file can publish an update that installed copies accept.
pub const UPDATE_KEY_B64: &str = include_str!("update_key.pub");

/// Checks `sig_b64` (base64 Ed25519 signature) over the bytes of a release's `SHA256SUMS.txt`.
pub fn release_sums(sums: &[u8], sig_b64: &str) -> bool {
    signed_by(UPDATE_KEY_B64, sums, sig_b64)
}

fn signed_by(key_b64: &str, msg: &[u8], sig_b64: &str) -> bool {
    use base64::Engine as _;
    let b64 = &base64::engine::general_purpose::STANDARD;
    let (Ok(key), Ok(sig)) = (b64.decode(key_b64.trim()), b64.decode(sig_b64.trim())) else { return false };
    UnparsedPublicKey::new(&signature::ED25519, key).verify(msg, &sig).is_ok()
}

/// RSA PKCS#1 v1.5 SHA-256 with a SubjectPublicKeyInfo key. 1024-bit keys are accepted because old
/// extensions still use them as their id key (Chrome accepts them too).
pub fn rsa_sha256(spki: &[u8], msg: &[u8], sig: &[u8]) -> bool {
    let Some(key) = spki_key(spki) else { return false };
    UnparsedPublicKey::new(&signature::RSA_PKCS1_1024_8192_SHA256_FOR_LEGACY_USE_ONLY, key).verify(msg, sig).is_ok()
}

/// ECDSA P-256 SHA-256 (DER signature) with a SubjectPublicKeyInfo key.
pub fn ecdsa_sha256(spki: &[u8], msg: &[u8], sig: &[u8]) -> bool {
    let Some(key) = spki_key(spki) else { return false };
    UnparsedPublicKey::new(&signature::ECDSA_P256_SHA256_ASN1, key).verify(msg, sig).is_ok()
}

/// The key bits of a DER SubjectPublicKeyInfo: SEQUENCE { SEQUENCE algorithm, BIT STRING key }.
fn spki_key(der: &[u8]) -> Option<&[u8]> {
    let (body, rest) = tlv(der, 0x30)?;
    if !rest.is_empty() {
        return None;
    }
    let (_, rest) = tlv(body, 0x30)?;
    let (bits, rest) = tlv(rest, 0x03)?;
    if !rest.is_empty() {
        return None;
    }
    bits.strip_prefix(&[0]) // no unused bits
}

/// One DER element with tag `tag`: (contents, what follows it).
fn tlv(b: &[u8], tag: u8) -> Option<(&[u8], &[u8])> {
    let (&t, b) = b.split_first()?;
    let (&l, b) = b.split_first()?;
    if t != tag {
        return None;
    }
    let (len, b) = match l {
        0..=0x7f => (l as usize, b),
        0x81..=0x83 => {
            let n = (l & 0x7f) as usize;
            let len = b.get(..n)?.iter().fold(0usize, |v, x| v << 8 | *x as usize);
            (len, &b[n..])
        }
        _ => return None,
    };
    Some((b.get(..len)?, &b[len..]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;
    use ring::signature::KeyPair as _;

    #[test]
    fn ed25519_sums() {
        let pair = signature::Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap();
        let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
        let key = b64(pair.public_key().as_ref());
        let sig = b64(pair.sign(b"abc  Ferrow.exe\n").as_ref());
        assert!(signed_by(&key, b"abc  Ferrow.exe\n", &format!("{sig}\n")));
        assert!(!signed_by(&key, b"abd  Ferrow.exe\n", &sig));
        assert!(!signed_by(&key, b"abc  Ferrow.exe\n", ""));
        // Another key's signature is no Ferrow release.
        assert!(!release_sums(b"abc  Ferrow.exe\n", &sig));
        assert_eq!(base64::engine::general_purpose::STANDARD.decode(UPDATE_KEY_B64.trim()).unwrap().len(), 32);
    }

    #[test]
    fn der_lengths() {
        assert_eq!(tlv(&[0x30, 2, 1, 2, 9], 0x30), Some((&[1u8, 2][..], &[9u8][..])));
        assert_eq!(tlv(&[0x30, 5, 1], 0x30), None);
        assert_eq!(tlv(&[0x30, 0x84, 0xff, 0xff, 0xff, 0xff], 0x30), None);
        assert_eq!(spki_key(&[]), None);
    }
}
