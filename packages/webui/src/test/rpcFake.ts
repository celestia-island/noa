// The recording stand-in for the PLANA RPC client, shared by every suite that
// mounts a page or drives the session store. It answers each call from a
// swappable responder (the server's REAL envelope shapes, or the RpcError a
// refusal wears) and records (method, params) so a test can pin what the
// gateway sent — the role `fetch` stubs played under the REST adapter.

import {
  RpcError,
  type ConnectionState,
  type ConnectionStateEvent,
  type RpcClientOpts,
  type RpcErrorKind,
} from "@celestia-island/plana-rpc-client";

import type { RpcClientFactory, RpcClientLike } from "@/api/gateway";
import type { RefInput, RefResolution } from "@/bindings";

export interface RecordedCall {
  method: string;
  params: unknown;
}

/** What a fake answers one call with: a result, or a thrown RpcError. */
export type Responder = (call: RecordedCall) => unknown | Promise<unknown>;

type StateHandler = (event: ConnectionStateEvent) => void;

export class FakeRpcClient implements RpcClientLike {
  readonly calls: RecordedCall[] = [];
  readonly constructedWith: RpcClientOpts;
  state: ConnectionState = "disconnected";
  transportTier = "ws";
  latencyMs: number | null = null;
  connectCalls = 0;
  disconnectCalls = 0;
  readonly stateHandlers = new Set<StateHandler>();

  constructor(opts: RpcClientOpts, private readonly respond: Responder) {
    this.constructedWith = opts;
  }

  async call<T>(method: string, params?: unknown): Promise<T> {
    const call = { method, params };
    this.calls.push(call);
    try {
      return (await this.respond(call)) as T;
    } catch (caught) {
      // The real client's contract for its HTTP-401 lane: it fires
      // onAuthLost BEFORE rejecting with a code-less `forbidden`.
      if (caught instanceof RpcError && caught.kind === "forbidden" && caught.code === undefined) {
        this.loseAuth();
      }
      throw caught;
    }
  }

  connect(): void {
    this.connectCalls += 1;
    this.emit({ state: "connected", transportTier: this.transportTier });
  }

  async disconnect(): Promise<void> {
    this.disconnectCalls += 1;
    this.emit({ state: "disconnected" });
  }

  on(event: "state", handler: StateHandler): () => void {
    if (event !== "state") throw new Error(`the fake carries no "${event}" lane`);
    this.stateHandlers.add(handler);
    return () => this.stateHandlers.delete(handler);
  }

  /** Push a lifecycle event to whoever subscribed (the session store). */
  emit(event: ConnectionStateEvent): void {
    this.state = event.state;
    if (event.transportTier) this.transportTier = event.transportTier;
    this.stateHandlers.forEach((handler) => handler(event));
  }

  /** The client's own 401 signal (`onAuthLost`), as its HTTP lane fires it. */
  loseAuth(): void {
    this.constructedWith.onAuthLost?.();
  }
}

/** Every client a suite's factory built, plus the one responder they all
 *  consult per call — swap `respond` mid-test, exactly like the `fetch`
 *  handlers the REST-era suites switched. */
export class FakeRpcHub {
  readonly clients: FakeRpcClient[] = [];
  respond: Responder = () => null;

  readonly factory: RpcClientFactory = (opts) => {
    const client = new FakeRpcClient(opts, (call) => this.respond(call));
    this.clients.push(client);
    return client;
  };

  /** The most recently constructed client — the one the app reads through. */
  get latest(): FakeRpcClient {
    return this.clients[this.clients.length - 1]!;
  }

  calls(method?: string): RecordedCall[] {
    const all = this.clients.flatMap((client) => client.calls);
    return method === undefined ? all : all.filter((call) => call.method === method);
  }

  count(method: string): number {
    return this.calls(method).length;
  }
}

/** A responder answering from a per-method table — the server's envelope
 *  shapes included — with one fallback for everything unlisted. */
export function canned(table: Record<string, unknown>, fallback: unknown = []): Responder {
  return (call) => table[call.method] ?? fallback;
}

/** A responder answering from a queue in call order: an Error entry is thrown
 *  (the refusal that call wears); an exhausted queue answers null. */
export function sequenced(queue: unknown[]): Responder {
  return () => {
    const next = queue.shift();
    if (next instanceof Error) throw next;
    return next ?? null;
  };
}

/** The targets one reference resolved to (the three members of a
 *  `RefResolution`; every one absent means the reference resolved to
 *  nothing). */
export type RefTargets = Partial<Pick<RefResolution, "issue" | "merge_request" | "user">>;

/** A `refs.resolve` case over a `base` responder: each ref of the batch is
 *  answered from a table keyed `<kind>:<value>` (the targets it resolved
 *  to), exactly in the input's order; a ref the table does not name resolves
 *  to nothing, like the server. Every other method falls through to `base`. */
export function refResolver(table: Record<string, RefTargets> = {}, base: Responder = () => null): Responder {
  return (call) => {
    if (call.method !== "refs.resolve") return base(call);
    const refs = (call.params as { refs: RefInput[] }).refs;
    return {
      refs: refs.map((ref) => ({
        kind: ref.kind,
        value: ref.value,
        issue: null,
        merge_request: null,
        user: null,
        ...table[`${ref.kind}:${ref.value}`],
      })),
    };
  };
}

/** The server's guard refusal (`rpc.rs` guard: -32005, no http_status); its
 *  REST twin was the 403 the admin-only read answers a reader. */
export function guardRefusal(method: string): RpcError {
  return new RpcError("forbidden", method, `identity 'viewer' lacks 'admin' for ${method}`, -32005);
}

/** The client's own HTTP-401 lane: a code-less `forbidden`, raised only
 *  after it fired onAuthLost (the fake replays that order). */
export function unauthorizedLane(method: string): RpcError {
  return new RpcError("forbidden", method, "unauthorized");
}

/** A handler's 500 as the RPC lane carries it (-32603 internal). */
export function internalRefusal(method: string): RpcError {
  return new RpcError("rpc", method, "internal server error", -32603);
}

/** A handler's status as the RPC lane carries it: the profile's code for
 *  that status family plus `data.http_status` (and `data.conflicts`). */
export function statusRefusal(
  status: number,
  message: string,
  conflicts?: string[] | null,
): (method: string) => RpcError {
  const auth = status === 401 || status === 403;
  const code = auth ? -32005 : [400, 404, 409, 422].includes(status) ? -32602 : -32603;
  return (method) =>
    new RpcError(auth ? "forbidden" : "rpc", method, message, code, { http_status: status, conflicts: conflicts ?? null });
}
