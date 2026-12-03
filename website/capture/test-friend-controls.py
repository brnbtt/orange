"""Verify the friend menu and per-friend mute with native mouse and keyboard input."""
import argparse
import ctypes as C
from ctypes import wintypes as W
import json
import os
from pathlib import Path
import subprocess
import time

p = argparse.ArgumentParser(description=__doc__)
p.add_argument("worktree", type=Path)
p.add_argument("--binary", type=Path)
args = p.parse_args()
root = args.worktree.resolve()
assert (root / "crates/orange-client/src/capture_fixture.rs").is_file(), "Use a disposable fixture"

u = C.WinDLL("user32", use_last_error=True)
gdi = C.WinDLL("gdi32", use_last_error=True)
u.SetProcessDpiAwarenessContext.argtypes = [W.HANDLE]
u.SetProcessDpiAwarenessContext(C.c_void_p(-4))
u.GetClientRect.argtypes = [W.HWND, C.POINTER(W.RECT)]
u.GetWindowThreadProcessId.argtypes = [W.HWND, C.POINTER(W.DWORD)]
u.IsWindowVisible.argtypes = [W.HWND]
u.SetForegroundWindow.argtypes = [W.HWND]
u.GetForegroundWindow.restype = W.HWND
u.GetCursorPos.argtypes = [C.POINTER(W.POINT)]
u.SetCursorPos.argtypes = [C.c_int, C.c_int]
u.ClientToScreen.argtypes = [W.HWND, C.POINTER(W.POINT)]
u.GetDC.argtypes = [W.HWND]
u.GetDC.restype = W.HDC
u.ReleaseDC.argtypes = [W.HWND, W.HDC]
u.PrintWindow.argtypes = [W.HWND, W.HDC, W.UINT]
gdi.CreateCompatibleDC.argtypes = [W.HDC]
gdi.CreateCompatibleDC.restype = W.HDC
gdi.CreateCompatibleBitmap.argtypes = [W.HDC, C.c_int, C.c_int]
gdi.CreateCompatibleBitmap.restype = W.HBITMAP
gdi.SelectObject.argtypes = [W.HDC, W.HANDLE]
gdi.SelectObject.restype = W.HANDLE
gdi.DeleteObject.argtypes = [W.HANDLE]
gdi.DeleteDC.argtypes = [W.HDC]
gdi.GetPixel.argtypes = [W.HDC, C.c_int, C.c_int]
gdi.GetPixel.restype = W.DWORD
callback_type = C.WINFUNCTYPE(W.BOOL, W.HWND, W.LPARAM)
u.EnumWindows.argtypes = [callback_type, W.LPARAM]

class Mouse(C.Structure):
    _fields_ = [("dx", W.LONG), ("dy", W.LONG), ("data", W.DWORD), ("flags", W.DWORD), ("time", W.DWORD), ("extra", W.WPARAM)]
class Keyboard(C.Structure):
    _fields_ = [("vk", W.WORD), ("scan", W.WORD), ("flags", W.DWORD), ("time", W.DWORD), ("extra", W.WPARAM)]
class InputData(C.Union):
    _fields_ = [("mouse", Mouse), ("keyboard", Keyboard)]
class Input(C.Structure):
    _anonymous_ = ("data",)
    _fields_ = [("type", W.DWORD), ("data", InputData)]
u.SendInput.argtypes = [W.UINT, C.POINTER(Input), C.c_int]

def send(event):
    assert u.SendInput(1, C.byref(event), C.sizeof(Input)) == 1

def key(vk):
    send(Input(type=1, keyboard=Keyboard(vk=vk)))
    send(Input(type=1, keyboard=Keyboard(vk=vk, flags=2)))

def click(hwnd, x, y):
    assert u.GetForegroundWindow() == hwnd, "Fixture lost foreground ownership"
    rect = W.RECT(); u.GetClientRect(hwnd, C.byref(rect))
    point = W.POINT(int(x * rect.right / 480), int(y * rect.bottom / 660))
    u.ClientToScreen(hwnd, C.byref(point)); u.SetCursorPos(point.x, point.y)
    send(Input(type=0, mouse=Mouse(flags=2)))
    send(Input(type=0, mouse=Mouse(flags=4)))
    time.sleep(.2)

def preferences():
    time.sleep(.2)
    return json.loads((root / "capture-profile/orange/preferences.json").read_text())

def button_has_light_outline(hwnd, x, y):
    # Sample the options button's left border, away from its glyph. A pale
    # focus outline there after a pointer-only interaction is the regression.
    rect = W.RECT(); u.GetClientRect(hwnd, C.byref(rect))
    column = round((x - 12) * rect.right / 480)
    top = round((y - 8) * rect.bottom / 660)
    bottom = round((y + 8) * rect.bottom / 660)
    dc = u.GetDC(hwnd)
    memory = gdi.CreateCompatibleDC(dc)
    bitmap = gdi.CreateCompatibleBitmap(dc, rect.right, rect.bottom)
    old = gdi.SelectObject(memory, bitmap)
    try:
        assert u.PrintWindow(hwnd, memory, 3), "Could not capture the fixture window"
        for dx in range(-2, 3):
            for row in range(top, bottom):
                rgb = gdi.GetPixel(memory, column + dx, row)
                if min(rgb & 255, (rgb >> 8) & 255, (rgb >> 16) & 255) >= 110:
                    return True
        return False
    finally:
        gdi.SelectObject(memory, old)
        gdi.DeleteObject(bitmap)
        gdi.DeleteDC(memory)
        u.ReleaseDC(hwnd, dc)

def menu_has_orange_outline(hwnd, x, y):
    # The upper edge is still visible when the anchored menu opens below it.
    rect = W.RECT(); u.GetClientRect(hwnd, C.byref(rect))
    column = round(x * rect.right / 480)
    top = round((y - 21) * rect.bottom / 660)
    bottom = round((y + 21) * rect.bottom / 660)
    dc = u.GetDC(hwnd)
    memory = gdi.CreateCompatibleDC(dc)
    bitmap = gdi.CreateCompatibleBitmap(dc, rect.right, rect.bottom)
    old = gdi.SelectObject(memory, bitmap)
    try:
        assert u.PrintWindow(hwnd, memory, 3), "Could not capture the fixture window"
        for row in range(top, bottom):
            rgb = gdi.GetPixel(memory, column, row)
            red, green = rgb & 255, (rgb >> 8) & 255
            if red >= 185 and red - green >= 80:
                return True
        return False
    finally:
        gdi.SelectObject(memory, old)
        gdi.DeleteObject(bitmap)
        gdi.DeleteDC(memory)
        u.ReleaseDC(hwnd, dc)

env = os.environ.copy()
env.update(ORANGE_CAPTURE_ASSETS=str(root / "capture-art"), ORANGE_CAPTURE_SCREEN="home", APPDATA=str(root / "capture-profile"), LOCALAPPDATA=str(root / "capture-local"), ORANGE_SERVER="ws://127.0.0.1:9/ws")
process = subprocess.Popen([str(args.binary or root / "target/debug/orange-tray.exe")], env=env, cwd=root)
cursor = W.POINT(); u.GetCursorPos(C.byref(cursor))
try:
    found = []
    @callback_type
    def find(hwnd, _):
        pid = W.DWORD(); u.GetWindowThreadProcessId(hwnd, C.byref(pid))
        if pid.value == process.pid and u.IsWindowVisible(hwnd): found.append(hwnd)
        return True
    deadline = time.monotonic() + 10
    while not found and time.monotonic() < deadline:
        assert process.poll() is None, "Fixture exited before paint"
        u.EnumWindows(find, 0); time.sleep(.1)
    assert found, "No fixture window"
    hwnd = found[0]
    # A background test runner can otherwise hit Windows' foreground lock.
    key(0x12)
    assert u.SetForegroundWindow(hwnd)
    time.sleep(1)
    first_friend_menu = (434, 207)
    # Pointer only: open the menu, dismiss it by clicking empty space. Focus
    # returns to the button, but no keyboard was used, so no ring may show.
    click(hwnd, *first_friend_menu)
    click(hwnd, 240, 520)
    time.sleep(.3)
    assert not button_has_light_outline(hwnd, *first_friend_menu), "Mouse-dismissed menu left a focus outline"
    click(hwnd, *first_friend_menu)
    assert menu_has_orange_outline(hwnd, *first_friend_menu), "Open friend menu has no selected accent"
    key(0x1B)
    time.sleep(.2)
    assert not menu_has_orange_outline(hwnd, *first_friend_menu), "Closed friend menu kept its orange outline"
    click(hwnd, *first_friend_menu)
    key(0x0D)
    account = preferences()["friend_accounts"]["100000000000000001"]
    assert account["muted_stream_alert_friend_ids"] == ["demo-fragbyte"]
    click(hwnd, *first_friend_menu)
    key(0x09); time.sleep(.2)
    key(0x1B); time.sleep(.2)
    click(hwnd, *first_friend_menu)
    key(0x20)
    account = preferences()["friend_accounts"]["100000000000000001"]
    assert account["muted_stream_alert_friend_ids"] == []
    assert [f["id"] for f in account["friends"]] == ["demo-fragbyte", "demo-nightshift"]
    print("PASS: Enter mutes, Tab/Escape dismisses, Space unmutes the same friend")
finally:
    process.terminate(); process.wait(timeout=10)
    u.SetCursorPos(cursor.x, cursor.y)
