// From `cargo run --release` in `bench`, on Oracle 23.
export const drivers = ['oracle-thin', 'oracledb', 'oracle-rs'];
/** Microseconds and allocations of each driver, or what went wrong. */
export type Measure = { name: string; results: ([number, number] | string)[] };
export const measures: Measure[] = [
  { name: 'Connect and close', results: [[35517, 475], [36235, 239], [37518, 377]] },
  { name: 'One row by key', results: [[488, 15], [506, 44], [556, 54]] },
  { name: '10 rows by key, one query each', results: [[1136, 351], [4888, 440], [5453, 541]] },
  { name: '100 rows', results: [[536, 22], [592, 515], [742, 1746]] },
  { name: '100 rows of numbers', results: [[586, 22], [627, 849], [793, 2335]] },
  { name: '50 rows with a CLOB of 2 KB', results: [[1201, 21], [1539, 243], [27045, 1455]] },
  { name: '200 rows with a CLOB of 2 KB', results: [[2940, 25], [4037, 849], 'fails'] },
  { name: 'Insert and commit one row', results: [[5317, 15], [5809, 41], [5962, 185]] },
  { name: 'Insert and commit 100 rows', results: [[5252, 220], [5706, 239], [5934, 883]] },
  { name: 'Insert and commit 1,000 rows', results: [[7401, 2023], [7266, 2039], 'fails'] },
  { name: 'Insert and commit 50,000 rows', results: [[54654, 100029], [50059, 100048], 'fails'] },
  { name: '20,000 rows of longer texts', results: [[62624, 253], [92412, 93736], 'fails'] },
  { name: '100,000 rows', results: [[33924, 228], [130982, 467874], 'stops after 100'] },
  { name: '100,000 rows of numbers', results: [[39350, 194], [168742, 800457], 'stops after 100'] },
];
/** The same with a millisecond more for each trip, from `THIN_BENCH_DELAY=1000`. */
export const far: Measure[] = [
  { name: 'Connect and close', results: [[47815, 507], [45581, 271], [52042, 413]] },
  { name: 'One row by key', results: [[2595, 17], [2597, 46], [2605, 56]] },
  { name: '10 rows by key, one query each', results: [[2754, 372], [26154, 461], [26244, 561]] },
  { name: '100 rows', results: [[2747, 24], [2662, 517], [3072, 1748]] },
  { name: '100 rows of numbers', results: [[2628, 24], [2634, 851], [3027, 2337]] },
  { name: '50 rows with a CLOB of 2 KB', results: [[3184, 26], [3591, 257], [136734, 1563]] },
  { name: '200 rows with a CLOB of 2 KB', results: [[4766, 40], [6654, 901], 'fails'] },
  { name: 'Insert and commit one row', results: [[7307, 17], [9846, 45], [9916, 189]] },
  { name: 'Insert and commit 100 rows', results: [[4698, 222], [7443, 243], [7490, 887]] },
  { name: 'Insert and commit 1,000 rows', results: [[4740, 2025], [7490, 2045], 'fails'] },
  { name: 'Insert and commit 50,000 rows', results: [[41620, 100051], [40184, 100207], 'fails'] },
  { name: '20,000 rows of longer texts', results: [[80518, 564], [131109, 94917], 'fails'] },
  { name: '100,000 rows', results: [[56709, 486], [335751, 468766], 'stops after 100'] },
  { name: '100,000 rows of numbers', results: [[59110, 319], [364546, 801075], 'stops after 100'] },
];
export const time = (micros: number) => (micros < 1000 ? `${micros} µs` : `${(micros / 1000).toFixed(1)} ms`);
