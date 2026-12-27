//! Shared framing for provider event streams. Provider-specific terminal
//! conditions stay in each decoder so later bytes in a chunk can be ignored.

#[derive(Default)]
pub(super) struct Frames {
    partial: Vec<u8>,
    data: Option<String>,
    heartbeat: bool,
}

impl Frames {
    /// Scan only the new bytes. A complete line in one chunk stays borrowed;
    /// only a line spanning reads has to be assembled before decoding UTF-8.
    pub(super) fn next(
        &mut self,
        input: &mut &[u8],
        activity: &mut bool,
    ) -> Result<Option<String>, String> {
        while let Some(end) = input.iter().position(|&b| b == b'\n') {
            let (line, rest) = input.split_at(end);
            *input = &rest[1..];
            let line = if self.partial.is_empty() {
                line
            } else {
                self.partial.extend_from_slice(line);
                &self.partial
            };
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            let blank = line.is_empty();
            if !blank {
                if line.starts_with(b":") {
                    // Valid complete SSE comment/heartbeat lines (e.g. `: keepalive`,
                    // `: ping`) keep the stream alive during long reasoning pauses
                    // without counting as content activity.
                    if std::str::from_utf8(line).is_ok() {
                        self.heartbeat = true;
                    }
                } else {
                    // Activity includes framing (event, id, empty data).
                    *activity = true;
                    append_data(&mut self.data, line)?;
                }
            }
            self.partial.clear();
            if blank && self.data.is_some() {
                return Ok(self.data.take());
            }
        }
        self.partial.extend_from_slice(input);
        *input = &[];
        Ok(None)
    }

    /// Consume any valid SSE comment heartbeat observed since the last call.
    pub(super) fn take_heartbeat(&mut self) -> bool {
        std::mem::take(&mut self.heartbeat)
    }

    /// The provider adapters accept a final data line without a separator.
    pub(super) fn finish(&mut self) -> Result<Option<String>, String> {
        append_data(&mut self.data, &self.partial)?;
        self.partial.clear();
        Ok(self.data.take())
    }
}

fn append_data(data: &mut Option<String>, line: &[u8]) -> Result<(), String> {
    if let Some(raw) = line.strip_prefix(b"data:") {
        let field = std::str::from_utf8(raw)
            .map_err(|e| e.to_string())?
            .trim_start();
        if let Some(value) = data {
            value.push('\n');
            value.push_str(field);
        } else {
            *data = Some(field.to_owned());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_splits_preserve_utf8_crlf_empty_fields_and_final_data() {
        let bytes = ": ping\r\n\r\nevent: test\r\ndata:  🦔\r\ndata:\r\ndata:  suite\n\n\ndata:\n\ndata: café".as_bytes();
        for split in 0..=bytes.len() {
            let mut frames = Frames::default();
            let mut seen = Vec::new();
            let mut activity = false;
            for mut part in [&bytes[..split], &bytes[split..]] {
                while let Some(event) = frames.next(&mut part, &mut activity).unwrap() {
                    seen.push(event);
                }
                assert!(part.is_empty());
            }
            assert!(activity);
            seen.extend(frames.finish().unwrap());
            assert_eq!(seen, ["🦔\n\nsuite", "", "café"], "split {split}");
            assert!(frames.finish().unwrap().is_none());
        }
    }

    #[test]
    fn partial_lines_do_not_count_as_activity_and_later_input_stays_unread() {
        let mut frames = Frames::default();
        let mut activity = false;
        for byte in b": ping\r\n\ndata: [DONE]\r" {
            let mut input = std::slice::from_ref(byte);
            assert!(frames.next(&mut input, &mut activity).unwrap().is_none());
            assert!(!activity);
        }
        let mut rest = &b"\n\r\ndata: \xff\n\n"[..];
        assert_eq!(
            frames.next(&mut rest, &mut activity).unwrap().as_deref(),
            Some("[DONE]")
        );
        assert!(activity);
        assert_eq!(rest, b"data: \xff\n\n");
        assert!(frames.next(&mut rest, &mut activity).is_err());
    }

    #[test]
    fn valid_sse_comment_heartbeats_are_tracked_only_when_complete() {
        let mut frames = Frames::default();
        let mut activity = false;
        let mut partial = &b": keep"[..];
        assert!(frames.next(&mut partial, &mut activity).unwrap().is_none());
        assert!(!activity);
        assert!(!frames.take_heartbeat());

        let mut complete = &b"alive\n\n"[..];
        assert!(frames.next(&mut complete, &mut activity).unwrap().is_none());
        assert!(!activity);
        assert!(frames.take_heartbeat());
        assert!(!frames.take_heartbeat());

        let mut ping = &b": ping\r\n\r\n"[..];
        assert!(frames.next(&mut ping, &mut activity).unwrap().is_none());
        assert!(!activity);
        assert!(frames.take_heartbeat());
    }
}
