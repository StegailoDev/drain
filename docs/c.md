# C library

Releases include a C library for Linux: `drain.h`, a shared library and a static one. To
build it yourself, also on Windows and macOS:

```sh
cargo build --profile release-ffi -p drain-ffi
```

This profile matters: it keeps an internal failure from taking down your program.

```c
#include "drain.h"
#include <stdio.h>

int main(void)
{
    drain *job = drain_new();
    const char *result = NULL;

    int status = drain_set(job, "from", "postgres://app@db/shop");
    if (status == DRAIN_OK)
        status = drain_set(job, "to", "s3://backups/shop");
    if (status == DRAIN_OK)
        status = drain_set(job, "keep", "7");
    if (status == DRAIN_OK)
        status = drain_run(job, "backup", &result);

    if (status == DRAIN_ERROR)
        fprintf(stderr, "drain: %s\n", drain_last_error());
    else
        printf("%s\n", result);

    drain_free(job);
    return status;
}
```

* `drain_set` takes the names of the [options](cli.md), and `drain_read` a whole
  [file](cli.md#files-with-options) of them.
* `drain_run` does what the command of the same name does, and returns when it is done. The
  result is the [JSON](automation.md#json) of the command.
* `"init"`, `"diff"`, `"generate"` and `"derive-steps"` work with [schemas](schemas.md). That two of them are not the
  same is no error: look at `same`, `changed` or `questions` in the result.
* `"migrate"`, `"finish"` and `"rollback"` run [migrations](migrations.md) in the database `from`, with backups at the
  place `to`. `"rehearse"` tries them with the archive `from` in the test database `to`; `same` in the result says
  whether everything came back.
* `"export"` writes an [archive](cli.md#out-of-an-archive) as SQL into the file `out`.
* `drain_cancel` stops it from another thread.
* `drain_last_error_code()` returns a [name](automation.md#errors) such as `"conflict"` for
  programs, and `drain_last_error_hint()` what may help, or `NULL`.

The [header](https://github.com/StegailoDev/drain/blob/master/crates/ffi/include/drain.h)
documents every function, and
[`backup.c`](https://github.com/StegailoDev/drain/blob/master/crates/ffi/examples/backup.c)
shows events and progress.

## Linking

| platform | shared | static |
|---|---|---|
| Linux | `cc app.c -ldrain_c` | `cc app.c libdrain_c.a -lpthread -ldl -lm` |

## Other languages

Anything that can call C can use the shared library. Python, for example:

```python
import ctypes, json

lib = ctypes.CDLL("libdrain_c.so")
lib.drain_new.restype = ctypes.c_void_p
lib.drain_last_error.restype = ctypes.c_char_p

job = ctypes.c_void_p(lib.drain_new())
lib.drain_read(job, b"from shop.db\nto /srv/backups\nincremental\n")
result = ctypes.c_char_p()
if lib.drain_run(job, b"backup", ctypes.byref(result)) == 1:
    print(lib.drain_last_error().decode())
else:
    print(json.loads(result.value)["run"]["id"])
lib.drain_free(job)
```
