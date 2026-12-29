// The programs of the home page. A test of the repository runs them and records what they print.
import source from '../../../docs/samples.rs?raw';
const printed = import.meta.glob('../../../docs/recorded/*.txt', { query: '?raw', import: 'default', eager: true }) as Record<string, string>;

export const samples = source.replaceAll('\r\n', '\n').split('// sample: ').slice(1).map((part) => {
  const [id, title, note, , ...lines] = part.trimEnd().split('\n');
  // Without the last line and what makes it a function for the test.
  const body = lines.slice(0, -1).map((line) => line.slice(4));
  if (body.at(-1) === 'Ok(())') body.pop();
  if (body.at(-1) === 'connection.rollback().await') body[body.length - 1] += '?;';
  return {
    id,
    title: title.replace('// title: ', ''),
    note: note.replace('// note: ', ''),
    code: body.join('\n').trim(),
    printed: printed[`../../../docs/recorded/${id}.txt`].trimEnd(),
  };
});
