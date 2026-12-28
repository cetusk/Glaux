//! ジャンルごとの「耳」: 潰し具合・帯域のバランス・気にする所の目安(critique_mix・check_distortion が使う)。
//!
//! 同じ数字でも、ジャンルで良し悪しが変わる。ダブステップ・インダストリアル・メタルの歪んだ低いクレストは狙いで、
//! ジャズ・クラシックでは事故。値はよく聴かれる曲の傾向から取った経験則で、規格ではない。
//! ジャンルを言われなければ、曲の計画(genre・雰囲気の言葉)から推し量る([`infer`])。分からなければ None を返し、
//! 呼ぶ側は従来の、ジャンルによらない基準を使う。

use serde::Serialize;

/// 1 つのジャンルの目安
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct GenreProfile {
    pub name: &'static str,
    pub label: &'static str,
    /// 呼び名(小文字。空白と - は _ とみなす)
    #[serde(skip)]
    pub aliases: &'static [&'static str],
    /// PLR(True Peak − 統合ラウドネス)・PSR(いちばん詰まった 3 秒)の下限と、クレスト(ピーク − RMS)の範囲(dB)
    pub plr_min_db: f64,
    pub psr_min_db: f64,
    pub crest_db: (f64, f64),
    /// 打楽器のトラックのクレストの下限(dB)
    pub drum_crest_min_db: f64,
    /// 帯域の割合の範囲(250Hz 未満 / 250Hz〜4kHz / 4kHz より上)
    pub low: (f64, f64),
    pub mid: (f64, f64),
    pub high: (f64, f64),
    /// 耳に痛いとみなす帯域(Hz)と、全体の傾きからの出っ張りの上限(dB)
    pub harsh_hz: (u32, u32),
    pub harsh_max_db: f64,
    /// 歪み・潰しが音の一部(低いクレストを責めず、代わりに張り付き・刺さりを厳しく見る)
    pub heavy: bool,
    /// 低域を厚くする(左右の位相・サブの割れを確かめる)
    pub thick_low: bool,
}

/// 多くのジャンルに共通の値(個々のジャンルは違う所だけを書く)
const BASE: GenreProfile = GenreProfile {
    name: "",
    label: "",
    aliases: &[],
    plr_min_db: 8.0,
    psr_min_db: 6.0,
    crest_db: (7.0, 18.0),
    drum_crest_min_db: 9.0,
    low: (0.25, 0.52),
    mid: (0.35, 0.72),
    high: (0.01, 0.25),
    harsh_hz: (2000, 5000),
    harsh_max_db: 4.0,
    heavy: false,
    thick_low: false,
};

/// 歪みと音圧が主役のジャンルに共通の値
const HEAVY: GenreProfile = GenreProfile {
    plr_min_db: 4.5,
    psr_min_db: 3.5,
    crest_db: (4.0, 12.0),
    drum_crest_min_db: 5.0,
    harsh_hz: (3000, 5000),
    harsh_max_db: 3.0,
    heavy: true,
    ..BASE
};

/// 自然なダイナミクスを残すジャンルに共通の値
const NATURAL: GenreProfile = GenreProfile {
    plr_min_db: 12.0,
    psr_min_db: 9.0,
    crest_db: (11.0, 28.0),
    drum_crest_min_db: 12.0,
    low: (0.15, 0.46),
    mid: (0.4, 0.84),
    high: (0.0, 0.2),
    ..BASE
};

/// 目安の一覧
pub const PROFILES: &[GenreProfile] = &[
    GenreProfile {
        name: "pop",
        label: "ポップス・ロック",
        aliases: &[
            "pop",
            "jpop",
            "j_pop",
            "synthpop",
            "kpop",
            "k_pop",
            "city_pop",
            "rock",
            "funk",
            "disco",
            "ポップ",
            "ポップス",
            "ロック",
            "ファンク",
        ],
        ..BASE
    },
    GenreProfile {
        name: "edm",
        label: "EDM・ハウス・テクノ",
        aliases: &[
            "edm",
            "house",
            "techno",
            "trance",
            "dnb",
            "drum_and_bass",
            "future_bass",
            "electro",
            "ハウス",
            "テクノ",
            "トランス",
            "ドラムンベース",
            "フューチャーベース",
        ],
        plr_min_db: 7.0,
        psr_min_db: 5.0,
        crest_db: (6.0, 15.0),
        low: (0.35, 0.62),
        mid: (0.25, 0.6),
        ..BASE
    },
    GenreProfile {
        name: "dubstep",
        label: "ダブステップ",
        aliases: &[
            "dubstep",
            "riddim",
            "brostep",
            "tearout",
            "neuro",
            "neurofunk",
            "ダブステップ",
            "リディム",
        ],
        low: (0.35, 0.68),
        mid: (0.22, 0.6),
        thick_low: true,
        ..HEAVY
    },
    GenreProfile {
        name: "trap",
        label: "トラップ・ヒップホップ",
        aliases: &[
            "trap",
            "hiphop",
            "hip_hop",
            "rnb",
            "r&b",
            "drill",
            "トラップ",
            "ヒップホップ",
        ],
        plr_min_db: 7.0,
        psr_min_db: 5.0,
        crest_db: (6.0, 15.0),
        low: (0.4, 0.66),
        mid: (0.22, 0.55),
        thick_low: true,
        ..BASE
    },
    GenreProfile {
        name: "industrial",
        label: "インダストリアル",
        aliases: &[
            "industrial",
            "ebm",
            "hardstyle",
            "gabber",
            "hardcore",
            "インダストリアル",
            "ハードコア",
        ],
        low: (0.3, 0.65),
        mid: (0.25, 0.65),
        thick_low: true,
        ..HEAVY
    },
    GenreProfile {
        name: "metal",
        label: "メタル・パンク",
        aliases: &["metal", "djent", "metalcore", "punk", "メタル", "パンク"],
        low: (0.22, 0.5),
        ..HEAVY
    },
    GenreProfile {
        name: "lofi",
        label: "ローファイ",
        aliases: &["lofi", "lo_fi", "chill", "chillhop", "ローファイ", "チル"],
        plr_min_db: 9.0,
        psr_min_db: 7.0,
        crest_db: (8.0, 20.0),
        low: (0.3, 0.56),
        mid: (0.35, 0.7),
        // 高域が無いのは持ち味
        high: (0.0, 0.15),
        ..BASE
    },
    GenreProfile {
        name: "jazz",
        label: "ジャズ・アコースティック",
        aliases: &[
            "jazz",
            "acoustic",
            "folk",
            "bossa_nova",
            "swing",
            "ジャズ",
            "アコースティック",
            "フォーク",
            "ボサノバ",
        ],
        ..NATURAL
    },
    GenreProfile {
        name: "ambient",
        label: "アンビエント・劇伴",
        aliases: &[
            "ambient",
            "cinematic",
            "drone",
            "new_age",
            "game",
            "アンビエント",
            "劇伴",
        ],
        // 持続音が主なので、ピークの立たない音もある
        crest_db: (8.0, 28.0),
        low: (0.12, 0.5),
        ..NATURAL
    },
    GenreProfile {
        name: "classical",
        label: "クラシック",
        aliases: &["classical", "orchestral", "クラシック", "オーケストラ"],
        ..NATURAL
    },
];

fn normalize(s: &str) -> String {
    s.trim().to_lowercase().replace([' ', '-'], "_")
}

/// ジャンルの名前(大文字小文字・空白・ハイフンは問わない)→ 目安。知らない名前は None
pub fn profile(name: &str) -> Option<&'static GenreProfile> {
    let g = normalize(name);
    PROFILES.iter().find(|p| p.aliases.contains(&g.as_str()))
}

/// 使える名前の並び(エラーの案内用)
pub fn names() -> Vec<&'static str> {
    PROFILES
        .iter()
        .flat_map(|p| p.aliases)
        .copied()
        .filter(|a| a.is_ascii())
        .collect()
}

/// 自由な言葉("140 のリディム寄りダブステップ"、"dark ambient techno")の中からジャンルを探す。
/// いくつか入っていれば、後ろの言葉を採る(前は飾りで、後ろが主なことが多い)
fn find_in(text: &str) -> Option<&'static GenreProfile> {
    let t = normalize(text);
    let word = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric());
    let mut best: Option<((usize, usize), &'static GenreProfile)> = None;
    for p in PROFILES {
        for a in p.aliases {
            for (at, _) in t.match_indices(a) {
                let end = at + a.len();
                // 英字の名前は、ほかの単語の一部("warehouse" の house)には当てない
                let part = a.is_ascii()
                    && (word(t[..at].chars().next_back()) || word(t[end..].chars().next()));
                let key = (end, a.len());
                if !part && best.is_none_or(|(b, _)| key > b) {
                    best = Some((key, p));
                }
            }
        }
    }
    best.map(|(_, p)| p)
}

/// 目安をどこから決めたか
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GenreSource {
    /// 呼ぶ側が指定した
    Argument,
    /// 曲の計画のジャンル
    Plan,
    /// 曲の計画の雰囲気の言葉
    Mood,
}

/// 曲の計画のジャンル(自由な言葉)と雰囲気の言葉から推し量る。手がかりが無ければ None
pub fn infer(genre: Option<&str>, mood: &[String]) -> Option<(&'static GenreProfile, GenreSource)> {
    if let Some(p) = genre.and_then(find_in) {
        return Some((p, GenreSource::Plan));
    }
    mood.iter()
        .find_map(|m| find_in(m))
        .map(|p| (p, GenreSource::Mood))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_forgiving_and_unique() {
        let plr = |n: &str| profile(n).map(|p| (p.name, p.plr_min_db));
        assert_eq!(plr("House"), Some(("edm", 7.0)));
        assert_eq!(plr("J-POP"), Some(("pop", 8.0)));
        assert_eq!(plr(" drum and bass "), Some(("edm", 7.0)));
        assert_eq!(plr("lo-fi"), Some(("lofi", 9.0)));
        assert_eq!(plr("リディム"), Some(("dubstep", 4.5)));
        assert!(profile("polka").is_none() && profile("").is_none());
        // 同じ呼び名が 2 つのジャンルに入っていない・名前そのものでも引ける
        let all: Vec<&str> = PROFILES
            .iter()
            .flat_map(|p| p.aliases.iter().copied())
            .collect();
        for a in &all {
            assert_eq!(all.iter().filter(|b| *b == a).count(), 1, "{a}");
            assert_eq!(normalize(a), *a, "そろえた形で書く");
        }
        for p in PROFILES {
            assert_eq!(profile(p.name).map(|q| q.name), Some(p.name));
            assert!(p.crest_db.0 < p.crest_db.1 && !p.label.is_empty());
            for (lo, hi) in [p.low, p.mid, p.high] {
                assert!(lo < hi && lo >= 0.0 && hi <= 1.0, "{}", p.name);
            }
            // 3 つの割合の合計が 1 になれる範囲
            assert!(p.low.0 + p.mid.0 + p.high.0 < 1.0 && p.low.1 + p.mid.1 + p.high.1 > 1.0);
        }
    }

    #[test]
    fn heavy_genres_accept_low_crest_and_natural_ones_do_not() {
        for n in ["dubstep", "industrial", "metal"] {
            let p = profile(n).unwrap();
            assert!(p.heavy && p.crest_db.0 <= 4.0 && p.plr_min_db < 6.0, "{n}");
            assert_eq!(p.harsh_hz, (3000, 5000));
        }
        for n in ["jazz", "classical", "ambient"] {
            assert!(profile(n).unwrap().plr_min_db >= 12.0, "{n}");
        }
        for n in ["dubstep", "trap", "industrial"] {
            let p = profile(n).unwrap();
            assert!(p.thick_low && p.low.1 >= 0.65, "{n}");
        }
    }

    #[test]
    fn genre_is_inferred_from_the_plan_words() {
        let of = |g: Option<&str>, m: &[&str]| {
            let m: Vec<String> = m.iter().map(|s| (*s).to_owned()).collect();
            infer(g, &m).map(|(p, s)| (p.name, s))
        };
        use GenreSource::{Mood, Plan};
        assert_eq!(
            of(Some("140 のリディム寄りダブステップ"), &[]),
            Some(("dubstep", Plan))
        );
        // 後ろの言葉が主
        assert_eq!(of(Some("dark ambient techno"), &[]), Some(("edm", Plan)));
        assert_eq!(of(Some("jazz hip-hop"), &[]), Some(("trap", Plan)));
        assert_eq!(of(Some("Future Bass"), &["chill"]), Some(("edm", Plan)));
        // ジャンルに手がかりが無ければ雰囲気の言葉
        assert_eq!(of(Some("歌もの"), &["暗い", "chill"]), Some(("lofi", Mood)));
        // ほかの単語の一部には当てない
        assert_eq!(of(Some("warehouse popular"), &["strapped"]), None);
        assert_eq!(of(None, &[]), None);
    }
}
