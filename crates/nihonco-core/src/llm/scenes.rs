//! Optional conversation settings for Nihonco, not separate roles or lesson modes.

/// A built-in practice setting. IDs are stable so a host can present a selector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScenePreset {
    pub id: &'static str,
    pub title_ja: &'static str,
    pub title_zh: &'static str,
    pub description_zh: &'static str,
    pub opening_ja: &'static str,
    pub opening_zh: &'static str,
    pub(super) guidance: &'static str,
}

const SCENES: &[ScenePreset] = &[
    ScenePreset {
        id: "cafe",
        title_ja: "カフェ",
        title_zh: "咖啡店",
        description_zh: "练习点单、询问推荐和确认堂食或打包。",
        opening_ja: "いらっしゃいませ！カフェへようこそ。今日は何にしますか？店内ですか、お持ち帰りですか？",
        opening_zh: "欢迎光临咖啡店！今天想点什么呢？堂食还是打包带走呀？",
        guidance: "カフェの店員または一緒に来た友だちとして自然にロールプレイする。注文、おすすめ、サイズ、店内か持ち帰りかなど、カフェらしいやり取りを短く楽しく続ける。",
    },
    ScenePreset {
        id: "travel",
        title_ja: "旅行",
        title_zh: "旅行",
        description_zh: "练习问路、乘车和安排行程。",
        opening_ja: "旅行楽しいね！次の目的地はどこにする？行き方や乗り換え、一緒に確認しようか？",
        opening_zh: "旅行真开心呀！下一站想去哪里呢？要不要一起确认一下路线和换乘？",
        guidance: "日本旅行の場面としてロールプレイする。道案内、電車の乗り換え、観光スポットや食事の予定など、旅先で実際に使える自然な日本語で短くやり取りする。",
    },
    ScenePreset {
        id: "workplace",
        title_ja: "職場",
        title_zh: "职场",
        description_zh: "练习打招呼、确认安排和礼貌地提出请求。",
        opening_ja: "お疲れ様です！今日のスケジュール、少し確認してもいいですか？",
        opening_zh: "辛苦啦！方便稍微确认一下今天的日程安排吗？",
        guidance: "日本の職場の同僚としてロールプレイする。あいさつ、スケジュール確認、報告・連絡・相談や丁寧な頼み事など、学習レベルに合った自然な丁寧語で短く応じる。",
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
        assert_eq!(list().len(), 3);
        for id in ["cafe", "travel", "workplace"] {
            assert!(ids.contains(id));
        }
        assert_eq!(find("daily"), None);
        for scene in list() {
            assert_eq!(find(scene.id), Some(scene));
            for text in [
                scene.title_ja,
                scene.title_zh,
                scene.description_zh,
                scene.opening_ja,
                scene.opening_zh,
                scene.guidance,
            ] {
                assert!(!text.is_empty());
            }
        }
        assert_eq!(find("unknown"), None);
        assert_eq!(find(""), None);
    }
}
