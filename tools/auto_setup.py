#!/usr/bin/env python3
"""auto_setup.py: asistente automático de extremo a extremo para LiMac (macOS 26 en Linux).

Descarga macrecovery.py (OpenCorePkg), baja la Recovery oficial de Apple macOS 26,
compila tahoe-run (100 % Rust) y hfstar (sin FUSE), convierte BaseSystem.dmg,
detecta automáticamente la partición HFS+ (GPT/APM/directa), extrae y prepara
el volumen Data, guarda ~/.config/limac/config y ejecuta una prueba de humo (`sw_vers`).

Uso:
  python3 tools/auto_setup.py [--destino CARPETA] [--sin-compilar] [--con-clt] [--verificar-deps] [--lang en|es]

Opciones:
  --destino DIR      Carpeta donde extraer macOS 26 (por omisión ~/macos26/recovery)
  --sin-compilar     Omite la compilación de tahoe-run si ya existe
  --con-clt          Instala también Apple Command Line Tools tras extraer (solo macOS completo)
  --verificar-deps   Solo comprueba las dependencias del anfitrión Linux sin descargar nada
  --lang en|es       Idioma de los mensajes (por omisión detectado de $LIMAC_LANG/$LANG)
  -h, --help         Muestra esta ayuda
"""

from __future__ import annotations

import argparse
import os
import platform
import shutil
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

MACRECOVERY_URL = (
    "https://raw.githubusercontent.com/acidanthera/OpenCorePkg/master/Utilities/macrecovery/macrecovery.py"
)
XNU_REPO = "https://github.com/apple-oss-distributions/xnu.git"
HFSFUSE_REPO = "https://github.com/0x09/hfsfuse.git"
HFSFUSE_COMMIT = "eed780cbe0445893de6f4aa8d74461da00756984"
# Apple HFS+ GPT type GUID: 48465300-0000-11AA-AA11-00306543ECAC (mixed-endian)
GPT_HFS_GUID = bytes.fromhex("005346480000aa11aa1100306543ecac")


def detect_lang(explicit: str | None) -> str:
    val = explicit or os.environ.get("LIMAC_LANG") or os.environ.get("LANG") or "en"
    return "es" if val.lower().startswith("es") else "en"


def t(lang: str, en: str, es: str) -> str:
    return es if lang == "es" else en


def log(msg: str) -> None:
    print(msg, flush=True)


def run_step(cmd: list[str], cwd: Path | None = None) -> None:
    log(f"  $ {' '.join(cmd)}")
    proc = subprocess.Popen(
        cmd,
        cwd=str(cwd) if cwd else None,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
    )
    assert proc.stdout is not None
    for line in proc.stdout:
        print(f"    {line}", end="", flush=True)
    rc = proc.wait()
    if rc != 0:
        raise RuntimeError(f"command exited with code {rc}: {' '.join(cmd)}")


def find_hfs_partition(raw_path: Path) -> tuple[int, int]:
    """Detects the HFS+ partition `(byte_offset, byte_length)` in a raw disk image (GPT, APM, or direct HFS+)."""
    size = raw_path.stat().st_size
    with raw_path.open("rb") as f:
        # 1. Direct HFS+ volume without partition table (`H+` or `HX` at offset 1024)
        f.seek(1024)
        sig = f.read(2)
        if sig in (b"H+", b"HX"):
            return (0, size)

        # 2. GPT at LBA 1 (512-byte sectors)
        f.seek(512)
        hdr = f.read(92)
        if len(hdr) >= 92 and hdr[:8] == b"EFI PART":
            part_lba = struct.unpack_from("<Q", hdr, 72)[0]
            num_parts = struct.unpack_from("<I", hdr, 80)[0]
            entry_sz = struct.unpack_from("<I", hdr, 84)[0]
            if 128 <= entry_sz <= 1024 and num_parts <= 1024:
                f.seek(part_lba * 512)
                for _ in range(num_parts):
                    ent = f.read(entry_sz)
                    if len(ent) < 56:
                        break
                    type_guid = ent[:16]
                    if type_guid == GPT_HFS_GUID:
                        first_lba = struct.unpack_from("<Q", ent, 32)[0]
                        last_lba = struct.unpack_from("<Q", ent, 40)[0]
                        if last_lba >= first_lba:
                            return (first_lba * 512, (last_lba - first_lba + 1) * 512)

        # 3. Apple Partition Map (APM) at block 1..64
        f.seek(512)
        for blk in range(1, 64):
            f.seek(blk * 512)
            pm = f.read(512)
            if len(pm) < 84 or pm[:2] != b"PM":
                break
            ptype = pm[48:80].split(b"\x00", 1)[0]
            if ptype in (b"Apple_HFS", b"Apple_HFSX"):
                pstart = struct.unpack_from(">I", pm, 8)[0]
                plen = struct.unpack_from(">I", pm, 12)[0]
                return (pstart * 512, plen * 512)

    raise RuntimeError("Could not locate an Apple HFS+ partition inside raw image")


def extract_slice(src: Path, dst: Path, offset: int, length: int) -> None:
    with src.open("rb") as fin, dst.open("wb") as fout:
        fin.seek(offset)
        left = length
        while left > 0:
            chunk = fin.read(min(8 * 1024 * 1024, left))
            if not chunk:
                raise RuntimeError("Unexpected EOF while extracting HFS+ slice")
            fout.write(chunk)
            left -= len(chunk)


def save_limac_config(root: Path, emu: Path, lang: str) -> Path:
    cfg_dir = Path.home() / ".config/limac"
    cfg_dir.mkdir(parents=True, exist_ok=True)
    cfg_file = cfg_dir / "config"
    cfg_file.write_text(
        f"# LiMac saved configuration\nroot={root}\nrun={emu}\nlang={lang}\n",
        encoding="utf-8",
    )
    return cfg_file


def check_deps(lang: str, need_build: bool) -> list[str]:
    missing: list[str] = []
    if platform.machine() != "x86_64":
        missing.append(f"arch=x86_64 (actual: {platform.machine()})")
    required = ["curl", "python3", "git", "make"]
    if need_build:
        required.extend(["cargo", "clang"])
    for bin_name in required:
        if shutil.which(bin_name) is None:
            missing.append(bin_name)
    # Check libarchive header for building hfstar if hfstar is not already installed
    if shutil.which("hfstar") is None:
        has_cc = shutil.which("cc") or shutil.which("gcc") or shutil.which("clang")
        if not has_cc:
            missing.append("cc/gcc (for hfstar)")
        if not (Path("/usr/include/archive.h").exists() or Path("/usr/local/include/archive.h").exists()):
            missing.append("libarchive-dev / libarchive (archive.h)")
    return missing


def ensure_hfstar(work_dir: Path, lang: str) -> Path:
    existing = shutil.which("hfstar")
    if existing:
        log(f"  [OK] hfstar: {existing}")
        return Path(existing)
    cache_bin = Path.home() / ".cache/limac/bin/hfstar"
    if cache_bin.is_file() and os.access(cache_bin, os.X_OK):
        log(f"  [OK] hfstar: {cache_bin}")
        return cache_bin

    log(t(lang, "Building hfstar from 0x09/hfsfuse (no FUSE required)...", "Compilando hfstar desde 0x09/hfsfuse (sin FUSE)..."))
    src_dir = work_dir / "hfsfuse"
    run_step(["git", "clone", "--depth", "1", HFSFUSE_REPO, str(src_dir)])
    run_step(["git", "-C", str(src_dir), "fetch", "--depth", "1", "origin", HFSFUSE_COMMIT])
    run_step(["git", "-C", str(src_dir), "checkout", HFSFUSE_COMMIT])
    run_step(["make", "-C", str(src_dir), f"-j{os.cpu_count() or 2}", "hfstar"])
    cache_bin.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(src_dir / "hfstar", cache_bin)
    cache_bin.chmod(0o755)
    return cache_bin


def ensure_emulator(repo: Path, work_dir: Path, lang: str, skip_build: bool) -> Path:
    emu = repo / "tahoe-run/tahoe-run"
    if emu.is_file() and os.access(emu, os.X_OK):
        log(f"  [OK] tahoe-run: {emu}")
        return emu
    if skip_build:
        raise RuntimeError(t(lang, f"tahoe-run not found at {emu}", f"No se encontró tahoe-run en {emu}"))

    log(t(lang, "Fetching sparse XNU syscall tables (2 files) & compiling tahoe-run...", "Descargando las 2 tablas de syscalls de XNU y compilando tahoe-run..."))
    xnu_dir = work_dir / "xnu"
    run_step(["git", "clone", "--depth", "1", "--no-checkout", "--filter=blob:none", XNU_REPO, str(xnu_dir)])
    run_step(["git", "-C", str(xnu_dir), "sparse-checkout", "set", "/bsd/kern/syscalls.master", "/osfmk/kern/syscall_sw.c"])
    run_step(["git", "-C", str(xnu_dir), "checkout"])
    run_step(["bash", str(repo / "tahoe-run/build.sh"), str(xnu_dir)], cwd=repo)
    return emu


def main() -> int:
    parser = argparse.ArgumentParser(
        prog="auto_setup.py",
        description="Asistente automático completo para compilar tahoe-run, descargar Recovery macOS 26 y dejar LiMac listo.",
    )
    parser.add_argument(
        "--destino",
        default=str(Path.home() / "macos26/recovery"),
        help="Carpeta donde extraer la raíz de macOS 26 (por omisión ~/macos26/recovery)",
    )
    parser.add_argument(
        "--sin-compilar",
        action="store_true",
        help="No compila tahoe-run (requiere que ya exista tahoe-run/tahoe-run)",
    )
    parser.add_argument(
        "--con-clt",
        action="store_true",
        help="Instala además Apple Command Line Tools al finalizar",
    )
    parser.add_argument(
        "--verificar-deps",
        action="store_true",
        help="Solo comprueba las dependencias del sistema sin descargar ni compilar",
    )
    parser.add_argument(
        "--lang",
        choices=["en", "es"],
        default=None,
        help="Idioma de salida (en/es)",
    )
    args = parser.parse_args()
    lang = detect_lang(args.lang)
    repo = Path(__file__).resolve().parent.parent
    dest = Path(args.destino).expanduser().resolve()

    log(f"=== {t(lang, 'LiMac Automatic Full Setup', 'Instalación automática completa de LiMac')} ===")
    log(f"  {t(lang, 'Repository', 'Repositorio')}: {repo}")
    log(f"  {t(lang, 'Destination', 'Destino')}    : {dest}")

    # 1. Check dependencies
    need_build = not (args.sin_compilar or (repo / "tahoe-run/tahoe-run").is_file())
    missing = check_deps(lang, need_build)
    if missing:
        log(f"[FALLO] {t(lang, 'Missing host dependencies', 'Faltan dependencias en Linux')}: {', '.join(missing)}")
        log(t(
            lang,
            "Install them first, e.g.:\n  Arch/Omarchy: sudo pacman -S clang rustup git curl make libarchive zlib cpio\n  Ubuntu/Debian: sudo apt install clang git curl make libarchive-dev zlib1g-dev cpio",
            "Instálalas primero, por ejemplo:\n  Arch/Omarchy: sudo pacman -S clang rustup git curl make libarchive zlib cpio\n  Ubuntu/Debian: sudo apt install clang git curl make libarchive-dev zlib1g-dev cpio",
        ))
        return 1
    log(f"  [OK] {t(lang, 'All host dependencies present', 'Todas las dependencias de Linux están listas')}")
    if args.verificar_deps:
        return 0

    with tempfile.TemporaryDirectory(prefix="limac-setup-") as tmp:
        work = Path(tmp)

        # 2. Build tahoe-run
        log(f"\n--- {t(lang, 'Step 1/5: Emulator (tahoe-run)', 'Paso 1/5: Emulador (tahoe-run)')} ---")
        emu = ensure_emulator(repo, work, lang, args.sin_compilar)

        # 3. Download macOS 26 Recovery via OpenCorePkg macrecovery.py
        if (dest / "usr/lib/dyld").is_file():
            log(f"\n--- {t(lang, 'Steps 2–4: Skipped (macOS already extracted)', 'Pasos 2–4: Omitidos (macOS ya extraído)')} ---")
            log(f"  [OK] {dest}")
        else:
            log(f"\n--- {t(lang, 'Step 2/5: Download macrecovery.py & Apple macOS 26 Recovery', 'Paso 2/5: Descargar macrecovery.py y Recovery oficial macOS 26')} ---")
            macrec = work / "macrecovery.py"
            img_dir = work / "imagen"
            img_dir.mkdir(parents=True, exist_ok=True)
            run_step(["curl", "-fL", MACRECOVERY_URL, "-o", str(macrec)])
            run_step([
                sys.executable, "-I", str(macrec),
                "-b", "Mac-27AD2F918AE68F61",
                "-m", "00000000000000000",
                "-os", "latest",
                "-o", str(img_dir),
                "-n", "BaseSystem",
                "download",
            ])

            # 4. Build/locate hfstar & convert BaseSystem.dmg -> raw -> HFS+ -> Recovery.tar
            log(f"\n--- {t(lang, 'Step 3/5: Convert BaseSystem.dmg & extract HFS+ partition', 'Paso 3/5: Convertir BaseSystem.dmg y extraer partición HFS+')} ---")
            hfstar = ensure_hfstar(work, lang)
            dmg_path = img_dir / "BaseSystem.dmg"
            raw_path = img_dir / "disco.raw"
            hfs_path = img_dir / "hfs.raw"
            tar_path = img_dir / "Recovery.tar"

            run_step([sys.executable, "-I", str(repo / "tools/dmg2raw.py"), str(dmg_path), str(raw_path)])
            dmg_path.unlink(missing_ok=True)

            off, length = find_hfs_partition(raw_path)
            log(f"  [OK] HFS+ partition detected: offset={off} bytes, size={length // (1024 * 1024)} MiB")
            extract_slice(raw_path, hfs_path, off, length)
            raw_path.unlink(missing_ok=True)

            run_step([str(hfstar), "--force", str(hfs_path), str(tar_path)])
            hfs_path.unlink(missing_ok=True)

            # 5. Extract tar & prepare Data volume
            log(f"\n--- {t(lang, 'Step 4/5: Extract macOS root & prepare Data volume', 'Paso 4/5: Extraer raíz de macOS y preparar volumen Data')} ---")
            dest.mkdir(parents=True, exist_ok=True)
            run_step([
                sys.executable, "-I", str(repo / "tools/extraer-hfs-tar.py"),
                "--preparar-recovery", str(tar_path), str(dest),
            ])
            tar_path.unlink(missing_ok=True)

        # Optional Apple CLT
        if args.con_clt:
            log(f"\n--- {t(lang, 'Optional: Installing Apple Command Line Tools', 'Opcional: Instalando Apple Command Line Tools')} ---")
            run_step([sys.executable, "-u", str(repo / "tools/instalar-clt.py"), str(dest)])

        # Save ~/.config/limac/config & smoke test
        log(f"\n--- {t(lang, 'Step 5/5: Save config & run smoke test (sw_vers)', 'Paso 5/5: Guardar configuración y prueba rápida (sw_vers)')} ---")
        cfg = save_limac_config(dest, emu, lang)
        log(f"  [OK] {t(lang, 'Saved configuration', 'Configuración guardada')}: {cfg}")

        env_vars = os.environ.copy()
        env_vars["TAHOE_ROOT"] = str(dest)
        env_vars["LIMAC_ROOT"] = str(dest)
        env_vars["TAHOE_RUN"] = str(emu)
        proc = subprocess.run(
            ["bash", str(repo / "tools/macos-shell.sh"), "-c", "sw_vers && id"],
            env=env_vars,
            text=True,
            capture_output=True,
        )
        if proc.stdout:
            for l in proc.stdout.splitlines():
                log(f"    {l}")
        if proc.returncode == 0:
            log(f"\n[OK] {t(lang, 'LiMac setup complete! You can now open the macOS 26 shell.', '¡Instalación de LiMac completada! Ya puedes abrir la shell de macOS 26.')}")
            return 0
        if proc.stderr:
            log(proc.stderr.strip())
        log(f"[WARN] {t(lang, 'Setup finished, but smoke test returned non-zero', 'Instalación terminada, pero la prueba rápida devolvió error')} (rc={proc.returncode})")
        return proc.returncode


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except Exception as exc:
        log(f"[FALLO] {exc}")
        raise SystemExit(1)
