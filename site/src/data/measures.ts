// From `cargo run --release` in `bench`, on Oracle 23.
export const drivers = ['oracle-thin', 'oracledb', 'oracle-rs'];
/** Microseconds and allocations of each driver, or what went wrong. */
export type Measure = { name: string; results: ([number, number] | string)[] };
export const measures: Measure[] = [
  { name: 'Connect and close', results: [[38221, 502], [37768, 239], [42086, 377]] },
  { name: 'One row by key', results: [[511, 15], [498, 44], [570, 54]] },
  { name: '100 rows', results: [[573, 285], [629, 515], [756, 1746]] },
  { name: '100 rows of numbers', results: [[567, 118], [636, 849], [779, 2335]] },
  { name: '50 rows with a CLOB of 2 KB', results: [[1414, 168], [1586, 243], [27482, 1455]] },
  { name: 'Insert and commit one row', results: [[8057, 14], [8104, 41], [8137, 185]] },
  { name: 'Insert and commit 100 rows', results: [[7890, 219], [8039, 239], [7898, 883]] },
  { name: 'Insert and commit 1,000 rows', results: [[10518, 2022], [10975, 2039], 'fails'] },
  { name: 'Insert and commit 50,000 rows', results: [[64985, 100028], [56183, 100048], 'fails'] },
  { name: '20,000 rows of longer texts', results: [[71242, 93596], [103698, 93736], 'fails'] },
  { name: '100,000 rows', results: [[56059, 266870], [147539, 467874], 'stops after 100'] },
  { name: '100,000 rows of numbers', results: [[56372, 100157], [176436, 800457], 'stops after 100'] },
];
export const time = (micros: number) => (micros < 1000 ? `${micros} µs` : `${(micros / 1000).toFixed(1)} ms`);
