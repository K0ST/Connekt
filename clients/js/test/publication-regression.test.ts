import assert from "node:assert/strict";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { ConnektClient } from "../src/client.ts";
import { ConnektError, HubControl } from "../src/control.ts";
import { spawnDaemon } from "../src/sidecar.ts";
import { decodeFrame } from "../src/protocol.ts";
import { webFiles } from "../src/web-files.ts";

function memoryDirectory(failFinalWrite = false) {
  const entries = new Map<string, Blob>();
  const directory = {
    async getFileHandle(name: string, options?: {create: boolean}) {
      if (!entries.has(name)) {
        if (!options?.create) throw new DOMException("missing", "NotFoundError");
        entries.set(name, new Blob());
      }
      return {
        name,
        async isSameEntry(other: FileSystemFileHandle) { return other.name === name; },
        async getFile() { return entries.get(name)!; },
        async createWritable() {
          const parts: Uint8Array<ArrayBuffer>[] = [];
          const write = (bytes: Uint8Array) => {
            if (failFinalWrite && name === "saved.bin") throw new DOMException("quota", "QuotaExceededError");
            parts.push(new Uint8Array(bytes));
          };
          const close = () => { entries.set(name, new Blob(parts)); };
          return Object.assign(new WritableStream({ write, close }), { write, close });
        },
      };
    },
    async removeEntry(name: string) { entries.delete(name); },
  } as unknown as FileSystemDirectoryHandle;
  return { directory, entries };
}

for (const failFinalWrite of [false, true]) {
  test(`Web directory save with unavailable OPFS and ${failFinalWrite ? "failing" : "working"} target`, async t => {
    t.mock.getter(globalThis, "navigator", () => ({storage: {async getDirectory() {
      throw new DOMException("site storage is unavailable", "SecurityError");
    }}} as unknown as Navigator));
    const { directory, entries } = memoryDirectory(failFinalWrite);
    const sink = await webFiles.sink({kind: "directory", directory}, "saved.bin", false);
    await sink.write(Uint8Array.of(1, 2, 3));
    assert.equal(entries.has("saved.bin"), false);
    if (failFinalWrite) {
      await assert.rejects(sink.commit(), { name: "QuotaExceededError" });
      await sink.abort();
      assert.equal(entries.size, 0);
    } else {
      assert.equal(await sink.commit(), "saved.bin");
      assert.deepEqual([...entries.keys()], ["saved.bin"]);
      assert.deepEqual(new Uint8Array(await entries.get("saved.bin")!.arrayBuffer()), Uint8Array.of(1, 2, 3));
    }
  });
}

test("sending a buffer then transferring it preserves its bytes and releases capacity", async () => {
  const client = new ConnektClient({ advanced: { persistIdentity: false } });
  const observed: [number, number][] = [];
  Object.assign(client, {
    currentState: { status: "connected" },
    adapter: { isOpen: true, canSend: () => true, sendFrame(bytes: Uint8Array) {
      const { payload } = decodeFrame(bytes);
      observed.push([payload.byteLength, payload[0]]);
    } },
  });
  const input = Uint8Array.of(9, 8, 7);
  const pending = client.channel("bin").sendTo("recipient", input);
  structuredClone(input.buffer, {transfer: [input.buffer]});
  await pending;
  await client.channel("bin").sendTo("recipient", new Uint8Array(16 * 1024 * 1024));
  assert.deepEqual(observed, [[3, 9], [16 * 1024 * 1024, 0]]);
});

test("native sends distinguish a missing receipt from an explicit terminal reply", async () => {
  const hub = new HubControl();
  const sends: string[] = [];
  const api = hub as unknown as { failActiveOperations(reason: string): void; handleServerEvent(event: object): void };
  Object.assign(hub, {connected: true, ws: {readyState: WebSocket.OPEN, send(raw: string) { const msg = JSON.parse(raw); if (msg.action === "file_send") sends.push(msg.call_id); }}});
  const start = () => hub.channel("images").sendFileTo("phone", "image.bin");
  const missing = start();
  assert.equal(sends.length, 1);
  api.failActiveOperations("socket closed before a receipt");
  await assert.rejects(missing, {code: "CONFIRMATION_UNKNOWN"});
  const rejected = start();
  assert.equal(sends.length, 2);
  api.handleServerEvent({event: "file_send_result", call_id: sends[1], ok: false, err_code: "DESTINATION_UNAVAILABLE"});
  await assert.rejects(rejected, {code: "DESTINATION_UNAVAILABLE"});
});


test("a control handler can return an application error without timing out the requester", async t => {
  const daemon = await spawnDaemon({
    binaryPath: fileURLToPath(new URL("../../../server/target/debug/connekt-hub", import.meta.url)),
    transports: ["lan"], enableBonjour: false, enableUdpDiscovery: false,
  });
  const client = new ConnektClient({ advanced: { persistIdentity: false, autoReconnect: false } });
  t.after(async () => { client.disconnect(); await daemon.stop(); });
  await client.connect(daemon.ready.device_ws_url);
  const handler = daemon.client.channel("handler-errors");
  handler.onRequest(req => {
    if (req.text === "known") throw new ConnektError("INVALID_REQUEST", "bad input");
    throw new ConnektError("PERMISSION_DENIED", "the destination denied this write");
  });
  await handler.waitForRegistration("request", 1000);
  await assert.rejects(client.channel("handler-errors").request("application", 1000), (err: unknown) =>
    err instanceof ConnektError && err.code === "HANDLER_ERROR" && /PERMISSION_DENIED/.test(err.message) &&
    /destination denied/.test(err.message));
  await assert.rejects(client.channel("handler-errors").request("known", 1000), {code: "INVALID_REQUEST"});
});
