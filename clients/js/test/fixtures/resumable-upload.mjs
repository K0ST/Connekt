// Speak the native file protocol over a real test Client connection so both
// desktop SDKs can exercise their receiver without an attached phone.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { setTimeout as delay } from "node:timers/promises";

export async function resumeUpload(client, afterInterrupt) {
  const channel = client.channel("__connekt.file.v1/resume-upload");
  const block = 65536;
  const data = Buffer.alloc(8 * block);
  for (let i = 0; i < data.length; i++) data[i] = (i + (i >> 16)) & 255;
  const length = Buffer.alloc(8);
  length.writeBigUInt64BE(BigInt(data.length));
  const mid = (data.length - block) / 2;
  const fingerprint = createHash("sha256").update("ckfp1:").update(length).update(data.subarray(0, block))
    .update(data.subarray(mid, mid + block)).update(data.subarray(-block)).digest("hex");
  const fields = { name: "resumed.bin", size: data.length, fingerprint: "fp1:" + fingerprint,
    multipath: true, chunk_size: block };
  let attempt = "first";
  const rpc = async (op, extra = {}) => (await channel.request(JSON.stringify({ id: "resume-test", attempt, op, ...extra }))).json();
  async function waitFor(op, extra, until) {
    const deadline = Date.now() + 4000;
    let reply;
    do {
      reply = await rpc(op, extra);
      if (until(reply)) return reply;
      await delay(10);
    } while (Date.now() < deadline);
    throw new Error("Timed out waiting for " + op + ": " + JSON.stringify(reply));
  }
  async function writeBlocks(begin, end) {
    const stream = channel.openStream("pc", { file: "1", mp: "1", id: "resume-test", attempt });
    for (let offset = begin; offset < end; offset += block) {
      const header = Buffer.alloc(12);
      header.writeBigUInt64BE(BigInt(offset));
      header.writeUInt32BE(block, 8);
      await stream.write(header);
      await stream.write(data.subarray(offset, offset + block));
    }
    stream.close();
  }
  const initial = await rpc("offer", fields);
  assert.equal(initial.multipath, true);
  assert.deepEqual(initial.completed_ranges, []);
  await writeBlocks(0, block);
  await waitFor("progress", {}, p => p.bytes === block);
  assert.equal((await rpc("interrupt")).status, "cancelled");
  if (afterInterrupt) await afterInterrupt();
  attempt = "second";
  const resumed = await waitFor("offer", fields, p => p.status === "accepted");
  assert.deepEqual(resumed.completed_ranges, [[0, block]]);
  await writeBlocks(block, data.length);
  const sha256 = createHash("sha256").update(data).digest("hex");
  const receipt = await waitFor("commit", { size: data.length, sha256 }, p => p.status === "saved");
  assert.equal(receipt.sha256, sha256);
  return data;
}
