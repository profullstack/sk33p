//! The grid selection: one or more rectangular ranges, the last one current.
//!
//! The active cell (the TUI's cursor) is kept separately, as in Excel: dragging or
//! Shift-extending moves a range's extent while the active cell stays at its anchor.
//! Whole-column and whole-row ranges stay symbolic (`A:C`, `2:5`) and are clipped to
//! the used range only when an operation reads their cells.
use crate::engine::{cell_name, col_name};
use std::collections::HashSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Span {
    Cells,
    Cols,
    Rows,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Range {
    pub anchor: (usize, usize),
    pub extent: (usize, usize),
    pub span: Span,
}

/// An inclusive rectangle `(r0, c0, r1, c1)`.
pub type Rect = (usize, usize, usize, usize);

impl Range {
    pub fn cell(r: usize, c: usize) -> Range {
        Range { anchor: (r, c), extent: (r, c), span: Span::Cells }
    }

    pub fn rows(&self) -> (usize, usize) {
        let (a, b) = (self.anchor.0, self.extent.0);
        (a.min(b), a.max(b))
    }
    pub fn cols(&self) -> (usize, usize) {
        let (a, b) = (self.anchor.1, self.extent.1);
        (a.min(b), a.max(b))
    }

    pub fn contains(&self, r: usize, c: usize) -> bool {
        let ((r0, r1), (c0, c1)) = (self.rows(), self.cols());
        match self.span {
            Span::Cells => (r0..=r1).contains(&r) && (c0..=c1).contains(&c),
            Span::Cols => (c0..=c1).contains(&c),
            Span::Rows => (r0..=r1).contains(&r),
        }
    }

    /// The cells this range covers, with whole columns/rows clipped to `used` (last row, last col).
    pub fn rect(&self, used: (usize, usize)) -> Rect {
        let ((r0, r1), (c0, c1)) = (self.rows(), self.cols());
        let (lr, lc) = (used.0.max(1), used.1.max(1));
        match self.span {
            Span::Cells => (r0, c0, r1, c1),
            Span::Cols => (1, c0, lr, c1),
            Span::Rows => (r0, 1, r1, lc),
        }
    }

    pub fn label(&self) -> String {
        let ((r0, r1), (c0, c1)) = (self.rows(), self.cols());
        match self.span {
            Span::Cells if (r0, c0) == (r1, c1) => cell_name(r0, c0),
            Span::Cells => format!("{}:{}", cell_name(r0, c0), cell_name(r1, c1)),
            Span::Cols => format!("{}:{}", col_name(c0), col_name(c1)),
            Span::Rows => format!("{r0}:{r1}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selection {
    pub ranges: Vec<Range>,
}

impl Selection {
    pub fn new(r: usize, c: usize) -> Selection {
        Selection { ranges: vec![Range::cell(r, c)] }
    }

    pub fn current(&self) -> &Range {
        self.ranges.last().expect("a selection always has a range")
    }

    /// Plain click: just this cell.
    pub fn select(&mut self, r: usize, c: usize) {
        *self = Selection::new(r, c);
    }

    /// Drag or Shift+click/arrow: move the current range's extent (columns only for a
    /// column range, rows only for a row range).
    pub fn extend_to(&mut self, r: usize, c: usize) {
        let cur = self.ranges.last_mut().unwrap();
        cur.extent = (r.max(1), c.max(1));
    }

    /// Ctrl/Alt+click: start another range.
    pub fn add(&mut self, span: Span, r: usize, c: usize) {
        self.ranges.push(Range { anchor: (r, c), extent: (r, c), span });
    }

    /// Click on a column letter / row number: that whole column or row.
    pub fn select_span(&mut self, span: Span, r: usize, c: usize) {
        self.ranges = vec![Range { anchor: (r, c), extent: (r, c), span }];
    }

    /// Ctrl+A / the corner: the used range.
    pub fn select_all(&mut self, used: (usize, usize)) {
        self.ranges = vec![Range { anchor: (1, 1), extent: (used.0.max(1), used.1.max(1)), span: Span::Cells }];
    }

    pub fn is_single_cell(&self) -> bool {
        self.ranges.len() == 1 && self.ranges[0].span == Span::Cells && self.ranges[0].anchor == self.ranges[0].extent
    }

    pub fn contains(&self, r: usize, c: usize) -> bool {
        self.ranges.iter().any(|g| g.contains(r, c))
    }

    /// `B2:D9`, or `A:A, C:C` for several ranges.
    pub fn label(&self) -> String {
        self.ranges.iter().map(Range::label).collect::<Vec<_>>().join(", ")
    }

    /// Every selected cell once, clipped to the used range, in row-major order per range.
    pub fn cells(&self, used: (usize, usize)) -> Vec<(usize, usize)> {
        let mut seen = HashSet::new();
        let mut out = vec![];
        for g in &self.ranges {
            let (r0, c0, r1, c1) = g.rect(used);
            for r in r0..=r1 {
                for c in c0..=c1 {
                    if seen.insert((r, c)) {
                        out.push((r, c));
                    }
                }
            }
        }
        out
    }
}

/// The Excel status-bar numbers for the numeric cells in a selection.
#[derive(Clone, Debug, PartialEq)]
pub struct Summary {
    pub sum: f64,
    pub count: usize,
}

impl Summary {
    pub fn of(values: impl IntoIterator<Item = f64>) -> Summary {
        let mut s = Summary { sum: 0.0, count: 0 };
        for v in values {
            s.sum += v;
            s.count += 1;
        }
        s
    }
    pub fn avg(&self) -> Option<f64> {
        (self.count > 0).then(|| self.sum / self.count as f64)
    }
    /// `Sum=60  Avg=20  Count=3`, or empty when no number is selected.
    pub fn line(&self) -> String {
        match self.avg() {
            Some(a) => format!("Sum={}  Avg={}  Count={}", fmt_num(self.sum), fmt_num(a), self.count),
            None => String::new(),
        }
    }
}

/// A number as a spreadsheet shows it: no trailing zeros, at most 10 decimals.
pub fn fmt_num(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        return format!("{}", v as i64);
    }
    let s = format!("{v:.10}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn click_drag_shift_ctrl() {
        let mut s = Selection::new(2, 2);
        assert!(s.is_single_cell());
        assert_eq!(s.label(), "B2");
        // drag from B2 to D9
        s.extend_to(9, 4);
        assert_eq!(s.label(), "B2:D9");
        assert!(s.contains(5, 3) && !s.contains(10, 3) && !s.contains(5, 1));
        // dragging back up-left normalizes
        s.extend_to(1, 1);
        assert_eq!(s.label(), "A1:B2");
        // shift+click extends from the same anchor
        s.extend_to(3, 3);
        assert_eq!(s.label(), "B2:C3");
        // ctrl+click adds a range
        s.add(Span::Cells, 7, 5);
        s.extend_to(8, 5);
        assert_eq!(s.label(), "B2:C3, E7:E8");
        assert!(s.contains(8, 5) && s.contains(2, 2) && !s.contains(6, 5));
        assert!(!s.is_single_cell());
        // plain click collapses
        s.select(4, 4);
        assert_eq!(s.ranges.len(), 1);
        assert!(s.is_single_cell());
    }

    #[test]
    fn header_selection() {
        let mut s = Selection::new(1, 1);
        s.select_span(Span::Cols, 1, 1);
        assert_eq!(s.label(), "A:A");
        assert!(s.contains(500, 1) && !s.contains(1, 2));
        s.add(Span::Cols, 1, 3);
        assert_eq!(s.label(), "A:A, C:C");
        s.extend_to(1, 4);
        assert_eq!(s.label(), "A:A, C:D");
        assert_eq!(s.ranges[1].rect((9, 6)), (1, 3, 9, 4));
        s.select_span(Span::Rows, 2, 1);
        s.extend_to(5, 1);
        assert_eq!(s.label(), "2:5");
        assert!(s.contains(3, 99) && !s.contains(6, 1));
        assert_eq!(s.current().rect((9, 6)), (2, 1, 5, 6));
        s.select_all((9, 6));
        assert_eq!(s.label(), "A1:F9");
    }

    #[test]
    fn cells_dedupe_and_summary() {
        let mut s = Selection::new(1, 1);
        s.extend_to(2, 2);
        s.add(Span::Cells, 2, 2);
        s.extend_to(3, 2);
        let cells = s.cells((10, 10));
        assert_eq!(cells, vec![(1, 1), (1, 2), (2, 1), (2, 2), (3, 2)]);
        let mut cols = Selection::new(1, 1);
        cols.select_span(Span::Cols, 1, 2);
        assert_eq!(cols.cells((3, 5)), vec![(1, 2), (2, 2), (3, 2)]);

        let sm = Summary::of([10.0, 20.0, 30.0]);
        assert_eq!(sm.line(), "Sum=60  Avg=20  Count=3");
        assert_eq!(Summary::of([1.0, 2.0]).line(), "Sum=3  Avg=1.5  Count=2");
        assert_eq!(Summary::of([]).line(), "");
        assert_eq!(fmt_num(0.1 + 0.2), "0.3");
    }
}
