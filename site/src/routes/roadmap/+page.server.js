import { highlight } from '#lib/highlight.server.js';
import { VERSIONS } from '#lib/roadmap.js';

const CODE = {
	schema: [
		'yaml',
		`users
  id: int key auto
  email: str? unique
  phone: str?
  plan: free | pro | team = free
  created: time = now

orders
  id: int key auto
  user: -> users
  total: decimal(12, 2)
  tags: [str]
  created: time = now
  index: user, created`
	],
	change: [
		'diff',
		` users
   id: int key auto
-  email: str? unique
-  phone: str?
+  user_emails: [str] was email
+    up:   user_emails = [email] if email else []
+    down: email = user_emails[0]
   plan: free | pro | team = free
   created: time = now`
	],
	plan: [
		'yaml',
		`migration: 0001 emails
schema: 7c1e90ab -> b04a5f2d

users
  email: str? -> user_emails: [str]
    up:   user_emails = [email] if email else []
    down: email = user_emails[0]

  # email was unique. Nothing keeps single
  # addresses in a list unique. Is that right?

  # 12,408 rows have a phone. Its way back is the
  # archive. Remove the # to allow it:
  # drop: phone`
	],
	sql: [
		'yaml',
		`users
  name: str was first, last
    up: sql
      concat_ws(' ', first, last)
    down: sql
      first = split_part(name, ' ', 1),
      last = substring(name from ' (.*)')`
	],
	program: [
		'yaml',
		`photos
  blurhash: str
    up: run ./blurhash.py
    down: nothing`
	],
	files: [
		'text',
		`schema.drn                  what the database should be
migrations/0001-emails.drn  up and down, for review

s3://backups/shop/
  backup-0001.drain         made before migration 0001
    schema.drn              names, types, keys, indexes
    data.drn                nothing but values`
	],
	ci: [
		'sh',
		`# For every pull request: up, down and compare, on a copy
drain rehearse s3://backups/shop env:TEST_URL

# After the merge: backup, then old and new side by side
drain migrate env:DATABASE_URL s3://backups/shop

# Your new release works: the old column goes
drain finish env:DATABASE_URL s3://backups/shop

# Or it is not: back, with all rows written since
drain rollback env:DATABASE_URL s3://backups/shop`
	]
};

const FAQ = [
	[
		'Can I use any of this today?',
		'No. This page is a plan. Today drain makes, checks and restores backups. Names of commands and files may still change, and there are no dates.'
	],
	[
		'Can every migration be rolled back?',
		'Yes, and with the rows that were written since. Every change has two lines: up, such as user_emails = [email], and down, such as email = user_emails[0]. drain does not accept one without the other. What the old schema has no room for, such as a second address, is stored in an archive before drain goes back, and you see beforehand how many rows that are.'
	],
	[
		'How long does my program have to wait?',
		'Five seconds at most, each time drain needs a lock, and you can allow less. It is a limit and not a hope: if PostgreSQL does not give the lock in time, or the step takes longer, it is undone, your program goes on, and drain tries again. Backup, filling and comparing need no stop at all.'
	],
	[
		'What if a change needs more than one line?',
		'Then up and down can be SQL of any length. From 0.5 on, when drain copies into a second database, they can also be a program in any language that gets rows and returns rows.'
	],
	[
		'Will drain become an ORM?',
		'No. It has no queries and no objects for your program. It writes code for the ORM or client that you use.'
	],
	[
		'How is this different from Atlas, Alembic or Prisma Migrate?',
		'They change the schema and leave backup, old rows and the pause to you. drain begins with the backup, moves the rows while your program runs, and knows from the first day how they come back. It also keeps no table with a history in your database.'
	]
];

export const load = () => ({
	versions: VERSIONS,
	faq: FAQ,
	code: Object.fromEntries(Object.entries(CODE).map(([name, [lang, text]]) => [name, highlight(text, lang)]))
});
