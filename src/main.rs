mod cli;
mod demo;
mod engine;
mod mcp;
mod tui;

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
        Some("snapshot") => tui::snapshot_cmd(&args[1..]),
        Some("demo") => (|| {
            let out = args.get(1).cloned().unwrap_or_else(|| "sk33p-demo.xlsx".into());
            let mut e = engine::Engine::new()?;
            demo::fill(&mut e)?;
            e.save(std::path::Path::new(&out))?;
            println!("wrote {out}: open it with `sk33p {out}`");
            Ok(())
        })(),
        Some(cmd @ ("eval" | "get" | "set" | "cat" | "sheets" | "convert")) => cli::run(cmd, &args[1..]),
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
        let _ = std::fs::remove_dir_all(&dir);
    }
}
