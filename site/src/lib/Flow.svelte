<script>
	// One migration with drain: what it does, and what the program notices of it.
	const DOES = [
		['Backup', 24],
		['', 1.2, true],
		['Fill old rows', 25],
		['Both in step', 37],
		['', 1.2, true],
		['', 11.6]
	];
	const NOTICES = [
		['works', 24],
		['', 1.2, true],
		['works', 62],
		['', 1.2, true],
		['works', 11.6]
	];
	const LANES = [
		['Your program', NOTICES, 'program'],
		['drain', DOES, 'work']
	];
</script>

<figure>
	<p class="all"><span>The whole migration: seconds for a small table, hours or days for terabytes</span></p>
	<p class="pause" aria-hidden="true"><span style:left="24.6%">writes wait briefly</span><span style:left="87.8%">and again</span></p>
	{#each LANES as [name, parts, kind] (name)}
		<div class="lane">
			<p>{name}</p>
			<div class={['bar', kind]}>
				{#each parts as [label, width, stop], i (i)}<i class={{ stop }} style:flex-grow={width}>{label}</i>{/each}
			</div>
		</div>
	{/each}
	<div class="lane">
		<p>Way back</p>
		<div class="bar"><span style:flex-grow="25.2"></span><b style:flex-grow="74.8">open, and new rows stay</b></div>
	</div>
	<ol>
		<li><b>Backup.</b> An archive with schema and data, while your program works.</li>
		<li><b>Side by side.</b> The new column comes next to the old one. What is written to one is written to both.</li>
		<li><b>Your release.</b> Bring out the new version of your program when you like. The old one works, too.</li>
		<li><b>Finish, or go back.</b> The old column goes when you say so. Until then, nothing has been taken away.</li>
	</ol>
	<p class="note">
		This is a change with <code>down</code>, which is optional. Without it, the new release does not write the old
		column, and a rollback gives it back as it was.
	</p>
</figure>

<style>
	figure {
		margin: 0;
		padding: clamp(18px, 3vw, 32px);
		border: 1px solid var(--line);
		border-radius: 14px;
		background: var(--raised);
	}
	.all,
	.pause,
	.lane {
		margin-left: 130px;
	}
	.all {
		display: flex;
		align-items: center;
		gap: 12px;
		margin-bottom: 14px;
		font-size: 15px;
		text-align: center;
	}
	/* A line from the first to the last moment. */
	.all::before,
	.all::after {
		content: '';
		flex: 1;
		height: 9px;
		border: solid var(--soft);
		border-width: 0 0 1px 1px;
		transform: translateY(-4px);
	}
	.all::after {
		border-width: 0 1px 1px 0;
	}
	.pause {
		position: relative;
		height: 26px;
		font-size: 14px;
		font-weight: 550;
	}
	.pause span {
		position: absolute;
		transform: translateX(-50%);
		white-space: nowrap;
	}
	.lane {
		position: relative;
		margin-bottom: 8px;
	}
	.lane > p {
		position: absolute;
		right: 100%;
		width: 130px;
		font-weight: 550;
		line-height: 36px;
	}
	.bar {
		display: flex;
		gap: 2px;
	}
	.bar > * {
		flex-basis: 0;
		height: 36px;
		border-radius: 4px;
		font-size: 14px;
		font-style: normal;
		line-height: 36px;
		text-align: center;
		white-space: nowrap;
	}
	.program i {
		background: light-dark(#0b7a48, #12804e);
		color: #fff;
	}
	.work i {
		background: var(--rest);
	}
	.bar .stop {
		background: light-dark(#d9822b, #c9731f);
	}
	.bar b {
		border-radius: 0;
		border-bottom: 4px solid var(--accent);
		font-weight: 400;
	}
	ol {
		display: grid;
		grid-template-columns: repeat(4, minmax(0, 1fr));
		gap: 20px clamp(20px, 3vw, 36px);
		margin: 30px 0 0;
		padding: 0;
		list-style: none;
		color: var(--soft);
		font-size: 15px;
	}
	.note {
		margin-top: 22px;
		padding-top: 16px;
		border-top: 1px solid var(--line);
		color: var(--soft);
		font-size: 15px;
	}
	ol b {
		display: block;
		color: var(--ink);
		font-weight: 600;
	}
	@media (max-width: 860px) {
		ol {
			grid-template-columns: repeat(2, minmax(0, 1fr));
		}
	}
	@media (max-width: 760px) {
		.all,
		.pause,
		.lane {
			margin-left: 0;
		}
		.lane > p {
			position: static;
			line-height: 1.8;
		}
		.bar > * {
			font-size: 12px;
		}
	}
	@media (max-width: 480px) {
		ol {
			grid-template-columns: minmax(0, 1fr);
			gap: 14px;
		}
	}
	@media (forced-colors: active) {
		.bar > * {
			forced-color-adjust: none;
		}
	}
</style>
