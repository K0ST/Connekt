/**
 * Zero-dependency TypeScript client SDK for `connekt-hub`.
 *
 * Orthogonal API surface mirroring the Android & iOS SDKs:
 * - Root `ConnektClient`: `connect` (instance & static), `close`, `health`, `peers`, `refreshPeers`,
 *   `onPeersChanged`, `subscribeFilter`, `channel(name)`, and `onAnyMessage`
 * - Channel `ConnektChannel`: `send`, `request`, `openStream`, `onMessage`, `onRequest`, `onStream`
 * - Unified `Payload` (`.bytes`, `.text`, `.json()`), `Target`, and `Subscription.cancel()`
 */

import {
  base64ToBytes,
  bytesToBase64,
  ConnektError,
  DEFAULT_STREAM_CHUNK_SIZE,
  sendStreamBatch,
  Payload,
  Target,
  textEncoder,
  toRawBytes,
  validateTarget,
  type ErrorCode,
  type PayloadEncoding,
  type PayloadInput,
  type PeerInfo,
  type StreamMeta,
  type Subscription,
  type TargetInput,
  type TransportKind,
} from "./common.ts";

export {
  ConnektError,
  DEFAULT_STREAM_CHUNK_SIZE,
  Payload,
  Target,
  type ErrorCode,
  type PayloadEncoding,
  type PayloadInput,
  type PeerInfo,
  type StreamMeta,
  type Subscription,
  type TargetInput,
  type TransportKind,
};

function encodeOutbound(input: PayloadInput): {
  payload_encoding: PayloadEncoding;
  payload: string;
} {
  if (Payload.isPayload(input)) {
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

export interface HealthInfo {
  status: string;
  version: string;
  uptime_ms: number;
  app_id?: string;
  online_peers: number;
  reconnecting_peers?: number;
  transports: {
    adb: { enabled: boolean; reverse_port: number };
    usbmux?: { enabled: boolean; port_range: [number, number] };
    lan_ws: { enabled: boolean; listen: string; lan_urls?: string[] };
    bonjour?: { enabled: boolean };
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

export interface ConnektClientOptions {
  /** Base HTTP URL of `connekt-hub`, e.g. `"http://127.0.0.1:9527"`. */
  baseUrl?: string;
  appId?: string;
  /** Default request timeout in milliseconds. */
  defaultTimeoutMs?: number;
  /** Optional bearer token for Control API authentication (`--auth-token` / `--lan-control`). */
  token?: string;
}

type MessageListener = (msg: IncomingMessage) => void;
type RequestHandler = (req: IncomingRequest) => PayloadInput | Promise<PayloadInput>;
type StreamHandler = (stream: InboundStream) => void | Promise<void>;
type PeersListener = (peers: PeerInfo[]) => void;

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

  /** Returns false before sending if the batch cannot fit. A transport failure aborts the stream and throws. */
  tryWrite(data: PayloadInput): boolean {
    if (this.closed) return false;
    const bytes = toRawBytes(data);
    const chunkCount = Math.ceil(bytes.byteLength / DEFAULT_STREAM_CHUNK_SIZE);
    const totalWireBytes = bytes.byteLength + chunkCount * 4;
    if (!this.client._canSendStreamBatch(totalWireBytes)) return false;
    return sendStreamBatch(bytes, this, (chunk) => this.client._sendStreamChunk(this.streamId, chunk));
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

const MAX_WS_BUFFERED_BYTES = 4 * 1024 * 1024;
const DEFAULT_MAX_INBOUND_STREAM_BUFFER_BYTES = 16 * 1024 * 1024;
const DEFAULT_MAX_INBOUND_STREAM_BUFFER_CHUNKS = 4096;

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
  private readonly maxBufferedBytes: number;
  private readonly maxBufferedChunks: number;
  private queue: Array<StreamQueueItem | undefined> = [];
  private queueHead = 0;
  private queuedBytes = 0;
  private queuedChunks = 0;
  private waiter: ((item: StreamQueueItem) => void) | null = null;
  private finished = false;

  constructor(
    client: ConnektClient,
    streamId: number,
    src: string,
    channel: string,
    meta: StreamMeta,
    maxBufferedBytes = DEFAULT_MAX_INBOUND_STREAM_BUFFER_BYTES,
    maxBufferedChunks = DEFAULT_MAX_INBOUND_STREAM_BUFFER_CHUNKS,
  ) {
    this.client = client;
    this.streamId = streamId;
    this.src = src;
    this.channel = channel;
    this.meta = meta;
    this.maxBufferedBytes = Math.max(1, maxBufferedBytes);
    this.maxBufferedChunks = Math.max(1, maxBufferedChunks);
  }

  get isFinished(): boolean {
    return this.finished;
  }

  /** @internal */
  _pushChunk(bytes: Uint8Array): void {
    if (this.finished) return;
    const item: StreamQueueItem = { kind: "chunk", payload: new Payload(bytes, "base64") };
    if (this.waiter) {
      const resolve = this.waiter;
      this.waiter = null;
      resolve(item);
      return;
    }
    const nextBytes = this.queuedBytes + bytes.byteLength;
    const nextChunks = this.queuedChunks + 1;
    if (nextChunks > this.maxBufferedChunks || nextBytes > this.maxBufferedBytes) {
      const reason =
        `Inbound stream ${this.streamId} receive buffer overflow ` +
        `(${nextBytes} bytes / ${nextChunks} chunks exceeds limit ` +
        `${this.maxBufferedBytes} bytes / ${this.maxBufferedChunks} chunks)`;
      this.finished = true;
      this.clearQueue();
      this.enqueueControl({ kind: "error", err: new ConnektError("STREAM_CANCELLED", reason) });
      this.client._terminateInboundStream(this.streamId, "STREAM_CANCELLED", reason);
      return;
    }
    this.queue.push(item);
    this.queuedBytes = nextBytes;
    this.queuedChunks = nextChunks;
  }

  /** @internal */
  _pushClose(ok: boolean, errCode?: string, errMsg?: string): void {
    if (this.finished) return;
    this.finished = true;
    if (ok) {
      this.enqueueControl({ kind: "eof" });
    } else {
      this.enqueueControl({
        kind: "error",
        err: new ConnektError(errCode ?? "INTERNAL_ERROR", errMsg ?? "stream closed with error"),
      });
    }
  }

  private clearQueue(): void {
    this.queue = [];
    this.queueHead = 0;
    this.queuedBytes = 0;
    this.queuedChunks = 0;
  }

  private enqueueControl(item: StreamQueueItem): void {
    if (this.waiter) {
      const resolve = this.waiter;
      this.waiter = null;
      resolve(item);
    } else {
      this.queue.push(item);
    }
  }

  private nextItem(): Promise<StreamQueueItem> {
    if (this.queueHead < this.queue.length) {
      const item = this.queue[this.queueHead]!;
      this.queue[this.queueHead] = undefined;
      this.queueHead += 1;
      if (item.kind === "chunk") {
        this.queuedBytes -= item.payload.bytes.byteLength;
        this.queuedChunks -= 1;
      }
      if (this.queueHead >= this.queue.length) {
        this.queue = [];
        this.queueHead = 0;
      } else if (this.queueHead >= 64 && this.queueHead * 2 >= this.queue.length) {
        this.queue = this.queue.slice(this.queueHead);
        this.queueHead = 0;
      }
      return Promise.resolve(item);
    }
    return new Promise((resolve) => {
      this.waiter = resolve;
    });
  }

  /** Rejects this stream (typically right after inspecting `meta`) with `STREAM_REJECTED`. */
  reject(reason = "rejected"): void {
    if (this.finished) return;
    this.finished = true;
    this.clearQueue();
    this.enqueueControl({ kind: "eof" });
    this.client._terminateInboundStream(this.streamId, "STREAM_REJECTED", reason);
  }

  /** Cancels this stream mid-transfer with `STREAM_CANCELLED`. */
  cancel(reason = "cancelled"): void {
    if (this.finished) return;
    this.finished = true;
    this.clearQueue();
    this.enqueueControl({ kind: "eof" });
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
      } else {
        this.clearQueue();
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
 * High-level client for `connekt-hub` combining HTTP REST and real-time WebSocket Control API.
 */
export class ConnektClient {
  private readonly baseUrl: string;
  private readonly appId: string;
  private readonly defaultTimeoutMs: number;
  private readonly token: string | null;
  private ws: WebSocket | null = null;
  private connected = false;
  private cancelPendingConnect: ((err: ConnektError) => void) | null = null;
  private peersCache: PeerInfo[] = [];
  private callSeq = 1;
  private streamSeq = 1;

  private readonly messageListeners = new Map<string, Set<MessageListener>>();
  private readonly anyMessageListeners = new Set<MessageListener>();
  private readonly requestHandlers = new Map<string, RequestHandler>();
  private subscription = { channels: [] as string[], peers: [] as string[] };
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
    this.appId = options.appId?.trim() ?? "";
    this.baseUrl = (options.baseUrl ?? "http://127.0.0.1:9527").replace(/\/+$/, "");
    this.defaultTimeoutMs = options.defaultTimeoutMs ?? 5_000;
    const trimmed = options.token?.trim();
    this.token = trimmed && trimmed.length > 0 ? trimmed : null;
  }

  /** Convenience factory that constructs and connects a `ConnektClient` in one step. */
  static async connect(options: ConnektClientOptions = {}): Promise<ConnektClient> {
    const client = new ConnektClient(options);
    await client.connect();
    return client;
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
  connect(timeoutMs?: number): Promise<void> {
    return this._connectWithTimeout(timeoutMs ?? this.defaultTimeoutMs);
  }

  /** @internal */
  _connectWithTimeout(timeoutMs: number): Promise<void> {
    if (this.ws && this.ws.readyState === WebSocket.OPEN && this.connected) {
      return Promise.resolve();
    }
    if (this.ws) {
      this.close();
    }
    const safeWsUrl = this.baseUrl.replace(/^http/, "ws") + "/api/v1/control";
    const wsUrl = this.scopedUrl(this.token
      ? `${safeWsUrl}?token=${encodeURIComponent(this.token)}`
      : safeWsUrl);
    const effectiveTimeoutMs = Math.max(1, timeoutMs);

    return new Promise((resolve, reject) => {
      let settled = false;
      let diagnosis: AbortController | undefined;
      const ws = new WebSocket(wsUrl);
      ws.binaryType = "arraybuffer";
      this.ws = ws;
      this.connected = false;

      const failConnect = (err: ConnektError): void => {
        if (settled) return;
        settled = true;
        diagnosis?.abort();
        clearTimeout(connectTimer);
        if (this.cancelPendingConnect === failConnect) {
          this.cancelPendingConnect = null;
        }
        if (this.ws === ws) {
          this.ws = null;
          this.connected = false;
        }
        try {
          if (ws.readyState === WebSocket.CONNECTING || ws.readyState === WebSocket.OPEN) {
            ws.close();
          }
        } catch {
          // Ignore close races.
        }
        reject(err);
      };

      this.cancelPendingConnect = failConnect;

      const connectTimer = setTimeout(() => {
        failConnect(
          new ConnektError(
            "TIMEOUT",
            `Timed out waiting for initial peer_list from ${safeWsUrl} after ${effectiveTimeoutMs}ms`,
          ),
        );
      }, effectiveTimeoutMs);

      ws.addEventListener("open", () => {
        if (settled || this.ws !== ws) {
          try {
            ws.close();
          } catch {
            // Ignore close races.
          }
          return;
        }
        this.syncSubscription();
        for (const ch of this.streamHandlers.keys()) {
          ws.send(JSON.stringify({ action: "register_stream", ch }));
        }
      });

      ws.addEventListener("error", () => {
        if (settled || diagnosis || this.ws !== ws) return;
        // WebSocket hides the HTTP status of a rejected upgrade. Only probe on
        // failure, under the original deadline, without including credentials in errors.
        diagnosis = new AbortController();
        void this.fetchControl("health", {
          headers: this.buildHttpHeaders(),
          signal: diagnosis.signal,
          redirect: "error",
        }).then(async (resp) => {
          if (resp.ok && !this.appId) {
            try {
              const health = (await resp.json()) as HealthInfo;
              if (health.app_id) {
                failConnect(new ConnektError("APP_ID_MISMATCH", "The app ID does not match this Hub"));
                return;
              }
            } catch { /* A non-JSON health response still indicates a failed upgrade. */ }
          } else {
            void resp.body?.cancel().catch(() => {});
          }
          failConnect(new ConnektError("INTERNAL_ERROR", `Control WebSocket unavailable at ${safeWsUrl} (health HTTP ${resp.status})`));
        }, failConnect);
      });

      ws.addEventListener("close", (evt) => {
        if (diagnosis && !settled) return;
        const isCurrent = this.ws === ws;
        if (isCurrent) {
          this.ws = null;
          this.connected = false;
        }
        if (!settled) {
          const detail = evt.reason
            ? ` (${evt.reason})`
            : typeof evt.code === "number" && evt.code > 0
              ? ` (code=${evt.code})`
              : "";
          failConnect(
            new ConnektError(
              "INTERNAL_ERROR",
              `Control WebSocket closed before initial peer_list${detail}`,
            ),
          );
        }
        if (isCurrent) {
          this.failActiveOperations("Control WebSocket closed");
        }
      });

      ws.addEventListener("message", (event) => {
        if (this.ws !== ws) return;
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
        let msg: Record<string, unknown>;
        try {
          msg = JSON.parse(String(event.data)) as Record<string, unknown>;
        } catch (err) {
          const detail = err instanceof Error ? err.message : String(err);
          if (!settled) {
            failConnect(
              new ConnektError(
                "INTERNAL_ERROR",
                `Malformed control message before initial peer_list: ${detail}`,
              ),
            );
          }
          return;
        }
        if (msg.event === "peer_list") {
          if ((msg.app_id ?? "") !== this.appId) {
            if (!settled) failConnect(new ConnektError("APP_ID_MISMATCH", "The app ID does not match this Hub"));
            else this.close();
            return;
          }
          this.peersCache = Array.isArray(msg.peers) ? (msg.peers as PeerInfo[]) : [];
          if (!settled) {
            settled = true;
            this.connected = true;
            clearTimeout(connectTimer);
            if (this.cancelPendingConnect === failConnect) {
              this.cancelPendingConnect = null;
            }
            resolve();
            this.emitPeers();
          } else {
            this.emitPeers();
          }
          return;
        }
        if (this.connected) this.handleServerEvent(msg);
      });
    });
  }

  private failActiveOperations(reason: string): void {
    for (const [id, pending] of this.pendingCalls) {
      clearTimeout(pending.timer);
      pending.reject(new ConnektError("INTERNAL_ERROR", reason));
      this.pendingCalls.delete(id);
    }
    for (const [sid, stream] of this.outboundStreams) {
      stream._onRemoteClose("PEER_OFFLINE", reason);
      this.outboundStreams.delete(sid);
    }
    for (const [sid, stream] of this.inboundStreams) {
      stream._pushClose(false, "PEER_OFFLINE", reason);
      this.inboundStreams.delete(sid);
    }
  }

  /** Closes the Control WebSocket connection cleanly. */
  close(): void {
    const cancelPending = this.cancelPendingConnect;
    this.cancelPendingConnect = null;
    const ws = this.ws;
    this.ws = null;
    this.connected = false;
    if (cancelPending) {
      cancelPending(new ConnektError("INTERNAL_ERROR", "Control WebSocket closed before initial peer_list"));
    }
    if (ws) {
      try {
        ws.close();
      } catch {
        // Ignore close races.
      }
    }
    this.failActiveOperations("Control WebSocket closed");
  }

  private buildHttpHeaders(extra?: Record<string, string>): Record<string, string> {
    const headers: Record<string, string> = extra ? { ...extra } : {};
    if (this.token) {
      headers.authorization = `Bearer ${this.token}`;
    }
    return headers;
  }

  private scopedUrl(url: string): string {
    if (!this.appId) return url;
    return url + (url.includes("?") ? "&" : "?") + "app_id=" + encodeURIComponent(this.appId);
  }

  private async fetchControl(route: string, init: RequestInit): Promise<Response> {
    let resp: Response;
    try {
      resp = await fetch(this.scopedUrl(`${this.baseUrl}/api/v1/${route}`), init);
    } catch {
      throw new ConnektError("PEER_OFFLINE", `Cannot reach Hub at ${this.baseUrl}. Check the address and whether the Hub is running.`);
    }
    if (resp.status === 409 && resp.headers.get("x-connekt-error") === "APP_ID_MISMATCH") {
      void resp.body?.cancel().catch(() => {});
      throw new ConnektError("APP_ID_MISMATCH", "The app ID does not match this Hub");
    }
    if (resp.status === 401 || resp.status === 403) {
      void resp.body?.cancel().catch(() => {});
      throw resp.status === 401
        ? new ConnektError("UNAUTHORIZED", "Hub rejected credentials (HTTP 401). Check the control token.")
        : new ConnektError("FORBIDDEN", "Hub denied access (HTTP 403). Check the control address and allowed origins.");
    }
    return resp;
  }

  /** Fetches daemon health status via HTTP REST. */
  async health(): Promise<HealthInfo> {
    const resp = await this.fetchControl("health", {
      headers: this.buildHttpHeaders(),
    });
    if (!resp.ok) {
      throw new ConnektError("INTERNAL_ERROR", `Health check failed with HTTP ${resp.status}`);
    }
    return (await resp.json()) as HealthInfo;
  }

  /** Fetches the latest online peer snapshot via HTTP REST and updates `peers`. */
  async refreshPeers(): Promise<PeerInfo[]> {
    const resp = await this.fetchControl("peers", {
      headers: this.buildHttpHeaders(),
    });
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
    this.subscription = { channels: [...channels], peers: [...peers] };
    this.syncSubscription();
  }

  private syncSubscription(): void {
    if (!this.ws || this.ws.readyState !== WebSocket.OPEN) return;
    this.ws.send(JSON.stringify({
      action: "subscribe",
      ...this.subscription,
      request_channels: [...this.requestHandlers.keys()],
    }));
  }

  /** @internal */
  async _send(dst: TargetInput, ch: string, input: PayloadInput): Promise<number> {
    validateTarget(dst);
    const encoded = encodeOutbound(input);
    const resp = await this.fetchControl("send", {
      method: "POST",
      headers: this.buildHttpHeaders({ "content-type": "application/json" }),
      body: JSON.stringify({ dst, ch, ...encoded }),
    });
    let data: {
      ok?: boolean;
      delivered_count?: number;
      err_code?: string;
      err_msg?: string;
    } | null = null;
    try {
      data = (await resp.json()) as {
        ok?: boolean;
        delivered_count?: number;
        err_code?: string;
        err_msg?: string;
      };
    } catch {
      // Non-JSON error response (e.g., 401/403).
    }
    if (!resp.ok || !data?.ok) {
      throw new ConnektError(
        data?.err_code ?? "INTERNAL_ERROR",
        data?.err_msg ?? (resp.ok ? "send failed" : `send failed with HTTP ${resp.status}`),
      );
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
    validateTarget(dst, true);
    const encoded = encodeOutbound(input);
    if (this.ws && this.ws.readyState === WebSocket.OPEN) {
      const callId = `ts-${this.callSeq++}`;
      return new Promise((resolve, reject) => {
        const timer = setTimeout(() => {
          this.pendingCalls.delete(callId);
          reject(new ConnektError("TIMEOUT", `Request timed out after ${timeoutMs}ms`));
        }, timeoutMs + 500);

        this.pendingCalls.set(callId, { resolve, reject, timer });
        try {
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
        } catch (err) {
          clearTimeout(timer);
          this.pendingCalls.delete(callId);
          reject(err);
        }
      });
    }

    const resp = await this.fetchControl("request", {
      method: "POST",
      headers: this.buildHttpHeaders({ "content-type": "application/json" }),
      body: JSON.stringify({ dst, ch, ...encoded, timeout_ms: timeoutMs }),
    });
    let data: {
      ok?: boolean;
      payload_encoding?: PayloadEncoding;
      payload?: string;
      err_code?: string;
      err_msg?: string;
    } | null = null;
    try {
      data = (await resp.json()) as {
        ok?: boolean;
        payload_encoding?: PayloadEncoding;
        payload?: string;
        err_code?: string;
        err_msg?: string;
      };
    } catch {
      // Non-JSON error response (e.g., 401/403).
    }
    if (!resp.ok || !data?.ok) {
      throw new ConnektError(
        data?.err_code ?? "INTERNAL_ERROR",
        data?.err_msg ?? (resp.ok ? "request failed" : `request failed with HTTP ${resp.status}`),
      );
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
    this.syncSubscription();
    return {
      cancel: () => {
        if (this.requestHandlers.get(channel) === handler) {
          this.requestHandlers.delete(channel);
          this.syncSubscription();
        }
      },
    };
  }

  /** @internal */
  _openStream(dst: TargetInput, ch: string, meta: StreamMeta): OutboundStream {
    validateTarget(dst);
    if (!this.ws || this.ws.readyState !== WebSocket.OPEN) {
      throw new ConnektError("PEER_OFFLINE", "Control WebSocket is not connected");
    }
    const streamId = (this.streamSeq & 0x7fffffff) | 1;
    this.streamSeq = ((streamId + 2) & 0x7fffffff) | 1;
    const stream = new OutboundStream(this, streamId, ch);
    this.outboundStreams.set(streamId, stream);
    try {
      this.ws.send(JSON.stringify({ action: "stream_open", stream_id: streamId, strict_stream_ids: true, dst, ch, meta }));
    } catch (err) {
      this.outboundStreams.delete(streamId);
      throw err;
    }
    return stream;
  }

  /** @internal */
  _canSendStreamChunk(): boolean {
    return this._canSendStreamBatch(0);
  }

  /** @internal */
  _canSendStreamBatch(totalWireBytes: number): boolean {
    if (!this.ws || this.ws.readyState !== WebSocket.OPEN) {
      return false;
    }
    const buffered = typeof this.ws.bufferedAmount === "number" ? this.ws.bufferedAmount : 0;
    if (totalWireBytes === 0) {
      return buffered < MAX_WS_BUFFERED_BYTES;
    }
    return buffered + totalWireBytes <= MAX_WS_BUFFERED_BYTES;
  }

  /** @internal */
  _sendRawStreamFrame(frame: Uint8Array): void {
    if (!this.ws || this.ws.readyState !== WebSocket.OPEN) {
      throw new ConnektError("PEER_OFFLINE", "Control WebSocket is not connected");
    }
    this.ws.send(frame);
  }

  /** @internal */
  _sendStreamChunk(streamId: number, payload: Uint8Array): void {
    const frame = new Uint8Array(4 + payload.byteLength);
    new DataView(frame.buffer).setUint32(0, streamId, false);
    frame.set(payload, 4);
    this._sendRawStreamFrame(frame);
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

  private invokeListener<T>(context: string, listener: (arg: T) => void, arg: T): void {
    try {
      listener(arg);
    } catch (err) {
      if (typeof console !== "undefined" && typeof console.warn === "function") {
        console.warn(`[connekt/client] ${context} listener threw:`, err);
      }
    }
  }

  private emitPeers(): void {
    const snapshot = [...this.peersCache];
    for (const listener of Array.from(this.peersListeners)) {
      this.invokeListener("onPeersChanged", listener, snapshot);
    }
  }

  private handleServerEvent(msg: Record<string, unknown>): void {
    switch (msg.event) {
      case "error": {
        // Registration is asynchronous. A rejected channel has no pending call to notify.
        if (typeof console !== "undefined" && typeof console.warn === "function") {
          console.warn(`[connekt/client] ${msg.err_code ?? "ERROR"}: ${msg.err_msg ?? "Control action failed"}`);
        }
        break;
      }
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
        for (const l of Array.from(this.anyMessageListeners)) {
          this.invokeListener("onAnyMessage", l, incoming);
        }
        const set = this.messageListeners.get(incoming.channel);
        if (set) {
          for (const l of Array.from(set)) {
            this.invokeListener(`onMessage(${incoming.channel})`, l, incoming);
          }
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
        let result: void | Promise<void>;
        try {
          result = handler(stream);
        } catch (err) {
          if (typeof console !== "undefined" && typeof console.warn === "function") {
            console.warn(`[connekt/client] onStream(${ch}) handler threw:`, err);
          }
          if (!stream.isFinished) stream.cancel("stream handler threw");
          break;
        }
        void Promise.resolve(result)
          .catch((err) => {
            if (typeof console !== "undefined" && typeof console.warn === "function") {
              console.warn(`[connekt/client] onStream(${ch}) handler threw:`, err);
            }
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
        if (ok) {
          const inbound = this.inboundStreams.get(sid);
          if (inbound) {
            this.inboundStreams.delete(sid);
            inbound._pushClose(true, undefined, undefined);
          }
          break;
        }
        const preferOutbound = (sid & 1) === 1;
        if (preferOutbound) {
          const outbound = this.outboundStreams.get(sid);
          if (outbound) {
            this.outboundStreams.delete(sid);
            outbound._onRemoteClose(errCode ?? "INTERNAL_ERROR", errMsg ?? "stream closed with error");
            break;
          }
          const inbound = this.inboundStreams.get(sid);
          if (inbound) {
            this.inboundStreams.delete(sid);
            inbound._pushClose(false, errCode, errMsg);
          }
        } else {
          const inbound = this.inboundStreams.get(sid);
          if (inbound) {
            this.inboundStreams.delete(sid);
            inbound._pushClose(false, errCode, errMsg);
            break;
          }
          const outbound = this.outboundStreams.get(sid);
          if (outbound) {
            this.outboundStreams.delete(sid);
            outbound._onRemoteClose(errCode ?? "INTERNAL_ERROR", errMsg ?? "stream closed with error");
          }
        }
        break;
      }
      default:
        break;
    }
  }

  private async dispatchIncomingRequest(req: IncomingRequest): Promise<void> {
    const handler = this.requestHandlers.get(req.channel);
    const ws = this.ws;
    if (!handler || !ws || ws.readyState !== WebSocket.OPEN) {
      return;
    }
    try {
      const result = await handler(req);
      const encoded = encodeOutbound(result);
      if (this.ws === ws && ws.readyState === WebSocket.OPEN) {
        ws.send(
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
      if (this.ws === ws && ws.readyState === WebSocket.OPEN) {
        ws.send(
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
