"""Name the shaders of the pipelines on the crash list (warm-bad.txt).

    victory.exe shader-info -v <game>\\shaders.rpf <game>\\<title exe> > shader-info.txt
    python bad_pipelines.py <pipeline cache folder> shader-info.txt

The pipeline cache folder is <cache>\\pipelines (%LOCALAPPDATA%\\victory\\cache
\\pipelines by default). Pipelines the driver's compiler crashed on are listed
in its warm-bad.txt by key and never made again; the key does not depend on
the translation, so a translator fix does not take them off the list by
itself. This prints, for each listed key, its shaders and their names from
`shader-info -v` (the 16 hex digits are the first of the BLAKE3 hash of the
container, as the logs name shaders).

known-pipelines.bin (written by runs with VICTORY_PIPELINE_BOOK=1): records of
a u32 length, then 16 bytes of key, a shader count, and per shader a stage
byte and the 32-byte BLAKE3 hash of its container.

To try listed pipelines again in processes of their own (a crash costs one
process): VICTORY_WARM_KEYS=<file of keys> victory.exe warm. Then take the
keys that were made off warm-bad.txt.
"""

import os
import re
import struct
import sys


def main(folder, listing):
    bad = {}
    for line in open(os.path.join(folder, 'warm-bad.txt'), encoding='utf-8', errors='replace'):
        w = line.split(None, 1)
        if w and not w[0].startswith('#'):
            bad[w[0]] = w[1].strip() if len(w) > 1 else ''
    names = {}
    for line in open(listing, encoding='utf-8', errors='replace'):
        m = re.search(r' (\S+) #([0-9a-f]{16}):', line)
        if m:
            names.setdefault(m[2], re.sub(r'_[0-9a-f]{8}_Wrapped$', '', m[1]))
    data = open(os.path.join(folder, 'known-pipelines.bin'), 'rb').read()
    at = found = 0
    while at + 4 <= len(data):
        size = struct.unpack_from('<I', data, at)[0]
        entry = data[at + 4: at + 4 + size]
        at += 4 + size
        key = entry[:16].hex()
        if key not in bad:
            continue
        found += 1
        print(f"{key}  [{bad[key]}]")
        for i in range(entry[16]):
            o = 17 + 33 * i
            h = entry[o + 1: o + 33].hex()[:16]
            print(f"    {h} {names.get(h, '?')}")
    print(f"{found} of {len(bad)} listed pipelines found in known-pipelines.bin")


if __name__ == '__main__':
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    main(sys.argv[1], sys.argv[2])
