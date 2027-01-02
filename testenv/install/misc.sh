#!/bin/bash
# .NET, PHP, Ruby, R and Godot: the SDKs, language servers and debuggers of the tests that fit no other suite,
# and the toolchains of the project generators no other suite has: Dart, Elixir, Gleam, Odin and Zig. x86-64 only.
. /opt/testenv/lib.sh
DOTNET_SDK=${DOTNET_SDK:-10.0.405}
DOTNET_RUNTIME=${DOTNET_RUNTIME:-10.0.16}
NETCOREDBG=${NETCOREDBG:-3.2.0-1092}
ROSLYN_LANGUAGE_SERVER=${ROSLYN_LANGUAGE_SERVER:-5.13.0-1.26514.10}
DOTNET_EF=${DOTNET_EF:-10.0.16}
DOTNET_DIAGNOSTICS=${DOTNET_DIAGNOSTICS:-10.0.750501}
DOTNET_T4=${DOTNET_T4:-3.0.0}
NODE=${NODE:-26.15.1}
PHP_DEBUG=${PHP_DEBUG:-1.40.2}
PHOXITE=${PHOXITE:-0.16.4}
COMPOSER=${COMPOSER:-2.11.4}
GODOT=${GODOT:-4.8}
DART=${DART:-3.14.5}
ELIXIR=${ELIXIR:-1.18.4}
GLEAM=${GLEAM:-1.20.0}
ODIN=${ODIN:-2026-12}
ZIG=${ZIG:-0.17.1}
RAILS=${RAILS:-8.1.4.1}
# Every gem with its version, dependencies too: the tests resolve `Gemfile`s against what is installed. simplecov 1
# needs Ruby 3.4, and Ubuntu has 3.2.
GEMS=${GEMS:-"bundler:4.1.4
  ast:2.4.3 debug:1.13.3 diff-lcs:1.6.2 drb:2.3.2 erb:6.1.0 io-console:0.9.6 irb:1.19.0 json:3.3.2
  language_server-protocol:3.17.0.6 lint_roller:1.1.0 logger:1.7.0 minitest:6.1.0 parallel:1.28.0 parser:3.3.14.0
  pp:0.6.4 prettyprint:0.2.1 prism:1.9.0 racc:1.8.1 rainbow:3.1.1 rake:13.4.2 rbs:4.1.3 rdoc:8.2.0
  regexp_parser:2.14.2 reline:0.8.0 rspec:3.13.2 rspec-core:3.13.8 rspec-expectations:3.13.7 rspec-mocks:3.13.10
  rspec-support:3.13.9 rubocop:1.93.0 rubocop-ast:1.54.0 ruby-lsp:0.26.11 ruby-progressbar:1.13.0 tsort:0.2.0
  docile:1.4.1 simplecov:0.22.0 simplecov-html:0.13.2 simplecov_json_formatter:0.1.4
  unicode-display_width:3.3.0 unicode-emoji:4.3.0"}

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

# --- .NET. Microsoft's packages, unpacked: they name an ICU that Ubuntu 24.04 lacks, and Ubuntu's own feed drops old SDKs.
apt_install libicu74 libssl3t64 libgssapi-krb5-2 zlib1g
while read -r package version; do
  fetch "https://packages.microsoft.com/debian/12/prod/pool/main/${package:0:1}/$package/${package}_$version-1_amd64.deb" "$tmp/package.deb"
  dpkg -x "$tmp/package.deb" "$tmp/dotnet"
done <<PACKAGES
dotnet-host $DOTNET_RUNTIME
dotnet-hostfxr-10.0 $DOTNET_RUNTIME
dotnet-runtime-10.0 $DOTNET_RUNTIME
aspnetcore-runtime-10.0 $DOTNET_RUNTIME
dotnet-targeting-pack-10.0 $DOTNET_RUNTIME
aspnetcore-targeting-pack-10.0 $DOTNET_RUNTIME
dotnet-apphost-pack-10.0 $DOTNET_RUNTIME
dotnet-sdk-10.0 $DOTNET_SDK
PACKAGES
cp -a "$tmp/dotnet/usr/share/dotnet" /usr/share/
ln -sfn /usr/share/dotnet/dotnet /usr/local/bin/dotnet
mkdir -p /etc/dotnet
echo /usr/share/dotnet > /etc/dotnet/install_location

# netcoredbg finds its libraries next to the file it is started from.
fetch "https://github.com/Samsung/netcoredbg/releases/download/$NETCOREDBG/netcoredbg-linux-amd64.tar.gz" "$tmp/netcoredbg.tar.gz"
tar -xzf "$tmp/netcoredbg.tar.gz" -C /opt --no-same-owner
ln -sfn /opt/netcoredbg/netcoredbg /usr/local/bin/netcoredbg

export DOTNET_CLI_TELEMETRY_OPTOUT=1 DOTNET_NOLOGO=1 DOTNET_CLI_HOME="$tmp/home" NUGET_HTTP_CACHE_PATH="$tmp/http-cache"
rm -rf /opt/dotnet-tools /opt/roslyn
for tool in "dotnet-ef $DOTNET_EF" "dotnet-trace $DOTNET_DIAGNOSTICS" "dotnet-counters $DOTNET_DIAGNOSTICS" \
  "dotnet-gcdump $DOTNET_DIAGNOSTICS" "dotnet-t4 $DOTNET_T4"; do
  dotnet tool install "${tool% *}" --version "${tool#* }" --tool-path /opt/dotnet-tools
done
# Apart: with it on PATH the tests of csharp-ls, the fallback, would get Roslyn.
dotnet tool install roslyn-language-server --version "$ROSLYN_LANGUAGE_SERVER" --tool-path /opt/roslyn
find /opt/dotnet-tools /opt/roslyn -name '*.nupkg' -delete
chmod -R a+rX /opt/dotnet-tools /opt/roslyn

# The packages the tests' projects restore, at their versions; the net8.0 project brings that framework's packs.
export NUGET_PACKAGES=/opt/nuget
project() {
  rm -rf "$tmp/app" && mkdir "$tmp/app"
  printf '<Project Sdk="Microsoft.NET.Sdk"><PropertyGroup><TargetFramework>%s</TargetFramework><OutputType>Exe</OutputType></PropertyGroup><ItemGroup>' "$1" > "$tmp/app/app.csproj"
  shift
  printf '<PackageReference Include="%s" Version="%s" />' "$@" >> "$tmp/app/app.csproj"
  echo '</ItemGroup></Project>' >> "$tmp/app/app.csproj"
  dotnet restore "$tmp/app"
}
project net8.0 Newtonsoft.Json 13.0.3
project net10.0 Microsoft.EntityFrameworkCore.Sqlite 10.0.0 Microsoft.EntityFrameworkCore.Design 10.0.0
project net10.0 Microsoft.EntityFrameworkCore.Sqlite 10.0.0
project net10.0 Microsoft.EntityFrameworkCore.Design 10.0.0
project net10.0 Microsoft.NET.Test.Sdk 17.14.1 xunit 2.9.3 xunit.runner.visualstudio 3.1.4 coverlet.collector 6.0.4
project net10.0 Microsoft.NET.Test.Sdk 17.14.1 NUnit 4.3.2 NUnit3TestAdapter 5.0.0
project net10.0 Microsoft.NET.Test.Sdk 17.14.1 MSTest.TestAdapter 3.9.3 MSTest.TestFramework 3.9.3
project net10.0 xunit.v3.mtp-v2 3.2.0 Microsoft.Testing.Extensions.CodeCoverage 18.1.0 Microsoft.Testing.Extensions.TrxReport 2.0.1
for csharpier in "1.4.2 csharpier" "0.30.6 dotnet-csharpier"; do
  rm -rf "$tmp/app" && mkdir "$tmp/app"
  echo "{\"version\":1,\"isRoot\":true,\"tools\":{\"csharpier\":{\"version\":\"${csharpier% *}\",\"commands\":[\"${csharpier#* }\"]}}}" > "$tmp/app/dotnet-tools.json"
  (cd "$tmp/app" && dotnet tool restore)
done
dotnet new console -lang 'F#' -o "$tmp/fsharp"
find "$NUGET_PACKAGES" -name '*.nupkg' -delete

# --- Node.js, which Intelephense and php-debug run on.
fetch "https://nodejs.org/dist/v$NODE/node-v$NODE-linux-x64.tar.xz" "$tmp/node.tar.xz"
rm -rf /opt/node && mkdir /opt/node
tar -xJf "$tmp/node.tar.xz" -C /opt/node --strip-components=1 --no-same-owner --exclude='*/include' --exclude='*/share' --exclude='*.md'
ln -sfn /opt/node/bin/node /usr/local/bin/node
/opt/node/bin/npm install --global --no-audit --no-fund --cache "$tmp/npm" "intelephense@$INTELEPHENSE"
ln -sfn /opt/node/bin/intelephense /usr/local/bin/intelephense

# --- PHP. Xdebug is loaded but off: a debug session switches it on with -dxdebug.mode, and Composer stays fast.
apt_install php8.3-cli php8.3-xdebug php8.3-mbstring php8.3-xml php8.3-curl php8.3-intl php8.3-sqlite3 php8.3-zip
echo 'xdebug.mode = off' > /etc/php/8.3/cli/conf.d/99-testenv.ini
fetch "https://github.com/composer/composer/releases/download/$COMPOSER/composer.phar" /usr/local/bin/composer
chmod +x /usr/local/bin/composer
# The packages and recipes of new projects: GitHub limits how many recipes one address may ask for.
export COMPOSER_ALLOW_SUPERUSER=1 COMPOSER_CACHE_DIR=/opt/composer-cache
for package in symfony/skeleton laravel/laravel cakephp/app codeigniter4/appstarter; do
  composer create-project "$package" "$tmp/${package%/*}" --prefer-dist --no-interaction --quiet
done
(cd "$tmp/symfony" && composer require webapp --no-interaction --quiet)
fetch "https://github.com/xdebug/vscode-php-debug/releases/download/v$PHP_DEBUG/php-debug-$PHP_DEBUG.vsix" "$tmp/php-debug.zip"
rm -rf /opt/php-debug
unzip -q "$tmp/php-debug.zip" 'extension/*' -d /opt/php-debug
printf '#!/bin/sh\nexec node /opt/php-debug/extension/out/phpDebug.js "$@"\n' > /usr/local/bin/php-debug-adapter
chmod +x /usr/local/bin/php-debug-adapter
fetch "https://github.com/samehelhawary/phoxite/releases/download/v$PHOXITE/phoxite-lsp-x86_64-unknown-linux-gnu" /usr/local/bin/phoxite-lsp
chmod +x /usr/local/bin/phoxite-lsp

# --- Ruby. The -dev packages build the gems with C extensions, those of a new Rails application too.
apt_install ruby ruby-dev libyaml-dev libssl-dev libffi-dev
gem install --no-document --ignore-dependencies $GEMS
# Apart (GEM_HOME), with the gems of a new application: they would change what the other tests' bundles resolve to.
export GEM_HOME=/opt/rails
gem install --no-document "rails:$RAILS"
(cd "$tmp" && PATH=/opt/rails/bin:$PATH rails new app-rails --skip-git)
unset GEM_HOME
rm -rf /opt/rails/cache /var/lib/gems/*/cache ~/.bundle ~/.local/share/gem

# --- R, for the plots.
apt_install r-base-core r-cran-ggplot2

# --- Godot: the editor is the debug adapter. It runs headless, the game it starts opens an X window.
apt_install libxcursor1 libxinerama1 libxrandr2 libxi6 libgl1
fetch "https://github.com/godotengine/godot/releases/download/$GODOT-stable/Godot_v$GODOT-stable_linux.x86_64.zip" "$tmp/godot.zip"
unzip -q "$tmp/godot.zip" -d "$tmp/godot"
install -m 755 "$tmp/godot/Godot_v$GODOT-stable_linux.x86_64" /usr/local/bin/godot

# --- The toolchains that only create and build a project.
# Without Dart's compilers to JavaScript and WebAssembly and its DevTools: two thirds of the SDK.
fetch "https://storage.googleapis.com/dart-archive/channels/stable/release/$DART/sdk/dartsdk-linux-x64-release.zip" "$tmp/dart.zip"
rm -rf /opt/dart /opt/dart-sdk
unzip -q "$tmp/dart.zip" -d /opt -x '*/devtools/*' '*/bin/utils/*' '*/lib/_internal/*dart2js*' '*/lib/_internal/*ddc*' \
  '*/lib/_internal/*dart2wasm*' '*/snapshots/dart2*' '*/snapshots/dartdevc*' '*/snapshots/gen_kernel*' \
  '*/snapshots/kernel_worker*' '*/snapshots/dds*' '*/snapshots/dart_runtime_service*' '*/snapshots/dart_tooling_daemon*' \
  '*/snapshots/analysis_server.dart.snapshot'
mv /opt/dart-sdk /opt/dart
# Ubuntu's Elixir is too old for Phoenix; its Erlang is not.
apt_install erlang-base erlang-dev erlang-eunit erlang-crypto erlang-ssl erlang-inets erlang-public-key erlang-asn1 \
  erlang-parsetools erlang-syntax-tools erlang-tools erlang-xmerl
fetch "https://github.com/elixir-lang/elixir/releases/download/v$ELIXIR/elixir-otp-25.zip" "$tmp/elixir.zip"
rm -rf /opt/elixir
unzip -q "$tmp/elixir.zip" -d /opt/elixir
fetch "https://github.com/gleam-lang/gleam/releases/download/v$GLEAM/gleam-v$GLEAM-x86_64-unknown-linux-musl.tar.gz" "$tmp/gleam.tar.gz"
tar -xzf "$tmp/gleam.tar.gz" -C /usr/local/bin --no-same-owner gleam
# Odin links with clang, or with the gcc that ODIN_CLANG_PATH (suites/misc.env) names.
fetch "https://github.com/odin-lang/Odin/releases/download/dev-$ODIN/odin-linux-amd64-dev-$ODIN.tar.gz" "$tmp/odin.tar.gz"
rm -rf /opt/odin && mkdir /opt/odin
tar -xzf "$tmp/odin.tar.gz" -C /opt/odin --strip-components=1 --no-same-owner --exclude='*/vendor/*' --exclude='*/examples/*'
# The Zig project publishes its toolchain on PyPI too. Without the C headers of other systems.
fetch "https://pypi.org/pypi/ziglang/$ZIG/json" "$tmp/zig.json"
fetch "$(jq -r '.urls[] | select(.filename | test("manylinux.*_x86_64.*[.]whl$")).url' "$tmp/zig.json")" "$tmp/zig.zip"
rm -rf /opt/zig
unzip -q "$tmp/zig.zip" 'ziglang/*' -d "$tmp"
mv "$tmp/ziglang" /opt/zig
chmod a+rx /opt/zig/zig
find /opt/zig/lib/libc/include -mindepth 1 -maxdepth 1 -not -name '*linux*' -not -name 'generic-*' -exec rm -rf {} +
# `zig init` and the first build compile parts of Zig itself, for minutes: ZIG_GLOBAL_CACHE_DIR in suites/misc.env.
mkdir "$tmp/zig"
(cd "$tmp/zig" && export ZIG_GLOBAL_CACHE_DIR=/opt/zig-cache && /opt/zig/zig init && /opt/zig/zig build)

# The tests write to these as any user.
chmod -R a+rwX /opt/nuget /opt/rails /opt/zig-cache /opt/composer-cache
