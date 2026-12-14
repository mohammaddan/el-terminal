//! Sniff OSC 52 (clipboard) sequences out of a PTY byte stream.
//!
//! VTE 0.76 drops these sequences, so apps such as Codex cannot copy unless we
//! read them ourselves.

const MAX_PENDING: usize = 8 * 1024 * 1024;

#[derive(Debug, Default)]
pub struct Osc52Sniffer {
    pending: Vec<u8>,
    /// Body bytes of the buffered OSC 52 already searched for a terminator, so
    /// each chunk is scanned once instead of rescanning the whole buffer.
    scanned: usize,
}

const OSC52_PREFIX: &[u8] = b"52;";

impl Osc52Sniffer {
    pub fn push(&mut self, chunk: &[u8]) -> Vec<String> {
        self.pending.extend_from_slice(chunk);
        let mut found = Vec::new();
        loop {
            let Some(esc) = self.pending.iter().position(|b| *b == 0x1b) else {
                self.discard(self.pending.len());
                break;
            };
            if esc > 0 {
                self.discard(esc);
            }
            if self.pending.len() < 2 {
                break;
            }
            if self.pending[1] != b']' {
                self.discard(1);
                continue;
            }
            // Only OSC 52 is buffered. Any other OSC (titles, cwd, links) is
            // left to stream past, so an unterminated one cannot pile up here.
            let body = &self.pending[2..];
            let n = body.len().min(OSC52_PREFIX.len());
            if body[..n] != OSC52_PREFIX[..n] {
                self.discard(2);
                continue;
            }
            if body.len() < OSC52_PREFIX.len() {
                break;
            }
            match osc_end(&self.pending[2..], self.scanned) {
                OscEnd::Found(body_len, term_len) => {
                    if let Some(text) = clipboard_payload(&self.pending[2..2 + body_len]) {
                        found.push(text);
                    }
                    self.discard(2 + body_len + term_len);
                }
                OscEnd::Pending(scanned) => {
                    if self.pending.len() > MAX_PENDING {
                        self.discard(2);
                        continue;
                    }
                    self.scanned = scanned;
                    break;
                }
            }
        }
        found
    }

    fn discard(&mut self, n: usize) {
        self.pending.drain(..n);
        self.scanned = 0;
    }
}

enum OscEnd {
    /// Body length and terminator length after the `ESC ]` introducer.
    Found(usize, usize),
    /// No terminator yet; bytes before this offset need not be searched again.
    Pending(usize),
}

/// Find the BEL or `ESC \\` that ends an OSC body, starting at `from`.
fn osc_end(data: &[u8], from: usize) -> OscEnd {
    let mut i = from;
    while i < data.len() {
        if data[i] == 0x07 {
            return OscEnd::Found(i, 1);
        }
        if data[i] == 0x1b {
            if i + 1 >= data.len() {
                // The next chunk decides whether this ESC starts the terminator.
                return OscEnd::Pending(i);
            }
            if data[i + 1] == b'\\' {
                return OscEnd::Found(i, 2);
            }
        }
        i += 1;
    }
    OscEnd::Pending(data.len())
}

/// `52 ; <selector> ; <base64>`. Empty selector means the clipboard.
/// A payload of `?` is a query and is ignored.
fn clipboard_payload(body: &[u8]) -> Option<String> {
    let body = std::str::from_utf8(body).ok()?;
    let mut parts = body.splitn(3, ';');
    if parts.next()? != "52" {
        return None;
    }
    let selector = parts.next()?;
    let payload = parts.next()?;
    if !selector.is_empty() && !selector.contains('c') {
        return None;
    }
    let payload = payload.trim();
    if payload == "?" || payload.is_empty() && selector.ends_with('?') {
        return None;
    }
    if payload.is_empty() {
        return Some(String::new());
    }
    decode_base64(payload)
}

fn decode_base64(input: &str) -> Option<String> {
    fn val(c: u8) -> Option<u8> {
        match c {
            b'A'..=b'Z' => Some(c - b'A'),
            b'a'..=b'z' => Some(c - b'a' + 26),
            b'0'..=b'9' => Some(c - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }

    let bytes: Vec<u8> = input
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .filter(|b| *b != b'=')
        .collect();
    if bytes.is_empty() || !bytes.iter().all(|b| val(*b).is_some()) {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() * 3 / 4);
    let mut i = 0;
    while i + 4 <= bytes.len() {
        let n = ((val(bytes[i]).unwrap() as u32) << 18)
            | ((val(bytes[i + 1]).unwrap() as u32) << 12)
            | ((val(bytes[i + 2]).unwrap() as u32) << 6)
            | (val(bytes[i + 3]).unwrap() as u32);
        out.push((n >> 16) as u8);
        out.push((n >> 8) as u8);
        out.push(n as u8);
        i += 4;
    }
    let rest = bytes.len() - i;
    if rest == 2 {
        let n =
            ((val(bytes[i]).unwrap() as u32) << 18) | ((val(bytes[i + 1]).unwrap() as u32) << 12);
        out.push((n >> 16) as u8);
    } else if rest == 3 {
        let n = ((val(bytes[i]).unwrap() as u32) << 18)
            | ((val(bytes[i + 1]).unwrap() as u32) << 12)
            | ((val(bytes[i + 2]).unwrap() as u32) << 6);
        out.push((n >> 16) as u8);
        out.push((n >> 8) as u8);
    } else if rest == 1 {
        return None;
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_bel_terminated_clipboard_write() {
        let mut sniffer = Osc52Sniffer::default();
        let b64 = base64_hello();
        let chunk = format!("hi\x1b]52;c;{b64}\x07there");
        assert_eq!(sniffer.push(chunk.as_bytes()), vec!["hello".to_string()]);
    }

    #[test]
    fn decodes_sequence_split_across_chunks() {
        let mut sniffer = Osc52Sniffer::default();
        let b64 = base64_hello();
        let seq = format!("\x1b]52;c;{b64}\x1b\\");
        let (a, b) = seq.split_at(6);
        assert!(sniffer.push(a.as_bytes()).is_empty());
        assert_eq!(sniffer.push(b.as_bytes()), vec!["hello".to_string()]);
    }

    #[test]
    fn ignores_clipboard_query() {
        let mut sniffer = Osc52Sniffer::default();
        assert!(sniffer.push(b"\x1b]52;c;?\x07").is_empty());
    }

    #[test]
    fn decodes_sequence_fed_one_byte_at_a_time() {
        let mut sniffer = Osc52Sniffer::default();
        let seq = format!("x\x1b]52;c;{}\x1b\\y", base64_hello());
        let mut found = Vec::new();
        for b in seq.as_bytes() {
            found.extend(sniffer.push(std::slice::from_ref(b)));
        }
        assert_eq!(found, vec!["hello".to_string()]);
    }

    #[test]
    fn unterminated_other_osc_does_not_hide_a_later_clipboard_write() {
        let mut sniffer = Osc52Sniffer::default();
        let chunk = format!("\x1b]0;title never ends {}", "z".repeat(10_000));
        assert!(sniffer.push(chunk.as_bytes()).is_empty());
        assert!(sniffer.pending.is_empty());
        let seq = format!("\x1b]52;c;{}\x07", base64_hello());
        assert_eq!(sniffer.push(seq.as_bytes()), vec!["hello".to_string()]);
    }

    fn base64_hello() -> String {
        // "hello"
        "aGVsbG8=".to_string()
    }
}
