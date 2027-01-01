#!/bin/bash
# prints the slowest units of the newest cargo --timings report
f=$(ls -t target/cargo-timings/*.html | head -1)
sed -n '/^const UNIT_DATA = /,/^\];/p' "$f" | sed 's/^const UNIT_DATA = //; s/^\];/]/' |
  jq -r 'sort_by(-.duration)[:30][] | "\(.start|floor)\t\(.duration|floor)\t\(.name) \(.target // "") \(.mode)"'
