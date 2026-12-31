// What language models read about drain, see https://llmstxt.org
import { menu, texts } from '#lib/docs.server.js';
import { REPO, SITE } from '#lib/site.js';
import guide from '../../../crates/cli/src/guide.md?raw';

const links = menu.map(({ slug, title }) => `- [${title}](${SITE}/docs/${slug}/)`).join('\n');

/** Pages below one title: headings go down a level, links lead to the website. */
const below = (text) =>
	text
		// Not the comments in code.
		.replace(/^```.*?^```|^#/gms, (found) => (found === '#' ? '##' : found))
		.replace(/\]\(([\w-]+)\.md(#[^)]*)?\)/g, (_, slug, anchor = '') => `](${SITE}/docs/${slug}/${anchor})`);

const head = `# drain

> Backups of PostgreSQL, MySQL, MariaDB, MongoDB, SQLite, Redis and Valkey with one command, a
> Rust crate or a C library: full or incremental, compressed and encrypted, to a directory,
> over SSH or to S3.
`;

const answer = (body) =>
	new Response(body, { headers: { 'Content-Type': 'text/plain; charset=utf-8' } });

/** The guide that `drain guide` prints, and where to find more. */
export const short = () =>
	answer(`${head}
${below(guide.trim())}

## Documentation

${links}
- [All of it as one file](${SITE}/llms-full.txt)
- [Source code](${REPO})
`);

export const full = () =>
	answer(`${head}
${links}
- [Source code](${REPO})

${below(texts(...menu.map(({ slug }) => slug)))}
`);
