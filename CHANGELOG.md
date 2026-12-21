# Changelog

## 0.1.1 (2026-12-21, a pre-release)

Tidepool is an audio mixer and router for Windows 11: sound from your microphones, apps and other devices, processed and mixed into as many outputs as you like. This is still early software, tested on one PC; the [known limitations](https://github.com/Cricket312/tidepool/blob/v0.1.1/GUIDE.md#limitations) haven't changed since 0.1.0.

### What's new

- **Tidepool has its own icon:** two waves on a seafoam tile, the same mark as on the window's header. It shows on the programs in Explorer, the Start menu and desktop shortcuts, the taskbar, the window's title bar, the tray, and Settings → Apps. The setup's header shows the logo too.
- **Quiet installs** (`tidepool-setup-0.1.1.exe --quiet`) can now turn on *Start with Windows* (`--autostart`) and add a desktop shortcut (`--desktop-shortcut`).

### Install or update

1. Download **tidepool-setup-0.1.1.exe** (29.6 MB) from the release's assets.
2. Check the download (recommended). In PowerShell, in the folder you saved it to:

   ```
   Get-FileHash .\tidepool-setup-0.1.1.exe
   ```

   It should print `89153779511DCF152DDCB885F8927EB3EE138850A9BAA06A0C6508CED1C51E94`.
3. Run it. Tidepool isn't code-signed, so Windows may say "Windows protected your PC": choose **More info → Run anyway**. It installs for your Windows account only, without administrator permission. Over 0.1.0, it closes Tidepool, replaces the programs and keeps your settings.

New to Tidepool? The [user guide](https://github.com/Cricket312/tidepool/blob/v0.1.1/GUIDE.md) covers setting it up, and the [0.1.0 notes](https://github.com/Cricket312/tidepool/releases/tag/v0.1.0) list everything it does.

### Licences

Tidepool's own code is under the MIT or Apache 2.0 licence, at your option. Its noise suppression is RNNoise (BSD 3-Clause). The licence texts are installed with Tidepool. The interface and the setup are made with [Slint](https://slint.dev), under its royalty-free licence:

<a href="https://slint.dev"><img src="https://raw.githubusercontent.com/slint-ui/slint/master/logo/MadeWithSlint-logo-whitebg.png" alt="Made with Slint" height="48"></a>

## 0.1.0: the first release (2026-12-11, a pre-release)

Tidepool is an audio mixer and router for Windows 11. It takes sound from your microphones, your apps and other devices, processes it (EQ, noise suppression, compression and more), and mixes it into as many outputs as you like: your headphones, your speakers, a stream, a voice chat. It does what Voicemeeter and Equalizer APO do, in one program, without a custom audio driver of its own.

This is early software, developed and tested on one PC. Read the [known limitations](#known-limitations) before you rely on it.

### Install

1. Download **tidepool-setup-0.1.0.exe** (29.4 MB) from the release's assets.
2. Check the download (recommended). In PowerShell, in the folder you saved it to:

   ```
   Get-FileHash .\tidepool-setup-0.1.0.exe
   ```

   It should print `9CC2424097349F0329314A3ECBFC1EED0A634117E83FD762192012A30C88555E` (Get-FileHash prints it in capitals).
3. Run it. Tidepool isn't code-signed, so Windows may say "Windows protected your PC": choose **More info → Run anyway**. The setup installs Tidepool for your Windows account only, so it doesn't ask for administrator permission.
4. Virtual cables (how Tidepool sends sound to apps such as Discord or OBS, and takes sound from games) need the usbip-win2 driver. The setup offers to install it and explains what that does: Windows asks for administrator permission once, and needs a restart afterwards. Everything else works without it.

Then open Tidepool from the Start menu and follow the [user guide](https://github.com/Cricket312/tidepool/blob/v0.1.0/GUIDE.md). To remove it: **Settings → Apps → Installed apps → Tidepool → Uninstall**. It sets back your Windows default devices and keeps your settings unless you choose to delete them.

### What's in it

- **A mixer:** inputs from any recording device (or one channel of it), outputs to any playback devices, with faders, mute, solo and balance. Any input goes to any number of outputs, each at its own level, so your headphones, your speakers, a stream and a voice chat can each get a different mix.
- **Virtual cables** (with usbip-win2): up to 8 devices that apps play into or record from. Give a game, a browser or a music player its own input with its own EQ, or send your processed microphone to Discord. Windows makes a new cable your default device; Tidepool switches it back once you allow it to.
- **Effects:** 20 built-in effects (parametric and graphic EQ, noise gate, noise suppression with RNNoise, compressor, ducking, limiter, de-esser, reverb and more) in a chain on every input and output, with presets. VST3 plugins work too; each runs in its own process, so if one crashes the sound carries on.
- **Three ways to route:** the mixer, a matrix, and a patchbay where you drag cables.
- **Recording:** several tracks at once, one sample-aligned WAV file each.
- **Control:** macro buttons with global hotkeys (push-to-talk too), profiles, MIDI controllers, and a local API for other apps (you choose what each one may do).
- **Also:** surround outputs, exclusive mode, network audio (VBAN, off until you switch it on), themes, text sizes and interface modes.
- **It runs in the background:** the audio engine is its own process, so closing the window, or the window crashing, never stops the sound. On the development PC its everyday mix used about 4 % of one CPU core and 22 MB of memory.
- No accounts, no telemetry, and no network access unless you switch on VBAN.

### Known limitations

- **Tested on one PC:** Windows 11 with onboard audio and one USB audio interface. Other hardware, other drivers and Windows 10 haven't been tried.
- **Latency is higher than a hardware mixer's.** Measured one way on the development PC: your microphone to your headphones takes at least 25–30 ms, a game through a cable adds about 16–21 ms, and your microphone to Discord through a cable adds about 55 ms. That's fine for voice chat and streaming, but you may notice it when monitoring an instrument or your own voice closely.
- **Virtual cables need usbip-win2,** a third-party driver installed with administrator permission. At most 8 cables. Windows keeps a cable's first name, so after renaming one, some apps show the old name.
- **An app on its own input without a cable** is still heard where it plays, and arrives about 55 ms late. A cable avoids both.
- **One Tidepool per Windows account.**
- **Not yet tried on real hardware:** several output devices at once (drift correction was tested in simulation), exclusive mode, real surround speakers, MIDI controllers, and network audio with another device. VST3 hosting has run only Tidepool's own test plugin, not plugins from other makers.
- **Surround outputs** (quad, 5.1, 7.1) skip their effect chain.
- **Not included:** ASIO support (an optional module in a separate GPLv3 build), a virtual ASIO driver for DAWs (a prototype only), channel groups and linked faders, VST2 and CLAP plugins, recording formats other than WAV.
- **Sample rates:** the engine runs at 44.1, 48 or 96 kHz.
- **English only,** and not code-signed.

If something goes wrong: [TROUBLESHOOTING.md](https://github.com/Cricket312/tidepool/blob/v0.1.0/TROUBLESHOOTING.md). How each feature was tested: [FEATURES.md](https://github.com/Cricket312/tidepool/blob/v0.1.0/FEATURES.md) and [TESTING.md](https://github.com/Cricket312/tidepool/blob/v0.1.0/TESTING.md).

### Licences

Tidepool's own code is under the MIT or Apache 2.0 licence, at your option. Its noise suppression is RNNoise (BSD 3-Clause). The licence texts are installed with Tidepool. The interface and the setup are made with [Slint](https://slint.dev), under its royalty-free licence:

<a href="https://slint.dev"><img src="https://raw.githubusercontent.com/slint-ui/slint/master/logo/MadeWithSlint-logo-whitebg.png" alt="Made with Slint" height="48"></a>
