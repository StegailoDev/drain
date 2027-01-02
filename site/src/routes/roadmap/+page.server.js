import { highlight } from '#lib/highlight.server.js';
import { VERSIONS } from '#lib/roadmap.js';

const CODE = {
	schema: [
		'diff',
		` table users {
   id           bigint       identity primary key
-  email        text?        unique
+  user_emails  text[]       was email
   plan         plan         = 'free'
-  phone        text?
   created_at   timestamptz  = now()
 }`
	],
	plan: [
		'ini',
		`migration 0001 emails
before 7c1e90ab
after  b04a5f2d

change users.email to user_emails text[]
  up    case when email is null then '{}'
             else array[email] end
  down  user_emails[1]

# email was unique. In an array, nothing keeps
# single addresses unique. Is that what you want?

# 12,408 rows have a phone. Remove the # to allow it:
# drop users.phone`
	],
	files: [
		'text',
		`schema.drn                    what the database should be
migrations/0001-emails.drn    there and back, reviewed like code

s3://backups/shop/
  backup-0001.drain           made just before migration 0001
    schema.drn                names, types, keys, indexes
    data.drn                  nothing but values`
	],
	ci: [
		'sh',
		`# For every pull request: there and back, on a copy
drain rehearse s3://backups/shop postgres://ci@localhost/test

# After the merge: backup, migration, comparison
drain migrate env:DATABASE_URL s3://backups/shop

# If you have changed your mind
drain rollback env:DATABASE_URL s3://backups/shop`
	]
};

const FAQ = [
	[
		'Can I use any of this today?',
		'No. This page is a plan. Today drain makes, checks and restores backups. Names of commands and files may still change, and there are no dates.'
	],
	[
		'Will drain become an ORM?',
		'No. It has no queries and no objects for your program. It writes code for the ORM or client that you use, and it does not hide the types of your database behind its own.'
	],
	[
		'Can every migration be rolled back?',
		'To the state before it, yes, as long as the archive exists. To keep what was written since then as well, every change needs an expression for the way back. If the old schema has no room for a value, such as a second address, drain counts these rows and asks you to decide before it starts.'
	],
	[
		'Is the switch to a clone free of downtime?',
		'Not entirely. Writes wait while the last changes arrive and the databases change their names. The goal is seconds. If you need none at all, expand and contract in several releases of your program is still the way.'
	],
	[
		'Do I have to use the new archive?',
		'No. Backups as ordinary dumps of pg_dump, mysqldump and mongodump stay, and stay the default. The archive will be there for those who want small files, single tables or another database.'
	],
	[
		'How is this different from Atlas, Alembic or Prisma Migrate?',
		'They change the schema and leave the backup to you. drain begins with the backup: the same file that describes the schema describes the data in the archive, so a migration can bring old values back. It also keeps no table with a history in your database.'
	]
];

export const load = () => ({
	versions: VERSIONS,
	faq: FAQ,
	code: Object.fromEntries(Object.entries(CODE).map(([name, [lang, text]]) => [name, highlight(text, lang)]))
});
