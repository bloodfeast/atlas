#![allow(unsafe_code)]

//! The hook socket on Windows: a named pipe, `\\.\pipe\atlas-hook-<folder
//! hash>-<server pid>`, for the server whose marker sits in the data
//! folder's `live-servers` folder.
//!
//! - The pipe's DACL grants the creating user's SID alone, so the kernel
//!   refuses every other account; remote clients are refused too
//!   (`PIPE_REJECT_REMOTE_CLIENTS`), and the first instance is made with
//!   `FILE_FLAG_FIRST_PIPE_INSTANCE`, so a process that made the name first
//!   is found out (the server then has no pipe, and its hooks run in their own
//!   processes).
//! - The hook checks the pipe's server is the pid its marker names before it
//!   sends anything.
//! - Both ends use overlapped I/O, so a read or a write can time out
//!   ([`Pipe`]): a synchronous pipe has no timeout.
//! - The server's peer check reads the pipe client's process id
//!   (`GetNamedPipeClientProcessId`).
//!
//! Chosen over `AF_UNIX` on Windows: std has no Unix socket there yet
//! (unstable), so that would need a Winsock binding all the same, and the
//! peer process id of an `AF_UNIX` connection is read by an ioctl that older
//! Windows 10 builds lack; the pipe's peer pid and DACL have been there since
//! Vista. The bindings are owned `extern "system"` declarations, as the
//! rest of the crate's (no `windows-sys` dependency).

use std::ffi::c_void;
use std::io::{self, Read, Write};
use std::path::Path;
use std::time::Duration;

use super::Conn;

type Handle = *mut c_void;

const INVALID_HANDLE: Handle = -1isize as Handle;
const INFINITE: u32 = 0xFFFF_FFFF;

const PIPE_ACCESS_DUPLEX: u32 = 3;
const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
const FILE_FLAG_FIRST_PIPE_INSTANCE: u32 = 0x0008_0000;
const PIPE_REJECT_REMOTE_CLIENTS: u32 = 8;
const PIPE_UNLIMITED_INSTANCES: u32 = 255;
const PIPE_BUFFER: u32 = 64 << 10;

const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const OPEN_EXISTING: u32 = 3;
const SECURITY_SQOS_PRESENT: u32 = 0x0010_0000;
const SECURITY_IDENTIFICATION: u32 = 0x0001_0000;

const ERROR_BROKEN_PIPE: u32 = 109;
const ERROR_PIPE_BUSY: u32 = 231;
const ERROR_NO_DATA: u32 = 232;
const ERROR_PIPE_NOT_CONNECTED: u32 = 233;
const ERROR_PIPE_CONNECTED: u32 = 535;
const ERROR_OPERATION_ABORTED: u32 = 995;
const ERROR_IO_PENDING: u32 = 997;
const WAIT_OBJECT_0: u32 = 0;

const TOKEN_QUERY: u32 = 8;
const TOKEN_USER: u32 = 1;
const SDDL_REVISION_1: u32 = 1;
const SE_FILE_OBJECT: u32 = 1;
const OWNER_SECURITY_INFORMATION: u32 = 1;

#[repr(C)]
struct Overlapped {
    internal: usize,
    internal_high: usize,
    offset: [u32; 2],
    event: Handle,
}

impl Overlapped {
    fn on(event: Handle) -> Self {
        Overlapped { internal: 0, internal_high: 0, offset: [0; 2], event }
    }
}

#[repr(C)]
struct SecurityAttributes {
    length: u32,
    descriptor: *mut c_void,
    inherit: i32,
}

#[link(name = "kernel32")]
extern "system" {
    fn CreateNamedPipeW(name: *const u16, open: u32, mode: u32, max: u32, out: u32, inn: u32, timeout: u32, sa: *mut SecurityAttributes) -> Handle;
    fn ConnectNamedPipe(h: Handle, ov: *mut Overlapped) -> i32;
    fn DisconnectNamedPipe(h: Handle) -> i32;
    fn FlushFileBuffers(h: Handle) -> i32;
    fn CreateEventW(sa: *mut c_void, manual: i32, initial: i32, name: *const u16) -> Handle;
    fn SetEvent(h: Handle) -> i32;
    fn ResetEvent(h: Handle) -> i32;
    fn WaitForSingleObject(h: Handle, ms: u32) -> u32;
    fn WaitForMultipleObjects(n: u32, hs: *const Handle, all: i32, ms: u32) -> u32;
    fn ReadFile(h: Handle, buf: *mut c_void, n: u32, done: *mut u32, ov: *mut Overlapped) -> i32;
    fn WriteFile(h: Handle, buf: *const c_void, n: u32, done: *mut u32, ov: *mut Overlapped) -> i32;
    fn GetOverlappedResult(h: Handle, ov: *mut c_void, done: *mut u32, wait: i32) -> i32;
    fn CancelIoEx(h: Handle, ov: *mut c_void) -> i32;
    fn CloseHandle(h: Handle) -> i32;
    fn GetLastError() -> u32;
    fn GetNamedPipeClientProcessId(h: Handle, pid: *mut u32) -> i32;
    fn GetNamedPipeServerProcessId(h: Handle, pid: *mut u32) -> i32;
    fn CreateFileW(name: *const u16, access: u32, share: u32, sa: *mut c_void, disposition: u32, flags: u32, template: Handle) -> Handle;
    fn WaitNamedPipeW(name: *const u16, ms: u32) -> i32;
    fn LocalFree(p: *mut c_void) -> *mut c_void;
    fn GetCurrentProcess() -> Handle;
}

#[link(name = "advapi32")]
extern "system" {
    fn ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl: *const u16, rev: u32, sd: *mut *mut c_void, size: *mut u32) -> i32;
    fn OpenProcessToken(process: Handle, access: u32, token: *mut Handle) -> i32;
    fn GetTokenInformation(token: Handle, class: u32, info: *mut c_void, len: u32, ret: *mut u32) -> i32;
    fn ConvertSidToStringSidW(sid: *mut c_void, out: *mut *mut u16) -> i32;
    #[allow(clippy::too_many_arguments)]
    fn GetSecurityInfo(
        h: Handle,
        kind: u32,
        info: u32,
        owner: *mut *mut c_void,
        group: *mut *mut c_void,
        dacl: *mut *mut c_void,
        sacl: *mut *mut c_void,
        sd: *mut *mut c_void,
    ) -> u32;
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn last() -> io::Error {
    // SAFETY: reads the calling thread's last error.
    io::Error::from_raw_os_error(unsafe { GetLastError() } as i32)
}

fn millis(d: Option<Duration>) -> u32 {
    d.map_or(INFINITE, |d| d.as_millis().min(0xFFFF_FFFE) as u32)
}

/// The pipe's name for the socket path `<dir>/<server pid>.sock`, and the
/// server pid. The name holds a hash of the folder, so two users' (or two
/// data folders') servers never share a name: pipe names are machine-wide.
pub fn pipe_name(path: &Path) -> io::Result<(String, u32)> {
    let bad = || io::Error::new(io::ErrorKind::InvalidInput, format!("{}: no server pid in the socket's name", path.display()));
    let pid: u32 = path.file_stem().and_then(|s| s.to_str()).and_then(|s| s.parse().ok()).ok_or_else(bad)?;
    let dir = path.parent().map(|d| d.to_string_lossy().to_lowercase().replace('/', "\\")).unwrap_or_default();
    let hash = dir.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3));
    Ok((format!(r"\\.\pipe\atlas-hook-{hash:016x}-{pid}"), pid))
}

/// One end of a pipe connection.
pub struct Pipe {
    h: Handle,
    event: Handle,
    read_to: Option<Duration>,
    write_to: Option<Duration>,
    /// The server's end: flushed and disconnected when dropped.
    serving: bool,
    wrote: bool,
}

// SAFETY: a pipe handle and its event belong to one thread at a time.
unsafe impl Send for Pipe {}

/// A connection's stream.
pub type Stream = Pipe;

impl Pipe {
    fn new(h: Handle, serving: bool) -> io::Result<Pipe> {
        // SAFETY: a manual-reset, unsignaled, unnamed event.
        let event = unsafe { CreateEventW(std::ptr::null_mut(), 1, 0, std::ptr::null()) };
        if event.is_null() {
            let e = last();
            // SAFETY: `h` is ours and open.
            unsafe { CloseHandle(h) };
            return Err(e);
        }
        Ok(Pipe { h, event, read_to: None, write_to: None, serving, wrote: false })
    }

    /// One overlapped read or write of up to `len` bytes at `buf`, waiting
    /// at most the direction's timeout.
    fn transfer(&mut self, buf: *mut c_void, len: usize, write: bool) -> io::Result<usize> {
        let len = len.min(1 << 20) as u32;
        let to = if write { self.write_to } else { self.read_to };
        let ended = |e: u32| {
            if !write && matches!(e, ERROR_BROKEN_PIPE | ERROR_PIPE_NOT_CONNECTED | ERROR_NO_DATA) {
                Ok(0)
            } else {
                Err(io::Error::from_raw_os_error(e as i32))
            }
        };
        let mut ov = Overlapped::on(self.event);
        let mut n = 0u32;
        // SAFETY: `buf` is valid for `len` bytes and `ov` and `n` live until
        // the operation has completed or been cancelled, as waited for below.
        unsafe {
            ResetEvent(self.event);
            let ok = if write { WriteFile(self.h, buf, len, &mut n, &mut ov) } else { ReadFile(self.h, buf, len, &mut n, &mut ov) };
            if ok == 0 {
                let e = GetLastError();
                if e != ERROR_IO_PENDING {
                    return ended(e);
                }
                if WaitForSingleObject(self.event, millis(to)) != WAIT_OBJECT_0 {
                    CancelIoEx(self.h, (&mut ov as *mut Overlapped).cast());
                    if GetOverlappedResult(self.h, (&mut ov as *mut Overlapped).cast(), &mut n, 1) == 0 {
                        let e = GetLastError();
                        return if e == ERROR_OPERATION_ABORTED { Err(io::Error::new(io::ErrorKind::TimedOut, "pipe timed out")) } else { ended(e) };
                    }
                    // It completed just before the cancel.
                    return Ok(n as usize);
                }
                if GetOverlappedResult(self.h, (&mut ov as *mut Overlapped).cast(), &mut n, 0) == 0 {
                    return ended(GetLastError());
                }
            }
        }
        Ok(n as usize)
    }
}

impl Read for Pipe {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        self.transfer(buf.as_mut_ptr().cast(), buf.len(), false)
    }
}

impl Write for Pipe {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        self.wrote = true;
        self.transfer(buf.as_ptr().cast_mut().cast(), buf.len(), true)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for Pipe {
    fn drop(&mut self) {
        // SAFETY: both handles are ours and open. What the server wrote is
        // flushed to the client before its end goes (a client that never
        // reads ends it by exiting).
        unsafe {
            if self.serving {
                if self.wrote {
                    FlushFileBuffers(self.h);
                }
                DisconnectNamedPipe(self.h);
            }
            CloseHandle(self.event);
            CloseHandle(self.h);
        }
    }
}

impl Conn for Pipe {
    fn set_timeouts(&mut self, read: Option<Duration>, write: Option<Duration>) {
        self.read_to = read;
        self.write_to = write;
    }

    fn peer_pid(&self) -> Option<u32> {
        let mut pid = 0u32;
        // SAFETY: `pid` is live for the call.
        let ok = unsafe { GetNamedPipeClientProcessId(self.h, &mut pid) };
        (ok != 0 && pid != 0).then_some(pid)
    }
}

/// A security descriptor made by the system, freed with it.
struct Descriptor(*mut c_void);

// SAFETY: read-only after it is made.
unsafe impl Send for Descriptor {}

impl Drop for Descriptor {
    fn drop(&mut self) {
        // SAFETY: allocated by the system's converter for `LocalFree`.
        unsafe { LocalFree(self.0) };
    }
}

/// The string form of this process's user SID.
fn user_sid() -> io::Result<String> {
    // SAFETY: each call's buffers are live for it; the token and the SID's
    // string are released.
    unsafe {
        let mut token: Handle = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(last());
        }
        let mut need = 0u32;
        GetTokenInformation(token, TOKEN_USER, std::ptr::null_mut(), 0, &mut need);
        let mut buf = vec![0u64; (need as usize).div_ceil(8).max(1)];
        let got = GetTokenInformation(token, TOKEN_USER, buf.as_mut_ptr().cast(), need, &mut need);
        let err = (got == 0).then(last);
        CloseHandle(token);
        if let Some(e) = err {
            return Err(e);
        }
        // TOKEN_USER starts with the SID's pointer.
        sid_text(*(buf.as_ptr().cast::<*mut c_void>()))
    }
}

/// The string form of the SID at `sid`.
///
/// # Safety
///
/// `sid` points at a valid SID.
unsafe fn sid_text(sid: *mut c_void) -> io::Result<String> {
    let mut text: *mut u16 = std::ptr::null_mut();
    // SAFETY: `sid` is valid (the caller's promise); the string is released.
    unsafe {
        if ConvertSidToStringSidW(sid, &mut text) == 0 {
            return Err(last());
        }
        let mut len = 0;
        while *text.add(len) != 0 {
            len += 1;
        }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
        LocalFree(text.cast());
        Ok(s)
    }
}

/// The string form of the owner SID of the object `h` is a handle to.
fn owner_sid(h: Handle) -> io::Result<String> {
    let mut owner: *mut c_void = std::ptr::null_mut();
    let mut sd: *mut c_void = std::ptr::null_mut();
    // SAFETY: the out pointers are live for the call; `owner` points into
    // `sd`, which is released after the SID is read.
    unsafe {
        let e = GetSecurityInfo(h, SE_FILE_OBJECT, OWNER_SECURITY_INFORMATION, &mut owner, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), &mut sd);
        if e != 0 {
            return Err(io::Error::from_raw_os_error(e as i32));
        }
        let _sd = Descriptor(sd);
        if owner.is_null() {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "the pipe has no owner"));
        }
        sid_text(owner)
    }
}

/// Why a pipe whose owner is `owner` is not this user's (`me`), or `None`.
/// Another account can make a pipe of the same name (names are machine-wide
/// and predictable) and grant everyone access, but it cannot make this user
/// its owner: a hook sends its event only to a pipe this user owns (#446
/// review S-B), whatever the server pid compare says.
pub fn owner_refusal(owner: &str, me: &str) -> Option<String> {
    (!owner.eq_ignore_ascii_case(me)).then(|| format!("the pipe's owner is {owner}, not this user"))
}

/// A security descriptor owned by this user that grants this user alone
/// full access. The owner is named, not left to the token's default (an
/// elevated token's default owner is the Administrators group), so a hook
/// can check it ([`owner_refusal`]).
fn own_descriptor() -> io::Result<Descriptor> {
    let me = user_sid()?;
    let sddl = wide(&format!("O:{me}D:P(A;;GA;;;{me})"));
    let mut sd: *mut c_void = std::ptr::null_mut();
    // SAFETY: `sddl` is NUL-terminated and `sd` is live for the call.
    if unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl.as_ptr(), SDDL_REVISION_1, &mut sd, std::ptr::null_mut()) } == 0 {
        return Err(last());
    }
    Ok(Descriptor(sd))
}

/// What takes connections.
pub struct Acceptor {
    name: Vec<u16>,
    sd: Descriptor,
    /// An instance made ahead and not yet connected: a client never finds
    /// the pipe with no instance to take it.
    pending: Option<Handle>,
    stop: std::sync::Arc<StopEvent>,
}

// SAFETY: one thread (the accepting one) owns it.
unsafe impl Send for Acceptor {}

impl Drop for Acceptor {
    fn drop(&mut self) {
        // The instance made ahead goes with the acceptor: once the server
        // stopped, no client connects to a pipe nobody serves.
        if let Some(h) = self.pending.take() {
            // SAFETY: `h` is ours and not connected to a stream.
            unsafe { CloseHandle(h) };
        }
    }
}

impl Acceptor {
    fn instance(&self, first: bool) -> io::Result<Handle> {
        let mut sa = SecurityAttributes { length: std::mem::size_of::<SecurityAttributes>() as u32, descriptor: self.sd.0, inherit: 0 };
        let open = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | if first { FILE_FLAG_FIRST_PIPE_INSTANCE } else { 0 };
        // SAFETY: `name` is NUL-terminated; `sa` and its descriptor are live.
        let h = unsafe { CreateNamedPipeW(self.name.as_ptr(), open, PIPE_REJECT_REMOTE_CLIENTS, PIPE_UNLIMITED_INSTANCES, PIPE_BUFFER, PIPE_BUFFER, 0, &mut sa) };
        if h == INVALID_HANDLE {
            return Err(last());
        }
        Ok(h)
    }

    /// The next connection; `Interrupted` once the server stopped.
    pub fn accept(&mut self) -> io::Result<Stream> {
        let h = match self.pending.take() {
            Some(h) => h,
            None => self.instance(false)?,
        };
        // SAFETY: an unnamed manual-reset event.
        let ev = unsafe { CreateEventW(std::ptr::null_mut(), 1, 0, std::ptr::null()) };
        if ev.is_null() {
            let e = last();
            // SAFETY: `h` is ours.
            unsafe { CloseHandle(h) };
            return Err(e);
        }
        let mut ov = Overlapped::on(ev);
        // SAFETY: `ov` and `ev` live until the connect completed or was
        // cancelled and waited for; `h` is ours.
        let outcome = unsafe {
            if ConnectNamedPipe(h, &mut ov) != 0 {
                Ok(())
            } else {
                match GetLastError() {
                    ERROR_PIPE_CONNECTED => Ok(()),
                    ERROR_IO_PENDING => {
                        let both = [ev, self.stop.0 as Handle];
                        if WaitForMultipleObjects(2, both.as_ptr(), 0, INFINITE) == WAIT_OBJECT_0 {
                            Ok(())
                        } else {
                            CancelIoEx(h, (&mut ov as *mut Overlapped).cast());
                            let mut n = 0u32;
                            GetOverlappedResult(h, (&mut ov as *mut Overlapped).cast(), &mut n, 1);
                            Err(io::Error::new(io::ErrorKind::Interrupted, "the hook pipe stopped"))
                        }
                    }
                    e => Err(io::Error::from_raw_os_error(e as i32)),
                }
            }
        };
        // SAFETY: the connect is over.
        unsafe { CloseHandle(ev) };
        if let Err(e) = outcome {
            // SAFETY: `h` is ours.
            unsafe { CloseHandle(h) };
            return Err(e);
        }
        // The next client finds an instance at once.
        self.pending = self.instance(false).ok();
        Pipe::new(h, true)
    }
}

/// Makes the pipe for the socket path `path`, failing when its name is taken
/// (the first instance is made as the only one). The second value stops the
/// accepting.
pub fn bind(path: &Path) -> io::Result<(Acceptor, Box<dyn FnOnce() + Send>)> {
    let (name, _) = pipe_name(path)?;
    // SAFETY: an unnamed manual-reset event, closed by its last owner.
    let stop = unsafe { CreateEventW(std::ptr::null_mut(), 1, 0, std::ptr::null()) };
    if stop.is_null() {
        return Err(last());
    }
    let stop = std::sync::Arc::new(StopEvent(stop as usize));
    let mut a = Acceptor { name: wide(&name), sd: own_descriptor()?, pending: None, stop: stop.clone() };
    a.pending = Some(a.instance(true)?);
    Ok((a, Box::new(move || {
        // SAFETY: the event lives while `stop` holds it.
        let _ = unsafe { SetEvent(stop.0 as Handle) };
    })))
}

/// The event that stops the accepting, shared by the acceptor and its stop
/// and closed when both are gone (#446 review N-d).
struct StopEvent(usize);

impl Drop for StopEvent {
    fn drop(&mut self) {
        // SAFETY: the event is ours and no longer waited on or set.
        unsafe { CloseHandle(self.0 as Handle) };
    }
}

/// Connects to the pipe of the socket path `path`, and checks the pipe's
/// server is the process the path names.
pub fn dial(path: &Path) -> io::Result<Stream> {
    let (name, pid) = pipe_name(path)?;
    let wname = wide(&name);
    let mut h = INVALID_HANDLE;
    for _ in 0..4 {
        // SAFETY: `wname` is NUL-terminated.
        h = unsafe {
            CreateFileW(
                wname.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                std::ptr::null_mut(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                std::ptr::null_mut(),
            )
        };
        if h != INVALID_HANDLE {
            break;
        }
        let e = last();
        if e.raw_os_error() != Some(ERROR_PIPE_BUSY as i32) {
            return Err(e);
        }
        // SAFETY: `wname` is NUL-terminated.
        unsafe { WaitNamedPipeW(wname.as_ptr(), 500) };
    }
    if h == INVALID_HANDLE {
        return Err(io::Error::new(io::ErrorKind::TimedOut, "the hook pipe stayed busy"));
    }
    let pipe = Pipe::new(h, false)?;
    if let Some(why) = owner_refusal(&owner_sid(pipe.h)?, &user_sid()?) {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, why));
    }
    let mut server = 0u32;
    // SAFETY: `server` is live for the call.
    let ok = unsafe { GetNamedPipeServerProcessId(pipe.h, &mut server) };
    if ok == 0 || server != pid {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "the pipe's server is not the server its marker names"));
    }
    Ok(pipe)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #446 review S-B: a hook sends only to a pipe this user owns. The
    /// server's pipe names this user as its owner (not the token's default,
    /// the Administrators group for an elevated token), which the hook reads
    /// back from its own handle before writing.
    #[test]
    fn a_hook_sends_only_to_a_pipe_this_user_owns() {
        let me = user_sid().unwrap();
        assert!(me.starts_with("S-1-"), "{me}");
        assert_eq!(owner_refusal(&me, &me), None);
        assert_eq!(owner_refusal(&me.to_lowercase(), &me), None, "SIDs compare without case");
        assert!(owner_refusal("S-1-5-32-544", &me).is_some_and(|w| w.contains("S-1-5-32-544")), "the Administrators group");
        assert!(owner_refusal("S-1-5-21-1-2-3-1001", &me).is_some(), "another account");
        let dir = std::env::temp_dir().join(format!("atlas-pipe-owner-{}", std::process::id()));
        let sock = dir.join(format!("{}.sock", std::process::id()));
        let (acceptor, stop) = bind(&sock).unwrap();
        let pending = acceptor.pending.expect("an instance made ahead");
        assert_eq!(owner_sid(pending).unwrap(), me, "the server's end");
        let client = dial(&sock).expect("a pipe this user owns is dialled");
        assert_eq!(owner_sid(client.h).unwrap(), me, "the hook's end reads the same owner");
        drop(client);
        stop();
        drop(acceptor);
    }
}
