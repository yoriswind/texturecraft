"""Capture the actual Windows application and exercise its New Project mesh button."""

import base64
import hashlib
import json
import os
from pathlib import Path
import platform
import secrets
import socket
import struct
import subprocess
import sys
import tempfile
import time


class ReplyError(RuntimeError):
    pass


class Control:
    def __init__(self, connection):
        self.connection = connection
        self.stream = connection.makefile("rb")
        self.request_id = 0

    def send(self, method, params=None):
        self.request_id += 1
        message = dict(id=self.request_id, method=method, params=params or {})
        self.connection.sendall(json.dumps(message).encode() + b"\n")
        line = self.stream.readline(32 * 1024 * 1024 + 1)
        if not line.endswith(b"\n") or len(line) > 32 * 1024 * 1024:
            raise ReplyError(f"{method} did not return a complete reply")
        reply = json.loads(line)
        if reply.get("id") != self.request_id:
            raise ReplyError(f"{method} returned the wrong request ID")
        if not reply.get("ok"):
            # The credential and possibly sensitive request values stay out of logs.
            detail = "" if method == "auth" else str(reply.get("error", ""))[:240]
            raise ReplyError(f"{method} failed {detail}".rstrip())
        return reply.get("result")

    def close(self):
        self.stream.close()
        self.connection.close()


def wait_for(operation, description, accepts=bool, seconds=20):
    deadline = time.monotonic() + seconds
    last_error = None
    while time.monotonic() < deadline:
        try:
            value = operation()
            if accepts(value):
                return value
        except ReplyError as error:
            last_error = error
        time.sleep(0.25)
    raise RuntimeError(f"Timed out waiting for {description}: {last_error or 'no matching state'}")


def connect(port, app):
    def attempt():
        if app.poll() is not None:
            raise RuntimeError(f"Application exited before control startup ({app.returncode})")
        try:
            return socket.create_connection(("127.0.0.1", port), timeout=2)
        except OSError:
            return None

    connection = wait_for(attempt, "desktop application", seconds=90)
    connection.settimeout(28)
    return Control(connection)


def write_json(path, value):
    path.write_text(json.dumps(value, indent=2, ensure_ascii=True) + "\n", encoding="utf-8")


def screenshot(control, evidence, name):
    result = control.send("ui.screenshot")
    png = base64.b64decode(result["png"], validate=True)
    if png[:16] != b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR":
        raise RuntimeError("Desktop screenshot is not a PNG")
    width, height = struct.unpack(">II", png[16:24])
    if (width, height) != (result["width"], result["height"]) or min(width, height) < 100:
        raise RuntimeError("Desktop screenshot has invalid dimensions")
    (evidence / name).write_bytes(png)
    return dict(file=name, width=width, height=height, sha256=hashlib.sha256(png).hexdigest())


def find(control, name, role):
    return wait_for(lambda: control.send("ui.find", dict(name=name, role=role)), name)


def select_mesh(control, evidence, name):
    dialog = find(control, "New Project", "dialog")
    select = find(control, "Select...", "button")
    x, y, width, height = select["rect"]
    dx, dy, dw, dh = dialog["rect"]
    inside = select["enabled"] and width > 0 and height > 0 and (
        dx <= x and dy <= y and x + width <= dx + dw and y + height <= dy + dh
    )
    shot = screenshot(control, evidence, name)
    click = dict(x=x + width / 2, y=y + height / 2, button="left")
    result = dict(screenshot=shot, dialog=dialog["rect"], select=select, pointer=click, inside=inside)
    if not inside:
        write_json(evidence / (Path(name).stem + ".json"), result)
        raise RuntimeError("Mesh Select has no enabled, visible-sized hit target inside the New Project dialog")
    if control.send("ui.inspect")["pick"] is not None:
        raise RuntimeError("A file picker was pending before the Select click")
    control.send("ui.click", click)
    pick = wait_for(
        lambda: control.send("ui.inspect")["pick"],
        "the mesh picker after clicking Select",
        lambda pending: bool(pending and pending["purpose"] == "newProject.mesh" and pending["kind"] == "open"),
    )
    result["picker"] = pick
    write_json(evidence / (Path(name).stem + ".json"), result)
    return result


def capture(control, scratch, evidence):
    control.send("ui.set", {"prefs": {"language": "en", "brightness": "mediumDark", "accent": "copper"}})
    control.send("ui.resize", {"width": 900, "height": 720})
    control.send("ui.menu.invoke", {"id": "ui.newProject"})
    first = select_mesh(control, evidence, "01-no-mesh.png")
    mesh = scratch / ("Surface description for the New Project visual verification " + "long filename " * 5 + ".obj")
    mesh.write_text("v 0 0 0\nv 1 0 0\nv 0 1 0\nvt 0 0\nvt 1 0\nvt 0 1\nf 1/1 2/2 3/3\n", encoding="ascii")
    control.send("ui.pick", {"files": [str(mesh)]})
    wait_for(lambda: control.send("ui.inspect"), "the accepted fixture path", lambda state: state["pick"] is None)
    second = select_mesh(control, evidence, "02-long-mesh.png")
    control.send("ui.pick", {"cancel": True})
    return [first, second]


def main(binary, evidence):
    evidence.mkdir(parents=True, exist_ok=True)
    report = dict(
        pr=1367,
        source=os.environ["SUBJECT"],
        validation_setup=os.environ["GITHUB_SHA"],
        run_id=os.environ["GITHUB_RUN_ID"],
        platform=platform.platform(),
        reference="Rebornim's written BEFORE observations, issue comment 7874918089",
        settings=dict(requested_width=900, requested_height=720, language="en", theme="Medium dark, Copper"),
    )
    control = None
    app = None
    with tempfile.TemporaryDirectory(prefix="tc-visual-") as folder:
        scratch = Path(folder)
        with socket.socket() as unused:
            unused.bind(("127.0.0.1", 0))
            port = unused.getsockname()[1]
        token = secrets.token_hex(32)
        env = dict(
            os.environ, TEXTURECRAFT_CONTROL_TOKEN=token, TEXTURECRAFT_NO_PREFS="1",
            APPDATA=str(scratch / "appdata"), LOCALAPPDATA=str(scratch / "localappdata"), WGPU_BACKEND="dx12",
        )
        try:
            app = subprocess.Popen([str(binary.resolve()), "--control", str(port), "--empty"], cwd=scratch, env=env)
            control = connect(port, app)
            control.send("auth", {"token": token})
            control.send("ping")
            report["cases"] = capture(control, scratch, evidence)
            report["status"] = "CURRENT_WINDOWS_RENDER_AND_POINTER_CAPTURED_WAITING_FOR_VISUAL_REVIEW"
        except Exception as error:
            report["status"] = "CAPTURE_INCOMPLETE"
            report["failure"] = str(error)
            raise
        finally:
            if control is not None:
                control.close()
            if app is not None and app.poll() is None:
                app.terminate()
                app.wait(timeout=10)
            write_json(evidence / "capture.json", report)


if __name__ == "__main__":
    main(Path(sys.argv[1]), Path(sys.argv[2]))
