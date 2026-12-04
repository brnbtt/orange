"""Exercise picker cursor choices with native input and a harmless host stub.

Use a prepared disposable fixture. This moves the pointer and restores it.
The stub records the real child arguments without starting capture or a room.
"""
import argparse
import ctypes as C
from ctypes import wintypes as W
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time

p = argparse.ArgumentParser(description=__doc__)
p.add_argument("worktree", type=Path)
p.add_argument("--binary", type=Path)
args = p.parse_args()
root = args.worktree.resolve()
assert (root / "crates/orange-client/src/capture_fixture.rs").is_file(), "Use a disposable fixture"
binary = (args.binary or root / "target/debug/orange-tray.exe").resolve()

u = C.WinDLL("user32", use_last_error=True)
u.SetProcessDpiAwarenessContext.argtypes = [W.HANDLE]
u.SetProcessDpiAwarenessContext(C.c_void_p(-4))
u.GetClientRect.argtypes = [W.HWND, C.POINTER(W.RECT)]
u.GetWindowThreadProcessId.argtypes = [W.HWND, C.POINTER(W.DWORD)]
u.IsWindowVisible.argtypes = [W.HWND]
u.SetForegroundWindow.argtypes = [W.HWND]
u.GetForegroundWindow.restype = W.HWND
u.SetWindowPos.argtypes = [W.HWND, W.HWND, C.c_int, C.c_int, C.c_int, C.c_int, W.UINT]
u.GetCursorPos.argtypes = [C.POINTER(W.POINT)]
u.SetCursorPos.argtypes = [C.c_int, C.c_int]
u.ClientToScreen.argtypes = [W.HWND, C.POINTER(W.POINT)]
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

def bring_forward(hwnd):
    u.SetWindowPos(hwnd, W.HWND(-1), 0, 0, 0, 0, 0x0001 | 0x0002 | 0x0040)
    key(0x12)
    u.SetForegroundWindow(hwnd)
    time.sleep(.25)

def click(hwnd, pos):
    bring_forward(hwnd)
    rect = W.RECT(); assert u.GetClientRect(hwnd, C.byref(rect))
    point = W.POINT(int(pos[0] * rect.right / 480), int(pos[1] * rect.bottom / 660))
    assert u.ClientToScreen(hwnd, C.byref(point))
    u.SetCursorPos(point.x, point.y)
    send(Input(type=0, mouse=Mouse(flags=2)))
    send(Input(type=0, mouse=Mouse(flags=4)))
    time.sleep(.25)

stub = r'''
fn main() {
    let path = std::env::var("ORANGE_TEST_CURSOR_ARGS").unwrap();
    let tmp = format!("{path}.tmp");
    std::fs::write(&tmp, std::env::args().skip(1).collect::<Vec<_>>().join("\n")).unwrap();
    std::fs::rename(tmp, path).unwrap();
    println!("Share this code: ABC-234");
}
'''
cursor = W.POINT(); u.GetCursorPos(C.byref(cursor))
try:
    with tempfile.TemporaryDirectory(prefix="cursor-test-", dir=root) as temporary:
        temporary = Path(temporary)
        shutil.copy2(binary, temporary / "orange-tray.exe")
        (temporary / "stub.rs").write_text(stub, encoding="utf-8")
        subprocess.run(["rustc", str(temporary / "stub.rs"), "-o", str(temporary / "orange.exe")], check=True)
        for kind, action, expected in [
            ("screen", "default", "true"), ("screen", "toggle", "false"),
            ("window", "default", "false"), ("window", "toggle", "true"),
            # Mouse-only checkbox toggles once. A following key must not
            # activate the source card or toggle the checkbox a second time.
            ("screen", "space-after-mouse", "false"),
            ("screen", "enter-after-mouse", "false"),
            ("window", "space-after-mouse", "true"),
            ("window", "enter-after-mouse", "true"),
        ]:
            argsfile = temporary / f"args-{kind}-{action}.txt"
            env = os.environ.copy()
            gst = env.get("GSTREAMER_1_0_ROOT_MSVC_X86_64") or str(Path(env["LOCALAPPDATA"])/"Programs/gstreamer/1.0/msvc_x86_64")
            env.update(ORANGE_CAPTURE_ASSETS=str(root / "capture-art"), ORANGE_CAPTURE_SCREEN="pick", APPDATA=str(root / "capture-profile"), LOCALAPPDATA=str(root / "capture-local"), ORANGE_SERVER="ws://127.0.0.1:9/ws", ORANGE_TEST_CURSOR_ARGS=str(argsfile), GSTREAMER_1_0_ROOT_MSVC_X86_64=gst)
            process = subprocess.Popen([str(temporary / "orange-tray.exe")], env=env, cwd=root)
            try:
                found = []
                @callback_type
                def find(hwnd, _):
                    pid = W.DWORD(); u.GetWindowThreadProcessId(hwnd, C.byref(pid))
                    if pid.value == process.pid and u.IsWindowVisible(hwnd): found.append(hwnd)
                    return True
                deadline = time.monotonic() + 15
                while not found and time.monotonic() < deadline:
                    assert process.poll() is None, "Fixture exited before paint"
                    u.EnumWindows(find, 0); time.sleep(.1)
                assert found, "No fixture window"
                hwnd = found[0]
                bring_forward(hwnd)
                time.sleep(1)
                checkbox = (138, 192) if kind == "screen" else (58, 392)
                if action == "toggle":
                    click(hwnd, checkbox)
                    assert not argsfile.exists(), "Checkbox click started a stream"
                if action == "space-after-mouse":
                    click(hwnd, checkbox)
                    key(0x20)
                    time.sleep(.25)
                    assert not argsfile.exists(), "Space after checkbox click started a stream"
                if action == "enter-after-mouse":
                    click(hwnd, checkbox)
                    key(0x0D)
                    time.sleep(.25)
                    assert not argsfile.exists(), "Enter after checkbox click started a stream"
                click(hwnd, (70, 165) if kind == "screen" else (30, 300))
                deadline = time.monotonic() + 5
                while not argsfile.exists() and time.monotonic() < deadline:
                    time.sleep(.05)
                assert argsfile.exists(), "Source click did not start the host"
                child_args = argsfile.read_text().splitlines()
                assert child_args[child_args.index("--hwnd") + 1] == ("0" if kind == "screen" else "1"), child_args
                assert child_args[child_args.index("--show-cursor") + 1] == expected, child_args
                print(f"PASS: {kind}, action={action}, show-cursor={expected}")
            finally:
                process.terminate(); process.wait(timeout=10)
finally:
    u.SetCursorPos(cursor.x, cursor.y)
