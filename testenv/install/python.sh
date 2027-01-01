#!/bin/bash
# Python suite: python3 with the packages the tests import, uv, Poetry, the Python language servers and
# formatters, and two ipykernel environments (suites/python.setup.sh starts a Jupyter server from the first).
# Needs no network at run time: uv works offline from a cache filled here.
. /opt/testenv/lib.sh
UV=${UV:-0.14.0}
# uv takes no release newer than this, which pins what the packages below depend on. Move it with the pins.
PYPI_BEFORE=${PYPI_BEFORE:-2027-01-01T00:00:00Z}
POETRY=${POETRY:-2.5.4}
PYRIGHT=${PYRIGHT:-1.1.414}
TY=${TY:-1.5.0}
PYREFLY=${PYREFLY:-1.5.3}
PYLSP=${PYLSP:-1.15.0}
PYLSP_ROPE=${PYLSP_ROPE:-0.1.18}
ROPE=${ROPE:-1.16.0}
BLACK=${BLACK:-26.12.0}
PYTEST=${PYTEST:-9.2.0}
COVERAGE=${COVERAGE:-7.18.1}
DOCUTILS=${DOCUTILS:-0.23.2}
DEBUGPY=${DEBUGPY:-1.8.23}
NUMPY=${NUMPY:-2.6.0}
PANDAS=${PANDAS:-3.1.2}
MATPLOTLIB=${MATPLOTLIB:-3.11.2}
IPYKERNEL=${IPYKERNEL:-7.4.0}
JUPYTER_SERVER=${JUPYTER_SERVER:-2.21.3}

apt_install python3-pip python3-venv

tmp=$(mktemp -d)
trap 'rm -rf "$tmp" /tmp/uv-*.lock' EXIT
fetch "https://github.com/astral-sh/uv/releases/download/$UV/uv-$(uname -m)-unknown-linux-gnu.tar.gz" "$tmp/uv.tar.gz"
tar -xzf "$tmp/uv.tar.gz" -C /usr/local/bin --strip-components=1 --no-same-owner
mkdir -p /etc/uv
cat > /etc/uv/uv.toml <<TOML
exclude-newer = "$PYPI_BEFORE"
python-downloads = "never"
link-mode = "copy"
TOML
export UV_COMPILE_BYTECODE=1 UV_CACHE_DIR="$tmp/cache"

# For `python3` itself: the tests' virtual environments see these with --system-site-packages.
uv pip install --system --break-system-packages "pytest==$PYTEST" "coverage==$COVERAGE" "docutils==$DOCUTILS" \
  "debugpy==$DEBUGPY" "numpy==$NUMPY" "pandas==$PANDAS" "matplotlib==$MATPLOTLIB" "rope==$ROPE"

# Each tool in its own environment, as `uv tool install` and the app install them.
export UV_TOOL_DIR=/opt/python-tools UV_TOOL_BIN_DIR=/usr/local/bin
for tool in "basedpyright==$BASEDPYRIGHT" "ruff==$RUFF" "ty==$TY" "pyrefly==$PYREFLY" "black==$BLACK" "poetry==$POETRY"; do
  uv tool install "$tool"
done
uv tool install "python-lsp-server==$PYLSP" --with "pylsp-rope==$PYLSP_ROPE" --with "rope==$ROPE"

# Pyright runs on the Node.js that basedpyright brings; `node` stays off PATH.
node=$(echo /opt/python-tools/basedpyright/lib/python3*/site-packages/nodejs_wheel/bin/node)
"$node" --version
mkdir -p /opt/pyright
fetch "https://registry.npmjs.org/pyright/-/pyright-$PYRIGHT.tgz" "$tmp/pyright.tgz"
tar -xzf "$tmp/pyright.tgz" -C /opt/pyright --strip-components=1 --no-same-owner
for command in pyright:index.js pyright-langserver:langserver.index.js; do
  printf '#!/bin/sh\nexec %s /opt/pyright/%s "$@"\n' "$node" "${command#*:}" > "/usr/local/bin/${command%%:*}"
  chmod +x "/usr/local/bin/${command%%:*}"
done

# The second environment is another interpreter for the same packages.
uv venv --clear /opt/jupyter
uv pip install --python /opt/jupyter/bin/python "ipykernel==$IPYKERNEL" "debugpy==$DEBUGPY" "jupyter-server==$JUPYTER_SERVER"
uv venv --clear /opt/jupyter-second
echo /opt/jupyter/lib/python3*/site-packages > "$(echo /opt/jupyter-second/lib/python3*/site-packages)/jupyter.pth"

# What the tests install with uv: matplotlib, and what the Django, FastAPI and Flask generators add.
export UV_CACHE_DIR=/opt/uv-cache
unset UV_COMPILE_BYTECODE
uv venv "$tmp/plots"
uv pip install --python "$tmp/plots/bin/python" matplotlib
for package in django 'fastapi[standard]' flask; do
  mkdir "$tmp/app"
  (cd "$tmp/app" && uv init --bare --name app --vcs none --no-workspace && uv add "$package")
  rm -rf "$tmp/app"
done
printf 'cache-dir = "/opt/uv-cache"\noffline = true\n' >> /etc/uv/uv.toml
# The tests may run as any user.
chmod -R a+rwX /opt/uv-cache
