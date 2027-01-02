/** What the versions bring, and whether they do so already. The page, and the texts for language models, show it. */
export const VERSIONS = [
	{
		version: '0.5',
		ready: true,
		title: 'Migrations without a stop, there and back',
		text: 'For PostgreSQL. drain reads the schema into short files, and writes down what a change of them means for your rows. Then it makes a backup, puts the new form of the data next to the old one, and keeps both in step while your program runs.',
		commands: ['drain init', 'drain schema derive-steps', 'drain rehearse', 'drain migrate', 'drain finish', 'drain rollback', 'drain diff', 'drain generate', 'drain export'],
		points: [
			'the old and the new release of your program work at the same time',
			'the whole takes as long as the data needs, but writes only wait for short pieces, and you set the limit: five seconds if you say nothing',
			'a way back, also weeks later; with down in the step, it keeps what was written since',
			'columns and tables are only dropped if a person has allowed each one in the step',
			'rehearse tries all of it with the newest backup in a test database, and compares every table',
			'a schema in files for people and Git: drain asks only what nobody but you can know',
			'models for Drizzle, Prisma, SQLAlchemy, GORM and sqlx, from the files or straight from a database',
			'.drain archives: smaller than compressed dumps, and one table or column comes back without reading the rest',
			'no tables of drain in your database'
		],
		done: 'Under constant load, no write waits longer than the limit that was set, and with down, every row survives the way there and back. Every type of PostgreSQL comes back bit by bit from an archive.'
	},
	{
		version: '0.6',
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
		version: '0.7',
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
