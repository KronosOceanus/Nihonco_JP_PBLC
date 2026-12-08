use super::*;
use serde::Deserialize;
use std::collections::HashSet;

#[test]
fn character_name_applies_to_all_engines() {
    assert_eq!(normalize_speech_text("Nihoncoだよ"), "にほんこだよ");
    for engine in ["say", "sapi"] {
        assert_eq!(
            normalize_speech_text_with_options("Nihoncoだよ", engine, "", ""),
            "にほんこだよ"
        );
    }
    assert_eq!(normalize_speech_text("niHONCo"), "にほんこ");
}

#[test]
fn nickname_reading_is_optional_and_does_not_change_display_text() {
    let text = "山田だよ";
    assert_eq!(
        normalize_speech_text_with_options(text, "", " 山田 ", " やまだ "),
        "やまだだよ"
    );
    assert_eq!(
        normalize_speech_text_with_options(text, "", "山田", ""),
        text
    );
    assert_eq!(
        normalize_speech_text_with_options(text, "", " ", "やまだ"),
        text
    );
    // Nickname substitution follows the VOICEVOX rules but precedes cleanup.
    assert_eq!(
        normalize_speech_text_with_options("AIとAI", "", "エーアイ", "あい🎤"),
        "あいとあい"
    );
}

#[test]
fn haha_changes_at_start_or_after_a_separator_unless_followed_by_small_tsu() {
    assert_eq!(
        normalize_speech_text("はは、笑ったね。"),
        "あはは、笑ったね。"
    );
    assert_eq!(
        normalize_speech_text("そうだね。はは。"),
        "そうだね。あはは。"
    );
    assert_eq!(
        normalize_speech_text("「はは」と言った"),
        "「あはは」と言った"
    );
    assert_eq!(normalize_speech_text("ははっ"), "ははっ");
    assert_eq!(
        normalize_speech_text("母はははっ と笑った"),
        "母はははっ と笑った"
    );
}

#[test]
fn w_runs_and_parenthetical_laughter_are_read_as_laughter() {
    for (src, expected) in [
        ("www すごい", "あはは すごい"),
        ("天才さんｗ で", "天才さんあはは で"),
        ("天才さんw で", "天才さんあはは で"),
        ("ww すごい", "あはは すごい"),
        ("天才さん（笑）", "天才さんあはは"),
        ("Webを開く", "Webを開く"),
        ("Ｗw！w W（本当）", "あはは！あはは あはは"),
        ("(w w)", ""),
    ] {
        assert_eq!(normalize_speech_text(src), expected, "{src}");
    }
    assert_eq!(
        normalize_speech_text_with_options("天才さん（笑）", "say", "", ""),
        "天才さんあはは"
    );
}

#[test]
fn latin_abbreviations_use_ascii_word_boundaries() {
    assert_eq!(normalize_speech_text("AI と OK"), "エーアイ と オーケー");
    assert_eq!(
        normalize_speech_text("Live2D のモデル"),
        "ライブツーディー のモデル"
    );
    assert_eq!(normalize_speech_text("PC を開く"), "ピーシー を開く");
    assert_eq!(
        prepare_v1("aiとoK。NPC AI2 _AI AI_", "voicevox", "", "", false),
        "エーアイとオーケー。NPC AI2 _AI AI_"
    );
    assert_eq!(normalize_speech_text("hello"), "hello");
}

#[test]
fn four_ascii_digits_followed_by_year_suffix_use_kanji_and_nen() {
    assert_eq!(
        normalize_speech_text("2026年に会った"),
        "二千二十六ねんに会った"
    );
    assert_eq!(year_to_kanji(2026).as_deref(), Some("二千二十六"));
    assert_eq!(year_to_kanji(2000).as_deref(), Some("二千"));
    assert_eq!(year_to_kanji(1999).as_deref(), Some("千九百九十九"));
    assert_eq!(year_to_kanji(26), None);
    assert_eq!(
        normalize_speech_text("0999年 / 3000年 / ２０２６年 / 2026 / 12026年"),
        "0999年 / 3000年 / ２０２６年 / 2026 / 1二千二十六ねん"
    );
}

#[test]
fn ellipses_become_pauses_and_pictographs_are_removed() {
    assert_eq!(normalize_speech_text("……そうだね🎤"), "、そうだね");
    assert_eq!(normalize_speech_text("はい！？"), "はい！？");
    assert_eq!(normalize_speech_text("え…  ...  👩‍💻 "), "え… 、");
    assert_eq!(normalize_speech_text("\u{feff}\t はい \t\t☕️\n"), "はい");
    assert_eq!(
        normalize_speech_text("\u{85}はは\u{85}"),
        "\u{85}はは\u{85}"
    );
}

#[test]
fn strips_markdown_and_asides_but_keeps_readable_labels_and_pauses() {
    assert_eq!(
        normalize_speech_text("## **AI**と[Nihonco](https://example.test)（注(内側)）……🎤🇯🇵👍🏽1️⃣"),
        "エーアイとにほんこ、"
    );
    assert_eq!(
        normalize_speech_text("```rust\nlet a = 0;\n```\n> `OK`（笑）"),
        "オーケーあはは"
    );
    assert_eq!(normalize_speech_text("まだ（未完"), "まだ（未完");
}

#[test]
fn voicevox_only_rules_do_not_affect_system_engines() {
    for engine in ["say", "sapi", "SAY"] {
        assert_eq!(
            normalize_speech_text_with_options("はは、笑ったね。", engine, "", ""),
            "はは、笑ったね。"
        );
        assert_eq!(
            normalize_speech_text_with_options("AI と OK…🎤", engine, "", ""),
            "AI と OK…"
        );
    }
    assert_eq!(
        normalize_speech_text_with_options("AI", "VOICEVOX", "", ""),
        "エーアイ"
    );
}

#[test]
fn representative_text_stays_stable_after_normalization() {
    // V1 accidentally compared normalize(once) to itself; assert the intended check.
    let once = normalize_speech_text("はは、笑ったね。AI と 2026年");
    assert_eq!(normalize_speech_text(&once), once);
}

#[test]
fn rules_have_unique_ids_and_metadata() {
    let mut ids = HashSet::new();
    // `note` is mandatory and string-typed in the table, but may be empty.
    for Rule { id, kind, note, .. } in RULES.iter() {
        assert!(!id.is_empty() && !kind.is_empty(), "{note}");
        assert!(ids.insert(id), "duplicate rule id: {id} ({note})");
    }
    const { assert!(RULES_VERSION >= 1) };
}

#[test]
fn v1_reading_fixture_normalizes_offline() {
    #[derive(Deserialize)]
    struct Fixture {
        engine: String,
        speaker: u32,
        at: String,
        cases: Vec<Case>,
    }
    #[derive(Deserialize)]
    struct Case {
        src: String,
        prepared: String,
        mora: String,
    }
    let fixture: Fixture = serde_json::from_str(include_str!("speech-readings.json")).unwrap();
    assert_eq!(fixture.engine, "0.26.0");
    assert_eq!(fixture.speaker, 46);
    assert!(!fixture.at.is_empty());
    assert_eq!(fixture.cases.len(), 9);
    for case in fixture.cases {
        assert_eq!(
            prepare_v1(&case.src, "voicevox", "", "", false),
            case.prepared,
            "V1 parity: {}",
            case.src
        );
        assert_eq!(
            normalize_speech_text(&case.src),
            case.prepared,
            "{}",
            case.src
        );
        // Synthesized moras are reference data, not output of a text normalizer.
        assert!(
            !case.mora.is_empty(),
            "missing recorded mora for {}",
            case.src
        );
    }
}

#[test]
fn pattern_speech_text_cleans_waves_notes_and_isolated_particles() {
    assert_eq!(pattern_speech_text("〜は"), "わ");
    assert_eq!(pattern_speech_text("〜へ"), "え");
    assert_eq!(pattern_speech_text("〜を"), "お");
    assert_eq!(pattern_speech_text("〜が（subject）"), "が");
    assert_eq!(pattern_speech_text("〜たり〜たりする"), "たり、たりする");
    assert_eq!(pattern_speech_text("〜が上手 / 〜が下手"), "が上手、が下手");
    assert_eq!(pattern_speech_text("〜は〜です"), "わ、です");
    assert_eq!(pattern_speech_text("〜てはいけない"), "てはいけない");
}
