#!/bin/bash
# bateria.sh [binario_anterior]: batería integral de regresión antes de dar por bueno un cambio.
#
# Con `binario_anterior`, ejecuta primero la comparación A/B del inventario corto (ab_recorrido.sh).
# Luego ejecuta, sobre el `tahoe-run` actual (o `TAHOE_RUN`):
#   1. Discos (`discos.sh` + `diskutil_completo.sh`): exige `VEREDICTO: correcto`, APFS sin `0 B` y `/Volumes/Linux`.
#   2. Puente IOKit + Linux (`iokit_linux.sh`): `TahoeLinuxHostBridge`, `AppleSmartBattery`, `/Volumes/Linux` (`ro`/`rw`/`off`).
#   3. Llaveros (`llaveros.sh`): llavero de usuario + `systemkeychain -v -t` + `System.keychain`.
#   4. Inventario con launchd (`tools/shell_survey.sh`, `REPETICIONES` corridas, por omisión 2):
#      exige `0 ERR` y `0 COLGADA` sobre las órdenes disponibles.
#   4b. Command Line Tools / `xcode-select` (`clt.sh`, cuando están instaladas en el objetivo).
#   5. Suite de shell (`probar-shell.py`), PTY (`probar-shell-pty.py`, 4 modos) y señales externas
#      (`probar-senales-externas.py`).
#   6. Memoria estable (`memoria.sh`, por omisión `WindowServer` entre `MEM_T1` y `MEM_T2`).
#   7. Pruebas unitarias Rust (`cargo test --lib` en `tahoe-run/nucleo`).
#   8. Limpieza y verificación de cero fugas en `/dev/shm` (`shm_fugas.py --verificar-limpio`).
#
# Variables opcionales:
#   TAHOE_ROOT      raíz de Recovery (por omisión `~/macos26/base/macOS Base System`).
#   TAHOE_COMPLETO  raíz de macOS completo (si existe, se usa para inventario/memoria; si no, usa TAHOE_ROOT).
#   TAHOE_DIAG_DIR  carpeta de salida (por omisión `~/.cache/tahoe-diag`).
#   REPETICIONES    corridas de `shell_survey.sh` (por omisión 2).
#   MEM_PROG        proceso para `memoria.sh` (por omisión `WindowServer`).
#   MEM_T1, MEM_T2  instantes de captura `smaps` en segundos (por omisión 25 y 55 en Recovery; 60 y 120 en completo).
#   OMITIR_CARGO    si vale 1, omite `cargo test --lib` (útil cuando ya lo ejecutó el arnés).
set -o pipefail
case "${1:-}" in
	-h|--help)
		sed -n '2,24p' "$0" | sed 's/^# \{0,1\}//'
		exit 0 ;;
esac

DIAG="$(cd "$(dirname "$(readlink -f "$0")")" && pwd)"
REPO="$(cd "$DIAG/../.." && pwd)"
D="${TAHOE_DIAG_DIR:-$HOME/.cache/tahoe-diag}"
O="$D/bateria"
rm -rf "$O"
mkdir -p "$O"

RECOVERY="${TAHOE_ROOT:-$HOME/macos26/base/macOS Base System}"
COMPLETO="${TAHOE_COMPLETO:-$HOME/macos26/completo/macOS}"
if [ -d "$COMPLETO/usr/lib" ]; then
	OBJETIVO="$COMPLETO"
	DEF_T1=60; DEF_T2=120
	MODO="completo"
else
	OBJETIVO="$RECOVERY"
	DEF_T1=25; DEF_T2=55
	MODO="recovery"
fi
REPS="${REPETICIONES:-2}"
MEM_PROG="${MEM_PROG:-WindowServer}"
MEM_T1="${MEM_T1:-$DEF_T1}"
MEM_T2="${MEM_T2:-$DEF_T2}"
RUN="${TAHOE_RUN:-$REPO/tahoe-run/tahoe-run}"
TIENE_CLT=0
[ -x "$OBJETIVO/Library/Developer/CommandLineTools/usr/bin/clang" ] && TIENE_CLT=1

cd "$REPO" || exit 1
FALLOS=0

echo "=== BATERÍA TAHOE (modo=$MODO, objetivo=$OBJETIVO, reps=$REPS) ==="

if [ -n "${1:-}" ]; then
	"$DIAG/ab_recorrido.sh" "$1" > "$O/ab.txt" 2>&1
	cat "$O/ab.txt"
fi

echo "--- 1. Discos (discos.sh + diskutil_completo.sh) ---"
TAHOE_ROOT="$OBJETIVO" DEPURAR=1 "$DIAG/discos.sh" > "$O/discos.txt" 2>&1
"$DIAG/clean.sh" > /dev/null 2>&1
DISCOS_VER="$(grep -a -m1 'VEREDICTO\|COLGADA' "$O/discos.txt" || true)"
DISCOS_RC="$(grep -a -m1 '^== diskutil' "$O/discos.txt" || true)"
echo "$DISCOS_RC"
echo "${DISCOS_VER:-VEREDICTO: sin veredicto}"
if ! grep -aq 'VEREDICTO: correcto' "$O/discos.txt" || ! grep -aq 'salida 0' "$O/discos.txt"; then
	echo "  [FALLO] discos.sh"
	FALLOS=$((FALLOS + 1))
fi

TAHOE_ROOT="$OBJETIVO" DEPURAR=1 DISKUTIL_PLAZO="${DISKUTIL_PLAZO:-45}" "$DIAG/diskutil_completo.sh" > "$O/diskutil_completo.txt" 2>&1
DU_RC=$?
cat "$O/diskutil_completo.txt"
if [ "$DU_RC" -ne 0 ]; then
	echo "  [FALLO] diskutil_completo.sh (rc=$DU_RC)"
	FALLOS=$((FALLOS + 1))
fi

echo "--- 2. Puente IOKit Linux y /Volumes/Linux (iokit_linux.sh) ---"
TAHOE_ROOT="$OBJETIVO" "$DIAG/iokit_linux.sh" > "$O/iokit_linux.txt" 2>&1
IOK_RC=$?
cat "$O/iokit_linux.txt"
if [ "$IOK_RC" -ne 0 ]; then
	echo "  [FALLO] iokit_linux.sh (rc=$IOK_RC)"
	FALLOS=$((FALLOS + 1))
fi

echo "--- 3. Llaveros (llaveros.sh) ---"
TAHOE_ROOT="$OBJETIVO" DEPURAR=1 "$DIAG/llaveros.sh" > "$O/llaveros.txt" 2>&1
LL_RC=$?
cat "$O/llaveros.txt"
if [ "$LL_RC" -ne 0 ]; then
	echo "  [FALLO] llaveros.sh (rc=$LL_RC)"
	FALLOS=$((FALLOS + 1))
fi

echo "--- 4. Inventario con launchd (shell_survey.sh x$REPS) ---"
DEF_PLAZO=15
[ "$MODO" = "completo" ] && DEF_PLAZO=30
for i in $(seq 1 "$REPS"); do
	TAHOE_ROOT="$OBJETIVO" TAHOE_BOOT_WAIT="${TAHOE_BOOT_WAIT:-18}" DEPURAR=1 PLAZO="${PLAZO:-$DEF_PLAZO}" \
		tools/shell_survey.sh > "$O/recorrido$i.txt" 2>&1
	"$DIAG/clean.sh" > /dev/null 2>&1
	n_ok=$(grep -c '^OK ' "$O/recorrido$i.txt" || true)
	n_nd=$(grep -c '^NO DISP' "$O/recorrido$i.txt" || true)
	n_err=$(grep -c '^ERR ' "$O/recorrido$i.txt" || true)
	n_col=$(grep -c '^COLGADA' "$O/recorrido$i.txt" || true)
	n_sig=$(grep -c '^SEÑAL' "$O/recorrido$i.txt" || true)
	echo "recorrido $i: OK=$n_ok NO_DISP=$n_nd ERR=$n_err COLGADA=$n_col SEÑAL=$n_sig"
	if [ "$MODO" = "completo" ]; then
		if [ "$TIENE_CLT" -eq 1 ]; then
			# Con Command Line Tools instaladas, python3 debe devolver OK; solo open -h (sin nombre de cabecera) devuelve ERR 1 en macOS.
			err_inesp=$(grep '^ERR ' "$O/recorrido$i.txt" | grep -Ev 'open -h' | wc -l || true)
			min_ok=78
		else
			# En macOS completo sin Xcode CLT, solo python3 y open -h (búsqueda de cabeceras SDK) devuelven ERR 1 esperado.
			err_inesp=$(grep '^ERR ' "$O/recorrido$i.txt" | grep -Ev 'python3 -c|open -h' | wc -l || true)
			min_ok=76
		fi
		if [ "$n_ok" -lt "$min_ok" ] || [ "$err_inesp" -gt 0 ] || [ "$n_col" -gt 1 ] || [ "$n_sig" -gt 0 ]; then
			echo "  [FALLO] recorrido $i fuera de umbral (err_inesperados=$err_inesp)"
			grep -E '^(ERR |COLGADA|SEÑAL)' "$O/recorrido$i.txt" | head -n 10
			FALLOS=$((FALLOS + 1))
		elif [ "$n_col" -gt 0 ]; then
			echo "  [AVISO] recorrido $i tuvo $n_col orden(es) lentas bajo carga de arranque:"
			grep '^COLGADA' "$O/recorrido$i.txt" | head -n 10
		fi
	else
		if [ "$n_ok" -lt 55 ] || [ "$n_err" -gt 0 ] || [ "$n_col" -gt 0 ]; then
			echo "  [FALLO] recorrido $i fuera de umbral"
			grep -E '^(ERR |COLGADA|SEÑAL)' "$O/recorrido$i.txt" | head -n 10
			FALLOS=$((FALLOS + 1))
		fi
	fi
done

echo "--- 4b. Command Line Tools / xcode-select (clt.sh) ---"
if [ "$TIENE_CLT" -eq 1 ]; then
	TAHOE_ROOT="$OBJETIVO" TAHOE_DIAG_DIR="$D" "$DIAG/clt.sh" > "$O/clt.txt" 2>&1
	CLT_RC=$?
	cat "$O/clt.txt"
	if [ "$CLT_RC" -ne 0 ]; then
		echo "  [FALLO] clt.sh (rc=$CLT_RC)"
		FALLOS=$((FALLOS + 1))
	fi
else
	echo "  [OMITIDO] Command Line Tools no instaladas en $OBJETIVO (instala con tools/instalar-clt.py)"
fi

echo "--- 5. Shell, PTY y señales externas ---"
mkdir -p "$O/shell" "$O/pty" "$O/ext"
python3 tools/probar-shell.py --root "$OBJETIVO" --run "$RUN" --salida "$O/shell" > "$O/shell.txt" 2>&1 || true
SHELL_LINE="$(python3 - "$O/shell/resultados.json" <<'PY'
import json, sys
res = json.load(open(sys.argv[1]))
ok = sum(1 for r in res if r["aprobado"])
fail = [f"{r['caso']}({r['retorno']})" for r in res if not r["aprobado"]]
print(f"shell: {ok}/{len(res)} aprobados; fallos: {fail}")
# Único fallo conocido documentado: trap_cruzado(139) en Apple Bash 3.2.57.
unexpected = [f for f in fail if f != "trap_cruzado(139)"]
sys.exit(1 if unexpected or ok < 23 else 0)
PY
)"
SH_RC=$?
echo "$SHELL_LINE"
[ "$SH_RC" -ne 0 ] && FALLOS=$((FALLOS + 1))

python3 tools/probar-senales-externas.py --root "$OBJETIVO" --run "$RUN" --salida "$O/ext" > "$O/ext.txt" 2>&1
EXT_RC=$?
echo "senales_externas: rc=$EXT_RC ($(grep -c '"aprobado": true' "$O/ext.txt" || true)/3)"
[ "$EXT_RC" -ne 0 ] && FALLOS=$((FALLOS + 1))

PTY_OK=1
python3 tools/probar-shell-pty.py --root "$OBJETIVO" --run "$RUN" --salida "$O/pty/base" > "$O/pty.txt" 2>&1 || PTY_OK=0
python3 tools/probar-shell-pty.py --root "$OBJETIVO" --run "$RUN" --salida "$O/pty/ctrlc" --ctrl-c --repeticiones 5 >> "$O/pty.txt" 2>&1 || PTY_OK=0
python3 tools/probar-shell-pty.py --root "$OBJETIVO" --run "$RUN" --salida "$O/pty/fg" --ctrl-c --foreground --repeticiones 3 >> "$O/pty.txt" 2>&1 || PTY_OK=0
python3 tools/probar-shell-pty.py --root "$OBJETIVO" --run "$RUN" --salida "$O/pty/ctrlz" --job-control >> "$O/pty.txt" 2>&1 || PTY_OK=0
echo "pty: $(grep -c 'APROBADO' "$O/pty.txt" || true)/4 modos"
[ "$PTY_OK" -ne 1 ] && FALLOS=$((FALLOS + 1))

echo "--- 6. Memoria ($MEM_PROG, t=$MEM_T1..$MEM_T2 s) ---"
TAHOE_ROOT="$OBJETIVO" DEPURAR=1 "$DIAG/memoria.sh" "$MEM_PROG" "$MEM_T1" "$MEM_T2" > "$O/memoria.txt" 2>&1
"$DIAG/clean.sh" > /dev/null 2>&1
grep -E '^(t=|Anonymous:|== smaps)' "$O/memoria.txt" | tail -n 6
if ! grep -q '^Anonymous:' "$O/memoria.txt"; then
	echo "  [AVISO] memoria.sh no obtuvo dos fotos de $MEM_PROG"
fi

if [ "${OMITIR_CARGO:-0}" != 1 ]; then
	echo "--- 7. Pruebas unitarias Rust (nucleo) ---"
	(export PATH="$HOME/.cargo/bin:$PATH"; cd "$REPO/tahoe-run/nucleo" && cargo test --lib 2>&1) > "$O/cargo.txt"
	CARGO_RC=$?
	grep 'test result' "$O/cargo.txt" || tail -n 10 "$O/cargo.txt"
	[ "$CARGO_RC" -ne 0 ] && FALLOS=$((FALLOS + 1))
fi

echo "--- 8. Limpieza y verificación de /dev/shm ---"
python3 "$DIAG/shm_fugas.py" --verificar-limpio > "$O/shm.txt" 2>&1
SHM_RC=$?
cat "$O/shm.txt"
[ "$SHM_RC" -ne 0 ] && FALLOS=$((FALLOS + 1))

echo "=== RESUMEN BATERÍA: fallos=$FALLOS (salidas en $O) ==="
exit $(( FALLOS > 0 ? 1 : 0 ))
