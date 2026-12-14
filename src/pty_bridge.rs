//! Bidirectional PTY bridge so we can see child output before VTE consumes it.
//!
//! VTE owns one PTY and paints whatever is written to its slave. The shell owns
//! another PTY. This thread copies bytes between them and reports OSC 52.

use crate::osc52::Osc52Sniffer;
use gtk4::gio;
use gtk4::glib;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::thread;
use vte4::prelude::*;
use vte4::{Pty, PtyFlags, Terminal};

const READ_CHUNK: usize = 8192;
const MAX_QUEUE: usize = 4 * 1024 * 1024;

extern "C" {
    fn vte_get_major_version() -> u32;
    fn vte_get_minor_version() -> u32;
    fn vte_get_micro_version() -> u32;
}

/// Same encoding VTE uses for `VTE_VERSION` (e.g. 0.76.0 -> 7600).
fn vte_version() -> u32 {
    unsafe {
        vte_get_major_version() * 10000 + vte_get_minor_version() * 100 + vte_get_micro_version()
    }
}

/// Bytes written to the bridge's wake pipe.
const WAKE_STOP: u8 = 1;
const WAKE_RESIZE: u8 = 2;

/// Controls a running bridge thread.
pub struct BridgeHandle {
    wake: Arc<OwnedFd>,
    /// The shell process started by this bridge.
    pid: u32,
}

impl BridgeHandle {
    /// The shell's current directory, read from `/proc`. Works for every
    /// shell, unlike OSC 7, which needs shell integration (e.g. `vte.sh`).
    pub fn shell_cwd(&self) -> Option<String> {
        let path = std::fs::read_link(format!("/proc/{}/cwd", self.pid)).ok()?;
        path.to_str().map(str::to_string)
    }

    /// Stop the thread. Dropping the bridge closes the shell's PTY master,
    /// which hangs up the shell.
    pub fn stop(&self) {
        let _ = write_all_fd(self.wake.as_raw_fd(), &[WAKE_STOP]);
    }

    /// VTE just resized its PTY: copy the new size to the shell now, instead
    /// of on the bridge's next periodic check.
    pub fn sync_size(&self) {
        let _ = write_all_fd(self.wake.as_raw_fd(), &[WAKE_RESIZE]);
    }
}

pub fn spawn(
    terminal: &Terminal,
    shell: &str,
    cwd: Option<&str>,
    command: Option<&str>,
    on_clipboard: impl Fn(String) + Send + 'static,
) -> Result<BridgeHandle, String> {
    let vte_pty = Pty::new_sync(PtyFlags::DEFAULT, None::<&gio::Cancellable>)
        .map_err(|err| err.to_string())?;
    let vte_master = dup_fd(vte_pty.fd().as_raw_fd())?;
    let vte_slave = open_slave(vte_pty.fd().as_raw_fd())?;
    set_raw(vte_slave.as_raw_fd())?;

    let (shell_master, shell_slave) = open_pty_pair()?;
    set_cloexec(shell_master.as_raw_fd())?;
    set_nonblock(shell_master.as_raw_fd())?;
    set_nonblock(vte_slave.as_raw_fd())?;
    set_nonblock(vte_master.as_raw_fd())?;

    // Everything that can fail is done before the child exists, so an error
    // never leaves an orphan shell behind a fallback spawn.
    let (wake_r, wake_w) = os_pipe()?;
    set_nonblock(wake_r.as_raw_fd())?;
    let wake_w = Arc::new(wake_w);

    let child = spawn_child(shell, cwd, command, shell_slave)?;
    let pid = child.id();
    // VTE reaps the child via watch_child. Forget our handle so we don't wait twice.
    std::mem::forget(child);

    terminal.set_pty(Some(&vte_pty));
    terminal.watch_child(glib::Pid(pid as i32));

    let wake_destroy = wake_w.clone();
    terminal.connect_destroy(move |_| {
        let _ = write_all_fd(wake_destroy.as_raw_fd(), &[WAKE_STOP]);
    });

    thread::Builder::new()
        .name("pty-bridge".into())
        .spawn(move || {
            run_bridge(shell_master, vte_slave, vte_master, wake_r, on_clipboard);
        })
        .expect("pty bridge thread");

    Ok(BridgeHandle { wake: wake_w, pid })
}

fn run_bridge(
    shell_master: OwnedFd,
    vte_slave: OwnedFd,
    vte_master: OwnedFd,
    wake_r: OwnedFd,
    on_clipboard: impl Fn(String),
) {
    let mut to_vte = Vec::new();
    let mut to_shell = Vec::new();
    let mut osc = Osc52Sniffer::default();
    let mut last_winsize = (0u16, 0u16);
    let mut scratch = [0u8; READ_CHUNK];
    // Set once the shell side reports EOF/EIO/HUP. The bridge then stops
    // reading from it but keeps running until everything already read has
    // been handed to VTE, so a command's last output is not lost.
    let mut shell_done = false;

    loop {
        if shell_done && to_vte.is_empty() {
            break;
        }
        sync_winsize(
            vte_master.as_raw_fd(),
            shell_master.as_raw_fd(),
            &mut last_winsize,
        );

        let mut fds = [
            libc::pollfd {
                // poll() ignores negative fds, which stops HUP busy-looping.
                fd: if shell_done { -1 } else { shell_master.as_raw_fd() },
                events: libc::POLLIN
                    | if to_shell.is_empty() {
                        0
                    } else {
                        libc::POLLOUT
                    },
                revents: 0,
            },
            libc::pollfd {
                fd: vte_slave.as_raw_fd(),
                events: libc::POLLIN | if to_vte.is_empty() { 0 } else { libc::POLLOUT },
                revents: 0,
            },
            libc::pollfd {
                fd: wake_r.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        if to_vte.len() >= MAX_QUEUE {
            fds[0].events &= !libc::POLLIN;
        }
        if to_shell.len() >= MAX_QUEUE {
            fds[1].events &= !libc::POLLIN;
        }

        let rc = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, 200) };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            break;
        }

        if fds[2].revents != 0 {
            if wake_requests_stop(wake_r.as_raw_fd()) {
                break;
            }
            // A resize nudge: apply it now rather than after the next poll.
            sync_winsize(
                vte_master.as_raw_fd(),
                shell_master.as_raw_fd(),
                &mut last_winsize,
            );
        }

        // HUP/ERR can arrive with data still buffered; read it all, and treat
        // EOF or an error (EIO once the shell has exited) as the end.
        let shell_events = libc::POLLIN | libc::POLLHUP | libc::POLLERR;
        if fds[0].revents & libc::POLLNVAL != 0 {
            shell_done = true;
        } else if fds[0].revents & shell_events != 0 && to_vte.len() < MAX_QUEUE {
            match read_fd(shell_master.as_raw_fd(), &mut scratch) {
                Ok(0) => shell_done = true,
                Ok(n) => {
                    for text in osc.push(&scratch[..n]) {
                        on_clipboard(text);
                    }
                    to_vte.extend_from_slice(&scratch[..n]);
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => {}
                Err(_) => shell_done = true,
            }
        }
        if fds[1].revents & libc::POLLIN != 0 {
            match read_fd(vte_slave.as_raw_fd(), &mut scratch) {
                Ok(0) => break,
                Ok(n) => to_shell.extend_from_slice(&scratch[..n]),
                Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => {}
                Err(_) => break,
            }
        }

        if fds[1].revents & libc::POLLOUT != 0 {
            if !drain(&mut to_vte, vte_slave.as_raw_fd()) {
                break;
            }
        }
        if fds[0].revents & libc::POLLOUT != 0 {
            if !drain(&mut to_shell, shell_master.as_raw_fd()) {
                shell_done = true;
            }
        }
        if shell_done {
            // Nothing can reach the shell any more.
            to_shell.clear();
        }
    }
}

/// Read everything queued on the wake pipe. True when the bridge should stop:
/// a stop byte, or every writer gone (EOF) or a broken pipe.
fn wake_requests_stop(fd: i32) -> bool {
    let mut buf = [0u8; 64];
    loop {
        match read_fd(fd, &mut buf) {
            Ok(0) => return true,
            Ok(n) => {
                if buf[..n].contains(&WAKE_STOP) {
                    return true;
                }
            }
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => return false,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return true,
        }
    }
}

fn drain(buf: &mut Vec<u8>, fd: i32) -> bool {
    if buf.is_empty() {
        return true;
    }
    match write_fd(fd, buf) {
        Ok(0) => false,
        Ok(n) => {
            buf.drain(..n);
            true
        }
        Err(err) if err.kind() == io::ErrorKind::WouldBlock => true,
        Err(err) if err.kind() == io::ErrorKind::Interrupted => true,
        Err(_) => false,
    }
}

fn sync_winsize(vte_master: i32, shell_master: i32, last: &mut (u16, u16)) {
    let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
    if unsafe { libc::ioctl(vte_master, libc::TIOCGWINSZ, &mut ws) } < 0 {
        return;
    }
    if ws.ws_row == 0 || ws.ws_col == 0 {
        return;
    }
    if last.0 == ws.ws_row && last.1 == ws.ws_col {
        return;
    }
    if unsafe { libc::ioctl(shell_master, libc::TIOCSWINSZ, &ws) } == 0 {
        *last = (ws.ws_row, ws.ws_col);
    }
}

fn spawn_child(
    shell: &str,
    cwd: Option<&str>,
    command: Option<&str>,
    slave: OwnedFd,
) -> Result<std::process::Child, String> {
    let stdout = slave.try_clone().map_err(|err| err.to_string())?;
    let stderr = slave.try_clone().map_err(|err| err.to_string())?;
    let mut cmd = Command::new(shell);
    if let Some(command) = command {
        cmd.arg("-c").arg(command);
    }
    if let Some(cwd) = cwd {
        cmd.current_dir(cwd);
    }
    cmd.stdin(Stdio::from(slave))
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::from(stderr))
        .env("TERM", "xterm-256color")
        .env("COLORTERM", "truecolor")
        // vte.sh only installs its OSC 7 (cwd) prompt hook when this is set.
        .env("VTE_VERSION", vte_version().to_string());
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::ioctl(0, libc::TIOCSCTTY, 0) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    cmd.spawn().map_err(|err| err.to_string())
}

fn open_pty_pair() -> Result<(OwnedFd, OwnedFd), String> {
    let mut master = -1;
    let mut slave = -1;
    let rc = unsafe {
        libc::openpty(
            &mut master,
            &mut slave,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if rc < 0 {
        return Err(io::Error::last_os_error().to_string());
    }
    Ok((own_fd(master), own_fd(slave)))
}

fn open_slave(master: i32) -> Result<OwnedFd, String> {
    let name = unsafe { libc::ptsname(master) };
    if name.is_null() {
        return Err(io::Error::last_os_error().to_string());
    }
    let fd = unsafe { libc::open(name, libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC) };
    if fd < 0 {
        return Err(io::Error::last_os_error().to_string());
    }
    Ok(own_fd(fd))
}

fn dup_fd(fd: i32) -> Result<OwnedFd, String> {
    let duped = unsafe { libc::dup(fd) };
    if duped < 0 {
        return Err(io::Error::last_os_error().to_string());
    }
    set_cloexec(duped)?;
    Ok(own_fd(duped))
}

fn own_fd(fd: i32) -> OwnedFd {
    unsafe { OwnedFd::from_raw_fd(fd) }
}

fn set_cloexec(fd: i32) -> Result<(), String> {
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    if flags < 0 {
        return Err(io::Error::last_os_error().to_string());
    }
    if unsafe { libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) } < 0 {
        return Err(io::Error::last_os_error().to_string());
    }
    Ok(())
}

fn set_nonblock(fd: i32) -> Result<(), String> {
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 {
        return Err(io::Error::last_os_error().to_string());
    }
    if unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error().to_string());
    }
    Ok(())
}

fn set_raw(fd: i32) -> Result<(), String> {
    unsafe {
        let mut termios: libc::termios = std::mem::zeroed();
        if libc::tcgetattr(fd, &mut termios) < 0 {
            return Err(io::Error::last_os_error().to_string());
        }
        libc::cfmakeraw(&mut termios);
        if libc::tcsetattr(fd, libc::TCSANOW, &termios) < 0 {
            return Err(io::Error::last_os_error().to_string());
        }
    }
    Ok(())
}

fn os_pipe() -> Result<(OwnedFd, OwnedFd), String> {
    let mut fds = [-1; 2];
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } < 0 {
        return Err(io::Error::last_os_error().to_string());
    }
    Ok((own_fd(fds[0]), own_fd(fds[1])))
}

fn read_fd(fd: i32, buf: &mut [u8]) -> io::Result<usize> {
    let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };
    if n < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(n as usize)
    }
}

fn write_fd(fd: i32, buf: &[u8]) -> io::Result<usize> {
    let n = unsafe { libc::write(fd, buf.as_ptr().cast(), buf.len()) };
    if n < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(n as usize)
    }
}

fn write_all_fd(fd: i32, buf: &[u8]) -> io::Result<()> {
    let mut rest = buf;
    while !rest.is_empty() {
        match write_fd(fd, rest) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "failed to wake pty bridge",
                ))
            }
            Ok(n) => rest = &rest[n..],
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
            Err(err) => return Err(err),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn winsize(fd: i32) -> (u16, u16) {
        let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
        assert_eq!(unsafe { libc::ioctl(fd, libc::TIOCGWINSZ, &mut ws) }, 0);
        (ws.ws_row, ws.ws_col)
    }

    fn set_winsize(fd: i32, rows: u16, cols: u16) {
        let ws = libc::winsize {
            ws_row: rows,
            ws_col: cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        assert_eq!(unsafe { libc::ioctl(fd, libc::TIOCSWINSZ, &ws) }, 0);
    }

    /// A resize nudge reaches the shell's PTY well before the 200 ms poll
    /// timeout, and a stop byte still ends the bridge afterwards.
    #[test]
    fn resize_nudge_applies_size_at_once_and_stop_still_works() {
        let (vte_master, vte_slave) = open_pty_pair().unwrap();
        set_raw(vte_slave.as_raw_fd()).unwrap();
        set_nonblock(vte_slave.as_raw_fd()).unwrap();
        let vte_size_fd = dup_fd(vte_master.as_raw_fd()).unwrap();
        set_winsize(vte_size_fd.as_raw_fd(), 24, 80);

        let (shell_master, _shell_slave) = open_pty_pair().unwrap();
        set_nonblock(shell_master.as_raw_fd()).unwrap();
        let shell_size_fd = dup_fd(shell_master.as_raw_fd()).unwrap();

        let (wake_r, wake_w) = os_pipe().unwrap();
        set_nonblock(wake_r.as_raw_fd()).unwrap();
        let bridge = thread::spawn(move || {
            run_bridge(shell_master, vte_slave, vte_master, wake_r, |_| {});
        });
        let handle = BridgeHandle {
            wake: Arc::new(wake_w),
            pid: std::process::id(),
        };

        let wait_for = |want: (u16, u16)| {
            let start = std::time::Instant::now();
            while winsize(shell_size_fd.as_raw_fd()) != want {
                assert!(
                    start.elapsed() < std::time::Duration::from_millis(100),
                    "shell PTY size not updated in time"
                );
                thread::sleep(std::time::Duration::from_millis(2));
            }
        };
        // Initial size is copied on the bridge's first pass.
        wait_for((24, 80));
        // Let the bridge settle into its 200 ms poll, then resize and nudge.
        thread::sleep(std::time::Duration::from_millis(20));
        set_winsize(vte_size_fd.as_raw_fd(), 40, 132);
        handle.sync_size();
        wait_for((40, 132));

        handle.stop();
        bridge.join().unwrap();
    }

    /// Output the shell wrote just before exiting must reach VTE. The shell
    /// has already exited when the bridge starts, so its first read returns
    /// the data and the next one returns EIO, with the data not yet written
    /// to VTE: the old loop dropped it there.
    #[test]
    fn output_written_just_before_exit_reaches_vte() {
        let (vte_master, vte_slave) = open_pty_pair().unwrap();
        set_raw(vte_slave.as_raw_fd()).unwrap();
        set_nonblock(vte_slave.as_raw_fd()).unwrap();
        let reader = dup_fd(vte_master.as_raw_fd()).unwrap();

        let (shell_master, shell_slave) = open_pty_pair().unwrap();
        set_nonblock(shell_master.as_raw_fd()).unwrap();
        let mut child = spawn_child("/bin/sh", None, Some("printf last-words"), shell_slave).unwrap();
        child.wait().unwrap();

        let (wake_r, _wake_w) = os_pipe().unwrap();
        let bridge = thread::spawn(move || {
            run_bridge(shell_master, vte_slave, vte_master, wake_r, |_| {});
        });
        bridge.join().unwrap();

        // The bridge has exited; whatever it handed to VTE is buffered here.
        set_nonblock(reader.as_raw_fd()).unwrap();
        let mut out = Vec::new();
        let mut buf = [0u8; 4096];
        while let Ok(n @ 1..) = read_fd(reader.as_raw_fd(), &mut buf) {
            out.extend_from_slice(&buf[..n]);
        }
        assert_eq!(String::from_utf8_lossy(&out), "last-words");
    }
}
