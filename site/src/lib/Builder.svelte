<script>
	// Puts together the command for a database, a place and a few options.
	const DATABASES = [
		{ name: 'PostgreSQL', url: 'postgres://app@db/shop', tool: 'pg_dump', file: 'dump' },
		{ name: 'MySQL', url: 'mysql://app@db/shop', tool: 'mysqldump', file: 'sql.zst' },
		{ name: 'MariaDB', url: 'mariadb://app@db/shop', tool: 'mariadb-dump', file: 'sql.zst' },
		{ name: 'MongoDB', url: 'mongodb://app@db/shop', tool: 'mongodump', file: 'archive.zst' },
		{ name: 'SQLite', url: 'shop.db', file: 'db.zst' },
		{ name: 'Redis', url: 'redis://cache', file: 'rdb.zst' },
		{ name: 'Valkey', url: 'valkey://cache', file: 'rdb.zst' }
	];
	const PLACES = [
		['S3', 's3://backups/shop'],
		['SSH', 'nas:/srv/backups/shop'],
		['Directory', '/srv/backups/shop']
	];

	let database = $state.raw(DATABASES[0]);
	let place = $state.raw(PLACES[0]);
	let incremental = $state(false);
	let encrypted = $state(false);
	let rotated = $state(false);
	let copied = $state(false);

	const name = $derived(/^(redis|valkey):/.exec(database.url)?.[1] ?? 'shop');
	const options = $derived(
		[
			incremental && '--incremental',
			encrypted && '--encrypt-to file:backup.pub',
			rotated && '--daily 7 --weekly 4'
		].filter(Boolean)
	);
	const lines = $derived([
		`drain backup ${database.url} ${place[1]}`,
		...(options.length ? [options.join(' ')] : [])
	]);
	const what = $derived(
		incremental
			? `packs/${name}-20261231T030000Z/00001${encrypted ? '.age' : ''}`
			: `${name}-20261231T030000Z.${database.file}${encrypted ? '.age' : ''}`
	);

	async function copy() {
		await navigator.clipboard.writeText(lines.join(' '));
		copied = true;
		setTimeout(() => (copied = false), 1500);
	}
</script>

<figure>
	<div class="controls">
		<div class="choice" role="group" aria-label="Database">
			{#each DATABASES as d (d.name)}
				<button aria-pressed={database === d} onclick={() => (database = d)}>{d.name}</button>
			{/each}
		</div>
		<div class="choice" role="group" aria-label="Place">
			{#each PLACES as p (p[0])}
				<button aria-pressed={place === p} onclick={() => (place = p)}>{p[0]}</button>
			{/each}
		</div>
	</div>
	<div class="switches">
		<label><input type="checkbox" bind:checked={incremental} /> Only what has changed</label>
		<label><input type="checkbox" bind:checked={encrypted} /> Encrypted</label>
		<label><input type="checkbox" bind:checked={rotated} /> Remove old ones</label>
	</div>
	<div class="command">
		<code
			>{#each lines as line, i (line)}<span class={{ more: i }}
					>{line}{#if i < lines.length - 1}<i>{' \\'}</i>{/if}</span
				>{/each}</code
		>
		<button onclick={copy} aria-live="polite">{copied ? 'Copied' : 'Copy'}</button>
	</div>
	<dl>
		<div>
			<dt>Reads with</dt>
			<dd>
				{#if database.tool}<code>{database.tool}</code> in the version of your server, which drain gets if it is
					missing{:else}drain itself, no other program is needed{/if}
			</dd>
		</div>
		<div>
			<dt>Stores</dt>
			<dd>
				<code>{what}</code>{incremental ? ', with the pieces that no earlier backup has' : ', a file that also opens without drain'}
			</dd>
		</div>
	</dl>
</figure>

<style>
	figure {
		margin: clamp(36px, 5vw, 56px) 0 0;
		padding: clamp(16px, 2.4vw, 28px);
		border: 1px solid var(--line);
		border-radius: 14px;
	}
	.controls,
	.switches {
		display: flex;
		flex-wrap: wrap;
		gap: 10px;
		justify-content: space-between;
	}
	.switches {
		justify-content: flex-start;
		gap: 0 24px;
		margin-top: 14px;
	}
	label {
		display: inline-flex;
		align-items: center;
		gap: 9px;
		min-height: 44px;
		font-size: 15px;
		cursor: pointer;
	}
	input {
		width: 17px;
		height: 17px;
		margin: 0;
		accent-color: var(--accent);
	}
	.command {
		display: flex;
		align-items: flex-start;
		gap: 12px;
		/* All options at once: the page stays still when they change. */
		min-height: 88px;
		margin-top: 10px;
		padding: 16px 12px 16px 18px;
		border-radius: var(--radius);
		background: var(--raised);
	}
	.command code {
		flex: 1;
		font-size: clamp(13px, 1.5vw, 16px);
		line-height: 1.75;
	}
	.command span {
		display: block;
	}
	.more {
		padding-left: 2ch;
		color: var(--accent);
	}
	i {
		font-style: normal;
		color: var(--soft);
		white-space: pre;
	}
	.command button {
		min-height: 40px;
		padding: 0 14px;
		border: 1px solid var(--line);
		border-radius: 7px;
		background: var(--bg);
		font-size: 14px;
		font-weight: 500;
	}
	.command button:hover {
		border-color: var(--rest);
	}
	dl {
		display: grid;
		gap: 6px;
		margin: 18px 0 0;
		font-size: 15px;
	}
	dl div {
		display: grid;
		grid-template-columns: 6.5em minmax(0, 1fr);
		gap: 12px;
	}
	dt {
		color: var(--soft);
	}
	dd {
		margin: 0;
	}
	@media (max-width: 560px) {
		.command {
			flex-direction: column;
			align-items: stretch;
			min-height: 220px;
		}
		.command code {
			overflow-wrap: anywhere;
		}
		.command button {
			min-height: 44px;
		}
		dl div {
			grid-template-columns: minmax(0, 1fr);
			gap: 0;
		}
		dl {
			gap: 12px;
			/* The longest answer takes two lines. */
			min-height: 150px;
			align-content: start;
		}
	}
</style>
