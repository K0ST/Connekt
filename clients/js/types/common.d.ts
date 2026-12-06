export type PayloadEncoding = "utf8" | "base64";

export type TransportKind = "adb" | "usbmux" | "lan" | "relay" | (string & {});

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
  | (string & {});

export declare const Target: {
  readonly PC: "pc";
  readonly ALL: "*";
};

export type TargetInput = string | readonly string[];
export declare function validateTarget(to: TargetInput, single?: boolean): void;

export type StreamMeta = Record<string, string>;

export declare const DEFAULT_STREAM_CHUNK_SIZE: number;
export declare const textEncoder: TextEncoder;
export declare const textDecoder: TextDecoder;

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
export declare function sendStreamBatch(
  bytes: Uint8Array,
  stream: { readonly isClosed: boolean; abort(reason: string): void },
  send: (chunk: Uint8Array) => void,
): boolean;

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

export interface Subscription {
  cancel(): void;
}

export declare class ConnektError extends Error {
  readonly code: ErrorCode;
  constructor(code: ErrorCode, message: string);
}
