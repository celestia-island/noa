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
    /** Store a new address/token and probe it immediately. */
    async connect(base: string, token: string): Promise<boolean> {
      setServerConfig(base.trim(), token.trim());
      this.serverUrl = serverBaseUrl();
      this.configured = hasServerToken();
      return this.probe();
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
