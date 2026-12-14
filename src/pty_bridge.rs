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

/// Stops the bridge thread. Dropping the bridge closes the shell's PTY master,
/// which hangs up the shell.
pub struct BridgeHandle {
    wake: Arc<OwnedFd>,
}

impl BridgeHandle {
    pub fn stop(&self) {
        let _ = write_all_fd(self.wake.as_raw_fd(), &[1]);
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
        let _ = write_all_fd(wake_destroy.as_raw_fd(), &[1]);
    });

    thread::Builder::new()
        .name("pty-bridge".into())
        .spawn(move || {
            run_bridge(shell_master, vte_slave, vte_master, wake_r, on_clipboard);
        })
        .expect("pty bridge thread");

    Ok(BridgeHandle { wake: wake_w })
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

    loop {
        sync_winsize(
            vte_master.as_raw_fd(),
            shell_master.as_raw_fd(),
            &mut last_winsize,
        );

        let mut fds = [
            libc::pollfd {
                fd: shell_master.as_raw_fd(),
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
            break;
        }

        if fds[0].revents & libc::POLLIN != 0 {
            match read_fd(shell_master.as_raw_fd(), &mut scratch) {
                Ok(0) => {
                    if to_vte.is_empty() {
                        break;
                    }
                }
                Ok(n) => {
                    for text in osc.push(&scratch[..n]) {
                        on_clipboard(text);
                    }
                    to_vte.extend_from_slice(&scratch[..n]);
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => {}
                Err(_) => break,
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
                break;
            }
        }

        let shell_hup = fds[0].revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0;
        if shell_hup && to_vte.is_empty() {
            break;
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
