"""icon.py <exe> <work> <shots>: which icon the file, the window and the taskbar button get."""
import ctypes as C, struct, sys, time, zlib
from ctypes import wintypes as W
from pathlib import Path
from ide import Ide
from gui import Gui, u, g
exe, work, shots = sys.argv[1], Path(sys.argv[2]), Path(sys.argv[3])
k, sh = C.WinDLL("kernel32", use_last_error=True), C.WinDLL("shell32")
k.LoadLibraryExW.restype, k.LoadLibraryExW.argtypes = C.c_void_p, [W.LPCWSTR, C.c_void_p, W.DWORD]
m = k.LoadLibraryExW(exe, None, 2)
CB = C.WINFUNCTYPE(W.BOOL, C.c_void_p, C.c_void_p, C.c_void_p, C.c_void_p)
k.EnumResourceNamesW.argtypes = [C.c_void_p, C.c_void_p, CB, C.c_void_p]
for kind, title in ((14, "icon groups"), (3, "icon pictures"), (16, "version"), (24, "manifest")):
    names = []
    def each(mod, t, n, x):
        names.append(n if (n or 0) < 65536 else C.wstring_at(n))
        return True
    k.EnumResourceNamesW(m, kind, CB(each), None)
    print(title, names)
u.DrawIconEx.argtypes = [W.HDC, C.c_int, C.c_int, W.HICON, C.c_int, C.c_int, W.UINT, W.HBRUSH, W.UINT]
u.SendMessageW.restype, u.SendMessageW.argtypes = C.c_ssize_t, [W.HWND, W.UINT, W.WPARAM, W.LPARAM]
u.GetClassLongPtrW.restype, u.GetClassLongPtrW.argtypes = C.c_size_t, [W.HWND, C.c_int]
u.GetDC.restype = W.HDC


def save(icon, size, path):
    if not icon:
        return print("  none for", path.name)
    screen = u.GetDC(None)
    mem, bmp = g.CreateCompatibleDC(screen), g.CreateCompatibleBitmap(screen, size, size)
    g.SelectObject(mem, bmp)
    u.DrawIconEx(mem, 0, 0, icon, size, size, 0, None, 3)
    info = C.create_string_buffer(struct.pack("<IiiHHIIiiII", 40, size, -size, 1, 32, 0, 0, 0, 0, 0, 0) + b"\0" * 16)
    data = C.create_string_buffer(size * size * 4)
    g.GetDIBits(mem, bmp, 0, size, data, info, 0)
    raw = data.raw
    rows = b"".join(b"\0" + b"".join(bytes((raw[i + 2], raw[i + 1], raw[i])) for i in range(y * size * 4, (y + 1) * size * 4, 4)) for y in range(size))
    chunk = lambda t, b: struct.pack(">I", len(b)) + t + b + struct.pack(">I", zlib.crc32(t + b))
    path.write_bytes(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", size, size, 8, 2, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b""))
    print("  ", path.name, "colours", len(set(raw[i:i + 3] for i in range(0, len(raw), 4))))


big, small = (C.c_void_p * 1)(), (C.c_void_p * 1)()
sh.ExtractIconExW.argtypes = [W.LPCWSTR, C.c_int, C.c_void_p, C.c_void_p, W.UINT]
print("icons in the file:", sh.ExtractIconExW(exe, -1, None, None, 0), "got", sh.ExtractIconExW(exe, 0, big, small, 1))
save(big[0], 32, shots / "icon-file-32.png"); save(small[0], 16, shots / "icon-file-16.png")
ide = Ide(exe, work.parent / "homes" / "icon", work / "docker-app", []).connect()
ui = Gui(ide.app.pid)
time.sleep(1)
for name, value in (("window big", u.SendMessageW(ui.hwnd, 0x7F, 1, 0)), ("window small", u.SendMessageW(ui.hwnd, 0x7F, 0, 0)),
                    ("window small2", u.SendMessageW(ui.hwnd, 0x7F, 2, 0)), ("class big", u.GetClassLongPtrW(ui.hwnd, -14)), ("class small", u.GetClassLongPtrW(ui.hwnd, -34))):
    print(name, hex(value or 0))
    save(value, 32, shots / f"icon-{name.replace(' ', '-')}.png")
u.PostMessageW(ui.hwnd, 0x10, 0, 0)
ide.app.wait(10); ide.close(3)
