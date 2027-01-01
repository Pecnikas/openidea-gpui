"""Starts OpenIDEA with settings of its own and talks to its MCP server. Used for testing release 0.5.0."""
import json, os, queue, subprocess, sys, threading, time
from pathlib import Path

WIN = os.name == "nt"


class Ide:
    def __init__(self, exe, home, project, files=(), theme="dark", extra=""):
        self.home = Path(home)
        self.project = str(project)
        config, data = self.home / "config", self.home / "data"
        config.mkdir(parents=True, exist_ok=True)
        data.mkdir(parents=True, exist_ok=True)
        (config / "settings.toml").write_text(
            f'[appearance]\ntheme = "{theme}"\nsyncWithOs = false\nlocale = "en"\n\n'
            f"[mcpServer]\nenabled = true\nrunWithoutConfirmation = true\n{extra}", encoding="utf-8")
        # Only the copies of the sample projects are trusted.
        (data / "project-trust.json").write_text(
            json.dumps({"projects": [self.project], "locations": [], "restricted": []}), encoding="utf-8")
        env = dict(os.environ, OPENIDEA_GPUI_CONFIG_DIR=str(config), OPENIDEA_GPUI_DATA_DIR=str(data),
                   OPENIDEA_GPUI_NEW_INSTANCE="1", RUST_LOG="warn", RUST_BACKTRACE="1")
        self.env, self.exe = env, str(exe)
        self.discovery = data / "mcp" / "server.json"
        if self.discovery.exists():
            self.discovery.unlink()
        self.log = open(self.home / "app.log", "ab")
        if WIN and not os.environ.get("KEEP_CTRL_C_IGNORED"):
            # A program started from Explorer does not ignore Ctrl+C; one started by another tool may have inherited that.
            import ctypes
            ctypes.windll.kernel32.SetConsoleCtrlHandler(None, False)
        self.app = subprocess.Popen([self.exe, self.project, *map(str, files)], env=env, stdin=subprocess.DEVNULL,
                                    stdout=self.log, stderr=self.log)
        self.bridge = None
        self.ids = 0

    def connect(self, limit=60):
        end = time.time() + limit
        while not self.discovery.exists():
            if self.app.poll() is not None:
                raise RuntimeError(f"the app ended with {self.app.returncode}")
            if time.time() > end:
                raise RuntimeError("no MCP server")
            time.sleep(0.2)
        flags = 0x08000000 if WIN else 0
        self.bridge = subprocess.Popen([self.exe, "--mcp-stdio", "--project", self.project], env=self.env,
                                       stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=self.log, creationflags=flags)
        self.answers = queue.Queue()
        threading.Thread(target=self._read, daemon=True).start()
        self.request("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                                    "clientInfo": {"name": "release-test", "version": "1"}})
        self._send({"jsonrpc": "2.0", "method": "notifications/initialized"})
        while time.time() < end:
            roots = self.call("get_workspace_roots")
            if not (isinstance(roots, dict) and "ERROR" in roots):
                return self
            time.sleep(0.3)
        raise RuntimeError(f"the project did not open: {roots}")

    def _read(self):
        for line in self.bridge.stdout:
            try:
                self.answers.put(json.loads(line))
            except ValueError:
                self.answers.put({"bad": line.decode("utf-8", "replace")})
        self.answers.put(None)

    def _send(self, message):
        self.bridge.stdin.write((json.dumps(message, ensure_ascii=False) + "\n").encode("utf-8"))
        self.bridge.stdin.flush()

    def request(self, method, params, limit=90):
        self.ids += 1
        self._send({"jsonrpc": "2.0", "id": self.ids, "method": method, "params": params})
        end = time.time() + limit
        while True:
            try:
                answer = self.answers.get(timeout=max(0.1, end - time.time()))
            except queue.Empty:
                return {"error": {"message": f"no answer in {limit} s"}}
            if answer is None:
                return {"error": {"message": "the bridge ended"}}
            if answer.get("id") == self.ids:
                return answer

    def call(self, tool, limit=90, **arguments):
        answer = self.request("tools/call", {"name": tool, "arguments": arguments}, limit)
        if "error" in answer:
            return {"ERROR": answer["error"].get("message")}
        result = answer["result"]
        value = result.get("structuredContent")
        if value is None:
            value = "\n".join(c.get("text", "") for c in result.get("content", []))
        return {"ERROR": value} if result.get("isError") else value

    def close(self, limit=15):
        if self.bridge:
            self.bridge.stdin.close()
            try:
                self.bridge.wait(5)
            except subprocess.TimeoutExpired:
                self.bridge.kill()
        if self.app.poll() is None and not WIN:
            self.app.terminate()
        try:
            self.app.wait(limit)
        except subprocess.TimeoutExpired:
            self.app.kill()
        self.log.close()
