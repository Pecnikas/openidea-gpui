#!/bin/bash
# Run as root in the suite's container before the tests, which run as tester, with the services of compose.yml
# up. Run it again before the tests are repeated: the PostgreSQL console tests leave their tables behind.
# Argument: the repository's root (default: the current folder).
set -euo pipefail
repo=$(cd "${1:-.}" && pwd)
state=/run/testenv

# The socket belongs to a group of the Docker host.
gid=$(stat -c %g /var/run/docker.sock)
getent group "$gid" > /dev/null || groupadd -g "$gid" docker-host
usermod -aG "$(getent group "$gid" | cut -d: -f1)" tester

# What an earlier run left here would be read, or fill the disk.
find /tmp/testenv -mindepth 1 -delete
mkdir -p "$state" "$TMPDIR" /tmp/.X11-unix
chmod 1777 "$TMPDIR" /tmp/.X11-unix
install -d -o tester -g tester "$OPENIDEA_DOCKER_TEST_DIR" /tmp/testenv/python "$OPENIDEA_TEST_USAGE_DIR"
install -d -o tester -g tester -m 700 "/run/user/$(id -u tester)"
# The tests install the server on their hosts and wait 20 seconds for the project: without symbols it is a third smaller.
server=$repo/target/debug/openidea-server
[ ! -e "$server" ] || [ "$OPENIDEA_SERVER_BINARY" -nt "$server" ] || strip -o "$OPENIDEA_SERVER_BINARY" "$server"

# usage_follows_only_visible_selection has this script for the docker command.
install -m 755 "$repo/crates/ide-gpui/tests/common/fake_usage.py" "$state/fake_usage.py"

# The images the tests name; the one of the Compose daemon test is never pulled by the test.
for image in alpine:latest busybox:latest php:8.3-cli python:3.12-alpine python:3.12-slim; do
  docker image inspect "$image" > /dev/null 2>&1 || docker pull -q "$image"
done

# ClickHouse's authority; MongoDB's stays unknown to the system.
ca=/usr/local/share/ca-certificates/testenv-clickhouse.crt
if ! cmp -s /certs/clickhouse/ca.crt $ca; then
  cp /certs/clickhouse/ca.crt $ca
  update-ca-certificates > /dev/null 2>&1
  # Where an image sets it, this variable replaces the system's store.
  [ -z "${SSL_CERT_FILE:-}" ] || cat $ca >> "$SSL_CERT_FILE"
fi

psql() { docker exec -i testenv-postgres psql -h 127.0.0.1 -U postgres -Xq -v ON_ERROR_STOP=1; }
# The rest as in crates/ide-db/tests/fixtures/workspace.sh.
psql <<'SQL'
SET client_min_messages = warning;
DROP DATABASE IF EXISTS console_fixture WITH (FORCE);
DROP ROLE IF EXISTS console_fixture;
CREATE ROLE console_fixture LOGIN;
CREATE DATABASE console_fixture OWNER console_fixture;
DROP DATABASE IF EXISTS console_sessions WITH (FORCE);
DROP ROLE IF EXISTS console_sessions;
CREATE ROLE console_sessions LOGIN;
CREATE DATABASE console_sessions OWNER console_sessions;
DROP TABLE IF EXISTS "exact data", "empty data", "unsupported data" CASCADE;
CREATE TABLE "exact data" ("exact key" numeric(32,6), id bigint, ts timestamp(6) with time zone, label text);
INSERT INTO "exact data" VALUES
  (100000000000000000001.000001, 9007199254740993, '2025-01-03 07:05:06.123456+03', E'a,b"c\nd'),
  (100000000000000000002.000001, 9007199254740994, NULL, ''),
  (NULL, 9007199254740995, NULL, NULL);
CREATE TABLE "empty data" (LIKE "exact data");
CREATE TABLE "unsupported data" (payload jsonb);
CREATE VIEW "fixture view" AS SELECT * FROM "exact data";
SQL

clickhouse() {
  curl -fsS --noproxy '*' --max-time 10 --user fixture_writer: --data-binary "$1" "http://127.0.0.1:$WORKSPACE_CH_PORT/"
}
clickhouse "CREATE OR REPLACE TABLE default.\"exact data\" (
    \"exact key\" Nullable(Decimal(32,6)), id Int64, ts Nullable(DateTime64(6, 'Europe/Moscow')), label Nullable(String)
) ENGINE=Memory"
clickhouse "INSERT INTO default.\"exact data\" VALUES
    (100000000000000000001.000001, 9007199254740993, '2025-01-03 07:05:06.123456', 'a,b\"c\\nd'),
    (100000000000000000002.000001, 9007199254740994, NULL, ''),
    (NULL, 9007199254740995, NULL, NULL)"
clickhouse 'CREATE OR REPLACE TABLE default."empty data" AS default."exact data" ENGINE=Memory'
clickhouse 'CREATE OR REPLACE TABLE default."unsupported data" (payload Array(String)) ENGINE=Memory'
clickhouse 'CREATE OR REPLACE VIEW default."fixture view" AS SELECT * FROM default."exact data"'
clickhouse 'CREATE OR REPLACE TABLE default."unsigned data" (id UInt64) ENGINE=Memory'
clickhouse 'INSERT INTO default."unsigned data" VALUES (9007199254740992), (9007199254740993), (18446744073709551615)'
clickhouse 'CREATE OR REPLACE TABLE default."overflow data" (id Int64) ENGINE=Memory'
clickhouse 'INSERT INTO default."overflow data" VALUES (1), (2), (3), (4), (5)'

[ -e "$JDBC_FIXTURE_JAR" ] || python3 "$repo/toolkits/java/jdbc-bridge/build.py" --test --out "$JDBC_FIXTURE_JAR"

install -o tester -g tester -m 600 /certs/ssh/key "$OPENIDEA_GO_SSH_KEY"

# An unlocked Secret Service for os_credential_store. A session bus serves its own user only.
bus=${DBUS_SESSION_BUS_ADDRESS#unix:path=}
if [ ! -e "$bus" ]; then
  install -d -o tester -g tester -m 700 "${bus%/*}"
  runuser -u tester -- dbus-daemon --session --address="$DBUS_SESSION_BUS_ADDRESS" --fork
  printf testenv | runuser -u tester -- env HOME=/home/tester gnome-keyring-daemon --unlock --components=secrets \
    > "$state/keyring.log" 2>&1
fi
