<!-- SPDX-License-Identifier: CC-BY-SA-4.0 -->

# Alert rule faults: options

**Status:** open. This page is the question for the council; the owner decides. [alert-rules.md](../alert-rules.md) stands as written until then. The options are listed in no order of preference.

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
