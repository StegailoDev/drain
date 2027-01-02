<script>
	import { resolve } from '$app/paths';
	import Migrations from '#lib/Migrations.svelte';
	import Seo from '#lib/Seo.svelte';
	import { REPO, SITE } from '#lib/site.js';

	let { data } = $props();
	const anchor = (version) => `v${version.replace('.', '-')}`;

	const ABOUT = $derived({
		'@graph': [
			{
				'@type': 'BreadcrumbList',
				itemListElement: [
					{ '@type': 'ListItem', position: 1, name: 'drain', item: `${SITE}/` },
					{ '@type': 'ListItem', position: 2, name: 'Roadmap', item: `${SITE}/roadmap/` }
				]
			},
			{
				'@type': 'FAQPage',
				mainEntity: data.faq.map(([name, text]) => ({
					'@type': 'Question',
					name,
					acceptedAnswer: { '@type': 'Answer', text }
				}))
			}
		]
	});

	// Sizes after zstd 19, in MB.
	const SIZES = [
		['JSON', 6.3],
		['Rows of text, as in a dump', 5.9],
		['Binary columns', 3.7]
	];

	const WAYS_BACK = [
		[
			'The migration fails',
			'In place, PostgreSQL undoes the transaction. As a clone, the clone is dropped, and the old database was never changed.',
			'Nothing'
		],
		[
			'It was wrong, and new rows have come',
			'The rollback plan runs the expressions for the way back. Values of dropped columns come from the archive, by primary key.',
			'Only values that the old schema cannot hold. They are counted first'
		],
		[
			'It was wrong, after a switch to a clone',
			'drain switches back to the old database, which has followed all the time.',
			'The same'
		],
		['Nothing else helps', 'The archive is restored as a whole.', 'All that was written since the backup']
	];

	const FIRST = [
		['Drizzle', 'TypeScript', 'Tables, enums, indexes and relations', '239 million a month on npm'],
		['Prisma', 'TypeScript', 'schema.prisma, from which Prisma makes its client', '109 million a month on npm'],
		['SQLAlchemy', 'Python', 'Typed models for version 2', '474 million a month on PyPI'],
		['GORM', 'Go', 'Structs with tags', '40,000 stars; Go counts no downloads'],
		['sqlx', 'Rust', 'Structs, enums and functions for single rows', '78 million in 90 days on crates.io']
	];

	const TYPES = [
		['bigint', 'INTEGER', 'Int64'],
		['numeric', 'TEXT, so that no digit is lost', 'Decimal128, up to 34 digits'],
		['timestamptz', 'TEXT in UTC', 'Date, without microseconds'],
		['uuid', 'BLOB or TEXT', 'UUID'],
		['text[], jsonb', 'TEXT with JSON', 'Array, document'],
		['enum', 'TEXT with a CHECK', 'String with a validator'],
		['Foreign key', 'Foreign key', 'Reference, or a nested document'],
		['Functions, triggers', 'Left out, and listed', 'Left out, and listed']
	];
</script>

<Seo
	title="Roadmap: database migrations with backup and rollback · drain"
	description="The plan for drain 0.2 to 0.6: schema-first PostgreSQL migrations with a tested rollback, a small binary backup format, clones for large databases, and code for ORMs."
	data={ABOUT}
/>

<main class="wrap">
	<section class="top">
		<h1>Migrations that begin with a backup</h1>
		<div>
			<p class="lead">
				Today drain makes, checks and restores backups. In the next five versions it shall learn what is in them:
				the schema. Then it can change a database, bring it back, and carry it into another one.
			</p>
			<p class="status">
				<b>This is a plan.</b> Nothing on this page can be used yet, names may change, and there are no dates. What
				works today is in the <a href={resolve('/docs/[slug]', { slug: 'getting-started' }) + '/'}>documentation</a>.
			</p>
		</div>
	</section>

	<section aria-labelledby="versions">
		<h2 id="versions">Five versions</h2>
		<ol class="versions">
			{#each data.versions as v (v.version)}
				<li id={anchor(v.version)}>
					<p class="number">{v.version}</p>
					<div>
						<h3>{v.title}</h3>
						<p>{v.text}</p>
						<ul>
							{#each v.points as point (point)}<li>{point}</li>{/each}
						</ul>
					</div>
					<div class="side">
						<p>{#each v.commands as command (command)}<code>{command}</code>{/each}</p>
						<p><b>How we know that it works</b> {v.done}</p>
					</div>
				</li>
			{/each}
		</ol>
	</section>

	<section aria-labelledby="ways">
		<h2 id="ways">How databases are migrated today</h2>
		<p class="lead">
			Most ways make you choose: a simple migration, a short pause, or a way back that keeps what users have written
			since.
		</p>
		<div class="figure"><Migrations /></div>
	</section>

	<section aria-labelledby="cycle">
		<h2 id="cycle">One migration, from the first day to the way back</h2>
		<p class="lead">
			A shop keeps one address per user in <code>email</code>. Now there shall be several, in
			<code>user_emails</code>, and the column <code>phone</code> is no longer needed.
		</p>
		<div class="steps">
			<article>
				<h3>1 January: the project begins</h3>
				<p>
					<code>drain init</code> reads the database and writes <code>schema.drn</code>. It goes into Git, next to
					your code. On 7 January, you change it. <code>was</code> says that this is the same column with a new name.
					drain never guesses that.
				</p>
				{@html data.code.schema}
			</article>
			<article>
				<h3>7 January: the plan</h3>
				<p>
					<code>drain plan</code> writes the way there and the way back. For the new type, you say how values
					change: an empty array, and the old address as its first element. What would be lost is a comment until
					somebody allows it.
				</p>
				{@html data.code.plan}
			</article>
			<article>
				<h3>Review, merge, run</h3>
				<p>
					CI restores the newest archive into an empty database, migrates it, goes back, and compares. If production
					data must not be there, it uses only the schema. After the merge, the same plan runs for real.
				</p>
				{@html data.code.ci}
			</article>
			<article>
				<h3>What is left of it</h3>
				<p>
					Two kinds of files, and nothing in the database. The plan is in Git. The archive is where you keep your
					backups, and <code>--keep</code> and its relatives decide for how long.
				</p>
				{@html data.code.files}
			</article>
		</div>
	</section>

	<section class="split" aria-labelledby="archive">
		<div>
			<h2 id="archive">Names once, then only values</h2>
			<p>
				JSON repeats every name in every row. In a <code>.drain</code> archive, <code>schema.drn</code> has the names
				and types, and <code>data.drn</code> has the values, column by column: numbers as differences, yes and no as
				single bits, a handful of repeated words as small numbers.
			</p>
			<p>
				Similar values lie next to each other, and zstd finds more to shorten. <code>--compress max</code> will use its
				highest level. That takes long, so it is for archives you keep, and not the default.
			</p>
			<p>
				Each block has its own checksum and is found through an index at the end. Encryption stays that of age.
			</p>
		</div>
		<figure>
			<div class="sizes">
				{#each SIZES as [name, size] (name)}
					<p>{name}</p>
					<div><i style:width="{(size / 6.3) * 84}%" class={{ ours: size === 3.7 }}></i><span>{size} MB</span></div>
				{/each}
			</div>
			<figcaption>
				A first experiment: 300,000 made-up users with eight columns, each form compressed with zstd 19. Your data
				will give other numbers, and the format itself does not exist yet.
			</figcaption>
		</figure>
	</section>

	<section class="split" aria-labelledby="no-tables">
		<div>
			<h2 id="no-tables">No tables of drain in your database</h2>
			<p>
				Other tools keep a table with the migrations they have run. If it does not match the database, you have two
				truths. drain looks at the database itself.
			</p>
		</div>
		<dl>
			<div>
				<dt>Where are we?</dt>
				<dd>
					drain computes a fingerprint of the schema. Every plan names the one before it and the one after it. If the
					database has neither, somebody has changed it by hand, and drain stops and shows the difference.
				</dd>
			</div>
			<div>
				<dt>How far is the clone?</dt>
				<dd>
					PostgreSQL has replication origins for that. They move on in the same transaction as the rows, so after a
					crash nothing is missing or there twice.
				</dd>
			</div>
			<div>
				<dt>Is another migration running?</dt>
				<dd>An advisory lock of PostgreSQL tells. It is gone as soon as the connection is.</dd>
			</div>
			<div>
				<dt>What does it cost?</dt>
				<dd>
					A change of data alone leaves no trace in the schema. Such a plan has to bring a query that tells whether it
					is done.
				</dd>
			</div>
		</dl>
	</section>

	<section aria-labelledby="back">
		<h2 id="back">Four ways back, and their price</h2>
		<p class="lead">“Roll back” can mean very different things. drain takes the first one that fits, and tells the price before.</p>
		<div class="table">
			<table>
				<thead><tr><th>What has happened</th><th>What drain will do</th><th>What you lose</th></tr></thead>
				<tbody>
					{#each WAYS_BACK as [when, what, lost] (when)}
						<tr><th scope="row">{when}</th><td>{what}</td><td>{lost}</td></tr>
					{/each}
				</tbody>
			</table>
		</div>
	</section>

	<section class="split" aria-labelledby="clone">
		<div>
			<h2 id="clone">A terabyte, while it is in use</h2>
			<p>
				Changing the type of a column usually makes PostgreSQL write the whole table anew, and nobody can use it
				meanwhile. For large tables, drain will build a second database instead, such as <code>shop_clone</code>.
			</p>
			<p>
				It needs <code>wal_level=logical</code>, a primary key for every table, room for the copy, and rights that
				some clouds do not give. <code>drain check</code> will tell before anything begins. While drain copies, the
				server keeps its log for it, so drain watches the disk and gives up before it is full.
			</p>
			<p>There is still no daemon. The command runs until the clone has caught up, and can be started again.</p>
		</div>
		<ol class="clone">
			<li><b>Mark a moment.</b> A replication slot and a snapshot begin at exactly the same point.</li>
			<li><b>Copy.</b> Rows go through the expressions of the plan. Indexes and foreign keys come afterwards.</li>
			<li><b>Follow.</b> What has changed since that moment goes the same way.</li>
			<li><b>Compare.</b> Rows are counted and their checksums compared on both sides.</li>
			<li><b>Switch.</b> Writes wait, the last changes arrive, sequences are set, the databases change names.</li>
			<li><b>Keep the way back.</b> New rows flow into the old database until <code>drain finish</code>.</li>
		</ol>
	</section>

	<section aria-labelledby="generate">
		<h2 id="generate">Code for your ORM, or for no ORM</h2>
		<p class="lead">
			<code>drain generate env:DATABASE_URL --orm drizzle</code> needs no schema file, only a database. One schema can
			serve programs in several languages.
		</p>
		<p class="text">
			ORMs get models, and drain does the migrations. Clients without an ORM, such as sqlx, get types for the rows and
			short functions to get, insert, change and delete one. That code is yours: drain writes it once, and you build on
			it. Only the types are generated again.
		</p>
		<div class="table">
			<table>
				<thead><tr><th>The first five</th><th>Language</th><th>What drain writes</th><th>How much it is used</th></tr></thead>
				<tbody>
					{#each FIRST as [name, language, what, used] (name)}
						<tr><th scope="row">{name}</th><td>{language}</td><td>{what}</td><td>{used}</td></tr>
					{/each}
				</tbody>
			</table>
		</div>
		<p class="text">
			Counted on 1 January 2027. Downloads include those by CI, and the sites count differently, so we took the leaders
			of each language rather than one list.
		</p>
		<dl class="later">
			<div>
				<dt>Next</dt>
				<dd>Kysely, rusqlite, pgx with sqlc, asyncpg, Diesel. rusqlite waits for 0.6, when drain can read schemas of SQLite.</dd>
			</div>
			<div>
				<dt>Later</dt>
				<dd>TypeORM, SQLModel, SeaORM, Entity Framework Core, jOOQ, Toasty. Missing yours? <a href="{REPO}/issues">Tell us</a>.</dd>
			</div>
		</dl>
	</section>

	<section aria-labelledby="other">
		<h2 id="other">From PostgreSQL into SQLite, Turso or MongoDB</h2>
		<p class="lead">
			No two databases are the same. So drain first lists what changes on the way, and only then writes.
		</p>
		<div class="table">
			<table>
				<thead><tr><th>PostgreSQL</th><th>SQLite, Turso</th><th>MongoDB</th></tr></thead>
				<tbody>
					{#each TYPES as [from, sqlite, mongo] (from)}
						<tr><th scope="row">{from}</th><td>{sqlite}</td><td>{mongo}</td></tr>
					{/each}
				</tbody>
			</table>
		</div>
		<p class="text">
			For Turso, drain writes a file of SQLite, which <code>turso db create --from-file</code> takes up to 2 GB. In
			MongoDB, a document has at most 16 MB, so drain checks the sizes before it nests anything.
		</p>
	</section>

	<section aria-labelledby="questions">
		<h2 id="questions">Questions</h2>
		<dl class="faq">
			{#each data.faq as [question, answer] (question)}
				<div>
					<dt>{question}</dt>
					<dd>{answer}</dd>
				</div>
			{/each}
		</dl>
	</section>
</main>

<style>
	main {
		padding-block: clamp(36px, 6vw, 72px) 96px;
	}
	.top,
	.split {
		display: grid;
		grid-template-columns: repeat(2, minmax(0, 1fr));
		gap: 28px clamp(32px, 5vw, 64px);
		align-items: start;
	}
	h1 {
		font-size: clamp(36px, 5.2vw, 56px);
	}
	p code {
		/* Options would break after `--`. */
		display: inline-block;
		max-width: 100%;
		line-height: 1.3;
	}
	.status {
		margin-top: 18px;
		padding: 14px 18px;
		border: 1px solid var(--line);
		border-radius: var(--radius);
		background: var(--raised);
	}
	b {
		font-weight: 600;
	}
	section + section {
		margin-top: clamp(72px, 9vw, 120px);
	}
	h2 + .lead {
		max-width: 44em;
		margin-top: 14px;
	}
	.figure,
	section > .table {
		margin-top: 28px;
	}
	.text {
		max-width: 46em;
		margin-top: 18px;
		color: var(--soft);
	}
	.versions {
		margin: 28px 0 0;
		padding: 0;
		list-style: none;
	}
	.versions > li {
		display: grid;
		grid-template-columns: 76px minmax(0, 5fr) minmax(0, 3fr);
		gap: 12px clamp(20px, 3vw, 44px);
		padding-block: 26px 30px;
		border-top: 1px solid var(--line);
	}
	.number {
		color: var(--accent);
		font-size: 25px;
		font-weight: 600;
		line-height: 1.1;
		letter-spacing: -0.02em;
	}
	.versions h3 {
		margin-bottom: 8px;
		font-size: 20px;
	}
	.versions ul {
		margin: 12px 0 0;
		padding-left: 1.2em;
		list-style: disc;
		color: var(--soft);
	}
	.versions ul li {
		margin-top: 5px;
	}
	.side {
		display: grid;
		gap: 16px;
		align-content: start;
		font-size: 15px;
	}
	.side p:first-child {
		display: flex;
		flex-wrap: wrap;
		gap: 6px;
	}
	.side code {
		padding: 2px 8px;
		border: 1px solid var(--line);
		border-radius: 5px;
		background: var(--raised);
	}
	.side p + p {
		color: var(--soft);
	}
	.side b {
		display: block;
		color: var(--ink);
	}
	.steps {
		display: grid;
		grid-template-columns: repeat(2, minmax(0, 1fr));
		gap: 44px clamp(28px, 4vw, 48px);
		margin-top: 32px;
	}
	.steps article {
		padding-top: 18px;
		border-top: 1px solid var(--line);
	}
	.steps h3 {
		font-size: 18px;
	}
	.steps p {
		margin-block: 6px 16px;
		color: var(--soft);
	}
	.split p {
		margin-top: 14px;
		color: var(--soft);
	}
	figure {
		margin: 0;
	}
	.sizes p {
		margin-top: 16px;
		color: var(--ink);
		font-size: 15px;
	}
	.sizes div {
		display: flex;
		align-items: center;
		gap: 10px;
		margin-top: 5px;
		border-left: 1px solid var(--line);
	}
	.sizes i {
		height: 22px;
		border-radius: 0 4px 4px 0;
		background: var(--rest);
	}
	.sizes .ours {
		background: var(--accent);
	}
	.sizes span {
		font-size: 15px;
		white-space: nowrap;
	}
	figcaption {
		margin-top: 20px;
		color: var(--soft);
		font-size: 15px;
	}
	dl {
		margin: 0;
	}
	dl div {
		padding-block: 16px 20px;
		border-top: 1px solid var(--line);
	}
	dt {
		font-weight: 600;
	}
	dd {
		margin: 4px 0 0;
		color: var(--soft);
	}
	.faq,
	.later {
		display: grid;
		grid-template-columns: repeat(2, minmax(0, 1fr));
		gap: 0 clamp(32px, 5vw, 64px);
		margin-top: 28px;
	}
	tbody th {
		min-width: 130px;
	}
	td {
		min-width: 140px;
	}
	.clone {
		margin: 0;
		padding: 0;
		list-style: none;
		counter-reset: step;
	}
	.clone li {
		position: relative;
		padding: 0 0 22px 46px;
		color: var(--soft);
		counter-increment: step;
	}
	.clone li::before {
		content: counter(step);
		position: absolute;
		left: 0;
		width: 28px;
		height: 28px;
		border-radius: 50%;
		background: var(--raised);
		box-shadow: inset 0 0 0 1px var(--line);
		color: var(--ink);
		font-size: 14px;
		line-height: 28px;
		text-align: center;
	}
	.clone li:not(:last-child)::after {
		content: '';
		position: absolute;
		top: 32px;
		bottom: 4px;
		left: 13.5px;
		width: 1px;
		background: var(--line);
	}
	.clone b {
		color: var(--ink);
	}
	@media (max-width: 860px) {
		.top,
		.split,
		.steps,
		.faq,
		.later {
			grid-template-columns: minmax(0, 1fr);
		}
		.versions > li {
			grid-template-columns: minmax(0, 1fr);
		}
	}
</style>
