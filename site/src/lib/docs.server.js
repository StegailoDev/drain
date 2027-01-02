import { resolve } from '$app/paths';
import { Marked } from 'marked';
import { highlight } from './highlight.server.js';
import { REPO } from './site.js';

const files = import.meta.glob('../../../docs/*.md', { query: '?raw', import: 'default', eager: true });

/** The pages in the menu's order, with what search engines show about them. */
const ABOUT = {
	'getting-started': 'Install drain, make the first backup of a database, restore it, run it every night with cron, and encrypt it.',
	'first-migration': 'What a migration is, and one from beginning to end: the schema, the questions, both forms side by side, the release, and the way back. For beginners, with pictures.',
	cli: 'All commands and options of drain: what is stored, compression, encryption, how many backups are kept, places and exit codes.',
	databases: 'What to know about backups of PostgreSQL, MySQL, MariaDB, MongoDB, SQLite, Redis and Valkey: formats, sslmode, rights and limits.',
	schemas: 'The schema of a PostgreSQL database as short files for people and Git: compare two, derive the steps between them, and generate code for Drizzle, Prisma, SQLAlchemy, GORM and sqlx.',
	migrations: 'Change a PostgreSQL database while programs use it: a backup first, the old and the new form side by side, short locks with a limit, and a way back that keeps new rows.',
	docker: 'Back up databases in Docker networks with docker run: one image with pg_dump, mysqldump, mariadb-dump and mongodump, for Compose, cron and S3.',
	automation: 'Run database backups from scripts, cron, systemd and AI agents: JSON output, exit codes and stable error codes.',
	rust: 'Back up and restore databases from a Rust program, blocking or async, with the drain-core crate.',
	c: 'Back up and restore databases from C, Python and other languages through the C library of drain.',
	'how-it-works': 'How drain works inside: full and incremental backups, deduplication, where pg_dump and mysqldump come from, and encryption.',
	format: 'The .drain archive byte by byte: a ZIP with the schema of a PostgreSQL database as text and all rows by column, exactly enough to write a reader of your own.'
};
const ORDER = Object.keys(ABOUT);

const sources = Object.fromEntries(
	Object.entries(files).map(([path, text]) => [path.split('/').pop().replace('.md', ''), text])
);
for (const slug of Object.keys(sources)) {
	if (!ORDER.includes(slug)) throw new Error(`docs/${slug}.md is missing from the site's menu`);
}

const plain = (s) => s.replace(/`/g, '');
const titleOf = (slug) => plain(sources[slug].match(/^# (.+)$/m)[1]);
/** The anchor GitHub gives a heading, so links work in both places. */
const anchor = (text) =>
	plain(text)
		.toLowerCase()
		.replace(/[^\p{L}\p{N}\s-]/gu, '')
		.trim()
		.replace(/\s/g, '-');

export const slugs = ORDER;
export const menu = ORDER.map((slug) => ({ slug, title: titleOf(slug) }));

const address = (slug) => resolve('/docs/[slug]', { slug }) + '/';

function toHtml(slug, source) {
	const sections = [];
	const marked = new Marked({
		renderer: {
			heading({ tokens, depth, text }) {
				const id = anchor(text);
				if (depth === 2) sections.push({ id, title: plain(text) });
				return `<h${depth} id="${id}">${this.parser.parseInline(tokens)}</h${depth}>\n`;
			},
			code({ text, lang }) {
				return highlight(text, lang);
			},
			link({ href, tokens }) {
				const page = href.match(/^([\w-]+)\.md(#.*)?$/);
				if (page) {
					if (!sources[page[1]]) throw new Error(`docs/${slug}.md links to missing ${href}`);
					href = address(page[1]) + (page[2] ?? '');
				} else if (!/^(https?:|#)/.test(href)) {
					throw new Error(`docs/${slug}.md: use a full URL (${REPO}/...) for ${href}`);
				}
				return `<a href="${href}">${this.parser.parseInline(tokens)}</a>`;
			}
		},
		hooks: {
			postprocess: (html) =>
				html.replace(/<table>/g, '<div class="table"><table>').replace(/<\/table>/g, '</table></div>')
		}
	});
	return { html: marked.parse(source), sections };
}

/** Some pages as they are written, for programs that read text. */
export const texts = (...slugs) =>
	slugs.map((slug) => sources[slug].replace(/<!-- picture: \w+ -->\n\n/g, '').trim()).join('\n\n');

/** What stands between two pictures, and the names of these: text, name, text, … */
const parts = (html) => html.split(/<!-- picture: (\w+) -->/);

export const render = (slug) => {
	const { html, sections } = toHtml(slug, sources[slug]);
	return { slug, title: titleOf(slug), description: ABOUT[slug], parts: parts(html), sections };
};
