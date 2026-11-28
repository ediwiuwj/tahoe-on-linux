#!/usr/bin/env python3
"""Inspección, vigilancia y limpieza segura de memoria RSS/PSS y `/dev/shm/tahoe*`.

Detecta archivos huérfanos en `/dev/shm` que ya no pertenecen a ningún proceso
`tahoe-run` activo (sin tocar sesiones vivas ni banderas de diagnóstico como
`tahoe-tsc-hz` o `tahoe-mach-trace`), mide PSS real y VmRSS por proceso, y
permite vigilar crecimiento de memoria durante una ventana de tiempo.
"""

import argparse
import collections
import glob
import os
import re
import sys
import time

RE_PORTS = re.compile(r"^tahoe-ports-([0-9a-f]+)$")
RE_DOT = re.compile(r"^tahoe\.([0-9a-f]+)\.")
RE_ME = re.compile(r"^tahoe-me-([0-9a-f]+)-[0-9]+$")
RE_SIMPLE = re.compile(r"^tahoe-(?:fb|fbcursor|surfaces|hid|input)-([0-9a-f]+)$")
RE_SURF = re.compile(r"^tahoe-surf-[0-9]+-([0-9a-f]+)$")
RE_MAP_TAG = re.compile(r"/dev/shm/tahoe-ports-([0-9a-f]+)")


def extraer_tag(nombre: str) -> str | None:
    for rx in (RE_PORTS, RE_DOT, RE_ME, RE_SIMPLE, RE_SURF):
        m = rx.match(nombre)
        if m:
            return m.group(1)
    return None


def listar_procesos() -> tuple[list[dict], set[str]]:
    procs = []
    tags_vivos: set[str] = set()
    for pdir in glob.glob("/proc/[0-9]*"):
        try:
            if open(f"{pdir}/comm").read().strip() != "tahoe-run":
                continue
            pid = int(os.path.basename(pdir))
            raw_cmd = open(f"{pdir}/cmdline", "rb").read().split(b"\0")
            guest = (
                os.path.basename(raw_cmd[3].decode(errors="ignore"))
                if len(raw_cmd) > 3 and raw_cmd[3]
                else "tahoe-run"
            )
            rss_kb = 0
            for ln in open(f"{pdir}/status"):
                if ln.startswith("VmRSS:"):
                    rss_kb = int(ln.split()[1])
                    break
            pss_kb = rss_kb
            try:
                for ln in open(f"{pdir}/smaps_rollup"):
                    if ln.startswith("Pss:"):
                        pss_kb = int(ln.split()[1])
                        break
            except OSError:
                pass
            # Revisar mapas en los hilos (en launchd el hilo principal puede ser zombi).
            for mp in glob.glob(f"{pdir}/task/*/maps")[:4]:
                try:
                    txt = open(mp).read()
                    for m in RE_MAP_TAG.finditer(txt):
                        tags_vivos.add(m.group(1))
                    if tags_vivos:
                        break
                except OSError:
                    pass
            procs.append({"pid": pid, "guest": guest, "rss_kb": rss_kb, "pss_kb": pss_kb})
        except OSError:
            pass
    procs.sort(key=lambda r: r["pss_kb"], reverse=True)
    return procs, tags_vivos


def clasificar_shm(tags_vivos: set[str]) -> tuple[list[tuple[str, int, int, str]], list[tuple[str, int, int, str]]]:
    activos = []
    huerfanos = []
    for ruta in sorted(glob.glob("/dev/shm/tahoe*")):
        bn = os.path.basename(ruta)
        tag = extraer_tag(bn)
        if tag is None:
            continue
        try:
            st = os.lstat(ruta)
        except OSError:
            continue
        item = (ruta, st.st_size, st.st_blocks * 512, tag)
        if tag in tags_vivos:
            activos.append(item)
        else:
            huerfanos.append(item)
    return activos, huerfanos


def resumir_shm(items: list[tuple[str, int, int, str]]) -> tuple[int, float, float]:
    aparente = sum(x[1] for x in items) / (1024 * 1024)
    real = sum(x[2] for x in items) / (1024 * 1024)
    return len(items), aparente, real


def imprimir_estado(top: int) -> tuple[int, int]:
    procs, tags = listar_procesos()
    activos, huerfanos = clasificar_shm(tags)
    tot_pss = sum(p["pss_kb"] for p in procs) / 1024
    tot_rss = sum(p["rss_kb"] for p in procs) / 1024
    na, aa, ra = resumir_shm(activos)
    nh, ah, rh = resumir_shm(huerfanos)
    print(f"Procesos tahoe-run: {len(procs)}  PSS_total={tot_pss:.1f} MB  VmRSS_suma={tot_rss:.1f} MB  sesiones_activas={len(tags)}")
    for p in procs[:top]:
        print(f"  PSS {p['pss_kb']/1024:6.1f} MB | RSS {p['rss_kb']/1024:6.1f} MB | pid={p['pid']:<7} {p['guest']}")
    print(f"/dev/shm activos:   {na:4d} archivos | real={ra:7.1f} MB | aparente={aa:8.1f} MB")
    print(f"/dev/shm huérfanos: {nh:4d} archivos | real={rh:7.1f} MB | aparente={ah:8.1f} MB")
    if huerfanos:
        por_tag = collections.Counter(x[3] for x in huerfanos)
        muestra = ", ".join(f"{t}({c})" for t, c in por_tag.most_common(6))
        print(f"  etiquetas huérfanas: {muestra}")
    return len(procs), nh


def limpiar_huerfanos() -> int:
    _, tags = listar_procesos()
    _, huerfanos = clasificar_shm(tags)
    borrados = 0
    bytes_reales = 0
    for ruta, _, real_b, _ in huerfanos:
        try:
            os.unlink(ruta)
            borrados += 1
            bytes_reales += real_b
        except OSError:
            pass
    print(f"Limpieza /dev/shm: eliminados {borrados} archivos huérfanos ({bytes_reales/(1024*1024):.1f} MB reales liberados); sesiones vivas intactas={len(tags)}")
    return borrados


def vigilar(segundos: int, intervalo: int, umbral_mb: float) -> int:
    muestras = []
    inicio = time.monotonic()
    while True:
        ahora = time.monotonic() - inicio
        procs, tags = listar_procesos()
        activos, huerfanos = clasificar_shm(tags)
        tot_pss = sum(p["pss_kb"] for p in procs) / 1024
        na, _, ra = resumir_shm(activos)
        nh, _, rh = resumir_shm(huerfanos)
        por_pid = {p["pid"]: (p["pss_kb"] / 1024, p["guest"]) for p in procs}
        muestras.append((ahora, len(procs), tot_pss, na, ra, nh, rh, por_pid))
        print(
            f"[t={ahora:5.1f}s] procs={len(procs):3d} PSS={tot_pss:7.1f} MB "
            f"shm_act={na:3d}({ra:5.1f}MB) shm_huerf={nh:3d}({rh:5.1f}MB)",
            flush=True,
        )
        if ahora >= segundos:
            break
        time.sleep(min(intervalo, max(0.5, segundos - ahora)))
    if len(muestras) >= 2:
        p0, p1 = muestras[0][2], muestras[-1][2]
        r0, r1 = muestras[0][4], muestras[-1][4]
        d_pss = p1 - p0
        d_shm = r1 - r0
        print(f"Resumen vigilancia: ΔPSS={d_pss:+.1f} MB  Δshm_activo={d_shm:+.1f} MB  huérfanos_final={muestras[-1][5]}")
        crec = []
        m0, m1 = muestras[0][7], muestras[-1][7]
        for pid, (mb1, g) in m1.items():
            if pid in m0:
                d = mb1 - m0[pid][0]
                if abs(d) >= 1.0:
                    crec.append((d, pid, g, m0[pid][0], mb1))
        crec.sort(reverse=True)
        for d, pid, g, a, b in crec[:5]:
            print(f"  Δ {d:+6.1f} MB  pid={pid:<7} {g} ({a:.1f} -> {b:.1f} MB)")
        if d_pss > umbral_mb or d_shm > umbral_mb:
            print(f"ALERTA: crecimiento superior al umbral ({umbral_mb:.1f} MB)")
            return 1
    return 0


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--top", type=int, default=10, help="Número de procesos a mostrar (por omisión 10)")
    ap.add_argument("--limpiar", action="store_true", help="Borra solo archivos huérfanos de /dev/shm/tahoe*")
    ap.add_argument("--verificar-limpio", action="store_true", help="Falla con código 1 si quedan archivos huérfanos en /dev/shm")
    ap.add_argument("--vigilar", type=int, metavar="SEG", help="Vigila PSS y /dev/shm durante SEG segundos")
    ap.add_argument("--intervalo", type=int, default=10, help="Intervalo entre muestras en --vigilar (por omisión 10 s)")
    ap.add_argument("--umbral-mb", type=float, default=200.0, help="Umbral de crecimiento en MB para alertar en --vigilar")
    args = ap.parse_args()

    if args.limpiar:
        limpiar_huerfanos()
    if args.vigilar:
        return vigilar(args.vigilar, max(1, args.intervalo), args.umbral_mb)
    _, nh = imprimir_estado(args.top)
    if args.verificar_limpio and nh > 0:
        print(f"FALLO: quedaron {nh} archivos huérfanos en /dev/shm", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
