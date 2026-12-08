//! Windows named-pipe transport for the engine's local API.
//!
//! Uses overlapped I/O so one thread can block reading while another writes
//! on the same pipe (with synchronous handles Windows serializes the two,
//! which would stall meter updates behind a pending read).
//!
//! Security:
//! - The pipe's DACL grants access only to the current user and SYSTEM.
//!   Lower-integrity processes (browser sandboxes) and AppContainers can't
//!   open it.
//! - Remote (network) clients are rejected.
//! - The server creates the first instance with FILE_FLAG_FIRST_PIPE_INSTANCE,
//!   so a second engine (or an impostor squatting on the name) is detected.
//! - Clients connect with SECURITY_IDENTIFICATION so a fake server can't
//!   impersonate them.

use std::io::{self, Read, Write};
use std::sync::Arc;

use windows::core::{HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, LocalFree, ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED,
    ERROR_SEM_TIMEOUT, GENERIC_READ, GENERIC_WRITE, HANDLE, HLOCAL,
};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{
    GetTokenInformation, TokenUser, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FILE_FLAGS_AND_ATTRIBUTES,
    FILE_SHARE_NONE, OPEN_EXISTING, PIPE_ACCESS_DUPLEX, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientProcessId, WaitNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS,
    PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};
use windows::Win32::System::Threading::{CreateEventW, GetCurrentProcess, OpenProcessToken};
use windows::Win32::System::IO::{GetOverlappedResult, OVERLAPPED};

fn win_err(e: windows::core::Error) -> io::Error {
    let code = e.code().0 as u32;
    // HRESULT_FROM_WIN32 values carry the Win32 code in the low 16 bits.
    if code & 0xFFFF_0000 == 0x8007_0000 {
        io::Error::from_raw_os_error((code & 0xFFFF) as i32)
    } else {
        io::Error::other(e)
    }
}

/// One connected pipe end (server or client side).
pub struct Pipe {
    h: HANDLE,
}

// The handle is used with overlapped I/O; each operation has its own
// OVERLAPPED and event, so concurrent use from two threads is safe.
unsafe impl Send for Pipe {}
unsafe impl Sync for Pipe {}

impl Drop for Pipe {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.h);
        }
    }
}

struct Event(HANDLE);
impl Drop for Event {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

impl Pipe {
    fn run_overlapped(&self, op: impl FnOnce(*mut OVERLAPPED) -> windows::core::Result<()>) -> io::Result<u32> {
        let ev = Event(unsafe { CreateEventW(None, true, false, PCWSTR::null()) }.map_err(win_err)?);
        let mut ov = OVERLAPPED { hEvent: ev.0, ..Default::default() };
        match op(&mut ov) {
            Ok(()) => {}
            Err(e) if e.code() == ERROR_IO_PENDING.to_hresult() => {}
            Err(e) => return Err(win_err(e)),
        }
        let mut n = 0u32;
        unsafe { GetOverlappedResult(self.h, &ov, &mut n, true) }.map_err(win_err)?;
        Ok(n)
    }

    pub fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        let h = self.h;
        match self.run_overlapped(|ov| unsafe { ReadFile(h, Some(buf), None, Some(ov)) }) {
            Ok(n) => Ok(n as usize),
            Err(e) if e.raw_os_error() == Some(ERROR_BROKEN_PIPE.0 as i32) => Ok(0),
            Err(e) => Err(e),
        }
    }

    pub fn write(&self, buf: &[u8]) -> io::Result<usize> {
        let h = self.h;
        self.run_overlapped(|ov| unsafe { WriteFile(h, Some(buf), None, Some(ov)) }).map(|n| n as usize)
    }

    /// Server side: the process id of the connected client.
    pub fn client_pid(&self) -> Option<u32> {
        let mut pid = 0u32;
        unsafe { GetNamedPipeClientProcessId(self.h, &mut pid) }.ok().map(|_| pid).filter(|&p| p != 0)
    }

    /// Server side: end the connection now. A read waiting on another
    /// thread returns, and the client sees the pipe close.
    pub fn disconnect(&self) {
        let _ = unsafe { DisconnectNamedPipe(self.h) };
    }

    /// Whether a server has the pipe `name` open, without connecting to it
    /// (a connection would reach the server as a client). Busy counts as
    /// open; any other failure as not.
    pub fn exists(name: &str) -> bool {
        let wname = HSTRING::from(name);
        unsafe { WaitNamedPipeW(&wname, 1).as_bool() || GetLastError() == ERROR_SEM_TIMEOUT }
    }

    /// Connect to a server. Waits up to `timeout_ms` if all instances are busy.
    pub fn connect(name: &str, timeout_ms: u32) -> io::Result<Pipe> {
        let wname = HSTRING::from(name);
        loop {
            let r = unsafe {
                CreateFileW(
                    &wname,
                    (GENERIC_READ | GENERIC_WRITE).0,
                    FILE_SHARE_NONE,
                    None,
                    OPEN_EXISTING,
                    FILE_FLAG_OVERLAPPED | FILE_FLAGS_AND_ATTRIBUTES(SECURITY_SQOS_PRESENT.0 | SECURITY_IDENTIFICATION.0),
                    None,
                )
            };
            match r {
                Ok(h) => return Ok(Pipe { h }),
                Err(e) if e.code() == ERROR_PIPE_BUSY.to_hresult() => {
                    if !unsafe { WaitNamedPipeW(&wname, timeout_ms) }.as_bool() {
                        return Err(io::Error::new(io::ErrorKind::TimedOut, "engine pipe busy"));
                    }
                }
                Err(e) => return Err(win_err(e)),
            }
        }
    }
}

/// `Read`/`Write` adapter over a shared pipe, so a reader thread and a writer
/// thread can each hold one.
#[derive(Clone)]
pub struct PipeStream(pub Arc<Pipe>);

impl Read for PipeStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}

impl Write for PipeStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// SDDL string granting full access to the current user and SYSTEM only.
fn owner_only_sddl() -> io::Result<String> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).map_err(win_err)?;
        let mut len = 0u32;
        let _ = GetTokenInformation(token, TokenUser, None, 0, &mut len);
        let mut buf = vec![0u8; len as usize];
        let r = GetTokenInformation(token, TokenUser, Some(buf.as_mut_ptr() as *mut _), len, &mut len);
        let _ = CloseHandle(token);
        r.map_err(win_err)?;
        let user = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut sid_str = PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut sid_str).map_err(win_err)?;
        let sid = sid_str.to_string().map_err(io::Error::other)?;
        let _ = LocalFree(Some(HLOCAL(sid_str.0 as _)));
        // P = protected (no inherited ACEs). GA = generic all.
        Ok(format!("D:P(A;;GA;;;{sid})(A;;GA;;;SY)"))
    }
}

/// Owns the pipe's security descriptor and creates server instances.
pub struct PipeServer {
    name: HSTRING,
    sd: PSECURITY_DESCRIPTOR,
    first: bool,
}

unsafe impl Send for PipeServer {}

impl Drop for PipeServer {
    fn drop(&mut self) {
        unsafe {
            let _ = LocalFree(Some(HLOCAL(self.sd.0)));
        }
    }
}

impl PipeServer {
    pub fn new(name: &str) -> io::Result<Self> {
        let sddl = HSTRING::from(owner_only_sddl()?);
        let mut sd = PSECURITY_DESCRIPTOR::default();
        unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(&sddl, SDDL_REVISION_1, &mut sd, None) }
            .map_err(win_err)?;
        Ok(Self { name: HSTRING::from(name), sd, first: true })
    }

    /// Create a pipe instance and wait for a client to connect.
    ///
    /// The first call fails with `AddrInUse` if another process already owns
    /// the pipe name (i.e. an engine is already running).
    pub fn accept(&mut self) -> io::Result<Pipe> {
        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.sd.0,
            bInheritHandle: false.into(),
        };
        let mut open_mode = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED;
        if self.first {
            open_mode |= FILE_FLAG_FIRST_PIPE_INSTANCE;
        }
        let h = unsafe {
            CreateNamedPipeW(
                &self.name,
                open_mode,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_UNLIMITED_INSTANCES,
                64 * 1024,
                64 * 1024,
                0,
                Some(&sa),
            )
        };
        if h.is_invalid() {
            let e = io::Error::last_os_error();
            if self.first && e.raw_os_error() == Some(5) {
                return Err(io::Error::new(io::ErrorKind::AddrInUse, "another engine instance owns the pipe"));
            }
            return Err(e);
        }
        self.first = false;
        let pipe = Pipe { h };
        match pipe.run_overlapped(|ov| unsafe { ConnectNamedPipe(h, Some(ov)) }) {
            Ok(_) => Ok(pipe),
            // Client connected between create and connect: that's success.
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_CONNECTED.0 as i32) => Ok(pipe),
            Err(e) => Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn exists_sees_a_server_without_connecting() {
        let name = format!(r"\\.\pipe\tidepool-test-exists-{}", std::process::id());
        assert!(!Pipe::exists(&name), "no server yet");
        let server_name = name.clone();
        let server = std::thread::spawn(move || {
            let mut s = PipeServer::new(&server_name).expect("server");
            s.accept().expect("a client")
        });
        let t0 = Instant::now();
        while !Pipe::exists(&name) {
            assert!(t0.elapsed() < Duration::from_secs(5), "the server's pipe never showed");
            std::thread::sleep(Duration::from_millis(10));
        }
        std::thread::sleep(Duration::from_millis(100));
        assert!(!server.is_finished(), "asking connected nobody");
        let client = Pipe::connect(&name, 1000).expect("connect");
        let served = server.join().expect("server thread");
        drop(served);
        drop(client);
        assert!(!Pipe::exists(&name), "gone with its server");
    }
}
