//! Inline array constants for standalone formula evaluation.
//!
//! SkeeptoEngine accepts `{1,2,3}` syntactically, but many functions only work on
//! real cell ranges: IRR/COUNTIF/ROWS reject a constant outright, and SORT, UNIQUE,
//! TAKE, SUMPRODUCT, INDEX and MATCH silently ignore or mis-read one. Excel treats a
//! constant like a range, so for `eval` (a scratch workbook, nothing saved) each
//! constant is written into scratch cells and the formula points at that range.
//! Cell formulas in a user's workbook are never rewritten.
use crate::engine::{cell_name, Engine};

/// First scratch column (CV): eval formulas live in column A.
const SCRATCH_COL: usize = 100;

/// One parsed constant: rows of raw items (numbers, booleans, or quoted strings).
type Constant = Vec<Vec<String>>;

/// Split `s` on `sep` outside double-quoted strings ("" is an escaped quote).
fn split_outside_quotes(s: &str, sep: char) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_str = false;
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '"' {
            cur.push(c);
            if in_str && chars.peek() == Some(&'"') {
                cur.push(chars.next().unwrap());
            } else {
                in_str = !in_str;
            }
        } else if c == sep && !in_str {
            out.push(std::mem::take(&mut cur));
        } else {
            cur.push(c);
        }
    }
    out.push(cur);
    out
}

fn parse_constant(body: &str) -> Constant {
    split_outside_quotes(body, ';')
        .iter()
        .map(|row| split_outside_quotes(row, ',').into_iter().map(|v| v.trim().to_string()).collect())
        .collect()
}

/// Cell input for one constant item: strings stay text even when they look numeric.
fn cell_input(item: &str) -> String {
    if item.starts_with('"') {
        format!("={item}")
    } else {
        item.to_string()
    }
}

/// Rewrite every `{...}` outside string literals into a scratch range on `e`.
/// Returns the rewritten formula; the formula is unchanged when it has no constants.
pub fn materialize(formula: &str, e: &mut Engine, next_col: &mut usize) -> Result<String, String> {
    if !formula.contains('{') {
        return Ok(formula.to_string());
    }
    let mut out = String::with_capacity(formula.len());
    let mut in_str = false;
    let mut chars = formula.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '"' {
            out.push(c);
            if in_str && chars.peek() == Some(&'"') {
                out.push(chars.next().unwrap());
            } else {
                in_str = !in_str;
            }
            continue;
        }
        if c != '{' || in_str {
            out.push(c);
            continue;
        }
        // Collect the constant body up to the matching '}' (constants do not nest).
        let mut body = String::new();
        let mut body_str = false;
        let mut closed = false;
        while let Some(d) = chars.next() {
            if d == '"' {
                body.push(d);
                if body_str && chars.peek() == Some(&'"') {
                    body.push(chars.next().unwrap());
                } else {
                    body_str = !body_str;
                }
            } else if d == '}' && !body_str {
                closed = true;
                break;
            } else {
                body.push(d);
            }
        }
        if !closed {
            return Err(format!("unclosed array constant in {formula}"));
        }
        let rows = parse_constant(&body);
        let width = rows.iter().map(Vec::len).max().unwrap_or(1).max(1);
        let col0 = SCRATCH_COL + *next_col;
        for (r, row) in rows.iter().enumerate() {
            for (k, item) in row.iter().enumerate() {
                if !item.is_empty() {
                    e.set(r + 1, col0 + k, &cell_input(item))?;
                }
            }
        }
        *next_col += width + 1;
        let (r1, c1) = (rows.len().max(1), col0 + width - 1);
        let range = if r1 == 1 && c1 == col0 { cell_name(1, col0) } else { format!("{}:{}", cell_name(1, col0), cell_name(r1, c1)) };
        out.push_str(&range);
    }
    Ok(out)
}

/// Evaluate standalone formulas in a scratch engine, array constants included.
/// One result per formula, in order.
pub fn eval_formulas(formulas: &[String]) -> Result<Vec<String>, String> {
    let mut e = Engine::new()?;
    let mut next_col = 0usize;
    let mut cells = Vec::with_capacity(formulas.len());
    for f in formulas {
        let text = if f.starts_with('=') { f.clone() } else { format!("={f}") };
        cells.push(materialize(&text, &mut e, &mut next_col)?);
    }
    for (i, text) in cells.iter().enumerate() {
        e.set(i + 1, 1, text)?;
    }
    Ok((0..formulas.len()).map(|i| e.display(i + 1, 1)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_respect_quotes() {
        assert_eq!(split_outside_quotes(r#""a,b",c"#, ','), vec![r#""a,b""#, "c"]);
        assert_eq!(split_outside_quotes(r#""say ""hi"", ok";2"#, ';'), vec![r#""say ""hi"", ok""#, "2"]);
    }

    #[test]
    fn parses_rows_and_columns() {
        assert_eq!(parse_constant("1,2;3,4"), vec![vec!["1", "2"], vec!["3", "4"]]);
        assert_eq!(parse_constant(r#""x","y""#), vec![vec![r#""x""#, r#""y""#]]);
    }

    #[test]
    fn constants_behave_like_ranges() {
        let f = |s: &str| s.to_string();
        let got = eval_formulas(&[
            f("=ROUND(IRR({-1000;300;400;500}),4)"),
            f("=SUMPRODUCT({1,2,3},{4,5,6})"),
            f(r#"=TEXTJOIN(",",TRUE,SORT({3;1;2}))"#),
            f("=MATCH(25,{10,20,30},1)"),
            f("=INDEX({10,20,30},2)"),
            f(r#"=COUNTIF({"a","b","a"},"a")"#),
            f(r#"=TEXTJOIN("-",TRUE,"a,{b}","c")"#),
        ])
        .unwrap();
        assert_eq!(got, vec!["0.089", "32", "1,2,3", "2", "20", "2", "a,{b}-c"]);
    }

    #[test]
    fn strings_stay_text() {
        assert_eq!(cell_input(r#""123""#), r#"="123""#);
        assert_eq!(cell_input("-4.5"), "-4.5");
        assert_eq!(cell_input("TRUE"), "TRUE");
    }
}
