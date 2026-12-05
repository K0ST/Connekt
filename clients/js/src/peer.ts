/**
 * Zero-dependency H5 / Browser Peer SDK (`@connekt/client/peer`).
 *
 * Mirrors the Android and iOS Peer SDKs 1:1 over the standard `CK v1` binary WebSocket protocol
 * (`/ws`), so any phone/tablet/desktop browser can join PC Hub as a full Peer node without
 * installing a native app:
 * - Outbound calls default `to = Target.PC` (`data` first, optional `to` second).
 * - Listeners registered before `connect()` are preserved automatically across reconnects.
 * - Full support for DATA (post/send/multicast/broadcast), bidirectional RPC (request/onRequest),
 *   and 0-RTT multiplexed binary streams (openStream/onStream/writeFromBlob/readToBlob).
 */

import {
  ConnektError,
  DEFAULT_STREAM_CHUNK_SIZE,
  Payload,
  Target,
  toRawBytes,
  type ErrorCode,
  type PayloadEncoding,
  type PayloadInput,
  type PeerInfo,
  type StreamMeta,
  type Subscription,
  type TargetInput,
  type TransportKind,
} from "./common.ts";
import {
  decodeFrame,
  encodeFrame,
  FLAG_IS_ERROR,
  FrameType,
  isFrameError,
  makeFrame,
  parseFrameHeader,
  type Frame,
  type HelloAckHeader,
  type HelloHeader,
  type PeerListHeader,
  type RouteHeader,
} from "./protocol.ts";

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

export type ConnectionState =
  | { status: "disconnected" }
  | { status: "connecting" }
  | { status: "connected"; activeTransport: TransportKind; allTransports: TransportKind[] };

export interface IncomingMessage {
  src: string;
  dst: string;
  channel: string;
  payload: Payload;
  text: string;
  bytes: Uint8Array;
}

export interface IncomingRequest {
  reqId: number;
  src: string;
  channel: string;
  payload: Payload;
  text: string;
  bytes: Uint8Array;
}

export interface OutboundStream {
  readonly streamId: number;
  readonly channel: string;
  readonly isClosed: boolean;
  write(data: PayloadInput): Promise<void>;
  tryWrite(data: PayloadInput): boolean;
  /** Streams a browser Blob / File in constant O(1) memory (64 KiB chunks). */
  writeFromBlob(blob: Blob, chunkSize?: number): Promise<number>;
  close(): void;
  abort(reason?: string): void;
}

export interface InboundStream extends AsyncIterable<Payload> {
  readonly streamId: number;
  readonly src: string;
  readonly channel: string;
  readonly meta: StreamMeta;
  readonly isFinished: boolean;
  /** Collects the stream directly into a browser Blob (useful for File Drop downloads). */
  readToBlob(mimeType?: string): Promise<Blob>;
  reject(reason?: string): void;
  cancel(reason?: string): void;
}

export type MessageListener = (msg: IncomingMessage) => void;
export type RequestHandler = (req: IncomingRequest) => PayloadInput | Promise<PayloadInput>;
export type StreamHandler = (stream: InboundStream) => void | Promise<void>;
export type StateListener = (state: ConnectionState) => void;
export type PeersListener = (peers: PeerInfo[]) => void;

export interface PeerTransportCallbacks {
  onFrame(bytes: Uint8Array): void;
  onClose(reason?: string): void;
}

/**
 * Internal transport adapter boundary allowing `@connekt/client/peer` to swap between:
 * - Standard browser `WebSocket` (`CK v1` binary frames over LAN `/ws`),
 * - Hybrid native WebView bridge (`window.__CONNEKT_NATIVE__`), or
 * - Mini-program socket adapters, without changing any public Peer API.
 */
export interface PeerTransportAdapter {
  readonly kind: TransportKind;
  readonly isOpen: boolean;
  connect(url: string, callbacks: PeerTransportCallbacks): Promise<void>;
  disconnect(): void;
  sendFrame(bytes: Uint8Array): void;
  canSend(): boolean;
}

const MAX_WS_BUFFERED_BYTES = 4 * 1024 * 1024;
const SDK_VERSION = "0.1.0";

/** Standard WebSocket adapter sending/receiving raw `CK v1` binary frames. */
export class BrowserWsAdapter implements PeerTransportAdapter {
  readonly kind: TransportKind = "lan";
  private ws: WebSocket | null = null;

  get isOpen(): boolean {
    return this.ws !== null && this.ws.readyState === WebSocket.OPEN;
  }

  connect(url: string, callbacks: PeerTransportCallbacks): Promise<void> {
    this.disconnect();
    return new Promise((resolve, reject) => {
      let opened = false;
      let closedNotified = false;
      const ws = new WebSocket(url);
      ws.binaryType = "arraybuffer";
      this.ws = ws;

      const notifyClose = (reason?: string): void => {
        if (closedNotified) return;
        closedNotified = true;
        if (this.ws === ws) this.ws = null;
        callbacks.onClose(reason);
      };

      ws.addEventListener("open", () => {
        opened = true;
        resolve();
      });

      ws.addEventListener("error", () => {
        if (!opened) {
          if (this.ws === ws) this.ws = null;
          reject(new ConnektError("PEER_OFFLINE", `Failed to connect WebSocket to ${url}`));
        }
      });

      ws.addEventListener("close", (evt) => {
        if (!opened) {
          if (this.ws === ws) this.ws = null;
          reject(
            new ConnektError(
              "PEER_OFFLINE",
              `WebSocket closed before opening (code=${evt.code})`,
            ),
          );
          return;
        }
        notifyClose(evt.reason || `code=${evt.code}`);
      });

      ws.addEventListener("message", (evt) => {
        if (evt.data instanceof ArrayBuffer) {
          callbacks.onFrame(new Uint8Array(evt.data));
        } else if (typeof Blob !== "undefined" && evt.data instanceof Blob) {
          void evt.data.arrayBuffer().then((buf) => callbacks.onFrame(new Uint8Array(buf)));
        }
      });
    });
  }

  disconnect(): void {
    const ws = this.ws;
    this.ws = null;
    if (ws && (ws.readyState === WebSocket.OPEN || ws.readyState === WebSocket.CONNECTING)) {
      try {
        ws.close();
      } catch {
        // Ignore close races.
      }
    }
  }

  sendFrame(bytes: Uint8Array): void {
    if (!this.ws || this.ws.readyState !== WebSocket.OPEN) {
      throw new ConnektError("PEER_OFFLINE", "WebSocket transport is not open");
    }
    this.ws.send(bytes);
  }

  canSend(): boolean {
    return (
      this.ws !== null &&
      this.ws.readyState === WebSocket.OPEN &&
      this.ws.bufferedAmount < MAX_WS_BUFFERED_BYTES
    );
  }
}

export interface ConnektPeerOptions {
  /**
   * Explicit Hub WebSocket URL (e.g. `"ws://192.168.1.10:9527/ws"`).
   * When omitted, resolved automatically in order:
   * 1. URL query `?hub=...`
   * 2. Same-origin `ws(s)://${location.host}/ws`
   * 3. `localStorage` cached Hub URL
   */
  url?: string;
  /** Display name reported in HELLO (defaults to `document.title` or `"Web Peer"`). */
  appName?: string;
  /** Logical package/app identifier (defaults to `location.hostname` or `"web.page"`). */
  packageName?: string;
  /** Persist stable `peerId` and last Hub URL in `localStorage` (default: `true`). */
  persistIdentity?: boolean;
  /** Auto-reconnect with exponential backoff on disconnect (default: `true`). */
  autoReconnect?: boolean;
  maxReconnectDelayMs?: number;
  handshakeTimeoutMs?: number;
  defaultRequestTimeoutMs?: number;
  /** Optional custom transport adapter factory or instance (advanced / testing / WebView bridge). */
  transportAdapter?: PeerTransportAdapter;
}

const STORAGE_PEER_ID_KEY = "connekt.peer.id";
const STORAGE_LAST_HUB_KEY = "connekt.peer.last_hub_url";

function getSafeStorage(): Storage | null {
  try {
    if (typeof globalThis !== "undefined" && "localStorage" in globalThis && globalThis.localStorage) {
      return globalThis.localStorage;
    }
  } catch {
    // Ignore restricted storage contexts (private browsing / sandboxed iframes).
  }
  return null;
}

function generateRandomId(): string {
  if (typeof crypto !== "undefined" && typeof crypto.randomUUID === "function") {
    return crypto.randomUUID().replace(/-/g, "").slice(0, 12);
  }
  return Math.random().toString(36).slice(2, 14);
}

function detectClientEnvironment(options: ConnektPeerOptions): {
  appName: string;
  packageName: string;
  model: string;
  manufacturer: string;
  osVersion: string;
} {
  const g = globalThis as {
    document?: { title?: string };
    location?: Location;
    navigator?: { userAgent?: string };
  };
  const ua = g.navigator?.userAgent ?? "";
  const docTitle = g.document?.title?.trim();
  const host = g.location?.hostname?.trim();

  let manufacturer = "Browser";
  let model = "Web Browser";
  let osVersion = "Web";

  if (/iPhone/i.test(ua)) {
    manufacturer = "Apple";
    model = /CriOS/i.test(ua) ? "iPhone Chrome" : "iPhone Safari";
    const m = ua.match(/OS (\d+[_.]\d+)/);
    osVersion = m ? `iOS ${m[1].replace("_", ".")}` : "iOS";
  } else if (/iPad/i.test(ua)) {
    manufacturer = "Apple";
    model = "iPad Safari";
    const m = ua.match(/OS (\d+[_.]\d+)/);
    osVersion = m ? `iPadOS ${m[1].replace("_", ".")}` : "iPadOS";
  } else if (/Android/i.test(ua)) {
    manufacturer = "Android";
    model = /Chrome/i.test(ua) ? "Android Chrome" : "Android Browser";
    const m = ua.match(/Android\s+([\d.]+)/i);
    osVersion = m ? `Android ${m[1]}` : "Android";
  } else if (/Macintosh|Mac OS X/i.test(ua)) {
    manufacturer = "Apple";
    model = /Chrome/i.test(ua) ? "Mac Chrome" : /Safari/i.test(ua) ? "Mac Safari" : "Mac Browser";
    osVersion = "macOS";
  } else if (/Windows/i.test(ua)) {
    manufacturer = "PC";
    model = /Edg/i.test(ua) ? "Windows Edge" : /Chrome/i.test(ua) ? "Windows Chrome" : "Windows Browser";
    osVersion = "Windows";
  } else if (typeof process !== "undefined" && process.versions?.node) {
    manufacturer = "Node.js";
    model = `Node ${process.versions.node}`;
    osVersion = process.platform;
  }

  return {
    appName: options.appName?.trim() || docTitle || "Web Peer",
    packageName: options.packageName?.trim() || host || "web.page",
    model,
    manufacturer,
    osVersion,
  };
}

/**
 * Resolves the target PC Hub WebSocket URL using the zero-config priority chain:
 * explicit URL -> `?hub=` query param -> same-origin `/ws` -> cached `localStorage` URL.
 */
export function resolveHubUrl(explicitUrl?: string): string | null {
  if (explicitUrl && explicitUrl.trim().length > 0) {
    return explicitUrl.trim();
  }
  const loc =
    typeof globalThis !== "undefined" && "location" in globalThis
      ? (globalThis as { location?: Location }).location
      : undefined;

  if (loc && typeof loc.search === "string" && loc.search.length > 0) {
    const params = new URLSearchParams(loc.search);
    const fromQuery = params.get("hub")?.trim();
    if (fromQuery) return fromQuery;
  }

  const storage = getSafeStorage();
  const cached = storage?.getItem(STORAGE_LAST_HUB_KEY)?.trim();

  if (loc && (loc.protocol === "http:" || loc.protocol === "https:") && loc.host) {
    const wsProto = loc.protocol === "https:" ? "wss:" : "ws:";
    return `${wsProto}//${loc.host}/ws`;
  }

  return cached || null;
}

function buildTargetFields(to: TargetInput): { dst: string; dsts?: string[] } {
  if (typeof to === "string") {
    return { dst: to };
  }
  return { dst: "", dsts: Array.from(to) };
}

class PeerOutboundStream implements OutboundStream {
  readonly streamId: number;
  readonly channel: string;
  private readonly peer: ConnektPeer;
  private closed = false;
  private remoteError: ConnektError | null = null;

  constructor(peer: ConnektPeer, streamId: number, channel: string) {
    this.peer = peer;
    this.streamId = streamId;
    this.channel = channel;
  }

  get isClosed(): boolean {
    return this.closed;
  }

  _onRemoteClose(code: ErrorCode, message: string): void {
    this.closed = true;
    this.remoteError = new ConnektError(code, message);
  }

  async write(data: PayloadInput): Promise<void> {
    if (this.closed) {
      throw this.remoteError ?? new ConnektError("STREAM_CANCELLED", "Stream is already closed");
    }
    const bytes = toRawBytes(data);
    for (let offset = 0; offset < bytes.byteLength; offset += DEFAULT_STREAM_CHUNK_SIZE) {
      if (this.closed) {
        throw this.remoteError ?? new ConnektError("STREAM_CANCELLED", "Stream closed mid-write");
      }
      await this.peer._waitWritable();
      if (this.closed) {
        throw this.remoteError ?? new ConnektError("STREAM_CANCELLED", "Stream closed mid-write");
      }
      const slice = bytes.subarray(
        offset,
        Math.min(offset + DEFAULT_STREAM_CHUNK_SIZE, bytes.byteLength),
      );
      this.peer._sendStreamChunk(this.streamId, slice);
    }
  }

  tryWrite(data: PayloadInput): boolean {
    if (this.closed || !this.peer._canSend()) return false;
    const bytes = toRawBytes(data);
    for (let offset = 0; offset < bytes.byteLength; offset += DEFAULT_STREAM_CHUNK_SIZE) {
      if (this.closed || !this.peer._canSend()) return false;
      const slice = bytes.subarray(
        offset,
        Math.min(offset + DEFAULT_STREAM_CHUNK_SIZE, bytes.byteLength),
      );
      try {
        this.peer._sendStreamChunk(this.streamId, slice);
      } catch {
        return false;
      }
    }
    return true;
  }

  async writeFromBlob(blob: Blob, chunkSize = DEFAULT_STREAM_CHUNK_SIZE): Promise<number> {
    const step = Math.max(1024, chunkSize);
    let total = 0;
    for (let offset = 0; offset < blob.size; offset += step) {
      if (this.closed) {
        throw this.remoteError ?? new ConnektError("STREAM_CANCELLED", "Stream closed mid-write");
      }
      const sliceBlob = blob.slice(offset, Math.min(offset + step, blob.size));
      const buf = new Uint8Array(await sliceBlob.arrayBuffer());
      await this.write(buf);
      total += buf.byteLength;
    }
    return total;
  }

  close(): void {
    if (this.closed) return;
    this.closed = true;
    this.peer._closeOutboundStream(this.streamId, this.channel, true);
  }

  abort(reason = "aborted"): void {
    if (this.closed) return;
    this.closed = true;
    this.peer._closeOutboundStream(this.streamId, this.channel, false, "HANDLER_ERROR", reason);
  }
}

type StreamQueueItem =
  | { kind: "chunk"; payload: Payload }
  | { kind: "eof" }
  | { kind: "error"; err: ConnektError };

class PeerInboundStream implements InboundStream {
  readonly streamId: number;
  readonly src: string;
  readonly channel: string;
  readonly meta: StreamMeta;
  private readonly peer: ConnektPeer;
  private readonly queue: StreamQueueItem[] = [];
  private waiter: ((item: StreamQueueItem) => void) | null = null;
  private finished = false;

  constructor(peer: ConnektPeer, streamId: number, src: string, channel: string, meta: StreamMeta) {
    this.peer = peer;
    this.streamId = streamId;
    this.src = src;
    this.channel = channel;
    this.meta = meta;
  }

  get isFinished(): boolean {
    return this.finished;
  }

  _pushChunk(bytes: Uint8Array): void {
    if (this.finished) return;
    this.enqueue({ kind: "chunk", payload: new Payload(bytes, "base64") });
  }

  _pushClose(ok: boolean, errCode?: ErrorCode, errMsg?: string): void {
    if (this.finished) return;
    this.finished = true;
    if (ok) {
      this.enqueue({ kind: "eof" });
    } else {
      this.enqueue({
        kind: "error",
        err: new ConnektError(errCode ?? "INTERNAL_ERROR", errMsg ?? "Stream closed with error"),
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
    if (this.queue.length > 0) {
      return Promise.resolve(this.queue.shift()!);
    }
    return new Promise((resolve) => {
      this.waiter = resolve;
    });
  }

  reject(reason = "rejected"): void {
    if (this.finished) return;
    this.finished = true;
    this.queue.length = 0;
    this.enqueue({ kind: "eof" });
    this.peer._terminateInboundStream(this.streamId, this.channel, "STREAM_REJECTED", reason);
  }

  cancel(reason = "cancelled"): void {
    if (this.finished) return;
    this.finished = true;
    this.queue.length = 0;
    this.enqueue({ kind: "eof" });
    this.peer._terminateInboundStream(this.streamId, this.channel, "STREAM_CANCELLED", reason);
  }

  async readToBlob(mimeType?: string): Promise<Blob> {
    const parts: BlobPart[] = [];
    for await (const chunk of this) {
      const copy = new Uint8Array(chunk.bytes.byteLength);
      copy.set(chunk.bytes);
      parts.push(copy);
    }
    const resolvedType = mimeType ?? this.meta.mime ?? "application/octet-stream";
    return new Blob(parts, { type: resolvedType });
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
 * Channel-scoped handle mirroring Android & iOS `ConnektChannel`.
 * Outbound methods default `to = Target.PC`.
 */
export class ConnektPeerChannel {
  readonly name: string;
  private readonly peerProvider: () => ConnektPeer;

  constructor(name: string, peerProvider: () => ConnektPeer) {
    this.name = name;
    this.peerProvider = peerProvider;
  }

  /** Non-blocking fire-and-forget send. Returns `false` when offline. Defaults `to = Target.PC`. */
  post(data: PayloadInput, to: TargetInput = Target.PC): boolean {
    return this.peerProvider()._post(this.name, data, to);
  }

  /** Reliable async send. Throws `ConnektError` when offline. Defaults `to = Target.PC`. */
  send(data: PayloadInput, to: TargetInput = Target.PC): Promise<void> {
    return this.peerProvider()._send(this.name, data, to);
  }

  /** Bidirectional RPC returning unified `Payload`. Defaults `to = Target.PC`. */
  request(
    data: PayloadInput = Payload.EMPTY,
    to: string = Target.PC,
    timeoutMs?: number,
  ): Promise<Payload> {
    return this.peerProvider()._request(this.name, data, to, timeoutMs);
  }

  /** Opens a 0-RTT unidirectional outbound stream. Defaults `to = Target.PC`. */
  openStream(to: TargetInput = Target.PC, meta: StreamMeta = {}): OutboundStream {
    return this.peerProvider()._openStream(this.name, to, meta);
  }

  /** Subscribes to incoming `DATA` messages on this channel. Safe before or after `connect()`. */
  onMessage(listener: MessageListener): Subscription {
    return this.peerProvider()._onMessage(this.name, listener);
  }

  /** Registers a `REQ` handler on this channel. Safe before or after `connect()`. */
  onRequest(handler: RequestHandler): Subscription {
    return this.peerProvider()._onRequest(this.name, handler);
  }

  /** Registers an incoming stream handler on this channel. Safe before or after `connect()`. */
  onStream(handler: StreamHandler): Subscription {
    return this.peerProvider()._onStream(this.name, handler);
  }
}

/** Independent multi-instance H5 Peer client (mirrors Android/iOS `ConnektClient`). */
export class ConnektPeer {
  readonly peerId: string;
  private readonly deviceId: string;
  private options: ConnektPeerOptions;
  private adapter: PeerTransportAdapter | null = null;
  private activeUrl: string | null = null;
  private currentState: ConnectionState = { status: "disconnected" };
  private peersCache: PeerInfo[] = [];

  private shouldRun = false;
  private reconnectAttempt = 0;
  private reconnectTimer: ReturnType<typeof setTimeout> | null = null;
  private heartbeatTimer: ReturnType<typeof setInterval> | null = null;
  private connectionGeneration = 0;

  private reqSeq = 1;
  private streamSeq = 1;

  private pendingHandshake: {
    resolve: (ack: HelloAckHeader) => void;
    reject: (err: Error) => void;
    timer: ReturnType<typeof setTimeout>;
  } | null = null;

  private readonly pendingReqs = new Map<
    number,
    {
      resolve: (payload: Payload) => void;
      reject: (err: Error) => void;
      timer: ReturnType<typeof setTimeout>;
    }
  >();
  private readonly outboundStreams = new Map<number, PeerOutboundStream>();
  private readonly inboundStreams = new Map<number, PeerInboundStream>();

  private readonly messageListeners = new Map<string, Set<MessageListener>>();
  private readonly anyMessageListeners = new Set<MessageListener>();
  private readonly requestHandlers = new Map<string, RequestHandler>();
  private readonly streamHandlers = new Map<string, StreamHandler>();
  private readonly stateListeners = new Set<StateListener>();
  private readonly peersListeners = new Set<PeersListener>();

  constructor(options: ConnektPeerOptions = {}) {
    this.options = { ...options };
    this.peerId = this.loadOrCreatePeerId(options.persistIdentity !== false);
    this.deviceId = this.peerId;
  }

  get isConnected(): boolean {
    return this.currentState.status === "connected";
  }

  get state(): ConnectionState {
    return this.currentState;
  }

  get peers(): PeerInfo[] {
    return [...this.peersCache];
  }

  /** Connects to PC Hub; resolves once `HELLO_ACK` completes (auto-reconnect continues in background). */
  async connect(url?: string): Promise<void> {
    const resolved = resolveHubUrl(url ?? this.options.url);
    if (!resolved) {
      throw new ConnektError(
        "INVALID_REQUEST",
        "Unable to resolve Hub WebSocket URL; pass { url } or open with ?hub=ws://<ip>:9527/ws",
      );
    }
    this.activeUrl = resolved;
    this.shouldRun = true;
    this.reconnectAttempt = 0;
    this.clearReconnectTimer();

    if (this.options.persistIdentity !== false) {
      getSafeStorage()?.setItem(STORAGE_LAST_HUB_KEY, resolved);
    }

    await this.openOnce(resolved);
  }

  /** Disconnects from PC Hub and stops background reconnect loops. */
  disconnect(): void {
    this.shouldRun = false;
    this.connectionGeneration += 1;
    this.clearReconnectTimer();
    this.clearHeartbeatTimer();
    this.rejectHandshake(new ConnektError("PEER_OFFLINE", "ConnektPeer disconnected"));

    const adapter = this.adapter;
    this.adapter = null;
    adapter?.disconnect();

    this.failInFlight("ConnektPeer disconnected");
    this.peersCache = [];
    this.setState({ status: "disconnected" });
    this.emitPeers();
  }

  /** Runtime hub switch (updates cached URL and reconnects cleanly). */
  async switchHub(url: string): Promise<void> {
    this.options = { ...this.options, url };
    this.disconnect();
    await this.connect(url);
  }

  /** @internal */
  _configure(options: ConnektPeerOptions): void {
    this.options = { ...this.options, ...options };
  }

  channel(name: string): ConnektPeerChannel {
    return new ConnektPeerChannel(name, () => this);
  }

  onAnyMessage(listener: MessageListener): Subscription {
    this.anyMessageListeners.add(listener);
    return { cancel: () => this.anyMessageListeners.delete(listener) };
  }

  onStateChanged(listener: StateListener): Subscription {
    this.stateListeners.add(listener);
    return { cancel: () => this.stateListeners.delete(listener) };
  }

  onPeersChanged(listener: PeersListener): Subscription {
    this.peersListeners.add(listener);
    return { cancel: () => this.peersListeners.delete(listener) };
  }

  /** @internal */
  _post(channel: string, data: PayloadInput, to: TargetInput): boolean {
    if (!this.isConnected || !this._canSend()) return false;
    try {
      const frame = makeFrame({
        frameType: FrameType.DATA,
        headerObj: {
          src: this.peerId,
          ...buildTargetFields(to),
          ch: channel,
        } satisfies RouteHeader,
        payload: toRawBytes(data),
      });
      this.sendWireFrame(frame);
      return true;
    } catch {
      return false;
    }
  }

  /** @internal */
  async _send(channel: string, data: PayloadInput, to: TargetInput): Promise<void> {
    if (!this.isConnected || !this.adapter?.isOpen) {
      throw new ConnektError("PEER_OFFLINE", "ConnektPeer is not connected");
    }
    await this._waitWritable();
    if (!this.isConnected || !this.adapter?.isOpen) {
      throw new ConnektError("PEER_OFFLINE", "ConnektPeer is not connected");
    }
    const frame = makeFrame({
      frameType: FrameType.DATA,
      headerObj: {
        src: this.peerId,
        ...buildTargetFields(to),
        ch: channel,
      } satisfies RouteHeader,
      payload: toRawBytes(data),
    });
    this.sendWireFrame(frame);
  }

  /** @internal */
  async _request(
    channel: string,
    data: PayloadInput,
    to: string,
    timeoutMs?: number,
  ): Promise<Payload> {
    if (!this.isConnected || !this.adapter?.isOpen) {
      throw new ConnektError("PEER_OFFLINE", "ConnektPeer is not connected");
    }
    const effectiveTimeout = timeoutMs ?? this.options.defaultRequestTimeoutMs ?? 5_000;
    const reqId = this.allocReqId();
    const frame = makeFrame({
      frameType: FrameType.REQ,
      reqId,
      headerObj: {
        src: this.peerId,
        dst: to,
        ch: channel,
      } satisfies RouteHeader,
      payload: toRawBytes(data),
    });

    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pendingReqs.delete(reqId);
        reject(new ConnektError("TIMEOUT", `Request timed out after ${effectiveTimeout}ms`));
      }, effectiveTimeout);

      this.pendingReqs.set(reqId, { resolve, reject, timer });
      try {
        this.sendWireFrame(frame);
      } catch (err) {
        clearTimeout(timer);
        this.pendingReqs.delete(reqId);
        reject(err);
      }
    });
  }

  /** @internal */
  _openStream(channel: string, to: TargetInput, meta: StreamMeta): OutboundStream {
    if (!this.isConnected || !this.adapter?.isOpen) {
      throw new ConnektError("PEER_OFFLINE", "ConnektPeer is not connected");
    }
    const streamId = this.allocStreamId();
    const stream = new PeerOutboundStream(this, streamId, channel);
    this.outboundStreams.set(streamId, stream);

    const header: RouteHeader = {
      src: this.peerId,
      ...buildTargetFields(to),
      ch: channel,
    };
    if (Object.keys(meta).length > 0) {
      header.meta = meta;
    }

    try {
      this.sendWireFrame(
        makeFrame({
          frameType: FrameType.STREAM_OPEN,
          streamId,
          headerObj: header,
        }),
      );
    } catch (err) {
      this.outboundStreams.delete(streamId);
      throw err;
    }
    return stream;
  }

  /** @internal */
  _canSend(): boolean {
    return this.adapter?.canSend() ?? false;
  }

  /** @internal */
  async _waitWritable(): Promise<void> {
    while (this.adapter?.isOpen && !this.adapter.canSend()) {
      await new Promise((r) => setTimeout(r, 4));
    }
  }

  /** @internal */
  _sendStreamChunk(streamId: number, payload: Uint8Array): void {
    if (!this.isConnected || !this.adapter?.isOpen) {
      throw new ConnektError("PEER_OFFLINE", "ConnektPeer is not connected");
    }
    this.sendWireFrame(
      makeFrame({
        frameType: FrameType.STREAM_CHUNK,
        streamId,
        payload,
      }),
    );
  }

  /** @internal */
  _closeOutboundStream(
    streamId: number,
    channel: string,
    ok: boolean,
    errCode?: ErrorCode,
    errMsg?: string,
  ): void {
    this.outboundStreams.delete(streamId);
    if (!this.adapter?.isOpen) return;
    try {
      if (ok) {
        this.sendWireFrame(makeFrame({ frameType: FrameType.STREAM_CLOSE, streamId }));
      } else {
        this.sendWireFrame(
          makeFrame({
            frameType: FrameType.STREAM_CLOSE,
            flags: FLAG_IS_ERROR,
            streamId,
            headerObj: {
              src: this.peerId,
              dst: "",
              ch: channel,
              err_code: errCode ?? "HANDLER_ERROR",
              err_msg: errMsg ?? "aborted",
            } satisfies RouteHeader,
          }),
        );
      }
    } catch {
      // Ignore send errors while tearing down.
    }
  }

  /** @internal */
  _terminateInboundStream(
    streamId: number,
    channel: string,
    errCode: ErrorCode,
    errMsg: string,
  ): void {
    this.inboundStreams.delete(streamId);
    if (!this.adapter?.isOpen) return;
    try {
      this.sendWireFrame(
        makeFrame({
          frameType: FrameType.STREAM_CLOSE,
          flags: FLAG_IS_ERROR,
          streamId,
          headerObj: {
            src: this.peerId,
            dst: "",
            ch: channel,
            err_code: errCode,
            err_msg: errMsg,
          } satisfies RouteHeader,
        }),
      );
    } catch {
      // Ignore send errors while tearing down.
    }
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
  _onStream(channel: string, handler: StreamHandler): Subscription {
    this.streamHandlers.set(channel, handler);
    return {
      cancel: () => {
        if (this.streamHandlers.get(channel) === handler) {
          this.streamHandlers.delete(channel);
        }
      },
    };
  }

  // --- Connection & Protocol Engine ---

  private async openOnce(url: string): Promise<void> {
    const gen = ++this.connectionGeneration;
    this.clearHeartbeatTimer();
    this.rejectHandshake(new ConnektError("PEER_OFFLINE", "Replaced by new connection attempt"));

    this.adapter?.disconnect();
    const adapter = this.options.transportAdapter ?? new BrowserWsAdapter();
    this.adapter = adapter;
    this.setState({ status: "connecting" });

    await adapter.connect(url, {
      onFrame: (bytes) => {
        if (gen !== this.connectionGeneration) return;
        this.handleRawFrame(bytes);
      },
      onClose: () => {
        if (gen !== this.connectionGeneration) return;
        this.handleTransportClosed();
      },
    });

    if (gen !== this.connectionGeneration) {
      adapter.disconnect();
      return;
    }

    const env = detectClientEnvironment(this.options);
    const hello: HelloHeader = {
      peer_id: this.peerId,
      device_id: this.deviceId,
      package_name: env.packageName,
      app_name: env.appName,
      process_name: "browser",
      pid: 0,
      platform: "web",
      model: env.model,
      manufacturer: env.manufacturer,
      os_version: env.osVersion,
      transport: adapter.kind,
      sdk_version: SDK_VERSION,
    };

    const handshakeTimeout = this.options.handshakeTimeoutMs ?? 5_000;
    const ack = await new Promise<HelloAckHeader>((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pendingHandshake = null;
        adapter.disconnect();
        reject(new ConnektError("TIMEOUT", `HELLO_ACK timed out after ${handshakeTimeout}ms`));
      }, handshakeTimeout);
      this.pendingHandshake = { resolve, reject, timer };
      try {
        this.sendWireFrame(makeFrame({ frameType: FrameType.HELLO, headerObj: hello }));
      } catch (err) {
        clearTimeout(timer);
        this.pendingHandshake = null;
        reject(err);
      }
    });

    if (gen !== this.connectionGeneration) return;
    this.reconnectAttempt = 0;
    this.setState({
      status: "connected",
      activeTransport: adapter.kind,
      allTransports: [adapter.kind],
    });
    this.startHeartbeat(ack.heartbeat_interval_ms);
  }

  private handleTransportClosed(): void {
    this.clearHeartbeatTimer();
    this.rejectHandshake(new ConnektError("PEER_OFFLINE", "Transport closed during handshake"));
    this.failInFlight("Connection closed");

    if (this.shouldRun && this.options.autoReconnect !== false && this.activeUrl) {
      this.setState({ status: "connecting" });
      this.scheduleReconnect();
    } else {
      this.peersCache = [];
      this.setState({ status: "disconnected" });
      this.emitPeers();
    }
  }

  private scheduleReconnect(): void {
    this.clearReconnectTimer();
    const maxDelay = this.options.maxReconnectDelayMs ?? 5_000;
    const delay = Math.min(500 * Math.pow(2, this.reconnectAttempt), maxDelay);
    this.reconnectAttempt += 1;

    this.reconnectTimer = setTimeout(() => {
      this.reconnectTimer = null;
      if (!this.shouldRun || !this.activeUrl) return;
      void this.openOnce(this.activeUrl).catch(() => {
        if (this.shouldRun && this.options.autoReconnect !== false) {
          this.scheduleReconnect();
        }
      });
    }, delay);
  }

  private startHeartbeat(intervalMs: number): void {
    this.clearHeartbeatTimer();
    const period = Math.max(2_000, intervalMs || 10_000);
    this.heartbeatTimer = setInterval(() => {
      if (!this.adapter?.isOpen) return;
      try {
        this.sendWireFrame(makeFrame({ frameType: FrameType.PING }));
      } catch {
        // Close event will trigger reconnect.
      }
    }, period);
  }

  private handleRawFrame(bytes: Uint8Array): void {
    let frame: Frame;
    try {
      frame = decodeFrame(bytes);
    } catch {
      return;
    }

    switch (frame.frameType) {
      case FrameType.HELLO_ACK: {
        const pending = this.pendingHandshake;
        if (!pending) break;
        clearTimeout(pending.timer);
        this.pendingHandshake = null;
        try {
          pending.resolve(parseFrameHeader<HelloAckHeader>(frame));
        } catch (err) {
          pending.reject(err instanceof Error ? err : new Error(String(err)));
        }
        break;
      }

      case FrameType.PING: {
        try {
          this.sendWireFrame(makeFrame({ frameType: FrameType.PONG }));
        } catch {
          // Ignore write failures.
        }
        break;
      }

      case FrameType.PONG:
        break;

      case FrameType.PEER_LIST: {
        try {
          const parsed = parseFrameHeader<PeerListHeader>(frame);
          this.peersCache = parsed.peers ?? [];
          this.emitPeers();
        } catch {
          // Ignore malformed peer list.
        }
        break;
      }

      case FrameType.DATA: {
        let route: RouteHeader;
        try {
          route = parseFrameHeader<RouteHeader>(frame);
        } catch {
          break;
        }
        const payload = new Payload(frame.payload, "base64");
        const msg: IncomingMessage = {
          src: route.src ?? "",
          dst: route.dst ?? "",
          channel: route.ch ?? "",
          payload,
          text: payload.text,
          bytes: payload.bytes,
        };
        for (const l of this.anyMessageListeners) l(msg);
        const set = this.messageListeners.get(msg.channel);
        if (set) {
          for (const l of set) l(msg);
        }
        break;
      }

      case FrameType.REQ: {
        let route: RouteHeader;
        try {
          route = parseFrameHeader<RouteHeader>(frame);
        } catch {
          break;
        }
        const payload = new Payload(frame.payload, "base64");
        const req: IncomingRequest = {
          reqId: frame.reqId,
          src: route.src ?? "",
          channel: route.ch ?? "",
          payload,
          text: payload.text,
          bytes: payload.bytes,
        };
        void this.dispatchIncomingRequest(req);
        break;
      }

      case FrameType.RESP: {
        const pending = this.pendingReqs.get(frame.reqId);
        if (!pending) break;
        clearTimeout(pending.timer);
        this.pendingReqs.delete(frame.reqId);
        if (isFrameError(frame)) {
          let code: ErrorCode = "INTERNAL_ERROR";
          let message = "Request failed";
          if (frame.header.byteLength > 0) {
            try {
              const hdr = parseFrameHeader<RouteHeader>(frame);
              code = hdr.err_code ?? code;
              message = hdr.err_msg ?? message;
            } catch {
              // Fall back to defaults.
            }
          }
          pending.reject(new ConnektError(code, message));
        } else {
          pending.resolve(new Payload(frame.payload, "base64"));
        }
        break;
      }

      case FrameType.STREAM_OPEN: {
        let route: RouteHeader;
        try {
          route = parseFrameHeader<RouteHeader>(frame);
        } catch {
          break;
        }
        const sid = frame.streamId;
        const ch = route.ch ?? "";
        const handler = this.streamHandlers.get(ch);
        if (!handler) {
          this._terminateInboundStream(
            sid,
            ch,
            "NO_HANDLER",
            `No stream handler registered for channel '${ch}'`,
          );
          break;
        }
        const stream = new PeerInboundStream(this, sid, route.src ?? "", ch, route.meta ?? {});
        this.inboundStreams.set(sid, stream);
        void Promise.resolve(handler(stream))
          .catch(() => {
            if (!stream.isFinished) stream.cancel("stream handler threw");
          })
          .finally(() => {
            if (!stream.isFinished) stream.cancel("stream handler returned before EOF");
          });
        break;
      }

      case FrameType.STREAM_CHUNK: {
        const inbound = this.inboundStreams.get(frame.streamId);
        if (inbound) {
          inbound._pushChunk(frame.payload);
        }
        break;
      }

      case FrameType.STREAM_CLOSE: {
        const sid = frame.streamId;
        const isErr = isFrameError(frame);
        let errCode: ErrorCode | undefined;
        let errMsg: string | undefined;
        if (isErr && frame.header.byteLength > 0) {
          try {
            const hdr = parseFrameHeader<RouteHeader>(frame);
            errCode = hdr.err_code;
            errMsg = hdr.err_msg;
          } catch {
            // Fall back to defaults.
          }
        }

        // Clean EOF (`!isErr`) can only close an inbound stream from the Hub/sender.
        if (!isErr) {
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
            outbound._onRemoteClose(errCode ?? "STREAM_CANCELLED", errMsg ?? "Stream closed by remote");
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
            outbound._onRemoteClose(errCode ?? "STREAM_CANCELLED", errMsg ?? "Stream closed by remote");
          }
        }
        break;
      }
    }
  }

  private async dispatchIncomingRequest(req: IncomingRequest): Promise<void> {
    const handler = this.requestHandlers.get(req.channel);
    if (!handler) {
      this.sendResponseError(req, "NO_HANDLER", `No request handler registered for '${req.channel}'`);
      return;
    }
    try {
      const result = await handler(req);
      if (!this.adapter?.isOpen) return;
      this.sendWireFrame(
        makeFrame({
          frameType: FrameType.RESP,
          reqId: req.reqId,
          headerObj: {
            src: this.peerId,
            dst: req.src,
            ch: req.channel,
          } satisfies RouteHeader,
          payload: toRawBytes(result),
        }),
      );
    } catch (err) {
      const code: ErrorCode = err instanceof ConnektError ? err.code : "HANDLER_ERROR";
      const msg = err instanceof Error ? err.message : String(err);
      this.sendResponseError(req, code, msg);
    }
  }

  private sendResponseError(req: IncomingRequest, code: ErrorCode, msg: string): void {
    if (!this.adapter?.isOpen) return;
    try {
      this.sendWireFrame(
        makeFrame({
          frameType: FrameType.RESP,
          flags: FLAG_IS_ERROR,
          reqId: req.reqId,
          headerObj: {
            src: this.peerId,
            dst: req.src,
            ch: req.channel,
            err_code: code,
            err_msg: msg,
          } satisfies RouteHeader,
        }),
      );
    } catch {
      // Ignore write failures.
    }
  }

  private sendWireFrame(frame: Frame): void {
    if (!this.adapter?.isOpen) {
      throw new ConnektError("PEER_OFFLINE", "ConnektPeer transport is not open");
    }
    this.adapter.sendFrame(encodeFrame(frame));
  }

  private allocReqId(): number {
    const id = this.reqSeq;
    this.reqSeq = (this.reqSeq + 1) & 0x7fffffff;
    if (this.reqSeq === 0) this.reqSeq = 1;
    return id;
  }

  /** Allocates ODD non-zero stream IDs (1, 3, 5, ...), disjoint from Hub-allocated EVEN IDs. */
  private allocStreamId(): number {
    const id = (this.streamSeq & 0x7fffffff) | 1;
    this.streamSeq = ((id + 2) & 0x7fffffff) | 1;
    return id;
  }

  private clearReconnectTimer(): void {
    if (this.reconnectTimer !== null) {
      clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
    }
  }

  private clearHeartbeatTimer(): void {
    if (this.heartbeatTimer !== null) {
      clearInterval(this.heartbeatTimer);
      this.heartbeatTimer = null;
    }
  }

  private rejectHandshake(err: Error): void {
    if (this.pendingHandshake) {
      clearTimeout(this.pendingHandshake.timer);
      const pending = this.pendingHandshake;
      this.pendingHandshake = null;
      pending.reject(err);
    }
  }

  private failInFlight(reason: string): void {
    for (const [id, pending] of this.pendingReqs) {
      clearTimeout(pending.timer);
      pending.reject(new ConnektError("PEER_OFFLINE", reason));
      this.pendingReqs.delete(id);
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

  private setState(next: ConnectionState): void {
    this.currentState = next;
    for (const listener of this.stateListeners) {
      listener(next);
    }
  }

  private emitPeers(): void {
    const snapshot = [...this.peersCache];
    for (const listener of this.peersListeners) {
      listener(snapshot);
    }
  }

  private loadOrCreatePeerId(persist: boolean): string {
    const storage = persist ? getSafeStorage() : null;
    const existing = storage?.getItem(STORAGE_PEER_ID_KEY)?.trim();
    if (existing) return existing;
    const created = `web:${generateRandomId()}`;
    storage?.setItem(STORAGE_PEER_ID_KEY, created);
    return created;
  }
}

let defaultPeer: ConnektPeer | null = null;

function getOrCreateDefaultPeer(): ConnektPeer {
  if (!defaultPeer) {
    defaultPeer = new ConnektPeer();
  }
  return defaultPeer;
}

/**
 * Zero-boilerplate global singleton facade mirroring Android & iOS `Connekt`.
 * Listeners registered via `Connekt.channel(...).onMessage(...)` before `Connekt.connect()`
 * are automatically preserved on the lazy singleton instance.
 */
export const Connekt = {
  async connect(options: ConnektPeerOptions = {}): Promise<ConnektPeer> {
    const peer = getOrCreateDefaultPeer();
    peer._configure(options);
    await peer.connect(options.url);
    return peer;
  },

  disconnect(): void {
    defaultPeer?.disconnect();
  },

  get peerId(): string {
    return getOrCreateDefaultPeer().peerId;
  },

  get isConnected(): boolean {
    return defaultPeer?.isConnected ?? false;
  },

  get state(): ConnectionState {
    return defaultPeer?.state ?? { status: "disconnected" };
  },

  get peers(): PeerInfo[] {
    return defaultPeer?.peers ?? [];
  },

  switchHub(url: string): Promise<void> {
    return getOrCreateDefaultPeer().switchHub(url);
  },

  channel(name: string): ConnektPeerChannel {
    return new ConnektPeerChannel(name, getOrCreateDefaultPeer);
  },

  onAnyMessage(listener: MessageListener): Subscription {
    return getOrCreateDefaultPeer().onAnyMessage(listener);
  },

  onStateChanged(listener: StateListener): Subscription {
    return getOrCreateDefaultPeer().onStateChanged(listener);
  },

  onPeersChanged(listener: PeersListener): Subscription {
    return getOrCreateDefaultPeer().onPeersChanged(listener);
  },
};
