/* A small backup program: backup DATABASE PLACE */
#include "drain.h"

#include <stdio.h>

static void on_event(void *user, int kind, const char *text)
{
    (void)user;
    if (kind == DRAIN_EVENT_WARNING)
        fprintf(stderr, "warning: %s\n", text);
}

static void on_progress(void *user, uint64_t bytes, double elapsed_seconds)
{
    (void)user;
    fprintf(stderr, "%llu bytes, %.1f s\n", (unsigned long long)bytes, elapsed_seconds);
}

int main(int argc, char **argv)
{
    if (argc != 3) {
        fprintf(stderr, "usage: %s DATABASE PLACE\n", argv[0]);
        return 2;
    }

    drain *job = drain_new();
    const char *result = NULL;
    int status = DRAIN_ERROR;
    drain_on_event(job, on_event, NULL);
    drain_on_progress(job, on_progress, NULL);
    if (drain_set(job, "from", argv[1]) == DRAIN_OK &&
        drain_set(job, "to", argv[2]) == DRAIN_OK &&
        drain_set(job, "incremental", "true") == DRAIN_OK &&
        drain_set(job, "keep", "7") == DRAIN_OK)
        status = drain_run(job, "backup", &result);

    if (status == DRAIN_ERROR) {
        const char *hint = drain_last_error_hint();
        fprintf(stderr, "error: %s (%s)\n", drain_last_error(), drain_last_error_code());
        if (hint)
            fprintf(stderr, "hint: %s\n", hint);
    } else {
        printf("%s\n", result);
    }

    drain_free(job);
    return status;
}
