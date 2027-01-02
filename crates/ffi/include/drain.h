/*
 * drain: backups of PostgreSQL, MySQL, MariaDB, MongoDB, SQLite, Redis and
 * Valkey to a directory, another computer or S3.
 *
 * All strings are UTF-8 and NUL-terminated. Functions may be called from any
 * thread, but only drain_cancel() while another thread uses the same drain.
 */
#ifndef DRAIN_H
#define DRAIN_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Return values. */
#define DRAIN_OK 0
#define DRAIN_ERROR 1    /* failed, see drain_last_error() */
#define DRAIN_PARTIAL 23 /* made a backup, but not at all places */

/* Kinds of events. */
#define DRAIN_EVENT_WARNING 0
#define DRAIN_EVENT_INFO 1

/* Settings of a job. */
typedef struct drain drain;

/*
 * Callbacks run on drain's own threads, and only while drain_run() runs.
 * Strings passed to them are valid during the call. They must return normally:
 * no longjmp and no C++ exceptions.
 */
typedef void (*drain_event_fn)(void *user, int kind, const char *text);
/* `bytes` is what the database has sent so far. */
typedef void (*drain_progress_fn)(void *user, uint64_t bytes, double elapsed_seconds);

/* Version of the library, such as "0.5.0". */
const char *drain_version(void);

drain *drain_new(void);
void drain_free(drain *job); /* NULL is fine */

/*
 * Changes a setting. The names are those of the command without the dashes:
 * "from", "to", "incremental", "compress", "keep", "password" and so on.
 * Those that take several values, such as "to", add one with every call.
 */
int drain_set(drain *job, const char *name, const char *value);

/* The same with the text of a configuration: "NAME VALUE" on each line. */
int drain_read(drain *job, const char *text);

/* NULL removes a callback. `user` is passed to it. */
void drain_on_event(drain *job, drain_event_fn callback, void *user);
void drain_on_progress(drain *job, drain_progress_fn callback, void *user);

/*
 * Does one thing, and returns when it is done:
 *
 *   "backup"   the database "from" to the places "to", then removes old ones
 *   "restore"  the backup "from" (PLACE or PLACE#ID) into the database "to"
 *   "check"    connects to the database "from"
 *   "dump"     the database "from" into the file "to"
 *   "export"   the archive "from", a file or a backup of the format drain, as
 *              SQL into the file "out"
 *   "list", "verify", "prune"   the backups at the place "to"
 *   "init"     the schema of the database "from" into the file or directory
 *              "out", which is schema.drn if it is not set
 *   "diff"     compares the schemas "from" and "to", databases or files
 *   "generate" code for "orm" into the file "out", from the schema "from"
 *   "derive-steps"  the step from "schema" as it was to what it is, into a file
 *              in the directory "steps"
 *   "migrate"  the next step in the database "from", with a backup at the place
 *              "to" before; then the old and the new form are side by side
 *   "finish"   removes the form that is not needed any more
 *   "rollback" undoes the last step, also after "finish"
 *   "rehearse" goes all steps and back in the test database "to", with the data
 *              of the archive "from", and compares
 *   "tools"    which programs of databases are there
 *
 * `result`, if not NULL, is set to what has happened as JSON, or to NULL after
 * an error. It stays valid until the next drain_run() or drain_free() of this
 * job. The fields are those of `drain COMMAND --json`; list, prune and tools
 * give an array.
 *
 * "diff" and "rehearse", and "generate" and "derive-steps" with "check", return
 * DRAIN_OK also if two things are not the same: "same", "changed" and "questions" in the
 * result say so.
 */
int drain_run(drain *job, const char *command, const char **result);

/* Stops drain_run() from another thread. The job cannot be used again. */
void drain_cancel(drain *job);

/*
 * What went wrong in the last failed call on this thread. Valid until the next
 * failed call on this thread.
 */
const char *drain_last_error(void);

/*
 * The same for programs: usage, not_found, permission_denied, authentication,
 * connection, tool_missing, tool_failed, incompatible, conflict, busy, corrupt,
 * syntax, disk_full, cancelled or other.
 */
const char *drain_last_error_code(void);

/* What may help, or NULL. */
const char *drain_last_error_hint(void);

#ifdef __cplusplus
}
#endif

#endif
