//! Reading model facts in the background, against a local server.
use super::super::tests::paired;
use super::*;
use std::sync::atomic::AtomicUsize;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::Semaphore;

const KEY: &str = "fixture-detection";

/// A provider whose model list can go offline or wait before it answers.
struct Service {
    base: String,
    reads: Arc<AtomicUsize>,
    list: Arc<Mutex<Option<Value>>>,
    gate: Arc<Semaphore>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Service {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn listed() -> Value {
    json!({"data":[
        {"id":"brief","context_length":8192,"vision":false,
         "supported_reasoning_efforts":["low","high"]},
        {"id":"other","context_length":8192,"vision":true}
    ]})
}

impl Service {
    async fn start() -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/gateway/v4", listener.local_addr().unwrap());
        let reads = Arc::new(AtomicUsize::new(0));
        let list = Arc::new(Mutex::new(Some(listed())));
        let gate = Arc::new(Semaphore::new(1000));
        let shared = (reads.clone(), list.clone(), gate.clone());
        let task = tokio::spawn(async move {
            loop {
                let (socket, _) = listener.accept().await.unwrap();
                let (reads, list, gate) = shared.clone();
                tokio::spawn(async move {
                    let mut request = BufReader::new(socket);
                    let mut first = String::new();
                    request.read_line(&mut first).await.unwrap();
                    let mut line = String::new();
                    while request.read_line(&mut line).await.unwrap() > 2 {
                        line.clear();
                    }
                    let mut answer = None;
                    // The launch endpoint adds /v1 to its base.
                    if first.starts_with("GET /gateway/v4/models ")
                        || first.starts_with("GET /gateway/v4/v1/models ")
                    {
                        reads.fetch_add(1, Ordering::SeqCst);
                        gate.acquire().await.unwrap().forget();
                        answer = list.lock().unwrap().clone();
                    }
                    let (status, body) = match answer {
                        Some(list) => ("200 OK", list.to_string()),
                        None => ("503 Offline", String::new()),
                    };
                    let reply = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = request.get_mut().write_all(reply.as_bytes()).await;
                });
            }
        });
        Self {
            base,
            reads,
            list,
            gate,
            task,
        }
    }

    fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }

    /// Save this server as a provider and forget everything it said, as after
    /// a restart.
    async fn save(&self, home: &Path) -> (Daemon, String) {
        let d = paired(home);
        let ask = |mut p: Value| {
            p["control"] = json!("test-ui");
            let d = d.clone();
            async move { d.settings_request(&p).await.unwrap() }
        };
        let preview = ask(
            json!({"op":"preview_provider","base_url":self.base,"key":KEY,
            "label":"Studio"}),
        )
        .await;
        let saved = ask(
            json!({"op":"save_provider","preview_id":preview["preview_id"],
            "key":KEY}),
        )
        .await;
        self.reads.store(0, Ordering::SeqCst);
        let id = saved["saved_provider"].as_str().unwrap().to_owned();
        (paired(home), id)
    }
}

fn chat(d: &Daemon, id: &str, model: &str) -> String {
    let started = d.start_paired_session(Some(&d.config.kepik_home), model, id);
    started.unwrap()["session_id"].as_str().unwrap().to_owned()
}

type Events = broadcast::Receiver<WireEvent>;

async fn next_state(events: &mut Events) -> Value {
    let wait = async {
        loop {
            let event = events.recv().await.unwrap();
            if event.event == "reasoning" {
                return serde_json::to_value(event).unwrap();
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), wait)
        .await
        .expect("a live reasoning state")
}

fn no_state(events: &mut Events) {
    while let Ok(event) = events.try_recv() {
        assert_ne!(event.event, "reasoning");
    }
}

async fn until(what: &str, done: impl Fn() -> bool) {
    for _ in 0..1000 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("{what}");
}

fn saved_facts(d: &Daemon, sid: &str) -> Value {
    let meta = d.open_client_journal(sid).unwrap().meta();
    meta.get("model_facts").cloned().unwrap_or_default()
}

fn idle(d: &Daemon) -> bool {
    let detections = d.settings.detections.lock().unwrap();
    detections.values().all(|detection| !detection.running)
}

async fn attach(d: &Daemon, params: Value) -> Value {
    let request = RpcRequest::new("attach", "attach", params);
    d.handle_request(request).await.result.unwrap()
}

#[tokio::test]
async fn an_older_chat_gets_its_levels_live_and_a_turn_keeps_them_offline() {
    let home = tempfile::tempdir().unwrap();
    let service = Service::start().await;
    let (d, id) = service.save(home.path()).await;
    let sid = chat(&d, &id, "brief");
    let rows = |sid: &str| d.open_client_journal(sid).unwrap().events().len();
    let before = rows(&sid);
    let mut events = d.subscribe_events();
    let opened = attach(&d, json!({"sid":sid})).await;
    assert_eq!(opened["reasoning"]["supported"], false);
    let state = next_state(&mut events).await;
    assert_eq!(state["session"], sid);
    assert_eq!(state["choices"], json!(["default", "low", "high"]));
    assert_eq!(state["composer"]["inputs"]["vision"]["value"], false);
    let again = attach(&d, json!({"session_id":sid})).await;
    assert_eq!(again["reasoning"]["levels"], json!(["low", "high"]));
    assert_eq!(service.reads(), 1);
    no_state(&mut events);
    // A new row would move the chat to the top of the list.
    assert_eq!(rows(&sid), before, "opening a chat writes nothing");
    d.start_chat(&json!({"session_id":sid,"text":"Hello"}))
        .await
        .unwrap();
    until("saved facts", || saved_facts(&d, &sid)["at"].is_u64()).await;

    *service.list.lock().unwrap() = None;
    let restarted = paired(home.path());
    let offline = attach(&restarted, json!({"session_id":sid})).await;
    assert_eq!(offline["reasoning"]["levels"], json!(["low", "high"]));
    assert!(restarted.settings.detections.lock().unwrap().is_empty());
    assert_eq!(service.reads(), 1);
}

#[tokio::test]
async fn a_failed_read_is_retried_and_tells_every_chat_that_waited() {
    let home = tempfile::tempdir().unwrap();
    let service = Service::start().await;
    let (d, id) = service.save(home.path()).await;
    *service.list.lock().unwrap() = None;
    let (first, second) = (chat(&d, &id, "brief"), chat(&d, &id, "brief"));
    let mut events = d.subscribe_events();
    let wait = || {
        let detections = d.settings.detections.lock().unwrap();
        let next = detections.values().next().unwrap().next.unwrap();
        next.saturating_duration_since(Instant::now()).as_secs()
    };
    let retry_now = || {
        let mut detections = d.settings.detections.lock().unwrap();
        detections.values_mut().next().unwrap().next = None;
    };
    attach(&d, json!({"session_id":first})).await;
    until("first failure", || idle(&d)).await;
    assert_eq!(service.reads(), 1);
    assert!((10..=15).contains(&wait()));
    attach(&d, json!({"session_id":second})).await;
    assert!(idle(&d), "a retry waits for its turn");
    retry_now();
    attach(&d, json!({"session_id":second})).await;
    until("second failure", || service.reads() == 2 && idle(&d)).await;
    assert!((50..=60).contains(&wait()));
    no_state(&mut events);
    // The server is back. The picker of a chat left open asks again.
    *service.list.lock().unwrap() = Some(listed());
    retry_now();
    d.reasoning_request(&json!({"session_id":first}))
        .await
        .unwrap();
    let mut told = BTreeSet::new();
    for _ in 0..2 {
        let state = next_state(&mut events).await;
        assert_eq!(state["levels"], json!(["low", "high"]));
        told.insert(state["session"].as_str().unwrap().to_owned());
    }
    assert_eq!(told, BTreeSet::from([first, second]));
    assert_eq!(service.reads(), 3);
}

#[tokio::test]
async fn a_chat_that_opens_during_the_read_is_told_too() {
    let home = tempfile::tempdir().unwrap();
    let service = Service::start().await;
    let (d, id) = service.save(home.path()).await;
    let chats = [chat(&d, &id, "brief"), chat(&d, &id, "other")];
    service.gate.forget_permits(usize::MAX);
    let mut events = d.subscribe_events();
    for sid in &chats {
        attach(&d, json!({"session_id":sid})).await;
    }
    until("one read", || service.reads() == 1).await;
    service.gate.add_permits(10);
    let mut told = BTreeMap::new();
    for _ in 0..2 {
        let state = next_state(&mut events).await;
        told.insert(state["session"].as_str().unwrap().to_owned(), state);
    }
    assert_eq!(told[&chats[0]]["levels"], json!(["low", "high"]));
    let other = &told[&chats[1]];
    assert_eq!(other["supported"], false);
    assert_eq!(other["composer"]["inputs"]["vision"]["value"], true);
    assert_eq!(service.reads(), 1);
}

#[tokio::test]
async fn an_account_changed_during_the_read_is_asked_itself() {
    let home = tempfile::tempdir().unwrap();
    let service = Service::start().await;
    let (d, id) = service.save(home.path()).await;
    let sid = chat(&d, &id, "brief");
    service.gate.forget_permits(usize::MAX);
    let mut events = d.subscribe_events();
    attach(&d, json!({"session_id":sid})).await;
    until("old read", || service.reads() == 1).await;
    let mut edit = d.settings.accounts.edit(&id).unwrap();
    edit.pool.changed();
    edit.commit().unwrap();
    service.gate.add_permits(1);
    until("new read", || service.reads() == 2).await;
    no_state(&mut events);
    assert!(d.reported_row(&id, "brief").is_none());
    service.gate.add_permits(10);
    assert_eq!(
        next_state(&mut events).await["levels"],
        json!(["low", "high"])
    );
}

#[tokio::test]
async fn a_typed_model_id_gets_its_levels_and_stays_the_choice() {
    let home = tempfile::tempdir().unwrap();
    let service = Service::start().await;
    let (d, id) = service.save(home.path()).await;
    let typed = json!({"op":"connect","control":"test-ui","provider":id,"model":"brief"});
    d.settings_request(&typed).await.unwrap();
    let sid = chat(&d, &id, "brief");
    let mut events = d.subscribe_events();
    attach(&d, json!({"session_id":sid})).await;
    assert_eq!(
        next_state(&mut events).await["levels"],
        json!(["low", "high"])
    );
    assert!(d.has_cached_catalog_model(&id, "brief").unwrap());
    assert!(!d.has_cached_catalog_model(&id, "other").unwrap());
}

#[tokio::test]
async fn facts_saved_long_ago_are_read_again_but_not_recent_ones() {
    let home = tempfile::tempdir().unwrap();
    let service = Service::start().await;
    let (d, id) = service.save(home.path()).await;
    let sid = chat(&d, &id, "brief");
    let mut old = json!({"provider":id,"model":"brief","reasoning_levels":["max"]});
    let keep = |facts: &Value| {
        let mut journal = d.open_client_journal(&sid).unwrap();
        journal.emit("meta", json!({"model_facts":facts})).unwrap();
    };
    let mut events = d.subscribe_events();
    old["at"] = json!(unix_seconds());
    keep(&old);
    let opened = attach(&d, json!({"session_id":sid})).await;
    assert_eq!(opened["reasoning"]["levels"], json!(["max"]));
    assert!(d.settings.detections.lock().unwrap().is_empty());
    old["at"] = json!(unix_seconds() - 2 * SAVED_FACTS_FRESH_SECS);
    keep(&old);
    let opened = attach(&d, json!({"session_id":sid})).await;
    assert_eq!(opened["reasoning"]["levels"], json!(["max"]));
    assert_eq!(
        next_state(&mut events).await["levels"],
        json!(["low", "high"])
    );
    d.start_chat(&json!({"session_id":sid,"text":"Hello"}))
        .await
        .unwrap();
    until("fresh facts", || {
        saved_facts(&d, &sid)["reasoning_levels"] == json!(["low", "high"])
    })
    .await;
}

#[tokio::test]
async fn a_turn_and_the_launch_endpoint_ask_for_facts_too() {
    let home = tempfile::tempdir().unwrap();
    let service = Service::start().await;
    let mut config = DaemonConfig::loopback(home.path());
    config.provider_base_url = service.base.clone();
    config.provider_api_key = KEY.into();
    let mut d = Daemon::new(config).unwrap();
    d.settings = Arc::new(Settings::new(home.path(), Some("test-ui".into())));
    let sid = "s_launch";
    Journal::create_session(home.path(), sid, home.path(), None, "brief").unwrap();
    let mut events = d.subscribe_events();
    attach(&d, json!({"session_id":sid})).await;
    assert!(d.settings.detections.lock().unwrap().is_empty());
    d.reasoning_request(&json!({"session_id":sid}))
        .await
        .unwrap();
    assert_eq!(
        next_state(&mut events).await["levels"],
        json!(["low", "high"])
    );

    let (d, id) = service.save(home.path()).await;
    let sid = chat(&d, &id, "brief");
    let mut events = d.subscribe_events();
    d.start_chat(&json!({"session_id":sid,"text":"Hello"}))
        .await
        .unwrap();
    assert_eq!(
        next_state(&mut events).await["levels"],
        json!(["low", "high"])
    );
}

#[tokio::test]
async fn model_settings_reach_every_open_chat_on_that_model() {
    let home = tempfile::tempdir().unwrap();
    let d = paired(home.path());
    let open = |model: &str, provider: &str| {
        let sid = chat(&d, provider, model);
        let socket = d.connections.register();
        socket.attach(Some(sid.clone()));
        (sid, socket)
    };
    let (first, _a) = open("m", "go");
    let (second, _b) = open("m", "go");
    let _other_model = open("n", "go");
    let _other_provider = open("m", "openrouter");
    chat(&d, "go", "m");
    let mut events = d.subscribe_events();
    d.settings_request(&json!({"op":"set_model_override","control":"test-ui",
        "provider":"go","model":"m","override":{"vision":false,"reasoning_levels":["low"]}}))
        .await
        .unwrap();
    let mut told = BTreeSet::new();
    for _ in 0..2 {
        let state = next_state(&mut events).await;
        assert_eq!(state["choices"], json!(["default", "low"]));
        assert_eq!(state["composer"]["inputs"]["vision"]["value"], false);
        told.insert(state["session"].as_str().unwrap().to_owned());
    }
    assert_eq!(told, BTreeSet::from([first.clone(), second]));
    no_state(&mut events);
    let reply = d
        .reasoning_request(&json!({"session_id":first,"effort":"low"}))
        .await
        .unwrap();
    assert!(reply.get("composer").is_none());
    let state = next_state(&mut events).await;
    assert_eq!(state["effort"], "low");
    assert_eq!(state["composer"]["inputs"]["vision"]["value"], false);
    // An older client offers Off here. It is the same request as Default.
    let off = json!({"session_id":first,"effort":"off"});
    assert_eq!(
        d.reasoning_request(&off).await.unwrap()["override"],
        "default"
    );
    let meta = d.open_client_journal(&first).unwrap().meta();
    assert_eq!(meta["reasoning_effort"], "default");
}

#[tokio::test]
async fn a_list_the_person_loads_reaches_the_chats_already_open() {
    let home = tempfile::tempdir().unwrap();
    let service = Service::start().await;
    let (d, id) = service.save(home.path()).await;
    let socket = d.connections.register();
    socket.attach(Some(chat(&d, &id, "brief")));
    let mut events = d.subscribe_events();
    let connect = json!({"op":"connect","control":"test-ui","provider":id});
    d.settings_request(&connect).await.unwrap();
    assert_eq!(
        next_state(&mut events).await["levels"],
        json!(["low", "high"])
    );
    // Loading the same list again has nothing new to say.
    d.settings_request(&connect).await.unwrap();
    no_state(&mut events);
}

#[tokio::test]
async fn a_refused_image_never_enters_the_queue() {
    let home = tempfile::tempdir().unwrap();
    let d = paired(home.path());
    let sid = chat(&d, "go", "m");
    d.settings_request(&json!({"op":"set_model_override","control":"test-ui",
        "provider":"go","model":"m","override":{"vision":false}}))
        .await
        .unwrap();
    let image = json!({"name":"shot.png","media_type":"image/png",
        "relative_path":"attachments-abcdef1234/shot.png"});
    let queue = json!({"session_id":sid,"text":"look","attachments":[image]});
    for refused in [
        d.queue(&queue).await.unwrap_err(),
        d.start_chat(&queue).await.unwrap_err(),
    ] {
        assert!(refused.to_string().contains("Images are disabled"));
    }
    let journal = d.open_client_journal(&sid).unwrap();
    assert!(!journal
        .events()
        .iter()
        .any(|row| row.kind() == Some("queue_added")));
}
