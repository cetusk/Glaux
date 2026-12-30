//! プラグインのつまみの自動合わせで動かすつまみを、名前から選ぶ。
//!
//! 名前の付け方はプラグインごとに違う(`osc_1_wave_frame`・`A WT Pos`・`A Osc 1 Shape`)ので、
//! 区切り・大文字の境・略語をそろえた語の並びにしてから比べる。どのつまみを動かすかは
//! 音の役割([`FitProfile`])ごとの表で決め、指定が無ければ目標の音の記述子から選ぶ。

use crate::perceptual::Axis;
use crate::timbre::SoundDescriptors;
use glaux_clap::ParamInfo;

/// 動かすつまみの数の上限: 自動 / 役割を指定 / 名前を指定
const AUTO_LIMIT: usize = 14;
const PROFILE_LIMIT: usize = 18;
const WANTED_LIMIT: usize = 16;
/// 役割の表で見つかった数がこれより少なければ、一般的なつまみで補う
const ENOUGH: usize = 8;

/// 自動合わせで動かすプラグインのつまみ。
#[derive(Clone, Debug)]
pub struct PluginFitParam {
    pub id: u32,
    pub name: String,
    pub min: f64,
    pub max: f64,
    /// 探索の出発点(今の値)
    pub start: f64,
    pub stepped: bool,
    /// 段の数([`glaux_clap::ParamInfo::step_count`])
    pub step_count: u32,
}

/// 音の役割。どのつまみを動かすかを決める。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FitProfile {
    EdmBass,
    Lead,
    Pad,
    Pluck,
    Fx,
}

impl FitProfile {
    pub const ALL: [FitProfile; 5] = [
        FitProfile::EdmBass,
        FitProfile::Lead,
        FitProfile::Pad,
        FitProfile::Pluck,
        FitProfile::Fx,
    ];

    pub fn name(self) -> &'static str {
        match self {
            FitProfile::EdmBass => "edm_bass",
            FitProfile::Lead => "lead",
            FitProfile::Pad => "pad",
            FitProfile::Pluck => "pluck",
            FitProfile::Fx => "fx",
        }
    }

    /// 名前から。`"auto"`・空は `Ok(None)`(自動で選ぶ)、知らない名前はエラー
    pub fn parse(s: &str) -> Result<Option<FitProfile>, String> {
        let s = s.trim().to_lowercase();
        if s.is_empty() || s == "auto" {
            return Ok(None);
        }
        Self::ALL
            .into_iter()
            .find(|p| p.name() == s)
            .map(Some)
            .ok_or_else(|| {
                format!("profile「{s}」はありません(auto / edm_bass / lead / pad / pluck / fx)")
            })
    }

    /// 動かすつまみ(先頭ほど優先)
    fn knobs(self) -> Vec<Knob> {
        match self {
            FitProfile::EdmBass => vec![
                WT_POSITION,
                CUTOFF,
                RESONANCE,
                WARP,
                SPECTRAL,
                FILTER_DRIVE,
                DIST_DRIVE,
                DIST_MIX,
                SUB_LEVEL,
                LFO_AMOUNT,
                LFO_RATE,
                UNISON_DETUNE,
                UNISON_VOICES,
                FILTER_TYPE,
                AMP_DECAY,
                AMP_SUSTAIN,
                AMP_ATTACK,
                AMP_RELEASE,
                FILTER_DECAY,
                FILTER_SUSTAIN,
                FILTER_ATTACK,
                FILTER_RELEASE,
            ],
            FitProfile::Lead => vec![
                CUTOFF,
                RESONANCE,
                FILTER_ENV_AMOUNT,
                UNISON_DETUNE,
                UNISON_VOICES,
                WT_POSITION,
                WARP,
                AMP_ATTACK,
                AMP_DECAY,
                AMP_SUSTAIN,
                AMP_RELEASE,
                UNISON_BLEND,
                OSC2_LEVEL,
                OSC2_DETUNE,
                OSC2_OCTAVE,
                DIST_MIX,
                CHORUS_MIX,
                REVERB_MIX,
            ],
            FitProfile::Pad => vec![
                AMP_ATTACK,
                AMP_RELEASE,
                AMP_SUSTAIN,
                CUTOFF,
                RESONANCE,
                UNISON_DETUNE,
                UNISON_SPREAD,
                WT_POSITION,
                CHORUS_MIX,
                REVERB_MIX,
                LFO_AMOUNT,
                PHASER_MIX,
                AMP_DECAY,
                LFO_RATE,
            ],
            FitProfile::Pluck => vec![
                AMP_DECAY,
                AMP_SUSTAIN,
                CUTOFF,
                FILTER_ENV_AMOUNT,
                FILTER_DECAY,
                FILTER_SUSTAIN,
                RESONANCE,
                WT_POSITION,
                FM,
                OSC_SHAPE,
                AMP_ATTACK,
                AMP_RELEASE,
                DELAY_MIX,
                REVERB_MIX,
            ],
            FitProfile::Fx => vec![
                DIST_DRIVE, FX_MIX, THRESHOLD, RATIO, FX_CUTOFF, RESONANCE, FEEDBACK, SIZE, DEPTH,
                RATE, DIST_MIX, REVERB_MIX, DELAY_MIX, CHORUS_MIX, PHASER_MIX,
            ],
        }
    }
}

/// 1 つのつまみの、名前の候補(先頭ほど優先)。1 つは空白区切りの語で、そろえた名前に全部含まれれば当たり。
/// `-` の付いた語が含まれていれば外れ。数字と 1 文字の語は、書いた順に前の語のすぐ後ろにあること。
type Knob = &'static [&'static str];

const WT_POSITION: Knob = &[
    "wavetable position",
    "wave position",
    "osc position -phase",
    "wavetable morph",
    "wavetable index",
    "osc morph -spectral -frequency",
    "osc shape",
];
const OSC_SHAPE: Knob = &["osc shape", "wave shape", "osc wave -position", "osc width"];
const WARP: Knob = &[
    "warp amount",
    "warp",
    "osc distortion amount",
    "osc sync -key",
];
const SPECTRAL: Knob = &[
    "spectral morph amount",
    "spectral amount",
    "osc frequency morph amount",
    "spectral",
    "fm amount",
    "fm depth",
    "osc fm",
    "fm -routing -type -ratio",
    "phase distortion",
    "osc phase amount",
    "osc width",
];
const FM: Knob = &[
    "fm amount",
    "fm depth",
    "osc fm",
    "fm -routing -type -ratio",
    "spectral morph amount",
    "osc frequency morph amount",
];
const SUB_LEVEL: Knob = &["sub level", "sub mix", "sub gain", "sub amount"];
const CUTOFF: Knob = &["filter cutoff", "filter frequency", "cutoff"];
const RESONANCE: Knob = &["filter resonance", "resonance"];
const FILTER_DRIVE: Knob = &["filter drive", "filter saturation"];
const FILTER_TYPE: Knob = &["filter type", "filter model"];
const FILTER_ENV_AMOUNT: Knob = &[
    "filter env amount",
    "filter env depth",
    "filter env mod",
    "env amount",
    "env depth",
    "env mod",
];
const DIST_DRIVE: Knob = &[
    "distortion drive",
    "waveshaper drive",
    "saturation drive",
    "distortion amount -osc",
    "saturation amount",
    "drive -filter -osc",
];
const DIST_MIX: Knob = &[
    "distortion mix",
    "waveshaper mix",
    "saturation mix",
    "distortion level -osc",
];
const UNISON_VOICES: Knob = &[
    "unison voice",
    "unison -detune -blend -spread -width -mix -level -position -pan -warp -phase",
];
const UNISON_DETUNE: Knob = &["unison detune", "osc detune -2 -3", "detune -2 -3"];
const UNISON_BLEND: Knob = &["unison blend", "unison mix", "unison level"];
const UNISON_SPREAD: Knob = &[
    "unison spread",
    "unison width",
    "unison pan",
    "stereo spread",
    "stereo width",
];
const OSC2_LEVEL: Knob = &["osc 2 level", "osc b level", "b level", "osc mix"];
const OSC2_DETUNE: Knob = &[
    "osc 2 detune -unison",
    "osc 2 fine",
    "osc 2 tune",
    "osc b detune -unison",
    "osc b fine",
    "b detune -unison",
    "b fine",
];
const OSC2_OCTAVE: Knob = &[
    "osc 2 octave",
    "osc 2 transpose",
    "osc 2 semitone",
    "osc 2 coarse",
    "osc 2 pitch",
    "osc b octave",
    "b octave",
    "b semitone",
    "b coarse pitch",
];
const LFO_RATE: Knob = &["lfo rate", "lfo frequency", "lfo speed", "lfo tempo"];
const LFO_AMOUNT: Knob = &["lfo amount", "lfo depth", "lfo amplitude", "lfo level"];
const AMP_ATTACK: Knob = &[
    "amp env attack",
    "amp attack",
    "env 1 attack",
    "attack -filter -mod",
];
const AMP_DECAY: Knob = &[
    "amp env decay",
    "amp decay",
    "env 1 decay",
    "decay -filter -mod",
];
const AMP_SUSTAIN: Knob = &[
    "amp env sustain",
    "amp sustain",
    "env 1 sustain",
    "sustain -filter -mod",
];
const AMP_RELEASE: Knob = &[
    "amp env release",
    "amp release",
    "env 1 release",
    "release -filter -mod",
];
const FILTER_ATTACK: Knob = &[
    "filter env attack",
    "filter attack",
    "mod env attack",
    "env 2 attack",
];
const FILTER_DECAY: Knob = &[
    "filter env decay",
    "filter decay",
    "mod env decay",
    "env 2 decay",
];
const FILTER_SUSTAIN: Knob = &[
    "filter env sustain",
    "filter sustain",
    "mod env sustain",
    "env 2 sustain",
];
const FILTER_RELEASE: Knob = &[
    "filter env release",
    "filter release",
    "mod env release",
    "env 2 release",
];
const REVERB_MIX: Knob = &["reverb mix", "reverb level", "reverb amount"];
const DELAY_MIX: Knob = &["delay mix", "delay level", "delay amount"];
const CHORUS_MIX: Knob = &["chorus mix", "chorus amount", "chorus level", "hyper mix"];
const PHASER_MIX: Knob = &["phaser mix", "phaser amount", "flanger mix"];
const FX_MIX: Knob = &["mix -osc -sub", "amount -osc -env -lfo"];
const FX_CUTOFF: Knob = &["filter cutoff", "cutoff", "frequency -lfo -osc"];
const THRESHOLD: Knob = &["threshold"];
const RATIO: Knob = &["ratio -osc -fm"];
const FEEDBACK: Knob = &["feedback -osc"];
const SIZE: Knob = &["size", "room", "reverb decay", "reverb time"];
const DEPTH: Knob = &["depth -fm -osc -env"];
const RATE: Knob = &["rate -scaling -env", "speed"];

const NOISE_LEVEL: Knob = &["noise level", "noise mix", "noise gain", "noise amount"];
const LOW_CUT: Knob = &["low cut", "lowcut", "highpass", "hp cutoff", "hpf"];
const EQ_LOW: Knob = &["eq low gain", "low shelf gain", "low gain", "bass"];
const EQ_MID: Knob = &["eq mid gain", "mid gain", "presence", "band 2 gain"];
const EQ_HIGH: Knob = &["eq high gain", "high shelf gain", "high gain", "treble"];
const TONE: Knob = &["brightness", "tone", "tilt"];
const CRUSH: Knob = &["bitcrush", "crush", "downsample", "distortion"];
const RING: Knob = &["ring level", "ring mod", "ring amount", "inharmonic"];
const SYNC: Knob = &["osc sync -key", "sync amount"];
const VIBRATO: Knob = &["vibrato", "mod depth", "modulation depth", "drift"];
const OP_LEVEL: Knob = &[
    "op 2 output level",
    "op 4 output level",
    "op 3 output level",
    "op 2 level -env",
    "op 4 level -env",
    "op 3 level -env",
    "operator level -env",
];
// DX7 の流儀のエンベロープ(速さ 1〜4 とレベル 1〜4。Dexed など)。音の出口になりやすい演算子から
const OP_ATTACK: Knob = &["op 1 env rate 1", "op 3 env rate 1", "op 2 env rate 1"];
const OP_DECAY: Knob = &["op 1 env rate 2", "op 3 env rate 2", "op 2 env rate 2"];
const OP_SUSTAIN: Knob = &["op 1 env level 3", "op 3 env level 3", "op 2 env level 3"];
const OP_RELEASE: Knob = &["op 1 env rate 4", "op 3 env rate 4", "op 2 env rate 4"];
const STEREO: Knob = &["stereo width", "width -osc -pulse", "spread", "stereo"];
const DRY_WET: Knob = &["mix -osc -sub -filter"];

/// 感覚の軸を動かせそうなつまみ(先頭ほど有望。向きと効き方は実測で決めるので、ここでは探す名前だけ)
fn axis_knobs(axis: Axis) -> &'static [Knob] {
    match axis {
        Axis::Brightness => &[
            CUTOFF,
            FILTER_ENV_AMOUNT,
            WT_POSITION,
            FM,
            TONE,
            EQ_HIGH,
            OP_LEVEL,
        ],
        Axis::Body => &[SUB_LEVEL, LOW_CUT, EQ_LOW, CUTOFF, OSC2_LEVEL, OP_LEVEL],
        Axis::Presence => &[EQ_MID, CUTOFF, RESONANCE, WT_POSITION, FM],
        Axis::Air => &[EQ_HIGH, CUTOFF, NOISE_LEVEL, DIST_DRIVE, FM],
        Axis::Grit => &[
            DIST_DRIVE,
            DIST_MIX,
            FILTER_DRIVE,
            FEEDBACK,
            WARP,
            FM,
            CRUSH,
            WT_POSITION,
            OP_LEVEL,
        ],
        Axis::Resonance => &[RESONANCE, FEEDBACK, EQ_MID, CUTOFF],
        Axis::Metallic => &[RING, FM, SPECTRAL, SYNC, WARP, OSC2_OCTAVE],
        Axis::Noise => &[NOISE_LEVEL, CRUSH, FEEDBACK],
        Axis::Attack => &[AMP_ATTACK, OP_ATTACK, FILTER_ATTACK],
        Axis::Punch => &[
            AMP_SUSTAIN,
            AMP_DECAY,
            FILTER_ENV_AMOUNT,
            FILTER_DECAY,
            THRESHOLD,
            OP_DECAY,
            OP_SUSTAIN,
        ],
        Axis::Decay => &[
            AMP_DECAY,
            AMP_SUSTAIN,
            OP_DECAY,
            OP_SUSTAIN,
            FILTER_DECAY,
            FILTER_SUSTAIN,
        ],
        Axis::Release => &[AMP_RELEASE, OP_RELEASE, REVERB_MIX, DELAY_MIX],
        Axis::Detune => &[
            UNISON_DETUNE,
            UNISON_VOICES,
            OSC2_DETUNE,
            UNISON_BLEND,
            CHORUS_MIX,
        ],
        Axis::Motion => &[LFO_AMOUNT, VIBRATO, CHORUS_MIX, PHASER_MIX, LFO_RATE],
        Axis::Width => &[UNISON_SPREAD, STEREO, CHORUS_MIX],
        Axis::Space => &[REVERB_MIX, DELAY_MIX, SIZE, DRY_WET],
    }
}

/// 同じ働きのつまみを何番目の候補まで試すか(Filter 1 が切ってあって Filter 2 を使う音がある)
const RANKS: usize = 3;
/// [`axis_knobs`] の先頭のいくつまでを、その軸の本命とするか
const MAIN_KINDS: usize = 2;

/// 感覚の軸を動かす候補のつまみと、それを候補にした軸(と、その軸の本命か)。1 つのつまみは 1 回だけ。
/// どの軸にも 1 番目を配ってから 2 番目へ進み、`limit` 個で切る。スイッチ・選択肢は入れない
pub(crate) fn perceptual_candidates(
    params: &[(ParamInfo, f64)],
    axes: &[Axis],
    limit: usize,
) -> Vec<(Vec<(Axis, bool)>, PluginFitParam)> {
    let entries: Vec<Entry> = params
        .iter()
        .filter(|(p, _)| p.max > p.min && !p.readonly && !p.hidden && p.automatable)
        // 連続のつまみか、数を選ぶつまみ(ユニゾンの声の数など)だけ
        .filter(|(p, _)| !p.stepped || (2..=64).contains(&p.step_count))
        .map(|(p, v)| Entry::new(p, *v))
        .filter(|e| !e.excluded(&[]) && !e.is_choice())
        .collect();
    // 軸ごとに、つまみの種類ごとの順位の表
    let ranked: Vec<(Axis, Vec<Vec<&Entry>>)> = axes
        .iter()
        .map(|&axis| {
            let lists = axis_knobs(axis)
                .iter()
                .map(|k| ranked(&entries, k))
                .collect();
            (axis, lists)
        })
        .collect();
    let mut out: Vec<(Vec<(Axis, bool)>, PluginFitParam)> = Vec::new();
    let longest = ranked.iter().map(|(_, l)| l.len()).max().unwrap_or(0);
    // 順位 0 の全種類 → 順位 1 の全種類 …
    for (rank, kind) in (0..RANKS).flat_map(|r| (0..longest).map(move |k| (r, k))) {
        for (axis, lists) in &ranked {
            let Some(e) = lists.get(kind).and_then(|l| l.get(rank)) else {
                continue;
            };
            let role = (*axis, kind < MAIN_KINDS);
            let room = out.len() < limit;
            match out.iter_mut().find(|(_, o)| o.id == e.info.id) {
                Some((roles, _)) if roles.iter().any(|(a, _)| a == axis) => {}
                Some((roles, _)) => roles.push(role),
                None if room => out.push((vec![role], e.picked())),
                None => {}
            }
        }
    }
    out
}

/// 種類 `knob` に当たるつまみを、合う順に [`RANKS`] 個まで
fn ranked<'e, 'a>(entries: &'e [Entry<'a>], knob: Knob) -> Vec<&'e Entry<'a>> {
    let mut hits: Vec<(usize, usize, &Entry)> = Vec::new();
    for (order, p) in knob.iter().enumerate() {
        let p = split(p);
        for e in entries {
            if let Some(c) = e.cost(&p, false) {
                hits.push((order, c, e));
            }
        }
    }
    hits.sort_by_key(|(order, c, _)| (*c + order * 2, *order));
    let mut out: Vec<&Entry> = Vec::new();
    for (_, _, e) in hits {
        if out.len() < RANKS && !out.iter().any(|o| o.info.id == e.info.id) {
            out.push(e);
        }
    }
    out
}

/// どのシンセにもたいていあるつまみ
const GENERAL: [Knob; 9] = [
    CUTOFF,
    RESONANCE,
    FILTER_ENV_AMOUNT,
    AMP_ATTACK,
    AMP_DECAY,
    AMP_SUSTAIN,
    AMP_RELEASE,
    FILTER_DECAY,
    UNISON_DETUNE,
];

/// 役割の違うつまみの目印(候補の語に無いのに名前にあれば外す。例: リバーブのディケイ、LFO のアタック)
const FOREIGN: [&str; 16] = [
    "lfo",
    "reverb",
    "delay",
    "chorus",
    "phaser",
    "flanger",
    "eq",
    "compressor",
    "distortion",
    "hyper",
    "fx",
    "pitch",
    "noise",
    "macro",
    "random",
    "arp",
];
/// 主なつまみの添えもの(ほかに無ければ使う)
const MINOR: [&str; 19] = [
    "shape",
    "curve",
    "power",
    "slope",
    "tension",
    "keytrack",
    "key",
    "velocity",
    "mode",
    "type",
    "subtype",
    "menu",
    "on",
    "enable",
    "switch",
    "phase",
    "offset",
    "unison",
    "destination",
];
/// 音色合わせでは動かさないもの
const EXCLUDED: [&str; 14] = [
    "mute",
    "solo",
    "bypass",
    "disable",
    "route",
    "routing",
    "link",
    "lock",
    "midi",
    "cc",
    "polyphony",
    "tuning",
    "pitchbend",
    "bend",
];

/// 語を略さない形にそろえる(1 語が 2 語になるものもある)
fn canonical(w: &str) -> &[&str] {
    match w {
        "fil" | "flt" | "filt" | "vcf" | "filters" => &["filter"],
        "cut" | "coff" => &["cutoff"],
        "res" | "reso" | "q" => &["resonance"],
        "freq" | "frq" => &["frequency"],
        "atk" | "att" | "atck" => &["attack"],
        "dec" | "dcy" => &["decay"],
        "sus" | "sust" => &["sustain"],
        "rel" => &["release"],
        "eg" | "envelope" | "envelopes" | "envs" => &["env"],
        "aeg" | "ampeg" | "ampenv" | "vca" => &["amp", "env"],
        "feg" | "filteg" | "filterenv" => &["filter", "env"],
        "amplifier" => &["amp"],
        "uni" => &["unison"],
        "det" | "detun" => &["detune"],
        "voices" => &["voice"],
        "pos" | "position" | "frame" => &["position"],
        "wt" | "wavetables" => &["wavetable"],
        "wtpos" => &["wavetable", "position"],
        "oscillator" | "oscillators" | "oscs" => &["osc"],
        "drv" | "driv" => &["drive"],
        "dist" | "distort" | "overdrive" => &["distortion"],
        "sat" | "saturator" => &["saturation"],
        "shaper" => &["waveshaper"],
        "amt" => &["amount"],
        "lvl" | "vol" | "volume" => &["level"],
        "wet" | "drywet" => &["mix"],
        "lfos" => &["lfo"],
        "oct" => &["octave"],
        "semi" | "semis" | "semitones" => &["semitone"],
        "pit" | "pch" => &["pitch"],
        "cho" | "chor" => &["chorus"],
        "dly" | "echo" => &["delay"],
        "verb" | "rev" | "rvb" => &["reverb"],
        "flg" | "flng" => &["flanger"],
        "phs" => &["phaser"],
        "comp" | "cmp" => &["compressor"],
        "equalizer" => &["eq"],
        "thresh" | "thr" => &["threshold"],
        "fb" | "fdbk" => &["feedback"],
        "vel" => &["velocity"],
        "spd" => &["speed"],
        "macros" => &["macro"],
        "effect" | "effects" => &["fx"],
        "bypassed" => &["bypass"],
        "enabled" => &["enable"],
        "dest" => &["destination"],
        _ => &[],
    }
}

/// 名前を、小文字でそろえた語の並びにする(`osc_1_wave_frame`・`A WTPos`・`Env1 Atk`)
fn words(name: &str) -> Vec<String> {
    let mut raw = vec![String::new()];
    let cs: Vec<char> = name.chars().collect();
    for (i, &c) in cs.iter().enumerate() {
        if !c.is_alphanumeric() {
            raw.push(String::new());
            continue;
        }
        let prev = i.checked_sub(1).map(|k| cs[k]);
        let next = cs.get(i + 1).copied();
        // 「WTPos」は WT と Pos に分ける。複数形の「LFOs」は分けない
        let plural = next == Some('s') && !cs.get(i + 2).is_some_and(|c| c.is_alphanumeric());
        let boundary = prev.is_some_and(|p| {
            (p.is_numeric() != c.is_numeric())
                || (p.is_lowercase() && c.is_uppercase())
                || (p.is_uppercase()
                    && c.is_uppercase()
                    && next.is_some_and(char::is_lowercase)
                    && !plural)
        });
        if boundary {
            raw.push(String::new());
        }
        if let Some(w) = raw.last_mut() {
            w.extend(c.to_lowercase());
        }
    }
    let mut out = Vec::new();
    for w in raw.into_iter().filter(|w| !w.is_empty()) {
        match canonical(&w) {
            [] => out.push(w),
            full => out.extend(full.iter().map(|s| s.to_string())),
        }
    }
    out
}

/// 選ぶ候補の 1 つ
struct Entry<'a> {
    info: &'a ParamInfo,
    value: f64,
    /// `module/name` の小文字(名前を指定されたときの部分一致用)
    raw: String,
    /// そろえた語(所属・名前)
    words: Vec<String>,
    /// `words` のうち所属の語の数
    module: usize,
}

impl<'a> Entry<'a> {
    fn new(info: &'a ParamInfo, value: f64) -> Self {
        let mut all = words(&info.module);
        let module = all.len();
        all.extend(words(&info.name));
        Entry {
            info,
            value,
            raw: format!("{}/{}", info.module, info.name).to_lowercase(),
            words: all,
            module,
        }
    }

    fn has(&self, w: &str) -> bool {
        self.words.iter().any(|x| x == w)
    }

    /// 音色合わせで動かさないもの(`asked` にその語があれば動かす)
    fn excluded(&self, asked: &[String]) -> bool {
        let ask = |w: &str| asked.iter().any(|x| x == w);
        let name = &self.words[self.module..];
        if EXCLUDED.iter().any(|w| self.has(w) && !ask(w)) {
            return true;
        }
        // 全体の音量・音程(FM の演算子ごとの「OP2 OUTPUT LEVEL」は、音色を決めるつまみ)
        let whole = ["master", "main", "global", "output", "out"];
        let whole = self.words.len() == 1 || (!self.has("op") && whole.iter().any(|w| self.has(w)));
        let level = ["level", "gain", "tune", "transpose", "octave"];
        if whole && level.iter().any(|w| name.iter().any(|x| x == w) && !ask(w)) {
            return true;
        }
        // 名前の付いていないマクロ
        self.has("macro")
            && !ask("macro")
            && !name
                .iter()
                .any(|w| w != "macro" && w.chars().filter(|c| c.is_alphabetic()).count() > 1)
    }

    /// 名前からスイッチ・選択肢と分かるもの(連続のつまみとして公開しているプラグインがある)
    fn is_choice(&self) -> bool {
        const CHOICE: [&str; 9] = [
            "on",
            "enable",
            "switch",
            "type",
            "mode",
            "model",
            "style",
            "destination",
            "sync",
        ];
        self.words
            .last()
            .is_some_and(|w| CHOICE.contains(&w.as_str()))
    }

    /// 候補の語 `pattern` に当たるか。当たれば、余計な語の少なさ(小さいほど良い)
    fn cost(&self, pattern: &[String], foreign_ok: bool) -> Option<usize> {
        let name = &self.words[self.module..];
        let (deny, need): (Vec<&String>, Vec<&String>) =
            pattern.iter().partition(|w| w.starts_with('-'));
        if deny.iter().any(|w| self.has(&w[1..])) {
            return None;
        }
        // 最後の語は名前の側にあること(所属が当たっただけのつまみを拾わない)
        if !name.contains(need.last()?) {
            return None;
        }
        for (k, w) in need.iter().enumerate() {
            let short = w.len() == 1;
            let hit = if short && k == 0 {
                name.first() == Some(w)
            } else if short {
                self.words
                    .windows(2)
                    .any(|p| p[0] == *need[k - 1] && p[1] == **w)
            } else {
                self.has(w)
            };
            if !hit {
                return None;
            }
        }
        let extra = |w: &&String| !need.contains(w);
        let foreign = self
            .words
            .iter()
            .filter(extra)
            .filter(|w| FOREIGN.contains(&w.as_str()))
            .count();
        if foreign > 0 && !foreign_ok {
            return None;
        }
        let in_name = name.iter().filter(extra).count() * 4;
        let in_module = self.words[..self.module].iter().filter(extra).count();
        let minor = self
            .words
            .iter()
            .filter(extra)
            .filter(|w| MINOR.contains(&w.as_str()))
            .count()
            * 12;
        // 1 番目のもの(Filter 1・Scene A)を先に
        let later = self
            .words
            .iter()
            .filter(extra)
            .filter(|w| *w == "b" || *w == "c" || w.parse::<u32>().is_ok_and(|n| n >= 2))
            .count()
            * 8;
        Some(in_name + in_module + minor + later + foreign * 8)
    }

    fn picked(&self) -> PluginFitParam {
        let p = self.info;
        let module = p.module.trim_matches('/');
        PluginFitParam {
            id: p.id,
            name: if module.is_empty() {
                p.name.clone()
            } else {
                format!("{module} / {}", p.name)
            },
            min: p.min,
            max: p.max,
            start: self.value.clamp(p.min, p.max),
            stepped: p.stepped,
            step_count: p.step_count,
        }
    }
}

fn split(pattern: &str) -> Vec<String> {
    pattern.split_whitespace().map(str::to_owned).collect()
}

/// つまみの表から選んだ結果
#[derive(Clone, Debug)]
pub struct ChosenKnobs {
    /// 使った役割(名前で指定されたときは無し)と、それを自動で決めたか
    pub profile: Option<FitProfile>,
    pub auto: bool,
    pub params: Vec<PluginFitParam>,
}

/// 動かすつまみを名前で選ぶ。
///
/// - `wanted` があれば、その語の部分一致(例 "cutoff"・"amp eg attack")で 1 つずつ。`profile` は使わない
/// - 無ければ `profile` の表から。`None` は目標の音の記述子 `target` とつまみの表から自動で決める
pub fn choose_plugin_params(
    params: &[(ParamInfo, f64)],
    wanted: &[String],
    profile: Option<FitProfile>,
    target: Option<&SoundDescriptors>,
) -> ChosenKnobs {
    let entries: Vec<Entry> = params
        .iter()
        .filter(|(p, _)| p.max > p.min && !p.readonly && !p.hidden)
        .map(|(p, v)| Entry::new(p, *v))
        .collect();
    if !wanted.is_empty() {
        return ChosenKnobs {
            profile: None,
            auto: false,
            params: by_words(&entries, wanted),
        };
    }
    let auto = profile.is_none();
    let profile = profile.unwrap_or_else(|| pick_profile(&entries, target));
    let mut knobs = profile.knobs();
    let mut limit = PROFILE_LIMIT;
    if auto {
        limit = AUTO_LIMIT;
        if let Some(d) = target {
            reorder(&mut knobs, profile, d);
        }
    }
    let usable: Vec<&Entry> = entries.iter().filter(|e| !e.excluded(&[])).collect();
    let foreign_ok = profile == FitProfile::Fx;
    let mut out: Vec<PluginFitParam> = Vec::new();
    for (k, knob) in knobs.iter().chain(&GENERAL).enumerate() {
        if out.len() >= limit || (k >= knobs.len() && out.len() >= ENOUGH) {
            break;
        }
        let best = knob.iter().find_map(|p| {
            let p = split(p);
            usable
                .iter()
                .filter_map(|e| Some((e.cost(&p, foreign_ok)?, e)))
                .min_by_key(|(c, _)| *c)
        });
        // いちばん合うものをもう選んでいたら、2 番目のもの(Osc 2 など)で埋めずに次へ
        if let Some((_, e)) = best {
            if !out.iter().any(|o| o.id == e.info.id) {
                out.push(e.picked());
            }
        }
    }
    ChosenKnobs {
        profile: Some(profile),
        auto,
        params: out,
    }
}

/// 名前で指定されたつまみ。書いたとおりの部分一致か、語をそろえた一致のうち、余計な語の少ないもの
fn by_words(entries: &[Entry], wanted: &[String]) -> Vec<PluginFitParam> {
    let mut out: Vec<PluginFitParam> = Vec::new();
    for w in wanted {
        let raw = w.trim().to_lowercase();
        let asked = words(w);
        if raw.is_empty() {
            continue;
        }
        let best = entries
            .iter()
            .filter(|e| !e.excluded(&asked) && !out.iter().any(|o| o.id == e.info.id))
            .filter_map(|e| {
                let as_written = || e.raw.contains(&raw).then_some(e.words.len() * 4);
                Some((e.cost(&asked, true).or_else(as_written)?, e))
            })
            .min_by_key(|(c, _)| *c);
        if let Some((_, e)) = best {
            out.push(e.picked());
        }
        if out.len() >= WANTED_LIMIT {
            break;
        }
    }
    out
}

/// 目標の音とつまみの表から役割を決める
fn pick_profile(entries: &[Entry], target: Option<&SoundDescriptors>) -> FitProfile {
    let any = |ws: &[&str]| entries.iter().any(|e| ws.iter().any(|w| e.has(w)));
    let kinds = ["threshold", "ratio", "mix", "drive", "feedback", "size"];
    let synth = any(&["osc", "env", "unison", "wavetable", "sustain"]);
    if !synth && kinds.iter().filter(|w| any(&[w])).count() >= 2 {
        return FitProfile::Fx;
    }
    let Some(d) = target else {
        return FitProfile::Lead;
    };
    let e = &d.envelope;
    let low = d.pitch.as_ref().is_some_and(|p| p.midi < 48) || d.spectrum.band_low > 0.6;
    // 低い音は周期の揺れで「減衰し続ける」と出ることがあるので、落ちた量も見る
    let fades = e.sustain_db < -20.0 || (e.decays_continuously && e.sustain_db < -6.0);
    if low && swings(d) {
        // ゆっくりしたワブルは、立ち上がりが遅い音に見える
        FitProfile::EdmBass
    } else if e.attack_ms >= 150.0 || (e.attack_ms >= 80.0 && !fades) {
        FitProfile::Pad
    } else if low {
        FitProfile::EdmBass
    } else if fades {
        FitProfile::Pluck
    } else {
        FitProfile::Lead
    }
}

/// 音色が上下に動き続けているか(ワブルなど)。明るくなって暗くなるだけ(2 回まで)は、
/// フィルターエンベロープの動きとみなす
fn swings(d: &SoundDescriptors) -> bool {
    d.spectrum.brightness_swings > 2 || d.spectrum.flux > 0.35
}

/// 目標の音の特徴に合わせて順番を入れ替える(上限で切られるのは後ろのほう)
fn reorder(knobs: &mut Vec<Knob>, profile: FitProfile, d: &SoundDescriptors) {
    // 主役のつまみ(先頭の 3 つ)の後ろへ入れる・いちばん後ろへ回す
    let front = |knobs: &mut Vec<Knob>, these: &[Knob]| {
        knobs.retain(|k| !these.contains(k));
        let at = knobs.len().min(3);
        for k in these.iter().rev() {
            knobs.insert(at, k);
        }
    };
    let back = |knobs: &mut Vec<Knob>, these: &[Knob]| {
        let (mut last, rest): (Vec<Knob>, Vec<Knob>) =
            knobs.drain(..).partition(|k| these.contains(k));
        knobs.extend(rest);
        knobs.append(&mut last);
    };
    if profile == FitProfile::Fx {
        return;
    }
    // 倍音の減りがノコギリ波(1 オクターブ -6dB)より緩ければ、歪んでいる
    let harsh = d
        .harmonics
        .as_ref()
        .is_some_and(|h| h.slope_db_per_octave > -4.5 || h.tristimulus[2] > 0.6);
    if harsh {
        front(knobs, &[DIST_DRIVE, DIST_MIX]);
    } else {
        back(knobs, &[DIST_DRIVE, DIST_MIX]);
    }
    if swings(d) {
        front(knobs, &[LFO_RATE, LFO_AMOUNT]);
    } else {
        back(knobs, &[LFO_RATE, LFO_AMOUNT]);
    }
    // 余韻の長い音は残響も
    if profile != FitProfile::EdmBass && d.envelope.release_ms > 600.0 {
        front(knobs, &[REVERB_MIX]);
    }
}
