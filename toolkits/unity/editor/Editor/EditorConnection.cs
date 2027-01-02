/*---------------------------------------------------------------------------------------------
 *  Copyright (c) Microsoft Corporation. All rights reserved.
 *  Licensed under the MIT License. See License.txt in the project root for license information.
 *--------------------------------------------------------------------------------------------*/
using System;
using System.IO;
using System.Net;
using System.Net.Sockets;
using System.Text;
using Unity.CodeEditor;
using UnityEditor;
using UnityEngine;

namespace OpenIdea.Unity.Editor
{
	/// <summary>The values com.unity.ide.visualstudio uses for the messages the two packages share.</summary>
	internal enum MessageType
	{
		Ping = 1,
		Pong = 2,
		Play = 3,
		Stop = 4,
		Pause = 5,
		Unpause = 6,
		Refresh = 8,
		Version = 13,
		ProjectPath = 15,

		// Not in com.unity.ide.visualstudio, which numbers its messages from 0.
		Step = 1000,
		State = 1001,
	}

	/// <summary>
	/// Lets OpenIDEA read this Editor's state and refresh, play, pause and step it, over UDP on the loopback
	/// interface. A datagram is the message type and the value's length as little-endian 32-bit integers,
	/// then the value in UTF-8.
	/// </summary>
	[InitializeOnLoad]
	internal static class EditorConnection
	{
		internal const string ForceRefresh = "force";

		const int BufferSize = 8 * 1024;
		const int MaxMessagesPerUpdate = 64;
		const double SecondsBeforeWarning = 10;
		const string WarnedKey = "OpenIdea.Unity.Editor.PortWarning";

		static readonly byte[] s_Buffer = new byte[BufferSize];
		static Socket s_Socket;
		static double s_NextCheck;
		static double? s_FailingSince;

#if UNITY_EDITOR_WIN
		[System.Runtime.InteropServices.DllImport("kernel32.dll", SetLastError = true)]
		static extern bool SetHandleInformation(IntPtr hObject, uint dwMask, uint dwFlags);
		const uint HandleFlagInherit = 1;
#endif

		static EditorConnection()
		{
			if (!UnityInstallation.IsMainUnityEditorProcess)
				return;

			EditorApplication.update += Update;
			AssemblyReloadEvents.beforeAssemblyReload += Close;
			EditorApplication.quitting += Close;
		}

		internal static int Port => 56000 + System.Diagnostics.Process.GetCurrentProcess().Id % 1000 + 2;

		internal static EndPoint LocalEndPoint => s_Socket?.LocalEndPoint;

		static void Update()
		{
			// Looking up the selected editor reads the disk. Another Editor, or the Visual Studio package until
			// the next domain reload, may hold the port: keep trying.
			var now = EditorApplication.timeSinceStartup;
			if (now >= s_NextCheck)
			{
				s_NextCheck = now + 1;
				if (!(CodeEditor.CurrentEditor is OpenIdeaEditor))
					Close();
				else if (s_Socket == null)
					Open();
			}

			for (var i = 0; i < MaxMessagesPerUpdate && s_Socket != null; i++)
			{
				EndPoint sender = new IPEndPoint(IPAddress.Loopback, 0);
				int length;
				try
				{
					if (!s_Socket.Poll(0, SelectMode.SelectRead))
						return;
					length = s_Socket.ReceiveFrom(s_Buffer, ref sender);
				}
				catch (SocketException)
				{
					// An oversized datagram, or on Windows a client that closed before its answer arrived.
					continue;
				}

				if (TryRead(s_Buffer, length, out var type, out var value))
					Process(sender, type, value);
			}
		}

		static void Open()
		{
			var socket = new Socket(AddressFamily.InterNetwork, SocketType.Dgram, ProtocolType.Udp);
			try
			{
#if UNITY_EDITOR_WIN
				socket.ExclusiveAddressUse = true;
				// Processes Unity starts while importing assets would otherwise keep the port.
				SetHandleInformation(socket.Handle, HandleFlagInherit, 0);
#endif
				socket.Bind(new IPEndPoint(IPAddress.Loopback, Port));
				s_Socket = socket;
				s_FailingSince = null;
			}
			catch (SocketException e)
			{
				socket.Close();
				WarnOnce(e);
			}
		}

		/// <summary>Not at once: the port is often held only for a moment. The session state survives domain reloads.</summary>
		static void WarnOnce(SocketException e)
		{
			var now = EditorApplication.timeSinceStartup;
			s_FailingSince = s_FailingSince ?? now;
			if (now - s_FailingSince < SecondsBeforeWarning || SessionState.GetBool(WarnedKey, false))
				return;

			SessionState.SetBool(WarnedKey, true);
			Debug.LogWarning($"OpenIDEA can't control this Unity Editor: UDP port {Port} is not available ({e.SocketErrorCode}). "
				+ "Another program may be using it, or the system may have reserved it. If OpenIDEA still shows Unity as not connected, restart Unity to get another port.");
		}

		static void Close()
		{
			s_FailingSince = null;
			s_Socket?.Close();
			s_Socket = null;
		}

		static void Process(EndPoint sender, MessageType type, string value)
		{
			switch (type)
			{
				case MessageType.Ping:
					Answer(sender, MessageType.Pong, "");
					break;
				case MessageType.Play:
					EditorApplication.isPlaying = true;
					break;
				case MessageType.Stop:
					EditorApplication.isPlaying = false;
					break;
				case MessageType.Pause:
					EditorApplication.isPaused = true;
					break;
				case MessageType.Unpause:
					EditorApplication.isPaused = false;
					break;
				case MessageType.Step:
					if (EditorApplication.isPlaying)
						EditorApplication.Step();
					break;
				case MessageType.Refresh:
					Refresh(value == ForceRefresh);
					break;
				case MessageType.Version:
					Answer(sender, MessageType.Version, OpenIdeaEditor.PackageVersion());
					break;
				case MessageType.ProjectPath:
					Answer(sender, MessageType.ProjectPath, FileUtility.GetAbsolutePath(Path.GetDirectoryName(Application.dataPath)));
					break;
				case MessageType.State:
					Answer(sender, MessageType.State, State());
					break;
			}
		}

		/// <summary>The words that apply, separated by spaces; empty when the Editor is idle in Edit mode.</summary>
		static string State()
		{
			var state = "";
			if (EditorApplication.isPlayingOrWillChangePlaymode)
				state += "playing ";
			if (EditorApplication.isPaused)
				state += "paused ";
			if (EditorApplication.isCompiling)
				state += "compiling ";
			if (EditorUtility.scriptCompilationFailed)
				state += "errors ";
			return state.TrimEnd();
		}

		// Taken from UnityEditor
		internal enum AssetPipelineAutoRefreshMode { Disabled = 0, Enabled = 1, EnabledOutsidePlaymode = 2 }

		/// <summary>Follows Unity's Auto Refresh preference unless the user asked for this refresh.</summary>
		static void Refresh(bool force)
		{
			if (UnityInstallation.IsInSafeMode)
				return;

			if (!force)
			{
				// Unity's own default is Auto Refresh enabled. An unset preference is not "off".
				var legacySetting = EditorPrefs.HasKey("kAutoRefresh") ? EditorPrefs.GetBool("kAutoRefresh") : true;
				var setting = EditorPrefs.HasKey("kAutoRefreshMode")
					? (AssetPipelineAutoRefreshMode)EditorPrefs.GetInt("kAutoRefreshMode", 0)
					: legacySetting ? AssetPipelineAutoRefreshMode.Enabled : AssetPipelineAutoRefreshMode.Disabled;
				if (setting == AssetPipelineAutoRefreshMode.Disabled)
					return;
				if (setting == AssetPipelineAutoRefreshMode.EnabledOutsidePlaymode && EditorApplication.isPlaying)
					return;
			}

			AssetDatabase.Refresh();
		}

		static void Answer(EndPoint target, MessageType type, string value)
		{
			try
			{
				s_Socket?.SendTo(Write(type, value), target);
			}
			catch (SocketException)
			{
				// The client is gone.
			}
		}

		internal static byte[] Write(MessageType type, string value)
		{
			var stream = new MemoryStream();
			var writer = new BinaryWriter(stream);
			var bytes = Encoding.UTF8.GetBytes(value);
			writer.Write((int)type);
			writer.Write(bytes.Length);
			writer.Write(bytes);
			return stream.ToArray();
		}

		internal static bool TryRead(byte[] buffer, int length, out MessageType type, out string value)
		{
			type = 0;
			value = "";
			if (length < 8)
				return false;

			var reader = new BinaryReader(new MemoryStream(buffer, 0, length));
			type = (MessageType)reader.ReadInt32();
			var valueLength = reader.ReadInt32();
			if (valueLength < 0 || valueLength > length - 8)
				return false;

			value = Encoding.UTF8.GetString(buffer, 8, valueLength);
			return true;
		}
	}
}
