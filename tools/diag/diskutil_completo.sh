#!/bin/bash
# diskutil_completo.sh: valida al 100 % la pila de discos (`diskutil`, APFS, `mount`, `df` y `/Volumes/Linux`).
#
# Arranca `launchd` PID 1 con `tools/macos-shell.sh --launchd` y comprueba en una sola sesión:
#   1. `diskutil list` — lista `disk0`, `disk1`, `disk1s1` y `disk2`/`disk2s1` (más `disk1s2`/`disk1s3` en macOS completo).
#   2. `diskutil apfs list` — verifica el contenedor APFS y que ningún volumen presente `0 B` consumidos.
#   3. `diskutil info /` y `diskutil info /Volumes/Linux` (más `Data` y `Preboot` si existen).
#   4. `diskutil listFilesystems` — responde limpio con código 0.
#   5. `mount` y `df -h` — muestran `/dev/disk1s1` en `/` y `/dev/disk2s1` (`virtiofs`) en `/Volumes/Linux`.
#
# Uso:
#   TAHOE_ROOT=/ruta/a/macos tools/diag/diskutil_completo.sh
#
# Variables opcionales:
#   TAHOE_ROOT       raíz de macOS (Recovery o macOS 26 completo).
#   TAHOE_BOOT_WAIT  segundos de espera tras arrancar launchd (por omisión 18).
#   DISKUTIL_PLAZO   tiempo máximo por orden `diskutil` en segundos (por omisión 45).
#   DEPURAR          si vale 1, pasa `--depurar` a `macos-shell.sh`.
#   TAHOE_DIAG_DIR   carpeta de salida (por omisión `~/.cache/tahoe-diag`).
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
OUT="$D/diskutil_completo.out"

ROOT="${TAHOE_ROOT:-$HOME/macos26/base/macOS Base System}"
WAIT="${TAHOE_BOOT_WAIT:-18}"
PLAZO="${DISKUTIL_PLAZO:-45}"

if [ ! -d "$ROOT/System" ]; then
	echo "diskutil_completo.sh: raíz de macOS inválida: $ROOT" >&2
	exit 1
fi

ES_COMPLETO=0
if [ -d "$ROOT/System/Volumes/Data/private" ] && [ -d "$ROOT/System/Volumes/Preboot/Cryptexes" ]; then
	ES_COMPLETO=1
fi

SCRIPT='
w=0
while ! perl -e "alarm 8; exec @ARGV" launchctl print system >/dev/null 2>&1 && [ $w -lt 45 ]; do
	sleep 2; w=$((w+2))
done
run_to() {
	local tag="$1"; shift
	echo "@@BEGIN $tag"
	( "$@" > "/tmp/.du.$tag.out" 2>&1; echo "@@RC $tag $?" >> "/tmp/.du.$tag.out" ) &
	local p=$! i=0
	while [ $i -lt '"$PLAZO"' ] && ! grep -q "^@@RC $tag " "/tmp/.du.$tag.out" 2>/dev/null; do
		sleep 1; i=$((i+1))
	done
	if ! grep -q "^@@RC $tag " "/tmp/.du.$tag.out" 2>/dev/null; then
		kill -9 $p 2>/dev/null || true
		echo "@@RC $tag TIMEOUT" >> "/tmp/.du.$tag.out"
	fi
	cat "/tmp/.du.$tag.out"
	echo "@@END $tag"
}
run_to list diskutil list
run_to apfs diskutil apfs list
run_to info_root diskutil info /
run_to info_linux diskutil info /Volumes/Linux
run_to filesystems diskutil listFilesystems
if [ -d /System/Volumes/Data/private ]; then
	run_to info_data diskutil info /System/Volumes/Data
	run_to info_preboot diskutil info /System/Volumes/Preboot
fi
run_to mount mount
run_to df df -h
'

echo "=== DISKUTIL COMPLETO (completo=$ES_COMPLETO, root=$ROOT) ==="
TAHOE_ROOT="$ROOT" TAHOE_BOOT_WAIT="$WAIT" \
	timeout $(( WAIT + PLAZO * 7 + 60 )) \
	"$REPO/tools/macos-shell.sh" ${DEPURAR:+--depurar} --launchd -c "$SCRIPT" > "$OUT" 2>&1
SHELL_RC=$?
"$DIAG/clean.sh" > /dev/null 2>&1

if [ "$SHELL_RC" -ne 0 ] && ! grep -q '^@@END df$' "$OUT"; then
	echo "[FALLO] macos-shell terminó con rc=$SHELL_RC antes de completar las pruebas."
	tail -n 30 "$OUT"
	exit 1
fi

python3 - "$OUT" "$ES_COMPLETO" <<'PY'
import re, sys

text = open(sys.argv[1], errors="replace").read()
completo = sys.argv[2] == "1"

def sec(tag):
    m = re.search(rf"@@BEGIN {tag}\n(.*?)@@END {tag}", text, re.S)
    if not m:
        return None, None
    body = m.group(1)
    rc_m = re.search(rf"@@RC {tag} (\S+)", body)
    rc = rc_m.group(1) if rc_m else None
    clean = re.sub(rf"@@RC {tag} \S+\n?", "", body)
    return rc, clean

fallos = 0
def check(cond, ok_msg, fail_msg):
    global fallos
    if cond:
        print(f"  [OK] {ok_msg}")
    else:
        print(f"  [FALLO] {fail_msg}")
        fallos += 1

# 1. diskutil list
rc, out = sec("list")
check(rc == "0", "diskutil list -> rc=0", f"diskutil list falló (rc={rc})")
if out:
    req = ["disk0", "disk1", "disk1s1", "disk2", "disk2s1"]
    if completo:
        req += ["disk1s2", "disk1s3"]
    missing = [d for d in req if d not in out]
    check(not missing, f"diskutil list muestra {', '.join(req)}", f"faltan discos en diskutil list: {missing}")

# 2. diskutil apfs list
rc, out = sec("apfs")
check(rc == "0", "diskutil apfs list -> rc=0", f"diskutil apfs list falló (rc={rc})")
if out:
    consumed = re.findall(r"Capacity Consumed:\s+([0-9]+)\s+B", out)
    zeros = [c for c in consumed if int(c) == 0]
    min_vols = 3 if completo else 1
    check(len(consumed) >= min_vols and not zeros,
          f"APFS Capacity Consumed sin ceros ({len(consumed)} volúmenes: {', '.join(consumed)} B)",
          f"APFS Capacity Consumed incompleto o con 0 B: {consumed}")

# 3. diskutil info / y /Volumes/Linux
for tag, label, needle in [
    ("info_root", "diskutil info /", "disk1s1"),
    ("info_linux", "diskutil info /Volumes/Linux", "/Volumes/Linux"),
]:
    rc, out = sec(tag)
    check(rc == "0" and out is not None and needle in out,
          f"{label} -> rc=0 (contiene {needle})",
          f"{label} falló (rc={rc})")

if completo:
    for tag, label, needle in [
        ("info_data", "diskutil info /System/Volumes/Data", "disk1s2"),
        ("info_preboot", "diskutil info /System/Volumes/Preboot", "disk1s3"),
    ]:
        rc, out = sec(tag)
        check(rc == "0" and out is not None and needle in out,
              f"{label} -> rc=0 (contiene {needle})",
              f"{label} falló (rc={rc})")

# 4. diskutil listFilesystems
rc, out = sec("filesystems")
check(rc == "0" and out is not None and "APFS" in out,
      "diskutil listFilesystems -> rc=0 (incluye APFS)",
      f"diskutil listFilesystems falló (rc={rc})")

# 5. mount & df -h
rc_m, out_m = sec("mount")
check(rc_m == "0" and out_m is not None and "/Volumes/Linux" in out_m and "virtiofs" in out_m,
      "mount muestra /dev/disk2s1 en /Volumes/Linux (virtiofs)",
      f"mount no muestra /Volumes/Linux (rc={rc_m})")

rc_d, out_d = sec("df")
check(rc_d == "0" and out_d is not None and "/Volumes/Linux" in out_d,
      "df -h muestra /Volumes/Linux",
      f"df -h no muestra /Volumes/Linux (rc={rc_d})")

print(f"=== RESUMEN DISKUTIL COMPLETO: fallos={fallos} (salida: {sys.argv[1]}) ===")
sys.exit(1 if fallos else 0)
PY
