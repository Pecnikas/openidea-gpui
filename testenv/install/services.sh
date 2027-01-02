#!/bin/bash
# Services suite: the client side of the databases of compose.yml (JDK, JDBC drivers), the Docker CLI for the
# daemon of the host, the Dev Containers CLI, rootless Podman, sshd, a Secret Service keyring, Go with Delve and
# basedpyright. The image is also the one that the tests run containers of: OPENIDEA_GO_DEBUG_IMAGE and
# OPENIDEA_TEST_IMAGE in suites/services.env.
. /opt/testenv/lib.sh

# sha256 of the x86_64 files.
DOCKER=${DOCKER:-29.10.2}
DOCKER_SHA256=${DOCKER_SHA256:-6813af07af22b513006ef8c5a06ce9de8e19342274fdd300999ebd11ef5501d9}
COMPOSE=${COMPOSE:-5.8.1}
COMPOSE_SHA256=${COMPOSE_SHA256:-cf2713394ca63900da5d00e0be12045634cea93a504e1ab2f2ae24eed7f2d359}
BUILDX=${BUILDX:-0.39.1}
BUILDX_SHA256=${BUILDX_SHA256:-903090816da68f8bc1a2ff5346dd163a5adacfce4548d003c75df42cd47a9bf4}
GO=${GO:-1.27.5}
GO_SHA256=${GO_SHA256:-4759eb3a2fe575e774414e1d470f4ba6306dabcd41721064d788ef09836a1476}
DELVE=${DELVE:-1.28.0}
DEVCONTAINERS_CLI=${DEVCONTAINERS_CLI:-0.93.0}
DEVCONTAINERS_CLI_SHA256=${DEVCONTAINERS_CLI_SHA256:-96000b6035ba7052213827f7ee0cefa30fb29531f7485384dfe7b1da3d5556d9}
DEBUGPY=${DEBUGPY:-1.8.23}
DUCKDB_JDBC=${DUCKDB_JDBC:-1.5.6.0}
DUCKDB_JDBC_SHA256=${DUCKDB_JDBC_SHA256:-04ae3375d7c40dc88dc9bf0014b82ba5e66715564584af4e3abea39c7ba144d3}
SQLITE_JDBC=${SQLITE_JDBC:-3.55.0.0}
SQLITE_JDBC_SHA256=${SQLITE_JDBC_SHA256:-e3c658125a6faf6399baa84bb4418c739f4eab8266be9648c0c1a0df97ec2c0f}
SLF4J=${SLF4J:-2.0.20}
SLF4J_SHA256=${SLF4J_SHA256:-7e1446499b359675d8aabe6af2de86b85e72ae8a2a932c0b40d0e5ba57097439}
H2=${H2:-2.6.260}
H2_SHA256=${H2_SHA256:-f56d88d44918981255857ae400f0df7f81cc4b085dd93b0aedccd76f76b9dbc7}
CLICKHOUSE_JDBC=${CLICKHOUSE_JDBC:-0.11.3}
CLICKHOUSE_JDBC_SHA256=${CLICKHOUSE_JDBC_SHA256:-23ec70e651d69b6e761a1a3fed2fcff749c99a97c39696087d7ca8177ef2a2a2}

umask 022
id tester > /dev/null 2>&1 || useradd --create-home --shell /bin/bash tester
# Without PAM sshd refuses a locked account.
usermod -p '*' tester

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

# download <url> <sha256> <file>: does nothing when the file is already there.
download() {
  echo "$2  $3" | sha256sum -c --status 2> /dev/null && return
  fetch "$1" "$3"
  echo "$2  $3" | sha256sum -c --quiet
}

# jar <path in Maven Central> <sha256> <name>: Google's mirror has what Maven Central refuses a busy address (429).
jar() {
  download "https://repo1.maven.org/maven2/$1" "$2" "/opt/jdbc/$3.jar" ||
    download "https://maven-central.storage-download.googleapis.com/maven2/$1" "$2" "/opt/jdbc/$3.jar"
}
mkdir -p /opt/jdbc
jar "org/duckdb/duckdb_jdbc/$DUCKDB_JDBC/duckdb_jdbc-$DUCKDB_JDBC.jar" "$DUCKDB_JDBC_SHA256" duckdb
jar "org/xerial/sqlite-jdbc/$SQLITE_JDBC/sqlite-jdbc-$SQLITE_JDBC.jar" "$SQLITE_JDBC_SHA256" sqlite
jar "com/h2database/h2/$H2/h2-$H2.jar" "$H2_SHA256" h2
jar "com/clickhouse/clickhouse-jdbc/$CLICKHOUSE_JDBC/clickhouse-jdbc-$CLICKHOUSE_JDBC-all.jar" \
  "$CLICKHOUSE_JDBC_SHA256" clickhouse
jar "org/slf4j/slf4j-api/$SLF4J/slf4j-api-$SLF4J.jar" "$SLF4J_SHA256" slf4j-api

# The dump test of PostgreSQL needs the client of compose.yml's major version; PgBouncer runs there too.
# dbus-x11 stands for the session bus, which systemd would bring otherwise.
apt_install "openjdk-$JAVA-jdk-headless" python3-pip openssh-server podman uidmap \
  libcap2-bin gnome-keyring dbus-x11 libsecret-tools \
  postgresql-client-16 mysql-client-8.0 pgbouncer

# Docker's CLI stays out of the usual folders: the Podman test needs a PATH without it.
mkdir -p /opt/docker/bin /usr/local/lib/docker/cli-plugins
download "https://download.docker.com/linux/static/stable/x86_64/docker-$DOCKER.tgz" "$DOCKER_SHA256" "$tmp/docker.tgz"
tar -xzf "$tmp/docker.tgz" -C /opt/docker/bin --strip-components=1 --no-same-owner docker/docker
plugins=/usr/local/lib/docker/cli-plugins
download "https://github.com/docker/compose/releases/download/v$COMPOSE/docker-compose-linux-x86_64" \
  "$COMPOSE_SHA256" $plugins/docker-compose
download "https://github.com/docker/buildx/releases/download/v$BUILDX/buildx-v$BUILDX.linux-amd64" \
  "$BUILDX_SHA256" $plugins/docker-buildx
chmod 755 $plugins/*

# Go as the go command downloads its toolchains; a module's zip has no file modes.
download "https://proxy.golang.org/golang.org/toolchain/@v/v0.0.1-go$GO.linux-amd64.zip" "$GO_SHA256" "$tmp/go.zip"
rm -rf /usr/local/go
unzip -q "$tmp/go.zip" -x '*_test.go' '*/testdata/*' -d "$tmp"
mv "$tmp/golang.org/toolchain@v0.0.1-go$GO.linux-amd64" /usr/local/go
chmod -R a+rX,u+w /usr/local/go
chmod 755 /usr/local/go/bin/* /usr/local/go/pkg/tool/*/*
ln -sf /usr/local/go/bin/go /usr/local/go/bin/gofmt /usr/local/bin/
GOPATH=$tmp/gopath GOCACHE=$tmp/gocache GOBIN=/usr/local/bin GOFLAGS=-modcacherw GOTOOLCHAIN=local CGO_ENABLED=0 \
  go install -ldflags='-s -w' "github.com/go-delve/delve/cmd/dlv@v$DELVE"

rm -f /etc/pip.conf
pip3 install --no-cache-dir --root-user-action=ignore --break-system-packages "basedpyright==$BASEDPYRIGHT"
# debugs_python_in_a_container installs debugpy as the Tools page does; pip finds it here, without the network.
pip3 download --no-cache-dir --no-deps --only-binary=:all: --platform any --implementation py \
  -d /opt/wheels "debugpy==$DEBUGPY"
chmod 644 /opt/wheels/*
printf '[global]\nno-index = true\nfind-links = /opt/wheels\n' > /etc/pip.conf

# The Dev Containers CLI runs on the Node.js that basedpyright brings; `node` stays off PATH.
node=$(echo /usr/local/lib/python3*/dist-packages/nodejs_wheel/bin/node)
download "https://registry.npmjs.org/@devcontainers/cli/-/cli-$DEVCONTAINERS_CLI.tgz" "$DEVCONTAINERS_CLI_SHA256" \
  "$tmp/devcontainers.tgz"
mkdir -p /opt/devcontainers
tar -xzf "$tmp/devcontainers.tgz" -C /opt/devcontainers --strip-components=1 --no-same-owner
printf '#!/bin/sh\nexec %s /opt/devcontainers/devcontainer.js "$@"\n' "$node" > /usr/local/bin/devcontainer
chmod 755 /usr/local/bin/devcontainer

# DuckDB looks here first; without the file it downloads the extension when the test runs.
ducklake=/home/tester/.duckdb/extensions/v${DUCKDB_JDBC%.*}/linux_amd64/ducklake.duckdb_extension
mkdir -p "${ducklake%/*}"
fetch "https://extensions.duckdb.org/v${DUCKDB_JDBC%.*}/linux_amd64/ducklake.duckdb_extension.gz" "$tmp/ducklake.gz" \
  && gunzip -c "$tmp/ducklake.gz" > "$ducklake" \
  || echo "No DuckLake extension: duck_lake_creates_only_explicitly_and_reopens_read_only needs extensions.duckdb.org"
chown -R tester:tester /home/tester/.duckdb

# sshd is started by compose.yml and by the tests; each makes its own host keys.
mkdir -p /run/sshd
rm -f /etc/ssh/ssh_host_*

# Rootless Podman as `tester`: no overlay on the overlay of the container, and file capabilities in place of
# setuid, with which newuidmap needs the container to have CAP_SYS_ADMIN.
chmod u-s /usr/bin/newuidmap /usr/bin/newgidmap
setcap cap_setuid+ep /usr/bin/newuidmap
setcap cap_setgid+ep /usr/bin/newgidmap
grep -q '^tester:' /etc/subuid || echo tester:100000:65536 >> /etc/subuid
grep -q '^tester:' /etc/subgid || echo tester:100000:65536 >> /etc/subgid
install -d -o tester -g tester /home/tester/.config /home/tester/.config/containers
printf '[storage]\ndriver = "vfs"\n' > /home/tester/.config/containers/storage.conf
printf '[engine]\ncgroup_manager = "cgroupfs"\nevents_logger = "file"\n' > /home/tester/.config/containers/containers.conf
