"""Compares `mdir -/ -a` output with `fatcheck list`: path, alias, size.

Used by roundtrip.sh. Exits 1 if the two disagree.
"""
import re, sys
def parse_mdir(path):
    out = set(); d = None
    for line in open(path, encoding='utf-8', errors='replace'):
        line = line.rstrip('\n')
        m = re.match(r'Directory for ::/?(.*)$', line)
        if m: d = m.group(1); continue
        m = re.match(r'^(.{8}) (.{3}) +(\d+|<DIR>) +\S+ +\d+:\d+ ?(.*)$', line)
        if not m or d is None: continue
        base, ext, size, long = m.group(1).rstrip(), m.group(2).rstrip(), m.group(3), m.group(4).strip()
        if base in ('.', '..'): continue
        alias = base + ('.' + ext if ext else '')
        name = long or alias
        out.add(((d + '/' if d else '') + name, alias, size))
    return out
def parse_ours(path):
    return {tuple(l.rstrip('\n').split('\t')) for l in open(path, encoding='utf-8')}
a, b = parse_mdir(sys.argv[1]), parse_ours(sys.argv[2])
print(len(a), 'from mtools,', len(b), 'from fat.rs')
for x in sorted(a - b): print('  only mtools:', x)
for x in sorted(b - a): print('  only fat.rs:', x)
print('IDENTICAL' if a == b else 'DIFFERENT')
sys.exit(0 if a == b else 1)
