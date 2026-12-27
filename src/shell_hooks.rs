//! Learning how each command ended. The shells El-Terminal starts load a small
//! hook that reports each command as it starts and its exit status, as OSC 133
//! marks with our own `aid`. Your shell's files are never changed, and shells
//! started any other way are left alone.

use std::fs;
use std::io;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const BASH: &str = include_str!("shell/hooks.bash");
const ZSHENV: &str = include_str!("shell/zshenv");
const FISH: &str = include_str!("shell/hooks.fish");

static ENABLED: AtomicBool = AtomicBool::new(false);

/// Whether shells started from now on load the hook.
pub fn set_enabled(enabled: bool) {
    ENABLED.store(enabled, Ordering::Relaxed);
}

/// Make the interactive `shell` that `cmd` starts load the hook. Without a
/// place to keep it, the shell starts as usual.
pub fn add_to(cmd: &mut Command, shell: &str) {
    if !ENABLED.load(Ordering::Relaxed) {
        return;
    }
    let Some(dir) = dirs::cache_dir().map(|dir| dir.join("el-terminal/shell")) else {
        return;
    };
    if let Err(err) = add_from(cmd, shell, &dir) {
        eprintln!("no command results in this shell: {err}");
    }
}

fn add_from(cmd: &mut Command, shell: &str, dir: &Path) -> io::Result<()> {
    match shell.rsplit('/').next().unwrap_or(shell) {
        "bash" => {
            cmd.arg("--rcfile").arg(store(dir, "hooks.bash", BASH)?);
        }
        "zsh" => {
            store(&dir.join("zsh"), ".zshenv", ZSHENV)?;
            // The hook file puts this back before anything else runs.
            if let Some(own) = std::env::var_os("ZDOTDIR") {
                cmd.env("EL_TERMINAL_ZDOTDIR", own);
            } else {
                cmd.env_remove("EL_TERMINAL_ZDOTDIR");
            }
            cmd.env("ZDOTDIR", dir.join("zsh"));
        }
        "fish" => {
            let path = store(dir, "hooks.fish", FISH)?;
            let path = path.to_string_lossy().replace('\\', "\\\\");
            cmd.arg("--init-command")
                .arg(format!("source '{}'", path.replace('\'', "\\'")));
        }
        _ => {}
    }
    Ok(())
}

/// Keep `text` in a file only the user can change.
fn store(dir: &Path, name: &str, text: &str) -> io::Result<PathBuf> {
    let path = dir.join(name);
    if fs::read_to_string(&path).is_ok_and(|old| old == text) {
        return Ok(path);
    }
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    // Another window may be starting a shell from this file right now.
    let draft = dir.join(format!("{name}.{}", std::process::id()));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&draft)?;
    io::Write::write_all(&mut file, text.as_bytes())?;
    fs::rename(&draft, &path)?;
    Ok(path)
}

/// How a command ended.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CommandResult {
    /// Exit status, when the shell reported it.
    pub status: Option<i32>,
    pub duration: Duration,
}

impl CommandResult {
    /// Ended with an error. Stopping a command (Ctrl+C), suspending it
    /// (Ctrl+Z) or closing its pipe isn't one.
    pub fn failed(&self) -> bool {
        const NOT_ERRORS: [i32; 6] = [0, 130, 141, 146, 147, 148];
        self.status
            .is_some_and(|status| !NOT_ERRORS.contains(&status))
    }

    /// What to show: nothing for a quick command that went well.
    pub fn label(&self) -> String {
        let time = (self.duration >= Duration::from_secs(1)).then(|| {
            let secs = self.duration.as_secs_f64();
            if secs < 9.95 {
                format!("{secs:.1}s")
            } else {
                crate::notify::format_duration(self.duration)
            }
        });
        let status = self
            .status
            .filter(|_| self.failed())
            .map(|status| format!("exit {status}"));
        [status, time]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ")
    }
}

const MARK: &[u8] = b"\x1b]133;";
/// Longest mark body kept: a command of 1000 characters and the rest.
const BODY_MAX: usize = 4096;

/// What the hook reports.
#[derive(Debug, Clone, PartialEq)]
pub enum HookEvent {
    /// This command line, as typed, is starting.
    Started(String),
    Ended(CommandResult),
}

/// Finds the hook's marks in a shell's output.
#[derive(Default)]
pub struct ResultSniffer {
    /// How much of `MARK` has matched.
    matched: usize,
    body: Vec<u8>,
    started: Option<Instant>,
}

impl ResultSniffer {
    /// Read a chunk of output that arrived at `now`; what the
    /// hook reported in it.
    pub fn push(&mut self, chunk: &[u8], now: Instant) -> Vec<HookEvent> {
        let mut found = Vec::new();
        let mut i = 0;
        while i < chunk.len() {
            if self.matched == 0 {
                // Most output has no escape at all: skip to the next one.
                match chunk[i..].iter().position(|&b| b == MARK[0]) {
                    Some(at) => i += at,
                    None => break,
                }
            }
            let byte = chunk[i];
            if self.matched < MARK.len() {
                if byte == MARK[self.matched] {
                    self.matched += 1;
                } else {
                    self.matched = usize::from(byte == MARK[0]);
                }
                i += 1;
                continue;
            }
            match byte {
                0x07 => {
                    found.extend(self.finish(now));
                    self.reset();
                }
                // Another mark's ending, or a broken one: ours end with BEL.
                0x1b => {
                    self.reset();
                    continue;
                }
                _ if self.body.len() == BODY_MAX => self.reset(),
                _ => self.body.push(byte),
            }
            i += 1;
        }
        found
    }

    fn reset(&mut self) {
        self.matched = 0;
        self.body.clear();
    }

    fn finish(&mut self, now: Instant) -> Option<HookEvent> {
        let body = std::str::from_utf8(&self.body).ok()?;
        let body = body.strip_suffix(";aid=el-terminal")?;
        if body == "C" {
            self.started = Some(now);
            return None;
        }
        if let Some(command) = body.strip_prefix("C;cmd=") {
            self.started = Some(now);
            return Some(HookEvent::Started(command.to_string()));
        }
        let status = body.strip_prefix("D;")?.parse().ok()?;
        let started = self.started.take()?;
        Some(HookEvent::Ended(CommandResult {
            status: Some(status),
            duration: now.saturating_duration_since(started),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn result(status: i32, millis: u64) -> CommandResult {
        CommandResult {
            status: Some(status),
            duration: Duration::from_millis(millis),
        }
    }

    #[test]
    fn marks_are_found_across_chunks_and_others_ignored() {
        let start = Instant::now();
        let later = start + Duration::from_secs(3);
        let mut sniffer = ResultSniffer::default();
        let first = b"\x1b[1mhi\x1b]0;title\x07\x1b]133;C;aid=el-terminal\x07out";
        for byte in first {
            assert!(sniffer.push(&[*byte], start).is_empty());
        }
        // fish's own marks, and an unfinished one.
        assert!(sniffer
            .push(b"\x1b]133;D;0\x07\x1b]133;D;9\x1b\\\x1b]133;", later)
            .is_empty());
        let found = sniffer.push(b"\x1b\x1b]133;D;2;aid=el-terminal\x07", later);
        assert_eq!(found, [HookEvent::Ended(result(2, 3000))]);
        // An end without a start says nothing.
        assert!(sniffer
            .push(b"\x1b]133;D;2;aid=el-terminal\x07", later)
            .is_empty());
        let typed = "\x1b]133;C;cmd=echo 'a;b' ü;aid=el-terminal\x07";
        assert_eq!(
            sniffer.push(typed.as_bytes(), later),
            [HookEvent::Started("echo 'a;b' ü".into())]
        );
        let long = [MARK, &[b'x'; BODY_MAX + 9], b"\x07"].concat();
        assert!(sniffer.push(&long, later).is_empty());
    }

    #[test]
    fn labels_are_short_and_quiet_for_quick_successes() {
        assert_eq!(result(0, 400).label(), "");
        assert_eq!(result(0, 1440).label(), "1.4s");
        assert_eq!(result(0, 12_300).label(), "12s");
        assert_eq!(result(1, 10).label(), "exit 1");
        assert_eq!(result(2, 133_000).label(), "exit 2 · 2m 13s");
        assert_eq!(result(130, 2000).label(), "2.0s");
        assert!(!result(148, 0).failed() && result(127, 0).failed());
    }
}

#[cfg(test)]
pub mod shell_tests {
    //! The hooks in real shells, with user files that hook the prompt too.
    use super::*;
    use std::io::{Read, Write};
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::process::CommandExt;
    use std::process::Stdio;

    type Session = (Vec<i32>, Vec<String>, String);

    /// Run `lines` in `shell` with `home`; the statuses found, the commands
    /// reported, and all output.
    fn session(shell: &str, home: &Path, lines: &[&str]) -> Option<Session> {
        let path = ["/usr/bin", "/bin"]
            .iter()
            .map(|dir| format!("{dir}/{shell}"))
            .find(|path| Path::new(path).exists());
        let Some(path) = path else {
            // CI installs all three, so nothing is skipped there.
            assert!(std::env::var_os("CI").is_none(), "{shell} is missing");
            eprintln!("skipped: no {shell}");
            return None;
        };
        let (mut master, mut slave) = (-1, -1);
        let size = libc::winsize {
            ws_row: 24,
            ws_col: 200,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        let rc = unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &size,
            )
        };
        assert_eq!(rc, 0);
        let mut master = unsafe { fs::File::from_raw_fd(master) };
        let slave = unsafe { fs::File::from_raw_fd(slave) };
        unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) };

        let mut cmd = Command::new(path);
        cmd.env("HOME", home)
            .env("XDG_CONFIG_HOME", home.join(".config"))
            .env("XDG_DATA_HOME", home.join(".local"))
            .env("TERM", "xterm-256color")
            .env_remove("ZDOTDIR");
        add_from(&mut cmd, shell, &home.join("cache dir's")).unwrap();
        cmd.stdin(Stdio::from(slave.try_clone().unwrap()))
            .stdout(Stdio::from(slave.try_clone().unwrap()))
            .stderr(Stdio::from(slave));
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                libc::ioctl(0, libc::TIOCSCTTY, 0);
                Ok(())
            });
        }
        let mut child = cmd.spawn().unwrap();
        // Only the child may hold the other end, or reading never ends.
        drop(cmd);

        let mut sniffer = ResultSniffer::default();
        let mut statuses = Vec::new();
        let mut commands = Vec::new();
        let mut output = Vec::new();
        let mut lines = lines.iter();
        let mut prompts = 0;
        let mut answered = 0;
        let mut buf = [0u8; 4096];
        let deadline = Instant::now() + Duration::from_secs(30);
        // The user's prompt says READY; each one takes the next line.
        while let Ok(n @ 1..) = master.read(&mut buf) {
            assert!(Instant::now() < deadline, "{shell} is stuck");
            output.extend_from_slice(&buf[..n]);
            for event in sniffer.push(&buf[..n], Instant::now()) {
                match event {
                    HookEvent::Started(command) => commands.push(command),
                    HookEvent::Ended(result) => statuses.extend(result.status),
                }
            }
            let text = String::from_utf8_lossy(&output).into_owned();
            // fish asks what the terminal can do and waits for the answer.
            let asked = text.matches("\x1b[c").count() + text.matches("\x1b[0c").count();
            for _ in answered..asked {
                master.write_all(b"\x1b[?62;22c").unwrap();
            }
            answered = asked;
            let seen = text.matches("READY").count();
            if seen > prompts {
                prompts = seen;
                std::thread::sleep(Duration::from_millis(150));
                let line = lines.next().copied().unwrap_or("exit");
                master.write_all(line.as_bytes()).unwrap();
                master.write_all(b"\r").unwrap();
            }
        }
        let _ = child.wait();
        let output = String::from_utf8_lossy(&output).into_owned();
        Some((statuses, commands, output))
    }

    fn home(name: &str, files: &[(&str, &str)]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("el-hooks-{name}-{}", std::process::id()));
        for (file, text) in files {
            let path = dir.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        dir
    }

    const LINES: [&str; 5] = ["false", "", "true", "sh -c 'exit 3'", "echo after=$?"];

    /// Every line that ran, then the `exit` that ends the session.
    fn check_commands(commands: &[String], lines: &[&str]) {
        let mut ran: Vec<&str> = lines.iter().copied().filter(|l| !l.is_empty()).collect();
        ran.push("exit");
        assert_eq!(commands, ran);
    }

    #[test]
    fn bash_reports_results_and_keeps_the_users_hooks() {
        let rc = "u() { echo saw=$?; }\nPROMPT_COMMAND=(u true)\nPS1='READY '\n";
        let home = home("bash", &[(".bashrc", rc)]);
        if let Some((statuses, commands, output)) = session("bash", &home, &LINES) {
            assert_eq!(statuses, [1, 0, 3, 0], "{output}");
            check_commands(&commands, &LINES);
            assert!(output.contains("after=3"), "{output}");
            assert!(output.contains("saw=1") && output.contains("saw=3"));
        }
        let _ = fs::remove_dir_all(home);
    }

    #[test]
    fn an_exported_prompt_command_does_not_break_a_nested_bash() {
        let rc = "export PROMPT_COMMAND=true\nPS1='READY '\n";
        let home = home("nested", &[(".bashrc", rc)]);
        let lines = ["PS1='READY ' bash --norc -i", "echo nested", "exit"];
        if let Some((_, _, output)) = session("bash", &home, &lines) {
            assert!(!output.contains("not found"), "{output}");
        }
        let _ = fs::remove_dir_all(home);
    }

    #[test]
    fn zsh_reports_results_and_gets_its_own_folder_back() {
        let rc = "precmd() { print saw=$? }\nPROMPT='READY '\nskip_global_compinit=1\n";
        let env = "export FROM_ENV=yes\nskip_global_compinit=1\n";
        let home = home("zsh", &[(".zshrc", rc), (".zshenv", env)]);
        let mut lines = LINES.to_vec();
        lines.push("echo \"dir=[$ZDOTDIR$EL_TERMINAL_ZDOTDIR] $FROM_ENV\"");
        if let Some((statuses, commands, output)) = session("zsh", &home, &lines) {
            assert_eq!(statuses, [1, 0, 3, 0, 0], "{output}");
            check_commands(&commands, &lines);
            assert!(output.contains("after=3"), "{output}");
            assert!(output.contains("saw=1") && output.contains("saw=3"));
            assert!(output.contains("dir=[] yes"), "{output}");
        }
        let _ = fs::remove_dir_all(home);
    }

    #[test]
    fn fish_reports_results() {
        let config = "set -g fish_greeting\nfunction fish_prompt; echo -n 'READY '; end\n";
        let home = home("fish", &[(".config/fish/config.fish", config)]);
        let mut lines = LINES;
        lines[4] = "echo after=$status";
        if let Some((statuses, commands, output)) = session("fish", &home, &lines) {
            check_commands(&commands, &lines);
            // fish reports the final `exit` too.
            assert_eq!(statuses, [1, 0, 3, 0, 0], "{output}");
            assert!(output.contains("after=3"), "{output}");
        }
        let _ = fs::remove_dir_all(home);
    }
}
