import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { SseChannel, Transport, WsChannel } from "@celestia-island/tairitsu-transport";
import { RpcClient } from "@celestia-island/plana-rpc-client";

import { createTicketTransport, assertNoBearer } from "./ticketTransport";

// W935 S1: in ticket mode NO URL that leaves the browser carries the
// bearer — not the WebSocket dial, not the SSE dial, not the poll tier.
// plana-rpc-client 0.2.0 builds its push-tier URLs with `?token=<bearer>`
// itself and hands them to the transport; the ticket transport is the seam
// that stops both. This drives the REAL client through the ticket transport
// with a recording inner transport and a mint stub, so what is asserted is
// what the client actually asks the transport to dial.

class RecordingChannel implements WsChannel {
  readyState: "connecting" | "open" | "closing" | "closed" = "connecting";
  send(): void {}
  close(): void { this.readyState = "closed"; }
  // The real client waits for the open edge before it dials the next tier;
  // fire it synchronously so the test observes the whole dial sequence.
  onOpen(cb: () => void): () => void {
    this.readyState = "open";
    cb();
    return () => {};
  }
  onMessage(): () => void { return () => {}; }
  onClose(): () => void { return () => {}; }
  onError(): () => void { return () => {}; }
}

/** Every URL the ticket transport asked the INNER transport to open or
 *  request — the only witness that matters for "nothing leaves with the
 *  bearer". */
function recorder() {
  const seen: { ws: string[]; sse: string[]; requests: string[] } = { ws: [], sse: [], requests: [] };
  const inner: Transport = {
    request: async (req) => {
      seen.requests.push(req.url);
      return new Response(JSON.stringify({ jsonrpc: "2.0", id: 1, result: {} }), { status: 200 });
    },
    openWs: (url: string) => {
      seen.ws.push(url);
      return new RecordingChannel();
    },
    openSse: (url: string) => {
      seen.sse.push(url);
      return {
        readyState: "open",
        onOpen: (cb: () => void) => {
          cb();
          return () => {};
        },
        onEvent: () => () => {},
        onError: () => () => {},
        close() {},
      } satisfies SseChannel;
    },
  };
  return { seen, inner };
}

const BEARER = "the-live-bearer-must-never-ride-a-url";

describe("ticket mode: no outbound URL carries the bearer", () => {
  let fetchMock: ReturnType<typeof vi.fn>;
  beforeEach(() => {
    fetchMock = vi.fn();
    vi.stubGlobal("fetch", fetchMock);
    fetchMock.mockResolvedValue(
      new Response(JSON.stringify({ ticket: "t".repeat(64), expires_in: 30 }), { status: 200 }),
    );
  });
  afterEach(() => vi.unstubAllGlobals());

  it("the real client's WS and SSE dials both carry no bearer through the ticket transport", async () => {
    const { seen, inner } = recorder();
    const client = new RpcClient({
      baseUrl: "http://noa.test",
      rpcPath: "/api/rpc",
      getToken: () => BEARER,
      transport: createTicketTransport("http://noa.test", () => BEARER, inner),
      local: false,
      heartbeatInterval: 60_000,
      pollIntervalMs: 60_000,
    });
    client.connect();
    // Let the mint resolve and the WS tier dial; the SSE tier runs in
    // parallel (the client races the push tiers).
    await vi.waitFor(() => expect(seen.ws.length).toBe(1), { timeout: 3_000 });
    await new Promise((r) => setTimeout(r, 150));
    await client.disconnect();

    // Every URL the client built for the inner transport — WS, SSE, poll —
    // is free of the bearer. MUT:w935-no-bearer-in-any-url — passing SSE
    // through to `inner.openSse` (the pre-W935 line) puts the bearer in
    // seen.sse[0] and goes red here.
    const every = [...seen.ws, ...seen.sse, ...seen.requests];
    expect(every.length).toBeGreaterThan(0);
    for (const url of every) {
      expect(url).not.toContain(BEARER);
      expect(url).not.toMatch(/[?&]token=/);
    }
    // The WS dial carried the TICKET instead.
    expect(seen.ws[0]).toContain("ticket=" + "t".repeat(64));
    // The SSE tier was NOT dialled at all (noa has no /events route; a
    // dial would 404 — but it would leave with the bearer in query mode).
    expect(seen.sse).toEqual([]);
  });

  it("the SSE tier cannot bypass: a closed stream makes the client settle on poll, whose requests carry the bearer in a header only", async () => {
    const { seen, inner } = recorder();
    const headers: Array<Record<string, string>> = [];
    const innerWithHeaders: Transport = {
      ...inner,
      request: async (req) => {
        headers.push((req.headers ?? {}) as Record<string, string>);
        seen.requests.push(req.url);
        return new Response(JSON.stringify({ jsonrpc: "2.0", id: 1, result: {} }), { status: 200 });
      },
    };
    const client = new RpcClient({
      baseUrl: "http://noa.test",
      rpcPath: "/api/rpc",
      getToken: () => BEARER,
      transport: createTicketTransport("http://noa.test", () => BEARER, innerWithHeaders),
      local: false,
      heartbeatInterval: 60_000,
      pollIntervalMs: 60_000,
    });
    client.connect();
    await vi.waitFor(() => expect(seen.ws.length).toBe(1), { timeout: 3_000 });
    await new Promise((r) => setTimeout(r, 150));
    await client.disconnect();
    expect(seen.sse).toEqual([]);
    for (const url of seen.requests) expect(url).not.toContain(BEARER);
    // Where the bearer IS allowed: a header on the HTTP lane.
    for (const h of headers) {
      const auth = h["Authorization"] ?? h["authorization"];
      if (auth !== undefined) expect(auth).toBe(`Bearer ${BEARER}`);
    }
  });

  it("assertNoBearer refuses a URL that carries the bearer and passes one that does not", () => {
    expect(() => assertNoBearer("http://x/api/rpc?token=secret")).toThrow(/refusing to dial/);
    expect(() => assertNoBearer("http://x/api/rpc?ticket=abc")).not.toThrow();
    expect(() => assertNoBearer("http://x/api/rpc")).not.toThrow();
  });
});
