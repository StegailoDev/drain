<script>
	// How migrations usually go, next to how they go with drain. The widths show the
	// order of things and roughly their share. Nothing here is measured.

	/** [label, width, what happens, whether writes wait] */
	const WAYS = [
		{
			name: 'drain',
			note: 'since 0.5',
			ours: true,
			pause: 'under a limit you set',
			parts: [
				['Backup', 24, 'drain stores an archive with schema and data. The program works meanwhile.'],
				['', 1.2, 'The new column and a trigger are added. Writes wait for that. If it takes longer than allowed, it is undone and tried again later.', true],
				['Fill old rows', 25, 'Old rows get their new values with up, a few at a time. The program works meanwhile.'],
				['Old and new in step', 37, 'What is written to one column is written to the other, with up and down. Old and new releases of the program work at the same time. Without down, only the new column follows.'],
				['', 1.2, 'You say finish: the trigger and the old column go. Its values are in the archive.', true],
				['', 11.6, 'Also now, rollback brings the old form back, with down and the archive. New rows stay. Without down, the old values come back as they were.']
			],
			back: [25.2, 100],
			wait: 'Twice or more, each time for a moment that does not grow with the data. The limit is yours, 5 seconds by default',
			needs: 'Room for an archive and the new column',
			after: 'With down, all rows, new ones too; without it, the old values as they were'
		},
		{
			name: 'drain, as a clone',
			note: 'planned for 0.6',
			ours: true,
			pause: 'goal: under 5 seconds',
			parts: [
				['Copy in the new form', 42, 'Every row goes through up into a second database that has the new schema already. The program works meanwhile.'],
				['Follow, compare', 20, 'Changes of the old database go the same way. Then drain compares both.'],
				['', 1.2, 'Writes wait for the last changes. If these take longer than allowed, the program goes on with the old database, and drain tries again later.', true],
				['The old one follows', 36.8, 'New rows go through down into the old database, so you can switch back at any time. This needs down for every change that has an up.']
			],
			back: [63.2, 100],
			wait: 'Goal: under 5 seconds, at any size; connections are opened anew',
			needs: 'Room for a second database; logical replication',
			after: 'Switch back; with down, new rows are there already'
		},
		{
			name: 'Just run the SQL',
			pause: 'grows with the data',
			note: 'no backup',
			parts: [
				['', 30, 'The program works as usual. Nobody has made a backup.'],
				['Change', 30, 'The table is locked while it is rewritten. Programs that need it wait.', true],
				['', 40, 'If the change was wrong, somebody has to write another one by hand. Dropped values are gone.']
			],
			wait: 'As long as the change takes',
			needs: 'Nothing',
			after: 'Repair by hand; dropped values are gone'
		},
		{
			name: 'Stop, dump, migrate',
			pause: 'grows, with the dump',
			note: 'backup, downtime',
			parts: [
				['', 12, 'The program works as usual.'],
				['Dump', 24, 'The program is stopped, so that the dump has everything.', true],
				['Change', 26, 'The migration runs. Nobody is waiting for a lock, but nobody can work either.', true],
				['Check', 12, 'Somebody looks whether all is well. Until now, restoring the dump loses nothing.', true],
				['', 26, 'The program works again. From here on, restoring the dump loses all that is new.']
			],
			back: [36, 74],
			wait: 'For all of it, also the dump',
			needs: 'Room for a dump',
			after: 'Restore the dump; writes since the start are lost'
		},
		{
			name: 'Snapshot, then migrate',
			pause: 'grows with the data',
			note: 'backup of the disk',
			parts: [
				['', 14, 'The program works as usual.'],
				['Snapshot', 20, 'The cloud or the file system makes a snapshot of the whole disk.'],
				['Change', 30, 'The table is locked while it is rewritten.', true],
				['', 36, 'Going back means a new server from the snapshot, with all databases on it, without what was written since.']
			],
			wait: 'As long as the change takes',
			needs: 'Snapshots of the cloud or file system',
			after: 'A new server from the snapshot; writes since then are lost'
		},
		{
			name: 'Expand and contract',
			pause: 'hardly any',
			note: 'no downtime, several releases',
			parts: [
				['Add column', 16, 'The new column comes next to the old one. The program is released again and writes both.'],
				['Fill old rows', 30, 'A script fills the new column, a few rows at a time.'],
				['Read the new', 42, 'The next release reads the new column and still writes both, so the old one can take over again.'],
				['Drop', 12, 'The last release forgets the old column, and it is dropped. This ends the way back.']
			],
			back: [16, 88],
			wait: 'Hardly ever',
			needs: 'Three or more releases of your program, and scripts',
			after: 'Read the old column again, until it is dropped'
		},
		{
			name: 'Copy of a table',
			pause: 'a moment',
			note: 'gh-ost, pt-online-schema-change',
			parts: [
				['', 14, 'The program works as usual.'],
				['Copy the table', 44, 'A tool fills a second table and follows the changes of the first. Until the swap, it can simply be dropped.'],
				['', 3, 'The tables change their names. Writes wait for a moment.', true],
				['', 39, 'The old table stays, but gets no new rows. Going back to it loses them.']
			],
			wait: 'For a moment',
			needs: 'Room for the table once more; MySQL or MariaDB',
			after: 'The old table, without the writes since the swap'
		},
		{
			name: 'Second database',
			pause: 'seconds to minutes',
			note: 'blue-green, replication',
			parts: [
				['', 10, 'The program works as usual.'],
				['Copy everything', 34, 'A second server gets a copy of all databases.'],
				['Catch up', 19, 'Replication brings what has changed meanwhile. The schemas may only differ in what replication can bear.'],
				['', 4, 'The program is led to the second server. Writes wait for a moment.', true],
				['', 33, 'The old server stands still from here on, unless you set up replication in the other direction yourself.']
			],
			wait: 'Seconds to minutes',
			needs: 'A second server; only changes that replication can bear',
			after: 'The old server, without the writes since the switch'
		}
	];

	/** For phones, where the long ones do not fit. */
	const SHORT = {
		'Add column': 'Add',
		'Copy in the new form': 'Copy',
		'Follow, compare': 'Follow',
		'The old one follows': 'Old follows',
		'Old and new in step': 'Both in step',
		'Fill old rows': 'Fill'
	};

	let chosen = $state(null);
</script>

<figure>
	<ul class="legend">
		<li><i class="run"></i>The program works</li>
		<li><i class="stop"></i>Writes wait, or all is stopped</li>
		<li><i class="back"></i>You can go back and keep new rows</li>
	</ul>
	<p class="head" aria-hidden="true">Writes wait</p>
	<div class="chart">
		{#each WAYS as way, w (way.name)}
			<div class={['way', { ours: way.ours, first: !way.ours && WAYS[w - 1].ours }]}>
				<p><b>{way.name}</b> <span>{way.note}</span></p>
				<div class="track">
					<div class="bar">
						{#each way.parts as [label, width, text, wait], p (p)}
							<button
								class={{ stop: wait, chosen: chosen?.way === way.name && chosen.text === text }}
								style:flex-grow={width}
								aria-label="{way.name}: {label || (wait ? 'switch' : 'before or after')}. {text}"
								onpointerenter={() => (chosen = { way: way.name, text })}
								onfocus={() => (chosen = { way: way.name, text })}
								onclick={() => (chosen = { way: way.name, text })}
								><span class="long">{label}</span><span class="short">{SHORT[label] ?? label}</span></button
							>
						{/each}
					</div>
					<div class="line">
						{#if way.back}
							<i style:left="{way.back[0]}%" style:width="{way.back[1] - way.back[0]}%"></i>
						{/if}
					</div>
				</div>
				<p class="wait"><span>Writes wait: </span>{way.pause}</p>
			</div>
		{/each}
	</div>
	<p class="detail" aria-hidden="true">
		{#if chosen}<b>{chosen.way}.</b> {chosen.text}{:else}Point at a part of a bar, or tap it, to read what
			happens there.{/if}
	</p>
	<figcaption>
		Time goes from left to right. The bars show the order of things, not measured times:
		with every way, the whole takes longer the more data there is. For drain, the
		green line is that of a change with <code>down</code>. Before the first change, or before a switch, every way can simply be given up.
	</figcaption>
</figure>

<details>
	<summary>The same as a table</summary>
	<div class="table">
		<table>
			<thead>
				<tr><th>Way</th><th>Writes wait</th><th>It needs</th><th>Going back afterwards</th></tr>
			</thead>
			<tbody>
				{#each WAYS as way (way.name)}
					<tr>
						<th scope="row">{way.name}<small>{way.note}</small></th>
						<td>{way.wait}</td>
						<td>{way.needs}</td>
						<td>{way.after}</td>
					</tr>
				{/each}
			</tbody>
		</table>
	</div>
</details>

<style>
	figure {
		--stop: light-dark(#d9822b, #c9731f);
		margin: 0;
	}
	.legend {
		display: flex;
		flex-wrap: wrap;
		gap: 6px 24px;
		margin: 0 0 20px;
		padding: 0;
		list-style: none;
		font-size: 15px;
	}
	.legend li {
		display: flex;
		align-items: center;
		gap: 8px;
	}
	.legend i {
		width: 18px;
		height: 12px;
		border-radius: 3px;
	}
	.run,
	button {
		background: var(--rest);
	}
	.stop,
	button.stop {
		background: var(--stop);
	}
	.legend .back {
		height: 4px;
		background: var(--accent);
	}
	.head {
		width: 150px;
		margin-left: auto;
		color: var(--soft);
		font-size: 14px;
	}
	.way {
		display: grid;
		grid-template-columns: 205px minmax(0, 1fr) 150px;
		gap: 4px 24px;
		align-items: center;
		padding-block: 9px;
	}
	.first {
		margin-top: 12px;
		padding-top: 21px;
		border-top: 1px solid var(--line);
	}
	.way p {
		line-height: 1.3;
	}
	b {
		font-weight: 550;
	}
	.ours b {
		color: var(--accent);
	}
	.ours .wait {
		font-weight: 600;
	}
	.way .wait {
		font-size: 15px;
	}
	.way .wait span {
		display: none;
	}
	.way p span {
		display: block;
		color: var(--soft);
		font-size: 14px;
	}
	.bar {
		display: flex;
		gap: 2px;
	}
	button {
		flex-basis: 0;
		height: 24px;
		padding: 0;
		border: 0;
		border-radius: 4px;
		color: var(--ink);
		font-size: 13px;
		line-height: 24px;
		white-space: nowrap;
	}
	.short {
		display: none;
	}
	button.stop {
		color: #0f1a14;
	}
	button.chosen {
		box-shadow:
			0 0 0 2px var(--bg),
			0 0 0 4px var(--ink);
	}
	.line {
		position: relative;
		height: 4px;
		margin-top: 4px;
	}
	.line i {
		position: absolute;
		height: 4px;
		border-radius: 2px;
		background: var(--accent);
	}
	.detail {
		/* Three lines on a phone, so that nothing jumps. */
		min-height: 3.2em;
		margin-top: 18px;
		padding-top: 14px;
		border-top: 1px solid var(--line);
	}
	figcaption {
		margin-top: 10px;
		color: var(--soft);
		font-size: 15px;
	}
	details {
		margin-top: 18px;
	}
	summary {
		display: inline-flex;
		align-items: center;
		min-height: 44px;
		color: var(--accent);
		font-weight: 500;
		cursor: pointer;
	}
	tbody th {
		min-width: 150px;
	}
	td {
		min-width: 150px;
	}
	small {
		display: block;
		color: var(--soft);
		font-size: 14px;
		font-weight: 400;
	}
	@media (max-width: 760px) {
		.head {
			display: none;
		}
		.way {
			grid-template-columns: minmax(0, 1fr);
			padding-block: 11px;
		}
		.way p span,
		.way .wait span {
			display: inline;
			margin: 0 4px 0 0;
		}
		.way p:first-child span {
			margin-left: 4px;
		}
		button {
			height: 30px;
			font-size: 12px;
			line-height: 30px;
		}
		.long {
			display: none;
		}
		.short {
			display: inline;
		}
		.detail {
			min-height: 8em;
		}
	}
	@media (forced-colors: active) {
		button,
		i {
			forced-color-adjust: none;
		}
	}
</style>
