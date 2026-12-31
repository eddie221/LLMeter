// The English and Chinese manuals must have the same versions, sections, code and images, and no broken links.
// Run after editing them: node scripts/check-docs.mjs
import assert from 'node:assert/strict';
import { existsSync, readFileSync } from 'node:fs';
import path from 'node:path';

const pages = ['website/docs/index.html', 'website/zh/docs/index.html'].map(file => {
  const html = readFileSync(file, 'utf8');
  const all = regex => [...html.matchAll(regex)].map(match => match[1]);
  const ids = all(/<(?:section|h3)[^>]* id="([^"]+)"/g);
  assert.equal(new Set(ids).size, ids.length, `${file}: an id is used twice`);
  assert.equal(all(/(<h3)/g).length, all(/<h3 id="([^"]+)"/g).length, `${file}: an h3 has no id`);
  for (const target of all(/(?:href|src)="([^"]+)"/g)) {
    if (target.startsWith('#')) assert(ids.includes(target.slice(1)), `${file}: no section ${target}`);
    else if (!target.startsWith('http')) assert(existsSync(path.join(path.dirname(file), target)), `${file}: no file ${target}`);
  }
  const versions = all(/<option>([^<]+)<\/option>/g);
  assert.equal(all(/<span data-version>([^<]+)</g).join(), versions[0], `${file}: the introduction must name the newest version`);
  const marks = all(/ (data-(?:from|until)="[^"]+")/g);
  for (const mark of marks) assert(versions.includes(mark.split('"')[1]), `${file}: ${mark} is not in the version list`);
  return { versions, marks, ids, code: all(/<pre[^>]*>([\s\S]*?)<\/pre>/g), images: all(/<img src="[^"]*\/([^"/]+)"/g), rows: all(/(<tr>)/g).length };
});
assert.deepEqual(pages[1], pages[0], 'The two languages differ');
console.log(`OK: ${pages[0].ids.length} sections, ${pages[0].code.length} code blocks in both languages`);
