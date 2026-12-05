use super::*;
use nihonco_core::dto::{
    AsrOptions, ListModelsRequest, LlmConfig, ProviderModelKind, ScreenPeekRequest, TtsRequest,
};
use nihonco_core::traits::{AsrEngine, TtsEngine};

use crate::test_http::Receiver;

#[test]
fn provider_origin_requests() {
    let main = Receiver::new();
    let other = Receiver::new();
    let core = CoreService::with_mocks();
    let mut cfg = core.get_config().unwrap();
    cfg.llm.base_url = main.address.clone();
    cfg.llm.api_key = "synthetic-main".into();
    for (address, key, allowed) in [
        (&main.address, None, true),
        (&other.address, Some("synthetic-dedicated"), true),
        (&other.address, None, false),
    ] {
        let base = Some(format!("{address}/v1"));
        let key = key.map(str::to_owned);
        cfg.screen_peek.vision_base_url = base.clone();
        cfg.screen_peek.vision_api_key = key.clone();
        cfg.asr.cloud_base_url = base.clone();
        cfg.asr.cloud_api_key = key.clone();
        cfg.tts.cloud_base_url = base.clone();
        cfg.tts.cloud_api_key = key.clone();
        core.update_config(cfg.clone()).unwrap();
        let peek = core.run_screen_peek(&ScreenPeekRequest {
            image_base64_jpeg: "/9j/".into(),
            window_title: None,
            user_hint: None,
        });
        assert_eq!(peek.is_ok(), allowed, "{peek:?}");
        let asr = open_cloud_asr(&cfg.asr, &cfg.llm)
            .and_then(|engine| engine.transcribe(&[0.0; 320], &AsrOptions::default()));
        assert_eq!(asr.is_ok(), allowed, "{asr:?}");
        // Saved synthesis and unsaved preview both open this engine with their respective settings.
        let req: TtsRequest =
            serde_json::from_value(serde_json::json!({"text":"テスト","speakerId":0})).unwrap();
        let tts = open_cloud_tts(&cfg.tts, &cfg.llm).and_then(|engine| engine.synthesize(&req));
        assert_eq!(tts.is_ok(), allowed, "{:?}", tts.err());
        let preview =
            crate::commands::audio::preview_cloud_tts(&cfg.tts, &cfg.llm, "テスト".into());
        assert_eq!(preview.is_ok(), allowed, "{:?}", preview.err());
        for kind in [
            ProviderModelKind::Vision,
            ProviderModelKind::Tts,
            ProviderModelKind::Asr,
        ] {
            core.list_provider_models(&ListModelsRequest {
                base_url: base.clone().unwrap(),
                api_key: key.clone().unwrap_or_default(),
                kind,
                timeout_secs: Some(3),
            })
            .unwrap();
        }
    }
    let expected = [
        "/v1/chat/completions",
        "/v1/audio/transcriptions",
        "/v1/audio/speech",
        "/v1/audio/speech",
        "/v1/models",
        "/v1/models",
        "/v1/models",
    ];
    let marked = |key: &str| {
        expected
            .map(|path| (path.to_owned(), key.to_owned()))
            .to_vec()
    };
    let a = main.finish();
    let b = other.finish();
    assert_eq!(a, marked("main"));
    let mut dedicated = marked("dedicated");
    dedicated.extend(vec![("/v1/models".into(), "none".into()); 3]);
    assert_eq!(b, dedicated);
    println!(
        "origin A={} B={} B-main=0 B-dedicated=7 B-anonymous=3",
        a.len(),
        b.len()
    );
}

#[test]
fn clone_origin_credentials() {
    let mut llm = LlmConfig {
        base_url: "https://DASHSCOPE.aliyuncs.com:443/v1".into(),
        api_key: "synthetic-main".into(),
        ..Default::default()
    };
    for (target, dedicated, expected) in [
        (
            "https://dashscope.aliyuncs.com/compatible-mode/v1",
            None,
            "synthetic-main",
        ),
        (
            "https://dashscope-intl.aliyuncs.com",
            Some("synthetic-dedicated"),
            "synthetic-dedicated",
        ),
        ("https://dashscope-intl.aliyuncs.com", None, ""),
        ("http://dashscope.aliyuncs.com", None, ""),
        ("https://dashscope.aliyuncs.com:8443", None, ""),
    ] {
        let (address, key) = llm.provider_connection(Some(target), dedicated);
        assert_eq!(key, expected);
        assert_eq!(
            nihonco_audio::voice_clone::VoiceCloneClient::new(address, key).is_ok(),
            !expected.is_empty()
        );
    }
    llm.base_url = "http://127.0.0.1:1".into();
    assert!(
        nihonco_audio::voice_clone::VoiceCloneClient::new(&llm.base_url, &llm.api_key).is_err()
    );
}
