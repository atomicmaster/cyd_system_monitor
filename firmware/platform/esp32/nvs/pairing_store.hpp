// SPDX-License-Identifier: Apache-2.0
#pragma once

#include "firmware/domain/host_link.hpp"

namespace firmware::platform::esp32::nvs {

// The paired computers persisted in NVS. The device identity is generated once
// (hardware RNG) on first use and never changes; a computer is stored only
// after touch confirmation. Identities are confirmation data, not secrets.
class NvsPairingStore : public firmware::domain::PairingStore {
 public:
  firmware::domain::Identity DeviceIdentity() override;
  firmware::domain::PairedHosts LoadPairedHosts() override;
  bool SavePairedHosts(const firmware::domain::PairedHosts& hosts) override;

 private:
  // One identity for the whole boot, whatever the storage does.
  std::optional<firmware::domain::Identity> device_;
  // A list that is there but could not be read must not be overwritten.
  bool unreadable_ = false;
};

}  // namespace firmware::platform::esp32::nvs
