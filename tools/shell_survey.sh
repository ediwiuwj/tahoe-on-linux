#!/bin/bash
# Inventario de la shell de macOS: ejecuta órdenes típicas dentro del bash de macOS (unido a launchd) y resume cuáles
# funcionan. Cada orden tiene un plazo (perl alarm, porque macOS no trae `timeout`) y se clasifica:
#   OK      termina con código 0
#   NO DISP el binario no viene instalado en esta imagen (p. ej. herramientas ausentes en Recovery)
#   ERR n   termina con código n (se muestra la primera línea de su salida)
#   COLGADA no termina en el plazo
#   SEÑAL   la mata una señal (caída)
#
#   tools/shell_survey.sh                 # lista por omisión
#   tools/shell_survey.sh 'orden 1' 'orden 2' ...
#
# Usa tools/macos-shell.sh --launchd (arranca launchd y lo detiene al terminar). PLAZO: segundos por orden (6).
# DEPURAR=1: arranque con --depurar (recoveryosd no reinicia la máquina si falla). LISTO: segundos máximos de espera a
# que launchd responda antes de empezar (180).
# ANTES: órdenes de macOS que se ejecutan antes de la lista, sin contarlas (p. ej. quitar un servicio que estorba:
#   ANTES='launchctl bootout system/com.apple.WindowServer' tools/shell_survey.sh).
# Mostrar ayuda sin iniciar launchd ni tocar la imagen de Recovery.
case "${1:-}" in
	-h|--help)
		printf '%s\n' \
			'Uso: tools/shell_survey.sh [orden ...]' \
			'Sin argumentos, prueba las 82 órdenes del inventario con launchd.' \
			'  -h, --help  Muestra esta ayuda.' \
			'Variables: PLAZO (15 s por orden), LISTO (180 s para launchd), DEPURAR y ANTES.' \
			"Ejemplo: tools/shell_survey.sh 'sw_vers' 'id'"
		exit 0 ;;
esac
TOOLS="$(cd "$(dirname "$(readlink -f "$0")")" && pwd)"
PLAZO="${PLAZO:-15}"
# Una Recovery nueva puede no tener dominio global: probar lectura sobre la
# preferencia que acaba de escribirse, sin depender de la configuración previa.
if [ $# -eq 0 ]; then
	set -- 'sw_vers' 'uname -a' 'id' 'whoami' 'hostname' 'date' 'uptime' 'ls -la /' 'ps ax' 'lsof -n -P -p $$' 'top -l 1 -n 5' \
		'df -h' 'mount' 'du -sh /usr/bin' 'stat /' 'file /bin/ls' 'which ls' 'env' 'ulimit -a' \
		'sysctl hw.ncpu hw.memsize kern.osversion' 'vm_stat' 'memory_pressure -Q' 'vmmap -summary 1' 'system_profiler SPSoftwareDataType' \
		'ifconfig' 'netstat -rn' 'ping -c 1 127.0.0.1' 'scutil --get ComputerName' 'networksetup -listallnetworkservices' \
		'launchctl list' 'launchctl print system' \
		'defaults write com.tahoe.survey k v' 'defaults read com.tahoe.survey k | grep -qx v' \
		'plutil -p /System/Library/CoreServices/SystemVersion.plist' 'diskutil list' 'diskutil info /' 'hdiutil info' \
		'csrutil status' 'nvram -p' 'ioreg -l -w0 -d2' 'pmset -g' 'log show --last 1m' 'dscl . -list /Users' \
		'dscacheutil -q user -a name root' 'security list-keychains' 'codesign -dv /bin/ls' 'spctl --status' \
		'tar -cf /tmp/s.tar /etc/hosts' 'gzip -c /etc/hosts' 'zip -q /tmp/s.zip /etc/hosts' 'perl -e "print 1"' \
		'python3 -c "print(1)"' 'ruby -e "puts 1"' 'vim --version' 'less --version' 'grep --version' 'awk "BEGIN{print 1}"' \
		'printf "hola\n" | sed "s/hola/ok/"' 'find /etc -maxdepth 1' 'printf "a b\n" | xargs echo' 'sort /etc/hosts' 'curl -V' 'ssh -V' \
		'kill -0 $$' 'sleep 1' 'touch /tmp/s && rm /tmp/s' 'mkdir -p /tmp/s/d && rm -r /tmp/s' \
		'ln -s /tmp /tmp/sl && rm /tmp/sl' 'chmod 600 /etc/hosts' 'chown root /etc/hosts' 'xattr -l /etc/hosts' \
		'open -h' 'osascript -e "return 1"' 'osascript -l JavaScript -e "21 * 2"' 'say -v ?' 'caffeinate -t 1' 'shutdown -k now' \
		'softwareupdate -l' 'installer -help' 'startosinstall --usage' 'resetpassword -h' 'bless --getBoot'
fi
SCRIPT="n_ok=0; n_nd=0; n_err=0; n_col=0; n_sig=0
t() { c=\"\$1\"; f=/tmp/.survey.\$\$; b=\${c%% *}
 case \"\$c\" in printf*'| sed '*) b=sed ;; printf*'| xargs '*) b=xargs ;; esac
 if ! type \"\$b\" >/dev/null 2>&1; then
  n_nd=\$((n_nd+1))
  printf '%-9s %-40s %s\\n' 'NO DISP' \"\$c\" \"no instalado: \$b\"
  return
 fi
 /bin/bash -c \"\$c\" > \$f 2>&1 < /dev/null & p=\$!; i=0
 while kill -0 \$p 2>/dev/null && [ \$i -lt $((PLAZO * 10)) ]; do sleep 0.1; i=\$((i+1)); done
 if kill -0 \$p 2>/dev/null; then kill -9 \$p 2>/dev/null; wait \$p 2>/dev/null; r=999; else wait \$p; r=\$?; fi
 l=\$(head -1 \$f | LC_ALL=C cut -c1-90); rm -f \$f
 if [ \$r = 0 ]; then e=OK; n_ok=\$((n_ok+1))
 elif [ \$r = 999 ]; then e=COLGADA; n_col=\$((n_col+1))
 elif [ \$r -gt 128 ]; then e=\"SEÑAL \$((r-128))\"; n_sig=\$((n_sig+1))
 else e=\"ERR \$r\"; n_err=\$((n_err+1)); fi
 printf '%-9s %-40s %s\\n' \"\$e\" \"\$c\" \"\$( [ \$r = 0 ] || echo \"\$l\")\"; }
"
# Antes de la lista, esperar a que launchd haya terminado de arrancar (responde a launchctl): con solo TAHOE_BOOT_WAIT (10 s)
# el inventario empezaba en mitad del arranque y, según lo que tardara (p. ej. si top cargaba la CPU), launchctl, defaults,
# diskutil... fallaban con «141: Reentrancy avoided» sin que el emulador tuviera la culpa. LISTO: plazo máximo (180 s).
SCRIPT+="w=0; while ! perl -e 'alarm 8; exec @ARGV' launchctl print system >/dev/null 2>&1 && [ \$w -lt ${LISTO:-180} ]; do sleep 3; w=\$((w+3)); done
echo \"(launchd listo tras \$w s)\"
"
[ -n "$ANTES" ] && SCRIPT+="$ANTES >/dev/null 2>&1
"
for c in "$@"; do SCRIPT+="t $(printf '%q' "$c")
"; done
SCRIPT+='tot=$((n_ok+n_nd+n_err+n_col+n_sig)); disp=$((tot-n_nd))
printf "Resumen: %d OK, %d NO DISP, %d ERR, %d COLGADA, %d SEÑAL (total %d; %d/%d disponibles)\n" \
 "$n_ok" "$n_nd" "$n_err" "$n_col" "$n_sig" "$tot" "$n_ok" "$disp"
'
[ -n "$TAHOE_LOGFILE" ] && rm -f "$TAHOE_LOGFILE"          # un registro por inventario (tahoe-run añade al final)
"$TOOLS/macos-shell.sh" ${DEPURAR:+--depurar} --launchd -c "$SCRIPT"
