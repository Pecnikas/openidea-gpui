#!/usr/bin/env bash
# Usage: scripts/mutants/run.sh [crate | tier] [--files part,part] [--first filter] [--sample n] [--matrix]
#        scripts/mutants/run.sh --clean
# Changes the code in small ways ("mutants") and looks whether a test notices. Without a name: the code that differs
# from the base branch. Needs Docker; nothing of the changed code runs outside a container.
# docs/en/contribute/testing/mutants.mdx explains it.
#
# MUTANTS_BASE         the branch the diff is taken against (default: origin/HEAD, else origin/main)
# MUTANTS_WORKERS      containers at once (default: from the CPUs and memory Docker has)
# MUTANTS_IMAGE_BASE   base image (default: that of the Dockerfile)
# MUTANTS_DOCKER_ARGS  more arguments for the two steps that use the network, such as a proxy
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
repo=$(git -C "$here" rev-parse --show-toplevel)
cd "$repo"
prefix=openidea-mutants

if [ -n "$(docker ps -q --filter "name=^$prefix-")" ]; then
  echo "another run is at work; two would share the volumes" >&2
  exit 1
fi
if [ "${1:-}" = --clean ]; then
  docker volume ls -q --filter "name=^$prefix-" | while read -r volume; do docker volume rm "$volume"; done
  exit
fi
select=diff
case "${1:-}" in "" | -*) ;; *) select=$1; shift ;; esac

out=$repo/target/mutants/$select
rm -rf "$out"
mkdir -p "$out"
git ls-files -z -co --exclude-standard > "$out/files"

base=
if [ "$select" = diff ]; then
  base=${MUTANTS_BASE:-$(git symbolic-ref -q --short refs/remotes/origin/HEAD || echo origin/main)}
  base=$(git merge-base "$base" HEAD)
  # A copy of the index knows new files too, and leaves the real one alone.
  cp "$(git rev-parse --git-path index)" "$out/index"
  GIT_INDEX_FILE=$out/index git add --intent-to-add --all
  GIT_INDEX_FILE=$out/index git -c diff.noprefix=false -c diff.mnemonicPrefix=false \
    diff --no-ext-diff --no-color "$base" -- '*.rs' > "$out/changes.diff"
  rm "$out/index"
fi

rust=$(sed -n 's/^rust *= *{ *version *= *"\([^"]*\)".*/\1/p' mise.toml)
# shellcheck disable=SC2086
docker build -q ${MUTANTS_DOCKER_ARGS:-} --build-arg RUST="$rust" \
  ${MUTANTS_IMAGE_BASE:+--build-arg BASE="$MUTANTS_IMAGE_BASE"} -t "$prefix" "$here" > /dev/null
image=$(docker image inspect -f '{{.Id}}' "$prefix")
safe=(--network none --cap-drop ALL --security-opt no-new-privileges -v "$repo:/repo:ro")
# Only downloads: no code of the repository runs in the step that has the network.
# shellcheck disable=SC2086
docker run --rm ${MUTANTS_DOCKER_ARGS:-} --cap-drop ALL --security-opt no-new-privileges -v "$repo:/repo:ro" \
  -v "$prefix-cargo:/cargo" --entrypoint cargo -w /repo "$image" fetch --locked --quiet

# The plan and the report read code and results and run none of it, so they may write to target/mutants.
own=(--rm "${safe[@]}" --user "$(id -u):$(id -g)" -e HOME=/tmp -v "$prefix-cargo:/cargo:ro" -v "$repo/target/mutants:/out")
docker run "${own[@]}" "$image" plan --out "/out/$select" --select "$select" "$@"
count=$(wc -l < "$out/mutants.txt")
[ "$count" -gt 0 ] || { echo "nothing to do"; exit 0; }

cpus=$(docker info -f '{{.NCPU}}') memory=$(($(docker info -f '{{.MemTotal}}') / 1024 / 1024 / 1024))
workers=${MUTANTS_WORKERS:-}
if [ -z "$workers" ]; then
  # Most of a mutant's time is one rustc or one linker, so a worker for each CPU keeps the machine busy.
  workers=$cpus fit=$(((memory - 1) / $(cat "$out/memory")))
  [ "$workers" -le "$fit" ] || workers=$fit
fi
[ "$workers" -le "$count" ] || workers=$count
[ "$workers" -ge 1 ] || workers=1
threads=$((cpus / workers))
[ "$threads" -ge 1 ] || threads=1

commit=$(git rev-parse HEAD)
[ -z "$(git status --porcelain)" ] || commit="$commit with uncommitted changes"
cat > "$out/header.json" <<END
{"commit": "$commit", "base": "${base:-none}", "rust": "$rust", "image": "${image#sha256:}",
 "Cargo.lock": "$(git hash-object Cargo.lock)", "workers": $workers, "threads": $threads, "cpus": $cpus, "started": "$(date -u +%FT%TZ)"}
END

# A full machine ends the whole run, so every container has a limit.
box=("${safe[@]}" --pids-limit 4096 --memory "$((memory * 9 / 10))g" -v "$prefix-cargo:/cargo:ro" -v "$out:/input:ro")
docker run --rm --name "$prefix-build-$$" "${box[@]}" -v "$prefix-work-0:/work" "$image" build --threads "$cpus"
for ((i = 1; i < workers; i++)); do
  docker run --rm --name "$prefix-copy-$$" "${safe[@]}" -v "$prefix-work-0:/from:ro" -v "$prefix-work-$i:/work" "$image" copy
done

names=()
finish() {
  trap - EXIT
  for i in "${!names[@]}"; do
    docker stop -t 20 "${names[$i]}" > /dev/null 2>&1 || true
    docker cp -q "${names[$i]}:/results/results.jsonl" "$out/worker-$i.jsonl" 2> /dev/null || true
    docker logs "${names[$i]}" > "$out/worker-$i.log" 2>&1 || true
    docker rm -f "${names[$i]}" > /dev/null 2>&1 || true
  done
  docker run "${own[@]}" "$image" report --out "/out/$select"
  echo "All survivors: $out/summary.md"
}
trap finish EXIT
trap 'exit 130' INT TERM
echo "$workers workers with $threads threads each"
for ((i = 0; i < workers; i++)); do
  names+=("$prefix-$$-$i")
  # The container is thrown away. Its volume keeps the copy of the sources and what cargo built, for the next run.
  docker run -d --name "${names[$i]}" "${box[@]}" -v "$prefix-work-$i:/work" \
    "$image" work --worker "$i" --workers "$workers" --threads "$threads" > /dev/null
done
for name in "${names[@]}"; do docker logs -f "$name" 2>&1 & done
docker wait "${names[@]}" > /dev/null
