# OpenIDEA Editor for Unity

Unity package `com.openidea.ide`: lists [OpenIDEA](https://github.com/Pecnikas/openidea-gpui) under
**Preferences › External Tools › External Script Editor**, opens scripts in it, generates and updates
the `.slnx` / `.csproj` files its C# language server reads, and lets OpenIDEA refresh, play, pause and step the
running Editor.

## Install

OpenIDEA brings this package along: **Add or Update OpenIDEA Package**, in the menu of the toolbar's Unity icon, puts
it into the project as the embedded package `Packages/com.openidea.ide`. Commit the folder with the project. Nothing
is downloaded.

Then pick OpenIDEA under **Preferences › External Tools › External Script Editor**. See
[Unity](https://github.com/Pecnikas/openidea-gpui/blob/main/docs/en/languages/unity.mdx) in the OpenIDEA documentation for the rest.

`.openidea-package.json` lists the files as OpenIDEA wrote them. By it a later version knows which files it may replace
or remove, and asks first when one was changed. Unity ignores the file.

## Connection to the Editor

While OpenIDEA is the selected External Script Editor, the package listens on UDP port
`56000 + <Unity's process id> % 1000 + 2`, on the loopback interface only. It speaks the protocol of Unity's
Visual Studio Editor package (`Ping`, `Play`, `Stop`, `Pause`, `Unpause`, `Refresh`, `Version`, `ProjectPath`)
with two messages of its own:

- `Step` (1000) advances one frame in Play mode.
- `State` (1001) is answered with the words that apply: `playing`, `paused`, `compiling`, `errors` (the scripts
  don't compile).

`Refresh` follows Unity's Auto Refresh preference, unless its value is `force`.

When the port is not available for 10 seconds, because another program uses it or the system reserved it, the
package says so once in the Console and keeps trying. Restarting Unity gives it another port.

## License

App-owned code is under the Apache-2.0 license. The project generator and the connection are adapted
from Unity's Visual Studio Editor package (MIT); see [Third Party Notices](Third%20Party%20Notices.md).

## Development

The sources are in [`toolkits/unity/editor`](https://github.com/Pecnikas/openidea-gpui/tree/main/toolkits/unity/editor)
of the OpenIDEA GPUI repository. `Tests~` stays there; it builds the package against a small stub of the UnityEditor API
and checks it with the .NET SDK, without Unity:

```bash
dotnet run --project Tests~
dotnet build Tests~/Unity7
```

The second command compiles the branches for Unity 6.5 and later and for Unity's own MSBuild project
generation, which the checks leave out. `Tests~/Expected` holds the project files Unity generates for
`fixtures/unity-app`; the first check compares the package's output with them.

A change of the package needs a higher `version` in `package.json`: by it OpenIDEA offers the update. A new file is
also listed in `crates/ide-workspace/src/unity/package/files.rs`.
