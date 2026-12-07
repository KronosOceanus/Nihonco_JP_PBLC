//! 4-way offline spoken-Japanese furigana benchmark:
//!   1) IPADIC + legacy heuristic aligner (V2.0.0 baseline)
//!   2) IPADIC + new pipeline (DP split_pieces + counters + numerals + invariants)
//!   3) Sudachi Core (Mode A) + new pipeline
//!   4) Sudachi Core (Mode B) + new pipeline
//!
//! Run with:
//!   cargo run -p nihonco-audio --example furigana_bench --release

use std::path::Path;
use std::time::Instant;

use nihonco_audio::sudachi_tokenizer::{SudachiSplitMode, SudachiTokenizer};
use nihonco_audio::tokenizer::LinderaTokenizer;
use nihonco_core::dto::RubySpan;
use nihonco_core::jp::reading_assist::katakana_to_hiragana;
use nihonco_core::jp::ruby_align::check_ruby_invariants;
use nihonco_core::traits::Tokenizer;

#[derive(Clone, Copy)]
struct GoldCase {
    category: &'static str,
    text: &'static str,
    /// Full expected hiragana reading of `text` (katakana converted to hiragana, punctuation kept).
    expected_reading: &'static str,
    /// Required exact `(surface_span, reading)` anchors that must appear cleanly in the aligned spans.
    required_spans: &'static [(&'static str, &'static str)],
}

const GOLD_CASES: &[GoldCase] = &[
    // ── 1. Daily greetings & casual spoken Japanese (25) ──
    GoldCase { category: "日常口语", text: "今日も一緒に日本語を楽しもう", expected_reading: "きょうもいっしょににほんごをたのしもう", required_spans: &[("今日", "きょう"), ("一緒", "いっしょ"), ("日本語", "にほんご"), ("楽", "たの")] },
    GoldCase { category: "日常口语", text: "明日は晴れるといいね", expected_reading: "あしたははれるといいね", required_spans: &[("明日", "あした"), ("晴", "は")] },
    GoldCase { category: "日常口语", text: "昨日はよく眠れた？", expected_reading: "きのうはよくねむれた？", required_spans: &[("昨日", "きのう"), ("眠", "ねむ")] },
    GoldCase { category: "日常口语", text: "今すごく眠いんだよね", expected_reading: "いますごくねむいんだよね", required_spans: &[("今", "いま"), ("眠", "ねむ")] },
    GoldCase { category: "日常口语", text: "お腹すいたから何か食べよう", expected_reading: "おなかすいたからなにかたべよう", required_spans: &[("腹", "なか"), ("何", "なに"), ("食", "た")] },
    GoldCase { category: "日常口语", text: "本当に大丈夫？無理しないでね", expected_reading: "ほんとうにだいじょうぶ？むりしないでね", required_spans: &[("本当", "ほんとう"), ("大丈夫", "だいじょうぶ"), ("無理", "むり")] },
    GoldCase { category: "日常口语", text: "友達とカフェで話してきた", expected_reading: "ともだちとかふぇではなしてきた", required_spans: &[("友達", "ともだち"), ("話", "はな")] },
    GoldCase { category: "日常口语", text: "大人になると時間が早いね", expected_reading: "おとなになるとじかんがはやいね", required_spans: &[("大人", "おとな"), ("時間", "じかん"), ("早", "はや")] },
    GoldCase { category: "日常口语", text: "日本語すごく上手になったね", expected_reading: "にほんごすごくじょうずになったね", required_spans: &[("日本語", "にほんご"), ("上手", "じょうず")] },
    GoldCase { category: "日常口语", text: "私にも教えてくれる？", expected_reading: "わたしにもおしえてくれる？", required_spans: &[("私", "わたし"), ("教", "おし")] },
    GoldCase { category: "日常口语", text: "今日は何をして過ごす予定？", expected_reading: "きょうはなにをしてすごすよてい？", required_spans: &[("今日", "きょう"), ("何", "なに"), ("過", "す"), ("予定", "よてい")] },
    GoldCase { category: "日常口语", text: "少し休憩して温かいお茶を飲もう", expected_reading: "すこしきゅうけいしてあたたかいおちゃをのもう", required_spans: &[("少", "すこ"), ("休憩", "きゅうけい"), ("温", "あたた"), ("茶", "ちゃ"), ("飲", "の")] },
    GoldCase { category: "日常口语", text: "天気いいし散歩に行こうか", expected_reading: "てんきいいしさんぽにいこうか", required_spans: &[("天気", "てんき"), ("散歩", "さんぽ"), ("行", "い")] },
    GoldCase { category: "日常口语", text: "元気そうで安心したよ", expected_reading: "げんきそうであんしんしたよ", required_spans: &[("元気", "げんき"), ("安心", "あんしん")] },
    GoldCase { category: "日常口语", text: "朝起きるのつらいよね", expected_reading: "あさおきるのつらいよね", required_spans: &[("朝", "あさ"), ("起", "お")] },
    GoldCase { category: "日常口语", text: "夜更かししすぎないでね", expected_reading: "よふかししすぎないでね", required_spans: &[("夜更", "よふ")] },
    GoldCase { category: "日常口语", text: "今週末は家でゆっくりする", expected_reading: "こんしゅうまつはいえでゆっくりする", required_spans: &[("今週末", "こんしゅうまつ"), ("家", "いえ")] },
    GoldCase { category: "日常口语", text: "最近ちょっと忙しいんだ", expected_reading: "さいきんちょっといそがしいんだ", required_spans: &[("最近", "さいきん"), ("忙", "いそが")] },
    GoldCase { category: "日常口语", text: "その映画めっちゃ面白かった", expected_reading: "そのえいがめっちゃおもしろかった", required_spans: &[("映画", "えいが"), ("面白", "おもしろ")] },
    GoldCase { category: "日常口语", text: "優しい言葉をかけてくれて嬉しい", expected_reading: "やさしいことばをかけてくれてうれしい", required_spans: &[("優", "やさ"), ("言葉", "ことば"), ("嬉", "うれ")] },
    GoldCase { category: "日常口语", text: "恥ずかしいから見ないでよ", expected_reading: "はずかしいからみないでよ", required_spans: &[("恥", "は"), ("見", "み")] },
    GoldCase { category: "日常口语", text: "新しい音楽を見つけたんだ", expected_reading: "あたらしいおんがくをみつけたんだ", required_spans: &[("新", "あたら"), ("音楽", "おんがく"), ("見", "み")] },
    GoldCase { category: "日常口语", text: "今度一緒にゲームしよう", expected_reading: "こんどいっしょにげーむしよう", required_spans: &[("今度", "こんど"), ("一緒", "いっしょ")] },
    GoldCase { category: "日常口语", text: "気をつけて帰ってね", expected_reading: "きをつけてかえってね", required_spans: &[("気", "き"), ("帰", "かえ")] },
    GoldCase { category: "日常口语", text: "お疲れ様、今日も頑張ったね", expected_reading: "おつかれさま、きょうもがんばったね", required_spans: &[("疲", "つか"), ("様", "さま"), ("今日", "きょう"), ("頑張", "がんば")] },

    // ── 2. Repeated-kana okurigana & compound verbs/nouns (20) ──
    GoldCase { category: "送假名对齐", text: "恋煩いって切ないよね", expected_reading: "こいわずらいってせつないよね", required_spans: &[("恋煩", "こいわずら"), ("切", "せつ")] },
    GoldCase { category: "送假名对齐", text: "取り扱いには気をつけてね", expected_reading: "とりあつかいにはきをつけてね", required_spans: &[("取", "と"), ("扱", "あつか")] },
    GoldCase { category: "送假名对齐", text: "駅前でお買い物してきたよ", expected_reading: "えきまえでおかいものしてきたよ", required_spans: &[("駅前", "えきまえ"), ("買", "か"), ("物", "もの")] },
    GoldCase { category: "送假名对齐", text: "気持ちを素直に受け入れた", expected_reading: "きもちをすなおにうけいれた", required_spans: &[("気持", "きも"), ("素直", "すなお"), ("受", "う"), ("入", "い")] },
    GoldCase { category: "送假名对齐", text: "予約を取り消すのを忘れてた", expected_reading: "よやくをとりけすのをわすれてた", required_spans: &[("予約", "よやく"), ("取", "と"), ("消", "け"), ("忘", "わす")] },
    GoldCase { category: "送假名对齐", text: "ガソリンを満タンにしたよ", expected_reading: "がそりんをまんたんにしたよ", required_spans: &[("満", "まん")] },
    GoldCase { category: "送假名对齐", text: "駅前で待ち合わせしよう", expected_reading: "えきまえでまちあわせしよう", required_spans: &[("待", "ま"), ("合", "あ")] },
    GoldCase { category: "送假名对齐", text: "来月引っ越しする予定だよ", expected_reading: "らいげつひっこしするよていだよ", required_spans: &[("来月", "らいげつ"), ("引", "ひ"), ("越", "こ")] },
    GoldCase { category: "送假名对齐", text: "試験の申し込みは終わった？", expected_reading: "しけんのもうしこみはおわった？", required_spans: &[("試験", "しけん"), ("申", "もう"), ("込", "こ"), ("終", "お")] },
    GoldCase { category: "送假名对齐", text: "ちゃんと話し合いができてよかった", expected_reading: "ちゃんとはなしあいができてよかった", required_spans: &[("話", "はな"), ("合", "あ")] },
    GoldCase { category: "送假名对齐", text: "楽しい思い出をたくさん作ろう", expected_reading: "たのしいおもいでをたくさんつくろう", required_spans: &[("楽", "たの"), ("思", "おも"), ("出", "で"), ("作", "つく")] },
    GoldCase { category: "送假名对齐", text: "過去を振り返るのも大事だね", expected_reading: "かこをふりかえるのもだいじだね", required_spans: &[("過去", "かこ"), ("振", "ふ"), ("返", "かえ"), ("大事", "だいじ")] },
    GoldCase { category: "送假名对齐", text: "落とし物を交番に届けた", expected_reading: "おとしものをこうばんにとどけた", required_spans: &[("落", "お"), ("物", "もの"), ("交番", "こうばん"), ("届", "とど")] },
    GoldCase { category: "送假名对齐", text: "食べ歩きがすごく楽しかった", expected_reading: "たべあるきがすごくたのしかった", required_spans: &[("食", "た"), ("歩", "ある")] },
    GoldCase { category: "送假名对齐", text: "見落としがないか確認しよう", expected_reading: "みおとしがないかかくにんしよう", required_spans: &[("見落", "みお"), ("確認", "かくにん")] },
    GoldCase { category: "送假名对齐", text: "荷物の受け取りをお願いね", expected_reading: "にもつのうけとりをおねがいね", required_spans: &[("荷物", "にもつ"), ("受", "う"), ("取", "と"), ("願", "ねが")] },
    GoldCase { category: "送假名对齐", text: "思い切って挑戦してみよう", expected_reading: "おもいきってちょうせんしてみよう", required_spans: &[("思", "おも"), ("切", "き"), ("挑戦", "ちょうせん")] },
    GoldCase { category: "送假名对齐", text: "朝ご飯を作り置きしておいた", expected_reading: "あさごはんをつくりおきしておいた", required_spans: &[("作", "つく"), ("置", "お")] },
    GoldCase { category: "送假名对齐", text: "飲み物を買い出しに行こう", expected_reading: "のみものをかいだしにいこう", required_spans: &[("飲", "の"), ("物", "もの"), ("買", "か"), ("出", "だ")] },
    GoldCase { category: "送假名对齐", text: "締め切りに間に合ってよかった", expected_reading: "しめきりにまにあってよかった", required_spans: &[("締", "し"), ("切", "き"), ("間", "ま"), ("合", "あ")] },

    // ── 3. Numerals & counters (25) ──
    GoldCase { category: "数词助数词", text: "今日は2人で出かけよう", expected_reading: "きょうはふたりででかけよう", required_spans: &[("2人", "ふたり"), ("出", "で")] },
    GoldCase { category: "数词助数词", text: "1人で悩まないで話してね", expected_reading: "ひとりでなやまないではなしてね", required_spans: &[("1人", "ひとり"), ("悩", "なや")] },
    GoldCase { category: "数词助数词", text: "4人でパーティーをしたよ", expected_reading: "よにんでぱーてぃーをしたよ", required_spans: &[("4人", "よにん")] },
    GoldCase { category: "数词助数词", text: "ペンを3本買ってきた", expected_reading: "ぺんをさんぼんかってきた", required_spans: &[("3本", "さんぼん"), ("買", "か")] },
    GoldCase { category: "数词助数词", text: "水を1本ください", expected_reading: "みずをいっぽんください", required_spans: &[("水", "みず"), ("1本", "いっぽん")] },
    GoldCase { category: "数词助数词", text: "あと5分で出発するよ", expected_reading: "あとごふんでしゅっぱつするよ", required_spans: &[("5分", "ごふん"), ("出発", "しゅっぱつ")] },
    GoldCase { category: "数词助数词", text: "10分だけ休憩しよう", expected_reading: "じゅっぷんだけきゅうけいしよう", required_spans: &[("10分", "じゅっぷん")] },
    GoldCase { category: "数词助数词", text: "今年で24歳になったよ", expected_reading: "ことしでにじゅうよんさいになったよ", required_spans: &[("今年", "ことし"), ("24歳", "にじゅうよんさい")] },
    GoldCase { category: "数词助数词", text: "弟は20歳になりました", expected_reading: "おとうとははたちになりました", required_spans: &[("弟", "おとうと"), ("20歳", "はたち")] },
    GoldCase { category: "数词助数词", text: "もう1回やってみよう", expected_reading: "もういっかいやってみよう", required_spans: &[("1回", "いっかい")] },
    GoldCase { category: "数词助数词", text: "3回練習したら覚えたよ", expected_reading: "さんかいれんしゅうしたらおぼえたよ", required_spans: &[("3回", "さんかい"), ("練習", "れんしゅう"), ("覚", "おぼ")] },
    GoldCase { category: "数词助数词", text: "猫を3匹飼っているんだ", expected_reading: "ねこをさんびきかっているんだ", required_spans: &[("猫", "ねこ"), ("3匹", "さんびき"), ("飼", "か")] },
    GoldCase { category: "数词助数词", text: "コーヒーを1杯飲みたい", expected_reading: "こーひーをいっぱいのみたい", required_spans: &[("1杯", "いっぱい"), ("飲", "の")] },
    GoldCase { category: "数词助数词", text: "お店は3階にあるよ", expected_reading: "おみせはさんがいにあるよ", required_spans: &[("店", "みせ"), ("3階", "さんがい")] },
    GoldCase { category: "数词助数词", text: "4月に桜が咲くよ", expected_reading: "しがつにさくらがさくよ", required_spans: &[("4月", "しがつ"), ("桜", "さくら"), ("咲", "さ")] },
    GoldCase { category: "数词助数词", text: "八月はすごく暑いね", expected_reading: "はちがつはすごくあついね", required_spans: &[("八月", "はちがつ"), ("暑", "あつ")] },
    GoldCase { category: "数词助数词", text: "9時に待ち合わせね", expected_reading: "くじにまちあわせね", required_spans: &[("9時", "くじ")] },
    GoldCase { category: "数词助数词", text: "本を6冊読んだよ", expected_reading: "ほんをろくさつよんだよ", required_spans: &[("本", "ほん"), ("6冊", "ろくさつ"), ("読", "よ")] },
    GoldCase { category: "数词助数词", text: "りんごを3つ買ったよ", expected_reading: "りんごをみっつかったよ", required_spans: &[("3", "みっ")] },
    GoldCase { category: "数词助数词", text: "番号は33だったよ", expected_reading: "ばんごうはさんじゅうさんだったよ", required_spans: &[("番号", "ばんごう"), ("33", "さんじゅうさん")] },
    GoldCase { category: "数词助数词", text: "合計で300円になるよ", expected_reading: "ごうけいでさんびゃくえんになるよ", required_spans: &[("合計", "ごうけい")] },
    GoldCase { category: "数词助数词", text: "8階まで階段で上った", expected_reading: "はっかいまでかいだんでのぼった", required_spans: &[("8階", "はっかい"), ("階段", "かいだん")] },
    GoldCase { category: "数词助数词", text: "6個入りのドーナツを買った", expected_reading: "ろっこいりのどーなつをかった", required_spans: &[("6個", "ろっこ")] },
    GoldCase { category: "数词助数词", text: "鳥が3羽飛んでいるよ", expected_reading: "とりがさんばとんでいるよ", required_spans: &[("鳥", "とり"), ("3羽", "さんば"), ("飛", "と")] },
    GoldCase { category: "数词助数词", text: "あと10秒で始まるよ", expected_reading: "あとじゅうびょうではじまるよ", required_spans: &[("10秒", "じゅうびょう"), ("始", "はじ")] },

    // ── 4. Modern / tech / anime / everyday compound words (20) ──
    GoldCase { category: "现代口语新词", text: "動画配信を見ながら勉強してる", expected_reading: "どうがはいしんをみながらべんきょうしてる", required_spans: &[("動画", "どうが"), ("配信", "はいしん"), ("勉強", "べんきょう")] },
    GoldCase { category: "现代口语新词", text: "推し活って毎日が楽しくなるね", expected_reading: "おしかつってまいにちがたのしくなるね", required_spans: &[("毎日", "まいにち"), ("楽", "たの")] },
    GoldCase { category: "现代口语新词", text: "スマホの充電切れに注意して", expected_reading: "すまほのじゅうでんぎれにちゅういして", required_spans: &[("充電", "じゅうでん"), ("注意", "ちゅうい")] },
    GoldCase { category: "现代口语新词", text: "パソコンを再起動してみよう", expected_reading: "ぱそこんをさいきどうしてみよう", required_spans: &[("再起動", "さいきどう")] },
    GoldCase { category: "现代口语新词", text: "設定画面から音声認識を切り替えられるよ", expected_reading: "せっていがめんからおんせいにんしきをきりかえられるよ", required_spans: &[("設定", "せってい"), ("画面", "がめん"), ("音声", "おんせい"), ("認識", "にんしき")] },
    GoldCase { category: "现代口语新词", text: "画面共有しながら一緒に見よう", expected_reading: "がめんきょうゆうしながらいっしょにみよう", required_spans: &[("画面", "がめん"), ("共有", "きょうゆう")] },
    GoldCase { category: "现代口语新词", text: "スマホで自撮りした写真を見せて", expected_reading: "すまほでじどりしたしゃしんをみせて", required_spans: &[("自撮", "じど"), ("写真", "しゃしん")] },
    GoldCase { category: "现代口语新词", text: "ガチャに課金しすぎないでね", expected_reading: "がちゃにかきんしすぎないでね", required_spans: &[("課金", "かきん")] },
    GoldCase { category: "现代口语新词", text: "通知音が鳴ったから確認して", expected_reading: "つうちおんがなったからかくにんして", required_spans: &[("通知", "つうち"), ("鳴", "な"), ("確認", "かくにん")] },
    GoldCase { category: "现代口语新词", text: "綺麗な夜景を見に行きたいな", expected_reading: "きれいなやけいをみにいきたいな", required_spans: &[("綺麗", "きれい"), ("夜景", "やけい")] },
    GoldCase { category: "现代口语新词", text: "駅前の居酒屋で飲み会がある", expected_reading: "えきまえのいざかやでのみかいがある", required_spans: &[("居酒屋", "いざかや"), ("飲", "の"), ("会", "かい")] },
    GoldCase { category: "现代口语新词", text: "焼肉の食べ放題に行きたい", expected_reading: "やきにくのたべほうだいにいきたい", required_spans: &[("焼肉", "やきにく"), ("食", "た"), ("放題", "ほうだい")] },
    GoldCase { category: "现代口语新词", text: "休日出勤は本当にお疲れ様", expected_reading: "きゅうじつしゅっきんはほんとうにおつかれさま", required_spans: &[("休日", "きゅうじつ"), ("出勤", "しゅっきん")] },
    GoldCase { category: "现代口语新词", text: "残業代で美味しいものを食べよう", expected_reading: "ざんぎょうだいでおいしいものをたべよう", required_spans: &[("残業", "ざんぎょう"), ("美味", "おい")] },
    GoldCase { category: "现代口语新词", text: "ちょっと息抜きに散歩しよう", expected_reading: "ちょっといきぬきにさんぽしよう", required_spans: &[("息抜", "いきぬ"), ("散歩", "さんぽ")] },
    GoldCase { category: "现代口语新词", text: "寝不足だと集中できないよね", expected_reading: "ねぶそくだとしゅうちゅうできないよね", required_spans: &[("寝不足", "ねぶそく"), ("集中", "しゅうちゅう")] },
    GoldCase { category: "现代口语新词", text: "運動したら筋肉痛になった", expected_reading: "うんどうしたらきんにくつうになった", required_spans: &[("運動", "うんどう"), ("筋肉", "きんにく")] },
    GoldCase { category: "现代口语新词", text: "在宅勤務って楽だけど運動不足になるね", expected_reading: "ざいたくきんむってらくだけどうんどうぶそくになるね", required_spans: &[("在宅", "ざいたく"), ("勤務", "きんむ"), ("運動", "うんどう"), ("不足", "ぶそく")] },
    GoldCase { category: "现代口语新词", text: "推しキャラのグッズを予約した", expected_reading: "おしきゃらのぐっずをよやくした", required_spans: &[("推", "お"), ("予約", "よやく")] },
    GoldCase { category: "现代口语新词", text: "最新バージョンの更新が完了したよ", expected_reading: "さいしんばーじょんのこうしんがかんりょうしたよ", required_spans: &[("最新", "さいしん"), ("更新", "こうしん"), ("完了", "かんりょう")] },

    // ── 5. Tricky everyday idioms & LLM frequent replies (15) ──
    GoldCase { category: "高频惯用句", text: "一生懸命やっててすごいね", expected_reading: "いっしょうけんめいやっててすごいね", required_spans: &[("一生懸命", "いっしょうけんめい")] },
    GoldCase { category: "高频惯用句", text: "気分転換に音楽を聴こう", expected_reading: "きぶんてんかんにおんがくをきこう", required_spans: &[("気分", "きぶん"), ("転換", "てんかん"), ("聴", "き")] },
    GoldCase { category: "高频惯用句", text: "週末が待ち遠しいね", expected_reading: "しゅうまつがまちどおしいね", required_spans: &[("週末", "しゅうまつ"), ("待", "ま"), ("遠", "どお")] },
    GoldCase { category: "高频惯用句", text: "まあ仕方ないから次頑張ろう", expected_reading: "まあしかたないからつぎがんばろう", required_spans: &[("仕方", "しかた"), ("次", "つぎ"), ("頑張", "がんば")] },
    GoldCase { category: "高频惯用句", text: "申し訳ない、勘違いしてたよ", expected_reading: "もうしわけない、かんちがいしてたよ", required_spans: &[("勘違", "かんちが")] },
    GoldCase { category: "高频惯用句", text: "行ってきます、気をつけてね", expected_reading: "いってきます、きをつけてね", required_spans: &[("行", "い"), ("気", "き")] },
    GoldCase { category: "高频惯用句", text: "このお店はすごく人気があるよ", expected_reading: "このおみせはすごくにんきがあるよ", required_spans: &[("店", "みせ"), ("人気", "にんき")] },
    GoldCase { category: "高频惯用句", text: "箱の中に入ってるみたい", expected_reading: "はこのなかにはいってるみたい", required_spans: &[("箱", "はこ"), ("中", "なか"), ("入", "はい")] },
    GoldCase { category: "高频惯用句", text: "そうようには見えないけどね", expected_reading: "そうようにはみえないけどね", required_spans: &[("見", "み")] },
    GoldCase { category: "高频惯用句", text: "時間の無駄にはならないよ", expected_reading: "じかんのむだにはならないよ", required_spans: &[("時間", "じかん"), ("無駄", "むだ")] },
    GoldCase { category: "高频惯用句", text: "言いたいことはちゃんと伝わったよ", expected_reading: "いいたいことはちゃんとつたわったよ", required_spans: &[("言", "い"), ("伝", "つた")] },
    GoldCase { category: "高频惯用句", text: "少しずつ慣れていけば大丈夫", expected_reading: "すこしずつなれていけばだいじょうぶ", required_spans: &[("少", "すこ"), ("慣", "な"), ("大丈夫", "だいじょうぶ")] },
    GoldCase { category: "高频惯用句", text: "何か困ったことがあったら言ってね", expected_reading: "なにかこまったことがあったらいってね", required_spans: &[("何", "なに"), ("困", "こま"), ("言", "い")] },
    GoldCase { category: "高频惯用句", text: "今日覚えた単語を復習しよう", expected_reading: "きょうおぼえたたんごをふくしゅうしよう", required_spans: &[("今日", "きょう"), ("覚", "おぼ"), ("単語", "たんご"), ("復習", "ふくしゅう")] },
    GoldCase { category: "高频惯用句", text: "自然な表現でとても伝わりやすいよ", expected_reading: "しぜんなひょうげんでとてもつたわりやすいよ", required_spans: &[("自然", "しぜん"), ("表現", "ひょうげん"), ("伝", "つた")] },
];

// ── Exact V2.0.0 legacy heuristic aligner (for apples-to-apples baseline) ──
fn legacy_is_kanji(c: char) -> bool {
    let cp = c as u32;
    (0x4E00..=0x9FFF).contains(&cp)
        || (0x3400..=0x4DBF).contains(&cp)
        || (0xF900..=0xFAFF).contains(&cp)
        || c == '々'
        || c == '〆'
}
fn legacy_is_kana(c: char) -> bool {
    let cp = c as u32;
    (0x3041..=0x3096).contains(&cp) || (0x30A1..=0x30F6).contains(&cp) || c == 'ー'
}
fn legacy_find_interior_kana(surf: &[char]) -> Option<(usize, usize)> {
    let mut i = 0;
    while i < surf.len() && legacy_is_kanji(surf[i]) {
        i += 1;
    }
    if i == 0 || i >= surf.len() {
        return None;
    }
    let start = i;
    while i < surf.len() && legacy_is_kana(surf[i]) {
        i += 1;
    }
    if i > start && i < surf.len() && legacy_is_kanji(surf[i]) {
        Some((start, i))
    } else {
        None
    }
}
fn legacy_align_core(surf: &[char], surf_hira: &[char], read: &[char], out: &mut Vec<RubySpan>) {
    if surf.is_empty() {
        return;
    }
    if read.is_empty() {
        out.push(RubySpan { text: surf.iter().collect(), reading: None });
        return;
    }
    if let Some((ks, ke)) = legacy_find_interior_kana(surf) {
        let anchor = &surf_hira[ks..ke];
        let min_r = 1usize;
        let max_r = read.len().saturating_sub(anchor.len() + 1);
        if min_r <= max_r {
            let matches: Vec<usize> = (min_r..=max_r)
                .filter(|&pos| &read[pos..pos + anchor.len()] == anchor)
                .collect();
            if matches.len() == 1 {
                let r_pos = matches[0];
                legacy_align_core(&surf[..ks], &surf_hira[..ks], &read[..r_pos], out);
                out.push(RubySpan { text: surf[ks..ke].iter().collect(), reading: None });
                legacy_align_core(&surf[ke..], &surf_hira[ke..], &read[r_pos + anchor.len()..], out);
                return;
            }
        }
    }
    let text: String = surf.iter().collect();
    let reading: String = read.iter().collect();
    if text.chars().any(legacy_is_kanji) && reading != text {
        out.push(RubySpan { text, reading: Some(reading) });
    } else {
        out.push(RubySpan { text, reading: None });
    }
}
fn legacy_furigana(tok: &LinderaTokenizer, text: &str) -> Vec<RubySpan> {
    let tokens = tok.tokenize(text).unwrap();
    let mut out = Vec::new();
    for t in &tokens {
        if !t.surface.chars().any(legacy_is_kanji) || t.reading_kana.is_empty() || t.reading_kana == t.surface {
            out.push(RubySpan { text: t.surface.clone(), reading: None });
            continue;
        }
        let sc: Vec<char> = t.surface.chars().collect();
        let sh: Vec<char> = katakana_to_hiragana(&t.surface).chars().collect();
        let rc: Vec<char> = katakana_to_hiragana(&t.reading_kana).chars().collect();
        let (mut s0, mut r0) = (0, 0);
        while s0 < sc.len() && r0 < rc.len() && legacy_is_kana(sc[s0]) && sh[s0] == rc[r0] {
            s0 += 1;
            r0 += 1;
        }
        let (mut s1, mut r1) = (sc.len(), rc.len());
        while s1 > s0 && r1 > r0 && legacy_is_kana(sc[s1 - 1]) && sh[s1 - 1] == rc[r1 - 1] {
            s1 -= 1;
            r1 -= 1;
        }
        if s0 > 0 {
            out.push(RubySpan { text: sc[..s0].iter().collect(), reading: None });
        }
        if s0 < s1 {
            legacy_align_core(&sc[s0..s1], &sh[s0..s1], &rc[r0..r1], &mut out);
        }
        if s1 < sc.len() {
            out.push(RubySpan { text: sc[s1..].iter().collect(), reading: None });
        }
    }
    out
}

fn spans_to_reading(spans: &[RubySpan]) -> String {
    let mut out = String::new();
    for s in spans {
        if let Some(ref r) = s.reading {
            out.push_str(&katakana_to_hiragana(r));
        } else {
            out.push_str(&katakana_to_hiragana(&s.text));
        }
    }
    out
}

fn spans_match_required(spans: &[RubySpan], reqs: &[(&str, &str)]) -> bool {
    reqs.iter().all(|(surf, read)| {
        // Exact single span match OR contiguous concatenation of ruby-annotated spans matching surface & reading.
        if spans.iter().any(|s| s.text == *surf && s.reading.as_deref() == Some(*read)) {
            return true;
        }
        for i in 0..spans.len() {
            let mut acc_t = String::new();
            let mut acc_r = String::new();
            let mut any_ruby = false;
            for span in &spans[i..] {
                acc_t.push_str(&span.text);
                if let Some(ref r) = span.reading {
                    acc_r.push_str(&katakana_to_hiragana(r));
                    any_ruby = true;
                } else {
                    acc_r.push_str(&katakana_to_hiragana(&span.text));
                }
                if acc_t == *surf {
                    return any_ruby && acc_r == *read;
                }
                if acc_t.len() > surf.len() {
                    break;
                }
            }
        }
        false
    })
}

#[cfg(windows)]
fn rss_mb() -> f64 {
    #[repr(C)]
    #[derive(Default)]
    struct ProcessMemoryCounters {
        cb: u32,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
        quota_peak_paged_pool_usage: usize,
        quota_paged_pool_usage: usize,
        quota_peak_non_paged_pool_usage: usize,
        quota_non_paged_pool_usage: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut core::ffi::c_void;
        fn K32GetProcessMemoryInfo(
            process: *mut core::ffi::c_void,
            counters: *mut ProcessMemoryCounters,
            cb: u32,
        ) -> i32;
    }
    let mut c = ProcessMemoryCounters {
        cb: std::mem::size_of::<ProcessMemoryCounters>() as u32,
        ..Default::default()
    };
    let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) };
    if ok != 0 {
        c.working_set_size as f64 / (1024.0 * 1024.0)
    } else {
        0.0
    }
}
#[cfg(not(windows))]
fn rss_mb() -> f64 {
    0.0
}

struct GroupResult {
    name: &'static str,
    load_ms: f64,
    rss_delta_mb: f64,
    reading_ok: usize,
    align_ok: usize,
    violations: usize,
    mean_us: f64,
    p95_us: f64,
    misses: Vec<String>,
}

fn eval_group(
    name: &'static str,
    load_ms: f64,
    rss_delta_mb: f64,
    f: impl Fn(&str) -> Vec<RubySpan>,
) -> GroupResult {
    let mut reading_ok = 0;
    let mut align_ok = 0;
    let mut violations = 0;
    let mut misses = Vec::new();

    for case in GOLD_CASES {
        let spans = f(case.text);
        if !check_ruby_invariants(case.text, &spans) {
            violations += 1;
        }
        let got_reading = spans_to_reading(&spans);
        let r_ok = got_reading == case.expected_reading;
        let a_ok = spans_match_required(&spans, case.required_spans);
        if r_ok {
            reading_ok += 1;
        }
        if a_ok {
            align_ok += 1;
        }
        if !r_ok || !a_ok {
            misses.push(format!(
                "[{}] {} | r_ok={} a_ok={} | got={} (exp={})",
                case.category, case.text, r_ok, a_ok, got_reading, case.expected_reading
            ));
        }
    }

    // Warmup
    for case in GOLD_CASES {
        let _ = f(case.text);
    }
    // Timing: 10 full passes (1,050 calls)
    let mut times_us = Vec::with_capacity(GOLD_CASES.len() * 10);
    for _ in 0..10 {
        for case in GOLD_CASES {
            let t0 = Instant::now();
            let _ = std::hint::black_box(f(case.text));
            times_us.push(t0.elapsed().as_secs_f64() * 1_000_000.0);
        }
    }
    times_us.sort_by(|a, b| a.total_cmp(b));
    let mean_us = times_us.iter().sum::<f64>() / times_us.len() as f64;
    let p95_us = times_us[(times_us.len() * 95) / 100];

    GroupResult {
        name,
        load_ms,
        rss_delta_mb,
        reading_ok,
        align_ok,
        violations,
        mean_us,
        p95_us,
        misses,
    }
}

fn main() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let ipadic_dir = root.join(".dev-runtime/lindera-ipadic");
    let sudachi_dir = root.join(".dev-runtime/sudachi/20261015");

    let rss0 = rss_mb();
    let t0 = Instant::now();
    let ipadic = LinderaTokenizer::from_dir(&ipadic_dir).expect("load IPADIC");
    let ipadic_load_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let ipadic_rss = (rss_mb() - rss0).max(0.0);

    let g1 = eval_group("IPADIC + 旧算法", ipadic_load_ms, ipadic_rss, |s| {
        legacy_furigana(&ipadic, s)
    });
    let g2 = eval_group("IPADIC + 新算法", ipadic_load_ms, ipadic_rss, |s| {
        ipadic.furigana(s).unwrap()
    });

    let rss1 = rss_mb();
    let t1 = Instant::now();
    let sudachi_a = SudachiTokenizer::from_dir(&sudachi_dir, SudachiSplitMode::A).expect("load Sudachi A");
    let sudachi_a_load_ms = t1.elapsed().as_secs_f64() * 1000.0;
    let sudachi_a_rss = (rss_mb() - rss1).max(0.0);
    let g3 = eval_group("Sudachi Core Mode A + 新算法", sudachi_a_load_ms, sudachi_a_rss, |s| {
        sudachi_a.furigana(s).unwrap()
    });

    let rss2 = rss_mb();
    let t2 = Instant::now();
    let sudachi_b = SudachiTokenizer::from_dir(&sudachi_dir, SudachiSplitMode::B).expect("load Sudachi B");
    let sudachi_b_load_ms = t2.elapsed().as_secs_f64() * 1000.0;
    let sudachi_b_rss = (rss_mb() - rss2).max(0.0);
    let g4 = eval_group("Sudachi Core Mode B + 新算法", sudachi_b_load_ms, sudachi_b_rss, |s| {
        sudachi_b.furigana(s).unwrap()
    });

    let n = GOLD_CASES.len();
    println!("TOTAL_CASES={n}");
    println!("| 评测组 | 样本数 | 整句读音准确率 | 汉字对齐准确率 | 不变量违规 | 平均耗时 (μs) | P95 (μs) | 冷加载 (ms) | RSS 增量 (MB) |");
    println!("|---|---:|---:|---:|---:|---:|---:|---:|---:|");
    for g in [&g1, &g2, &g3, &g4] {
        println!(
            "| {} | {} | {}/{} ({:.1}%) | {}/{} ({:.1}%) | {} | {:.1} | {:.1} | {:.1} | {:.1} |",
            g.name,
            n,
            g.reading_ok,
            n,
            g.reading_ok as f64 * 100.0 / n as f64,
            g.align_ok,
            n,
            g.align_ok as f64 * 100.0 / n as f64,
            g.violations,
            g.mean_us,
            g.p95_us,
            g.load_ms,
            g.rss_delta_mb
        );
    }
    for g in [&g1, &g2, &g3, &g4] {
        println!("\n=== MISSES: {} ({}) ===", g.name, g.misses.len());
        for m in g.misses.iter().take(20) {
            println!("  {m}");
        }
    }
}
