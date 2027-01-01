open_file() { echo "open $project/$1" >> "$w/commands"; sleep 3; }
quiet() { local i; for i in 1 2 3; do d clicktext "Don't Show Again for This Project" || break; sleep 1; done; }
where() { ask get_current_file | head -c 300 | tr '\n' ' '; echo; }

menu Run "Run with Coverage"
see "Install runs" 30
pic coverage-without-simplecov
d clicktext Install
see "Coverage of" 90
open_file lib/shelf/library.rb
quiet
sleep 8
d click 1202 197
sleep 1
d click 1154 662
sleep 1
pic all-tests

# One test only, from its gutter mark: lines that no other test covers turn red.
open_file test/library_test.rb
sleep 3
quiet
pic test-file
d click 359 371; sleep 2
pic gutter-menu
d click 474 454
sleep 12
open_file lib/shelf/library.rb
sleep 10
pic one-test
d move 500 400
# The run window goes, the end of library.rb shows.
d click 1154 662; sleep 1
d click 1202 197; sleep 1
pic one-test-end

