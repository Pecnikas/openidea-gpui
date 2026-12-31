#!/usr/bin/env bash
# Downloads a Gradle version and every dependency of a Gradle project into the Gradle user home,
# so that a later import of the project needs no network. Only this download is retried: Maven
# Central answers 429 (Too Many Requests) now and then.
# usage: download-gradle-dependencies.sh <project dir> <gradle version>
set -euo pipefail

project=$1 version=$2
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir "$work/wrapper"
touch "$work/wrapper/settings.gradle"
cp -r "$project" "$work/project"
cat > "$work/download.init.gradle" <<'GRADLE'
allprojects {
    tasks.register("downloadDependencies") {
        def files = provider { configurations.findAll { it.canBeResolved }.collect { it.incoming.files } }
        doLast { files.get().each { it.files } }
    }
}
GRADLE

download() {
    (cd "$work/wrapper" && gradle --no-daemon -q wrapper --gradle-version "$version") &&
        (cd "$work/project" && "$work/wrapper/gradlew" --no-daemon -q -I "$work/download.init.gradle" downloadDependencies)
}

tries=5
for try in $(seq "$tries"); do
    if download; then
        exit 0
    fi
    echo "Download $try of $tries failed."
    [ "$try" = "$tries" ] || sleep $((try * 15))
done
exit 1
