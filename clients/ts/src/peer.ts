/**
 * Zero-dependency H5 / Browser Peer SDK (`@connekt/client/peer`).
 *
 * Mirrors the Android and iOS Peer SDKs 1:1 so business code writes the exact same
 * `Connekt.channel(name)` calls across native mobile and zero-install H5 web pages:
 * - Outbound calls default `to = Target.PC` (`data` first, optional `to` second).
 * - Listeners registered before `connect()` are preserved automatically.
 *
 * Interface skeleton: transport driver (`CK v1` binary frame WebSocket / optional WebView bridge)
 * is plugged behind `PeerTransportAdapter` in the next phase without changing this public API.
 */

import {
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

/**
 * Internal transport adapter boundary allowing `@connekt/client/peer` to swap between:
 * - Standard browser `WebSocket` (`CK v1` binary frames over LAN `/ws`),
 * - Hybrid native WebView bridge (`window.__CONNEKT_NATIVE__`), or
 * - Mini-program socket adapters, without changing any public Peer API.
 */
export interface PeerTransportAdapter {
  readonly kind: TransportKind;
  connect(url: string): Promise<void>;
  disconnect(): void;
  sendFrame(bytes: Uint8Array): void;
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
  /** Optional custom transport adapter override (advanced / testing / WebView bridge). */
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
  private options: ConnektPeerOptions;
  private currentState: ConnectionState = { status: "disconnected" };
  private peersCache: PeerInfo[] = [];

  private readonly messageListeners = new Map<string, Set<MessageListener>>();
  private readonly anyMessageListeners = new Set<MessageListener>();
  private readonly requestHandlers = new Map<string, RequestHandler>();
  private readonly streamHandlers = new Map<string, StreamHandler>();
  private readonly stateListeners = new Set<StateListener>();
  private readonly peersListeners = new Set<PeersListener>();

  constructor(options: ConnektPeerOptions = {}) {
    this.options = { ...options };
    this.peerId = this.loadOrCreatePeerId(options.persistIdentity !== false);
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

  /** Connects to PC Hub; resolves once `HELLO_ACK` completes. */
  async connect(url?: string): Promise<void> {
    const resolved = resolveHubUrl(url ?? this.options.url);
    if (!resolved) {
      throw new ConnektError(
        "INVALID_REQUEST",
        "Unable to resolve Hub WebSocket URL; pass { url } or open with ?hub=ws://<ip>:9527/ws",
      );
    }
    if (this.options.persistIdentity !== false) {
      getSafeStorage()?.setItem(STORAGE_LAST_HUB_KEY, resolved);
    }
    throw new ConnektError(
      "INTERNAL_ERROR",
      "ConnektPeer transport driver is an interface skeleton; CK v1 WebSocket transport will be wired in Phase 2",
    );
  }

  /** Disconnects from PC Hub and stops background reconnect loops. */
  disconnect(): void {
    this.setState({ status: "disconnected" });
    this.peersCache = [];
    this.emitPeers();
  }

  /** Runtime hub switch (updates cached URL and reconnects). */
  async switchHub(url: string): Promise<void> {
    this.options = { ...this.options, url };
    this.disconnect();
    await this.connect(url);
  }

  /** Updates configuration options before connecting. */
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
  _post(_channel: string, _data: PayloadInput, _to: TargetInput): boolean {
    if (!this.isConnected) return false;
    return false;
  }

  /** @internal */
  async _send(_channel: string, _data: PayloadInput, _to: TargetInput): Promise<void> {
    throw new ConnektError("PEER_OFFLINE", "ConnektPeer is not connected");
  }

  /** @internal */
  async _request(
    _channel: string,
    _data: PayloadInput,
    _to: string,
    _timeoutMs?: number,
  ): Promise<Payload> {
    throw new ConnektError("PEER_OFFLINE", "ConnektPeer is not connected");
  }

  /** @internal */
  _openStream(_channel: string, _to: TargetInput, _meta: StreamMeta): OutboundStream {
    throw new ConnektError("PEER_OFFLINE", "ConnektPeer is not connected");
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
