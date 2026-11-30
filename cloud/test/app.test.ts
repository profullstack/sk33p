import { describe, expect, test } from 'bun:test'
import { signWebhook } from '@profullstack/coinpay-onboard'
import { createApp, configFromEnv, type Config } from '../src/app.ts'
import { Store } from '../src/store.ts'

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
    const { json } = setup()
    const r = await json('/api/v1/eval', { formulas: ['=SUM(1,2,3)', '=PMT(5%/12,360,-300000)', 'POWER(2,10)'] })
    expect(r.status).toBe(200)
    expect(r.headers.get('x-sk33p-plan')).toBe('anon')
    const j: any = await r.json()
    expect(j.results.map((x: any) => x.value)).toEqual(['6', '1610.46486903642', '1024'])
    expect(r.headers.get('x-sk33p-remaining')).toBe('9')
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
    expect(names).toEqual(['eval', 'read_range', 'write_cells', 'list_sheets', 'convert', 'usage', 'upgrade'])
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

describe('pages', () => {
  test('home, docs, llms.txt, ring descriptor, healthz', async () => {
    const { req } = setup()
    const home = await (await req('/')).text()
    expect(home).toContain('Pricing')
    expect(home).toContain('$9')
    expect(home).toContain('data-webmcp')
    expect(await (await req('/docs')).text()).toContain('/api/v1/convert')
    expect(await (await req('/docs.md')).text()).toContain('## MCP')
    expect(await (await req('/llms.txt')).text()).toContain('# sk33p')
    expect((await req('/.well-known/openwebring.json')).status).toBe(200)
    expect(await (await req('/healthz')).json()).toEqual({ ok: true })
    expect((await req('/nope')).status).toBe(404)
  })
})
