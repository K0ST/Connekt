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

export interface HealthInfo {
  status: string;
  version: string;
  web_ui?: boolean;
  uptime_ms: number;
  app_id?: string;
  online_peers: number;
  reconnecting_peers?: number;
  transports: {
    adb: { enabled: boolean; reverse_port: number };
    usbmux?: { enabled: boolean; port_range: [number, number] };
    lan_ws: { enabled: boolean; listen: string; lan_urls?: string[] };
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

export interface ConnektClientOptions {
  baseUrl?: string;
  appId?: string;
  defaultTimeoutMs?: number;
  token?: string;
}

export declare class OutboundStream {
  readonly streamId: number;
  readonly channel: string;
  constructor(client: ConnektClient, streamId: number, channel: string);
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
  constructor(
    client: ConnektClient,
    streamId: number,
    src: string,
    channel: string,
    meta: StreamMeta,
    maxBufferedBytes?: number,
    maxBufferedChunks?: number,
  );
  get isFinished(): boolean;
  reject(reason?: string): void;
  cancel(reason?: string): void;
  [Symbol.asyncIterator](): AsyncIterator<Payload>;
}

export declare class ConnektChannel {
  readonly name: string;
  constructor(client: ConnektClient, name: string);
  sendTo(to: TargetInput, data: PayloadInput): Promise<number>;
  broadcast(data: PayloadInput): Promise<number>;
  requestTo(to: string, data?: PayloadInput, timeoutMs?: number): Promise<Payload>;
  openStream(to: TargetInput, meta?: StreamMeta): OutboundStream;
  onMessage(listener: (msg: IncomingMessage) => void): Subscription;
  onRequest(handler: (req: IncomingRequest) => PayloadInput | Promise<PayloadInput>): Subscription;
  onStream(handler: (stream: InboundStream) => void | Promise<void>): Subscription;
}

export declare class ConnektClient {
  constructor(options?: ConnektClientOptions);
  static connect(options?: ConnektClientOptions): Promise<ConnektClient>;
  get peers(): PeerInfo[];
  channel(name: string): ConnektChannel;
  connect(timeoutMs?: number): Promise<void>;
  close(): void;
  health(): Promise<HealthInfo>;
  refreshPeers(): Promise<PeerInfo[]>;
  onPeersChanged(listener: (peers: PeerInfo[]) => void): Subscription;
  onAnyMessage(listener: (msg: IncomingMessage) => void): Subscription;
  subscribeFilter(channels?: string[], peers?: string[]): void;
}
