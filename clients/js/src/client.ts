import { FileChannel, filePrefix, fileWindow, stopFileTransfers, type FileReceipt, type FileResult, type FileSendOptions } from "./files.ts";
import { webFiles, webFileHandler, type FileHandler } from "./web-files.ts";
export type {
  FileProgress,
  FileReceipt,
  FileResult,
  FileSegment,
  FileSegmentState,
  FileSendOptions,
  PathTransferStats,
} from "./files.ts";
export type { WebFileDestination, FileHandler, IncomingFile, FileSaveOptions } from "./web-files.ts";
/**
 * Browser Client SDK (`@connekt/client`).
 *
 * Mirrors the Android and iOS Client SDKs 1:1 over the standard `CK v1` binary WebSocket protocol
 * (`/ws`), so any phone/tablet/desktop browser can join PC Hub as a Client without
 * installing a native app:
 * - Use `sendTo`, `postTo`, and `requestTo` for explicit destinations. Shortcuts always target the PC.
 * - Listeners registered before `connect()` are preserved automatically across reconnects.
 * - Full support for messages and broadcasts, bidirectional RPC (requestTo/onRequest),
 *   and 0-RTT multiplexed binary streams (openStream/onStream/writeFromBlob/readToBlob).
 */

import {
  ConnektError,
  DEFAULT_STREAM_CHUNK_SIZE,
  StreamReader,
  StreamWriter,
  invokeListener,
  normalizePathInfo,
  Payload,
  Target,
  toRawBytes,
  validateTarget,
  type ErrorCode,
  type PayloadEncoding,
  type PayloadInput,
  type ConnectionInfo,
  type PathInfo,
  type PeerInfo,
  type StreamMeta,
  type Subscription,
  type TargetInput,
  type TransportKind,
} from "./common.ts";
import {
  decodeFrame,
  encodeFrame,
  FIXED_HEADER_LEN,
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
  type ConnectionInfo,
  type PathInfo,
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
  /** False means no chunks were sent. A failed send aborts the stream and throws STREAM_CANCELLED. */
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
export type ConnectionListener = (info: ConnectionInfo) => void;
export type PeersListener = (peers: PeerInfo[]) => void;

export interface PeerTransportCallbacks {
  onFrame(bytes: Uint8Array): void;
  onClose(reason?: string): void;
}

/**
 * Internal transport adapter boundary allowing `@connekt/client` to swap between:
 * - Standard browser `WebSocket` (`CK v1` binary frames over LAN `/ws`),
 * - Hybrid native WebView bridge (`window.__CONNEKT_NATIVE__`), or
 * - Mini-program socket adapters using the same Client API.
 */
export interface PeerTransportAdapter {
  readonly kind: TransportKind;
  readonly isOpen: boolean;
  connect(url: string, callbacks: PeerTransportCallbacks): Promise<void>;
  disconnect(): void;
  sendFrame(bytes: Uint8Array): void;
  canSend(): boolean;
  /**
   * Optional byte-budget query used by atomic multi-chunk `tryWrite()`.
   * Adapters without this method are treated as supporting at most one frame per `canSend()` check.
   */
  availableSendBytes?(): number;
}

const MAX_WS_BUFFERED_BYTES = 4 * 1024 * 1024;
const SDK_VERSION = "0.4.0";
const INBOUND_IDLE_TIMEOUT_MS = 30_000;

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

  availableSendBytes(): number {
    if (this.ws === null || this.ws.readyState !== WebSocket.OPEN) {
      return 0;
    }
    const buffered = typeof this.ws.bufferedAmount === "number" ? this.ws.bufferedAmount : 0;
    return Math.max(0, MAX_WS_BUFFERED_BYTES - buffered);
  }
}

export interface LanConfig {
  /**
   * Explicit Hub LAN WebSocket URL (e.g. `"ws://192.168.1.10:9527/ws"`).
   * When omitted, resolved automatically in order:
   * 1. URL query `?hub=...`
   * 2. Same-origin `ws(s)://${location.host}/ws`
   * 3. `localStorage` cached Hub URL
   */
  url?: string;
}

export interface ClientPairingConfig {
  /** `"required"` rejects non-loopback plaintext `ws://` URLs; `"optional"` (default in browser) allows direct LAN `ws://`. */
  mode?: "required" | "optional";
}

export interface ConnektClientAdvancedOptions {
  /** Share a device ID and remember the last Hub URL in localStorage. Each instance has its own peerId. */
  persistIdentity?: boolean;
  /** Auto-reconnect with exponential backoff on disconnect (default: `true`). */
  autoReconnect?: boolean;
  maxReconnectDelayMs?: number;
  handshakeTimeoutMs?: number;
  /** Maximum time an ordinary send may wait for writable capacity, in milliseconds (default 30,000). */
  sendQueueTimeoutMs?: number;
  /** Allow a known file of at most 64 KiB to overlap one ordinary file to the same peer. */
  concurrentSmallFiles?: boolean;
  /** Optional custom transport for testing or a WebView bridge. */
  transportAdapter?: PeerTransportAdapter;
  /** Optional diagnostic hook invoked when a malformed inbound wire frame or header is dropped. */
  onProtocolError?: (err: ConnektError) => void;
}

export interface ConnektClientOptions {
  appId?: string;
  /** Display name reported in HELLO (defaults to `document.title` or `"Web Client"`). */
  appName?: string;
  /** Logical package/app identifier (defaults to `location.hostname` or `"web.page"`). */
  packageName?: string;
  /** Explicit LAN endpoint configuration. */
  lan?: LanConfig;
  /** LAN pairing policy (reserved for wireless pairing). */
  pairing?: ClientPairingConfig;
  /** Default RPC request timeout in milliseconds (default: `5000`). */
  requestTimeoutMs?: number;
  /** Low-level reconnect, identity, and transport overrides. */
  advanced?: ConnektClientAdvancedOptions;
}

function validateClientOptions(options: ConnektClientOptions): void {
  if (options === null || typeof options !== "object" || Array.isArray(options)) {
    throw new ConnektError("INVALID_REQUEST", "Expected ConnektClientOptions object");
  }
  const allowedTop = ["appId", "appName", "packageName", "lan", "pairing", "requestTimeoutMs", "advanced"];
  if (Object.keys(options).some((k) => !allowedTop.includes(k))) {
    throw new ConnektError("INVALID_REQUEST", "Unknown option passed to ConnektClient");
  }
  if (options.lan !== undefined) {
    if (!options.lan || typeof options.lan !== "object" || Array.isArray(options.lan) ||
        Object.keys(options.lan).some((k) => k !== "url")) {
      throw new ConnektError("INVALID_REQUEST", "lan supports only url");
    }
  }
  if (options.pairing !== undefined) {
    const pairing = options.pairing as Record<string, unknown>;
    if (!options.pairing || typeof options.pairing !== "object" || Array.isArray(options.pairing) ||
        Object.keys(options.pairing).some((k) => k !== "mode" && k !== "code")) {
      throw new ConnektError("INVALID_REQUEST", "pairing supports only mode");
    }
    if (options.pairing.mode !== undefined && options.pairing.mode !== "required" && options.pairing.mode !== "optional") {
      throw new ConnektError("INVALID_REQUEST", "pairing.mode must be required or optional");
    }
    if (pairing.code !== undefined) {
      throw new ConnektError("INVALID_REQUEST", "pairing.code is reserved for wireless pairing and not yet implemented");
    }
  }
  if (options.requestTimeoutMs !== undefined &&
      (typeof options.requestTimeoutMs !== "number" || !Number.isFinite(options.requestTimeoutMs) || options.requestTimeoutMs <= 0)) {
    throw new ConnektError("INVALID_REQUEST", "requestTimeoutMs must be a positive number");
  }
  if (options.advanced !== undefined) {
    const allowedAdv = [
      "persistIdentity",
      "autoReconnect",
      "maxReconnectDelayMs",
      "handshakeTimeoutMs",
      "sendQueueTimeoutMs",
      "concurrentSmallFiles",
      "transportAdapter",
      "onProtocolError",
    ];
    if (!options.advanced || typeof options.advanced !== "object" || Array.isArray(options.advanced) ||
        Object.keys(options.advanced).some((k) => !allowedAdv.includes(k))) {
      throw new ConnektError("INVALID_REQUEST", "Unknown property in advanced options");
    }
    if (options.advanced.concurrentSmallFiles !== undefined && typeof options.advanced.concurrentSmallFiles !== "boolean") {
      throw new ConnektError("INVALID_REQUEST", "Expected a boolean concurrentSmallFiles");
    }
    const timeout = options.advanced.sendQueueTimeoutMs;
    if (timeout !== undefined && (!Number.isFinite(timeout) || timeout <= 0)) {
      throw new ConnektError("INVALID_REQUEST", "Expected a positive sendQueueTimeoutMs");
    }
  }
}

function isPlainRemoteWsUrl(url: string): boolean {
  try {
    const parsed = new URL(url);
    if (parsed.protocol !== "ws:") return false;
    const host = parsed.hostname.toLowerCase();
    return host !== "127.0.0.1" && host !== "localhost" && host !== "::1" && host !== "[::1]";
  } catch {
    return false;
  }
}

const STORAGE_DEVICE_ID_KEY = "connekt.client.device_id";
const STORAGE_LAST_HUB_KEY = "connekt.client.last_hub_url";

function storageKey(key: string, appId?: string): string {
  const id = appId?.trim();
  return id ? key + ":" + id : key;
}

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

function detectClientEnvironment(options: ConnektClientOptions): {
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
    appName: options.appName?.trim() || docTitle || "Web Client",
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
export function resolveHubUrl(explicitUrl?: string, useCache = true, appId = ""): string | null {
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

  if (loc && (loc.protocol === "http:" || loc.protocol === "https:") && loc.host) {
    const wsProto = loc.protocol === "https:" ? "wss:" : "ws:";
    return `${wsProto}//${loc.host}/ws`;
  }

  if (!useCache) return null;
  try {
    return getSafeStorage()?.getItem(storageKey(STORAGE_LAST_HUB_KEY, appId))?.trim() || null;
  } catch {
    return null;
  }
}

function connectionKey(info: ConnectionInfo): string {
  return [
    info.status,
    info.active ?? "",
    info.standby.join(","),
    info.blocked.join(","),
    info.reason,
    info.paths.map((p) => `${p.transport}:${p.group}:${p.healthy}`).join(","),
  ].join("|");
}

function buildTargetFields(to: TargetInput): { dst: string; dsts?: string[] } {
  validateTarget(to);
  if (typeof to === "string") {
    return { dst: to };
  }
  return { dst: "", dsts: Array.from(to) };
}

class ClientOutboundStream extends StreamWriter implements OutboundStream {
  readonly #client: ConnektClient;

  constructor(client: ConnektClient, streamId: number, channel: string) {
    super(streamId, channel);
    this.#client = client;
  }

  protected canSend(bytes: number, chunks: number): boolean {
    return this.#client._canSendBatch(bytes + chunks * FIXED_HEADER_LEN, chunks);
  }

  protected nextChunkSize(limit: number): number {
    return this.#client._streamChunkSize(limit);
  }

  protected sendChunk(chunk: Uint8Array): void {
    this.#client._sendStreamChunk(this.streamId, chunk);
  }

  protected finish(ok: boolean, reason?: string): void {
    this.#client._closeOutboundStream(this.streamId, this.channel, ok, ok ? undefined : "HANDLER_ERROR", reason);
  }

  writeFromBlob(blob: Blob, chunkSize = DEFAULT_STREAM_CHUNK_SIZE): Promise<number> {
    return this.enqueue(async () => {
      const step = Number.isFinite(chunkSize) ? Math.max(1024, Math.floor(chunkSize)) : DEFAULT_STREAM_CHUNK_SIZE;
      let total = 0;
      while (total < blob.size) {
        const slice = blob.slice(total, total + step);
        const bytes = new Uint8Array(await slice.arrayBuffer());
        await this.writeBytes(bytes);
        total += bytes.byteLength;
      }
      return total;
    });
  }
}

class ClientInboundStream extends StreamReader implements InboundStream {
  constructor(client: ConnektClient, streamId: number, src: string, channel: string, meta: StreamMeta) {
    super(
      (code, reason) => client._terminateInboundStream(streamId, channel, code, reason),
      streamId, src, channel, meta,
      channel.startsWith(filePrefix) ? fileWindow : undefined,
    );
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
}

/**
 * Channel-scoped handle mirroring Android & iOS `ConnektChannel`.
 * Outbound methods default `to = Target.PC`.
 */
export class ConnektClientChannel {
  readonly name: string;
  readonly #clientProvider: () => ConnektClient;

  constructor(name: string, clientProvider: () => ConnektClient) {
    this.name = name;
    this.#clientProvider = clientProvider;
  }

  /** Tries to send immediately. Returns false when the transport is busy or offline. */
  postTo(to: TargetInput, data: PayloadInput): boolean {
    return this.#clientProvider()._post(this.name, data, to);
  }

  /** Sends to one destination or a list of destinations, waiting for transport capacity. */
  sendTo(to: TargetInput, data: PayloadInput): Promise<void> {
    return this.#clientProvider()._send(this.name, data, to);
  }

  /** Sends to the PC and every other connected peer. */
  broadcast(data: PayloadInput): Promise<void> {
    return this.sendTo(Target.ALL, data);
  }

  /** Requests one reply from the PC or a single peer. */
  requestTo(to: string, data: PayloadInput = Payload.EMPTY, timeoutMs?: number): Promise<Payload> {
    return this.#clientProvider()._request(this.name, data, to, timeoutMs);
  }

  // JavaScript accepts extra arguments. Reject old destination-last calls before routing to the PC.
  /** Tries to send to the PC immediately. */
  post(data: PayloadInput): boolean {
    if (arguments.length !== 1) {
      throw new ConnektError("INVALID_REQUEST", "post(data) targets the PC. Use postTo(to, data) to choose a destination.");
    }
    return this.postTo(Target.PC, data);
  }

  /** Sends to the PC. */
  async send(data: PayloadInput): Promise<void> {
    if (arguments.length !== 1) {
      throw new ConnektError("INVALID_REQUEST", "send(data) targets the PC. Use sendTo(to, data) to choose a destination.");
    }
    return this.sendTo(Target.PC, data);
  }

  /** Requests a reply from the PC. The optional second argument is a timeout in milliseconds. */
  async request(data: PayloadInput = Payload.EMPTY, timeoutMs?: number): Promise<Payload> {
    if (arguments.length > 2 || (timeoutMs !== undefined && !Number.isFinite(timeoutMs))) {
      throw new ConnektError("INVALID_REQUEST", "request(data, timeoutMs) targets the PC. Use requestTo(to, data, timeoutMs) to choose a destination.");
    }
    return this.requestTo(Target.PC, data, timeoutMs);
  }

  private files() { return new FileChannel(this.#clientProvider(), this.name, webFiles); }

  sendFile(source: Blob, options?: FileSendOptions): Promise<FileReceipt> {
    return this.sendFileTo(Target.PC, source, options);
  }

  sendFileTo(to: string, source: Blob, options?: FileSendOptions): Promise<FileReceipt>;
  sendFileTo(to: readonly string[], source: Blob, options?: FileSendOptions): Promise<FileResult[]>;
  sendFileTo(to: TargetInput, source: Blob, options?: FileSendOptions): Promise<FileReceipt | FileResult[]> {
    return this.files().send(to, source, options);
  }

  broadcastFile(source: Blob, options?: FileSendOptions): Promise<FileResult[]> {
    return this.files().broadcast(source, options);
  }

  onFile(handler: FileHandler): Subscription {
    return this.files().receive(webFileHandler(handler));
  }

  /** Opens a 0-RTT unidirectional outbound stream. Defaults `to = Target.PC`. */
  openStream(to: TargetInput = Target.PC, meta: StreamMeta = {}): OutboundStream {
    return this.#clientProvider()._openStream(this.name, to, meta);
  }

  /** Subscribes to incoming `DATA` messages on this channel. Safe before or after `connect()`. */
  onMessage(listener: MessageListener): Subscription {
    return this.#clientProvider()._onMessage(this.name, listener);
  }

  /** Registers a `REQ` handler on this channel. Safe before or after `connect()`. */
  onRequest(handler: RequestHandler): Subscription {
    return this.#clientProvider()._onRequest(this.name, handler);
  }

  /** Registers an incoming stream handler on this channel. Safe before or after `connect()`. */
  onStream(handler: StreamHandler): Subscription {
    return this.#clientProvider()._onStream(this.name, handler);
  }
}

/** Independent web Client. Each instance has its own connection and handlers. */
export class ConnektClient {
  readonly peerId = `web:${generateRandomId()}`;
  private deviceId?: string;
  private options: ConnektClientOptions;
  private adapter: PeerTransportAdapter | null = null;
  private activeUrl: string | null = null;
  private currentState: ConnectionState = { status: "disconnected" };
  private peersCache: PeerInfo[] = [];

  private shouldRun = false;
  private reconnectAttempt = 0;
  private reconnectTimer: ReturnType<typeof setTimeout> | null = null;
  private heartbeatTimer: ReturnType<typeof setInterval> | null = null;
  private idleTimer: ReturnType<typeof setTimeout> | null = null;
  private lastFrameAt = 0;
  private connectionGeneration = 0;
  private verifiedGeneration = -1;
  private opening: { url: string; promise: Promise<void> } | null = null;
  private pendingSend: Promise<void> | null = null;
  private sendBudget = { items: 0, bytes: 0 };
  private receiptHub: string | null = null;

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
  private readonly outboundStreams = new Map<number, ClientOutboundStream>();
  private readonly inboundStreams = new Map<number, ClientInboundStream>();

  private readonly messageListeners = new Map<string, Set<MessageListener>>();
  private readonly anyMessageListeners = new Set<MessageListener>();
  private readonly requestHandlers = new Map<string, RequestHandler>();
  private readonly streamHandlers = new Map<string, StreamHandler>();
  private readonly stateListeners = new Set<StateListener>();
  private readonly connectionListeners = new Set<ConnectionListener>();
  private readonly peersListeners = new Set<PeersListener>();
  private lastEmittedConnectionKey: string | null = null;

  /** Create an independent Client. A failed initial connection leaves no retry timer. */
  static async connect(options: ConnektClientOptions = {}): Promise<ConnektClient> {
    const client = new ConnektClient(options);
    try {
      await client.connect();
      return client;
    } catch (error) {
      client.disconnect();
      throw error;
    }
  }

  constructor(options: ConnektClientOptions = {}) {
    validateClientOptions(options);
    this.options = {
      ...options,
      lan: options.lan ? { ...options.lan } : undefined,
      pairing: options.pairing ? { ...options.pairing } : undefined,
      advanced: options.advanced ? { ...options.advanced } : undefined,
    };
  }

  get isConnected(): boolean {
    return this.currentState.status === "connected";
  }

  get connection(): ConnectionInfo {
    const state = this.currentState;
    const status = state.status === "connecting" && this.reconnectAttempt > 0 ? "recovering" : state.status;
    const active = state.status === "connected" ? state.activeTransport : null;
    const paths: PathInfo[] = active
      ? [{
          transport: active,
          group: active === "lan" ? "lan" : active === "relay" ? "relay" : "custom",
          healthy: true,
          txBytesPerSec: 0,
          rxBytesPerSec: 0,
          queuedBytes: 0,
        }]
      : [];
    return { status, active, standby: [], blocked: ["usb"], reason: status === "recovering" ? "all_links_lost" : status, paths };
  }

  get state(): ConnectionState {
    return this.currentState;
  }

  get concurrentSmallFiles(): boolean { return this.options.advanced?.concurrentSmallFiles === true; }

  get peers(): PeerInfo[] {
    return [...this.peersCache];
  }

  /** Connects to PC Hub; resolves once `HELLO_ACK` completes (auto-reconnect continues in background). */
  async connect(url?: string): Promise<void> {
    const persistIdentity = this.options.advanced?.persistIdentity !== false;
    const resolved = resolveHubUrl(url ?? this.activeUrl ?? this.options.lan?.url, persistIdentity, this.options.appId);
    if (!resolved) {
      throw new ConnektError(
        "INVALID_REQUEST",
        "Unable to resolve Hub WebSocket URL; pass { lan: { url } } or open with ?hub=ws://<ip>:9527/ws",
      );
    }
    if (this.options.pairing?.mode === "required" && isPlainRemoteWsUrl(resolved)) {
      throw new ConnektError(
        "INVALID_REQUEST",
        "Non-loopback plaintext ws:// requires pairing.mode = 'optional'",
      );
    }
    if (this.opening?.url === resolved) return this.opening.promise;
    if (!this.opening && this.shouldRun && this.activeUrl === resolved && this.isConnected) return;
    this.activeUrl = resolved;
    this.shouldRun = true;
    this.reconnectAttempt = 0;
    this.clearReconnectTimer();

    if (persistIdentity) {
      this.deviceId ??= this.loadOrCreateDeviceId();
    } else {
      this.deviceId = this.peerId;
    }

    await this.openConnection(resolved);
  }

  /** Disconnects from PC Hub and stops background reconnect loops. */
  disconnect(): void {
    this.shouldRun = false;
    this.opening = null;
    this.connectionGeneration += 1;
    this.clearReconnectTimer();
    this.clearHeartbeatTimer();
    this.rejectHandshake(new ConnektError("PEER_OFFLINE", "ConnektClient disconnected"));

    const adapter = this.adapter;
    this.adapter = null;
    adapter?.disconnect();

    this.failInFlight("ConnektClient disconnected");
    this.peersCache = [];
    this.setState({ status: "disconnected" });
    this.emitPeers();
  }

  /** Runtime hub switch (updates cached URL and reconnects cleanly). */
  async switchHub(url: string): Promise<void> {
    this.options = { ...this.options, lan: { ...this.options.lan, url } };
    this.disconnect();
    await this.connect(url);
  }

  /** @internal */
  _configure(options: ConnektClientOptions): void {
    validateClientOptions(options);
    const currentId = this.options.appId?.trim() ?? "";
    const appId = options.appId?.trim() ?? currentId;
    if (appId !== currentId) {
      // Handlers and channel references survive disconnect(). Only allow correcting
      // an initial configuration that has never received a matching HELLO_ACK.
      if (this.verifiedGeneration >= 0 || this.opening) {
        throw new ConnektError(
          "APP_ID_MISMATCH",
          "Connekt is already bound to another appId. Use a separate ConnektClient for each appId.",
        );
      }
      if (this.shouldRun) this.disconnect();
      this.options = {
        ...options,
        appId,
        lan: options.lan ? { ...options.lan } : undefined,
        pairing: options.pairing ? { ...options.pairing } : undefined,
        advanced: options.advanced ? { ...options.advanced } : undefined,
      };
      this.deviceId = undefined;
      this.activeUrl = null;
      return;
    }
    const nextAdvanced = options.advanced
      ? { ...this.options.advanced, ...options.advanced }
      : this.options.advanced;
    const nextPairing = options.pairing
      ? { ...this.options.pairing, ...options.pairing }
      : this.options.pairing;
    const changedNonUrl =
      (options.appName !== undefined && options.appName !== this.options.appName) ||
      (options.packageName !== undefined && options.packageName !== this.options.packageName) ||
      (options.requestTimeoutMs !== undefined && options.requestTimeoutMs !== this.options.requestTimeoutMs) ||
      (options.pairing !== undefined && nextPairing?.mode !== this.options.pairing?.mode) ||
      (options.advanced !== undefined && (
        nextAdvanced?.persistIdentity !== this.options.advanced?.persistIdentity ||
        nextAdvanced?.autoReconnect !== this.options.advanced?.autoReconnect ||
        nextAdvanced?.maxReconnectDelayMs !== this.options.advanced?.maxReconnectDelayMs ||
        nextAdvanced?.handshakeTimeoutMs !== this.options.advanced?.handshakeTimeoutMs ||
        nextAdvanced?.transportAdapter !== this.options.advanced?.transportAdapter ||
        nextAdvanced?.onProtocolError !== this.options.advanced?.onProtocolError
      ));
    if (this.shouldRun && changedNonUrl) this.disconnect();
    if (options.advanced?.persistIdentity !== undefined &&
        options.advanced.persistIdentity !== this.options.advanced?.persistIdentity) {
      this.deviceId = undefined;
    }
    this.options = {
      ...this.options,
      ...options,
      appId,
      lan: options.lan ? { ...this.options.lan, ...options.lan } : this.options.lan,
      pairing: nextPairing,
      advanced: nextAdvanced,
    };
  }

  channel(name: string): ConnektClientChannel {
    return new ConnektClientChannel(name, () => this);
  }

  onAnyMessage(listener: MessageListener): Subscription {
    this.anyMessageListeners.add(listener);
    return { cancel: () => this.anyMessageListeners.delete(listener) };
  }

  onStateChanged(listener: StateListener): Subscription {
    this.stateListeners.add(listener);
    return { cancel: () => this.stateListeners.delete(listener) };
  }

  /**
   * Subscribes to structured connection state and path changes.
   * Emits the current `ConnectionInfo` snapshot immediately upon subscription.
   * The returned handle can be called directly (`unsub()`) or via `unsub.cancel()`.
   */
  onConnectionChanged(listener: ConnectionListener): (() => void) & Subscription {
    this.connectionListeners.add(listener);
    const snapshot = this.connection;
    this.lastEmittedConnectionKey = connectionKey(snapshot);
    invokeListener("[connekt/client] onConnectionChanged", listener, snapshot);
    const unsubscribe = () => {
      this.connectionListeners.delete(listener);
    };
    return Object.assign(unsubscribe, { cancel: unsubscribe });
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
      throw new ConnektError("PEER_OFFLINE", "ConnektClient is not connected");
    }
    const gen = this.connectionGeneration;
    const target = buildTargetFields(to);
    const budget = this.sendBudget;
    const timeout = this.options.advanced?.sendQueueTimeoutMs ?? 30_000;
    const deadline = performance.now() + timeout;
    const maxBytes = 16 * 1024 * 1024;
    if (budget.items >= 1024 || (typeof data === "string" && data.length > maxBytes - budget.bytes)) {
      throw new ConnektError("QUEUE_FULL", "Message send queue is full");
    }
    const raw = toRawBytes(data);
    if (raw.byteLength > maxBytes - budget.bytes) throw new ConnektError("QUEUE_FULL", "Message send queue is full");
    // Snapshot application-owned bytes before the first await. A caller can
    // resize, detach or transfer its buffer while this send is waiting.
    const payload = typeof data === "string" ? raw : new Uint8Array(raw);
    budget.items++;
    budget.bytes += payload.byteLength;
    // Only the head of the queue waits for capacity. Check and send in the
    // same turn so concurrent callers cannot all claim the same free slot.
    const send = async () => {
      while (gen === this.connectionGeneration && this.isConnected && this.adapter?.isOpen) {
        if (performance.now() >= deadline) throw new ConnektError("TIMEOUT", "Timed out waiting for message capacity");
        if (this.adapter.canSend()) {
          this.sendWireFrame(makeFrame({
            frameType: FrameType.DATA,
            headerObj: { src: this.peerId, ...target, ch: channel } satisfies RouteHeader,
            payload,
          }));
          return;
        }
        await new Promise((resolve) => setTimeout(resolve, 4));
      }
      throw new ConnektError("PEER_OFFLINE", "ConnektClient is not connected");
    };
    const current = (this.pendingSend ?? Promise.resolve()).then(send, send);
    this.pendingSend = current;
    try {
      await current;
    } finally {
      budget.items--;
      budget.bytes -= payload.byteLength;
      if (this.pendingSend === current) this.pendingSend = null;
    }
  }

  /** @internal */
  async _request(
    channel: string,
    data: PayloadInput,
    to: string,
    timeoutMs?: number,
  ): Promise<Payload> {
    validateTarget(to, true);
    if (!this.isConnected || !this.adapter?.isOpen) {
      throw new ConnektError("PEER_OFFLINE", "ConnektClient is not connected");
    }
    const effectiveTimeout = timeoutMs ?? this.options.requestTimeoutMs ?? 5_000;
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
    const target = buildTargetFields(to);
    if (!this.isConnected || !this.adapter?.isOpen) {
      throw new ConnektError("PEER_OFFLINE", "ConnektClient is not connected");
    }
    const streamId = this.allocStreamId();
    const stream = new ClientOutboundStream(this, streamId, channel);
    this.outboundStreams.set(streamId, stream);

    const header: RouteHeader = {
      src: this.peerId,
      ...target,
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
  _streamChunkSize(limit: number): number {
    if (!this.isConnected || !this.adapter?.isOpen) {
      throw new ConnektError("PEER_OFFLINE", "ConnektClient is not connected");
    }
    if (!this.adapter.canSend()) return 0;
    // A custom adapter may never have enough space for a full 64 KiB chunk.
    const available = this.adapter.availableSendBytes?.();
    return available === undefined ? limit : Math.min(limit, Math.floor(available) - FIXED_HEADER_LEN);
  }

  /** @internal */
  _canSendBatch(totalWireBytes: number, chunkCount: number): boolean {
    if (!this.isConnected || !this.adapter?.isOpen || !this.adapter.canSend()) {
      return false;
    }
    if (chunkCount === 0) {
      return true;
    }
    if (typeof this.adapter.availableSendBytes === "function") {
      return totalWireBytes <= this.adapter.availableSendBytes();
    }
    // Custom adapters exposing only boolean `canSend()` cannot guarantee capacity for
    // more than one frame at a time without risking partial emission on `tryWrite()`.
    return chunkCount <= 1;
  }

  /** @internal */
  _sendStreamChunk(streamId: number, payload: Uint8Array): void {
    if (!this.isConnected || !this.adapter?.isOpen) {
      throw new ConnektError("PEER_OFFLINE", "ConnektClient is not connected");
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
    return {
      cancel: () => {
        if (set.delete(listener) && set.size === 0) this.messageListeners.delete(channel);
      },
    };
  }

  /** @internal */
  _onRequest(channel: string, handler: RequestHandler): Subscription {
    if (channel.startsWith(filePrefix) && this.requestHandlers.has(channel)) {
      throw new ConnektError("INVALID_REQUEST", "File handler already registered");
    }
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
    if (channel.startsWith(filePrefix) && this.streamHandlers.has(channel)) {
      throw new ConnektError("INVALID_REQUEST", "File handler already registered");
    }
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

  private openConnection(url: string): Promise<void> {
    if (this.opening?.url === url) return this.opening.promise;
    // Install the pending attempt before a state listener can call connect again.
    let start!: () => void;
    const promise = new Promise<void>((resolve, reject) => {
      start = () => { void this.openOnce(url).then(resolve, reject); };
    });
    const clear = () => {
      if (this.opening?.promise === promise) this.opening = null;
    };
    void promise.then(clear, clear);
    this.opening = { url, promise };
    start();
    return promise;
  }

  private async openOnce(url: string): Promise<void> {
    const gen = ++this.connectionGeneration;
    this.clearHeartbeatTimer();
    this.rejectHandshake(new ConnektError("PEER_OFFLINE", "Replaced by new connection attempt"));

    this.failInFlight("Replaced by new connection attempt", true);
    this.adapter?.disconnect();
    const adapter = this.options.advanced?.transportAdapter ?? new BrowserWsAdapter();
    this.adapter = adapter;
    this.setState({ status: "connecting" });

    if (gen !== this.connectionGeneration) {
      throw new ConnektError("PEER_OFFLINE", "Connection attempt superseded");
    }

    const env = detectClientEnvironment(this.options);
    const hello: HelloHeader = {
      peer_id: this.peerId,
      device_id: this.deviceId ?? this.peerId,
      package_name: env.packageName,
      app_name: env.appName,
      app_id: this.options.appId?.trim() || undefined,
      process_name: "browser",
      pid: 0,
      platform: "web",
      model: env.model,
      manufacturer: env.manufacturer,
      os_version: env.osVersion,
      transport: adapter.kind,
      sdk_version: SDK_VERSION,
      caps: ["peer_list_payload_v1"],
    };

    const handshakeTimeout = this.options.advanced?.handshakeTimeoutMs ?? 5_000;
    let ack: HelloAckHeader;
    try {
      ack = await new Promise<HelloAckHeader>((resolve, reject) => {
        // Opening the socket and receiving HELLO_ACK share one deadline. Some
        // adapters never signal onClose when opening fails or is cancelled.
        const timer = setTimeout(() => {
          this.rejectHandshake(new ConnektError("TIMEOUT", `Hub handshake timed out after ${handshakeTimeout}ms`));
        }, handshakeTimeout);
        this.pendingHandshake = { resolve, reject, timer };
        let helloSent = false;
        void adapter.connect(url, {
          onFrame: (bytes) => {
            if (helloSent && gen === this.connectionGeneration) this.handleRawFrame(bytes);
          },
          onClose: () => {
            if (gen === this.connectionGeneration) this.handleTransportClosed();
          },
        }).then(() => {
          if (gen !== this.connectionGeneration || !this.pendingHandshake) return;
          helloSent = true;
          this.sendWireFrame(makeFrame({ frameType: FrameType.HELLO, headerObj: hello }));
        }).catch((err) => {
          if (gen === this.connectionGeneration) {
            this.rejectHandshake(err instanceof Error ? err : new Error(String(err)));
          }
        });
      });
    } catch (err) {
      if (gen === this.connectionGeneration) this.handleTransportClosed(true);
      throw err;
    }

    if (gen !== this.connectionGeneration) {
      throw new ConnektError("PEER_OFFLINE", "Connection attempt superseded");
    }
    this.reconnectAttempt = 0;
    if (this.options.advanced?.persistIdentity !== false) {
      try { getSafeStorage()?.setItem(storageKey(STORAGE_LAST_HUB_KEY, this.options.appId), url); }
      catch { /* A successful connection does not require writable storage. */ }
    }
    this.startHeartbeat(ack.heartbeat_interval_ms);
    this.setState({
      status: "connected",
      activeTransport: adapter.kind,
      allTransports: [adapter.kind],
    });
  }

  private handleTransportClosed(disconnect = false): void {
    const gen = ++this.connectionGeneration;
    this.opening = null;
    const adapter = this.adapter;
    this.adapter = null;
    this.clearHeartbeatTimer();
    if (disconnect) adapter?.disconnect();
    this.rejectHandshake(new ConnektError("PEER_OFFLINE", "Transport closed during handshake"));
    this.failInFlight("Connection closed", true);

    if (this.shouldRun && this.options.advanced?.autoReconnect !== false && this.activeUrl) {
      this.currentState = { status: "connecting" };
      for (const listener of Array.from(this.stateListeners)) {
        invokeListener("[connekt/client] onStateChanged", listener, this.currentState);
      }
      // A state listener can synchronously disconnect or start a new connection.
      if (this.connectionGeneration === gen) this.scheduleReconnect();
    } else {
      this.peersCache = [];
      this.setState({ status: "disconnected" });
      this.emitPeers();
    }
  }

  private scheduleReconnect(): void {
    this.clearReconnectTimer();
    const maxDelay = this.options.advanced?.maxReconnectDelayMs ?? 5_000;
    const delay = Math.min(500 * Math.pow(2, this.reconnectAttempt), maxDelay);
    this.reconnectAttempt += 1;
    this.emitConnectionChanged();

    this.reconnectTimer = setTimeout(() => {
      this.reconnectTimer = null;
      if (!this.shouldRun || !this.activeUrl) return;
      // openOnce handles cleanup and schedules at most one retry per attempt.
      void this.openConnection(this.activeUrl).catch(() => {});
    }, delay);
  }

  private startHeartbeat(intervalMs: number): void {
    this.clearHeartbeatTimer();
    const period = Math.min(10_000, Math.max(2_000, intervalMs || 10_000));
    const generation = this.connectionGeneration;
    // A half-open socket can keep accepting writes forever. Check receive progress
    // independently and avoid recreating a timeout for every incoming data chunk.
    const checkIdle = () => {
      if (generation !== this.connectionGeneration) return;
      const remaining = INBOUND_IDLE_TIMEOUT_MS - (Date.now() - this.lastFrameAt);
      if (remaining > 0) {
        this.idleTimer = setTimeout(checkIdle, remaining);
      } else {
        this.handleTransportClosed(true);
      }
    };
    this.idleTimer = setTimeout(checkIdle, INBOUND_IDLE_TIMEOUT_MS);
    this.heartbeatTimer = setInterval(() => {
      if (generation !== this.connectionGeneration || !this.adapter?.isOpen) return;
      try {
        this.sendWireFrame(makeFrame({ frameType: FrameType.PING }));
      } catch {
        // Close event will trigger reconnect.
      }
    }, period);
  }

  private reportProtocolError(context: string, err: unknown): void {
    const detail = err instanceof Error ? err.message : String(err);
    if (typeof console !== "undefined" && typeof console.warn === "function") {
      console.warn(`[connekt/client] ${context}: ${detail}`);
    }
    const hook = this.options.advanced?.onProtocolError;
    if (typeof hook === "function") {
      const protocolErr =
        err instanceof ConnektError
          ? err
          : new ConnektError("INVALID_REQUEST", `${context}: ${detail}`);
      invokeListener("[connekt/client] onProtocolError", hook, protocolErr);
    }
  }

  private handleRawFrame(bytes: Uint8Array): void {
    let frame: Frame;
    try {
      frame = decodeFrame(bytes);
    } catch (err) {
      this.reportProtocolError("dropping malformed inbound frame", err);
      return;
    }

    // A transport can deliver several frames before connect() resumes.
    if (frame.frameType !== FrameType.HELLO_ACK && this.verifiedGeneration !== this.connectionGeneration) return;
    this.lastFrameAt = Date.now();
    switch (frame.frameType) {
      case FrameType.HELLO_ACK: {
        const pending = this.pendingHandshake;
        if (!pending) break;
        clearTimeout(pending.timer);
        this.pendingHandshake = null;
        try {
          const ack = parseFrameHeader<HelloAckHeader>(frame);
          if ((ack.app_id ?? "") !== (this.options.appId?.trim() ?? "")) {
            throw new ConnektError("APP_ID_MISMATCH", "The app ID does not match this Hub");
          }
          if (ack.accepted_peer_id !== this.peerId) {
            throw new ConnektError("INVALID_REQUEST", "Hub did not acknowledge this peer ID");
          }
          const receiptHub = JSON.stringify([this.activeUrl, ack.hub_id, ack.app_id ?? ""]);
          if (!ack.hub_id || (this.receiptHub !== null && this.receiptHub !== receiptHub)) stopFileTransfers(this);
          this.receiptHub = receiptHub;
          this.verifiedGeneration = this.connectionGeneration;
          pending.resolve(ack);
        } catch (err) {
          pending.reject(err instanceof Error ? err : new Error(String(err)));
          this.handleTransportClosed(true);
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
      case FrameType.ACK:
        break;

      case FrameType.PEER_LIST: {
        let parsed: PeerListHeader;
        try {
          const header = parseFrameHeader<PeerListHeader & { body?: string }>(frame);
          parsed = header.body === "peers_json_v1" ? JSON.parse(new TextDecoder().decode(frame.payload)) : header;
          if (!Array.isArray(parsed.peers)) throw new Error("Expected a peer list");
        } catch (err) {
          this.reportProtocolError("ignoring malformed PEER_LIST header", err);
          break;
        }
        // This decoded snapshot is still private. Add public metric names without
        // discarding wire fields that older apps or newer Hubs may use.
        for (const peer of parsed.peers) {
          const paths: unknown = peer?.connection?.paths;
          if (!Array.isArray(paths)) continue;
          for (const path of paths) {
            if (path && typeof path === "object") Object.assign(path, normalizePathInfo(path));
          }
        }
        this.peersCache = parsed.peers;
        this.emitPeers();
        break;
      }

      case FrameType.DATA: {
        let route: RouteHeader;
        try {
          route = parseFrameHeader<RouteHeader>(frame);
        } catch (err) {
          this.reportProtocolError("ignoring malformed DATA header", err);
          break;
        }
        const payload = new Payload(frame.payload, "base64");
        const msg: IncomingMessage = {
          src: route.src ?? "",
          dst: route.dst ?? "",
          channel: route.ch ?? "",
          payload,
          get text() { return payload.text; },
          bytes: payload.bytes,
        };
        for (const l of Array.from(this.anyMessageListeners)) {
          invokeListener("[connekt/client] onAnyMessage", l, msg);
        }
        const set = this.messageListeners.get(msg.channel);
        if (set) {
          for (const l of Array.from(set)) {
            invokeListener(`[connekt/client] onMessage(${msg.channel})`, l, msg);
          }
        }
        break;
      }

      case FrameType.REQ: {
        let route: RouteHeader;
        try {
          route = parseFrameHeader<RouteHeader>(frame);
        } catch (err) {
          this.reportProtocolError("ignoring malformed REQ header", err);
          break;
        }
        const payload = new Payload(frame.payload, "base64");
        const req: IncomingRequest = {
          reqId: frame.reqId,
          src: route.src ?? "",
          channel: route.ch ?? "",
          payload,
          get text() { return payload.text; },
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
            } catch (err) {
              this.reportProtocolError("malformed error RESP header", err);
            }
          }
          pending.reject(new ConnektError(code, message));
        } else {
          pending.resolve(new Payload(frame.payload, "base64"));
        }
        break;
      }

      case FrameType.STREAM_OPEN: {
        const sid = frame.streamId;
        if (sid === 0 || sid % 2 !== 0) {
          this.reportProtocolError("ignoring malformed STREAM_OPEN", `expected a nonzero even stream ID, got ${sid}`);
          break;
        }
        let route: RouteHeader;
        try {
          route = parseFrameHeader<RouteHeader>(frame);
        } catch (err) {
          this.reportProtocolError("ignoring malformed STREAM_OPEN header", err);
          break;
        }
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
        const stream = new ClientInboundStream(this, sid, route.src ?? "", ch, route.meta ?? {});
        this.inboundStreams.set(sid, stream);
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
          } catch (err) {
            this.reportProtocolError("malformed error STREAM_CLOSE header", err);
          }
        }

        // Hub streams have even IDs. Only an error can stop a local writer.
        if (sid % 2 === 0) {
          const inbound = this.inboundStreams.get(sid);
          if (inbound) {
            this.inboundStreams.delete(sid);
            inbound._pushClose(!isErr, errCode, errMsg);
          }
        } else if (isErr) {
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
    const gen = this.connectionGeneration;
    const handler = this.requestHandlers.get(req.channel);
    if (!handler) {
      this.sendResponseError(req, "NO_HANDLER", `No request handler registered for '${req.channel}'`);
      return;
    }
    try {
      const result = await handler(req);
      if (gen !== this.connectionGeneration || !this.adapter?.isOpen) return;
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
      if (gen !== this.connectionGeneration) return;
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
      throw new ConnektError("PEER_OFFLINE", "ConnektClient transport is not open");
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
    if (this.idleTimer !== null) {
      clearTimeout(this.idleTimer);
      this.idleTimer = null;
    }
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

  private failInFlight(reason: string, keepSaved = false): void {
    this.sendBudget = { items: 0, bytes: 0 };
    stopFileTransfers(this, keepSaved);
    this.pendingSend = null;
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
    for (const listener of Array.from(this.stateListeners)) {
      invokeListener("[connekt/client] onStateChanged", listener, next);
    }
    this.emitConnectionChanged();
  }

  private emitConnectionChanged(): void {
    const snapshot = this.connection;
    const key = connectionKey(snapshot);
    if (key === this.lastEmittedConnectionKey) return;
    this.lastEmittedConnectionKey = key;
    if (this.connectionListeners.size === 0) return;
    for (const listener of Array.from(this.connectionListeners)) {
      if (!this.connectionListeners.has(listener)) continue;
      invokeListener("[connekt/client] onConnectionChanged", listener, this.connection);
    }
  }

  private emitPeers(): void {
    const snapshot = [...this.peersCache];
    for (const listener of Array.from(this.peersListeners)) {
      invokeListener("[connekt/client] onPeersChanged", listener, snapshot);
    }
  }

  private loadOrCreateDeviceId(): string {
    const storage = getSafeStorage();
    const key = storageKey(STORAGE_DEVICE_ID_KEY, this.options.appId);
    try {
      const existing = storage?.getItem(key)?.trim();
      if (existing) return existing;
      const created = `web:${generateRandomId()}`;
      storage?.setItem(key, created);
      return created;
    } catch {
      // Private browsing and full storage should not prevent a connection.
      return this.peerId;
    }
  }
}

let defaultClient: ConnektClient | null = null;

function getDefaultClient(): ConnektClient {
  return defaultClient ??= new ConnektClient();
}

/** Shared Web Client. Handlers can be registered before connecting. */
export const Connekt = {
  async connect(options: ConnektClientOptions = {}): Promise<ConnektClient> {
    const client = getDefaultClient();
    client._configure(options);
    await client.connect(options.lan?.url);
    return client;
  },

  disconnect(): void {
    defaultClient?.disconnect();
  },

  get peerId(): string {
    return getDefaultClient().peerId;
  },

  get isConnected(): boolean {
    return defaultClient?.isConnected ?? false;
  },

  get connection(): ConnectionInfo {
    return defaultClient?.connection ?? {
      status: "disconnected", active: null, standby: [], blocked: ["usb"], reason: "disconnected", paths: [],
    };
  },

  get state(): ConnectionState {
    return defaultClient?.state ?? { status: "disconnected" };
  },

  get peers(): PeerInfo[] {
    return defaultClient?.peers ?? [];
  },

  switchHub(url: string): Promise<void> {
    return getDefaultClient().switchHub(url);
  },

  channel(name: string): ConnektClientChannel {
    return new ConnektClientChannel(name, getDefaultClient);
  },

  onAnyMessage(listener: MessageListener): Subscription {
    return getDefaultClient().onAnyMessage(listener);
  },

  onStateChanged(listener: StateListener): Subscription {
    return getDefaultClient().onStateChanged(listener);
  },

  onConnectionChanged(listener: ConnectionListener): (() => void) & Subscription {
    return getDefaultClient().onConnectionChanged(listener);
  },

  onPeersChanged(listener: PeersListener): Subscription {
    return getDefaultClient().onPeersChanged(listener);
  },
};
