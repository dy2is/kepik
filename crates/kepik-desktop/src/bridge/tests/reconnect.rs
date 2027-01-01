//! A dropped socket must not end the daemon, whose stdin is the lease of the
//! running turn. A shell stands in for the process, this test for the socket.
use super::*;
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::WebSocketStream;

type Server = WebSocketStream<TcpStream>;

async fn read(socket: &mut Server) -> Value {
    loop {
        match socket.next().await.unwrap().unwrap() {
            Message::Text(text) => return serde_json::from_str(&text).unwrap(),
            _ => continue,
        }
    }
}

async fn write(socket: &mut Server, value: Value) {
    socket
        .send(Message::Text(value.to_string().into()))
        .await
        .unwrap();
}

/// Accept a client and pass the checks made before any prompt is sent.
async fn accept(listener: &TcpListener) -> (Server, Vec<Value>) {
    accept_during(listener, || {}).await
}

async fn accept_during(listener: &TcpListener, handshake: impl FnOnce()) -> (Server, Vec<Value>) {
    let (stream, _) = listener.accept().await.unwrap();
    let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
    handshake();
    let mut asked = Vec::new();
    for result in [
        json!({"protocol":kepik_types::PROTOCOL,"schema_version":kepik_types::SCHEMA_VERSION}),
        json!({"folderless":true,"effects_posture":"off","tools_posture":"off","enabled_tools":[],
            "effects_workspace":null,"effectful_tools_enabled":false,"tools":[],
            "deepthink":{"enabled":false},"mcp":{"enabled":false,"http_servers":[]},
            "sandbox":{"network":"isolated","command_root":"off"}}),
    ] {
        let request = read(&mut socket).await;
        write(
            &mut socket,
            json!({"req_id":request["req_id"],"result":result}),
        )
        .await;
        asked.push(request);
    }
    (socket, asked)
}

struct Daemon {
    dir: tempfile::TempDir,
    bridge: Bridge,
}

impl Daemon {
    /// `script` runs after the port is printed.
    fn start(port: u16, script: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut command = Command::new("sh");
        command
            .arg("-c")
            .arg(format!("echo {port}; {script}"))
            .env("OUT", dir.path());
        let bridge = Bridge::launch(None, egui::Context::default(), Ok(command));
        Self { dir, bridge }
    }

    /// The daemon saw the end of its stdin: every running turn is stopped.
    fn lease_ended(&self) -> bool {
        self.dir.path().join("end").exists()
    }

    fn next(&self) -> Notice {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(notice) = self.bridge.poll() {
                return notice;
            }
            assert!(Instant::now() < deadline, "no notice");
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn offline(&self) -> String {
        loop {
            if let Notice::Offline(reason) = self.next() {
                return reason;
            }
        }
    }
}

const LEASE: &str = "cat >/dev/null; echo end >\"$OUT/end\"";

fn serve<F: std::future::Future<Output = ()>>(
    run: impl FnOnce(TcpListener) -> F + Send + 'static,
) -> (u16, JoinHandle<()>) {
    let (send, port) = std::sync::mpsc::channel();
    let server = thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
                send.send(listener.local_addr().unwrap().port()).unwrap();
                run(listener).await;
            });
    });
    (port.recv().unwrap(), server)
}

#[test]
fn a_socket_can_deliver_other_events_and_replies_between_history_parts() {
    let snapshot = json!({"session":{"session_id":"s"},"replay":[
        {"session":"s","event":"user","text":"été 🦔","journal_n":1}
    ], "live_tail":[{"session":"s","event":"text","text":"suite","journal_n":2}]});
    let body = snapshot.to_string();
    let (port, server) = serve(move |listener| async move {
        let (mut socket, _) = accept(&listener).await;
        let request = read(&mut socket).await;
        assert_eq!(request["method"], "attach");
        assert_eq!(request["params"]["reply_parts"], true);
        let id = &request["req_id"];
        let cut = body.find('🦔').unwrap();
        let part = |offset: usize, data: &str| {
            json!({"req_id":id,"id":id,
            "result":{"_kepik_part":offset,"total_bytes":body.len(),"data":data}})
        };
        write(&mut socket, part(0, &body[..cut])).await;
        write(
            &mut socket,
            json!({"event":"tool_result","session":"other","id":id}),
        )
        .await;
        let other = read(&mut socket).await;
        assert_eq!(other["method"], "subagent_thread");
        assert_eq!(other["params"]["reply_parts"], true);
        // A daemon can ignore the opt-in and send its ordinary result.
        write(
            &mut socket,
            json!({"req_id":other["req_id"],"result":{"events":[]}}),
        )
        .await;
        write(&mut socket, part(cut, &body[cut..])).await;
        while !matches!(socket.next().await, None | Some(Err(_))) {}
    });
    let daemon = Daemon::start(port, LEASE);
    assert!(matches!(daemon.next(), Notice::Ready));
    let read = daemon
        .bridge
        .request("attach", json!({"session_id":"s"}))
        .unwrap();
    assert!(matches!(daemon.next(), Notice::Frame(v) if v["event"] == "tool_result"));
    let thread = daemon.bridge.request("subagent_thread", json!({})).unwrap();
    assert!(
        matches!(daemon.next(), Notice::Response {id,result:Ok(v),..} if id == thread && v == json!({"events":[]}))
    );
    assert!(
        matches!(daemon.next(), Notice::Response {id,result:Ok(v),..} if id == read && v == snapshot)
    );
    drop(daemon);
    server.join().unwrap();
}

#[test]
fn a_partial_history_is_abandoned_with_its_socket() {
    let (port, server) = serve(|listener| async move {
        for interrupted in [true, false] {
            let (mut socket, _) = accept(&listener).await;
            let request = read(&mut socket).await;
            let id = &request["req_id"];
            let data = if interrupted { "{" } else { "{}" };
            write(
                &mut socket,
                json!({"req_id":id,"id":id,
                "result":{"_kepik_part":0,"total_bytes":2,"data":data}}),
            )
            .await;
            if interrupted {
                socket.close(None).await.unwrap();
            } else {
                while !matches!(socket.next().await, None | Some(Err(_))) {}
            }
        }
    });
    let daemon = Daemon::start(port, LEASE);
    assert!(matches!(daemon.next(), Notice::Ready));
    let first = daemon.bridge.request("attach", json!({})).unwrap();
    assert!(
        matches!(daemon.next(), Notice::Response {id,result:Err(reason),..} if id == first && reason == INTERRUPTED)
    );
    assert!(matches!(daemon.next(), Notice::Frame(v) if v["event"] == RECONNECTED));
    let next = daemon.bridge.request("subagent_thread", json!({})).unwrap();
    assert!(
        matches!(daemon.next(), Notice::Response {id,result:Ok(v),..} if id == next && v == json!({}))
    );
    drop(daemon);
    server.join().unwrap();
}

#[test]
fn a_broken_series_closes_the_socket_without_displaying_its_payload() {
    let (port, server) = serve(|listener| async move {
        let (mut socket, _) = accept(&listener).await;
        let request = read(&mut socket).await;
        let id = &request["req_id"];
        write(
            &mut socket,
            json!({"req_id":id,"id":id,
            "result":{"_kepik_part":0,"total_bytes":50,"data":"incomplete"}}),
        )
        .await;
        write(
            &mut socket,
            json!({"req_id":id,"id":id,"result":{"other":"payload"}}),
        )
        .await;
        while !matches!(socket.next().await, None | Some(Err(_))) {}
    });
    let daemon = Daemon::start(port, LEASE);
    assert!(matches!(daemon.next(), Notice::Ready));
    daemon.bridge.request("attach", json!({})).unwrap();
    assert!(matches!(daemon.next(), Notice::Offline(reason) if reason == INVALID));
    assert!(daemon.lease_ended());
    server.join().unwrap();
}

#[test]
fn a_dropped_socket_keeps_the_lease_and_sends_nothing_twice() {
    let (port, server) = serve(|listener| async move {
        let (mut first, _) = accept(&listener).await;
        for method in ["chat", "model"] {
            assert_eq!(read(&mut first).await["method"], method);
        }
        // A server event cannot declare a local request lost.
        write(&mut first, json!({"event":RECONNECTED,"lost_sends":[1]})).await;
        write(&mut first, json!({"event":"resync_required","session":"s"})).await;
        first.close(None).await.unwrap();
        let (mut second, asked) = accept(&listener).await;
        assert_eq!(asked[1]["params"], json!({"scope":"launch"}));
        let request = read(&mut second).await;
        assert_eq!(request["method"], "attach");
        write(
            &mut second,
            json!({"req_id":request["req_id"],"result":{"again":true}}),
        )
        .await;
        while !matches!(second.next().await, None | Some(Err(_))) {}
    });
    let daemon = Daemon::start(port, LEASE);
    assert!(matches!(daemon.next(), Notice::Ready));
    let chat = daemon.bridge.request("chat", json!({"text":"x"})).unwrap();
    let model = daemon.bridge.request("model", json!({})).unwrap();
    assert!(matches!(daemon.next(), Notice::Frame(v) if v["event"] == "resync_required"));
    // The lost send has no invented result. Other requests can be repeated.
    assert!(
        matches!(daemon.next(), Notice::Response { id, result: Err(reason), .. }
        if id == model && reason == INTERRUPTED)
    );
    assert!(
        matches!(daemon.next(), Notice::Frame(v) if v["event"] == RECONNECTED && v["lost_sends"] == json!([chat]))
    );
    let attach = daemon.bridge.request("attach", json!({})).unwrap();
    assert!(
        matches!(daemon.next(), Notice::Response { id, result: Ok(v), .. }
        if id == attach && v["again"] == true)
    );
    assert!(!daemon.lease_ended(), "the turn must survive the socket");
    let Daemon { dir, bridge } = daemon;
    drop(bridge);
    assert!(dir.path().join("end").exists(), "closing still ends it");
    server.join().unwrap();
}

#[test]
fn sends_queued_during_a_handshake_are_rejected_before_transmission() {
    let (ready, wait) = std::sync::mpsc::channel();
    let (release, hold) = std::sync::mpsc::channel();
    const SENDS: [&str; 4] = ["chat", "override_refusal", "queue", "queue_cancel"];
    let (port, server) = serve(move |listener| async move {
        let (mut first, _) = accept(&listener).await;
        let attach = read(&mut first).await;
        assert_eq!(attach["method"], "attach");
        let snapshot = json!({"attached":true,"session":{"session_id":"s"}});
        write(
            &mut first,
            json!({"req_id":attach["req_id"],"result":snapshot}),
        )
        .await;
        for method in SENDS {
            assert_eq!(read(&mut first).await["method"], method);
        }
        first.close(None).await.unwrap();
        let (mut second, _) = accept_during(&listener, || {
            ready.send(()).unwrap();
            hold.recv_timeout(Duration::from_secs(10)).unwrap();
        })
        .await;
        loop {
            let request = read(&mut second).await;
            if request["method"] == "attach" {
                assert_eq!(request["params"]["session_id"], "s");
                write(
                    &mut second,
                    json!({"req_id":request["req_id"],"result":snapshot}),
                )
                .await;
                break;
            }
            write(
                &mut second,
                json!({"req_id":request["req_id"],"error":{
                "code":"not_attached","message":"send attach first"}}),
            )
            .await;
        }
        for method in SENDS {
            let request = read(&mut second).await;
            assert_eq!(request["method"], method);
            assert_eq!(request["params"]["session_id"], "s");
            assert_eq!(request["params"]["attempt"], 3);
            write(
                &mut second,
                json!({"req_id":request["req_id"],"result":{"accepted":true}}),
            )
            .await;
        }
        while !matches!(second.next().await, None | Some(Err(_))) {}
    });
    let daemon = Daemon::start(port, LEASE);
    assert!(matches!(daemon.next(), Notice::Ready));
    let attach = || {
        let expected = daemon
            .bridge
            .request("attach", json!({"session_id":"s"}))
            .unwrap();
        assert!(
            matches!(daemon.next(),Notice::Response{id,result:Ok(v),..} if id==expected && v["attached"]==true)
        );
    };
    attach();
    let enqueue = |attempt: u8| {
        SENDS.map(|m| {
            let mut params = json!({"session_id":"s","attempt":attempt});
            match m {
                "chat" | "queue" => params["text"] = json!("Hello"),
                "queue_cancel" => params["qid"] = json!("q"),
                _ => params["turn_id"] = json!("t"),
            }
            daemon.bridge.request(m, params).unwrap()
        })
    };
    let first = enqueue(1);
    wait.recv_timeout(Duration::from_secs(10)).unwrap();
    let second = enqueue(2);
    release.send(()).unwrap();
    assert!(
        matches!(daemon.next(), Notice::Frame(v) if v["event"] == RECONNECTED && v["lost_sends"] == json!(first))
    );
    for wanted in second {
        assert!(matches!(daemon.next(),Notice::Unsent{id,..} if id==wanted));
    }
    attach();
    let other = daemon
        .bridge
        .request("chat", json!({"session_id":"other","text":"Hello"}))
        .unwrap();
    assert!(matches!(daemon.next(),Notice::Unsent{id,..} if id==other));
    for wanted in enqueue(3) {
        assert!(
            matches!(daemon.next(), Notice::Response { id, result: Ok(v), .. }
            if id == wanted && v["accepted"] == true)
        );
    }
    drop(daemon);
    server.join().unwrap();
}

#[test]
fn a_daemon_that_is_gone_ends_offline() {
    // The process lives but no longer listens: give up and end the lease.
    let (port, server) = serve(|listener| async move {
        let (first, _) = accept(&listener).await;
        drop(listener);
        drop(first);
    });
    let daemon = Daemon::start(port, LEASE);
    assert_eq!(daemon.offline(), DISCONNECTED);
    assert!(daemon.lease_ended());
    server.join().unwrap();

    // The process dies while its socket still looks open.
    let (stop, stopped) = oneshot::channel::<()>();
    let (port, server) = serve(|listener| async move {
        let _first = accept(&listener).await;
        let _ = stopped.await;
    });
    let daemon = Daemon::start(port, "while [ ! -e \"$OUT/die\" ]; do sleep 0.05; done");
    assert!(matches!(daemon.next(), Notice::Ready));
    std::fs::write(daemon.dir.path().join("die"), "").unwrap();
    assert_eq!(daemon.offline(), DISCONNECTED);
    stop.send(()).unwrap();
    server.join().unwrap();
}

#[test]
fn a_socket_that_keeps_dropping_ends_offline() {
    let (count, counted) = std::sync::mpsc::channel();
    let (port, server) = serve(|listener| async move {
        while let Ok((socket, _)) = timeout(Duration::from_secs(3), accept(&listener)).await {
            count.send(()).unwrap();
            drop(socket);
        }
    });
    let daemon = Daemon::start(port, LEASE);
    assert_eq!(daemon.offline(), DISCONNECTED);
    assert!(daemon.lease_ended());
    server.join().unwrap();
    assert_eq!(counted.iter().count(), 1 + MAX_RECONNECTS);
}

/// The whole path with the real daemon, through a relay that can be cut.
#[test]
#[ignore = "requires KEPIK_DESKTOP_TEST_DAEMON pointing at a built sibling daemon"]
fn owned_daemon_finishes_its_reply_after_the_socket_drops() {
    use std::io::{copy, Write};
    use std::net::{Shutdown, TcpListener, TcpStream};
    use std::sync::{Arc, Mutex};
    let home = tempfile::tempdir().unwrap();
    let provider = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", provider.local_addr().unwrap());
    let (release, wait) = std::sync::mpsc::channel::<()>();
    let peer = thread::spawn(move || {
        let (mut socket, _) = continuations::next_chat(&provider);
        write!(
            socket,
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        for text in ["First", " second"] {
            let evt =
                json!({"choices":[{"index":0,"delta":{"content":text},"finish_reason":null}]});
            write!(socket, "data: {evt}\n\n").unwrap();
            socket.flush().unwrap();
            if text == "First" {
                wait.recv_timeout(Duration::from_secs(30)).unwrap();
            }
        }
        write!(socket, "data: [DONE]\n\n").unwrap();
    });
    let relay = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = relay.local_addr().unwrap().port();
    let open = Arc::new(Mutex::new(Vec::<TcpStream>::new()));
    let (file, sockets) = (home.path().join("test-port"), open.clone());
    thread::spawn(move || {
        for client in relay.incoming() {
            let client = client.unwrap();
            let real: u16 = std::fs::read_to_string(&file)
                .unwrap()
                .trim()
                .parse()
                .unwrap();
            let daemon = TcpStream::connect(("127.0.0.1", real)).unwrap();
            for (from, to) in [(&client, &daemon), (&daemon, &client)] {
                let (mut from, mut to) = (from.try_clone().unwrap(), to.try_clone().unwrap());
                thread::spawn(move || {
                    let _ = copy(&mut from, &mut to);
                    let _ = to.shutdown(Shutdown::Both);
                });
            }
            sockets.lock().unwrap().push(client);
        }
    });
    // The daemon keeps the stdin of the shell, so the lease is the real one.
    let real = test_command(home.path());
    let mut command = Command::new("sh");
    command.env_clear();
    for (key, value) in real.as_std().get_envs() {
        if let Some(value) = value {
            command.env(key, value);
        }
    }
    command
        .env("KEPIK_BASE_URL", url)
        .env("REAL", real.as_std().get_program())
        .arg("-c")
        .arg(format!(
            "\"$REAL\" \"$@\" | {{ read -r p; echo \"$p\" >\"$KEPIK_HOME/test-port\"; echo {port}; cat >/dev/null; }}"
        ))
        .arg("sh");
    let bridge = Bridge::launch(None, egui::Context::default(), Ok(command));
    assert!(matches!(receive(&bridge), Notice::Ready));
    let sid = rpc(&bridge, "new", json!({})).unwrap()["session"]["session_id"].take();
    rpc(&bridge, "attach", json!({"session_id":sid})).unwrap();
    bridge
        .request("chat", json!({"session_id":sid,"text":"long reply"}))
        .unwrap();
    while !matches!(receive(&bridge), Notice::Frame(v) if v["event"] == "text") {}
    for socket in open.lock().unwrap().drain(..) {
        socket.shutdown(Shutdown::Both).unwrap();
    }
    while !matches!(receive(&bridge), Notice::Frame(v) if v["event"] == RECONNECTED) {}
    let snapshot = rpc(&bridge, "attach", json!({"session_id":sid})).unwrap();
    let mut view = crate::conversation::Conversation::default();
    view.attach(&snapshot);
    assert!(view.busy(), "the turn must still run");
    release.send(()).unwrap();
    loop {
        if let Notice::Frame(v) = receive(&bridge) {
            if v["event"] == "turn_end" {
                assert_eq!(v["reason"], "done", "{v}");
                break;
            }
        }
    }
    let snapshot = rpc(&bridge, "attach", json!({"session_id":sid})).unwrap();
    let replay = snapshot["replay"].as_array().unwrap();
    let count = |kind: &str| replay.iter().filter(|e| e["event"] == kind).count();
    assert_eq!((count("user"), count("provider_request")), (1, 1));
    assert!(replay
        .iter()
        .any(|e| e["event"] == "assistant" && e["text"] == "First second"));
    peer.join().unwrap();
}
