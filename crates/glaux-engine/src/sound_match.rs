//! 似た音を作る: 音色の距離と、内蔵 subtractive のつまみの自動合わせ。
//!
//! 距離(`distance`)は、音量をそろえた 2 音の「多重解像度の対数メルスペクトログラムの差」
//! (auraloss の multi-resolution STFT 距離に倣い、約 11 / 21 / 43ms の 3 つの窓で、対数の L1 と
//! スペクトル収束度)と「音量の包絡(5ms ごとの dB)の差」の和。
//! 窓の長さは秒で決めるので、サンプルレートの違う音どうしも比べられる。
//!
//! 自動合わせ(`fit_instrument`。歪み・コーラス・リバーブ込みも)は Instrumental(2026)の構成に倣い、
//! CMA-ES(微分を使わない進化的な最適化)で音源の連続つまみを探す。初期値は音の記述子(立ち上がり・減衰・明るさ・
//! ノイズっぽさ・波形の推定)から決め、波形(4 種)は有望な 2 つだけを探す。候補の音はボイスを直接
//! 鳴らして作る(トラックのエフェクト・音量は通さない)ので 1 回数 ms で済み、CMA-ES の 1 世代を並列に評価する。
//!
//! 音源も選ぶとき(`fit_auto`)は 2 段階: まず全部の音源を短く探し、近い音源に残りの時間を寄せて続きから探す。
//! 時間はどれも評価の回数に換算して配るので、同じ入力・同じ seed なら結果は同じ。

use crate::timbre::SoundDescriptors;
use glaux_core::{Device, ParamMap, ParamValue};
use glaux_dsp::{bake_instrument, VoiceState};
use rustfft::{num_complex::Complex, FftPlanner};

/// 比べる長さの上限(秒。鳴り始めから)
const MAX_SECS: f32 = 3.0;
const N_MELS: usize = 48;
const F_MIN: f32 = 40.0;
/// 窓の長さ(秒)
const WINDOWS: [f32; 3] = [0.0107, 0.0213, 0.0427];
const ENV_HOP: f32 = 0.005;

/// 比較の準備が済んだ音の特徴。
#[derive(Clone, Debug)]
pub struct Features {
    /// 解像度ごとのメルスペクトログラム(フレーム × N_MELS、音量はそろえ済み)
    mels: Vec<Vec<[f32; N_MELS]>>,
    /// 5ms ごとの音量(dB、最大 0、下限 -60)
    env_db: Vec<f32>,
}

/// 2 音の距離(0 で同じ。1 前後で「かなり違う」)。
#[derive(Clone, Copy, Debug, Default, serde::Serialize)]
pub struct Distance {
    pub total: f32,
    /// 音色(スペクトルの形とその時間変化)の差
    pub spectral: f32,
    /// 音量の時間変化(立ち上がり・減衰・長さ)の差
    pub envelope: f32,
}

/// 鳴り始め(最大から -40dB を超えた所)から最大 3 秒を切り出す。
pub fn trim_onset(x: &[f32], sr: f32) -> &[f32] {
    let peak = x.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    if peak <= 0.0 {
        return &x[..0];
    }
    let th = peak * 0.01;
    let start = x.iter().position(|v| v.abs() >= th).unwrap_or(0);
    // 立ち上がりの手前を少し残す(5ms)
    let start = start.saturating_sub((0.005 * sr) as usize);
    let end = (start + (MAX_SECS * sr) as usize).min(x.len());
    &x[start..end]
}

/// 特徴を求める(`x` は `trim_onset` 済みを想定)。`f_max` はメル帯域の上限(両者のナイキスト未満にそろえる)。
pub fn features(x: &[f32], sr: f32, f_max: f32) -> Features {
    // 音量は「いちばん大きい 5ms」でそろえる(全体の RMS だと余韻の長さで変わってしまう)
    let hop = ((ENV_HOP * sr) as usize).max(1);
    let loudest = x
        .chunks(hop)
        .map(|c| (c.iter().map(|v| v * v).sum::<f32>() / c.len() as f32).sqrt())
        .fold(0.0f32, f32::max);
    let g = if loudest > 0.0 { 0.1 / loudest } else { 0.0 };
    let mels = WINDOWS
        .iter()
        .map(|w| {
            // 窓の長さを秒でそろえる(2 のべき乗に丸めるとサンプルレートで窓の長さが変わる)
            let n = ((w * sr).round() as usize).max(64);
            mel_frames(x, g, n, sr, f_max)
        })
        .collect();
    let mut env: Vec<f32> = x
        .chunks(hop)
        .map(|c| {
            let r = (c.iter().map(|v| v * v).sum::<f32>() / c.len() as f32).sqrt();
            20.0 * r.max(1e-9).log10()
        })
        .collect();
    let max = env.iter().cloned().fold(-200.0f32, f32::max);
    for e in env.iter_mut() {
        *e = (*e - max).max(-60.0);
    }
    Features { mels, env_db: env }
}

/// 窓の長さごとの前計算(FFT の計画・窓・メルフィルタ)。音色合わせは同じ長さで何千回も求めるので使い回す
struct MelSetup {
    fft: std::sync::Arc<dyn rustfft::Fft<f32>>,
    window: Vec<f32>,
    wsum: f32,
    fb: Vec<(usize, Vec<f32>)>,
}

fn mel_setup(n: usize, sr: f32, f_max: f32) -> std::rc::Rc<MelSetup> {
    thread_local! {
        static CACHE: std::cell::RefCell<std::collections::HashMap<(usize, u32, u32), std::rc::Rc<MelSetup>>> =
            Default::default();
    }
    CACHE.with(|c| {
        c.borrow_mut()
            .entry((n, sr.to_bits(), f_max.to_bits()))
            .or_insert_with(|| {
                let window: Vec<f32> = (0..n)
                    .map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / n as f32).cos())
                    .collect();
                std::rc::Rc::new(MelSetup {
                    fft: FftPlanner::<f32>::new().plan_fft_forward(n),
                    // 振幅を窓の和で割り、窓の長さによらない大きさにする
                    wsum: window.iter().sum(),
                    window,
                    fb: mel_bank(n, sr, f_max),
                })
            })
            .clone()
    })
}

fn mel_frames(x: &[f32], gain: f32, n: usize, sr: f32, f_max: f32) -> Vec<[f32; N_MELS]> {
    let hop = n / 4;
    let setup = mel_setup(n, sr, f_max);
    let mut buf = vec![Complex::new(0.0f32, 0.0); n];
    let mut scratch = vec![Complex::new(0.0f32, 0.0); setup.fft.get_inplace_scratch_len()];
    let mut mag = vec![0.0f32; n / 2 + 1];
    let frames = x.len().div_ceil(hop).max(1);
    (0..frames)
        .map(|t| {
            for (i, b) in buf.iter_mut().enumerate() {
                let v = x.get(t * hop + i).copied().unwrap_or(0.0) * gain;
                *b = Complex::new(v * setup.window[i], 0.0);
            }
            setup.fft.process_with_scratch(&mut buf, &mut scratch);
            // 振幅はビンごとに 1 回だけ(以前は重みごとに求め直していた)
            for (m, c) in mag.iter_mut().zip(&buf) {
                *m = c.norm();
            }
            let mut row = [0.0f32; N_MELS];
            for (r, (lo, w)) in row.iter_mut().zip(&setup.fb) {
                *r = w
                    .iter()
                    .zip(mag.get(*lo..).unwrap_or(&[]))
                    .map(|(w, m)| w * m)
                    .sum::<f32>()
                    / setup.wsum;
            }
            row
        })
        .collect()
}

/// 三角フィルタ(HTK のメル尺度、面積正規化なし)。帯域ごとに (最初のビン, 重み)。
fn mel_bank(n: usize, sr: f32, f_max: f32) -> Vec<(usize, Vec<f32>)> {
    let mel = |f: f32| 2595.0 * (1.0 + f / 700.0).log10();
    let hz = |m: f32| 700.0 * (10f32.powf(m / 2595.0) - 1.0);
    let (m0, m1) = (mel(F_MIN), mel(f_max.min(sr / 2.0)));
    let pts: Vec<f32> = (0..N_MELS + 2)
        .map(|i| hz(m0 + (m1 - m0) * i as f32 / (N_MELS + 1) as f32))
        .collect();
    let bin_hz = sr / n as f32;
    (0..N_MELS)
        .map(|m| {
            let lo = (pts[m] / bin_hz).floor() as usize;
            let hi = ((pts[m + 2] / bin_hz).ceil() as usize).min(n / 2);
            let w: Vec<f32> = (lo..=hi.max(lo))
                .map(|k| {
                    let f = k as f32 * bin_hz;
                    let down = (f - pts[m]) / (pts[m + 1] - pts[m]).max(1e-6);
                    let up = (pts[m + 2] - f) / (pts[m + 2] - pts[m + 1]).max(1e-6);
                    down.min(up).max(0.0)
                })
                .collect();
            (lo, w)
        })
        .collect()
}

/// 2 つの特徴の距離。音色(spectral)は重なっている時間だけで比べ、長さの違いは音量の時間変化
/// (envelope。短い方を無音として扱う)に出す。
pub fn distance(a: &Features, b: &Features) -> Distance {
    const EPS: f32 = 1e-3;
    let mut spectral = 0.0;
    for (ma, mb) in a.mels.iter().zip(&b.mels) {
        let n = ma.len().min(mb.len());
        let zero = [0.0f32; N_MELS];
        let (mut l1, mut diff2, mut ref2) = (0.0f32, 0.0f32, 0.0f32);
        for t in 0..n {
            let ra = ma.get(t).unwrap_or(&zero);
            let rb = mb.get(t).unwrap_or(&zero);
            for k in 0..N_MELS {
                l1 += ((ra[k] + EPS).ln() - (rb[k] + EPS).ln()).abs();
                diff2 += (ra[k] - rb[k]).powi(2);
                ref2 += ra[k] * ra[k];
            }
        }
        let log_l1 = l1 / (n * N_MELS).max(1) as f32;
        let convergence = (diff2 / ref2.max(1e-12)).sqrt();
        // 対数の差は無音部で大きくなりやすいので半分の重み
        spectral += 0.5 * log_l1 + convergence;
    }
    spectral /= a.mels.len().max(1) as f32;
    let n = a.env_db.len().max(b.env_db.len());
    let env: f32 = (0..n)
        .map(|t| {
            let x = a.env_db.get(t).copied().unwrap_or(-60.0);
            let y = b.env_db.get(t).copied().unwrap_or(-60.0);
            (x - y).abs()
        })
        .sum::<f32>()
        / n.max(1) as f32
        / 20.0;
    Distance {
        total: spectral + env,
        spectral,
        envelope: env,
    }
}

/// 2 音を比べる(それぞれ鳴り始めからそろえる)。
pub fn compare(a: &[f32], sr_a: f32, b: &[f32], sr_b: f32) -> Distance {
    let f_max = (sr_a.min(sr_b) / 2.0 * 0.9).min(16_000.0);
    let fa = features(trim_onset(a, sr_a), sr_a, f_max);
    let fb = features(trim_onset(b, sr_b), sr_b, f_max);
    distance(&fa, &fb)
}

/// 同じ音と何度も比べるときの、前もって求めた特徴(プリセットの候補を 1 つずつ比べるときなど)。
/// 帯域の上限は両方のサンプルレートで決まるので、比べる相手のサンプルレートは作るときに決める
pub struct Reference {
    sr_b: f32,
    f_max: f32,
    features: Features,
}

impl Reference {
    /// `a`(サンプルレート `sr_a`)を、サンプルレート `sr_b` の音と比べる用意をする
    pub fn new(a: &[f32], sr_a: f32, sr_b: f32) -> Reference {
        let f_max = (sr_a.min(sr_b) / 2.0 * 0.9).min(16_000.0);
        Reference {
            sr_b,
            f_max,
            features: features(trim_onset(a, sr_a), sr_a, f_max),
        }
    }

    /// `b`(作るときに決めたサンプルレート)と比べる。[`compare`] と同じ距離
    pub fn compare(&self, b: &[f32]) -> Distance {
        let fb = features(trim_onset(b, self.sr_b), self.sr_b, self.f_max);
        distance(&self.features, &fb)
    }
}

// ---- 小さな要約(プリセット検索の索引用) ----

/// 要約の時間区間(秒。鳴り始めから)
const SUMMARY_SEGMENTS: [(f32, f32); 4] = [(0.0, 0.1), (0.1, 0.4), (0.4, 1.0), (1.0, 2.0)];
/// 要約の音量の推移の点数(50ms ごと、2 秒)
const SUMMARY_ENV: usize = 40;
/// 要約の長さ(区間ごとの対数メル + 音量の推移)
pub const SUMMARY_LEN: usize = SUMMARY_SEGMENTS.len() * N_MELS + SUMMARY_ENV;

/// 音を小さな数値列にまとめる(区間ごとの対数メルの平均と、音量の推移)。
/// 何千ものプリセットを覚えておき、目標に近い候補をすばやく絞るのに使う(最終的な比較は [`compare`])。
pub fn summary(x: &[f32], sr: f32) -> Vec<f32> {
    let x = trim_onset(x, sr);
    let f = features(x, sr, (sr / 2.0 * 0.9).min(16_000.0));
    let mel = &f.mels[1];
    let hop_sec = (WINDOWS[1] * sr).round() / 4.0 / sr;
    let mut out = Vec::with_capacity(SUMMARY_LEN);
    for (a, b) in SUMMARY_SEGMENTS {
        let (fa, fb) = ((a / hop_sec) as usize, (b / hop_sec) as usize);
        let rows: Vec<&[f32; N_MELS]> = mel.iter().skip(fa).take(fb.saturating_sub(fa)).collect();
        for k in 0..N_MELS {
            let m = if rows.is_empty() {
                0.0
            } else {
                rows.iter().map(|r| r[k]).sum::<f32>() / rows.len() as f32
            };
            out.push((m + 1e-3).ln());
        }
    }
    let per = (0.05 / ENV_HOP) as usize;
    for i in 0..SUMMARY_ENV {
        let seg: Vec<f32> = f.env_db.iter().skip(i * per).take(per).copied().collect();
        let v = if seg.is_empty() {
            -60.0
        } else {
            seg.iter().sum::<f32>() / seg.len() as f32
        };
        out.push(v / 20.0);
    }
    out
}

/// 2 つの要約の距離(0 で同じ)。
pub fn summary_distance(a: &[f32], b: &[f32]) -> f32 {
    let spec = SUMMARY_SEGMENTS.len() * N_MELS;
    let n = a.len().min(b.len());
    if n < spec {
        return f32::MAX;
    }
    let s: f32 = a[..spec]
        .iter()
        .zip(&b[..spec])
        .map(|(x, y)| (x - y).abs())
        .sum::<f32>()
        / spec as f32;
    let e: f32 = a[spec..n]
        .iter()
        .zip(&b[spec..n])
        .map(|(x, y)| (x - y).abs())
        .sum::<f32>()
        / (n - spec).max(1) as f32;
    0.5 * s + e
}

// ---- 内蔵音源の自動合わせ ----

const WAVEFORMS: [&str; 4] = ["saw", "square", "triangle", "sine"];
const UNISON: [i64; 4] = [1, 3, 5, 7];
/// wavetable のテーブル(glaux_dsp の TABLE_NAMES と同じ)
const WT_TABLES: [&str; 5] = ["analog", "pulse", "vocal", "sync", "organ"];
/// fm の周波数比の出発点(整数比 = 楽器らしい、非整数 = 金属的)
const FM_RATIOS: [&str; 4] = ["1", "2", "3.5", "1.41"];

/// 自動合わせの対象の内蔵音源。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FitInstrument {
    Subtractive,
    Fm,
    Wavetable,
}

fn log_map(v: f64, lo: f64, hi: f64) -> f64 {
    lo * (hi / lo).powf(v.clamp(0.0, 1.0))
}

fn inv_log(v: f64, lo: f64, hi: f64) -> f64 {
    ((v.clamp(lo, hi) / lo).ln() / (hi / lo).ln()).clamp(0.0, 1.0)
}

/// 記述子から包絡の初期値(attack, decay, sustain, release を 0〜1 で)。上限は音源ごと。
fn envelope_guess(d: &SoundDescriptors, decay_max: f64, release_max: f64) -> [f64; 4] {
    let e = &d.envelope;
    let sustain = if e.decays_continuously {
        0.0
    } else {
        10f64.powf(e.sustain_db as f64 / 20.0).clamp(0.0, 1.0)
    };
    [
        inv_log(e.attack_ms as f64 / 1000.0, 0.001, 2.0),
        inv_log((e.decay_ms as f64 / 1000.0).max(0.01), 0.01, decay_max),
        sustain,
        inv_log((e.release_ms as f64 / 1000.0).max(0.01), 0.01, release_max),
    ]
}

impl FitInstrument {
    pub fn name(self) -> &'static str {
        match self {
            FitInstrument::Subtractive => "subtractive",
            FitInstrument::Fm => "fm",
            FitInstrument::Wavetable => "wavetable",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "subtractive" => Some(FitInstrument::Subtractive),
            "fm" => Some(FitInstrument::Fm),
            "wavetable" => Some(FitInstrument::Wavetable),
            _ => None,
        }
    }

    /// 探す連続つまみの数
    fn dim(self) -> usize {
        match self {
            // cutoff, resonance, attack, decay, sustain, release, filter_env, detune, sub, noise, unison
            FitInstrument::Subtractive => 11,
            // ratio, index, index_decay, index_sustain, feedback, attack, decay, sustain, release
            FitInstrument::Fm => 9,
            // position, pos_env, pos_decay, cutoff, resonance, attack, decay, sustain, release, detune, unison
            FitInstrument::Wavetable => 11,
        }
    }

    /// 0〜1 の探索空間 → つまみの値。`variant` は subtractive なら波形、fm なら比の出発点(値は x で決まる)。
    fn to_params(self, x: &[f64], variant: &str) -> ParamMap {
        let c = |i: usize| x[i].clamp(0.0, 1.0);
        let mut m = ParamMap::new();
        let f = |m: &mut ParamMap, k: &str, v: f64| {
            m.insert(k.into(), ParamValue::Float(v));
        };
        match self {
            FitInstrument::Subtractive => {
                m.insert("waveform".into(), ParamValue::Enum(variant.to_owned()));
                f(&mut m, "cutoff", log_map(c(0), 40.0, 12_000.0));
                f(&mut m, "resonance", c(1) * 0.9);
                f(&mut m, "attack", log_map(c(2), 0.001, 2.0));
                f(&mut m, "decay", log_map(c(3), 0.01, 3.0));
                f(&mut m, "sustain", c(4));
                f(&mut m, "release", log_map(c(5), 0.01, 4.0));
                f(&mut m, "filter_env", c(6));
                f(&mut m, "detune", c(7) * 60.0);
                f(&mut m, "sub", c(8));
                f(&mut m, "noise", c(9));
                let u = ((c(10) * 4.0) as usize).min(3);
                m.insert("unison".into(), ParamValue::Int(UNISON[u]));
            }
            FitInstrument::Fm => {
                f(&mut m, "ratio", log_map(c(0), 0.5, 16.0));
                f(&mut m, "index", c(1) * 12.0);
                f(&mut m, "index_decay", log_map(c(2), 0.005, 4.0));
                f(&mut m, "index_sustain", c(3));
                f(&mut m, "feedback", c(4));
                f(&mut m, "attack", log_map(c(5), 0.001, 2.0));
                f(&mut m, "decay", log_map(c(6), 0.01, 6.0));
                f(&mut m, "sustain", c(7));
                f(&mut m, "release", log_map(c(8), 0.01, 6.0));
            }
            FitInstrument::Wavetable => {
                m.insert("table".into(), ParamValue::Enum(variant.to_owned()));
                f(&mut m, "position", c(0));
                f(&mut m, "pos_env", c(1) * 2.0 - 1.0);
                f(&mut m, "pos_decay", log_map(c(2), 0.005, 4.0));
                f(&mut m, "cutoff", log_map(c(3), 40.0, 20_000.0));
                f(&mut m, "resonance", c(4) * 0.9);
                f(&mut m, "attack", log_map(c(5), 0.001, 4.0));
                f(&mut m, "decay", log_map(c(6), 0.01, 6.0));
                f(&mut m, "sustain", c(7));
                f(&mut m, "release", log_map(c(8), 0.01, 8.0));
                f(&mut m, "detune", c(9) * 60.0);
                let u = ((c(10) * 4.0) as usize).min(3);
                m.insert("unison".into(), ParamValue::Int(UNISON[u]));
            }
        }
        m
    }

    /// 記述子から探索の初期値を決める。
    fn initial_guess(self, d: &SoundDescriptors, variant: &str) -> Vec<f64> {
        let s = &d.spectrum;
        let opening = s.centroid_start_hz > s.centroid_end_hz * 1.4;
        match self {
            FitInstrument::Subtractive => {
                let [a, dcy, sus, rel] = envelope_guess(d, 3.0, 4.0);
                // 明るさの中心の 3 倍あたりにカットオフ。鳴り始めの方が明るければフィルタエンベロープ
                let cutoff = inv_log((s.centroid_hz as f64 * 3.0).max(80.0), 40.0, 12_000.0);
                let filter_env = if opening { 0.5 } else { 0.15 };
                let noise = if s.flatness > 0.3 { 0.6 } else { 0.05 };
                vec![
                    cutoff, 0.15, a, dcy, sus, rel, filter_env, 0.2, 0.0, noise, 0.0,
                ]
            }
            FitInstrument::Fm => {
                let [a, dcy, sus, rel] = envelope_guess(d, 6.0, 6.0);
                let ratio: f64 = variant.parse().unwrap_or(1.0);
                // 明るい音ほど変調を深く。鳴り始めだけ明るければ深さを減衰させる
                let index = if s.centroid_hz > 1500.0 { 0.45 } else { 0.25 };
                let (idx_decay, idx_sus) = if opening {
                    (inv_log(0.3, 0.005, 4.0), 0.2)
                } else {
                    (inv_log(1.0, 0.005, 4.0), 0.8)
                };
                let feedback = if s.flatness > 0.2 { 0.3 } else { 0.0 };
                vec![
                    inv_log(ratio, 0.5, 16.0),
                    index,
                    idx_decay,
                    idx_sus,
                    feedback,
                    a,
                    dcy,
                    sus,
                    rel,
                ]
            }
            FitInstrument::Wavetable => {
                let [a, dcy, sus, rel] = envelope_guess(d, 6.0, 8.0);
                // 明るい音ほど position を先へ。鳴り始めだけ明るければ pos_env で掃く
                let position = if s.centroid_hz > 1500.0 { 0.7 } else { 0.4 };
                let pos_env = if opening { 0.75 } else { 0.5 };
                let cutoff = inv_log((s.centroid_hz as f64 * 6.0).max(200.0), 40.0, 20_000.0);
                vec![
                    position,
                    pos_env,
                    inv_log(0.3, 0.005, 4.0),
                    cutoff,
                    0.1,
                    a,
                    dcy,
                    sus,
                    rel,
                    0.2,
                    0.0,
                ]
            }
        }
    }

    /// 候補(先頭ほど有望)。
    fn variants(self, d: &SoundDescriptors) -> Vec<&'static str> {
        match self {
            FitInstrument::Subtractive => {
                let first = match d.harmonics.as_ref().map(|h| h.waveform_guess.as_str()) {
                    Some("sine") => "sine",
                    Some("square") => "square",
                    Some("triangle") => "triangle",
                    _ => "saw",
                };
                let mut v = vec![first];
                v.extend(WAVEFORMS.iter().copied().filter(|w| *w != first));
                v
            }
            FitInstrument::Fm => {
                // 非調和な音なら非整数比から
                let inharmonic = d.harmonics.as_ref().is_some_and(|h| h.inharmonicity > 0.02)
                    || d.pitch.is_none();
                if inharmonic {
                    vec!["3.5", "1.41", "1", "2"]
                } else {
                    FM_RATIOS.to_vec()
                }
            }
            // テーブルは全部を初期値で比べて、近い 2 つを探す
            FitInstrument::Wavetable => WT_TABLES.to_vec(),
        }
    }
}

/// 候補のつまみで 1 音鳴らす(ボイスを直接使う。`hold` 秒で離し、全体で `len` サンプル)。
pub fn render_instrument(
    instrument: &str,
    params: &ParamMap,
    pitch: u8,
    hold: f32,
    len: usize,
    sr: f32,
) -> Vec<f32> {
    let mut device = Device::builtin(instrument);
    device.params = params.clone();
    let (_, ip) = bake_instrument(Some(&device));
    let freq = 440.0 * 2f32.powf((pitch as f32 - 69.0) / 12.0);
    let mut v = VoiceState::start(&ip, freq, pitch, 0.8, Default::default(), sr);
    let off = (hold * sr) as usize;
    let mut out = vec![0.0; len];
    let mut side = vec![0.0; len];
    let (held, tail) = out.split_at_mut(off.min(len));
    v.render_block(&ip, held, &mut side, false);
    v.note_off();
    v.render_block(&ip, tail, &mut side, false);
    out
}

/// subtractive で 1 音鳴らす([`render_instrument`] の短縮形)。
pub fn render_subtractive(
    params: &ParamMap,
    pitch: u8,
    hold: f32,
    len: usize,
    sr: f32,
) -> Vec<f32> {
    render_instrument("subtractive", params, pitch, hold, len, sr)
}

/// 自動合わせで使い回す内蔵エフェクト 1 つ(つまみの入れ物と、鳴らす状態)。遅延線が数百 KiB あり、
/// 数千回通すので、スレッドごとに 1 つを、鳴り残りを消して使い回す(毎回作り直したのと同じ音になる)
struct FxSlot {
    effect: glaux_core::Effect,
    state: Option<glaux_dsp::EffectState>,
}

impl FxSlot {
    fn new(name: &str) -> FxSlot {
        FxSlot {
            effect: glaux_core::Effect::builtin(glaux_core::FxId::new(), name),
            state: None,
        }
    }

    /// つまみを決めて音に通す(モノラル → 左右の平均)。最初の 1 回のほかはメモリを確保しない
    fn apply(&mut self, params: [(&str, f32); 2], x: &mut [f32], sr: f32) {
        for (name, v) in params {
            let v = ParamValue::Float(v as f64);
            match self.effect.params.get_mut(name) {
                Some(p) => *p = v,
                None => {
                    self.effect.params.insert(name.to_owned(), v);
                }
            }
        }
        let Some(p) = glaux_dsp::bake_effect(&self.effect, sr, &|_| None) else {
            return;
        };
        let st = match &mut self.state {
            Some(st) => {
                st.flush(&p);
                st
            }
            None => self.state.insert(glaux_dsp::EffectState::for_params(&p)),
        };
        let mut r = [0.0f32; 256];
        for l in x.chunks_mut(r.len()) {
            let r = &mut r[..l.len()];
            r.copy_from_slice(l);
            st.process_block(&p, l, r, None);
            for (l, r) in l.iter_mut().zip(r) {
                *l = (*l + *r) * 0.5;
            }
        }
    }
}

thread_local! {
    static DISTORTION_STATE: std::cell::RefCell<FxSlot> =
        std::cell::RefCell::new(FxSlot::new("distortion"));
    static CHORUS_STATE: std::cell::RefCell<FxSlot> =
        std::cell::RefCell::new(FxSlot::new("chorus"));
    static REVERB_STATE: std::cell::RefCell<FxSlot> =
        std::cell::RefCell::new(FxSlot::new("reverb"));
}

/// 内蔵の歪み(drive_db / tone Hz)を通す。ほかのつまみは既定(mix 1)
pub fn apply_distortion(x: &mut [f32], drive_db: f32, tone_hz: f32, sr: f32) {
    DISTORTION_STATE
        .with_borrow_mut(|s| s.apply([("drive_db", drive_db), ("tone", tone_hz)], x, sr));
}

/// 内蔵コーラス(mix / depth_ms)を通す。ほかのつまみは既定(揺れの速さ 0.8Hz・ずれ 12ms)
pub fn apply_chorus(x: &mut [f32], mix: f32, depth_ms: f32, sr: f32) {
    CHORUS_STATE.with_borrow_mut(|s| s.apply([("mix", mix), ("depth_ms", depth_ms)], x, sr));
}

/// 内蔵リバーブ(mix / size)を通す
pub fn apply_reverb(x: &mut [f32], mix: f32, size: f32, sr: f32) {
    REVERB_STATE.with_borrow_mut(|s| s.apply([("mix", mix), ("size", size)], x, sr));
}

/// 音源の後ろに通すエフェクト(歪み → コーラス → リバーブの順)。None は通さない
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct FitFx {
    /// (drive_db, tone Hz)
    distortion: Option<(f32, f32)>,
    /// (mix, depth_ms)
    chorus: Option<(f32, f32)>,
    /// (mix, size)
    reverb: Option<(f32, f32)>,
}

/// 歪みのトーンの範囲(Hz。内蔵 distortion の tone と同じ)
const TONE_HZ: (f64, f64) = (500.0, 12_000.0);
/// 歪みの深さの上限(dB。内蔵 distortion の drive_db と同じ)
const DRIVE_MAX_DB: f64 = 40.0;
/// コーラスの揺れの深さの上限(ms。内蔵 chorus の depth_ms と同じ)
const CHORUS_MAX_MS: f64 = 8.0;

impl FitFx {
    fn apply(&self, x: &mut [f32], sr: f32) {
        if let Some((drive, tone)) = self.distortion {
            apply_distortion(x, drive, tone, sr);
        }
        if let Some((mix, depth)) = self.chorus {
            apply_chorus(x, mix, depth, sr);
        }
        if let Some((mix, size)) = self.reverb {
            apply_reverb(x, mix, size, sr);
        }
    }

    /// 探索空間の、音源のつまみの後ろの部分(使うものだけ 2 次元ずつ。リバーブ・歪み・コーラスの順)→ つまみの値
    fn from_space(x: &[f64], opts: &FitOptions) -> FitFx {
        let mut rest = x
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| c.map(|v| v.clamp(0.0, 1.0)));
        let mut take = |on: bool| if on { rest.next() } else { None };
        let reverb = take(opts.reverb).map(|[m, s]| (m as f32, s as f32));
        let distortion = take(opts.distortion).map(|[d, t]| {
            (
                (d * DRIVE_MAX_DB) as f32,
                log_map(t, TONE_HZ.0, TONE_HZ.1) as f32,
            )
        });
        let chorus = take(opts.chorus).map(|[m, d]| (m as f32, (d * CHORUS_MAX_MS) as f32));
        FitFx {
            distortion,
            chorus,
            reverb,
        }
    }

    /// 記述子から [`Self::from_space`] の部分の初期値を決める
    fn initial_guess(d: &SoundDescriptors, opts: &FitOptions) -> Vec<f64> {
        let mut v = Vec::new();
        if opts.reverb {
            // 余韻が長い音はリバーブ多めから
            let wet = if d.envelope.release_ms > 600.0 {
                0.3
            } else {
                0.1
            };
            v.extend([wet, 0.5]);
        }
        if opts.distortion {
            // 倍音の減り方がノコギリ・矩形(約 -6 dB/oct)より緩いか、高い倍音が多いか、ざらついていれば深めから
            let rich = d
                .harmonics
                .as_ref()
                .is_some_and(|h| h.slope_db_per_octave > -5.0 || h.tristimulus[2] > 0.5);
            let drive_db = if rich || d.spectrum.flatness > 0.15 {
                18.0
            } else {
                6.0
            };
            // トーンは、エネルギーの 85% が収まる高さの少し上から
            let tone = (d.spectrum.rolloff_hz as f64 * 1.5).max(1500.0);
            v.extend([drive_db / DRIVE_MAX_DB, inv_log(tone, TONE_HZ.0, TONE_HZ.1)]);
        }
        if opts.chorus {
            // 音程の揺れが少しあるか、スペクトルが揺れていれば多めから。どちらにしても控えめに始める
            let moving = d
                .pitch
                .as_ref()
                .is_some_and(|p| (3.0..40.0).contains(&p.vibrato_depth_cents));
            v.extend([if moving { 0.4 } else { 0.2 }, 2.5 / CHORUS_MAX_MS]);
        }
        v
    }
}

/// 評価回数の目安: 1 秒あたりに鳴らせる目標の長さ(秒)。これと max_seconds・目標の長さから
/// 評価回数の上限を決める(時間では打ち切らないので、同じ入力なら負荷に関係なく同じ結果になる)
const AUDIO_SECONDS_PER_SECOND: f32 = 1200.0;
/// 安全のための時間の上限(max_seconds の何倍まで待つか。遅い機械・高負荷時だけ効く)
const TIME_CAP_FACTOR: f32 = 4.0;

/// 自動合わせの設定。
#[derive(Clone, Copy, Debug)]
pub struct FitOptions {
    /// 候補 1 つあたりの世代数の上限
    pub generations: usize,
    /// 1 世代の候補数
    pub population: usize,
    /// 時間の目安(秒)。評価回数の上限に換算する(実際の時間は機械の速さで前後する)
    pub max_seconds: f32,
    pub seed: u64,
    /// リバーブ(mix / size)も一緒に探す
    pub reverb: bool,
    /// 歪み(drive_db / tone)も一緒に探す
    pub distortion: bool,
    /// コーラス(mix / depth_ms)も一緒に探す
    pub chorus: bool,
}

impl Default for FitOptions {
    fn default() -> Self {
        FitOptions {
            generations: 150,
            population: 16,
            max_seconds: 20.0,
            seed: 1,
            reverb: false,
            distortion: false,
            chorus: false,
        }
    }
}

/// 自動合わせの結果。
#[derive(Clone, Debug)]
pub struct FitResult {
    pub instrument: FitInstrument,
    /// 音源のつまみ(gain_db は含まない。今の値を保つ)
    pub params: ParamMap,
    /// リバーブも探したとき: (mix, size)
    pub reverb: Option<(f32, f32)>,
    /// 歪みも探して、効きがあったとき: (drive_db, tone Hz)
    pub distortion: Option<(f32, f32)>,
    /// コーラスも探して、効きがあったとき: (mix, depth_ms)
    pub chorus: Option<(f32, f32)>,
    pub distance: Distance,
    /// 初期値(記述子からの推定)での距離
    pub initial_distance: Distance,
    /// 試した候補(波形 / 比の出発点)ごとの最良の距離
    pub tried: Vec<(String, f32)>,
    pub evaluations: usize,
    pub seconds: f32,
}

/// 1 位の取り分(0〜1)。2 位との距離の比が 1(拮抗)なら `even`、比が `clear` 以上(1 位が明らかに近い)なら `max`、
/// 間は連続に変わる
fn first_share(first: f64, second: f64, even: f64, max: f64, clear: f64) -> f64 {
    let ratio = second / first.max(1e-6);
    even + (max - even) * ((ratio - 1.0) / (clear - 1.0)).clamp(0.0, 1.0)
}

/// 距離の近い順の候補(波形など)の上位 2 つに配る割合: 拮抗なら 55 / 45、1 位が 1.5 倍以上近ければ 75 / 25
fn variant_share(first: f64, second: f64) -> f64 {
    first_share(first, second, 0.55, 0.75, 1.5)
}

/// 音源どうし(と、絞り込んだ後の候補どうし)に配る割合: 拮抗なら 60 / 40、1 位が 1.4 倍以上近ければ全部
fn focus_share(first: f64, second: f64) -> f64 {
    first_share(first, second, 0.6, 1.0, 1.4)
}

/// 音源を選ぶとき、全部の音源を短く探すのに使う時間の割合。18 種の音で 0.42・0.56 とも比べ、増やしても取り違える音が
/// 入れ替わるだけだった。全体の評価が 7000 回ほど(0.8 秒の音に 5 秒)だと、合うはずの音源をここで落とすことがある
/// (比 2 の FM を subtractive と取り違えた)。既定の 30 秒なら、目標は 3 秒までなので 12000 回以上ある
const SCREENING: f64 = 0.28;

/// 音源の候補(波形・比の出発点・テーブル)1 つと、今までの最良の点
struct Found {
    variant: &'static str,
    x: Vec<f64>,
    /// 目的関数の値(距離 + 範囲の外の罰則)
    value: f64,
    /// 探索した(初期値で比べただけではない)
    searched: bool,
}

/// 音源 1 つの自動合わせの途中(続きから探せる)
struct Search<'a> {
    instrument: FitInstrument,
    opts: FitOptions,
    d: &'a SoundDescriptors,
    target: &'a Features,
    sr: f32,
    f_max: f32,
    len: usize,
    pitch: u8,
    hold: f32,
    /// 距離の近い順
    found: Vec<Found>,
    initial_distance: Distance,
    evaluations: usize,
    /// max_seconds ぶんの評価の回数
    total_evals: f64,
}

/// [`Search::run`] の 1 回ぶんの探し方
struct RunPlan {
    /// 評価の回数(2 つの候補を合わせて)
    evals: f64,
    /// 候補 1 つあたりの世代数の上限(平均)
    generations: usize,
    /// 最初の広がり
    sigma: f64,
    seed: u64,
    /// 1 位の候補の取り分を、2 つの距離から決める
    share: fn(f64, f64) -> f64,
    /// 回数が余ったときに、初期値から探し直す回数の上限
    restarts: usize,
}

/// これより近ければ探し直さない(ほぼ同じ音)
const CLOSE_ENOUGH: f64 = 0.03;

/// 目標の音の用意(1 つの目標に複数の音源を合わせるときは使い回す)
struct Target {
    features: Features,
    len: usize,
    f_max: f32,
}

impl Target {
    fn new(target: &[f32], sr: f32) -> Target {
        let target = trim_onset(target, sr);
        let f_max = (sr / 2.0 * 0.9).min(16_000.0);
        Target {
            features: features(target, sr, f_max),
            len: target.len().max(1),
            f_max,
        }
    }

    /// 時間の目安(秒)→ 評価の回数(目標が長いほど 1 回が重いので減らす)
    fn evals(&self, seconds: f32, sr: f32) -> f64 {
        let target_seconds = (self.len as f32 / sr).max(0.05);
        (seconds * AUDIO_SECONDS_PER_SECOND / target_seconds) as f64
    }
}

impl<'a> Search<'a> {
    /// 候補ごとに、記述子からの初期値で比べる
    fn start(
        target: &'a Target,
        sr: f32,
        pitch: u8,
        hold: f32,
        d: &'a SoundDescriptors,
        instrument: FitInstrument,
        opts: FitOptions,
    ) -> Search<'a> {
        let mut s = Search {
            instrument,
            opts,
            d,
            target: &target.features,
            sr,
            f_max: target.f_max,
            len: target.len,
            pitch,
            hold,
            found: vec![],
            initial_distance: Distance::default(),
            evaluations: 0,
            total_evals: target.evals(opts.max_seconds, sr),
        };
        for (i, variant) in instrument.variants(d).into_iter().enumerate() {
            let x = s.initial(variant);
            let dist = s.eval(&x, variant);
            if i == 0 {
                s.initial_distance = dist;
            }
            s.evaluations += 1;
            s.found.push(Found {
                variant,
                x,
                value: dist.total as f64,
                searched: false,
            });
        }
        s.sort();
        s
    }

    /// 記述子からの初期値(音源のつまみ + エフェクト)
    fn initial(&self, variant: &str) -> Vec<f64> {
        let mut x = self.instrument.initial_guess(self.d, variant);
        x.extend(FitFx::initial_guess(self.d, &self.opts));
        x
    }

    fn sort(&mut self) {
        self.found.sort_by(|a, b| a.value.total_cmp(&b.value));
    }

    /// 今までの最良の距離
    fn best(&self) -> f64 {
        self.found.first().map_or(f64::MAX, |f| f.value)
    }

    fn fx_of(&self, x: &[f64]) -> FitFx {
        FitFx::from_space(&x[self.instrument.dim()..], &self.opts)
    }

    /// 音源を鳴らし、エフェクトを通して、目標と比べる
    fn measure(&self, params: &ParamMap, fx: &FitFx) -> Distance {
        let mut y = render_instrument(
            self.instrument.name(),
            params,
            self.pitch,
            self.hold,
            self.len,
            self.sr,
        );
        fx.apply(&mut y, self.sr);
        distance(
            self.target,
            &features(trim_onset(&y, self.sr), self.sr, self.f_max),
        )
    }

    fn eval(&self, x: &[f64], variant: &str) -> Distance {
        self.measure(&self.instrument.to_params(x, variant), &self.fx_of(x))
    }

    /// 近い 2 つの候補を、それぞれの最良の点から探す。評価の回数・世代の上限・時間の上限は取り分で配る
    /// (世代の平均が `generations`)
    fn run(&mut self, plan: RunPlan) {
        let first = match &self.found[..] {
            [a, b, ..] => (plan.share)(a.value, b.value),
            _ => 1.0,
        };
        for (k, part) in [first, 1.0 - first].into_iter().enumerate() {
            if k >= self.found.len() || part <= 0.02 {
                break;
            }
            let generations = ((plan.generations as f64 * 2.0 * part).round() as usize).max(1);
            let floor = self.opts.population * 5;
            let mut left = ((plan.evals * part) as usize).max(floor);
            let mut start = (self.found[k].x.clone(), plan.sigma);
            for round in 0..=plan.restarts {
                let used = self.descend(
                    k,
                    &start,
                    left,
                    generations,
                    plan.seed.wrapping_add(round as u64),
                );
                left = left.saturating_sub(used);
                // 収まった後に回数が残っていれば、初期値から広めに探し直す(近くの谷にはまっていないか)
                if left < floor * 4 || self.found[k].value < CLOSE_ENOUGH {
                    break;
                }
                start = (self.initial(self.found[k].variant), 0.3);
            }
            self.found[k].searched = true;
        }
        self.sort();
    }

    /// 候補 `k` を CMA-ES で 1 回探し、今までより良ければ替える。使った評価の回数を返す
    fn descend(
        &mut self,
        k: usize,
        (x, sigma): &(Vec<f64>, f64),
        evals: usize,
        generations: usize,
        seed: u64,
    ) -> usize {
        use cmaes::{CMAESOptions, DVector};
        // 範囲外に出た分は罰則(CMA-ES は制約なしなので、0〜1 に引き戻す)
        let penalty = |x: &[f64]| -> f64 {
            x.iter()
                .map(|v| (v - v.clamp(0.0, 1.0)).powi(2))
                .sum::<f64>()
                * 10.0
        };
        let variant = self.found[k].variant;
        let this = &*self;
        let objective = |x: &DVector<f64>| -> f64 {
            this.eval(x.as_slice(), variant).total as f64 + penalty(x.as_slice())
        };
        // 時間の上限は安全のため(ふつうは評価の回数で止まる)
        let share = evals as f64 / self.total_evals.max(1.0);
        let cap = self.opts.max_seconds * TIME_CAP_FACTOR * share.clamp(0.02, 1.0) as f32;
        let mut cma = match CMAESOptions::new(x.clone(), *sigma)
            .population_size(self.opts.population)
            .max_generations(generations)
            .max_function_evals(evals)
            .max_time(std::time::Duration::from_secs_f32(cap))
            .seed(seed)
            .build(objective)
        {
            Ok(c) => c,
            Err(_) => return evals,
        };
        // 既定の rayon の組は全コアを使うので、再生用のコアを空けた専用の組で
        let r = crate::budget::in_rayon_pool(|| cma.run_parallel());
        let used = cma.function_evals();
        drop(cma);
        self.evaluations += used;
        let f = &mut self.found[k];
        if let Some(b) = r.overall_best.filter(|b| b.value < f.value) {
            f.value = b.value;
            f.x = b.point.as_slice().to_vec();
        }
        used
    }

    /// 最良の点を結果にする。歪み・コーラスは、外しても距離がほとんど変わらなければ外す(効いていないものを挿さない)
    fn finish(mut self, started: std::time::Instant) -> FitResult {
        // 探した候補のうちの最良(初期値で比べただけの候補は、探した候補がすべて失敗したときだけ)
        let best = self
            .found
            .iter()
            .find(|f| f.searched)
            .unwrap_or(&self.found[0]);
        let params = self.instrument.to_params(&best.x, best.variant);
        let mut fx = self.fx_of(&best.x);
        let mut distance = self.measure(&params, &fx);
        let without = [
            fx.distortion.map(|_| FitFx {
                distortion: None,
                ..fx
            }),
            fx.chorus.map(|_| FitFx { chorus: None, ..fx }),
        ];
        let mut evaluations = self.evaluations + 1;
        for (i, less) in without.into_iter().enumerate() {
            let Some(mut less) = less else { continue };
            // 歪みを外した後なら、コーラスは歪みなしのまま確かめる
            if i == 1 {
                less.distortion = fx.distortion;
            }
            let d = self.measure(&params, &less);
            evaluations += 1;
            if d.total <= distance.total * FX_WORTH {
                fx = less;
                distance = d;
            }
        }
        self.evaluations = evaluations;
        FitResult {
            instrument: self.instrument,
            params,
            reverb: fx.reverb,
            distortion: fx.distortion,
            chorus: fx.chorus,
            distance,
            initial_distance: self.initial_distance,
            tried: self
                .found
                .iter()
                .filter(|f| f.searched)
                .map(|f| (f.variant.to_owned(), f.value as f32))
                .collect(),
            evaluations: self.evaluations,
            seconds: started.elapsed().as_secs_f32(),
        }
    }
}

/// 歪み・コーラスを外したときの距離が、この倍率までしか増えないなら外す
const FX_WORTH: f32 = 1.02;

/// 目標の音(モノラル、`sr`)に内蔵音源のつまみを合わせる。`pitch` は目標の音の高さ、
/// `hold` は鍵盤を押している秒数、`d` は目標の記述子(初期値に使う)。
pub fn fit_instrument(
    target: &[f32],
    sr: f32,
    pitch: u8,
    hold: f32,
    d: &SoundDescriptors,
    instrument: FitInstrument,
    opts: FitOptions,
) -> FitResult {
    let _job = crate::budget::heavy();
    let started = std::time::Instant::now();
    let target = Target::new(target, sr);
    let mut s = Search::start(&target, sr, pitch, hold, d, instrument, opts);
    s.run(RunPlan {
        evals: target.evals(opts.max_seconds, sr),
        generations: opts.generations,
        sigma: 0.2,
        seed: opts.seed,
        share: variant_share,
        restarts: 0,
    });
    s.finish(started)
}

/// 音源も選びながら合わせる。全部の `instruments` を短く探し(時間の [`SCREENING`])、近い音源に残りを寄せて
/// 続きから探す([`focus_share`]: 拮抗なら 1 位 6 割・2 位 4 割、1 位が明らかに近ければ全部)。
/// `opts.max_seconds` は全体の時間。結果は距離の近い順(続きを探さなかった音源も、短く探した結果を入れる)
pub fn fit_auto(
    target: &[f32],
    sr: f32,
    pitch: u8,
    hold: f32,
    d: &SoundDescriptors,
    instruments: &[FitInstrument],
    opts: FitOptions,
) -> Vec<FitResult> {
    if let [only] = instruments {
        return vec![fit_instrument(target, sr, pitch, hold, d, *only, opts)];
    }
    let _job = crate::budget::heavy();
    let started = std::time::Instant::now();
    let target = Target::new(target, sr);
    let evals = target.evals(opts.max_seconds, sr);
    let mut all: Vec<Search> = instruments
        .iter()
        .map(|&i| {
            let mut s = Search::start(&target, sr, pitch, hold, d, i, opts);
            s.run(RunPlan {
                evals: evals * SCREENING / instruments.len() as f64,
                generations: opts.generations,
                sigma: 0.2,
                seed: opts.seed,
                share: variant_share,
                restarts: 0,
            });
            s
        })
        .collect();
    all.sort_by(|a, b| a.best().total_cmp(&b.best()));
    let first = match &all[..] {
        [a, b, ..] => focus_share(a.best(), b.best()),
        _ => 1.0,
    };
    for (s, part) in all.iter_mut().zip([first, 1.0 - first]) {
        if part > 0.02 {
            // 最良の点の近くから、範囲は最初より狭く
            s.run(RunPlan {
                evals: evals * (1.0 - SCREENING) * part,
                generations: opts.generations,
                sigma: 0.1,
                seed: opts.seed.wrapping_add(1),
                share: focus_share,
                restarts: 2,
            });
        }
    }
    let mut out: Vec<FitResult> = all.into_iter().map(|s| s.finish(started)).collect();
    out.sort_by(|a, b| a.distance.total.total_cmp(&b.distance.total));
    out
}

/// subtractive に合わせる([`fit_instrument`] の短縮形)。
pub fn fit_subtractive(
    target: &[f32],
    sr: f32,
    pitch: u8,
    hold: f32,
    d: &SoundDescriptors,
    opts: FitOptions,
) -> FitResult {
    fit_instrument(target, sr, pitch, hold, d, FitInstrument::Subtractive, opts)
}

// ---- CLAP 音源のつまみの自動合わせ ----

pub use crate::plugin_knobs::{choose_plugin_params, ChosenKnobs, FitProfile, PluginFitParam};

/// CLAP 音源のつまみの自動合わせの結果。
#[derive(Clone, Debug)]
pub struct PluginFit {
    /// つまみの ID と合わせた値(プラグインの単位)
    pub values: Vec<(u32, f64)>,
    pub distance: Distance,
    pub initial_distance: Distance,
    pub evaluations: usize,
    pub seconds: f32,
}

/// 目標の音に、プラグインのつまみ `params` を合わせる(CMA-ES、プラグインは 1 つを持ち回って逐次評価)。
/// `renderer` には合わせる元の状態(プリセット等)を読み込んでおくこと。
#[allow(clippy::too_many_arguments)]
pub fn fit_plugin(
    renderer: &mut crate::plugins::PluginRenderer,
    target: &[f32],
    sr: f32,
    pitch: u8,
    hold: f32,
    params: &[PluginFitParam],
    max_seconds: f32,
    seed: u64,
) -> Result<PluginFit, String> {
    use cmaes::{CMAESOptions, DVector};
    let _job = crate::budget::heavy();
    let started = std::time::Instant::now();
    let target = trim_onset(target, sr);
    let len = target.len().max(1);
    let f_max = (sr / 2.0 * 0.9).min(16_000.0);
    let tf = features(target, sr, f_max);
    let spec = crate::plugins::PresetRenderSpec {
        pitch,
        velocity: 0.8,
        hold: hold as f64,
        total: len as f64 / sr as f64,
        sample_rate: sr as f64,
    };
    let to_values = |x: &[f64]| -> Vec<(u32, f64)> {
        params
            .iter()
            .zip(x)
            .map(|(p, v)| {
                let mut t = v.clamp(0.0, 1.0);
                // 段のあるつまみは、いちばん近い段の値(VST3 は 0〜1 を等分した値なので、整数には丸めない)
                if p.step_count > 0 {
                    t = (t * f64::from(p.step_count)).round() / f64::from(p.step_count);
                }
                let val = p.min + t * (p.max - p.min);
                (
                    p.id,
                    if p.stepped && p.step_count == 0 {
                        val.round()
                    } else {
                        val
                    },
                )
            })
            .collect()
    };
    let mut evaluations = 0usize;
    let mut eval = |x: &[f64]| -> Distance {
        evaluations += 1;
        match renderer.render(&to_values(x), spec) {
            Ok(y) => distance(&tf, &features(trim_onset(&y, sr), sr, f_max)),
            Err(_) => Distance {
                total: 10.0,
                spectral: 10.0,
                envelope: 0.0,
            },
        }
    };
    let init: Vec<f64> = params
        .iter()
        .map(|p| ((p.start - p.min) / (p.max - p.min)).clamp(0.0, 1.0))
        .collect();
    let initial_distance = eval(&init);
    if params.is_empty() {
        return Ok(PluginFit {
            values: vec![],
            distance: initial_distance,
            initial_distance,
            evaluations,
            seconds: started.elapsed().as_secs_f32(),
        });
    }
    let penalty = |x: &[f64]| -> f64 {
        x.iter()
            .map(|v| (v - v.clamp(0.0, 1.0)).powi(2))
            .sum::<f64>()
            * 10.0
    };
    let mut best = (initial_distance.total as f64, init.clone());
    {
        let objective = |x: &DVector<f64>| -> f64 {
            let d = eval(x.as_slice()).total as f64 + penalty(x.as_slice());
            if d < best.0 {
                best = (d, x.as_slice().to_vec());
            }
            d
        };
        let mut cma = CMAESOptions::new(init.clone(), 0.15)
            // つまみが多いほど 1 世代の数を増やす(CMA-ES の目安 4 + 3 ln n)
            .population_size((4 + (3.0 * (params.len() as f64).ln()) as usize).max(10))
            .max_generations(200)
            .max_time(std::time::Duration::from_secs_f32(max_seconds.max(1.0)))
            .seed(seed)
            .build(objective)
            .map_err(|e| format!("{e:?}"))?;
        cma.run();
    }
    let values = to_values(&best.1);
    let distance = eval(&best.1);
    Ok(PluginFit {
        values,
        distance,
        initial_distance,
        evaluations,
        seconds: started.elapsed().as_secs_f32(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn param(pairs: &[(&str, ParamValue)]) -> ParamMap {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect()
    }

    /// 当てはめのテストは 1 つずつ動かす。同じ計算の組を取り合って、安全のための時間の上限
    /// ([`TIME_CAP_FACTOR`])に届くと、評価の回数で区切る「毎回同じ結果」が確かめられない
    fn one_at_a_time() -> std::sync::MutexGuard<'static, ()> {
        static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
        ONE.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    fn reused_reverb_state_sounds_exactly_like_a_fresh_one() {
        let sr = 48_000.0;
        let input: Vec<f32> = (0..24_000)
            .map(|i| (i as f32 * 0.05).sin() * (-(i as f32) / 6000.0).exp())
            .collect();
        // 長い響き → 別の大きさ・別のサンプルレート → 最初と同じ設定、の順に同じスレッドで通す
        for (mix, size, sr) in [
            (0.9f32, 1.0f32, sr),
            (0.3, 0.2, sr),
            (0.5, 0.6, 44_100.0),
            (0.7, 0.9, 96_000.0),
            (0.9, 1.0, sr),
        ] {
            let mut reused = input.clone();
            apply_reverb(&mut reused, mix, size, sr);
            // 新しいスレッドなら状態も新しい
            let mut fresh = input.clone();
            std::thread::scope(|s| {
                s.spawn(|| apply_reverb(&mut fresh, mix, size, sr));
            });
            assert!(reused == fresh, "mix {mix} size {size} {sr}Hz");
            assert!(reused != input);
        }
    }

    #[test]
    fn reused_distortion_and_chorus_states_sound_exactly_like_fresh_ones() {
        let input: Vec<f32> = (0..24_000)
            .map(|i| (i as f32 * 0.05).sin() * (-(i as f32) / 6000.0).exp())
            .collect();
        let run = |x: &mut [f32], a: f32, b: f32, sr: f32| {
            apply_distortion(x, a * 40.0, 500.0 + b * 11_500.0, sr);
            apply_chorus(x, a, b * 8.0, sr);
        };
        for (a, b, sr) in [
            (0.9f32, 1.0f32, 48_000.0f32),
            (0.2, 0.3, 48_000.0),
            (0.5, 0.6, 44_100.0),
            (0.9, 1.0, 48_000.0),
        ] {
            let mut reused = input.clone();
            run(&mut reused, a, b, sr);
            let mut fresh = input.clone();
            std::thread::scope(|s| {
                s.spawn(|| run(&mut fresh, a, b, sr));
            });
            assert!(reused == fresh, "{a} {b} {sr}Hz");
            assert!(reused != input);
        }
    }

    #[test]
    fn the_budget_leans_to_the_clearly_closer_candidate() {
        // 拮抗なら 60 / 40、1.4 倍以上近ければ全部。間は連続で、差が開くほど 1 位へ
        assert!((focus_share(0.5, 0.5) - 0.6).abs() < 1e-9);
        assert_eq!(focus_share(0.5, 0.7001), 1.0);
        assert_eq!(focus_share(0.0, 0.5), 1.0);
        assert!((variant_share(0.4, 0.4) - 0.55).abs() < 1e-9);
        assert!((variant_share(0.4, 4.0) - 0.75).abs() < 1e-9);
        for share in [focus_share, variant_share] {
            let v: Vec<f64> = (0..40).map(|i| share(0.5, 0.5 + 0.01 * i as f64)).collect();
            assert!(v.windows(2).all(|w| w[0] <= w[1] && w[1] - w[0] < 0.05));
        }
    }

    /// 音源・設定を変えて、効果を探す場合と探さない場合を比べる
    fn fit_with_and_without(
        target: &[f32],
        pitch: u8,
        hold: f32,
        fx: FitOptions,
    ) -> (FitResult, FitResult) {
        let sr = 32_000.0;
        let d = crate::timbre::describe(target, sr, None);
        let plain = FitOptions {
            distortion: false,
            chorus: false,
            ..fx
        };
        (
            fit_subtractive(target, sr, pitch, hold, &d, plain),
            fit_subtractive(target, sr, pitch, hold, &d, fx),
        )
    }

    #[test]
    fn distortion_is_found_when_the_target_has_it() {
        let _one = one_at_a_time();
        let sr = 32_000.0;
        // 正弦波を深く歪ませた音(ノコギリ・矩形のフィルタだけでは倍音の並びが合わない)
        let dry = param(&[
            ("waveform", ParamValue::Enum("sine".into())),
            ("cutoff", ParamValue::Float(9000.0)),
            ("decay", ParamValue::Float(0.6)),
            ("sustain", ParamValue::Float(0.3)),
            ("release", ParamValue::Float(0.1)),
        ]);
        let mut target = render_subtractive(&dry, 50, 0.5, (sr * 0.7) as usize, sr);
        apply_distortion(&mut target, 24.0, 2500.0, sr);
        let opts = FitOptions {
            max_seconds: 4.0,
            generations: 60,
            distortion: true,
            ..Default::default()
        };
        let (without, with) = fit_with_and_without(&target, 50, 0.5, opts);
        eprintln!(
            "歪みなし {:?} / あり {:?} {:?}",
            without.distance, with.distance, with.distortion
        );
        assert!(without.distortion.is_none());
        assert!(with.distance.total < without.distance.total * 0.8);
        assert!(with.distortion.is_some_and(|(drive, _)| drive > 8.0));
    }

    #[test]
    fn chorus_is_found_when_the_target_has_it() {
        let _one = one_at_a_time();
        let sr = 32_000.0;
        let dry = param(&[
            ("waveform", ParamValue::Enum("saw".into())),
            ("cutoff", ParamValue::Float(3000.0)),
            ("sustain", ParamValue::Float(0.8)),
            ("release", ParamValue::Float(0.1)),
        ]);
        let mut target = render_subtractive(&dry, 57, 0.9, (sr * 1.1) as usize, sr);
        apply_chorus(&mut target, 0.5, 3.0, sr);
        let opts = FitOptions {
            max_seconds: 5.0,
            generations: 60,
            chorus: true,
            ..Default::default()
        };
        let (without, with) = fit_with_and_without(&target, 57, 0.9, opts);
        eprintln!(
            "コーラスなし {:?} / あり {:?} {:?}",
            without.distance, with.distance, with.chorus
        );
        assert!(without.chorus.is_none());
        assert!(with.distance.total < without.distance.total * 0.8);
        assert!(with.chorus.is_some_and(|(mix, _)| mix > 0.15));
    }

    #[test]
    fn auto_screens_every_instrument_and_spends_the_rest_on_the_closest() {
        let _one = one_at_a_time();
        let sr = 32_000.0;
        let ep = param(&[
            ("ratio", ParamValue::Float(2.0)),
            ("index", ParamValue::Float(3.0)),
            ("index_decay", ParamValue::Float(0.4)),
            ("index_sustain", ParamValue::Float(0.2)),
            ("decay", ParamValue::Float(0.8)),
            ("sustain", ParamValue::Float(0.2)),
            ("release", ParamValue::Float(0.2)),
        ]);
        let target = render_instrument("fm", &ep, 60, 0.35, (sr * 0.5) as usize, sr);
        let d = crate::timbre::describe(&target, sr, None);
        let opts = FitOptions {
            // 0.5 秒の音で評価 14400 回
            max_seconds: 6.0,
            ..Default::default()
        };
        let all = [
            FitInstrument::Subtractive,
            FitInstrument::Fm,
            FitInstrument::Wavetable,
        ];
        let a = fit_auto(&target, sr, 60, 0.35, &d, &all, opts);
        let evals: Vec<usize> = a.iter().map(|r| r.evaluations).collect();
        eprintln!(
            "{:?} {evals:?}",
            a.iter()
                .map(|r| (r.instrument.name(), r.distance.total))
                .collect::<Vec<_>>()
        );
        assert_eq!(a.len(), 3);
        assert_eq!(a[0].instrument, FitInstrument::Fm);
        assert!(a
            .windows(2)
            .all(|w| w[0].distance.total <= w[1].distance.total));
        // 残りの時間は選んだ音源に寄る。全体の回数は時間の目安(評価回数)に収まる
        assert!(evals[0] > evals[1] + evals[2], "{evals:?}");
        let budget = opts.max_seconds * AUDIO_SECONDS_PER_SECOND / 0.5;
        assert!(
            (evals.iter().sum::<usize>() as f32) < budget * 1.1,
            "{evals:?} / {budget}"
        );
        // 時間を等分して 1 つずつ合わせるより近い
        let even = fit_instrument(
            &target,
            sr,
            60,
            0.35,
            &d,
            FitInstrument::Fm,
            FitOptions {
                max_seconds: opts.max_seconds / 3.0,
                ..opts
            },
        );
        eprintln!(
            "等分 {:.4} / 2 段階 {:.4}",
            even.distance.total, a[0].distance.total
        );
        assert!(a[0].distance.total <= even.distance.total * 1.02);
        // 同じ入力なら同じ結果
        let b = fit_auto(&target, sr, 60, 0.35, &d, &all, opts);
        assert_eq!(a[0].params, b[0].params);
        assert_eq!(evals, b.iter().map(|r| r.evaluations).collect::<Vec<_>>());
        // 候補が 1 つなら、その音源だけに合わせるのと同じ
        let one = fit_auto(&target, sr, 60, 0.35, &d, &all[1..2], opts);
        let direct = fit_instrument(&target, sr, 60, 0.35, &d, FitInstrument::Fm, opts);
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].params, direct.params);
    }

    #[test]
    fn distance_is_zero_for_same_and_grows_with_difference() {
        let sr = 32_000.0;
        let base = param(&[("waveform", ParamValue::Enum("saw".into()))]);
        let a = render_subtractive(&base, 57, 0.6, 32_000, sr);
        let same = compare(&a, sr, &a, sr);
        assert!(same.total < 1e-4, "{same:?}");
        let mut dark = base.clone();
        dark.insert("cutoff".into(), ParamValue::Float(400.0));
        let b = render_subtractive(&dark, 57, 0.6, 32_000, sr);
        let mut slow = base.clone();
        slow.insert("attack".into(), ParamValue::Float(0.5));
        let c = render_subtractive(&slow, 57, 0.6, 32_000, sr);
        let d_dark = compare(&a, sr, &b, sr);
        let d_slow = compare(&a, sr, &c, sr);
        assert!(d_dark.spectral > 0.2, "{d_dark:?}");
        assert!(d_slow.envelope > d_dark.envelope, "{d_slow:?} {d_dark:?}");
        // サンプルレートが違っても同じ音なら近い
        let a48 = render_subtractive(&base, 57, 0.6, 48_000, 48_000.0);
        let x = compare(&a, sr, &a48, 48_000.0);
        assert!(x.total < d_dark.total * 0.5, "{x:?} vs {d_dark:?}");
    }

    #[test]
    fn summary_ranks_similar_sounds_closer() {
        let sr = 48_000.0;
        let p = |w: &str, cutoff: f64, attack: f64| {
            param(&[
                ("waveform", ParamValue::Enum(w.into())),
                ("cutoff", ParamValue::Float(cutoff)),
                ("attack", ParamValue::Float(attack)),
            ])
        };
        let a = summary(
            &render_subtractive(&p("saw", 3000.0, 0.005), 60, 1.0, 96_000, sr),
            sr,
        );
        let near = summary(
            &render_subtractive(&p("saw", 2500.0, 0.01), 60, 1.0, 96_000, sr),
            sr,
        );
        let far = summary(
            &render_subtractive(&p("sine", 300.0, 0.8), 60, 1.0, 96_000, sr),
            sr,
        );
        assert_eq!(a.len(), SUMMARY_LEN);
        assert!(summary_distance(&a, &a) < 1e-6);
        assert!(summary_distance(&a, &near) < summary_distance(&a, &far));
    }

    #[test]
    fn fm_fits_a_bell_better_than_subtractive() {
        let _one = one_at_a_time();
        // 目標: 非整数比の FM ベル(減衰し続ける)
        let sr = 32_000.0;
        let bell = param(&[
            ("ratio", ParamValue::Float(3.5)),
            ("index", ParamValue::Float(5.0)),
            ("index_decay", ParamValue::Float(0.6)),
            ("index_sustain", ParamValue::Float(0.1)),
            ("attack", ParamValue::Float(0.002)),
            ("decay", ParamValue::Float(1.5)),
            ("sustain", ParamValue::Float(0.0)),
            ("release", ParamValue::Float(1.0)),
        ]);
        let target = render_instrument("fm", &bell, 69, 1.2, (sr * 1.2) as usize, sr);
        let d = crate::timbre::describe(&target, sr, None);
        let opts = FitOptions {
            max_seconds: 16.0,
            ..Default::default()
        };
        let fm = fit_instrument(&target, sr, 69, 1.2, &d, FitInstrument::Fm, opts);
        let sub = fit_instrument(&target, sr, 69, 1.2, &d, FitInstrument::Subtractive, opts);
        eprintln!(
            "fm {:?} ({:?}) / subtractive {:?}",
            fm.distance,
            fm.params.get("ratio"),
            sub.distance
        );
        assert!(
            fm.distance.total < sub.distance.total,
            "ベルは fm の方が近い"
        );
        assert!(fm.distance.total < 0.3, "{:?}", fm.distance);
    }

    #[test]
    fn reverb_is_found_when_the_target_has_it() {
        let _one = one_at_a_time();
        let sr = 32_000.0;
        let dry = param(&[
            ("waveform", ParamValue::Enum("saw".into())),
            ("cutoff", ParamValue::Float(2000.0)),
            ("decay", ParamValue::Float(0.2)),
            ("sustain", ParamValue::Float(0.0)),
            ("release", ParamValue::Float(0.1)),
        ]);
        let mut target = render_subtractive(&dry, 57, 0.3, (sr * 1.5) as usize, sr);
        apply_reverb(&mut target, 0.5, 0.8, sr);
        let d = crate::timbre::describe(&target, sr, None);
        let opts = FitOptions {
            max_seconds: 10.0,
            ..Default::default()
        };
        let without = fit_subtractive(&target, sr, 57, 0.3, &d, opts);
        let with = fit_subtractive(
            &target,
            sr,
            57,
            0.3,
            &d,
            FitOptions {
                reverb: true,
                ..opts
            },
        );
        eprintln!(
            "リバーブなし {:?} / あり {:?} {:?}",
            without.distance, with.distance, with.reverb
        );
        assert!(with.distance.total < without.distance.total);
        assert!(with.reverb.is_some_and(|(mix, _)| mix > 0.15));
    }

    #[test]
    fn fit_recovers_a_known_patch() {
        let _one = one_at_a_time();
        // 目標: 暗めの矩形波のプラック(フィルタエンベロープ付き)
        let sr = 32_000.0;
        let target_params = param(&[
            ("waveform", ParamValue::Enum("square".into())),
            ("cutoff", ParamValue::Float(900.0)),
            ("resonance", ParamValue::Float(0.3)),
            ("attack", ParamValue::Float(0.002)),
            ("decay", ParamValue::Float(0.35)),
            ("sustain", ParamValue::Float(0.1)),
            ("release", ParamValue::Float(0.2)),
            ("filter_env", ParamValue::Float(0.6)),
        ]);
        let target = render_subtractive(&target_params, 52, 0.5, (sr * 1.2) as usize, sr);
        let d = crate::timbre::describe(&target, sr, None);
        let r = fit_subtractive(
            &target,
            sr,
            52,
            0.5,
            &d,
            FitOptions {
                max_seconds: 30.0,
                ..Default::default()
            },
        );
        eprintln!(
            "{:?} → {:?}、{} 回、{:.1} 秒、{:?}\n{:?}",
            r.initial_distance, r.distance, r.evaluations, r.seconds, r.tried, r.params
        );
        assert!(r.distance.total < r.initial_distance.total * 0.6);
        assert!(r.distance.total < 0.25, "{:?}", r.distance);
    }

    #[test]
    fn wavetable_fit_recovers_a_vocal_patch_and_is_deterministic() {
        let _one = one_at_a_time();
        let sr = 32_000.0;
        let target_params = param(&[
            ("table", ParamValue::Enum("vocal".into())),
            ("position", ParamValue::Float(0.6)),
            ("attack", ParamValue::Float(0.02)),
            ("decay", ParamValue::Float(0.5)),
            ("sustain", ParamValue::Float(0.7)),
            ("release", ParamValue::Float(0.3)),
        ]);
        let target = render_instrument(
            "wavetable",
            &target_params,
            48,
            0.6,
            (sr * 1.0) as usize,
            sr,
        );
        let d = crate::timbre::describe(&target, sr, None);
        let opts = FitOptions {
            max_seconds: 6.0,
            ..Default::default()
        };
        let a = fit_instrument(&target, sr, 48, 0.6, &d, FitInstrument::Wavetable, opts);
        eprintln!(
            "{:?} → {:?}、{} 回、{:.1} 秒、{:?}\n{:?}",
            a.initial_distance, a.distance, a.evaluations, a.seconds, a.tried, a.params
        );
        assert_eq!(
            a.params.get("table"),
            Some(&ParamValue::Enum("vocal".into()))
        );
        assert!(a.distance.total < 0.2, "{:?}", a.distance);
        // 評価回数で区切るので、もう一度やっても同じ結果
        let b = fit_instrument(&target, sr, 48, 0.6, &d, FitInstrument::Wavetable, opts);
        assert_eq!(a.params, b.params);
        assert_eq!(a.evaluations, b.evaluations);
    }

    // ---- プラグインのつまみの選び方 ----

    /// `名前` か `所属|名前` の並びから、つまみの表を作る(ID は並び順)
    fn table(names: &[&str]) -> Vec<(glaux_clap::ParamInfo, f64)> {
        let info = |(id, n): (usize, &&str)| {
            let (module, name) = n.split_once('|').unwrap_or(("", n));
            let p = glaux_clap::ParamInfo {
                id: id as u32,
                name: name.into(),
                module: module.into(),
                min: 0.0,
                max: 1.0,
                default: 0.5,
                stepped: false,
                step_count: 0,
                automatable: true,
                modulatable: false,
                per_note: false,
                hidden: false,
                readonly: false,
            };
            (p, 0.5)
        };
        names.iter().enumerate().map(info).collect()
    }

    fn pick(names: &[&str], profile: FitProfile) -> Vec<String> {
        let got = choose_plugin_params(&table(names), &[], Some(profile), None);
        assert_eq!((got.profile, got.auto), (Some(profile), false));
        got.params.into_iter().map(|p| p.name).collect()
    }

    #[track_caller]
    fn has_all(got: &[String], want: &[&str]) {
        for w in want {
            assert!(got.iter().any(|g| g == w), "{w} が無い: {got:?}");
        }
    }

    const VITAL: &[&str] = &[
        "bypass",
        "volume",
        "polyphony",
        "pitch_bend_range",
        "macro_control_1",
        "chorus_dry_wet",
        "compressor_attack",
        "compressor_mix",
        "delay_dry_wet",
        "delay_feedback",
        "delay_filter_cutoff",
        "distortion_filter_cutoff",
        "distortion_drive",
        "distortion_mix",
        "env_1_delay",
        "env_1_attack_power",
        "env_1_attack",
        "env_1_decay",
        "env_1_sustain",
        "env_1_release",
        "env_2_attack",
        "env_2_decay",
        "env_2_sustain",
        "env_2_release",
        "filter_1_model",
        "filter_1_on",
        "filter_1_cutoff",
        "filter_1_resonance",
        "filter_1_drive",
        "filter_2_cutoff",
        "lfo_1_frequency",
        "lfo_1_phase",
        "modulation_1_amount",
        "osc_1_on",
        "osc_1_level",
        "osc_1_transpose",
        "osc_1_wave_frame",
        "osc_1_distortion_type",
        "osc_1_distortion_amount",
        "osc_1_spectral_morph_amount",
        "osc_1_unison_voices",
        "osc_1_unison_detune",
        "osc_1_unison_blend",
        "osc_1_stereo_spread",
        "osc_2_level",
        "osc_2_transpose",
        "osc_2_tune",
        "osc_2_wave_frame",
        "phaser_dry_wet",
        "reverb_decay_time",
        "reverb_dry_wet",
    ];

    const SERUM: &[&str] = &[
        "MasterVol",
        "A Vol",
        "A Octave",
        "A UniDet",
        "A UniBlend",
        "A Unison",
        "A WTPos",
        "A Warp",
        "A WarpMenu",
        "B Vol",
        "B Octave",
        "B Fine",
        "B UniDet",
        "B WT Pos",
        "Sub Osc Level",
        "Noise Level",
        "Fil Type",
        "Fil Cutoff",
        "Fil Reso",
        "Fil Driv",
        "Fil Mix",
        "Env1 Atk",
        "Env1 Hold",
        "Env1 Dec",
        "Env1 Sus",
        "Env1 Rel",
        "Env2 Atk",
        "Env2 Dec",
        "Env2 Sus",
        "Env2 Rel",
        "LFO1 Rate",
        "LFO2 Rate",
        "Dist Drive",
        "Dist Wet",
        "Hyper Mix",
        "VerbWet",
        "Dly_Wet",
        "Macro 1",
        "Mast.Tun",
    ];

    const SURGE: &[&str] = &[
        "/Macros/|M1: -",
        "/Global & FX/|Global Volume",
        "/Global & FX/|FX A1 Param 1",
        "/A Common/|A Volume",
        "/A Common/|A FM Depth",
        "/A Common/|A Waveshaper Drive",
        "/A Common/|A Link Resonance",
        "/A Oscillators/|A Osc 1 Pitch",
        "/A Oscillators/|A Osc 1 Shape",
        "/A Oscillators/|A Osc 1 Sub Mix",
        "/A Oscillators/|A Osc 1 Sync",
        "/A Oscillators/|A Osc 1 Unison Detune",
        "/A Oscillators/|A Osc 1 Unison Voices",
        "/A Oscillators/|A Osc 2 Octave",
        "/A Oscillators/|A Osc 2 Shape",
        "/A Mixer/|A Osc 1 Mute",
        "/A Mixer/|A Osc 2 Volume",
        "/A Filters/|A Filter 1 Type",
        "/A Filters/|A Filter 1 Subtype",
        "/A Filters/|A Filter 1 Cutoff",
        "/A Filters/|A Filter 1 Resonance",
        "/A Filters/|A Filter 1 FEG Mod Amount",
        "/A Filters/|A Filter 1 Keytrack",
        "/A Filters/|A Filter 2 Cutoff",
        "/A Envelopes/|A Amp EG Attack Shape",
        "/A Envelopes/|A Amp EG Attack",
        "/A Envelopes/|A Amp EG Decay",
        "/A Envelopes/|A Amp EG Sustain",
        "/A Envelopes/|A Amp EG Release",
        "/A Envelopes/|A Filter EG Attack",
        "/A Envelopes/|A Filter EG Decay",
        "/A Envelopes/|A Filter EG Sustain",
        "/A LFOs/|A LFO 1 Rate",
        "/A LFOs/|A LFO 1 Amplitude",
        "/A LFOs/|A LFO 1 Attack",
        "/B Common/|B Volume",
        "/B Filters/|B Filter 1 Cutoff",
    ];

    /// 名前に「鳴らさない・全体・名前の無いマクロ」のつまみが混ざらない
    const NEVER: [&str; 12] = [
        "bypass",
        "volume",
        "polyphony",
        "pitch_bend_range",
        "macro_control_1",
        "MasterVol",
        "Macro 1",
        "Mast.Tun",
        "Macros / M1: -",
        "Global & FX / Global Volume",
        "A Common / A Link Resonance",
        "A Mixer / A Osc 1 Mute",
    ];

    #[test]
    fn vital_style_names_are_understood_by_every_profile() {
        has_all(
            &pick(VITAL, FitProfile::EdmBass),
            &[
                "osc_1_wave_frame",
                "osc_1_distortion_amount",
                "osc_1_spectral_morph_amount",
                "filter_1_cutoff",
                "filter_1_resonance",
                "filter_1_drive",
                "filter_1_model",
                "distortion_drive",
                "distortion_mix",
                "osc_1_unison_voices",
                "osc_1_unison_detune",
                "lfo_1_frequency",
                "env_1_attack",
                "env_1_decay",
                "env_2_decay",
            ],
        );
        has_all(
            &pick(VITAL, FitProfile::Lead),
            &[
                "osc_1_unison_blend",
                "osc_2_level",
                "osc_2_tune",
                "osc_2_transpose",
                "distortion_mix",
                "chorus_dry_wet",
                "reverb_dry_wet",
            ],
        );
        has_all(
            &pick(VITAL, FitProfile::Pad),
            &[
                "env_1_attack",
                "env_1_release",
                "env_1_sustain",
                "osc_1_stereo_spread",
                "phaser_dry_wet",
                "chorus_dry_wet",
                "reverb_dry_wet",
            ],
        );
        has_all(
            &pick(VITAL, FitProfile::Pluck),
            &[
                "env_1_decay",
                "env_1_sustain",
                "env_2_decay",
                "env_2_sustain",
                "osc_1_wave_frame",
                "delay_dry_wet",
            ],
        );
    }

    #[test]
    fn serum_style_names_are_understood_by_every_profile() {
        let bass = pick(SERUM, FitProfile::EdmBass);
        has_all(
            &bass,
            &[
                "A WTPos",
                "A Warp",
                "Fil Cutoff",
                "Fil Reso",
                "Fil Driv",
                "Fil Type",
                "Dist Drive",
                "Dist Wet",
                "Sub Osc Level",
                "A Unison",
                "A UniDet",
                "LFO1 Rate",
                "Env1 Dec",
            ],
        );
        assert!(!bass.iter().any(|n| n == "A WarpMenu"), "{bass:?}");
        has_all(
            &pick(SERUM, FitProfile::Lead),
            &[
                "A UniBlend",
                "B Vol",
                "B Fine",
                "B Octave",
                "Hyper Mix",
                "VerbWet",
            ],
        );
        has_all(&pick(SERUM, FitProfile::Pad), &["Env1 Atk", "Env1 Rel"]);
        has_all(
            &pick(SERUM, FitProfile::Pluck),
            &["Env1 Dec", "Env1 Sus", "Env2 Dec", "Env2 Sus", "Dly_Wet"],
        );
    }

    #[test]
    fn surge_style_names_are_understood_by_every_profile() {
        has_all(
            &pick(SURGE, FitProfile::EdmBass),
            &[
                "A Oscillators / A Osc 1 Shape",
                "A Oscillators / A Osc 1 Sync",
                "A Common / A FM Depth",
                "A Oscillators / A Osc 1 Sub Mix",
                "A Filters / A Filter 1 Cutoff",
                "A Filters / A Filter 1 Type",
                "A Common / A Waveshaper Drive",
                "A LFOs / A LFO 1 Rate",
                "A LFOs / A LFO 1 Amplitude",
                "A Envelopes / A Amp EG Attack",
            ],
        );
        has_all(
            &pick(SURGE, FitProfile::Lead),
            &[
                "A Filters / A Filter 1 FEG Mod Amount",
                "A Mixer / A Osc 2 Volume",
                "A Oscillators / A Osc 2 Octave",
            ],
        );
        has_all(
            &pick(SURGE, FitProfile::Pluck),
            &[
                "A Envelopes / A Filter EG Decay",
                "A Envelopes / A Filter EG Sustain",
            ],
        );
    }

    #[test]
    fn plugins_that_group_their_knobs_by_module_work_too() {
        // Phase Plant 風(所属に種類と番号)・Sylenth1 風(つながった名前)
        let phase_plant = &[
            "Reverb 1|Mix",
            "LFO 1|Rate",
            "Analog Osc 1|Level",
            "Wavetable Osc 1|Frame",
            "Filter 1|Cutoff",
            "Filter 1|Resonance",
            "Distortion 1|Drive",
            "Amp Envelope|Attack",
            "Amp Envelope|Decay",
        ];
        has_all(
            &pick(phase_plant, FitProfile::EdmBass),
            &[
                "Wavetable Osc 1 / Frame",
                "Filter 1 / Cutoff",
                "Distortion 1 / Drive",
                "LFO 1 / Rate",
                "Amp Envelope / Attack",
            ],
        );
        let sylenth = &[
            "AmpEnv A Attack",
            "FilterA Cutoff",
            "FilterA Reso",
            "Distort Amount",
        ];
        has_all(&pick(sylenth, FitProfile::EdmBass), sylenth);
    }

    #[test]
    fn effect_style_names_and_the_fx_profile() {
        let fx = &[
            "Bypass",
            "Output Gain",
            "Threshold",
            "Ratio",
            "Drive",
            "Dry/Wet",
            "Feedback",
            "Room Size",
            "Mod Depth",
            "Mod Rate",
            "Cutoff Freq",
            "Resonance",
        ];
        has_all(&pick(fx, FitProfile::Fx), &fx[2..]);
        // エフェクトの表なら、自動でも fx になる
        let auto = choose_plugin_params(&table(fx), &[], None, None);
        assert_eq!((auto.profile, auto.auto), (Some(FitProfile::Fx), true));
        // シンセの中のエフェクトの段
        has_all(
            &pick(VITAL, FitProfile::Fx),
            &[
                "distortion_drive",
                "distortion_mix",
                "delay_feedback",
                "filter_1_cutoff",
                "reverb_dry_wet",
            ],
        );
    }

    #[test]
    fn knobs_are_unique_and_never_include_global_ones() {
        for names in [VITAL, SERUM, SURGE] {
            for p in FitProfile::ALL {
                let got = pick(names, p);
                let mut ids = got.clone();
                ids.sort();
                ids.dedup();
                assert_eq!(ids.len(), got.len(), "{p:?}: {got:?}");
                assert!((4..=18).contains(&got.len()), "{p:?}: {got:?}");
                for n in NEVER {
                    assert!(!got.iter().any(|g| g == n), "{p:?} に {n}: {got:?}");
                }
            }
        }
    }

    #[test]
    fn wanted_words_choose_exactly_those_knobs() {
        let ask = |names: &[&str], w: &[&str]| -> Vec<String> {
            let w: Vec<String> = w.iter().map(|s| s.to_string()).collect();
            let got = choose_plugin_params(&table(names), &w, Some(FitProfile::Pad), None);
            assert_eq!(got.profile, None, "名前の指定が先");
            got.params.into_iter().map(|p| p.name).collect()
        };
        assert_eq!(
            ask(
                SURGE,
                &["cutoff", "amp eg attack", "lfo 1 rate", "osc 1 shape"]
            ),
            [
                "A Filters / A Filter 1 Cutoff",
                "A Envelopes / A Amp EG Attack",
                "A LFOs / A LFO 1 Rate",
                "A Oscillators / A Osc 1 Shape",
            ]
        );
        // 略語や区切りの違いを越えて当たる
        assert_eq!(
            ask(
                SERUM,
                &["filter cutoff", "wavetable position", "env 1 decay"]
            ),
            ["Fil Cutoff", "A WTPos", "Env1 Dec"]
        );
        // ふだん外すものも、名指しなら動かす
        assert_eq!(
            ask(VITAL, &["macro", "polyphony"]),
            ["macro_control_1", "polyphony"]
        );
        assert!(ask(VITAL, &["no such knob"]).is_empty());
    }

    #[test]
    fn the_profile_name_is_checked() {
        for p in FitProfile::ALL {
            assert_eq!(FitProfile::parse(p.name()), Ok(Some(p)));
        }
        assert_eq!(FitProfile::parse("auto"), Ok(None));
        assert!(FitProfile::parse("bass").unwrap_err().contains("edm_bass"));
    }

    /// 自動の選び分け: 低いワブル・伸びる中高域・ゆっくり立ち上がる音・減衰する音
    #[test]
    fn auto_reads_the_role_from_the_target_sound() {
        let sr = 44_100.0f32;
        // ノコギリ波(倍音の数で明るさを変える)に音量の形を付ける
        let sound = |hz: f32, amp: &dyn Fn(f32) -> f32, bright: &dyn Fn(f32) -> f32| {
            (0..(sr * 2.0) as usize)
                .map(|i| {
                    let t = i as f32 / sr;
                    let top = bright(t);
                    let s: f32 = (1..60)
                        .map(|k| k as f32)
                        .filter(|k| k * hz < 12_000.0)
                        .map(|k| {
                            (std::f32::consts::TAU * hz * k * t).sin()
                                / k
                                / (1.0 + (k * hz / top).powi(4))
                        })
                        .sum();
                    0.3 * s * amp(t)
                })
                .collect::<Vec<f32>>()
        };
        let hold = |t: f32| (t / 0.005).min(1.0) * ((2.0 - t) / 0.05).clamp(0.0, 1.0);
        let still = |_: f32| 4000.0;
        let auto = |x: &[f32]| {
            let d = crate::timbre::describe(x, sr, None);
            let got = choose_plugin_params(&table(VITAL), &[], None, Some(&d));
            assert!(got.auto && got.params.len() <= 14);
            let names: Vec<String> = got.params.into_iter().map(|p| p.name).collect();
            (got.profile.unwrap(), names)
        };
        let lfo = |n: &[String]| n.iter().any(|n| n.starts_with("lfo"));

        let (p, n) = auto(&sound(55.0, &hold, &still));
        assert_eq!(p, FitProfile::EdmBass);
        assert!(!lfo(&n), "動きの無い音では LFO を後回しにする: {n:?}");
        for hz in [1.5, 3.0, 6.0] {
            let wobble =
                |t: f32| 150.0 * 30f32.powf(0.5 - 0.5 * (std::f32::consts::TAU * hz * t).cos());
            let (p, n) = auto(&sound(55.0, &hold, &wobble));
            assert_eq!(p, FitProfile::EdmBass);
            assert!(lfo(&n), "{hz}Hz のワブルでは LFO も動かす: {n:?}");
        }
        assert_eq!(auto(&sound(440.0, &hold, &still)).0, FitProfile::Lead);
        let slow = |t: f32| (t / 0.6).min(1.0) * ((2.0 - t) / 0.4).clamp(0.0, 1.0);
        assert_eq!(auto(&sound(330.0, &slow, &still)).0, FitProfile::Pad);
        let fade = |t: f32| (t / 0.003).min(1.0) * (-t * 5.0).exp();
        assert_eq!(auto(&sound(440.0, &fade, &still)).0, FitProfile::Pluck);
    }
}
