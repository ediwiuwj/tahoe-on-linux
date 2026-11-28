#!/bin/bash
# iokit_linux.sh: valida el puente IOKit propio con Linux (`TahoeLinuxHostBridge`, `AppleSmartBattery`,
# `disk2`/`disk2s1`) y el acceso unificado a la raíz de Linux en `/Volumes/Linux` (`ro`, `rw` y `off`).
#
# Pruebas ejecutadas (sin necesidad de arrancar `launchd`, rápido en <15 s):
#   1. `ioreg -r -c TahoeLinuxHostBridge` — verifica kernel, distro, hostname, CPUs, RAM, modo y bloques Linux.
#   2. `ioreg -r -c AppleSmartBattery` — verifica propiedades de batería y `TahoePowerSource`.
#   3. `ioreg -r -c IOMedia` — verifica `disk0`, `disk1`, `disk2` y `disk2s1`.
#   4. Modo por omisión (`ro`): `ls /Volumes` incluye `Linux`, lectura de `/Volumes/Linux/etc/os-release`,
#      `cd /Volumes/Linux/etc && pwd` devuelve `/Volumes/Linux/etc`, y escritura directa o relativa falla con EROFS.
#   5. Modo `--linux-rw`: crear, leer y borrar un archivo temporal en `/Volumes/Linux/tmp/` funciona y se refleja en Linux.
#   6. Modo `--sin-linux`: `/Volumes/Linux` y `disk2` no aparecen.
#
# Uso:
#   TAHOE_ROOT=/ruta/a/macos tools/diag/iokit_linux.sh
#
# Variables opcionales:
#   TAHOE_ROOT      raíz de macOS (Recovery o macOS 26 completo).
#   TAHOE_DIAG_DIR  carpeta de salida (por omisión `~/.cache/tahoe-diag`).
set -o pipefail
case "${1:-}" in
	-h|--help)
		awk 'NR==1{next} /^#/{sub(/^# ?/,""); print; next} {exit}' "$0"
		exit 0 ;;
esac

DIAG="$(cd "$(dirname "$(readlink -f "$0")")" && pwd)"
REPO="$(cd "$DIAG/../.." && pwd)"
D="${TAHOE_DIAG_DIR:-$HOME/.cache/tahoe-diag}"
mkdir -p "$D"
ROOT="${TAHOE_ROOT:-$HOME/macos26/base/macOS Base System}"

if [ ! -d "$ROOT/System" ]; then
	echo "iokit_linux.sh: raíz de macOS inválida: $ROOT" >&2
	exit 1
fi

FALLOS=0
ok() { echo "  [OK] $1"; }
fail() { echo "  [FALLO] $1"; FALLOS=$((FALLOS + 1)); }

echo "=== IOKIT LINUX + RAÍZ UNIFICADA (/Volumes/Linux) ==="

# 1-4. Modo por omisión (ro)
RO_OUT="$D/iokit_linux_ro.out"
TAHOE_ROOT="$ROOT" "$REPO/tools/macos-shell.sh" -c '
echo "@@BRIDGE"
/usr/sbin/ioreg -r -c TahoeLinuxHostBridge
echo "@@BATTERY"
/usr/sbin/ioreg -r -c AppleSmartBattery
echo "@@DISKS"
/usr/sbin/ioreg -r -c IOMedia | grep -E "BSD Name|Tahoe Linux"
echo "@@VOLS"
/bin/ls -1 /Volumes
echo "@@OSREL"
/bin/cat /Volumes/Linux/etc/os-release
echo "@@PWD"
cd /Volumes/Linux/etc && /bin/pwd
echo "@@RO_ABS"
(echo x > /Volumes/Linux/tmp/.tahoe-ro-abs-$$) 2>&1; echo "rc=$?"
echo "@@RO_REL"
(cd /Volumes/Linux/tmp && echo x > .tahoe-ro-rel-$$) 2>&1; echo "rc=$?"
echo "@@MOUNT"
/sbin/mount | grep "/Volumes/Linux" || true
' > "$RO_OUT" 2>&1

grep -q 'TahoeLinuxHostBridge' "$RO_OUT" && grep -q 'LinuxKernelRelease' "$RO_OUT" && grep -q 'LinuxRootMode.*= "ro"' "$RO_OUT" \
	&& ok "ioreg TahoeLinuxHostBridge activo con datos en vivo de Linux (modo ro)" \
	|| fail "ioreg TahoeLinuxHostBridge incompleto (ver $RO_OUT)"

grep -q 'AppleSmartBattery' "$RO_OUT" && grep -q 'TahoePowerSource' "$RO_OUT" \
	&& ok "ioreg AppleSmartBattery expone fuente de energía Linux" \
	|| fail "ioreg AppleSmartBattery sin TahoePowerSource"

grep -q '"BSD Name" = "disk2"' "$RO_OUT" && grep -q '"BSD Name" = "disk2s1"' "$RO_OUT" \
	&& ok "IOKit expone disco puente disk2 / disk2s1" \
	|| fail "faltan disk2 / disk2s1 en ioreg"

awk '/^@@VOLS/{on=1;next}/^@@/{on=0}on' "$RO_OUT" | grep -qx 'Linux' \
	&& ok "ls /Volumes muestra Linux" \
	|| fail "ls /Volumes no muestra Linux"

grep -q 'PRETTY_NAME=' "$RO_OUT" \
	&& ok "lectura de /Volumes/Linux/etc/os-release funciona" \
	|| fail "no se pudo leer /Volumes/Linux/etc/os-release"

awk '/^@@PWD/{on=1;next}/^@@/{on=0}on' "$RO_OUT" | grep -qx '/Volumes/Linux/etc' \
	&& ok "cd /Volumes/Linux/etc && pwd -> /Volumes/Linux/etc (F_GETPATH)" \
	|| fail "pwd dentro de /Volumes/Linux/etc no devolvió /Volumes/Linux/etc"

awk '/^@@RO_ABS/{on=1;next}/^@@/{on=0}on' "$RO_OUT" | grep -q 'Read-only file system' \
	&& awk '/^@@RO_REL/{on=1;next}/^@@/{on=0}on' "$RO_OUT" | grep -q 'Read-only file system' \
	&& ok "protección ro devuelve EROFS tanto en rutas absolutas como relativas" \
	|| fail "la protección ro no bloqueó con Read-only file system (ver $RO_OUT)"

# 5. Modo --linux-rw
RW_OUT="$D/iokit_linux_rw.out"
RW_TOKEN="tahoe-rw-$$-$(date +%s)"
RW_HOST="/tmp/.$RW_TOKEN"
rm -f "$RW_HOST"
TAHOE_ROOT="$ROOT" "$REPO/tools/macos-shell.sh" --linux-rw -c "
/usr/sbin/ioreg -r -c TahoeLinuxHostBridge | grep LinuxRootMode
printf '%s\n' '$RW_TOKEN' > '/Volumes/Linux$RW_HOST'
/bin/cat '/Volumes/Linux$RW_HOST'
" > "$RW_OUT" 2>&1
if [ -f "$RW_HOST" ] && [ "$(cat "$RW_HOST" 2>/dev/null)" = "$RW_TOKEN" ] && grep -q 'LinuxRootMode.*= "rw"' "$RW_OUT"; then
	ok "modo --linux-rw escribe y lee archivos reales del anfitrión Linux"
else
	fail "modo --linux-rw no reflejó escritura en $RW_HOST (ver $RW_OUT)"
fi
rm -f "$RW_HOST"

# 6. Modo --sin-linux
OFF_OUT="$D/iokit_linux_off.out"
TAHOE_ROOT="$ROOT" "$REPO/tools/macos-shell.sh" --sin-linux -c '
/usr/sbin/ioreg -r -c TahoeLinuxHostBridge | grep LinuxRootMode
test ! -e /Volumes/Linux && echo "SIN_VOL=OK"
test ! -e /dev/disk2 && echo "SIN_DISK2=OK"
' > "$OFF_OUT" 2>&1
if grep -q 'LinuxRootMode.*= "off"' "$OFF_OUT" && grep -q 'SIN_VOL=OK' "$OFF_OUT" && grep -q 'SIN_DISK2=OK' "$OFF_OUT"; then
	ok "modo --sin-linux desactiva /Volumes/Linux y disk2 limpiamente"
else
	fail "modo --sin-linux no ocultó /Volumes/Linux o disk2 (ver $OFF_OUT)"
fi

echo "=== RESUMEN IOKIT LINUX: fallos=$FALLOS (salidas en $D/iokit_linux_*.out) ==="
exit $(( FALLOS > 0 ? 1 : 0 ))
