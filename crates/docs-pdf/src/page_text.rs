//! The text a reader sees on a rendered PDF, for tests that check what a document says.

use std::io::Read;

use flate2::read::ZlibDecoder;

use crate::pdf_writer::decode_winansi_byte;

/// Returns every string drawn on the document's pages, in drawing order, with PDF escapes undone.
pub(crate) fn page_text(pdf: &[u8]) -> String {
    let mut raw = String::new();
    let mut pos = 0usize;
    while let Some(rel) = pdf[pos..].windows(6).position(|w| w == b"stream") {
        let st = pos + rel + 6;
        let data_start = if pdf.get(st) == Some(&b'\r') && pdf.get(st + 1) == Some(&b'\n') {
            st + 2
        } else if matches!(pdf.get(st), Some(b'\n' | b'\r')) {
            st + 1
        } else {
            pos = st;
            continue;
        };
        let Some(end_rel) = pdf[data_start..].windows(9).position(|w| w == b"endstream") else {
            break;
        };
        let mut chunk = &pdf[data_start..data_start + end_rel];
        if chunk.ends_with(b"\r\n") {
            chunk = &chunk[..chunk.len() - 2];
        } else if chunk.ends_with(b"\n") || chunk.ends_with(b"\r") {
            chunk = &chunk[..chunk.len() - 1];
        }
        let mut buf = Vec::new();
        if ZlibDecoder::new(chunk).read_to_end(&mut buf).is_ok() {
            raw.push_str(&String::from_utf8_lossy(&buf));
        } else {
            raw.push_str(&String::from_utf8_lossy(chunk));
        }
        raw.push('\n');
        pos = data_start + end_rel + 9;
    }
    unescape(&raw)
}

fn unescape(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            match bytes[i + 1] {
                b'(' | b')' | b'\\' => {
                    out.push(bytes[i + 1] as char);
                    i += 2;
                }
                b'0'..=b'3'
                    if i + 3 < bytes.len()
                        && matches!(bytes[i + 2], b'0'..=b'7')
                        && matches!(bytes[i + 3], b'0'..=b'7') =>
                {
                    if let Ok(val) = u8::from_str_radix(&input[i + 1..i + 4], 8) {
                        out.push(decode_winansi_byte(val));
                    }
                    i += 4;
                }
                _ => {
                    out.push(bytes[i] as char);
                    i += 1;
                }
            }
        } else {
            out.push(bytes[i] as char);
            i += 1;
        }
    }
    out
}
