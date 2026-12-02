/**
 * /sheet: a spreadsheet in the browser on the hosted engine.
 *
 * The grid lives in the page (and localStorage). Every committed edit sends all
 * non-empty cells to /api/v1/write in one call, which recomputes them and returns
 * the saved .xlsx, so "Download .xlsx" needs no extra call. Open reads a file with
 * /api/v1/read (formulas included); Ask AI fills the selected cell from /api/v1/ask.
 */
import type { Config } from './app.ts'

export const SHEET_CSS = `
.sheetbar{display:flex;gap:8px;flex-wrap:wrap;align-items:center;margin:8px 0}
.sheetbar button,.sheetbar label.btn{padding:7px 12px;font-size:14px}
.sheetbar .note{margin-left:auto}
.fbar{display:flex;gap:8px;align-items:center;margin:6px 0}
.fbar #addr{font:600 14px ui-monospace,Menlo,monospace;min-width:64px;padding:9px 10px;background:var(--panel);border:1px solid var(--line);border-radius:8px;text-align:center}
.fbar input{flex:1;font:14px ui-monospace,Menlo,monospace!important}
.gridwrap{overflow:auto;max-height:70vh;border:1px solid var(--line);border-radius:8px;background:var(--panel)}
table.sheet{border-collapse:separate;border-spacing:0;font:13.5px ui-monospace,Menlo,monospace;table-layout:fixed;width:max-content;margin:0}
table.sheet thead th{width:110px;min-width:110px}table.sheet thead th:first-child{width:46px;min-width:46px}
table.sheet th,table.sheet td{border-right:1px solid var(--line);border-bottom:1px solid var(--line);height:26px;padding:0 6px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
table.sheet td{width:110px;max-width:110px;cursor:cell;border-top:0;vertical-align:middle;word-break:normal}
table.sheet td.n{text-align:right}
table.sheet td.e{color:var(--err)}
table.sheet th{background:var(--bg);color:var(--dim);font-weight:600;position:sticky;top:0;z-index:2;text-align:center}
table.sheet tbody th{position:sticky;left:0;z-index:1;width:46px;min-width:46px}
table.sheet thead th:first-child{left:0;z-index:3}
table.sheet td.sel{outline:2px solid var(--accent);outline-offset:-2px}
table.sheet td.editing{padding:0}
table.sheet td.editing input{width:100%;height:100%;border:0;border-radius:0;padding:0 6px;font:inherit!important;background:var(--bg)}
`

export function sheetBody(cfg: Config): string {
  return `
<section class="demo" style="border-top:0;padding-top:8px">
<h1 style="margin:0 0 4px;font-size:28px">sk33p sheet</h1>
<p class="sub" style="margin:0 0 8px">A spreadsheet on the sk33p engine (344 Excel functions). Type a value or <code>=formula</code>; each edit recalculates in one API call (${cfg.limits.anon.calls} a day without a key, ${cfg.limits.free.calls} with a <a href="/key">free key</a>). Your sheet stays in this browser.</p>
<div class="sheetbar">
<button type="button" id="b-new" class="btn ghost">New</button>
<label class="btn ghost" for="f-open">Open .xlsx / .csv</label><input id="f-open" type="file" accept=".xlsx,.csv,.tsv,.sker" hidden>
<button type="button" id="b-xlsx" class="btn ghost">Download .xlsx</button>
<button type="button" id="b-csv" class="btn ghost">Download .csv</button>
<button type="button" id="b-ask">Ask AI</button>
<button type="button" id="b-key" class="btn ghost">API key</button>
<span id="status" class="note"></span>
</div>
<div class="fbar"><span id="addr">A1</span><input id="fx" type="text" spellcheck="false" autocomplete="off" aria-label="Formula bar" placeholder="value or =formula, Enter to commit"></div>
<div class="gridwrap" id="gw"><table class="sheet" id="grid" data-anon="${cfg.limits.anon.calls}"><thead></thead><tbody></tbody></table></div>
<p class="note">Arrows or Tab to move, Enter or typing to edit, Delete to clear, Esc to cancel. No ^ operator in this engine: use POWER(). Want it offline? The same grid runs in your terminal: <a href="/">install sk33p</a>.</p>
</section>
<script>${SHEET_JS}</script>`
}

// Plain JS (no template interpolation inside), so it ships as written.
const SHEET_JS = String.raw`
(()=>{
const LS='sk33p.sheet.v1',KS='sk33p.key';
const $=id=>document.getElementById(id);
const grid=$('grid'),fx=$('fx'),addr=$('addr'),status=$('status');
let st=load(),sel={r:1,c:1},editing=null,lastFile=null,timer=null,busy=false,again=false;
function load(){try{const s=JSON.parse(localStorage.getItem(LS)||'');if(s&&s.inputs)return s}catch(e){}
return{inputs:{A1:'Item',B1:'Cost',A2:'Desk',B2:'489',A3:'Chair',B3:'210',A4:'Lamp',B4:'45',A5:'Total',B5:'=SUM(B2:B4)',A6:'With 8% tax',B6:'=ROUND(B5*1.08,2)'},values:{},rows:100,cols:26,name:'sheet.xlsx'}}
function save(){try{localStorage.setItem(LS,JSON.stringify(st))}catch(e){}}
function colName(c){let s='';while(c>0){const m=(c-1)%26;s=String.fromCharCode(65+m)+s;c=Math.floor((c-1)/26)}return s}
function colNum(s){let n=0;for(const ch of s)n=n*26+ch.charCodeAt(0)-64;return n}
function ref(r,c){return colName(c)+r}
function parseRef(a){const m=/^([A-Z]+)(\d+)$/.exec(a);return m?{c:colNum(m[1]),r:+m[2]}:null}
function td(r,c){return grid.tBodies[0].rows[r-1]?.cells[c]}
function build(){
  const hr=document.createElement('tr');hr.append(document.createElement('th'));
  for(let c=1;c<=st.cols;c++){const th=document.createElement('th');th.textContent=colName(c);hr.append(th)}
  grid.tHead.replaceChildren(hr);
  const rows=[];
  for(let r=1;r<=st.rows;r++){const tr=document.createElement('tr');const th=document.createElement('th');th.textContent=r;tr.append(th);
    for(let c=1;c<=st.cols;c++){const d=document.createElement('td');d.dataset.r=r;d.dataset.c=c;tr.append(d)}rows.push(tr)}
  grid.tBodies[0].replaceChildren(...rows);
  for(const k of Object.keys(st.inputs))paint(k);
  select(sel.r,sel.c);
}
function paint(k){const p=parseRef(k);if(!p)return;const d=td(p.r,p.c);if(!d||d.classList.contains('editing'))return;
  const inp=st.inputs[k];let v=st.values[k];if(v===undefined||v===null)v=inp&&inp[0]==='='?'…':(inp||'');
  d.textContent=v;d.title=inp&&inp[0]==='='?inp:'';
  d.classList.toggle('n',/^-?[\d.,]+%?$/.test(String(v).trim())&&String(v).trim()!=='');
  d.classList.toggle('e',/^#[A-Z0-9\/!?]+[!?]?$/.test(String(v)))}
function grow(r,c){let g=false;if(r>st.rows){st.rows=Math.min(Math.max(r+20,st.rows),5000);g=true}if(c>st.cols){st.cols=Math.min(Math.max(c+2,st.cols),200);g=true}if(g)build()}
function select(r,c){r=Math.max(1,r);c=Math.max(1,c);grow(r,c);
  const old=td(sel.r,sel.c);if(old)old.classList.remove('sel');
  sel={r,c};const d=td(r,c);d.classList.add('sel');addr.textContent=ref(r,c);fx.value=st.inputs[ref(r,c)]||'';
  d.scrollIntoView({block:'nearest',inline:'nearest'})}
function startEdit(initial){const d=td(sel.r,sel.c);if(editing)return;
  const k=ref(sel.r,sel.c),inp=document.createElement('input');inp.type='text';inp.spellcheck=false;
  inp.value=initial!==undefined?initial:(st.inputs[k]||'');d.classList.add('editing');d.replaceChildren(inp);inp.focus();
  editing={k,inp,d};
  inp.addEventListener('input',()=>{fx.value=inp.value});
  inp.addEventListener('keydown',e=>{
    if(e.key==='Enter'){e.preventDefault();commit(inp.value);select(sel.r+(e.shiftKey?-1:1),sel.c)}
    else if(e.key==='Tab'){e.preventDefault();commit(inp.value);select(sel.r,sel.c+(e.shiftKey?-1:1))}
    else if(e.key==='Escape'){e.preventDefault();cancel()}});
  inp.addEventListener('blur',()=>{if(editing&&editing.inp===inp)commit(inp.value)})}
function endEdit(){if(!editing)return;const{d,k}=editing;editing=null;d.classList.remove('editing');d.replaceChildren();paint(k)}
function cancel(){endEdit();fx.value=st.inputs[ref(sel.r,sel.c)]||'';grid.focus()}
function commit(text,k){k=k||(editing?editing.k:ref(sel.r,sel.c));if(editing&&editing.k===k)endEdit();
  text=String(text??'');const prev=st.inputs[k]||'';
  if(text===prev){paint(k);return}
  if(text==='')delete st.inputs[k];else st.inputs[k]=text;
  delete st.values[k];lastFile=null;save();paint(k);
  if(k===ref(sel.r,sel.c))fx.value=text;
  schedule();grid.focus()}
function schedule(){clearTimeout(timer);timer=setTimeout(recalc,350)}
function key(){return localStorage.getItem(KS)||''}
function headers(){const h={'content-type':'application/json'};const k=key();if(k)h.authorization='Bearer '+k;return h}
function say(t,err){status.textContent=t;status.className='note'+(err?' err':'')}
async function api(path,body){const r=await fetch('/api/v1/'+path,{method:'POST',headers:headers(),body:JSON.stringify(body)});
  let j={};try{j=await r.json()}catch(e){}
  const left=r.headers.get('x-sk33p-remaining');
  if(!r.ok){const msg=(j.error||('HTTP '+r.status))+(j.next?' '+j.next.step+': '+j.next.web:'');throw new Error(msg)}
  if(left!==null)say(left+' calls left today ('+(r.headers.get('x-sk33p-plan')||'')+')');
  return j}
async function recalc(){
  if(busy){again=true;return}
  const cells=st.inputs;if(!Object.keys(cells).length){st.values={};save();say('Empty sheet.');return}
  busy=true;say('Calculating…');
  try{const j=await api('write',{name:'sheet.xlsx',cells});
    st.values=(j.result&&j.result.values)||{};lastFile=j.file||null;save();
    for(const k of Object.keys(st.inputs))paint(k)}
  catch(e){say(e.message,true)}
  finally{busy=false;if(again){again=false;recalc()}}}
function b64(buf){let s='';const a=new Uint8Array(buf);for(let i=0;i<a.length;i+=0x8000)s+=String.fromCharCode.apply(null,a.subarray(i,i+0x8000));return btoa(s)}
function download(f){const bin=atob(f.data),a=new Uint8Array(bin.length);for(let i=0;i<bin.length;i++)a[i]=bin.charCodeAt(i);
  const url=URL.createObjectURL(new Blob([a],{type:'application/octet-stream'}));const l=document.createElement('a');l.href=url;l.download=f.name;l.click();setTimeout(()=>URL.revokeObjectURL(url),2000)}
async function exportAs(fmt){if(!Object.keys(st.inputs).length){say('Nothing to save yet.',true);return}
  const base=(st.name||'sheet.xlsx').replace(/\.[^.]+$/,'');
  if(fmt==='xlsx'&&lastFile){download({name:base+'.xlsx',data:lastFile.data});return}
  say('Saving…');
  try{const j=await api('write',{name:base+'.xlsx',cells:st.inputs,format:fmt});if(fmt==='xlsx')lastFile=j.file;download(j.file)}catch(e){say(e.message,true)}}
async function open(file){
  say('Opening '+file.name+'…');
  try{const data=b64(await file.arrayBuffer());
    const j=await api('read',{file:{name:file.name,data},formulas:true});const res=j.result||{};
    const start=parseRef(String(res.range||'A1:A1').split(':')[0])||{r:1,c:1};
    const inputs={},values={};
    (res.inputs||res.values||[]).forEach((row,i)=>row.forEach((v,c)=>{if(v!==''&&v!==null&&v!==undefined){const k=ref(start.r+i,start.c+c);inputs[k]=String(v);values[k]=String((res.values[i]||[])[c]??'')}}));
    const maxR=start.r+(res.values||[]).length,maxC=start.c+((res.values||[])[0]||[]).length;
    st={inputs,values,rows:Math.max(100,maxR+20),cols:Math.max(26,maxC+2),name:file.name.replace(/\.(csv|tsv|sker)$/i,'.xlsx')};
    lastFile=null;save();sel={r:1,c:1};build();
    say('Opened '+file.name+(res.sheet?' (sheet '+res.sheet+')':'')+'. '+status.textContent)}
  catch(e){say(e.message,true)}}
function context(){
  // Cells near the selection as TSV with column letters across and row numbers down (what /ask expects).
  const r0=Math.max(1,sel.r-15),r1=sel.r+3,c0=Math.max(1,sel.c-6),c1=sel.c+2;let out='cells:\n';
  const head=['']; for(let c=c0;c<=c1;c++)head.push(colName(c)); out+=head.join('\t')+'\n';
  for(let r=r0;r<=r1;r++){const row=[r];let any=false;for(let c=c0;c<=c1;c++){const v=st.inputs[ref(r,c)]||'';if(v)any=true;row.push(v.replace(/[\t\n]/g,' '))}if(any)out+=row.join('\t')+'\n'}
  return out.slice(0,7500)}
async function askAI(){const k=ref(sel.r,sel.c);const q=prompt('Ask AI for a formula for '+k+' (e.g. "sum of B2:B4 plus 8% tax"):');if(!q)return;
  say('Asking c0mpute… (usually 20-60 seconds)');
  try{const j=await api('ask',{question:q,context:context(),sheet:'Sheet1',cell:k});
    commit(j.formula,k);say(j.explanation+' = '+j.preview+'. '+status.textContent)}catch(e){say(e.message,true)}}

grid.tabIndex=0;
grid.addEventListener('mousedown',e=>{const d=e.target.closest('td');if(!d||d.classList.contains('editing'))return;if(editing)commit(editing.inp.value);select(+d.dataset.r,+d.dataset.c);e.preventDefault();grid.focus()});
grid.addEventListener('dblclick',e=>{if(e.target.closest('td'))startEdit()});
grid.addEventListener('keydown',e=>{if(editing)return;const m={ArrowUp:[-1,0],ArrowDown:[1,0],ArrowLeft:[0,-1],ArrowRight:[0,1]};
  if(m[e.key]){e.preventDefault();select(sel.r+m[e.key][0],sel.c+m[e.key][1])}
  else if(e.key==='Tab'){e.preventDefault();select(sel.r,sel.c+(e.shiftKey?-1:1))}
  else if(e.key==='Enter'||e.key==='F2'){e.preventDefault();startEdit()}
  else if(e.key==='Delete'||e.key==='Backspace'){e.preventDefault();commit('')}
  else if(e.key.length===1&&!e.ctrlKey&&!e.metaKey&&!e.altKey){e.preventDefault();startEdit(e.key)}});
fx.addEventListener('keydown',e=>{if(e.key==='Enter'){e.preventDefault();commit(fx.value,ref(sel.r,sel.c));select(sel.r+1,sel.c)}else if(e.key==='Escape'){fx.value=st.inputs[ref(sel.r,sel.c)]||'';grid.focus()}});
$('b-new').addEventListener('click',()=>{if(Object.keys(st.inputs).length&&!confirm('Clear this sheet?'))return;st={inputs:{},values:{},rows:100,cols:26,name:'sheet.xlsx'};lastFile=null;save();sel={r:1,c:1};build();say('New sheet.')});
$('f-open').addEventListener('change',e=>{const f=e.target.files[0];if(f)open(f);e.target.value=''});
$('b-xlsx').addEventListener('click',()=>exportAs('xlsx'));
$('b-csv').addEventListener('click',()=>exportAs('csv'));
$('b-ask').addEventListener('click',askAI);
$('b-key').addEventListener('click',()=>{const k=prompt('Paste your sk33p API key (blank to remove). Get a free one at /key.',key());if(k===null)return;
  if(k.trim())localStorage.setItem(KS,k.trim());else localStorage.removeItem(KS);say(k.trim()?'Key saved in this browser.':'Key removed.')});
build();
const pending=Object.keys(st.inputs).some(k=>st.values[k]===undefined);
if(pending)schedule();else say(key()?'Key loaded.':'No key: '+grid.dataset.anon+' calls a day.');
})();
`
