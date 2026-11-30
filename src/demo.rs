//! A sample workbook: `sk33p demo [OUT]`, and the gallery screenshot.
use crate::engine::{parse_ref, Engine};

const CELLS: &[(&str, &str)] = &[
    ("A1", "Item"), ("B1", "Qty"), ("C1", "Price"), ("D1", "Total"),
    ("A2", "Standing desk"), ("B2", "2"), ("C2", "489"), ("D2", "=B2*C2"),
    ("A3", "Monitor arm"), ("B3", "4"), ("C3", "79.5"), ("D3", "=B3*C3"),
    ("A4", "Keyboard"), ("B4", "6"), ("C4", "129"), ("D4", "=B4*C4"),
    ("A5", "USB-C dock"), ("B5", "6"), ("C5", "219.99"), ("D5", "=B5*C5"),
    ("A6", "Desk lamp"), ("B6", "3"), ("C6", "45"), ("D6", "=B6*C6"),
    ("A8", "Subtotal"), ("D8", "=SUM(D2:D6)"),
    ("A9", "Tax 8.25%"), ("D9", "=ROUND(D8*8.25%,2)"),
    ("A10", "Grand total"), ("D10", "=D8+D9"),
    ("F1", "Loan"), ("G1", "Value"),
    ("F2", "Principal"), ("G2", "300000"),
    ("F3", "Rate"), ("G3", "0.055"),
    ("F4", "Years"), ("G4", "30"),
    ("F5", "Payment"), ("G5", "=ROUND(PMT(G3/12,G4*12,-G2),2)"),
    ("F6", "Interest"), ("G6", "=ROUND(G5*G4*12-G2,2)"),
    ("F8", "Biggest line"), ("G8", "=INDEX(A2:A6,MATCH(MAX(D2:D6),D2:D6,0))"),
    ("F9", "A to Z"), ("G9", "=TEXTJOIN(\", \",TRUE,SORT(A2:A6))"),
    ("F10", "Over $500"), ("G10", "=COUNTIF(D2:D6,\">500\")"),
];

pub fn fill(e: &mut Engine) -> Result<(), String> {
    for (r, v) in CELLS {
        let (row, col) = parse_ref(r).unwrap();
        e.set(row, col, v)?;
    }
    Ok(())
}
