using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Runtime.InteropServices;
using System.Text;
using Microsoft.Win32;
using Unity.CodeEditor;

namespace OpenIdea.Unity.Editor
{
	/// <summary>
	/// Finds OpenIDEA installations: OpenIDEA GPUI, and OpenIDEA, which a colleague with the same project may use.
	/// Copies elsewhere are added with Browse.
	/// </summary>
	internal static class Discovery
	{
		internal const string DisplayName = "OpenIDEA";
		internal const string GpuiDisplayName = "OpenIDEA GPUI";
		const string BundleId = "io.github.pecnikas.openidea-gpui";
		const string BinaryName = "openidea";
		const string GpuiBinaryName = "openidea-gpui";

		static CodeEditor.Installation[] s_Installations;

		public static CodeEditor.Installation[] Installations()
		{
			return s_Installations ?? (s_Installations = Candidates()
				.Where(IsOpenIdea)
				.Select(FileUtility.GetAbsolutePath)
				.Distinct(StringComparer.Ordinal)
				.Select(path => new CodeEditor.Installation { Name = NameOf(path), Path = path })
				.ToArray());
		}

		static IEnumerable<string> Candidates()
		{
			var home = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
			if (IsMac)
			{
				foreach (var app in new[] { GpuiDisplayName + ".app", DisplayName + ".app" })
				{
					yield return "/Applications/" + app;
					yield return Path.Combine(home, "Applications", app);
				}
				foreach (var app in Spotlight())
					yield return app;
			}
			else if (IsWindows)
			{
				var local = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
				yield return Path.Combine(local, "OpenIDEA", BinaryName + ".exe");
				yield return Path.Combine(local, "Programs", "OpenIDEA", BinaryName + ".exe");
				yield return Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles), "OpenIDEA", BinaryName + ".exe");
				// Installed to a folder the user chose.
				foreach (var app in Registered())
					yield return app;
			}
			else
			{
				// Where install.sh puts it, by default and with PREFIX.
				yield return Path.Combine(home, ".local", "bin", GpuiBinaryName);
				yield return "/usr/local/bin/" + GpuiBinaryName;
				yield return "/usr/bin/" + GpuiBinaryName;
				yield return "/usr/bin/" + BinaryName;
				foreach (var dir in new[] { Path.Combine(home, "Applications"), "/opt" })
					foreach (var image in AppImages(dir))
						yield return image;
			}
		}

		/// <summary>
		/// The apps in Windows' uninstall entries. The setup program writes to the user's or the machine's hive,
		/// and the MSI names its key by a GUID, so every entry is read.
		/// </summary>
		static List<string> Registered()
		{
			var apps = new List<string>();
#pragma warning disable CA1416 // Only called on Windows.
			foreach (var hive in new[] { RegistryHive.CurrentUser, RegistryHive.LocalMachine })
				foreach (var view in new[] { RegistryView.Registry64, RegistryView.Registry32 })
				{
					try
					{
						using (var root = RegistryKey.OpenBaseKey(hive, view))
						using (var uninstall = root.OpenSubKey(@"Software\Microsoft\Windows\CurrentVersion\Uninstall"))
						{
							foreach (var name in uninstall?.GetSubKeyNames() ?? Array.Empty<string>())
							{
								using (var entry = uninstall.OpenSubKey(name))
								{
									var app = InstalledApp(entry?.GetValue("DisplayName") as string, entry?.GetValue("InstallLocation") as string);
									if (app != null)
										apps.Add(app);
								}
							}
						}
					}
					catch (Exception exception) when (exception is IOException || exception is UnauthorizedAccessException
						|| exception is System.Security.SecurityException)
					{
						// An unreadable key must not take the External Script Editor list down with it.
					}
				}
#pragma warning restore CA1416
			return apps;
		}

		/// <summary>The app of one uninstall entry, or null when the entry is another program's.</summary>
		internal static string InstalledApp(string displayName, string installLocation)
		{
			// The setup program quotes the folder.
			var folder = installLocation?.Trim().Trim('"');
			return displayName == DisplayName && !string.IsNullOrEmpty(folder) ? Path.Combine(folder, BinaryName + ".exe") : null;
		}

		internal static string[] AppImages(string dir)
		{
			try
			{
				return Directory.Exists(dir)
					? Directory.GetFiles(dir).Where(f => f.EndsWith(".AppImage", StringComparison.OrdinalIgnoreCase)).ToArray()
					: Array.Empty<string>();
			}
			catch (Exception exception) when (exception is IOException || exception is UnauthorizedAccessException)
			{
				// An unreadable folder must not take the External Script Editor list down with it.
				return Array.Empty<string>();
			}
		}

		// One Spotlight query with a short timeout; copies outside the index need Browse.
		static IEnumerable<string> Spotlight()
		{
			try
			{
				using (var process = Process.Start(new ProcessStartInfo("mdfind", $"kMDItemCFBundleIdentifier == '{BundleId}'")
				{
					UseShellExecute = false,
					RedirectStandardOutput = true,
					CreateNoWindow = true,
				}))
				{
					var output = process.StandardOutput.ReadToEndAsync();
					if (!process.WaitForExit(2000))
					{
						process.Kill();
						// Let the pending read finish against the closed pipe before the process is disposed.
						output.Wait(1000);
						return Array.Empty<string>();
					}
					return output.Result.Split(new[] { '\n' }, StringSplitOptions.RemoveEmptyEntries);
				}
			}
			catch (Exception)
			{
				return Array.Empty<string>();
			}
		}

		/// <summary>
		/// The app itself, never the separately installed `openidea` command: that one takes other arguments.
		/// </summary>
		public static bool IsOpenIdea(string path)
		{
			if (string.IsNullOrEmpty(path))
				return false;
			path = path.TrimEnd('/', '\\');
			var name = Path.GetFileName(path);

			if (name.EndsWith(".app", StringComparison.OrdinalIgnoreCase))
				return BundleBinary(path) != null;
			if (name.EndsWith(".AppImage", StringComparison.OrdinalIgnoreCase))
				return name.IndexOf(DisplayName, StringComparison.OrdinalIgnoreCase) >= 0 && File.Exists(path);
			if (new[] { GpuiBinaryName, BinaryName }.Any(binary => name.Equals(binary + ".exe", StringComparison.OrdinalIgnoreCase) || name == binary))
				return File.Exists(path) && !IsScript(path);
			return false;
		}

		/// <summary>The binary in an app bundle, or null when the bundle is another program's.</summary>
		internal static string BundleBinary(string app)
		{
			return new[] { GpuiBinaryName, BinaryName }.Select(binary => Path.Combine(app, "Contents", "MacOS", binary)).FirstOrDefault(File.Exists);
		}

		/// <summary>The name of a recognized installation in Unity's list.</summary>
		internal static string NameOf(string path)
		{
			path = path.TrimEnd('/', '\\');
			var binary = path.EndsWith(".app", StringComparison.OrdinalIgnoreCase) ? BundleBinary(path) ?? path : path;
			return Path.GetFileName(binary).StartsWith(GpuiBinaryName, StringComparison.OrdinalIgnoreCase) ? GpuiDisplayName : DisplayName;
		}

		static bool IsScript(string path)
		{
			try
			{
				using (var stream = File.OpenRead(path))
					return stream.ReadByte() == '#' && stream.ReadByte() == '!';
			}
			catch (Exception)
			{
				return false;
			}
		}

		static bool IsMac => RuntimeInformation.IsOSPlatform(OSPlatform.OSX);

		static bool IsWindows => RuntimeInformation.IsOSPlatform(OSPlatform.Windows);
	}

	internal static class Launcher
	{
		public static bool Open(string installation, string projectDirectory, string file, int line, int column)
		{
			try
			{
				var start = new ProcessStartInfo(Executable(installation), Arguments(projectDirectory, file, line, column))
				{
					UseShellExecute = false,
					CreateNoWindow = true,
				};
				Process.Start(start)?.Dispose();
				return true;
			}
			catch (Exception exception)
			{
				UnityEngine.Debug.LogWarning($"Could not start OpenIDEA at {installation}: {exception.Message}. Check Edit > Preferences > External Tools.");
				return false;
			}
		}

		/// <summary>The binary inside an app bundle; other installations are the binary already.</summary>
		internal static string Executable(string installation)
		{
			installation = installation.TrimEnd('/', '\\');
			return installation.EndsWith(".app", StringComparison.OrdinalIgnoreCase)
				? Discovery.BundleBinary(installation) ?? installation
				: installation;
		}

		/// <summary>
		/// `project --file f --line n --column n`, the arguments of the application executable. An already running
		/// OpenIDEA receives them through its single-instance handling and focuses the project's window.
		/// </summary>
		internal static string Arguments(string projectDirectory, string file, int line, int column)
		{
			var arguments = new StringBuilder(Quote(projectDirectory));
			if (string.IsNullOrEmpty(file))
				return arguments.ToString();

			arguments.Append(" --file ").Append(Quote(file));
			// Unity sends -1 (or 0) when it has no position.
			if (line > 0)
			{
				arguments.Append(" --line ").Append(line);
				if (column > 0)
					arguments.Append(" --column ").Append(column);
			}
			return arguments.ToString();
		}

		/// <summary>Quotes one argument for the Windows and Mono command-line parsers.</summary>
		internal static string Quote(string argument)
		{
			var result = new StringBuilder("\"");
			var backslashes = 0;
			foreach (var c in argument)
			{
				if (c == '\\')
				{
					backslashes++;
					continue;
				}
				// Backslashes are literal unless they precede a quote.
				result.Append('\\', c == '"' ? backslashes * 2 + 1 : backslashes);
				backslashes = 0;
				result.Append(c);
			}
			result.Append('\\', backslashes * 2).Append('"');
			return result.ToString();
		}
	}
}
