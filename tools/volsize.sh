#!/bin/bash
# volsize.sh [TAHOE_ROOT]: mide el uso real en disco de los volúmenes Data y Preboot de macOS 26
# y guarda el resultado para que `diskutil apfs list` muestre capacidades exactas al instante.
#
# Uso:
#   tools/volsize.sh [ruta_macos]
#   tools/volsize.sh --mostrar [ruta_macos]
#
# Variables de entorno:
#   TAHOE_ROOT     raíz de macOS extraída (por omisión `~/macos26/completo/macOS` o argumento 1).
#   TAHOE_VOLFILE  archivo de salida (por omisión `<TAHOE_ROOT>/.tahoe-volsize`).
set -euo pipefail

case "${1:-}" in
	-h|--help)
		awk 'NR==1{next} /^#/{sub(/^# ?/,""); print; next} {exit}' "$0"
		exit 0 ;;
esac

SOLO_MOSTRAR=0
if [ "${1:-}" = "--mostrar" ]; then
	SOLO_MOSTRAR=1
	shift
fi

ROOT="${1:-${TAHOE_ROOT:-$HOME/macos26/completo/macOS}}"
if [ ! -d "$ROOT/System" ]; then
	echo "volsize.sh: no parece una raíz de macOS válida: $ROOT" >&2
	exit 1
fi

DATA_DIR="$ROOT/System/Volumes/Data"
PREBOOT_DIR="$ROOT/System/Volumes/Preboot"
OUT="${TAHOE_VOLFILE:-$ROOT/.tahoe-volsize}"

medir_dir() {
	local d="$1"
	if [ ! -d "$d" ]; then
		echo 0
		return
	fi
	# du --block-size=1 cuenta bloques reales asignados (sin -x para no omitir subárboles en overlayfs).
	du -s --block-size=1 "$d" 2>/dev/null | awk '{print $1}' || echo 0
}

DATA_BYTES="$(medir_dir "$DATA_DIR")"
PREBOOT_BYTES="$(medir_dir "$PREBOOT_DIR")"

human() {
	awk -v b="$1" 'BEGIN {
		if (b >= 1073741824) printf "%.2f GiB", b/1073741824;
		else if (b >= 1048576) printf "%.2f MiB", b/1048576;
		else if (b >= 1024) printf "%.1f KiB", b/1024;
		else printf "%d B", b;
	}'
}

echo "Raíz macOS : $ROOT"
echo "Data       : $DATA_BYTES bytes ($(human "$DATA_BYTES"))"
echo "Preboot    : $PREBOOT_BYTES bytes ($(human "$PREBOOT_BYTES"))"

if [ "$SOLO_MOSTRAR" -eq 0 ]; then
	tmp="${OUT}.tmp.$$"
	{
		echo "# Generado por tools/volsize.sh ($(date -u +%Y-%m-%dT%H:%M:%SZ))"
		echo "data $DATA_BYTES"
		echo "preboot $PREBOOT_BYTES"
	} > "$tmp"
	mv -f "$tmp" "$OUT"
	echo "Guardado en: $OUT"
fi
