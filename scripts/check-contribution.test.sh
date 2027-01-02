#!/bin/bash
# Checks what scripts/check-contribution.pl says about the lines of a commit; ci.yml runs it.
set -euo pipefail
check=$(cd "$(dirname "$0")" && pwd)/check-contribution.pl
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
cd "$dir"
git init -q
git config user.name Test
git config user.email test@example.com

failed=0
# The bytes of a word in Cyrillic and the address of the other project: this file follows the rules too.
word=$(printf '\320\277\321\200\320\270\320\262\320\265\321\202')
upstream=l0ng-""ai/openidea
# expect <part of the answer, or nothing for none> <what the change is>
expect() {
  local got
  git add -A
  got=$(perl "$check" staged 2>&1) || true
  if [ -n "$1" ] && [[ $got != *"$1"* ]] || { [ -z "$1" ] && [ -n "$got" ]; }; then
    echo "::error::check-contribution.pl: $2: expected '$1', got '$got'"
    failed=1
  fi
  git reset -q --hard
  git clean -qfd
}

mkdir -p src docs/zh
printf 'fn a() {}\n    // %s\nfn b() {}\n' "$word" > src/old.rs
printf '# https://github.com/%s\n' "$upstream" > src/link.sh
printf '%s\n' "$word" > docs/zh/page.md
printf 'let s = "%s";\n' "$word" > src/text.rs
git add -A
git commit -q -m base

expect "" "nothing"
echo "// $word" > src/new.rs
expect "src/new.rs:1: write it in English" "a new comment"
mkdir docs/en
printf 'fine\n\n%s\n' "$word" > docs/en/page.md
expect "docs/en/page.md:3: write it in English" "a new page"
echo "// https://github.com/$upstream" > src/new.rs
expect "src/new.rs:1: refers to the project" "a new link"
echo "let s = \"$word\";" > src/new.rs
expect "" "a string"

git mv src/old.rs src/renamed.rs
expect "" "a renamed file"
git mv src/old.rs src/renamed.rs
echo "// $word, $word" >> src/renamed.rs
expect "src/renamed.rs:4: write it in English" "a renamed file with a new comment"
git mv src/link.sh src/other.sh
expect "" "a renamed file with a link"
printf 'fn a() {}\nfn b() {}\n' > src/old.rs
printf '// %s\n' "$word" > src/part.rs
expect "" "a comment that moved to another file"
mkdir docs/en
git mv docs/zh/page.md docs/en/page.md
expect "docs/en/page.md:1: write it in English" "a translation that became a page"

[ "$failed" = 0 ] && echo "check-contribution.pl answers as expected"
exit "$failed"
