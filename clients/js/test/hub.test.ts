import assert from "node:assert/strict";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { Connekt, ConnektClient } from "../src/client.ts";
import { ConnektHub } from "../src/hub.ts";

test("Hub and Client entry points expose only their own connection APIs", async () => {
  const hub = await import("../src/hub.ts");
  const client = await import("../src/client.ts");
  for (const sdk of [hub, client]) {
    for (const name of ["spawnDaemon", "ManagedDaemon", "HubControl", "ConnektPeer"]) {
      assert.equal(name in sdk, false, name);
    }
  }
  assert.equal("ConnektHub" in client, false);
  assert.equal("ConnektClient" in hub, false);
  assert.equal("Connekt" in hub, false);
});

test("Hub selects an online Client without changing Client channel methods", { timeout: 15_000 }, async t => {
  // Exercise the public API with our debug build. Packaged installs are tested by verify-npm.py.
  const saved = process.env.PATH;
  process.env.PATH = fileURLToPath(new URL("../../../server/target/debug/", import.meta.url));
  t.after(() => { process.env.PATH = saved; });
  const hub = await ConnektHub.create({ appId: "hub-test", usb: false });
  t.after(() => hub.close());
  assert.equal((await hub.health()).app_id, "hub-test");
  const options = { appId: "hub-test", url: hub.url, persistIdentity: false, autoReconnect: false };
  const joined: string[] = [];
  const subscription = hub.onClientConnected(client => joined.push(client.id));
  const a = await Connekt.connect({ ...options, packageName: "example.a" });
  t.after(() => Connekt.disconnect());
  const remoteA = await hub.waitForClient({ packageName: "example.a" });
  subscription.cancel();
  const waiting = hub.waitForClient({ packageName: "example.b", timeoutMs: 3000 });
  const b = await ConnektClient.connect({ ...options, packageName: "example.b" });
  t.after(() => b.disconnect());
  const remoteB = await waiting;
  assert.equal(a.peerId, Connekt.peerId);
  assert.equal(remoteA.id, a.peerId);
  assert.equal(remoteB.id, b.peerId);
  assert.notEqual(remoteB.id, remoteA.id);
  assert.deepEqual(joined, [remoteA.id]);
  await assert.rejects(hub.waitForClient(), { code: "INVALID_REQUEST" });
  assert.equal((await hub.waitForClient({ deviceId: remoteB.deviceId })).id, remoteB.id);

  const seen = new Promise<string>(resolve => hub.channel("chat").onMessage(m => resolve(m.text)));
  await b.channel("chat").send("hello");
  assert.equal(await seen, "hello");
  const echo = b.channel("echo").onRequest(req => req.payload);
  assert.equal((await remoteB.channel("echo").request("from hub")).text, "from hub");
  assert.equal((await a.channel("echo").requestTo(b.peerId, "from a")).text, "from a");
  echo.cancel();

  const file = new Promise<string>(resolve => b.channel("files").onStream(async stream => {
    let text = "";
    for await (const chunk of stream) text += chunk.text;
    resolve(text);
  }));
  const writer = remoteB.channel("files").openStream({ filename: "hello.txt" });
  await writer.write("one");
  await writer.write("two");
  writer.close();
  assert.equal(await file, "onetwo");

  const pending = assert.rejects(hub.waitForClient({ id: "unavailable" }), { code: "HUB_CLOSED" });
  await Promise.all([hub.close(), hub.close(), pending]);
  assert.deepEqual(hub.clients, []);
  await assert.rejects(hub.waitForClient(), { code: "HUB_CLOSED" });
});

test("A failed Client factory call leaves no background reconnect", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  let attempts = 0;
  const transportAdapter = {
    kind: "lan",
    isOpen: false,
    async connect() { attempts++; throw new Error("offline"); },
    disconnect() {},
    sendFrame() { assert.fail("unexpected frame"); },
    canSend() { return false; },
  };
  await assert.rejects(ConnektClient.connect({
    url: "ws://mock/ws", persistIdentity: false, transportAdapter,
  }), /offline/);
  t.mock.timers.tick(10_000);
  assert.equal(attempts, 1);
});
