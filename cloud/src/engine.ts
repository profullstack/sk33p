/**
 * Runs one sk33p MCP tool call in a fresh, resource-limited process.
 *
 * The engine keeps its state in singletons (one workbook per process), so every
 * call gets its own `sk33p mcp` in its own scratch directory: input files are
 * written there, the tool runs with paths relative to it, any output file is
 * read back, and the directory is removed. prlimit caps address space, CPU
 * seconds and file size so a hostile workbook cannot take the box down.
 */
import { mkdtemp, readFile, rm, writeFile, stat } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'

export type FileIn = { name: string; data: string }
export type FileOut = { name: string; data: string; bytes: number }

export class ToolError extends Error {
  constructor(message: string, readonly status = 400) {
    super(message)
  }
}

export const FORMATS = ['xlsx', 'sker', 'csv', 'tsv'] as const
export type Format = (typeof FORMATS)[number]

/** A file name safe to use inside the scratch dir: plain basename, known extension. */
export function safeName(name: unknown, fallback = 'workbook.xlsx'): string {
  const raw = typeof name === 'string' && name.trim() ? name.trim() : fallback
  const base = raw.split(/[\\/]/).pop() ?? ''
  const clean = base.replace(/[^A-Za-z0-9._-]/g, '_').replace(/^\.+/, '').slice(0, 80)
  const ext = clean.split('.').pop()?.toLowerCase() ?? ''
  if (!clean || !(FORMATS as readonly string[]).includes(ext)) throw new ToolError(`file name must end in .${FORMATS.join(', .')}`)
  return clean
}

export function withExt(name: string, to: string): string {
  if (!(FORMATS as readonly string[]).includes(to)) throw new ToolError(`format must be one of ${FORMATS.join(', ')}`)
  return name.replace(/\.[^.]+$/, '') + '.' + to
}

export type RunOptions = {
  bin: string
  timeoutMs?: number
  /** Largest file accepted in or produced, bytes. */
  maxBytes: number
  /** Use prlimit (Linux). Tests on other hosts can turn it off. */
  limits?: boolean
}

export type RunResult = { result: unknown; file?: FileOut }

/**
 * Call `tool` with `args`. `files` are written into the scratch dir first;
 * `outputName` (if set) is read back after the call.
 */
export async function runTool(tool: string, args: Record<string, unknown>, files: FileIn[], outputName: string | null, o: RunOptions): Promise<RunResult> {
  const dir = await mkdtemp(join(tmpdir(), 'sk33p-'))
  try {
    for (const f of files) {
      const buf = Buffer.from(f.data, 'base64')
      if (buf.length > o.maxBytes) throw new ToolError(`${f.name} is ${buf.length} bytes; your plan allows ${o.maxBytes}`, 413)
      await writeFile(join(dir, f.name), buf)
    }
    const line = JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'tools/call', params: { name: tool, arguments: args } }) + '\n'
    const cmd = o.limits === false ? [o.bin, 'mcp'] : ['prlimit', '--as=1610612736', '--cpu=20', `--fsize=${Math.max(o.maxBytes * 4, 8 << 20)}`, '--nproc=64', '--', o.bin, 'mcp']
    const proc = Bun.spawn(cmd, { cwd: dir, stdin: 'pipe', stdout: 'pipe', stderr: 'pipe', env: { PATH: '/usr/bin:/bin', HOME: dir, LANG: 'C.UTF-8' } })
    proc.stdin.write(line)
    proc.stdin.end()
    const timer = setTimeout(() => proc.kill(9), o.timeoutMs ?? 20_000)
    const [out, err, code] = await Promise.all([new Response(proc.stdout).text(), new Response(proc.stderr).text(), proc.exited])
    clearTimeout(timer)
    const first = out.split('\n').find((l) => l.trim().startsWith('{'))
    if (!first) throw new ToolError(code === 137 || code === 9 ? 'the engine ran out of time or memory on that input' : `the engine failed (${code}): ${err.slice(0, 300)}`, 422)
    const msg = JSON.parse(first)
    if (msg.error) throw new ToolError(String(msg.error.message ?? 'engine error'), 422)
    const r = msg.result ?? {}
    const text = r.content?.[0]?.text ?? ''
    if (r.isError) throw new ToolError(String(text || 'engine error'), 422)
    let result: unknown = r.structuredContent?.result ?? r.structuredContent
    if (result === undefined) {
      try {
        result = JSON.parse(text)
      } catch {
        result = text
      }
    }
    let file: FileOut | undefined
    if (outputName) {
      const p = join(dir, outputName)
      const s = await stat(p).catch(() => null)
      if (s) {
        if (s.size > o.maxBytes) throw new ToolError(`the result is ${s.size} bytes; your plan allows ${o.maxBytes}`, 413)
        file = { name: outputName, data: (await readFile(p)).toString('base64'), bytes: s.size }
      }
    }
    return { result, file }
  } finally {
    await rm(dir, { recursive: true, force: true })
  }
}
