#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""The council's replacements for the ble-churn/1 known-set, on the same traffic.

Companion to alert_rule_faults.py (same bucket model: one step is 1 s of BLE
Observed Time). Built by the runner from each member's written rule text.
`true` is the exact count of addresses not heard in the last 10 minutes, so
"over" shows how far a design ever counts above it. Deterministic.
"""
import hashlib
from multiprocessing import Pool

LOW, MEDIUM, RECOVER, QUIET, HOLD, PAUSE = 100, 200, 40, 120, 120, 600


def hashes(a, n, bits):
    h = hashlib.blake2b(a.encode(), key=b"boot", digest_size=16).digest()
    x, y = int.from_bytes(h[:8], "little"), int.from_bytes(h[8:], "little") | 1
    return [(x + i * y >> 7) % bits for i in range(n)]


class Filter:
    def __init__(self, bits, k):
        self.b, self.bits, self.k, self.ones = bytearray(bits), bits, k, 0

    def has(self, a):
        return all(self.b[i] for i in hashes(a, self.k, self.bits))

    def add(self, a):
        for i in hashes(a, self.k, self.bits):
            self.ones += not self.b[i]
            self.b[i] = 1


class LowerBoundBloom:
    """Fable: two 2 KiB filters. More than half full: may open, never quiet. ~4.4 KB."""

    def __init__(self):
        self.f = [Filter(16384, 4), Filter(16384, 4)]

    def begin(self, now, warm):
        if now % 300 == 1 and now > 1:
            self.f = [Filter(16384, 4), self.f[0]]

    def sight(self, a, now):
        known = self.f[0].has(a) or self.f[1].has(a)
        self.f[0].add(a)
        return (not known, not known)

    def flags(self):  # (opening suspended, quiet withheld)
        return False, any(f.ones > 8192 for f in self.f)


class ThreeFilters:
    """Fable's rule with Astra's third filter: remembers 10 to 15 min, not 5 to 10."""

    BYTES = 2048

    def __init__(self):
        self.f = [self.empty() for _ in range(3)]

    def empty(self):
        return Filter(self.BYTES * 8, 4)

    def begin(self, now, warm):
        if now % 300 == 1 and now > 1:
            self.f = [self.empty(), *self.f[:2]]

    def sight(self, a, now):
        known = any(f.has(a) for f in self.f)
        self.f[0].add(a)
        return (not known, not known)

    def flags(self):
        return False, any(f.ones > self.BYTES * 4 for f in self.f)


class ThreeSmallFilters(ThreeFilters):
    BYTES = 1360


class GuardedBloom:
    """Neon: the same filters capped at 45%, a 60 s overflow pair, suspension if ambient. ~5.7 KB."""

    def __init__(self):
        self.f, self.amb = [Filter(16384, 4), Filter(16384, 4)], [False, False]
        self.r = [Filter(2048, 3), Filter(2048, 3)]
        self.fresh = self.again = 0
        self.warm = False

    def begin(self, now, warm):
        self.warm = warm
        if now % 300 == 1 and now > 1:
            self.f, self.amb = [Filter(16384, 4), self.f[0]], [False, self.amb[0]]
            self.fresh = self.again = 0
        if now % 60 == 1 and now > 1:
            self.r = [Filter(2048, 3), self.r[0]]

    def sight(self, a, now):
        capped = self.f[0].ones >= 7372
        if self.f[0].has(a):
            return False, False
        old = self.f[1].has(a)
        if not capped:
            self.f[0].add(a)
            self.again += old
            self.fresh += not old
            if self.f[0].ones >= 7372:
                self.amb[0] = self.warm or self.again >= self.fresh
            return not old, not old
        if old or self.r[0].has(a) or self.r[1].has(a):
            return False, False
        if self.r[0].ones < 1024:
            self.r[0].add(a)
        return True, True

    def flags(self):
        return any(self.amb), any(f.ones >= 7372 for f in self.f)


class TwoBounds:
    """Astra: exact 600-entry cache, eviction bitmaps; opens on L, quiet on U. ~9.1 KB."""

    def __init__(self):
        self.c, self.gone, self.epoch = {}, {}, 0

    def begin(self, now, warm):
        epoch = (now - 1) // 300
        if epoch != self.epoch:
            self.epoch = epoch
            self.gone = {e: b for e, b in self.gone.items() if e >= epoch - 2}
            self.c = {a: t for a, t in self.c.items() if (t - 1) // 300 >= epoch - 2}

    def sight(self, a, now):
        if a in self.c:
            del self.c[a]  # re-inserted below: dict order is recency
            self.c[a] = now
            return False, False
        bit = hashes(a, 1, 8192)[0]
        low = not any(b[bit] for b in self.gone.values())
        if len(self.c) >= 600:
            old = next(iter(self.c))
            e = (self.c.pop(old) - 1) // 300
            self.gone.setdefault(e, bytearray(8192))[hashes(old, 1, 8192)[0]] = 1
        self.c[a] = now
        return low, True

    def flags(self):
        return False, False


def run(make, sightings, seconds, warm):
    s, b, state, held, quiet, paused, log, over, last = make(), [], None, 0, 0, 0, [], 0, {}
    for now in range(1, seconds + 1):
        s.begin(now, now <= warm)
        low = up = true = 0
        for a in sightings(now):
            true += now - last.get(a, -10**9) > 600
            last[a] = now
            l, u = s.sight(a, now)
            low, up = low + l, up + u
        if now <= warm:
            continue
        b = (b + [(low, up, true, s.flags()[1])])[-60:]
        if len(b) < 60:
            continue
        L, U, T = (sum(x[i] for x in b) for i in range(3))
        over = max(over, L - T)
        suspended, withheld = s.flags()[0], any(x[3] for x in b)
        if state is None and L >= LOW and not suspended:
            state, held, quiet = "Low", 0, 0
            log.append(f"Low {now}" + ("" if T >= LOW else " FALSE"))
        if not state:
            continue
        held = held + 1 if L >= LOW else 0
        if state == "Low" and L >= MEDIUM and held >= HOLD:
            state = "Medium"
            log.append(f"Medium {now}" + ("" if T >= MEDIUM else f" FALSE (true {T})"))
        if U >= RECOVER:
            quiet = paused = 0
        elif withheld:
            paused += 1
            quiet = 0 if paused > PAUSE else quiet
        else:
            quiet, paused = quiet + 1, 0
        if quiet >= QUIET:
            state = None
            log.append(f"recovered {now}" + ("" if T < RECOVER else f" FALSE (true {T})"))
    return (", ".join(log[:6]) or "no episode") + (f", {len(log) - 6} more" if len(log) > 6 else ""), over


def flood(rate, start=1, until=10**9, reps=1, tag="x"):
    def f(now):
        if not start <= now <= until:
            return []
        t = now - start
        return [f"{tag}{i}" for i in range(t * rate // 60, (t + 1) * rate // 60) for _ in range(reps)]
    return f


def crowd(n, every, start=1, until=10**9, tag="d"):
    return lambda now: [f"{tag}{i}" for i in range(-(now * 1) % every, n, every)] if start <= now <= until else []


def phones(n, every, life):
    return lambda now: [f"p{i}g{(now + i * 13) // life}" for i in range(-now % every, n, every)]


def cyclic(n, per_s):
    return lambda now: [f"c{(now * per_s + i) % n}" for i in range(per_s)]


def pool(grow, resend):
    def f(now):
        n = now * grow // 60
        return [f"q{i}" for i in range((now - 1) * grow // 60, n)] + [f"q{i}" for i in range(-now % resend, n, resend)]
    return f


def mix(*fs):
    return lambda now: [a for f in fs for a in f(now)]


SCENARIOS = {
    "100 a minute, 20 min": (flood(100), 1200, 0),
    "200 a minute, 60 min": (flood(200), 3600, 0),
    "200 a minute, 4 reports each": (flood(200, reps=4), 1200, 0),
    "200 a minute from boot": (flood(200), 2400, 300),
    "200 a minute for 10 min, 30 devices": (mix(flood(200, until=600), crowd(30, 5)), 1800, 0),
    "6,000 a minute for 20 min": (mix(flood(6000, until=1200), crowd(30, 5)), 2400, 0),
    "12,000 a minute for 20 min": (mix(flood(12000, until=1200), crowd(30, 5)), 2400, 0),
    "300 devices arrive, heard every 150 s": (crowd(300, 150), 1800, 0),
    "400 phones rotating": (phones(400, 20, 900), 5400, 300),
    "1,000 devices arrive, stay 20 min": (mix(crowd(1000, 30, until=1200), crowd(30, 5, tag="r")), 2400, 0),
    "5,000 devices arrive, stay 20 min": (mix(crowd(5000, 30, until=1200), crowd(30, 5, tag="r")), 2400, 0),
    "5,000 devices from boot": (crowd(5000, 30), 1800, 300),
    "601 addresses cycled, 10 a second": (cyclic(601, 10), 3600, 0),
    "5,000 devices from boot, 1,500 a minute at 900": (mix(crowd(5000, 30), flood(1500, 900)), 2400, 300),
    "burst at boot, then 200 a minute": (mix(flood(30000, 200, 230, tag="b"), flood(200, 301)), 2400, 300),
    "boot burst repeated every 300 s, 200 a minute": (
        mix(*[flood(30000, 200 + 300 * i, 210 + 300 * i, tag=f"b{i}_") for i in range(12)], flood(200, 301)), 3600, 300),
    "slow pool 99 a minute, then 200 a minute": (mix(pool(99, 240), flood(200, 3000)), 4200, 0),
    "1,000 devices, each heard every 450 s": (crowd(1000, 450), 3600, 0),
    "400 phones, 200 a minute from 900 to 1500": (mix(phones(400, 20, 900), flood(200, 900, 1500)), 5400, 300),
}
DESIGNS = [("Astra", TwoBounds), ("Neon", GuardedBloom), ("Fable", LowerBoundBloom),
           ("3x2048", ThreeFilters), ("3x1360", ThreeSmallFilters)]


def job(k):
    title, name = k
    f, secs, warm = SCENARIOS[title]
    return run(dict(DESIGNS)[name], f, secs, warm)


if __name__ == "__main__":
    keys = [(t, n) for t in SCENARIOS for n, _ in DESIGNS]
    with Pool(6) as p:
        out = dict(zip(keys, p.map(job, keys, chunksize=1)))
    for t in SCENARIOS:
        print(t)
        for n, _ in DESIGNS:
            r, over = out[t, n]
            print(f"  {n:6} {r}" + (f"  [over by up to {over}]" if over > 2 else ""))
