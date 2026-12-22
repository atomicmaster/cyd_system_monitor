// SPDX-License-Identifier: Apache-2.0
#include "firmware/ui/system/agents/mascots.hpp"

#include "firmware/ui/pixel_art.hpp"
#include "firmware/ui/theme.hpp"

namespace firmware::ui::system::mascots {
namespace {

using pixel_art::Pixels;

// clang-format off: one row of pixels per line.
constexpr const char* kCodexArt[] = {
    "#........",
    ".#.......",
    "..#......",
    ".#.......",
    "#...#####",
};
constexpr const char* kCodexOffArt[] = {
    "#........",
    ".#.......",
    "..#......",
    ".#.......",
    "#........",
};
// The banner crab is drawn with quadrant blocks, whose pixels are twice as
// tall as wide in a terminal: 2 across, 4 down keeps its shape.
constexpr const char* kClaudeArt[] = {
    "..############..",
    "..##.######.##..",
    "################",
    "..############..",
    "...#.#....#.#...",
};
constexpr const char* kClaudeDanceArt[] = {
    "#.############.#",
    "#.##.######.##.#",
    "..############..",
    "..############..",
    "..#.#......#.#..",
};
constexpr const char* kGrokArt[] = {
    ".......#####......##",
    ".....#########...###",
    "....##########..###.",
    "...######..##.####..",
    "...####......####...",
    "..####......#####...",
    "..###......#######..",
    "..###.....###..###..",
    "..###.....##...###..",
    "..###.........####..",
    "..###.........####..",
    "..####.......####...",
    "...###......#####...",
    "..###.##########....",
    ".###..#########.....",
    "###...########......",
    "##..................",
};
// Gemini's four-point sparkle; busy spins clockwise while pulsing between the
// upright star (0 deg), a compact tilted sparkle (~18 deg CW), a bold diagonal
// star (45 deg), and the mirrored compact tilted sparkle (~72 deg CW).
constexpr const char* kGeminiArt[] = {
    "........#........",
    "........#........",
    "........#........",
    ".......###.......",
    ".......###.......",
    "......#####......",
    ".....#######.....",
    "...###########...",
    "#################",
    "...###########...",
    ".....#######.....",
    "......#####......",
    ".......###.......",
    ".......###.......",
    "........#........",
    "........#........",
    "........#........",
};
constexpr const char* kGeminiTiltCwArt[] = {
    ".................",
    ".................",
    ".................",
    ".................",
    ".................",
    ".........#.......",
    "........##.......",
    ".....#####.......",
    "......#####......",
    ".......#####.....",
    ".......##........",
    ".......#.........",
    ".................",
    ".................",
    ".................",
    ".................",
    ".................",
};
constexpr const char* kGeminiDiagonalArt[] = {
    ".................",
    ".#.............#.",
    "..##.........##..",
    "..###.......###..",
    "...###.....###...",
    "....####.####....",
    ".....#######.....",
    ".....#######.....",
    "......#####......",
    ".....#######.....",
    ".....#######.....",
    "....####.####....",
    "...###.....###...",
    "..###.......###..",
    "..##.........##..",
    ".#.............#.",
    ".................",
};
constexpr const char* kGeminiTiltCcwArt[] = {
    ".................",
    ".................",
    ".................",
    ".................",
    ".................",
    ".......#.........",
    ".......##........",
    ".......#####.....",
    "......#####......",
    ".....#####.......",
    "........##.......",
    ".........#.......",
    ".................",
    ".................",
    ".................",
    ".................",
    ".................",
};
// OpenCode: a rounded terminal window with a small block inside; busy blinks
// the block off.
constexpr const char* kOpenCodeArt[] = {
    ".#########.",
    "#.........#",
    "#.........#",
    "#...###...#",
    "#...###...#",
    "#...###...#",
    "#.........#",
    "#.........#",
    ".#########.",
};
constexpr const char* kOpenCodeOffArt[] = {
    ".#########.",
    "#.........#",
    "#.........#",
    "#.........#",
    "#.........#",
    "#.........#",
    "#.........#",
    "#.........#",
    ".#########.",
};
// clang-format on

constexpr auto kCodex = Pixels<9, 5, 3, 3>(kCodexArt);
constexpr auto kCodexOff = Pixels<9, 5, 3, 3>(kCodexOffArt);
constexpr auto kClaude = Pixels<16, 5, 2, 4>(kClaudeArt);
constexpr auto kClaudeDance = Pixels<16, 5, 2, 4>(kClaudeDanceArt);
constexpr auto kGrok = Pixels<20, 17, 1, 1>(kGrokArt);
constexpr auto kGemini = Pixels<17, 17, 1, 1>(kGeminiArt);
constexpr auto kGeminiTiltCw = Pixels<17, 17, 1, 1>(kGeminiTiltCwArt);
constexpr auto kGeminiDiagonal = Pixels<17, 17, 1, 1>(kGeminiDiagonalArt);
constexpr auto kGeminiTiltCcw = Pixels<17, 17, 1, 1>(kGeminiTiltCcwArt);
constexpr auto kOpenCode = Pixels<11, 9, 2, 2>(kOpenCodeArt);
constexpr auto kOpenCodeOff = Pixels<11, 9, 2, 2>(kOpenCodeOffArt);

constexpr auto Descriptor = pixel_art::Image;

const lv_image_dsc_t kCodexFrames[] = {Descriptor(kCodex.data(), 27, 15),
                                       Descriptor(kCodexOff.data(), 27, 15)};
const lv_image_dsc_t kClaudeFrames[] = {Descriptor(kClaude.data(), 32, 20),
                                        Descriptor(kClaudeDance.data(), 32, 20)};
const lv_image_dsc_t kGrokFrames[] = {Descriptor(kGrok.data(), 20, 17)};
const lv_image_dsc_t kGeminiFrames[] = {
    Descriptor(kGemini.data(), 17, 17), Descriptor(kGeminiTiltCw.data(), 17, 17),
    Descriptor(kGeminiDiagonal.data(), 17, 17), Descriptor(kGeminiTiltCcw.data(), 17, 17)};
const lv_image_dsc_t kOpenCodeFrames[] = {Descriptor(kOpenCode.data(), 22, 18),
                                          Descriptor(kOpenCodeOff.data(), 22, 18)};

struct FrameSet {
  const lv_image_dsc_t* frames;
  size_t count;
};

constexpr FrameSet kFrames[] = {
    {kCodexFrames, sizeof kCodexFrames / sizeof kCodexFrames[0]},
    {kClaudeFrames, sizeof kClaudeFrames / sizeof kClaudeFrames[0]},
    {kGrokFrames, sizeof kGrokFrames / sizeof kGrokFrames[0]},
    {kGeminiFrames, sizeof kGeminiFrames / sizeof kGeminiFrames[0]},
    {kOpenCodeFrames, sizeof kOpenCodeFrames / sizeof kOpenCodeFrames[0]},
};
constexpr uint32_t kColors[] = {theme::kMascotCodex, theme::kMascotClaude, theme::kMascotGrok,
                                theme::kMascotGemini, theme::kMascotOpenCode};
constexpr size_t kSlots = sizeof kColors / sizeof kColors[0];
static_assert(sizeof kFrames / sizeof kFrames[0] == kSlots);

}  // namespace

const lv_image_dsc_t& Image(size_t slot) { return kFrames[slot % kSlots].frames[0]; }
size_t FrameCount(size_t slot) { return kFrames[slot % kSlots].count; }
const lv_image_dsc_t& Frame(size_t slot, size_t index) {
  const FrameSet& set = kFrames[slot % kSlots];
  return set.frames[index % set.count];
}
uint32_t Color(size_t slot) { return kColors[slot % kSlots]; }

}  // namespace firmware::ui::system::mascots
