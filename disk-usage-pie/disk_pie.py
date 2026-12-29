#!/usr/bin/env python3
"""
Disk Usage Pie — a disk-space piechart tool in the spirit of David
Taylor's ShowMan (Windows, closed-source freeware). This is an
original implementation of the same general idea (piechart of disk
usage, drill down into folders, actual-vs-nominal space awareness) --
not a port, since no source for ShowMan is available to port from.

Pure Python standard library (Tkinter) -- no dependencies, no install.

    python3 disk_pie.py [starting-folder]

Features:
  - Pie chart of a folder's immediate children by disk usage
  - Double-click a slice or list row to drill into that folder
  - Up / back navigation, address bar
  - "Actual" (disk blocks allocated) vs "Nominal" (logical file size)
    size toggle -- the actual-size reading honors filesystem block
    rounding the same way ShowMan described doing for NTFS clusters
  - Units: Auto / KB / MB / GB / TB
  - Background scanning (recursive size totals) so the UI doesn't
    freeze on large folders, with a cancelable scan when you navigate
    away before it finishes
  - Status bar shows free space on the current filesystem
"""

import os
import sys
import shutil
import subprocess
import threading
import tkinter as tk
from tkinter import ttk

SLICE_COLORS = [
    "#4e79a7", "#f28e2b", "#e15759", "#76b7b2", "#59a14f",
    "#edc948", "#b07aa1", "#ff9da7", "#9c755f", "#bab0ac",
    "#86bcb6", "#d37295", "#8cd17d", "#f1ce63", "#b6992d",
]
FREE_SPACE_COLOR = "#e0e0e0"


def human_size(n, unit="Auto"):
    if n is None:
        return ""
    if unit == "Auto":
        for u, div in [("TB", 1024**4), ("GB", 1024**3), ("MB", 1024**2), ("KB", 1024)]:
            if n >= div:
                return f"{n/div:.2f} {u}"
        return f"{n} B"
    div = {"KB": 1024, "MB": 1024**2, "GB": 1024**3, "TB": 1024**4}[unit]
    return f"{n/div:.2f} {unit}"


class ScanResult:
    """One entry in the current pie: a child of the folder being viewed."""
    __slots__ = ("name", "path", "is_dir", "nominal", "actual")

    def __init__(self, name, path, is_dir):
        self.name = name
        self.path = path
        self.is_dir = is_dir
        self.nominal = 0
        self.actual = 0


def scan_folder(path, cancel_flag, progress_cb, subtree_cache):
    """Compute nominal and actual (disk-block) size for `path` and cache
    every visited subfolder's children in `subtree_cache` for instant
    drill-down and back navigation during the session."""
    abs_root = os.path.abspath(path)
    dir_entries = {}
    dir_totals = {}
    all_dirs = []

    for root, dirs, files in os.walk(abs_root, topdown=True, followlinks=False, onerror=lambda e: None):
        if cancel_flag.is_set():
            return []
        all_dirs.append(root)
        items = []
        nom_sum = 0
        act_sum = 0
        try:
            dst = os.lstat(root)
            act_sum += dst.st_blocks * 512 if hasattr(dst, "st_blocks") else 0
        except OSError:
            pass

        for dname in sorted(dirs, key=str.lower):
            dpath = os.path.join(root, dname)
            items.append(ScanResult(dname, dpath, True))

        for fname in sorted(files, key=str.lower):
            fpath = os.path.join(root, fname)
            r = ScanResult(fname, fpath, False)
            try:
                st = os.lstat(fpath)
                r.nominal = st.st_size
                r.actual = st.st_blocks * 512 if hasattr(st, "st_blocks") else st.st_size
            except OSError:
                r.nominal = r.actual = 0
            nom_sum += r.nominal
            act_sum += r.actual
            items.append(r)

        dir_entries[root] = items
        dir_totals[root] = [nom_sum, act_sum]
        progress_cb()

    if cancel_flag.is_set():
        return []

    # Roll up child directory totals bottom-up and populate subtree_cache
    for d in reversed(all_dirs):
        parent = os.path.dirname(d)
        if d != abs_root and parent in dir_totals:
            dir_totals[parent][0] += dir_totals[d][0]
            dir_totals[parent][1] += dir_totals[d][1]
        for item in dir_entries.get(d, ()):
            if item.is_dir and item.path in dir_totals:
                item.nominal, item.actual = dir_totals[item.path]
        subtree_cache[d] = sorted(dir_entries.get(d, ()), key=lambda r: r.actual, reverse=True)

    return subtree_cache.get(abs_root, [])


class DiskPieApp(tk.Tk):
    def __init__(self, start_path):
        super().__init__()
        self.title("Disk Usage Pie")
        self.geometry("980x620")

        self.history = []
        self.future = []
        self.current_path = os.path.abspath(start_path)
        self.results = []
        self.tree_cache = {}
        self.unit = tk.StringVar(value="Auto")
        self.size_mode = tk.StringVar(value="Actual")  # or "Nominal"
        self.scan_thread = None
        self.cancel_flag = threading.Event()
        self.scan_count = 0

        self._build_toolbar()
        self._build_body()
        self._build_statusbar()

        self.navigate(self.current_path, record_history=False)

    # ---------- layout ----------

    def _build_toolbar(self):
        bar = ttk.Frame(self, padding=4)
        bar.pack(side="top", fill="x")

        ttk.Button(bar, text="\u2190", width=3, command=self.go_back).pack(side="left")
        ttk.Button(bar, text="\u2192", width=3, command=self.go_forward).pack(side="left", padx=(2, 0))
        ttk.Button(bar, text="\u2191", width=3, command=self.go_up).pack(side="left", padx=(2, 6))

        self.address_var = tk.StringVar()
        addr = ttk.Entry(bar, textvariable=self.address_var)
        addr.pack(side="left", fill="x", expand=True)
        addr.bind("<Return>", lambda e: self.navigate(self.address_var.get()))

        ttk.Button(bar, text="Rescan", command=lambda: self.navigate(self.current_path, record_history=False, force_rescan=True)).pack(side="left", padx=(6, 12))

        ttk.Label(bar, text="Units:").pack(side="left")
        unit_box = ttk.Combobox(bar, textvariable=self.unit, state="readonly", width=6,
                                 values=["Auto", "KB", "MB", "GB", "TB"])
        unit_box.pack(side="left", padx=(4, 12))
        unit_box.bind("<<ComboboxSelected>>", lambda e: self._refresh_views())

        ttk.Label(bar, text="Size:").pack(side="left")
        size_box = ttk.Combobox(bar, textvariable=self.size_mode, state="readonly", width=8,
                                 values=["Actual", "Nominal"])
        size_box.pack(side="left", padx=(4, 0))
        size_box.bind("<<ComboboxSelected>>", lambda e: self._refresh_views())

    def _build_body(self):
        paned = ttk.PanedWindow(self, orient="horizontal")
        paned.pack(side="top", fill="both", expand=True)

        # Left: pie chart canvas
        pie_frame = ttk.Frame(paned)
        self.canvas = tk.Canvas(pie_frame, bg="white", highlightthickness=0)
        self.canvas.pack(fill="both", expand=True)
        self.canvas.bind("<Configure>", lambda e: self._draw_pie())
        self.canvas.bind("<Double-Button-1>", self._on_canvas_double_click)
        paned.add(pie_frame, weight=2)

        # Right: item list
        list_frame = ttk.Frame(paned)
        columns = ("size", "percent")
        self.tree = ttk.Treeview(list_frame, columns=columns, show="tree headings", selectmode="browse")
        self.tree.heading("#0", text="Name")
        self.tree.heading("size", text="Size")
        self.tree.heading("percent", text="%")
        self.tree.column("#0", width=260)
        self.tree.column("size", width=100, anchor="e")
        self.tree.column("percent", width=60, anchor="e")
        self.tree.pack(side="left", fill="both", expand=True)
        scroll = ttk.Scrollbar(list_frame, orient="vertical", command=self.tree.yview)
        scroll.pack(side="right", fill="y")
        self.tree.configure(yscrollcommand=scroll.set)
        self.tree.bind("<Double-1>", self._on_tree_double_click)
        self.tree.bind("<<TreeviewSelect>>", self._on_tree_select)
        paned.add(list_frame, weight=1)

        self.bind("<BackSpace>", lambda e: self.go_up())
        self.ctx_menu = tk.Menu(self, tearoff=0)
        self.ctx_target = None
        self.ctx_menu.add_command(label="Open in File Manager", command=self._ctx_open)
        self.ctx_menu.add_command(label="Copy Full Path", command=self._ctx_copy)
        self.ctx_menu.add_separator()
        self.ctx_menu.add_command(label="Move to Trash", command=self._ctx_trash)
        self.tree.bind("<Button-3>", self._on_tree_right_click)
        self.canvas.bind("<Button-3>", self._on_canvas_right_click)

    def _build_statusbar(self):
        self.status_var = tk.StringVar(value="Ready")
        ttk.Label(self, textvariable=self.status_var, relief="sunken", anchor="w", padding=4).pack(side="bottom", fill="x")

    # ---------- navigation ----------

    def navigate(self, path, record_history=True, force_rescan=False):
        path = os.path.expanduser(path.strip()) if path else self.current_path
        if not os.path.isdir(path):
            self.status_var.set(f"Not a folder: {path}")
            return
        abs_target = os.path.abspath(path)
        if record_history and abs_target != self.current_path:
            self.history.append(self.current_path)
            self.future.clear()
        self.current_path = abs_target
        self.address_var.set(self.current_path)

        if force_rescan:
            prefix = self.current_path.rstrip(os.sep) + os.sep
            for k in [k for k in list(self.tree_cache) if k == self.current_path or k.startswith(prefix)]:
                del self.tree_cache[k]

        if self.current_path in self.tree_cache:
            self.cancel_flag.set()
            self._scan_finished(self.tree_cache[self.current_path], self.cancel_flag, from_cache=True)
            return

        self._start_scan()

    def go_up(self):
        parent = os.path.dirname(self.current_path.rstrip("/"))
        if parent and parent != self.current_path:
            self.navigate(parent)

    def go_back(self):
        if self.history:
            self.future.append(self.current_path)
            prev = self.history.pop()
            self.navigate(prev, record_history=False)

    def go_forward(self):
        if self.future:
            self.history.append(self.current_path)
            nxt = self.future.pop()
            self.navigate(nxt, record_history=False)

    # ---------- scanning ----------

    def _start_scan(self):
        # Cancel any scan still running for a folder we've navigated away from.
        self.cancel_flag.set()
        self.cancel_flag = threading.Event()
        my_flag = self.cancel_flag
        self.results = []
        self.scan_count = 0
        self.status_var.set(f"Scanning {self.current_path} ...")
        self._draw_pie()
        self._refresh_tree()

        def progress():
            self.scan_count += 1

        def worker():
            local_cache = {}
            results = scan_folder(self.current_path, my_flag, progress, local_cache)
            if my_flag.is_set():
                return  # superseded by a newer navigation
            self.after(0, lambda: (self.tree_cache.update(local_cache), self._scan_finished(results, my_flag, from_cache=False)))

        self.scan_thread = threading.Thread(target=worker, daemon=True)
        self.scan_thread.start()
        self._poll_scan_progress(my_flag)

    def _poll_scan_progress(self, flag):
        if flag.is_set():
            return
        if self.scan_thread and self.scan_thread.is_alive():
            self.status_var.set(f"Scanning {self.current_path} ... ({self.scan_count} items so far)")
            self.after(200, lambda: self._poll_scan_progress(flag))

    def _scan_finished(self, results, flag, from_cache=False):
        if flag.is_set() and not from_cache:
            return
        self.results = sorted(results, key=lambda r: r.actual, reverse=True)
        self._refresh_views()
        tag = " (cached)" if from_cache else ""
        try:
            usage = shutil.disk_usage(self.current_path)
            free_str = human_size(usage.free, self.unit.get())
            self.status_var.set(f"{len(self.results)} item(s){tag}  |  Free space on this filesystem: {free_str}")
        except OSError:
            self.status_var.set(f"{len(self.results)} item(s){tag}")

    # ---------- drawing ----------

    def _refresh_views(self):
        self._draw_pie()
        self._refresh_tree()

    def _current_size(self, r):
        return r.actual if self.size_mode.get() == "Actual" else r.nominal

    def _draw_pie(self):
        self.canvas.delete("all")
        w = self.canvas.winfo_width()
        h = self.canvas.winfo_height()
        if w < 20 or h < 20:
            return

        total = sum(self._current_size(r) for r in self.results)

        # Show free space as an extra slice when we're at a mount point root,
        # same idea ShowMan used: used vs. unused space on the disk.
        free_bytes = None
        try:
            usage = shutil.disk_usage(self.current_path)
            if os.path.ismount(self.current_path):
                free_bytes = usage.free
        except OSError:
            pass

        grand_total = total + (free_bytes or 0)
        if grand_total == 0:
            self.canvas.create_text(w/2, h/2, text="(empty)", fill="#888")
            return

        cx, cy = w/2, h/2
        r = min(w, h)/2 - 20

        start_angle = 90
        self.slice_regions = []  # (path_or_None, start, extent)

        for i, item in enumerate(self.results):
            size = self._current_size(item)
            if size == 0:
                continue
            extent = -360 * size / grand_total
            color = SLICE_COLORS[i % len(SLICE_COLORS)]
            self.canvas.create_arc(cx-r, cy-r, cx+r, cy+r,
                                    start=start_angle, extent=extent,
                                    fill=color, outline="white", width=1,
                                    tags=(f"slice{i}",))
            self.slice_regions.append((item.path, start_angle, extent))
            start_angle += extent

        if free_bytes:
            extent = -360 * free_bytes / grand_total
            self.canvas.create_arc(cx-r, cy-r, cx+r, cy+r,
                                    start=start_angle, extent=extent,
                                    fill=FREE_SPACE_COLOR, outline="white", width=1)
            self.slice_regions.append((None, start_angle, extent))

        self.canvas.create_text(cx, cy + r + 14,
                                 text=os.path.basename(self.current_path) or self.current_path,
                                 fill="#333")

    def _on_canvas_double_click(self, event):
        w = self.canvas.winfo_width()
        h = self.canvas.winfo_height()
        cx, cy = w/2, h/2
        import math
        dx, dy = event.x - cx, event.y - cy
        dist = math.hypot(dx, dy)
        r = min(w, h)/2 - 20
        if dist > r:
            return
        angle = (math.degrees(math.atan2(-dy, dx))) % 360
        for path, start, extent in getattr(self, "slice_regions", []):
            a0 = start % 360
            a1 = (start + extent) % 360
            # extent is negative (clockwise); normalize into a 0..360 sweep test
            sweep = (-extent) % 360
            rel = (a0 - angle) % 360
            if rel <= sweep and path and os.path.isdir(path):
                self.navigate(path)
                return

    def _refresh_tree(self):
        self.tree.delete(*self.tree.get_children())
        total = sum(self._current_size(r) for r in self.results) or 1
        for i, item in enumerate(self.results):
            size = self._current_size(item)
            pct = 100 * size / total
            label = ("\U0001F4C1 " if item.is_dir else "") + item.name
            self.tree.insert("", "end", iid=item.path,
                              text=label,
                              values=(human_size(size, self.unit.get()), f"{pct:.1f}"))

    def _on_tree_double_click(self, event):
        sel = self.tree.selection()
        if not sel:
            return
        path = sel[0]
        if os.path.isdir(path):
            self.navigate(path)

    def _on_tree_select(self, event):
        # Highlight the matching pie slice for cross-reference.
        sel = self.tree.selection()
        self.canvas.delete("highlight")
        if not sel:
            return
        target = sel[0]
        w = self.canvas.winfo_width()
        h = self.canvas.winfo_height()
        cx, cy = w/2, h/2
        r = min(w, h)/2 - 20
        for path, start, extent in getattr(self, "slice_regions", []):
            if path == target:
                self.canvas.create_arc(cx-r-4, cy-r-4, cx+r+4, cy+r+4,
                                        start=start, extent=extent,
                                        outline="#222", width=3, style="arc",
                                        tags=("highlight",))
                break


    def _show_context_menu(self, event, target_path):
        if not target_path or not os.path.exists(target_path):
            return
        self.ctx_target = target_path
        try:
            self.ctx_menu.tk_popup(event.x_root, event.y_root)
        finally:
            self.ctx_menu.grab_release()

    def _on_tree_right_click(self, event):
        iid = self.tree.identify_row(event.y)
        if iid:
            self.tree.selection_set(iid)
            self._show_context_menu(event, iid)

    def _on_canvas_right_click(self, event):
        import math
        w, h = self.canvas.winfo_width(), self.canvas.winfo_height()
        cx, cy = w / 2, h / 2
        dx, dy = event.x - cx, event.y - cy
        r = min(w, h) / 2 - 20
        if math.hypot(dx, dy) > r:
            return
        angle = (math.degrees(math.atan2(-dy, dx))) % 360
        for path, start, extent in getattr(self, "slice_regions", []):
            a0 = start % 360
            sweep = (-extent) % 360
            rel = (a0 - angle) % 360
            if rel <= sweep and path:
                self._show_context_menu(event, path)
                return

    def _ctx_open(self):
        t = self.ctx_target
        if not t:
            return
        folder = t if os.path.isdir(t) else os.path.dirname(t)
        subprocess.Popen(["xdg-open", folder])

    def _ctx_copy(self):
        if self.ctx_target:
            self.clipboard_clear()
            self.clipboard_append(self.ctx_target)
            self.status_var.set(f"Copied path: {self.ctx_target}")

    def _ctx_trash(self):
        t = self.ctx_target
        if not t or not os.path.exists(t):
            return
        from tkinter import messagebox
        if not messagebox.askyesno("Move to Trash", f"Move to Trash?\n\n{t}"):
            return
        target_item = next((r for r in self.results if r.path == t), None)
        nom_delta = target_item.nominal if target_item else 0
        act_delta = target_item.actual if target_item else 0
        res = subprocess.run(["gio", "trash", t], capture_output=True, text=True)
        if res.returncode != 0:
            res = subprocess.run(["kioclient", "move", t, "trash:/"], capture_output=True, text=True)
        if res.returncode != 0:
            self.status_var.set(f"Trash failed: {res.stderr.strip()}")
            return
        # Update cached entries immediately without rescanning
        prefix = t.rstrip(os.sep) + os.sep
        for k in [k for k in list(self.tree_cache) if k == t or k.startswith(prefix)]:
            del self.tree_cache[k]
        if self.current_path in self.tree_cache:
            self.tree_cache[self.current_path] = [r for r in self.tree_cache[self.current_path] if r.path != t]
        cur = self.current_path
        while cur and cur != os.path.dirname(cur):
            parent = os.path.dirname(cur)
            if parent in self.tree_cache:
                for item in self.tree_cache[parent]:
                    if item.path == cur:
                        item.nominal = max(0, item.nominal - nom_delta)
                        item.actual = max(0, item.actual - act_delta)
                self.tree_cache[parent].sort(key=lambda r: r.actual, reverse=True)
            cur = parent
        self.results = [r for r in self.results if r.path != t]
        self._refresh_views()
        self.status_var.set(f"Moved to Trash: {os.path.basename(t)}")

if __name__ == "__main__":
    start = sys.argv[1] if len(sys.argv) > 1 else os.path.expanduser("~")
    app = DiskPieApp(start)
    app.mainloop()
