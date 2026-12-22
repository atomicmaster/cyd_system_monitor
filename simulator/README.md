<!-- SPDX-License-Identifier: CC-BY-SA-4.0 -->

# simulator/

Desktop LVGL target: links the same `firmware/domain` source as the ESP32
image so scenario replay exercises real domain behavior, not a second copy
of it.

The scenarios are headless: they render the `firmware/ui` screens with LVGL,
or drive the domain code alone (`smoke`: shared link, profile validation and a
controllable clock), and there is no desktop window. Run `simulator` without a
scenario to list them; expected transcripts are in `scenarios/`.

```sh
./dev build simulator
./dev check simulator          # format, build, and run every checking scenario
./dev run simulator -- smoke
./dev run simulator -- preview /tmp/cyd-preview   # Overview screenshots (BMP, 3x)
```

`preview` renders the Overview through the same `LinkScreen` the board uses,
in a few representative states (first start, live, stale, agents busy /
unknown / idle and none running, the status bar's worst case, the clock
settings and Host link sheets, the pairing prompt), and prints the LVGL pool
use for each.
Convert with `sips -s format png <file>.bmp --out <file>.png` on macOS.
