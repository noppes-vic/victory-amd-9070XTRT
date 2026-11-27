"""Copy the shader containers runs used, by name, out of the pipeline book.

    python extract_shaders.py <pipeline cache folder> shader-info.txt <regex> <out folder>
    victory.exe shader-info --disasm <out folder> > disasm.txt

known-shaders.bin in the pipeline cache folder (runs with
VICTORY_PIPELINE_BOOK=1) holds every container runs made a pipeline from:
records of a stage byte, the 32-byte BLAKE3 hash, a u32 length and the bytes.
This writes those whose name (from `shader-info -v`, see bad_pipelines.py)
matches <regex> to <out folder>, one file each, for `shader-info --disasm` or
`translate --validate --pipelines --list`. For instance the ray-tracing and
lighting programs:

  'Raytrac|ScreenProbe|Irradiance|RadianceCache|TemporalResolve|CacheScreenSpace|LuxCompression'

The containers are the title's code: keep <out folder> outside the repository.
"""

import os
import re
import sys


def main(folder, listing, pattern, out):
    names = {}
    for line in open(listing, encoding='utf-8', errors='replace'):
        m = re.search(r' (\S+) #([0-9a-f]{16}):', line)
        if m:
            names.setdefault(m[2], m[1])
    want = re.compile(pattern)
    os.makedirs(out, exist_ok=True)
    kinds = {}
    with open(os.path.join(folder, 'known-shaders.bin'), 'rb') as f:
        while True:
            head = f.read(37)
            if len(head) < 37:
                break
            size = int.from_bytes(head[33:37], 'little')
            body = f.read(size)
            h = head[1:33].hex()[:16]
            name = names.get(h, '')
            if not want.search(name):
                continue
            short = re.sub(r'_[0-9a-f]{8}_Wrapped$', '', name).replace(':', '__')
            kinds[short.split('__')[-1]] = kinds.get(short.split('__')[-1], 0) + 1
            open(os.path.join(out, f"{short}_{h}.bin"), 'wb').write(body)
    print(f"{sum(kinds.values())} containers written to {out}")
    for k, v in sorted(kinds.items(), key=lambda x: -x[1])[:30]:
        print(f"  {v:5d} {k}")


if __name__ == '__main__':
    if len(sys.argv) != 5:
        sys.exit(__doc__)
    main(*sys.argv[1:])
