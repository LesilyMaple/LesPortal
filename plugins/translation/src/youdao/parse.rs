use super::{Entry, LookupError, LookupResult};
use crate::translation::{Example, Meaning};
use serde_json::Value;

fn text(value: &Value) -> Option<&str> {
    value.as_str().map(str::trim).filter(|s| !s.is_empty())
}

// Older responses wrap a single word in an array; newer ones return the object.
fn items(value: &Value) -> &[Value] {
    match value {
        Value::Array(items) => items,
        Value::Object(_) | Value::String(_) => std::slice::from_ref(value),
        _ => &[],
    }
}

fn same_source(left: &str, right: &str) -> bool {
    let mut right = right.split_whitespace();
    left.split_whitespace()
        .all(|a| right.next().is_some_and(|b| a.eq_ignore_ascii_case(b)))
        && right.next().is_none()
}

fn headword(word: &Value) -> Option<&str> {
    let phrase = &word["return-phrase"];
    text(phrase)
        .or_else(|| text(&phrase["l"]["i"]))
        .or_else(|| text(&phrase["l"]["i"][0]))
        .or_else(|| text(&word["headword"]))
        .or_else(|| text(&word["word"]))
        .or_else(|| text(&word["head"]))
}

fn check_echo(value: &Value, source: &str) -> bool {
    text(value).is_none_or(|echo| same_source(echo, source))
}

pub(super) fn entry(bytes: &[u8], source: &str) -> Result<LookupResult, LookupError> {
    let root: Value = serde_json::from_slice(bytes).map_err(|_| LookupError::invalid_reply())?;
    let Some(object) = root.as_object() else {
        return Err(LookupError::invalid_reply());
    };
    if let Some(code) = object.get("errorCode")
        && code.as_i64() != Some(0)
        && code.as_str() != Some("0")
    {
        return Err(LookupError::new(
            "YOUDAO_QUERY_REJECTED",
            "有道暂时无法处理这次查询。",
        ));
    }
    if ![
        "ec",
        "ce",
        "fanyi",
        "simple",
        "input",
        "meta",
        "blng_sents_part",
        "typos",
        "web_trans",
    ]
    .iter()
    .any(|key| object.contains_key(*key))
    {
        return Err(LookupError::invalid_reply());
    }
    // Empty sections may arrive as null, an empty string or an empty object.
    for (key, field) in [("ec", "word"), ("ce", "word"), ("fanyi", "tran")] {
        match &root[key] {
            Value::Null => (),
            Value::String(empty) if empty.is_empty() => (),
            Value::Object(section) if section.is_empty() => (),
            Value::Object(section) => {
                let valid = section
                    .get(field)
                    .is_some_and(|value| match (field, value) {
                        (_, Value::Null) => true,
                        ("tran", Value::String(_)) => true,
                        ("word", Value::Array(words)) => words.iter().all(Value::is_object),
                        ("word", Value::Object(_)) => true,
                        _ => false,
                    });
                if !valid {
                    return Err(LookupError::invalid_reply());
                }
            }
            _ => return Err(LookupError::invalid_reply()),
        }
    }
    let echoes = [&root["input"], &root["meta"]["input"], &root["query"]];
    if !echoes.iter().all(|echo| check_echo(echo, source)) {
        return Ok(LookupResult::NoTranslation);
    }

    let fanyi = &root["fanyi"];
    let mut entry = Entry::default();
    if ["input", "query", "src", "w"]
        .iter()
        .all(|key| check_echo(&fanyi[*key], source))
    {
        entry.translation = text(&fanyi["tran"]).map(str::to_owned);
    }

    let simple_words = items(&root["simple"]["word"]);
    let simple = simple_words
        .iter()
        .find(|word| headword(word).is_some_and(|w| same_source(w, source)));
    let words = items(&root["ec"]["word"])
        .iter()
        .chain(items(&root["ce"]["word"]))
        .filter(|word| word.is_object());
    let sole_fallback = words.clone().count() == 1
        && simple_words.len() == 1
        && (echoes.iter().any(|echo| text(echo).is_some())
            || text(&root["simple"]["query"]).is_some_and(|q| same_source(q, source)));
    let mut related = text(&fanyi["tran"]).is_some()
        || simple_words
            .iter()
            .filter_map(headword)
            .any(|w| !same_source(w, source));
    for word in words {
        let mut phrase = headword(word);
        if phrase.is_none() && sole_fallback {
            phrase = simple.and_then(headword);
        }
        let Some(phrase) = phrase.filter(|w| same_source(w, source)) else {
            related |= headword(word).is_some() || !items(&word["trs"]).is_empty();
            continue;
        };
        read_word(word, &mut entry);
        if !entry.meanings.is_empty() {
            entry.headword = phrase.to_owned();
        } else if !items(&word["trs"]).is_empty() && entry.translation.is_none() {
            return Err(LookupError::invalid_reply());
        }
    }
    if entry.meanings.is_empty() {
        if entry.translation.is_some() {
            return Ok(LookupResult::Entry(entry));
        }
        related |= [
            &root["blng_sents_part"]["sentence-pair"],
            &root["web_trans"]["web-translation"],
        ]
        .iter()
        .any(|section| items(section).iter().any(Value::is_object));
        return Ok(if related {
            LookupResult::NoTranslation
        } else {
            LookupResult::NotFound
        });
    }
    if let Some(simple) = simple {
        read_phonetics(simple, &mut entry);
    }
    for row in items(&root["blng_sents_part"]["sentence-pair"]) {
        let original = text(&row["sentence"]).or_else(|| text(&row["sentence-eng"]));
        if let (Some(original), Some(translation)) = (original, text(&row["sentence-translation"]))
        {
            entry.examples.push(Example {
                text: plain_example(original),
                translation: Some(plain_example(translation)),
            });
            if entry.examples.len() == 6 {
                break;
            }
        }
    }
    Ok(LookupResult::Entry(entry))
}

fn read_phonetics(word: &Value, entry: &mut Entry) {
    for (target, field) in [
        (&mut entry.uk_phonetic, "ukphone"),
        (&mut entry.us_phonetic, "usphone"),
        (&mut entry.phonetic, "phone"),
    ] {
        if target.is_none() {
            *target = text(&word[field]).map(str::to_owned);
        }
    }
}

fn read_word(word: &Value, entry: &mut Entry) {
    read_phonetics(word, entry);
    for row in items(&word["trs"]) {
        let pos = text(&row["pos"]);
        if let Some(gloss) = text(&row["tran"]).or_else(|| text(&row["#text"])) {
            add_meaning(entry, pos, gloss);
        }
        for tr in items(&row["tr"]) {
            let pos = text(&tr["l"]["pos"]).or_else(|| text(&tr["pos"])).or(pos);
            for i in items(&tr["l"]["i"]) {
                if let Some(gloss) = text(i).or_else(|| text(&i["#text"])) {
                    add_meaning(entry, pos, gloss);
                }
            }
        }
    }
}

fn add_meaning(entry: &mut Entry, pos: Option<&str>, gloss: &str) {
    if entry.meanings.len() >= 64 {
        return;
    }
    let (mut pos, mut gloss) = (pos, gloss);
    if pos.is_none()
        && let Some((prefix, rest)) = gloss.split_once('.')
    {
        // Split a known part of speech only; an abbreviation can also be a definition.
        if matches!(
            prefix,
            "n" | "v"
                | "vt"
                | "vi"
                | "adj"
                | "adv"
                | "prep"
                | "pron"
                | "conj"
                | "interj"
                | "int"
                | "art"
                | "num"
                | "det"
                | "aux"
                | "abbr"
                | "phr"
        ) && !rest.trim().is_empty()
        {
            pos = gloss.get(..prefix.len() + 1);
            gloss = rest.trim();
        }
    }
    if !entry
        .meanings
        .iter()
        .any(|m| m.text == gloss && m.part_of_speech.as_deref() == pos)
    {
        entry.meanings.push(Meaning {
            part_of_speech: pos.map(str::to_owned),
            text: gloss.to_owned(),
        });
    }
}

fn plain_example(value: &str) -> String {
    // Some releases highlight the queried word in the example's display string.
    value
        .replace("<b>", "")
        .replace("</b>", "")
        .replace("<em>", "")
        .replace("</em>", "")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn parse_response(value: Value, source: &str) -> Result<LookupResult, LookupError> {
        entry(&serde_json::to_vec(&value).unwrap(), source)
    }

    fn found(value: Value, source: &str) -> Entry {
        let LookupResult::Entry(entry) = parse_response(value, source).unwrap() else {
            panic!("expected an exact dictionary or translation result");
        };
        entry
    }

    #[test]
    fn english_entry_with_phonetics_and_bilingual_examples() {
        let result = found(
            json!({
                "input": "draft",
                "ec": {"word": [{
                    "return-phrase": {"l": {"i": "draft"}},
                    "trs": [{"tr": [{"l": {"i": ["n. 草稿"]}}]}],
                    "ukphone": "drɑːft", "usphone": "dræft"
                }]},
                "blng_sents_part": {"sentence-pair": [
                    {"sentence": "Read the <b>draft</b>.", "sentence-translation": "请阅读草稿。"},
                    {"sentence": "Untranslated example."}
                ]}
            }),
            "draft",
        );
        assert_eq!(result.meanings[0].part_of_speech.as_deref(), Some("n."));
        assert_eq!(result.meanings[0].text, "草稿");
        assert_eq!(result.uk_phonetic.as_deref(), Some("drɑːft"));
        assert_eq!(result.us_phonetic.as_deref(), Some("dræft"));
        assert_eq!(result.examples.len(), 1);
        assert_eq!(result.examples[0].text, "Read the draft.");
        assert_eq!(
            result.examples[0].translation.as_deref(),
            Some("请阅读草稿。")
        );
        assert!(result.translation.is_none());
    }

    #[test]
    fn chinese_entry_accepts_single_object_and_nested_senses() {
        let result = found(
            json!({
                "ce": {"word": {
                    "return-phrase": "草稿",
                    "trs": [{"tr": [{"l": {"i": ["draft", "rough copy"]}}]}, {"#text":"draft"}]
                }}
            }),
            "草稿",
        );
        assert_eq!(result.meanings.len(), 2);
        assert_eq!(result.meanings[0].text, "draft");
        assert_eq!(result.meanings[1].text, "rough copy");
        assert!(result.examples.is_empty());
    }

    #[test]
    fn full_query_translation_keeps_paragraphs_and_checks_echo() {
        let source = "First line.\nSecond line.";
        let parsed = found(
            json!({
                "input": source, "fanyi": {"input":"First line. Second line.", "tran":"第一行。\n第二行。"}
            }),
            source,
        );
        assert_eq!(parsed.translation.as_deref(), Some("第一行。\n第二行。"));
        assert!(parsed.meanings.is_empty());
        for response in [
            json!({"fanyi":{"input":"First line.","tran":"第一行。"}}),
            json!({"input":"First line.", "fanyi":{"tran":"第一行。"}}),
            json!({"blng_sents_part":{"sentence-pair":[{"sentence":"First."}]}}),
            json!({"ec":{"word":{"return-phrase":"First", "trs":[{"tran":"第一"}]}},
                   "blng_sents_part":{"sentence-pair":[{"sentence":"First.","sentence-translation":"第一。"}]}}),
            json!({"web_trans":{"web-translation":[{"key":"line", "trans":[{"value":"行"}]}]}}),
        ] {
            assert!(matches!(
                parse_response(response, source).unwrap(),
                LookupResult::NoTranslation
            ));
        }
    }

    #[test]
    fn accepts_exact_phrase_and_never_binds_multiple_anonymous_words_to_it() {
        let source = "look into";
        let response = json!({"input": source, "simple":{"word":[{"return-phrase":source}]},
            "ec":{"word":{"trs":[{"pos":"v.","tran":"调查"}]}}});
        assert_eq!(found(response.clone(), source).headword, source);
        let mut ambiguous = response;
        ambiguous["ec"]["word"] = json!([{"trs":[{"tran":"看"}]}, {"trs":[{"tran":"进入"}]}]);
        assert!(matches!(
            parse_response(ambiguous, source).unwrap(),
            LookupResult::NoTranslation
        ));
        let named = json!({"ec":{"word":{"head":source, "trs":[{"tran":"调查"}]}}});
        assert_eq!(found(named, source).headword, source);
        let identical = json!({"fanyi":{"input":"PDF","tran":"PDF"}});
        assert_eq!(found(identical, "PDF").translation.as_deref(), Some("PDF"));
    }

    #[test]
    fn malformed_unrecognized_and_missing_are_distinct() {
        for unknown in [
            json!([]),
            json!({"newSchema":true}),
            json!({"fanyi":{"newText":"hi"}}),
            json!({"fanyi":{"tran":{}}}),
            json!({"ec":{"word":"unexpected"}}),
        ] {
            assert_eq!(
                parse_response(unknown, "你好").unwrap_err().step,
                "YOUDAO_INVALID_REPLY"
            );
        }
        assert_eq!(
            entry(b"<html>", "hi").unwrap_err().step,
            "YOUDAO_INVALID_REPLY"
        );
        for missing in [
            json!({"input":"hi","ec":""}),
            json!({"typos":{"typo":[{"word":"hello"}]}}),
        ] {
            assert!(matches!(
                parse_response(missing, "hi").unwrap(),
                LookupResult::NotFound
            ));
        }
    }
}
