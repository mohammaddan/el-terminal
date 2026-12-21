//! Follow whether a program has switched to the alternate screen (vim, less,
//! htop), by watching the shell's output for the mode switches. VTE does not
//! say which screen it shows.

/// Longest parameter list kept; anything longer is not a mode switch we know.
const MAX_PARAMS: usize = 64;

#[derive(Debug, Default, Clone, Copy, PartialEq)]
enum State {
    #[default]
    Text,
    Escape,
    /// After `ESC [`, before the `?` of a private mode.
    Csi,
    Private,
}

#[derive(Debug, Default)]
pub struct AltScreen {
    state: State,
    params: Vec<u8>,
    active: bool,
}

impl AltScreen {
    /// Read the next output bytes; sequences may be cut anywhere.
    pub fn push(&mut self, chunk: &[u8]) {
        for &byte in chunk {
            // An escape always starts over, even inside another sequence.
            if byte == 0x1b {
                self.state = State::Escape;
                continue;
            }
            self.state = match self.state {
                State::Text => State::Text,
                State::Escape => match byte {
                    b'[' => State::Csi,
                    b'c' => {
                        // Full reset.
                        self.active = false;
                        State::Text
                    }
                    _ => State::Text,
                },
                State::Csi if byte == b'?' => {
                    self.params.clear();
                    State::Private
                }
                State::Csi => State::Text,
                State::Private => match byte {
                    b'0'..=b'9' | b';' if self.params.len() < MAX_PARAMS => {
                        self.params.push(byte);
                        State::Private
                    }
                    b'h' | b'l' => {
                        if self
                            .params
                            .split(|b| *b == b';')
                            .any(|p| matches!(p, b"47" | b"1047" | b"1049"))
                        {
                            self.active = byte == b'h';
                        }
                        State::Text
                    }
                    _ => State::Text,
                },
            };
        }
    }

    pub fn active(&self) -> bool {
        self.active
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn after(chunks: &[&[u8]]) -> bool {
        let mut alt = AltScreen::default();
        for chunk in chunks {
            alt.push(chunk);
        }
        alt.active()
    }

    #[test]
    fn full_screen_programs_switch_it_on_and_off() {
        assert!(!after(&[b"plain text\r\n"]));
        assert!(after(&[b"\x1b[?1049h\x1b[2J"]));
        assert!(after(&[b"\x1b[?1;1049h"]));
        assert!(after(&[b"\x1b[?47h"]));
        assert!(!after(&[b"\x1b[?1049hvim\x1b[?1049l$ "]));
        assert!(!after(&[b"\x1b[?1049h", b"\x1bc"]));
    }

    #[test]
    fn sequences_cut_between_reads_still_count() {
        let bytes = b"\x1b[?1049h";
        for cut in 1..bytes.len() {
            assert!(after(&[&bytes[..cut], &bytes[cut..]]), "cut at {cut}");
        }
    }

    #[test]
    fn other_modes_do_not_count() {
        assert!(!after(&[b"\x1b[?25h\x1b[?2004h\x1b[1049h\x1b[?10490h"]));
        assert!(after(&[b"\x1b[?1049h\x1b[?25l"]));
    }
}
