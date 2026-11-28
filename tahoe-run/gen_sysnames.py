#!/usr/bin/env python3
"""Genera sysnames.h (C) o sysnames.rs (Rust) con los nombres de las syscalls BSD
y de las trampas Mach extraídos de un árbol fuente de XNU de Apple.

Uso:
  gen_sysnames.py <xnu>          > sysnames.h
  gen_sysnames.py --rust <xnu>   > sysnames.rs
"""
import re
import sys

rust_mode = False
args = sys.argv[1:]
if any(a in ('-h', '--help') for a in args):
    print((__doc__ or '').strip())
    sys.exit(0)
if args and args[0] == '--rust':
    rust_mode = True
    args = args[1:]

if not args:
    sys.exit('uso: gen_sysnames.py [--rust] <xnu>')

xnu = args[0]
bsd = {}
for line in open(f'{xnu}/bsd/kern/syscalls.master'):
    g = re.match(r'^(\d+)\s+\S+\s+\S+\s+\{\s*(.*?)\s*\}', line)
    if g:
        m = re.search(r'(\w+)\s*\(', g.group(2))
        if m:
            n = int(g.group(1))
            # algunas syscalls aparecen dos veces (con y sin #if): quedarse con la que no es enosys
            if n not in bsd or bsd[n] in ('enosys', 'nosys'):
                bsd[n] = m.group(1)

src = open(f'{xnu}/osfmk/kern/syscall_sw.c').read()
src = src[src.index('mach_trap_table'):]
mach = {int(n): v for n, v in re.findall(r'/\*\s*(\d+)\s*\*/\s*MACH_TRAP\(\s*(\w+)', src)}

bsd_n = max(bsd) + 1
mach_n = max(mach) + 1

if rust_mode:
    print('// Generado por gen_sysnames.py --rust a partir de XNU. No editar.')
    print(f'pub const BSD_NAMES_N: usize = {bsd_n};')
    print(f'pub const MACH_NAMES_N: usize = {mach_n};')
    print()
    print('pub fn bsd_name(num: usize) -> Option<&\'static core::ffi::CStr> {')
    print('    match num {')
    for n in sorted(bsd):
        print(f'        {n} => Some(c"{bsd[n]}"),')
    print('        _ => None,')
    print('    }')
    print('}')
    print()
    print('pub fn mach_name(num: usize) -> Option<&\'static core::ffi::CStr> {')
    print('    match num {')
    for n in sorted(mach):
        print(f'        {n} => Some(c"{mach[n]}"),')
    print('        _ => None,')
    print('    }')
    print('}')
else:
    print('// Generado por gen_sysnames.py a partir de XNU. No editar.')
    print(f'#define BSD_NAMES_N {bsd_n}')
    print('static const char* const bsd_names[BSD_NAMES_N] = {')
    for n in sorted(bsd):
        print(f'\t[{n}] = "{bsd[n]}",')
    print('};')
    print(f'#define MACH_NAMES_N {mach_n}')
    print('static const char* const mach_names[MACH_NAMES_N] = {')
    for n in sorted(mach):
        print(f'\t[{n}] = "{mach[n]}",')
    print('};')
