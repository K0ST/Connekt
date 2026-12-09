/** Shared values and stream helpers for @connekt/hub and @connekt/client. */

export type PayloadEncoding = "utf8" | "base64";

export type TransportKind = "adb" | "aoa" | "usbmux" | "lan" | "relay" | (string & {});

export type ErrorCode =
  | "PEER_OFFLINE"
  | "TIMEOUT"
  | "NO_HANDLER"
  | "HANDLER_ERROR"
  | "INVALID_REQUEST"
  | "APP_ID_MISMATCH"
  | "UNAUTHORIZED"
  | "FORBIDDEN"
  | "INTERNAL_ERROR"
  | "STREAM_REJECTED"
  | "STREAM_CANCELLED"
  | "PERMISSION_DENIED"
  | "INSUFFICIENT_STORAGE"
  | "DESTINATION_UNAVAILABLE"
  | "STORAGE_UNSUPPORTED"
  | "REJECTED"
  | "CANCELLED"
  | "FILE_ERROR"
  | "QUEUE_FULL"
  | "CONFIRMATION_UNKNOWN"
  | "HUB_CLOSED"
  | (string & {});

/** Well-known routing destinations. */
export const Target = {
  /** Central PC Hub (default destination for Peer outbound calls). */
  PC: "pc",
  /** Broadcast destination for unidirectional `DATA` and `STREAM` traffic to all online peers. */
  ALL: "*",
} as const;

/** Single `peer_id`, `Target.PC`, `Target.ALL`, or array of `peer_id`s for multicast routing. */
export type TargetInput = string | readonly string[];

/** @internal Reject missing destinations before sending or reserving a request/stream ID. */
export function validateTarget(to: TargetInput, single = false): void {
  if (typeof to === "string" && to.trim() && (!single || to.trim() !== Target.ALL)) return;
  if (!single && Array.isArray(to) && to.length > 0 &&
      to.every((id) => typeof id === "string" && id.trim().length > 0)) return;
  throw new ConnektError(
    "INVALID_REQUEST",
    single ? "Select one connected peer for this request" : "Select at least one destination",
  );
}

export type StreamMeta = Record<string, string>;

export const DEFAULT_STREAM_CHUNK_SIZE = 64 * 1024;

export const textEncoder = new TextEncoder();
export const textDecoder = new TextDecoder();

export function bytesToBase64(bytes: Uint8Array): string {
  if (typeof Buffer !== "undefined") {
    return Buffer.from(bytes).toString("base64");
  }
  let binary = "";
  for (let i = 0; i < bytes.length; i++) {
    binary += String.fromCharCode(bytes[i]);
  }
  return btoa(binary);
}

export function base64ToBytes(b64: string): Uint8Array {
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

const PAYLOAD_BRAND = Symbol.for("connekt.Payload");

/** Unified immutable data carrier wrapping raw bytes with UTF-8 and JSON helpers. */
export class Payload {
  readonly [PAYLOAD_BRAND] = true;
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

  get isEmpty(): boolean {
    return this.bytes.byteLength === 0;
  }

  /** Parses the UTF-8 payload as JSON. */
  json<T = unknown>(): T {
    return JSON.parse(this.text) as T;
  }

  static isPayload(value: unknown): value is Payload {
    return (
      value instanceof Payload ||
      (typeof value === "object" &&
        value !== null &&
        (value as Record<symbol, unknown>)[PAYLOAD_BRAND] === true &&
        (value as Payload).bytes instanceof Uint8Array)
    );
  }

  static of(input: string | Uint8Array | Payload): Payload {
    if (input instanceof Payload) return input;
    if (Payload.isPayload(input)) {
      return new Payload(input.bytes, input.encoding, input.encoding === "utf8" ? input.text : undefined);
    }
    if (typeof input === "string") {
      return new Payload(textEncoder.encode(input), "utf8", input);
    }
    return new Payload(input, "base64");
  }

  static json(value: unknown): Payload {
    return Payload.of(JSON.stringify(value));
  }

  static readonly EMPTY = new Payload(new Uint8Array(0), "utf8", "");
}

export type PayloadInput = string | Uint8Array | Payload;

export function toRawBytes(input: PayloadInput): Uint8Array {
  if (Payload.isPayload(input)) return input.bytes;
  if (typeof input === "string") return textEncoder.encode(input);
  return input;
}

/** @internal A stream has a single writer, even if several async calls overlap. */
export abstract class StreamWriter {
  readonly streamId: number;
  readonly channel: string;
  private closed = false;
  private closing = false;
  private remoteError: ConnektError | null = null;
  private pending: Promise<unknown> | null = null;

  constructor(streamId: number, channel: string) {
    this.streamId = streamId;
    this.channel = channel;
  }

  protected abstract canSend(bytes: number, chunks: number): boolean;
  protected abstract sendChunk(chunk: Uint8Array): void;
  protected abstract finish(ok: boolean, reason?: string): void;

  get isClosed(): boolean {
    return this.closed || this.closing;
  }

  _onRemoteClose(code: ErrorCode, message: string): void {
    this.closed = true;
    this.remoteError = new ConnektError(code, message);
  }

  private closedError(): ConnektError {
    return this.remoteError ?? new ConnektError("STREAM_CANCELLED", "Stream is already closed");
  }

  private failWrite(err: unknown): never {
    if (this.closed) throw this.closedError();
    const reason = "Write interrupted. The stream may contain partial data";
    try {
      this.abort(reason);
    } catch {
      // The same transport may also be unable to deliver the cancellation.
    }
    throw new ConnektError("STREAM_CANCELLED", `${reason}. ${err instanceof Error ? err.message : err}`);
  }

  protected enqueue<T>(operation: () => Promise<T>): Promise<T> {
    if (this.isClosed) return Promise.reject(this.closedError());
    const write = (this.pending ?? Promise.resolve()).then(async () => {
      if (this.closed) throw this.closedError();
      try {
        return await operation();
      } catch (err) {
        this.failWrite(err);
      }
    });
    this.pending = write;
    return write.finally(() => {
      if (this.pending !== write) return;
      this.pending = null;
      if (this.closing && !this.closed) this.close();
    });
  }

  write(data: PayloadInput): Promise<void> {
    return this.enqueue(() => this.writeBytes(toRawBytes(data)));
  }

  protected nextChunkSize(limit: number): number {
    return this.canSend(limit, 1) ? limit : 0;
  }

  protected async writeBytes(bytes: Uint8Array): Promise<void> {
    let offset = 0;
    while (offset < bytes.byteLength) {
      if (this.closed) throw this.closedError();
      const size = this.nextChunkSize(Math.min(DEFAULT_STREAM_CHUNK_SIZE, bytes.byteLength - offset));
      if (size > 0) {
        this.sendChunk(bytes.subarray(offset, offset + size));
        offset += size;
      } else {
        await new Promise((resolve) => setTimeout(resolve, 4));
      }
    }
  }

  /** False always means no data from this call has been sent. */
  tryWrite(data: PayloadInput): boolean {
    if (this.isClosed || this.pending) return false;
    const bytes = toRawBytes(data);
    const count = Math.ceil(bytes.byteLength / DEFAULT_STREAM_CHUNK_SIZE);
    if (!this.canSend(bytes.byteLength, count)) return false;
    try {
      for (let offset = 0; offset < bytes.byteLength; offset += DEFAULT_STREAM_CHUNK_SIZE) {
        if (this.closed) throw this.closedError();
        this.sendChunk(bytes.subarray(offset, offset + DEFAULT_STREAM_CHUNK_SIZE));
      }
      return true;
    } catch (err) {
      this.failWrite(err);
    }
  }

  close(): void {
    if (this.closed) return;
    if (this.pending) {
      // Refuse new writes now but keep EOF behind every accepted write.
      this.closing = true;
      return;
    }
    this.closed = true;
    this.finish(true);
  }

  abort(reason = "aborted"): void {
    if (this.closed) return;
    this.closed = true;
    this.finish(false, reason);
  }
}

const DEFAULT_MAX_INBOUND_STREAM_BUFFER_BYTES = 16 * 1024 * 1024;
const DEFAULT_MAX_INBOUND_STREAM_BUFFER_CHUNKS = 4096;

type StreamQueueItem =
  | { kind: "chunk"; payload: Payload }
  | { kind: "eof" }
  | { kind: "error"; err: ConnektError };

/** Receiver handle for an incoming unidirectional stream (`for await (const chunk of stream)`). */
export class StreamReader implements AsyncIterable<Payload> {
  readonly streamId: number;
  readonly src: string;
  readonly channel: string;
  readonly meta: StreamMeta;
  private readonly terminate: (code: ErrorCode, reason: string) => void;
  private readonly maxBufferedBytes: number;
  private readonly maxBufferedChunks: number;
  private queue: Array<StreamQueueItem | undefined> = [];
  private queueHead = 0;
  private queuedBytes = 0;
  private queuedChunks = 0;
  private waiter: ((item: StreamQueueItem) => void) | null = null;
  private finished = false;
  private reading = false;

  constructor(
    terminate: (code: ErrorCode, reason: string) => void,
    streamId: number,
    src: string,
    channel: string,
    meta: StreamMeta,
    maxBufferedBytes = DEFAULT_MAX_INBOUND_STREAM_BUFFER_BYTES,
    maxBufferedChunks = DEFAULT_MAX_INBOUND_STREAM_BUFFER_CHUNKS,
  ) {
    this.terminate = terminate;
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
      this.terminate("STREAM_CANCELLED", reason);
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
    if (this.finished) return Promise.resolve({ kind: "eof" });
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
    this.terminate("STREAM_REJECTED", reason);
  }

  /** Cancels this stream mid-transfer with `STREAM_CANCELLED`. */
  cancel(reason = "cancelled"): void {
    if (this.finished) return;
    this.finished = true;
    this.clearQueue();
    this.enqueueControl({ kind: "eof" });
    this.terminate("STREAM_CANCELLED", reason);
  }

  async *[Symbol.asyncIterator](): AsyncIterator<Payload> {
    // Overwriting the only waiter would leave the original reader hung forever.
    if (this.reading) throw new ConnektError("INVALID_REQUEST", "A stream can only have one active reader");
    this.reading = true;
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
      this.reading = false;
      if (!this.finished) {
        this.cancel("iterator exited before EOF");
      } else {
        this.clearQueue();
      }
    }
  }
}

/** Live health and directional performance metrics for one active transport path. */
export interface PathInfo {
  transport: TransportKind;
  group: string;
  healthy: boolean;
  rttMs?: number;
  jitterMs?: number;
  txBytesPerSec: number;
  rxBytesPerSec: number;
  queuedBytes: number;
}

/** @internal Normalize wire snake_case or JS camelCase PathInfo objects. */
export function normalizePathInfo(raw: Record<string, unknown>): PathInfo {
  const out: PathInfo = {
    transport: String(raw.transport ?? "") as TransportKind,
    group: String(raw.group ?? ""),
    healthy: Boolean(raw.healthy),
    txBytesPerSec: Number(raw.txBytesPerSec ?? raw.tx_bytes_per_sec ?? 0),
    rxBytesPerSec: Number(raw.rxBytesPerSec ?? raw.rx_bytes_per_sec ?? 0),
    queuedBytes: Number(raw.queuedBytes ?? raw.queued_bytes ?? 0),
  };
  const rtt = raw.rttMs ?? raw.rtt_ms;
  if (typeof rtt === "number") out.rttMs = rtt;
  const jitter = raw.jitterMs ?? raw.jitter_ms;
  if (typeof jitter === "number") out.jitterMs = jitter;
  return out;
}

/** Current connection and the last change to the active path. */
export interface ConnectionInfo {
  status: "connecting" | "connected" | "recovering" | "disconnected";
  active: TransportKind | null;
  standby: TransportKind[];
  blocked: string[];
  reason: string;
  paths: PathInfo[];
}

export interface PeerInfo {
  connection?: ConnectionInfo;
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

export interface Subscription {
  cancel(): void;
}

/** @internal A listener may return a Promise even when its declared result is void. */
export function invokeListener<T>(context: string, listener: (arg: T) => unknown, arg: T): void {
  const report = (err: unknown) => {
    if (typeof console !== "undefined" && typeof console.warn === "function") {
      console.warn(`${context} listener threw:`, err);
    }
  };
  try {
    const result = listener(arg);
    if (result && typeof (result as PromiseLike<unknown>).then === "function") {
      void Promise.resolve(result).catch(report);
    }
  } catch (err) {
    report(err);
  }
}

export class ConnektError extends Error {
  readonly code: ErrorCode;

  constructor(code: ErrorCode, message: string) {
    super(`[${code}] ${message}`);
    this.name = "ConnektError";
    this.code = code;
  }
}
