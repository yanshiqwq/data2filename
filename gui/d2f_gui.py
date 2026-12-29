#!/usr/bin/env python3
"""Tk front end for the d2f command line application."""

from __future__ import annotations

import argparse
import os
import queue
import subprocess
import threading
from pathlib import Path
import tkinter as tk
from tkinter import filedialog, ttk


class D2fGui:
    def __init__(self, root: tk.Tk, cli_path: Path) -> None:
        self.root = root
        self.cli_path = cli_path.expanduser().resolve()
        self.results: queue.Queue[tuple[str, int, str]] = queue.Queue()
        self.source = tk.StringVar()
        self.output_parent = tk.StringVar(value=str(Path.cwd()))
        self.output_name = tk.StringVar(value="d2f-box")
        self.box_directory = tk.StringVar()
        self.restore_output = tk.StringVar()
        self.compress = tk.BooleanVar(value=False)
        self.redundancy = tk.StringVar(value="")
        self.status = tk.StringVar(value=f"CLI: {self.cli_path}")
        self.log: tk.Text | None = None
        self.buttons: list[ttk.Button] = []
        self.action_buttons: dict[str, ttk.Button] = {}
        self._build()

    def _build(self) -> None:
        self.root.title("Data2Filename")
        self.root.minsize(760, 450)
        self.root.columnconfigure(1, weight=1)
        ttk.Label(self.root, text="Source file").grid(row=0, column=0, padx=10, pady=8, sticky="w")
        ttk.Entry(self.root, textvariable=self.source).grid(row=0, column=1, padx=10, pady=8, sticky="ew")
        ttk.Button(self.root, text="Choose…", command=self.choose_source).grid(row=0, column=2, padx=10, pady=8)
        ttk.Label(self.root, text="Output parent").grid(row=1, column=0, padx=10, pady=8, sticky="w")
        ttk.Entry(self.root, textvariable=self.output_parent).grid(row=1, column=1, padx=10, pady=8, sticky="ew")
        ttk.Button(self.root, text="Choose…", command=self.choose_output_parent).grid(row=1, column=2, padx=10, pady=8)
        ttk.Label(self.root, text="New box name").grid(row=2, column=0, padx=10, pady=8, sticky="w")
        ttk.Entry(self.root, textvariable=self.output_name).grid(row=2, column=1, padx=10, pady=8, sticky="ew")
        ttk.Label(self.root, text="The directory must not already exist.").grid(row=2, column=2, padx=10, pady=8, sticky="w")
        ttk.Label(self.root, text="Box to inspect / restore").grid(row=3, column=0, padx=10, pady=8, sticky="w")
        ttk.Entry(self.root, textvariable=self.box_directory).grid(row=3, column=1, padx=10, pady=8, sticky="ew")
        ttk.Button(self.root, text="Choose…", command=self.choose_box_directory).grid(row=3, column=2, padx=10, pady=8)
        ttk.Label(self.root, text="New restored file path").grid(row=4, column=0, padx=10, pady=8, sticky="w")
        ttk.Entry(self.root, textvariable=self.restore_output).grid(row=4, column=1, padx=10, pady=8, sticky="ew")
        ttk.Button(self.root, text="Choose…", command=self.choose_restore_output).grid(row=4, column=2, padx=10, pady=8)
        options = ttk.Frame(self.root)
        options.grid(row=5, column=0, columnspan=3, padx=10, pady=8, sticky="w")
        ttk.Checkbutton(options, text="Adaptive zstd", variable=self.compress).grid(row=0, column=0, padx=(0, 14))
        ttk.Label(options, text="Redundancy K:M").grid(row=0, column=1, padx=(0, 6))
        ttk.Entry(options, textvariable=self.redundancy, width=9).grid(row=0, column=2)
        controls = ttk.Frame(self.root)
        controls.grid(row=6, column=0, columnspan=3, padx=10, pady=6, sticky="w")
        for column, label, action, dry_run in [
            (0, "Dry run", "encode", True), (1, "Encode", "encode", False),
            (2, "Inspect", "inspect", False), (3, "Decode", "decode", False),
        ]:
            button = ttk.Button(controls, text=label, command=lambda a=action, d=dry_run: self.start_action(a, d))
            button.grid(row=0, column=column, padx=(0, 8))
            self.buttons.append(button)
            self.action_buttons[label.lower().replace(" ", "_")] = button
        ttk.Label(self.root, textvariable=self.status, wraplength=720).grid(row=7, column=0, columnspan=3, padx=10, pady=(4, 4), sticky="w")
        ttk.Label(self.root, text="Result (decode never replaces an existing destination)").grid(row=8, column=0, columnspan=3, padx=10, pady=(0, 3), sticky="w")
        self.log = tk.Text(self.root, height=9, wrap="word", state="disabled")
        self.log.grid(row=9, column=0, columnspan=3, padx=10, pady=(0, 10), sticky="nsew")
        self.root.rowconfigure(9, weight=1)

    def choose_source(self) -> None:
        path = filedialog.askopenfilename(parent=self.root, title="Choose a file to encode")
        if path:
            self.source.set(path)

    def choose_output_parent(self) -> None:
        path = filedialog.askdirectory(parent=self.root, title="Choose a parent for a new box")
        if path:
            self.output_parent.set(path)

    def choose_box_directory(self) -> None:
        path = filedialog.askdirectory(parent=self.root, title="Choose a D2F2 box")
        if path:
            self.box_directory.set(path)

    def choose_restore_output(self) -> None:
        path = filedialog.asksaveasfilename(parent=self.root, title="Choose a restored file path")
        if path:
            self.restore_output.set(path)

    def command(self, action: str, dry_run: bool = False) -> list[str]:
        args = [str(self.cli_path), action]
        if action == "encode":
            source = Path(self.source.get()).expanduser()
            parent = Path(self.output_parent.get()).expanduser()
            name = self.output_name.get().strip()
            if not source.is_file():
                raise ValueError("Choose an existing source file.")
            if not parent.is_dir():
                raise ValueError("Choose an existing output parent directory.")
            if not name or name in {".", ".."} or Path(name).name != name:
                raise ValueError("Enter one new directory name without a path.")
            if dry_run:
                args.append("--dry-run")
            if self.compress.get():
                args.append("--compress")
            redundancy = self.redundancy.get().strip()
            if redundancy:
                args.extend(["--redundancy", redundancy])
            args.extend(["--", str(source.absolute()), str((parent / name).absolute())])
        elif action == "inspect":
            box = Path(self.box_directory.get()).expanduser()
            if not box.is_dir():
                raise ValueError("Choose an existing D2F2 box directory.")
            args.append(str(box.absolute()))
        elif action == "decode":
            box = Path(self.box_directory.get()).expanduser()
            output = Path(self.restore_output.get()).expanduser()
            if not box.is_dir():
                raise ValueError("Choose an existing D2F2 box directory.")
            if not output.name:
                raise ValueError("Choose a restored file path.")
            args.extend([str(box.absolute()), str(output.absolute())])
        else:
            raise ValueError(f"Unknown action: {action}")
        return args

    def start_action(self, action: str, dry_run: bool = False) -> None:
        try:
            command = self.command(action, dry_run)
        except (OSError, ValueError) as error:
            self.status.set(str(error))
            return
        if not self.cli_path.is_file():
            self.status.set(f"CLI executable not found: {self.cli_path}")
            return
        for button in self.buttons:
            button.configure(state="disabled")
        self.status.set(f"Running {action}…")
        threading.Thread(target=self._run, args=(action, command), daemon=True).start()
        self.root.after(50, self._poll)

    def _run(self, action: str, command: list[str]) -> None:
        try:
            result = subprocess.run(
                command,
                shell=False,
                capture_output=True,
                text=True,
                encoding="utf-8",
                errors="replace",
                check=False,
            )
            message = result.stdout + (("\n" if result.stdout else "") + result.stderr)
            self.results.put((action, result.returncode, message or "d2f completed without output."))
        except (OSError, ValueError) as error:
            self.results.put((action, 127, f"Could not start d2f: {error}"))

    def _poll(self) -> None:
        try:
            action, code, message = self.results.get_nowait()
        except queue.Empty:
            self.root.after(50, self._poll)
            return
        for button in self.buttons:
            button.configure(state="normal")
        if code != 0:
            self.status.set(f"d2f exited with status {code}.")
        elif action == "decode":
            self.status.set(f"Restored to {self.restore_output.get()}. Existing files are never replaced.")
        elif action == "inspect":
            self.status.set("Inspection complete.")
        elif "Would encode" in message:
            self.status.set("Dry run complete. No box was created.")
        else:
            self.status.set("Encoding complete.")
        if self.log is not None:
            self.log.configure(state="normal")
            self.log.delete("1.0", "end")
            self.log.insert("1.0", message)
            self.log.configure(state="disabled")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", type=Path, help="d2f executable path; defaults to a sibling binary")
    args = parser.parse_args()
    cli = args.cli or Path(__file__).with_name("d2f.exe" if os.name == "nt" else "d2f")
    root = tk.Tk()
    D2fGui(root, cli)
    root.mainloop()


if __name__ == "__main__":
    main()
