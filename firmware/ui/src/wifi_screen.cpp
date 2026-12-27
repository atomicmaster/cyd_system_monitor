// SPDX-License-Identifier: Apache-2.0
#include "firmware/ui/wifi_screen.hpp"

#include <algorithm>
#include <cstdio>
#include <span>
#include <string>
#include <utility>

namespace firmware::ui {
namespace {

namespace domain = firmware::domain;

std::string FormatPermille(uint16_t permille) {
  char buf[16];
  std::snprintf(buf, sizeof buf, "%u.%u%%", static_cast<unsigned>(permille / 10),
                static_cast<unsigned>(permille % 10));
  return buf;
}

std::string FormatWifiLabel(const domain::WifiRow& row) {
  if (row.label_state == domain::LabelState::kHidden) return "Hidden network";
  if (row.label_state == domain::LabelState::kPresent) {
    const size_t size = std::min<size_t>(row.label_size, domain::kMaxLabelBytes);
    if (size == 0) return "Hidden network";
    const auto escaped = domain::EscapeLabel(std::span<const uint8_t>(row.label.data(), size));
    return std::string(escaped.data());
  }
  return FormatMacAddress(row.key.address);
}

std::string FormatChannelShort(uint8_t channel) {
  if (channel == 0) return "ch--";
  char buf[12];
  std::snprintf(buf, sizeof buf, "ch%u", static_cast<unsigned>(channel));
  return buf;
}

RadioSummaryView BuildSummary(const domain::WifiSnapshot& snap) {
  RadioSummaryView view;
  const auto& s = snap.summary;
  switch (s.state) {
    case domain::RadioState::kOperatorDisabled:
      view.line1 = "Radio disabled";
      view.line2 = "WiFi observation is turned off";
      view.suppress_rows = true;
      view.empty_message = "Radio disabled";
      view.empty_action = "Turn on in Settings";
      return view;
    case domain::RadioState::kFault:
      view.line1 = "Radio fault";
      view.line2 = "WiFi receiver unavailable";
      view.suppress_rows = true;
      view.empty_message = "Radio fault - WiFi observation unavailable";
      return view;
    case domain::RadioState::kNoData:
      view.line1 = "State: no-data";
      view.line2 = "Coverage unknown - waiting for window";
      view.empty_message = "no-data - coverage unknown";
      return view;
    case domain::RadioState::kGap: {
      view.line1 = "Coverage gap";
      if (snap.channel != 0) view.line1 += "  " + FormatChannelShort(snap.channel);
      if (s.dropped > 0) view.line1 += "  Drop " + std::to_string(s.dropped);
      view.line2 = "Latest window incomplete - rates --";
      view.empty_message = "Coverage gap - latest window lost";
      return view;
    }
    case domain::RadioState::kObserving:
      break;
  }

  std::string airtime =
      "Est. air " + (s.rates_valid ? FormatPermille(snap.airtime_permille) : std::string("--"));
  if (snap.airtime_unknown > 0) {
    airtime += " (" + std::to_string(snap.airtime_unknown) + " unk)";
  }

  const char* bound_prefix = s.lower_bound ? ">=" : "";
  view.line1 = FormatChannelShort(snap.channel) + "  BSS " + bound_prefix +
               std::to_string(snap.bss_count) + "  TX " + bound_prefix +
               std::to_string(snap.transmitter_count) + "  " + airtime;

  std::string rates;
  if (s.rates_valid) {
    rates = "M " + FormatRateX10(snap.management_x10) + " C " + FormatRateX10(snap.control_x10) +
            " D " + FormatRateX10(snap.data_x10) + "/s";
  } else {
    rates = "M -- C -- D -- /s";
  }
  if (s.lower_bound) {
    view.line2 = "at least  " + rates + "  Drop " + std::to_string(s.dropped);
  } else {
    view.line2 = rates + "  Drop " + std::to_string(s.dropped);
  }

  if (s.lower_bound) {
    view.empty_message = "No entries retained (counts are at least)";
  } else if (!s.rates_valid) {
    view.empty_message = "Waiting for eligible observation window";
  } else {
    view.empty_message = "No BSS or transmitters observed";
  }
  return view;
}

}  // namespace

WifiScreen::WifiScreen(lv_obj_t* parent, Actions actions)
    : actions_(std::move(actions)),
      list_(parent, "WiFi 2.4 GHz",
            RadioList::Delegate{
                .on_back_from_list =
                    [this]() {
                      // Copied: the owner may destroy this screen, and so
                      // actions_, inside the call.
                      const auto back = actions_.back;
                      if (back) back();
                    },
                .on_empty_action =
                    [this]() {
                      const auto open_settings = actions_.open_settings;  // copied, as above
                      if (open_settings) open_settings();
                    },
                .on_scroll_window = [this](uint16_t first_row) { OnScrollWindow(first_row); },
                .on_row_pressed = [this](size_t slot_index) { OnRowPressed(slot_index); },
                .on_row_press_cancelled = [this]() { OnRowPressCancelled(); },
                .on_row_clicked = [this](size_t slot_index) { OnRowClicked(slot_index); },
                .on_back_from_detail = [this]() { OnBackFromDetail(); },
                .fill_row =
                    [this](size_t slot_index, uint16_t row_index, RadioListRowView& out) {
                      return FillRow(slot_index, row_index, out);
                    },
                .fill_detail = [this](RadioDetailView& out) { FillDetail(out); },
            }) {
  // Render the initial default no-data state so the screen never reads as quiet
  // before the first snapshot arrives.
  Update(snapshot_);
}

WifiScreen::~WifiScreen() = default;

domain::WifiQuery WifiScreen::query() const {
  return domain::WifiQuery{
      .first_row = query_first_row_,
      .selected = selected_key_,
  };
}

void WifiScreen::Update(const domain::WifiSnapshot& snapshot) {
  snapshot_ = snapshot;
  has_snapshot_ = true;

  if (selected_key_.has_value()) {
    if (snapshot_.selected.has_value() && snapshot_.selected->key == *selected_key_) {
      awaiting_selection_snapshot_ = false;
      provisional_selected_ = snapshot_.selected;
    } else if (!snapshot_.selected.has_value()) {
      awaiting_selection_snapshot_ = false;
    }
  }

  const RadioSummaryView summary = BuildSummary(snapshot_);
  list_.RefreshList(summary, snapshot_.total_rows, snapshot_.first_row, snapshot_.row_count);
  query_first_row_ = list_.requested_first_row();
  if (list_.mode() == RadioList::Mode::kDetail) {
    list_.RefreshDetail();
  }
}

bool WifiScreen::FillRow(size_t slot_index, uint16_t row_index, RadioListRowView& out) {
  if (!has_snapshot_ || row_index < snapshot_.first_row) return false;
  const uint16_t offset = static_cast<uint16_t>(row_index - snapshot_.first_row);
  if (offset >= snapshot_.row_count || offset >= domain::kRadioPageRows) return false;

  const domain::WifiRow& row = snapshot_.rows[offset];
  if (slot_index < slot_rows_.size()) slot_rows_[slot_index] = row;

  const bool is_bss = row.key.kind == domain::WifiRowKind::kBss;
  out.badge = is_bss ? "BSS" : "TX";
  out.badge_style = is_bss ? BadgeStyle::kPrimaryPill : BadgeStyle::kSecondaryBox;
  out.primary = FormatWifiLabel(row);
  out.rssi = FormatRssi(row.rssi_valid, row.rssi_dbm, false);
  out.age = FormatAge(row.age_s);

  const std::string ch = FormatChannelShort(row.channel);
  if (is_bss) {
    if (row.label_state == domain::LabelState::kAbsent) {
      out.meta = ch + "  " + std::to_string(row.frames) + " frames";
    } else {
      out.meta = FormatMacAddress(row.key.address) + "  " + ch;
    }
  } else {
    if (row.has_bssid) {
      out.meta = ch + "  BSS " + FormatMacAddress(row.bssid);
    } else {
      out.meta = ch + "  " + std::to_string(row.frames) + " frames";
    }
  }
  return true;
}

void WifiScreen::FillDetail(RadioDetailView& out) {
  if (!selected_key_.has_value()) return;

  const domain::WifiRow* active = nullptr;
  if (snapshot_.selected.has_value() && snapshot_.selected->key == *selected_key_) {
    active = &*snapshot_.selected;
  } else if (awaiting_selection_snapshot_ && provisional_selected_.has_value() &&
             provisional_selected_->key == *selected_key_) {
    active = &*provisional_selected_;
  }

  if (active == nullptr) {
    out.header_tag = "Expired";
    out.kind_line = "Entry expired";
    out.kind_accent = false;
    out.title = FormatMacAddress(selected_key_->address);
    out.body = "This entry expired or was evicted from the WiFi table.";
    return;
  }

  const domain::WifiRow& row = *active;
  const bool is_bss = row.key.kind == domain::WifiRowKind::kBss;
  out.header_tag = "Detail";
  out.kind_line = is_bss ? "Observed BSS" : "Observed Transmitter";
  out.kind_accent = true;
  out.title = FormatWifiLabel(row);

  std::string body;
  body += (is_bss ? "BSSID: " : "Address: ") + FormatMacAddress(row.key.address);
  if (is_bss && row.label_state == domain::LabelState::kAbsent) {
    body += "\nSSID: Absent";
  }
  if (row.has_bssid) {
    body += "\nAssociated BSS: " + FormatMacAddress(row.bssid);
  }
  body += "\nChannel: ";
  if (row.channel == 0) {
    body += "Unknown";
  } else {
    body += FormatChannelShort(row.channel) + " (2.4 GHz)";
  }
  body += "\nSignal Strength: " + FormatRssi(row.rssi_valid, row.rssi_dbm, true);
  body += "\nLast seen: " + FormatAge(row.age_s) + " ago";
  body += "\nObserved frames: ";
  if (snapshot_.summary.lower_bound) body += "at least ";
  body += std::to_string(row.frames);
  out.body = std::move(body);
}

void WifiScreen::OnScrollWindow(uint16_t first_row) {
  query_first_row_ = first_row;
  if (actions_.query_changed) actions_.query_changed();
}

void WifiScreen::OnRowPressed(size_t slot_index) {
  if (slot_index < slot_rows_.size()) {
    pressed_row_ = slot_rows_[slot_index];
  } else {
    pressed_row_.reset();
  }
}

void WifiScreen::OnRowPressCancelled() { pressed_row_.reset(); }

void WifiScreen::OnRowClicked(size_t slot_index) {
  std::optional<domain::WifiRow> chosen = pressed_row_;
  pressed_row_.reset();
  if (!chosen.has_value() && slot_index < slot_rows_.size()) {
    chosen = slot_rows_[slot_index];
  }
  if (!chosen.has_value()) return;

  selected_key_ = chosen->key;
  provisional_selected_ = chosen;
  awaiting_selection_snapshot_ = true;
  list_.EnterDetail();
  if (actions_.query_changed) actions_.query_changed();
}

void WifiScreen::OnBackFromDetail() {
  selected_key_.reset();
  provisional_selected_.reset();
  awaiting_selection_snapshot_ = false;
  if (actions_.query_changed) actions_.query_changed();
}

}  // namespace firmware::ui
