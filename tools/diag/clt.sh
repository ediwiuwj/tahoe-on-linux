#!/bin/bash
# clt.sh: valida las Apple Command Line Tools (`xcode-select` / `xcrun`) dentro de macOS 26.
#
# Pruebas ejecutadas:
#   1. `xcode-select -p` y `xcrun --show-sdk-path`.
#   2. `python3`: ejecución, stdlib (`ssl`, `sqlite3`, `json`).
#   3. `clang`: compilación, enlace Mach-O y ejecución real de un binario C dentro de macOS.
#   4. `clang++`: compilación, enlace Mach-O y ejecución real de un binario C++17 dentro de macOS.
#   5. Herramientas binarias: `otool -L`, `nm`, `lipo -info`, `size`, `strings`, `strip`, `ar`.
#   6. `git`: `--version`, `init`, `add`, `commit` y `log` en un repositorio temporal.
#   7. `make`: `--version` y compilación real mediante `Makefile`.
#   8. Utilidades de compilación y sistema: `m4`, `flex`, `bison`, `open -h`.
#   9. (Opcional `--barrido`) Barrido masivo de todos los shims `xcode-select` en `/usr/bin`.
#
# Uso:
#   TAHOE_ROOT=/ruta/a/macos tools/diag/clt.sh [--rapido] [--barrido] [--con-launchd]
#
# Opciones:
#   --rapido        Solo comprueba xcode-select, xcrun, python3, clang y git.
#   --barrido       Además prueba todos los shims `xcode-select` presentes en `/usr/bin`.
#   --con-launchd   Ejecuta las comprobaciones conectado a `launchd`.
#   -h, --help      Muestra esta ayuda.
#
# Variables opcionales:
#   TAHOE_ROOT      raíz de macOS 26 con `/Library/Developer/CommandLineTools`.
#   TAHOE_DIAG_DIR  carpeta de salida (por omisión `~/.cache/tahoe-diag`).
set -o pipefail

RAPIDO=0
BARRIDO=0
LAUNCHD_OPT=()
while [ $# -gt 0 ]; do
	case "$1" in
		-h|--help)
			awk 'NR==1{next} /^#/{sub(/^# ?/,""); print; next} {exit}' "$0"
			exit 0 ;;
		--rapido) RAPIDO=1 ;;
		--barrido) BARRIDO=1 ;;
		--con-launchd) LAUNCHD_OPT=(--launchd) ;;
		*) echo "clt.sh: opción desconocida: $1 (usa -h)" >&2; exit 2 ;;
	esac
	shift
done

DIAG="$(cd "$(dirname "$(readlink -f "$0")")" && pwd)"
REPO="$(cd "$DIAG/../.." && pwd)"
D="${TAHOE_DIAG_DIR:-$HOME/.cache/tahoe-diag}"
mkdir -p "$D"
ROOT="${TAHOE_ROOT:-$HOME/macos26/completo/macOS}"

if [ ! -x "$ROOT/Library/Developer/CommandLineTools/usr/bin/clang" ]; then
	echo "clt.sh: faltan Command Line Tools en $ROOT/Library/Developer/CommandLineTools (instala con tools/instalar-clt.py)" >&2
	exit 1
fi

FALLOS=0
ok() { echo "  [OK] $1"; }
fail() { echo "  [FALLO] $1"; FALLOS=$((FALLOS + 1)); }

echo "=== COMMAND LINE TOOLS / XCODE-SELECT (clt.sh) ==="

OUT="$D/clt.out"
TAHOE_ROOT="$ROOT" "$REPO/tools/macos-shell.sh" "${LAUNCHD_OPT[@]}" -c "
set +e
RAPIDO=$RAPIDO
BARRIDO=$BARRIDO
TMP=/tmp/tahoe-clt-\$\$
rm -rf \"\$TMP\"
mkdir -p \"\$TMP\"
trap 'rm -rf \"\$TMP\"' EXIT

echo '@@XSELECT'
xcode-select -p 2>&1; echo \"rc=\$?\"
echo '@@XCRUN_SDK'
xcrun --show-sdk-path 2>&1; echo \"rc=\$?\"
echo '@@PYTHON3'
python3 -c 'import sys, ssl, sqlite3, json; print(\"PY3_OK\", sys.version_info[:2], sqlite3.sqlite_version)' 2>&1; echo \"rc=\$?\"

echo '@@CLANG_C'
cat > \"\$TMP/hola.c\" <<'CEOF'
#include <stdio.h>
#include <math.h>
int main(void) { printf(\"CLT_C_OK %d %.0f\\n\", 42, sqrt(81.0)); return 0; }
CEOF
clang -Wall -Werror -O2 \"\$TMP/hola.c\" -o \"\$TMP/hola\" 2>&1 && \"\$TMP/hola\" 2>&1
echo \"rc=\$?\"

echo '@@GIT'
mkdir -p \"\$TMP/repo\"
(
  cd \"\$TMP/repo\" &&
  git --version &&
  git init -q &&
  git config user.name 'Tahoe' &&
  git config user.email 'tahoe@local' &&
  echo 'hola' > a.txt &&
  git add a.txt &&
  git commit -q -m 'inicial' &&
  git log -1 --oneline
) 2>&1
echo \"rc=\$?\"

if [ \"\$RAPIDO\" -eq 0 ]; then
  echo '@@CLANG_CXX'
  cat > \"\$TMP/hola.cpp\" <<'CPPEOF'
#include <iostream>
#include <vector>
int main() { std::vector<int> v{1,2,3}; int s=0; for (int x : v) s += x; std::cout << \"CLT_CXX_OK \" << s << \"\\n\"; return 0; }
CPPEOF
  clang++ -std=c++17 -O2 \"\$TMP/hola.cpp\" -o \"\$TMP/hola_cpp\" 2>&1 && \"\$TMP/hola_cpp\" 2>&1
  echo \"rc=\$?\"

  echo '@@BINUTILS'
  otool -L \"\$TMP/hola\" 2>&1 | head -n 4; r1=\${PIPESTATUS[0]}
  nm \"\$TMP/hola\" 2>&1 | grep -m1 ' _main'; r2=\${PIPESTATUS[0]}
  lipo -info \"\$TMP/hola\" 2>&1; r3=\$?
  size \"\$TMP/hola\" 2>&1 | head -n 2; r4=\${PIPESTATUS[0]}
  strings \"\$TMP/hola\" 2>&1 | grep -m1 'CLT_C_OK'; r5=\${PIPESTATUS[0]}
  clang -c \"\$TMP/hola.c\" -o \"\$TMP/hola.o\" 2>&1 && ar rcs \"\$TMP/libhola.a\" \"\$TMP/hola.o\" 2>&1 && strip -x \"\$TMP/hola\" 2>&1; r6=\$?
  echo \"binutils_rc=\$r1,\$r2,\$r3,\$r4,\$r5,\$r6\"

  echo '@@MAKE'
  cat > \"\$TMP/Makefile\" <<MKEOF
all:
	@clang \"\$TMP/hola.c\" -o \"\$TMP/hola_mk\" && \"\$TMP/hola_mk\"
MKEOF
  make -C \"\$TMP\" 2>&1
  echo \"rc=\$?\"

  echo '@@EXTRAS'
  m4 --version 2>&1 | head -n 1; e1=\${PIPESTATUS[0]}
  flex --version 2>&1 | head -n 1; e2=\${PIPESTATUS[0]}
  bison --version 2>&1 | head -n 1; e3=\${PIPESTATUS[0]}
  swift --version 2>&1 | head -n 1; e4=\${PIPESTATUS[0]}
  open -h 2>&1 | grep -q 'Usage: open'; e5=\$?
  echo \"extras_rc=\$e1,\$e2,\$e3,\$e4,\$e5\"
fi

if [ \"\$BARRIDO\" -eq 1 ]; then
  echo '@@BARRIDO'
  ok_n=0; xcode_n=0; err_n=0; sig_n=0; tot_n=0
  for tool in as ar bison c++ c89 c99 cc clang clang++ cmpdylib codesign_allocate cpp ctags ctf_insert dsymutil dwarfdump flex g++ gcc gcov git gnum4 gperf indent install_name_tool ld lex libtool lipo lldb llvm-cov llvm-cxxfilt llvm-dwarfdump llvm-objdump llvm-otool llvm-profdata llvm-size m4 make mig nm nmedit objdump otool pagestuff pip3 python3 ranlib rebase rpcgen segedit size strings strip swift swiftc tapi unifdef vtool xcrun yacc; do
    [ -x \"/usr/bin/\$tool\" ] || continue
    tot_n=\$((tot_n + 1))
    raw=\$({ \"/usr/bin/\$tool\" --version </dev/null 2>&1; } )
    rc=\$?
    if [ \"\$rc\" -ne 0 ] && [ \"\$rc\" -lt 128 ] && [ -z \"\$raw\" ]; then
      raw=\$({ \"/usr/bin/\$tool\" -v </dev/null 2>&1; } )
      rc=\$?
    fi
    if [ \"\$rc\" -ne 0 ] && [ \"\$rc\" -lt 128 ] && [ -z \"\$raw\" ]; then
      raw=\$({ \"/usr/bin/\$tool\" -h </dev/null 2>&1; } )
      rc=\$?
    fi
    out=\$(printf '%s\n' \"\$raw\" | head -n 1)
    if [ \"\$rc\" -ge 128 ] || echo \"\$raw\" | grep -q 'dyld\['; then
      sig_n=\$((sig_n + 1))
      printf '  SIG(%d) %-20s %s\n' \"\$rc\" \"\$tool\" \"\$out\"
    elif echo \"\$raw\" | grep -qi 'requires Xcode, but active developer directory'; then
      xcode_n=\$((xcode_n + 1))
      printf '  XCODE  %-20s %s\n' \"\$tool\" \"\$out\"
    elif echo \"\$raw\" | grep -qi 'xcode-select: error'; then
      err_n=\$((err_n + 1))
      printf '  SHIM   %-20s %s\n' \"\$tool\" \"\$out\"
    else
      ok_n=\$((ok_n + 1))
    fi
  done
  echo \"barrido_resumen: total=\$tot_n ok=\$ok_n solo_xcode=\$xcode_n shim_err=\$err_n sig=\$sig_n\"
fi
" > "$OUT" 2>&1

sec() { awk -v k="@@$1" '$0==k{on=1;next}/^@@/{on=0}on' "$OUT"; }

sec XSELECT | grep -q '/Library/Developer/CommandLineTools' && sec XSELECT | grep -qx 'rc=0' \
	&& ok "xcode-select -p -> /Library/Developer/CommandLineTools" \
	|| fail "xcode-select -p falló (ver $OUT)"

sec XCRUN_SDK | grep -q 'MacOSX.*\.sdk' && sec XCRUN_SDK | grep -qx 'rc=0' \
	&& ok "xcrun --show-sdk-path encuentra el SDK de macOS" \
	|| fail "xcrun --show-sdk-path falló (ver $OUT)"

sec PYTHON3 | grep -q 'PY3_OK' && sec PYTHON3 | grep -qx 'rc=0' \
	&& ok "python3 (Apple CLT) ejecuta stdlib (ssl, sqlite3, json)" \
	|| fail "python3 falló (ver $OUT)"

sec CLANG_C | grep -q 'CLT_C_OK 42 9' && sec CLANG_C | grep -qx 'rc=0' \
	&& ok "clang compila, enlaza y ejecuta binario Mach-O C real" \
	|| fail "clang C falló (ver $OUT)"

sec GIT | grep -q 'inicial' && sec GIT | grep -qx 'rc=0' \
	&& ok "git init/add/commit/log funciona" \
	|| fail "git falló (ver $OUT)"

if [ "$RAPIDO" -eq 0 ]; then
	sec CLANG_CXX | grep -q 'CLT_CXX_OK 6' && sec CLANG_CXX | grep -qx 'rc=0' \
		&& ok "clang++ compila, enlaza y ejecuta binario Mach-O C++17 real" \
		|| fail "clang++ C++ falló (ver $OUT)"

	sec BINUTILS | grep -qx 'binutils_rc=0,0,0,0,0,0' \
		&& ok "otool, nm, lipo, size, strings, ar y strip -> rc=0" \
		|| fail "alguna herramienta binaria falló (ver $OUT)"

	sec MAKE | grep -q 'CLT_C_OK 42 9' && sec MAKE | grep -qx 'rc=0' \
		&& ok "make compila y ejecuta objetivo Makefile" \
		|| fail "make falló (ver $OUT)"

	sec EXTRAS | grep -qx 'extras_rc=0,0,0,0,0' \
		&& ok "m4, flex, bison, swift y open -h -> OK" \
		|| fail "m4/flex/bison/swift/open -h falló (ver $OUT)"
fi

if [ "$BARRIDO" -eq 1 ]; then
	sec BARRIDO
	if sec BARRIDO | grep -q 'shim_err=0 sig=0'; then
		ok "barrido de shims xcode-select sin caídas ni errores de shim"
	else
		fail "barrido de shims detectó errores o señales (ver $OUT)"
	fi
fi

echo "=== RESUMEN CLT: fallos=$FALLOS (salida: $OUT) ==="
[ "$FALLOS" -eq 0 ]
