import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { runInNewContext } from "node:vm";

const demo = new URL("../../../examples/web-demo/", import.meta.url);
const storeSource = readFileSync(new URL("demo/file-drop.js", demo), "utf8");
const index = readFileSync(new URL("index.html", demo), "utf8");

interface HistoryItem {
  bytes: number;
  blobUrl?: string;
  element?: { remove(): void };
}

interface FileStore {
  active: Map<number, { parts: BlobPart[] }>;
  buffered: number;
  recent: HistoryItem[];
  begin(id: number, size: string | undefined, info: { mime?: string }): void;
  append(id: number, chunk: Uint8Array): void;
  discard(id: number): void;
  finish(id: number): Blob;
  remember(item: HistoryItem): void;
}

function makeStore(maxBytes: number, maxItems = 20, revoked: string[] = []): FileStore {
  return runInNewContext(storeSource + "\nnew FileDropStore(maxBytes, maxItems)", {
    Blob, maxBytes, maxItems, URL: { revokeObjectURL: (url: string) => revoked.push(url) },
  }, { filename: "demo/file-drop.js" });
}

test("File Drop rejects oversized and incomplete files without leaking the byte budget", () => {
  const files = makeStore(5);
  assert.throws(() => files.begin(1, "6", {}), /limit/i);
  assert.equal(files.active.size, 0);
  files.begin(1, "3", {});
  files.append(1, Uint8Array.of(1, 2));
  assert.throws(() => files.begin(1, "1", {}), /duplicate/i);
  assert.throws(() => files.append(1, Uint8Array.of(3, 4)), /declared/i);
  assert.equal(files.buffered, 2);
  assert.throws(() => files.finish(1), /incomplete/i);
  assert.equal(files.buffered, 0);
  assert.equal(files.active.size, 0);
});

test("Concurrent downloads share capacity and discarding one leaves the other intact", async () => {
  const files = makeStore(5);
  files.begin(1, undefined, {});
  files.begin(2, "4", { mime: "text/plain" });
  files.append(1, Uint8Array.of(9, 8, 7));
  files.append(2, Uint8Array.of(1, 2));
  assert.throws(() => files.append(1, Uint8Array.of(6)), /limit/i);
  assert.equal(files.buffered, 5);
  files.discard(1);
  files.discard(1);
  assert.equal(files.buffered, 2);
  files.append(2, Uint8Array.of(3, 4));
  const blob = files.finish(2);
  assert.equal(blob.type, "text/plain");
  assert.deepEqual(new Uint8Array(await blob.arrayBuffer()), Uint8Array.of(1, 2, 3, 4));
  assert.equal(files.buffered, 0);
});

test("Empty files work and thousands of tiny chunks keep their order with a bounded part list", async () => {
  const files = makeStore(4096);
  files.begin(1, "0", {});
  files.append(1, new Uint8Array());
  assert.equal(files.finish(1).size, 0);
  const data = Uint8Array.from({ length: 4096 }, (_, i) => i % 251);
  files.begin(2, String(data.length), {});
  for (const byte of data) files.append(2, Uint8Array.of(byte));
  assert.ok(files.active.get(2)!.parts.length <= 1024);
  assert.deepEqual(new Uint8Array(await files.finish(2).arrayBuffer()), data);
  assert.equal(files.buffered, 0);
});

test("History evicts by downloaded bytes and row count, removing rows and revoking each URL once", () => {
  const revoked: string[] = [], removed: string[] = [];
  const files = makeStore(5, 3, revoked);
  const add = (id: string, bytes: number, download = true) => files.remember({
    bytes, blobUrl: download ? id : undefined, element: { remove: () => { removed.push(id); } },
  });
  add("one", 2);
  add("two", 3);
  assert.equal(files.recent.length, 2);
  add("three", 5);
  assert.deepEqual(revoked, ["two", "one"]);
  assert.deepEqual(removed, revoked);
  for (const id of ["sent1", "sent2"]) add(id, 99, false);
  assert.equal(files.recent.length, 3);
  assert.equal(files.recent[2].blobUrl, "three");
  add("sent3", 99, false);
  add("sent4", 99, false);
  assert.equal(files.recent.length, 3);
  assert.deepEqual(revoked, ["two", "one", "three"]);
  assert.deepEqual(removed, [...revoked, "sent1"]);
});

// Run the actual page functions in isolation. Only replace browser and network dependencies.
function pageFunctions<T>(names: string[], globals: Record<string, unknown>): T {
  const source = names.map((name) => {
    const match = index.match(new RegExp(`^([ \\t]*)(?:async )?function ${name}\\([^\\n]*\\{[\\s\\S]*?^\\1\\}`, "m"));
    assert.ok(match, `Missing inline function ${name}`);
    return match[0];
  }).join("\n");
  return runInNewContext(source + "\n({" + names.join(",") + "})", {
    performance, WebSocket: { OPEN: 1 }, ...globals,
  }, { filename: "index.html" });
}

interface TargetActions {
  effectiveMultiTargets(ids: string[]): string[];
  toggleMultiTarget(ids: string[], id: string): string[];
  sendFileDropFiles(files: File[]): Promise<void>;
  streamVideoFile(file: File): void;
}

test("File and video never broadcast after a selected peer leaves or the last selection is cleared", async () => {
  const peers = ["lost", "a", "b"].map((peer_id) => ({ peer_id, transports: ["lan"] }));
  const apps = { fdTargets: ["lost"], vsTargets: ["lost"], fdOutbound: new Map(), fdBusy: false };
  const opens: Array<{ ch: string; dst: string | string[] }> = [];
  const alerts: string[] = [];
  const noop = () => {};
  let chunks = 0, nextId = 1;
  const page = pageFunctions<TargetActions>([
    "effectiveMultiTargets", "toggleMultiTarget", "sendFileDropFiles", "streamVideoFile",
  ], {
    state: { apps, peers, ws: { readyState: 1, bufferedAmount: 0, send: () => { chunks++; } } },
    toast: (text: string) => alerts.push(text),
    wsSend: (msg: { action: string; ch: string; dst: string | string[] }) => {
      if (msg.action === "stream_open") opens.push(msg);
    },
    nextStreamId: () => nextId++, peerShort: String, fmtBytes: String, DOT: "\u00b7",
    filesStore: makeStore(10), pushLog: noop, addTopoPulse: noop, renderFileDrop: noop,
    $: () => ({ style: {}, addEventListener: noop, play: async () => {} }),
    URL: { createObjectURL: () => "blob:video" }, stopVideoStreamSession: noop,
    document: { createElement: () => ({ getContext: noop }) }, setInterval: noop,
  });
  const file = new File(["ok"], "hello.txt");
  const sendBoth = async (ids: string[]) => {
    apps.fdTargets = apps.vsTargets = ids;
    await page.sendFileDropFiles([file]);
    page.streamVideoFile(file);
  };
  const cleared = page.toggleMultiTarget(["lost"], "lost");
  assert.deepEqual([...cleared], []);
  peers.shift();
  assert.deepEqual([...page.effectiveMultiTargets(["lost"])], []);
  await sendBoth(["lost"]);
  await sendBoth(cleared);
  assert.equal(opens.length, 0);
  assert.equal(chunks, 0);
  assert.equal(alerts.length, 4);
  await sendBoth(["lost", "a"]);
  await sendBoth(page.toggleMultiTarget(["a"], "b"));
  await sendBoth(page.toggleMultiTarget(["a"], "*"));
  assert.deepEqual(opens.map(({ ch, dst }) => [ch, typeof dst === "string" ? dst : [...dst]]), [
    ["file_drop", "a"], ["video_stream", "a"],
    ["file_drop", ["a", "b"]], ["video_stream", ["a", "b"]],
    ["file_drop", "*"], ["video_stream", "*"],
  ]);
  assert.equal(chunks, 3);
});

test("A late throughput reply cannot update or stop a restarted benchmark", async () => {
  const bench = {
    target: "a", running: false, runId: 0, kb: 1, dir: "upload", runMode: "single",
    totalBytes: 0, samples: [] as number[], crcOk: null as boolean | null,
  };
  const requests = [Promise.withResolvers<{ payload: string }>(), Promise.withResolvers<{ payload: string }>()];
  const sync: string[] = [];
  let sent = 0;
  const page = pageFunctions<{ runThroughputBench(): Promise<void> }>([
    "runThroughputBench", "stopThroughputBench", "stopLiveEvents",
  ], {
    state: { bench }, peerById: Boolean, peerShort: String, addTopoPulse: () => {}, renderBenchUi: () => {},
    postBenchSync: (_mode: string, action: string, target: string) => sync.push(action + " " + target),
    sendRequest: () => requests[sent++].promise, crc32Bytes: () => "1234", u8ToB64: () => "payload",
    pushLog: () => assert.fail("Unexpected benchmark error"),
  });
  const first = page.runThroughputBench();
  await page.runThroughputBench(); // Stop while the first request is pending.
  bench.target = "b";
  const second = page.runThroughputBench();
  assert.equal(sent, 2);
  const response = { payload: JSON.stringify({ bytes: 1024, crc32: "1234" }) };
  requests[0].resolve(response);
  await first;
  assert.equal(bench.running, true);
  assert.equal(bench.totalBytes, 0);
  assert.equal(bench.samples.length, 0);
  assert.equal(bench.crcOk, null);
  assert.deepEqual(sync, ["start a", "stop a", "start b"]);
  requests[1].resolve(response);
  await second;
  assert.equal(bench.running, false);
  assert.equal(bench.totalBytes, 1024);
  assert.equal(bench.samples.length, 1);
  assert.equal(bench.crcOk, true);
  assert.deepEqual(sync, ["start a", "stop a", "start b", "stop b"]);
});
