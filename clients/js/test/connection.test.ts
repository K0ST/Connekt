import assert from "node:assert/strict";
import crypto from "node:crypto";
import fs from "node:fs";
import http from "node:http";
import type net from "node:net";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { HubControl, ConnektError } from "../src/control.ts";
import { ConnektClient, type PeerTransportAdapter, type PeerTransportCallbacks } from "../src/client.ts";
import { decodeFrame, encodeFrame, FrameType, makeFrame } from "../src/protocol.ts";
import { spawnDaemon } from "../src/sidecar.ts";
import { writeMockDaemon } from "./fixtures/mock-daemon.ts";

const WS_GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

function buildWsFrame(opcode: number, payload: Buffer): Buffer {
  const len = payload.length;
  let head: Buffer;
  if (len < 126) {
    head = Buffer.from([0x80 | opcode, len]);
  } else if (len <= 0xffff) {
    head = Buffer.alloc(4);
    head[0] = 0x80 | opcode;
    head[1] = 126;
    head.writeUInt16BE(len, 2);
  } else {
    head = Buffer.alloc(10);
    head[0] = 0x80 | opcode;
    head[1] = 127;
    head.writeBigUInt64BE(BigInt(len), 2);
  }
  return Buffer.concat([head, payload]);
}

interface MockControlServer {
  baseUrl: string;
  close(): Promise<void>;
}

async function startMockControlServer(
  onConnection: (conn: {
    sendText(text: string): void;
    closeClean(code?: number): void;
    socket: net.Socket;
    url: string;
    headers: http.IncomingHttpHeaders;
  }) => void,
  onHttp?: (req: http.IncomingMessage, res: http.ServerResponse) => void,
): Promise<MockControlServer> {
  const sockets = new Set<net.Socket>();
  const server = http.createServer((req, res) => {
    if (onHttp) {
      onHttp(req, res);
      return;
    }
    res.writeHead(404);
    res.end();
  });

  server.on("upgrade", (req, socket: net.Socket) => {
    sockets.add(socket);
    socket.on("close", () => sockets.delete(socket));
    const key = req.headers["sec-websocket-key"];
    if (typeof key !== "string") {
      socket.destroy();
      return;
    }
    const accept = crypto
      .createHash("sha1")
      .update(key + WS_GUID)
      .digest("base64");
    socket.write(
      "HTTP/1.1 101 Switching Protocols\r\n" +
        "Upgrade: websocket\r\n" +
        "Connection: Upgrade\r\n" +
        `Sec-WebSocket-Accept: ${accept}\r\n\r\n`,
    );

    socket.on("data", (chunk: Buffer) => {
      // Handle RFC 6455 client CLOSE frame (opcode 0x8) by echoing CLOSE and ending TCP socket
      if (chunk.length >= 2 && (chunk[0] & 0x0f) === 0x8) {
        if (!socket.destroyed && !socket.writableEnded) {
          socket.write(buildWsFrame(0x8, Buffer.alloc(0)));
          socket.end();
        }
      }
    });

    const conn = {
      socket,
      url: req.url ?? "",
      headers: req.headers,
      sendText(text: string) {
        if (!socket.destroyed) {
          socket.write(buildWsFrame(0x1, Buffer.from(text, "utf8")));
        }
      },
      closeClean(code = 1000) {
        if (!socket.destroyed) {
          const payload = Buffer.alloc(2);
          payload.writeUInt16BE(code, 0);
          socket.write(buildWsFrame(0x8, payload));
          socket.end();
        }
      },
    };
    onConnection(conn);
  });

  await new Promise<void>((resolve) => {
    server.listen(0, "127.0.0.1", () => resolve());
  });
  const addr = server.address();
  assert.ok(addr && typeof addr !== "string");
  return {
    baseUrl: `http://127.0.0.1:${addr.port}`,
    async close() {
      for (const s of sockets) {
        s.destroy();
      }
      await new Promise<void>((resolve) => server.close(() => resolve()));
    },
  };
}

function isProcessAlive(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
}

test("C4-Node: HubControl.connect() rejects cleanly on clean WS close before peer_list", async () => {
  const srv = await startMockControlServer((conn) => {
    setTimeout(() => conn.closeClean(1000), 15);
  });
  const client = new HubControl({ baseUrl: srv.baseUrl, defaultTimeoutMs: 2_000 });
  try {
    const t0 = performance.now();
    await assert.rejects(
      () => client.connect(),
      (err: unknown) =>
        err instanceof ConnektError &&
        err.code === "INTERNAL_ERROR" &&
        /closed before initial peer_list/i.test(err.message),
    );
    assert.ok(performance.now() - t0 < 1_000, "should reject promptly on premature close");
  } finally {
    client.close();
    await srv.close();
  }
});

test("C4-Node: HubControl.connect() rejects with TIMEOUT and closes socket when peer_list never arrives", async () => {
  let socketClosed = false;
  const srv = await startMockControlServer((conn) => {
    conn.socket.on("close", () => {
      socketClosed = true;
    });
    // Intentionally never send peer_list
  });
  const client = new HubControl({ baseUrl: srv.baseUrl, defaultTimeoutMs: 120 });
  try {
    const t0 = performance.now();
    await assert.rejects(
      () => client.connect(),
      (err: unknown) => err instanceof ConnektError && err.code === "TIMEOUT",
    );
    const elapsed = performance.now() - t0;
    assert.ok(elapsed < 1_000, `connect() timed out too slowly: ${elapsed}ms`);
    await new Promise((r) => setTimeout(r, 40));
    assert.equal(socketClosed, true, "dangling socket must be closed after connect timeout");
  } finally {
    client.close();
    await srv.close();
  }
});

test("C4-Node: HubControl.connect() rejects on malformed JSON before peer_list and on client.close() mid-connect", async () => {
  // 1. Malformed JSON before initial peer_list
  const badJsonSrv = await startMockControlServer((conn) => {
    conn.sendText("{not-json");
  });
  const c1 = new HubControl({ baseUrl: badJsonSrv.baseUrl, defaultTimeoutMs: 1_000 });
  try {
    await assert.rejects(
      () => c1.connect(),
      (err: unknown) =>
        err instanceof ConnektError &&
        err.code === "INTERNAL_ERROR" &&
        /malformed control message/i.test(err.message),
    );
  } finally {
    c1.close();
    await badJsonSrv.close();
  }

  // 2. Explicit client.close() while awaiting initial peer_list
  const silentSrv = await startMockControlServer(() => {});
  const c2 = new HubControl({ baseUrl: silentSrv.baseUrl, defaultTimeoutMs: 2_000 });
  try {
    const p = c2.connect();
    setTimeout(() => c2.close(), 25);
    await assert.rejects(
      () => p,
      (err: unknown) => err instanceof ConnektError && err.code === "INTERNAL_ERROR",
    );
  } finally {
    c2.close();
    await silentSrv.close();
  }
});

test("C4-Node: HubControl.connect() succeeds cleanly on empty initial peer_list", async () => {
  const srv = await startMockControlServer((conn) => {
    conn.sendText(JSON.stringify({ event: "peer_list", peers: [] }));
  });
  const client = new HubControl({ baseUrl: srv.baseUrl, defaultTimeoutMs: 1_000 });
  let emittedCount = 0;
  client.onPeersChanged((peers) => {
    emittedCount += 1;
    assert.deepEqual(peers, []);
  });
  try {
    await client.connect();
    assert.deepEqual(client.peers, []);
    assert.equal(emittedCount, 1);
    // Calling connect() again while already connected resolves immediately
    await client.connect();
  } finally {
    client.close();
    await srv.close();
  }
});

test("Control rejects the wrong Hub before registering channels or dispatching early events", { timeout: 5000 }, async (t) => {
  const send = t.mock.method(WebSocket.prototype, "send");
  const callbacks: string[] = [];
  const srv = await startMockControlServer((conn) => {
    for (const event of ["message", "request", "stream_open"]) {
      conn.sendText(JSON.stringify({ event, ch: "jobs", src: "impostor", req_id: 1, stream_id: 2 }));
    }
    conn.sendText(JSON.stringify({ event: "peer_list", app_id: "other", peers: [{ peer_id: "fake" }] }));
  });
  const client = new HubControl({ baseUrl: srv.baseUrl, appId: "expected" });
  const jobs = client.channel("jobs");
  jobs.onMessage(() => { callbacks.push("message"); });
  jobs.onRequest(() => { callbacks.push("request"); return "reply"; });
  jobs.onStream(() => { callbacks.push("stream"); });
  try {
    await assert.rejects(client.connect(), { code: "APP_ID_MISMATCH" });
    assert.deepEqual(callbacks, []);
    assert.deepEqual(client.peers, []);
    assert.equal(send.mock.callCount(), 0, "do not register handlers on the wrong Hub");
  } finally {
    client.close();
    await srv.close();
  }
});

test("Control refuses a malformed initial peer list", { timeout: 5000 }, async () => {
  for (const peers of [undefined, {}, [{ peer_id: "" }]]) {
    const srv = await startMockControlServer((conn) => {
      conn.sendText(JSON.stringify({ event: "peer_list", peers }));
    });
    const client = new HubControl({ baseUrl: srv.baseUrl });
    try {
      await assert.rejects(client.connect(1000), { code: "INTERNAL_ERROR" });
      assert.deepEqual(client.peers, []);
    } finally {
      client.close();
      await srv.close();
    }
  }
});

test("Control reports rejected registrations and keeps the connection usable", { timeout: 5000 }, async (t) => {
  const warning = t.mock.method(console, "warn", () => {});
  const srv = await startMockControlServer((conn) => {
    conn.sendText(JSON.stringify({ event: "peer_list", peers: [] }));
    conn.sendText(JSON.stringify({
      event: "error", err_code: "INVALID_REQUEST", err_msg: "Request channel already registered: echo",
    }));
    conn.sendText(JSON.stringify({ event: "peer_online", peer: { peer_id: "p" } }));
  });
  const client = new HubControl({ baseUrl: srv.baseUrl });
  try {
    const online = new Promise<void>((resolve) => client.onPeersChanged((peers) => {
      if (peers.some((p) => p.peer_id === "p")) resolve();
    }));
    await client.connect();
    await online;
    assert.match(String(warning.mock.calls[0]?.arguments[0]), /INVALID_REQUEST: Request channel already registered: echo/);
  } finally {
    client.close();
    await srv.close();
  }
});

function shQuote(value: string): string {
  return "'" + value.replace(/'/g, "'\\''") + "'";
}

function makeReadyJson(baseUrl: string): string {
  return JSON.stringify({
    event: "ready",
    version: "0.3.0",
    addr: "127.0.0.1:0",
    http_url: baseUrl,
    api_url: `${baseUrl}/api/v1`,
    control_ws_url: `${baseUrl.replace("http", "ws")}/api/v1/control`,
    device_ws_url: `${baseUrl.replace("http", "ws")}/ws`,
    adb_enabled: false,
    lan_ws_enabled: true,
  });
}

test("C4-Node: spawnDaemon enforces startupTimeoutMs across connect phase and reaps child on premature close or hang", async (t) => {
  // Reuse one executable. On macOS the first launch of each newly written script
  // can itself take longer than the second case's entire WebSocket timeout.
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "connekt-c4-"));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const binaryPath = path.join(dir, "hub.sh");
  const pidFile = binaryPath + ".pid";
  const readyFile = binaryPath + ".ready";
  writeMockDaemon(binaryPath, 'echo $$ > "$0.pid"\ncat "$0.ready"\nexec sleep 30\n');

  // Case 1: Child emits ready JSON pointing to a mock server that closes WS before peer_list
  let closingWsConnected = false;
  const closingSrv = await startMockControlServer((conn) => {
    closingWsConnected = true;
    setTimeout(() => conn.closeClean(1000), 10);
  });
  fs.writeFileSync(readyFile, makeReadyJson(closingSrv.baseUrl) + "\n");

  try {
    await assert.rejects(
      () => spawnDaemon({ binaryPath, startupTimeoutMs: 5_000 }),
      (err: unknown) =>
        err instanceof ConnektError &&
        err.code === "INTERNAL_ERROR" &&
        /peer_list/i.test(err.message),
    );
    assert.equal(closingWsConnected, true, "client must have reached Phase 2 control WS before closing");
    const childPid1 = Number(fs.readFileSync(pidFile, "utf8").trim());
    await new Promise((r) => setTimeout(r, 50));
    assert.equal(isProcessAlive(childPid1), false, "child process must be terminated on early WS close");
  } finally {
    await closingSrv.close();
    fs.rmSync(pidFile, { force: true });
  }

  // Case 2: Child emits ready JSON pointing to a mock server that NEVER sends peer_list
  let hangingWsConnected = false;
  const hangingSrv = await startMockControlServer(() => {
    hangingWsConnected = true;
  });
  fs.writeFileSync(readyFile, makeReadyJson(hangingSrv.baseUrl) + "\n");

  try {
    const t0 = performance.now();
    await assert.rejects(
      () => spawnDaemon({ binaryPath, startupTimeoutMs: 1_500 }),
      (err: unknown) =>
        err instanceof ConnektError &&
        err.code === "TIMEOUT" &&
        /peer_list/i.test(err.message),
    );
    const elapsed = performance.now() - t0;
    assert.equal(hangingWsConnected, true, "Phase 2 connect() must actually connect before timing out");
    assert.ok(elapsed < 4_000, `spawnDaemon must enforce startupTimeoutMs across connect(), took ${elapsed}ms`);
    const childPid2 = Number(fs.readFileSync(pidFile, "utf8").trim());
    await new Promise((r) => setTimeout(r, 50));
    assert.equal(isProcessAlive(childPid2), false, "child process must be terminated on connect timeout");
  } finally {
    await hangingSrv.close();
  }
});

test("C4-Node: spawnDaemon succeeds on empty peer_list and rejects promptly if child exits right after ready", async () => {
  const suffix = `${process.pid}-${Date.now()}`;
  const pidFileOk = path.join(os.tmpdir(), `connekt-c4-ok-${suffix}.txt`);
  const scriptPathOk = path.join(os.tmpdir(), `connekt-fake-daemon-ok-${suffix}.sh`);
  const scriptPathCrash = path.join(os.tmpdir(), `connekt-fake-daemon-crash-${suffix}.sh`);

  // 1. Success on empty peer_list + clean managed.stop()
  const okSrv = await startMockControlServer((conn) => {
    conn.sendText(JSON.stringify({ event: "peer_list", peers: [] }));
  });
  writeMockDaemon(
    scriptPathOk,
    `echo $$ > ${shQuote(pidFileOk)}\nprintf '%s\\n' ${shQuote(makeReadyJson(okSrv.baseUrl))}\nexec sleep 30\n`,
  );

  try {
    const managed = await spawnDaemon({
      binaryPath: scriptPathOk,
      startupTimeoutMs: 5_000,
      pairing: { mode: "optional", dir: path.join(os.tmpdir(), "connekt-test-dir") },
    });
    try {
      assert.deepEqual(managed.client.peers, []);
      const args = managed.child.spawnargs;
      assert.equal(args[args.indexOf("--pairing-mode") + 1], "optional");
      assert.equal(args[args.indexOf("--pairing-dir") + 1], path.resolve(os.tmpdir(), "connekt-test-dir"));
    } finally {
      await managed.stop();
    }
    const okPid = Number(fs.readFileSync(pidFileOk, "utf8").trim());
    await new Promise((r) => setTimeout(r, 50));
    assert.equal(isProcessAlive(okPid), false, "managed.stop() must terminate child cleanly");
  } finally {
    await okSrv.close();
    fs.rmSync(pidFileOk, { force: true });
    fs.rmSync(scriptPathOk, { force: true });
  }

  // 2. Child exits right after emitting ready JSON while WS server is silent
  const silentSrv = await startMockControlServer(() => {});
  writeMockDaemon(
    scriptPathCrash,
    `printf '%s\\n' ${shQuote(makeReadyJson(silentSrv.baseUrl))}\necho 'crashed-after-ready' >&2\nsleep 0.05\nexit 4\n`,
  );

  try {
    const t0 = performance.now();
    await assert.rejects(
      () => spawnDaemon({ binaryPath: scriptPathCrash, startupTimeoutMs: 5_000 }),
      (err: unknown) =>
        err instanceof ConnektError &&
        err.code === "INTERNAL_ERROR" &&
        /crashed-after-ready/.test(err.message),
    );
    const elapsed = performance.now() - t0;
    assert.ok(elapsed < 3_000, `must reject promptly when child crashes after ready, took ${elapsed}ms`);
  } finally {
    await silentSrv.close();
    fs.rmSync(scriptPathCrash, { force: true });
  }
});

test("7A: HubControl.connect(timeoutMs) overrides defaultTimeoutMs", async () => {
  const silentSrv = await startMockControlServer(() => {});
  const client = new HubControl({ baseUrl: silentSrv.baseUrl, defaultTimeoutMs: 10_000 });
  try {
    const t0 = performance.now();
    await assert.rejects(
      () => client.connect(120),
      (err: unknown) => err instanceof ConnektError && err.code === "TIMEOUT",
    );
    const elapsed = performance.now() - t0;
    assert.ok(elapsed < 1_000, `connect(120) must not wait defaultTimeoutMs (took ${elapsed}ms)`);
  } finally {
    client.close();
    await silentSrv.close();
  }
});

test("1A-JS: token propagates via Authorization Bearer (HTTP) and ?token= (Control WS) and spawnDaemon", async () => {
  const secret = "secret+token/123";
  const httpAuthSeen: Array<{ path: string; auth: string | undefined }> = [];
  const wsUrlsSeen: string[] = [];

  const srv = await startMockControlServer(
    (conn) => {
      wsUrlsSeen.push(conn.url);
      conn.sendText(JSON.stringify({ event: "peer_list", peers: [] }));
    },
    (req, res) => {
      httpAuthSeen.push({ path: req.url ?? "", auth: req.headers.authorization });
      if (req.headers.authorization !== `Bearer ${secret}`) {
        res.writeHead(401, { "content-type": "text/plain" });
        res.end("Unauthorized");
        return;
      }
      if (req.url === "/api/v1/health") {
        res.writeHead(200, { "content-type": "application/json" });
        res.end(
          JSON.stringify({
            status: "ok",
            version: "0.3.0",
            uptime_ms: 1,
            online_peers: 0,
            transports: { adb: { enabled: false, reverse_port: 19527 }, lan_ws: { enabled: false, listen: "" } },
          }),
        );
        return;
      }
      if (req.url === "/api/v1/peers") {
        res.writeHead(200, { "content-type": "application/json" });
        res.end(JSON.stringify({ peers: [] }));
        return;
      }
      if (req.url === "/api/v1/send") {
        res.writeHead(200, { "content-type": "application/json" });
        res.end(JSON.stringify({ ok: true, delivered_count: 1 }));
        return;
      }
      if (req.url === "/api/v1/request") {
        res.writeHead(200, { "content-type": "application/json" });
        res.end(JSON.stringify({ ok: true, payload_encoding: "utf8", payload: "pong-http" }));
        return;
      }
      res.writeHead(404);
      res.end();
    },
  );

  // 1. Authorized HTTP (health, refreshPeers, send, HTTP request fallback) + WS connect
  const client = new HubControl({ baseUrl: srv.baseUrl, token: secret });
  try {
    const h = await client.health();
    assert.equal(h.status, "ok");
    assert.deepEqual(await client.refreshPeers(), []);
    assert.equal(await client.channel("c").sendTo("p1", "hi"), 1);
    const httpReply = await client.channel("c").requestTo("p1", "ping");
    assert.equal(httpReply.text, "pong-http");

    await client.connect(2_000);
    assert.equal(wsUrlsSeen[0], `/api/v1/control?token=${encodeURIComponent(secret)}`);
    assert.deepEqual(
      httpAuthSeen.map((x) => [x.path, x.auth]),
      [
        ["/api/v1/health", `Bearer ${secret}`],
        ["/api/v1/peers", `Bearer ${secret}`],
        ["/api/v1/send", `Bearer ${secret}`],
        ["/api/v1/request", `Bearer ${secret}`],
      ],
    );
  } finally {
    client.close();
  }

  // 2. Unauthorized client gets structured ConnektError on non-JSON HTTP 401
  const badClient = new HubControl({ baseUrl: srv.baseUrl, token: "wrong" });
  await assert.rejects(
    () => badClient.channel("c").sendTo("p1", "hi"),
    (err: unknown) => err instanceof ConnektError && err.code === "UNAUTHORIZED" && /401/.test(err.message),
  );

  // 3. Connect timeout error message must never leak the secret token
  const silentSrv = await startMockControlServer(() => {});
  const leakCheck = new HubControl({ baseUrl: silentSrv.baseUrl, token: secret });
  try {
    await assert.rejects(
      () => leakCheck.connect(80),
      (err: unknown) =>
        err instanceof ConnektError &&
        err.code === "TIMEOUT" &&
        !err.message.includes(secret) &&
        !err.message.includes(encodeURIComponent(secret)),
    );
  } finally {
    leakCheck.close();
    await silentSrv.close();
  }

  // 4. spawnDaemon passes --auth-token and forwards ready.auth_token to client WS
  const suffix = `${process.pid}-${Date.now()}`;
  const argsFile = path.join(os.tmpdir(), `connekt-tok-args-${suffix}.txt`);
  const scriptPath = path.join(os.tmpdir(), `connekt-tok-daemon-${suffix}.sh`);
  const readyWithAutoTok = JSON.stringify({
    event: "ready",
    version: "0.3.0",
    addr: "127.0.0.1:0",
    http_url: srv.baseUrl,
    api_url: `${srv.baseUrl}/api/v1`,
    control_ws_url: `${srv.baseUrl.replace("http", "ws")}/api/v1/control`,
    device_ws_url: `${srv.baseUrl.replace("http", "ws")}/ws`,
    adb_enabled: false,
    lan_ws_enabled: true,
    auth_token: "auto-gen-token",
  });
  writeMockDaemon(
    scriptPath,
    `printf '%s\\n' "$@" > ${shQuote(argsFile)}\nprintf '%s\\n' ${shQuote(readyWithAutoTok)}\nexec sleep 30\n`,
  );
  try {
    // 4a. Explicit token passed -> CLI gets --auth-token and WS uses explicit token
    const m1 = await spawnDaemon({ binaryPath: scriptPath, startupTimeoutMs: 5_000, token: secret });
    try {
      const cliArgs = fs.readFileSync(argsFile, "utf8").trim().split("\n");
      const flagIdx = cliArgs.indexOf("--auth-token");
      assert.ok(flagIdx >= 0 && cliArgs[flagIdx + 1] === secret, `expected --auth-token in ${cliArgs}`);
      assert.equal(wsUrlsSeen[wsUrlsSeen.length - 1], `/api/v1/control?token=${encodeURIComponent(secret)}`);
    } finally {
      await m1.stop();
    }

    // 4b. No explicit token -> ready.auth_token is forwarded automatically
    const m2 = await spawnDaemon({ binaryPath: scriptPath, startupTimeoutMs: 5_000 });
    try {
      assert.equal(wsUrlsSeen[wsUrlsSeen.length - 1], "/api/v1/control?token=auto-gen-token");
    } finally {
      await m2.stop();
    }
  } finally {
    fs.rmSync(argsFile, { force: true });
    fs.rmSync(scriptPath, { force: true });
    await srv.close();
  }
});

test("Async listener failures are logged without unhandled rejections or blocked siblings", async (t) => {
  const warning = t.mock.method(console, "warn", () => {});
  const fail = async () => {
    await Promise.resolve();
    throw new Error("async listener failed");
  };
  const srv = await startMockControlServer((conn) => {
    conn.sendText(JSON.stringify({ event: "peer_list", peers: [] }));
  });
  const client = new HubControl({ baseUrl: srv.baseUrl });
  const peer = new ConnektClient();
  let siblings = 0;
  client.onPeersChanged(fail);
  client.onPeersChanged(() => { siblings++; });
  peer.onStateChanged(fail);
  peer.onStateChanged(() => { siblings++; });
  try {
    await client.connect();
    peer.disconnect();
    await new Promise((resolve) => setImmediate(resolve));
    assert.equal(siblings, 2);
    assert.equal(warning.mock.callCount(), 2);
    assert.match(String(warning.mock.calls[0].arguments[0]), /onPeersChanged/);
    assert.match(String(warning.mock.calls[1].arguments[0]), /onStateChanged/);
  } finally {
    client.close();
    await srv.close();
  }
});

test("C2-JS Control: throwing listeners never hang connect(), skip sibling listeners, or leak sync stream errors", async () => {
  // 1. Round 3 exact reproducer: throwing first onPeersChanged must not hang connect(20) or skip second listener
  const origWebSocket = globalThis.WebSocket;
  const origWarn = console.warn;
  console.warn = () => {};
  class C2MockSocket {
    static instance?: C2MockSocket;
    static OPEN = 1;
    readyState = 1;
    binaryType = "arraybuffer";
    sentText: string[] = [];
    events: Record<string, Array<(evt: unknown) => void>> = {};
    constructor() {
      C2MockSocket.instance = this;
    }
    addEventListener(kind: string, fn: (evt: unknown) => void) {
      (this.events[kind] ||= []).push(fn);
    }
    emit(kind: string, evt: unknown) {
      for (const fn of this.events[kind] || []) fn(evt);
    }
    send(data: string) {
      if (typeof data === "string") this.sentText.push(data);
    }
    close() {
      this.readyState = 3;
    }
  }
  globalThis.WebSocket = C2MockSocket as unknown as typeof WebSocket;
  try {
    const client = new HubControl();
    let secondPeersCalls = 0;
    let secondMsgCalls = 0;
    client.onPeersChanged(() => {
      throw new Error("boom-peers");
    });
    client.onPeersChanged(() => {
      secondPeersCalls += 1;
    });
    client.channel("chat").onMessage(() => {
      throw new Error("boom-msg");
    });
    client.channel("chat").onMessage(() => {
      secondMsgCalls += 1;
    });
    client.channel("sync_boom").onStream(() => {
      throw new Error("sync-stream-boom");
    });

    const ready = client.connect(20).then(
      () => "resolved",
      () => "rejected",
    );
    const socket = C2MockSocket.instance;
    assert.ok(socket);
    // Delivery of initial peer_list MUST NOT throw out of onmessage
    socket.emit("message", { data: JSON.stringify({ event: "peer_list", peers: [] }) });

    const outcome = await Promise.race([
      ready,
      new Promise<string>((r) => setTimeout(() => r("pending"), 90)),
    ]);
    assert.equal(outcome, "resolved", "connect() must resolve even when onPeersChanged throws");
    assert.equal(secondPeersCalls, 1, "sibling onPeersChanged listener must still run");

    // Message listener exception isolation
    socket.emit("message", {
      data: JSON.stringify({
        event: "message",
        src: "dev/1",
        dst: "pc",
        ch: "chat",
        payload_encoding: "utf8",
        payload: "hi",
        ts_ms: 1,
      }),
    });
    assert.equal(secondMsgCalls, 1, "sibling onMessage listener must still run");

    // Synchronous throwing onStream handler must be caught and cancel stream upstream
    socket.emit("message", {
      data: JSON.stringify({
        event: "stream_open",
        stream_id: 20,
        src: "dev/1",
        ch: "sync_boom",
        meta: {},
      }),
    });
    assert.ok(
      socket.sentText.some((t) => {
        const parsed = JSON.parse(t);
        return parsed.action === "stream_close" && parsed.stream_id === 20 && parsed.ok === false;
      }),
      "synchronous throw in onStream must cancel inbound stream cleanly",
    );
    client.close();
  } finally {
    globalThis.WebSocket = origWebSocket;
    console.warn = origWarn;
  }
});

test("C2-JS Peer: throwing state, peers, message, and sync stream listeners are isolated", async () => {
  const origWarn = console.warn;
  console.warn = () => {};
  const sentFrames: Uint8Array[] = [];
  const adapter: PeerTransportAdapter & { callbacks?: PeerTransportCallbacks } = {
    kind: "lan",
    isOpen: true,
    async connect(_url, callbacks) {
      this.callbacks = callbacks;
    },
    disconnect() {
      (this as { isOpen: boolean }).isOpen = false;
    },
    canSend() {
      return true;
    },
    sendFrame(bytes) {
      sentFrames.push(new Uint8Array(bytes));
    },
  };
  const peer = new ConnektClient({
    lan: { url: "ws://mock/ws" },
    advanced: {
      persistIdentity: false,
      autoReconnect: false,
      transportAdapter: adapter,
    },
  });
  let stateSiblingCalls = 0;
  let peersSiblingCalls = 0;
  let msgSiblingCalls = 0;
  peer.onStateChanged(() => {
    throw new Error("boom-state");
  });
  peer.onStateChanged(() => {
    stateSiblingCalls += 1;
  });
  peer.onPeersChanged(() => {
    throw new Error("boom-peer-list");
  });
  peer.onPeersChanged(() => {
    peersSiblingCalls += 1;
  });
  peer.channel("chat").onMessage(() => {
    throw new Error("boom-peer-msg");
  });
  peer.channel("chat").onMessage(() => {
    msgSiblingCalls += 1;
  });
  peer.channel("sync_boom").onStream(() => {
    throw new Error("sync-peer-stream-boom");
  });

  try {
    const p = peer.connect();
    await new Promise((r) => setTimeout(r, 10));
    adapter.callbacks!.onFrame(
      encodeFrame(
        makeFrame({
          frameType: FrameType.HELLO_ACK,
          headerObj: {
            hub_id: "hub-c2",
            hub_version: "0.3.0",
            accepted_peer_id: peer.peerId,
            heartbeat_interval_ms: 60_000,
          },
        }),
      ),
    );
    await p;
    assert.ok(stateSiblingCalls >= 2, "sibling onStateChanged listener must receive connecting & connected");

    adapter.callbacks!.onFrame(
      encodeFrame(makeFrame({ frameType: FrameType.PEER_LIST, headerObj: { peers: [] } })),
    );
    assert.equal(peersSiblingCalls, 1, "sibling onPeersChanged listener must still run");

    adapter.callbacks!.onFrame(
      encodeFrame(
        makeFrame({
          frameType: FrameType.DATA,
          headerObj: { src: "dev/1", dst: peer.peerId, ch: "chat" },
          payload: new TextEncoder().encode("hello"),
        }),
      ),
    );
    assert.equal(msgSiblingCalls, 1, "sibling onMessage listener must still run");

    adapter.callbacks!.onFrame(
      encodeFrame(
        makeFrame({
          frameType: FrameType.STREAM_OPEN,
          streamId: 40,
          headerObj: { src: "dev/1", dst: peer.peerId, ch: "sync_boom" },
        }),
      ),
    );
    assert.ok(
      sentFrames.some((b) => {
        const f = decodeFrame(b);
        return f.frameType === FrameType.STREAM_CLOSE && f.streamId === 40;
      }),
      "synchronous throw in Peer onStream must cancel inbound stream cleanly",
    );
  } finally {
    peer.disconnect();
    console.warn = origWarn;
  }
});

test("Control reconnect drops old handler results and a later peer_list replaces the cache", async () => {
  const orig = globalThis.WebSocket;
  const sockets: TestSocket[] = [];
  class TestSocket extends EventTarget {
    static OPEN = 1;
    readyState = 1;
    sent: string[] = [];

    constructor() {
      super();
      sockets.push(this);
      queueMicrotask(() => this.receive({ event: "peer_list", peers: [{ peer_id: "initial" }] }));
    }

    receive(msg: object) {
      this.dispatchEvent(new MessageEvent("message", { data: JSON.stringify(msg) }));
    }

    send(data: string) { this.sent.push(data); }
    close() { this.readyState = 3; }
  }
  globalThis.WebSocket = TestSocket as unknown as typeof WebSocket;
  const client = new HubControl();
  const gate = Promise.withResolvers<void>();
  client.channel("job").onRequest(async (req) => {
    await gate.promise;
    if (req.reqId === 2) throw new Error("old failure");
    return "ok";
  });
  const request = (req_id: number) => ({ event: "request", req_id, src: "device", ch: "job" });
  try {
    await client.connect();
    sockets[0].receive(request(1));
    sockets[0].receive(request(2));
    client.close();
    await client.connect();
    sockets[1].receive({ event: "peer_list", peers: [{ peer_id: "recovered" }] });
    assert.deepEqual(client.peers.map((p) => p.peer_id), ["recovered"]);
    gate.resolve();
    sockets[1].receive(request(3));
    await new Promise((resolve) => setImmediate(resolve));
    const actions = sockets.map(socket => socket.sent.map(s => JSON.parse(s)));
    assert.deepEqual(actions.map(list => list.map(m => m.action)), [["subscribe"], ["subscribe", "respond"]]);
    assert.equal(actions[1][1].req_id, 3);
    const changes: number[] = [];
    client.onPeersChanged(peers => changes.push(peers.length));
    sockets[0].dispatchEvent(new Event("close"));
    assert.equal(client.peers.length, 1, "old connection cannot evict a recovered client");
    sockets[1].dispatchEvent(new Event("close"));
    assert.deepEqual(client.peers, []);
    assert.deepEqual(changes, [0]);
  } finally {
    client.close();
    globalThis.WebSocket = orig;
  }
});

test("a failed file registration or cancellation releases both handlers", async t => {
  const srv = await startMockControlServer(conn => conn.sendText('{"event":"peer_list","peers":[]}'));
  const client = new HubControl({ baseUrl: srv.baseUrl });
  t.after(async () => { client.close(); await srv.close(); });
  await client.connect();
  const channel = client.channel("docs");
  const register = () => channel.onFile(file => file.reject());
  let failAt = 1;
  const send = t.mock.method(WebSocket.prototype, "send", () => {
    if (--failAt <= 0) throw new Error("socket lost");
  });
  assert.throws(register, /socket lost/);
  failAt = 2;
  assert.throws(register, /socket lost/);
  failAt = 3;
  const subscription = register();
  assert.throws(() => subscription.cancel(), /socket lost/);
  send.mock.restore();
  register().cancel();
});

test("A rejected control upgrade distinguishes an invalid token from an offline Hub", async () => {
  const mock = http.createServer((_req, res) => {
    res.writeHead(401);
    res.end("unauthorized");
  });
  await new Promise<void>((resolve) => mock.listen(0, "127.0.0.1", resolve));
  const addr = mock.address();
  assert.ok(addr && typeof addr !== "string");
  const token = "never-echo-this";
  const client = new HubControl({ baseUrl: `http://127.0.0.1:${addr.port}`, token });
  try {
    await assert.rejects(client.connect(2_000), (err: unknown) =>
      err instanceof ConnektError && err.code === "UNAUTHORIZED" &&
      err.message.includes("401") && !err.message.includes(token));
    await assert.rejects(client.health(), { code: "UNAUTHORIZED" });
  } finally {
    client.close();
    await new Promise<void>((resolve) => mock.close(() => resolve()));
  }
  await assert.rejects(client.connect(2_000), { code: "PEER_OFFLINE" });
  await assert.rejects(client.health(), { code: "PEER_OFFLINE" });
});

test("An uncaught exception in a Node host reaps its managed child", { skip: process.platform === "win32" }, async () => {
  const { spawn } = await import("node:child_process");
  const temp = fs.mkdtempSync(path.join(os.tmpdir(), "connekt-parent-exit-"));
  const procFile = path.join(temp, "pid");
  const script = path.join(temp, "child");
  const srv = await startMockControlServer((conn) => {
    conn.sendText(JSON.stringify({ event: "peer_list", peers: [] }));
  });
  writeMockDaemon(
    script,
    `echo $$ > ${shQuote(procFile)}\nprintf '%s\\n' ${shQuote(makeReadyJson(srv.baseUrl))}\nexec sleep 30\n`,
  );
  const sidecar = new URL("../src/sidecar.ts", import.meta.url);
  const source = `import { spawnDaemon } from ${JSON.stringify(sidecar.href)};
    await spawnDaemon({ binaryPath: ${JSON.stringify(script)} });
    throw new Error("crashed-after-ready");`;
  const host = spawn(process.execPath, ["--experimental-strip-types", "--input-type=module", "-e", source], {
    stdio: ["ignore", "ignore", "pipe"],
  });
  let stderr = "";
  host.stderr.on("data", (chunk) => { stderr += chunk; });
  let pid = 0;
  try {
    const code = await new Promise<number | null>((resolve, reject) => {
      host.once("close", resolve);
      host.once("error", reject);
    });
    assert.equal(code, 1);
    assert.match(stderr, /crashed-after-ready/);
    pid = Number(fs.readFileSync(procFile, "utf8").trim());
    for (let i = 0; i < 50 && isProcessAlive(pid); i++) {
      await new Promise((r) => setTimeout(r, 20));
    }
    assert.equal(isProcessAlive(pid), false);
  } finally {
    if (pid > 0 && isProcessAlive(pid)) process.kill(pid, "SIGKILL");
    await srv.close();
    fs.rmSync(temp, { recursive: true, force: true });
  }
});

test("HTTP operations time out even if the Hub sent headers but stalled in the body", { timeout: 4000 }, async () => {
  const server = http.createServer((_req, res) => {
    res.writeHead(200, { "content-type": "application/json" });
    res.write("{");
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const addr = server.address();
  assert.ok(addr && typeof addr !== "string");
  const client = new HubControl({ baseUrl: `http://127.0.0.1:${addr.port}`, defaultTimeoutMs: 100 });
  try {
    await Promise.all([
      assert.rejects(client.health(), { code: "TIMEOUT" }),
      assert.rejects(client.refreshPeers(), { code: "TIMEOUT" }),
      assert.rejects(client.channel("job").sendTo("phone", "ping"), { code: "TIMEOUT" }),
      assert.rejects(client.channel("job").requestTo("phone", "ping", 50), { code: "TIMEOUT" }),
    ]);
  } finally {
    client.close();
    server.closeAllConnections();
    await new Promise<void>((resolve) => server.close(() => resolve()));
  }
});
