#!/usr/bin/env python3
"""Starts one variant of the app under its own Xvfb, replays scenarios and measures the process.

run.py one VARIANT SCENARIO[,SCENARIO] [--size 1280x800] [--cores 2] [--shot DIR] ...
Results are appended to --out as one JSON object per scenario."""
import sys
sys.dont_write_bytecode = True
import argparse, json, os, pathlib, shutil, signal, statistics, subprocess, sys, tempfile, threading, time

HERE = pathlib.Path(__file__).resolve().parent
BIN = pathlib.Path(os.environ["BENCH_BIN"])  # main, rows, rows-trace, park, fork, xdrive, xframes
SOURCE = pathlib.Path(os.environ["BENCH_SOURCE"])  # the large Rust file

FULL = {"KARYOFORGE_FULL_REDRAW": "1"}
NO_REPLAY = {"KARYOFORGE_NO_ROW_REPLAY": "1"}
NO_CACHE = {"KARYOFORGE_NO_ROW_CACHE": "1", **NO_REPLAY}
part = lambda scroll, x11: {"KARYOFORGE_SCROLL_COPY": scroll, "KARYOFORGE_X11_DIRTY": x11}
VARIANTS = {
    # The app of this repository.
    "main": ("main", {}),
    "main+rows": ("rows", {}),
    # main with only the parked X11 refresh timer (fork commit dfaa04da).
    "main+park": ("park", {}),
    # Diagnostic build of the two: stage timers, the cache switched by an environment variable.
    "trace-main": ("rows-trace", {"KARYOFORGE_NO_ROW_CACHE": "1", "KARYOFORGE_TRACE_FRAME": "summary"}),
    "trace-main+rows": ("rows-trace", {"KARYOFORGE_TRACE_FRAME": "summary"}),
    "quiet-main": ("rows-trace", {"KARYOFORGE_NO_ROW_CACHE": "1"}),
    # Question 1 on the fork, everything redrawn.
    "fork-full-norows": ("fork", {**FULL, **NO_CACHE}),
    "fork-full-layout": ("fork", {**FULL, **NO_REPLAY}),
    "fork-full": ("fork", FULL),
    # Question 2, rows cached and replayed as in the fork's default.
    "fork-clip": ("fork", part("0", "0")),
    "fork-clip-scroll": ("fork", part("1", "0")),
    "fork-clip-scroll-x11": ("fork", part("1", "1")),
    "fork-clip-scroll-x11-norows": ("fork", {**part("1", "1"), **NO_CACHE}),
}


def cpu_ns(pid):
    """The CPU clock of a whole process, threads that ended included."""
    return time.clock_gettime_ns((~pid << 3) | 2)


def threads(pid):
    out = {}
    for task in pathlib.Path(f"/proc/{pid}/task").iterdir():
        try:
            name = (task / "comm").read_text().strip()
            ns = int((task / "schedstat").read_text().split()[0])
        except OSError:
            continue
        kind = "main" if task.name == str(pid) else "llvmpipe" if name.startswith("llvmpipe") else "other"
        out[kind] = out.get(kind, 0) + ns
    return out


def pss(pid):
    for line in pathlib.Path(f"/proc/{pid}/smaps_rollup").read_text().splitlines():
        if line.startswith("Pss:"):
            return int(line.split()[1])


class App:
    def __init__(self, variant, a):
        self.a, self.variant = a, variant
        binary, extra = VARIANTS[variant]
        self.dir = pathlib.Path(tempfile.mkdtemp(prefix="bench-", dir=os.environ.get("BENCH_TMP")))
        project = self.dir / "p"
        (project / "src").mkdir(parents=True)
        (project / "Cargo.toml").write_text('[package]\nname = "sample"\nversion = "0.1.0"\nedition = "2024"\n')
        self.file = project / "src/lib.rs"
        shutil.copyfile(SOURCE, self.file)
        (self.dir / "config").mkdir()
        (self.dir / "data").mkdir()
        hints = a.hints
        server = f'enabled = true\ncommand = "{HERE / "fake_lsp.py"}"\nargs = []' if hints else "enabled = false"
        (self.dir / "config/settings.toml").write_text(
            f'[general]\nautoCheckUpdates = false\nshowWhatsNewAfterUpdate = false\n'
            f'[appearance]\ntheme = "{a.theme}"\n'
            f'[editor]\nsoftWrap = false\ninlayHints = {str(hints).lower()}\n' + a.settings.replace(';', '\n') + '\n'
            f'[languageServers.rust-analyzer]\n{server}\n'
        )
        real = str(project.resolve())
        (self.dir / "data/project-trust.json").write_text(json.dumps({"projects": [real], "locations": [], "restricted": []}))
        w, h = map(int, a.size.split("x"))
        self.rest = rest = ["taskset", "-c", "2-3"] if a.cores == 2 else []
        # The server picks a free display and writes its number once it accepts clients.
        ready, tell = os.pipe()
        self.x = subprocess.Popen(
            [*rest, "Xvfb", "-displayfd", str(tell), "-screen", "0", f"{w}x{h}x24", "-nolisten", "tcp", "-ac"],
            stderr=subprocess.DEVNULL, pass_fds=[tell])
        os.close(tell)
        with os.fdopen(ready) as f:
            self.num = f":{f.readline().strip()}"
        env = {k: v for k, v in os.environ.items() if not k.startswith(("KARYOFORGE_", "OPENIDEA_", "WAYLAND", "LP_"))}
        prefix = "KARYOFORGE" if binary == "fork" else "OPENIDEA"
        env |= {
            "DISPLAY": self.num,
            f"{prefix}_GPUI_CONFIG_DIR": str(self.dir / "config"),
            f"{prefix}_GPUI_DATA_DIR": str(self.dir / "data"),
            f"{prefix}_GPUI_NEW_INSTANCE": "1",
            "OPENIDEA_GPUI_CARET_IDLE": "0",
            "OPENIDEA_SKIP_SHELL_ENV": "1",
            "GPUI_X11_SCALE_FACTOR": a.scale,
            "VK_DRIVER_FILES": "/usr/share/vulkan/icd.d/lvp_icd.json",
            "RUST_LOG": a.log,
            "NO_COLOR": "1",
            **extra,
            **dict(e.split("=", 1) for e in a.env),
        }
        self.env = env
        self.log = self.dir / "log"
        self.p = subprocess.Popen(
            ["taskset", "-c", "0-1" if a.cores == 2 else "0-3", str(BIN / binary), str(project), str(self.file)],
            env=env, stdout=(log := open(self.log, "ab")), stderr=log, cwd=self.dir,
        )
        try:
            self.window = self.find_window(w, h)
        except BaseException:
            self.close()
            raise

    def tool(self, *args, **kw):
        return subprocess.run([*self.rest, *args], env=self.env, check=True, capture_output=True, text=True, **kw).stdout

    def find_window(self, w, h):
        for _ in range(300):
            if self.p.poll() is not None:
                raise SystemExit(f"app ended {self.p.returncode}: {self.log.read_text()[-2000:]}")
            try:
                ids = self.tool("xdotool", "search", "--onlyvisible", "--pid", str(self.p.pid)).split()
            except subprocess.CalledProcessError:
                ids = []
            for i in ids:
                try:
                    geometry = self.tool("xdotool", "getwindowgeometry", "--shell", i)
                except subprocess.CalledProcessError:
                    continue  # the splash window, closed since the search
                size = dict(l.split("=") for l in geometry.split())
                if int(size["WIDTH"]) > 700 * float(self.a.scale):  # wider than the splash window
                    self.tool("xdotool", "windowmove", i, "0", "0", "windowsize", i, str(w), str(h), "windowfocus", i)
                    return i
            time.sleep(0.1)
        raise SystemExit("no window")

    def settle(self, limit=40.0, quiet=0.03):
        """Waits until the process uses under 3% of a core besides its caret for two seconds."""
        end, calm = time.monotonic() + limit, 0
        while time.monotonic() < end:
            before = cpu_ns(self.p.pid)
            time.sleep(0.5)
            calm = calm + 1 if cpu_ns(self.p.pid) - before < quiet * 0.5e9 + self.a.blink * 1e6 else 0
            if calm == 4:
                return True
        return False

    def drive(self, script):
        script = script.replace("@DIR", str(HERE))
        subprocess.run([*self.rest, str(BIN / "xdrive")], input=script, text=True, env=self.env, check=True)

    def shot(self, path):
        subprocess.run(f"xwd -silent -id {self.window} | convert xwd:- '{path}'", shell=True, env=self.env, check=True)

    def measure(self, script, tail=0.6):
        out = self.dir / "damage"
        frames = subprocess.Popen([*self.rest, str(BIN / "xframes"), self.window, str(out)], env=self.env)
        time.sleep(0.15)
        mark = self.log.stat().st_size
        t0, c0, x0, h0 = time.monotonic_ns(), cpu_ns(self.p.pid), cpu_ns(self.x.pid), threads(self.p.pid)
        if self.a.midway:
            threading.Timer(self.a.midway, self.shot, [pathlib.Path(self.a.shot) / f"{self.variant}-{self.a.scenarios}-mid.png"]).start()
        self.drive(script)
        time.sleep(tail)
        t1, c1, x1, h1 = time.monotonic_ns(), cpu_ns(self.p.pid), cpu_ns(self.x.pid), threads(self.p.pid)
        frames.send_signal(signal.SIGTERM)
        frames.wait()
        # Rectangles less than 1.5 ms apart belong to one presented frame.
        stamps, area, last = [], 0, None
        for line in out.read_text().splitlines():
            t, _, _, w, h = map(int, line.split())
            area += w * h
            if last is None or t - last > 1_500_000:
                stamps.append(t)
            last = t
        gaps = sorted((b - a) / 1e6 for a, b in zip(stamps, stamps[1:]))
        ms = lambda n: round(n / 1e6, 2)
        result = {
            "wall_ms": ms(t1 - t0), "cpu_ms": ms(c1 - c0), "xvfb_ms": ms(x1 - x0),
            **{f"cpu_{k}_ms": ms(h1.get(k, 0) - h0.get(k, 0)) for k in ("main", "llvmpipe", "other")},
            "frames": len(stamps), "damage_px": area,
            "gap_p50_ms": round(gaps[len(gaps) // 2], 2) if gaps else None,
            "gap_p95_ms": round(gaps[int(len(gaps) * 0.95)], 2) if gaps else None,
            "pss_kb": pss(self.p.pid),
        }
        if "KARYOFORGE_TRACE_FRAME" in self.env:
            result["trace"] = trace(self.log.read_bytes()[mark:].decode(errors="replace"))
        return result

    def close(self, keep=False):
        for p in (self.p, self.x):
            if p.poll() is None:
                p.terminate()
                try:
                    p.wait(5)
                except subprocess.TimeoutExpired:
                    p.kill()
                    p.wait()
        if not keep:
            shutil.rmtree(self.dir, ignore_errors=True)


def trace(text):
    """Per stage: calls, total wall and thread CPU; and the distribution of draw + platform per frame."""
    stages, frames = {}, []
    for line in text.splitlines():
        if not line.startswith("kf-frame"):
            continue
        row = {}
        for field in line.split()[1:]:
            name, values = field.split("=")
            row[name] = [int(v) for v in values.split(",")]
        for name, v in row.items():
            old = stages.setdefault(name, [0, 0, 0])
            stages[name] = [a + b for a, b in zip(old, v)]
        # A present without a draw repeats the last scene.
        if "draw" in row:
            frames.append((row["draw"][1] + row.get("platform", [0, 0, 0])[1]) / 1e6)
    frames.sort()
    pick = lambda q: round(frames[min(len(frames) - 1, int(len(frames) * q))], 3) if frames else None
    return {"frames": len(frames), "frame_p50_ms": pick(0.5), "frame_p95_ms": pick(0.95),
            "stages": {k: {"calls": v[0], "wall_ms": round(v[1] / 1e6, 2), "cpu_ms": round(v[2] / 1e6, 2)} for k, v in stages.items()}}


def arguments():
    p = argparse.ArgumentParser()
    p.add_argument("variant", choices=VARIANTS)
    p.add_argument("scenarios")
    p.add_argument("--size", default="1280x800")
    p.add_argument("--cores", type=int, default=2, choices=[2, 4])
    p.add_argument("--scale", default="1")
    p.add_argument("--theme", default="light")
    p.add_argument("--log", default="error")
    p.add_argument("--env", action="append", default=[])
    p.add_argument("--blink", type=float, default=60, help="ms of caret drawing allowed per half second while settling")
    p.add_argument("--settings", default="", help="more lines for settings.toml, separated by ;")
    p.add_argument("--out")
    p.add_argument("--rep", type=int, default=0)
    p.add_argument("--shot")
    p.add_argument("--midway", type=float, help="seconds into the scenario for a second picture (with --shot, never when timing)")
    p.add_argument("--keep", action="store_true")
    a = p.parse_args()
    a.hints = False
    return a


def main():
    signal.signal(signal.SIGTERM, lambda *_: sys.exit("terminated"))
    import scenarios
    a = arguments()
    names = a.scenarios.split(",")
    a.hints = any(scenarios.ALL[n].hints for n in names)
    app = App(a.variant, a)
    try:
        settled = app.settle()
        idle_pss = pss(app.p.pid)
        for name in names:
            s = scenarios.ALL[name]
            app.drive(s.setup(a.size))
            settled = app.settle(15) and settled
            r = app.measure(s.script(a.size))
            r = {"variant": a.variant, "scenario": name, "size": a.size, "cores": a.cores, "rep": a.rep,
                 "settled": settled, "pss_before_kb": idle_pss, **r}
            if a.shot:
                app.shot(pathlib.Path(a.shot) / f"{a.variant}-{name}.png")
            line = json.dumps(r)
            if a.out:
                with open(a.out, "a") as f:
                    f.write(line + "\n")
            else:
                print(line)
            app.drive(s.teardown(a.size))
    finally:
        app.close(a.keep)
        if a.keep:
            print("kept", app.dir, file=sys.stderr)


if __name__ == "__main__":
    main()
