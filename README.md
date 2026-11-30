# sk33p

A spreadsheet for the terminal. The grid is Rust on [hqtui](https://hqtui.com);
the calculation core is [SkeeptoEngine](https://github.com/Stephane-76/SkeeptoEngine),
a C++20 engine with 344 Excel-compatible worksheet functions (dynamic arrays,
`XLOOKUP`, `LET`, `LAMBDA` helpers, financial solvers) that reads and writes `.xlsx`.

sk33p is an independent frontend. SkeeptoEngine is by Stéphane Allez (MIT) and is
pinned here as a git submodule in `engine/`.

```
 sk33p  budget.xlsx [+]    Summary   Jan   Feb
 C4      │ =SUM(C2:C3)*1.2
     │      A       │      B       │      C
   1 │ item         │ qty          │        price
   2 │ widget       │            4 │        12.50
   3 │ gadget       │            2 │        40.00
   4 │ total        │              │       156.00
 READY                                   ? help  ^S save  ^Q quit
```

## Use

```sh
sk33p budget.xlsx                 # open in the TUI (.xlsx .sker .csv .tsv)
sk33p                             # new workbook
sk33p eval '=PMT(5%/12,360,-300000)' '=TEXTJOIN("-",TRUE,"a","b")'
sk33p get budget.xlsx C4
sk33p set budget.xlsx B2 5 C2 '=B2*2'      # writes and saves
sk33p cat budget.xlsx A1:C10 --csv
sk33p convert budget.xlsx budget.csv
sk33p mcp                         # Model Context Protocol server on stdio
```

TUI keys: arrows or hjkl move, type or `=` to enter, Enter/F2 edit, Tab commit
right, Del clear, Ctrl+Z / Ctrl+Y undo and redo, `[` `]` switch sheet, `<` `>`
column width, `g` go to, `:w file.xlsx` save as, `:q` quit, `?` all keys.

## Hosted API and MCP

The same engine over HTTPS and remote MCP at **https://sk33p.pwa.pit.world**: evaluate
formulas, read ranges, write cells and convert workbooks with nothing installed.
Free tier (a key by email, 100 calls a day); Pro is $9 per 30 days via CoinPay.
Docs: https://sk33p.pwa.pit.world/docs. Source in `cloud/`.

```sh
curl -s https://sk33p.pwa.pit.world/api/v1/eval -H 'content-type: application/json' \
  -d '{"formulas":["=PMT(5%/12,360,-300000)"]}'
```

## Engine notes

- The formula parser has no `^` operator: write `POWER(A1,2)`.
- Values show unformatted unless the workbook carries a number format; dates and
  currency formats from `.xlsx` files are applied.
- One workbook per process: the engine keeps its state in singletons.

## Build

Needs CMake 3.16+, a C++20 compiler, git, zlib, and Rust 1.75+.

```sh
git clone --recursive https://github.com/profullstack/sk33p
cd sk33p && cargo build --release
```

`build.rs` runs the engine's own CMake superbuild (which fetches RapidJSON,
RapidXML, pugixml and libzip), compiles the C ABI shim in `shim/`, and links it
all statically. `patches/` holds two small engine fixes applied at build time.
The engine is a heavy C++ compile: the build runs one job per 4 GB of available
RAM (at most 4) so cc1plus is not OOM-killed; set `SK33P_JOBS=N` to override.

## License

MIT. SkeeptoEngine is MIT, © 2026 Stéphane Allez.
