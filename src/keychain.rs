//! The OS keychain, for the c0mpute sign-in token.
//!
//! sk33p asks the system's own tools, so it links no keychain library:
//!
//! * macOS: `security` (the login Keychain, generic password, service `sk33p`).
//!   The token is handed over on stdin (`security -i`), not in the arguments.
//! * Linux and the BSDs: `secret-tool` from libsecret (GNOME Keyring, KWallet
//!   and anything else speaking the Secret Service). The token goes in on stdin.
//!
//! Neither there, or the call fails (no desktop session, a headless server):
//! the caller keeps the token in its 0600 config file instead. Every call has
//! a time limit so a missing D-Bus session cannot hang a command.
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub const SERVICE: &str = "sk33p";

/// Which tool to talk to. `SecretTool` carries the program so tests can point
/// it at a stand-in.
#[derive(Clone, Debug, PartialEq)]
pub enum Keychain {
    MacSecurity,
    SecretTool(String),
}

impl Keychain {
    /// The keychain of this OS, or None when there is none to try
    /// (or `$SK33P_NO_KEYCHAIN` is set).
    pub fn system() -> Option<Keychain> {
        if std::env::var("SK33P_NO_KEYCHAIN").map(|v| !v.is_empty() && v != "0").unwrap_or(false) {
            return None;
        }
        if cfg!(target_os = "macos") {
            Some(Keychain::MacSecurity)
        } else if cfg!(unix) {
            Some(Keychain::SecretTool("secret-tool".into()))
        } else {
            None
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Keychain::MacSecurity => "the macOS Keychain",
            Keychain::SecretTool(_) => "the system keyring (Secret Service)",
        }
    }

    /// Store `secret` under `account`, then read it back: true only when the
    /// keychain really holds it.
    pub fn set(&self, account: &str, secret: &str) -> bool {
        if !plain(account) || !plain(secret) {
            return false;
        }
        let stored = match self {
            Keychain::MacSecurity => run(
                Command::new("security").arg("-i"),
                Some(format!("add-generic-password -U -s {SERVICE} -a {account} -l sk33p-c0mpute-sign-in -w {secret}\n")),
                Duration::from_secs(20),
            ),
            Keychain::SecretTool(prog) => run(
                Command::new(prog).args(["store", "--label=sk33p c0mpute sign-in", "service", SERVICE, "account", account]),
                Some(secret.to_string()),
                Duration::from_secs(20),
            ),
        };
        stored.is_some() && self.get(account).as_deref() == Some(secret)
    }

    pub fn get(&self, account: &str) -> Option<String> {
        if !plain(account) {
            return None;
        }
        let out = match self {
            Keychain::MacSecurity => run(Command::new("security").args(["find-generic-password", "-s", SERVICE, "-a", account, "-w"]), None, Duration::from_secs(60)),
            Keychain::SecretTool(prog) => run(Command::new(prog).args(["lookup", "service", SERVICE, "account", account]), None, Duration::from_secs(60)),
        }?;
        let t = out.trim().to_string();
        (!t.is_empty()).then_some(t)
    }

    pub fn delete(&self, account: &str) -> bool {
        if !plain(account) {
            return false;
        }
        match self {
            Keychain::MacSecurity => run(Command::new("security").args(["delete-generic-password", "-s", SERVICE, "-a", account]), None, Duration::from_secs(20)),
            Keychain::SecretTool(prog) => run(Command::new(prog).args(["clear", "service", SERVICE, "account", account]), None, Duration::from_secs(20)),
        }
        .is_some()
    }
}

/// Only characters that need no quoting anywhere (tokens are `c0k_` + base64url,
/// accounts are hex): anything else is refused instead of escaped.
fn plain(s: &str) -> bool {
    !s.is_empty() && s.len() <= 512 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.')
}

/// Run a tool with optional stdin; its stdout when it exits 0 in time.
fn run(cmd: &mut Command, stdin: Option<String>, limit: Duration) -> Option<String> {
    let mut child = cmd
        .stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    if let Some(text) = stdin {
        // Dropping the handle closes the pipe, which ends the tool's read.
        let mut pipe = child.stdin.take()?;
        let _ = pipe.write_all(text.as_bytes());
    }
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let mut out = String::new();
                if let Some(mut o) = child.stdout.take() {
                    let _ = o.read_to_string(&mut out);
                }
                return status.success().then_some(out);
            }
            Ok(None) if started.elapsed() < limit => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_values_reach_a_tool() {
        assert!(plain("c0k_zW-9.a") && plain("0123abcdef"));
        for bad in ["", "a b", "a\"b", "a\nb", "a;b", "$(x)"] {
            assert!(!plain(bad), "{bad:?}");
        }
        let k = Keychain::SecretTool("/nonexistent/secret-tool".into());
        assert!(!k.set("acct", "has space") && !k.set("acct", "tok"), "a missing tool is not a keychain");
        assert_eq!(k.get("acct"), None);
    }

    /// A stand-in `secret-tool` that keeps secrets in a directory: the calls
    /// sk33p makes (store on stdin, lookup, clear) round-trip through it.
    #[cfg(unix)]
    #[test]
    fn secret_tool_round_trip() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("sk33p-keychain-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("store")).unwrap();
        let prog = dir.join("secret-tool");
        std::fs::write(
            &prog,
            format!(
                "#!/bin/sh\nd='{}'\ncase \"$1\" in\n  store) shift; shift; [ \"$1 $2 $3\" = \"service sk33p account\" ] || exit 2; cat > \"$d/$4\";;\n  lookup) [ -f \"$d/$5\" ] || exit 1; cat \"$d/$5\";;\n  clear) rm -f \"$d/$5\";;\n  *) exit 2;;\nesac\n",
                dir.join("store").display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&prog, std::fs::Permissions::from_mode(0o755)).unwrap();
        let k = Keychain::SecretTool(prog.to_string_lossy().into_owned());
        assert_eq!(k.get("abc123"), None);
        assert!(k.set("abc123", "c0k_test-token_1"));
        assert_eq!(k.get("abc123").as_deref(), Some("c0k_test-token_1"));
        assert!(k.set("abc123", "c0k_second"), "storing again replaces");
        assert_eq!(k.get("abc123").as_deref(), Some("c0k_second"));
        assert!(k.delete("abc123"));
        assert_eq!(k.get("abc123"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The real login Keychain on macOS (CI runs this on a macOS runner).
    #[cfg(target_os = "macos")]
    #[test]
    fn macos_keychain_round_trip() {
        let k = Keychain::MacSecurity;
        let acct = format!("sk33p-test-{}", std::process::id());
        assert!(k.set(&acct, "c0k_keychain-test_1"), "security add-generic-password");
        assert_eq!(k.get(&acct).as_deref(), Some("c0k_keychain-test_1"));
        assert!(k.set(&acct, "c0k_keychain-test_2"), "-U updates in place");
        assert_eq!(k.get(&acct).as_deref(), Some("c0k_keychain-test_2"));
        assert!(k.delete(&acct));
        assert_eq!(k.get(&acct), None);
    }
}
