# Troubleshooting

Problems and their fixes, by topic. How to use Tidepool is in [GUIDE.md](GUIDE.md). The commands below (`tidepool-engine …`) run from the install folder, `%LOCALAPPDATA%\Programs\Tidepool`, or from `target\release` in a build.

[Sound and devices](#sound-and-devices) · [Virtual cables](#virtual-cables) · [Routing, macros and plugins](#routing-macros-and-plugins) · [The window and the engine](#the-window-and-the-engine) · [Installing and uninstalling](#installing-and-uninstalling) · [Logs](#logs) · [Building from source](#building-from-source)

## Sound and devices

**I hear nothing.** A new input isn't connected to anything. On the input, click the button for the output you listen to (**A1** in the starting layout); it lights when it's routed. Then check that the input's meter moves, that neither the input nor the output is muted (**M**, **Mute**), and that the output has a device (Audio page).

**Mic meter stays at the bottom.**
1. Check the mic is plugged in and the interface's gain is up. A VR headset's mic only works while the headset is on.
2. Check Windows Settings → Privacy & security → Microphone → *Let desktop apps access your microphone*.
3. On interfaces with several inputs (the Scarlett Solo has 4 channels: mic, instrument, loopback L/R), choose the right channel on the Audio page. The default Microphone strip uses *Mono · input 1*.
4. Run `tidepool-engine --probe-input` (default mic) or `--probe-input <DEVICE_ID>` (IDs from `--list-devices`) while speaking. It reports each channel's peak. If every channel reads −140 dB with nothing flagged silent, the device is sending digital silence.

**The mic is only on the left.** Set the strip's channels to *Mono · input N* on the Audio page.

**I hear my voice twice, or with an echo, when I listen to myself.** Check that Windows isn't playing the mic too: Settings → System → Sound → More sound settings → Recording → your mic → Properties → Listen → *Listen to this device* should be off. A small delay on your own voice is expected: about 25–30 ms from microphone to headphones (see [Limitations](GUIDE.md#limitations)).

**I hear an app twice.** An app on its own input (**+ Strip** on the Apps page) is still heard where it plays. Play the app into a cable instead ([GUIDE.md](GUIDE.md#give-one-app-its-own-eq)), or route its input only to outputs you don't listen to.

**"The device rejected its own format" (0x88890008) on an audio interface.** Its playback and recording sides are set to different sample rates, but the hardware runs on one clock. Seen on the Scarlett Solo 4th Gen with Speakers at 44.1 kHz and Microphone at 48 kHz. Fix: Windows Settings → System → Sound → the device → Output (and Input) → Format: set both to the same rate (e.g. 48000 Hz). Or set it in Focusrite Control 2. `tidepool-engine --probe-output <ID>` shows which stream types the device accepts.

**A device shows an error after unplugging.** It recovers by itself when the device returns. To force it: Audio → *Restart audio engine*.

## Virtual cables

**"usbip-win2 isn't installed".** Cables need usbip-win2, a free driver signed through Microsoft. Run the setup again and choose *Set up virtual cables*, or install it by hand ([DRIVER.md](DRIVER.md) has how it was verified and installed). Nothing else needs it.

**"can't listen on 127.0.0.1:3240".** Another program is using the USB/IP port. Close it, or exit Tidepool and change `virtual_devices.tcp_port` in `config.json` in `%APPDATA%\Tidepool`.

**A cable says "Connecting…" or shows an attach error.** Windows may still be removing the previous instance of the device; Tidepool retries three times, 2 s apart. To check by hand: `"C:\Program Files\USBip\usbip.exe" port` lists attached devices.

**My sound went silent after adding a cable.** Windows made the new cable its default playback device, so apps now play into the cable. Click **Allow** in the banner (or set *Permission to change Windows' default devices* to *Allowed* on the Audio page), and Tidepool switches the defaults back. Or pick your device in Windows Sound settings. Removing all cables, or exiting Tidepool, detaches them, and Windows restores its previous defaults.

**Discord (or another app) doesn't hear me through a cable.** Check, in order: the cable's status on the Audio page says *Connected*; the output that plays into it has the cable as its device (*Cable · name (what apps record from it)*) and isn't muted; your microphone's input is routed to that output; and the app's input device is *Microphone (name)*. Some apps only look for devices when they start: restart the app after adding a cable.

**An app keeps playing to the old device after I changed "Plays to".** Some apps (many games among them) choose their own device and ignore Windows' per-app setting. Choose the cable in the app's own audio settings, and restart the app if it only picks a device when it starts.

**I want apps to play into a cable by default** (Voicemeeter style). Choose the cable as the default device in Windows yourself. Tidepool only undoes switches that happen right after it connects a cable, never your own choices.

**Tidepool's output doesn't follow the Windows default onto a cable.** That's deliberate: playing Tidepool's mix into its own cable could feed it back into itself. While the Windows default is a cable, "Default" outputs use your previous device.

**Crackles in cables while the PC is very busy.** The cable threads already run at Windows' "Pro Audio" priority. If it still happens, `tidepool-engine --stats` shows underruns, and the cable's status shows `late_ms_max`.

**I renamed a cable and an app lost it.** Windows keeps a device's first name for as long as it knows the device, so Tidepool gives a renamed cable a new USB identity to make Windows show the new name. Pick "Speakers (new name)" or "Microphone (new name)" in that app once.

**A multichannel cable shows up as "Line (name 8ch 96k)", not "Microphone (name)".** That's deliberate for USB Audio 2.0 cables. As a microphone, Windows' default microphone processing turned every channel into stereo 48 kHz for apps; as a line input, apps get every channel. The format in the name lets each format be its own Windows device (Windows caches a device's format). Switching back to a format used before brings back its device, so apps that picked it find it again.

**Windows lists old Tidepool cables as hidden devices.** Each name and each format a cable has used stays in Windows as a hidden (not present) device, like any USB device that was unplugged. They do nothing. Device Manager → View → Show hidden devices lists them; removing them there is safe but not needed.

## Routing, macros and plugins

**A change was refused with "feedback loop: …".** The routing would feed audio back into itself: a circle of output sends, or an input that hears a cable reaching an output that plays into the same cable. The message names the input, the cable and the output. Route the input elsewhere, or exclude it (mix-minus).

**A hotkey does nothing.** Another program (or Windows) already uses that combination: the Macros or Profiles page says "… is already taken by another app (or Windows)". Choose another. A key you type (letters, digits, F1–F12) needs Ctrl, Alt or Win with it.

**A VST3 plugin isn't in the list.** Settings → VST3 plugins lists the folders it scans (add yours with *Add folder…*) and the files that failed, with the reason. Only VST3 plugins are supported, not VST2 or CLAP.

## The window and the engine

**"another engine is already running".** Only one Tidepool engine runs per Windows account: another copy is running (for example one built from source next to an installed one). Exit it from its tray icon (*Exit Tidepool*) first.

**"Engine version mismatch" in the status bar.** The window and the engine come from different versions. Exit Tidepool (tray → *Exit Tidepool*, or Settings → Engine → *Stop engine and quit*) and open it again. In a build from source, rebuild both first.

**The window uses a lot of memory.** Check you're on the default software renderer. `--renderer femtovg` (OpenGL) costs about 230 MB on AMD drivers.

## Installing and uninstalling

**Windows says "Windows protected your PC" when the setup starts.** The setup isn't code-signed yet, so SmartScreen warns about any downloaded copy. Check the file's SHA-256 against the one published with it (`Get-FileHash tidepool-setup-<version>.exe`), then choose *More info* → *Run anyway*. A copy you built yourself with `tools\package.ps1` doesn't get the warning.

**The setup says "Tidepool didn't close".** It asks Tidepool's window and engine to close, the same way Windows does at shutdown, and waits 10 s. If something keeps them open, close Tidepool from its tray icon (*Exit Tidepool*), then try again. Nothing was changed: an update writes the new files only after the old copy has closed, and a failed update puts the old files back.

**The setup says "Another copy of Tidepool is running".** Only one engine runs per user, so a second copy (for example one built from source) keeps the installed one from starting. Exit the other copy from its tray icon first. The setup leaves the other copy's files and its *Start with Windows* entry alone.

**The setup couldn't install usbip-win2.** It downloads the pinned version from its GitHub release and runs it only if the SHA-256 and the Microsoft-checked signature both match; otherwise it says which check failed and runs nothing. "The administrator prompt was declined" means the Windows prompt was answered *No*: Tidepool works without cables, and the setup can be run again later to add them. [DRIVER.md](DRIVER.md) has the manual steps.

**After removing Tidepool, its folder is still there.** The uninstaller removes only the files it installed. If you put other files in the folder, it keeps them and the folder, and says so. Your mixes, presets and logs in `%APPDATA%\Tidepool` are kept unless you ask for them to be deleted.

**After removing Tidepool, the sound went to the wrong device.** The uninstaller sets back only the defaults that pointed at a Tidepool cable, to the devices that were the defaults when Tidepool was installed. If that device is gone, Windows picks one itself once the cables are removed. Choose another in Settings → System → Sound.

## Logs

`engine.log` in the data folder (`%APPDATA%\Tidepool`, or the `--data-dir` folder). It rotates at 1 MB. The Diagnostics page shows each audio stream live.

## Building from source

**`cargo build` can't replace `tidepool-engine.exe` or `tidepool.exe`.** The program is running. Exit it from the tray (*Exit Tidepool*), or `tidepool-engine --send '{"op":"shutdown"}'`, and close the window.

**PowerShell says "running scripts is disabled".** Run the tools with a one-off bypass that doesn't change system settings: `powershell -ExecutionPolicy Bypass -File tools\measure.ps1` (or `tools\package.ps1`).
