import { highlight } from '#lib/highlight.server.js';
import { VERSIONS } from '#lib/roadmap.js';

const CODE = {
	schema: [
		'yaml',
		`drn 2

orders
  id: int key auto
  user: -> users
  state: new | paid = new
  total: decimal(12, 2, >= 0)
  tags: [str]
  created: time = now
  index: user, created

users
  id: int key auto
  email: str? unique
  phone: str?
  plan: free | pro | team = free
  created: time = now`
	],
	change: [
		'diff',
		` users
   id: int key auto
-  email: str? unique
-  phone: str?
+  user_emails: [str]
   plan: free | pro | team = free
   created: time = now`
	],
	questions: [
		'yaml',
		`step emails
from 2a4f9e0211b3
to 20ee73786588

table users
  user_emails: ? which value do the rows get
    that are there already? user_emails: up …
  email: ? all of its values go.
    If that is right: email: drop
  phone: ? all of its values go.
    If that is right: phone: drop`
	],
	step: [
		'yaml',
		`table users
  user_emails: up CASE WHEN email IS NULL
    THEN '{}' ELSE ARRAY[email] END
  email: down user_emails[1]
  email: drop
  # Nobody has called for years.
  phone: drop`
	],
	sql: [
		'yaml',
		`step one-name
from 51c07be2a94d
to e0973fd1ab26

table users
  name: in run

run:
  UPDATE users
     SET name = concat_ws(' ', first, last)
   WHERE name IS NULL;`
	],
	program: [
		'yaml',
		`table photos
  blurhash: up run ./blurhash.py`
	],
	files: [
		'text',
		`schema.drn              what the schema is now
steps/0001-emails.drn   what becomes of the rows

s3://backups/shop/
  backup-0001.drain     made before step 0001
    schema.drn          names, types, keys, indexes
    data.drn            nothing but values`
	],
	ci: [
		'sh',
		`# For every pull request: is there a step for each change?
drain schema derive-steps --check

# Try it on a copy, and compare
drain rehearse s3://backups/shop env:TEST_URL

# After the merge: backup, then old and new side by side
drain migrate env:DATABASE_URL s3://backups/shop

# Your new release works: the old column goes
drain finish env:DATABASE_URL s3://backups/shop

# Or it does not: back to the old form
drain rollback env:DATABASE_URL s3://backups/shop`
	]
};

const FAQ = [
	[
		'Can I use any of this today?',
		'A part of it. Up to 0.4 it is there: schemas, code for your ORM, archives, and steps that drain writes. Running the steps comes with 0.5. That and all after it is a plan, without dates, and names may still change.'
	],
	[
		'Can every migration be rolled back?',
		'Yes. A step only needs up, such as user_emails: up ARRAY[email], and often not even that. Without more, a rollback gives every old row the value it had, and rows that came since get an empty one, or the default of the column. If you also write down, such as email: down user_emails[1], they get their value from the new column, and nothing that was written since is lost. What the old column has no room for, such as a second address, is stored in an archive before drain goes back.'
	],
	[
		'How long does a migration take?',
		'As long as the data needs. To copy 5 TB at 200 MB per second takes 7 hours, and indexes come on top. Your program works meanwhile.'
	],
	[
		'And how long does my program have to wait?',
		'Only while drain adds or drops a column, or switches to a clone. These steps do not grow with the data. The goal is under five seconds for each, and you set the limit: if a step takes longer, it is undone, your program goes on, and drain tries again. We will publish measured times with the version.'
	],
	[
		'What if a change needs more than one line?',
		'Then a step has a place for SQL of any length, for the way there and for the way back. From 0.6 on, when drain copies into a second database, it can also be a program in any language that gets rows and returns rows.'
	],
	[
		'Will drain become an ORM?',
		'No. It has no queries and no objects for your program. It writes code for the ORM or client that you use.'
	],
	[
		'How is this different from Atlas, Alembic or Prisma Migrate?',
		'They change the schema and leave backup, old rows and the pause to you. drain begins with the backup, moves the rows while your program runs, and has a way back from the first day. It also keeps no table with a history in your database.'
	]
];

export const load = () => ({
	versions: VERSIONS,
	faq: FAQ,
	code: Object.fromEntries(Object.entries(CODE).map(([name, [lang, text]]) => [name, highlight(text, lang)]))
});
