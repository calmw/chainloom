#!/usr/local/bin/node
// Loads the requested solc release. No filesystem or URL import callback is provided to solc-js.
const solc = require('solc');
const fs = require('node:fs');

function load(version) {
  if (!version) return Promise.resolve(solc);
  return new Promise((resolve, reject) => {
    solc.loadRemoteVersion(version, (err, snapshot) => (err ? reject(err) : resolve(snapshot)));
  });
}

async function listVersions() {
  const response = await fetch('https://binaries.soliditylang.org/bin/list.json');
  if (!response.ok) throw new Error('compiler list unavailable');
  const body = await response.json();
  const versions = (body.builds || []).map((build) => {
    const long = String(build.longVersion || '');
    return long.startsWith('v') ? long : `v${long}`;
  }).filter(Boolean);
  versions.reverse();
  return versions;
}

async function main() {
  const args = process.argv.slice(2);
  if (args[0] === '--version') {
    console.log(solc.version());
    return;
  }
  if (args[0] === '--list') {
    process.stdout.write(JSON.stringify(await listVersions()));
    return;
  }
  let version = '';
  let index = 0;
  if (args[0] === '--compiler') {
    version = args[1] || '';
    index = 2;
  }
  const compiler = await load(version);
  const input = fs.readFileSync(0, 'utf8');
  process.stdout.write(compiler.compile(input));
  void index;
}

main().catch((error) => {
  console.error(error && error.message ? error.message : error);
  process.exit(1);
});
