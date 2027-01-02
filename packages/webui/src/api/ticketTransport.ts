// The one-time-ticket transport (L14663): wraps the browser transport so
// the RPC WebSocket dials with `?ticket=<one-time>` instead of
// `?token=<bearer>`.
//
// A browser cannot set headers on a WebSocket dial, which is why the RPC
// client's default carriage put the bearer in the URL — where the reverse
// proxy's access log recorded it. The ticket replaces that carriage: before
// the dial, this wrapper POSTs `/api/auth/rpc-ticket` with the bearer in a
// HEADER (the HTTP lane always could), and opens the socket with the ticket
// in the query. The server spends the ticket on the upgrade; the URL a proxy
// logs holds a single-use 30-second credential whose replay is worthless.
//
// `Transport.openWs` returns a channel SYNCHRONOUSLY, so the wrapper hands
// back a channel that is "connecting" until the mint resolves, then forwards
// every member of the real one. The RPC client already treats a channel
// without an `onOpen` edge as "not open yet" and queues frames for it, so
// the delay is invisible to it. If the mint fails, the channel closes with
// the mint's status as the code and the client falls back to the poll tier
// exactly as a refused upgrade does today.
//
// Everything else on the transport (HTTP request, SSE) passes through
// untouched: the HTTP lane carries the Bearer header and never had a
// problem; the console does not use SSE.

import {
  createBrowserTransport,
  type SseChannel,
  type Transport,
  type WsChannel,
  type WsCloseInfo,
  type WsFrame,
  type WsOptions,
  type WsReadyState,
} from "@celestia-island/tairitsu-transport";

import type { RpcTicket } from "@/bindings/rpc_ticket";

/** The mint route (`server::rpc_tickets::mint_route`). */
export const RPC_TICKET_PATH = "/api/auth/rpc-ticket";

/** Mint a ticket over the HTTP lane: the bearer in a header, the ticket in
 *  the reply. `base` is the console's server base URL. */
export async function mintRpcTicket(
  base: string,
  getToken: () => string | null,
): Promise<RpcTicket> {
  const token = getToken();
  if (!token) throw new Error("no credential to mint a ticket with");
  const response = await fetch(base.replace(/\/+$/, "") + RPC_TICKET_PATH, {
    method: "POST",
    headers: { Authorization: `Bearer ${token}`, Accept: "application/json" },
    credentials: "include",
  });
  if (!response.ok) {
    throw new Error(`ticket mint refused: ${response.status}`);
  }
  return (await response.json()) as RpcTicket;
}

/** Rewrite an RPC dial URL to carry `ticket` and drop any `token`. */
export function withTicket(url: string, ticket: string): string {
  const parsed = new URL(url);
  parsed.searchParams.delete("token");
  parsed.searchParams.set("ticket", ticket);
  return parsed.toString();
}

/** Throw when a URL about to be dialled still carries the bearer in its
 *  query. The whole point of ticket mode is that no URL does; this is the
 *  seatbelt in front of the dial, not the mechanism (the client is told
 *  `wsAuth: "header"` so it never puts one there). */
export function assertNoBearer(url: string): void {
  const params = new URL(url).searchParams;
  const token = params.get("token");
  if (token !== null && token !== "") {
    throw new Error(`refusing to dial a URL that carries the bearer in its query: ${new URL(url).pathname}`);
  }
}

/** A channel for a stream that must never be opened: already closed, so
 *  the client's SSE tier resolves `false` at once and falls back to poll. */
function neverDialSse(url: string): SseChannel {
  // The incoming URL DOES carry the bearer (the client's query carriage);
  // that is exactly why it is dropped rather than dialled. No assertion
  // here: the seatbelt is for URLs about to LEAVE, and this one never does.
  let _ = url;
  return {
    readyState: "closed",
    onOpen: () => () => {},
    onEvent: () => () => {},
    onError: (cb) => {
      queueMicrotask(() => cb(new Error("SSE is not offered in ticket mode; the poll tier carries the credential in a header")));
      return () => {};
    },
    close() {},
  };
}

/** A channel that forwards to a real one once it exists. Until then it is
 *  `connecting` and queues nothing: the RPC client only sends after the
 *  `onOpen` edge, which this channel fires exactly when the real one does. */
class DeferredChannel implements WsChannel {
  private real: WsChannel | null = null;
  private closed = false;
  private pendingClose: { code?: number; reason?: string } | null = null;
  private readonly openCbs: Array<() => void> = [];
  private readonly messageCbs: Array<(data: string | ArrayBuffer) => void> = [];
  private readonly closeCbs: Array<(info: WsCloseInfo) => void> = [];
  private readonly errorCbs: Array<(err: unknown) => void> = [];

  attach(real: WsChannel): void {
    this.real = real;
    for (const cb of this.openCbs) real.onOpen?.(cb);
    for (const cb of this.messageCbs) real.onMessage(cb);
    for (const cb of this.closeCbs) real.onClose(cb);
    for (const cb of this.errorCbs) real.onError(cb);
    if (this.closed) real.close(this.pendingClose?.code, this.pendingClose?.reason);
  }

  /** Fail before a real channel exists: a clean close with the mint's status. */
  fail(code: number, reason: string): void {
    this.closed = true;
    const info: WsCloseInfo = { code, reason, wasClean: false };
    for (const cb of this.closeCbs) cb(info);
  }

  get readyState(): WsReadyState {
    if (this.closed && !this.real) return "closed";
    return this.real?.readyState ?? "connecting";
  }

  send(frame: WsFrame): void {
    // The RPC client checks `readyState === "open"` before sending; a send
    // before the real channel exists would be a contract breach upstream.
    this.real?.send(frame);
  }

  close(code?: number, reason?: string): void {
    this.closed = true;
    if (this.real) {
      this.real.close(code, reason);
    } else {
      this.pendingClose = { code, reason };
    }
  }

  onOpen(cb: () => void): () => void {
    this.openCbs.push(cb);
    this.real?.onOpen?.(cb);
    return () => {
      const i = this.openCbs.indexOf(cb);
      if (i >= 0) this.openCbs.splice(i, 1);
    };
  }

  onMessage(cb: (data: string | ArrayBuffer) => void): () => void {
    this.messageCbs.push(cb);
    this.real?.onMessage(cb);
    return () => {
      const i = this.messageCbs.indexOf(cb);
      if (i >= 0) this.messageCbs.splice(i, 1);
    };
  }

  onClose(cb: (info: WsCloseInfo) => void): () => void {
    this.closeCbs.push(cb);
    this.real?.onClose(cb);
    return () => {
      const i = this.closeCbs.indexOf(cb);
      if (i >= 0) this.closeCbs.splice(i, 1);
    };
  }

  onError(cb: (err: unknown) => void): () => void {
    this.errorCbs.push(cb);
    this.real?.onError(cb);
    return () => {
      const i = this.errorCbs.indexOf(cb);
      if (i >= 0) this.errorCbs.splice(i, 1);
    };
  }
}

/** The browser transport with the WebSocket tier routed through a ticket.
 *  `base` is the console's server base URL (the mint route lives there);
 *  `inner` defaults to the browser transport and is injectable for tests. */
export function createTicketTransport(
  base: string,
  getToken: () => string | null,
  inner: Transport = createBrowserTransport(),
): Transport {
  return {
    request: (req) => inner.request(req),
    // noa serves no SSE route (`/api/rpc/events` does not exist), so the
    // client's SSE tier is a request that can only 404 — and in the client's
    // `query` carriage it was a request with the bearer in the URL (W935
    // S1). The transport answers with a channel that never dials: the
    // client sees a closed stream and settles on the poll tier, which
    // carries the Bearer in a HEADER (the HTTP lane always could). Nothing
    // is sent, so nothing can leak.
    openSse: (url) => neverDialSse(url),
    close: () => inner.close?.(),
    openWs(url: string, opts?: WsOptions): WsChannel {
      const channel = new DeferredChannel();
      void (async () => {
        try {
          const { ticket } = await mintRpcTicket(base, getToken);
          // The client hands its dial URL over WITH `?token=<bearer>` (its
          // default carriage, and the probe path always does); the ticket
          // replaces it — `withTicket` strips the token before the ticket
          // is joined — and the seatbelt then checks the URL that will
          // actually leave, not the one that came in.
          const dial = withTicket(url, ticket);
          assertNoBearer(dial);
          // The ticket rides the URL; no header credential is sent with it
          // (a browser cannot, and the ticket is the whole credential).
          channel.attach(inner.openWs(dial, opts));
        } catch (error) {
          const status = /^(?:ticket mint refused: )(\d+)$/.exec(
            error instanceof Error ? error.message : String(error),
          );
          channel.fail(status ? Number(status[1]) : 0, error instanceof Error ? error.message : String(error));
        }
      })();
      return channel;
    },
  };
}
