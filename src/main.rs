mod arrays;
mod ask;
mod backup;
mod c0mpute;
mod cli;
mod demo;
mod engine;
mod keychain;
mod mcp;
mod sealed;
mod select;
mod table;
mod tui;
mod vault;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("-h") | Some("--help") | Some("help") => {
            print!("{}", cli::USAGE);
            Ok(())
        }
        Some("-V") | Some("--version") | Some("version") => {
            println!("sk33p {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Some("mcp") => mcp::serve(),
        Some("ask") => ask::cmd(&args[1..]),
        Some(cmd @ ("login" | "logout" | "backup" | "backups" | "restore")) => backup::cmd(cmd, &args[1..]),
        Some("snapshot") => tui::snapshot_cmd(&args[1..]),
        Some("demo") => (|| {
            let out = args.get(1).cloned().unwrap_or_else(|| "sk33p-demo.xlsx".into());
            let mut e = engine::Engine::new()?;
            demo::fill(&mut e)?;
            e.save(std::path::Path::new(&out))?;
            println!("wrote {out}: open it with `sk33p {out}`");
            Ok(())
        })(),
        Some(cmd @ ("eval" | "get" | "set" | "cat" | "sort" | "sheets" | "convert")) => cli::run(cmd, &args[1..]),
        Some(path) if !path.starts_with('-') => tui::run(Some(path.into())),
        Some(other) => Err(format!("unknown option {other:?}\n\n{}", cli::USAGE)),
        None => tui::run(None),
    };
    if let Err(e) = result {
        eprintln!("sk33p: {e}");
        std::process::exit(1);
    }
}

/// Engine-backed tests run in one function: the engine is a process singleton.
#[cfg(test)]
mod tests {
    use crate::engine::{Engine, Kind};
    use serde_json::json;

    #[test]
    fn engine_end_to_end() {
        let dir = std::env::temp_dir().join(format!("sk33p-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        {
            let mut e = Engine::new().unwrap();
            e.set(1, 1, "10").unwrap();
            e.set(2, 1, "20").unwrap();
            e.set(3, 1, "=SUM(A1:A2)*2").unwrap();
            e.set(1, 2, "hello").unwrap();
            e.set(4, 1, "=XLOOKUP(20,A1:A2,A1:A2)").unwrap();
            e.set(5, 1, "=1/0").unwrap();
            assert_eq!(e.display(3, 1), "60");
            assert_eq!(e.input(3, 1), "=SUM(A1:A2)*2");
            assert_eq!(e.kind(3, 1), Kind::Number);
            assert_eq!(e.kind(1, 2), Kind::Text);
            assert_eq!(e.display(4, 1), "20");
            assert_eq!(e.kind(5, 1), Kind::Error);
            e.set(1, 1, "100").unwrap();
            assert_eq!(e.display(3, 1), "240");
            assert!(e.undo());
            assert_eq!(e.display(3, 1), "60");
            assert!(e.redo());
            assert_eq!(e.display(3, 1), "240");
            assert_eq!((e.last_row(), e.last_col()), (5, 2));

            for ext in ["sker", "xlsx", "csv"] {
                e.save(&dir.join(format!("t.{ext}"))).unwrap();
            }
            let csv = std::fs::read_to_string(dir.join("t.csv")).unwrap();
            assert!(csv.starts_with("100,hello\n20,\n240,"), "{csv}");

            e.load(&dir.join("t.sker")).unwrap();
            assert_eq!(e.display(3, 1), "240");
            assert_eq!(e.input(3, 1), "=SUM(A1:A2)*2");

            e.load(&dir.join("t.xlsx")).unwrap();
            assert_eq!(e.display(3, 1), "240");
            e.set(1, 1, "1").unwrap();
            assert_eq!(e.display(3, 1), "42", "xlsx formulas recalc after import");

            e.add_sheet("Two").unwrap();
            assert!(e.sheets().contains(&"Two".to_string()));
            e.set_active_sheet("Sheet1").unwrap();

            let (screen, _e) = crate::tui::render_for_test(e, 80, 16);
            assert!(screen.contains("sk33p"), "{screen}");
            assert!(screen.contains("=SUM(A1:A2)*2"), "{screen}");
            assert!(screen.contains("42"), "{screen}");
            println!("{screen}");
        }
        {
            let mut e = Engine::new().unwrap();
            crate::demo::fill(&mut e).unwrap();
            assert_eq!(e.display(5, 7), "1703.37", "PMT");
            assert_eq!(e.display(8, 7), "USB-C dock", "INDEX/MATCH");
            assert_eq!(e.display(9, 7), "Desk lamp, Keyboard, Monitor arm, Standing desk, USB-C dock", "SORT+TEXTJOIN");
            assert_eq!(e.display(10, 7), "3", "COUNTIF");
            let (screen, _e) = crate::tui::render_headless(e, None, 110, 16, 10, 4);
            let screen = screen.text();
            assert!(screen.contains("=D8+D9"), "{screen}");
            println!("{screen}");
        }
        // MCP tools (each opens its own engine).
        let r = crate::mcp::handle(&json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"eval","arguments":{"formulas":["=PMT(5%/12,360,-300000)","SUM(1,2,3)"]}}})).unwrap();
        let text = r["result"]["content"][0]["text"].as_str().unwrap().to_string();
        assert!(text.contains("\"6\""), "{text}");
        let book = dir.join("m.xlsx");
        let r = crate::mcp::handle(&json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"write_cells","arguments":{"path": book, "cells": {"A1":"2","A2":"=POWER(A1,10)"}}}})).unwrap();
        assert!(r["result"]["isError"].is_null(), "{r}");
        let r = crate::mcp::handle(&json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"read_range","arguments":{"path": book, "range":"A1:A2","formulas":true}}})).unwrap();
        let text = r["result"]["content"][0]["text"].as_str().unwrap().to_string();
        assert!(text.contains("1024") && text.contains("=POWER(A1,10)"), "{text}");

        // Mouse selection, sort, filter and the clipboard in the TUI.
        {
            let e = Engine::new().unwrap();
            let _e = crate::tui::mouse_flow_for_test(e);
        }
        // Quitting and finding the command line (Ctrl+C twice, Esc hint, clickable hints).
        {
            let e = Engine::new().unwrap();
            let _e = crate::tui::quit_flow_for_test(e);
        }

        // Sort and filter without the TUI: CLI `sort` / `cat --where`, MCP `sort_range` / `read_range` `where`.
        {
            let book = dir.join("s.sker");
            {
                let mut e = Engine::new().unwrap();
                for (r, row) in [["name", "score"], ["bo", "7"], ["Al", ""], ["cy", "10"], ["al", "2"]].iter().enumerate() {
                    for (c, v) in row.iter().enumerate() {
                        e.set(r + 1, c + 1, v).unwrap();
                    }
                }
                e.save(&book).unwrap();
            }
            let args = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
            let out = dir.join("s2.sker");
            crate::cli::run("sort", &args(&[book.to_str().unwrap(), "A1:B5", "--by", "B", "--desc", "-o", out.to_str().unwrap()])).unwrap();
            {
                let e = Engine::new().unwrap();
                let mut e = e;
                e.load(&out).unwrap();
                let col: Vec<String> = (1..=5).map(|r| e.display(r, 1)).collect();
                assert_eq!(col, ["name", "cy", "bo", "al", "Al"], "header kept, numbers desc, blank last");
                e.load(&book).unwrap();
                assert_eq!(e.display(2, 1), "bo", "-o leaves the input alone");
                let rows = crate::table::filter_range(&e, (1, 1, 5, 2), &[crate::table::parse_cond("B>=7").unwrap()], None);
                assert_eq!(rows, vec![1, 2, 4]);
                let text = crate::cli::render_rows(&e, &rows, 1, 2, &[]);
                assert!(text.contains("name") && text.contains("cy") && !text.contains("al"), "{text}");
                assert!(text.lines().last().unwrap().trim_start().starts_with('4'), "filtered rows keep their numbers:\n{text}");
            }
            crate::cli::run("cat", &args(&[book.to_str().unwrap(), "A1:B5", "--where", "A contains l", "--csv"])).unwrap();
            assert!(crate::cli::run("cat", &args(&[book.to_str().unwrap(), "--where", "B ~ 1"])).is_err());
            // text sorts case-insensitively and stably: Al before al (input order)
            crate::cli::run("sort", &args(&[book.to_str().unwrap(), "--by", "A"])).unwrap();
            {
                let mut e = Engine::new().unwrap();
                e.load(&book).unwrap();
                let col: Vec<String> = (1..=5).map(|r| e.display(r, 1)).collect();
                assert_eq!(col, ["name", "Al", "al", "bo", "cy"]);
            }
            let r = crate::mcp::handle(&json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"sort_range","arguments":{"path": book, "by": "B desc"}}})).unwrap();
            assert!(r["result"]["isError"].is_null(), "{r}");
            let v = &r["result"]["structuredContent"]["result"];
            assert_eq!(v["sorted"], "A2:B5");
            assert_eq!(v["header"], true);
            assert_eq!(v["values"][1], json!(["cy", "10"]));
            let r = crate::mcp::handle(&json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"read_range","arguments":{"path": book, "where": ["B > 1", "B < 10"]}}})).unwrap();
            let v = &r["result"]["structuredContent"]["result"];
            assert_eq!(v["rows"], json!([1, 3, 4]), "{v}");
            assert_eq!(v["values"], json!([["name", "score"], ["bo", "7"], ["al", "2"]]));
            // without where, read_range is unchanged (no `rows`)
            let r = crate::mcp::handle(&json!({"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"read_range","arguments":{"path": book, "range": "A1:A2"}}})).unwrap();
            assert!(r["result"]["structuredContent"]["result"].get("rows").is_none());
            let r = crate::mcp::handle(&json!({"jsonrpc":"2.0","id":7,"method":"tools/list"})).unwrap();
            assert!(r.to_string().contains("sort_range"));
        }

        // TUI Ask against a stand-in for the cloud endpoint.
        {
            let (url, seen) = fake_ask_server();
            std::env::set_var("SK33P_API", &url);
            std::env::set_var("SK33P_KEY", "sk33p_test_not_a_real_key");
            let mut e = Engine::new().unwrap();
            e.set(1, 1, "10").unwrap();
            e.set(2, 1, "20").unwrap();
            let _e = crate::tui::ask_flow_for_test(e);
            let reqs = seen.lock().unwrap().clone();
            assert!(reqs.len() >= 2, "{reqs:?}");
            let first = &reqs[0];
            assert!(first.starts_with("POST /api/v1/ask "), "{first}");
            assert!(first.to_lowercase().contains("authorization: bearer sk33p_test_not_a_real_key"), "{first}");
            let body: serde_json::Value = serde_json::from_str(first.split("\r\n\r\n").nth(1).unwrap()).unwrap();
            assert_eq!(body["question"], "sum of A1:A2");
            assert_eq!(body["cell"], "A3");
            assert_eq!(body["sheet"], "Sheet1");
            let ctx = body["context"].as_str().unwrap();
            assert!(ctx.contains("active cell: A3") && ctx.contains("1\t10\n2\t20\n"), "{ctx}");
        }
        // Inline array constants behave like ranges, plus the MATCH/INDEX engine patch.
        // Here (not in its own #[test]): the engine allows one instance per process.
        {
            let f = |s: &str| s.to_string();
            let got = crate::arrays::eval_formulas(&[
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
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A one-thread HTTP server that answers like /api/v1/ask: a formula for most
    /// questions, a 402 for any question containing "fail". Records each request.
    fn fake_ask_server() -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        use std::io::{Read, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        let seen = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
        let rec = seen.clone();
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { continue };
                let mut buf = vec![];
                let mut chunk = [0u8; 4096];
                // read headers, then content-length bytes
                loop {
                    let n = s.read(&mut chunk).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    let text = String::from_utf8_lossy(&buf).to_string();
                    if let Some(i) = text.find("\r\n\r\n") {
                        let len = text[..i]
                            .lines()
                            .find_map(|l| l.to_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap_or(0)))
                            .unwrap_or(0);
                        if buf.len() >= i + 4 + len {
                            break;
                        }
                    }
                }
                let req = String::from_utf8_lossy(&buf).to_string();
                rec.lock().unwrap().push(req.clone());
                let (status, body) = if req.contains("fail") {
                    ("402 Payment Required", r#"{"error":"daily limit reached (10 calls on anon)","next":{"web":"https://sk33p.test/key"}}"#)
                } else {
                    // slow enough that the UI sees the pending state
                    std::thread::sleep(std::time::Duration::from_millis(150));
                    ("200 OK", r#"{"formula":"=SUM(A1:A2)","explanation":"Adds A1 and A2","preview":"30","model":"qwen3:4b","provider":"c0mpute"}"#)
                };
                let _ = write!(s, "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
            }
        });
        (url, seen)
    }
}
