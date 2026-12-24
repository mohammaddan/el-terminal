//! Bidirectional PTY bridge so we can see child output before VTE consumes it.
//!
//! VTE owns one PTY and paints whatever is written to its slave. The shell owns
//! another PTY. This thread copies bytes between them and reports OSC 52.

use crate::alt_screen::AltScreen;
use crate::osc52::Osc52Sniffer;
use crate::prompt_gap::PromptGap;
use crate::shell_hooks::{CommandResult, ResultSniffer};
use gtk4::gio;
use gtk4::glib;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use vte4::prelude::*;
use vte4::{Pty, PtyFlags, Terminal};

const READ_CHUNK: usize = 8192;
const MAX_QUEUE: usize = 4 * 1024 * 1024;
/// Output waiting for VTE beyond which the shell isn't read. VTE's drawing
/// is the limit anyway, and a short queue means little is left to draw after
/// Ctrl+C stops a flood.
const OUTPUT_BACKLOG: usize = 64 * 1024;
/// While output flows, the foreground process, line editor state and window
/// size are checked at most this often instead of on every pass.
const BUSY_CHECK_EVERY: Duration = Duration::from_millis(25);
/// Reads in a row from the shell in one pass.
const MAX_READS_PER_PASS: usize = 64;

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

/// Whether to add a blank row before zsh prompts, for the separator line.
static PROMPT_GAPS: AtomicBool = AtomicBool::new(true);

pub fn set_prompt_gaps(enabled: bool) {
    PROMPT_GAPS.store(enabled, Ordering::Relaxed);
}

/// Something the bridge noticed in the shell's PTY, for the GTK thread.
#[derive(Debug, Clone, PartialEq)]
pub enum BridgeEvent {
    /// A program asked to set the clipboard (OSC 52).
    Clipboard(String),
    /// A command the shell ran in the foreground has finished.
    CommandFinished(FinishedCommand),
    /// The shell's hook reported how a command ended.
    CommandResult(CommandResult),
}

#[derive(Debug, Clone, PartialEq)]
pub struct FinishedCommand {
    /// The command line, as far as `/proc` shows it (e.g. `make -j8`).
    pub name: String,
    pub duration: Duration,
}

/// Longest command line kept for a notification.
const COMMAND_NAME_MAX_CHARS: usize = 60;

/// Follows the PTY's foreground process group. Any group other than the
/// shell's own is a running command; the shell taking the foreground back
/// means it finished. This needs no shell integration, so it works the same
/// in bash, zsh and fish.
struct CommandTracker {
    shell_pid: i32,
    running: Option<RunningCommand>,
}

struct RunningCommand {
    pgrp: i32,
    name: String,
    /// The name is still the shell's own command line.
    unnamed: bool,
    started: Instant,
}

impl CommandTracker {
    fn new(shell_pid: i32) -> Self {
        Self {
            shell_pid,
            running: None,
        }
    }

    /// Feed the current foreground group. `describe` gives a group's command
    /// line and how long ago it started: the bridge may only notice a quiet
    /// command at its next poll, so the start comes from the process itself.
    /// A job stopped with Ctrl+Z also hands the foreground back, so
    /// `is_stopped` keeps that from counting.
    ///
    /// Between fork and exec a command is still a copy of the shell and shows
    /// the shell's command line, so that name is read again on later checks.
    fn update(
        &mut self,
        foreground: i32,
        now: Instant,
        describe: impl Fn(i32) -> (String, Option<Duration>),
        is_stopped: impl Fn(i32) -> bool,
    ) -> Option<FinishedCommand> {
        if foreground <= 0 {
            return None;
        }
        if foreground != self.shell_pid {
            // `a; b` hands the foreground from job to job: one command, timed
            // from the first.
            match &mut self.running {
                None => {
                    let (name, age) = describe(foreground);
                    let started = age.and_then(|age| now.checked_sub(age)).unwrap_or(now);
                    self.running = Some(RunningCommand {
                        pgrp: foreground,
                        unnamed: name == describe(self.shell_pid).0,
                        name,
                        started,
                    });
                }
                Some(running) if running.unnamed && running.pgrp == foreground => {
                    // No age means the process is gone, and its name with it.
                    if let (name, Some(_)) = describe(foreground) {
                        running.unnamed = name == describe(self.shell_pid).0;
                        running.name = name;
                    }
                }
                Some(_) => {}
            }
            return None;
        }
        let done = self.running.take()?;
        if is_stopped(done.pgrp) {
            return None;
        }
        Some(FinishedCommand {
            name: done.name,
            duration: now.saturating_duration_since(done.started),
        })
    }
}

fn foreground_pgrp(shell_master: i32) -> i32 {
    unsafe { libc::tcgetpgrp(shell_master) }
}

/// Command line and age of a process group's leader.
fn describe_process(pgrp: i32) -> (String, Option<Duration>) {
    (process_name(pgrp), process_age(pgrp))
}

/// How long ago `pid` started, from `/proc/<pid>/stat` (field 22, in clock
/// ticks since boot) and `/proc/uptime`.
fn process_age(pid: i32) -> Option<Duration> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let (_, rest) = stat.rsplit_once(')')?;
    // `rest` starts at field 3 (state); starttime is field 22.
    let start_ticks: f64 = rest.split_whitespace().nth(19)?.parse().ok()?;
    let ticks_per_sec = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    if ticks_per_sec <= 0 {
        return None;
    }
    let uptime: f64 = std::fs::read_to_string("/proc/uptime")
        .ok()?
        .split_whitespace()
        .next()?
        .parse()
        .ok()?;
    let age = uptime - start_ticks / ticks_per_sec as f64;
    (age >= 0.0).then(|| Duration::from_secs_f64(age))
}

/// The command line of a process group's leader, for display.
fn process_name(pgrp: i32) -> String {
    let from_cmdline = std::fs::read(format!("/proc/{pgrp}/cmdline"))
        .ok()
        .map(|raw| {
            raw.split(|b| *b == 0)
                .filter(|part| !part.is_empty())
                .map(|part| String::from_utf8_lossy(part).into_owned())
                .collect::<Vec<_>>()
                .join(" ")
        })
        .filter(|line| !line.trim().is_empty());
    let name = from_cmdline
        .or_else(|| {
            std::fs::read_to_string(format!("/proc/{pgrp}/comm"))
                .ok()
                .map(|comm| comm.trim().to_string())
        })
        .unwrap_or_else(|| "command".to_string());
    truncate_chars(&name, COMMAND_NAME_MAX_CHARS)
}

fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// True when the process exists and is stopped (state `T`).
fn process_stopped(pid: i32) -> bool {
    let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return false;
    };
    // The name in parentheses may contain spaces; the state follows the last ')'.
    stat.rsplit_once(')')
        .and_then(|(_, rest)| rest.trim_start().chars().next())
        .is_some_and(|state| state == 'T')
}

/// Bytes written to the bridge's wake pipe.
const WAKE_STOP: u8 = 1;
const WAKE_RESIZE: u8 = 2;

/// Controls a running bridge thread.
pub struct BridgeHandle {
    wake: Arc<OwnedFd>,
    /// The shell process started by this bridge.
    pid: u32,
    /// Whether the shell itself, not a command it started, owns the terminal.
    shell_foreground: Arc<AtomicBool>,
    /// Lines in the latest zsh prompt (1 when unknown).
    prompt_lines: Arc<AtomicUsize>,
    /// Whether a full-screen program (vim, less) shows the alternate screen.
    alt_screen: Arc<AtomicBool>,
    /// The shell's directory when a line was last entered, for after it exits.
    last_cwd: Arc<Mutex<Option<String>>>,
    line: Arc<LineState>,
}

/// What the bridge knows about the shell's command line.
#[derive(Default)]
struct LineState {
    /// The shell's line editor is reading.
    editing: AtomicBool,
    /// Enter was sent to the shell at least once.
    entered: AtomicBool,
}

impl BridgeHandle {
    /// The shell's current directory, read from `/proc`. Works for every
    /// shell, unlike OSC 7, which needs shell integration (e.g. `vte.sh`).
    /// Once the shell has exited, its directory when a line was last entered.
    pub fn shell_cwd(&self) -> Option<String> {
        process_cwd(self.pid as i32).or_else(|| self.last_cwd.lock().ok()?.clone())
    }

    /// True while the shell's line editor waits for a command, as of the
    /// bridge's last pass.
    pub fn accepts_commands(&self) -> bool {
        self.line.editing.load(Ordering::Relaxed)
    }

    /// Whether any line was entered, by typing or otherwise.
    pub fn line_entered(&self) -> bool {
        self.line.entered.load(Ordering::Relaxed)
    }

    /// True while a full-screen program shows the alternate screen.
    pub fn on_alt_screen(&self) -> bool {
        self.alt_screen.load(Ordering::Relaxed)
    }

    /// True while the shell is at its prompt (or reading a line), false while a
    /// command it started holds the terminal, as of the bridge's last pass.
    pub fn shell_has_foreground(&self) -> bool {
        self.shell_foreground.load(Ordering::Relaxed)
    }

    /// How many lines the shell's latest prompt takes: more than 1 for a
    /// two-line prompt. Known for zsh only; 1 otherwise.
    pub fn prompt_lines(&self) -> usize {
        self.prompt_lines.load(Ordering::Relaxed).max(1)
    }

    /// Stop the thread. Dropping the bridge closes the shell's PTY master,
    /// which hangs up the shell.
    #[cfg(test)]
    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn stop(&self) {
        let _ = write_all_fd(self.wake.as_raw_fd(), &[WAKE_STOP]);
    }

    /// VTE just resized its PTY: copy the new size to the shell now, instead
    /// of on the bridge's next periodic check.
    pub fn sync_size(&self) {
        let _ = write_all_fd(self.wake.as_raw_fd(), &[WAKE_RESIZE]);
    }
}

/// The plain POSIX shells read lines through the terminal itself.
fn has_line_editor(shell: &str) -> bool {
    let name = shell.rsplit('/').next().unwrap_or(shell);
    !matches!(name, "sh" | "dash" | "ash")
}

/// zsh, bash and fish turn off both line buffering and echo while they edit a
/// command line. A startup question (`read`) leaves at least echo on.
fn in_line_editor(shell_master: i32) -> bool {
    let mut termios: libc::termios = unsafe { std::mem::zeroed() };
    let known = unsafe { libc::tcgetattr(shell_master, &mut termios) } == 0;
    known && termios.c_lflag & (libc::ICANON | libc::ECHO) == 0
}

fn process_cwd(pid: i32) -> Option<String> {
    let path = std::fs::read_link(format!("/proc/{pid}/cwd")).ok()?;
    path.to_str().map(str::to_string)
}

pub fn spawn(
    terminal: &Terminal,
    shell: &str,
    cwd: Option<&str>,
    command: Option<&str>,
    on_event: impl Fn(BridgeEvent) + Send + 'static,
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

    let shell_foreground = Arc::new(AtomicBool::new(false));
    let foreground_flag = shell_foreground.clone();
    let prompt_lines = Arc::new(AtomicUsize::new(1));
    let prompt_lines_flag = prompt_lines.clone();
    let alt_screen = Arc::new(AtomicBool::new(false));
    let alt_screen_flag = alt_screen.clone();
    let last_cwd = Arc::new(Mutex::new(None));
    let last_cwd_slot = last_cwd.clone();
    let line = Arc::new(LineState::default());
    let line_state = line.clone();
    let line_editor = has_line_editor(shell);
    let wake_destroy = wake_w.clone();
    terminal.connect_destroy(move |_| {
        let _ = write_all_fd(wake_destroy.as_raw_fd(), &[WAKE_STOP]);
    });

    thread::Builder::new()
        .name("pty-bridge".into())
        .spawn(move || {
            run_bridge(
                shell_master,
                vte_slave,
                vte_master,
                wake_r,
                pid as i32,
                &foreground_flag,
                &prompt_lines_flag,
                &alt_screen_flag,
                &last_cwd_slot,
                &line_state,
                line_editor,
                on_event,
            );
        })
        .expect("pty bridge thread");

    Ok(BridgeHandle {
        wake: wake_w,
        pid,
        shell_foreground,
        prompt_lines,
        alt_screen,
        last_cwd,
        line,
    })
}

#[allow(clippy::too_many_arguments)]
fn run_bridge(
    shell_master: OwnedFd,
    vte_slave: OwnedFd,
    vte_master: OwnedFd,
    wake_r: OwnedFd,
    shell_pid: i32,
    shell_foreground: &AtomicBool,
    prompt_lines: &AtomicUsize,
    alt_screen: &AtomicBool,
    last_cwd: &Mutex<Option<String>>,
    line: &LineState,
    line_editor: bool,
    on_event: impl Fn(BridgeEvent),
) {
    let mut commands = CommandTracker::new(shell_pid);
    let mut to_vte = Queue::default();
    let mut to_shell = Queue::default();
    let mut osc = Osc52Sniffer::default();
    let mut results = ResultSniffer::default();
    let mut gap = PromptGap::default();
    let mut screen = AltScreen::default();
    let mut last_winsize = (0u16, 0u16);
    let mut scratch = [0u8; READ_CHUNK];
    // Set once the shell side reports EOF/EIO/HUP. The bridge then stops
    // reading from it but keeps running until everything already read has
    // been handed to VTE, so a command's last output is not lost.
    let mut shell_done = false;
    let mut last_activity = Instant::now();
    // When the foreground process and friends were last checked, and
    // whether anything happened since.
    let mut last_check: Option<Instant> = None;
    let mut unchecked = true;

    loop {
        if shell_done && to_vte.is_empty() {
            break;
        }
        if last_check.is_none() {
            sync_winsize(
                vte_master.as_raw_fd(),
                shell_master.as_raw_fd(),
                &mut last_winsize,
            );
        }

        let mut fds = [
            libc::pollfd {
                // poll() ignores negative fds, which stops HUP busy-looping.
                fd: if shell_done {
                    -1
                } else {
                    shell_master.as_raw_fd()
                },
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
        if to_vte.len() >= OUTPUT_BACKLOG {
            fds[0].events &= !libc::POLLIN;
        }
        if to_shell.len() >= MAX_QUEUE {
            fds[1].events &= !libc::POLLIN;
        }

        let mut timeout = poll_timeout(
            shell_done || shell_foreground.load(Ordering::Relaxed),
            last_activity.elapsed(),
        );
        if unchecked {
            // Something happened since the last check: make sure one follows
            // soon even if everything goes quiet now.
            let due = last_check.map_or(Duration::ZERO, |at| {
                BUSY_CHECK_EVERY.saturating_sub(at.elapsed())
            });
            let due = due.as_millis().max(1) as i32;
            timeout = if timeout < 0 { due } else { timeout.min(due) };
        }

        let rc = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout) };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            break;
        }

        if fds.iter().any(|fd| fd.revents != 0) {
            last_activity = Instant::now();
            unchecked = true;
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
        } else if fds[0].revents & shell_events != 0 && to_vte.len() < OUTPUT_BACKLOG {
            // Read until the kernel has nothing more (or VTE has plenty), so
            // fast output comes in large pieces.
            for _ in 0..MAX_READS_PER_PASS {
                match read_fd(shell_master.as_raw_fd(), &mut scratch) {
                    Ok(0) => {
                        shell_done = true;
                        break;
                    }
                    Ok(n) => {
                        for text in osc.push(&scratch[..n]) {
                            on_event(BridgeEvent::Clipboard(text));
                        }
                        for result in results.push(&scratch[..n], Instant::now()) {
                            on_event(BridgeEvent::CommandResult(result));
                        }
                        screen.push(&scratch[..n]);
                        alt_screen.store(screen.active(), Ordering::Relaxed);
                        let enabled = || {
                            PROMPT_GAPS.load(Ordering::Relaxed)
                                && foreground_pgrp(shell_master.as_raw_fd()) == shell_pid
                        };
                        let columns = usize::from(last_winsize.1);
                        gap.copy_with(&scratch[..n], columns, enabled, to_vte.tail());
                        prompt_lines.store(gap.prompt_lines(), Ordering::Relaxed);
                        if to_vte.len() >= OUTPUT_BACKLOG {
                            break;
                        }
                    }
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                    Err(err) if err.kind() == io::ErrorKind::WouldBlock => break,
                    Err(_) => {
                        shell_done = true;
                        break;
                    }
                }
            }
        }
        if fds[1].revents & libc::POLLIN != 0 {
            match read_fd(vte_slave.as_raw_fd(), &mut scratch) {
                Ok(0) => break,
                Ok(n) => {
                    // Typing ends the prompt.
                    gap.input_started();
                    // Enter or Ctrl+D may end the shell; its folder can't be
                    // read after that.
                    if scratch[..n]
                        .iter()
                        .any(|b| matches!(b, b'\r' | b'\n' | 0x04))
                    {
                        line.entered.store(true, Ordering::Relaxed);
                        if let (Some(cwd), Ok(mut slot)) = (process_cwd(shell_pid), last_cwd.lock())
                        {
                            *slot = Some(cwd);
                        }
                    }
                    to_shell.tail().extend_from_slice(&scratch[..n]);
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => {}
                Err(_) => break,
            }
        }

        if fds[1].revents & libc::POLLOUT != 0 && !drain(&mut to_vte, vte_slave.as_raw_fd()) {
            break;
        }
        if fds[0].revents & libc::POLLOUT != 0 && !drain(&mut to_shell, shell_master.as_raw_fd()) {
            shell_done = true;
        }
        if shell_done {
            // Nothing can reach the shell any more.
            shell_foreground.store(false, Ordering::Relaxed);
            to_shell.clear();
        } else if rc == 0
            || fds[2].revents != 0
            || last_check.is_none_or(|at| at.elapsed() >= BUSY_CHECK_EVERY)
        {
            // While output flows this runs every BUSY_CHECK_EVERY, not on
            // every pass; a quiet relay checks on each timeout.
            last_check = Some(Instant::now());
            unchecked = false;
            sync_winsize(
                vte_master.as_raw_fd(),
                shell_master.as_raw_fd(),
                &mut last_winsize,
            );
            let foreground = foreground_pgrp(shell_master.as_raw_fd());
            shell_foreground.store(foreground == shell_pid, Ordering::Relaxed);
            line.editing.store(
                !line_editor || in_line_editor(shell_master.as_raw_fd()),
                Ordering::Relaxed,
            );
            if let Some(done) = commands.update(
                foreground,
                Instant::now(),
                describe_process,
                process_stopped,
            ) {
                on_event(BridgeEvent::CommandFinished(done));
            }
        }
    }
}

/// How long the relay may sleep, in ms (-1: until something happens).
///
/// A running program is checked every 200 ms, so the bridge sees it finish
/// even when it prints nothing. At an idle prompt nothing can change without
/// input or output waking the relay; the short grace period after activity
/// catches a command that starts just after its Enter key was passed on.
fn poll_timeout(shell_at_prompt: bool, since_activity: Duration) -> i32 {
    if shell_at_prompt && since_activity >= IDLE_AFTER {
        -1
    } else {
        200
    }
}

/// Quiet time at a prompt after which the relay sleeps until woken.
const IDLE_AFTER: Duration = Duration::from_secs(2);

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

/// Bytes waiting to be written. Written bytes are dropped from the front by
/// moving a mark, not the rest of the queue, so a write costs the same
/// however much is waiting.
#[derive(Default)]
struct Queue {
    bytes: Vec<u8>,
    /// Start of what is still to be written.
    head: usize,
}

impl Queue {
    fn len(&self) -> usize {
        self.bytes.len() - self.head
    }

    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn pending(&self) -> &[u8] {
        &self.bytes[self.head..]
    }

    /// Where to append new bytes.
    fn tail(&mut self) -> &mut Vec<u8> {
        &mut self.bytes
    }

    fn consume(&mut self, n: usize) {
        self.head += n;
        if self.head == self.bytes.len() {
            self.bytes.clear();
            self.head = 0;
        } else if self.head >= 64 * 1024 && self.head >= self.len() {
            // Reclaim the written front once it outweighs what is left, so
            // each byte is moved at most once on average.
            self.bytes.drain(..self.head);
            self.head = 0;
        }
    }

    fn clear(&mut self) {
        self.bytes.clear();
        self.head = 0;
    }
}

fn drain(queue: &mut Queue, fd: i32) -> bool {
    if queue.is_empty() {
        return true;
    }
    match write_fd(fd, queue.pending()) {
        Ok(0) => false,
        Ok(n) => {
            queue.consume(n);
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
    } else {
        crate::shell_hooks::add_to(&mut cmd, shell);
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
    let (master, slave) = (own_fd(master), own_fd(slave));
    // Keep other shells from inheriting these. The slave still reaches its own
    // child: Stdio dup2()s it onto 0/1/2, which clears the flag on the copies.
    set_cloexec(master.as_raw_fd())?;
    set_cloexec(slave.as_raw_fd())?;
    Ok((master, slave))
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

    #[test]
    fn relay_sleeps_only_at_a_quiet_prompt() {
        assert_eq!(poll_timeout(true, Duration::from_secs(5)), -1);
        assert_eq!(poll_timeout(true, Duration::from_millis(100)), 200);
        assert_eq!(poll_timeout(false, Duration::from_secs(60)), 200);
    }

    #[test]
    fn tracker_reports_a_command_once_with_its_duration() {
        let start = Instant::now();
        let mut t = CommandTracker::new(100);
        let make = |_| ("make -j8".to_string(), None);
        let running = |_| false;
        assert_eq!(t.update(100, start, make, running), None);
        assert_eq!(t.update(200, start, make, running), None);
        // Next job of `a; b`: still the same command, timed from the first.
        let b = |_| ("b".to_string(), None);
        assert_eq!(
            t.update(201, start + Duration::from_secs(5), b, running),
            None
        );
        let done = t.update(100, start + Duration::from_secs(12), make, running);
        assert_eq!(
            done,
            Some(FinishedCommand {
                name: "make -j8".into(),
                duration: Duration::from_secs(12),
            })
        );
        assert_eq!(
            t.update(100, start + Duration::from_secs(13), make, running),
            None
        );
    }

    #[test]
    fn tracker_times_from_the_process_start_not_from_when_it_was_noticed() {
        let noticed = Instant::now() + Duration::from_secs(10);
        let mut t = CommandTracker::new(100);
        // First seen 0.2 s after it started (between two polls).
        t.update(
            200,
            noticed,
            |_| ("sleep 1".into(), Some(Duration::from_millis(200))),
            |_| false,
        );
        let done = t
            .update(
                100,
                noticed + Duration::from_millis(800),
                |_| ("".into(), None),
                |_| false,
            )
            .unwrap();
        assert_eq!(done.duration, Duration::from_secs(1));
    }

    #[test]
    fn tracker_ignores_suspended_jobs_and_errors() {
        let start = Instant::now();
        let mut t = CommandTracker::new(100);
        let vim = |_| ("vim".to_string(), None);
        assert_eq!(t.update(-1, start, vim, |_| false), None);
        t.update(300, start, vim, |_| false);
        // Ctrl+Z: the shell is back in front but vim is only stopped.
        assert_eq!(
            t.update(100, start + Duration::from_secs(60), vim, |_| true),
            None
        );
    }

    #[test]
    fn long_command_lines_are_shortened() {
        let long = "x".repeat(100);
        let short = truncate_chars(&long, COMMAND_NAME_MAX_CHARS);
        assert_eq!(short.chars().count(), COMMAND_NAME_MAX_CHARS);
        assert!(short.ends_with('…'));
        assert_eq!(truncate_chars("ls -la", COMMAND_NAME_MAX_CHARS), "ls -la");
    }

    /// Upper bound for things that should happen soon: far more than a busy
    /// CI machine needs, so only a real failure reaches it.
    const PATIENCE: Duration = Duration::from_secs(30);

    fn wait_until(what: &str, done: impl Fn() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < PATIENCE, "gave up waiting for {what}");
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Caught between fork and exec, a command still shows the shell's own
    /// command line. The real name replaces it at the next check.
    #[test]
    fn a_command_seen_before_exec_gets_its_real_name() {
        let start = Instant::now();
        let mut t = CommandTracker::new(100);
        let forked = |_| ("bash -i".to_string(), Some(Duration::ZERO));
        let execed = |pid| match pid {
            100 => ("bash -i".to_string(), Some(Duration::from_secs(60))),
            _ => ("make".to_string(), Some(Duration::from_secs(1))),
        };
        let gone = |pid| match pid {
            100 => ("bash -i".to_string(), Some(Duration::from_secs(60))),
            _ => ("command".to_string(), None),
        };
        let at = |secs| start + Duration::from_secs(secs);
        assert_eq!(t.update(200, at(0), forked, |_| false), None);
        assert_eq!(t.update(200, at(1), execed, |_| false), None);
        assert_eq!(t.update(200, at(2), gone, |_| false), None);
        let done = t.update(100, at(12), gone, |_| false).unwrap();
        assert_eq!(done.name, "make");
        assert_eq!(done.duration, Duration::from_secs(12));

        // A subshell never execs: it keeps the shell's name.
        assert_eq!(t.update(300, at(20), forked, |_| false), None);
        assert_eq!(t.update(300, at(21), gone, |_| false), None);
        let done = t.update(100, at(22), gone, |_| false).unwrap();
        assert_eq!(done.name, "bash -i");
    }

    /// End to end: an interactive bash behind the bridge runs `cat`, and
    /// the bridge reports it finished with the right name and duration.
    #[test]
    fn bridge_reports_a_finished_command_from_a_real_shell() {
        if !std::path::Path::new("/bin/bash").exists() {
            return;
        }
        let (vte_master, vte_slave) = open_pty_pair().unwrap();
        set_raw(vte_slave.as_raw_fd()).unwrap();
        set_nonblock(vte_slave.as_raw_fd()).unwrap();
        let keyboard = dup_fd(vte_master.as_raw_fd()).unwrap();
        set_nonblock(keyboard.as_raw_fd()).unwrap();

        let (shell_master, shell_slave) = open_pty_pair().unwrap();
        set_nonblock(shell_master.as_raw_fd()).unwrap();
        let mut cmd = Command::new("/bin/bash");
        cmd.args(["--norc", "--noprofile", "-i"]);
        let stdout = shell_slave.try_clone().unwrap();
        let stderr = shell_slave.try_clone().unwrap();
        cmd.stdin(Stdio::from(shell_slave))
            .stdout(Stdio::from(stdout))
            .stderr(Stdio::from(stderr));
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                libc::ioctl(0, libc::TIOCSCTTY, 0);
                Ok(())
            });
        }
        let mut child = cmd.spawn().unwrap();
        let pid = child.id() as i32;

        let (tx, rx) = std::sync::mpsc::channel();
        let (wake_r, wake_w) = os_pipe().unwrap();
        set_nonblock(wake_r.as_raw_fd()).unwrap();
        let foreground = Arc::new(AtomicBool::new(false));
        let flag = foreground.clone();
        let line = Arc::new(LineState::default());
        let bridge_line = line.clone();
        let bridge = thread::spawn(move || {
            run_bridge(
                shell_master,
                vte_slave,
                vte_master,
                wake_r,
                pid,
                &flag,
                &AtomicUsize::new(1),
                &AtomicBool::new(false),
                &Mutex::new(None),
                &bridge_line,
                true,
                move |event| {
                    let _ = tx.send(event);
                },
            );
        });

        // Let bash reach its prompt, then "type" a command like VTE would.
        // `cat` runs until it's told to stop, however slow this machine is.
        wait_until("the shell at its prompt", || {
            foreground.load(Ordering::Relaxed) && line.editing.load(Ordering::Relaxed)
        });
        write_all_fd(keyboard.as_raw_fd(), b"cat -u\n").unwrap();
        wait_until("cat owning the terminal", || {
            !foreground.load(Ordering::Relaxed)
        });
        // Long enough for the bridge to look again, in case it saw the command
        // before exec.
        thread::sleep(Duration::from_millis(500));
        write_all_fd(keyboard.as_raw_fd(), b"\x04").unwrap();

        let event = rx
            .recv_timeout(PATIENCE)
            .expect("no command-finished event");
        match event {
            BridgeEvent::CommandFinished(done) => {
                assert_eq!(done.name, "cat -u");
                assert!(
                    done.duration >= Duration::from_millis(400),
                    "{:?}",
                    done.duration
                );
            }
            other => panic!("unexpected event {other:?}"),
        }

        write_all_fd(keyboard.as_raw_fd(), b"exit\n").unwrap();
        let _ = write_all_fd(wake_w.as_raw_fd(), &[WAKE_STOP]);
        bridge.join().unwrap();
        let _ = child.wait();
    }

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
            run_bridge(
                shell_master,
                vte_slave,
                vte_master,
                wake_r,
                // No process owns this PTY's foreground, which reads as group 0:
                // to the bridge, the shell is at its prompt.
                0,
                &AtomicBool::new(false),
                &AtomicUsize::new(1),
                &AtomicBool::new(false),
                &Mutex::new(None),
                &LineState::default(),
                true,
                |_| {},
            );
        });
        let handle = BridgeHandle {
            wake: Arc::new(wake_w),
            pid: std::process::id(),
            shell_foreground: Arc::new(AtomicBool::new(false)),
            prompt_lines: Arc::new(AtomicUsize::new(1)),
            alt_screen: Arc::new(AtomicBool::new(false)),
            last_cwd: Arc::new(Mutex::new(None)),
            line: Arc::default(),
        };

        let size_is = |want| winsize(shell_size_fd.as_raw_fd()) == want;
        // Initial size is copied on the bridge's first pass.
        wait_until("the initial size", || size_is((24, 80)));
        // An idle bridge stops checking on its own (`poll_timeout`), so from
        // here only the nudge can make it copy the new size.
        thread::sleep(IDLE_AFTER + Duration::from_millis(500));
        set_winsize(vte_size_fd.as_raw_fd(), 40, 132);
        handle.sync_size();
        wait_until("the new size", || size_is((40, 132)));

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
        let mut child =
            spawn_child("/bin/sh", None, Some("printf last-words"), shell_slave).unwrap();
        child.wait().unwrap();

        let (wake_r, _wake_w) = os_pipe().unwrap();
        let bridge = thread::spawn(move || {
            run_bridge(
                shell_master,
                vte_slave,
                vte_master,
                wake_r,
                -1,
                &AtomicBool::new(false),
                &AtomicUsize::new(1),
                &AtomicBool::new(false),
                &Mutex::new(None),
                &LineState::default(),
                true,
                |_| {},
            );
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

#[cfg(test)]
mod queue_tests {
    use super::Queue;

    #[test]
    fn a_queue_hands_out_bytes_in_order_across_compactions() {
        let mut queue = Queue::default();
        let mut expected = Vec::new();
        let mut got = Vec::new();
        let mut next = 0u8;
        for round in 0..2000 {
            for _ in 0..(round % 7) * 100 + 50 {
                queue.tail().push(next);
                expected.push(next);
                next = next.wrapping_add(1);
            }
            let take = (round * 37 % 900).min(queue.len());
            got.extend_from_slice(&queue.pending()[..take]);
            queue.consume(take);
            assert_eq!(queue.len(), expected.len() - got.len());
        }
        got.extend_from_slice(queue.pending());
        assert_eq!(got, expected);
        queue.clear();
        assert!(queue.is_empty());
    }
}
