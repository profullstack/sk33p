/** Keys, daily usage and CoinPay payments, in one SQLite file. */
import { Database } from 'bun:sqlite'
import { createHash, randomBytes } from 'node:crypto'

export type Plan = 'anon' | 'free' | 'pro'
export type Key = { id: string; email: string; proUntil: number; createdAt: number }
export type Payment = { ref: string; keyId: string; sessionId: string | null; days: number; status: string }

export const hashKey = (k: string) => createHash('sha256').update(k).digest('hex')
export const day = (now = Date.now()) => new Date(now).toISOString().slice(0, 10)

export class Store {
  readonly db: Database
  constructor(path = ':memory:') {
    this.db = new Database(path, { create: true })
    this.db.exec('PRAGMA journal_mode = WAL; PRAGMA busy_timeout = 5000;')
    this.db.exec(`
      CREATE TABLE IF NOT EXISTS keys (id TEXT PRIMARY KEY, hash TEXT UNIQUE NOT NULL, email TEXT NOT NULL, pro_until INTEGER NOT NULL DEFAULT 0, created_at INTEGER NOT NULL);
      CREATE INDEX IF NOT EXISTS keys_email ON keys(email);
      CREATE TABLE IF NOT EXISTS usage (subject TEXT NOT NULL, day TEXT NOT NULL, n INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (subject, day));
      CREATE TABLE IF NOT EXISTS payments (ref TEXT PRIMARY KEY, key_id TEXT NOT NULL, session_id TEXT UNIQUE, email TEXT, usd REAL NOT NULL, days INTEGER NOT NULL, status TEXT NOT NULL DEFAULT 'pending', payment_id TEXT, created_at INTEGER NOT NULL, settled_at INTEGER);
    `)
  }

  /** A new key; the secret is returned once and only its hash is kept. */
  mintKey(email: string, now = Date.now()): { key: string; id: string } {
    const key = `sk33p_${randomBytes(24).toString('base64url')}`
    const id = `k_${randomBytes(8).toString('base64url')}`
    this.db.query('INSERT INTO keys (id, hash, email, created_at) VALUES (?, ?, ?, ?)').run(id, hashKey(key), email, now)
    return { key, id }
  }

  keyBySecret(secret: string): Key | null {
    const r: any = this.db.query('SELECT id, email, pro_until, created_at FROM keys WHERE hash = ?').get(hashKey(secret))
    return r ? { id: r.id, email: r.email, proUntil: r.pro_until, createdAt: r.created_at } : null
  }

  keyById(id: string): Key | null {
    const r: any = this.db.query('SELECT id, email, pro_until, created_at FROM keys WHERE id = ?').get(id)
    return r ? { id: r.id, email: r.email, proUntil: r.pro_until, createdAt: r.created_at } : null
  }

  /** Add `days` of Pro, starting from now or from the end of the current Pro period. */
  extendPro(id: string, days: number, now = Date.now()): number {
    const k = this.keyById(id)
    if (!k) return 0
    const until = Math.max(now, k.proUntil) + days * 86_400_000
    this.db.query('UPDATE keys SET pro_until = ? WHERE id = ?').run(until, id)
    return until
  }

  used(subject: string, now = Date.now()): number {
    const r: any = this.db.query('SELECT n FROM usage WHERE subject = ? AND day = ?').get(subject, day(now))
    return r?.n ?? 0
  }

  /** Count one call if it fits under `limit`; false when the day's quota is spent. */
  take(subject: string, limit: number, now = Date.now()): boolean {
    const d = day(now)
    return this.db.transaction(() => {
      const n = this.used(subject, now)
      if (n >= limit) return false
      this.db.query('INSERT INTO usage (subject, day, n) VALUES (?, ?, 1) ON CONFLICT(subject, day) DO UPDATE SET n = n + 1').run(subject, d)
      return true
    })()
  }

  addPayment(p: { ref: string; keyId: string; sessionId: string; email: string; usd: number; days: number }, now = Date.now()): void {
    this.db.query('INSERT INTO payments (ref, key_id, session_id, email, usd, days, created_at) VALUES (?, ?, ?, ?, ?, ?, ?)').run(p.ref, p.keyId, p.sessionId, p.email, p.usd, p.days, now)
  }

  payment(by: { sessionId?: string | null; ref?: string | null }): Payment | null {
    const r: any = by.sessionId
      ? this.db.query('SELECT * FROM payments WHERE session_id = ?').get(by.sessionId)
      : by.ref
        ? this.db.query('SELECT * FROM payments WHERE ref = ?').get(by.ref)
        : null
    return r ? { ref: r.ref, keyId: r.key_id, sessionId: r.session_id, days: r.days, status: r.status } : null
  }

  /** Mark paid once; true only for the call that settled it. */
  settle(ref: string, paymentId: string | null, now = Date.now()): boolean {
    const r = this.db.query("UPDATE payments SET status = 'paid', settled_at = ?, payment_id = COALESCE(?, payment_id) WHERE ref = ? AND status != 'paid'").run(now, paymentId, ref)
    return r.changes === 1
  }

  setStatus(ref: string, status: string): void {
    this.db.query("UPDATE payments SET status = ? WHERE ref = ? AND status != 'paid'").run(status, ref)
  }

  stats(): { keys: number; pro: number; paid: number; callsToday: number } {
    const now = Date.now()
    const q = (sql: string, ...a: any[]) => (this.db.query(sql).get(...a) as any)?.n ?? 0
    return {
      keys: q('SELECT COUNT(*) n FROM keys'),
      pro: q('SELECT COUNT(*) n FROM keys WHERE pro_until > ?', now),
      paid: q("SELECT COUNT(*) n FROM payments WHERE status = 'paid'"),
      callsToday: q("SELECT COALESCE(SUM(n),0) n FROM usage WHERE day = ? AND subject NOT LIKE 'mint:%'", day(now)),
    }
  }
}
