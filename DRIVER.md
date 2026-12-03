# Virtual audio devices: architecture, signing and deployment

Status: **Adopted** (2026-11-26, user decision "Option 1, hybrid"). Virtual devices use **USB/IP plus Windows' built-in USB Audio drivers** instead of a custom kernel-mode audio driver, and each audio route uses the fastest transport that works for it ("hybrid", below). The transport stays modular, so a signed kernel driver can replace it later.

## Why USB/IP

Windows only exposes playback and recording endpoints created by a kernel-mode audio driver. A custom driver must be Microsoft-signed to load with Secure Boot on. Signing needs an EV code-signing certificate (a few hundred dollars a year, normally issued to a registered business) and a Partner Center account. Self-signed drivers need test mode, which Secure Boot forbids and which many games' anti-cheat rejects.

**USB/IP avoids writing any kernel code.** Windows already ships signed drivers for USB audio interfaces (`usbaudio.sys` for UAC1, `usbaudio2.sys` for UAC2). If Windows believes a USB audio interface is plugged in, it creates real, standard endpoints for it. USB/IP lets a program supply that USB device over a socket. The Tidepool engine acts as the "USB audio interface" over 127.0.0.1.

```
 Discord / OBS / game ─ WASAPI ─ Windows audio engine ──┐ endpoint loopback (tap)
        │                                              │
 usbaudio.sys / usbaudio2.sys   (Windows, Microsoft-signed)
        │                                              │
 USB stack ─ usbip2_ude + usbip2_filter  (usbip-win2, Microsoft-signed)
        │  TCP 127.0.0.1 only                          │
 Tidepool engine: USB/IP server ─ emulated USB Audio device ─ mixer
                  (user mode, Rust, no kernel code)
```

## Hybrid transport: the fastest path per route

Measured on this PC (2026-11-26, `tidepool-engine --measure-routes --uac2`, two runs, medians; details in PERFORMANCE.md):

| Path | How | One way |
|---|---|---|
| Physical devices (headphones, microphone) | Direct WASAPI, IAudioClient3 low-latency periods | headphones 16.0 ms (11.0 ms in Low output mode); mic ≥ 3.5 ms (see below) |
| App → Tidepool (apps playing into a cable) | **Endpoint loopback** of the cable's playback endpoint (default) | **20.0 ms** (UAC1 and UAC2) |
| | USB/IP playback stream | 33.7 ms (UAC1), 43.5 ms (UAC2) |
| | Process loopback | 55 ms |
| Tidepool → app (apps recording from a cable) | USB/IP recording stream (the only path a user-mode program has) | 39–40 ms (UAC1 and UAC2) |
| App → Tidepool → app (e.g. game into Discord), whole path | Endpoint loopback in, USB/IP out, through the full mixer | **63 ms** measured end to end |

How each route is served:
- **Physical devices always use WASAPI directly**, never USB/IP: microphone strips, headphone and speaker buses, and monitoring your own microphone. ASIO for physical interfaces is on the roadmap (Phase 6).
- **What apps play into a cable** reaches Tidepool through Windows' endpoint loopback, inside the audio engine and before the USB path. That's 14 ms faster than reading the USB packets. Tidepool keeps a silent stream open on the cable so the loopback delivers packets continuously, even when no app plays. Per cable, the USB stream can be chosen instead ("Hear apps via the USB stream").
- **What Tidepool sends to apps** (a bus feeding a cable's microphone) has to use the USB/IP recording stream: without a kernel driver, a program can't create a capture endpoint any other way.
- **UAC1 is the default cable model** (lower latency on the playback side). UAC2 is available per cable for future multichannel and high-rate cables.
- Tidepool's own "follow the Windows default" streams never follow the default onto one of its own cables. That would loop its output back into itself. While Windows points a default at a cable, those streams use the user's previous default device instead.

Measured alternatives:
- **usbip-win2 `--receive-mode low-latency`**: no latency difference (33.6 vs 33.8 ms playback, 39.0 vs 40.1 ms recording), but far more robust under load (below). **Adopted as Tidepool's default** (2026-11-27).
- **Process loopback** for cables: 35 ms slower than endpoint loopback. It stays the candidate for *per-app* capture (see "Per-app processing").

## Per-app processing without duplicate playback (investigation)

The goal is to process one app (a game, a browser) separately without hearing it twice: once directly and once processed.

| Approach | Result (2026-11-26) |
|---|---|
| Process loopback of an app that plays straight to the headphones | Works, but the app is also heard directly, so it's heard twice. Not usable on its own |
| Mute the app in the Windows volume mixer, capture it with process loopback | ❌ **Process loopback is post-mute**: 0 of 8 clicks heard while muted (endpoint loopback and USB/IP likewise 0/8). Windows applies the mute before the loopback tap |
| App plays into a Tidepool cable, Tidepool taps the cable | ✅ No duplicates (the cable reaches no speakers). One strip per cable; apps sharing a cable share a strip |
| App plays into a cable, Tidepool separates apps with process loopback | Works, but costs 55 ms instead of 20 ms. It would let many apps share one cable and still get their own strips |

Conclusion: **independent per-app effects without duplicates need the app to play into a cable.** Since Phase 2 (2026-11-27), there are two ways to get a separate strip per app:
- **A cable per app** (fastest: 20 ms in; up to 8 cables).
- **App strips** (strip source "App": process loopback of that app and its child processes, wherever they play, followed across app restarts; 55 ms in). Many apps can share one "sink" cable and still get their own strips.

Tidepool can also move an app to a cable itself: the Apps page's "Plays to" uses `IAudioPolicyConfigFactory` (`crates/engine/src/win/approuting.rs`), the undocumented per-app device interface that Windows' own App volume and device preferences page uses. Because it changes a Windows setting, it asks first (its own permission, separate from the default-devices one).

Implementation notes:
- Process loopback needs `ActivateAudioInterfaceAsync` with a VT_BLOB PROPVARIANT. The `windows` crate gives PROPVARIANT a `Drop` that calls `PropVariantClear`, which `CoTaskMemFree`s the blob pointer. If that pointer is on the stack, the result is heap corruption (exit code 0xC0000374). Tidepool wraps it in `ManuallyDrop` (`crates/engine/src/win/loopback.rs`).
- Process loopback delivers 100 packets per second (10 ms) even while the target app is silent, so it provides a clock.

## Keeping the user's default devices

Windows makes a newly attached USB audio device the default playback and recording device. Observed here: it does so on a cable's **first** arrival. When Tidepool had already switched the defaults back, reattaching the same cable (same serial number) did **not** switch them again. Detaching restores the previous defaults.

Tidepool's guard (`crates/engined/src/defaults.rs`):
1. Right before attaching cables, it remembers the current defaults: both directions, normal and communications roles. It never remembers a cable.
2. For 30 seconds after an attach, if a default switches to one of Tidepool's cables, it switches it back. Defaults the user picks later, including a cable, are left alone.
3. **It only acts with permission.** The setting "Keep my default devices" is on by default, but the first time a restore is needed the engine asks (`PermissionRequest` event; the window shows "Allow / Not now / Don't ask again"). Nothing changes until the user answers Allow. The answer is saved and can be changed on the Audio page.

Verified live on 2026-11-26: two cables attached and Windows switched both defaults to "Tidepool Chat". The window asked for permission. After the user clicked Allow, all four defaults went back to Headphones and the Scarlett microphone. Tidepool's own A1 output stayed on the headphones throughout.

Default devices are changed through the undocumented `IPolicyConfig` interface (`crates/engine/src/win/policy.rs`), the same one EarTrumpet, SoundSwitch and the Sound control panel use.

## Transport driver: usbip-win2

- Project: [vadimgrn/usbip-win2](https://github.com/vadimgrn/usbip-win2), BSD-2-Clause. It's a USB/IP *client* for Windows: a UDE-based virtual host controller (`usbip2_ude`) plus a filter driver (`usbip2_filter`). We use only its released, signed build as a dependency. Tidepool doesn't include or copy any of its code.
- Release notes say x64 builds since 0.9.7.5 are "WHLK certified", and that "the installer and all binaries are signed by Microsoft" (via the Open Source Codesigning Initiative, OSSign). The latest release, 0.9.8.1 (2026-09-27), links a Microsoft Hardware Certification Report. It also warns of "possibility of regression errors" after a large AI-assisted review.
- Install notes from its README: an admin prompt, **all USB 3.0 hubs restart during installation** (USB devices briefly disconnect), a **reboot is required** after install or removal, and creating a restore point first is recommended.
- Compatibility evidence: [tarekwasfy01/Virtual-Cables](https://github.com/tarekwasfy01/Virtual-Cables) (BSD-2-Clause, "experimental") emulates UAC1 audio devices over usbip-win2. We only use it as evidence that the approach works; none of its code is used.
- Tidepool drives the installed `usbip.exe`: `--tcp-port <port> attach --remote 127.0.0.1 --bus-id 1-<cable id> --once --terse` and `detach --port <hub port>`. It runs with no console window, and no admin rights are needed.

### Verification (2026-11-26)

| Check | Result |
|---|---|
| Installer `USBip-0.9.8.1-x64.exe` SHA-256 | `38cad6d4…a8518a`, matches GitHub's published digest |
| Installer Authenticode signature | **Valid**: EV certificate "Cloudyne Systems (Scheibling Consulting AB)", issued by GlobalSign EV CodeSigning CA, timestamped by Microsoft's time-stamping service. This is OSSign's operator. Note: it's not a Microsoft signature on the *installer*, contrary to the 0.9.7.5 notes |
| Microsoft Defender scan of the installer | **No threats found** (definitions 1.463.481.0) |
| This PC before install | Secure Boot **on**, Memory Integrity (HVCI) **running**, VBS running, test signing off |
| Restore point before install | Created ("Before usbip-win2 (Tidepool)") |
| Install (user approved) | Installer exit code 0, 74 s. Packages `oem15.inf` (usbip2_filter) and `oem16.inf` (usbip2_ude), version 12.1.30.403, dated 2026-09-22 |
| Driver package signer (`pnputil /enum-drivers`) | **Microsoft Windows Hardware Compatibility Publisher** (WHCP/WHQL) for both |
| Kernel-mode policy (`signtool verify /kp /c <cat> <sys>`) | **Both verified, 0 errors.** Catalog chain: Microsoft Root CA 2010 → Microsoft Windows Third Party Component CA 2012 → Hardware Compatibility Publisher, with a Microsoft timestamp. The `.sys` files' *embedded* signature is a developer test certificate (the WDK adds one at build time). Windows trusts these PnP drivers through the Microsoft-signed catalog, so `signtool /kp` without `/c` reports a failure that isn't relevant |
| Loads after reboot with Secure Boot + HVCI on | ✅ "USBip 3.X Emulated Host Controller" OK; `usbip2_ude` and `usbip2_filter` running; Secure Boot on, Memory Integrity running |

If Windows ever blocks the driver (unsigned or HVCI-incompatible), it refuses to load it; it doesn't silently weaken security. In that case: uninstall and fall back to Plan B.

## Proof-of-concept results (2026-11-26)

| Criterion | Result |
|---|---|
| 1. Signed driver loads with Secure Boot + HVCI | ✅ (above) |
| 2. Endpoints appear | ✅ Attach needs no admin. It creates **Speakers (name)** and **Microphone (name)**, 2 ch, 48 kHz, openable by any WASAPI app |
| 3. Independent cables | ✅ Clicks played into one cable were **never** detected on another (0/6 both ways); control on the same cable 6/6 |
| 3b. Clean through Windows and the mixer | ✅ A −60 dBFS tone through game cable → loopback tap → mixer → bus → chat cable → app arrived at −63.4 dBFS RMS (theory −63.0), 0 dropouts in 22 s |
| 4. Latency | Hybrid: 20 ms into Tidepool, 39 ms out of it, 63 ms app to app. The < 10 ms target isn't reachable through Windows' USB class drivers (see below) |
| 5. Stability | ✅ 30 minutes with 0 dropouts in normal operation; full-CPU stress handled by low-latency receive mode (9 ms of dropouts); sleep/wake recovered by itself (TESTING.md) |
| 6. Cost | ✅ Engine with two streaming cables, mic and headphones: 0.20% of total CPU (3.1% of one core), 17.7 MB working set |

**Where the time goes** (server URB statistics):
- Windows' UAC1 driver sends playback in 10-packet (10 ms) URBs with 20 ms queued.
- It requests recording in 10 ms URBs.
- The cable endpoints offer only 10 ms engine periods. IAudioClient3 low-latency periods aren't offered: 480 frames is both the minimum and the default, for UAC1 and UAC2 alike.
- The endpoint loopback tap skips the playback-side URB queue entirely. The recording side can't be shortened from user mode.
- No documented setting changes the class drivers' 10 ms URBs or periods. [usbip-win2 #207](https://github.com/vadimgrn/usbip-win2/issues/207) (20 ms bursts) is ruled out: that was a missing root-hub filter, and `usbip2_filter` runs here.

### UAC2 experiment

A **USB Audio 2.0 high-speed** device (interface association, clock source, UAC2 terminals and streams, 24-bit in 4-byte slots, 1 ms interval, PID 0x0002) binds to **`usbaudio2.sys`**. Its only stalled request is the Microsoft OS string descriptor (0xEE), which is normal. Playback via USB is 10 ms slower than UAC1 (43.5 vs 33.7 ms), recording is the same (39 ms), and the loopback tap is the same (20 ms). It's kept for multichannel and 96 kHz+ cables, which UAC1 at full speed can't carry (1023 bytes per millisecond per endpoint).

## What the current architecture can't do (documented limitations)

- **< 10 ms added latency through a virtual cable.** Apps recording from a cable get Tidepool's audio about 39 ms after Tidepool sends it, and apps playing into one reach Tidepool after about 20 ms. Only a custom WaveRT kernel driver can offer the small periods that would fix this, and it needs Microsoft signing (Plan B). Latency-sensitive monitoring therefore stays on physical devices: microphone → headphones is all WASAPI (≥ 30 ms in Standard mode, ≥ 25 ms in Low).
- **Full CPU saturation stalls the virtual USB path inside Windows.** With all 16 cores busy at normal priority (the stability runs' stress phase), Windows stops delivering a cable's playback data in time. Audio played into a cable drops out, and apps recording from a cable see discontinuities. It recovers by itself the moment the load ends. Tidepool's own threads keep their deadlines (MMCSS), and physical devices are unaffected. A hardware USB controller is serviced in interrupts; the USB/IP path runs through ordinary kernel and network work, so it isn't as well protected. **Mitigated by usbip-win2's low-latency receive mode, now Tidepool's default:** under the same 90 s stress it gave 9 ms of dropouts and no discontinuities, against 4.7 s and 331 with the zero-copy default (TESTING.md, "Transport comparison under stress").
- **Exclusive-mode or low-latency streams on cable endpoints:** the class drivers offer 10 ms shared-mode periods only.
- **Per-app processing with no virtual device at all:** impossible, because process loopback is post-mute (above). An app has to play into a cable.
- **Cable formats:** UAC1 cables are 48 kHz stereo (the measured lowest-latency default). UAC2 cables take 2, 4, 6 or 8 channels at 44.1 to 192 kHz; formats that don't fit a 1 ms USB packet use 125 µs packets. Their recording side is a line input ("Line (name)"): as a microphone, Windows' default capture processing turned a 7.1 / 96 kHz cable into stereo 48 kHz for apps (measured); as a line input apps get every channel. Windows caches each device's format (the same device with a new format fails to open, 0x88890008) and numbers a new device whose name it remembers ("2- name"), so each format is its own device with the format in its name ("Tracks 8ch 96k"). Windows keeps a hidden entry for each format a cable has used, as for each name. The engine can run at any rate: Tidepool converts between each cable and the engine itself (0.67 ms, error below −70 dB; ARCHITECTURE.md, "Sample-rate conversion"). The engine's mix is stereo: strips take a channel pair (or one channel) from a multichannel cable, and buses fill one pair each. True surround mixing is Phase 6.
- **Authentication:** USB/IP has none. Another local process could import a cable while it's not attached. The server is reachable only from 127.0.0.1, exports cables only while the engine runs, and an attached cable can't be imported twice.
- **Microphone timing on the Scarlett Solo 4th Gen:** the driver's capture timestamps mark the end of each packet, not the start, so capture latency is reported as a lower bound (half a packet, 3.5 ms). A loopback measurement would need the Scarlett's speaker output at 48 kHz and the user's OK.

## Our side: the USB/IP audio server (`crates/usbip`)

- Implements USB/IP protocol 1.1.1 (device list, import, `CMD_SUBMIT` / `RET_SUBMIT`, `CMD_UNLINK` / `RET_UNLINK`) in Rust with std TCP. It listens on **127.0.0.1 only** and refuses any other address.
- Cables are exported and removed at runtime (`ServerHandle::export` / `unexport`). Bus id `1-<cable id>` and serial `TP<cable id>` stay stable, so Windows keeps the same endpoint IDs, and apps keep their device choice across restarts.
- **UAC1** (default): full speed, one playback streaming interface (isochronous OUT, adaptive) and one recording interface (isochronous IN, asynchronous), 48 kHz, stereo, 24-bit. **UAC2**: high speed, same streams in 4-byte slots.
- **Clocking:** the server is the device's clock. The pacer completes each 1 ms packet in real time, like a real USB interface. The engine requests 1 ms timer resolution while the server runs (without it the pacer was up to 2–3 ms late). Cable audio meets the mixer through the same drift-compensating clock bridges as physical devices.
- The engine side of a cable (`crates/engine/src/cables.rs`) survives engine rebuilds. The pacer never waits for the control side: during a rebuild, a packet carries silence.

## Virtual ASIO and inserts: feasible in user mode (2026-12-03)

Voicemeeter offers a virtual ASIO device that DAWs open, so a DAW's outputs become a mixer input and a mixer output its inputs ("inserts" route a strip through the DAW and back). The roadmap expected this to need a kernel driver (Plan B). **It doesn't:** an ASIO driver is an in-process COM DLL that the DAW loads into its own process. It runs in user mode, so it needs no driver signing, test mode, Secure Boot or Memory Integrity change.

The prototype `crates/asio-virtual` (GPLv3, part of the optional ASIO module) is a complete ASIO driver DLL, "Tidepool Virtual ASIO": the ASIO interface, a COM class factory, `DllGetClassObject`, and `DllRegisterServer`/`DllUnregisterServer`. Audio uses the same shared-memory channel as the VST3 plugin host. Tidepool creates the channel and pushes a block each engine block; the driver copies it to the DAW's input buffers, hands Tidepool the outputs the DAW wrote for the previous switch, and calls the DAW's `bufferSwitch`. Tidepool's clock drives the DAW, so they never drift. Tested: a host loaded the built DLL with `LoadLibrary`, created the driver through its class factory (with its class id as the interface, as ASIO hosts do), and copied inputs to outputs. Every sample came back exactly one buffer later. Without Tidepool running, the driver refuses to start with a message.

What a usable version still needs:
- **Engine side**: a "virtual ASIO" strip source and bus output, creating the channel and pushing each block (with a prefill, like plugins, so a DAW that's a little late doesn't glitch), and the engine's rate and block size in the channel header instead of the prototype's fixed 48 kHz / 256.
- **Registration**: an installer runs `regsvr32` on the DLL once. That writes HKCRCLSID and HKLMSOFTWAREASIO and needs admin rights; it hasn't been done on the dev machine.
- **32-bit DAWs** need a 32-bit build of the DLL (the i686 target; on 32-bit Windows, ASIO methods use the `thiscall` convention).
- **Inserts**: the same device with strip audio as the DAW's input and its output back into the strip. That adds one engine block plus the DAW's buffer.
- **More than one DAW at a time**: one channel per client (a name per process).

The ASIO module's licence (GPLv3) covers the driver too.

## Plan B (kept, not active)

A SysVAD-based kernel driver, developed and tested only in a VM with test signing (the user installs a VM when asked; the host is Windows 11 Home, so there's no Hyper-V). Distributing it needs Microsoft signing, as described above. It would plug in behind the same cable interface (`CablePort`) as another transport.

## Ruled out

- Leaked certificates, signature-enforcement bypasses, vulnerable-driver loaders.
- Disabling Secure Boot or Memory Integrity.
- Test signing on the main PC.
