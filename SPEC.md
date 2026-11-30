# Project: Advanced Lightweight Windows Audio Mixer and Routing Engine

Build a fully functional, modern Windows audio mixer, virtual audio device system, and audio routing application inspired by Voicemeeter Potato and Patchd (https://patchd.studio/).

The goal is to create a complete standalone replacement for Voicemeeter and Equalizer APO while offering a polished commercial-quality interface, extensive customization, independent application audio processing, low latency, and exceptionally low resource consumption.

This must be a real audio processing application with its own audio engine, not simply a graphical frontend for existing audio software.

Interface quality, audio stability, and performance are equally important. The application should feel like premium commercial software while remaining lightweight enough to run continuously in the background while gaming.

## 1. Primary objectives

- Match or exceed Voicemeeter Potato's important functionality.
- Incorporate Patchd-inspired visual audio routing and application mixing.
- Independently control, process, and route audio from individual Windows applications.
- Provide native virtual playback and recording devices.
- Support professional-quality audio effects and third-party plugins.
- Prioritize low CPU usage, low RAM usage, and low latency.
- Deliver a polished interface comparable to modern commercial audio software.
- Provide extensive customization without unnecessary complexity.
- Continue processing audio when the graphical interface is closed.
- Operate entirely locally.
- No subscriptions, accounts, advertisements, telemetry, or mandatory internet connectivity.
- Support Windows 11 x64.
- Do not require Voicemeeter, VB-Cable, Equalizer APO, or other third-party audio routing software for normal operation once the native driver system is complete.

## 2. Programming language and architecture

Prefer Rust for the core audio engine, backend, DSP processing, configuration management, and application logic.

Use C or C++ where necessary for Windows kernel drivers, ASIO compatibility, VST3 hosting, or other platform-specific requirements.

Prefer Slint for the graphical interface if it meets the performance, customization, licensing, and rendering requirements. Evaluate egui and other lightweight native alternatives if necessary.

Select the UI framework based on actual performance, visual flexibility, rendering efficiency, and maintainability.

Avoid Electron, heavyweight web-based interfaces, unnecessary dependencies, and oversized frameworks.

Use appropriate Windows audio technologies:

- WASAPI shared mode.
- WASAPI exclusive mode.
- Windows Core Audio APIs.
- Windows audio session management.
- Per-process audio loopback capture.
- MMCSS real-time thread scheduling.
- WDM and Kernel Streaming where appropriate.
- MME compatibility where necessary.
- ASIO hardware support.
- Virtual ASIO endpoints where feasible.
- Native virtual Windows playback and recording endpoints.

Research Microsoft's SysVAD driver sample and current Windows driver signing requirements before developing virtual audio devices.

Use a modular architecture that separates:

- Real-time audio engine.
- Audio device management.
- Virtual audio driver.
- DSP and effects processing.
- Audio routing graph.
- Plugin hosting.
- Graphical interface.
- Configuration and profiles.
- Hardware integrations.
- Local API and IPC.

The graphical interface and audio engine must operate independently.

Closing, minimizing, freezing, crashing, or restarting the interface must not interrupt audio processing.

Use efficient asynchronous communication between the interface and audio engine. The audio thread must never wait for the graphical interface.

Do not recreate the entire Windows audio stack unnecessarily. Work with Windows audio infrastructure where possible.

## 3. Complete audio mixer

Implement a fully customizable audio mixer supporting:

- Physical microphones.
- Audio interfaces.
- Physical line inputs.
- Individual Windows applications.
- Games.
- Discord and other communication applications.
- Aqua Glass.
- Spotify.
- Web browsers.
- System sounds.
- Virtual audio inputs.
- Virtual audio cables.
- Network audio streams.

Use Voicemeeter Potato's capacity as the minimum long-term benchmark:

- At least five physical input strips.
- At least three virtual input strips.
- At least five physical output buses.
- At least three virtual output buses.

Do not impose unnecessary fixed limits. Allow users to dynamically create additional channels and buses within reasonable system resource constraints.

Each mixer channel should provide:

- Volume fader.
- Input gain.
- Mute.
- Solo.
- Stereo balance.
- Left and right channel controls.
- Real-time peak meters.
- RMS meters.
- Optional loudness meters.
- Clipping indicators.
- Custom channel name.
- Custom icon.
- Custom channel color.
- Independent effects rack.
- Independent output routing.
- Mono and stereo conversion.
- Phase inversion.
- Pre-fader and post-fader routing.
- Configurable monitoring.
- Independent synchronization delay.
- Channel grouping.
- Linked volume controls.

Allow channels to be reordered, duplicated, collapsed, hidden, grouped, and removed.

Automatically detect running audio-producing applications and display their recognizable application icons where possible.

Support persistent application assignments so applications return to their designated channels when reopened.

## 4. Virtual audio devices

Develop native virtual Windows audio playback and recording devices.

Virtual devices must appear as standard selectable Windows audio endpoints and work with:

- Discord.
- OBS Studio.
- Games.
- Web browsers.
- Music players.
- Windows sound settings.
- DAWs.
- Recording software.
- Communication applications.

Allow users to create and configure virtual audio endpoints within the limits of the driver architecture.

Examples:

- Virtual Music Input.
- Virtual Game Input.
- Virtual Chat Input.
- Virtual Microphone.
- Virtual Broadcast Output.
- Virtual Recording Output.

Allow users to rename virtual devices where supported.

Support independent virtual input and output buses.

Implement virtual ASIO endpoints and ASIO insert routing where technically feasible.

Research and properly address driver installation, signing, compatibility, licensing, and security.

Do not simulate virtual audio devices through a nonfunctional interface.

Never require permanently disabling Secure Boot, driver signature enforcement, or other Windows security features.

Use isolated development environments for unsigned or test-signed driver development.

If production signing cannot be completed locally, clearly document the remaining requirements and maintain a functional development path.

## 5. Advanced audio routing

Build a flexible audio routing graph capable of connecting any supported source to any compatible destination.

Support:

- One-to-one routing.
- One-to-many routing.
- Many-to-one routing.
- Multiple simultaneous physical outputs.
- Multiple simultaneous virtual outputs.
- Independent volume levels for each routing connection.
- Independent effects for each source and output bus.
- Pre-fader sends.
- Post-fader sends.
- Auxiliary sends.
- Submixes.
- Mix-minus routing.
- Monitoring buses.
- Sidechain connections.
- Channel remapping.
- Composite routing.
- Stereo downmixing.
- Independent left and right channel routing.
- Surround audio routing.
- Per-output synchronization delays.
- Automatic feedback loop detection and prevention.

Example routing configuration:

- Microphone processed through EQ, noise gate, and compressor, then sent to Discord and OBS.
- Game audio sent to headphones and OBS.
- Music sent to headphones but excluded from OBS.
- Discord audio sent to headphones and a separate recording track.
- Browser audio sent to speakers.
- Independent headphone and speaker master EQ.

Ensure users can adjust each destination's mix independently.

Prevent duplicated playback when application audio is captured and rerouted.

Do not incorrectly assume that capturing an application's audio automatically prevents Windows from playing its original stream.

Implement and verify an appropriate application routing strategy using supported Windows mechanisms and virtual endpoints where necessary.

## 6. Three synchronized routing interfaces

Provide three different interfaces for configuring the same underlying audio routing graph.

### Traditional mixer

A modern Voicemeeter-inspired interface featuring:

- Vertical channel strips.
- Smooth volume faders.
- Responsive audio meters.
- Effects controls.
- Output assignment buttons.
- Physical and virtual output buses.
- Recognizable application icons.
- Color-coded channels.
- Collapsible channel groups.

### Routing matrix

A grid displaying all available audio sources and destinations.

Allow users to:

- Enable and disable connections.
- Adjust connection-specific volume.
- Identify active routes.
- View source and destination names.
- Quickly configure complex routing.

### Visual patchbay

A polished node-based routing interface inspired by Patchd and professional audio software.

Include:

- Draggable audio source nodes.
- Physical and virtual device nodes.
- Effects nodes.
- Mixer and submix nodes.
- Output nodes.
- Smooth color-coded connections.
- Drag-to-connect routing.
- Zooming and panning.
- Automatic layout.
- Custom node placement.
- Collapsible node groups.
- Clear signal-flow direction.
- Connection-specific volume controls.
- Optional real-time activity indicators.
- Snap-to-grid positioning.
- Connection highlighting.
- Context menus.
- Undo and redo.

The patchbay should feel responsive and visually polished even with complex audio routing configurations.

Changes made in any of these three interfaces must immediately synchronize with the other interfaces and the audio engine.

Do not create three separate routing systems.

## 7. Built-in audio effects

Implement independent, reorderable effects chains for every input channel, application channel, submix, and output bus.

Include:

- Parametric equalizer.
- Graphic equalizer.
- Multi-band equalizer.
- Noise gate.
- Expander.
- Compressor.
- Multi-band compressor.
- Limiter.
- De-esser.
- High-pass filter.
- Low-pass filter.
- Band-pass filter.
- Notch filter.
- Noise suppression.
- Automatic gain control.
- Loudness normalization.
- Stereo width adjustment.
- Bass enhancement.
- Exciter.
- Delay.
- Reverb.
- Pitch shifting.
- Phase adjustment.
- Sidechain compression.
- Automatic audio ducking.

Provide:

- Individual effect bypass.
- Entire-chain bypass.
- Drag-and-drop effect reordering.
- Effect duplication.
- Effect presets.
- Import and export of presets.
- Real-time parameter adjustments.
- Wet/dry controls where applicable.
- Processed versus unprocessed audio comparison.
- Visual representations of effect behavior.

Include an interactive EQ graph comparable to Equalizer APO's Peace interface, but with a more modern design.

Allow precise frequency, gain, Q-factor, and filter-type adjustments.

Include optional visual feedback showing frequency response, compressor gain reduction, noise gate thresholds, and other relevant effect information.

Audio effects must only affect their assigned channels or buses.

For example, adjusting Aqua Glass's equalizer must not affect Discord, games, browser audio, or microphone processing.

Disabled effects should consume effectively no ongoing DSP processing resources.

## 8. VST3 plugin support

Implement professional VST3 audio effect hosting.

Support:

- Plugin discovery.
- Configurable plugin directories.
- Plugin scanning.
- Plugin categorization.
- Native plugin graphical interfaces.
- Plugin parameter automation.
- Plugin presets.
- Multiple plugin instances.
- Reorderable plugin chains.
- Plugin bypass.
- Plugin latency reporting.
- Plugin delay compensation.
- Plugin crash recovery.
- Plugin isolation where feasible.
- Blacklisting incompatible plugins.
- Automatic restoration of plugin state.

Keep third-party plugin hosting optional and modular.

Do not load the VST3 hosting subsystem when it is disabled and not needed.

Prioritize stable built-in DSP effects before attempting advanced plugin hosting.

## 9. Audio recording

Include integrated audio recording functionality comparable to or exceeding Voicemeeter's recorder.

Support:

- Recording individual inputs.
- Recording individual applications.
- Recording output buses.
- Recording the complete audio mix.
- Simultaneous multitrack recording.
- Independent recording levels.
- Configurable recording locations.
- Configurable sample rates and bit depths.
- WAV and FLAC recording.
- Optional compressed audio formats.
- Recording shortcuts.
- Recording duration indicators.
- Automatic file naming.

Allow recording tracks to be selected independently.

Recording must not interrupt normal audio processing.

The recording subsystem must remain inactive and avoid unnecessary resource consumption when not in use.

## 10. Network audio

Implement optional local network audio functionality comparable to Voicemeeter's VBAN.

Support:

- Sending audio to another computer.
- Receiving audio from another computer.
- Independent network audio channels.
- Multiple simultaneous streams.
- Configurable network buffering.
- Packet loss handling.
- Jitter compensation.
- Network latency monitoring.
- Automatic reconnection.
- Configurable sample rates.
- Local network device discovery where appropriate.

Research VBAN compatibility and implement interoperability where technically and legally feasible.

If direct VBAN compatibility is impractical, create a documented alternative protocol.

Network audio must be disabled by default and must not consume meaningful resources when disabled.

Do not expose network audio services to the public internet by default.

## 11. Professional audio compatibility

Support:

- 44.1 kHz.
- 48 kHz.
- 96 kHz.
- Higher sample rates where practical.
- 16-bit audio.
- 24-bit audio.
- 32-bit floating-point internal processing.
- Mono audio.
- Stereo audio.
- 5.1 surround.
- 7.1 surround.
- Multichannel audio interfaces.
- Multichannel virtual audio endpoints where feasible.
- ASIO hardware.
- ASIO insert routing.
- Virtual ASIO devices where feasible.

Implement high-quality sample-rate conversion.

Properly handle independent hardware audio clocks when using multiple physical output devices.

Include drift compensation and adaptive synchronization to prevent audio crackling, buffer overruns, or gradual desynchronization.

Allow individual device buffer configurations where supported.

## 12. Extreme performance optimization

Performance is one of the most important aspects of this project.

The application should be designed to run continuously while gaming without noticeably affecting system performance.

My primary system uses:

- AMD Ryzen 7 7800X3D.
- AMD Radeon RX 7800 XT.
- 32 GB RAM.
- Windows 11.

Initial engineering targets:

- Background engine RAM: 20–50 MB with basic routing.
- Compact interface and engine RAM: 35–70 MB.
- Full mixer and engine RAM: 50–100 MB without heavy plugins.
- Idle CPU usage: below 0.5% where practical.
- Basic active mixing CPU usage: below 2% on my CPU.
- Added audio routing latency: preferably below 5–10 ms under supported configurations.
- Minimal GPU usage when the graphical interface is open.
- Smooth 60 FPS interface interactions.
- No continuous interface rendering when minimized or closed.
- No noticeable gaming performance degradation under typical usage.

These are engineering targets, not guaranteed specifications. Measure actual results and report limitations honestly.

Implement:

- Lock-free data structures where appropriate.
- Preallocated audio buffers.
- Efficient ring buffers.
- SIMD-accelerated DSP where beneficial.
- Event-driven audio processing.
- Minimal background polling.
- Efficient inter-thread communication.
- Dynamic suspension of inactive processing nodes.
- Zero unnecessary processing for disabled effects.
- Adjustable buffer sizes.
- Efficient sample-rate conversion.
- Real-time thread scheduling.
- Efficient audio graph traversal.
- Lazy initialization of optional features.
- Demand-driven interface rendering.

Never perform the following inside real-time audio callbacks:

- Heap allocations.
- Blocking operations.
- File access.
- Network access.
- Plugin discovery.
- UI rendering.
- Logging that blocks the audio thread.
- Expensive configuration parsing.

Avoid busy-waiting and unnecessary background threads.

Separate optional functionality into modules that can be disabled or unloaded.

Measure total application resource consumption, including background processes, drivers where measurable, plugin hosts, graphical interface overhead, and GPU usage.

Do not hide resource consumption by moving it into additional processes.

Prioritize audio stability over arbitrary performance targets.

## 13. Graphical rendering and interface optimization

Treat interface quality and performance as equally important requirements.

The application should look like polished commercial software comparable to Patchd, rather than a generic development utility or default Rust framework demonstration.

Do not sacrifice visual quality unnecessarily for memory savings. Instead, optimize rendering, resource management, and application architecture.

Implement:

- GPU-accelerated rendering where beneficial.
- Demand-driven redraws.
- Cached graphical elements.
- Cached text rendering where appropriate.
- Efficient icon rendering.
- Configurable audio meter refresh rates.
- Efficient waveform and spectrum visualization.
- Virtualized or culled interface elements for large mixers.
- Lazy loading of inactive interface panels.
- Reusable UI components.
- Efficient animation scheduling.
- Independent interface and audio thread scheduling.

Target smooth 60 FPS interaction during:

- Volume adjustments.
- Window resizing.
- Channel rearrangement.
- Patchbay navigation.
- Node dragging.
- EQ adjustments.
- Opening settings and effects panels.

Do not continuously render static content at 60 FPS when nothing is changing.

Allow users to choose meter refresh rates, such as 15, 30, or 60 Hz, independently of audio processing.

When minimized:

- Suspend unnecessary graphical rendering.
- Pause visual animations.
- Suspend hidden spectrum analyzers and visualizers.
- Reduce or eliminate UI telemetry updates.

When the interface is closed:

- Unload graphical resources.
- Release unnecessary GPU resources.
- Stop graphical rendering threads.
- Retain only the audio engine and necessary background functionality.

The audio engine must continue operating even if the interface freezes, experiences frame drops, or crashes.

Ensure a complex patchbay or graphical animation cannot cause audio dropouts.

## 14. Modular feature management

Create a dedicated settings page that allows users to enable or disable optional features.

Examples:

- VST3 hosting.
- Network audio.
- Multitrack recording.
- Audio visualizers.
- Spectrum analyzers.
- MIDI support.
- Macro pad integrations.
- Animations.
- Surround sound processing.
- Advanced DSP.
- Plugin scanning.
- Hardware monitoring.
- Local API.
- Automatic profiles.
- Diagnostic monitoring.

Display estimated resource impact for optional features using categories:

- Minimal.
- Low.
- Moderate.
- High.
- Very high.

Where possible, supplement these estimates with measured resource usage.

Disabling a feature should unload its resources or prevent unnecessary initialization, not simply hide its interface.

## 15. Premium modern user interface

Design an original, professional interface inspired by Patchd, modern Apple software, and professional audio production tools.

Do not directly copy another application's proprietary assets or interface.

The interface must look intentionally designed, cohesive, and visually polished.

Avoid default-looking framework widgets, inconsistent spacing, excessive borders, and generic development-tool styling.

### Default appearance

- Dark mode.
- Deep charcoal or dark aqua backgrounds.
- Seafoam green or aqua accents.
- Clean, high-quality typography.
- Modern volume faders.
- Smooth but restrained animations.
- Rounded interface elements.
- Clear spacing and visual hierarchy.
- Color-coded channels and routes.
- Subtle layered surfaces.
- Consistent icons.
- Carefully designed hover and focus states.
- Readable numerical values.
- Professional audio meters.

Avoid unnecessarily futuristic, excessively glowing, or overly complicated visual designs.

### Interface layout

Use a coherent application layout featuring:

- A compact navigation sidebar.
- A prominent central workspace.
- Contextual controls.
- An optional effects inspector.
- Easily accessible master output controls.
- A compact audio engine status indicator.
- A customizable bottom or top toolbar where appropriate.

Keep frequently used controls immediately accessible.

Advanced functionality should be available without cluttering the primary interface.

Use progressive disclosure, expandable panels, context menus, and optional advanced settings.

### Customization

Support:

- Light mode.
- Dark mode.
- Custom accent colors.
- Custom channel colors.
- Custom fonts where practical.
- Adjustable corner rounding.
- Adjustable interface scaling.
- Adjustable meter refresh rates.
- Resizable panels.
- Rearrangeable mixer channels.
- Custom workspace layouts.
- Multiple monitor configurations.
- Portrait monitor layouts.
- Saved interface layouts.
- Optional animations.
- Adjustable interface density.
- Configurable channel strip widths.
- Optional labels and icons.
- Customizable navigation visibility.

Use a centralized design system containing reusable components, consistent spacing, typography, color tokens, and interaction states.

Make it possible to update the entire application's visual style without rewriting individual screens.

### Main views

**Mixer:** Traditional mixer with input channels, application channels, effects, faders, meters, and output buses.

**Patchbay:** Polished visual node-based routing.

**Routing matrix:** Fast grid-based source and destination configuration.

**Effects:** Detailed audio effect editing with interactive EQ curves and optional spectrum analysis.

**Devices:** Physical and virtual audio device configuration.

**Recorder:** Independent track recording and recording configuration.

**Macro buttons:** Customizable action buttons and automation controls.

**Settings:** Application preferences, themes, optional features, profiles, and integrations.

**Diagnostics:** Real-time performance information and audio engine status.

Maintain a consistent visual identity across every view.

## 16. Compact and minimal modes

Include multiple interface modes.

### Standard mode

Complete mixer with access to all functionality.

### Compact mode

A smaller interface containing selected channels, faders, mute controls, and output controls.

### Vertical mode

A portrait-monitor-friendly interface with vertically stacked controls and efficient use of space.

### Minimal mode

Only display user-selected essential volume controls, mute controls, and profile switching.

### Background mode

Close the entire graphical interface while keeping the audio engine operational.

### Performance mode

Disable optional interface effects and visualizations while retaining audio functionality.

Switching modes must not interrupt audio playback or reset routing.

Allow users to save independent layouts and preferences for each mode.

Minimal and background modes must provide genuine resource savings rather than simply hiding interface elements.

## 17. Audio profiles and presets

Implement a comprehensive profile system.

Allow users to save:

- Complete mixer configurations.
- Audio routing graphs.
- Application assignments.
- Effects chains.
- Device configurations.
- Volume levels.
- Interface layouts.
- Macro buttons.
- Optional feature settings.

Support:

- Manual profile switching.
- Global hotkey profile switching.
- Automatic switching based on running applications.
- Import and export.
- Backup and restoration.
- Individual channel presets.
- Individual effects presets.
- Device-specific profiles.

Example profiles:

- Gaming.
- Discord.
- Music.
- Streaming.
- Recording.
- Late-night listening.
- Speakers.
- Headphones.

Profile switching should be fast and avoid audible clicks, pops, or unnecessary audio interruptions.

## 18. Macro buttons and automation

Implement a built-in macro button system comparable to Voicemeeter MacroButtons.

Allow users to create customizable buttons with:

- Custom labels.
- Icons.
- Colors.
- Toggle states.
- Momentary actions.
- Multiple actions.
- Conditional triggers.
- Keyboard shortcuts.
- MIDI triggers.
- Hardware controller triggers.

Supported actions should include:

- Mute or unmute channels.
- Adjust channel volume.
- Adjust bus volume.
- Toggle effects.
- Switch profiles.
- Change output devices.
- Change routing.
- Start or stop recording.
- Enable or disable monitoring.
- Restart the audio engine.
- Trigger multiple actions simultaneously.
- Trigger actions when audio exceeds a configurable threshold.

Support both individual actions and action sequences.

Provide a simple, visually polished graphical macro editor so users do not need to write code for common tasks.

## 19. Hardware and external application integration

Implement:

- Global keyboard shortcuts.
- MIDI controller support.
- Rotary encoder support.
- Hardware macro pad support.
- Optional external application integration.
- Local IPC.
- Documented local API.

I have a custom ESP32-S3 macro pad with 12 mechanical switches, three rotary encoders, an OLED display, and an ESP32 CYD touchscreen.

Design the integration API so my macro pad companion software can eventually control:

- Individual application volume.
- Master volume.
- Microphone volume.
- Mute states.
- Audio routing.
- Output device selection.
- Effects toggles.
- Profile switching.
- Recording controls.
- Live meter values.
- Current channel names and states.

Also support integration with my Rust-based Aqua Glass music client.

Aqua Glass should be able to control its dedicated audio channel, including volume, EQ, effects, and routing.

Keep these applications independent. Do not require Aqua Glass or the macro pad software to run for the mixer to function.

Prefer efficient local IPC, such as Windows named pipes, over unnecessary HTTP servers.

External integrations must be optional.

Use appropriate local access controls so unrelated processes cannot arbitrarily modify audio routing or configuration.

## 20. Audio engine diagnostics

Include a diagnostics page displaying:

- Total application RAM usage.
- Audio engine RAM usage.
- Graphical interface RAM usage.
- Plugin host RAM usage.
- CPU usage.
- GPU usage where measurable.
- Interface frame rate.
- Audio processing time per buffer.
- Current buffer sizes.
- Sample rates.
- Active audio devices.
- Device synchronization status.
- Estimated and measured latency where available.
- Buffer underruns.
- Buffer overruns.
- Audio dropouts.
- Active DSP nodes.
- Active effects.
- Active application channels.
- Network audio latency.
- Plugin latency.

Provide optional detailed diagnostic logging.

Include a one-click audio engine restart similar to Voicemeeter.

Restarting the engine should not erase mixer settings, effects, profiles, or routing configurations.

Do not run expensive diagnostics continuously when the diagnostics interface and logging are disabled.

## 21. Stability and reliability

The application must be reliable enough to serve as the primary Windows audio mixer every day.

Implement:

- Automatic recovery from disconnected devices.
- Automatic reconnection of USB audio devices.
- Handling of Bluetooth audio device changes.
- Default device change handling.
- Sleep and wake recovery.
- Audio engine watchdog.
- Crash recovery.
- Configuration recovery.
- Plugin failure handling.
- Safe audio bypass mode.
- Protection against sudden volume spikes.
- Smooth gain transitions.
- Click and pop prevention.
- Feedback loop prevention.
- Safe default gain levels.
- Persistent routing configurations.
- Graceful shutdown.
- Automatic startup with Windows.

If a plugin fails, isolate or bypass the failing plugin where possible rather than crashing the entire audio engine.

If a physical output device disconnects, recover safely without losing the saved configuration.

Provide configurable fallback audio devices.

If the graphical interface crashes, preserve uninterrupted audio processing.

Never silently modify system-wide audio settings or install drivers without explicit user permission.

The uninstaller must safely remove application components and restore previous Windows audio settings where appropriate.

## 22. System tray and background operation

Provide a lightweight system tray interface with:

- Open mixer.
- Master mute.
- Microphone mute.
- Output device selection.
- Profile switching.
- Restart audio engine.
- Exit.

The graphical interface should be completely unloadable while the audio engine continues running.

Avoid keeping hidden interface windows, visualizers, or rendering loops active unnecessarily.

Allow the user to choose whether the application starts automatically with Windows.

## 23. Development roadmap

Do not attempt to implement the entire application in a single enormous change.

Build it incrementally, ensuring every completed phase compiles and provides real functionality.

### Phase 1 — Core audio engine and UI foundation

- Establish project architecture.
- Research driver feasibility and signing requirements early.
- Enumerate Windows audio devices.
- Enumerate application audio sessions.
- Implement microphone capture.
- Implement physical device playback.
- Implement basic mixer channels.
- Implement volume, gain, mute, and meters.
- Implement basic EQ, compressor, and noise gate.
- Select and validate the graphical framework.
- Establish the visual design system.
- Create a functional, visually polished native mixer.
- Separate the graphical interface from audio processing.
- Benchmark initial CPU, RAM, GPU usage, and latency.

### Phase 2 — Audio routing and application processing

- Implement the audio routing graph.
- Implement independent application audio processing where supported.
- Implement multiple physical outputs.
- Implement independent submixes.
- Implement mix-minus routing.
- Implement clock synchronization.
- Implement sample-rate conversion.
- Implement persistent configurations.
- Implement background audio engine operation.
- Prevent duplicate application playback.
- Identify features that require virtual audio endpoints.

### Phase 3 — Virtual audio drivers

- Research Microsoft SysVAD.
- Establish a secure driver development environment.
- Implement virtual playback endpoints.
- Implement virtual recording endpoints.
- Connect virtual endpoints to the audio engine.
- Complete application rerouting functionality that requires virtual endpoints.
- Verify Discord compatibility.
- Verify OBS compatibility.
- Verify game and music application compatibility.
- Document driver signing and deployment requirements.

### Phase 4 — Advanced mixer and routing interfaces

- Expand physical and virtual mixer capacity.
- Implement the routing matrix.
- Implement the visual patchbay.
- Implement independent connection volumes.
- Implement submixes and auxiliary sends.
- Implement advanced channel routing.
- Implement synchronization delays.
- Optimize patchbay rendering and interaction performance.

### Phase 5 — Advanced audio effects

- Implement the remaining built-in DSP effects.
- Implement effect chains and presets.
- Implement sidechain compression.
- Implement automatic audio ducking.
- Implement noise suppression.
- Implement VST3 plugin hosting.
- Implement plugin latency compensation.
- Implement plugin crash recovery.
- Develop polished interactive effect editors.

### Phase 6 — Voicemeeter feature parity

- Implement multitrack recording.
- Implement optional network audio.
- Implement VBAN compatibility where feasible.
- Implement multichannel and surround audio.
- Implement ASIO compatibility.
- Implement virtual ASIO and insert routing where feasible.
- Implement advanced channel remapping.
- Implement the macro button system.

### Phase 7 — Customization and integrations

- Implement theme customization.
- Implement compact and vertical layouts.
- Implement minimal mode.
- Implement modular feature settings.
- Implement profile automation.
- Implement MIDI support.
- Implement local API and IPC.
- Implement Aqua Glass integration capabilities.
- Implement ESP32 macro pad integration capabilities.

### Phase 8 — Optimization and release preparation

- Measure and optimize CPU usage.
- Measure and optimize RAM usage.
- Measure and optimize GPU usage.
- Measure audio latency.
- Profile graphical rendering.
- Test interface responsiveness.
- Stress-test complex audio routing.
- Test prolonged background operation.
- Test device reconnection.
- Test sleep and wake recovery.
- Test plugin failures.
- Test graphical interface crashes without audio interruption.
- Refine the complete visual design.
- Create a safe installer and uninstaller.
- Document setup, usage, limitations, and troubleshooting.

## 24. Required acceptance tests

The application is not considered a complete Voicemeeter replacement until it can successfully demonstrate:

1. Apply independent EQ to Aqua Glass without affecting Discord or games.
2. Apply a microphone noise gate, compressor, and EQ without affecting other audio.
3. Send processed microphone audio to Discord through a selectable virtual recording device.
4. Route games, music, Discord, and microphone audio independently.
5. Create separate headphone, speaker, and broadcast mixes.
6. Route microphone and game audio into separate OBS sources.
7. Exclude music from a broadcast mix while retaining headphone playback.
8. Route a single application to multiple destinations at independent volumes.
9. Simultaneously output audio through multiple hardware devices without accumulating synchronization drift.
10. Continue processing audio when the graphical interface is closed.
11. Restore all mixer settings after restarting Windows.
12. Recover safely from disconnected audio devices.
13. Record multiple independent audio tracks simultaneously.
14. Load and process supported VST3 effects.
15. Control mixer functionality through MIDI and a local API.
16. Configure routing through the mixer, matrix, and visual patchbay.
17. Restart the audio engine without losing settings.
18. Demonstrate low-resource background operation.
19. Produce real CPU, memory, GPU, and latency benchmarks.
20. Operate without relying on Voicemeeter or Equalizer APO.
21. Maintain smooth interface interactions during normal operation.
22. Prevent graphical rendering from interfering with audio processing.
23. Demonstrate that closing the interface releases its graphical resources.
24. Demonstrate genuine resource savings when optional features are disabled.
25. Maintain uninterrupted audio processing during graphical interface crashes.
26. Provide a visually consistent, polished interface comparable in quality to modern commercial audio software.
27. Benchmark gaming performance with and without the audio engine running under representative workloads.

Test both individual features and realistic combinations of features.

## 25. Documentation requirements

Create and maintain:

- README.md — Project overview, installation, and usage.
- ARCHITECTURE.md — Technical architecture and design decisions.
- ROADMAP.md — Development phases and current progress.
- PERFORMANCE.md — Actual benchmarks and optimization findings.
- DRIVER.md — Virtual audio driver architecture, development, signing, and deployment.
- API.md — Local API and external integration documentation.
- TESTING.md — Test procedures and results.
- FEATURES.md — Feature list and implementation status.
- TROUBLESHOOTING.md — Known problems and solutions.
- DESIGN.md — Interface design system, component styling, interaction patterns, and visual guidelines.

Maintain a feature status system:

- Not started.
- In development.
- Experimental.
- Implemented.
- Tested.
- Production-ready.
- Blocked.

Clearly document dependencies, licensing requirements, technical limitations, and unresolved issues.

Maintain these documents throughout development so future coding sessions can continue without losing architectural context or unnecessarily re-reading the entire codebase.

## 26. Final implementation instructions

Before writing code, inspect the existing project directory and determine the most appropriate architecture.

Research the relevant Windows audio APIs, driver requirements, and lightweight native UI options.

Use Voicemeeter Potato as the long-term functional benchmark and Patchd as inspiration for modern routing, interface quality, and usability.

Make reasonable technical decisions independently, but document significant architectural tradeoffs.

Then begin implementing Phase 1 immediately.

Do not stop after producing a plan, design document, or graphical mockup.

Build, compile, and test real functionality incrementally.

Do not implement fake audio meters, nonfunctional controls, simulated virtual devices, or placeholder features disguised as completed functionality.

Clearly distinguish functional features from experimental or planned features.

Do not sacrifice audio stability or quality simply to reach an arbitrary memory target.

Do not claim performance improvements without measuring them.

Do not sacrifice interface quality unnecessarily in the name of optimization.

Do not postpone all visual polish until the final development phase. Establish a high-quality design system early and maintain it throughout implementation.

Avoid unnecessary dependencies, oversized frameworks, excessive abstraction, and duplicated subsystems.

Preserve modularity so the application remains maintainable and optional features can be disabled.

The finished product should combine:

- Voicemeeter Potato's advanced mixing and virtual audio capabilities.
- Patchd's modern visual routing and application mixing.
- Equalizer APO's precise audio processing.
- Professional VST3 plugin hosting.
- Extensive hardware and software integration.
- Apple-inspired interface refinement.
- Smooth, efficient graphical rendering.
- A highly customizable native interface.
- Exceptionally low background resource consumption.

The ultimate goal is to create a reliable, lightweight, standalone Windows audio control system capable of replacing all my existing audio mixing, routing, and processing software.

It should have the appearance and usability of premium commercial software, the flexibility of professional audio routing tools, and the efficiency of a carefully optimized native application.
