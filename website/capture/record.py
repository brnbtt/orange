"""Record short native clips of Orange for the website's animations.

Two clips, both real renders recorded with Desktop Duplication (ddagrab) so
GPU-presented content is captured exactly as it appears on screen:

  client  The prepared capture fixture's Home screen: friends list entrance,
          hovering a live friend, switching to Requests and back.
  player  `orange preview --connecting` over an original demo-game frame:
          the joining surface walking its stages, the reveal, and the
          overlay controls waking under the pointer.

Usage, from this directory with a prepared fixture and a release `orange.exe`:

  python record.py client C:\\path\\to\\fixture-worktree --binary PATH --output DIR
  python record.py player C:\\path\\to\\fixture-worktree --binary PATH --output DIR

Each run writes a lossless `<kind>.mkv` to DIR. The recording starts before
the window opens, so trim to the first frame where the window is on screen
(the 1.5 recordings: 2.034 s for client, 1.934 s for player), then encode:

  ffmpeg -ss 2.034 -to 15.4 -i client.mkv -vf "scale=540:-2:flags=lanczos,fps=24,fade=t=out:st=12.85:d=0.5" -c:v libwebp_anim -q:v 78 -compression_level 6 -loop 0 home-loop.webp
  ffmpeg -ss 1.934 -to 14.9 -i player.mkv -vf "scale=1280:-2:flags=lanczos,fps=30,fade=t=out:st=12.45:d=0.5" -c:v libwebp_anim -q:v 80 -compression_level 6 -loop 0 watch-loop.webp
  ffmpeg -ss 10.5 -i player.mkv -frames:v 1 -vf "scale=1280:-2:flags=lanczos" watch.png

The fade to black at the end makes the loop's restart read as intentional.
The pointer is hidden in the recording and put back where it was afterwards.
Do not touch the mouse while a clip records: the storyboard drives the real
pointer, and the window is made topmost so nothing covers it.
"""
import argparse
import ctypes as C
from ctypes import wintypes as W
import os
from pathlib import Path
import subprocess
import time

parser = argparse.ArgumentParser()
parser.add_argument("kind", choices=["client", "player"])
parser.add_argument("worktree", type=Path)
parser.add_argument("--binary", type=Path, required=True)
parser.add_argument("--output", type=Path, required=True)
parser.add_argument("--fps", type=int, default=30)
args = parser.parse_args()

u = C.WinDLL("user32", use_last_error=True)
u.SetProcessDpiAwarenessContext.argtypes = [W.HANDLE]
u.SetProcessDpiAwarenessContext(C.c_void_p(-4))
u.GetClientRect.argtypes = [W.HWND, C.POINTER(W.RECT)]
u.ClientToScreen.argtypes = [W.HWND, C.POINTER(W.POINT)]
u.GetWindowThreadProcessId.argtypes = [W.HWND, C.POINTER(W.DWORD)]
u.IsWindowVisible.argtypes = [W.HWND]
u.SetForegroundWindow.argtypes = [W.HWND]
u.SetCursorPos.argtypes = [C.c_int, C.c_int]
u.GetCursorPos.argtypes = [C.POINTER(W.POINT)]
u.mouse_event.argtypes = [W.DWORD, W.DWORD, W.DWORD, W.DWORD, C.c_size_t]
callback_type = C.WINFUNCTYPE(W.BOOL, W.HWND, W.LPARAM)
u.EnumWindows.argtypes = [callback_type, W.LPARAM]
LEFTDOWN, LEFTUP = 0x0002, 0x0004


def bring_forward(hwnd):
    """Put the fixture window on top for real.

    SetForegroundWindow alone is refused for a background process, so the
    window could open behind a terminal: PrintWindow still captured it, but
    the pointer hovered the terminal instead and the picker showed the wrong
    card hovered. A topmost flag keeps it above everything; the Alt tap is the
    documented way to let this process hand it the foreground."""
    u.SetWindowPos.argtypes=[W.HWND,W.HWND,C.c_int,C.c_int,C.c_int,C.c_int,W.UINT]
    u.SetWindowPos(hwnd,W.HWND(-1),0,0,0,0,0x0001|0x0002|0x0040)
    u.keybd_event(0x12,0,0,0); u.keybd_event(0x12,0,0x0002,0)
    u.SetForegroundWindow(hwnd)
    time.sleep(.2)

def find_window(pid):
    found = []

    @callback_type
    def callback(hwnd, _):
        process = W.DWORD()
        u.GetWindowThreadProcessId(hwnd, C.byref(process))
        rect = W.RECT()
        u.GetClientRect(hwnd, C.byref(rect))
        if process.value == pid and u.IsWindowVisible(hwnd) and rect.right > 200:
            found.append(hwnd)
        return True

    u.EnumWindows(callback, 0)
    return found[0] if found else None


def client_box(hwnd):
    rect = W.RECT()
    u.GetClientRect(hwnd, C.byref(rect))
    origin = W.POINT(0, 0)
    u.ClientToScreen(hwnd, C.byref(origin))
    # Encoders want even dimensions.
    return origin.x, origin.y, rect.right & ~1, rect.bottom & ~1


def launch(command, env):
    process = subprocess.Popen(command, env=env, cwd=args.worktree,
                               stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    for _ in range(150):
        if process.poll() is not None:
            raise RuntimeError(f"exited early: {process.returncode}")
        hwnd = find_window(process.pid)
        if hwnd:
            return process, hwnd
        time.sleep(0.05)
    process.kill()
    raise RuntimeError("no window")


def stop(process):
    process.terminate()
    try:
        process.wait(timeout=10)
    except subprocess.TimeoutExpired:
        process.kill()


def record(box, path):
    x, y, w, h = box
    source = (f"ddagrab=output_idx=0:framerate={args.fps}:draw_mouse=0:"
              f"offset_x={x}:offset_y={y}:video_size={w}x{h},hwdownload,format=bgra")
    return subprocess.Popen(
        ["ffmpeg", "-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", source,
         "-c:v", "ffv1", "-pix_fmt", "bgra", str(path)],
        stdin=subprocess.PIPE)


def finish(recorder):
    recorder.stdin.write(b"q")
    recorder.stdin.flush()
    recorder.wait(timeout=30)


class Pointer:
    """Moves the real pointer in client coordinates, gliding between points
    so hover transitions play the way they do under a hand."""

    def __init__(self, hwnd, logical_width):
        self.hwnd = hwnd
        _, _, w, _ = client_box(hwnd)
        self.scale = w / logical_width
        self.at = None

    def screen(self, x, y):
        point = W.POINT(int(x * self.scale), int(y * self.scale))
        u.ClientToScreen(self.hwnd, C.byref(point))
        return point.x, point.y

    def glide(self, x, y, seconds=0.35):
        target = self.screen(x, y)
        start = self.at or target
        steps = max(1, int(seconds * 60))
        for step in range(1, steps + 1):
            t = step / steps
            t = t * t * (3 - 2 * t)
            u.SetCursorPos(int(start[0] + (target[0] - start[0]) * t),
                           int(start[1] + (target[1] - start[1]) * t))
            time.sleep(seconds / steps)
        self.at = target

    def click(self):
        u.mouse_event(LEFTDOWN, 0, 0, 0, 0)
        time.sleep(0.06)
        u.mouse_event(LEFTUP, 0, 0, 0, 0)


def client_clip(path):
    """Home: entrance, hover the live friend, Requests, back to Friends.

    Coordinates are logical pixels in the 480 x 660 fixture window."""
    env = os.environ.copy()
    worktree = args.worktree.resolve()
    env["ORANGE_CAPTURE_ASSETS"] = str(worktree / "capture-art")
    env["APPDATA"] = str(worktree / "capture-profile")
    env["LOCALAPPDATA"] = str(worktree / "capture-local")
    env["ORANGE_SERVER"] = "ws://127.0.0.1:9/ws"
    env["ORANGE_CAPTURE_SCREEN"] = "home"
    # A dry launch finds where the window opens, so the recording region is
    # already in place when the real launch paints its first frame.
    process, hwnd = launch([str(args.binary)], env)
    # The window is moved into place after it first appears.
    time.sleep(2.0)
    box = client_box(hwnd)
    stop(process)
    time.sleep(1.0)
    u.SetCursorPos(box[0] + box[2] + 40, box[1] + 40)
    recorder = record(box, path)
    time.sleep(1.2)
    process, hwnd = launch([str(args.binary)], env)
    try:
        bring_forward(hwnd)
        pointer = Pointer(hwnd, 480)
        time.sleep(2.2)
        pointer.glide(*ROW, 0.0)
        time.sleep(1.4)
        pointer.glide(*JOIN, 0.3)
        time.sleep(1.2)
        pointer.glide(*REQUESTS_TAB, 0.45)
        time.sleep(0.25)
        pointer.click()
        time.sleep(1.4)
        pointer.glide(*ACCEPT, 0.45)
        time.sleep(1.3)
        pointer.glide(*FRIENDS_TAB, 0.5)
        time.sleep(0.25)
        pointer.click()
        time.sleep(1.2)
        pointer.glide(480 + 30, 300, 0.3)
        time.sleep(1.6)
    finally:
        finish(recorder)
        stop(process)


def player_clip(path):
    art = args.worktree.resolve() / "capture-art" / "arena.png"
    command = [str(args.binary), "preview", "--connecting", "--image", str(art),
               "--size", "1920x1080", "--window", "1280x720", "--stage-seconds", "0.85",
               "--viewers", "3"]
    process, hwnd = launch(command, os.environ.copy())
    # The window is moved into place after it first appears.
    time.sleep(2.0)
    box = client_box(hwnd)
    stop(process)
    time.sleep(1.0)
    u.SetCursorPos(box[0] + box[2] + 40, box[1] + 40)
    recorder = record(box, path)
    time.sleep(1.2)
    process, hwnd = launch(command, os.environ.copy())
    try:
        bring_forward(hwnd)
        pointer = Pointer(hwnd, 1280)
        # Six stages, then the reveal settling.
        time.sleep(0.85 * 6 + 1.6)
        pointer.glide(1280 + 30, 420, 0.0)
        pointer.glide(900, 420, 0.5)
        pointer.glide(760, 470, 0.6)
        time.sleep(2.4)
        pointer.glide(1280 + 30, 470, 0.4)
        time.sleep(2.6)
    finally:
        finish(recorder)
        stop(process)


# Home screen targets, measured on the 480 x 660 fixture.
ROW = (200, 207)
JOIN = (389, 207)
REQUESTS_TAB = (152, 80)
FRIENDS_TAB = (55, 80)
ACCEPT = (412, 211)

args.output.mkdir(parents=True, exist_ok=True)
original = W.POINT()
u.GetCursorPos(C.byref(original))
try:
    target = args.output / f"{args.kind}.mkv"
    (client_clip if args.kind == "client" else player_clip)(target)
    print(f"{target}: {target.stat().st_size:,} bytes")
finally:
    u.SetCursorPos(original.x, original.y)
