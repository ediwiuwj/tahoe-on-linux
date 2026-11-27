import subprocess
cmd = r'''
set -e
export PATH="$HOME/.cargo/bin:$PATH"
echo "=== Recovery root check ==="
ls -la /content/reextraccion-final-afmfr9lj | head -n 25
ls -la /content/reextraccion-final-afmfr9lj/tmp /content/reextraccion-final-afmfr9lj/etc/hosts || true
echo "=== ld64 / rustup targets / vulkan ==="
which ld64.lld lld rust-lld 2>&1 || true
find /usr /root/.rustup -name 'ld64.lld' -o -name 'rust-lld' 2>/dev/null | head -n 10 || true
rustup target list --installed 2>&1 || true
dpkg -l '*vulkan*' 2>/dev/null | grep ^ii || true
'''
p = subprocess.run(['bash', '-lc', cmd], capture_output=True, text=True)
print(p.stdout)
if p.stderr:
    print("STDERR:", p.stderr)
