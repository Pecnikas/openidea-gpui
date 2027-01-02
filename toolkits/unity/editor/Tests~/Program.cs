// Runs the package against the stubs: `dotnet run --project toolkits/unity/editor/Tests~`.
// Exit code 0 when every check passes.
using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Net;
using System.Net.Sockets;
using System.Runtime.CompilerServices;
using System.Text.Json;
using OpenIdea.Unity.Editor;
using Unity.CodeEditor;
using UnityEditor;
using UnityEditor.Compilation;
using UnityEditor.PackageManager;
using UnityEngine;
using Assembly = UnityEditor.Compilation.Assembly;

static class Program
{
	static readonly string PackageRoot = Path.GetFullPath(Path.Combine(AppContext.BaseDirectory, "../../../.."));
	// The files OpenIDEA's fixtures/unity-app checks in, as Unity generates them for that project.
	static readonly string Fixture = Path.Combine(PackageRoot, "Tests~", "Expected");
	// Everything the checks write goes under this folder, deleted when they finish.
	static readonly string Scratch = Path.Combine(Path.GetTempPath(), "openidea-unity-" + Guid.NewGuid().ToString("N"));
	static int s_Failures;

	static string NewScratchFolder() => Directory.CreateDirectory(Path.Combine(Scratch, Guid.NewGuid().ToString("N"))).FullName;

	static int Main()
	{
		try
		{
			return RunAll();
		}
		finally
		{
			// Never let a cleanup error replace the result.
			if (Directory.Exists(Scratch))
				Directory.Delete(Scratch, true);
		}
	}

	static int RunAll()
	{
		// A home without VS Code, so the developer's own extensions never leak into the output.
		Environment.SetEnvironmentVariable("HOME", NewScratchFolder());
		Run(nameof(GeneratesTheFixtureProjects), GeneratesTheFixtureProjects);
		Run(nameof(PreservesExternalProjectsWhenMigratingToSlnx), PreservesExternalProjectsWhenMigratingToSlnx);
		Run(nameof(DeclaresTheUnity7VersionSymbol), DeclaresTheUnity7VersionSymbol);
		Run(nameof(UpdatesOnlyTheAffectedProjectWhenAScriptIsAdded), UpdatesOnlyTheAffectedProjectWhenAScriptIsAdded);
		Run(nameof(ListsUnityAnalyzersAndSourceGenerators), ListsUnityAnalyzersAndSourceGenerators);
		Run(nameof(ListsTheVsCodeUnityExtensionsAnalyzers), ListsTheVsCodeUnityExtensionsAnalyzers);
		Run(nameof(PicksTheNewestVsCodeUnityExtensionByVersion), PicksTheNewestVsCodeUnityExtensionByVersion);
		Run(nameof(KeepsTheUncPrefixWhenCollapsingSeparators), KeepsTheUncPrefixWhenCollapsingSeparators);
		Run(nameof(FindsAppImagesInAnyCaseAndSkipsUnreadableFolders), FindsAppImagesInAnyCaseAndSkipsUnreadableFolders);
		Run(nameof(LeavesPackageScriptsOutUnlessTheirKindIsTicked), LeavesPackageScriptsOutUnlessTheirKindIsTicked);
		Run(nameof(RegistersAndRecognizesInstallations), RegistersAndRecognizesInstallations);
		Run(nameof(ReadsTheInstallFolderFromAnUninstallEntry), ReadsTheInstallFolderFromAnUninstallEntry);
		Run(nameof(BuildsTheApplicationArguments), BuildsTheApplicationArguments);
		Run(nameof(ReadsAndWritesMessages), ReadsAndWritesMessages);
		Run(nameof(ListensOnLoopbackWhileOpenIdeaIsSelected), ListensOnLoopbackWhileOpenIdeaIsSelected);
		Run(nameof(AnswersAndRunsCommands), AnswersAndRunsCommands);
		Run(nameof(RefreshesAsUnityPreferencesSay), RefreshesAsUnityPreferencesSay);
		Run(nameof(RefreshesWhenAutoRefreshHasNoPreference), RefreshesWhenAutoRefreshHasNoPreference);
		Run(nameof(ReleasesThePortForAReloadAndBindsAgain), ReleasesThePortForAReloadAndBindsAgain);
		Run(nameof(WaitsForAPortInUse), WaitsForAPortInUse);
		Run(nameof(EveryPackageAssetHasAMetaFile), EveryPackageAssetHasAMetaFile);
		Console.WriteLine(s_Failures == 0 ? "all checks passed" : $"{s_Failures} check(s) failed");
		return s_Failures == 0 ? 0 : 1;
	}

	static void Run(string name, Action check)
	{
		try
		{
			check();
			Console.WriteLine($"ok   {name}");
		}
		catch (Exception exception)
		{
			s_Failures++;
			Console.WriteLine($"FAIL {name}: {exception.Message}");
		}
	}

	static void Check(bool condition, string message)
	{
		if (!condition)
			throw new Exception(message);
	}

	static readonly string[] Defines = "UNITY_6000_0_62;UNITY_6000_0;UNITY_6000;UNITY_5_3_OR_NEWER;UNITY_EDITOR;UNITY_EDITOR_64;UNITY_EDITOR_OSX;UNITY_STANDALONE_OSX;UNITY_STANDALONE;ENABLE_MONO;NET_STANDARD_2_1;NET_STANDARD;NET_UNITY_4_8;DEBUG;TRACE".Split(';');

	/// <summary>A fresh project folder named like the fixture, described to the stubs as the fixture's three assemblies.</summary>
	static string NewProject(ScriptCompilerOptions options = null)
	{
		var root = Path.Combine(NewScratchFolder(), "unity-app");
		Directory.CreateDirectory(Path.Combine(root, "Assets"));
		Application.dataPath = Path.Combine(root, "Assets");
		string Managed(string path) => Path.Combine(root, "UnityStubs", "Managed", path);
		options = options ?? new ScriptCompilerOptions { RoslynAnalyzerDllPaths = new[] { Managed("Analyzers/Microsoft.Unity.Analyzers.dll") } };

		var engine = new[] { Managed("NetStandard/netstandard.dll"), Managed("UnityEngine/UnityEngine.CoreModule.dll") };
		Assembly Make(string name, string[] sources, Assembly[] references, string[] compiled) =>
			new Assembly(name, "Library/ScriptAssemblies/" + name + ".dll", sources, Defines, references, compiled, AssemblyFlags.None, options, "");

		var core = Make("Game.Core", new[] { "Assets/Core/Health.cs" }, new Assembly[0], engine);
		var game = Make("Assembly-CSharp", new[] { "Assets/Scripts/PlayerController.cs", "Assets/Scripts/Spawner.cs" }, new[] { core }, engine);
		var editor = Make("Assembly-CSharp-Editor", new[] { "Assets/Editor/PlayerControllerEditor.cs" }, new[] { game, core },
			engine.Append(Managed("UnityEditor/UnityEditor.CoreModule.dll")).ToArray());
		CompilationPipeline.Editor = new[] { game, editor, core };
		AssetDatabase.AllAssetPaths = CompilationPipeline.Editor.SelectMany(a => a.sourceFiles).ToArray();
		PackageInfo.All.Clear();
		return root;
	}

	static IGenerator NewGenerator() => new SdkStyleProjectGeneration();

	/// <summary>
	/// The fixture reproduces the Visual Studio Editor package's output with paths relative to the project;
	/// only its version stamp may differ.
	/// </summary>
	static string Comparable(string text, string root = null) => string.Join("\n", text.Replace("\r\n", "\n")
		.Replace(root == null ? "\0" : root + "/", "").Split('\n')
		.Where(line => !line.Contains("<UnityProjectGeneratorVersion>") && !line.Contains("<ProjectTypeGuids>")));

	static string FirstDifference(string expected, string actual)
	{
		var e = expected.Split('\n');
		var a = actual.Split('\n');
		var i = 0;
		while (i < e.Length && i < a.Length && e[i] == a[i])
			i++;
		return $"line {i + 1}:\n  expected: {(i < e.Length ? e[i] : "<end>")}\n  actual:   {(i < a.Length ? a[i] : "<end>")}";
	}

	static void GeneratesTheFixtureProjects()
	{
		var root = NewProject();
		File.WriteAllText(Path.Combine(root, "unity-app.sln"), "");
		NewGenerator().Sync();

		foreach (var name in new[] { "unity-app.slnx", "Assembly-CSharp.csproj", "Assembly-CSharp-Editor.csproj", "Game.Core.csproj" })
		{
			var expected = Comparable(File.ReadAllText(Path.Combine(Fixture, name)));
			var actual = Comparable(File.ReadAllText(Path.Combine(root, name)), root);
			Check(expected == actual, $"{name} differs from the fixture at {FirstDifference(expected, actual)}");
		}
		Check(!File.Exists(Path.Combine(root, "unity-app.sln")), "the .sln next to the .slnx was not removed");
		Check(!Directory.Exists(Path.Combine(root, ".vscode")), "wrote .vscode");
	}

	/// <summary>
	/// A hand-maintained .sln may list projects outside the Unity root. Moving to .slnx must keep them,
	/// or the first sync silently drops the user's solution entries.
	/// </summary>
	static void PreservesExternalProjectsWhenMigratingToSlnx()
	{
		var root = NewProject();
		var legacy = Path.Combine(root, "unity-app.sln");
		File.WriteAllText(legacy, string.Join("\r\n", new[]
		{
			"Microsoft Visual Studio Solution File, Format Version 12.00",
			"# Visual Studio 15",
			"Project(\"{FAE04EC0-301F-11D3-BF4B-00C04F79EFBC}\") = \"External\", \"tools\\External.csproj\", \"{11111111-1111-1111-1111-111111111111}\"",
			"EndProject",
			"Project(\"{2150E333-8FDC-42A3-9474-1A3956D46DE8}\") = \"Docs\", \"Docs\", \"{22222222-2222-2222-2222-222222222222}\"",
			"EndProject",
			"Global",
			"EndGlobal",
			"",
		}));

		NewGenerator().Sync();

		var solutionFile = Path.Combine(root, "unity-app.slnx");
		var solution = File.ReadAllText(solutionFile);
		Check(solution.Contains("External.csproj"), "the external project was dropped when the .sln became .slnx:\n" + solution);
		Check(!solution.Contains("Docs"), "a solution folder was written as a project:\n" + solution);
		Check(!File.Exists(legacy), "the .sln next to the .slnx was not removed");

		// Later syncs have no .sln to read: the .slnx itself must keep the project.
		NewGenerator().Sync();
		Check(File.ReadAllText(solutionFile) == solution, "the next sync changed the migrated .slnx:\n" + File.ReadAllText(solutionFile));
	}

	/// <summary>
	/// Unity 7's project APIs are selected by this symbol. Without the asmdef entry the generator compiles
	/// Unity 7's legacy path against the older assembly APIs, which do not exist there any more.
	/// </summary>
	static void DeclaresTheUnity7VersionSymbol()
	{
		var path = Path.Combine(PackageRoot, "Editor", "OpenIdea.Unity.Editor.asmdef");
		using var document = JsonDocument.Parse(File.ReadAllText(path));
		var found = document.RootElement.GetProperty("versionDefines").EnumerateArray().Any(define =>
			define.GetProperty("name").GetString() == "Unity"
			&& define.GetProperty("expression").GetString() == "7000.0.0a23"
			&& define.GetProperty("define").GetString() == "UNITY_7000_0_A23_OR_NEWER");
		Check(found, "the package does not define UNITY_7000_0_A23_OR_NEWER for Unity 7");
	}

	static void ListsTheVsCodeUnityExtensionsAnalyzers()
	{
		var home = Environment.GetEnvironmentVariable("HOME");
		var extensions = Path.Combine(home, ".vscode", "extensions");
		foreach (var version in new[] { "1.0.5", "1.2.1" })
		{
			var dir = Directory.CreateDirectory(Path.Combine(extensions, $"visualstudiotoolsforunity.vstuc-{version}", "Analyzers"));
			File.WriteAllText(Path.Combine(dir.FullName, "Microsoft.Unity.Analyzers.dll"), "");
		}
		try
		{
			var root = NewProject(new ScriptCompilerOptions());
			NewGenerator().Sync();
			var project = File.ReadAllText(Path.Combine(root, "Assembly-CSharp.csproj"));
			var expected = Path.Combine(extensions, "visualstudiotoolsforunity.vstuc-1.2.1", "Analyzers", "Microsoft.Unity.Analyzers.dll");
			Check(project.Contains($"<Analyzer Include=\"{expected}\" />"), "the extension's analyzer is not listed:\n" + project);
			Check(!project.Contains("vstuc-1.0.5"), "listed an older extension version");
		}
		finally
		{
			Directory.Delete(Path.Combine(home, ".vscode"), true);
		}
	}

	static void PicksTheNewestVsCodeUnityExtensionByVersion()
	{
		string Newest(params string[] versions) =>
			ProjectGeneration.NewestVersion(versions.Select(v => "/ext/visualstudiotoolsforunity.vstuc-" + v));

		Check(Newest("1.9.0", "1.10.0") == "/ext/visualstudiotoolsforunity.vstuc-1.10.0", "1.10.0 must beat 1.9.0");
		Check(Newest("1.2.1", "1.10.0", "1.9.9") == "/ext/visualstudiotoolsforunity.vstuc-1.10.0", "1.10.0 must beat 1.2.1 and 1.9.9");
		Check(Newest("1.2.0-darwin-arm64", "1.1.9") == "/ext/visualstudiotoolsforunity.vstuc-1.2.0-darwin-arm64", "a platform-tagged version");
		Check(Newest("preview", "0.1.0") == "/ext/visualstudiotoolsforunity.vstuc-0.1.0", "a non-version suffix sorts last");
		Check(Newest() == null, "no extension");
	}

	static void KeepsTheUncPrefixWhenCollapsingSeparators()
	{
		string Collapse(string path) => FileUtility.CollapseDoubledWinSeparators(path);
		Check(Collapse(@"\\server\share\dir") == @"\\server\share\dir", "a UNC path");
		Check(Collapse(@"\\server\share\\Game") == @"\\server\share\Game", "doubled separators after the UNC prefix");
		Check(Collapse(@"C:\\Games\\My Game") == @"C:\Games\My Game", "a drive path");
		Check(Collapse(@"\\\\server\share") == @"\\server\share", "four leading separators become a UNC prefix");
		Check(Collapse(@"\\\\\\server\\\share") == @"\\server\share", "longer runs, at the start and inside");
	}

	static void FindsAppImagesInAnyCaseAndSkipsUnreadableFolders()
	{
		var dir = NewScratchFolder();
		foreach (var name in new[] { "OpenIDEA_0.1.59_amd64.AppImage", "openidea.appimage", "notes.txt" })
			File.WriteAllText(Path.Combine(dir, name), "");
		var found = Discovery.AppImages(dir).Select(Path.GetFileName).OrderBy(n => n, StringComparer.Ordinal).ToArray();
		Check(found.SequenceEqual(new[] { "OpenIDEA_0.1.59_amd64.AppImage", "openidea.appimage" }), "found: " + string.Join(", ", found));
		Check(Discovery.AppImages(Path.Combine(dir, "missing")).Length == 0, "a missing folder");

		// Root reads a mode-000 folder anyway, and Windows has no Unix modes.
		if (OperatingSystem.IsWindows() || Environment.IsPrivilegedProcess)
			return;
		var locked = Directory.CreateDirectory(Path.Combine(dir, "locked")).FullName;
		File.SetUnixFileMode(locked, UnixFileMode.None);
		try
		{
			Check(Discovery.AppImages(locked).Length == 0, "an unreadable folder");
		}
		finally
		{
			File.SetUnixFileMode(locked, UnixFileMode.UserRead | UnixFileMode.UserWrite | UnixFileMode.UserExecute);
		}
	}

	static void UpdatesOnlyTheAffectedProjectWhenAScriptIsAdded()
	{
		var root = NewProject();
		var generator = NewGenerator();
		generator.Sync();
		var core = Path.Combine(root, "Game.Core.csproj");
		var before = File.GetLastWriteTimeUtc(core);
		File.SetLastWriteTimeUtc(core, before.AddMinutes(-5));
		var stamped = File.GetLastWriteTimeUtc(core);

		Check(!generator.SyncIfNeeded(new[] { "Assets/Textures/Grass.png" }, new string[0]), "synced for a texture");

		var game = CompilationPipeline.Editor[0];
		CompilationPipeline.Editor[0] = new Assembly(game.name, game.outputPath, game.sourceFiles.Append("Assets/Scripts/Enemy.cs").ToArray(),
			game.defines, game.assemblyReferences, game.compiledAssemblyReferences, game.flags, game.compilerOptions, game.rootNamespace);
		Check(generator.SyncIfNeeded(new[] { "Assets/Scripts/Enemy.cs" }, new string[0]), "did not sync for a new script");

		Check(File.ReadAllText(Path.Combine(root, "Assembly-CSharp.csproj")).Contains("<Compile Include=\"Assets/Scripts/Enemy.cs\" />"),
			"the new script is missing from Assembly-CSharp.csproj");
		Check(File.GetLastWriteTimeUtc(core) == stamped, "rewrote Game.Core.csproj");
	}

	static void ListsUnityAnalyzersAndSourceGenerators()
	{
		var analyzer = "/Applications/Unity/Hub/Editor/6000.0.62f1/Unity.app/Contents/Tools/Unity.SourceGenerators/Unity.SourceGenerators.dll";
		var root = NewProject(new ScriptCompilerOptions { RoslynAnalyzerDllPaths = new[] { analyzer }, LanguageVersion = "latest" });
		NewGenerator().Sync();
		var project = File.ReadAllText(Path.Combine(root, "Assembly-CSharp.csproj"));
		Check(project.Contains($"<Analyzer Include=\"{analyzer}\" />"), "no <Analyzer> item:\n" + project);
		Check(project.Contains("<LangVersion>14.0</LangVersion>"), "\"latest\" was not resolved to Unity's C# version");
	}

	static void LeavesPackageScriptsOutUnlessTheirKindIsTicked()
	{
		var root = NewProject();
		PackageInfo.All.Add(new PackageInfo { name = "com.example.tool", assetPath = "Packages/com.example.tool", source = PackageSource.Registry });
		var tool = new Assembly("Example.Tool", "Library/ScriptAssemblies/Example.Tool.dll", new[] { "Packages/com.example.tool/Tool.cs" },
			Defines, new Assembly[0], new string[0], AssemblyFlags.None, new ScriptCompilerOptions(), "");
		CompilationPipeline.Editor = CompilationPipeline.Editor.Append(tool).ToArray();
		var generator = NewGenerator();

		generator.Sync();
		Check(!File.Exists(Path.Combine(root, "Example.Tool.csproj")), "generated a registry package project by default");

		generator.AssemblyNameProvider.ToggleProjectGeneration(ProjectGenerationFlag.Registry);
		try
		{
			generator.Sync();
			Check(File.Exists(Path.Combine(root, "Example.Tool.csproj")), "Registry packages ticked, but no project");
		}
		finally
		{
			generator.AssemblyNameProvider.ToggleProjectGeneration(ProjectGenerationFlag.Registry);
		}
	}

	static void ReadsTheInstallFolderFromAnUninstallEntry()
	{
		var folder = Path.Combine("Tools", "My IDEs", "OpenIDEA");
		var exe = Path.Combine(folder, "openidea.exe");
		var quoted = Discovery.InstalledApp("OpenIDEA", "\"" + folder + "\"");
		Check(quoted == exe, $"the setup program's quoted folder gave {quoted}");
		var plain = Discovery.InstalledApp("OpenIDEA", folder + Path.DirectorySeparatorChar);
		Check(plain == exe, $"the MSI's folder gave {plain}");
		Check(Discovery.InstalledApp("OpenIDEA Dev", folder) == null, "took another program's entry");
		Check(Discovery.InstalledApp(null, folder) == null, "took an entry without a name");
		Check(Discovery.InstalledApp("OpenIDEA", null) == null, "took an entry without a folder");
		Check(Discovery.InstalledApp("OpenIDEA", "\"\"") == null, "took an empty folder");
	}

	static void RegistersAndRecognizesInstallations()
	{
		RuntimeHelpers.RunClassConstructor(typeof(OpenIdeaEditor).TypeHandle);
		var editor = CodeEditor.Registered.OfType<OpenIdeaEditor>().SingleOrDefault();
		Check(editor != null, "not registered with CodeEditor");

		var dir = NewScratchFolder();
		string Make(string relative, string content)
		{
			var path = Path.Combine(dir, relative);
			Directory.CreateDirectory(Path.GetDirectoryName(path));
			File.WriteAllText(path, content);
			return path;
		}

		Make("OpenIDEA.app/Contents/MacOS/openidea", "\x7fELF");
		var gpuiApp = Path.Combine(dir, "OpenIDEA GPUI.app");
		var gpuiBinary = Make("OpenIDEA GPUI.app/Contents/MacOS/openidea-gpui", "\x7fELF");
		var gpuiExe = Make("zip/openidea-gpui.exe", "MZ");
		var gpuiLinux = Make("home/.local/bin/openidea-gpui", "\x7fELF");
		var server = Make("home/.local/bin/openidea-server", "\x7fELF");
		Directory.CreateDirectory(Path.Combine(dir, "Empty.app"));
		var exe = Make("win/openidea.exe", "MZ");
		var linux = Make("usr/bin/openidea", "\x7fELF");
		var command = Make("local/bin/openidea", "#!/bin/sh\nexec app \"$@\"\n");
		var appImage = Make("Applications/OpenIDEA_0.1.59_amd64.AppImage", "\x7fELF");
		var other = Make("Applications/Other.AppImage", "\x7fELF");

		Check(editor.TryGetInstallationForPath(Path.Combine(dir, "OpenIDEA.app"), out var installation) && installation.Name == "OpenIDEA",
			"OpenIDEA.app not recognized");
		Check(editor.TryGetInstallationForPath(Path.Combine(dir, "OpenIDEA.app") + "/", out _), "OpenIDEA.app/ not recognized");
		Check(!editor.TryGetInstallationForPath(Path.Combine(dir, "Empty.app"), out _), "an app without the openidea binary was recognized");
		foreach (var path in new[] { gpuiApp, gpuiApp + "/", gpuiExe, gpuiLinux })
			Check(editor.TryGetInstallationForPath(path, out var gpui) && gpui.Name == "OpenIDEA GPUI" && gpui.Path == path, $"{path} not recognized");
		Check(!editor.TryGetInstallationForPath(server, out _), "the remote development server was taken for the app");
		Check(Launcher.Executable(gpuiApp) == gpuiBinary, "the binary of OpenIDEA GPUI.app");
		Check(editor.TryGetInstallationForPath(exe, out _), "openidea.exe not recognized");
		Check(editor.TryGetInstallationForPath(linux, out _), "/usr/bin/openidea not recognized");
		Check(editor.TryGetInstallationForPath(appImage, out _), "the OpenIDEA AppImage not recognized");
		Check(!editor.TryGetInstallationForPath(command, out _), "the 'openidea' shell command was taken for the app");
		Check(!editor.TryGetInstallationForPath(other, out _), "another AppImage was recognized");
		Check(!editor.TryGetInstallationForPath(Path.Combine(dir, "missing.exe"), out _), "a missing file was recognized");

		Check(Launcher.Executable(Path.Combine(dir, "OpenIDEA.app")) == Path.Combine(dir, "OpenIDEA.app", "Contents", "MacOS", "openidea"),
			"the app bundle's binary");
		Check(Launcher.Executable(exe) == exe, "a binary is started as it is");

		NewProject();
		Check(!editor.OpenProject("Assets/Textures/Grass.png", -1, -1), "claimed a texture");
	}

	static void BuildsTheApplicationArguments()
	{
		var project = "/Users/me/My Game";
		Check(Launcher.Arguments(project, "", -1, -1) == "\"/Users/me/My Game\"", "Open C# Project");
		Check(Launcher.Arguments(project, "/Users/me/My Game/Assets/A.cs", 12, 5)
			== "\"/Users/me/My Game\" --file \"/Users/me/My Game/Assets/A.cs\" --line 12 --column 5", "file, line and column");
		Check(Launcher.Arguments(project, "/p/A.cs", -1, -1) == "\"/Users/me/My Game\" --file \"/p/A.cs\"", "unknown position");
		Check(Launcher.Arguments(project, "/p/A.cs", 3, 0) == "\"/Users/me/My Game\" --file \"/p/A.cs\" --line 3", "unknown column");

		Check(Launcher.Quote(@"C:\Games\My Game") == "\"C:\\Games\\My Game\"", "backslashes inside");
		Check(Launcher.Quote(@"C:\Games\") == "\"C:\\Games\\\\\"", "trailing backslash");
		Check(Launcher.Quote("a\"b") == "\"a\\\"b\"", "a quote");
		Check(Launcher.Quote("a\\\"b") == "\"a\\\\\\\"b\"", "a backslash before a quote");
	}

	static void ReadsAndWritesMessages()
	{
		// The bytes com.unity.ide.visualstudio sends for ProjectPath "/é".
		var bytes = EditorConnection.Write(MessageType.ProjectPath, "/é");
		Check(bytes.SequenceEqual(new byte[] { 15, 0, 0, 0, 3, 0, 0, 0, 0x2f, 0xc3, 0xa9 }), BitConverter.ToString(bytes));
		Check(EditorConnection.TryRead(bytes, bytes.Length, out var type, out var value) && type == MessageType.ProjectPath && value == "/é", "round trip");
		Check(!EditorConnection.TryRead(bytes, 7, out _, out _), "a truncated header");
		Check(!EditorConnection.TryRead(bytes, 10, out _, out _), "a value longer than the datagram");
		Check(!EditorConnection.TryRead(new byte[] { 1, 0, 0, 0, 0xff, 0xff, 0xff, 0xff }, 8, out _, out _), "a negative length");
	}

	/// <summary>Runs the Editor's update loop once, far enough ahead for the once-a-second checks.</summary>
	static void Tick()
	{
		EditorApplication.timeSinceStartup += 2;
		EditorApplication.update?.Invoke();
	}

	static void Connect()
	{
		RuntimeHelpers.RunClassConstructor(typeof(EditorConnection).TypeHandle);
		CodeEditor.CurrentEditor = new OpenIdeaEditor();
		Tick();
		Check(EditorConnection.LocalEndPoint != null, $"not listening on port {EditorConnection.Port}");
	}

	static UdpClient NewClient()
	{
		var client = new UdpClient(new IPEndPoint(IPAddress.Loopback, 0));
		client.Connect(IPAddress.Loopback, EditorConnection.Port);
		return client;
	}

	/// <summary>Sends a message, then a Ping, and runs the update loop until the Pong: the message is handled by then.</summary>
	static string Send(UdpClient client, MessageType type, string value = "")
	{
		foreach (var bytes in new[] { EditorConnection.Write(type, value), EditorConnection.Write(MessageType.Ping, "") })
			client.Send(bytes, bytes.Length);

		string answer = null;
		for (var tries = 0; tries < 500; tries++)
		{
			Tick();
			while (client.Available > 0)
			{
				IPEndPoint from = null;
				var bytes = client.Receive(ref from);
				Check(EditorConnection.TryRead(bytes, bytes.Length, out var got, out var text), "an unreadable answer");
				if (got == MessageType.Pong)
					return answer;
				Check(got == type, $"{type} was answered with {got}");
				answer = text;
			}
			System.Threading.Thread.Sleep(10);
		}
		throw new Exception($"no answer after {type}");
	}

	static void ListensOnLoopbackWhileOpenIdeaIsSelected()
	{
		RuntimeHelpers.RunClassConstructor(typeof(EditorConnection).TypeHandle);
		CodeEditor.CurrentEditor = null;
		Tick();
		Check(EditorConnection.LocalEndPoint == null, "listens with another editor selected");

		Connect();
		var local = (IPEndPoint)EditorConnection.LocalEndPoint;
		Check(local.Address.Equals(IPAddress.Loopback), $"listens on {local.Address}, not only on loopback");
		Check(local.Port == 56000 + Environment.ProcessId % 1000 + 2, $"listens on port {local.Port}");

		CodeEditor.CurrentEditor = null;
		Tick();
		Check(EditorConnection.LocalEndPoint == null, "still listens after another editor was selected");
	}

	static void AnswersAndRunsCommands()
	{
		var root = NewProject();
		Connect();
		using var client = NewClient();

		Check(Send(client, MessageType.ProjectPath) == root, "the project path");
		Check(Send(client, MessageType.Version) == OpenIdeaEditor.PackageVersion(), "the package version");
		Check(Send(client, MessageType.State) == "", "the state in Edit mode");

		Send(client, MessageType.Step);
		Check(EditorApplication.Steps == 0, "stepped in Edit mode");
		Send(client, MessageType.Play);
		Check(EditorApplication.isPlaying, "Play");
		Send(client, MessageType.Pause);
		Check(EditorApplication.isPaused, "Pause");
		Check(Send(client, MessageType.State) == "playing paused", "the state while paused");
		Send(client, MessageType.Step);
		Check(EditorApplication.Steps == 1, "Step");
		Send(client, MessageType.Unpause);
		Check(!EditorApplication.isPaused, "Unpause");
		Send(client, MessageType.Stop);
		Check(!EditorApplication.isPlaying, "Stop");

		EditorApplication.isCompiling = EditorUtility.scriptCompilationFailed = true;
		Check(Send(client, MessageType.State) == "compiling errors", "the state while compiling");
		EditorApplication.isCompiling = EditorUtility.scriptCompilationFailed = false;

		// Unknown, empty, malformed and oversized (macOS sends 9216 bytes at most) datagrams leave it answering.
		Send(client, (MessageType)24, "{}");
		foreach (var length in new[] { 0, 3, 9000 })
			client.Send(new byte[length], length);
		Check(Send(client, MessageType.State) == "", "the state after malformed datagrams");
	}

	static void RefreshesAsUnityPreferencesSay()
	{
		Connect();
		using var client = NewClient();
		int Refreshes(string value)
		{
			var before = AssetDatabase.Refreshes;
			Send(client, MessageType.Refresh, value);
			return AssetDatabase.Refreshes - before;
		}

		EditorPrefs.SetInt("kAutoRefreshMode", 0);
		Check(Refreshes("") == 0, "refreshed with Auto Refresh disabled");
		Check(Refreshes(EditorConnection.ForceRefresh) == 1, "an explicit refresh was skipped");
		EditorPrefs.SetInt("kAutoRefreshMode", 1);
		Check(Refreshes("") == 1, "did not refresh with Auto Refresh enabled");
		EditorPrefs.SetInt("kAutoRefreshMode", 2);
		Check(Refreshes("") == 1, "did not refresh outside Play mode");
		EditorApplication.isPlaying = true;
		Check(Refreshes("") == 0, "refreshed in Play mode with Enabled Outside Playmode");
		EditorApplication.isPlaying = false;
	}

	/// <summary>Unity's default is Auto Refresh enabled; no stored preference must not mean disabled.</summary>
	static void RefreshesWhenAutoRefreshHasNoPreference()
	{
		Connect();
		using var client = NewClient();
		EditorPrefs.Clear();
		var before = AssetDatabase.Refreshes;
		Send(client, MessageType.Refresh, "");
		Check(AssetDatabase.Refreshes - before == 1, "refreshed with no Auto Refresh preference stored");

		EditorPrefs.SetInt("kAutoRefresh", 0);
		before = AssetDatabase.Refreshes;
		Send(client, MessageType.Refresh, "");
		Check(AssetDatabase.Refreshes == before, "refreshed with the legacy Auto Refresh preference off");
	}

	static void ReleasesThePortForAReloadAndBindsAgain()
	{
		Connect();
		AssemblyReloadEvents.Reload();
		Check(EditorConnection.LocalEndPoint == null, "kept the socket over a domain reload");
		new UdpClient(new IPEndPoint(IPAddress.Loopback, EditorConnection.Port)).Dispose();
		Connect();
		EditorApplication.Quit();
		Check(EditorConnection.LocalEndPoint == null, "kept the socket after Unity quit");
	}

	static void WaitsForAPortInUse()
	{
		CodeEditor.CurrentEditor = null;
		Tick();
		using (new UdpClient(new IPEndPoint(IPAddress.Loopback, EditorConnection.Port)))
		{
			CodeEditor.CurrentEditor = new OpenIdeaEditor();
			Tick();
			Check(EditorConnection.LocalEndPoint == null, "shared a port another process listens on");

			int Warnings() => Debug.Messages.Count(message => message.Contains($"UDP port {EditorConnection.Port} is not available"));
			Check(Warnings() == 0, "warned before the port had time to become free");
			for (var i = 0; i < 20; i++)
				Tick();
			Check(Warnings() == 1, $"warned {Warnings()} times about the port in use");
		}
		Connect();
	}

	/// <summary>Unity ignores files without a .meta file in an immutable (git) package.</summary>
	static void EveryPackageAssetHasAMetaFile()
	{
		var missing = new List<string>();
		foreach (var path in Directory.EnumerateFileSystemEntries(PackageRoot, "*", SearchOption.AllDirectories))
		{
			var relative = Path.GetRelativePath(PackageRoot, path);
			// Unity skips hidden names and names ending in '~'.
			if (relative.Split(Path.DirectorySeparatorChar).Any(part => part.StartsWith(".") || part.EndsWith("~")))
				continue;
			if (path.EndsWith(".meta"))
				Check(File.Exists(path[..^5]) || Directory.Exists(path[..^5]), $"{relative} has no asset");
			else if (!File.Exists(path + ".meta"))
				missing.Add(relative);
		}
		Check(missing.Count == 0, "no .meta file: " + string.Join(", ", missing));
	}
}
