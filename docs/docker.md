# Docker

`ghcr.io/stegailodev/drain` has drain and the programs of all databases: `pg_dump` 10 to 19,
`mysqldump`, `mariadb-dump` and `mongodump`. Nothing is downloaded when it runs, so it also works in
networks without internet. It is for Linux on x86-64 and ARM64, and about 70 MB to download.

Like `pg_dump` in `docker run`, each command gets a container of its own, which is gone
afterwards:

```sh
docker run --rm --network shop_default -v ./backups:/backups \
  ghcr.io/stegailodev/drain backup postgres://app:secret@db/shop /backups
```

* `--network` is the network of the database. Compose calls it after the project,
  `shop_default`; `docker network ls` lists them all. The database needs no open port.
* `db` is the name of its service or container there.
* After the image comes what you would write after `drain` on the [command line](cli.md).

## Passwords

Give them as variables. `-e NAME` without a value takes it from your shell, so that it is not in
the command:

```sh
export DATABASE_URL='postgres://app:secret@db/shop'
docker run --rm --network shop_default -e DATABASE_URL -v ./backups:/backups \
  ghcr.io/stegailodev/drain backup env:DATABASE_URL /backups
```

`--env-file FILE` takes them from a file. For a secret that is a file, use `-v` and `file:PATH`.

## To S3

```sh
docker run --rm --network shop_default --env-file backup.env \
  ghcr.io/stegailodev/drain backup env:DATABASE_URL s3://backups/shop --incremental --daily 7
```

with this `backup.env`:

```
DATABASE_URL=postgres://app:secret@db/shop
AWS_ACCESS_KEY_ID=…
AWS_SECRET_ACCESS_KEY=…
AWS_REGION=eu-central-1
```

For storage that is not of AWS, add `AWS_ENDPOINT_URL=https://…`.

If the network is `internal`, there is no way from it to S3. Then give the container a second one:
`--network shop_internal --network bridge`.

## Every night

The container does one thing and ends. When it starts is up to the cron of the host:

```
0 3 * * *  docker run --rm --network shop_default --env-file /etc/backup.env ghcr.io/stegailodev/drain backup env:DATABASE_URL s3://backups/shop --incremental --daily 7
```

or Compose, with `docker compose run --rm backup`:

```yaml
services:
  db:
    image: postgres:18
  backup:
    image: ghcr.io/stegailodev/drain
    profiles: [backup]
    env_file: backup.env
    command: backup env:DATABASE_URL s3://backups/shop --incremental --daily 7
```

## Restore

```sh
docker run --rm --network shop_default -v ./backups:/backups \
  ghcr.io/stegailodev/drain restore /backups postgres://app:secret@db/new
```

## Good to know

* The tags are `0.5.0`, `0.5` and `latest`. To update, pull the image; `drain update` is for drain
  outside of containers.
* `-v drain-cache:/cache` keeps the cache. Only incremental backups with `--encrypt-to` need it:
  without it, [all of the database is stored again](how-it-works.md#incremental-backups) each time.
* Full backups are written to `/tmp` first. If the disk of Docker is small, use
  `-v /large/disk:/tmp`.
* It runs as root, so it can write to any directory you give it. `--user 1000:1000` works, too,
  and so does `--read-only` with `--tmpfs /tmp --tmpfs /cache`.
* For places over SSH, add `-v ~/.ssh:/root/.ssh:ro`. SQLite files need `-v`, too.
* `docker stop` ends a backup properly: nothing unfinished stays.

## Your own image

To have only some of the programs, or to use another base, let drain get them while you build the
image:

```dockerfile
FROM debian:trixie-slim
RUN apt-get update && apt-get install -y ca-certificates curl && \
    curl -fsSL https://drain.stegailo.com/install.sh | sh && \
    drain tools postgres:18
```

They are in drain's cache, here `/root/.cache/drain`.
