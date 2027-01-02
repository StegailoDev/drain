<script>
	import { resolve } from '$app/paths';
	import Builder from '#lib/Builder.svelte';
	import Flow from '#lib/Flow.svelte';
	import Install from '#lib/Install.svelte';
	import Seo from '#lib/Seo.svelte';
	import { AUTHOR, REPO, SITE } from '#lib/site.js';

	let { data } = $props();
	const doc = (slug) => resolve('/docs/[slug]', { slug }) + '/';

	const ABOUT = $derived({
		'@graph': [
			{
				'@type': 'SoftwareApplication',
				name: 'drain',
				description:
					'Backups of PostgreSQL, MySQL, MariaDB, MongoDB, SQLite, Redis and Valkey with one command',
				url: `${SITE}/`,
				image: `${SITE}/icon-512.png`,
				applicationCategory: 'DeveloperApplication',
				operatingSystem: 'Linux, Windows, macOS',
				license: `${REPO}/blob/master/LICENSE`,
				downloadUrl: `${SITE}/releases/`,
				sameAs: REPO,
				offers: { '@type': 'Offer', price: 0, priceCurrency: 'USD' },
				author: { '@type': 'Person', ...AUTHOR }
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

	const DATABASES = [
		['PostgreSQL', '9.6 to 19', 'custom, directory, tar, basebackup', 'sql'],
		['MySQL', '5.7 to 9', '', 'sql'],
		['MariaDB', '10.6 to 12', '', 'sql'],
		['MongoDB', '4.0 to 9', 'archive, bson', ''],
		['SQLite', '3', 'db', 'sql'],
		['Redis', '6 to 8', 'rdb', 'resp'],
		['Valkey', '8 and 9', 'rdb', 'resp']
	];
	let sample = $state(0);

	// Pieces of a dump by width; in the new one, some rows were added.
	const old = [9, 14, 7, 12, 10, 16, 8, 13].map((w, id) => ({ w, id }));
	const now = [...old, { w: 11, id: 8, fresh: true }];
</script>

<Seo
	title="drain: backups of PostgreSQL, MySQL, MongoDB, SQLite and Redis"
	description="One command that backs up your databases to S3, over SSH or to a directory: full or incremental, compressed and encrypted. Also a Rust crate and a C library."
	data={ABOUT}
/>

<main>
	<section class="wrap hero">
		<h1>Database backups with one command</h1>
		<div class="start">
			<div>
				<p class="lead">
					drain runs the right version of <code>pg_dump</code>, <code>mysqldump</code> or
					<code>mongodump</code> for you, compresses and encrypts the result, and brings it to S3, to
					another computer or into a directory. Restoring is one command, too.
				</p>
				<p class="links">
					<a class="main" href={doc('getting-started')}>Get started</a>
					<a href={resolve('/releases') + '/'}>All downloads</a>
				</p>
			</div>
			<Install />
		</div>
		<Builder />
	</section>

	<section class="wrap ideas">
		<article>
			<ul class="files" aria-hidden="true">
				<li>shop-20261231T030000Z<b>.dump</b></li>
				<li>shop-20261230T030000Z<b>.dump</b></li>
				<li>shop-20261229T030000Z<b>.dump</b></li>
			</ul>
			<h3>Ordinary files</h3>
			<p>
				A full backup is the dump that the database’s own tool writes. If you ever lose drain,
				<code>pg_restore</code> still reads it.
			</p>
		</article>
		<article>
			<div class="chunks" aria-hidden="true">
				<span>Yesterday</span>
				<div>{#each old as c (c.id)}<i style:flex-grow={c.w}></i>{/each}</div>
				<span>Today</span>
				<div>{#each now as c (c.id)}<i class={{ fresh: c.fresh }} style:flex-grow={c.w}></i>{/each}</div>
			</div>
			<h3>Or only the new pieces</h3>
			<p>
				Incremental backups work for all seven databases. Each one is complete by itself, so there is no chain
				that can break when an old one is removed.
			</p>
		</article>
		<article>
			<div class="keys" aria-hidden="true">
				<p><span>On the server</span><code>backup.pub</code><em>can only encrypt</em></p>
				<p class="private"><span>In your safe</span><code>backup.key</code><em>opens the backups</em></p>
			</div>
			<h3>Encrypted for you alone</h3>
			<p>
				The server that makes the backups cannot read them. The keys also withstand quantum computers, and a
				simple password works as well.
			</p>
		</article>
	</section>

	<section class="wrap databases">
		<h2>Seven databases, in versions old and new</h2>
		<div class="table">
			<table>
				<thead>
					<tr><th>Database</th><th>Tried with</th><th>Formats</th><th>As text</th></tr>
				</thead>
				<tbody>
					{#each DATABASES as [name, versions, native, text] (name)}
						<tr><th scope="row">{name}</th><td>{versions}</td><td>{native}</td><td>{text}</td></tr>
					{/each}
				</tbody>
			</table>
		</div>
		<p>
			With <code>sslmode</code> from <code>disable</code> to <code>verify-full</code>, client certificates, sockets
			and several hosts. <a href={doc('databases')}>What to know about each database</a>
		</p>
	</section>

	<section class="wrap change">
		<h2>Change the database while it is in use</h2>
		<p class="lead">
			For PostgreSQL, drain does migrations, too: first a backup, then the new column next to the old one. The old
			and the new release of your program work at the same time, and there is a way back.
			<a href={doc('first-migration')}>Your first migration</a> shows it step by step, also if you have never done one.
		</p>
		<Flow />
	</section>

	<section class="wrap more">
		<h2>From the first backup to the last resort</h2>
		<div>
			{#each data.uses as u (u.title)}
				<article>
					<h3>{u.title}</h3>
					<p>{u.text}</p>
					<!-- Our own samples, highlighted at build time. -->
					{@html u.html}
					<a href={doc(u.slug) + (u.anchor ?? '')}>{u.link}</a>
				</article>
			{/each}
		</div>
	</section>

	<section class="wrap use">
		<div>
			<h2>From the shell or from your program</h2>
			<p class="lead">
				One static binary of 8 MB, a Rust crate for blocking and async code, and a C library for everything
				else. Agents get JSON, error codes that do not change, and a guide.
			</p>
		</div>
		<div class="code">
			<div class="choice" role="group" aria-label="Language">
				{#each data.samples as s, i (s.title)}
					<button aria-pressed={sample === i} onclick={() => (sample = i)}>{s.title}</button>
				{/each}
			</div>
			<!-- Our own samples, highlighted at build time. -->
			{@html data.samples[sample].html}
			<a href={doc(data.samples[sample].slug)}>{data.samples[sample].link}</a>
		</div>
	</section>

	<section class="wrap know">
		<h2>Questions</h2>
		<dl>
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
	.hero {
		padding-top: clamp(40px, 6.5vw, 84px);
	}
	h1 {
		font-size: clamp(36px, 5.6vw, 60px);
		max-width: 15em;
	}
	.start {
		display: grid;
		grid-template-columns: repeat(2, minmax(0, 1fr));
		gap: 28px clamp(32px, 5vw, 64px);
		align-items: end;
		margin-top: 24px;
	}
	.links {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 8px 22px;
		margin-top: 22px;
		font-weight: 500;
	}
	.links a {
		display: inline-flex;
		align-items: center;
		min-height: 44px;
	}
	.main {
		padding: 0 20px;
		border-radius: 9px;
		background: light-dark(#0b7a48, #12804e);
		color: #fff;
		text-decoration: none;
	}
	.main:hover {
		background: light-dark(#086239, #0f6d42);
	}
	.ideas {
		display: grid;
		grid-template-columns: repeat(3, minmax(0, 1fr));
		gap: 48px clamp(28px, 4vw, 56px);
		margin-top: clamp(64px, 9vw, 120px);
	}
	.ideas h3 {
		margin: 22px 0 6px;
		font-size: 18px;
	}
	.ideas p,
	dd {
		color: var(--soft);
	}
	.files,
	.chunks,
	.keys {
		display: block;
		width: 100%;
		height: 132px;
	}
	.chunks {
		display: flex;
		flex-direction: column;
		justify-content: center;
		gap: 6px;
		color: var(--soft);
		font-size: 14px;
	}
	.chunks div {
		display: flex;
		gap: 3px;
	}
	.chunks div + span {
		margin-top: 6px;
	}
	.chunks i {
		flex-basis: 0;
		height: 26px;
		border-radius: 3px;
		background: var(--rest);
	}
	.chunks .fresh {
		background: var(--accent);
	}
	.files,
	.keys {
		display: grid;
		align-content: center;
		gap: 8px;
		margin: 0;
		padding: 0;
		list-style: none;
		font-size: 14px;
	}
	.files li {
		padding: 6px 12px;
		border: 1px solid var(--line);
		border-radius: 7px;
		font-family: var(--mono);
		font-size: 13px;
		color: var(--soft);
	}
	.files b {
		font-weight: 600;
		color: var(--accent);
	}
	.keys p {
		display: grid;
		grid-template-columns: 1fr auto;
		padding: 8px 12px;
		border: 1px solid var(--line);
		border-radius: 7px;
		line-height: 1.45;
	}
	.keys span {
		grid-column: 1 / -1;
	}
	.keys em {
		font-style: normal;
	}
	.keys .private {
		border-color: var(--accent);
		background: var(--accent);
		color: var(--bg);
	}
	.databases {
		margin-top: clamp(72px, 10vw, 136px);
	}
	.databases .table {
		margin-block: 24px 18px;
	}
	.databases tbody th {
		white-space: nowrap;
	}
	.databases p {
		color: var(--soft);
	}
	.change {
		margin-top: clamp(72px, 10vw, 136px);
	}
	.change .lead {
		margin-block: 12px 28px;
	}
	.more {
		margin-top: clamp(72px, 10vw, 136px);
	}
	.more > div {
		display: grid;
		grid-template-columns: repeat(2, minmax(0, 1fr));
		gap: 44px clamp(32px, 5vw, 64px);
		margin-top: 32px;
	}
	.more article {
		display: flex;
		flex-direction: column;
		padding-top: 18px;
		border-top: 1px solid var(--line);
	}
	.more h3 {
		font-size: 18px;
	}
	.more p {
		margin-top: 6px;
		color: var(--soft);
	}
	.more article > :global(pre) {
		margin-block: auto 12px;
	}
	.more p + :global(pre) {
		margin-top: 16px;
	}
	.more a {
		font-weight: 500;
	}
	.use {
		display: grid;
		grid-template-columns: minmax(0, 4fr) minmax(0, 7fr);
		gap: 32px clamp(32px, 5vw, 64px);
		margin-top: clamp(72px, 10vw, 136px);
	}
	.use .lead {
		margin-top: 14px;
	}
	.code :global(pre) {
		min-height: 252px;
		margin-block: 12px;
	}
	.code > a {
		font-weight: 500;
	}
	.know {
		margin-block: clamp(72px, 10vw, 136px) 96px;
	}
	dl {
		display: grid;
		grid-template-columns: repeat(2, minmax(0, 1fr));
		gap: 0 clamp(32px, 5vw, 64px);
		margin: 28px 0 0;
	}
	dl div {
		padding-block: 18px 24px;
		border-top: 1px solid var(--line);
	}
	dt {
		font-weight: 600;
	}
	dd {
		margin: 4px 0 0;
	}
	@media (max-width: 860px) {
		.start,
		.use,
		.ideas,
		.more > div,
		dl {
			grid-template-columns: minmax(0, 1fr);
		}
		.ideas article {
			max-width: 480px;
		}
	}
</style>
