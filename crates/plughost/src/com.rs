//! The host-side COM objects a VST3 plugin talks to: the host application,
//! the component handler (edits from the plugin's own window), a memory
//! stream for state, parameter change queues for `process`, and messages
//! with attribute lists (plugins with a separate controller use them).

#![allow(non_snake_case)]

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::{c_char, c_void, CStr};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};

use vst3::Steinberg::Vst::*;
use vst3::Steinberg::*;
use vst3::{Class, ComPtr, ComWrapper, Interface};

pub fn copy_wstring(src: &str, dst: &mut [TChar]) {
    let mut len = 0;
    for (s, d) in src.encode_utf16().zip(dst.iter_mut()) {
        *d = s as TChar;
        len += 1;
    }
    if len < dst.len() {
        dst[len] = 0;
    } else if let Some(last) = dst.last_mut() {
        *last = 0;
    }
}

pub fn from_wstring(src: &[TChar]) -> String {
    let end = src.iter().position(|&c| c == 0).unwrap_or(src.len());
    String::from_utf16_lossy(&src[..end].iter().map(|&c| c as u16).collect::<Vec<_>>())
}

pub fn from_cstring(src: &[c_char]) -> String {
    let end = src.iter().position(|&c| c == 0).unwrap_or(src.len());
    String::from_utf8_lossy(&src[..end].iter().map(|&c| c as u8).collect::<Vec<_>>()).into_owned()
}

/// Class ids are written as their 16 bytes in memory order, in hex.
pub fn tuid_hex(t: &TUID) -> String {
    t.iter().map(|b| format!("{:02X}", *b as u8)).collect()
}

pub fn hex_tuid(s: &str) -> Option<TUID> {
    if s.len() != 32 {
        return None;
    }
    let mut t: TUID = [0; 16];
    for (i, b) in t.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).ok()? as c_char;
    }
    Some(t)
}

unsafe fn iid_eq(iid: *const TUID, want: &[u8; 16]) -> bool {
    !iid.is_null() && (*iid).map(|b| b as u8) == *want
}

// ---------------- Memory stream (state) ----------------

pub struct MemoryStream {
    data: RefCell<Vec<u8>>,
    pos: Cell<usize>,
}

impl Class for MemoryStream {
    type Interfaces = (IBStream,);
}

impl MemoryStream {
    pub fn new(data: Vec<u8>) -> ComWrapper<MemoryStream> {
        ComWrapper::new(MemoryStream { data: RefCell::new(data), pos: Cell::new(0) })
    }

    pub fn bytes(&self) -> Vec<u8> {
        self.data.borrow().clone()
    }
}

impl IBStreamTrait for MemoryStream {
    unsafe fn read(&self, buffer: *mut c_void, num_bytes: int32, num_read: *mut int32) -> tresult {
        let data = self.data.borrow();
        let pos = self.pos.get().min(data.len());
        let n = (num_bytes.max(0) as usize).min(data.len() - pos);
        if n > 0 {
            std::ptr::copy_nonoverlapping(data.as_ptr().add(pos), buffer as *mut u8, n);
        }
        self.pos.set(pos + n);
        if !num_read.is_null() {
            *num_read = n as int32;
        }
        kResultOk
    }

    unsafe fn write(&self, buffer: *mut c_void, num_bytes: int32, num_written: *mut int32) -> tresult {
        let n = num_bytes.max(0) as usize;
        let mut data = self.data.borrow_mut();
        let pos = self.pos.get();
        if data.len() < pos + n {
            data.resize(pos + n, 0);
        }
        if n > 0 {
            std::ptr::copy_nonoverlapping(buffer as *const u8, data.as_mut_ptr().add(pos), n);
        }
        self.pos.set(pos + n);
        if !num_written.is_null() {
            *num_written = n as int32;
        }
        kResultOk
    }

    unsafe fn seek(&self, pos: int64, mode: int32, result: *mut int64) -> tresult {
        let len = self.data.borrow().len() as i64;
        let base = match mode as u32 {
            m if m == IBStream_::IStreamSeekMode_::kIBSeekSet as u32 => 0,
            m if m == IBStream_::IStreamSeekMode_::kIBSeekCur as u32 => self.pos.get() as i64,
            _ => len,
        };
        let new = (base + pos).max(0) as usize;
        self.pos.set(new);
        if !result.is_null() {
            *result = new as int64;
        }
        kResultOk
    }

    unsafe fn tell(&self, pos: *mut int64) -> tresult {
        if !pos.is_null() {
            *pos = self.pos.get() as int64;
        }
        kResultOk
    }
}

// ---------------- Parameter changes for process() ----------------

pub struct ParamQueue {
    id: ParamID,
    points: Vec<(int32, ParamValue)>,
}

impl Class for ParamQueue {
    type Interfaces = (IParamValueQueue,);
}

impl IParamValueQueueTrait for ParamQueue {
    unsafe fn getParameterId(&self) -> ParamID {
        self.id
    }
    unsafe fn getPointCount(&self) -> int32 {
        self.points.len() as int32
    }
    unsafe fn getPoint(&self, index: int32, sample_offset: *mut int32, value: *mut ParamValue) -> tresult {
        match self.points.get(index as usize) {
            Some(&(o, v)) => {
                *sample_offset = o;
                *value = v;
                kResultTrue
            }
            None => kResultFalse,
        }
    }
    unsafe fn addPoint(&self, _sample_offset: int32, _value: ParamValue, _index: *mut int32) -> tresult {
        kResultFalse
    }
}

pub struct ParamChanges {
    queues: Vec<ComPtr<IParamValueQueue>>,
}

impl Class for ParamChanges {
    type Interfaces = (IParameterChanges,);
}

impl ParamChanges {
    /// One queue per parameter, holding its latest value at offset 0.
    pub fn new(changes: &[(u32, f64)]) -> ComWrapper<ParamChanges> {
        let mut latest: Vec<(u32, f64)> = Vec::new();
        for &(id, v) in changes {
            match latest.iter_mut().find(|(i, _)| *i == id) {
                Some(e) => e.1 = v,
                None => latest.push((id, v)),
            }
        }
        let queues = latest.into_iter().filter_map(|(id, v)| ComWrapper::new(ParamQueue { id, points: vec![(0, v)] }).to_com_ptr::<IParamValueQueue>()).collect();
        ComWrapper::new(ParamChanges { queues })
    }
}

impl IParameterChangesTrait for ParamChanges {
    unsafe fn getParameterCount(&self) -> int32 {
        self.queues.len() as int32
    }
    unsafe fn getParameterData(&self, index: int32) -> *mut IParamValueQueue {
        self.queues.get(index as usize).map_or(std::ptr::null_mut(), |q| q.as_ptr())
    }
    unsafe fn addParameterData(&self, _id: *const ParamID, _index: *mut int32) -> *mut IParamValueQueue {
        std::ptr::null_mut()
    }
}

// ---------------- Messages and attribute lists ----------------

#[derive(Clone)]
enum Attr {
    Int(i64),
    Float(f64),
    Str(Vec<TChar>),
    Bin(Vec<u8>),
}

pub struct AttributeList {
    attrs: RefCell<HashMap<String, Attr>>,
}

impl Class for AttributeList {
    type Interfaces = (IAttributeList,);
}

unsafe fn attr_key(id: IAttrID) -> String {
    if id.is_null() {
        String::new()
    } else {
        CStr::from_ptr(id).to_string_lossy().into_owned()
    }
}

impl IAttributeListTrait for AttributeList {
    unsafe fn setInt(&self, id: IAttrID, value: int64) -> tresult {
        self.attrs.borrow_mut().insert(attr_key(id), Attr::Int(value));
        kResultOk
    }
    unsafe fn getInt(&self, id: IAttrID, value: *mut int64) -> tresult {
        match self.attrs.borrow().get(&attr_key(id)) {
            Some(Attr::Int(v)) => {
                *value = *v;
                kResultOk
            }
            _ => kResultFalse,
        }
    }
    unsafe fn setFloat(&self, id: IAttrID, value: f64) -> tresult {
        self.attrs.borrow_mut().insert(attr_key(id), Attr::Float(value));
        kResultOk
    }
    unsafe fn getFloat(&self, id: IAttrID, value: *mut f64) -> tresult {
        match self.attrs.borrow().get(&attr_key(id)) {
            Some(Attr::Float(v)) => {
                *value = *v;
                kResultOk
            }
            _ => kResultFalse,
        }
    }
    unsafe fn setString(&self, id: IAttrID, string: *const TChar) -> tresult {
        let mut s = Vec::new();
        if !string.is_null() {
            let mut i = 0;
            while *string.add(i) != 0 {
                s.push(*string.add(i));
                i += 1;
            }
        }
        self.attrs.borrow_mut().insert(attr_key(id), Attr::Str(s));
        kResultOk
    }
    unsafe fn getString(&self, id: IAttrID, string: *mut TChar, size_in_bytes: uint32) -> tresult {
        match self.attrs.borrow().get(&attr_key(id)) {
            Some(Attr::Str(s)) => {
                let cap = size_in_bytes as usize / std::mem::size_of::<TChar>();
                if cap == 0 {
                    return kResultFalse;
                }
                let n = s.len().min(cap - 1);
                std::ptr::copy_nonoverlapping(s.as_ptr(), string, n);
                *string.add(n) = 0;
                kResultOk
            }
            _ => kResultFalse,
        }
    }
    unsafe fn setBinary(&self, id: IAttrID, data: *const c_void, size_in_bytes: uint32) -> tresult {
        let bytes = if data.is_null() { Vec::new() } else { std::slice::from_raw_parts(data as *const u8, size_in_bytes as usize).to_vec() };
        self.attrs.borrow_mut().insert(attr_key(id), Attr::Bin(bytes));
        kResultOk
    }
    unsafe fn getBinary(&self, id: IAttrID, data: *mut *const c_void, size_in_bytes: *mut uint32) -> tresult {
        match self.attrs.borrow().get(&attr_key(id)) {
            Some(Attr::Bin(b)) => {
                // Valid while the list lives (the plugin's use is immediate).
                *data = b.as_ptr() as *const c_void;
                *size_in_bytes = b.len() as uint32;
                kResultOk
            }
            _ => kResultFalse,
        }
    }
}

pub struct Message {
    id: RefCell<Vec<u8>>,
    attrs: ComPtr<IAttributeList>,
}

impl Class for Message {
    type Interfaces = (IMessage,);
}

impl IMessageTrait for Message {
    unsafe fn getMessageID(&self) -> FIDString {
        self.id.borrow().as_ptr() as FIDString
    }
    unsafe fn setMessageID(&self, id: FIDString) {
        let mut v = if id.is_null() { Vec::new() } else { CStr::from_ptr(id).to_bytes().to_vec() };
        v.push(0);
        *self.id.borrow_mut() = v;
    }
    unsafe fn getAttributes(&self) -> *mut IAttributeList {
        self.attrs.as_ptr()
    }
}

fn new_attribute_list() -> Option<ComPtr<IAttributeList>> {
    ComWrapper::new(AttributeList { attrs: RefCell::new(HashMap::new()) }).to_com_ptr::<IAttributeList>()
}

// ---------------- Host application ----------------

pub struct HostApp;

impl Class for HostApp {
    type Interfaces = (IHostApplication,);
}

impl IHostApplicationTrait for HostApp {
    unsafe fn getName(&self, name: *mut String128) -> tresult {
        copy_wstring("Tidepool", &mut *name);
        kResultOk
    }
    unsafe fn createInstance(&self, cid: *mut TUID, iid: *mut TUID, obj: *mut *mut c_void) -> tresult {
        let want = |t: &[u8; 16]| iid_eq(cid, t) || iid_eq(iid, t);
        let made: Option<ComPtr<FUnknown>> = if want(&IMessage::IID) {
            new_attribute_list().and_then(|attrs| ComWrapper::new(Message { id: RefCell::new(vec![0]), attrs }).to_com_ptr::<FUnknown>())
        } else if want(&IAttributeList::IID) {
            new_attribute_list().and_then(|a| a.cast::<FUnknown>())
        } else {
            None
        };
        match made {
            Some(m) => {
                let p = m.as_ptr();
                ((*(*p).vtbl).queryInterface)(p, iid, obj)
            }
            None => {
                *obj = std::ptr::null_mut();
                kNoInterface
            }
        }
    }
}

// ---------------- Component handler ----------------

/// What the plugin tells the host from its controller (edits in its own
/// window, a changed latency).
pub enum HandlerEvent {
    Edit(u32, f64),
    Restart(i32),
}

pub struct Handler {
    /// Edits for the processor's next `process` call.
    pub edits: Arc<Mutex<Vec<(u32, f64)>>>,
    pub events: Sender<HandlerEvent>,
}

impl Class for Handler {
    type Interfaces = (IComponentHandler,);
}

impl IComponentHandlerTrait for Handler {
    unsafe fn beginEdit(&self, _id: ParamID) -> tresult {
        kResultOk
    }
    unsafe fn performEdit(&self, id: ParamID, value: ParamValue) -> tresult {
        if let Ok(mut e) = self.edits.lock() {
            e.push((id, value));
        }
        let _ = self.events.send(HandlerEvent::Edit(id, value));
        kResultOk
    }
    unsafe fn endEdit(&self, _id: ParamID) -> tresult {
        kResultOk
    }
    unsafe fn restartComponent(&self, flags: int32) -> tresult {
        let _ = self.events.send(HandlerEvent::Restart(flags));
        kResultOk
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn class_ids_and_streams() {
        let t = tidepool_vst3_test::PROCESSOR_CID;
        let hex = tuid_hex(&t);
        assert_eq!(hex.len(), 32);
        assert_eq!(hex_tuid(&hex), Some(t));
        assert_eq!(hex_tuid("zz"), None);
        let s = MemoryStream::new(Vec::new());
        let p = s.to_com_ptr::<IBStream>().unwrap();
        unsafe {
            let mut n = 0;
            let mut data = [1u8, 2, 3, 4];
            p.write(data.as_mut_ptr() as *mut c_void, 4, &mut n);
            assert_eq!(n, 4);
            let mut pos = 0;
            p.seek(1, IBStream_::IStreamSeekMode_::kIBSeekSet as i32, &mut pos);
            let mut out = [0u8; 8];
            p.read(out.as_mut_ptr() as *mut c_void, 8, &mut n);
            assert_eq!((n, &out[..3]), (3, &[2u8, 3, 4][..]));
        }
        assert_eq!(s.bytes(), vec![1, 2, 3, 4]);
    }
}
