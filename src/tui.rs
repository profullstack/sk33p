//! The interactive grid, drawn with hqtui.
use crate::engine::{cell_name, col_name, parse_ref, Engine, Kind};
use crate::select::{Selection, Span, Summary};
use crate::table::{self, Cond};
use hqtui::prelude::*;
use hqtui::surface::{BoxOptions, TextOptions};
use hqtui::unicode::{fit, string_width};
use hqtui::{MouseAction, MouseButton};
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

const DEFAULT_COL_W: usize = 12;
const HELP: &[(&str, &str)] = &[
    ("arrows / hjkl", "move the cursor"),
    ("PgUp PgDn Home End", "page / row start and end"),
    ("Ctrl+Home", "go to A1"),
    ("Enter / F2 / double-click", "edit the cell (Enter again commits, moves down)"),
    ("type, or =", "replace the cell / start a formula"),
    ("Tab / Shift+Tab", "commit and move right / left"),
    ("Esc", "cancel the edit; in the grid, collapse the selection"),
    ("click / drag", "select a cell / a range"),
    ("Ctrl or Alt+click", "add another range (macOS: Cmd never reaches the app)"),
    ("Shift+click Shift+arrows", "extend the selection from the active cell"),
    ("click A B C / 1 2 3", "select whole columns / rows (drag for several)"),
    ("corner, Ctrl+A", "select the used range"),
    ("wheel / Shift+wheel", "scroll rows / columns"),
    ("Del", "clear the selected cells (one undo)"),
    ("Ctrl+C  Ctrl+V", "copy the selection (TSV, also to the system clipboard) / paste"),
    ("s  S  :sort B desc, C", "sort the selection or the table by the cursor column"),
    ("f  :filter C > 100", "AutoFilter on/off; filter rows (= != > >= < <= contains)"),
    (":filter off", "show every row again (filters never change data)"),
    ("Ctrl+K / [Ask]", "ask c0mpute for a formula from the edit line"),
    ("Enter, ?QUESTION, Enter", "same: a ?question is asked, never stored"),
    ("  answer", "lands in the edit line: Enter accepts, Esc drops"),
    ("Ctrl+Z  Ctrl+Y", "undo / redo"),
    ("[  ]", "previous / next sheet"),
    ("<  >", "narrow / widen the column"),
    ("g", "go to a cell"),
    ("Ctrl+S", "save"),
    (":w [FILE]", "save, optionally as .xlsx .sker .csv .tsv"),
    (":e FILE", "open a file"),
    (":sheet NAME", "switch sheet (:addsheet :delsheet :rename NEW)"),
    (":ir :dr :ic :dc", "insert / delete row or column at the cursor"),
    (":q  :q!  Ctrl+Q", "quit (:q! discards changes)"),
    ("Ctrl+C Ctrl+C", "quit (the first Ctrl+C copies; twice quits)"),
    (":", "command line at the bottom: w FILE, e FILE, q, sort, filter"),
    ("click the bottom bar", "the hints are buttons: help, cmd, ask, save, quit"),
];

/// Width of the " [Ask] " button at the right end of the formula bar.
const ASK_BTN: &str = " [Ask] ";
const ASK_HINT: &str = "Ctrl+K ask ";
/// Two presses on the same cell within this long are a double-click.
const DOUBLE_CLICK: Duration = Duration::from_millis(500);
/// The status-bar summary stops counting past this many cells.
const SUMMARY_CAP: usize = 200_000;

/// A question on its way to c0mpute. The answer lands in the edit line, never in a cell.
struct Pending {
    rx: Receiver<Result<crate::ask::Reply, String>>,
    started: Instant,
    /// The edit line as it was, restored when the ask is cancelled or fails.
    buf: Vec<char>,
}

/// The internal clipboard: each cell's input and where it was copied from, so a
/// pasted formula's relative references shift the way Excel's do.
struct Clip {
    cells: Vec<Vec<(String, usize, usize)>>,
}

/// An AutoFilter: the table (header row first) and the conditions. View only.
struct Filter {
    sheet: String,
    rect: table::Rect,
    conds: Vec<Cond>,
    hidden: HashSet<usize>,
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
    /// First help line shown (PgDn / PgUp page through the help).
    help_top: usize,
    clip: Option<Clip>,
    quit_armed: bool,
    /// Ctrl+C was just pressed (and copied): a second Ctrl+C quits.
    ctrl_c_armed: bool,
    quit: bool,
    // geometry from the last frame, for mouse hit testing and paging
    grid_y: usize,
    grid_rows: usize,
    row_header_w: usize,
    visible_cols: Vec<(usize, usize, usize)>, // (col, x, width)
    view_rows: Vec<usize>,
    width: usize,
    asking: Option<Pending>,
    sel: Selection,
    /// A left-button drag in progress, and what it selects.
    drag: Option<Span>,
    last_click: Option<(Instant, usize, usize)>,
    /// Engine undo steps per user action (a sort or a paste is many cells, one Ctrl+Z).
    undo_groups: Vec<usize>,
    redo_groups: Vec<usize>,
    filter: Option<Filter>,
    /// Keep the cursor (or `focus`) on screen; off after a wheel scroll.
    follow: bool,
    /// The cell to keep on screen instead of the cursor (the moving end of Shift+arrows).
    focus: Option<(usize, usize)>,
    /// OSC 52 clipboard writes waiting for the terminal.
    osc: Vec<String>,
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
    info: String,
    row: usize,
    col: usize,
    rows: Vec<usize>,
    row_header_w: usize,
    cols: Vec<(usize, usize, usize)>,
    cells: Vec<Vec<(String, Kind)>>,
    sel: Option<Selection>,
    /// The AutoFilter header row, its columns, and the filtered columns.
    filter_hdr: Option<(usize, usize, usize, Vec<usize>)>,
    help: bool,
    help_top: usize,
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
        if !st.osc.is_empty() {
            let mut out = std::io::stdout();
            for s in st.osc.drain(..) {
                let _ = out.write_all(s.as_bytes());
            }
            let _ = out.flush();
        }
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
        help_top: 0,
        clip: None,
        quit_armed: false,
        ctrl_c_armed: false,
        quit: false,
        grid_y: 3,
        grid_rows: 20,
        row_header_w: 5,
        visible_cols: vec![],
        view_rows: vec![],
        width: 80,
        asking: None,
        sel: Selection::new(1, 1),
        drag: None,
        last_click: None,
        undo_groups: vec![],
        redo_groups: vec![],
        filter: None,
        follow: true,
        focus: None,
        osc: vec![],
    }
}

fn col_w(st: &State, col: usize) -> usize {
    *st.widths.get(&(st.engine.active_sheet(), col)).unwrap_or(&DEFAULT_COL_W)
}

fn used(st: &State) -> (usize, usize) {
    (st.engine.last_row(), st.engine.last_col())
}

fn hidden(st: &State, r: usize) -> bool {
    st.filter.as_ref().is_some_and(|f| f.hidden.contains(&r))
}

/// Recompute the rows the filter hides (cheap: only filtered columns are read).
fn refresh_filter(st: &mut State) {
    let sheet = st.engine.active_sheet();
    let Some(f) = &st.filter else { return };
    if f.sheet != sheet {
        st.filter = None;
        return;
    }
    let (r0, _, r1, _) = f.rect;
    let keep: HashSet<usize> = if f.conds.is_empty() {
        (r0 + 1..=r1).collect()
    } else {
        table::matching_rows(r0 + 1, r1, &f.conds, |r, c| st.engine.display(r, c)).into_iter().collect()
    };
    let hide = (r0 + 1..=r1).filter(|r| !keep.contains(r)).collect();
    if let Some(f) = &mut st.filter {
        f.hidden = hide;
    }
}

/// The nearest row at or after `r` in direction `dir` (+1 / -1) that the filter shows.
fn visible_row(st: &State, r: usize, dir: isize) -> usize {
    let mut x = r.max(1);
    while hidden(st, x) {
        let next = x as isize + dir;
        if next < 1 {
            return visible_row(st, r, 1);
        }
        x = next as usize;
    }
    x
}

/// Keep the cursor on screen and work out which rows and columns fit.
fn layout(st: &mut State, width: usize, height: usize) {
    st.width = width;
    st.grid_y = 3; // title, formula bar, column header
    st.grid_rows = height.saturating_sub(st.grid_y + 1).max(1);
    refresh_filter(st);
    if hidden(st, st.row) {
        st.row = visible_row(st, st.row, 1);
    }
    let (frow, fcol) = st.focus.unwrap_or((st.row, st.col));
    if st.follow {
        if frow < st.top {
            st.top = frow;
        }
        // is `frow` within the first grid_rows shown rows from top?
        let mut n = 0;
        let mut r = st.top;
        while r < frow && n < st.grid_rows {
            if !hidden(st, r) {
                n += 1;
            }
            r += 1;
        }
        if n >= st.grid_rows {
            // walk back from frow to fill the screen
            let (mut r, mut count) = (frow, 1);
            while count < st.grid_rows && r > 1 {
                r -= 1;
                if !hidden(st, r) {
                    count += 1;
                }
            }
            st.top = r;
        }
    }
    st.top = visible_row(st, st.top.max(1), 1);
    st.view_rows.clear();
    let mut r = st.top;
    while st.view_rows.len() < st.grid_rows {
        if !hidden(st, r) {
            st.view_rows.push(r);
        }
        r += 1;
    }
    let last_shown = *st.view_rows.last().unwrap_or(&st.top);
    st.row_header_w = last_shown.to_string().len().max(3) + 1;
    if st.follow && fcol < st.left {
        st.left = fcol;
    }
    st.left = st.left.max(1);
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
        let fully = cols.iter().any(|&(c, x, w)| c == fcol && x + w <= width);
        if !st.follow || fully || st.left >= fcol {
            st.visible_cols = cols;
            break;
        }
        st.left += 1;
    }
}

/// `Sum=…  Avg=…  Count=…` for a selection of more than one cell.
fn summary(st: &State) -> String {
    if st.sel.is_single_cell() {
        return String::new();
    }
    let cells = st.sel.cells(used(st));
    let nums = cells
        .iter()
        .take(SUMMARY_CAP)
        .filter(|&&(r, c)| st.engine.kind(r, c) == Kind::Number)
        .filter_map(|&(r, c)| table::num(&st.engine.display(r, c)));
    Summary::of(nums).line()
}

fn filter_status(st: &State) -> String {
    let Some(f) = &st.filter else { return String::new() };
    let (r0, c0, r1, c1) = f.rect;
    let total = r1 - r0;
    if f.conds.is_empty() {
        return format!("AutoFilter {}:{}", cell_name(r0, c0), cell_name(r1, c1));
    }
    let what: Vec<String> = f.conds.iter().map(Cond::label).collect();
    format!("Filter: {} ({} of {} rows)", what.join(" and "), total - f.hidden.len(), total)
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
    let cells = st
        .view_rows
        .iter()
        .map(|&r| st.visible_cols.iter().map(|&(c, _, _)| (st.engine.display(r, c), st.engine.kind(r, c))).collect())
        .collect();
    let single = st.sel.is_single_cell();
    let info: Vec<String> = [filter_status(st), summary(st)].into_iter().filter(|s| !s.is_empty()).collect();
    Snapshot {
        title,
        sheets: st.engine.sheets(),
        active: st.engine.active_sheet(),
        cell: if single { cell_name(st.row, st.col) } else { st.sel.label() },
        bar,
        caret,
        mode_label,
        message,
        message_is_error: is_err,
        info: info.join("   "),
        row: st.row,
        col: st.col,
        rows: st.view_rows.clone(),
        row_header_w: st.row_header_w,
        cols: st.visible_cols.clone(),
        cells,
        sel: (!single).then(|| st.sel.clone()),
        filter_hdr: st.filter.as_ref().map(|f| (f.rect.0, f.rect.1, f.rect.3, f.conds.iter().map(|c| c.col).collect())),
        help: st.help,
        help_top: st.help_top,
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
        let sel_bg = t.selection.mix(t.background, 0.45);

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

        // Formula bar, with the name box showing the cell or the selection.
        let refw = 8.max(s.cell.len() + 2).min(26.max(width / 4));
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

        // Column headers (the corner selects the used range).
        let hdr = Style::new().with_bg(t.surface).with_fg(t.muted);
        surface.fill_rect(0, 2, width, 1, &hdr, ' '.into());
        let col_selected = |c: usize| s.sel.as_ref().is_some_and(|sel| sel.ranges.iter().any(|g| (g.cols().0..=g.cols().1).contains(&c)));
        let row_selected = |r: usize| {
            s.sel.as_ref().is_some_and(|sel| sel.ranges.iter().any(|g| g.span == Span::Cols || (g.rows().0..=g.rows().1).contains(&r)))
        };
        for &(c, x, w) in &s.cols {
            let on = c == s.col;
            let opts = if col_selected(c) {
                TextOptions::new().fg(t.foreground).bg(sel_bg).attrs(Attrs::BOLD)
            } else {
                TextOptions::new()
                    .fg(if on { t.accent } else { t.muted })
                    .bg(t.surface)
                    .attrs(if on { Attrs::BOLD } else { Attrs::NONE })
            };
            surface.text(x as isize, 2, &fit(&col_name(c), w, Align::Center), &opts);
        }

        // Rows.
        let grid_rows = height.saturating_sub(4);
        for (i, row_cells) in s.cells.iter().enumerate().take(grid_rows) {
            let y = 3 + i as isize;
            let r = s.rows[i];
            let on = r == s.row;
            let hdr_opts = if row_selected(r) {
                TextOptions::new().fg(t.foreground).bg(sel_bg).attrs(Attrs::BOLD)
            } else {
                TextOptions::new()
                    .fg(if on { t.accent } else { t.muted })
                    .bg(t.surface)
                    .attrs(if on { Attrs::BOLD } else { Attrs::NONE })
            };
            surface.text(0, y, &fit(&r.to_string(), s.row_header_w - 1, Align::Right), &hdr_opts);
            for (j, &(c, x, w)) in s.cols.iter().enumerate() {
                let (v, k) = &row_cells[j];
                let cursor = on && c == s.col;
                let selected = s.sel.as_ref().is_some_and(|sel| sel.contains(r, c));
                let align = match k {
                    Kind::Number => Align::Right,
                    Kind::Bool | Kind::Error => Align::Center,
                    _ => Align::Left,
                };
                let fg = match k {
                    Kind::Error => t.danger,
                    Kind::Bool => t.warning,
                    _ => t.foreground,
                };
                let opts = if cursor {
                    TextOptions::new().fg(t.selection_text).bg(t.selection).attrs(Attrs::BOLD)
                } else if selected {
                    TextOptions::new().fg(fg).bg(sel_bg)
                } else if on || c == s.col {
                    TextOptions::new().fg(fg).bg(t.surface)
                } else {
                    TextOptions::new().fg(fg)
                };
                let shown = if string_width(v) > w && matches!(k, Kind::Number) { "#".repeat(w) } else { fit(v, w, align) };
                surface.text(x as isize, y, &shown, &TextOptions { ellipsis: Some(false), ..opts.clone() });
                // AutoFilter button on the header row
                if let Some((hr, c0, c1, ref filtered)) = s.filter_hdr {
                    if r == hr && (c0..=c1).contains(&c) && w >= 2 {
                        let active = filtered.contains(&c);
                        let mark = TextOptions::new().fg(if active { t.warning } else { t.accent }).bg(opts.bg.unwrap_or(t.background));
                        surface.text((x + w - 1) as isize, y, if active { "▼" } else { "▾" }, &mark);
                    }
                }
                if x + w < width {
                    surface.text((x + w) as isize, y, "│", &TextOptions::new().fg(t.border));
                }
            }
        }

        // Status line: mode, message, filter + selection summary, key hints.
        let sy = height as isize - 1;
        let st = Style::new().with_bg(t.surface);
        surface.fill_rect(0, sy, width, 1, &st, ' '.into());
        let mx = surface.text(0, sy, &format!(" {} ", s.mode_label), &TextOptions::new().fg(t.background).bg(t.primary).attrs(Attrs::BOLD));
        let hint = hints(s.mode_label == "CMD", !s.info.is_empty());
        let hint_x = width.saturating_sub(hint.len());
        surface.text(hint_x as isize, sy, hint, &TextOptions::new().fg(t.muted).bg(t.surface));
        let mut msg_room = hint_x.saturating_sub(mx + 2);
        if !s.info.is_empty() {
            let iw = string_width(&s.info).min(hint_x.saturating_sub(mx + 4));
            let ix = hint_x.saturating_sub(iw + 2);
            surface.text(ix as isize, sy, &s.info, &TextOptions::new().fg(t.info).bg(t.surface).max_width(iw));
            msg_room = ix.saturating_sub(mx + 2);
        }
        let mfg = if s.message_is_error { t.danger } else { t.foreground };
        surface.text(mx as isize + 1, sy, &s.message, &TextOptions::new().fg(mfg).bg(t.surface).max_width(msg_room));

        if s.help {
            let w = 92.min(width.saturating_sub(4));
            let h = (HELP.len() + 4).min(height.saturating_sub(2));
            let bx = ((width - w) / 2) as isize;
            let by = ((height - h) / 2) as isize;
            let fits = h >= HELP.len() + 2;
            let footer = if fits { " any key closes " } else { " PgDn more · PgUp back · any other key closes " };
            let inner = surface.sub(bx, by, w, h).draw_box(&BoxOptions::new().title(" sk33p keys ").footer(footer).bg(t.surface));
            let top = if fits { 0 } else { s.help_top.min(HELP.len().saturating_sub(inner.height())) };
            for (i, (k, d)) in HELP.iter().skip(top).enumerate().take(inner.height()) {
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

/// Move the cursor, stepping over rows the filter hides.
fn move_to(st: &mut State, row: isize, col: isize) {
    let dir = if row < st.row as isize { -1 } else { 1 };
    st.row = visible_row(st, row.max(1) as usize, dir);
    st.col = col.max(1) as usize;
}

/// Record `n` engine edits as one user action (one Ctrl+Z).
fn record(st: &mut State, n: usize) {
    if n > 0 {
        st.undo_groups.push(n);
        st.redo_groups.clear();
        st.dirty = true;
    }
}

/// Write cells as one undo step, skipping cells that already hold the text.
fn set_cells(st: &mut State, cells: &[(usize, usize, String)]) -> Result<usize, String> {
    let mut n = 0;
    let mut res = Ok(());
    for (r, c, text) in cells {
        if st.engine.input(*r, *c) == *text {
            continue;
        }
        match st.engine.set(*r, *c, text) {
            Ok(()) => n += 1,
            Err(e) => {
                res = Err(e);
                break;
            }
        }
    }
    record(st, n);
    res.map(|_| n)
}

fn undo(st: &mut State) {
    let n = st.undo_groups.pop().unwrap_or(1);
    let done = (0..n).take_while(|_| st.engine.undo()).count();
    if done > 0 {
        st.redo_groups.push(done);
        st.dirty = true;
        info(st, if done > 1 { format!("undo ({done} cells)") } else { "undo".into() });
    } else {
        info(st, "nothing to undo");
    }
}

fn redo(st: &mut State) {
    let n = st.redo_groups.pop().unwrap_or(1);
    let done = (0..n).take_while(|_| st.engine.redo()).count();
    if done > 0 {
        st.undo_groups.push(done);
        st.dirty = true;
        info(st, if done > 1 { format!("redo ({done} cells)") } else { "redo".into() });
    } else {
        info(st, "nothing to redo");
    }
}

/// A fresh workbook or sheet: the old selection, filter and undo groups no longer apply.
fn reset_view(st: &mut State) {
    st.row = 1;
    st.col = 1;
    st.top = 1;
    st.left = 1;
    st.sel.select(1, 1);
    st.filter = None;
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
    match set_cells(st, &[(st.row, st.col, text)]) {
        Ok(_) => {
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
        InputEvent::Key(k) => {
            let before = (st.row, st.col, st.engine.active_sheet());
            st.follow = true;
            st.last_click = None;
            let extending = matches!(k.key.as_str(), "shift+up" | "shift+down" | "shift+left" | "shift+right");
            if !extending {
                st.focus = None;
            }
            key(st, &k);
            // moving the cursor with a key collapses the selection onto it
            if (st.row, st.col) != (before.0, before.1) || st.engine.active_sheet() != before.2 {
                st.sel.select(st.row, st.col);
                st.focus = None;
            }
        }
        InputEvent::Paste(p) => paste(st, &p.text),
        InputEvent::Mouse(m) => mouse(st, &m),
        _ => {}
    }
}

/// The column under screen x: (col, x, width). The separator counts as its column.
fn hit_col(st: &State, x: usize) -> Option<(usize, usize, usize)> {
    st.visible_cols.iter().find(|&&(_, x0, w)| x >= x0 && x <= x0 + w).copied()
}

fn hit_row(st: &State, y: usize) -> Option<usize> {
    y.checked_sub(st.grid_y).and_then(|i| st.view_rows.get(i).copied())
}

/// Where a drag at (x, y) points, one step past the edge when it leaves the grid
/// (the layout then scrolls to keep it in view).
fn drag_cell(st: &State, x: usize, y: usize) -> (usize, usize) {
    let r = match hit_row(st, y) {
        Some(r) => r,
        None if y < st.grid_y => {
            let first = *st.view_rows.first().unwrap_or(&1);
            if first > 1 {
                visible_row(st, first - 1, -1)
            } else {
                1
            }
        }
        None => visible_row(st, st.view_rows.last().copied().unwrap_or(1) + 1, 1),
    };
    let c = match hit_col(st, x) {
        Some((c, _, _)) => c,
        None if x < st.row_header_w => st.visible_cols.first().map(|v| v.0).unwrap_or(1).saturating_sub(1).max(1),
        None => st.visible_cols.last().map(|v| v.0 + 1).unwrap_or(1),
    };
    (r, c)
}

/// Key hints at the right of the status bar. Each `key word` pair is also a
/// click target (see `hint_click`), so the way out is always on screen.
fn hints(command: bool, has_info: bool) -> &'static str {
    if command {
        "Enter run  Esc cancel  w FILE save as  q quit  e FILE open "
    } else if has_info {
        "? help  : cmd  ^Q quit "
    } else {
        "? help  : cmd  ^K ask  ^S save  ^Q quit "
    }
}

/// Quit, or ask first when there are unsaved changes (Ctrl+Q, Ctrl+C twice, a click).
fn quit_request(st: &mut State) {
    if st.dirty && !st.quit_armed {
        st.quit_armed = true;
        err(st, "unsaved changes: Ctrl+Q again to quit without saving, Ctrl+S to save");
    } else {
        st.quit = true;
    }
}

/// A click on the status-bar hints runs that hint.
fn hint_click(st: &mut State, x: usize) -> bool {
    let has_info = !filter_status(st).is_empty() || !summary(st).is_empty();
    let hint = hints(st.mode == Mode::Command, has_info);
    let x0 = st.width.saturating_sub(hint.len());
    if x < x0 {
        return false;
    }
    let off = x - x0;
    // Hints are separated by two spaces; find the one under the click.
    let mut start = 0;
    for item in hint.trim_end().split("  ") {
        let end = start + item.len();
        if off >= start && off < end {
            match item {
                "? help" => st.help = true,
                ": cmd" => {
                    st.mode = Mode::Command;
                    st.buf.clear();
                    st.caret = 0;
                }
                "^K ask" => ask_key_normal(st),
                "^S save" => command(st, "w"),
                "^Q quit" | "q quit" => {
                    st.mode = Mode::Normal;
                    quit_request(st);
                }
                "Esc cancel" => {
                    st.mode = Mode::Normal;
                    info(st, "");
                }
                "Enter run" => {
                    let line: String = st.buf.iter().collect();
                    st.mode = Mode::Normal;
                    command(st, &line);
                }
                "w FILE save as" => {
                    st.buf = "w ".chars().collect();
                    st.caret = 2;
                }
                "e FILE open" => {
                    st.buf = "e ".chars().collect();
                    st.caret = 2;
                }
                _ => {}
            }
            return true;
        }
        start = end + 2;
    }
    false
}

fn mouse(st: &mut State, m: &MouseEvent) {
    // Status-bar hints (bottom line) are buttons.
    if m.action == MouseAction::Press && m.button == MouseButton::Left && m.y == st.grid_y + st.grid_rows && hint_click(st, m.x) {
        return;
    }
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
    match m.action {
        MouseAction::Scroll => {
            // scroll the view; the cursor and selection stay where they are
            st.follow = false;
            if m.shift {
                st.left = (st.left as isize + m.scroll as isize).max(1) as usize;
            } else {
                for _ in 0..3 {
                    st.top = if m.scroll > 0 {
                        visible_row(st, st.top + 1, 1)
                    } else if st.top > 1 {
                        visible_row(st, st.top - 1, -1)
                    } else {
                        1
                    };
                }
            }
        }
        MouseAction::Release => st.drag = None,
        MouseAction::Drag if m.button == MouseButton::Left => {
            let Some(span) = st.drag else { return };
            let (r, c) = drag_cell(st, m.x, m.y);
            let anchor = st.sel.current().anchor;
            let (r, c) = match span {
                Span::Cells => (r, c),
                Span::Cols => (anchor.0, c),
                Span::Rows => (r, anchor.1),
            };
            st.sel.extend_to(r, c);
            st.follow = true;
            st.focus = Some((r, c));
        }
        MouseAction::Press if m.button == MouseButton::Left => press(st, m),
        _ => {}
    }
}

/// Left press: Ctrl/Alt add a range, Shift extends the current one, plain selects.
fn press(st: &mut State, m: &MouseEvent) {
    let add = m.ctrl || m.alt;
    let extend = m.shift && !add;
    let hdr_y = st.grid_y - 1;
    st.focus = None;
    st.follow = true;
    // the corner: the used range
    if m.y == hdr_y && m.x < st.row_header_w {
        let u = used(st);
        st.sel.select_all(u);
        st.drag = None;
        return;
    }
    // a column letter
    if m.y == hdr_y {
        let Some((c, _, _)) = hit_col(st, m.x) else { return };
        let r = st.view_rows.first().copied().unwrap_or(st.top);
        span_press(st, Span::Cols, r, c, add, extend);
        return;
    }
    if m.y < st.grid_y {
        return;
    }
    let Some(r) = hit_row(st, m.y) else { return };
    // a row number
    if m.x < st.row_header_w {
        let c = st.visible_cols.first().map(|v| v.0).unwrap_or(st.left);
        span_press(st, Span::Rows, r, c, add, extend);
        return;
    }
    let Some((c, x0, w)) = hit_col(st, m.x) else { return };
    // the AutoFilter ▾ on the header row opens a prefilled :filter prompt
    if let Some(f) = &st.filter {
        if r == f.rect.0 && (f.rect.1..=f.rect.3).contains(&c) && w >= 2 && m.x == x0 + w - 1 && !add && !extend {
            let line = format!("filter {} ", col_name(c));
            st.mode = Mode::Command;
            st.buf = line.chars().collect();
            st.caret = st.buf.len();
            return;
        }
    }
    if extend {
        st.sel.extend_to(r, c);
        st.drag = Some(st.sel.current().span);
        return;
    }
    if add {
        st.sel.add(Span::Cells, r, c);
        st.row = r;
        st.col = c;
        st.drag = Some(Span::Cells);
        return;
    }
    let now = Instant::now();
    let double = st.last_click.is_some_and(|(t, lr, lc)| (lr, lc) == (r, c) && now.duration_since(t) <= DOUBLE_CLICK);
    st.row = r;
    st.col = c;
    st.sel.select(r, c);
    if double {
        st.last_click = None;
        st.drag = None;
        start_edit(st, None);
        return;
    }
    st.last_click = Some((now, r, c));
    st.drag = Some(Span::Cells);
}

fn span_press(st: &mut State, span: Span, r: usize, c: usize, add: bool, extend: bool) {
    let cur = *st.sel.current();
    if extend && cur.span == span {
        match span {
            Span::Cols => st.sel.extend_to(cur.anchor.0, c),
            _ => st.sel.extend_to(r, cur.anchor.1),
        }
    } else {
        if add {
            st.sel.add(span, r, c);
        } else {
            st.sel.select_span(span, r, c);
        }
        st.row = r;
        st.col = c;
    }
    st.drag = Some(span);
}

/// Terminal paste: tab/comma separated lines fill a block from the cursor (one undo step).
fn paste(st: &mut State, text: &str) {
    if st.mode != Mode::Normal {
        for c in text.chars().filter(|c| *c != '\n' && *c != '\r') {
            st.buf.insert(st.caret, c);
            st.caret += 1;
        }
        return;
    }
    let grid = table::parse_tsv(text);
    let cells: Vec<(usize, usize, String)> = grid
        .iter()
        .enumerate()
        .flat_map(|(i, row)| row.iter().enumerate().map(move |(j, v)| (i, j, v.clone())))
        .map(|(i, j, v)| (st.row + i, st.col + j, v))
        .collect();
    let res = set_cells(st, &cells);
    select_block(st, grid.len(), grid.iter().map(Vec::len).max().unwrap_or(1));
    match res {
        Ok(_) => info(st, format!("pasted {} cells", cells.len())),
        Err(e) => err(st, e),
    }
}

/// Select `h` x `w` cells from the cursor (after a paste).
fn select_block(st: &mut State, h: usize, w: usize) {
    st.sel.select(st.row, st.col);
    st.sel.extend_to(st.row + h.max(1) - 1, st.col + w.max(1) - 1);
}

/// Ctrl+C: the selection as TSV, to the system clipboard (OSC 52) and the internal one.
fn copy(st: &mut State) {
    let u = used(st);
    let mut rects: Vec<table::Rect> = st.sel.ranges.iter().map(|g| g.rect(u)).collect();
    let grid: Vec<Vec<(usize, usize)>> = if rects.iter().all(|r| (r.0, r.2) == (rects[0].0, rects[0].2)) {
        // ranges side by side (or just one): their columns, left to right
        rects.sort_by_key(|r| r.1);
        (rects[0].0..=rects[0].2).map(|row| rects.iter().flat_map(|g| (g.1..=g.3).map(move |c| (row, c))).collect()).collect()
    } else if rects.iter().all(|r| (r.1, r.3) == (rects[0].1, rects[0].3)) {
        rects.sort_by_key(|r| r.0);
        rects.iter().flat_map(|g| (g.0..=g.2).map(move |row| (g.1..=g.3).map(|c| (row, c)).collect())).collect()
    } else {
        err(st, "can't copy ranges that share neither rows nor columns");
        return;
    };
    let shown: Vec<Vec<String>> = grid.iter().map(|row| row.iter().map(|&(r, c)| st.engine.display(r, c)).collect()).collect();
    let tsv = table::to_tsv(&shown);
    st.osc.push(table::osc52(&tsv));
    st.clip = Some(Clip { cells: grid.iter().map(|row| row.iter().map(|&(r, c)| (st.engine.input(r, c), r, c)).collect()).collect() });
    let (h, w) = (grid.len(), grid.first().map(Vec::len).unwrap_or(0));
    info(st, format!("copied {} ({h}x{w}) as TSV", st.sel.label()));
}

/// Ctrl+V: the internal clipboard at the cursor; formulas shift like Excel's.
fn paste_clip(st: &mut State) {
    let Some(clip) = &st.clip else {
        info(st, "nothing copied yet (your terminal's paste works too)");
        return;
    };
    let (r0, c0) = (st.row, st.col);
    let cells: Vec<(usize, usize, String)> = clip
        .cells
        .iter()
        .enumerate()
        .flat_map(|(i, row)| {
            row.iter().enumerate().map(move |(j, (text, sr, sc))| {
                let (dr, dc) = (r0 + i, c0 + j);
                let text = if text.starts_with('=') { table::shift_refs(text, dr as isize - *sr as isize, dc as isize - *sc as isize) } else { text.clone() };
                (dr, dc, text)
            })
        })
        .collect();
    let (h, w) = (clip.cells.len(), clip.cells.first().map(Vec::len).unwrap_or(1));
    let res = set_cells(st, &cells);
    select_block(st, h, w);
    match res {
        Ok(_) => info(st, format!("pasted {h}x{w} at {}", cell_name(r0, c0))),
        Err(e) => err(st, e),
    }
}

/// Del: clear every selected cell (one undo step).
fn clear_selection(st: &mut State) {
    let cells: Vec<(usize, usize, String)> = st.sel.cells(used(st)).into_iter().map(|(r, c)| (r, c, String::new())).collect();
    match set_cells(st, &cells) {
        Ok(n) if cells.len() > 1 => info(st, format!("cleared {n} cells")),
        Ok(_) => {}
        Err(e) => err(st, e),
    }
}

/// The table around the cursor (Excel's current region), or None on an empty island.
fn region_at_cursor(st: &State) -> Option<table::Rect> {
    let e = &st.engine;
    let rect = table::data_region(st.row, st.col, used(st), |r, c| e.kind(r, c) != Kind::Empty);
    let lone_empty = rect.0 == rect.2 && rect.1 == rect.3 && e.kind(st.row, st.col) == Kind::Empty;
    (!lone_empty).then_some(rect)
}

/// What a sort or filter works on: the selected range, else the AutoFilter table
/// under the cursor, else the table around the cursor.
fn target(st: &State, what: &str) -> Result<(table::Rect, Option<bool>), String> {
    if st.sel.ranges.len() > 1 {
        return Err(format!("{what} works on one range: Esc, then select one"));
    }
    if !st.sel.is_single_cell() {
        return Ok((st.sel.current().rect(used(st)), None));
    }
    if let Some(f) = &st.filter {
        let (r0, c0, r1, c1) = f.rect;
        if (r0..=r1).contains(&st.row) && (c0..=c1).contains(&st.col) {
            return Ok((f.rect, Some(true)));
        }
    }
    region_at_cursor(st).map(|r| (r, None)).ok_or(format!("nothing to {what} here: put the cursor in a table"))
}

/// `s` / `S` / `:sort SPEC`.
fn sort(st: &mut State, spec: &str) -> Result<String, String> {
    let (rect, implied_header) = target(st, "sort")?;
    let (r0, c0, r1, c1) = rect;
    let default_col = if (c0..=c1).contains(&st.col) { st.col } else { c0 };
    let (keys, header) = table::parse_sort_spec(spec, default_col)?;
    let res = table::sort_range(&mut st.engine, rect, &keys, header.or(implied_header));
    let done = res?;
    record(st, done.writes);
    let by: Vec<String> = keys.iter().map(|k| format!("{} {}", col_name(k.col), if k.desc { "descending" } else { "ascending" })).collect();
    let (d0, _, _, _) = done.rect;
    let head = if done.header { format!(", header row {r0} kept") } else { String::new() };
    Ok(format!("sorted {}:{} by {}{head}", cell_name(d0, c0), cell_name(r1, c1), by.join(", ")))
}

/// `f`: AutoFilter on the table under the cursor, or off.
fn toggle_filter(st: &mut State) {
    if st.filter.take().is_some() {
        info(st, "filter off: every row shown");
        return;
    }
    match target(st, "filter") {
        Ok((rect, _)) => {
            st.filter = Some(Filter { sheet: st.engine.active_sheet(), rect, conds: vec![], hidden: HashSet::new() });
            let (r0, c0, r1, c1) = rect;
            info(st, format!("AutoFilter on {}:{}: click a ▾ or :filter C > 100", cell_name(r0, c0), cell_name(r1, c1)));
        }
        Err(e) => err(st, e),
    }
}

/// `:filter C > 100`, `:filter A contains widget`, `:filter C off`, `:filter off`.
fn filter_cmd(st: &mut State, arg: &str) -> Result<String, String> {
    let words: Vec<&str> = arg.split_whitespace().collect();
    match words.as_slice() {
        [] => {
            let s = filter_status(st);
            return Ok(if s.is_empty() { "usage: :filter C > 100 | :filter A contains x | :filter off".into() } else { s });
        }
        ["off"] | ["clear"] => {
            st.filter = None;
            return Ok("filter off: every row shown".into());
        }
        [c, "off"] => {
            let col = table::parse_col(c).ok_or(format!("not a column: {c}"))?;
            if let Some(f) = &mut st.filter {
                f.conds.retain(|x| x.col != col);
            }
            refresh_filter(st);
            return Ok(filter_status(st));
        }
        _ => {}
    }
    let cond = table::parse_cond(arg)?;
    let rect = match &st.filter {
        Some(f) => f.rect,
        None => target(st, "filter")?.0,
    };
    let (r0, c0, r1, c1) = rect;
    if !(c0..=c1).contains(&cond.col) {
        return Err(format!("column {} is outside the table {}:{}", col_name(cond.col), cell_name(r0, c0), cell_name(r1, c1)));
    }
    let sheet = st.engine.active_sheet();
    st.filter.get_or_insert_with(|| Filter { sheet, rect, conds: vec![], hidden: HashSet::new() }).conds.push(cond);
    refresh_filter(st);
    if hidden(st, st.row) {
        move_to(st, st.row as isize, st.col as isize);
    }
    Ok(filter_status(st))
}

fn key(st: &mut State, k: &KeyEvent) {
    if st.help {
        match k.key.as_str() {
            "pagedown" | "down" | "j" | "space" => st.help_top = (st.help_top + st.grid_rows.saturating_sub(4).max(1)).min(HELP.len().saturating_sub(1)),
            "pageup" | "up" | "k" => st.help_top = st.help_top.saturating_sub(st.grid_rows.saturating_sub(4).max(1)),
            _ => {
                st.help = false;
                st.help_top = 0;
            }
        }
        return;
    }
    if k.key != "ctrl+q" && k.key != "ctrl+c" {
        st.quit_armed = false;
    }
    if k.key != "ctrl+c" {
        st.ctrl_c_armed = false;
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
            "escape" | "ctrl+c" => {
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
            "escape" | "ctrl+c" => {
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
        "shift+up" | "shift+down" | "shift+left" | "shift+right" => {
            let (dr, dc) = match k.name.as_str() {
                "up" => (-1, 0),
                "down" => (1, 0),
                "left" => (0, -1),
                _ => (0, 1),
            };
            let (er, ec) = st.sel.current().extent;
            let nr = if dr == 0 { er } else { visible_row(st, (er as isize + dr).max(1) as usize, dr) };
            let nc = (ec as isize + dc).max(1) as usize;
            st.sel.extend_to(nr, nc);
            st.focus = Some((nr, nc));
        }
        "ctrl+a" => {
            let u = used(st);
            st.sel.select_all(u);
        }
        "escape" => {
            st.sel.select(st.row, st.col);
            st.drag = None;
            info(st, "Ctrl+Q or :q quits   : runs a command (:w file.xlsx saves as)   ? shows every key");
        }
        "enter" | "f2" => start_edit(st, None),
        "ctrl+k" => ask_key_normal(st),
        "delete" | "backspace" => clear_selection(st),
        "ctrl+z" | "u" => undo(st),
        "ctrl+y" | "ctrl+r" => redo(st),
        "ctrl+c" => {
            if st.ctrl_c_armed {
                st.ctrl_c_armed = false;
                quit_request(st);
            } else {
                copy(st);
                st.ctrl_c_armed = true;
                let m = format!("{}   Ctrl+C again to quit", st.message);
                info(st, m);
            }
        }
        "ctrl+v" => paste_clip(st),
        "s" | "S" => {
            let spec = if k.key == "S" { "desc" } else { "" };
            match sort(st, spec) {
                Ok(m) => info(st, m),
                Err(e) => err(st, e),
            }
        }
        "f" => toggle_filter(st),
        "ctrl+s" => command(st, "w"),
        "ctrl+q" => quit_request(st),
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
    reset_view(st);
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
                    st.undo_groups.clear();
                    st.redo_groups.clear();
                    reset_view(st);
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
            st.undo_groups.clear();
            st.redo_groups.clear();
            reset_view(st);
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
            reset_view(st);
            format!("sheet {arg}")
        }),
        "addsheet" => {
            let name = if arg.is_empty() { format!("Sheet{}", st.engine.sheets().len() + 1) } else { arg.to_string() };
            st.engine.add_sheet(&name).and_then(|_| st.engine.set_active_sheet(&name)).map(|_| {
                record(st, 1);
                reset_view(st);
                format!("added {name}")
            })
        }
        "delsheet" => {
            let name = if arg.is_empty() { st.engine.active_sheet() } else { arg.to_string() };
            st.engine.delete_sheet(&name).map(|_| {
                record(st, 1);
                reset_view(st);
                format!("deleted {name}")
            })
        }
        "rename" => {
            let cur = st.engine.active_sheet();
            st.engine.rename_sheet(&cur, arg).map(|_| {
                record(st, 1);
                format!("renamed to {arg}")
            })
        }
        "ir" => st.engine.insert_rows(st.row, 1).map(|_| "row inserted".into()),
        "dr" => st.engine.delete_rows(st.row, 1).map(|_| "row deleted".into()),
        "ic" => st.engine.insert_cols(st.col, 1).map(|_| "column inserted".into()),
        "dc" => st.engine.delete_cols(st.col, 1).map(|_| "column deleted".into()),
        "sort" => sort(st, arg),
        "filter" => filter_cmd(st, arg),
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
        record(st, 1);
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

/// Drive selection, sort, filter and the clipboard headlessly through the real
/// input parser (SGR mouse reports and key bytes, as a terminal sends them).
#[cfg(test)]
/// Getting out and finding the command line: Ctrl+C twice, Esc hint, clickable hints.
pub(crate) fn quit_flow_for_test(engine: Engine) -> Engine {
    let (w, h) = (100, 20);
    let key = |name: &str, ctrl: bool| {
        let k = if ctrl { format!("ctrl+{name}") } else { name.to_string() };
        InputEvent::Key(KeyEvent { name: name.into(), ctrl, alt: false, shift: false, char: None, key: k, raw: String::new() })
    };
    let mut st = new_state(engine, None, String::new());
    layout(&mut st, w, h);

    // Ctrl+C copies and says how to quit; another key disarms; Ctrl+C twice quits.
    handle(&mut st, key("c", true));
    assert!(!st.quit && st.message.contains("Ctrl+C again to quit"), "{}", st.message);
    handle(&mut st, key("down", false));
    handle(&mut st, key("c", true));
    assert!(!st.quit, "a key in between disarms the second Ctrl+C");
    handle(&mut st, key("c", true));
    assert!(st.quit, "Ctrl+C twice quits a clean sheet");

    // Ctrl+C cancels an edit instead of copying.
    st.quit = false;
    handle(&mut st, key("enter", false));
    assert!(st.mode == Mode::Edit);
    handle(&mut st, key("c", true));
    assert!(st.mode == Mode::Normal && !st.quit);

    // Esc in the grid tells you how to quit and where commands go.
    handle(&mut st, key("escape", false));
    assert!(st.message.contains(":q") && st.message.contains(":w"), "{}", st.message);

    // The bottom-bar hints are buttons: ": cmd" opens the command line, "q quit" quits.
    let bar_y = st.grid_y + st.grid_rows;
    let hint = hints(false, false);
    let at = |word: &str| st.width - hint.len() + hint.find(word).unwrap() + 1;
    let click = |x: usize| InputEvent::Mouse(MouseEvent { action: MouseAction::Press, button: MouseButton::Left, x, y: bar_y, scroll: 0, ctrl: false, alt: false, shift: false });
    let cmd_x = at(": cmd");
    handle(&mut st, click(cmd_x));
    assert!(st.mode == Mode::Command, "clicking `: cmd` opens the command line");
    let chint = hints(true, false);
    let wx = st.width - chint.len() + chint.find("w FILE").unwrap() + 1;
    handle(&mut st, click(wx));
    assert_eq!(st.buf.iter().collect::<String>(), "w ", "clicking `w FILE save as` starts the command");
    handle(&mut st, key("escape", false));

    // Unsaved changes: the first quit asks, the second quits.
    st.engine.set(1, 1, "42").unwrap();
    st.dirty = true;
    st.quit = false;
    let qx = st.width - hint.len() + hint.find("^Q quit").unwrap() + 1;
    handle(&mut st, click(qx));
    assert!(!st.quit && st.message.contains("unsaved"), "{}", st.message);
    handle(&mut st, key("q", true));
    assert!(st.quit, "second Ctrl+Q quits");
    st.engine
}

#[cfg(test)]
pub(crate) fn mouse_flow_for_test(mut engine: Engine) -> Engine {
    use hqtui::InputParser;
    // item / qty / price / total, with row-local formulas in D
    let rows = [["item", "qty", "price", ""], ["widget", "4", "12.5", ""], ["gadget", "2", "40", ""], ["gizmo", "10", "3", ""], ["doohickey", "1", "150", ""]];
    for (i, row) in rows.iter().enumerate() {
        for (j, v) in row.iter().enumerate() {
            engine.set(i + 1, j + 1, v).unwrap();
        }
    }
    engine.set(1, 4, "total").unwrap();
    for r in 2..=5 {
        engine.set(r, 4, &format!("=B{r}*C{r}")).unwrap();
    }
    let (w, h) = (100, 20);
    let mut st = new_state(engine, None, String::new());
    layout(&mut st, w, h);
    let feed = |st: &mut State, raw: &str| {
        for ev in InputParser::new().parse(raw) {
            handle(st, ev);
        }
        layout(st, w, h);
    };
    let esc = |st: &mut State| {
        handle(st, InputEvent::Key(KeyEvent { name: "escape".into(), ctrl: false, alt: false, shift: false, char: None, key: "escape".into(), raw: "\x1b".into() }));
        layout(st, w, h);
    };
    // screen position (0-based) of a cell's first character
    let at = |st: &State, r: usize, c: usize| -> (usize, usize) {
        let x = st.visible_cols.iter().find(|v| v.0 == c).unwrap().1;
        let y = st.grid_y + st.view_rows.iter().position(|&v| v == r).unwrap();
        (x, y)
    };
    let sgr = |code: u32, (x, y): (usize, usize), press: bool| format!("\x1b[<{code};{};{}{}", x + 1, y + 1, if press { 'M' } else { 'm' });
    let click = |st: &mut State, code: u32, xy: (usize, usize)| {
        let raw = sgr(code, xy, true) + &sgr(code & !32, xy, false);
        feed(st, &raw);
    };
    let screen = |st: &mut State| {
        layout(st, w, h);
        let snap = snapshot(st);
        hqtui::testing::render_to_screen(w, h, "dark", move |ui| view(ui, snap))
    };
    let label = |st: &State| st.sel.label();

    // press B2, drag to C4, release
    let b2 = at(&st, 2, 2);
    let c4 = at(&st, 4, 3);
    feed(&mut st, &(sgr(0, b2, true) + &sgr(32, c4, true) + &sgr(0, c4, false)));
    assert_eq!(label(&st), "B2:C4");
    assert_eq!((st.row, st.col), (2, 2), "the active cell stays at the anchor");
    assert!(st.drag.is_none());
    let scr = screen(&mut st);
    let text = scr.text();
    assert!(text.contains(" B2:C4"), "name box shows the selection:\n{text}");
    assert!(text.contains("Sum=71.5") && text.contains("Count=6"), "status summary:\n{text}");
    // selected cells get their own background, distinct from plain cells and the cursor
    let (sx, sy) = at(&st, 3, 3);
    let (px, py) = at(&st, 5, 1);
    let (cx, cy) = at(&st, 2, 2);
    let (sel_bg, plain_bg, cur_bg) = (scr.cell(sx, sy).bg, scr.cell(px, py).bg, scr.cell(cx, cy).bg);
    assert!(sel_bg != plain_bg && sel_bg != cur_bg, "{sel_bg:?} {plain_bg:?} {cur_bg:?}");

    // Ctrl+click adds, Alt+click adds, Shift+click extends the current range
    let d5 = at(&st, 5, 4);
    click(&mut st, 16, d5);
    assert_eq!(label(&st), "B2:C4, D5");
    assert_eq!((st.row, st.col), (5, 4));
    let a1 = at(&st, 1, 1);
    click(&mut st, 8, a1);
    assert_eq!(label(&st), "B2:C4, D5, A1");
    let b3 = at(&st, 3, 2);
    click(&mut st, 4, b3);
    assert_eq!(label(&st), "B2:C4, D5, A1:B3");
    // overlapping cells count once: B2:C4 + D5 + A1:B3 → numbers B2 B3 B4 C2 C3 C4 D5
    assert!(summary(&st).starts_with("Sum=221.5"), "{}", summary(&st));

    // column letters, drag across them, Ctrl+click another; row numbers; the corner
    let hdr = |st: &State, c: usize| (st.visible_cols.iter().find(|v| v.0 == c).unwrap().1 + 1, st.grid_y - 1);
    let (hc, hd, ha) = (hdr(&st, 3), hdr(&st, 4), hdr(&st, 1));
    feed(&mut st, &(sgr(0, hc, true) + &sgr(32, hd, true) + &sgr(0, hd, false)));
    assert_eq!(label(&st), "C:D");
    click(&mut st, 16, ha);
    assert_eq!(label(&st), "C:D, A:A");
    assert!(screen(&mut st).text().contains(" C:D, A:A"));
    let row3 = (1, at(&st, 3, 1).1);
    click(&mut st, 0, row3);
    assert_eq!(label(&st), "3:3");
    let corner = (0, st.grid_y - 1);
    click(&mut st, 0, corner);
    assert_eq!(label(&st), "A1:D5");
    esc(&mut st);
    assert!(st.sel.is_single_cell());

    // keyboard: Shift+arrows extend from the active cell, Ctrl+A selects all, arrows collapse
    let b2 = at(&st, 2, 2);
    st.last_click = None;
    click(&mut st, 0, b2);
    feed(&mut st, "\x1b[1;2B\x1b[1;2B\x1b[1;2C");
    assert_eq!(label(&st), "B2:C4");
    assert_eq!((st.row, st.col), (2, 2));
    feed(&mut st, "\x01");
    assert_eq!(label(&st), "A1:D5");
    feed(&mut st, "\x1b[B");
    assert!(st.sel.is_single_cell() && (st.row, st.col) == (3, 2));

    // double-click edits
    let c3 = at(&st, 3, 3);
    click(&mut st, 0, c3);
    assert!(st.mode == Mode::Normal, "one click selects");
    click(&mut st, 0, c3);
    assert!(st.mode == Mode::Edit, "a second click on the same cell edits");
    assert_eq!(st.buf.iter().collect::<String>(), "40");
    esc(&mut st);
    assert!(st.mode == Mode::Normal);

    // wheel scrolls the view, not the cursor; Shift+wheel scrolls columns
    feed(&mut st, &sgr(65, (10, 10), true));
    assert_eq!(st.top, 4);
    assert_eq!((st.row, st.col), (3, 3));
    feed(&mut st, &sgr(64, (10, 10), true));
    assert_eq!(st.top, 1);
    feed(&mut st, &sgr(69, (10, 10), true));
    assert_eq!(st.left, 2);
    feed(&mut st, &sgr(68, (10, 10), true));
    assert_eq!(st.left, 1);

    // Del clears the whole selection; one Ctrl+Z restores it all
    st.engine.set(9, 1, "keep").unwrap();
    st.undo_groups.push(1);
    let b2 = at(&st, 2, 2);
    let c3 = at(&st, 3, 3);
    feed(&mut st, &(sgr(0, b2, true) + &sgr(32, c3, true) + &sgr(0, c3, false)));
    feed(&mut st, "\x1b[3~");
    assert_eq!((st.engine.input(2, 2), st.engine.input(3, 3)), (String::new(), String::new()));
    assert_eq!(st.message, "cleared 4 cells");
    feed(&mut st, "\x1a");
    assert_eq!((st.engine.input(2, 2), st.engine.input(2, 3), st.engine.input(3, 2), st.engine.input(3, 3)), ("4".into(), "12.5".into(), "2".into(), "40".into()));
    assert_eq!(st.engine.input(9, 1), "keep", "one Ctrl+Z undoes one action");
    feed(&mut st, "\x19");
    assert_eq!(st.engine.input(2, 2), "", "Ctrl+Y redoes the clear");
    feed(&mut st, "\x1a");
    assert_eq!(st.engine.input(2, 2), "4");

    // Ctrl+C copies TSV (OSC 52 + internal); Ctrl+V pastes at the cursor, formulas shifted
    let a2 = at(&st, 2, 1);
    let d3 = at(&st, 3, 4);
    feed(&mut st, &(sgr(0, a2, true) + &sgr(32, d3, true) + &sgr(0, d3, false)));
    feed(&mut st, "\x03");
    assert_eq!(st.osc, vec![table::osc52("widget\t4\t12.5\t50\ngadget\t2\t40\t80\n")]);
    st.osc.clear();
    feed(&mut st, ":goto F7\r");
    assert_eq!((st.row, st.col), (7, 6));
    feed(&mut st, "\x16");
    assert_eq!(st.engine.input(7, 6), "widget");
    assert_eq!(st.engine.input(8, 9), "=G8*H8", "relative refs shift with the paste");
    assert_eq!(st.engine.display(8, 9), "80");
    assert_eq!(label(&st), "F7:I8");
    feed(&mut st, "\x1a");
    assert_eq!((st.engine.input(7, 6), st.engine.input(8, 9)), (String::new(), String::new()), "the paste is one undo step");
    // a bracketed terminal paste is one undo step too
    feed(&mut st, "\x1b[200~x\t1\ny\t2\x1b[201~");
    assert_eq!((st.engine.input(7, 6), st.engine.input(8, 7)), ("x".into(), "2".into()));
    feed(&mut st, "\x1a");
    assert_eq!((st.engine.input(7, 6), st.engine.input(8, 7)), (String::new(), String::new()));

    // sort: cursor in the price column, S = descending; header detected and kept
    feed(&mut st, ":goto C3\r");
    feed(&mut st, "S");
    let col_a = |st: &State| (2..=5).map(|r| st.engine.display(r, 1)).collect::<Vec<_>>();
    assert_eq!(col_a(&st), ["doohickey", "gadget", "widget", "gizmo"], "{}", st.message);
    assert_eq!(st.engine.display(1, 1), "item");
    assert_eq!(st.engine.input(2, 4), "=B2*C2", "row-local formulas move with their row");
    assert_eq!(st.engine.display(2, 4), "150");
    assert!(st.message.contains("sorted A2:D5 by C descending, header row 1 kept"), "{}", st.message);
    feed(&mut st, "\x1a");
    assert_eq!(col_a(&st), ["widget", "gadget", "gizmo", "doohickey"], "one Ctrl+Z undoes the sort");
    feed(&mut st, "\x19");
    assert_eq!(col_a(&st), ["doohickey", "gadget", "widget", "gizmo"]);
    feed(&mut st, "s");
    assert_eq!(col_a(&st), ["gizmo", "widget", "gadget", "doohickey"]);
    feed(&mut st, ":sort B desc, A asc\r");
    assert_eq!(col_a(&st), ["gizmo", "widget", "gadget", "doohickey"]);
    // a selected range sorts just that range, here by the active column (A, text)
    let a2 = at(&st, 2, 1);
    let d4 = at(&st, 4, 4);
    feed(&mut st, &(sgr(0, a2, true) + &sgr(32, d4, true) + &sgr(0, d4, false)));
    feed(&mut st, "s");
    assert_eq!(col_a(&st), ["gadget", "gizmo", "widget", "doohickey"], "{}", st.message);
    esc(&mut st);
    // a running total refers to another row: refused, nothing moves
    st.engine.set(2, 5, "=D2").unwrap();
    st.engine.set(3, 5, "=E2+D3").unwrap();
    feed(&mut st, ":goto B2\r");
    feed(&mut st, "S");
    assert!(st.message_is_error && st.message.contains("E3") && st.message.contains("refers to row 2"), "{}", st.message);
    assert_eq!(col_a(&st), ["gadget", "gizmo", "widget", "doohickey"]);
    st.engine.set(2, 5, "").unwrap();
    st.engine.set(3, 5, "").unwrap();

    // AutoFilter: f on the table, ▾ on the header row, :filter hides rows (view only)
    feed(&mut st, ":goto A1\r");
    feed(&mut st, "f");
    assert!(st.filter.is_some(), "{}", st.message);
    assert!(screen(&mut st).text().contains('▾'));
    feed(&mut st, ":filter C > 10\r");
    let text = screen(&mut st).text();
    assert!(text.contains("Filter: C > 10 (3 of 4 rows)"), "{text}");
    assert!(!text.contains("gizmo") && text.contains("doohickey"), "{text}");
    assert!(!st.view_rows.contains(&3), "gizmo (row 3, price 3) is hidden: {:?}", st.view_rows);
    assert_eq!(st.engine.display(3, 1), "gizmo", "filtering never changes data");
    feed(&mut st, ":goto A2\r");
    feed(&mut st, "j");
    assert_eq!(st.row, 4, "navigation skips the hidden row");
    feed(&mut st, "k");
    assert_eq!(st.row, 2);
    feed(&mut st, ":filter A contains ga\r");
    let text = screen(&mut st).text();
    assert!(text.contains("Filter: C > 10 and A contains ga (1 of 4 rows)"), "{text}");
    // the ▾ of column C opens a prefilled prompt
    let (x, y) = at(&st, 1, 3);
    let wc = st.visible_cols.iter().find(|v| v.0 == 3).unwrap().2;
    click(&mut st, 0, (x + wc - 1, y));
    assert!(st.mode == Mode::Command);
    assert_eq!(st.buf.iter().collect::<String>(), "filter C ");
    esc(&mut st);
    feed(&mut st, ":filter off\r");
    assert!(st.filter.is_none() && st.view_rows.starts_with(&[1, 2, 3, 4, 5]));
    feed(&mut st, ":filter Z > 1\r");
    assert!(st.message_is_error && st.message.contains("outside"), "{}", st.message);
    assert!(st.filter.is_none(), "a refused condition leaves no filter behind");

    // help mentions the new keys
    feed(&mut st, "?");
    let text = screen(&mut st).text();
    assert!(text.contains("Ctrl or Alt+click") && text.contains("PgDn more"), "{text}");
    // Page through the help; every key line shows on some page.
    let mut pages = String::new();
    for _ in 0..2 {
        feed(&mut st, "\x1b[6~");
        assert!(st.help, "PgDn pages the help");
        pages.push_str(&screen(&mut st).text());
    }
    for want in [":filter C > 100", ":q  :q!  Ctrl+Q", "Ctrl+C Ctrl+C", "click the bottom bar"] {
        assert!(pages.contains(want), "{want} missing from help pages:\n{pages}");
    }
    feed(&mut st, "q");
    assert!(!st.help);
    st.engine
}
