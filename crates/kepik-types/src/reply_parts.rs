use super::RpcResponse;
use serde::Deserialize;
use serde_json::Value;
use std::io;

/// A JSON string can double in size when quoted in the outer frame.
pub const REPLY_PART_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_REPLY_BYTES: usize = 256 * 1024 * 1024;

#[derive(Deserialize)]
struct Part {
    #[serde(rename = "_kepik_part")]
    offset: usize,
    total_bytes: usize,
    data: String,
}

struct Pending {
    id: Value,
    total: usize,
    text: String,
}

/// One per socket. The daemon sends snapshots in order. Other requests
/// (for example a model lookup) may finish between parts.
#[derive(Default)]
pub struct ReplyParts {
    pending: Option<Pending>,
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "Invalid conversation reply")
}

impl ReplyParts {
    pub fn is_pending(&self) -> bool {
        self.pending.is_some()
    }

    /// Return true only for a complete reply. Discard the socket on error.
    pub fn push(&mut self, response: &mut RpcResponse) -> io::Result<bool> {
        if !response
            .result
            .as_ref()
            .is_some_and(|r| r.get("_kepik_part").is_some())
        {
            if let Some(p) = &self.pending {
                if response.req_id.as_ref() == Some(&p.id) || response.id.as_ref() == Some(&p.id) {
                    return Err(invalid());
                }
            }
            return Ok(true);
        }
        let id = response
            .req_id
            .as_ref()
            .or(response.id.as_ref())
            .ok_or_else(invalid)?;
        if response.error.is_some() || response.id.as_ref().is_some_and(|alias| alias != id) {
            return Err(invalid());
        }
        let part: Part = serde_json::from_value(response.result.take().ok_or_else(invalid)?)
            .map_err(|_| invalid())?;
        let p = self.pending.get_or_insert_with(|| Pending {
            id: id.clone(),
            total: part.total_bytes,
            text: String::new(),
        });
        if p.id != *id
            || p.total != part.total_bytes
            || p.total > MAX_REPLY_BYTES
            || part.offset != p.text.len()
            || !(1..=REPLY_PART_BYTES).contains(&part.data.len())
            || part.data.len() > p.total.saturating_sub(part.offset)
        {
            return Err(invalid());
        }
        p.text.push_str(&part.data);
        if p.text.len() < p.total {
            return Ok(false);
        }
        let complete: Value = serde_json::from_str(&p.text).map_err(|_| invalid())?;
        self.pending = None;
        if !complete.is_object() || complete.get("_kepik_part").is_some() {
            return Err(invalid());
        }
        response.result = Some(complete);
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn reply(id: u32, result: Value) -> RpcResponse {
        RpcResponse::from_value(json!({"req_id":id,"id":id,"result":result})).unwrap()
    }

    fn part(offset: usize, total: usize, data: &str) -> RpcResponse {
        reply(
            1,
            json!({"_kepik_part":offset,"total_bytes":total,"data":data}),
        )
    }

    #[test]
    fn only_a_complete_snapshot_resolves_the_call() {
        let start = r#"{"row":"été"#;
        let end = r#"!"}"#;
        let n = start.len() + end.len();
        let mut parts = ReplyParts::default();
        assert!(!parts.push(&mut part(0, n, start)).unwrap());
        let mut other = reply(2, json!({"ok":true}));
        assert!(parts.push(&mut other).unwrap());
        assert_eq!(other.result.unwrap()["ok"], true);
        let mut last = part(start.len(), n, end);
        assert!(parts.push(&mut last).unwrap());
        assert_eq!(last.result.unwrap(), json!({"row":"été!"}));
        assert!(parts.push(&mut reply(1, json!({}))).unwrap());
    }

    #[test]
    fn parts_do_not_complete_the_wrong_alias() {
        let nested = r#"{"_kepik_part":0,"total_bytes":2,"data":"{}"}"#;
        assert!(ReplyParts::default()
            .push(&mut part(0, nested.len(), nested))
            .is_err());
        let mut start = part(0, 2, "{");
        start.id = Some(json!(7));
        assert!(ReplyParts::default().push(&mut start).is_err());
        let mut start = part(0, 2, "{");
        start.id = None;
        let mut parts = ReplyParts::default();
        assert!(!parts.push(&mut start).unwrap());
        assert!(parts.is_pending());
        let mut collision = reply(1, json!({}));
        collision.req_id = None;
        assert!(parts.push(&mut collision).is_err());
    }

    #[test]
    fn a_partial_snapshot_never_mixes_sockets_ids_or_offsets() {
        let mut other = part(1, 2, "}");
        other.req_id = Some(json!(7));
        for mut bad in [
            other,
            part(0, 2, "}"),
            part(2, 2, "}"),
            part(1, 3, "}"),
            part(1, 2, "}}"),
            part(1, 2, ""),
            part(1, 2, "!"),
            reply(1, json!({})),
        ] {
            let mut parts = ReplyParts::default();
            assert!(!parts.push(&mut part(0, 2, "{")).unwrap());
            assert!(parts.push(&mut bad).is_err());
        }
        for mut bad in [
            part(1, 2, "}"),
            part(0, MAX_REPLY_BYTES + 1, "{"),
            part(0, 2, "[]"),
            part(0, REPLY_PART_BYTES + 1, &"a".repeat(REPLY_PART_BYTES + 1)),
        ] {
            assert!(ReplyParts::default().push(&mut bad).is_err());
        }
    }
}
