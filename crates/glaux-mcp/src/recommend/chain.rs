//! 推奨するエフェクトのつながりを決める。
//!
//! まず「低域を割らずに歪ませる」「空間を足す」といった**目的**の列を決め、それぞれを、入っている外部のエフェクトか、
//! 内蔵のエフェクトの具体的なつまみに直す。どちらを使うときも、内蔵での作り方を代わりとして持つ
//! (外部のものが鳴らなかったら、組み立てるときに差し替えられる)。

use super::inventory::{plain, Inventory, Plugin, Profile};
use super::words::{read, Role, Tag};
use super::Intent;
use glaux_clap::PluginInfo;
use glaux_core::{ParamMap, ParamValue, PluginSource};

/// エフェクトの目的
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    Transient,
    /// サブを割らずに中高域だけ歪ませる
    LowSafeDrive,
    Drive,
    Saturate,
    Amp,
    Resonate,
    RingMod,
    Filter,
    Ott,
    BusComp,
    Eq,
    Tape,
    Crush,
    Chorus,
    Widen,
    Grain,
    Gate,
    Pump,
    Clip,
    Limit,
    Delay,
    Hall,
    Plate,
    Room,
}

/// 効かせ方
#[derive(Clone, Copy, Debug)]
struct Style {
    heavy: bool,
    light: bool,
    drums: bool,
}

enum V {
    F(f64),
    S(&'static str),
    B(bool),
}
use V::{B, F, S};

impl Purpose {
    /// 同じ役目のまとまり(1 つのつながりに 2 つ入れない・プリセットが既に持っていれば足さない)
    fn group(self) -> &'static str {
        use Purpose::*;
        match self {
            LowSafeDrive | Drive | Amp => "drive",
            Hall | Plate | Room => "space",
            Chorus | Widen => "width",
            Transient => "transient",
            Saturate => "saturate",
            Resonate => "resonator",
            RingMod => "ring",
            Filter => "filter",
            Ott => "ott",
            BusComp => "comp",
            Eq => "eq",
            Tape => "tape",
            Crush => "crush",
            Grain => "grain",
            Gate => "gate",
            Pump => "pump",
            Clip => "clip",
            Limit => "limit",
            Delay => "delay",
        }
    }

    /// 音の後ろに残るエフェクト(歪みなどより後ろに置く)
    pub fn is_spatial(self) -> bool {
        use Purpose::*;
        matches!(self, Hall | Plate | Room | Delay | Grain)
    }

    fn why(self) -> &'static str {
        use glaux_core::i18n::t;
        use Purpose::*;
        match self {
            Transient => t(
                "打点を立ててパンチを出す",
                "Sharpens the hit for more punch",
            ),
            LowSafeDrive => t(
                "120Hz から下を割らずに、中高域だけ歪ませる",
                "Distorts only the mids and highs, keeping everything below 120 Hz clean",
            ),
            Drive => t(
                "歪みで荒さと押し出しを足す",
                "Adds grit and push with distortion",
            ),
            Saturate => t("倍音を足して密度を上げる", "Adds harmonics for density"),
            Amp => t(
                "アンプとキャビネットでギターの音にする",
                "Guitar amp and cabinet",
            ),
            Resonate => t(
                "鉄板や配管のような金属の響きを足す",
                "Adds a metallic ring like sheet metal or pipes",
            ),
            RingMod => t(
                "割り切れない倍音で金属・機械の質感を足す",
                "Adds metallic, mechanical inharmonic tones",
            ),
            Filter => t(
                "フィルタをテンポに合わせて開け閉めしてうねらせる",
                "Opens and closes a filter in time with the tempo",
            ),
            Ott => t(
                "小さい音を持ち上げて、密度と前に出る感じを作る(OTT)",
                "Lifts quiet detail for density and presence (OTT)",
            ),
            BusComp => t(
                "まとまりを出す(のりのように貼り付ける)バスコンプ",
                "Glues the sound together (bus compression)",
            ),
            Eq => t(
                "要らない低域を切り、抜けを整える",
                "Cuts unneeded lows and clears the tone",
            ),
            Tape => t(
                "テープの揺れと丸さでローファイにする",
                "Lo-fi tape wobble and warmth",
            ),
            Crush => t(
                "ビットを落として荒いデジタルの質感にする",
                "Rough digital texture from reduced bits",
            ),
            Chorus => t(
                "ゆっくり揺らして厚みと広がりを出す",
                "Slow movement for thickness and width",
            ),
            Widen => t(
                "低域は真ん中に残したまま左右に広げる",
                "Widens the stereo image while keeping the lows centered",
            ),
            Grain => t(
                "音の粒を散らして、にじむような残像を作る",
                "Scatters grains for a blurred afterimage",
            ),
            Gate => t("16 分の型で刻む", "Chops the sound in a 16th-note pattern"),
            Pump => t(
                "4 分ごとに沈めて呼吸させる",
                "Ducks every quarter note so it breathes",
            ),
            Clip => t(
                "はみ出す山だけを切って音圧を稼ぐ",
                "Trims stray peaks for loudness",
            ),
            Limit => t(
                "頭打ちを作って割れを防ぐ",
                "Caps the peaks to prevent clipping",
            ),
            Delay => t("こだまで奥行きを出す", "Adds depth with echoes"),
            Hall => t("大きな空間の長い残響", "Long reverb of a large space"),
            Plate => t("明るくなめらかな板の残響", "Bright, smooth plate reverb"),
            Room => t("近い部屋の響きを薄く", "A touch of close room reverb"),
        }
    }

    /// 内蔵のエフェクトでの作り方
    fn builtin(self, s: Style) -> (&'static str, ParamMap) {
        use Purpose::*;
        // 控えめ・ふつう・強めから選ぶ
        let k = |light: f64, normal: f64, heavy: f64| {
            F(if s.light {
                light
            } else if s.heavy {
                heavy
            } else {
                normal
            })
        };
        let (name, params): (&'static str, Vec<(&str, V)>) = match self {
            Transient => (
                "transient",
                vec![("attack_db", k(2.0, 3.5, 5.0)), ("sustain_db", F(-1.0))],
            ),
            LowSafeDrive => (
                "distortion",
                vec![
                    ("drive_db", k(6.0, 11.0, 16.0)),
                    ("mode", S(if s.heavy { "hard" } else { "tanh" })),
                    ("tone", F(7000.0)),
                    ("low_cut", F(120.0)),
                    ("oversample", B(true)),
                    ("auto_gain", B(true)),
                ],
            ),
            Drive => (
                "distortion",
                vec![
                    ("drive_db", k(6.0, 12.0, 18.0)),
                    ("tone", F(6500.0)),
                    ("mix", k(0.4, 0.7, 0.9)),
                    ("oversample", B(true)),
                    ("auto_gain", B(true)),
                ],
            ),
            Saturate => (
                "saturation",
                vec![
                    ("type", S(if s.heavy { "transistor" } else { "tape" })),
                    ("drive_db", k(2.0, 4.0, 7.0)),
                    ("mix", F(0.6)),
                    ("output_db", k(-0.5, -1.0, -2.0)),
                ],
            ),
            Amp => (
                "tube_amp",
                vec![
                    (
                        "amp_model",
                        S(if s.heavy {
                            "modern_highgain"
                        } else if s.light {
                            "clean_twin"
                        } else {
                            "brit_plexi"
                        }),
                    ),
                    ("gain", k(0.28, 0.56, 0.78)),
                    ("master", F(0.55)),
                    ("room", S("dead_booth")),
                    ("output_db", F(-3.0)),
                ],
            ),
            Resonate => (
                "resonator",
                vec![
                    ("freq_hz", F(if s.heavy { 130.0 } else { 220.0 })),
                    ("inharmonic", F(0.75)),
                    ("decay", F(0.88)),
                    ("damping_hz", F(5500.0)),
                    ("mix", k(0.2, 0.35, 0.45)),
                ],
            ),
            RingMod => (
                "ring_mod",
                vec![("freq_hz", F(187.0)), ("mix", k(0.12, 0.2, 0.3))],
            ),
            Filter => (
                "auto_filter",
                vec![
                    ("mode", S("lowpass")),
                    ("cutoff", F(500.0)),
                    ("resonance", F(0.45)),
                    ("sync", S("1/8")),
                    ("depth", F(3.0)),
                    ("shape", S("sine")),
                ],
            ),
            Ott => (
                "multiband",
                vec![
                    ("upward", k(0.25, 0.4, 0.55)),
                    ("up_threshold_db", F(-30.0)),
                    ("time", F(0.6)),
                    ("depth", k(0.5, 0.7, 0.8)),
                ],
            ),
            BusComp => (
                "compressor",
                vec![
                    ("threshold_db", k(-10.0, -12.0, -15.0)),
                    ("ratio", k(2.0, 3.0, 4.0)),
                    ("attack_ms", F(if s.drums { 20.0 } else { 15.0 })),
                    ("release_ms", F(120.0)),
                    ("makeup_db", k(1.0, 2.0, 3.0)),
                    ("character", S("vca")),
                    ("sc_hpf_hz", F(90.0)),
                ],
            ),
            Eq => (
                "eq",
                vec![
                    ("hp_freq", F(if s.drums { 30.0 } else { 90.0 })),
                    ("mid_freq", F(350.0)),
                    ("mid_gain_db", F(-1.5)),
                    ("high_freq", F(7000.0)),
                    ("high_gain_db", F(1.5)),
                ],
            ),
            Tape => (
                "tape",
                vec![
                    ("wow", k(0.15, 0.3, 0.4)),
                    ("flutter", F(0.2)),
                    ("saturation", F(0.35)),
                    ("tone", F(6500.0)),
                    ("hiss", F(0.08)),
                ],
            ),
            Crush => (
                "bitcrush",
                vec![
                    ("bits", k(10.0, 8.0, 6.0)),
                    ("downsample", F(4.0)),
                    ("mix", F(0.6)),
                ],
            ),
            Chorus => (
                "chorus",
                vec![
                    ("rate_hz", F(0.4)),
                    ("depth_ms", F(2.5)),
                    ("mix", k(0.2, 0.3, 0.4)),
                ],
            ),
            Widen => (
                "width",
                vec![("width", k(1.15, 1.3, 1.4)), ("mono_below_hz", F(150.0))],
            ),
            Grain => (
                "grain_delay",
                vec![
                    ("delay_ms", F(350.0)),
                    ("grain_ms", F(150.0)),
                    ("pitch", F(12.0)),
                    ("feedback", F(0.45)),
                    ("spray", F(0.5)),
                    ("mix", k(0.15, 0.25, 0.35)),
                ],
            ),
            Gate => (
                "trance_gate",
                vec![("pattern", S("trance")), ("depth", F(0.9))],
            ),
            Pump => (
                "volume_shaper",
                vec![("sync", S("1/4")), ("depth_db", k(5.0, 9.0, 14.0))],
            ),
            Clip => (
                "clipper",
                vec![
                    ("drive_db", k(1.0, 2.0, 4.0)),
                    ("mode", S("soft")),
                    ("ceiling_db", F(-1.0)),
                ],
            ),
            Limit => (
                "limiter",
                vec![("input_db", k(0.0, 2.0, 4.0)), ("ceiling_db", F(-1.0))],
            ),
            Delay => (
                "delay",
                vec![
                    ("sync", S("1/8d")),
                    ("feedback", F(0.3)),
                    ("mix", k(0.1, 0.16, 0.25)),
                    ("ping_pong", B(true)),
                    ("duck_db", F(4.0)),
                ],
            ),
            Hall => (
                "reverb",
                vec![
                    ("character", S("hall")),
                    ("size", k(0.65, 0.8, 0.92)),
                    ("mix", k(0.15, 0.3, 0.4)),
                    ("predelay_ms", F(20.0)),
                    ("modulation", F(0.3)),
                    ("low_mult", F(0.8)),
                ],
            ),
            Plate => (
                "reverb",
                vec![
                    ("character", S("plate")),
                    ("size", F(0.55)),
                    ("mix", k(0.1, 0.18, 0.28)),
                    ("predelay_ms", F(12.0)),
                ],
            ),
            Room => (
                "reverb",
                vec![
                    ("character", S("room")),
                    ("size", F(0.4)),
                    ("mix", k(0.08, 0.12, 0.18)),
                ],
            ),
        };
        let params = params
            .into_iter()
            .map(|(k, v)| {
                let v = match v {
                    F(x) => ParamValue::Float(x),
                    S(x) => ParamValue::Enum(x.to_owned()),
                    B(x) => ParamValue::Bool(x),
                };
                (k.to_owned(), v)
            })
            .collect();
        (name, params)
    }

    /// 外部のエフェクトを使うときの、効きの量(0〜1。つまみがあれば合わせる)
    fn amount(self, s: Style) -> f64 {
        use Purpose::*;
        let k = |light, normal, heavy| {
            if s.light {
                light
            } else if s.heavy {
                heavy
            } else {
                normal
            }
        };
        match self {
            Ott => k(0.2, 0.35, 0.5),
            Hall => k(0.15, 0.3, 0.4),
            Plate => k(0.1, 0.18, 0.28),
            Room => k(0.08, 0.12, 0.18),
            Delay => k(0.1, 0.16, 0.25),
            Chorus => 0.3,
            Saturate => 0.6,
            _ => 1.0,
        }
    }
}

/// 役目の分かる外部のエフェクト: (名前の頭, 得意な目的)。並びは、同じ目的に複数あるときの優先の順
const KNOWN: &[(&str, &[Purpose])] = &[
    ("ott", &[Purpose::Ott]),
    ("xferott", &[Purpose::Ott]),
    ("valhallasupermassive", &[Purpose::Hall]),
    ("valhallavintageverb", &[Purpose::Hall, Purpose::Plate]),
    ("valhallaplate", &[Purpose::Plate]),
    ("valhallaroom", &[Purpose::Room, Purpose::Hall]),
    ("valhalladelay", &[Purpose::Delay]),
    ("dragonflyhall", &[Purpose::Hall]),
    ("dragonflyplate", &[Purpose::Plate]),
    ("dragonflyroom", &[Purpose::Room]),
    ("fabfilterproc", &[Purpose::BusComp]),
    ("proc2", &[Purpose::BusComp]),
    ("proc3", &[Purpose::BusComp]),
    ("theglue", &[Purpose::BusComp]),
    ("sslnativebuscompressor", &[Purpose::BusComp]),
    ("tdrkotelnikov", &[Purpose::BusComp]),
    ("fabfiltersaturn", &[Purpose::Saturate, Purpose::Drive]),
    ("decapitator", &[Purpose::Saturate, Purpose::Drive]),
    ("saturationknob", &[Purpose::Saturate]),
    ("softubesaturationknob", &[Purpose::Saturate]),
    ("camelcrusher", &[Purpose::Drive, Purpose::Saturate]),
    ("echoboy", &[Purpose::Delay]),
    ("rc20", &[Purpose::Tape]),
    ("fabfilterprol", &[Purpose::Limit]),
    ("prol2", &[Purpose::Limit]),
    ("archetype", &[Purpose::Amp]),
    ("neuralampmodeler", &[Purpose::Amp]),
    ("amplitube", &[Purpose::Amp]),
    ("guitarrig", &[Purpose::Amp]),
];

/// 名前で役目の分かるエフェクトか、種類の印が 1 つの役目を言っているエフェクトか
pub fn knows_effect(info: &PluginInfo) -> bool {
    info.is_effect() && !purposes_of(info).is_empty()
}

/// 外部のエフェクトの得意な目的
fn purposes_of(info: &PluginInfo) -> Vec<Purpose> {
    let name = plain(&info.name);
    if let Some((_, p)) = KNOWN.iter().find(|(k, _)| name.starts_with(k)) {
        return p.to_vec();
    }
    // 名前を知らないものは、種類の印を見る(いくつもの効果を持つものは、何が掛かるか分からないので使わない)
    let has = |k: &str| {
        info.features
            .iter()
            .any(|f| f.to_lowercase().split('|').any(|x| x == k))
    };
    if info.is_instrument() || has("multi-effects") {
        return vec![];
    }
    let mut out = Vec::new();
    if has("reverb") {
        out.push(Purpose::Hall);
    }
    if has("compressor") {
        out.push(Purpose::BusComp);
    }
    if has("delay") {
        out.push(Purpose::Delay);
    }
    if out.len() == 1 {
        out
    } else {
        vec![]
    }
}

/// `p` に使う外部のエフェクト
fn external(inv: &Inventory, p: Purpose) -> Option<&Plugin> {
    let rank = |x: &Plugin| {
        let name = plain(&x.info.name);
        KNOWN
            .iter()
            .position(|(k, _)| name.starts_with(k))
            .unwrap_or(KNOWN.len())
    };
    inv.effects()
        .filter(|x| purposes_of(&x.info).contains(&p))
        .min_by_key(|x| (rank(x), x.info.name.clone(), x.info.id.clone()))
}

/// 外部のエフェクト
#[derive(Clone, Debug, PartialEq)]
pub struct External {
    pub plugin_id: String,
    pub name: String,
    /// 読み込むプリセット: (ID, 名前)
    pub preset: Option<(String, String)>,
    /// 効きの量(0〜1)
    pub amount: f64,
}

/// つながりの 1 つ
#[derive(Clone, Debug)]
pub struct Slot {
    pub purpose: Purpose,
    pub why: String,
    /// 使う外部のエフェクト(無ければ内蔵)
    pub external: Option<External>,
    /// 内蔵での作り方
    pub builtin: (String, ParamMap),
}

impl Slot {
    pub fn title(&self) -> &str {
        match &self.external {
            Some(e) => &e.name,
            None => &self.builtin.0,
        }
    }
}

/// 目的の列を、使うエフェクトに直す
fn resolve(
    inv: &Inventory,
    intent: &Intent,
    list: &[(Purpose, Style)],
    use_external: bool,
) -> Vec<Slot> {
    let mut out: Vec<Slot> = Vec::new();
    for &(p, style) in list {
        if out.iter().any(|s| s.purpose.group() == p.group()) {
            continue;
        }
        let (name, params) = p.builtin(style);
        let found = external(inv, p).filter(|_| use_external);
        out.push(Slot {
            purpose: p,
            why: p.why().to_owned(),
            external: found.map(|x| External {
                plugin_id: x.info.id.clone(),
                name: x.info.name.clone(),
                preset: best_preset(x, intent),
                amount: p.amount(style),
            }),
            builtin: (name.to_owned(), params),
        });
    }
    out
}

/// エフェクトのプリセットのうち、頼みの言葉にいちばん合うもの(2 つ以上重ならなければ選ばない)
fn best_preset(x: &Plugin, intent: &Intent) -> Option<(String, String)> {
    x.presets
        .iter()
        .map(|p| {
            let r = read(&format!("{} {} {}", p.name, p.category, p.description));
            let hit = r.tags.iter().filter(|t| intent.tags.contains(t)).count();
            (hit, p)
        })
        .filter(|(hit, _)| *hit >= 2)
        .min_by_key(|(hit, p)| (std::cmp::Reverse(*hit), p.name.clone()))
        .map(|(_, p)| (p.id(), p.name.clone()))
}

fn style(intent: &Intent) -> Style {
    let has = |t| intent.tags.contains(&t);
    Style {
        heavy: has(Tag::Heavy) || has(Tag::Growl) || has(Tag::Shoegaze),
        light: has(Tag::Soft) || has(Tag::Clean),
        drums: matches!(intent.role, Some(Role::Drums | Role::Percussion)),
    }
}

/// つながりに使うエフェクトの数の上限
const MAX_SLOTS: usize = 5;

/// 音色に合わせるつながり。`item` は音源の特徴、`covered` はその音源(プリセット)がもう持っているエフェクトの名前
pub fn for_sound(
    intent: &Intent,
    item: &Profile,
    covered: &[&str],
    inv: &Inventory,
    use_external: bool,
) -> Vec<Slot> {
    use Purpose::*;
    let s = style(intent);
    let light = Style { light: true, ..s };
    let has = |t: Tag| intent.tags.contains(&t);
    // 頼みの言葉か、選んだ音の特徴
    let any = |t: Tag| has(t) || item.tags.contains(&t);
    let role = intent.role.or(item.roles.first().copied());
    let bass = role == Some(Role::Bass);
    let wobbly = [Tag::Wobble, Tag::Growl].iter().any(|t| has(*t));
    let mut list: Vec<(Purpose, Style)> = Vec::new();
    let mut add = |p: Purpose, s: Style| list.push((p, s));
    // シューゲイザーは残響を歪ませる(残響 → 歪みの順)
    if has(Tag::Shoegaze) {
        add(Hall, s);
        add(
            if role == Some(Role::Guitar) {
                Amp
            } else {
                Drive
            },
            s,
        );
        add(Chorus, s);
    }
    if matches!(role, Some(Role::Drums | Role::Percussion)) && has(Tag::Punchy) {
        add(Transient, s);
    }
    if role == Some(Role::Guitar) && !item.tags.contains(&Tag::AcGuitar) && !has(Tag::AcGuitar) {
        // 録った音(SoundFont など)はもうアンプを通っている
        if item.nature != super::words::Nature::Acoustic {
            let clean = !(any(Tag::Distorted) || any(Tag::Heavy));
            add(Amp, if clean { light } else { s });
        }
    }
    if wobbly || (bass && (has(Tag::Distorted) || has(Tag::Heavy) || has(Tag::Sharp))) {
        add(LowSafeDrive, s);
    }
    if has(Tag::Industrial) || has(Tag::Metallic) {
        if matches!(
            role,
            Some(Role::Percussion | Role::Drums | Role::Sfx) | None
        ) {
            add(Resonate, s);
        }
        add(RingMod, s);
        add(if bass { LowSafeDrive } else { Drive }, light);
    }
    // もう歪んでいる音(ディストーションギターなど)には重ねない
    if (has(Tag::Distorted) || has(Tag::Acid)) && !item.tags.contains(&Tag::Distorted) {
        add(if bass { LowSafeDrive } else { Drive }, s);
    }
    if has(Tag::Lofi) {
        add(Tape, s);
    }
    if has(Tag::Crush) {
        add(Crush, s);
    }
    if has(Tag::Saturate) || (bass && has(Tag::Warm)) {
        add(Saturate, light);
    }
    if wobbly || has(Tag::Ott) {
        add(Ott, s);
    } else if has(Tag::Supersaw) || has(Tag::Reese) {
        add(Ott, light);
    }
    if has(Tag::Comp) || (role == Some(Role::Drums) && has(Tag::Punchy)) {
        add(BusComp, s);
    }
    if has(Tag::Gated) {
        add(Gate, s);
    }
    if has(Tag::Pumping) {
        add(Pump, s);
    }
    if has(Tag::Wide) && !bass {
        add(Widen, s);
    }
    if has(Tag::Reese) && bass {
        add(Widen, light);
    }
    if has(Tag::Chorus) {
        add(Chorus, s);
    }
    if has(Tag::Granular) || has(Tag::Freeze) {
        add(Grain, s);
    }
    if has(Tag::Delay) || has(Tag::Supersaw) || has(Tag::Acid) {
        add(Delay, s);
    }
    // 空間: 低音とドラムには、頼まれたときだけ
    let deep = has(Tag::Cinematic) || has(Tag::Wet) || has(Tag::Freeze);
    if deep {
        let big = Style {
            heavy: has(Tag::Cinematic) || s.heavy,
            light: bass,
            ..s
        };
        add(Hall, big);
    } else if !has(Tag::Dry) {
        match role {
            Some(Role::Pad | Role::Choir | Role::Strings) => add(Hall, light),
            Some(Role::Lead | Role::Pluck) if has(Tag::Supersaw) => add(Hall, light),
            Some(Role::Lead | Role::Pluck | Role::Brass) => add(Plate, light),
            Some(Role::Keys | Role::Guitar | Role::Woodwind | Role::Percussion) => add(Room, s),
            _ => {}
        }
    }
    drop_unwanted(&mut list, intent);
    let covered: Vec<&str> = covered.iter().flat_map(|n| groups_of(n)).copied().collect();
    list.retain(|(p, _)| !covered.contains(&p.group()));
    let mut out = resolve(inv, intent, &list, use_external);
    out.truncate(MAX_SLOTS);
    out
}

/// 「〜なし」と「ドライ」に反するものを外す
fn drop_unwanted(list: &mut Vec<(Purpose, Style)>, intent: &Intent) {
    let no = |t: Tag| intent.avoid.contains(&t);
    let dry = no(Tag::Wet) || intent.tags.contains(&Tag::Dry);
    list.retain(|(p, _)| match p.group() {
        "space" | "grain" => !dry,
        "delay" => !dry && !no(Tag::Delay),
        "drive" => !(no(Tag::Distorted) && *p != Purpose::Amp),
        "saturate" => !(no(Tag::Distorted) || no(Tag::Saturate)),
        "ott" => !no(Tag::Ott),
        "comp" => !no(Tag::Comp),
        "width" => !(no(Tag::Wide) || no(Tag::Chorus)),
        "ring" | "resonator" => !no(Tag::Metallic),
        _ => true,
    });
}

/// 内蔵のエフェクトが受け持つ役目
fn groups_of(effect: &str) -> &'static [&'static str] {
    match effect {
        "distortion" | "amp" | "tube_amp" | "pedal_drive" => &["drive", "saturate"],
        "saturation" => &["saturate", "drive"],
        "clipper" => &["clip"],
        "tape" => &["tape", "saturate"],
        "multiband" => &["ott", "comp"],
        "compressor" | "analog_comp" => &["comp"],
        "reverb" | "analog_reverb" | "convolution" => &["space"],
        "delay" | "analog_delay" => &["delay"],
        "grain_delay" => &["grain", "delay"],
        "chorus" | "width" | "phaser" | "flanger" => &["width"],
        "resonator" => &["resonator"],
        "ring_mod" | "freq_shift" => &["ring"],
        "transient" => &["transient"],
        "bitcrush" => &["crush"],
        "trance_gate" => &["gate"],
        "volume_shaper" | "sidechain" => &["pump"],
        "auto_filter" => &["filter"],
        "eq" | "eq8" => &["eq"],
        "limiter" => &["limit"],
        _ => &[],
    }
}

/// エフェクトの処理だけを頼まれたときのつながり。`minimal` なら要のものだけ
pub fn for_processing(
    intent: &Intent,
    inv: &Inventory,
    use_external: bool,
    minimal: bool,
) -> Vec<Slot> {
    use Purpose::*;
    let s = style(intent);
    let light = Style { light: true, ..s };
    let has = |t: Tag| intent.tags.contains(&t);
    let bass = intent.role == Some(Role::Bass);
    let bus = has(Tag::Bus) || has(Tag::Comp);
    let mut list: Vec<(Purpose, Style)> = Vec::new();
    let mut add = |p: Purpose, s: Style| list.push((p, s));
    if has(Tag::Shoegaze) {
        add(Hall, s);
        add(Drive, s);
        add(Chorus, s);
    }
    if has(Tag::Punchy) || (bus && s.drums) {
        add(Transient, if bus && !s.drums { light } else { s });
    }
    if has(Tag::Eq) {
        add(Eq, s);
    }
    if has(Tag::Wobble) {
        add(Filter, s);
    }
    if has(Tag::Wobble) || has(Tag::Growl) {
        add(LowSafeDrive, s);
    }
    if has(Tag::Industrial) || has(Tag::Metallic) {
        add(Resonate, s);
        add(RingMod, s);
        add(if bass { LowSafeDrive } else { Drive }, s);
    }
    if has(Tag::Distorted) {
        add(if bass { LowSafeDrive } else { Drive }, s);
    }
    if has(Tag::Lofi) {
        add(Tape, s);
    }
    if has(Tag::Crush) {
        add(Crush, s);
    }
    if bus || has(Tag::Punchy) {
        add(BusComp, s);
    }
    if has(Tag::Ott) || has(Tag::Wobble) || has(Tag::Growl) {
        add(Ott, s);
    }
    if bus || has(Tag::Saturate) || has(Tag::Warm) || has(Tag::Punchy) {
        add(Saturate, s);
    }
    if (bus && (has(Tag::Heavy) || has(Tag::Punchy))) || (has(Tag::Punchy) && s.drums) {
        add(Clip, light);
    }
    if has(Tag::Gated) {
        add(Gate, s);
    }
    if has(Tag::Pumping) {
        add(Pump, s);
    }
    if has(Tag::Chorus) {
        add(Chorus, s);
    }
    if has(Tag::Wide) {
        add(Widen, s);
    }
    if has(Tag::Granular) || has(Tag::Freeze) {
        add(Grain, s);
    }
    if has(Tag::Delay) {
        add(Delay, s);
    }
    if has(Tag::Cinematic) || has(Tag::Wet) || has(Tag::Freeze) {
        add(Hall, s);
    }
    if has(Tag::Limit) {
        add(Limit, s);
    }
    drop_unwanted(&mut list, intent);
    if list.is_empty() {
        // 手がかりが無ければ、どの音にも害の少ない「整える・まとめる・密度」
        list = vec![(Eq, light), (BusComp, light), (Saturate, light)];
        drop_unwanted(&mut list, intent);
    }
    let mut out = resolve(inv, intent, &list, use_external);
    out.truncate(if minimal { 2 } else { MAX_SLOTS });
    out
}

/// 外部のエフェクトを足したことを示す音源の種類(返り値と、組み立てで共用)
pub fn external_source(e: &External, state: Option<String>) -> PluginSource {
    PluginSource::Clap {
        plugin_id: e.plugin_id.clone(),
        state,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 内蔵での作り方は、実在するエフェクトの、範囲の中のつまみだけを使う
    #[test]
    fn builtin_settings_are_valid() {
        use Purpose::*;
        let all = [
            Transient,
            LowSafeDrive,
            Drive,
            Saturate,
            Amp,
            Resonate,
            RingMod,
            Filter,
            Ott,
            BusComp,
            Eq,
            Tape,
            Crush,
            Chorus,
            Widen,
            Grain,
            Gate,
            Pump,
            Clip,
            Limit,
            Delay,
            Hall,
            Plate,
            Room,
        ];
        for p in all {
            for (heavy, light, drums) in [
                (false, false, false),
                (true, false, true),
                (false, true, false),
            ] {
                let s = Style {
                    heavy,
                    light,
                    drums,
                };
                let (name, params) = p.builtin(s);
                let specs = glaux_dsp::effect_params_spec(name).unwrap();
                // 自分の役目を自分で受け持つ(プリセットにあれば足さない)
                assert!(groups_of(name).contains(&p.group()), "{p:?}");
                for (k, v) in &params {
                    let spec = specs.iter().find(|s| s.name == k);
                    let spec = spec.unwrap_or_else(|| panic!("{name}.{k} が無い"));
                    let ok = match (&spec.range, v) {
                        (glaux_core::ParamRange::Float { min, max, .. }, ParamValue::Float(x)) => {
                            (min..=max).contains(&x)
                        }
                        (glaux_core::ParamRange::Enum { choices, .. }, ParamValue::Enum(x)) => {
                            choices.contains(&x.as_str())
                        }
                        (glaux_core::ParamRange::Bool { .. }, ParamValue::Bool(_)) => true,
                        _ => false,
                    };
                    assert!(ok, "{name}.{k} = {v:?}");
                }
            }
        }
    }
}
