"""Summarise the size-slot watch of a trace run by call path.

The diagnostics build with VICTORY_BVH_TRACE=1 puts hardware watchpoints on
the first four slots the title asks structures' compacted sizes into
(crates/victory-gpu/src/memory.rs, `trace::watch`) and logs every read or
write of them:

  bvh trace: path <n>: <who> <- <who> <- ...        (each call path once)
  bvh trace: frame F: slot S touched in frame T by <who> (thread X, path n), holds V

<who> is `title <base>+<offset>` for the title's own code (its images are
mapped by our loader) or `layer <base>+<offset>` for ours and the system's.

Three steps (the offsets need the build's PDB, which is not in the log):

  1. python watch_paths.py <run log> --offsets offsets.txt
  2. powershell -File resolve.ps1 -Exe <target\\diag\\victory.exe of that build>
         -OffsFile offsets.txt -Out symbols.txt
  3. python watch_paths.py <run log> --symbols symbols.txt

Without --symbols it prints the raw offsets. The result of the runs in
docs/rt-9070xt.md: no hit by title code at all; the layer's refresh of the
slots' buffer from title memory (`memory::small` -> `Shadow::refresh`, run at
submission) and the landing of the card's answers.
"""

import collections
import re
import sys


def read_log(path):
    paths, hits, by = {}, collections.Counter(), collections.Counter()
    for line in open(path, encoding='utf-8', errors='replace'):
        line = re.sub(r'\x1b\[[0-9;]*m', '', line)
        m = re.search(r'bvh trace: path (\d+): (.*)$', line)
        if m:
            paths[int(m[1])] = re.findall(r'\+(0x[0-9a-f]+)', m[2])
            continue
        m = re.search(r'touched in frame \d+ by (\w+) \S+ \(thread \d+, path (\d+)\)', line)
        if m:
            hits[int(m[2])] += 1
            by[m[1]] += 1
    return paths, hits, by


def short(sym, offset):
    s = sym.get(offset, offset)
    name, _, at = s.partition('  @')
    for _ in range(3):
        name = re.sub(r'<[^<>]*>', '', name)
    name = name.replace('victory_gpu::', '').replace('victory_hle::', 'hle::')
    return f"{name}  ({at.replace(chr(92), '/').split('/')[-1]})" if at else name


def main(argv):
    if len(argv) < 2:
        sys.exit(__doc__)
    paths, hits, by = read_log(argv[1])
    print(f"{sum(hits.values())} hits; by whose code: {dict(by)}")
    if '--offsets' in argv:
        out = argv[argv.index('--offsets') + 1]
        offsets = sorted({o for p in paths.values() for o in p})
        open(out, 'w').write('\n'.join(offsets) + '\n')
        print(f"{len(offsets)} offsets written to {out}")
        return
    sym = {}
    if '--symbols' in argv:
        for line in open(argv[argv.index('--symbols') + 1], encoding='utf-8', errors='replace'):
            w = line.rstrip('\n').split(' ', 1)
            if len(w) == 2:
                sym[w[0]] = w[1]
    for p, n in hits.most_common():
        print(f"== path {p}: {n} hits")
        for o in paths.get(p, [])[:8]:
            print('     ', short(sym, o)[:150])


if __name__ == '__main__':
    main(sys.argv)
