//! sk33p's own end-to-end encryption for backups: symmetric only, so it stays
//! safe against quantum attacks (Grover's search leaves a 256-bit key about
//! 128 bits of strength; Shor's algorithm does not apply, there is no
//! public-key step).
//!
//! * The key-encryption key (KEK, 256 bits) comes from the user's passphrase
//!   through Argon2id (64 MiB, 3 passes, 1 lane, 16-byte random salt per
//!   blob), or from a keyfile through HKDF-SHA256.
//! * Every blob gets a fresh random 256-bit file key, wrapped by the KEK with
//!   XChaCha20-Poly1305; the content is sealed with the file key and
//!   XChaCha20-Poly1305 (random 192-bit nonces).
//! * The whole header (format version, algorithm ids, KDF parameters, salt,
//!   nonces, wrapped key) is authenticated: changing any byte fails.
//!
//! Blob layout (version 1, 136-byte header):
//!
//! ```text
//! magic "SK33PE2E" (8) | version 1 (1) | kdf id (1) | aead id (1) | wrap id (1)
//! | argon2 m_kib u32be | t u32be | p u32be | salt (16)
//! | wrap nonce (24) | wrapped file key (32 + 16 tag) | body nonce (24)
//! | ciphertext + 16-byte tag
//! ```
//!
//! A reader refuses versions and algorithm ids it does not know, so a later
//! format (for example a hybrid X25519 + ML-KEM-768 wrap for sharing between
//! devices) can be added as version 2 without misreading old blobs.
//! Nothing secret leaves the machine: not the passphrase, not a key.
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::XChaCha20Poly1305;
use rand::RngCore;
use std::collections::HashMap;
use std::sync::Mutex;
use zeroize::{Zeroize, Zeroizing};

pub const MAGIC: &[u8; 8] = b"SK33PE2E";
pub const VERSION: u8 = 1;
pub const KDF_ARGON2ID: u8 = 1;
pub const KDF_KEYFILE_HKDF: u8 = 2;
pub const AEAD_XCHACHA20POLY1305: u8 = 1;
pub const WRAP_XCHACHA20POLY1305: u8 = 1;
const FIXED: usize = 8 + 4 + 12 + 16;
pub const HEADER_LEN: usize = FIXED + 24 + 48 + 24;
const TAG: usize = 16;

/// Argon2id cost: 64 MiB, 3 passes, 1 lane (RFC 9106's second recommendation).
pub const ARGON_M_KIB: u32 = 64 * 1024;
pub const ARGON_T: u32 = 3;
pub const ARGON_P: u32 = 1;
/// Refuse to run absurd KDF costs a hostile blob could ask for.
const ARGON_MAX_M_KIB: u32 = 4 * 1024 * 1024;
const ARGON_MAX_T: u32 = 64;

/// What unlocks backups: a passphrase or the bytes of a keyfile.
pub enum Secret {
    Passphrase(Zeroizing<String>, KeyCache),
    Keyfile(Zeroizing<Vec<u8>>),
}

/// Argon2id results by (salt, params), so one command derives each KEK once.
#[derive(Default)]
pub struct KeyCache(Mutex<HashMap<[u8; 28], Zeroizing<[u8; 32]>>>);

impl Secret {
    pub fn passphrase(p: String) -> Secret {
        Secret::Passphrase(Zeroizing::new(p), KeyCache::default())
    }
    pub fn keyfile(bytes: Vec<u8>) -> Result<Secret, String> {
        if bytes.len() < 16 {
            return Err("keyfile is too short (want at least 16 random bytes; 32 recommended)".into());
        }
        Ok(Secret::Keyfile(Zeroizing::new(bytes)))
    }
    fn kdf_id(&self) -> u8 {
        match self {
            Secret::Passphrase(..) => KDF_ARGON2ID,
            Secret::Keyfile(_) => KDF_KEYFILE_HKDF,
        }
    }

    /// The 256-bit KEK for a blob's salt and KDF parameters.
    fn kek(&self, kdf: u8, salt: &[u8; 16], m: u32, t: u32, p: u32) -> Result<Zeroizing<[u8; 32]>, String> {
        match (self, kdf) {
            (Secret::Passphrase(pass, cache), KDF_ARGON2ID) => {
                let mut ck = [0u8; 28];
                ck[..16].copy_from_slice(salt);
                ck[16..20].copy_from_slice(&m.to_be_bytes());
                ck[20..24].copy_from_slice(&t.to_be_bytes());
                ck[24..].copy_from_slice(&p.to_be_bytes());
                if let Some(k) = cache.0.lock().unwrap().get(&ck) {
                    return Ok(k.clone());
                }
                let k = argon2id(pass.as_bytes(), salt, m, t, p)?;
                cache.0.lock().unwrap().insert(ck, k.clone());
                Ok(k)
            }
            (Secret::Keyfile(bytes), KDF_KEYFILE_HKDF) => Ok(Zeroizing::new(crate::sealed::hkdf32(bytes, salt, b"sk33p-e2e-v1 keyfile kek"))),
            (Secret::Passphrase(..), KDF_KEYFILE_HKDF) => Err("this backup was made with a keyfile: pass --keyfile".into()),
            (Secret::Keyfile(_), KDF_ARGON2ID) => Err("this backup was made with a passphrase, not a keyfile".into()),
            (_, other) => Err(format!("unknown key derivation id {other} (a newer sk33p made this; upgrade)")),
        }
    }

    /// A key for things that must be found again without any stored salt
    /// (where the encrypted index lives), bound to `context` (the account's
    /// storage identity) so two accounts with one passphrase do not collide.
    pub fn locator(&self, context: &str) -> Result<Zeroizing<[u8; 32]>, String> {
        let salt: [u8; 16] = crate::sealed::hkdf32(context.as_bytes(), b"sk33p-locator-v1", b"salt")[..16].try_into().unwrap();
        let base = match self {
            Secret::Passphrase(..) => self.kek(KDF_ARGON2ID, &salt, ARGON_M_KIB, ARGON_T, ARGON_P)?,
            Secret::Keyfile(_) => self.kek(KDF_KEYFILE_HKDF, &salt, 0, 0, 0)?,
        };
        Ok(Zeroizing::new(crate::sealed::hkdf32(base.as_ref(), context.as_bytes(), b"sk33p-locator-v1")))
    }
}

fn argon2id(pass: &[u8], salt: &[u8; 16], m: u32, t: u32, p: u32) -> Result<Zeroizing<[u8; 32]>, String> {
    if m > ARGON_MAX_M_KIB || t > ARGON_MAX_T || t == 0 || p == 0 || p > 16 {
        return Err("backup asks for unreasonable Argon2id parameters".into());
    }
    let params = argon2::Params::new(m, t, p, Some(32)).map_err(|e| format!("argon2: {e}"))?;
    let a = argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params);
    let mut out = Zeroizing::new([0u8; 32]);
    a.hash_password_into(pass, salt, out.as_mut()).map_err(|e| format!("argon2: {e}"))?;
    Ok(out)
}

fn xchacha(key: &[u8; 32]) -> XChaCha20Poly1305 {
    XChaCha20Poly1305::new(key.into())
}

fn random<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    rand::rngs::OsRng.fill_bytes(&mut b);
    b
}

/// Encrypt `plain` under `secret`. The result names no file and holds no key.
pub fn encrypt(plain: &[u8], secret: &Secret) -> Result<Vec<u8>, String> {
    let kdf = secret.kdf_id();
    let (m, t, p) = if kdf == KDF_ARGON2ID { (ARGON_M_KIB, ARGON_T, ARGON_P) } else { (0, 0, 0) };
    let salt: [u8; 16] = random();
    let mut h = Vec::with_capacity(HEADER_LEN + plain.len() + TAG);
    h.extend_from_slice(MAGIC);
    h.extend_from_slice(&[VERSION, kdf, AEAD_XCHACHA20POLY1305, WRAP_XCHACHA20POLY1305]);
    for x in [m, t, p] {
        h.extend_from_slice(&x.to_be_bytes());
    }
    h.extend_from_slice(&salt);
    debug_assert_eq!(h.len(), FIXED);
    let kek = secret.kek(kdf, &salt, m, t, p)?;
    let mut file_key = Zeroizing::new(random::<32>());
    let wrap_nonce: [u8; 24] = random();
    let wrapped = xchacha(&kek)
        .encrypt((&wrap_nonce).into(), Payload { msg: file_key.as_ref(), aad: &h[..FIXED] })
        .map_err(|_| "key wrap failed")?;
    h.extend_from_slice(&wrap_nonce);
    h.extend_from_slice(&wrapped);
    let body_nonce: [u8; 24] = random();
    h.extend_from_slice(&body_nonce);
    debug_assert_eq!(h.len(), HEADER_LEN);
    let ct = xchacha(&file_key).encrypt((&body_nonce).into(), Payload { msg: plain, aad: &h }).map_err(|_| "encryption failed")?;
    file_key.zeroize();
    h.extend_from_slice(&ct);
    Ok(h)
}

/// The header fields of a blob, for display and tests.
#[derive(Debug, PartialEq)]
pub struct Header {
    pub version: u8,
    pub kdf: u8,
    pub aead: u8,
    pub wrap: u8,
    pub argon: (u32, u32, u32),
}

pub fn header(blob: &[u8]) -> Result<Header, String> {
    if blob.len() < 12 || &blob[..8] != MAGIC {
        return Err("not a sk33p encrypted backup".into());
    }
    if blob[8] != VERSION {
        return Err(format!("backup format version {} is not supported by this sk33p (it reads version {VERSION}); upgrade sk33p", blob[8]));
    }
    if blob.len() < HEADER_LEN + TAG {
        return Err("encrypted backup is truncated".into());
    }
    let u = |i: usize| u32::from_be_bytes(blob[i..i + 4].try_into().unwrap());
    let h = Header { version: blob[8], kdf: blob[9], aead: blob[10], wrap: blob[11], argon: (u(12), u(16), u(20)) };
    if h.aead != AEAD_XCHACHA20POLY1305 || h.wrap != WRAP_XCHACHA20POLY1305 || !(h.kdf == KDF_ARGON2ID || h.kdf == KDF_KEYFILE_HKDF) {
        return Err(format!("backup uses unknown algorithm ids (kdf {}, aead {}, wrap {}); upgrade sk33p", h.kdf, h.aead, h.wrap));
    }
    Ok(h)
}

/// Decrypt a blob made by [`encrypt`]. Wrong secret or any changed byte fails.
pub fn decrypt(blob: &[u8], secret: &Secret) -> Result<Zeroizing<Vec<u8>>, String> {
    let h = header(blob)?;
    let salt: [u8; 16] = blob[24..40].try_into().unwrap();
    let kek = secret.kek(h.kdf, &salt, h.argon.0, h.argon.1, h.argon.2)?;
    let wrap_nonce: [u8; 24] = blob[40..64].try_into().unwrap();
    let file_key = xchacha(&kek)
        .decrypt((&wrap_nonce).into(), Payload { msg: &blob[64..112], aad: &blob[..FIXED] })
        .map_err(|_| "wrong passphrase or keyfile (or the backup was changed)".to_string())?;
    let file_key: Zeroizing<[u8; 32]> = Zeroizing::new(file_key.as_slice().try_into().map_err(|_| "bad wrapped key")?);
    let body_nonce: [u8; 24] = blob[112..136].try_into().unwrap();
    xchacha(&file_key)
        .decrypt((&body_nonce).into(), Payload { msg: &blob[HEADER_LEN..], aad: &blob[..HEADER_LEN] })
        .map(Zeroizing::new)
        .map_err(|_| "backup failed authentication: it was changed or corrupted".to_string())
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Cheap passphrase secret for tests (the real cost is fixed in encrypt).
    pub fn pass(p: &str) -> Secret {
        Secret::passphrase(p.into())
    }

    #[test]
    fn round_trip_passphrase_and_keyfile() {
        let s = pass("correct horse battery staple");
        let blob = encrypt(b"A1,B1\n1,2\n", &s).unwrap();
        assert_eq!(&decrypt(&blob, &s).unwrap()[..], b"A1,B1\n1,2\n");
        let k = Secret::keyfile(vec![9u8; 32]).unwrap();
        let blob = encrypt(b"x", &k).unwrap();
        assert_eq!(&decrypt(&blob, &k).unwrap()[..], b"x");
        assert!(decrypt(&blob, &Secret::keyfile(vec![8u8; 32]).unwrap()).is_err());
        assert!(decrypt(&blob, &s).unwrap_err().contains("keyfile"));
        assert!(Secret::keyfile(vec![1; 4]).is_err());
    }

    #[test]
    fn wrong_passphrase_fails() {
        let blob = encrypt(b"secret sheet", &pass("one")).unwrap();
        let e = decrypt(&blob, &pass("two")).unwrap_err();
        assert!(e.contains("wrong passphrase"), "{e}");
    }

    #[test]
    fn tampering_fails_anywhere() {
        let s = pass("p");
        let blob = encrypt(b"some workbook bytes", &s).unwrap();
        // body, wrapped key, salt, an algorithm id, KDF params, the body nonce
        for at in [blob.len() - 1, HEADER_LEN, 70, 30, 13, 120] {
            let mut b = blob.clone();
            b[at] ^= 0x40;
            assert!(decrypt(&b, &s).is_err(), "byte {at} changed but decrypt passed");
        }
        assert!(decrypt(&blob[..blob.len() - 3], &s).is_err());
    }

    #[test]
    fn header_records_algorithms_and_rejects_unknown_versions() {
        let blob = encrypt(b"x", &pass("p")).unwrap();
        assert_eq!(
            header(&blob).unwrap(),
            Header { version: 1, kdf: KDF_ARGON2ID, aead: AEAD_XCHACHA20POLY1305, wrap: WRAP_XCHACHA20POLY1305, argon: (65536, 3, 1) }
        );
        let kblob = encrypt(b"x", &Secret::keyfile(vec![3; 32]).unwrap()).unwrap();
        assert_eq!(header(&kblob).unwrap().kdf, KDF_KEYFILE_HKDF);
        let mut v2 = blob.clone();
        v2[8] = 2;
        let e = decrypt(&v2, &pass("p")).unwrap_err();
        assert!(e.contains("version 2 is not supported") && e.contains("upgrade"), "{e}");
        let mut alg = blob.clone();
        alg[10] = 9;
        assert!(header(&alg).unwrap_err().contains("unknown algorithm"));
        assert!(header(b"PK\x03\x04 not ours at all").is_err());
    }

    #[test]
    fn hostile_kdf_params_are_refused() {
        let mut blob = encrypt(b"x", &pass("p")).unwrap();
        blob[12..16].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(decrypt(&blob, &pass("p")).unwrap_err().contains("unreasonable"));
    }

    #[test]
    fn locator_depends_on_secret_and_account() {
        let a = Secret::keyfile(vec![1; 32]).unwrap();
        let b = Secret::keyfile(vec![2; 32]).unwrap();
        assert_eq!(*a.locator("c0ps1.x").unwrap(), *a.locator("c0ps1.x").unwrap());
        assert_ne!(*a.locator("c0ps1.x").unwrap(), *b.locator("c0ps1.x").unwrap());
        assert_ne!(*a.locator("c0ps1.x").unwrap(), *a.locator("c0ps1.y").unwrap());
    }
}
