import { spawn, type ChildProcess } from "node:child_process";
import { createRequire } from "node:module";
import { resolve } from "node:path";
import { createInterface } from "node:readline";
import { ConnektError, HubControl } from "./control.ts";
import { createNodeFiles, sidecarPublisher } from "./node-files.ts";
import type { AndroidUsbConfig, PairingConfig, TransportPath } from "./hub.ts";

export interface SpawnDaemonOptions {
  /** Allowed transport paths in priority order (e.g. ["usb", "lan"], ["usb"], ["lan"]). */
  transports?: readonly TransportPath[];
  /** LAN pairing policy, allowed methods, and optional directory. */
  pairing?: PairingConfig;
  androidUsb?: AndroidUsbConfig;
  /** Use this executable instead of looking for the npm Hub and then connekt-hub on PATH. */
  binaryPath?: string;
  /** Listen address. Defaults to `"127.0.0.1:0"` for zero port conflicts. */
  listen?: string;
  appId?: string;
  /** Override device reverse port (default derived from appId or 19527). */
  adbReversePort?: number;
  /** Override iOS usbmux port range [start, end]. */
  usbmuxPortRange?: readonly [number, number];
  /** Override UDP LAN discovery broadcast port (default 19528). */
  lanDiscoveryPort?: number;
  /** Enable UDP discovery beacons (default true). */
  enableUdpDiscovery?: boolean;
  /** Enable Bonjour/mDNS discovery advertising (default true). */
  enableBonjour?: boolean;
  /** Maximum startup wait in milliseconds (180000 on macOS, 10000 elsewhere). */
  startupTimeoutMs?: number;
  /** Default RPC request timeout in milliseconds (default 5000). */
  requestTimeoutMs?: number;
  /** Optional bearer token passed via `--auth-token` and forwarded to `HubControl`. */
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

/** The local Hub process and its control connection. */
export class ManagedDaemon {
  readonly ready: DaemonReadyInfo;
  readonly client: HubControl;
  readonly child: ChildProcess;

  constructor(ready: DaemonReadyInfo, client: HubControl, child: ChildProcess) {
    this.ready = ready;
    this.client = client;
    this.child = child;
  }

  /** Close the control connection and stop the Hub. */
  async stop(): Promise<void> {
    this.client.close();
    await terminateChild(this.child, false);
  }
}

function installedHub(): string | undefined {
  const require = createRequire(import.meta.url);
  const name = `@connekt/hub-${process.platform}-${process.arch}`;
  try {
    if (!Object.hasOwn(require("../package.json").optionalDependencies ?? {}, name)) return;
    // Resolve relative to the SDK, including nested installs. Never load the executable as JS.
    const binary = require.resolve(`${name}/binary`);
    // A copied node_modules tree or a forced install can bypass npm's libc filter.
    if (process.platform === "linux") {
      const report = process.report.getReport() as { header: { glibcVersionRuntime?: string } };
      if (!report.header.glibcVersionRuntime) return;
    }
    return binary;
  } catch (err) {
    if ((err as NodeJS.ErrnoException).code !== "MODULE_NOT_FOUND") throw err;
  }
}

/**
 * Spawns `connekt-hub` with `--ready-json`, waits for its bound port, connects an
 * [`HubControl`], and returns a [`ManagedDaemon`] handle.
 */
export async function spawnDaemon(options: SpawnDaemonOptions = {}): Promise<ManagedDaemon> {
  const binary = options.binaryPath ?? installedHub() ?? "connekt-hub";
  const args: string[] = ["--listen", options.listen ?? "127.0.0.1:0", "--ready-json"];
  const appId = options.appId?.trim();
  if (appId) args.push("--app-id", appId);
  if (options.transports !== undefined) {
    args.push("--transports", options.transports.join(","));
  }
  if (options.pairing?.mode !== undefined) {
    args.push("--pairing-mode", options.pairing.mode);
  }
  if (options.pairing?.methods !== undefined) {
    args.push("--pairing-methods", options.pairing.methods.join(","));
  }
  if (options.pairing?.dir !== undefined) {
    if (!options.pairing.dir.trim()) throw new ConnektError("INVALID_REQUEST", "Expected a pairing directory");
    args.push("--pairing-dir", resolve(options.pairing.dir));
  }
  if (options.androidUsb !== undefined) {
    args.push("--android-usb", JSON.stringify(options.androidUsb));
  }
  if (options.enableUdpDiscovery === false) args.push("--no-udp-discovery");
  if (options.enableBonjour === false) args.push("--no-bonjour");
  if (options.lanDiscoveryPort !== undefined) {
    args.push("--discovery-port", String(options.lanDiscoveryPort));
  }
  if (options.adbReversePort !== undefined) {
    args.push("--adb-reverse-port", String(options.adbReversePort));
  }
  if (options.usbmuxPortRange !== undefined) {
    args.push("--usbmux-port-start", String(options.usbmuxPortRange[0]));
    args.push("--usbmux-port-end", String(options.usbmuxPortRange[1]));
  }
  const explicitToken = options.token?.trim();
  if (explicitToken) {
    args.push("--auth-token", explicitToken);
  }

  const launchDirectory = process.cwd();
  const launchEnvironment = { ...process.env };
  const child = spawn(binary, args, {
    cwd: launchDirectory,
    stdio: ["pipe", "pipe", "pipe"],
    env: { ...launchEnvironment, CONNEKT_MANAGED_STDIN: "1" },
  });
  trackChild(child);

  // macOS may inspect a newly installed executable before it reaches main().
  const timeoutMs = options.startupTimeoutMs ?? (process.platform === "darwin" ? 180_000 : 10_000);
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
        child.off("close", onClose);
      };

      const fail = (err: Error) => {
        if (settled) return;
        settled = true;
        cleanup();
        // Prevent any late child error event after rejection from becoming unhandled.
        child.on("error", () => {});
        reject(err);
      };

      const onError = (err: NodeJS.ErrnoException) => {
        if (err.code === "ENOENT" && options.binaryPath == null && binary === "connekt-hub") {
          fail(new ConnektError(
            "INTERNAL_ERROR",
            `No Connekt Hub found for ${process.platform}-${process.arch}. ` +
              "On macOS (arm64/x64), Windows x64 or Linux x64 (glibc), run " +
              "'npm install --include=optional @connekt/hub'.",
          ));
          return;
        }
        fail(new ConnektError("INTERNAL_ERROR", `failed to spawn '${binary}': ${err.message}`));
      };

      const onClose = (code: number | null, signal: NodeJS.Signals | null) => {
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
      // "exit" can precede the last stderr data. "close" waits for both pipes
      // to drain, still bounded by the startup deadline above.
      child.once("close", onClose);
      rl.on("line", onLine);
    });
  } catch (err) {
    child.stderr.off("data", onStderr);
    if (timedOut || (child.exitCode === null && child.signalCode === null)) {
      await terminateChild(child, true);
    }
    throw err;
  }

  let client: HubControl;
  try {
    if (typeof ready.http_url !== "string" || !/^https?:\/\//.test(ready.http_url)) {
      throw new ConnektError("INTERNAL_ERROR", "Hub ready event is missing a valid http_url");
    }
    client = new HubControl({
      baseUrl: ready.http_url,
      defaultTimeoutMs: options.requestTimeoutMs,
      appId: appId || ready.app_id,
      token: explicitToken || ready.auth_token,
    }, ready.local_file_publish_v1 === true
      ? createNodeFiles(sidecarPublisher(binary, launchDirectory, launchEnvironment))
      : undefined);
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
      client.connect(remainingMs).then(finishOk, finishErr);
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
