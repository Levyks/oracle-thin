// From `cargo run --release` in `bench`, on Oracle 23. Times are in microseconds.
export type Measure = { name: string; ours: number; theirs: number | string; allocations: [number, number?] };
export const measures: Measure[] = [
  { name: 'Connect and close', ours: 27195, theirs: 28956, allocations: [502, 377] },
  { name: 'One row by key', ours: 444, theirs: 484, allocations: [15, 54] },
  { name: '100 rows', ours: 511, theirs: 617, allocations: [285, 1746] },
  { name: '100 rows of numbers', ours: 528, theirs: 670, allocations: [262, 2335] },
  { name: '50 rows with a CLOB of 2 KB', ours: 1251, theirs: 25591, allocations: [668, 1455] },
  { name: 'Insert and commit one row', ours: 1784, theirs: 2381, allocations: [14, 185] },
  { name: 'Insert and commit 100 rows', ours: 1805, theirs: 2278, allocations: [219, 883] },
  { name: 'Insert and commit 1,000 rows', ours: 1909, theirs: 'fails', allocations: [2022] },
  { name: 'Insert and commit 50,000 rows', ours: 28136, theirs: 'fails', allocations: [100028] },
  { name: '100,000 rows', ours: 46877, theirs: 'stops after 100', allocations: [266870] },
];
export const time = (micros: number) => (micros < 1000 ? `${micros} µs` : `${(micros / 1000).toPrecision(micros < 10000 ? 2 : 3).replace(/\.0$/, '')} ms`);
