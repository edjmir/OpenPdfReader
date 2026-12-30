//! A content stream that can be changed in part: what does not change is written
//! back byte by byte.
//!
//! lopdf writes numbers with less precision than they may have, which is enough to
//! move the edge of a drawing by a pixel. And it can neither read the pictures
//! inside a stream (`BI … ID … EI`) that are compressed nor write any back, so
//! before it parses the stream each one becomes an operator of ours with the
//! picture as its only operand.

use std::collections::HashMap;
use std::ops::Range;

use lopdf::content::{Content, Operation};
use lopdf::Object;

use crate::WriteError;

/// The operator that stands for a picture. No PDF has it.
pub(crate) const PICTURE: &str = "OpenPdfReaderPicture";

pub(crate) struct ContentStream {
    pub(crate) operations: Vec<Operation>,
    /// Whether that is all there is: lopdf leaves out what comes after something
    /// it does not understand.
    pub(crate) whole: bool,
    bytes: Vec<u8>,
    /// Where each operator is in `bytes`, operands included. Empty if they could
    /// not be told apart.
    spans: Vec<Range<usize>>,
}

impl ContentStream {
    pub(crate) fn decode(bytes: &[u8]) -> Result<Self, WriteError> {
        let bytes = hide_pictures(bytes);
        let (content, whole) = match Content::decode_strict(&bytes) {
            Ok(content) => (content, true),
            Err(_) => (Content::decode(&bytes).map_err(|error| WriteError::Malformed(error.to_string()))?, false),
        };
        let operations = content.operations;
        let mut spans = spans(&bytes);
        let same = spans.len() == operations.len()
            && spans.iter().zip(&operations).all(|(span, operation)| {
                bytes[span.clone()].ends_with(operation.operator.as_bytes())
            });
        if !same {
            spans.clear();
        }
        Ok(Self { operations, whole, bytes, spans })
    }

    /// The stream with other operators in the place of some.
    pub(crate) fn encode(&self, mut changed: HashMap<usize, Vec<Operation>>) -> Result<Vec<u8>, WriteError> {
        let mut out = Vec::with_capacity(self.bytes.len());
        for (index, operation) in self.operations.iter().enumerate() {
            let one = std::slice::from_ref(operation);
            for operation in changed.get(&index).map_or(one, Vec::as_slice) {
                match (operation.operands.first(), self.spans.get(index)) {
                    (Some(Object::String(picture, _)), _) if operation.operator == PICTURE => {
                        out.extend_from_slice(picture);
                    }
                    (_, Some(span)) if !changed.contains_key(&index) => {
                        out.extend_from_slice(&self.bytes[span.clone()]);
                    }
                    _ => out.extend(
                        Content { operations: std::slice::from_ref(operation) }
                            .encode()
                            .map_err(|error| WriteError::Save(error.to_string()))?,
                    ),
                }
                out.push(b'\n');
            }
            changed.remove(&index);
        }
        Ok(out)
    }
}

/// Where each operator and its operands are.
fn spans(bytes: &[u8]) -> Vec<Range<usize>> {
    let mut spans = Vec::new();
    let mut start = None;
    // Inside an array, a dictionary or a string written in hexadecimal.
    let mut depth = 0;
    let mut at = 0;
    while at < bytes.len() {
        let end = token_end(bytes, at);
        let token = &bytes[at..end];
        if !(is_space(token[0]) || token[0] == b'%') {
            let start_here = *start.get_or_insert(at);
            match token[0] {
                b'[' | b'<' => depth += 1,
                b']' | b'>' => depth -= 1,
                first if depth == 0
                    && (first.is_ascii_alphabetic() || matches!(first, b'\'' | b'"'))
                    && !matches!(token, b"true" | b"false" | b"null") =>
                {
                    spans.push(start_here..end);
                    start = None;
                }
                _ => {}
            }
        }
        at = end;
    }
    spans
}

fn is_space(byte: u8) -> bool {
    matches!(byte, 0 | b'\t' | b'\n' | 12 | b'\r' | b' ')
}

fn is_delimiter(byte: u8) -> bool {
    matches!(byte, b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%')
}

/// Puts our operator in the place of each picture.
fn hide_pictures(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let end = token_end(bytes, at);
        let picture = (&bytes[at..end] == b"BI").then(|| picture_end(bytes, end)).flatten();
        match picture {
            Some(end) => {
                out.push(b'<');
                out.extend(bytes[at..end].iter().flat_map(|byte| format!("{byte:02X}").into_bytes()));
                out.extend_from_slice(b"> ");
                out.extend_from_slice(PICTURE.as_bytes());
                at = end;
            }
            None => {
                out.extend_from_slice(&bytes[at..end]);
                at = end;
            }
        }
    }
    out
}

/// Where the token that starts at `at` ends: a string, a comment or a word is
/// one, and so is each other character.
fn token_end(bytes: &[u8], at: usize) -> usize {
    let rest = &bytes[at..];
    let length = match rest[0] {
        b'(' => {
            let mut depth = 0;
            let mut escaped = false;
            rest.iter()
                .position(|&byte| {
                    match byte {
                        _ if escaped => {
                            escaped = false;
                            return false;
                        }
                        b'\\' => escaped = true,
                        b'(' => depth += 1,
                        b')' => depth -= 1,
                        _ => {}
                    }
                    depth == 0 && !escaped
                })
                .map(|last| last + 1)
        }
        b'%' => rest.iter().position(|byte| matches!(byte, b'\n' | b'\r')),
        b'/' => rest[1..].iter().position(|&byte| is_space(byte) || is_delimiter(byte)).map(|end| end + 1),
        byte if is_space(byte) || is_delimiter(byte) => Some(1),
        _ => rest.iter().position(|&byte| is_space(byte) || is_delimiter(byte)),
    };
    at + length.unwrap_or(rest.len())
}

/// Where the picture whose `BI` ends at `at` ends. Its data may have an `EI` too:
/// the one that ends it stands alone, and has text after it.
fn picture_end(bytes: &[u8], mut at: usize) -> Option<usize> {
    while at < bytes.len() {
        let end = token_end(bytes, at);
        if &bytes[at..end] == b"ID" {
            let data = end + 1;
            return bytes.get(data..)?.windows(2).enumerate().find_map(|(offset, pair)| {
                let start = data + offset;
                let after = &bytes[start + 2..];
                (pair == b"EI"
                    && is_space(bytes[start - 1])
                    && after.first().is_none_or(|&byte| is_space(byte))
                    && after.iter().take(12).all(|&byte| byte != 0 && (is_space(byte) || (32..127).contains(&byte))))
                .then_some(start + 2)
            });
        }
        at = end;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_does_not_change_comes_back_byte_by_byte() {
        let picture: &[u8] = b"BI /W 2 /H 2 /F /Fl ID \x00\xff EI\x00\x01 (\\ EI";
        let kept: &[u8] = b"/P <</MCID 0 /X [1 (a)] /Y true>> BDC";
        let mut stream = b"q (a BI \\) ID b) Tj ".to_vec();
        stream.extend_from_slice(picture);
        stream.extend_from_slice(b" Q /BI gs % BI\n");
        stream.extend_from_slice(kept);
        stream.extend_from_slice(b"[<41>-20.123456789(b)]TJ 88.0157480315 0 0 1 2 3 cm 5 w");
        let content = ContentStream::decode(&stream).unwrap();
        assert!(content.whole);
        let operators: Vec<&str> = content.operations.iter().map(|operation| operation.operator.as_str()).collect();
        assert_eq!(operators, ["q", "Tj", PICTURE, "Q", "gs", "BDC", "TJ", "cm", "w"]);
        assert_eq!(content.spans.len(), 9);

        let written = content.encode(HashMap::from([(8, vec![Operation::new("w", vec![7.into()])])])).unwrap();
        for part in [picture, kept, b"[<41>-20.123456789(b)]TJ", b"88.0157480315 0 0 1 2 3 cm", b"7 w"] {
            assert!(written.windows(part.len()).any(|window| window == part), "{}", String::from_utf8_lossy(part));
        }
        assert_eq!(ContentStream::decode(&written).unwrap().operations.len(), 9);
    }

    #[test]
    fn what_cannot_be_understood_is_said() {
        assert!(!ContentStream::decode(b"q (never closed Tj Q").unwrap().whole);
    }
}
