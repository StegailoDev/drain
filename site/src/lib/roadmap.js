/** What the next versions shall bring. The page, and the texts for language models, show it. */
export const VERSIONS = [
	{
		version: '0.2',
		title: 'A schema that drain can read',
		text: 'drain reads the schema of a PostgreSQL database and writes it into a file, schema.drn, that people can read and change. The same knowledge becomes code for your program.',
		commands: ['drain init', 'drain diff', 'drain generate'],
		points: [
			'init writes schema.drn from a database that exists, so nobody starts from an empty file',
			'diff compares two of anything: a file, a database, later also an archive',
			'generate writes models for Drizzle, Prisma, SQLAlchemy, GORM and sqlx, from the file or straight from a database URL',
			'what drain does not understand stays in the file as SQL, and drain says so'
		],
		done: 'A database made from the generated code has the same schema as the original.'
	},
	{
		version: '0.3',
		title: 'The .drain archive',
		text: 'A new format of backups next to those that exist: the schema once, and the data as binary columns without any names between them.',
		commands: ['drain backup --format drain', 'drain export'],
		points: [
			'one table, or some columns of it, can be restored without reading the rest of the archive',
			'checksums for every block, and the number of rows for every table',
			'export turns an archive into plain SQL, and the format is described in public',
			'incremental backups work with it, as with all other formats'
		],
		done: 'Every type of PostgreSQL comes back bit by bit, and archives are smaller than compressed dumps of the same data.'
	},
	{
		version: '0.4',
		title: 'Migrations with a way back',
		text: 'Change schema.drn, and drain plans the migration, tries it on a copy, makes a backup, runs it in one transaction, and compares the result with the file before it commits.',
		commands: ['drain plan', 'drain rehearse', 'drain migrate', 'drain rollback'],
		points: [
			'the way back is planned and tried together with the migration, not after it has failed',
			'columns and tables are only dropped if a person has allowed each one in the plan',
			'no tables of drain in your database',
			'made for CI: exit codes, JSON, and no questions'
		],
		done: 'In tests that stop drain at every step, the database is always in the old or in the new state, never between them.'
	},
	{
		version: '0.5',
		title: 'Large databases, short pauses',
		text: 'For terabytes, drain fills a second database that has the new schema already, while the old one is in use. Then it switches, and the old one keeps following for as long as you want a way back.',
		commands: ['drain migrate --clone', 'drain rollback', 'drain finish'],
		points: [
			'every row goes through the same expressions as in a small migration',
			'an interrupted copy goes on where it stopped',
			'both databases are compared before the switch',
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
