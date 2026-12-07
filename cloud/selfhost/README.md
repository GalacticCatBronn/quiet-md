# Quiet sync server on your own Cloudflare account

Sync your Quiet folders through a server that runs on your own Cloudflare account. You don't need a Quiet account or a Google sign-in, and your files only pass through your account. The free Workers plan is enough. The design is in [docs/design/cloud-self-host.md](../../docs/design/cloud-self-host.md).

## The easy way: from the app

For now the app shows this only when started with `QUIET_SELFHOST=1` in its environment (the work goes on in the `feat/cloud-selfhost` branch). Without it, use `quiet sync deploy` or the Deploy button below.

Quiet (desktop) › Settings › Sync › **Your own server** › Deploy to Cloudflare:

1. **Open Cloudflare** opens the page that makes an API token with the right permissions filled in. Choose Continue, then Create Token, and copy it.
2. Paste the token and choose **Deploy**. It takes about a minute. This computer is then connected.
3. To add a phone, choose **Add Device** and scan the QR code with the Camera. To add another computer, paste the link from Add Device into the same page there.

From the command line, `quiet sync deploy --token-stdin < token.txt` does the same thing.

## The Deploy button

[![Deploy to Cloudflare](https://deploy.workers.cloudflare.com/button)](https://deploy.workers.cloudflare.com/?url=https://github.com/s1dashu/quiet-md/tree/main/cloud/selfhost)

Cloudflare copies this folder into a repository of yours and creates the D1 database. When it asks for `QUIET_KEY`, enter a long random secret of 16 characters or more, for example the output of `openssl rand -base64 32`. Then connect in Quiet with the address and key:

```
https://quiet-sync.<your-subdomain>.workers.dev/pair#<QUIET_KEY>
```

Paste that link in Settings › Sync › Your own server, or run `quiet sync connect`. Upgrade a server made this way with `quiet sync upgrade-server --token-stdin`, or by pulling this folder again.

## By hand with wrangler

```sh
cd cloud/selfhost
npx wrangler deploy                 # makes the D1 database on the first deploy
openssl rand -base64 32 | npx wrangler secret put QUIET_KEY
```

The server migrates its database itself on its first request. Nothing else needs to run.

## What it uses

| | Free plan |
|---|---|
| Worker requests | 100,000 a day; a device that syncs all day uses a few thousand |
| D1 (accounts, sessions, folder list) | 5 GB, 5 million reads a day |
| Durable Objects (each folder's history and the files) | SQLite storage: 5 GB in all; Quiet stops new uploads at 4 GB |
| R2 (optional, for more space) | 10 GB free; needs a payment method on the account. Add `{ "binding": "OBJECTS", "bucket_name": "quiet-sync-objects" }` under `r2_buckets`, or deploy from the app, which uses R2 when the account has it |

## Mainland China

`*.workers.dev` can't be reached from mainland China. Serve the server on a hostname of a domain you have on Cloudflare: Deploy in the app (or `quiet sync deploy --domain sync.example.com`) sets it up. By hand, add a Custom Domain to the Worker in the dashboard. The Cloudflare China Network needs an ICP filing and an Enterprise plan; without it, traffic from China goes to the nearest overseas location (usually Hong Kong, Tokyo or Singapore). See the design document, §4, for the measured latency.

## Security

- The key (`QUIET_KEY`, or the one made in the app) is the only way in. Devices exchange it once for their own session, which you can remove in Settings › Sync. **Change Key** replaces the key; connected devices stay connected.
- A device you add with **Add Device** never sees the key: it gets a one-time code that works for ten minutes.
- Only `https://app.quiet.md` may call the server from a browser (CORS); set `ALLOWED_ORIGINS` to change that.
- Lost every device and the key? Set a new `QUIET_KEY` in Cloudflare, then run `DELETE FROM selfhost WHERE k = 'key_hash'` on the D1 database `quiet-sync` (Cloudflare dashboard › D1 › Console).

`worker.js` is built from `cloud/api` by `npm run build:selfhost` in `cloud/`. Don't edit it by hand.
