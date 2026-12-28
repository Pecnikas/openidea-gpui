#!/usr/bin/env python3
"""Pixel comparison: check.py OUT_DIR VARIANT REFERENCE [--theme light] [--scale 1] [--size 1280x800]

Replays the same steps in VARIANT and in REFERENCE (another process). After each step the settled window of VARIANT is
compared with a full redraw of the same state in the same process, and with REFERENCE's window. The full redraw is
forced by resizing the window by one pixel and back: a retained frame is dropped when the size changes."""
import argparse, json, pathlib, subprocess, sys, threading, time

sys.dont_write_bytecode = True
import run
from PIL import Image, ImageChops


def steps(w, h, k):
    x, y, mid = w * 6 // 10, h // 2, lambda v: round(v * k)
    bar = w - mid(51)
    click = f"move {x} {y}\ndown 1\nup 1\nwait 200\n"
    return {
        "opened": click + "key Control_L+Home\n",
        "scrolled-down": "wheel down 47 20\n",
        "scrolled-up": "wheel up 13 20\n",
        "selected": click + "key Shift_L+Down\n" * 5 + "key Shift_L+End\n",
        "selected-scrolled": "wheel down 6 20\nwheel up 3 20\n",
        "occurrences": click + "key Control_L+g\n",
        "dragged-bar": f"key Escape\nmove {bar} {mid(100)}\ndown 1\nwait 50\ndrag {bar} {mid(100)} {bar} {mid(260)} 40 16\nup 1\nmove {x} {y}\n",
        "resized-panel": f"move {mid(300)} {y}\nwait 200\ndown 1\nwait 50\ndrag {mid(300)} {y} {mid(420)} {y} 40 16\nup 1\nmove {x} {y}\n",
        "typed": "key Control_L+Home\nkeys Down 1 100\nkey Return\nwait 200\ntype @DIR/typed.txt 120 30\nwait 300\nkey Escape\n",
        "popup": "key Return\nwait 200\ntype @DIR/item.txt 4 100\nwait 800\n",
        "popup-moved": "keys Down 25 40\nkeys Up 9 40\n",
        "popup-closed": "key Escape\n",
        "remapped": "UNMAP",
    }


class Session:
    def __init__(self, variant, a, home):
        opts = argparse.Namespace(
            size=a.size, cores=4, scale=a.scale, theme=a.theme, log="error", hints=True, blink=0, midway=None, settings="", shot=None,
            # The caret stops blinking, visible, one second after the last input: pictures don't depend on its phase.
            env=["OPENIDEA_GPUI_CARET_IDLE=1"], home=home)
        self.app, self.a = run.App(variant, opts), a

    def grab(self, path):
        # Wait out the caret and any animation: two equal pictures in a row.
        last = None
        time.sleep(1.6)
        for _ in range(12):
            self.app.shot(path)
            now = Image.open(path).convert("RGB").copy()
            if last is not None and ImageChops.difference(last, now).getbbox() is None:
                return now
            last = now
            time.sleep(0.5)
        return last

    def do(self, script):
        if script == "UNMAP":
            self.app.tool("xdotool", "windowunmap", self.app.window)
            time.sleep(0.5)
            self.app.tool("xdotool", "windowmap", self.app.window)
            time.sleep(0.3)
            self.app.tool("xdotool", "windowfocus", self.app.window)
        else:
            self.app.drive(script)

    def redraw(self):
        w, h = self.a.size.split("x")
        for width in (str(int(w) - 1), w):
            self.app.tool("xdotool", "windowsize", self.app.window, width, h)
            time.sleep(0.4)


def difference(a, b, path):
    if a.size != b.size:
        return {"size": [a.size, b.size]}
    d = ImageChops.difference(a, b)
    box = d.getbbox()
    if box is None:
        return {"pixels": 0}
    count = sum(1 for p in d.getdata() if p != (0, 0, 0))
    worst = max(max(p) for p in d.crop(box).getdata())
    wide = (max(0, box[0] - 20), max(0, box[1] - 20), min(a.width, box[2] + 20), min(a.height, box[3] + 20))
    parts = [i.crop(wide) for i in (a, b, d.point(lambda v: min(255, v * 8)))]
    sheet = Image.new("RGB", (parts[0].width, parts[0].height * 3 + 8), "magenta")
    for i, part in enumerate(parts):
        sheet.paste(part, (0, i * (part.height + 4)))
    sheet.save(path)
    return {"pixels": count, "max": worst, "box": box, "picture": path.name}


def main():
    p = argparse.ArgumentParser()
    p.add_argument("out", type=pathlib.Path)
    p.add_argument("variant")
    p.add_argument("reference")
    p.add_argument("--theme", default="light")
    p.add_argument("--scale", default="1")
    p.add_argument("--size", help="in pixels; 1280x800 times the scale by default")
    a = p.parse_args()
    a.size = a.size or "x".join(str(round(n * float(a.scale))) for n in (1280, 800))
    a.out.mkdir(parents=True, exist_ok=True)
    name = f"{a.variant}_{a.reference}_{a.theme}_{a.scale}"
    w, h = map(int, a.size.split("x"))
    sessions, results = [], []
    try:
        for i, variant in enumerate((a.variant, a.reference)):
            sessions.append(Session(variant, a, f"check-{name}-{i}"))
        for s in sessions:
            s.app.settle(20)
        for step, script in steps(w, h, float(a.scale)).items():
            pictures = {}

            def one(i, s):
                s.do(script)
                pictures[i, "kept"] = s.grab(a.out / f"{name}-{step}-{i}.png")
                s.redraw()
                pictures[i, "full"] = s.grab(a.out / f"{name}-{step}-{i}-full.png")

            ts = [threading.Thread(target=one, args=x) for x in enumerate(sessions)]
            [t.start() for t in ts], [t.join() for t in ts]
            results.append({
                "variant": a.variant, "reference": a.reference, "theme": a.theme, "scale": a.scale, "step": step,
                "same_process": difference(pictures[0, "kept"], pictures[0, "full"], a.out / f"diff-{name}-{step}-self.png"),
                "reference_same_process": difference(pictures[1, "kept"], pictures[1, "full"], a.out / f"diff-{name}-{step}-refself.png"),
                "other_process": difference(pictures[0, "kept"], pictures[1, "kept"], a.out / f"diff-{name}-{step}-ref.png"),
            })
            print(json.dumps(results[-1]), flush=True)
    finally:
        for s in sessions:
            s.app.close()


if __name__ == "__main__":
    main()
