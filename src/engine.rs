//! Safe wrapper over the C ABI in `shim/sk33p_engine.h`.
//!
//! SkeeptoEngine keeps its workbooks in process-wide singletons, so there is at
//! most one `Engine` alive at a time. Rows and columns are 1-based.
use std::ffi::{c_char, c_int, CStr, CString};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

extern "C" {
    fn sk_init() -> c_int;
    fn sk_shutdown();
    fn sk_str_free(s: *mut c_char);
    fn sk_error() -> *mut c_char;
    fn sk_new_book(uri: *const c_char) -> c_int;
    fn sk_load(path: *const c_char) -> c_int;
    fn sk_save(path: *const c_char) -> c_int;
    fn sk_recalc();
    fn sk_sheets() -> *mut c_char;
    fn sk_active_sheet(name: *const c_char) -> c_int;
    fn sk_active_sheet_name() -> *mut c_char;
    fn sk_add_sheet(name: *const c_char) -> c_int;
    fn sk_delete_sheet(name: *const c_char) -> c_int;
    fn sk_rename_sheet(from: *const c_char, to: *const c_char) -> c_int;
    fn sk_last_row() -> c_int;
    fn sk_last_col() -> c_int;
    fn sk_set(row: c_int, col: c_int, text: *const c_char) -> c_int;
    fn sk_display(row: c_int, col: c_int) -> *mut c_char;
    fn sk_input(row: c_int, col: c_int) -> *mut c_char;
    fn sk_kind(row: c_int, col: c_int) -> c_int;
    fn sk_insert_rows(row: c_int, count: c_int) -> c_int;
    fn sk_delete_rows(row: c_int, count: c_int) -> c_int;
    fn sk_insert_cols(col: c_int, count: c_int) -> c_int;
    fn sk_delete_cols(col: c_int, count: c_int) -> c_int;
    fn sk_undo() -> c_int;
    fn sk_redo() -> c_int;
}

static ALIVE: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Empty,
    Number,
    Text,
    Bool,
    Error,
}

pub type Result<T> = std::result::Result<T, String>;

fn take(p: *mut c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    // SAFETY: the shim returns a NUL-terminated malloc'd string we now own.
    let s = unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned();
    unsafe { sk_str_free(p) };
    s
}

fn cstr(s: &str) -> CString {
    CString::new(s.replace('\0', "")).unwrap()
}

/// The one open workbook. Not `Send`: the engine is single-threaded.
pub struct Engine {
    _not_send: std::marker::PhantomData<*const ()>,
}

impl Engine {
    pub fn new() -> Result<Engine> {
        if ALIVE.swap(true, Ordering::SeqCst) {
            return Err("only one Engine may be open per process".into());
        }
        let e = Engine { _not_send: std::marker::PhantomData };
        if unsafe { sk_init() } == 0 {
            return Err(e.error());
        }
        Ok(e)
    }

    fn error(&self) -> String {
        let e = take(unsafe { sk_error() });
        if e.is_empty() {
            "engine call failed".into()
        } else {
            e
        }
    }

    fn ok(&self, rc: c_int) -> Result<()> {
        if rc != 0 {
            Ok(())
        } else {
            Err(self.error())
        }
    }

    pub fn new_book(&mut self) -> Result<()> {
        let u = cstr("sk33p://book");
        self.ok(unsafe { sk_new_book(u.as_ptr()) })
    }

    pub fn load(&mut self, path: &Path) -> Result<()> {
        if !path.exists() {
            return Err(format!("{}: no such file", path.display()));
        }
        let p = cstr(&path.to_string_lossy());
        self.ok(unsafe { sk_load(p.as_ptr()) })
    }

    /// Save by extension: .xlsx, .csv/.tsv (values of the active sheet), anything else as .sker JSON.
    pub fn save(&mut self, path: &Path) -> Result<()> {
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        match ext.as_str() {
            "csv" => std::fs::write(path, self.to_delimited(',')).map_err(|e| e.to_string()),
            "tsv" => std::fs::write(path, self.to_delimited('\t')).map_err(|e| e.to_string()),
            _ => {
                let p = cstr(&path.to_string_lossy());
                self.ok(unsafe { sk_save(p.as_ptr()) })
            }
        }
    }

    pub fn recalc(&mut self) {
        unsafe { sk_recalc() }
    }

    pub fn sheets(&self) -> Vec<String> {
        take(unsafe { sk_sheets() }).split('\n').filter(|s| !s.is_empty()).map(String::from).collect()
    }

    pub fn active_sheet(&self) -> String {
        take(unsafe { sk_active_sheet_name() })
    }

    pub fn set_active_sheet(&mut self, name: &str) -> Result<()> {
        let n = cstr(name);
        self.ok(unsafe { sk_active_sheet(n.as_ptr()) }).map_err(|_| format!("no sheet named {name:?}"))
    }

    pub fn add_sheet(&mut self, name: &str) -> Result<()> {
        let n = cstr(name);
        self.ok(unsafe { sk_add_sheet(n.as_ptr()) })
    }

    pub fn delete_sheet(&mut self, name: &str) -> Result<()> {
        let n = cstr(name);
        self.ok(unsafe { sk_delete_sheet(n.as_ptr()) })
    }

    pub fn rename_sheet(&mut self, from: &str, to: &str) -> Result<()> {
        let (f, t) = (cstr(from), cstr(to));
        self.ok(unsafe { sk_rename_sheet(f.as_ptr(), t.as_ptr()) })
    }

    pub fn last_row(&self) -> usize {
        unsafe { sk_last_row() }.max(0) as usize
    }

    pub fn last_col(&self) -> usize {
        unsafe { sk_last_col() }.max(0) as usize
    }

    pub fn set(&mut self, row: usize, col: usize, text: &str) -> Result<()> {
        let t = cstr(text);
        self.ok(unsafe { sk_set(row as c_int, col as c_int, t.as_ptr()) })
    }

    pub fn display(&self, row: usize, col: usize) -> String {
        take(unsafe { sk_display(row as c_int, col as c_int) })
    }

    pub fn input(&self, row: usize, col: usize) -> String {
        take(unsafe { sk_input(row as c_int, col as c_int) })
    }

    pub fn kind(&self, row: usize, col: usize) -> Kind {
        match unsafe { sk_kind(row as c_int, col as c_int) } {
            1 => Kind::Number,
            2 => Kind::Text,
            3 => Kind::Bool,
            4 => Kind::Error,
            _ => Kind::Empty,
        }
    }

    pub fn insert_rows(&mut self, row: usize, n: usize) -> Result<()> {
        self.ok(unsafe { sk_insert_rows(row as c_int, n as c_int) })
    }
    pub fn delete_rows(&mut self, row: usize, n: usize) -> Result<()> {
        self.ok(unsafe { sk_delete_rows(row as c_int, n as c_int) })
    }
    pub fn insert_cols(&mut self, col: usize, n: usize) -> Result<()> {
        self.ok(unsafe { sk_insert_cols(col as c_int, n as c_int) })
    }
    pub fn delete_cols(&mut self, col: usize, n: usize) -> Result<()> {
        self.ok(unsafe { sk_delete_cols(col as c_int, n as c_int) })
    }

    pub fn undo(&mut self) -> bool {
        unsafe { sk_undo() != 0 }
    }
    pub fn redo(&mut self) -> bool {
        unsafe { sk_redo() != 0 }
    }

    /// Values of the active sheet as CSV/TSV, quoted where needed.
    pub fn to_delimited(&self, sep: char) -> String {
        let (rows, cols) = (self.last_row(), self.last_col());
        let mut out = String::new();
        for r in 1..=rows {
            let line: Vec<String> = (1..=cols).map(|c| quote(&self.display(r, c), sep)).collect();
            out.push_str(&line.join(&sep.to_string()));
            out.push('\n');
        }
        out
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        unsafe { sk_shutdown() };
        ALIVE.store(false, Ordering::SeqCst);
    }
}

fn quote(v: &str, sep: char) -> String {
    if v.contains(sep) || v.contains('"') || v.contains('\n') {
        format!("\"{}\"", v.replace('"', "\"\""))
    } else {
        v.to_string()
    }
}

/// 1 -> "A", 27 -> "AA".
pub fn col_name(mut col: usize) -> String {
    let mut s = Vec::new();
    while col > 0 {
        col -= 1;
        s.push(b'A' + (col % 26) as u8);
        col /= 26;
    }
    s.reverse();
    String::from_utf8(s).unwrap()
}

/// "B12" -> (12, 2). Accepts `$` anchors and lower case.
pub fn parse_ref(r: &str) -> Option<(usize, usize)> {
    let r = r.trim().replace('$', "").to_ascii_uppercase();
    let split = r.find(|c: char| c.is_ascii_digit())?;
    let (letters, digits) = r.split_at(split);
    if letters.is_empty() || !letters.chars().all(|c| c.is_ascii_uppercase()) {
        return None;
    }
    let row: usize = digits.parse().ok()?;
    let col = letters.bytes().fold(0usize, |a, b| a * 26 + (b - b'A' + 1) as usize);
    (row > 0 && col > 0).then_some((row, col))
}

/// "A1:C5" -> ((1,1),(5,3)); a single ref is a 1x1 range.
pub fn parse_range(r: &str) -> Option<((usize, usize), (usize, usize))> {
    match r.split_once(':') {
        Some((a, b)) => {
            let (a, b) = (parse_ref(a)?, parse_ref(b)?);
            Some(((a.0.min(b.0), a.1.min(b.1)), (a.0.max(b.0), a.1.max(b.1))))
        }
        None => parse_ref(r).map(|a| (a, a)),
    }
}

pub fn cell_name(row: usize, col: usize) -> String {
    format!("{}{}", col_name(col), row)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refs() {
        assert_eq!(col_name(1), "A");
        assert_eq!(col_name(26), "Z");
        assert_eq!(col_name(28), "AB");
        assert_eq!(parse_ref("ab12"), Some((12, 28)));
        assert_eq!(parse_ref("$C$3"), Some((3, 3)));
        assert_eq!(parse_ref("12"), None);
        assert_eq!(parse_range("C5:A1"), Some(((1, 1), (5, 3))));
    }
}
