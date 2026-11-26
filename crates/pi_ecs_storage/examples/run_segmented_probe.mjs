// node crates/pi_ecs_storage/examples/run_segmented_probe.mjs <segmented_probe.wasm>
import { readFile } from 'node:fs/promises';

const bytes = await readFile(process.argv[2]);
const { instance } = await WebAssembly.instantiate(bytes);
const { measure, prepare } = instance.exports;
prepare();
const cases = ['scan-by-index', 'permuted-lookup', 'scan-by-segment', 'fresh-growth', 'slot-reuse'];

for (const [id, name] of cases.entries()) {
  const repeats = id === 3 ? 1 : 256;
  const expected = (id === 3 ? 65536n : 65536n * 65537n / 2n) * BigInt(repeats);
  const samples = [[], []];
  for (let round = 0; round < 10; round++) {
    for (const backend of [round % 2, 1 - round % 2]) {
      const start = performance.now();
      const checksum = measure(backend, id, repeats);
      const elapsed = performance.now() - start;
      if (checksum !== expected) throw new Error(name + ": checksum mismatch");
      if (round > 0) samples[backend].push(elapsed);
    }
  }
  const [a, b] = samples.map(times => times.sort((x, y) => x - y)[4]);
  console.log(name.padEnd(18), 'contiguous=' + a.toFixed(3) + ' ms', 'segmented=' + b.toFixed(3) + ' ms', 'ratio=' + (b / a).toFixed(2) + 'x');
}
