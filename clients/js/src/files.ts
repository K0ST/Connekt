/** File protocol shared by the Web Client and Node Hub. No platform imports here. */
import {
  ConnektError, DEFAULT_STREAM_CHUNK_SIZE, invokeListener, Target, textEncoder, validateTarget,
  type Payload, type PeerInfo, type StreamMeta, type StreamReader, type StreamWriter,
  type Subscription, type TargetInput,
} from "./common.ts";

export interface FileReceipt {
  id: string;
  name: string;
  size: number;
  sha256: string;
}

export type FileResult =
  | { peerId: string; status: "saved"; receipt: FileReceipt }
  | { peerId: string; status: "failed" | "rejected" | "cancelled" | "unconfirmed"; error: ConnektError };

export interface PathTransferStats {
  bytes: number;
  bytesPerSec: number;
}

export type FileSegmentState = "resumed" | "done" | "active";

export interface FileSegment {
  start: number;
  end: number;
  transport: string;
  state: FileSegmentState;
}

export interface FileProgress {
  peerId: string;
  /** Transfer lifecycle stage. `"sending"` represents active byte transfer in both send and receive directions. */
  stage: "queued" | "sending" | "confirming" | "saved";
  bytes: number;
  totalBytes: number | null;
  resumedBytes: number;
  byPath: Record<string, PathTransferStats>;
  segments: FileSegment[];
  /** Cancel just this recipient while queued or sending. */
  cancel(): void;
}

export interface FileSendOptions {
  id?: string;
  name?: string;
  mime?: string;
  /** Application fields sent with the offer, up to 8 KiB of UTF-8 JSON. */
  meta?: Readonly<Record<string, string>>;
  /** Maximum inactivity, in milliseconds. Queue time does not count. */
  timeoutMs?: number;
  /** Optional transfer rate cap in bytes/sec across all paths (0 = unlimited). */
  maxBytesPerSec?: number;
  signal?: AbortSignal;
  onProgress?: (event: FileProgress) => void;
}

export interface FileSaveOptions {
  name?: string;
  maxBytes?: number;
  onProgress?: (event: FileProgress) => void;
}

export interface IncomingFile<Destination = string> {
  readonly id: string;
  readonly src: string;
  readonly name: string;
  readonly size: number | null;
  readonly mime: string | null;
  readonly meta: Readonly<Record<string, string>>;
  saveTo(destination: Destination, options?: FileSaveOptions): Promise<FileReceipt>;
  reject(reason?: string): void;
}

export type FileHandler<Destination = string> = (file: IncomingFile<Destination>) => unknown;

type FileWriter = Pick<StreamWriter, "write" | "close" | "abort">;
type FileReaderStream = Pick<StreamReader, "src" | "meta" | "reject" | "cancel" | typeof Symbol.asyncIterator>;

interface FileWire {
  requestTo(to: string, data: string, timeoutMs: number): Promise<Payload>;
  openStream(to: string, meta: StreamMeta): FileWriter;
  onRequest(handler: (req: { src: string; text: string }) => Promise<string>): Subscription;
  onStream(handler: (stream: FileReaderStream) => Promise<void>): Subscription;
}

/** @internal */
export interface NativeFileSendArgs {
  dst: string;
  ch: string;
  path: string;
  id?: string;
  name?: string;
  mime?: string;
  meta?: Readonly<Record<string, string>>;
  timeoutMs?: number;
  maxBytesPerSec?: number;
}

interface Endpoint {
  readonly concurrentSmallFiles?: boolean;
  readonly peerId?: string;
  readonly peers: PeerInfo[];
  readonly connection?: { active: string | null };
  channel(name: string): FileWire;
  canSendFileNative?(): boolean;
  sendFileNative?(
    args: NativeFileSendArgs,
    onProgress?: (event: FileProgress) => void,
    signal?: AbortSignal,
  ): Promise<FileReceipt>;
}

interface Source {
  size: number;
  name: string;
  mime?: string;
  chunks(): AsyncIterable<Uint8Array>;
}

interface Sink {
  write(chunk: Uint8Array): Promise<void>;
  commit(): Promise<string>;
  abort(): Promise<void>;
}

export interface FilePlatform<S, D> {
  sizeHint?(source: S): number;
  source(source: S): Promise<Source>;
  sink(destination: D, name: string, exact: boolean): Promise<Sink>;
  hash(): { update(data: Uint8Array): void; digest(): string };
}

export const filePrefix = "__connekt.file.v1/";
export const fileWindow = 4 * DEFAULT_STREAM_CHUNK_SIZE;
const idleLimit = 30_000;
const smallFileLimit = 64 * 1024;
const maxFileRequestBytes = 16_384;
const fileError = (code: string, message: string) => new ConnektError(code, message);
const cancelled = () => fileError("CANCELLED", "File transfer cancelled");
const invalidFile = (message: string) => fileError("INVALID_REQUEST", message);
const fileDelay = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

// TextEncoder silently substitutes U+FFFD for unpaired UTF-16 surrogates.
function validUnicode(value: unknown): value is string {
  return typeof value === "string" && !/[\ud800-\udfff]/u.test(value);
}

function fileMetadata(value: unknown = {}): Readonly<Record<string, string>> {
  if (!value || typeof value !== "object" || Array.isArray(value) ||
      (Object.getPrototypeOf(value) !== Object.prototype && Object.getPrototypeOf(value) !== null)) {
    throw invalidFile("File meta must be a string map");
  }
  const entries = Object.entries(value);
  if (entries.some(([k, v]) => !validUnicode(k) || !validUnicode(v))) {
    throw invalidFile("File meta keys and values must be valid Unicode strings");
  }
  // Snapshot once before queueing so every recipient sees the same fields.
  const meta = Object.fromEntries(entries);
  if (textEncoder.encode(JSON.stringify(meta)).length > 8192) throw invalidFile("File meta exceeds 8 KiB");
  return Object.freeze(meta);
}

const storageCodes = new Set(["PERMISSION_DENIED", "INSUFFICIENT_STORAGE", "DESTINATION_UNAVAILABLE", "STORAGE_UNSUPPORTED"]);

// Only these stable codes cross the wire. Native errors can contain private paths.
export function storageReason(error: unknown, fallback: string): string {
  const { name, code } = (error ?? {}) as { name?: string; code?: string };
  if (code && storageCodes.has(code)) return code;
  switch (typeof code === "string" ? code : name) {
    case "EACCES": case "EPERM": case "EROFS": case "NotAllowedError": case "SecurityError":
      return "PERMISSION_DENIED";
    case "ENOSPC": case "EDQUOT": case "QuotaExceededError":
      return "INSUFFICIENT_STORAGE";
    case "EEXIST": case "ENOENT": case "ENOTDIR": case "EISDIR": case "EBUSY": case "NotFoundError":
    case "InvalidStateError": case "NoModificationAllowedError": case "TypeMismatchError":
      return "DESTINATION_UNAVAILABLE";
    case "ENOSYS": case "EXDEV": case "ENOTSUP": case "EOPNOTSUPP": case "NotSupportedError":
      return "STORAGE_UNSUPPORTED";
    default: return fallback;
  }
}

function fileId(): string {
  return Array.from(crypto.getRandomValues(new Uint8Array(16)), b => b.toString(16).padStart(2, "0")).join("");
}

function validFileText(value: unknown, maxBytes: number): value is string {
  return validUnicode(value) && value.length <= maxBytes && /\P{White_Space}/u.test(value) &&
    textEncoder.encode(value).length <= maxBytes;
}

export function validFileName(name: unknown): name is string {
  return validFileText(name, 255) &&
    !/[. ]$/.test(name) && !/^(con|prn|aux|nul|com[1-9]|lpt[1-9])(\.|$)/i.test(name) &&
    !/[\\/:\x00-\x1f\x7f-\x9f]/.test(name);
}

function truncateUtf8(value: string, maxBytes: number): string {
  if (maxBytes <= 0) return "";
  if (textEncoder.encode(value).length <= maxBytes) return value;
  let out = "";
  let used = 0;
  for (const ch of value) {
    const len = textEncoder.encode(ch).length;
    if (used + len > maxBytes) break;
    out += ch;
    used += len;
  }
  return out;
}

export function collisionFileName(name: string, n: number): string {
  if (n <= 0) return name;
  const suffix = " (" + n + ")";
  const suffixBytes = textEncoder.encode(suffix).length;
  const dot = name.lastIndexOf(".");
  const stem = dot > 0 ? name.slice(0, dot) : name;
  const ext = dot > 0 ? name.slice(dot) : "";
  const extBytes = textEncoder.encode(ext).length;
  if (extBytes + suffixBytes < 255) {
    const keptStem = truncateUtf8(stem, 255 - suffixBytes - extBytes);
    const candidate = (keptStem ? keptStem + suffix : "(" + n + ")") + ext;
    if (validFileName(candidate)) return candidate;
  }
  const fallback = truncateUtf8(name, 255 - suffixBytes) + suffix;
  if (validFileName(fallback)) return fallback;
  return "(" + n + ")";
}

function validId(id: unknown): id is string {
  return validFileText(id, 256);
}

function byteCount(n: unknown): n is number {
  return typeof n === "number" && Number.isSafeInteger(n) && n >= 0;
}

interface TransferTask {
  slot: string;
  start(): void;
  cancel(): void;
}

// The queue belongs to a connection, including all its channels. Never open a
// source or create a stream until both the peer and a local slot are available.
class FileQueue {
  active = new Set<string>();
  waiting: TransferTask[] = [];
  receivers = new Map<string, (keepSaved: boolean) => void>();
  inbound = new Set<string>();
  running = new Set<AbortController>();

  schedule(slot: string, signal: AbortSignal | undefined, run: (signal: AbortSignal) => Promise<FileReceipt>) {
    return new Promise<FileReceipt>((resolve, reject) => {
      if (signal?.aborted) return reject(cancelled());
      if (this.waiting.length >= 64) return reject(fileError("QUEUE_FULL", "File queue is full"));
      const controller = new AbortController();
      const task: TransferTask = {
        slot,
        start: () => {
          this.active.add(slot);
          this.running.add(controller);
          run(controller.signal).then(resolve, reject).finally(() => {
            signal?.removeEventListener("abort", task.cancel);
            this.running.delete(controller);
            this.active.delete(slot);
            this.drain();
          });
        },
        cancel: () => {
          controller.abort();
          const index = this.waiting.indexOf(task);
          if (index >= 0) {
            this.waiting.splice(index, 1);
            signal?.removeEventListener("abort", task.cancel);
            reject(cancelled());
          }
        },
      };
      this.waiting.push(task);
      signal?.addEventListener("abort", task.cancel, { once: true });
      this.drain();
    });
  }

  drain() {
    while (this.active.size < 4) {
      const next = this.waiting.findIndex(t => !this.active.has(t.slot));
      if (next < 0) break;
      this.waiting.splice(next, 1)[0].start();
    }
  }

  stop(keepSaved = false) {
    for (const task of [...this.waiting]) task.cancel();
    for (const c of this.running) c.abort();
    for (const reset of this.receivers.values()) reset(keepSaved);
  }
}

const fileQueues = new WeakMap<Endpoint, FileQueue>();
export function stopFileTransfers(endpoint: Endpoint, keepSaved = false) {
  fileQueues.get(endpoint)?.stop(keepSaved);
}

const PROGRESS_THROTTLE_MS = 60;

function validateSendOptions(options: FileSendOptions = {}): { id: string; options: FileSendOptions } {
  const id = options.id ?? fileId();
  const meta = fileMetadata(options.meta);
  if (
    !validId(id) ||
    (options.name !== undefined && !validFileName(options.name)) ||
    (options.mime !== undefined && !validUnicode(options.mime)) ||
    (options.timeoutMs !== undefined && (!byteCount(options.timeoutMs) || !options.timeoutMs)) ||
    (options.maxBytesPerSec !== undefined && !byteCount(options.maxBytesPerSec))
  ) {
    throw invalidFile("Invalid file ID, name, MIME type, timeout or rate limit");
  }
  return { id, options: { ...options, meta } };
}

export class FileChannel<S, D> {
  private readonly wire: FileWire;
  private readonly queue: FileQueue;
  private readonly endpoint: Endpoint;
  private readonly platform: FilePlatform<S, D>;
  private readonly rawChannel: string;
  private readonly channel: string;

  constructor(endpoint: Endpoint, name: string, platform: FilePlatform<S, D>) {
    this.endpoint = endpoint;
    this.platform = platform;
    if (!name.trim() || name.startsWith(filePrefix)) throw invalidFile("Invalid file channel");
    this.rawChannel = name;
    this.channel = filePrefix + name;
    this.wire = endpoint.channel(this.channel);
    this.queue = fileQueues.get(endpoint) ?? new FileQueue();
    fileQueues.set(endpoint, this.queue);
  }

  async broadcast(source: S, options: FileSendOptions = {}): Promise<FileResult[]> {
    const { id, options: validated } = validateSendOptions(options);
    const ids = this.endpoint.peers.filter(p => p.transports.length).map(p => p.peer_id);
    if (this.endpoint.peerId) ids.unshift(Target.PC);
    const others = ids.filter(peer => peer !== (this.endpoint.peerId ?? Target.PC));
    return others.length ? this.send(others, source, { ...validated, id }) : [];
  }

  send(to: string, source: S, options?: FileSendOptions): Promise<FileReceipt>;
  send(to: readonly string[], source: S, options?: FileSendOptions): Promise<FileResult[]>;
  send(to: TargetInput, source: S, options?: FileSendOptions): Promise<FileReceipt | FileResult[]>;
  async send(to: TargetInput, source: S, options: FileSendOptions = {}): Promise<FileReceipt | FileResult[]> {
    validateTarget(to);
    const peers = [...new Set(typeof to === "string" ? [to] : to)];
    for (const peer of peers) {
      validateTarget(peer, true);
      if (peer === (this.endpoint.peerId ?? Target.PC)) throw invalidFile("Cannot send a file to yourself");
    }
    const { id, options: validated } = validateSendOptions(options);
    options = validated;
    const one = (peerId: string) => {
      const target = new AbortController();
      const combined = options.signal ? AbortSignal.any([target.signal, options.signal]) : target.signal;
      let cancellable = true;
      const cancel = () => { if (cancellable) target.abort(); };
      let startedAt = 0;
      let lastStage: FileProgress["stage"] | null = null;
      let lastEmitAt = 0;
      let lastBytes = -1;
      let emittedFirstChunk = false;
      const transportGroup = () => {
        if (peerId === Target.PC) {
          const active = this.endpoint.connection?.active;
          if (active === "adb" || active === "aoa" || active === "usbmux") return "usb";
          if (active === "relay") return "relay";
          return active || "lan";
        }
        const peer = this.endpoint.peers.find(p => p.peer_id === peerId);
        const t = peer?.active_transport;
        if (t === "adb" || t === "aoa" || t === "usbmux") return "usb";
        if (t === "lan") return "lan";
        return t || "single";
      };
      const progress = (stage: FileProgress["stage"], bytes: number, totalBytes: number | null) => {
        cancellable = stage === "queued" || stage === "sending";
        const now = Date.now();
        if (stage === "sending" && startedAt === 0) startedAt = now;
        if (!options.onProgress) {
          lastStage = stage;
          return;
        }
        const stageChanged = stage !== lastStage;
        const firstChunk = stage === "sending" && bytes > 0 && !emittedFirstChunk;
        const completed = stage === "saved" || stage === "confirming" ||
          (totalBytes !== null && bytes >= totalBytes && bytes !== lastBytes);
        if (!stageChanged && !firstChunk && !completed && now - lastEmitAt < PROGRESS_THROTTLE_MS) {
          return;
        }
        lastStage = stage;
        lastEmitAt = now;
        lastBytes = bytes;
        if (firstChunk) emittedFirstChunk = true;
        const grp = transportGroup();
        const elapsedSec = startedAt > 0 ? Math.max(0.001, (now - startedAt) / 1000) : 0.001;
        const bps = bytes > 0 ? Math.round(bytes / elapsedSec) : 0;
        const byPath: Record<string, PathTransferStats> = bytes > 0 ? { [grp]: { bytes, bytesPerSec: bps } } : {};
        const segments: FileSegment[] = bytes > 0 ? [{ start: 0, end: bytes, transport: grp, state: "done" }] : [];
        invokeListener("onProgress", options.onProgress, {
          peerId, stage, bytes, totalBytes, resumedBytes: 0, byPath, segments, cancel,
        });
      };
      progress("queued", 0, null);
      const size = this.platform.sizeHint?.(source);
      const small = this.endpoint.concurrentSmallFiles === true && byteCount(size) && size <= smallFileLimit;
      return this.queue.schedule(JSON.stringify([peerId, small]), combined, async signal => {
        if (typeof source === "string" && this.endpoint.canSendFileNative?.() && this.endpoint.sendFileNative) {
          let sawNativeProgress = false;
          try {
            return await this.endpoint.sendFileNative(
              {
                dst: peerId,
                ch: this.rawChannel,
                path: source,
                id,
                name: options.name,
                mime: options.mime,
                meta: options.meta,
                timeoutMs: options.timeoutMs,
                maxBytesPerSec: options.maxBytesPerSec,
              },
              nativeProgress => {
                sawNativeProgress = true;
                cancellable = nativeProgress.stage === "queued" || nativeProgress.stage === "sending";
                if (nativeProgress.stage === "queued" && lastStage === "queued") return;
                lastStage = nativeProgress.stage;
                if (!options.onProgress) return;
                invokeListener("onProgress", options.onProgress, {
                  ...nativeProgress,
                  cancel: () => {
                    if (!cancellable) return;
                    target.abort();
                    nativeProgress.cancel();
                  },
                });
              },
              signal,
            );
          } catch (error) {
            if (
              !sawNativeProgress &&
              !signal.aborted &&
              error instanceof ConnektError &&
              (error.code === "INVALID_REQUEST" || error.code === "FORBIDDEN") &&
              (this.endpoint.canSendFileNative?.() === false ||
                error.message === "[FORBIDDEN] Remote control client cannot use file_send")
            ) {
              return this.transfer(peerId, id, source, options, signal, progress);
            }
            throw error;
          }
        }
        return this.transfer(peerId, id, source, options, signal, progress);
      }).finally(() => { cancellable = false; });
    };
    if (typeof to === "string") return one(to);
    const results = await Promise.all(peers.slice(0, 68).map(async (peerId): Promise<FileResult> => {
      try {
        return { peerId, status: "saved", receipt: await one(peerId) };
      } catch (cause) {
        const error = cause instanceof ConnektError ? cause : fileError("FILE_ERROR", String(cause));
        const status = error.code === "REJECTED" ? "rejected" : error.code === "CANCELLED" ? "cancelled" :
          error.code === "CONFIRMATION_UNKNOWN" ? "unconfirmed" : "failed";
        return { peerId, status, error };
      }
    }));
    for (const peerId of peers.slice(68)) {
      results.push({ peerId, status: "failed", error: fileError("QUEUE_FULL", "File queue is full") });
    }
    return results;
  }

  private async transfer(peer: string, id: string, input: S, options: FileSendOptions, signal: AbortSignal,
    progress: (stage: FileProgress["stage"], bytes: number, total: number) => void): Promise<FileReceipt> {
    const source = await this.platform.source(input);
    const name = options.name ?? source.name;
    if (!validFileName(name) || !byteCount(source.size)) throw invalidFile("Use a safe file name and size");
    const attempt = fileId();
    const timeout = options.timeoutMs ?? idleLimit;
    let offered = false;
    const request = async (op: string, fields = {}, ms = timeout) => {
      const body = JSON.stringify({ op, id, attempt, ...fields });
      if (textEncoder.encode(body).length > maxFileRequestBytes) throw invalidFile("File request exceeds 16 KiB");
      if (op === "offer") offered = true;
      const response = await this.wire.requestTo(peer, body, ms);
      return response.json<Record<string, unknown>>();
    };
    let stream: FileWriter | undefined;
    let chunks: AsyncIterator<Uint8Array> | undefined;
    let commitStarted = false;
    let sent = 0, written = 0;
    let lastProgress = Date.now();
    // Detach the listener on every completion. An unresolved shared abort
    // promise in a race per chunk would retain the entire transfer history.
    const wait = async <T>(promise: Promise<T>): Promise<T> => {
      const ms = Math.max(1, timeout - (Date.now() - lastProgress));
      const interrupted = Promise.withResolvers<never>();
      const abort = () => interrupted.reject(cancelled());
      const timer = setTimeout(() => interrupted.reject(fileError("TIMEOUT", "File transfer stalled")), ms);
      signal.addEventListener("abort", abort, { once: true });
      if (signal.aborted) abort();
      try { return await Promise.race([promise, interrupted.promise]); }
      finally {
        clearTimeout(timer);
        signal.removeEventListener("abort", abort);
      }
    };
    const failure = (reply: Record<string, unknown>) => {
      if (reply.status === "rejected") throw fileError("REJECTED", String(reply.reason ?? "File rejected"));
      if (reply.status === "failed" || reply.status === "cancelled") {
        if (typeof reply.reason === "string" && storageCodes.has(reply.reason)) {
          throw fileError(reply.reason, reply.reason);
        }
        throw fileError(reply.reason === "QUEUE_FULL" ? "QUEUE_FULL" : reply.status === "cancelled" ? "CANCELLED" : "FILE_ERROR",
          String(reply.reason ?? "File transfer failed"));
      }
    };
    try {
      if (signal.aborted) throw cancelled();
      let reply;
      const queueDeadline = Date.now() + timeout * 10;
      do {
        lastProgress = Date.now();
        const remaining = queueDeadline - lastProgress;
        if (remaining <= 0) throw fileError("TIMEOUT", "Receiver file queue did not admit the offer");
        reply = await wait(request("offer", { name, size: source.size,
          ...(this.endpoint.concurrentSmallFiles && source.size <= smallFileLimit ? { small_file_slot_v1: true } : {}),
          mime: options.mime ?? source.mime ?? null, meta: options.meta }, Math.min(timeout, remaining)));
        if (reply.status === "queued") await wait(fileDelay(Math.min(100, timeout / 2, Math.max(0, queueDeadline - Date.now()))));
      } while (reply.status === "queued");
      failure(reply);
      if (reply.status !== "accepted" || !byteCount(reply.window) || !reply.window) throw invalidFile("Invalid file offer reply");
      const window = Math.min(fileWindow, reply.window);
      let budget = window;
      if (signal.aborted) throw cancelled();
      const hash = this.platform.hash();
      stream = this.wire.openStream(peer, { file: "1", id, attempt });
      const transferStartedAt = Date.now();
      lastProgress = transferStartedAt;
      progress("sending", 0, source.size);
      const rateLimit = options.maxBytesPerSec ?? 0;
      chunks = source.chunks()[Symbol.asyncIterator]();
      const blockLimit = rateLimit > 0 ? Math.max(1, Math.min(DEFAULT_STREAM_CHUNK_SIZE, Math.floor(rateLimit / 4))) : DEFAULT_STREAM_CHUNK_SIZE;
      while (true) {
        const next = await wait(chunks.next());
        if (next.done) break;
        const chunk = next.value;
        if (sent + chunk.length > source.size) throw invalidFile("Source size changed");
        let offset = 0;
        while (offset < chunk.length) {
          if (signal.aborted) throw cancelled();
          if (sent - written >= budget) {
            const started = Date.now();
            const state = await wait(request("progress"));
            failure(state);
            if (state.status !== "receiving" || !byteCount(state.bytes) || state.bytes > sent) {
              throw invalidFile("Invalid write progress");
            }
            if (state.bytes <= written) {
              if (Date.now() - lastProgress >= timeout) throw fileError("TIMEOUT", "Receiver stopped writing");
              await wait(fileDelay(10));
            } else {
              written = state.bytes;
              lastProgress = Date.now();
              budget = lastProgress - started > 80
                ? Math.max(Math.min(window, DEFAULT_STREAM_CHUNK_SIZE), Math.floor(budget / 2))
                : Math.min(window, budget + DEFAULT_STREAM_CHUNK_SIZE);
            }
            continue;
          }
          const block = chunk.subarray(offset, offset + Math.min(blockLimit, budget - sent + written));
          if (rateLimit > 0) {
            const due = transferStartedAt + ((sent + block.length) / rateLimit) * 1000;
            while (Date.now() < due) {
              await wait(fileDelay(Math.min(250, timeout / 2, due - Date.now())));
              lastProgress = Date.now();
            }
          }
          await wait(stream.write(block));
          lastProgress = Date.now();
          hash.update(block);
          sent += block.length;
          offset += block.length;
          progress("sending", sent, source.size);
        }
      }
      if (sent !== source.size) throw invalidFile("Source size changed");
      stream.close();
      const sha256 = hash.digest();
      progress("confirming", sent, sent);
      if (signal.aborted) throw cancelled();
      lastProgress = Date.now();
      commitStarted = true;
      let pollDelay = 1;
      while (Date.now() - lastProgress < timeout) {
        let result;
        try {
          result = await wait(request("commit", { size: sent, sha256 }, Math.min(timeout, 3000)));
        } catch (error) {
          if (signal.aborted || !(error instanceof ConnektError) || error.code !== "TIMEOUT") throw error;
          continue;
        }
        failure(result);
        if (result.status === "saved" && result.id === id && result.size === sent &&
            result.sha256 === sha256 && validFileName(result.name)) {
          progress("saved", sent, sent);
          return { id, name: result.name, size: sent, sha256 };
        }
        if (result.status !== "receiving") break;
        if (byteCount(result.bytes) && result.bytes > written && result.bytes <= sent) {
          written = result.bytes;
          lastProgress = Date.now();
        }
        await wait(fileDelay(pollDelay));
        pollDelay = Math.min(20, pollDelay * 2);
      }
      throw fileError("CONFIRMATION_UNKNOWN", "Missing or invalid file receipt");
    } catch (error) {
      // A platform read may still be in progress. Let it close without holding the peer slot.
      void chunks?.return?.().catch(() => {});
      if (commitStarted && (signal.aborted || !(error instanceof ConnektError &&
          (storageCodes.has(error.code) ||
            ["FILE_ERROR", "REJECTED", "CANCELLED", "QUEUE_FULL", "STREAM_CANCELLED", "STREAM_REJECTED"].includes(error.code))))) {
        throw fileError("CONFIRMATION_UNKNOWN", "Save unconfirmed for " + id);
      }
      // A failed write can close the stream before our next file progress check.
      if (!commitStarted && stream && !signal.aborted && error instanceof ConnektError && error.code === "STREAM_CANCELLED") {
        const state = await wait(request("progress", {}, Math.min(timeout, 2000))).catch(() => undefined);
        if (state?.status === "failed" && typeof state.reason === "string" && storageCodes.has(state.reason)) {
          error = fileError(state.reason, state.reason);
        }
      }
      try { stream?.abort(); } catch { /* disconnected */ }
      if (offered && !commitStarted) void request("cancel", {}, 2000).catch(() => {});
      if (signal.aborted) throw cancelled();
      throw error;
    }
  }

  receive(handler: FileHandler<D>): Subscription {
    if (this.queue.receivers.has(this.channel)) throw invalidFile("A file receiver is already registered");
    const inbox = new FileInbox(this.platform, this.queue, handler, this.endpoint.concurrentSmallFiles === true);
    this.queue.receivers.set(this.channel, keepSaved => inbox.reset(keepSaved));
    let chunks: Subscription | undefined;
    let commands: Subscription;
    try {
      chunks = this.wire.onStream(stream => inbox.read(stream));
      commands = this.wire.onRequest(async req => {
        if (req.text.length > maxFileRequestBytes || textEncoder.encode(req.text).length > maxFileRequestBytes) {
          return JSON.stringify({ status: "failed", reason: "File request too large" });
        }
        try { return JSON.stringify(await inbox.command(req.src, JSON.parse(req.text))); }
        catch { return JSON.stringify({ status: "failed", reason: "Invalid file request" }); }
      });
    } catch (error) {
      this.queue.receivers.delete(this.channel);
      try { chunks?.cancel(); } catch { /* keep the original registration error */ }
      throw error;
    }
    let closed = false;
    return { cancel: () => {
      if (closed) return;
      closed = true;
      this.queue.receivers.delete(this.channel);
      try { commands.cancel(); }
      finally {
        try { chunks.cancel(); }
        finally { inbox.reset(); }
      }
    } };
  }
}

interface FileState {
  src: string;
  slot: string;
  id: string;
  size: number | null;
  limit: number;
  written: number;
  granted: number;
  startedAt: number;
  lastProgressStage?: FileProgress["stage"];
  lastProgressEmitAt: number;
  lastProgressBytes: number;
  emittedFirstChunk: boolean;
  onProgress?: (event: FileProgress) => void;
  sink?: Sink;
  stream?: FileReaderStream;
  digest?: string;
  committing?: ReturnType<typeof Promise.withResolvers<object>>;
  timer?: ReturnType<typeof setTimeout>;
  decision: ReturnType<typeof Promise.withResolvers<object>>;
  receipt: ReturnType<typeof Promise.withResolvers<FileReceipt>>;
}

class FileInbox<S, D> {
  private readonly active = new Map<string, FileState>();
  private readonly completed = new Map<string, {
    src: string; result: Record<string, unknown>; expires: number; cleanup?: Promise<void>;
  }>();
  private readonly platform: FilePlatform<S, D>;
  private readonly queue: FileQueue;
  private readonly handler: FileHandler<D>;

  private readonly concurrentSmallFiles: boolean;

  constructor(platform: FilePlatform<S, D>, queue: FileQueue, handler: FileHandler<D>, concurrentSmallFiles: boolean) {
    this.concurrentSmallFiles = concurrentSmallFiles;
    this.platform = platform;
    this.queue = queue;
    this.handler = handler;
  }

  private remember(key: string, src: string, result: Record<string, unknown>, cleanup?: Promise<void>) {
    if (this.completed.size >= 128) this.completed.delete(this.completed.keys().next().value!);
    this.completed.set(key, { src, result, expires: Date.now() + 120_000, cleanup });
  }

  private release(key: string, state: FileState) {
    clearTimeout(state.timer);
    this.active.delete(key);
    this.queue.inbound.delete(state.slot);
  }

  private async fail(key: string, state: FileState, reason: string, status = "failed") {
    if (this.active.get(key) !== state) return;
    // A stuck close may complete later, but must not pin a receive slot.
    // Once commit began no error can safely assert that nothing was saved.
    if (state.committing) {
      status = "unknown";
      state.committing.resolve({ status });
    }
    this.release(key, state);
    const result = { status, reason };
    const cleanup = state.sink?.abort().catch(() => {});
    // A custom destination can stall even while aborting. Release the slot
    // immediately and bound the wait for cleanup of a known failure.
    let timer: ReturnType<typeof setTimeout> | undefined;
    const waitForCleanup = cleanup && !state.committing ? Promise.race([
      cleanup,
      new Promise<void>(resolve => { timer = setTimeout(resolve, idleLimit); }),
    ]) : undefined;
    this.remember(key, state.src, result, waitForCleanup);
    try { state.stream?.cancel(reason); } catch { /* disconnected */ }
    await waitForCleanup;
    clearTimeout(timer);
    state.decision.resolve(result);
    state.receipt.reject(fileError(status === "unknown" ? "CONFIRMATION_UNKNOWN" :
      status === "cancelled" ? "CANCELLED" : storageCodes.has(reason) ? reason : "FILE_ERROR", reason));
  }

  reset(keepSaved = false) {
    for (const [key, state] of this.active) {
      if (keepSaved && state.committing) continue;
      void this.fail(key, state, "Receiver closed", "cancelled");
    }
    for (const [key, entry] of this.completed) {
      if (!keepSaved || entry.result.status !== "saved" || entry.expires <= Date.now()) this.completed.delete(key);
    }
  }

  private refresh(key: string, state: FileState) {
    clearTimeout(state.timer);
    state.timer = setTimeout(() => this.fail(key, state, "File transfer stalled"), idleLimit);
    (state.timer as unknown as { unref?: () => void }).unref?.();
  }

  async command(src: string, msg: Record<string, unknown>): Promise<object> {
    const { id, attempt, op, size, name, mime } = msg;
    if (!validId(id) || !validId(attempt)) throw invalidFile("Invalid file identities");
    const key = JSON.stringify([src, id, attempt]);
    const cached = this.completed.get(key);
    if (cached && cached.expires > Date.now()) {
      // The writer may need the failure reason as soon as the stream closes.
      if (op !== "progress") await cached.cleanup;
      if (cached.result.status === "saved" && op === "commit" &&
        (size !== cached.result.size || msg.sha256 !== cached.result.sha256)) {
        return { status: "failed", reason: "Conflicting receipt" };
      }
      return cached.result;
    }
    const state = this.active.get(key);
    if (op === "offer") {
      let meta;
      try { meta = fileMetadata(msg.meta); }
      catch { return { status: "rejected", reason: "Invalid file metadata" }; }
      if (state) return state.decision.promise;
      for (const item of this.completed.values()) {
        if (item.expires > Date.now() && item.result.status === "saved" && item.src === src && item.result.id === id) {
          return { status: "rejected", reason: "File ID already saved" };
        }
      }
      if (!validFileName(name) || (size != null && !byteCount(size)) || (mime != null && !validUnicode(mime))) {
        return { status: "rejected", reason: "Invalid file metadata" };
      }
      const small = this.concurrentSmallFiles && msg.small_file_slot_v1 === true && byteCount(size) && size <= smallFileLimit;
      const slot = JSON.stringify([src, small]);
      if (this.queue.inbound.has(slot) || this.queue.inbound.size >= 4 ||
          [...this.active.values()].some(item => item.src === src && item.id === id)) return { status: "queued" };
      const pending: FileState = {
        src, slot, id, size: size ?? null, written: 0, granted: fileWindow, limit: Number.MAX_SAFE_INTEGER,
        startedAt: Date.now(), lastProgressEmitAt: 0, lastProgressBytes: -1, emittedFirstChunk: false,
        decision: Promise.withResolvers<object>(), receipt: Promise.withResolvers<FileReceipt>(),
      };
      // The application may reject an offer without awaiting saveTo().
      void pending.receipt.promise.catch(() => {});
      this.queue.inbound.add(slot);
      this.active.set(key, pending);
      this.refresh(key, pending);
      let decided = false;
      const reject = (reason = "File declined") => {
        if (decided) return;
        decided = true;
        this.fail(key, pending, reason, "rejected");
      };
      const file: IncomingFile<D> = {
        id, src, size: pending.size, name, mime: mime ?? null, meta,
        reject,
        saveTo: (destination, options = {}) => {
          if (decided || this.active.get(key) !== pending) throw invalidFile("This offer is no longer open");
          const localName = options.name ?? name;
          const limit = options.maxBytes ?? Number.MAX_SAFE_INTEGER;
          if (!validFileName(localName) || !byteCount(limit) || (size != null && size > limit)) {
            reject("Invalid local name or file too large");
            return pending.receipt.promise;
          }
          decided = true;
          pending.limit = limit;
          pending.onProgress = options.onProgress;
          void this.platform.sink(destination, localName, options.name !== undefined).then(async sink => {
            if (this.active.get(key) !== pending) { await sink.abort(); return; }
            pending.sink = sink;
            pending.startedAt = Date.now();
            this.refresh(key, pending);
            this.emitProgress(key, pending, "sending");
            pending.decision.resolve({ status: "accepted", window: fileWindow });
          }).catch(error => this.fail(key, pending, storageReason(error, "Cannot open destination")));
          return pending.receipt.promise;
        },
      };
      void Promise.resolve().then(() => this.handler(file)).then(() => reject(), () => {
        this.fail(key, pending, "File handler failed");
      });
      return pending.decision.promise;
    }
    if (!state) return { status: "unknown" };
    if (op === "cancel") {
      if (state.committing) return state.committing.promise;
      await this.fail(key, state, "Sender cancelled", "cancelled");
      return { status: "cancelled" };
    }
    if (op === "progress" || (op === "commit" && !state.digest)) {
      state.granted = state.written + fileWindow;
      return { status: "receiving", bytes: state.written };
    }
    if (op !== "commit" || !state.sink || !state.digest || size !== state.written ||
        state.digest !== msg.sha256 || (state.size !== null && state.size !== state.written)) {
      if (!state.committing) await this.fail(key, state, "File length or SHA-256 mismatch");
      return { status: "failed", reason: "File length or SHA-256 mismatch" };
    }
    if (state.committing) return state.committing.promise;
    const sha256 = state.digest;
    const pending = state.committing = Promise.withResolvers<object>();
    this.emitProgress(key, state, "confirming");
    this.refresh(key, state);
    void state.sink.commit().then(savedName => {
      if (this.active.get(key) !== state) return;
      const receipt = { id, size: state.written, sha256, name: savedName };
      const result = { status: "saved", ...receipt };
      this.release(key, state);
      this.remember(key, state.src, result);
      this.emitProgress(key, state, "saved");
      state.receipt.resolve(receipt);
      pending.resolve(result);
    }, async error => {
      state.committing = undefined;
      const reason = storageReason(error, "Failed to save file");
      await this.fail(key, state, reason);
      pending.resolve({ status: "failed", reason });
    });
    return pending.promise;
  }

  private emitProgress(key: string, state: FileState, stage: FileProgress["stage"]) {
    if (!state.onProgress) return;
    const now = Date.now();
    const stageChanged = stage !== state.lastProgressStage;
    const firstChunk = stage === "sending" && state.written > 0 && !state.emittedFirstChunk;
    const completed = stage === "saved" || stage === "confirming" ||
      (state.size !== null && state.written >= state.size && state.written !== state.lastProgressBytes);
    if (!stageChanged && !firstChunk && !completed && now - state.lastProgressEmitAt < PROGRESS_THROTTLE_MS) {
      return;
    }
    state.lastProgressStage = stage;
    state.lastProgressEmitAt = now;
    state.lastProgressBytes = state.written;
    if (firstChunk) state.emittedFirstChunk = true;
    const elapsedSec = Math.max(0.001, (now - state.startedAt) / 1000);
    const bps = state.written > 0 ? Math.round(state.written / elapsedSec) : 0;
    const grp = state.stream?.meta?._mp_group || "single";
    const byPath: Record<string, PathTransferStats> = state.written > 0
      ? { [grp]: { bytes: state.written, bytesPerSec: bps } }
      : {};
    const segments: FileSegment[] = state.written > 0
      ? [{ start: 0, end: state.written, transport: grp, state: "done" }]
      : [];
    invokeListener("onProgress", state.onProgress, {
      peerId: state.src,
      stage,
      bytes: state.written,
      totalBytes: state.size,
      resumedBytes: 0,
      byPath,
      segments,
      cancel: () => {
        if (state.committing || (stage !== "queued" && stage !== "sending")) return;
        void this.fail(key, state, "Receiver cancelled", "cancelled");
      },
    });
  }

  async read(stream: FileReaderStream) {
    const key = JSON.stringify([stream.src, stream.meta.id, stream.meta.attempt]);
    const state = this.active.get(key);
    if (!state?.sink || state.stream || stream.meta.file !== "1") return stream.reject("Unknown file attempt");
    state.stream = stream;
    try {
      const hash = this.platform.hash();
      for await (const chunk of stream) {
        if (this.active.get(key) !== state) return;
        const next = state.written + chunk.size;
        if (next > state.granted || next > state.limit || next > (state.size ?? Infinity) || chunk.size > DEFAULT_STREAM_CHUNK_SIZE) {
          throw invalidFile("File exceeds declared size");
        }
        await state.sink.write(chunk.bytes);
        if (this.active.get(key) !== state) return;
        hash.update(chunk.bytes);
        state.written = next;
        this.emitProgress(key, state, "sending");
        this.refresh(key, state);
      }
      state.digest = hash.digest();
    } catch (error) {
      this.fail(key, state, storageReason(error, "File interrupted or write failed"));
    }
  }
}
