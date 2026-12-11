"""Tiny Xlib helper (ctypes, no dependencies): screenshots to PNG, focus query, fake clicks.
Used by shots.py because xdotool and ImageMagick are not installed in this environment."""
import ctypes, ctypes.util, struct, subprocess, zlib, re

X = ctypes.CDLL(ctypes.util.find_library("X11") or "libX11.so.6")
try:
    XT = ctypes.CDLL(ctypes.util.find_library("Xtst") or "libXtst.so.6")
except OSError:
    XT = None


class XImage(ctypes.Structure):
    _fields_ = [("width", ctypes.c_int), ("height", ctypes.c_int), ("xoffset", ctypes.c_int), ("format", ctypes.c_int),
                ("data", ctypes.c_void_p), ("byte_order", ctypes.c_int), ("bitmap_unit", ctypes.c_int),
                ("bitmap_bit_order", ctypes.c_int), ("bitmap_pad", ctypes.c_int), ("depth", ctypes.c_int),
                ("bytes_per_line", ctypes.c_int), ("bits_per_pixel", ctypes.c_int),
                ("red_mask", ctypes.c_ulong), ("green_mask", ctypes.c_ulong), ("blue_mask", ctypes.c_ulong)]


X.XOpenDisplay.restype = ctypes.c_void_p
X.XOpenDisplay.argtypes = [ctypes.c_char_p]
X.XDefaultRootWindow.restype = ctypes.c_ulong
X.XDefaultRootWindow.argtypes = [ctypes.c_void_p]
X.XGetImage.restype = ctypes.POINTER(XImage)
X.XGetImage.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_int, ctypes.c_int, ctypes.c_uint, ctypes.c_uint, ctypes.c_ulong, ctypes.c_int]
X.XGetInputFocus.argtypes = [ctypes.c_void_p, ctypes.POINTER(ctypes.c_ulong), ctypes.POINTER(ctypes.c_int)]
X.XSetInputFocus.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_int, ctypes.c_ulong]
X.XCreateSimpleWindow.restype = ctypes.c_ulong
X.XCreateSimpleWindow.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_int, ctypes.c_int, ctypes.c_uint, ctypes.c_uint, ctypes.c_uint, ctypes.c_ulong, ctypes.c_ulong]
X.XMapWindow.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
X.XSync.argtypes = [ctypes.c_void_p, ctypes.c_int]
X.XFlush.argtypes = [ctypes.c_void_p]
X.XWarpPointer.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_ulong, ctypes.c_int, ctypes.c_int, ctypes.c_uint, ctypes.c_uint, ctypes.c_int, ctypes.c_int]
X.XDestroyImage.argtypes = [ctypes.POINTER(XImage)]


class Display:
    def __init__(self, name):
        self.name = name
        self.d = X.XOpenDisplay(name.encode())
        if not self.d:
            raise RuntimeError(f"cannot open {name}")
        self.root = X.XDefaultRootWindow(self.d)

    def focus(self):
        w, r = ctypes.c_ulong(), ctypes.c_int()
        X.XGetInputFocus(self.d, ctypes.byref(w), ctypes.byref(r))
        return w.value

    def make_window(self, x=10, y=10, w=200, h=100):
        win = X.XCreateSimpleWindow(self.d, self.root, x, y, w, h, 0, 0, 0xFFFFFF)
        X.XMapWindow(self.d, win)
        X.XSync(self.d, 0)
        return win

    def set_focus(self, win):
        X.XSetInputFocus(self.d, win, 2, 0)  # RevertToParent, CurrentTime
        X.XSync(self.d, 0)

    def click(self, x, y):
        X.XWarpPointer(self.d, 0, self.root, 0, 0, 0, 0, x, y)
        X.XSync(self.d, 0)
        XT.XTestFakeButtonEvent.argtypes = [ctypes.c_void_p, ctypes.c_uint, ctypes.c_int, ctypes.c_ulong]
        for down in (1, 0):
            XT.XTestFakeButtonEvent(self.d, 1, down, 0)
            X.XSync(self.d, 0)

    def png(self, path, rect=None):
        """Save the screen (or rect=(x,y,w,h)) as PNG."""
        attrs = subprocess.run(["xwininfo", "-display", self.name, "-root"], capture_output=True, text=True).stdout
        sw = int(re.search(r"Width: (\d+)", attrs).group(1))
        sh = int(re.search(r"Height: (\d+)", attrs).group(1))
        x, y, w, h = rect or (0, 0, sw, sh)
        x, y = max(0, x), max(0, y)
        w, h = min(w, sw - x), min(h, sh - y)
        img = X.XGetImage(self.d, self.root, x, y, w, h, 0xFFFFFFFF, 2)
        bpl, bpp = img.contents.bytes_per_line, img.contents.bits_per_pixel // 8
        raw = ctypes.string_at(img.contents.data, bpl * h)
        rows = bytearray()
        for r in range(h):
            line = raw[r * bpl:r * bpl + w * bpp]
            rows.append(0)
            for i in range(w):
                b, g, rr = line[i * bpp], line[i * bpp + 1], line[i * bpp + 2]
                rows += bytes((rr, g, b))
        X.XDestroyImage(img)

        def chunk(t, d):
            return struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d))
        open(path, "wb").write(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(bytes(rows), 6)) + chunk(b"IEND", b""))

    def windows(self):
        """[(id, name, x, y, w, h, override_redirect)] for mapped top-level windows."""
        out = subprocess.run(["xwininfo", "-display", self.name, "-root", "-children"], capture_output=True, text=True).stdout
        res = []
        for m in re.finditer(r"^\s+(0x[0-9a-f]+) (\"[^\"]*\"|\(has no name\)): .*?  (\d+)x(\d+)\+(-?\d+)\+(-?\d+)", out, re.M):
            wid, name = int(m.group(1), 16), m.group(2).strip('"')
            info = subprocess.run(["xwininfo", "-display", self.name, "-id", hex(wid)], capture_output=True, text=True).stdout
            mapped = "IsViewable" in info
            orr = "Override Redirect State: yes" in info
            if mapped:
                res.append((wid, name, int(m.group(5)), int(m.group(6)), int(m.group(3)), int(m.group(4)), orr))
        return res
