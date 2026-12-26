//! Handing a tab, with its running programs, to another Sashlight process.
//!
//! The sender writes a line naming its version. If the receiver answers "go", the tab follows: its
//! file descriptors alongside a length, then the serialized `Contents`. The receiver answers "ok"
//! once it has everything, and from then on the tab is its responsibility.

use crate::pane;
use crate::session::Fds;
use serde::{Deserialize, Serialize};
use std::io::{Error, ErrorKind, Read, Result, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::time::Duration;

/// Tells a window started for a torn-off tab which descriptor to read it from.
pub const ENV: &str = "SASHLIGHT_ADOPT_FD";
/// The kernel passes at most 253 descriptors at once, and a pane needs three.
pub const MAX_PANES: usize = 80;

pub struct Package {
    /// The tab as JSON, with its panes in the order of `panes`.
    pub tab: String,
    pub panes: Vec<(pane::State, Option<Fds>)>,
}

#[derive(Serialize)]
struct ContentsRef<'a> {
    tab: &'a str,
    panes: Vec<(&'a pane::State, bool)>,
}

#[derive(Deserialize)]
struct Contents {
    tab: String,
    panes: Vec<(pane::State, bool)>,
}

/// Raise this when `Contents` changes between releases.
const FORMAT: u32 = 2;

pub fn hello() -> serde_json::Value {
    serde_json::json!({ "adopt": format!("{}/{FORMAT}", env!("CARGO_PKG_VERSION")) })
}

/// Read one short line without taking any bytes, or descriptors, that come after it.
pub fn read_line(s: &mut UnixStream) -> Result<String> {
    let (mut line, mut b) = (vec![], [0u8]);
    while s.read(&mut b)? == 1 && b[0] != b'\n' {
        line.push(b[0]);
    }
    Ok(String::from_utf8_lossy(&line).into_owned())
}

fn expect(s: &mut UnixStream, want: &str) -> Result<()> {
    let got = read_line(s)?;
    if got == want { Ok(()) } else { Err(Error::other(if got.is_empty() { "it went away".into() } else { got })) }
}

pub fn send(s: &mut UnixStream, p: &Package) -> Result<()> {
    s.set_read_timeout(Some(Duration::from_secs(5)))?;
    s.set_write_timeout(Some(Duration::from_secs(5)))?;
    writeln!(s, "{}", hello())?;
    expect(s, "go")?;
    let contents = ContentsRef { tab: &p.tab, panes: p.panes.iter().map(|(s, f)| (s, f.is_some())).collect() };
    let data = postcard::to_stdvec(&contents).map_err(Error::other)?;
    let fds: Vec<i32> =
        p.panes.iter().filter_map(|p| p.1.as_ref()).flat_map(|f| [&f.pty, &f.pidfd, &f.status]).map(|f| f.as_raw_fd()).collect();
    send_fds(s, &(data.len() as u64).to_ne_bytes(), &fds)?;
    s.write_all(&data)?;
    expect(s, "ok")
}

/// Receive a tab after its greeting has been read. Acknowledging it is up to the caller.
pub fn receive(s: &mut UnixStream) -> Result<Package> {
    s.set_read_timeout(Some(Duration::from_secs(5)))?;
    writeln!(s, "go")?;
    let mut len = [0u8; 8];
    let mut fds = receive_fds(s, &mut len)?.into_iter();
    let mut data = vec![];
    let len = u64::from_ne_bytes(len);
    s.take(len).read_to_end(&mut data)?;
    if data.len() as u64 != len {
        return Err(ErrorKind::UnexpectedEof.into());
    }
    let c: Contents = postcard::from_bytes(&data).map_err(Error::other)?;
    let mut panes = vec![];
    for (state, live) in c.panes {
        let f = if live {
            let (Some(pty), Some(pidfd), Some(status)) = (fds.next(), fds.next(), fds.next()) else {
                return Err(Error::other("missing file descriptors"));
            };
            Some(Fds { pty, pidfd, status })
        } else {
            None
        };
        panes.push((state, f));
    }
    Ok(Package { tab: c.tab, panes })
}

const fn control_len(fds: usize) -> usize {
    unsafe { libc::CMSG_SPACE((fds * 4) as u32) as usize }
}

fn send_fds(s: &UnixStream, data: &[u8], fds: &[i32]) -> Result<()> {
    let mut control = vec![0u64; control_len(fds.len()).div_ceil(8)];
    let mut iov = libc::iovec { iov_base: data.as_ptr() as *mut _, iov_len: data.len() };
    let sent = unsafe {
        let mut m: libc::msghdr = std::mem::zeroed();
        (m.msg_iov, m.msg_iovlen) = (&mut iov, 1);
        if !fds.is_empty() {
            (m.msg_control, m.msg_controllen) = (control.as_mut_ptr().cast(), control_len(fds.len()) as _);
            let c = libc::CMSG_FIRSTHDR(&m);
            ((*c).cmsg_level, (*c).cmsg_type) = (libc::SOL_SOCKET, libc::SCM_RIGHTS);
            (*c).cmsg_len = libc::CMSG_LEN((fds.len() * 4) as u32) as _;
            std::ptr::copy_nonoverlapping(fds.as_ptr().cast::<u8>(), libc::CMSG_DATA(c), fds.len() * 4);
        }
        libc::sendmsg(s.as_raw_fd(), &m, libc::MSG_NOSIGNAL)
    };
    if sent == data.len() as isize { Ok(()) } else { Err(Error::last_os_error()) }
}

fn receive_fds(s: &UnixStream, data: &mut [u8]) -> Result<Vec<OwnedFd>> {
    let mut control = vec![0u64; control_len(MAX_PANES * 3).div_ceil(8)];
    let mut iov = libc::iovec { iov_base: data.as_mut_ptr().cast(), iov_len: data.len() };
    let mut out = vec![];
    unsafe {
        let mut m: libc::msghdr = std::mem::zeroed();
        (m.msg_iov, m.msg_iovlen) = (&mut iov, 1);
        (m.msg_control, m.msg_controllen) = (control.as_mut_ptr().cast(), (control.len() * 8) as _);
        let n = libc::recvmsg(s.as_raw_fd(), &mut m, libc::MSG_CMSG_CLOEXEC | libc::MSG_WAITALL);
        if n < 0 {
            return Err(Error::last_os_error());
        }
        let c = libc::CMSG_FIRSTHDR(&m);
        if !c.is_null() && (*c).cmsg_type == libc::SCM_RIGHTS {
            let count = ((*c).cmsg_len as usize - libc::CMSG_LEN(0) as usize) / 4;
            for i in 0..count {
                out.push(OwnedFd::from_raw_fd(libc::CMSG_DATA(c).cast::<i32>().add(i).read_unaligned()));
            }
        }
        if n as usize != data.len() {
            return Err(ErrorKind::UnexpectedEof.into());
        }
    }
    Ok(out)
}

/// Start a window, called `name` unless that is empty, and give it the tab.
pub fn send_to_new_window(name: &str, p: &Package) -> Result<()> {
    use std::os::unix::process::CommandExt;
    let (mut ours, theirs) = UnixStream::pair()?;
    let fd = theirs.as_raw_fd();
    let mut c = std::process::Command::new(std::env::current_exe()?);
    c.args(["-w", if name.is_empty() { "new" } else { name }]).env(ENV, fd.to_string());
    unsafe {
        c.pre_exec(move || if libc::fcntl(fd, libc::F_SETFD, 0) < 0 { Err(Error::last_os_error()) } else { Ok(()) });
    }
    let mut child = c.spawn()?;
    drop(theirs);
    let r = send(&mut ours, p);
    if r.is_err() {
        // It must not carry on with a tab that we are about to take back
        let _ = child.kill();
    }
    std::thread::spawn(move || child.wait());
    r
}

/// The tab this process was started for, if any, and the stream on which to confirm it.
pub fn receive_from_parent() -> Option<Result<(Package, UnixStream)>> {
    let fd: i32 = std::env::var(ENV).ok()?.parse().ok()?;
    // Safe: called first thing, before there are other threads
    unsafe { std::env::remove_var(ENV) };
    if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
        return Some(Err(Error::last_os_error()));
    }
    let mut s = UnixStream::from(unsafe { OwnedFd::from_raw_fd(fd) });
    Some(read_line(&mut s).and_then(|_| receive(&mut s)).map(|p| (p, s)))
}
