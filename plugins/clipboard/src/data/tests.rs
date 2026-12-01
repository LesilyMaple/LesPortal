use super::*;
use tempfile::TempDir;

fn fixture() -> (TempDir, History) {
    let root = tempfile::tempdir().unwrap();
    let history = History::open_in(root.path()).unwrap();
    (root, history)
}

fn text(value: &str, html: Option<&str>, rtf: Option<&str>) -> Payload {
    Payload::Text {
        text: value.into(),
        html: html.map(|s| s.as_bytes().to_vec()),
        rtf: rtf.map(|s| s.as_bytes().to_vec()),
    }
}

fn copy(history: &History, payload: Payload, at: i64) {
    history
        .record(payload, "fixture", at, history.generation())
        .unwrap();
}

fn only(history: &History, kind: Option<Kind>, query: &str) -> Item {
    let mut rows = history.query(kind, query).unwrap();
    assert_eq!(rows.len(), 1);
    rows.pop().unwrap()
}

#[test]
fn pinned_text_keeps_its_formats_and_normal_duplicates_follow_the_latest_copy() {
    let (_root, history) = fixture();
    let original_html = "<strong>原文</strong>";
    let original_rtf = r"{\rtf1 original}";
    copy(
        &history,
        text("Straße", Some(original_html), Some(original_rtf)),
        10,
    );
    let pinned = only(&history, None, "STRASSE").id;
    history.pin(pinned).unwrap();

    copy(&history, text("Straße", None, None), 20);
    let rows = history.query(None, "STRASSE").unwrap();
    assert_eq!(rows.len(), 2);
    assert!(!rows[0].pinned && !rows[0].rich);
    let normal = rows[0].id;
    copy(&history, text("Straße", Some("<i>new</i>"), None), 30);
    history.touch(pinned).unwrap();

    let rows = history.query(None, "").unwrap();
    assert_eq!(
        rows.iter().map(|r| r.id).collect::<Vec<_>>(),
        [normal, pinned]
    );
    assert!(rows[0].rich && !rows[0].pinned);
    assert!(rows[1].pinned && rows[1].used_ms.is_some());
    assert_eq!(rows[1].copied_ms, 10);
    let Payload::Text { html, rtf, .. } = history.payload(pinned).unwrap() else {
        panic!("missing pinned text")
    };
    assert_eq!(html.as_deref(), Some(original_html.as_bytes()));
    assert_eq!(rtf.as_deref(), Some(original_rtf.as_bytes()));
    let Payload::Text { html, rtf, .. } = history.payload(normal).unwrap() else {
        panic!("missing normal text")
    };
    assert_eq!(html.as_deref(), Some(&b"<i>new</i>"[..]));
    assert!(rtf.is_none());

    copy(
        &history,
        text("Straße", Some(original_html), Some(original_rtf)),
        40,
    );
    let rows = history.query(None, "").unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!((rows[0].id, rows[0].copied_ms), (pinned, 40));
}

#[test]
fn text_and_links_merge_in_selection_order_across_filters() {
    let (_root, history) = fixture();
    copy(&history, text("标题", Some("<em>标题</em>"), None), 10);
    copy(
        &history,
        text("https://example.invalid/doc", None, None),
        20,
    );
    copy(&history, text("落款", None, None), 30);
    let title = only(&history, Some(Kind::Text), "标题").id;
    let link = only(&history, Some(Kind::Link), "doc").id;
    let signature = only(&history, Some(Kind::Text), "落款").id;
    assert_eq!(history.query(Some(Kind::Text), "doc").unwrap().len(), 0);
    let Payload::Text { text, html, rtf } =
        history.prepare(&[title, link, signature], false).unwrap()
    else {
        panic!("expected merged plain text")
    };
    assert_eq!(text, "标题\r\nhttps://example.invalid/doc\r\n落款");
    assert!(html.is_none() && rtf.is_none());
    assert_eq!(history.stats(Clean::All).unwrap().count, 3);
}

#[test]
fn files_merge_in_selection_order_without_duplicate_paths_or_cross_type_output() {
    let (_root, history) = fixture();
    let first = r"X:\fixture\first.txt";
    let second = r"X:\fixture\second.txt";
    let third = r"X:\fixture\third.txt";
    copy(
        &history,
        Payload::Files(vec![first.into(), second.into()]),
        10,
    );
    copy(
        &history,
        Payload::Files(vec![second.to_uppercase(), third.into()]),
        20,
    );
    copy(&history, text("正文", None, None), 30);
    let a = only(&history, Some(Kind::Files), "first.txt").id;
    let b = only(&history, Some(Kind::Files), "third.txt").id;
    let text_id = only(&history, Some(Kind::Text), "正文").id;
    let Payload::Files(paths) = history.prepare(&[a, b], false).unwrap() else {
        panic!("expected paths")
    };
    assert_eq!(paths, [first, second, third]);
    assert!(history.prepare(&[a, text_id], false).is_err());
    assert!(history.prepare(&[text_id, b], false).is_err());
}

#[test]
fn age_and_ordinary_cleanup_keep_pins_and_exclude_late_captures_from_the_old_generation() {
    let (root, history) = fixture();
    let now = now_ms();
    copy(&history, text("旧固定", None, None), now - 120 * DAY);
    let pinned = only(&history, None, "旧固定").id;
    history.pin(pinned).unwrap();
    copy(&history, text("旧普通", None, None), now - 120 * DAY);
    let used = only(&history, None, "旧普通").id;
    history.touch(used).unwrap();
    copy(&history, text("四十天", None, None), now - 40 * DAY);
    copy(&history, text("昨天", None, None), now - DAY);

    assert_eq!(history.stats(Clean::Days90).unwrap().count, 1);
    assert_eq!(
        history
            .clean_with_sequence(Clean::Days90, || panic!(
                "age cleanup should not inspect the clipboard"
            ))
            .unwrap(),
        1
    );
    assert!(history.payload(used).is_err());
    assert_eq!(history.stats(Clean::Days30).unwrap().count, 1);
    assert_eq!(
        history
            .clean_with_sequence(Clean::Days30, || panic!(
                "age cleanup should not inspect the clipboard"
            ))
            .unwrap(),
        1
    );

    let old_generation = history.generation();
    assert_eq!(
        history.clean_with_sequence(Clean::Normal, || 77).unwrap(),
        1
    );
    assert!(history.was_cleared(77));
    history
        .record(
            text("迟到的旧快照", None, None),
            "fixture",
            now,
            old_generation,
        )
        .unwrap();
    assert_eq!(only(&history, None, "").id, pinned);
    drop(history);
    let reopened = History::open_in(root.path()).unwrap();
    assert_eq!(only(&reopened, None, "").id, pinned);
}

#[test]
fn reopening_replays_full_purge_at_both_durable_interruption_points() {
    for (trigger, remaining_rows) in [
        (
            "CREATE TEMP TRIGGER interrupt BEFORE DELETE ON main.entries
           BEGIN SELECT RAISE(ABORT, 'fixture'); END",
            2,
        ),
        (
            "CREATE TEMP TRIGGER interrupt BEFORE DELETE ON main.maintenance
           BEGIN SELECT RAISE(ABORT, 'fixture'); END",
            0,
        ),
    ] {
        let (root, history) = fixture();
        let settings = root.path().join("preferences.json");
        fs::write(&settings, b"fixture preferences").unwrap();
        copy(&history, text("固定正文", None, None), 10);
        history.pin(only(&history, None, "").id).unwrap();
        let picture = encode_png(&DynamicImage::new_rgba8(2, 2)).unwrap();
        copy(&history, Payload::Image(picture), 20);
        let image_id = only(&history, Some(Kind::Image), "").id;
        assert_eq!(history.thumbnails(&[image_id]).unwrap().len(), 1);
        assert!(history.stats(Clean::All).unwrap().image_bytes > 0);

        // TEMP triggers vanish with this connection, leaving only the interrupted on-disk state.
        history.lock().unwrap().execute_batch(trigger).unwrap();
        assert!(history.clean_with_sequence(Clean::All, || 42).is_err());
        assert!(history.query(None, "").is_err());
        let interrupted = history.stats(Clean::All).unwrap();
        assert!(interrupted.pending);
        assert_eq!(interrupted.count, remaining_rows);
        assert!(
            history
                .record(
                    text("不得入库", None, None),
                    "fixture",
                    30,
                    history.generation()
                )
                .is_err()
        );
        drop(history);

        let reopened = History::open_in(root.path()).unwrap();
        let clean = reopened.stats(Clean::All).unwrap();
        assert!(!clean.pending);
        assert_eq!((clean.count, clean.images, clean.image_bytes), (0, 0, 0));
        assert!(reopened.thumbnails(&[image_id]).unwrap().is_empty());
        assert!(reopened.query(None, "").unwrap().is_empty());
        assert_eq!(fs::read(&settings).unwrap(), b"fixture preferences");
        copy(&reopened, text("恢复后的新复制", None, None), 40);
        assert_eq!(only(&reopened, None, "").text, "恢复后的新复制");
    }
}
