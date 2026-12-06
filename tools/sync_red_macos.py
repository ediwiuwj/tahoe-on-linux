#!/usr/bin/env python3
"""Sincroniza o inspecciona la red y DNS del anfitrión Linux hacia una raíz de macOS (`TAHOE_ROOT`).

Uso:
  tools/sync_red_macos.py [opciones] [TAHOE_ROOT]

Opciones:
  --estado          Muestra la red/DNS detectada en Linux y la guardada en TAHOE_ROOT (sin modificar archivos).
  --solo-resolv     Solo actualiza `<TAHOE_ROOT>/private/var/run/resolv.conf` (sin tocar `preferences.plist`).
  --dns IP          Usa ese servidor DNS en lugar de `/etc/resolv.conf` (puede repetirse varias veces).
  -h, --help        Muestra esta ayuda.

Variables de entorno:
  TAHOE_ROOT        Raíz de macOS si no se pasa por argumento.
"""
import argparse
import os
import plistlib
import re
import shutil
import subprocess
import uuid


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


def mostrar_estado(root, dns_override=None):
    ip_str, mask_str, gw_str = detectar_ipv4_linux()
    servers, search = detectar_dns_linux()
    if dns_override:
        servers = list(dns_override)
    print("=== Red detectada en Linux ===")
    print(f"  IPv4   : {ip_str or '(sin IPv4 global)'}  máscara: {mask_str or '-'}  puerta: {gw_str or '-'}")
    print(f"  DNS    : {', '.join(servers) if servers else '(ninguno)'}")
    if search:
        print(f"  Search : {', '.join(search)}")

    if not root:
        return 0
    print(f"=== Estado en macOS ({root}) ===")
    resolv = os.path.join(root, "private/var/run/resolv.conf")
    if os.path.isfile(resolv):
        try:
            g_ns = [
                ln.split()[1]
                for ln in open(resolv, encoding="utf-8", errors="replace")
                if ln.strip().startswith("nameserver ") and len(ln.split()) >= 2
            ]
            print(f"  resolv.conf : presente ({', '.join(g_ns) if g_ns else 'sin nameserver'})")
        except OSError:
            print("  resolv.conf : no legible")
    else:
        print("  resolv.conf : ausente")

    pp = os.path.join(root, "Library/Preferences/SystemConfiguration/preferences.plist")
    if os.path.isfile(pp):
        try:
            with open(pp, "rb") as f:
                pl = plistlib.load(f)
            en0 = next(
                (s for s in pl.get("NetworkServices", {}).values()
                 if isinstance(s, dict) and s.get("Interface", {}).get("DeviceName") == "en0"),
                None,
            )
            if en0:
                ipv4 = en0.get("IPv4", {})
                dns = en0.get("DNS", {})
                print(
                    f"  en0 IPv4    : método={ipv4.get('ConfigMethod', '-')} "
                    f"ip={ipv4.get('Addresses', [])} mask={ipv4.get('SubnetMasks', [])} "
                    f"router={ipv4.get('Router', '-')}"
                )
                print(f"  en0 DNS     : {dns.get('ServerAddresses', [])} search={dns.get('SearchDomains', [])}")
            else:
                print("  preferences : existe, pero sin servicio en0")
        except Exception as e:
            print(f"  preferences : error al leer ({e})")
    else:
        print("  preferences : ausente")
    return 0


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
    p = argparse.ArgumentParser(
        description="Sincroniza o inspecciona la red/DNS de Linux hacia TAHOE_ROOT.",
        formatter_class=argparse.RawDescriptionHelpFormatter,
        epilog=(
            "Ejemplos:\n"
            "  tools/sync_red_macos.py --estado /ruta/a/macos26\n"
            "  tools/sync_red_macos.py /ruta/a/macos26\n"
            "  tools/sync_red_macos.py --dns 1.1.1.1 --dns 8.8.8.8 /ruta/a/macos26\n"
        ),
    )
    p.add_argument("root", nargs="?", help="Raíz de macOS 26 (por omisión $TAHOE_ROOT)")
    p.add_argument("--estado", action="store_true", help="Muestra el estado de red/DNS en Linux y en TAHOE_ROOT")
    p.add_argument("--solo-resolv", action="store_true", help="Solo actualiza private/var/run/resolv.conf")
    p.add_argument("--dns", action="append", metavar="IP", help="Fuerza servidor(es) DNS en lugar de /etc/resolv.conf")
    args = p.parse_args()

    root_arg = args.root or os.environ.get("TAHOE_ROOT")
    if args.estado:
        return mostrar_estado(os.path.abspath(root_arg) if root_arg else None, dns_override=args.dns)
    if not root_arg:
        p.error("falta TAHOE_ROOT (pásalo como argumento o define $TAHOE_ROOT)")
    root = os.path.abspath(root_arg)
    if not os.path.isdir(root):
        return 0

    servers, search = detectar_dns_linux()
    if args.dns:
        servers = list(args.dns)
    try:
        actualizar_resolv(root, servers, search)
        if not args.solo_resolv:
            ip_str, mask_str, gw_str = detectar_ipv4_linux()
            actualizar_preferences_plist(root, ip_str, mask_str, gw_str, servers, search)
    except OSError:
        # Si TAHOE_ROOT es de solo lectura, se omite silenciosamente.
        return 0
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
