//! 曲から起こす機能の評価: 曲の骨組み(拍・小節頭・テンポ・調・和音・チューニング)の当たり具合を測る。
//!
//! 正解の分かっている曲を Glaux で組み立てて書き出し(テンポの変化・拍子・調・和音・編成・チューニングのずれ・
//! 冒頭の無音を散らす)、`glaux_mcp::recon` の解析を当てて、研究と同じ指標(`glaux_engine::mir_eval`)で数える。
//! 実在の録音の評価セットがあれば `--dataset` で同じ指標を出せる。
//!
//! ```text
//! cargo run --release -p glaux-mcp --example recon_eval -- [オプション]
//!   --cases N        組み立てる曲の数(既定 24)
//!   --seed N         乱数の種(既定 1)
//!   --wobble-cases N  ウォブル・激しい変調の電子音楽を N 曲足す(`recon_eval/wobble.rs`、調査文書 13.30 節)。
//!                    --cases 0 と組み合わせるとその曲だけ
//!   --wobble-seed N  その乱数の種(既定 101 = 調整に使ってよい組。102 = 確かめにだけ使う組)
//!   --sf2 FILE       GM の SoundFont で鳴らす曲も混ぜる(ピアノ・ギター・弦・ドラムキット)
//!   --dataset DIR    実在の録音の評価セット(音声と同じ名前の .beats / .lab / .key)
//!   --project DIR    Glaux の曲(.glaux のフォルダ。それを並べたフォルダでもよい)を書き出して、曲の中身(テンポ・拍子・音符)を正解に測る。
//!                    調・和音の正解は曲の音符から求めた小節ごとの和音。パートの正解はトラックごと(ドラムはまとめて 1 つ)。
//!                    --cases 0 と組み合わせるとその曲だけ
//!   --beat M         拍の求め方(dbn〈既定〉/ minimal)
//!   --downbeat M     小節頭の位相の決め方(harmony〈既定。和音・ベースの替わり目で確かめる〉/ dbn)
//!   --chord M        和音の求め方(nnls〈既定〉/ perbar)
//!   --chord-sharp X / --chord-bass X / --chord-change 小節頭,中ほど,ほか / --triads / --no-inversions
//!                    和音の認識の設定(`glaux_engine::tonal::ChordOptions`)を変えて比べる
//!   --separate DIR   (--parts と)曲を Demucs で 歌・ドラム・ベース・その他 に分けて起こす経路も測る(作業場の「分離ツールで分ける」と同じ割り当て。
//!                    分けた音は DIR に置き、次からは使い回す)。旋律は歌・「その他」のどちらかに決めて起こした場合も測る
//!   --notes DIR      (--parts と)ほかの道具が曲全体から起こした音符(DIR/<曲の名前>.json。onset・offset・pitch・program・is_drum・velocity の並び)
//!                    も同じ方法で採点する(方式の名前は Ext。音程のある音は Glaux と同じく声部に分ける)
//!   --labels FILE    (--separate と)楽器の見分けも測る。FILE はトラックの楽器の種類の正解({"曲": {"トラック": "pad", ...}})。
//!                    分けた「その他」から旋律・和音の楽器を、「歌」から声を、区間(10 秒)ごとに当てる。
//!                    --protos FILE で、楽器の見本(instrument_protos で作る)と比べる方式も測る。
//!   --roles          (--labels・--separate と)楽器の名前の代わりに、役割(伸ばす・刻む・線)が鳴っている区間を当てる
//!   --tracks         (Glaux の曲で)トラック単位の採点: 方式ごとに、振り分ける前・後の音符の F 値とその比、楽器の漏れ、
//!                    トラックの数、かかった時間を曲ごとに出す(--separate で分離ツールの経路、--notes でほかの道具も)
//!   --diagnose       (Glaux の曲で)音符を取る段の失点の中身: 正解の音符を「当たり・立ち上がりのずれ・オクターブ違い・
//!                    隣の半音・ほかの高さ・無し」に、余分な音符を「倍音・弾き直し・ドラム・そのほか」に分けて数える
//!   --fit DIR        (Glaux の曲で、--separate と)曲の中で学ぶ音色の型で候補の音符を決め直し、トラックに振り分ける経路
//!                    (`glaux_engine::notefit`、調査文書 13.23 節)を測る。分解の結果は DIR に置き、次からは使い回す。
//!                    型を増やす重み・音符を残す重みの組を総当たりし、1 曲を抜いた交差検証で選んだ重みの結果も出す
//!   --tensor         曲全体の音(左右の差も使う)を小節の格子に折り畳む手がかり(`glaux_engine::tensor_fold`、調査文書 13.26 節)で
//!                    音符を決め直して振り分ける経路を、今の曲全体の経路と比べる。自動生成の曲でも測る。
//!                    環境変数 RECON_TENSOR_DEBUG で、トラックの数ごとの点と、正解のトラックごとの手がかりの散らばりも出す
//!   --phase          位相・倍音・低い音の経路などの手がかり(`glaux_engine::phase_carrier`、調査文書 13.27 節)で候補の音符を選び直す
//!                    経路を、今の版・折り畳みと比べる。自分の曲が 2 曲以上あれば、試す曲を抜いて学んだ重みで測り、
//!                    無ければ(--cases だけのとき)同梱の重みをそのまま当てる
//!   --phase-save FILE  (--phase と)この回のすべての曲で学んだ重みを書き出す
//!   --inverse        選び直した音符を合成して元の曲から差し引き、残りで決め直す経路と、低い音の経路と鳴らして比べる選択
//!                    (`glaux_engine::inverse_render`、調査文書 13.28 節)を、今の版・折り畳み・選び直しと比べる。
//!                    響きの差が縮む向きと正解に近づく向きが同じかの確かめと、起こした結果を鳴らした音の、元の曲との差も出す。
//!                    重みの扱いは --phase と同じ
//!   --partition      選び直した音符を、学んだ散り方と曲の中での決め直しでトラックへ振り分ける経路
//!                    (`glaux_engine::track_partition`、調査文書 13.29 節)を、今の版・折り畳み・選び直し・
//!                    足し引きと比べる。手がかりを 1 つずつ外した結果と、本番の割り当て(`recon::assign_parts`)まで
//!                    通したパートの点も出す(本番の既定は「柱3」の振り分け)。重みの扱いは --phase と同じ
//!   --harmonic       (--partition と)打楽器の層を先に差し引いた音(`glaux_engine::separate`)から候補と手がかりを作る
//!   --partition-save FILE  (--partition と)この回のすべての曲で学んだ散り方を書き出す
//!   --homomorphic    フィルタによらない高さの確からしさ(`glaux_engine::homomorphic_pitch`、調査文書 13.30 節)を手がかりと
//!                    候補に足した経路を、本番の既定(L-4)と比べる。ウォブルの曲(--wobble-cases)があれば学習に足した場合も測る。
//!                    自分の曲・種 1・種 101 は試す曲(の組)を抜いて学んだ重み、--unseen の曲は残り全部で学んだ重みで測る。
//!                    環境変数 RECON_ABLATE で、手がかりを外した結果も出す
//!   --unseen         確かめにだけ使う曲(普通の曲の種 2・3 を 24 曲ずつ、ウォブルの種 102 を 16 曲)を足す
//!   --unseen-sf2 FILE  種 2・3 の半分を鳴らす SoundFont(--sf2 と違い、学習に使う --cases の曲の音は変えない)
//!   --homomorphic-save FILE  (--homomorphic と)学習用の曲すべてで学んだ重みを書き出す
//!   --self-metric    振り分けだけを、同じ音符の列(L-4 の既定・--homomorphic の版)から始めて比べる: 折り畳み・学んだ散り方・
//!                    曲の中の組から決めた重みと合意(`glaux_engine::self_metric`、調査文書 13.31 節)・重ね音の複製。
//!                    音符を少し揺らしたときの後の F のばらつき、組の正しさ、曲ごとの重み、要素を外した結果も出す
//!   --groups A,B,…   (--self-metric と)測る曲の組。0 自分の曲(--project)、1 種1、2 種101(ここまでが調整用。既定)、
//!                    3 種2、4 種3、5 種102、6 種4、7 種5、8 種103(確かめにだけ使う。--unseen-sf2 も渡す)
//!   --offsets        音の終わりの決め直し(`glaux_engine::offset_knee`)と、経路全体の最後の比べ(調査文書 13.32・13.33 節)。
//!                    手がかり 2 通り(以前の既定 L-4 と、純音にも対応した今の既定)× 終わりの決め方を、本番のパートの割り当てまで通す。
//!                    --groups の番号は 0 自分の曲(--project)、1 種1、2 種101、3 種1 を SoundFont で鳴らしたもの、
//!                    8 種1 のベースを正弦波にしたもの(ここまでが調整用)、4 種2、5 種6、6 種7、7 種104、9 種8、10 種9、
//!                    11 種105(確かめにだけ使う)。--unseen-sf2・--labels・--cache も渡す
//!   --pure-tone      倍音の無い音(正弦波のベースなど)を拍ごとに鳴らした 10 曲で、手がかり・終わりの決め方ごとに起こした音の数と、
//!                    手がかりごとの寄与を出す(調査文書 13.33 節)。--pure-dump DIR を付けると、調整用の曲とこの 10 曲の
//!                    候補ごとの手がかりを書き出す(--offsets と同じ --project・--unseen-sf2・--labels を渡す)
//!   --offset-save FILE  (--offsets と)調整用の曲すべてで学んだ終わりの重みを書き出す
//!   --points FILE    (--offsets と)曲・経路ごとの点を JSON で書き出す
//!   --cache DIR      (--self-metric と)曲ごとの音符と手がかりの置き場(既定 target/self-metric)。次からは使い回す
//!   --timbre         パートの音色の割り当てを測る: 曲全体から起こしたパートごとに、決まった音色と曲に合わせた音色のどちらが
//!                    正解のトラックの音源の 1 音に近いか、起こした曲全体の響きが元の曲に近いか(調査文書 13.25 節)
//!   --save DIR       組み立てた曲の音声(wav)と正解(json)を書き出す(聴いて確かめる用)
//!   --json FILE      曲ごとの結果を JSON で書き出す
//! ```
//!
//! 評価セットの形式: `.beats` は 1 行に「時刻 [拍の位置]」(位置 1 が小節頭。madmom などと同じ)、
//! `.lab` は「開始 終了 和音」(Harte の記法 C:maj / A:min7 / G:7/3、N は和音なし)、
//! `.key` は「C major」「A:minor」など 1 行。

use glaux_core::time::{TempoEvent, TempoMap, TimeSigEvent, PPQ};
use glaux_core::{
    chord, Clip, ClipContent, ClipId, Device, Note, NoteId, PluginSource, Project, Tick, Track,
    TrackId, TrackKind,
};
use glaux_engine::mir_eval::{self, ChordSpan, ChordVocab, NoteSpan};
use glaux_mcp::recon::{self, BeatMethod, ChordMethod, SkeletonOptions};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[path = "recon_eval/homomorphic.rs"]
mod homomorphic;
#[path = "recon_eval/offset_knee.rs"]
mod offset_knee;
#[path = "recon_eval/pure_tone.rs"]
mod pure_tone;
#[path = "recon_eval/self_metric.rs"]
mod self_metric;
#[path = "recon_eval/wobble.rs"]
mod wobble;

// ---- 乱数(再現できるように自前) ----------------------------------------

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }
    fn next(&mut self) -> u64 {
        // xorshift64*
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn f(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
    fn range(&mut self, a: f64, b: f64) -> f64 {
        a + (b - a) * self.f()
    }
    fn int(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
    fn chance(&mut self, p: f64) -> bool {
        self.f() < p
    }
    fn pick<'a, T>(&mut self, v: &'a [T]) -> &'a T {
        &v[self.int(v.len())]
    }
}

// ---- 正解 --------------------------------------------------------------

#[derive(Clone, Debug, serde::Serialize)]
struct Truth {
    beats: Vec<f64>,
    downbeats: Vec<f64>,
    beats_per_bar: Option<u32>,
    /// 調("C major" など)
    key: Option<String>,
    chords: Vec<ChordSpan>,
    tuning_cents: Option<f64>,
    /// 8 分の裏の位置(%)。8 分の裏が無ければ None
    swing_8th_pct: Option<f64>,
    /// 人の揺れがあるか
    human: Option<bool>,
}

impl Truth {
    /// 拍の間隔の中央値から求めたテンポ
    fn bpm(&self) -> Option<f64> {
        let mut ibi: Vec<f64> = self.beats.windows(2).map(|w| w[1] - w[0]).collect();
        if ibi.is_empty() {
            return None;
        }
        ibi.sort_by(f64::total_cmp);
        Some(60.0 / ibi[ibi.len() / 2])
    }
}

struct Case {
    name: String,
    /// 分類(集計の切り口)。"style:band" / "tempo:step" など
    tags: Vec<String>,
    frames: Vec<f32>,
    /// 左右の差((L − R) / 2。ステレオのときだけ。分離ツールにはステレオで渡す)
    side: Option<Vec<f32>>,
    sample_rate: f32,
    truth: Truth,
    /// パートごとの正解の音符(`--parts` のとき。曲そのものから起こして測る)
    parts: Vec<PartCase>,
    /// トラックごとの正解の音符(Glaux の曲のとき。楽器の見分けの答え合わせに使う)
    tracks: Vec<(String, Vec<NoteSpan>)>,
    /// 音程のあるトラック(ドラムのキットを除き、音符が 16 以上)の名前。トラック単位の採点の正解(`--tracks`)
    pitched: Vec<String>,
    /// 曲そのものと素材のフォルダ(`--timbre` の答え合わせで、正解のトラックの音源を 1 音だけ鳴らす。解析の入力には使わない)
    song: Option<(Project, PathBuf)>,
}

/// パート 1 つ(正解の音符)。
///
/// トラックごとに書き出した音(分離が完全にできたときの音)は持たない。実際には曲しか無いので、
/// それで測った点は使い方の再現にならず、いずれその点で満足してしまうため、評価に使うことを禁じている
/// (2026-10-15、ユーザーと決定。調査文書 13.12 節)。分けて起こす経路は、曲から分離ツールで分けた音で測る
struct PartCase {
    /// 鳴らした音源(調べる用)
    device: String,
    kind: recon::PartKind,
    truth: Vec<NoteSpan>,
}

// ---- 曲の組み立て ------------------------------------------------------

const NAMES: [&str; 12] = [
    "C", "Db", "D", "Eb", "E", "F", "F#", "G", "Ab", "A", "Bb", "B",
];

/// 調の中の和音(主音からの半音, 種類, 最低音〈根音からの半音。0 = 基本形〉)
type Deg = (u8, &'static str, u8);

/// 和音の進行と、調がはっきりするか(主和音を含み、主和音から始まる。vi から始まる進行などは
/// 平行調とも聞けるので、調の正解を付けない)
const MAJOR_PROGS: &[(&[Deg], bool)] = &[
    (&[(0, "", 0), (7, "", 0), (9, "m", 0), (5, "", 0)], true),
    (&[(0, "", 0), (9, "m", 0), (5, "", 0), (7, "", 0)], true),
    (&[(9, "m", 0), (5, "", 0), (0, "", 0), (7, "", 0)], false),
    (
        &[(2, "m7", 0), (7, "7", 0), (0, "maj7", 0), (0, "maj7", 0)],
        true,
    ),
    (&[(0, "", 0), (5, "", 0), (7, "", 0), (5, "", 0)], true),
    (
        &[(5, "maj7", 0), (7, "", 0), (4, "m7", 0), (9, "m", 0)],
        false,
    ),
    (&[(0, "", 0), (7, "", 4), (9, "m", 0), (0, "", 7)], true),
    (&[(0, "", 0), (10, "", 0), (5, "", 0), (0, "", 0)], false),
    (&[(5, "", 0), (7, "", 0), (4, "m", 0), (9, "m", 0)], false),
    (&[(0, "", 0), (4, "m", 0), (5, "", 0), (7, "sus4", 0)], true),
];

const MINOR_PROGS: &[(&[Deg], bool)] = &[
    (&[(0, "m", 0), (8, "", 0), (3, "", 0), (10, "", 0)], false),
    (&[(0, "m", 0), (5, "m", 0), (7, "", 0), (0, "m", 0)], true),
    (&[(0, "m", 0), (10, "", 0), (8, "", 0), (7, "", 0)], true),
    (&[(8, "", 0), (10, "", 0), (0, "m", 0), (0, "m", 0)], false),
    (
        &[(0, "m7", 0), (5, "m7", 0), (10, "7", 0), (3, "maj7", 0)],
        false,
    ),
    (&[(0, "m", 0), (7, "7", 11), (0, "m", 3), (5, "m", 0)], true),
];

/// 和音の記号と、鳴らすピッチクラス(根音から)と最低音のピッチクラス
fn realize(tonic: u8, d: Deg) -> (String, Vec<u8>, u8) {
    let root = (tonic + d.0) % 12;
    let bass = (root + d.2) % 12;
    let mut name = format!("{}{}", NAMES[root as usize], d.1);
    if d.2 != 0 {
        name = format!("{name}/{}", NAMES[bass as usize]);
    }
    let c = chord::parse(&name)
        .ok()
        .flatten()
        .unwrap_or_else(|| panic!("読めない和音: {name}"));
    (c.name.clone(), c.pitch_classes(), bass)
}

fn note(pos: i64, dur: i64, pitch: i32, vel: i32) -> Note {
    Note {
        locked: false,
        id: NoteId::new(),
        pos: Tick(pos.max(0) as u64),
        dur: Tick(dur.max(30) as u64),
        pitch: pitch.clamp(0, 127) as u8,
        vel: vel.clamp(1, 127) as u8,
        articulation: Default::default(),
        pitch_curve: vec![],
        glide_ms: None,
        vibrato: None,
        volume_curve: vec![],
        brightness_curve: vec![],
        condition: None,
    }
}

/// 音源の決め方(内蔵か SoundFont か)
#[derive(Clone, Copy)]
enum Voice {
    Drums,
    Bass,
    Comp,
    Pad,
    Lead,
    Piano,
}

fn device(v: Voice, sf2: Option<&str>, rng: &mut Rng, electro: bool) -> Device {
    use glaux_core::ParamValue as P;
    if let Some(sf) = sf2 {
        let (bank, preset) = match v {
            Voice::Drums => (128, 0),
            Voice::Bass => (0, *rng.pick(&[33u16, 34, 38])),
            Voice::Comp => (0, *rng.pick(&[25u16, 27, 4, 0])),
            Voice::Pad => (0, *rng.pick(&[48u16, 49, 89, 19])),
            Voice::Lead => (0, *rng.pick(&[73u16, 65, 80, 56])),
            Voice::Piano => (0, *rng.pick(&[0u16, 1, 4])),
        };
        return Device {
            source: PluginSource::Sf2 {
                soundfont: sf.to_owned(),
                bank,
                preset,
            },
            params: Default::default(),
        };
    }
    let mut d;
    match v {
        Voice::Drums => {
            d = Device::builtin("drum");
            let kit = if electro {
                *rng.pick(&["808", "909"])
            } else {
                *rng.pick(&["modern", "909"])
            };
            d.params.insert("kit".into(), P::Enum(kit.into()));
        }
        Voice::Bass => {
            d = Device::builtin("subtractive");
            d.params.insert(
                "waveform".into(),
                P::Enum((*rng.pick(&["saw", "square"])).into()),
            );
            d.params
                .insert("cutoff".into(), P::Float(rng.range(400.0, 1500.0)));
            d.params.insert("release".into(), P::Float(0.08));
        }
        Voice::Comp => {
            d = Device::builtin(*rng.pick(&["pluck", "fm", "additive"]));
        }
        Voice::Pad => {
            d = Device::builtin("subtractive");
            d.params.insert("waveform".into(), P::Enum("saw".into()));
            d.params
                .insert("cutoff".into(), P::Float(rng.range(1500.0, 4000.0)));
            d.params
                .insert("attack".into(), P::Float(rng.range(0.1, 0.4)));
            d.params.insert("release".into(), P::Float(0.6));
            d.params.insert("unison".into(), P::Int(3));
        }
        Voice::Lead => {
            d = Device::builtin(*rng.pick(&["subtractive", "fm", "wavetable"]));
        }
        Voice::Piano => {
            d = Device::builtin(*rng.pick(&["fm", "additive", "pluck"]));
        }
    }
    d
}

fn track(name: &str, dev: Device, notes: Vec<Note>, end: u64, volume_db: f32) -> Track {
    let mut t = Track::new(TrackId::new(), name, TrackKind::Midi);
    t.device = Some(dev);
    t.volume_db = volume_db;
    let mut clip = Clip::new_midi(ClipId::new(), name, Tick(0), Tick(end));
    if let ClipContent::Midi { notes: n, .. } = &mut clip.content {
        *n = notes;
        n.sort_by_key(|x| (x.pos, x.pitch));
    }
    t.clips.push(clip);
    t
}

/// 組み立てた曲と、tick で書いた正解
struct Song {
    project: Project,
    tags: Vec<String>,
    bpb: u32,
    bars: u32,
    /// 調(はっきりしない進行なら None)
    key: Option<chord::Key>,
    /// (開始 tick, 終了 tick, 記号)
    chords: Vec<(u64, u64, String)>,
    swing: f64,
    human: bool,
}

fn make_song(rng: &mut Rng, sf2: Option<&str>) -> Song {
    let mut tags = Vec::new();
    let style = *rng.pick(&["band", "band", "piano", "electro"]);
    tags.push(format!("style:{style}"));
    tags.push(format!(
        "sound:{}",
        if sf2.is_some() { "sf2" } else { "builtin" }
    ));
    let bpb: u32 = if rng.chance(0.25) { 3 } else { 4 };
    tags.push(format!("meter:{bpb}"));
    let bars: u32 = 24;
    let bar_ticks = bpb as u64 * PPQ;
    let end = bars as u64 * bar_ticks;
    let minor = rng.chance(0.35);
    let tonic = rng.int(12) as u8;
    let key = chord::Key { tonic, minor };
    tags.push(format!("mode:{}", if minor { "minor" } else { "major" }));

    // テンポ
    let bpm = match style {
        "electro" => rng.range(110.0, 140.0),
        "piano" => rng.range(66.0, 110.0),
        _ => rng.range(80.0, 150.0),
    };
    let kind = *rng.pick(&["const", "const", "const", "step", "rit", "drift"]);
    tags.push(format!("tempo:{kind}"));
    let mut events = vec![TempoEvent { tick: Tick(0), bpm }];
    match kind {
        "step" => {
            let f = if rng.chance(0.5) { 1.0 } else { -1.0 } * rng.range(0.08, 0.2);
            events.push(TempoEvent {
                tick: Tick(16 * bar_ticks),
                bpm: bpm * (1.0 + f),
            });
        }
        "rit" => {
            // 最後の 4 小節で 25% まで遅く(拍ごと)
            let from = (bars - 4) as u64 * bpb as u64;
            let n = 4 * bpb as u64;
            for k in 0..n {
                events.push(TempoEvent {
                    tick: Tick((from + k) * PPQ),
                    bpm: bpm * (1.0 - 0.25 * (k + 1) as f64 / n as f64),
                });
            }
        }
        "drift" => {
            for b in 1..bars {
                events.push(TempoEvent {
                    tick: Tick(b as u64 * bar_ticks),
                    bpm: bpm * (1.0 + rng.range(-0.03, 0.03)),
                });
            }
        }
        _ => {}
    }
    let human = rng.chance(0.4);
    if human {
        tags.push("timing:human".into());
    }

    // 和音: A(8 小節)B(8)A(8)。1 小節に 1 つか、4 拍子なら 2 つ
    let progs = if minor { MINOR_PROGS } else { MAJOR_PROGS };
    let (pa, clear_a) = *rng.pick(progs);
    let (pb, clear_b) = *rng.pick(progs);
    let clear_key = clear_a && clear_b;
    if !clear_key {
        tags.push("key:ambiguous".into());
    }
    let per_bar: u64 = if bpb == 4 && rng.chance(0.3) { 2 } else { 1 };
    let span = bar_ticks / per_bar;
    let mut chords: Vec<(u64, u64, String, Vec<u8>, u8)> = Vec::new();
    for i in 0..(bars as u64 * per_bar) {
        let bar = i / per_bar;
        let prog = if (8..16).contains(&bar) { pb } else { pa };
        let d = prog[(i % 4) as usize];
        let (name, pcs, bass) = realize(tonic, d);
        chords.push((i * span, (i + 1) * span, name, pcs, bass));
    }

    let jit = |rng: &mut Rng| -> i64 {
        if human {
            (rng.range(-1.0, 1.0) * 0.025 * PPQ as f64) as i64
        } else {
            0
        }
    };
    let vel = |rng: &mut Rng, v: i32| -> i32 { v + (rng.range(-10.0, 10.0) as i32) };

    let mut tracks = Vec::new();
    let electro = style == "electro";
    let pc_near = |pc: u8, lo: i32| -> i32 { lo + ((pc as i32 - lo).rem_euclid(12)) };

    // ドラム(ピアノの曲には無い。バンドは 4 小節目から入ることがある)
    if style != "piano" {
        let enter = if rng.chance(0.3) { 4u64 } else { 0 };
        let sixteenth_hats = rng.chance(0.4);
        let mut ns = Vec::new();
        for bar in enter..bars as u64 {
            let b0 = bar * bar_ticks;
            let fill = bar % 8 == 7;
            for beat in 0..bpb as u64 {
                let t = b0 + beat * PPQ;
                let kick = if bpb == 4 {
                    beat == 0 || beat == 2 || (electro && true)
                } else {
                    beat == 0
                };
                if kick {
                    ns.push(note(t as i64 + jit(rng), 240, 36, vel(rng, 110)));
                }
                let snare = if bpb == 4 {
                    beat == 1 || beat == 3
                } else {
                    beat != 0
                };
                if snare && !(fill && beat == bpb as u64 - 1) {
                    let v = if bpb == 3 { 70 } else { 105 };
                    ns.push(note(
                        t as i64 + jit(rng),
                        240,
                        if electro { 39 } else { 38 },
                        vel(rng, v),
                    ));
                }
                let subdiv = if sixteenth_hats { 4 } else { 2 };
                for s in 0..subdiv {
                    let ht = t + s * PPQ / subdiv;
                    let v = if s == 0 { 85 } else { 60 };
                    ns.push(note(ht as i64 + jit(rng), 120, 42, vel(rng, v)));
                }
            }
            if fill {
                let t = b0 + (bpb as u64 - 1) * PPQ;
                for s in 0..4 {
                    ns.push(note(
                        (t + s * PPQ / 4) as i64 + jit(rng),
                        120,
                        38,
                        vel(rng, 80 + s as i32 * 10),
                    ));
                }
            }
            if bar % 8 == 0 && bar > 0 {
                ns.push(note(b0 as i64, PPQ as i64 * 2, 49, 100));
            }
        }
        tracks.push(track(
            "Drums",
            device(Voice::Drums, sf2, rng, electro),
            ns,
            end,
            -4.0,
        ));
    }

    // ベース
    {
        let mut ns = Vec::new();
        let eighths = electro || rng.chance(0.4);
        for (s, e, _, pcs, bass) in &chords {
            let root = pc_near(*bass, 33);
            let step = if eighths { PPQ / 2 } else { PPQ };
            let mut t = *s;
            let mut k = 0;
            while t < *e {
                // たまに 5 度
                let p = if !eighths && k % 4 == 2 && rng.chance(0.3) {
                    pc_near((pcs[0] + 7) % 12, root)
                } else {
                    root
                };
                ns.push(note(
                    t as i64 + jit(rng),
                    step as i64 - 40,
                    p,
                    vel(rng, 100),
                ));
                t += step;
                k += 1;
            }
        }
        let v = if style == "piano" {
            Voice::Piano
        } else {
            Voice::Bass
        };
        tracks.push(track("Bass", device(v, sf2, rng, electro), ns, end, -3.0));
    }

    // 和音(刻む・伸ばす・分散のどれか)
    {
        let pattern = *rng.pick(&["stab", "sustain", "arp"]);
        let mut ns = Vec::new();
        for (s, e, _, pcs, _) in &chords {
            let mut voicing: Vec<i32> = pcs.iter().map(|&pc| pc_near(pc, 55)).collect();
            voicing.sort();
            match pattern {
                "sustain" => {
                    for &p in &voicing {
                        ns.push(note(
                            *s as i64 + jit(rng),
                            (*e - *s) as i64 - 20,
                            p,
                            vel(rng, 80),
                        ));
                    }
                }
                "stab" => {
                    let mut t = *s;
                    while t < *e {
                        for &p in &voicing {
                            ns.push(note(t as i64 + jit(rng), PPQ as i64 / 2, p, vel(rng, 85)));
                        }
                        t += PPQ;
                    }
                }
                _ => {
                    let mut t = *s;
                    let mut k = 0;
                    while t < *e {
                        let p = voicing[k % voicing.len()]
                            + if (k / voicing.len()) % 2 == 1 { 12 } else { 0 };
                        ns.push(note(t as i64 + jit(rng), PPQ as i64 / 2, p, vel(rng, 80)));
                        t += PPQ / 2;
                        k += 1;
                    }
                }
            }
        }
        let v = if style == "piano" {
            Voice::Piano
        } else if pattern == "sustain" {
            Voice::Pad
        } else {
            Voice::Comp
        };
        tracks.push(track("Chords", device(v, sf2, rng, electro), ns, end, -6.0));
    }

    // 旋律(拍頭は和音の音、ほかは音階の音を順次進行で)
    if style != "piano" || rng.chance(0.5) {
        let scale =
            glaux_core::harmony::scale_pitch_classes(tonic, if minor { "minor" } else { "major" });
        let mut ns = Vec::new();
        let mut cur = pc_near(tonic, 67);
        let mut t = 0u64;
        while t < end {
            let (_, _, _, pcs, _) = chords
                .iter()
                .find(|c| c.0 <= t && t < c.1)
                .expect("和音の範囲");
            let on_beat = t.is_multiple_of(PPQ);
            let len = if rng.chance(0.5) { PPQ } else { PPQ / 2 };
            if rng.chance(0.15) {
                t += len;
                continue;
            }
            let target = if on_beat {
                let pc = *rng.pick(pcs);
                pc_near(pc, cur - 6)
            } else {
                let dir = if rng.chance(0.5) { 1 } else { -1 };
                let mut p = cur + dir;
                while !scale.contains(&((p.rem_euclid(12)) as u8)) {
                    p += dir;
                }
                p
            };
            cur = target.clamp(62, 84);
            ns.push(note(
                t as i64 + jit(rng),
                len as i64 - 30,
                cur,
                vel(rng, 95),
            ));
            t += len;
        }
        tracks.push(track(
            "Lead",
            device(Voice::Lead, sf2, rng, electro),
            ns,
            end,
            -5.0,
        ));
    }

    // ハネ(8 分の裏を遅らせる。16 分のハットの曲には付けない)
    let swing = if style != "piano" && rng.chance(0.3) {
        rng.range(0.56, 0.68)
    } else {
        0.5
    };
    if swing > 0.5 {
        tags.push("groove:swing".into());
        let q = PPQ as i64;
        for t in tracks.iter_mut() {
            for c in t.clips.iter_mut() {
                if let ClipContent::Midi { notes, .. } = &mut c.content {
                    for n in notes.iter_mut() {
                        let r = n.pos.0 as i64 % q;
                        if (r - q / 2).abs() < q / 8 {
                            n.pos =
                                Tick((n.pos.0 as i64 + ((swing - 0.5) * q as f64) as i64) as u64);
                            n.dur =
                                Tick(n.dur.0.min((q as f64 * (1.0 - swing)) as u64 - 20).max(30));
                        } else if r == q / 4 || r == 3 * q / 4 {
                            // 16 分の裏は消す(ハネた 8 分と重ならないように)
                            n.vel = 1;
                        }
                    }
                    notes.retain(|n| n.vel > 1);
                }
            }
        }
    }

    let q = PPQ as i64;
    let has_offbeat = tracks.iter().any(|t| {
        t.clips.iter().any(|c| match &c.content {
            ClipContent::Midi { notes, .. } => notes.iter().any(|n| {
                let r = (n.pos.0 as i64 % q - q / 2).abs();
                r < q / 8
                    || (swing > 0.5
                        && (n.pos.0 as i64 % q - (swing * q as f64) as i64).abs() < q / 8)
            }),
            _ => false,
        })
    });

    let mut project = Project::new("eval");
    project.tempo_map = TempoMap::new(events).expect("テンポ");
    project.time_sig_map = vec![TimeSigEvent::new(Tick(0), bpb as u8, 4)];
    project.tracks = tracks;
    Song {
        project,
        tags,
        bpb,
        bars,
        key: clear_key.then_some(key),
        swing: if has_offbeat { swing } else { -1.0 },
        human,
        chords: chords
            .into_iter()
            .map(|(s, e, n, _, _)| (s, e, n))
            .collect(),
    }
}

/// `frames` を `cents` だけ高く(速く)する。返り値は (音, 時刻の倍率)
fn shift_tuning(frames: &[f32], cents: f64) -> (Vec<f32>, f64) {
    let r = 2f64.powf(cents / 1200.0);
    let n = ((frames.len() - 1) as f64 / r) as usize;
    let out = (0..n)
        .map(|i| {
            let x = i as f64 * r;
            let k = x as usize;
            let t = (x - k as f64) as f32;
            frames[k] * (1.0 - t) + frames[(k + 1).min(frames.len() - 1)] * t
        })
        .collect();
    (out, 1.0 / r)
}

/// 自動生成の曲の種類
#[derive(Clone, Copy, PartialEq, Eq)]
enum Style {
    /// バンド・ピアノ・電子音楽の普通の曲([`make_song`])
    Plain,
    /// ウォブル・激しい変調の電子音楽([`wobble::make_wobble_song`])
    Wobble,
    /// `Plain` と同じ曲の、ベース(3 曲に 1 曲は旋律も)を倍音の無い正弦波で鳴らしたもの。
    /// 重みの学習と調整にだけ使う([`pure_tone`])
    Sine,
}

fn synth_case(style: Style, i: usize, seed: u64, sf2: Option<&Path>, with_parts: bool) -> Case {
    let mut rng = Rng::new(seed * 1000 + i as u64);
    let sf2_name = sf2
        .and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().into_owned());
    let (song, named) = match style {
        Style::Plain | Style::Sine => (
            {
                let mut song = make_song(&mut rng, sf2_name.as_deref());
                if style == Style::Sine {
                    pure_tone::use_sines(&mut song.project, i, seed);
                }
                song
            },
            vec![
                ("Lead", recon::PartKind::Melody),
                ("Bass", recon::PartKind::Bass),
                ("Chords", recon::PartKind::Poly),
                ("Drums", recon::PartKind::Drums),
            ],
        ),
        Style::Wobble => {
            let (song, mut named) = wobble::make_wobble_song(&mut rng);
            named.extend([
                ("Kick", recon::PartKind::Drums),
                ("Drums", recon::PartKind::Drums),
            ]);
            (song, named)
        }
    };
    let mut bank = glaux_engine::data::SampleBank::default();
    if let Some(dir) = sf2.and_then(|p| p.parent()) {
        bank = bank.with_sf2_dir(dir);
    }
    // SoundFont を読み込む(読まないと、SoundFont の音色は内蔵の subtractive で代わりに鳴る。
    // 2026-10-15 まではこれが無く、「GM の SoundFont で鳴らした曲」は実際には subtractive で鳴っていた)
    bank.sync(&song.project, std::path::Path::new("."));
    let sr = 48_000.0;
    let stereo = glaux_engine::export::render_project(&song.project, sr, &bank).expect("書き出し");
    let mut frames: Vec<f32> = stereo.chunks(2).map(|c| (c[0] + c[1]) * 0.5).collect();
    let mut side: Vec<f32> = stereo.chunks(2).map(|c| (c[0] - c[1]) * 0.5).collect();
    let mut tags = song.tags.clone();

    // 冒頭の無音
    let lead = if rng.chance(0.5) {
        rng.range(0.2, 1.5)
    } else {
        0.0
    };
    let pad = (lead * sr) as usize;
    if pad > 0 {
        let mut v = vec![0.0; pad];
        v.extend_from_slice(&frames);
        frames = v;
        let mut v = vec![0.0; pad];
        v.extend_from_slice(&side);
        side = v;
    }
    // チューニングのずれ
    let cents = if rng.chance(0.35) {
        tags.push("tuning:off".into());
        rng.range(-40.0, 40.0)
    } else {
        0.0
    };
    let side = if cents != 0.0 {
        shift_tuning(&side, cents).0
    } else {
        side
    };
    let (frames, scale) = if cents != 0.0 {
        shift_tuning(&frames, cents)
    } else {
        (frames, 1.0)
    };

    let tm = &song.project.tempo_map;
    let sec = |tick: u64| (tm.tick_to_seconds(Tick(tick)) + lead) * scale;
    // パートごとの正解の音符
    let mut parts = Vec::new();
    if with_parts {
        for (name, kind) in named {
            let Some(track) = song.project.tracks.iter().find(|t| t.name == name) else {
                continue;
            };
            let truth = track
                .clips
                .iter()
                .flat_map(|c| c.notes().unwrap_or(&[]).iter().map(move |n| (c.start.0, n)))
                .map(|(base, n)| NoteSpan {
                    onset: sec(base + n.pos.0),
                    offset: sec(base + n.pos.0 + n.dur.0),
                    pitch: n.pitch,
                })
                .collect();
            let device = match track.device.as_ref().map(|d| &d.source) {
                Some(glaux_core::PluginSource::Builtin { name }) => name.clone(),
                Some(glaux_core::PluginSource::Sf2 { preset, .. }) => format!("sf2:{preset}"),
                _ => String::new(),
            };
            parts.push(PartCase {
                device,
                kind,
                truth,
            });
        }
    }
    let mut beats = Vec::new();
    let mut downbeats = Vec::new();
    for b in 0..(song.bars * song.bpb) as u64 {
        let t = sec(b * PPQ);
        beats.push(t);
        if b % song.bpb as u64 == 0 {
            downbeats.push(t);
        }
    }
    let chords = song
        .chords
        .iter()
        .map(|(s, e, n)| ChordSpan {
            start: sec(*s),
            end: sec(*e),
            symbol: n.clone(),
        })
        .collect();
    Case {
        name: match style {
            Style::Plain => format!("synth-{i:02}"),
            Style::Sine => format!("sine-{i:02}"),
            Style::Wobble => format!("wobble-{i:02}"),
        },
        tags,
        frames,
        side: Some(side),
        tracks: Vec::new(),
        pitched: Vec::new(),
        song: Some((song.project.clone(), PathBuf::from("."))),
        sample_rate: sr as f32,
        truth: Truth {
            beats,
            downbeats,
            beats_per_bar: Some(song.bpb),
            key: song.key.map(|k| {
                format!(
                    "{} {}",
                    NAMES[k.tonic as usize],
                    if k.minor { "minor" } else { "major" }
                )
            }),
            chords,
            tuning_cents: Some(cents),
            swing_8th_pct: (song.swing > 0.0).then_some(song.swing * 100.0),
            human: Some(song.human),
        },
        parts,
    }
}

// ---- Glaux の曲 -----------------------------------------------------------

/// Glaux の曲を書き出して、曲の中身を正解にした評価の材料にする
fn project_case(dir: &Path, with_parts: bool) -> Result<Case, String> {
    use recon::PartKind;
    let json = std::fs::read_to_string(dir.join("project.json")).map_err(|e| e.to_string())?;
    let project = Project::from_json(&json).map_err(|e| e.to_string())?;
    let name = dir
        .file_stem()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "project".into());
    let mut bank =
        glaux_engine::data::SampleBank::default().with_sf2_dir(glaux_engine::sf2::default_dir());
    bank.sync(&project, dir);
    let sr = 48_000.0f32;
    let st = glaux_engine::export::render_project(&project, sr as f64, &bank)
        .map_err(|e| e.to_string())?;
    let frames: Vec<f32> = st.chunks(2).map(|c| (c[0] + c[1]) * 0.5).collect();
    let side: Vec<f32> = st.chunks(2).map(|c| (c[0] - c[1]) * 0.5).collect();
    let tm = &project.tempo_map;
    let sec = |tick: u64| tm.tick_to_seconds(Tick(tick));

    // 鳴るトラック(ミュート・ソロを反映)と、その鳴る音符(ループの繰り返しを含む、曲の中の tick)
    let any_solo = project.tracks.iter().any(|t| t.solo);
    let audible = |t: &Track| !t.mute && (!any_solo || t.solo) && !t.reference;
    let notes_of = |t: &Track| -> Vec<(u64, u64, u8)> {
        t.clips
            .iter()
            .flat_map(|c| {
                c.playback_notes()
                    .into_iter()
                    .map(move |n| (c.start.0 + n.pos.0, c.start.0 + n.pos.0 + n.dur.0, n.pitch))
            })
            .collect()
    };
    let end_tick = project
        .tracks
        .iter()
        .flat_map(|t| t.clips.iter().map(|c| c.start.0 + c.length.0))
        .max()
        .unwrap_or(0);

    // 拍・小節頭(拍子の分母に合わせた拍)
    let mut beats = Vec::new();
    let mut downbeats = Vec::new();
    let mut bpb_seen = Vec::new();
    for (start, len) in glaux_core::arrange::bar_grid(&project, end_tick) {
        if start >= end_tick {
            break;
        }
        let den = project
            .time_sig_map
            .iter()
            .filter(|s| s.tick.0 <= start)
            .max_by_key(|s| s.tick.0)
            .map_or(4, |s| s.den as u64);
        let beat = 4 * PPQ / den.max(1);
        let n = (len / beat).max(1);
        bpb_seen.push(n as u32);
        downbeats.push(sec(start));
        for k in 0..n {
            beats.push(sec(start + k * beat));
        }
    }
    bpb_seen.dedup();
    // 調・和音: 曲の音符から(ドラムは除く)
    let harmony = glaux_core::harmony::analyze(&project, None, None);
    let bars = glaux_core::arrange::bar_grid(&project, end_tick);
    let chords = harmony
        .chords
        .iter()
        .filter_map(|c| {
            let (start, len) = *bars.get(c.bar.checked_sub(1)?)?;
            Some(ChordSpan {
                start: sec(start),
                end: sec(start + len),
                symbol: if c.chord == "N.C." {
                    "N".into()
                } else {
                    c.chord.clone()
                },
            })
        })
        .collect();

    // パートの正解: ドラムのトラックはまとめて 1 つ、ほかはトラックごと(音符が少ないもの〈効果音など〉は除く)。
    // 重なる音が 2 割を超えれば和音、そうでなければ音の高さの中央値で旋律かベースか
    let mut parts = Vec::new();
    if with_parts {
        let is_bus = |t: &Track| t.kind == TrackKind::Bus;
        let is_drum = |t: &Track| t.device.as_ref().is_some_and(|d| d.source.is_drum_kit());
        let mut groups: Vec<(String, PartKind, Vec<TrackId>)> = Vec::new();
        let drums: Vec<TrackId> = project
            .tracks
            .iter()
            .filter(|t| audible(t) && is_drum(t))
            .map(|t| t.id.clone())
            .collect();
        if !drums.is_empty() {
            groups.push(("Drums".into(), PartKind::Drums, drums));
        }
        for t in project
            .tracks
            .iter()
            .filter(|t| audible(t) && !is_drum(t) && !is_bus(t) && t.kind == TrackKind::Midi)
        {
            let mut ns = notes_of(t);
            if ns.len() < 16 {
                continue;
            }
            ns.sort();
            let overlap =
                ns.windows(2).filter(|w| w[1].0 + 30 < w[0].1).count() as f64 / ns.len() as f64;
            let mut pitches: Vec<u8> = ns.iter().map(|n| n.2).collect();
            pitches.sort();
            let kind = if overlap > 0.2 {
                PartKind::Poly
            } else if pitches[pitches.len() / 2] < 52 {
                PartKind::Bass
            } else {
                PartKind::Melody
            };
            groups.push((t.name.clone(), kind, vec![t.id.clone()]));
        }
        for (pname, kind, ids) in groups {
            let truth: Vec<NoteSpan> = project
                .tracks
                .iter()
                .filter(|t| ids.contains(&t.id))
                .flat_map(notes_of)
                .map(|(a, b, p)| NoteSpan {
                    onset: sec(a),
                    offset: sec(b),
                    pitch: p,
                })
                .collect();
            let device = project
                .tracks
                .iter()
                .find(|t| t.id == ids[0])
                .and_then(|t| t.device.as_ref())
                .map(|d| match &d.source {
                    PluginSource::Builtin { name } => name.clone(),
                    PluginSource::Sf2 { preset, .. } => format!("sf2:{preset}"),
                    _ => "plugin".into(),
                })
                .unwrap_or_default();
            eprintln!("  パート {pname}: {kind:?}・音符 {}", truth.len());
            parts.push(PartCase {
                device,
                kind,
                truth,
            });
        }
    }
    // 音程のあるトラック(ドラムのキットを除き、音符が 16 以上。効果音に近いトラックも含む)
    let pitched: Vec<String> = project
        .tracks
        .iter()
        .filter(|t| {
            audible(t)
                && t.kind == TrackKind::Midi
                && !t.device.as_ref().is_some_and(|d| d.source.is_drum_kit())
                && notes_of(t).len() >= 16
        })
        .map(|t| t.name.clone())
        .collect();
    // トラックごとの正解の音符(鳴るトラックすべて)
    let tracks: Vec<(String, Vec<NoteSpan>)> = project
        .tracks
        .iter()
        .filter(|t| audible(t) && t.kind == TrackKind::Midi)
        .map(|t| {
            (
                t.name.clone(),
                notes_of(t)
                    .into_iter()
                    .map(|(a, b, p)| NoteSpan {
                        onset: sec(a),
                        offset: sec(b),
                        pitch: p,
                    })
                    .collect(),
            )
        })
        .collect();
    Ok(Case {
        tracks,
        pitched,
        song: Some((project.clone(), dir.to_path_buf())),
        tags: vec!["sound:project".into(), format!("song:{name}")],
        name,
        frames,
        side: Some(side),
        sample_rate: sr,
        truth: Truth {
            beats,
            downbeats,
            beats_per_bar: (bpb_seen.len() == 1).then(|| bpb_seen[0]),
            key: harmony.key.map(|k| k.name),
            chords,
            tuning_cents: Some(0.0),
            swing_8th_pct: None,
            human: None,
        },
        parts,
    })
}

/// 16 bit のモノラルの wav を書き出す
fn write_wav(path: &Path, frames: &[f32], sr: f32) {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: sr as u32,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    if let Ok(mut w) = hound::WavWriter::create(path, spec) {
        for &x in frames {
            w.write_sample((x.clamp(-1.0, 1.0) * 32767.0) as i16).ok();
        }
        w.finalize().ok();
    }
}

// ---- 実在の録音の評価セット ----------------------------------------------

/// Harte の記法(C:maj7 / A:min / G:7/3 / N / X)を Glaux の記号へ。X(分からない)は None
fn harte_to_symbol(label: &str) -> Option<String> {
    let l = label.trim();
    if l == "N" {
        return Some("N".into());
    }
    if l == "X" || l.is_empty() {
        return None;
    }
    let (body, bass) = match l.split_once('/') {
        Some((b, s)) => (b, Some(s)),
        None => (l, None),
    };
    let (root, quality) = match body.split_once(':') {
        Some((r, q)) => (r, q),
        None => (body, "maj"),
    };
    // 括弧の追加音(C:maj(9))は落とす
    let quality = quality.split('(').next().unwrap_or("");
    let q = match quality {
        "" | "maj" => "",
        "min" => "m",
        "7" => "7",
        "maj7" => "maj7",
        "min7" => "m7",
        "dim" => "dim",
        "aug" => "aug",
        "sus4" => "sus4",
        "sus2" => "sus2",
        "hdim7" => "m7b5",
        "dim7" => "dim7",
        "maj6" => "6",
        "min6" => "m6",
        "9" => "9",
        "maj9" => "maj9",
        "min9" => "m9",
        "minmaj7" => "mMaj7",
        "1" | "5" => "5",
        _ => return None,
    };
    let (rpc, _) = chord::parse_pitch_class(root)?;
    let mut s = format!("{}{q}", NAMES[rpc as usize]);
    if let Some(b) = bass {
        let flats = b.matches('b').count() as i32;
        let sharps = b.matches('#').count() as i32;
        let deg: usize = b.trim_matches(|c| c == 'b' || c == '#').parse().ok()?;
        let steps: [i32; 10] = [0, 0, 2, 4, 5, 7, 9, 11, 12, 14];
        let iv = *steps.get(deg)? - flats + sharps;
        if iv.rem_euclid(12) != 0 {
            s = format!("{s}/{}", NAMES[((rpc as i32 + iv).rem_euclid(12)) as usize]);
        }
    }
    Some(s)
}

fn dataset_cases(dir: &Path) -> Vec<Case> {
    let mut out = Vec::new();
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|r| r.filter_map(|e| e.ok().map(|e| e.path())).collect())
        .unwrap_or_default();
    files.sort();
    for p in files {
        let ext = p
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        if !["wav", "mp3", "flac", "ogg", "m4a"].contains(&ext.as_str()) {
            continue;
        }
        let stem = p.with_extension("");
        let read = |e: &str| std::fs::read_to_string(stem.with_extension(e)).ok();
        let mut beats = Vec::new();
        let mut downbeats = Vec::new();
        let mut has_pos = false;
        if let Some(t) = read("beats") {
            for line in t.lines() {
                let mut it = line.split_whitespace();
                let Some(time) = it.next().and_then(|x| x.parse::<f64>().ok()) else {
                    continue;
                };
                beats.push(time);
                if let Some(pos) = it.next().and_then(|x| x.parse::<f64>().ok()) {
                    has_pos = true;
                    if pos == 1.0 {
                        downbeats.push(time);
                    }
                }
            }
        }
        let mut chords = Vec::new();
        if let Some(t) = read("lab") {
            for line in t.lines() {
                let v: Vec<&str> = line.split_whitespace().collect();
                if v.len() < 3 {
                    continue;
                }
                let (Ok(s), Ok(e)) = (v[0].parse::<f64>(), v[1].parse::<f64>()) else {
                    continue;
                };
                if let Some(sym) = harte_to_symbol(v[2]) {
                    chords.push(ChordSpan {
                        start: s,
                        end: e,
                        symbol: sym,
                    });
                }
            }
        }
        let key = read("key").and_then(|t| {
            let t = t
                .trim()
                .replace(':', " ")
                .replace("min", "minor")
                .replace("maj", "major");
            let t = t.replace("minoror", "minor").replace("majoror", "major");
            chord::Key::parse(&t).map(|k| {
                format!(
                    "{} {}",
                    NAMES[k.tonic as usize],
                    if k.minor { "minor" } else { "major" }
                )
            })
        });
        let sound = match glaux_mcp::sound::load_file(&p) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("読めません: {e}");
                continue;
            }
        };
        let bpb = if has_pos && downbeats.len() >= 2 {
            let n = beats
                .iter()
                .filter(|&&b| b >= downbeats[0] && b < downbeats[1])
                .count();
            Some(n as u32)
        } else {
            None
        };
        out.push(Case {
            name: stem
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            tags: vec!["set:dataset".into()],
            frames: sound.frames,
            side: None,
            tracks: Vec::new(),
            pitched: Vec::new(),
            song: None,
            sample_rate: sound.sample_rate,
            truth: Truth {
                beats,
                downbeats: if has_pos { downbeats } else { Vec::new() },
                beats_per_bar: bpb,
                key,
                chords,
                tuning_cents: None,
                swing_8th_pct: None,
                human: None,
            },
            parts: Vec::new(),
        });
    }
    out
}

// ---- 評価 --------------------------------------------------------------

#[derive(Clone, Debug, Default, serde::Serialize)]
struct Scores {
    beat_f: Option<f64>,
    downbeat_f: Option<f64>,
    tempo_acc1: Option<f64>,
    tempo_acc2: Option<f64>,
    /// テンポの並びから作った格子の拍の F 値(曲の格子として使えるか)
    grid_f: Option<f64>,
    meter: Option<f64>,
    key: Option<f64>,
    chord_root: Option<f64>,
    chord_majmin: Option<f64>,
    chord_majmin_inv: Option<f64>,
    chord_sevenths: Option<f64>,
    tuning_err_cents: Option<f64>,
    /// 8 分の裏の位置の誤差(% ポイント)
    swing_err: Option<f64>,
    /// 打ち込みか人の演奏かの見分けが合ったか
    human_ok: Option<f64>,
    /// 格子を曲に写したとき、正解の最初の小節頭が 1 小節目の頭(±70ms)に来たか(評価用の曲に弱起は無い)
    bar1_ok: Option<f64>,
}

const METRICS: [&str; 15] = [
    "beat_f",
    "downbeat_f",
    "tempo_acc1",
    "tempo_acc2",
    "grid_f",
    "meter",
    "key",
    "chord_root",
    "chord_majmin",
    "chord_majmin_inv",
    "chord_sevenths",
    "tuning_err_cents",
    "swing_err",
    "human_ok",
    "bar1_ok",
];

impl Scores {
    fn get(&self, m: &str) -> Option<f64> {
        match m {
            "beat_f" => self.beat_f,
            "downbeat_f" => self.downbeat_f,
            "tempo_acc1" => self.tempo_acc1,
            "tempo_acc2" => self.tempo_acc2,
            "grid_f" => self.grid_f,
            "meter" => self.meter,
            "key" => self.key,
            "chord_root" => self.chord_root,
            "chord_majmin" => self.chord_majmin,
            "chord_majmin_inv" => self.chord_majmin_inv,
            "chord_sevenths" => self.chord_sevenths,
            "tuning_err_cents" => self.tuning_err_cents,
            "swing_err" => self.swing_err,
            "human_ok" => self.human_ok,
            "bar1_ok" => self.bar1_ok,
            _ => None,
        }
    }
}

/// 調整用: 推定した小節頭が正解の拍の何拍目に乗ったか(正解の小節頭 = 0)の数
fn down_debug(name: &str, tags: &[String], truth: &Truth, est: &recon::Skeleton) {
    let Some(bpb) = truth.beats_per_bar else {
        return;
    };
    let near = |t: f64| -> Option<usize> {
        let (j, d) = truth
            .beats
            .iter()
            .enumerate()
            .map(|(j, b)| (j, (b - t).abs()))
            .min_by(|a, b| a.1.total_cmp(&b.1))?;
        (d <= 0.07).then_some(j)
    };
    let Some(d0) = truth.downbeats.first().and_then(|&d| near(d)) else {
        return;
    };
    let mut hist = vec![0usize; bpb as usize + 1];
    for &d in &est.downbeats {
        match near(d) {
            Some(j) => hist[(j + bpb as usize * 64 - d0) % bpb as usize] += 1,
            None => hist[bpb as usize] += 1,
        }
    }
    println!(
        "小節頭 {name} {} 拍子 正解 {bpb} 推定 {:?} 何拍目 {:?}(最後は拍に乗らない数)",
        tags.join(","),
        est.beats_per_bar,
        hist
    );
}

fn score(truth: &Truth, est: &recon::Skeleton, frames: &[f32], sr: f32) -> Scores {
    let mut s = Scores::default();
    if let (Some(&d), Some((plan, _))) = (
        truth.downbeats.first(),
        recon::resolve_grid(est, frames, sr, &Default::default()),
    ) {
        // 正解の最初の小節頭の、曲の中の時刻(1 小節目の頭 = 0 秒)
        let secs = plan.audio_start_sec + d;
        s.bar1_ok = Some((secs.abs() <= 0.07) as u8 as f64);
    }
    if !truth.beats.is_empty() {
        s.beat_f = Some(mir_eval::beat_f(&truth.beats, &est.beats).f);
        if let (Some(r), Some(e)) = (truth.bpm(), est.bpm) {
            let (a1, a2) = mir_eval::tempo_accuracy(r, e);
            s.tempo_acc1 = Some(a1 as u8 as f64);
            s.tempo_acc2 = Some(a2 as u8 as f64);
        } else {
            s.tempo_acc1 = Some(0.0);
            s.tempo_acc2 = Some(0.0);
        }
    }
    if !truth.beats.is_empty() {
        let n = est.beats.len();
        let grid = recon::grid_beats(&est.tempo_map, n);
        s.grid_f = Some(mir_eval::beat_f(&truth.beats, &grid).f);
    }
    if !truth.downbeats.is_empty() {
        s.downbeat_f = Some(mir_eval::beat_f(&truth.downbeats, &est.downbeats).f);
    }
    if let Some(b) = truth.beats_per_bar {
        s.meter = Some((est.beats_per_bar == Some(b)) as u8 as f64);
    }
    if let Some(k) = truth.key.as_deref().and_then(chord::Key::parse) {
        s.key = Some(
            est.key
                .as_ref()
                .map(|e| {
                    mir_eval::key_score(
                        k,
                        chord::Key {
                            tonic: e.tonic,
                            minor: e.minor,
                        },
                    )
                })
                .unwrap_or(0.0),
        );
    }
    if !truth.chords.is_empty() {
        s.chord_root = mir_eval::chord_wcsr(&truth.chords, &est.chords, ChordVocab::Root);
        s.chord_majmin = mir_eval::chord_wcsr(&truth.chords, &est.chords, ChordVocab::MajMin);
        s.chord_majmin_inv =
            mir_eval::chord_wcsr(&truth.chords, &est.chords, ChordVocab::MajMinInv);
        s.chord_sevenths = mir_eval::chord_wcsr(&truth.chords, &est.chords, ChordVocab::Sevenths);
    }
    if let Some(sw) = truth.swing_8th_pct {
        let est_sw = est.groove.as_ref().and_then(|g| g.swing_8th_pct);
        s.swing_err = Some(est_sw.map_or(50.0, |e| (e - sw).abs()));
    }
    if let Some(h) = truth.human {
        let spread = est.groove.as_ref().and_then(|g| g.timing_spread_ms);
        s.human_ok = spread.map(|sp| ((sp >= 8.0) == h) as u8 as f64);
    }
    if let Some(c) = truth.tuning_cents {
        s.tuning_err_cents = Some(mir_eval::tuning_error_cents(c, est.tuning_cents));
    }
    s
}

fn mean(v: &[f64]) -> Option<f64> {
    (!v.is_empty()).then(|| v.iter().sum::<f64>() / v.len() as f64)
}

fn print_table(rows: &[(String, Vec<&Scores>)]) {
    let short = [
        "beat", "down", "bpm1", "bpm2", "grid", "meter", "key", "root", "majmin", "inv", "7th",
        "tune¢", "swing", "human", "bar1",
    ];
    print!("{:<22}{:>4}", "", "n");
    for s in short {
        print!("{s:>8}");
    }
    println!();
    for (name, list) in rows {
        print!("{name:<22}{:>4}", list.len());
        for m in METRICS {
            let v: Vec<f64> = list.iter().filter_map(|s| s.get(m)).collect();
            match mean(&v) {
                Some(x) if m == "tuning_err_cents" || m == "swing_err" => print!("{x:>8.1}"),
                Some(x) => print!("{x:>8.3}"),
                None => print!("{:>8}", "-"),
            }
        }
        println!();
    }
}

// ---- 音色の割り当て(--timbre) ----------------------------------------------

/// 長い時間の平均のスペクトルの差(1/3 オクターブごとの dB の差の平均。音量の差は中央値で除く)と、
/// 0.1 秒ごとの対数メルの差の平均(時刻をそろえて。それぞれの音量は全体でそろえる)
fn mix_distance(a: &[f32], b: &[f32], sr: f32) -> (f64, f64) {
    let n = 4096usize;
    let hop = (sr * 0.1) as usize;
    let fft = rustfft::FftPlanner::<f32>::new().plan_fft_forward(n);
    let bins: Vec<(usize, usize)> = (0..24)
        .map(|i| {
            let lo = 50.0 * 2f32.powf(i as f32 / 3.0);
            let hi = lo * 2f32.powf(1.0 / 3.0);
            let k = |f: f32| (f / sr * n as f32).round() as usize;
            (k(lo), k(hi).max(k(lo) + 1))
        })
        .collect();
    let rows = |x: &[f32]| -> Vec<[f32; 24]> {
        let e = x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32;
        let g = 1.0 / e.max(1e-12).sqrt();
        (0..x.len().saturating_sub(n) / hop)
            .map(|t| {
                let mut buf: Vec<rustfft::num_complex::Complex<f32>> = (0..n)
                    .map(|i| {
                        let w = 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / n as f32).cos();
                        rustfft::num_complex::Complex::new(x[t * hop + i] * w * g, 0.0)
                    })
                    .collect();
                fft.process(&mut buf);
                std::array::from_fn(|b| {
                    let (lo, hi) = bins[b];
                    buf[lo..hi].iter().map(|c| c.norm_sqr()).sum::<f32>() / (n * n) as f32
                })
            })
            .collect()
    };
    let len = a.len().min(b.len());
    let (ra, rb) = (rows(&a[..len]), rows(&b[..len]));
    let db = |v: f32| 10.0 * v.max(1e-9).log10();
    let frames = ra
        .iter()
        .zip(&rb)
        .map(|(x, y)| (0..24).map(|k| (db(x[k]) - db(y[k])).abs()).sum::<f32>() / 24.0)
        .sum::<f32>()
        / ra.len().max(1) as f32;
    let avg = |r: &[[f32; 24]]| -> [f32; 24] {
        std::array::from_fn(|k| db(r.iter().map(|x| x[k]).sum::<f32>() / r.len().max(1) as f32))
    };
    let (la, lb) = (avg(&ra), avg(&rb));
    let d: Vec<f32> = (0..24).map(|k| la[k] - lb[k]).collect();
    let mut s = d.clone();
    s.sort_by(f32::total_cmp);
    let ltas = d.iter().map(|v| (v - s[12]).abs()).sum::<f32>() / 24.0;
    (ltas as f64, frames as f64)
}

/// パートの音色の割り当て。起こすのも音色を測るのも曲全体からだけ。答え合わせは、正解のトラックの音源で 1 音を鳴らしたものと、
/// 選んだ音色で同じ 1 音を鳴らしたものの距離(`sound_match::compare`)・明るさの差(オクターブ)と、起こした曲全体の響きの差
fn eval_timbre(cases: &[Case], labels: Option<&Path>) {
    use glaux_mcp::recon::{PartKind, PartRequest, PartSpec};
    use glaux_mcp::recon_timbre::{self as rt, TimbreOptions};
    use glaux_mcp::roles::Role;
    let labels: serde_json::Value = labels
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    let sf_dir = glaux_engine::sf2::default_dir();
    let req = |name: &str, kind, program, role, from_chords| PartRequest {
        spec: PartSpec {
            name: name.into(),
            kind,
            program: Some(program),
            role,
        },
        source: None,
        from_chords,
    };
    // パートの種類 → (固定の距離, 合わせた距離, 固定の明るさの差, 合わせた明るさの差)
    let mut rows: BTreeMap<String, Vec<[f64; 4]>> = BTreeMap::new();
    let mut mixes: BTreeMap<String, Vec<[f64; 4]>> = BTreeMap::new();
    println!("\n== 音色の割り当て(正解の音源の 1 音との距離: 固定 → 曲に合わせる) ==");
    for c in cases {
        let Some((song, dir)) = &c.song else { continue };
        let Ok(sk) = recon::analyze(&c.frames, c.sample_rate, Default::default()) else {
            continue;
        };
        let Some((plan, _)) =
            recon::resolve_grid(&sk, &c.frames, c.sample_rate, &Default::default())
        else {
            continue;
        };
        let electronic = c
            .tags
            .iter()
            .any(|t| t == "style:electro" || t == "sound:project");
        let parts = if electronic {
            vec![
                req("Drums", PartKind::Drums, 0, None, false),
                req("Bass", PartKind::Bass, 38, None, false),
                req("Pad", PartKind::Poly, 89, Some(Role::Sustain), false),
                req("Stab", PartKind::Poly, 81, Some(Role::Stab), false),
                req("Line", PartKind::Poly, 80, Some(Role::Line), false),
            ]
        } else {
            vec![
                req("Drums", PartKind::Drums, 0, None, false),
                req("Bass", PartKind::Bass, 33, None, false),
                req("Melody", PartKind::Melody, 53, None, false),
                req("Piano", PartKind::Poly, 0, None, true),
            ]
        };
        let mix = recon::MixAudio {
            mid: &c.frames,
            side: c.side.as_deref(),
            sample_rate: c.sample_rate,
        };
        let Ok(notes) = recon::transcribe_requests(&sk, &mix, &parts) else {
            continue;
        };
        let mut bank = glaux_engine::data::SampleBank::default().with_sf2_dir(&sf_dir);
        bank.sync(song, dir);
        let beat = 60.0 / sk.bpm.unwrap_or(120.0);
        // 正解のトラック: (トラック, 高さ, 長さ)
        let answers = |p: &PartSpec| -> Vec<(TrackId, u8, f64)> {
            let mut out = Vec::new();
            for t in song
                .tracks
                .iter()
                .filter(|t| t.kind == TrackKind::Midi && !t.mute && !t.reference)
            {
                let mut ns: Vec<NoteSpan> = t
                    .clips
                    .iter()
                    .flat_map(|c| c.playback_notes().into_iter().map(move |n| (c.start.0, n)))
                    .map(|(s, n)| NoteSpan {
                        onset: song.tempo_map.tick_to_seconds(Tick(s + n.pos.0)),
                        offset: song.tempo_map.tick_to_seconds(Tick(s + n.pos.0 + n.dur.0)),
                        pitch: n.pitch,
                    })
                    .collect();
                if ns.len() < 8 {
                    continue;
                }
                let class = labels
                    .get(&c.name)
                    .and_then(|l| l.get(&t.name))
                    .and_then(|v| v.as_str())
                    .unwrap_or(match t.name.as_str() {
                        "Drums" => "drums",
                        "Bass" => "bass",
                        "Lead" => "lead",
                        "Chords" => "chords",
                        _ => "",
                    });
                let mut d: Vec<f64> = ns.iter().map(|n| n.offset - n.onset).collect();
                d.sort_by(f64::total_cmp);
                let secs = d[d.len() / 2].clamp(0.15, 1.0);
                if p.kind == PartKind::Drums {
                    if class == "drums" && t.device.as_ref().is_some_and(|d| d.source.is_drum_kit())
                    {
                        for k in [36u8, 38, 42] {
                            if ns.iter().filter(|n| n.pitch == k).count() >= 8 {
                                out.push((t.id.clone(), k, 0.2));
                            }
                        }
                    }
                    continue;
                }
                let hit = match (p.kind, p.role) {
                    (PartKind::Bass, _) => class == "bass",
                    (PartKind::Melody, _) => class == "lead",
                    (_, None) => class == "chords",
                    (_, Some(r)) => track_role(class, &ns, beat) == Some(r),
                };
                if hit {
                    ns.sort_by_key(|n| n.pitch);
                    out.push((t.id.clone(), ns[ns.len() / 2].pitch, secs));
                }
            }
            out
        };
        let mut per_mode: Vec<Vec<Option<rt::Sound>>> = Vec::new();
        for auto in [false, true] {
            let opts = TimbreOptions { auto, electronic };
            let t0 = std::time::Instant::now();
            per_mode.push(recon::part_sounds(
                &sk,
                &c.frames,
                c.sample_rate,
                &parts,
                &notes,
                None,
                &opts,
            ));
            if auto {
                println!(
                    "{} [{}] 音色を選ぶのに {:.1} 秒",
                    c.name,
                    c.tags.join(","),
                    t0.elapsed().as_secs_f64()
                );
            }
        }
        for (i, p) in parts.iter().enumerate() {
            let (Some(fixed), Some(auto)) = (&per_mode[0][i], &per_mode[1][i]) else {
                continue;
            };
            let mut probe = Project::new("probe");
            for s in [fixed, auto] {
                let mut t = Track::new(TrackId::new(), "p", TrackKind::Midi);
                t.device = Some(s.device.clone());
                t.effects = s.effects.clone();
                probe.tracks.push(t);
            }
            let mut pb = glaux_engine::data::SampleBank::default().with_sf2_dir(&sf_dir);
            pb.sync(&probe, Path::new("."));
            let sr = 48_000.0;
            let mut got: Vec<[f64; 4]> = Vec::new();
            let mut names = Vec::new();
            for (tid, pitch, secs) in answers(&p.spec) {
                let Ok(want) =
                    glaux_engine::render_track_note(song, &tid, pitch, 100, secs, sr, &bank)
                else {
                    continue;
                };
                if want.iter().all(|v| v.abs() < 1e-5) {
                    continue;
                }
                let centroid = |x: &[f32]| {
                    glaux_mcp::sound::describe(&glaux_mcp::sound::LoadedSound {
                        frames: x.to_vec(),
                        sample_rate: sr as f32,
                        label: String::new(),
                    })
                    .spectrum
                    .centroid_hz
                    .max(20.0) as f64
                };
                let cw = centroid(&want);
                let mut v = [0.0; 4];
                for (k, t) in probe.tracks.iter().enumerate() {
                    let x =
                        glaux_engine::render_track_note(&probe, &t.id, pitch, 100, secs, sr, &pb)
                            .unwrap_or_default();
                    v[k] = glaux_engine::sound_match::compare(&want, sr as f32, &x, sr as f32).total
                        as f64;
                    v[k + 2] = (centroid(&x) / cw).log2().abs();
                }
                names.push(
                    song.track(&tid)
                        .map(|t| match t.device.as_ref().map(|d| &d.source) {
                            Some(PluginSource::Builtin { name }) => format!("{}:{name}", t.name),
                            Some(PluginSource::Sf2 { preset, bank, .. }) => {
                                format!("{}:GM {bank}/{preset}", t.name)
                            }
                            _ => t.name.clone(),
                        })
                        .unwrap_or_default(),
                );
                got.push(v);
            }
            names.dedup();
            // ドラムは打楽器の平均、ほかは、いちばん近い正解のトラックと(役割には正解のトラックが複数ありうる)
            let score = if got.is_empty() {
                None
            } else if p.spec.kind == PartKind::Drums {
                Some(std::array::from_fn::<f64, 4, _>(|k| {
                    got.iter().map(|g| g[k]).sum::<f64>() / got.len() as f64
                }))
            } else {
                Some(std::array::from_fn::<f64, 4, _>(|k| {
                    got.iter().map(|g| g[k]).fold(f64::MAX, f64::min)
                }))
            };
            println!(
                "  {:<7}{}  {} → {}  (中の差 {})  正解 {}  {}",
                p.spec.name,
                score.map_or("(正解なし)".into(), |s| format!(
                    "{:.3} → {:.3}  明るさの差 {:.2} → {:.2} oct",
                    s[0], s[1], s[2], s[3]
                )),
                fixed.label(),
                auto.label(),
                auto.distance
                    .map_or("-".into(), |d| format!("{:.1} → {:.1}", d.0, d.1)),
                names.join("・"),
                auto.features
                    .as_ref()
                    .map_or(String::new(), |f| serde_json::to_string(f)
                        .unwrap_or_default()),
            );
            if let Some(s) = score {
                let sound = c
                    .tags
                    .iter()
                    .find(|t| t.starts_with("sound:"))
                    .cloned()
                    .unwrap_or_default();
                for k in [
                    "all".to_owned(),
                    format!("part:{}", p.spec.name),
                    format!("{sound} {}", if electronic { "electro" } else { "inst" }),
                ] {
                    rows.entry(k).or_default().push(s);
                }
            }
        }
        // 起こした曲全体を鳴らして、元の曲と比べる
        let played = |notes: &[Vec<recon::RawNote>], sounds: &[Option<rt::Sound>]| {
            let mut out = Project::new("out");
            out.tempo_map = plan.tempo_map();
            for ((p, n), s) in parts.iter().zip(notes).zip(sounds) {
                let Some(s) = s else { continue };
                for cmd in recon::part_track_commands(&plan, &p.spec, n, 0.0, s) {
                    match cmd {
                        glaux_core::Command::AddTrack { track, .. } => out.tracks.push(track),
                        glaux_core::Command::AddClip { clip, .. } => {
                            if let Some(t) = out.tracks.last_mut() {
                                t.clips.push(clip);
                            }
                        }
                        _ => {}
                    }
                }
            }
            let mut b = glaux_engine::data::SampleBank::default().with_sf2_dir(&sf_dir);
            b.sync(&out, Path::new("."));
            let st = glaux_engine::export::render_project(&out, c.sample_rate as f64, &b).ok()?;
            let mono: Vec<f32> = st.chunks(2).map(|x| (x[0] + x[1]) * 0.5).collect();
            let off = (plan.audio_start_sec * c.sample_rate as f64) as i64;
            let a = &c.frames[((-off).max(0) as usize).min(c.frames.len())..];
            let m = &mono[(off.max(0) as usize).min(mono.len())..];
            Some(mix_distance(a, m, c.sample_rate))
        };
        let mut v = [0.0; 4];
        for (k, sounds) in per_mode.iter().enumerate() {
            if let Some((l, f)) = played(&notes, sounds) {
                v[k] = l;
                v[k + 2] = f;
            }
        }
        // 物差しの目盛り: 同じ(決まった)音色で、ベースと線・刻む・旋律だけを、以前の方法の音符と正解の音符に替えて鳴らす
        let same = |want: &dyn Fn(&PartSpec) -> Option<Vec<recon::RawNote>>| {
            let swapped: Vec<Vec<recon::RawNote>> = parts
                .iter()
                .zip(&notes)
                .map(|(p, n)| want(&p.spec).unwrap_or_else(|| n.clone()))
                .collect();
            let opts = TimbreOptions {
                auto: false,
                electronic,
            };
            let sounds =
                recon::part_sounds(&sk, &c.frames, c.sample_rate, &parts, &swapped, None, &opts);
            played(&swapped, &sounds)
        };
        let truth_of = role_truth(c, &sk, &labels);
        let as_raw = |v: &[NoteSpan]| -> Vec<recon::RawNote> {
            v.iter()
                .map(|n| recon::RawNote {
                    start: n.onset,
                    end: n.offset,
                    pitch: n.pitch,
                    vel: 90,
                })
                .collect()
        };
        let right = same(&|p| match (p.kind, p.role) {
            (PartKind::Drums, _) | (_, Some(Role::Sustain)) => None,
            (_, Some(r)) => Some(
                truth_of
                    .iter()
                    .find(|t| t.0 == r)
                    .map_or(Vec::new(), |t| as_raw(&t.1)),
            ),
            (PartKind::Poly, None) => None,
            (k, None) => Some(as_raw(
                &c.parts
                    .iter()
                    .filter(|x| x.kind == k)
                    .flat_map(|x| x.truth.iter().copied())
                    .collect::<Vec<_>>(),
            )),
        });
        let kinds: Vec<PartKind> = if electronic {
            vec![PartKind::Bass]
        } else {
            vec![PartKind::Bass, PartKind::Melody]
        };
        let old = recon::transcribe_mix_parts(&c.frames, c.sample_rate, &kinds, sk.tuning_cents)
            .unwrap_or_default();
        let before = same(&|p| match (p.kind, p.role) {
            (PartKind::Drums, _) | (_, Some(Role::Sustain)) | (PartKind::Poly, None) => None,
            (_, Some(r)) => {
                glaux_mcp::roles::transcribe_role(r, &c.frames, c.sample_rate, &sk, true)
                    .ok()
                    .map(|x| x.1)
            }
            (k, None) => kinds
                .iter()
                .position(|x| *x == k)
                .and_then(|i| old.get(i).cloned()),
        });
        if let (Some(b), Some(r)) = (before, right) {
            println!(
                "  決まった音色で鳴らしたときの時刻ごとの差: 以前の方法の音符 {:.2}  今の経路 {:.2}  正解の音符 {:.2} dB",
                b.1, v[2], r.1
            );
        }
        println!(
            "  曲全体: 平均のスペクトルの差 {:.2} → {:.2} dB  時刻ごとの差 {:.2} → {:.2} dB",
            v[0], v[1], v[2], v[3]
        );
        for k in [
            "all".to_owned(),
            if electronic { "electro" } else { "inst" }.to_owned(),
        ] {
            mixes.entry(k).or_default().push(v);
        }
    }
    let mean4 = |v: &[[f64; 4]]| -> [f64; 4] {
        std::array::from_fn(|k| v.iter().map(|x| x[k]).sum::<f64>() / v.len().max(1) as f64)
    };
    println!("\n-- まとめ: 1 音の距離・明るさの差(固定 → 合わせる)、近くなった数 --");
    for (k, v) in &rows {
        let m = mean4(v);
        println!(
            "{k:<22}{:>4}  {:.3} → {:.3}   {:.2} → {:.2} oct   近く {} / 遠く {}",
            v.len(),
            m[0],
            m[1],
            m[2],
            m[3],
            v.iter().filter(|x| x[1] < x[0] - 1e-6).count(),
            v.iter().filter(|x| x[1] > x[0] + 1e-6).count(),
        );
    }
    println!("-- まとめ: 曲全体(平均のスペクトルの差・時刻ごとの差、dB) --");
    for (k, v) in &mixes {
        let m = mean4(v);
        println!(
            "{k:<22}{:>4}  {:.2} → {:.2}   {:.2} → {:.2}",
            v.len(),
            m[0],
            m[1],
            m[2],
            m[3]
        );
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let arg = |name: &str| -> Option<String> {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1).cloned())
    };
    if args.iter().any(|a| a == "--self-metric") {
        return self_metric::run(arg);
    }
    if args.iter().any(|a| a == "--pure-tone") {
        return match arg("--pure-dump") {
            Some(dir) => pure_tone::dump(Path::new(&dir), &arg),
            None => pure_tone::run(),
        };
    }
    if args.iter().any(|a| a == "--offsets") {
        return offset_knee::run(arg);
    }
    let n_cases: usize = arg("--cases").and_then(|v| v.parse().ok()).unwrap_or(24);
    let seed: u64 = arg("--seed").and_then(|v| v.parse().ok()).unwrap_or(1);
    let sf2 = arg("--sf2").map(PathBuf::from);
    let opts = SkeletonOptions {
        beat: match arg("--beat").as_deref() {
            Some("minimal") => BeatMethod::Minimal,
            None | Some("dbn") => BeatMethod::Dbn,
            Some(m) => panic!("拍の求め方が分かりません: {m}"),
        },
        downbeat: match arg("--downbeat").as_deref() {
            Some("dbn") => recon::DownbeatMethod::Dbn,
            _ => recon::DownbeatMethod::Harmony,
        },
        chord: match arg("--chord").as_deref() {
            Some("perbar") => ChordMethod::PerBar,
            None | Some("nnls") => ChordMethod::Nnls,
            Some(m) => panic!("和音の求め方が分かりません: {m}"),
        },
        chord_opts: {
            let mut o = glaux_engine::tonal::ChordOptions::default();
            if let Some(v) = arg("--chord-sharp").and_then(|v| v.parse().ok()) {
                o.sharpness = v;
            }
            if let Some(v) = arg("--chord-bass").and_then(|v| v.parse().ok()) {
                o.bass_weight = v;
            }
            if let Some(v) = arg("--chord-change") {
                let p: Vec<f32> = v.split(',').filter_map(|x| x.parse().ok()).collect();
                if p.len() == 3 {
                    o.change = [p[0], p[1], p[2]];
                }
            }
            if args.iter().any(|a| a == "--triads") {
                o.sevenths = false;
            }
            if args.iter().any(|a| a == "--no-inversions") {
                o.inversions = false;
            }
            o
        },
    };
    let save = arg("--save").map(PathBuf::from);
    let with_parts = args.iter().any(|a| a == "--parts");
    let tensor = args.iter().any(|a| a == "--tensor");
    let phase = args.iter().any(|a| a == "--phase");
    let inverse = args.iter().any(|a| a == "--inverse");
    let partition = args.iter().any(|a| a == "--partition");
    // 音符を採点する(パートの正解をそろえる)
    let homomorphic = args.iter().any(|a| a == "--homomorphic");
    let score_notes = with_parts || tensor || phase || inverse || partition || homomorphic;

    let started = std::time::Instant::now();
    let mut cases: Vec<Case> = Vec::new();
    for i in 0..n_cases {
        // SoundFont があれば半分をそれで鳴らす
        let use_sf2 = sf2.as_deref().filter(|_| i % 2 == 1);
        cases.push(synth_case(Style::Plain, i, seed, use_sf2, score_notes));
    }
    let n_wobble: usize = arg("--wobble-cases")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let wobble_seed: u64 = arg("--wobble-seed")
        .and_then(|v| v.parse().ok())
        .unwrap_or(101);
    for i in 0..n_wobble {
        cases.push(synth_case(Style::Wobble, i, wobble_seed, None, score_notes));
    }
    if args.iter().any(|a| a == "--unseen") {
        // 確かめにだけ使う曲: 普通の曲の種 2・3 と、ウォブルの種 102
        let sf2 = arg("--unseen-sf2").map(PathBuf::from);
        let mut unseen = |style: Style, n: usize, seed: u64| {
            for i in 0..n {
                let use_sf2 = sf2
                    .as_deref()
                    .filter(|_| i % 2 == 1 && style == Style::Plain);
                let mut c = synth_case(style, i, seed, use_sf2, score_notes);
                c.name = format!("{seed}-{}", c.name);
                c.tags.push(format!("{}{seed}", homomorphic::UNSEEN));
                cases.push(c);
            }
        };
        unseen(Style::Plain, 24, 2);
        unseen(Style::Plain, 24, 3);
        unseen(Style::Wobble, 16, 102);
    }
    if let Some(d) = arg("--dataset") {
        cases.extend(dataset_cases(Path::new(&d)));
    }
    if let Some(d) = arg("--project") {
        // 曲のフォルダ 1 つか、曲のフォルダ(*.glaux)を並べたフォルダ
        let d = PathBuf::from(d);
        let mut dirs: Vec<PathBuf> = if d.join("project.json").is_file() {
            vec![d]
        } else {
            std::fs::read_dir(&d)
                .map(|r| r.filter_map(|e| e.ok().map(|e| e.path())).collect())
                .unwrap_or_default()
        };
        dirs.retain(|p| p.join("project.json").is_file());
        dirs.sort();
        for p in dirs {
            match project_case(&p, with_parts || partition) {
                Ok(c) => cases.push(c),
                Err(e) => eprintln!("{}: 曲を読めません: {e}", p.display()),
            }
        }
    }
    eprintln!(
        "{} 曲を用意({:.1} 秒)",
        cases.len(),
        started.elapsed().as_secs_f64()
    );

    let mut results: Vec<(String, Vec<String>, Scores, recon::Skeleton)> = Vec::new();
    let mut analysis_secs = 0.0;
    let mut audio_secs = 0.0;
    for c in &cases {
        if let Some(dir) = &save {
            std::fs::create_dir_all(dir).ok();
            write_wav(
                &dir.join(format!("{}.wav", c.name)),
                &c.frames,
                c.sample_rate,
            );
            std::fs::write(
                dir.join(format!("{}.json", c.name)),
                serde_json::to_string_pretty(
                    &serde_json::json!({"tags": c.tags, "truth": c.truth}),
                )
                .unwrap_or_default(),
            )
            .ok();
        }
        let t0 = std::time::Instant::now();
        let est = match recon::analyze(&c.frames, c.sample_rate, opts.clone()) {
            Ok(e) => e,
            Err(e) => {
                eprintln!("{}: 解析できません: {e}", c.name);
                continue;
            }
        };
        analysis_secs += t0.elapsed().as_secs_f64();
        audio_secs += c.frames.len() as f64 / c.sample_rate as f64;
        let s = score(&c.truth, &est, &c.frames, c.sample_rate);
        if std::env::var("RECON_DOWN_DEBUG").is_ok() {
            down_debug(&c.name, &c.tags, &c.truth, &est);
        }
        results.push((c.name.clone(), c.tags.clone(), s, est));
    }

    // 曲ごと
    println!("== 曲ごと ==");
    let rows: Vec<(String, Vec<&Scores>)> = results
        .iter()
        .map(|(n, tags, s, _)| {
            let short: Vec<&str> = tags
                .iter()
                .filter_map(|t| t.split_once(':').map(|x| x.1))
                .collect();
            (
                format!("{n} {}", short.join(","))
                    .chars()
                    .take(21)
                    .collect(),
                vec![s],
            )
        })
        .collect();
    print_table(&rows);

    // 分類ごと
    println!("\n== 分類ごと ==");
    let mut groups: BTreeMap<String, Vec<&Scores>> = BTreeMap::new();
    for (_, tags, s, _) in &results {
        groups.entry("all".into()).or_default().push(s);
        for t in tags {
            groups.entry(t.clone()).or_default().push(s);
        }
    }
    let rows: Vec<(String, Vec<&Scores>)> = groups.into_iter().collect();
    print_table(&rows);
    println!(
        "\n解析の速さ: 音声 {audio_secs:.0} 秒を {analysis_secs:.1} 秒(実時間の {:.1}%)",
        analysis_secs / audio_secs.max(1e-9) * 100.0
    );

    if args.iter().any(|a| a == "--diagnose") {
        eval_diagnose(
            &cases,
            arg("--separate").as_deref().map(Path::new),
            arg("--labels").as_deref().map(Path::new),
        );
    }
    if let (Some(dir), Some(sep)) = (arg("--fit"), arg("--separate")) {
        if args.iter().any(|a| a == "--stream") {
            eval_stream(&cases, Path::new(&sep), Path::new(&dir));
        } else {
            eval_fit(&cases, Path::new(&sep), Path::new(&dir));
        }
    }
    if let (Some(sep), true) = (arg("--separate"), args.iter().any(|a| a == "--bassdiag")) {
        eval_bassdiag(&cases, Path::new(&sep));
    }
    if args.iter().any(|a| a == "--tracks") {
        eval_tracks(
            &cases,
            arg("--separate").as_deref().map(Path::new),
            arg("--notes").as_deref().map(Path::new),
            arg("--labels").as_deref().map(Path::new),
        );
    }
    if tensor {
        eval_tensor(&cases);
    }
    if phase {
        eval_phase(&cases, arg("--phase-save").as_deref().map(Path::new));
    }
    if inverse {
        eval_inverse(&cases);
    }
    if homomorphic {
        homomorphic::eval(&cases, arg("--homomorphic-save").as_deref().map(Path::new));
    }
    if partition {
        eval_partition(
            &cases,
            args.iter().any(|a| a == "--harmonic"),
            arg("--labels").as_deref().map(Path::new),
            arg("--partition-save").as_deref().map(Path::new),
        );
    }
    if let (Some(labels), Some(sep), true) = (
        arg("--labels"),
        arg("--separate"),
        args.iter().any(|a| a == "--roles"),
    ) {
        eval_roles(&cases, Path::new(&sep), Path::new(&labels));
    }
    // 楽器の見分け(--roles・--tracks のときは測らない)
    if let (Some(labels), Some(sep), false) = (
        arg("--labels"),
        arg("--separate"),
        args.iter()
            .any(|a| a == "--roles" || a == "--tracks" || a == "--diagnose" || a == "--fit"),
    ) {
        eval_instruments(
            &cases,
            Path::new(&sep),
            Path::new(&labels),
            arg("--protos").as_deref().map(Path::new),
        );
    }
    if args.iter().any(|a| a == "--timbre") {
        eval_timbre(&cases, arg("--labels").as_deref().map(Path::new));
    }
    if with_parts {
        eval_parts(
            &cases,
            arg("--labels").as_deref().map(Path::new),
            arg("--separate").as_deref().map(Path::new),
            arg("--notes").as_deref().map(Path::new),
        );
    }

    if let Some(path) = arg("--json") {
        let v: Vec<serde_json::Value> = results
            .iter()
            .map(|(n, tags, s, est)| serde_json::json!({"name": n, "tags": tags, "scores": s, "estimate": est}))
            .collect();
        std::fs::write(&path, serde_json::to_string_pretty(&v).unwrap_or_default()).ok();
    }
}

/// 楽器の見分けを測る: 区間ごとに、正解のトラックが鳴っている種類と、推定した種類を比べる。
/// 方式は 2 つ: 言葉(音色語の辞書との近さの z 値がしきい値を超える)と、見本(--protos。GM の音色で鳴らしたフレーズの埋め込みに、
/// 区間がいちばん近い種類から差がしきい値以内の種類)
fn eval_instruments(cases: &[Case], sep: &Path, labels: &Path, protos: Option<&Path>) {
    use glaux_mcp::instruments::{
        prototype_scores, window_embeddings, word_scores, InstrumentClass as C, Prototype,
        WindowEmbedding, WindowScores, CLASSES,
    };
    let labels: serde_json::Value = std::fs::read_to_string(labels)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    let protos: Vec<Prototype> = protos
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    let class_of = |s: &str| -> Option<C> { serde_json::from_value(serde_json::json!(s)).ok() };
    // 分けた「その他」から当てる種類(歌は別に「歌」から)
    let from_other = [
        C::Pad,
        C::Strings,
        C::Piano,
        C::Epiano,
        C::Organ,
        C::Pluck,
        C::Bell,
        C::Lead,
        C::Guitar,
        C::Brass,
        C::Wind,
        C::Fx,
    ];
    let word_th = [0.0f32, 1.0, 2.0, 3.0];
    let proto_th = [0.0f32, 0.01, 0.02, 0.03, 0.05, 0.08];
    // (方式, 種類, 音の素, しきい値の番号) → (当たり, 推定, 正解)
    type Counts = BTreeMap<(&'static str, C, &'static str, usize), (usize, usize, usize)>;
    let mut counts: Counts = BTreeMap::new();
    let mut song_rows: Vec<String> = Vec::new();
    for c in cases {
        let Some(lab) = labels.get(&c.name) else {
            continue;
        };
        let work = sep.join(format!("{}-{}", c.name, c.frames.len()));
        // 区間の埋め込み(分けた音の置き場所に残して使い回す)
        let emb = |src: &str| -> Option<Vec<WindowEmbedding>> {
            let path = work.join(format!("emb-{src}.json"));
            if let Some(v) = std::fs::read_to_string(&path)
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok())
            {
                return Some(v);
            }
            let (frames, sr) = if src == "mix" {
                (c.frames.clone(), c.sample_rate)
            } else {
                let d = glaux_engine::load_wav_mono(&work.join(format!("{src}.wav"))).ok()?;
                (d.frames, d.sample_rate)
            };
            let v = window_embeddings(&frames, sr).ok()?;
            std::fs::write(&path, serde_json::to_string(&v).ok()?).ok();
            Some(v)
        };
        let (Some(e_other), Some(e_vocals), Some(e_mix)) =
            (emb("other"), emb("vocals"), emb("mix"))
        else {
            eprintln!(
                "{}: 分けた音か埋め込みがありません(先に --separate で分ける)",
                c.name
            );
            continue;
        };
        // 正解: 区間に、その種類のトラックの音が合わせて 1 秒以上鳴っている
        let active = |cls: C, a: f64, b: f64| -> bool {
            let mut secs = 0.0;
            for (name, notes) in &c.tracks {
                if lab.get(name).and_then(|v| v.as_str()).and_then(class_of) != Some(cls) {
                    continue;
                }
                for n in notes {
                    secs += (n.offset.min(b) - n.onset.max(a)).max(0.0);
                }
            }
            secs >= 1.0
        };
        let present: Vec<&str> = from_other
            .iter()
            .copied()
            .chain([C::Voice])
            .filter(|cls| {
                c.tracks.iter().any(|(name, _)| {
                    lab.get(name).and_then(|v| v.as_str()).and_then(class_of) == Some(*cls)
                })
            })
            .map(|cls| cls.ja())
            .collect();
        // 推定: 方式ごとに、区間ごとの「鳴っている」と見なす種類
        type Decide<'a> = Box<dyn Fn(&WindowScores, C, f32) -> bool + 'a>;
        let by_word: Decide = Box::new(|w, cls, th| w.score(cls) > th);
        let by_proto: Decide = Box::new(|w, cls, th| {
            let best = from_other
                .iter()
                .map(|&k| w.score(k))
                .fold(f32::MIN, f32::max);
            best > f32::MIN && w.score(cls) >= best - th
        });
        // (方式, 「その他」の点数, 曲全体の点数, 決め方, しきい値)
        type Method<'a, 'b> = (
            &'static str,
            Vec<WindowScores>,
            Vec<WindowScores>,
            &'a Decide<'b>,
            &'a [f32],
        );
        let mut methods: Vec<Method> = vec![(
            "言葉",
            word_scores(&e_other),
            word_scores(&e_mix),
            &by_word,
            &word_th[..],
        )];
        if !protos.is_empty() {
            methods.push((
                "見本",
                prototype_scores(&e_other, &protos),
                prototype_scores(&e_mix, &protos),
                &by_proto,
                &proto_th[..],
            ));
        }
        for (m, w_other, w_mix, decide, ths) in &methods {
            // 曲ごとに、推定した区間の割合が多い種類(中ほどのしきい値で)
            let th_mid = ths[ths.len() / 2];
            let mut top: Vec<(f32, &str)> = from_other
                .iter()
                .map(|&cls| {
                    let n = w_other.iter().filter(|w| decide(w, cls, th_mid)).count();
                    (n as f32 / w_other.len().max(1) as f32, cls.ja())
                })
                .collect();
            top.sort_by(|a, b| b.0.total_cmp(&a.0));
            song_rows.push(format!(
                "{} [{m}]: 正解 [{}] / 推定の多い順 [{}]",
                c.name,
                present.join("・"),
                top.iter()
                    .filter(|x| x.0 > 0.0)
                    .take(6)
                    .map(|(r, n)| format!("{n} {:.0}%", r * 100.0))
                    .collect::<Vec<_>>()
                    .join("・")
            ));
            for (src, ws) in [("その他", w_other), ("曲全体", w_mix)] {
                for w in ws.iter() {
                    for &cls in &from_other {
                        let t = active(cls, w.start, w.end);
                        for (k, th) in ths.iter().enumerate() {
                            let e = decide(w, cls, *th);
                            let s = counts.entry((m, cls, src, k)).or_default();
                            s.0 += (t && e) as usize;
                            s.1 += e as usize;
                            s.2 += t as usize;
                        }
                    }
                }
            }
        }
        // 声: 分けた「歌」から(言葉で)
        for w in word_scores(&e_vocals) {
            let t = active(C::Voice, w.start, w.end);
            for (k, th) in word_th.iter().enumerate() {
                let e = w.score(C::Voice) > *th;
                let s = counts.entry(("言葉", C::Voice, "歌", k)).or_default();
                s.0 += (t && e) as usize;
                s.1 += e as usize;
                s.2 += t as usize;
            }
        }
    }
    println!("\n== 楽器の見分け(区間ごと)==");
    for r in &song_rows {
        println!("{r}");
    }
    for (m, ths) in [("言葉", &word_th[..]), ("見本", &proto_th[..])] {
        println!("\n-- {m}(F 値 / 推定の区間の数。しきい値ごと)--");
        print!("{:<16}{:<8}{:>6}", "種類", "音の素", "正解");
        for th in ths {
            print!("{th:>13.2}");
        }
        println!();
        for (cls, _, _) in CLASSES.iter() {
            for src in ["その他", "曲全体", "歌"] {
                let Some(&(_, _, n_true)) = counts.get(&(m, *cls, src, 0)) else {
                    continue;
                };
                print!("{:<16}{:<8}{:>6}", cls.ja(), src, n_true);
                for k in 0..ths.len() {
                    let (hit, est, tru) = counts[&(m, *cls, src, k)];
                    let f = if est + tru == 0 {
                        0.0
                    } else {
                        2.0 * hit as f64 / (est + tru) as f64
                    };
                    print!("{:>8.2}/{est:<4}", f);
                }
                println!();
            }
        }
    }
}

/// 正解のトラックの役割: 楽器の種類(ドラム・ベース・効果音は除く)と、音符の並び方から
fn track_role(class: &str, notes: &[NoteSpan], beat: f64) -> Option<glaux_mcp::roles::Role> {
    use glaux_mcp::roles::Role;
    if matches!(class, "drums" | "bass" | "fx") || notes.is_empty() {
        return None;
    }
    let mut ns: Vec<&NoteSpan> = notes.iter().collect();
    ns.sort_by(|a, b| a.onset.total_cmp(&b.onset));
    let chord = ns
        .windows(2)
        .filter(|w| w[1].onset - w[0].onset <= 0.03)
        .count() as f64
        / ns.len() as f64;
    let mut d: Vec<f64> = ns.iter().map(|n| n.offset - n.onset).collect();
    d.sort_by(f64::total_cmp);
    let dur = d[d.len() / 2];
    let mut p: Vec<u8> = ns.iter().map(|n| n.pitch).collect();
    p.sort();
    let pitch = p[p.len() / 2];
    Some(if chord > 0.3 {
        if dur >= 1.5 * beat {
            Role::Sustain
        } else {
            Role::Stab
        }
    } else if pitch < 60 && dur >= 1.5 * beat {
        Role::Sustain
    } else {
        Role::Line
    })
}

/// 役割の見分けと組み立てを測る(小節ごと)。分けた「その他」と曲全体のそれぞれから:
/// - 見分け: 小節ごとに、正解のその役割の音が小節の 1/4 以上鳴っているか、2 つ以上立ち上がっているかと比べた F 値
/// - 組み立て: 役割ごとに組み立てた音符と、正解のその役割の音符の、和声の一致と立ち上がり(音の高さは見ない)の F 値
fn eval_roles(cases: &[Case], sep: &Path, labels: &Path) {
    use glaux_mcp::roles::{self, Role, RoleOptions};
    use recon::{NoteMethod, PartKind};
    let labels: serde_json::Value = std::fs::read_to_string(labels)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    let all_roles = [Role::Sustain, Role::Stab, Role::Line];
    // 見分け: (役割, 音の素) → (当たり, 推定, 正解)
    let mut det: BTreeMap<(Role, &str), (usize, usize, usize)> = BTreeMap::new();
    // しきい値を振ったときの見分け: (役割, 音の素, しきい値) → (当たり, 推定, 正解)
    let sweep: [(Role, [f64; 6]); 3] = [
        (Role::Sustain, [0.1, 0.25, 0.4, 0.55, 0.7, 0.85]),
        (Role::Stab, [2.0, 3.0, 4.0, 6.0, 8.0, 12.0]),
        (Role::Line, [3.0, 4.0, 6.0, 8.0, 12.0, 16.0]),
    ];
    let mut det_sweep: BTreeMap<(Role, &str, usize), (usize, usize, usize)> = BTreeMap::new();
    // 組み立て: (役割, 音の素) → (和声の一致, 立ち上がり) の並び
    let mut gen: BTreeMap<(Role, &str), Vec<(f64, f64)>> = BTreeMap::new();
    for c in cases {
        let Some(lab) = labels.get(&c.name) else {
            continue;
        };
        let work = sep.join(format!("{}-{}", c.name, c.frames.len()));
        let Ok(other) = glaux_engine::load_wav_mono(&work.join("other.wav")) else {
            eprintln!("{}: 分けた音がありません", c.name);
            continue;
        };
        let Ok(sk) = recon::analyze(&c.frames, c.sample_rate, Default::default()) else {
            continue;
        };
        let beat = 60.0 / sk.bpm.unwrap_or(120.0);
        let mut truth: BTreeMap<Role, Vec<NoteSpan>> = BTreeMap::new();
        for (name, notes) in &c.tracks {
            let Some(cls) = lab.get(name).and_then(|v| v.as_str()) else {
                continue;
            };
            if let Some(r) = track_role(cls, notes, beat) {
                truth.entry(r).or_default().extend(notes.iter().copied());
            }
        }
        let mut row = format!("{}:", c.name);
        for (src, audio, sr) in [
            ("その他", &other.frames, other.sample_rate),
            ("曲全体", &c.frames, c.sample_rate),
        ] {
            let Ok(mut est) = recon::transcribe_part(
                audio,
                sr,
                PartKind::Poly,
                NoteMethod::BasicPitch,
                sk.tuning_cents,
            ) else {
                continue;
            };
            if src == "曲全体" {
                // ベースの音域(C3 未満)を除く
                est.retain(|n| n.pitch >= 48);
            }
            let bars = roles::detect(audio, sr, &sk, &est, &RoleOptions::default());
            for r in all_roles {
                let tn = truth.get(&r).cloned().unwrap_or_default();
                let mut hit = (0, 0, 0);
                for b in &bars {
                    let secs: f64 = tn
                        .iter()
                        .map(|n| (n.offset.min(b.end) - n.onset.max(b.start)).max(0.0))
                        .sum();
                    let ons = tn
                        .iter()
                        .filter(|n| n.onset >= b.start && n.onset < b.end)
                        .count();
                    let t = secs >= 0.25 * (b.end - b.start) || ons >= 2;
                    let e = b.has(r);
                    hit.0 += (t && e) as usize;
                    hit.1 += e as usize;
                    hit.2 += t as usize;
                }
                let s = det.entry((r, src)).or_default();
                s.0 += hit.0;
                s.1 += hit.1;
                s.2 += hit.2;
                let ths = sweep
                    .iter()
                    .find(|x| x.0 == r)
                    .map(|x| x.1)
                    .unwrap_or_default();
                for (k, th) in ths.iter().enumerate() {
                    for b in &bars {
                        let secs: f64 = tn
                            .iter()
                            .map(|n| (n.offset.min(b.end) - n.onset.max(b.start)).max(0.0))
                            .sum();
                        let ons = tn
                            .iter()
                            .filter(|n| n.onset >= b.start && n.onset < b.end)
                            .count();
                        let t = secs >= 0.25 * (b.end - b.start) || ons >= 2;
                        let v = match r {
                            Role::Sustain => b.sustain_ratio,
                            Role::Stab => b.stabs as f64,
                            Role::Line => b.line_notes as f64,
                        };
                        let e = v >= *th;
                        let s = det_sweep.entry((r, src, k)).or_default();
                        s.0 += (t && e) as usize;
                        s.1 += e as usize;
                        s.2 += t as usize;
                    }
                }
                let f_det = if hit.1 + hit.2 == 0 {
                    1.0
                } else {
                    2.0 * hit.0 as f64 / (hit.1 + hit.2) as f64
                };
                row += &format!(" {src}:{r:?} {:.2}({}/{})", f_det, hit.1, hit.2);
                if tn.is_empty() {
                    continue;
                }
                let made = roles::role_notes(r, &sk, &bars, &est);
                let made_spans: Vec<NoteSpan> = made
                    .iter()
                    .map(|n| NoteSpan {
                        onset: n.start,
                        offset: n.end,
                        pitch: n.pitch,
                    })
                    .collect();
                let h = mir_eval::chroma_f(&tn, &made_spans).f;
                let mut t_on: Vec<f64> = tn.iter().map(|n| n.onset).collect();
                t_on.sort_by(f64::total_cmp);
                t_on.dedup_by(|a, b| (*a - *b).abs() < 0.03);
                let mut e_on: Vec<f64> = made.iter().map(|n| n.start).collect();
                e_on.sort_by(f64::total_cmp);
                e_on.dedup_by(|a, b| (*a - *b).abs() < 0.03);
                let m = mir_eval::match_events(&t_on, &e_on, 0.05);
                let f_on = if t_on.len() + e_on.len() == 0 {
                    0.0
                } else {
                    2.0 * m as f64 / (t_on.len() + e_on.len()) as f64
                };
                gen.entry((r, src)).or_default().push((h, f_on));
            }
        }
        eprintln!("{row}");
    }
    println!("\n== 役割の見分け(小節ごと、しきい値を振る。F 値 / 推定の小節の数)==");
    for (r, ths) in &sweep {
        for src in ["その他", "曲全体"] {
            print!("{:<10}{:<8}", format!("{r:?}"), src);
            for (k, th) in ths.iter().enumerate() {
                let (h, e, t) = det_sweep.get(&(*r, src, k)).copied().unwrap_or_default();
                let f = if e + t == 0 {
                    0.0
                } else {
                    2.0 * h as f64 / (e + t) as f64
                };
                print!("  {th:>5}:{f:.2}/{e:<4}");
            }
            println!();
        }
    }
    println!("\n== 役割(小節ごと)==");
    println!(
        "{:<10}{:<8}{:>10}{:>8}{:>8}{:>14}{:>12}",
        "役割", "音の素", "見分け F", "推定", "正解", "和声の一致", "立ち上がり"
    );
    for r in all_roles {
        for src in ["その他", "曲全体"] {
            let Some(&(h, e, t)) = det.get(&(r, src)) else {
                continue;
            };
            let f = if e + t == 0 {
                0.0
            } else {
                2.0 * h as f64 / (e + t) as f64
            };
            let g = gen.get(&(r, src)).cloned().unwrap_or_default();
            let n = g.len().max(1) as f64;
            println!(
                "{:<10}{:<8}{:>10.2}{:>8}{:>8}{:>14.2}{:>12.2}",
                format!("{r:?}"),
                src,
                f,
                e,
                t,
                g.iter().map(|x| x.0).sum::<f64>() / n,
                g.iter().map(|x| x.1).sum::<f64>() / n
            );
        }
    }
}

/// 音符を取る段の失点の中身を数える(調査文書 13.20 節)。曲の音程のあるトラックの音符を正解に、
/// 曲全体と、分離ツールのベース + その他 から basic-pitch(ベースは単音にまとめる)で起こした音符を調べる
fn eval_diagnose(cases: &[Case], sep: Option<&Path>, labels: Option<&Path>) {
    use recon::{NoteMethod, PartKind};
    let labels: serde_json::Value = labels
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    // 正解の音符の分類
    const T_CATS: [&str; 6] = [
        "当たり",
        "立ち上がりのずれ",
        "オクターブ違い",
        "隣の半音",
        "ほかの高さ",
        "無し",
    ];
    // 余分な音符の分類
    const E_CATS: [&str; 4] = ["倍音", "弾き直し", "ドラム", "そのほか"];
    // (音の素, 切り口) → 分類ごとの数
    let mut tcount: BTreeMap<(String, String), [usize; 6]> = BTreeMap::new();
    let mut ecount: BTreeMap<(String, String), [usize; 4]> = BTreeMap::new();
    // 「ほかの高さ」の音程(推定 − 正解)の内訳
    let mut other_iv: BTreeMap<String, BTreeMap<i32, usize>> = BTreeMap::new();
    // 「立ち上がりのずれ」のずれ(推定 − 正解、10ms 刻み)の内訳
    let mut shift: BTreeMap<String, BTreeMap<i32, usize>> = BTreeMap::new();
    for c in cases {
        if c.pitched.is_empty() {
            continue;
        }
        let class = |n: &str| -> String {
            labels
                .get(&c.name)
                .and_then(|l| l.get(n))
                .and_then(|v| v.as_str())
                .unwrap_or("?")
                .to_owned()
        };
        // 正解: (音符, トラックの種類)
        let truth: Vec<(NoteSpan, String)> = c
            .pitched
            .iter()
            .filter_map(|n| c.tracks.iter().find(|t| &t.0 == n))
            .flat_map(|(n, notes)| {
                let cl = class(n);
                notes.iter().map(move |x| (*x, cl.clone()))
            })
            .collect();
        // ドラムの音の立ち上がり(余分な音符の分類用)
        let drum_on: Vec<f64> = c
            .tracks
            .iter()
            .filter(|(n, _)| !c.pitched.contains(n) && class(n) == "drums")
            .flat_map(|(_, v)| v.iter().map(|x| x.onset))
            .collect();
        let Ok(sk) = recon::analyze(&c.frames, c.sample_rate, Default::default()) else {
            continue;
        };
        let mut sources: Vec<(String, Vec<recon::RawNote>)> = Vec::new();
        if let Ok(v) = recon::transcribe_part(
            &c.frames,
            c.sample_rate,
            PartKind::Poly,
            NoteMethod::BasicPitch,
            sk.tuning_cents,
        ) {
            sources.push(("曲全体".into(), v));
        }
        if let Some(cache) = sep {
            let work = cache.join(format!("{}-{}", c.name, c.frames.len()));
            let load = |n: &str| glaux_engine::load_wav_mono(&work.join(format!("{n}.wav"))).ok();
            if let (Some(b), Some(o)) = (load("bass"), load("other")) {
                let mut v = recon::transcribe_part(
                    &b.frames,
                    b.sample_rate,
                    PartKind::Bass,
                    PartKind::Bass.default_method(),
                    sk.tuning_cents,
                )
                .unwrap_or_default();
                v.extend(
                    recon::transcribe_part(
                        &o.frames,
                        o.sample_rate,
                        PartKind::Poly,
                        NoteMethod::BasicPitch,
                        sk.tuning_cents,
                    )
                    .unwrap_or_default(),
                );
                sources.push(("分離".into(), v));
            }
        }
        for (src, est) in sources {
            let mut used = vec![false; est.len()];
            // 1. 当たり(立ち上がり ±50ms・同じ高さ)を先に 1 対 1 で取る
            let mut cat = vec![5usize; truth.len()];
            for (i, (t, _)) in truth.iter().enumerate() {
                let best = est
                    .iter()
                    .enumerate()
                    .filter(|(j, e)| {
                        !used[*j] && e.pitch == t.pitch && (e.start - t.onset).abs() <= 0.05
                    })
                    .min_by(|a, b| {
                        (a.1.start - t.onset)
                            .abs()
                            .total_cmp(&(b.1.start - t.onset).abs())
                    });
                if let Some((j, _)) = best {
                    used[j] = true;
                    cat[i] = 0;
                }
            }
            // 2. 当たらなかった正解を、近くの推定で分ける
            for (i, (t, _)) in truth.iter().enumerate() {
                if cat[i] == 0 {
                    continue;
                }
                let near = |tol: f64| est.iter().filter(move |e| (e.start - t.onset).abs() <= tol);
                let iv = |e: &recon::RawNote| e.pitch as i32 - t.pitch as i32;
                cat[i] = if let Some(e) =
                    near(0.15).filter(|e| e.pitch == t.pitch).min_by(|a, b| {
                        (a.start - t.onset)
                            .abs()
                            .total_cmp(&(b.start - t.onset).abs())
                    }) {
                    let d = ((e.start - t.onset) * 100.0).round() as i32;
                    *shift
                        .entry(src.clone())
                        .or_default()
                        .entry(d * 10)
                        .or_default() += 1;
                    1
                } else if near(0.05).any(|e| iv(e).abs() % 12 == 0) {
                    2
                } else if near(0.05).any(|e| iv(e).abs() == 1) {
                    3
                } else if let Some(e) = near(0.05).min_by_key(|e| iv(e).abs()) {
                    *other_iv
                        .entry(src.clone())
                        .or_default()
                        .entry(iv(e))
                        .or_default() += 1;
                    4
                } else {
                    5
                };
            }
            for (i, (t, cl)) in truth.iter().enumerate() {
                let dur = t.offset - t.onset;
                let len = if dur < 0.08 {
                    "短い(<80ms)"
                } else if dur < 0.5 {
                    "中(80〜500ms)"
                } else {
                    "長い(≥500ms)"
                };
                for key in [
                    "全体".to_owned(),
                    format!("種類:{cl}"),
                    format!("長さ:{len}"),
                    format!("曲:{}", c.name),
                ] {
                    tcount.entry((src.clone(), key)).or_default()[cat[i]] += 1;
                }
            }
            // 3. 当たらなかった推定(余分)を分ける
            for (j, e) in est.iter().enumerate() {
                if used[j] {
                    continue;
                }
                let sounding: Vec<&NoteSpan> = truth
                    .iter()
                    .map(|x| &x.0)
                    .filter(|t| t.onset - 0.05 <= e.start && e.start < t.offset)
                    .collect();
                let k = if sounding
                    .iter()
                    .any(|t| [12, 19, 24, 28, 31].contains(&(e.pitch as i32 - t.pitch as i32)))
                {
                    0
                } else if sounding
                    .iter()
                    .any(|t| t.pitch == e.pitch && e.start > t.onset + 0.05)
                {
                    1
                } else if drum_on.iter().any(|d| (d - e.start).abs() <= 0.03) {
                    2
                } else {
                    3
                };
                for key in ["全体".to_owned(), format!("曲:{}", c.name)] {
                    ecount.entry((src.clone(), key)).or_default()[k] += 1;
                }
            }
        }
    }
    println!("\n== 音符を取る段の失点(正解の音符の分類。割合)==");
    print!("{:<8}{:<26}{:>7}", "音の素", "切り口", "正解");
    for c in T_CATS {
        print!("{c:>14}");
    }
    println!();
    for ((src, key), v) in &tcount {
        let n: usize = v.iter().sum();
        print!("{:<8}{:<26}{:>7}", src, key, n);
        for x in v {
            print!("{:>14.2}", *x as f64 / n.max(1) as f64);
        }
        println!();
    }
    println!("\n== 余分な音符の分類(割合)==");
    print!("{:<8}{:<26}{:>7}", "音の素", "切り口", "余分");
    for c in E_CATS {
        print!("{c:>12}");
    }
    println!();
    for ((src, key), v) in &ecount {
        let n: usize = v.iter().sum();
        print!("{:<8}{:<26}{:>7}", src, key, n);
        for x in v {
            print!("{:>12.2}", *x as f64 / n.max(1) as f64);
        }
        println!();
    }
    println!("\n== 「立ち上がりのずれ」のずれ(推定 − 正解、ms)==");
    for (src, m) in &shift {
        println!(
            "{src}: {}",
            m.iter()
                .map(|(k, n)| format!("{k:+}:{n}"))
                .collect::<Vec<_>>()
                .join(" ")
        );
    }
    println!("\n== 「ほかの高さ」の音程(推定 − 正解、多い順)==");
    for (src, m) in &other_iv {
        let mut v: Vec<(&i32, &usize)> = m.iter().collect();
        v.sort_by(|a, b| b.1.cmp(a.1));
        println!(
            "{src}: {}",
            v.iter()
                .take(12)
                .map(|(k, n)| format!("{k:+}:{n}"))
                .collect::<Vec<_>>()
                .join(" ")
        );
    }
}

/// トラック単位の採点(調査文書 13.19 節): 音程のあるトラックの音符を正解に、方式ごとに推定したトラックを
/// `mir_eval::multitrack_f` で比べる。入力は曲全体(と、曲から分離ツールで分けた音)だけ
fn eval_tracks(
    cases: &[Case],
    sep: Option<&Path>,
    ext_notes: Option<&Path>,
    labels: Option<&Path>,
) {
    // 楽器の種類の正解(あれば、効果音のトラックを除いた見方も出す)
    let labels: serde_json::Value = labels
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    use glaux_mcp::roles::{self, Role};
    use recon::{NoteMethod, PartKind};
    type Tracks = Vec<Vec<NoteSpan>>;
    let spans = |v: &[recon::RawNote]| -> Vec<NoteSpan> {
        v.iter()
            .map(|n| NoteSpan {
                onset: n.start,
                offset: n.end,
                pitch: n.pitch,
            })
            .collect()
    };
    // (方式, 曲) → (採点, 時間の倍率)
    let mut rows: Vec<(String, String, mir_eval::MultiTrackScores, f64)> = Vec::new();
    for c in cases {
        if c.pitched.is_empty() {
            continue;
        }
        let truth: Tracks = c
            .pitched
            .iter()
            .filter_map(|n| c.tracks.iter().find(|t| &t.0 == n).map(|t| t.1.clone()))
            .collect();
        // 効果音のトラック(正解の楽器の種類が fx)を除いた正解
        let is_fx = |n: &String| {
            labels
                .get(&c.name)
                .and_then(|l| l.get(n))
                .and_then(|v| v.as_str())
                == Some("fx")
        };
        let truth_nofx: Tracks = c
            .pitched
            .iter()
            .filter(|n| !is_fx(n))
            .filter_map(|n| c.tracks.iter().find(|t| &t.0 == n).map(|t| t.1.clone()))
            .collect();
        let dur = c.frames.len() as f64 / c.sample_rate as f64;
        let Ok(sk) = recon::analyze(&c.frames, c.sample_rate, Default::default()) else {
            continue;
        };
        let mut systems: Vec<(String, Tracks, f64)> = Vec::new();
        // 曲全体を basic-pitch で起こした音符を 1 つのトラックに(振り分けない参考)
        let t0 = std::time::Instant::now();
        if let Ok(all) = recon::transcribe_part(
            &c.frames,
            c.sample_rate,
            PartKind::Poly,
            NoteMethod::BasicPitch,
            sk.tuning_cents,
        ) {
            let secs = t0.elapsed().as_secs_f64();
            systems.push(("曲全体・1 つ(参考)".into(), vec![spans(&all)], secs));
            // 声部に分ける(旋律・ベース・和音)
            let split =
                recon::split_voices(&all, &[PartKind::Melody, PartKind::Bass, PartKind::Poly]);
            systems.push((
                "曲全体・声部".into(),
                split.iter().map(|v| spans(v)).collect(),
                secs,
            ));
        }
        // 分離ツールの経路
        if let Some(cache) = sep {
            let work = cache.join(format!("{}-{}", c.name, c.frames.len()));
            let load = |n: &str| glaux_engine::load_wav_mono(&work.join(format!("{n}.wav"))).ok();
            if let (Some(bass), Some(other)) = (load("bass"), load("other")) {
                let t0 = std::time::Instant::now();
                let b = recon::transcribe_part(
                    &bass.frames,
                    bass.sample_rate,
                    PartKind::Bass,
                    PartKind::Bass.default_method(),
                    sk.tuning_cents,
                )
                .unwrap_or_default();
                let o = recon::transcribe_part(
                    &other.frames,
                    other.sample_rate,
                    PartKind::Poly,
                    NoteMethod::BasicPitch,
                    sk.tuning_cents,
                )
                .unwrap_or_default();
                let secs = t0.elapsed().as_secs_f64();
                systems.push((
                    "分離・ベース+その他(参考)".into(),
                    vec![spans(&b), spans(&o)],
                    secs,
                ));
                // 今の規則(役割): ベース + 伸ばす・刻む・線
                let t1 = std::time::Instant::now();
                let mut tr: Tracks = vec![spans(&b)];
                for r in [Role::Sustain, Role::Stab, Role::Line] {
                    let notes =
                        roles::transcribe_role(r, &other.frames, other.sample_rate, &sk, false)
                            .map(|x| x.1)
                            .unwrap_or_default();
                    tr.push(spans(&notes));
                }
                systems.push(("規則(役割)".into(), tr, secs + t1.elapsed().as_secs_f64()));
            }
        }
        // ほかの道具(楽器の番号ごとのトラック)
        if let Some(dir) = ext_notes {
            let ext: Vec<serde_json::Value> =
                std::fs::read_to_string(dir.join(format!("{}.json", c.name)))
                    .ok()
                    .and_then(|t| serde_json::from_str(&t).ok())
                    .unwrap_or_default();
            let mut by: BTreeMap<u64, Vec<NoteSpan>> = BTreeMap::new();
            for v in ext
                .iter()
                .filter(|v| !v["is_drum"].as_bool().unwrap_or(false))
            {
                by.entry(v["program"].as_u64().unwrap_or(0))
                    .or_default()
                    .push(NoteSpan {
                        onset: v["onset"].as_f64().unwrap_or(0.0),
                        offset: v["offset"].as_f64().unwrap_or(0.0),
                        pitch: v["pitch"].as_u64().unwrap_or(0) as u8,
                    });
            }
            if !by.is_empty() {
                systems.push((
                    "YourMT3+(楽器番号)".into(),
                    by.into_values().collect(),
                    f64::NAN,
                ));
            }
        }
        for (name, est, secs) in systems {
            let s = mir_eval::multitrack_f(&truth, &est);
            rows.push((name.clone(), c.name.clone(), s, secs / dur));
            if labels.get(&c.name).is_some() && truth_nofx.len() < truth.len() {
                let s = mir_eval::multitrack_f(&truth_nofx, &est);
                rows.push((format!("{name}・効果音除く"), c.name.clone(), s, secs / dur));
            }
        }
    }
    println!("\n== トラック単位の採点(音符の F 値: 振り分ける前 → 後。比 = 後 ÷ 前)==");
    println!(
        "{:<26}{:<18}{:>8}{:>8}{:>8}{:>8}{:>10}{:>10}",
        "方式", "曲", "前", "後", "比", "漏れ", "K 正解/推定", "時間の倍率"
    );
    for (sys, song, s, t) in &rows {
        println!(
            "{:<26}{:<18}{:>8.3}{:>8.3}{:>8.2}{:>8.2}{:>10}{:>10.2}",
            sys,
            song,
            s.pre.f,
            s.post.f,
            s.ratio,
            s.leakage,
            format!("{}/{}", s.k_truth, s.k_estimate),
            t
        );
    }
    println!("\n-- 方式ごと(平均 / 最低の曲)--");
    let mut names: Vec<&String> = rows.iter().map(|r| &r.0).collect();
    names.dedup();
    names.sort();
    names.dedup();
    for n in names {
        let v: Vec<&(String, String, mir_eval::MultiTrackScores, f64)> =
            rows.iter().filter(|r| &r.0 == n).collect();
        let m = |f: &dyn Fn(&mir_eval::MultiTrackScores) -> f64| {
            v.iter().map(|r| f(&r.2)).sum::<f64>() / v.len() as f64
        };
        let lo = |f: &dyn Fn(&mir_eval::MultiTrackScores) -> f64| {
            v.iter().map(|r| f(&r.2)).fold(f64::MAX, f64::min)
        };
        println!(
            "{:<34} 前 {:.3}(最低 {:.3}、適合 {:.2}・再現 {:.2}) 後 {:.3}(最低 {:.3}) 比 {:.2} 漏れ {:.2} 曲数 {}",
            n,
            m(&|s| s.pre.f),
            lo(&|s| s.pre.f),
            m(&|s| s.pre.precision),
            m(&|s| s.pre.recall),
            m(&|s| s.post.f),
            lo(&|s| s.post.f),
            m(&|s| s.ratio),
            m(&|s| s.leakage),
            v.len()
        );
    }
}

/// 正解の音符と推定の音符を比べ、(当たりの数, 余分の分類ごとの数〈倍音・弾き直し・ドラム・そのほか〉)を返す
/// (`eval_diagnose` と同じ分け方)
fn note_classes(truth: &[NoteSpan], est: &[NoteSpan], drum_on: &[f64]) -> (usize, [usize; 4]) {
    let mut used = vec![false; est.len()];
    let mut hits = 0;
    for t in truth {
        let best = est
            .iter()
            .enumerate()
            .filter(|(j, e)| !used[*j] && e.pitch == t.pitch && (e.onset - t.onset).abs() <= 0.05)
            .min_by(|a, b| {
                (a.1.onset - t.onset)
                    .abs()
                    .total_cmp(&(b.1.onset - t.onset).abs())
            });
        if let Some((j, _)) = best {
            used[j] = true;
            hits += 1;
        }
    }
    let mut extra = [0usize; 4];
    for (j, e) in est.iter().enumerate() {
        if used[j] {
            continue;
        }
        let sounding = truth
            .iter()
            .filter(|t| t.onset - 0.05 <= e.onset && e.onset < t.offset);
        let mut k = 3;
        for t in sounding {
            let iv = e.pitch as i32 - t.pitch as i32;
            if [12, 19, 24, 28, 31].contains(&iv) {
                k = 0;
                break;
            }
            if iv == 0 && e.onset > t.onset + 0.05 {
                k = k.min(1);
            }
        }
        if k == 3 && drum_on.iter().any(|d| (d - e.onset).abs() <= 0.03) {
            k = 2;
        }
        extra[k] += 1;
    }
    (hits, extra)
}

/// 正解の音符を、近くの推定で分ける(`eval_diagnose` と同じ分け方):
/// 当たり・立ち上がりのずれ・オクターブ違い・隣の半音・ほかの高さ・無し
fn truth_classes(truth: &[NoteSpan], est: &[NoteSpan]) -> [usize; 6] {
    let mut used = vec![false; est.len()];
    let mut hit = vec![false; truth.len()];
    for (i, t) in truth.iter().enumerate() {
        let gap = |e: &NoteSpan| (e.onset - t.onset).abs();
        let best = est
            .iter()
            .enumerate()
            .filter(|(j, e)| !used[*j] && e.pitch == t.pitch && gap(e) <= 0.05)
            .min_by(|a, b| gap(a.1).total_cmp(&gap(b.1)));
        if let Some((j, _)) = best {
            used[j] = true;
            hit[i] = true;
        }
    }
    let mut out = [0usize; 6];
    for (t, hit) in truth.iter().zip(hit) {
        let near = |tol: f64| {
            est.iter()
                .filter(move |e| (e.onset - t.onset).abs() <= tol)
                .map(|e| (e.pitch as i32 - t.pitch as i32).abs())
        };
        let k = if hit {
            0
        } else if near(0.15).any(|iv| iv == 0) {
            1
        } else if near(0.05).any(|iv| iv % 12 == 0) {
            2
        } else if near(0.05).any(|iv| iv == 1) {
            3
        } else if near(0.05).next().is_some() {
            4
        } else {
            5
        };
        out[k] += 1;
    }
    out
}

/// 曲から起こした結果 1 つの採点
struct ReconRow {
    song: String,
    real: bool,
    system: String,
    score: mir_eval::MultiTrackScores,
    truth: [usize; 6],
    extra: [usize; 4],
}

impl ReconRow {
    fn new(
        c: &Case,
        system: &str,
        truth: &[Vec<NoteSpan>],
        est: &[Vec<NoteSpan>],
        drums: &[f64],
    ) -> ReconRow {
        let flat: Vec<NoteSpan> = truth.iter().flatten().copied().collect();
        let all: Vec<NoteSpan> = est.iter().flatten().copied().collect();
        ReconRow {
            song: c.name.clone(),
            real: !c.pitched.is_empty(),
            system: system.to_string(),
            score: mir_eval::multitrack_f(truth, est),
            truth: truth_classes(&flat, &all),
            extra: note_classes(&flat, &all, drums).1,
        }
    }
}

/// 採点の正解: 音程のあるトラックごとの音符と、ドラムの打点。自動生成の曲はパートの正解から
fn recon_truth(c: &Case) -> (Vec<(String, Vec<NoteSpan>)>, Vec<f64>) {
    use recon::PartKind;
    if c.pitched.is_empty() {
        let truth = c
            .parts
            .iter()
            .filter(|p| p.kind != PartKind::Drums && !p.truth.is_empty())
            .map(|p| (format!("{:?}", p.kind), p.truth.clone()))
            .collect();
        let drums = c
            .parts
            .iter()
            .filter(|p| p.kind == PartKind::Drums)
            .flat_map(|p| p.truth.iter().map(|n| n.onset))
            .collect();
        return (truth, drums);
    }
    let truth = c
        .pitched
        .iter()
        .filter_map(|n| c.tracks.iter().find(|t| &t.0 == n).cloned())
        .collect();
    let kit = |name: &str| {
        c.song.as_ref().is_some_and(|(p, _)| {
            p.tracks.iter().any(|t| {
                t.name == name && t.device.as_ref().is_some_and(|d| d.source.is_drum_kit())
            })
        })
    };
    let drums = c
        .tracks
        .iter()
        .filter(|t| kit(&t.0))
        .flat_map(|t| t.1.iter().map(|n| n.onset))
        .collect();
    (truth, drums)
}

fn cand_span(n: &glaux_engine::notefit::Note) -> NoteSpan {
    NoteSpan {
        onset: n.start,
        offset: n.end,
        pitch: n.pitch,
    }
}

/// 音符(始まりの順)ごとの正解のトラック。同じ音符を鳴らすトラックが複数あれば、音符の多い方
fn truth_labels(
    truth: &[Vec<NoteSpan>],
    notes: &[glaux_engine::notefit::Note],
) -> Vec<Option<usize>> {
    let mut label: Vec<Option<usize>> = vec![None; notes.len()];
    let mut order: Vec<usize> = (0..truth.len()).collect();
    order.sort_by_key(|t| std::cmp::Reverse(truth[*t].len()));
    for t in order {
        for n in &truth[t] {
            let gap = |i: usize| (notes[i].start - n.onset).abs();
            let from = notes.partition_point(|m| m.start < n.onset - 0.05);
            let to = notes.partition_point(|m| m.start <= n.onset + 0.05);
            let best = (from..to)
                .filter(|i| label[*i].is_none() && notes[*i].pitch == n.pitch)
                .min_by(|a, b| gap(*a).total_cmp(&gap(*b)));
            if let Some(i) = best {
                label[i] = Some(t);
            }
        }
    }
    label
}

/// 音符を今の版と同じ声部(旋律・ベース・和音)に分ける
fn voice_tracks(v: &[recon::RawNote]) -> Vec<Vec<NoteSpan>> {
    use recon::PartKind;
    recon::split_voices(v, &[PartKind::Melody, PartKind::Bass, PartKind::Poly])
        .iter()
        .map(|v| {
            v.iter()
                .map(|n| NoteSpan {
                    onset: n.start,
                    offset: n.end,
                    pitch: n.pitch,
                })
                .collect()
        })
        .collect()
}

/// 採点の表: 曲ごと(`songs` のとき)と、自分の曲・自動生成の曲の平均
fn print_recon_rows(rows: &[ReconRow], songs: impl Fn(&ReconRow) -> bool) {
    println!("\n== 振り分ける前 → 後の F 値と、失点の中身(正解の割合・余分の数)==");
    let header = format!(
        "{:<18}{:<16}{:>7}{:>7}{:>7}{:>7}{:>8} |{:>7}{:>7}{:>7}{:>7}{:>7}{:>7} |{:>7}{:>8}{:>7}{:>7}",
        "曲", "方式", "前", "後", "比", "漏れ", "K 正/推", "当たり", "ずれ", "oct", "半音",
        "ほか", "無し", "倍音", "弾き直し", "ドラム", "ほか"
    );
    println!("{header}");
    let print = |song: &str, v: &[&ReconRow]| {
        let n = v.len() as f64;
        let m = |f: &dyn Fn(&ReconRow) -> f64| v.iter().map(|r| f(r)).sum::<f64>() / n;
        let total: usize = v.iter().map(|r| r.truth.iter().sum::<usize>()).sum();
        print!(
            "{:<18}{:<16}{:>7.3}{:>7.3}{:>7.2}{:>7.2}{:>8} |",
            song,
            v[0].system,
            m(&|r| r.score.pre.f),
            m(&|r| r.score.post.f),
            m(&|r| r.score.ratio),
            m(&|r| r.score.leakage),
            format!(
                "{:.1}/{:.1}",
                m(&|r| r.score.k_truth as f64),
                m(&|r| r.score.k_estimate as f64)
            )
        );
        for k in 0..6 {
            let x: usize = v.iter().map(|r| r.truth[k]).sum();
            print!("{:>7.3}", x as f64 / total.max(1) as f64);
        }
        print!(" |");
        for k in 0..4 {
            print!("{:>7}", v.iter().map(|r| r.extra[k]).sum::<usize>());
        }
        println!();
    };
    for r in rows.iter().filter(|r| songs(r)) {
        print(&r.song, &[r]);
    }
    let mut names: Vec<&str> = Vec::new();
    for r in rows {
        if !names.contains(&r.system.as_str()) {
            names.push(&r.system);
        }
    }
    for (label, real) in [("平均・自分の曲", true), ("平均・自動生成", false)] {
        for n in &names {
            let v: Vec<&ReconRow> = rows
                .iter()
                .filter(|r| r.real == real && r.system == *n)
                .collect();
            if !v.is_empty() {
                print(label, &v);
            }
        }
    }
}

/// 折り畳んだテンソルによる決め直しと振り分け(`glaux_engine::tensor_fold`、調査文書 13.26 節)を、今の版と比べる。
/// 解析に渡すのは曲全体の音(`frames` と `side`)だけ。曲のトラックの音符は採点にだけ使う
fn eval_tensor(cases: &[Case]) {
    use glaux_engine::{notefit::Note as Cand, tensor_fold as tf};
    use recon::{NoteMethod, PartKind};
    let debug = std::env::var("RECON_TENSOR_DEBUG").is_ok();
    let span = cand_span;
    let to_raw = |n: &Cand| recon::RawNote {
        start: n.start,
        end: n.end,
        pitch: n.pitch,
        vel: n.vel,
    };
    let mut rows: Vec<ReconRow> = Vec::new();
    const COSTS: [f64; 5] = [0.1, 0.2, 0.35, 0.6, 1.0];
    let mut grid_scores: Vec<(bool, Vec<f64>)> = Vec::new();
    println!("\n== 折り畳んだテンソルの解析(曲全体の音だけから)==");
    println!(
        "{:<18}{:>8}{:>8}{:>8}{:>8}{:>6}{:>6}{:>6}{:>7}{:>7}{:>7}{:>7}{:>8}",
        "曲",
        "谷 dB",
        "補正",
        "拍の割合",
        "区間",
        "種類",
        "ループ",
        "差分層",
        "|pan|",
        "広がり",
        "揃い",
        "つなぎ",
        "倍率"
    );
    for c in cases {
        let (truth, drum_on) = recon_truth(c);
        if truth.is_empty() {
            continue;
        }
        // ここから先の解析の入力は、曲全体の音だけ
        let (mix, side, sr) = (&c.frames[..], c.side.as_deref(), c.sample_rate);
        let Ok(sk) = recon::analyze(mix, sr, Default::default()) else {
            continue;
        };
        let Ok(base) = recon::transcribe_part(
            mix,
            sr,
            PartKind::Poly,
            NoteMethod::BasicPitch,
            sk.tuning_cents,
        ) else {
            continue;
        };
        let loose = recon::transcribe_candidates(mix, sr, PartKind::Poly).unwrap_or_default();
        let base_c: Vec<Cand> = base
            .iter()
            .map(|n| Cand {
                start: n.start,
                end: n.end,
                pitch: n.pitch,
                vel: n.vel,
            })
            .collect();
        // 左右の差だけの音から起こした候補も足す(中央の音が消えるので、広げた音・片側の音が見えやすい)
        let mut both = loose.clone();
        if let Some(s) = side {
            for n in recon::transcribe_candidates(s, sr, PartKind::Poly).unwrap_or_default() {
                let known = loose
                    .iter()
                    .any(|m| m.pitch == n.pitch && (m.start - n.start).abs() <= 0.05);
                if !known {
                    both.push(n);
                }
            }
        }
        let bass = glaux_engine::bassline::transcribe(
            mix,
            sr,
            sk.tuning_cents,
            &sk.beats,
            &Default::default(),
        );
        let t0 = std::time::Instant::now();
        let opts = tf::RefineOptions::default();
        let grid = tf::BarGrid::new(
            &sk.beats,
            &sk.downbeats,
            sk.beats_per_bar.unwrap_or(4) as usize,
        );
        let x = tf::analyze(mix, side, sr, sk.tuning_cents, grid, &opts.tensor);
        let run = |cands: &[Cand], o: &tf::RefineOptions| {
            tf::refine_and_cluster_with_tensor(&x, cands, o)
        };
        let main = run(&base_c, &opts);
        let secs = t0.elapsed().as_secs_f64();
        println!(
            "{:<18}{:>8.1}{:>8}{:>8.2}{:>8}{:>6}{:>6}{:>6}{:>7.2}{:>7.2}{:>7.2}{:>7}{:>8.3}",
            c.name,
            x.pump.depth_db,
            if x.pump.significant {
                "する"
            } else {
                "しない"
            },
            x.pump.support(),
            x.sections.sections.len(),
            x.sections.groups,
            x.sections.loop_bars,
            x.sections.layers.len(),
            x.stereo.pan,
            x.stereo.width,
            x.stereo.coherence,
            main.merged,
            secs / (mix.len() as f64 / sr as f64)
        );
        let voices = voice_tracks;
        let tracks = |r: &tf::TensorResult| -> Vec<Vec<NoteSpan>> {
            r.tracks()
                .iter()
                .map(|t| t.iter().map(span).collect())
                .collect()
        };
        let merged: Vec<recon::RawNote> = main.notes.iter().map(|n| to_raw(&n.note)).collect();
        // ベースの別経路(曲全体の音から)を 1 トラックにし、候補は C3 以上だけにする
        let above: Vec<Cand> = loose.iter().filter(|n| n.pitch >= 48).copied().collect();
        let mut with_bass = tracks(&run(&above, &opts));
        with_bass.push(bass.iter().map(span).collect());
        let loose_raw: Vec<recon::RawNote> = loose.iter().map(to_raw).collect();
        let mut systems: Vec<(&'static str, Vec<Vec<NoteSpan>>)> = vec![
            ("今・1 つ", vec![base_c.iter().map(span).collect()]),
            ("今・声部", voices(&base)),
            ("今・つなぎ+声部", voices(&merged)),
            ("今・柱1", tracks(&main)),
            ("緩い・声部", voices(&loose_raw)),
            ("緩い・柱1", tracks(&run(&loose, &opts))),
        ];
        // 緩い候補の柱1 から、手がかりを 1 つずつ外す
        type Off = fn(&mut tf::RefineOptions);
        let without: [(&'static str, Off); 5] = [
            ("  補正なし", |o| o.depump = false),
            ("  つなぎなし", |o| o.merge = false),
            ("  左右なし", |o| o.stereo = false),
            ("  区間なし", |o| o.sections = false),
            ("  声部なし", |o| o.voices = false),
        ];
        for (name, off) in without {
            let mut o = opts;
            off(&mut o);
            systems.push((name, tracks(&run(&loose, &o))));
        }
        systems.push(("  Side の候補も", tracks(&run(&both, &opts))));
        systems.push(("  ベース別経路", with_bass));
        let notes: Vec<Vec<NoteSpan>> = truth.iter().map(|t| t.1.clone()).collect();
        // 候補の出し方と、トラックを増やす重みの組
        {
            let mut v = Vec::new();
            for cands in [&base_c, &loose] {
                for source_cost in COSTS {
                    let o = tf::RefineOptions {
                        source_cost,
                        ..opts
                    };
                    v.push(
                        mir_eval::multitrack_f(&notes, &tracks(&run(cands, &o)))
                            .post
                            .f,
                    );
                }
            }
            grid_scores.push((!c.pitched.is_empty(), v));
        }
        for (system, est) in systems {
            rows.push(ReconRow::new(c, system, &notes, &est, &drum_on));
        }
        if debug {
            println!("  位置ごとのゲイン: {:.2?}", x.pump.gain);
            println!(
                "  区間: {}",
                x.sections
                    .sections
                    .iter()
                    .map(|s| format!("{}-{}:{}", s.bars.start, s.bars.end, s.group))
                    .collect::<Vec<_>>()
                    .join(" ")
            );
            for l in &main.levels {
                let mut est = vec![Vec::new(); l.k];
                for (n, z) in main.notes.iter().zip(&l.source) {
                    est[*z].push(span(&n.note));
                }
                let s = mir_eval::multitrack_f(&notes, &est);
                println!("  k={} ばらつき {:.3} 後 {:.3}", l.k, l.spread, s.post.f);
            }
            for (name, t) in &truth {
                let hits: Vec<&tf::NoteCue> = main
                    .notes
                    .iter()
                    .filter(|n| {
                        t.iter().any(|x| {
                            x.pitch == n.note.pitch && (x.onset - n.note.start).abs() <= 0.05
                        })
                    })
                    .collect();
                if hits.is_empty() {
                    println!("  {name:<14} 当たり    0/{}", t.len());
                    continue;
                }
                let stat = |f: &dyn Fn(&tf::NoteCue) -> f32| {
                    let v: Vec<f32> = hits.iter().map(|h| f(h)).collect();
                    let m = v.iter().sum::<f32>() / v.len().max(1) as f32;
                    let s =
                        v.iter().map(|x| (x - m) * (x - m)).sum::<f32>() / v.len().max(1) as f32;
                    format!("{m:.2}±{:.2}", s.sqrt())
                };
                println!(
                    "  {name:<14} 当たり {:>4}/{:<5} pan {} 広がり {} 揃い {} 高さ {} 倍音 {} 繰り返し {}",
                    hits.len(),
                    t.len(),
                    stat(&|h| h.pan),
                    stat(&|h| h.width),
                    stat(&|h| h.coherence),
                    stat(&|h| h.note.pitch as f32),
                    stat(&|h| h.brightness),
                    stat(&|h| h.repetition)
                );
            }
        }
    }
    print_recon_rows(&rows, |r| r.real || debug);
    for (label, real) in [("自分の曲", true), ("自動生成", false)] {
        let grid_scores: Vec<&Vec<f64>> = grid_scores
            .iter()
            .filter(|x| x.0 == real)
            .map(|x| &x.1)
            .collect();
        if grid_scores.len() < 2 {
            continue;
        }
        println!("\n-- 振り分けた後の F: トラックを増やす重みごと({label}の平均)--");
        let n = grid_scores.len() as f64;
        for (i, name) in ["今の候補", "緩い候補"].iter().enumerate() {
            print!("{name}:");
            for (j, cost) in COSTS.iter().enumerate() {
                let k = i * COSTS.len() + j;
                let m = grid_scores.iter().map(|v| v[k]).sum::<f64>() / n;
                print!("  {cost} → {m:.3}");
            }
            let picks = i * COSTS.len()..(i + 1) * COSTS.len();
            let held: f64 = (0..grid_scores.len())
                .map(|out| {
                    let others = |k: usize| -> f64 {
                        (0..grid_scores.len())
                            .filter(|s| *s != out)
                            .map(|s| grid_scores[s][k])
                            .sum()
                    };
                    let k = picks
                        .clone()
                        .max_by(|a, b| others(*a).total_cmp(&others(*b)))
                        .unwrap_or(picks.start);
                    grid_scores[out][k]
                })
                .sum::<f64>()
                / n;
            println!("  1 曲を抜いた交差検証 {held:.3}");
        }
    }
}

/// 評価する曲 1 つの、柱2 の解析
struct PhaseSong<'a> {
    case: &'a Case,
    real: bool,
    /// 交差検証で一緒に抜く組(自分の曲は 1 曲ずつ、自動生成の曲は 4 組)
    fold: usize,
    truth: Vec<Vec<NoteSpan>>,
    drums: Vec<f64>,
    tensor: glaux_engine::tensor_fold::TensorAnalysis,
    field: glaux_engine::phase_carrier::PhaseField,
    /// 曲全体の音から推定した骨組みと、チューニングのずれ(セント)
    skeleton: recon::Skeleton,
    tuning: f64,
    /// 譜起こしのモデルの活性(曲全体の音・左右の差)
    priors: (
        glaux_engine::phase_carrier::PitchPrior,
        Option<glaux_engine::phase_carrier::PitchPrior>,
    ),
    /// 候補の集合([`PHASE_SETS`] の並び)
    sets: Vec<PhaseSet>,
    base: Vec<recon::RawNote>,
}

impl PhaseSong<'_> {
    /// 手がかりの材料(曲全体の音から求めたものだけ)
    fn context(&self) -> glaux_engine::phase_carrier::Context<'_> {
        glaux_engine::phase_carrier::Context {
            beats: &self.skeleton.beats,
            mid: Some(&self.priors.0),
            side: self.priors.1.as_ref(),
        }
    }
}

/// 候補と手がかりと、正解の音符に当たったか(学習と採点にだけ使う)
struct PhaseSet {
    notes: Vec<glaux_engine::notefit::Note>,
    x: Vec<Vec<f32>>,
    hit: Vec<bool>,
}

const PHASE_SETS: [&str; 4] = ["緩い", "緩い+Side", "全部(Side なし)", "全部"];

/// 位相の手がかりの評価の材料を曲ごとにそろえる。解析に渡すのは曲全体の音(`frames` と `side`)だけ。
/// `harmonic` なら、拍などの骨組みの後で、打楽器の層を差し引いた音に差し替える
fn phase_songs(cases: &[Case], harmonic: bool) -> Vec<PhaseSong<'_>> {
    use glaux_engine::phase_carrier as pc;
    use glaux_engine::{notefit::Note as Cand, tensor_fold as tf};
    use recon::{NoteMethod, PartKind};
    println!("\n== 位相の手がかり: 候補の数・当たりの上限・時間(曲全体の音だけから)==");
    let mut songs: Vec<PhaseSong> = Vec::new();
    for c in cases {
        let (truth, drums) = recon_truth(c);
        if truth.is_empty() {
            continue;
        }
        let truth: Vec<Vec<NoteSpan>> = truth.into_iter().map(|t| t.1).collect();
        // ここから先の解析の入力は、曲全体の音だけ
        let (mix, side, sr) = (&c.frames[..], c.side.as_deref(), c.sample_rate);
        let Ok(sk) = recon::analyze(mix, sr, Default::default()) else {
            continue;
        };
        let tuning = sk.tuning_cents;
        let layers = if harmonic {
            let mut channels = vec![mix];
            channels.extend(side);
            glaux_engine::separate::hpss_channels(&channels)
        } else {
            Vec::new()
        };
        let mix = layers.first().map_or(mix, |l| &l.harmonic[..]);
        let side = side.map(|s| layers.get(1).map_or(s, |l| &l.harmonic[..]));
        let (Ok(base), Ok((loose, prior))) = (
            recon::transcribe_part(mix, sr, PartKind::Poly, NoteMethod::BasicPitch, tuning),
            recon::candidates_with_prior(mix, sr),
        ) else {
            continue;
        };
        let side_prior = side.and_then(|s| recon::candidates_with_prior(s, sr).ok());
        let mut both = loose.clone();
        for n in side_prior.iter().flat_map(|s| &s.0) {
            let known = |m: &Cand| m.pitch == n.pitch && (m.start - n.start).abs() <= 0.05;
            if !loose.iter().any(known) {
                both.push(*n);
            }
        }
        let grid = tf::BarGrid::new(
            &sk.beats,
            &sk.downbeats,
            sk.beats_per_bar.unwrap_or(4) as usize,
        );
        let tensor = tf::analyze(mix, side, sr, tuning, grid, &Default::default());
        let secs = mix.len() as f64 / sr as f64;
        let t0 = std::time::Instant::now();
        let field = pc::PhaseField::new(mix, side, sr, tuning);
        let field_secs = t0.elapsed().as_secs_f64();
        let cx = pc::Context {
            beats: &sk.beats,
            mid: Some(&prior),
            side: side_prior.as_ref().map(|s| &s.1),
        };
        let all = pc::propose(&field, &both);
        let x = pc::describe(&field, &all, &cx);
        let all_secs = t0.elapsed().as_secs_f64();
        let hits = |notes: &[Cand]| -> Vec<bool> {
            let mut hit = vec![false; notes.len()];
            for t in truth.iter().flatten() {
                let gap = |n: &Cand| (n.start - t.onset).abs();
                let best = (0..notes.len())
                    .filter(|j| !hit[*j] && notes[*j].pitch == t.pitch && gap(&notes[*j]) <= 0.05)
                    .min_by(|a, b| gap(&notes[*a]).total_cmp(&gap(&notes[*b])));
                if let Some(j) = best {
                    hit[j] = true;
                }
            }
            hit
        };
        let set = |notes: Vec<Cand>| PhaseSet {
            x: pc::describe(&field, &notes, &cx),
            hit: hits(&notes),
            notes,
        };
        let without_side = pc::propose(&field, &loose);
        let sets = vec![
            set(loose),
            set(both),
            set(without_side),
            PhaseSet {
                hit: hits(&all),
                notes: all,
                x,
            },
        ];
        let n = truth.iter().map(|t| t.len()).sum::<usize>();
        print!("{:<18}正解 {n:>5}", c.name);
        for (name, s) in PHASE_SETS.iter().zip(&sets) {
            let h = s.hit.iter().filter(|h| **h).count();
            print!("  {name} {} ({:.3})", s.notes.len(), h as f64 / n as f64);
        }
        println!(
            "  時間: 位相場 {:.2}% 全体 {:.2}%",
            100.0 * field_secs / secs,
            100.0 * all_secs / secs
        );
        let real = !c.pitched.is_empty();
        let same = songs.iter().filter(|s| s.real == real).count();
        songs.push(PhaseSong {
            case: c,
            real,
            fold: if real { 100 + same } else { same % 4 },
            truth,
            drums,
            tensor,
            field,
            skeleton: sk,
            tuning,
            priors: (prior, side_prior.map(|s| s.1)),
            sets,
            base,
        });
    }
    songs
}

/// 候補の集合 `set` で学ぶ曲を `keep` で選んで、手がかりの重みを求める
fn phase_fit(
    songs: &[PhaseSong],
    set: usize,
    without: &[glaux_engine::phase_carrier::Cue],
    keep: impl Fn(&PhaseSong) -> bool,
) -> glaux_engine::phase_carrier::EvidenceModel {
    let rows: Vec<(&[f32], bool)> = songs
        .iter()
        .filter(|s| keep(s))
        .flat_map(|s| {
            let s = &s.sets[set];
            s.x.iter().map(|x| &x[..]).zip(s.hit.iter().copied())
        })
        .collect();
    glaux_engine::phase_carrier::EvidenceModel::fit(&rows, without)
}

/// 曲ごとの重み(その曲の組を抜いて学んだもの。自分の曲が 2 曲に満たない回は同梱のもの)。`own` なら自分の曲だけから学ぶ
fn phase_models(
    songs: &[PhaseSong],
    set: usize,
    without: &[glaux_engine::phase_carrier::Cue],
    own: bool,
) -> Vec<glaux_engine::phase_carrier::EvidenceModel> {
    use glaux_engine::phase_carrier::EvidenceModel;
    if songs.iter().filter(|s| s.real).count() < 2 {
        return vec![EvidenceModel::builtin(true); songs.len()];
    }
    let mut folds: Vec<usize> = songs.iter().map(|s| s.fold).collect();
    folds.sort_unstable();
    folds.dedup();
    let by_fold: BTreeMap<usize, EvidenceModel> = folds
        .iter()
        .map(|f| {
            let keep = |s: &PhaseSong| s.fold != *f && (s.real || !own);
            (*f, phase_fit(songs, set, without, keep))
        })
        .collect();
    songs.iter().map(|s| by_fold[&s.fold].clone()).collect()
}

/// 位相の手がかりによる候補の選び直し(`glaux_engine::phase_carrier`、調査文書 13.27 節)を、今の版・折り畳みと比べる。
///
/// 解析に渡すのは曲全体の音(`frames` と `side`)だけ。正解の音符は、手がかりの重みの学習と採点にだけ使う。
/// 自分の曲が 2 曲以上あれば、試す曲(の組)を抜いて学んだ重みで測る。無ければ同梱の重みをそのまま当てる(見ていない曲での確かめ)。
/// `save` には、この回のすべての曲で学んだ重みを書き出す
fn eval_phase(cases: &[Case], save: Option<&Path>) {
    use glaux_engine::phase_carrier::{self as pc, Cue, EvidenceModel};
    use glaux_engine::{notefit::Note as Cand, tensor_fold as tf};
    let songs = phase_songs(cases, false);
    let cross = songs.iter().filter(|s| s.real).count() >= 2;
    let models = |set: usize, without: &[Cue], own: bool| phase_models(&songs, set, without, own);
    let to_raw = |n: &Cand| recon::RawNote {
        start: n.start,
        end: n.end,
        pitch: n.pitch,
        vel: n.vel,
    };
    let cluster = |s: &PhaseSong, notes: &[Cand], o: &tf::RefineOptions| -> Vec<Vec<NoteSpan>> {
        tf::refine_and_cluster_with_tensor(&s.tensor, notes, o)
            .tracks()
            .iter()
            .map(|t| t.iter().map(cand_span).collect())
            .collect()
    };
    // 柱2 で選んだ後は、つなぐ処理は済んでいる
    let after = tf::RefineOptions {
        merge: false,
        ..Default::default()
    };
    let refine = |s: &PhaseSong, set: usize, m: &EvidenceModel, coverage: f32| -> pc::Refined {
        let o = pc::RefineOptions {
            coverage,
            ..Default::default()
        };
        pc::refine_described(&s.field, &s.sets[set].notes, &s.sets[set].x, m, &o)
    };
    let coverage = pc::RefineOptions::default().coverage;
    let mut rows: Vec<ReconRow> = Vec::new();
    let mut push = |s: &PhaseSong, name: &str, est: Vec<Vec<NoteSpan>>| {
        rows.push(ReconRow::new(s.case, name, &s.truth, &est, &s.drums));
    };
    // 比べる相手
    for s in &songs {
        let loose = &s.sets[0].notes;
        push(s, "今・声部", voice_tracks(&s.base));
        let raw: Vec<_> = loose.iter().map(to_raw).collect();
        push(s, "緩い・声部", voice_tracks(&raw));
        push(s, "緩い・柱1", cluster(s, loose, &Default::default()));
        let wobble: Vec<Cand> = pc::track_wobble_carriers(&s.field)
            .iter()
            .map(|n| n.note)
            .collect();
        push(s, "経路だけ", vec![wobble.iter().map(cand_span).collect()]);
        // 緩い候補の低い音(E4 以下)が無い所だけ、経路の音符で埋める
        let mut mixed = loose.clone();
        mixed.extend(wobble.iter().filter(|w| {
            !loose
                .iter()
                .any(|n| n.pitch <= 64 && n.start < w.end && n.end > w.start)
        }));
        push(
            s,
            "緩い+空白に経路",
            cluster(s, &mixed, &Default::default()),
        );
    }
    // 柱2
    const NO_SIDE: &[Cue] = &[Cue::SidePrior];
    let main = models(3, &[], false);
    let mut dropped = [[0usize; 5]; 2];
    for (set, name) in PHASE_SETS.iter().enumerate() {
        let without = if set % 2 == 0 { NO_SIDE } else { &[] };
        let m = models(set, without, false);
        for (s, m) in songs.iter().zip(&m) {
            let r = refine(s, set, m, coverage);
            push(s, &format!("{name}+柱2"), cluster(s, &r.notes, &after));
        }
    }
    for (s, m) in songs.iter().zip(&main) {
        let r = refine(s, 3, m, coverage);
        let d = &mut dropped[usize::from(!s.real)];
        d.iter_mut().zip(r.dropped).for_each(|(a, b)| *a += b);
        d[4] += r.notes.len();
        let raw: Vec<_> = r.notes.iter().map(to_raw).collect();
        push(s, "全部+柱2・声部", voice_tracks(&raw));
    }
    if cross {
        for (s, m) in songs.iter().zip(&models(3, &[], true)) {
            let r = refine(s, 3, m, coverage);
            push(s, "  自分の曲で学ぶ", cluster(s, &r.notes, &after));
        }
        let seen = phase_fit(&songs, 3, &[], |_| true);
        for s in &songs {
            let r = refine(s, 3, &seen, coverage);
            push(s, "  (見た曲)", cluster(s, &r.notes, &after));
        }
        let off: [(&str, &[Cue]); 11] = [
            ("基本なし", &[Cue::Basic]),
            ("立ち上がりなし", &[Cue::Attack]),
            ("位相なし", &[Cue::Phase]),
            ("倍音なし", &[Cue::Ghost]),
            ("調波なし", &[Cue::Harmonic]),
            ("定理 3 種なし", &[Cue::Phase, Cue::Ghost, Cue::Harmonic]),
            ("経路なし", &[Cue::Carrier]),
            ("繰り返しなし", &[Cue::Repeat]),
            ("Side 活性なし", &[Cue::SidePrior]),
            ("モデルなし", &[Cue::Prior, Cue::SidePrior]),
            (
                "定理 3 種だけ",
                &[
                    Cue::Attack,
                    Cue::Carrier,
                    Cue::Repeat,
                    Cue::Prior,
                    Cue::SidePrior,
                ],
            ),
        ];
        for (name, without) in off {
            for (s, m) in songs.iter().zip(&models(3, without, false)) {
                let r = refine(s, 3, m, coverage);
                push(s, &format!("  {name}"), cluster(s, &r.notes, &after));
            }
        }
    }
    print_recon_rows(&rows, |r| r.real && !r.system.starts_with("  "));
    for (label, d) in [("自分の曲", dropped[0]), ("自動生成", dropped[1])] {
        println!(
            "{label}: 残した {} / 落とした 続き {}・倍音 {}・音程なし {}・証拠不足 {}",
            d[4], d[0], d[1], d[2], d[3]
        );
    }
    // 残す量と、トラックを増やす重みの組
    const COVERAGES: [f32; 5] = [0.4, 0.5, 0.65, 0.8, 1.0];
    const COSTS: [f64; 4] = [0.2, 0.35, 0.6, 1.0];
    for (label, real) in [("自分の曲", true), ("自動生成", false)] {
        let grid: Vec<Vec<f64>> = songs
            .iter()
            .zip(&main)
            .filter(|(s, _)| s.real == real)
            .map(|(s, m)| {
                let mut v = Vec::new();
                for coverage in COVERAGES {
                    let r = refine(s, 3, m, coverage);
                    for source_cost in COSTS {
                        let o = tf::RefineOptions {
                            source_cost,
                            ..after
                        };
                        let est = cluster(s, &r.notes, &o);
                        v.push(mir_eval::multitrack_f(&s.truth, &est).post.f);
                    }
                }
                v
            })
            .collect();
        if grid.len() < 2 {
            continue;
        }
        println!(
            "\n-- 後の F: 覆う割合の見積もり(行)× トラックを増やす重み(列 {COSTS:?})・{label} --"
        );
        let total = |skip: usize, k: usize| -> f64 {
            let it = grid.iter().enumerate().filter(|(i, _)| *i != skip);
            it.map(|(_, v)| v[k]).sum()
        };
        for (i, c) in COVERAGES.iter().enumerate() {
            print!("{c:>5}:");
            for j in 0..COSTS.len() {
                let m = total(usize::MAX, i * COSTS.len() + j) / grid.len() as f64;
                print!("  {m:.3}");
            }
            println!();
        }
        let held: f64 = (0..grid.len())
            .map(|out| {
                let k = (0..COVERAGES.len() * COSTS.len())
                    .max_by(|a, b| total(out, *a).total_cmp(&total(out, *b)))
                    .unwrap_or(0);
                grid[out][k]
            })
            .sum::<f64>()
            / grid.len() as f64;
        println!("1 曲を抜いて組を選んだ値 {held:.3}");
    }
    if let Some(path) = save {
        let v = [
            phase_fit(&songs, 3, &[], |_| true),
            phase_fit(&songs, 3, &[Cue::Prior, Cue::SidePrior], |_| true),
        ];
        match serde_json::to_string(&v).map(|s| std::fs::write(path, s + "\n")) {
            Ok(Ok(())) => println!("重みを書き出しました: {}", path.display()),
            e => eprintln!("重みを書き出せません: {e:?}"),
        }
    }
}

/// 足し引きして鳴らして確かめる段(`glaux_engine::inverse_render`、調査文書 13.28 節)を、今の版・折り畳み・選び直しと比べる。
///
/// 解析に渡すのは曲全体の音(`frames` と `side`)だけ。正解の音符は、手がかりの重みの学習(試す曲は抜く)・採点と、
/// 「響きの差が縮む向き」と「正解に近づく向き」が同じかを先に確かめる表にだけ使う
fn eval_inverse(cases: &[Case]) {
    use glaux_engine::inverse_render as ir;
    use glaux_engine::phase_carrier as pc;
    use glaux_engine::{notefit::Note as Cand, tensor_fold as tf};
    let songs = phase_songs(cases, false);
    let models = phase_models(&songs, 3, &[], false);
    let after = tf::RefineOptions {
        merge: false,
        ..Default::default()
    };
    let cluster = |s: &PhaseSong, notes: &[Cand], o: &tf::RefineOptions| -> Vec<Vec<NoteSpan>> {
        tf::refine_and_cluster_with_tensor(&s.tensor, notes, o)
            .tracks()
            .iter()
            .map(|t| t.iter().map(cand_span).collect())
            .collect()
    };
    let from_span = |n: &NoteSpan| Cand {
        start: n.onset,
        end: n.offset,
        pitch: n.pitch,
        vel: 100,
    };
    let options = |residual, adapt, octave, low_voice| ir::InverseOptions {
        rescore: ir::RescoreOptions {
            residual,
            adapt,
            octave,
        },
        low_voice,
    };
    let variants = [
        ("柱3", options(true, true, false, true)),
        ("  低音の選択なし", options(true, true, false, false)),
        ("  残りだけ", options(true, false, false, false)),
        ("  学び直しだけ", options(false, true, false, false)),
        ("  低音の選択だけ", options(false, false, false, true)),
        ("  +オクターブ", options(true, true, true, false)),
        ("  オクターブだけ", options(false, false, true, false)),
    ];
    let mut rows: Vec<ReconRow> = Vec::new();
    // 曲ごとの (名前, 音符の数, 前の F, 響きの差) の並び
    let mut gaps: Vec<Vec<(&str, usize, f64, ir::Gap)>> = Vec::new();
    let mut first: Vec<Vec<(&str, usize, f64, ir::Gap)>> = Vec::new();
    println!("\n== 低い音を鳴らして選ぶ(低い音の響きの差 dB: 選び直した音符 / 経路)==");
    for (s, m) in songs.iter().zip(&models) {
        let (audio, sr) = (&s.case.frames[..], s.case.sample_rate);
        let set = &s.sets[3];
        let original = ir::Spectrum::new(audio, sr, s.tuning);
        let flat: Vec<NoteSpan> = s.truth.iter().flatten().copied().collect();
        let gap = |name: &'static str, notes: &[Cand]| {
            let est: Vec<NoteSpan> = notes.iter().map(cand_span).collect();
            let f = mir_eval::multitrack_f(&s.truth, &[est]).pre.f;
            let g = ir::resynthesis_gap(&s.field, &original, notes, sr, audio.len());
            (name, notes.len(), f, g)
        };
        let mut push = |name: &str, est: Vec<Vec<NoteSpan>>| {
            rows.push(ReconRow::new(s.case, name, &s.truth, &est, &s.drums));
        };
        let p: Vec<f32> = set.x.iter().map(|x| m.probability(x)).collect();
        // 比べる相手
        let base: Vec<Cand> = s
            .base
            .iter()
            .map(|n| Cand {
                start: n.start,
                end: n.end,
                pitch: n.pitch,
                vel: n.vel,
            })
            .collect();
        push("今・声部", voice_tracks(&s.base));
        let folded =
            tf::refine_and_cluster_with_tensor(&s.tensor, &s.sets[0].notes, &Default::default())
                .tracks();
        push(
            "緩い・柱1",
            folded
                .iter()
                .map(|t| t.iter().map(cand_span).collect())
                .collect(),
        );
        let second = pc::refine_described(&s.field, &set.notes, &set.x, m, &Default::default());
        push("全部+柱2", cluster(s, &second.notes, &after));
        let wobble: Vec<Cand> = pc::track_wobble_carriers(&s.field)
            .iter()
            .map(|n| n.note)
            .collect();
        push("経路だけ", vec![wobble.iter().map(cand_span).collect()]);
        // 柱3
        let song = ir::Song {
            field: &s.field,
            audio,
            sample_rate: sr,
            tuning_cents: s.tuning,
        };
        let secs = audio.len() as f64 / sr as f64;
        let mut last = Vec::new();
        for (name, o) in &variants {
            let t0 = std::time::Instant::now();
            let r = ir::refine(&song, &set.notes, &set.x, &p, o);
            let took = 100.0 * t0.elapsed().as_secs_f64() / secs;
            let carriers = r.low_voice.is_some_and(|l| l.use_carriers);
            push(
                name,
                if carriers {
                    // 1 本の線なので、振り分けはいらない
                    vec![r.notes.iter().map(cand_span).collect()]
                } else {
                    cluster(s, &r.notes, &after)
                },
            );
            if let Some(l) = &r.low_voice {
                println!(
                    "{:<18}{name:<18}{:>7.2} /{:>6.2} ({:+.1}%) → {}  時間 {took:.2}%",
                    s.case.name,
                    l.notes.low_db,
                    l.carriers.low_db,
                    100.0 * (l.carriers.low_db / l.notes.low_db.max(1e-6) - 1.0),
                    if l.use_carriers { "経路" } else { "音符" },
                );
            }
            if *name == "柱3" {
                last.push(gap("柱3", &r.notes));
            }
            if r.swapped > 0 {
                println!("{:<18}{name}: 入れ替え {}", s.case.name, r.swapped);
            }
        }
        let truth: Vec<Cand> = flat.iter().map(from_span).collect();
        let right = gap("正解", &truth);
        let mut v = vec![
            right,
            gap("今", &base),
            gap("柱1", &folded.concat()),
            gap("柱2", &second.notes),
        ];
        v.append(&mut last);
        v.push(gap("経路だけ", &wobble));
        let carriers = v[v.len() - 1];
        gaps.push(v);

        // 物差しの確かめ: 正解をわざと崩した集合と、選び直しで残した候補から余分を抜いた集合
        let changed = |each: &dyn Fn(usize, &Cand) -> Vec<Cand>| -> Vec<Cand> {
            truth
                .iter()
                .enumerate()
                .flat_map(|(i, n)| each(i, n))
                .collect()
        };
        // 音符の番号から決まる、散らばった選び方
        let pick = |i: usize, share: f64| Rng::new(i as u64 + 1).f() < share;
        let shifted = |n: &Cand, by: i32| Cand {
            pitch: (n.pitch as i32 + by).clamp(24, 108) as u8,
            ..*n
        };
        let floor = pc::select(&p, 1.0);
        let kept = |hits: bool| -> Vec<Cand> {
            (0..set.notes.len())
                .filter(|i| p[*i] >= floor && (!hits || set.hit[*i]))
                .map(|i| set.notes[i])
                .collect()
        };
        first.push(vec![
            right,
            gap(
                "正解 + 倍音 30%",
                &changed(&|i, n| {
                    let mut v = vec![*n];
                    if pick(i, 0.3) {
                        v.push(shifted(n, [12, 19, 24][i % 3]));
                    }
                    v
                }),
            ),
            gap(
                "正解 + 弾き直し 30%",
                &changed(&|i, n| {
                    let mut v = vec![*n];
                    if pick(i, 0.3) {
                        v.push(Cand {
                            start: 0.5 * (n.start + n.end),
                            ..*n
                        });
                    }
                    v
                }),
            ),
            gap(
                "正解 − 20%",
                &changed(&|i, n| if pick(i, 0.2) { vec![] } else { vec![*n] }),
            ),
            gap(
                "正解 − 50%",
                &changed(&|i, n| if pick(i, 0.5) { vec![] } else { vec![*n] }),
            ),
            gap(
                "オクターブ違い 30%",
                &changed(&|i, n| {
                    let by = if pick(i, 0.3) { [12, -12][i % 2] } else { 0 };
                    vec![shifted(n, by)]
                }),
            ),
            gap("柱2 の候補", &kept(false)),
            gap("柱2 の当たりだけ", &kept(true)),
            carriers,
        ]);
    }

    let groups = [("自分の曲", true), ("自動生成", false)];
    println!("\n== 物差しの確かめ: F が高い方の響きの差が小さい曲の割合(差の平均 dB。正なら F の高い方が近い)==");
    println!(
        "{:<44}{:>16}{:>16}{:>16}",
        "F の高い方 / 低い方", "平均", "時刻ごと", "低い音"
    );
    for (label, real) in groups {
        let v: Vec<_> = songs
            .iter()
            .zip(&first)
            .filter(|(s, _)| s.real == real)
            .map(|(_, f)| f)
            .collect();
        if v.is_empty() {
            continue;
        }
        let pairs = (1..6).map(|k| (0, k)).chain([(7, 6), (6, 8)]);
        for (a, b) in pairs {
            print!("{label} {:<36}", format!("{} / {}", v[0][a].0, v[0][b].0));
            let of: [fn(&ir::Gap) -> f32; 3] = [|g| g.average_db, |g| g.frame_db, |g| g.low_db];
            for f in of {
                let d: Vec<f32> = v
                    .iter()
                    .map(|r| {
                        // F の低い方の差 − 高い方の差
                        let d = f(&r[b].3) - f(&r[a].3);
                        if r[a].2 >= r[b].2 {
                            d
                        } else {
                            -d
                        }
                    })
                    .collect();
                let n = d.len() as f32;
                let agree = d.iter().filter(|d| **d > 0.0).count() as f32 / n;
                print!("{agree:>7.2} ({:+.2})", d.iter().sum::<f32>() / n);
            }
            println!();
        }
    }

    println!("\n== 鳴らした結果と元の曲の響きの差(dB。平均 / 時刻ごと / 低い音)==");
    print!("{:<18}", "曲");
    for g in gaps.first().into_iter().flatten() {
        print!("{:>22}", g.0);
    }
    println!();
    let print = |label: &str, v: &[&Vec<(&str, usize, f64, ir::Gap)>]| {
        print!("{label:<18}");
        for k in 0..v[0].len() {
            let m =
                |f: fn(&ir::Gap) -> f32| v.iter().map(|r| f(&r[k].3)).sum::<f32>() / v.len() as f32;
            print!(
                "   {:>5.2} /{:>5.2} /{:>5.2}",
                m(|g| g.average_db),
                m(|g| g.frame_db),
                m(|g| g.low_db)
            );
        }
        println!();
    };
    for (s, g) in songs.iter().zip(&gaps) {
        if s.real {
            print(&s.case.name, &[g]);
        }
    }
    for (label, real) in groups {
        let v: Vec<_> = songs
            .iter()
            .zip(&gaps)
            .filter(|(s, _)| s.real == real)
            .map(|(_, g)| g)
            .collect();
        if !v.is_empty() {
            print(label, &v);
        }
    }
    print_recon_rows(&rows, |r| r.real && !r.system.starts_with("  "));
    println!("\n== 柱2 からの変化(曲ごとの差の平均 ± 標準誤差、上がった曲の数)==");
    for (label, real) in groups {
        let of = |system: &str| -> Vec<&ReconRow> {
            rows.iter()
                .filter(|r| r.real == real && r.system == system)
                .collect()
        };
        let before = of("全部+柱2");
        if before.len() < 2 {
            continue;
        }
        for (name, _) in &variants {
            print!("{label} {name:<20}");
            let pick: [fn(&ReconRow) -> f64; 2] = [|r| r.score.pre.f, |r| r.score.post.f];
            for (kind, f) in ["前", "後"].iter().zip(pick) {
                let d: Vec<f64> = of(name)
                    .iter()
                    .zip(&before)
                    .map(|(a, b)| f(a) - f(b))
                    .collect();
                let n = d.len() as f64;
                let mean = d.iter().sum::<f64>() / n;
                let var = d.iter().map(|d| (d - mean).powi(2)).sum::<f64>() / (n - 1.0);
                let up = d.iter().filter(|d| **d > 0.0).count();
                print!("  {kind} {mean:+.4} ± {:.4}({up}/{n})", (var / n).sqrt());
            }
            println!();
        }
    }
}

/// 型の分解・並びの振り分けの評価に使う、曲ごとの材料
struct FitSong {
    name: String,
    truth: Vec<Vec<NoteSpan>>,
    drum_on: Vec<f64>,
    /// 今の経路のベース
    bass: Vec<NoteSpan>,
    /// ベースの別経路(音の高さの候補と音符の HMM、13.24 節)
    bass_hmm: Vec<NoteSpan>,
    current: Vec<NoteSpan>,
    cands: Vec<glaux_engine::notefit::Note>,
    fit: glaux_engine::notefit::Fit,
    beats: Vec<f64>,
    downbeats: Vec<f64>,
}

/// 曲ごとの材料を用意する(分解はキャッシュがあれば読む)
fn load_fit_songs(cases: &[Case], sep: &Path, dir: &Path) -> Vec<FitSong> {
    use glaux_engine::notefit;
    use recon::{NoteMethod, PartKind};
    std::fs::create_dir_all(dir).ok();
    let span = |n: &notefit::Note| NoteSpan {
        onset: n.start,
        offset: n.end,
        pitch: n.pitch,
    };
    let raw = |v: &[recon::RawNote]| -> Vec<NoteSpan> {
        v.iter()
            .map(|n| NoteSpan {
                onset: n.start,
                offset: n.end,
                pitch: n.pitch,
            })
            .collect()
    };
    let mut songs: Vec<FitSong> = Vec::new();
    for c in cases {
        if c.pitched.is_empty() {
            continue;
        }
        let work = sep.join(format!("{}-{}", c.name, c.frames.len()));
        let load = |n: &str| glaux_engine::load_wav_mono(&work.join(format!("{n}.wav"))).ok();
        let (Some(b), Some(o)) = (load("bass"), load("other")) else {
            eprintln!("{}: 分けた音が無い({})", c.name, work.display());
            continue;
        };
        let Ok(sk) = recon::analyze(&c.frames, c.sample_rate, Default::default()) else {
            continue;
        };
        let truth: Vec<Vec<NoteSpan>> = c
            .pitched
            .iter()
            .filter_map(|n| c.tracks.iter().find(|t| &t.0 == n).map(|t| t.1.clone()))
            .collect();
        let drum_on: Vec<f64> = c
            .tracks
            .iter()
            .filter(|(n, _)| !c.pitched.contains(n))
            .flat_map(|(_, v)| v.iter().map(|x| x.onset))
            .collect();
        let bass = recon::transcribe_part(
            &b.frames,
            b.sample_rate,
            PartKind::Bass,
            PartKind::Bass.default_method(),
            sk.tuning_cents,
        )
        .unwrap_or_default();
        let current = recon::transcribe_part(
            &o.frames,
            o.sample_rate,
            PartKind::Poly,
            NoteMethod::BasicPitch,
            sk.tuning_cents,
        )
        .unwrap_or_default();
        let cands = recon::transcribe_candidates(&o.frames, o.sample_rate, PartKind::Poly)
            .unwrap_or_default();
        let cache = dir.join(format!("{}.json", c.name));
        let cached: Option<notefit::Fit> = std::fs::read_to_string(&cache)
            .ok()
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
            .filter(|v| v["cands"].as_u64() == Some(cands.len() as u64))
            .map(|v| notefit::Fit {
                frames: v["frames"].as_u64().unwrap_or(0) as usize,
                levels: v["levels"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .map(|l| notefit::Level {
                                k: l["k"].as_u64().unwrap_or(0) as usize,
                                divergence: l["divergence"].as_f64().unwrap_or(0.0),
                                source: l["source"]
                                    .as_array()
                                    .map(|x| {
                                        x.iter()
                                            .map(|y| y.as_u64().map_or(usize::MAX, |z| z as usize))
                                            .collect()
                                    })
                                    .unwrap_or_default(),
                                gain: l["gain"]
                                    .as_array()
                                    .map(|x| {
                                        x.iter().map(|y| y.as_f64().unwrap_or(0.0) as f32).collect()
                                    })
                                    .unwrap_or_default(),
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
            });
        let fit = match cached {
            Some(f) => f,
            None => {
                let t0 = std::time::Instant::now();
                let f = notefit::fit(
                    &o.frames,
                    o.sample_rate,
                    sk.tuning_cents,
                    &cands,
                    &notefit::FitOptions::default(),
                );
                let dur = c.frames.len() as f64 / c.sample_rate as f64;
                eprintln!(
                    "{}: 分解 {:.1} 秒(曲の {:.1} 倍)候補 {}",
                    c.name,
                    t0.elapsed().as_secs_f64(),
                    t0.elapsed().as_secs_f64() / dur,
                    cands.len()
                );
                let v = serde_json::json!({
                    "cands": cands.len(),
                    "frames": f.frames,
                    "levels": f.levels.iter().map(|l| serde_json::json!({
                        "k": l.k,
                        "divergence": l.divergence,
                        "source": l.source.iter().map(|&z| if z == usize::MAX { serde_json::Value::Null } else { z.into() }).collect::<Vec<_>>(),
                        "gain": l.gain,
                    })).collect::<Vec<_>>(),
                });
                std::fs::write(&cache, v.to_string()).ok();
                f
            }
        };
        let bass_hmm: Vec<NoteSpan> = glaux_engine::bassline::transcribe(
            &b.frames,
            b.sample_rate,
            sk.tuning_cents,
            &sk.beats,
            &Default::default(),
        )
        .iter()
        .map(span)
        .collect();
        songs.push(FitSong {
            name: c.name.clone(),
            truth,
            drum_on,
            bass: raw(&bass),
            bass_hmm,
            current: raw(&current),
            cands,
            fit,
            beats: sk.beats.clone(),
            downbeats: sk.downbeats.clone(),
        });
    }
    songs
}

/// 1 曲・1 つの組み立ての採点
#[derive(Clone, Copy, Default)]
struct FitRow {
    pre: f64,
    post: f64,
    hits: f64,
    hit_n: usize,
    truth_n: usize,
    extras: usize,
    over: usize,
    retrig: usize,
    k: usize,
}

fn fit_score(s: &FitSong, tracks: Vec<Vec<NoteSpan>>) -> FitRow {
    let m = mir_eval::multitrack_f(&s.truth, &tracks);
    let all_t: Vec<NoteSpan> = s.truth.iter().flatten().copied().collect();
    let all_e: Vec<NoteSpan> = tracks.iter().flatten().copied().collect();
    let (h, ex) = note_classes(&all_t, &all_e, &s.drum_on);
    FitRow {
        pre: m.pre.f,
        post: m.post.f,
        hits: h as f64 / all_t.len().max(1) as f64,
        hit_n: h,
        truth_n: all_t.len(),
        extras: ex.iter().sum(),
        over: ex[0],
        retrig: ex[1],
        k: tracks.iter().filter(|t| !t.is_empty()).count(),
    }
}

fn fit_print(name: &str, rows: &[FitRow]) {
    let n = rows.len().max(1) as f64;
    let ex: usize = rows.iter().map(|r| r.extras).sum();
    println!(
        "{:<34} 前 {:.3} 後 {:.3} 当たり {:.2}(まとめて {:.2}) 余分 {:>6}(倍音 {:.2}・弾き直し {:.2}) トラック {:.1}",
        name,
        rows.iter().map(|r| r.pre).sum::<f64>() / n,
        rows.iter().map(|r| r.post).sum::<f64>() / n,
        rows.iter().map(|r| r.hits).sum::<f64>() / n,
        rows.iter().map(|r| r.hit_n).sum::<usize>() as f64
            / rows.iter().map(|r| r.truth_n).sum::<usize>().max(1) as f64,
        ex,
        rows.iter().map(|r| r.over).sum::<usize>() as f64 / ex.max(1) as f64,
        rows.iter().map(|r| r.retrig).sum::<usize>() as f64 / ex.max(1) as f64,
        rows.iter().map(|r| r.k as f64).sum::<f64>() / n,
    );
}

/// 音符の並び方で音源へ振り分ける経路と、ベースの別経路を測る(調査文書 13.24 節)。
/// 入力は分離ツールの ベース・その他 だけ。候補の音符の「外したときの悪くなり方」は型 1 つの分解(13.23 節)から
fn eval_stream(cases: &[Case], sep: &Path, dir: &Path) {
    use glaux_engine::notefit;
    use glaux_engine::notestream::{self, StreamNote, StreamOptions};
    let songs = load_fit_songs(cases, sep, dir);
    let span = |n: &notefit::Note| NoteSpan {
        onset: n.start,
        offset: n.end,
        pitch: n.pitch,
    };
    println!("\n== 並び方の振り分けとベースの別経路(7 曲の平均)==");
    let rows = |f: &dyn Fn(&FitSong) -> Vec<Vec<NoteSpan>>| -> Vec<FitRow> {
        songs.iter().map(|s| fit_score(s, f(s))).collect()
    };
    let base = rows(&|s| vec![s.bass.clone(), s.current.clone()]);
    fit_print("今(ベース + その他)", &base);
    fit_print(
        "ベース HMM + その他",
        &rows(&|s| vec![s.bass_hmm.clone(), s.current.clone()]),
    );
    // 型 1 つの分解で音符を残す(13.23 節の最良)。音符を残す重みは 1 曲を抜いた交差検証で
    let note_costs = [0.0f32, 0.2, 0.3, 0.5, 0.7, 1.0];
    let k1 = |s: &FitSong, nc: f32| -> Vec<NoteSpan> {
        let one = notefit::Fit {
            levels: s.fit.levels.first().cloned().into_iter().collect(),
            frames: s.fit.frames,
        };
        one.select(&s.cands, 0.0, nc)
            .iter()
            .flatten()
            .map(span)
            .collect()
    };
    let loo = |grid: &[(String, Vec<FitRow>)]| -> Vec<(String, FitRow)> {
        (0..songs.len())
            .filter_map(|i| {
                grid.iter()
                    .max_by(|a, b| {
                        let m = |r: &[FitRow]| {
                            r.iter()
                                .enumerate()
                                .filter(|(j, _)| *j != i)
                                .map(|(_, x)| x.post)
                                .sum::<f64>()
                        };
                        m(&a.1).total_cmp(&m(&b.1))
                    })
                    .map(|g| (g.0.clone(), g.1[i]))
            })
            .collect()
    };
    for (label, hmm) in [("今のベース", false), ("ベース HMM", true)] {
        let grid: Vec<(String, Vec<FitRow>)> = note_costs
            .iter()
            .map(|&nc| {
                (
                    format!("{nc}"),
                    rows(&|s| {
                        vec![
                            if hmm {
                                s.bass_hmm.clone()
                            } else {
                                s.bass.clone()
                            },
                            k1(s, nc),
                        ]
                    }),
                )
            })
            .collect();
        let held = loo(&grid);
        fit_print(
            &format!("{label} + 型 1 つ(交差検証)"),
            &held.iter().map(|x| x.1).collect::<Vec<_>>(),
        );
    }
    // 並び方の振り分け
    let notes_of = |s: &FitSong, with_bass: bool| -> Vec<StreamNote> {
        let gain = s.fit.levels.first().map(|l| &l.gain);
        let src = s.fit.levels.first().map(|l| &l.source);
        let mut v: Vec<StreamNote> = Vec::new();
        if with_bass {
            v.extend(s.bass_hmm.iter().map(|n| StreamNote {
                start: n.onset,
                end: n.offset,
                pitch: n.pitch,
                stem: 0,
                gain: None,
            }));
        }
        for (i, c) in s.cands.iter().enumerate() {
            if src.is_some_and(|z| z[i] == usize::MAX) {
                continue;
            }
            v.push(StreamNote {
                start: c.start,
                end: c.end,
                pitch: c.pitch,
                stem: if with_bass { 1 } else { 0 },
                gain: gain.map(|g| g[i]),
            });
        }
        v
    };
    let configs: [(f64, f64); 5] = [(0.0, 0.0), (0.0, 1.0), (0.5, 1.0), (1.0, 1.0), (1.0, 0.0)];
    for with_bass in [true, false] {
        println!(
            "\n-- 並び方の振り分け({})--",
            if with_bass {
                "ベース HMM の音符も一緒に振り分ける"
            } else {
                "その他だけを振り分け、ベース HMM は 1 つのトラック"
            }
        );
        let mut grid: Vec<(String, Vec<FitRow>)> = Vec::new();
        for &(ws, wa) in &configs {
            let opts = StreamOptions {
                sequence_weight: ws,
                activity_weight: wa,
                ..Default::default()
            };
            let mut per_k: Vec<String> = Vec::new();
            let mut chosen: Vec<FitRow> = Vec::new();
            let t0 = std::time::Instant::now();
            for s in &songs {
                let notes = notes_of(s, with_bass);
                let levels = notestream::stream(&notes, &s.beats, &s.downbeats, &opts);
                let tracks_of = |l: &notestream::StreamLevel| -> Vec<Vec<NoteSpan>> {
                    let mut t = vec![Vec::new(); l.k];
                    for (n, z) in notes.iter().zip(&l.source) {
                        if let Some(z) = z {
                            t[*z].push(NoteSpan {
                                onset: n.start,
                                offset: n.end,
                                pitch: n.pitch,
                            });
                        }
                    }
                    if !with_bass {
                        t.insert(0, s.bass_hmm.clone());
                    }
                    t
                };
                let best = levels
                    .iter()
                    .min_by(|a, b| a.bic(notes.len()).total_cmp(&b.bic(notes.len())));
                if let Some(l) = best {
                    chosen.push(fit_score(s, tracks_of(l)));
                }
                per_k.push(format!(
                    "{:<16} {}",
                    s.name,
                    levels
                        .iter()
                        .map(|l| {
                            let r = fit_score(s, tracks_of(l));
                            format!(
                                "K{}:{:.3}{}",
                                l.k,
                                r.post,
                                if Some(l.k) == best.map(|b| b.k) {
                                    "*"
                                } else {
                                    ""
                                }
                            )
                        })
                        .collect::<Vec<_>>()
                        .join(" ")
                ));
            }
            fit_print(&format!("並び {ws}・区間 {wa}(BIC で K)"), &chosen);
            eprintln!("並び {ws}・区間 {wa}: {:.1} 秒", t0.elapsed().as_secs_f64());
            if (ws, wa) == (1.0, 1.0) {
                println!("  K ごとの 後 の F 値(* = BIC で選んだ K)");
                for l in &per_k {
                    println!("  {l}");
                }
            }
            grid.push((format!("{ws},{wa}"), chosen));
        }
        let held = loo(&grid);
        for (s, (cfg, r)) in songs.iter().zip(&held) {
            println!(
                "  {:<16} 重み {cfg} 前 {:.3} 後 {:.3}(今 {:.3} → {:.3}) トラック {}",
                s.name,
                r.pre,
                r.post,
                base.iter()
                    .zip(&songs)
                    .find(|x| x.1.name == s.name)
                    .map_or(0.0, |x| x.0.pre),
                base.iter()
                    .zip(&songs)
                    .find(|x| x.1.name == s.name)
                    .map_or(0.0, |x| x.0.post),
                r.k
            );
        }
        fit_print(
            "並び方の振り分け(交差検証)",
            &held.iter().map(|x| x.1).collect::<Vec<_>>(),
        );
    }
}

/// 曲の中で学ぶ音色の型で候補の音符を決め直し、トラックに振り分ける経路を測る(調査文書 13.23 節)。
/// 入力は分離ツールの ベース・その他 だけ。ベースは今の経路のまま 1 つのトラックにし、その他を分解する
fn eval_fit(cases: &[Case], sep: &Path, dir: &Path) {
    use glaux_engine::notefit;
    type Row = FitRow;
    let score = fit_score;
    let print_rows = fit_print;
    let span = |n: &notefit::Note| NoteSpan {
        onset: n.start,
        offset: n.end,
        pitch: n.pitch,
    };
    let songs = load_fit_songs(cases, sep, dir);
    // 型の数ごとの説明の悪さと、音符の悪くなり方の分布
    println!("\n== 型の数ごとの説明の悪さ(1 フレームあたり)と、音符を外したときの悪くなり方の分位(10・50・90%)==");
    for s in &songs {
        let mut g: Vec<f32> = s
            .fit
            .levels
            .first()
            .map(|l| l.gain.clone())
            .unwrap_or_default();
        g.sort_by(f32::total_cmp);
        let q = |p: f64| {
            g.get(((g.len() as f64 - 1.0) * p) as usize)
                .copied()
                .unwrap_or(0.0)
        };
        println!(
            "{:<16} 正解のトラック {:>2} 候補 {:>6} 悪さ {} 分位 {:.3} {:.3} {:.3}",
            s.name,
            s.truth.len(),
            s.cands.len(),
            s.fit
                .levels
                .iter()
                .map(|l| format!("K{}:{:.2}", l.k, l.divergence))
                .collect::<Vec<_>>()
                .join(" "),
            q(0.1),
            q(0.5),
            q(0.9)
        );
    }
    println!("\n== 7 曲の平均(前・後 = 振り分ける前・後の音符の F 値)==");
    let base: Vec<Row> = songs
        .iter()
        .map(|s| score(s, vec![s.bass.clone(), s.current.clone()]))
        .collect();
    print_rows("今(ベース + その他)", &base);
    let loose: Vec<Row> = songs
        .iter()
        .map(|s| score(s, vec![s.bass.clone(), s.cands.iter().map(span).collect()]))
        .collect();
    print_rows("緩い候補(ベース + その他)", &loose);
    // 重みの組の総当たり。型を増やす重みは説明の悪さの単位(1 フレームあたり)、音符を残す重みは悪くなり方の単位
    let source_costs = [0.0, 0.002, 0.005, 0.01, 0.015, 0.02, 0.03, 0.05, 1e9];
    let note_costs = [0.0, 0.2, 0.3, 0.5, 0.7, 1.0, 1.5, 2.0, 5.0];
    let mut grid: Vec<((f64, f32), Vec<Row>)> = Vec::new();
    for &sc in &source_costs {
        for &nc in &note_costs {
            let rows: Vec<Row> = songs
                .iter()
                .map(|s| {
                    let mut tr = vec![s.bass.clone()];
                    tr.extend(
                        s.fit
                            .select(&s.cands, sc, nc)
                            .iter()
                            .map(|g| g.iter().map(span).collect::<Vec<_>>()),
                    );
                    score(s, tr)
                })
                .collect();
            grid.push(((sc, nc), rows));
        }
    }
    println!("\n-- 重みの組ごと(型を増やす重み, 音符を残す重み)--");
    for ((sc, nc), rows) in &grid {
        print_rows(&format!("型の分解 {sc},{nc}"), rows);
    }
    // 型の数ごとの振り分けの効き方(診断。音符を残す重み 0.3 で固定)
    println!("\n-- 型の数ごとの 後 の F 値(診断、音符を残す重み 0.3)--");
    for s in &songs {
        let line: Vec<String> = s
            .fit
            .levels
            .iter()
            .map(|l| {
                let one = notefit::Fit {
                    levels: vec![l.clone()],
                    frames: s.fit.frames,
                };
                let mut tr = vec![s.bass.clone()];
                tr.extend(
                    one.select(&s.cands, 0.0, 0.3)
                        .iter()
                        .map(|g| g.iter().map(span).collect::<Vec<_>>()),
                );
                let r = score(s, tr);
                format!("K{}:{:.3}", l.k, r.post)
            })
            .collect();
        println!(
            "{:<16} 前 {:.3} {}",
            s.name,
            score(s, vec![s.bass.clone(), s.cands.iter().map(span).collect()]).pre,
            line.join(" ")
        );
    }
    // 型と正解のトラックの対応(診断): K = 2・3 で、型ごとの音符の数・平均の高さ・平均の長さと、当たった正解のトラックの内訳
    println!("\n-- 型と正解のトラックの対応(診断、音符を残す重み 0.3)--");
    for s in &songs {
        for l in s.fit.levels.iter().filter(|l| l.k == 2 || l.k == 3) {
            println!("{} K{}", s.name, l.k);
            for k in 0..l.k {
                let g: Vec<NoteSpan> = s
                    .cands
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| l.source[*i] == k && l.gain[*i] >= 0.3)
                    .map(|(_, c)| span(c))
                    .collect();
                let n = g.len().max(1) as f64;
                let hits: Vec<usize> = s
                    .truth
                    .iter()
                    .map(|t| mir_eval::note_hits(t, &g, false))
                    .collect();
                println!(
                    "  型{k}: 音符 {:>5} 高さ {:>5.1} 長さ {:.2} 秒 当たり(正解のトラックごと) {:?}",
                    g.len(),
                    g.iter().map(|x| x.pitch as f64).sum::<f64>() / n,
                    g.iter().map(|x| x.offset - x.onset).sum::<f64>() / n,
                    hits
                );
            }
        }
        println!(
            "  正解のトラックの音符の数 {:?} 平均の高さ {:?}",
            s.truth.iter().map(|t| t.len()).collect::<Vec<_>>(),
            s.truth
                .iter()
                .map(
                    |t| (t.iter().map(|x| x.pitch as f64).sum::<f64>() / t.len().max(1) as f64)
                        .round()
                )
                .collect::<Vec<_>>()
        );
    }
    // 1 曲を抜いた交差検証: 残りの曲の「後」の平均がいちばん高い組を選び、抜いた曲で測る。
    // 型の数を選ぶ場合と、型を 1 つに限る場合(型を増やす重みが無限大の組だけ)
    for (title, only_one) in [("型の数も選ぶ", false), ("型 1 つ", true)] {
        let mut held: Vec<Row> = Vec::new();
        println!("\n-- 1 曲を抜いた交差検証(後の F 値で選ぶ、{title})--");
        for (i, s) in songs.iter().enumerate() {
            let best = grid
                .iter()
                .filter(|g| !only_one || g.0 .0 >= 1e9)
                .max_by(|a, b| {
                    let m = |r: &[Row]| {
                        r.iter()
                            .enumerate()
                            .filter(|(j, _)| *j != i)
                            .map(|(_, x)| x.post)
                            .sum::<f64>()
                    };
                    m(&a.1).total_cmp(&m(&b.1))
                })
                .map(|g| (g.0, g.1[i]));
            if let Some(((sc, nc), r)) = best {
                println!(
                    "{:<16} 重み {sc},{nc} 前 {:.3} 後 {:.3}(今 {:.3} → {:.3}) トラック {}",
                    s.name, r.pre, r.post, base[i].pre, base[i].post, r.k
                );
                held.push(r);
            }
        }
        print_rows(&format!("型の分解(交差検証、{title})"), &held);
    }
}

/// ベースの診断: 正解のトラックの重なり方(同じ音を重ねているか)と、今のベースの音符の当たり方(音の高さ・オクターブ違い・頭だけ)
fn eval_bassdiag(cases: &[Case], sep: &Path) {
    use recon::PartKind;
    println!("\n== ベースの診断 ==");
    for c in cases {
        let work = sep.join(format!("{}-{}", c.name, c.frames.len()));
        let Ok(b) = glaux_engine::load_wav_mono(&work.join("bass.wav")) else {
            continue;
        };
        let Ok(sk) = recon::analyze(&c.frames, c.sample_rate, Default::default()) else {
            continue;
        };
        println!("{}", c.name);
        let tr: Vec<&(String, Vec<NoteSpan>)> = c
            .tracks
            .iter()
            .filter(|t| c.pitched.contains(&t.0))
            .collect();
        for (i, (name, v)) in tr.iter().enumerate() {
            let mut d: Vec<f64> = v.iter().map(|x| x.offset - x.onset).collect();
            d.sort_by(f64::total_cmp);
            // 同じ頭・同じ音名の音符がほかのトラックにある割合
            let uni = v
                .iter()
                .filter(|x| {
                    tr.iter().enumerate().any(|(j, (_, w))| {
                        j != i
                            && w.iter().any(|y| {
                                (y.onset - x.onset).abs() <= 0.05 && y.pitch % 12 == x.pitch % 12
                            })
                    })
                })
                .count();
            let (lo, hi) = (
                v.iter().map(|x| x.pitch).min().unwrap_or(0),
                v.iter().map(|x| x.pitch).max().unwrap_or(0),
            );
            println!(
                "  {i} {:<24} 音符 {:>4} 高さ {lo}-{hi} 平均 {:.1} 長さの中央 {:.3} 秒 同じ頭・音名がほかにある {:.2} 鳴っている時間 {:.0}-{:.0} 秒",
                name,
                v.len(),
                v.iter().map(|x| x.pitch as f64).sum::<f64>() / v.len().max(1) as f64,
                d.get(d.len() / 2).copied().unwrap_or(0.0),
                uni as f64 / v.len().max(1) as f64,
                v.iter().map(|x| x.onset).fold(f64::MAX, f64::min),
                v.iter().map(|x| x.offset).fold(0.0, f64::max),
            );
        }
        // 低いトラック(平均が 48 未満)の音符をまとめた正解
        let mut pool: Vec<NoteSpan> = tr
            .iter()
            .filter(|t| {
                t.1.iter().map(|x| x.pitch as f64).sum::<f64>() / (t.1.len().max(1) as f64) < 48.0
            })
            .flat_map(|t| t.1.iter().copied())
            .collect();
        pool.sort_by(|a, b| a.onset.total_cmp(&b.onset));
        pool.dedup_by(|a, b| a.pitch == b.pitch && (a.onset - b.onset).abs() <= 0.02);
        let part = |method: recon::NoteMethod| -> Vec<NoteSpan> {
            recon::transcribe_part(
                &b.frames,
                b.sample_rate,
                PartKind::Bass,
                method,
                sk.tuning_cents,
            )
            .unwrap_or_default()
            .iter()
            .map(|n| NoteSpan {
                onset: n.start,
                offset: n.end,
                pitch: n.pitch,
            })
            .collect()
        };
        use glaux_engine::bassline::{self, BassOptions};
        let hmm = |o: BassOptions| -> Vec<NoteSpan> {
            let t0 = std::time::Instant::now();
            let v: Vec<NoteSpan> =
                bassline::transcribe(&b.frames, b.sample_rate, sk.tuning_cents, &sk.beats, &o)
                    .iter()
                    .map(|n| NoteSpan {
                        onset: n.start,
                        offset: n.end,
                        pitch: n.pitch,
                    })
                    .collect();
            eprintln!("{}: HMM {:.1} 秒", c.name, t0.elapsed().as_secs_f64());
            v
        };
        if std::env::var("GLAUX_BASS_DEBUG").is_ok() {
            let fr = bassline::debug_frames(&b.frames, b.sample_rate, &BassOptions::default());
            // 正解の鳴っている所の、有声の確からしさの分布と、いちばん確からしい候補と正解の差の分布
            let mut vh = [0usize; 10];
            let mut dh: BTreeMap<i32, usize> = BTreeMap::new();
            for (t, (v, m)) in fr.iter().enumerate() {
                let time = t as f64 * 0.01;
                if let Some(p) = pool
                    .iter()
                    .filter(|x| x.onset <= time && time < x.offset)
                    .map(|x| x.pitch)
                    .min()
                {
                    vh[((*v * 10.0) as usize).min(9)] += 1;
                    if let Some(m) = m {
                        *dh.entry((m - sk.tuning_cents as f32 / 100.0 - p as f32).round() as i32).or_default() += 1;
                    }
                }
            }
            println!("  有声の確からしさ(0.1 刻み) {vh:?}");
            println!(
                "  候補 − 正解(半音) {:?}",
                dh.iter().filter(|x| *x.1 > 20).collect::<Vec<_>>()
            );
            // 正解の同じ高さの続く音符の間のすき間(秒)の分布
            let mut low: Vec<&NoteSpan> = pool.iter().collect();
            low.sort_by(|a, b| a.onset.total_cmp(&b.onset));
            let mut gaps = [0usize; 6];
            for w in low.windows(2) {
                if w[0].pitch == w[1].pitch {
                    let g = w[1].onset - w[0].offset;
                    let k = if g < -0.001 {
                        0
                    } else if g < 0.005 {
                        1
                    } else if g < 0.03 {
                        2
                    } else if g < 0.1 {
                        3
                    } else if g < 0.3 {
                        4
                    } else {
                        5
                    };
                    gaps[k] += 1;
                }
            }
            println!("  正解の同じ高さの続く音符のすき間(重なる・0・<30ms・<100ms・<300ms・それ以上) {gaps:?}");
        }
        type Method<'a> = Box<dyn Fn() -> Vec<NoteSpan> + 'a>;
        let methods: Vec<(&str, Method)> = vec![
            ("自動", Box::new(|| part(PartKind::Bass.default_method()))),
            (
                "basic-pitch",
                Box::new(|| part(recon::NoteMethod::BasicPitch)),
            ),
            ("SwiftF0", Box::new(|| part(recon::NoteMethod::SwiftF0))),
            ("HMM", Box::new(|| hmm(BassOptions::default()))),
            (
                "HMM 拍なし",
                Box::new(|| {
                    hmm(BassOptions {
                        grid: false,
                        ..Default::default()
                    })
                }),
            ),
            (
                "HMM 上がりなし",
                Box::new(|| {
                    hmm(BassOptions {
                        onset: false,
                        ..Default::default()
                    })
                }),
            ),
        ];
        for (label, method) in methods {
            let est = method();
            let fold = |v: &[NoteSpan]| -> Vec<NoteSpan> {
                v.iter()
                    .map(|x| NoteSpan {
                        pitch: x.pitch % 12,
                        ..*x
                    })
                    .collect()
            };
            let flat = |v: &[NoteSpan]| -> Vec<NoteSpan> {
                v.iter().map(|x| NoteSpan { pitch: 0, ..*x }).collect()
            };
            let f = mir_eval::note_f(&pool, &est, false);
            let fo = mir_eval::note_f(&fold(&pool), &fold(&est), false);
            let fl = mir_eval::note_f(&flat(&pool), &flat(&est), false);
            let mut d: Vec<f64> = est.iter().map(|x| x.offset - x.onset).collect();
            d.sort_by(f64::total_cmp);
            // フレーム(10ms)ごとの音の高さの一致(正解の鳴っているいちばん低い音と、推定の鳴っているいちばん低い音)
            let low = |v: &[NoteSpan], t: f64| {
                v.iter()
                    .filter(|x| x.onset <= t && t < x.offset)
                    .map(|x| x.pitch)
                    .min()
            };
            let end = pool.iter().map(|x| x.offset).fold(0.0, f64::max);
            let (mut voiced, mut same, mut class, mut covered) = (0, 0, 0, 0);
            let mut t = 0.0;
            while t < end {
                if let Some(p) = low(&pool, t) {
                    voiced += 1;
                    if let Some(q) = low(&est, t) {
                        covered += 1;
                        same += (p == q) as usize;
                        class += (p % 12 == q % 12) as usize;
                    }
                }
                t += 0.01;
            }
            // 推定の頭と、いちばん近い正解の頭の差(±300ms 以内)の分布(50ms 刻み)
            let mut hist = [0usize; 12];
            for e in &est {
                if let Some(dt) = pool
                    .iter()
                    .map(|x| e.onset - x.onset)
                    .filter(|dt| dt.abs() < 0.3)
                    .min_by(|a, b| a.abs().total_cmp(&b.abs()))
                {
                    hist[(((dt + 0.3) / 0.05) as usize).min(11)] += 1;
                }
            }
            // 同じ正解の音符の中で、推定の音符が分かれた所: (音程の差, すき間あり) ごとの数
            let mut splits: BTreeMap<(i32, bool), usize> = BTreeMap::new();
            let mut sorted = est.clone();
            sorted.sort_by(|a, b| a.onset.total_cmp(&b.onset));
            for w in sorted.windows(2) {
                let inside = pool.iter().any(|x| {
                    x.onset - 0.03 <= w[0].onset
                        && w[1].onset > x.onset + 0.05
                        && w[1].onset < x.offset - 0.03
                });
                if inside {
                    *splits
                        .entry((
                            w[1].pitch as i32 - w[0].pitch as i32,
                            w[1].onset > w[0].offset + 0.005,
                        ))
                        .or_default() += 1;
                }
            }
            if label.starts_with("HMM") && label.len() == 3 {
                println!(
                    "  {:<12} 分かれ方(音程の差, すき間) {:?}",
                    "",
                    splits.iter().filter(|x| *x.1 >= 5).collect::<Vec<_>>()
                );
            }
            println!(
                "  {:<12} フレーム: 覆う {:.2} 同じ高さ {:.2} 同じ音名 {:.2} 頭の差(-300〜300ms、50ms 刻み) {:?}",
                "",
                covered as f64 / voiced.max(1) as f64,
                same as f64 / voiced.max(1) as f64,
                class as f64 / voiced.max(1) as f64,
                hist
            );
            println!(
                "  {label:<12} 音符 {:>4}(正解 {}) F {:.3}(適合 {:.2} 再現 {:.2}) 音名で {:.3} 頭だけ {:.3} 長さの中央 {:.3}",
                est.len(),
                pool.len(),
                f.f,
                f.precision,
                f.recall,
                fo.f,
                fl.f,
                d.get(d.len() / 2).copied().unwrap_or(0.0)
            );
        }
    }
}

/// パートの種類の表の名前(評価用の曲のトラックの名前と同じ)
fn kind_label(k: &recon::PartKind) -> String {
    match k {
        recon::PartKind::Melody => "Lead",
        recon::PartKind::Bass => "Bass",
        recon::PartKind::Poly => "Chords",
        recon::PartKind::Drums => "Drums",
    }
    .to_owned()
}

/// 正解と比べた点の並び: (パート, (立ち上がりの F, 終わりも見た F))。和声の行は (立ち上がりの F か和声の一致, 和声の一致)
type PartScores = Vec<(String, (f64, f64))>;

/// 本番の割り当て(`recon::assign_parts`)で、振り分けたトラックから作ったパートと役割を採点する。
/// 正解の音符は採点にだけ使う
fn assigned_scores(
    c: &Case,
    sk: &recon::Skeleton,
    song: &recon::SongNotes,
    labels: &serde_json::Value,
) -> PartScores {
    use recon::{PartKind, PartSpec};
    let spec = |kind: PartKind, role| PartSpec {
        name: String::new(),
        kind,
        program: None,
        role,
    };
    let mut kinds: Vec<PartKind> = Vec::new();
    for p in c.parts.iter().filter(|p| p.kind != PartKind::Drums) {
        if !kinds.contains(&p.kind) {
            kinds.push(p.kind);
        }
    }
    let specs: Vec<PartSpec> = kinds.iter().map(|k| spec(*k, None)).collect();
    let made = recon::assign_parts(sk, song, &specs);
    let mut out = kind_scores(c, &kinds, &made);
    let truth = role_truth(c, sk, labels);
    let mut specs = vec![spec(PartKind::Bass, None)];
    specs.extend(truth.iter().map(|t| spec(PartKind::Poly, Some(t.0))));
    let made = recon::assign_parts(sk, song, &specs);
    for ((role, truth), est) in truth.iter().zip(&made[1..]) {
        out.push(role_score(*role, truth, est));
    }
    out
}

/// パートの種類ごとと、上の声部(旋律 + 和音)をまとめた点
fn kind_scores(c: &Case, kinds: &[recon::PartKind], made: &[Vec<recon::RawNote>]) -> PartScores {
    use recon::PartKind;
    let mut out = PartScores::new();
    let (mut upper, mut upper_est) = (Vec::new(), Vec::new());
    for (k, est) in kinds.iter().zip(made) {
        let truth: Vec<NoteSpan> = c
            .parts
            .iter()
            .filter(|p| p.kind == *k)
            .flat_map(|p| p.truth.iter().copied())
            .collect();
        let est: Vec<NoteSpan> = est.iter().map(raw_span).collect();
        let f = |ends| mir_eval::note_f(&truth, &est, ends).f;
        out.push((kind_label(k), (f(false), f(true))));
        if *k != PartKind::Bass {
            upper.extend(truth);
            upper_est.extend(est);
        }
    }
    if !upper.is_empty() {
        let f = |ends| mir_eval::note_f(&upper, &upper_est, ends).f;
        out.push(("Upper".into(), (f(false), f(true))));
        let h = mir_eval::chroma_f(&upper, &upper_est).f;
        out.push(("Upper(和声)".into(), (h, h)));
    }
    out
}

fn raw_span(n: &recon::RawNote) -> NoteSpan {
    NoteSpan {
        onset: n.start,
        offset: n.end,
        pitch: n.pitch,
    }
}

/// 役割ごとの正解の音符(曲にある役割だけ)。Glaux の曲は `--labels` の楽器の種類が要る
fn role_truth(
    c: &Case,
    sk: &recon::Skeleton,
    labels: &serde_json::Value,
) -> Vec<(glaux_mcp::roles::Role, Vec<NoteSpan>)> {
    use glaux_mcp::roles::Role;
    use recon::PartKind;
    let beat = 60.0 / sk.bpm.unwrap_or(120.0);
    let named: Vec<(&str, &Vec<NoteSpan>)> = if c.pitched.is_empty() {
        c.parts
            .iter()
            .map(|p| match p.kind {
                PartKind::Drums => ("drums", &p.truth),
                PartKind::Bass => ("bass", &p.truth),
                _ => ("", &p.truth),
            })
            .collect()
    } else {
        c.tracks
            .iter()
            .filter(|t| c.pitched.contains(&t.0))
            .filter_map(|(n, v)| Some((labels[&c.name][n].as_str()?, v)))
            .collect()
    };
    [Role::Sustain, Role::Stab, Role::Line]
        .into_iter()
        .map(|role| {
            let truth: Vec<NoteSpan> = named
                .iter()
                .filter(|(class, v)| track_role(class, v, beat) == Some(role))
                .flat_map(|x| x.1.iter().copied())
                .collect();
            (role, truth)
        })
        .filter(|x| !x.1.is_empty())
        .collect()
}

fn role_score(
    role: glaux_mcp::roles::Role,
    truth: &[NoteSpan],
    est: &[recon::RawNote],
) -> (String, (f64, f64)) {
    let est: Vec<NoteSpan> = est.iter().map(raw_span).collect();
    let f = mir_eval::note_f(truth, &est, false).f;
    let h = mir_eval::chroma_f(truth, &est).f;
    (format!("Role(和声) {role:?}"), (f, h))
}

/// 小節ごとのしきい値で役割を見分ける以前の方法(`roles::transcribe_role`)の点
fn old_role_scores(c: &Case, sk: &recon::Skeleton, labels: &serde_json::Value) -> PartScores {
    role_truth(c, sk, labels)
        .iter()
        .map(|(role, truth)| {
            let est = glaux_mcp::roles::transcribe_role(*role, &c.frames, c.sample_rate, sk, true)
                .map(|x| x.1)
                .unwrap_or_default();
            role_score(*role, truth, &est)
        })
        .collect()
}

/// ドラムの種類と GM の番号
const DRUM_CLASSES: [(&str, &[u8]); 4] = [
    ("kick", &[35, 36]),
    ("snare", &[37, 38, 39, 40]),
    ("hihat", &[42, 44, 46]),
    ("cymbal", &[49, 51, 52, 55, 57, 59]),
];

/// パートの譜起こしを、曲そのもの(作業場の「参考曲そのまま」)から起こして測る。
/// トラックごとに書き出した音では測らない(`PartCase` の説明)
fn eval_parts(
    cases: &[Case],
    labels: Option<&Path>,
    separate: Option<&Path>,
    ext_notes: Option<&Path>,
) {
    use recon::{NoteMethod, PartKind};
    let labels: serde_json::Value = labels
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    // (パート, 方式) → (立ち上がりの F 値, 終わりも見た F 値) の並び
    let mut rows: BTreeMap<(String, String), Vec<(f64, f64)>> = BTreeMap::new();
    let to_spans = |v: &[recon::RawNote]| -> Vec<NoteSpan> {
        v.iter()
            .map(|n| NoteSpan {
                onset: n.start,
                offset: n.end,
                pitch: n.pitch,
            })
            .collect()
    };
    let mut secs = 0.0;
    for c in cases {
        if c.parts.is_empty() {
            continue;
        }
        let t0 = std::time::Instant::now();
        let tuning = glaux_engine::tonal::estimate_tuning(&c.frames, c.sample_rate);
        // 集計の切り口: 全体と、曲の分類(音源・曲名など)ごと
        let keys = |label: &str| -> Vec<String> {
            std::iter::once(format!("{label} all"))
                .chain(c.tags.iter().map(|t| format!("{label} {t}")))
                .collect()
        };
        for p in c.parts.iter().filter(|p| p.kind == PartKind::Drums) {
            // 調整用: 曲そのものとドラムの正解を書き出す(RECON_DRUMS=フォルダ。drum_tune で使う)
            if let Ok(dir) = std::env::var("RECON_DRUMS") {
                let dir = std::path::Path::new(&dir);
                std::fs::create_dir_all(dir).ok();
                let spec = hound::WavSpec {
                    channels: 1,
                    sample_rate: c.sample_rate as u32,
                    bits_per_sample: 32,
                    sample_format: hound::SampleFormat::Float,
                };
                if let Ok(mut w) =
                    hound::WavWriter::create(dir.join(format!("{}.wav", c.name)), spec)
                {
                    for &x in &c.frames {
                        w.write_sample(x).ok();
                    }
                    w.finalize().ok();
                }
                std::fs::write(
                    dir.join(format!("{}.json", c.name)),
                    serde_json::json!({"truth": p.truth, "device": p.device}).to_string(),
                )
                .ok();
            }
            // ドラム: 種類ごと(キック・スネア・ハイハット・シンバル)の立ち上がりの F 値
            let Ok(est) = recon::transcribe_part(
                &c.frames,
                c.sample_rate,
                PartKind::Drums,
                NoteMethod::DrumsMix,
                0.0,
            ) else {
                continue;
            };
            for (class, pitches) in DRUM_CLASSES {
                let mut t: Vec<f64> = p
                    .truth
                    .iter()
                    .filter(|n| pitches.contains(&n.pitch))
                    .map(|n| n.onset)
                    .collect();
                if t.is_empty() {
                    continue;
                }
                let mut e: Vec<f64> = est
                    .iter()
                    .filter(|n| pitches.contains(&n.pitch))
                    .map(|n| n.start)
                    .collect();
                e.sort_by(f64::total_cmp);
                t.sort_by(f64::total_cmp);
                let hit = mir_eval::match_events(&t, &e, 0.05);
                let f = 2.0 * hit as f64 / (t.len() + e.len()) as f64;
                for key in keys(&format!("Drums {class}")) {
                    rows.entry((key, "FromMix".into()))
                        .or_default()
                        .push((f, f));
                }
            }
        }
        // 音程のあるパート: 1 回の譜起こしを声部に分ける(作業場の「参考曲そのまま」)。
        // 種類(旋律・ベース・和音)ごとに 1 つ。同じ種類のトラックが複数あれば正解をまとめる
        let mut kinds: Vec<PartKind> = Vec::new();
        for p in c.parts.iter().filter(|p| p.kind != PartKind::Drums) {
            if !kinds.contains(&p.kind) {
                kinds.push(p.kind);
            }
        }
        let from_mix = recon::transcribe_mix_parts(&c.frames, c.sample_rate, &kinds, tuning)
            .unwrap_or_default();
        for (k, est) in kinds.iter().zip(&from_mix) {
            let same: Vec<&PartCase> = c.parts.iter().filter(|p| p.kind == *k).collect();
            let label = kind_label(k);
            let truth: Vec<NoteSpan> = same.iter().flat_map(|p| p.truth.iter().copied()).collect();
            let est = to_spans(est);
            if let Ok(dir) = std::env::var("RECON_DUMP") {
                let path = std::path::Path::new(&dir).join(format!("{}-{label}.json", c.name));
                std::fs::write(
                    path,
                    serde_json::json!({"truth": truth, "est": est, "tags": c.tags}).to_string(),
                )
                .ok();
            }
            let f1 = mir_eval::note_f(&truth, &est, false).f;
            let f2 = mir_eval::note_f(&truth, &est, true).f;
            for key in keys(&label) {
                rows.entry((key, "FromMix".into()))
                    .or_default()
                    .push((f1, f2));
            }
        }
        // 本番の経路(曲全体を起こしてトラックに振り分け、パートへ割り当てる): 骨組みを解析し、曲全体の音と左右の差を渡す
        let mix = recon::MixAudio {
            mid: &c.frames,
            side: c.side.as_deref(),
            sample_rate: c.sample_rate,
        };
        let song = recon::analyze(&c.frames, c.sample_rate, Default::default())
            .ok()
            .and_then(|sk| {
                let t0 = std::time::Instant::now();
                let song = recon::transcribe_song(&sk, &mix).ok()?;
                let took = t0.elapsed().as_secs_f64();
                let len = c.frames.len() as f64 / c.sample_rate as f64;
                eprintln!(
                    "  {}: 曲全体を起こして振り分け {took:.1} 秒(曲 {len:.0} 秒、トラック {})",
                    c.name,
                    song.tracks.len()
                );
                Some((sk, song))
            });
        if let Some((sk, song)) = &song {
            for (label, f) in assigned_scores(c, sk, song, &labels) {
                for key in keys(&label) {
                    rows.entry((key, "Song".into())).or_default().push(f);
                }
            }
            for (label, f) in old_role_scores(c, sk, &labels) {
                for key in keys(&label) {
                    rows.entry((key, "FromMix".into())).or_default().push(f);
                }
            }
        }
        // 上の声部(旋律 + 和音)をまとめて(旋律と和音の分け方に左右されない比べ)
        let upper_truth: Vec<NoteSpan> = c
            .parts
            .iter()
            .filter(|p| matches!(p.kind, PartKind::Melody | PartKind::Poly))
            .flat_map(|p| p.truth.iter().copied())
            .collect();
        let upper_of = |est: &[Vec<recon::RawNote>]| -> Vec<NoteSpan> {
            kinds
                .iter()
                .zip(est)
                .filter(|(k, _)| matches!(k, PartKind::Melody | PartKind::Poly))
                .flat_map(|(_, v)| to_spans(v))
                .collect()
        };
        if !upper_truth.is_empty() {
            let est = upper_of(&from_mix);
            let f1 = mir_eval::note_f(&upper_truth, &est, false).f;
            let f2 = mir_eval::note_f(&upper_truth, &est, true).f;
            for key in keys("Upper") {
                rows.entry((key, "FromMix".into()))
                    .or_default()
                    .push((f1, f2));
            }
            // 和声の一致(鳴っている音名)。2 つの列に同じ値を入れる
            let h = mir_eval::chroma_f(&upper_truth, &est).f;
            for key in keys("Upper(和声)") {
                rows.entry((key, "FromMix".into()))
                    .or_default()
                    .push((h, h));
            }
            // 推定した和音から伴奏を組み立てたとき(音符の一致と和声の一致)
            if let Ok(sk) = recon::analyze(&c.frames, c.sample_rate, Default::default()) {
                let est = to_spans(&recon::chord_part_notes(&sk));
                let f1 = mir_eval::note_f(&upper_truth, &est, false).f;
                let f2 = mir_eval::note_f(&upper_truth, &est, true).f;
                for key in keys("Upper") {
                    rows.entry((key, "FromChords".into()))
                        .or_default()
                        .push((f1, f2));
                }
                let h = mir_eval::chroma_f(&upper_truth, &est).f;
                for key in keys("Upper(和声)") {
                    rows.entry((key, "FromChords".into()))
                        .or_default()
                        .push((h, h));
                }
            }
        }
        // ほかの道具が曲全体から起こした音符(--notes)
        if let Some(dir) = ext_notes {
            let path = dir.join(format!("{}.json", c.name));
            let ext: Vec<serde_json::Value> = std::fs::read_to_string(&path)
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok())
                .unwrap_or_default();
            if !ext.is_empty() {
                let note = |v: &serde_json::Value| recon::RawNote {
                    start: v["onset"].as_f64().unwrap_or(0.0),
                    end: v["offset"].as_f64().unwrap_or(0.0),
                    pitch: v["pitch"].as_u64().unwrap_or(0) as u8,
                    vel: v["velocity"].as_u64().unwrap_or(100) as u8,
                };
                let pitched: Vec<recon::RawNote> = ext
                    .iter()
                    .filter(|v| !v["is_drum"].as_bool().unwrap_or(false))
                    .map(note)
                    .collect();
                let split = recon::split_voices(&pitched, &kinds);
                let mut score = |label: String, truth: &[NoteSpan], est: &[NoteSpan], m: &str| {
                    let f1 = mir_eval::note_f(truth, est, false).f;
                    let f2 = mir_eval::note_f(truth, est, true).f;
                    for key in keys(&label) {
                        rows.entry((key, m.to_owned())).or_default().push((f1, f2));
                    }
                };
                for (k, est) in kinds.iter().zip(&split) {
                    let truth: Vec<NoteSpan> = c
                        .parts
                        .iter()
                        .filter(|p| p.kind == *k)
                        .flat_map(|p| p.truth.iter().copied())
                        .collect();
                    score(kind_label(k), &truth, &to_spans(est), "Ext");
                }
                // 和声の一致は score と同じ表に入れるので、ここでは値だけ求めて最後に入れる
                let mut ext_harmony = None;
                if !upper_truth.is_empty() {
                    let est = upper_of(&split);
                    score("Upper".into(), &upper_truth, &est, "Ext");
                    ext_harmony = Some(mir_eval::chroma_f(&upper_truth, &est).f);
                }
                // ベースを楽器の番号(32〜39)で選んだとき
                let bass_truth: Vec<NoteSpan> = c
                    .parts
                    .iter()
                    .filter(|p| p.kind == PartKind::Bass)
                    .flat_map(|p| p.truth.iter().copied())
                    .collect();
                if !bass_truth.is_empty() {
                    let est: Vec<recon::RawNote> = ext
                        .iter()
                        .filter(|v| {
                            !v["is_drum"].as_bool().unwrap_or(false)
                                && (32..40).contains(&v["program"].as_u64().unwrap_or(0))
                        })
                        .map(note)
                        .collect();
                    score("Bass".into(), &bass_truth, &to_spans(&est), "Ext(楽器)");
                }
                let all_truth: Vec<NoteSpan> = c
                    .parts
                    .iter()
                    .filter(|p| p.kind != PartKind::Drums)
                    .flat_map(|p| p.truth.iter().copied())
                    .collect();
                score("Mix".into(), &all_truth, &to_spans(&pitched), "Ext");
                if let Some(h) = ext_harmony {
                    for key in keys("Upper(和声)") {
                        rows.entry((key, "Ext".into())).or_default().push((h, h));
                    }
                }
                // ドラム
                if let Some(p) = c.parts.iter().find(|p| p.kind == PartKind::Drums) {
                    for (class, pitches) in DRUM_CLASSES {
                        let mut t: Vec<f64> = p
                            .truth
                            .iter()
                            .filter(|n| pitches.contains(&n.pitch))
                            .map(|n| n.onset)
                            .collect();
                        if t.is_empty() {
                            continue;
                        }
                        let mut e: Vec<f64> = ext
                            .iter()
                            .filter(|v| {
                                v["is_drum"].as_bool().unwrap_or(false)
                                    && pitches.contains(&(v["pitch"].as_u64().unwrap_or(0) as u8))
                            })
                            .map(|v| v["onset"].as_f64().unwrap_or(0.0))
                            .collect();
                        e.sort_by(f64::total_cmp);
                        t.sort_by(f64::total_cmp);
                        let hit = mir_eval::match_events(&t, &e, 0.05);
                        let f = 2.0 * hit as f64 / (t.len() + e.len()) as f64;
                        for key in keys(&format!("Drums {class}")) {
                            rows.entry((key, "Ext".into())).or_default().push((f, f));
                        }
                    }
                }
            }
        }
        // 音程のあるパートを全部まとめて
        let truth: Vec<NoteSpan> = c
            .parts
            .iter()
            .filter(|p| p.kind != PartKind::Drums)
            .flat_map(|p| p.truth.iter().copied())
            .collect();
        if let Ok(est) = recon::transcribe_part(
            &c.frames,
            c.sample_rate,
            PartKind::Poly,
            NoteMethod::BasicPitch,
            tuning,
        ) {
            let est = to_spans(&est);
            let f1 = mir_eval::note_f(&truth, &est, false).f;
            let f2 = mir_eval::note_f(&truth, &est, true).f;
            for key in keys("Mix") {
                rows.entry((key, "BasicPitch".into()))
                    .or_default()
                    .push((f1, f2));
            }
        }
        // 曲から分離ツールで分けた音から起こす(入力は曲だけから作られているのでよい)
        if let Some(cache) = separate {
            let work = cache.join(format!("{}-{}", c.name, c.frames.len()));
            let names = ["vocals", "drums", "bass", "other"];
            let stems: Option<Vec<Vec<f32>>> = if names
                .iter()
                .all(|n| work.join(format!("{n}.wav")).is_file())
            {
                names
                    .iter()
                    .map(|n| {
                        glaux_engine::load_wav_mono(&work.join(format!("{n}.wav")))
                            .ok()
                            .map(|d| d.frames)
                    })
                    .collect()
            } else {
                match glaux_mcp::stems::separate_mid(
                    &c.frames,
                    c.side.as_deref(),
                    c.sample_rate,
                    &work,
                ) {
                    Ok(v) => {
                        for (n, m) in &v {
                            write_wav(&work.join(format!("{n}.wav")), m, c.sample_rate);
                        }
                        let _ = std::fs::remove_dir_all(work.join("demucs_out"));
                        Some(v.into_iter().map(|x| x.1).collect())
                    }
                    Err(e) => {
                        eprintln!("{}: 分けられません: {e}", c.name);
                        None
                    }
                }
            };
            if let Some(stems) = stems {
                let stem = |n: &str| &stems[names.iter().position(|x| *x == n).unwrap_or(3)];
                // (種類, 分けた音, 名前): 作業場と同じ割り当て(旋律は歌、楽器だけの曲なら「その他」)と、
                // 旋律を歌・「その他」のどちらかに決めて起こした場合
                let melody_src = if recon::melody_from_other(stem("vocals"), stem("other")) {
                    "other"
                } else {
                    "vocals"
                };
                let mut jobs: Vec<(PartKind, &str, String)> = Vec::new();
                for k in &kinds {
                    let src = match k {
                        PartKind::Melody => melody_src,
                        PartKind::Bass => "bass",
                        _ => "other",
                    };
                    jobs.push((*k, src, "Sep".into()));
                    if *k == PartKind::Melody {
                        jobs.push((*k, "vocals", "Sep(歌)".into()));
                        jobs.push((*k, "other", "Sep(その他)".into()));
                    }
                }
                for (k, src, method) in jobs {
                    let same: Vec<&PartCase> = c.parts.iter().filter(|p| p.kind == k).collect();
                    let label = kind_label(&k);
                    let truth: Vec<NoteSpan> =
                        same.iter().flat_map(|p| p.truth.iter().copied()).collect();
                    let Ok(est) = recon::transcribe_part(
                        stem(src),
                        c.sample_rate,
                        k,
                        k.default_method(),
                        tuning,
                    ) else {
                        continue;
                    };
                    let est = to_spans(&est);
                    let f1 = mir_eval::note_f(&truth, &est, false).f;
                    let f2 = mir_eval::note_f(&truth, &est, true).f;
                    for key in keys(&label) {
                        rows.entry((key, method.clone()))
                            .or_default()
                            .push((f1, f2));
                    }
                    if k == PartKind::Poly && method == "Sep" && !upper_truth.is_empty() {
                        let h = mir_eval::chroma_f(&upper_truth, &est).f;
                        for key in keys("Upper(和声)") {
                            rows.entry((key, "Sep".into())).or_default().push((h, h));
                        }
                    }
                }
                // ドラム
                if let Some(p) = c.parts.iter().find(|p| p.kind == PartKind::Drums) {
                    if let Ok(est) = recon::transcribe_part(
                        stem("drums"),
                        c.sample_rate,
                        PartKind::Drums,
                        NoteMethod::Drums,
                        0.0,
                    ) {
                        for (class, pitches) in DRUM_CLASSES {
                            let mut t: Vec<f64> = p
                                .truth
                                .iter()
                                .filter(|n| pitches.contains(&n.pitch))
                                .map(|n| n.onset)
                                .collect();
                            if t.is_empty() {
                                continue;
                            }
                            let mut e: Vec<f64> = est
                                .iter()
                                .filter(|n| pitches.contains(&n.pitch))
                                .map(|n| n.start)
                                .collect();
                            e.sort_by(f64::total_cmp);
                            t.sort_by(f64::total_cmp);
                            let hit = mir_eval::match_events(&t, &e, 0.05);
                            let f = 2.0 * hit as f64 / (t.len() + e.len()) as f64;
                            for key in keys(&format!("Drums {class}")) {
                                rows.entry((key, "Sep".into())).or_default().push((f, f));
                            }
                        }
                    }
                }
            }
        }
        secs += t0.elapsed().as_secs_f64();
    }
    println!("\n== パートの譜起こし(音符の F 値: 立ち上がり / 終わりも)==");
    println!(
        "{:<22}{:<12}{:>4}{:>9}{:>9}",
        "パート", "方式", "n", "onset", "offset"
    );
    for ((part, m), v) in &rows {
        let n = v.len() as f64;
        let a = v.iter().map(|x| x.0).sum::<f64>() / n;
        let b = v.iter().map(|x| x.1).sum::<f64>() / n;
        println!("{part:<22}{m:<12}{:>4}{a:>9.3}{b:>9.3}", v.len());
    }
    println!("譜起こしにかかった時間: {secs:.1} 秒");
}

/// トラックへの振り分け(`glaux_engine::track_partition`、調査文書 13.29 節)を、今の版・折り畳み・選び直し・足し引きと比べる。
///
/// 解析に渡すのは曲全体の音(`frames` と `side`)だけ。正解の音符は、手がかりの重みと散り方の学習(試す曲は抜く)と採点にだけ使う
fn eval_partition(cases: &[Case], harmonic: bool, labels: Option<&Path>, save: Option<&Path>) {
    use glaux_engine::inverse_render as ir;
    use glaux_engine::phase_carrier as pc;
    use glaux_engine::track_partition::{self as tp, PartitionModel, PartitionOptions};
    use glaux_engine::{notefit::Note as Cand, tensor_fold as tf};
    let labels: serde_json::Value = labels
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    let songs = phase_songs(cases, harmonic);
    let models = phase_models(&songs, 3, &[], false);
    let after = tf::RefineOptions {
        merge: false,
        ..Default::default()
    };
    let spans = |tracks: &[Vec<Cand>]| -> Vec<Vec<NoteSpan>> {
        tracks
            .iter()
            .map(|t| t.iter().map(cand_span).collect())
            .collect()
    };

    /// 振り分ける前の音符(どの振り分けも同じものを使う)
    struct Kept {
        notes: Vec<Cand>,
        probability: Vec<f32>,
        traits: Vec<Vec<f32>>,
        label: Vec<Option<usize>>,
        /// 柱3 までの振り分け(`tensor_fold` の音色のまとまり)
        third: Vec<Vec<Cand>>,
    }
    let mut rows: Vec<ReconRow> = Vec::new();
    let mut kept: Vec<Kept> = Vec::new();
    for (s, m) in songs.iter().zip(&models) {
        let (audio, sr) = (&s.case.frames[..], s.case.sample_rate);
        let set = &s.sets[3];
        let p: Vec<f32> = set.x.iter().map(|x| m.probability(x)).collect();
        let mut push = |name: &str, est: Vec<Vec<NoteSpan>>| {
            rows.push(ReconRow::new(s.case, name, &s.truth, &est, &s.drums));
        };
        push("今・声部", voice_tracks(&s.base));
        push(
            "緩い・柱1",
            spans(
                &tf::refine_and_cluster_with_tensor(
                    &s.tensor,
                    &s.sets[0].notes,
                    &Default::default(),
                )
                .tracks(),
            ),
        );
        let second = pc::refine_described(&s.field, &set.notes, &set.x, m, &Default::default());
        let fold = |notes: &[Cand]| {
            spans(&tf::refine_and_cluster_with_tensor(&s.tensor, notes, &after).tracks())
        };
        push("全部+柱2", fold(&second.notes));
        let song = ir::Song {
            field: &s.field,
            audio,
            sample_rate: sr,
            tuning_cents: s.tuning,
        };
        let refine = |low_voice: bool| {
            let o = ir::InverseOptions {
                low_voice,
                ..Default::default()
            };
            ir::refine(&song, &set.notes, &set.x, &p, &o)
        };
        let low = refine(true);
        push(
            "柱3",
            if low.low_voice.is_some_and(|l| l.use_carriers) {
                spans(&[low.notes])
            } else {
                fold(&low.notes)
            },
        );
        let third = refine(false);
        let third_tracks =
            tf::refine_and_cluster_with_tensor(&s.tensor, &third.notes, &after).tracks();
        push("柱3 低音選択なし", spans(&third_tracks));
        let (cues, probability) = tf::sorted_cues(&s.tensor, &third.notes, &third.probability);
        let notes: Vec<Cand> = cues.iter().map(|c| c.note).collect();
        let label = truth_labels(&s.truth, &notes);
        kept.push(Kept {
            traits: tp::traits_of(&s.field, &cues),
            notes,
            probability,
            label,
            third: third_tracks,
        });
    }

    // 外す手がかり(`track_partition::traits_of` の並び)
    let groups: [(&str, &[(usize, usize)]); 6] = [
        ("  −音域・長さ", &[(0, 2)]),
        ("  −左右", &[(2, 5)]),
        ("  −倍音の並び", &[(5, 6), (11, 31)]),
        ("  −声部・同時の数", &[(6, 8), (10, 11)]),
        ("  −繰り返し", &[(8, 9)]),
        ("  −減り方", &[(31, 37)]),
    ];
    let one = PartitionOptions::default();
    type Run<'a> = (&'a str, &'a [(usize, usize)], PartitionOptions);
    let mut runs: Vec<Run> = vec![("柱4", &[], one)];
    for (name, prior_notes, confidence, cohesion) in [
        ("  曲内の決め直しなし", 0.0, 0.0, 0.0),
        ("  +確信度の重み", one.prior_notes, 1.0, 0.0),
        ("  +和音の結束", one.prior_notes, 0.0, 2.0),
    ] {
        let o = PartitionOptions {
            prior_notes,
            confidence,
            cohesion,
            ..one
        };
        runs.push((name, &[], o));
    }
    runs.extend(groups.iter().map(|(name, off)| (*name, *off, one)));
    let real = songs.iter().filter(|s| s.real).count();
    // 本番の割り当てまで通したパートの点(重みは上と同じく、試す曲を抜いたもの): (パート, 自分の曲か, 方法)
    type PartKey = (String, bool, &'static str);
    let mut parts: BTreeMap<PartKey, Vec<(f64, f64)>> = BTreeMap::new();
    for (name, off, o) in &runs {
        let traits: Vec<Vec<Vec<f32>>> = kept
            .iter()
            .map(|k| {
                let mut x = k.traits.clone();
                for v in &mut x {
                    off.iter().for_each(|(a, b)| v[*a..*b].fill(0.0));
                }
                x
            })
            .collect();
        let fit = |keep: &dyn Fn(&PhaseSong) -> bool| {
            let rows: Vec<tp::Labeled> = (0..songs.len())
                .filter(|i| keep(&songs[*i]))
                .map(|i| tp::Labeled {
                    traits: &traits[i],
                    label: &kept[i].label,
                })
                .collect();
            PartitionModel::fit(&rows)
        };
        let mut folds: BTreeMap<usize, PartitionModel> = BTreeMap::new();
        for (i, s) in songs.iter().enumerate() {
            let model = folds.entry(s.fold).or_insert_with(|| {
                if real >= 2 {
                    fit(&|x| x.fold != s.fold)
                } else {
                    PartitionModel::builtin()
                }
            });
            let k = &kept[i];
            let r = tp::partition(&traits[i], &k.notes, &k.probability, model, o);
            let mut push = |name: &str, est: Vec<Vec<NoteSpan>>| {
                rows.push(ReconRow::new(s.case, name, &s.truth, &est, &s.drums));
            };
            push(name, spans(&r.tracks(&k.notes)));
            if *name == "柱4" {
                let mix = recon::MixAudio {
                    mid: &s.case.frames,
                    side: s.case.side.as_deref(),
                    sample_rate: s.case.sample_rate,
                };
                let mut add = |method: &'static str, scores: PartScores| {
                    for (label, f) in scores {
                        let key = (label, s.real, method);
                        parts.entry(key).or_default().push(f);
                    }
                };
                for (method, tracks) in [("柱3", &k.third), ("柱4", &r.tracks(&k.notes))] {
                    let song = recon::finish_tracks(tracks, None, &s.base, &mix, s.tuning);
                    add(method, assigned_scores(s.case, &s.skeleton, &song, &labels));
                }
                let mut kinds: Vec<recon::PartKind> = Vec::new();
                for p in &s.case.parts {
                    if p.kind != recon::PartKind::Drums && !kinds.contains(&p.kind) {
                        kinds.push(p.kind);
                    }
                }
                let old = recon::split_voices(&s.base, &kinds);
                add("以前", kind_scores(s.case, &kinds, &old));
                add("以前", old_role_scores(s.case, &s.skeleton, &labels));
                // 数の選び方だけの損を見る(正解を見て選ぶので、上限の目安)
                let best = r
                    .levels
                    .iter()
                    .map(|l| {
                        let p = tp::Partition {
                            source: l.source.clone(),
                            count: l.k,
                            levels: Vec::new(),
                        };
                        let est = spans(&p.tracks(&k.notes));
                        (mir_eval::multitrack_f(&s.truth, &est).post.f, est)
                    })
                    .max_by(|a, b| a.0.total_cmp(&b.0));
                if let Some((_, est)) = best {
                    push("  (数を正解で選ぶ)", est);
                }
            }
        }
        if let (Some(path), true) = (save, off.is_empty() && *name == "柱4") {
            match serde_json::to_string(&fit(&|_| true)).map(|x| std::fs::write(path, x + "\n")) {
                Ok(Ok(())) => println!("散り方を書き出しました: {}", path.display()),
                e => eprintln!("散り方を書き出せません: {e:?}"),
            }
        }
    }
    // 曲ごとにまとめて見られるように並べ直す
    let place: BTreeMap<&str, usize> = songs
        .iter()
        .enumerate()
        .map(|(i, s)| (s.case.name.as_str(), i))
        .collect();
    rows.sort_by_key(|r| place.get(r.song.as_str()).copied());
    print_recon_rows(&rows, |r| r.real && !r.system.starts_with("  "));
    println!("\n== 「柱3 低音選択なし」からの変化(曲ごとの差の平均 ± 標準誤差、上がった曲の数)==");
    for (label, real) in [("自分の曲", true), ("自動生成", false)] {
        let of = |system: &str| -> Vec<&ReconRow> {
            rows.iter()
                .filter(|r| r.real == real && r.system == system)
                .collect()
        };
        let before = of("柱3 低音選択なし");
        if before.len() < 2 {
            continue;
        }
        for (name, ..) in &runs {
            let d: Vec<f64> = of(name)
                .iter()
                .zip(&before)
                .map(|(a, b)| a.score.post.f - b.score.post.f)
                .collect();
            let n = d.len() as f64;
            let mean = d.iter().sum::<f64>() / n;
            let var = d.iter().map(|d| (d - mean).powi(2)).sum::<f64>() / (n - 1.0);
            let up = d.iter().filter(|d| **d > 0.0).count();
            println!(
                "{label} {name:<20}  後 {mean:+.4} ± {:.4}({up}/{n})",
                (var / n).sqrt()
            );
        }
    }
    println!(
        "\n== パートに割り当てた後(立ち上がりの F / 終わりも〈和声の行は和声の一致〉)==\n\
         以前の方法 → 候補を選び直して 柱3 の振り分け → 柱4 の振り分け(差は 柱4 − 柱3 の平均 ± 標準誤差)"
    );
    for ((label, real, method), new) in &parts {
        if *method != "柱4" {
            continue;
        }
        let of = |m: &'static str| parts.get(&(label.clone(), *real, m));
        let show = |v: Option<&Vec<(f64, f64)>>| {
            let v = v.map(Vec::as_slice).unwrap_or_default();
            let n = v.len().max(1) as f64;
            let sum = v.iter().fold((0.0, 0.0), |a, x| (a.0 + x.0, a.1 + x.1));
            format!("{:.3} / {:.3}", sum.0 / n, sum.1 / n)
        };
        let d: Vec<f64> = of("柱3")
            .into_iter()
            .flatten()
            .zip(new)
            .map(|(a, b)| b.0 - a.0)
            .collect();
        let n = d.len().max(1) as f64;
        let mean = d.iter().sum::<f64>() / n;
        let var = d.iter().map(|d| (d - mean).powi(2)).sum::<f64>() / (n - 1.0).max(1.0);
        println!(
            "{} {label:<22}{:>3} 曲  {}  →  {}  →  {}   {mean:+.4} ± {:.4}",
            if *real {
                "自分の曲"
            } else {
                "自動生成"
            },
            new.len(),
            show(of("以前")),
            show(of("柱3")),
            show(Some(new)),
            (var / n).sqrt()
        );
    }
}
