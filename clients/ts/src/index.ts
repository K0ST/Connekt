/**
 * Zero-dependency TypeScript client SDK for `adbcom-daemon`.
 *
 * Orthogonal API surface mirroring the Android SDK:
 * - Root `AdbcomClient`: `connect`, `close`, `health`, `peers`, `refreshPeers`, `onPeersChanged`,
 *   `subscribeFilter`, `channel(name)`, and `onAnyMessage`
 * - Channel `AdbcomChannel`: `send`, `request`, `onMessage`, `onRequest`
 * - Unified `Payload` (`.bytes`, `.text`, `.json()`), `Target.ALL`, and `Subscription.cancel()`
 */

export type PayloadEncoding = "utf8" | "base64";

/** Well-known routing destinations. */
export const Target = {
  /** Broadcast destination for unidirectional `DATA` messages to all online peers. */
  ALL: "*",
} as const;

/** Single `peer_id`, `Target.ALL`, or array of `peer_id`s for multicast `send()`. */
export type TargetInput = string | readonly string[];

const textEncoder = new TextEncoder();
const textDecoder = new TextDecoder();

function bytesToBase64(bytes: Uint8Array): string {
  if (typeof Buffer !== "undefined") {
    return Buffer.from(bytes).toString("base64");
  }
  let binary = "";
  for (let i = 0; i < bytes.length; i++) {
    binary += String.fromCharCode(bytes[i]);
  }
  return btoa(binary);
}

function base64ToBytes(b64: string): Uint8Array {
  if (typeof Buffer !== "undefined") {
    return new Uint8Array(Buffer.from(b64, "base64"));
  }
  const binary = atob(b64);
  const out = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) {
    out[i] = binary.charCodeAt(i);
  }
  return out;
}

/** Unified immutable data carrier wrapping raw bytes with UTF-8 and JSON helpers. */
export class Payload {
  readonly bytes: Uint8Array;
  readonly encoding: PayloadEncoding;
  private cachedText: string | null;

  constructor(bytes: Uint8Array, encoding: PayloadEncoding = "base64", text?: string) {
    this.bytes = bytes;
    this.encoding = encoding;
    this.cachedText = text ?? null;
  }

  /** Decodes the payload as UTF-8 text. */
  get text(): string {
    if (this.cachedText === null) {
      this.cachedText = textDecoder.decode(this.bytes);
    }
    return this.cachedText;
  }

  get size(): number {
    return this.bytes.byteLength;
  }

  /** Parses the UTF-8 payload as JSON. */
  json<T = unknown>(): T {
    return JSON.parse(this.text) as T;
  }

  static of(input: string | Uint8Array | Payload): Payload {
    if (input instanceof Payload) return input;
    if (typeof input === "string") {
      return new Payload(textEncoder.encode(input), "utf8", input);
    }
    return new Payload(input, "base64");
  }

  static readonly EMPTY = new Payload(new Uint8Array(0), "utf8", "");
}

export type PayloadInput = string | Uint8Array | Payload;

function encodeOutbound(input: PayloadInput): {
  payload_encoding: PayloadEncoding;
  payload: string;
} {
  if (input instanceof Payload) {
    if (input.encoding === "utf8") {
      return { payload_encoding: "utf8", payload: input.text };
    }
    return { payload_encoding: "base64", payload: bytesToBase64(input.bytes) };
  }
  if (typeof input === "string") {
    return { payload_encoding: "utf8", payload: input };
  }
  return { payload_encoding: "base64", payload: bytesToBase64(input) };
}

function decodeInbound(raw: string, encoding: PayloadEncoding): Payload {
  if (encoding === "base64") {
    return new Payload(base64ToBytes(raw), "base64");
  }
  return new Payload(textEncoder.encode(raw), "utf8", raw);
}

export interface PeerInfo {
  peer_id: string;
  device_id: string;
  serial?: string;
  package_name: string;
  app_name: string;
  process_name: string;
  pid: number;
  platform: string;
  model: string;
  manufacturer: string;
  os_version: string;
  sdk_version: string;
  transports: string[];
  active_transport: string;
  connected_at_ms: number;
}

export interface HealthInfo {
  status: string;
  version: string;
  uptime_ms: number;
  online_peers: number;
  transports: {
    adb: { enabled: boolean; reverse_port: number };
    lan_ws: { enabled: boolean; listen: string };
  };
}

export interface IncomingMessage {
  src: string;
  dst: string;
  channel: string;
  payload: Payload;
  text: string;
  bytes: Uint8Array;
  tsMs: number;
}

export interface IncomingRequest {
  reqId: number;
  src: string;
  channel: string;
  payload: Payload;
  text: string;
  bytes: Uint8Array;
  tsMs: number;
}

export interface Subscription {
  cancel(): void;
}

export class AdbcomError extends Error {
  readonly code: string;

  constructor(code: string, message: string) {
    super(`[${code}] ${message}`);
    this.name = "AdbcomError";
    this.code = code;
  }
}

export interface AdbcomClientOptions {
  /** Base HTTP URL of `adbcom-daemon`, e.g. `"http://127.0.0.1:9527"`. */
  baseUrl?: string;
  /** Default request timeout in milliseconds. */
  defaultTimeoutMs?: number;
}

type MessageListener = (msg: IncomingMessage) => void;
type RequestHandler = (req: IncomingRequest) => PayloadInput | Promise<PayloadInput>;
type PeersListener = (peers: PeerInfo[]) => void;

/**
 * Channel-scoped handle exposing the 4 PC-side communication verbs:
 * `send`, `request`, `onMessage`, and `onRequest`.
 */
export class AdbcomChannel {
  readonly name: string;
  private readonly client: AdbcomClient;

  constructor(client: AdbcomClient, name: string) {
    this.client = client;
    this.name = name;
  }

  /** Sends unidirectional `DATA` to `to` (a single `peer_id`, a list of peers, or `Target.ALL`). Returns delivered count. */
  send(to: TargetInput, data: PayloadInput): Promise<number> {
    return this.client._send(to, this.name, data);
  }

  /** Sends a `REQ` command to `to` and returns the unified [Payload] response. */
  request(to: string, data: PayloadInput = Payload.EMPTY, timeoutMs?: number): Promise<Payload> {
    return this.client._request(to, this.name, data, timeoutMs);
  }

  /** Subscribes to incoming `DATA` messages on this channel. Call `cancel()` to unregister. */
  onMessage(listener: MessageListener): Subscription {
    return this.client._onMessage(this.name, listener);
  }

  /** Registers an async handler for Android-initiated `REQ` frames on this channel. */
  onRequest(handler: RequestHandler): Subscription {
    return this.client._onRequest(this.name, handler);
  }
}

/**
 * High-level client for `adbcom-daemon` combining HTTP REST and real-time WebSocket Control API.
 */
export class AdbcomClient {
  private readonly baseUrl: string;
  private readonly defaultTimeoutMs: number;
  private ws: WebSocket | null = null;
  private peersCache: PeerInfo[] = [];
  private callSeq = 1;

  private readonly messageListeners = new Map<string, Set<MessageListener>>();
  private readonly anyMessageListeners = new Set<MessageListener>();
  private readonly requestHandlers = new Map<string, RequestHandler>();
  private readonly peersListeners = new Set<PeersListener>();
  private readonly pendingCalls = new Map<
    string,
    {
      resolve: (payload: Payload) => void;
      reject: (err: Error) => void;
      timer: ReturnType<typeof setTimeout>;
    }
  >();

  constructor(options: AdbcomClientOptions = {}) {
    this.baseUrl = (options.baseUrl ?? "http://127.0.0.1:9527").replace(/\/+$/, "");
    this.defaultTimeoutMs = options.defaultTimeoutMs ?? 5_000;
  }

  /** Latest cached list of online Android peers (updated live while connected via WebSocket). */
  get peers(): PeerInfo[] {
    return this.peersCache;
  }

  /** Returns a modular, channel-scoped handle for `name`. */
  channel(name: string): AdbcomChannel {
    return new AdbcomChannel(this, name);
  }

  /** Connects the real-time `/api/v1/control` WebSocket and resolves once initial peer list arrives. */
  connect(): Promise<void> {
    if (this.ws && this.ws.readyState === WebSocket.OPEN) {
      return Promise.resolve();
    }
    const wsUrl = this.baseUrl.replace(/^http/, "ws") + "/api/v1/control";

    return new Promise((resolve, reject) => {
      let settled = false;
      const ws = new WebSocket(wsUrl);
      this.ws = ws;

      ws.addEventListener("error", () => {
        if (!settled) {
          settled = true;
          reject(new AdbcomError("INTERNAL_ERROR", `Failed to connect to ${wsUrl}`));
        }
      });

      ws.addEventListener("close", () => {
        if (this.ws === ws) this.ws = null;
        for (const [id, pending] of this.pendingCalls) {
          clearTimeout(pending.timer);
          pending.reject(new AdbcomError("INTERNAL_ERROR", "Control WebSocket closed"));
          this.pendingCalls.delete(id);
        }
      });

      ws.addEventListener("message", (event) => {
        const msg = JSON.parse(String(event.data));
        if (msg.event === "peer_list") {
          this.peersCache = msg.peers ?? [];
          this.emitPeers();
          if (!settled) {
            settled = true;
            resolve();
          }
          return;
        }
        this.handleServerEvent(msg);
      });
    });
  }

  /** Closes the Control WebSocket connection cleanly. */
  close(): void {
    if (this.ws) {
      this.ws.close();
      this.ws = null;
    }
  }

  /** Fetches daemon health status via HTTP REST. */
  async health(): Promise<HealthInfo> {
    const resp = await fetch(`${this.baseUrl}/api/v1/health`);
    if (!resp.ok) {
      throw new AdbcomError("INTERNAL_ERROR", `Health check failed with HTTP ${resp.status}`);
    }
    return (await resp.json()) as HealthInfo;
  }

  /** Fetches the latest online peer snapshot via HTTP REST and updates `peers`. */
  async refreshPeers(): Promise<PeerInfo[]> {
    const resp = await fetch(`${this.baseUrl}/api/v1/peers`);
    if (!resp.ok) {
      throw new AdbcomError("INTERNAL_ERROR", `refreshPeers failed with HTTP ${resp.status}`);
    }
    const data = (await resp.json()) as { peers: PeerInfo[] };
    this.peersCache = data.peers;
    return data.peers;
  }

  /** Subscribes to live peer list changes. */
  onPeersChanged(listener: PeersListener): Subscription {
    this.peersListeners.add(listener);
    return { cancel: () => this.peersListeners.delete(listener) };
  }

  /** Subscribes to all incoming `DATA` messages across every channel (for global logging/inspection). */
  onAnyMessage(listener: MessageListener): Subscription {
    this.anyMessageListeners.add(listener);
    return { cancel: () => this.anyMessageListeners.delete(listener) };
  }

  /** Applies an optional server-side subscription filter on the active Control WebSocket. */
  subscribeFilter(channels: string[] = [], peers: string[] = []): void {
    if (!this.ws || this.ws.readyState !== WebSocket.OPEN) {
      throw new AdbcomError("INTERNAL_ERROR", "Control WebSocket is not connected");
    }
    this.ws.send(JSON.stringify({ action: "subscribe", channels, peers }));
  }

  /** @internal */
  async _send(dst: TargetInput, ch: string, input: PayloadInput): Promise<number> {
    const encoded = encodeOutbound(input);
    const resp = await fetch(`${this.baseUrl}/api/v1/send`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ dst, ch, ...encoded }),
    });
    const data = (await resp.json()) as {
      ok: boolean;
      delivered_count?: number;
      err_code?: string;
      err_msg?: string;
    };
    if (!data.ok) {
      throw new AdbcomError(data.err_code ?? "INTERNAL_ERROR", data.err_msg ?? "send failed");
    }
    return data.delivered_count ?? 0;
  }

  /** @internal */
  async _request(
    dst: string,
    ch: string,
    input: PayloadInput,
    timeoutMs: number = this.defaultTimeoutMs,
  ): Promise<Payload> {
    const encoded = encodeOutbound(input);
    if (this.ws && this.ws.readyState === WebSocket.OPEN) {
      const callId = `ts-${this.callSeq++}`;
      return new Promise((resolve, reject) => {
        const timer = setTimeout(() => {
          this.pendingCalls.delete(callId);
          reject(new AdbcomError("TIMEOUT", `Request timed out after ${timeoutMs}ms`));
        }, timeoutMs + 500);

        this.pendingCalls.set(callId, { resolve, reject, timer });
        this.ws!.send(
          JSON.stringify({
            action: "request",
            call_id: callId,
            dst,
            ch,
            ...encoded,
            timeout_ms: timeoutMs,
          }),
        );
      });
    }

    const resp = await fetch(`${this.baseUrl}/api/v1/request`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ dst, ch, ...encoded, timeout_ms: timeoutMs }),
    });
    const data = (await resp.json()) as {
      ok: boolean;
      payload_encoding?: PayloadEncoding;
      payload?: string;
      err_code?: string;
      err_msg?: string;
    };
    if (!data.ok) {
      throw new AdbcomError(data.err_code ?? "INTERNAL_ERROR", data.err_msg ?? "request failed");
    }
    return decodeInbound(data.payload ?? "", data.payload_encoding ?? "utf8");
  }

  /** @internal */
  _onMessage(channel: string, listener: MessageListener): Subscription {
    let set = this.messageListeners.get(channel);
    if (!set) {
      set = new Set();
      this.messageListeners.set(channel, set);
    }
    set.add(listener);
    return { cancel: () => set!.delete(listener) };
  }

  /** @internal */
  _onRequest(channel: string, handler: RequestHandler): Subscription {
    this.requestHandlers.set(channel, handler);
    return {
      cancel: () => {
        if (this.requestHandlers.get(channel) === handler) {
          this.requestHandlers.delete(channel);
        }
      },
    };
  }

  private emitPeers(): void {
    const snapshot = [...this.peersCache];
    for (const listener of this.peersListeners) {
      listener(snapshot);
    }
  }

  private handleServerEvent(msg: Record<string, unknown>): void {
    switch (msg.event) {
      case "peer_online": {
        const peer = msg.peer as PeerInfo;
        this.peersCache = this.peersCache
          .filter((p) => p.peer_id !== peer.peer_id)
          .concat([peer]);
        this.emitPeers();
        break;
      }
      case "peer_updated": {
        const peer = msg.peer as PeerInfo;
        this.peersCache = this.peersCache.map((p) => (p.peer_id === peer.peer_id ? peer : p));
        this.emitPeers();
        break;
      }
      case "peer_offline": {
        const id = String(msg.peer_id);
        this.peersCache = this.peersCache.filter((p) => p.peer_id !== id);
        this.emitPeers();
        break;
      }
      case "message": {
        const encoding = (msg.payload_encoding as PayloadEncoding) ?? "utf8";
        const payload = decodeInbound(String(msg.payload ?? ""), encoding);
        const incoming: IncomingMessage = {
          src: String(msg.src),
          dst: String(msg.dst),
          channel: String(msg.ch),
          payload,
          text: payload.text,
          bytes: payload.bytes,
          tsMs: Number(msg.ts_ms ?? 0),
        };
        for (const l of this.anyMessageListeners) l(incoming);
        const set = this.messageListeners.get(incoming.channel);
        if (set) {
          for (const l of set) l(incoming);
        }
        break;
      }
      case "request": {
        const encoding = (msg.payload_encoding as PayloadEncoding) ?? "utf8";
        const payload = decodeInbound(String(msg.payload ?? ""), encoding);
        const incoming: IncomingRequest = {
          reqId: Number(msg.req_id),
          src: String(msg.src),
          channel: String(msg.ch),
          payload,
          text: payload.text,
          bytes: payload.bytes,
          tsMs: Number(msg.ts_ms ?? 0),
        };
        void this.dispatchIncomingRequest(incoming);
        break;
      }
      case "request_result": {
        const callId = String(msg.call_id);
        const pending = this.pendingCalls.get(callId);
        if (!pending) break;
        clearTimeout(pending.timer);
        this.pendingCalls.delete(callId);
        if (msg.ok) {
          const encoding = (msg.payload_encoding as PayloadEncoding) ?? "utf8";
          pending.resolve(decodeInbound(String(msg.payload ?? ""), encoding));
        } else {
          pending.reject(
            new AdbcomError(
              String(msg.err_code ?? "INTERNAL_ERROR"),
              String(msg.err_msg ?? "request failed"),
            ),
          );
        }
        break;
      }
      default:
        break;
    }
  }

  private async dispatchIncomingRequest(req: IncomingRequest): Promise<void> {
    const handler = this.requestHandlers.get(req.channel);
    if (!handler || !this.ws || this.ws.readyState !== WebSocket.OPEN) {
      return;
    }
    try {
      const result = await handler(req);
      const encoded = encodeOutbound(result);
      if (this.ws && this.ws.readyState === WebSocket.OPEN) {
        this.ws.send(
          JSON.stringify({
            action: "respond",
            req_id: req.reqId,
            dst: req.src,
            ch: req.channel,
            ok: true,
            ...encoded,
          }),
        );
      }
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      const code = err instanceof AdbcomError ? err.code : "HANDLER_ERROR";
      if (this.ws && this.ws.readyState === WebSocket.OPEN) {
        this.ws.send(
          JSON.stringify({
            action: "respond",
            req_id: req.reqId,
            dst: req.src,
            ch: req.channel,
            ok: false,
            err_code: code,
            err_msg: message,
          }),
        );
      }
    }
  }
}
