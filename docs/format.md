# The archive format

A `.drain` file holds a PostgreSQL database: its schema as text, and all rows, column by column.
`drain backup … --format drain` writes it. This page describes version 1 of it, exactly enough to write a
reader without drain. The format is open: use it for whatever you like.

You need none of this to get at your data. [`drain export`](cli.md#out-of-an-archive) makes plain SQL of an
archive.

## The file

It is an ordinary ZIP with two entries, in this order, so `unzip` can take it apart:

| | |
|---|---|
| `schema.drn` | the schema as [text](schemas.md#the-file), in UTF-8. Deflated |
| `data.drn` | all rows, and an index of them. Stored: it is compressed by itself |

A backup made with `--encrypt-to` or `--password` is this same ZIP inside an [age](https://age-encryption.org/v1)
file.

The ZIP is the same each time but for a few numbers. `data.drn` begins 98 bytes after the beginning of the
file plus the stored size of `schema.drn`, and ends 260 bytes before the end of the file. Its size is in the 8 bytes at 252 bytes
before the end of the file, lowest byte first. So a reader that wants to know little of ZIP needs only the
last 260 bytes to find it. The deflated bytes of `schema.drn` begin at byte 40. The headers of `data.drn` always have the fields of ZIP64. The time of both entries is always 1980-01-01.

Everything about the rows is in `data.drn`. Nothing in it needs the text of the schema.

## Numbers and texts

All of this page uses these:

* **u32, u64**: 4 or 8 bytes, the lowest first. PostgreSQL's own values have the highest first; where this
  page means that, it says so.
* **var**: an unsigned number of up to 64 bits. Seven bits in each byte, the lowest first; the highest bit of a
  byte is set if another one follows. drain writes no more bytes than needed.
* **zigzag**: a signed number of 64 bits as a var: 0, -1, 1, -2, 2 … are stored as 0, 1, 2, 3, 4 …
* **string**: its length in bytes as a var, then the bytes. Names are UTF-8, whatever the database uses.
* **list of X**: how many as a var, then each X.
* **flag**: a byte, 0 for no and 1 for yes.
* **sum**: the first 8 bytes of the SHA-256.

Numbers are added and multiplied in 64 bits, and what does not fit is cut off: what is left is taken as a signed number. The same holds if a
number is put into fewer bytes: the lowest ones stay. Places in lists count from 0.

## data.drn

| | |
|---|---|
| header | the 8 bytes `89 44 52 4E 0D 0A 1A 0A`, then the version of the format as u32: 1 |
| blocks | one behind the other, with nothing between them |
| index | compressed with zstd |
| footer | the last 48 bytes |

The footer:

| bytes | |
|---|---|
| 0–7 | where the index begins, counted from the beginning of `data.drn`, u64 |
| 8–15 | bytes that the index has in the file, u64 |
| 16–23 | bytes that it has when it is unpacked, u64 |
| 24–31 | sum of the index as it is in the file |
| 32–39 | sum of the bytes 0–31 |
| 40–43 | `DRNE` |
| 44–47 | the version again, u32 |

If both sizes of the index are the same, it is not compressed. Otherwise it is a single frame of zstd. The same is true of every block.

A reader begins with the footer, reads the index, and then fetches the blocks that it wants. It should refuse
a version that it does not know.

## The index

| | |
|---|---|
| string | the program that wrote it: `drain 0.5.0` |
| string | the version of the PostgreSQL server: `18.1` |
| string | the encoding of texts in the blocks, as PostgreSQL calls it: `UTF8` |
| string | the fingerprint of the schema, as `drain diff` shows it. It is there to compare archives with each other; a reader does not need it |
| 8 bytes | sum of `schema.drn` as it is stored in the ZIP, that is, deflated |
| list of types | see below |
| list of tables | see below |
| list of sequences | each: schema and name as strings, the last value as zigzag, and a flag: whether the next value comes after it (`is_called`) |
| list of views | schema and name of each materialized view that has to be filled, in an order in which that works |
| list of strings | what the database had and the archive has not, in words |

A **type**:

| | |
|---|---|
| var | its OID in the database that the archive is of |
| string, string | schema and name: `pg_catalog`, `int4` |
| byte | its kind, see [Values](#values) |
| … | what this kind needs |

A type can only refer to types before it in the list, by their place, where the first one is 0.

A **table**:

| | |
|---|---|
| byte | 0: an ordinary table. 1: a table of an extension, which makes it itself, with rows that `pg_extension_config_dump` has marked. 2: the [large objects](#large-objects) |
| string, string | schema and name |
| flag | whether two more strings follow: schema and name of the table that rows have to go through when they are loaded. This is so for hash partitions, as a row can belong into another one on another computer |
| list of columns | each: the name, the place of its type in the list of types as a var, and the type as it was declared: `numeric(12,2)` |
| list of groups | see below |

Partitions are tables of their own, and have their own rows. So have tables that inherit from others.
Generated columns are not there: PostgreSQL computes them.

A **group** has some of the rows, up to 1,048,576 of them, in all columns:

| | |
|---|---|
| var | where its first block begins, counted from the beginning of `data.drn` |
| var | how many rows it has, at least 1 |
| blocks | one for each column of the table, in their order |

Each **block** is one column of one group:

| | |
|---|---|
| var | bytes that it has in the file |
| var | bytes that it has when it is unpacked |
| var | bytes that its values have as fields of a binary `COPY`: 4 for each row, and the values |
| 8 bytes | sum of the block as it is in the file |

The blocks of a group lie behind each other. The first value of each column of a group belongs to the
same row, and so on. A table can have no columns and yet rows: then its groups have a number of rows, but no blocks. The groups of a table are in the order of its rows.

The blocks of all groups fill everything between the header and the index, without gaps and without
overlapping, in any order. The third size is never above 32 MiB, unless the group has a single row, and then it is not above 1 GiB and
1 MiB. The second is at most 2 × the third + 1024. Check this before you take memory for them, and do not believe the
sizes of the index either, but unpack it piece by piece. Inside of a block, a few bytes can claim any number of values. As each value, also one in an array, takes
at least 4 bytes of the third size, and no value can be larger than it, stop if there is more.

## Blocks

Compare the sum, and unpack the block with zstd if the two sizes differ. It is a single frame. Then there is a
**column** of as many values as the group has rows:

| first byte | |
|---|---|
| 0 | all values are there |
| 1 | all are missing (`NULL`). Nothing follows |
| 2 | some can be missing. [Bits](#bits) follow, one for each row: 1 if it is missing |

Then come the values that are there, in the form of their type. A column of no values at all has no bytes, not even
the first one. That can happen inside of other values. At the end of the block, nothing may be left over.

## Values

What comes out is PostgreSQL's binary form of the value, the one of `COPY … (FORMAT binary)`, bit by
bit, except for kind 9, which is text. In it, the highest byte of a number comes first.

In this table, *n* is how many values there are, and *ints*, *fixed* and *strings* are the
[streams](#streams) below. If *n* is 0, nothing follows, whatever the kind.

| kind | | what the index has | what the block has |
|---|---|---|---|
| 0 | boolean | | bits: 1 for true |
| 1 | whole number | a byte: how many bytes, 1, 2, 4 or 8 | ints. The value is the number, signed, in so many bytes |
| 2 | float | a byte: 4 or 8 | fixed, of this width |
| 3 | fixed size | a byte: how many bytes, 1 to 255 | fixed, of this width |
| 4 | bytes | | strings: the values |
| 5 | numeric | | see below |
| 6 | interval | | ints: months. Ints: days. Ints: microseconds. The value is the microseconds in 8 bytes, the days in 4, the months in 4 |
| 7 | time with time zone | | ints: microseconds. Ints: the zone in seconds. The value is the first in 8 bytes, the second in 4. As in PostgreSQL, zones east of Greenwich are below zero |
| 8 | enum | | strings: the words |
| 9 | as text | | strings: PostgreSQL's text form of the values |
| 10 | array | a var: the type of the elements | see below |
| 11 | domain | a var: the type under it | as that type |
| 12 | range | a var: the type of the bounds | see below |
| 13 | multirange | a var: the type of the ranges, which is of kind 12 | ints: how many ranges each value has. Then all the ranges, as the values of kind 12, without the first byte of a column |
| 14 | composite | a list of fields: the name as a string, and the type as a var | a column for each field, each of *n* values |

Dates, times, `money` and `oid` are whole numbers, as PostgreSQL has them: a `timestamp` is the microseconds since
2000-01-01. Those that have no sign in PostgreSQL, such as `oid`, `xid8` and `pg_lsn`, are
the signed number with the same bytes.

Kind 9 is the only one that does not end in the binary form. drain uses it where the binary form means nothing in
another database, as with `regclass`, or where it does not know that form, as with many types of extensions. The index says it for each type. Such a
type appears in the list of types with this kind, and the value is what the output function of the type writes, as in `COPY` as text but without its escapes, with these settings: `extra_float_digits = 3`,
`datestyle = 'ISO, YMD'`, `intervalstyle = 'postgres'`, `timezone = 'UTC'`, `lc_monetary = 'C'`, `bytea_output = 'hex'`. An array,
domain, range or composite of such a type is of kind 9 itself. In the third size of a block, these texts count like other values. To load such a column, use
`COPY` as text, or convert the text in SQL.

**Numeric** begins with a byte. If it is 0, strings follow: the values in the binary form. If it is 1, two
streams of ints follow: the scales, 0 to 1000, and the numbers. The value is number / 10^scale, shown with so many digits
behind the point. In the binary form, it has four numbers of 2 bytes: how many groups of four digits there are, the
weight of the first group, the sign (`0x4000` if it is below zero, or else 0), and the scale; then the groups, 2 bytes each. Groups are
counted from the point, and those that are 0 at either end are left out. Zero has no groups and the weight 0. The weight is signed: that of 0.0001 is -1. `NaN` and the infinities are never in
the second form.

**Array** has four streams of ints, and a column:

1. how many dimensions each array has, 0 to 6
2. the flags of each array: 1 if PostgreSQL keeps a list of missing elements for it, or else 0. That can be so without
   any being missing
3. the sizes of all dimensions of all arrays, one behind the other
4. their lower bounds, in the same order
5. a column of all elements of all arrays. An array has as many as its sizes multiplied, or none
   without dimensions

The binary form: dimensions, flags, and the OID of the type of the elements, 4 bytes each; then size and lower bound of each
dimension, 4 bytes each; then the elements as fields.

A **field** is the length in 4 bytes and then the value, or the length -1 if it is missing.

**Range** has ints, the flags of each range, and two columns: the lower bounds of the ranges that have
one, and the upper bounds of those that have one. A range has no lower bound if one of the bits `0x29` is set in its
flags, and no upper bound if one of `0x51` is. The bits are those of PostgreSQL: `01` empty, `02` and `04` the lower and the upper bound belong to it, `08` and `10` it has
no lower or upper bound. The binary form is the flags in one byte, then the bounds that are there as fields.

A **multirange** is, in binary form, the number of ranges in 4 bytes, then each range as a field. A **composite**
is the number of its fields in 4 bytes, then for each one the OID of its type in 4 bytes, and the field.

The OIDs in arrays and composites are those of the type in the index, also if that is a domain. They belong to the old database. To load the binary form into
another one, put the OIDs there in their place.

## Streams

Each begins with a byte for its form. A stream of no values has no bytes, not even this one.

### Ints

*n* signed numbers of 64 bits:

| form | |
|---|---|
| 0 | a zigzag: all numbers are this one |
| 1 | `low` as zigzag, `step` as var, a byte `width` from 0 to 8, and *n* numbers of `width` bytes, the lowest byte first. Each stands for `low + step × number`. With the width 0, all are `low` |
| 2 | as 1, but first the lowest byte of all numbers, then the next byte of all, and so on |
| 3 | the first number as zigzag, then ints of *n* - 1: what has to be added to each number to get the next one |
| 4 | `count` as var, then ints of `count`: the different numbers; then ints of *n*: the place of each in them, from 0 |
| 5 | `low` as zigzag, `step` as var, a byte `bits`: 1, 2 or 4. Then *n* numbers of so many bits, the first one in the lowest bits of the first byte. Bits that are left over in the last byte are 0. Each stands for `low + step × number` |

The forms 3 and 4 have other ints in them, which begin with their own form. There are at most four
more inside of the outermost one.

### Fixed

*n* values of `width` bytes each:

| form | |
|---|---|
| 0 | the values |
| 1 | first the first byte of all values, then the second byte of all, and so on |
| 2 | `count` as var, `count` values, and ints of *n*: the place of each in them, from 0 |
| 3 | only for 4 and 8 bytes: a byte `digits` from 0 to 9, and ints of *n*. Each value is the int as a double, divided by 10^`digits`, as a double; for 4 bytes, it is then rounded to a float. The highest byte comes first |

### Strings

*n* strings of any length. There is no form 1:

| form | |
|---|---|
| 0 | ints of *n*: the lengths. Then the bytes of all strings, one behind the other |
| 2 | `count` as var; then `count` strings in form 0, with the byte 0 before them; then ints of *n*: the place of each in them, from 0 |

### Bits

These have no byte for a form. Eight in each byte, the first one in the lowest bit. What is left over in the last
byte is 0.

## Large objects

They are a table of the kind 2 with the name `pg_catalog.pg_largeobject` and three columns: `object`, the OID; `piece`, its number,
from 0; and `data`, up to 256 KiB (262,144 bytes) of it. All pieces but the last one of an object are full. An empty object has one
empty piece. The pieces of an object follow each other in order.

## What may change

Later versions of drain read all older versions of the format. New forms or kinds get a new version, so that an older
reader does not take them for something else. The text in `schema.drn` has a version of its own, in its first line.

An archive is no safer than where it comes from. The sums find damage, but nobody has signed it, and a schema can have functions
in it that run in your database. Restore only what you trust.
