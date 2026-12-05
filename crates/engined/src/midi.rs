//! MIDI controllers through Windows' MIDI functions (WinMM). An input is
//! open only while a mapping uses it, or every input while learning: an
//! open input is often unavailable to other apps. Its messages come to the
//! control loop as `Ctl::Midi`. An output with the same name as an open
//! input gets feedback (lights, motor faders, encoder rings); synthesizers
//! (such as Windows' own GS Wavetable Synth) are never opened, so nothing
//! can play notes.

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::Sender;
use std::sync::Arc;

use tidepool_proto::ipc::MidiPort;
use windows::Win32::Media::Audio::{
    midiInClose, midiInGetDevCapsW, midiInGetNumDevs, midiInOpen, midiInReset, midiInStart, midiInStop, midiOutClose, midiOutGetDevCapsW,
    midiOutGetNumDevs, midiOutOpen, midiOutReset, midiOutShortMsg, CALLBACK_FUNCTION, CALLBACK_NULL, HMIDIIN, HMIDIOUT, MIDIINCAPSW,
    MIDIOUTCAPSW,
};

use crate::server::Ctl;

/// A short message arrived (`MIM_DATA`).
const MIM_DATA: u32 = 0x3C3;
/// `MMSYSERR_ALLOCATED`: another app has the device.
const ALLOCATED: u32 = 4;
/// Output technologies that are synthesizers (they would play sound).
const SYNTHS: [u16; 6] = [2, 3, 4, 5, 6, 7];

fn name_of(sz: &[u16; 32]) -> String {
    let end = sz.iter().position(|c| *c == 0).unwrap_or(sz.len());
    String::from_utf16_lossy(&sz[..end]).trim().to_string()
}

/// The MIDI inputs and outputs (controllers, not synthesizers) Windows
/// lists now, by name, with their device numbers.
pub fn list() -> (Vec<(u32, String)>, Vec<(u32, String)>) {
    let mut ins = Vec::new();
    let mut outs = Vec::new();
    unsafe {
        for i in 0..midiInGetNumDevs() {
            let mut caps = MIDIINCAPSW::default();
            if midiInGetDevCapsW(i as usize, &mut caps, std::mem::size_of::<MIDIINCAPSW>() as u32) == 0 {
                let name = caps.szPname;
                ins.push((i, name_of(&name)));
            }
        }
        for i in 0..midiOutGetNumDevs() {
            let mut caps = MIDIOUTCAPSW::default();
            if midiOutGetDevCapsW(i as usize, &mut caps, std::mem::size_of::<MIDIOUTCAPSW>() as u32) == 0 {
                let (name, tech) = (caps.szPname, caps.wTechnology);
                if !SYNTHS.contains(&tech) {
                    push_output(&mut outs, i, name_of(&name));
                }
            }
        }
    }
    (ins, outs)
}

fn push_output(outs: &mut Vec<(u32, String)>, i: u32, name: String) {
    if !name.to_ascii_lowercase().contains("wavetable") {
        outs.push((i, name));
    }
}

/// A controller's input and output names often differ only by "IN"/"OUT"
/// ("MIDIIN2 (nanoKONTROL2)", "MIDIOUT2 (nanoKONTROL2)").
fn same_device(input: &str, output: &str) -> bool {
    let norm = |s: &str| {
        let mut u = s.to_uppercase().replace("MIDIIN", "MIDI").replace("MIDIOUT", "MIDI");
        for end in [" IN", " OUT", " INPUT", " OUTPUT"] {
            if let Some(stripped) = u.strip_suffix(end) {
                u = stripped.to_string();
            }
        }
        u
    };
    input == output || norm(input) == norm(output)
}

/// What the callback needs: where to send, and the input's name.
struct Ctx {
    tx: Sender<Ctl>,
    name: Arc<str>,
}

unsafe extern "system" fn on_midi(_h: HMIDIIN, msg: u32, instance: usize, param1: usize, _param2: usize) {
    if msg != MIM_DATA || instance == 0 {
        return;
    }
    let ctx = unsafe { &*(instance as *const Ctx) };
    let _ = ctx.tx.send(Ctl::Midi { device: ctx.name.clone(), msg: param1 as u32 });
}

struct InPort {
    name: String,
    handle: HMIDIIN,
    ctx: *mut Ctx,
}

struct OutPort {
    /// The input it belongs to.
    input: String,
    handle: HMIDIOUT,
}

pub struct MidiHub {
    tx: Sender<Ctl>,
    ins: Vec<InPort>,
    outs: Vec<OutPort>,
    /// The inputs and outputs as last listed.
    listed: (Vec<(u32, String)>, Vec<(u32, String)>),
    /// Inputs that couldn't be opened, and why.
    errors: HashMap<String, String>,
    /// The inputs wanted at the last sync.
    wanted: HashSet<String>,
}

impl MidiHub {
    pub fn new(tx: Sender<Ctl>) -> Self {
        Self { tx, ins: Vec::new(), outs: Vec::new(), listed: (Vec::new(), Vec::new()), errors: HashMap::new(), wanted: HashSet::new() }
    }

    /// Open the inputs named in `want` (and their outputs), close the
    /// others. `relist`: ask Windows for the devices again first (a
    /// controller plugged in or out); if the list changed, everything is
    /// reopened. Returns whether anything changed. The second value lists
    /// the outputs opened now (their feedback must be sent again).
    pub fn sync(&mut self, want: &HashSet<String>, relist: bool) -> (bool, Vec<String>) {
        let mut changed = false;
        if relist || self.listed.0.is_empty() && self.listed.1.is_empty() {
            let now = list();
            if now != self.listed {
                self.close_all();
                self.listed = now;
                changed = true;
            }
        }
        if !changed && *want == self.wanted {
            return (false, Vec::new());
        }
        self.wanted = want.clone();
        // Close what isn't wanted (or no longer listed).
        let keep: Vec<bool> = self.ins.iter().map(|p| want.contains(&p.name) && self.listed.0.iter().any(|(_, n)| *n == p.name)).collect();
        let mut i = 0;
        self.ins.retain_mut(|p| {
            let k = keep[i];
            i += 1;
            if !k {
                close_in(p);
                changed = true;
            }
            k
        });
        let open_ins: HashSet<String> = self.ins.iter().map(|p| p.name.clone()).collect();
        self.outs.retain_mut(|o| {
            let k = open_ins.contains(&o.input);
            if !k {
                close_out(o);
            }
            k
        });
        self.errors.retain(|n, _| want.contains(n));
        // Open what's wanted.
        let mut opened_outs = Vec::new();
        for (id, name) in self.listed.0.clone() {
            if !want.contains(&name) || open_ins.contains(&name) {
                continue;
            }
            let ctx = Box::into_raw(Box::new(Ctx { tx: self.tx.clone(), name: name.as_str().into() }));
            let mut h = HMIDIIN::default();
            let r = unsafe { midiInOpen(&mut h, id, Some(on_midi as *const () as usize), Some(ctx as usize), CALLBACK_FUNCTION) };
            if r != 0 {
                drop(unsafe { Box::from_raw(ctx) });
                let why = if r == ALLOCATED { "another app is using it".to_string() } else { format!("Windows couldn't open it (error {r})") };
                crate::warn!("MIDI: {name}: {why}");
                self.errors.insert(name.clone(), why);
                changed = true;
                continue;
            }
            unsafe {
                midiInStart(h);
            }
            crate::info!("MIDI: opened {name}");
            self.errors.remove(&name);
            self.ins.push(InPort { name: name.clone(), handle: h, ctx });
            changed = true;
            // Its output, for feedback (not having one is fine).
            if let Some((oid, oname)) = self.listed.1.iter().find(|(_, o)| same_device(&name, o)).cloned() {
                let mut ho = HMIDIOUT::default();
                if unsafe { midiOutOpen(&mut ho, oid, None, None, CALLBACK_NULL) } == 0 {
                    crate::info!("MIDI: feedback to {oname}");
                    self.outs.push(OutPort { input: name.clone(), handle: ho });
                    opened_outs.push(name.clone());
                }
            }
        }
        (changed, opened_outs)
    }

    /// The inputs Windows lists (asked for the first time if needed).
    pub fn input_names(&mut self) -> Vec<String> {
        if self.listed.0.is_empty() && self.listed.1.is_empty() {
            self.listed = list();
        }
        self.listed.0.iter().map(|(_, n)| n.clone()).collect()
    }

    /// Send a message to the output that belongs to input `device`.
    pub fn send(&self, device: &str, msg: u32) {
        if let Some(o) = self.outs.iter().find(|o| o.input == device) {
            unsafe {
                midiOutShortMsg(o.handle, msg);
            }
        }
    }

    pub fn has_output(&self, device: &str) -> bool {
        self.outs.iter().any(|o| o.input == device)
    }

    pub fn has_outputs(&self) -> bool {
        !self.outs.is_empty()
    }

    pub fn open_count(&self) -> usize {
        self.ins.len()
    }

    pub fn is_open(&self, device: &str) -> bool {
        self.ins.iter().any(|p| p.name == device)
    }

    /// The listed inputs and outputs, with what's open and what failed.
    pub fn ports(&mut self) -> (Vec<MidiPort>, Vec<MidiPort>) {
        if self.listed.0.is_empty() && self.listed.1.is_empty() {
            self.listed = list();
        }
        let ins = self.listed.0.iter().map(|(_, n)| MidiPort { name: n.clone(), open: self.is_open(n), error: self.errors.get(n).cloned() }).collect();
        let outs = self.listed.1.iter().map(|(_, n)| MidiPort { name: n.clone(), open: self.outs.iter().any(|o| same_device(&o.input, n)), error: None }).collect();
        (ins, outs)
    }

    pub fn close_all(&mut self) {
        for p in &mut self.ins {
            close_in(p);
        }
        self.ins.clear();
        for o in &mut self.outs {
            close_out(o);
        }
        self.outs.clear();
        self.wanted.clear();
    }
}

fn close_in(p: &mut InPort) {
    unsafe {
        midiInStop(p.handle);
        midiInReset(p.handle);
        midiInClose(p.handle);
        // No callbacks after closing: the context can go.
        drop(Box::from_raw(p.ctx));
    }
    p.ctx = std::ptr::null_mut();
    crate::info!("MIDI: closed {}", p.name);
}

fn close_out(o: &mut OutPort) {
    unsafe {
        midiOutReset(o.handle);
        midiOutClose(o.handle);
    }
}

impl Drop for MidiHub {
    fn drop(&mut self) {
        self.close_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inputs_find_their_outputs() {
        assert!(same_device("nanoKONTROL2", "nanoKONTROL2"));
        assert!(same_device("MIDIIN2 (nanoKONTROL2)", "MIDIOUT2 (nanoKONTROL2)"));
        assert!(same_device("Launchkey MK3 MIDI In", "Launchkey MK3 MIDI Out"));
        assert!(!same_device("nanoKONTROL2", "X-Touch"));
        assert!(!same_device("MIDIIN2 (nanoKONTROL2)", "MIDIOUT3 (nanoKONTROL2)"));
    }

    /// Lists what Windows has (opens nothing). Synthesizers never appear
    /// as outputs.
    #[test]
    fn listing_leaves_out_synthesizers() {
        let (_ins, outs) = list();
        assert!(outs.iter().all(|(_, n)| !n.to_ascii_lowercase().contains("wavetable")), "{outs:?}");
    }
}
