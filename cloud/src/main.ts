import { footerHtml } from '@profullstack/footer'
import { createApp, configFromEnv } from './app.ts'
import { setFooters } from './page.ts'
import { Store } from './store.ts'

const cfg = configFromEnv()
const store = new Store(process.env.DB_PATH ?? `${process.env.DATA_DIR ?? '.'}/sk33p-cloud.db`)
const app = createApp(store, cfg)

// Footers: site footer, Profullstack webring row, pit.world footer last. Refreshed hourly; pages never wait.
const host = new URL(cfg.origin).hostname
const refresh = async () => {
  const ring = await footerHtml({ site: `${cfg.origin}/`, links: [{ label: 'Docs', href: '/docs' }, { label: 'Pricing', href: '/#pricing' }, { label: 'GitHub', href: 'https://github.com/profullstack/sk33p' }], since: 2026 }).catch(() => '')
  const pit = await fetch(`https://pit.world/snippets/footer.html?site=${encodeURIComponent(host)}`, { signal: AbortSignal.timeout(3000) })
    .then((r) => (r.ok ? r.text() : ''))
    .catch(() => '')
  setFooters({ ring, pit })
}
refresh()
setInterval(refresh, 60 * 60_000).unref?.()

const port = Number(process.env.PORT ?? 8811)
Bun.serve({ port, hostname: process.env.HOST ?? '0.0.0.0', fetch: app.fetch, idleTimeout: 255 }) // Ask waits up to 120 s on c0mpute; 255 is Bun's max
console.log(`sk33p cloud on :${port} (${cfg.origin}), payments ${cfg.coinpay ? 'on' : 'OFF'}, sandbox ${cfg.sandbox ? 'prlimit' : 'off'}`)
