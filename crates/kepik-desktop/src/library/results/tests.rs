use super::*;

#[test]
fn short_and_full_duplicate_rows_keep_one_visible_and_accessible_time_cue() {
    let mut row = Row {
        time_hint: Some("18:12".into()),
        title: "Exhibition".into(),
        updated_at_ms: 123,
        ..Row::default()
    };
    assert_eq!(height(&row, false), 64.);
    assert_eq!(details(&row, false), "18:12");
    row.cwd = Some(PathBuf::from("Almanach"));
    for full in [false, true] {
        let data = details(&row, full);
        assert_eq!(data, "18:12  ·  Almanach");
        let label = tooltip(&row, &data);
        assert!(label.starts_with("Exhibition\n18:12"));
        assert_eq!(label.matches("18:12").count(), 1);
    }
}

#[test]
fn only_known_message_hits_name_the_speaker_in_search() {
    let mut row = Row {
        match_role: Some("user".into()),
        ..Row::default()
    };
    assert!(details(&row, true).is_empty());
    row.snippet = Some("A message".into());
    assert!(details(&row, false).is_empty());
    assert_eq!(details(&row, true), tr("You"));
    row.cwd = Some(PathBuf::from("Almanach"));
    row.match_role = Some("assistant".into());
    assert_eq!(details(&row, true), "Kepik  ·  Almanach");
    row.match_role = Some("unclassified".into());
    assert_eq!(details(&row, true), "Almanach");
}

#[test]
fn narrow_excerpts_keep_the_quoted_phrase_and_its_paired_colors() {
    let ctx = Context::default();
    fonts(&ctx);
    let _ = ctx.run(Default::default(), |ctx| {
        let painter = ctx.debug_painter();
        let raw = "Une phrase très longue pour commencer le message. Le cœur de l’été apporte des nouvelles avec beaucoup de contexte.";
        let query = Query::new("\"coeur de l'ete\"");
        for dark in [false, true] {
            let theme = Theme::new(Color32::from_rgb(112, 76, 185), dark, false);
            for font in [type_scale::title_medium(), type_scale::body_medium()] {
                let galley = excerpt::fit(&painter, raw, &query, 164., font.clone(), theme.text, theme.match_colors(false)).unwrap();
                assert!(galley.size().x <= 164.);
                let job = &galley.job;
                assert!(job.text.starts_with('…') && job.text.ends_with('…'));
                let emphasis = job.sections.iter()
                    .find(|section| &job.text[section.byte_range.clone()] == "cœur de l’été")
                    .expect("the complete phrase stays together");
                assert_eq!(emphasis.format.font_id, type_scale::emphasized(font));
                assert_eq!(emphasis.format.background, theme.match_colors(false).0);
                assert_eq!(emphasis.format.color, theme.match_colors(false).1);
            }
        }
    });
}

#[test]
fn excerpts_preserve_joined_emoji_and_decomposed_accents() {
    let ctx = Context::default();
    fonts(&ctx);
    let _ = ctx.run(Default::default(), |ctx| {
        let p = ctx.debug_painter();
        let theme = Theme::new(Color32::BLUE, false, false);
        let font = type_scale::body_medium();
        let raw = "👩🏿‍💻 Cafe\u{301}";
        let query = Query::new("💻 cafe");
        let galley = excerpt::fit(
            &p,
            raw,
            &query,
            300.,
            font.clone(),
            theme.muted,
            theme.match_colors(false),
        )
        .unwrap();
        let spans = galley
            .job
            .sections
            .iter()
            .filter(|s| s.format.background == theme.match_colors(false).0)
            .map(|s| &galley.job.text[s.byte_range.clone()])
            .collect::<Vec<_>>();
        assert_eq!(spans, ["👩🏿‍💻", "Cafe\u{301}"]);
        for width in [24., 41., 60., 150.] {
            let line = excerpt::fit(
                &p,
                raw,
                &Query::default(),
                width,
                font.clone(),
                theme.text,
                theme.match_colors(false),
            )
            .unwrap();
            assert!(line.size().x <= width);
            let visible = line.job.text.trim_end_matches('…');
            assert!(raw.starts_with(visible));
            assert!(visible.is_empty() || visible.starts_with("👩🏿‍💻"));
            assert!(!visible.ends_with('e'));
        }
    });
}

#[test]
fn narrow_calendar_result_keeps_the_match_that_used_to_be_elided() {
    let ctx = Context::default();
    fonts(&ctx);
    let _ = ctx.run(Default::default(), |ctx| {
        let p = ctx.debug_painter();
        let theme = Theme::new(Color32::BLUE, true, true);
        let raw = "Appuie sur T pour revenir à aujourd’hui. Le raccourci fonctionne dans les vues jour, semaine et mois.";
        for width in [318., 610.] {
            let line = excerpt::fit(&p, raw, &Query::new("raccourci"), width, type_scale::body_medium(), theme.on_accent, theme.match_colors(true)).unwrap();
            let body = line.job.text.trim_matches('…').trim();
            assert!(body.contains("raccourci"));
            let (before, after) = raw.split_once(body).unwrap();
            assert!(before.is_empty() || before.ends_with(' '), "{body}");
            assert!(after.is_empty() || after.starts_with(' '), "{body}");
            assert!(line.size().x <= width);
        }
    });
}
