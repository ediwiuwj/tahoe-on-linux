import subprocess
cmd = r'''
set -e
uname -a
free -h
echo "=== /content ==="
ls -la /content
echo "=== /tmp ==="
ls -la /tmp | head -n 40
echo "=== tools ==="
export PATH="$HOME/.cargo/bin:$PATH"
which cargo rustc clang gcc python3 || true
rustc --version || true
cargo --version || true
clang --version | head -n 1 || true
echo "=== recovery / tahoe dirs ==="
find /content /root -maxdepth 3 \( -iname '*tahoe*' -o -iname '*recovery*' -o -iname '*xnu*' \) 2>/dev/null | head -n 50
'''
p = subprocess.run(['bash', '-lc', cmd], capture_output=True, text=True)
print(p.stdout)
if p.stderr:
    print("STDERR:", p.stderr)
