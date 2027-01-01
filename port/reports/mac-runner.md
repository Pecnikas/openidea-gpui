# Issues 240, 281, 282 and 102 checked on GitHub's Mac runner (1 January)

macos-15 (macOS 15.8.3, Xcode 16.4). Done by a separate session through a temporary workflow on
`check/mac-runner` (never merged); the scripts and the throwaway test are kept in `port/mac-check-2027-01-01/`.

| Issue | Result | Evidence |
|---|---|---|
| #240 Ruby coverage on screen | works in the 0.4.0 release app: SimpleCov missing → Install → covered run 95% (40/42 lines), one test 88% with lines 30–31 red | pictures in runs 53112467918 and 53112955953, looked at again before closing |
| #281 debug on a simulator | stops in a view's `body` (lines 5 and 9); Stop ends the session in 0.9 s and 2.0 s, and the app is gone from `launchctl` and `ps` | run 53106646097, `main` code; unit tests pass in the CI of PR 704 |
| #282 sourcekit-lsp for Xcode projects | notice with the install hint and Check Again, `buildServer.json`, index build in 20 s, Go to Declaration across files; the setting off builds nothing | same run; unit tests pass in the CI of PR 704 |
| #102 swipe | a swipe event (`NSEventTypeSwipe`) goes back and forward over three files; a two-finger horizontal scroll does nothing | run 53112467918, synthetic events, no real trackpad |

Closed: 240, 281, 282 and the epics 246 and 287.

Open in #102: its step 4 asks for a two-finger swipe. macOS probably sends that as scrolling in its default
setting, and GPUI only handles the swipe event.

Found on the way: the tab of the selected result is hidden in the Coverage window at its default width
(branch `fix/coverage-selected-tab`).
