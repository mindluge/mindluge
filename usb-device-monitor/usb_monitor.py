#!/usr/bin/env python3
import glob, os, re, subprocess, tkinter as tk
from tkinter import ttk

USB_CLASSES = {
    "00": "Defined at Interface", "01": "Audio", "02": "Communications / CDC",
    "03": "HID (Controller / Keyboard / Mouse)", "05": "Physical", "06": "Image / Camera",
    "07": "Printer", "08": "Mass Storage (Drive / SSD)", "09": "USB Hub",
    "0a": "CDC-Data", "0e": "Video (Webcam)", "e0": "Wireless / Bluetooth", "ff": "Vendor Specific",
}

def read_sys(path, default=""):
    try:
        with open(path, "r", errors="ignore") as f:
            return f.read().strip()
    except Exception:
        return default

def get_usb_pd_status():
    parts = []
    for ps in sorted(glob.glob("/sys/class/power_supply/*")):
        bn = os.path.basename(ps)
        if "ucsi" in bn or "ACAD" in bn or bn == "AC":
            online = read_sys(os.path.join(ps, "online"))
            v_now = read_sys(os.path.join(ps, "voltage_now"))
            i_now = read_sys(os.path.join(ps, "current_now"))
            if online == "1" or (v_now and v_now != "0"):
                try:
                    v = int(v_now) / 1_000_000.0 if v_now else 0.0
                    a = int(i_now) / 1_000_000.0 if i_now else 0.0
                    w = v * a
                    if w > 0.1:
                        parts.append(f"USB-C PD Input: {v:.2f}V @ {a:.2f}A ({w:.1f}W)")
                    elif v > 0.1:
                        parts.append(f"USB-C PD Voltage: {v:.2f}V (Connected)")
                except Exception:
                    pass
    bat_cap = read_sys("/sys/class/power_supply/BAT0/capacity")
    bat_st = read_sys("/sys/class/power_supply/BAT0/status")
    if bat_cap:
        parts.append(f"Steam Deck Battery: {bat_cap}% ({bat_st})")
    return "   •   ".join(parts) if parts else "USB-C PD: No external charger detected"

def get_power_supplies():
    entries = []
    # 1. Read direct kernel /sys/class/power_supply USB/HID batteries with exact sysfs realpath
    for ps in sorted(glob.glob("/sys/class/power_supply/*")):
        bn = os.path.basename(ps)
        if bn in ("BAT0", "BAT1", "ACAD", "AC") or "ucsi" in bn:
            continue
        cap = read_sys(os.path.join(ps, "capacity"))
        if not cap:
            continue
        st = read_sys(os.path.join(ps, "status"), "Unknown")
        v_now = read_sys(os.path.join(ps, "voltage_now"))
        v_str = f"{int(v_now)/1_000_000.0:.2f}V" if v_now.isdigit() and int(v_now) > 0 else ""
        dev_link = os.path.join(ps, "device")
        real_hw = os.path.realpath(dev_link) if os.path.exists(dev_link) else ""
        # Resolve nice product name from parent USB device if available
        nice_name = read_sys(os.path.join(ps, "model_name"))
        if not nice_name and real_hw:
            cur = real_hw
            for _ in range(5):
                mfg = read_sys(os.path.join(cur, "manufacturer"))
                prod = read_sys(os.path.join(cur, "product"))
                if mfg or prod:
                    nice_name = f"{mfg} {prod}".strip()
                    break
                cur = os.path.dirname(cur)
        entries.append({
            "name": nice_name or bn,
            "state": st,
            "pct": f"{cap}%",
            "voltage": v_str,
            "real_hw": real_hw,
        })

    # 2. Also include Bluetooth/wireless UPower devices not already covered by sysfs
    try:
        out = subprocess.check_output(["upower", "-d"], text=True, stderr=subprocess.DEVNULL)
        for blk in out.split("\nDevice: ")[1:]:
            lines = blk.splitlines()
            dev_path = lines[0].strip()
            if "DisplayDevice" in dev_path or "BAT0" in dev_path or "ACAD" in dev_path:
                continue
            info = {}
            for ln in lines[1:]:
                if ":" in ln:
                    k, v = ln.split(":", 1)
                    info[k.strip()] = v.strip()
            if "percentage" in info:
                label = f"{info.get('vendor', '')} {info.get('model', '')}".strip() or os.path.basename(dev_path)
                pct = info["percentage"]
                if not any(e["name"].lower() == label.lower() and e["pct"] == pct for e in entries):
                    entries.append({
                        "name": label,
                        "state": info.get("state", "unknown").capitalize(),
                        "pct": pct,
                        "voltage": info.get("voltage", ""),
                        "real_hw": "",
                    })
    except Exception:
        pass
    return entries

def inspect_interfaces_and_storage(dev_path, port_id):
    drivers = []
    block_devs = []
    real_dev = os.path.realpath(dev_path)
    iface_prefix = real_dev + "/" + port_id + ":"
    for iface in sorted(glob.glob(f"{dev_path}/{port_id}:*")):
        if not os.path.isdir(iface):
            continue
        cls_code = read_sys(os.path.join(iface, "bInterfaceClass"))
        cls_name = USB_CLASSES.get(cls_code, f"Class 0x{cls_code}")
        drv_link = os.path.join(iface, "driver")
        drv_name = os.path.basename(os.readlink(drv_link)) if os.path.islink(drv_link) else "unbound"
        drivers.append(f"{os.path.basename(iface)} [{cls_name} -> {drv_name}]")
    for bdir in sorted(glob.glob("/sys/block/sd*")):
        if os.path.realpath(bdir).startswith(iface_prefix):
            sd_name = os.path.basename(bdir)
            dev_node = f"/dev/{sd_name}"
            mounts = []
            try:
                out = subprocess.check_output(["lsblk", "-no", "NAME,SIZE,MOUNTPOINT", dev_node], text=True, stderr=subprocess.DEVNULL)
                for ln in out.splitlines():
                    if ln.strip():
                        mounts.append(ln.strip())
            except Exception:
                mounts.append(dev_node)
            block_devs.append((dev_node, " | ".join(mounts)))
    return drivers, block_devs

def scan_usb_devices():
    batteries = get_power_supplies()
    devices, details_map = [], {}
    for dev in sorted(glob.glob("/sys/bus/usb/devices/*")):
        bn = os.path.basename(dev)
        if ":" in bn or bn.startswith("usb"):
            continue
        vid, pid = read_sys(os.path.join(dev, "idVendor")), read_sys(os.path.join(dev, "idProduct"))
        if not vid or not pid:
            continue
        real_dev = os.path.realpath(dev)
        iface_prefix = real_dev + "/" + bn + ":"
        mfg, prod = read_sys(os.path.join(dev, "manufacturer")), read_sys(os.path.join(dev, "product"))
        serial = read_sys(os.path.join(dev, "serial")) or "None reported"
        usb_ver = read_sys(os.path.join(dev, "version")) or "—"
        speed = read_sys(os.path.join(dev, "speed"))
        max_pwr = read_sys(os.path.join(dev, "bMaxPower")) or "—"
        dev_cls = read_sys(os.path.join(dev, "bDeviceClass"))
        name = f"{mfg} {prod}".strip() or f"USB Device ({vid}:{pid})"

        # Match ONLY if the power_supply sysfs device path belongs directly to this USB device's interface
        matched_bat = None
        for b in batteries:
            if b["real_hw"] and (b["real_hw"] == real_dev or b["real_hw"].startswith(iface_prefix)):
                matched_bat = b
                break

        charge_str = matched_bat["pct"] if matched_bat else "N/A"
        if matched_bat:
            st_clean = matched_bat["state"].capitalize()
            status_str = f"{st_clean} ({matched_bat['pct']})"
        else:
            status_str = "Connected"

        speed_lbl = f"{speed} Mbps" if speed else "—"
        drivers, block_devs = inspect_interfaces_and_storage(dev, bn)
        ma_val = int(re.sub(r"[^0-9]", "", max_pwr) or "0")
        if not matched_bat:
            is_self_powered_charger = (vid.lower() == "1949") or (ma_val == 2 and "kindle" in name.lower())
            pwr_tag = "Charging (Self-Powered)" if is_self_powered_charger else (f"Bus Powered ({max_pwr})" if ma_val >= 100 else "")
            if block_devs and pwr_tag:
                status_str = f"Storage ({block_devs[0][0]}) • {pwr_tag}"
            elif block_devs:
                status_str = f"Storage ({block_devs[0][0]})"
            elif pwr_tag:
                status_str = pwr_tag

        devices.append((bn, f"{vid}:{pid}", name, speed_lbl, max_pwr, charge_str, status_str))
        detail_lines = [
            f"Device: {name}   |   VID:PID: {vid}:{pid}   |   Port: {bn}   |   USB Spec: USB {usb_ver}",
            f"Manufacturer: {mfg or 'Unknown'}   |   Serial: {serial}   |   Negotiated Speed: {speed_lbl}   |   Max Bus Power: {max_pwr}",
            f"Device Class: {USB_CLASSES.get(dev_cls, f'0x{dev_cls}')}   |   Interfaces & Drivers: {', '.join(drivers) if drivers else 'None'}",
        ]
        if matched_bat:
            v_str = f"   |   Battery Voltage: {matched_bat['voltage']}" if matched_bat.get("voltage") else ""
            detail_lines.append(f"Battery Telemetry: {matched_bat['pct']} — State: {matched_bat['state'].capitalize()}{v_str}")
        if block_devs:
            detail_lines.append("Mounted Storage: " + " ; ".join(m[1] for m in block_devs))
        details_map[bn] = {"text": "\n".join(detail_lines), "block_node": block_devs[0][0] if block_devs else ""}
    return devices, batteries, details_map

root = tk.Tk()
root.title("USB Device & Charge Monitor — SteamOS")
root.geometry("860x620")
root.configure(bg="#0b1120")
root.resizable(True, True)

hdr = tk.Frame(root, bg="#0b1120")
hdr.pack(fill="x", padx=18, pady=(12, 4))
tk.Label(hdr, text="USB Device & Charge Monitor", font=("sans-serif", 15, "bold"), fg="#38bdf8", bg="#0b1120").pack(side="left")

auto_var = tk.BooleanVar(value=True)
tk.Checkbutton(hdr, text="Auto-Refresh (3s)", variable=auto_var, fg="#e2e8f0", bg="#0b1120", selectcolor="#1e293b", activebackground="#0b1120", activeforeground="#e2e8f0").pack(side="right", padx=(8, 0))
tk.Button(hdr, text="Refresh Now", command=lambda: refresh_ui(), bg="#0284c7", fg="#ffffff", font=("sans-serif", 9, "bold"), relief="flat", padx=12, pady=4).pack(side="right")

pd_var = tk.StringVar(value="Scanning Steam Deck USB-C Power Delivery...")
tk.Label(root, textvariable=pd_var, font=("sans-serif", 9, "bold"), fg="#34d399", bg="#0b1120").pack(anchor="w", padx=18, pady=(0, 6))

style = ttk.Style()
try:
    style.theme_use("clam")
except Exception:
    pass
style.configure("Treeview", background="#1e293b", foreground="#f1f5f9", fieldbackground="#1e293b", rowheight=26, font=("sans-serif", 9))
style.configure("Treeview.Heading", background="#0f172a", foreground="#7dd3fc", font=("sans-serif", 9, "bold"))
style.map("Treeview", background=[("selected", "#0284c7")])

cols = ("port", "id", "device", "speed", "power", "charge", "status")
tree = ttk.Treeview(root, columns=cols, show="headings", height=9)
for cid, title, w in [("port", "Bus/Port", 75), ("id", "VID:PID", 85), ("device", "USB Device Name (Click for Details)", 245), ("speed", "Speed", 90), ("power", "Max Draw", 80), ("charge", "Charge", 85), ("status", "Charging / State", 215)]:
    tree.heading(cid, text=title)
    tree.column(cid, width=w, anchor="w" if cid == "device" else "center")
tree.pack(fill="both", expand=True, padx=18, pady=4)

det_frame = tk.Frame(root, bg="#0f172a", bd=1, relief="flat")
det_frame.pack(fill="x", padx=18, pady=(6, 4))
det_hdr = tk.Frame(det_frame, bg="#0f172a")
det_hdr.pack(fill="x", padx=10, pady=(6, 2))
tk.Label(det_hdr, text="Selected Device Inspector:", font=("sans-serif", 9, "bold"), fg="#38bdf8", bg="#0f172a").pack(side="left")

selected_port = {"port": None, "block_node": ""}
det_var = tk.StringVar(value="Click any USB device above to inspect its serial number, USB version, kernel driver, storage mounts, and battery info.")

def copy_details():
    root.clipboard_clear()
    root.clipboard_append(det_var.get())
    status_var.set("Copied selected device details to clipboard.")

def eject_selected():
    bnode = selected_port.get("block_node", "")
    if not bnode:
        status_var.set("Selected device is not a mounted USB storage drive.")
        return
    try:
        for part in sorted(glob.glob(f"{bnode}*")):
            subprocess.run(["udisksctl", "unmount", "-b", part], capture_output=True)
        subprocess.run(["udisksctl", "power-off", "-b", bnode], capture_output=True)
        status_var.set(f"Safely ejected and powered off {bnode}!")
        refresh_ui()
    except Exception as exc:
        status_var.set(f"Eject error: {exc}")

eject_btn = tk.Button(det_hdr, text="Safe Eject Drive", command=eject_selected, bg="#b45309", fg="#ffffff", font=("sans-serif", 8, "bold"), relief="flat", padx=10, pady=2)
eject_btn.pack(side="right", padx=(6, 0))
tk.Button(det_hdr, text="Copy Details", command=copy_details, bg="#1e293b", fg="#7dd3fc", font=("sans-serif", 8), relief="flat", padx=10, pady=2).pack(side="right")
tk.Label(det_frame, textvariable=det_var, font=("monospace", 9), fg="#e2e8f0", bg="#0f172a", justify="left", wraplength=810).pack(anchor="w", padx=10, pady=(2, 8))

bat_frame = tk.Frame(root, bg="#0f172a", bd=1, relief="flat")
bat_frame.pack(fill="x", padx=18, pady=(2, 6))
tk.Label(bat_frame, text="Rechargeable Peripherals / Wireless & USB Battery Telemetry:", font=("sans-serif", 9, "bold"), fg="#7dd3fc", bg="#0f172a").pack(anchor="w", padx=10, pady=(5, 2))
bat_var = tk.StringVar(value="Scanning...")
tk.Label(bat_frame, textvariable=bat_var, font=("sans-serif", 9), fg="#cbd5e1", bg="#0f172a", justify="left").pack(anchor="w", padx=10, pady=(0, 6))

status_var = tk.StringVar(value="Ready")
tk.Label(root, textvariable=status_var, font=("sans-serif", 9), fg="#94a3b8", bg="#0b1120").pack(anchor="w", padx=18, pady=(0, 8))

latest_details = {}
def update_inspector(port_key):
    info = latest_details.get(port_key)
    if info:
        selected_port["port"] = port_key
        selected_port["block_node"] = info["block_node"]
        det_var.set(info["text"])
        eject_btn.config(state="normal" if info["block_node"] else "disabled")

def on_row_select(_evt=None):
    sel = tree.selection()
    if sel:
        vals = tree.item(sel[0], "values")
        if vals:
            update_inspector(vals[0])

tree.bind("<<TreeviewSelect>>", on_row_select)

def refresh_ui():
    global latest_details
    pd_var.set(get_usb_pd_status())
    devs, bats, details_map = scan_usb_devices()
    latest_details = details_map
    prev_port = selected_port.get("port")
    for row in tree.get_children():
        tree.delete(row)
    reselect_iid = None
    for d in devs:
        iid = tree.insert("", "end", values=d)
        if prev_port and d[0] == prev_port:
            reselect_iid = iid
    if reselect_iid:
        tree.selection_set(reselect_iid)
        update_inspector(prev_port)
    bat_var.set("\n".join(f"• {b['name']}: {b['pct']} ({b['state']})" for b in bats) if bats else "No rechargeable peripheral battery reports detected right now.")
    status_var.set(f"Found {len(devs)} USB device(s) • {len(bats)} rechargeable device(s) reporting charge level")

def tick():
    if auto_var.get():
        refresh_ui()
    root.after(3000, tick)

refresh_ui()
root.after(3000, tick)
root.mainloop()
