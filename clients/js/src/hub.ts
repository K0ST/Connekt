import { ConnektError, invokeListener, type PayloadInput, type PeerInfo, type StreamMeta, type Subscription } from "./common.ts";
import type { HubControl } from "./control.ts";
import { spawnDaemon, type ManagedDaemon } from "./sidecar.ts";

export {
  ConnektError, DEFAULT_STREAM_CHUNK_SIZE, Payload, Target, type ConnektChannel,
  type ErrorCode, type HealthInfo, type InboundStream, type IncomingMessage, type IncomingRequest,
  type OutboundStream, type PayloadEncoding, type PayloadInput, type StreamMeta,
  type Subscription, type TargetInput, type TransportKind,
} from "./control.ts";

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
export class ConnectedClient {
  readonly id: string;
  readonly deviceId: string;
  readonly packageName: string;
  readonly appName: string;
  readonly platform: string;
  readonly model: string;
  readonly #control: HubControl;

  /** @internal */
  constructor(control: HubControl, info: PeerInfo) {
    this.#control = control;
    this.id = info.peer_id;
    this.deviceId = info.device_id;
    this.packageName = info.package_name;
    this.appName = info.app_name;
    this.platform = info.platform;
    this.model = info.model;
  }

  channel(name: string) {
    const channel = this.#control.channel(name);
    return {
      send: (data: PayloadInput) => channel.sendTo(this.id, data),
      request: (data?: PayloadInput, timeoutMs?: number) => channel.requestTo(this.id, data, timeoutMs),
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
  #closing?: Promise<void>;
  #closed = false;

  private constructor(daemon: ManagedDaemon) {
    this.#daemon = daemon;
    this.#update(daemon.client.peers);
    daemon.client.onPeersChanged(peers => this.#update(peers));
    daemon.child.once("exit", () => this.#finish());
  }

  static async create(options: ConnektHubOptions = {}): Promise<ConnektHub> {
    const daemon = await spawnDaemon({
      appId: options.appId,
      noAdb: options.usb === false,
      noUsbmux: options.usb === false,
      listen: options.wifi ? "0.0.0.0:0" : "127.0.0.1:0",
      defaultTimeoutMs: options.defaultTimeoutMs,
      startupTimeoutMs: options.startupTimeoutMs,
    });
    return new ConnektHub(daemon);
  }

  /** WebSocket address for Clients running on this computer. */
  get url(): string { return this.#daemon.ready.device_ws_url; }
  get lanUrls(): string[] { return [...(this.#daemon.ready.lan_urls ?? [])]; }
  get clients(): ConnectedClient[] { return [...this.#clients.values()]; }

  channel(name: string) { return this.#daemon.client.channel(name); }
  health() { return this.#daemon.client.health(); }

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
        reject(new ConnektError("TIMEOUT", "Timed out waiting for a matching Client"));
      }, filter.timeoutMs ?? 30_000);
      this.#pending.add(closed);
    });
  }

  #update(peers: PeerInfo[]) {
    if (this.#closed) return;
    const before = this.#clients;
    const next = new Map<string, ConnectedClient>();
    for (const peer of peers) {
      if (peer.transports.length) next.set(peer.peer_id, new ConnectedClient(this.#daemon.client, peer));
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
    this.#connected.clear();
    this.#disconnected.clear();
  }

  close(): Promise<void> {
    this.#finish();
    return this.#closing ??= this.#daemon.stop();
  }
}
