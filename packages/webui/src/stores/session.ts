// Session state: which server this console talks to, whether the last probe
// succeeded, and the identity the header shows.
//
// The transport is deliberately behind `gateway`/`probe()` so the PLANA RPC
// client can drive the SAME states (`connecting` / `connected` /
// `reconnecting` / `disconnected`) from its connection lifecycle without the
// footer or the pages changing.

import { defineStore } from "pinia";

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

export type ConnectionState = "idle" | "connecting" | "connected" | "reconnecting" | "disconnected";

interface SessionState {
  state: ConnectionState;
  serverUrl: string;
  configured: boolean;
  errorKind: ErrorKind | null;
  errorMessage: string | null;
  lastOkAt: number;
  latencyMs: number | null;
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
        // Re-probe the restored credential so every surface that reads the
        // session (the status pill, the settings line) tells the truth again
        // instead of wearing the refused attempt's "disconnected".
        await withUnauthorizedSuppressed(() => this.probe());
      } else {
        clearServerConfig();
        this.configured = false;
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
        await gateway.probe();
        this.state = "connected";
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
     *  ends the session (the connect surface returns with the address kept). */
    watchUnauthorized(): () => void {
      const previous = setUnauthorizedHandler(() => this.forgetToken());
      // The app unregisters when it unmounts, so a stale store never clears
      // a live session's token after a remount.
      return () => setUnauthorizedHandler(previous);
    },
    forgetToken(): void {
      clearServerConfig();
      this.configured = false;
      this.state = "idle";
      this.serverUrl = serverBaseUrl();
    },
    hasToken(): boolean {
      return serverToken().length > 0;
    },
  },
});
