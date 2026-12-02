/** Server-rendered pages. One stylesheet, no build step, no client framework. */
import type { Config } from './app.ts'
import { SHEET_CSS, sheetBody } from './sheet.ts'

const INSTALL = 'curl -fsSL https://raw.githubusercontent.com/profullstack/sk33p/main/install.sh | sh'
const REPO = 'https://github.com/profullstack/sk33p'

// Footers are fetched in the background by main.ts and set here; pages never wait on them.
let ringFooter = ''
let pitFooter = ''
export function setFooters(f: { ring?: string; pit?: string }) {
  if (typeof f.ring === 'string' && f.ring) ringFooter = f.ring
  if (typeof f.pit === 'string' && f.pit.includes('data-pit-footer') && f.pit.length < 64_000) pitFooter = f.pit.trim()
}

export const esc = (s: unknown) => String(s ?? '').replace(/[&<>"']/g, (ch) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[ch]!)

const CSS = `
:root{--bg:#0b0f0c;--panel:#111814;--line:#1f2a23;--fg:#d8e6dc;--dim:#8aa293;--accent:#5cff8d;--accent-ink:#04210f;--warn:#ffcf5c;--err:#ff6b6b;--radius:10px;color-scheme:dark}
@media (prefers-color-scheme: light){:root:not([data-theme="dark"]){--bg:#f6faf7;--panel:#fff;--line:#d9e5dd;--fg:#122018;--dim:#4d6457;--accent:#0f8a3c;--accent-ink:#fff;--warn:#9a6a00;--err:#b42318;color-scheme:light}}
*{box-sizing:border-box}html,body{margin:0}
body{background:var(--bg);color:var(--fg);font:16px/1.6 system-ui,-apple-system,Segoe UI,Roboto,sans-serif}
a{color:var(--accent)}code,pre,kbd,.mono{font-family:ui-monospace,SFMono-Regular,Menlo,Consolas,monospace}
.wrap{max-width:1040px;margin:0 auto;padding:0 16px}
header.top{display:flex;align-items:center;gap:16px;padding:18px 0;flex-wrap:wrap}
header.top .brand{font:700 22px ui-monospace,Menlo,monospace;color:var(--fg);text-decoration:none;letter-spacing:.5px}
header.top .brand b{color:var(--accent)}
header.top nav{display:flex;gap:16px;margin-left:auto;flex-wrap:wrap}
header.top nav a{color:var(--dim);text-decoration:none}header.top nav a:hover{color:var(--fg)}
.hero{padding:40px 0 24px}
.hero h1{font-size:clamp(30px,5vw,50px);line-height:1.1;margin:0 0 14px;letter-spacing:-.5px}
.hero h1 em{font-style:normal;color:var(--accent)}
.hero p.lede{font-size:clamp(17px,2.2vw,20px);color:var(--dim);max-width:720px;margin:0 0 22px}
.cmd{display:flex;align-items:center;gap:8px;background:var(--panel);border:1px solid var(--line);border-radius:var(--radius);padding:10px 12px;max-width:100%;overflow-x:auto}
.cmd code{white-space:nowrap;font-size:14px}.cmd .p{color:var(--accent)}
button,.btn{font:600 15px system-ui,sans-serif;border-radius:8px;border:1px solid var(--accent);background:var(--accent);color:var(--accent-ink);padding:10px 16px;cursor:pointer;text-decoration:none;display:inline-block}
.btn.ghost{background:transparent;color:var(--accent)}
.copy{padding:4px 10px;font-size:13px;margin-left:auto;flex:none}
.ctas{display:flex;gap:12px;flex-wrap:wrap;margin-top:18px}
pre.term{background:#050806;color:#c9f5d6;border:1px solid var(--line);border-radius:var(--radius);padding:16px;overflow-x:auto;font-size:13.5px;line-height:1.45;margin:28px 0}
section{padding:34px 0;border-top:1px solid var(--line)}
section h2{font-size:26px;margin:0 0 6px}section .sub{color:var(--dim);margin:0 0 20px}
.grid{display:grid;grid-template-columns:repeat(auto-fit,minmax(min(100%,260px),1fr));gap:16px}
.card{background:var(--panel);border:1px solid var(--line);border-radius:var(--radius);padding:18px}
.card h3{margin:0 0 8px;font-size:18px}.card p{margin:0;color:var(--dim)}
.demo textarea{width:100%;min-height:120px;background:var(--panel);color:var(--fg);border:1px solid var(--line);border-radius:8px;padding:12px;font:14px ui-monospace,Menlo,monospace;resize:vertical}
.demo .row{display:flex;gap:12px;align-items:center;margin-top:10px;flex-wrap:wrap}
.demo table{width:100%;border-collapse:collapse;margin-top:14px;font:14px ui-monospace,Menlo,monospace}
.demo td{border-top:1px solid var(--line);padding:6px 8px;vertical-align:top;word-break:break-word}.demo td.v{color:var(--accent);text-align:right}
.note{color:var(--dim);font-size:14px}.err{color:var(--err)}
.ask{display:flex;gap:10px;margin:6px 0 4px;flex-wrap:wrap}.ask input{flex:1;min-width:min(100%,260px)}
.gallery{display:grid;grid-template-columns:repeat(auto-fit,minmax(min(100%,300px),1fr));gap:14px;margin-top:22px}
.ex h3{margin:0 0 8px;font-size:15px;color:var(--dim);font-weight:600}.chips{display:flex;flex-wrap:wrap;gap:6px}
.chip{background:var(--panel);color:var(--fg);border:1px solid var(--line);font:500 13px system-ui,sans-serif;padding:5px 10px;border-radius:999px}
.chip:hover{border-color:var(--accent);color:var(--accent)}
.price{display:flex;flex-direction:column;gap:10px}
.price .amt{font:700 32px system-ui,sans-serif}.price .amt small{font-size:15px;color:var(--dim);font-weight:500}
.price ul{margin:0;padding-left:18px;color:var(--dim)}.price .btn{margin-top:auto;text-align:center}
.price.hot{border-color:var(--accent)}
pre.code{background:var(--panel);border:1px solid var(--line);border-radius:8px;padding:14px;overflow-x:auto;font-size:13.5px}
details{border-top:1px solid var(--line);padding:12px 0}summary{cursor:pointer;font-weight:600}
form.stack{display:flex;flex-direction:column;gap:12px;max-width:520px}
input[type=email],input[type=text]{background:var(--panel);color:var(--fg);border:1px solid var(--line);border-radius:8px;padding:11px 12px;font:15px system-ui,sans-serif;width:100%}
.keybox{background:var(--panel);border:1px solid var(--accent);border-radius:8px;padding:14px;font:15px ui-monospace,Menlo,monospace;word-break:break-all}
.doc h2{margin-top:34px}.doc h3{margin-top:24px}.doc table{border-collapse:collapse;width:100%;display:block;overflow-x:auto}.doc td,.doc th{border:1px solid var(--line);padding:6px 10px;text-align:left}
.site-foot{border-top:1px solid var(--line);margin-top:40px;padding:24px 0;color:var(--dim);font-size:14px}
${SHEET_CSS}`

function layout(cfg: Config, o: { title: string; description: string; path: string; body: string }) {
  const url = cfg.origin + o.path
  return `<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>${esc(o.title)}</title><meta name="description" content="${esc(o.description)}">
<link rel="canonical" href="${esc(url)}"><meta property="og:title" content="${esc(o.title)}"><meta property="og:description" content="${esc(o.description)}"><meta property="og:url" content="${esc(url)}"><meta property="og:type" content="website"><meta name="twitter:card" content="summary">
<link rel="icon" href="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 32 32'%3E%3Crect width='32' height='32' rx='6' fill='%230b0f0c'/%3E%3Cpath d='M6 10h20M6 16h20M6 22h20M13 6v20' stroke='%235cff8d' stroke-width='2'/%3E%3C/svg%3E">
<link rel="alternate" type="text/markdown" href="/docs.md">
<style>${CSS}</style>
<script type="application/ld+json">${JSON.stringify({ '@context': 'https://schema.org', '@type': 'SoftwareApplication', name: 'sk33p', applicationCategory: 'BusinessApplication', operatingSystem: 'Linux, macOS', url: cfg.origin, offers: [{ '@type': 'Offer', price: '0', priceCurrency: 'USD' }, { '@type': 'Offer', price: String(cfg.proUsd), priceCurrency: 'USD' }], codeRepository: REPO })}</script>
<script type="module" data-webmcp src="https://cdn.jsdelivr.net/npm/@profullstack/webmcp@0/src/embed.js" data-mcp="/mcp"></script>
</head><body>
<div class="wrap"><header class="top"><a class="brand" href="/">sk<b>33</b>p</a><nav><a href="/sheet">Sheet</a><a href="/docs">Docs</a><a href="/#pricing">Pricing</a><a href="/key">Free key</a><a href="${REPO}">GitHub</a></nav></header>
${o.body}
<footer class="site-foot">sk33p is MIT-licensed. Calculation core: <a href="https://github.com/Stephane-76/SkeeptoEngine">SkeeptoEngine</a> by Stéphane Allez (MIT). Grid on <a href="https://hqtui.com">hqtui</a>. Payments by <a href="https://coinpayportal.com">CoinPay</a>.</footer>
</div>
${ringFooter}
${pitFooter}
</body></html>`
}

const TERM = `<pre class="term" aria-label="sk33p in a terminal"> sk33p  budget.xlsx [+]    Summary   Jan   Feb
 C4      │ =SUM(C2:C3)*1.2
     │      A       │      B       │      C
   1 │ item         │ qty          │        price
   2 │ widget       │            4 │        12.50
   3 │ gadget       │            2 │        40.00
   4 │ total        │              │       156.00
 READY                                   ? help  ^S save  ^Q quit</pre>`

/**
 * The showcase. Every formula here is evaluated in test/app.test.ts against the real
 * engine and must not return an error, so a broken example cannot ship.
 * Lists written with ; are columns (what SORT/UNIQUE/TAKE expect, as in Excel).
 */
export const EXAMPLES: { group: string; items: [formula: string, label: string][] }[] = [
  { group: 'Finance', items: [
    ['=ROUND(PMT(6%/12,360,-300000),2)', 'mortgage payment'],
    ['=ROUND(FV(5%/12,120,-200),2)', '$200/month for 10 years'],
    ['=ROUND(IRR({-1000;300;400;500}),4)', 'IRR of cash flows'],
    ['=ROUND(NPV(8%,300,400,500)-1000,2)', 'net present value'],
    ['=ROUND(RATE(36,-300,10000)*12,4)', 'loan APR'],
    ['=ROUND(NPER(5%/12,-500,20000),1)', 'months to pay off'],
    ['=ROUND(EFFECT(6%,12),5)', 'effective annual rate'],
    ['=ROUND(DB(30000,5000,5,1),2)', 'depreciation'],
  ] },
  { group: 'Lookup', items: [
    ['=XLOOKUP("gold",{"bronze";"silver";"gold"},{10;20;50})', 'XLOOKUP'],
    ['=VLOOKUP(2,{1,"apple";2,"banana";3,"cherry"},2,FALSE)', 'VLOOKUP'],
    ['=HLOOKUP("Q2",{"Q1","Q2","Q3";120,145,160},2,FALSE)', 'HLOOKUP'],
    ['=INDEX({"F";"C";"B";"A"},MATCH(84,{0;60;80;90},1))', 'grade from score'],
  ] },
  { group: 'Dynamic arrays', items: [
    ['=TEXTJOIN(", ",TRUE,SORT({"pear";"apple";"fig"}))', 'SORT'],
    ['=TEXTJOIN(", ",TRUE,UNIQUE({"a";"b";"a";"c";"b"}))', 'UNIQUE'],
    ['=TEXTJOIN(", ",TRUE,FILTER({12;45;7;88;30},{12;45;7;88;30}>25))', 'FILTER'],
    ['=TEXTJOIN(", ",TRUE,SORTBY({"x";"y";"z"},{3;1;2}))', 'SORTBY'],
    ['=TEXTJOIN(", ",TRUE,SEQUENCE(5,1,0,25))', 'SEQUENCE'],
    ['=TEXTJOIN(", ",TRUE,TAKE(SORT({4;9;1;7;3},1,-1),3))', 'top 3'],
  ] },
  { group: 'LET and LAMBDA', items: [
    ['=LET(rate,6%/12,n,360,loan,300000,ROUND(PMT(rate,n,-loan),2))', 'LET'],
    ['=SUM(MAP({1;2;3;4},LAMBDA(x,x*x)))', 'MAP'],
    ['=REDUCE(1,{1;2;3;4;5},LAMBDA(acc,x,acc*x))', 'REDUCE (5!)'],
    ['=TEXTJOIN(", ",TRUE,BYROW({1,2;3,4;5,6},LAMBDA(r,SUM(r))))', 'BYROW'],
    ['=LAMBDA(c,ROUND(c*9/5+32,1))(37)', 'inline LAMBDA'],
  ] },
  { group: 'Text', items: [
    ['=TEXTBEFORE("jane.doe@example.com","@")', 'TEXTBEFORE'],
    ['=TEXTAFTER("jane.doe@example.com","@")', 'TEXTAFTER'],
    ['=PROPER("the quick brown fox")', 'PROPER'],
    ['=TEXT(1234567.891,"#,##0.00")', 'number format'],
    ['=TEXT(0.256,"0.0%")', 'percent format'],
    ['=REGEXEXTRACT("order #4821 shipped","[0-9]+")', 'REGEXEXTRACT'],
    ['=TEXTJOIN(" | ",TRUE,TEXTSPLIT("red,green,blue",","))', 'TEXTSPLIT'],
  ] },
  { group: 'Dates', items: [
    ['=TEXT(DATE(2026,11,30),"dddd, mmmm d, yyyy")', 'date format'],
    ['=NETWORKDAYS(DATE(2026,12,1),DATE(2026,12,31))', 'working days'],
    ['=TEXT(EOMONTH(DATE(2026,2,10),0),"yyyy-mm-dd")', 'end of month'],
    ['=TEXT(EDATE(DATE(2026,1,31),1),"yyyy-mm-dd")', 'add a month'],
    ['=DATEDIF(DATE(1990,6,15),DATE(2026,11,30),"Y")', 'age in years'],
  ] },
  { group: 'Statistics', items: [
    ['=MEDIAN({3;8;1;9;4})', 'MEDIAN'],
    ['=ROUND(STDEV({2;4;4;4;5;5;7;9}),4)', 'STDEV'],
    ['=ROUND(CORREL({1;2;3;4},{2;4;5;8}),4)', 'CORREL'],
    ['=COUNTIF({"yes";"no";"yes";"yes"},"yes")', 'COUNTIF'],
    ['=AVERAGEIFS({10;20;30;40},{"a";"b";"a";"b"},"a")', 'AVERAGEIFS'],
    ['=SUMPRODUCT({2;3;5},{10;20;30})', 'SUMPRODUCT'],
  ] },
  { group: 'Logic', items: [
    ['=IFS(84>=90,"A",84>=80,"B",TRUE,"C")', 'IFS'],
    ['=SWITCH(WEEKDAY(DATE(2026,11,30)),1,"Sun",2,"Mon",3,"Tue","later")', 'SWITCH'],
    ['=IFERROR(1/0,"divide by zero caught")', 'IFERROR'],
  ] },
  { group: 'Math and engineering', items: [
    ['=POWER(2,10)', 'powers (no ^)'],
    ['=GCD(48,180)', 'GCD'],
    ['=DEC2HEX(48879)', 'hex'],
    ['=BIN2DEC("101010")', 'binary'],
    ['=ROMAN(2026)', 'roman numerals'],
    ['=BASE(255,2)', 'any base'],
  ] },
]

const DEMO_DEFAULT = [
  '=ROUND(PMT(6%/12,360,-300000),2)',
  '=XLOOKUP("gold",{"bronze";"silver";"gold"},{10;20;50})',
  '=TEXTJOIN(", ",TRUE,SORT({"pear";"apple";"fig"}))',
  '=LET(rate,6%/12,n,360,loan,300000,ROUND(PMT(rate,n,-loan),2))',
  '=ROUND(IRR({-1000;300;400;500}),4)',
  '=TEXT(DATE(2026,11,30),"dddd, mmmm d, yyyy")',
].join('\n')

const cmdBox = (text: string, prompt = '$') => `<div class="cmd"><span class="p mono">${prompt}</span><code>${esc(text)}</code><button class="copy" type="button" data-copy="${esc(text)}">Copy</button></div>`

const COPY_JS = `<script>document.addEventListener('click',e=>{const b=e.target.closest('[data-copy]');if(!b)return;navigator.clipboard.writeText(b.dataset.copy).then(()=>{const t=b.textContent;b.textContent='Copied';setTimeout(()=>b.textContent=t,1200)})})</script>`

export function homePage(cfg: Config): string {
  const L = cfg.limits
  const curl = `curl -s ${cfg.origin}/api/v1/eval -H 'content-type: application/json' \\\n  -d '{"formulas":["=PMT(5%/12,360,-300000)","=XLOOKUP(2,{1,2,3},{\\"a\\",\\"b\\",\\"c\\"})"]}'`
  const body = `
<div class="hero">
  <h1>A spreadsheet for the terminal.<br><em>And an Excel engine for your agents.</em></h1>
  <p class="lede">sk33p opens, edits and saves real <b>.xlsx</b> files in your terminal, with 344 Excel-compatible functions: XLOOKUP, LET, FILTER, PMT, IRR and the rest. The app is free and open source. The hosted API and remote MCP give scripts and AI agents the same engine with nothing to install.</p>
  ${cmdBox(INSTALL)}
  <div class="ctas"><a class="btn" href="/sheet">Open the web sheet</a><a class="btn ghost" href="/key">Get a free API key</a><a class="btn ghost" href="#demo">Try a formula</a><a class="btn ghost" href="/docs">Read the docs</a></div>
  ${TERM}
</div>

<section id="demo" class="demo"><h2>Try it now</h2><p class="sub">One formula per line, or pick from the examples below. This runs on the hosted engine (${L.anon.calls} free tries a day without a key).</p>
<form id="askf" class="ask" toolname="sk33p_ask" tooldescription="Ask the sk33p AI for a spreadsheet formula"><input id="question" type="text" placeholder="Ask AI: monthly payment on a $300,000 loan at 6% for 30 years" aria-label="Ask AI for a formula" autocomplete="off"><button type="submit">Ask AI</button></form>
<p id="asknote" class="note">Ask writes the formula on the c0mpute network and checks it on the engine; it lands in the box below. Each ask is one call.</p>
<form id="evalf"><textarea id="formulas" spellcheck="false" aria-label="Formulas">${esc(DEMO_DEFAULT)}</textarea>
<div class="row"><button type="submit">Evaluate</button><span id="evalnote" class="note">No ^ operator in this engine: use POWER().</span></div></form>
<table id="evalout" hidden><tbody></tbody></table>
<div class="gallery">${EXAMPLES.map((g) => `<div class="ex"><h3>${esc(g.group)}</h3><div class="chips">${g.items.map(([f, label]) => `<button type="button" class="chip" data-f="${esc(f)}" title="${esc(f)}">${esc(label)}</button>`).join('')}</div></div>`).join('')}</div>
<script>
const box=document.getElementById('formulas'),evalf=document.getElementById('evalf');
async function run(){const note=document.getElementById('evalnote'),t=document.getElementById('evalout'),tb=t.querySelector('tbody');
const fs=box.value.split('\\n').map(s=>s.trim()).filter(Boolean);note.textContent='Running...';note.className='note';
try{const r=await fetch('/api/v1/eval',{method:'POST',headers:{'content-type':'application/json'},body:JSON.stringify({formulas:fs})});const j=await r.json();
if(!r.ok){note.textContent=j.error+(j.next?' '+j.next.step+': '+j.next.web:'');note.className='note err';return}
tb.replaceChildren(...j.results.map(x=>{const tr=document.createElement('tr');const a=document.createElement('td');a.textContent=x.formula;const b=document.createElement('td');b.className='v';b.textContent=x.value;tr.append(a,b);return tr}));t.hidden=false;
note.textContent=(r.headers.get('x-sk33p-remaining')??'?')+' tries left today.'}catch(err){note.textContent='Could not reach the engine.';note.className='note err'}}
evalf.addEventListener('submit',e=>{e.preventDefault();run()});
document.querySelectorAll('.chip').forEach(c=>c.addEventListener('click',()=>{box.value=c.dataset.f;run();box.scrollIntoView({behavior:'smooth',block:'center'})}));
document.getElementById('askf').addEventListener('submit',async e=>{e.preventDefault();const q=document.getElementById('question').value.trim(),note=document.getElementById('asknote');if(!q)return;
note.textContent='Asking c0mpute... (usually 20-60 seconds)';note.className='note';
try{const r=await fetch('/api/v1/ask',{method:'POST',headers:{'content-type':'application/json'},body:JSON.stringify({question:q})});const j=await r.json();
if(!r.ok){note.textContent=j.error+(j.next?' '+j.next.step+': '+j.next.web:'');note.className='note err';return}
box.value=j.formula+'\\n'+box.value;note.textContent=j.explanation+' = '+j.preview;run()}catch(err){note.textContent='Could not reach the engine.';note.className='note err'}});
</script></section>

<section><h2>One engine, four ways in</h2><p class="sub">The same calculation core everywhere: people in a terminal, agents over a socket.</p>
<div class="grid">
<div class="card"><h3>TUI</h3><p>A full-screen grid: arrows or hjkl, <code>=</code> to type a formula, undo and redo, sheet tabs, <code>:w file.xlsx</code> to save as. Opens .xlsx, .csv, .tsv.</p></div>
<div class="card"><h3>CLI</h3><p><code>sk33p eval</code>, <code>get</code>, <code>set</code>, <code>cat --csv</code>, <code>convert</code>. Pipe workbooks through shell scripts and CI.</p></div>
<div class="card"><h3>API</h3><p>Evaluate formulas, read ranges, write cells and convert files over HTTPS. Send a workbook, get JSON or the saved file back.</p></div>
<div class="card"><h3>MCP</h3><p><code>sk33p mcp</code> locally on stdio, or the hosted server at <code>${esc(cfg.origin)}/mcp</code> for Claude, Cursor and any MCP client.</p></div>
</div>
<p><b>Ask</b>: press <code>Ctrl+K</code> or <b>[Ask]</b> on the edit line (or type <code>?sum of B2:B9 plus 8% tax</code>) and the c0mpute network writes the formula, checked by the engine before you press Enter. Also <code>sk33p ask</code>, <code>POST /api/v1/ask</code> and the MCP <code>ask</code> tool.</p></section>

<section><h2>API in one line</h2><p class="sub">No key needed to try. Add <code>Authorization: Bearer sk33p_...</code> for your plan's limits.</p>
<pre class="code">${esc(curl)}</pre>
<pre class="code">${esc(`# xlsx in, csv out\ncurl -s --data-binary @budget.xlsx '${cfg.origin}/api/v1/convert?name=budget.xlsx&to=csv' \\\n  -H "authorization: Bearer $SK33P_KEY" -o budget.csv`)}</pre>
<pre class="code">${esc(JSON.stringify({ mcpServers: { sk33p: { type: 'http', url: `${cfg.origin}/mcp`, headers: { Authorization: 'Bearer sk33p_...' } } } }, null, 2))}</pre>
<p><a href="/docs">Every endpoint and MCP tool</a></p></section>

<section id="pricing"><h2>Pricing</h2><p class="sub">The terminal app is free forever. The hosted API and MCP have a free tier; Pro is for real workloads.</p>
<div class="grid">
<div class="card price"><h3>Terminal</h3><div class="amt">$0 <small>forever, MIT</small></div><ul><li>TUI, CLI and local MCP</li><li>Runs on your machine, no limits</li><li>Linux x86_64 / arm64, macOS arm64</li></ul><a class="btn ghost" href="${REPO}">Install</a></div>
<div class="card price"><h3>Free API</h3><div class="amt">$0 <small>with an email</small></div><ul><li>${L.free.calls} API + MCP calls a day</li><li>Files up to ${Math.round(L.free.maxBytes / 1048576)} MB</li><li>All tools: eval, read, write, sheets, convert, ask</li></ul><a class="btn ghost" href="/key">Get a free key</a></div>
<div class="card price"><h3>Back up to c0mpute</h3><div class="amt">$0 <small>sign in with c0mpute</small></div><ul><li>Encrypted on your machine before upload; neither sk33p nor c0mpute can read it</li><li>Quantum-safe: XChaCha20-Poly1305, 256-bit keys, Argon2id passphrase key</li><li>Workbooks up to 100 MB each, 3 copies on the c0mpute network</li><li><code>sk33p login</code> then <code>sk33p backup budget.xlsx</code></li></ul><a class="btn ghost" href="/docs#back-up-to-c0mpute-free">How it works</a></div>
<div class="card price hot"><h3>Pro</h3><div class="amt">$${cfg.proUsd} <small>per ${cfg.proDays} days</small></div><ul><li>${L.pro.calls.toLocaleString('en-US')} calls a day</li><li>Files up to ${Math.round(L.pro.maxBytes / 1048576)} MB</li><li>Pay with any coin or PayPal via CoinPay</li><li>No subscription: buy more days when you want</li></ul><a class="btn" href="/upgrade">Go Pro</a></div>
</div></section>

<section><h2>Questions</h2>
<details><summary>What is the engine?</summary><p>SkeeptoEngine, a C++20 calculation core by Stéphane Allez (MIT): 344 worksheet functions including dynamic arrays, XLOOKUP, LET, LAMBDA helpers and financial solvers. sk33p is an independent Rust frontend for it.</p></details>
<details><summary>Do you keep my files?</summary><p>The hosted API keeps nothing: each call runs in a fresh, sandboxed process in a scratch directory that is deleted when the call ends. We store your key's hash, your email and a daily call count.</p><p>Optional free backups (<code>sk33p backup</code>) go to your own c0mpute storage, not to us, and are encrypted on your machine before upload with a passphrase or keyfile that never leaves it. Neither sk33p nor c0mpute can read them, or see their file names; the network holds ciphertext and its size. Lose the passphrase and nobody can recover them.</p></details>
<details><summary>What happens when I hit the limit?</summary><p>The API answers 402 with the next step (a free key, or Pro) instead of a bare error. Counts reset at midnight UTC.</p></details>
<details><summary>Anything Excel does that sk33p does not?</summary><p>No <code>^</code> operator (use <code>POWER()</code>), one workbook per process, no charts or macros. Number formats from .xlsx are applied.</p></details>
</section>
${COPY_JS}`
  return layout(cfg, { title: 'sk33p: a terminal spreadsheet and Excel engine API', description: 'Open and edit .xlsx in your terminal with 344 Excel-compatible functions. Free TUI and CLI; hosted API and remote MCP for agents, free tier and Pro.', path: '/', body })
}

export function sheetPage(cfg: Config): string {
  return layout(cfg, { title: 'sk33p sheet: a spreadsheet in your browser', description: 'Edit a spreadsheet in the browser on the sk33p engine: 344 Excel-compatible functions, open and download .xlsx and .csv, Ask AI for formulas.', path: '/sheet', body: sheetBody(cfg) })
}

export function keyPage(cfg: Config, o: { key?: string; error?: string; email?: string }): string {
  const body = o.key
    ? `<div class="hero"><h1>Your <em>free key</em></h1><p class="lede">Shown once. Copy it somewhere safe: we only keep its hash.</p>
<div class="keybox" id="k">${esc(o.key)}</div><div class="ctas"><button class="copy" type="button" data-copy="${esc(o.key)}">Copy key</button></div>
<h2>Use it</h2><pre class="code">${esc(`export SK33P_KEY=${o.key}\ncurl -s ${cfg.origin}/api/v1/me -H "authorization: Bearer $SK33P_KEY"`)}</pre>
<p>${cfg.limits.free.calls} calls a day. Need more? <a href="/upgrade">Go Pro</a> for $${cfg.proUsd} per ${cfg.proDays} days.</p></div>${COPY_JS}`
    : `<div class="hero"><h1>Get a <em>free</em> API key</h1><p class="lede">${cfg.limits.free.calls} API and MCP calls a day, files up to ${Math.round(cfg.limits.free.maxBytes / 1048576)} MB. Your email is where CoinPay sends receipts if you upgrade later.</p>
<form class="stack" method="post" action="/key" toolname="sk33p_get_key" tooldescription="Create a free sk33p API key for an email address">
<label for="email">Email</label><input id="email" name="email" type="email" required autocomplete="email" value="${esc(o.email ?? '')}">
${o.error ? `<p class="err">${esc(o.error)}</p>` : ''}<button type="submit">Create my key</button></form></div>`
  return layout(cfg, { title: 'Free API key · sk33p', description: 'A free sk33p API key: the Excel-compatible engine over HTTPS and MCP.', path: '/key', body })
}

export function upgradePage(cfg: Config, o: { error?: string; paid?: boolean }): string {
  const body = o.paid
    ? `<div class="hero"><h1>Thanks: <em>Pro is on its way</em></h1><p class="lede">CoinPay confirms the payment on chain, then your key turns Pro (usually a minute or two). Check with:</p>
<pre class="code">${esc(`curl -s ${cfg.origin}/api/v1/me -H "authorization: Bearer $SK33P_KEY"`)}</pre></div>`
    : `<div class="hero"><h1>sk33p <em>Pro</em></h1><p class="lede">$${cfg.proUsd} for ${cfg.proDays} days: ${cfg.limits.pro.calls.toLocaleString('en-US')} calls a day and files up to ${Math.round(cfg.limits.pro.maxBytes / 1048576)} MB. Pay with any coin or PayPal through CoinPay. No subscription; each payment adds ${cfg.proDays} days.</p>
<form class="stack" method="post" action="/upgrade"><label for="key">Your API key</label><input id="key" name="key" type="text" required placeholder="sk33p_..." autocomplete="off" spellcheck="false">
${o.error ? `<p class="err">${esc(o.error)}</p>` : ''}<button type="submit">Pay $${cfg.proUsd} with CoinPay</button></form>
<p class="note">No key yet? <a href="/key">Get a free one</a> first. Agents can call <code>POST /api/v1/upgrade</code> or the MCP <code>upgrade</code> tool and hand you the checkout link.</p></div>`
  return layout(cfg, { title: 'sk33p Pro', description: `sk33p Pro: ${cfg.limits.pro.calls} Excel-engine API calls a day for $${cfg.proUsd}, paid in crypto or PayPal.`, path: '/upgrade', body })
}

export function messagePage(cfg: Config, title: string, message: string): string {
  return layout(cfg, { title: `${title} · sk33p`, description: message, path: '/', body: `<div class="hero"><h1>${esc(title)}</h1><p class="lede">${esc(message)}</p><a class="btn" href="/">Home</a></div>` })
}

export function docsMarkdown(cfg: Config): string {
  const o = cfg.origin
  const L = cfg.limits
  return `# sk33p API and MCP

The sk33p engine (SkeeptoEngine, 344 Excel-compatible functions, reads and writes .xlsx) over HTTPS and MCP.
Base URL: ${o}

## Auth and limits

Send your key as \`Authorization: Bearer sk33p_...\` (or \`X-API-Key\`, or \`?key=\` for MCP clients that cannot set headers).
Get a free key at ${o}/key or \`POST /api/v1/keys {"email": "you@example.com"}\`.

| Plan | Calls a day | Largest file | Price |
| --- | --- | --- | --- |
| No key | ${L.anon.calls} | ${Math.round(L.anon.maxBytes / 1024)} KB | free |
| Free key | ${L.free.calls} | ${Math.round(L.free.maxBytes / 1048576)} MB | free |
| Pro | ${L.pro.calls} | ${Math.round(L.pro.maxBytes / 1048576)} MB | $${cfg.proUsd} per ${cfg.proDays} days |

Days reset at midnight UTC. Over the limit the API answers **402** with \`next\`: how to get a key or go Pro.
Every engine response carries \`x-sk33p-plan\` and \`x-sk33p-remaining\`.

Files travel as \`{"name": "budget.xlsx", "data": "<base64>"}\`. Formats: .xlsx, .sker, .csv, .tsv.
Each call runs in a fresh sandboxed process; nothing is kept.

## Endpoints

### POST /api/v1/eval
\`{"formulas": ["=PMT(5%/12,360,-300000)", "=SUM(1,2,3)"]}\` -> \`{"results": [{"formula": "...", "value": "1610.46486903642"}, ...]}\`
Up to 200 formulas. The engine has no ^ operator: use POWER().

### POST /api/v1/read
\`{"file": {...}, "range": "A1:D20", "sheet": "Jan", "formulas": true}\` -> computed values (and formulas). Omit range for the used range.

### POST /api/v1/write
\`{"file": {...} | omit for a new workbook, "name": "new.xlsx", "cells": {"A1": "10", "B1": "=A1*2"}, "sheet": "Sheet1", "format": "xlsx"}\`
-> \`{"result": ..., "file": {"name", "data", "bytes"}}\` with the saved workbook.

### POST /api/v1/sheets
\`{"file": {...}}\` -> sheet names and used sizes.

### POST /api/v1/convert
\`{"file": {...}, "to": "csv"}\` -> \`{"file": {...}}\`.
Raw form: \`curl --data-binary @budget.xlsx '${o}/api/v1/convert?name=budget.xlsx&to=csv' -o budget.csv\` returns the file itself.

### POST /api/v1/ask
\`{"question": "sum of B2:B9 plus 8% tax", "context": "...", "sheet": "Sheet1", "cell": "B10"}\`
-> \`{"formula": "=SUM(B2:B9)*1.08", "explanation": "Adds B2:B9 and 8% tax", "preview": "3815.75", "model": "qwen3:4b", "provider": "c0mpute"}\`

Turns a plain-language question into ONE formula. The model runs on the c0mpute network (never OpenAI or Anthropic); answers take 20-100 seconds.
Every formula is run through the engine before it comes back: if it fails or evaluates to an error, the model gets the error and one more try; still bad answers **422** with the reason.
\`preview\` is the formula's value with the context's cells filled in. One call against your plan, like the other tools (402 when over).

\`context\` (optional, under 8 KB) is what the sheet looks like near the cell; the sk33p app builds it for you. Cells are tab separated with column letters across and row numbers down:

\`\`\`
sheet: Budget
active cell: B10
used range: A1:B9
cells (tab separated; first field is the row number):
	A	B
1	Item	Cost
2	Desk	489
\`\`\`

The engine has no ^ operator, so formulas use POWER(). No charts or macros: one formula per question.

### GET /api/v1/me
Your plan, calls today and limits.

### POST /api/v1/keys
\`{"email": "you@example.com"}\` -> \`{"key": "sk33p_..."}\` (shown once).

### POST /api/v1/upgrade
With your key: starts a CoinPay checkout for Pro and returns \`checkout_url\` (any coin or PayPal). Each payment adds ${cfg.proDays} days.

## MCP

Remote server (streamable HTTP): \`${o}/mcp\`

\`\`\`json
{"mcpServers": {"sk33p": {"type": "http", "url": "${o}/mcp", "headers": {"Authorization": "Bearer sk33p_..."}}}}
\`\`\`

Tools: eval, read_range, write_cells, list_sheets, convert (files as base64), ask (question -> one checked formula, on c0mpute), usage, upgrade.

Local, unlimited, no account: install the app and run \`sk33p mcp\` (stdio; the same tools on file paths).

## Back up to c0mpute (free)

End-to-end encrypted workbook backups on the c0mpute network, free for anyone with a c0mpute account. Everything below runs in the \`sk33p\` app on your machine; the hosted API is not involved and keeps nothing.

\`\`\`
sk33p login                      # Sign in with c0mpute (browser; OAuth 2.1 + PKCE, scope storage:write)
sk33p login --token c0k_...      # or a c0mpute API key, on a machine without a browser
sk33p backup budget.xlsx         # asks for your backup passphrase the first time
sk33p backups                    # name, size, date (from your encrypted index)
sk33p restore budget.xlsx -o budget.xlsx
sk33p backup --rm budget.xlsx
sk33p logout
\`\`\`

Use \`--keyfile PATH\` (created with 32 random bytes if missing), \`$SK33P_BACKUP_KEYFILE\` or \`$SK33P_PASSPHRASE\` instead of typing a passphrase. The local MCP server (\`sk33p mcp\`) has the same as tools: backup, list_backups, restore.

**Encryption (quantum-safe).** 256-bit symmetric encryption (XChaCha20-Poly1305) with an Argon2id key: your passphrase goes through Argon2id (64 MiB, 3 passes) to a 256-bit key that wraps a fresh random 256-bit key per file. There is no public-key step in sk33p's encryption, so a quantum computer gains only Grover's square-root speedup (about 128-bit strength left). The header records the format version and algorithm ids, and every byte of it is authenticated.

**What c0mpute sees.** Each encrypted file is then packaged in c0mpute's private-storage format and kept in 3 copies by c0mpute nodes. That envelope uses X25519 (a copy of its key wrapped to your c0mpute storage identity) and ed25519 (authenticating the upload to the network); they protect no readable data, since what they wrap is already sk33p ciphertext. File names are inside an encrypted index, never sent in the clear. c0mpute sees ciphertext, padded sizes and upload times.

**Free limits.** sk33p caps each backup at 100 MB. c0mpute's app-upload limits per account: 4 GiB per upload, 20 GiB per 24 hours, 200 GiB in all, 60 uploads an hour.

**Once per account.** c0mpute needs a storage identity linked to your account: \`c0mpute storage key init\` then \`c0mpute storage key link\` with the c0mpute CLI.

**No recovery.** Lose the passphrase or keyfile and the backups cannot be opened by anyone.

## The app

\`${INSTALL}\`

Source: ${REPO} (MIT)
`
}

/** Tiny Markdown renderer for our own docs (headings, code, tables, paragraphs, inline code). */
function md(src: string): string {
  const inline = (s: string) =>
    esc(s)
      .replace(/`([^`]+)`/g, '<code>$1</code>')
      .replace(/\*\*([^*]+)\*\*/g, '<b>$1</b>')
      .replace(/(https:\/\/[^\s<)]+)/g, '<a href="$1">$1</a>')
  const out: string[] = []
  const lines = src.split('\n')
  for (let i = 0; i < lines.length; i++) {
    const l = lines[i]!
    if (l.startsWith('```')) {
      const buf: string[] = []
      while (++i < lines.length && !lines[i]!.startsWith('```')) buf.push(lines[i]!)
      out.push(`<pre class="code">${esc(buf.join('\n'))}</pre>`)
    } else if (l.startsWith('|')) {
      const rows: string[] = []
      for (; i < lines.length && lines[i]!.startsWith('|'); i++) if (!/^\|\s*-/.test(lines[i]!)) rows.push(lines[i]!)
      i--
      out.push(`<table>${rows.map((r, n) => `<tr>${r.split('|').slice(1, -1).map((c) => (n ? `<td>${inline(c.trim())}</td>` : `<th>${inline(c.trim())}</th>`)).join('')}</tr>`).join('')}</table>`)
    } else if (/^#{1,3} /.test(l)) {
      const n = l.indexOf(' ')
      const text = l.slice(n + 1)
      const id = text.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '')
      out.push(`<h${n} id="${id === 'mcp' ? 'mcp' : id}">${inline(text)}</h${n}>`)
    } else if (l.trim()) out.push(`<p>${inline(l)}</p>`)
  }
  return out.join('\n')
}

export function docsPage(cfg: Config): string {
  return layout(cfg, { title: 'Docs · sk33p API and MCP', description: 'sk33p API and MCP reference: eval, read, write, sheets, convert, ask; limits, keys and Pro.', path: '/docs', body: `<div class="doc">${md(docsMarkdown(cfg))}<p class="note">This page as Markdown: <a href="/docs.md">/docs.md</a></p></div>` })
}

export function llmsTxt(cfg: Config): string {
  return `# sk33p

> A terminal spreadsheet (TUI + CLI, MIT) and a hosted Excel-compatible formula engine (API + remote MCP) with 344 functions that reads and writes .xlsx.

- [Docs (Markdown)](${cfg.origin}/docs.md): every endpoint, MCP tool, limit and price
- [Remote MCP](${cfg.origin}/mcp): streamable HTTP; tools eval, read_range, write_cells, list_sheets, convert, ask, usage, upgrade
- Ask (\`POST ${cfg.origin}/api/v1/ask\` or the MCP \`ask\` tool): a plain-language question about a sheet becomes one engine-checked formula, written by models on the c0mpute network
- [Free API key](${cfg.origin}/key)
- [Pro](${cfg.origin}/upgrade): $${cfg.proUsd} per ${cfg.proDays} days via CoinPay
- [Source](${REPO})
`
}
