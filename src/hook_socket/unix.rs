#![allow(unsafe_code)]

//! The hook socket on Unix: a Unix-domain socket in the data folder's
//! `live-servers` folder, readable by its owner alone.

use std::io;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::Conn;

/// A connection to or from the hook socket.
pub type Stream = UnixStream;

impl Conn for UnixStream {
    fn set_timeouts(&mut self, read: Option<Duration>, write: Option<Duration>) {
        let _ = self.set_read_timeout(read);
        let _ = self.set_write_timeout(write);
    }

    fn peer_pid(&self) -> Option<u32> {
        peer_pid(self)
    }
}

extern "C" {
    fn getsockopt(fd: i32, level: i32, name: i32, val: *mut std::ffi::c_void, len: *mut u32) -> i32;
    fn umask(mask: u32) -> u32;
}

/// The pid of the process at the other end of `s`, as the kernel recorded it
/// when the connection was made.
#[cfg(target_os = "linux")]
fn peer_pid(s: &UnixStream) -> Option<u32> {
    use std::os::fd::AsRawFd;
    #[repr(C)]
    #[derive(Default)]
    struct Ucred {
        pid: i32,
        uid: u32,
        gid: u32,
    }
    const SOL_SOCKET: i32 = 1;
    const SO_PEERCRED: i32 = 17;
    let mut c = Ucred::default();
    let mut len = std::mem::size_of::<Ucred>() as u32;
    // SAFETY: `c` and `len` are live for the call and `len` is `c`'s size.
    let r = unsafe { getsockopt(s.as_raw_fd(), SOL_SOCKET, SO_PEERCRED, std::ptr::addr_of_mut!(c).cast(), &mut len) };
    (r == 0 && c.pid > 0).then_some(c.pid as u32)
}

#[cfg(target_os = "macos")]
fn peer_pid(s: &UnixStream) -> Option<u32> {
    use std::os::fd::AsRawFd;
    const SOL_LOCAL: i32 = 0;
    const LOCAL_PEERPID: i32 = 2;
    let mut pid: i32 = 0;
    let mut len = std::mem::size_of::<i32>() as u32;
    // SAFETY: `pid` and `len` are live for the call and `len` is `pid`'s size.
    let r = unsafe { getsockopt(s.as_raw_fd(), SOL_LOCAL, LOCAL_PEERPID, std::ptr::addr_of_mut!(pid).cast(), &mut len) };
    (r == 0 && pid > 0).then_some(pid as u32)
}

/// No peer pid is read on other Unixes.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn peer_pid(_: &UnixStream) -> Option<u32> {
    None
}

/// What takes connections.
pub struct Acceptor(UnixListener);

impl Acceptor {
    /// The next connection.
    pub fn accept(&mut self) -> io::Result<Stream> {
        self.0.accept().map(|(s, _)| s)
    }
}

/// Binds the socket at `path` (replacing a stale one there), mode 0600 from
/// its creation: the process's umask is 077 for the bind, so another user
/// never sees it open. The second value removes the socket at shutdown.
pub fn bind(path: &Path) -> io::Result<(Acceptor, Box<dyn FnOnce() + Send>)> {
    let _ = std::fs::remove_file(path);
    // SAFETY: umask only sets this process's file creation mask.
    let old = unsafe { umask(0o077) };
    let bound = UnixListener::bind(path);
    // SAFETY: as above, restoring the mask read back.
    unsafe { umask(old) };
    let listener = bound?;
    let owned: PathBuf = path.to_path_buf();
    Ok((Acceptor(listener), Box::new(move || drop(std::fs::remove_file(owned)))))
}

/// Connects to the socket at `path`.
pub fn dial(path: &Path) -> io::Result<Stream> {
    UnixStream::connect(path)
}
