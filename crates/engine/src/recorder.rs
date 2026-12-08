//! Multitrack recording.
//!
//! - On the audio thread, [`RecTaps`] (inside the mixer) copies each track's
//!   block into a lock-free ring: strips after their effects and mute,
//!   before the fader; buses as heard. Every track gets exactly one block
//!   per mixer block (silence when its strip had no input, was muted or is
//!   gone), so all files stay sample-aligned. The taps move to the new mixer
//!   when the mixer is rebuilt (`Mixer::adopt_recording`).
//! - A writer thread drains the rings into WAV files ([`WavWriter`]), one
//!   stereo file per track, and rewrites the headers every second, so a
//!   crash still leaves playable files. Files are split before WAV's 4 GB
//!   limit ("Name (part 2).wav").
//! - If the engine restarts completely, [`Recording::reattach`] gives the
//!   new engine fresh rings for the same files (a short gap); a changed
//!   sample rate ends the recording instead.

use std::fs::File;
use std::io::{self, BufWriter, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use rtrb::{Consumer, Producer, RingBuffer};
use tidepool_proto::ipc::{RecordedFile, RecordingStatus};
use tidepool_proto::model::Target;
use tidepool_proto::recording::RecordFormat;

use crate::rt::Owner;

/// Ring per track: this much audio can wait for the disk.
const RING_SECONDS: usize = 3;
/// Split files before WAV's 32-bit size fields overflow.
const SPLIT_BYTES: u64 = 4_000_000_000;
/// Stop when the disk has less than this free.
const MIN_FREE_BYTES: u64 = 200 << 20;
/// How long a recording waits for a restarted engine before it ends.
const REATTACH_WAIT: Duration = Duration::from_secs(10);

// ---------------- WAV ----------------

/// A stereo WAV being written: header first with placeholder sizes, which
/// `update_header` fills in (it can be called at any time).
pub struct WavWriter<W: Write + Seek> {
    w: W,
    format: RecordFormat,
    data_bytes: u64,
    /// Offsets of the size fields to patch.
    riff_size_at: u64,
    data_size_at: u64,
    fact_at: Option<u64>,
    buf: Vec<u8>,
}

impl<W: Write + Seek> WavWriter<W> {
    pub fn new(mut w: W, sample_rate: u32, format: RecordFormat) -> io::Result<Self> {
        let channels: u16 = 2;
        let bytes = format.bytes_per_sample();
        let block = channels * bytes;
        let (tag, fmt_len): (u16, u32) = match format {
            RecordFormat::Wav24 => (1, 16),
            RecordFormat::WavFloat => (3, 18),
        };
        w.write_all(b"RIFF")?;
        w.write_all(&0u32.to_le_bytes())?;
        w.write_all(b"WAVEfmt ")?;
        w.write_all(&fmt_len.to_le_bytes())?;
        w.write_all(&tag.to_le_bytes())?;
        w.write_all(&channels.to_le_bytes())?;
        w.write_all(&sample_rate.to_le_bytes())?;
        w.write_all(&(sample_rate * block as u32).to_le_bytes())?;
        w.write_all(&block.to_le_bytes())?;
        w.write_all(&(bytes * 8).to_le_bytes())?;
        let mut fact_at = None;
        if fmt_len == 18 {
            w.write_all(&0u16.to_le_bytes())?; // no extension
            // Non-PCM formats carry a 'fact' chunk with the frame count.
            w.write_all(b"fact")?;
            w.write_all(&4u32.to_le_bytes())?;
            fact_at = Some(w.stream_position()?);
            w.write_all(&0u32.to_le_bytes())?;
        }
        w.write_all(b"data")?;
        let data_size_at = w.stream_position()?;
        w.write_all(&0u32.to_le_bytes())?;
        Ok(Self { w, format, data_bytes: 0, riff_size_at: 4, data_size_at, fact_at, buf: Vec::new() })
    }

    /// Append interleaved stereo samples.
    pub fn write(&mut self, samples: &[f32]) -> io::Result<()> {
        self.buf.clear();
        match self.format {
            RecordFormat::Wav24 => {
                for &x in samples {
                    let x = if x.is_finite() { x } else { 0.0 };
                    let v = (x.clamp(-1.0, 1.0) * 8_388_607.0).round() as i32;
                    self.buf.extend_from_slice(&v.to_le_bytes()[..3]);
                }
            }
            RecordFormat::WavFloat => {
                for &x in samples {
                    let x = if x.is_finite() { x } else { 0.0 };
                    self.buf.extend_from_slice(&x.to_le_bytes());
                }
            }
        }
        self.w.write_all(&self.buf)?;
        self.data_bytes += self.buf.len() as u64;
        Ok(())
    }

    pub fn data_bytes(&self) -> u64 {
        self.data_bytes
    }

    /// Write the current sizes into the header (and come back to the end).
    pub fn update_header(&mut self) -> io::Result<()> {
        let data = self.data_bytes.min(u32::MAX as u64 - 64) as u32;
        let riff = (self.data_size_at as u32 + 4 + data) - 8;
        self.w.flush()?;
        self.w.seek(SeekFrom::Start(self.riff_size_at))?;
        self.w.write_all(&riff.to_le_bytes())?;
        if let Some(at) = self.fact_at {
            let frames = data / (2 * self.format.bytes_per_sample() as u32);
            self.w.seek(SeekFrom::Start(at))?;
            self.w.write_all(&frames.to_le_bytes())?;
        }
        self.w.seek(SeekFrom::Start(self.data_size_at))?;
        self.w.write_all(&data.to_le_bytes())?;
        self.w.seek(SeekFrom::End(0))?;
        self.w.flush()
    }

    pub fn finish(mut self) -> io::Result<W> {
        self.update_header()?;
        Ok(self.w)
    }
}

// ---------------- Audio thread side ----------------

struct RecTap {
    source: Target,
    slot: Option<Owner>,
    prod: Producer<f32>,
    written: bool,
    lost: Arc<AtomicU64>,
}

/// The audio thread's part of a recording (inside the mixer).
pub struct RecTaps {
    /// Set by the control side to end the recording; the mixer then hands
    /// the taps back to be freed.
    pub stop: Arc<AtomicBool>,
    tracks: Vec<RecTap>,
}

impl RecTaps {
    /// Find each track's slot in a mixer with these strip and bus ids
    /// (no allocation: on the audio thread when the mixer changes).
    pub fn resolve(&mut self, strip_ids: &[u32], bus_ids: &[u32]) {
        for t in &mut self.tracks {
            t.slot = match t.source {
                Target::Strip(id) => strip_ids.iter().position(|&x| x == id).map(|i| Owner::Strip(i as u16)),
                Target::Bus(id) => bus_ids.iter().position(|&x| x == id).map(|i| Owner::Bus(i as u16)),
            };
        }
    }

    pub fn begin_block(&mut self) {
        for t in &mut self.tracks {
            t.written = false;
        }
    }

    /// `owner`'s audio for this block.
    pub fn write(&mut self, owner: Owner, buf: &[f32]) {
        for t in self.tracks.iter_mut().filter(|t| t.slot == Some(owner) && !t.written) {
            t.written = true;
            push(&mut t.prod, buf.iter().copied(), buf.len(), &t.lost);
        }
    }

    /// Silence for every track that got nothing this block.
    pub fn end_block(&mut self, frames: usize) {
        for t in self.tracks.iter_mut().filter(|t| !t.written) {
            push(&mut t.prod, std::iter::repeat(0.0), frames * 2, &t.lost);
        }
    }
}

fn push(prod: &mut Producer<f32>, samples: impl Iterator<Item = f32>, n: usize, lost: &AtomicU64) {
    let room = prod.slots() & !1;
    let take = n.min(room);
    if take > 0 {
        if let Ok(chunk) = prod.write_chunk_uninit(take) {
            chunk.fill_from_iter(samples.take(take));
        }
    }
    if take < n {
        lost.fetch_add(((n - take) / 2) as u64, Ordering::Relaxed);
    }
}

// ---------------- Control side ----------------

/// One track to record: its source and the name for its file.
#[derive(Clone, Debug)]
pub struct TrackSpec {
    pub source: Target,
    pub name: String,
}

enum WriterMsg {
    Attach(Vec<Consumer<f32>>),
    Stop(Option<String>),
}

/// A recording in progress (or just finished), on the control side.
pub struct Recording {
    tracks: Vec<TrackSpec>,
    sample_rate: u32,
    stop: Arc<AtomicBool>,
    lost: Vec<Arc<AtomicU64>>,
    tx: Sender<WriterMsg>,
    status: Arc<Mutex<RecordingStatus>>,
    thread: Option<JoinHandle<()>>,
}

impl Recording {
    /// Create `base/<date time>/` with one file per track and start the
    /// writer. Returns the recording and the taps for the mixer.
    pub fn start(base: &Path, folder_name: &str, tracks: Vec<TrackSpec>, sample_rate: u32, format: RecordFormat) -> io::Result<(Recording, Box<RecTaps>)> {
        if tracks.is_empty() {
            return Err(io::Error::other("no tracks to record"));
        }
        if let Some(free) = free_bytes(base) {
            if free < MIN_FREE_BYTES {
                return Err(io::Error::other("the disk is almost full"));
            }
        }
        let dir = unique_dir(base, folder_name)?;
        let mut stems: Vec<String> = Vec::new();
        for t in &tracks {
            let stem = tidepool_proto::recording::file_stem(&t.name);
            let unique = (1..).map(|i| if i == 1 { stem.clone() } else { format!("{stem} ({i})") }).find(|s| !stems.iter().any(|x| x.eq_ignore_ascii_case(s))).expect("unbounded");
            stems.push(unique);
        }
        let mut files = Vec::new();
        for stem in &stems {
            files.push(TrackFile::create(&dir, stem, sample_rate, format)?);
        }
        let status = Arc::new(Mutex::new(RecordingStatus {
            active: true,
            folder: dir.display().to_string(),
            files: files.iter().map(|f| RecordedFile { name: f.file_name(), bytes: 0 }).collect(),
            ..Default::default()
        }));
        let lost: Vec<Arc<AtomicU64>> = tracks.iter().map(|_| Arc::new(AtomicU64::new(0))).collect();
        let stop = Arc::new(AtomicBool::new(false));
        let (taps, consumers) = make_taps(&tracks, &lost, &stop, sample_rate);
        let (tx, rx) = mpsc::channel();
        let st = status.clone();
        let lost2 = lost.clone();
        let thread = std::thread::Builder::new()
            .name("tp-recorder".into())
            .spawn(move || writer(rx, files, consumers, st, lost2, sample_rate, dir))
            .map_err(io::Error::other)?;
        Ok((Recording { tracks, sample_rate, stop, lost, tx, status, thread: Some(thread) }, taps))
    }

    pub fn is_active(&self) -> bool {
        self.status.lock().map(|s| s.active).unwrap_or(false)
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn status(&self) -> RecordingStatus {
        self.status.lock().map(|s| s.clone()).unwrap_or_default()
    }

    /// New taps for a restarted engine, writing on into the same files.
    pub fn reattach(&mut self) -> Box<RecTaps> {
        self.stop = Arc::new(AtomicBool::new(false));
        let (taps, consumers) = make_taps(&self.tracks, &self.lost, &self.stop, self.sample_rate);
        let _ = self.tx.send(WriterMsg::Attach(consumers));
        taps
    }

    /// End the recording; `why` is shown with it (None: stopped by the user).
    pub fn stop(&mut self, why: Option<String>) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.tx.send(WriterMsg::Stop(why));
    }

    /// Wait for the files to be finished.
    pub fn join(&mut self) {
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        self.stop(None);
        self.join();
    }
}

pub(crate) fn make_taps(tracks: &[TrackSpec], lost: &[Arc<AtomicU64>], stop: &Arc<AtomicBool>, sample_rate: u32) -> (Box<RecTaps>, Vec<Consumer<f32>>) {
    let cap = sample_rate as usize * 2 * RING_SECONDS;
    let mut taps = Vec::new();
    let mut consumers = Vec::new();
    for (t, lost) in tracks.iter().zip(lost) {
        let (prod, cons) = RingBuffer::new(cap);
        taps.push(RecTap { source: t.source, slot: None, prod, written: false, lost: lost.clone() });
        consumers.push(cons);
    }
    (Box::new(RecTaps { stop: stop.clone(), tracks: taps }), consumers)
}

/// `base/name`, or `base/name (2)`... if that exists.
fn unique_dir(base: &Path, name: &str) -> io::Result<PathBuf> {
    std::fs::create_dir_all(base)?;
    for i in 1..1000 {
        let dir = if i == 1 { base.join(name) } else { base.join(format!("{name} ({i})")) };
        match std::fs::create_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::other("couldn't make a folder for the recording"))
}

struct TrackFile {
    dir: PathBuf,
    stem: String,
    part: u32,
    rate: u32,
    format: RecordFormat,
    wav: Option<WavWriter<BufWriter<File>>>,
    /// Bytes of audio in earlier parts.
    done_bytes: u64,
}

impl TrackFile {
    fn create(dir: &Path, stem: &str, rate: u32, format: RecordFormat) -> io::Result<Self> {
        let mut t = Self { dir: dir.to_path_buf(), stem: stem.to_string(), part: 1, rate, format, wav: None, done_bytes: 0 };
        t.open()?;
        Ok(t)
    }

    fn file_name(&self) -> String {
        if self.part == 1 {
            format!("{}.wav", self.stem)
        } else {
            format!("{} (part {}).wav", self.stem, self.part)
        }
    }

    fn open(&mut self) -> io::Result<()> {
        let f = File::create(self.dir.join(self.file_name()))?;
        self.wav = Some(WavWriter::new(BufWriter::with_capacity(256 << 10, f), self.rate, self.format)?);
        Ok(())
    }

    fn write(&mut self, s: &[f32]) -> io::Result<()> {
        let Some(w) = self.wav.as_mut() else { return Ok(()) };
        w.write(s)?;
        if w.data_bytes() >= SPLIT_BYTES {
            let w = self.wav.take().expect("open");
            self.done_bytes += w.data_bytes();
            w.finish()?;
            self.part += 1;
            self.open()?;
        }
        Ok(())
    }

    fn bytes(&self) -> u64 {
        self.done_bytes + self.wav.as_ref().map_or(0, |w| w.data_bytes())
    }

    fn update(&mut self) -> io::Result<()> {
        match self.wav.as_mut() {
            Some(w) => w.update_header(),
            None => Ok(()),
        }
    }

    fn finish(&mut self) -> io::Result<()> {
        match self.wav.take() {
            Some(w) => {
                // Still counted in the stopped recording's sizes.
                self.done_bytes += w.data_bytes();
                w.finish().map(|_| ())
            }
            None => Ok(()),
        }
    }
}

fn drain(cons: &mut Consumer<f32>, file: &mut TrackFile) -> io::Result<usize> {
    let n = cons.slots() & !1;
    if n == 0 {
        return Ok(0);
    }
    let chunk = cons.read_chunk(n).map_err(io::Error::other)?;
    let (a, b) = chunk.as_slices();
    file.write(a)?;
    file.write(b)?;
    chunk.commit_all();
    Ok(n / 2)
}

fn writer(rx: Receiver<WriterMsg>, mut files: Vec<TrackFile>, mut cons: Vec<Consumer<f32>>, status: Arc<Mutex<RecordingStatus>>, lost: Vec<Arc<AtomicU64>>, rate: u32, dir: PathBuf) {
    // Frames written to the first track: the recording's length.
    let mut frames: u64 = 0;
    let mut last_header = Instant::now();
    let mut last_disk = Instant::now();
    let mut orphaned: Option<Instant> = None;
    let mut gaps = 0u32;
    let end = |files: &mut Vec<TrackFile>, cons: &mut Vec<Consumer<f32>>, frames: &mut u64, msg: Option<String>| {
        for (i, (c, f)) in cons.iter_mut().zip(files.iter_mut()).enumerate() {
            while let Ok(n) = drain(c, f) {
                if n == 0 {
                    break;
                }
                if i == 0 {
                    *frames += n as u64;
                }
            }
        }
        let mut err = None;
        for f in files.iter_mut() {
            if let Err(e) = f.finish() {
                err.get_or_insert(e.to_string());
            }
        }
        if let Ok(mut s) = status.lock() {
            s.active = false;
            s.seconds = *frames as f64 / rate as f64;
            s.files = files.iter().map(|f| RecordedFile { name: f.file_name(), bytes: f.bytes() }).collect();
            s.message = err.map(|e| format!("couldn't finish the files: {e}")).or(msg).or(s.message.take());
        }
    };
    loop {
        match rx.recv_timeout(Duration::from_millis(20)) {
            Ok(WriterMsg::Attach(new)) => {
                // Write out what the old rings still hold (it counts too).
                for (i, (c, f)) in cons.iter_mut().zip(files.iter_mut()).enumerate() {
                    while let Ok(n) = drain(c, f) {
                        if n == 0 {
                            break;
                        }
                        if i == 0 {
                            frames += n as u64;
                        }
                    }
                }
                cons = new;
                orphaned = None;
                gaps += 1;
                if let Ok(mut s) = status.lock() {
                    s.message = Some(format!("{gaps} short gap{} where the audio engine restarted", if gaps == 1 { "" } else { "s" }));
                }
            }
            Ok(WriterMsg::Stop(why)) => {
                // The mixer may still be writing its last block.
                std::thread::sleep(Duration::from_millis(100));
                end(&mut files, &mut cons, &mut frames, why);
                return;
            }
            Err(RecvTimeoutError::Disconnected) => {
                end(&mut files, &mut cons, &mut frames, None);
                return;
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
        let mut failed = None;
        for (i, (c, f)) in cons.iter_mut().zip(files.iter_mut()).enumerate() {
            match drain(c, f) {
                Ok(n) if i == 0 => frames += n as u64,
                Ok(_) => {}
                Err(e) => failed = Some(format!("stopped: couldn't write {}: {e}", f.file_name())),
            }
        }
        if failed.is_some() {
            end(&mut files, &mut cons, &mut frames, failed);
            return;
        }
        // The engine went away without stopping us: wait for a new one.
        if cons.iter().all(|c| c.is_abandoned() && c.is_empty()) {
            let since = *orphaned.get_or_insert_with(Instant::now);
            if since.elapsed() > REATTACH_WAIT {
                end(&mut files, &mut cons, &mut frames, Some("stopped: the audio engine stopped".into()));
                return;
            }
        }
        if last_header.elapsed() >= Duration::from_secs(1) {
            last_header = Instant::now();
            for f in files.iter_mut() {
                let _ = f.update();
            }
            if let Ok(mut s) = status.lock() {
                s.seconds = frames as f64 / rate as f64;
                s.files = files.iter().map(|f| RecordedFile { name: f.file_name(), bytes: f.bytes() }).collect();
                s.lost_ms = lost.iter().map(|l| l.load(Ordering::Relaxed)).max().unwrap_or(0) as f64 * 1000.0 / rate as f64;
            }
        }
        if last_disk.elapsed() >= Duration::from_secs(10) {
            last_disk = Instant::now();
            if free_bytes(&dir).is_some_and(|b| b < MIN_FREE_BYTES) {
                end(&mut files, &mut cons, &mut frames, Some("stopped: the disk is almost full".into()));
                return;
            }
        }
    }
}

/// Free space on the disk holding `path`.
fn free_bytes(path: &Path) -> Option<u64> {
    #[cfg(windows)]
    {
        use windows::core::HSTRING;
        use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
        // The nearest existing folder.
        let p = path.ancestors().find(|p| p.exists())?;
        let mut free = 0u64;
        unsafe { GetDiskFreeSpaceExW(&HSTRING::from(p.as_os_str()), Some(&mut free), None, None).ok()? };
        Some(free)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        None
    }
}

/// "2026-11-29 23.45.10": a folder name for a recording started now (local time).
pub fn folder_name_now() -> String {
    #[cfg(windows)]
    {
        let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
        format!("{:04}-{:02}-{:02} {:02}.{:02}.{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
    }
    #[cfg(not(windows))]
    {
        let s = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        format!("Recording {s}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn u32_at(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
    }

    #[test]
    fn wav_headers_and_samples() {
        // 24-bit PCM: 44-byte header, sizes patched, samples clamped.
        let mut w = WavWriter::new(Cursor::new(Vec::new()), 48_000, RecordFormat::Wav24).unwrap();
        w.write(&[0.5, -0.5, 2.0, -2.0, f32::NAN, 0.0]).unwrap();
        let b = w.finish().unwrap().into_inner();
        assert_eq!(&b[0..4], b"RIFF");
        assert_eq!(&b[8..16], b"WAVEfmt ");
        assert_eq!(u32_at(&b, 4) as usize, b.len() - 8);
        assert_eq!(u16::from_le_bytes([b[20], b[21]]), 1, "PCM");
        assert_eq!(u32_at(&b, 24), 48_000);
        assert_eq!(u32_at(&b, 28), 48_000 * 6, "bytes per second");
        assert_eq!(u16::from_le_bytes([b[34], b[35]]), 24);
        assert_eq!(&b[36..40], b"data");
        assert_eq!(u32_at(&b, 40), 18, "3 frames of 6 bytes");
        let s = |i: usize| i32::from_le_bytes([0, b[44 + 3 * i], b[45 + 3 * i], b[46 + 3 * i]]) >> 8;
        assert_eq!((s(0), s(1)), (4_194_304, -4_194_304), "half scale");
        assert_eq!((s(2), s(3)), (8_388_607, -8_388_607), "clamped");
        assert_eq!(s(4), 0, "NaN written as silence");
        // Float: fmt of 18 bytes plus a fact chunk with the frame count.
        let mut w = WavWriter::new(Cursor::new(Vec::new()), 96_000, RecordFormat::WavFloat).unwrap();
        w.write(&[0.25, -1.5, 0.0, 1.0]).unwrap();
        let b = w.finish().unwrap().into_inner();
        assert_eq!(u16::from_le_bytes([b[20], b[21]]), 3, "IEEE float");
        assert_eq!(u32_at(&b, 16), 18);
        assert_eq!(&b[38..42], b"fact");
        assert_eq!(u32_at(&b, 46), 2, "2 frames");
        assert_eq!(&b[50..54], b"data");
        assert_eq!(u32_at(&b, 54), 16);
        assert_eq!(f32::from_le_bytes(b[62..66].try_into().unwrap()), -1.5, "float keeps overs");
        assert_eq!(u32_at(&b, 4) as usize, b.len() - 8);
    }

    #[test]
    fn header_is_valid_while_still_writing() {
        let mut w = WavWriter::new(Cursor::new(Vec::new()), 48_000, RecordFormat::Wav24).unwrap();
        w.write(&[0.1; 200]).unwrap();
        w.update_header().unwrap();
        w.write(&[0.1; 100]).unwrap();
        let b = w.finish().unwrap().into_inner();
        assert_eq!(u32_at(&b, 40), 300 * 3);
        assert_eq!(b.len(), 44 + 900);
    }

    #[test]
    fn taps_keep_tracks_aligned() {
        let lost: Vec<Arc<AtomicU64>> = (0..3).map(|_| Arc::new(AtomicU64::new(0))).collect();
        let tracks = vec![
            TrackSpec { source: Target::Strip(10), name: "Mic".into() },
            TrackSpec { source: Target::Bus(20), name: "Main".into() },
            TrackSpec { source: Target::Strip(99), name: "Gone".into() },
        ];
        let (mut taps, mut cons) = make_taps(&tracks, &lost, &Arc::new(AtomicBool::new(false)), 1000);
        taps.resolve(&[5, 10], &[20]);
        for _ in 0..4 {
            taps.begin_block();
            taps.write(Owner::Strip(1), &[0.5; 20]);
            taps.write(Owner::Bus(0), &[0.25; 20]);
            taps.end_block(10);
        }
        // Each track has 40 frames; the missing strip got silence.
        let take = |c: &mut Consumer<f32>| { let n = c.slots(); let ch = c.read_chunk(n).unwrap(); let v: Vec<f32> = ch.into_iter().collect(); v };
        let (a, b, c) = (take(&mut cons[0]), take(&mut cons[1]), take(&mut cons[2]));
        assert_eq!((a.len(), b.len(), c.len()), (80, 80, 80));
        assert!(a.iter().all(|&x| x == 0.5) && b.iter().all(|&x| x == 0.25) && c.iter().all(|&x| x == 0.0));
        // A full ring loses the excess and counts it.
        for _ in 0..1000 {
            taps.begin_block();
            taps.end_block(10);
        }
        assert!(lost[0].load(Ordering::Relaxed) > 0);
    }

    fn test_dir(name: &str) -> PathBuf {
        // Inside the project's target folder, never elsewhere.
        let d = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/test-recordings").join(name);
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn records_files_and_reattaches() {
        let base = test_dir("records_files");
        let tracks = vec![TrackSpec { source: Target::Strip(1), name: "Mic: 1".into() }, TrackSpec { source: Target::Bus(2), name: "Mic: 1".into() }];
        let (mut rec, mut taps) = Recording::start(&base, "Take", tracks, 48_000, RecordFormat::Wav24).unwrap();
        taps.resolve(&[1], &[2]);
        let block = |taps: &mut RecTaps, v: f32| {
            taps.begin_block();
            taps.write(Owner::Strip(0), &[v; 960]);
            taps.write(Owner::Bus(0), &[-v; 960]);
            taps.end_block(480);
        };
        for _ in 0..50 {
            block(&mut taps, 0.5);
        }
        // The engine restarts: the old taps go, new ones continue the files.
        drop(taps);
        let mut taps = rec.reattach();
        taps.resolve(&[1], &[2]);
        for _ in 0..50 {
            block(&mut taps, 0.25);
        }
        std::thread::sleep(Duration::from_millis(100));
        rec.stop(None);
        rec.join();
        let st = rec.status();
        assert!(!st.active);
        assert!((st.seconds - 1.0).abs() < 1e-9, "100 blocks of 10 ms: {}", st.seconds);
        assert_eq!(st.files.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["Mic_ 1.wav", "Mic_ 1 (2).wav"], "names cleaned, made unique");
        assert!(st.files.iter().all(|f| f.bytes == 48_000 * 6), "sizes once stopped: {:?}", st.files);
        assert!(st.message.as_deref().unwrap_or("").contains("1 short gap"));
        let b = std::fs::read(Path::new(&st.folder).join("Mic_ 1.wav")).unwrap();
        assert_eq!(u32_at(&b, 40), 48_000 * 6, "one second of 24-bit stereo");
        assert_eq!(b.len(), 44 + 48_000 * 6);
        let s = |i: usize| i32::from_le_bytes([0, b[44 + 3 * i], b[45 + 3 * i], b[46 + 3 * i]]) >> 8;
        assert_eq!(s(0), 4_194_304);
        assert_eq!(s(2 * 48_000 - 2), 2_097_152, "after the gap, the new taps' audio");
        // A second recording into the same base gets its own folder.
        let (mut rec2, _t) = Recording::start(&base, "Take", vec![TrackSpec { source: Target::Strip(1), name: "x".into() }], 48_000, RecordFormat::WavFloat).unwrap();
        rec2.stop(None);
        rec2.join();
        assert!(rec2.status().folder.ends_with("Take (2)"));
        assert!(Recording::start(&base, "Empty", vec![], 48_000, RecordFormat::Wav24).is_err());
    }

    #[test]
    fn an_engine_that_never_comes_back_ends_the_recording() {
        let base = test_dir("orphaned");
        let (mut rec, taps) = Recording::start(&base, "Take", vec![TrackSpec { source: Target::Strip(1), name: "a".into() }], 48_000, RecordFormat::Wav24).unwrap();
        drop(taps);
        // Shortened for the test: poll until the writer gives up (10 s).
        let start = Instant::now();
        while rec.is_active() && start.elapsed() < Duration::from_secs(15) {
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(!rec.is_active());
        assert_eq!(rec.status().message.as_deref(), Some("stopped: the audio engine stopped"));
        rec.join();
    }
}
