//! Hostile stdout lines: the parser runs on the session's reader thread, so no line may panic it.

use ccx_proto::*;

fn event(line: &str) -> Event {
    parse_line(line).unwrap().unwrap().event
}

#[test]
fn long_lines_with_multibyte_text_anywhere_near_the_start() {
    // Whatever byte offset a character straddles, a long line must parse.
    for pad in 0..120 {
        let line = format!(r#"{{"type":"user","message":{{"role":"user","content":"{}{}"}}}}"#, "a".repeat(pad), "é漢🎉".repeat(1500));
        assert!(matches!(event(&line), Event::User(_)), "pad={pad}");
    }
}

#[test]
fn only_a_commands_changed_line_is_skipped() {
    let long = "x".repeat(5000);
    let skipped = format!(r#"{{"type":"system","subtype":"commands_changed","commands":["{long}"]}}"#);
    assert_eq!(event(&skipped), Event::Other { kind: "system/commands_changed".into() });
    let text = format!(r#"{{"type":"user","message":{{"content":"commands_changed"}},"pad":"{long}"}}"#);
    assert!(matches!(event(&text), Event::User(_)));
}

#[test]
fn every_truncation_and_type_confusion_of_real_lines_is_survived() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/claude");
    let mut lines = Vec::new();
    for f in std::fs::read_dir(dir).unwrap() {
        let p = f.unwrap().path();
        if p.extension().is_some_and(|e| e == "jsonl") {
            lines.extend(std::fs::read_to_string(p).unwrap().lines().map(str::to_owned));
        }
    }
    assert!(lines.len() > 20);
    for line in &lines {
        // Cut short, as a killed process leaves it.
        for i in (0..line.len().min(600)).step_by(7) {
            if let Some(cut) = line.get(..i) {
                let _ = parse_line(cut);
            }
        }
        // Every value in turn replaced by each other JSON kind.
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line.trim_start_matches('\u{feff}')) else { continue };
        let mut paths = Vec::new();
        walk(&v, &mut Vec::new(), &mut paths);
        for path in paths.iter().take(80) {
            for odd in ["null", "true", "-1", "1e300", "18446744073709551615", "\"\"", "\"x\"", "[]", "[null,1]", "{}"] {
                let mut m = v.clone();
                let mut at = &mut m;
                for k in path {
                    at = match at {
                        serde_json::Value::Array(a) => &mut a[k.parse::<usize>().unwrap()],
                        o => &mut o[k.as_str()],
                    };
                }
                *at = serde_json::from_str(odd).unwrap();
                let _ = parse_line(&m.to_string());
            }
        }
    }
}

fn walk(v: &serde_json::Value, at: &mut Vec<String>, out: &mut Vec<Vec<String>>) {
    let children: Vec<(String, &serde_json::Value)> = match v {
        serde_json::Value::Object(o) => o.iter().map(|(k, v)| (k.clone(), v)).collect(),
        serde_json::Value::Array(a) => a.iter().enumerate().map(|(i, v)| (i.to_string(), v)).collect(),
        _ => return,
    };
    for (k, c) in children {
        at.push(k);
        out.push(at.clone());
        walk(c, at, out);
        at.pop();
    }
}

#[test]
fn absurd_token_counts_do_not_overflow() {
    let line = r#"{"type":"stream_event","event":{"type":"message_start","message":{"usage":{"input_tokens":18446744073709551615,"cache_read_input_tokens":18446744073709551615}}}}"#;
    assert!(matches!(event(line), Event::MessageStart { context_tokens: u64::MAX, .. }));
}

#[test]
fn deeply_nested_json_is_an_error_not_a_crash() {
    let line = format!(r#"{{"type":"assistant","message":{}1{}}}"#, "[".repeat(100_000), "]".repeat(100_000));
    assert!(parse_line(&line).is_err());
}

#[test]
fn base64_rejects_what_is_not_base64() {
    for bad in ["Zg==Zg", "Zg=!", "Z", "Zm9vZ", "====x", "Zm 9v é"] {
        assert_eq!(base64_decode(bad), None, "{bad:?}");
    }
    for good in ["", "==", "Zg", "Zg=", "Zg==", " Zg==\r\n", "Zm9v"] {
        assert!(base64_decode(good).is_some(), "{good:?}");
    }
    let mut seed = 99u64;
    for n in 0..400 {
        let data: Vec<u8> = (0..n % 70)
            .map(|_| {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                (seed >> 33) as u8
            })
            .collect();
        assert_eq!(base64_decode(&base64_encode(&data)).unwrap(), data);
    }
}

#[test]
fn only_the_promised_image_types_are_kept() {
    let block = |t: &str| format!(r#"{{"type":"image","source":{{"type":"base64","media_type":"{t}","data":"Zm9v"}}}}"#);
    let line = format!(
        r#"{{"type":"user","message":{{"content":[{{"type":"tool_result","tool_use_id":"t","content":[{},{},{},{},{}]}}]}}}}"#,
        block("image/svg+xml"),
        block("text/html"),
        block("image/png"),
        block("image/jpeg"),
        block("image/webp"),
    );
    let Event::User(u) = event(&line) else { panic!() };
    let types: Vec<&str> = u.tool_results[0].images.iter().map(|i| i.media_type.as_str()).collect();
    assert_eq!(types, ["image/png", "image/jpeg", "image/webp"]);
}

#[test]
fn a_huge_result_of_multibyte_text_is_cut_on_a_character() {
    for pad in 0..5 {
        let line = format!(r#"{{"type":"user","message":{{"content":[{{"type":"tool_result","tool_use_id":"t","content":"{}{}"}}]}}}}"#, "a".repeat(pad), "🎉".repeat(10_000));
        let Event::User(u) = event(&line) else { panic!() };
        assert!(u.tool_results[0].text.ends_with("(truncated)") && u.tool_results[0].text.len() < MAX_RESULT_TEXT + 32);
    }
}

#[test]
fn peer_envelopes_in_every_state_of_damage() {
    let full = r#"<cross-session-message from="a" from-name="n" encoded="1">é &lt;x&gt;</cross-session-message>"#;
    let origin = serde_json::json!({ "kind": "peer" });
    for (i, _) in full.char_indices() {
        let _ = peer::inbound(&origin, &serde_json::json!(&full[..i]), true);
        let _ = peer::inbound(&origin, &serde_json::json!(&full[i..]), true);
    }
    let notice = "[Cross-session delivery notice] held (recipient: x; msg_id: é) é";
    for (i, _) in notice.char_indices() {
        let _ = peer::inbound(&serde_json::Value::Null, &serde_json::json!(&notice[..i]), true);
    }
}
