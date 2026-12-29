// From `cargo run --release` in `bench`, on Oracle 23. Times are in microseconds.
export type Measure = { name: string; ours: number; theirs: number | string; allocations: [number, number?] };
export const measures: Measure[] = [
  { name: 'Connect and close', ours: 35083, theirs: 36869, allocations: [502, 377] },
  { name: 'One row by key', ours: 451, theirs: 484, allocations: [15, 54] },
  { name: '100 rows', ours: 513, theirs: 635, allocations: [285, 1746] },
  { name: '100 rows of numbers', ours: 521, theirs: 709, allocations: [118, 2335] },
  { name: '50 rows with a CLOB of 2 KB', ours: 1324, theirs: 26174, allocations: [668, 1455] },
  { name: 'Insert and commit one row', ours: 5076, theirs: 5621, allocations: [14, 185] },
  { name: 'Insert and commit 100 rows', ours: 5198, theirs: 5755, allocations: [219, 883] },
  { name: 'Insert and commit 1,000 rows', ours: 5420, theirs: 'fails', allocations: [2022] },
  { name: 'Insert and commit 50,000 rows', ours: 51166, theirs: 'fails', allocations: [100028] },
  { name: '100,000 rows', ours: 48204, theirs: 'stops after 100', allocations: [266870] },
  { name: '20,000 rows of longer texts', ours: 61848, theirs: 'fails', allocations: [93596] },
];
export const time = (micros: number) => (micros < 1000 ? `${micros} µs` : `${(micros / 1000).toFixed(1)} ms`);
