mod cli;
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
