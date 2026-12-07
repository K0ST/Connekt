import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { ConnektError, Payload, Target } from "../src/hub.ts";
import { spawnDaemon } from "../src/sidecar.ts";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const DAEMON_BIN = path.resolve(__dirname, "../../../server/target/debug/connekt-hub");

/** Encodes a v1 connekt binary frame matching `docs/protocol.md`. */
function encodeFrame(
  frameType: number,
  headerObj: Record<string, unknown> | null,
  payload: Uint8Array = new Uint8Array(0),
  reqId = 0,
  flags = 0,
  streamId = 0,
): Uint8Array {
  const hdrBytes = headerObj ? new TextEncoder().encode(JSON.stringify(headerObj)) : new Uint8Array(0);
  const out = new Uint8Array(19 + hdrBytes.length + payload.length);
  const view = new DataView(out.buffer);
  out[0] = 0x43; // 'C'
  out[1] = 0x4b; // 'K'
  out[2] = 0x01; // version
  out[3] = frameType;
  out[4] = flags;
  view.setUint32(5, reqId, false);
  view.setUint32(9, streamId, false);
  view.setUint16(13, hdrBytes.length, false);
  view.setUint32(15, payload.length, false);
  out.set(hdrBytes, 19);
  out.set(payload, 19 + hdrBytes.length);
  return out;
}

function decodeFrame(buf: Uint8Array): {
  type: number;
  flags: number;
  reqId: number;
  streamId: number;
  header: Record<string, unknown>;
  payload: Uint8Array;
} {
  const view = new DataView(buf.buffer, buf.byteOffset, buf.byteLength);
  const headerLen = view.getUint16(13, false);
  const payloadLen = view.getUint32(15, false);
  const header = headerLen
    ? JSON.parse(new TextDecoder().decode(buf.subarray(19, 19 + headerLen)))
    : {};
  const payload = buf.subarray(19 + headerLen, 19 + headerLen + payloadLen);
  return {
    type: buf[3],
    flags: buf[4],
    reqId: view.getUint32(5, false),
    streamId: view.getUint32(9, false),
    header,
    payload,
  };
}

test("Node Hub uses an ephemeral port and exchanges messages and streams in both directions", { timeout: 15000 }, async () => {
  const managed = await spawnDaemon({
    binaryPath: DAEMON_BIN,
    listen: "127.0.0.1:0",
    noAdb: true,
    noUsbmux: true,
    noUdpDiscovery: true,
  });

  try {
    const { client, ready } = managed;
    const health = await client.health();
    assert.equal(health.status, "ok");
    assert.equal(ready.web_ui, health.web_ui);
    assert.equal(ready.lan_control, false);
    assert.deepEqual(ready.lan_urls, []);
    assert.equal(health.online_peers, 0);

    // Connect a simulated Android device to the daemon's `/ws` LAN endpoint.
    const devWs = new WebSocket(ready.device_ws_url);
    devWs.binaryType = "arraybuffer";
    await new Promise<void>((resolve, reject) => {
      devWs.addEventListener("open", () => resolve());
      devWs.addEventListener("error", (e) => reject(e));
    });

    const peerOnlinePromise = new Promise<string>((resolve) => {
      const sub = client.onPeersChanged((peers) => {
        if (peers.length === 1) {
          sub.cancel();
          resolve(peers[0].peer_id);
        }
      });
    });

    // Device responds to incoming REQ on channel `echo`.
    const devReplies: Promise<void>[] = [];
    devWs.addEventListener("message", (ev) => {
      const frame = decodeFrame(new Uint8Array(ev.data as ArrayBuffer));
      if (frame.type === 0x11 && frame.header.ch === "echo") {
        const replyPayload = new TextEncoder().encode(
          "device-echo:" + new TextDecoder().decode(frame.payload),
        );
        devWs.send(
          encodeFrame(
            0x12,
            { src: "tsdev/com.demo", dst: "pc", ch: "echo" },
            replyPayload,
            frame.reqId,
          ),
        );
      }
    });

    // Send HELLO from simulated Android device.
    devWs.send(
      encodeFrame(0x01, {
        peer_id: "tsdev/com.demo",
        device_id: "dev-ts",
        package_name: "com.demo",
        app_name: "TS Test App",
        process_name: "com.demo",
        pid: 101,
        platform: "android",
        model: "Pixel",
        manufacturer: "Google",
        os_version: "15",
        transport: "lan",
        sdk_version: "0.1.0",
      }),
    );

    const peerId = await peerOnlinePromise;
    assert.equal(peerId, "tsdev/com.demo");

    // 1. PC -> Device RPC via channel handle returns unified Payload.
    const echoCh = client.channel("echo");
    const reply = await echoCh.requestTo(peerId, "hello-from-ts");
    assert.equal(reply.text, "device-echo:hello-from-ts");
    assert.equal((await echoCh.requestTo(peerId)).text, "device-echo:");

    // 1b. One recipient, explicit broadcast, and a runtime destination.
    const notice = client.channel("notice");
    assert.equal(await notice.sendTo(peerId, "hello-one"), 1);
    assert.equal(await notice.broadcast(Payload.of("hello-all")), 1);
    const destination = Target.ALL;
    assert.equal(await notice.sendTo(destination, "hello-dynamic"), 1);

    // 1c. PC -> Multi-target array send (dedups & skips offline targets cleanly).
    const devGotNotice = new Promise<string>((resolve) => {
      const handler = (ev: MessageEvent) => {
        const frame = decodeFrame(new Uint8Array(ev.data as ArrayBuffer));
        if (frame.type === 0x10 && frame.header.ch === "notice") {
          const text = new TextDecoder().decode(frame.payload);
          if (text === "hello-subset") {
            devWs.removeEventListener("message", handler);
            resolve(text);
          }
        }
      };
      devWs.addEventListener("message", handler);
    });
    const deliveredSubset = await client
      .channel("notice")
      .sendTo([peerId, peerId, "offline/peer"], "hello-subset");
    assert.equal(deliveredSubset, 1);
    assert.equal(await devGotNotice, "hello-subset");

    // 2. Device -> PC unidirectional DATA via channel handle.
    const logCh = client.channel("log");
    const gotLog = new Promise<string>((resolve) => {
      const sub = logCh.onMessage((m) => {
        sub.cancel();
        resolve(`${m.src}:${m.text}`);
      });
    });
    devWs.send(
      encodeFrame(
        0x10,
        { src: peerId, dst: "pc", ch: "log" },
        new TextEncoder().encode("log-line-1"),
      ),
    );
    assert.equal(await gotLog, "tsdev/com.demo:log-line-1");

    // 3. Device -> PC RPC handled by TS client `onRequest`.
    const mockCh = client.channel("mock");
    const reqSub = mockCh.onRequest((req) => `mocked:${req.text}`);
    // The device uses a different socket. Wait until the Hub processed our registration.
    assert.equal((await echoCh.requestTo(peerId, "rpc-ready")).text, "device-echo:rpc-ready");
    const devGotResp = new Promise<string>((resolve) => {
      const handler = (ev: MessageEvent) => {
        const frame = decodeFrame(new Uint8Array(ev.data as ArrayBuffer));
        if (frame.type === 0x12 && frame.reqId === 77) {
          devWs.removeEventListener("message", handler);
          resolve(new TextDecoder().decode(frame.payload));
        }
      };
      devWs.addEventListener("message", handler);
    });
    devWs.send(
      encodeFrame(
        0x11,
        { src: peerId, dst: "pc", ch: "mock" },
        new TextEncoder().encode("/api/user"),
        77,
      ),
    );
    assert.equal(await devGotResp, "mocked:/api/user");
    reqSub.cancel();

    // 4. PC -> Device binary streaming (`openStream` + `write` + `close`).
    const devStreamReceived = new Promise<{ meta: Record<string, unknown>; text: string }>((resolve) => {
      let sid = 0;
      let meta: Record<string, unknown> = {};
      const chunks: Uint8Array[] = [];
      const handler = (ev: MessageEvent) => {
        const frame = decodeFrame(new Uint8Array(ev.data as ArrayBuffer));
        if (frame.type === 0x20 && frame.header.ch === "ts_stream") {
          sid = frame.streamId;
          meta = (frame.header.meta as Record<string, unknown>) ?? {};
        } else if (frame.type === 0x21 && frame.streamId === sid) {
          chunks.push(new Uint8Array(frame.payload));
        } else if (frame.type === 0x22 && frame.streamId === sid) {
          devWs.removeEventListener("message", handler);
          const total = chunks.reduce((a, b) => a + b.byteLength, 0);
          const merged = new Uint8Array(total);
          let off = 0;
          for (const c of chunks) {
            merged.set(c, off);
            off += c.byteLength;
          }
          resolve({ meta, text: new TextDecoder().decode(merged) });
        }
      };
      devWs.addEventListener("message", handler);
    });
    const outStream = client.channel("ts_stream").openStream(peerId, { name: "hello.txt" });
    await outStream.write("chunk-1:");
    await outStream.write("chunk-2");
    outStream.close();
    const gotDown = await devStreamReceived;
    assert.deepEqual(gotDown.meta, { name: "hello.txt" });
    assert.equal(gotDown.text, "chunk-1:chunk-2");

    // 5. Device -> PC streaming (`onStream` + `for await` + early `reject` on bad meta).
    let acceptedText = "";
    const acceptedDone = new Promise<void>((resolve) => {
      const sub = client.channel("ts_up").onStream(async (stream) => {
        if (stream.meta.mime !== "text/plain") {
          stream.reject("only text/plain");
          return;
        }
        for await (const chunk of stream) {
          acceptedText += chunk.text;
        }
        sub.cancel();
        resolve();
      });
    });
    assert.equal((await echoCh.requestTo(peerId, "stream-ready")).text, "device-echo:stream-ready");

    // 5a. Send bad meta -> expect STREAM_REJECTED back at device.
    const devGotReject = new Promise<Record<string, unknown>>((resolve) => {
      const handler = (ev: MessageEvent) => {
        const frame = decodeFrame(new Uint8Array(ev.data as ArrayBuffer));
        if (frame.type === 0x22 && frame.streamId === 51) {
          devWs.removeEventListener("message", handler);
          resolve(frame.header);
        }
      };
      devWs.addEventListener("message", handler);
    });
    devWs.send(
      encodeFrame(
        0x20,
        { src: peerId, dst: "pc", ch: "ts_up", meta: { mime: "video/mp4" } },
        new Uint8Array(0),
        0,
        0,
        51,
      ),
    );
    const rejHdr = await devGotReject;
    assert.equal(rejHdr.err_code, "STREAM_REJECTED");
    assert.equal(rejHdr.err_msg, "only text/plain");

    // 5b. Send good meta -> chunks consumed cleanly via `for await` (odd client stream ID).
    devWs.send(
      encodeFrame(
        0x20,
        { src: peerId, dst: "pc", ch: "ts_up", meta: { mime: "text/plain" } },
        new Uint8Array(0),
        0,
        0,
        53,
      ),
    );
    devWs.send(encodeFrame(0x21, null, new TextEncoder().encode("partA+"), 0, 0, 53));
    devWs.send(encodeFrame(0x21, null, new TextEncoder().encode("partB"), 0, 0, 53));
    devWs.send(encodeFrame(0x22, null, new Uint8Array(0), 0, 0, 53));
    await acceptedDone;
    assert.equal(acceptedText, "partA+partB");

    devWs.close();
    await Promise.all(devReplies);
  } finally {
    await managed.stop();
  }
});

test("spawnDaemon cleanly rejects on missing binary, early exit, and startup timeout without crashing process", async () => {
  // 1. Missing binary must reject cleanly with ConnektError (never unhandled 'error' crash).
  await assert.rejects(
    async () => {
      await spawnDaemon({
        binaryPath: path.join(os.tmpdir(), "nonexistent-connekt-hub-bin-xyz"),
        startupTimeoutMs: 500,
      });
    },
    (err: unknown) => {
      assert.ok(err instanceof ConnektError);
      assert.equal(err.code, "INTERNAL_ERROR");
      assert.match(err.message, /failed to spawn/i);
      return true;
    },
  );

  // 2. Keep stderr open past the launcher's exit to reproduce delayed pipe delivery.
  const exitScript = path.join(os.tmpdir(), `connekt-exit-${process.pid}-${Date.now()}.sh`);
  fs.writeFileSync(
    exitScript,
    "#!/bin/sh\necho 'boom-early' >&2\n(sleep 0.05; echo 'last diagnostic' >&2) &\nexit 2\n",
    { mode: 0o755 },
  );
  try {
    await assert.rejects(
      async () => {
        await spawnDaemon({ binaryPath: exitScript, startupTimeoutMs: 5_000 });
      },
      (err: unknown) => {
        assert.ok(err instanceof ConnektError);
        assert.equal(err.code, "INTERNAL_ERROR");
        assert.match(err.message, /exited early \(code=2\)/i);
        assert.match(err.message, /boom-early/);
        assert.match(err.message, /last diagnostic/);
        return true;
      },
    );
  } finally {
    fs.rmSync(exitScript, { force: true });
  }

  // 3. Silent child that never emits ready JSON must hit TIMEOUT promptly and be killed.
  const hangScript = path.join(os.tmpdir(), `connekt-hang-${process.pid}-${Date.now()}.sh`);
  fs.writeFileSync(
    hangScript,
    "#!/bin/sh\nexec sleep 10\n",
    { mode: 0o755 },
  );
  try {
    const t0 = performance.now();
    await assert.rejects(
      async () => {
        await spawnDaemon({ binaryPath: hangScript, startupTimeoutMs: 80 });
      },
      (err: unknown) => {
        assert.ok(err instanceof ConnektError);
        assert.equal(err.code, "TIMEOUT");
        return true;
      },
    );
    const elapsedMs = performance.now() - t0;
    assert.ok(elapsedMs < 2_000, `startup timeout should fail promptly, took ${elapsedMs}ms`);
  } finally {
    fs.rmSync(hangScript, { force: true });
  }
});
