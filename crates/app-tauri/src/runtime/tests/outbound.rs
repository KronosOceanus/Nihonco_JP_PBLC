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
        cfg.screen_peek.vision_reuse_llm = Some(false);
        cfg.screen_peek.vision_base_url = base.clone();
        cfg.screen_peek.vision_api_key = key.clone();
        cfg.asr.cloud_reuse_llm = Some(false);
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
            crate::commands::audio::preview_cloud_tts(&core, &cfg.tts, &cfg.llm, "テスト".into());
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

#[test]
fn recording_route_requests() {
    use nihonco_audio::mic::{CapturedAudio, NativeMicStatus};
    use nihonco_core::dto::{AsrBackendInfo, AsrProviderMode, AsrResult};
    struct Local(Arc<AtomicU32>);
    impl AsrEngine for Local {
        fn active_backend(&self) -> AsrBackendInfo {
            AsrBackendInfo {
                kind: nihonco_core::dto::AsrBackendKind::Cpu,
                ..MockAsrEngine.active_backend()
            }
        }
        fn transcribe(&self, pcm: &[f32], options: &AsrOptions) -> CoreResult<AsrResult> {
            assert_eq!(pcm.len(), 320);
            self.0.fetch_add(1, Ordering::Relaxed);
            MockAsrEngine.transcribe(pcm, options)
        }
    }
    for case in [
        "local-cloud",
        "cloud-cloud",
        "away-back",
        "cancel",
        "local",
        "cloud",
    ] {
        let dir = TestDir::new();
        let state = app_state(&dir.0);
        let calls = Arc::new(AtomicU32::new(0));
        state
            .core
            .set_asr_engine(Arc::new(Local(calls.clone())))
            .unwrap();
        let a = Receiver::new();
        let b = Receiver::new();
        let switch = |receiver: &Receiver| {
            state
                .write_config(|cfg| {
                    cfg.asr.provider_mode = AsrProviderMode::CloudAi;
                    cfg.asr.cloud_reuse_llm = Some(false);
                    cfg.asr.cloud_base_url = Some(receiver.address.clone());
                    cfg.asr.cloud_api_key = Some("synthetic-dedicated".into());
                    Ok(())
                })
                .unwrap();
        };
        if !matches!(case, "local-cloud" | "local") {
            switch(&a);
        }
        let local_route = state.core.local_asr_route_version().unwrap();
        assert_eq!(
            local_route.is_some(),
            matches!(case, "local-cloud" | "local")
        );
        state
            .recording
            .start(&state.core, "pet", || Ok(()))
            .unwrap();
        assert!(state
            .recording
            .cancel(Some("settings"), || -> CoreResult<()> {
                panic!("another window cancelled the pet's mic")
            })
            .is_err());
        match case {
            "local-cloud" | "cloud-cloud" => switch(&b),
            "away-back" => {
                switch(&b);
                switch(&a);
            }
            "cancel" => state.recording.cancel(Some("pet"), || Ok(())).unwrap(),
            _ => {}
        }
        let submit = || {
            state
                .recording
                .submit(&state.core, "pet", AsrOptions::default(), false, || {
                    Ok((
                        CapturedAudio {
                            pcm_16k: vec![0.125; 320],
                            duration_ms: 20,
                        },
                        crate::commands::audio::mic_status_dto(
                            NativeMicStatus {
                                standby_active: false,
                                hard_muted: false,
                                continuous_active: false,
                                device_name: None,
                                is_bluetooth: false,
                                effective_mode: MicKeepAliveMode::AlwaysOn,
                                stream_open: false,
                                recording: false,
                            },
                            false,
                            0,
                        ),
                    ))
                })
        };
        let result = submit();
        if matches!(case, "local" | "cloud") {
            assert_eq!(result.unwrap().duration_ms, 20);
        } else {
            let error = result.unwrap_err().to_string();
            assert!(error.contains("重新录音"), "{case} {error}");
        }
        assert!(submit().is_err(), "consumed segment submitted twice");
        let hits_a = a.finish();
        let hits_b = b.finish();
        let local = calls.load(Ordering::Relaxed);
        assert_eq!(local, u32::from(case == "local"));
        assert_eq!(hits_a.len(), usize::from(case == "cloud"));
        assert!(hits_a
            .iter()
            .all(|(p, k)| p.ends_with("/audio/transcriptions") && k == "dedicated"));
        assert!(hits_b.is_empty());
        println!(
            "segment {case}: local={local} A={} B={}",
            hits_a.len(),
            hits_b.len()
        );
    }
}
