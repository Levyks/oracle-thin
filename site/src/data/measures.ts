// From `cargo run --release` in `bench`, on Oracle 23.
export const drivers = ['oracle-thin', 'oracledb', 'oracle-rs'];
/** Microseconds and allocations of each driver, or what went wrong. */
export type Measure = { name: string; results: ([number, number] | string)[] };
export const measures: Measure[] = [
  { name: 'Connect and close', results: [[27250, 490], [27148, 239], [29417, 377]] },
  { name: 'One row by key', results: [[449, 15], [441, 44], [480, 54]] },
  { name: '100 rows', results: [[504, 285], [526, 515], [629, 1746]] },
  { name: '100 rows of numbers', results: [[518, 118], [564, 849], [698, 2335]] },
  { name: '50 rows with a CLOB of 2 KB', results: [[1272, 168], [1308, 243], [25992, 1455]] },
  { name: '200 rows with a CLOB of 2 KB', results: [[3948, 634], [3696, 849], 'fails'] },
  { name: 'Insert and commit one row', results: [[1779, 14], [2250, 41], [2292, 185]] },
  { name: 'Insert and commit 100 rows', results: [[1814, 219], [2270, 239], [2405, 883]] },
  { name: 'Insert and commit 1,000 rows', results: [[2084, 2022], [2575, 2039], 'fails'] },
  { name: 'Insert and commit 50,000 rows', results: [[31741, 100028], [35001, 100048], 'fails'] },
  { name: '20,000 rows of longer texts', results: [[62296, 93596], [84233, 93736], 'fails'] },
  { name: '100,000 rows', results: [[45366, 266870], [124154, 467874], 'stops after 100'] },
  { name: '100,000 rows of numbers', results: [[45833, 100157], [157864, 800457], 'stops after 100'] },
];
export const time = (micros: number) => (micros < 1000 ? `${micros} µs` : `${(micros / 1000).toFixed(1)} ms`);
