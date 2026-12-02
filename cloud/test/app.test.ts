import { describe, expect, test } from 'bun:test'
import { signWebhook } from '@profullstack/coinpay-onboard'
import { createApp, configFromEnv, callTool, DEFAULT_LIMITS, type Config } from '../src/app.ts'
import { EXAMPLES } from '../src/page.ts'
import { Store } from '../src/store.ts'
import { contextCells, houseAi, parseAnswer, type AiFn, type AiRequest } from '../src/ask.ts'

// SK33P_BIN must point at a built sk33p (e.g. a release binary).
const BIN = process.env.SK33P_BIN ?? 'sk33p'
const SECRET = 'whsec_test'

function setup(over: Partial<Config> = {}) {
  const sessions: any[] = []
  const fakeFetch = (async (url: string, init: any) => {
    const body = JSON.parse(init.body)
    sessions.push({ url, body })
    return new Response(JSON.stringify({ session: { id: `cs_${sessions.length}`, url: `https://coinpayportal.com/checkout/cs_${sessions.length}`, methods: ['BTC', 'paypal'] } }), { status: 201, headers: { 'content-type': 'application/json' } })
  }) as unknown as typeof fetch
  const cfg: Config = {
    ...configFromEnv({ SK33P_BIN: BIN, SANDBOX: process.env.SANDBOX ?? '1', ORIGIN: 'https://sk33p.test' }),
    coinpay: { baseUrl: 'https://coinpayportal.com', apiKey: 'cp_test', businessId: 'biz', webhookSecret: SECRET, fetch: fakeFetch },
    ...over,
  }
  const store = new Store()
  const app = createApp(store, cfg)
  const req = (path: string, init: RequestInit & { ip?: string; key?: string } = {}) => {
    const headers = new Headers(init.headers)
    headers.set('x-forwarded-for', init.ip ?? '203.0.113.7')
    if (init.key) headers.set('authorization', `Bearer ${init.key}`)
    return app.request(path, { ...init, headers })
  }
  const json = (path: string, body: unknown, o: { ip?: string; key?: string } = {}) => req(path, { method: 'POST', body: JSON.stringify(body), headers: { 'content-type': 'application/json' }, ...o })
  return { app, store, cfg, req, json, sessions }
}

describe('engine API', () => {
  test('eval works without a key and reports remaining calls', async () => {
    const { json, cfg } = setup()
    const r = await json('/api/v1/eval', { formulas: ['=SUM(1,2,3)', '=PMT(5%/12,360,-300000)', 'POWER(2,10)'] })
    expect(r.status).toBe(200)
    expect(r.headers.get('x-sk33p-plan')).toBe('anon')
    const j: any = await r.json()
    expect(j.results.map((x: any) => x.value)).toEqual(['6', '1610.46486903642', '1024'])
    expect(r.headers.get('x-sk33p-remaining')).toBe(String(cfg.limits.anon.calls - 1))
  })

  test('anonymous quota answers 402 with the next step', async () => {
    const { json, cfg } = setup()
    for (let i = 0; i < cfg.limits.anon.calls; i++) expect((await json('/api/v1/eval', { formulas: ['=1'] })).status).toBe(200)
    const r = await json('/api/v1/eval', { formulas: ['=1'] })
    expect(r.status).toBe(402)
    const j: any = await r.json()
    expect(j.next.web).toBe('https://sk33p.test/key')
    // Another address still has its own quota.
    expect((await json('/api/v1/eval', { formulas: ['=1'] }, { ip: '198.51.100.9' })).status).toBe(200)
  })

  test('write a new xlsx, read it back, list sheets, convert to csv (JSON and raw)', async () => {
    const { json, req } = setup()
    const { key } = (await (await json('/api/v1/keys', { email: 'a@example.com' })).json()) as any
    const w: any = await (await json('/api/v1/write', { name: 'budget.xlsx', cells: { A1: 'qty', B1: 'price', A2: '4', B2: '12.5', C2: '=A2*B2' } }, { key })).json()
    expect(w.file.name).toBe('budget.xlsx')
    expect(w.file.bytes).toBeGreaterThan(100)
    const file = { name: 'budget.xlsx', data: w.file.data }
    const rd: any = await (await json('/api/v1/read', { file, range: 'A1:C2' }, { key })).json()
    expect(JSON.stringify(rd.result)).toContain('50')
    const sh: any = await (await json('/api/v1/sheets', { file }, { key })).json()
    expect(JSON.stringify(sh.sheets).length).toBeGreaterThan(2)
    const cv: any = await (await json('/api/v1/convert', { file, to: 'csv' }, { key })).json()
    expect(cv.file.name).toBe('budget.csv')
    expect(Buffer.from(cv.file.data, 'base64').toString()).toContain('qty')
    const raw = await req('/api/v1/convert?name=budget.xlsx&to=csv', { method: 'POST', body: Buffer.from(w.file.data, 'base64'), headers: { 'content-type': 'application/octet-stream' }, key })
    expect(raw.status).toBe(200)
    expect(raw.headers.get('content-disposition')).toContain('budget.csv')
    expect(await raw.text()).toContain('50')
  })

  test('rejects path tricks and unknown keys', async () => {
    const { json } = setup()
    const bad = await json('/api/v1/read', { file: { name: '../../etc/passwd', data: 'eA==' } })
    expect(bad.status).toBe(400)
    const unk = await json('/api/v1/eval', { formulas: ['=1'] }, { key: 'sk33p_nope' })
    expect(unk.status).toBe(401)
  })
})

describe('keys and Pro', () => {
  test('mint a key, upgrade through CoinPay, webhook turns it Pro', async () => {
    const { json, req, sessions, store } = setup()
    const mint = await json('/api/v1/keys', { email: 'Buyer@Example.com' })
    expect(mint.status).toBe(201)
    const { key } = (await mint.json()) as any
    expect(key).toStartWith('sk33p_')
    let me: any = await (await req('/api/v1/me', { key })).json()
    expect(me.plan).toBe('free')
    expect(me.email).toBe('buyer@example.com')

    const up: any = await (await json('/api/v1/upgrade', {}, { key })).json()
    expect(up.checkout_url).toContain('coinpayportal.com/checkout/cs_1')
    expect(sessions[0].body.amount).toBe(9)
    expect(sessions[0].body.customer_email).toBe('buyer@example.com')

    const event = JSON.stringify({ id: 'evt_1', type: 'payment.confirmed', data: { payment_id: 'pay_1', status: 'confirmed', checkout_session_id: up.checkout_session_id, metadata: {} } })
    const forged = await req('/hooks/coinpay', { method: 'POST', body: event, headers: { 'x-coinpay-signature': signWebhook(event, 'wrong') } })
    expect(forged.status).toBe(401)
    const ok = await req('/hooks/coinpay', { method: 'POST', body: event, headers: { 'x-coinpay-signature': signWebhook(event, SECRET) } })
    expect(ok.status).toBe(200)
    // A replay settles nothing twice.
    await req('/hooks/coinpay', { method: 'POST', body: event, headers: { 'x-coinpay-signature': signWebhook(event, SECRET) } })
    me = await (await req('/api/v1/me', { key })).json()
    expect(me.plan).toBe('pro')
    const days = (Date.parse(me.pro_until) - Date.now()) / 86_400_000
    expect(days).toBeGreaterThan(29.9)
    expect(days).toBeLessThan(30.1)
    expect(store.stats().paid).toBe(1)
  })

  test('mint limit per address and email validation', async () => {
    const { json, cfg } = setup()
    expect((await json('/api/v1/keys', { email: 'nope' })).status).toBe(400)
    for (let i = 0; i < cfg.mintsPerIp; i++) expect((await json('/api/v1/keys', { email: `u${i}@example.com` })).status).toBe(201)
    expect((await json('/api/v1/keys', { email: 'more@example.com' })).status).toBe(400)
  })

  test('web forms: /key shows the key once, /upgrade redirects to CoinPay', async () => {
    const { req } = setup()
    const page = await req('/key', { method: 'POST', body: new URLSearchParams({ email: 'web@example.com' }), headers: { 'content-type': 'application/x-www-form-urlencoded' } })
    const html = await page.text()
    const key = /sk33p_[A-Za-z0-9_-]{32}/.exec(html)?.[0]
    expect(key).toBeTruthy()
    const up = await req('/upgrade', { method: 'POST', body: new URLSearchParams({ key: key! }), headers: { 'content-type': 'application/x-www-form-urlencoded' } })
    expect(up.status).toBe(303)
    expect(up.headers.get('location')).toContain('coinpayportal.com/checkout/')
  })
})

describe('MCP', () => {
  test('initialize, tools/list, tools/call, usage', async () => {
    const { json } = setup()
    const rpc = async (method: string, params: unknown = {}, key?: string) => (await (await json('/mcp', { jsonrpc: '2.0', id: 1, method, params }, { key })).json()) as any
    expect((await rpc('initialize', { protocolVersion: '2025-06-18' })).result.serverInfo.name).toBe('sk33p')
    const names = (await rpc('tools/list')).result.tools.map((t: any) => t.name)
    expect(names).toEqual(['eval', 'read_range', 'write_cells', 'list_sheets', 'convert', 'ask', 'usage', 'upgrade'])
    const call = await rpc('tools/call', { name: 'eval', arguments: { formulas: ['=TEXTJOIN("-",TRUE,"a","b")'] } })
    expect(call.result.structuredContent.results[0].value).toBe('a-b')
    const usage = await rpc('tools/call', { name: 'usage', arguments: {} })
    expect(usage.result.structuredContent.calls_today).toBe(1)
    const up = await rpc('tools/call', { name: 'upgrade', arguments: {} })
    expect(up.result.isError).toBe(true)
    const note = await json('/mcp', { jsonrpc: '2.0', method: 'notifications/initialized' })
    expect(note.status).toBe(202)
  })
})

describe('showcase', () => {
  test('every homepage example evaluates without an error', async () => {
    const cfg = configFromEnv({ SK33P_BIN: BIN, SANDBOX: process.env.SANDBOX ?? '1' })
    const formulas = EXAMPLES.flatMap((g) => g.items.map(([f]) => f))
    expect(formulas.length).toBeGreaterThan(40)
    const out: any = await callTool('eval', { formulas }, cfg, DEFAULT_LIMITS.pro)
    const bad = out.results.filter((r: any) => !r.value || String(r.value).startsWith('#'))
    expect(bad).toEqual([])
  })
})

describe('pages', () => {
  test('home, docs, llms.txt, ring descriptor, healthz', async () => {
    const { req } = setup()
    const home = await (await req('/')).text()
    expect(home).toContain('Pricing')
    expect(home).toContain('$9')
    expect(home).toContain('data-webmcp')
    expect(await (await req('/docs')).text()).toContain('/api/v1/convert')
    const sheet = await (await req('/sheet')).text()
    expect(sheet).toContain('id="grid"')
    expect(sheet).toContain("api('write'")
    // The grid script must parse as shipped (it is a raw string, not type-checked).
    const js = [...sheet.matchAll(/<script>([\s\S]*?)<\/script>/g)].map((m) => m[1]).find((b) => b.includes('sk33p.sheet'))
    expect(js).toBeTruthy()
    expect(() => new Function(js!)).not.toThrow()
    expect(await (await req('/sitemap.xml')).text()).toContain('/sheet')
    expect(await (await req('/docs.md')).text()).toContain('## MCP')
    expect(await (await req('/llms.txt')).text()).toContain('# sk33p')
    expect((await req('/.well-known/openwebring.json')).status).toBe(200)
    expect((await req('/nope')).status).toBe(404)
  })

  test('free c0mpute backups: pricing card, FAQ and docs say what is and is not kept', async () => {
    const { req } = setup()
    const home = await (await req('/')).text()
    expect(home).toContain('Back up to c0mpute')
    expect(home).toContain('href="/docs#back-up-to-c0mpute-free"')
    expect(home).toContain('The hosted API keeps nothing')
    expect(home).toContain('Neither sk33p nor c0mpute can read them')
    const docs = await (await req('/docs.md')).text()
    expect(docs).toContain('## Back up to c0mpute (free)')
    expect(docs).toContain('256-bit symmetric encryption (XChaCha20-Poly1305) with an Argon2id key')
    expect(docs).toContain('sk33p login --token c0k_')
    expect(docs).not.toContain('ML-KEM')
    const html = await (await req('/docs')).text()
    expect(html).toContain('id="back-up-to-c0mpute-free"')
    expect(await (await req('/healthz')).json()).toEqual({ ok: true })
    expect((await req('/nope')).status).toBe(404)
  })
})

/** A stand-in for c0mpute: answers from a script, records every prompt. */
function fakeAi(...answers: string[]) {
  const calls: AiRequest[] = []
  const ai: AiFn = async (req) => {
    calls.push(req)
    const text = answers[Math.min(calls.length - 1, answers.length - 1)]!
    return { text, model: 'qwen3:4b', provider: 'c0mpute' }
  }
  return { ai, calls }
}

const CONTEXT = 'sheet: Budget\nactive cell: B4\nused range: A1:B3\ncells (tab separated; first field is the row number):\n\tA\tB\n1\tItem\tCost\n2\tDesk\t100\n3\tLamp\t50\n'

describe('ask', () => {
  test('question -> checked formula with a preview from the context cells', async () => {
    const { ai, calls } = fakeAi('<think>sum the costs then add tax</think>\n```json\n{"formula": "=SUM(B2:B3)*1.08", "explanation": "Adds the costs plus 8% tax"}\n```')
    const { json } = setup({ ai })
    const r = await json('/api/v1/ask', { question: '?total cost plus 8% tax', context: CONTEXT, sheet: 'Budget', cell: 'B4' })
    expect(r.status).toBe(200)
    expect(r.headers.get('x-sk33p-plan')).toBe('anon')
    expect(r.headers.get('x-sk33p-remaining')).toBe('9')
    const j: any = await r.json()
    expect(j).toEqual({ formula: '=SUM(B2:B3)*1.08', explanation: 'Adds the costs plus 8% tax', preview: '162', model: 'qwen3:4b', provider: 'c0mpute' })
    expect(calls).toHaveLength(1)
    expect(calls[0]!.system).toContain('NO ^ operator')
    expect(calls[0]!.user).toContain('Question: total cost plus 8% tax')
    expect(calls[0]!.user).toContain('cell B4')
    expect(calls[0]!.user).toContain('2\tDesk\t100')
  })

  test('without context the formula is checked with eval', async () => {
    const { ai } = fakeAi('{"formula": "POWER(2,10)", "explanation": "two to the tenth"}')
    const { json } = setup({ ai })
    const j: any = await (await json('/api/v1/ask', { question: '2 to the power 10' })).json()
    expect(j.formula).toBe('=POWER(2,10)')
    expect(j.preview).toBe('1024')
  })

  test('an invalid formula is retried once with the error, then 422', async () => {
    const bad = fakeAi('{"formula": "=NOSUCHFN(B2:B3)", "explanation": "x"}', '{"formula": "=SUM(B2:B3)", "explanation": "Adds the costs"}')
    const a = setup({ ai: bad.ai })
    const ok: any = await (await a.json('/api/v1/ask', { question: 'total', context: CONTEXT, cell: 'B4' })).json()
    expect(ok.formula).toBe('=SUM(B2:B3)')
    expect(ok.preview).toBe('150')
    expect(bad.calls).toHaveLength(2)
    expect(bad.calls[1]!.user).toContain('did not work (=NOSUCHFN(B2:B3)')

    const worse = fakeAi('{"formula": "=1/0", "explanation": "x"}', 'I cannot help with that.')
    const b = setup({ ai: worse.ai })
    const r = await b.json('/api/v1/ask', { question: 'divide by zero', context: CONTEXT })
    expect(r.status).toBe(422)
    expect(((await r.json()) as any).error).toContain('no working formula')
    expect(worse.calls).toHaveLength(2)
    expect(worse.calls[1]!.user).toContain('#DIV/0!')
  })

  test('metered like every tool: 402 when over, no model call', async () => {
    const { ai, calls } = fakeAi('{"formula": "=1+1", "explanation": "two"}')
    const { json, cfg } = setup({ ai })
    for (let i = 0; i < cfg.limits.anon.calls; i++) expect((await json('/api/v1/eval', { formulas: ['=1'] })).status).toBe(200)
    const r = await json('/api/v1/ask', { question: 'one plus one' })
    expect(r.status).toBe(402)
    const j: any = await r.json()
    expect(j.next.web).toBe('https://sk33p.test/key')
    expect(calls).toHaveLength(0)
  })

  test('no key uses the anonymous quota; a key uses its plan', async () => {
    const { ai } = fakeAi('{"formula": "=1+1", "explanation": "two"}')
    const { json, req, cfg } = setup({ ai })
    const anon = await json('/api/v1/ask', { question: 'one plus one' })
    expect(anon.status).toBe(200)
    expect(anon.headers.get('x-sk33p-plan')).toBe('anon')
    expect(anon.headers.get('x-sk33p-remaining')).toBe(String(cfg.limits.anon.calls - 1))
    const { key } = (await (await json('/api/v1/keys', { email: 'asker@example.com' })).json()) as any
    const keyed = await json('/api/v1/ask', { question: 'one plus one' }, { key })
    expect(keyed.headers.get('x-sk33p-plan')).toBe('free')
    expect(keyed.headers.get('x-sk33p-remaining')).toBe('99')
    expect(((await (await req('/api/v1/me', { key })).json()) as any).calls_today).toBe(1)
  })

  test('bad input, model down, Ask off', async () => {
    const { json } = setup({ ai: fakeAi('{}').ai })
    expect((await json('/api/v1/ask', { question: '' })).status).toBe(400)
    expect((await json('/api/v1/ask', { question: 'x', context: 'y'.repeat(20_000) })).status).toBe(400)
    const down = setup({
      ai: async () => {
        throw new Error('no free node')
      },
    })
    const r = await down.json('/api/v1/ask', { question: 'total' })
    expect(r.status).toBe(502)
    expect(((await r.json()) as any).error).toContain('no free node')
    const off = setup({ ai: null })
    expect((await off.json('/api/v1/ask', { question: 'total' })).status).toBe(503)
  })

  test('MCP ask tool', async () => {
    const { ai } = fakeAi('{"formula": "=SUM(B2:B3)", "explanation": "Adds the costs"}')
    const { json } = setup({ ai })
    const r: any = await (await json('/mcp', { jsonrpc: '2.0', id: 7, method: 'tools/call', params: { name: 'ask', arguments: { question: 'total', context: CONTEXT, cell: 'B4' } } })).json()
    expect(r.result.isError).toBeUndefined()
    expect(r.result.structuredContent).toMatchObject({ formula: '=SUM(B2:B3)', preview: '150', provider: 'c0mpute' })
    const usage: any = await (await json('/mcp', { jsonrpc: '2.0', id: 8, method: 'tools/call', params: { name: 'usage', arguments: {} } })).json()
    expect(usage.result.structuredContent.calls_today).toBe(1)
  })

  test('answer and context parsing', () => {
    expect(parseAnswer('<think>hmm {"formula": "=WRONG()"}</think>{"formula":"=A1*2","explanation":"double"}')).toEqual({ formula: '=A1*2', explanation: 'double' })
    expect(parseAnswer('Sure! `=SUM(A1:A3)`')).toEqual({ formula: '=SUM(A1:A3)', explanation: '' })
    expect(() => parseAnswer('<think>never closed {"formula": "=1"}')).toThrow()
    expect(parseAnswer(`{"formula":"SUM(A1)","explanation":"${'x'.repeat(300)}"}`).explanation.length).toBe(140)
    expect(contextCells(CONTEXT)).toEqual({ A1: 'Item', B1: 'Cost', A2: 'Desk', B2: '100', A3: 'Lamp', B3: '50' })
  })

  test('house rule: c0mpute only unless a paid fallback key is configured', async () => {
    // No paid key, or AI_PAID_FALLBACK=off: with c0mpute switched off nothing else is tried.
    for (const env of [{ C0MPUTE_DISABLED: '1' }, { C0MPUTE_DISABLED: '1', OPENAI_API_KEY: 'sk-x', AI_PAID_FALLBACK: 'off' }]) {
      const ai = houseAi(env)
      await expect(ai({ system: 's', user: 'u' })).rejects.toThrow()
    }
    const src = await Bun.file(new URL('../src/ask.ts', import.meta.url)).text()
    expect(src).not.toMatch(/from ['"](openai|@anthropic-ai\/sdk)['"]/)
  })

  test('house rule: falls back to OpenAI when c0mpute is unavailable and a key is set', async () => {
    const calls: string[] = []
    const answer = '{"formula":"=SUM(B2:B3)","explanation":"total"}'
    const fakeFetch = (async (url: string) => {
      calls.push(String(url))
      const body = {
        id: 'x', object: 'chat.completion', model: 'gpt-test',
        choices: [{ index: 0, message: { role: 'assistant', content: answer }, finish_reason: 'stop' }],
        output_text: answer, output: [{ type: 'message', content: [{ type: 'output_text', text: answer }] }],
        usage: { prompt_tokens: 1, completion_tokens: 1, total_tokens: 2, input_tokens: 1, output_tokens: 1 },
      }
      return new Response(JSON.stringify(body), { status: 200, headers: { 'content-type': 'application/json' } })
    }) as unknown as typeof fetch
    const ai = houseAi({ C0MPUTE_DISABLED: '1', OPENAI_API_KEY: 'sk-test' }, { fetch: fakeFetch })
    const r = await ai({ system: 's', user: 'u' })
    expect(r.provider).toBe('openai')
    expect(r.text).toContain('=SUM(B2:B3)')
    expect(calls.some((u) => u.includes('openai'))).toBe(true)
  })
})
