import { spawn, type ChildProcess } from "node:child_process";
import { createInterface } from "node:readline";
import {
  ConnektClient,
  ConnektError,
  InboundStream,
  OutboundStream,
  Payload,
  Target,
} from "./index.ts";

export { ConnektClient, ConnektError, InboundStream, OutboundStream, Payload, Target };

export interface SpawnDaemonOptions {
  /** Path to the `connekt-daemon` binary (defaults to `"connekt-daemon"` on PATH). */
  binaryPath?: string;
  /** Listen address. Defaults to `"127.0.0.1:0"` for zero port conflicts. */
  listen?: string;
  /** Disable ADB transport (useful in LAN-only or unit-test setups). */
  noAdb?: boolean;
  /** Disable iOS usbmuxd USB transport. */
  noUsbmux?: boolean;
  /** Disable LAN WebSocket `/ws` endpoint. */
  noLanWs?: boolean;
  /** Disable UDP broadcast discovery beacons. */
  noUdpDiscovery?: boolean;
  /** Disable Bonjour/mDNS discovery advertising. */
  noBonjour?: boolean;
  /** Override device reverse port (default 19527). */
  adbReversePort?: number;
  /** Startup readiness timeout in milliseconds (default 10000). */
  startupTimeoutMs?: number;
}

export interface DaemonReadyInfo {
  event: "ready";
  version: string;
  addr: string;
  http_url: string;
  api_url: string;
  control_ws_url: string;
  device_ws_url: string;
  adb_enabled: boolean;
  usbmux_enabled?: boolean;
  lan_ws_enabled: boolean;
  bonjour_enabled?: boolean;
}

/** Managed Sidecar handle wrapping an `connekt-daemon` child process and connected client. */
export class ManagedDaemon {
  readonly ready: DaemonReadyInfo;
  readonly client: ConnektClient;
  readonly child: ChildProcess;

  constructor(ready: DaemonReadyInfo, client: ConnektClient, child: ChildProcess) {
    this.ready = ready;
    this.client = client;
    this.child = child;
  }

  /** Closes the client WebSocket and terminates the Sidecar daemon cleanly. */
  async stop(): Promise<void> {
    this.client.close();
    if (this.child.exitCode === null && !this.child.killed) {
      await new Promise<void>((resolve) => {
        const timer = setTimeout(() => {
          this.child.kill("SIGKILL");
          resolve();
        }, 2_000);
        this.child.once("exit", () => {
          clearTimeout(timer);
          resolve();
        });
        this.child.kill("SIGINT");
      });
    }
  }
}

/**
 * Spawns `connekt-daemon` with `--ready-json`, waits for its bound port, connects an
 * [`ConnektClient`], and returns a [`ManagedDaemon`] handle.
 */
export async function spawnDaemon(options: SpawnDaemonOptions = {}): Promise<ManagedDaemon> {
  const binary = options.binaryPath ?? "connekt-daemon";
  const args: string[] = ["--listen", options.listen ?? "127.0.0.1:0", "--ready-json"];
  if (options.noAdb) args.push("--no-adb");
  if (options.noUsbmux) args.push("--no-usbmux");
  if (options.noLanWs) args.push("--no-lan-ws");
  if (options.noUdpDiscovery) args.push("--no-udp-discovery");
  if (options.noBonjour) args.push("--no-bonjour");
  if (options.adbReversePort !== undefined) {
    args.push("--adb-reverse-port", String(options.adbReversePort));
  }

  const child = spawn(binary, args, {
    stdio: ["ignore", "pipe", "pipe"],
  });

  const timeoutMs = options.startupTimeoutMs ?? 10_000;
  const ready = await new Promise<DaemonReadyInfo>((resolve, reject) => {
    const rl = createInterface({ input: child.stdout });
    let stderrBuf = "";
    child.stderr.on("data", (chunk: Buffer) => {
      stderrBuf += chunk.toString("utf8");
    });

    const timer = setTimeout(() => {
      rl.close();
      child.kill("SIGKILL");
      reject(new ConnektError("TIMEOUT", `connekt-daemon did not become ready within ${timeoutMs}ms`));
    }, timeoutMs);

    child.once("exit", (code) => {
      clearTimeout(timer);
      rl.close();
      reject(
        new ConnektError(
          "INTERNAL_ERROR",
          `connekt-daemon exited early (code=${code}): ${stderrBuf.trim()}`,
        ),
      );
    });

    rl.on("line", (line) => {
      const trimmed = line.trim();
      if (!trimmed.startsWith("{")) return;
      try {
        const parsed = JSON.parse(trimmed) as DaemonReadyInfo;
        if (parsed.event === "ready") {
          clearTimeout(timer);
          rl.close();
          resolve(parsed);
        }
      } catch {
        // Ignore non-JSON lines.
      }
    });
  });

  const client = new ConnektClient({ baseUrl: ready.http_url });
  await client.connect();
  return new ManagedDaemon(ready, client, child);
}
