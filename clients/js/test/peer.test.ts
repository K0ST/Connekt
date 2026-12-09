import assert from "node:assert/strict";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import {
  HubControl,
  ConnektError as ControlError,
  Payload as ControlPayload,
  Target as ControlTarget,
} from "../src/control.ts";
import {
  Connekt,
  ConnektError as PeerError,
  ConnektClient,
  Payload as PeerPayload,
  resolveHubUrl,
  Target as PeerTarget,
  type ConnectionInfo,
  type IncomingMessage,
  type PeerTransportAdapter,
  type PeerTransportCallbacks,
} from "../src/client.ts";
import {
  decodeFrame,
  encodeFrame,
  FLAG_IS_ERROR,
  FrameType,
  isFrameError,
  makeFrame,
  parseFrameHeader,
} from "../src/protocol.ts";
import { spawnDaemon } from "../src/sidecar.ts";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const DAEMON_BIN = path.resolve(__dirname, "../../../server/target/debug/connekt-hub");

async function waitFor(cond: () => boolean, timeoutMs = 4_000): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (cond()) return;
    await new Promise((r) => setTimeout(r, 20));
  }
  throw new Error(`Condition not met within ${timeoutMs}ms`);
}

test("Peer and Control entrypoints share identical value types and CK v1 codec roundtrips", () => {
  assert.strictEqual(PeerPayload, ControlPayload);
  assert.strictEqual(PeerError, ControlError);
  assert.strictEqual(PeerTarget.PC, "pc");
  assert.strictEqual(PeerTarget.ALL, "*");
  assert.strictEqual(ControlTarget.PC, "pc");
  assert.strictEqual(ControlTarget.ALL, "*");

  const jsonPayload = PeerPayload.json({ ok: true, n: 42 });
  assert.deepEqual(jsonPayload.json(), { ok: true, n: 42 });
  assert.strictEqual(PeerPayload.EMPTY.isEmpty, true);

  const frame = makeFrame({
    frameType: FrameType.RESP,
    flags: FLAG_IS_ERROR,
    reqId: 99,
    streamId: 7,
    headerObj: { src: "web:a", dst: "pc", ch: "rpc", err_code: "HANDLER_ERROR", err_msg: "boom" },
    payload: new Uint8Array([1, 2, 3, 4]),
  });
  const encoded = encodeFrame(frame);
  assert.strictEqual(encoded[0], 0x43); // 'C'
  assert.strictEqual(encoded[1], 0x4b); // 'K'
  const decoded = decodeFrame(encoded);
  assert.strictEqual(decoded.frameType, FrameType.RESP);
  assert.strictEqual(decoded.reqId, 99);
  assert.strictEqual(decoded.streamId, 7);
  assert.strictEqual(isFrameError(decoded), true);
  assert.deepEqual(Array.from(decoded.payload), [1, 2, 3, 4]);
  const hdr = parseFrameHeader<{ ch: string; err_code: string }>(decoded);
  assert.strictEqual(hdr.ch, "rpc");
  assert.strictEqual(hdr.err_code, "HANDLER_ERROR");
});

test("H5 Peer offline guards and URL resolution work cleanly before connect()", async () => {
  assert.strictEqual(resolveHubUrl(" ws://192.168.1.10:9527/ws "), "ws://192.168.1.10:9527/ws");
  assert.strictEqual(resolveHubUrl(), null);

  const peer = new ConnektClient({ advanced: { persistIdentity: false } });
  const ch = peer.channel("chat");
  assert.strictEqual(peer.isConnected, false);
  assert.deepEqual(peer.state, { status: "disconnected" });
  assert.strictEqual(ch.post("hello"), false);
  await assert.rejects(
    () => ch.send("hello"),
    (err: unknown) => err instanceof PeerError && err.code === "PEER_OFFLINE",
  );
  await assert.rejects(
    () => ch.request("ping"),
    (err: unknown) => err instanceof PeerError && err.code === "PEER_OFFLINE",
  );
  assert.throws(
    () => ch.openStream(),
    (err: unknown) => err instanceof PeerError && err.code === "PEER_OFFLINE",
  );
});

test("End-to-end: H5 Peers <-> PC Control DATA, P2P RPC, and 0-RTT binary Blob streams", async () => {
  const daemon = await spawnDaemon({
    binaryPath: DAEMON_BIN,
    transports: ["lan"],
    enableUdpDiscovery: false,
    enableBonjour: false,
  });

  const peerB = new ConnektClient({
    appName: "WebPeerB",
    packageName: "test.h5.b",
    advanced: {
      persistIdentity: false,
      autoReconnect: false,
    },
  });

  // Register singleton handlers BEFORE Connekt.connect() to verify pre-connect preservation!
  const singletonMsgs: IncomingMessage[] = [];
  const subSingletonMsg = Connekt.channel("chat").onMessage((m) => singletonMsgs.push(m));
  const subSingletonRpc = Connekt.channel("math").onRequest((req) => {
    const { a, b } = req.payload.json<{ a: number; b: number }>();
    if (b === 0) throw new PeerError("INVALID_REQUEST", "division by zero");
    return PeerPayload.json({ sum: a + b });
  });

  let receivedBlobOnA: { meta: Record<string, string>; bytes: Uint8Array } | null = null;
  const subSingletonStream = Connekt.channel("file_drop").onStream(async (stream) => {
    if (stream.meta.reject === "yes") {
      stream.reject("too large");
      return;
    }
    const blob = await stream.readToBlob();
    receivedBlobOnA = {
      meta: stream.meta,
      bytes: new Uint8Array(await blob.arrayBuffer()),
    };
  });

  const pcReceivedMsgs: Array<{ src: string; text: string }> = [];
  const subPcMsg = daemon.client.channel("chat").onMessage((m) => {
    pcReceivedMsgs.push({ src: m.src, text: m.text });
  });
  const subPcRpc = daemon.client.channel("echo").onRequest((req) => {
    return `pc:${req.text}`;
  });

  const pcFile: { meta?: Record<string, string>; bytes?: Uint8Array } = {};
  const subPcStream = daemon.client.channel("file_drop").onStream(async (stream) => {
    pcFile.meta = stream.meta;
    const chunks: Uint8Array[] = [];
    for await (const c of stream) {
      chunks.push(c.bytes);
    }
    const total = chunks.reduce((acc, c) => acc + c.byteLength, 0);
    const merged = new Uint8Array(total);
    let offset = 0;
    for (const c of chunks) {
      merged.set(c, offset);
      offset += c.byteLength;
    }
    pcFile.bytes = merged;
  });

  try {
    // Connect both H5 Peers (singleton Connekt + standalone peerB) to real connekt-hub /ws
    await Connekt.connect({
      lan: { url: daemon.ready.device_ws_url },
      appName: "WebPeerA",
      packageName: "test.h5.a",
      advanced: {
        persistIdentity: false,
        autoReconnect: false,
      },
    });
    await peerB.connect(daemon.ready.device_ws_url);

    const control2 = new HubControl({ baseUrl: daemon.ready.http_url });
    try {
      await control2.connect();
      await waitFor(() => daemon.client.peers.length === 2 && peerB.peers.length === 2);

      const webPeerAInfo = daemon.client.peers.find((p) => p.peer_id === Connekt.peerId);
      assert.ok(webPeerAInfo, "Connekt singleton should appear in daemon peers");
      assert.strictEqual(webPeerAInfo.platform, "web");
      assert.strictEqual(webPeerAInfo.active_transport, "lan");
      assert.strictEqual(webPeerAInfo.app_name, "WebPeerA");

      const health = await control2.health();
      assert.strictEqual(health.online_peers, 2);
      assert.strictEqual(health.transports.usbmux?.enabled, false);
      assert.strictEqual(health.transports.bonjour?.enabled, false);
    } finally {
      control2.close();
    }

    // 1. Peer -> PC unidirectional post & send
    assert.strictEqual(Connekt.channel("chat").post("hello-from-web-a"), true);
    await peerB.channel("chat").send("hello-from-web-b");
    await waitFor(() => pcReceivedMsgs.length === 2);
    assert.ok(pcReceivedMsgs.some((m) => m.src === Connekt.peerId && m.text === "hello-from-web-a"));
    assert.ok(pcReceivedMsgs.some((m) => m.src === peerB.peerId && m.text === "hello-from-web-b"));

    // 2. Peer -> PC RPC
    const echoResp = await peerB.channel("echo").request("ping-h5");
    assert.strictEqual(echoResp.text, "pc:ping-h5");
    assert.equal((await peerB.channel("echo").request()).text, "pc:");
    assert.equal((await peerB.channel("echo").requestTo(PeerTarget.PC, "explicit", 1000)).text, "pc:explicit");
    // Connected controls that only listen for DATA must not stall an unhandled request.
    await assert.rejects(
      () => peerB.channel("no-pc-handler").request("ping", 1000),
      (err: unknown) => err instanceof PeerError && err.code === "NO_HANDLER",
    );

    // 3. Peer <-> Peer direct P2P DATA + RPC + error propagation
    const chat = peerB.channel("chat");
    await chat.sendTo(Connekt.peerId, "direct-p2p");
    await waitFor(() => singletonMsgs.some((m) => m.text === "direct-p2p"));
    assert.strictEqual(singletonMsgs[0].src, peerB.peerId);
    assert.equal(chat.postTo(Connekt.peerId, "direct-post"), true);
    assert.equal(chat.postTo([Connekt.peerId, PeerTarget.PC], "group-post"), true);
    await chat.sendTo([Connekt.peerId, PeerTarget.PC], "group-send");
    await chat.broadcast("broadcast");
    await waitFor(() => singletonMsgs.length >= 5 && pcReceivedMsgs.length >= 5);
    assert.deepEqual(singletonMsgs.map((msg) => msg.text).sort(),
      ["broadcast", "direct-p2p", "direct-post", "group-post", "group-send"]);
    assert.deepEqual(pcReceivedMsgs.slice(2).map((msg) => msg.text).sort(),
      ["broadcast", "group-post", "group-send"]);

    const sumResp = await peerB
      .channel("math")
      .requestTo(Connekt.peerId, PeerPayload.json({ a: 19, b: 23 }));
    assert.deepEqual(sumResp.json(), { sum: 42 });

    await assert.rejects(
      () => peerB.channel("math").requestTo(Connekt.peerId, PeerPayload.json({ a: 1, b: 0 })),
      (err: unknown) =>
        err instanceof PeerError &&
        err.code === "INVALID_REQUEST" &&
        err.message.includes("division by zero"),
    );

    // 4. PC -> Peer RPC (using handler registered BEFORE Connekt.connect())
    const pcRpcResp = await daemon.client
      .channel("math")
      .requestTo(Connekt.peerId, PeerPayload.json({ a: 100, b: 23 }));
    assert.deepEqual(pcRpcResp.json(), { sum: 123 });

    // 5. Peer -> Peer 0-RTT Binary Blob Stream (200 KiB > 3 chunks)
    const sampleBytes = new Uint8Array(200 * 1024);
    for (let i = 0; i < sampleBytes.length; i++) {
      sampleBytes[i] = (i * 31 + 17) & 0xff;
    }
    const sampleBlob = new Blob([sampleBytes], { type: "application/octet-stream" });

    const p2pOut = peerB.channel("file_drop").openStream(Connekt.peerId, {
      filename: "sample.bin",
      mime: "application/octet-stream",
    });
    const written = await p2pOut.writeFromBlob(sampleBlob);
    assert.strictEqual(written, sampleBytes.byteLength);
    p2pOut.close();

    await waitFor(() => receivedBlobOnA !== null);
    assert.strictEqual(receivedBlobOnA!.meta.filename, "sample.bin");
    assert.strictEqual(receivedBlobOnA!.bytes.byteLength, sampleBytes.byteLength);
    assert.deepEqual(receivedBlobOnA!.bytes, sampleBytes);

    // 6. Early stream reject propagates STREAM_REJECTED to sender
    const rejectedOut = peerB.channel("file_drop").openStream(Connekt.peerId, {
      filename: "huge.bin",
      reject: "yes",
    });
    await waitFor(() => rejectedOut.isClosed);
    await assert.rejects(
      () => rejectedOut.write("more-data"),
      (err: unknown) => err instanceof PeerError && err.code === "STREAM_REJECTED",
    );

    // 7. Peer -> PC Control 0-RTT binary stream
    const pcOut = Connekt.channel("file_drop").openStream(PeerTarget.PC, {
      filename: "to-pc.bin",
      size: String(sampleBytes.byteLength),
    });
    await pcOut.write(sampleBytes);
    pcOut.close();

    await waitFor(() => pcFile.bytes !== undefined);
    assert.strictEqual(pcFile.meta?.filename, "to-pc.bin");
    assert.deepEqual(pcFile.bytes, sampleBytes);

    // 8. Clean disconnect removes peers from Hub
    peerB.disconnect();
    Connekt.disconnect();
    await waitFor(() => daemon.client.peers.length === 0);
  } finally {
    subSingletonMsg.cancel();
    subSingletonRpc.cancel();
    subSingletonStream.cancel();
    subPcMsg.cancel();
    subPcRpc.cancel();
    subPcStream.cancel();
    peerB.disconnect();
    Connekt.disconnect();
    await daemon.stop();
  }
});

test("Named and default Hubs isolate requests, broadcasts and control clients", async () => {
  const start = (appId?: string) => spawnDaemon({
    appId, binaryPath: DAEMON_BIN, transports: ["lan"], enableUdpDiscovery: false, enableBonjour: false,
  });
  const ids = ["alpha + one", "beta", ""];
  const hubs: Awaited<ReturnType<typeof start>>[] = [];
  const peers = ids.map((appId) => new ConnektClient({
    appId: appId || undefined, advanced: { persistIdentity: false, autoReconnect: false },
  }));
  const received: string[][] = ids.map(() => []);
  try {
    for (const id of ids) hubs.push(await start(id ? ` ${id} ` : undefined));
    for (const [i, hub] of hubs.entries()) {
      assert.equal(hub.ready.app_id ?? "", ids[i]);
      hub.client.channel("same").onRequest((req) => `${i}:${req.text}`);
      peers[i].channel("notice").onMessage((m) => received[i].push(m.text));
      await peers[i].connect(hub.ready.device_ws_url);
    }
    await Promise.all(hubs.map(async (hub, i) => {
      assert.deepEqual((await hub.client.refreshPeers()).map((p) => p.peer_id), [peers[i].peerId]);
      assert.equal(await hub.client.channel("notice").broadcast(String(i)), 1);
      assert.equal((await peers[i].channel("same").request("hello")).text, `${i}:hello`);
      for (const id of ids.filter((id) => id !== ids[i])) {
        const wrong = new ConnektClient({ appId: id, advanced: { autoReconnect: false, persistIdentity: false } });
        const control = new HubControl({ baseUrl: hub.ready.http_url, appId: id });
        try {
          await assert.rejects(wrong.connect(hub.ready.device_ws_url));
          await assert.rejects(control.refreshPeers(), { code: "APP_ID_MISMATCH" });
          await assert.rejects(control.connect(), { code: "APP_ID_MISMATCH" });
        } finally {
          wrong.disconnect();
          control.close();
        }
      }
      assert.deepEqual(hub.client.peers.map((p) => p.peer_id), [peers[i].peerId]);
    }));
    await waitFor(() => received.every((messages) => messages.length > 0));
    assert.deepEqual(received, [["0"], ["1"], ["2"]]);
  } finally {
    peers.forEach((p) => p.disconnect());
    await Promise.all(hubs.map((hub) => hub.stop()));
  }
});

test("onConnectionChanged emits immediately on subscribe, tracks transitions and recovery, and supports unsub() and cancel()", async (t) => {
  const warn = t.mock.method(console, "warn", () => {});
  let callbacks: PeerTransportCallbacks | undefined;
  let open = false;
  const adapter: PeerTransportAdapter = {
    kind: "lan",
    get isOpen() { return open; },
    async connect(_url, cb) {
      callbacks = cb;
      open = true;
    },
    disconnect() {
      open = false;
    },
    sendFrame() {},
    canSend() { return open; },
  };
  const client = new ConnektClient({
    lan: { url: "ws://mock/ws" },
    advanced: { persistIdentity: false, autoReconnect: true, maxReconnectDelayMs: 5_000, transportAdapter: adapter },
  });
  const events: ConnectionInfo[] = [];
  const throwingUnsub = client.onConnectionChanged(() => {
    throw new Error("listener error");
  });
  const unsub: () => void = client.onConnectionChanged((info) => events.push(info));
  const subEvents: ConnectionInfo[] = [];
  const sub = client.onConnectionChanged((info) => subEvents.push(info));

  // Immediate snapshot upon subscription.
  assert.equal(events.length, 1);
  assert.equal(events[0].status, "disconnected");
  assert.equal(events[0].active, null);
  assert.deepEqual(events[0].blocked, ["usb"]);
  assert.deepEqual(events[0].paths, []);
  assert.ok(warn.mock.callCount() >= 1);

  const connecting = client.connect();
  await new Promise((r) => setTimeout(r, 10));
  callbacks!.onFrame(
    encodeFrame(
      makeFrame({
        frameType: FrameType.HELLO_ACK,
        headerObj: { accepted_peer_id: client.peerId, hub_id: "hub-1", heartbeat_interval_ms: 10_000 },
      }),
    ),
  );
  await connecting;

  // Drop transport while autoReconnect is true -> should transition directly to recovering.
  open = false;
  callbacks!.onClose("dropped");

  // Unsubscribe first handle by calling it directly, second via .cancel().
  throwingUnsub();
  unsub();
  unsub(); // idempotent
  client.disconnect();
  sub.cancel();
  sub.cancel(); // idempotent

  assert.deepEqual(events.map((e) => e.status), ["disconnected", "connecting", "connected", "recovering"]);
  assert.equal(events[2].active, "lan");
  assert.equal(events[2].paths.length, 1);
  assert.equal(events[2].paths[0].transport, "lan");
  assert.equal(events[2].paths[0].healthy, true);
  assert.equal(events[3].reason, "all_links_lost");
  assert.deepEqual(events[3].paths, []);
  assert.deepEqual(subEvents.map((e) => e.status), ["disconnected", "connecting", "connected", "recovering", "disconnected"]);

  // Singleton Connekt facade also emits immediately and unsubscribes cleanly.
  Connekt.disconnect();
  const singletonEvents: ConnectionInfo[] = [];
  const stopSingleton: () => void = Connekt.onConnectionChanged((info) => singletonEvents.push(info));
  assert.equal(singletonEvents.length, 1);
  assert.equal(singletonEvents[0].status, "disconnected");
  stopSingleton();
});
