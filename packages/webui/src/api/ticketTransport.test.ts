import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { Transport, WsChannel, WsCloseInfo } from "@celestia-island/tairitsu-transport";

import { createTicketTransport, mintRpcTicket, RPC_TICKET_PATH, withTicket } from "./ticketTransport";

// The one-time-ticket transport (L14663), pinned on the transport contract:
//
//   * the dial happens ONLY after the mint resolves, and the URL carries
//     `?ticket=` with the `token` query stripped (the bearer never rides
//     the URL);
//     MUT:ticket-not-token (M12) — keeping `?token=` in the dial URL turns
//     "dials only after the mint" red.
//   * the mint is a POST with the bearer in a HEADER to the mint route;
//   * a refused mint closes the channel with the mint's status, so the RPC
//     client falls back to the poll tier exactly as a refused upgrade does;
//   * every other member of the transport passes through untouched.

class FakeChannel implements WsChannel {
  readyState: "connecting" | "open" | "closing" | "closed" = "connecting";
  sent: string[] = [];
  closed: { code?: number; reason?: string } | null = null;
  private open: Array<() => void> = [];
  private message: Array<(d: string | ArrayBuffer) => void> = [];
  private closeCbs: Array<(i: WsCloseInfo) => void> = [];
  private error: Array<(e: unknown) => void> = [];
  send(frame: string | ArrayBuffer | ArrayBufferView | Blob): void {
    this.sent.push(String(frame));
  }
  close(code?: number, reason?: string): void {
    this.closed = { code, reason };
    this.readyState = "closed";
  }
  onOpen(cb: () => void): () => void {
    this.open.push(cb);
    return () => {};
  }
  onMessage(cb: (d: string | ArrayBuffer) => void): () => void {
    this.message.push(cb);
    return () => {};
  }
  onClose(cb: (i: WsCloseInfo) => void): () => void {
    this.closeCbs.push(cb);
    return () => {};
  }
  onError(cb: (e: unknown) => void): () => void {
    this.error.push(cb);
    return () => {};
  }
  fireOpen(): void {
    this.readyState = "open";
    for (const cb of this.open) cb();
  }
  fireMessage(d: string): void {
    for (const cb of this.message) cb(d);
  }
}

function fakeInner(): { transport: Transport; opened: string[]; channel: FakeChannel } {
  const channel = new FakeChannel();
  const opened: string[] = [];
  const request = vi.fn();
  const openSse = vi.fn();
  const transport: Transport = {
    request,
    openSse,
    openWs: (url: string) => {
      opened.push(url);
      return channel;
    },
  };
  return { transport, opened, channel };
}

describe("the ticket transport", () => {
  let fetchMock: ReturnType<typeof vi.fn>;
  beforeEach(() => {
    fetchMock = vi.fn();
    vi.stubGlobal("fetch", fetchMock);
  });
  afterEach(() => vi.unstubAllGlobals());

  it("rewrites the dial URL: ticket in, token out, everything else kept", () => {
    expect(withTicket("ws://noa.test/api/rpc?workspace=w1&token=secret", "t1")).toBe(
      "ws://noa.test/api/rpc?workspace=w1&ticket=t1",
    );
    expect(withTicket("ws://noa.test/api/rpc", "t1")).toBe("ws://noa.test/api/rpc?ticket=t1");
  });

  it("mints with the bearer in a header and nothing in the URL", async () => {
    fetchMock.mockResolvedValue(
      new Response(JSON.stringify({ ticket: "t".repeat(64), expires_in: 30 }), { status: 200 }),
    );
    const { ticket } = await mintRpcTicket("http://noa.test/", () => "secret");
    expect(ticket).toHaveLength(64);
    const [url, init] = fetchMock.mock.calls[0] as unknown as [string, RequestInit];
    expect(url).toBe("http://noa.test" + RPC_TICKET_PATH);
    expect(init.method).toBe("POST");
    expect(init.headers).toEqual({ Authorization: "Bearer secret", Accept: "application/json" });
    expect(url).not.toContain("secret");
  });

  it("dials only after the mint, carrying the ticket and not the token", async () => {
    let resolveMint!: (r: Response) => void;
    fetchMock.mockReturnValue(new Promise<Response>((r) => { resolveMint = r; }));
    const inner = fakeInner();
    const transport = createTicketTransport("http://noa.test", () => "secret", inner.transport);
    const channel = transport.openWs("ws://noa.test/api/rpc");
    // Synchronous return, still connecting, nothing dialled yet.
    expect(inner.opened).toEqual([]);
    expect(channel.readyState).toBe("connecting");
    const opens: number[] = [];
    channel.onOpen?.(() => opens.push(1));
    resolveMint(new Response(JSON.stringify({ ticket: "abc", expires_in: 30 }), { status: 200 }));
    await vi.waitFor(() => expect(inner.opened).toHaveLength(1));
    // MUT:ticket-not-token — a dial that kept `?token=` goes red here.
    expect(inner.opened[0]).toBe("ws://noa.test/api/rpc?ticket=abc");
    expect(inner.opened[0]).not.toContain("secret");
    // The real channel's edges reach the caller through the wrapper.
    inner.channel.fireOpen();
    expect(opens).toEqual([1]);
    expect(channel.readyState).toBe("open");
    channel.send("hello");
    expect(inner.channel.sent).toEqual(["hello"]);
  });

  it("closes with the mint's status when the mint is refused, dialling nothing", async () => {
    fetchMock.mockResolvedValue(new Response("", { status: 401 }));
    const inner = fakeInner();
    const transport = createTicketTransport("http://noa.test", () => "secret", inner.transport);
    const channel = transport.openWs("ws://noa.test/api/rpc");
    const closes: WsCloseInfo[] = [];
    channel.onClose((info) => closes.push(info));
    await vi.waitFor(() => expect(closes).toHaveLength(1));
    // MUT:mint-refusal-falls-back — swallowing the refusal (no close) goes
    // red: the client would wait on a channel that never opens.
    expect(closes[0]?.code).toBe(401);
    expect(inner.opened).toEqual([]);
    expect(channel.readyState).toBe("closed");
  });

  it("passes requests through and never hands SSE to the inner transport", async () => {
    // W935 S1: the HTTP lane (header-carried) passes through; the SSE tier
    // is answered with a channel that never dials — the client's SSE URL
    // carries the bearer in query mode, and noa has no /events route anyway.
    const inner = fakeInner();
    const transport = createTicketTransport("http://noa.test", () => "secret", inner.transport);
    await transport.request({ url: "http://noa.test/x", method: "GET" } as never);
    expect(inner.transport.request).toHaveBeenCalledTimes(1);
    // MUT:w935-sse-never-dialled — passing the URL to `inner.openSse`
    // (the pre-W935 line) makes this red.
    const sse = transport.openSse?.("http://noa.test/api/rpc/events?token=secret");
    expect(inner.transport.openSse).not.toHaveBeenCalled();
    expect(sse?.readyState).toBe("closed");
    // A caller that still subscribes is told at once, so the client falls
    // back to the poll tier instead of waiting on a stream that never opens.
    const errors: unknown[] = [];
    sse?.onError((e) => errors.push(e));
    await new Promise((r) => setTimeout(r, 0));
    expect(errors).toHaveLength(1);
  });
});
