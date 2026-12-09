// Exercise the shipped /m app in separate browser profiles. No browser driver is required.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { createHash, randomBytes, randomUUID } from 'node:crypto';
import { once } from 'node:events';
import { createServer } from 'node:http';
import { existsSync, mkdtempSync, readFileSync, writeFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { crc32 } from 'node:zlib';
import { spawnDaemon } from '../../clients/js/hub/dist/sidecar.js';
import { waitFor } from './device-lab.mjs';

const chrome = process.env.CHROME || '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome';
assert(existsSync(chrome), 'Set CHROME to the Chrome or Chromium executable for the browser test.');

const profiles = mkdtempSync(join(tmpdir(), 'connekt-chrome-'));
const hub = await spawnDaemon({ binaryPath: process.argv[2] ?? 'server/target/release/connekt-web-demo',
  listen: '127.0.0.1:0', transports: ['lan'], pairing: { dir: join(profiles, 'pairings') },
  enableUdpDiscovery: false, enableBonjour: false }).catch(error => {
  rmSync(profiles, { recursive: true, force: true });
  throw error;
});
const { client } = hub;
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

// Load the shipped module in real Chrome and exercise its writable file
// handle implementation against the browser's private file system.
async function verifiedFiles() {
  const source = await (await fetch(new URL('/sdk/connekt-client.js', hub.ready.http_url))).text();
  const payload = randomBytes(512 * 1024 + 17);
  const original = join(profiles, 'browser-source.bin');
  writeFileSync(original, payload);
  const html = `<script type="module">
  try {
    const { ConnektClient } = await import('/client.js');
    const browser = await ConnektClient.connect({
      lan: { url: ${JSON.stringify(hub.ready.device_ws_url)} },
      advanced: { persistIdentity: false },
    });
    const root = await navigator.storage.getDirectory();
    const handle = await root.getFileHandle('saved.bin', { create: true });
    const picked = await root.getDirectoryHandle('picked', { create: true });
    const existing = await picked.getFileHandle('photo.bin', { create: true });
    const writer = await existing.createWritable();
    await writer.write('keep me');
    await writer.close();
    const handles = [];
    const cancelled = Promise.withResolvers();
    browser.channel('verified').onFile(async file => {
      if (file.meta.projectId !== '10086') return file.reject('wrong project');
      const limit = { maxBytes: ${payload.length} };
      if (file.meta.mode === 'cancel') {
        try { await file.save(limit); cancelled.resolve('unexpected success'); }
        catch { cancelled.resolve('interrupted'); }
      }
      else if (file.meta.mode === 'private') handles.push(await file.save(limit));
      else if (file.meta.mode === 'folder') handles.push(await file.saveTo(picked, limit));
      else if (file.meta.mode === 'exact') handles.push(await file.saveAs(handle, limit));
      else file.reject('unknown mode');
    });
    await browser.channel('test-ready').request('ready', 15000);
    const inbox = await (await root.getDirectoryHandle('connekt')).getDirectoryHandle('inbox');
    if (await cancelled.promise !== 'interrupted') throw new Error('Cancelled file was saved');
    for (let tries = 0; ; tries++) {
      try { await inbox.getFileHandle('unfinished.bin'); }
      catch (error) { if (error.name === 'NotFoundError') break; throw error; }
      if (tries >= 100) throw new Error('Private file left behind after cancellation');
      await new Promise(resolve => setTimeout(resolve, 20));
    }
    if (handles.length !== 4 || !await handles[0].isSameEntry(await inbox.getFileHandle('photo.bin')) ||
        !await handles[1].isSameEntry(await inbox.getFileHandle('photo (1).bin')) ||
        !await handles[2].isSameEntry(await picked.getFileHandle('photo (1).bin')) ||
        !await handles[3].isSameEntry(handle) || await (await existing.getFile()).text() !== 'keep me') {
      throw new Error('Wrong destination or overwritten file');
    }
    for (const saved of handles) {
      const bytes = await (await saved.getFile()).arrayBuffer();
      const hash = await crypto.subtle.digest('SHA-256', bytes);
      const hex = Array.from(new Uint8Array(hash), b => b.toString(16).padStart(2, '0')).join('');
      if (hex !== '${createHash("sha256").update(payload).digest("hex")}') throw new Error('Wrong stored bytes');
    }
    const file = await handle.getFile();
    const saved = await browser.channel('verified').sendFile(file, { meta: { usage: 'return' } });
    await fetch('/complete', { method: 'POST', body: JSON.stringify(saved) });
  } catch (error) {
    await fetch('/complete', { method: 'POST', body: JSON.stringify({ error: String(error) }) });
  }
  </script>`;
  let result;
  const server = createServer((req, res) => {
    if (req.url === '/complete' && req.method === 'POST') {
      let body = '';
      req.setEncoding('utf8');
      req.on('data', part => { if (body.length < 4096) body += part; });
      req.on('end', () => { result = body; res.end('ok'); });
    } else if (req.url === '/client.js') {
      res.setHeader('Content-Type', 'text/javascript');
      res.end(source);
    } else {
      res.setHeader('Content-Type', 'text/html');
      res.end(html);
    }
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  const files = client.channel('verified');
  const inbox = files.onFile(file => {
    assert.deepEqual(file.meta, { usage: 'return' });
    return file.saveTo(profiles, { name: 'return.bin', maxBytes: payload.length });
  });
  const ready = client.channel('test-ready').onRequest(async req => {
    await assert.rejects(files.sendFileTo(req.src, original, {
      name: 'unfinished.bin', meta: { mode: 'cancel', projectId: '10086' },
      onProgress(p) { if (p.stage === 'sending' && p.bytes > 0) p.cancel(); },
    }), { code: 'CANCELLED' });
    for (const [mode, name] of [['private', 'photo.bin'], ['private', 'photo (1).bin'],
      ['folder', 'photo (1).bin'], ['exact', 'saved.bin']]) {
      const receipt = await files.sendFileTo(req.src, original, { name: 'photo.bin', meta: { mode, projectId: '10086' } });
      assert.equal(receipt.name, name);
    }
    return 'ok';
  });
  const child = spawn(chrome, ['--headless', '--no-first-run', '--disable-background-networking',
    '--disable-sync', '--disable-extensions', '--user-data-dir=' + join(profiles, 'files'),
    'http://127.0.0.1:' + server.address().port], { stdio: 'ignore' });
  open.add(child);
  try {
    const receipt = JSON.parse(await waitFor('verified Chrome file round trip', () => result, 30000));
    assert.equal(receipt.error, undefined, receipt.error);
    assert.equal(receipt.name, 'return.bin');
    assert.equal(receipt.size, payload.length);
    assert.deepEqual(readFileSync(join(profiles, 'return.bin')), payload);
    console.log('[PASS] Chrome verified meta, save/saveTo/saveAs, duplicate names, cancelled download cleanup and byte-for-byte return.');
  } finally {
    inbox.cancel();
    ready.cancel();
    server.close();
    await stop(child);
  }
}

try {
  const page = await fetch(new URL('/m', hub.ready.http_url));
  await page.body?.cancel();
  assert.equal(page.status, 200, 'Expected /m from the Web Demo binary');
  await verifiedFiles();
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
