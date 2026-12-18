use super::*;
use std::io::{BufRead, BufReader as Reader, ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};

// An isolated HTTP peer for the real daemon. Bound both an absent request
// and a truncated body so a broken implementation cannot hang the suite.
pub(super) fn next_chat(listener: &TcpListener) -> (TcpStream, Value) {
    let deadline = Instant::now() + Duration::from_secs(20);
    listener.set_nonblocking(true).unwrap();
    loop {
        assert!(Instant::now() < deadline, "missing provider request");
        let mut socket = match listener.accept() {
            Ok((socket, _)) => socket,
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(5));
                continue;
            }
            Err(e) => panic!("fixture listener: {e}"),
        };
        socket.set_nonblocking(false).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(8)))
            .unwrap();
        socket
            .set_write_timeout(Some(Duration::from_secs(8)))
            .unwrap();
        let mut reader = Reader::new(&mut socket);
        let mut first = String::new();
        reader.read_line(&mut first).unwrap();
        let mut len = 0;
        loop {
            let mut line = String::new();
            assert!(reader.read_line(&mut line).unwrap() > 0);
            if line.trim().is_empty() {
                break;
            }
            if let Some(size) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                len = size.trim().parse::<usize>().unwrap();
            }
        }
        assert!(len < 16 * 1024 * 1024);
        let mut body = vec![0; len];
        reader.read_exact(&mut body).unwrap();
        if !first.contains("/chat/completions") {
            write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{{\"data\":[]}}").unwrap();
            continue;
        }
        let request: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(request["stream"], true);
        return (socket, request);
    }
}

fn pump(app: &mut crate::Desktop, ctx: &egui::Context, ready: impl Fn(&crate::Desktop) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(25);
    loop {
        app.receive(ctx);
        assert!(app.online && app.error.is_empty(), "{}", app.error);
        if ready(app) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "missing daemon acknowledgement or event"
        );
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
#[ignore = "requires KEPIK_DESKTOP_TEST_DAEMON pointing at a built sibling daemon"]
fn owned_daemon_operator_note_keeps_live_progress_and_reads_fresh_after_reattach() {
    use crate::tr;
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let root = project.path().canonicalize().unwrap();
    std::fs::write(root.join("before.md"), "fixture").unwrap();
    let mut command = test_command(home.path());
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    command.env(
        "KEPIK_BASE_URL",
        format!("http://{}/v1", listener.local_addr().unwrap()),
    );
    let peer = thread::spawn(move || {
        for step in 0..=6 {
            let (mut socket, request) = next_chat(&listener);
            let input = request["messages"].to_string();
            assert!(input.contains("Inspect the folder."));
            if step > 0 {
                assert!(input.contains("Operator note: Check for changes."));
            }
            // The first two calls see one file. Another process adds a file
            // before call three. Only calls 3, 4 and 5 are a repeated result.
            if step == 3 {
                std::fs::write(root.join("added.md"), "new").unwrap();
            }
            if step >= 4 {
                assert!(input.contains("added.md"));
            }
            assert_eq!(
                input.contains("identical list_dir"),
                step == 6,
                "step {step}"
            );
            assert_eq!(
                input.contains("without visible text"),
                step == 5,
                "step {step}"
            );
            let (delta, reason) = match step {
                0 => (json!({"content":"I can inspect this folder."}), "stop"),
                6 => (
                    json!({"content":"The listing now includes added.md."}),
                    "stop",
                ),
                _ => (
                    json!({"tool_calls":[{"index":0,"id":format!("list{step}"),"type":"function",
                    "function":{"name":"list_dir","arguments":"{}"}}]}),
                    "tool_calls",
                ),
            };
            let frame = json!({"choices":[{"index":0,"delta":delta}]});
            let done = json!({"choices":[{"index":0,"delta":{},"finish_reason":reason}]});
            write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {frame}\n\ndata: {done}\n\ndata: [DONE]\n\n").unwrap();
        }
    });
    let ctx = egui::Context::default();
    let b = Bridge::launch(
        project.path().canonicalize().unwrap(),
        ctx.clone(),
        Ok(command),
    );
    assert!(matches!(receive(&b), Notice::Ready));
    let session = rpc(&b, "new", json!({})).unwrap();
    let sid = session["session"]["session_id"].as_str().unwrap();
    let snapshot = rpc(&b, "attach", json!({"session_id":sid})).unwrap();
    let mut app = crate::Desktop::with_bridge(
        &ctx,
        project.path().canonicalize().unwrap(),
        b,
        Default::default(),
    );
    app.online = true;
    app.session = sid.into();
    app.conversation.attach(&snapshot);
    app.draft = "Inspect the folder.".into();
    app.submit();
    pump(&mut app, &ctx, |app| {
        app.submitting.is_none() && app.conversation.latest_closed_turn().is_some()
    });
    let first = app.conversation.latest_closed_turn().unwrap().to_owned();
    app.attach(sid);
    pump(&mut app, &ctx, |app| app.opening.is_none());
    app.arm_override_note(first.clone());
    assert!(app.pending_override.is_some());
    app.draft = "Check for changes.".into();
    app.submit();
    assert_eq!(app.draft, "Check for changes.");
    pump(&mut app, &ctx, |app| {
        app.submitting.is_none()
            && app
                .conversation
                .latest_closed_turn()
                .is_some_and(|id| id != first)
    });
    peer.join().unwrap();
    assert!(app.draft.is_empty());
    assert!(!app.locked());
    let counts = format!("5 {} · 6 {}", tr("tool calls"), tr("model requests"));
    assert_eq!(app.conversation.tool_progress(), Some(counts.clone()));
    let last = app.conversation.latest_closed_turn().unwrap().to_owned();
    app.attach(sid);
    pump(&mut app, &ctx, |app| app.opening.is_none());
    assert_eq!(app.conversation.latest_closed_turn(), Some(last.as_str()));
    assert_eq!(app.conversation.tool_progress(), Some(counts));
    assert!(!app.locked());
}
