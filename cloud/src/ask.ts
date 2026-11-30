/**
 * Ask: a plain-language question about a sheet in, one checked formula out.
 *
 * The model runs on the c0mpute network only. The router is built from the
 * C0MPUTE_* variables alone with the paid fallback off, so OpenAI and
 * Anthropic are never constructed, whatever else is in the environment.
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

/** A router that can only ever reach c0mpute. */
export function c0mputeAi(env: Record<string, string | undefined>): AiFn {
  const only: Record<string, string> = {}
  for (const [k, v] of Object.entries(env)) if (k.startsWith('C0MPUTE_') && v) only[k] = v
  only.C0MPUTE_MODELS ||= DEFAULT_MODELS
  only.C0MPUTE_TIMEOUT_MS ||= '120000'
  only.AI_PAID_FALLBACK = 'off'
  const router = createAiProviders({ env: only, paidFallback: false })
  const timeoutMs = Number(only.C0MPUTE_TIMEOUT_MS) || 120_000
  return async ({ system, user }) => {
    const r = await router.generateText({ system, user, json: true, maxTokens: 1500, temperature: 0.2, feature: 'sk33p-ask', timeoutMs, only: ['c0mpute'] } as any)
    if (r.provider !== 'c0mpute') throw new Error(`refusing an answer from ${r.provider}`)
    return { text: r.text, model: r.model, provider: r.provider }
  }
}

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
