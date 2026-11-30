//! Sign in with c0mpute and talk to its storage API.
//!
//! * Sign-in is OAuth 2.1 with PKCE (S256) as a public client: c0mpute.com
//!   allows `http://127.0.0.1:<any port>/callback` redirects for desktop and
//!   CLI apps (RFC 8252), so `sk33p login` listens on a loopback port, opens
//!   the browser at `/oauth/authorize?scope=storage:write`, and swaps the code
//!   at `/api/oauth/token` for a `c0k_` key that works only on the storage
//!   upload routes. sk33p's client id was registered once with
//!   `POST https://c0mpute.com/api/oauth/register` (RFC 7591, public client).
//! * `sk33p login --token c0k_...` stores an existing c0mpute API key instead
//!   (headless machines, CI).
//! * The token lives in `~/.config/sk33p/c0mpute.json`, mode 0600.
//! * Storage: `GET /api/v1/storage/identity`, `POST /api/v1/storage/uploads`
//!   (a ticket), then the ingest gateway's `PUT /storage/v1/sealed/<site>`
//!   and `POST .../finish`; reads are open: `GET <gateway>/s/<site>/o`.
use serde_json::{json, Value};
use sha2::Digest;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const DEFAULT_BASE: &str = "https://c0mpute.com";
pub const DEFAULT_GATEWAY: &str = "https://gateway.c0mpute.com";
/// sk33p's public OAuth client on c0mpute.com (no secret exists for it).
pub const CLIENT_ID: &str = "c0c_T6_uQc-rZh8zTgXvzFfHUA";
pub const SCOPE: &str = "storage:write";
const PIECE: usize = 16 * 1024 * 1024;
const LOGIN_WAIT: Duration = Duration::from_secs(300);

/// Where to find c0mpute and where sk33p keeps its sign-in.
#[derive(Clone, Debug)]
pub struct Ctx {
    pub base: String,
    pub gateway: String,
    pub config: PathBuf,
}

impl Ctx {
    /// From the environment: $SK33P_C0MPUTE_URL, $SK33P_C0MPUTE_GATEWAY,
    /// $SK33P_CONFIG_DIR (else $XDG_CONFIG_HOME/sk33p or ~/.config/sk33p).
    pub fn from_env() -> Result<Ctx, String> {
        let env = |k: &str| std::env::var(k).ok().map(|v| v.trim().trim_end_matches('/').to_string()).filter(|v| !v.is_empty());
        let dir = match env("SK33P_CONFIG_DIR") {
            Some(d) => PathBuf::from(d),
            None => std::env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".config")))
                .ok_or("no HOME to keep the c0mpute sign-in in")?
                .join("sk33p"),
        };
        Ok(Ctx {
            base: env("SK33P_C0MPUTE_URL").unwrap_or_else(|| DEFAULT_BASE.into()),
            gateway: env("SK33P_C0MPUTE_GATEWAY").unwrap_or_else(|| DEFAULT_GATEWAY.into()),
            config: dir.join("c0mpute.json"),
        })
    }

    pub fn load(&self) -> Result<Value, String> {
        match std::fs::read_to_string(&self.config) {
            Ok(t) => serde_json::from_str(&t).map_err(|e| format!("{}: {e}", self.config.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(json!({})),
            Err(e) => Err(format!("{}: {e}", self.config.display())),
        }
    }

    /// Write the config with mode 0600 (created that way, never world-readable).
    pub fn save(&self, v: &Value) -> Result<(), String> {
        if let Some(d) = self.config.parent() {
            std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
        }
        let tmp = self.config.with_extension("json.tmp");
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600);
        }
        let mut f = o.open(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
        f.write_all(serde_json::to_string_pretty(v).unwrap().as_bytes()).map_err(|e| e.to_string())?;
        drop(f);
        std::fs::rename(&tmp, &self.config).map_err(|e| format!("{}: {e}", self.config.display()))
    }

    pub fn token(&self) -> Result<String, String> {
        if let Ok(t) = std::env::var("SK33P_C0MPUTE_TOKEN") {
            if !t.trim().is_empty() {
                return Ok(t.trim().to_string());
            }
        }
        self.load()?["access_token"].as_str().map(String::from).ok_or_else(|| "not signed in to c0mpute: run `sk33p login`".to_string())
    }
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout(Duration::from_secs(300))
        .user_agent(concat!("sk33p/", env!("CARGO_PKG_VERSION")))
        .build()
}

/// The body of an HTTP answer as JSON, or a readable error.
fn answer(r: Result<ureq::Response, ureq::Error>, what: &str) -> Result<Value, String> {
    match r {
        Ok(r) => {
            let t = r.into_string().map_err(|e| format!("{what}: {e}"))?;
            Ok(if t.trim().is_empty() { json!({}) } else { serde_json::from_str(&t).map_err(|e| format!("{what}: {e}"))? })
        }
        Err(ureq::Error::Status(code, r)) => {
            let t = r.into_string().unwrap_or_default();
            let v: Value = serde_json::from_str(&t).unwrap_or(json!({}));
            let msg = v["error"]["message"]
                .as_str()
                .or(v["error_description"].as_str())
                .or(v["error"].as_str())
                .map(String::from)
                .unwrap_or_else(|| t.chars().take(200).collect());
            let code_name = v["error"]["code"].as_str().unwrap_or("");
            if code == 401 {
                return Err(format!("{what}: c0mpute refused the sign-in ({msg}); run `sk33p login` again"));
            }
            if code_name == "not_linked" {
                return Err(format!(
                    "{what}: this c0mpute account has no storage identity yet. Once, on a computer with the c0mpute CLI: \
                     `c0mpute storage key init` then `c0mpute storage key link` (see c0mpute.com docs: private storage)"
                ));
            }
            Err(format!("{what}: HTTP {code}: {msg}"))
        }
        Err(ureq::Error::Transport(t)) => Err(format!("{what}: {t}")),
    }
}

pub struct Client {
    pub ctx: Ctx,
    token: String,
    http: ureq::Agent,
}

/// An open upload session: a ticket for the ingest gateway.
pub struct Upload {
    pub id: String,
    pub ticket: String,
    pub ingest: String,
}

impl Client {
    pub fn new(ctx: Ctx) -> Result<Client, String> {
        let token = ctx.token()?;
        Ok(Client { ctx, token, http: agent() })
    }

    fn auth(&self) -> String {
        format!("Bearer {}", self.token)
    }

    /// The account's linked storage identity (`c0ps1...`).
    pub fn identity(&self) -> Result<String, String> {
        let v = answer(self.http.get(&format!("{}/api/v1/storage/identity", self.ctx.base)).set("authorization", &self.auth()).call(), "c0mpute storage identity")?;
        v["identity"].as_str().map(String::from).ok_or_else(|| "c0mpute did not return a storage identity".into())
    }

    pub fn start_upload(&self, bytes: usize, objects: usize) -> Result<Upload, String> {
        let v = answer(
            self.http
                .post(&format!("{}/api/v1/storage/uploads", self.ctx.base))
                .set("authorization", &self.auth())
                .send_json(json!({"bytes": bytes, "objects": objects})),
            "c0mpute upload",
        )?;
        Ok(Upload {
            id: v["upload_id"].as_str().ok_or("c0mpute upload: no upload_id")?.into(),
            ticket: v["ticket"].as_str().ok_or("c0mpute upload: no ticket")?.into(),
            ingest: v["ingest_url"].as_str().map(|s| s.trim_end_matches('/').to_string()).unwrap_or_else(|| self.ctx.gateway.clone()),
        })
    }

    /// Send one sealed object to the ingest gateway and publish it.
    pub fn put_object(&self, up: &Upload, site_id: &str, blob: &[u8], record: &Value) -> Result<(), String> {
        let url = format!("{}/storage/v1/sealed/{site_id}", up.ingest);
        let ticket = format!("Bearer {}", up.ticket);
        let mut offset = 0;
        let mut tries = 0;
        while offset < blob.len() {
            let end = (offset + PIECE).min(blob.len());
            let r = self
                .http
                .put(&format!("{url}?offset={offset}"))
                .set("authorization", &ticket)
                .set("content-type", "application/octet-stream")
                .send_bytes(&blob[offset..end]);
            match r {
                Ok(_) => {
                    offset = end;
                    tries = 0;
                }
                Err(ureq::Error::Status(409, resp)) => {
                    // The gateway says how much it has: resume from there.
                    let v: Value = serde_json::from_str(&resp.into_string().unwrap_or_default()).unwrap_or(json!({}));
                    match v["received"].as_u64() {
                        Some(n) if n as usize <= blob.len() && tries < 5 => {
                            offset = n as usize;
                            tries += 1;
                        }
                        _ => return Err(format!("c0mpute gateway refused the upload: {}", v["error"].as_str().unwrap_or("conflict"))),
                    }
                }
                Err(e) => {
                    tries += 1;
                    if tries > 4 {
                        return answer(Err(e), "c0mpute gateway upload").map(|_| ());
                    }
                    std::thread::sleep(Duration::from_millis(500 << tries));
                }
            }
        }
        answer(
            self.http.post(&format!("{url}/finish")).set("authorization", &ticket).send_json(json!({"record": record})),
            "c0mpute gateway publish",
        )
        .map(|_| ())
    }

    /// Tell c0mpute.com what the upload published (its quota and status pages).
    pub fn complete(&self, up: &Upload, root: &str, site_ids: &[String]) -> Result<Value, String> {
        answer(
            self.http
                .post(&format!("{}/api/v1/storage/uploads/{}", self.ctx.base, up.id))
                .set("authorization", &self.auth())
                .send_json(json!({"ref": format!("c0p1:{root}"), "site_ids": site_ids})),
            "c0mpute upload",
        )
    }
}

/// The newest published ciphertext of a site, or None when there is none.
/// Reads are open on any gateway (the hash/site id is the capability).
pub fn fetch(gateway: &str, site_id: &str) -> Result<Option<Vec<u8>>, String> {
    let url = format!("{gateway}/s/{site_id}/o");
    match agent().get(&url).call() {
        Ok(r) => {
            let mut b = vec![];
            r.into_reader().take(256 * 1024 * 1024).read_to_end(&mut b).map_err(|e| format!("GET {url}: {e}"))?;
            Ok(Some(b))
        }
        Err(ureq::Error::Status(404, _)) => Ok(None),
        Err(e) => answer(Err(e), &format!("GET {url}")).map(|_| None),
    }
}

fn pkce() -> (String, String) {
    use rand::RngCore;
    let mut v = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut v);
    let verifier = crate::sealed::b64url(&v);
    let challenge = crate::sealed::b64url(&sha2::Sha256::digest(verifier.as_bytes()));
    (verifier, challenge)
}

fn query_param(target: &str, key: &str) -> Option<String> {
    let q = target.split_once('?')?.1;
    q.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=')?;
        (k == key).then(|| percent_decode(v))
    })
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = vec![];
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() => {
                if let Some(x) = std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()) {
                    out.push(x);
                    i += 2;
                } else {
                    out.push(b'%');
                }
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Browser sign-in: listen on 127.0.0.1, hand `open` the authorize URL (it
/// opens a browser or prints it), wait for the redirect, swap the code for a
/// token and save it. Returns the scope c0mpute granted.
pub fn login(ctx: &Ctx, open: impl FnOnce(&str)) -> Result<String, String> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").map_err(|e| format!("loopback listener: {e}"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let redirect = format!("http://127.0.0.1:{port}/callback");
    let (verifier, challenge) = pkce();
    let state = crate::sealed::b64url(&{
        use rand::RngCore;
        let mut s = [0u8; 16];
        rand::rngs::OsRng.fill_bytes(&mut s);
        s
    });
    let client_id = std::env::var("SK33P_C0MPUTE_CLIENT_ID").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| CLIENT_ID.into());
    let url = format!(
        "{}/oauth/authorize?response_type=code&client_id={}&redirect_uri={}&scope={}&state={}&code_challenge={}&code_challenge_method=S256",
        ctx.base,
        enc(&client_id),
        enc(&redirect),
        enc(SCOPE),
        enc(&state),
        enc(&challenge)
    );
    open(&url);
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let started = std::time::Instant::now();
    let code = loop {
        if started.elapsed() > LOGIN_WAIT {
            return Err("timed out waiting for the c0mpute sign-in (5 minutes)".into());
        }
        let (stream, _) = match listener.accept() {
            Ok(x) => x,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
            Err(e) => return Err(e.to_string()),
        };
        stream.set_nonblocking(false).map_err(|e| e.to_string())?;
        stream.set_read_timeout(Some(Duration::from_secs(10))).ok();
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).ok();
        let target = line.split_whitespace().nth(1).unwrap_or("").to_string();
        let mut stream = reader.into_inner();
        if !target.starts_with("/callback") {
            let _ = write!(stream, "HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
            continue;
        }
        let page = |msg: &str| format!("<!doctype html><meta charset=utf-8><title>sk33p</title><body style=\"font:16px system-ui;margin:3em\"><h1>sk33p</h1><p>{msg}</p>");
        if query_param(&target, "state").as_deref() != Some(state.as_str()) {
            let body = page("This sign-in did not come from this sk33p (state mismatch). Run <code>sk33p login</code> again.");
            let _ = write!(stream, "HTTP/1.1 400 Bad Request\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
            return Err("sign-in state mismatch; run `sk33p login` again".into());
        }
        if let Some(err) = query_param(&target, "error") {
            let body = page("Sign-in was not completed. You can close this tab.");
            let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
            return Err(format!("c0mpute sign-in failed: {err}"));
        }
        let Some(code) = query_param(&target, "code") else { continue };
        let body = page("Signed in to c0mpute. You can close this tab and go back to the terminal.");
        let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
        break code;
    };
    let v = answer(
        agent().post(&format!("{}/api/oauth/token", ctx.base)).send_form(&[
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("client_id", &client_id),
            ("redirect_uri", &redirect),
            ("code_verifier", &verifier),
        ]),
        "c0mpute token",
    )?;
    let token = v["access_token"].as_str().ok_or("c0mpute token: no access_token")?;
    let scope = v["scope"].as_str().unwrap_or(SCOPE).to_string();
    save_token(ctx, token, &scope, "oauth")?;
    Ok(scope)
}

pub fn save_token(ctx: &Ctx, token: &str, scope: &str, kind: &str) -> Result<(), String> {
    let mut cfg = ctx.load()?;
    cfg["base"] = json!(ctx.base);
    cfg["access_token"] = json!(token);
    cfg["scope"] = json!(scope);
    cfg["kind"] = json!(kind);
    ctx.save(&cfg)
}

/// Forget the sign-in; an OAuth token is also revoked at c0mpute.com.
pub fn logout(ctx: &Ctx) -> Result<bool, String> {
    let mut cfg = ctx.load()?;
    let Some(token) = cfg["access_token"].as_str().map(String::from) else {
        return Ok(false);
    };
    if cfg["kind"] == "oauth" {
        // RFC 7009: 200 whether or not it existed. Offline is fine: forget it anyway.
        let _ = agent().post(&format!("{}/api/oauth/revoke", ctx.base)).send_form(&[("token", &token)]);
    }
    if let Some(o) = cfg.as_object_mut() {
        o.remove("access_token");
        o.remove("scope");
        o.remove("kind");
    }
    ctx.save(&cfg)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_and_encoding() {
        assert_eq!(query_param("/callback?code=c0a_x%2By&state=s+1", "code").as_deref(), Some("c0a_x+y"));
        assert_eq!(query_param("/callback?code=a&state=s+1", "state").as_deref(), Some("s 1"));
        assert_eq!(query_param("/callback", "code"), None);
        assert_eq!(enc("http://127.0.0.1:5/callback"), "http%3A%2F%2F127.0.0.1%3A5%2Fcallback");
        assert_eq!(enc("storage:write"), "storage%3Awrite");
    }

    #[test]
    fn pkce_is_s256_of_the_verifier() {
        let (v, c) = pkce();
        assert!(v.len() >= 43);
        assert_eq!(c, crate::sealed::b64url(&sha2::Sha256::digest(v.as_bytes())));
    }
}
