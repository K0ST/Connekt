// Run after building the debug Hub. Each JSON line records one checked workload.
import { createHash } from 'node:crypto';
import { fileURLToPath } from 'node:url';
import { setTimeout as sleep } from 'node:timers/promises';
import assert from 'node:assert/strict';
import { ConnektClient } from '../../clients/js/src/client.ts';
import { spawnDaemon } from '../../clients/js/src/sidecar.ts';
const hub = await spawnDaemon({
  listen: '127.0.0.1:0',
  binaryPath: fileURLToPath(new URL('../../server/target/debug/connekt-hub', import.meta.url)),
  transports: ['lan'],
  enableBonjour: false,
  enableUdpDiscovery: false,
});
const peers = Array.from(
  { length: 3 },
  () =>
    new ConnektClient({
      advanced: {
        persistIdentity: false,
        autoReconnect: false,
        concurrentSmallFiles: process.argv.includes('--concurrent-small-files'),
      },
    }),
);
const [firstSender, receiver, secondSender] = peers;
const largeBytes = 16 * 1024 * 1024,
  smallBytes = 4096,
  smallFileCount = 80,
  streamChunkBytes = 32768,
  streamChunkCount = 300,
  requestCount = 400;
const large = new Uint8Array(largeBytes).fill(42),
  bigBlob = new Blob([large]),
  smalls = Array.from({ length: smallFileCount }, (_, i) => new Uint8Array(smallBytes).fill(i)),
  smallBlobs = smalls.map((s) => new Blob([s]));
const sha256 = (b) => createHash('sha256').update(b).digest('hex');
const bigHash = sha256(large),
  smallHash = smalls.map(sha256);
const streamData = Array.from({ length: streamChunkCount }, (_, i) => {
  const buf = Buffer.alloc(streamChunkBytes, i % 251);
  buf.writeUInt32BE(i, 0);
  return buf;
});
const streamHash = createHash('sha256');
streamData.forEach((d) => streamHash.update(d));
const rawHash = streamHash.digest('hex');
const quantile = (a, p) =>
  a.length ? Number([...a].sort((a, b) => a - b)[Math.max(0, Math.ceil(a.length * p) - 1)].toFixed(2)) : null;
function stamp(events) {
  events.push(performance.now());
}
function gap(events) {
  return quantile(
    events.slice(1).map((timestamp, i) => timestamp - events[i]),
    1,
  );
}
function duration(fn, ms, what) {
  let t;
  return Promise.race([
    fn,
    new Promise((_, r) => (t = setTimeout(() => r(new Error('deadline ' + what)), ms))),
  ]).finally(() => clearTimeout(t));
}
let currentRun;
let runId = 0;

async function run(classes, sameSender = false) {
  currentRun = {
    events: { big: [], small: [], raw: [], rpc: [] },
    rpc: [],
    small: [],
    firstBig: Promise.withResolvers(),
    rawDone: Promise.withResolvers(),
    finished: {},
    started: {},
    start: performance.now(),
  };
  const sample = currentRun;
  const start = sample.start;
  const timed = async (kind, operation) => {
    sample.started[kind] = performance.now() - start;
    await operation();
    sample.finished[kind] = performance.now() - start;
  };
  const big = async () => {
    const receipt = await firstSender
      .channel('mixed.big')
      .sendFileTo(receiver.peerId, bigBlob, { id: 'b' + runId, name: 'big.bin', timeoutMs: 3500 });
    assert.equal(receipt.sha256, bigHash);
    assert.equal(receipt.size, largeBytes);
  };
  const small = async () => {
    const peer = sameSender ? firstSender : secondSender;
    for (let i = 0; i < smallFileCount; i++) {
      const t = performance.now();
      const receipt = await peer
        .channel('mixed.small')
        .sendFileTo(receiver.peerId, smallBlobs[i], {
          id: 's' + runId + '-' + i,
          name: 'file-' + i + '.bin',
          timeoutMs: 3500,
        });
      assert.equal(receipt.sha256, smallHash[i]);
      assert.equal(receipt.size, smallBytes);
      sample.small.push(performance.now() - t);
      stamp(sample.events.small);
      if (i + 1 < smallFileCount) await sleep(9);
    }
  };
  const raw = async () => {
    const stream = firstSender.channel('mixed.raw').openStream(receiver.peerId);
    const scheduledAt = performance.now();
    for (let i = 0; i < streamChunkCount; i++) {
      const wait = scheduledAt + i * 6 - performance.now();
      if (wait > 0) await sleep(wait);
      await stream.write(streamData[i]);
    }
    stream.close();
    await sample.rawDone.promise;
  };
  const rpc = async () => {
    const scheduledAt = performance.now(),
      jobs = [];
    const one = async (i) => {
      const tag = 'r' + runId + '-' + i,
        t = performance.now();
      const resp = await firstSender.channel('mixed.rpc').requestTo(receiver.peerId, tag, 2000);
      assert.equal(resp.text, tag);
      sample.rpc.push(performance.now() - t);
      stamp(sample.events.rpc);
    };
    for (let i = 0; i < requestCount; i++) {
      const wait = scheduledAt + i * 4.5 - performance.now();
      if (wait > 0) await sleep(wait);
      jobs.push(one(i));
    }
    await Promise.all(jobs);
  };
  const jobs = [];
  if (classes.includes('big')) {
    jobs.push(timed('big', big));
    if (classes.length > 1) await duration(sample.firstBig.promise, 4000, 'first bulk write');
  }
  if (classes.includes('small')) jobs.push(timed('small', small));
  if (classes.includes('raw')) jobs.push(timed('raw', raw));
  if (classes.includes('rpc')) jobs.push(timed('rpc', rpc));
  await duration(Promise.all(jobs), 15_000, 'entire run');
  const spans = Object.fromEntries(
    classes.map((kind) => [
      kind,
      [+(sample.events[kind][0] - start).toFixed(1), +(sample.events[kind].at(-1) - start).toFixed(1)],
    ]),
  );
  const lo = Math.max(...classes.map((kind) => sample.events[kind][0])),
    hi = Math.min(...classes.map((kind) => sample.events[kind].at(-1)));
  const report = {
    id: runId++,
    classes,
    sameSender,
    concurrentSmallFiles: process.argv.includes('--concurrent-small-files'),
    finish: Object.fromEntries(
      classes.map((kind) => [kind, +(sample.finished[kind] - sample.started[kind]).toFixed(1)]),
    ),
    spans,
    counts: Object.fromEntries(classes.map((kind) => [kind, sample.events[kind].length])),
    allOverlapMs: +Math.max(0, hi - lo).toFixed(1),
    inOverlap: Object.fromEntries(
      classes.map((kind) => [kind, sample.events[kind].filter((v) => v >= lo && v <= hi).length]),
    ),
    rpcLatency: [
      quantile(sample.rpc, 0.5),
      quantile(sample.rpc, 0.95),
      quantile(sample.rpc, 0.99),
      quantile(sample.rpc, 1),
    ],
    smallLatency: [
      quantile(sample.small, 0.5),
      quantile(sample.small, 0.95),
      quantile(sample.small, 0.99),
      quantile(sample.small, 1),
    ],
    longestReceiveGap: { big: gap(sample.events.big), raw: gap(sample.events.raw) },
    bulkMiBps: classes.includes('big')
      ? +(largeBytes / 1048576 / ((sample.finished.big - sample.started.big) / 1000)).toFixed(2)
      : null,
  };
  console.log(JSON.stringify(report));
}
try {
  await Promise.all(peers.map((p) => p.connect(hub.ready.device_ws_url)));
  receiver.channel('mixed.rpc').onRequest((r) => r.payload);
  for (const kind of ['big', 'small'])
    receiver.channel('mixed.' + kind).onFile(async (f) => {
      const sample = currentRun;
      const sha = createHash('sha256');
      let count = 0;
      const i = kind === 'small' ? Number(f.name.match(/\d+/)[0]) : -1;
      await f.saveAs({
        name: f.name,
        async createWritable() {
          return {
            async write(buf) {
              if (kind === 'big') await sleep(5);
              sha.update(buf);
              count += buf.length;
              if (kind === 'big') {
                stamp(sample.events.big);
                sample.firstBig.resolve();
              }
            },
            async close() {
              assert.equal(sha.digest('hex'), kind === 'big' ? bigHash : smallHash[i]);
              assert.equal(count, kind === 'big' ? largeBytes : smallBytes);
            },
            async abort() {},
          };
        },
      });
    });
  receiver.channel('mixed.raw').onStream(async (stream) => {
    const sample = currentRun,
      sha = createHash('sha256');
    let n = 0;
    try {
      for await (const buf of stream) {
        sha.update(buf.bytes);
        n += buf.size;
        stamp(sample.events.raw);
      }
      assert.equal(n, streamChunkBytes * streamChunkCount);
      assert.equal(sha.digest('hex'), rawHash);
      sample.rawDone.resolve();
    } catch (x) {
      sample.rawDone.reject(x);
    }
  });
  for (let i = 0; i < 20; i++)
    await firstSender.channel('mixed.rpc').requestTo(receiver.peerId, 'warm' + i, 2000);
  const all = ['big', 'small', 'raw', 'rpc'];
  for (let rep = 0; rep < 3; rep++) {
    const cases = [
      [['big'], false],
      [['small'], false],
      [['raw'], false],
      [['rpc'], false],
      [all, true],
      [all, false],
    ];
    if (rep === 1) cases.reverse();
    if (rep === 2) cases.push(...cases.splice(0, 3));
    for (const [classes, sameSender] of cases) await run(classes, sameSender);
  }
} finally {
  peers.forEach((x) => x.disconnect());
  await hub.stop();
}
