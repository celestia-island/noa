// Session state: which server this console talks to, whether the last probe
// succeeded, and the identity the header shows.
//
// The transport is behind `gateway`: the store builds the RPC client per
// (address, token) through it, and once the server has ACCEPTED the credential
// the session's light follows the client's connection lifecycle
// (`connecting` / `connected` / `reconnecting` / `disconnected`) — the footer
// and the pages read the same states they always did.

import { defineStore } from "pinia";
import type { ConnectionStateEvent } from "@celestia-island/plana-rpc-client";

import {
  clearServerConfig,
  gateway,
  hasServerToken,
  serverBaseUrl,
  serverToken,
  setServerConfig,
  setUnauthorizedHandler,
  withUnauthorizedSuppressed,
} from "@/api/gateway";
import { GatewayError, type ErrorKind } from "@/api/types";
import type { MeResult } from "@/bindings";

export type ConnectionState = "idle" | "connecting" | "connected" | "reconnecting" | "disconnected";

/** The three global roles the server grants (`MeResult.role`). `me` types
 *  the field as a plain string because the wire contract is a string; this
 *  console narrows it, and an unknown role is never adopted. */
export type IdentityRole = "admin" | "operator" | "reader";

export interface SessionIdentity {
  name: string;
  role: IdentityRole;
}

interface SessionState {
  state: ConnectionState;
  serverUrl: string;
  configured: boolean;
  errorKind: ErrorKind | null;
  errorMessage: string | null;
  lastOkAt: number;
  latencyMs: number | null;
  /** The live client's transport tier (`ws` / `sse` / `poll`), as the
   *  footer's pill names it. */
  transportTier: string;
  /** Who this credential is on the server (`me`), or null while the
   *  identity is unknown -- a server that refuses or does not answer `me`
   *  leaves the header without one and the navigation ungated. */
  identity: SessionIdentity | null;
}

export const useSessionStore = defineStore("session", {
  state: (): SessionState => ({
    state: hasServerToken() ? "connecting" : "idle",
    serverUrl: serverBaseUrl(),
    configured: hasServerToken(),
    errorKind: null,
    errorMessage: null,
    lastOkAt: 0,
    latencyMs: null,
    transportTier: "ws",
    identity: null,
  }),
  getters: {
    connected: (state) => state.state === "connected",
    needsSetup: (state) => !state.configured,
  },
  actions: {
    /** Store a new address/token and probe it. The session only becomes
     *  `configured` once the server ACCEPTS the credential: the connect card
     *  must stay on screen (with its failure copy) when the token is wrong,
     *  instead of unmounting into a shell whose every page answers 401. A
     *  previously working session keeps its shell — Settings → Apply with a
     *  typo must not log the user out, it just reports the failure there. */
    async connect(base: string, token: string): Promise<boolean> {
      const wasConfigured = this.configured;
      const previous = { base: serverBaseUrl(), token: serverToken() };
      setServerConfig(base.trim(), token.trim());
      this.serverUrl = serverBaseUrl();
      // A new credential is a new identity: the header must not keep wearing
      // the previous server's `me` while this pair is probed, and a server
      // that refuses or cannot answer `me` keeps none -- an unknown identity
      // hides no admin row (see navGroupsFor). The restore branch below
      // re-probes, and that `connected` edge re-reads the restored identity.
      this.identity = null;
      // A new credential is a new client: the old socket authenticated as the
      // previous token, and a new address is not even its server.
      gateway.rebind(this.serverUrl);
      // The explicit probe owns its 401: the hook that ends a session on a
      // rejected token stays muted, so a working session survives a typo.
      const ok = await withUnauthorizedSuppressed(() => this.probe());
      if (ok) {
        this.configured = true;
      } else if (wasConfigured) {
        // The working credential goes back where it was: a refused re-apply
        // must not leave the rejected token in storage, where the very next
        // request would 401 and end the session.
        setServerConfig(previous.base, previous.token);
        this.serverUrl = previous.base;
        gateway.rebind(previous.base);
        // Re-probe the restored credential so every surface that reads the
        // session (the status pill, the settings line) tells the truth again
        // instead of wearing the refused attempt's "disconnected".
        await withUnauthorizedSuppressed(() => this.probe());
      } else {
        clearServerConfig();
        this.configured = false;
        // No credential, no client: nothing may keep dialing the refused pair.
        await gateway.disconnect();
      }
      return ok;
    },
    async probe(): Promise<boolean> {
      if (!hasServerToken()) {
        this.state = "idle";
        return false;
      }
      if (this.state === "connected") this.state = "reconnecting";
      else this.state = "connecting";
      const started = performance.now();
      try {
        // Binds the client to the stored server on the boot path (first use),
        // then times that one authenticated round trip.
        await gateway.probe();
        this.state = "connected";
        this.transportTier = gateway.client()?.transportTier ?? this.transportTier;
        this.errorKind = null;
        this.errorMessage = null;
        this.lastOkAt = Math.floor(Date.now() / 1000);
        this.latencyMs = Math.round(performance.now() - started);
        return true;
      } catch (error) {
        this.state = "disconnected";
        this.errorKind = error instanceof GatewayError ? error.kind : "unknown";
        this.errorMessage = error instanceof Error ? error.message : String(error);
        this.latencyMs = null;
        return false;
      }
    },
    /** Wire the gateway's 401 signal: a token the server rejects mid-session
     *  ends the session (the connect surface returns with the address kept),
     *  and let the client's connection lifecycle drive the session's light. */
    watchUnauthorized(): () => void {
      const previous = setUnauthorizedHandler(() => this.forgetToken());
      const unsubscribe = gateway.onState((event) => followConnection(this, event));
      // The app unregisters when it unmounts, so a stale store never clears
      // a live session's token after a remount, nor follows a client it no
      // longer owns.
      return () => {
        setUnauthorizedHandler(previous);
        unsubscribe();
      };
    },
    forgetToken(): void {
      clearServerConfig();
      this.configured = false;
      this.state = "idle";
      this.serverUrl = serverBaseUrl();
      // The identity belonged to the credential that is now gone.
      this.identity = null;
      // No credential, no client: drop its socket and its recovery ladder.
      void gateway.disconnect();
    },
    /** Read the connection identity once the server has ACCEPTED the
     *  credential. A courtesy read, not the session: a failure (or a server
     *  too old to answer `me`) leaves the header without an identity and the
     *  navigation ungated, and never ends a working session -- the read runs
     *  under the same 401 suppression as the explicit probe, so a credential
     *  Settings is still testing cannot clear a good token through a side
     *  read. A role the console does not know is not adopted (see
     *  normalizeIdentity): the admin rows are hidden on evidence, not on a
     *  guess. */
    async loadIdentity(): Promise<void> {
      if (!this.configured) return;
      try {
        const identity = normalizeIdentity(await withUnauthorizedSuppressed(() => gateway.me()));
        if (identity) this.identity = identity;
      } catch {
        /* no identity to show: the console renders without one */
      }
    },
    hasToken(): boolean {
      return serverToken().length > 0;
    },
  },
});

/** The client's lifecycle → the store's union. Until the server ACCEPTED the
 *  credential the explicit probe owns the verdict: a refused token still leaves
 *  the client a green light on the unauthenticated health probe of its poll
 *  tier, and that must never read as a session. `failed` (a first-ever dial
 *  that exhausted its rounds) is a disconnect; the tier rides along. */
function followConnection(session: SessionState, event: ConnectionStateEvent): void {
  if (!session.configured) return;
  session.state = event.state === "failed" ? "disconnected" : event.state;
  if (event.transportTier) session.transportTier = event.transportTier;
}

/** Narrow `me`'s answer onto the console's own role union. The generated
 *  contract spells `role` as a string (a server may add a role before this
 *  console learns it); an unrecognised role, or a nameless answer, is NOT
 *  adopted -- the nav gate must never hide an admin row on a guess. */
function normalizeIdentity(result: MeResult): SessionIdentity | null {
  const wire = result as { name?: unknown; role?: unknown };
  const name = typeof wire.name === "string" ? wire.name.trim() : "";
  const role = wire.role;
  if (name.length === 0) return null;
  if (role !== "admin" && role !== "operator" && role !== "reader") return null;
  return { name, role };
}
