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
  /** Path to the `connekt-hub` binary (defaults to `"connekt-hub"` on PATH). */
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

async function terminateChild(child: ChildProcess, force = false): Promise<void> {
  if (child.exitCode !== null || child.signalCode !== null) {
    return;
  }
  await new Promise<void>((resolve) => {
    let done = false;
    const finish = () => {
      if (done) return;
      done = true;
      clearTimeout(timer);
      child.off("exit", finish);
      child.off("close", finish);
      child.off("error", finish);
      resolve();
    };
    const timer = setTimeout(() => {
      try {
        child.kill("SIGKILL");
      } catch {
        // Ignore already-exited errors.
      }
      finish();
    }, force ? 500 : 2_000);
    child.once("exit", finish);
    child.once("close", finish);
    child.once("error", finish);
    try {
      child.kill(force ? "SIGKILL" : "SIGINT");
    } catch {
      finish();
    }
  });
}

/** Managed Sidecar handle wrapping an `connekt-hub` child process and connected client. */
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
    await terminateChild(this.child, false);
  }
}

/**
 * Spawns `connekt-hub` with `--ready-json`, waits for its bound port, connects an
 * [`ConnektClient`], and returns a [`ManagedDaemon`] handle.
 */
export async function spawnDaemon(options: SpawnDaemonOptions = {}): Promise<ManagedDaemon> {
  const binary = options.binaryPath ?? "connekt-hub";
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
  let timedOut = false;
  let ready: DaemonReadyInfo;
  try {
    ready = await new Promise<DaemonReadyInfo>((resolve, reject) => {
      let settled = false;
      const rl = createInterface({ input: child.stdout });
      let stderrBuf = "";
      const onStderr = (chunk: Buffer) => {
        if (stderrBuf.length < 16_384) {
          stderrBuf += chunk.toString("utf8");
        }
      };
      child.stderr.on("data", onStderr);

      const cleanup = () => {
        clearTimeout(timer);
        rl.off("line", onLine);
        rl.close();
        child.off("error", onError);
        child.off("exit", onExit);
        child.stderr.off("data", onStderr);
      };

      const fail = (err: Error) => {
        if (settled) return;
        settled = true;
        cleanup();
        // Prevent any late child error event after rejection from becoming unhandled.
        child.on("error", () => {});
        reject(err);
      };

      const onError = (err: Error) => {
        fail(new ConnektError("INTERNAL_ERROR", `failed to spawn '${binary}': ${err.message}`));
      };

      const onExit = (code: number | null, signal: NodeJS.Signals | null) => {
        const detail = stderrBuf.trim();
        const reason = code !== null ? `code=${code}` : `signal=${signal ?? "unknown"}`;
        fail(
          new ConnektError(
            "INTERNAL_ERROR",
            `connekt-hub exited early (${reason})${detail ? `: ${detail}` : ""}`,
          ),
        );
      };

      const onLine = (line: string) => {
        const trimmed = line.trim();
        if (!trimmed.startsWith("{")) return;
        try {
          const parsed = JSON.parse(trimmed) as DaemonReadyInfo;
          if (parsed.event === "ready") {
            if (settled) return;
            settled = true;
            cleanup();
            resolve(parsed);
          }
        } catch {
          // Ignore non-JSON lines.
        }
      };

      const timer = setTimeout(() => {
        timedOut = true;
        const detail = stderrBuf.trim();
        fail(
          new ConnektError(
            "TIMEOUT",
            `connekt-hub did not become ready within ${timeoutMs}ms${detail ? ` (${detail})` : ""}`,
          ),
        );
      }, timeoutMs);

      child.once("error", onError);
      child.once("exit", onExit);
      rl.on("line", onLine);
    });
  } catch (err) {
    if (timedOut || (child.exitCode === null && child.signalCode === null)) {
      await terminateChild(child, true);
    }
    throw err;
  }

  const client = new ConnektClient({ baseUrl: ready.http_url });
  try {
    await client.connect();
  } catch (err) {
    client.close();
    await terminateChild(child, true);
    throw err;
  }
  return new ManagedDaemon(ready, client, child);
}
