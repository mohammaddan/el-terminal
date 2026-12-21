//! Room around the separator line: a blank row before each zsh prompt.
//!
//! VTE's rows have a fixed height, so the line can only get margins from a row
//! of its own. Right before every new prompt (and nowhere else) zsh prints its
//! end-of-line mark, spaces to fill the width, and `\r \r`, to keep the prompt
//! on a fresh line. Adding a line break after that moves the whole prompt down
//! a row; zsh only positions relative to where its prompt starts, so it
//! doesn't notice.

/// What zsh ends the padding with.
const PADDING_END: &[u8] = b"\r \r";
/// How far the padding may be off the width: the mark (`PROMPT_EOL_MARK`) can
/// be empty or several characters.
const MARK_MAX_WIDTH: usize = 8;

pub struct PromptGap {
    /// Spaces in the current (or just ended) run.
    spaces: usize,
    /// How much of `PADDING_END` has followed a long enough run.
    matched: usize,
    /// Last four bytes seen, to spot a screen clear.
    tail: u32,
    /// Nothing but the prompt is on screen: it needs no gap above it.
    fresh: bool,
    /// Line breaks in the latest prompt, counted until typing starts.
    prompt_breaks: usize,
    counting: bool,
}

impl Default for PromptGap {
    fn default() -> Self {
        Self {
            spaces: 0,
            matched: 0,
            tail: 0,
            fresh: true,
            prompt_breaks: 0,
            counting: false,
        }
    }
}

impl PromptGap {
    /// Append `chunk` to `out`, with a line break added where a zsh prompt
    /// starts. Sequences may be split across chunks. With `enabled` false the
    /// bytes pass through unchanged.
    #[cfg(test)]
    pub fn copy(&mut self, chunk: &[u8], columns: usize, enabled: bool, out: &mut Vec<u8>) {
        self.copy_with(chunk, columns, || enabled, out);
    }

    /// Like `copy`, asking `enabled` only when a prompt starts, since
    /// finding out can cost a system call.
    pub fn copy_with(
        &mut self,
        chunk: &[u8],
        columns: usize,
        mut enabled: impl FnMut() -> bool,
        out: &mut Vec<u8>,
    ) {
        out.reserve(chunk.len());
        // Bytes are copied in runs; only an added line break splits one.
        let mut copied = 0;
        for (i, &byte) in chunk.iter().enumerate() {
            if self.prompt_starts_after(byte, columns) {
                if !self.fresh && enabled() {
                    out.extend_from_slice(&chunk[copied..=i]);
                    copied = i + 1;
                    // zsh leaves the row filled with spaces; erase them, or
                    // it wraps into several rows when the pane narrows.
                    out.extend_from_slice(b"\x1b[K\r\n");
                }
                self.fresh = false;
                self.counting = true;
                self.prompt_breaks = 0;
            } else if byte == b'\n' && self.counting {
                self.prompt_breaks += 1;
            }
        }
        out.extend_from_slice(&chunk[copied..]);
    }

    /// The user started typing at the prompt: it is complete.
    pub fn input_started(&mut self) {
        self.counting = false;
    }

    /// Lines the latest zsh prompt takes, or 1 when that isn't known: no zsh
    /// prompt seen yet, or more line breaks than any prompt has (output
    /// printed at an idle prompt).
    pub fn prompt_lines(&self) -> usize {
        match self.prompt_breaks {
            breaks @ 0..=3 => breaks + 1,
            _ => 1,
        }
    }

    fn prompt_starts_after(&mut self, byte: u8, columns: usize) -> bool {
        const CLEAR_SCREEN: u32 = u32::from_be_bytes(*b"\x1b[2J");
        const CLEAR_SCROLLBACK: u32 = u32::from_be_bytes(*b"\x1b[3J");
        self.tail = (self.tail << 8) | u32::from(byte);
        if self.tail == CLEAR_SCREEN || self.tail == CLEAR_SCROLLBACK {
            self.fresh = true;
        } else if byte == b'\n' {
            self.fresh = false;
        }

        let padded = columns > 2 * MARK_MAX_WIDTH
            && (columns - MARK_MAX_WIDTH..=columns).contains(&self.spaces);
        if padded && byte == PADDING_END[self.matched] {
            self.matched += 1;
            if self.matched == PADDING_END.len() {
                self.spaces = 0;
                self.matched = 0;
                return true;
            }
            return false;
        }
        self.matched = 0;
        self.spaces = if byte == b' ' { self.spaces + 1 } else { 0 };
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prompt(columns: usize) -> String {
        let pad = " ".repeat(columns - 1);
        format!("\x1b[1m\x1b[7m%\x1b[27m\x1b[1m\x1b[0m{pad}\r \r")
    }

    fn run(gap: &mut PromptGap, text: &str, enabled: bool) -> String {
        let mut out = Vec::new();
        gap.copy(text.as_bytes(), 60, enabled, &mut out);
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn adds_a_row_before_prompts_that_follow_output() {
        let mut gap = PromptGap::default();
        let mark = prompt(60);
        // The first prompt has nothing above it.
        assert_eq!(
            run(&mut gap, &format!("{mark}$ "), true),
            format!("{mark}$ ")
        );
        assert_eq!(
            run(&mut gap, &format!("\r\nhi\r\n{mark}$ "), true),
            format!("\r\nhi\r\n{mark}\x1b[K\r\n$ ")
        );
        assert_eq!(
            run(&mut gap, &format!("\r\n{mark}$ "), false),
            format!("\r\n{mark}$ ")
        );
    }

    #[test]
    fn counts_the_lines_of_a_prompt_until_typing_starts() {
        let mut gap = PromptGap::default();
        assert_eq!(gap.prompt_lines(), 1);
        run(
            &mut gap,
            &format!("out\r\n{}~/src main\r\n❯ ", prompt(60)),
            true,
        );
        assert_eq!(gap.prompt_lines(), 2);
        gap.input_started();
        run(&mut gap, "ls\r\nfile\r\n", true);
        assert_eq!(gap.prompt_lines(), 2, "output after typing doesn't count");
        run(&mut gap, &format!("{}$ ", prompt(60)), true);
        assert_eq!(gap.prompt_lines(), 1);
        run(&mut gap, "\r\n\r\n\r\n\r\n", true);
        assert_eq!(gap.prompt_lines(), 1, "too many breaks for a prompt");
    }

    #[test]
    fn no_gap_at_the_top_after_clear() {
        let mut gap = PromptGap::default();
        let text = format!("out\r\n\x1b[H\x1b[2J\x1b[3J{}$ ", prompt(60));
        assert_eq!(run(&mut gap, &text, true), text);
    }

    #[test]
    fn finds_the_prompt_across_any_chunk_split() {
        let text = format!("hi\r\n{}$ ", prompt(60));
        let want = format!("hi\r\n{}\x1b[K\r\n$ ", prompt(60));
        for at in 0..text.len() {
            let mut gap = PromptGap::default();
            let out = run(&mut gap, &text[..at], true) + &run(&mut gap, &text[at..], true);
            assert_eq!(out, want, "split at {at}");
        }
    }

    #[test]
    fn leaves_ordinary_output_alone() {
        let mut gap = PromptGap::default();
        let short = format!("a\r\n{}\r \r", " ".repeat(20));
        assert_eq!(run(&mut gap, &short, true), short);
        let blank_line = format!("a\r\n{}\r\n", " ".repeat(60));
        assert_eq!(run(&mut gap, &blank_line, true), blank_line);
    }
}
