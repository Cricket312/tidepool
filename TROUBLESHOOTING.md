# Troubleshooting

**Mic meter stays at the bottom.**
1. Run `tidepool-engine --probe-input` (default mic) or `--probe-input <DEVICE_ID>` (IDs from `--list-devices`) while speaking. It reports per-channel peaks.
2. If every channel reads −140 dB with nothing flagged silent, the device is sending digital silence. Check the mic is plugged in and the interface gain is up. A VR headset mic only works while the headset is on.
3. Check Settings → Privacy & security → Microphone → *Let desktop apps access your microphone*.
4. On multi-input interfaces (the Scarlett Solo has 4 channels: mic, instrument, loopback L/R), choose the right channel on the Audio page. The default Microphone strip uses *Mono · input 1*.

**"The device rejected its own format" (0x88890008) on an audio interface.** Its playback and recording sides are set to different sample rates, but the hardware runs on one clock. Seen on the Scarlett Solo 4th Gen with Speakers at 44.1 kHz and Microphone at 48 kHz. Fix: Windows Settings → System → Sound → the device → Output (and Input) → Format: set both to the same rate (e.g. 48000 Hz). Or set it in Focusrite Control 2. `tidepool-engine --probe-output <ID>` shows which stream types the device accepts.

**The mic is only on the left.** Set the strip's channels to *Mono · input N* on the Audio page.

**"Engine version mismatch" in the status bar.** The window and engine come from different builds. Rebuild both, then stop the engine (Settings → Stop engine and quit) and relaunch.

**"another engine is already running".** Only one engine runs per user. Connect with the window or `--monitor` instead.

**`cargo build` can't replace `tidepool-engine.exe` or `tidepool.exe`.** The program is running. Stop it with `tidepool-engine --send '{"op":"shutdown"}'` and close the window.

**PowerShell says "running scripts is disabled".** Run the tools with a one-off bypass that doesn't change system settings: `powershell -ExecutionPolicy Bypass -File tools\measure.ps1`.

**The window uses a lot of memory.** Check you're on the default software renderer. `--renderer femtovg` (OpenGL) costs ~230 MB on AMD drivers.

**A device shows an error after unplugging.** It recovers automatically when the device returns. To force it: Audio → *Restart audio engine*.

**Virtual cables: "usbip-win2 isn't installed".** Cables need usbip-win2 (Microsoft-signed; see DRIVER.md for how it was verified and installed). Nothing else changes without it.

**Virtual cables: "can't listen on 127.0.0.1:3240".** Another program is using the USB/IP port. Close it, or change `virtual_devices.tcp_port` in the config.

**A cable says "Connecting…" or shows an attach error.** Windows may still be removing the previous instance of the device; Tidepool retries three times, 2 s apart. To check by hand: `"C:\Program Files\USBip\usbip.exe" port` lists attached devices.

**My sound went silent after adding a cable.** Windows made the new cable its default playback device, so apps now play into the cable. Click **Allow** in the banner (or set *Permission to change Windows' default devices* to *Allowed* on the Audio page), and Tidepool switches the defaults back. Or pick your device in Windows Sound settings. Removing all cables, or exiting Tidepool, detaches them, and Windows restores its previous defaults.

**I want apps to play into a cable by default** (Voicemeeter style). Choose the cable as the default device in Windows yourself. Tidepool only undoes switches that happen right after it connects a cable, never your own choices.

**Tidepool's output doesn't follow the Windows default onto a cable.** That's deliberate: playing Tidepool's mix into its own cable could feed it back into itself. While the Windows default is a cable, "Default" buses use your previous device.

**Crackles in cables while the PC is very busy.** The cable threads run at MMCSS "Pro Audio" priority (since the second stability run). If it still happens, check `tidepool-engine --stats` for underruns and the cable status for `late_ms_max`.

**Logs.** `engine.log` in the data folder (`%APPDATA%\Tidepool`, or the `--data-dir` folder). It rotates at 1 MB.

**I renamed a cable and an app lost it.** Windows keeps a device's first name for as long as it knows the device, so Tidepool gives a renamed cable a new USB identity to make Windows show the new name. Pick "Speakers (new name)" or "Microphone (new name)" in that app once.

**A change was refused with "feedback loop: …".** The routing would feed audio back into itself: a circle of bus sends, or a strip that hears a cable reaching a bus that plays into the same cable. The message names the strip, the cable and the bus. Route the strip elsewhere, or exclude it (mix-minus).

**A multichannel cable shows up as "Line (name 8ch 96k)", not "Microphone (name)".** That's deliberate for USB Audio 2.0 cables. As a microphone, Windows' default microphone processing turned every channel into stereo 48 kHz for apps; as a line input, apps get every channel. The format in the name lets each format be its own Windows device (Windows caches a device's format). Switching back to a format used before brings back its device, so apps that picked it find it again.

**Windows lists old Tidepool cables as hidden devices.** Each name and each format a cable has used stays in Windows as a hidden (not present) device, like any USB device that was unplugged. They do nothing. Device Manager → View → Show hidden devices lists them; removing them there is safe but not needed.

**Windows says "Windows protected your PC" when the setup starts.** The setup isn't code-signed yet, so SmartScreen warns about any downloaded copy. Check the file's SHA-256 against the one published with it (`Get-FileHash tidepool-setup-<version>.exe`), then choose *More info* → *Run anyway*. A copy you built yourself with `tools\package.ps1` doesn't get the warning.

**The setup says "Tidepool didn't close".** It asks Tidepool's window and engine to close, the same way Windows does at shutdown, and waits 10 s. If something keeps them open, close Tidepool from its tray icon (*Exit Tidepool*), then try again. Nothing was changed: an update writes the new files only after the old copy has closed, and a failed update puts the old files back.

**The setup says "Another copy of Tidepool is running".** Only one engine runs per user, so a second copy (for example one built from source) keeps the installed one from starting. Exit the other copy from its tray icon first. The setup leaves the other copy's files and its *Start with Windows* entry alone.

**The setup couldn't install usbip-win2.** It downloads the pinned version from its GitHub release and runs it only if the SHA-256 and the Microsoft-checked signature both match; otherwise it says which check failed and runs nothing. "The administrator prompt was declined" means the Windows prompt was answered *No*: Tidepool works without cables, and the setup can be run again later to add them. DRIVER.md has the manual steps.

**After removing Tidepool, its folder is still there.** The uninstaller removes only the files it installed. If you put other files in the folder, it keeps them and the folder, and says so. Your mixes, presets and logs in `%APPDATA%\Tidepool` are kept unless you ask for them to be deleted.

**After removing Tidepool, the sound went to the wrong device.** The uninstaller sets back only the defaults that pointed at a Tidepool cable, to the devices that were the defaults when Tidepool was installed. If that device is gone, Windows picks one itself once the cables are removed. Choose another in Settings → System → Sound.
