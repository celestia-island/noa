# Deployment

The deployment shape of noa-server: single binary + single redb database + a systemd unit.
Production instances are overseen by malkuth.

## The deployment trio

1. **Artifact**: the output of `cargo build --release --locked --bin noa-server` is copied to the
   deploy path (atomic replace: write `<bin>.new` first, then rename), with sha256 verified on
   both sides;
2. **Health retry**: after startup, poll `/api/v1/*` (401 = process alive and auth working);
3. **Rollback**: keep the previous artifact path; `mv` back + restart.

## Environment variables (Class-A bootstrap config → 0600 env file)

| Variable | Description |
|---|---|
| `NOA_API_TOKEN` | bootstrap admin token; **empty / all-whitespace refuses startup** |
| `NOA_MIRROR_ENABLED` | mirror scheduling switch |
| `NOA_MIRROR_INTERVAL_SECS` | wave interval (default 900) |
| `NOA_MIRROR_SCRATCH_DIR` | scratch root (e.g. `/var/lib/noa/mirror-cache`) |
| `NOA_MIRROR_GH_TOKEN` | GitHub write credential for back-flow / canary (the default `token_env` name) |
| `NOA_MIRROR_GH_TOKEN_ENV` | overrides the env-var name holding the credential (defaults to the one above) |
| `AUTH_RELAY_ISSUER` | **Login door (relay).** The central login site (the family's relay source). Setting any `AUTH_RELAY_*` switches the console from the token card to the central-login card.
| `AUTH_RELAY_CLIENT_ID` | this instance's registered client id at the source |
| `AUTH_RELAY_CLIENT_SECRET` | optional; absent = public client (PKCE is then the only proof) |
| `AUTH_RELAY_REDIRECT_URL` | the console's SPA landing page the source returns the browser to; its path must end in `/callback` (noa's console listens on `/oauth/callback`) |
| `AUTH_RELAY_AUTHORIZE_URL` / `_TOKEN_URL` / `_USERINFO_URL` | **required**: noa performs no OIDC discovery — authorize and token endpoints must be given outright, or the server refuses to start |
| `AUTH_RELAY_SCOPES` | space-separated, default `openid profile email` |
| `AUTH_RELAY_RETURN_PARAM` | default `return_to` |
| `AUTH_RELAY_RETURN_ORIGINS` | comma-separated exact origins the return address may point at; never empty |
| `NOA_AUTH_RELAY_DEFAULT_ROLE` | role a NEW relay identity takes once the user table is non-empty (`admin`\|`operator`\|`reader`, default `reader`); the first relay user on an empty table bootstraps as `admin` |

Credentials only enter the deployment surface (0600 env / systemd LoadCredential), never the DB,
the git tree, or docs.

## Login door (relay / token)

The console's sign-in door has two shapes and the SERVER decides which, publishing kirino's `LoginPolicy` on `GET /api/auth/methods` (unauthenticated — the browser must learn the door before it holds a credential):

- **token** (no `AUTH_RELAY_*` set): the console's own connect card — server address + a token an administrator minted (`users.create`). The document is `local` with a password channel.
- **relay** (`AUTH_RELAY_*` set): the family's central-login card — ONE "Celestia" row on hikari's `HkLoginFlow`, exactly the card a.celestia.world and the other relayed consoles show. The document is `relay` (`password: false`, no methods, `relay: { entry, return_param }`).

The relay browser leg: the click sends the browser to the server's own entry `GET /api/auth/relay/begin?return_to=<console path>` (same-origin paths only), which parks a one-time `state` + PKCE S256 verifier + nonce server-side, binds the attempt to this browser through the HttpOnly `noa_oauth_flow` cookie, and redirects to the central site's authorize endpoint. The central site returns the browser to the console's SPA landing route `GET /oauth/callback?code=…&state=…` (`AUTH_RELAY_REDIRECT_URL`; the static front door answers it with the bundle). That page fetches the API face `GET /api/auth/relay/callback` (the binding cookie rides along), which spends the state, verifies the binding, exchanges the code and reads the identity — all kirino's protocol core, nothing hand-written — maps it onto a user row keyed by the relay-vouched email's local part, and answers a minted registry token plus the landing path.

- The three routes live OUTSIDE the bearer layer next to `/api/health`; every other route keeps the bearer wall. `/api/health` reports the posture as `"auth": "relay" | "token"`.
- **Roles**: the first relay identity on an EMPTY user table bootstraps as `admin`; every later one takes `NOA_AUTH_RELAY_DEFAULT_ROLE` (default `reader`). An existing row keeps its role across re-logins (the token rotates). `NOA_API_TOKEN` remains the machine credential.
- An INCOMPLETE relay configuration is a startup error naming the variable — never a quiet fall back to the token card.
- The static front door must serve `/oauth/callback` with the console bundle (the nginx vhost's SPA fallback already does) and proxy `/api/` to noa-server; the binding cookie needs `X-Forwarded-Proto: https` from the proxy to carry `Secure`.

## Content-Security-Policy

The console ships a CSP baseline as a `<meta http-equiv>` in its skeleton (`packages/webui/index.html`, pinned by `src/csp.test.ts`):

```
default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self'; connect-src 'self'; object-src 'none'; base-uri 'self'; form-action 'self'
```

- The console is same-origin only (its own `/assets`, `/api` for REST and the WebSocket, the favicon), so every directive is `'self'`; there is no remote origin and no inline script or style block in the build, so `script-src` is strict.
- `style-src` keeps `'unsafe-inline'` for the three label swatches that set a `style` attribute from script (`LabelCreateForm`, `LabelsView`, `MrLabels`); it is the only `unsafe-` token in the policy.
- `connect-src 'self'` covers the same-origin WebSocket dial (CSP3 matches the scheme-upgraded self origin for `ws:`/`wss:`).

**The header half (deployment).** A meta tag cannot carry `frame-ancestors` (and ignores `report-uri`/`sandbox`), so the reverse proxy in front of the console adds the full header — the meta stays as the baseline for any deployment that forgets to. For the daemon nginx vhost (`location /` that serves the static bundle):

```nginx
# inside the server block serving the console, on the static location only (the
# /api/ proxy_pass location is the server's own answer and needs no CSP):
add_header Content-Security-Policy "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self'; connect-src 'self'; object-src 'none'; base-uri 'self'; form-action 'self'; frame-ancestors 'none'" always;
add_header X-Content-Type-Options "nosniff" always;
add_header Referrer-Policy "strict-origin-when-cross-origin" always;
```

`nginx -t && nginx -s reload`; then in a browser on `https://noa.celestia.world/`: the sign-in card renders styled, the DevTools console shows no "Refused to …" line, signing in lands on the dashboard (the RPC WebSocket upgraded — `connect-src` passed), and the document is framed by nothing (`frame-ancestors`). Rollback: remove the two `add_header` lines and reload; the meta baseline stays in the bundle.

## systemd unit

```ini
[Service]
EnvironmentFile=/etc/noa/noa-server.env
ExecStart=/usr/local/bin/noa-server --host 0.0.0.0 --port 3016
Restart=on-failure
```

- Listens on `0.0.0.0` (family-node convention: bearer auth on all routes + write-role
  enforcement, a safe exposure surface);
- After changing env: `systemctl daemon-reload && systemctl restart`; verify that
  `tr '\0' '\n' < /proc/$MAINPID/environ` contains the new keys;
- Production instances are overseen by malkuth (acquire the deployment-exclusivity claim before
  touching deploy paths).

## Ports and domains

Port allocation lives in the workspace ledger (`_ledger/ports-and-domains.md`); the production
instance is 3016, with the nginx front door doing TLS termination on top.

## Multiple instances

redb is a single-file store — one instance, one database file. Multiple instances = multiple
directories, multiple ports (e.g. the `chest-demo` and production-chest dual-instance mode);
cross-instance config transport goes through RPC import / export, never config-file copies.

## Backup & restore

The whole server state = the redb file + the scratch dir + env (credentials are **deliberately excluded** — restoring credentials is re-provisioning, never copying).

```bash
# export (admin; live is fine — the write lock makes the copy consistent)
curl -X POST -H "Authorization: Bearer $ADMIN" -H "Content-Type: application/json" \
  -d '{"out": "/srv/noa-backup/nightly"}' \
  http://127.0.0.1:3016/api/v1/admin/export

# artifacts: noa.redb (consistent snapshot) + {job}.bundle (cloneable per-repo
# file) + manifest.json (sha256)

# restore (offline — restore before the database ever opens)
noa-server --db-path /new/noa.redb --import-state /srv/noa-backup/nightly --port 3016
```

Restore verifies every artifact's sha256 first (a half-corrupt backup writes nothing); an existing scratch is kept (it may be ahead — the next wave reconciles). **The acceptance gate is the drill**: export → restore on another machine → serve → reconcile. A systemd timer for scheduled exports is recommended.

## Post-deploy verification

```bash
# Auth and readiness
curl -s -o /dev/null -w '%{http_code}\n' http://127.0.0.1:3016/api/v1/prs   # expect 401
# Mirror wave
curl -X POST -H "Authorization: Bearer $T" -H "Content-Type: application/json" \
  -d '{"job":"noa"}' http://127.0.0.1:3016/api/v1/mirror/run               # expect 202
```

Mirror details and back-flow semantics: see [Mirroring and Back-flow](../guide/mirror.md).