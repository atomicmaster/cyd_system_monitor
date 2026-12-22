// SPDX-License-Identifier: Apache-2.0
#pragma once

#include <array>
#include <cstddef>
#include <cstdint>
#include <optional>
#include <span>
#include <string>
#include <vector>

namespace cyd::protocol {

// The first production USB slice is deliberately small.  All later metric
// fields are optional extensions; the Host always sends a complete snapshot.
constexpr std::size_t kMaxFrameBytes = 2048;
constexpr std::size_t kSessionIdBytes = 16;
constexpr std::size_t kMaxHostNameBytes = 24; // Pair key 3

enum class Error {
  kNone,
  kTruncated,
  kTooLarge,
  kBadCrc,
  kMalformed,
  kUnsupportedMajor,
  kWrongSession,
  kStaleSequence
};
enum class MessageType : uint8_t {
  kHello = 1,
  kHelloReply = 2,
  kPair = 3,
  kSnapshot = 4,
  kCommand = 5,
  kCommandReply = 6,
  kError = 7
};
enum class Availability : uint8_t {
  kAvailable,
  kUnsupported,
  kAbsent,
  kTemporarilyUnavailable,
  kError
};
enum class Freshness : uint8_t { kFresh, kStale };

struct Version {
  uint8_t major = 1;
  uint8_t minor = 0;
};
struct CpuSnapshot {
  Availability availability = Availability::kTemporarilyUnavailable;
  uint16_t utilization_per_mille = 0;
  uint32_t source_age_ms = 0;
  Freshness freshness = Freshness::kFresh;
  uint32_t configuration_revision = 0;
};
// Physical RAM Occupied: total minus free pages, as two byte counts. The
// display chooses the presentation; used never exceeds total.
struct RamSnapshot {
  Availability availability = Availability::kTemporarilyUnavailable;
  uint64_t used_bytes = 0;
  uint64_t total_bytes = 0;
  uint32_t source_age_ms = 0;
  Freshness freshness = Freshness::kFresh;
};
// Root storage (TB04): capacity and disk I/O with independent availability and
// their own source ages. No freshness field: the device derives freshness from
// the age. When an availability is not kAvailable its value fields are 0.
struct StorageSnapshot {
  Availability capacity_availability = Availability::kTemporarilyUnavailable;
  uint64_t total_bytes = 0;
  uint64_t available_bytes = 0;
  uint32_t capacity_age_ms = 0;
  Availability io_availability = Availability::kTemporarilyUnavailable;
  uint64_t read_bytes_per_s = 0;
  uint64_t write_bytes_per_s = 0;
  uint32_t io_age_ms = 0;
};
// Battery (TB06): charge/state and condition halves with independent
// availability and source ages; no freshness field. A half that is not
// kAvailable carries 0 (or the unknown sentinel kBatteryUnknownU16).
constexpr uint16_t kBatteryUnknownU16 = 0xFFFF;
enum class BatteryState : uint8_t {
  kUnknown,
  kCharging,
  kDischarging,
  kCharged,
  kAcIdle // on AC power, not charging
};
enum class BatteryCondition : uint8_t {
  kUnknown,
  kNormal,
  kServiceRecommended,
  kPoor // poor or replace
};
struct BatteryPowerSnapshot {
  Availability cpu_availability = Availability::kTemporarilyUnavailable;
  uint32_t cpu_mw = 0;
  Availability gpu_availability = Availability::kTemporarilyUnavailable;
  uint32_t gpu_mw = 0;
  uint32_t source_age_ms = 0;
};
struct BatterySnapshot {
  Availability charge_availability = Availability::kTemporarilyUnavailable;
  uint16_t charge_per_mille = 0;
  BatteryState state = BatteryState::kUnknown;
  uint16_t time_remaining_min = kBatteryUnknownU16;
  uint32_t charge_age_ms = 0;
  Availability condition_availability = Availability::kTemporarilyUnavailable;
  uint16_t max_capacity_per_mille = 0;
  BatteryCondition condition = BatteryCondition::kUnknown;
  uint16_t cycle_count = kBatteryUnknownU16;
  uint32_t condition_age_ms = 0;
  // Optional CPU package and GPU power draw (keys 10-14), sent when a host
  // has no battery. All five keys or none; a value is 0 when its availability
  // is not kAvailable.
  std::optional<BatteryPowerSnapshot> power;
};
// Agents (TB07): exact same-user process presence for the five supported
// agents, in fixed slot order [codex, claude, grok, gemini, opencode]; gemini
// and opencode were appended, the first three keep their slots. Busy and idle
// need an adapter that MVP Hosts do not have. Not kAvailable means every state
// is kNotRunning and the device shows `--`, never "not running". No freshness
// field.
constexpr std::size_t kAgentSlots = 5;
enum class AgentState : uint8_t {
  kNotRunning,
  kRunning, // running, activity unknown
  kBusy,
  kIdle
};
struct AgentsSnapshot {
  Availability availability = Availability::kTemporarilyUnavailable;
  uint32_t source_age_ms = 0;
  std::array<AgentState, kAgentSlots> state{};
};
// Network (TB05): primary-route traffic and Host WiFi context, two halves with
// independent availability and source ages; no freshness field. See
// CORE_PROTOCOL.md group 9 for every sentinel. A traffic half that is not
// kAvailable carries zero rates. Only the primary-route interface is reported;
// a tunnel's own rate is labelled via_tunnel and never summed with the
// underlying interface.
enum class RouteKind : uint8_t {
  kUnknown,
  kWifi,
  kEthernet,
  kOther, // another link, e.g. Thunderbolt bridge or cellular
  kNone   // no primary route: offline
};
// Association Context Availability (CONTEXT.md): why SSID/BSSID context is or
// is not usable. Independent of the metric Availability enum.
enum class AssociationContext : uint8_t {
  kAvailable,
  kPermissionNotRequested,
  kDenied,
  kRestricted,
  kAuthorizedUnavailable,
  kUnsupported,
  kError
};
// Host WiFi Coverage: 2.4 GHz is observable (not necessarily captured now);
// 5/6 GHz is outside the board's supported coverage; unknown is explicit.
enum class WifiCoverage : uint8_t { kUnknown, kObservable, kOutsideSupported };
constexpr std::size_t kMacBytes = 6;
constexpr std::size_t kMaxSsidBytes = 32;
constexpr std::size_t kMaxLinks = 8; // active physical links in key 13
struct NetworkSnapshot {
  Availability traffic_availability = Availability::kTemporarilyUnavailable;
  uint32_t traffic_age_ms = 0;
  RouteKind route_kind = RouteKind::kUnknown;
  bool via_tunnel = false;
  uint64_t rx_bytes_per_s = 0;
  uint64_t tx_bytes_per_s = 0;
  AssociationContext context_availability =
      AssociationContext::kPermissionNotRequested;
  uint32_t context_age_ms = 0;
  WifiCoverage coverage = WifiCoverage::kUnknown;
  uint8_t channel = 0; // 0 unknown; 0 whenever coverage is unknown
  // Host Station Identity: independent of Location permission.
  std::optional<std::array<uint8_t, kMacBytes>> station;
  // Only when context_availability is kAvailable; SSID is 0-32 raw octets.
  std::vector<uint8_t> ssid;
  std::optional<std::array<uint8_t, kMacBytes>> bssid;
  // The active physical links (kWifi, kEthernet or kOther), at most kMaxLinks;
  // unset when the Host does not report them (key 13 absent: the device falls
  // back to route_kind). The rates are these links' totals.
  std::optional<std::vector<RouteKind>> links;
};
// CPU cores (W12): the load and kind of each logical processor (thread), in
// the operating system's own order. Not kAvailable means no processors; the
// device then draws no bars, never zeros. No freshness field.
constexpr std::size_t kMaxProcessors = 64; // 32 cores with two threads each
enum class CoreKind : uint8_t {
  kPerformance, // an ordinary or fast core; every core of a uniform CPU
  kEfficient,   // slower and smaller
  kLowPower,    // the slowest, for background work
  kSuper,       // Apple's fastest, above its Performance cores
  kVCache       // a Performance core with stacked cache (AMD 3D V-Cache)
};
constexpr std::size_t kCoreKinds = 5;
struct CoresSnapshot {
  Availability availability = Availability::kTemporarilyUnavailable;
  uint32_t source_age_ms = 0;
  uint8_t count = 0;                          // processors in use below
  std::array<uint8_t, kMaxProcessors> load{}; // percent, 0-100
  std::array<CoreKind, kMaxProcessors> kind{};
};
struct HelloBody {
  uint8_t supported_major = 1;
  uint8_t supported_minor = 0;
  uint32_t capability_bits = 0;
  uint32_t configuration_revision = 0;
  std::optional<uint64_t> utc_ms;
  std::optional<uint32_t> utc_uncertainty_ms;
};
struct PairBody {
  std::array<uint8_t, kSessionIdBytes> sender_identity{};
  std::array<uint8_t, kSessionIdBytes> intended_peer_identity{};
  uint32_t matching_code = 0;
  // The Host's name for people to read (printable ASCII, never identity).
  // Empty when the sender gives none, which leaves key 3 out.
  std::string name;
};
struct CommandBody {
  uint32_t command_identity = 0;
  uint8_t operation = 0; // 1 unpair, 2 calibration reset
  // Required for CommandReply: 0 applied, 1 already applied, 2 rejected.
  std::optional<uint8_t> result;
};
struct Envelope {
  Version version{};
  MessageType type = MessageType::kHello;
  std::array<uint8_t, kSessionIdBytes> session{};
  uint32_t sequence = 0;
  // Optional wall-clock metadata is display/correlation context, never the
  // ordering key for retained evidence (boot identity + sequence are).
  std::optional<uint64_t> utc_ms;
  std::optional<uint32_t> utc_uncertainty_ms;
  // Host local offset from UTC in minutes east (wire value biased by +1440).
  std::optional<int16_t> local_offset_minutes;
  std::vector<uint8_t> body; // bounded opaque body for Error messages
  std::optional<HelloBody> hello;
  std::optional<PairBody> pair;
  std::optional<CommandBody> command;
};
// The optional metric groups of a complete snapshot (CORE_PROTOCOL.md
// "Metric groups"), each present or absent on its own. A new group is one
// member here.
struct SnapshotGroups {
  std::optional<RamSnapshot> ram;
  std::optional<StorageSnapshot> storage;
  std::optional<BatterySnapshot> battery;
  std::optional<AgentsSnapshot> agents;
  std::optional<NetworkSnapshot> network;
  std::optional<CoresSnapshot> cores;
};
struct Decoded {
  Envelope envelope;
  CpuSnapshot cpu{};
  bool has_cpu = false;
  // Absent when the sender did not include them.
  SnapshotGroups groups;
};

uint32_t Crc32(std::span<const uint8_t> bytes);
Error Encode(const Envelope &envelope, std::vector<uint8_t> *frame);
Error EncodeCpuSnapshot(const Envelope &envelope, const CpuSnapshot &cpu,
                        std::vector<uint8_t> *frame);
// A complete snapshot: CPU plus each optional metric group that is present.
Error EncodeSnapshot(const Envelope &envelope, const CpuSnapshot &cpu,
                     const SnapshotGroups &groups, std::vector<uint8_t> *frame);
Error Decode(std::span<const uint8_t> frame, Decoded *result);
const char *ErrorName(Error error);

// Session sequence handling is separate from byte decoding so a reconnect can
// atomically discard all messages from the prior negotiated session.
class SessionReceiver {
public:
  Error Accept(const Decoded &decoded);
  void Reset(std::array<uint8_t, kSessionIdBytes> session);

private:
  std::array<uint8_t, kSessionIdBytes> session_{};
  uint32_t last_sequence_ = 0;
  bool active_ = false;
};

// Byte-stream framer for the serial link.  Bytes may arrive in any
// fragmentation.  A frame whose length or CRC is invalid cannot be trusted to
// mark its own end, so the framer discards one byte and rescans; a frame with
// a valid length and CRC but a bad body is consumed whole and reported.
class FrameStream {
public:
  struct Result {
    Error error = Error::kNone;
    Decoded decoded;
  };
  void Push(std::span<const uint8_t> bytes);
  // Returns false when more bytes are needed.
  bool Next(Result *result);
  // Gives up on a stalled partial frame: discards one byte so the caller can
  // rescan (call Next() again). For use after an idle gap in the byte stream.
  void DropLeadingByte();
  std::size_t dropped_bytes() const { return dropped_bytes_; }
  std::size_t buffered_bytes() const { return buffer_.size(); }

private:
  std::vector<uint8_t> buffer_;
  std::size_t dropped_bytes_ = 0;
};

} // namespace cyd::protocol
