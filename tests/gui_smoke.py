#!/usr/bin/env python3
"""Exercise Tk buttons against the real d2f CLI under a virtual display."""

import os
from pathlib import Path
import sys
import tempfile
import time
import tkinter as tk

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from gui.d2f_gui import D2fGui


def wait_for_result(root: tk.Tk, app: D2fGui, expect_success: bool = True) -> None:
    deadline = time.monotonic() + 30
    while app.status.get().startswith("Running ") and time.monotonic() < deadline:
        root.update()
        time.sleep(0.01)
    root.update()
    if app.status.get().startswith("Running "):
        raise AssertionError("GUI action did not finish")
    failed = app.status.get().startswith("d2f exited with status ")
    if failed == expect_success:
        content = app.log.get("1.0", "end") if app.log is not None else ""
        raise AssertionError(f"GUI action failed: {app.status.get()}\n{content}")
    if expect_success and not (
        app.status.get().startswith("Dry run complete.")
        or app.status.get() in {"Encoding complete.", "Inspection complete."}
        or app.status.get().startswith("Restored to ")
    ):
        raise AssertionError(f"GUI action did not report success: {app.status.get()}")


def main() -> None:
    repository = Path(__file__).resolve().parents[1]
    cli = Path(os.environ.get("D2F_CLI", repository / "target" / "debug" / "d2f")).resolve()
    if not cli.is_file():
        raise SystemExit(f"d2f CLI executable not found: {cli}")
    with tempfile.TemporaryDirectory(prefix="d2f-gui-test-") as directory:
        root_path = Path(directory)
        source = root_path / "猫 input with spaces.bin"
        expected = bytes((index * 31) & 0xFF for index in range(20_000))
        source.write_bytes(expected)
        root = tk.Tk()
        app = D2fGui(root, cli)
        app.source.set(str(source))
        app.output_parent.set(str(root_path))
        app.output_name.set("planned-box")
        app.action_buttons["dry_run"].invoke()
        wait_for_result(root, app)
        if (root_path / "planned-box").exists():
            raise AssertionError("Dry run created the output directory")

        app.output_name.set("encoded-box")
        app.action_buttons["encode"].invoke()
        wait_for_result(root, app)
        box = root_path / "encoded-box"
        entries = list(box.iterdir())
        if not entries or any(entry.stat().st_size != 0 for entry in entries):
            raise AssertionError("GUI encode did not create only zero-byte files")
        app.box_directory.set(str(box))
        app.action_buttons["inspect"].invoke()
        wait_for_result(root, app)
        inspection = app.log.get("1.0", "end") if app.log is not None else ""
        if "Status: complete" not in inspection:
            raise AssertionError(f"GUI inspect did not report a complete data set:\n{inspection}")
        restored = root_path / "restored.bin"
        app.restore_output.set(str(restored))
        app.action_buttons["decode"].invoke()
        wait_for_result(root, app)
        if restored.read_bytes() != expected:
            raise AssertionError("GUI encode did not round-trip through the real CLI")
        if "Existing files are never replaced." not in app.status.get():
            raise AssertionError("GUI did not explain the no-overwrite behavior")

        protected = root_path / "protected.bin"
        protected.write_bytes(b"keep")
        app.restore_output.set(str(protected))
        app.action_buttons["decode"].invoke()
        wait_for_result(root, app, expect_success=False)
        if protected.read_bytes() != b"keep":
            raise AssertionError("GUI decode replaced an existing file")
        root.destroy()
        print(f"GUI button smoke passed: encode/inspect/decode, {len(entries)} zero-byte files, CLI={cli}")


if __name__ == "__main__":
    main()
