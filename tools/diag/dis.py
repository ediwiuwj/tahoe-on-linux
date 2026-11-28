#!/usr/bin/env python3
# dis.py <dir_hex> [bytes]: desensambla (objdump, sintaxis Intel) los bytes de la caché compartida de dyld de macOS que
# empiezan en esa dirección (200 bytes por omisión). Busca la dirección en las asignaciones de la caché y sus subcachés.
# TAHOE_ROOT: sistema de macOS extraído (por omisión ~/macos26/base/macOS Base System).
import sys as _sys
if any(_a in ("-h", "--help") for _a in _sys.argv[1:]):
    if __doc__:
        print(__doc__.strip())
    else:
        _h = []
        for _i, _l in enumerate(open(__file__, encoding="utf-8", errors="replace")):
            if _i == 0 and _l.startswith("#!"): continue
            if _l.startswith("#"): _h.append(_l[2:] if _l.startswith("# ") else _l[1:])
            else: break
        print("".join(_h).strip() or f"Uso: {_sys.argv[0]}")
    raise SystemExit(0)
import glob, os, struct, subprocess, sys, tempfile
ROOT = os.environ.get("TAHOE_ROOT", os.path.expanduser("~/macos26/base/macOS Base System"))
B = next((os.path.join(ROOT, c) for c in ("System/Library/dyld/dyld_shared_cache_x86_64",       # Recovery
          "System/Volumes/Preboot/Cryptexes/OS/System/Library/dyld/dyld_shared_cache_x86_64h",    # macOS completo
          "System/Volumes/Preboot/Cryptexes/OS/System/Library/dyld/dyld_shared_cache_x86_64")
          if os.path.exists(os.path.join(ROOT, c))), None) or sys.exit("no encuentro la caché de dyld en " + ROOT)
va = int(sys.argv[1], 16); n = int(sys.argv[2]) if len(sys.argv) > 2 else 200
for fn in [B] + sorted(glob.glob(B + ".[0-9]*")):
    if fn.endswith((".map", "symbols", ".atlas")): continue
    f = open(fn, 'rb'); h = f.read(0x200)
    mo, mc = struct.unpack_from('<II', h, 0x10)                  # mappingOffset, mappingCount
    f.seek(mo)
    for i in range(mc):
        a, s, o = struct.unpack_from('<QQQ', f.read(32))           # address, size, fileOffset
        if a <= va < a + s:
            f.seek(o + (va - a)); d = f.read(n)
            with tempfile.NamedTemporaryFile(suffix=".bin") as tf:
                tf.write(d); tf.flush()
                print(subprocess.run(['objdump', '-D', '-b', 'binary', '-mi386:x86-64', '-Mintel', '--adjust-vma=%#x' % va, tf.name],
                                     capture_output=True, text=True).stdout)
            sys.exit()
print("no encontrado")
