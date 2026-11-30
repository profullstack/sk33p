//! Free end-to-end encrypted workbook backups on the c0mpute network.
//!
//! Two layers, both made on this machine:
//!
//! 1. **sk33p's encryption** (`vault.rs`): XChaCha20-Poly1305 with a random
//!    256-bit key per file, wrapped by a 256-bit key from the user's
//!    passphrase (Argon2id) or keyfile. Symmetric only, so quantum-safe.
//! 2. **c0mpute's sealed format** (`sealed.rs`): the packaging c0mpute's
//!    storage network accepts. Holders and gateways only ever see this.
//!
//! File names never leave the machine in the clear: each backup is an opaque
//! object, and the list of backups (name, size, date, and the keys needed to
//! fetch each object) is itself an encrypted index object whose network
//! address is derived from the passphrase or keyfile and the account, so any
//! machine with both finds it again. Nothing is stored by sk33p's servers.
use crate::c0mpute::{self, Client, Ctx};
use crate::sealed::{self, Object};
use crate::vault::{self, Secret};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use zeroize::Zeroizing;

/// sk33p's own cap per backup (c0mpute's free app-upload limits are larger:
/// 4 GiB per upload, 20 GiB a day, 200 GiB per account).
pub const MAX_BACKUP_BYTES: usize = 100 * 1024 * 1024;
const MAX_NAME: usize = 200;

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub name: String,
    /// Plaintext size of the workbook.
    pub size: u64,
    /// Bytes stored on the network (both layers, padded).
    pub stored: u64,
    /// Unix seconds of the last backup under this name.
    pub at: u64,
    pub site_id: String,
    obj_name: String,
    seed: [u8; 32],
    dek: [u8; 32],
    seq: u64,
}

impl Entry {
    fn object(&self) -> Object {
        Object { seed: self.seed, name: self.obj_name.clone(), dek: self.dek }
    }
    fn to_json(&self) -> Value {
        json!({"name": self.name, "size": self.size, "stored": self.stored, "at": self.at, "site_id": self.site_id,
               "obj": self.obj_name, "seed": sealed::hex(&self.seed), "dek": sealed::b64url(&self.dek), "seq": self.seq})
    }
    fn from_json(v: &Value) -> Result<Entry, String> {
        let s = |k: &str| v[k].as_str().map(String::from).ok_or(format!("backup index: missing {k}"));
        let n = |k: &str| v[k].as_u64().ok_or(format!("backup index: missing {k}"));
        Ok(Entry {
            name: s("name")?,
            size: n("size")?,
            stored: n("stored")?,
            at: n("at")?,
            site_id: s("site_id")?,
            obj_name: s("obj")?,
            seed: sealed::unhex(&s("seed")?)?.try_into().map_err(|_| "backup index: bad seed")?,
            dek: sealed::from_b64url(&s("dek")?)?.try_into().map_err(|_| "backup index: bad key")?,
            seq: n("seq")?,
        })
    }
    /// What a person (or an agent) should see: no keys.
    pub fn public(&self) -> Value {
        json!({"name": self.name, "size": self.size, "stored": self.stored, "at": self.at, "ref": format!("c0p1:{}", self.site_id)})
    }
}

/// The decrypted list of backups, and where it lives.
pub struct Index {
    pub files: Vec<Entry>,
    seq: u64,
    obj: Object,
    pub found: bool,
}

impl Index {
    fn plaintext(&self, seq: u64) -> Zeroizing<Vec<u8>> {
        Zeroizing::new(json!({"v": 1, "seq": seq, "files": self.files.iter().map(Entry::to_json).collect::<Vec<_>>()}).to_string().into_bytes())
    }
}

/// The index object's keys, from the passphrase/keyfile and the account.
fn index_object(secret: &Secret, identity: &str) -> Result<Object, String> {
    let loc = secret.locator(identity)?;
    let name: [u8; 16] = sealed::hkdf32(loc.as_ref(), b"", b"sk33p index name v1")[..16].try_into().unwrap();
    Ok(Object {
        seed: sealed::hkdf32(loc.as_ref(), b"", b"sk33p index signing seed v1"),
        name: sealed::name_from(&name),
        dek: sealed::hkdf32(loc.as_ref(), b"", b"sk33p index object key v1"),
    })
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(1)
}

/// A signed-in session for backup commands.
pub struct Session {
    client: Client,
    identity: String,
    recipient: [u8; 32],
}

impl Session {
    pub fn open(ctx: &Ctx) -> Result<Session, String> {
        let client = Client::new(ctx.clone())?;
        let identity = client.identity()?;
        let recipient = sealed::parse_identity(&identity)?;
        Ok(Session { client, identity, recipient })
    }

    fn ctx(&self) -> &Ctx {
        &self.client.ctx
    }

    pub fn index(&self, secret: &Secret) -> Result<Index, String> {
        let obj = index_object(secret, &self.identity)?;
        let site = obj.site_id();
        let Some(blob) = c0mpute::fetch(&self.ctx().gateway, &site)? else {
            return Ok(Index { files: vec![], seq: 0, obj, found: false });
        };
        let inner = sealed::open(&blob, &obj.dek, Some(&site))?;
        if inner.is_empty() {
            return Ok(Index { files: vec![], seq: 0, obj, found: false });
        }
        let plain = vault::decrypt(&inner, secret)?;
        let v: Value = serde_json::from_slice(&plain).map_err(|e| format!("backup index: {e}"))?;
        if v["v"] != 1 {
            return Err("backup index is from a newer sk33p; upgrade".into());
        }
        let files = v["files"].as_array().ok_or("backup index: no files")?.iter().map(Entry::from_json).collect::<Result<_, _>>()?;
        Ok(Index { files, seq: v["seq"].as_u64().unwrap_or(0), obj, found: true })
    }

    /// Compare the index address with the one this machine used before, so a
    /// mistyped passphrase does not quietly start a second, empty set.
    fn check_known(&self, idx: &Index, allow_new: bool) -> Result<(), String> {
        let cfg = self.ctx().load()?;
        let known = cfg["index"][&self.identity].as_str();
        if !idx.found && !allow_new && known.is_some_and(|k| k != idx.obj.site_id()) {
            return Err("this passphrase or keyfile is not the one this machine backed up with before (that set is under a different key). \
                        Use the same one, or pass --new-key to start a separate set."
                .into());
        }
        Ok(())
    }

    fn remember(&self, idx: &Index) -> Result<(), String> {
        let mut cfg = self.ctx().load()?;
        if !cfg["index"].is_object() {
            cfg["index"] = json!({});
        }
        cfg["index"][&self.identity] = json!(idx.obj.site_id());
        self.ctx().save(&cfg)
    }

    /// Publish sealed objects plus the new index in one upload session.
    fn publish(&self, mut objects: Vec<sealed::Sealed>, idx: &mut Index, secret: &Secret) -> Result<(), String> {
        let seq = now_ms().max(idx.seq + 1);
        let inner = vault::encrypt(&idx.plaintext(seq), secret)?;
        let index_sealed = sealed::seal(&inner, &idx.obj, &self.recipient, seq)?;
        let root = objects.first().map(|o| o.site_id.clone()).unwrap_or_else(|| index_sealed.site_id.clone());
        objects.push(index_sealed);
        let bytes = objects.iter().map(|o| o.blob.len()).sum();
        let up = self.client.start_upload(bytes, objects.len())?;
        for o in &objects {
            self.client.put_object(&up, &o.site_id, &o.blob, &o.record)?;
        }
        let ids: Vec<String> = objects.iter().map(|o| o.site_id.clone()).collect();
        self.client.complete(&up, &root, &ids)?;
        idx.seq = seq;
        idx.found = true;
        self.remember(idx)
    }

    /// Encrypt `bytes` and store them as backup `name` (replacing an older
    /// backup of that name). `confirm_new` runs before a brand-new set is
    /// started (the CLI asks for the passphrase again there).
    pub fn backup(&self, secret: &Secret, name: &str, bytes: &[u8], allow_new: bool, confirm_new: &dyn Fn() -> Result<(), String>) -> Result<Entry, String> {
        check_name(name)?;
        if bytes.len() > MAX_BACKUP_BYTES {
            return Err(format!("{name}: {} MiB is over the {} MiB free backup limit", bytes.len() >> 20, MAX_BACKUP_BYTES >> 20));
        }
        let mut idx = self.index(secret)?;
        self.check_known(&idx, allow_new)?;
        if !idx.found {
            confirm_new()?;
        }
        let prev = idx.files.iter().position(|e| e.name == name);
        let mut obj = match prev {
            Some(i) => idx.files[i].object(),
            None => Object::fresh(),
        };
        obj.dek = Object::fresh().dek;
        let seq = now_ms().max(prev.map(|i| idx.files[i].seq + 1).unwrap_or(0));
        let inner = vault::encrypt(bytes, secret)?;
        let s = sealed::seal(&inner, &obj, &self.recipient, seq)?;
        let entry = Entry {
            name: name.to_string(),
            size: bytes.len() as u64,
            stored: s.blob.len() as u64,
            at: seq / 1000,
            site_id: s.site_id.clone(),
            obj_name: obj.name.clone(),
            seed: obj.seed,
            dek: obj.dek,
            seq,
        };
        match prev {
            Some(i) => idx.files[i] = entry.clone(),
            None => idx.files.push(entry.clone()),
        }
        self.publish(vec![s], &mut idx, secret)?;
        Ok(entry)
    }

    pub fn list(&self, secret: &Secret) -> Result<Vec<Entry>, String> {
        let idx = self.index(secret)?;
        if !idx.found {
            let cfg = self.ctx().load()?;
            if cfg["index"][&self.identity].as_str().is_some_and(|k| k != idx.obj.site_id()) {
                return Err("no backups under this passphrase or keyfile (this machine used a different one before)".into());
            }
        }
        Ok(idx.files)
    }

    /// The decrypted bytes of backup `name`.
    pub fn restore(&self, secret: &Secret, name: &str) -> Result<(Entry, Zeroizing<Vec<u8>>), String> {
        let idx = self.index(secret)?;
        let e = idx.files.into_iter().find(|e| e.name == name).ok_or_else(|| format!("no backup named {name:?} (see `sk33p backups`)"))?;
        let blob = c0mpute::fetch(&self.ctx().gateway, &e.site_id)?.ok_or_else(|| format!("{name}: the network has no copy of this backup right now"))?;
        let inner = sealed::open(&blob, &e.dek, Some(&e.site_id))?;
        let plain = vault::decrypt(&inner, secret)?;
        Ok((e, plain))
    }

    /// Drop backup `name` from the index and replace its object on the
    /// network with an empty one, so holders stop keeping the ciphertext.
    pub fn remove(&self, secret: &Secret, name: &str) -> Result<Entry, String> {
        let mut idx = self.index(secret)?;
        let i = idx.files.iter().position(|e| e.name == name).ok_or_else(|| format!("no backup named {name:?}"))?;
        let e = idx.files.remove(i);
        let mut obj = e.object();
        obj.dek = Object::fresh().dek;
        let empty = sealed::seal(&[], &obj, &self.recipient, now_ms().max(e.seq + 1))?;
        self.publish(vec![empty], &mut idx, secret)?;
        Ok(e)
    }
}

fn check_name(name: &str) -> Result<(), String> {
    if name.trim().is_empty() || name.len() > MAX_NAME || name.chars().any(|c| c.is_control()) {
        return Err(format!("backup name must be 1-{MAX_NAME} printable characters"));
    }
    Ok(())
}

/// The file name a backup restores to by default: its name without any path.
pub fn default_out(name: &str) -> PathBuf {
    let base = Path::new(name).file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    PathBuf::from(if base.is_empty() || base == ".." { "restored.sker".into() } else { base })
}

/// Write a restored file without clobbering anything unless asked.
pub fn write_out(path: &Path, bytes: &[u8], overwrite: bool) -> Result<(), String> {
    if path.exists() && !overwrite {
        return Err(format!("{} exists: pass -o OUT or --force", path.display()));
    }
    std::fs::write(path, bytes).map_err(|e| format!("{}: {e}", path.display()))
}

pub fn human(n: u64) -> String {
    match n {
        n if n >= 1 << 30 => format!("{:.1} GiB", n as f64 / (1u64 << 30) as f64),
        n if n >= 1 << 20 => format!("{:.1} MiB", n as f64 / (1u64 << 20) as f64),
        n if n >= 1 << 10 => format!("{:.1} KiB", n as f64 / 1024.0),
        n => format!("{n} B"),
    }
}

/// Unix seconds as `YYYY-MM-DD HH:MM` UTC.
pub fn date(secs: u64) -> String {
    let days = (secs / 86400) as i64;
    let (h, m) = ((secs % 86400) / 3600, (secs % 3600) / 60);
    // civil-from-days (Howard Hinnant)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + (mo <= 2) as i64;
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{m:02}")
}

// ── secrets ─────────────────────────────────────────────────────────────────

/// A keyfile's bytes; `create` makes a new 32-byte random one (mode 0600).
pub fn read_keyfile(path: &Path, create: bool) -> Result<Secret, String> {
    if !path.exists() && create {
        use rand::RngCore;
        let mut k = Zeroizing::new([0u8; 32]);
        rand::rngs::OsRng.fill_bytes(k.as_mut());
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600);
        }
        use std::io::Write;
        o.open(path).and_then(|mut f| f.write_all(k.as_ref())).map_err(|e| format!("{}: {e}", path.display()))?;
        eprintln!("created keyfile {} (32 random bytes). Keep a copy somewhere safe: without it these backups cannot be opened.", path.display());
    }
    let b = std::fs::read(path).map_err(|e| format!("keyfile {}: {e}", path.display()))?;
    Secret::keyfile(b)
}

/// The secret for agents and scripts: an explicit keyfile, else
/// $SK33P_BACKUP_KEYFILE, else $SK33P_PASSPHRASE.
pub fn secret_from_env(keyfile: Option<&str>, create: bool) -> Result<Option<Secret>, String> {
    if let Some(k) = keyfile.map(String::from).or_else(|| std::env::var("SK33P_BACKUP_KEYFILE").ok().filter(|s| !s.is_empty())) {
        return read_keyfile(Path::new(&k), create).map(Some);
    }
    Ok(std::env::var("SK33P_PASSPHRASE").ok().filter(|s| !s.is_empty()).map(Secret::passphrase))
}

fn prompt(msg: &str) -> Result<String, String> {
    rpassword::prompt_password(msg).map_err(|e| format!("cannot read a passphrase here ({e}): use --keyfile or $SK33P_PASSPHRASE"))
}

// ── CLI ─────────────────────────────────────────────────────────────────────

struct Flags {
    pos: Vec<String>,
    name: Option<String>,
    out: Option<String>,
    keyfile: Option<String>,
    token: Option<String>,
    rm: Option<String>,
    bools: Vec<String>,
}

fn flags(args: &[String]) -> Result<Flags, String> {
    let mut f = Flags { pos: vec![], name: None, out: None, keyfile: None, token: None, rm: None, bools: vec![] };
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut val = |what: &str| it.next().cloned().ok_or(format!("{a} needs {what}"));
        match a.as_str() {
            "--name" | "-n" => f.name = Some(val("a name")?),
            "-o" | "--out" => f.out = Some(val("a path")?),
            "--keyfile" | "-k" => f.keyfile = Some(val("a path")?),
            "--token" => f.token = Some(val("a c0mpute API key")?),
            "--rm" => f.rm = Some(val("a backup name")?),
            "--force" | "--new-key" | "--json" | "--no-browser" => f.bools.push(a.clone()),
            x if x.starts_with('-') && x.len() > 1 => return Err(format!("unknown option {x}")),
            _ => f.pos.push(a.clone()),
        }
    }
    Ok(f)
}

impl Flags {
    fn has(&self, f: &str) -> bool {
        self.bools.iter().any(|b| b == f)
    }
    fn secret(&self, create: bool) -> Result<Secret, String> {
        if let Some(s) = secret_from_env(self.keyfile.as_deref(), create)? {
            return Ok(s);
        }
        let p = prompt("backup passphrase: ")?;
        if p.is_empty() {
            return Err("empty passphrase".into());
        }
        Ok(Secret::passphrase(p))
    }
}

/// The re-type check before a new set starts with a prompted passphrase.
fn confirm_for(f: &Flags) -> impl Fn() -> Result<(), String> + '_ {
    move || {
        let interactive = f.keyfile.is_none()
            && std::env::var("SK33P_BACKUP_KEYFILE").map(|s| s.is_empty()).unwrap_or(true)
            && std::env::var("SK33P_PASSPHRASE").map(|s| s.is_empty()).unwrap_or(true);
        if !interactive {
            return Ok(());
        }
        eprintln!("No backups yet under this passphrase. It encrypts every backup on this machine;");
        eprintln!("sk33p and c0mpute never see it and cannot recover it. Lose it and the backups are gone.");
        Ok(())
    }
}

pub fn cmd(which: &str, args: &[String]) -> Result<(), String> {
    let f = flags(args)?;
    let ctx = Ctx::from_env()?;
    match which {
        "login" => {
            if let Some(t) = f.token.clone().or_else(|| f.pos.first().cloned()) {
                c0mpute::save_token(&ctx, t.trim(), c0mpute::SCOPE, "key")?;
                let s = Session::open(&ctx)?;
                println!("signed in to c0mpute with an API key; storage identity {}", s.identity);
                return Ok(());
            }
            let no_browser = f.has("--no-browser");
            let scope = c0mpute::login(&ctx, |url| {
                eprintln!("Sign in with c0mpute in your browser:\n  {url}\n(waiting for the browser to come back to this machine...)");
                if !no_browser {
                    for opener in ["xdg-open", "open"] {
                        let ok = std::process::Command::new(opener)
                            .arg(url)
                            .stdout(std::process::Stdio::null())
                            .stderr(std::process::Stdio::null())
                            .spawn()
                            .is_ok();
                        if ok {
                            break;
                        }
                    }
                }
            })?;
            println!("signed in to c0mpute (scope: {scope}); token saved to {}", ctx.config.display());
            match Session::open(&ctx) {
                Ok(s) => println!("storage identity {}: `sk33p backup FILE` is ready", s.identity),
                Err(e) => eprintln!("note: {e}"),
            }
            Ok(())
        }
        "logout" => {
            if c0mpute::logout(&ctx)? {
                println!("signed out of c0mpute");
            } else {
                println!("not signed in");
            }
            Ok(())
        }
        "backup" => {
            let s = Session::open(&ctx)?;
            if let Some(name) = &f.rm {
                let secret = f.secret(false)?;
                let e = s.remove(&secret, name)?;
                println!("removed backup {} ({})", e.name, human(e.size));
                return Ok(());
            }
            let [file] = f.pos.as_slice() else {
                return Err("usage: sk33p backup FILE [--name NAME] [--keyfile K] | sk33p backup --rm NAME".into());
            };
            let bytes = std::fs::read(file).map_err(|e| format!("{file}: {e}"))?;
            let name = f.name.clone().unwrap_or_else(|| default_out(file).to_string_lossy().into_owned());
            let secret = f.secret(true)?;
            let is_prompted = matches!(secret, Secret::Passphrase(..)) && f.keyfile.is_none() && std::env::var("SK33P_PASSPHRASE").map(|v| v.is_empty()).unwrap_or(true);
            let first = confirm_for(&f);
            let confirm = || -> Result<(), String> {
                first()?;
                if is_prompted {
                    let again = prompt("repeat the passphrase: ")?;
                    let Secret::Passphrase(p, _) = &secret else { unreachable!() };
                    if again.as_str() != p.as_str() {
                        return Err("passphrases do not match; nothing was uploaded".into());
                    }
                }
                Ok(())
            };
            let e = s.backup(&secret, &name, &bytes, f.has("--new-key"), &confirm)?;
            println!("backed up {} ({}) to c0mpute: encrypted here, {} on the network", e.name, human(e.size), human(e.stored));
            Ok(())
        }
        "backups" => {
            let s = Session::open(&ctx)?;
            let files = s.list(&f.secret(false)?)?;
            if f.has("--json") {
                println!("{}", json!(files.iter().map(Entry::public).collect::<Vec<_>>()));
            } else if files.is_empty() {
                println!("no backups yet: sk33p backup FILE");
            } else {
                let w = files.iter().map(|e| e.name.chars().count()).max().unwrap_or(4).max(4);
                println!("{:<w$}  {:>10}  BACKED UP (UTC)", "NAME", "SIZE");
                for e in &files {
                    println!("{:<w$}  {:>10}  {}", e.name, human(e.size), date(e.at));
                }
            }
            Ok(())
        }
        "restore" => {
            let [name] = f.pos.as_slice() else {
                return Err("usage: sk33p restore NAME [-o OUT] [--force]".into());
            };
            let s = Session::open(&ctx)?;
            let (e, bytes) = s.restore(&f.secret(false)?, name)?;
            let out = f.out.clone().map(PathBuf::from).unwrap_or_else(|| default_out(name));
            write_out(&out, &bytes, f.has("--force"))?;
            println!("restored {} ({}) to {}", e.name, human(e.size), out.display());
            Ok(())
        }
        _ => Err(format!("unknown command {which}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::io::{Read, Write};
    use std::sync::{Arc, Mutex};

    #[test]
    fn dates_and_sizes() {
        assert_eq!(date(0), "1970-01-01 00:00");
        assert_eq!(date(1_796_056_974), "2026-11-30 16:42");
        assert_eq!(human(1536), "1.5 KiB");
        assert_eq!(default_out("../../etc/passwd"), PathBuf::from("passwd"));
        assert_eq!(default_out("budget.xlsx"), PathBuf::from("budget.xlsx"));
        assert!(check_name("").is_err() && check_name("a\nb").is_err() && check_name("Q3 budget.xlsx").is_ok());
    }

    /// Everything the stand-in saw: requests (method, path, body) and the
    /// latest published blob per site.
    #[derive(Default)]
    struct World {
        requests: Vec<(String, String, Vec<u8>)>,
        sites: HashMap<String, (u64, Vec<u8>)>,
        staged: HashMap<String, Vec<u8>>,
        code_challenge: String,
        token: String,
    }

    type Request = (String, String, HashMap<String, String>, Vec<u8>);

    fn read_request(s: &mut std::net::TcpStream) -> Option<Request> {
        let mut buf = vec![];
        let mut chunk = [0u8; 65536];
        let (head_end, len) = loop {
            let n = s.read(&mut chunk).ok()?;
            if n == 0 {
                return None;
            }
            buf.extend_from_slice(&chunk[..n]);
            if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&buf[..i]).to_string();
                let len = head.lines().find_map(|l| l.to_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse().unwrap_or(0))).unwrap_or(0usize);
                break (i, len);
            }
        };
        while buf.len() < head_end + 4 + len {
            let n = s.read(&mut chunk).ok()?;
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
        }
        let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
        let mut lines = head.lines();
        let first: Vec<&str> = lines.next()?.split_whitespace().collect();
        let headers = lines.filter_map(|l| l.split_once(':').map(|(k, v)| (k.trim().to_lowercase(), v.trim().to_string()))).collect();
        Some((first[0].to_string(), first[1].to_string(), headers, buf[head_end + 4..].to_vec()))
    }

    /// A stand-in for c0mpute.com + its ingest/read gateway. It checks what
    /// the real gateway checks: ticket, sealed shape, record signature over
    /// the manifest of the uploaded bytes, and a growing seq.
    fn fake_c0mpute(identity: String) -> (String, Arc<Mutex<World>>) {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        let world = Arc::new(Mutex::new(World::default()));
        let w = world.clone();
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { continue };
                let Some((method, target, headers, body)) = read_request(&mut s) else { continue };
                let mut st = w.lock().unwrap();
                st.requests.push((method.clone(), target.clone(), body.clone()));
                let path = target.split('?').next().unwrap().to_string();
                let auth = headers.get("authorization").cloned().unwrap_or_default();
                let token_ok = !st.token.is_empty() && auth == format!("Bearer {}", st.token);
                let form = |b: &[u8]| -> HashMap<String, String> {
                    String::from_utf8_lossy(b).split('&').filter_map(|kv| kv.split_once('=')).map(|(k, v)| (k.to_string(), c0mpute_test_decode(v))).collect()
                };
                let (status, ctype, out): (&str, &str, Vec<u8>) = match (method.as_str(), path.as_str()) {
                    ("GET", "/oauth/authorize") => {
                        let q = form(target.split_once('?').unwrap().1.as_bytes());
                        assert_eq!(q["client_id"], c0mpute::CLIENT_ID);
                        assert_eq!(q["scope"], "storage:write");
                        assert_eq!(q["code_challenge_method"], "S256");
                        st.code_challenge = q["code_challenge"].clone();
                        let loc = format!("{}?code=c0a_testcode&state={}", q["redirect_uri"], q["state"]);
                        let _ = write!(s, "HTTP/1.1 302 Found\r\nlocation: {loc}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
                        continue;
                    }
                    ("POST", "/api/oauth/token") => {
                        let f = form(&body);
                        use sha2::Digest;
                        let ok = f.get("code").map(String::as_str) == Some("c0a_testcode")
                            && sealed::b64url(&sha2::Sha256::digest(f["code_verifier"].as_bytes())) == st.code_challenge
                            && f["redirect_uri"].starts_with("http://127.0.0.1:");
                        if ok {
                            st.token = "c0k_test_storage_only".into();
                            ("200 OK", "application/json", br#"{"access_token":"c0k_test_storage_only","token_type":"Bearer","scope":"storage:write"}"#.to_vec())
                        } else {
                            ("400 Bad Request", "application/json", br#"{"error":"invalid_grant"}"#.to_vec())
                        }
                    }
                    ("POST", "/api/oauth/revoke") => {
                        st.token.clear();
                        ("200 OK", "application/json", b"{}".to_vec())
                    }
                    (_, p) if p.starts_with("/api/") && !token_ok => ("401 Unauthorized", "application/json", br#"{"error":{"code":"unauthorized","message":"no"}}"#.to_vec()),
                    ("GET", "/api/v1/storage/identity") => ("200 OK", "application/json", json!({"linked": true, "identity": identity}).to_string().into_bytes()),
                    ("POST", "/api/v1/storage/uploads") => {
                        let v: Value = serde_json::from_slice(&body).unwrap();
                        assert!(v["objects"].as_u64().unwrap() >= 2 && v["bytes"].as_u64().unwrap() > 0);
                        ("201 Created", "application/json", json!({"upload_id": "up_1", "ticket": "tkt_1", "ingest_url": base_of(&headers)}).to_string().into_bytes())
                    }
                    ("POST", p) if p.starts_with("/api/v1/storage/uploads/") => ("200 OK", "application/json", br#"{"status":"publishing"}"#.to_vec()),
                    ("PUT", p) if p.starts_with("/storage/v1/sealed/") => {
                        assert_eq!(auth, "Bearer tkt_1");
                        let site = p.rsplit('/').next().unwrap().to_string();
                        let off: usize = target.split("offset=").nth(1).unwrap().parse().unwrap();
                        let staged = st.staged.entry(site).or_default();
                        assert_eq!(off, staged.len());
                        staged.extend_from_slice(&body);
                        ("200 OK", "application/json", json!({"received": staged.len()}).to_string().into_bytes())
                    }
                    ("POST", p) if p.starts_with("/storage/v1/sealed/") && p.ends_with("/finish") => {
                        let site = p.split('/').nth(4).unwrap().to_string();
                        let rec: Value = serde_json::from_slice::<Value>(&body).unwrap()["record"].clone();
                        let blob = st.staged.remove(&site).unwrap();
                        match check_record(&site, &rec, &blob, st.sites.get(&site).map(|x| x.0)) {
                            Ok(seq) => {
                                st.sites.insert(site, (seq, blob));
                                ("200 OK", "application/json", br#"{"published":true}"#.to_vec())
                            }
                            Err(e) => ("400 Bad Request", "application/json", json!({ "error": e }).to_string().into_bytes()),
                        }
                    }
                    ("GET", p) if p.starts_with("/s/") && p.ends_with("/o") => {
                        let site = p.split('/').nth(2).unwrap();
                        match st.sites.get(site) {
                            Some((_, b)) => ("200 OK", "application/octet-stream", b.clone()),
                            None => ("404 Not Found", "text/plain", b"not found".to_vec()),
                        }
                    }
                    _ => ("404 Not Found", "text/plain", b"no route".to_vec()),
                };
                let _ = write!(s, "HTTP/1.1 {status}\r\ncontent-type: {ctype}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", out.len());
                let _ = s.write_all(&out);
            }
        });
        (base, world)
    }

    fn base_of(h: &HashMap<String, String>) -> String {
        format!("http://{}", h["host"])
    }

    /// The real gateway's checks, in brief.
    fn check_record(site: &str, rec: &Value, blob: &[u8], have: Option<u64>) -> Result<u64, String> {
        if rec["v"] != 1 || rec["site_id"] != site || rec["domains"] != json!([]) || rec["size"] != blob.len() {
            return Err("bad record".into());
        }
        if blob[..8] != sealed::MAGIC || u16::from_be_bytes([blob[56], blob[57]]) != 16 {
            return Err("not sealed".into());
        }
        let name = rec["name"].as_str().unwrap();
        let owner = rec["owner"].as_str().unwrap();
        if sealed::site_id_for(owner, name) != site {
            return Err("site id".into());
        }
        let hashes: Vec<String> = blob.chunks(1 << 20).map(|c| format!("\"{}\"", sealed::hex(blake3::hash(c).as_bytes()))).collect();
        let manifest = format!(
            "{{\"v\":1,\"name\":\"{name}\",\"files\":{{\"o\":{{\"size\":{},\"content_type\":\"application/octet-stream\",\"chunks\":[{}]}}}}}}",
            blob.len(),
            hashes.join(",")
        );
        if sealed::hex(blake3::hash(manifest.as_bytes()).as_bytes()) != rec["manifest"] {
            return Err("manifest".into());
        }
        let seq = rec["seq"].as_u64().unwrap();
        let msg = format!("c0mpute-hosting-v1\n{site}\n{name}\n{owner}\n{}\n{seq}\n{}\n", rec["manifest"].as_str().unwrap(), blob.len());
        let pk: [u8; 32] = sealed::unhex(owner).unwrap().try_into().unwrap();
        let sig = ed25519_dalek::Signature::from_slice(&sealed::unhex(rec["sig"].as_str().unwrap()).unwrap()).unwrap();
        ed25519_dalek::VerifyingKey::from_bytes(&pk).unwrap().verify_strict(msg.as_bytes(), &sig).map_err(|_| "record signature")?;
        if have.is_some_and(|h| h >= seq) {
            return Err("an equal or newer version is already on the network".into());
        }
        Ok(seq)
    }

    #[test]
    fn login_backup_list_restore_remove_against_a_stand_in() {
        let id_secret = [5u8; 32];
        let id_pub = x25519_dalek::PublicKey::from(&x25519_dalek::StaticSecret::from(id_secret));
        let identity = format!("c0ps1.{}", sealed::b64url(id_pub.as_bytes()));
        let (base, world) = fake_c0mpute(identity.clone());
        let dir = std::env::temp_dir().join(format!("sk33p-backup-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = Ctx { base: base.clone(), gateway: base.clone(), config: dir.join("cfg").join("c0mpute.json") };

        // Sign in: the "browser" follows the authorize redirect to our loopback port.
        let scope = c0mpute::login(&ctx, |url| {
            let url = url.to_string();
            std::thread::spawn(move || {
                let _ = ureq::get(&url).call();
            });
        })
        .unwrap();
        assert_eq!(scope, "storage:write");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&ctx.config).unwrap().permissions().mode() & 0o777, 0o600);
        }
        assert_eq!(ctx.token().unwrap(), "c0k_test_storage_only");

        let s = Session::open(&ctx).unwrap();
        let pass = "orange tractor 42 lantern";
        let secret = Secret::passphrase(pass.into());
        assert!(s.list(&secret).unwrap().is_empty());

        let name = "Q3-forecast-SECRETNAME.xlsx";
        let content = b"PK\x03\x04 pretend workbook: revenue,expenses,SECRETCELL".to_vec();
        let confirmed = std::cell::Cell::new(0);
        let e = s.backup(&secret, name, &content, false, &|| {
            confirmed.set(confirmed.get() + 1);
            Ok(())
        })
        .unwrap();
        assert_eq!(confirmed.get(), 1, "a new set is confirmed once");
        assert_eq!(e.size, content.len() as u64);
        let e2 = s.backup(&secret, "notes.csv", b"a,b\n1,2\n", false, &|| panic!("not a new set")).unwrap();

        let listed = s.list(&secret).unwrap();
        assert_eq!(listed.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), vec![name, "notes.csv"]);
        assert_eq!(listed[1].size, 8);

        let (_, back) = s.restore(&secret, name).unwrap();
        assert_eq!(&back[..], &content[..]);

        // Backing up the same name again replaces that object (same site, newer seq).
        let newer = b"PK\x03\x04 version two".to_vec();
        let e3 = s.backup(&secret, name, &newer, false, &|| panic!()).unwrap();
        assert_eq!(e3.site_id, e.site_id);
        assert_eq!(&s.restore(&secret, name).unwrap().1[..], &newer[..]);

        // Wrong passphrase: no backups found, and it will not start a second set by accident.
        let wrong = Secret::passphrase("orange tractor 43 lantern".into());
        assert!(s.list(&wrong).unwrap_err().contains("different one"));
        assert!(s.backup(&wrong, "x", b"x", false, &|| Ok(())).unwrap_err().contains("--new-key"));
        assert!(s.restore(&wrong, name).is_err());

        // What left this machine: no file name, no plaintext, no passphrase, no keys.
        {
            let w = world.lock().unwrap();
            let all: Vec<u8> = w.requests.iter().flat_map(|(m, t, b)| [m.as_bytes(), t.as_bytes(), b.as_slice()].concat()).collect();
            let has = |needle: &[u8]| all.windows(needle.len()).any(|x| x == needle);
            for leak in [&b"SECRETNAME"[..], b"Q3-forecast", b"SECRETCELL", b"notes.csv", pass.as_bytes(), b"orange tractor"] {
                assert!(!has(leak), "{:?} was sent to c0mpute", String::from_utf8_lossy(leak));
            }
            assert!(!has(&e.dek) && !has(sealed::b64url(&e.dek).as_bytes()) && !has(sealed::hex(&e.seed).as_bytes()), "a key was sent");
            assert!(!has(&e2.dek));
            // Every uploaded object is c0mpute ciphertext.
            for (_, b) in w.sites.values() {
                assert_eq!(&b[..8], &sealed::MAGIC);
            }
            assert_eq!(w.sites.len(), 3, "two backups and one index");
        }

        // The owner's c0mpute identity can open the outer layer (as `c0mpute storage get`
        // would), and finds only sk33p ciphertext inside.
        {
            let w = world.lock().unwrap();
            let blob = &w.sites[&e.site_id].1;
            let inner = open_with_identity(blob, &id_secret).expect("wrapped to the owner");
            assert_eq!(&inner[..8], vault::MAGIC);
            assert_eq!(vault::header(&inner).unwrap().kdf, vault::KDF_ARGON2ID);
        }

        // Remove: gone from the list, and its object is replaced by an empty one.
        s.remove(&secret, "notes.csv").unwrap();
        assert_eq!(s.list(&secret).unwrap().len(), 1);
        {
            let w = world.lock().unwrap();
            let blob = &w.sites[&e2.site_id].1;
            assert!(sealed::open(blob, &e2.dek, None).is_err(), "old key no longer opens it");
        }
        assert!(s.restore(&secret, "notes.csv").unwrap_err().contains("no backup named"));

        // Another machine: same account + passphrase find everything (no local state).
        let ctx2 = Ctx { config: dir.join("cfg2").join("c0mpute.json"), ..ctx.clone() };
        c0mpute::save_token(&ctx2, "c0k_test_storage_only", "storage:write", "key").unwrap();
        let s2 = Session::open(&ctx2).unwrap();
        assert_eq!(s2.list(&Secret::passphrase(pass.into())).unwrap().len(), 1);

        // Keyfile sets are separate from passphrase sets.
        let kf = dir.join("backup.key");
        let k = read_keyfile(&kf, true).unwrap();
        s2.backup(&k, "k.sker", b"keyfile backup", true, &|| Ok(())).unwrap();
        assert_eq!(&s2.restore(&read_keyfile(&kf, false).unwrap(), "k.sker").unwrap().1[..], b"keyfile backup");

        // Logout revokes and forgets the token.
        assert!(c0mpute::logout(&ctx).unwrap());
        assert!(ctx.token().is_err());
        assert!(Session::open(&ctx2).err().unwrap().contains("sk33p login"), "revoked at the server");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Unwrap the data key with the owner's X25519 storage secret by trying
    /// every slot (what the c0mpute CLI does), then open.
    fn open_with_identity(blob: &[u8], secret: &[u8; 32]) -> Option<Vec<u8>> {
        use aes_gcm::aead::{Aead, KeyInit, Payload};
        let me = x25519_dalek::PublicKey::from(&x25519_dalek::StaticSecret::from(*secret));
        let aad = [&blob[..8], &blob[8..24], &blob[24..56]].concat();
        for i in 0..16 {
            let slot = &blob[60 + i * 80..60 + (i + 1) * 80];
            let eph: [u8; 32] = slot[..32].try_into().unwrap();
            let ss = x25519_dalek::StaticSecret::from(*secret).diffie_hellman(&x25519_dalek::PublicKey::from(eph));
            let kek = sealed::hkdf32(ss.as_bytes(), &[&eph[..], me.as_bytes()].concat(), b"c0mpute-private-v1 wrap");
            let c = aes_gcm::Aes256Gcm::new((&kek).into());
            if let Ok(dek) = c.decrypt((&[0u8; 12]).into(), Payload { msg: &slot[32..], aad: &aad }) {
                return sealed::open(blob, &dek.try_into().ok()?, None).ok();
            }
        }
        None
    }

    fn c0mpute_test_decode(v: &str) -> String {
        let mut out = vec![];
        let b = v.as_bytes();
        let mut i = 0;
        while i < b.len() {
            if b[i] == b'%' && i + 2 < b.len() {
                out.push(u8::from_str_radix(&v[i + 1..i + 3], 16).unwrap());
                i += 3;
            } else {
                out.push(if b[i] == b'+' { b' ' } else { b[i] });
                i += 1;
            }
        }
        String::from_utf8(out).unwrap()
    }
}
