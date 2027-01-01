"""Drives the OpenIDEA window of a test on Windows: keys, mouse, pictures of that window only.
Nothing is typed unless the window in front belongs to the tested app."""
import ctypes as C, struct, time, zlib
from ctypes import wintypes as W

u, g, d = C.WinDLL("user32", use_last_error=True), C.WinDLL("gdi32"), C.WinDLL("dwmapi")
u.SetProcessDpiAwarenessContext.argtypes = [C.c_void_p]
u.SetProcessDpiAwarenessContext(C.c_void_p(-4))
for f, r, a in ((u.GetForegroundWindow, W.HWND, []), (u.GetDC, W.HDC, [W.HWND]), (u.ReleaseDC, C.c_int, [W.HWND, W.HDC]),
                (u.GetWindowThreadProcessId, W.DWORD, [W.HWND, C.POINTER(W.DWORD)]), (u.ShowWindow, W.BOOL, [W.HWND, C.c_int]),
                (u.SetForegroundWindow, W.BOOL, [W.HWND]), (u.GetWindowRect, W.BOOL, [W.HWND, C.POINTER(W.RECT)]),
                (u.SetWindowPos, W.BOOL, [W.HWND, W.HWND, C.c_int, C.c_int, C.c_int, C.c_int, W.UINT]),
                (u.PostMessageW, W.BOOL, [W.HWND, W.UINT, W.WPARAM, W.LPARAM]), (u.IsWindowVisible, W.BOOL, [W.HWND]),
                (u.GetKeyboardLayoutList, C.c_int, [C.c_int, C.POINTER(C.c_void_p)]), (u.IsHungAppWindow, W.BOOL, [W.HWND]),
                (u.IsWindow, W.BOOL, [W.HWND]), (u.GetKeyboardLayout, C.c_void_p, [W.DWORD]), (u.MapVirtualKeyW, W.UINT, [W.UINT, W.UINT]),
                (g.CreateCompatibleDC, W.HDC, [W.HDC]), (g.CreateCompatibleBitmap, W.HBITMAP, [W.HDC, C.c_int, C.c_int]),
                (g.SelectObject, W.HGDIOBJ, [W.HDC, W.HGDIOBJ]), (g.DeleteObject, W.BOOL, [W.HGDIOBJ]), (g.DeleteDC, W.BOOL, [W.HDC]),
                (g.SetStretchBltMode, C.c_int, [W.HDC, C.c_int]),
                (g.StretchBlt, W.BOOL, [W.HDC, C.c_int, C.c_int, C.c_int, C.c_int, W.HDC, C.c_int, C.c_int, C.c_int, C.c_int, W.DWORD]),
                (g.GetDIBits, C.c_int, [W.HDC, W.HBITMAP, W.UINT, W.UINT, C.c_void_p, C.c_void_p, W.UINT]),
                (d.DwmGetWindowAttribute, C.c_long, [W.HWND, W.DWORD, C.c_void_p, W.DWORD])):
    f.restype, f.argtypes = r, a


class MI(C.Structure):
    _fields_ = [("dx", W.LONG), ("dy", W.LONG), ("data", W.DWORD), ("flags", W.DWORD), ("time", W.DWORD), ("extra", C.c_size_t)]
class KI(C.Structure):
    _fields_ = [("vk", W.WORD), ("scan", W.WORD), ("flags", W.DWORD), ("time", W.DWORD), ("extra", C.c_size_t)]
class U(C.Union):
    _fields_ = [("mi", MI), ("ki", KI)]
class INPUT(C.Structure):
    _fields_ = [("type", W.DWORD), ("u", U)]
u.SendInput.argtypes = [W.UINT, C.POINTER(INPUT), C.c_int]

VK = dict(ctrl=0x11, shift=0x10, alt=0x12, enter=0x0D, esc=0x1B, tab=9, space=0x20, back=8, delete=0x2E, home=0x24, end=0x23,
          left=0x25, up=0x26, right=0x27, down=0x28, pageup=0x21, pagedown=0x22, altgr=0xA5, **{f"f{i}": 0x6F + i for i in range(1, 13)},
          **{c: ord(c.upper()) for c in "abcdefghijklmnopqrstuvwxyz0123456789"},
          **{"/": 0xBF, ".": 0xBE, ",": 0xBC, "-": 0xBD, "=": 0xBB, "[": 0xDB, "]": 0xDD, "\\": 0xDC, ";": 0xBA, "'": 0xDE, "`": 0xC0})
EXT = {0x2E, 0x24, 0x23, 0x25, 0x26, 0x27, 0x28, 0x21, 0x22, 0xA5}


class NotInFront(RuntimeError):
    pass


class Gui:
    def __init__(self, pid, limit=40):
        self.pid, end = pid, time.time() + limit
        self._hwnd = None
        while not self.window():
            if time.time() > end:
                raise RuntimeError("no window")
            time.sleep(0.2)
        # The splash goes when the main window comes.
        time.sleep(1.5)
        self.place()
        self.front()
        self.layout(0x0409)

    def windows(self):
        found = []
        @C.WINFUNCTYPE(W.BOOL, W.HWND, W.LPARAM)
        def each(h, _):
            p = W.DWORD()
            u.GetWindowThreadProcessId(h, C.byref(p))
            if p.value == self.pid and u.IsWindowVisible(h):
                r = W.RECT()
                u.GetWindowRect(h, C.byref(r))
                found.append(((r.right - r.left) * (r.bottom - r.top), h))
            return True
        u.EnumWindows(each, 0)
        return [h for a, h in sorted(found, key=lambda x: -x[0]) if a > 40000]

    def window(self):
        return next(iter(self.windows()), None)

    @property
    def hwnd(self):
        if not (self._hwnd and u.IsWindow(self._hwnd) and u.IsWindowVisible(self._hwnd)):
            self._hwnd = self.window()
            if not self._hwnd:
                raise RuntimeError("the window is gone")
        return self._hwnd

    def place(self, x=60, y=40, w=2000, h=1300):
        u.SetWindowPos(self.hwnd, None, x, y, w, h, 0x0014)
        time.sleep(0.4)

    def ours(self):
        p = W.DWORD()
        u.GetWindowThreadProcessId(u.GetForegroundWindow(), C.byref(p))
        return p.value == self.pid

    def front(self):
        for _ in range(6):
            if self.ours():
                return
            u.SetForegroundWindow(self.hwnd)
            time.sleep(0.3)
            if self.ours():
                return
            # A window that is restored comes to the front by itself.
            u.ShowWindow(self.hwnd, 6)
            time.sleep(0.3)
            u.ShowWindow(self.hwnd, 9)
            time.sleep(0.6)
        raise NotInFront("another window is in front")

    def _send(self, *items):
        if not self.ours():
            self.front()
        arr = (INPUT * len(items))(*items)
        u.SendInput(len(items), arr, C.sizeof(INPUT))

    def _key(self, vk, up):
        i = INPUT(type=1)
        i.u.ki = KI(vk, u.MapVirtualKeyW(vk, 0), (2 if up else 0) | (1 if vk in EXT else 0), 0, 0)
        return i

    def key(self, chord, times=1, pause=0.12):
        keys = [VK[k] for k in ("-" if chord == "-" else chord).split("+")]
        for _ in range(times):
            for k in keys:
                self._send(self._key(k, False))
                time.sleep(0.015)
            for k in reversed(keys):
                i = self._key(k, True)
                u.SendInput(1, (INPUT * 1)(i), C.sizeof(INPUT))
            time.sleep(pause if times == 1 else 0.02)

    def text(self, text, pause=0.02):
        for ch in text:
            if ch == "\n":
                self.key("enter")
                continue
            for unit in struct.unpack(f"<{len(ch.encode('utf-16-le')) // 2}H", ch.encode("utf-16-le")):
                a, b = INPUT(type=1), INPUT(type=1)
                a.u.ki, b.u.ki = KI(0, unit, 4, 0, 0), KI(0, unit, 6, 0, 0)
                self._send(a, b)
            time.sleep(pause)

    def frame(self):
        r = W.RECT()
        if d.DwmGetWindowAttribute(self.hwnd, 9, C.byref(r), C.sizeof(r)):
            u.GetWindowRect(self.hwnd, C.byref(r))
        return r

    def mouse(self, x, y, button=None, wheel=0):
        self.front()
        r = self.frame()
        u.SetCursorPos(r.left + x, r.top + y)
        time.sleep(0.1)
        if wheel:
            i = INPUT(type=0)
            i.u.mi = MI(0, 0, wheel & 0xFFFFFFFF, 0x0800, 0, 0)
            self._send(i)
        if button:
            down, up = {"left": (2, 4), "right": (8, 16)}[button]
            for f in (down, up):
                i = INPUT(type=0)
                i.u.mi = MI(0, 0, 0, f, 0, 0)
                self._send(i)
                time.sleep(0.04)
        time.sleep(0.15)

    def layout(self, lang):
        """Switches the keyboard of the app's window only, among the ones the user has."""
        have = (C.c_void_p * 16)()
        n = u.GetKeyboardLayoutList(16, have)
        for h in have[:n]:
            if (h or 0) & 0xFFFF == lang:
                u.PostMessageW(self.hwnd, 0x50, 0, h)
                time.sleep(0.4)
                return True
        return False

    def hung(self):
        return bool(u.IsHungAppWindow(self.hwnd))

    def shot(self, path, scale=0.5):
        if not self.ours():
            self.front()
        time.sleep(0.25)
        r = self.frame()
        w, h = r.right - r.left, r.bottom - r.top
        ow, oh = int(w * scale), int(h * scale)
        screen = u.GetDC(None)
        mem, bmp = g.CreateCompatibleDC(screen), g.CreateCompatibleBitmap(screen, ow, oh)
        old = g.SelectObject(mem, bmp)
        g.SetStretchBltMode(mem, 4)
        g.StretchBlt(mem, 0, 0, ow, oh, screen, r.left, r.top, w, h, 0x00CC0020)
        g.SelectObject(mem, old)
        head = struct.pack("<IiiHHIIiiII", 40, ow, -oh, 1, 32, 0, 0, 0, 0, 0, 0)
        info, data = C.create_string_buffer(head + b"\0" * 16), C.create_string_buffer(ow * oh * 4)
        g.GetDIBits(mem, bmp, 0, oh, data, info, 0)
        g.DeleteObject(bmp); g.DeleteDC(mem); u.ReleaseDC(None, screen)
        raw, rows = data.raw, bytearray()
        for y in range(oh):
            row = raw[y * ow * 4:(y + 1) * ow * 4]
            out = bytearray(ow * 3)
            out[0::3], out[1::3], out[2::3] = row[2::4], row[1::4], row[0::4]
            rows += b"\0" + out
        def chunk(t, b):
            return struct.pack(">I", len(b)) + t + b + struct.pack(">I", zlib.crc32(t + b))
        with open(path, "wb") as f:
            f.write(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", ow, oh, 8, 2, 0, 0, 0))
                    + chunk(b"IDAT", zlib.compress(bytes(rows), 6)) + chunk(b"IEND", b""))
