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
    /// The network answered with an older list than this machine last
    /// published (a gateway that has not caught up yet).
    pub stale: bool,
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
    /// First wait before re-reading a list the network served stale; each
    /// further try waits this much longer (five tries).
    pub stale_wait: std::time::Duration,
}

const STALE_TRIES: u32 = 5;

impl Session {
    pub fn open(ctx: &Ctx) -> Result<Session, String> {
        Session::with_client(Client::new(ctx.clone())?)
    }

    pub fn with_client(client: Client) -> Result<Session, String> {
        let identity = client.identity()?;
        let recipient = sealed::parse_identity(&identity)?;
        Ok(Session { client, identity, recipient, stale_wait: std::time::Duration::from_secs(1) })
    }

    fn ctx(&self) -> &Ctx {
        &self.client.ctx
    }

    /// The list of backups as the network has it. Gateways catch up with a
    /// new version at their own pace, so a read right after a write can
    /// return the version before: this machine remembers the newest version
    /// it published and re-reads (for up to ~15 s) until the network is at
    /// least that new. Still older after that: `stale` is set, and nothing
    /// may be written on top of it.
    pub fn index(&self, secret: &Secret) -> Result<Index, String> {
        let obj = index_object(secret, &self.identity)?;
        let site = obj.site_id();
        let cfg = self.ctx().load()?;
        let known_seq = if cfg["index"][&self.identity].as_str() == Some(site.as_str()) { cfg["index_seq"][&self.identity].as_u64().unwrap_or(0) } else { 0 };
        let mut tries = 0;
        loop {
            let mut idx = self.read_index(secret, &obj, &site)?;
            idx.stale = idx.seq < known_seq;
            if !idx.stale || tries >= STALE_TRIES {
                return Ok(idx);
            }
            tries += 1;
            std::thread::sleep(self.stale_wait * tries);
        }
    }

    fn read_index(&self, secret: &Secret, obj: &Object, site: &str) -> Result<Index, String> {
        let none = || Index { files: vec![], seq: 0, obj: obj.clone(), found: false, stale: false };
        let Some(blob) = c0mpute::fetch(&self.ctx().gateway, site)? else {
            return Ok(none());
        };
        let inner = sealed::open(&blob, &obj.dek, Some(site))?;
        if inner.is_empty() {
            return Ok(none());
        }
        let plain = vault::decrypt(&inner, secret)?;
        let v: Value = serde_json::from_slice(&plain).map_err(|e| format!("backup index: {e}"))?;
        if v["v"] != 1 {
            return Err("backup index is from a newer sk33p; upgrade".into());
        }
        let files = v["files"].as_array().ok_or("backup index: no files")?.iter().map(Entry::from_json).collect::<Result<_, _>>()?;
        Ok(Index { files, seq: v["seq"].as_u64().unwrap_or(0), obj: obj.clone(), found: true, stale: false })
    }

    /// Is this the key this machine backed up with before? (Only a machine
    /// that has backed up can tell; anywhere else a wrong passphrase simply
    /// finds no backups, because the list's address comes from the key.)
    fn other_key_used_here(&self, idx: &Index) -> Result<bool, String> {
        Ok(self.ctx().load()?["index"][&self.identity].as_str().is_some_and(|k| k != idx.obj.site_id()))
    }

    /// For commands that need an existing backup: say why there is none.
    fn nothing_here(&self, idx: &Index, name: &str) -> Result<String, String> {
        Ok(if self.other_key_used_here(idx)? {
            WRONG_KEY.to_string()
        } else {
            format!("no backup named {name:?}: there are no backups under this passphrase or keyfile (each passphrase has its own set; a mistyped one finds nothing)")
        })
    }

    fn refuse_stale(idx: &Index) -> Result<(), String> {
        if idx.stale {
            return Err("c0mpute is still handing out an older copy of your backup list than this machine last saved. Nothing was changed; try again in a minute".into());
        }
        Ok(())
    }

    /// Compare the index address with the one this machine used before, so a
    /// mistyped passphrase does not quietly start a second, empty set.
    fn check_known(&self, idx: &Index, allow_new: bool) -> Result<(), String> {
        let cfg = self.ctx().load()?;
        let known = cfg["index"][&self.identity].as_str();
        if !idx.found && !allow_new && known.is_some_and(|k| k != idx.obj.site_id()) {
            return Err(format!("{WRONG_KEY} Nothing was uploaded. To start a separate set under this one on purpose, pass --new-key."));
        }
        Ok(())
    }

    fn remember(&self, idx: &Index) -> Result<(), String> {
        let mut cfg = self.ctx().load()?;
        if !cfg["index"].is_object() {
            cfg["index"] = json!({});
        }
        cfg["index"][&self.identity] = json!(idx.obj.site_id());
        if !cfg["index_seq"].is_object() {
            cfg["index_seq"] = json!({});
        }
        cfg["index_seq"][&self.identity] = json!(idx.seq);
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
        idx.stale = false;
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
        Self::refuse_stale(&idx)?;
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
        if !idx.found && self.other_key_used_here(&idx)? {
            return Err(WRONG_KEY.into());
        }
        Self::warn_stale(&idx);
        Ok(idx.files)
    }

    /// The decrypted bytes of backup `name`.
    pub fn restore(&self, secret: &Secret, name: &str) -> Result<(Entry, Zeroizing<Vec<u8>>), String> {
        let idx = self.index(secret)?;
        if !idx.found {
            return Err(self.nothing_here(&idx, name)?);
        }
        Self::warn_stale(&idx);
        let e = idx.files.into_iter().find(|e| e.name == name).ok_or_else(|| format!("no backup named {name:?} (see `sk33p backups`)"))?;
        let blob = c0mpute::fetch(&self.ctx().gateway, &e.site_id)?.ok_or_else(|| format!("{name}: the network has no copy of this backup right now"))?;
        let inner = sealed::open(&blob, &e.dek, Some(&e.site_id))?;
        let plain = vault::decrypt(&inner, secret)?;
        Ok((e, plain))
    }

    /// Drop backup `name` from the index and replace its object on the
    /// network with an empty one, so holders stop keeping the ciphertext.
    /// `name` is a backup's name, or the path of the file it was made from
    /// (`backup --rm ./work/budget.xlsx` removes `budget.xlsx`).
    pub fn remove(&self, secret: &Secret, name: &str) -> Result<Entry, String> {
        let mut idx = self.index(secret)?;
        if !idx.found {
            return Err(self.nothing_here(&idx, name)?);
        }
        Self::refuse_stale(&idx)?;
        let base = default_out(name).to_string_lossy().into_owned();
        let i = idx
            .files
            .iter()
            .position(|e| e.name == name)
            .or_else(|| idx.files.iter().position(|e| e.name == base))
            .ok_or_else(|| format!("no backup named {name:?} (see `sk33p backups`)"))?;
        let e = idx.files.remove(i);
        let mut obj = e.object();
        obj.dek = Object::fresh().dek;
        let empty = sealed::seal(&[], &obj, &self.recipient, now_ms().max(e.seq + 1))?;
        self.publish(vec![empty], &mut idx, secret)?;
        Ok(e)
    }
}

impl Session {
    fn warn_stale(idx: &Index) {
        if idx.stale {
            eprintln!("note: c0mpute is still handing out an older copy of your backup list; the newest changes may be missing for a minute");
        }
    }
}

const WRONG_KEY: &str = "wrong passphrase or keyfile: this machine's backups are under a different one (no backups exist under the one given).";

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
    rpassword::prompt_password(msg).map_err(|e| format!("cannot ask for a passphrase here ({e}): use --passphrase-stdin, $SK33P_PASSPHRASE or --keyfile"))
}

/// The passphrase for scripts: the first line of `input` (stdin), without
/// its line ending. It is never echoed and never written anywhere.
pub fn passphrase_from(mut input: impl std::io::BufRead) -> Result<Secret, String> {
    let mut line = Zeroizing::new(String::new());
    input.read_line(&mut line).map_err(|e| format!("--passphrase-stdin: {e}"))?;
    let p = line.trim_end_matches(['\n', '\r']);
    if p.is_empty() {
        return Err("--passphrase-stdin: no passphrase on standard input".into());
    }
    Ok(Secret::passphrase(p.to_string()))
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
            "--force" | "--new-key" | "--json" | "--no-browser" | "--passphrase-stdin" => f.bools.push(a.clone()),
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
    /// The backup key, and whether it was typed at a prompt (only then is
    /// a new set confirmed by typing it again). Order: --keyfile,
    /// --passphrase-stdin, $SK33P_BACKUP_KEYFILE, $SK33P_PASSPHRASE, prompt.
    fn secret(&self, create: bool) -> Result<(Secret, bool), String> {
        if self.keyfile.is_none() && self.has("--passphrase-stdin") {
            return Ok((passphrase_from(std::io::stdin().lock())?, false));
        }
        if let Some(s) = secret_from_env(self.keyfile.as_deref(), create)? {
            return Ok((s, false));
        }
        let p = prompt("backup passphrase: ")?;
        if p.is_empty() {
            return Err("empty passphrase".into());
        }
        Ok((Secret::passphrase(p), true))
    }
}

pub fn cmd(which: &str, args: &[String]) -> Result<(), String> {
    let f = flags(args)?;
    let ctx = Ctx::from_env()?;
    match which {
        "login" => {
            if let Some(t) = f.token.clone().or_else(|| f.pos.first().cloned()) {
                let t = t.trim();
                if !t.starts_with("c0k_") {
                    return Err("that is not a c0mpute API key (they start with c0k_): make one at c0mpute.com (chat, keys) or with `c0mpute chat login`".into());
                }
                // Check it before keeping it: a mistyped key should not be stored.
                let checked = Session::with_client(Client::with_token(ctx.clone(), t));
                let identity = match checked {
                    Ok(s) => Some(s.identity),
                    Err(e) if e.contains("no storage identity") => {
                        eprintln!("note: {e}");
                        None
                    }
                    Err(e) => return Err(e),
                };
                let place = c0mpute::save_token(&ctx, t, c0mpute::SCOPE, "key")?;
                println!("signed in to c0mpute with an API key; kept in {place}");
                if let Some(id) = identity {
                    println!("storage identity {id}: `sk33p backup FILE` is ready");
                }
                return Ok(());
            }
            let no_browser = f.has("--no-browser");
            let (scope, place) = c0mpute::login(&ctx, |url| {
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
            println!("signed in to c0mpute (scope: {scope}); token kept in {place}");
            match Session::open(&ctx) {
                Ok(s) => println!("storage identity {}: `sk33p backup FILE` is ready", s.identity),
                Err(e) => eprintln!("note: {e}"),
            }
            Ok(())
        }
        "logout" => {
            let was_oauth = ctx.load()?["kind"] == "oauth";
            match c0mpute::logout(&ctx)? {
                None => println!("not signed in"),
                Some(true) => println!("signed out of c0mpute: the token was revoked there and forgotten here"),
                Some(false) if was_oauth => println!("signed out here, but c0mpute could not be reached to revoke the token: revoke it at c0mpute.com (chat, keys)"),
                Some(false) => println!("signed out: the API key was forgotten here (it is your own key and stays valid at c0mpute.com until you delete it there)"),
            }
            Ok(())
        }
        "backup" => {
            if let Some(name) = &f.rm {
                let s = Session::open(&ctx)?;
                let (secret, _) = f.secret(false)?;
                let e = s.remove(&secret, name)?;
                println!("removed backup {} ({})", e.name, human(e.size));
                return Ok(());
            }
            let [file] = f.pos.as_slice() else {
                return Err("usage: sk33p backup FILE [--name NAME] [--keyfile K | --passphrase-stdin] | sk33p backup --rm NAME".into());
            };
            let bytes = std::fs::read(file).map_err(|e| format!("{file}: {e}"))?;
            let s = Session::open(&ctx)?;
            let name = f.name.clone().unwrap_or_else(|| default_out(file).to_string_lossy().into_owned());
            let (secret, prompted) = f.secret(true)?;
            // The first backup under a typed passphrase: explain, and have it typed again.
            let confirm = || -> Result<(), String> {
                if prompted {
                    eprintln!("No backups yet under this passphrase. It encrypts every backup on this machine;");
                    eprintln!("sk33p and c0mpute never see it and cannot recover it. Lose it and the backups are gone.");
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
            let files = s.list(&f.secret(false)?.0)?;
            if f.has("--json") {
                println!("{}", json!(files.iter().map(Entry::public).collect::<Vec<_>>()));
            } else if files.is_empty() {
                println!("no backups under this passphrase or keyfile (each one has its own set): sk33p backup FILE");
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
            let out = f.out.clone().map(PathBuf::from).unwrap_or_else(|| default_out(name));
            if out.exists() && !f.has("--force") {
                return Err(format!("{} exists: pass -o OUT or --force", out.display()));
            }
            let s = Session::open(&ctx)?;
            let (e, bytes) = s.restore(&f.secret(false)?.0, name)?;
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
        /// Answer upload requests with this storage error (status, code, message).
        refuse_uploads: Option<(u16, &'static str, &'static str)>,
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
                    ("POST", "/api/v1/storage/uploads") if st.refuse_uploads.is_some() => {
                        let (code, name, msg) = st.refuse_uploads.unwrap();
                        let body = json!({"error": {"code": name, "message": msg}}).to_string().into_bytes();
                        (if code == 413 { "413 Payload Too Large" } else { "429 Too Many Requests" }, "application/json", body)
                    }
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
        let ctx = Ctx { base: base.clone(), gateway: base.clone(), config: dir.join("cfg").join("c0mpute.json"), keychain: None };

        // Sign in: the "browser" follows the authorize redirect to our loopback port.
        let (scope, place) = c0mpute::login(&ctx, |url| {
            let url = url.to_string();
            std::thread::spawn(move || {
                let _ = ureq::get(&url).call();
            });
        })
        .unwrap();
        assert_eq!(scope, "storage:write");
        assert!(place.contains("0600"), "{place}");
        {
            // The authorize URL the browser was sent to: a public client, PKCE S256, a loopback redirect.
            let w = world.lock().unwrap();
            let (_, target, _) = w.requests.iter().find(|r| r.1.starts_with("/oauth/authorize")).unwrap();
            for part in ["response_type=code", "code_challenge_method=S256", "scope=storage%3Awrite", "redirect_uri=http%3A%2F%2F127.0.0.1%3A", "state=", "code_challenge="] {
                assert!(target.contains(part), "{part} missing from {target}");
            }
            assert!(!target.contains("client_secret"));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&ctx.config).unwrap().permissions().mode() & 0o777, 0o600);
        }
        assert_eq!(ctx.token().unwrap(), "c0k_test_storage_only");

        let mut s = Session::open(&ctx).unwrap();
        s.stale_wait = std::time::Duration::ZERO;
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

        // Wrong passphrase: a clear refusal everywhere, and it will not start a second set by accident.
        let wrong = Secret::passphrase("orange tractor 43 lantern".into());
        for e in [
            s.list(&wrong).unwrap_err(),
            s.restore(&wrong, name).map(|_| ()).unwrap_err(),
            s.remove(&wrong, name).map(|_| ()).unwrap_err(),
            s.backup(&wrong, "x", b"x", false, &|| Ok(())).map(|_| ()).unwrap_err(),
        ] {
            assert!(e.starts_with("wrong passphrase or keyfile"), "{e}");
        }
        assert!(s.backup(&wrong, "x", b"x", false, &|| Ok(())).unwrap_err().contains("--new-key"));
        assert_eq!(world.lock().unwrap().sites.len(), 3, "a wrong passphrase uploaded nothing");

        // The network hands back an older list than the one this machine last saved
        // (a gateway that has not caught up): no write goes on top of it, reads say so.
        {
            let index_site = index_object(&secret, &identity).unwrap().site_id();
            let fresh = world.lock().unwrap().sites[&index_site].clone();
            let older = sealed::seal(&vault::encrypt(br#"{"v":1,"seq":5,"files":[]}"#, &secret).unwrap(), &index_object(&secret, &identity).unwrap(), &id_pub.to_bytes(), 5).unwrap();
            world.lock().unwrap().sites.insert(index_site.clone(), (5, older.blob));
            let e = s.backup(&secret, "late.csv", b"1", false, &|| Ok(())).unwrap_err();
            assert!(e.contains("older copy") && e.contains("Nothing was changed"), "{e}");
            assert!(s.remove(&secret, name).unwrap_err().contains("older copy"));
            assert!(s.index(&secret).unwrap().stale);
            world.lock().unwrap().sites.insert(index_site, fresh);
            assert!(!s.index(&secret).unwrap().stale);
            assert_eq!(s.list(&secret).unwrap().len(), 2, "nothing was lost");
        }

        // Limits: c0mpute's refusals come out as plain words, and nothing is half-saved.
        for (refusal, want) in [
            ((429, "quota_exceeded", "at most 21474836480 bytes of uploads per 24 hours"), "free c0mpute storage limit is reached"),
            ((429, "rate_limited", "at most 60 uploads per hour"), "too many uploads this hour"),
            ((413, "too_large", "one upload may be at most 4294967296 bytes"), "too large"),
        ] {
            world.lock().unwrap().refuse_uploads = Some(refusal);
            let e = s.backup(&secret, "over.csv", b"1", false, &|| Ok(())).unwrap_err();
            assert!(e.contains(want) && e.contains(refusal.2), "{e}");
        }
        world.lock().unwrap().refuse_uploads = None;
        assert_eq!(s.list(&secret).unwrap().len(), 2);
        let too_big = vec![0u8; MAX_BACKUP_BYTES + 1];
        assert!(s.backup(&secret, "huge.xlsx", &too_big, false, &|| Ok(())).unwrap_err().contains("over the 100 MiB"));

        // A changed byte in what the network returns is caught, not decrypted to garbage.
        {
            let good = world.lock().unwrap().sites[&e.site_id].clone();
            for at in [sealed::HEADER_LEN + 40, good.1.len() - 1, good.1.len() / 2] {
                let mut bad = good.clone();
                bad.1[at] ^= 1;
                world.lock().unwrap().sites.insert(e.site_id.clone(), bad);
                assert!(s.restore(&secret, name).is_err(), "byte {at} changed but restore passed");
            }
            world.lock().unwrap().sites.insert(e.site_id.clone(), good);
            assert_eq!(&s.restore(&secret, name).unwrap().1[..], &newer[..]);
        }

        // What left this machine: no file name, no plaintext, no passphrase, no keys.
        {
            let w = world.lock().unwrap();
            let all: Vec<u8> = w.requests.iter().flat_map(|(m, t, b)| [m.as_bytes(), t.as_bytes(), b.as_slice()].concat()).collect();
            let has = |needle: &[u8]| all.windows(needle.len()).any(|x| x == needle);
            for leak in [&b"SECRETNAME"[..], b"Q3-forecast", b"SECRETCELL", b"notes.csv", b"notes", b"late.csv", b"xlsx", pass.as_bytes(), b"orange tractor"] {
                assert!(!has(leak), "{:?} was sent to c0mpute", String::from_utf8_lossy(leak));
            }
            assert!(!has(&e.dek) && !has(sealed::b64url(&e.dek).as_bytes()) && !has(sealed::hex(&e.seed).as_bytes()), "a key was sent");
            assert!(!has(&e2.dek));
            // Every uploaded object is c0mpute ciphertext.
            for (_, b) in w.sites.values() {
                assert_eq!(&b[..8], &sealed::MAGIC);
            }
            assert_eq!(w.sites.len(), 3, "two backups and one index");
            // Where things are kept says nothing either: every address is 20 hex characters.
            for site in w.sites.keys() {
                assert!(site.len() == 20 && site.bytes().all(|b| b.is_ascii_hexdigit()), "{site}");
            }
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
        assert!(s.remove(&secret, "nope.csv").unwrap_err().contains("no backup named"));
        assert_eq!(s.remove(&secret, "./some/dir/notes.csv").unwrap().name, "notes.csv", "--rm takes the file's path too");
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
        // There a wrong passphrase cannot be told from "no backups": it says so, and nothing is uploaded.
        assert!(s2.list(&wrong).unwrap().is_empty());
        let e = s2.restore(&wrong, name).map(|_| ()).unwrap_err();
        assert!(e.contains("no backups under this passphrase") && e.contains("mistyped"), "{e}");

        // Restore never writes over a file unless told to.
        let out = dir.join("restored.xlsx");
        write_out(&out, b"first", false).unwrap();
        assert!(write_out(&out, b"second", false).unwrap_err().contains("exists"));
        assert_eq!(std::fs::read(&out).unwrap(), b"first");
        write_out(&out, b"second", true).unwrap();
        assert_eq!(std::fs::read(&out).unwrap(), b"second");

        // Keyfile sets are separate from passphrase sets.
        let kf = dir.join("backup.key");
        let k = read_keyfile(&kf, true).unwrap();
        s2.backup(&k, "k.sker", b"keyfile backup", true, &|| Ok(())).unwrap();
        assert_eq!(&s2.restore(&read_keyfile(&kf, false).unwrap(), "k.sker").unwrap().1[..], b"keyfile backup");

        // Logout revokes the OAuth token at c0mpute and forgets it here.
        assert_eq!(c0mpute::logout(&ctx).unwrap(), Some(true));
        assert!(world.lock().unwrap().requests.iter().any(|r| r.1 == "/api/oauth/revoke" && r.2 == b"token=c0k_test_storage_only"));
        assert!(ctx.token().unwrap_err().contains("not signed in"));
        assert!(!std::fs::read_to_string(&ctx.config).unwrap().contains("c0k_"));
        assert_eq!(c0mpute::logout(&ctx).unwrap(), None);
        let e = Session::open(&ctx2).err().unwrap();
        assert!(e.contains("revoked") && e.contains("sk33p login"), "revoked at the server: {e}");
        // A pasted API key is forgotten, not revoked (it is the person's own key).
        assert_eq!(c0mpute::logout(&ctx2).unwrap(), Some(false));

        // No network: said plainly.
        let dead = Ctx { base: "http://127.0.0.1:9".into(), gateway: "http://127.0.0.1:9".into(), config: dir.join("cfg3").join("c0mpute.json"), keychain: None };
        c0mpute::save_token(&dead, "c0k_x", "storage:write", "key").unwrap();
        let e = Session::open(&dead).err().unwrap();
        assert!(e.contains("cannot reach c0mpute") && e.contains("network"), "{e}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn passphrase_from_standard_input() {
        let s = passphrase_from(&b"correct horse\r\nsecond line\n"[..]).unwrap();
        let Secret::Passphrase(p, _) = &s else { panic!() };
        assert_eq!(p.as_str(), "correct horse");
        assert!(matches!(passphrase_from(&b" spaces stay \n"[..]).unwrap(), Secret::Passphrase(p, _) if p.as_str() == " spaces stay "));
        assert!(passphrase_from(&b"\n"[..]).is_err() && passphrase_from(&b""[..]).is_err());
        let f = flags(&["--passphrase-stdin".to_string(), "b.xlsx".to_string(), "--rm".to_string(), "x".to_string()]).unwrap();
        assert!(f.has("--passphrase-stdin") && f.rm.as_deref() == Some("x") && f.pos == ["b.xlsx"]);
    }

    /// With a keychain the token is kept there and never written to the config file.
    #[cfg(unix)]
    #[test]
    fn token_goes_to_the_keychain_when_there_is_one() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("sk33p-tokenstore-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("ring")).unwrap();
        let prog = dir.join("secret-tool");
        std::fs::write(
            &prog,
            format!(
                "#!/bin/sh\nd='{}'\ncase \"$1\" in\n  store) cat > \"$d/$6\";;\n  lookup) [ -f \"$d/$5\" ] || exit 1; cat \"$d/$5\";;\n  clear) rm -f \"$d/$5\";;\nesac\n",
                dir.join("ring").display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&prog, std::fs::Permissions::from_mode(0o755)).unwrap();
        let ring = c0mpute::Keychain::SecretTool(prog.to_string_lossy().into_owned());
        let ctx = Ctx { base: "http://127.0.0.1:9".into(), gateway: "http://127.0.0.1:9".into(), config: dir.join("cfg").join("c0mpute.json"), keychain: Some(ring.clone()) };
        let place = c0mpute::save_token(&ctx, "c0k_in-the-ring", "storage:write", "key").unwrap();
        assert!(place.contains("keyring"), "{place}");
        let file = std::fs::read_to_string(&ctx.config).unwrap();
        assert!(!file.contains("c0k_") && file.contains("\"token_store\": \"keychain\""), "{file}");
        assert_eq!(ctx.token().unwrap(), "c0k_in-the-ring");
        assert_eq!(ring.get(&ctx.keychain_account()).as_deref(), Some("c0k_in-the-ring"));
        // A second config directory has its own entry.
        let other = Ctx { config: dir.join("cfg-b").join("c0mpute.json"), ..ctx.clone() };
        assert_ne!(other.keychain_account(), ctx.keychain_account());
        assert!(other.token().unwrap_err().contains("not signed in"));
        // The keychain stops answering (locked, no session): said plainly, not "not signed in".
        let locked = Ctx { keychain: Some(c0mpute::Keychain::SecretTool("/nonexistent/secret-tool".into())), ..ctx.clone() };
        assert!(locked.token().unwrap_err().contains("keychain"));
        // Logout takes it out of the keychain.
        assert_eq!(c0mpute::logout(&ctx).unwrap(), Some(false));
        assert_eq!(ring.get(&ctx.keychain_account()), None);
        assert!(ctx.token().unwrap_err().contains("not signed in"));
        // A keychain that refuses (headless box): the 0600 file is used instead.
        let place = c0mpute::save_token(&locked, "c0k_in-the-file", "storage:write", "key").unwrap();
        assert!(place.contains("0600"), "{place}");
        assert_eq!(std::fs::metadata(&locked.config).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(locked.token().unwrap(), "c0k_in-the-file");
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
