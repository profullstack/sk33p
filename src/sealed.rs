//! c0mpute's `c0mpute-private-v1` sealed object format: the outer layer of a
//! sk33p backup on the c0mpute network.
//!
//! A port of `@profullstack/c0mpute-sealed` (packages/sealed/src/format.js in
//! the c0mpute repo), which is itself byte-compatible with the reference Rust
//! crate `c0mpute-sealed`. c0mpute's ingest gateway only accepts objects in
//! this format, and anyone can read them back by site id, so this layer is
//! transport packaging, not sk33p's protection: what goes inside is already a
//! sk33p E2E blob (see `vault.rs`) that only the passphrase or keyfile opens.
//!
//! The data key of each object is also wrapped to the account's c0mpute
//! storage identity (X25519), as c0mpute's app-upload API expects, so the
//! owner can fetch the inner ciphertext with `c0mpute storage get` too. That
//! wrap is classical crypto protecting bytes that are already encrypted with a
//! 256-bit symmetric key; the per-object ed25519 key only authenticates the
//! upload to the network.
use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::Aes256Gcm;
use rand::RngCore;
use sha2::Sha256;

pub const MAGIC: [u8; 8] = *b"C0PRIV\x00\x01";
pub const MAX_RECIPIENTS: usize = 16;
const SLOT_LEN: usize = 32 + 32 + 16;
const FIXED_LEN: usize = 8 + 16 + 32 + 4;
const ROSTER_LEN: usize = 12 + (1 + MAX_RECIPIENTS * 32) + 16;
pub const HEADER_LEN: usize = FIXED_LEN + MAX_RECIPIENTS * SLOT_LEN + ROSTER_LEN;
pub const CHUNK_PLAINTEXT: usize = 64 * 1024;
const TAG_LEN: usize = 16;
const SIG_LEN: usize = 64;
const MIN_PADDED: u64 = 4096;
/// The hosting layer hashes a site file in chunks of this size.
const FILE_CHUNK_BYTES: usize = 1024 * 1024;
/// One object holds at most this much content (c0mpute's part size).
pub const MAX_CONTENT: usize = 192 * 1024 * 1024;
pub const IDENTITY_PREFIX: &str = "c0ps1.";

const INFO_COMMIT: &[u8] = b"c0mpute-private-v1 commit";
const INFO_BODY: &[u8] = b"c0mpute-private-v1 body";
const INFO_WRAP: &[u8] = b"c0mpute-private-v1 wrap";
const INFO_CUSTODY: &[u8] = b"c0mpute-private-v1 custody";
const SIG_DOMAIN: &str = "c0mpute-private-v1 object";
const RECORD_DOMAIN: &str = "c0mpute-hosting-v1";

pub fn hkdf32(ikm: &[u8], salt: &[u8], info: &[u8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    hkdf::Hkdf::<Sha256>::new(Some(salt), ikm).expand(info, &mut out).expect("32 bytes is a valid HKDF length");
    out
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub fn unhex(s: &str) -> Result<Vec<u8>, String> {
    if s.len() % 2 != 0 {
        return Err("bad hex".into());
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).map_err(|_| "bad hex".to_string())).collect()
}

pub fn b64url(b: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
}

pub fn from_b64url(s: &str) -> Result<Vec<u8>, String> {
    use base64::Engine as _;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(s.trim().trim_end_matches('=')).map_err(|_| "not base64url".to_string())
}

fn random<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    rand::rngs::OsRng.fill_bytes(&mut b);
    b
}

/// The X25519 key of a `c0ps1.<base64url>` storage identity.
pub fn parse_identity(id: &str) -> Result<[u8; 32], String> {
    let rest = id.trim().strip_prefix(IDENTITY_PREFIX).ok_or("not a c0mpute storage identity (expected c0ps1...)")?;
    let k = from_b64url(rest)?;
    let k: [u8; 32] = k.try_into().map_err(|_| "storage identity must be a 32-byte key")?;
    if k.iter().all(|&b| b == 0) {
        return Err("storage identity is all zeros".into());
    }
    Ok(k)
}

/// Padme bucket of `len`, never below 4096.
pub fn padme(len: u64) -> u64 {
    if len <= MIN_PADDED {
        return MIN_PADDED;
    }
    let e = 63 - len.leading_zeros() as u64; // floor(log2 len)
    let s = 64 - e.leading_zeros() as u64; // floor(log2 e) + 1
    let step = 1u64 << (e - s);
    len.div_ceil(step) * step
}

pub fn site_id_for(owner_hex: &str, name: &str) -> String {
    hex(blake3::hash(format!("c0mpute-site\n{owner_hex}\n{name}").as_bytes()).as_bytes())[..20].to_string()
}

/// 16 bytes as 26 lowercase base32 characters: a valid hosting site name.
pub fn name_from(b: &[u8; 16]) -> String {
    const ALPHA: &[u8] = b"abcdefghijklmnopqrstuvwxyz234567";
    let (mut out, mut acc, mut bits) = (String::new(), 0u32, 0u32);
    for &byte in b {
        acc = ((acc << 8) | byte as u32) & 0xffff;
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(ALPHA[((acc >> bits) & 31) as usize] as char);
        }
    }
    if bits > 0 {
        out.push(ALPHA[((acc << (5 - bits)) & 31) as usize] as char);
    }
    out
}

pub fn owner_hex(seed: &[u8; 32]) -> String {
    hex(ed25519_dalek::SigningKey::from_bytes(seed).verifying_key().as_bytes())
}

fn aes(key: &[u8; 32]) -> Aes256Gcm {
    Aes256Gcm::new(key.into())
}

fn seal_aes(key: &[u8; 32], nonce: &[u8; 12], aad: &[u8], msg: &[u8]) -> Vec<u8> {
    aes(key).encrypt(nonce.into(), Payload { msg, aad }).expect("AES-GCM encryption does not fail")
}

fn open_aes(key: &[u8; 32], nonce: &[u8; 12], aad: &[u8], msg: &[u8]) -> Result<Vec<u8>, String> {
    aes(key).decrypt(nonce.into(), Payload { msg, aad }).map_err(|_| "sealed object failed authentication".to_string())
}

fn x25519_shared(secret: [u8; 32], public: &[u8; 32]) -> Result<[u8; 32], String> {
    let ss = x25519_dalek::StaticSecret::from(secret).diffie_hellman(&x25519_dalek::PublicKey::from(*public));
    if ss.as_bytes().iter().all(|&b| b == 0) {
        return Err("recipient key is a low-order point".into());
    }
    Ok(*ss.as_bytes())
}

fn x25519_public(secret: [u8; 32]) -> [u8; 32] {
    *x25519_dalek::PublicKey::from(&x25519_dalek::StaticSecret::from(secret)).as_bytes()
}

/// The object's ed25519 signing seed, wrapped to the owner's storage key
/// (Meta.custody): lets the owner's c0mpute CLI manage objects an app made.
fn wrap_custody(seed: &[u8; 32], recipient: &[u8; 32]) -> Result<String, String> {
    let owner = ed25519_dalek::SigningKey::from_bytes(seed).verifying_key().to_bytes();
    let eph = random::<32>();
    let eph_pub = x25519_public(eph);
    let kek = hkdf32(&x25519_shared(eph, recipient)?, &[eph_pub.as_slice(), recipient].concat(), INFO_CUSTODY);
    let ct = seal_aes(&kek, &[0u8; 12], &[MAGIC.as_slice(), &owner].concat(), seed);
    Ok(b64url(&[eph_pub.as_slice(), &ct].concat()))
}

fn chunk_nonce(i: u64, last: bool) -> [u8; 12] {
    let mut n = [0u8; 12];
    n[3..11].copy_from_slice(&i.to_be_bytes());
    n[11] = last as u8;
    n
}

fn chunk_aad(stream: &[u8], commit: &[u8], i: u64, last: bool) -> Vec<u8> {
    [MAGIC.as_slice(), stream, commit, &i.to_be_bytes(), &[last as u8]].concat()
}

/// What to seal: the object's identity on the network and its keys.
#[derive(Clone)]
pub struct Object {
    /// ed25519 seed of the per-object key. Keeping it lets sk33p publish a
    /// newer version of the same object (an update or an empty replacement).
    pub seed: [u8; 32],
    /// 26-char network name; the site id derives from it and the key.
    pub name: String,
    /// The data key (AES-256) of this object.
    pub dek: [u8; 32],
}

impl Object {
    pub fn fresh() -> Object {
        Object { seed: random(), name: name_from(&random()), dek: random() }
    }
    pub fn owner(&self) -> String {
        owner_hex(&self.seed)
    }
    pub fn site_id(&self) -> String {
        site_id_for(&self.owner(), &self.name)
    }
}

/// A sealed blob and the signed hosting record that publishes it.
pub struct Sealed {
    pub blob: Vec<u8>,
    pub site_id: String,
    pub record: serde_json::Value,
}

fn json_str(s: &str) -> String {
    serde_json::Value::String(s.into()).to_string()
}

/// Seal `content` as a `kind: "file"` object wrapped to `recipient` (the
/// account's storage identity), with no file name or type in the metadata.
/// `version` (milliseconds) must grow for each new version of one object.
pub fn seal(content: &[u8], obj: &Object, recipient: &[u8; 32], version: u64) -> Result<Sealed, String> {
    if content.len() > MAX_CONTENT {
        return Err(format!("one sealed object holds at most {} MiB", MAX_CONTENT >> 20));
    }
    let owner = obj.owner();
    let site_id = site_id_for(&owner, &obj.name);
    let custody = wrap_custody(&obj.seed, recipient)?;
    let meta = format!(
        "{{\"v\":1,\"kind\":\"file\",\"name\":{},\"site_id\":{},\"owner\":{},\"size\":{},\"created\":{},\"version\":{},\"custody\":{}}}",
        json_str(&obj.name),
        json_str(&site_id),
        json_str(&owner),
        content.len(),
        version / 1000,
        version.max(1),
        json_str(&custody)
    );
    let meta = meta.into_bytes();
    let stream: [u8; 16] = random();
    let commit = hkdf32(&obj.dek, &stream, INFO_COMMIT);
    let msg = format!(
        "{SIG_DOMAIN}\n{site_id}\n{}\n{}\n{}\n{}",
        hex(&stream),
        hex(&commit),
        hex(blake3::hash(&meta).as_bytes()),
        hex(blake3::hash(content).as_bytes())
    );
    use ed25519_dalek::Signer;
    let signer = ed25519_dalek::SigningKey::from_bytes(&obj.seed);
    let sig = signer.sign(msg.as_bytes()).to_bytes();

    // Key slots: one real (to the owner), fifteen shaped like real ones, shuffled.
    let slot_aad = [MAGIC.as_slice(), &stream, &commit].concat();
    let mut slots: Vec<Vec<u8>> = vec![];
    let eph = random::<32>();
    let eph_pub = x25519_public(eph);
    let kek = hkdf32(&x25519_shared(eph, recipient)?, &[eph_pub.as_slice(), recipient].concat(), INFO_WRAP);
    slots.push([eph_pub.as_slice(), &seal_aes(&kek, &[0u8; 12], &slot_aad, &obj.dek)].concat());
    while slots.len() < MAX_RECIPIENTS {
        slots.push([x25519_public(random()).as_slice(), &random::<48>()].concat());
    }
    for i in (1..slots.len()).rev() {
        let j = (rand::rngs::OsRng.next_u32() as usize) % (i + 1);
        slots.swap(i, j);
    }
    let mut blob = Vec::with_capacity(HEADER_LEN + content.len() + 8192);
    blob.extend_from_slice(&MAGIC);
    blob.extend_from_slice(&stream);
    blob.extend_from_slice(&commit);
    blob.extend_from_slice(&[0, MAX_RECIPIENTS as u8, 0, 0]);
    for s in &slots {
        blob.extend_from_slice(s);
    }
    let mut roster = vec![0u8; ROSTER_LEN];
    rand::rngs::OsRng.fill_bytes(&mut roster);
    blob.extend_from_slice(&roster);
    debug_assert_eq!(blob.len(), HEADER_LEN);

    let mut plain = Vec::with_capacity(4 + meta.len() + SIG_LEN + content.len());
    plain.extend_from_slice(&(meta.len() as u32).to_be_bytes());
    plain.extend_from_slice(&meta);
    plain.extend_from_slice(&sig);
    plain.extend_from_slice(content);
    let padded = padme(plain.len() as u64) as usize;
    plain.resize(padded, 0);
    let body_key = hkdf32(&obj.dek, &stream, INFO_BODY);
    let chunks = padded.div_ceil(CHUNK_PLAINTEXT);
    for (i, c) in plain.chunks(CHUNK_PLAINTEXT).enumerate() {
        let last = i == chunks - 1;
        blob.extend_from_slice(&seal_aes(&body_key, &chunk_nonce(i as u64, last), &chunk_aad(&stream, &commit, i as u64, last), c));
    }

    // The hosting record: one file "o", hashed in 1 MiB chunks.
    let hashes: Vec<String> = blob.chunks(FILE_CHUNK_BYTES).map(|c| format!("\"{}\"", hex(blake3::hash(c).as_bytes()))).collect();
    let manifest = format!(
        "{{\"v\":1,\"name\":{},\"files\":{{\"o\":{{\"size\":{},\"content_type\":\"application/octet-stream\",\"chunks\":[{}]}}}}}}",
        json_str(&obj.name),
        blob.len(),
        hashes.join(",")
    );
    let manifest_hash = hex(blake3::hash(manifest.as_bytes()).as_bytes());
    let seq = version.max(1);
    let rmsg = format!("{RECORD_DOMAIN}\n{site_id}\n{}\n{owner}\n{manifest_hash}\n{seq}\n{}\n", obj.name, blob.len());
    let record = serde_json::json!({
        "v": 1, "site_id": site_id, "name": obj.name, "owner": owner, "manifest": manifest_hash,
        "seq": seq, "size": blob.len(), "domains": [], "sig": hex(&signer.sign(rmsg.as_bytes()).to_bytes()),
    });
    Ok(Sealed { blob, site_id, record })
}

/// Open a sealed object with its data key: checks the key commitment, every
/// chunk, the owner signature and (when given) the expected site id.
pub fn open(blob: &[u8], dek: &[u8; 32], expected_site_id: Option<&str>) -> Result<Vec<u8>, String> {
    if blob.len() < HEADER_LEN + TAG_LEN || blob[..8] != MAGIC {
        return Err("not a c0mpute sealed object".into());
    }
    let stream = &blob[8..24];
    let commit = &blob[24..56];
    if hkdf32(dek, stream, INFO_COMMIT) != commit {
        return Err("wrong key for this sealed object".into());
    }
    let body_key = hkdf32(dek, stream, INFO_BODY);
    let body = &blob[HEADER_LEN..];
    let n = body.len().div_ceil(CHUNK_PLAINTEXT + TAG_LEN);
    let mut plain = Vec::with_capacity(body.len());
    for (i, c) in body.chunks(CHUNK_PLAINTEXT + TAG_LEN).enumerate() {
        let last = i == n - 1;
        plain.extend(open_aes(&body_key, &chunk_nonce(i as u64, last), &chunk_aad(stream, commit, i as u64, last), c)?);
    }
    if plain.len() < 4 {
        return Err("sealed object is truncated".into());
    }
    let meta_len = u32::from_be_bytes(plain[..4].try_into().unwrap()) as usize;
    let meta_bytes = plain.get(4..4 + meta_len).ok_or("sealed object is truncated")?;
    let meta: serde_json::Value = serde_json::from_slice(meta_bytes).map_err(|e| format!("sealed metadata: {e}"))?;
    let size = meta["size"].as_u64().ok_or("sealed metadata has no size")? as usize;
    let sig = plain.get(4 + meta_len..4 + meta_len + SIG_LEN).ok_or("sealed object is truncated")?;
    let content = plain.get(4 + meta_len + SIG_LEN..4 + meta_len + SIG_LEN + size).ok_or("sealed object is truncated")?;
    let (owner, name, site) = (meta["owner"].as_str().unwrap_or(""), meta["name"].as_str().unwrap_or(""), meta["site_id"].as_str().unwrap_or(""));
    if site_id_for(owner, name) != site {
        return Err("sealed object: site id does not match its owner key".into());
    }
    if expected_site_id.is_some_and(|e| e != site) {
        return Err("sealed object is not the one requested".into());
    }
    let msg = format!(
        "{SIG_DOMAIN}\n{site}\n{}\n{}\n{}\n{}",
        hex(stream),
        hex(commit),
        hex(blake3::hash(meta_bytes).as_bytes()),
        hex(blake3::hash(content).as_bytes())
    );
    let pk: [u8; 32] = unhex(owner)?.try_into().map_err(|_| "bad owner key")?;
    let vk = ed25519_dalek::VerifyingKey::from_bytes(&pk).map_err(|_| "bad owner key")?;
    let sig = ed25519_dalek::Signature::from_slice(sig).map_err(|_| "bad signature")?;
    vk.verify_strict(msg.as_bytes(), &sig).map_err(|_| "sealed object: owner signature does not verify")?;
    Ok(content.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn padme_matches_the_reference() {
        assert_eq!(padme(1), 4096);
        assert_eq!(padme(4096), 4096);
        assert_eq!(padme(4097), 4352); // e=12, s=4, step 256
        assert_eq!(padme(1_000_000), 1_015_808);
    }

    #[test]
    fn names_are_26_base32_chars() {
        let n = name_from(&[0xff; 16]);
        assert_eq!(n.len(), 26);
        assert!(n.chars().all(|c| c.is_ascii_lowercase() || ('2'..='7').contains(&c)));
    }

    #[test]
    fn seal_open_round_trip_and_shape() {
        let id = x25519_public(random());
        let obj = Object::fresh();
        let s = seal(b"inner ciphertext", &obj, &id, 1_700_000_000_000).unwrap();
        assert_eq!(&s.blob[..8], &MAGIC);
        assert_eq!(u16::from_be_bytes([s.blob[56], s.blob[57]]) as usize, MAX_RECIPIENTS);
        assert_eq!((s.blob.len() - HEADER_LEN) % (CHUNK_PLAINTEXT + TAG_LEN), 4096 + TAG_LEN);
        assert_eq!(s.record["size"], s.blob.len());
        assert_eq!(s.site_id, obj.site_id());
        assert_eq!(open(&s.blob, &obj.dek, Some(&s.site_id)).unwrap(), b"inner ciphertext");
        assert!(open(&s.blob, &[7u8; 32], None).is_err());
        let mut bad = s.blob.clone();
        let at = HEADER_LEN + 10;
        bad[at] ^= 1;
        assert!(open(&bad, &obj.dek, None).is_err());
        assert!(open(&s.blob, &obj.dek, Some("00000000000000000000")).is_err());
    }
}
