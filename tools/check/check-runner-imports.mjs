// Link the real test programs without evaluating them or opening any devices.
import { readFile, readdir } from 'node:fs/promises';
import { stripTypeScriptTypes } from 'node:module';
import { SourceTextModule, SyntheticModule } from 'node:vm';

const directory = new URL('./', import.meta.url);
const modules = new Map();

async function load(id) {
  if (id.startsWith('node:')) {
    const builtin = await import(id);
    return new SyntheticModule(Object.keys(builtin), () => {}, { identifier: id });
  }
  const source = await readFile(new URL(id), 'utf8');
  const js = id.endsWith('.ts') ? stripTypeScriptTypes(source, { mode: 'transform' }) : source;
  return new SourceTextModule(js, { identifier: id });
}

function resolve(id) {
  if (!modules.has(id)) modules.set(id, load(id));
  return modules.get(id);
}

const runners = (await readdir(directory)).filter(name => name.endsWith('.mjs')).sort();
for (const name of runners) {
  const runner = await resolve(new URL(name, directory).href);
  if (runner.status === 'unlinked') {
    await runner.link((specifier, parent) => resolve(new URL(specifier, parent.identifier).href));
  }
}
console.log('Verified static imports in ' + runners.length + ' check scripts.');
