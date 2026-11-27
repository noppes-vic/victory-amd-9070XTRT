"""Walk the ray-tracing structures in a memory dump and report their health.

    python walk_rt.py <dump folder>

For every top-level structure the traces were given (`walked` in pages.txt)
it reads the instance records, follows each to its bottom-level structure,
and walks that structure from its root, checking every node and child
pointer against the structure's own size (from its header) and against the
dumped memory. Structures are classed as static (`packed` in pages.txt:
shipped packed, unpacked on the card once) or per-frame (`built`: the
builder's output, rebuilt and compacted by the title).

Formats (docs/fork-ray-tracing.md, crates/victory-shader/src/bvh.rs):
  header (64 bytes): dword 0 = version 6 | marks << 16 (0x8000 bottom level,
    0x4 compacted, 0x2 rehydrated, 0x100 still packed), dword 1 = size in
    64-byte nodes (less one), dword 3 = element count, dword 12 = root
    pointer, dword 13 = offset of the elements.
  instance record (128 bytes, top level): dword 14 = root pointer of its
    structure (bit 30 set for static ones), dword 15 = the structure's
    address in 256-byte units.
  node pointer: low 3 bits the kind (0-3 triangle, 4 box16, 5 box32,
    6 instance, 7 procedural), node at (pointer >> 3) << 6 past the base.

Caveat: not every record in the instance array decodes this way. In one
dump, 669 records pointed at one shared object without a header, and some
records carried other flags in dwords 12-13; "bad version" counts include
such records, so treat them as an upper bound, not as damage. The count of
pointers past their structure, on structures whose header is valid, is the
reliable measure (docs/rt-9070xt.md).
"""

import collections
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from dumpmem import Dump  # noqa: E402

NONE = 0xffffffff


def walk(d, blas, root):
    """Counts for one bottom-level structure walked from `root`."""
    r = collections.Counter()
    h = d.dw(blas, 16)
    if h is None:
        r['header unreadable'] += 1
        return r
    if (h[0] & 0xffff) != 6:
        r['bad version'] += 1
        return r
    r['marks %04x' % (h[0] >> 16)] += 1
    length = (h[1] + 1) * 64
    stack, seen = [root], set()
    while stack and len(seen) < 200000:
        p = stack.pop()
        if p == NONE:
            continue
        kind, off = p & 7, (p >> 3) << 6
        if off >= length:
            r['pointer past the structure'] += 1
            continue
        a = blas + off
        if a in seen:
            continue
        seen.add(a)
        if kind in (4, 5):
            node = d.dw(a, 4)
            if node is None:
                r['node page missing'] += 1
                continue
            r['box16' if kind == 4 else 'box32'] += 1
            stack.extend(c for c in node if c != NONE)
        elif kind < 4:
            r['triangle' if d.has(a) else 'triangle page missing'] += 1
        else:
            r[f'kind {kind} inside a bottom level'] += 1
    r['nodes visited'] = len(seen)
    return r


def main(folder):
    d = Dump(folder)
    print(f"dump of frame {d.frame}: {len(d.pages)} pages, {len(d.walked)} top levels, "
          f"{len(d.packed)} packed, {len(d.built)} built")
    for t in d.walked:
        h = d.dw(t, 16)
        if h is None:
            print(f"top level {t:#x}: not in the dump (lies in a buffer copy)")
            continue
        count, elements = h[3], t + h[13]
        targets = collections.defaultdict(int)
        for k in range(count):
            inst = d.dw(elements + 128 * k, 16)
            if inst is not None:
                targets[(inst[15] << 8, inst[14] & ~(1 << 30))] += 1
        print(f"top level {t:#x}: {count} records -> {len(targets)} distinct structures")
        total, kinds = collections.Counter(), collections.Counter()
        for (blas, root), _ in targets.items():
            kind = 'static' if blas in d.packed else ('per-frame' if blas in d.built else 'other')
            kinds[kind] += 1
            for name, v in walk(d, blas, root).items():
                if not name.startswith('marks'):
                    total[f'{kind}: {name}'] += v
        print("   structures by kind:", dict(kinds))
        for name, v in sorted(total.items()):
            print(f"   {name:50s} {v}")
        for kind in ('static', 'per-frame'):
            visited, past = total[f'{kind}: nodes visited'], total[f'{kind}: pointer past the structure']
            if visited:
                print(f"   {kind}: pointers past their structure per node visited: {100 * past / visited:.2f} %")


if __name__ == '__main__':
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    main(sys.argv[1])
