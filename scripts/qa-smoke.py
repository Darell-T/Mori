import argparse
import base64
import ctypes
import ctypes.wintypes as wt
import hashlib
import json
import os
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
from datetime import datetime, timedelta, timezone
from pathlib import Path

try:
    from PIL import Image, ImageDraw, ImageStat
except ImportError:
    print("Pillow is required for qa-smoke.py (pip install pillow)", file=sys.stderr)
    sys.exit(1)


BUDGET_DIFF = """diff --git a/budget.py b/budget.py
--- a/budget.py
+++ b/budget.py
@@ -1,10 +1,22 @@
 import csv
+import re
 import sys
+from collections import defaultdict
+
+MONTH_PATTERN = re.compile(r"^\\d{4}(?:-\\d{2})?$")
 
-def load_expenses(path: str) -> list[dict[str, str]]:
+def load_expenses(path: str) -> list[tuple[str, str, float]]:
     with open(path, newline="", encoding="utf-8") as handle:
-        return list(csv.DictReader(handle))
+        return [(r["date"], r["category"], float(r["amount"])) for r in csv.DictReader(handle)]
+
+def monthly_summary(path: str, period: str) -> list[tuple[str, float]]:
+    totals: dict[str, float] = defaultdict(float)
+    for date, category, amount in load_expenses(path):
+        if date.startswith(period):
+            totals[category] += amount
+    return sorted(totals.items(), key=lambda item: (-item[1], item[0]))
"""


def free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def make_backdrop(path: Path):
    w, h = 1440, 900
    img = Image.new("RGB", (w, h), (16, 20, 34))
    draw = ImageDraw.Draw(img)
    for y in range(h):
        t = y / h
        draw.line([(0, y), (w, y)], fill=(int(18 + 38 * t), int(24 + 28 * (1 - t)), int(54 + 44 * t)))
    draw.ellipse([260, 80, 920, 720], fill=(82, 62, 134))
    draw.ellipse([680, 220, 1340, 840], fill=(42, 96, 152))
    draw.ellipse([940, 40, 1420, 460], fill=(142, 76, 118))
    img.save(path)


def ws_send(conn: socket.socket, payload: dict):
    data = json.dumps(payload).encode("utf-8")
    n = len(data)
    if n < 126:
        head = bytes([0x81, n])
    elif n < 65536:
        head = bytes([0x81, 126]) + struct.pack("!H", n)
    else:
        head = bytes([0x81, 127]) + struct.pack("!Q", n)
    conn.sendall(head + data)


def ws_read_one(conn: socket.socket):
    def recv_exact(k):
        buf = bytearray()
        while len(buf) < k:
            chunk = conn.recv(k - len(buf))
            if not chunk:
                return None
            buf.extend(chunk)
        return bytes(buf)

    hdr = recv_exact(2)
    if not hdr:
        return None
    length = hdr[1] & 0x7F
    if length == 126:
        ext = recv_exact(2)
        if not ext:
            return None
        length = struct.unpack("!H", ext)[0]
    elif length == 127:
        ext = recv_exact(8)
        if not ext:
            return None
        length = struct.unpack("!Q", ext)[0]
    mask = recv_exact(4)
    if not mask:
        return None
    body = bytearray(recv_exact(length) or b"")
    for i in range(len(body)):
        body[i] ^= mask[i % 4]
    try:
        return json.loads(body.decode("utf-8"))
    except Exception:
        return None


class MockEngine:
    def __init__(self, proj_dir: Path, port: int, mode: str):
        self.proj_dir = proj_dir
        self.port = port
        self.mode = mode
        self.stop_event = threading.Event()
        self.subscribed_event = threading.Event()
        self.now_iso = datetime.now(timezone.utc).isoformat().replace("+00:00", "Z")
        self.working_events = [
            {
                "threadId": "t-working",
                "seq": 1,
                "at": self.now_iso,
                "event": {"kind": "user.message", "text": "Add a monthly summary to budget.py and verify tests."},
            },
            {"threadId": "t-working", "seq": 2, "at": self.now_iso, "event": {"kind": "turn.started", "turnId": "turn-w1"}},
            {
                "threadId": "t-working",
                "seq": 3,
                "at": self.now_iso,
                "event": {"kind": "helper.started", "helper": {"id": "h-builder", "name": "Monthly summary"}},
            },
            {
                "threadId": "t-working",
                "seq": 4,
                "at": self.now_iso,
                "event": {"kind": "helper.model", "helperId": "h-builder", "model": "claude-opus-5-6"},
            },
            {
                "threadId": "t-working",
                "seq": 5,
                "at": self.now_iso,
                "event": {
                    "kind": "helper.step",
                    "helperId": "h-builder",
                    "item": {
                        "type": "command",
                        "id": "h-cmd-1",
                        "command": "python -m unittest -v",
                        "cwd": str(self.proj_dir),
                        "status": "inProgress",
                        "output": {"text": "test_monthly_summary ... ok", "omittedBytes": 0},
                    },
                    "reason": "Run targeted unit tests",
                },
            },
            {
                "threadId": "t-working",
                "seq": 6,
                "at": self.now_iso,
                "event": {
                    "kind": "item.completed",
                    "turnId": "turn-w1",
                    "item": {
                        "type": "message",
                        "id": "msg-w1",
                        "text": "Started builder **Monthly summary** in its own worktree for budget.py.",
                    },
                },
            },
        ]
        reply = (
            "Updated budget.py with `monthly_summary`:\n\n"
            "```python budget.py\n"
            "def monthly_summary(path: str, period: str) -> list[tuple[str, float]]:\n"
            "    return sorted(totals.items(), key=lambda item: (-item[1], item[0]))\n"
            "```\n\nAll tests pass."
        )
        self.finished_events = [
            {
                "threadId": "t-finished",
                "seq": 1,
                "at": self.now_iso,
                "event": {"kind": "user.message", "text": "Add a monthly summary to budget.py and run tests."},
            },
            {"threadId": "t-finished", "seq": 2, "at": self.now_iso, "event": {"kind": "turn.started", "turnId": "turn-f1"}},
            {
                "threadId": "t-finished",
                "seq": 3,
                "at": self.now_iso,
                "event": {
                    "kind": "item.completed",
                    "turnId": "turn-f1",
                    "item": {"type": "message", "id": "msg-f1", "text": reply},
                },
            },
            {
                "threadId": "t-finished",
                "seq": 4,
                "at": self.now_iso,
                "event": {
                    "kind": "turn.completed",
                    "turnId": "turn-f1",
                    "outcome": "completed",
                    "changes": {"files": ["budget.py"], "editedSinceCommand": False, "ranCommand": True},
                    "context": {
                        "inputTokens": 24000,
                        "cachedInputTokens": 4000,
                        "outputTokens": 1200,
                        "reasoningOutputTokens": 400,
                        "totalTokens": 29600,
                        "contextWindow": 200000,
                    },
                    "thoughtMs": 3200,
                },
            },
            {
                "threadId": "t-finished",
                "seq": 5,
                "at": self.now_iso,
                "event": {
                    "kind": "work.proof",
                    "proof": {
                        "turnId": "turn-f1",
                        "files": ["budget.py"],
                        "tests": {
                            "result": "passed",
                            "run": {
                                "command": "python -m unittest -v",
                                "runner": "kratos",
                                "exitCode": 0,
                                "report": {"passed": 7, "failed": 0, "skipped": 0},
                                "output": {"text": "Ran 7 tests\n\nOK", "omittedBytes": 0},
                            },
                        },
                    },
                },
            },
        ]

    def response_for(self, path: str):
        if path == "/api/health":
            return 200, {"ok": True}
        if path == "/api/workspaces":
            return 200, [{"id": "w-qa", "name": "qa-demo", "path": str(self.proj_dir), "createdAt": self.now_iso}]
        if path.startswith("/api/threads?") and "summary=true" in path:
            if self.mode == "home":
                return 200, []
            tid = "t-working" if self.mode == "working" else "t-finished"
            return 200, [{
                "id": tid,
                "workspaceId": "w-qa",
                "title": "Add monthly summary",
                "provider": "claude",
                "createdAt": self.now_iso,
                "updatedAt": self.now_iso,
                "model": "claude-opus-5-6",
                "status": "running" if self.mode == "working" else "idle",
                "relation": "standalone",
            }]
        if path in ("/api/threads/t-working", "/api/threads/t-finished"):
            tid = path.rsplit("/", 1)[-1]
            evs = self.working_events if tid == "t-working" else self.finished_events
            return 200, {
                "id": tid,
                "workspaceId": "w-qa",
                "title": "Add monthly summary",
                "provider": "claude",
                "createdAt": self.now_iso,
                "updatedAt": self.now_iso,
                "place": {
                    "kind": "worktree",
                    "id": "wt-qa",
                    "path": str(self.proj_dir),
                    "branch": "qa-summary",
                    "ownership": "createdByKratos",
                    "base": "initial",
                },
                "settings": {"model": "claude-opus-5-6", "permission": "fullAccess", "planMode": False},
                "queue": [],
                "drafts": [],
                "approvals": [],
                "questions": [],
                "lastSeq": len(evs),
            }
        if path.startswith("/api/threads/t-working/events"):
            return 200, self.working_events
        if path.startswith("/api/threads/t-finished/events"):
            return 200, self.finished_events
        if path.endswith("/context"):
            return 200, {
                "kind": "reported",
                "usedTokens": 29600,
                "windowTokens": 200000,
                "compactsAtTokens": 180000,
                "parts": [
                    {"name": "Messages", "tokens": 18600, "items": []},
                    {"name": "System tools", "tokens": 6000, "items": []},
                    {"name": "System prompt", "tokens": 5000, "items": []},
                ],
            }
        if path.endswith("/changes"):
            return 200, {
                "baseline": {"kind": "tree", "tree": "initial"},
                "files": [{"path": "budget.py", "status": "modified", "added": 14, "removed": 2, "diff": BUDGET_DIFF, "shared": False}],
                "truncated": False,
            }
        if path.endswith("/diff"):
            return 200, {"base": "initial", "patch": BUDGET_DIFF, "truncated": False}
        if path == "/api/reviews/settings":
            return 200, {"when": "off", "after": "showFirst", "mostRounds": 2}
        if path == "/api/helper-models":
            return 200, {"models": []}
        if path == "/api/usage":
            now = datetime.now(timezone.utc)
            r5 = (now + timedelta(hours=4)).isoformat().replace("+00:00", "Z")
            rw = (now + timedelta(days=5)).isoformat().replace("+00:00", "Z")
            return 200, {
                "accounts": [{
                    "provider": "claude",
                    "plan": "Max",
                    "allowance": {"state": "allowed"},
                    "buckets": [{
                        "limitId": "claude",
                        "name": None,
                        "primary": {"usedPercent": 15, "windowMinutes": 300, "resetsAt": r5},
                        "secondary": {"usedPercent": 20, "windowMinutes": 10080, "resetsAt": rw},
                    }],
                    "readAt": self.now_iso,
                }]
            }
        return 200, {}

    def handle(self, conn: socket.socket):
        try:
            raw = b""
            while b"\r\n\r\n" not in raw:
                chunk = conn.recv(4096)
                if not chunk:
                    return
                raw += chunk
            head, rest = raw.split(b"\r\n\r\n", 1)
            lines = head.decode("utf-8", errors="replace").split("\r\n")
            path = lines[0].split(" ")[1]
            headers = {}
            for line in lines[1:]:
                if ":" in line:
                    k, v = line.split(":", 1)
                    headers[k.strip().lower()] = v.strip()
            clen = int(headers.get("content-length", "0"))
            while len(rest) < clen:
                chunk = conn.recv(4096)
                if not chunk:
                    break
                rest += chunk
            ws_key = headers.get("sec-websocket-key")
            if ws_key:
                accept = base64.b64encode(
                    hashlib.sha1((ws_key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").encode()).digest()
                ).decode()
                conn.sendall(
                    f"HTTP/1.1 101 Switching Protocols\r\nupgrade: websocket\r\nconnection: Upgrade\r\nsec-websocket-accept: {accept}\r\n\r\n".encode()
                )
                while not self.stop_event.is_set():
                    msg = ws_read_one(conn)
                    if msg is None:
                        break
                    if msg.get("type") == "subscribe":
                        tid = msg.get("threadId")
                        after = int(msg.get("after", 0))
                        evs = self.working_events if tid == "t-working" else self.finished_events
                        for ev in evs:
                            if ev["seq"] > after:
                                ws_send(conn, {"type": "event", "event": ev})
                        if tid == "t-working":
                            ws_send(conn, {
                                "type": "live",
                                "threadId": "t-working",
                                "update": {
                                    "kind": "todos",
                                    "turnId": "turn-w1",
                                    "todos": [
                                        {"text": "Inspect budget.py", "status": "completed"},
                                        {"text": "Implement monthly_summary", "status": "inProgress"},
                                        {"text": "Verify unit tests", "status": "pending"},
                                    ],
                                },
                            })
                        self.subscribed_event.set()
                return
            status, body_obj = self.response_for(path)
            body = json.dumps(body_obj).encode("utf-8")
            conn.sendall(
                f"HTTP/1.1 {status} OK\r\ncontent-type: application/json\r\ncontent-length: {len(body)}\r\nconnection: close\r\n\r\n".encode()
                + body
            )
        except Exception:
            pass
        finally:
            try:
                conn.close()
            except Exception:
                pass

    def start(self):
        srv = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        srv.bind(("127.0.0.1", self.port))
        srv.listen(32)
        srv.settimeout(0.5)

        def loop():
            while not self.stop_event.is_set():
                try:
                    c, _ = srv.accept()
                    threading.Thread(target=self.handle, args=(c,), daemon=True).start()
                except socket.timeout:
                    continue
                except Exception:
                    break
            srv.close()

        threading.Thread(target=loop, daemon=True).start()

    def stop(self):
        self.stop_event.set()


class BITMAPINFOHEADER(ctypes.Structure):
    _fields_ = [
        ("biSize", wt.DWORD), ("biWidth", wt.LONG), ("biHeight", wt.LONG),
        ("biPlanes", wt.WORD), ("biBitCount", wt.WORD), ("biCompression", wt.DWORD),
        ("biSizeImage", wt.DWORD), ("biXPelsPerMeter", wt.LONG), ("biYPelsPerMeter", wt.LONG),
        ("biClrUsed", wt.DWORD), ("biClrImportant", wt.DWORD),
    ]


class BITMAPINFO(ctypes.Structure):
    _fields_ = [("bmiHeader", BITMAPINFOHEADER), ("bmiColors", wt.DWORD * 3)]


def win32_capture_helpers():
    user32 = ctypes.windll.user32
    gdi32 = ctypes.windll.gdi32
    ctypes.windll.shcore.SetProcessDpiAwareness(2)

    def find_window(pid: int, timeout=25.0):
        end = time.time() + timeout
        found = []
        EnumWindowsProc = ctypes.WINFUNCTYPE(wt.BOOL, wt.HWND, wt.LPARAM)

        def cb(hwnd, _):
            if user32.IsWindowVisible(hwnd):
                wpid = wt.DWORD()
                user32.GetWindowThreadProcessId(hwnd, ctypes.byref(wpid))
                if wpid.value == pid:
                    rect = wt.RECT()
                    user32.GetWindowRect(hwnd, ctypes.byref(rect))
                    if (rect.right - rect.left) > 400 and (rect.bottom - rect.top) > 300:
                        found.append(hwnd)
            return True

        proc = EnumWindowsProc(cb)
        while time.time() < end:
            found.clear()
            user32.EnumWindows(proc, 0)
            if found:
                return found[0]
            time.sleep(0.25)
        raise RuntimeError(f"Window not found for pid {pid}")

    def capture(hwnd: int, out_path: Path) -> Image.Image:
        rect = wt.RECT()
        user32.GetWindowRect(hwnd, ctypes.byref(rect))
        w, h = rect.right - rect.left, rect.bottom - rect.top
        hdc_win = user32.GetWindowDC(hwnd)
        hdc_mem = gdi32.CreateCompatibleDC(hdc_win)
        hbmp = gdi32.CreateCompatibleBitmap(hdc_win, w, h)
        old = gdi32.SelectObject(hdc_mem, hbmp)
        user32.PrintWindow(hwnd, hdc_mem, 2)
        bmi = BITMAPINFO()
        bmi.bmiHeader.biSize = ctypes.sizeof(BITMAPINFOHEADER)
        bmi.bmiHeader.biWidth = w
        bmi.bmiHeader.biHeight = -h
        bmi.bmiHeader.biPlanes = 1
        bmi.bmiHeader.biBitCount = 32
        bmi.bmiHeader.biCompression = 0
        buf = ctypes.create_string_buffer(w * h * 4)
        gdi32.GetDIBits(hdc_mem, hbmp, 0, h, buf, ctypes.byref(bmi), 0)
        gdi32.SelectObject(hdc_mem, old)
        gdi32.DeleteObject(hbmp)
        gdi32.DeleteDC(hdc_mem)
        user32.ReleaseDC(hwnd, hdc_win)
        img = Image.frombuffer("RGBA", (w, h), buf, "raw", "BGRA", 0, 1).convert("RGB")
        img.save(out_path)
        return img

    def click(hwnd: int, x: int, y: int, wait: float = 0.8):
        lparam = ((y & 0xFFFF) << 16) | (x & 0xFFFF)
        user32.PostMessageW(hwnd, 0x0200, 0, lparam)
        time.sleep(0.05)
        user32.PostMessageW(hwnd, 0x0201, 1, lparam)
        time.sleep(0.05)
        user32.PostMessageW(hwnd, 0x0202, 0, lparam)
        time.sleep(wait)

    def show_and_size(hwnd: int, width: int, height: int):
        user32.ShowWindow(hwnd, 9)
        user32.MoveWindow(hwnd, 40, 40, width, height, True)
        time.sleep(1.0)

    return find_window, capture, click, show_and_size


def image_metrics(img: Image.Image) -> dict:
    gray = img.convert("L")
    stat = ImageStat.Stat(gray)
    return {
        "width": img.width,
        "height": img.height,
        "meanLuma": round(stat.mean[0], 2),
        "stdDevLuma": round(stat.stddev[0], 2),
    }


def right_half_diff(img_a: Image.Image, img_b: Image.Image) -> float:
    w, h = min(img_a.width, img_b.width), min(img_a.height, img_b.height)
    crop_a = img_a.crop((w // 2, 48, w, h)).convert("L").resize((160, 100))
    crop_b = img_b.crop((w // 2, 48, w, h)).convert("L").resize((160, 100))
    px_a, px_b = list(crop_a.getdata()), list(crop_b.getdata())
    return round(sum(abs(a - b) for a, b in zip(px_a, px_b)) / len(px_a), 2)


def write_settings(home: Path, backdrop: Path, theme_mode: str):
    (home / "app-settings.json").write_text(json.dumps({
        "themeMode": theme_mode,
        "darkTheme": "Kratos Dark",
        "lightTheme": "Kratos Light",
        "windowGlass": "See-through",
        "wallpaper": str(backdrop),
        "wallpaperLook": {"inChats": "shown", "showsInChat": 55, "dither": False, "brightness": 100, "blur": 0, "fade": 0, "dim": 0},
        "composerQuota": "shown",
        "sidebarOpen": True,
        "defaults": {"model": {"provider": "Claude", "name": "Opus 5.6"}, "effort": "High", "access": "Yolo"},
    }, indent=2), encoding="utf-8")


def main():
    parser = argparse.ArgumentParser(description="Pre-merge visual QA smoke harness for Mori.")
    parser.add_argument("--app-exe", required=True)
    parser.add_argument("--out-dir", required=True)
    parser.add_argument("--width", type=int, default=1440)
    parser.add_argument("--height", type=int, default=900)
    args = parser.parse_args()

    if os.name != "nt":
        print("qa-smoke.py currently supports Windows GPU capture via PrintWindow", file=sys.stderr)
        sys.exit(1)

    app_exe = Path(args.app_exe)
    out_dir = Path(args.out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)
    find_window, capture, click, show_and_size = win32_capture_helpers()

    tmp_root = Path(tempfile.mkdtemp(prefix="mori-qa-smoke-"))
    home = tmp_root / "home"
    proj = tmp_root / "qa-demo"
    backdrop = tmp_root / "backdrop.png"
    home.mkdir(parents=True)
    proj.mkdir(parents=True)
    (home / "client-token").write_text("qa-smoke-token", encoding="utf-8")
    (proj / "budget.py").write_text("def load_expenses(path: str):\n    return []\n", encoding="utf-8")
    subprocess.run(["git", "init", "-q", "-b", "qa-summary"], cwd=proj, check=True)
    subprocess.run(["git", "config", "user.email", "qa@example.com"], cwd=proj, check=True)
    subprocess.run(["git", "config", "user.name", "QA"], cwd=proj, check=True)
    subprocess.run(["git", "add", "."], cwd=proj, check=True)
    subprocess.run(["git", "commit", "-q", "-m", "init"], cwd=proj, check=True)
    (proj / "budget.py").write_text(
        "def load_expenses(path: str):\n    return []\n\ndef monthly_summary(path: str, period: str):\n    return []\n",
        encoding="utf-8",
    )
    make_backdrop(backdrop)

    report = {"screens": {}, "checks": []}
    captured = {}

    def run_scene(scene_name: str, mode: str, theme: str, actions):
        port = free_port()
        write_settings(home, backdrop, theme)
        mock = MockEngine(proj, port, mode)
        mock.start()
        env = os.environ.copy()
        env["KRATOS_HOME"] = str(home)
        env["KRATOS_PORT"] = str(port)
        app = subprocess.Popen([str(app_exe), "--project", str(proj)], env=env)
        try:
            hwnd = find_window(app.pid, timeout=25.0)
            time.sleep(2.0)
            show_and_size(hwnd, args.width, args.height)
            actions(hwnd, mock)
        finally:
            app.terminate()
            try:
                app.wait(timeout=5)
            except Exception:
                app.kill()
            mock.stop()
            time.sleep(0.4)

    try:
        def capture_home_dark(hwnd, _mock):
            img = capture(hwnd, out_dir / "01-home-dark.png")
            captured["home_dark"] = img
            report["screens"]["01-home-dark.png"] = image_metrics(img)

        def capture_working_dark(hwnd, mock):
            click(hwnd, 110, 145, wait=1.5)
            mock.subscribed_event.wait(timeout=5.0)
            time.sleep(1.0)
            img = capture(hwnd, out_dir / "02-chat-working-dark.png")
            captured["working_dark"] = img
            report["screens"]["02-chat-working-dark.png"] = image_metrics(img)

        def capture_finished_and_changes(hwnd, mock):
            click(hwnd, 110, 145, wait=1.5)
            mock.subscribed_event.wait(timeout=5.0)
            time.sleep(1.0)
            img_fin = capture(hwnd, out_dir / "03-chat-finished-dark.png")
            captured["finished_dark"] = img_fin
            report["screens"]["03-chat-finished-dark.png"] = image_metrics(img_fin)

            click(hwnd, args.width - 140, 156, wait=1.2)
            img_chg = capture(hwnd, out_dir / "04-changes-side-panel-dark.png")
            captured["changes_dark"] = img_chg
            report["screens"]["04-changes-side-panel-dark.png"] = image_metrics(img_chg)

        def capture_home_light(hwnd, _mock):
            img = capture(hwnd, out_dir / "05-home-light.png")
            captured["home_light"] = img
            report["screens"]["05-home-light.png"] = image_metrics(img)

        run_scene("home-dark", "home", "Dark", capture_home_dark)
        run_scene("working-dark", "working", "Dark", capture_working_dark)
        run_scene("finished-and-changes", "finished", "Dark", capture_finished_and_changes)
        run_scene("home-light", "home", "Light", capture_home_light)

        failures = []
        for name, m in report["screens"].items():
            ok = m["width"] >= 1200 and m["height"] >= 720 and m["stdDevLuma"] >= 8.0
            report["checks"].append({"check": f"non_blank:{name}", "ok": ok, "metrics": m})
            if not ok:
                failures.append(f"{name} failed non-blank/size check: {m}")

        light_brighter = report["screens"]["05-home-light.png"]["meanLuma"] > report["screens"]["01-home-dark.png"]["meanLuma"] + 15.0
        report["checks"].append({"check": "light_theme_brighter_than_dark", "ok": light_brighter})
        if not light_brighter:
            failures.append("Light theme was not noticeably brighter than Dark theme")

        panel_delta = right_half_diff(captured["finished_dark"], captured["changes_dark"])
        panel_opened = panel_delta >= 3.0
        report["checks"].append({"check": "changes_side_panel_rendered", "ok": panel_opened, "delta": panel_delta})
        if not panel_opened:
            failures.append(f"Changes side panel did not visually open (right-half delta={panel_delta})")

        (out_dir / "qa-report.json").write_text(json.dumps(report, indent=2), encoding="utf-8")
        print(json.dumps(report, indent=2))
        if failures:
            for f in failures:
                print(f"QA FAIL: {f}", file=sys.stderr)
            sys.exit(1)
        print("Visual QA smoke passed.")
    finally:
        shutil.rmtree(tmp_root, ignore_errors=True)


if __name__ == "__main__":
    main()
