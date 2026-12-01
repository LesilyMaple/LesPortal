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
