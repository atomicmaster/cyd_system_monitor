<!-- SPDX-License-Identifier: CC-BY-SA-4.0 -->

# Remember up to five computers per display

A Monitor Device remembers up to five Monitored Hosts and connects to any of them without a touch. The owner asked for this on 2026-12-22 and approved this design after a council review. It replaces the rule of one Host per Monitor in [ADR 0012](0012-trust-the-physical-usb-boundary.md). The rest of that decision stands: physical USB is the trust boundary, pairing prevents accidents and authenticates nobody, and a Host still remembers one Monitor.

- **The Host sends its name.** `Pair` carries the hostname as an optional field of at most 24 printable ASCII bytes. It is there for people to read: the Pairing Identity alone decides who a computer is, and two computers with the same name are shown with a few digits of their identities. `Hello` was rejected as the carrier because it has no identity to bind the name to. The protocol stays 1.0, since older firmware skips the field and an older Host is listed without a name.
- **A new computer needs a touch, and a sixth also needs a choice.** With every place taken, the Operator picks the computer to remove on the display and confirms on a second screen. The removal and the pairing are stored in one write, so declining, a timeout or a power cut leaves the old list. A new "full" error was rejected: it would have meant removing a computer first and starting the pairing again.
- **Last connected first.** The list is stored in that order, so the computer that is no longer used is at the bottom. This costs one small write when the cable moves to another computer, and none when the same one reconnects. A fixed order was the alternative.
- **Removing a computer is local and complete.** It works by touch, or with `cyd-host unpair` on that computer, and affects no other. Its readings leave the display. A connected computer is told and stops; it never pairs again by itself.
- **An unpaired computer changes nothing.** Its clock is applied only when its session opens, and a touch answers only the request that was on the screen.
- **`DEV:UNPAIR` is gone.** Any attached computer could send it, and the display can now do the same by touch. Erasing the NVS partition remains the recovery for a display whose touch does not work.

Consequences: hostnames often contain a person's name. The display stores them unencrypted and shows them to anyone who can touch it, but never sends them over USB or writes them to its log. Going back to older firmware loses the list, so each computer has to pair again. Readings are not kept per computer.
