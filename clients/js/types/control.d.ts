import type { FileHandler, FileProgress, FileReceipt, FileResult, FileSendOptions, NativeFileSendArgs } from "./files.js";
export type { FileHandler, FileProgress, FileReceipt, FileResult, FileSaveOptions, FileSendOptions, IncomingFile, NativeFileSendArgs } from "./files.js";
import {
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
} from "./common.js";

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
  baseUrl?: string;
  appId?: string;
  defaultTimeoutMs?: number;
  token?: string;
}

export declare class OutboundStream {
  readonly streamId: number;
  readonly channel: string;
  private constructor();
  get isClosed(): boolean;
  write(data: PayloadInput): Promise<void>;
  /** False means no chunks were sent. A failed send aborts the stream and throws STREAM_CANCELLED. */
  tryWrite(data: PayloadInput): boolean;
  close(): void;
  abort(reason?: string): void;
}

export declare class InboundStream implements AsyncIterable<Payload> {
  readonly streamId: number;
  readonly src: string;
  readonly channel: string;
  readonly meta: StreamMeta;
  private constructor();
  get isFinished(): boolean;
  reject(reason?: string): void;
  cancel(reason?: string): void;
  [Symbol.asyncIterator](): AsyncIterator<Payload>;
}

export declare class ConnektChannel {
  readonly name: string;
  private constructor();
  sendTo(to: TargetInput, data: PayloadInput): Promise<number>;
  broadcast(data: PayloadInput): Promise<number>;
  requestTo(to: string, data?: PayloadInput, timeoutMs?: number): Promise<Payload>;
  sendFileTo(to: string, source: string, options?: FileSendOptions): Promise<FileReceipt>;
  sendFileTo(to: readonly string[], source: string, options?: FileSendOptions): Promise<FileResult[]>;
  sendFileTo(to: TargetInput, source: string, options?: FileSendOptions): Promise<FileReceipt | FileResult[]>;
  broadcastFile(source: string, options?: FileSendOptions): Promise<FileResult[]>;
  onFile(handler: FileHandler<string>): Subscription;
  openStream(to: TargetInput, meta?: StreamMeta): OutboundStream;
  onMessage(listener: (msg: IncomingMessage) => void): Subscription;
  waitForRegistration(kind: "request" | "stream" | "file", timeoutMs?: number): Promise<void>;
  onRequest(handler: (req: IncomingRequest) => PayloadInput | Promise<PayloadInput>): Subscription;
  onStream(handler: (stream: InboundStream) => void | Promise<void>): Subscription;
}

export declare class HubControl {
  constructor(options?: HubControlOptions);
  get peers(): PeerInfo[];
  channel(name: string): ConnektChannel;
  connect(timeoutMs?: number): Promise<void>;
  close(): void;
  health(): Promise<HealthInfo>;
  listAndroidUsbDevices(): Promise<AndroidUsbDevice[]>;
  listPairedClients(): Promise<string[]>;
  forgetClient(id: string): Promise<boolean>;
  createPairingCode(options?: PairingCodeOptions): Promise<PairingCode>;
  onPairingRequest(listener: (request: IncomingPairingRequest) => void | Promise<void>): Subscription;
  connectAndroidUsb(id: string): Promise<"adb" | "aoa">;
  refreshPeers(): Promise<PeerInfo[]>;
  onPeersChanged(listener: (peers: PeerInfo[]) => void): Subscription;
  onAnyMessage(listener: (msg: IncomingMessage) => void): Subscription;
  subscribeFilter(channels?: string[], peers?: string[]): void;
  /** @internal */
  canSendFileNative(): boolean;
  /** @internal */
  sendFileNative(
    args: NativeFileSendArgs,
    onProgress?: (progress: FileProgress) => void,
    signal?: AbortSignal,
  ): Promise<FileReceipt>;
}
