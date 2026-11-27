"""Compare light-probe recordings (VICTORY_LIGHT_PROBE) of several runs.

    python light.py [--window <seconds>] <run-light.csv> [<run-light.csv> ...]

The probe (crates/victory-gpu/src/lightprobe.rs; scripts/9070xt `launch.cmd
probe`) writes one line a frame: the title's average luminance (avg0..avg3),
its exposure (exp, logexp, target) and more. For each file this prints the
range of each value, the frame-to-frame jumps of avg0 by more than 1.5x, and
the median of avg2 (the bright end of the picture) per time window, so runs
over the same route can be lined up (same scenes, same order).

What it showed (docs/rt-9070xt.md): exposure is fixed (-5.5) with and without
ray tracing, so the flares are not eye adaptation; with ray tracing avg2 is
10-30 times higher in the same rooms.
"""

import csv
import os
import statistics as st
import sys


def rows_of(path):
    # The last line of a run that was closed may be cut short.
    return [r for r in csv.DictReader(open(path))
            if None not in r.values() and all(v != '' for v in r.values())]


def main(argv):
    window = 20.0
    if '--window' in argv:
        i = argv.index('--window')
        window = float(argv[i + 1])
        del argv[i:i + 2]
    if len(argv) < 2:
        sys.exit(__doc__)
    for path in argv[1:]:
        rows = rows_of(path)
        if not rows:
            print(f"== {os.path.basename(path)}: no complete lines")
            continue
        col = lambda k: [float(r[k]) for r in rows]  # noqa: E731
        print(f"== {os.path.basename(path)}: {len(rows)} frames")
        for name in ('avg0', 'avg1', 'avg2', 'logexp', 'target', 'exp'):
            v = col(name)
            print(f"   {name:7s} min {min(v):12.4f}  median {st.median(v):12.4f}  max {max(v):12.4f}")
        a0 = col('avg0')
        ups = sum(1 for i in range(1, len(a0)) if a0[i - 1] > 0 and a0[i] / a0[i - 1] > 1.5)
        print(f"   avg0 up more than 1.5x from one frame to the next: {ups}")
        t0, wins = float(rows[0]['ms']), {}
        for r in rows:
            wins.setdefault(int((float(r['ms']) - t0) // (window * 1000)), []).append(float(r['avg2']))
        print(f"   median avg2 per {window:g} s: " + '  '.join(f"{st.median(wins[k]):.0f}" for k in sorted(wins)))


if __name__ == '__main__':
    main(list(sys.argv))
