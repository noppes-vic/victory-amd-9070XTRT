"""Reader for a dump of the ray-tracing memory ("title memory by address").

A dump is written by the diagnostics build with VICTORY_MEMORY_DUMP=<folder>
when a file named `go` appears in that folder (scripts/9070xt: `launch.cmd
trace dump`, then `dump-now.cmd`). The folder then holds:

  arena-<n>.bin   the card's copy of arena n (64 MiB each)
  pages.txt       lines `walked <addr>`  top-level structures traces were given
                        `built <addr> <first frame> <last frame> <times>`
                                       views the structure builder was given to write
                        `packed <addr> <len> <frame>`  packed (static) structures
                        `frame <n>`    the frame of the dump
                        `<page addr> <arena> <offset>`  where each 64 KiB page is

Only pages held in arenas are dumped. Title memory that lies in a title
buffer's own copy (the top-level structures, the size slots) is not in it.

The dump is game-derived data: keep it outside the repository.
"""

import mmap
import os
import struct


class Dump:
    def __init__(self, folder):
        self.folder = folder
        self.pages = {}    # page number -> (arena, offset in the arena)
        self.packed = {}   # address -> length
        self.built = {}    # address -> (first frame, last frame, times named)
        self.walked = []   # top-level structures given to traces
        self.frame = None
        for line in open(os.path.join(folder, 'pages.txt')):
            w = line.split()
            if not w:
                continue
            if w[0] == 'walked':
                self.walked.append(int(w[1], 16))
            elif w[0] == 'packed':
                self.packed[int(w[1], 16)] = int(w[2])
            elif w[0] == 'built':
                self.built[int(w[1], 16)] = tuple(map(int, w[2:5]))
            elif w[0] == 'frame':
                self.frame = int(w[1])
            elif w[0].startswith('0x') and len(w) == 3:
                self.pages[int(w[0], 16) >> 16] = (int(w[1]), int(w[2], 16))
        self._maps = {}

    def _arena(self, n):
        if n not in self._maps:
            f = open(os.path.join(self.folder, f'arena-{n}.bin'), 'rb')
            self._maps[n] = mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ)
        return self._maps[n]

    def has(self, addr):
        """Whether the page holding `addr` is in the dump."""
        return (addr >> 16) in self.pages

    def read(self, addr, n):
        """`n` bytes at title address `addr`, or None if a page is missing."""
        out = b''
        while n > 0:
            page, off = addr >> 16, addr & 0xffff
            k = min(n, 0x10000 - off)
            if page not in self.pages:
                return None
            arena, base = self.pages[page]
            out += self._arena(arena)[base + off: base + off + k]
            addr += k
            n -= k
        return out

    def dw(self, addr, n=1):
        """`n` little-endian dwords at `addr`, or None."""
        b = self.read(addr, 4 * n)
        return None if b is None else list(struct.unpack(f'<{n}I', b))
