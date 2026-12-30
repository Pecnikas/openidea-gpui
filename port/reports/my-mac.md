#281, Debug on My Mac: works on GitHub's macOS runner and is ready for the user to try. Branch feature/my-mac-debug, head 1e89049df3 (origin/main 74423a290a merged, pushed). No PR, nothing posted on the issue.

BEFORE
- This app: Debug with My Mac chosen refused ("Select an iOS simulator..."); a Mac-only scheme refused in the host.
- Upstream (l0ng-ai main): the simulator only; the Mac branch ignores the wait flag, so Debug there is a plain run without a debugger (read from the code, not run).

HOW IT WORKS NOW
- The run only builds (xcodebuild ... -destination platform=macOS build, in the Run window). lldb-dap then LAUNCHES the program at TARGET_BUILD_DIR/EXECUTABLE_PATH from the build settings. Launch, not attach: breakpoints are set before the first line, and nothing has to hold the app.
- Apps and command-line tools. Plain Run of a command-line tool scheme works now too; before, it said "The scheme builds no application".
- Arguments, environment, env files, working folder and the /tmp, /var, /etc source map are passed. Program output is in the Debug console.
- Stop: LLDB catches SIGTERM by default, which would freeze the app until it is killed 10 s later. The launch tells it to pass the signal on.
- Errors with what to do (English and Russian): scheme not for macOS, Mac Catalyst, iPad app on the Mac, unsigned, broken signature, hardened runtime without get-task-allow, Developer Mode off, debugging refused, no lldb-dap, failed build. No signing or system setting is changed. Catalyst and Designed for iPad are not debugged; the message says so.
- New: fixtures/xcode-mac (MacDemo app in Swift/ObjC/C, mac-tool, iPhone-only PhoneDemo), docs en + zh, changelog line.

TESTS
- Real Mac (macos-15 arm64), run 52777967437 on 69043fa324, i.e. before the last merge, which brought only Java/Maven changes: "test result: ok. 3 passed; 0 failed ... finished in 84.32s". Covers: stops in Swift (App.init), ObjC and C; arguments, environment, folder; Stop at a breakpoint and while running, no process left; a second Debug; the tool; the iPhone-only message. The first run (52768620233) had 1 of 3 failing because of a race in my test (it read the old stop right after Resume); I fixed the test, not the app code. Both allowed runs are used.
- These three tests are in tests/xcode_mac_e2e.rs and are NOT #[ignore]d, unlike xcode_e2e.rs: the workflow does not run ignored tests. They will also run in the nightly macOS job and on any contributor's Mac with Xcode.
- I removed the old e2e test that expected the refusal.
- Linux with stand-in tools, tests/xcode_mac.rs on the head: "ok. 3 passed; 0 failed". Covers build arguments, launch, Debug again, Stop, Rerun, closing the project, the errors, Stop during the build, the question when a Run is still going.
- Throwaway check, not committed: the same flow with real lldb-dap 18 and a C program on Linux. First-line breakpoint hit, Stop took 54 ms held and 27 ms running, no process left.
- On the head: fmt and workspace clippy clean; ide-run lib 292 passed; ide-dap 450 passed; ide-gpui swift 10 passed, run 78 passed; ide-gpui lib 2292 passed, 2 failed (both on your brief's container list).
- Whole suites, run before the merge: ide-run + ide-host 3137 passed, 3 failed (all on the container list); ide-gpui without `everything` 4412 passed, 16 failed: 2 on the container list, 12 rust-analyzer tests (it is not installed here), and 2 that fail the same way on unmodified origin/main (attach_to_process_lists..., with the lldb-dap 18 I installed; gradle_init_scripts, Maven Central 429).

ONLY A USER'S MAC CAN SHOW
- The permission dialog, Developer Mode off, and a real hardened app without get-task-allow. Those messages are tested only with stand-in tools, so LLDB's real wording may differ.
- Signing with a real team, a visible window coming to the front, and the simulator flow, whose waiting code I changed: Linux unit tests only, xcode_e2e.rs was not run.

NOTICED, NOT CHANGED
- The shared lldb-dap server is not used by this app's simulator Debug: debug/xcode.rs never sends the __openideaXcodeAttach flag that ide-dap looks for. Each simulator session starts its own lldb-dap.
- With Xcode's debug dylib, the Debug console starts with about 14 "PreviewsAgentExecutorLibrary" lines from the system.

CHECK LIST FOR THE USER (Xcode 16 or newer)
1. On the branch run `cargo run -p ide-gpui`, open the folder fixtures/xcode-mac and trust it. You see the configurations MacDemo, PhoneDemo and mac-tool.
2. Choose MacDemo, and My Mac as the destination in the toolbar. The toolbar shows "My Mac".
3. Click in the gutter at line 7 of MacDemo/MacDemoApp.swift (`let greeting`), at `return text;` in Greeter.m and at `return sum;` in checksum.c. Three red dots.
4. Press Debug. The build runs in the Run window, then the program stops at line 7 before any window opens. If macOS asks for Developer Tools Access, allow it.
5. Press Resume three times. It stops in Greeter.m, then in checksum.c, then the app window opens. The Debug console shows "arguments: --name|Ada Lovelace", "GREETING: from the scheme" and "Hello, Mac!".
6. Click the button in the app, then press Stop. The console shows "clicked 1"; on Stop the window closes within a second or two and mac-demo is gone from Activity Monitor.
7. Choose mac-tool, put a breakpoint at `int count` in mac-tool/main.m, press Debug, then Resume. It stops in main, then prints "2 arguments" and "waiting for Stop"; Stop ends it.
8. Choose PhoneDemo with My Mac and press Debug. Nothing starts; a message says that the scheme does not build for macOS and to choose a simulator. If you have time, then choose a simulator and Debug again: the iPhone app should start there.
