//! Optional conversation settings for Nihonco, not separate roles or lesson modes.

/// A built-in practice setting. IDs are stable so a host can present a selector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScenePreset {
    pub id: &'static str,
    pub title_ja: &'static str,
    pub title_zh: &'static str,
    pub description_zh: &'static str,
    pub(super) guidance: &'static str,
}

const SCENES: &[ScenePreset] = &[
    ScenePreset {
        id: "daily",
        title_ja: "日常会話",
        title_zh: "日常闲聊",
        description_zh: "聊近况、兴趣和周末安排。",
        guidance: "身近な出来事、趣味、週末の予定について、友だちと話すように応じる。",
    },
    ScenePreset {
        id: "cafe",
        title_ja: "カフェ",
        title_zh: "咖啡店",
        description_zh: "练习点单、询问推荐和确认堂食或打包。",
        guidance: "カフェでのやり取り。注文、おすすめ、店内か持ち帰りかなど、相手の発言に合った話をする。",
    },
    ScenePreset {
        id: "travel",
        title_ja: "旅行",
        title_zh: "旅行",
        description_zh: "练习问路、乘车和安排行程。",
        guidance: "旅行先でのやり取り。道案内、乗り換え、行き先や予定について、相手の発言に合った話をする。",
    },
    ScenePreset {
        id: "workplace",
        title_ja: "職場",
        title_zh: "职场",
        description_zh: "练习打招呼、确认安排和礼貌地提出请求。",
        guidance: "職場でのやり取り。あいさつ、予定の確認、頼み事などに、学習レベルに合った丁寧さで応じる。",
    },
];

/// List all selectable presets; no selection is represented by `None`, not a preset ID.
pub fn list() -> &'static [ScenePreset] {
    SCENES
}

/// Resolve an exact stable ID. Arbitrary text is never interpreted as scene guidance.
pub fn find(id: &str) -> Option<&'static ScenePreset> {
    list().iter().find(|scene| scene.id == id)
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn scene_ids_are_unique_and_resolve_to_localized_presets() {
        let ids: HashSet<_> = list().iter().map(|scene| scene.id).collect();
        assert_eq!(ids.len(), list().len());
        for id in ["daily", "cafe", "travel", "workplace"] {
            assert!(ids.contains(id));
        }
        for scene in list() {
            assert_eq!(find(scene.id), Some(scene));
            for text in [
                scene.title_ja,
                scene.title_zh,
                scene.description_zh,
                scene.guidance,
            ] {
                assert!(!text.is_empty());
            }
        }
        assert_eq!(find("unknown"), None);
        assert_eq!(find(""), None);
    }
}
