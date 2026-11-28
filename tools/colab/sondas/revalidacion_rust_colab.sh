#!/usr/bin/env bash
# Revalidación integral de la versión 100 % Rust en Google Colab:
#   - Sondas Mach-O (tools/macos/bin/*)
#   - Señales externas (probar-senales-externas.py + probar-sigint-info.py)
#   - PTY y control de trabajos (probar-shell-pty.py, 4 modos)
#   - Shell unida a launchd real (tools/macos-shell.sh --launchd --depurar)
#   - Inventario completo de 79 órdenes bajo launchd (tools/shell_survey.sh)
#   - Pruebas del anfitrión Rust (test/sud y test/run_add_arrays)
set -euo pipefail

echo "--- 3a. Compilar y ejecutar sondas Mach-O (tools/macos/) ---"
bash "$WORK/tools/macos/build.sh"
TAHOE_ROOT="$ROOT" TAHOE_CACHE_DIR="$CACHE_DIR" "$RUN" "$DYLD_CACHE" "$DYLD" "$WORK/tools/macos/bin/machprobe"
TAHOE_ROOT="$ROOT" TAHOE_CACHE_DIR="$CACHE_DIR" "$RUN" "$DYLD_CACHE" "$DYLD" "$WORK/tools/macos/bin/signalprobe"
TAHOE_ROOT="$ROOT" TAHOE_CACHE_DIR="$CACHE_DIR" "$RUN" "$DYLD_CACHE" "$DYLD" "$WORK/tools/macos/bin/signaljumpprobe"
TAHOE_ROOT="$ROOT" TAHOE_CACHE_DIR="$CACHE_DIR" "$RUN" "$DYLD_CACHE" "$DYLD" "$WORK/tools/macos/bin/spawnprobe"
TAHOE_ROOT="$ROOT" TAHOE_CACHE_DIR="$CACHE_DIR" "$RUN" "$DYLD_CACHE" "$DYLD" "$WORK/tools/macos/bin/decmpfs" "$ROOT/usr/bin/sw_vers" | head -n 5

echo "--- 3b. Señales externas (probar-senales-externas.py y probar-sigint-info.py) ---"
OUT_EXT="/tmp/reval-ext-$$"
OUT_SI="/tmp/reval-sigint-$$"
rm -rf "$OUT_EXT" "$OUT_SI"
python3 "$WORK/tools/probar-senales-externas.py" --root "$ROOT" --run "$RUN" --salida "$OUT_EXT"
python3 "$WORK/tools/probar-sigint-info.py" --root "$ROOT" --run "$RUN" --probe "$WORK/tools/macos/bin/signalprobe" --salida "$OUT_SI"
rm -rf "$OUT_EXT" "$OUT_SI"

echo "--- 3c. PTY y control de trabajos (probar-shell-pty.py, 4 modos) ---"
OUT_PTY="/tmp/reval-pty-$$"
rm -rf "$OUT_PTY"
python3 "$WORK/tools/probar-shell-pty.py" --root "$ROOT" --run "$RUN" --salida "$OUT_PTY/base"
python3 "$WORK/tools/probar-shell-pty.py" --root "$ROOT" --run "$RUN" --salida "$OUT_PTY/ctrlc" --ctrl-c --repeticiones 5
python3 "$WORK/tools/probar-shell-pty.py" --root "$ROOT" --run "$RUN" --salida "$OUT_PTY/fg" --ctrl-c --foreground --repeticiones 3
python3 "$WORK/tools/probar-shell-pty.py" --root "$ROOT" --run "$RUN" --salida "$OUT_PTY/ctrlz" --job-control
rm -rf "$OUT_PTY"

echo "--- 3d. Arranque de launchd real + tools/shell_survey.sh (79 órdenes) ---"
# Limpiar cualquier launchd huérfano previo y residuos de corridas anteriores en /dev/shm
for p in $(pgrep -x tahoe-run 2>/dev/null || true); do
    if [ "$(awk '/^NSpid/{print $NF}' /proc/$p/status 2>/dev/null)" = 1 ]; then
        kill -9 "$p" 2>/dev/null || true
    fi
done
sleep 0.5
python3 "$WORK/tools/diag/shm_fugas.py" --limpiar

SURVEY_OUT="/tmp/reval-survey-$$.txt"
SURVEY_LOG="/tmp/reval-launchd-$$.log"
rm -f "$SURVEY_OUT" "$SURVEY_LOG"

TAHOE_ROOT="$ROOT" \
TAHOE_RUN="$RUN" \
TAHOE_CACHE_DIR="$CACHE_DIR" \
TAHOE_LOGFILE="$SURVEY_LOG" \
TAHOE_BOOT_WAIT=16 \
DEPURAR=1 \
PLAZO=10 \
LISTO=90 \
    bash "$WORK/tools/shell_survey.sh" | tee "$SURVEY_OUT"

echo "--- Resumen de shell_survey.sh con launchd ---"
python3 - "$SURVEY_OUT" <<'PY'
import sys
lines = open(sys.argv[1]).read().splitlines()
ok = nd = err = hang = sig = 0
for ln in lines:
    if ln.startswith("OK "):
        ok += 1
    elif ln.startswith("NO DISP"):
        nd += 1
    elif ln.startswith("ERR "):
        err += 1
    elif ln.startswith("COLGADA"):
        hang += 1
    elif ln.startswith("SEÑAL"):
        sig += 1
total = ok + nd + err + hang + sig
disp = total - nd
print(f"SURVEY_LAUNCHD_SUMMARY: total={total} disponibles={disp} ok={ok} no_disp={nd} err={err} colgadas={hang} senal={sig}")
if total < 79 or ok < 55:
    print("FAIL: inventario con launchd incompleto o por debajo del umbral esperado")
    sys.exit(1)
PY
rm -f "$SURVEY_OUT" "$SURVEY_LOG"

echo "--- 3d-bis. Comandos avanzados bajo launchd (diskutil apfs, security/llaveros, launchctl, hw.product, log show) ---"
SEC3_LOG="/tmp/reval-sec3-$$.log"
rm -f "$SEC3_LOG"
TAHOE_ROOT="$ROOT" \
TAHOE_RUN="$RUN" \
TAHOE_CACHE_DIR="$CACHE_DIR" \
TAHOE_LOGFILE="$SEC3_LOG" \
TAHOE_BOOT_WAIT=16 \
    bash "$WORK/tools/macos-shell.sh" --launchd --depurar -c '
set -e
w=0; while ! perl -e "alarm 8; exec @ARGV" launchctl print system >/dev/null 2>&1 && [ $w -lt 40 ]; do sleep 2; w=$((w+2)); done

echo "[sysctl hw.product]"
PROD="$(sysctl -n hw.product)"
echo "hw.product=$PROD"
test -n "$PROD"

echo "[launchctl list]"
launchctl list > /tmp/ll.txt
TOTAL=$(( $(wc -l < /tmp/ll.txt) - 1 ))
RUN_N="$(awk "NR>1 && \$1 != \"-\"" /tmp/ll.txt | wc -l | tr -d " ")"
ERR_LIST="$(awk "NR>1 && \$2 != \"0\" {printf \"%s(%s) \", \$3, \$2}" /tmp/ll.txt)"
echo "LAUNCHCTL_SERVICES: total=$TOTAL running=$RUN_N nonzero=[$ERR_LIST]"

echo "[diskutil apfs list]"
APFS_OUT="$(diskutil apfs list)"
echo "$APFS_OUT" | grep -E "APFS Container|Capacity Ceiling|Capacity In Use|Volume disk1s1"
echo "$APFS_OUT" | grep -q "Capacity Ceiling"
echo "$APFS_OUT" | grep -q "Capacity In Use"
echo "$APFS_OUT" | grep -q "Volume disk1s1"

echo "[security llavero de usuario]"
rm -f /tmp/reval.keychain-db /tmp/reval.keychain
security create-keychain -p testpass /tmp/reval.keychain
security unlock-keychain -p testpass /tmp/reval.keychain
security add-generic-password -a user1 -s svc1 -w secret123 /tmp/reval.keychain
GOT="$(security find-generic-password -a user1 -s svc1 -w /tmp/reval.keychain)"
test "$GOT" = "secret123"
rm -f /tmp/reval.keychain

echo "[security llavero del sistema]"
ls -la /Library/Keychains/System.keychain /var/db/SystemKey 2>&1 || true
security dump-keychain /Library/Keychains/System.keychain >/dev/null
set +e
security unlock-keychain -u /Library/Keychains/System.keychain 2>&1
echo "sys_unlock_u_rc=$?"
security add-generic-password -a sysuser -s syssvc -w syspass123 /Library/Keychains/System.keychain 2>&1
ADD_SYS_RC=$?
echo "sys_add_pw_rc=$ADD_SYS_RC"
if [ "$ADD_SYS_RC" = 0 ]; then
    GOT_SYS="$(security find-generic-password -a sysuser -s syssvc -w /Library/Keychains/System.keychain 2>&1)"
    echo "sys_find_pw=$GOT_SYS rc=$?"
fi
set -e

echo "[log show --last 1m]"
time -p log show --last 1m >/dev/null
echo "SEC3_SISTEMA_LAUNCHD_OK"
'
echo "--- [FALTA] restantes en arranque launchd ---"
grep '\[FALTA\]' "$SEC3_LOG" | sed -E 's/<[0-9:]+>/<PID>/g; s/\(.*//g' | sort | uniq -c | sort -rn | head -n 15 || true
rm -f "$SEC3_LOG"

echo "--- 3d-ter. Verificar cero fugas de /dev/shm tras detener launchd ---"
python3 "$WORK/tools/diag/shm_fugas.py" --verificar-limpio

echo "--- 3e. Pruebas del anfitrión Rust (test/sud y test/run_add_arrays) ---"
cargo run --release --locked --manifest-path "$WORK/test/sud/Cargo.toml"
cargo test --locked --manifest-path "$WORK/test/run_add_arrays/Cargo.toml"
cargo run --release --locked --manifest-path "$WORK/test/run_add_arrays/Cargo.toml" -- "$WORK/test/add_arrays.vulkan1.2.spv"
echo "REVALIDACION_RUST_COLAB_OK"
