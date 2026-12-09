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

export declare const Target: {
  readonly PC: "pc";
  readonly ALL: "*";
};

export type TargetInput = string | readonly string[];
export declare function validateTarget(to: TargetInput, single?: boolean): void;

export type StreamMeta = Record<string, string>;

export declare const DEFAULT_STREAM_CHUNK_SIZE: number;
export declare const textEncoder: InstanceType<typeof TextEncoder>;
export declare const textDecoder: InstanceType<typeof TextDecoder>;

export declare function bytesToBase64(bytes: Uint8Array): string;
export declare function base64ToBytes(b64: string): Uint8Array;

export declare class Payload {
  readonly bytes: Uint8Array;
  readonly encoding: PayloadEncoding;
  constructor(bytes: Uint8Array, encoding?: PayloadEncoding, text?: string);
  get text(): string;
  get size(): number;
  get isEmpty(): boolean;
  json<T = unknown>(): T;
  static isPayload(value: unknown): value is Payload;
  static of(input: string | Uint8Array | Payload): Payload;
  static json(value: unknown): Payload;
  static readonly EMPTY: Payload;
}

export type PayloadInput = string | Uint8Array | Payload;

export declare function toRawBytes(input: PayloadInput): Uint8Array;
/** @internal */
export declare abstract class StreamWriter {
  readonly streamId: number;
  readonly channel: string;
  constructor(streamId: number, channel: string);
  protected abstract canSend(bytes: number, chunks: number): boolean;
  protected abstract sendChunk(chunk: Uint8Array): void;
  protected abstract finish(ok: boolean, reason?: string): void;
  protected enqueue<T>(operation: () => Promise<T>): Promise<T>;
  protected nextChunkSize(limit: number): number;
  protected writeBytes(bytes: Uint8Array): Promise<void>;
  get isClosed(): boolean;
  _onRemoteClose(code: ErrorCode, message: string): void;
  write(data: PayloadInput): Promise<void>;
  tryWrite(data: PayloadInput): boolean;
  close(): void;
  abort(reason?: string): void;
}

/** @internal */
export declare class StreamReader implements AsyncIterable<Payload> {
  readonly streamId: number;
  readonly src: string;
  readonly channel: string;
  readonly meta: StreamMeta;
  constructor(
    terminate: (code: ErrorCode, reason: string) => void,
    streamId: number, src: string, channel: string, meta: StreamMeta,
    maxBufferedBytes?: number, maxBufferedChunks?: number,
  );
  get isFinished(): boolean;
  _pushChunk(bytes: Uint8Array): void;
  _pushClose(ok: boolean, errCode?: string, errMsg?: string): void;
  reject(reason?: string): void;
  cancel(reason?: string): void;
  [Symbol.asyncIterator](): AsyncIterator<Payload>;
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

/** @internal */
export declare function normalizePathInfo(raw: Record<string, unknown>): PathInfo;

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

/** @internal */
export declare function invokeListener<T>(context: string, listener: (arg: T) => unknown, arg: T): void;

export declare class ConnektError extends Error {
  readonly code: ErrorCode;
  constructor(code: ErrorCode, message: string);
}
