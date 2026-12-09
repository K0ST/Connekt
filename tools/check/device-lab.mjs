// Host-side helpers for the release tests. Only touch the two test ports.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createConnection, createServer } from 'node:net';
import { once } from 'node:events';
import { setTimeout as delay } from 'node:timers/promises';
import { crc32 } from 'node:zlib';

export const packages = ['dev.mobra.connekt.demo.appa', 'dev.mobra.connekt.demo.appb'];
export const appPort = 19527;
export const bridgePort = 29527;
const usbPrefixes = ['tcp:', 'localabstract:connekt.usb.'];
export const usbEndpoints = port => usbPrefixes.map(prefix => prefix + port);

export function command(program, ...args) {
  return execFileSync(program, args, { encoding: 'utf8', timeout: 20000 }).trim();
}

export function adb(serial, ...args) {
  return command('adb', '-s', serial, ...args);
}

export function androidDevices(list, requested) {
  // The Hub installs a reverse mapping on *every* online ADB target.
  const online = list.split('\n').map(line => line.trim().split(/\s+/))
    .filter(parts => parts[1] === 'device');
  assert(online.length === 2 && online.every(parts => parts.some(field => field.startsWith('usb:'))),
    'Use exactly two USB Android phones. Disconnect other ADB targets, including emulators and wireless ADB.');
  const devices = online.map(parts => parts[0]);
  const serials = requested?.length ? requested : devices;
  assert(serials.length === 2 && new Set(serials).size === 2 && serials.every(s => devices.includes(s)),
    'ANDROIDS must list the two connected USB serials, in test order.');
  return serials;
}

export function mapping(list, port) {
  const endpoint = typeof port === 'number' ? 'tcp:' + port : port;
  for (const line of list.trim().split('\n')) {
    const [source, target] = line.trim().split(/\s+/).slice(-2);
    if (source === endpoint) return target;
  }
}

export async function waitFor(label, read, timeout = 20000) {
  const deadline = performance.now() + timeout;
  do {
    const result = await read();
    if (result) return result;
    await delay(150);
  } while (performance.now() < deadline);
  throw new Error('Timed out waiting for ' + label);
}

// Leave ADB and the other phone running. Drop accepted sockets and refuse
// reconnects until the Hub and the phone both report Wi-Fi as the only link.
export async function usbSwitch(serial, run = adb, ports = { appPort, bridgePort }, pairing = false) {
  const bridges = [];
  try {
    for (const prefix of pairing ? usbPrefixes : ['tcp:']) {
      bridges.push(await bridgeEndpoint(serial, run, prefix + ports.appPort, prefix + ports.bridgePort));
    }
    return {
      pause() { for (const bridge of bridges) bridge.pause(); },
      resume() { for (const bridge of bridges) bridge.resume(); },
      close() { for (const bridge of bridges) bridge.close(); },
    };
  } catch (error) {
    for (const bridge of bridges) bridge.close();
    throw error;
  }
}

async function bridgeEndpoint(serial, run, source, destination) {
  const list = () => run(serial, 'reverse', '--list');
  const target = await waitFor('the test Hub USB bridge for ' + serial, () => mapping(list(), destination));
  assert.match(target, /^tcp:\d+$/);
  const sockets = new Set();
  let enabled = true;
  const server = createServer(phone => {
    if (!enabled) return phone.destroy();
    const hub = createConnection(Number(target.slice(4)), '127.0.0.1');
    for (const socket of [phone, hub]) {
      sockets.add(socket);
      socket.on('error', () => socket.destroy());
      socket.on('close', () => {
        sockets.delete(socket);
        phone.destroy();
        hub.destroy();
      });
    }
    phone.pipe(hub).pipe(phone);
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  const local = 'tcp:' + server.address().port;
  let installed = false;
  const pause = () => {
    enabled = false;
    for (const socket of sockets) socket.destroy();
  };
  const close = () => {
    process.off('exit', cleanup);
    pause();
    server.close();
    if (installed && mapping(list(), source) === local) run(serial, 'reverse', '--remove', source);
  };
  const cleanup = () => {
    try { close(); } catch (error) { console.error('USB cleanup:', error.message); }
  };
  try {
    run(serial, 'reverse', '--no-rebind', source, local);
    installed = true;
    assert.equal(mapping(list(), source), local, 'Demo port already occupied on ' + serial);
    process.once('exit', cleanup);
    return { pause, resume() { enabled = true; }, close };
  } catch (error) {
    close();
    throw error;
  }
}

export function isActive(peer, transport) {
  return peer.active_transport === transport && peer.transports.includes(transport);
}

export function selectAndroid(peers, serials) {
  return serials.map((serial, i) => peers.find(p => p.platform === 'android'
    && p.serial === serial && p.package_name === packages[i] && isActive(p, 'adb')));
}

// Select from a single snapshot. A suspended session retains its last active transport.
export function selectPhones(peers, serials, bundleId) {
  const android = selectAndroid(peers, serials);
  const ios = peers.filter(p => p.platform === 'ios' && p.serial && isActive(p, 'usbmux')
    && (bundleId ? p.package_name === bundleId : p.package_name.endsWith('.connekt.demo')));
  assert(ios.length <= 1, 'Multiple iOS demos connected. Select one with IOS_BUNDLE.');
  const selected = [...android, ios[0]];
  if (!selected.every(p => p?.transports.includes('lan'))) return;
  assert.equal(new Set(selected.map(p => p.peer_id)).size, 3, 'Duplicate peer ID');
  assert.equal(new Set(selected.map(p => p.serial)).size, 3, 'Duplicate physical device');
  return selected;
}

export function verifyReceipts(messages, id, peers, bytes) {
  const matches = messages.filter(m => m.body.receipt_id === id);
  const expected = peers.map(p => p.peer_id).sort();
  assert.deepEqual(matches.map(m => m.src).sort(), expected, 'Missing, duplicate or misrouted receipt');
  const checksum = crc32(bytes).toString(16).padStart(8, '0');
  for (const { body } of matches) {
    assert.equal(body.ok, true);
    assert.equal(body.status, 'EOF');
    assert.equal(body.bytes, bytes.length);
    assert.equal(body.crc32, checksum);
  }
}

// devicectl lists both the incoming directory and finished files recursively.
export function iPhoneFile(files, filename) {
  const matches = files.filter(f => f.relativePath.endsWith('_' + filename));
  assert(matches.length <= 1, 'Duplicate iPhone file');
  const file = matches[0];
  if (!file) return;
  const name = file.relativePath.split('/').at(-1);
  const complete = file.relativePath === name;
  assert(complete || file.relativePath === 'incoming/' + name, 'Unexpected iPhone file location');
  return { name, size: file.metadata.size, complete };
}
