"""Timeline of the structure builder's compacted-size requests in a trace run.

    python trace_sizes.py <run log>

Reads the `bvh trace:` lines of a diagnostics run with VICTORY_BVH_TRACE=1
(crates/victory-gpu/src/memory.rs, `trace`):

  frame F list L: asks mode 1 of <structure> to <slot>, there <old value>
  frame F: list L submitted, it asks the size of <structure> (asked in A)
  frame F: size of <structure> at <slot> asked in A: <old> -> <new>      (landed)
  frame F list L: copies <from> to <to> ..., slot now Some((<slot>, <value>))

and prints, per request, how many frames later it was submitted and landed in
title memory, and for copies of a structure whose size was asked, what the
slot held when the copy was recorded.

Read with care: the title does not read these slots on the processor at all
(the slot watch, watch_paths.py), so "slot now" is what title memory held,
not necessarily what the title used. What it showed is that title memory
holds another structure's size most of the time, a frame behind the card.
"""

import collections
import re
import sys


def main(path):
    asks, subs, lands, copies = [], {}, {}, []
    for line in open(path, encoding='utf-8', errors='replace'):
        if 'bvh trace: ' not in line:
            continue
        t = re.sub(r'\x1b\[[0-9;]*m', '', line.split('bvh trace: ', 1)[1].strip())
        m = re.match(r'frame (\d+) list (\w+): asks mode 1 of (0x\w+) to (0x\w+), there (0x\w+)', t)
        if m:
            asks.append((int(m[1]), int(m[3], 16), int(m[4], 16)))
            continue
        m = re.match(r'frame (\d+): list (\w+) submitted, it asks the size of (0x\w+) \(asked in (\d+)\)', t)
        if m:
            subs.setdefault((int(m[3], 16), int(m[4])), int(m[1]))
            continue
        m = re.match(r'frame (\d+): size of (0x\w+) at (0x\w+) asked in (\d+): (0x\w+) -> (0x\w+)', t)
        if m:
            lands[(int(m[2], 16), int(m[4]))] = (int(m[1]), int(m[6], 16))
            continue
        m = re.match(r'frame (\d+) list (\w+): copies (0x\w+) to (0x\w+) constants .*slot now (.*)$', t)
        if m:
            mm = re.search(r'\(\(?(?:0x)?([0-9a-f]+), (?:0x)?([0-9a-f]+)\)', m[5])
            copies.append((int(m[1]), int(m[3], 16), int(m[4], 16), int(mm[2], 16) if mm else None))
    print(f"requests {len(asks)}, submit records {len(subs)}, landed {len(lands)}, copies {len(copies)}")
    print("submitted, frames after the request:", dict(sorted(collections.Counter(
        subs[(s, f)] - f for f, s, _ in asks if (s, f) in subs).items())))
    print("landed in title memory, frames after:", dict(sorted(collections.Counter(
        lands[(s, f)][0] - f for f, s, _ in asks if (s, f) in lands).items())))
    asked = collections.defaultdict(list)
    for f, s, _ in asks:
        asked[s].append(f)
    right = wrong = late = 0
    delays = collections.Counter()
    for cf, src, _, v in copies:
        fs = [f for f in asked.get(src, []) if f <= cf]
        if not fs:
            continue
        af = max(fs)
        delays[cf - af] += 1
        true = lands.get((src, af))
        if true is None or v is None:
            continue
        if cf < true[0]:
            late += 1
        if v == true[1]:
            right += 1
        else:
            wrong += 1
    print("copies of asked structures, frames after the request:", dict(sorted(delays.items())))
    print(f"title memory held that structure's size when the copy was recorded: {right}; another value: {wrong}")
    print(f"copies recorded before the size had landed at all: {late}")


if __name__ == '__main__':
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    main(sys.argv[1])
