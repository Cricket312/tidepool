//! The plugin host as the engine uses it: a separate process, JSON lines on
//! its stdin/stdout, audio through a shared-memory channel. Uses the
//! linked-in test plugin, so these run silent and need no installed plugins.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use tidepool_plugipc::{Channel, FromHost, ScanResult, ToHost};
use tidepool_vst3_test::{PARAM_CRASH, PARAM_GAIN, PARAM_HANG, PARAM_LATENCY, PROCESSOR_CID};

const EXE: &str = env!("CARGO_BIN_EXE_tidepool-plugin");
const BLOCK: usize = 256;
const PREFILL: usize = 512;

fn class_id() -> String {
    PROCESSOR_CID.iter().map(|b| format!("{:02X}", *b as u8)).collect()
}

struct Host {
    child: Child,
    stdin: Option<ChildStdin>,
    replies: mpsc::Receiver<FromHost>,
}

impl Host {
    fn start() -> Host {
        let mut child = Command::new(EXE).arg("--host").env("TIDEPOOL_EDITOR_HIDDEN", "1").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().expect("start the host");
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, replies) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Ok(m) = serde_json::from_str::<FromHost>(&line) {
                    let _ = tx.send(m);
                }
            }
        });
        Host { child, stdin: Some(stdin), replies }
    }

    fn send(&mut self, m: ToHost) {
        let stdin = self.stdin.as_mut().unwrap();
        writeln!(stdin, "{}", m.line()).unwrap();
        stdin.flush().unwrap();
    }

    fn reply(&self) -> FromHost {
        self.replies.recv_timeout(Duration::from_secs(5)).expect("a reply from the host")
    }

    /// Wait for a reply matching `want`, skipping others.
    fn wait_for(&self, what: &str, want: impl Fn(&FromHost) -> bool) -> FromHost {
        let end = Instant::now() + Duration::from_secs(5);
        while let Some(left) = end.checked_duration_since(Instant::now()) {
            if let Ok(m) = self.replies.recv_timeout(left) {
                if want(&m) {
                    return m;
                }
            }
        }
        panic!("no {what} from the host");
    }

    /// Load the test plugin on a new channel.
    fn load(&mut self, name: &str) -> Channel {
        let ch = Channel::create(name, 8192).unwrap();
        self.send(ToHost::Load {
            path: "builtin:test-gain".into(),
            class_id: class_id(),
            sample_rate: 48_000,
            max_block: BLOCK as u32,
            channel: name.into(),
            prefill: PREFILL as u32,
            state: None,
        });
        match self.reply() {
            FromHost::Loaded { name, latency, has_editor, params, .. } => {
                assert_eq!((name.as_str(), latency, has_editor, params.len()), ("Tidepool Test Gain", 0, true, 4));
            }
            other => panic!("expected loaded, got {other:?}"),
        }
        ch
    }

    /// Commands are handled in order, so once the state comes back every
    /// earlier command has been applied.
    fn sync(&mut self) {
        self.send(ToHost::GetState);
        self.wait_for("state", |m| matches!(m, FromHost::State { .. }));
    }

    fn exits_within(&mut self, d: Duration) -> Option<std::process::ExitStatus> {
        let end = Instant::now() + d;
        while Instant::now() < end {
            if let Ok(Some(s)) = self.child.try_wait() {
                return Some(s);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        None
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// One engine cycle: queue a block, wake the host, wait until it has kept
/// the ring `PREFILL` ahead, take a block.
fn cycle(ch: &Channel, input: &[f32]) -> Vec<f32> {
    assert!(ch.push_input(input));
    ch.wake();
    let end = Instant::now() + Duration::from_secs(5);
    while ch.output_ready() < PREFILL + BLOCK {
        assert!(Instant::now() < end, "the host didn't process the block");
        std::thread::sleep(Duration::from_millis(1));
    }
    let mut out = vec![0.0f32; 2 * BLOCK];
    assert!(ch.pull_output(&mut out));
    out
}

fn ramp(start: usize) -> Vec<f32> {
    (0..2 * BLOCK).map(|i| ((start * 2 + i) % 1000) as f32 / 1000.0).collect()
}

fn scan(path: &str) -> ScanResult {
    let out = Command::new(EXE).args(["--scan", path]).stderr(Stdio::null()).output().unwrap();
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    serde_json::from_str(text.lines().last().unwrap_or_default()).unwrap_or_else(|e| panic!("{e}: {text}"))
}

#[test]
fn scanning_lists_effects_and_reports_bad_files() {
    let r = scan("builtin:test-gain");
    assert_eq!(r.error, None);
    assert_eq!(r.classes.len(), 1);
    assert_eq!((r.classes[0].name.as_str(), r.classes[0].vendor.as_str()), ("Tidepool Test Gain", "Tidepool"));
    assert_eq!(r.classes[0].class_id, class_id());
    let missing = scan(r"C:\no such folder\Nothing.vst3");
    assert!(missing.classes.is_empty());
    assert!(missing.error.is_some());
}

#[test]
fn audio_round_trip_has_a_fixed_delay_and_follows_parameters() {
    let mut host = Host::start();
    let ch = host.load(&format!("Local\\TidepoolHostTest-{}", std::process::id()));
    // The output is the input, exactly PREFILL frames later.
    let mut sent = Vec::new();
    let mut got = Vec::new();
    for b in 0..20 {
        let block = ramp(b * BLOCK);
        got.extend(cycle(&ch, &block));
        sent.extend(block);
    }
    assert!(got[..2 * PREFILL].iter().all(|&x| x == 0.0));
    assert_eq!(&got[2 * PREFILL..], &sent[..sent.len() - 2 * PREFILL]);
    assert!(ch.beats() >= 20);
    // Half gain (0.25 normalized): blocks processed from now on are halved.
    host.send(ToHost::SetParam { id: PARAM_GAIN, value: 0.25 });
    host.sync();
    let mut last = Vec::new();
    let mut last_in = Vec::new();
    for b in 0..(PREFILL / BLOCK + 2) {
        let block = ramp(b * BLOCK + 7);
        last = cycle(&ch, &block);
        last_in.push(block);
    }
    let input = &last_in[last_in.len() - 1 - PREFILL / BLOCK];
    assert!(last.iter().zip(input).all(|(o, i)| (o - 0.5 * i).abs() < 1e-6), "halved");
    // Latency 0.01 = 48 samples: reported on the channel and as a message.
    host.send(ToHost::SetParam { id: PARAM_LATENCY, value: 0.01 });
    host.sync();
    cycle(&ch, &ramp(0));
    host.wait_for("the new latency", |m| *m == FromHost::LatencyChanged { latency: 48 });
    assert_eq!(ch.plugin_latency(), 48);
    // The saved state restores in a second host.
    host.send(ToHost::GetState);
    let FromHost::State { state } = host.wait_for("state", |m| matches!(m, FromHost::State { .. })) else { unreachable!() };
    let mut second = Host::start();
    let name2 = format!("Local\\TidepoolHostTest2-{}", std::process::id());
    let _ch2 = Channel::create(&name2, 8192).unwrap();
    second.send(ToHost::Load { path: "builtin:test-gain".into(), class_id: class_id(), sample_rate: 48_000, max_block: BLOCK as u32, channel: name2, prefill: 0, state: Some(state) });
    match second.reply() {
        FromHost::Loaded { latency, params, .. } => {
            assert_eq!(latency, 48);
            assert!((params[0].value - 0.25).abs() < 1e-9);
        }
        other => panic!("expected loaded, got {other:?}"),
    }
    // Quit: the host exits by itself.
    host.send(ToHost::Quit);
    assert!(host.exits_within(Duration::from_secs(3)).is_some_and(|s| s.success()));
    second.send(ToHost::Quit);
    assert!(second.exits_within(Duration::from_secs(3)).is_some());
}

#[test]
fn a_crashing_plugin_takes_down_only_its_host() {
    let mut host = Host::start();
    let ch = host.load(&format!("Local\\TidepoolHostCrash-{}", std::process::id()));
    cycle(&ch, &ramp(0));
    host.send(ToHost::SetParam { id: PARAM_CRASH, value: 1.0 });
    host.sync();
    assert!(ch.push_input(&ramp(0)));
    ch.wake();
    let status = host.exits_within(Duration::from_secs(5)).expect("the host should have died with its plugin");
    assert!(!status.success());
    // The channel (ours) is still fine.
    assert_eq!(ch.output_ready(), PREFILL);
}

#[test]
fn a_hanging_plugin_stops_the_heartbeat() {
    let mut host = Host::start();
    let ch = host.load(&format!("Local\\TidepoolHostHang-{}", std::process::id()));
    cycle(&ch, &ramp(0));
    host.send(ToHost::SetParam { id: PARAM_HANG, value: 1.0 });
    host.sync();
    assert!(ch.push_input(&ramp(0)));
    ch.wake();
    std::thread::sleep(Duration::from_millis(100));
    let beats = ch.beats();
    assert!(ch.push_input(&ramp(0)));
    ch.wake();
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(ch.beats(), beats, "no progress while the plugin hangs");
    assert!(ch.output_ready() < PREFILL + 2 * BLOCK);
    // The host is still alive (the engine would kill it).
    assert!(host.child.try_wait().unwrap().is_none());
}

#[test]
fn bad_requests_get_errors() {
    let mut host = Host::start();
    host.send(ToHost::Load { path: "builtin:test-gain".into(), class_id: "00".repeat(16), sample_rate: 48_000, max_block: 256, channel: "Local\\Nope".into(), prefill: 0, state: None });
    assert!(matches!(host.reply(), FromHost::Error { .. }), "unknown class");
    host.send(ToHost::Load { path: "builtin:test-gain".into(), class_id: class_id(), sample_rate: 48_000, max_block: 256, channel: "Local\\TidepoolNoSuchChannel".into(), prefill: 0, state: None });
    assert!(matches!(host.reply(), FromHost::Error { .. }), "no channel");
    host.send(ToHost::GetState);
    assert!(matches!(host.reply(), FromHost::Error { .. }), "nothing loaded");
    // Closing stdin (the engine went away) ends the host.
    drop(host.stdin.take());
    assert!(host.exits_within(Duration::from_secs(3)).is_some());
}

#[test]
fn the_plugin_window_opens_and_closes() {
    let mut host = Host::start();
    let _ch = host.load(&format!("Local\\TidepoolHostEditor-{}", std::process::id()));
    host.send(ToHost::OpenEditor);
    host.wait_for("the window", |m| *m == FromHost::EditorOpen { open: true });
    host.send(ToHost::OpenEditor);
    host.wait_for("the window again", |m| *m == FromHost::EditorOpen { open: true });
    host.send(ToHost::CloseEditor);
    host.wait_for("the window closing", |m| *m == FromHost::EditorOpen { open: false });
    // Quitting with the window open closes it too.
    host.send(ToHost::OpenEditor);
    host.wait_for("the window", |m| *m == FromHost::EditorOpen { open: true });
    host.send(ToHost::Quit);
    assert!(host.exits_within(Duration::from_secs(3)).is_some_and(|s| s.success()));
}

/// The test plugin built as a real VST3 (a DLL), packaged as a bundle the
/// way installers do: loaded from disk like any other plugin.
#[test]
fn a_real_vst3_bundle_loads_from_disk() {
    let exe_dir = std::path::Path::new(EXE).parent().unwrap();
    let Some(dll) = exe_dir.ancestors().take(3).map(|d| d.join("tidepool_vst3_test.dll")).find(|p| p.exists()) else {
        eprintln!("skipped: build tidepool-vst3-test first");
        return;
    };
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/test-plugins/bundle");
    let _ = std::fs::remove_dir_all(&dir);
    let inner = dir.join("Tidepool Test.vst3").join("Contents").join("x86_64-win");
    std::fs::create_dir_all(&inner).unwrap();
    std::fs::copy(&dll, inner.join("Tidepool Test.vst3")).unwrap();
    let bundle = dir.join("Tidepool Test.vst3").display().to_string();
    let r = scan(&bundle);
    assert_eq!(r.error, None);
    assert_eq!(r.classes.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["Tidepool Test Gain"]);
    // Load it and process a block.
    let mut host = Host::start();
    let name = format!("Local\\TidepoolHostBundle-{}", std::process::id());
    let ch = Channel::create(&name, 8192).unwrap();
    host.send(ToHost::Load { path: bundle, class_id: class_id(), sample_rate: 48_000, max_block: BLOCK as u32, channel: name, prefill: PREFILL as u32, state: None });
    assert!(matches!(host.reply(), FromHost::Loaded { .. }));
    let out = cycle(&ch, &ramp(0));
    assert!(out.iter().all(|&x| x == 0.0), "the prefill first");
    host.send(ToHost::Quit);
    assert!(host.exits_within(Duration::from_secs(3)).is_some());
}
