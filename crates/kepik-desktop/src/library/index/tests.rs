use super::super::marks::Change;
use super::*;
use chrono::TimeZone;
use serde_json::json;

fn session(id: &str, ms: i64, cwd: Option<&str>) -> Value {
    json!({"session_id":id, "cwd":cwd, "title":format!("Question {id}"),
        "updated_at_ms":ms, "snippet":"Recent reply"})
}

fn query(raw: &str) -> Filter {
    Filter {
        query: raw.into(),
        ..Filter::default()
    }
}

fn ids(rows: &[Row]) -> Vec<&str> {
    rows.iter().map(|r| r.id.as_str()).collect()
}

#[test]
fn every_dated_conversation_has_a_local_cue_without_changing_titles_or_search_targets() {
    let today = Local::now().date_naive();
    let stamp = |hour| {
        today
            .and_hms_opt(hour, 5, 0)
            .unwrap()
            .and_local_timezone(Local)
            .earliest()
            .unwrap()
            .timestamp_millis()
    };
    let repeated = |id, hour, path: Option<&str>, ending| {
        let mut row = session(id, stamp(hour), path);
        row["title"] = json!(format!("Prepare the exhibition in {ending}"));
        row
    };
    let mut index = Index::default();
    let prefs = tempfile::tempdir().unwrap();
    let mut marks = Marks::load(Some(prefs.path().join("desktop.json"))).unwrap();
    let first = repeated("a", 16, Some("C:/Atlas"), "Paris");
    let second = repeated("b", 13, Some("c:\\atlas"), "Rome");
    let other = repeated("elsewhere", 14, Some("/other"), "London");
    let chat = repeated("chat", 12, None, "Paris");
    index.merge(&json!({"sessions":[&second,other,chat,&first]}), "", false);
    let visible = index.rows(&marks, &Filter::default());
    assert_eq!(ids(&visible), ["a", "elsewhere", "b", "chat"]);
    assert_eq!(visible[0].title, "Prepare the exhibition in Paris");
    assert_eq!(visible[0].time_hint.as_deref(), Some("16:05"));
    assert_eq!(visible[2].time_hint.as_deref(), Some("13:05"));
    assert_eq!(visible[1].time_hint.as_deref(), Some("14:05"));
    assert_eq!(visible[3].time_hint.as_deref(), Some("12:05"));
    let mut hit = second.clone();
    hit["turn_id"] = json!("arrival");
    hit["match_journal_n"] = json!(22);
    index.merge(&json!({"sessions":[hit]}), "Rome", false);
    let single = index.rows(&marks, &query("Rome"));
    assert_eq!(ids(&single), ["b"]);
    assert_eq!(single[0].time_hint.as_deref(), Some("13:05"));
    assert_eq!(single[0].turn_id.as_deref(), Some("arrival"));
    assert_eq!(single[0].match_journal_n, Some(22));
    marks.apply("b", Change::Pin(true)).unwrap();
    let split = index.rows(&marks, &Filter::default());
    assert!(split.iter().all(|row| row.time_hint.is_some()));
}

#[test]
fn equal_local_minutes_and_missing_times_use_stable_positions() {
    let mut index = Index::default();
    let marks = Marks::default();
    let make = |id, stamp| {
        let mut item = session(id, stamp, None);
        item["title"] = json!("Review");
        item
    };
    let page = json!({"sessions":[make("b", 15), make("unknown", 0), make("a", 15)]});
    index.merge(&page, "", false);
    let visible = index.rows(&marks, &Filter::default());
    assert_eq!(ids(&visible), ["a", "b", "unknown"]);
    let a = visible[0].time_hint.as_deref().unwrap();
    let b = visible[1].time_hint.as_deref().unwrap();
    assert!(a.starts_with("1/3  ·  ") && b.starts_with("2/3  ·  "));
    assert_eq!(&a[1..], &b[1..]);
    assert_eq!(visible[2].time_hint.as_deref(), Some("3/3"));
    index.merge(&json!({"sessions":[make("a", 15)]}), "", false);
    let rows = index.rows(&marks, &Filter::default());
    let time = rows[0].time_hint.as_deref().unwrap();
    assert!(time.contains("19") && time.contains(':') && !time.contains('·'));
}

#[test]
fn current_message_hits_survive_a_rewind_but_cannot_change_project_scope() {
    let mut index = Index::default();
    let marks = Marks::default();
    index.merge(&json!({"sessions":[session("a",30,None)]}), "", false);
    let mut hit = session("a", 10, None);
    hit["snippet"] = json!("The apricot note");
    hit["turn_id"] = json!("original");
    hit["match_role"] = json!("user");
    index.merge(&json!({"sessions":[hit]}), "apricot", false);
    let rows = index.rows(&marks, &query("apricot"));
    assert_eq!(ids(&rows), ["a"]);
    assert_eq!(rows[0].turn_id.as_deref(), Some("original"));
    hit["cwd"] = json!("/other");
    hit["updated_at_ms"] = json!(40);
    index.merge(&json!({"sessions":[hit]}), "apricot", false);
    assert!(index.rows(&marks, &query("apricot")).is_empty());
}

#[test]
fn separate_pages_keep_latest_rows_and_exact_query_targets() {
    let mut index = Index::default();
    let marks = Marks::default();
    index.merge(
        &json!({"sessions":[session("a", 30, None), session("b", 20, None)]}),
        "",
        false,
    );
    index.merge(
        &json!({"sessions":[session("a", 10, None), session("c", 20, None)]}),
        "",
        true,
    );
    assert_eq!(
        ids(&index.rows(&marks, &Filter::default())),
        ["a", "b", "c"]
    );
    let mut hit = session("a", 30, None);
    hit["snippet"] = json!("Café historique");
    hit["turn_id"] = json!("first");
    hit["match_role"] = json!("assistant");
    index.merge(&json!({"sessions":[hit]}), "cafe", false);
    index.merge(
        &json!({"sessions":[session("outside", 45, Some("/other"))]}),
        "cafe",
        true,
    );
    let matches = index.rows(&marks, &query(" cafe "));
    assert_eq!(ids(&matches), ["outside", "a"]);
    assert_eq!(matches[1].snippet.as_deref(), Some("Café historique"));
    assert_eq!(matches[1].turn_id.as_deref(), Some("first"));
    assert_eq!(matches[1].match_role.as_deref(), Some("assistant"));
    assert!(index.rows(&marks, &query("another query")).is_empty());
    let ordinary = index.rows(&marks, &Filter::default());
    assert_eq!(ids(&ordinary), ["a", "b", "c"]);
    assert_eq!(ordinary[0].snippet.as_deref(), Some("Recent reply"));
    assert!(ordinary[0].turn_id.is_none());
    index.merge(&json!({"sessions":[session("a", 41, None)]}), "", false);
    // Both the vanished conversation and the earlier revision are obsolete.
    assert!(index.rows(&marks, &query("cafe")).is_empty());
    assert!(index.projects().is_empty());
}

#[test]
fn renamed_titles_pins_and_archive_are_independent_of_message_hits() {
    let home = tempfile::tempdir().unwrap();
    let mut marks = Marks::load(Some(home.path().join("desktop.json"))).unwrap();
    let mut index = Index::default();
    index.merge(&json!({"sessions":[session("a", 30, None), session("b", 20, None),session("c", 10, None)]}), "", false);
    marks.apply("c", Change::Pin(true)).unwrap();
    marks
        .apply("b", Change::Rename("Résumé de l’été".into()))
        .unwrap();
    marks.apply("b", Change::Archive(true)).unwrap();
    let rows = index.rows(&marks, &Filter::default());
    assert_eq!(ids(&rows), ["c", "a"]);
    assert_eq!(rows[0].group, Group::Pinned);
    let archived = Filter {
        archived: true,
        ..Filter::default()
    };
    assert_eq!(ids(&index.rows(&marks, &archived)), ["b"]);
    let matches = index.rows(&marks, &query("ete \"resume de\""));
    assert_eq!(ids(&matches), ["b"]);
    assert_eq!(matches[0].group, Group::Archived);
    assert_eq!(matches[0].title, "Résumé de l’été");
    assert!(matches[0].turn_id.is_none());
    marks.apply("b", Change::Archive(false)).unwrap();
    marks.apply("c", Change::Pin(false)).unwrap();
    assert_eq!(
        ids(&index.rows(&marks, &Filter::default())),
        ["a", "b", "c"]
    );
}

#[test]
fn drafts_stay_local_distinct_and_visible_in_their_scope() {
    let mut index = Index::default();
    let marks = Marks::default();
    index.merge(
        &json!({"sessions":[session("known", 42, Some("/repo"))]}),
        "",
        false,
    );
    let drafts = BTreeMap::from([
        ("@".into(), "Start a chat".into()),
        ("@/repo".into(), "Start a project thread".into()),
        (
            "known".into(),
            format!("{} nouvelle idée", "雪".repeat(220)),
        ),
        ("pending".into(), "Not yet submitted".into()),
        ("spaces".into(), "  ".into()),
    ]);
    let scopes = BTreeMap::from([
        ("@".into(), None),
        ("@/repo".into(), Some(PathBuf::from("/repo"))),
        ("pending".into(), Some(PathBuf::from("/pending"))),
    ]);
    index.set_drafts(&drafts, &scopes);
    let all = index.rows(&marks, &Filter::default());
    assert_eq!(ids(&all), ["known", "@", "@/repo", "pending"]);
    assert!(all.iter().all(|r| r.draft && r.group == Group::Drafts));
    let matches = index.rows(&marks, &query("idee"));
    assert_eq!(ids(&matches), ["known"]);
    assert_eq!(matches[0].title, "Question known");
    assert!(matches[0]
        .snippet
        .as_ref()
        .unwrap()
        .contains("nouvelle idée"));
    let pending = Filter {
        scope: Scope::Project("/pending".into()),
        ..Filter::default()
    };
    assert_eq!(ids(&index.rows(&marks, &pending)), ["pending"]);
    let chats = Filter {
        scope: Scope::Chats,
        ..Filter::default()
    };
    assert_eq!(ids(&index.rows(&marks, &chats)), ["@"]);
    index.set_drafts(&BTreeMap::new(), &BTreeMap::new());
    let rows = index.rows(&marks, &Filter::default());
    assert_eq!(ids(&rows), ["known"]);
    assert!(!rows[0].draft);
}

#[test]
fn verified_original_only_collapses_in_all_recents_until_changed_or_restored() {
    let home = tempfile::tempdir().unwrap();
    let prefs = home.path().join("desktop.json");
    let mut marks = Marks::load(Some(prefs.clone())).unwrap();
    let mut index = Index::default();
    let mut project = session("project", 52, Some("/repo"));
    project["continued_from"] = json!("chat");
    project["original_updated_at_ms"] = json!(40);
    project["original_unchanged"] = json!(true);
    let load = |index: &mut Index, ts: i64, child: &Value| {
        index.merge(
            &json!({"sessions":[session("chat", ts, None),child]}),
            "",
            false,
        );
    };
    load(&mut index, 40, &project);
    let all = Filter::default();
    assert_eq!(ids(&index.rows(&marks, &all)), ["project"]);
    assert_eq!(
        ids(&index.rows(&marks, &query("question"))),
        ["project", "chat"]
    );
    let chats = Filter {
        scope: Scope::Chats,
        ..Filter::default()
    };
    let rows = index.rows(&marks, &chats);
    assert_eq!(ids(&rows), ["chat"]);
    assert!(rows[0].original);

    load(&mut index, 60, &project);
    assert_eq!(ids(&index.rows(&marks, &all)), ["chat", "project"]);
    load(&mut index, 40, &project);
    index.set_drafts(
        &BTreeMap::from([("chat".into(), "New draft".into())]),
        &BTreeMap::new(),
    );
    assert_eq!(ids(&index.rows(&marks, &all)), ["chat", "project"]);
    index.set_drafts(&BTreeMap::new(), &BTreeMap::new());
    marks.apply("chat", Change::Archive(true)).unwrap();
    marks.apply("chat", Change::Archive(false)).unwrap();
    let reopened = Marks::load(Some(prefs)).unwrap();
    assert_eq!(ids(&index.rows(&reopened, &all)), ["project", "chat"]);
    project["original_unchanged"] = json!(false);
    load(&mut index, 40, &project);
    assert_eq!(
        ids(&index.rows(&Marks::default(), &all)),
        ["project", "chat"]
    );
}

#[test]
fn handled_follow_ups_do_not_bring_back_a_collapsed_original() {
    let home = tempfile::tempdir().unwrap();
    let mut marks = Marks::load(Some(home.path().join("desktop.json"))).unwrap();
    let mut project = session("project", 52, Some("/repo"));
    project["continued_from"] = json!("chat");
    project["original_updated_at_ms"] = json!(40);
    project["original_unchanged"] = json!(true);
    let mut index = Index::default();
    index.merge(
        &json!({"sessions":[session("chat", 40, None), project]}),
        "",
        false,
    );
    marks
        .apply("project", Change::Handled(vec!["q_1".into()]))
        .unwrap();
    let all = Filter::default();
    assert_eq!(ids(&index.rows(&marks, &all)), ["project"]);
}

#[test]
fn projects_are_compared_without_opening_them() {
    let mut index = Index::default();
    index.merge(
        &json!({"sessions":[
            session("win", 10, Some(r"\\?\C:\Repo")),
            session("other_win", 20, Some("c:/repo/")),
            session("unix", 30, Some("/a")),
            session("other_unix", 40, Some("/A")),
            session("share", 50, Some(r"\\?\UNC\Server\Share")),
        ]}),
        "",
        false,
    );
    let marks = Marks::default();
    let rows = |p: &str| {
        index.rows(
            &marks,
            &Filter {
                scope: Scope::Project(p.into()),
                ..Filter::default()
            },
        )
    };
    assert_eq!(index.projects().len(), 4);
    assert_eq!(ids(&rows("C:/REPO")), ["other_win", "win"]);
    assert_eq!(ids(&rows("/a/")), ["unix"]);
    assert_eq!(ids(&rows(r"\\server\share")), ["share"]);
}

#[test]
fn shared_project_names_show_only_the_distinguishing_path_suffix() {
    let mut index = Index::default();
    index.merge(
        &json!({"sessions":[
            session("north", 40, Some("/work/North/Docs/Almanach")),
            session("south", 30, Some("/work/South/Docs/Almanach")),
            session("third", 20, Some("/work/West/Almanach")),
            session("unique", 10, Some("/work/North/Calendar")),
            session("other", 5, Some("/work/North/Calendar/")),
        ]}),
        "",
        false,
    );
    let rows = index.rows(&Marks::default(), &Filter::default());
    assert_eq!(
        rows[0].project_hint.as_deref(),
        Some("North / Docs / Almanach")
    );
    assert_eq!(
        rows[1].project_hint.as_deref(),
        Some("South / Docs / Almanach")
    );
    assert_eq!(rows[2].project_hint.as_deref(), Some("West / Almanach"));
    assert!(rows[3..].iter().all(|row| row.project_hint.is_none()));
    let filtered = index.rows(&Marks::default(), &query("south"));
    assert_eq!(filtered[0].project_hint, rows[1].project_hint);
}

#[test]
fn group_by_calendar_day_not_elapsed_hours() {
    let today = NaiveDate::from_ymd_opt(2026, 3, 30).unwrap();
    for (days, expected) in [
        (0, Group::Today),
        (1, Group::Yesterday),
        (2, Group::Week),
        (7, Group::Week),
        (8, Group::Month),
        (30, Group::Month),
        (31, Group::Older),
    ] {
        let local = (today - chrono::Duration::days(days))
            .and_hms_opt(23, 58, 0)
            .unwrap();
        let ms = Local
            .from_local_datetime(&local)
            .earliest()
            .unwrap()
            .timestamp_millis();
        assert_eq!(Group::for_date(today, ms), expected);
        assert!(!expected.label().is_empty());
    }
    assert_eq!(Group::for_date(today, i64::MAX), Group::Older);
}
