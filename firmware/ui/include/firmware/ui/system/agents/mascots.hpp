// SPDX-License-Identifier: Apache-2.0
#pragma once

#include <lvgl.h>

#include <cstddef>
#include <cstdint>

namespace firmware::ui::system::mascots {

// Each agent's mascot as an A8 (alpha-only) image, drawn in a colour through
// image recolor, by wire slot (codex, claude, grok, gemini, opencode):
//   codex   Codex's ">_" prompt (Codex has no mascot);
//   claude  Claude Code's banner crab;
//   grok    the Grok CLI's mark (braille art in its binary), strokes doubled;
//   gemini  Gemini's four-point sparkle;
//   opencode a rounded terminal window with a small block inside.
// The mascot's still image (frame 0 of its animation).
const lv_image_dsc_t& Image(size_t slot);
// Number of frames in the busy animation: 1 for Grok (which rocks instead),
// 2 for Codex, Claude and OpenCode, and 4 for Gemini's spinning pulse.
size_t FrameCount(size_t slot);
// Frame `index` (modulo FrameCount(slot)) of the busy animation; frame 0 is
// always Image(slot).
const lv_image_dsc_t& Frame(size_t slot, size_t index);
// The mascot's own colour (theme::kMascot*).
uint32_t Color(size_t slot);

}  // namespace firmware::ui::system::mascots
