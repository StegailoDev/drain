<script>
	// The way back of docs/first-migration.md, with `down` and without.
	const NOW = [
		['Ann', '{ann@new.example}', 'nobody has touched it'],
		['Cleo', '{cleo@new.example}', 'changed since'],
		['Eve', '{eve@mail.example}', 'new since']
	];
	const WAYS = [
		{
			title: 'With down',
			note: 'email: down user_emails[1]',
			rows: [
				['Ann', 'ann@new.example', 'from the backup'],
				['Cleo', 'cleo@new.example', 'from down'],
				['Eve', 'eve@mail.example', 'from down']
			],
			sum: 'Nothing is lost.'
		},
		{
			title: 'Without down',
			note: 'only the backup knows old values',
			rows: [
				['Ann', 'ann@new.example', 'from the backup'],
				['Cleo', 'cleo@mail.example', 'from the backup, so the old one'],
				['Eve', null, 'not in the table, but kept in a backup']
			],
			sum: 'Old rows are what they were. For Eve, drain stops and asks you first.'
		}
	];
</script>

<figure>
	<div class="now">
		<h3>Before the way back</h3>
		<p>the column <code>user_emails</code></p>
		<ul>
			{#each NOW as [who, value, why] (who)}
				<li><b>{who}</b> <span>{value}</span> <small>{why}</small></li>
			{/each}
		</ul>
	</div>
	<p class="arrow"><code>drain rollback</code></p>
	<div class="ways">
		{#each WAYS as way (way.title)}
			<div>
				<h3>{way.title}</h3>
				<p>{way.note}</p>
				<ul>
					{#each way.rows as [who, value, why] (who)}
						<li class={{ gone: !value, down: why === 'from down' }}>
							<b>{who}</b> <span>{value ?? '—'}</span> <small>{why}</small>
						</li>
					{/each}
				</ul>
				<p class="sum">{way.sum}</p>
			</div>
		{/each}
	</div>
</figure>

<style>
	figure {
		--mark: light-dark(#0b7a48, #4fc98c);
		--old: light-dark(#e9ecef, #2a302d);
		--new: light-dark(#d9f0e3, #163a28);
		margin: 0;
		padding: clamp(14px, 2.4vw, 26px);
		border: 1px solid var(--line);
		border-radius: 14px;
		background: var(--raised);
		container-type: inline-size;
	}
	h3 {
		margin: 0;
		font-size: 17px;
	}
	p {
		margin: 2px 0 10px;
		color: var(--soft);
		font-size: 14px;
	}
	ul {
		display: grid;
		gap: 3px;
		margin: 0;
		padding: 0;
		list-style: none;
	}
	li {
		display: grid;
		grid-template-columns: 48px minmax(0, 1fr);
		gap: 0 10px;
		margin: 0;
		padding: 7px 10px;
		border-radius: 4px;
		background: var(--old);
		font-size: 14px;
		line-height: 1.45;
	}
	li span {
		overflow-wrap: anywhere;
	}
	small {
		grid-column: 2;
		color: var(--soft);
		font-size: 13px;
	}
	.now li,
	li.down {
		background: var(--new);
	}
	li.gone {
		background: none;
		outline: 1px dashed var(--soft);
		outline-offset: -1px;
	}
	.arrow {
		margin: 14px 0;
		text-align: center;
	}
	.arrow::after {
		content: '↓';
		display: block;
		color: var(--mark);
		font-size: 22px;
		line-height: 1.2;
	}
	.ways {
		display: grid;
		gap: 24px;
	}
	.sum {
		margin: 10px 0 0;
		color: var(--ink);
		font-size: 15px;
		font-weight: 550;
	}
	@container (min-width: 560px) {
		.ways {
			grid-template-columns: repeat(2, minmax(0, 1fr));
		}
	}
</style>
