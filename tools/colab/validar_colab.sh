#!/usr/bin/env bash
# Compila, prueba y valida un lote de la migración en Google Colab.
#
# Uso:
#   tools/colab/validar_colab.sh <lote> [sonda.sh | "comando extra"]
#
# Empaqueta la revisión local exacta (incluidos cambios sin commit), la sube a
# la sesión de Colab, compila tahoe-run, ejecuta las pruebas de nucleo, corre la
# sonda opcional dentro de Recovery y termina con la suite de 24 casos de shell.
#
# Variables de entorno (todas opcionales):
#   REPO           raíz del repositorio (por defecto, dos niveles arriba).
#   SCRATCH        directorio local para el paquete y la salida de Colab.
#   COLAB_SESSION  nombre de la sesión de Colab CLI (por defecto
#                  "validacion-rust-ram").
#   COLAB_WORK     directorio de trabajo en la VM (por defecto
#                  /content/work-migracion).
#   COLAB_ROOT     Recovery extraída en la VM.
#   COLAB_XNU      cabeceras de XNU en la VM.
case "${1:-}" in -h|--help) awk 'NR==1{next} /^#/{sub(/^# ?/,""); print; next} {exit}' "$0"; exit 0 ;; esac
set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
REPO="${REPO:-$(cd -- "$SCRIPT_DIR/../.." && pwd)}"
SCRATCH="${SCRATCH:-$REPO/.colab}"
SESSION="${COLAB_SESSION:-validacion-rust-ram}"
WORK="${COLAB_WORK:-/content/work-migracion}"
ROOT="${COLAB_ROOT:-/content/reextraccion-final-afmfr9lj}"
XNU="${COLAB_XNU:-/content/validacion-g1z68s11/codigo/xnu}"

LABEL="${1:-lote}"
EXTRA_CMD="${2:-}"
if [ -n "$EXTRA_CMD" ] && [ -f "$EXTRA_CMD" ]; then
    EXTRA_CMD="$(cat "$EXTRA_CMD")"
fi

mkdir -p "$SCRATCH"
TARBALL="$SCRATCH/src-migracion.tar.gz"

tar -C "$REPO" -czf "$TARBALL" \
    --exclude='.git' \
    --exclude='.colab' \
    --exclude='*/target' \
    --exclude='target' \
    --exclude='tahoe-run/tahoe-run' \
    --exclude='tahoe-run/sysnames.h' \
    --exclude='tahoe-run/sysnames.rs' \
    --exclude='tahoe-run/bf_pi.h' \
    --exclude='tools/macos/bin' \
    --exclude='tools/macos/obj' \
    tahoe-run tools/probar-shell.py tools/probar-shell-pty.py tools/probar-senales-externas.py tools/probar-sigint-info.py tools/macos-shell.sh tools/shell_survey.sh tools/mem_guard.sh tools/diag tools/macos test/sud test/run_add_arrays test/add_arrays.vulkan1.2.spv

SHA=$(sha256sum "$TARBALL" | awk '{print $1}')
HEAD=$(git -C "$REPO" rev-parse --short HEAD)
DIRTY=$(git -C "$REPO" status --porcelain | wc -l)
echo "PACKAGE: label=$LABEL head=$HEAD dirty=$DIRTY sha256=$SHA size=$(stat -c%s "$TARBALL")"

colab upload -s "$SESSION" "$TARBALL" /content/src-migracion.tar.gz >/dev/null

EXTRA_B64=$(printf '%s' "$EXTRA_CMD" | base64 -w0)

cat > "$SCRATCH/run_remote.py" <<PYEOF
import base64, os, subprocess, sys

extra_cmd = base64.b64decode("${EXTRA_B64}").decode("utf-8")
label = "${LABEL}"

script = r'''
set -euo pipefail
export PATH="\$HOME/.cargo/bin:\$PATH"
WORK=${WORK}
ROOT=${ROOT}
XNU=${XNU}
LOGDIR="\$WORK/logs"
mkdir -p "\$WORK" "\$LOGDIR"

rm -rf "\$WORK/tahoe-run/nucleo/src" "\$WORK/tools" "\$WORK/test"
rm -f "\$WORK/tahoe-run/"*.c "\$WORK/tahoe-run/tahoe.h" "\$WORK/tahoe-run/nucleo.h" "\$WORK/tahoe-run/build.sh" "\$WORK/tahoe-run/sysnames.rs" "\$WORK/tahoe-run/sysnames.h"
tar -xzf /content/src-migracion.tar.gz -C "\$WORK"

echo "=== 1. BUILD tahoe-run ==="
bash "\$WORK/tahoe-run/build.sh" "\$XNU"
sha256sum "\$WORK/tahoe-run/tahoe-run"

echo "=== 2. CARGO TEST nucleo ==="
cargo test --lib --manifest-path "\$WORK/tahoe-run/nucleo/Cargo.toml"

if [ -n "\${EXTRA_CMD:-}" ]; then
    echo "=== 3. SUBSYSTEM TEST IN RECOVERY ==="
    export WORK ROOT
    export RUN="\$WORK/tahoe-run/tahoe-run"
    export DYLD_CACHE="\$ROOT/System/Library/dyld/dyld_shared_cache_x86_64"
    export DYLD="\$ROOT/usr/lib/dyld"
    export GUEST_BASH="\$ROOT/bin/bash"
    export CACHE_DIR="\$WORK/cache"
    mkdir -p "\$CACHE_DIR"
    bash -ceu "\$EXTRA_CMD"
fi

echo "=== 4. SHELL REGRESSION SUITE (24 casos) ==="
OUT="/tmp/regresion-\$\$"
rm -rf "\$OUT"
set +e
python3 "\$WORK/tools/probar-shell.py" --root "\$ROOT" --run "\$WORK/tahoe-run/tahoe-run" --salida "\$OUT"
RC=\$?
set -e
python3 - "\$OUT/resultados.json" <<'EOF2'
import json, sys
res = json.load(open(sys.argv[1]))
ok = sum(1 for r in res if r["aprobado"])
fail = [f"{r['caso']}({r['retorno']})" for r in res if not r["aprobado"]]
print(f"SHELL_SUMMARY: {ok}/{len(res)} aprobados; fallos: {fail}")
EOF2
rm -rf "\$OUT"
echo "VALIDATION_STATUS=OK label=\$LABEL"
'''

env = os.environ.copy()
env["EXTRA_CMD"] = extra_cmd
env["LABEL"] = label
log_path = f"/content/work-migracion/logs/{label}.log"
os.makedirs(os.path.dirname(log_path), exist_ok=True)
p = subprocess.run(["bash", "-lc", script], env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
with open(log_path, "w") as f:
    f.write(p.stdout)
print(p.stdout, flush=True)
if p.returncode != 0:
    print(f"VALIDATION_STATUS=FAIL rc={p.returncode}", flush=True)
    raise SystemExit(p.returncode)
PYEOF

COLAB_TO="${COLAB_TIMEOUT:-180}"
COLAB_EXEC_TO=$(( COLAB_TO > 20 ? COLAB_TO - 20 : COLAB_TO ))
for attempt in 1 2 3 4; do
    OUT_FILE="$SCRATCH/colab_exec_${LABEL}.out"
    rm -f "$OUT_FILE"
    timeout --kill-after=5 "$COLAB_TO" colab exec -s "$SESSION" --timeout "$COLAB_EXEC_TO" -f "$SCRATCH/run_remote.py" > "$OUT_FILE" 2>&1 &
    CPID=$!
    DROPPED=0
    while kill -0 "$CPID" 2>/dev/null; do
        if grep -q "Connection was lost" "$OUT_FILE" 2>/dev/null; then
            kill -9 "$CPID" 2>/dev/null || true
            DROPPED=1
            break
        fi
        sleep 1
    done
    set +e
    wait "$CPID"
    EC=$?
    set -e
    if [ "$DROPPED" -eq 1 ] || grep -q "Connection was lost" "$OUT_FILE" 2>/dev/null; then
        if [ "$attempt" -lt 4 ]; then
            echo "[validar_colab] transient websocket drop on attempt $attempt, retrying..." >&2
            sleep 1
            continue
        fi
    fi
    cat "$OUT_FILE"
    exit "$EC"
done
