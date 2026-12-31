# usage: load.sh <seconds> <at a time> <display> <binary> <test>: repeats one test under load
S=/tmp/claude-0/s/548377404042/scratchpad; D=$S/load$3; rm -rf $D; mkdir -p $D; cd /home/user/train/crates/ide-gpui
Xvfb :$3 -screen 0 1280x1024x24 -nolisten tcp >/dev/null 2>&1 & V=$!; sleep 1; export DISPLAY=:$3; end=$((SECONDS+$1)); W=()
for w in $(seq $2); do ( n=0; while [ $SECONDS -lt $end ]; do n=$((n+1)); if $4 $5 > $D/$w.log 2>&1; then echo ok; else echo fail; cp $D/$w.log $D/fail-$w-$n.txt; fi; done > $D/$w.count ) & W+=($!); done 2>/dev/null
wait "${W[@]}" 2>/dev/null; kill $V; echo "$(cat $D/*.count | grep -c ok) ok, $(cat $D/*.count | grep -c fail) failed"; cat $D/fail-*.txt 2>/dev/null | grep -A1 panicked | grep -v "^--" | sed -E 's/\([0-9]+\)//' | sort | uniq -c
