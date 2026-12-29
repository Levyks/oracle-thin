// The guides are files of the repository, read on GitHub too. This is their
// order and what each is for.
export const guides = [
  { title: 'Start', items: [
    ['getting-started', 'Your first query', 'From an empty project to rows of a table.'],
    ['which-driver', 'Which driver?', 'This one, Oracle’s own, and the others, side by side.'],
    ['old-servers', 'Oracle 11g', 'What works with old servers, and the SQL that they lack.'],
    ['from-oracle-rs', 'Coming from oracle-rs', 'What is called what, what you gain, and what you lose.'],
  ] },
  { title: 'Use', items: [
    ['queries', 'Queries', 'Parameters, your own types, large results.'],
    ['writing', 'Insert, update and delete', 'Lists, committing, several statements in one trip.'],
    ['values', 'Values', 'Which type fits which column, numbers, dates, CLOB and BLOB, vectors.'],
    ['objects', 'Objects and collections', 'Types made with CREATE TYPE, and records of packages.'],
    ['arrow', 'Apache Arrow', 'Results as columns, and batches as parameters.'],
    ['plsql', 'PL/SQL', 'Blocks, parameters that are filled, cursors, DBMS_OUTPUT.'],
    ['connections', 'Connections', 'URLs, settings, logins, pools, time limits, encryption.'],
    ['errors', 'Errors', 'What each means, and whether the connection goes on.'],
  ] },
  { title: 'Reference', items: [
    ['correctness', 'Correctness', 'What it promises, and how that is checked.'],
    ['limits', 'Known limits', 'What it cannot do.'],
  ] },
].map((g) => ({ title: g.title, items: g.items.map(([file, title, note]) => ({ file, slug: file, title, note })) }));
