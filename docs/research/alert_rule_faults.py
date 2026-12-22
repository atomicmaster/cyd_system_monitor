#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Bucket-level model of ble-churn/1 for docs/research/alert-rule-faults.md.

One step is one bucket: 1 s of BLE Observed Time. Warm-up is taken as complete
with an empty known-set, as in the fixtures. Deterministic (fixed seed).
"""
import math
import random

LOW, MEDIUM, RECOVER, QUIET, HOLD = 100, 200, 40, 120, 120


class Table:
    """256 entries, no eviction except expiry. `mode` picks the variant."""

    def __init__(self, mode):
        self.mode, self.t, self.suspended = mode, {}, False

    def begin(self, now):
        def life(e):
            return 120 if self.mode == "short" and e[2] <= 3 else 600
        self.t = {a: e for a, e in self.t.items() if now - e[1] <= life(e)}
        need = 3 if self.mode == "resighted" else 0
        old = sum(1 for e in self.t.values() if now - e[0] > 60 and e[2] > need)
        self.ambient = old >= 160

    def new(self, a, now):
        e = self.t.get(a)
        if e:
            e[1], e[2] = now, e[2] + 1
            return False
        if len(self.t) < 256:
            self.t[a] = [now, now, 1]
            return True
        self.suspended = self.suspended or self.ambient
        return not self.ambient


class Bloom:
    """Two filters of 2 KiB; the older is cleared every 5 min. Known = in either."""

    BITS, K = 16384, 4

    def __init__(self, _mode):
        self.f, self.suspended = [set(), set()], False

    def begin(self, now):
        if now % 300 == 0:
            self.f = [set(), self.f[0]]

    def new(self, a, now):
        r = random.Random(a)
        bits = [r.randrange(self.BITS) for _ in range(self.K)]
        known = any(all(b in f for b in bits) for f in self.f)
        self.f[0].update(bits)
        return not known


def run(make, sightings, seconds):
    s, buckets, state, held, quiet, log, peak = make(), [], None, 0, 0, [], 0
    for now in range(1, seconds + 1):
        s.begin(now)
        buckets = (buckets + [sum(s.new(a, now) for a in sightings(now))])[-60:]
        if now < 60:
            continue
        n = sum(buckets)
        peak = max(peak, n)
        held = held + 1 if n >= LOW else 0
        ambient = getattr(s, "ambient", False) and len(getattr(s, "t", ())) >= 256
        if state is None and n >= LOW and not ambient:
            state = "Low"
            log.append(f"Low@{now}")
        if state == "Low" and n >= MEDIUM and held >= HOLD:
            state = "Medium"
            log.append(f"Medium@{now}")
        quiet = quiet + 1 if state and n < RECOVER else 0
        if quiet >= QUIET:
            state, quiet = None, 0
            log.append(f"recovered@{now}")
    return " ".join(log) or "no episode", peak


def flood(rate, until=10**9, base=()):
    """`rate` one-shot addresses a minute, over devices each heard every `every` s."""
    def f(now):
        out = [f"x{i}" for i in range((now - 1) * rate // 60, now * rate // 60)] if now <= until else []
        for name, count, every in base:
            out += [f"{name}{i}" for i in range(count) if (now + i * 7) % every == 0]
        return out
    return f


def rotating(count, every, life):
    return lambda now: [f"p{i}g{(now + i * 13) // life}" for i in range(count) if (now + i * 7) % every == 0]


SCENARIOS = [
    ("steady 100 a minute, 20 min", flood(100), 1200),
    ("steady 200 a minute, 20 min", flood(200), 1200),
    ("steady 1,500 a minute, 20 min", flood(1500), 1200),
    ("200 a minute for 10 min, then none; 30 devices", flood(200, 600, [("d", 30, 5)]), 1800),
    ("300 devices, each heard every 30 s", flood(0, 0, [("d", 300, 30)]), 1800),
    ("300 devices, each heard every 150 s", flood(0, 0, [("d", 300, 150)]), 1800),
    ("50 phones rotating every 15 min", rotating(50, 5, 900), 3600),
    ("400 phones rotating every 15 min", rotating(400, 20, 900), 3600),
]
DESIGNS = [
    ("as written", lambda: Table("now")),
    ("short expiry", lambda: Table("short")),
    ("re-sighted ambient", lambda: Table("resighted")),
    ("two Bloom filters", lambda: Bloom("")),
]

if __name__ == "__main__":
    for title, sightings, seconds in SCENARIOS:
        print(title)
        for name, make in DESIGNS:
            result, peak = run(make, sightings, seconds)
            print(f"  {name:20} peak N {peak:5}  {result}")
    print("deauth-rate/1 windows needed for 2,000 ms, by dwell and observed time")
    for planned in (50, 100, 205, 400):
        worst = (planned + 1) // 2
        print(f"  planned {planned} ms: full {math.ceil(2000 / planned)}, at half {math.ceil(2000 / worst)}")
