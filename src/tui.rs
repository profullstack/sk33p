//! The interactive grid, drawn with hqtui.
use crate::engine::{cell_name, col_name, parse_ref, Engine, Kind};
use hqtui::prelude::*;
use hqtui::surface::{BoxOptions, TextOptions};
use hqtui::unicode::{fit, string_width};
use hqtui::{MouseAction, MouseButton};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::Instant;

const DEFAULT_COL_W: usize = 12;
const HELP: &[(&str, &str)] = &[
    ("arrows / hjkl", "move the cursor"),
    ("PgUp PgDn Home End", "page / row start and end"),
    ("Ctrl+Home", "go to A1"),
    ("Enter / F2", "edit the cell (Enter again commits, moves down)"),
    ("type, or =", "replace the cell / start a formula"),
    ("Tab / Shift+Tab", "commit and move right / left"),
    ("Esc", "cancel the edit"),
    ("Ctrl+K / [Ask]", "ask c0mpute for a formula from the edit line"),
    ("Enter, ?QUESTION, Enter", "same: a ?question is asked, never stored"),
    ("  answer", "lands in the edit line: Enter accepts, Esc drops"),
    ("Del / Backspace", "clear the cell"),
    ("Ctrl+Z  Ctrl+Y", "undo / redo"),
    ("Ctrl+C  Ctrl+V", "copy / paste a cell (terminal paste fills a block)"),
    ("[  ]", "previous / next sheet"),
    ("<  >", "narrow / widen the column"),
    ("g", "go to a cell"),
    ("Ctrl+S", "save"),
    (":w [FILE]", "save, optionally as .xlsx .sker .csv .tsv"),
    (":e FILE", "open a file"),
    (":sheet NAME", "switch sheet (:addsheet :delsheet :rename NEW)"),
    (":ir :dr :ic :dc", "insert / delete row or column at the cursor"),
    (":q  :q!  Ctrl+Q", "quit (:q! discards changes)"),
];

/// Width of the " [Ask] " button at the right end of the formula bar.
const ASK_BTN: &str = " [Ask] ";
const ASK_HINT: &str = "Ctrl+K ask ";

/// A question on its way to c0mpute. The answer lands in the edit line, never in a cell.
struct Pending {
    rx: Receiver<Result<crate::ask::Reply, String>>,
    started: Instant,
    /// The edit line as it was, restored when the ask is cancelled or fails.
    buf: Vec<char>,
}

#[derive(PartialEq)]
enum Mode {
    Normal,
    Edit,
    Command,
    Goto,
}

struct State {
    engine: Engine,
    path: Option<PathBuf>,
    dirty: bool,
    row: usize,
    col: usize,
    top: usize,
    left: usize,
    widths: HashMap<(String, usize), usize>,
    mode: Mode,
    buf: Vec<char>,
    caret: usize,
    message: String,
    message_is_error: bool,
    help: bool,
    clipboard: Option<String>,
    quit_armed: bool,
    quit: bool,
    // geometry from the last frame, for mouse hit testing and paging
    grid_y: usize,
    grid_rows: usize,
    row_header_w: usize,
    visible_cols: Vec<(usize, usize, usize)>, // (col, x, width)
    width: usize,
    asking: Option<Pending>,
}

/// Everything one frame needs, captured from the engine before drawing.
struct Snapshot {
    title: String,
    sheets: Vec<String>,
    active: String,
    cell: String,
    bar: String,
    caret: Option<usize>,
    mode_label: &'static str,
    message: String,
    message_is_error: bool,
    row: usize,
    col: usize,
    top: usize,
    row_header_w: usize,
    cols: Vec<(usize, usize, usize)>,
    cells: Vec<Vec<(String, Kind)>>,
    help: bool,
    editing: bool,
    asking: bool,
}

pub fn run(path: Option<PathBuf>) -> Result<(), String> {
    let mut engine = Engine::new()?;
    let mut message = "? for help".to_string();
    if let Some(p) = &path {
        if p.exists() {
            engine.load(p)?;
            message = format!("opened {}", p.display());
        } else {
            message = format!("new file {} (Ctrl+S saves)", p.display());
        }
    }
    let mut st = new_state(engine, path, message);

    let mut app = App::with_options(AppOptions {
        quit_keys: vec![],
        focus_navigation: false,
        ..Default::default()
    })
    .map_err(|e| e.to_string())?;

    while app.running() && !st.quit {
        layout(&mut st, app.width(), app.height());
        for ev in app.poll().map_err(|e| e.to_string())? {
            handle(&mut st, ev);
        }
        poll_ask(&mut st);
        if st.quit {
            break;
        }
        layout(&mut st, app.width(), app.height());
        let snap = snapshot(&st);
        app.draw(move |f| view(f.ui, snap)).map_err(|e| e.to_string())?;
    }
    app.restore();
    Ok(())
}

fn new_state(engine: Engine, path: Option<PathBuf>, message: String) -> State {
    State {
        engine,
        path,
        dirty: false,
        row: 1,
        col: 1,
        top: 1,
        left: 1,
        widths: HashMap::new(),
        mode: Mode::Normal,
        buf: vec![],
        caret: 0,
        message,
        message_is_error: false,
        help: false,
        clipboard: None,
        quit_armed: false,
        quit: false,
        grid_y: 3,
        grid_rows: 20,
        row_header_w: 5,
        visible_cols: vec![],
        width: 80,
        asking: None,
    }
}

fn col_w(st: &State, col: usize) -> usize {
    *st.widths.get(&(st.engine.active_sheet(), col)).unwrap_or(&DEFAULT_COL_W)
}

/// Keep the cursor on screen and work out which rows and columns fit.
fn layout(st: &mut State, width: usize, height: usize) {
    st.width = width;
    st.grid_y = 3; // title, formula bar, column header
    st.grid_rows = height.saturating_sub(st.grid_y + 1).max(1);
    if st.row < st.top {
        st.top = st.row;
    }
    if st.row >= st.top + st.grid_rows {
        st.top = st.row + 1 - st.grid_rows;
    }
    st.row_header_w = (st.top + st.grid_rows).to_string().len().max(3) + 1;
    if st.col < st.left {
        st.left = st.col;
    }
    loop {
        let mut x = st.row_header_w;
        let mut cols = vec![];
        let mut c = st.left;
        while x < width {
            let w = col_w(st, c);
            cols.push((c, x, w.min(width - x)));
            x += w + 1;
            c += 1;
        }
        // the cursor column must be fully visible
        let fully = cols.iter().any(|&(c, x, w)| c == st.col && x + w <= width);
        if fully || st.left >= st.col {
            st.visible_cols = cols;
            break;
        }
        st.left += 1;
    }
}

fn snapshot(st: &State) -> Snapshot {
    let name = st.path.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "untitled".into());
    let title = format!("{}{}", name, if st.dirty { " [+]" } else { "" });
    let (bar, caret) = match st.mode {
        Mode::Edit => (st.buf.iter().collect(), Some(st.caret)),
        _ => (st.engine.input(st.row, st.col), None),
    };
    let (message, mode_label, is_err) = match st.mode {
        Mode::Command => (format!(":{}", st.buf.iter().collect::<String>()), "CMD", false),
        Mode::Goto => (format!("go to: {}", st.buf.iter().collect::<String>()), "GOTO", false),
        Mode::Edit if st.asking.is_some() => {
            let secs = st.asking.as_ref().map(|p| p.started.elapsed().as_secs()).unwrap_or(0);
            (format!("asking c0mpute… {secs}s  (Esc cancels)"), "ASK", false)
        }
        Mode::Edit => (st.message.clone(), "EDIT", st.message_is_error),
        Mode::Normal => (st.message.clone(), "READY", st.message_is_error),
    };
    let cells = (0..st.grid_rows)
        .map(|i| {
            let r = st.top + i;
            st.visible_cols.iter().map(|&(c, _, _)| (st.engine.display(r, c), st.engine.kind(r, c))).collect()
        })
        .collect();
    Snapshot {
        title,
        sheets: st.engine.sheets(),
        active: st.engine.active_sheet(),
        cell: cell_name(st.row, st.col),
        bar,
        caret,
        mode_label,
        message,
        message_is_error: is_err,
        row: st.row,
        col: st.col,
        top: st.top,
        row_header_w: st.row_header_w,
        cols: st.visible_cols.clone(),
        cells,
        help: st.help,
        editing: st.mode == Mode::Edit,
        asking: st.asking.is_some(),
    }
}

fn view(ui: &mut Container<'_>, s: Snapshot) {
    ui.draw(move |surface: &Surface| {
        let t = &surface.theme;
        let width = surface.width();
        let height = surface.height();
        let base = Style::new().with_fg(t.foreground).with_bg(t.background);
        surface.fill(&base);

        // Title row: app, file, sheet tabs.
        let head = Style::new().with_bg(t.surface);
        surface.fill_rect(0, 0, width, 1, &head, ' '.into());
        let mut x = surface.text(0, 0, " sk33p ", &TextOptions::new().fg(t.background).bg(t.accent).attrs(Attrs::BOLD)) as isize;
        x += surface.text(x + 1, 0, &s.title, &TextOptions::new().fg(t.title).bg(t.surface)) as isize + 3;
        for name in &s.sheets {
            let active = *name == s.active;
            let opts = if active {
                TextOptions::new().fg(t.selection_text).bg(t.selection).attrs(Attrs::BOLD)
            } else {
                TextOptions::new().fg(t.muted).bg(t.surface)
            };
            x += surface.text(x, 0, &format!(" {name} "), &opts) as isize + 1;
        }

        // Formula bar.
        let refw = 8.max(s.cell.len() + 2);
        surface.text(0, 1, &fit(&format!(" {}", s.cell), refw, Align::Left), &TextOptions::new().fg(t.accent).attrs(Attrs::BOLD));
        surface.text(refw as isize, 1, "│ ", &TextOptions::new().fg(t.border));
        let bx = refw as isize + 2;
        // [Ask] button (and, while editing, its key hint) at the right end.
        let btn_x = width.saturating_sub(ASK_BTN.len());
        let mut right = btn_x;
        if width >= bx as usize + ASK_BTN.len() + 8 {
            let opts = if s.asking {
                TextOptions::new().fg(t.background).bg(t.warning).attrs(Attrs::BOLD)
            } else if s.editing {
                TextOptions::new().fg(t.background).bg(t.accent).attrs(Attrs::BOLD)
            } else {
                TextOptions::new().fg(t.muted)
            };
            surface.text(btn_x as isize, 1, if s.asking { " [ … ] " } else { ASK_BTN }, &opts);
            if s.editing && width >= bx as usize + ASK_BTN.len() + ASK_HINT.len() + 16 {
                right = btn_x - ASK_HINT.len();
                surface.text(right as isize, 1, ASK_HINT, &TextOptions::new().fg(t.muted));
            }
        } else {
            right = width;
        }
        let room = right.saturating_sub(bx as usize + 1);
        match s.caret {
            Some(caret) => {
                let chars: Vec<char> = s.bar.chars().collect();
                let start = caret.saturating_sub(room.saturating_sub(1));
                let shown: String = chars[start..].iter().collect();
                surface.text(bx, 1, &shown, &TextOptions::new().fg(t.foreground).max_width(room));
                let under: String = chars.get(caret).map(|c| c.to_string()).unwrap_or(" ".into());
                let cx = bx + string_width(&chars[start..caret].iter().collect::<String>()) as isize;
                surface.text(cx, 1, &under, &TextOptions::new().fg(t.background).bg(t.cursor));
            }
            None => {
                let fg = if s.bar.starts_with('=') { t.info } else { t.foreground };
                surface.text(bx, 1, &s.bar, &TextOptions::new().fg(fg).max_width(room));
            }
        }

        // Column headers.
        let hdr = Style::new().with_bg(t.surface).with_fg(t.muted);
        surface.fill_rect(0, 2, width, 1, &hdr, ' '.into());
        for &(c, x, w) in &s.cols {
            let on = c == s.col;
            let opts = TextOptions::new()
                .fg(if on { t.accent } else { t.muted })
                .bg(t.surface)
                .attrs(if on { Attrs::BOLD } else { Attrs::NONE });
            surface.text(x as isize, 2, &fit(&col_name(c), w, Align::Center), &opts);
        }

        // Rows.
        let grid_rows = height.saturating_sub(4);
        for (i, row_cells) in s.cells.iter().enumerate().take(grid_rows) {
            let y = 3 + i as isize;
            let r = s.top + i;
            let on = r == s.row;
            surface.text(
                0,
                y,
                &fit(&r.to_string(), s.row_header_w - 1, Align::Right),
                &TextOptions::new()
                    .fg(if on { t.accent } else { t.muted })
                    .bg(t.surface)
                    .attrs(if on { Attrs::BOLD } else { Attrs::NONE }),
            );
            for (j, &(c, x, w)) in s.cols.iter().enumerate() {
                let (v, k) = &row_cells[j];
                let cursor = on && c == s.col;
                let align = match k {
                    Kind::Number => Align::Right,
                    Kind::Bool | Kind::Error => Align::Center,
                    _ => Align::Left,
                };
                let fg = match k {
                    Kind::Error => t.danger,
                    Kind::Bool => t.warning,
                    Kind::Number => t.foreground,
                    _ => t.foreground,
                };
                let opts = if cursor {
                    TextOptions::new().fg(t.selection_text).bg(t.selection).attrs(Attrs::BOLD)
                } else if on || c == s.col {
                    TextOptions::new().fg(fg).bg(t.surface)
                } else {
                    TextOptions::new().fg(fg)
                };
                let shown = if string_width(v) > w && matches!(k, Kind::Number) { "#".repeat(w) } else { fit(v, w, align) };
                surface.text(x as isize, y, &shown, &TextOptions { ellipsis: Some(false), ..opts });
                if x + w < width {
                    surface.text((x + w) as isize, y, "│", &TextOptions::new().fg(t.border));
                }
            }
        }

        // Status line.
        let sy = height as isize - 1;
        let st = Style::new().with_bg(t.surface);
        surface.fill_rect(0, sy, width, 1, &st, ' '.into());
        let mx = surface.text(0, sy, &format!(" {} ", s.mode_label), &TextOptions::new().fg(t.background).bg(t.primary).attrs(Attrs::BOLD));
        let mfg = if s.message_is_error { t.danger } else { t.foreground };
        surface.text(mx as isize + 1, sy, &s.message, &TextOptions::new().fg(mfg).bg(t.surface).max_width(width.saturating_sub(mx + 38)));
        let hint = "? help  ^K ask  ^S save  ^Q quit ";
        surface.text((width.saturating_sub(hint.len())) as isize, sy, hint, &TextOptions::new().fg(t.muted).bg(t.surface));

        if s.help {
            let w = 84.min(width.saturating_sub(4));
            let h = (HELP.len() + 4).min(height.saturating_sub(2));
            let bx = ((width - w) / 2) as isize;
            let by = ((height - h) / 2) as isize;
            let inner = surface
                .sub(bx, by, w, h)
                .draw_box(&BoxOptions::new().title(" sk33p keys ").footer(" any key closes ").bg(t.surface));
            for (i, (k, d)) in HELP.iter().enumerate().take(inner.height()) {
                let kw = inner.text(1, i as isize, &fit(k, 26, Align::Left), &TextOptions::new().fg(t.accent).bg(t.surface));
                inner.text(kw as isize + 2, i as isize, d, &TextOptions::new().fg(t.foreground).bg(t.surface));
            }
        }
    });
}

fn info(st: &mut State, m: impl Into<String>) {
    st.message = m.into();
    st.message_is_error = false;
}
fn err(st: &mut State, m: impl Into<String>) {
    st.message = m.into();
    st.message_is_error = true;
}

fn move_to(st: &mut State, row: isize, col: isize) {
    st.row = row.max(1) as usize;
    st.col = col.max(1) as usize;
}

fn start_edit(st: &mut State, initial: Option<String>) {
    let text = initial.unwrap_or_else(|| st.engine.input(st.row, st.col));
    st.buf = text.chars().collect();
    st.caret = st.buf.len();
    st.mode = Mode::Edit;
}

/// Send the edit line to c0mpute as a question (a leading `?` is dropped).
fn start_ask(st: &mut State) {
    if st.asking.is_some() {
        return;
    }
    let text: String = st.buf.iter().collect();
    let q = crate::ask::question(&text).map(String::from).unwrap_or_else(|| text.trim().to_string());
    if q.is_empty() || q == "?" {
        if st.buf.is_empty() {
            st.buf = vec!['?'];
            st.caret = 1;
        }
        err(st, "type a question after ?, e.g. ?total of column B plus 8% tax, then Enter");
        return;
    }
    let ctx = crate::ask::engine_context(&st.engine, Some((st.row, st.col)), &text);
    let rx = crate::ask::spawn(q, ctx, st.engine.active_sheet(), cell_name(st.row, st.col));
    st.asking = Some(Pending { rx, started: Instant::now(), buf: st.buf.clone() });
}

/// Pick up an answer, if one has arrived: the formula goes into the edit line, uncommitted.
fn poll_ask(st: &mut State) {
    let Some(p) = &st.asking else { return };
    let got = match p.rx.try_recv() {
        Err(TryRecvError::Empty) => return,
        Ok(r) => r,
        Err(TryRecvError::Disconnected) => Err("the ask stopped without an answer".into()),
    };
    let p = st.asking.take().unwrap();
    match got {
        Ok(r) => {
            st.mode = Mode::Edit;
            st.buf = r.formula.chars().collect();
            st.caret = st.buf.len();
            let preview = if r.preview.is_empty() { String::new() } else { format!(" → {}", r.preview) };
            info(st, format!("{}{}  [Enter keeps, Esc drops]", r.explanation, preview));
        }
        Err(e) => {
            st.buf = p.buf;
            st.caret = st.buf.len();
            err(st, format!("ask: {e}"));
        }
    }
}

fn commit(st: &mut State) -> bool {
    let text: String = st.buf.iter().collect();
    // `?question` is asked, not stored.
    if crate::ask::question(&text).is_some() {
        start_ask(st);
        return false;
    }
    match st.engine.set(st.row, st.col, &text) {
        Ok(()) => {
            st.dirty = true;
            st.mode = Mode::Normal;
            let v = st.engine.display(st.row, st.col);
            if st.engine.kind(st.row, st.col) == Kind::Error {
                err(st, format!("{} = {}", cell_name(st.row, st.col), v));
            } else {
                info(st, "");
            }
            true
        }
        Err(e) => {
            err(st, e);
            false
        }
    }
}

fn line_edit(st: &mut State, k: &KeyEvent) -> bool {
    match k.key.as_str() {
        "left" => st.caret = st.caret.saturating_sub(1),
        "right" => st.caret = (st.caret + 1).min(st.buf.len()),
        "home" | "ctrl+a" => st.caret = 0,
        "end" | "ctrl+e" => st.caret = st.buf.len(),
        "backspace" => {
            if st.caret > 0 {
                st.caret -= 1;
                st.buf.remove(st.caret);
            }
        }
        "delete" => {
            if st.caret < st.buf.len() {
                st.buf.remove(st.caret);
            }
        }
        "ctrl+u" => {
            st.buf.drain(..st.caret);
            st.caret = 0;
        }
        _ => {
            if let (Some(ch), false, false) = (&k.char, k.ctrl, k.alt) {
                for c in ch.chars() {
                    st.buf.insert(st.caret, c);
                    st.caret += 1;
                }
            } else if k.name == "space" {
                st.buf.insert(st.caret, ' ');
                st.caret += 1;
            } else {
                return false;
            }
        }
    }
    true
}

fn handle(st: &mut State, ev: InputEvent) {
    match ev {
        InputEvent::Key(k) => key(st, &k),
        InputEvent::Paste(p) => paste(st, &p.text),
        InputEvent::Mouse(m) => mouse(st, &m),
        _ => {}
    }
}

fn mouse(st: &mut State, m: &MouseEvent) {
    // The [Ask] button at the right end of the formula bar.
    let on_button = m.action == MouseAction::Press
        && m.button == MouseButton::Left
        && m.y == 1
        && m.x >= st.width.saturating_sub(ASK_BTN.len())
        && m.x < st.width;
    if on_button && st.asking.is_none() {
        match st.mode {
            Mode::Edit => start_ask(st),
            Mode::Normal => ask_key_normal(st),
            _ => {}
        }
        return;
    }
    if st.mode != Mode::Normal {
        return;
    }
    if m.action == MouseAction::Scroll {
        let d = 3 * m.scroll as isize;
        if m.shift {
            move_to(st, st.row as isize, st.col as isize + m.scroll as isize);
        } else {
            st.top = (st.top as isize + d).max(1) as usize;
            move_to(st, st.row as isize + d, st.col as isize);
        }
        return;
    }
    if m.action != MouseAction::Press || m.button != MouseButton::Left || m.y < st.grid_y {
        return;
    }
    let row = st.top + (m.y - st.grid_y);
    if let Some(&(c, _, _)) = st.visible_cols.iter().find(|&&(_, x, w)| m.x >= x && m.x <= x + w) {
        if row == st.row && c == st.col {
            start_edit(st, None);
        } else {
            st.row = row;
            st.col = c;
        }
    }
}

/// Terminal paste: tab/comma separated lines fill a block from the cursor.
fn paste(st: &mut State, text: &str) {
    if st.mode != Mode::Normal {
        for c in text.chars().filter(|c| *c != '\n' && *c != '\r') {
            st.buf.insert(st.caret, c);
            st.caret += 1;
        }
        return;
    }
    let lines: Vec<&str> = text.lines().collect();
    let sep = if text.contains('\t') { '\t' } else { ',' };
    let mut n = 0;
    for (i, line) in lines.iter().enumerate() {
        let fields: Vec<&str> = if lines.len() == 1 && !line.contains(sep) { vec![line] } else { line.split(sep).collect() };
        for (j, f) in fields.iter().enumerate() {
            if st.engine.set(st.row + i, st.col + j, f.trim()).is_ok() {
                n += 1;
            }
        }
    }
    st.dirty = true;
    info(st, format!("pasted {n} cells"));
}

fn key(st: &mut State, k: &KeyEvent) {
    if st.help {
        st.help = false;
        return;
    }
    if k.key != "ctrl+q" {
        st.quit_armed = false;
    }
    if st.asking.is_some() {
        // Only Esc means something while c0mpute is thinking.
        if k.key == "escape" {
            let p = st.asking.take().unwrap();
            st.buf = p.buf;
            st.caret = st.buf.len();
            info(st, "ask cancelled");
        }
        return;
    }
    match st.mode {
        Mode::Edit => match k.key.as_str() {
            "ctrl+k" => start_ask(st),
            "escape" => {
                st.mode = Mode::Normal;
                info(st, "edit cancelled");
            }
            "enter" | "down" => {
                if commit(st) {
                    st.row += 1;
                }
            }
            "up" => {
                if commit(st) {
                    move_to(st, st.row as isize - 1, st.col as isize);
                }
            }
            "tab" => {
                if commit(st) {
                    st.col += 1;
                }
            }
            "shift+tab" => {
                if commit(st) {
                    move_to(st, st.row as isize, st.col as isize - 1);
                }
            }
            _ => {
                line_edit(st, k);
            }
        },
        Mode::Command | Mode::Goto => match k.key.as_str() {
            "escape" => {
                st.mode = Mode::Normal;
                info(st, "");
            }
            "enter" => {
                let line: String = st.buf.iter().collect();
                let goto = st.mode == Mode::Goto;
                st.mode = Mode::Normal;
                if goto {
                    command(st, &format!("goto {line}"));
                } else {
                    command(st, &line);
                }
            }
            _ => {
                line_edit(st, k);
            }
        },
        Mode::Normal => normal_key(st, k),
    }
}

fn normal_key(st: &mut State, k: &KeyEvent) {
    let page = st.grid_rows.max(2) as isize - 1;
    let (r, c) = (st.row as isize, st.col as isize);
    match k.key.as_str() {
        "up" | "k" => move_to(st, r - 1, c),
        "down" | "j" => move_to(st, r + 1, c),
        "left" | "h" | "shift+tab" => move_to(st, r, c - 1),
        "right" | "l" | "tab" => move_to(st, r, c + 1),
        "pageup" => move_to(st, r - page, c),
        "pagedown" => move_to(st, r + page, c),
        "home" | "0" => move_to(st, r, 1),
        "end" | "$" => move_to(st, r, st.engine.last_col().max(1) as isize),
        "ctrl+home" => move_to(st, 1, 1),
        "ctrl+end" => move_to(st, st.engine.last_row().max(1) as isize, st.engine.last_col().max(1) as isize),
        "enter" | "f2" => start_edit(st, None),
        "ctrl+k" => ask_key_normal(st),
        "delete" | "backspace" => {
            if let Err(e) = st.engine.set(st.row, st.col, "") {
                err(st, e);
            } else {
                st.dirty = true;
            }
        }
        "ctrl+z" | "u" => {
            if st.engine.undo() {
                st.dirty = true;
                info(st, "undo");
            } else {
                info(st, "nothing to undo");
            }
        }
        "ctrl+y" | "ctrl+r" => {
            if st.engine.redo() {
                st.dirty = true;
                info(st, "redo");
            } else {
                info(st, "nothing to redo");
            }
        }
        "ctrl+c" => {
            st.clipboard = Some(st.engine.input(st.row, st.col));
            info(st, format!("copied {}", cell_name(st.row, st.col)));
        }
        "ctrl+v" => {
            if let Some(t) = st.clipboard.clone() {
                if let Err(e) = st.engine.set(st.row, st.col, &t) {
                    err(st, e);
                } else {
                    st.dirty = true;
                }
            }
        }
        "ctrl+s" => command(st, "w"),
        "ctrl+q" => {
            if st.dirty && !st.quit_armed {
                st.quit_armed = true;
                err(st, "unsaved changes: Ctrl+Q again to quit, Ctrl+S to save");
            } else {
                st.quit = true;
            }
        }
        ":" => {
            st.mode = Mode::Command;
            st.buf.clear();
            st.caret = 0;
        }
        "g" => {
            st.mode = Mode::Goto;
            st.buf.clear();
            st.caret = 0;
        }
        "?" => st.help = true,
        "[" => cycle_sheet(st, -1),
        "]" => cycle_sheet(st, 1),
        "<" | ">" => {
            let key = (st.engine.active_sheet(), st.col);
            let w = *st.widths.get(&key).unwrap_or(&DEFAULT_COL_W);
            let w = if k.key == ">" { (w + 2).min(80) } else { w.saturating_sub(2).max(3) };
            st.widths.insert(key, w);
        }
        _ => {
            if let (Some(ch), false, false) = (&k.char, k.ctrl, k.alt) {
                start_edit(st, Some(ch.clone()));
            } else if k.name == "space" {
                start_edit(st, Some(" ".into()));
            }
        }
    }
}

/// Ctrl+K (or [Ask]) on a selected cell: open the edit line ready for a question.
fn ask_key_normal(st: &mut State) {
    start_edit(st, Some("?".into()));
    info(st, "ask c0mpute: type a question, Enter sends it (Esc cancels)");
}

fn cycle_sheet(st: &mut State, d: isize) {
    let sheets = st.engine.sheets();
    if sheets.len() < 2 {
        return;
    }
    let cur = st.engine.active_sheet();
    let i = sheets.iter().position(|s| *s == cur).unwrap_or(0) as isize;
    let next = &sheets[((i + d).rem_euclid(sheets.len() as isize)) as usize];
    let _ = st.engine.set_active_sheet(next);
    st.row = 1;
    st.col = 1;
    st.top = 1;
    st.left = 1;
    info(st, format!("sheet {next}"));
}

fn command(st: &mut State, line: &str) {
    let line = line.trim();
    let (cmd, arg) = line.split_once(' ').map(|(a, b)| (a, b.trim())).unwrap_or((line, ""));
    let res: Result<String, String> = match cmd {
        "w" | "write" | "wq" | "x" => {
            if !arg.is_empty() {
                st.path = Some(PathBuf::from(arg));
            }
            match st.path.clone() {
                None => {
                    st.mode = Mode::Command;
                    st.buf = "w ".chars().collect();
                    st.caret = 2;
                    Err("no file name: type one after :w".into())
                }
                Some(p) => st.engine.save(&p).map(|_| {
                    st.dirty = false;
                    if cmd != "w" && cmd != "write" {
                        st.quit = true;
                    }
                    format!("saved {}", p.display())
                }),
            }
        }
        "q" | "quit" => {
            if st.dirty {
                Err("unsaved changes: :w to save, :q! to discard".into())
            } else {
                st.quit = true;
                Ok(String::new())
            }
        }
        "q!" => {
            st.quit = true;
            Ok(String::new())
        }
        "e" | "open" => {
            if arg.is_empty() {
                Err(":e needs a file".into())
            } else if st.dirty && !line.starts_with("e!") {
                Err("unsaved changes: save first, or :e! FILE".into())
            } else {
                let p = PathBuf::from(arg);
                st.engine.load(&p).map(|_| {
                    st.path = Some(p.clone());
                    st.dirty = false;
                    st.row = 1;
                    st.col = 1;
                    format!("opened {}", p.display())
                })
            }
        }
        "e!" => {
            st.dirty = false;
            command(st, &format!("e {arg}"));
            return;
        }
        "new" => {
            st.path = if arg.is_empty() { None } else { Some(PathBuf::from(arg)) };
            st.dirty = false;
            st.engine.new_book().map(|_| "new workbook".into())
        }
        "goto" | "go" => match parse_ref(arg) {
            Some((r, c)) => {
                st.row = r;
                st.col = c;
                Ok(String::new())
            }
            None => Err(format!("not a cell reference: {arg}")),
        },
        "sheet" => st.engine.set_active_sheet(arg).map(|_| {
            st.row = 1;
            st.col = 1;
            format!("sheet {arg}")
        }),
        "addsheet" => {
            let name = if arg.is_empty() { format!("Sheet{}", st.engine.sheets().len() + 1) } else { arg.to_string() };
            st.engine.add_sheet(&name).and_then(|_| st.engine.set_active_sheet(&name)).map(|_| {
                st.dirty = true;
                format!("added {name}")
            })
        }
        "delsheet" => {
            let name = if arg.is_empty() { st.engine.active_sheet() } else { arg.to_string() };
            st.engine.delete_sheet(&name).map(|_| {
                st.dirty = true;
                format!("deleted {name}")
            })
        }
        "rename" => {
            let cur = st.engine.active_sheet();
            st.engine.rename_sheet(&cur, arg).map(|_| {
                st.dirty = true;
                format!("renamed to {arg}")
            })
        }
        "ir" => st.engine.insert_rows(st.row, 1).map(|_| "row inserted".into()),
        "dr" => st.engine.delete_rows(st.row, 1).map(|_| "row deleted".into()),
        "ic" => st.engine.insert_cols(st.col, 1).map(|_| "column inserted".into()),
        "dc" => st.engine.delete_cols(st.col, 1).map(|_| "column deleted".into()),
        "recalc" => {
            st.engine.recalc();
            Ok("recalculated".into())
        }
        "help" | "h" => {
            st.help = true;
            Ok(String::new())
        }
        "" => Ok(String::new()),
        other => {
            if let Some((r, c)) = parse_ref(other) {
                st.row = r;
                st.col = c;
                Ok(String::new())
            } else {
                Err(format!("unknown command :{other}"))
            }
        }
    };
    if matches!(cmd, "ir" | "dr" | "ic" | "dc") && res.is_ok() {
        st.dirty = true;
    }
    match res {
        Ok(m) => info(st, m),
        Err(e) => err(st, e),
    }
}

/// Render one frame headlessly with the cursor at (row, col).
pub(crate) fn render_headless(
    engine: Engine,
    path: Option<PathBuf>,
    width: usize,
    height: usize,
    row: usize,
    col: usize,
) -> (hqtui::testing::RenderedScreen, Engine) {
    let mut st = new_state(engine, path, "? for help".into());
    st.row = row;
    st.col = col;
    for c in 1..=st.engine.last_col() {
        let w = (1..=st.engine.last_row()).map(|r| string_width(&st.engine.display(r, c))).max().unwrap_or(0);
        st.widths.insert((st.engine.active_sheet(), c), (w + 1).clamp(6, 28));
    }
    layout(&mut st, width, height);
    let snap = snapshot(&st);
    let screen = hqtui::testing::render_to_screen(width, height, "dark", move |ui| view(ui, snap));
    (screen, st.engine)
}

/// `sk33p snapshot [FILE] [--width W] [--height H] [--at REF] [--json]`: one frame, no terminal.
pub fn snapshot_cmd(args: &[String]) -> Result<(), String> {
    let (mut width, mut height, mut at, mut json, mut file) = (100usize, 24usize, "A1".to_string(), false, None);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--width" => width = it.next().and_then(|v| v.parse().ok()).ok_or("--width N")?,
            "--height" => height = it.next().and_then(|v| v.parse().ok()).ok_or("--height N")?,
            "--at" => at = it.next().ok_or("--at REF")?.clone(),
            "--json" => json = true,
            f => file = Some(PathBuf::from(f)),
        }
    }
    let mut engine = Engine::new()?;
    match &file {
        Some(f) => engine.load(f)?,
        None => crate::demo::fill(&mut engine)?,
    }
    let (row, col) = parse_ref(&at).ok_or(format!("bad cell reference {at}"))?;
    let shown = file.clone().or(Some(PathBuf::from("budget.xlsx")));
    let (screen, _engine) = render_headless(engine, shown, width, height, row, col);
    if json {
        let mut rows = vec![];
        for y in 0..height {
            let mut cells = vec![];
            for x in 0..width {
                let c = screen.cell(x, y);
                cells.push(serde_json::json!([c.char, c.fg.raw(), c.bg.raw(), c.attrs.bits()]));
            }
            rows.push(serde_json::Value::Array(cells));
        }
        println!("{}", serde_json::json!({"width": width, "height": height, "rows": rows}));
    } else {
        print!("{}", screen.ansi());
    }
    Ok(())
}

#[cfg(test)]
pub(crate) fn render_for_test(engine: Engine, width: usize, height: usize) -> (String, Engine) {
    let (screen, engine) = render_headless(engine, Some("demo.xlsx".into()), width, height, 3, 1);
    (screen.text(), engine)
}

/// Drive the TUI's Ask flow headlessly against `SK33P_API` (a test server).
#[cfg(test)]
pub(crate) fn ask_flow_for_test(engine: Engine) -> Engine {
    use hqtui::InputParser;
    let feed = |st: &mut State, raw: &str| {
        for ev in InputParser::new().parse(raw) {
            handle(st, ev);
        }
    };
    let wait = |st: &mut State| {
        let t = Instant::now();
        while st.asking.is_some() && t.elapsed().as_secs() < 10 {
            std::thread::sleep(std::time::Duration::from_millis(10));
            poll_ask(st);
        }
    };
    let mut st = new_state(engine, None, String::new());
    st.row = 3;
    st.col = 1;
    layout(&mut st, 100, 20);

    // `?question` + Enter asks instead of storing the text.
    // (`?` alone in READY opens help, so the question is typed in the edit line: Enter/F2 first)
    feed(&mut st, "?");
    assert!(st.help && st.mode == Mode::Normal);
    feed(&mut st, "q"); // any key closes help
    feed(&mut st, "\r");
    feed(&mut st, "?sum of A1:A2");
    feed(&mut st, "\r");
    assert!(st.asking.is_some(), "Enter on ?question starts an ask");
    assert!(st.mode == Mode::Edit);
    assert_eq!(snapshot(&st).mode_label, "ASK");
    feed(&mut st, "x"); // ignored while asking
    wait(&mut st);
    assert_eq!(st.buf.iter().collect::<String>(), "=SUM(A1:A2)");
    assert!(st.mode == Mode::Edit, "the answer waits in the edit line");
    assert_eq!(st.engine.input(3, 1), "", "nothing written before Enter");
    assert!(st.message.contains("Adds A1 and A2") && st.message.contains("→ 30"), "{}", st.message);
    let (screen, _) = {
        layout(&mut st, 100, 20);
        let snap = snapshot(&st);
        (hqtui::testing::render_to_screen(100, 20, "dark", move |ui| view(ui, snap)).text(), ())
    };
    assert!(screen.contains("[Ask]") && screen.contains("Ctrl+K ask"), "{screen}");
    feed(&mut st, "\r");
    assert_eq!(st.engine.input(3, 1), "=SUM(A1:A2)");
    assert_eq!(st.engine.display(3, 1), "30");
    assert!(st.mode == Mode::Normal);

    // Ctrl+K on a selected cell opens the edit line with `?`; Ctrl+K asks; Esc cancels.
    st.row = 4;
    feed(&mut st, "\x0b");
    assert!(st.mode == Mode::Edit);
    assert_eq!(st.buf.iter().collect::<String>(), "?");
    feed(&mut st, "double it");
    feed(&mut st, "\x0b");
    assert!(st.asking.is_some());
    // (a lone ESC byte is held by the parser for a possible sequence, so send the key itself)
    handle(&mut st, InputEvent::Key(KeyEvent { name: "escape".into(), ctrl: false, alt: false, shift: false, char: None, key: "escape".into(), raw: "\x1b".into() }));
    assert!(st.asking.is_none(), "Esc cancels");
    assert_eq!(st.buf.iter().collect::<String>(), "?double it");
    assert_eq!(st.message, "ask cancelled");

    // Clicking [Ask] asks too; a server error lands in the status line.
    st.buf = "?fail please".chars().collect();
    st.caret = st.buf.len();
    let click = MouseEvent { action: MouseAction::Press, button: MouseButton::Left, x: 100 - 3, y: 1, scroll: 0, ctrl: false, alt: false, shift: false };
    handle(&mut st, InputEvent::Mouse(click));
    assert!(st.asking.is_some(), "the [Ask] button asks");
    wait(&mut st);
    assert!(st.message_is_error && st.message.contains("daily limit reached") && st.message.contains("/key"), "{}", st.message);
    assert_eq!(st.buf.iter().collect::<String>(), "?fail please", "the question is kept after an error");
    assert_eq!(st.engine.input(4, 1), "");
    st.engine
}
