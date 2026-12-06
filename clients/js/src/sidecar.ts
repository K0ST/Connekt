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
  appId?: string;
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
  /** Optional bearer token passed via `--auth-token` and forwarded to `ConnektClient`. */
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

// A fatal exception or process.exit() cannot await ManagedDaemon.stop(). Keep a
// single synchronous fallback for all children, including those still starting.
const managedChildren = new Set<ChildProcess>();
function stopChildrenOnExit(): void {
  for (const child of managedChildren) {
    if (child.exitCode !== null || child.signalCode !== null) continue;
    try {
      child.kill("SIGTERM");
    } catch {
      // The process may have exited between the status check and the signal.
    }
  }
}

function trackChild(child: ChildProcess): void {
  if (managedChildren.size === 0) process.once("exit", stopChildrenOnExit);
  managedChildren.add(child);
  child.once("close", () => {
    managedChildren.delete(child);
    if (managedChildren.size === 0) process.off("exit", stopChildrenOnExit);
  });
}

async function terminateChild(child: ChildProcess, force = false): Promise<void> {
  if (child.exitCode !== null || child.signalCode !== null) {
    child.stdout?.destroy();
    child.stderr?.destroy();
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
      child.stdout?.destroy();
      child.stderr?.destroy();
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
  const appId = options.appId?.trim();
  if (appId) args.push("--app-id", appId);
  if (options.noAdb) args.push("--no-adb");
  if (options.noUsbmux) args.push("--no-usbmux");
  if (options.noLanWs) args.push("--no-lan-ws");
  if (options.noUdpDiscovery) args.push("--no-udp-discovery");
  if (options.noBonjour) args.push("--no-bonjour");
  if (options.adbReversePort !== undefined) {
    args.push("--adb-reverse-port", String(options.adbReversePort));
  }
  const explicitToken = options.token?.trim();
  if (explicitToken) {
    args.push("--auth-token", explicitToken);
  }

  const child = spawn(binary, args, {
    stdio: ["ignore", "pipe", "pipe"],
  });
  trackChild(child);

  const timeoutMs = options.startupTimeoutMs ?? 10_000;
  const deadline = Date.now() + Math.max(1, timeoutMs);
  let timedOut = false;
  let stderrBuf = "";
  const onStderr = (chunk: Buffer) => {
    if (stderrBuf.length < 16_384) {
      stderrBuf += chunk.toString("utf8");
    }
  };
  child.stderr.on("data", onStderr);

  let ready: DaemonReadyInfo;
  try {
    ready = await new Promise<DaemonReadyInfo>((resolve, reject) => {
      let settled = false;
      const rl = createInterface({ input: child.stdout });

      const cleanup = () => {
        clearTimeout(timer);
        rl.off("line", onLine);
        rl.close();
        child.off("error", onError);
        child.off("exit", onExit);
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
            // readline.close() pauses stdout. Continue draining logs so a full
            // pipe cannot stall the Hub after the ready event.
            child.stdout.resume();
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
      }, Math.max(1, deadline - Date.now()));

      child.once("error", onError);
      child.once("exit", onExit);
      rl.on("line", onLine);
    });
  } catch (err) {
    child.stderr.off("data", onStderr);
    if (timedOut || (child.exitCode === null && child.signalCode === null)) {
      await terminateChild(child, true);
    }
    throw err;
  }

  let client: ConnektClient;
  try {
    if (typeof ready.http_url !== "string" || !/^https?:\/\//.test(ready.http_url)) {
      throw new ConnektError("INTERNAL_ERROR", "Hub ready event is missing a valid http_url");
    }
    client = new ConnektClient({
      baseUrl: ready.http_url,
      appId: appId || ready.app_id,
      token: explicitToken || ready.auth_token,
    });
  } catch (err) {
    child.stderr.off("data", onStderr);
    await terminateChild(child, true);
    throw err;
  }
  try {
    if (appId && appId !== ready.app_id) {
      throw new ConnektError("APP_ID_MISMATCH", "The started Hub did not accept this app ID");
    }
    const remainingMs = deadline - Date.now();
    if (remainingMs <= 0) {
      throw new ConnektError(
        "TIMEOUT",
        `connekt-hub startup timed out before control connect (${timeoutMs}ms)`,
      );
    }
    if (child.exitCode !== null || child.signalCode !== null) {
      const detail = stderrBuf.trim();
      const reason =
        child.exitCode !== null
          ? `code=${child.exitCode}`
          : `signal=${child.signalCode ?? "unknown"}`;
      throw new ConnektError(
        "INTERNAL_ERROR",
        `connekt-hub exited before control connect (${reason})${detail ? `: ${detail}` : ""}`,
      );
    }

    await new Promise<void>((resolve, reject) => {
      let done = false;
      const finishOk = () => {
        if (done) return;
        done = true;
        child.off("exit", onEarlyExit);
        child.off("error", onEarlyError);
        resolve();
      };
      const finishErr = (err: Error) => {
        if (done) return;
        done = true;
        child.off("exit", onEarlyExit);
        child.off("error", onEarlyError);
        reject(err);
      };
      const onEarlyExit = (code: number | null, signal: NodeJS.Signals | null) => {
        const detail = stderrBuf.trim();
        const reason = code !== null ? `code=${code}` : `signal=${signal ?? "unknown"}`;
        client.close();
        finishErr(
          new ConnektError(
            "INTERNAL_ERROR",
            `connekt-hub exited before initial peer_list (${reason})${detail ? `: ${detail}` : ""}`,
          ),
        );
      };
      const onEarlyError = (err: Error) => {
        client.close();
        finishErr(new ConnektError("INTERNAL_ERROR", `connekt-hub error during connect: ${err.message}`));
      };

      child.once("exit", onEarlyExit);
      child.once("error", onEarlyError);
      client._connectWithTimeout(remainingMs).then(finishOk, finishErr);
    });
  } catch (err) {
    child.stderr.off("data", onStderr);
    client.close();
    await terminateChild(child, true);
    throw err;
  }
  child.stderr.off("data", onStderr);
  return new ManagedDaemon(ready, client, child);
}
