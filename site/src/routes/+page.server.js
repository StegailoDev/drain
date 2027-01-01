import { highlight } from '#lib/highlight.server.js';

const SAMPLES = [
	{
		title: 'Command line',
		slug: 'cli',
		link: 'All options',
		lang: 'sh',
		code: `# Does everything work? Stores nothing
drain check env:DATABASE_URL s3://backups/shop

# Only what is new, and keep a week of days and a month of weeks
drain backup env:DATABASE_URL s3://backups/shop \\
  --incremental --daily 7 --weekly 4

# The newest one, into another database
drain restore s3://backups/shop postgres://app@new/shop`
	},
	{
		title: 'Rust',
		slug: 'rust',
		link: 'Using the crate',
		lang: 'rust',
		code: `use drain::Settings;

async fn nightly() -> drain::Result<()> {
    let mut settings = Settings::new("postgres://app@db/shop", "s3://backups/shop")?;
    settings.incremental = true;
    settings.keep.daily = Some(7);

    let backup = drain::backup_async(&settings).await?;
    println!("{} stored", backup.run.id);
    Ok(())
}`
	},
	{
		title: 'C',
		slug: 'c',
		link: 'Using the C library',
		lang: 'c',
		code: `drain *job = drain_new();
drain_set(job, "from", "postgres://app@db/shop");
drain_set(job, "to", "s3://backups/shop");
drain_set(job, "keep", "7");

const char *result;
if (drain_run(job, "backup", &result) == DRAIN_ERROR)
    fprintf(stderr, "%s\\n", drain_last_error());

drain_free(job);`
	},
	{
		title: 'JSON',
		slug: 'automation',
		link: 'Scripts and agents',
		lang: 'sh',
		code: `$ drain restore s3://backups/shop shop.db --json
{"event":"error","code":"conflict",
 "message":"shop.db has tables already",
 "hint":"--replace restores over it"}

# A guide for language models
$ drain guide`
	}
];

const USES = [
	{
		title: 'Every night, by cron',
		text: 'drain has no daemon and no schedule of its own. It makes one backup, removes the old ones you do not want, and ends with an exit status.',
		code: `0 3 * * *  drain backup --config /etc/drain/shop.conf`,
		link: 'A full setup',
		slug: 'getting-started',
		anchor: '#every-night'
	},
	{
		title: 'Restore, and be sure',
		text: 'verify reads a whole backup and compares every checksum. restore leaves a database alone that has data, unless you allow it.',
		code: `drain verify  s3://backups/shop
drain restore s3://backups/shop postgres://app@new/shop`,
		link: 'More on restoring',
		slug: 'getting-started',
		anchor: '#restore-it'
	},
	{
		title: 'Databases behind a server or in a container',
		text: 'Through SSH, the database needs no open port. With a container, drain uses the programs in it.',
		code: `drain backup postgres://app@db/shop ./out --ssh me@bastion
drain backup mysql://root@localhost ./out --container mysql`,
		link: 'How it is done',
		slug: 'cli',
		anchor: '#how-it-is-done'
	},
	{
		title: 'Just a dump',
		text: 'The file name tells format and compression. Without a file, the dump goes to stdout.',
		code: `drain dump postgres://app@db/shop shop.sql.zst
drain dump mongodb://app@db/shop | wc -c`,
		link: 'All commands',
		slug: 'cli'
	}
];

const FAQ = [
	[
		'Do I need pg_dump or mysqldump on the computer?',
		'No. If a fitting version is installed, drain uses it. If not, on Linux it downloads the packages of the database’s makers into its own cache, or compiles them. Elsewhere, and if nothing else works, it runs them in Docker. The Docker image ghcr.io/stegailodev/drain has all of them.'
	],
	[
		'Can I restore a backup without drain?',
		'A full backup, yes. It is an ordinary dump for pg_restore, psql, mysql or mongorestore, compressed with zstd or gzip, and encrypted in the format of age. Incremental backups need drain to put the pieces together.'
	],
	[
		'How much does an incremental backup save?',
		'It depends on where the changes are. After 1% new rows in a PostgreSQL table, 1 MB was stored instead of 111 MB. After changing 1% of the rows all over the table, nothing was saved. The database is read as a whole each time.'
	],
	[
		'Can drain restore to any moment in time?',
		'No. It restores the database as it was when a backup was made. It does not archive the transaction log. If you need every second of a PostgreSQL server, use pgBackRest or WAL-G.'
	],
	[
		'Who starts the backups?',
		'Cron, a systemd timer, the Task Scheduler, or your own program. drain works only when it is called, and reads its settings only from its options or a file that you name, never from the place where the backups are.'
	],
	[
		'Does it run on Windows and macOS?',
		'It is tested on Windows and Linux. The code supports macOS, but nobody has tried it there yet. Binaries are for Linux only; elsewhere, install it with cargo install drain-cli.'
	]
];

export const load = () => ({
	faq: FAQ,
	uses: USES.map(({ code, ...rest }) => ({ ...rest, html: highlight(code, 'sh') })),
	samples: SAMPLES.map(({ code, lang, ...rest }) => ({ ...rest, html: highlight(code, lang) }))
});
