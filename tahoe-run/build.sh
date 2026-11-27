#!/bin/bash
# Compila tahoe-run (100% Rust, estático y sin PIE: así no ocupa las direcciones altas que necesita macOS).
# Uso: ./build.sh <ruta al código de xnu>      (genera sysnames.rs si falta)
set -euo pipefail
# Consultar el uso no requiere Clang, Rust ni las fuentes de XNU.
case "${1:-}" in
    -h|--help)
        printf '%s\n' 'Uso: tahoe-run/build.sh [ruta al árbol fuente de XNU]' \
            'La ruta a XNU es necesaria si todavía no existe sysnames.rs.' \
            'Compila el núcleo Rust (nucleo/) y enlaza el binario estático sin PIE con Clang.'
        exit 0 ;;
esac
cd "$(dirname "$0")"
[ -f sysnames.rs ] || python3 gen_sysnames.py --rust "${1:?indica la ruta de xnu}" > sysnames.rs
[ -f bf_pi.h ] || python3 gen_bf.py > bf_pi.h
# Todo el runtime vive en nucleo/ (biblioteca estática Rust sin std); Clang solo enlaza estáticamente contra libc.
cargo build --release --quiet --manifest-path nucleo/Cargo.toml
clang -O1 -g -static -o tahoe-run -Wl,-u,main nucleo/target/release/libnucleo.a
ls -la tahoe-run
