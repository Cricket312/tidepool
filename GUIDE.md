# Tidepool user guide

Tidepool is an audio mixer for Windows. It takes sound from your microphones, your apps and other devices, processes it (EQ, noise suppression, compression and more), and mixes it into as many outputs as you like: your headphones, your speakers, a stream, a voice chat. It does what Voicemeeter and Equalizer APO do, in one program, without a custom audio driver.

This guide is for using Tidepool. It explains how to install it, how it's organised, and how to do common tasks step by step. Tidepool is early software: read [Limitations](#limitations) before you rely on it.

**Contents:** [What you need](#what-you-need) · [Installing](#installing) · [How Tidepool works](#how-tidepool-works) · [The window](#the-window) · [Everyday tasks](#everyday-tasks) · [Running in the background](#running-in-the-background) · [Settings and backups](#settings-and-backups) · [Uninstalling](#uninstalling) · [Limitations](#limitations) · [Coming from Voicemeeter](#coming-from-voicemeeter) · [When something goes wrong](#when-something-goes-wrong)

## What you need

- **Windows 11, 64-bit.** Windows 10 hasn't been tried.
- **For virtual cables only:** the usbip-win2 driver. Virtual cables are how Tidepool sends sound to apps such as Discord or OBS, and takes sound from apps such as games. The setup can install the driver for you (it needs administrator permission once, and Windows needs a restart afterwards). Everything else works without it.

## Installing

Download the setup, one file called `tidepool-setup-<version>.exe`, from the [Releases page](https://github.com/Cricket312/tidepool/releases). Its release notes give the file's SHA-256. You can also build it yourself, as described in [README.md](README.md#install).

1. **Run the setup.** It installs Tidepool for your Windows account only, so it doesn't ask for administrator permission. A copy you downloaded may show "Windows protected your PC", because Tidepool isn't code-signed yet: check the file's SHA-256 against the published one, then choose **More info → Run anyway**.
2. **Choose:**
   - **Desktop shortcut.** There's always a Start menu shortcut.
   - **Start Tidepool with Windows.** Starts the audio engine in the background when you sign in, without opening the window. You can change this later from the tray icon.
   - **Set up virtual cables.** Shown only if usbip-win2 isn't installed. The next page explains what installing it does: Windows asks for administrator permission, your USB devices (your audio interface too) disconnect for a moment while it installs, and Windows needs a restart before cables work. **Create a restore point…** first is recommended. The setup downloads usbip-win2 from its official GitHub release and runs it only if the file is exactly the reviewed one and signed by its publisher. **Skip cables** installs Tidepool without them; you can run the setup again later to add them.
3. **Install**, then **Start Tidepool now** if you like.

**Updating:** run a newer setup. It closes Tidepool (finishing a recording first), replaces the programs, and keeps your settings. If anything goes wrong, it puts the old version back.

**Where things are:**

| What | Where |
|---|---|
| The programs | `%LOCALAPPDATA%\Programs\Tidepool` |
| Your mix, profiles, presets, backups and the log | `%APPDATA%\Tidepool` |
| Recordings | `Music\Tidepool Recordings` (or a folder you choose) |

## How Tidepool works

Tidepool has three kinds of things:

- **Inputs** (also called strips): sound coming in. An input's source can be a microphone or other recording device, a virtual cable (what apps play into it), a single app, a network stream, or a test tone.
- **Outputs** (also called buses): mixes going out. An output plays into a device (headphones, speakers), into a virtual cable (for apps to record from), or into a network stream. An output can also have no device and feed other outputs.
- **Routes:** which inputs go into which outputs. An input can go to any number of outputs, each at its own level. Nothing is connected until you connect it, so a new input is silent.

Every input and output has its own **effect chain**: EQ, noise gate, compressor, noise suppression and 16 more built-in effects, plus VST3 plugins.

**Virtual cables** connect Tidepool to apps. Each cable appears in Windows as two devices:

- **Speakers (name):** apps play into it, and a Tidepool input hears it.
- **Microphone (name):** a Tidepool output plays into it, and apps record from it.

So a game can play into *Speakers (Game)* and Tidepool takes it in on an input, and Discord can record your processed microphone from *Microphone (Chat)*. You can have up to 8 cables.

**The engine and the window.** Tidepool is two programs. The **engine** does all the audio and keeps running in the background, with an icon in the notification area (the tray). The **window** is a remote control for it. Closing the window doesn't stop the audio, and if the window crashes, the audio carries on.

**The first time you start Tidepool,** you'll see two inputs (*Microphone*, on your default recording device, and *Input 2*, with no source) and two outputs (*A1 Main*, on your default playback device, and *A2*, with no device). Nothing is routed yet, so Tidepool plays nothing until you connect something.

## The window

The sidebar on the left has the pages:

| Page | What it's for |
|---|---|
| **Mixer** | Your inputs and outputs, with faders, meters, mutes and routes. Where you spend most of your time |
| **Routing** | Every connection in one place, as a matrix (inputs × outputs) or a patchbay (drag cables between boxes) |
| **Record** | Record inputs and outputs to separate WAV files |
| **Macros** | Buttons that do several things at once, with hotkeys |
| **Apps** | Apps playing sound right now: Windows' own volume and mute per app, which device each app plays to, and **+ Strip** to give an app its own input |
| **Audio** | The device behind each input and output, virtual cables, network audio, and the engine's settings (sample rate, latency) |
| **Diagnostics** | Live measurements: CPU, memory, each audio stream |
| **Settings** | Appearance, the interface, profiles, MIDI, other apps, optional features, presets, VST3 plugins, About |

Settings → Interface → *Sidebar pages* hides pages you don't use. The top bar has the current profile, the **mode** menu (standard, compact, vertical, minimal; see [Settings and backups](#settings-and-backups)), and a **REC** timer while recording.

**An input strip**, from top to bottom: its name and source, **Gate**, **EQ** and **Comp** switches (quick on/off for the built-in ones), a button for each output (**A1**, **A2**, …; lit when routed there), balance, the fader and meter, **Mono**, **Ø** (phase invert), **M** (mute) and **S** (solo). **An output** has **EQ**, **Limit** (a safety limiter, on by default), its fader and meter, and **Mute**.

- **Add** an input or output with the **+** tile at the end of the row.
- **Rename:** double-click the name.
- **Colour, move, remove:** right-click the strip, or use its **⋮** button. Remove asks for a second click.
- **Reorder:** drag a strip by its name.
- **Inspector:** click a strip or output to select it. The inspector beside the mixer shows its details in tabs: **Equalizer**, **Dynamics** (inputs), **Effects** (the whole chain) and **Routing** (each route's level, delay, pre/post-fader and channels; for outputs, sends to other outputs and mix-minus).

## Everyday tasks

These assume the starting layout described above. Names in *italics* are the ones you choose; use your own.

### Hear your microphone

1. On the **Microphone** input, click **A1** to route it to *A1 Main*.
2. Speak: the meter moves, and you hear yourself on A1's device.

> **Use headphones for this.** Routing a microphone to speakers makes it pick itself up again: feedback (howling).

If the meter doesn't move, see [TROUBLESHOOTING.md](TROUBLESHOOTING.md) ("Mic meter stays at the bottom"). On an interface with several inputs, choose the channel on the **Audio** page (the default is *Mono · input 1*).

### Clean up your microphone

Select the **Microphone** input and open the **Effects** tab.

- The quickest start: **load a chain preset** such as *Voice: clean*, *Voice: broadcast* or *Voice: noisy room*.
- Or build your own with **+ Add effect**. A common order: *Noise suppression* (Voice) to remove background noise, a *Noise gate* to silence the gaps, an *EQ* to shape the tone, a *Compressor* to even out the level, and a *Limiter* last.
- Each effect has an on/off switch and a Mix (wet/dry) control. **Bypass** the whole chain to compare with and without.
- Effects that add delay say so; the chain shows the total.

Your changes are saved as you make them.

### Send your processed microphone to Discord (or any chat app)

You need a virtual cable for this.

1. **Audio → Add virtual cable.** Type a name, say *Chat*, and press Enter. Wait until its status says *Connected · Speakers and Microphone ready*.
2. Windows makes a new cable its default device. If Tidepool asks to switch your defaults back, choose **Allow** (see *Keep my default devices* on the Audio page).
3. Add an output with the **+** tile in the mixer, and name it *Chat*.
4. On the **Audio** page, under OUTPUTS, set *Chat*'s device to **Cable · Chat (what apps record from it)**.
5. On the **Microphone** input, click the button for the *Chat* output.
6. In Discord's voice settings, choose **Microphone (Chat)** as the input device.

Discord now hears your microphone with all its effects. To also send other sound to Discord (a soundboard, music), route those inputs to *Chat* as well.

### Give one app its own EQ

To EQ a music player without affecting Discord or games, play it into a cable and take the cable in on its own input:

1. **Audio → Add virtual cable**, named *Music*.
2. Start the app playing. On the **Apps** page, set its **Plays to** to **Speakers (Music)**. (Tidepool asks before it changes which device an app uses.)
3. Add an input with the **+** tile and name it *Music*. On the **Audio** page, set its source to **Cable · Music (what apps play into it)**.
4. Route the *Music* input to **A1**.
5. Select it, open **Equalizer**, and shape the sound. Only that app changes.

Some apps (many games, for example) choose their own device and ignore Windows' per-app setting; choose the cable in the app's own settings instead, and restart it if it only picks a device when it starts.

**+ Strip** on the Apps page is the other way to get an app on its own input: it captures the app wherever it plays. The app is still heard where it plays, though, so you'd hear it twice if you also route it to the same headphones. It's for sending an app somewhere else (to a stream or a recording) while you keep hearing it normally.

### Separate headphone, speaker and stream mixes

Each output is its own mix. For example:

1. Add an output named *Stream*, and on the Audio page set its device to a cable, say **Cable · Stream (what apps record from it)**.
2. Route what the stream should hear (microphone, game) to *Stream*, and what you should hear to *A1*.
3. **To keep music out of the stream,** route the music input to *A1* only. You still hear it; the stream doesn't.
4. In OBS, add an **Audio Input Capture** source with the device **Microphone (Stream)**.

For a speaker mix, add another output on your speakers and route to it whatever should play there.

### Microphone and game as separate OBS sources

Use one cable per source, so OBS can mix and record them separately:

1. Make two cables, *Mic Out* and *Game Out*, and two outputs playing into them.
2. Route the **Microphone** input only to the *Mic Out* output, and your game's input only to the *Game Out* output.
3. In OBS, add two **Audio Input Capture** sources: **Microphone (Mic Out)** and **Microphone (Game Out)**.

A *USB Audio 2.0* cable (Audio page, next to the cable) can carry 4, 6 or 8 channels, so one cable can hold several stereo mixes; Tidepool lists each pair separately (*ch 3-4* and so on).

### One app to several places at different volumes

An input can go to any number of outputs, each at its own level. Route the input to each output, then set each route's level: select the input and use the **Routing** tab, or click a connection on the **Routing** page.

### Play through several devices at once

Add an output for each device (for example headphones and speakers) and route to each. Tidepool keeps the devices in step (drift correction), using the first output with a device as its clock.

### Turn music down while you talk (ducking)

1. Select the music input and open **Effects**.
2. **+ Add effect → Ducking**, and set its **Key (sidechain)** to *Microphone*.
3. Set how much and how fast it turns the music down. The meter shows the reduction while you talk.

A compressor's **Key (sidechain)** works the same way.

### Record separate tracks

1. Open the **Record** page and switch on the inputs and outputs you want.
2. **Start recording.** A **REC** timer shows in the top bar.
3. **Stop recording**, then **Open folder**.

Each track is its own stereo WAV file (24-bit or 32-bit float), all exactly in step, in a new folder per recording. Inputs are recorded after their effects but before the fader, so moving a fader doesn't change the recording. Recording keeps going through changes to the mix. If Tidepool or Windows closes, the files are finished properly first.

### Push-to-talk and other macro buttons

1. Open **Macros → Add button.**
2. Choose its **kind**: **Push** (do the actions once), **Toggle** (do them; undo them on the next press; lit while on) or **Hold** (do them while held, undo them when let go: push-to-talk).
3. **Add action**: mute or unmute something, change a route, set a level, change an output's device, bypass effects, load a chain, switch profile, record, restart the audio engine. Add waits between actions if you like.
4. Optionally set a **Hotkey**. Hotkeys work from any app, even with Tidepool's window closed. A key you type (letters, digits, F-keys) needs Ctrl, Alt or Win with it.

**Pressed by a level** makes a button press itself while an input or output is louder than a threshold, and let go when it's been quiet for a while.

**Push-to-talk example:** switch off the Microphone's route to *Chat* (click its *Chat* button), then make a **Hold** button with the action *Connect an input to an output* (Microphone to Chat), and give it a hotkey. Discord hears you only while you hold the key.

### Profiles

A profile is a whole setup under a name: inputs, outputs, routes, effects, devices, macro buttons and the window's layout. Save and switch them in **Settings → Profiles** or from the top bar, by a hotkey, or by a macro button. A profile can also switch on by itself while an app runs or a device is plugged in, and switch back afterwards. The profile you're on follows every change you make. Switching fades out and in, so nothing clicks.

Cables, permissions, presets and plugin folders are shared by all profiles.

### Network audio (VBAN)

Off until you switch it on (**Audio → Network audio**). Add incoming streams (from another PC, a phone app or Voicemeeter on your local network) and use them as an input's source, or outgoing streams and use them as an output's device. Only addresses on your local network are allowed.

### MIDI controllers

**Settings → MIDI**: pick what a control should do (an input's or output's level, pan or mute, or a macro button), press **Learn**, and move the control. Faders, knobs, endless encoders and buttons all work, and the controller's lights and motor faders follow the mix.

### VST3 plugins

**Settings → VST3 plugins** scans the standard VST3 folders and any you add. Then, in an effect chain, **+ Add effect → VST3 plugin…**. **Open plugin window** shows the plugin's own interface. Each plugin runs in its own process, so if one crashes or hangs, the audio carries on and Tidepool restarts it.

### Let other apps control Tidepool

Other programs, such as a macro pad or your own scripts, can control Tidepool through its local API ([API.md](API.md)). The first time an app connects, Tidepool asks: **Full control**, **Only** its own channel, **Watch only**, or **Block**. Change your answers in **Settings → Other apps**. Nothing outside your PC can connect.

## Running in the background

- **Closing the window** leaves the audio running. Click the **tray icon** to open the mixer again.
- **Right-click the tray icon** for: *Open mixer*, *Mute all outputs*, *Mute microphones*, *Restart audio engine*, *Start with Windows*, and *Exit Tidepool*.
- **To stop audio completely:** *Exit Tidepool* in the tray, or **Settings → Engine → Stop engine and quit**.
- **Start with Windows** (off unless you chose it in the setup) starts the engine in the background when you sign in; open the window from the tray or the Start menu when you need it.
- **When Windows shuts down or you sign out,** Tidepool finishes any recording, saves, and closes.
- **If the engine crashes,** the window starts it again within about half a second; with the window closed, a small guard process does it within about 2 seconds. Your settings come back as they were.
- **Devices that disappear** (an unplugged USB microphone, say) show an error and come back by themselves when the device returns. **Audio → Restart audio engine** forces it.

In the background Tidepool uses very little: on the development PC, about 0.4 % of one CPU core and 12 MB of memory with the window closed (details in [PERFORMANCE.md](PERFORMANCE.md)). **Settings → Features** switches off what you don't use (plugins, network audio, recording, hotkeys, other apps, diagnostics, automatic profiles, level triggers, MIDI); what's off doesn't run at all, and each shows what it costs.

## Settings and backups

- **Saving is automatic.** Every change is saved within a second, written so that a crash or power cut can't leave a half-written file, and the previous version is kept as a backup.
- **Backups:** Tidepool keeps a daily backup of all your profiles (the last 20), plus one before you delete or restore a profile. **Settings → Profiles** has **Back up now** and **Restore…**, and exports or imports profiles as files (**Export…**, **Import…**), for example to move to another PC.
- **Presets:** effect and chain presets you save are kept with your mix; **Settings → Presets** exports and imports them.
- **Appearance:** **Settings → Appearance** has the theme (dark, light or match Windows), the accent colour, text size, density, corners, interface scale, font, animations and how often meters refresh. These are saved separately from your mix.
- **Modes:** the mode menu in the top bar switches between **standard**, **compact** (narrow strips, mixer only), **vertical** (for a tall window) and **minimal** (only the faders and mutes you pick, in a small window). **Performance mode** turns off meters and animations to save resources. Each mode remembers its own window size and place.

## Uninstalling

Open **Settings → Apps → Installed apps → Tidepool → Uninstall** (or run the setup again). The uninstaller:

- closes Tidepool (finishing any recording first);
- sets back your Windows default devices if any of them is a Tidepool cable, to the ones you had when Tidepool was installed;
- sends running apps that play into or record from a cable back to the default device;
- removes Tidepool's programs, shortcuts, its Settings → Apps entry and its *Start with Windows* entry, and nothing else;
- deletes your settings only if you tick **Also delete my settings**, and never your recordings;
- removes usbip-win2 only if you tick **Also remove usbip-win2** (Windows asks for administrator permission).

## Limitations

Tidepool is early software (0.1.0 is a pre-release). In particular:

- **Tested on one PC.** It has been developed and tested on one Windows 11 PC with onboard audio and one USB audio interface. Other hardware, other drivers and Windows 10 haven't been tried.
- **Latency is higher than a hardware mixer's.** Measured one way on the development PC: your microphone to your headphones takes at least 25–30 ms, sound from a game through a cable adds about 16–21 ms, and your microphone to Discord through a cable adds about 55 ms. That's fine for voice chat and streaming, but you may notice it when monitoring an instrument or your own voice closely. These figures use the faster settings, which are the defaults (Audio page: *Low latency* on, *Output latency* Low). Details: [PERFORMANCE.md](PERFORMANCE.md).
- **Virtual cables need usbip-win2,** a third-party driver installed with administrator permission. At most 8 cables. Windows keeps a cable's first name, so after renaming one, some apps show the old name ([TROUBLESHOOTING.md](TROUBLESHOOTING.md)).
- **An app on its own input** (*+ Strip* on the Apps page) is still heard where it plays, and arrives about 55 ms late. A cable (see [Give one app its own EQ](#give-one-app-its-own-eq)) avoids both.
- **One Tidepool per Windows account.** A second copy can't run at the same time.
- **Not yet tried on real hardware:** several output devices at once (drift correction was tested in simulation), exclusive mode on a device, surround output on real surround speakers, MIDI controllers, and network audio with another device. VST3 hosting has run only Tidepool's own test plugin, not plugins from other makers.
- **Surround outputs** (quad, 5.1, 7.1) skip their effect chain: effects work on stereo outputs only. Their meters and recordings show a stereo downmix.
- **Not included:** ASIO support is an optional module in a separate build (it's GPLv3, see [README.md](README.md#licensing)); a virtual ASIO driver for DAWs exists only as a prototype; there are no channel groups or linked faders yet; only VST3 plugins (not VST2 or CLAP); recordings are WAV only.
- **Sample rates:** the engine runs at 44.1, 48 or 96 kHz (cables can use up to 192 kHz).
- **English only,** and the programs aren't code-signed (so Windows may warn about a downloaded setup).

[FEATURES.md](FEATURES.md) lists every feature with how far it has been tested.

## Coming from Voicemeeter

| Voicemeeter | Tidepool |
|---|---|
| Hardware input strips | Inputs with a device as their source (Audio page) |
| Virtual inputs (VAIO, AUX) | Virtual cables: apps play into *Speakers (name)*, and an input takes the cable in |
| Hardware outputs A1–A5 | Outputs with a device. As many as you like |
| Virtual outputs B1–B3 | Outputs that play into a cable; apps record from *Microphone (name)* |
| The A/B buttons on a strip | The output buttons on each input, plus a level per route (Routing tab) |
| A fixed number of strips and buses | As many as you need |
| Strip EQ, Comp and Gate knobs; patch inserts | A full effect chain on every input and output, with VST3 plugins |
| Macro Buttons | The Macros page, with global hotkeys |
| VBAN | Audio → Network audio (the same VBAN protocol; not yet tried with Voicemeeter itself) |
| Restart audio engine | Audio → Restart audio engine, or the tray menu |

Tidepool doesn't install an audio driver of its own; its cables use Windows' own USB audio driver through usbip-win2. Windows switches the default device to a new cable; Tidepool switches it back, with your permission.

## When something goes wrong

1. Check [TROUBLESHOOTING.md](TROUBLESHOOTING.md): common problems and their fixes.
2. The **Diagnostics** page shows each audio stream and whether it's running.
3. **Audio → Restart audio engine** reopens every device without losing settings.
4. The log is `engine.log` in `%APPDATA%\Tidepool`.
