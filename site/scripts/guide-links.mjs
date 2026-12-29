// The guides are written to be read on GitHub too, so their links point at
// files. This turns them into links of the site, or of the repository.
import { posix } from 'node:path';

/** Where the guides are, from the root of the repository. */
export const folder = 'docs';
const repo = 'https://github.com/Levyks/oracle-thin/blob/main/';

export function guideLinks({ base }) {
  const root = base.endsWith('/') ? base : `${base}/`;
  const link = (url) => {
    const guide = url.match(/^(?:\.\/)?([\w.-]+)\.md(#.*)?$/);
    if (!guide) return repo + posix.join(folder, url);
    return `${root}guides/${slug(guide[1])}/${guide[2] ?? ''}`;
  };
  const visit = (node) => {
    if (node.type === 'link' && !/^(https?:|#|mailto:)/.test(node.url)) node.url = link(node.url);
    // `rust,ignore` means something to rustdoc and nothing to a reader.
    if (node.type === 'code' && node.lang) node.lang = node.lang.split(',')[0];
    // Nor do the lines that only its tests need.
    if (node.type === 'code' && node.lang === 'rust') node.value = node.value.replace(/^#( .*)?(\n|$)/gm, '').trim();
    node.children?.forEach(visit);
  };
  return visit;
}

export const slug = (name) => name.replaceAll('.', '-').toLowerCase();
