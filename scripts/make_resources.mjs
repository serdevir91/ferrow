// Builds adblock-rust resources (scriptlets + redirect stubs) from uBlock Origin's source.
//
//   node scripts/make_resources.mjs <uBlock checkout> <out.json>
//
// Scriptlets (src/js/resources/scriptlets.js, ES modules) become "fn/javascript" resources with their
// dependencies; redirect stubs (src/js/redirect-resources.js + src/web_accessible_resources) become
// base64 files. uBlock Origin's resources are GPLv3: the JSON is published as a separate release asset
// (tag adblock-resources) and downloaded at runtime, never bundled in the app.
import { readFileSync, writeFileSync } from 'node:fs';
import { join, extname } from 'node:path';
import { pathToFileURL } from 'node:url';

const [ubo, out] = process.argv.slice(2);
if (!ubo || !out) { console.error('usage: make_resources.mjs <uBlock dir> <out.json>'); process.exit(2); }

const b64 = (s) => Buffer.from(s).toString('base64');
const resources = [];

// ---- scriptlets
const { builtinScriptlets } = await import(pathToFileURL(join(ubo, 'src/js/resources/scriptlets.js')).href);
const known = new Set(builtinScriptlets.map((s) => s.name));
for (const s of builtinScriptlets) {
  if (typeof s.fn !== 'function') continue;
  resources.push({
    name: s.name,
    aliases: s.aliases || [],
    // Invoked scriptlets (name.js) must be application/javascript for adblock-rust; helpers (name.fn) are fn/javascript.
    kind: { mime: s.name.endsWith('.js') ? 'application/javascript' : 'fn/javascript' },
    content: b64(s.fn.toString()),
    dependencies: (s.dependencies || []).filter((d) => known.has(d)),
  });
}
const scriptlets = resources.length;

// ---- redirect stubs (no-op IMA, VAST, analytics, 1 s mp4 ...)
const MIME = { '.js': 'application/javascript', '.html': 'text/html', '.gif': 'image/gif', '.png': 'image/png',
  '.mp4': 'video/mp4', '.mp3': 'audio/mp3', '.xml': 'text/xml', '.txt': 'text/plain', '.json': 'application/json', '.css': 'text/css' };
const { default: map } = await import(pathToFileURL(join(ubo, 'src/js/redirect-resources.js')).href);
for (const [name, info] of map) {
  const file = name;
  const mime = MIME[extname(name)];
  if (!mime) continue;
  let content;
  try { content = readFileSync(join(ubo, 'src/web_accessible_resources', file)); } catch { continue; }
  const aliases = info && info.alias ? [].concat(info.alias) : [];
  resources.push({ name, aliases, kind: { mime }, content: content.toString('base64') });
}
writeFileSync(out, JSON.stringify(resources));
console.log(`scriptlets=${scriptlets} redirects=${resources.length - scriptlets} bytes=${JSON.stringify(resources).length}`);
