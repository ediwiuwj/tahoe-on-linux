#!/bin/bash
# Compila tahoe-run (estático y sin PIE: así no ocupa las direcciones altas que necesita macOS).
# Uso: ./build.sh <ruta al código de xnu>      (genera sysnames.h si falta)
set -euo pipefail
# Consultar el uso no requiere Clang, Rust ni las fuentes de XNU.
case "${1:-}" in
    -h|--help)
        printf '%s\n' 'Uso: tahoe-run/build.sh [ruta al árbol fuente de XNU]' \
            'La ruta a XNU es necesaria si todavía no existe sysnames.h.' \
            'Compila el núcleo Rust y enlaza el emulador con Clang.'
        exit 0 ;;
esac
cd "$(dirname "$0")"
[ -f sysnames.h ] || python3 gen_sysnames.py "${1:?indica la ruta de xnu}" > sysnames.h
[ -f bf_pi.h ] || python3 gen_bf.py > bf_pi.h
# El núcleo en Rust (nucleo/): biblioteca estática sin la biblioteca estándar, enlazada en el mismo binario.
cargo build --release --quiet --manifest-path nucleo/Cargo.toml
clang -O1 -g -Wall -Wextra -Wno-unused-parameter -static -o tahoe-run tahoe_run.c emu_sysctl.c emu_fs.c emu_mach.c emu_proc.c emu_kqueue.c emu_net.c emu_fs2.c emu_port.c emu_sem.c emu_psynch.c emu_cs.c emu_cred.c emu_fileport.c emu_dsmos.c \
	nucleo/target/release/libnucleo.a
ls -la tahoe-run
