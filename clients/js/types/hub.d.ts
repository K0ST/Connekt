import type { FileSendOptions, FileReceipt } from "./files.js";
export type { FileHandler, FileProgress, FileReceipt, FileResult, FileSaveOptions, FileSegment, FileSegmentState, FileSendOptions, IncomingFile, PathTransferStats } from "./files.js";
import type { ConnektChannel, HealthInfo, OutboundStream, Payload, PayloadInput, StreamMeta, Subscription } from "./control.js";

export {
  ConnektError, DEFAULT_STREAM_CHUNK_SIZE, Payload, Target, type ConnektChannel,
  type ErrorCode, type HealthInfo, type InboundStream, type IncomingMessage,
  type IncomingPairingRequest, type IncomingRequest, type OutboundStream,
  type PairingCode, type PairingCodeOptions, type PayloadEncoding, type PayloadInput,
  type StreamMeta, type Subscription, type TargetInput, type TransportKind,
} from "./control.js";

import type { ConnectionInfo, PathInfo } from "./common.js";
export type { ConnectionInfo, PathInfo };

export type { AndroidUsbDevice } from "./control.js";

export type TransportPath = "usb" | "lan";
export type PairingMode = "required" | "optional";
export type PairingMethod = "usb" | "code" | "approval";

export interface UsbAccessoryIdentity {
  manufacturer?: string;
  model?: string;
  description?: string;
}

export interface AndroidUsbConfig {
  mode?: "auto" | "adb" | "aoa";
  accessory?: UsbAccessoryIdentity;
}

export interface PairingConfig {
  /** "required" (default) requires pairing for LAN clients; "optional" also allows unpaired LAN clients. */
  mode?: PairingMode;
  /** Allowed pairing bootstrap methods. Defaults to ["usb", "code", "approval"] when USB is enabled, else ["code", "approval"]. */
  methods?: readonly PairingMethod[];
  /** Override where this Hub keeps its private pairing records. Defaults to a directory derived from appId. */
  dir?: string;
}

export interface ConnektHubAdvancedOptions {
  startupTimeoutMs?: number;
  adbReversePort?: number;
  usbmuxPortRange?: readonly [number, number];
  lanDiscoveryPort?: number;
  enableUdpDiscovery?: boolean;
  enableBonjour?: boolean;
  binaryPath?: string;
}

export interface ConnektHubOptions {
  appId?: string;
  /** Allowed transport paths in priority order. Defaults to ["usb", "lan"] (USB preferred). */
  transports?: readonly TransportPath[];
  /** LAN pairing policy, allowed methods, and optional storage directory. */
  pairing?: PairingConfig;
  /** Android USB mode and optional AOA accessory identity. */
  androidUsb?: AndroidUsbConfig;
  /** Default RPC request timeout in milliseconds (default 5000). */
  requestTimeoutMs?: number;
  /** Low-level transport and runtime overrides. */
  advanced?: ConnektHubAdvancedOptions;
}

export interface ClientFilter {
  id?: string;
  packageName?: string;
  deviceId?: string;
  timeoutMs?: number;
}

/** A channel addressed to one connected Client. */
export interface ClientChannel {
  send(data: PayloadInput): Promise<number>;
  request(data?: PayloadInput, timeoutMs?: number): Promise<Payload>;
  sendFile(source: string, options?: FileSendOptions): Promise<FileReceipt>;
  openStream(meta?: StreamMeta): OutboundStream;
}

/** A specific Client connected to this Hub. */
export declare class ConnectedClient {
  readonly id: string;
  readonly deviceId: string;
  readonly packageName: string;
  readonly appName: string;
  readonly platform: string;
  readonly model: string;
  get connection(): ConnectionInfo;
  private constructor();
  channel(name: string): ClientChannel;
}

export declare class ConnektHub {
  private constructor();
  static create(options?: ConnektHubOptions): Promise<ConnektHub>;
  /** WebSocket address for Clients running on this computer. */
  get url(): string;
  get lanUrls(): string[];
  /** Encrypted LAN WebSocket URLs for paired Clients. */
  get pairedLanUrls(): readonly string[];
  get clients(): ConnectedClient[];
  channel(name: string): ConnektChannel;
  health(): Promise<HealthInfo>;
  listPairedClients(): Promise<string[]>;
  forgetClient(id: string): Promise<boolean>;
  createPairingCode(options?: import("./control.js").PairingCodeOptions): Promise<import("./control.js").PairingCode>;
  onPairingRequest(listener: (request: import("./control.js").IncomingPairingRequest) => void | Promise<void>): Subscription;
  listAndroidUsbDevices(): Promise<import("./control.js").AndroidUsbDevice[]>;
  connectAndroidUsb(id: string): Promise<"adb" | "aoa">;
  onClientConnected(listener: (client: ConnectedClient) => void): Subscription;
  onClientDisconnected(listener: (client: ConnectedClient) => void): Subscription;
  /** Wait up to 30 seconds by default. Use a filter if multiple Clients match. */
  waitForClient(filter?: ClientFilter): Promise<ConnectedClient>;
  close(): Promise<void>;
}
