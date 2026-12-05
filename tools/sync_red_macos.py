#!/usr/bin/env python3
"""Sincroniza la red y DNS del anfitrión Linux hacia una raíz de macOS (`TAHOE_ROOT`).

Uso:
  tools/sync_red_macos.py [--solo-resolv] <TAHOE_ROOT>
"""
import os
import plistlib
import re
import shutil
import subprocess
import sys
import uuid


def mostrar_ayuda():
    print(__doc__.strip())


def detectar_ipv4_linux():
    ip_str = ""
    mask_str = ""
    gw_str = ""
    if shutil.which("ip"):
        try:
            out = subprocess.check_output(
                ["ip", "-4", "-o", "addr", "show", "scope", "global"],
                text=True,
                stderr=subprocess.DEVNULL,
            )
            m = re.search(r"inet\s+(\d+\.\d+\.\d+\.\d+)/(\d+)", out)
            if m:
                ip_str = m.group(1)
                prefix = max(0, min(32, int(m.group(2))))
                mask_int = (0xFFFFFFFF << (32 - prefix)) & 0xFFFFFFFF if prefix else 0
                mask_str = ".".join(str((mask_int >> s) & 0xFF) for s in (24, 16, 8, 0))
            rt = subprocess.check_output(
                ["ip", "-4", "route", "show", "default"],
                text=True,
                stderr=subprocess.DEVNULL,
            )
            mg = re.search(r"via\s+(\d+\.\d+\.\d+\.\d+)", rt)
            if mg:
                gw_str = mg.group(1)
        except Exception:
            pass
    if not gw_str and os.path.isfile("/proc/net/route"):
        try:
            with open("/proc/net/route", encoding="utf-8", errors="replace") as f:
                for line in f.read().splitlines()[1:]:
                    cols = line.split()
                    if len(cols) >= 8 and cols[1] == "00000000" and (int(cols[3], 16) & 1):
                        g = int(cols[2], 16)
                        if g != 0:
                            gw_str = ".".join(str((g >> s) & 0xFF) for s in (0, 8, 16, 24))
                            break
        except Exception:
            pass
    return ip_str, mask_str, gw_str


def detectar_dns_linux():
    servers = []
    search = []
    try:
        with open("/etc/resolv.conf", encoding="utf-8", errors="replace") as f:
            for raw in f:
                ln = raw.strip()
                if ln.startswith("nameserver "):
                    parts = ln.split()
                    if len(parts) >= 2 and parts[1] not in servers:
                        servers.append(parts[1])
                elif ln.startswith("search "):
                    for dom in ln.split()[1:]:
                        if dom not in search:
                            search.append(dom)
    except OSError:
        pass
    return servers, search


def escribir_si_cambia(path, data):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    try:
        with open(path, "rb") as f:
            if f.read() == data:
                return
    except OSError:
        pass
    tmp = f"{path}.tmp.{os.getpid()}"
    with open(tmp, "wb") as f:
        f.write(data)
    os.replace(tmp, path)


def actualizar_resolv(root, servers, search):
    var_run = os.path.join(root, "private/var/run")
    if not os.path.isdir(var_run):
        return
    if not servers:
        return
    lines = ["# Sincronizado desde /etc/resolv.conf por tahoe-run"]
    for s in servers:
        lines.append(f"nameserver {s}")
    if search:
        lines.append("search " + " ".join(search))
    content = ("\n".join(lines) + "\n").encode("utf-8")
    escribir_si_cambia(os.path.join(var_run, "resolv.conf"), content)


def construir_prefs_base():
    set_id = str(uuid.uuid4()).upper()
    svc_id = str(uuid.uuid4()).upper()
    return {
        "CurrentSet": f"/Sets/{set_id}",
        "Model": "MacBookPro16,1",
        "NetworkServices": {
            svc_id: {
                "DNS": {},
                "IPv4": {"ConfigMethod": "Manual"},
                "IPv6": {"ConfigMethod": "Automatic"},
                "Interface": {
                    "DeviceName": "en0",
                    "Hardware": "Ethernet",
                    "Type": "Ethernet",
                    "UserDefinedName": "Ethernet",
                },
                "Proxies": {
                    "ExceptionsList": ["*.local", "169.254/16"],
                    "FTPPassive": 1,
                },
                "SMB": {},
                "UserDefinedName": "Ethernet",
            }
        },
        "Sets": {
            set_id: {
                "Network": {
                    "Global": {"IPv4": {"ServiceOrder": [svc_id]}},
                    "Service": {svc_id: {"__LINK__": f"/NetworkServices/{svc_id}"}},
                },
                "UserDefinedName": "Automatic",
            }
        },
        "__VERSION__": 20191120,
    }


def actualizar_preferences_plist(root, ip_str, mask_str, gw_str, servers, search):
    sc_dir = os.path.join(root, "Library/Preferences/SystemConfiguration")
    if not os.path.isdir(os.path.dirname(sc_dir)) and not os.path.isdir(sc_dir):
        return
    pp = os.path.join(sc_dir, "preferences.plist")
    orig_bytes = b""
    if os.path.isfile(pp):
        with open(pp, "rb") as f:
            orig_bytes = f.read()
        try:
            pl = plistlib.loads(orig_bytes)
            if not isinstance(pl, dict):
                pl = construir_prefs_base()
        except Exception:
            pl = construir_prefs_base()
    else:
        pl = construir_prefs_base()

    svcs = pl.setdefault("NetworkServices", {})
    en0_sid = None
    for sid, svc in svcs.items():
        if isinstance(svc, dict) and svc.get("Interface", {}).get("DeviceName") == "en0":
            en0_sid = sid
            break
    if en0_sid is None:
        base = construir_prefs_base()
        en0_sid, base_svc = next(iter(base["NetworkServices"].items()))
        svcs[en0_sid] = base_svc
        cur_set = pl.get("CurrentSet", "")
        set_key = cur_set.split("/Sets/", 1)[1] if cur_set.startswith("/Sets/") else None
        if not set_key or set_key not in pl.setdefault("Sets", {}):
            set_key = next(iter(base["Sets"]))
            pl["CurrentSet"] = f"/Sets/{set_key}"
            pl["Sets"][set_key] = base["Sets"][set_key]
        else:
            net = pl["Sets"][set_key].setdefault("Network", {})
            order = net.setdefault("Global", {}).setdefault("IPv4", {}).setdefault("ServiceOrder", [])
            if en0_sid not in order:
                order.insert(0, en0_sid)
            net.setdefault("Service", {})[en0_sid] = {"__LINK__": f"/NetworkServices/{en0_sid}"}

    svc = svcs[en0_sid]
    if ip_str and mask_str:
        ipv4 = {
            "ConfigMethod": "Manual",
            "Addresses": [ip_str],
            "SubnetMasks": [mask_str],
        }
        if gw_str:
            ipv4["Router"] = gw_str
        svc["IPv4"] = ipv4

    if servers:
        dns = {"ServerAddresses": list(servers)}
        if search:
            dns["SearchDomains"] = list(search)
        svc["DNS"] = dns

    new_bytes = plistlib.dumps(pl, fmt=plistlib.FMT_XML)
    if new_bytes != orig_bytes:
        escribir_si_cambia(pp, new_bytes)


def main():
    args = sys.argv[1:]
    if any(a in ("-h", "--help") for a in args):
        mostrar_ayuda()
        return 0
    solo_resolv = False
    pos = []
    for a in args:
        if a == "--solo-resolv":
            solo_resolv = True
        else:
            pos.append(a)
    if len(pos) != 1:
        mostrar_ayuda()
        return 1
    root = os.path.abspath(pos[0])
    if not os.path.isdir(root):
        return 0

    servers, search = detectar_dns_linux()
    try:
        actualizar_resolv(root, servers, search)
        if not solo_resolv:
            ip_str, mask_str, gw_str = detectar_ipv4_linux()
            actualizar_preferences_plist(root, ip_str, mask_str, gw_str, servers, search)
    except OSError:
        # Si TAHOE_ROOT es de solo lectura, se omite silenciosamente.
        return 0
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
