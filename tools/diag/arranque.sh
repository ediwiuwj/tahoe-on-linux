#!/bin/bash
# arranque.sh [segundos]: arranca launchd con marcas de tiempo (`/dev/shm/tahoe-log-time`) durante
# esos segundos (por omisión 60) y muestra cuántos programas se cargan cada 10 s y cuáles se cargan
# más veces (detecta servicios que se relanzan en bucle). Siempre limpia al terminar.
# Variables: TAHOE_ROOT, TAHOE_LOGFILE, DEPURAR=1, TAHOE_BOOT_WAIT (10).
set -o pipefail
case "${1:-}" in
	-h|--help)
		sed -n '2,5p' "$0" | sed 's/^# \{0,1\}//'
		exit 0 ;;
esac

DIAG="$(cd "$(dirname "$(readlink -f "$0")")" && pwd)"
REPO="$(cd "$DIAG/../.." && pwd)"
D="${TAHOE_DIAG_DIR:-$HOME/.cache/tahoe-diag}"
O="$D/arranque"
rm -rf "$O"
mkdir -p "$O"
cd "$REPO" || exit 1

SEG="${1:-60}"
LOG="${TAHOE_LOGFILE:-/tmp/tahoe-shell-$USER.log}"
if [ -z "${TAHOE_ROOT:-}" ]; then
	if [ -d "$HOME/macos26/completo/macOS/usr/lib" ]; then
		export TAHOE_ROOT="$HOME/macos26/completo/macOS"
	else
		export TAHOE_ROOT="$HOME/macos26/base/macOS Base System"
	fi
fi

touch /dev/shm/tahoe-log-time
TAHOE_LOGFILE="$LOG" TAHOE_BOOT_WAIT="${TAHOE_BOOT_WAIT:-10}" timeout $(( SEG + 120 )) \
	tools/macos-shell.sh ${DEPURAR:+--depurar} --launchd -c "sleep $SEG" > "$O/out" 2>&1
rm -f /dev/shm/tahoe-log-time
n=$(grep -a -n "cargado launchd" "$LOG" | tail -1 | cut -d: -f1)
if [ -n "$n" ]; then
	tail -n +"$n" "$LOG" > "$O/boot.log"
else
	: > "$O/boot.log"
fi
"$DIAG/clean.sh" > /dev/null 2>&1

python3 - "$O/boot.log" <<'PY'
import re, sys, collections
t0 = None
h = collections.Counter()
progs = collections.defaultdict(list)
tiempos = collections.defaultdict(list)
for ln in open(sys.argv[1], errors="replace"):
    mt = re.match(r"\[([0-9.]+)\]\s+tahoe-run: <(\d+)> cargado (\S+)", ln)
    if mt:
        t = float(mt.group(1))
        t0 = t0 or t
        p = mt.group(3)
        if p in ("dyld", "xpcproxy"):
            continue
        h[int((t - t0) // 10)] += 1
        progs[p].append(round(t - t0))
        continue
    m = re.search(r"tahoe-run: <(\d+)> cargado (\S+)", ln)
    if m:
        p = m.group(2)
        if p not in ("dyld", "xpcproxy"):
            progs[p].append(int(m.group(1)))
        continue
    mc = re.search(r"carga <\d+> (\S+): ([0-9.]+) ms", ln)
    if mc:
        tiempos[mc.group(1)].append(float(mc.group(2)))
if not progs:
    sys.exit("el registro no contiene cargas de procesos (¿arrancó launchd?)")
if h:
    print("programas cargados por cada 10 s:", " ".join(f"{k * 10}:{h[k]}" for k in sorted(h)))
tot = sum(len(v) for v in progs.values())
print(f"total {tot} cargas, {len(progs)} programas distintos")
for p, v in sorted(progs.items(), key=lambda x: (-len(x[1]), x[0]))[:15]:
    ms = ""
    if p in tiempos:
        avg = sum(tiempos[p]) / len(tiempos[p])
        ms = f"  carga_media={avg:.1f}ms"
    print(f"{len(v):4d}  {p:<32s} {v[:10]}{ms}")
PY
