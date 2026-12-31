# The fixes of PR 685 seen on screen in a release build

All the steps worked on screen, in release builds of the app and `openidea-server` from commit `77230da8e1` (origin/main). The server on the test host was byte-identical to the one I built, so it was not the one from 0.4.0.

| Step | Result | What I saw |
|---|---|---|
| 1. Release build of app and server | **worked** | Both built. One setting differs from the shipped profile, see below. |
| 2a. #83: open a remote folder, edit and save | **worked** | The edit was in `server.py` on the host after saving. |
| 2b. #83: unsaved text, drop, Reconnect, save, with the server still running | **worked** | The server process was the same before and after. The text stayed in the editor and reached the file on the host. |
| 2c. #83: the same, with the server process restarted | **worked** | I stopped the server while the connection was down, and Reconnect started a new one. The text reached the file on the host. |
| 2d. #83: Ports window after Reconnect | **worked** | Port 8765 was listed both for a program that kept running through the drop and for one started after the Reconnect. |
| 3. Java Extract Method with two `String` parameters | **worked** | The in-place rename landed on the new method. Typing `registerOrder` changed the method and its call, and the project compiled with Maven. |
| 4. Go to File and Search Everywhere, both ways round | **worked** | Only the newly opened popup stayed, and one Escape closed it. |
| 5. Screenshots | **done** | I checked them all and sent the user four. |

- **Build setting:** I compiled the app's own crate with 16 codegen units instead of 1. With the shipped setting, the first build ran out of memory and the second hit the two-hour limit. The optimisation level and thin LTO are unchanged, and the server was built with the shipped settings.
- **Program stops with the server:** in 2c the program started from the IDE ended when I stopped the server process, so I had to run it again. In 2b it kept running through the drop.
- **Not tried:** password login, key passphrase, WSL, a Windows host and editing in a container.

I changed no code and touched no issues or pull requests. Everything I started is stopped. A 12 GB swap file I made for the build, `/swap.oi`, is still in this temporary container because a safety check blocked deleting it. It is not in the repository and will go away with the container.
