# Issues 83, 240 and 107 checked on release 0.4.0 (Linux)

The three small faults I found while checking 0.4.0 are fixed and pushed to `check/issues-0.4.0`, with no pull request. Each fix has a test that failed before it and passes now. I haven't rechecked the fixes on screen in a release build. Clippy on `ide-gpui` and the related tests pass; I didn't run the full workspace tests.

## Can the issues be closed?
- **#240: yes, if Linux is enough.** The issue asks for macOS, which I didn't try.
- **#83: not yet.** It needs the first fix below in a release.
- **#107: your call.** Every listed refactoring was run, and the one that failed is fixed on the branch. The issue also asks for a separate bug issue for each failure, and for a person to tick the steps.

## Fixes

| Commit | Fault in 0.4.0 |
|---|---|
| `bf90d3e4` | A remote file with unsaved text when the connection dropped could never be saved after Reconnect. |
| `1a01508d` | After Extract Method in Java, the rename landed on `String` instead of the new method. |
| `6d707c9e` | Search Everywhere stayed open when Go to File was opened over it. |

## #83 Remote development
- **Works:**
  - opening a folder over SSH, editing and saving a file
  - the Ports window listing port 8765 and forwarding it
  - Reconnect bringing back the running program, its console and the forwarded port
  - the trust question coming before anything runs on the host
  - Reopen in Container
- **Not tried:** password login, a key with a passphrase, WSL, a Windows host, and editing a file inside the container.

## #240 Ruby coverage
- **Missing simplecov:** the app offers `bundle add simplecov --group test`. Install ran it and then started the covered run.
- **All tests:** 95% overall, `library.rb` 100%.
- **One Minitest test:** `library.rb` 88%, with lines 30 and 31 red, matching SimpleCov's own data.
- The repository's real SimpleCov test also passes.

## #107 Refactorings

| Action | Java | Kotlin | Rust | Go |
|---|---|---|---|---|
| Extract Variable | works | works | works | works |
| Extract Constant | works | not offered | works | works |
| Extract Method | works, rename fault (fixed) | not offered | works | works |
| Inline variable | works | works | works | not tried |
| Inline method | works within a class¹ | not offered | not tried | works² |
| Safe Delete | works | works | – | – |
| Extract Interface | works | works | – | – |
| Change Signature | works | works | – | – |
| Move class | works | not offered | – | – |
| Pull Members Up | works | not supported | – | – |
| Push Members Down | works | not tried | – | – |

"–" means the issue doesn't ask for it.

¹ For the three calls I tried to methods of another class, the Java server offers Inline but changes nothing, and the app says "nothing to change".
² gopls indents the second inlined line wrongly; its command-line tool does the same.

- **Compiling:** the Java and Kotlin results I compiled all built: Safe Delete (Java), Extract Interface, Change Signature, Move, Pull Up and Push Down. I didn't compile the Extract and Inline results.
- **Undo:** one undo reverts a refactoring, except that typing a new name after an Extract makes it two steps.
- **Local History:** Show History, Revert, undoing the revert, and Recent Changes all work.

## Differences from the documentation (not changed)
- **Go to Line** has no Ctrl shortcut on Linux. The docs say Ctrl+G, but that adds the next occurrence.
- **Coverage page:** it describes percentages in the Project view and an action "Run Context Configuration with Coverage"; I found neither.
- **SSH page:** it describes a port entry field that the Ports window doesn't have.
