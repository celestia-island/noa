// The login door's client: the family's discovery contract on the way
// IN (kirino's `LoginPolicy`, published at `/api/auth/methods`), and the
// relay callback's exchange on the way back.
//
// Two shapes, one door (the server decides; the console only mounts what the
// discovered policy says):
//
//   * `local` — the console's own connect card (server address + a token an
//     administrator minted). The policy carries `password: true`, exactly
//     what hikari's `hkLoginPlanFromDiscovery` reads as "mount the
//     credentials channel".
//   * `relay` — the browser is handed to the designated central login site
//     with the current console path as the return address (only when that
//     path is a same-origin path: `hkIsSameOriginPath`), and the central
//     site sends it back to the SPA landing route `/oauth/callback`, which
//     exchanges the pair through the API face and stores the session.
//
// The transport is plain `fetch` on purpose: the RPC client needs the very
// credential this module is still obtaining, and discovery is unauthenticated
// by design (a browser must learn the door before it holds a token).

import {
  hkIsSameOriginPath,
  hkRelayEntryHref,
  type HkLoginDiscovery,
} from "@celestia-island/hikari";

import type { LoginSession } from "@/bindings/login_session";
import { serverBaseUrl } from "@/api/gateway";

/** The three routes the server mounts outside the bearer layer
 *  (`server::auth_relay`). */
export const METHODS_PATH = "/api/auth/methods";
export const RELAY_BEGIN_PATH = "/api/auth/relay/begin";
export const RELAY_CALLBACK_PATH = "/api/auth/relay/callback";

/** The SPA landing route the central site returns the browser to
 *  (`AUTH_RELAY_REDIRECT_URL` on the server). A REAL path, not a hash route:
 *  the console is hash-routed, so the static front door's fallback answers it
 *  with the bundle and `App` reads the query off `location.search`. */
export const OAUTH_CALLBACK_ROUTE = "/oauth/callback";

/** Where a relay sign-in lands when the server named no return address. */
export const DEFAULT_LANDING = "/";

export class LoginDiscoveryError extends Error {
  constructor(
    message: string,
    readonly status: number,
  ) {
    super(message);
    this.name = "LoginDiscoveryError";
  }
}

/** Fetch the published login-policy document. Resolves with `null` when the
 *  server could not be reached or did not answer a document (an unreachable
 *  instance keeps the connect card with its own failure copy rather than a
 *  blank page). A relay-shaped document that fails hikari's runtime guard is
 *  likewise `null` — never a half-mounted flow. */
export async function fetchLoginPolicy(base = serverBaseUrl()): Promise<HkLoginDiscovery | null> {
  let response: Response;
  try {
    response = await fetch(base.replace(/\/+$/, "") + METHODS_PATH, {
      headers: { Accept: "application/json" },
      credentials: "include",
    });
  } catch {
    return null;
  }
  if (!response.ok) return null;
  const doc = (await response.json()) as unknown;
  if (typeof doc !== "object" || doc === null) return null;
  const mode = (doc as { mode?: unknown }).mode;
  if (mode !== "local" && mode !== "federated" && mode !== "relay") return null;
  // The document is kirino's; hikari's adapter ignores what it cannot read.
  return doc as HkLoginDiscovery;
}

/** Where a relay-mode click sends the browser: the relay entry with the
 *  return address appended, or `null` when the policy is not relay-shaped
 *  or names no usable entry (the card then stays disarmed rather than
 *  pointing at a door it cannot reach). */
export function relayBeginHref(
  policy: HkLoginDiscovery,
  returnTo: string | undefined,
): string | null {
  // Defence in depth: hikari trusts the document (the HOST validates it —
  // noa's server runs `LoginPolicy::validate` before publishing), but a
  // document that reached this browser off another path must still never
  // send it to a foreign origin. The entry has to be a same-origin absolute
  // path, exactly the rule the server's validator applies.
  const entry = policy.relay?.entry;
  if (typeof entry !== "string" || !hkIsSameOriginPath(entry)) return null;
  return hkRelayEntryHref(policy, returnTo);
}

/** The return address for THIS page load, or `undefined`: the hash route
 *  the console is on, as a same-origin path (`/merge-requests?repo=x` —
 *  the hash's content, which is where the console will land again). */
export function currentReturnAddress(): string | undefined {
  // The console is hash-routed: the hash IS the route. A real-path console
  // (no hash yet) returns the bare root, which hikari's same-origin rule
  // refuses (the root is where a sign-in lands anyway).
  const hash = window.location.hash.replace(/^#/, "");
  const candidate = hash.length > 1 ? hash : window.location.pathname + window.location.search;
  return hkIsSameOriginPath(candidate) ? candidate : undefined;
}

/** The relay callback's exchange: hand the `code`+`state` pair to the API
 *  face. The binding cookie rides along (`credentials: "include"`; its Path
 *  covers both relay routes). Resolves with the minted session, or rejects
 *  with the server's `{error, error_description}` envelope as a
 *  `LoginExchangeError`. */
export class LoginExchangeError extends Error {
  constructor(
    message: string,
    readonly code: string,
    readonly status: number,
  ) {
    super(message);
    this.name = "LoginExchangeError";
  }
}

export async function exchangeCallback(
  code: string,
  state: string,
  base = serverBaseUrl(),
): Promise<LoginSession> {
  const url = new URL(base.replace(/\/+$/, "") + RELAY_CALLBACK_PATH);
  url.searchParams.set("code", code);
  url.searchParams.set("state", state);
  let response: Response;
  try {
    response = await fetch(url, {
      headers: { Accept: "application/json" },
      credentials: "include",
    });
  } catch (cause) {
    throw new LoginExchangeError(
      cause instanceof Error ? cause.message : String(cause),
      "unreachable",
      0,
    );
  }
  const body = (await response.json().catch(() => null)) as Record<string, unknown> | null;
  if (response.ok && body && typeof body.token === "string" && body.token !== "") {
    const session = body as unknown as LoginSession;
    // The reply's landing still passes hikari's same-origin rule on the way
    // in: the server is authoritative, but a field off the wire is never
    // trusted blindly before it reaches a navigation. An unusable value
    // becomes `null` — the contract's "no address" (the console root).
    if (session.landing !== null && !hkIsSameOriginPath(session.landing)) {
      session.landing = null;
    }
    return session;
  }
  const code_ = typeof body?.error === "string" ? body.error : "relay_failed";
  const description =
    typeof body?.error_description === "string" && body.error_description !== ""
      ? body.error_description
      : response.statusText || "the sign-in could not be completed";
  throw new LoginExchangeError(description, code_, response.status);
}
