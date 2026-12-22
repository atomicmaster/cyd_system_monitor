<!-- SPDX-License-Identifier: CC-BY-SA-4.0 -->

# Alert rule faults: options

**Status:** answered by the council on 2026-12-22, [recommendation](#recommendation) accepted by the owner the same day. [alert-rules.md](../alert-rules.md) now follows it; the faults and "as written" below describe the text before that. The options are listed in no order of preference.

All three faults are in rules nobody has built yet (TB12, TB14, TB15). Every threshold in those rules is still a candidate. This page is about the logic and the state it needs, not about the thresholds.

## Fault 1: `ble-churn/1` declares recovery during a flood

The known-set holds 256 addresses for 10 minutes each (§4.2). A steady flood of one-shot addresses fills it, and its own entries turn 60 s old. The rule then takes them for ambient devices, stops counting new addresses, and sees N fall below the recovery threshold.

[alert_rule_faults.py](alert_rule_faults.py) models the rule one bucket at a time. Times are seconds of Observed Time after warm-up.

| Scenario | As written | A. Short expiry | B. Re-sighted ambient | C. Two Bloom filters |
| --- | --- | --- | --- | --- |
| 100 new a minute, for 20 min | Low 60, **recovered 312**, Low 662, **recovered 914** | Low 60 | Low 60 | Low 60 |
| 200 new a minute, for 20 min | Low 60, **recovered 276**, Low 632, **recovered 878** | Low 60, Medium 183 | Low 60, Medium 179 | Low 60, Medium 179 |
| 1,500 new a minute, for 20 min | Low 60, **recovered 245**, Low 605, **recovered 846** | Low 60, Medium 179 | Low 60, Medium 179 | Low 60, Medium 179 |
| 200 a minute for 10 min, then none, 30 devices around | Low 60, **recovered 267** | Medium 183, recovered 752 | Medium 179, recovered 768 | Medium 179, recovered 768 |
| 300 devices arrive, each heard every 30 s | Low 60, recovered 236 | Low 60, recovered 236 | Low 60, recovered 266 | Low 60, recovered 206 |
| 300 devices arrive, each heard every 150 s | Low 60, recovered 300 | Low 60, **never recovers** | Low 60, recovered 610 | Low 60, recovered 310 |
| 50 phones, new address every 15 min | none | none | none | none |
| 400 phones, new address every 15 min | Low 60, recovered 238 | Low 60, recovered 238 | Low 60, recovered 238 | Low 60, recovered 199 |

Bold marks a wrong result. `blechurn-medium-boundary` expects Medium at 179. The model feeds no loss, no gaps and no Transmitter Baselines, and it lets all devices arrive just after warm-up.

- **A. Short expiry.** An entry with 3 or fewer reports expires 120 s after its last sighting, others after 10 minutes. State unchanged at 4 KiB.
- **B. Re-sighted ambient.** Only entries with more than 3 reports count toward the 160 that make the environment ambient-dominated. State unchanged.
- **C. Two Bloom filters.** Two filters of 2 KiB, the older cleared every 5 minutes; an address is known if either holds it. There is no full table and no suspended state. A false match hides a new address, so it under-counts. It holds no report counts, so the Confidence criterion `reports <= 3` (§4.4) needs another source.
- **D.** Something else, including a rule that withholds recovery whenever tracking is suspended.

## Fault 2: `deauth-rate/1` keeps too few windows

The trailing window is the newest eligible windows of a channel until they sum to 2,000 ms (§2.2). The state keeps at most 12 (§2.6). An eligible window may have observed only half its plan, and the dwell is configurable from 1 to 60,000 ms.

| Dwell | Windows needed, fully observed | Windows needed, half observed |
| ---: | ---: | ---: |
| 50 ms | 40 | 80 |
| 100 ms | 20 | 40 |
| 205 ms (default) | 10 | 20 |
| 400 ms | 5 | 10 |

With more than 12 needed, the rule never evaluates: it neither opens nor recovers, and nothing says so.

- **A.** Keep 20 windows and set a minimum dwell for the rule, below which it reports itself unassessable.
- **B.** Merge windows into buckets of at least 200 ms, as `ble-flood/1` does with 1,000 ms. The limits "at least 3 distinct windows" and "no window over 60%" (§2.2) would then apply to buckets.
- **C.** Keep 12 and evaluate on whatever Observed Time they hold, above some minimum.
- **D.** Something else.

## Fault 3: the first evidence key cannot be produced

An episode records the key of the earliest eligible event in the evaluation that opened it (§1.4). That event may be up to 2 s, 10 s or 60 s of Observed Time old. None of the three rules keeps a key per window or bucket (§2.6, §3.5, §4.2), so the key is lost by the time the episode opens.

- **A.** Store the first sequence number in each window or bucket: 4 B as an offset from a base. That is 48 to 80 B per channel for deauth, 40 B for flood and 240 B for churn.
- **B.** Redefine `first_evidence` as the first event of the window or bucket that opened the episode.
- **C.** Something else.

## Limits

- RAM is short: [radio-memory-options.md](radio-memory-options.md) puts these rules at about 8.7 KB together with a Baseline index, and leaves about 8.8 KB once everything planned is in.
- Rules receive counted records at window close, in first-seen order, each with a count and its first and last sequence.
- State stays bounded whatever an attacker sends. Rules under-alert when in doubt, and never call an unobserved or untracked period quiet.

## Questions

1. Are the three faults real? Check them against the rule text and the model.
2. For each fault, which option, and with what exact wording, state and size?
3. Can an attacker use your choice to hide, or to force false recovery or endless alerts?
4. Which fixtures in alert-rules.md must change, and which new ones would have caught these faults?
5. Do `ble-flood/1`, `deauth-rate/1` or the shared lifecycle (§1.5) have the same kind of fault elsewhere?

## Council outcome

Three members, two rounds, 2026-12-22. [alert_rule_designs.py](alert_rule_designs.py) runs their churn designs on the same traffic. All results here come from models of the rules; none of it has run as firmware.

**Agreed by all three**

- The three faults are real. Options A and B for churn fail when each address is reported four times, and option C as listed falsely recovers once its filters fill.
- `deauth-rate/1` has a fourth fault: at a dwell of 1,000 ms or more, two windows already fill the trailing window, so "3 distinct windows" can never be met and the rule never opens.
- **Churn:** Fable's design, ranked first by all three in round two. Address filters with a per-boot key. A filter more than half full may still open or raise an Alert, but that time never counts as quiet. Astra and Neon gave up their own designs, for memory and for the failures below.
- **Deauthentication:** windows merge into buckets of at least 180 ms, 12 closed buckets kept. An evaluation covers the newest buckets that hold 2,000 ms and number at least 3.
- Changes a, b, c and e below belong in the same revision.

| Design | State for churn | What failed in the model |
| --- | ---: | --- |
| Astra, exact cache with two bounds | 9,144 B | Never ends while 1,000 devices stay; no Medium for a flood that starts at boot |
| Neon, capped filters with overflow | 5,692 B | False Medium when 5,000 devices arrive; misses a flood on top of such a crowd |
| Fable, two filters of 2 KiB | about 4,414 B | No Medium at 12,000 new addresses a minute; repeated false Low when 1,000 devices are heard only every 450 s |

**Split**

| Question | Votes |
| --- | --- |
| Third filter, so an address is remembered for at least 10 minutes | Raised by Astra in round two. The runner reproduced the fault it fixes. Neon and Fable have not reviewed it. |
| Recovery only below 20 instead of 40 | Astra alone. In the model an office with 400 phones then never recovers. |
| First evidence key | Neon and Fable: redefine it as the latest event of the opening evaluation. Astra: store a key per bucket, about 1 KB. |
| "3 distinct" and "no more than 60%" in deauthentication | Neon and Fable: count buckets. Astra: count the original windows, 504 B more. Counting buckets is never the looser test. |
| d. Restart warm-up after a long outage | Astra and Fable: now. Neon: after field data. |
| f. Reset the source tally | Astra and Neon: now. Fable: with TB12. |

Further changes put to the members:

- **a.** Quiet accrues only when the whole trailing window is free of drops.
- **b.** The maximum pause is the larger of 10 minutes and three revisit periods.
- **c.** BLE thresholds and holds use actual observed time, not a number of buckets.
- **d.** An outage of more than 5 minutes restarts the churn warm-up.
- **e.** Transmitter Baselines are admitted only while churn can be assessed.
- **f.** The deauthentication source tally resets when an episode ends, on a stale clear and on a configuration change.

## Recommendation

1. **Churn:** Fable's design with three filters, recovery threshold unchanged at 40. Use 2 KiB per filter if the LVGL pool can shrink by 8 KiB, otherwise 1,360 B, which takes no more memory than two filters of 2 KiB. The small size fills sooner: it stays at Low from about 6,000 new addresses a minute, and a slow build-up can hold a later flood at Low. TB15 starts after the pool is measured, so the size can wait.
2. **Deauthentication:** 180 ms, 12 buckets, limits on buckets.
3. **First evidence:** redefine it as the latest event counted in the opening evaluation, shown as `Opened`. The stored key would name an event that has no time and cannot be looked up. What is lost: the true start, by up to one trailing window.
4. **All of a to f now.** The rules are not built yet, so a later change would cost more than these do.

`ble-flood/1` opens at 200 reports a second, so a churn flood of 12,000 a minute still raises an Alert there.

**Memory.** This adds roughly 0.3 KB to the 8,653 B planned for the rules with the small filters, and about 2 KB more with the large ones. Only 268 B are spare until the LVGL pool shrinks, so the report sample may have to drop from 32 to 16 entries. These sizes are estimates; TB12, TB14 and TB15 must measure them.

**Fixtures.** A filter can mistake a new address for a known one. At exactly 200 a minute that moves Medium from 179 to 192 for about 1 key in 28, by Fable's count. Boundary fixtures therefore fix the key and the addresses.
