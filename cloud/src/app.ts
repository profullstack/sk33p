/**
 * sk33p cloud: the sk33p engine as an HTTP API and a remote MCP server.
 *
 * Plans (per day, UTC):
 *   anon  no key, by IP       — try it on the homepage
 *   free  free key by email
 *   pro   paid via CoinPay, N days per payment
 * Going over answers 402 with the upgrade offer, never a bare 429.
 */
import { Hono, type Context } from 'hono'
import { randomBytes } from 'node:crypto'
import { CoinPay, CoinPayError, readWebhook, verifyWebhook } from '@profullstack/coinpay-onboard'
import { descriptorResponse } from '@profullstack/footer'
import { runTool, safeName, withExt, ToolError, FORMATS, type FileIn } from './engine.ts'
import { Store, type Key, type Plan } from './store.ts'
import { ask, houseAi, type AiFn } from './ask.ts'
import { docsMarkdown, docsPage, homePage, sheetPage, keyPage, llmsTxt, messagePage, upgradePage } from './page.ts'

export type Limits = { calls: number; maxBytes: number }
export type Config = {
  origin: string
  bin: string
  limits: Record<Plan, Limits>
  proUsd: number
  proDays: number
  /** Process limits via prlimit (off only in tests on hosts without it). */
  sandbox: boolean
  coinpay: { baseUrl: string; apiKey: string; businessId: string; webhookSecret: string; fetch?: typeof fetch } | null
  /** Key mints per IP per day. */
  mintsPerIp: number
  /** The Ask model call (c0mpute only). null turns Ask off. */
  ai: AiFn | null
}

export const DEFAULT_LIMITS: Record<Plan, Limits> = {
  anon: { calls: 50, maxBytes: 512 * 1024 },
  free: { calls: 100, maxBytes: 2 * 1024 * 1024 },
  pro: { calls: 10_000, maxBytes: 25 * 1024 * 1024 },
}

type Caller = { plan: Plan; key: Key | null; subject: string; limits: Limits }
type Env = { Variables: { ip: string } }

const EMAIL = /^[^\s@<>]+@[^\s@<>]+\.[^\s@<>]{2,}$/

export function validEmail(v: unknown): string | null {
  const s = typeof v === 'string' ? v.trim().toLowerCase() : ''
  return s.length <= 200 && EMAIL.test(s) ? s : null
}

/** The tools, shared by the API and MCP. Each returns JSON plus maybe a file. */
export const TOOLS = [
  {
    name: 'eval',
    description: 'Evaluate spreadsheet formulas with SkeeptoEngine (344 Excel-compatible functions: XLOOKUP, LET, FILTER, PMT, IRR, TEXTJOIN...). One result per formula. No ^ operator: use POWER().',
    inputSchema: { type: 'object', properties: { formulas: { type: 'array', items: { type: 'string' }, description: 'e.g. ["=PMT(5%/12,360,-300000)", "=SUM(1,2,3)"]' } }, required: ['formulas'] },
  },
  {
    name: 'read_range',
    description: 'Read computed values (and optionally formulas) from a workbook you send (.xlsx, .sker, .csv, .tsv).',
    inputSchema: {
      type: 'object',
      properties: { file: { $ref: '#/$defs/file' }, range: { type: 'string', description: 'A1 or A1:D20; omit for the used range' }, sheet: { type: 'string' }, formulas: { type: 'boolean' } },
      required: ['file'],
      $defs: { file: fileSchema() },
    },
  },
  {
    name: 'write_cells',
    description: 'Set cells (values or =formulas) in a workbook you send, or in a new one, and get the recomputed values and the saved file back (base64).',
    inputSchema: {
      type: 'object',
      properties: {
        file: { $ref: '#/$defs/file' },
        name: { type: 'string', description: 'name for a new workbook, e.g. budget.xlsx (when no file is sent)' },
        cells: { type: 'object', additionalProperties: { type: 'string' }, description: '{"A1": "10", "B1": "=A1*2"}' },
        sheet: { type: 'string' },
        format: { type: 'string', enum: [...FORMATS], description: 'save as this format' },
      },
      required: ['cells'],
      $defs: { file: fileSchema() },
    },
  },
  {
    name: 'list_sheets',
    description: 'List the sheets in a workbook you send, with their used size.',
    inputSchema: { type: 'object', properties: { file: { $ref: '#/$defs/file' } }, required: ['file'], $defs: { file: fileSchema() } },
  },
  {
    name: 'convert',
    description: 'Convert a workbook between .xlsx, .sker, .csv and .tsv; the converted file comes back base64.',
    inputSchema: {
      type: 'object',
      properties: { file: { $ref: '#/$defs/file' }, to: { type: 'string', enum: [...FORMATS] }, sheet: { type: 'string' } },
      required: ['file', 'to'],
      $defs: { file: fileSchema() },
    },
  },
  {
    name: 'ask',
    description: 'Ask in plain language for ONE spreadsheet formula (runs on the c0mpute network). The formula is checked by the engine before it comes back with a one-line explanation and its preview value. Send the cells it should use as context (TSV with column letters and row numbers). Counts as one call.',
    inputSchema: {
      type: 'object',
      properties: {
        question: { type: 'string', description: 'e.g. "sum of B2:B9 plus 8% tax"' },
        context: { type: 'string', description: 'optional, under 8 KB: "sheet: S\\nactive cell: C10\\ncells:\\n\\tA\\tB\\n1\\tItem\\tCost\\n2\\tDesk\\t489"' },
        sheet: { type: 'string' },
        cell: { type: 'string', description: 'where the formula will go, e.g. C10' },
      },
      required: ['question'],
    },
  },
] as const

function fileSchema() {
  return { type: 'object', properties: { name: { type: 'string', description: 'e.g. budget.xlsx' }, data: { type: 'string', description: 'file contents, base64' } }, required: ['name', 'data'] }
}

const ACCOUNT_TOOLS = [
  { name: 'usage', description: 'Your plan, calls used today and limits.', inputSchema: { type: 'object', properties: {} } },
  { name: 'upgrade', description: 'Start a CoinPay checkout for Pro (any coin or PayPal). Returns a checkout_url for the human to open. Needs an API key.', inputSchema: { type: 'object', properties: {} } },
]

function fileArg(v: unknown, label = 'file'): FileIn {
  const f = v as { name?: unknown; data?: unknown } | undefined
  if (!f || typeof f !== 'object' || typeof f.data !== 'string') throw new ToolError(`${label} must be {"name": "x.xlsx", "data": "<base64>"}`)
  return { name: safeName(f.name), data: f.data }
}

/** Run one engine tool with cloud-shaped arguments. */
export async function callTool(name: string, a: Record<string, any>, cfg: Config, limits: Limits): Promise<Record<string, unknown>> {
  const run = { bin: cfg.bin, maxBytes: limits.maxBytes, limits: cfg.sandbox }
  const sheet = typeof a.sheet === 'string' && a.sheet ? { sheet: a.sheet.slice(0, 100) } : {}
  switch (name) {
    case 'eval': {
      const fs = Array.isArray(a.formulas) ? a.formulas : typeof a.formula === 'string' ? [a.formula] : null
      if (!fs?.length) throw new ToolError('send formulas: ["=SUM(1,2,3)"]')
      if (fs.length > 200) throw new ToolError('at most 200 formulas per call')
      if (fs.some((f: unknown) => typeof f !== 'string' || f.length > 4000)) throw new ToolError('each formula must be a string under 4000 characters')
      const r = await runTool('eval', { formulas: fs }, [], null, run)
      return { results: r.result }
    }
    case 'read_range': {
      const f = fileArg(a.file)
      const r = await runTool('read_range', { path: f.name, ...(typeof a.range === 'string' ? { range: a.range } : {}), ...sheet, formulas: Boolean(a.formulas) }, [f], null, run)
      return { result: r.result }
    }
    case 'list_sheets': {
      const f = fileArg(a.file)
      const r = await runTool('list_sheets', { path: f.name }, [f], null, run)
      return { sheets: r.result }
    }
    case 'write_cells': {
      if (!a.cells || typeof a.cells !== 'object' || Array.isArray(a.cells)) throw new ToolError('send cells: {"A1": "10", "B1": "=A1*2"}')
      const entries = Object.entries(a.cells)
      if (!entries.length || entries.length > 5000) throw new ToolError('send between 1 and 5000 cells')
      const cells = Object.fromEntries(entries.map(([k, v]) => [k, String(v)]))
      const files = a.file ? [fileArg(a.file)] : []
      const name = files[0]?.name ?? safeName(a.name)
      const out = typeof a.format === 'string' ? withExt(name, a.format) : name
      const r = await runTool('write_cells', { path: name, cells, ...sheet, ...(out !== name ? { out } : {}) }, files, out, run)
      return { result: r.result, file: r.file }
    }
    case 'convert': {
      const f = fileArg(a.file)
      const to = String(a.to ?? '').toLowerCase().replace(/^\./, '')
      let out = withExt(f.name, to)
      if (out === f.name) out = out.replace(/(\.[^.]+)$/, '-converted$1')
      const r = await runTool('convert', { input: f.name, output: out, ...sheet }, [f], out, run)
      if (!r.file) throw new ToolError('the engine wrote no file', 422)
      return { file: r.file }
    }
    case 'ask': {
      // Checked in the engine: with the context's cells filled in when there are any.
      const evaluate = async (formula: string, cells: Record<string, string>, cell: string | null) => {
        if (!Object.keys(cells).length) {
          const r = await runTool('eval', { formulas: [formula] }, [], null, run)
          return String((r.result as any)?.[0]?.value ?? '')
        }
        const at = cell ?? (cells.Z999 === undefined ? 'Z999' : 'ZZ9999')
        const r = await runTool('write_cells', { path: 'ask.sker', cells: { ...cells, [at]: formula } }, [], null, run)
        return String((r.result as any)?.values?.[at] ?? '')
      }
      return { ...(await ask(a, cfg.ai, evaluate)) }
    }
  }
  throw new ToolError(`unknown tool ${name}`, 404)
}

export function createApp(store: Store, cfg: Config) {
  const app = new Hono<Env>()

  const keyFrom = (c: Context<Env>): string | null => {
    const auth = c.req.header('authorization') ?? ''
    const m = /^Bearer\s+(\S+)$/i.exec(auth)
    return m?.[1] ?? c.req.header('x-api-key') ?? c.req.query('key') ?? null
  }

  /** Who is calling: a key's plan, or anonymous by IP. A bad key is an error, not anonymous. */
  const caller = (c: Context<Env>): Caller => {
    const secret = keyFrom(c)
    if (secret) {
      const key = store.keyBySecret(secret)
      if (!key) throw new ToolError('unknown API key', 401)
      const plan: Plan = key.proUntil > Date.now() ? 'pro' : 'free'
      return { plan, key, subject: `k:${key.id}`, limits: cfg.limits[plan] }
    }
    return { plan: 'anon', key: null, subject: `ip:${c.get('ip')}`, limits: cfg.limits.anon }
  }

  const offer = (who: Caller) => ({
    plan: who.plan,
    limit: who.limits.calls,
    used: store.used(who.subject),
    resets: 'midnight UTC',
    next:
      who.plan === 'anon'
        ? { step: 'Get a free key (100 calls/day)', web: `${cfg.origin}/key`, api: `POST ${cfg.origin}/api/v1/keys {"email": "you@example.com"}` }
        : { step: `Pro: ${cfg.limits.pro.calls} calls/day for $${cfg.proUsd} per ${cfg.proDays} days`, web: `${cfg.origin}/upgrade`, api: `POST ${cfg.origin}/api/v1/upgrade (with your key)`, price_usd: cfg.proUsd, days: cfg.proDays },
  })

  const usage = (who: Caller) => ({
    plan: who.plan,
    email: who.key?.email ?? null,
    pro_until: who.key && who.key.proUntil > Date.now() ? new Date(who.key.proUntil).toISOString() : null,
    calls_today: store.used(who.subject),
    calls_per_day: who.limits.calls,
    max_file_bytes: who.limits.maxBytes,
  })

  const fail = (c: Context, e: unknown) => {
    if (e instanceof ToolError) return c.json({ error: e.message }, e.status as 400)
    console.error(e)
    return c.json({ error: 'something went wrong' }, 500)
  }

  // Client address: the dev2 edge (Caddy) sets X-Forwarded-For; the first hop is the client.
  app.use('*', async (c, next) => {
    const xff = (c.req.header('x-forwarded-for') ?? '').split(',')[0]?.trim()
    c.set('ip', xff || c.req.header('x-real-ip') || 'local')
    await next()
  })

  app.get('/healthz', (c) => c.json({ ok: true }))

  // ---- pages
  app.get('/', (c) => c.html(homePage(cfg)))
  app.get('/sheet', (c) => c.html(sheetPage(cfg)))
  app.get('/docs', (c) => c.html(docsPage(cfg)))
  app.get('/docs.md', (c) => c.text(docsMarkdown(cfg), 200, { 'content-type': 'text/markdown; charset=utf-8' }))
  app.get('/llms.txt', (c) => c.text(llmsTxt(cfg)))
  app.get('/pricing', (c) => c.redirect('/#pricing'))
  app.get('/key', (c) => c.html(keyPage(cfg, {})))
  app.post('/key', async (c) => {
    const form = await c.req.parseBody()
    const r = mint(c, form.email)
    if ('error' in r) return c.html(keyPage(cfg, { error: r.error, email: String(form.email ?? '') }), 400)
    return c.html(keyPage(cfg, { key: r.key }))
  })
  app.get('/upgrade', (c) => c.html(upgradePage(cfg, { paid: c.req.query('paid') === '1' })))
  app.post('/upgrade', async (c) => {
    const form = await c.req.parseBody()
    const key = store.keyBySecret(String(form.key ?? '').trim())
    if (!key) return c.html(upgradePage(cfg, { error: 'That key is not one of ours. Get a free key first, then upgrade it.' }), 400)
    try {
      const s = await checkout(key)
      return c.redirect(s.checkout_url, 303)
    } catch (e) {
      return c.html(upgradePage(cfg, { error: e instanceof ToolError ? e.message : 'CoinPay did not answer; try again in a minute.' }), 502)
    }
  })
  app.get('/robots.txt', (c) => c.text(`User-agent: *\nAllow: /\nSitemap: ${cfg.origin}/sitemap.xml\n`))
  app.get('/sitemap.xml', (c) =>
    c.body(`<?xml version="1.0" encoding="UTF-8"?>\n<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">${['/', '/sheet', '/docs', '/key', '/upgrade'].map((p) => `<url><loc>${cfg.origin}${p}</loc></url>`).join('')}</urlset>`, 200, { 'content-type': 'application/xml' }),
  )
  app.get('/.well-known/openwebring.json', () => descriptorResponse({ site: `${cfg.origin}/`, name: 'sk33p' }))

  // ---- keys + billing
  const mint = (c: Context<Env>, emailIn: unknown): { key: string } | { error: string } => {
    const email = validEmail(emailIn)
    if (!email) return { error: 'Enter a real email: it is where CoinPay sends receipts if you upgrade.' }
    if (!store.take(`mint:${c.get('ip')}`, cfg.mintsPerIp)) return { error: 'Too many keys from your address today. Try tomorrow.' }
    return { key: store.mintKey(email).key }
  }

  const checkout = async (key: Key) => {
    const cp = cfg.coinpay
    if (!cp) throw new ToolError('Payments are not set up on this server yet.', 503)
    const client = new CoinPay({ token: cp.apiKey, base: cp.baseUrl, fetch: cp.fetch ?? fetch })
    const ref = `pp_${randomBytes(9).toString('base64url')}`
    let session
    try {
      session = await client.createCheckoutSession({
        amount: cfg.proUsd,
        currency: 'USD',
        description: `sk33p Pro: ${cfg.limits.pro.calls} API/MCP calls a day for ${cfg.proDays} days`,
        customerEmail: key.email,
        accountId: key.id,
        property: new URL(cfg.origin).hostname,
        metadata: { key_id: key.id, product: 'pro', days: cfg.proDays, payment_ref: ref },
        successUrl: `${cfg.origin}/upgrade?paid=1`,
        cancelUrl: `${cfg.origin}/upgrade`,
        expiresInMinutes: 60,
      })
    } catch (e) {
      throw new ToolError(`CoinPay said ${e instanceof CoinPayError ? e.status : 'error'}: ${(e as Error).message.slice(0, 200)}`, 502)
    }
    if (!session?.id || !session.url) throw new ToolError('CoinPay returned no checkout session', 502)
    // Written before the buyer leaves: the webhook can beat the redirect.
    store.addPayment({ ref, keyId: key.id, sessionId: session.id, email: key.email, usd: cfg.proUsd, days: cfg.proDays })
    return { checkout_url: session.url, checkout_session_id: session.id, methods: session.methods ?? [], price_usd: cfg.proUsd, days: cfg.proDays }
  }

  app.post('/api/v1/keys', async (c) => {
    const body = await c.req.json().catch(() => ({}))
    const r = mint(c, (body as any).email)
    if ('error' in r) return c.json({ error: r.error }, 400)
    return c.json({ key: r.key, plan: 'free', calls_per_day: cfg.limits.free.calls, note: 'Shown once: keep it. Send it as Authorization: Bearer <key>.' }, 201)
  })

  app.get('/api/v1/me', (c) => {
    try {
      return c.json(usage(caller(c)))
    } catch (e) {
      return fail(c, e)
    }
  })

  app.post('/api/v1/upgrade', async (c) => {
    try {
      const who = caller(c)
      if (!who.key) throw new ToolError('send your API key (Authorization: Bearer sk33p_...); get one free at /key', 401)
      return c.json(await checkout(who.key))
    } catch (e) {
      return fail(c, e)
    }
  })

  app.post('/hooks/coinpay', async (c) => {
    const raw = await c.req.text()
    const cp = cfg.coinpay
    const header = c.req.header('x-coinpay-signature')
    if (!cp?.webhookSecret || !header || !verifyWebhook(raw, header, cp.webhookSecret, Date.now())) return c.json({ error: 'bad signature' }, 401)
    let payload: unknown
    try {
      payload = JSON.parse(raw)
    } catch {
      return c.json({ error: 'bad json' }, 400)
    }
    const ev = readWebhook(payload)
    const row = store.payment({ sessionId: ev.checkoutSessionId }) ?? store.payment({ ref: typeof ev.metadata?.payment_ref === 'string' ? ev.metadata.payment_ref : null })
    if (!row) return c.json({ ok: true })
    if (ev.paid) {
      if (store.settle(row.ref, ev.paymentId || null)) store.extendPro(row.keyId, row.days)
      return c.json({ ok: true, settled: true })
    }
    const status = ev.status || ev.type.replace(/^payment\./, '')
    if (status) store.setStatus(row.ref, status)
    return c.json({ ok: true })
  })

  // ---- engine API
  const metered = async (c: Context<Env>, tool: string, args: Record<string, any>) => {
    const who = caller(c)
    if (!store.take(who.subject, who.limits.calls)) return c.json({ error: `daily limit reached (${who.limits.calls} calls on ${who.plan})`, ...offer(who) }, 402)
    const out = await callTool(tool, args, cfg, who.limits)
    c.header('x-sk33p-plan', who.plan)
    c.header('x-sk33p-remaining', String(Math.max(0, who.limits.calls - store.used(who.subject))))
    return c.json(out)
  }

  const routes: Record<string, string> = { eval: 'eval', read: 'read_range', write: 'write_cells', sheets: 'list_sheets', convert: 'convert', ask: 'ask' }
  for (const [path, tool] of Object.entries(routes)) {
    app.post(`/api/v1/${path}`, async (c) => {
      try {
        const ct = c.req.header('content-type') ?? ''
        // Raw upload: curl --data-binary @budget.xlsx '.../api/v1/convert?name=budget.xlsx&to=csv'
        if (!ct.includes('json') && path !== 'eval' && path !== 'ask') {
          const buf = Buffer.from(await c.req.arrayBuffer())
          const q = c.req.query()
          const args: Record<string, any> = { ...q, file: { name: q.name ?? 'upload.xlsx', data: buf.toString('base64') } }
          if (path === 'write') args.cells = JSON.parse(q.cells ?? '{}')
          if (path === 'convert' || (path === 'write' && q.raw === '1')) {
            const who = caller(c)
            if (!store.take(who.subject, who.limits.calls)) return c.json({ error: `daily limit reached (${who.limits.calls} calls on ${who.plan})`, ...offer(who) }, 402)
            const out: any = await callTool(tool, args, cfg, who.limits)
            const f = out.file
            return c.body(Buffer.from(f.data, 'base64'), 200, { 'content-type': 'application/octet-stream', 'content-disposition': `attachment; filename="${f.name}"`, 'x-sk33p-plan': who.plan })
          }
          return await metered(c, tool, args)
        }
        const body = await c.req.json().catch(() => {
          throw new ToolError('send a JSON body')
        })
        return await metered(c, tool, body as Record<string, any>)
      } catch (e) {
        return fail(c, e)
      }
    })
  }

  // ---- remote MCP (streamable HTTP, stateless JSON responses)
  app.get('/mcp', (c) => c.json({ error: 'POST JSON-RPC here; see /docs#mcp' }, 405))
  app.post('/mcp', async (c) => {
    let msg: any
    try {
      msg = await c.req.json()
    } catch {
      return c.json({ jsonrpc: '2.0', id: null, error: { code: -32700, message: 'parse error' } })
    }
    if (Array.isArray(msg)) return c.json(await Promise.all(msg.map((m) => rpc(c, m))))
    if (msg?.id === undefined || msg?.id === null) return c.body(null, 202)
    return c.json(await rpc(c, msg))
  })

  const rpc = async (c: Context<Env>, m: any) => {
    const ok = (result: unknown) => ({ jsonrpc: '2.0', id: m.id, result })
    const toolText = (v: unknown, isError = false) => ok({ content: [{ type: 'text', text: typeof v === 'string' ? v : JSON.stringify(v) }], ...(isError ? { isError: true } : { structuredContent: v }) })
    switch (m.method) {
      case 'initialize':
        return ok({ protocolVersion: m.params?.protocolVersion ?? '2025-06-18', capabilities: { tools: {} }, serverInfo: { name: 'sk33p', version: '0.2.0' }, instructions: `Spreadsheet engine (344 Excel functions, .xlsx in and out). ask turns a question into one checked formula (c0mpute). Files go in and out as base64. Free: ${cfg.limits.free.calls} calls/day with a key from ${cfg.origin}/key; Pro via the upgrade tool.` })
      case 'ping':
        return ok({})
      case 'tools/list':
        return ok({ tools: [...TOOLS, ...ACCOUNT_TOOLS] })
      case 'tools/call': {
        const name = m.params?.name
        const args = m.params?.arguments ?? {}
        try {
          const who = caller(c)
          if (name === 'usage') return toolText(usage(who))
          if (name === 'upgrade') {
            if (!who.key) return toolText(`Get a free key at ${cfg.origin}/key and connect with it first.`, true)
            return toolText(await checkout(who.key))
          }
          if (!TOOLS.some((t) => t.name === name)) return { jsonrpc: '2.0', id: m.id, error: { code: -32602, message: `unknown tool ${name}` } }
          if (!store.take(who.subject, who.limits.calls)) return toolText({ error: `daily limit reached (${who.limits.calls} calls on ${who.plan})`, ...offer(who) }, true)
          return toolText(await callTool(name, args, cfg, who.limits))
        } catch (e) {
          return toolText(e instanceof ToolError ? e.message : 'something went wrong', true)
        }
      }
      default:
        return { jsonrpc: '2.0', id: m.id, error: { code: -32601, message: `method not found: ${m.method}` } }
    }
  }

  app.notFound((c) => (c.req.path.startsWith('/api/') ? c.json({ error: 'not found' }, 404) : c.html(messagePage(cfg, 'Not found', 'That page does not exist.'), 404)))
  app.onError((e, c) => {
    console.error(e)
    return c.req.path.startsWith('/api/') ? c.json({ error: 'something went wrong' }, 500) : c.html(messagePage(cfg, 'Something went wrong', 'Try again in a moment.'), 500)
  })
  return app
}

export function configFromEnv(env: Record<string, string | undefined> = process.env): Config {
  const n = (k: string, d: number) => (env[k] && Number.isFinite(Number(env[k])) ? Number(env[k]) : d)
  const coinpay =
    env.COINPAY_API_KEY && env.COINPAY_BUSINESS_ID
      ? { baseUrl: (env.COINPAY_API_URL ?? 'https://coinpayportal.com').replace(/\/+$/, '').replace(/\/api$/, ''), apiKey: env.COINPAY_API_KEY, businessId: env.COINPAY_BUSINESS_ID, webhookSecret: env.COINPAY_WEBHOOK_SECRET ?? '' }
      : null
  return {
    origin: (env.ORIGIN ?? 'https://sk33p.pwa.pit.world').replace(/\/+$/, ''),
    bin: env.SK33P_BIN ?? 'sk33p',
    limits: {
      anon: { calls: n('ANON_CALLS', DEFAULT_LIMITS.anon.calls), maxBytes: n('ANON_BYTES', DEFAULT_LIMITS.anon.maxBytes) },
      free: { calls: n('FREE_CALLS', DEFAULT_LIMITS.free.calls), maxBytes: n('FREE_BYTES', DEFAULT_LIMITS.free.maxBytes) },
      pro: { calls: n('PRO_CALLS', DEFAULT_LIMITS.pro.calls), maxBytes: n('PRO_BYTES', DEFAULT_LIMITS.pro.maxBytes) },
    },
    proUsd: n('PRO_USD', 9),
    proDays: n('PRO_DAYS', 30),
    sandbox: env.SANDBOX !== '0',
    coinpay,
    mintsPerIp: n('MINTS_PER_IP', 5),
    ai: env.ASK_DISABLED === '1' ? null : houseAi(env),
  }
}
