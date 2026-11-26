// node crates/pi_ecs_core/examples/run_table_scan_probe.mjs <table_scan_probe.wasm>
import { readFile } from 'node:fs/promises';

const { instance } = await WebAssembly.instantiate(await readFile(process.argv[2]));
const { prepare, scan } = instance.exports;
const repeats = 32;
const expected = 65536n * 65537n / 2n * BigInt(repeats);
prepare();
scan(repeats);
const times = Array.from({ length: 9 }, () => {
  const start = performance.now();
  const actual = scan(repeats);
  const elapsed = performance.now() - start;
  if (actual !== expected) throw new Error('Table scan checksum mismatch');
  return elapsed;
});
times.sort((a, b) => a - b);
console.log('table-scan: ' + times[4].toFixed(3) + ' ms / ' + 65536 * repeats + ' rows');
