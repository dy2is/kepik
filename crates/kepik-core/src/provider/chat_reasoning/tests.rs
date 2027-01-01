use super::*;
use ReasoningLevel::{High, Low, Max, Medium, None as Off, On, XHigh};

fn levels(raw: Value, reasons: Option<bool>) -> Option<(ReasoningField, Vec<ReasoningLevel>)> {
    reported(&raw, reasons).map(|c| (c.field(), c.levels().to_vec()))
}

#[test]
fn every_known_model_list_shape_gives_its_own_levels() {
    use ReasoningField::{Reasoning, ReasoningEffort};
    let effort = |levels: &[ReasoningLevel]| Some((ReasoningEffort, levels.to_vec()));
    for (name, raw, expected) in [
        (
            "flat list",
            json!({"supported_reasoning_efforts":["none","low","high","max"]}),
            effort(&[Off, Low, High, Max]),
        ),
        (
            "effort object",
            json!({"effort":{"supported_levels":["low","high","max"],"default_level":"high"}}),
            effort(&[Low, High, Max]),
        ),
        (
            "reasoning object",
            json!({"reasoning":{"mandatory":false,"supported_efforts":["high","low"],"default_effort":"low"},
                "supported_parameters":["reasoning","tools"]}),
            Some((Reasoning, vec![Low, High])),
        ),
        (
            "capabilities list",
            json!({"capabilities":{"reasoning_effort":["low","xhigh"],"default_reasoning_effort":"low"}}),
            effort(&[Low, XHigh]),
        ),
        (
            "supported per level",
            json!({"capabilities":{"effort":{"supported":true,"low":{"supported":true},"max":{"supported":false}}}}),
            effort(&[Low]),
        ),
        (
            "allowed options",
            json!({"capabilities":{"reasoning":{"allowed_options":["off","low","medium"],"default":"low"}}}),
            effort(&[Off, Low, Medium]),
        ),
        (
            "switch",
            json!({"thinking":{"values":[false,true],"default":true}}),
            Some((Reasoning, vec![Off, On])),
        ),
        (
            "objects",
            json!({"supported_reasoning_levels":[{"effort":"low","description":"x"},{"effort":"high"}]}),
            effort(&[Low, High]),
        ),
        (
            "proxy flags",
            json!({"model_info":{"supports_xhigh_reasoning_effort":true}}),
            effort(&[Low, Medium, High, XHigh]),
        ),
        (
            "parameters as an object",
            json!({"supported_parameters":{"reasoning_effort":{"enum":["low","high"]}}}),
            effort(&[Low, High]),
        ),
    ] {
        assert_eq!(levels(raw.clone(), None), expected, "{name}");
        // A proxy can send `false` for "unknown" next to a real list.
        assert_eq!(levels(raw, Some(false)), expected, "{name}");
    }
}

#[test]
fn a_plain_flag_offers_the_usual_levels_and_says_so() {
    let control = reported(&json!({"id":"m"}), Some(true)).unwrap();
    assert_eq!(control.levels(), ReasoningLevel::STANDARD);
    assert_eq!(control.origin(), ReasoningOrigin::Standard);
    assert_eq!(control.default_level(), None);
    assert_eq!(
        levels(json!({"supported_parameters":["enable_thinking"]}), None),
        Some((ReasoningField::EnableThinking, vec![Off, On]))
    );
    // Nothing is assumed without a statement, whatever the model is called.
    for (raw, reasons) in [
        (json!({"id":"deepseek-reasoner-thinking"}), None),
        (json!({"id":"m"}), Some(false)),
        (
            json!({"supported_parameters":["reasoning_effort"]}),
            Some(false),
        ),
        (json!({"supported_reasoning_efforts":["surprise"]}), None),
        (json!({"levels":["low"],"effort":"3"}), None),
        (Value::Null, None),
    ] {
        assert_eq!(levels(raw.clone(), reasons), None, "{raw}");
    }
}

#[test]
fn a_control_survives_a_model_row_and_unknown_words_do_not() {
    let raw = json!({"reasoning":{"supported_efforts":["low","high","<b>new</b>"],"default_effort":"high"}});
    let control = reported(&raw, None).unwrap();
    let mut row = json!({"id":"m"});
    control.describe(&mut row);
    assert_eq!(ReasoningControl::from_row(&row), Some(control));
    assert_eq!(row["reasoning_levels"], json!(["low", "high"]));
    assert_eq!(row["reasoning_default"], "high");
    assert_eq!(ReasoningControl::from_row(&json!({"id":"m"})), None);
}

#[test]
fn only_a_listed_choice_is_sent_and_in_the_field_of_the_service() {
    use ReasoningField::*;
    let build = |field, levels: &[_]| {
        ReasoningControl::new(field, levels.to_vec(), None, ReasoningOrigin::Reported)
    };
    let control = build(ReasoningEffort, &[Off, Low, Max, On]).unwrap();
    assert_eq!(control.levels(), [Off, Low, Max]);
    for (choice, sent) in [
        (None, None),
        (Some("default"), None),
        (Some("off"), None),
        (Some("high"), None),
        (Some("none"), Some(Off)),
        (Some("max"), Some(Max)),
    ] {
        assert_eq!(control.select(choice), sent, "{choice:?}");
    }
    assert!(build(EnableThinking, &[Low, High]).is_none());

    let client = ProviderClient::new("http://127.0.0.1:9", "").with_chat_reasoning("m", control);
    assert_eq!(
        client.chat_reasoning_body("m", Max).unwrap(),
        *json!({"reasoning_effort":"max"}).as_object().unwrap()
    );
    assert!(client.chat_reasoning_body("m", High).is_err());
    assert!(client.chat_reasoning_body("other", Max).is_err());
    for (field, level, body) in [
        (Reasoning, High, json!({"reasoning":{"effort":"high"}})),
        (Reasoning, On, json!({"reasoning":{"enabled":true}})),
        (Thinking, On, json!({"thinking":{"type":"enabled"}})),
        (Thinking, Off, json!({"thinking":{"type":"disabled"}})),
        (EnableThinking, Off, json!({"enable_thinking":false})),
    ] {
        assert_eq!(Value::Object(field.body(level)), body);
    }
}
