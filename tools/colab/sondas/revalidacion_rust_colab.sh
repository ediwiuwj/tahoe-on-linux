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
# Limpiar cualquier launchd huérfano previo
for p in $(pgrep -x tahoe-run 2>/dev/null || true); do
    if [ "$(awk '/^NSpid/{print $NF}' /proc/$p/status 2>/dev/null)" = 1 ]; then
        kill -9 "$p" 2>/dev/null || true
    fi
done
sleep 0.5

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

echo "--- 3e. Pruebas del anfitrión Rust (test/sud y test/run_add_arrays) ---"
cargo run --release --locked --manifest-path "$WORK/test/sud/Cargo.toml"
cargo test --locked --manifest-path "$WORK/test/run_add_arrays/Cargo.toml"
cargo run --release --locked --manifest-path "$WORK/test/run_add_arrays/Cargo.toml" -- "$WORK/test/add_arrays.vulkan1.2.spv"
echo "REVALIDACION_RUST_COLAB_OK"
