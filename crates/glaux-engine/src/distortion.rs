//! 歪み・押さえ込み・音割れの測り方(MCP の `check_distortion` の実体)。AI が「狙った歪みか、事故の音割れか」を
//! 数で見分けるため。
//!
//! - エフェクトの効き目([`fx_impact`]): トラックをソロで、エフェクトありとエフェクトを外したものの 2 つを描き出し、
//!   クレスト・PLR・立ち上がりの強さ・4 kHz 以上の量・平坦さ(雑音っぽさ)を比べる。立ち上がりは、外した音で
//!   見つけた音の頭の同じ位置で測る(両方で同じ音を比べる)。あわせて、マスターのクリップ防止を通す前の
//!   生のピーク・0 dBFS への張り付き・クリップ防止を踏む量を測る([`ClipStats`])
//! - 試験の音([`fx_probe`]): トラックのエフェクトの列に、1 音と 2 音(長 3 度)を音量を変えて通し、
//!   歪み率(THD = 2〜10 倍音)・相互変調(IMD)・押さえ込み(小さい音に対して大きい音がどれだけ増えないか)・
//!   折り返し雑音(整数倍音のどれでもない成分)を分けて測る。
//!   音の高さはトラックのノートの音域(真ん中の音)に合わせる(ベースに 440 Hz を通すと、EQ で削られて比べられない)
//!   エフェクトのつながり(fx_links)があれば、分岐・合流・線の音量のとおりに通す
//! - 判定([`verdict`]): 2 つを合わせて「音楽的な歪み」と「音割れ・破綻」に分ける
//!
//! どちらも 48 kHz。

use crate::analyze::{integrated_lufs, render_for_analysis, welch_power};
use crate::export::ExportError;
use crate::genre::GenreProfile;
use glaux_core::{Project, Tick, TrackId};
use serde::Serialize;

const SR: f64 = 48_000.0;

fn db(a: f64) -> f64 {
    20.0 * a.max(1e-9).log10()
}
fn r1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}
fn r2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

/// 音 1 つぶんの指標
#[derive(Clone, Debug, Serialize)]
pub struct Levels {
    pub loudness_lufs: f64,
    /// 生のピーク(dBFS。マスターのクリップ防止の前。0 を超えうる)
    pub peak_db: f64,
    pub crest_factor_db: f64,
    pub plr_db: f64,
    /// 音の頭の強さ(頭 10 ms のピーク − その後 30〜130 ms の RMS、dB。音の頭ごとの平均)。下がると立ち上がりが丸く・平らに
    pub attack_db: Option<f64>,
    /// 4 kHz 以上のエネルギーの割合(dB。全体に対して)
    pub high_db: f64,
    /// スペクトルの平坦さ 0〜1(100 Hz〜16 kHz。1 に近いほど雑音っぽい。歪みで倍音が密になると上がる)
    pub flatness: f64,
}

/// マスターの最後のクリップ防止(soft_clip)が効き始める大きさ
const SOFT_CLIP_KNEE: f32 = 0.9;
/// 張り付きとみなす大きさ
const CLIP_LEVEL: f32 = 0.999;
/// 続けてこの数以上張り付いたら、耳に付く硬い音割れ
pub const HARD_CLIP_RUN: usize = 3;

/// 音割れの指標(エフェクトを通した後、マスターのクリップ防止の前の音で測る)
#[derive(Clone, Debug, Serialize)]
pub struct ClipStats {
    /// 0 dBFS に張り付いた(|x| ≥ 0.999)サンプルの数と割合、続けて張り付いた最大の長さ。3 以上続けば硬い音割れ
    pub clipped_samples: usize,
    pub clipped_ratio: f64,
    pub max_consecutive_clips: usize,
    /// トラック単体で −0.9 dBFS(マスターのクリップ防止が効き始める所)を超えた割合と、最大の超過(dB。超えなければ 0)。
    /// 超えるほどマスターでもう一度潰れて二重に割れる
    pub master_soft_clip_ratio: f64,
    pub over_soft_clip_db: f64,
}

/// ステレオ(左右交互)の音割れの指標。張り付きの長さは左右別々に数える
pub(crate) fn clip_stats(stereo: &[f32]) -> ClipStats {
    let (mut clipped, mut over, mut longest) = (0usize, 0usize, 0usize);
    let mut run = [0usize; 2];
    let mut peak = 0.0f32;
    for (i, x) in stereo.iter().enumerate() {
        let a = x.abs();
        peak = peak.max(a);
        over += usize::from(a > SOFT_CLIP_KNEE);
        let r = &mut run[i % 2];
        if a >= CLIP_LEVEL {
            clipped += 1;
            *r += 1;
            longest = longest.max(*r);
        } else {
            *r = 0;
        }
    }
    let n = stereo.len().max(1) as f64;
    let ratio = |k: usize| (k as f64 / n * 1e6).round() / 1e6;
    ClipStats {
        clipped_samples: clipped,
        clipped_ratio: ratio(clipped),
        max_consecutive_clips: longest,
        master_soft_clip_ratio: ratio(over),
        over_soft_clip_db: r1((db(peak as f64) - db(SOFT_CLIP_KNEE as f64)).max(0.0)),
    }
}

/// エフェクトの効き目(エフェクトありとエフェクトを外した音の比較)
#[derive(Clone, Debug, Serialize)]
pub struct FxImpact {
    /// エフェクト後の生のピーク(dBFS)
    pub peak_db: f64,
    #[serde(flatten)]
    pub clip: ClipStats,
    /// 0 dBFS を超えて音割れしているか
    pub clipping_detected: bool,
    pub with_fx: Levels,
    pub without_fx: Levels,
    /// あり − なし
    pub loudness_change_db: f64,
    pub crest_change_db: f64,
    pub attack_change_db: Option<f64>,
    pub high_change_db: f64,
    pub flatness_change: f64,
    /// 比べて分かったこと(日本語の短い文)
    pub notes: Vec<String>,
}

/// 音の頭(サンプルの位置)。5 ms ごとのエネルギーが、直前 50 ms の平均より 6 dB 以上上がり、-50 dBFS を超えた所。
/// 近すぎる頭(80 ms 以内)は 1 つにまとめる。最大 64 個
fn onsets(mono: &[f32]) -> Vec<usize> {
    let hop = (SR * 0.005) as usize;
    let env: Vec<f64> = mono
        .chunks(hop)
        .map(|c| c.iter().map(|s| (*s as f64).powi(2)).sum::<f64>() / c.len().max(1) as f64)
        .collect();
    let mut out: Vec<usize> = Vec::new();
    for i in 10..env.len() {
        let prev = env[i - 10..i].iter().sum::<f64>() / 10.0;
        let e = env[i];
        if 10.0 * e.max(1e-12).log10() > -50.0 && e > prev * 4.0 {
            let pos = i * hop;
            if out.last().is_none_or(|&l| pos - l > (SR * 0.08) as usize) {
                out.push(pos);
                if out.len() >= 64 {
                    break;
                }
            }
        }
    }
    out
}

fn attack_db(mono: &[f32], heads: &[usize]) -> Option<f64> {
    let ms = |m: f64| (SR * m / 1000.0) as usize;
    let vals: Vec<f64> = heads
        .iter()
        .filter(|&&o| o + ms(130.0) <= mono.len())
        .filter_map(|&o| {
            let peak = mono[o..o + ms(10.0)]
                .iter()
                .fold(0.0f32, |m, s| m.max(s.abs())) as f64;
            let tail = &mono[o + ms(30.0)..o + ms(130.0)];
            let rms =
                (tail.iter().map(|s| (*s as f64).powi(2)).sum::<f64>() / tail.len() as f64).sqrt();
            (peak > 1e-4).then(|| db(peak) - db(rms))
        })
        .collect();
    (!vals.is_empty()).then(|| r1(vals.iter().sum::<f64>() / vals.len() as f64))
}

fn levels(stereo: &[f32], heads: &[usize]) -> Levels {
    let mono: Vec<f32> = stereo
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| (c[0] + c[1]) * 0.5)
        .collect();
    let peak = stereo.iter().fold(0.0f32, |m, s| m.max(s.abs())) as f64;
    let ms = stereo.iter().map(|s| (*s as f64).powi(2)).sum::<f64>() / stereo.len().max(1) as f64;
    let rms_db = 10.0 * ms.max(1e-12).log10();
    let lufs = integrated_lufs(stereo);
    let n = 4096;
    let power = welch_power(&mono, n);
    let bin = SR / n as f64;
    let total: f64 = power.iter().sum::<f64>().max(1e-18);
    let high: f64 = power
        .iter()
        .enumerate()
        .filter(|(i, _)| *i as f64 * bin >= 4000.0)
        .map(|(_, p)| p)
        .sum();
    let band: Vec<f64> = power
        .iter()
        .enumerate()
        .filter(|(i, _)| (100.0..16_000.0).contains(&(*i as f64 * bin)))
        .map(|(_, p)| p.max(1e-20))
        .collect();
    let flatness = if band.is_empty() {
        0.0
    } else {
        let g = (band.iter().map(|p| p.ln()).sum::<f64>() / band.len() as f64).exp();
        let a = band.iter().sum::<f64>() / band.len() as f64;
        g / a.max(1e-20)
    };
    Levels {
        loudness_lufs: r1(lufs),
        peak_db: r1(db(peak)),
        crest_factor_db: r1(db(peak) - rms_db),
        plr_db: if lufs.is_finite() {
            r1(crate::loudness::true_peak_db(stereo) - lufs)
        } else {
            f64::NAN
        },
        attack_db: attack_db(&mono, heads),
        high_db: r1(10.0 * (high / total).max(1e-12).log10()),
        flatness: (flatness * 1000.0).round() / 1000.0,
    }
}

/// トラックをソロで、エフェクトありとエフェクトを外したもので描き出して比べる
pub fn fx_impact(
    project: &Project,
    track: &TrackId,
    range: Option<(Tick, Tick)>,
    bank: &crate::data::SampleBank,
) -> Result<FxImpact, String> {
    let _job = crate::budget::heavy();
    // 曲の中で聞こえるとおりに単体で(バス・センドの響きとサイドチェインは残し、マスターのエフェクトは外す)
    let mut wet = crate::analyze::solo_view(project, std::slice::from_ref(track), false);
    let Some(t) = wet.tracks.iter_mut().find(|t| &t.id == track) else {
        return Err(format!("track not found: {track}"));
    };
    t.mute = false;
    if t.effects.iter().all(|e| e.bypass || e.ui.parked) {
        return Err("このトラックには効いているエフェクトがありません".to_owned());
    }
    let mut dry = wet.clone();
    if let Some(t) = dry.tracks.iter_mut().find(|t| &t.id == track) {
        t.effects.clear();
        t.fx_links = None;
    }
    let render = |p: &Project| -> Result<Vec<f32>, String> {
        render_for_analysis(p, range, bank).map_err(|e: ExportError| e.to_string())
    };
    // CLAP を含むならプラグインのインスタンスを作るので 1 つずつ
    let (a, b) = if crate::plugins::project_plugins(&wet).is_empty() {
        crate::budget::join(|| render(&wet), || render(&dry))
    } else {
        (render(&wet), render(&dry))
    };
    let (a, b) = (a?, b?);
    let dry_mono: Vec<f32> = b
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| (c[0] + c[1]) * 0.5)
        .collect();
    let heads = onsets(&dry_mono);
    let (w, d) = (levels(&a, &heads), levels(&b, &heads));
    let clip = clip_stats(&a);
    let clipping_detected = clip.max_consecutive_clips >= HARD_CLIP_RUN || w.peak_db > 0.0;
    let crest = r1(w.crest_factor_db - d.crest_factor_db);
    let attack = match (w.attack_db, d.attack_db) {
        (Some(x), Some(y)) => Some(r1(x - y)),
        _ => None,
    };
    let high = r1(w.high_db - d.high_db);
    let flat = ((w.flatness - d.flatness) * 1000.0).round() / 1000.0;
    let mut notes = Vec::new();
    if clipping_detected {
        notes.push(format!(
            "音割れ: ピークが {:+.1} dBFS、0 dBFS への張り付きが {} サンプル(最大 {} 連続)。level_db・gain_db を {:.0} dB 以上下げる{}",
            w.peak_db,
            clip.clipped_samples,
            clip.max_consecutive_clips,
            (w.peak_db + 1.0).max(1.0).ceil(),
            if d.peak_db > 0.0 {
                "(エフェクトの前からすでに超えている。音源の gain_db から直す)"
            } else {
                ""
            }
        ));
    } else if clip.over_soft_clip_db > 0.0 {
        notes.push(format!(
            "音割れの手前: この 1 本だけでマスターのクリップ防止(−0.9 dBFS)を {:.1} dB 超えている。ほかのパートと重なると二重に割れるので下げる",
            clip.over_soft_clip_db
        ));
    } else {
        notes.push(format!(
            "音割れは無い(ピーク {:.1} dBFS、0 dBFS への張り付きなし)",
            w.peak_db
        ));
    }
    if crest <= -3.0 {
        notes.push(format!("クレストが {:.1} dB 下がった: ピークが押さえ込まれて潰れている(打楽器は芯が無くなり、持続音は平たくなる)", -crest));
    }
    if let Some(a) = attack {
        if a <= -3.0 {
            notes.push(format!("音の頭が {:.1} dB 弱まった: 立ち上がりが丸く・平らになっている(アタックが前に出ない)", -a));
        } else if a >= 3.0 {
            notes.push(format!(
                "音の頭が {a:.1} dB 強まった: 立ち上がりが立っている"
            ));
        }
    }
    if high >= 3.0 {
        notes.push(format!("4 kHz 以上が {high:.1} dB 増えた: 歪みの倍音で明るく・ざらついている(狙いなら正常。刺さるなら tone を下げる)"));
    }
    if flat >= 0.05 {
        notes.push(format!(
            "平坦さが {flat:.3} 上がった: 倍音が密になって雑音っぽい(狙った荒さなら正常。濁るなら drive を下げるか low_cut で低域を分ける)"
        ));
    }
    if notes.len() == 1 {
        notes.push(
            "エフェクトを外した音と比べて、潰れ・ざらつきの大きな変化は見当たらない".to_owned(),
        );
    }
    Ok(FxImpact {
        peak_db: w.peak_db,
        clip,
        clipping_detected,
        loudness_change_db: r1(w.loudness_lufs - d.loudness_lufs),
        crest_change_db: crest,
        attack_change_db: attack,
        high_change_db: high,
        flatness_change: flat,
        with_fx: w,
        without_fx: d,
        notes,
    })
}

/// 試験の音 1 つの入力の大きさでの結果
#[derive(Clone, Debug, Serialize)]
pub struct ProbePoint {
    /// 入力のピーク(dBFS)
    pub input_db: f64,
    /// 1 音の出力の基音の大きさ − 入力(dB)
    pub gain_db: f64,
    /// 一番小さい入力のときの gain_db からどれだけ下がったか(dB)。大きいほど押さえ込まれている
    pub compression_db: f64,
    /// 歪み率(2〜10 倍音の和 / 基音、%)。音楽的な歪みの量
    pub thd_pct: f64,
    /// 整数倍音のどれでもない成分(折り返し雑音・濁り)の割合(全体に対する振幅、%)。音の高さと関係なく鳴る
    /// デジタルの割れ。1 未満なら気にならない
    pub aliasing_pct: f64,
    /// 偶数倍音 − 奇数倍音(dB、±60 まで)。プラス = 偶数が多い(温かい・真空管・テープ寄り)、
    /// マイナス = 奇数が多い(硬い・ファズ・クリップ寄り)。歪みがごく小さい(0.3 % 未満)ときは null
    pub even_minus_odd_db: Option<f64>,
    /// 2 音(1 音の高さと、その長 3 度上)の相互変調(差音・和音など 6 つの和 / 2 音、%)。高いと和音が濁る
    pub imd_pct: f64,
}

/// 試験の音の結果
#[derive(Clone, Debug, Serialize)]
pub struct FxProbe {
    /// 通したエフェクト(処理の順。内蔵のものだけ)
    pub chain: Vec<String>,
    /// 分岐・合流のあるつながり(fx_links)として通したか
    pub parallel: bool,
    /// 試験の音の高さ(Hz。トラックのノートの真ん中の音。ノートが無ければ 220)
    pub tone_hz: f64,
    pub points: Vec<ProbePoint>,
    /// 高い音(3 kHz 付近、−6 dBFS)の折り返し雑音の割合(%)。ワブル・リードの上の倍音がどれだけ汚れるか
    pub high_tone_aliasing_pct: f64,
    /// 低いパートのとき: サブ(50 Hz、−6 dBFS)の歪み率(%)。高いとサブが割れて土台が消える
    pub sub_thd_pct: Option<f64>,
    /// 低いパートのとき: 上の帯域(400 Hz、−12 dBFS)の歪み率(%)。low_cut で低域を分けていても、音楽的な歪みの量が分かる
    pub mid_thd_pct: Option<f64>,
    /// 整数倍でない成分を狙って作る・音を揺らすエフェクト(ring_mod・bitcrush・chorus など)。
    /// aliasing_pct・sub_thd_pct・mid_thd_pct は、狙いの成分を割れと数えないよう、これらを素通しにして測る
    pub non_harmonic_by_design: Vec<String>,
    /// 分かったこと(日本語の短い文)
    pub notes: Vec<String>,
}

/// 整数倍でない成分を狙って作る・音を揺らすエフェクト
const NON_HARMONIC: &[&str] = &[
    "ring_mod",
    "freq_shift",
    "bitcrush",
    "chorus",
    "flanger",
    "phaser",
    "tremolo",
    "auto_filter",
    "tape",
    "delay",
    "reverb",
    "pitch_shift",
    "harmonizer",
    "pitch_correct",
    "vocoder",
    "grain_delay",
];

/// 折り返し雑音の「多い」の目安(%)
const ALIASING_BAD_PCT: f64 = 3.0;
/// サブの歪み率・低いパートの相互変調の「割れて濁る」目安(%)
pub const SUB_THD_BAD_PCT: f64 = 25.0;
const LOW_IMD_BAD_PCT: f64 = 35.0;
/// 歪みが音の一部のジャンル(ダブステップ・メタルなど)での、相互変調の目安(%)。重ねた音の濁りも狙いのうち
const HEAVY_IMD_BAD_PCT: f64 = 60.0;
/// これより低い音が中心のパートを「低いパート」とみなす(Hz)
const LOW_PART_HZ: f64 = 200.0;

/// 試験の音の経路の 1 か所: 入ってくる音の (元, 倍率)。元 0 = 入力、k + 1 = `nodes[k]` の出力
type Feeds = Vec<(usize, f32)>;

/// 試験の音を通す経路(トラックのエフェクトのつながり)
struct Route {
    /// 処理の順のエフェクト(素通しは None)と、入ってくる音
    nodes: Vec<(Option<glaux_dsp::EffectParams>, Feeds)>,
    output: Feeds,
}

impl Route {
    /// `skip` の名前のエフェクトは素通しにする。返す名前は通したエフェクト(処理の順)
    fn new(track: &glaux_core::Track, skip: &[&str]) -> (Self, Vec<String>) {
        use glaux_core::model::routing::processing_order;
        use glaux_core::FxNode;
        let links = track.links();
        let order = processing_order(&track.effects, &links);
        let source = |n: &FxNode| match n {
            FxNode::Input => Some(0),
            FxNode::Fx(id) => order.iter().position(|o| o == id).map(|k| k + 1),
            FxNode::Output => None,
        };
        let feeds = |to: &FxNode| -> Feeds {
            links
                .iter()
                .filter(|l| &l.to == to)
                .filter_map(|l| Some((source(&l.from)?, 10f32.powf(l.gain_db / 20.0))))
                .collect()
        };
        let mut names = Vec::new();
        let nodes = order
            .iter()
            .map(|id| {
                let fx = track.effects.iter().find(|e| &e.id == id);
                let baked = fx.filter(|e| !e.bypass).and_then(|e| {
                    let glaux_core::PluginSource::Builtin { name } = &e.source else {
                        return None;
                    };
                    if skip.contains(&name.as_str()) {
                        return None;
                    }
                    let p = glaux_dsp::bake_effect(e, SR as f32, &|_| None)?;
                    names.push(name.clone());
                    Some(p)
                });
                (baked, feeds(&FxNode::Fx(id.clone())))
            })
            .collect();
        let output = feeds(&FxNode::Output);
        (Route { nodes, output }, names)
    }

    /// 1 本につながっただけの直列か
    fn is_serial(&self) -> bool {
        self.nodes
            .iter()
            .map(|(_, f)| f)
            .chain([&self.output])
            .enumerate()
            .all(|(i, f)| f.as_slice() == [(i, 1.0)])
    }

    /// モノの音を通して、左右の平均を返す。遅れるエフェクトのある枝とは、エンジンと同じように時刻をそろえて足す
    fn run(&self, input: &[f32]) -> Vec<f32> {
        let n = input.len();
        let mut outs: Vec<([Vec<f32>; 2], usize)> = vec![([input.to_vec(), input.to_vec()], 0)];
        let gather = |outs: &[([Vec<f32>; 2], usize)], feeds: &Feeds| {
            let time = feeds.iter().map(|(s, _)| outs[*s].1).max().unwrap_or(0);
            let mut sum = [vec![0.0f32; n], vec![0.0f32; n]];
            for (src, gain) in feeds {
                let (from, at) = &outs[*src];
                for (to, from) in sum.iter_mut().zip(from) {
                    for (t, f) in to.iter_mut().skip(time - at).zip(from) {
                        *t += f * gain;
                    }
                }
            }
            (sum, time)
        };
        for (fx, feeds) in &self.nodes {
            let (mut io, mut time) = gather(&outs, feeds);
            if let Some(p) = fx {
                let mut st = glaux_dsp::EffectState::for_params(p);
                let [l, r] = &mut io;
                for (l, r) in l.chunks_mut(512).zip(r.chunks_mut(512)) {
                    st.process_block(p, l, r, None);
                }
                time += p.latency() as usize;
            }
            outs.push((io, time));
        }
        let ([l, r], _) = gather(&outs, &self.output);
        l.iter().zip(&r).map(|(l, r)| (l + r) * 0.5).collect()
    }
}

/// 測る区間の長さ(1 秒 = 周波数の目盛りがちょうど 1 Hz)と、落ち着くまで捨てる長さ
const WINDOW: usize = SR as usize;
const SETTLE: usize = WINDOW / 2;

/// `hz` にいちばん近い、折り返した倍音が元の倍音に重ならない整数の周波数。
/// (サンプルレートを割り切る高さでは、折り返しが倍音の上に落ちて見分けられない)
fn probe_hz(hz: f64) -> f64 {
    fn gcd(a: usize, b: usize) -> usize {
        if b == 0 {
            a
        } else {
            gcd(b, a % b)
        }
    }
    let near = hz.round().max(20.0) as usize;
    (0..near)
        .flat_map(|d| [near + d, near.saturating_sub(d)])
        .find(|c| *c >= 20 && *c / gcd(*c, WINDOW) >= 7)
        .unwrap_or(near) as f64
}

/// 整数倍音のどれでもない成分の割合(振幅、%)。`y` は [`WINDOW`] サンプル、`f0` は整数の Hz
fn aliasing_pct(y: &[f32], f0: f64) -> f64 {
    use rustfft::{num_complex::Complex, FftPlanner};
    let n = y.len();
    let mut buf: Vec<Complex<f64>> = y
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let w = 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / n as f64).cos();
            Complex::new(*v as f64 * w, 0.0)
        })
        .collect();
    FftPlanner::<f64>::new()
        .plan_fft_forward(n)
        .process(&mut buf);
    let c = f0 as usize;
    // 倍音のすぐ脇(窓の広がり・コンプなどのゆっくりした揺れ)は数えず、その分は残りの広さから補う
    let guard = (c / 8).clamp(2, 6);
    let (mut all, mut off, mut bins, mut off_bins) = (0.0f64, 0.0f64, 0usize, 0usize);
    // 直流の近くと、20 kHz より上は見ない
    for (k, v) in buf
        .iter()
        .enumerate()
        .take(20_000.min(n / 2))
        .skip(guard + 1)
    {
        let p = v.norm_sqr();
        all += p;
        bins += 1;
        let near = k % c;
        if near.min(c - near) > guard {
            off += p;
            off_bins += 1;
        }
    }
    let scale = bins as f64 / off_bins.max(1) as f64;
    100.0 * (off * scale / all.max(1e-18)).min(1.0).sqrt()
}

/// 高さ `f0`・振幅 `amp` のサイン(試験の音の長さぶん)
fn probe_sine(f0: f64, amp: f64) -> Vec<f32> {
    (0..SETTLE + WINDOW)
        .map(|i| (amp * (std::f64::consts::TAU * f0 * i as f64 / SR).sin()) as f32)
        .collect()
}

/// 2〜10 倍音の大きさ
fn harmonics(y: &[f32], f0: f64) -> Vec<f64> {
    (2..=10)
        .map(|k| f0 * k as f64)
        .filter(|f| *f < SR * 0.45)
        .map(|f| tone(y, f))
        .collect()
}

/// 周波数 f の成分の大きさ(Goertzel。窓を掛けた振幅)
fn tone(x: &[f32], f: f64) -> f64 {
    let n = x.len();
    let w = std::f64::consts::TAU * f / SR;
    let (mut re, mut im, mut wsum) = (0.0f64, 0.0f64, 0.0f64);
    for (i, v) in x.iter().enumerate() {
        let hann = 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / n as f64).cos();
        let a = i as f64 * w;
        re += *v as f64 * hann * a.cos();
        im += *v as f64 * hann * a.sin();
        wsum += hann;
    }
    2.0 * (re * re + im * im).sqrt() / wsum.max(1e-9)
}

/// トラックのエフェクトの列に試験の音を通す
pub fn fx_probe(track: &glaux_core::Track) -> FxProbe {
    let (route, chain) = Route::new(track, &[]);
    // 整数倍でない成分を狙って作るエフェクトを素通しにした経路(折り返し・低域の割れだけを見る)
    let (steady, _) = Route::new(track, NON_HARMONIC);
    let run = |input: &[f32]| route.run(input);
    let aliasing = |hz: f64, amp: f64| {
        let y = steady.run(&probe_sine(hz, amp));
        r2(aliasing_pct(&y[SETTLE..], hz))
    };
    // 試験の音の高さ: トラックのノートの真ん中の音(40〜1000 Hz)
    let mut pitches: Vec<u8> = track
        .clips
        .iter()
        .filter_map(|c| c.notes())
        .flat_map(|ns| ns.iter().map(|n| n.pitch))
        .collect();
    pitches.sort_unstable();
    let f0 = pitches
        .get(pitches.len() / 2)
        .map_or(220.0, |&m| 440.0 * 2f64.powf((m as f64 - 69.0) / 12.0))
        .clamp(40.0, 1000.0);
    let f0 = probe_hz(f0);
    let (f1, f2) = (f0, f0 * 2f64.powf(4.0 / 12.0));
    let mut points: Vec<ProbePoint> = Vec::new();
    for input_db in [-30.0f64, -24.0, -18.0, -12.0, -6.0, 0.0] {
        let amp = 10f64.powf(input_db / 20.0);
        let y = run(&probe_sine(f0, amp));
        let y = &y[SETTLE..];
        let a1 = tone(y, f0);
        let hs = harmonics(y, f0);
        let thd = hs.iter().map(|h| h * h).sum::<f64>().sqrt() / a1.max(1e-9);
        let even = hs.iter().step_by(2).map(|h| h * h).sum::<f64>();
        let odd = hs.iter().skip(1).step_by(2).map(|h| h * h).sum::<f64>();
        // 2 音: 合わせたピークが入力の大きさになるように半分ずつ
        let two: Vec<f32> = (0..WINDOW)
            .map(|i| {
                let t = i as f64 / SR;
                (amp * 0.5
                    * ((std::f64::consts::TAU * f1 * t).sin()
                        + (std::f64::consts::TAU * f2 * t).sin())) as f32
            })
            .collect();
        let z = run(&two);
        let z = &z[SETTLE..];
        let base = (tone(z, f1).powi(2) + tone(z, f2).powi(2)).sqrt();
        let prods = [
            f2 - f1,
            2.0 * f1 - f2,
            2.0 * f2 - f1,
            f1 + f2,
            3.0 * f1 - 2.0 * f2,
            3.0 * f2 - 2.0 * f1,
        ];
        let imd = prods
            .iter()
            .map(|&f| tone(z, f).powi(2))
            .sum::<f64>()
            .sqrt()
            / base.max(1e-9);
        points.push(ProbePoint {
            input_db,
            gain_db: r1(db(a1) - db(amp)),
            compression_db: 0.0,
            thd_pct: r1(thd * 100.0),
            aliasing_pct: aliasing(f0, amp),
            even_minus_odd_db: (thd >= 0.003).then(|| {
                let floor = (a1 * 1e-4).powi(2);
                r1((10.0 * (even.max(floor) / odd.max(floor)).log10()).clamp(-60.0, 60.0))
            }),
            imd_pct: r1(imd * 100.0),
        });
    }
    let g0 = points.first().map_or(0.0, |p| p.gain_db);
    for p in &mut points {
        p.compression_db = r1(g0 - p.gain_db);
    }
    let high = probe_hz(3000.0);
    let high_tone_aliasing_pct = aliasing(high, 0.5);
    let thd_at = |hz: f64, amp: f64| {
        let y = steady.run(&probe_sine(hz, amp));
        let y = &y[SETTLE..];
        let h: f64 = harmonics(y, hz).iter().map(|h| h * h).sum();
        r1(h.sqrt() / tone(y, hz).max(1e-9) * 100.0)
    };
    let low_part = f0 < LOW_PART_HZ;
    let sub_thd_pct = low_part.then(|| thd_at(50.0, 0.5));
    let mid_thd_pct = low_part.then(|| thd_at(400.0, 0.25));
    let mut non_harmonic_by_design: Vec<String> = chain
        .iter()
        .filter(|n| NON_HARMONIC.contains(&n.as_str()))
        .cloned()
        .collect();
    non_harmonic_by_design.dedup();
    let mut notes = Vec::new();
    if chain.is_empty() {
        notes.push("内蔵のエフェクトが無い(または全部外してある)ので、試験の音は素通り".to_owned());
    } else {
        if let Some(p) = points.iter().find(|p| p.thd_pct >= 3.0) {
            notes.push(format!(
                "入力 {:.0} dBFS から倍音の歪み(thd_pct)が 3 % を超える(そこより大きい音が歪む。整数倍の音楽的な成分)",
                p.input_db
            ));
        }
        if let Some(p) = points.iter().find(|p| p.compression_db >= 3.0) {
            notes.push(format!(
                "入力 {:.0} dBFS で 3 dB 以上押さえ込まれる(それより大きい音は大きくならない = 潰れ)",
                p.input_db
            ));
        }
        if let Some(p) = points.iter().max_by(|a, b| a.imd_pct.total_cmp(&b.imd_pct)) {
            if p.imd_pct >= 5.0 {
                notes.push(format!(
                    "2 音の相互変調が最大 {:.1} %(入力 {:.0} dBFS): 和音・ベースの重なりが濁る。和音のパートには掛けすぎない",
                    p.imd_pct, p.input_db
                ));
            }
        }
        let worst = points
            .iter()
            .map(|p| p.aliasing_pct)
            .fold(high_tone_aliasing_pct, f64::max);
        if worst >= 1.0 {
            notes.push(format!(
                "折り返し雑音が最大 {worst:.1} %{}: 音の高さと関係のないデジタルの割れ。distortion なら oversample: true(ほかの歪みは drive を下げる)",
                if worst < ALIASING_BAD_PCT { "(まだ軽い)" } else { "" }
            ));
        }
        if !non_harmonic_by_design.is_empty() {
            notes.push(format!(
                "{} が作る整数倍でない成分・揺れは狙いとみなし、折り返し(aliasing_pct)には数えていない",
                non_harmonic_by_design.join("・")
            ));
        }
        if let Some(v) = sub_thd_pct.filter(|v| *v >= 10.0) {
            notes.push(format!(
                "サブ(50 Hz)が {v:.0} % 歪む: 低域の土台が割れて濁る。distortion の low_cut を 80〜150 にして低域を歪ませない"
            ));
        }
        if let Some(eo) = points
            .iter()
            .rfind(|p| p.thd_pct >= 1.0)
            .and_then(|p| p.even_minus_odd_db)
        {
            notes.push(if eo >= 0.0 {
                "偶数倍音が多い(温かい・太い歪み)".to_owned()
            } else {
                "奇数倍音が多い(硬い・ざらついた歪み)".to_owned()
            });
        }
        if notes.is_empty() {
            notes.push("どの大きさでも歪み・押さえ込みは小さい".to_owned());
        }
    }
    FxProbe {
        chain,
        parallel: !route.is_serial(),
        tone_hz: r1(f0),
        points,
        high_tone_aliasing_pct,
        sub_thd_pct,
        mid_thd_pct,
        non_harmonic_by_design,
        notes,
    }
}

/// 歪みの判定
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// ほとんど歪んでいない
    Clean,
    /// 音楽的な歪み(倍音は多いが、折り返しが少なくピークに余裕がある)
    Musical,
    /// 0 dBFS は超えていないが、折り返し雑音・低域の割れで破綻している
    Harsh,
    /// 0 dBFS を超えた・マスターのクリップ防止を踏む音割れ
    Clipping,
}

/// 「狙った歪みか、事故の音割れか」の結論
#[derive(Clone, Debug, Serialize)]
pub struct Verdict {
    pub status: Status,
    pub clipping_detected: bool,
    /// 判定に使った試験の音の大きさ(トラックの、エフェクトを外したときのピークに近いもの。dBFS)と、そこでの値
    pub at_input_db: f64,
    pub thd_pct: f64,
    pub aliasing_pct: f64,
    /// 1 行の結論
    pub summary: String,
    /// 割れ・破綻の理由と直し方(無ければ空)
    pub problems: Vec<String>,
    /// ジャンルの目安から見た潰れ方(ジャンルが分かるときだけ)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub genre_note: Option<String>,
}

/// 実際の音([`fx_impact`])と試験の音([`fx_probe`])を合わせて、音楽的な歪みと音割れを分ける
pub fn verdict(impact: Option<&FxImpact>, probe: &FxProbe) -> Verdict {
    verdict_for(impact, probe, None)
}

/// エフェクトを通したクレストを、ジャンルの目安と比べた一言
fn genre_note(i: &FxImpact, g: &GenreProfile) -> String {
    let crest = i.with_fx.crest_factor_db;
    let (lo, hi) = g.crest_db;
    if crest < lo {
        format!(
            "クレスト {crest:.1} dB は{}の目安({lo:.0}〜{hi:.0})より小さい: 歪み・コンプ・リミッタを弱める",
            g.label
        )
    } else if g.heavy {
        format!(
            "クレスト {crest:.1} dB は{}の目安({lo:.0}〜{hi:.0})の中: 潰れは音の一部で、直さなくてよい。張り付きと 3〜5 kHz の刺さりだけ気をつける",
            g.label
        )
    } else {
        format!(
            "クレスト {crest:.1} dB は{}の目安({lo:.0} 以上)を満たす",
            g.label
        )
    }
}

/// [`verdict`] を、ジャンルの目安([`crate::genre`])に合わせて行う。歪みが音の一部のジャンルでは、重ねた音の
/// 濁り(相互変調)を責めすぎない。音割れ・折り返し・サブの割れの基準はどのジャンルでも同じ
pub fn verdict_for(
    impact: Option<&FxImpact>,
    probe: &FxProbe,
    genre: Option<&GenreProfile>,
) -> Verdict {
    let imd_bad = if genre.is_some_and(|g| g.heavy) {
        HEAVY_IMD_BAD_PCT
    } else {
        LOW_IMD_BAD_PCT
    };
    // トラックの実際の大きさに近い点で見る(分からなければ −12 dBFS)
    let input = impact.map_or(-12.0, |i| i.without_fx.peak_db);
    let at = probe
        .points
        .iter()
        .min_by(|a, b| {
            (a.input_db - input)
                .abs()
                .total_cmp(&(b.input_db - input).abs())
        })
        .cloned();
    let (at_input_db, thd_pct, tone_aliasing, imd_pct) = at.map_or((input, 0.0, 0.0, 0.0), |p| {
        (p.input_db, p.thd_pct, p.aliasing_pct, p.imd_pct)
    });
    let aliasing_pct = tone_aliasing.max(probe.high_tone_aliasing_pct);
    // 実際の大きさで低い音そのものが歪んでいるか(静かなパートを、大きなサブの試験音だけで責めない)
    let low_distorts = thd_pct >= 10.0;
    let thd_pct = thd_pct.max(probe.mid_thd_pct.unwrap_or(0.0));
    let mut problems = Vec::new();
    let mut clipping = false;
    if let Some(i) = impact {
        if i.clipping_detected {
            clipping = true;
            problems.push(format!(
                "0 dBFS を超えている(ピーク {:+.1} dBFS、張り付き {} サンプル・最大 {} 連続): 出力(level_db)か音源の gain_db を下げる",
                i.peak_db, i.clip.clipped_samples, i.clip.max_consecutive_clips
            ));
        } else if i.clip.over_soft_clip_db > 0.0 {
            clipping = true;
            problems.push(format!(
                "この 1 本だけでマスターのクリップ防止を {:.1} dB 踏む: 二重に潰れるので {:.0} dB 以上下げる",
                i.clip.over_soft_clip_db,
                (i.clip.over_soft_clip_db + 2.0).ceil()
            ));
        }
    }
    let mut harsh = false;
    if aliasing_pct >= ALIASING_BAD_PCT {
        harsh = true;
        problems.push(format!(
            "折り返し雑音が {aliasing_pct:.1} %: distortion なら oversample: true、ほかは drive を下げる"
        ));
    }
    if let Some(sub) = probe.sub_thd_pct {
        // 音程を動かすエフェクトがあると、相互変調の数字には狙いの成分も入る
        let muddy = imd_pct >= imd_bad && probe.non_harmonic_by_design.is_empty();
        if low_distorts && (sub >= SUB_THD_BAD_PCT || muddy) {
            harsh = true;
            problems.push(format!(
                "低域が割れて濁る(サブの歪み率 {sub:.0} %、相互変調 {imd_pct:.0} %): distortion の low_cut を 80〜150 に(auto_gain: true も)"
            ));
        }
    }
    let status = if clipping {
        Status::Clipping
    } else if harsh {
        Status::Harsh
    } else if thd_pct >= 3.0 {
        Status::Musical
    } else {
        Status::Clean
    };
    let summary = match status {
        Status::Clipping => "事故の音割れ: まず音量を下げる(歪みの深さは変えなくてよい)".to_owned(),
        Status::Harsh => {
            "音量は割れていないが、歪みが破綻している(狙った荒さならそのままでもよい)".to_owned()
        }
        Status::Musical => format!(
            "音楽的な歪み(倍音 {thd_pct:.0} %・折り返し {aliasing_pct:.1} %・割れなし): このままでよい"
        ),
        Status::Clean => "歪み・音割れはほとんど無い".to_owned(),
    };
    let summary = if impact.is_some() {
        summary
    } else {
        format!("{summary}(実際の音は測れていないので、試験の音だけでの判定。ピークは analyze_audio で確かめる)")
    };
    Verdict {
        status,
        clipping_detected: clipping,
        at_input_db,
        thd_pct,
        aliasing_pct,
        summary,
        problems,
        genre_note: impact.zip(genre).map(|(i, g)| genre_note(i, g)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use glaux_core::{Effect, FxId, FxLink, FxNode, ParamValue, Track, TrackId, TrackKind};

    fn track() -> Track {
        Track::new(TrackId::new(), "t", TrackKind::Midi)
    }

    /// 歪みのエフェクト(tone は開けて、倍音・折り返しをそのまま見る)
    fn dist(params: &[(&str, ParamValue)]) -> Effect {
        let mut e = Effect::builtin(FxId::new(), "distortion");
        e.params.insert("tone".into(), ParamValue::Float(12_000.0));
        for (k, v) in params {
            e.params.insert((*k).into(), v.clone());
        }
        e
    }

    fn probe(fx: Vec<Effect>) -> FxProbe {
        let mut t = track();
        t.effects = fx;
        fx_probe(&t)
    }

    /// 折り返し雑音は、整数倍音(THD)と分けて測れる。2 倍の速さで歪ませると折り返しだけが減り、倍音は残る
    #[test]
    fn aliasing_is_separated_from_musical_harmonics() {
        for mode in ["tanh", "asymmetric", "fold", "hard"] {
            let with = |os: bool| {
                probe(vec![dist(&[
                    ("drive_db", ParamValue::Float(24.0)),
                    ("mode", ParamValue::Enum(mode.into())),
                    ("oversample", ParamValue::Bool(os)),
                ])])
            };
            let (off, on) = (with(false), with(true));
            println!(
                "{mode}: 折り返し(高い音) {:.2} % → {:.2} %、倍音 {:.1} % → {:.1} %",
                off.high_tone_aliasing_pct,
                on.high_tone_aliasing_pct,
                off.points[4].thd_pct,
                on.points[4].thd_pct
            );
            assert!(
                on.high_tone_aliasing_pct < off.high_tone_aliasing_pct * 0.5,
                "{mode}: {} → {}",
                off.high_tone_aliasing_pct,
                on.high_tone_aliasing_pct
            );
            assert!(on.points[4].thd_pct > 10.0, "{mode}: {on:?}");
        }
        // 歪ませなければ折り返しも無い
        let clean = probe(vec![]);
        assert!(clean.high_tone_aliasing_pct < 0.05, "{clean:?}");
        assert!(clean.points.iter().all(|p| p.aliasing_pct < 0.05));
    }

    /// つながり(fx_links)のとおりに通す: 低域のきれいな枝と、中高域を歪ませる枝を並べると、サブが歪まない
    #[test]
    fn probe_follows_the_parallel_wiring() {
        let lo = Effect::builtin(FxId::new(), "eq");
        let mut hi = Effect::builtin(FxId::new(), "eq");
        hi.params.insert("hp_freq".into(), ParamValue::Float(400.0));
        let d = dist(&[
            ("drive_db", ParamValue::Float(24.0)),
            ("mode", ParamValue::Enum("hard".into())),
            ("oversample", ParamValue::Bool(true)),
        ]);
        let link = |from: FxNode, to: FxNode| FxLink {
            from,
            to,
            gain_db: 0.0,
        };
        let node = |e: &Effect| FxNode::Fx(e.id.clone());
        let mut t = track();
        t.clips.push(bass_note());
        t.effects = vec![d.clone()];
        let whole = fx_probe(&t);
        t.effects = vec![lo.clone(), hi.clone(), d.clone()];
        let serial = fx_probe(&t);
        assert!(!serial.parallel);
        // 55 Hz がどれだけ残るか(直列ではハイパスで消える)
        let sub_left = |t: &Track| {
            let y = Route::new(t, &[]).0.run(&probe_sine(55.0, 0.25));
            tone(&y[SETTLE..], 55.0) / 0.25
        };
        let serial_left = sub_left(&t);
        t.fx_links = Some(vec![
            link(FxNode::Input, node(&lo)),
            link(node(&lo), FxNode::Output),
            link(FxNode::Input, node(&hi)),
            link(node(&hi), node(&d)),
            link(node(&d), FxNode::Output),
        ]);
        let split = fx_probe(&t);
        println!(
            "サブの歪み率: 歪みだけ {:?} %、並列 {:?} %",
            whole.sub_thd_pct, split.sub_thd_pct
        );
        assert!(split.parallel);
        assert_eq!(split.chain.len(), 3);
        assert!(whole.sub_thd_pct.unwrap() > 25.0, "{whole:?}");
        assert!(split.sub_thd_pct.unwrap() < 5.0, "{split:?}");
        let split_left = sub_left(&t);
        assert!(
            serial_left < 0.2 && (split_left - 1.0).abs() < 0.2,
            "直列 {serial_left}、並列 {split_left}"
        );
    }

    /// 枝の線の音量も効き、遅れるエフェクト(2 倍の速さの歪みなど)のある枝とも時刻がそろう
    #[test]
    fn parallel_branches_add_up_in_time() {
        // 歪みを浅くした枝と素通しの枝を足す: 遅れがそろっていれば高い音も打ち消し合わずに 2 倍(+6 dB)近い
        let mut d = Effect::builtin(FxId::new(), "limiter");
        d.params.insert("input_db".into(), ParamValue::Float(0.0));
        let id = d.id.clone();
        let mut t = track();
        t.effects = vec![d];
        t.fx_links = Some(vec![
            FxLink {
                from: FxNode::Input,
                to: FxNode::Fx(id.clone()),
                gain_db: 0.0,
            },
            FxLink {
                from: FxNode::Fx(id),
                to: FxNode::Output,
                gain_db: 0.0,
            },
            FxLink {
                from: FxNode::Input,
                to: FxNode::Output,
                gain_db: 0.0,
            },
        ]);
        let (route, _) = Route::new(&t, &[]);
        let latency: u32 = route
            .nodes
            .iter()
            .filter_map(|(p, _)| p.as_ref().map(|p| p.latency()))
            .sum();
        assert!(latency > 0, "遅れのあるエフェクトで確かめる");
        let y = route.run(&probe_sine(997.0, 0.1));
        let a = tone(&y[SETTLE..], 997.0);
        assert!((a - 0.2).abs() < 0.01, "{a}");
    }

    /// A1(55 Hz)の音符 1 つのクリップ
    fn bass_note() -> glaux_core::Clip {
        use glaux_core::{Clip, ClipContent, ClipId, Note};
        let mut clip = Clip::new_midi(ClipId::new(), "c", Tick(0), Tick(1920));
        if let ClipContent::Midi { notes, .. } = &mut clip.content {
            notes.push(Note {
                id: glaux_core::NoteId::new(),
                pos: Tick(0),
                dur: Tick(1440),
                pitch: 33,
                vel: 110,
                articulation: Default::default(),
                pitch_curve: vec![],
                glide_ms: None,
                vibrato: None,
                volume_curve: vec![],
                brightness_curve: vec![],
                condition: None,
                locked: false,
            });
        }
        clip
    }

    fn impact(fx: Vec<Effect>) -> (FxImpact, Verdict) {
        let mut t = track();
        t.device = Some(glaux_core::Device::builtin("subtractive"));
        t.effects = fx;
        t.clips.push(bass_note());
        let id = t.id.clone();
        let mut p = Project::new("t");
        p.tracks.push(t.clone());
        let i = fx_impact(&p, &id, None, &crate::data::SampleBank::default()).unwrap();
        let v = verdict(Some(&i), &fx_probe(&t));
        (i, v)
    }

    /// 深く歪ませても音量が収まっていれば「音楽的」、同じ歪みでも 0 dBFS を超えれば「音割れ」
    #[test]
    fn verdict_separates_musical_distortion_from_clipping() {
        let with = |level: f64, low_cut: f64, auto_gain: bool| {
            impact(vec![dist(&[
                ("drive_db", ParamValue::Float(24.0)),
                ("oversample", ParamValue::Bool(true)),
                ("auto_gain", ParamValue::Bool(auto_gain)),
                ("low_cut", ParamValue::Float(low_cut)),
                ("level_db", ParamValue::Float(level)),
            ])])
        };
        let (i, v) = with(-3.0, 120.0, true);
        println!("音楽的: {v:?}\n{i:?}");
        assert_eq!(v.status, Status::Musical, "{v:?}\n{i:?}");
        assert!(!v.clipping_detected && v.problems.is_empty());
        assert_eq!(i.clip.clipped_samples, 0);
        // 出力を上げると、歪みの深さは同じままクリップになる
        let (i, v) = with(12.0, 120.0, false);
        println!("音割れ: {v:?}\n{i:?}");
        assert_eq!(v.status, Status::Clipping, "{v:?}\n{i:?}");
        assert!(i.clipping_detected && i.clip.max_consecutive_clips >= HARD_CLIP_RUN);
        assert!(i.peak_db > 0.0 && i.clip.over_soft_clip_db > 0.0);
        // 音量は収まっていても、低域ごと歪ませるとサブが割れる
        let (_, v) = with(-3.0, 0.0, true);
        println!("低域ごと: {v:?}");
        assert_eq!(v.status, Status::Harsh, "{v:?}");
        assert!(!v.clipping_detected);
    }

    /// ジャンルの目安: 歪みが音の一部のジャンルでは重ねた音の濁りだけなら責めず、クレストの読みを添える。
    /// 折り返し・サブの割れはどのジャンルでも指摘し、ジャンル無しは従来と同じ
    #[test]
    fn genre_changes_what_counts_as_a_problem() {
        let genre = |g: &str| crate::genre::profile(g);
        // 濁り(相互変調)だけが目安を超えたベース
        let mut p = probe(vec![dist(&[("drive_db", ParamValue::Float(24.0))])]);
        p.sub_thd_pct = Some(5.0);
        p.high_tone_aliasing_pct = 0.0;
        for x in &mut p.points {
            (x.thd_pct, x.imd_pct, x.aliasing_pct) = (40.0, 45.0, 0.0);
        }
        assert_eq!(verdict(None, &p).status, Status::Harsh);
        assert_eq!(verdict_for(None, &p, genre("jazz")).status, Status::Harsh);
        let v = verdict_for(None, &p, genre("dubstep"));
        assert_eq!(v.status, Status::Musical, "{v:?}");
        assert!(v.genre_note.is_none(), "実際の音が無ければ読みも無い");
        // サブの割れはダブステップでも割れ
        p.sub_thd_pct = Some(60.0);
        assert_eq!(
            verdict_for(None, &p, genre("dubstep")).status,
            Status::Harsh
        );
        // クレストの読みは、同じ音でもジャンルで変わる
        let (mut i, plain) = impact(vec![dist(&[])]);
        assert!(plain.genre_note.is_none());
        i.with_fx.crest_factor_db = 5.0;
        let note = |g: &str| verdict_for(Some(&i), &p, genre(g)).genre_note.unwrap();
        assert!(
            note("metal").contains("直さなくてよい"),
            "{}",
            note("metal")
        );
        assert!(
            note("classical").contains("弱める"),
            "{}",
            note("classical")
        );
    }

    /// 張り付きの長さは左右別々に数え、0.9 を超えた量も出す
    #[test]
    fn clip_stats_count_runs_per_channel() {
        // 左だけ 4 サンプル続けて張り付く
        let mut x = vec![0.1f32; 40];
        for i in 5..9 {
            x[i * 2] = -1.2;
        }
        x[31] = 0.95;
        let c = clip_stats(&x);
        assert_eq!((c.clipped_samples, c.max_consecutive_clips), (4, 4));
        assert!((c.clipped_ratio - 0.1).abs() < 1e-6);
        assert!((c.master_soft_clip_ratio - 0.125).abs() < 1e-6);
        assert!((c.over_soft_clip_db - 2.5).abs() < 0.05, "{c:?}");
        let quiet = clip_stats(&[0.5; 16]);
        assert_eq!((quiet.clipped_samples, quiet.over_soft_clip_db), (0, 0.0));
    }

    /// 整数倍でない成分を狙うエフェクトは割れと数えず、一緒に挿した歪みの折り返しは見逃さない
    #[test]
    fn intentional_inharmonicity_is_not_called_a_problem() {
        let ring = || {
            let mut e = Effect::builtin(FxId::new(), "ring_mod");
            e.params.insert("mix".into(), ParamValue::Float(1.0));
            e
        };
        let mut shift = Effect::builtin(FxId::new(), "freq_shift");
        shift
            .params
            .insert("shift_hz".into(), ParamValue::Float(90.0));
        let p = probe(vec![shift]);
        assert_eq!(p.non_harmonic_by_design, vec!["freq_shift"]);
        assert!(verdict(None, &p).problems.is_empty());
        let p = probe(vec![ring()]);
        assert_eq!(p.non_harmonic_by_design, vec!["ring_mod"]);
        assert!(p.high_tone_aliasing_pct < 0.05, "{p:?}");
        assert!(verdict(None, &p).problems.is_empty());
        let fold = |os: bool| {
            let d = dist(&[
                ("drive_db", ParamValue::Float(24.0)),
                ("mode", ParamValue::Enum("fold".into())),
                ("oversample", ParamValue::Bool(os)),
            ]);
            verdict(None, &probe(vec![ring(), d]))
        };
        let (off, on) = (fold(false), fold(true));
        assert_eq!(off.status, Status::Harsh, "{off:?}");
        assert!(off.problems.iter().any(|s| s.contains("折り返し")));
        assert!(on.problems.is_empty(), "{on:?}");
    }

    /// 歪みのエフェクトを通すと、大きい音ほど歪み率と押さえ込みが増え、相互変調も出る
    #[test]
    fn probe_sees_distortion_grow_with_level() {
        let mut t =
            glaux_core::Track::new(glaux_core::TrackId::new(), "t", glaux_core::TrackKind::Midi);
        let mut e = glaux_core::Effect::builtin(glaux_core::FxId::new(), "distortion");
        e.params
            .insert("drive".into(), glaux_core::ParamValue::Float(0.8));
        t.effects.push(e);
        let p = fx_probe(&t);
        assert_eq!(p.chain, vec!["distortion"]);
        let lo = &p.points[0];
        let hi = p.points.last().unwrap();
        assert!(hi.thd_pct > lo.thd_pct + 1.0, "{p:?}");
        assert!(hi.imd_pct > 1.0, "{p:?}");
        // 何も無ければ素通り
        let q = fx_probe(&glaux_core::Track::new(
            glaux_core::TrackId::new(),
            "u",
            glaux_core::TrackKind::Midi,
        ));
        assert!(
            q.points
                .iter()
                .all(|x| x.thd_pct < 0.1 && x.compression_db.abs() < 0.1),
            "{q:?}"
        );
    }
}
