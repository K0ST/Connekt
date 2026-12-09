import { resolve as resolvePath } from "node:path";
import {
  FileChannel,
  filePrefix,
  fileWindow,
  validFileName,
  stopFileTransfers,
  type FileHandler,
  type FileProgress,
  type FileReceipt,
  type FileResult,
  type FileSegment,
  type FileSegmentState,
  type FileSendOptions,
  type NativeFileSendArgs,
  type PathTransferStats,
} from "./files.ts";
import { nodeFiles } from "./node-files.ts";
export type { FileHandler, FileProgress, FileReceipt, FileResult, FileSaveOptions, FileSendOptions, IncomingFile, NativeFileSendArgs } from "./files.ts";
/** Internal connection to the local Hub. */

import {
  base64ToBytes,
  bytesToBase64,
  ConnektError,
  DEFAULT_STREAM_CHUNK_SIZE,
  StreamReader,
  StreamWriter,
  invokeListener,
  Payload,
  Target,
  textEncoder,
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

function normalizeFileErrorCode(rawCode: string): ErrorCode {
  if (rawCode === "STREAM_REJECTED") return "REJECTED";
  if (rawCode === "STREAM_CANCELLED") return "CANCELLED";
  return rawCode;
}

export interface AndroidUsbDevice {
  id: string;
  name: string;
  port: string;
  vendorId: number;
  productId: number;
  accessory: boolean;
  adbInterface: boolean;
}

export interface PairingCodeOptions {
  ttlMs?: number;
  maxUses?: number;
}

export interface PairingCode {
  readonly id: string;
  readonly code: string;
  readonly qrPayload: string;
  readonly expiresAt: number;
  readonly maxUses: number;
  cancel(): Promise<boolean>;
}

export interface IncomingPairingRequest {
  readonly id: string;
  readonly peerId: string;
  readonly deviceId: string;
  readonly packageName: string;
  readonly appName: string;
  readonly processName: string;
  readonly platform: string;
  readonly model: string;
  readonly verificationCode: string;
  readonly expiresAt: number;
  approve(): Promise<boolean>;
  reject(): Promise<boolean>;
}

export interface HealthInfo {
  status: string;
  version: string;
  uptime_ms: number;
  app_id?: string;
  online_peers: number;
  reconnecting_peers?: number;
  transports: {
    aoa?: { enabled: boolean };
    adb: { enabled: boolean; reverse_port: number };
    usbmux?: { enabled: boolean; port_range: [number, number] };
    lan_ws: { enabled: boolean; listen: string; lan_urls?: string[]; paired_enabled?: boolean; pairing_hub_id?: string; paired_urls?: string[] };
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

export interface HubControlOptions {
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
export class OutboundStream extends StreamWriter {
  readonly #control: HubControl;

  constructor(control: HubControl, streamId: number, channel: string) {
    super(streamId, channel);
    this.#control = control;
  }

  protected canSend(bytes: number, chunks: number): boolean {
    return this.#control._canSendStreamBatch(bytes + chunks * 4);
  }

  protected sendChunk(chunk: Uint8Array): void {
    this.#control._sendStreamChunk(this.streamId, chunk);
  }

  protected finish(ok: boolean, reason?: string): void {
    this.#control._closeOutboundStream(this.streamId, ok, ok ? undefined : "HANDLER_ERROR", reason);
  }
}

const MAX_WS_BUFFERED_BYTES = 4 * 1024 * 1024;

/** Receiver handle for an incoming unidirectional stream. */
export class InboundStream extends StreamReader {
  constructor(
    client: HubControl,
    streamId: number,
    src: string,
    channel: string,
    meta: StreamMeta,
    maxBufferedBytes?: number,
    maxBufferedChunks?: number,
  ) {
    super(
      (code, reason) => client._terminateInboundStream(streamId, code, reason),
      streamId, src, channel, meta, channel.startsWith(filePrefix) ? fileWindow : maxBufferedBytes, maxBufferedChunks,
    );
  }
}

/** Sends messages, requests, and streams from the Hub to connected Clients. */
export class ConnektChannel {
  readonly name: string;
  readonly #control: HubControl;

  constructor(control: HubControl, name: string) {
    this.#control = control;
    this.name = name;
  }

  /** Sends to one peer, a list of peers, or a dynamic target. Returns the delivery count. */
  sendTo(to: TargetInput, data: PayloadInput): Promise<number> {
    return this.#control._send(to, this.name, data);
  }

  /** Sends to every connected peer. Returns the delivery count. */
  broadcast(data: PayloadInput): Promise<number> {
    return this.sendTo(Target.ALL, data);
  }

  /** Requests one reply from a single peer. */
  requestTo(to: string, data: PayloadInput = Payload.EMPTY, timeoutMs?: number): Promise<Payload> {
    return this.#control._request(to, this.name, data, timeoutMs);
  }

  private files() { return new FileChannel(this.#control, this.name, this.#control._filePlatform); }

  sendFileTo(to: string, source: string, options?: FileSendOptions): Promise<FileReceipt>;
  sendFileTo(to: readonly string[], source: string, options?: FileSendOptions): Promise<FileResult[]>;
  sendFileTo(to: TargetInput, source: string, options?: FileSendOptions): Promise<FileReceipt | FileResult[]> {
    return this.files().send(to, source, options);
  }

  broadcastFile(source: string, options?: FileSendOptions): Promise<FileResult[]> {
    return this.files().broadcast(source, options);
  }

  onFile(handler: FileHandler<string>): Subscription {
    return this.#control._onFile(this.name, handler, () => this.files().receive(handler));
  }

  /** Opens a 0-RTT unidirectional outbound stream to a single peer, a subset of peers, or `Target.ALL`. */
  openStream(to: TargetInput, meta: StreamMeta = {}): OutboundStream {
    return this.#control._openStream(to, this.name, meta);
  }

  /** Subscribes to incoming `DATA` messages on this channel. Call `cancel()` to unregister. */
  onMessage(listener: MessageListener): Subscription {
    return this.#control._onMessage(this.name, listener);
  }

  /** Wait for the Hub to confirm that this connection owns the registered handler. */
  async waitForRegistration(kind: "request" | "stream" | "file", timeoutMs?: number): Promise<void> {
    if (kind === "file") {
      const ch = filePrefix + this.name;
      await Promise.all([this.#control._waitForRegistration(ch, "request", timeoutMs), this.#control._waitForRegistration(ch, "stream", timeoutMs)]);
      return;
    }
    return this.#control._waitForRegistration(this.name, kind, timeoutMs);
  }

  /** Registers a handler for requests from Clients on this channel. */
  onRequest(handler: RequestHandler): Subscription {
    return this.#control._onRequest(this.name, handler);
  }

  /** Registers an async handler for incoming streams on this channel. Call `cancel()` to unregister. */
  onStream(handler: StreamHandler): Subscription {
    return this.#control._onStream(this.name, handler);
  }
}

type PairingRequestListener = (request: IncomingPairingRequest) => void | Promise<void>;

/** HTTP and WebSocket access to the Hub started by this application. */
export class HubControl {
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
  private readonly pairingRequestListeners = new Set<PairingRequestListener>();
  private readonly pendingCalls = new Map<
    string,
    {
      resolve: (payload: Payload) => void;
      reject: (err: Error) => void;
      timer: ReturnType<typeof setTimeout>;
    }
  >();
  private nativeFileReceiveSupported = false;
  private readonly fileHandlers = new Map<string, FileHandler<string>>();
  private readonly pendingFileReceives = new Map<string, {
    channel: string;
    src: string;
    receipt: PromiseWithResolvers<FileReceipt>;
    progress?: (event: FileProgress) => void;
    confirming: boolean;
    cancelled: boolean;
    cancel: () => void;
  }>();
  private nativeFileSendSupported: boolean | null = null;
  private readonly pendingFileSends = new Map<
    string,
    {
      dst: string;
      sawProgress: boolean;
      confirming: boolean;
      touch: (stage: FileProgress["stage"]) => void;
      cancelled: boolean;
      onProgress?: (progress: FileProgress) => void;
      resolve: (receipt: FileReceipt) => void;
      reject: (err: Error) => void;
      cancel: () => void;
      cleanup: () => void;
    }
  >();

  /** @internal Local filesystem operations belong to the process that created this Hub. */
  readonly _filePlatform: typeof nodeFiles;

  constructor(options: HubControlOptions = {}, filePlatform = nodeFiles) {
    this._filePlatform = filePlatform;
    this.appId = options.appId?.trim() ?? "";
    this.baseUrl = (options.baseUrl ?? "http://127.0.0.1:9527").replace(/\/+$/, "");
    this.defaultTimeoutMs = options.defaultTimeoutMs ?? 5_000;
    const trimmed = options.token?.trim();
    this.token = trimmed && trimmed.length > 0 ? trimmed : null;
  }

  /** Latest Client snapshot received from the Hub. */
  get peers(): PeerInfo[] {
    return [...this.peersCache];
  }

  /** Returns a modular, channel-scoped handle for `name`. */
  channel(name: string): ConnektChannel {
    return new ConnektChannel(this, name);
  }

  /** Connects the real-time `/api/v1/control` WebSocket and resolves once initial peer list arrives. */
  connect(timeoutMs = this.defaultTimeoutMs): Promise<void> {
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
      this.nativeFileSendSupported = null;
      this.nativeFileReceiveSupported = false;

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
          if (!msg || typeof msg !== "object" || Array.isArray(msg)) {
            throw new Error("expected an object");
          }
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
          if (!Array.isArray(msg.peers) || msg.peers.some((p) => typeof p?.peer_id !== "string" || !p.peer_id.trim())) {
            if (!settled) failConnect(new ConnektError("INTERNAL_ERROR", "Malformed initial peer_list"));
            else this.close();
            return;
          }
          if (!settled) {
            this.nativeFileReceiveSupported = this.isLoopbackUrl() && msg.native_file_receive === true;
            // Register only on a Hub that confirmed the expected app ID.
            this.connected = true;
            try {
              this.syncSubscription();
              for (const ch of this.streamHandlers.keys()) {
                ws.send(this.streamRegistration(ch));
              }
              if (this.pairingRequestListeners.size > 0) {
                ws.send(JSON.stringify({ action: "register_pairing_requests" }));
              }
            } catch {
              failConnect(new ConnektError("INTERNAL_ERROR", "Failed to register control handlers"));
              return;
            }
            settled = true;
            clearTimeout(connectTimer);
            if (this.cancelPendingConnect === failConnect) {
              this.cancelPendingConnect = null;
            }
            resolve();
          }
          this.peersCache = msg.peers as PeerInfo[];
          this.emitPeers();
          return;
        }
        if (this.connected) this.handleServerEvent(msg);
      });
    });
  }

  private failActiveOperations(reason: string): void {
    stopFileTransfers(this);
    for (const pending of this.pendingFileReceives.values()) {
      pending.receipt.reject(new ConnektError("PEER_OFFLINE", reason));
    }
    this.pendingFileReceives.clear();
    for (const [id, pending] of this.pendingCalls) {
      clearTimeout(pending.timer);
      pending.reject(new ConnektError("INTERNAL_ERROR", reason));
      this.pendingCalls.delete(id);
    }
    for (const [id, pending] of this.pendingFileSends) {
      pending.cleanup();
      pending.reject(new ConnektError("CONFIRMATION_UNKNOWN", reason));
      this.pendingFileSends.delete(id);
    }
    for (const [sid, stream] of this.outboundStreams) {
      stream._onRemoteClose("PEER_OFFLINE", reason);
      this.outboundStreams.delete(sid);
    }
    for (const [sid, stream] of this.inboundStreams) {
      stream._pushClose(false, "PEER_OFFLINE", reason);
      this.inboundStreams.delete(sid);
    }
    // Also invalidate in-flight HTTP refreshes, even when the old list was empty.
    const hadPeers = this.peersCache.length > 0;
    this.peersCache = [];
    if (hadPeers) this.emitPeers();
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

  private async controlJson<T>(
    route: string,
    init: RequestInit,
    timeoutMs = this.defaultTimeoutMs,
  ): Promise<T> {
    // fetch() resolves as soon as headers arrive. Keep the deadline active
    // through the response body so a stalled Hub cannot leave callers waiting.
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), Math.max(1, timeoutMs));
    try {
      const resp = await this.fetchControl(route, { ...init, signal: controller.signal });
      const data = await resp.json().catch(() => null) as (T & { err_code?: string; err_msg?: string }) | null;
      if (!resp.ok || !data) {
        throw new ConnektError(
          data?.err_code ?? "INTERNAL_ERROR",
          data?.err_msg ?? `${route} failed with HTTP ${resp.status}`,
        );
      }
      return data;
    } catch (err) {
      if (controller.signal.aborted) {
        throw new ConnektError("TIMEOUT", `Timed out waiting for Hub ${route} after ${timeoutMs}ms`);
      }
      throw err;
    } finally {
      clearTimeout(timer);
    }
  }

  async listPairedClients(): Promise<string[]> {
    const result = await this.controlJson<{ peers: string[] }>("pairings", { headers: this.buildHttpHeaders() });
    return result.peers;
  }

  async forgetClient(id: string): Promise<boolean> {
    const result = await this.controlJson<{ forgotten: boolean }>("pairings/" + encodeURIComponent(id), {
      method: "DELETE", headers: this.buildHttpHeaders(),
    });
    return result.forgotten;
  }

  async createPairingCode(options: PairingCodeOptions = {}): Promise<PairingCode> {
    const payload: Record<string, unknown> = {};
    if (options.ttlMs !== undefined) payload.ttl_ms = options.ttlMs;
    if (options.maxUses !== undefined) payload.max_uses = options.maxUses;
    const raw = await this.controlJson<{
      id: string;
      code: string;
      qr_payload: string;
      expires_at_ms: number;
      max_uses: number;
    }>("pairing/codes", {
      method: "POST",
      headers: this.buildHttpHeaders({ "content-type": "application/json" }),
      body: JSON.stringify(payload),
    });
    return {
      id: raw.id,
      code: raw.code,
      qrPayload: raw.qr_payload,
      expiresAt: raw.expires_at_ms,
      maxUses: raw.max_uses,
      cancel: async () => {
        const res = await this.controlJson<{ cancelled: boolean }>(
          "pairing/codes/" + encodeURIComponent(raw.id),
          { method: "DELETE", headers: this.buildHttpHeaders() },
        );
        return res.cancelled;
      },
    };
  }

  private async respondPairingRequest(id: string, approve: boolean): Promise<boolean> {
    const action = approve ? "approve" : "reject";
    try {
      const res = await this.controlJson<{ ok: boolean }>(
        `pairing/requests/${encodeURIComponent(id)}/${action}`,
        { method: "POST", headers: this.buildHttpHeaders() },
      );
      return Boolean(res.ok);
    } catch {
      return false;
    }
  }

  onPairingRequest(listener: PairingRequestListener): Subscription {
    const wasEmpty = this.pairingRequestListeners.size === 0;
    this.pairingRequestListeners.add(listener);
    if (wasEmpty && this.ws && this.ws.readyState === WebSocket.OPEN && this.connected) {
      this.ws.send(JSON.stringify({ action: "register_pairing_requests" }));
    }
    return {
      cancel: () => {
        if (!this.pairingRequestListeners.delete(listener)) return;
        if (this.pairingRequestListeners.size === 0 && this.ws && this.ws.readyState === WebSocket.OPEN && this.connected) {
          this.ws.send(JSON.stringify({ action: "unregister_pairing_requests" }));
        }
      },
    };
  }

  async listAndroidUsbDevices(): Promise<AndroidUsbDevice[]> {
    const result = await this.controlJson<{ devices: AndroidUsbDevice[] }>("android-usb", { headers: this.buildHttpHeaders() });
    return result.devices;
  }

  /** Select a device after user action. Android can display a USB permission dialog. */
  async connectAndroidUsb(id: string): Promise<"adb" | "aoa"> {
    const result = await this.controlJson<{ mode: "adb" | "aoa" }>("android-usb", {
      method: "POST", headers: this.buildHttpHeaders({ "content-type": "application/json" }), body: JSON.stringify({ id }),
    }, 150_000);
    return result.mode;
  }

  /** Fetches daemon health status via HTTP REST. */
  async health(): Promise<HealthInfo> {
    return this.controlJson<HealthInfo>("health", { headers: this.buildHttpHeaders() });
  }

  /** Fetches the latest online peer snapshot via HTTP REST and updates `peers`. */
  async refreshPeers(): Promise<PeerInfo[]> {
    const previous = this.peersCache;
    const data = await this.controlJson<{ peers: PeerInfo[] }>("peers", { headers: this.buildHttpHeaders() });
    // A live update received during the HTTP round trip is more recent.
    if (previous === this.peersCache) this.peersCache = data.peers;
    return this.peers;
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
    if (!this.connected || !this.ws || this.ws.readyState !== WebSocket.OPEN) {
      throw new ConnektError("INTERNAL_ERROR", "Control WebSocket is not connected");
    }
    this.subscription = { channels: [...channels], peers: [...peers] };
    this.syncSubscription();
  }

  private syncSubscription(): void {
    if (!this.connected || !this.ws || this.ws.readyState !== WebSocket.OPEN) return;
    this.ws.send(JSON.stringify({
      action: "subscribe",
      ...this.subscription,
      request_channels: [...this.requestHandlers.keys()],
    }));
  }

  private isLoopbackUrl(): boolean {
    try {
      const host = new URL(this.baseUrl).hostname.toLowerCase();
      return host === "127.0.0.1" || host === "localhost" || host === "::1" || host === "[::1]";
    } catch {
      return false;
    }
  }

  /** @internal Returns true when native sidecar file_send delegation is available. */
  canSendFileNative(): boolean {
    return (
      this.connected &&
      this.ws !== null &&
      this.ws.readyState === WebSocket.OPEN &&
      this.isLoopbackUrl() &&
      this.nativeFileSendSupported !== false
    );
  }

  /** @internal Delegates a local file send to the native loopback sidecar daemon over the Control WS. */
  sendFileNative(
    args: NativeFileSendArgs,
    onProgress?: (progress: FileProgress) => void,
    signal?: AbortSignal,
  ): Promise<FileReceipt> {
    if (!this.connected || !this.ws || this.ws.readyState !== WebSocket.OPEN) {
      return Promise.reject(new ConnektError("PEER_OFFLINE", "Control WebSocket is not connected"));
    }
    if (!this.isLoopbackUrl()) {
      return Promise.reject(new ConnektError("FORBIDDEN", "Native file_send requires a loopback Hub"));
    }
    if (this.nativeFileSendSupported === false) {
      return Promise.reject(new ConnektError("INVALID_REQUEST", "Hub does not support native file_send"));
    }
    if (signal?.aborted) {
      return Promise.reject(new ConnektError("CANCELLED", "File transfer cancelled"));
    }
    const ws = this.ws;
    const callId = `fs-${this.callSeq++}`;
    return new Promise<FileReceipt>((resolve, reject) => {
      let timer: ReturnType<typeof setTimeout> | undefined;
      const operationMs = args.timeoutMs ?? 30_000;
      const queueDeadline = Date.now() + operationMs * 10 + 5_000;
      const arm = (ms: number) => {
        clearTimeout(timer);
        timer = setTimeout(() => {
          const entry = this.pendingFileSends.get(callId);
          if (!entry) return;
          if (!entry.cancelled && !entry.confirming) entry.cancel();
          this.pendingFileSends.delete(callId);
          entry.cleanup();
          reject(new ConnektError("CONFIRMATION_UNKNOWN", "Hub did not confirm the file result"));
        }, Math.max(1, Math.min(ms, 2_147_483_647)));
      };
      const sendCancel = () => {
        const entry = this.pendingFileSends.get(callId);
        if (!entry || entry.cancelled || entry.confirming) return;
        entry.cancelled = true;
        arm(2_000);
        if (this.nativeFileSendSupported !== false && this.ws === ws && ws.readyState === WebSocket.OPEN) {
          try {
            ws.send(JSON.stringify({ action: "file_cancel", call_id: callId }));
          } catch {
            // Ignore send races on closing socket.
          }
        }
      };
      const onAbort = () => sendCancel();
      const cleanup = () => {
        clearTimeout(timer);
        signal?.removeEventListener("abort", onAbort);
      };
      this.pendingFileSends.set(callId, {
        dst: args.dst,
        sawProgress: false,
        confirming: false,
        touch: (stage) => {
          if (!this.pendingFileSends.get(callId)?.cancelled) {
            arm(stage === "queued" ? queueDeadline - Date.now() : operationMs + 5_000);
          }
        },
        cancelled: false,
        onProgress,
        resolve,
        reject,
        cancel: sendCancel,
        cleanup,
      });
      signal?.addEventListener("abort", onAbort, { once: true });
      const payload: Record<string, unknown> = {
        action: "file_send",
        call_id: callId,
        dst: args.dst,
        ch: args.ch,
        path: resolvePath(args.path),
      };
      if (args.id !== undefined) payload.id = args.id;
      if (args.name !== undefined) payload.name = args.name;
      if (args.mime !== undefined) payload.mime = args.mime;
      if (args.meta !== undefined) payload.meta = args.meta;
      if (args.timeoutMs !== undefined) payload.timeout_ms = args.timeoutMs;
      if (args.maxBytesPerSec !== undefined) payload.max_bytes_per_sec = args.maxBytesPerSec;
      try {
        arm(queueDeadline - Date.now());
        ws.send(JSON.stringify(payload));
      } catch (err) {
        this.pendingFileSends.delete(callId);
        cleanup();
        reject(err instanceof Error ? err : new ConnektError("INTERNAL_ERROR", String(err)));
      }
    });
  }

  /** @internal */
  async _send(dst: TargetInput, ch: string, input: PayloadInput): Promise<number> {
    validateTarget(dst);
    const encoded = encodeOutbound(input);
    const data = await this.controlJson<{
      ok: boolean;
      delivered_count?: number;
      err_code?: string;
      err_msg?: string;
    }>("send", {
      method: "POST",
      headers: this.buildHttpHeaders({ "content-type": "application/json" }),
      body: JSON.stringify({ dst, ch, ...encoded }),
    });
    if (!data.ok) {
      throw new ConnektError(data.err_code ?? "INTERNAL_ERROR", data.err_msg ?? "send failed");
    }
    return data.delivered_count ?? 0;
  }

  private controlCall(ws: WebSocket, action: Record<string, unknown>, timeoutMs: number): Promise<Payload> {
    const callId = `ts-${this.callSeq++}`;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pendingCalls.delete(callId);
        reject(new ConnektError("TIMEOUT", `Request timed out after ${timeoutMs}ms`));
      }, timeoutMs + 500);

      this.pendingCalls.set(callId, { resolve, reject, timer });
      try {
        ws.send(JSON.stringify({ ...action, call_id: callId }));
      } catch (err) {
        clearTimeout(timer);
        this.pendingCalls.delete(callId);
        reject(err);
      }
    });
  }

  /** @internal */
  async _waitForRegistration(ch: string, kind: "request" | "stream", timeoutMs = this.defaultTimeoutMs): Promise<void> {
    const ws = this.ws;
    if (!this.connected || !ws || ws.readyState !== WebSocket.OPEN) throw new ConnektError("PEER_OFFLINE", "Control is offline");
    await this.controlCall(ws, { action: "registration_status", ch, kind }, timeoutMs);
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
    if (this.connected && this.ws && this.ws.readyState === WebSocket.OPEN) {
      return this.controlCall(this.ws, { action: "request", dst, ch, ...encoded, timeout_ms: timeoutMs }, timeoutMs);
    }

    const data = await this.controlJson<{
      ok: boolean;
      payload_encoding?: PayloadEncoding;
      payload?: string;
      err_code?: string;
      err_msg?: string;
    }>("request", {
      method: "POST",
      headers: this.buildHttpHeaders({ "content-type": "application/json" }),
      body: JSON.stringify({ dst, ch, ...encoded, timeout_ms: timeoutMs }),
    }, timeoutMs + 500);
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
    return {
      cancel: () => {
        if (set.delete(listener) && set.size === 0) this.messageListeners.delete(channel);
      },
    };
  }

  /** @internal */
  _onRequest(channel: string, handler: RequestHandler): Subscription {
    const previous = this.requestHandlers.get(channel);
    if (channel.startsWith(filePrefix) && previous) {
      throw new ConnektError("INVALID_REQUEST", "File handler already registered");
    }
    this.requestHandlers.set(channel, handler);
    try { this.syncSubscription(); }
    catch (error) {
      if (previous) this.requestHandlers.set(channel, previous);
      else this.requestHandlers.delete(channel);
      throw error;
    }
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
    if (!this.connected || !this.ws || this.ws.readyState !== WebSocket.OPEN) {
      throw new ConnektError("PEER_OFFLINE", "Control WebSocket is not connected");
    }
    const streamId = (this.streamSeq & 0x7fffffff) | 1;
    this.streamSeq = ((streamId + 2) & 0x7fffffff) | 1;
    const stream = new OutboundStream(this, streamId, ch);
    this.outboundStreams.set(streamId, stream);
    try {
      this.ws.send(JSON.stringify({ action: "stream_open", stream_id: streamId, dst, ch, meta }));
    } catch (err) {
      this.outboundStreams.delete(streamId);
      throw err;
    }
    return stream;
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

  private streamRegistration(channel: string): string {
    const native = this.nativeFileReceiveSupported && this.fileHandlers.has(channel);
    return JSON.stringify({ action: "register_stream", ch: channel, native_file_receive: native || undefined });
  }

  /** @internal Register both the compatible stream handler and the local Hub file handler. */
  _onFile(channel: string, handler: FileHandler<string>, register: () => Subscription): Subscription {
    const key = filePrefix + channel;
    if (this.fileHandlers.has(key)) throw new ConnektError("INVALID_REQUEST", "File handler already registered");
    this.fileHandlers.set(key, handler);
    let sub: Subscription;
    try { sub = register(); }
    catch (e) { this.fileHandlers.delete(key); throw e; }
    return { cancel: () => {
      if (this.fileHandlers.get(key) !== handler) return;
      this.fileHandlers.delete(key);
      for (const pending of this.pendingFileReceives.values()) {
        if (pending.channel === channel) pending.cancel();
      }
      sub.cancel();
    } };
  }

  private dispatchFileOffer(msg: Record<string, unknown>): void {
    const ws = this.ws;
    const call = msg.call_id;
    const channel = msg.ch;
    if (!ws || !this.nativeFileReceiveSupported || typeof call !== "string" || !call ||
        typeof channel !== "string" || this.pendingFileReceives.has(call)) return;
    const handler = this.fileHandlers.get(filePrefix + channel);
    const send = (fields: Record<string, unknown>) => {
      if (this.ws !== ws || ws.readyState !== WebSocket.OPEN) throw new ConnektError("PEER_OFFLINE", "Hub disconnected");
      ws.send(JSON.stringify({ call_id: call, ...fields }));
    };
    const sendSafe = (fields: Record<string, unknown>) => {
      if (this.ws !== ws || ws.readyState !== WebSocket.OPEN) return;
      try {
        ws.send(JSON.stringify({ call_id: call, ...fields }));
      } catch {
        // Ignore send races on closing socket.
      }
    };
    const name = msg.name, id = msg.id, src = msg.src;
    const size = msg.size == null ? null : Number(msg.size);
    if (!handler || typeof id !== "string" || typeof src !== "string" || !validFileName(name) ||
        (size !== null && (!Number.isSafeInteger(size) || size < 0))) {
      sendSafe({ action: "file_decide", reason: "Invalid or unhandled file offer" });
      return;
    }
    const receipt = Promise.withResolvers<FileReceipt>();
    void receipt.promise.catch(() => {});
    let decided = false;
    const pending = {
      channel,
      src,
      receipt,
      progress: undefined as ((p: FileProgress) => void) | undefined,
      confirming: false,
      cancelled: false,
      cancel: () => {
        if (this.pendingFileReceives.get(call) !== pending || pending.cancelled || pending.confirming) return;
        pending.cancelled = true;
        sendSafe({ action: "file_receive_cancel" });
      },
    };
    this.pendingFileReceives.set(call, pending);
    const reject = (reason = "File declined") => {
      if (decided || this.pendingFileReceives.get(call) !== pending) return;
      decided = true;
      send({ action: "file_decide", reason });
    };
    void Promise.resolve().then(() => handler({
      id, name, src, size, mime: typeof msg.mime === "string" ? msg.mime : null,
      meta: Object.freeze({ ...(msg.meta as Record<string, string> | undefined) }), reject,
      saveTo: async (directory, options = {}) => {
        if (decided || this.pendingFileReceives.get(call) !== pending) {
          throw new ConnektError("INVALID_REQUEST", "This offer is no longer open");
        }
        const limit = options.maxBytes;
        if (typeof directory !== "string" || !directory || !validFileName(options.name ?? name) ||
            (limit !== undefined && (!Number.isSafeInteger(limit) || limit < 0 || (size !== null && size > limit)))) {
          reject("Invalid destination or file too large");
          throw new ConnektError("REJECTED", "Invalid destination or file too large");
        }
        decided = true;
        pending.progress = options.onProgress;
        send({ action: "file_decide", directory: resolvePath(directory), name: options.name, max_bytes: limit,
          progress: options.onProgress ? undefined : false });
        return receipt.promise;
      },
    })).then(() => reject(), () => reject("File handler failed")).catch(() => {});
  }

  /** @internal */
  _onStream(channel: string, handler: StreamHandler): Subscription {
    if (channel.startsWith(filePrefix) && this.streamHandlers.has(channel)) {
      throw new ConnektError("INVALID_REQUEST", "File handler already registered");
    }
    if (this.connected && this.ws && this.ws.readyState === WebSocket.OPEN) {
      this.ws.send(this.streamRegistration(channel));
    }
    this.streamHandlers.set(channel, handler);
    return {
      cancel: () => {
        if (this.streamHandlers.get(channel) === handler) {
          this.streamHandlers.delete(channel);
          if (this.connected && this.ws && this.ws.readyState === WebSocket.OPEN) {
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
    for (const listener of Array.from(this.peersListeners)) {
      invokeListener("[connekt/hub] onPeersChanged", listener, snapshot);
    }
  }

  private handleServerEvent(msg: Record<string, unknown>): void {
    switch (msg.event) {
      case "error": {
        const errCode = String(msg.err_code ?? "ERROR");
        const errMsg = String(msg.err_msg ?? "Control action failed");
        if (
          errCode === "INVALID_REQUEST" &&
          /^(?:invalid control JSON: )?unknown variant `file_send`(?:,|$)/.test(errMsg)
        ) {
          this.nativeFileSendSupported = false;
          for (const [callId, pending] of this.pendingFileSends) {
            if (!pending.sawProgress) {
              this.pendingFileSends.delete(callId);
              pending.cleanup();
              pending.reject(
                pending.cancelled
                  ? new ConnektError("CANCELLED", "File transfer cancelled")
                  : new ConnektError(errCode, errMsg),
              );
            }
          }
          break;
        }
        // Registration is asynchronous. A rejected channel has no pending call to notify.
        if (typeof console !== "undefined" && typeof console.warn === "function") {
          console.warn(`[connekt/hub] ${errCode}: ${errMsg}`);
        }
        break;
      }
      case "file_offer":
        this.dispatchFileOffer(msg);
        break;
      case "file_receive_result": {
        const call = String(msg.call_id);
        const pending = this.pendingFileReceives.get(call);
        if (!pending) break;
        this.pendingFileReceives.delete(call);
        if (msg.ok && msg.receipt) {
          pending.receipt.resolve(msg.receipt as FileReceipt);
        } else {
          const rawCode = typeof msg.err_code === "string" && msg.err_code ? msg.err_code : "FILE_ERROR";
          pending.receipt.reject(
            new ConnektError(normalizeFileErrorCode(rawCode), String(msg.err_msg ?? "File receive failed")),
          );
        }
        break;
      }
      case "file_receive_progress":
      case "file_progress": {
        const callId = String(msg.call_id ?? "");
        const sending = msg.event === "file_progress" ? this.pendingFileSends.get(callId) : undefined;
        const receiving = msg.event === "file_receive_progress" ? this.pendingFileReceives.get(callId) : undefined;
        if (!sending && !receiving) break;
        const stage = (
          msg.stage === "queued" || msg.stage === "sending" || msg.stage === "confirming" || msg.stage === "saved"
            ? msg.stage
            : "sending"
        ) as FileProgress["stage"];
        if (sending) {
          sending.sawProgress = true;
          this.nativeFileSendSupported = true;
          sending.touch(stage);
          if (stage === "confirming" || stage === "saved") sending.confirming = true;
        } else if (receiving) {
          if (stage === "confirming" || stage === "saved") receiving.confirming = true;
        }
        const callback = sending?.onProgress ?? receiving?.progress;
        if (!callback) break;
        const rawByPath = (msg.by_path ?? msg.byPath) as Record<string, Record<string, unknown>> | undefined;
        const byPath: Record<string, PathTransferStats> = {};
        if (rawByPath && typeof rawByPath === "object") {
          for (const [k, v] of Object.entries(rawByPath)) {
            if (v && typeof v === "object") {
              byPath[k] = {
                bytes: Number(v.bytes ?? 0),
                bytesPerSec: Number(v.bytes_per_sec ?? v.bytesPerSec ?? 0),
              };
            }
          }
        }
        const rawSegments = Array.isArray(msg.segments) ? msg.segments : [];
        const segments: FileSegment[] = rawSegments
          .filter((s): s is Record<string, unknown> => Boolean(s) && typeof s === "object")
          .map(s => ({
            start: Number(s.start ?? 0),
            end: Number(s.end ?? 0),
            transport: String(s.transport ?? ""),
            state: (s.state === "resumed" || s.state === "active" ? s.state : "done") as FileSegmentState,
          }));
        const totalRaw = msg.total_bytes ?? msg.totalBytes;
        const progress: FileProgress = {
          peerId: String(msg.peer_id ?? msg.peerId ?? sending?.dst ?? receiving?.src),
          stage,
          bytes: Number(msg.bytes ?? 0),
          totalBytes: typeof totalRaw === "number" && Number.isFinite(totalRaw) ? totalRaw : null,
          resumedBytes: Number(msg.resumed_bytes ?? msg.resumedBytes ?? 0),
          byPath,
          segments,
          cancel: sending?.cancel ?? receiving!.cancel,
        };
        invokeListener("[connekt/hub] onFileProgress", callback, progress);
        break;
      }
      case "file_send_result": {
        const callId = String(msg.call_id ?? "");
        const pending = this.pendingFileSends.get(callId);
        if (!pending) break;
        this.pendingFileSends.delete(callId);
        pending.cleanup();
        if (msg.ok) {
          this.nativeFileSendSupported = true;
          const raw = (msg.receipt && typeof msg.receipt === "object"
            ? msg.receipt
            : msg) as Record<string, unknown>;
          pending.resolve({
            id: String(raw.id ?? ""),
            name: String(raw.name ?? ""),
            size: Number(raw.size ?? 0),
            sha256: String(raw.sha256 ?? ""),
          });
        } else {
          const rawCode = typeof msg.err_code === "string" && msg.err_code ? msg.err_code : "FILE_ERROR";
          const code = normalizeFileErrorCode(rawCode);
          const errMsg = String(msg.err_msg ?? "File transfer failed");
          if (!pending.sawProgress && rawCode === "FORBIDDEN" &&
              /^(?:native file_send (?:is loopback-only|disabled)|remote control client cannot use file_send)$/i.test(errMsg)) {
            this.nativeFileSendSupported = false;
          }
          pending.reject(new ConnektError(code, errMsg));
        }
        break;
      }
      case "pairing_requests_status": {
        if (!msg.ok && typeof console !== "undefined" && typeof console.warn === "function") {
          console.warn(`[connekt/hub] ${msg.err_code ?? "ERROR"}: ${msg.err_msg ?? "Pairing request registration failed"}`);
        }
        break;
      }
      case "pairing_request": {
        const raw = msg.request as Record<string, unknown> | undefined;
        if (!raw || typeof raw.id !== "string") break;
        const id = raw.id;
        const req: IncomingPairingRequest = {
          id,
          peerId: String(raw.peer_id ?? ""),
          deviceId: String(raw.device_id ?? ""),
          packageName: String(raw.package_name ?? ""),
          appName: String(raw.app_name ?? ""),
          processName: String(raw.process_name ?? ""),
          platform: String(raw.platform ?? ""),
          model: String(raw.model ?? ""),
          verificationCode: String(raw.verification_code ?? ""),
          expiresAt: Number(raw.expires_at_ms ?? 0),
          approve: () => this.respondPairingRequest(id, true),
          reject: () => this.respondPairingRequest(id, false),
        };
        for (const listener of Array.from(this.pairingRequestListeners)) {
          invokeListener("[connekt/hub] onPairingRequest", listener, req);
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
          get text() { return payload.text; },
          bytes: payload.bytes,
          tsMs: Number(msg.ts_ms ?? 0),
        };
        for (const l of Array.from(this.anyMessageListeners)) {
          invokeListener("[connekt/hub] onAnyMessage", l, incoming);
        }
        const set = this.messageListeners.get(incoming.channel);
        if (set) {
          for (const l of Array.from(set)) {
            invokeListener(`[connekt/hub] onMessage(${incoming.channel})`, l, incoming);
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
          get text() { return payload.text; },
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
        if (!Number.isInteger(sid) || sid <= 0 || sid % 2 !== 0) break;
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
            console.warn(`[connekt/hub] onStream(${ch}) handler threw:`, err);
          }
          if (!stream.isFinished) stream.cancel("stream handler threw");
          break;
        }
        void Promise.resolve(result)
          .catch((err) => {
            if (typeof console !== "undefined" && typeof console.warn === "function") {
              console.warn(`[connekt/hub] onStream(${ch}) handler threw:`, err);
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
        if (sid % 2 === 0) {
          const inbound = this.inboundStreams.get(sid);
          if (inbound) {
            this.inboundStreams.delete(sid);
            inbound._pushClose(ok, errCode, errMsg);
          }
        } else if (!ok) {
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
    if (!ws || ws.readyState !== WebSocket.OPEN) {
      return;
    }
    try {
      if (!handler) throw new ConnektError("NO_HANDLER", "Request handler was removed");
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
