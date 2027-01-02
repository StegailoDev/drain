"""Reads a .drain archive of a PostgreSQL database. Written from docs/format.md alone.

    read.py ARCHIVE                 the tables in it, one JSON object per line
    read.py ARCHIVE SCHEMA TABLE    one table as a binary COPY file, to stdout
    read.py ARCHIVE --check         read everything and compare all sums and sizes

Needs Python 3.14 or later and nothing else.
"""
import hashlib
import json
import math
import struct
import sys
import zipfile
from compression import zstd
from itertools import accumulate, islice

HEADER = b"\x89DRN\r\n\x1a\n" + struct.pack("<I", 1)
MIB = 1 << 20


def need(ok, what):
    if not ok:
        sys.exit(f"error: {what}")


def checksum(data):
    return hashlib.sha256(data).digest()[:8]


def signed(number):
    """What is left of a number in 64 bits, with a sign."""
    return (number + (1 << 63)) % (1 << 64) - (1 << 63)


class Reader:
    """Takes bytes from the front. `room` is how many bytes the values in them may have."""

    def __init__(self, data, room=0):
        self.data, self.at, self.room = data, 0, room

    def take(self, size):
        need(0 <= size <= len(self.data) - self.at, "the data ends too early")
        self.at += size
        return self.data[self.at - size:self.at]

    def byte(self, limit=256):
        value = self.take(1)[0]
        need(value < limit, f"a byte is {value} and not below {limit}")
        return value

    def var(self):
        value = 0
        for shift in range(0, 70, 7):
            byte = self.byte()
            value |= (byte & 127) << shift
            if byte < 128:
                break
        need(byte < 128 and value < 1 << 64, "a number has more than 64 bits")
        return value

    def zigzag(self):
        value = self.var()
        return value >> 1 ^ -(value & 1)

    def string(self):
        return self.take(self.var()).decode()

    def list(self, item):
        return [item() for _ in range(self.var())]

    def end(self):
        need(self.at == len(self.data), "something is left over")


# Streams

def bits(r, n, width=1):
    """n numbers of 1, 2 or 4 bits, the first one in the lowest bits."""
    data = r.take((n * width + 7) // 8)
    numbers = [byte >> shift & (1 << width) - 1 for byte in data for shift in range(0, 8, width)]
    need(not any(numbers[n:]), "bits that are left over are not 0")
    return numbers[:n]


def cells(r, n, width, planes):
    """n pieces of `width` bytes: one behind the other, or first the first byte of all of them."""
    data = r.take(n * width)
    return [data[i::n] for i in range(n)] if planes else [data[i * width:(i + 1) * width] for i in range(n)]


def pick(values, places):
    need(0 <= min(places) and max(places) < len(values), "a place is not in the list of values")
    return [values[place] for place in places]


def ints(r, n, depth=1):
    if n == 0:
        return []
    need(depth <= 5, "ints are too deep inside of each other")
    form = r.byte(6)
    if form == 0:
        return [r.zigzag()] * n
    if form == 3:
        first = r.zigzag()
        return list(accumulate(ints(r, n - 1, depth + 1), lambda a, b: signed(a + b), initial=first))
    if form == 4:
        different = ints(r, r.var(), depth + 1)
        return pick(different, ints(r, n, depth + 1))
    low, step, width = r.zigzag(), r.var(), r.byte(9)
    if form == 5:
        need(width in (1, 2, 4), "a wrong number of bits")
        numbers = bits(r, n, width)
    elif width == 0:
        return [low] * n
    else:
        numbers = [int.from_bytes(cell, "little") for cell in cells(r, n, width, form == 2)]
    return [signed(low + step * number) for number in numbers]


def fixed(r, n, width):
    form = r.byte(4)
    if form < 2:
        return cells(r, n, width, form == 1)
    if form == 2:
        different = cells(r, r.var(), width, False)
        return pick(different, ints(r, n))
    need(width in (4, 8), "numbers with a point have 4 or 8 bytes")
    power = 10.0 ** r.byte(10)
    return [struct.pack(">f" if width == 4 else ">d", number / power) for number in map(float, ints(r, n))]


def strings(r, n):
    form = r.byte(3)
    if form == 0:
        return [r.take(length) for length in ints(r, n)]
    need(form == 2, "strings have no form 1")
    count = r.var()
    need(r.byte() == 0, "the different strings are not in form 0")
    different = [r.take(length) for length in ints(r, count)]
    return pick(different, ints(r, n))


# Values. A type is (OID, schema, name, kind, what this kind needs)

def field(value):
    return b"\xff\xff\xff\xff" if value is None else struct.pack(">i", len(value)) + value


def numeric(scale, number):
    need(0 <= scale <= 1000, "a wrong scale")
    behind = (scale + 3) // 4  # groups behind the point
    digits = str(abs(number)) + "0" * (behind * 4 - scale)
    digits = "0" * (-len(digits) % 4) + digits
    groups = [int(digits[i:i + 4]) for i in range(0, len(digits), 4)]
    weight = len(groups) - behind - 1
    while groups and groups[0] == 0:
        del groups[0]
        weight -= 1
    while groups and groups[-1] == 0:
        del groups[-1]
    return struct.pack(f">HhHH{len(groups)}H", len(groups), weight if groups else 0,
                       0x4000 if number < 0 else 0, scale, *groups)


def arrays(r, n, types, element):
    dimensions, flags = ints(r, n), ints(r, n)
    need(0 <= min(dimensions) and max(dimensions) <= 6, "a wrong number of dimensions")
    sizes, lower = ints(r, sum(dimensions)), ints(r, sum(dimensions))
    need(min(sizes, default=0) >= 0, "a size is below 0")
    bounds = iter(zip(sizes, lower))
    shapes = [list(islice(bounds, count)) for count in dimensions]
    counts = [math.prod(size for size, _ in shape) if shape else 0 for shape in shapes]
    elements = map(field, column(r, sum(counts), types, element))
    for shape, flag, count in zip(shapes, flags, counts):
        yield (struct.pack(">iiI", len(shape), flag, types[element][0])
               + b"".join(struct.pack(">ii", *bound) for bound in shape) + b"".join(islice(elements, count)))


def ranges(r, n, types, bound):
    flags = ints(r, n)
    lower = map(field, column(r, sum(not flag & 0x29 for flag in flags), types, bound))
    upper = map(field, column(r, sum(not flag & 0x51 for flag in flags), types, bound))
    for flag in flags:
        yield flag.to_bytes() + (b"" if flag & 0x29 else next(lower)) + (b"" if flag & 0x51 else next(upper))


def multiranges(r, n, types, part):
    counts = ints(r, n)
    need(min(counts) >= 0, "a number of ranges is below 0")
    parts = map(field, values(r, sum(counts), types, part))
    for count in counts:
        yield struct.pack(">i", count) + b"".join(islice(parts, count))


def composites(r, n, types, parts):
    columns = [[struct.pack(">I", types[part][0]) + field(value) for value in column(r, n, types, part)]
               for _, part in parts]
    for i in range(n):
        yield struct.pack(">i", len(parts)) + b"".join(each[i] for each in columns)


def values(r, n, types, place):
    """n values that are there, in PostgreSQL's binary form."""
    need(n * 4 <= r.room, "more values than the sizes allow")  # each one is a field, of 4 bytes at least
    if n == 0:
        return []
    kind, more = types[place][3:]
    if kind == 0:
        return [bit.to_bytes() for bit in bits(r, n)]
    if kind == 1:
        return [number.to_bytes(more, signed=True) for number in ints(r, n)]
    if kind in (2, 3):
        return fixed(r, n, more)
    if kind in (4, 8, 9):
        return strings(r, n)
    if kind == 5:
        return strings(r, n) if r.byte(2) == 0 else list(map(numeric, ints(r, n), ints(r, n)))
    if kind == 6:
        months, days, micros = ints(r, n), ints(r, n), ints(r, n)
        return list(map(struct.Struct(">qii").pack, micros, days, months))
    if kind == 7:
        return list(map(struct.Struct(">qi").pack, ints(r, n), ints(r, n)))
    if kind == 11:
        return values(r, n, types, more)
    return list({10: arrays, 12: ranges, 13: multiranges, 14: composites}[kind](r, n, types, more))


def column(r, n, types, place):
    """n values, of which some can be missing: None."""
    need(n * 4 <= r.room, "more values than the sizes allow")
    if n == 0:
        return []
    form = r.byte(3)
    if form == 0:
        return values(r, n, types, place)
    missing = bits(r, n) if form == 2 else [1] * n
    there = iter(values(r, n - sum(missing), types, place))
    return [None if bit else next(there) for bit in missing]


# The file

def unpack(data, size):
    if len(data) == size:
        return data
    frame = zstd.ZstdDecompressor()
    data = frame.decompress(data, size + 1)
    need(frame.eof and not frame.unused_data and len(data) == size, "the size after unpacking is wrong")
    return data


def read_type(r, types):
    oid, schema, name, kind = r.var(), r.string(), r.string(), r.byte(15)
    more, parts = None, []
    if kind in (1, 2, 3):
        more = r.byte()
        need(more in {1: (1, 2, 4, 8), 2: (4, 8), 3: range(1, 256)}[kind], "a wrong width of a type")
    elif kind in (10, 11, 12, 13):
        more = r.var()
        parts = [more]
    elif kind == 14:
        more = r.list(lambda: (r.string(), r.var()))
        parts = [part for _, part in more]
    need(all(part < len(types) for part in parts), "a type refers to one that is not before it")
    need(kind != 13 or types[more][3] == 12, "a multirange is not one of ranges")
    types.append((oid, schema, name, kind, more))


def read_table(r, types):
    table = {"kind": r.byte(3), "schema": r.string(), "name": r.string()}
    if r.byte(2):
        table["through"] = r.string(), r.string()
    table["columns"] = r.list(lambda: (r.string(), r.var(), r.string()))
    need(all(place < len(types) for _, place, _ in table["columns"]), "the type of a column is not there")
    table["groups"] = r.list(lambda: (r.var(), r.var(), [
        (r.var(), r.var(), r.var(), r.take(8)) for _ in table["columns"]]))
    return table


def open_archive(file):
    """The types, the tables, and where in the file data.drn and the index begin."""
    with zipfile.ZipFile(file) as archive:
        entries = archive.infolist()
        need([entry.filename for entry in entries] == ["schema.drn", "data.drn"], "not an archive of drain")
        need(entries[1].compress_type == zipfile.ZIP_STORED, "data.drn is not stored")
        need(archive.testzip() is None, "the ZIP is damaged")
    packed_schema, size = entries[0].compress_size, entries[1].file_size
    begin = packed_schema + 98
    need(file.seek(0, 2) == begin + size + 260, "data.drn is not where it has to be")
    file.seek(begin + size + 8)
    need(file.read(8) == struct.pack("<Q", size), "the size of data.drn is not where it has to be")
    file.seek(begin)
    need(file.read(12) == HEADER, "not an archive of version 1")
    file.seek(begin + size - 48)
    footer = file.read(48)
    at, packed, unpacked, index_sum, footer_sum, mark, version = struct.unpack("<QQQ8s8s4sI", footer)
    need(mark == b"DRNE" and version == 1, "not an archive of version 1")
    need(footer_sum == checksum(footer[:32]), "the sum of the footer is wrong")
    need(at + packed + 48 == size, "the index is not where it has to be")
    file.seek(begin + at)
    data = file.read(packed)
    need(index_sum == checksum(data), "the sum of the index is wrong")

    r, types = Reader(unpack(data, unpacked)), []
    program, server, encoding, fingerprint = r.string(), r.string(), r.string(), r.string()
    schema_sum = r.take(8)
    r.list(lambda: read_type(r, types))
    tables = r.list(lambda: read_table(r, types))
    sequences = r.list(lambda: (r.string(), r.string(), r.zigzag(), r.byte(2)))
    views = r.list(lambda: (r.string(), r.string()))
    left_out = r.list(r.string)
    r.end()
    file.seek(40)  # behind the header of the entry in the ZIP: 30 bytes and the name
    need(schema_sum == checksum(file.read(packed_schema)), "the sum of schema.drn is wrong")
    return types, tables, begin, begin + at


def read_group(file, begin, types, table, group):
    """The columns of a group, each one a list of values."""
    at, rows, blocks = group
    need(1 <= rows <= MIB, "a wrong number of rows")
    file.seek(begin + at)
    columns = []
    for (name, place, _), (packed, unpacked, size, block_sum) in zip(table["columns"], blocks):
        where = f'{table["schema"]}.{table["name"]}, column {name}'
        need(size <= (32 * MIB if rows > 1 else 1025 * MIB) and unpacked <= 2 * size + 1024, f"{where}: too large")
        data = file.read(packed)
        need(checksum(data) == block_sum, f"{where}: the sum is wrong")
        r = Reader(unpack(data, unpacked), size)
        columns.append(column(r, rows, types, place))
        r.end()
        need(sum(4 + len(value or b"") for value in columns[-1]) == size, f"{where}: the size of the values is wrong")
    return columns


def check(file, types, tables, begin, end):
    groups = sorted((group[0], sum(block[0] for block in group[2])) for table in tables for group in table["groups"])
    ends = [len(HEADER)] + [at + size for at, size in groups]
    need([at for at, _ in groups] + [end - begin] == ends, "the blocks do not lie behind each other")
    count = 0
    for table in tables:
        last = None, 0, 0  # of large objects: the object, its next piece, the size of the last one
        for group in table["groups"]:
            columns = read_group(file, begin, types, table, group)
            count += len(columns)
            for number, piece, data in zip(*columns) if table["kind"] == 2 else ():
                follows = number == last[0]
                need(int.from_bytes(piece) == (last[1] if follows else 0) and len(data) <= MIB // 4
                     and (not follows or last[2] == MIB // 4), "a piece of a large object is wrong")
                last = number, int.from_bytes(piece) + 1, len(data)
    print(count, "blocks are fine")


def copy(file, types, tables, begin, name, out):
    found = [table for table in tables if (table["schema"], table["name"]) == name]
    need(found, f"there is no table {'.'.join(name)}")
    out.write(b"PGCOPY\n\xff\r\n\0" + bytes(8))
    for group in found[0]["groups"]:
        columns = read_group(file, begin, types, found[0], group)
        for i in range(group[1]):
            out.write(struct.pack(">h", len(columns)) + b"".join(field(each[i]) for each in columns))
    out.write(b"\xff\xff")


def main():
    need(len(sys.argv) in (2, 4) or sys.argv[2:] == ["--check"], __doc__)
    with open(sys.argv[1], "rb") as file:
        types, tables, begin, end = open_archive(file)
        if len(sys.argv) == 3:
            check(file, types, tables, begin, end)
        elif len(sys.argv) == 4:
            copy(file, types, tables, begin, tuple(sys.argv[2:]), sys.stdout.buffer)
        else:
            for table in tables:
                columns = [[name, *types[place][1:4], declared] for name, place, declared in table["columns"]]
                print(json.dumps({"schema": table["schema"], "name": table["name"], "kind": table["kind"],
                                  "rows": sum(group[1] for group in table["groups"]), "columns": columns},
                                 ensure_ascii=False))


if __name__ == "__main__":
    main()
