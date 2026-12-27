// SPDX-License-Identifier: Apache-2.0
#include "firmware/ui/ble_screen.hpp"

#include <algorithm>
#include <cstdio>
#include <string>
#include <utility>

namespace firmware::ui {
namespace {

namespace domain = firmware::domain;

const char* AddressBadge(domain::BleAddressKind kind) {
  switch (kind) {
    case domain::BleAddressKind::kPublic:
      return "PUB";
    case domain::BleAddressKind::kNonResolvable:
      return "NRPA";
    case domain::BleAddressKind::kResolvable:
      return "RPA";
    case domain::BleAddressKind::kStatic:
      return "STAT";
    case domain::BleAddressKind::kReserved:
      return "RES";
  }
  return "RES";
}

BadgeStyle AddressBadgeStyle(domain::BleAddressKind kind) {
  switch (kind) {
    case domain::BleAddressKind::kPublic:
      return BadgeStyle::kPrimaryPill;
    case domain::BleAddressKind::kNonResolvable:
    case domain::BleAddressKind::kResolvable:
      return BadgeStyle::kTertiaryPill;
    case domain::BleAddressKind::kStatic:
      return BadgeStyle::kQuaternaryBox;
    case domain::BleAddressKind::kReserved:
      return BadgeStyle::kMutedBox;
  }
  return BadgeStyle::kMutedBox;
}

const char* AddressKindText(domain::BleAddressKind kind) {
  switch (kind) {
    case domain::BleAddressKind::kPublic:
      return "Public";
    case domain::BleAddressKind::kNonResolvable:
      return "Random (non-resolvable)";
    case domain::BleAddressKind::kResolvable:
      return "Random (resolvable)";
    case domain::BleAddressKind::kStatic:
      return "Random (static)";
    case domain::BleAddressKind::kReserved:
      return "Random (reserved)";
  }
  return "Unknown";
}

const char* FormatText(domain::BleFormat format) {
  switch (format) {
    case domain::BleFormat::kNone:
      return "None";
    case domain::BleFormat::kIBeacon:
      return "iBeacon";
    case domain::BleFormat::kEddystoneUid:
      return "Eddystone UID";
    case domain::BleFormat::kEddystoneUrl:
      return "Eddystone URL";
    case domain::BleFormat::kEddystoneTlm:
      return "Eddystone TLM";
    case domain::BleFormat::kEddystoneIncomplete:
      return "Eddystone (incomplete)";
    case domain::BleFormat::kFindMyPattern:
      return "Find My-pattern";
  }
  return "None";
}

std::string FormatPduType(uint8_t adv_type) {
  switch (adv_type) {
    case 0x00:
      return "ADV_IND (0x00)";
    case 0x01:
      return "ADV_DIRECT_IND (0x01)";
    case 0x02:
      return "ADV_SCAN_IND (0x02)";
    case 0x03:
      return "ADV_NONCONN_IND (0x03)";
    case 0x04:
      return "SCAN_RSP (0x04)";
    default: {
      char buf[16];
      std::snprintf(buf, sizeof buf, "Type 0x%02x", static_cast<unsigned>(adv_type));
      return buf;
    }
  }
}

std::string FormatHex16(uint16_t value) {
  char buf[8];
  std::snprintf(buf, sizeof buf, "0x%04x", static_cast<unsigned>(value));
  return buf;
}

std::string FormatHex8(uint8_t value) {
  char buf[8];
  std::snprintf(buf, sizeof buf, "0x%02x", static_cast<unsigned>(value));
  return buf;
}

std::string FormatUuid16Bytes(const std::array<uint8_t, 16>& b) {
  char buf[40];
  std::snprintf(buf, sizeof buf,
                "%02x%02x%02x%02x-%02x%02x-%02x%02x-%02x%02x-%02x%02x%02x%02x%02x%02x", b[0], b[1],
                b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9], b[10], b[11], b[12], b[13], b[14],
                b[15]);
  return buf;
}

std::string FormatUuid(const domain::BleDetail::Uuid& uuid) {
  if (uuid.size == 2) {
    char buf[8];
    std::snprintf(buf, sizeof buf, "0x%02x%02x", uuid.bytes[0], uuid.bytes[1]);
    return buf;
  }
  if (uuid.size == 4) {
    char buf[12];
    std::snprintf(buf, sizeof buf, "0x%02x%02x%02x%02x", uuid.bytes[0], uuid.bytes[1],
                  uuid.bytes[2], uuid.bytes[3]);
    return buf;
  }
  if (uuid.size == 16) {
    return FormatUuid16Bytes(uuid.bytes);
  }
  return "?";
}

RadioSummaryView BuildSummary(const domain::BleSnapshot& snap) {
  RadioSummaryView view;
  const auto& s = snap.summary;
  switch (s.state) {
    case domain::RadioState::kOperatorDisabled:
      view.line1 = "Radio disabled";
      view.line2 = "BLE observation is turned off";
      view.suppress_rows = true;
      view.empty_message = "Radio disabled";
      view.empty_action = "Turn on in Settings";
      return view;
    case domain::RadioState::kFault:
      view.line1 = "Radio fault";
      view.line2 = "BLE receiver unavailable";
      view.suppress_rows = true;
      view.empty_message = "Radio fault - BLE observation unavailable";
      return view;
    case domain::RadioState::kNoData:
      view.line1 = "State: no-data";
      view.line2 = "Coverage unknown - waiting for window";
      view.empty_message = "no-data - coverage unknown";
      return view;
    case domain::RadioState::kGap:
      view.line1 = "Coverage gap";
      if (s.dropped > 0) view.line1 += "  Drop " + std::to_string(s.dropped);
      view.line2 = "Latest window incomplete - rate --";
      view.empty_message = "Coverage gap - latest window lost";
      return view;
    case domain::RadioState::kObserving:
      break;
  }

  const std::string rate =
      s.rates_valid ? (FormatRateX10(snap.advertisements_x10) + "/s") : std::string("--");
  if (s.lower_bound) {
    view.line1 = "at least  Adv " + rate + "  TX " + std::to_string(snap.transmitter_count) +
                 "  Drop " + std::to_string(s.dropped);
    view.line2 = "Lower bound  Evicted " + std::to_string(s.evicted) + "  Malformed " +
                 std::to_string(s.malformed);
  } else {
    view.line1 = "Adv " + rate + "  TX " + std::to_string(snap.transmitter_count) + "  Drop " +
                 std::to_string(s.dropped);
    view.line2 = "Observing  Evicted " + std::to_string(s.evicted) + "  Malformed " +
                 std::to_string(s.malformed);
  }

  if (s.lower_bound) {
    view.empty_message = "No entries retained (counts are at least)";
  } else if (!s.rates_valid) {
    view.empty_message = "Waiting for eligible observation window";
  } else {
    view.empty_message = "No transmitters observed";
  }
  return view;
}

}  // namespace

BleScreen::BleScreen(lv_obj_t* parent, Actions actions)
    : actions_(std::move(actions)),
      list_(parent, "BLE",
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

BleScreen::~BleScreen() = default;

domain::BleQuery BleScreen::query() const {
  return domain::BleQuery{
      .first_row = query_first_row_,
      .selected = selected_key_,
  };
}

void BleScreen::Update(const domain::BleSnapshot& snapshot) {
  snapshot_ = snapshot;
  has_snapshot_ = true;

  if (selected_key_.has_value()) {
    if (snapshot_.selected.has_value() && snapshot_.selected->row.key == *selected_key_) {
      awaiting_selection_snapshot_ = false;
      provisional_selected_ = snapshot_.selected->row;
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

bool BleScreen::FillRow(size_t slot_index, uint16_t row_index, RadioListRowView& out) {
  if (!has_snapshot_ || row_index < snapshot_.first_row) return false;
  const uint16_t offset = static_cast<uint16_t>(row_index - snapshot_.first_row);
  if (offset >= snapshot_.row_count || offset >= domain::kRadioPageRows) return false;

  const domain::BleRow& row = snapshot_.rows[offset];
  if (slot_index < slot_rows_.size()) slot_rows_[slot_index] = row;

  out.badge = AddressBadge(row.key.kind);
  out.badge_style = AddressBadgeStyle(row.key.kind);
  out.primary = FormatMacAddress(row.key.address);
  out.rssi = FormatRssi(row.rssi_valid, row.rssi_dbm, false);
  out.age = FormatAge(row.age_s);

  if (row.format != domain::BleFormat::kNone) {
    out.meta = FormatText(row.format);
    if (row.has_company) out.meta += "  " + FormatHex16(row.company_id);
  } else if (row.has_company) {
    out.meta = std::string(AddressKindText(row.key.kind)) + "  " + FormatHex16(row.company_id);
  } else {
    out.meta = AddressKindText(row.key.kind);
  }
  return true;
}

void BleScreen::FillDetail(RadioDetailView& out) {
  if (!selected_key_.has_value()) return;

  const domain::BleDetail* full = nullptr;
  const domain::BleRow* row = nullptr;
  if (snapshot_.selected.has_value() && snapshot_.selected->row.key == *selected_key_) {
    full = &*snapshot_.selected;
    row = &full->row;
  } else if (awaiting_selection_snapshot_ && provisional_selected_.has_value() &&
             provisional_selected_->key == *selected_key_) {
    row = &*provisional_selected_;
  }

  if (row == nullptr) {
    out.header_tag = "Expired";
    out.kind_line = "Entry expired";
    out.kind_accent = false;
    out.title = FormatMacAddress(selected_key_->address);
    out.body = std::string("Address type: ") + AddressKindText(selected_key_->kind) +
               "\nThis entry expired or was evicted from the BLE table.";
    return;
  }

  out.header_tag = "Detail";
  out.kind_line = "Observed Transmitter";
  out.kind_accent = true;
  out.title = FormatMacAddress(row->key.address);

  std::string body;
  body += std::string("Address type: ") + AddressKindText(row->key.kind);
  body += "\nSignal Strength: " + FormatRssi(row->rssi_valid, row->rssi_dbm, true);
  body += "\nPDU type: " + FormatPduType(row->advertising_type);
  body += std::string("\nFormat: ") + FormatText(row->format);
  if (row->has_company) {
    body += "\nCompany ID: " + FormatHex16(row->company_id);
  }
  if (full != nullptr) {
    if (full->has_flags) {
      body += "\nAD flags: " + FormatHex8(full->flags);
    }
    const size_t uuid_count = std::min<size_t>(full->uuid_count, full->uuids.size());
    if (uuid_count > 0 || full->uuids_incomplete) {
      body += "\nUUIDs: ";
      for (size_t i = 0; i < uuid_count; ++i) {
        if (i > 0) body += ", ";
        body += FormatUuid(full->uuids[i]);
      }
      if (full->uuids_incomplete) {
        body += uuid_count > 0 ? " (incomplete, more omitted)" : "Incomplete";
      }
    }
    if (row->format == domain::BleFormat::kIBeacon) {
      body += "\niBeacon UUID: " + FormatUuid16Bytes(full->beacon_uuid);
      char ibeacon[64];
      std::snprintf(ibeacon, sizeof ibeacon, "\niBeacon: major %u, minor %u, measured %d dBm",
                    static_cast<unsigned>(full->beacon_major),
                    static_cast<unsigned>(full->beacon_minor),
                    static_cast<int>(full->beacon_power_dbm));
      body += ibeacon;
    }
  }
  body += "\nLast seen: " + FormatAge(row->age_s) + " ago";
  body += "\nReports: ";
  if (snapshot_.summary.lower_bound) body += "at least ";
  body += std::to_string(row->reports);
  out.body = std::move(body);
}

void BleScreen::OnScrollWindow(uint16_t first_row) {
  query_first_row_ = first_row;
  if (actions_.query_changed) actions_.query_changed();
}

void BleScreen::OnRowPressed(size_t slot_index) {
  if (slot_index < slot_rows_.size()) {
    pressed_row_ = slot_rows_[slot_index];
  } else {
    pressed_row_.reset();
  }
}

void BleScreen::OnRowPressCancelled() { pressed_row_.reset(); }

void BleScreen::OnRowClicked(size_t slot_index) {
  std::optional<domain::BleRow> chosen = pressed_row_;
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

void BleScreen::OnBackFromDetail() {
  selected_key_.reset();
  provisional_selected_.reset();
  awaiting_selection_snapshot_ = false;
  if (actions_.query_changed) actions_.query_changed();
}

}  // namespace firmware::ui
