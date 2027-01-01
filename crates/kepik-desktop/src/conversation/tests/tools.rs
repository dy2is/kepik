use super::super::tool_label;
use super::{attached, send, Conversation, Row, Status};
use crate::tr;
use egui::{vec2, Color32, Context, FullOutput, Pos2, RawInput, Rect, Shape};
use serde_json::{json, Value};

const RAW: [&str; 15] = [
    "spawn",
    "wait_agent",
    "send_message",
    "mcp_call",
    "mcp_search",
    "mcp_install",
    "read",
    "write",
    "edit",
    "exec",
    "glob",
    "grep",
    "list_dir",
    "update_plan",
    "load_skill",
];

fn paint(c: &mut Conversation, width: f32) -> (FullOutput, Vec<String>) {
    let ctx = Context::default();
    crate::design::fonts(&ctx);
    let input = || RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 1200.))),
        ..Default::default()
    };
    let theme = crate::design::Theme::new(Color32::BLUE, false, false);
    let mut frame = || {
        ctx.run(input(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| c.show(ui, &theme, true));
        })
    };
    frame();
    let out = frame();
    let texts = out
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            Shape::Text(t) => Some(t.galley.job.text.clone()),
            _ => None,
        })
        .collect();
    (out, texts)
}

fn spawn(c: &mut Conversation, handle: &str, name: &str) {
    let child = format!("child-{handle}");
    send(
        c,
        "subagent_spawn",
        json!({"call_id":handle,"handle":handle,"name":name,"child_session_id":child,"objective":"Check"}),
    );
}

fn item(c: &Conversation, label: &str) -> (Status, String, String) {
    c.rows
        .iter()
        .find_map(|row| match row {
            Row::Activity(a) if a.label == label => {
                Some((a.status, a.target.clone(), a.displayed_output().to_owned()))
            }
            _ => None,
        })
        .unwrap()
}

#[test]
fn built_in_tools_show_words_and_keep_the_exact_id_in_the_details() {
    for name in RAW {
        let word = tool_label(name);
        assert!(word != name && !word.contains('_'), "{name}");
    }
    assert_eq!(tool_label("my_server__find"), "my_server__find");
    for width in [320., 640.] {
        let mut c = attached();
        send(&mut c, "turn_start", json!({}));
        for name in RAW {
            send(&mut c, "tool", json!({"call_id":name,"tool":name}));
        }
        let args = json!({"server":"docs","tool":"find_page","arguments":{"q":1}});
        send(
            &mut c,
            "tool",
            json!({"call_id":"m","tool":"mcp_call","arguments":args}),
        );
        spawn(&mut c, "sub_1", "Joy");
        send(
            &mut c,
            "subagent_progress",
            json!({"handle":"sub_1","active_tool":"mcp_call"}),
        );
        let (_, texts) = paint(&mut c, width);
        for name in RAW {
            assert!(!texts.iter().any(|t| t == name), "{name} at {width}");
        }
        assert!(texts.iter().any(|t| t == tr("External tool")));
        // A narrow window shortens the end of a line, never its first words.
        let last = format!("{} · {} · Check", tr("Last tool"), tr("External tool"));
        for (line, start) in [
            ("docs · find_page", "docs"),
            (&last, "Last tool · External"),
        ] {
            let start = if width < 400. { start } else { line };
            assert!(texts.iter().any(|t| t.starts_with(start)), "{texts:?}");
        }
        assert_eq!(c.agents()[0].hint("Running"), "Joy · Running\nCheck\nsub_1");
    }
    let mut c = attached();
    c.configure(false, false, true);
    send(
        &mut c,
        "result",
        json!({"call_id":"m","tool":"mcp_call","status":"succeeded","executed":true,"text":"ok"}),
    );
    let (_, texts) = paint(&mut c, 640.);
    assert!(texts.contains(&format!("{} mcp_call", tr("Tool"))));
}

#[test]
fn waiting_names_the_agents_and_its_result_is_never_raw_json() {
    let mut c = attached();
    c.configure(false, false, true);
    send(&mut c, "turn_start", json!({}));
    spawn(&mut c, "sub_1", "Joy");
    spawn(&mut c, "sub_2", "Clara");
    let wait = |c: &mut Conversation, id: &str, args: Value| {
        send(
            c,
            "tool",
            json!({"call_id":id,"tool":"wait_agent","arguments":args}),
        );
        let Some(Row::Activity(a)) = c.rows.last() else {
            panic!("wait row")
        };
        a.target.clone()
    };
    assert_eq!(wait(&mut c, "a", json!({})), tr("All sub-agents"));
    assert_eq!(wait(&mut c, "b", json!({"id":"sub_2"})), "Clara");
    assert_eq!(
        wait(&mut c, "c", json!({"ids":["sub_1","sub_9"]})),
        "Joy, sub_9"
    );
    let text = json!({"state":"user_message","reports":[
            {"id":"sub_1","status":"succeeded","text":"All tests pass."}],
        "more":[],"pending":["sub_2"]})
    .to_string();
    send(
        &mut c,
        "result",
        json!({"call_id":"a","tool":"wait_agent","status":"succeeded","executed":true,"text":text}),
    );
    let (_, _, shown) = item(&c, "wait_agent");
    assert_eq!(
        shown,
        format!(
            "{}\n\nJoy · {}\nAll tests pass.\n\n{} Clara",
            tr("The wait ended early because you wrote a message."),
            tr("Succeeded"),
            tr("Still running:")
        )
    );
    let (_, texts) = paint(&mut c, 640.);
    assert!(texts.contains(&shown) && !texts.iter().any(|t| t.contains("\"reports\"")));
    // The exact result can still be copied.
    assert!(texts.iter().any(|t| t == tr("Copy receipt")));
    let cut = super::super::tools::waited(c.agents(), &text[..40]).unwrap();
    assert!(!cut.contains('{'));
    // A refusal is plain text and stays as it is.
    assert!(super::super::tools::waited(c.agents(), "Use one known id.").is_none());
}

#[test]
fn collected_reports_are_one_short_line_live_and_in_older_sessions() {
    let old = json!({"pending":[],"reports":[{"id":"sub_1","text":"secret"},{"id":"sub_2","name":"Clara","text":"b"}]});
    for event in [
        json!({"source":"collected","direction":"received","ids":["sub_1","sub_2"],"names":["Joy","Clara"]}),
        json!({"source":"collected","direction":"received","ids":["sub_1","sub_2"],"names":[]}),
        json!({"direction":"received","from_name":"wait_agent","text":old.to_string()}),
    ] {
        let mut c = attached();
        send(&mut c, "turn_start", json!({}));
        spawn(&mut c, "sub_1", "Joy");
        spawn(&mut c, "sub_2", "Clara");
        send(&mut c, "subagent_message", event);
        let line = format!("{} Joy, Clara", tr("Reports received:"));
        assert!(matches!(c.rows.last(), Some(Row::Note(s)) if *s == line));
    }
    let mut c = attached();
    send(
        &mut c,
        "subagent_message",
        json!({"from_name":"wait_agent","to_name":"parent","text":"{\"rep"}),
    );
    assert!(matches!(&c.rows[..], [Row::Note(s)] if s == tr("Reports received")));
}

#[test]
fn a_launched_agent_is_not_a_finished_tool() {
    let mut c = attached();
    send(&mut c, "turn_start", json!({}));
    send(&mut c, "tool", json!({"call_id":"sub_1","tool":"spawn"}));
    send(
        &mut c,
        "result",
        json!({"call_id":"sub_1","tool":"spawn","status":"succeeded","executed":true,"meta":{"launched":true}}),
    );
    assert_eq!(item(&c, "spawn").0, Status::Started);
    // The lifecycle event may come second. It owns the state from then on.
    spawn(&mut c, "sub_1", "Joy");
    assert!(c.active(0));
}
