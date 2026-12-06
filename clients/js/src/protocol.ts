/**
 * Zero-dependency `CK v1` binary wire protocol codec (`docs/protocol.md`).
 *
 * Frame layout (19-byte big-endian fixed header + optional 8-byte seq + UTF-8 JSON header + raw binary payload):
 * - [0..2]   magic:       "CK" (0x43, 0x4B)
 * - [2]      version:     1
 * - [3]      frame_type:  u8
 * - [4]      flags:       u8 (0x01 = FLAG_IS_ERROR, 0x02 = FLAG_HAS_SEQ)
 * - [5..9]   req_id:      u32 BE
 * - [9..13]  stream_id:   u32 BE
 * - [13..15] header_len:  u16 BE
 * - [15..19] payload_len: u32 BE
 * - [19..27] seq:         u64 BE (present only when FLAG_HAS_SEQ is set)
 */

import {
  ConnektError,
  textDecoder,
  textEncoder,
  type ErrorCode,
  type PeerInfo,
  type StreamMeta,
  type TransportKind,
} from "./common.ts";

export const MAGIC_0 = 0x43; // 'C'
export const MAGIC_1 = 0x4b; // 'K'
export const PROTOCOL_VERSION = 1;
export const FIXED_HEADER_LEN = 19;
export const SEQ_FIELD_LEN = 8;
export const DEFAULT_MAX_PAYLOAD_LEN = 16 * 1024 * 1024;
export const FLAG_IS_ERROR = 0x01;
export const FLAG_HAS_SEQ = 0x02;

const MAX_U64 = 0xffffffffffffffffn;

export const FrameType = {
  HELLO: 0x01,
  HELLO_ACK: 0x02,
  PING: 0x03,
  PONG: 0x04,
  PEER_LIST: 0x05,
  ACK: 0x06,
  DATA: 0x10,
  REQ: 0x11,
  RESP: 0x12,
  STREAM_OPEN: 0x20,
  STREAM_CHUNK: 0x21,
  STREAM_CLOSE: 0x22,
} as const;

export type FrameTypeValue = (typeof FrameType)[keyof typeof FrameType];

const VALID_FRAME_TYPES = new Set<number>(Object.values(FrameType));

const EMPTY_BYTES = new Uint8Array(0);

export interface Frame {
  version: number;
  frameType: FrameTypeValue;
  flags: number;
  reqId: number;
  streamId: number;
  seq?: bigint;
  header: Uint8Array;
  payload: Uint8Array;
}

export interface HelloHeader {
  app_id?: string;
  peer_id: string;
  device_id: string;
  package_name: string;
  app_name: string;
  process_name: string;
  pid: number;
  platform: string;
  model: string;
  manufacturer: string;
  os_version: string;
  transport: TransportKind;
  sdk_version: string;
  caps?: string[];
}

export interface HelloAckHeader {
  app_id?: string;
  hub_id: string;
  hub_version: string;
  accepted_peer_id: string;
  heartbeat_interval_ms: number;
  lan_urls?: string[];
}

export interface PeerListHeader {
  peers: PeerInfo[];
}

export interface RouteHeader {
  src?: string;
  dst?: string;
  dsts?: string[];
  ch?: string;
  meta?: StreamMeta;
  err_code?: ErrorCode;
  err_msg?: string;
}

function validateSeq(seq: bigint | undefined): void {
  if (seq !== undefined && (seq < 0n || seq > MAX_U64)) {
    throw new ConnektError("INVALID_REQUEST", `sequence number out of u64 range: ${seq}`);
  }
}

export function makeFrame(opts: {
  frameType: FrameTypeValue;
  flags?: number;
  reqId?: number;
  streamId?: number;
  seq?: bigint;
  headerObj?: unknown;
  payload?: Uint8Array;
}): Frame {
  validateSeq(opts.seq);
  const header =
    opts.headerObj !== undefined ? textEncoder.encode(JSON.stringify(opts.headerObj)) : EMPTY_BYTES;
  let flags = opts.flags ?? 0;
  if (opts.seq !== undefined && opts.seq > 0n) {
    flags |= FLAG_HAS_SEQ;
  }
  const hasSeq = (flags & FLAG_HAS_SEQ) !== 0;
  const frame: Frame = {
    version: PROTOCOL_VERSION,
    frameType: opts.frameType,
    flags,
    reqId: opts.reqId ?? 0,
    streamId: opts.streamId ?? 0,
    header,
    payload: opts.payload ?? EMPTY_BYTES,
  };
  if (hasSeq) {
    frame.seq = opts.seq ?? 0n;
  }
  return frame;
}

export function encodeFrame(frame: Frame, maxPayloadLen = DEFAULT_MAX_PAYLOAD_LEN): Uint8Array {
  validateSeq(frame.seq);
  if (frame.header.byteLength > 0xffff) {
    throw new ConnektError("INVALID_REQUEST", `header length ${frame.header.byteLength} exceeds 65535`);
  }
  if (frame.payload.byteLength > maxPayloadLen) {
    throw new ConnektError(
      "INVALID_REQUEST",
      `payload length ${frame.payload.byteLength} exceeds limit ${maxPayloadLen}`,
    );
  }
  const hasSeq = (frame.flags & FLAG_HAS_SEQ) !== 0 || (frame.seq !== undefined && frame.seq > 0n);
  const wireFlags = hasSeq ? frame.flags | FLAG_HAS_SEQ : frame.flags;
  const seqExtra = hasSeq ? SEQ_FIELD_LEN : 0;
  const totalLen = FIXED_HEADER_LEN + seqExtra + frame.header.byteLength + frame.payload.byteLength;
  const out = new Uint8Array(totalLen);
  const view = new DataView(out.buffer, out.byteOffset, out.byteLength);

  out[0] = MAGIC_0;
  out[1] = MAGIC_1;
  out[2] = frame.version;
  out[3] = frame.frameType;
  out[4] = wireFlags;
  view.setUint32(5, frame.reqId >>> 0, false);
  view.setUint32(9, frame.streamId >>> 0, false);
  view.setUint16(13, frame.header.byteLength, false);
  view.setUint32(15, frame.payload.byteLength >>> 0, false);

  if (hasSeq) {
    view.setBigUint64(FIXED_HEADER_LEN, frame.seq ?? 0n, false);
  }
  const headerStart = FIXED_HEADER_LEN + seqExtra;
  if (frame.header.byteLength > 0) {
    out.set(frame.header, headerStart);
  }
  if (frame.payload.byteLength > 0) {
    out.set(frame.payload, headerStart + frame.header.byteLength);
  }
  return out;
}

export function decodeFrame(raw: Uint8Array, maxPayloadLen = DEFAULT_MAX_PAYLOAD_LEN): Frame {
  if (raw.byteLength < FIXED_HEADER_LEN) {
    throw new ConnektError(
      "INVALID_REQUEST",
      `frame too short: ${raw.byteLength} < ${FIXED_HEADER_LEN}`,
    );
  }
  if (raw[0] !== MAGIC_0 || raw[1] !== MAGIC_1) {
    throw new ConnektError("INVALID_REQUEST", `invalid frame magic: 0x${raw[0].toString(16)} 0x${raw[1].toString(16)}`);
  }
  const version = raw[2];
  if (version !== PROTOCOL_VERSION) {
    throw new ConnektError("INVALID_REQUEST", `unsupported protocol version: ${version}`);
  }
  const rawType = raw[3];
  if (!VALID_FRAME_TYPES.has(rawType)) {
    throw new ConnektError("INVALID_REQUEST", `unknown frame type: 0x${rawType.toString(16)}`);
  }
  const flags = raw[4];
  const view = new DataView(raw.buffer, raw.byteOffset, raw.byteLength);
  const reqId = view.getUint32(5, false);
  const streamId = view.getUint32(9, false);
  const headerLen = view.getUint16(13, false);
  const payloadLen = view.getUint32(15, false);

  if (payloadLen > maxPayloadLen) {
    throw new ConnektError("INVALID_REQUEST", `payload length ${payloadLen} exceeds limit ${maxPayloadLen}`);
  }
  const hasSeq = (flags & FLAG_HAS_SEQ) !== 0;
  const seqExtra = hasSeq ? SEQ_FIELD_LEN : 0;
  const expectedLen = FIXED_HEADER_LEN + seqExtra + headerLen + payloadLen;
  if (raw.byteLength !== expectedLen) {
    throw new ConnektError(
      "INVALID_REQUEST",
      `frame length mismatch: got ${raw.byteLength}, expected ${expectedLen}`,
    );
  }
  const headerStart = FIXED_HEADER_LEN + seqExtra;
  const headerEnd = headerStart + headerLen;
  const frame: Frame = {
    version,
    frameType: rawType as FrameTypeValue,
    flags,
    reqId,
    streamId,
    header: raw.subarray(headerStart, headerEnd),
    payload: raw.subarray(headerEnd, expectedLen),
  };
  if (hasSeq) {
    frame.seq = view.getBigUint64(FIXED_HEADER_LEN, false);
  }
  return frame;
}

export function parseFrameHeader<T>(frame: Frame): T {
  if (frame.header.byteLength === 0) {
    throw new ConnektError("INVALID_REQUEST", "missing JSON header");
  }
  try {
    return JSON.parse(textDecoder.decode(frame.header)) as T;
  } catch (err) {
    const detail = err instanceof Error ? err.message : String(err);
    throw new ConnektError("INVALID_REQUEST", `invalid JSON header: ${detail}`);
  }
}

export function isFrameError(frame: Frame): boolean {
  return (frame.flags & FLAG_IS_ERROR) !== 0;
}

export function hasFrameSeq(frame: Frame): boolean {
  return (frame.flags & FLAG_HAS_SEQ) !== 0 || (frame.seq !== undefined && frame.seq > 0n);
}
