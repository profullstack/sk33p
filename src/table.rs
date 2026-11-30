//! Sort, filter, copy/paste helpers shared by the TUI, the CLI and MCP.
//!
//! Sort decision (formulas): rows are sorted by moving each cell's *input*, so the
//! engine recomputes everything afterwards. A moved formula is re-anchored the way
//! Excel copies it (relative row references shift with the row). That is exact for
//! formulas that only refer to their own row (`=B2*C2`) or to absolute rows
//! (`=B2/$B$1`). A formula with a relative reference to *another* row (a running
//! total `=D1+C2`, `=B2/B1`) would silently change meaning, so such a sort is
//! refused with a message naming the cell; anchor the reference with `$` or copy
//! the column as values first.
use crate::engine::{cell_name, col_name, Engine, Kind};
use std::cmp::Ordering;

pub type Rect = crate::select::Rect;

// ---------------------------------------------------------------- values

/// A cell's shown value read as a number: `1,200.50`, `$12`, `12%`, `(4)`.
pub fn num(display: &str) -> Option<f64> {
    let t = display.trim();
    if t.is_empty() {
        return None;
    }
    let (neg, t) = match t.strip_prefix('(').and_then(|x| x.strip_suffix(')')) {
        Some(inner) => (true, inner),
        None => (false, t),
    };
    let (pct, t) = match t.strip_suffix('%') {
        Some(x) => (true, x),
        None => (false, t),
    };
    let cleaned: String = t.chars().filter(|c| !matches!(c, ',' | '$' | '€' | '£' | '¥' | ' ' | '\u{a0}')).collect();
    let mut v: f64 = cleaned.parse().ok()?;
    if !v.is_finite() {
        return None;
    }
    if pct {
        v /= 100.0;
    }
    Some(if neg { -v } else { v })
}

/// What a sort compares: numbers numerically, text case-insensitively, blanks last.
#[derive(Clone, Debug, PartialEq)]
pub enum Val {
    Num(f64),
    Text(String),
    /// TRUE/FALSE and errors sort after text, as in Excel.
    Other(String),
    Blank,
}

pub fn val(display: &str, kind: Kind) -> Val {
    match kind {
        Kind::Empty => Val::Blank,
        _ if display.trim().is_empty() => Val::Blank,
        Kind::Number => num(display).map(Val::Num).unwrap_or_else(|| Val::Text(display.to_lowercase())),
        Kind::Text => Val::Text(display.to_lowercase()),
        Kind::Bool | Kind::Error => Val::Other(display.to_lowercase()),
    }
}

fn rank(v: &Val) -> u8 {
    match v {
        Val::Num(_) => 0,
        Val::Text(_) => 1,
        Val::Other(_) => 2,
        Val::Blank => 3,
    }
}

/// Ascending or descending, with blanks last either way.
pub fn cmp_val(a: &Val, b: &Val, desc: bool) -> Ordering {
    match (a, b) {
        (Val::Blank, Val::Blank) => return Ordering::Equal,
        (Val::Blank, _) => return Ordering::Greater,
        (_, Val::Blank) => return Ordering::Less,
        _ => {}
    }
    let o = match (a, b) {
        (Val::Num(x), Val::Num(y)) => x.partial_cmp(y).unwrap_or(Ordering::Equal),
        (Val::Text(x), Val::Text(y)) | (Val::Other(x), Val::Other(y)) => x.cmp(y),
        _ => rank(a).cmp(&rank(b)),
    };
    if desc {
        o.reverse()
    } else {
        o
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SortKey {
    pub col: usize,
    pub desc: bool,
}

/// `B desc, C asc`, `--header`, `--no-header`, `desc`. A bare `desc`/`asc` or an
/// empty spec sorts by `default_col`. Returns the keys and the header override.
pub fn parse_sort_spec(spec: &str, default_col: usize) -> Result<(Vec<SortKey>, Option<bool>), String> {
    let mut header = None;
    let mut keys = vec![];
    let mut rest = String::new();
    for w in spec.split_whitespace() {
        match w {
            "--header" => header = Some(true),
            "--no-header" => header = Some(false),
            _ => {
                rest.push_str(w);
                rest.push(' ');
            }
        }
    }
    for part in rest.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let words: Vec<&str> = part.split_whitespace().collect();
        let (col, dir) = match words.as_slice() {
            [d] if is_dir(d) => (default_col, Some(*d)),
            [c] => (parse_col(c).ok_or(format!("not a column: {c}"))?, None),
            [c, d] if is_dir(d) => (parse_col(c).ok_or(format!("not a column: {c}"))?, Some(*d)),
            _ => return Err(format!("bad sort key {part:?}: use e.g. `B desc, C asc`")),
        };
        let desc = dir.is_some_and(|d| d.eq_ignore_ascii_case("desc") || d.eq_ignore_ascii_case("descending"));
        keys.push(SortKey { col, desc });
    }
    if keys.is_empty() {
        keys.push(SortKey { col: default_col, desc: false });
    }
    Ok((keys, header))
}

fn is_dir(w: &str) -> bool {
    ["asc", "desc", "ascending", "descending"].iter().any(|d| d.eq_ignore_ascii_case(w))
}

/// `C` -> 3. Column letters only.
pub fn parse_col(s: &str) -> Option<usize> {
    let s = s.trim();
    if s.is_empty() || s.len() > 3 || !s.chars().all(|c| c.is_ascii_alphabetic()) {
        return None;
    }
    Some(s.to_ascii_uppercase().bytes().fold(0usize, |a, b| a * 26 + (b - b'A' + 1) as usize))
}

/// A stable order for `rows` (each row's key values, in key order).
pub fn sort_order(rows: &[Vec<Val>], desc: &[bool]) -> Vec<usize> {
    let mut idx: Vec<usize> = (0..rows.len()).collect();
    idx.sort_by(|&a, &b| {
        for (k, &d) in desc.iter().enumerate() {
            let o = cmp_val(&rows[a][k], &rows[b][k], d);
            if o != Ordering::Equal {
                return o;
            }
        }
        Ordering::Equal
    });
    idx
}

/// Is the first row a header? Every filled cell in it is text, and in at least one
/// column the rows below are mostly numbers.
pub fn looks_like_header(first: &[Val], rest: &[Vec<Val>]) -> bool {
    if rest.is_empty() || first.iter().all(|v| *v == Val::Blank) {
        return false;
    }
    if first.iter().any(|v| matches!(v, Val::Num(_))) {
        return false;
    }
    (0..first.len()).any(|c| {
        if !matches!(first[c], Val::Text(_)) {
            return false;
        }
        let filled: Vec<&Val> = rest.iter().map(|r| &r[c]).filter(|v| **v != Val::Blank).collect();
        let nums = filled.iter().filter(|v| matches!(v, Val::Num(_))).count();
        !filled.is_empty() && nums * 2 > filled.len()
    })
}

/// Excel's current region: grow from (r, c) while any neighbouring cell is filled.
pub fn data_region(r: usize, c: usize, used: (usize, usize), filled: impl Fn(usize, usize) -> bool) -> Rect {
    let (lr, lc) = (used.0.max(r), used.1.max(c));
    let (mut r0, mut c0, mut r1, mut c1) = (r, c, r, c);
    loop {
        let mut grew = false;
        let (ca, cb) = (c0.saturating_sub(1).max(1), (c1 + 1).min(lc));
        let (ra, rb) = (r0.saturating_sub(1).max(1), (r1 + 1).min(lr));
        if r0 > 1 && (ca..=cb).any(|cc| filled(r0 - 1, cc)) {
            r0 -= 1;
            grew = true;
        }
        if r1 < lr && (ca..=cb).any(|cc| filled(r1 + 1, cc)) {
            r1 += 1;
            grew = true;
        }
        if c0 > 1 && (ra..=rb).any(|rr| filled(rr, c0 - 1)) {
            c0 -= 1;
            grew = true;
        }
        if c1 < lc && (ra..=rb).any(|rr| filled(rr, c1 + 1)) {
            c1 += 1;
            grew = true;
        }
        if !grew {
            return (r0, c0, r1, c1);
        }
    }
}

// ---------------------------------------------------------------- references

/// One A1 reference found in a formula.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ref {
    pub col: usize,
    pub col_abs: bool,
    pub row: usize,
    pub row_abs: bool,
}

/// Rewrite every A1 reference in `formula` (outside string literals and quoted
/// sheet names). `f` returns the replacement, or None for `#REF!`.
pub fn map_refs(formula: &str, mut f: impl FnMut(Ref) -> Option<Ref>) -> String {
    let ch: Vec<char> = formula.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '.';
    while i < ch.len() {
        let c = ch[i];
        if c == '"' || c == '\'' {
            // copy the literal / quoted sheet name, with doubled-quote escapes
            out.push(c);
            i += 1;
            while i < ch.len() {
                out.push(ch[i]);
                if ch[i] == c {
                    if i + 1 < ch.len() && ch[i + 1] == c {
                        out.push(c);
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        let starts_word = (c == '$' || c.is_ascii_alphabetic()) && (i == 0 || !word(ch[i - 1]));
        if !starts_word {
            out.push(c);
            i += 1;
            continue;
        }
        // try $?[A-Z]{1,3}$?[0-9]{1,7}
        let mut j = i;
        let col_abs = ch[j] == '$';
        if col_abs {
            j += 1;
        }
        let l0 = j;
        while j < ch.len() && ch[j].is_ascii_alphabetic() && j - l0 < 4 {
            j += 1;
        }
        let letters: String = ch[l0..j].iter().collect();
        let row_abs = j < ch.len() && ch[j] == '$';
        if row_abs {
            j += 1;
        }
        let d0 = j;
        while j < ch.len() && ch[j].is_ascii_digit() && j - d0 < 8 {
            j += 1;
        }
        let digits: String = ch[d0..j].iter().collect();
        let ends = j >= ch.len() || !(word(ch[j]) || ch[j] == '(' || ch[j] == '!');
        let ok = (1..=3).contains(&letters.len()) && (1..=7).contains(&digits.len()) && ends;
        if ok {
            let col = parse_col(&letters).unwrap_or(0);
            let row: usize = digits.parse().unwrap_or(0);
            if col > 0 && row > 0 {
                match f(Ref { col, col_abs, row, row_abs }) {
                    Some(r) => {
                        out.push_str(&format!(
                            "{}{}{}{}",
                            if r.col_abs { "$" } else { "" },
                            col_name(r.col),
                            if r.row_abs { "$" } else { "" },
                            r.row
                        ));
                    }
                    None => out.push_str("#REF!"),
                }
                i = j;
                continue;
            }
        }
        // not a reference: copy the whole word so its tail is not mistaken for one
        let mut k = i;
        if ch[k] == '$' {
            out.push('$');
            k += 1;
        }
        while k < ch.len() && word(ch[k]) {
            out.push(ch[k]);
            k += 1;
        }
        i = k.max(i + 1);
    }
    out
}

/// Shift relative references by (dr, dc), as Excel does when a formula is copied.
pub fn shift_refs(formula: &str, dr: isize, dc: isize) -> String {
    map_refs(formula, |r| {
        let row = if r.row_abs { r.row as isize } else { r.row as isize + dr };
        let col = if r.col_abs { r.col as isize } else { r.col as isize + dc };
        (row >= 1 && col >= 1).then_some(Ref { row: row as usize, col: col as usize, ..r })
    })
}

/// Rows named by the relative-row references in a formula.
pub fn relative_rows(formula: &str) -> Vec<usize> {
    let mut rows = vec![];
    map_refs(formula, |r| {
        if !r.row_abs {
            rows.push(r.row);
        }
        Some(r)
    });
    rows
}

// ---------------------------------------------------------------- sort on the engine

#[derive(Clone, Debug, PartialEq)]
pub struct Sorted {
    /// The rows that were reordered (header excluded).
    pub rect: Rect,
    pub header: bool,
    /// Cells written (each is one engine undo step).
    pub writes: usize,
}

/// Sort the rows of `rect` on the active sheet by `keys`. `header`: None detects one.
pub fn sort_range(e: &mut Engine, rect: Rect, keys: &[SortKey], header: Option<bool>) -> Result<Sorted, String> {
    let (r0, c0, r1, c1) = rect;
    let label = format!("{}:{}", cell_name(r0, c0), cell_name(r1, c1));
    for k in keys {
        if k.col < c0 || k.col > c1 {
            return Err(format!("column {} is outside {label}", col_name(k.col)));
        }
    }
    let vals: Vec<Vec<Val>> = (r0..=r1).map(|r| (c0..=c1).map(|c| val(&e.display(r, c), e.kind(r, c))).collect()).collect();
    let header = header.unwrap_or_else(|| looks_like_header(&vals[0], &vals[1..]));
    let d0 = if header { r0 + 1 } else { r0 };
    let done = Sorted { rect: (d0, c0, r1, c1), header, writes: 0 };
    if d0 >= r1 {
        return Ok(done);
    }
    let inputs: Vec<Vec<String>> = (d0..=r1).map(|r| (c0..=c1).map(|c| e.input(r, c)).collect()).collect();
    for (i, row) in inputs.iter().enumerate() {
        let r = d0 + i;
        for (j, text) in row.iter().enumerate() {
            if text.starts_with('=') {
                if let Some(other) = relative_rows(text).into_iter().find(|&x| x != r) {
                    return Err(format!(
                        "sort refused: {} ({text}) refers to row {other}, which a sort would break; anchor it with $ or copy the column as values first",
                        cell_name(r, c0 + j)
                    ));
                }
            }
        }
    }
    let skeys: Vec<Vec<Val>> = vals[d0 - r0..].iter().map(|row| keys.iter().map(|k| row[k.col - c0].clone()).collect()).collect();
    let desc: Vec<bool> = keys.iter().map(|k| k.desc).collect();
    let order = sort_order(&skeys, &desc);
    let mut writes = 0;
    for (i, &src) in order.iter().enumerate() {
        if src == i {
            continue;
        }
        let (dst_r, src_r) = (d0 + i, d0 + src);
        for (j, (text, old)) in inputs[src].iter().zip(&inputs[i]).enumerate() {
            let text = if text.starts_with('=') { shift_refs(text, dst_r as isize - src_r as isize, 0) } else { text.clone() };
            if text != *old {
                e.set(dst_r, c0 + j, &text)?;
                writes += 1;
            }
        }
    }
    Ok(Sorted { writes, ..done })
}

// ---------------------------------------------------------------- filter

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Eq,
    Ne,
    Gt,
    Ge,
    Lt,
    Le,
    Contains,
}

impl Op {
    fn as_str(self) -> &'static str {
        match self {
            Op::Eq => "=",
            Op::Ne => "!=",
            Op::Gt => ">",
            Op::Ge => ">=",
            Op::Lt => "<",
            Op::Le => "<=",
            Op::Contains => "contains",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Cond {
    pub col: usize,
    pub op: Op,
    pub value: String,
}

/// `C > 100`, `C>100`, `A contains widget`, `B = "New York"`, `D != 0`.
pub fn parse_cond(s: &str) -> Result<Cond, String> {
    let s = s.trim();
    let n = s.chars().take_while(|c| c.is_ascii_alphabetic()).count();
    let col = parse_col(&s[..n]).ok_or(format!("bad filter {s:?}: start with a column letter, e.g. C > 100"))?;
    let rest = s[n..].trim_start();
    let lower = rest.to_ascii_lowercase();
    let ops: [(&str, Op); 9] = [
        (">=", Op::Ge),
        ("<=", Op::Le),
        ("!=", Op::Ne),
        ("<>", Op::Ne),
        ("==", Op::Eq),
        (">", Op::Gt),
        ("<", Op::Lt),
        ("=", Op::Eq),
        ("contains", Op::Contains),
    ];
    let (tok, op) = ops
        .iter()
        .find(|(t, _)| lower.starts_with(t))
        .ok_or(format!("bad filter {s:?}: operators are = != > >= < <= contains"))?;
    let mut value = rest[tok.len()..].trim().to_string();
    if value.len() >= 2 && (value.starts_with('"') && value.ends_with('"') || value.starts_with('\'') && value.ends_with('\'')) {
        value = value[1..value.len() - 1].to_string();
    }
    if *op == Op::Contains && value.is_empty() {
        return Err("contains needs a value".into());
    }
    Ok(Cond { col, op: *op, value })
}

impl Cond {
    pub fn label(&self) -> String {
        let v = if self.value.contains(' ') || self.value.is_empty() { format!("\"{}\"", self.value) } else { self.value.clone() };
        format!("{} {} {v}", col_name(self.col), self.op.as_str())
    }

    /// Does a cell showing `display` pass? Numbers compare numerically when both
    /// sides are numbers, otherwise text compares case-insensitively.
    pub fn matches(&self, display: &str) -> bool {
        let (a, b) = (display.trim(), self.value.as_str());
        if self.op == Op::Contains {
            return a.to_lowercase().contains(&b.to_lowercase());
        }
        let o = match (num(a), num(b)) {
            (Some(x), Some(y)) => x.partial_cmp(&y).unwrap_or(Ordering::Equal),
            // a number test never matches text or blanks (only != does)
            (None, Some(_)) => return self.op == Op::Ne,
            _ => {
                // a blank never passes an ordering test against a value
                if a.is_empty() && !b.is_empty() && !matches!(self.op, Op::Eq | Op::Ne) {
                    return false;
                }
                a.to_lowercase().cmp(&b.to_lowercase())
            }
        };
        match self.op {
            Op::Eq => o == Ordering::Equal,
            Op::Ne => o != Ordering::Equal,
            Op::Gt => o == Ordering::Greater,
            Op::Ge => o != Ordering::Less,
            Op::Lt => o == Ordering::Less,
            Op::Le => o != Ordering::Greater,
            Op::Contains => unreachable!(),
        }
    }
}

/// The rows in `r0..=r1` whose cells pass every condition.
pub fn matching_rows(r0: usize, r1: usize, conds: &[Cond], display: impl Fn(usize, usize) -> String) -> Vec<usize> {
    (r0..=r1).filter(|&r| conds.iter().all(|c| c.matches(&display(r, c.col)))).collect()
}

/// Filter the rows of a range for output (CLI `--where`, MCP `where`). The first
/// row stays when it is a header (`header`: None detects one). Returns row numbers.
pub fn filter_range(e: &Engine, rect: Rect, conds: &[Cond], header: Option<bool>) -> Vec<usize> {
    let (r0, c0, r1, c1) = rect;
    let header = header.unwrap_or_else(|| {
        let vals: Vec<Vec<Val>> = (r0..=r1).map(|r| (c0..=c1).map(|c| val(&e.display(r, c), e.kind(r, c))).collect()).collect();
        looks_like_header(&vals[0], &vals[1..])
    });
    let mut rows = if header { vec![r0] } else { vec![] };
    let from = if header { r0 + 1 } else { r0 };
    if from <= r1 {
        rows.extend(matching_rows(from, r1, conds, |r, c| e.display(r, c)));
    }
    rows
}

// ---------------------------------------------------------------- clipboard

/// Rows of cells as TSV (tabs and newlines inside a value become spaces).
pub fn to_tsv(grid: &[Vec<String>]) -> String {
    let mut out = String::new();
    for row in grid {
        let cells: Vec<String> = row.iter().map(|v| v.replace(['\t', '\n', '\r'], " ")).collect();
        out.push_str(&cells.join("\t"));
        out.push('\n');
    }
    out
}

/// Pasted text as rows of cells: tab separated, else comma separated, else one cell.
pub fn parse_tsv(text: &str) -> Vec<Vec<String>> {
    let lines: Vec<&str> = text.lines().collect();
    let sep = if text.contains('\t') { '\t' } else { ',' };
    lines
        .iter()
        .map(|line| {
            if lines.len() == 1 && !line.contains(sep) {
                vec![line.trim().to_string()]
            } else {
                line.split(sep).map(|f| f.trim().to_string()).collect()
            }
        })
        .collect()
}

/// The OSC 52 sequence that puts `text` on the system clipboard.
pub fn osc52(text: &str) -> String {
    format!("\x1b]52;c;{}\x07", base64(text.as_bytes()))
}

pub fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(s: &str) -> Val {
        Val::Text(s.to_lowercase())
    }

    #[test]
    fn numbers() {
        assert_eq!(num("1,200.50"), Some(1200.5));
        assert_eq!(num("$12"), Some(12.0));
        assert_eq!(num("12%"), Some(0.12));
        assert_eq!(num("(4)"), Some(-4.0));
        assert_eq!(num("abc"), None);
        assert_eq!(num(""), None);
    }

    #[test]
    fn ordering_numbers_text_blanks() {
        let rows = vec![vec![t("banana")], vec![Val::Blank], vec![Val::Num(10.0)], vec![t("Apple")], vec![Val::Num(9.0)], vec![t("apple")]];
        // numbers numerically before text, text case-insensitive and stable, blanks last
        assert_eq!(sort_order(&rows, &[false]), vec![4, 2, 3, 5, 0, 1]);
        // descending reverses everything but the blanks
        assert_eq!(sort_order(&rows, &[true]), vec![0, 3, 5, 2, 4, 1]);
        // 10 > 9 numerically (a text sort would say "10" < "9")
        assert_eq!(cmp_val(&Val::Num(10.0), &Val::Num(9.0), false), Ordering::Greater);
        // multi-key: B desc, then A asc
        let rows = [vec![t("x"), Val::Num(1.0)], vec![t("b"), Val::Num(2.0)], vec![t("a"), Val::Num(2.0)]];
        let order = sort_order(&rows.iter().map(|r| vec![r[1].clone(), r[0].clone()]).collect::<Vec<_>>(), &[true, false]);
        assert_eq!(order, vec![2, 1, 0]);
    }

    #[test]
    fn sort_spec() {
        let (k, h) = parse_sort_spec("B desc, C asc", 1).unwrap();
        assert_eq!(k, vec![SortKey { col: 2, desc: true }, SortKey { col: 3, desc: false }]);
        assert_eq!(h, None);
        let (k, h) = parse_sort_spec("--header", 4).unwrap();
        assert_eq!((k, h), (vec![SortKey { col: 4, desc: false }], Some(true)));
        let (k, _) = parse_sort_spec("desc", 2).unwrap();
        assert_eq!(k, vec![SortKey { col: 2, desc: true }]);
        let (k, h) = parse_sort_spec("c --no-header", 1).unwrap();
        assert_eq!((k, h), (vec![SortKey { col: 3, desc: false }], Some(false)));
        assert!(parse_sort_spec("B sideways", 1).is_err());
        assert!(parse_sort_spec("B2", 1).is_err());
    }

    #[test]
    fn header_detection() {
        let first = vec![t("item"), t("qty")];
        let body = vec![vec![t("widget"), Val::Num(4.0)], vec![t("gadget"), Val::Num(2.0)]];
        assert!(looks_like_header(&first, &body));
        // all text everywhere: no header
        assert!(!looks_like_header(&first, &[vec![t("a"), t("b")]]));
        // a number in the first row: data
        assert!(!looks_like_header(&[t("x"), Val::Num(1.0)], &body));
        assert!(!looks_like_header(&first, &[]));
    }

    #[test]
    fn region() {
        // A1:C3 filled except B2; E5 isolated
        let filled = |r: usize, c: usize| (r <= 3 && c <= 3 && (r, c) != (2, 2)) || (r, c) == (5, 5);
        assert_eq!(data_region(2, 2, (5, 5), filled), (1, 1, 3, 3));
        assert_eq!(data_region(5, 5, (5, 5), filled), (5, 5, 5, 5));
        // diagonal neighbours join (4,4) to both
        let filled2 = |r: usize, c: usize| filled(r, c) || (r, c) == (4, 4);
        assert_eq!(data_region(1, 1, (5, 5), filled2), (1, 1, 5, 5));
    }

    #[test]
    fn refs() {
        assert_eq!(shift_refs("=B2*C2", 3, 0), "=B5*C5");
        assert_eq!(shift_refs("=$B$1*B2+B$1", 2, 1), "=$B$1*C4+C$1");
        assert_eq!(shift_refs("=SUM(A1:A3)&\"A1\"", 1, 0), "=SUM(A2:A4)&\"A1\"");
        assert_eq!(shift_refs("=LOG10(A1)+ATAN2(B1,1)", 1, 0), "=LOG10(A2)+ATAN2(B2,1)");
        assert_eq!(shift_refs("='My Sheet'!A1+Sheet2!B2", 1, 0), "='My Sheet'!A2+Sheet2!B3");
        assert_eq!(shift_refs("=A1+1E5", -1, 0), "=#REF!+1E5");
        assert_eq!(shift_refs("=SUM(A:A)", 4, 0), "=SUM(A:A)");
        assert_eq!(relative_rows("=B2*C2+$D$9+E$1"), vec![2, 2]);
        assert_eq!(relative_rows("=D1+C2"), vec![1, 2]);
        assert!(relative_rows("=PI()*2").is_empty());
    }

    #[test]
    fn filter_conditions() {
        let c = parse_cond("C > 100").unwrap();
        assert_eq!(c, Cond { col: 3, op: Op::Gt, value: "100".into() });
        assert_eq!(c.label(), "C > 100");
        assert!(c.matches("150") && c.matches("1,200") && !c.matches("100") && !c.matches("") && !c.matches("abc"));
        assert_eq!(parse_cond("C>100").unwrap(), c);
        let w = parse_cond("A contains widget").unwrap();
        assert_eq!(w.op, Op::Contains);
        assert!(w.matches("Blue Widget") && !w.matches("gadget"));
        let e = parse_cond("b = \"New York\"").unwrap();
        assert_eq!((e.col, e.value.as_str()), (2, "New York"));
        assert!(e.matches("new york") && !e.matches("York"));
        assert!(parse_cond("D != 0").unwrap().matches("5"));
        assert!(parse_cond("D <> 0").unwrap().matches(""));
        assert!(parse_cond("D <= 5").unwrap().matches("5"));
        assert!(parse_cond("D >= 5").unwrap().matches("5.5"));
        assert!(parse_cond("D < b").unwrap().matches("apple"));
        assert!(parse_cond("100 > C").is_err());
        assert!(parse_cond("C ~ 1").is_err());
        assert!(parse_cond("C contains").is_err());
        let rows = matching_rows(2, 5, &[c, parse_cond("A contains w").unwrap()], |r, col| match (r, col) {
            (2, 3) => "50".into(),
            (3, 3) | (4, 3) | (5, 3) => "500".into(),
            (4, 1) => "gadget".into(),
            (_, 1) => "widget".into(),
            _ => String::new(),
        });
        assert_eq!(rows, vec![3, 5]);
    }

    #[test]
    fn clipboard() {
        let g = vec![vec!["a".to_string(), "1".into()], vec!["b\tc".into(), "".into()]];
        assert_eq!(to_tsv(&g), "a\t1\nb c\t\n");
        assert_eq!(parse_tsv("a\t1\nb\t2\n"), vec![vec!["a", "1"], vec!["b", "2"]]);
        assert_eq!(parse_tsv("x,y"), vec![vec!["x", "y"]]);
        assert_eq!(parse_tsv("hello world"), vec![vec!["hello world"]]);
        assert_eq!(base64(b"hi"), "aGk=");
        assert_eq!(base64(b"abc"), "YWJj");
        assert_eq!(base64(b"abcd"), "YWJjZA==");
        assert_eq!(osc52("a\t1\n"), "\x1b]52;c;YQkxCg==\x07");
    }
}
