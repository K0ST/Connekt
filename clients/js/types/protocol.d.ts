import type { ErrorCode, PeerInfo, StreamMeta, TransportKind } from "./common.js";

export declare const MAGIC_0: number;
export declare const MAGIC_1: number;
export declare const PROTOCOL_VERSION: number;
export declare const FIXED_HEADER_LEN: number;
export declare const SEQ_FIELD_LEN: number;
export declare const DEFAULT_MAX_PAYLOAD_LEN: number;
export declare const FLAG_IS_ERROR: number;
export declare const FLAG_HAS_SEQ: number;

export declare const FrameType: {
  readonly HELLO: 0x01;
  readonly HELLO_ACK: 0x02;
  readonly PING: 0x03;
  readonly PONG: 0x04;
  readonly PEER_LIST: 0x05;
  readonly ACK: 0x06;
  readonly DATA: 0x10;
  readonly REQ: 0x11;
  readonly RESP: 0x12;
  readonly STREAM_OPEN: 0x20;
  readonly STREAM_CHUNK: 0x21;
  readonly STREAM_CLOSE: 0x22;
};

export type FrameTypeValue = (typeof FrameType)[keyof typeof FrameType];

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

export declare function makeFrame(opts: {
  frameType: FrameTypeValue;
  flags?: number;
  reqId?: number;
  streamId?: number;
  seq?: bigint;
  headerObj?: unknown;
  payload?: Uint8Array;
}): Frame;

export declare function encodeFrame(frame: Frame, maxPayloadLen?: number): Uint8Array;
export declare function decodeFrame(raw: Uint8Array, maxPayloadLen?: number): Frame;
export declare function parseFrameHeader<T>(frame: Frame): T;
export declare function isFrameError(frame: Frame): boolean;
export declare function hasFrameSeq(frame: Frame): boolean;
