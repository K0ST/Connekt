// Run with File Lab installed on two USB phones on the same LAN as this computer.
import assert from "node:assert/strict";
import { createHash, randomBytes, randomUUID } from "node:crypto";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { ConnektHub } from "../../clients/js/hub/dist/hub.js";
import { ConnektClient } from "../../clients/js/dist/client.js";
import { adb, androidDevices, command, waitFor } from "./device-lab.mjs";

const devices = androidDevices(command("adb", "devices", "-l"));
const pkg = "dev.mobra.connekt.filelab";
const appId = pkg + ".pairing." + randomUUID();
for (const serial of devices) {
  assert(adb(serial, "shell", "pm", "path", pkg).startsWith("package:"), "Install File Lab first");
}
const dir = await mkdtemp(join(tmpdir(), "connekt-paired-"));
const options = { appId, pairing: { dir: join(dir, "trusted") } };
const launchWith = (serial, ...extras) => adb(serial, "shell", "am", "start", "-S", "-n",
  pkg + "/.MainActivity", "--es", "appId", appId, ...extras);
const launch = serial => launchWith(serial);
const stop = serial => adb(serial, "shell", "am", "force-stop", pkg);
const rpc = async (phone, body) => (await phone.channel("lab.control").request(JSON.stringify(body), 5000)).json();
async function verifyTraffic(hub, phones) {
  const subscription = hub.channel("lab.rpc-echo").onRequest(req => req.text);
  try {
    for (const phone of phones) {
      const nonce = randomUUID();
      assert.equal((await rpc(phone, { op: "request-pc", nonce })).echo, nonce);
    }
  } finally {
    subscription.cancel();
  }
}

let hub, stranger;
try {
  hub = await ConnektHub.create(options);
  devices.forEach(launch);
  await waitFor("two phones with USB primary and paired Wi-Fi available", () =>
    hub.clients.length === 2 && hub.clients.every(c => c.connection.active === "adb" && c.connection.standby.includes("lan")), 55_000);
  const phones = hub.clients;
  const ids = phones.map(c => c.id).sort();
  assert.deepEqual((await hub.listPairedClients()).sort(), ids);
  const paired = await Promise.all(phones.map(phone => rpc(phone, { op: "pairings" })));
  assert(paired.every(p => p.hubIds.length === 1 && p.hubIds[0] === paired[0].hubIds[0]));
  await verifyTraffic(hub, phones);
  console.log("PASS default USB pairing", phones.map(phone => phone.model).join(", "));

  // Simulate unplugging only the test app. ADB and the Samsung hotspot stay available.
  await Promise.all(phones.map(phone => rpc(phone, { op: "transport", usb: false })));
  await waitFor("same clients on Wi-Fi", () => phones.every(c => c.connection.active === "lan" && !c.connection.standby.includes("adb")));
  assert.deepEqual(hub.clients.map(c => c.id).sort(), ids);
  await verifyTraffic(hub, phones);
  console.log("PASS USB to Wi-Fi, both original clients answered");

  devices.forEach(stop);
  await hub.close();
  hub = undefined;
  stranger = await ConnektHub.create({ appId, transports: ["lan"], pairing: { dir: join(dir, "stranger") } });
  devices.forEach(launch);
  await delay(6000);
  assert.deepEqual(stranger.clients, []);
  hub = await ConnektHub.create({ appId, transports: ["lan"], pairing: { mode: "optional", dir: join(dir, "trusted") } });
  await waitFor("paired apps after both sides restarted without USB", () =>
    hub.clients.length === 2 && hub.clients.every(c => c.connection.active === "lan"), 50_000);
  assert.deepEqual(hub.clients.map(c => c.id).sort(), ids);
  assert.deepEqual(stranger.clients, []);
  await verifyTraffic(hub, hub.clients);
  console.log("PASS restart and rediscovery with a second Hub using the same appId");
  assert(hub.lanUrls.length);
  const web = await ConnektClient.connect({
    appId, lan: { url: hub.lanUrls[0] }, pairing: { mode: "optional" }, advanced: { autoReconnect: false },
  });
  try {
    const browser = await hub.waitForClient({ id: web.peerId });
    web.channel("echo").onRequest(req => req.payload);
    assert.equal((await browser.channel("echo").request("web")).text, "web");
    assert.deepEqual((await hub.listPairedClients()).sort(), ids);
    await verifyTraffic(hub, hub.clients.filter(c => ids.includes(c.id)));
  } finally { web.disconnect(); }
  await waitFor("Web Client closed", () => hub.clients.length === 2);
  console.log("PASS LAN Web Client and both paired wireless phones exchanged requests");

  const filename = randomUUID() + ".bin";
  const source = join(dir, filename);
  const bytes = randomBytes(1024 * 1024 + 17);
  const hash = createHash("sha256").update(bytes).digest("hex");
  await writeFile(source, bytes);
  try {
    const results = await hub.channel("lab.files").broadcastFile(source);
    assert.deepEqual(results.map(r => r.peerId).sort(), ids);
    for (const result of results) {
      assert.equal(result.status, "saved");
      assert.equal(result.receipt.sha256, hash);
    }
    for (const serial of devices) {
      assert.equal(adb(serial, "shell", "run-as", pkg, "sha256sum", "files/test-inbox/" + filename).split(/\s+/)[0], hash);
    }
    console.log("PASS encrypted wireless file broadcast, verified bytes on both phones");
  } finally {
    for (const serial of devices) adb(serial, "shell", "run-as", pkg, "rm", "-f", "files/test-inbox/" + filename);
  }

  assert.equal(await hub.forgetClient(ids[0]), true);
  assert.equal(await hub.forgetClient(ids[0]), false);
  assert.deepEqual(await hub.listPairedClients(), [ids[1]]);
  await waitFor("revoked connection to close", () => !hub.clients.some(c => c.id === ids[0]));
  devices.forEach(launch);
  await waitFor("unaffected device to reconnect", () => hub.clients.some(c => c.id === ids[1]));
  await delay(4000);
  assert.deepEqual(hub.clients.map(c => c.id), [ids[1]]);
  assert.deepEqual(stranger.clients, []);
  await verifyTraffic(hub, hub.clients);
  console.log("PASS revoked phone denied after restart; other phone still exchanges requests");

  // A fresh wired session can pair again. Forget while USB remains connected so the
  // app can return the result even after it closes its wireless socket.
  devices.forEach(stop);
  await hub.close();
  hub = await ConnektHub.create(options);
  devices.forEach(launch);
  await waitFor("fresh wired sessions", () => hub.clients.length === 2 &&
    hub.clients.every(c => c.connection.active === "adb" && c.connection.standby.includes("lan")), 45_000);
  const wired = hub.clients;
  for (const phone of wired) {
    assert.equal((await rpc(phone, { op: "forget-hub", hubId: paired[0].hubIds[0] })).forgotten, true);
    assert.deepEqual((await rpc(phone, { op: "pairings" })).hubIds, []);
  }
  await waitFor("forgotten wireless links to close", () => wired.every(c =>
    c.connection.active === "adb" && !c.connection.standby.includes("lan")));
  await verifyTraffic(hub, wired);
  await Promise.all(wired.map(c => rpc(c, { op: "transport", usb: false })));
  await waitFor("both forgotten phones to leave", () => hub.clients.length === 0);
  await delay(4000);
  assert.deepEqual(hub.clients, []);
  console.log("PASS phones forget the Hub without interrupting USB or rejoining Wi-Fi");

  // The Hub still knows both phones. Their existing keys can prove USB identity
  // even when the apps allow only USB and have deleted their wireless credentials.
  devices.forEach(serial => launchWith(serial, "--es", "transports", "usb"));
  await waitFor("returning USB-only phones", () => hub.clients.length === 2 &&
    hub.clients.every(c => c.connection.active === "adb" && !c.connection.standby.includes("lan")), 45_000);
  assert.deepEqual(hub.clients.map(c => c.id).sort(), ids);
  for (const phone of hub.clients) assert.deepEqual((await rpc(phone, { op: "pairings" })).hubIds, []);
  await verifyTraffic(hub, hub.clients);
  console.log("PASS returning USB-only phones can exchange requests without regaining Wi-Fi access");
} catch (error) {
  for (const phone of hub?.clients ?? []) {
    const mobile = await rpc(phone, { op: "connection" }).catch(() => null);
    console.error(phone.model, "Hub", phone.connection, "phone", mobile?.connection);
  }
  throw error;
} finally {
  try {
    devices.forEach(stop);
  } finally {
    await Promise.all([hub?.close(), stranger?.close()]);
    await rm(dir, { recursive: true, force: true });
  }
}
