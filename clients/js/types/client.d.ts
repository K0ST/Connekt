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

export type ConnectionState =
  | { status: "disconnected" }
  | { status: "connecting" }
  | { status: "connected"; activeTransport: TransportKind; allTransports: TransportKind[] };

export interface IncomingMessage {
  src: string;
  dst: string;
  channel: string;
  payload: Payload;
  text: string;
  bytes: Uint8Array;
}

export interface IncomingRequest {
  reqId: number;
  src: string;
  channel: string;
  payload: Payload;
  text: string;
  bytes: Uint8Array;
}

export interface OutboundStream {
  readonly streamId: number;
  readonly channel: string;
  readonly isClosed: boolean;
  write(data: PayloadInput): Promise<void>;
  /** False means no chunks were sent. A failed send aborts the stream and throws STREAM_CANCELLED. */
  tryWrite(data: PayloadInput): boolean;
  writeFromBlob(blob: Blob, chunkSize?: number): Promise<number>;
  close(): void;
  abort(reason?: string): void;
}

export interface InboundStream extends AsyncIterable<Payload> {
  readonly streamId: number;
  readonly src: string;
  readonly channel: string;
  readonly meta: StreamMeta;
  readonly isFinished: boolean;
  readToBlob(mimeType?: string): Promise<Blob>;
  reject(reason?: string): void;
  cancel(reason?: string): void;
}

export type MessageListener = (msg: IncomingMessage) => void;
export type RequestHandler = (req: IncomingRequest) => PayloadInput | Promise<PayloadInput>;
export type StreamHandler = (stream: InboundStream) => void | Promise<void>;
export type StateListener = (state: ConnectionState) => void;
export type PeersListener = (peers: PeerInfo[]) => void;

export interface PeerTransportCallbacks {
  onFrame(bytes: Uint8Array): void;
  onClose(reason?: string): void;
}

export interface PeerTransportAdapter {
  readonly kind: TransportKind;
  readonly isOpen: boolean;
  connect(url: string, callbacks: PeerTransportCallbacks): Promise<void>;
  disconnect(): void;
  sendFrame(bytes: Uint8Array): void;
  canSend(): boolean;
  availableSendBytes?(): number;
}

export declare class BrowserWsAdapter implements PeerTransportAdapter {
  readonly kind: TransportKind;
  get isOpen(): boolean;
  connect(url: string, callbacks: PeerTransportCallbacks): Promise<void>;
  disconnect(): void;
  sendFrame(bytes: Uint8Array): void;
  canSend(): boolean;
  availableSendBytes(): number;
}

export interface ConnektClientOptions {
  appId?: string;
  url?: string;
  appName?: string;
  packageName?: string;
  /** Share a device ID and remember the Hub URL in localStorage. Each instance has its own peerId. */
  persistIdentity?: boolean;
  autoReconnect?: boolean;
  maxReconnectDelayMs?: number;
  handshakeTimeoutMs?: number;
  defaultRequestTimeoutMs?: number;
  transportAdapter?: PeerTransportAdapter;
  onProtocolError?: (err: ConnektError) => void;
}

export declare function resolveHubUrl(explicitUrl?: string, useCache?: boolean, appId?: string): string | null;

export declare class ConnektClientChannel {
  readonly name: string;
  constructor(name: string, clientProvider: () => ConnektClient);
  postTo(to: TargetInput, data: PayloadInput): boolean;
  sendTo(to: TargetInput, data: PayloadInput): Promise<void>;
  broadcast(data: PayloadInput): Promise<void>;
  requestTo(to: string, data?: PayloadInput, timeoutMs?: number): Promise<Payload>;
  /** Tries to send to the PC immediately. */
  post(data: PayloadInput): boolean;
  /** Sends to the PC. */
  send(data: PayloadInput): Promise<void>;
  /** Requests a reply from the PC. */
  request(data?: PayloadInput, timeoutMs?: number): Promise<Payload>;
  openStream(to?: TargetInput, meta?: StreamMeta): OutboundStream;
  onMessage(listener: MessageListener): Subscription;
  onRequest(handler: RequestHandler): Subscription;
  onStream(handler: StreamHandler): Subscription;
}

export declare class ConnektClient {
  readonly peerId: string;
  constructor(options?: ConnektClientOptions);
  static connect(options?: ConnektClientOptions): Promise<ConnektClient>;
  get isConnected(): boolean;
  get state(): ConnectionState;
  get peers(): PeerInfo[];
  /** Replacing a connection ends its streams and pending requests. Listeners stay registered. */
  connect(url?: string): Promise<void>;
  disconnect(): void;
  switchHub(url: string): Promise<void>;
  channel(name: string): ConnektClientChannel;
  onAnyMessage(listener: MessageListener): Subscription;
  onStateChanged(listener: StateListener): Subscription;
  onPeersChanged(listener: PeersListener): Subscription;
}

export declare const Connekt: {
  connect(options?: ConnektClientOptions): Promise<ConnektClient>;
  disconnect(): void;
  readonly peerId: string;
  readonly isConnected: boolean;
  readonly state: ConnectionState;
  readonly peers: PeerInfo[];
  switchHub(url: string): Promise<void>;
  channel(name: string): ConnektClientChannel;
  onAnyMessage(listener: MessageListener): Subscription;
  onStateChanged(listener: StateListener): Subscription;
  onPeersChanged(listener: PeersListener): Subscription;
};
