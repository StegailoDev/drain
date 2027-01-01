# syntax=docker/dockerfile:1
# An image with drain and the programs of all databases, so that it also works in networks
# without internet. ci/image.sh builds it: the context is a directory with a static `drain`.
#
#   docker run --rm --network shop_default -v ./backups:/backups \
#     ghcr.io/stegailodev/drain backup postgres://app:secret@db/shop /backups

FROM alpine:3.25 AS tools
RUN apk add --no-cache rdfind
COPY drain /usr/bin/
# Every version of pg_dump writes for its own version of the server, and the oldest one also
# reads older servers. Those of the others work for all servers that are not newer.
RUN DRAIN_CACHE=/get drain tools -v \
      postgres:10 postgres:11 postgres:12 postgres:13 postgres:14 \
      postgres:15 postgres:16 postgres:17 postgres:18 postgres:19 \
      mysql:8.4 mysql:9.7 mariadb:11.8 mariadb:12.3 mongodb
# Only the programs that drain calls. Each has its libraries next to it, and most of these
# are the same.
RUN set -eu; mkdir /drain; mv /get/tools/*-packaged-[0-9]* /drain/; cd /drain; \
    for dir in *; do \
      for script in "$dir"/bin/*; do \
        case ${script##*/} in \
          pg_dump | pg_dumpall | pg_restore | pg_basebackup | psql) ;; \
          mysqldump | mysql | mariadb-dump | mariadb | mongodump | mongorestore) ;; \
          *) rm "$dir/$(sed -n 's|.* "$d/\([^"]*\)" "$@"$|\1|p' "$script")" "$script" ;; \
        esac; \
      done; \
    done; \
    rdfind -makehardlinks true -makeresultsfile false . >/dev/null; du -sh .

FROM alpine:3.25
LABEL org.opencontainers.image.source="https://github.com/StegailoDev/drain" \
      org.opencontainers.image.description="Database backups with one command" \
      org.opencontainers.image.licenses="MIT"
# ssh is for backups on other computers, and for databases behind them.
RUN apk add --no-cache ca-certificates openssh-client-default && mkdir -m 1777 /cache
COPY --from=tools /drain /usr/lib/drain
COPY drain /usr/bin/
# The libraries of the programs look for certificates where Debian has them.
ENV DRAIN_CACHE=/cache SSL_CERT_FILE=/etc/ssl/certs/ca-certificates.crt
ENTRYPOINT ["drain"]
