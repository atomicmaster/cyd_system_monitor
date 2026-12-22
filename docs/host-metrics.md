<!-- SPDX-License-Identifier: CC-BY-SA-4.0 -->

# Host Metric contract

The macOS adapter runs in the logged-in Operator's per-user LaunchAgent. Ordinary collection requires no root, Full Disk Access, Accessibility, or Screen Recording permission. Apple GPU/ANE Activity Diagnostics and the fixed-purpose privileged helper are deferred to V2 and are not MVP collection or installation requirements.

## Metrics

| Host Metric | Meaning | macOS source | Default cadence |
|---|---|---|---:|
| CPU use | Delta of user, nice, and system ticks relative to all CPU ticks | Public Mach `host_statistics(HOST_CPU_LOAD_INFO)` | 1 s |
| CPU cores | Load of every logical processor in the operating system's own order (never reordered or merged) and its core's kind (Core Kind in [CONTEXT.md](../CONTEXT.md)). More than 64 processors: unsupported. Kinds that cannot be read count as performance | Mach `host_processor_info(PROCESSOR_CPU_LOAD_INFO)`; kinds from the IORegistry `cpuN` nodes' `cluster-type`, named by `hw.perflevelN.name` | 1 s |
| Physical RAM Occupied | Physical total minus free pages; includes reclaimable caches | Public `sysctlbyname("hw.memsize")`, and Mach `host_statistics64(HOST_VM_INFO64)` with `host_page_size` | 1 s |
| Root disk capacity | Capacity and available space of the filesystem containing `/`; APFS volumes are not summed | BSD `statfs("/")`: `f_blocks` and `f_bavail` times `f_bsize`, in bytes | 30 s |
| Disk read/write rate | Total of the byte deltas of every physical storage device, internal and external; mounted disk images (virtual interconnect) are excluded because their traffic is already counted on the disk holding the image. A device that appears makes the total unavailable for one sample; one that disappears stops counting | Public user-space IOKit `IOBlockStorageDriver` statistics | 1 s |
| Interfaces and addresses | Up, running, non-loopback interfaces with usable addresses | BSD `getifaddrs` link entries, `SIOCGIFMEDIA` carrier and `PF_ROUTE` sysctl default routes; SystemConfiguration interface types. IP addresses are not read | 1 s; interface types 30 s or wake |
| Network RX/TX rate | Total of the 64-bit byte-counter deltas of every Active Physical Link (CONTEXT.md); tunnels and other virtual interfaces are never counted, so VPN traffic is not counted twice. A link that joins makes the total unavailable for one sample; one that leaves stops counting | Darwin `net.link.generic.ifdata` sysctl (`NET_RT_IFLIST2` truncates byte counts to 32 bits on macOS 26) | 1 s |
| Host Station Identity | Current `AF_LINK` address of the active WiFi interface, including macOS Private WiFi Address | Public BSD `getifaddrs` | 1 s or link change |
| Host WiFi band/channel | Fresh current association band/channel when available; supports observable/outside-supported-coverage/unknown presentation, never continuous-coverage claims | CoreWLAN in the setup application, sent over the [provider socket](wifi-context-provider.md) | at least 1 s while connected, and on change |
| Current WiFi BSS | Optional SSID/BSSID context when the Operator grants macOS Location Services access | Public CoreWLAN | 1 s or association change |
| Battery charge/state | Current charge and charging state, or absent on hosts without a battery | Public IOPowerSources API | 30 s or power change |
| Battery condition | Best-effort maximum capacity and condition with source age | Defensive parsing of `system_profiler SPPowerDataType -json` | 1 h |
| Component Power Draw | CPU package and discrete GPU power in milliwatts on a batteryless host only (never whole-system or wall power); omitted when a battery is present | None (reported `unsupported`; private SMC interfaces are not used) | 1 s |
| Agent Activity | Exact same-user resolved-binary-path matches for Codex, Claude, Grok Build, Gemini (`agy`), and OpenCode; activity remains unknown without an adapter signal | `libproc` (`proc_listallpids`, `proc_pidinfo`, `proc_pidpath`), plus the event files the agents' hooks write | 5 s |

## Windows sources

The metrics, cadences and availability rules above apply on Windows too ([ADR 0029](adr/0029-support-windows-behind-one-platform-crate.md)). The sources are in `host/platform-windows`; none needs administrator rights.

| Host Metric | Windows source | Difference from macOS |
|---|---|---|
| CPU use | `GetSystemTimes`; kernel time includes idle time, which is taken out | With more than 64 logical processors, Windows reports only one group of them |
| CPU cores | `NtQuerySystemInformation(SystemProcessorPerformanceInformation)`; kinds from `GetSystemCpuSetInformation` efficiency classes and last-level caches, and on AMD CPUs with one class from CPUID `Fn8000_0026` | Unsupported with more than one processor group |
| Physical RAM Occupied | `GlobalMemoryStatusEx`: total minus available | "Available" includes the standby cache, so reclaimable cache is left out. The value is close to Task Manager's "In use", and lower than macOS would report for the same load |
| Root disk capacity | `GetDiskFreeSpaceExW` on the volume that holds the Windows directory | None |
| Disk read/write rate | `IOCTL_DISK_PERFORMANCE` of every physical disk | Disks on a virtual bus (mounted images, Storage Spaces) are left out because their traffic is counted on the disks below |
| Interfaces and addresses | `GetIfTable2`, `GetIpForwardTable2`, `GetIpInterfaceTable` | Filter rows are dropped. Default routes are ordered by route plus interface metric; a pair of `/1` routes, which some VPNs add, ranks before them |
| Network RX/TX rate | The 64-bit counters of `GetIfTable2` | A default route on a virtual switch, bridge or team with the MAC address of a connected adapter counts as that adapter |
| Host Station Identity | The current address of the active WiFi interface in `GetIfTable2` | None |
| Host WiFi band/channel, Current WiFi BSS | None yet | Unavailable until something implements the [provider](wifi-context-provider.md) on Windows |
| Battery charge/state | `GetSystemPowerStatus` | No time to full while charging |
| Battery condition | None | Unsupported with a battery, absent without one |
| Component Power Draw | Collected only when battery charge is `Absent`, on one persistent background thread so `collect` never blocks. CPU package power from PDH `\Energy Meter(*)\Power` (`PdhAddEnglishCounterW`), summing only `RAPL_Package*_PKG` instances (never `_Total` or per-core counters), with first-sample and post-wake re-baselining (`TemporarilyUnavailable`). GPU power from `nvml.dll` loaded strictly from System32 (`LoadLibraryExW` with `LOAD_LIBRARY_SEARCH_SYSTEM32`), summing all NVIDIA GPUs (`Absent` when no NVML/GPU) | Covers only the named CPU package and/or NVIDIA GPU sources, never whole-system or wall power; omitted on laptops so discrete GPUs are never woken |
| Agent Activity | `CreateToolhelp32Snapshot`, the token's user, `QueryFullProcessImageNameW` | Its own [allowlist](agent-integrations.md#windows) |

Sample ages use `QueryInterruptTime`, which keeps counting while the computer sleeps.

## V2 Apple Activity Diagnostics

V2 adds optional GPU and Neural Engine Activity at a candidate five-second cadence through the restricted `powermetrics` helper in [ADR 0016](adr/0016-isolate-apple-activity-diagnostics.md). Supported samplers and fields must be verified on the V2 support matrix. Apple warns that these power estimates may be inaccurate and should not be compared between devices; the product must not convert them into universal utilization percentages. GPU/ANE fields use Metric Availability states and never block other collection.

## Rate behavior

Rates require two samples separated by monotonic elapsed time. The first sample, sleep/wake, hotplug, identity replacement, counter decrease, or parser reset clears the baseline and reports `temporarily unavailable`; none of these conditions represents a measured zero rate.

The daemon sends a complete Host Metric snapshot every second and an immediate complete snapshot after fresh-session negotiation, including reconnect. MVP uses no incremental updates. Slow fields retain their own sample timestamps and become stale after three expected refresh intervals. Snapshot arrival does not refresh an old source sample.

Metric Availability uses available, unsupported, absent, temporarily unavailable, or error. Metric Freshness and adapter enablement are separate: stale values retain their source age, and a disabled adapter is explicitly labeled rather than treated as a measured zero. M2 defines their protocol representation.

## Privacy

Agent adapters inspect same-user process identities and exact resolved executable or bundle paths, never a bare process name, so an unrelated same-named binary is never mistaken for the supported agent; Grok Build's `grok` executable in particular is only recognized under `~/.grok` (`bin/grok`, or the versioned download it links to) because Homebrew separately distributes an unrelated tool under the same bare name. Gemini's `agy` is only recognized at `~/.local/bin/agy`, and OpenCode only at its versioned Homebrew Cellar path `.../Cellar/opencode-v2/<version>/bin/opencode` (the `/opt/homebrew/bin/opencode` link resolves to it). Busy and idle come only from each agent's own hooks through `cyd-host agent-event`, never from CPU use. Adapters do not inspect command-line arguments, which may contain secrets and do not provide trustworthy task state.

macOS gates CoreWLAN SSID/BSSID behind Location Services even though the product does not need coordinates. A foreground setup surface may request this optional permission only after explaining that it enables connected-WiFi identity and stronger Alert correlation; the Operator may skip or deny it without disabling monitoring. No coordinates or movement history are collected or retained.

The daemon supplies Host Station Identity and link state without Location permission when an active WiFi interface is available; absent or unavailable identity remains explicit. Firmware may infer a Host-associated BSS from passively observed frames involving that identity. A granted permission may still yield no SSID/BSSID on some macOS versions, so Association Context Availability distinguishes permission not requested, denied, restricted, authorized but unavailable, unsupported, and error from available context.

## Primary references

- [Mach host statistics](https://developer.apple.com/documentation/kernel/1502863-host_statistics64)
- [VM statistics](https://developer.apple.com/documentation/kernel/vm_statistics64_data_t)
- [APFS capacity semantics](https://developer.apple.com/documentation/foundation/about-apple-file-system)
- [IOBlockStorageDriver statistics](https://developer.apple.com/documentation/kernel/ioblockstoragedriver)
- [64-bit interface data](https://developer.apple.com/documentation/kernel/if_data64)
- [IOPowerSources](https://developer.apple.com/documentation/iokit/iopowersources_h)
- [Metal GPU counter scope](https://developer.apple.com/documentation/metal/gpu-counters-and-counter-sample-buffers)
- [GetIfTable2](https://learn.microsoft.com/windows/win32/api/netioapi/nf-netioapi-getiftable2)
- [MEMORYSTATUSEX](https://learn.microsoft.com/windows/win32/api/sysinfoapi/ns-sysinfoapi-memorystatusex)
- [SYSTEM_POWER_STATUS](https://learn.microsoft.com/windows/win32/api/winbase/ns-winbase-system_power_status)
- [Launch Agent model](https://developer.apple.com/library/archive/documentation/MacOSX/Conceptual/BPSystemStartup/Chapters/CreatingLaunchdJobs.html)
