//! Bounded text views only. Mutation preconditions always use the original bytes.
use chardetng::{EncodingDetector, Iso2022JpDetection, Utf8Detection};
use encoding_rs::{DecoderResult, Encoding, UTF_16BE, UTF_16LE, UTF_8};
use std::borrow::Cow;
use std::io::{self, ErrorKind};

pub(super) struct Text<'a> {
    pub body: Cow<'a, str>,
    pub encoding: Option<&'static str>,
    pub invalid_at: Option<usize>,
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, message.into())
}

// Only infer unmarked wide text from a consistent ASCII zero-byte lane.
// Decoding and checking the entire bounded view is still required.
fn wide_width(bytes: &[u8]) -> Option<(usize, bool)> {
    let sample = &bytes[..bytes.len().min(4096)];
    for width in [4, 2] {
        let count = sample.len() / width;
        if count < 4 {
            continue;
        }
        for le in [true, false] {
            let at = if le { 0 } else { width - 1 };
            let hits = sample
                .chunks_exact(width)
                .filter(|unit| {
                    matches!(unit[at], b' '..=b'~' | b'\t' | b'\r' | b'\n')
                        && unit.iter().enumerate().all(|(i, b)| i == at || *b == 0)
                })
                .count();
            if hits * 4 >= count * 3 {
                return Some((width, le));
            }
        }
    }
    None
}

fn decode_encoded(bytes: &[u8], encoding: &'static Encoding, capped: bool) -> io::Result<String> {
    let mut decoder = encoding.new_decoder_without_bom_handling();
    let mut output = String::with_capacity(
        decoder
            .max_utf8_buffer_length_without_replacement(bytes.len())
            .ok_or_else(|| invalid("text size overflow"))?,
    );
    // A cut at the byte cap may split a character. A malformed sequence
    // inside the prefix is still an error, never a replacement character.
    match decoder
        .decode_to_string_without_replacement(bytes, &mut output, !capped)
        .0
    {
        DecoderResult::InputEmpty => Ok(output),
        _ => Err(invalid(format!("invalid {} text", encoding.name()))),
    }
}

fn wide(bytes: &[u8], width: usize, le: bool, capped: bool) -> io::Result<(&'static str, String)> {
    if width == 2 {
        let enc = if le { UTF_16LE } else { UTF_16BE };
        return Ok((enc.name(), decode_encoded(bytes, enc, capped)?));
    }
    let (units, remainder) = bytes.as_chunks::<4>();
    let mut output = String::with_capacity(bytes.len() / 4);
    for &unit in units {
        let value = if le {
            u32::from_le_bytes(unit)
        } else {
            u32::from_be_bytes(unit)
        };
        output.push(char::from_u32(value).ok_or_else(|| invalid("invalid UTF-32 character"))?);
    }
    if !capped && !remainder.is_empty() {
        return Err(invalid("incomplete UTF-32 character"));
    }
    Ok((if le { "UTF-32LE" } else { "UTF-32BE" }, output))
}

pub(super) fn decode(bytes: &[u8], capped: bool) -> io::Result<Text<'_>> {
    let mut invalid_at = None;
    let format = match bytes {
        [0xff, 0xfe, 0, 0, rest @ ..] => Some((rest, 4, true)),
        [0, 0, 0xfe, 0xff, rest @ ..] => Some((rest, 4, false)),
        [0xff, 0xfe, rest @ ..] => Some((rest, 2, true)),
        [0xfe, 0xff, rest @ ..] => Some((rest, 2, false)),
        _ if bytes.contains(&0) => wide_width(bytes).map(|(width, le)| (bytes, width, le)),
        _ => None,
    };
    let (encoding, mut body) = if let Some((data, width, le)) = format {
        let (name, decoded) = wide(data, width, le, capped)?;
        (Some(name), Cow::Owned(decoded))
    } else {
        let data = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
        match std::str::from_utf8(data) {
            Ok(text) => (None, Cow::Borrowed(text)),
            Err(e) if capped && (e.error_len().is_none() || data.contains(&0)) => {
                if e.error_len().is_some() {
                    invalid_at = Some(bytes.len() - data.len() + e.valid_up_to());
                }
                (
                    None,
                    Cow::Borrowed(
                        std::str::from_utf8(&data[..e.valid_up_to()]).expect("valid prefix"),
                    ),
                )
            }
            Err(_) if data.len() < 4 || data.len() != bytes.len() || data.contains(&0) => {
                return Err(invalid("read target is not UTF-8 or recognizable text"))
            }
            Err(e) => {
                // Bound the detector's work independently of file size.
                let start = e.valid_up_to().saturating_sub(128);
                let end = (start + 64 * 1024).min(data.len());
                let mut detector = EncodingDetector::new(Iso2022JpDetection::Deny);
                detector.feed(&data[start..end], !capped && end == data.len());
                let enc = detector.guess(None, Utf8Detection::Allow);
                if enc == UTF_8 {
                    return Err(invalid("invalid UTF-8 text"));
                }
                (
                    Some(enc.name()),
                    Cow::Owned(decode_encoded(data, enc, capped)?),
                )
            }
        }
    };
    if body.contains('\0')
        || (encoding.is_some()
            && body
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t' | '\x0c' | '\x1b')))
    {
        return Err(invalid("binary data in text file"));
    }
    if body
        .match_indices('\r')
        .any(|(i, _)| body.as_bytes().get(i + 1) != Some(&b'\n'))
    {
        body = Cow::Owned(body.replace("\r\n", "\n").replace('\r', "\n"));
    }
    Ok(Text {
        body,
        encoding,
        invalid_at,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_unicode_is_never_reinterpreted() {
        for bytes in [
            b"\xff\xfeX".as_slice(),
            b"\xfe\xff\xd8\x00",
            b"\xff\xfe\x00\x00A",
            b"\x00\x00\xfe\xff\x00\x11\x00\x00",
            b"\xef\xbb\xbftext\xff",
            b"a\x00bcdef",
        ] {
            assert!(decode(bytes, false).is_err(), "{bytes:?}");
        }
        let split = b"\xff\xfeA\x00\x3d\xd8";
        assert_eq!(decode(split, true).unwrap().body, "A");
        assert!(decode(split, false).is_err());
    }

    #[test]
    fn legacy_and_unmarked_text_views() {
        for enc in [
            encoding_rs::WINDOWS_1252,
            encoding_rs::WINDOWS_1251,
            encoding_rs::SHIFT_JIS,
        ] {
            let source = if enc == encoding_rs::WINDOWS_1252 {
                "Une fenêtre déjà ouverte à côté de la rivière, où il fait très chaud."
            } else if enc == encoding_rs::WINDOWS_1251 {
                "Это пример текстового файла, написанного на русском языке."
            } else {
                "これは日本語で書かれたテキストファイルの内容です。"
            };
            let (bytes, _, errors) = enc.encode(source);
            assert!(!errors);
            let result = decode(&bytes, false).unwrap();
            assert_eq!(result.encoding, Some(enc.name()));
            assert_eq!(result.body, source);
        }
        assert_eq!(
            decode(b"\xef\xbb\xbfhello\rworld\r\n", false).unwrap().body,
            "hello\nworld\n"
        );
        assert_eq!(decode(b"\0t\0e\0x\0t", false).unwrap().body, "text");
    }
}
