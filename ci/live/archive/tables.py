"""tables.py ARCHIVE SUMS SQL: writes the sum of each table as read.py finds it in the archive,
and the SQL that lets a server make the same sums of what it has."""
import hashlib
import io
import sys

import read


def quote(name):
    return '"' + name.replace('"', '""') + '"'


with open(sys.argv[1], "rb") as file, open(sys.argv[2], "w") as sums, open(sys.argv[3], "w", encoding="utf-8") as sql:
    types, tables, begin, _ = read.open_archive(file)
    sql.write("SET search_path = '';\nSET bytea_output = 'hex';\nSET extra_float_digits = 3;\nSET datestyle = 'ISO, YMD';\n"
              "SET intervalstyle = 'postgres';\nSET timezone = 'UTC';\nSET lc_monetary = 'C';\n")
    for table in tables:
        if table["kind"] == 2:  # Large objects are no table that could be asked for.
            continue
        out = io.BytesIO()
        read.copy(file, types, tables, begin, (table["schema"], table["name"]), out)
        name = f'{quote(table["schema"])}.{quote(table["name"])}'
        print(ascii(name), hashlib.sha256(out.getvalue()).hexdigest(), file=sums)
        columns = [quote(name) + ("::text" if types[place][3] == 9 else "") for name, place, _ in table["columns"]]
        sql.write(f"\\copy (SELECT {', '.join(columns)} FROM ONLY {name}) TO PROGRAM 'sha256sum' (FORMAT binary)\n")
