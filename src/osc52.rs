//! Sniff OSC 52 (clipboard) sequences out of a PTY byte stream.
//!
//! VTE 0.76 drops these sequences, so apps such as Codex cannot copy unless we
//! read them ourselves.

const MAX_PENDING: usize = 8 * 1024 * 1024;

#[derive(Debug, Default)]
pub struct Osc52Sniffer {
    pending: Vec<u8>,
}

impl Osc52Sniffer {
    pub fn push(&mut self, chunk: &[u8]) -> Vec<String> {
        self.pending.extend_from_slice(chunk);
        let mut found = Vec::new();
        loop {
            let Some(esc) = self.pending.iter().position(|b| *b == 0x1b) else {
                self.pending.clear();
                break;
            };
            if esc > 0 {
                self.pending.drain(..esc);
            }
            if self.pending.len() < 2 {
                break;
            }
            if self.pending[1] != b']' {
                self.pending.drain(..1);
                continue;
            }
            let Some((body_len, term_len)) = osc_end(&self.pending[2..]) else {
                if self.pending.len() > MAX_PENDING {
                    self.pending.drain(..2);
                    continue;
                }
                break;
            };
            let body = &self.pending[2..2 + body_len];
            if let Some(text) = clipboard_payload(body) {
                found.push(text);
            }
            self.pending.drain(..2 + body_len + term_len);
        }
        found
    }
}

/// Body length and terminator length after the `ESC ]` introducer.
fn osc_end(data: &[u8]) -> Option<(usize, usize)> {
    let mut i = 0;
    while i < data.len() {
        if data[i] == 0x07 {
            return Some((i, 1));
        }
        if data[i] == 0x1b {
            if i + 1 >= data.len() {
                return None;
            }
            if data[i + 1] == b'\\' {
                return Some((i, 2));
            }
        }
        i += 1;
    }
    None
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

    fn base64_hello() -> String {
        // "hello"
        "aGVsbG8=".to_string()
    }
}
