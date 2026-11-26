#!/bin/bash
# build.sh: compila desde Linux los programas de macOS de esta carpeta (x86_64, Mach-O) con rustc
# (--target x86_64-apple-darwin, #![no_std]) y ld64.lld, sin SDK de Apple: las bibliotecas del sistema
# se describen con stubs .tbd mínimos (solo los símbolos que se usan). Se ejecutan en tahoe-run
# (tools/macos-shell.sh). Uso: tools/macos/build.sh  -> tools/macos/bin/
set -euo pipefail
cd "$(dirname "$(readlink -f "$0")")" || exit 1
command -v rustc >/dev/null 2>&1 || { printf 'Falta rustc\n' >&2; exit 1; }
SYSROOT="$(rustc --print sysroot)"
RUST_LLD="${RUST_LLD:-}"
if [ -z "$RUST_LLD" ]; then
	for candidate in "$SYSROOT"/lib/rustlib/*/bin/rust-lld; do
		if [ -x "$candidate" ]; then RUST_LLD="$candidate"; break; fi
	done
fi
if [ -n "$RUST_LLD" ]; then
	LINKER_ARGS=(-C "linker=$RUST_LLD" -C linker-flavor=ld64.lld)
else
	LD64="${LD64:-ld64.lld}"
	if ! command -v "$LD64" >/dev/null 2>&1; then
		for candidate in /usr/lib/llvm-*/bin/ld64.lld; do
			if [ -x "$candidate" ]; then LD64="$candidate"; break; fi
		done
	fi
	command -v "$LD64" >/dev/null 2>&1 || { printf 'Falta rust-lld o ld64.lld\n' >&2; exit 1; }
	LINKER_ARGS=(-C "linker=$LD64" -C linker-flavor=ld)
fi
mkdir -p bin obj
tbd() {   # tbd <install-name> <símbolos...>
	printf -- '--- !tapi-tbd\ntbd-version: 4\ntargets: [ x86_64-macos ]\ninstall-name: '"'%s'"'\nexports:\n  - targets: [ x86_64-macos ]\n    symbols: [ %s ]\n...\n' "$1" "$(shift; echo "$@" | sed 's/ /, /g')"
}
tbd /usr/lib/libSystem.B.dylib _open _read _write _close _lseek _dup2 _pipe _malloc _free _unlink _printf _puts _putchar _strlen _memcpy _memmove _memset _memcmp _bcmp ___bzero _abort _snprintf _getline ___stdinp _sigaction _sigsetjmp _siglongjmp _sigprocmask _sigpending _kill _getpid _posix_spawn_file_actions_init _posix_spawn_file_actions_destroy _posix_spawn_file_actions_adddup2 _posix_spawn_file_actions_addopen _posix_spawnattr_init _posix_spawnattr_destroy _posix_spawnattr_setflags _posix_spawn _waitpid _mach_task_self_ _mach_msg _mach_port_allocate _mach_port_insert_member _mach_port_extract_member _mach_port_guard _mach_port_unguard _mach_port_destroy _semaphore_create _semaphore_destroy _semaphore_wait _semaphore_timedwait _semaphore_signal _semaphore_signal_all ___stack_chk_fail ___stack_chk_guard dyld_stub_binder > obj/libSystem.tbd
tbd /usr/lib/libcompression.dylib _compression_decode_buffer > obj/libcompression.tbd
export MACOSX_DEPLOYMENT_TARGET=13.0
for src in *.rs; do
	n="${src%.rs}"
	rustc --target x86_64-apple-darwin --edition 2021 -O -C panic=abort \
		"${LINKER_ARGS[@]}" \
		-C link-arg=obj/libSystem.tbd -C link-arg=obj/libcompression.tbd \
		-o "bin/$n" "$src" || exit 1
	echo "bin/$n"
done
