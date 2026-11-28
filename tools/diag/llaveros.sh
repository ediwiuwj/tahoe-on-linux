#!/bin/bash
# llaveros.sh: prueba integral de llaveros (usuario + sistema) bajo launchd.
#   1. Crea un llavero de usuario temporal, lo desbloquea, guarda y verifica una contraseña.
#   2. Prueba el llavero del sistema (`/Library/Keychains/System.keychain` + `/var/db/SystemKey`):
#      `systemkeychain -v -t`, `security unlock-keychain -u`, `add-generic-password`,
#      `find-generic-password` y `show-keychain-info`.
# Variables: TAHOE_ROOT (por omisión Recovery si no existe el macOS completo), DEPURAR=1,
# TAHOE_BOOT_WAIT (16), ESPERA_KC (2). Siempre limpia al terminar.
set -o pipefail
case "${1:-}" in
	-h|--help)
		sed -n '2,8p' "$0" | sed 's/^# \{0,1\}//'
		exit 0 ;;
esac

DIAG="$(cd "$(dirname "$(readlink -f "$0")")" && pwd)"
REPO="$(cd "$DIAG/../.." && pwd)"
D="${TAHOE_DIAG_DIR:-$HOME/.cache/tahoe-diag}"
O="$D/llaveros"
rm -rf "$O"
mkdir -p "$O"
cd "$REPO" || exit 1

if [ -z "${TAHOE_ROOT:-}" ]; then
	if [ -d "$HOME/macos26/completo/macOS/usr/lib" ]; then
		export TAHOE_ROOT="$HOME/macos26/completo/macOS"
	else
		export TAHOE_ROOT="$HOME/macos26/base/macOS Base System"
	fi
fi

SCRIPT='
w=0
while ! perl -e "alarm 8; exec @ARGV" launchctl print system >/dev/null 2>&1 && [ $w -lt 60 ]; do
	sleep 2; w=$((w+2))
done
sleep '"${ESPERA_KC:-2}"'
fail=0
rm -f /tmp/t.keychain /tmp/t.keychain-db

security create-keychain -p x /tmp/t.keychain; r=$?; echo "create rc=$r"; [ $r -eq 0 ] || fail=1
security unlock-keychain -p x /tmp/t.keychain; r=$?; echo "unlock_user rc=$r"; [ $r -eq 0 ] || fail=1
security add-generic-password -a a -s s -w w /tmp/t.keychain; r=$?; echo "add rc=$r"; [ $r -eq 0 ] || fail=1
got="$(security find-generic-password -a a -s s -w /tmp/t.keychain 2>&1)"; r=$?
echo "find rc=$r val=$got"; [ $r -eq 0 ] && [ "$got" = "w" ] || fail=1
rm -f /tmp/t.keychain /tmp/t.keychain-db

/usr/sbin/systemkeychain -v -t; r=$?; echo "systemkeychain rc=$r"; [ $r -eq 0 ] || fail=1
security unlock-keychain -u /Library/Keychains/System.keychain; r=$?; echo "unlock_sys rc=$r"; [ $r -eq 0 ] || fail=1
security add-generic-password -U -a sysa -s syss -w sysw /Library/Keychains/System.keychain; r=$?; echo "add_sys rc=$r"; [ $r -eq 0 ] || fail=1
gots="$(security find-generic-password -a sysa -s syss -w /Library/Keychains/System.keychain 2>&1)"; r=$?
echo "find_sys rc=$r val=$gots"; [ $r -eq 0 ] && [ "$gots" = "sysw" ] || fail=1
security show-keychain-info /Library/Keychains/System.keychain; r=$?; echo "info rc=$r"; [ $r -eq 0 ] || fail=1
exit $fail
'

TAHOE_BOOT_WAIT="${TAHOE_BOOT_WAIT:-16}" timeout 180 \
	tools/macos-shell.sh ${DEPURAR:+--depurar} --launchd -c "$SCRIPT" > "$O/out" 2>&1
RC=$?
"$DIAG/clean.sh" > /dev/null 2>&1
grep -av "^launchd\|Alarm" "$O/out"
exit "$RC"
