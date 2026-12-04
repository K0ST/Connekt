import test from "node:test";
import assert from "node:assert/strict";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { Payload, Target, spawnDaemon } from "../src/sidecar.ts";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const DAEMON_BIN = path.resolve(__dirname, "../../../pc/target/debug/adbcom-daemon");

/** Encodes a v1 adbcom binary frame matching `docs/protocol.md`. */
function encodeFrame(
  frameType: number,
  headerObj: Record<string, unknown> | null,
  payload: Uint8Array = new Uint8Array(0),
  reqId = 0,
  flags = 0,
): Uint8Array {
  const hdrBytes = headerObj ? new TextEncoder().encode(JSON.stringify(headerObj)) : new Uint8Array(0);
  const out = new Uint8Array(19 + hdrBytes.length + payload.length);
  const view = new DataView(out.buffer);
  out[0] = 0x41; // 'A'
  out[1] = 0x43; // 'C'
  out[2] = 0x01; // version
  out[3] = frameType;
  out[4] = flags;
  view.setUint32(5, reqId, false);
  view.setUint32(9, 0, false);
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
  return { type: buf[3], flags: buf[4], reqId: view.getUint32(5, false), header, payload };
}

test("TypeScript Sidecar client spawns adbcom-daemon on ephemeral port and runs full bidirectional flow", async () => {
  const managed = await spawnDaemon({
    binaryPath: DAEMON_BIN,
    listen: "127.0.0.1:0",
    noAdb: true,
    noUdpDiscovery: true,
  });

  try {
    const { client, ready } = managed;
    const health = await client.health();
    assert.equal(health.status, "ok");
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
    const reply = await echoCh.request(peerId, "hello-from-ts");
    assert.equal(reply.text, "device-echo:hello-from-ts");

    // 1b. PC -> Target.ALL broadcast via channel handle.
    const delivered = await client.channel("notice").send(Target.ALL, Payload.of("hello-all"));
    assert.equal(delivered, 1);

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
      .send([peerId, peerId, "offline/peer"], "hello-subset");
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

    devWs.close();
    await Promise.all(devReplies);
  } finally {
    await managed.stop();
  }
});
