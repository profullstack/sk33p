//! Ask: turn a plain-language question into one formula, on the c0mpute network.
//!
//! The sk33p cloud (`POST {SK33P_API}/api/v1/ask`) runs the model on c0mpute,
//! checks the formula against the engine and answers
//! `{formula, explanation, preview, model, provider}`. This module builds the
//! small sheet context sent with a question, makes the HTTP call and parses the
//! answer. Nothing here writes a cell: the TUI puts the formula in the edit
//! line and the user presses Enter.
use crate::engine::{cell_name, col_name, parse_ref, Engine};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::time::Duration;

pub const DEFAULT_API: &str = "https://sk33p.pwa.pit.world";
/// c0mpute's small models take 20-100 s.
const TIMEOUT: Duration = Duration::from_secs(120);
/// The context stays under this many bytes.
pub const MAX_CONTEXT: usize = 8000;
const WINDOW_ROWS: usize = 30;
const WINDOW_COLS: usize = 12;
const MAX_VALUE: usize = 60;

#[derive(Debug, Clone, PartialEq)]
pub struct Reply {
    pub formula: String,
    pub explanation: String,
    pub preview: String,
    pub model: String,
    pub provider: String,
}

/// `?sum of B2:B9 plus 8% tax` typed into a cell is a question, not a value.
/// Returns the question, or None for anything else (including a bare `?`).
pub fn question(input: &str) -> Option<&str> {
    let q = input.trim_start().strip_prefix('?')?.trim();
    if q.is_empty() {
        None
    } else {
        Some(q)
    }
}

/// What the sheet looks like near the active cell, for the model:
/// sheet name, active cell, used range, the edit buffer, then up to
/// 30 rows x 12 columns of display values as TSV with A1 column letters and
/// row numbers (plus the header row when the window starts below it).
pub fn context(
    sheet: &str,
    active: Option<(usize, usize)>,
    used: (usize, usize),
    buffer: &str,
    display: impl Fn(usize, usize) -> String,
) -> String {
    let (last_row, last_col) = used;
    let (row, col) = active.unwrap_or((1, 1));
    let mut out = format!("sheet: {sheet}\n");
    out.push_str(&format!("active cell: {}\n", active.map(|(r, c)| cell_name(r, c)).unwrap_or_else(|| "none".into())));
    if last_row == 0 || last_col == 0 {
        out.push_str("used range: empty\n");
    } else {
        out.push_str(&format!("used range: A1:{}\n", cell_name(last_row, last_col)));
    }
    if !buffer.trim().is_empty() {
        out.push_str(&format!("editing: {}\n", clip(buffer, 400)));
    }
    if last_row == 0 || last_col == 0 {
        return out;
    }
    // A window around the active cell, inside the used range (plus the active cell).
    let max_row = last_row.max(row);
    let max_col = last_col.max(col);
    let r0 = row.saturating_sub(WINDOW_ROWS / 2).max(1).min(max_row.saturating_sub(WINDOW_ROWS - 1).max(1));
    let r1 = (r0 + WINDOW_ROWS - 1).min(max_row);
    let c0 = col.saturating_sub(WINDOW_COLS / 2).max(1).min(max_col.saturating_sub(WINDOW_COLS - 1).max(1));
    let c1 = (c0 + WINDOW_COLS - 1).min(max_col);

    out.push_str("cells (tab separated; first field is the row number):\n");
    let mut grid = String::from("");
    for c in c0..=c1 {
        grid.push('\t');
        grid.push_str(&col_name(c));
    }
    grid.push('\n');
    let line = |r: usize| -> Option<String> {
        let vals: Vec<String> = (c0..=c1).map(|c| clip(&display(r, c), MAX_VALUE).replace(['\t', '\n', '\r'], " ")).collect();
        if vals.iter().all(|v| v.is_empty()) {
            return None;
        }
        Some(format!("{r}\t{}\n", vals.join("\t")))
    };
    let mut rows: Vec<usize> = vec![];
    if r0 > 1 {
        rows.push(1); // header
    }
    rows.extend(r0..=r1);
    for r in rows {
        if let Some(l) = line(r) {
            if out.len() + grid.len() + l.len() > MAX_CONTEXT {
                break;
            }
            grid.push_str(&l);
        }
    }
    out.push_str(&grid);
    out
}

/// The context for the active sheet of an engine.
pub fn engine_context(e: &Engine, active: Option<(usize, usize)>, buffer: &str) -> String {
    context(&e.active_sheet(), active, (e.last_row(), e.last_col()), buffer, |r, c| e.display(r, c))
}

fn clip(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        s.chars().take(n.saturating_sub(1)).collect::<String>() + "…"
    }
}

/// Read the server's answer: a Reply on 200, otherwise the server's message
/// (and, for a 402 daily limit, where to go next).
pub fn parse_reply(status: u16, body: &str) -> Result<Reply, String> {
    let v: Value = serde_json::from_str(body).map_err(|_| {
        let snippet = clip(body.trim(), 160);
        if snippet.is_empty() {
            format!("the server answered {status} with no body")
        } else {
            format!("the server answered {status}: {snippet}")
        }
    })?;
    let s = |k: &str| v.get(k).map(|x| x.as_str().map(String::from).unwrap_or_else(|| x.to_string())).unwrap_or_default();
    if status == 200 {
        let formula = s("formula");
        if formula.is_empty() {
            return Err("the server answered without a formula".into());
        }
        return Ok(Reply { formula, explanation: s("explanation"), preview: s("preview"), model: s("model"), provider: s("provider") });
    }
    let mut msg = v.get("error").and_then(Value::as_str).map(String::from).unwrap_or_else(|| format!("the server answered {status}"));
    if status == 402 {
        if let Some(web) = v.pointer("/next/web").and_then(Value::as_str) {
            msg.push_str(&format!(": {web}"));
        }
    } else if status == 401 {
        msg.push_str(" (check SK33P_KEY or ~/.config/sk33p/key)");
    }
    Err(msg)
}

/// The API base: $SK33P_API or the hosted server.
pub fn api_base() -> String {
    std::env::var("SK33P_API").ok().filter(|s| !s.trim().is_empty()).unwrap_or_else(|| DEFAULT_API.into()).trim_end_matches('/').to_string()
}

fn key_file() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".config")))?;
    Some(base.join("sk33p").join("key"))
}

/// $SK33P_KEY, else ~/.config/sk33p/key. None means the anonymous quota.
pub fn api_key() -> Option<String> {
    if let Some(k) = std::env::var("SK33P_KEY").ok().map(|k| k.trim().to_string()).filter(|k| !k.is_empty()) {
        return Some(k);
    }
    let k = std::fs::read_to_string(key_file()?).ok()?.trim().to_string();
    (!k.is_empty()).then_some(k)
}

/// One blocking call to the ask endpoint.
pub fn ask(question: &str, context: &str, sheet: Option<&str>, cell: Option<&str>) -> Result<Reply, String> {
    let url = format!("{}/api/v1/ask", api_base());
    let mut body = json!({"question": question, "context": context});
    if let Some(s) = sheet {
        body["sheet"] = json!(s);
    }
    if let Some(c) = cell {
        body["cell"] = json!(c);
    }
    let agent = ureq::AgentBuilder::new().timeout(TIMEOUT).user_agent(concat!("sk33p/", env!("CARGO_PKG_VERSION"))).build();
    let mut req = agent.post(&url).set("content-type", "application/json");
    if let Some(k) = api_key() {
        req = req.set("authorization", &format!("Bearer {k}"));
    }
    match req.send_string(&body.to_string()) {
        Ok(r) => {
            let status = r.status();
            let text = r.into_string().map_err(|e| format!("reading the answer: {e}"))?;
            parse_reply(status, &text)
        }
        Err(ureq::Error::Status(status, r)) => parse_reply(status, &r.into_string().unwrap_or_default()),
        Err(ureq::Error::Transport(t)) => Err(format!("could not reach {}: {t}", api_base())),
    }
}

/// Ask on a background thread; the answer arrives on the channel. Dropping the
/// receiver cancels as far as the caller is concerned.
pub fn spawn(question: String, context: String, sheet: String, cell: String) -> Receiver<Result<Reply, String>> {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let _ = tx.send(ask(&question, &context, Some(&sheet), Some(&cell)));
    });
    rx
}

/// `sk33p ask "question" [FILE] [--cell C4] [--sheet S]`
pub fn cmd(args: &[String]) -> Result<(), String> {
    const USAGE: &str = "usage: sk33p ask \"QUESTION\" [FILE] [--cell C4] [--sheet S]";
    let (mut pos, mut cell, mut sheet) = (vec![], None, None);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--cell" | "-c" => cell = Some(it.next().ok_or("--cell needs a reference like C4")?.clone()),
            "--sheet" | "-s" => sheet = Some(it.next().ok_or("--sheet needs a name")?.clone()),
            _ => pos.push(a.clone()),
        }
    }
    let q = pos.first().ok_or(USAGE)?;
    let q = question(q).unwrap_or(q.trim());
    if q.is_empty() || pos.len() > 2 {
        return Err(USAGE.into());
    }
    let active = match &cell {
        Some(c) => Some(parse_ref(c).ok_or(format!("bad cell reference {c:?}"))?),
        None => None,
    };
    let (ctx, sheet_name) = match pos.get(1) {
        Some(file) => {
            let mut e = Engine::new()?;
            e.load(Path::new(file))?;
            if let Some(s) = &sheet {
                e.set_active_sheet(s)?;
            }
            (engine_context(&e, active, ""), Some(e.active_sheet()))
        }
        None => (String::new(), sheet.clone()),
    };
    let cell_ref = active.map(|(r, c)| cell_name(r, c));
    let r = ask(q, &ctx, sheet_name.as_deref(), cell_ref.as_deref())?;
    println!("formula:     {}", r.formula);
    println!("explanation: {}", r.explanation);
    println!("preview:     {}", r.preview);
    if !r.model.is_empty() {
        println!("model:       {} on {}", r.model, if r.provider.is_empty() { "c0mpute" } else { &r.provider });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn question_prefix() {
        assert_eq!(question("?sum of B2:B9 plus 8% tax"), Some("sum of B2:B9 plus 8% tax"));
        assert_eq!(question("  ? total  "), Some("total"));
        assert_eq!(question("?"), None);
        assert_eq!(question("? "), None);
        assert_eq!(question("=SUM(A1:A3)"), None);
        assert_eq!(question("why?"), None);
        assert_eq!(question(""), None);
    }

    fn sheet(r: usize, c: usize) -> String {
        match (r, c) {
            (1, 1) => "Item".into(),
            (1, 2) => "Qty".into(),
            (1, 3) => "Price".into(),
            (r, 1) if r <= 60 => format!("thing {r}"),
            (r, 2) if r <= 60 => (r * 2).to_string(),
            (r, 3) if r <= 60 => "1.5".into(),
            _ => String::new(),
        }
    }

    #[test]
    fn context_small_sheet() {
        let ctx = context("Budget", Some((4, 4)), (3, 3), "?total", |r, c| if r <= 3 { sheet(r, c) } else { String::new() });
        assert!(ctx.starts_with("sheet: Budget\nactive cell: D4\nused range: A1:C3\nediting: ?total\n"), "{ctx}");
        assert!(ctx.contains("\tA\tB\tC\tD\n1\tItem\tQty\tPrice\t\n2\tthing 2\t4\t1.5\t\n"), "{ctx}");
        // the empty active row is left out
        assert!(!ctx.contains("\n4\t"), "{ctx}");
    }

    #[test]
    fn context_window_keeps_header_and_stays_small() {
        let ctx = context("S", Some((50, 2)), (60, 3), "", sheet);
        assert!(ctx.contains("\n1\tItem\tQty\tPrice\n"), "header row kept: {ctx}");
        assert!(ctx.contains("\n50\tthing 50\t100\t1.5\n"), "{ctx}");
        assert!(!ctx.contains("\n20\t"), "rows far above are left out: {ctx}");
        let data_rows = ctx.lines().filter(|l| l.split('\t').next().is_some_and(|f| f.parse::<usize>().is_ok())).count();
        assert_eq!(data_rows, 31, "30-row window plus the header: {ctx}");
        assert!(!ctx.contains("editing:"));

        let wide = |_r: usize, _c: usize| "x".repeat(500);
        let big = context("S", Some((100, 100)), (400, 400), "", wide);
        assert!(big.len() <= MAX_CONTEXT, "{}", big.len());
        let first = big.lines().find(|l| l.starts_with('\t')).unwrap();
        assert_eq!(first.split('\t').count(), 13, "12 columns: {first}");
        assert!(big.contains("…"));

        let empty = context("S", None, (0, 0), "", |_, _| String::new());
        assert_eq!(empty, "sheet: S\nactive cell: none\nused range: empty\n");
    }

    #[test]
    fn reply_parsing() {
        let ok = parse_reply(200, r#"{"formula":"=SUM(B2:B9)*1.08","explanation":"Sum plus 8% tax","preview":"108","model":"qwen3:4b","provider":"c0mpute"}"#).unwrap();
        assert_eq!(ok.formula, "=SUM(B2:B9)*1.08");
        assert_eq!(ok.preview, "108");
        assert_eq!(ok.provider, "c0mpute");
        let num = parse_reply(200, r#"{"formula":"=1+1","explanation":"","preview":2}"#).unwrap();
        assert_eq!(num.preview, "2");
        let e = parse_reply(402, r#"{"error":"daily limit reached (10 calls on anon)","next":{"web":"https://sk33p.pwa.pit.world/key"}}"#).unwrap_err();
        assert_eq!(e, "daily limit reached (10 calls on anon): https://sk33p.pwa.pit.world/key");
        let e = parse_reply(422, r#"{"error":"no working formula: #NAME?"}"#).unwrap_err();
        assert_eq!(e, "no working formula: #NAME?");
        assert!(parse_reply(401, r#"{"error":"unknown API key"}"#).unwrap_err().contains("SK33P_KEY"));
        assert!(parse_reply(502, "<html>Bad Gateway</html>").unwrap_err().contains("502"));
        assert!(parse_reply(200, r#"{"formula":""}"#).is_err());
    }
}
