use super::*;
use crate::config::DaemonConfig;
use crate::daemon::settings::ModelInputs;
use kepik_core::provider::InputPolicy;

fn fixture(home: &Path) -> (Daemon, Journal) {
    let daemon = Daemon::new(DaemonConfig::loopback(home)).unwrap();
    let session = daemon.new_session(&json!({"model":"fixture"})).unwrap();
    let journal = daemon.open_client_journal(&session.session_id).unwrap();
    (daemon, journal)
}

/// A chat on a folder this daemon was not started in keeps its files apart.
fn outside_project(home: &Path, folder: &Path) -> (Daemon, Journal) {
    let daemon = Daemon::new(DaemonConfig::loopback(home)).unwrap();
    let session = daemon
        .new_session(&json!({"model":"fixture","cwd":folder}))
        .unwrap();
    let journal = daemon.open_client_journal(&session.session_id).unwrap();
    (daemon, journal)
}

fn all_inputs() -> ModelInputs {
    ModelInputs {
        images_refused: false,
        send: InputPolicy {
            vision: true,
            audio: true,
            video: true,
            file: true,
        },
    }
}

fn stage(daemon: &Daemon, name: &str, bytes: &[u8]) -> Value {
    daemon
        .upload_attachment(&json!({
            "name":name, "data_base64":BASE64_STANDARD.encode(bytes)
        }))
        .unwrap()
}

#[test]
fn contains_image_uses_normalized_mime_instead_of_client_flags() {
    assert!(!contains_image(&[]));
    let other = json!({"name":"clip.mp4","is_image":true});
    assert!(!contains_image(&[
        other.clone(),
        json!({"name":"manual.pdf"}),
        json!({"name":"note.txt"})
    ]));
    for image in [
        json!({"name":"picture.JPEG","is_image":false}),
        json!({"name":"pic.webp","media_type":"application/octet-stream"}),
        json!({"name":"upload","media_type":" Image/PNG ; charset=binary"}),
        json!({"name":"clip.GIF"}),
        json!({"name":"picture.png","media_type":"text/plain"}),
        json!({"name":"file.txt","relative_path":"attachments-abcdef1234/scan.jpg"}),
    ] {
        assert!(contains_image(&[other.clone(), image]));
    }
}

#[tokio::test]
async fn final_image_refusal_preserves_entire_draft_for_retry() {
    let home = tempfile::tempdir().unwrap();
    let (d, journal) = fixture(home.path());
    let notes = stage(&d, "notes.txt", b"Keep me");
    let mut image = stage(&d, "photo.PNG", b"picture");
    image["is_image"] = false.into();
    image["media_type"] = "application/octet-stream".into();
    let batch = parse_attachments_param(&json!({"attachments":[notes,image]})).unwrap();
    let before = std::fs::read(journal.events_path()).unwrap();
    let refused = ModelInputs {
        images_refused: true,
        ..ModelInputs::default()
    };
    let error = d
        .resolve_turn_attachments_with_inputs(&journal, "look", &batch, refused)
        .err()
        .unwrap();
    assert!(error
        .to_string()
        .contains("Images are disabled for this model"));
    assert_eq!(before, std::fs::read(journal.events_path()).unwrap());
    for entry in &batch {
        let id = entry["staged_id"].as_str().unwrap();
        let original = home
            .path()
            .join("staged_uploads")
            .join(id)
            .join(entry["name"].as_str().unwrap());
        assert!(original.is_file());
        assert!(!d
            .attachment_root(&journal)
            .unwrap()
            .join(format!("attachments-{id}"))
            .exists());
    }
    let retry = d
        .resolve_turn_attachments(&journal, "look", &batch)
        .unwrap();
    assert!(retry.effective_prompt.contains("Keep me"));
    assert_eq!(retry.media_parts.len(), 1);
    assert_eq!(retry.media_parts[0].media_type, "image/png");
    assert_eq!(
        retry.media_parts[0].data,
        BASE64_STANDARD.encode(b"picture")
    );
}

#[tokio::test]
async fn permitted_media_are_typed_and_independently_gated() {
    let (home, folder) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (d, journal) = outside_project(home.path(), folder.path());
    let parts = [
        ("song.MP3", "audio/mpeg"),
        ("clip.mp4", "video/mp4"),
        ("guide.pdf", "application/pdf"),
        ("voice.wav", "audio/wav"),
        ("movie.webm", "video/webm"),
        ("scan.jpeg", "image/jpeg"),
    ];
    let mut batch = Vec::new();
    for (name, mime) in parts {
        let mut upload = stage(&d, name, format!("PRIVATE-{name}").as_bytes());
        assert_eq!(upload["media_type"], mime);
        assert_eq!(upload["text_preview"], Value::Null);
        upload["media_type"] = "application/octet-stream".into();
        batch.push(upload);
    }
    let all = d
        .resolve_turn_attachments_with_inputs(&journal, "review", &batch, all_inputs())
        .unwrap();
    assert_eq!(all.effective_prompt, "review");
    assert_eq!(all.media_parts.len(), parts.len());
    for (part, (name, mime)) in all.media_parts.iter().zip(parts) {
        assert_eq!(part.media_type, mime);
        assert_eq!(part.data, BASE64_STANDARD.encode(format!("PRIVATE-{name}")));
    }
    for (audio, video, file, expected) in [
        (false, false, false, vec!["image/jpeg"]),
        (
            true,
            false,
            false,
            vec!["audio/mpeg", "audio/wav", "image/jpeg"],
        ),
        (
            false,
            true,
            false,
            vec!["video/mp4", "video/webm", "image/jpeg"],
        ),
        (false, false, true, vec!["application/pdf", "image/jpeg"]),
    ] {
        let inputs = ModelInputs {
            images_refused: false,
            send: InputPolicy {
                vision: true,
                audio,
                video,
                file,
            },
        };
        let result = d
            .resolve_turn_attachments_with_inputs(&journal, "check", &all.attachment_metas, inputs)
            .unwrap();
        assert_eq!(
            result
                .media_parts
                .iter()
                .map(|p| p.media_type.as_str())
                .collect::<Vec<_>>(),
            expected
        );
        let mut prompt = "check".to_owned();
        for (name, mime) in parts {
            if !expected.contains(&mime) {
                prompt.push_str(&format!(
                    "\n\n[Attached file: {name} ({} B)]",
                    "PRIVATE-".len() + name.len()
                ));
            }
        }
        assert_eq!(result.effective_prompt, prompt);
        assert!(result
            .attachment_metas
            .iter()
            .all(|m| m["text_preview"].is_null()));
    }
    let mut disabled = all_inputs();
    disabled.send.vision = false;
    let omitted = d
        .resolve_turn_attachments_with_inputs(&journal, "", &all.attachment_metas[5..], disabled)
        .unwrap();
    assert!(omitted.media_parts.is_empty());
    assert_eq!(
        omitted.effective_prompt,
        "\n\n[Attached file: scan.jpeg (17 B)]"
    );
}

#[tokio::test]
async fn readable_files_reach_the_model_whatever_their_extension_or_type() {
    let home = tempfile::tempdir().unwrap();
    let (d, journal) = fixture(home.path());
    let sid = journal.session_dir().file_name().unwrap().to_str().unwrap();
    let utf16: Vec<u8> = "\u{feff}readable text"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let text = b"readable text".to_vec();
    for (name, declared, bytes) in [
        ("main.lua", None, &text),
        ("settings.ini", Some("application/octet-stream"), &text),
        ("logo.svg", Some("image/svg+xml"), &text),
        ("Dockerfile", None, &text),
        ("app.js", Some("application/javascript"), &text),
        ("main.ts", Some("video/mp2t"), &text),
        ("song.mod", Some("audio/x-mod"), &text),
        ("export.reg", None, &utf16),
        ("build.log", None, &b"\x1b[1mreadable text".to_vec()),
    ] {
        let upload = d
            .upload_attachment(&json!({"session_id":sid,"name":name,
                "media_type":declared,"data_base64":BASE64_STANDARD.encode(bytes)}))
            .unwrap();
        let shown = |value: &Value| value.as_str().unwrap_or_default().contains("readable text");
        assert!(shown(&upload["text_preview"]), "{name} upload");
        let path = &upload["relative_path"];
        let preview = d
            .attachment_preview(&json!({"session_id":sid,"relative_path":path}))
            .unwrap();
        assert!(shown(&preview["text_preview"]), "{name} preview");
        // The client can also send back its own idea of the type.
        let sent = json!({"name":name,"relative_path":path,"media_type":declared});
        let turn = d
            .resolve_turn_attachments_with_inputs(&journal, "", &[sent], all_inputs())
            .unwrap();
        assert!(turn.media_parts.is_empty(), "{name}");
        assert!(
            turn.effective_prompt.contains("readable text"),
            "{name} prompt"
        );
        assert!(!turn.effective_prompt.contains('\u{1b}'));
    }
    for (name, declared) in [
        ("report.txt", "text/plain"),
        ("report", "application/octet-stream"),
        ("report", "application/pdf"),
    ] {
        let mut pdf = stage(&d, name, b"\n%PDF-1.7 PRIVATE");
        assert!(pdf["text_preview"].is_null());
        pdf["media_type"] = declared.into();
        let turn = d.resolve_turn_attachments(&journal, "", &[pdf]).unwrap();
        assert!(!turn.effective_prompt.contains("PRIVATE"), "{declared}");
    }
}

#[tokio::test]
async fn a_file_the_model_cannot_receive_is_named_by_its_path_only_in_the_project() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let mut config = DaemonConfig::loopback(home.path());
    config.enable_project_effects(project.path()).unwrap();
    let d = Daemon::new(config).unwrap();
    let session = d
        .new_session(&json!({"model":"fixture","cwd":project.path()}))
        .unwrap();
    let journal = d.open_client_journal(&session.session_id).unwrap();
    let upload = stage(&d, "report.docx", b"PK\x03\x04\xff");
    let id = upload["staged_id"].as_str().unwrap().to_owned();
    let turn = d.resolve_turn_attachments(&journal, "", &[upload]).unwrap();
    assert_eq!(
        turn.effective_prompt,
        format!("\n\n[Attached file: attachments-{id}/report.docx (5 B)]")
    );
    assert!(project
        .path()
        .join(format!("attachments-{id}/report.docx"))
        .is_file());
}

#[tokio::test]
async fn binary_markers_never_include_text_or_paths_outside_the_project() {
    let (home, folder) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (d, journal) = outside_project(home.path(), folder.path());
    let binary = stage(&d, "blob.bin", b"PRIVATE\xff\0");
    let mut pdf = stage(&d, "guide.pdf", b"%PDF-PRIVATE");
    pdf["media_type"] = "text/plain".into();
    let invalid_text = stage(&d, "bad.txt", b"PRIVATE\x01");
    let text = stage(&d, "readme.md", b"Public\ntext");
    let result = d
        .resolve_turn_attachments(&journal, "", &[binary, pdf, invalid_text, text])
        .unwrap();
    assert!(result.media_parts.is_empty());
    assert!(result.effective_prompt.starts_with(
        "\n\n[Attached file: blob.bin (9 B)]\n\n[Attached file: guide.pdf (12 B)]\n\n[Attached file: bad.txt (8 B)]"
    ));
    assert!(!result.effective_prompt.contains("PRIVATE"));
    assert!(!json!(result.attachment_metas)
        .to_string()
        .contains("PRIVATE"));
    assert!(result
        .effective_prompt
        .ends_with("[File excerpt]\nPublic\ntext\n[/File excerpt]"));
    let unknown = d
        .resolve_turn_attachments_with_inputs(
            &journal,
            "",
            &result.attachment_metas[..1],
            all_inputs(),
        )
        .unwrap();
    assert!(unknown.media_parts.is_empty());
    assert_eq!(
        unknown.effective_prompt,
        "\n\n[Attached file: blob.bin (9 B)]"
    );
}

#[test]
fn mixed_media_share_the_image_byte_budget_but_only_images_count_as_images() {
    let mut mixed = MediaBudget::default();
    mixed.reserve(false, 12 * 1024 * 1024).unwrap();
    for _ in 0..4 {
        mixed.reserve(true, 8 * 1024 * 1024).unwrap();
    }
    mixed.reserve(false, 4 * 1024 * 1024).unwrap();
    assert!(mixed.reserve(true, 1).is_err());
    assert!(mixed.reserve(false, 1).is_err());
    let mut images = MediaBudget::default();
    images.reserve(false, 1).unwrap();
    for _ in 0..6 {
        images.reserve(true, 1).unwrap();
    }
    assert!(images.reserve(true, 1).is_err());
    images.reserve(false, 1).unwrap();
    assert!(MediaBudget::default()
        .reserve(true, 8 * 1024 * 1024 + 1)
        .is_err());
    assert!(MediaBudget::default().reserve(false, 0).is_err());
}

#[tokio::test]
async fn final_resolution_checks_counts_sizes_and_confined_paths_before_consuming() {
    let home = tempfile::tempdir().unwrap();
    let (d, journal) = fixture(home.path());
    let staged = stage(&d, "first.mp3", b"song");
    let original = home.path().join(staged["relative_path"].as_str().unwrap());
    let root = d.attachment_root(&journal).unwrap();
    let batch = root.join("attachments-abcdef1234");
    std::fs::create_dir(&batch).unwrap();
    let imported =
        |name| json!({"name":name,"relative_path":format!("attachments-abcdef1234/{name}")});
    let resolve = |entries: &[Value]| {
        d.resolve_turn_attachments_with_inputs(&journal, "", entries, all_inputs())
    };
    std::fs::write(batch.join("clip.mp4"), b"Video").unwrap();
    assert!(resolve(&vec![imported("clip.mp4"); 17]).is_err());
    assert_eq!(
        resolve(&vec![imported("clip.mp4"); 16])
            .unwrap()
            .media_parts
            .len(),
        16
    );
    std::fs::write(batch.join("image.jpg"), b"image").unwrap();
    assert!(resolve(&vec![imported("image.jpg"); 7]).is_err());
    std::fs::File::create_new(batch.join("large.pdf"))
        .unwrap()
        .set_len(12 * 1024 * 1024 + 1)
        .unwrap();
    assert!(resolve(&[staged.clone(), imported("large.pdf")]).is_err());
    std::fs::write(batch.join("empty.wav"), b"").unwrap();
    assert!(resolve(&[staged.clone(), imported("empty.wav")]).is_err());
    assert!(resolve(&[
        staged.clone(),
        json!({"name":"escape.mp3","relative_path":"../escape.mp3"})
    ])
    .is_err());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&original, batch.join("link.mp3")).unwrap();
        assert!(resolve(&[staged, imported("link.mp3")]).is_err());
    }
    assert_eq!(std::fs::read(original).unwrap(), b"song");
}
