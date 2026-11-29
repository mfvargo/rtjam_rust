import { readFileSync } from 'node:fs';

const patterns = {
  markers: [[16383, 0], [0, -8192]],
  swapped: [[0, 12000], [-12000, 0]],
  'silence-a': [[0, 0], [0, -8192]],
  'silence-b': [[16383, 0], [0, 0]],
};

const [phase, ...paths] = process.argv.slice(2);
if (!Object.hasOwn(patterns, phase) || paths.length === 0) {
  console.error('usage: node verify-captures.mjs PHASE LOG [LOG...]');
  process.exit(2);
}

for (const path of paths) {
  const text = readFileSync(path, 'utf8');
  const matches = [...text.matchAll(/^capture phase=(\S+) endpoint=(\S+) frames=(\d+) raw_s16_native_hex=([0-9a-f]+)$/gm)];
  if (matches.length !== 2 || new Set(matches.map((match) => match[2])).size !== 2) {
    throw new Error(`${path}: expected two distinct capture endpoints`);
  }
  for (const [, observedPhase, endpoint, count, hex] of matches) {
    const index = endpoint === 'client_capture' ? 0 : endpoint === 'recorder' ? 1 : -1;
    if (index < 0) throw new Error(`${path}: unexpected endpoint ${endpoint}`);
    const frame = Buffer.alloc(4);
    frame.writeInt16LE(patterns[phase][index][0], 0);
    frame.writeInt16LE(patterns[phase][index][1], 2);
    const expected = Buffer.concat(Array(512).fill(frame));
    const actual = Buffer.from(hex, 'hex');
    if (observedPhase !== phase || count !== '512' || !actual.equals(expected)) {
      throw new Error(`${path}: incorrect ${endpoint} capture`);
    }
  }
  for (const message of [
    'cleanup: restored original loopback timer source',
    'cleanup: virtual PCM endpoints have no observed owners',
  ]) {
    if (!text.split('\n').includes(message)) throw new Error(`${path}: missing ${message}`);
  }
  console.log(`${path}: ${phase} captures verified`);
}
