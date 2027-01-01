use super::*;

fn merge(home: &Path, provider: &str, change: Value) -> io::Result<()> {
    set(home, provider, &parse(&change)?)
}

#[test]
fn patch_is_scoped_durable_and_reversible() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    merge(
        home,
        "a",
        json!({"org/m":{"vision":true,"audio":false},"other":{"file":false}}),
    )
    .unwrap();
    merge(home, "b", json!({"org/m":{"vision":false}})).unwrap();
    merge(home, "a", json!({"org/m":{"audio":null,"tools":false}})).unwrap();
    let table = load(home).unwrap();
    assert_eq!(
        public(&table),
        json!({
            "a":{"org/m":{"vision":true,"tools":false},"other":{"file":false}},
            "b":{"org/m":{"vision":false}}
        })
    );
    let service = json!({"id":"org/m","vision":false,"tools":true,"audio":true});
    let mut row = service.clone();
    table["a"]["org/m"].project(&mut row);
    assert_eq!(row["reported"], json!({"vision":false,"tools":true}));
    assert_eq!(row["overrides"], json!({"vision":true,"tools":false}));
    assert_eq!(row["audio"], true);
    assert_eq!(row["vision"], true);
    assert_eq!(row["tools"], false);
    merge(home, "a", json!({"org/m":{"vision":null,"tools":null}})).unwrap();
    let saved: Value = serde_json::from_slice(&std::fs::read(home.join(FILE)).unwrap()).unwrap();
    assert_eq!(saved["models"]["a"], json!({"other":{"file":false}}));
    assert!(!load(home).unwrap()["a"].contains_key("org/m"));
    forget(home, "a").unwrap();
    assert_eq!(
        public(&load(home).unwrap()),
        json!({"b":{"org/m":{"vision":false}}})
    );
}

#[test]
fn the_table_is_parsed_again_only_when_the_file_changed() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let mut cached = Cached::default();
    assert!(cached.read(home).is_empty());
    let age = |secs| {
        let at = std::time::SystemTime::now() - std::time::Duration::from_secs(secs);
        let file = std::fs::File::options().write(true).open(home.join(FILE));
        file.unwrap().set_modified(at).unwrap();
    };
    merge(home, "a", json!({"m":{"vision":true,"audio":true}})).unwrap();
    // Too recent to trust the clock: the next write has the same length.
    assert_eq!(cached.read(home)["a"]["m"].fact("vision"), Some(true));
    std::fs::write(
        home.join(FILE),
        r#"{"models":{"a":{"m":{"vision":false}}}}"#,
    )
    .unwrap();
    assert_eq!(cached.read(home)["a"]["m"].fact("vision"), Some(false));
    age(60);
    let first = cached.read(home);
    assert!(Arc::ptr_eq(&first, &cached.read(home)));
    age(30);
    assert!(!Arc::ptr_eq(&first, &cached.read(home)));
    std::fs::remove_file(home.join(FILE)).unwrap();
    assert!(cached.read(home).is_empty());
}

#[test]
fn bad_changes_leave_the_whole_file_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let file = home.join(FILE);
    merge(home, "a", json!({"org/m":{"vision":true}})).unwrap();
    let saved = std::fs::read(&file).unwrap();
    for change in [
        json!({"":{"tools":false}}),
        json!({"id":{"tools":"true"}}),
        json!({"id":{"reasoning_levels":[]}}),
        json!({"id":{"reasoning_levels":["low","pretend"]}}),
        json!({"id":{"reasoning_field":"custom"}}),
        json!({"id":{"reasoning_field":"thinking","reasoning_levels":["none","high"]}}),
        json!({"id":{"vision":true},"id2":{"video":true,"arbitrary":1}}),
    ] {
        assert!(merge(home, "a", change.clone()).is_err(), "{change}");
        assert_eq!(std::fs::read(&file).unwrap(), saved);
    }
    std::fs::write(&file, b"{").unwrap();
    assert!(merge(home, "a", json!({"id":{"video":true}})).is_err());
    assert_eq!(std::fs::read(file).unwrap(), b"{");
}

#[test]
fn reasoning_edits_keep_the_requested_field_and_only_valid_levels() {
    let mut own = ModelOverride::default();
    own.apply(&json!({"reasoning_levels":["high","low","low"],"reasoning_field":"reasoning"}))
        .unwrap();
    assert_eq!(own.json()["reasoning_levels"], json!(["low", "high"]));
    let service = json!({"reasoning":true,"reasoning_field":"reasoning_effort","reasoning_levels":["low","max"],"reasoning_default":"max","reasoning_origin":"reported"});
    let mut row = service.clone();
    own.project(&mut row);
    assert_eq!(row["reasoning_levels"], json!(["low", "high"]));
    assert_eq!(
        row["reported"]["reasoning_levels"],
        service["reasoning_levels"]
    );
    assert_eq!(row["reasoning_field"], "reasoning");
    assert_eq!(row["reasoning_origin"], "manual");
    assert!(row.get("reasoning_default").is_none());
    own.apply(&json!({"reasoning":false})).unwrap();
    let mut hidden = service.clone();
    own.project(&mut hidden);
    assert_eq!(hidden["reasoning"], false);
    assert!(LEVEL_KEYS.iter().all(|key| hidden.get(key).is_none()));
    let mut toggle = ModelOverride::default();
    toggle
        .apply(&json!({"reasoning_field":"enable_thinking"}))
        .unwrap();
    let mut row = service;
    toggle.project(&mut row);
    assert_eq!(row["reasoning_levels"], json!(["none", "on"]));
    assert_eq!(row["reasoning_field"], "enable_thinking");
    assert_eq!(row["reported"]["reasoning_field"], "reasoning_effort");
    assert_eq!(row["reported"]["reasoning_levels"], json!(["low", "max"]));
}
