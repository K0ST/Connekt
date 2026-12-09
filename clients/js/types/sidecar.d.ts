import type { ChildProcess } from "node:child_process";
import type { HubControl } from "./control.js";
import type { AndroidUsbConfig, PairingConfig, TransportPath } from "./hub.js";

export interface SpawnDaemonOptions {
  transports?: readonly TransportPath[];
  pairing?: PairingConfig;
  androidUsb?: AndroidUsbConfig;
  /** Use this executable instead of looking for the npm Hub and then connekt-hub on PATH. */
  binaryPath?: string;
  listen?: string;
  appId?: string;
  adbReversePort?: number;
  usbmuxPortRange?: readonly [number, number];
  lanDiscoveryPort?: number;
  enableUdpDiscovery?: boolean;
  enableBonjour?: boolean;
  startupTimeoutMs?: number;
  requestTimeoutMs?: number;
  token?: string;
}

export interface DaemonReadyInfo {
  event: "ready";
  version: string;
  addr: string;
  http_url: string;
  api_url: string;
  control_ws_url: string;
  device_ws_url: string;
  lan_urls?: string[];
  paired_lan_enabled?: boolean;
  paired_lan_urls?: string[];
  pairing_mode?: "required" | "optional";
  adb_enabled: boolean;
  usbmux_enabled?: boolean;
  lan_ws_enabled: boolean;
  lan_control?: boolean;
  bonjour_enabled?: boolean;
  auth_token?: string;
  app_id?: string;
  local_file_publish_v1?: boolean;
  adb_reverse_port?: number;
  usbmux_port_range?: [number, number];
}

export declare class ManagedDaemon {
  readonly ready: DaemonReadyInfo;
  readonly client: HubControl;
  readonly child: ChildProcess;
  constructor(ready: DaemonReadyInfo, client: HubControl, child: ChildProcess);
  stop(): Promise<void>;
}

export declare function spawnDaemon(options?: SpawnDaemonOptions): Promise<ManagedDaemon>;
