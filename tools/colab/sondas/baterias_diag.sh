#!/usr/bin/env bash
# Sonda de baterías de diagnóstico completas en Colab sobre Recovery oficial:
#   - tools/diag/bateria.sh (discos.sh, llaveros.sh, shell_survey.sh, probar-shell.py,
#     probar-shell-pty.py 4 modos, probar-senales-externas.py, memoria.sh WindowServer,
#     shm_fugas.py --verificar-limpio)
#   - tools/diag/arranque.sh 35 (perfil de arranque y detección de bucles de relanzamiento)
set -euo pipefail

echo "--- Limpiar huérfanos previos ---"
python3 "$WORK/tools/diag/shm_fugas.py" --limpiar

echo "--- 3a. Ejecutar tools/diag/bateria.sh (OMITIR_CARGO=1 porque ya pasó en paso 2) ---"
TAHOE_ROOT="$ROOT" \
TAHOE_RUN="$RUN" \
TAHOE_CACHE_DIR="$CACHE_DIR" \
TAHOE_DIAG_DIR="/tmp/colab-diag-$$" \
TAHOE_LOGFILE="/tmp/colab-diag-$$.log" \
REPETICIONES=1 \
MEM_PROG=WindowServer \
MEM_T1=20 \
MEM_T2=40 \
OMITIR_CARGO=1 \
    bash "$WORK/tools/diag/bateria.sh"

echo "--- 3b. Ejecutar tools/diag/arranque.sh 30 (detección de bucles de relanzamiento) ---"
TAHOE_ROOT="$ROOT" \
TAHOE_RUN="$RUN" \
TAHOE_CACHE_DIR="$CACHE_DIR" \
TAHOE_DIAG_DIR="/tmp/colab-diag-$$" \
TAHOE_LOGFILE="/tmp/colab-arranque-$$.log" \
DEPURAR=1 \
    bash "$WORK/tools/diag/arranque.sh" 30

echo "--- 3c. Verificación final de cero fugas en /dev/shm ---"
python3 "$WORK/tools/diag/shm_fugas.py" --verificar-limpio
rm -rf "/tmp/colab-diag-$$" "/tmp/colab-diag-$$.log" "/tmp/colab-arranque-$$.log"
echo "BATERIAS_DIAG_COLAB_OK"
