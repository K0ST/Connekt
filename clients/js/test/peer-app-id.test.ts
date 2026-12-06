import assert from "node:assert/strict";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { Connekt, ConnektPeer } from "../src/peer.ts";
import { spawnDaemon } from "../src/sidecar.ts";

test("The singleton keeps its first verified app ID and its existing handlers", async () => {
  const start = (appId: string) => spawnDaemon({
    appId,
    binaryPath: fileURLToPath(new URL("../../../server/target/debug/connekt-hub", import.meta.url)),
    noAdb: true, noUsbmux: true, noUdpDiscovery: true, noBonjour: true,
  });
  const a = await start("alpha");
  const channel = Connekt.channel("same");
  const sub = channel.onRequest((req) => `alpha:${req.text}`);
  const options = { autoReconnect: false, persistIdentity: false };
  try {
    const b = await start("beta");
    const independent = new ConnektPeer({ ...options, appId: "beta" });
    try {
      const url = a.ready.device_ws_url;
      await assert.rejects(Connekt.connect({ ...options, url, appId: "typo" }));
      const first = Connekt.connect({ ...options, url, appId: " alpha " });
      const switchGroup = () => Connekt.connect({ url: b.ready.device_ws_url, appId: "beta" });
      const mismatch = { code: "APP_ID_MISMATCH", message: /ConnektPeer/ };
      await assert.rejects(switchGroup(), mismatch);
      await first;
      await assert.rejects(switchGroup(), mismatch);
      assert.equal((await a.client.channel("same").request(Connekt.peerId, "first")).text, "alpha:first");
      assert.deepEqual(await b.client.refreshPeers(), []);

      Connekt.disconnect();
      await assert.rejects(switchGroup(), mismatch);
      await assert.rejects(Connekt.connect({ appId: " " }), mismatch);
      await Connekt.connect({ url });
      assert.equal((await a.client.channel("same").request(Connekt.peerId, "again")).text, "alpha:again");

      await independent.connect(b.ready.device_ws_url);
      await assert.rejects(b.client.channel("same").request(independent.peerId, "private"), { code: "NO_HANDLER" });
    } finally {
      independent.disconnect();
      await b.stop();
    }
  } finally {
    sub.cancel();
    Connekt.disconnect();
    await a.stop();
  }
});
