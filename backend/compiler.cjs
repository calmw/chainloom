#!/usr/local/bin/node
// No filesystem or URL import callback is provided to solc-js.
const solc = require('solc');
const fs = require('node:fs');
if (process.argv[2] === '--version') {
  console.log(solc.version());
} else {
  const input = fs.readFileSync(0, 'utf8');
  process.stdout.write(solc.compile(input));
}
