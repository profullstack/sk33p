/**
 * Ask: a plain-language question about a sheet in, one checked formula out.
 *
 * House rule (2026-11-30): c0mpute first, then OpenAI / Anthropic (alternating,
 * via @profullstack/ai-providers) when c0mpute fails or times out. The fallback
 * exists only when a paid key is configured and AI_PAID_FALLBACK is not "off";
 * without one the router can reach c0mpute and nothing else.
 *
 * Every formula is run through the engine before it is returned: if it fails
 * or evaluates to an error value, the model gets the error and one more try.
 */
import { createAiProviders, extractJson } from '@profullstack/ai-providers'
import { ToolError } from './engine.ts'

export type AiRequest = { system: string; user: string }
export type AiAnswer = { text: string; model: string; provider: string }
/** The model call. Injected in tests; c0mputeAi() in production. */
export type AiFn = (req: AiRequest) => Promise<AiAnswer>
/** Evaluates `formula` at `cell` with the context's cells filled in; returns the display value. */
export type EvalFn = (formula: string, cells: Record<string, string>, cell: string | null) => Promise<string>

export const DEFAULT_MODELS = 'huihui_ai/qwen3.5-abliterated:4b,qwen3:4b'
export const MAX_QUESTION = 2000
export const MAX_CONTEXT = 12_000

export const SYSTEM = `You write ONE spreadsheet formula for SkeeptoEngine, an Excel-compatible engine with 344 functions (SUM, SUMIF(S), XLOOKUP, INDEX/MATCH, LET, FILTER, SORT, UNIQUE, TEXTJOIN, PMT, IRR, ROUND, IF, IFS, DATE, TEXT...).
Rules:
- Use A1 references to the cells shown in the context (column letters across, row numbers down). Never invent data that is not in the context.
- The engine has NO ^ operator: write POWER(x, n) instead.
- One formula only, starting with "=". No charts, macros, VBA, scripts or several steps.
- Do not reference the active cell itself (that would be circular).
Answer with JSON only, no prose and no code fences:
{"formula": "=...", "explanation": "what it does, at most 140 characters"}`

const PAID_KEYS = /^(OPENAI_API_KEY|ANTHROPIC_API_KEY|AI_OPENAI_MODEL|AI_ANTHROPIC_MODEL)$/

/**
 * c0mpute first; OpenAI then Anthropic only when a key is configured. With a
 * fallback, c0mpute gets a shorter timeout (default 45 s) so a waiting user is
 * actually helped by it; without one, c0mpute gets the full 120 s.
 */
export function houseAi(env: Record<string, string | undefined>, opts: { fetch?: typeof fetch } = {}): AiFn {
  const pick: Record<string, string> = {}
  for (const [k, v] of Object.entries(env)) if (v && (k.startsWith('C0MPUTE_') || PAID_KEYS.test(k))) pick[k] = v
  const paid = !/^(0|false|no|off)$/i.test(env.AI_PAID_FALLBACK ?? '') && Boolean(pick.OPENAI_API_KEY || pick.ANTHROPIC_API_KEY)
  if (!paid) {
    delete pick.OPENAI_API_KEY
    delete pick.ANTHROPIC_API_KEY
  }
  pick.C0MPUTE_MODELS ||= DEFAULT_MODELS
  const c0Timeout = Number(pick.C0MPUTE_TIMEOUT_MS) || (paid ? 45_000 : 120_000)
  pick.C0MPUTE_TIMEOUT_MS = String(c0Timeout)
  pick.AI_PAID_FALLBACK = paid ? 'on' : 'off'
  const f = opts.fetch ? { fetch: opts.fetch } : {}
  const router = createAiProviders({
    env: pick,
    paidFallback: paid,
    c0mpute: { timeoutMs: c0Timeout, ...f },
    openai: { timeoutMs: 60_000, ...f },
    anthropic: { timeoutMs: 60_000, ...f },
  })
  return async ({ system, user }) => {
    const r = await router.generateText({ system, user, json: true, maxTokens: 1500, temperature: 0.2, feature: 'sk33p-ask', ...(paid ? {} : { only: ['c0mpute'] }) } as any)
    if (!paid && r.provider !== 'c0mpute') throw new Error(`refusing an answer from ${r.provider}`)
    return { text: r.text, model: r.model, provider: r.provider }
  }
}

/** @deprecated name kept for callers; same as houseAi. */
export const c0mputeAi = houseAi

/** Pull {formula, explanation} out of what a small model wrote. */
export function parseAnswer(text: string): { formula: string; explanation: string } {
  const cleaned = text.replace(/<think>[\s\S]*?<\/think>/gi, '').replace(/<think>[\s\S]*$/i, '').trim()
  let obj: any
  try {
    obj = extractJson(cleaned)
  } catch {
    // A bare formula is acceptable too.
    const m = /`(=[^`\n]+)`/.exec(cleaned) ?? /^\s*(=\S[^\n]*)$/m.exec(cleaned)
    if (m) return { formula: tidy(m[1]!), explanation: '' }
    throw new Error('the answer was not JSON with a formula')
  }
  if (Array.isArray(obj)) obj = obj[0]
  const f = typeof obj?.formula === 'string' ? obj.formula : ''
  if (!f.trim()) throw new Error('the answer had no formula')
  const ex = typeof obj?.explanation === 'string' ? obj.explanation.replace(/\s+/g, ' ').trim() : ''
  return { formula: tidy(f), explanation: ex.length > 140 ? ex.slice(0, 139) + '…' : ex }
}

function tidy(f: string): string {
  let s = f.trim().replace(/^`+|`+$/g, '').trim()
  if (!s.startsWith('=')) s = '=' + s
  return s.slice(0, 4000)
}

const ERR = /^#(NULL!|DIV\/0!|VALUE!|REF!|NAME\?|NUM!|N\/A|SPILL!|CALC!|ERROR!?|FIELD!|BLOCKED!|CONNECT!|BUSY!|UNKNOWN!|GETTING_DATA)/i

export function isErrorValue(v: string): boolean {
  return ERR.test(v.trim())
}

const REF = /^[A-Z]{1,3}[1-9][0-9]{0,6}$/

/** The cells in the context's TSV block, as {"B2": "12.5"}. */
export function contextCells(context: string): Record<string, string> {
  const cells: Record<string, string> = {}
  let cols: string[] | null = null
  for (const line of context.split('\n')) {
    if (line.startsWith('\t')) {
      const head = line.split('\t').slice(1)
      cols = head.every((c) => /^[A-Z]{1,3}$/.test(c)) ? head : null
      continue
    }
    if (!cols) continue
    const parts = line.split('\t')
    if (!/^[1-9][0-9]{0,6}$/.test(parts[0] ?? '')) continue
    parts.slice(1).forEach((v, i) => {
      const col = cols![i]
      if (col && v !== '' && Object.keys(cells).length < 1000) cells[`${col}${parts[0]}`] = v.startsWith('=') ? `'${v}` : v
    })
  }
  return cells
}

export type AskInput = { question?: unknown; context?: unknown; sheet?: unknown; cell?: unknown }
export type AskResult = { formula: string; explanation: string; preview: string; model: string; provider: string }

export async function ask(a: AskInput, ai: AiFn | null, evaluate: EvalFn): Promise<AskResult> {
  const question = typeof a.question === 'string' ? a.question.trim().replace(/^\?\s*/, '') : ''
  if (!question) throw new ToolError('send a question, e.g. {"question": "sum of B2:B9 plus 8% tax"}')
  if (question.length > MAX_QUESTION) throw new ToolError(`the question is over ${MAX_QUESTION} characters`)
  const context = typeof a.context === 'string' ? a.context : ''
  if (context.length > MAX_CONTEXT) throw new ToolError(`context is over ${MAX_CONTEXT} characters; send the rows near the cell, not the whole sheet`)
  const sheet = typeof a.sheet === 'string' ? a.sheet.slice(0, 100) : ''
  const cellIn = typeof a.cell === 'string' ? a.cell.trim().toUpperCase() : ''
  const cell = REF.test(cellIn) ? cellIn : null
  if (!ai) throw new ToolError('Ask is not set up on this server yet (no c0mpute route).', 503)

  const cells = contextCells(context)
  let user = [sheet && `Sheet: ${sheet}`, cell && `The formula goes in cell ${cell}.`, context && `Context:\n${context}`, `Question: ${question}`].filter(Boolean).join('\n')
  let last = ''
  for (let attempt = 0; attempt < 2; attempt++) {
    let out: AiAnswer
    try {
      out = await ai({ system: SYSTEM, user })
    } catch (e) {
      throw new ToolError(`c0mpute did not answer: ${String((e as Error)?.message ?? e).slice(0, 200)}`, 502)
    }
    let formula = ''
    let explanation = ''
    try {
      ;({ formula, explanation } = parseAnswer(out.text))
      const preview = await evaluate(formula, cells, cell)
      if (isErrorValue(preview)) throw new Error(`it evaluates to ${preview}`)
      return { formula, explanation, preview, model: out.model, provider: out.provider }
    } catch (e) {
      last = `${formula ? formula + ': ' : ''}${String((e as Error)?.message ?? e).slice(0, 300)}`
      user += `\n\nYour previous answer did not work (${last}). Fix it and answer with the JSON again.`
    }
  }
  throw new ToolError(`no working formula for that question (${last})`, 422)
}
