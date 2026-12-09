import assert from "node:assert/strict";
import test from "node:test";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { Connekt, ConnektClient } from "../src/client.ts";
import { ConnektHub, ConnektError, type ClientChannel, type ErrorCode } from "../src/hub.ts";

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
  const hub = await ConnektHub.create({ appId: "hub-test", transports: ["lan"] });
  t.after(() => hub.close());
  assert.equal((await hub.health()).app_id, "hub-test");
  const options = { appId: "hub-test", lan: { url: hub.url }, advanced: { persistIdentity: false, autoReconnect: false } };
  const joined: string[] = [];
  const subscription = hub.onClientConnected(client => joined.push(client.id));
  const firstOptions = { ...options, packageName: "example.a" };
  const [a, again] = await Promise.all([Connekt.connect(firstOptions), Connekt.connect(firstOptions)]);
  assert.equal(again, a);
  t.after(() => Connekt.disconnect());
  const remoteA = await hub.waitForClient({ packageName: "example.a" });
  subscription.cancel();
  const waiting = hub.waitForClient({ packageName: "example.b", timeoutMs: 3000 });
  const b = await ConnektClient.connect({ ...options, packageName: "example.b" });
  t.after(() => b.disconnect());
  const remoteB = await waiting;
  assert.equal(a.peerId, Connekt.peerId);
  assert.equal(Connekt.connection.active, "lan");
  assert.equal(remoteA.id, a.peerId);
  assert.equal(remoteB.id, b.peerId);
  const held = Promise.withResolvers<void>();
  const arrived = Promise.withResolvers<void>();
  a.channel("held").onRequest(async () => { arrived.resolve(); await held.promise; return "done"; });
  const pendingReply = remoteA.channel("held").request("wait");
  await arrived.promise;
  assert.equal(await Connekt.connect(), a);
  held.resolve();
  assert.equal((await pendingReply).text, "done");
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
    lan: { url: "ws://mock/ws" }, advanced: { persistIdentity: false, transportAdapter },
  }), /offline/);
  t.mock.timers.tick(10_000);
  assert.equal(attempts, 1);
});

test("Hub rejects invalid transports, pairing, and option conflicts before starting a process", async () => {
  for (const transports of [
    null, [], "usb", ["wifi"], ["usb", "usb"], ["lan", "lan"], ["usb", "lan", "usb"],
  ]) {
    await assert.rejects(ConnektHub.create({ transports: transports as any }), { code: "INVALID_REQUEST" });
  }
  for (const options of [
    { wifi: true },
    { usb: false },
    { connection: { allow: ["usb"] } },
    { webAccess: "lan" },
    { pairedLan: false },
    { pairingDir: "dir" },
    { pairingScope: "editor" },
    { transports: ["usb"], pairing: { mode: "optional" } },
    { transports: ["lan"], pairing: { methods: ["usb"] } },
    { pairing: { mode: "off" } },
    { pairing: { methods: ["code", "code"] } },
    { pairing: { methods: ["magic"] } },
    { pairing: { dir: "  " } },
    { transports: ["lan"], androidUsb: { mode: "aoa" } },
    { requestTimeoutMs: 0 },
    { advanced: { usbmuxPortRange: [70000, 70001] } },
    { advanced: { unknownFlag: true } },
  ]) {
    await assert.rejects(ConnektHub.create(options as any), { code: "INVALID_REQUEST" });
  }
  for (const clientOpts of [
    { url: "ws://127.0.0.1:9527/ws" },
    { pairing: { mode: "off" } },
    { pairing: { code: "123-456" } },
    { lan: { url: "ws://192.168.1.10:9527/ws" }, pairing: { mode: "required" } },
  ]) {
    await assert.rejects(ConnektClient.connect(clientOpts as any), { code: "INVALID_REQUEST" });
  }
});

test("pairing.mode optional allows LAN Web Clients while paired TLS stays enabled", async t => {
  const original = process.env.PATH;
  process.env.PATH = fileURLToPath(new URL("../../../server/target/debug/", import.meta.url));
  t.after(() => { process.env.PATH = original; });
  const dir = await mkdtemp(join(tmpdir(), "connekt-web-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const appId = "editor-web-test";
  const hub = await ConnektHub.create({
    appId,
    transports: ["lan", "usb"],
    pairing: { mode: "optional", dir },
  });
  try {
    const { transports } = await hub.health();
    assert.ok(transports.adb.enabled && transports.usbmux?.enabled && transports.lan_ws.paired_enabled);
    assert.match(transports.lan_ws.listen, /^0\.0\.0\.0:/);
    assert.deepEqual(transports.lan_ws.lan_urls, hub.lanUrls);
    const web = await ConnektClient.connect({
      appId,
      lan: { url: hub.lanUrls[0] ?? hub.url },
      advanced: { autoReconnect: false },
    });
    try {
      const peer = await hub.waitForClient({ id: web.peerId });
      assert.equal(peer.connection.active, "lan");
      assert.deepEqual(await hub.listPairedClients(), []);
    } finally { web.disconnect(); }
  } finally { await hub.close(); }
});

test("A LAN-only Hub reports live Web Client paths and disables both USB transports", async t => {
  const saved = process.env.PATH;
  process.env.PATH = fileURLToPath(new URL("../../../server/target/debug/", import.meta.url));
  t.after(() => { process.env.PATH = saved; });
  const appId = "lan-policy-test";
  const hub = await ConnektHub.create({ appId, transports: ["lan"] });
  t.after(() => hub.close());
  const { transports } = await hub.health();
  assert.equal(transports.adb.enabled, false);
  assert.equal(transports.usbmux?.enabled, false);
  assert.equal(transports.lan_ws.enabled, true);
  const web = await ConnektClient.connect({
    appId,
    lan: { url: hub.url },
    advanced: { persistIdentity: false, autoReconnect: false },
  });
  t.after(() => web.disconnect());
  const client = await hub.waitForClient({ id: web.peerId, timeoutMs: 3000 });
  const expected = {
    status: "connected",
    active: "lan",
    standby: [],
    blocked: ["usb"],
    reason: "connected",
    paths: [{
      transport: "lan",
      group: "lan",
      healthy: true,
      txBytesPerSec: 0,
      rxBytesPerSec: 0,
      queuedBytes: 0,
    }],
  };
  assert.deepEqual(client.connection, expected);
  assert.deepEqual(web.connection, expected);
  client.connection.blocked.pop();
  client.connection.paths.pop();
  assert.deepEqual(client.connection, expected);
  await hub.close();
  assert.equal(client.connection.status, "disconnected");
  web.disconnect();
  assert.equal(web.connection.active, null);
});

test("USB-only Hub has no Web Client endpoint even on loopback", async t => {
  const saved = process.env.PATH;
  process.env.PATH = fileURLToPath(new URL("../../../server/target/debug/", import.meta.url));
  t.after(() => { process.env.PATH = saved; });
  const hub = await ConnektHub.create({ appId: "usb-policy-test", transports: ["usb"] });
  t.after(() => hub.close());
  const { transports } = await hub.health();
  assert.equal(transports.lan_ws.enabled, false);
  assert.equal(transports.bonjour?.enabled, false);
  assert.equal(transports.adb.enabled, true);
  assert.deepEqual(hub.lanUrls, []);
  assert.throws(() => hub.url, { code: "INVALID_REQUEST" });
  await assert.rejects(hub.waitForClient({ id: "missing", timeoutMs: 1 }), /transports/);
});

test("an isolated pairing store also opens on a wireless-only restart", async t => {
  const original = process.env.PATH;
  process.env.PATH = fileURLToPath(new URL("../../../server/target/debug/", import.meta.url));
  const dir = await mkdtemp(join(tmpdir(), "connekt-pairings-"));
  try {
    for (const transports of [["usb", "lan"] as const, ["lan"] as const]) {
      const hub = await ConnektHub.create({
        appId: "paired-js-test",
        transports,
        pairing: { dir },
      });
      try {
        assert.deepEqual(await hub.listPairedClients(), []);
        assert.equal(await hub.forgetClient("absent/example.app"), false);
        assert.match(hub.url, /^ws:\/\/127\.0\.0\.1:/);
        assert.deepEqual(hub.lanUrls, []);
      } finally {
        await hub.close();
      }
    }
  } finally {
    process.env.PATH = original;
    await rm(dir, { recursive: true, force: true });
  }
});

test("Android accessory selection validates options before starting and keeps iOS USB enabled", async t => {
  for (const androidUsb of [
    null, [], { mode: "lan" },
    { accessory: { model: " " } },
    { accessory: { manufacturer: "\u754c".repeat(86) } },
    { extra: true },
    { model: "flat-legacy" },
  ]) {
    await assert.rejects(ConnektHub.create({ androidUsb: androidUsb as never }), { code: "INVALID_REQUEST" });
  }
  await assert.rejects(ConnektHub.create({ transports: ["lan"], androidUsb: { mode: "aoa" } }), { code: "INVALID_REQUEST" });
  const saved = process.env.PATH;
  process.env.PATH = fileURLToPath(new URL("../../../server/target/debug/", import.meta.url));
  t.after(() => { process.env.PATH = saved; });
  const hub = await ConnektHub.create({
    transports: ["usb"],
    androidUsb: { mode: "aoa", accessory: { manufacturer: "Connekt", model: "Connekt Hub" } },
  });
  t.after(() => hub.close());
  const { adb, aoa, usbmux, lan_ws } = (await hub.health()).transports;
  assert.equal(adb.enabled, false);
  assert.equal(aoa?.enabled, true);
  assert.equal(usbmux?.enabled, true);
  assert.equal(lan_ws.enabled, false);
  await assert.rejects(hub.connectAndroidUsb("not-from-the-list"), { code: "INVALID_REQUEST" });
});

test("wireless pairing codes and approval subscriptions respect pairing.methods", async t => {
  const saved = process.env.PATH;
  process.env.PATH = fileURLToPath(new URL("../../../server/target/debug/", import.meta.url));
  t.after(() => { process.env.PATH = saved; });
  const dir = await mkdtemp(join(tmpdir(), "connekt-wireless-js-"));
  t.after(() => rm(dir, { recursive: true, force: true }));

  const hub = await ConnektHub.create({
    appId: "wireless-js-test",
    transports: ["lan"],
    pairing: { methods: ["code", "approval"], dir },
  });
  t.after(() => hub.close());

  const pair = await hub.createPairingCode({ ttlMs: 30_000, maxUses: 2 });
  assert.match(pair.code, /^\d{6}$/);
  assert.match(pair.qrPayload, /^connekt:\/\/pair\?v=1&h=[0-9a-f]{64}&s=[0-9a-f]{32}/);
  assert.equal(pair.maxUses, 2);
  assert.equal(await pair.cancel(), true);
  assert.equal(await pair.cancel(), false);

  const sub = hub.onPairingRequest(() => {});
  sub.cancel();
  await hub.close();

  const usbOnlyMethods = await ConnektHub.create({
    appId: "wireless-js-usb-only",
    pairing: { methods: ["usb"], dir: join(dir, "usb-only") },
  });
  t.after(() => usbOnlyMethods.close());
  await assert.rejects(usbOnlyMethods.createPairingCode(), { code: "INVALID_REQUEST" });
  assert.throws(() => usbOnlyMethods.onPairingRequest(() => {}), { code: "INVALID_REQUEST" });
});

test("ConnektHub exposes pairedLanUrls, ClientChannel type, and HUB_CLOSED ErrorCode", async t => {
  const saved = process.env.PATH;
  process.env.PATH = fileURLToPath(new URL("../../../server/target/debug/", import.meta.url));
  t.after(() => { process.env.PATH = saved; });
  const dir = await mkdtemp(join(tmpdir(), "connekt-paired-urls-"));
  t.after(() => rm(dir, { recursive: true, force: true }));

  const code: ErrorCode = "HUB_CLOSED";
  assert.equal(new ConnektError(code, "closed").code, "HUB_CLOSED");

  const hub = await ConnektHub.create({
    appId: "paired-urls-js-test",
    transports: ["lan"],
    pairing: { mode: "required", dir },
  });
  t.after(() => hub.close());

  const { transports } = await hub.health();
  assert.deepEqual(hub.pairedLanUrls, transports.lan_ws.paired_urls ?? []);
  // Defensive copy: mutating a cast copy cannot affect subsequent reads.
  const firstSnapshot = [...hub.pairedLanUrls];
  (hub.pairedLanUrls as string[]).push("wss://mutated.invalid/ws");
  assert.deepEqual(hub.pairedLanUrls, firstSnapshot);

  // Verify ClientChannel typing works on ConnectedClient.channel().
  const web = await ConnektClient.connect({
    appId: "paired-urls-js-test",
    lan: { url: hub.url },
    advanced: { persistIdentity: false, autoReconnect: false },
  });
  t.after(() => web.disconnect());
  web.channel("ping").onRequest(() => "pong");
  const client = await hub.waitForClient({ id: web.peerId, timeoutMs: 3000 });
  const ch: ClientChannel = client.channel("ping");
  assert.equal((await ch.request("hi")).text, "pong");
});
