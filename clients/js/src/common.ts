/**
 * Shared zero-dependency core primitives reused across `@connekt/client` (PC Control SDK)
 * and `@connekt/client/peer` (Browser / H5 Peer SDK).
 */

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
  if (typeof to === "string" && to.trim() && (!single || to !== Target.ALL)) return;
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

/** Send a batch after its capacity check. Once a send starts, a retry could duplicate data. */
export function sendStreamBatch(
  bytes: Uint8Array,
  stream: { readonly isClosed: boolean; abort(reason: string): void },
  send: (chunk: Uint8Array) => void,
): boolean {
  try {
    for (let offset = 0; offset < bytes.byteLength; offset += DEFAULT_STREAM_CHUNK_SIZE) {
      if (stream.isClosed) throw new Error("Stream closed mid-write");
      send(bytes.subarray(offset, offset + DEFAULT_STREAM_CHUNK_SIZE));
    }
    return true;
  } catch (err) {
    const reason = "Write interrupted. The stream may contain partial data";
    try {
      stream.abort(reason);
    } catch {
      // The same transport may also be unable to deliver the cancellation.
    }
    throw new ConnektError("STREAM_CANCELLED", `${reason}. ${err instanceof Error ? err.message : err}`);
  }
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

export interface Subscription {
  cancel(): void;
}

export class ConnektError extends Error {
  readonly code: ErrorCode;

  constructor(code: ErrorCode, message: string) {
    super(`[${code}] ${message}`);
    this.name = "ConnektError";
    this.code = code;
  }
}
