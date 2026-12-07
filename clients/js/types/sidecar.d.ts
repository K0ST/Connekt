import type { ChildProcess } from "node:child_process";
import type { HubControl } from "./control.js";

export interface SpawnDaemonOptions {
  /** Use this executable instead of looking for the npm Hub and then connekt-hub on PATH. */
  binaryPath?: string;
  listen?: string;
  appId?: string;
  noAdb?: boolean;
  noUsbmux?: boolean;
  noLanWs?: boolean;
  noUdpDiscovery?: boolean;
  noBonjour?: boolean;
  adbReversePort?: number;
  startupTimeoutMs?: number;
  defaultTimeoutMs?: number;
  token?: string;
}

export interface DaemonReadyInfo {
  event: "ready";
  version: string;
  web_ui?: boolean;
  addr: string;
  http_url: string;
  api_url: string;
  control_ws_url: string;
  device_ws_url: string;
  lan_urls?: string[];
  adb_enabled: boolean;
  usbmux_enabled?: boolean;
  lan_ws_enabled: boolean;
  lan_control?: boolean;
  bonjour_enabled?: boolean;
  auth_token?: string;
  app_id?: string;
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
