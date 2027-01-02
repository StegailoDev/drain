<script>
	// What happens to the rows of the example in docs/first-migration.md, one picture for
	// each moment. The values are those that drain has left there when it ran.

	/** [value, whether it has just changed], or only the value */
	const MAIL = 'ann@mail.example';
	const MOMENTS = [
		{
			title: 'Before',
			text: 'Your program reads and writes the column email.',
			programs: [['Old program', 'works']],
			columns: [['email', 'old']],
			rows: [
				['Ann', MAIL],
				['Bob', 'bob@mail.example']
			]
		},
		{
			command: 'drain migrate',
			title: 'The new column comes next to the old one',
			text: 'drain stores a backup first. Then it adds user_emails and fills it, a few rows at a time. Nothing is taken away.',
			programs: [['Old program', 'works']],
			wait: 'Writes wait for a moment, while the column is added',
			columns: [['email', 'old'], ['user_emails', 'new']],
			rows: [
				['Ann', MAIL, [`{${MAIL}}`, true]],
				['Bob', 'bob@mail.example', ['{bob@mail.example}', true]]
			],
			stored: [['Backup 1', 'everything as it was']]
		},
		{
			title: 'You release your new program',
			text: 'Both programs work at the same time. What one of them writes into its column, a trigger writes into the other one.',
			programs: [['Old program', 'changes Ann'], ['New program', 'adds to Bob']],
			linked: true,
			columns: [['email', 'old'], ['user_emails', 'new']],
			rows: [
				['Ann', ['ann@new.example', true], ['{ann@new.example}', true]],
				['Bob', 'bob@mail.example', ['{bob@mail.example, bob@work.example}', true]]
			],
			stored: [['Backup 1', 'everything as it was']]
		},
		{
			command: 'drain finish',
			title: 'The old column goes',
			text: 'You say when: as soon as no old program is running. What was in the old column goes into a second backup before.',
			programs: [['New program', 'works']],
			wait: 'Writes wait for a moment, while the column is removed',
			columns: [['user_emails', 'new']],
			rows: [
				['Ann', '{ann@new.example}'],
				['Bob', '{bob@mail.example, bob@work.example}']
			],
			stored: [['Backup 1', 'everything as it was'], ['Backup 2', 'the old columns']]
		}
	];
</script>

<figure>
	<ol>
		{#each MOMENTS as m, i (m.title)}
			<li>
				<div class="says">
					<p class="number" aria-hidden="true">{i + 1}</p>
					<div>
						{#if m.command}<p class="command"><code>{m.command}</code></p>{/if}
						<h3>{m.title}</h3>
						<p>{m.text}</p>
						{#if m.wait}<p class="wait"><i></i>{m.wait}</p>{/if}
					</div>
				</div>
				<div class="shows">
					<p class="programs">
						{#each m.programs as [name, does] (name)}
							<span class={{ new: name === 'New program' }}><b>{name}</b> {does}</span>
						{/each}
					</p>
					<div class="table">
						<table>
							<thead>
								<tr>
									<th>name</th>
									{#each m.columns as [name, kind], c (name)}
										<th class={kind}>{name}{#if m.linked && c === 0}<span class="link" title="A trigger keeps both in step">⇄</span>{/if}</th>
									{/each}
								</tr>
							</thead>
							<tbody>
								{#each m.rows as [who, ...cells] (who)}
									<tr>
										<td>{who}</td>
										{#each cells as cell, c (c)}
											{@const [value, fresh] = Array.isArray(cell) ? cell : [cell, false]}
											<!-- Our own text. A narrow column breaks it behind the @. -->
											<td class={[m.columns[c][1], { fresh }]}>{@html value.replaceAll('@', '@<wbr>')}</td>
										{/each}
									</tr>
								{/each}
							</tbody>
						</table>
					</div>
					{#if m.stored}
						<p class="stored">
							{#each m.stored as [name, what] (name)}<span><b>{name}</b> {what}</span>{/each}
						</p>
					{/if}
				</div>
			</li>
		{/each}
	</ol>
	<figcaption>
		<span><i class="old"></i>the old form</span>
		<span><i class="new"></i>the new form</span>
		<span><i class="fresh"></i>written just now</span>
		<span>⇄ a trigger keeps both in step</span>
	</figcaption>
</figure>

<style>
	figure {
		--old: light-dark(#e9ecef, #2a302d);
		--new: light-dark(#d9f0e3, #163a28);
		--mark: light-dark(#0b7a48, #4fc98c);
		--stop: light-dark(#d9822b, #c9731f);
		margin: 0;
		padding: clamp(14px, 2.4vw, 26px);
		border: 1px solid var(--line);
		border-radius: 14px;
		background: var(--raised);
		container-type: inline-size;
	}
	ol {
		display: grid;
		gap: 26px;
		margin: 0;
		padding: 0;
		list-style: none;
	}
	li {
		display: grid;
		gap: 12px;
		margin: 0;
		padding-top: 24px;
		border-top: 1px solid var(--line);
	}
	li:first-child {
		padding-top: 0;
		border-top: 0;
	}
	.says {
		display: grid;
		grid-template-columns: 30px minmax(0, 1fr);
		gap: 12px;
	}
	.says p,
	.shows p {
		margin: 0;
		font-size: 15px;
		line-height: 1.5;
	}
	.says .number {
		width: 30px;
		height: 30px;
		border-radius: 50%;
		background: var(--mark);
		color: light-dark(#fff, #0f1a14);
		font-weight: 600;
		line-height: 30px;
		text-align: center;
	}
	h3 {
		margin: 2px 0 4px;
		font-size: 17px;
		line-height: 1.35;
	}
	.says .wait {
		display: flex;
		align-items: center;
		gap: 8px;
		margin-top: 6px;
		font-weight: 550;
	}
	.wait i {
		flex: none;
		width: 12px;
		height: 12px;
		border-radius: 3px;
		background: var(--stop);
	}
	.shows {
		min-width: 0;
	}
	.programs,
	.stored {
		display: flex;
		flex-wrap: wrap;
		gap: 6px 10px;
	}
	.programs span {
		padding: 4px 12px;
		border: 1.5px solid var(--soft);
		border-radius: 999px;
		font-size: 14px;
	}
	.programs .new {
		border-color: var(--mark);
	}
	.stored span {
		padding: 4px 12px;
		border: 1px dashed var(--soft);
		border-radius: 6px;
		font-size: 14px;
	}
	.table {
		margin-block: 10px;
		overflow-x: auto;
	}
	table {
		width: 100%;
		border-collapse: separate;
		border-spacing: 2px;
		font-size: 14px;
	}
	th,
	td {
		min-width: 0;
		padding: 6px 10px;
		border: 0;
		border-radius: 4px;
		text-align: left;
		overflow-wrap: anywhere;
		vertical-align: top;
	}
	th {
		font-weight: 600;
		white-space: nowrap;
	}
	.old {
		background: var(--old);
	}
	.new:not(span) {
		background: var(--new);
	}
	.link {
		margin-left: 8px;
		color: var(--mark);
		font-weight: 700;
	}
	td.fresh {
		box-shadow: inset 3px 0 0 var(--mark);
		font-weight: 600;
	}
	figcaption {
		display: flex;
		flex-wrap: wrap;
		gap: 6px 20px;
		margin-top: 22px;
		padding-top: 14px;
		border-top: 1px solid var(--line);
		color: var(--soft);
		font-size: 14px;
	}
	figcaption span {
		display: inline-flex;
		align-items: center;
		gap: 8px;
	}
	figcaption i {
		width: 16px;
		height: 16px;
		border-radius: 3px;
	}
	figcaption .fresh {
		background: linear-gradient(90deg, var(--mark) 3px, var(--new) 3px);
	}
	@container (min-width: 780px) {
		li {
			grid-template-columns: minmax(0, 4fr) minmax(0, 7fr);
			gap: 28px;
		}
	}
	@container (max-width: 430px) {
		table {
			table-layout: fixed;
			font-size: 13px;
		}
		th:first-child {
			width: 50px;
		}
		th,
		td {
			padding: 5px 7px;
		}
	}
	@media (forced-colors: active) {
		i,
		.number,
		td.fresh {
			forced-color-adjust: none;
		}
	}
</style>
