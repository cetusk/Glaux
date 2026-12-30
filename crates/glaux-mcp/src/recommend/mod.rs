//! どんな音が欲しいかの言葉から、この環境にある素材の中で合うものを選ぶ(MCP の recommend_sound)。
//!
//! - [`words`][]: 頼みの文も素材の名前も、同じ表で「役割・生か電子か・質感」に読む
//! - [`inventory`][]: 素材の一覧(内蔵・Glaux のプリセット・SoundFont・SFZ・CLAP / VST3)と、その特徴
//! - [`chain`][]: 音色に合わせるエフェクトのつながり(外部のものがあれば使い、無ければ内蔵)
//! - [`build`][]: 選んだ候補を曲に組み立てる編集を作る(鳴らして確かめる)
//!
//! どの素材も同じ式([`score`])で採点する。種類ごとの優先は決めず、「生のピアノ」なら SoundFont が、
//! 「ワブルベース」ならプラグインや Glaux のプリセットが、特徴の近さで上に来る。

pub mod build;
pub mod chain;
pub mod inventory;
pub mod words;

use crate::presets::Preset;
use chain::Slot;
use glaux_core::i18n::t;
use glaux_core::tr;
use glaux_engine::genre::GenreProfile;
use glaux_engine::perceptual::Axis;
use inventory::{plain, Inventory, Profile, BASES};
use serde_json::{json, Value};
use std::sync::Arc;
use words::{read, Nature, Role, Tag};

/// 頼みを読み取ったもの
#[derive(Clone, Debug)]
pub struct Intent {
    pub text: String,
    pub role: Option<Role>,
    /// 音源は選ばず、エフェクトのつながりだけを頼まれている
    pub fx_only: bool,
    pub nature: Nature,
    /// 頼まれた特徴
    pub tags: Vec<Tag>,
    /// ジャンルや target_feel から足した、弱い手がかり
    pub hints: Vec<Tag>,
    /// 「〜なし」
    pub avoid: Vec<Tag>,
    pub genre: Option<&'static GenreProfile>,
    /// 読み取った言葉
    pub matched: Vec<String>,
    /// 表に無い言葉とジャンルの名前。素材の名前に同じ言葉があれば、わずかに上げる(「jazz drum kit」と「Jazz」)
    pub words: Vec<String>,
}

/// 頼みの文を読む。`role` は指定された役割、`feel` は聞こえ方の軸(-1〜1)
pub fn read_intent(
    text: &str,
    role: Option<Role>,
    genre: Option<&'static GenreProfile>,
    feel: &[(Axis, f32)],
) -> Intent {
    let r = read(text);
    let mut fx_only = role == Some(Role::Fx)
        || r.fx_strong
        || (role.is_none() && r.roles.is_empty() && r.fx_weak);
    // 日本語も英語も、後ろの言葉が主(「ピアノのパッド」「piano pad」)
    let named = r.roles.iter().rev().find(|x| **x != Role::Fx).copied();
    let lower = text.to_lowercase();
    let tune = ["メロディ", "主旋律", "ソロ", "melody", "solo"]
        .iter()
        .any(|w| lower.contains(w));
    let role = match role {
        Some(Role::Fx) | None => named
            .or_else(|| (!fx_only).then(|| implied_role(&r.tags)).flatten())
            .or((tune && !fx_only).then_some(Role::Lead)),
        given => given,
    };
    if role == Some(Role::Fx) {
        fx_only = true;
    }
    let mut hints: Vec<Tag> = genre.map(genre_tags).unwrap_or_default().to_vec();
    for (axis, d) in feel {
        if d.abs() >= 0.25 {
            hints.extend(feel_tag(*axis, *d > 0.0));
        }
    }
    hints.retain(|t| !r.tags.contains(t) && !r.avoid.contains(t));
    let nature = nature_of(&r, role, genre);
    let known: Vec<String> = r
        .matched
        .iter()
        .flat_map(|m| m.split(' ').map(str::to_owned))
        .collect();
    let mut words: Vec<String> = words::normalize(text)
        .split(' ')
        .filter(|w| w.len() >= 4 && w.bytes().all(|b| b.is_ascii_alphabetic()))
        .filter(|w| !known.iter().any(|k| k == w))
        .map(str::to_owned)
        .collect();
    words.extend(genre.map(|g| g.name.to_owned()));
    Intent {
        text: text.trim().to_owned(),
        role,
        fx_only,
        nature,
        tags: r.tags,
        hints,
        avoid: r.avoid,
        genre,
        matched: r.matched,
        words,
    }
}

/// 頼みの文に書いてあるジャンル。「アコースティックピアノ」や「metal hit」のように、素材を言っている言葉は
/// ジャンルとは読まない
pub fn genre_in(text: &str) -> Option<&'static GenreProfile> {
    let mut t = text.to_lowercase();
    for w in ["アコースティック", "acoustic"] {
        t = t.replace(w, " ");
    }
    if matches!(
        read(text).roles.last(),
        Some(Role::Percussion | Role::Sfx | Role::Drums)
    ) {
        t = t.replace("metal", " ");
    }
    glaux_engine::genre::infer(Some(&t), &[]).map(|g| g.0)
}

/// 役割の言葉が無いとき、特徴から分かる役割
fn implied_role(tags: &[Tag]) -> Option<Role> {
    use Tag::*;
    tags.iter().find_map(|t| match t {
        Wobble | Growl | Reese | Acid | Sub => Some(Role::Bass),
        Supersaw | Chip | HardSync => Some(Role::Lead),
        Cinematic | Freeze | Granular | Vowel | Gated | Pumping => Some(Role::Pad),
        Metallic | Industrial => Some(Role::Percussion),
        Shoegaze | PalmMute | Wah => Some(Role::Guitar),
        Lofi => Some(Role::Keys),
        _ => None,
    })
}

fn nature_of(r: &words::Reading, role: Option<Role>, genre: Option<&GenreProfile>) -> Nature {
    use Tag::*;
    match (r.acoustic, r.electronic) {
        (true, false) => return Nature::Acoustic,
        (false, true) => return Nature::Electronic,
        (true, true) => return Nature::Hybrid,
        _ => {}
    }
    let g = genre.map_or("", |g| g.name);
    let club = ["edm", "dubstep", "trap", "industrial"].contains(&g);
    let band = ["jazz", "classical", "metal", "pop"].contains(&g);
    if r.tags.iter().any(|t| matches!(t, EPiano | Organ | Bell)) {
        return Nature::Hybrid;
    }
    match role {
        Some(Role::Guitar | Role::Strings | Role::Brass | Role::Woodwind | Role::Choir) => {
            Nature::Acoustic
        }
        Some(Role::Bass | Role::Drums | Role::Percussion | Role::Keys) if club => {
            Nature::Electronic
        }
        Some(Role::Bass | Role::Drums | Role::Percussion | Role::Keys) if band => Nature::Acoustic,
        Some(Role::Drums | Role::Percussion | Role::Keys) => Nature::Hybrid,
        _ => Nature::Electronic,
    }
}

/// ジャンルに合う特徴
fn genre_tags(g: &GenreProfile) -> &'static [Tag] {
    use Tag::*;
    match g.name {
        "dubstep" => &[Wobble, Growl, Heavy, Distorted],
        "edm" => &[Supersaw, Bright, Wide, Punchy],
        "trap" => &[Sub, Kit808, Dark],
        "industrial" => &[Industrial, Metallic, Distorted],
        "metal" => &[Distorted, Heavy, PalmMute],
        "lofi" => &[Lofi, Warm, Vintage],
        "ambient" => &[Wet, Soft, Evolving, Granular],
        "jazz" => &[Warm, Clean, UprightBass],
        "classical" => &[Ensemble, Warm],
        "pop" => &[Clean, Bright],
        _ => &[],
    }
}

/// 聞こえ方の軸を、素材を探す言葉にする
fn feel_tag(axis: Axis, up: bool) -> Option<Tag> {
    Some(match (axis.key(), up) {
        ("brightness" | "air" | "presence", true) => Tag::Bright,
        ("brightness", false) => Tag::Dark,
        ("body", true) => Tag::Warm,
        ("grit", true) => Tag::Distorted,
        ("grit", false) => Tag::Clean,
        ("metallic", true) => Tag::Metallic,
        ("noise", true) => Tag::Noisy,
        ("attack" | "punch", true) => Tag::Punchy,
        ("attack", false) => Tag::Soft,
        ("motion", true) => Tag::Evolving,
        ("width", true) => Tag::Wide,
        ("space", true) => Tag::Wet,
        ("space", false) => Tag::Dry,
        _ => return None,
    })
}

// ---- 採点 ----

/// 素材の出どころ
#[derive(Clone, Debug)]
pub enum Source {
    /// 内蔵の音源の土台([`BASES`] の番号)
    Base(usize),
    Preset(Arc<Preset>),
    Sf2 {
        soundfont: String,
        bank: u16,
        preset: u16,
    },
    Sfz(String),
    Plugin {
        id: String,
        name: String,
        /// (ID, 名前)
        preset: Option<(String, String)>,
    },
    /// 音源はそのままで、エフェクトだけ
    Effects,
    /// 保存してあるエフェクト
    FxPreset(Arc<crate::fx_presets::FxPreset>),
}

/// 候補 1 つ
#[derive(Clone, Debug)]
pub struct Candidate {
    pub title: String,
    /// 音色の名前だけ(画面の見出し)と、どこのものか(プラグイン・SoundFont の名前など)
    pub name: String,
    pub origin: String,
    pub source: Source,
    /// 0〜100
    pub score: f64,
    pub why: Vec<String>,
    pub chain: Vec<Slot>,
    /// 外部のエフェクトが鳴らなかったときの、内蔵だけのつながり
    pub builtin_chain: Vec<Slot>,
    /// 足りない素材と、代わりにしたもの
    pub missing: Vec<String>,
    /// 音源がもう持っているエフェクトの名前
    pub own_effects: Vec<String>,
}

impl Source {
    pub fn kind(&self) -> &'static str {
        match self {
            Source::Base(_) => "builtin",
            Source::Preset(_) => "glaux_preset",
            Source::Sf2 { .. } => "soundfont",
            Source::Sfz(_) => "sfz",
            Source::Plugin { .. } => "plugin",
            Source::Effects => "effects",
            Source::FxPreset(_) => "effect_preset",
        }
    }

    /// 同じ出どころばかり並べないためのまとまり
    fn origin(&self) -> String {
        match self {
            Source::Sf2 { soundfont, .. } => soundfont.clone(),
            Source::Plugin { id, .. } => id.clone(),
            other => other.kind().to_owned(),
        }
    }

    /// 同じ点のときの順。SoundFont は番号の若い、代表の音から
    fn number(&self) -> u16 {
        match self {
            Source::Sf2 { preset, .. } => *preset,
            _ => 0,
        }
    }

    /// 鍵盤ごとに違う打楽器が並んだ、ドラム一式か
    fn is_kit(&self) -> bool {
        match self {
            Source::Base(i) => BASES[*i].instrument == "drum",
            Source::Preset(p) => p.device.source.is_drum_kit(),
            Source::Sf2 { bank, .. } => *bank >= 120,
            Source::Plugin {
                preset: Some((_, name)),
                ..
            } => read(name).roles == [Role::Drums] && words::normalize(name).contains("kit"),
            _ => true,
        }
    }

    /// 音の良さの目安(0〜1)と、後からどれだけ細かく触れるか(0〜1)
    fn quality(&self, nature: Nature) -> (f64, f64) {
        match self {
            Source::Base(_) => (0.55, 1.0),
            Source::Preset(_) => (0.85, 1.0),
            Source::Sf2 { .. } if nature == Nature::Electronic => (0.3, 0.4),
            Source::Sf2 { .. } => (0.4, 0.4),
            Source::Sfz(_) => (0.95, 0.5),
            Source::Plugin { preset: None, .. } if nature == Nature::Acoustic => (1.0, 0.7),
            Source::Plugin { preset: None, .. } => (0.25, 0.75),
            Source::Plugin { .. } => (0.9, 0.75),
            _ => (0.5, 0.5),
        }
    }
}

fn role_fit(want: Option<Role>, have: &[Role]) -> f64 {
    use Role::*;
    let Some(want) = want else { return 0.5 };
    if have.is_empty() {
        return 0.2;
    }
    if have[0] == want {
        return 1.0;
    }
    if have.contains(&want) {
        return 0.75;
    }
    let near: &[(Role, Role, f64)] = &[
        (Drums, Percussion, 0.45),
        (Pluck, Keys, 0.35),
        (Pluck, Lead, 0.3),
        (Pluck, Guitar, 0.3),
        (Strings, Pad, 0.35),
        (Choir, Pad, 0.35),
        (Brass, Lead, 0.25),
        (Woodwind, Lead, 0.25),
        (Percussion, Sfx, 0.35),
        (Pad, Sfx, 0.25),
    ];
    near.iter()
        .find(|(a, b, _)| (*a == want && *b == have[0]) || (*b == want && *a == have[0]))
        .map_or(0.0, |x| x.2)
}

/// 頼まれた特徴 `want` に、別の特徴 `have` がどれだけ近いか
fn near_tag(want: Tag, have: Tag) -> f64 {
    use Tag::*;
    const NEAR: &[(Tag, Tag, f64)] = &[
        (Wobble, Growl, 0.5),
        (Growl, Reese, 0.4),
        (Growl, Vowel, 0.4),
        (Growl, Distorted, 0.3),
        (Heavy, Distorted, 0.6),
        (Heavy, Growl, 0.5),
        (Heavy, Sub, 0.4),
        (Heavy, Dark, 0.3),
        (Sharp, Bright, 0.5),
        (Sharp, Distorted, 0.5),
        (Sharp, HardSync, 0.5),
        (Sharp, Digital, 0.3),
        (Supersaw, Wide, 0.3),
        (Cinematic, Wet, 0.5),
        (Cinematic, Ambience, 0.3),
        (Cinematic, Evolving, 0.4),
        (Cinematic, Granular, 0.3),
        (Wide, Wet, 0.3),
        (Wide, Ensemble, 0.3),
        (Metallic, Industrial, 0.6),
        (Metallic, Bell, 0.4),
        (Metallic, Fm, 0.3),
        (Industrial, Distorted, 0.4),
        (Industrial, Noisy, 0.3),
        (Lofi, Vintage, 0.5),
        (Lofi, Warm, 0.3),
        (Warm, Analog, 0.5),
        (Warm, Soft, 0.4),
        (Warm, Vintage, 0.3),
        (Glassy, Bright, 0.4),
        (Glassy, Bell, 0.4),
        (Chip, Digital, 0.4),
        (Crush, Chip, 0.5),
        (Freeze, Granular, 0.4),
        (Evolving, Wobble, 0.3),
        (Shoegaze, Distorted, 0.3),
        (Ensemble, Violin, 0.4),
        (Ensemble, Cello, 0.4),
        (Bell, Mallet, 0.4),
        (BrassSection, Trumpet, 0.4),
        (BrassSection, Horn, 0.4),
        (BrassSection, Trombone, 0.4),
        (Piano, EPiano, 0.2),
        (ElGuitar, AcGuitar, 0.2),
        (ElBass, UprightBass, 0.4),
        (Punchy, Sharp, 0.3),
    ];
    if want == have {
        return 1.0;
    }
    NEAR.iter()
        .find(|(a, b, _)| (*a == want && *b == have) || (*b == want && *a == have))
        .map_or(0.0, |x| x.2)
}

/// 両立しない特徴
fn opposed(a: Tag, b: Tag) -> bool {
    use Tag::*;
    const PAIRS: &[(Tag, Tag)] = &[
        (Clean, Distorted),
        (Bright, Dark),
        (Soft, Sharp),
        (Soft, Heavy),
        (Dry, Wet),
        (Clean, Lofi),
        (Warm, Glassy),
        (Warm, Metallic),
        (Clean, PalmMute),
    ];
    PAIRS
        .iter()
        .any(|&(x, y)| (a, b) == (x, y) || (b, a) == (x, y))
}

/// 点と、その内訳
struct Score {
    total: f64,
    /// 合った特徴
    hit: Vec<Tag>,
}

/// 素材の特徴 `p` が、頼みにどれだけ合うか。役割が合わない素材は None
fn score(intent: &Intent, p: &Profile, source: &Source, title: &str) -> Option<Score> {
    let role = role_fit(intent.role, &p.roles);
    if role <= 0.0 {
        return None;
    }
    // 録った楽器のファイルや専用の生音源は、名前に「暖かい」などと書かないことが多い。形容は半分合うとみなす
    let unsaid = match source {
        Source::Sfz(_) => 0.5,
        Source::Plugin { preset: None, .. } if p.nature == Nature::Acoustic => 0.5,
        _ => 0.0,
    };
    let closeness = |t: Tag| {
        let floor = if t.weight() == 1 { unsaid } else { 0.0 };
        p.tags.iter().map(|h| near_tag(t, *h)).fold(floor, f64::max)
    };
    let hit: Vec<Tag> = intent
        .tags
        .iter()
        .copied()
        .filter(|t| p.tags.iter().any(|h| near_tag(*t, *h) >= 0.5))
        .collect();
    // 頼まれた特徴のうち、どれだけを持っているか(楽器の種類 > 決め手 > 形容)。頼まれた特徴が無ければ中ほど
    let weigh = |tags: &[Tag], k: f64| -> (f64, f64) {
        tags.iter().fold((0.0, 0.0), |(got, all), t| {
            let w = f64::from(t.weight()) * k;
            (got + w * closeness(*t), all + w)
        })
    };
    let (got, all) = weigh(&intent.tags, 1.0);
    let (got2, all2) = weigh(&intent.hints, 0.25);
    let texture = if all + all2 > 0.0 {
        // 弱い手がかりだけのときは、外れても大きく下げない
        let floor = if all == 0.0 { 1.5 } else { 0.0 };
        (got + got2 + floor) / (all + all2 + floor)
    } else {
        0.6
    };
    let nature = match (intent.nature, p.nature) {
        (a, b) if a == b => 1.0,
        (Nature::Electronic, Nature::Hybrid) => 0.7,
        (Nature::Electronic, Nature::Acoustic) => 0.15,
        (Nature::Acoustic, Nature::Hybrid) => 0.55,
        (Nature::Acoustic, Nature::Electronic) => 0.0,
        _ => 0.8,
    };
    let genre = match intent.genre.map(genre_tags) {
        Some(g) if g.iter().any(|t| p.tags.contains(t)) => 1.0,
        Some(_) => 0.3,
        None => 0.5,
    };
    let (quality, hands) = source.quality(p.nature);
    let mut total =
        30.0 * role + 32.0 * texture + 18.0 * nature + 6.0 * genre + 10.0 * quality + 4.0 * hands;
    // 違う楽器(ピアノを頼まれてオルガン)
    let kinds =
        |tags: &[Tag]| -> Vec<Tag> { tags.iter().copied().filter(|t| t.is_instrument()).collect() };
    let (want, have) = (kinds(&intent.tags), kinds(&p.tags));
    if !want.is_empty() && !have.is_empty() && !want.iter().any(|w| closeness(*w) >= 0.4) {
        total -= 25.0;
    }
    // キット一式を頼まれて、打楽器 1 つだけの音
    if intent.role == Some(Role::Drums) && want.is_empty() && !source.is_kit() {
        total -= 15.0;
    }
    // 素直なものを先に: ほかの役割も名乗る音・標準でない変種・頼まれていない形容は、わずかに下げる
    total -= 1.5 * (p.roles.len().saturating_sub(1).min(2)) as f64;
    if matches!(source, Source::Sf2 { bank, .. } if (1..120).contains(bank)) {
        total -= 2.0;
    }
    let extra = |t: &&Tag| t.weight() == 1 && !intent.tags.iter().any(|w| near_tag(*w, **t) > 0.0);
    total -= 0.5 * p.tags.iter().filter(extra).count().min(4) as f64;
    for t in &p.tags {
        if intent.avoid.contains(t) {
            total -= 15.0;
        }
        if intent.tags.iter().any(|w| opposed(*w, *t)) {
            total -= 5.0;
        }
        let asked = |t: Tag| {
            let all = intent.tags.iter().chain(&intent.hints);
            all.copied().any(|w| near_tag(w, t) > 0.0)
        };
        total -= match t {
            // 鳴らすのに別の入力が要るもの・決まったフレーズが鳴るもの
            Tag::NeedsInput => 30.0,
            Tag::Arp if !asked(*t) => 10.0,
            // 頼まれていない強い癖
            t if t.weight() == 2 && !asked(*t) => 3.0,
            _ => 0.0,
        };
    }
    // 表に無い言葉が、名前にそのまま入っている
    if !intent.words.is_empty() {
        let title = words::normalize(title);
        let same = title
            .split(' ')
            .filter(|w| intent.words.iter().any(|x| x == w));
        total += 2.5 * same.count().min(2) as f64;
    }
    // 名指し(「Vital で」「Neon Pad を」)
    let text = plain(&intent.text);
    let names: [Option<&str>; 2] = match source {
        Source::Plugin { name, preset, .. } => {
            [Some(name), preset.as_ref().map(|(_, n)| n.as_str())]
        }
        Source::Preset(p) => [Some(&p.name), None],
        Source::Sf2 { soundfont, .. } => [soundfont.strip_suffix(".sf2"), None],
        _ => [None, None],
    };
    for (i, n) in names.iter().enumerate() {
        let Some(n) = n else { continue };
        let ascii = plain(n);
        let named = (ascii.len() >= 5
            && ascii.len() == n.replace([' ', '-', '_'], "").len()
            && text.contains(&ascii))
            || (!n.is_ascii() && n.chars().count() >= 4 && intent.text.contains(n));
        if named {
            total += if i == 0 { 15.0 } else { 10.0 };
        }
    }
    Some(Score {
        total: (total.clamp(0.0, 100.0) * 10.0).round() / 10.0,
        hit,
    })
}

/// 音源の候補の、つながりを決める前のもの
struct Found {
    title: String,
    source: Source,
    profile: Profile,
    score: Score,
}

/// 在庫の全部を採点する
fn all_sounds(intent: &Intent, inv: &Inventory) -> Vec<Found> {
    let mut out = Vec::new();
    let mut add = |title: String, source: Source, profile: Profile| {
        if let Some(score) = score(intent, &profile, &source, &title) {
            out.push(Found {
                title,
                source,
                profile,
                score,
            });
        }
    };
    for (i, b) in BASES.iter().enumerate() {
        if inv.instruments.iter().any(|n| n == b.instrument) {
            let profile = Profile {
                roles: b.roles.to_vec(),
                tags: b.tags.to_vec(),
                nature: b.nature,
            };
            add(format!("内蔵 {}", b.title), Source::Base(i), profile);
        }
    }
    for p in &inv.presets {
        let profile = inventory::preset_profile(p);
        add(
            format!("Glaux プリセット「{}」", p.name),
            Source::Preset(p.clone()),
            profile,
        );
    }
    for f in &inv.fonts {
        for m in f.presets.iter() {
            let source = Source::Sf2 {
                soundfont: f.file.clone(),
                bank: m.bank,
                preset: m.preset,
            };
            let title = format!("{} / {}", f.file, m.name.trim());
            add(title, source, inventory::sf2_profile(m));
        }
    }
    for s in &inv.sfz {
        let title = format!("SFZ {}", s.trim_end_matches(".sfz"));
        add(title, Source::Sfz(s.clone()), inventory::sfz_profile(s));
    }
    for p in inv.instruments() {
        let plugin = |preset| Source::Plugin {
            id: p.info.id.clone(),
            name: p.info.name.clone(),
            preset,
        };
        for e in p.presets.iter() {
            add(
                format!("{}「{}」", p.info.name, e.name),
                plugin(Some((e.id(), e.name.clone()))),
                inventory::plugin_preset_profile(&p.info, e),
            );
        }
        if p.presets.is_empty() {
            let profile = inventory::plugin_profile(&p.info);
            add(format!("{}(初期の音)", p.info.name), plugin(None), profile);
        }
    }
    out
}

/// 1 つの出どころ(同じプラグイン・同じ SoundFont など)から並べる候補の数
const PER_ORIGIN: usize = 2;

/// 頼みに合う候補を、合う順に `limit` 個まで。同じ在庫と頼みなら、いつも同じ並び
pub fn recommend(intent: &Intent, inv: &Inventory, limit: usize) -> Vec<Candidate> {
    if intent.fx_only {
        return effect_candidates(intent, inv, limit);
    }
    let mut found = all_sounds(intent, inv);
    let sort = |list: &mut Vec<Found>| {
        list.sort_by(|a, b| {
            let by_score = b.score.total.total_cmp(&a.score.total);
            by_score
                .then_with(|| a.source.number().cmp(&b.source.number()))
                .then_with(|| a.title.cmp(&b.title))
        })
    };
    sort(&mut found);
    // 同じ出どころばかりにならないように選び、足りなければ残りから埋める
    let mut count = std::collections::HashMap::<String, usize>::new();
    let mut titles = std::collections::HashSet::new();
    let (mut picked, mut rest) = (Vec::new(), Vec::new());
    for f in found {
        if !titles.insert(f.title.clone()) {
            continue;
        }
        let n = count.entry(f.source.origin()).or_default();
        *n += 1;
        if *n <= PER_ORIGIN {
            picked.push(f);
        } else {
            rest.push(f);
        }
        if picked.len() >= limit {
            break;
        }
    }
    picked.extend(rest);
    picked.truncate(limit);
    sort(&mut picked);
    let shortage = shortage(intent, inv);
    picked
        .into_iter()
        .map(|f| finish(intent, inv, f, &shortage))
        .collect()
}

/// 候補の題・音色の名前・どこのものか(今の表示の言語)。`title` は [`all_sounds`] が付けた題
fn titles(source: &Source, title: String) -> (String, String, String) {
    let builtin = || t("内蔵", "Built-in").to_owned();
    match source {
        Source::Base(i) => {
            let name = BASES[*i].label();
            (format!("{} {name}", builtin()), name.to_owned(), builtin())
        }
        Source::Preset(p) => (
            tr!("Glaux プリセット「{}」", "Glaux preset \"{}\"", p.name),
            p.name.clone(),
            t("Glaux のプリセット", "Glaux preset").to_owned(),
        ),
        Source::Sf2 { soundfont, .. } => {
            let name = title.split_once(" / ").map_or("", |x| x.1).to_owned();
            let file = soundfont.strip_suffix(".sf2").unwrap_or(soundfont);
            (title, name, file.to_owned())
        }
        Source::Sfz(s) => {
            let file = s.trim_end_matches(".sfz");
            let name = file.rsplit(['/', '\\']).next().unwrap_or(file);
            (title, name.to_owned(), "SFZ".to_owned())
        }
        Source::Plugin { name, preset, .. } => match preset {
            Some((_, p)) => (
                tr!("{}「{}」", "{} \"{}\"", name, p),
                p.clone(),
                name.clone(),
            ),
            None => (
                tr!("{}(初期の音)", "{} (initial sound)", name),
                t("初期の音", "Initial sound").to_owned(),
                name.clone(),
            ),
        },
        Source::Effects => {
            let name = title.clone();
            (title, name, t("エフェクト", "Effects").to_owned())
        }
        Source::FxPreset(p) => (
            tr!("保存したエフェクト「{}」", "Saved effect \"{}\"", p.name),
            p.name.clone(),
            t("保存したエフェクト", "Saved effect").to_owned(),
        ),
    }
}

/// 候補の数の上限
pub const MAX: usize = 10;

/// 組み立てるときの候補。はじめの `shown` 個は [`recommend`] が見せたものと同じ並びで、その後ろに、
/// 組めなかったときの替えを足す(選ぶ数を変えて選び直すと、同じ番号が別の候補を指すことがある)
pub fn recommend_with_spares(intent: &Intent, inv: &Inventory, shown: usize) -> Vec<Candidate> {
    let mut list = recommend(intent, inv, shown);
    let mut more = recommend(intent, inv, MAX);
    more.retain(|c| !list.iter().any(|x| x.title == c.title));
    list.extend(more);
    list.truncate(MAX);
    list
}

/// 音源の候補に、つながりと理由を付ける
fn finish(intent: &Intent, inv: &Inventory, f: Found, shortage: &Option<String>) -> Candidate {
    let own: Vec<String> = match &f.source {
        Source::Preset(p) => p
            .effects
            .iter()
            .filter_map(|e| match &e.source {
                glaux_core::PluginSource::Builtin { name } => Some(name.clone()),
                _ => None,
            })
            .collect(),
        Source::Base(i) => build::base_patch(&BASES[*i], intent)
            .1
            .iter()
            .filter_map(|e| match &e.source {
                glaux_core::PluginSource::Builtin { name } => Some(name.clone()),
                _ => None,
            })
            .collect(),
        _ => vec![],
    };
    let covered: Vec<&str> = own.iter().map(String::as_str).collect();
    let chain = chain::for_sound(intent, &f.profile, &covered, inv, true);
    let builtin_chain = chain::for_sound(intent, &f.profile, &covered, inv, false);
    let mut why = Vec::new();
    if let Some(r) = intent.role {
        if f.profile.roles.first() == Some(&r) {
            why.push(tr!("{}の音", "A {} sound", r.label()));
        } else {
            why.push(tr!("{}としても使える音", "Also works as {}", r.label()));
        }
    }
    if !f.score.hit.is_empty() {
        let names: Vec<String> = f.score.hit.iter().map(|t| t.label()).collect();
        why.push(tr!(
            "頼みの「{}」に合う",
            "Matches \"{}\"",
            names.join(t("・", ", "))
        ));
    }
    if f.profile.nature == intent.nature {
        why.push(tr!(
            "{}の頼みに合う素材",
            "Fits the {} character you asked for",
            intent.nature.label()
        ));
    }
    why.push(
        match &f.source {
            Source::Base(_) => t(
                "内蔵の音源なので、全部のつまみを細かく直せる",
                "Built-in, so every knob can be fine-tuned",
            ),
            Source::Preset(_) => t(
                "作り込んだ音を、そのまま内蔵のつまみで直せる",
                "A finished sound you can still tweak with the built-in knobs",
            ),
            Source::Sf2 { .. } => t(
                "録音した楽器の音(細かい音作りはエフェクトで)",
                "A recorded instrument (shape it with effects)",
            ),
            Source::Sfz(_) => t(
                "弾き分けまで録音した楽器の音",
                "A recorded instrument with multiple playing dynamics",
            ),
            Source::Plugin {
                preset: Some(_), ..
            } => t(
                "入っている専用の音源の、作り込まれた音色",
                "A finished sound from an installed instrument",
            ),
            _ => t(
                "入っている専用の音源(音色はプラグインの画面か list_presets で選ぶ)",
                "An installed instrument (choose its sound in the plugin window)",
            ),
        }
        .to_owned(),
    );
    let mut missing: Vec<String> = Vec::new();
    // 求める素材そのものではないとき、何が足りないか
    if f.profile.nature != intent.nature {
        missing.extend(shortage.clone());
    }
    missing.extend(replaced(&chain));
    let (title, name, origin) = titles(&f.source, f.title);
    Candidate {
        title,
        name,
        origin,
        source: f.source,
        score: f.score.total,
        why,
        chain,
        builtin_chain,
        missing,
        own_effects: own,
    }
}

/// 生楽器を頼まれたのに素材が無い、など
fn shortage(intent: &Intent, inv: &Inventory) -> Option<String> {
    match intent.nature {
        Nature::Acoustic if inv.fonts.is_empty() && inv.sfz.is_empty() => Some(
            "録音した楽器(SoundFont / SFZ)が無いので、内蔵の弦の物理モデルや FM で補った。ユーザーが画面から無料の\
             音源を入れると本物に近づく(get_guide instruments)"
                .to_owned(),
        ),
        _ => None,
    }
}

/// 専用のエフェクトが無くて内蔵で補ったもの
fn replaced(chain: &[Slot]) -> Vec<String> {
    use chain::Purpose::*;
    chain
        .iter()
        .filter(|s| s.external.is_none())
        .filter_map(|s| {
            let wanted = match s.purpose {
                Ott => "OTT",
                Hall => "専用のリバーブ(Valhalla Supermassive・Dragonfly など)",
                BusComp => "専用のバスコンプ",
                _ => return None,
            };
            Some(format!("{wanted}が無いので、内蔵の {} で補う", s.builtin.0))
        })
        .collect()
}

/// エフェクトだけの候補
fn effect_candidates(intent: &Intent, inv: &Inventory, limit: usize) -> Vec<Candidate> {
    let full = chain::for_processing(intent, inv, true, false);
    let builtin = chain::for_processing(intent, inv, false, false);
    let minimal = chain::for_processing(intent, inv, true, true);
    let names = |c: &[Slot]| {
        c.iter()
            .map(|s| s.title().to_owned())
            .collect::<Vec<_>>()
            .join(" → ")
    };
    let externals = full.iter().filter(|s| s.external.is_some()).count();
    let mut out: Vec<Candidate> = Vec::new();
    let mut add = |chain: Vec<Slot>, builtin_chain: Vec<Slot>, score: f64, why: &str| {
        let title = names(&chain);
        if chain.is_empty() || out.iter().any(|c| c.title == title) {
            return;
        }
        let (title, name, origin) = titles(&Source::Effects, title);
        out.push(Candidate {
            title,
            name,
            origin,
            source: Source::Effects,
            score,
            why: vec![why.to_owned()],
            missing: replaced(&chain),
            chain,
            builtin_chain,
            own_effects: vec![],
        });
    };
    if externals > 0 {
        add(
            full,
            builtin.clone(),
            90.0,
            t(
                "入っている専用のエフェクトを使い、足りない所を内蔵で補う",
                "Uses your installed effects and fills the gaps with built-in ones",
            ),
        );
    }
    add(
        builtin.clone(),
        builtin.clone(),
        if externals > 0 { 80.0 } else { 88.0 },
        t(
            "内蔵だけで組む。どの環境でも同じ音になり、全部のつまみを直せる",
            "Built-in effects only: sounds the same everywhere and every knob is editable",
        ),
    );
    let short: Vec<Slot> = builtin.into_iter().take(minimal.len()).collect();
    let gentle = t(
        "要の処理だけにした、控えめな組み方",
        "A lighter chain with only the essentials",
    );
    add(minimal, short, 60.0, gentle);
    // 保存してあるエフェクトのうち、言葉の合うもの
    for p in &inv.fx_presets {
        let r = read(&format!("{} {}", p.name, p.note.as_deref().unwrap_or("")));
        let hit: Vec<String> = r
            .tags
            .iter()
            .filter(|t| intent.tags.contains(t))
            .map(|t| t.label())
            .collect();
        if hit.is_empty() {
            continue;
        }
        let source = Source::FxPreset(p.clone());
        let (title, name, origin) = titles(&source, String::new());
        out.push(Candidate {
            title,
            name,
            origin,
            source,
            score: (65.0 + 8.0 * hit.len() as f64).min(92.0),
            why: vec![tr!(
                "前に保存した設定で「{}」に合う",
                "Your saved settings, matching \"{}\"",
                hit.join(t("・", ", "))
            )],
            chain: vec![],
            builtin_chain: vec![],
            missing: vec![],
            own_effects: vec![],
        });
    }
    out.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.title.cmp(&b.title))
    });
    out.truncate(limit);
    out
}

// ---- 返り値 ----

pub fn intent_json(i: &Intent) -> Value {
    let names = |t: &[Tag]| t.iter().map(|t| t.name()).collect::<Vec<_>>();
    let mut v = json!({
        "role": if i.fx_only { Some("fx") } else { i.role.map(Role::key) },
        "nature": i.nature.key(),
        "features": names(&i.tags),
        "matched": i.matched,
        "genre": i.genre.map(|g| g.name),
    });
    if i.fx_only {
        v["applied_to"] = json!(i.role.map(Role::key));
    }
    if !i.avoid.is_empty() {
        v["avoid"] = json!(names(&i.avoid));
    }
    v
}

pub fn candidate_json(index: usize, c: &Candidate) -> Value {
    let source = match &c.source {
        Source::Base(i) => json!({ "instrument": BASES[*i].instrument }),
        Source::Preset(p) => json!({ "preset": p.name }),
        Source::Sf2 {
            soundfont,
            bank,
            preset,
        } => json!({ "soundfont": soundfont, "bank": bank, "preset": preset }),
        Source::Sfz(s) => json!({ "sfz": s }),
        Source::Plugin { id, preset, .. } => json!({
            "plugin_id": id,
            "preset_id": preset.as_ref().map(|p| &p.0),
            "preset": preset.as_ref().map(|p| &p.1),
        }),
        Source::Effects => json!(null),
        Source::FxPreset(p) => json!({ "effect_preset": p.name }),
    };
    let mut v = json!({
        "pick": index,
        "title": c.title,
        "name": c.name,
        "origin": c.origin,
        "kind": c.source.kind(),
        "score": c.score,
        "why": c.why.join(t("。", ". ")),
        "fx": c.chain.iter().map(slot_json).collect::<Vec<_>>(),
    });
    if !source.is_null() {
        v["source"] = source;
    }
    if !c.own_effects.is_empty() {
        v["own_effects"] = json!(c.own_effects);
    }
    if !c.missing.is_empty() {
        v["missing"] = json!(c.missing);
    }
    v
}

fn slot_json(s: &Slot) -> Value {
    match &s.external {
        Some(e) => json!({
            "name": e.name,
            "plugin_id": e.plugin_id,
            "preset": e.preset.as_ref().map(|p| &p.1),
            "amount": e.amount,
            "why": s.why,
        }),
        None => json!({ "name": s.builtin.0, "params": s.builtin.1, "why": s.why }),
    }
}

/// 比べた素材の数
pub fn inventory_json(inv: &Inventory) -> Value {
    json!({
        "builtin": inv.instruments.len(),
        "glaux_presets": inv.presets.len(),
        "soundfonts": inv.fonts.iter().map(|f| f.file.as_str()).collect::<Vec<_>>(),
        "sfz": inv.sfz.len(),
        "instrument_plugins": inv.instruments().map(|p| json!({ "name": p.info.name, "presets": p.presets.len() })).collect::<Vec<_>>(),
        "effect_plugins": inv.effects().map(|p| p.info.name.as_str()).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
