// SPDX-License-Identifier: Apache-2.0
#include "nvs/pairing_store.hpp"

#include "esp_log.h"
#include "esp_random.h"
#include "nvs.h"
#include "nvs_flash.h"

namespace firmware::platform::esp32::nvs {
namespace {

constexpr const char* kTag = "fw.pairing";
constexpr const char* kNamespace = "fw_pair";
constexpr const char* kDeviceKey = "device";
constexpr const char* kHostKey = "host";

// ESP_ERR_NVS_NOT_FOUND when there is none (or no namespace yet); any other
// error means there may be one that could not be read.
esp_err_t ReadIdentity(const char* key, firmware::domain::Identity& out) {
  nvs_handle_t handle;
  esp_err_t err = nvs_open(kNamespace, NVS_READONLY, &handle);
  if (err != ESP_OK) return err;
  size_t size = out.size();
  err = nvs_get_blob(handle, key, out.data(), &size);
  if (err == ESP_OK && size != out.size()) err = ESP_ERR_NVS_INVALID_LENGTH;
  nvs_close(handle);
  return err;
}

bool WriteIdentity(const char* key, const firmware::domain::Identity& value) {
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
    } else if (!WriteIdentity(kDeviceKey, identity)) {
      ESP_LOGE(kTag, "cannot store the device identity; it will change on the next boot");
    }
  }
  device_ = identity;
  return identity;
}

std::optional<firmware::domain::Identity> NvsPairingStore::PairedHost() {
  firmware::domain::Identity host{};
  if (ReadIdentity(kHostKey, host) != ESP_OK) return std::nullopt;
  return host;
}

bool NvsPairingStore::SavePairedHost(const firmware::domain::Identity& host) {
  return WriteIdentity(kHostKey, host);
}

bool NvsPairingStore::ClearPairedHost() {
  nvs_handle_t handle;
  if (nvs_open(kNamespace, NVS_READWRITE, &handle) != ESP_OK) return false;
  const esp_err_t erased = nvs_erase_key(handle, kHostKey);
  const bool ok =
      (erased == ESP_OK || erased == ESP_ERR_NVS_NOT_FOUND) && nvs_commit(handle) == ESP_OK;
  nvs_close(handle);
  return ok;
}

}  // namespace firmware::platform::esp32::nvs
