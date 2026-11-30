//! Minimal Model Context Protocol server on stdio (JSON-RPC 2.0, one message per line).
//!
//! Tools work on workbook files on disk: an agent can evaluate formulas, read a
//! range, write cells (and save), list sheets, and convert between formats.
use crate::engine::{cell_name, parse_range, parse_ref, Engine};
use crate::table;
use serde_json::{json, Value};
use std::io::{BufRead, Write};
use std::path::Path;

const PROTOCOL: &str = "2025-06-18";

fn tools() -> Value {
    json!([
        {
            "name": "eval",
            "description": "Evaluate one or more spreadsheet formulas with SkeeptoEngine (344 Excel-compatible functions). Returns one result per formula.",
            "inputSchema": {"type": "object", "properties": {
                "formulas": {"type": "array", "items": {"type": "string"}, "description": "e.g. [\"=PMT(5%/12,360,-300000)\", \"=SUM(1,2,3)\"]"}
            }, "required": ["formulas"]}
        },
        {
            "name": "read_range",
            "description": "Read computed values (and optionally formulas) from a workbook file (.xlsx, .sker, .csv).",
            "inputSchema": {"type": "object", "properties": {
                "path": {"type": "string"},
                "range": {"type": "string", "description": "A1 or A1:D20; omit for the used range"},
                "sheet": {"type": "string"},
                "formulas": {"type": "boolean", "description": "also return each cell's input text"},
                "where": {
                    "anyOf": [{"type": "string"}, {"type": "array", "items": {"type": "string"}}],
                    "description": "keep only rows matching, e.g. \"C > 100\" or [\"A contains widget\", \"C >= 10\"] (ops = != > >= < <= contains; all must match). The header row stays; the result then carries `rows` (row numbers)."
                },
                "header": {"type": "boolean", "description": "with where: is the first row a header? (default: detected)"}
            }, "required": ["path"]}
        },
        {
            "name": "sort_range",
            "description": "Sort the rows of a range in a workbook and save it. Numbers sort numerically, text case-insensitively, blanks last. A header row is detected and kept (or set header). Formulas move with their rows; a formula that refers to another row is refused rather than broken.",
            "inputSchema": {"type": "object", "properties": {
                "path": {"type": "string"},
                "range": {"type": "string", "description": "A1:D20; omit for the used range"},
                "by": {"type": "string", "description": "a column letter, or several keys: \"B desc, C asc\" (default: the range's first column)"},
                "desc": {"type": "boolean", "description": "descending when `by` names no direction"},
                "header": {"type": "boolean"},
                "sheet": {"type": "string"},
                "out": {"type": "string", "description": "save to this path instead (format by extension)"}
            }, "required": ["path"]}
        },
        {
            "name": "write_cells",
            "description": "Set cells (values or =formulas) in a workbook and save it. Creates the file when it does not exist. Returns the recomputed values.",
            "inputSchema": {"type": "object", "properties": {
                "path": {"type": "string"},
                "cells": {"type": "object", "additionalProperties": {"type": "string"}, "description": "{\"A1\": \"10\", \"B1\": \"=A1*2\"}"},
                "sheet": {"type": "string"},
                "out": {"type": "string", "description": "save to this path instead (format by extension)"}
            }, "required": ["path", "cells"]}
        },
        {
            "name": "list_sheets",
            "description": "List the sheets in a workbook with their used size.",
            "inputSchema": {"type": "object", "properties": {"path": {"type": "string"}}, "required": ["path"]}
        },
        {
            "name": "convert",
            "description": "Convert a workbook between .xlsx, .sker, .csv and .tsv.",
            "inputSchema": {"type": "object", "properties": {
                "input": {"type": "string"}, "output": {"type": "string"}, "sheet": {"type": "string"}
            }, "required": ["input", "output"]}
        },
        {
            "name": "backup",
            "description": "Back up a workbook to the user's free c0mpute storage, encrypted on this machine first (sk33p and c0mpute only ever hold ciphertext). Needs `sk33p login` once, and a keyfile (argument or $SK33P_BACKUP_KEYFILE) or $SK33P_PASSPHRASE.",
            "inputSchema": {"type": "object", "properties": {
                "path": {"type": "string"},
                "name": {"type": "string", "description": "backup name (default: the file name); an existing backup of that name is replaced"},
                "keyfile": {"type": "string", "description": "path of the backup keyfile (created with 32 random bytes when missing)"}
            }, "required": ["path"]}
        },
        {
            "name": "list_backups",
            "description": "List the user's encrypted c0mpute backups (name, size in bytes, unix time) from the encrypted index.",
            "inputSchema": {"type": "object", "properties": {"keyfile": {"type": "string"}}}
        },
        {
            "name": "restore",
            "description": "Fetch a backup from c0mpute, decrypt it on this machine and write it to `out`.",
            "inputSchema": {"type": "object", "properties": {
                "name": {"type": "string"},
                "out": {"type": "string", "description": "where to write the workbook"},
                "overwrite": {"type": "boolean"},
                "keyfile": {"type": "string"}
            }, "required": ["name", "out"]}
        }
    ])
}

fn s<'a>(a: &'a Value, k: &str) -> Option<&'a str> {
    a.get(k).and_then(Value::as_str)
}

fn open(path: &str, sheet: Option<&str>, create: bool) -> Result<Engine, String> {
    let mut e = Engine::new()?;
    let p = Path::new(path);
    if p.exists() {
        e.load(p)?;
    } else if !create {
        return Err(format!("{path}: no such file"));
    }
    if let Some(sh) = sheet {
        if create && !e.sheets().iter().any(|x| x == sh) {
            e.add_sheet(sh)?;
        }
        e.set_active_sheet(sh)?;
    }
    Ok(e)
}

fn call(name: &str, a: &Value) -> Result<Value, String> {
    match name {
        "eval" => {
            let fs: Vec<String> = a
                .get("formulas")
                .and_then(Value::as_array)
                .ok_or("formulas must be an array of strings")?
                .iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect();
            let values = crate::arrays::eval_formulas(&fs)?;
            Ok(json!(fs.iter().zip(values).map(|(f, v)| json!({"formula": f, "value": v})).collect::<Vec<_>>()))
        }
        "read_range" => {
            let path = s(a, "path").ok_or("path is required")?;
            let e = open(path, s(a, "sheet"), false)?;
            let ((r0, c0), (r1, c1)) = match s(a, "range") {
                Some(r) => parse_range(r).ok_or(format!("bad range {r}"))?,
                None => ((1, 1), (e.last_row().max(1), e.last_col().max(1))),
            };
            if (r1 - r0 + 1) * (c1 - c0 + 1) > 20_000 {
                return Err("range too large (max 20000 cells); pass a smaller range".into());
            }
            let with_f = a.get("formulas").and_then(Value::as_bool).unwrap_or(false);
            let wheres: Vec<String> = match a.get("where") {
                None | Some(Value::Null) => vec![],
                Some(Value::String(w)) => vec![w.clone()],
                Some(Value::Array(ws)) => ws.iter().filter_map(|w| w.as_str().map(String::from)).collect(),
                Some(_) => return Err("where must be a string or an array of strings".into()),
            };
            let filtered = !wheres.is_empty();
            let row_nums: Vec<usize> = if filtered {
                let conds = wheres.iter().map(|w| table::parse_cond(w)).collect::<Result<Vec<_>, _>>()?;
                table::filter_range(&e, (r0, c0, r1, c1), &conds, a.get("header").and_then(Value::as_bool))
            } else {
                (r0..=r1).collect()
            };
            let rows: Vec<Value> = row_nums.iter().map(|&r| json!((c0..=c1).map(|c| e.display(r, c)).collect::<Vec<_>>())).collect();
            let mut out = json!({"sheet": e.active_sheet(), "range": format!("{}:{}", cell_name(r0, c0), cell_name(r1, c1)), "values": rows});
            if with_f {
                let f: Vec<Value> = row_nums.iter().map(|&r| json!((c0..=c1).map(|c| e.input(r, c)).collect::<Vec<_>>())).collect();
                out["inputs"] = json!(f);
            }
            if filtered {
                out["rows"] = json!(row_nums);
            }
            Ok(out)
        }
        "write_cells" => {
            let path = s(a, "path").ok_or("path is required")?;
            let cells = a.get("cells").and_then(Value::as_object).ok_or("cells must be an object")?;
            let mut e = open(path, s(a, "sheet"), true)?;
            let mut refs = vec![];
            for (k, v) in cells {
                let (r, c) = parse_ref(k).ok_or(format!("bad cell reference {k}"))?;
                let text = match v {
                    Value::String(t) => t.clone(),
                    Value::Null => String::new(),
                    other => other.to_string(),
                };
                e.set(r, c, &text)?;
                refs.push((k.clone(), r, c));
            }
            let out = s(a, "out").unwrap_or(path);
            e.save(Path::new(out))?;
            let values: serde_json::Map<String, Value> = refs.into_iter().map(|(k, r, c)| (k, json!(e.display(r, c)))).collect();
            Ok(json!({"saved": out, "values": values}))
        }
        "sort_range" => {
            let path = s(a, "path").ok_or("path is required")?;
            let mut e = open(path, s(a, "sheet"), false)?;
            let ((r0, c0), (r1, c1)) = match s(a, "range") {
                Some(r) => parse_range(r).ok_or(format!("bad range {r}"))?,
                None => ((1, 1), (e.last_row().max(1), e.last_col().max(1))),
            };
            let by = s(a, "by").unwrap_or("").to_string();
            let desc = a.get("desc").and_then(Value::as_bool).unwrap_or(false);
            let lower = by.to_ascii_lowercase();
            let spec = if desc && !by.contains(',') && !lower.contains("asc") && !lower.contains("desc") { format!("{by} desc") } else { by };
            let (keys, _) = table::parse_sort_spec(&spec, c0)?;
            let done = table::sort_range(&mut e, (r0, c0, r1, c1), &keys, a.get("header").and_then(Value::as_bool))?;
            let out = s(a, "out").unwrap_or(path);
            e.save(Path::new(out))?;
            let values: Vec<Value> = (r0..=r1).map(|r| json!((c0..=c1).map(|c| e.display(r, c)).collect::<Vec<_>>())).collect();
            Ok(json!({
                "saved": out,
                "sorted": format!("{}:{}", cell_name(done.rect.0, c0), cell_name(r1, c1)),
                "header": done.header,
                "by": keys.iter().map(|k| json!({"col": crate::engine::col_name(k.col), "desc": k.desc})).collect::<Vec<_>>(),
                "range": format!("{}:{}", cell_name(r0, c0), cell_name(r1, c1)),
                "values": values
            }))
        }
        "list_sheets" => {
            let path = s(a, "path").ok_or("path is required")?;
            let mut e = open(path, None, false)?;
            let mut out = vec![];
            for sh in e.sheets() {
                e.set_active_sheet(&sh)?;
                out.push(json!({"name": sh, "rows": e.last_row(), "cols": e.last_col()}));
            }
            Ok(json!(out))
        }
        "convert" => {
            let input = s(a, "input").ok_or("input is required")?;
            let output = s(a, "output").ok_or("output is required")?;
            let mut e = open(input, s(a, "sheet"), false)?;
            e.save(Path::new(output))?;
            Ok(json!({"written": output}))
        }
        "backup" | "list_backups" | "restore" => {
            let secret = crate::backup::secret_from_env(s(a, "keyfile"), name == "backup")?.ok_or(
                "no backup key: pass keyfile, or set $SK33P_BACKUP_KEYFILE or $SK33P_PASSPHRASE for the MCP server (there is no terminal to ask in)",
            )?;
            let session = crate::backup::Session::open(&crate::c0mpute::Ctx::from_env()?)?;
            match name {
                "backup" => {
                    let path = s(a, "path").ok_or("path is required")?;
                    let bytes = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
                    let default = crate::backup::default_out(path).to_string_lossy().into_owned();
                    let e = session.backup(&secret, s(a, "name").unwrap_or(&default), &bytes, false, &|| Ok(()))?;
                    Ok(json!({"backed_up": e.public()}))
                }
                "list_backups" => Ok(json!(session.list(&secret)?.iter().map(|e| e.public()).collect::<Vec<_>>())),
                _ => {
                    let n = s(a, "name").ok_or("name is required")?;
                    let out = s(a, "out").ok_or("out is required")?;
                    let (e, bytes) = session.restore(&secret, n)?;
                    crate::backup::write_out(Path::new(out), &bytes, a.get("overwrite").and_then(Value::as_bool).unwrap_or(false))?;
                    Ok(json!({"restored": e.public(), "written": out}))
                }
            }
        }
        _ => Err(format!("unknown tool {name}")),
    }
}

pub fn handle(msg: &Value) -> Option<Value> {
    let id = msg.get("id").cloned();
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    let result = match method {
        "initialize" => json!({
            "protocolVersion": PROTOCOL,
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "sk33p", "version": env!("CARGO_PKG_VERSION")},
            "instructions": "Spreadsheet engine tools. Use eval for one-off formulas; read_range (optionally filtered with where) / write_cells / sort_range for workbook files (.xlsx, .sker, .csv)."
        }),
        "ping" => json!({}),
        "tools/list" => json!({"tools": tools()}),
        "tools/call" => {
            let p = msg.get("params").cloned().unwrap_or(json!({}));
            let name = p.get("name").and_then(Value::as_str).unwrap_or("");
            let args = p.get("arguments").cloned().unwrap_or(json!({}));
            match call(name, &args) {
                Ok(v) => json!({"content": [{"type": "text", "text": v.to_string()}], "structuredContent": {"result": v}}),
                Err(e) => json!({"content": [{"type": "text", "text": e}], "isError": true}),
            }
        }
        _ => {
            // notifications get no reply; unknown requests get method-not-found
            return id.map(|id| json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": format!("method not found: {method}")}}));
        }
    };
    id.map(|id| json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

pub fn serve() -> Result<(), String> {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    for line in stdin.lock().lines() {
        let line = line.map_err(|e| e.to_string())?;
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(msg) => handle(&msg),
            Err(e) => Some(json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": e.to_string()}})),
        };
        if let Some(r) = reply {
            writeln!(stdout, "{r}").map_err(|e| e.to_string())?;
            stdout.flush().map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}
