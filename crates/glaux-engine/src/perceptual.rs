//! 音の感覚の 16 の軸と、1 音からの実測。
//!
//! 内蔵の音源・エフェクトでも、外部のプラグイン(CLAP / VST3)でも、「どれだけ聞こえ方が変わったか」を同じものさしで
//! 測るための共通の定義。つまみの数字(0.25 動かした)ではなく、鳴らした音の変化(0.6 オクターブ明るくなった)で
//! そろえる。つまみの探し方・動かす量の決め方は [`crate::shaping`]。
//!
//! **単位**: どの軸も、値の差 1.0 が「はっきり大きく変わった」になるようにそろえてある([`AxisInfo::scale`])。
//! `brightness` の +1.0 は約 2 オクターブ、`body` の +1.0 は低域 12 dB。+0.3 なら、どの軸でも「聴いて分かるひと目盛り」。
//! 値そのもの(0 の位置)に意味は無く、比べるのは差だけ。どの軸も音量には左右されない。

use crate::timbre::{self, PitchFrame};
use rustfft::{num_complex::Complex, Fft, FftPlanner};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// 軸の数
pub const N_AXES: usize = 16;

/// 軸のまとまり
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AxisGroup {
    /// 帯域
    Tone,
    /// 質感
    Texture,
    /// 時間
    Envelope,
    /// 動き・空間
    SpaceMotion,
}

/// 感覚の軸
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Axis {
    Brightness,
    Body,
    Presence,
    Air,
    Grit,
    Resonance,
    Metallic,
    Noise,
    Attack,
    Punch,
    Decay,
    Release,
    Detune,
    Motion,
    Width,
    Space,
}

/// 軸の説明
#[derive(Clone, Copy, Debug, Serialize)]
pub struct AxisInfo {
    #[serde(skip)]
    pub axis: Axis,
    /// 道具の引数・返り値で使う名前
    pub key: &'static str,
    /// 日本語の名前(set_character のマクロの名前にもなる)
    pub name: &'static str,
    pub en: &'static str,
    pub group: AxisGroup,
    /// 上げると・下げるとどう聞こえるか
    pub description: &'static str,
    /// 値の差 1.0 の目安
    pub scale: &'static str,
}

/// 16 の軸の定義(並びは [`Axis`] と同じ)
pub const AXES: [AxisInfo; N_AXES] = [
    AxisInfo {
        axis: Axis::Brightness,
        key: "brightness",
        name: "明るさ",
        en: "Brightness",
        group: AxisGroup::Tone,
        description: "上げると明るく抜ける、下げるとこもって暗い",
        scale: "スペクトル重心 2 オクターブ",
    },
    AxisInfo {
        axis: Axis::Body,
        key: "body",
        name: "太さ",
        en: "Body",
        group: AxisGroup::Tone,
        description: "上げると低域と厚みが増す、下げると細く軽い",
        scale: "250 Hz より下の割合 12 dB",
    },
    AxisInfo {
        axis: Axis::Presence,
        key: "presence",
        name: "存在感",
        en: "Presence",
        group: AxisGroup::Tone,
        description: "上げると 1〜5 kHz が前に出て聞き取りやすい、下げると奥へ引っ込む",
        scale: "1〜5 kHz の割合 12 dB",
    },
    AxisInfo {
        axis: Axis::Air,
        key: "air",
        name: "空気感",
        en: "Air",
        group: AxisGroup::Tone,
        description: "上げると 6 kHz より上のきらめき・息づかいが増える、下げると落ち着いて丸い",
        scale: "6 kHz より上の割合 18 dB",
    },
    AxisInfo {
        axis: Axis::Grit,
        key: "grit",
        name: "歪み",
        en: "Grit",
        group: AxisGroup::Texture,
        description: "上げると倍音が増えてざらつく・攻撃的、下げるとクリーン",
        scale: "倍音の密度と高い倍音の量(きれいな音 → はっきり歪んだ音)",
    },
    AxisInfo {
        axis: Axis::Resonance,
        key: "resonance",
        name: "クセ",
        en: "Resonance",
        group: AxisGroup::Texture,
        description: "上げると鼻にかかった共鳴・うなるような山が立つ、下げると平らで素直",
        scale: "周りより飛び出た山の高さ 12 dB",
    },
    AxisInfo {
        axis: Axis::Metallic,
        key: "metallic",
        name: "金属感",
        en: "Metallic",
        group: AxisGroup::Texture,
        description: "上げると鐘・金属のような濁った響き、下げると澄んだ倍音",
        scale: "整数倍から外れた成分の割合 60%",
    },
    AxisInfo {
        axis: Axis::Noise,
        key: "noise",
        name: "ノイズ感",
        en: "Noise",
        group: AxisGroup::Texture,
        description: "上げると息・砂のようなノイズが混ざる、下げると純粋な音程",
        scale: "倍音に対するノイズの割合 およそ 25 dB",
    },
    AxisInfo {
        axis: Axis::Attack,
        key: "attack",
        name: "アタック",
        en: "Attack",
        group: AxisGroup::Envelope,
        description: "上げると立ち上がりが速く鋭い、下げるとふわっと柔らかい",
        scale: "立ち上がりの時間(10 → 90%)が 1/8",
    },
    AxisInfo {
        axis: Axis::Punch,
        key: "punch",
        name: "パンチ",
        en: "Punch",
        group: AxisGroup::Envelope,
        description: "上げると頭の一撃が強く弾む、下げると平らで詰まった音",
        scale: "ピークと平均の差・頭の飛び出し 12 dB",
    },
    AxisInfo {
        axis: Axis::Decay,
        key: "decay",
        name: "伸び",
        en: "Decay",
        group: AxisGroup::Envelope,
        description: "上げると押している間よく伸びる、下げるとすぐ減衰して短く切れる",
        scale: "鳴っている長さ 4 倍",
    },
    AxisInfo {
        axis: Axis::Release,
        key: "release",
        name: "余韻",
        en: "Release",
        group: AxisGroup::Envelope,
        description: "上げると指を離した後も長く残る、下げるとすぐ止まる",
        scale: "離した後に消えるまでの時間 8 倍",
    },
    AxisInfo {
        axis: Axis::Detune,
        key: "detune",
        name: "厚み",
        en: "Detune",
        group: AxisGroup::SpaceMotion,
        description: "上げるとユニゾンのように重なって分厚い、下げると 1 本の細い音",
        scale: "倍音 1 本ごとの音程の広がり およそ 3 倍",
    },
    AxisInfo {
        axis: Axis::Motion,
        key: "motion",
        name: "動き",
        en: "Motion",
        group: AxisGroup::SpaceMotion,
        description: "上げると揺らぎ・うねりが増える、下げると止まった音",
        scale: "明るさ・音量・音程の揺れ およそ 4 倍",
    },
    AxisInfo {
        axis: Axis::Width,
        key: "width",
        name: "広がり",
        en: "Width",
        group: AxisGroup::SpaceMotion,
        description: "上げると左右に広がる、下げると中央に集まる",
        scale: "モノラル → 左右が無関係なほど広い",
    },
    AxisInfo {
        axis: Axis::Space,
        key: "space",
        name: "空間",
        en: "Space",
        group: AxisGroup::SpaceMotion,
        description: "上げると響きが増えて遠く、下げると近く乾いた音",
        scale: "響きなし → 深いホール(離した後の響きが -6 dB)",
    },
];

impl Axis {
    pub const ALL: [Axis; N_AXES] = {
        let mut out = [Axis::Brightness; N_AXES];
        let mut i = 0;
        while i < N_AXES {
            out[i] = AXES[i].axis;
            i += 1;
        }
        out
    };

    pub fn index(self) -> usize {
        self as usize
    }

    pub fn info(self) -> &'static AxisInfo {
        &AXES[self as usize]
    }

    pub fn key(self) -> &'static str {
        self.info().key
    }

    /// 名前から(英語のキー・日本語の名前)
    pub fn parse(s: &str) -> Option<Axis> {
        let s = s.trim().to_lowercase();
        AXES.iter()
            .find(|a| a.key == s || a.name == s)
            .map(|a| a.axis)
    }

    /// 使えるキーの一覧(エラーの文に)
    pub fn keys() -> String {
        AXES.map(|a| a.key).join(" / ")
    }
}

/// 1 音の実測値。軸ごとの値(単位は [`AXES`] の `scale`)と、音量
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct PerceptualVector {
    values: [f32; N_AXES],
    /// 押している間の音量(dBFS の RMS)。軸ではなく、音量の変化を知らせるための値
    pub level_db: f32,
    /// 倍音を数える基準にした高さ(Hz)
    pub f0_hz: f32,
}

/// これより小さい音は無音とみなす(dBFS)
const SILENT_DB: f32 = -90.0;

impl PerceptualVector {
    pub fn get(&self, axis: Axis) -> f32 {
        self.values[axis.index()]
    }

    pub fn values(&self) -> &[f32; N_AXES] {
        &self.values
    }

    /// `self - before`
    pub fn change_from(&self, before: &PerceptualVector) -> [f32; N_AXES] {
        std::array::from_fn(|i| self.values[i] - before.values[i])
    }

    /// 同じ音を何回か鳴らして測った値の平均(高さは 1 つ目のもの)。鳴らなかった回は数えない
    pub(crate) fn mean(all: &[PerceptualVector]) -> PerceptualVector {
        let heard: Vec<&PerceptualVector> = all.iter().filter(|v| !v.is_silent()).collect();
        let Some(first) = heard.first() else {
            return Self::silent();
        };
        let of = |f: &dyn Fn(&PerceptualVector) -> f32| {
            heard.iter().map(|v| f(v)).sum::<f32>() / heard.len() as f32
        };
        PerceptualVector {
            values: std::array::from_fn(|i| of(&|v| v.values[i])),
            level_db: of(&|v| v.level_db),
            f0_hz: first.f0_hz,
        }
    }

    /// 無音の値
    pub(crate) fn silent() -> Self {
        PerceptualVector {
            values: [0.0; N_AXES],
            level_db: -120.0,
            f0_hz: 0.0,
        }
    }

    pub fn is_silent(&self) -> bool {
        self.level_db <= SILENT_DB
    }
}

/// 帯域の分析の窓(約 93 ms)と、音程・倍音の並びを見る細かい窓(約 0.37 秒)
const N_FAST: usize = 4096;
const N_FINE: usize = 16384;
/// 包絡の刻み(秒)
const ENV_STEP: f32 = 0.001;

/// 短い時間ごとのスペクトルと、その合計
struct Spectrogram {
    /// 時間ごとの振幅(左右のパワーの和の平方根)
    frames: Vec<Vec<f32>>,
    /// パワーの合計: 全体と、左右の差
    total: Vec<f32>,
    side: Vec<f32>,
    bin_hz: f32,
}

/// 長さごとの FFT とハン窓
type FftKit = (usize, Arc<dyn Fft<f32>>, Arc<Vec<f32>>);

thread_local! {
    static FFTS: std::cell::RefCell<Vec<FftKit>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// 長さ `n` の FFT とハン窓(スレッドごとに使い回す)
fn fft_of(n: usize) -> (Arc<dyn Fft<f32>>, Arc<Vec<f32>>) {
    FFTS.with(|c| {
        let mut c = c.borrow_mut();
        if let Some((_, f, w)) = c.iter().find(|(k, _, _)| *k == n) {
            return (f.clone(), w.clone());
        }
        let f = FftPlanner::new().plan_fft_forward(n);
        let w = Arc::new(
            (0..n)
                .map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / n as f32).cos())
                .collect::<Vec<f32>>(),
        );
        c.push((n, f.clone(), w.clone()));
        (f, w)
    })
}

/// 左右の音の `[from, to)` を窓 `n`・刻み `hop` で分析する(少なくとも 1 枚)。最後の 1 枚は終わりにそろえ、`n` より短い音は
/// 窓を縮める(窓の途中で音を切ると、切り口がノイズに見える)
fn spectrogram(
    (l, r): (&[f32], &[f32]),
    sr: f32,
    n: usize,
    hop: usize,
    (from, to): (usize, usize),
) -> Spectrogram {
    let (fft, win) = fft_of(n);
    let bins = n / 2 + 1;
    let mut s = Spectrogram {
        frames: vec![],
        total: vec![0.0; bins],
        side: vec![0.0; bins],
        bin_hz: sr / n as f32,
    };
    // 左を実部・右を虚部に入れて、1 回の FFT で両方を求める
    let mut buf = vec![Complex::new(0.0f32, 0.0); n];
    let to = to.min(l.len());
    let len = n.min(to.saturating_sub(from)).max(1);
    let last = to.saturating_sub(len).max(from);
    let mut at = from;
    loop {
        for (i, b) in buf.iter_mut().enumerate() {
            let k = at + i;
            *b = if i < len && k < to {
                let w = win[i * n / len];
                Complex::new(l[k] * w, r[k] * w)
            } else {
                Complex::new(0.0, 0.0)
            };
        }
        fft.process(&mut buf);
        let mut frame = Vec::with_capacity(bins);
        for k in 0..bins {
            let (x, y) = (buf[k], buf[(n - k) % n].conj());
            let left = (x + y) * 0.5;
            let right = (x - y) * Complex::new(0.0, -0.5);
            let p = left.norm_sqr() + right.norm_sqr();
            s.total[k] += p;
            s.side[k] += (left - right).norm_sqr() * 0.5;
            frame.push(p.sqrt());
        }
        s.frames.push(frame);
        if at >= last {
            break;
        }
        at = (at + hop).min(last);
    }
    s
}

impl Spectrogram {
    /// `[lo, hi)` Hz のパワー
    fn power(&self, lo: f32, hi: f32) -> f32 {
        let at = |hz: f32| ((hz / self.bin_hz).ceil() as usize).min(self.total.len());
        self.total[at(lo)..at(hi)].iter().sum()
    }
}

fn db10(p: f32) -> f32 {
    10.0 * p.max(1e-20).log10()
}

fn db20(a: f32) -> f32 {
    20.0 * a.max(1e-10).log10()
}

fn mean(x: impl Iterator<Item = f32>) -> f32 {
    let (mut sum, mut n) = (0.0, 0);
    for v in x {
        sum += v;
        n += 1;
    }
    sum / n.max(1) as f32
}

/// 左右の `[from, to)` の RMS
fn rms(l: &[f32], r: &[f32], from: usize, to: usize) -> f32 {
    let (from, to) = (from.min(l.len()), to.min(l.len()));
    if from >= to {
        return 0.0;
    }
    let e: f32 = l[from..to].iter().chain(&r[from..to]).map(|v| v * v).sum();
    (e / (2 * (to - from)) as f32).sqrt()
}

/// 直線の傾きを除いた後の、ばらつき(標準偏差)
fn wobble(y: &[f32]) -> f32 {
    if y.len() < 4 {
        return 0.0;
    }
    let (mx, my) = ((y.len() as f32 - 1.0) / 2.0, mean(y.iter().copied()));
    let x = |i: usize| i as f32 - mx;
    let sxy: f32 = y.iter().enumerate().map(|(i, v)| x(i) * (v - my)).sum();
    let sxx: f32 = (0..y.len()).map(|i| x(i).powi(2)).sum();
    let slope = sxy / sxx.max(1e-9);
    mean(
        y.iter()
            .enumerate()
            .map(|(i, v)| (v - my - slope * x(i)).powi(2)),
    )
    .sqrt()
}

/// 測る音と、その区切り
struct Sound<'a> {
    l: &'a [f32],
    r: &'a [f32],
    sr: f32,
    /// 鳴り始めと、鍵盤を離した所(サンプル)
    onset: usize,
    end: usize,
    /// 音の高さ(分からなければ、いちばん強い低い成分)
    f0: f32,
    pitch: Option<timbre::Pitch>,
}

impl Sound<'_> {
    fn samples(&self, secs: f32) -> usize {
        (secs * self.sr) as usize
    }
}

/// 1 音(左右)を測る。`hold_secs` は鍵盤を押していた秒数(音の頭から)。
/// 同じ音なら必ず同じ値になる。無音なら [`PerceptualVector::is_silent`]
pub fn measure_perceptual(l: &[f32], r: &[f32], sr: f32, hold_secs: f32) -> PerceptualVector {
    measure_against(l, r, sr, hold_secs, None)
}

/// [`measure_perceptual`] で、倍音を数える高さ `f0`(Hz)を決めて測る。つまみを動かした音を元の音と比べるときに、
/// 元の音の高さを渡す(濁った音で高さを読み違えて、整数倍かどうかの基準が動くのを防ぐ)
pub(crate) fn measure_against(
    l: &[f32],
    r: &[f32],
    sr: f32,
    hold_secs: f32,
    f0: Option<f32>,
) -> PerceptualVector {
    let n = l.len().min(r.len());
    let (l, r) = (&l[..n], &r[..n]);
    let peak = l.iter().chain(r).fold(0.0f32, |m, v| m.max(v.abs()));
    let mut out = PerceptualVector::silent();
    if n < 64 || peak < 1e-5 {
        return out;
    }
    let loud = |i: usize| l[i].abs().max(r[i].abs()) > peak * 0.01;
    // 遅れて鳴り出す音でも、少しは押している間があるものとして測る
    let onset = (0..n).find(|i| loud(*i)).unwrap_or(0).min(n - 32);
    let hold = (hold_secs.max(0.0) * sr) as usize;
    let end = hold.max(onset + (0.05 * sr) as usize).min(n);

    let mono: Vec<f32> = l.iter().zip(r).map(|(a, b)| (a + b) * 0.5).collect();
    let pitch = pitch_of(&mono, sr, onset, end);
    let note_hz = |m: u8| 440.0 * 2f32.powf((f32::from(m) - 69.0) / 12.0);
    let fine_from = (onset + (0.05 * sr) as usize).min(end - 1);
    let fine = spectrogram((l, r), sr, N_FINE, N_FINE / 2, (fine_from, end));
    let f0 = f0
        .or_else(|| {
            let p = pitch.as_ref()?.f0_hz;
            Some(lowest_strong_partial(&fine, p).unwrap_or(p))
        })
        .or_else(|| timbre::dominant_pitch(&mono, sr).map(note_hz))
        .unwrap_or(200.0);
    let s = Sound {
        l,
        r,
        sr,
        onset,
        end,
        f0,
        pitch,
    };
    out.level_db = db20(rms(l, r, onset, end));
    out.f0_hz = f0;

    // 帯域は、離した直後(余韻の頭)まで
    let tone_end = (end + s.samples(0.2)).min(n);
    let fast = spectrogram((l, r), sr, N_FAST, N_FAST / 4, (onset, tone_end));
    let mut set = |a: Axis, x: f32| {
        out.values[a.index()] = if x.is_finite() { x } else { 0.0 };
    };
    tone_axes(&fast, f0, &mut set);
    texture_axes(&s, &fast, &fine, &mut set);
    let times = envelope_axes(&s, &mut set);
    motion_axes(&s, &fast, &fine, &times, &mut set);
    space_axis(&s, &times, &mut set);
    out
}

/// 押している間の音程(長い音でも 0.7 秒ぶんだけ見る)
fn pitch_of(mono: &[f32], sr: f32, onset: usize, end: usize) -> Option<timbre::Pitch> {
    let from = (onset + (0.08 * sr) as usize).min(end);
    let to = (from + (0.7 * sr) as usize).min(end);
    // 短い音は頭から
    let x = if to - from > (0.15 * sr) as usize {
        &mono[from..to]
    } else {
        &mono[onset..end]
    };
    let track: Vec<PitchFrame> = timbre::pitch_track(x, sr);
    timbre::pitch_summary(x, sr, &track)
}

/// 帯域: 明るさ・太さ・存在感・空気感
fn tone_axes(s: &Spectrogram, f0: f32, set: &mut impl FnMut(Axis, f32)) {
    // 重心は振幅で(パワーで重み付けすると、基音だけでほぼ決まり、フィルタを開いても動かない)
    let (mut at, mut sum) = (0.0f64, 0.0f64);
    for (k, p) in s.total.iter().enumerate() {
        let hz = k as f32 * s.bin_hz;
        if (20.0..20_000.0).contains(&hz) {
            let a = f64::from(p.sqrt());
            at += a * f64::from(hz);
            sum += a;
        }
    }
    let centroid = (at / sum.max(1e-12)).clamp(20.0, 20_000.0) as f32;
    set(Axis::Brightness, (centroid / 1000.0).log2() / 2.0);
    let all = s.power(0.0, f32::MAX).max(1e-20);
    // ある帯域と、それ以外との比(dB)
    let against = |b: f32| db10(b.max(all * 1e-6) / (all - b).max(all * 1e-5)).clamp(-60.0, 50.0);
    // 太さは 250 Hz より下。高い音では基音まで(基音が 250 Hz を超えると、低域には何も無くて測れない)
    let low = (f0 * 1.4).clamp(250.0, 1000.0);
    set(Axis::Body, against(s.power(0.0, low)) / 12.0);
    set(Axis::Presence, against(s.power(1000.0, 5000.0)) / 12.0);
    set(Axis::Air, against(s.power(6000.0, f32::MAX)) / 18.0);
}

/// 細かいスペクトルの中の、飛び出た山(音程のある成分)
struct Peak {
    bin: usize,
    hz: f32,
    amp: f32,
}

/// 山の列: 前後より高く、周り(前後 40 ビン)の平均よりはっきり高いもの。最大から -60 dB まで
fn peaks(s: &Spectrogram) -> Vec<Peak> {
    let a: Vec<f32> = s.total.iter().map(|p| p.sqrt()).collect();
    let top = a.iter().copied().fold(0.0, f32::max);
    // 周りの平均は累積和で
    let mut acc = vec![0.0f64; a.len() + 1];
    for (i, v) in a.iter().enumerate() {
        acc[i + 1] = acc[i] + f64::from(*v);
    }
    let around = |k: usize| {
        let (lo, hi) = (k.saturating_sub(40), (k + 41).min(a.len()));
        // 山そのもの(±3 ビン)は除く
        let (plo, phi) = (k.saturating_sub(3), (k + 4).min(a.len()));
        let sum = acc[hi] - acc[lo] - (acc[phi] - acc[plo]);
        (sum / ((hi - lo) - (phi - plo)).max(1) as f64) as f32
    };
    let lowest = ((30.0 / s.bin_hz) as usize).max(2);
    (lowest..a.len() - 2)
        .filter(|&k| {
            a[k] > top * 1e-3
                && a[k] >= a[k - 1]
                && a[k] > a[k + 1]
                && a[k] >= a[k - 2]
                && a[k] >= a[k + 2]
                && a[k] > around(k) * 3.0
        })
        .map(|k| {
            // 放物線で細かい位置を求める
            let (x, y, z) = (
                a[k - 1].max(1e-20).ln(),
                a[k].ln(),
                a[k + 1].max(1e-20).ln(),
            );
            let den = x - 2.0 * y + z;
            let off = if den.abs() > 1e-9 {
                (0.5 * (x - z) / den).clamp(-0.5, 0.5)
            } else {
                0.0
            };
            Peak {
                bin: k,
                hz: (k as f32 + off) * s.bin_hz,
                amp: a[k],
            }
        })
        .collect()
}

/// 鐘のように倍音が整数倍に並ばない音では、音程の追跡がどの成分よりも低い所を答えることがある。`f0` とその 2 倍・3 倍の所に
/// 成分が無ければ、いちばん低い強い成分の高さを返す
fn lowest_strong_partial(fine: &Spectrogram, f0: f32) -> Option<f32> {
    let ps = peaks(fine);
    let top = ps.iter().map(|p| p.amp).fold(0.0, f32::max);
    let strong = || ps.iter().filter(|p| p.amp > top * 0.05);
    let near = |k: f32| strong().any(|p| (p.hz - f0 * k).abs() < f0 * 0.04 + fine.bin_hz);
    if near(1.0) || (near(2.0) && near(3.0)) {
        return None;
    }
    strong().map(|p| p.hz).next()
}

/// 質感: 歪み・クセ・金属感・ノイズ感
fn texture_axes(
    s: &Sound,
    fast: &Spectrogram,
    fine: &Spectrogram,
    set: &mut impl FnMut(Axis, f32),
) {
    let f0 = s.f0;
    set(Axis::Grit, grit(s, fast));
    set(Axis::Resonance, resonance(fast, f0));

    // 金属感 = 音程の整数倍に乗らない山の割合(下から 12 倍音ぶん。それより上は倍音の間が詰まって見分けられない)
    let ps = peaks(fine);
    let (mut harmonic, mut other, mut off_sum) = (0.0f32, 0.0f32, 0.0f32);
    for p in ps.iter().filter(|p| p.hz < f0 * 12.5) {
        let k = (p.hz / f0).round().max(1.0);
        let off = (p.hz - k * f0).abs();
        if off <= (p.hz * 0.025).max(2.5 * fine.bin_hz) {
            harmonic += p.amp;
            off_sum += p.amp * (off / (k * f0));
        } else {
            other += p.amp;
        }
    }
    let ratio = other / (harmonic + other).max(1e-12);
    let bent = off_sum / harmonic.max(1e-12);
    set(Axis::Metallic, (ratio + 5.0 * bent.min(0.03)) / 0.6);

    // ノイズ感 = 山から離れた所のエネルギー(倍音とノイズの比の逆)+ 1/3 オクターブごとの平坦さ
    let mut tonal = vec![false; fine.total.len()];
    for p in &ps {
        let to = (p.bin + 5).min(tonal.len());
        tonal[p.bin.saturating_sub(4)..to].fill(true);
    }
    let (mut rest, mut whole) = (0.0f32, 1e-20f32);
    for (k, p) in fine.total.iter().enumerate() {
        if (40.0..16_000.0).contains(&(k as f32 * fine.bin_hz)) {
            whole += p;
            if !tonal[k] {
                rest += p;
            }
        }
    }
    // 聞こえないほど小さいノイズの増減を数えないよう、どちらも -36 dB あたりで底にする
    let rest_db = db10(rest / whole + 2.5e-4);
    let (mut flat, mut weight) = (0.0f32, 1e-20f32);
    let mut lo = 100.0f32;
    while lo < 12_000.0 {
        let hi = lo * 1.26;
        let a = (lo / fine.bin_hz) as usize;
        let b = ((hi / fine.bin_hz) as usize + 1).min(fine.total.len());
        let part = &fine.total[a.min(b - 1)..b];
        let arith = mean(part.iter().copied()).max(1e-20);
        let geo = mean(part.iter().map(|p| (p + 1e-20).ln())).exp();
        // 大きい帯域を重く(ただし振幅で。1 本の基音だけで決まらないように)
        let w = arith.sqrt();
        flat += w * db10(geo / arith).max(-60.0);
        weight += w;
        lo = hi;
    }

    set(
        Axis::Noise,
        0.5 * rest_db / 25.0 + 0.5 * db10(10f32.powf(flat / weight / 10.0) + 2.5e-4) / 20.0,
    );
}

/// 歪み = 倍音が広い帯域に詰まっているほど + 高い方の減りが緩いほど + 高い倍音が多いほど + 波形が潰れているほど
fn grit(sound: &Sound, s: &Spectrogram) -> f32 {
    let all = s.power(20.0, 20_000.0).max(1e-20);
    // 1/3 オクターブごとの振幅の散らばり(使っている帯域の数が 2 倍で 1)。倍音 1 本ずつで数えると、
    // 歪ませて奇数倍音だけになった音を「倍音が減った」と読んでしまう
    let amp: [f32; 26] = std::array::from_fn(|i| {
        let c = 50.0 * 2f32.powf(i as f32 / 3.0);
        s.power(c * 0.891, c * 1.122).sqrt()
    });
    let sum = amp.iter().sum::<f32>().max(1e-12);
    let density: f32 = amp
        .iter()
        .map(|a| a / sum)
        .filter(|p| *p > 0.0)
        .map(|p| -p * p.log2())
        .sum();
    // 500 Hz〜8 kHz の、1 オクターブごとの傾き(dB)
    let bands: [f32; 5] = std::array::from_fn(|i| {
        let c = 500.0 * 2f32.powi(i as i32);
        db10(s.power(c * 0.707, c * 1.414) / all).max(-80.0)
    });
    let slope = (0..5).map(|i| (i as f32 - 2.0) * bands[i]).sum::<f32>() / 10.0;
    let upper = db10(s.power(sound.f0 * 4.5, 20_000.0) / all).clamp(-60.0, 0.0);
    0.3 * density + 0.2 * slope.clamp(-30.0, 10.0) / 6.0 + 0.25 * upper / 10.0
        - 0.18 * wave_crest(sound)
}

/// 波形の山と平均の差(dB。短い区間ごとの中央値)。正弦波 3・ノコギリ波 4.8・潰れた四角い波 0
fn wave_crest(s: &Sound) -> f32 {
    let win = s.samples((2.0 / s.f0.max(30.0)).max(0.02)).max(8);
    let mut crests: Vec<f32> = (s.onset..s.end.saturating_sub(win))
        .step_by(win)
        .filter_map(|i| {
            let level = rms(s.l, s.r, i, i + win);
            let part = s.l[i..i + win].iter().chain(&s.r[i..i + win]);
            let peak = part.fold(0.0f32, |m, v| m.max(v.abs()));
            (level > 1e-6).then(|| db20(peak / level))
        })
        .collect();
    crests.sort_by(f32::total_cmp);
    crests.get(crests.len() / 2).map_or(3.0, |c| c.min(15.0))
}

/// クセ = 1/6 オクターブごとの高さ(倍音の間の谷を拾わないよう ±1/3 オクターブの最大)が、
/// 1/2〜1 オクターブ離れた所よりどれだけ飛び出ているか
fn resonance(s: &Spectrogram, f0: f32) -> f32 {
    let start = (f0 * 2.5).clamp(150.0, 2000.0);
    let count = ((10_000.0 / start).log2() * 6.0) as usize + 1;
    let level: Vec<f32> = (0..count)
        .map(|i| {
            let c = start * 2f32.powf(i as f32 / 6.0);
            let b = ((c * 1.26 / s.bin_hz) as usize + 1).min(s.total.len());
            let a = ((c * 0.794 / s.bin_hz) as usize).min(b - 1);
            db10(s.total[a..b].iter().copied().fold(0.0, f32::max))
        })
        .collect();
    let top = level.iter().copied().fold(-300.0, f32::max);
    let bumps: Vec<f32> = (0..count)
        .filter(|&i| level[i] > top - 45.0)
        .map(|i| {
            let near = |d: usize| match (i.checked_sub(d), level.get(i + d)) {
                (Some(a), Some(b)) => (level[a] + b) * 0.5,
                // 端は両側を見られないので、飛び出しとしない
                _ => level[i],
            };
            level[i] - (near(3) + near(4) + near(5)) / 3.0
        })
        .collect();
    let highest = bumps.iter().copied().fold(0.0, f32::max).min(40.0);
    let ripple = mean(bumps.iter().map(|b| b.clamp(-40.0, 40.0).powi(2))).sqrt();
    (0.7 * highest + 0.6 * ripple) / 12.0
}

/// 包絡: 1 ms ごとの、直前 1 周期の最大(低い音の波の山谷を音量の変化と間違えない)
fn envelope(s: &Sound) -> Vec<f32> {
    let step = s.samples(ENV_STEP).max(1);
    let window = (1.05 / s.f0.clamp(80.0, 1000.0) / ENV_STEP).ceil() as usize;
    let peaks: Vec<f32> =
        s.l.chunks(step)
            .zip(s.r.chunks(step))
            .map(|(a, b)| a.iter().chain(b).fold(0.0f32, |m, v| m.max(v.abs())))
            .collect();
    (0..peaks.len())
        .map(|i| {
            let near = &peaks[i.saturating_sub(window)..=i];
            near.iter().copied().fold(0.0, f32::max)
        })
        .collect()
}

/// 時間の軸を測ったときに分かる、ほかの軸でも使う値
struct Times {
    /// 離す直前の音量(振幅の RMS)
    off_level: f32,
    /// 立ち上がり終わった所(サンプル)
    settled: usize,
}

/// 時間: アタック・パンチ・伸び・余韻
fn envelope_axes(s: &Sound, set: &mut impl FnMut(Axis, f32)) -> Times {
    let (l, r, onset, end) = (s.l, s.r, s.onset, s.end);
    let env = envelope(s);
    let step = s.samples(ENV_STEP).max(1);
    let a = (onset / step).min(env.len() - 1);
    let held = &env[a..(end / step).clamp(a + 1, env.len())];
    let largest = |x: &[f32]| x.iter().copied().fold(0.0, f32::max);
    let top = largest(held).max(1e-9);
    // 立ち上がり終わり: この先 150 ms の最大の 90% に届いた所。全体の最大を基準にすると、ユニゾンのうなりで
    // 後から大きくなる音を「立ち上がりが遅い」と読んでしまう
    let ahead = (0.15 / ENV_STEP) as usize;
    let t90 = (0..held.len())
        .find(|&i| {
            let next = largest(&held[i..(i + ahead).min(held.len())]);
            held[i] >= 0.9 * next && held[i] >= 0.35 * top
        })
        .unwrap_or(0);
    // 包絡は波の山ごとの階段なので、1 つ前の段が始まった所と直線で結んで、山の間隔より細かく読む
    let crossing = |level: f32| -> f32 {
        let i = held[..=t90].iter().position(|v| *v >= level).unwrap_or(t90);
        let Some(low) = i.checked_sub(1).map(|p| held[p]).filter(|v| *v < held[i]) else {
            return i as f32;
        };
        let p = held[..i].iter().position(|v| *v >= low).unwrap_or(i - 1);
        p as f32 + (level - low) / (held[i] - low) * (i - p) as f32
    };
    let attack_ms = (crossing(held[t90]) - crossing(held[t90] * 0.1)) * ENV_STEP * 1000.0;
    // 数 ms より速い差は聞き分けにくく、波形の始まる位相でも揺れるので、寝かせる
    set(
        Axis::Attack,
        -(attack_ms.clamp(0.0, 4000.0) + 2.0).log2() / 3.0,
    );

    // パンチ: 山と平均の差(クレストファクタ)と、頭の飛び出し(立ち上がりから 60 ms と、その後の真ん中の音量の差)
    let whole = rms(l, r, onset, end).max(1e-9);
    let peak = l[onset..end]
        .iter()
        .chain(&r[onset..end])
        .fold(0.0f32, |m, v| m.max(v.abs()));
    let crest = db20(peak / whole).clamp(0.0, 40.0);
    let head = largest(&held[..(t90 + 60).min(held.len())]);
    let mut later: Vec<f32> = held[(t90 + 120).min(held.len() - 1)..].to_vec();
    later.sort_by(f32::total_cmp);
    let hit = db20(head / later[later.len() / 2].max(top * 1e-3)).clamp(-12.0, 30.0);
    set(Axis::Punch, (0.6 * crest + 0.5 * hit) / 12.0);

    // 伸び: 押している間の包絡の面積を、最大の音量で鳴り続けた長さに直したもの
    let area_ms = held[t90..].iter().sum::<f32>() / top * ENV_STEP * 1000.0;
    set(Axis::Decay, area_ms.max(2.0).log2() / 2.0);

    // 余韻: 離した所の音量から -20 dB に落ちるまで。測る長さの中で落ちなければ、落ち方から延ばして見積もる
    let off_level = rms(l, r, end.saturating_sub(s.samples(0.06)), end);
    let win = s.samples(0.005).max(1);
    let tail: Vec<f32> = (end..l.len().saturating_sub(win))
        .step_by(win)
        .map(|i| rms(l, r, i, i + win * 2))
        .collect();
    let target = off_level * 0.1;
    let steps = match tail.iter().rposition(|v| *v > target) {
        // 離す前に鳴り終わっている音・すぐ止まる音
        _ if off_level <= whole * 0.003 => 1.0,
        None => 1.0,
        Some(i) if i + 1 < tail.len() => {
            let (hi, lo) = (db20(tail[i]), db20(tail[i + 1]));
            i as f32 + ((hi - db20(target)) / (hi - lo).max(1e-3)).clamp(0.0, 1.0)
        }
        Some(i) => {
            let fell = db20(off_level / tail[i].max(1e-9)).max(0.5);
            i as f32 * 20.0 / fell
        }
    };
    set(
        Axis::Release,
        (steps * 5.0).clamp(5.0, 60_000.0).log2() / 3.0,
    );
    Times {
        off_level,
        settled: (a + t90) * step,
    }
}

/// 左右の広がり: 差の割合と、似ていなさ(0 = モノラル、1 = 左右が無関係)
fn stereo_spread(l: &[f32], r: &[f32]) -> f32 {
    let (mut ll, mut rr, mut lr) = (1e-12f64, 1e-12f64, 0.0f64);
    for (a, b) in l.iter().zip(r) {
        let (a, b) = (f64::from(*a), f64::from(*b));
        ll += a * a;
        rr += b * b;
        lr += a * b;
    }
    let side = ((ll + rr - 2.0 * lr) / (2.0 * (ll + rr))).max(0.0).sqrt();
    // 片側だけの音は、似ているかどうかを問えない
    let corr = if ll.min(rr) < ll.max(rr) * 1e-6 {
        1.0
    } else {
        lr / (ll * rr).sqrt()
    };
    (0.5 * side * std::f64::consts::SQRT_2 + 0.5 * (1.0 - corr)) as f32
}

/// 倍音 1 本ごとの幅(セント。400 Hz〜6 kHz の倍音の平均)。ユニゾンでずれた音が重なると太くなる
fn line_width(fine: &Spectrogram, f0: f32) -> f32 {
    let (mut sum, mut weight) = (0.0f32, 1e-12f32);
    for k in 1..=60 {
        let c = f0 * k as f32;
        if !(400.0..6000.0).contains(&c) {
            continue;
        }
        // ±60 セント(隣の倍音の手前まで)
        let half = (c * 0.035).min(f0 * 0.45);
        let a = ((c - half) / fine.bin_hz).ceil() as usize;
        let b = ((c + half) / fine.bin_hz) as usize;
        if b <= a + 4 || b >= fine.total.len() {
            continue;
        }
        let part = &fine.total[a..=b];
        let w = part.iter().sum::<f32>().max(1e-20);
        let cents = |i: usize| 1200.0 * ((a + i) as f32 * fine.bin_hz / c).log2();
        let at = |f: &dyn Fn(f32) -> f32| -> f32 {
            let sum: f32 = part.iter().enumerate().map(|(i, p)| f(cents(i)) * p).sum();
            sum / w
        };
        let m = at(&|c| c);
        let var = at(&|c| (c - m).powi(2));
        // 分析の窓そのものの幅(約 0.6 ビン)を差し引く
        let own = 1200.0 * 0.62 * fine.bin_hz / c / std::f32::consts::LN_2;
        let amp = w.sqrt();
        sum += amp * (var - own * own).max(0.0).sqrt();
        weight += amp;
    }
    sum / weight
}

/// 厚み・動き・広がり
fn motion_axes(
    s: &Sound,
    fast: &Spectrogram,
    fine: &Spectrogram,
    times: &Times,
    set: &mut impl FnMut(Axis, f32),
) {
    let (onset, end) = (s.onset, s.end);
    set(
        Axis::Width,
        stereo_spread(&s.l[onset..end], &s.r[onset..end]),
    );

    // 厚み: 倍音の幅と、音程の揺れ、中域の左右の差
    let lines = line_width(fine, s.f0);
    // 重なった音のうなりは、音程の追跡を大きく狂わせる。本当に音程が揺れていれば倍音 1 本ずつも太るので、
    // その太さに見合う分までしか信じない
    let believable = |cents: f32| cents.min(1.5 * lines + 1.0);
    let shaky = s
        .pitch
        .as_ref()
        .map_or(0.0, |p| believable(p.stability_cents));
    let mid = |x: &[f32]| -> f32 {
        let at = |hz: f32| ((hz / fast.bin_hz) as usize).min(x.len());
        x[at(400.0)..at(5000.0)].iter().sum()
    };
    let mid_side = (mid(&fast.side) / mid(&fast.total).max(1e-20)).sqrt();
    let spread_cents = lines + 0.15 * shaky;
    set(
        Axis::Detune,
        (1.0 + spread_cents / 4.0).log2() / 1.6 + 0.35 * mid_side,
    );

    // 動き: 立ち上がりの後〜離すまでの、明るさ・音量の揺れ、スペクトルの変わり方、ビブラート
    let hop = N_FAST / 4;
    let first = (times.settled.saturating_sub(onset) + s.samples(0.03)).div_ceil(hop);
    let last = ((end - onset).saturating_sub(N_FAST) / hop + 1).min(fast.frames.len());
    let held = if last > first + 4 {
        &fast.frames[first..last]
    } else {
        &fast.frames[..]
    };
    let mut held: Vec<(&Vec<f32>, f32)> = held.iter().map(|f| (f, f.iter().sum())).collect();
    let loudest = held.iter().map(|f| f.1).fold(0.0, f32::max);
    held.retain(|f| f.1 > loudest * 0.01);
    let bright: Vec<f32> = held
        .iter()
        .map(|(f, sum)| {
            let at: f32 = f.iter().enumerate().map(|(k, a)| k as f32 * a).sum();
            (at / sum).max(1e-3).log2()
        })
        .collect();
    let loud: Vec<f32> = held.iter().map(|f| db20(f.1)).collect();
    let flux = mean(held.windows(2).map(|w| {
        let ((a, sa), (b, sb)) = (w[0], w[1]);
        let d: f32 = a.iter().zip(b).map(|(x, y)| (x / sa - y / sb).abs()).sum();
        d * 0.5
    }));
    let vibrato = s
        .pitch
        .as_ref()
        .map_or(0.0, |p| believable(p.vibrato_depth_cents).min(200.0));
    let moving = 10.0 * wobble(&bright) + 5.0 * flux + wobble(&loud) + vibrato / 25.0;
    set(Axis::Motion, (1.0 + moving).log2() / 2.0);
}

/// 空間: 離してから 0.15〜0.6 秒後に残っている音の割合(その左右の広がりで少し増す)
fn space_axis(s: &Sound, times: &Times, set: &mut impl FnMut(Axis, f32)) {
    let a = (s.end + s.samples(0.15)).min(s.l.len());
    let b = (s.end + s.samples(0.6)).min(s.l.len());
    let left = rms(s.l, s.r, a, b);
    // 離す前に消えている音(ドラムなど)は、鳴っている間の音量を基準にする
    let base = times
        .off_level
        .max(rms(s.l, s.r, s.onset, s.end) * 0.1)
        .max(1e-9);
    let ratio = (left / base).min(2.0);
    let diffuse = if ratio > 1e-3 {
        stereo_spread(&s.l[a..b], &s.r[a..b]).min(1.0)
    } else {
        0.0
    };
    set(
        Axis::Space,
        (1.0 + 12.0 * ratio).log2() / 2.8 * (1.0 + 0.2 * diffuse),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 44_100.0;

    /// 倍音の並び(番号, 大きさ)の音。1 秒押して、その後 `release` 秒で消える
    fn tone(f0: f32, partials: &[(f32, f32)], release: f32) -> Vec<f32> {
        (0..(2.5 * SR) as usize)
            .map(|i| {
                let t = i as f32 / SR;
                let env = (t / 0.01).min(1.0) * (-6.9 * (t - 1.0).max(0.0) / release).exp();
                let sum: f32 = partials
                    .iter()
                    .map(|(k, a)| a * (std::f32::consts::TAU * f0 * k * t).sin())
                    .sum();
                sum * env * 0.3
            })
            .collect()
    }

    fn saw(f0: f32, n: usize) -> Vec<(f32, f32)> {
        (1..=n)
            .filter(|k| f0 * (*k as f32) < 20_000.0)
            .map(|k| (k as f32, 1.0 / k as f32))
            .collect()
    }

    fn mono(x: &[f32]) -> PerceptualVector {
        measure_perceptual(x, x, SR, 1.0)
    }

    #[test]
    fn the_sixteen_axes_are_defined_once_each() {
        let mut names = std::collections::HashSet::new();
        for (i, a) in AXES.iter().enumerate() {
            assert_eq!(a.axis.index(), i);
            assert_eq!(Axis::ALL[i], a.axis);
            assert_eq!(Axis::parse(a.key), Some(a.axis));
            assert_eq!(Axis::parse(a.name), Some(a.axis));
            assert!(names.insert(a.key) && names.insert(a.name));
            assert_eq!(serde_json::to_value(a.axis).unwrap(), a.key);
        }
        for g in [
            AxisGroup::Tone,
            AxisGroup::Texture,
            AxisGroup::Envelope,
            AxisGroup::SpaceMotion,
        ] {
            assert_eq!(AXES.iter().filter(|a| a.group == g).count(), 4);
        }
        assert_eq!(Axis::parse("shiny"), None);
    }

    /// どの軸も音量では動かない。音量は音量の値だけに出る
    #[test]
    fn loudness_changes_only_the_level() {
        let x = tone(220.0, &saw(220.0, 30), 0.3);
        let quiet: Vec<f32> = x.iter().map(|v| v * 0.1).collect();
        let (a, b) = (mono(&x), mono(&quiet));
        for axis in Axis::ALL {
            assert!((a.get(axis) - b.get(axis)).abs() < 0.02, "{axis:?}");
        }
        assert!((a.level_db - b.level_db - 20.0).abs() < 0.1);
        assert_eq!(mono(&x), a, "同じ音なら同じ値");
    }

    /// 明るさの 1.0 は重心 2 オクターブ: 1 本の音を 2 オクターブ上げると 1.0 上がる
    #[test]
    fn one_unit_of_brightness_is_two_octaves() {
        let at = |f: f32| mono(&tone(f, &[(1.0, 1.0)], 0.1)).get(Axis::Brightness);
        assert!((at(1760.0) - at(440.0) - 1.0).abs() < 0.05);
        assert!((at(880.0) - at(440.0) - 0.5).abs() < 0.04);
    }

    /// 立ち上がりの 1.0 は 8 倍の速さ、余韻の 1.0 は 8 倍の長さ
    #[test]
    fn envelope_units_are_ratios() {
        let ramp = |secs: f32| {
            let x: Vec<f32> = (0..(2.5 * SR) as usize)
                .map(|i| {
                    let t = i as f32 / SR;
                    let on = if t < 1.0 { 1.0 } else { 0.0 };
                    (t / secs).min(1.0) * on * (std::f32::consts::TAU * 440.0 * t).sin()
                })
                .collect();
            mono(&x).get(Axis::Attack)
        };
        assert!((ramp(0.03) - ramp(0.24) - 1.0).abs() < 0.12);
        let tail = |r: f32| mono(&tone(220.0, &saw(220.0, 10), r)).get(Axis::Release);
        assert!((tail(1.6) - tail(0.2) - 1.0).abs() < 0.1);
    }

    /// 整数倍から外れた成分は金属感、左右の無関係さは広がり
    #[test]
    fn inharmonic_and_wide_sounds_are_told_apart() {
        let clean = tone(220.0, &saw(220.0, 10), 0.2);
        let bell = tone(
            220.0,
            &[(1.0, 1.0), (2.76, 0.7), (5.4, 0.5), (8.93, 0.3)],
            0.2,
        );
        let (c, b) = (mono(&clean), mono(&bell));
        assert!(c.get(Axis::Metallic) < 0.1);
        assert!(b.get(Axis::Metallic) > c.get(Axis::Metallic) + 0.5);
        // 左右で位相の回り方が違う同じ音
        let other = tone(221.5, &saw(221.5, 10), 0.2);
        let wide = measure_perceptual(&clean, &other, SR, 1.0);
        assert!(c.get(Axis::Width).abs() < 0.01);
        assert!(wide.get(Axis::Width) > 0.5);
    }

    /// 短い音・無音・壊れた長さでも、数が壊れない
    #[test]
    fn odd_inputs_stay_finite() {
        for n in [0, 1, 63, 64, 100, 3000, 20_000] {
            for hold in [0.0, 0.01, 1.0, 10.0] {
                let x: Vec<f32> = (0..n).map(|i| (i as f32 * 0.07).sin() * 0.5).collect();
                let v = measure_perceptual(&x, &x[..n / 2 * 2], SR, hold);
                assert!(v.values().iter().all(|a| a.is_finite()), "{n} {hold}");
            }
        }
        assert!(mono(&vec![0.0; 50_000]).is_silent());
        let mut late = vec![0.0; 60_000];
        late.extend((0..20_000).map(|i| (i as f32 * 0.07).sin()));
        assert!(!mono(&late).is_silent());
    }
}
