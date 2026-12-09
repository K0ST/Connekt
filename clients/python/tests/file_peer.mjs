// A Web client running in Node. Uses a test writable handle, never an automatic browser download.
import assert from "node:assert/strict";
import { resumeUpload } from "../../js/test/fixtures/resumable-upload.mjs";
import { createHash } from "node:crypto";
import { ConnektClient } from "../../js/src/client.ts";

const client = new ConnektClient({ advanced: { persistIdentity: false, autoReconnect: false } });
const channel = client.channel("files");
const finished = Promise.withResolvers();
const sample = new Uint8Array(512 * 1024 + 9).fill(37);
const hash = createHash("sha256").update(sample).digest("hex");
const received = createHash("sha256");
channel.onRequest(req => req.payload);
const handle = {
  kind: "file",
  name: "web.bin",
  async createWritable() {
    return {
      async write(bytes) { received.update(bytes); },
      async close() { assert.equal(received.digest("hex"), hash); },
      async abort() { finished.reject(new Error("unexpected file abort")); },
    };
  },
};
channel.onFile(async file => {
  assert.deepEqual({ ...file.meta }, { source: "python" });
  const saved = await file.saveAs(handle);
  assert.equal(saved, handle);
  finished.resolve(saved);
});
try {
  await client.connect(process.argv[2]);
  const [sent, saved] = await Promise.all([
    channel.sendFile(new File([sample], "sample.bin"), { id: "web-to-python", meta: { source: "web" } }),
    finished.promise,
  ]);
  assert.equal(sent.sha256, hash);
  assert.equal(saved.name, "web.bin");
  await resumeUpload(client);
  // Keep the socket alive until the sender has its receipt.
  await client.channel("received").request("ready");
} finally {
  client.disconnect();
}
