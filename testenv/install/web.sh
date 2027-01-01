#!/bin/bash
# Node.js, the web language servers and debuggers, and the JavaScript project generators' tools.
. /opt/testenv/lib.sh

NODE=${NODE:-22.23.5} # as in .github/scripts/selfhosted/setup.sh
NODE_SHA256=${NODE_SHA256:-cdeb8670a0c81f51b4dc4ac61919f9b1ad917b304bf8221eb939570663d240f8}
BUN=${BUN:-1.5.0}
BUN_SHA256=${BUN_SHA256:-a88270d43012c3dd0bf41f1977af753851c383b179c889ae1dba822c43533b8e}
PNPM=${PNPM:-12.31.0}
GLEAM=${GLEAM:-1.20.0}
GLEAM_SHA256=${GLEAM_SHA256:-e956f644dc0417c96bd4c950e76923b688c095966c44fc1a32444a93e96bf786}
JS_DEBUG=${JS_DEBUG:-1.151.0}
JS_DEBUG_SHA256=${JS_DEBUG_SHA256:-e106f4b93e28240a6d02587709c9b243b866f0fa4a2db3fc44d6e7f69bef27d4}
TYPESCRIPT_NATIVE=${TYPESCRIPT_NATIVE:-7.1.2}
TYPESCRIPT_LANGUAGE_SERVER=${TYPESCRIPT_LANGUAGE_SERVER:-6.1.0}
VSCODE_LANGSERVERS=${VSCODE_LANGSERVERS:-4.10.0}
SOME_SASS=${SOME_SASS:-2.3.10}
FISH_LSP=${FISH_LSP:-1.1.5}
PRETTIER=${PRETTIER:-3.10.3}
VUE_LANGUAGE_SERVER=${VUE_LANGUAGE_SERVER:-3.4.5}
VUE=${VUE:-3.5.48}
SVELTE_LANGUAGE_SERVER=${SVELTE_LANGUAGE_SERVER:-0.19.3}
SVELTE_PLUGIN=${SVELTE_PLUGIN:-0.3.56}
SVELTE=${SVELTE:-5.64.0}
# The next two: the versions ide-tools installs.
CSS_MODULES_KIT=${CSS_MODULES_KIT:-1.4.2}
STYLED_PLUGIN=${STYLED_PLUGIN:-1.1.1}
# The last one with TypeScript in MDX: 0.7 is a rewrite without it.
MDX_LANGUAGE_SERVER=${MDX_LANGUAGE_SERVER:-0.6.4}
TYPES_REACT=${TYPES_REACT:-19.3.4}
ANGULAR=${ANGULAR:-22.3.4}
RXJS=${RXJS:-7.8.2}
TAILWIND_LANGUAGE_SERVER=${TAILWIND_LANGUAGE_SERVER:-0.16.0}
# npm resolves what the packages above depend on as it was on this day.
NPM_BEFORE=${NPM_BEFORE:-2027-01-01}

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export npm_config_cache=$work/npm npm_config_update_notifier=false npm_config_audit=false npm_config_fund=false

# download <url> <SHA-256> <file>
download() {
  fetch "$1" "$work/$3"
  echo "$2  $work/$3" | sha256sum -c --quiet
}

# The distribution's fish: the project's standalone build has no fish_indent, which fish-lsp formats with.
apt_install fish

download "https://nodejs.org/dist/v$NODE/node-v$NODE-linux-x64.tar.xz" "$NODE_SHA256" node.tar.xz
tar -xJf "$work/node.tar.xz" -C /usr/local --strip-components=1 --no-same-owner \
  --exclude='*/include' --exclude='*/share' --exclude='*.md' --exclude='node-v*/LICENSE'

download "https://github.com/oven-sh/bun/releases/download/bun-v$BUN/bun-linux-x64.zip" "$BUN_SHA256" bun.zip
unzip -qjo "$work/bun.zip" '*/bun' -d /usr/local/bin
ln -sf bun /usr/local/bin/bunx

download "https://github.com/gleam-lang/gleam/releases/download/v$GLEAM/gleam-v$GLEAM-x86_64-unknown-linux-musl.tar.gz" \
  "$GLEAM_SHA256" gleam.tar.gz
tar -xzf "$work/gleam.tar.gz" -C /usr/local/bin --no-same-owner gleam

download "https://github.com/microsoft/vscode-js-debug/releases/download/v$JS_DEBUG/js-debug-dap-v$JS_DEBUG.tar.gz" \
  "$JS_DEBUG_SHA256" js-debug.tar.gz
rm -rf /opt/js-debug
tar -xzf "$work/js-debug.tar.gz" -C /opt --no-same-owner
printf '#!/bin/sh\nexec node /opt/js-debug/src/dapDebugServer.js "$@"\n' > /usr/local/bin/js-debug-adapter
chmod 755 /usr/local/bin/js-debug-adapter

# On the PATH. vtsls_e2e.rs looks for typescript next to vtsls in the global node_modules.
npm install -g --before "$NPM_BEFORE" "@vtsls/language-server@$VTSLS" "typescript@$TYPESCRIPT" \
  "typescript-language-server@$TYPESCRIPT_LANGUAGE_SERVER" "yaml-language-server@$YAML_LANGUAGE_SERVER" \
  "vscode-langservers-extracted@$VSCODE_LANGSERVERS" "some-sass-language-server@$SOME_SASS" \
  "fish-lsp@$FISH_LSP" "prettier@$PRETTIER" "pnpm@$PNPM"

# npm_dir <folder> <package>...: a folder with these packages in its node_modules.
npm_dir() {
  local dir=$1
  shift
  mkdir -p "$dir"
  npm install --prefix "$dir" --before "$NPM_BEFORE" --save-exact "$@"
}
# OPENIDEA_TEST_NPM_TOOLS
npm_dir /opt/npm-tools "@vtsls/language-server@$VTSLS" "typescript@$TYPESCRIPT" \
  "typescript-language-server@$TYPESCRIPT_LANGUAGE_SERVER" "@vue/language-server@$VUE_LANGUAGE_SERVER" "vue@$VUE" \
  "svelte-language-server@$SVELTE_LANGUAGE_SERVER" "typescript-svelte-plugin@$SVELTE_PLUGIN" "svelte@$SVELTE" \
  "@css-modules-kit/ts-plugin@$CSS_MODULES_KIT" "@styled/typescript-styled-plugin@$STYLED_PLUGIN" \
  "@mdx-js/language-server@$MDX_LANGUAGE_SERVER" "@types/react@$TYPES_REACT" \
  "@angular/language-server@$ANGULAR" "@angular/core@$ANGULAR" "@angular/common@$ANGULAR" \
  "@angular/compiler@$ANGULAR" "rxjs@$RXJS" "@tailwindcss/language-server@$TAILWIND_LANGUAGE_SERVER"
# The Angular, MDX, Svelte and Vue tests make their projects in there.
chmod 1777 /opt/npm-tools
# OPENIDEA_TEST_TS7
npm_dir /opt/typescript-native "typescript@$TYPESCRIPT_NATIVE"

# What fixtures/js-app and fixtures/ts-app depend on; suites/web.setup.sh puts it into the checkout.
npm_dir /opt/fixtures/js-app @eslint/js@^9.0.0 eslint@^9.0.0 jest@^30.0.0 prettier@^3.0.0
npm_dir /opt/fixtures/ts-app @types/node@^22.0.0 typescript@^5.6.0 vitest@^2.1.0
