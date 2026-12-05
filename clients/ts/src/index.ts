/**
 * Zero-dependency TypeScript client SDK for `connekt-daemon`.
 *
 * Orthogonal API surface mirroring the Android SDK:
 * - Root `ConnektClient`: `connect`, `close`, `health`, `peers`, `refreshPeers`, `onPeersChanged`,
 *   `subscribeFilter`, `channel(name)`, and `onAnyMessage`
 * - Channel `ConnektChannel`: `send`, `request`, `onMessage`, `onRequest`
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

export class ConnektError extends Error {
  readonly code: string;

  constructor(code: string, message: string) {
    super(`[${code}] ${message}`);
    this.name = "ConnektError";
    this.code = code;
  }
}

export interface ConnektClientOptions {
  /** Base HTTP URL of `connekt-daemon`, e.g. `"http://127.0.0.1:9527"`. */
  baseUrl?: string;
  /** Default request timeout in milliseconds. */
  defaultTimeoutMs?: number;
}

type MessageListener = (msg: IncomingMessage) => void;
type RequestHandler = (req: IncomingRequest) => PayloadInput | Promise<PayloadInput>;
type StreamHandler = (stream: InboundStream) => void | Promise<void>;
type PeersListener = (peers: PeerInfo[]) => void;

export type StreamMeta = Record<string, string>;

const DEFAULT_STREAM_CHUNK_SIZE = 64 * 1024;

function toRawBytes(input: PayloadInput): Uint8Array {
  if (input instanceof Payload) return input.bytes;
  if (typeof input === "string") return textEncoder.encode(input);
  return input;
}

/** Sender handle for a unidirectional 0-RTT outbound stream over binary Control WS frames. */
export class OutboundStream {
  readonly streamId: number;
  readonly channel: string;
  private readonly client: ConnektClient;
  private closed = false;
  private remoteError: ConnektError | null = null;

  constructor(client: ConnektClient, streamId: number, channel: string) {
    this.client = client;
    this.streamId = streamId;
    this.channel = channel;
  }

  get isClosed(): boolean {
    return this.closed;
  }

  /** @internal */
  _onRemoteClose(code: string, message: string): void {
    this.closed = true;
    this.remoteError = new ConnektError(code, message);
  }

  /** Reliably writes bytes/text/Payload, auto-slicing into 64 KiB binary WS chunks. */
  async write(data: PayloadInput): Promise<void> {
    if (this.closed) {
      throw this.remoteError ?? new ConnektError("STREAM_CANCELLED", "Stream is already closed");
    }
    const bytes = toRawBytes(data);
    for (let offset = 0; offset < bytes.byteLength; offset += DEFAULT_STREAM_CHUNK_SIZE) {
      if (this.closed) {
        throw this.remoteError ?? new ConnektError("STREAM_CANCELLED", "Stream closed mid-write");
      }
      const slice = bytes.subarray(offset, Math.min(offset + DEFAULT_STREAM_CHUNK_SIZE, bytes.byteLength));
      this.client._sendStreamChunk(this.streamId, slice);
    }
  }

  /** Non-blocking write mirroring `post()`; returns `false` if WS send buffer is congested. */
  tryWrite(data: PayloadInput): boolean {
    if (this.closed) return false;
    if (!this.client._canSendStreamChunk()) return false;
    const bytes = toRawBytes(data);
    for (let offset = 0; offset < bytes.byteLength; offset += DEFAULT_STREAM_CHUNK_SIZE) {
      const slice = bytes.subarray(offset, Math.min(offset + DEFAULT_STREAM_CHUNK_SIZE, bytes.byteLength));
      this.client._sendStreamChunk(this.streamId, slice);
    }
    return true;
  }

  /** Cleanly closes the stream (EOF). */
  close(): void {
    if (this.closed) return;
    this.closed = true;
    this.client._closeOutboundStream(this.streamId, true);
  }

  /** Aborts the stream with an error so receivers fail instead of observing a clean EOF. */
  abort(reason = "aborted"): void {
    if (this.closed) return;
    this.closed = true;
    this.client._closeOutboundStream(this.streamId, false, "HANDLER_ERROR", reason);
  }
}

type StreamQueueItem =
  | { kind: "chunk"; payload: Payload }
  | { kind: "eof" }
  | { kind: "error"; err: ConnektError };

/** Receiver handle for an incoming unidirectional stream (`for await (const chunk of stream)`). */
export class InboundStream implements AsyncIterable<Payload> {
  readonly streamId: number;
  readonly src: string;
  readonly channel: string;
  readonly meta: StreamMeta;
  private readonly client: ConnektClient;
  private readonly queue: StreamQueueItem[] = [];
  private waiter: ((item: StreamQueueItem) => void) | null = null;
  private finished = false;

  constructor(
    client: ConnektClient,
    streamId: number,
    src: string,
    channel: string,
    meta: StreamMeta,
  ) {
    this.client = client;
    this.streamId = streamId;
    this.src = src;
    this.channel = channel;
    this.meta = meta;
  }

  get isFinished(): boolean {
    return this.finished;
  }

  /** @internal */
  _pushChunk(bytes: Uint8Array): void {
    if (this.finished) return;
    this.enqueue({ kind: "chunk", payload: new Payload(bytes, "base64") });
  }

  /** @internal */
  _pushClose(ok: boolean, errCode?: string, errMsg?: string): void {
    if (this.finished) return;
    this.finished = true;
    if (ok) {
      this.enqueue({ kind: "eof" });
    } else {
      this.enqueue({
        kind: "error",
        err: new ConnektError(errCode ?? "INTERNAL_ERROR", errMsg ?? "stream closed with error"),
      });
    }
  }

  private enqueue(item: StreamQueueItem): void {
    if (this.waiter) {
      const resolve = this.waiter;
      this.waiter = null;
      resolve(item);
    } else {
      this.queue.push(item);
    }
  }

  private nextItem(): Promise<StreamQueueItem> {
    const queued = this.queue.shift();
    if (queued) return Promise.resolve(queued);
    return new Promise((resolve) => {
      this.waiter = resolve;
    });
  }

  /** Rejects this stream (typically right after inspecting `meta`) with `STREAM_REJECTED`. */
  reject(reason = "rejected"): void {
    if (this.finished) return;
    this.finished = true;
    this.queue.length = 0;
    this.enqueue({ kind: "eof" });
    this.client._terminateInboundStream(this.streamId, "STREAM_REJECTED", reason);
  }

  /** Cancels this stream mid-transfer with `STREAM_CANCELLED`. */
  cancel(reason = "cancelled"): void {
    if (this.finished) return;
    this.finished = true;
    this.queue.length = 0;
    this.enqueue({ kind: "eof" });
    this.client._terminateInboundStream(this.streamId, "STREAM_CANCELLED", reason);
  }

  async *[Symbol.asyncIterator](): AsyncIterator<Payload> {
    try {
      while (true) {
        const item = await this.nextItem();
        if (item.kind === "chunk") {
          yield item.payload;
        } else if (item.kind === "eof") {
          return;
        } else {
          throw item.err;
        }
      }
    } finally {
      if (!this.finished) {
        this.cancel("iterator exited before EOF");
      }
    }
  }
}

/**
 * Channel-scoped handle exposing the PC-side communication verbs:
 * `send`, `request`, `openStream`, `onMessage`, `onRequest`, and `onStream`.
 */
export class ConnektChannel {
  readonly name: string;
  private readonly client: ConnektClient;

  constructor(client: ConnektClient, name: string) {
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

  /** Opens a 0-RTT unidirectional outbound stream to a single peer, a subset of peers, or `Target.ALL`. */
  openStream(to: TargetInput, meta: StreamMeta = {}): OutboundStream {
    return this.client._openStream(to, this.name, meta);
  }

  /** Subscribes to incoming `DATA` messages on this channel. Call `cancel()` to unregister. */
  onMessage(listener: MessageListener): Subscription {
    return this.client._onMessage(this.name, listener);
  }

  /** Registers an async handler for Android-initiated `REQ` frames on this channel. */
  onRequest(handler: RequestHandler): Subscription {
    return this.client._onRequest(this.name, handler);
  }

  /** Registers an async handler for incoming streams on this channel. Call `cancel()` to unregister. */
  onStream(handler: StreamHandler): Subscription {
    return this.client._onStream(this.name, handler);
  }
}

/**
 * High-level client for `connekt-daemon` combining HTTP REST and real-time WebSocket Control API.
 */
export class ConnektClient {
  private readonly baseUrl: string;
  private readonly defaultTimeoutMs: number;
  private ws: WebSocket | null = null;
  private peersCache: PeerInfo[] = [];
  private callSeq = 1;
  private streamSeq = 1;

  private readonly messageListeners = new Map<string, Set<MessageListener>>();
  private readonly anyMessageListeners = new Set<MessageListener>();
  private readonly requestHandlers = new Map<string, RequestHandler>();
  private readonly streamHandlers = new Map<string, StreamHandler>();
  private readonly outboundStreams = new Map<number, OutboundStream>();
  private readonly inboundStreams = new Map<number, InboundStream>();
  private readonly peersListeners = new Set<PeersListener>();
  private readonly pendingCalls = new Map<
    string,
    {
      resolve: (payload: Payload) => void;
      reject: (err: Error) => void;
      timer: ReturnType<typeof setTimeout>;
    }
  >();

  constructor(options: ConnektClientOptions = {}) {
    this.baseUrl = (options.baseUrl ?? "http://127.0.0.1:9527").replace(/\/+$/, "");
    this.defaultTimeoutMs = options.defaultTimeoutMs ?? 5_000;
  }

  /** Latest cached list of online Android peers (updated live while connected via WebSocket). */
  get peers(): PeerInfo[] {
    return this.peersCache;
  }

  /** Returns a modular, channel-scoped handle for `name`. */
  channel(name: string): ConnektChannel {
    return new ConnektChannel(this, name);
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
      ws.binaryType = "arraybuffer";
      this.ws = ws;

      ws.addEventListener("open", () => {
        for (const ch of this.streamHandlers.keys()) {
          ws.send(JSON.stringify({ action: "register_stream", ch }));
        }
      });

      ws.addEventListener("error", () => {
        if (!settled) {
          settled = true;
          reject(new ConnektError("INTERNAL_ERROR", `Failed to connect to ${wsUrl}`));
        }
      });

      ws.addEventListener("close", () => {
        if (this.ws === ws) this.ws = null;
        for (const [id, pending] of this.pendingCalls) {
          clearTimeout(pending.timer);
          pending.reject(new ConnektError("INTERNAL_ERROR", "Control WebSocket closed"));
          this.pendingCalls.delete(id);
        }
        for (const [sid, stream] of this.outboundStreams) {
          stream._onRemoteClose("PEER_OFFLINE", "Control WebSocket closed");
          this.outboundStreams.delete(sid);
        }
        for (const [sid, stream] of this.inboundStreams) {
          stream._pushClose(false, "PEER_OFFLINE", "Control WebSocket closed");
          this.inboundStreams.delete(sid);
        }
      });

      ws.addEventListener("message", (event) => {
        if (event.data instanceof ArrayBuffer) {
          const buf = new Uint8Array(event.data);
          if (buf.byteLength >= 4) {
            const view = new DataView(buf.buffer, buf.byteOffset, buf.byteLength);
            const streamId = view.getUint32(0, false);
            const inbound = this.inboundStreams.get(streamId);
            if (inbound) {
              inbound._pushChunk(buf.subarray(4));
            }
          }
          return;
        }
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
      throw new ConnektError("INTERNAL_ERROR", `Health check failed with HTTP ${resp.status}`);
    }
    return (await resp.json()) as HealthInfo;
  }

  /** Fetches the latest online peer snapshot via HTTP REST and updates `peers`. */
  async refreshPeers(): Promise<PeerInfo[]> {
    const resp = await fetch(`${this.baseUrl}/api/v1/peers`);
    if (!resp.ok) {
      throw new ConnektError("INTERNAL_ERROR", `refreshPeers failed with HTTP ${resp.status}`);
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
      throw new ConnektError("INTERNAL_ERROR", "Control WebSocket is not connected");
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
      throw new ConnektError(data.err_code ?? "INTERNAL_ERROR", data.err_msg ?? "send failed");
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
          reject(new ConnektError("TIMEOUT", `Request timed out after ${timeoutMs}ms`));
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
      throw new ConnektError(data.err_code ?? "INTERNAL_ERROR", data.err_msg ?? "request failed");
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

  /** @internal */
  _openStream(dst: TargetInput, ch: string, meta: StreamMeta): OutboundStream {
    if (!this.ws || this.ws.readyState !== WebSocket.OPEN) {
      throw new ConnektError("PEER_OFFLINE", "Control WebSocket is not connected");
    }
    const streamId = this.streamSeq++;
    const stream = new OutboundStream(this, streamId, ch);
    this.outboundStreams.set(streamId, stream);
    this.ws.send(JSON.stringify({ action: "stream_open", stream_id: streamId, dst, ch, meta }));
    return stream;
  }

  /** @internal */
  _canSendStreamChunk(): boolean {
    return !!this.ws && this.ws.readyState === WebSocket.OPEN && this.ws.bufferedAmount < 4 * 1024 * 1024;
  }

  /** @internal */
  _sendStreamChunk(streamId: number, payload: Uint8Array): void {
    if (!this.ws || this.ws.readyState !== WebSocket.OPEN) {
      throw new ConnektError("PEER_OFFLINE", "Control WebSocket is not connected");
    }
    const frame = new Uint8Array(4 + payload.byteLength);
    new DataView(frame.buffer).setUint32(0, streamId, false);
    frame.set(payload, 4);
    this.ws.send(frame);
  }

  /** @internal */
  _closeOutboundStream(streamId: number, ok: boolean, errCode?: string, errMsg?: string): void {
    this.outboundStreams.delete(streamId);
    if (this.ws && this.ws.readyState === WebSocket.OPEN) {
      this.ws.send(
        JSON.stringify({
          action: "stream_close",
          stream_id: streamId,
          ok,
          err_code: errCode,
          err_msg: errMsg,
        }),
      );
    }
  }

  /** @internal */
  _onStream(channel: string, handler: StreamHandler): Subscription {
    this.streamHandlers.set(channel, handler);
    if (this.ws && this.ws.readyState === WebSocket.OPEN) {
      this.ws.send(JSON.stringify({ action: "register_stream", ch: channel }));
    }
    return {
      cancel: () => {
        if (this.streamHandlers.get(channel) === handler) {
          this.streamHandlers.delete(channel);
          if (this.ws && this.ws.readyState === WebSocket.OPEN) {
            this.ws.send(JSON.stringify({ action: "unregister_stream", ch: channel }));
          }
        }
      },
    };
  }

  /** @internal */
  _terminateInboundStream(streamId: number, errCode: string, errMsg: string): void {
    this.inboundStreams.delete(streamId);
    if (this.ws && this.ws.readyState === WebSocket.OPEN) {
      this.ws.send(
        JSON.stringify({
          action: "stream_close",
          stream_id: streamId,
          ok: false,
          err_code: errCode,
          err_msg: errMsg,
        }),
      );
    }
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
            new ConnektError(
              String(msg.err_code ?? "INTERNAL_ERROR"),
              String(msg.err_msg ?? "request failed"),
            ),
          );
        }
        break;
      }
      case "stream_open": {
        const sid = Number(msg.stream_id);
        const src = String(msg.src ?? "");
        const ch = String(msg.ch ?? "");
        const meta = (msg.meta as StreamMeta) ?? {};
        const stream = new InboundStream(this, sid, src, ch, meta);
        this.inboundStreams.set(sid, stream);
        const handler = this.streamHandlers.get(ch);
        if (!handler) {
          stream.reject(`no stream handler registered for channel '${ch}'`);
          break;
        }
        void Promise.resolve(handler(stream))
          .catch(() => {
            if (!stream.isFinished) stream.cancel("stream handler threw");
          })
          .finally(() => {
            if (!stream.isFinished) stream.cancel("stream handler returned before EOF");
          });
        break;
      }
      case "stream_close": {
        const sid = Number(msg.stream_id);
        const ok = Boolean(msg.ok);
        const errCode = msg.err_code ? String(msg.err_code) : undefined;
        const errMsg = msg.err_msg ? String(msg.err_msg) : undefined;
        const inbound = this.inboundStreams.get(sid);
        if (inbound) {
          this.inboundStreams.delete(sid);
          inbound._pushClose(ok, errCode, errMsg);
          break;
        }
        const outbound = this.outboundStreams.get(sid);
        if (outbound && !ok) {
          this.outboundStreams.delete(sid);
          outbound._onRemoteClose(errCode ?? "INTERNAL_ERROR", errMsg ?? "stream closed with error");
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
      const code = err instanceof ConnektError ? err.code : "HANDLER_ERROR";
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
