# Sourced by the install scripts.
set -euo pipefail
set -a
. /opt/testenv/versions.env
set +a

apt_install() {
  apt-get update -qq
  apt-get install -y -qq --no-install-recommends "$@"
  rm -rf /var/lib/apt/lists/*
}

# fetch <url> <file>: fails on an HTTP error, tries again on a broken connection.
fetch() { curl -fsSL --retry 5 --retry-all-errors --connect-timeout 20 -o "$2" "$1"; }

# Variables every process of the container sees, whatever starts it.
export_env() { printf '%s\n' "$1=$2" >> /etc/environment; }
