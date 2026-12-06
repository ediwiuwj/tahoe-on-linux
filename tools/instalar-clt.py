#!/usr/bin/env python3
"""Descarga, inspecciona, instala o desinstala las Command Line Tools oficiales de Apple
para macOS 26 dentro de una raíz `TAHOE_ROOT` (desde Linux, sin cuenta de Apple).

Uso:
  tools/instalar-clt.py [opciones] [TAHOE_ROOT]

Modos y opciones:
  --listar                Lista los productos Command Line Tools disponibles en Apple y sale.
  --estado                Muestra el estado de las CLT instaladas en TAHOE_ROOT (SDKs, herramientas, tamaño).
  --producto ID           Instala un producto concreto del catálogo (p. ej. 140-17812).
  --todos-sdks            Incluye también el SDK de macOS anterior (CLTools_macOSLMOS_SDK.pkg).
  --guardar-pkg CARPETA   Conserva los .pkg descargados en CARPETA (y reutiliza los que ya existan).
  --sin-descargar CARPETA Instala sin red usando los .pkg ya presentes en CARPETA.
  --forzar                Reinstala aunque CommandLineTools ya exista.
  --desinstalar           Elimina Library/Developer/CommandLineTools de TAHOE_ROOT.
  -h, --help              Muestra esta ayuda.

Variables de entorno:
  TAHOE_ROOT              Raíz de macOS si no se pasa por argumento.
  TAHOE_CLT_CATALOG       URL alternativa de catálogo .sucatalog de Apple.

Ejemplos:
  tools/instalar-clt.py --listar
  tools/instalar-clt.py /ruta/a/macos26
  tools/instalar-clt.py --estado /ruta/a/macos26
  tools/instalar-clt.py --guardar-pkg /tmp/clt-cache /ruta/a/macos26
"""
import argparse
import bz2
import gzip
import importlib.util
import os
import plistlib
import re
import shutil
import subprocess
import sys
import tempfile
import urllib.request
import xml.etree.ElementTree as ET
import zlib

DEFAULT_CATALOG_URL = (
    "https://swscan.apple.com/content/catalogs/others/"
    "index-26-15-14-13-12-10.16-10.15-10.14-10.13-10.12-10.11-10.10-10.9-"
    "mountainlion-lion-snowleopard-leopard.merged-1.sucatalog"
)


def cargar_modulo(nombre, ruta):
    spec = importlib.util.spec_from_file_location(nombre, ruta)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def obtener_catalogo():
    url = os.environ.get("TAHOE_CLT_CATALOG", DEFAULT_CATALOG_URL)
    req = urllib.request.Request(url, headers={"User-Agent": "SoftwareUpdate/6"})
    data = urllib.request.urlopen(req, timeout=30).read()
    cat = plistlib.loads(data)
    hits = []
    for pid, prod in cat.get("Products", {}).items():
        pkgs = prod.get("Packages", [])
        urls = [p.get("URL", "") for p in pkgs]
        if any("CLTools_Executables_Universal.pkg" in u or "CLTools_Executables.pkg" in u for u in urls):
            hits.append((str(prod.get("PostDate", "")), pid, prod))
    hits.sort()
    return hits


def leer_titulo_dist(prod):
    dist = prod.get("Distributions", {}).get("English") or prod.get("Distributions", {}).get("en") or ""
    if not dist:
        return ""
    try:
        txt = urllib.request.urlopen(dist, timeout=15).read().decode("utf-8", errors="replace")
        m = re.search(r"Command Line Tools for Xcode[^\"'\n<]*", txt)
        if m:
            return m.group(0).strip()
    except Exception:
        pass
    return ""


def filtrar_paquetes(prod, todos_sdks=False):
    permitidos = {
        "CLTools_Executables_Universal.pkg",
        "CLTools_Executables.pkg",
        "CLTools_macOSNMOS_SDK.pkg",
        "CLTools_SwiftBackDeploy.pkg",
        "CLTools_macOS_SDK.pkg",
    }
    if todos_sdks:
        permitidos.add("CLTools_macOSLMOS_SDK.pkg")
    res = []
    for p in prod.get("Packages", []):
        u = p.get("URL", "")
        fname = u.rsplit("/", 1)[-1]
        if "Remove_" in fname:
            continue
        if fname in permitidos:
            res.append((fname, u, int(p.get("Size", 0))))
    return res


def listar_productos(todos_sdks=False):
    hits = obtener_catalogo()
    if not hits:
        raise SystemExit("No se encontraron productos Command Line Tools en el catálogo de Apple")
    print(f"Productos Command Line Tools encontrados: {len(hits)}")
    for dt, pid, prod in hits[-8:]:
        pkgs = filtrar_paquetes(prod, todos_sdks=todos_sdks)
        mb = sum(s for _, _, s in pkgs) / (1024 * 1024)
        titulo = leer_titulo_dist(prod)
        univ = any("Universal" in fn for fn, _, _ in pkgs)
        tag = "Universal" if univ else "x86_64/legacy"
        print(f"  {pid:10s}  {dt:19s}  {mb:6.1f} MB  [{tag:13s}]  {titulo}")


def mostrar_estado(root):
    clt = os.path.join(root, "Library/Developer/CommandLineTools")
    print(f"Raíz macOS: {root}")
    if not os.path.isdir(clt):
        print("Estado CLT: NO INSTALADAS")
        return 1
    sdks_dir = os.path.join(clt, "SDKs")
    sdks = sorted(os.listdir(sdks_dir)) if os.path.isdir(sdks_dir) else []
    bin_dir = os.path.join(clt, "usr/bin")
    bins = sorted(os.listdir(bin_dir)) if os.path.isdir(bin_dir) else []
    print(f"Estado CLT: INSTALADAS en {clt}")
    print(f"Binarios en usr/bin: {len(bins)}")
    print("SDKs:")
    for s in sdks:
        p = os.path.join(sdks_dir, s)
        if os.path.islink(p):
            print(f"  {s} -> {os.readlink(p)}")
        else:
            print(f"  {s}")
    claves = ["clang", "clang++", "ld", "git", "python3", "make", "swift", "otool", "nm", "lipo", "lldb"]
    presentes = [k for k in claves if os.path.exists(os.path.join(bin_dir, k))]
    ausentes = [k for k in claves if k not in presentes]
    print("Herramientas clave presentes:", ", ".join(presentes) or "(ninguna)")
    if ausentes:
        print("Herramientas clave ausentes :", ", ".join(ausentes))
    return 0


def extraer_xar_bytes(xar_mod, pkg_path, target_name):
    with open(pkg_path, "rb") as f:
        t, heap = xar_mod.toc(f)
        for name, e in xar_mod.files(t.find("toc")):
            if name != target_name:
                continue
            d = e.find("data")
            if d is None:
                continue
            off = int(d.findtext("offset"))
            length = int(d.findtext("length"))
            enc = d.find("encoding").get("style")
            f.seek(heap + off)
            raw = f.read(length)
            if "gzip" in enc or "zlib" in enc:
                return zlib.decompress(raw)
            if "bzip2" in enc:
                return bz2.decompress(raw)
            return raw
    return None


def extraer_pkg(xar_mod, yaa_mod, pkg_path, root, tmpdir):
    pi_bytes = extraer_xar_bytes(xar_mod, pkg_path, "PackageInfo")
    install_loc = "/"
    if pi_bytes:
        try:
            pi = ET.fromstring(pi_bytes)
            loc = pi.attrib.get("install-location", "/")
            if loc:
                install_loc = loc
        except Exception:
            pass
    payload_path = os.path.join(tmpdir, "Payload")
    if os.path.exists(payload_path):
        os.remove(payload_path)
    with open(pkg_path, "rb") as f:
        t, _ = xar_mod.toc(f)
        names = [n for n, _ in xar_mod.files(t.find("toc"))]
    if "Payload" not in names:
        print(f"  (sin Payload en {os.path.basename(pkg_path)}, omitido)", flush=True)
        return
    subprocess.run(
        [sys.executable, os.path.join(os.path.dirname(os.path.abspath(__file__)), "xar.py"), "saca", pkg_path, "Payload", payload_path],
        check=True,
    )
    dest_dir = os.path.normpath(os.path.join(root, install_loc.lstrip("/")))
    os.makedirs(dest_dir, exist_ok=True)
    with open(payload_path, "rb") as pf:
        magic = pf.read(4)
        pf.seek(0)
        proc = subprocess.Popen(
            ["cpio", "-i", "-d", "-m", "-u", "--no-absolute-filenames"],
            cwd=dest_dir,
            stdin=subprocess.PIPE,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
        )
        assert proc.stdin is not None
        try:
            if magic == b"pbzx":
                for chunk in yaa_mod.pbzx_chunks(pf):
                    proc.stdin.write(chunk)
            elif magic[:2] == b"\x1f\x8b":
                with gzip.GzipFile(fileobj=pf) as gz:
                    while True:
                        b = gz.read(1 << 20)
                        if not b:
                            break
                        proc.stdin.write(b)
            else:
                while True:
                    b = pf.read(1 << 20)
                    if not b:
                        break
                    proc.stdin.write(b)
        finally:
            proc.stdin.close()
        err = proc.stderr.read().decode("utf-8", errors="replace") if proc.stderr else ""
        rc = proc.wait()
        if rc != 0:
            raise SystemExit(f"cpio falló (rc={rc}) extrayendo {pkg_path}: {err[:400]}")
    os.remove(payload_path)
    print(f"  extraído en {dest_dir}", flush=True)


def asegurar_enlaces_sdk(root):
    sdks_dir = os.path.join(root, "Library/Developer/CommandLineTools/SDKs")
    if not os.path.isdir(sdks_dir):
        return
    cands = sorted(
        d for d in os.listdir(sdks_dir)
        if re.fullmatch(r"MacOSX\d+\.\d+\.sdk", d) and os.path.isdir(os.path.join(sdks_dir, d))
    )
    if not cands:
        return
    latest = cands[-1]
    major = latest.split(".")[0] + ".sdk"
    for link_name in ("MacOSX.sdk", major):
        if link_name == latest:
            continue
        lp = os.path.join(sdks_dir, link_name)
        if os.path.lexists(lp):
            os.unlink(lp)
        os.symlink(latest, lp)
    print(f"  SDK principal enlazado: MacOSX.sdk -> {latest}", flush=True)


def main():
    p = argparse.ArgumentParser(
        description="Instala, lista, inspecciona o elimina las Apple Command Line Tools en TAHOE_ROOT.",
        formatter_class=argparse.RawDescriptionHelpFormatter,
        epilog=(
            "Ejemplos:\n"
            "  tools/instalar-clt.py --listar\n"
            "  tools/instalar-clt.py /ruta/a/macos26\n"
            "  tools/instalar-clt.py --estado /ruta/a/macos26\n"
            "  tools/instalar-clt.py --guardar-pkg /tmp/clt-cache /ruta/a/macos26\n"
        ),
    )
    p.add_argument("root", nargs="?", help="Raíz de macOS 26 (por omisión $TAHOE_ROOT)")
    p.add_argument("--listar", action="store_true", help="Lista los productos CLT disponibles en Apple y sale")
    p.add_argument("--estado", action="store_true", help="Inspecciona si las CLT están instaladas en TAHOE_ROOT")
    p.add_argument("--producto", help="ID concreto del producto en el catálogo de Apple (p. ej. 140-17812)")
    p.add_argument("--todos-sdks", action="store_true", help="Incluye también el SDK anterior (CLTools_macOSLMOS_SDK.pkg)")
    p.add_argument("--guardar-pkg", metavar="CARPETA", help="Conserva y reutiliza los .pkg descargados en CARPETA")
    p.add_argument("--sin-descargar", metavar="CARPETA", help="Instala sin red desde los .pkg presentes en CARPETA")
    p.add_argument("--forzar", action="store_true", help="Reinstala aunque CommandLineTools ya exista")
    p.add_argument("--desinstalar", action="store_true", help="Elimina Library/Developer/CommandLineTools de TAHOE_ROOT")
    args = p.parse_args()

    if args.listar:
        listar_productos(todos_sdks=args.todos_sdks)
        return 0

    root_arg = args.root or os.environ.get("TAHOE_ROOT")
    if not root_arg:
        p.error("falta TAHOE_ROOT (pásalo como argumento o define $TAHOE_ROOT)")
    root = os.path.abspath(root_arg)
    if not os.path.isdir(os.path.join(root, "System")):
        raise SystemExit(f"Raíz de macOS inválida: {root}")

    if args.estado:
        return mostrar_estado(root)

    clt_dir = os.path.join(root, "Library/Developer/CommandLineTools")
    if args.desinstalar:
        if os.path.isdir(clt_dir):
            shutil.rmtree(clt_dir)
            print(f"Eliminado: {clt_dir}")
        else:
            print(f"No existía: {clt_dir}")
        return 0

    clang_path = os.path.join(clt_dir, "usr/bin/clang")
    if os.path.exists(clang_path) and not args.forzar:
        print(f"Command Line Tools ya instaladas en {clt_dir} (usa --forzar para reinstalar)")
        asegurar_enlaces_sdk(root)
        return 0

    if not shutil.which("cpio"):
        raise SystemExit("falta `cpio` en Linux para extraer los Payload de Apple")

    tools_dir = os.path.dirname(os.path.abspath(__file__))
    xar_mod = cargar_modulo("xar", os.path.join(tools_dir, "xar.py"))
    yaa_mod = cargar_modulo("yaa", os.path.join(tools_dir, "yaa.py"))

    with tempfile.TemporaryDirectory(prefix="tahoe-clt-") as tmpdir:
        if args.sin_descargar:
            src_dir = os.path.abspath(args.sin_descargar)
            pkgs_local = sorted(
                os.path.join(src_dir, f)
                for f in os.listdir(src_dir)
                if f.endswith(".pkg") and "Remove_" not in f
            )
            if not pkgs_local:
                raise SystemExit(f"No hay archivos .pkg en {src_dir}")
            for pkg_path in pkgs_local:
                print(f"Extrayendo local {os.path.basename(pkg_path)}...", flush=True)
                extraer_pkg(xar_mod, yaa_mod, pkg_path, root, tmpdir)
        else:
            hits = obtener_catalogo()
            if not hits:
                raise SystemExit("No se encontró ningún producto Command Line Tools en el catálogo de Apple")
            if args.producto:
                sel = [h for h in hits if h[1] == args.producto]
                if not sel:
                    raise SystemExit(f"Producto {args.producto} no encontrado en el catálogo")
                dt, pid, prod = sel[-1]
            else:
                dt, pid, prod = hits[-1]
            pkgs = filtrar_paquetes(prod, todos_sdks=args.todos_sdks)
            total_mb = sum(s for _, _, s in pkgs) / (1024 * 1024)
            titulo = leer_titulo_dist(prod)
            print(f"Producto seleccionado: {pid} ({dt}) {titulo} — {len(pkgs)} paquetes ({total_mb:.1f} MB)", flush=True)
            cache_dir = os.path.abspath(args.guardar_pkg) if args.guardar_pkg else tmpdir
            os.makedirs(cache_dir, exist_ok=True)
            for fname, url, size in pkgs:
                dst = os.path.join(cache_dir, fname)
                if os.path.isfile(dst) and size > 0 and os.path.getsize(dst) == size:
                    print(f"Reutilizando {fname} ({size / (1024 * 1024):.1f} MB)...", flush=True)
                else:
                    print(f"Descargando {fname} ({size / (1024 * 1024):.1f} MB)...", flush=True)
                    subprocess.run(
                        ["curl", "-fL", "--retry", "5", "--retry-all-errors", "-sS", "-o", dst, url],
                        check=True,
                    )
                extraer_pkg(xar_mod, yaa_mod, dst, root, tmpdir)
                if not args.guardar_pkg:
                    os.remove(dst)

    asegurar_enlaces_sdk(root)
    mostrar_estado(root)
    print("CLT_INSTALL_OK", flush=True)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
