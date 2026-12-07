//! Non-interactive subcommands. Each prints to stdout and exits non-zero on error.
use crate::engine::{cell_name, parse_range, parse_ref, Engine, Kind};
use crate::table;
use std::path::Path;

pub const USAGE: &str = "\
sk33p: a terminal spreadsheet on SkeeptoEngine (344 Excel functions, xlsx in and out)

USAGE
  sk33p [FILE]                         open FILE (.xlsx .sker .csv .tsv) in the TUI; new book if omitted
  sk33p eval FORMULA...                evaluate formulas: sk33p eval '=PMT(5%/12,360,-300000)'
  sk33p get FILE REF [-s SHEET]        print a cell's value (add --formula for its input)
  sk33p set FILE REF VALUE... [-s SHEET] [-o OUT]
                                       write cells (REF VALUE pairs) and save (to OUT or FILE; created if missing)
  sk33p cat FILE [RANGE] [-s SHEET] [--csv|--tsv] [--where \"C>100\"]...
                                       print a sheet or range as a grid, CSV or TSV; --where keeps
                                       matching rows (ops = != > >= < <= contains; repeat to AND)
                                       and the header row (detected, or --header / --no-header)
  sk33p sort FILE [RANGE] [--by C|--by \"B desc, C asc\"] [--desc] [--header|--no-header] [-s SHEET] [-o OUT]
                                       sort the rows of RANGE (default: the used range) and save;
                                       numbers numerically, text case-insensitively, blanks last
  sk33p sheets FILE                    list sheet names
  sk33p convert IN OUT [-s SHEET]      convert between .xlsx .sker .csv .tsv
  sk33p demo [OUT]                     write a sample workbook (default sk33p-demo.xlsx)
  sk33p ask \"QUESTION\" [FILE] [--cell C4] [--sheet S]
                                       ask c0mpute for a formula (via $SK33P_API, key from
                                       $SK33P_KEY or ~/.config/sk33p/key; anonymous quota without)
  sk33p mcp                            run a Model Context Protocol server on stdio

BACKUPS (free, on c0mpute, end-to-end encrypted on this machine)
  sk33p login [--no-browser]           sign in with c0mpute (browser, OAuth + PKCE)
  sk33p login --token c0k_...          or store a c0mpute API key (headless machines)
  sk33p logout                         revoke the c0mpute sign-in and forget it
  sk33p backup FILE [--name NAME]      encrypt FILE here and store it on c0mpute (max 100 MiB)
  sk33p backups [--json]               list backups: name, size, date
  sk33p restore NAME [-o OUT] [--force]
                                       fetch and decrypt a backup
  sk33p backup --rm NAME               delete a backup (its name, or the file's path)
    each asks for your backup passphrase (or --passphrase-stdin, $SK33P_PASSPHRASE,
    --keyfile PATH, $SK33P_BACKUP_KEYFILE). It never leaves this machine; lose it and
    the backups are gone. Backing up under an existing name replaces that backup.
  sk33p --version | --help

TUI KEYS
  arrows/hjkl move   Enter/F2 edit   type or = to start   Del clear   Ctrl+Z/Ctrl+Y undo/redo
  mouse: click a cell, drag a range, Ctrl/Alt+click adds a range, click A B C / 1 2 3 for whole
         columns/rows, wheel scrolls (Shift+wheel sideways), double-click edits
         (macOS terminals keep Cmd for themselves: use Ctrl or Alt+click to add ranges)
  Shift+arrows extend   Ctrl+A select all   Ctrl+C/Ctrl+V copy/paste (TSV, OSC 52 clipboard)
  s/S sort asc/desc by the cursor column (:sort B desc, C)   f AutoFilter (:filter C > 100, :filter off)
  Ctrl+S save   : command (:w :q :e FILE :goto B12 :sheet NAME :addsheet :delsheet :ir :dr :ic :dc)
  [ ] prev/next sheet   < > column width   g goto   ? help   Ctrl+Q quit
  Ctrl+K or [Ask] or a cell typed as ?QUESTION: ask c0mpute for a formula; Enter accepts, Esc drops
";

struct Args {
    pos: Vec<String>,
    sheet: Option<String>,
    out: Option<String>,
    by: Option<String>,
    wheres: Vec<String>,
    flags: Vec<String>,
}

fn parse(args: &[String]) -> Result<Args, String> {
    let mut a = Args { pos: vec![], sheet: None, out: None, by: None, wheres: vec![], flags: vec![] };
    let mut it = args.iter();
    while let Some(x) = it.next() {
        match x.as_str() {
            "-s" | "--sheet" => a.sheet = Some(it.next().ok_or("--sheet needs a name")?.clone()),
            "-o" | "--out" => a.out = Some(it.next().ok_or("--out needs a path")?.clone()),
            "--by" => a.by = Some(it.next().ok_or("--by needs a column, e.g. --by C")?.clone()),
            "--where" | "-w" => a.wheres.push(it.next().ok_or("--where needs a condition, e.g. --where \"C>100\"")?.clone()),
            f if f.starts_with("--") => a.flags.push(f.to_string()),
            _ => a.pos.push(x.clone()),
        }
    }
    Ok(a)
}

fn open(path: &str, sheet: &Option<String>) -> Result<Engine, String> {
    let mut e = Engine::new()?;
    e.load(Path::new(path))?;
    if let Some(s) = sheet {
        e.set_active_sheet(s)?;
    }
    Ok(e)
}

pub fn run(cmd: &str, rest: &[String]) -> Result<(), String> {
    let a = parse(rest)?;
    match cmd {
        "eval" => {
            if a.pos.is_empty() {
                return Err("eval needs at least one formula".into());
            }
            for v in crate::arrays::eval_formulas(&a.pos)? {
                println!("{v}");
            }
            Ok(())
        }
        "get" => {
            let [file, r] = &a.pos[..] else { return Err("usage: sk33p get FILE REF".into()) };
            let e = open(file, &a.sheet)?;
            let (row, col) = parse_ref(r).ok_or(format!("bad cell reference {r:?}"))?;
            if a.flags.iter().any(|f| f == "--formula") {
                println!("{}", e.input(row, col));
            } else {
                println!("{}", e.display(row, col));
            }
            Ok(())
        }
        "set" => {
            if a.pos.len() < 3 || (a.pos.len() - 1) % 2 != 0 {
                return Err("usage: sk33p set FILE REF VALUE [REF VALUE...] [-o OUT]".into());
            }
            // A missing FILE is created, like `write_cells` over MCP.
            let mut e = if Path::new(&a.pos[0]).exists() {
                open(&a.pos[0], &a.sheet)?
            } else {
                let mut e = Engine::new()?;
                if let Some(s) = &a.sheet {
                    e.rename_sheet(&e.active_sheet(), s)?;
                }
                e
            };
            for pair in a.pos[1..].chunks(2) {
                let (row, col) = parse_ref(&pair[0]).ok_or(format!("bad cell reference {:?}", pair[0]))?;
                e.set(row, col, &pair[1])?;
            }
            let out = a.out.clone().unwrap_or_else(|| a.pos[0].clone());
            e.save(Path::new(&out))?;
            for pair in a.pos[1..].chunks(2) {
                let (row, col) = parse_ref(&pair[0]).unwrap();
                println!("{}\t{}", cell_name(row, col), e.display(row, col));
            }
            Ok(())
        }
        "cat" => {
            let file = a.pos.first().ok_or("usage: sk33p cat FILE [RANGE]")?;
            let e = open(file, &a.sheet)?;
            let ((r0, c0), (r1, c1)) = match a.pos.get(1) {
                Some(r) => parse_range(r).ok_or(format!("bad range {r:?}"))?,
                None => ((1, 1), (e.last_row().max(1), e.last_col().max(1))),
            };
            if a.wheres.is_empty() {
                print!("{}", render(&e, (r0, c0), (r1, c1), &a.flags));
            } else {
                let conds = a.wheres.iter().map(|w| table::parse_cond(w)).collect::<Result<Vec<_>, _>>()?;
                let rows = table::filter_range(&e, (r0, c0, r1, c1), &conds, header_flag(&a.flags));
                print!("{}", render_rows(&e, &rows, c0, c1, &a.flags));
            }
            Ok(())
        }
        "sort" => {
            let file = a.pos.first().ok_or("usage: sk33p sort FILE [RANGE] [--by C] [--desc] [-o OUT]")?;
            let mut e = open(file, &a.sheet)?;
            let ((r0, c0), (r1, c1)) = match a.pos.get(1) {
                Some(r) => parse_range(r).ok_or(format!("bad range {r:?}"))?,
                None => ((1, 1), (e.last_row().max(1), e.last_col().max(1))),
            };
            let desc = a.flags.iter().any(|f| f == "--desc");
            let by = a.by.clone().unwrap_or_default();
            let spec = if desc && !by.contains(',') && !by.to_ascii_lowercase().split_whitespace().any(|w| w.starts_with("asc") || w.starts_with("desc")) {
                format!("{by} desc")
            } else {
                by
            };
            let (keys, _) = table::parse_sort_spec(&spec, c0)?;
            let done = table::sort_range(&mut e, (r0, c0, r1, c1), &keys, header_flag(&a.flags))?;
            let out = a.out.clone().unwrap_or_else(|| file.clone());
            e.save(Path::new(&out))?;
            let by: Vec<String> = keys.iter().map(|k| format!("{} {}", crate::engine::col_name(k.col), if k.desc { "desc" } else { "asc" })).collect();
            eprintln!(
                "sorted {}:{} by {}{}; wrote {out}",
                cell_name(done.rect.0, c0),
                cell_name(r1, c1),
                by.join(", "),
                if done.header { format!(" (header row {r0} kept)") } else { String::new() }
            );
            print!("{}", render(&e, (r0, c0), (r1, c1), &a.flags));
            Ok(())
        }
        "sheets" => {
            let file = a.pos.first().ok_or("usage: sk33p sheets FILE")?;
            let e = open(file, &None)?;
            for s in e.sheets() {
                println!("{s}");
            }
            Ok(())
        }
        "convert" => {
            let [input, output] = &a.pos[..] else { return Err("usage: sk33p convert IN OUT".into()) };
            let mut e = open(input, &a.sheet)?;
            e.save(Path::new(output))?;
            eprintln!("wrote {output}");
            Ok(())
        }
        _ => Err(format!("unknown command {cmd:?}\n\n{USAGE}")),
    }
}

fn header_flag(flags: &[String]) -> Option<bool> {
    if flags.iter().any(|f| f == "--header") {
        Some(true)
    } else if flags.iter().any(|f| f == "--no-header") {
        Some(false)
    } else {
        None
    }
}

/// A plain-text grid, or CSV/TSV with --csv / --tsv.
pub fn render(e: &Engine, (r0, c0): (usize, usize), (r1, c1): (usize, usize), flags: &[String]) -> String {
    let rows: Vec<usize> = (r0..=r1).collect();
    render_rows(e, &rows, c0, c1, flags)
}

/// `render` for a chosen set of rows (a filtered range keeps its row numbers).
pub fn render_rows(e: &Engine, rows: &[usize], c0: usize, c1: usize, flags: &[String]) -> String {
    let sep = if flags.iter().any(|f| f == "--csv") {
        Some(',')
    } else if flags.iter().any(|f| f == "--tsv") {
        Some('\t')
    } else {
        None
    };
    let mut out = String::new();
    if let Some(sep) = sep {
        for &r in rows {
            let cells: Vec<String> = (c0..=c1)
                .map(|c| {
                    let v = e.display(r, c);
                    if v.contains(sep) || v.contains('"') { format!("\"{}\"", v.replace('"', "\"\"")) } else { v }
                })
                .collect();
            out.push_str(&cells.join(&sep.to_string()));
            out.push('\n');
        }
        return out;
    }
    let grid: Vec<Vec<(String, Kind)>> =
        rows.iter().map(|&r| (c0..=c1).map(|c| (e.display(r, c), e.kind(r, c))).collect()).collect();
    let widths: Vec<usize> = (0..=(c1 - c0))
        .map(|i| {
            let head = crate::engine::col_name(c0 + i).len();
            grid.iter().map(|row| row[i].0.chars().count()).max().unwrap_or(0).max(head).min(40)
        })
        .collect();
    let rw = rows.iter().max().copied().unwrap_or(1).to_string().len();
    out.push_str(&" ".repeat(rw));
    for (i, w) in widths.iter().enumerate() {
        out.push_str(&format!(" | {:^w$}", crate::engine::col_name(c0 + i), w = w));
    }
    out.push('\n');
    for (ri, row) in grid.iter().enumerate() {
        out.push_str(&format!("{:>rw$}", rows[ri], rw = rw));
        for (i, (v, k)) in row.iter().enumerate() {
            let v: String = v.chars().take(widths[i]).collect();
            if matches!(k, Kind::Number) {
                out.push_str(&format!(" | {:>w$}", v, w = widths[i]));
            } else {
                out.push_str(&format!(" | {:<w$}", v, w = widths[i]));
            }
        }
        out.push('\n');
    }
    out
}
