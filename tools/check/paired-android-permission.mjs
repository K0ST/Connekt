// Android 17+ File Lab variant. Only this dedicated test app's permission changes.
import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { adb, waitFor } from "./device-lab.mjs";
import { ConnektHub } from "../../clients/js/hub/dist/hub.js";

const serial = process.env.ANDROID_SERIAL;
assert(serial, "Set ANDROID_SERIAL to the Android 17+ USB test phone");
const pkg = "dev.mobra.connekt.filelab.lancheck";
const permission = "android.permission.ACCESS_LOCAL_NETWORK";
const shell = (...args) => adb(serial, "shell", ...args);
assert(Number(shell("getprop", "ro.build.version.sdk")) >= 37);
const info = shell("dumpsys", "package", pkg);
assert.match(info, /targetSdk=37\b/, "Install the fileLabLocalNetworkPermission build");
const granted = info.includes(permission + ": granted=true");
const appId = pkg + "." + randomUUID();
const dir = await mkdtemp(join(tmpdir(), "connekt-permission-"));
const hub = await ConnektHub.create({ appId, pairing: { dir } });
const launch = () => shell("am", "start", "-S", "-n", pkg + "/dev.mobra.connekt.filelab.MainActivity", "--es", "appId", appId);
const rpc = async (phone, body) => (await phone.channel("lab.control").request(JSON.stringify(body))).json();
async function checkDenied() {
  const phone = await hub.waitForClient({ packageName: pkg });
  await waitFor("USB available with Wi-Fi permission denied", async () => {
    if (phone.connection.active !== "adb" || phone.connection.standby.includes("lan")) return false;
    const state = (await rpc(phone, { op: "connection" })).connection;
    return state.active === "adb" && state.blocked.includes("lan") && state.reason === "LOCAL_NETWORK_PERMISSION_REQUIRED";
  });
  assert.equal((await rpc(phone, { op: "ping" })).status, "ok");
  return phone;
}
try {
  shell("pm", "revoke", pkg, permission);
  launch();
  const phone = await checkDenied();
  shell("pm", "grant", pkg, permission);
  await waitFor("paired Wi-Fi after granting local network permission", () =>
    hub.clients.some(c => c.id === phone.id && c.connection.standby.includes("lan")), 40_000);
  // Android can stop the app when a permission is revoked.
  shell("pm", "revoke", pkg, permission);
  launch();
  const restarted = await checkDenied();
  assert.equal(restarted.id, phone.id);
  for (const id of (await rpc(restarted, { op: "pairings" })).hubIds) {
    await rpc(restarted, { op: "forget-hub", hubId: id });
  }
  console.log("PASS initial denial, grant without restart, revoke and return via USB");
} finally {
  try {
    shell("am", "force-stop", pkg);
    shell("pm", granted ? "grant" : "revoke", pkg, permission);
  } finally {
    await hub.close();
    await rm(dir, { recursive: true, force: true });
  }
}
