// Exercise the shipped /m app in separate browser profiles. No browser driver is required.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { randomBytes, randomUUID } from 'node:crypto';
import { once } from 'node:events';
import { existsSync, mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { crc32 } from 'node:zlib';
import { spawnDaemon } from '../../clients/js/hub/dist/sidecar.js';
import { waitFor } from './device-lab.mjs';

const chrome = process.env.CHROME || '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome';
assert(existsSync(chrome), 'Set CHROME to the Chrome or Chromium executable for the browser test.');

const hub = await spawnDaemon({ binaryPath: process.argv[2] ?? 'server/target/release/connekt-hub',
  listen: '127.0.0.1:0', noAdb: true, noUsbmux: true, noUdpDiscovery: true, noBonjour: true });
const { client } = hub;
const profiles = mkdtempSync(join(tmpdir(), 'connekt-chrome-'));
const open = new Set();
const online = async () => (await client.refreshPeers()).filter(p => p.transports.length);
async function launch(profile) {
  const before = new Set((await online()).map(p => p.peer_id));
  const child = spawn(chrome, ['--headless', '--no-first-run', '--no-default-browser-check',
    '--disable-background-networking', '--disable-extensions', '--disable-sync',
    '--user-data-dir=' + join(profiles, profile), new URL('/m', hub.ready.http_url).href],
    { stdio: 'ignore' });
  open.add(child);
  let failed;
  child.once('error', err => { failed = err; });
  const peer = await waitFor('Chrome /m to connect', async () => {
    if (failed) throw failed;
    assert(child.exitCode === null && !child.signalCode, 'Chrome exited before connecting');
    return (await online()).find(p => !before.has(p.peer_id));
  });
  const info = (await client.channel('device_info').requestTo(peer.peer_id, '', 4000)).json();
  assert.equal(info.platform, 'web');
  assert.equal(info.peer_id, peer.peer_id);
  return { child, id: peer.peer_id, device: peer.device_id };
}

async function stop(child) {
  if (child.pid && child.exitCode === null && !child.signalCode) {
    const exited = once(child, 'exit');
    const timer = setTimeout(() => child.kill('SIGKILL'), 5000);
    try {
      child.kill('SIGTERM');
      await exited;
    } finally {
      clearTimeout(timer);
    }
  }
  open.delete(child);
}
process.once('exit', () => { for (const child of open) child.kill('SIGTERM'); });
process.once('SIGINT', () => process.exit(130));
process.once('SIGTERM', () => process.exit(143));

async function echo(id) {
  const bytes = randomBytes(65537);
  const reply = await client.channel('bench_echo').requestTo(id, bytes, 5000);
  assert.deepEqual(Buffer.from(reply.bytes), bytes);
}

try {
  const a = await launch('a');
  const b = await launch('b');
  assert.notEqual(a.device, b.device, 'Different browser profiles must have separate device IDs');
  await Promise.all([echo(a.id), echo(b.id)]);
  const receipts = [];
  const id = randomUUID();
  const data = randomBytes(2 * 1024 * 1024);
  client.channel('stream_receipt').onMessage(msg => {
    const body = JSON.parse(msg.text);
    if (body.receipt_id === id) receipts.push({ src: msg.src, ...body });
  });
  const stream = client.channel('stream_demo').openStream([a.id, b.id],
    { size: String(data.length), receipt_id: id });
  await stream.write(data.subarray(0, data.length / 2));
  await echo(b.id);
  await stop(b.child);
  await waitFor('second browser to leave', async () => !(await online()).some(p => p.peer_id === b.id));
  await echo(a.id);
  const again = await launch('b');
  assert.equal(again.device, b.device, 'Reopening the same profile should retain the device ID');
  assert.notEqual(again.id, b.id, 'Reopening a page should create a fresh peer');
  await stream.write(data.subarray(data.length / 2));
  stream.close();
  await waitFor('browser file receipt', () => receipts.length > 0);
  await Promise.all([echo(again.id), echo(a.id)]);
  assert.deepEqual(receipts, [{ src: a.id, receipt_id: id, ok: true, bytes: data.length,
    crc32: crc32(data).toString(16).padStart(8, '0') }]);
  console.log('[PASS] Chrome /m: two browsers, one closed and reopened mid-transfer, one correct file receipt.');
} finally {
  await Promise.allSettled([...open].map(stop));
  await hub.stop();
  rmSync(profiles, { recursive: true, force: true, maxRetries: 3 });
}
