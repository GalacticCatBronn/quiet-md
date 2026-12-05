// A sync server on someone's own Cloudflare account (docs/design/cloud-self-host.md),
// `MODE=selfhost`: one person, no Google, no Apple, no Quiet account. A device
// shows the server key (or a one-time pairing code another device made) once
// and gets a session like any other; from then on everything is the service's
// own code under one user id, `u_owner`.
//
// Here: the key and pairing codes (`POST /v1/auth/pair`, `/v1/pair`,
// `/v1/selfhost/key`), the server's part of `/v1/status`, D1 migrating itself
// (the SQL is in migrations.gen.ts), the hourly work without a Cron, CORS for
// the web client, and the two pages a browser may land on (`/`, `/pair`).

import { P, type NewKey, type PairCode, type PairSignIn, type ServerInfo, type SignedIn } from "../../shared/api";
import { newSession } from "./auth";
import { isDoBucket } from "./blobs";
import type { Env } from "./env";
import { body, fail, newId, now, sha256hex } from "./http";
import { clientIp, limitSignIn } from "./limiter";
import { MIGRATIONS } from "./migrations.gen";

export const OWNER = "u_owner";
/** A key someone typed when deploying is refused below this (they're told why). */
export const MIN_KEY = 16;
const PAIR_MINUTES = 10;
/** Under the free plan's Durable Objects storage (5 GB) / R2 (10 GB), so nobody is billed by surprise. */
export const DEFAULT_QUOTA = { do: 4 * 1024 ** 3, r2: 9 * 1024 ** 3 };

export const selfhost = (env: Env) => env.MODE === "selfhost";

/** `qk_` and 52 base32 characters: 256 random bits. */
export const newKey = () => `qk_${newId("")}${newId("")}`.slice(0, 55);

// ---- D1 migrating itself ----

let migrated: Promise<void> | null = null;

/** Applies the migrations D1 hasn't had, once per isolate; wrangler's own table, so either may run them. */
export function migrate(env: Env): Promise<void> {
  migrated ??= run(env).catch((e) => { migrated = null; throw e; });
  return migrated;
}

/** The statements of a migration file: comments gone, split at `;` ending a line. */
export function statements(sql: string): string[] {
  return sql.split("\n").map((l) => l.replace(/--.*$/, "")).join("\n").split(/;\s*(?:\n|$)/).map((s) => s.trim()).filter(Boolean);
}

async function applied(env: Env): Promise<Set<string>> {
  const read = async () => new Set((await env.DB.prepare("SELECT name FROM d1_migrations").all<{ name: string }>()).results.map((r) => r.name));
  // Read first: one round trip on every isolate's first request but the very first's.
  try { return await read(); } catch {
    await env.DB.prepare("CREATE TABLE IF NOT EXISTS d1_migrations (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT UNIQUE, applied_at TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP)").run();
    return read();
  }
}

async function run(env: Env) {
  for (let tries = 0; ; tries++) {
    const done = await applied(env);
    const todo = MIGRATIONS.filter((m) => !done.has(m.name));
    if (!todo.length) return;
    try {
      // One migration, one transaction (a batch): applied whole and recorded, or not at all.
      for (const m of todo) await env.DB.batch([...statements(m.sql).map((s) => env.DB.prepare(s)), env.DB.prepare("INSERT INTO d1_migrations (name) VALUES (?)").bind(m.name)]);
      return;
    } catch (e) {
      // Another isolate got there first: read again.
      if (tries >= 2) throw e;
    }
  }
}

// ---- the key ----

async function setting(env: Env, k: string): Promise<string | null> {
  return (await env.DB.prepare("SELECT v FROM selfhost WHERE k = ?").bind(k).first<{ v: string }>())?.v ?? null;
}

/** Which key the server goes by: one set from the app (D1) first, else QUIET_KEY. */
export async function keyState(env: Env): Promise<{ hash: string | null; state: ServerInfo["key"] }> {
  // Before the first migration (a status that didn't wait for it) there is no table, and no key set from the app.
  // Only that: any other failure must not fall back to QUIET_KEY, which a new key replaced.
  const hash = await setting(env, "key_hash").catch((e) => { if (/no such table/i.test(String(e))) return null; throw e; });
  if (hash) return { hash, state: "set" };
  const k = env.QUIET_KEY?.trim();
  if (!k) return { hash: null, state: "missing" };
  if (k.length < MIN_KEY) return { hash: null, state: "weak" };
  return { hash: await sha256hex(k), state: "set" };
}

/** Same length strings compared without stopping at the first difference. */
function same(a: string, b: string): boolean {
  if (a.length !== b.length) return false;
  let d = 0;
  for (let i = 0; i < a.length; i++) d |= a.charCodeAt(i) ^ b.charCodeAt(i);
  return d === 0;
}

/** Replaces the key (the old one, QUIET_KEY too, stops working at once); returns the new one, shown once. */
export async function setKey(env: Env, key: string, by: string) {
  const t = now();
  await env.DB.batch([
    env.DB.prepare("INSERT OR REPLACE INTO selfhost (k, v) VALUES ('key_hash', ?)").bind(await sha256hex(key)),
    env.DB.prepare("INSERT OR REPLACE INTO selfhost (k, v) VALUES ('key_set_at', ?)").bind(String(t)),
    env.DB.prepare("INSERT INTO audit (user_id, kind, detail, time) VALUES (?, 'key', ?, ?)").bind(OWNER, by, t),
  ]);
}

/** The one account, made the first time a device pairs. */
async function owner(env: Env) {
  let u = await env.DB.prepare("SELECT id, email, name, picture, plan FROM users WHERE id = ?").bind(OWNER).first<any>();
  if (!u) {
    await env.DB.prepare("INSERT OR IGNORE INTO users (id, email, name, picture, plan, quota_bytes, created_at) VALUES (?, '', 'Quiet', NULL, 'self', ?, ?)").bind(OWNER, quota(env), now()).run();
    u = await env.DB.prepare("SELECT id, email, name, picture, plan FROM users WHERE id = ?").bind(OWNER).first<any>();
  }
  return u as { id: string; email: string; name: string; picture: string | null; plan: string };
}

export function storage(env: Env): ServerInfo["storage"] { return !env.OBJECTS || isDoBucket(env.OBJECTS) ? "do" : "r2"; }

export function quota(env: Env): number {
  const q = Number(env.QUOTA_BYTES);
  return Number.isSafeInteger(q) && q > 0 ? q : DEFAULT_QUOTA[storage(env)];
}

/** `POST /v1/auth/pair`: the server key or a pairing code for a session of this device. */
export async function pair(env: Env, req: Request): Promise<SignedIn> {
  const ip = clientIp(req);
  await limitSignIn(env, ip);
  const b = await body<PairSignIn>(req);
  const secret = typeof b?.secret === "string" ? b.secret.trim() : "";
  if (!secret || secret.length > 200) fail("bad_request", "secret");
  const app = req.headers.get(P.headers.app) ?? "";
  if (secret.startsWith("qp_")) {
    const hash = await sha256hex(secret), t = now();
    // Used once: whoever marks it first has it.
    const r = await env.DB.prepare("UPDATE pair_codes SET used_at = ? WHERE hash = ? AND used_at IS NULL AND expires_at > ?").bind(t, hash, t).run();
    if (r.meta.changes !== 1) fail("unauthorized", "this pairing code was used already or has expired; make a new one on a device that's connected");
    return newSession(env, await owner(env), b, app, ip, " pair");
  }
  const k = await keyState(env);
  if (k.state === "weak") fail("forbidden", `the server's key (QUIET_KEY) is shorter than ${MIN_KEY} characters; set a longer one in Cloudflare and try again`);
  if (!k.hash) fail("forbidden", "the server has no key yet: set QUIET_KEY in Cloudflare (Workers › quiet-sync › Settings › Variables and Secrets)");
  if (!same(await sha256hex(secret), k.hash!)) fail("unauthorized", "that isn't this server's key");
  return newSession(env, await owner(env), b, app, ip, " key");
}

/** `POST /v1/pair`: a one-time code for another device, from one that's connected. */
export async function pairCode(env: Env, base: string, session: string): Promise<PairCode> {
  const code = `qp_${newId("")}`, t = now(), expires = t + PAIR_MINUTES * 60_000;
  await env.DB.batch([
    env.DB.prepare("DELETE FROM pair_codes WHERE expires_at < ?").bind(t - 86_400_000),
    env.DB.prepare("INSERT INTO pair_codes (hash, created_at, expires_at, by_session) VALUES (?, ?, ?, ?)").bind(await sha256hex(code), t, expires, session.slice(0, 16)),
  ]);
  return { code, link: `${base}/pair#${code}`, expires };
}

/** `POST /v1/selfhost/key`: a new key from a connected device. */
export async function rotate(env: Env, base: string): Promise<NewKey> {
  const key = newKey();
  await setKey(env, key, "rotated");
  return { key, link: `${base}/pair#${key}` };
}

export async function info(env: Env): Promise<ServerInfo> {
  return { version: env.SERVER_VERSION ?? "dev", storage: storage(env), region: env.LOCATION_HINT || "auto", key: (await keyState(env)).state, quota: quota(env) };
}

// ---- hourly work without a Cron ----

let lastDue = 0;
/** What the hourly Cron hands out, run at most hourly from requests instead (a free account's five Crons may be taken). */
export function lazyDue(env: Env, ctx: ExecutionContext, due: (env: Env) => Promise<void>) {
  const t = now();
  if (t - lastDue < 3_600_000) return;
  lastDue = t;
  ctx.waitUntil(due(env).catch((e) => console.error("due", e)));
}

// ---- CORS (the web client on app.quiet.md) ----

export function allowedOrigin(env: Env, req: Request): string | null {
  const o = req.headers.get("Origin");
  if (!o) return null;
  const list = (env.ALLOWED_ORIGINS ?? "https://app.quiet.md").split(",").map((s) => s.trim().replace(/\/$/, "")).filter(Boolean);
  return list.includes(o) ? o : null;
}

const CORS_HEADERS = "Authorization, Content-Type, Quiet-Protocol, Quiet-App, Quiet-Object, Quiet-Device";

export function preflight(env: Env, req: Request): Response {
  const o = allowedOrigin(env, req);
  if (!o) return new Response(null, { status: 403 });
  return new Response(null, { status: 204, headers: { "Access-Control-Allow-Origin": o, "Access-Control-Allow-Methods": "GET, POST, PUT, PATCH, DELETE", "Access-Control-Allow-Headers": CORS_HEADERS, "Access-Control-Max-Age": "86400", Vary: "Origin" } });
}

export function withCors(env: Env, req: Request, r: Response): Response {
  const o = allowedOrigin(env, req);
  if (!o || r.status === 101) return r;
  const h = new Headers(r.headers);
  h.set("Access-Control-Allow-Origin", o);
  h.set("Access-Control-Expose-Headers", "Quiet-Object, Retry-After");
  h.append("Vary", "Origin");
  return new Response(r.body, { status: r.status, statusText: r.statusText, headers: h });
}

// ---- pages ----

const esc = (s: string) => s.replace(/[&<>"']/g, (c) => `&#${c.charCodeAt(0)};`);

function page(title: string, inner: string): Response {
  const html = `<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>${esc(title)}</title>
<style>body{font:15px/1.55 -apple-system,BlinkMacSystemFont,"Segoe UI",system-ui,sans-serif;max-width:560px;margin:56px auto;padding:0 20px;color:#1f2329;background:#fff}h1{font-size:22px;margin:0 0 6px}p{margin:10px 0}.muted{color:#646a73}code{font:13px ui-monospace,Menlo,monospace;background:#f2f3f5;padding:1px 5px;border-radius:4px}dl{display:grid;grid-template-columns:auto 1fr;gap:4px 16px;margin:18px 0}dt{color:#646a73}dd{margin:0}.bad{color:#d83931}@media(prefers-color-scheme:dark){body{background:#1b1b1f;color:#e6e6e6}.muted,dt{color:#9a9ca3}code{background:#2a2b30}}</style></head><body>${inner}</body></html>`;
  return new Response(html, { headers: { "Content-Type": "text/html; charset=utf-8", "Cache-Control": "no-store", "Content-Security-Policy": "default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'", "Referrer-Policy": "no-referrer", "X-Frame-Options": "DENY" } });
}

/** `/`: what this is and how to connect; nothing of the person's. */
export async function home(env: Env, base: string): Promise<Response> {
  const s = await info(env);
  const key = s.key === "set" ? "set" : s.key === "weak" ? `<span class="bad">too short (QUIET_KEY needs ${MIN_KEY}+ characters)</span>` : `<span class="bad">not set: add the secret QUIET_KEY in Cloudflare</span>`;
  return page("Quiet sync server", `<h1>Quiet sync server</h1><p class="muted">Your own sync service for <a href="https://quiet.md">Quiet</a>, on your Cloudflare account. Notes sync through here between your devices; there is no account to sign in to.</p>
<dl><dt>Address</dt><dd><code>${esc(base)}</code></dd><dt>Version</dt><dd>${esc(s.version)}</dd><dt>Server key</dt><dd>${key}</dd><dt>Storage</dt><dd>${s.storage === "r2" ? "R2" : "Durable Objects"}, up to ${(s.quota / 1024 ** 3).toFixed(0)} GB</dd><dt>Region</dt><dd>${esc(s.region)}</dd></dl>
<p><b>Connect a device:</b> in Quiet, open Settings › Sync › Your own server › Connect, and paste <code>${esc(base)}/pair#</code> followed by the server key, or a pairing link made on a device that's already connected (Add a device).</p>
<p class="muted">Lost the key? Make a new one on a connected device (Settings › Sync › Change server key), or set a new QUIET_KEY in Cloudflare and run <code>DELETE FROM selfhost WHERE k = 'key_hash'</code> on the D1 database quiet-sync.</p>`);
}

/** `/pair#…`: someone opened a pairing link in a browser; the part after # never reaches here. */
export function pairPage(): Response {
  return page("Connect to Quiet", `<h1>Open this link in Quiet</h1><p>This is a link to connect a device to a Quiet sync server. Copy this page's address (all of it, with the part after #) and paste it in Quiet: Settings › Sync › Your own server › Connect.</p><p class="muted">On iPhone or iPad, scan the code shown in Quiet on your computer with the Camera instead, and choose Open in Quiet.</p>`);
}
