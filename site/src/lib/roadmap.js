/** What the next versions shall bring. The page, and the texts for language models, show it. */
export const VERSIONS = [
	{
		version: '0.2',
		title: 'A schema that drain can read',
		text: 'drain reads the schema of a PostgreSQL database and writes it into schema.drn, a short file that reads like a list. The same knowledge becomes code for your program.',
		commands: ['drain init', 'drain diff', 'drain generate'],
		points: [
			'init writes schema.drn from a database that exists, so nobody starts from an empty file',
			'diff compares two of anything: a file, a database, later also an archive',
			'generate writes models for Drizzle, Prisma, SQLAlchemy, GORM and sqlx, from the file or straight from a database URL',
			'what the format has no word for stays in the file as SQL, and drain says so'
		],
		done: 'A database made from the file, or from the generated code, has the same schema as the original.'
	},
	{
		version: '0.3',
		title: 'The .drain archive',
		text: 'A new format of backups next to those that exist: the schema once, and the data as binary columns without any names between them.',
		commands: ['drain backup --format drain', 'drain export'],
		points: [
			'one table, or some columns of it, can be restored without reading the rest of the archive',
			'compressed with zstd up to level 19; higher ones took several times as long and saved next to nothing',
			'checksums for every block, and the number of rows for every table',
			'export turns an archive into plain SQL, and the format is described in public'
		],
		done: 'Every type of PostgreSQL comes back bit by bit, and archives are smaller than compressed dumps of the same data.'
	},
	{
		version: '0.4',
		title: 'Migrations without a stop, there and back',
		text: 'drain makes a backup, puts the new form of the data next to the old one, and keeps both in step while your program runs. Every change says how values get their new form, and, if you like, how they get the old one back.',
		commands: ['drain plan', 'drain rehearse', 'drain migrate', 'drain rollback', 'drain finish'],
		points: [
			'the whole takes as long as the data needs, but writes only wait for short steps; the goal is under five seconds each, at any size',
			'up for the way there, as one line or as SQL; drain finds it itself when it is obvious',
			'down for the way back is optional: with it, a rollback also keeps what was written since',
			'the old and the new release of your program work at the same time',
			'columns and tables are only dropped if a person has allowed each one in the plan',
			'no tables of drain in your database'
		],
		done: 'Under constant load, no write waits longer than the limit that was set, and with down, every row survives the way there and back.'
	},
	{
		version: '0.5',
		title: 'The whole database at once',
		text: 'For changes all over the schema, a new server or a new version of PostgreSQL, drain fills a second database while the first is in use, and then switches.',
		commands: ['drain migrate --clone', 'drain rollback', 'drain finish'],
		points: [
			'the same up and down as in a small migration, or a program of your own in any language',
			'an interrupted copy goes on where it stopped',
			'both databases are compared before the switch, and the old one keeps following after it',
			'drain checks space, rights and settings first, and stops before the server’s disk is full'
		],
		done: 'A switch there and back under constant load, without a lost or doubled row.'
	},
	{
		version: '0.6',
		title: 'From one database into another',
		text: 'An archive knows types and not only text, so it can go into another kind of database. drain lists what will not fit before it writes anything.',
		commands: ['drain restore shop.drain shop.db', 'drain restore shop.drain mongodb://…'],
		points: [
			'PostgreSQL into SQLite, and as a file into Turso',
			'PostgreSQL into MongoDB, with tables nested into documents where you say so',
			'schemas and migrations of SQLite, MySQL and MariaDB',
			'more generators, first of all rusqlite, Kysely and pgx'
		],
		done: 'The rows are counted and compared on both sides, and every loss was announced.'
	}
];
