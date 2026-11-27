
set -e
echo "--- 1. Build all 5 Rust Mach-O tools via tools/macos/build.sh ---"
bash "$WORK/tools/macos/build.sh"
file "$WORK/tools/macos/bin/"*

echo "--- 2. Run ALL 5 Rust Mach-O tools inside Recovery ---"
TMPG="$ROOT/private/var/tmp/rust-tools-test-$$"
mkdir -p "$TMPG"
trap "rm -rf \"$TMPG\"" EXIT
cp "$WORK/tools/macos/bin/"* "$TMPG/"

run_guest() {
  TAHOE_ROOT="$ROOT" TAHOE_LOGFILE=/tmp/tools_guest.log timeout 25 "$RUN" "$DYLD_CACHE" "$DYLD" "$@"
}

echo "[machprobe]"
OUT=$(run_guest "$TMPG/machprobe")
echo "$OUT"
echo "$OUT" | grep -q "MACH_PUERTOS_SEMAFOROS_OK"

echo "[signalprobe]"
OUT=$(run_guest "$TMPG/signalprobe")
echo "$OUT"
echo "$OUT" | grep -q "SENALES_MASCARAS_SIGINFO_OK"

echo "[signaljumpprobe]"
OUT=$(run_guest "$TMPG/signaljumpprobe")
echo "$OUT"
echo "$OUT" | grep -q "SIGLONGJMP_REPETIDO_OK veces=24 internas=12"

echo "[spawnprobe]"
OUT=$(run_guest "$TMPG/spawnprobe")
echo "$OUT"
echo "$OUT" | grep -q "SPAWN_FD_ALTO_OK"
echo "$OUT" | grep -q "SPAWN_SIN_TRUNCAR_OK"

echo "[decmpfs]"
python3 - "$TMPG" << "PYDEC"
import os, struct, sys, zlib
d = sys.argv[1]
# Case 1: type 1 (inline uncompressed)
p1 = os.path.join(d, "f1.bin")
open(p1, "wb").close()
payload1 = b"Hola Tahoe decmpfs Rust tipo 1!"
open(p1 + ":com.apple.decmpfs", "wb").write(b"fpmc" + struct.pack("<IQ", 1, len(payload1)) + payload1)
# Case 2: type 3 (ZLIB compressed inline -> real libcompression compression_decode_buffer!)
p2 = os.path.join(d, "f2.bin")
open(p2, "wb").close()
payload2 = b"Tahoe-on-linux decmpfs zlib Rust test! " * 16
comp2 = zlib.compress(payload2)
open(p2 + ":com.apple.decmpfs", "wb").write(b"fpmc" + struct.pack("<IQ", 3, len(payload2)) + comp2)
# Case 3: type 7 (LZVN attr with 0x06 raw marker)
p3 = os.path.join(d, "f3.bin")
open(p3, "wb").close()
payload3 = b"Bloque LZVN sin comprimir 12345"
open(p3 + ":com.apple.decmpfs", "wb").write(b"fpmc" + struct.pack("<IQ", 7, len(payload3)) + b"\x06" + payload3)
PYDEC
OUT=$(printf "/private/var/tmp/rust-tools-test-%s/f1.bin\n/private/var/tmp/rust-tools-test-%s/f2.bin\n/private/var/tmp/rust-tools-test-%s/f3.bin\n" "$$" "$$" "$$" | run_guest "$TMPG/decmpfs")
echo "$OUT"
echo "$OUT" | grep -q "descomprimidos 3, con error 0"
test "$(cat "$TMPG/f1.bin")" = "Hola Tahoe decmpfs Rust tipo 1!"
python3 -c "import sys; assert open(sys.argv[1],\"rb\").read() == b\"Tahoe-on-linux decmpfs zlib Rust test! \" * 16" "$TMPG/f2.bin"
test "$(cat "$TMPG/f3.bin")" = "Bloque LZVN sin comprimir 12345"
test ! -e "$TMPG/f2.bin:com.apple.decmpfs"
# Error case: bad header -> exit 1 + "con error 1"
touch "$TMPG/bad.bin"
printf "BAD!" > "$TMPG/bad.bin:com.apple.decmpfs"
set +e
OUT_BAD=$(printf "/private/var/tmp/rust-tools-test-%s/bad.bin\n" "$$" | run_guest "$TMPG/decmpfs")
RC_BAD=$?
set -e
echo "decmpfs bad rc=$RC_BAD out=$OUT_BAD"
test "$RC_BAD" -eq 1
echo "$OUT_BAD" | grep -q "con error 1"
echo "RECOVERY_TOOLS_MACOS_RS_OK"

echo "--- 3. Build & test test/run_add_arrays (Rust Vulkan) ---"
cargo test --manifest-path "$WORK/test/run_add_arrays/Cargo.toml"
cargo build --release --manifest-path "$WORK/test/run_add_arrays/Cargo.toml"
BIN_ADD="$WORK/test/run_add_arrays/target/release/run-add-arrays"
set +e
"$BIN_ADD" "$WORK/test/add_arrays.vulkan1.2.spv"
RC_VK=$?
set -e
echo "run-add-arrays vk_rc=$RC_VK"

echo "--- 4. Run test/sud ---"
cargo run --release --locked --manifest-path "$WORK/test/sud/Cargo.toml"
