import type { FileSendOptions, FileReceipt } from "./files.ts";
export type {
  FileHandler,
  FileProgress,
  FileReceipt,
  FileResult,
  FileSaveOptions,
  FileSegment,
  FileSegmentState,
  FileSendOptions,
  IncomingFile,
  PathTransferStats,
} from "./files.ts";
import { ConnektError, invokeListener, type Payload, type PayloadInput, type PeerInfo, type StreamMeta, type Subscription } from "./common.ts";
import type { HubControl, OutboundStream } from "./control.ts";
import { spawnDaemon, type ManagedDaemon } from "./sidecar.ts";

export {
  ConnektError, DEFAULT_STREAM_CHUNK_SIZE, Payload, Target, type ConnektChannel,
  type ErrorCode, type HealthInfo, type InboundStream, type IncomingMessage,
  type IncomingPairingRequest, type IncomingRequest, type OutboundStream,
  type PairingCode, type PairingCodeOptions, type PayloadEncoding, type PayloadInput,
  type StreamMeta, type Subscription, type TargetInput, type TransportKind,
} from "./control.ts";

import { normalizePathInfo, type ConnectionInfo, type PathInfo } from "./common.ts";
export type { ConnectionInfo, PathInfo };

export type { AndroidUsbDevice } from "./control.ts";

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
  /** Maximum startup wait in milliseconds (180000 on macOS, 10000 elsewhere). */
  startupTimeoutMs?: number;
  /** Override ADB reverse port (derived from appId or 19527 when omitted). */
  adbReversePort?: number;
  /** Override iOS usbmux loopback port range [start, end]. */
  usbmuxPortRange?: readonly [number, number];
  /** Override UDP LAN discovery broadcast port (default 19528). */
  lanDiscoveryPort?: number;
  /** Enable UDP discovery beacons for LAN clients (default true). */
  enableUdpDiscovery?: boolean;
  /** Enable Bonjour/mDNS discovery advertising (default true). */
  enableBonjour?: boolean;
  /** Explicit path to the connekt-hub executable. */
  binaryPath?: string;
}

export interface ConnektHubOptions {
  /** Optional product ID. Only Clients with the same appId may connect. */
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

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

function validateTransports(transports: unknown): TransportPath[] | undefined {
  if (transports === undefined) return undefined;
  if (!Array.isArray(transports) || transports.length === 0) {
    throw new ConnektError("INVALID_REQUEST", "transports must list unique paths (usb or lan)");
  }
  const seen = new Set<string>();
  const out: TransportPath[] = [];
  for (const item of transports) {
    if ((item !== "usb" && item !== "lan") || seen.has(item)) {
      throw new ConnektError("INVALID_REQUEST", "transports must list unique paths (usb or lan)");
    }
    seen.add(item);
    out.push(item);
  }
  return out;
}

function validatePairing(
  pairing: unknown,
  allowUsb: boolean,
  allowLan: boolean,
): PairingConfig | undefined {
  if (pairing === undefined) return undefined;
  if (!allowLan) {
    throw new ConnektError("INVALID_REQUEST", "pairing requires 'lan' in transports");
  }
  if (!isPlainObject(pairing) || Object.keys(pairing).some(k => !["mode", "methods", "dir"].includes(k))) {
    throw new ConnektError("INVALID_REQUEST", "pairing supports only mode, methods, and dir");
  }
  const out: PairingConfig = {};
  if (pairing.mode !== undefined) {
    if (pairing.mode !== "required" && pairing.mode !== "optional") {
      throw new ConnektError("INVALID_REQUEST", "pairing.mode must be required or optional");
    }
    out.mode = pairing.mode;
  }
  if (pairing.methods !== undefined) {
    if (!Array.isArray(pairing.methods)) {
      throw new ConnektError("INVALID_REQUEST", "pairing.methods must be an array");
    }
    const seen = new Set<string>();
    const methods: PairingMethod[] = [];
    for (const m of pairing.methods) {
      if ((m !== "usb" && m !== "code" && m !== "approval") || seen.has(m)) {
        throw new ConnektError("INVALID_REQUEST", "pairing.methods must list unique values (usb, code, or approval)");
      }
      if (m === "usb" && !allowUsb) {
        throw new ConnektError("INVALID_REQUEST", "pairing.methods entry 'usb' requires 'usb' in transports");
      }
      seen.add(m);
      methods.push(m);
    }
    out.methods = methods;
  }
  if (pairing.dir !== undefined) {
    if (typeof pairing.dir !== "string" || !pairing.dir.trim()) {
      throw new ConnektError("INVALID_REQUEST", "pairing.dir must be a non-empty path");
    }
    out.dir = pairing.dir;
  }
  return out;
}

function validateAndroidUsb(androidUsb: unknown, allowUsb: boolean): AndroidUsbConfig | undefined {
  if (androidUsb === undefined) return undefined;
  if (!allowUsb) {
    throw new ConnektError("INVALID_REQUEST", "androidUsb requires 'usb' in transports");
  }
  if (!isPlainObject(androidUsb) || Object.keys(androidUsb).some(k => k !== "mode" && k !== "accessory")) {
    throw new ConnektError("INVALID_REQUEST", "Expected androidUsb with mode and optional accessory");
  }
  if (androidUsb.mode !== undefined && !["auto", "adb", "aoa"].includes(androidUsb.mode as string)) {
    throw new ConnektError("INVALID_REQUEST", "androidUsb.mode must be auto, adb, or aoa");
  }
  if (androidUsb.accessory !== undefined) {
    const acc = androidUsb.accessory;
    if (!isPlainObject(acc) || Object.keys(acc).some(k => !["manufacturer", "model", "description"].includes(k))) {
      throw new ConnektError("INVALID_REQUEST", "androidUsb.accessory supports manufacturer, model, and description");
    }
    for (const value of [acc.manufacturer, acc.model, acc.description]) {
      if (value !== undefined && (typeof value !== "string" || !value.trim() || value.includes("\0") || Buffer.byteLength(value) > 255)) {
        throw new ConnektError("INVALID_REQUEST", "Android USB accessory labels must be 1-255 UTF-8 bytes without NUL");
      }
    }
  }
  return androidUsb as AndroidUsbConfig;
}

function validateAdvanced(advanced: unknown): ConnektHubAdvancedOptions | undefined {
  if (advanced === undefined) return undefined;
  const allowed = [
    "startupTimeoutMs",
    "adbReversePort",
    "usbmuxPortRange",
    "lanDiscoveryPort",
    "enableUdpDiscovery",
    "enableBonjour",
    "binaryPath",
  ];
  if (!isPlainObject(advanced) || Object.keys(advanced).some(k => !allowed.includes(k))) {
    throw new ConnektError("INVALID_REQUEST", "Unknown property in advanced options");
  }
  if (advanced.usbmuxPortRange !== undefined) {
    const r = advanced.usbmuxPortRange;
    if (!Array.isArray(r) || r.length !== 2 || typeof r[0] !== "number" || typeof r[1] !== "number" ||
        !Number.isInteger(r[0]) || !Number.isInteger(r[1]) || r[0] < 1 || r[1] > 65535 || r[0] > r[1]) {
      throw new ConnektError("INVALID_REQUEST", "advanced.usbmuxPortRange must be [start, end] within 1..65535");
    }
  }
  return advanced as ConnektHubAdvancedOptions;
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
export class ConnectedClient {
  readonly id: string;
  readonly deviceId: string;
  readonly packageName: string;
  readonly appName: string;
  readonly platform: string;
  readonly model: string;
  readonly #control: HubControl;
  readonly #connections: ReadonlyMap<string, ConnectionInfo>;

  get connection(): ConnectionInfo {
    const info = this.#connections.get(this.id);
    return info
      ? {
          ...info,
          standby: [...info.standby],
          blocked: [...info.blocked],
          paths: info.paths.map(p => ({ ...p })),
        }
      : {
          status: "disconnected",
          active: null,
          standby: [],
          blocked: [],
          reason: "disconnected",
          paths: [],
        };
  }

  /** @internal */
  constructor(control: HubControl, info: PeerInfo, connections: ReadonlyMap<string, ConnectionInfo>) {
    this.#connections = connections;
    this.#control = control;
    this.id = info.peer_id;
    this.deviceId = info.device_id;
    this.packageName = info.package_name;
    this.appName = info.app_name;
    this.platform = info.platform;
    this.model = info.model;
  }

  channel(name: string): ClientChannel {
    const channel = this.#control.channel(name);
    return {
      send: (data: PayloadInput) => channel.sendTo(this.id, data),
      request: (data?: PayloadInput, timeoutMs?: number) => channel.requestTo(this.id, data, timeoutMs),
      sendFile: (source: string, options?: FileSendOptions): Promise<FileReceipt> => channel.sendFileTo(this.id, source, options),
      openStream: (meta?: StreamMeta) => channel.openStream(this.id, meta),
    };
  }
}

type ClientListener = (client: ConnectedClient) => void;

export class ConnektHub {
  readonly #daemon: ManagedDaemon;
  readonly #connected = new Set<ClientListener>();
  readonly #disconnected = new Set<ClientListener>();
  readonly #pending = new Set<() => void>();
  #clients = new Map<string, ConnectedClient>();
  readonly #connections = new Map<string, ConnectionInfo>();
  #closing?: Promise<void>;
  #closed = false;

  readonly #transports?: readonly TransportPath[];
  readonly #allowLan: boolean;
  readonly #pairingMethods: readonly PairingMethod[];

  private constructor(
    daemon: ManagedDaemon,
    transports: readonly TransportPath[] | undefined,
    allowLan: boolean,
    pairingMethods: readonly PairingMethod[],
  ) {
    this.#transports = transports;
    this.#allowLan = allowLan;
    this.#pairingMethods = pairingMethods;
    this.#daemon = daemon;
    this.#update(daemon.client.peers);
    daemon.client.onPeersChanged(peers => this.#update(peers));
    daemon.child.once("exit", () => this.#finish());
  }

  static async create(options: ConnektHubOptions = {}): Promise<ConnektHub> {
    const allowedTop = ["appId", "transports", "pairing", "androidUsb", "requestTimeoutMs", "advanced"];
    if (!isPlainObject(options) || Object.keys(options).some(k => !allowedTop.includes(k))) {
      throw new ConnektError("INVALID_REQUEST", "Unknown option passed to ConnektHub.create");
    }
    if (options.appId !== undefined && typeof options.appId !== "string") {
      throw new ConnektError("INVALID_REQUEST", "appId must be a string");
    }
    const transports = validateTransports(options.transports);
    const allowUsb = !transports || transports.includes("usb");
    const allowLan = !transports || transports.includes("lan");
    const pairing = validatePairing(options.pairing, allowUsb, allowLan);
    const androidUsb = validateAndroidUsb(options.androidUsb, allowUsb);
    const advanced = validateAdvanced(options.advanced);
    if (options.requestTimeoutMs !== undefined &&
        (typeof options.requestTimeoutMs !== "number" || !Number.isFinite(options.requestTimeoutMs) || options.requestTimeoutMs <= 0)) {
      throw new ConnektError("INVALID_REQUEST", "requestTimeoutMs must be a positive number");
    }
    const openLan = allowLan && pairing?.mode === "optional";
    const daemon = await spawnDaemon({
      appId: options.appId,
      transports,
      pairing,
      androidUsb,
      listen: openLan ? "0.0.0.0:0" : "127.0.0.1:0",
      requestTimeoutMs: options.requestTimeoutMs,
      startupTimeoutMs: advanced?.startupTimeoutMs,
      adbReversePort: advanced?.adbReversePort,
      usbmuxPortRange: advanced?.usbmuxPortRange,
      lanDiscoveryPort: advanced?.lanDiscoveryPort,
      enableUdpDiscovery: advanced?.enableUdpDiscovery,
      enableBonjour: advanced?.enableBonjour,
      binaryPath: advanced?.binaryPath,
    });
    const effectiveMethods: readonly PairingMethod[] = !allowLan
      ? []
      : (pairing?.methods ?? (allowUsb ? ["usb", "code", "approval"] : ["code", "approval"]));
    return new ConnektHub(daemon, transports, allowLan, effectiveMethods);
  }

  /** WebSocket address for Clients running on this computer. */
  get url(): string {
    if (!this.#daemon.ready.lan_ws_enabled) {
      throw new ConnektError("INVALID_REQUEST", "Web Clients require 'lan' in transports");
    }
    return this.#daemon.ready.device_ws_url;
  }
  get lanUrls(): string[] {
    return Array.isArray(this.#daemon.ready.lan_urls) ? [...this.#daemon.ready.lan_urls] : [];
  }
  /** Encrypted LAN WebSocket URLs for paired Clients. */
  get pairedLanUrls(): readonly string[] {
    return Array.isArray(this.#daemon.ready.paired_lan_urls) ? [...this.#daemon.ready.paired_lan_urls] : [];
  }
  get clients(): ConnectedClient[] { return [...this.#clients.values()]; }

  channel(name: string) { return this.#daemon.client.channel(name); }
  health() { return this.#daemon.client.health(); }
  listPairedClients() { return this.#daemon.client.listPairedClients(); }
  forgetClient(id: string) { return this.#daemon.client.forgetClient(id); }
  createPairingCode(options?: import("./control.ts").PairingCodeOptions) {
    if (!this.#allowLan || !this.#pairingMethods.includes("code")) {
      return Promise.reject(new ConnektError("INVALID_REQUEST", "pairing method 'code' is not enabled"));
    }
    return this.#daemon.client.createPairingCode(options);
  }
  onPairingRequest(listener: (request: import("./control.ts").IncomingPairingRequest) => void | Promise<void>): Subscription {
    if (!this.#allowLan || !this.#pairingMethods.includes("approval")) {
      throw new ConnektError("INVALID_REQUEST", "pairing method 'approval' is not enabled");
    }
    return this.#daemon.client.onPairingRequest(listener);
  }
  listAndroidUsbDevices() { return this.#daemon.client.listAndroidUsbDevices(); }
  connectAndroidUsb(id: string) { return this.#daemon.client.connectAndroidUsb(id); }

  onClientConnected(listener: ClientListener): Subscription {
    this.#connected.add(listener);
    return { cancel: () => this.#connected.delete(listener) };
  }

  onClientDisconnected(listener: ClientListener): Subscription {
    this.#disconnected.add(listener);
    return { cancel: () => this.#disconnected.delete(listener) };
  }

  /** Resolve immediately if exactly one matching Client is already online. */
  async waitForClient(filter: ClientFilter = {}): Promise<ConnectedClient> {
    if (this.#closed) throw new ConnektError("HUB_CLOSED", "The Hub is closed");
    const matches = (c: ConnectedClient) =>
      (filter.id === undefined || filter.id === c.id) &&
      (filter.packageName === undefined || filter.packageName === c.packageName) &&
      (filter.deviceId === undefined || filter.deviceId === c.deviceId);
    const existing = this.clients.filter(matches);
    if (existing.length > 1) {
      throw new ConnektError("INVALID_REQUEST", "Several Clients match. Specify id, deviceId or packageName.");
    }
    if (existing.length) return existing[0];
    return new Promise((resolve, reject) => {
      const cleanup = () => {
        clearTimeout(timer);
        subscription.cancel();
        this.#pending.delete(closed);
      };
      const closed = () => {
        cleanup();
        reject(new ConnektError("HUB_CLOSED", "The Hub closed while waiting for a Client"));
      };
      const subscription = this.onClientConnected(client => {
        if (matches(client)) {
          cleanup();
          resolve(client);
        }
      });
      const timer = setTimeout(() => {
        cleanup();
        const hint = this.#transports ? ". Check transports on both ends. USB requires a verified cable." : "";
        reject(new ConnektError("TIMEOUT", "Timed out waiting for a matching Client" + hint));
      }, filter.timeoutMs ?? 30_000);
      this.#pending.add(closed);
    });
  }

  #update(peers: PeerInfo[]) {
    if (this.#closed) return;
    const before = this.#clients;
    const next = new Map<string, ConnectedClient>();
    this.#connections.clear();
    for (const peer of peers) {
      const active = peer.transports.length ? peer.active_transport : null;
      const rawConn = peer.connection as (Omit<ConnectionInfo, "paths"> & { paths?: Record<string, unknown>[] }) | undefined;
      const paths: PathInfo[] = Array.isArray(rawConn?.paths)
        ? rawConn.paths.map(p => normalizePathInfo(p))
        : peer.transports.map(t => ({
            transport: t,
            group: t === "adb" || t === "aoa" || t === "usbmux" ? "usb" : t === "lan" ? "lan" : t === "relay" ? "relay" : "custom",
            healthy: Boolean(active),
            txBytesPerSec: 0,
            rxBytesPerSec: 0,
            queuedBytes: 0,
          }));
      this.#connections.set(peer.peer_id, rawConn ? {
        status: rawConn.status,
        active: rawConn.active,
        standby: [...rawConn.standby],
        blocked: [...rawConn.blocked],
        reason: rawConn.reason,
        paths,
      } : {
        status: active ? "connected" : "recovering", active,
        standby: peer.transports.filter(t => t !== active), blocked: [],
        reason: active ? "connected" : "all_links_lost",
        paths,
      });
      if (active) next.set(peer.peer_id, new ConnectedClient(this.#daemon.client, peer, this.#connections));
    }
    this.#clients = next;
    for (const [id, client] of before) {
      if (!next.has(id)) for (const fn of [...this.#disconnected]) invokeListener("onClientDisconnected", fn, client);
    }
    for (const [id, client] of next) {
      if (!before.has(id)) for (const fn of [...this.#connected]) invokeListener("onClientConnected", fn, client);
    }
  }

  #finish() {
    this.#closed = true;
    for (const reject of this.#pending) reject();
    this.#clients.clear();
    this.#connections.clear();
    this.#connected.clear();
    this.#disconnected.clear();
  }

  close(): Promise<void> {
    this.#finish();
    return this.#closing ??= this.#daemon.stop();
  }
}
