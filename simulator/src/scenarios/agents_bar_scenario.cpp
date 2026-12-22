// SPDX-License-Identifier: GPL-3.0-only
#include <cstdlib>
#include <fstream>
#include <sstream>
#include <string>
#include <vector>

#include "../card_scenario.hpp"
#include "../lvgl_env.hpp"
#include "firmware/domain/agents_bar.hpp"
#include "firmware/ui/system/agents/agents_bar.hpp"
#include "firmware/ui/system/agents/mascots.hpp"
#include "protocol.hpp"
#include "scenarios.hpp"

namespace simulator::scenarios {
namespace {

namespace proto = cyd::protocol;

constexpr auto kOk = proto::Availability::kAvailable;

// Agent states, in wire slot order [codex, claude, grok, gemini, opencode] below.
constexpr auto kOff = proto::AgentState::kNotRunning;
constexpr auto kOn = proto::AgentState::kRunning;  // activity unknown
constexpr auto kBusy = proto::AgentState::kBusy;
constexpr auto kIdle = proto::AgentState::kIdle;

proto::AgentsSnapshot Snap(proto::AgentState codex, proto::AgentState claude,
                           proto::AgentState grok, uint32_t age_ms, proto::AgentState gemini = kOff,
                           proto::AgentState opencode = kOff) {
  proto::AgentsSnapshot g;
  g.availability = kOk;
  g.source_age_ms = age_ms;
  g.state = {codex, claude, grok, gemini, opencode};
  return g;
}

// Wire slot names, for the transcript and checks.
constexpr const char* kSlotNames[proto::kAgentSlots] = {"codex", "claude", "grok", "gemini",
                                                        "opencode"};

const char* ActivityName(firmware::domain::AgentActivity activity) {
  switch (activity) {
    case firmware::domain::AgentActivity::kBusy:
      return "busy";
    case firmware::domain::AgentActivity::kIdle:
      return "idle";
    case firmware::domain::AgentActivity::kUnknown:
      break;
  }
  return "unknown";
}

// The Agents bar's view over a scripted timeline, recorded as a transcript and
// compared with simulator/scenarios/agents-bar.expected.
class BarScenario {
 public:
  BarScenario() : feed_(clock_, 1) {
    std::array<uint8_t, proto::kSessionIdBytes> session{};
    for (uint8_t i = 0; i < session.size(); ++i) session[i] = i;
    feed_.StartSession(session);
  }
  ScenarioResult& result() { return result_; }
  void Push(uint64_t ms, uint32_t sequence, const proto::SnapshotGroups& groups) {
    clock_.Set(ms);
    feed_.Push(SnapshotFrame(sequence, groups));
  }
  firmware::domain::AgentsBarView At(uint64_t ms, const char* label) {
    clock_.Set(ms);
    feed_.Tick();
    const auto view = firmware::domain::MakeAgentsBar(feed_.state(), ms);
    transcript_ << label << "\n  message=\"" << view.message << "\"";
    for (const auto& badge : view.badges) {
      transcript_ << " | " << static_cast<unsigned>(badge.slot) << ":" << kSlotNames[badge.slot]
                  << " (" << ActivityName(badge.activity) << ")";
    }
    transcript_ << " | dimmed=" << (view.dimmed ? 1 : 0) << "\n";
    return view;
  }
  int Finish() {
    const std::string path = std::string(CYD_SIMULATOR_SCENARIO_DIR) + "/agents-bar.expected";
    if (std::getenv("CYD_UPDATE_EXPECTED") != nullptr) std::ofstream(path) << transcript_.str();
    std::ifstream expected_file(path);
    std::stringstream expected;
    expected << expected_file.rdbuf();
    result_.Expect(expected.str() == transcript_.str(),
                   "the transcript matches simulator/scenarios/agents-bar.expected (rerun with "
                   "CYD_UPDATE_EXPECTED=1 to review an intended change)");
    return result_.Finish("simulator agents-bar");
  }

 private:
  ScriptedClock clock_;
  firmware::domain::HostFeed feed_;
  ScenarioResult result_;
  std::ostringstream transcript_;
};

std::string Labels(const firmware::domain::AgentsBarView& view) {
  std::string labels;
  for (const auto& badge : view.badges) {
    labels += std::string(labels.empty() ? "" : ",") + kSlotNames[badge.slot] + "(" +
              ActivityName(badge.activity) + ")";
  }
  return labels;
}

}  // namespace

int RunAgentsBar() {
  BarScenario scenario;
  ScenarioResult& result = scenario.result();
  const auto at = [&](uint64_t ms, const char* label) { return scenario.At(ms, label); };
  const auto push = [&](uint64_t ms, uint32_t sequence, const proto::AgentsSnapshot& agents) {
    scenario.Push(ms, sequence, {.agents = agents});
  };

  uint32_t seq = 0;
  auto view = at(1000, "no Host data yet");
  result.Expect(view.message == "--" && view.badges.empty(),
                "no data is -- and never 'none running'");

  push(2000, ++seq, Snap(kOff, kOff, kOff, 100));
  view = at(2000, "source available, nothing running");
  result.Expect(view.message.empty() && view.badges.empty() && view.badges.empty() && !view.dimmed,
                "none running is a real reading, undimmed");

  push(3000, ++seq, Snap(kOff, kOn, kOff, 100));
  view = at(3000, "Claude running, no activity source");
  result.Expect(view.message.empty() && Labels(view) == "claude(unknown)" &&
                    view.badges[0].slot == 1 &&
                    view.badges[0].activity == firmware::domain::AgentActivity::kUnknown,
                "running without an adapter is a badge of unknown activity, never busy or idle");

  push(4000, ++seq, Snap(kOn, kOn, kOff, 100));
  view = at(4000, "Codex and Claude running, no activity source");
  result.Expect(Labels(view) == "codex(unknown),claude(unknown)",
                "each running agent gets its own badge");
  push(4500, ++seq, Snap(kOn, kOn, kOn, 100));
  at(4500, "Codex, Claude and Grok running, no activity source");
  push(4600, ++seq, Snap(kOff, kOff, kOff, 100, kOn, kOff));
  view = at(4600, "Gemini running, no activity source");
  result.Expect(Labels(view) == "gemini(unknown)" && view.badges[0].slot == 3,
                "Gemini is wire slot 3");
  push(4700, ++seq, Snap(kOff, kOff, kOff, 100, kOff, kOn));
  view = at(4700, "OpenCode running, no activity source");
  result.Expect(Labels(view) == "opencode(unknown)" && view.badges[0].slot == 4,
                "OpenCode is wire slot 4");
  push(4800, ++seq, Snap(kOn, kOn, kOn, 100, kOn, kOn));
  view = at(4800, "all five running, no activity source");
  result.Expect(view.badges.size() == 5, "all five agents get a badge");
  // The bar draws them left to right Codex, Claude, Gemini, Grok, OpenCode.
  std::string visual;
  for (const uint8_t slot : firmware::domain::kAgentVisualOrder) {
    visual += std::string(visual.empty() ? "" : ",") + kSlotNames[slot];
  }
  result.Expect(visual == "codex,claude,gemini,grok,opencode",
                "the visual order is Codex, Claude, Gemini, Grok, OpenCode");

  // The source could not list processes: never "none running".
  proto::AgentsSnapshot down;
  down.availability = proto::Availability::kTemporarilyUnavailable;
  push(5000, ++seq, down);
  view = at(5000, "process listing temporarily unavailable");
  result.Expect(view.message == "-- Unavailable" && view.badges.empty() && !view.dimmed,
                "an unavailable source is -- with its cause, never none running");
  proto::AgentsSnapshot broken;
  broken.availability = proto::Availability::kError;
  push(5500, ++seq, broken);
  view = at(5500, "process listing error");
  result.Expect(view.message == "-- Read error", "an error source is -- too");

  // Busy and idle come from the Host's activity sources; each badge carries it.
  push(6000, ++seq, Snap(kOff, kBusy, kOff, 100));
  view = at(6000, "Claude busy");
  result.Expect(Labels(view) == "claude(busy)" &&
                    view.badges[0].activity == firmware::domain::AgentActivity::kBusy,
                "busy is carried as busy");
  push(6500, ++seq, Snap(kOff, kOff, kIdle, 100));
  view = at(6500, "Grok idle");
  result.Expect(Labels(view) == "grok(idle)" &&
                    view.badges[0].activity == firmware::domain::AgentActivity::kIdle,
                "idle is carried as idle");
  push(7000, ++seq, Snap(kBusy, kIdle, kOn, 100));
  at(7000, "busy, idle and unknown together");
  push(7200, ++seq, Snap(kOff, kOff, kOff, 100, kBusy, kIdle));
  view = at(7200, "Gemini busy, OpenCode idle (CPU use)");
  result.Expect(Labels(view) == "gemini(busy),opencode(idle)",
                "the new agents carry busy and idle like the others");
  push(7400, ++seq, Snap(kBusy, kIdle, kOn, 100, kBusy, kOn));
  at(7400, "all five: busy, idle, unknown, busy, unknown");

  // Freshness is derived on the device from the source age (15 s).
  push(20'000, ++seq, Snap(kOff, kOn, kOff, 14'999));
  view = at(20'000, "source sample 14.999 s old: fresh");
  result.Expect(!view.dimmed && view.message.empty(), "just under 15 s is fresh");
  push(21'000, ++seq, Snap(kOff, kOn, kOff, 15'000));
  view = at(21'000, "source sample 15 s old in a new snapshot: stale");
  result.Expect(view.dimmed && view.message == "Last" && Labels(view) == "claude(unknown)",
                "a re-sent old sample does not look fresh");
  // Frames keep coming (link live) but the sample keeps being re-sent.
  push(30'000, ++seq, Snap(kOff, kOn, kOff, 24'000));
  view = at(30'000, "the same old sample re-sent 9 s later: still stale");
  result.Expect(view.dimmed, "an aging re-sent sample stays stale");
  push(31'000, ++seq, Snap(kOff, kOff, kOff, 200));
  view = at(31'000, "refreshed sample: nothing running now");
  result.Expect(!view.dimmed && view.message.empty() && view.badges.empty(),
                "a fresh sample is fresh");

  // The source ages while frames keep arriving (the Host re-sends the same
  // sample, sampled at 30.8 s): retained once it is 15 s old.
  push(45'000, ++seq, Snap(kOff, kOff, kOff, 14'200));
  view = at(45'000, "same sample re-sent, 14.2 s old: still fresh");
  result.Expect(!view.dimmed && view.message.empty() && view.badges.empty(), "14.2 s old is fresh");
  push(46'000, ++seq, Snap(kOff, kOff, kOff, 15'200));
  view = at(46'000, "same sample re-sent, 15.2 s old: stale, retained as Last");
  result.Expect(view.dimmed && view.message == "Last" && view.badges.empty(),
                "a sample that ages past 15 s is retained and dimmed");

  // Frames stop: link lost retains the last reading, dimmed.
  push(50'000, ++seq, Snap(kOff, kOn, kOff, 100));
  at(52'900, "last frame 2.9 s ago: still live");
  view = at(85'000, "35 s without a frame: link stale, retained and dimmed");
  result.Expect(view.dimmed && view.message == "Last" && Labels(view) == "claude(unknown)",
                "link loss retains the badges with Last");

  // UI animation checks: busy Gemini cycles through every frame in order at a
  // fixed 17x17 place and size without rotation; idle, unknown, not-running
  // and stale Gemini stay still on frame 0; the other four mascots keep their
  // existing animations.
  {
    namespace domain = firmware::domain;
    namespace mascots = firmware::ui::system::mascots;
    lv_obj_t* screen = InitLvglHeadless();
    firmware::ui::system::AgentsBar bar(screen, 312, 30);
    const auto step = [](uint32_t total_ms, const auto& on_tick) {
      constexpr uint32_t kTickMs = 20;
      for (uint32_t elapsed = 0; elapsed < total_ms; elapsed += kTickMs) {
        lv_tick_inc(kTickMs);
        lv_timer_handler();
        on_tick();
      }
    };

    const size_t gemini_frames = mascots::FrameCount(domain::kSlotGemini);
    bool frames_distinct_and_sized = gemini_frames == 4;
    for (size_t i = 0; i < gemini_frames; ++i) {
      const auto& frame = mascots::Frame(domain::kSlotGemini, i);
      if (frame.header.w != 17 || frame.header.h != 17) frames_distinct_and_sized = false;
      for (size_t j = i + 1; j < gemini_frames; ++j) {
        if (&frame == &mascots::Frame(domain::kSlotGemini, j)) frames_distinct_and_sized = false;
      }
    }
    result.Expect(frames_distinct_and_sized,
                  "Gemini has four distinct 17x17 flash frames for its busy animation");

    bar.Update({.badges = {{domain::kSlotGemini, domain::AgentActivity::kBusy}}});
    RenderOnce();
    lv_obj_t* gemini = bar.mascot(domain::kSlotGemini);
    lv_obj_update_layout(bar.root());
    lv_area_t initial_box;
    lv_obj_get_coords(gemini, &initial_box);

    std::vector<const void*> visited;
    visited.push_back(lv_image_get_src(gemini));
    bool box_fixed = true;
    bool no_rotation = lv_image_get_rotation(gemini) == 0;
    step(900, [&] {
      const void* src = lv_image_get_src(gemini);
      if (src != visited.back()) visited.push_back(src);
      lv_area_t box;
      lv_obj_get_coords(gemini, &box);
      if (box.x1 != initial_box.x1 || box.x2 != initial_box.x2 || box.y1 != initial_box.y1 ||
          box.y2 != initial_box.y2) {
        box_fixed = false;
      }
      if (lv_image_get_rotation(gemini) != 0) no_rotation = false;
    });
    const bool cycled_in_order = visited.size() >= gemini_frames + 1 &&
                                 visited[0] == &mascots::Frame(domain::kSlotGemini, 0) &&
                                 visited[1] == &mascots::Frame(domain::kSlotGemini, 1) &&
                                 visited[2] == &mascots::Frame(domain::kSlotGemini, 2) &&
                                 visited[3] == &mascots::Frame(domain::kSlotGemini, 3) &&
                                 visited[4] == &mascots::Frame(domain::kSlotGemini, 0);
    result.Expect(bar.animating(domain::kSlotGemini) && cycled_in_order,
                  "busy Gemini steps through all four frames in order and wraps cleanly");
    result.Expect(box_fixed && no_rotation,
                  "busy Gemini keeps its fixed 17x17 position and uses no rotation transform");

    const domain::AgentsBarView still_cases[] = {
        {.badges = {{domain::kSlotGemini, domain::AgentActivity::kIdle}}},
        {.badges = {{domain::kSlotGemini, domain::AgentActivity::kUnknown}}},
        {.badges = {}},
        {.message = "Last",
         .badges = {{domain::kSlotGemini, domain::AgentActivity::kBusy}},
         .dimmed = true},
    };
    bool still_unchanged = true;
    for (const auto& still_view : still_cases) {
      bar.Update(still_view);
      RenderOnce();
      if (bar.animating(domain::kSlotGemini) ||
          lv_image_get_src(gemini) != &mascots::Image(domain::kSlotGemini)) {
        still_unchanged = false;
      }
      step(900, [&] {
        if (lv_image_get_src(gemini) != &mascots::Image(domain::kSlotGemini)) {
          still_unchanged = false;
        }
      });
    }
    result.Expect(still_unchanged,
                  "idle, unknown, not-running and stale Gemini stay still on frame 0");

    // The other four mascots keep their existing busy behaviour.
    bar.Update({.badges = {{domain::kSlotCodex, domain::AgentActivity::kBusy},
                           {domain::kSlotClaude, domain::AgentActivity::kBusy},
                           {domain::kSlotGrok, domain::AgentActivity::kBusy},
                           {domain::kSlotOpenCode, domain::AgentActivity::kBusy}}});
    RenderOnce();
    bool saw_codex_busy = false, saw_claude_busy = false, saw_opencode_busy = false;
    bool grok_rocked = false, grok_same_image = true;
    step(700, [&] {
      if (lv_image_get_src(bar.mascot(domain::kSlotCodex)) ==
          &mascots::Frame(domain::kSlotCodex, 1)) {
        saw_codex_busy = true;
      }
      if (lv_image_get_src(bar.mascot(domain::kSlotClaude)) ==
          &mascots::Frame(domain::kSlotClaude, 1)) {
        saw_claude_busy = true;
      }
      if (lv_image_get_src(bar.mascot(domain::kSlotOpenCode)) ==
          &mascots::Frame(domain::kSlotOpenCode, 1)) {
        saw_opencode_busy = true;
      }
      if (lv_image_get_rotation(bar.mascot(domain::kSlotGrok)) != 0) grok_rocked = true;
      if (lv_image_get_src(bar.mascot(domain::kSlotGrok)) != &mascots::Image(domain::kSlotGrok)) {
        grok_same_image = false;
      }
    });
    result.Expect(
        saw_codex_busy && saw_claude_busy && saw_opencode_busy && grok_rocked && grok_same_image,
        "Codex, Claude, OpenCode and Grok keep their existing busy animations");
  }

  return scenario.Finish();
}

}  // namespace simulator::scenarios
