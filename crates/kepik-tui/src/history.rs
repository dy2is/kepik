//! Daemon history paging.
use crate::daemon_client::DaemonClient;
use crate::python_history::PythonHistoryProjector;
use crate::reducer::ProjectionReducer;
use crate::state::ViewState;
use serde_json::{json, Value};
use std::io;

use crate::theme::Theme;

pub(crate) const HISTORY_PAGE_SIZE: u64 = 200;

/// Return the daemon offset for one older page, or None when the loaded range
/// already begins at the oldest event. This is deliberately pure so bounds are
/// tested independently from transport and rendering.
#[cfg(test)]
pub(crate) fn older_history_start(loaded_start: u64, total: u64) -> Option<u64> {
    if loaded_start == 0 || total == 0 {
        return None;
    }
    Some(loaded_start.saturating_sub(HISTORY_PAGE_SIZE).min(total))
}

fn validate_history_page(mut previous: Option<u64>, events: &[Value]) -> io::Result<Option<u64>> {
    for event in events {
        let n = event.get("n").and_then(Value::as_u64).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "history event n is not an integer",
            )
        })?;
        if previous.is_some_and(|previous| n <= previous) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "history page repeats or reorders journal events",
            ));
        }
        previous = Some(n);
    }
    Ok(previous)
}

pub(crate) async fn load_python_history(
    client: &mut DaemonClient,
    session_id: &str,
    reducer: &mut ProjectionReducer,
    view: &mut ViewState,
    theme: &Theme,
) -> io::Result<Option<u64>> {
    let mut start = 0_u64;
    let mut total = None;
    let mut projector = PythonHistoryProjector::new(session_id);
    let mut last_n = None;
    let mut previous_n = None;

    loop {
        let response = client
            .request(
                "history",
                json!({
                    "session": session_id,
                    "session_id": session_id,
                    "start": start,
                }),
            )
            .await?;
        if let Some(error) = response.error {
            return Err(io::Error::other(format!(
                "daemon history failed: {}",
                error.message
            )));
        }
        let result = response.result.as_ref().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "daemon history returned no result",
            )
        })?;
        let page_total = result.get("total").and_then(Value::as_u64).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "history total is not an integer",
            )
        })?;
        if let Some(previous) = total {
            if page_total < previous {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "history total shrank during paged replay",
                ));
            }
        } else {
            total = Some(page_total);
        }
        let target_total = total.unwrap_or(page_total);
        let events = result
            .get("events")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "history events is not an array")
            })?;
        if events.len() > HISTORY_PAGE_SIZE as usize {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "history page exceeds the daemon page limit",
            ));
        }
        if start < target_total && events.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "history page made no progress before its total",
            ));
        }
        let remaining = target_total.saturating_sub(start) as usize;
        let events = &events[..events.len().min(remaining)];
        previous_n = validate_history_page(previous_n, events)?;
        let adapted = projector
            .adapt_history_page(events)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        last_n = adapted
            .iter()
            .filter_map(|event| event.journal_n)
            .max()
            .or(last_n);
        reducer.reduce_replay(&adapted, view, theme);
        let page_len = events.len() as u64;
        start = start.checked_add(page_len).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "history page offset overflowed")
        })?;
        if start >= target_total {
            return Ok(last_n);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::{SinkExt, StreamExt};
    use tokio::net::TcpListener;
    use tokio_tungstenite::{accept_async, tungstenite::Message};

    async fn replay(pages: Vec<(u64, Option<Value>)>) -> io::Result<Option<u64>> {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("ws://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = accept_async(stream).await.unwrap();
            for (offset, result) in pages {
                let request = socket.next().await.unwrap().unwrap();
                let request: kepik_types::RpcRequest =
                    serde_json::from_str(request.to_text().unwrap()).unwrap();
                assert_eq!(request.method, "history");
                assert_eq!(request.params["reply_parts"], true);
                assert_eq!(request.params["start"], offset);
                let Some(result) = result else {
                    let _ = socket.close(None).await;
                    return;
                };
                socket
                    .send(Message::Text(
                        json!({"req_id": request.req_id, "result": result})
                            .to_string()
                            .into(),
                    ))
                    .await
                    .unwrap();
            }
            let _ = socket.close(None).await;
        });
        let mut client = DaemonClient::connect(&endpoint).await.unwrap();
        let mut view = ViewState::new(80, 24);
        let mut reducer = ProjectionReducer::default();
        let theme = Theme::select_mode(crate::theme::ThemeMode::Dark).unwrap();
        let result =
            load_python_history(&mut client, "test-session", &mut reducer, &mut view, &theme).await;
        drop(client);
        server.await.unwrap();
        result
    }

    fn page(total: u64, rows: &[u64]) -> Option<Value> {
        let events: Vec<_> = rows
            .iter()
            .map(|n| json!({"n": n, "kind": "marker"}))
            .collect();
        Some(json!({"total": total, "events": events}))
    }

    #[tokio::test]
    async fn replay_rejects_overlapping_or_reordered_history() {
        for rows in [[9, 10], [12, 11]] {
            let error = replay(vec![(0, page(4, &[7, 9])), (2, page(4, &rows))])
                .await
                .unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        }
    }

    #[tokio::test]
    async fn replay_keeps_row_offsets_and_reports_disconnection() {
        assert_eq!(replay(vec![(0, page(0, &[]))]).await.unwrap(), None);
        assert_eq!(
            replay(vec![(0, page(4, &[7, 9])), (2, page(5, &[10, 12, 13]))])
                .await
                .unwrap(),
            Some(12)
        );
        assert!(replay(vec![(0, page(4, &[7, 9])), (2, None)])
            .await
            .is_err());
    }
}
