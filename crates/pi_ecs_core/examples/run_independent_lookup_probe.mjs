// node crates/pi_ecs_core/examples/run_independent_lookup_probe.mjs <independent_lookup_probe.wasm>
import { readFile } from 'node:fs/promises';

const { instance } = await WebAssembly.instantiate(await readFile(process.argv[2]));
const { prepare, measure } = instance.exports;
const repeats = 16;
const expected = 65536n * 65537n / 2n * BigInt(repeats);
const names = ['raw-slot', 'independent-get', 'world-pin', 'query-get', 'query-cursor', 'scope-get-mut', 'scope-query'];
const times = names.map(() => []);
prepare();
for (let round = 0; round < 10; round++) {
  for (let n = 0; n < names.length; n++) {
    const id = (n + round) % names.length;
    const start = performance.now();
    const checksum = measure(id, repeats);
    const elapsed = performance.now() - start;
    if (checksum !== expected) throw new Error(names[id] + ': checksum mismatch');
    if (round > 0) times[id].push(elapsed);
  }
}
for (const [id, name] of names.entries()) {
  times[id].sort((a, b) => a - b);
  console.log('lookup', name.padEnd(12), times[id][4].toFixed(3) + ' ms / ' + 65536 * repeats + ' keys');
}
