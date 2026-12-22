// SPDX-License-Identifier: Apache-2.0
#include "nvs/pairing_store.hpp"

#include <array>
#include <span>

#include "esp_log.h"
#include "esp_random.h"
#include "nvs.h"
#include "nvs_flash.h"

namespace firmware::platform::esp32::nvs {
namespace {

constexpr const char* kTag = "fw.pairing";
constexpr const char* kNamespace = "fw_pair";
constexpr const char* kDeviceKey = "device";
constexpr const char* kHostsKey = "hosts";
constexpr const char* kLegacyHostKey = "host";
constexpr size_t kMaxListBytes =
    2 + firmware::domain::kMaxPairedHosts *
            (sizeof(firmware::domain::Identity) + 1 + cyd::protocol::kMaxHostNameBytes);

// ESP_ERR_NVS_NOT_FOUND when there is none (or no namespace yet); any other
// error means there may be one that could not be read.
esp_err_t ReadBlob(const char* key, void* out, size_t& size) {
  nvs_handle_t handle;
  esp_err_t err = nvs_open(kNamespace, NVS_READONLY, &handle);
  if (err != ESP_OK) return err;
  err = nvs_get_blob(handle, key, out, &size);
  nvs_close(handle);
  return err;
}

esp_err_t ReadIdentity(const char* key, firmware::domain::Identity& out) {
  size_t size = out.size();
  const esp_err_t err = ReadBlob(key, out.data(), size);
  return err == ESP_OK && size != out.size() ? ESP_ERR_NVS_INVALID_LENGTH : err;
}

// NVS writes the new value before it erases the old one, so a power cut leaves
// one of the two.
bool WriteBlob(const char* key, std::span<const uint8_t> value) {
  nvs_handle_t handle;
  if (nvs_open(kNamespace, NVS_READWRITE, &handle) != ESP_OK) return false;
  const bool ok = nvs_set_blob(handle, key, value.data(), value.size()) == ESP_OK &&
                  nvs_commit(handle) == ESP_OK;
  nvs_close(handle);
  return ok;
}

}  // namespace

firmware::domain::Identity NvsPairingStore::DeviceIdentity() {
  if (device_) return *device_;
  firmware::domain::Identity identity{};
  const esp_err_t err = ReadIdentity(kDeviceKey, identity);
  if (err != ESP_OK) {
    esp_fill_random(identity.data(), identity.size());
    // Only a missing or damaged identity is replaced for good: one that could not
    // be read may read fine on the next boot, and the paired Host knows it.
    if (err != ESP_ERR_NVS_NOT_FOUND && err != ESP_ERR_NVS_INVALID_LENGTH) {
      ESP_LOGE(kTag, "cannot read the device identity (%s); using a temporary one",
               esp_err_to_name(err));
    } else if (!WriteBlob(kDeviceKey, identity)) {
      ESP_LOGE(kTag, "cannot store the device identity; it will change on the next boot");
    }
  }
  device_ = identity;
  return identity;
}

firmware::domain::PairedHosts NvsPairingStore::LoadPairedHosts() {
  unreadable_ = false;
  std::array<uint8_t, kMaxListBytes> bytes{};
  size_t size = bytes.size();
  esp_err_t err = ReadBlob(kHostsKey, bytes.data(), size);
  if (err == ESP_OK) {
    if (auto hosts = firmware::domain::DecodePairedHosts({bytes.data(), size})) return *hosts;
    err = ESP_ERR_NVS_INVALID_LENGTH;
  }
  if (err == ESP_ERR_NVS_NOT_FOUND) {
    // Firmware before the list stored one computer, without a name.
    firmware::domain::Identity host{};
    err = ReadIdentity(kLegacyHostKey, host);
    if (err == ESP_OK) return {{host, {}}};
    if (err == ESP_ERR_NVS_NOT_FOUND) return {};
  }
  // Damaged contents cannot be recovered, so pairing starts over. Any other error
  // may pass: the stored list stays until a restart reads it.
  unreadable_ = err != ESP_ERR_NVS_INVALID_LENGTH;
  ESP_LOGE(kTag, "cannot read the paired computers (%s)", esp_err_to_name(err));
  return {};
}

bool NvsPairingStore::SavePairedHosts(const firmware::domain::PairedHosts& hosts) {
  if (unreadable_) return false;
  const auto bytes = firmware::domain::EncodePairedHosts(hosts);
  if (!WriteBlob(kHostsKey, bytes)) return false;
  // The list wins over the old entry, so a failure to erase that is harmless.
  nvs_handle_t handle;
  if (nvs_open(kNamespace, NVS_READWRITE, &handle) == ESP_OK) {
    if (nvs_erase_key(handle, kLegacyHostKey) == ESP_OK) nvs_commit(handle);
    nvs_close(handle);
  }
  return true;
}

}  // namespace firmware::platform::esp32::nvs
