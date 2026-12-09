import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { fileURLToPath } from "node:url";
import { Connekt, ConnektError, ConnektClient } from "../src/client.ts";
import { spawnDaemon, type ManagedDaemon } from "../src/sidecar.ts";

const start = (appId: string) => spawnDaemon({
  appId,
  binaryPath: fileURLToPath(new URL("../../../server/target/debug/connekt-hub", import.meta.url)),
  transports: ["lan"], enableUdpDiscovery: false, enableBonjour: false,
});

test("The singleton keeps its first verified app ID and its existing handlers", async () => {
  const a = await start("alpha");
  const channel = Connekt.channel("same");
  const sub = channel.onRequest((req) => `alpha:${req.text}`);
  const options = { advanced: { autoReconnect: false, persistIdentity: false } };
  try {
    const b = await start("beta");
    const independent = new ConnektClient({ ...options, appId: "beta" });
    try {
      const url = a.ready.device_ws_url;
      await assert.rejects(Connekt.connect({ ...options, lan: { url }, appId: "typo" }));
      const first = Connekt.connect({ ...options, lan: { url }, appId: " alpha " });
      const switchGroup = () => Connekt.connect({ lan: { url: b.ready.device_ws_url }, appId: "beta" });
      const mismatch = { code: "APP_ID_MISMATCH", message: /ConnektClient/ };
      await assert.rejects(switchGroup(), mismatch);
      await first;
      await assert.rejects(switchGroup(), mismatch);
      assert.equal((await a.client.channel("same").requestTo(Connekt.peerId, "first")).text, "alpha:first");
      assert.deepEqual(await b.client.refreshPeers(), []);

      Connekt.disconnect();
      await assert.rejects(switchGroup(), mismatch);
      await assert.rejects(Connekt.connect({ appId: " " }), mismatch);
      await Connekt.connect({ lan: { url } });
      assert.equal((await a.client.channel("same").requestTo(Connekt.peerId, "again")).text, "alpha:again");

      await independent.connect(b.ready.device_ws_url);
      await assert.rejects(b.client.channel("same").requestTo(independent.peerId, "private"), { code: "NO_HANDLER" });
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

async function twoHubs(t: TestContext, first: string, second: string) {
  const hubs: ManagedDaemon[] = [];
  const peers: ConnektClient[] = [];
  t.after(async () => {
    peers.forEach((peer) => peer.disconnect());
    await Promise.all(hubs.map((hub) => hub.stop()));
  });
  for (const id of [first, second]) hubs.push(await start(id));
  const newPeer = (appId: string) => {
    const peer = new ConnektClient({
      appId, packageName: "test.same", advanced: { persistIdentity: false, autoReconnect: false },
    });
    peers.push(peer);
    return peer;
  };
  return { hubs, newPeer };
}

test("each app receives only its own direct requests, group messages and files", { timeout: 15_000 }, async (t) => {
  // Reuse the colliding app IDs from the core USB isolation test, here over WebSocket.
  const ids = ["app.208", "app.352"];
  const { hubs, newPeer } = await twoHubs(t, ids[0], ids[1]);
  const groups = ids.map((id) => {
    const sender = newPeer(id);
    const receiver = newPeer(id);
    const seen: string[] = [];
    const file = Promise.withResolvers<Blob>();
    const inbox = receiver.channel("same");
    inbox.onMessage((m) => seen.push(`message:${m.src}:${m.text}`));
    inbox.onRequest((r) => { seen.push(`request:${r.src}:${r.text}`); return id; });
    inbox.onStream(async (stream) => {
      seen.push(`file:${stream.src}:${stream.meta.name}`);
      file.resolve(await stream.readToBlob());
    });
    return { sender, receiver, seen, file };
  });
  await Promise.all(groups.map(async ({ sender, receiver }, i) => {
    const url = hubs[i].ready.device_ws_url;
    await Promise.all([sender.connect(url), receiver.connect(url)]);
  }));
  const first = groups[0].sender;
  await assert.rejects(first.switchHub(hubs[1].ready.device_ws_url));
  await assert.rejects(first.channel("same").broadcast("misrouted"), { code: "PEER_OFFLINE" });
  await first.switchHub(hubs[0].ready.device_ws_url);

  await Promise.all(groups.map(async ({ sender, receiver, file }, i) => {
    const channel = sender.channel("same");
    const foreign = groups[1 - i].receiver.peerId;
    const targets = [receiver.peerId, foreign];
    await channel.sendTo(targets, ids[i]);
    await assert.rejects(channel.requestTo(foreign, ids[i]), { code: "PEER_OFFLINE" });
    const stream = channel.openStream(targets, { name: ids[i] });
    await stream.write(ids[i]);
    stream.close();
    assert.equal(await (await file.promise).text(), ids[i]);
    assert.equal((await channel.requestTo(receiver.peerId, ids[i])).text, ids[i]);
  }));
  groups.forEach(({ sender, seen }, i) => {
    assert.deepEqual(seen.sort(), ["file", "message", "request"].map((kind) => `${kind}:${sender.peerId}:${ids[i]}`));
  });
});

test("switching Hubs discards queued sends and isolates reused request and stream IDs", { timeout: 15_000 }, async (t) => {
  const { hubs: [a, b], newPeer } = await twoHubs(t, "alpha", "alpha");
  const peer = newPeer("alpha");
  const channel = peer.channel("same");
  const messages = [a, b].map((hub) => {
    const inbox: string[] = [];
    hub.client.channel("same").onMessage((m) => inbox.push(m.text));
    hub.client.channel("same").onRequest((r) => r.text);
    return inbox;
  });
  const calls = [a, b].map(() => ({
    arrived: Promise.withResolvers<number>(), reply: Promise.withResolvers<string>(),
  }));
  channel.onRequest((req) => {
    const call = calls[Number(req.text)];
    call.arrived.resolve(req.reqId);
    return call.reply.promise;
  });
  const firstChunk = Promise.withResolvers<string>();
  const interrupted = Promise.withResolvers<unknown>();
  const freshFile = Promise.withResolvers<Blob>();
  const streamIds: number[] = [];
  channel.onStream(async (stream) => {
    streamIds.push(stream.streamId);
    if (stream.meta.name === "new") {
      freshFile.resolve(await stream.readToBlob());
      return;
    }
    try {
      for await (const chunk of stream) firstChunk.resolve(chunk.text);
      interrupted.resolve("unexpected EOF");
    } catch (err) {
      interrupted.resolve(err);
    }
  });

  await peer.connect(a.ready.device_ws_url);
  await channel.send("before");
  const oldFile = a.client.channel("same").openStream(peer.peerId, { name: "old" });
  await oldFile.write("partial");
  assert.equal(await firstChunk.promise, "partial");
  const offline = { code: "PEER_OFFLINE" };
  const oldRequest = assert.rejects(a.client.channel("same").requestTo(peer.peerId, "0"), offline);
  const oldId = await calls[0].arrived.promise;
  const queued = assert.rejects(channel.send("queued before switch"), offline);
  await peer.switchHub(b.ready.device_ws_url);
  await Promise.all([queued, oldRequest]);
  const err = await interrupted.promise;
  assert.ok(err instanceof ConnektError);
  assert.equal(err.code, offline.code);

  const freshRequest = b.client.channel("same").requestTo(peer.peerId, "1");
  assert.equal(await calls[1].arrived.promise, oldId);
  // Complete the delayed handler first and force a round trip before the real reply.
  calls[0].reply.resolve("stale");
  await channel.send("after");
  assert.equal((await channel.request("barrier")).text, "barrier");
  calls[1].reply.resolve("fresh");
  assert.equal((await freshRequest).text, "fresh");
  const newFile = b.client.channel("same").openStream(peer.peerId, { name: "new" });
  await newFile.write("new data");
  newFile.close();
  assert.equal(await (await freshFile.promise).text(), "new data");
  assert.equal(streamIds.length, 2);
  assert.equal(streamIds[1], streamIds[0]);
  assert.deepEqual(messages, [["before"], ["after"]]);
});
