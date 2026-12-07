import type { ConnektChannel, HealthInfo, OutboundStream, Payload, PayloadInput, StreamMeta, Subscription } from "./control.js";

export {
  ConnektError, DEFAULT_STREAM_CHUNK_SIZE, Payload, Target, type ConnektChannel,
  type ErrorCode, type HealthInfo, type InboundStream, type IncomingMessage, type IncomingRequest,
  type OutboundStream, type PayloadEncoding, type PayloadInput, type StreamMeta,
  type Subscription, type TargetInput, type TransportKind,
} from "./control.js";

export interface ConnektHubOptions {
  appId?: string;
  /** Enable Android and iOS USB connections. Defaults to true. */
  usb?: boolean;
  /** Allow Clients on the local network. Defaults to loopback only. */
  wifi?: boolean;
  defaultTimeoutMs?: number;
  startupTimeoutMs?: number;
}

export interface ClientFilter {
  id?: string;
  packageName?: string;
  deviceId?: string;
  timeoutMs?: number;
}

/** A specific Client connected to this Hub. */
export declare class ConnectedClient {
  readonly id: string;
  readonly deviceId: string;
  readonly packageName: string;
  readonly appName: string;
  readonly platform: string;
  readonly model: string;
  private constructor();
  channel(name: string): {
    send(data: PayloadInput): Promise<number>;
    request(data?: PayloadInput, timeoutMs?: number): Promise<Payload>;
    openStream(meta?: StreamMeta): OutboundStream;
  };
}

export declare class ConnektHub {
  private constructor();
  static create(options?: ConnektHubOptions): Promise<ConnektHub>;
  /** WebSocket address for Clients running on this computer. */
  get url(): string;
  get lanUrls(): string[];
  get clients(): ConnectedClient[];
  channel(name: string): ConnektChannel;
  health(): Promise<HealthInfo>;
  onClientConnected(listener: (client: ConnectedClient) => void): Subscription;
  onClientDisconnected(listener: (client: ConnectedClient) => void): Subscription;
  /** Wait up to 30 seconds by default. Use a filter if multiple Clients match. */
  waitForClient(filter?: ClientFilter): Promise<ConnectedClient>;
  close(): Promise<void>;
}
