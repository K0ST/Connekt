/**
 * Zero-dependency `CK v1` binary wire protocol codec (`docs/protocol.md`).
 *
 * Frame layout (19-byte big-endian fixed header + UTF-8 JSON header + raw binary payload):
 * - [0..2]   magic:       "CK" (0x43, 0x4B)
 * - [2]      version:     1
 * - [3]      frame_type:  u8
 * - [4]      flags:       u8 (0x01 = FLAG_IS_ERROR)
 * - [5..9]   req_id:      u32 BE
 * - [9..13]  stream_id:   u32 BE
 * - [13..15] header_len:  u16 BE
 * - [15..19] payload_len: u32 BE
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
export const DEFAULT_MAX_PAYLOAD_LEN = 16 * 1024 * 1024;
export const FLAG_IS_ERROR = 0x01;

export const FrameType = {
  HELLO: 0x01,
  HELLO_ACK: 0x02,
  PING: 0x03,
  PONG: 0x04,
  PEER_LIST: 0x05,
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
  header: Uint8Array;
  payload: Uint8Array;
}

export interface HelloHeader {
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
}

export interface HelloAckHeader {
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

export function makeFrame(opts: {
  frameType: FrameTypeValue;
  flags?: number;
  reqId?: number;
  streamId?: number;
  headerObj?: unknown;
  payload?: Uint8Array;
}): Frame {
  const header =
    opts.headerObj !== undefined ? textEncoder.encode(JSON.stringify(opts.headerObj)) : EMPTY_BYTES;
  return {
    version: PROTOCOL_VERSION,
    frameType: opts.frameType,
    flags: opts.flags ?? 0,
    reqId: opts.reqId ?? 0,
    streamId: opts.streamId ?? 0,
    header,
    payload: opts.payload ?? EMPTY_BYTES,
  };
}

export function encodeFrame(frame: Frame, maxPayloadLen = DEFAULT_MAX_PAYLOAD_LEN): Uint8Array {
  if (frame.header.byteLength > 0xffff) {
    throw new ConnektError("INVALID_REQUEST", `header length ${frame.header.byteLength} exceeds 65535`);
  }
  if (frame.payload.byteLength > maxPayloadLen) {
    throw new ConnektError(
      "INVALID_REQUEST",
      `payload length ${frame.payload.byteLength} exceeds limit ${maxPayloadLen}`,
    );
  }
  const totalLen = FIXED_HEADER_LEN + frame.header.byteLength + frame.payload.byteLength;
  const out = new Uint8Array(totalLen);
  const view = new DataView(out.buffer, out.byteOffset, out.byteLength);

  out[0] = MAGIC_0;
  out[1] = MAGIC_1;
  out[2] = frame.version;
  out[3] = frame.frameType;
  out[4] = frame.flags;
  view.setUint32(5, frame.reqId >>> 0, false);
  view.setUint32(9, frame.streamId >>> 0, false);
  view.setUint16(13, frame.header.byteLength, false);
  view.setUint32(15, frame.payload.byteLength >>> 0, false);

  if (frame.header.byteLength > 0) {
    out.set(frame.header, FIXED_HEADER_LEN);
  }
  if (frame.payload.byteLength > 0) {
    out.set(frame.payload, FIXED_HEADER_LEN + frame.header.byteLength);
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
  const expectedLen = FIXED_HEADER_LEN + headerLen + payloadLen;
  if (raw.byteLength !== expectedLen) {
    throw new ConnektError(
      "INVALID_REQUEST",
      `frame length mismatch: got ${raw.byteLength}, expected ${expectedLen}`,
    );
  }
  const headerEnd = FIXED_HEADER_LEN + headerLen;
  return {
    version,
    frameType: rawType as FrameTypeValue,
    flags,
    reqId,
    streamId,
    header: raw.subarray(FIXED_HEADER_LEN, headerEnd),
    payload: raw.subarray(headerEnd, expectedLen),
  };
}

export function parseFrameHeader<T>(frame: Frame): T {
  if (frame.header.byteLength === 0) {
    throw new ConnektError("INVALID_REQUEST", "missing JSON header");
  }
  return JSON.parse(textDecoder.decode(frame.header)) as T;
}

export function isFrameError(frame: Frame): boolean {
  return (frame.flags & FLAG_IS_ERROR) !== 0;
}
