//! 金属・胴鳴りのレゾネーター(`resonator`)。打撃・雑音・歪んだシンセを通すと、鉄骨・鉄板・パイプが鳴ったような
//! 音の高さのある響きが付く。
//!
//! 短い遅延線(コムフィルタ)を 4 本並べ、それぞれが別の高さ(モード)で鳴る。1 本目が `freq_hz`、残りは
//! `inharmonic` 0 で整数倍(1・2・3・4 = 弦・パイプ)、1 で鉄板・金属の棒の比(1・1.59・2.14・2.76)に置き、
//! 間はその中間。帰還の中に 1 次のローパス(`damping_hz`。高い成分から先に消える)と、振幅を 1 に収める
//! なめらかな飽和を入れてあるので、`decay` を上げきっても発散しない。
//!
//! 遅延線は呼ぶ側が渡す(ほかのディレイ系と共用のバッファ。長さは [`ResonatorParams::buf_len`])。
//! オーディオスレッドではアロケーションしない。

use crate::effects::{smooth_coef, Smoothed, SvfCoeffs, SvfState};
use crate::modfx::{f, fs, get};
use glaux_core::{ParamMap, ParamSpec};

/// 並べる遅延線(モード)の数(1ch あたり)
const MODES: usize = 4;
/// 整数倍の並び(弦・パイプ)と、金属の板・棒の並び
const HARMONIC: [f32; MODES] = [1.0, 2.0, 3.0, 4.0];
const METAL: [f32; MODES] = [1.0, 1.59, 2.14, 2.76];
/// モードごとの大きさ(高いモードほど控えめに)
const LEVELS: [f32; MODES] = [1.0, 0.85, 0.75, 0.65];
/// 左右に振る向き(L から見て)と、左右でずらす音程の割合(stereo 1 のとき。約 ±7 セント)
const SIDES: [f32; MODES] = [1.0, -1.0, 1.0, -1.0];
const DETUNE: f32 = 0.004;
/// いちばん低い基本の周波数(遅延線の長さを決める)
const MIN_HZ: f32 = 30.0;
/// 帰還の上限(これ以上は止まらなくなる)
pub(crate) const MAX_DECAY: f32 = 0.985;

pub static RESONATOR_SPECS: &[ParamSpec] = &[
    fs("freq_hz", "基本の高さ", Some("Hz"), 30.0, 2000.0, 120.0, 0.4, "いちばん低い響きの高さ。60〜180 で重い鉄骨・大きな鉄板、300〜800 でパイプ・工具、1000 以上で小さな金属片。曲の主音の高さに合わせると音程のある打撃になる。"),
    f("inharmonic", "金属らしさ", None, 0.0, 1.0, 0.6, "響きの並び方。0 は整数倍(弦・パイプのように音程がはっきり)、0.3〜0.8 で鉄板・金属の棒のような割り切れない並び、1 で最も不協和。"),
    f("decay", "余韻", None, 0.0, MAX_DECAY as f64, 0.9, "響きの長さ。0.7 で短い「コン」、0.9 で「カーン」、0.97 以上で長く鳴り続ける。低い freq_hz ほど同じ値でも長い。"),
    fs("damping_hz", "高域の減衰", Some("Hz"), 500.0, 16000.0, 5000.0, 0.4, "高い成分が消える速さ。1000〜3000 で重く鈍い鉄、8000 以上で鋭く明るい金属。"),
    f("stereo", "左右の広がり", None, 0.0, 1.0, 0.4, "響きを左右に振り分け、わずかに音程をずらす量。0 で左右同じ(低い打撃・モノで聴く音に)。"),
    f("mix", "ミックス", None, 0.0, 1.0, 0.5, "原音と響きの割合。打撃の芯を残すなら 0.3〜0.6、響きだけなら 1。"),
    f("gain_db", "出力", Some("dB"), -24.0, 12.0, 0.0, "掛けた後の音量。鳴っている高さと合うと大きくなるので、check_distortion の peak_db を見て決める。"),
];

pub fn catalog() -> crate::params::InstrumentInfo {
    crate::params::InstrumentInfo {
        name: "resonator",
        description:
            "金属のレゾネーター。打撃・雑音・歪んだシンセを、鉄骨・鉄板・パイプが鳴ったような響きに変える\
            (4 本の共振。inharmonic で割り切れない金属の並びに)。インダストリアルの打撃・スクレープ・クラングの胴鳴りに。\
            不要な鳴きを抑える resonance(共鳴抑制)とは逆の働き。",
        params: RESONATOR_SPECS,
        articulations: &[],
    }
}

/// つまみの生の値
#[derive(Clone, Copy, Debug, PartialEq)]
struct Raw {
    freq_hz: f32,
    inharmonic: f32,
    decay: f32,
    damping_hz: f32,
    stereo: f32,
    mix: f32,
    gain_db: f32,
    sample_rate: f32,
}

/// 焼き込み済みの値
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResonatorParams {
    /// 遅延(サンプル。左右 × モード。ローパスの遅れを差し引いてあるので、鳴る高さは狙いどおり)
    delay: [[f32; MODES]; 2],
    /// 響きの大きさ(左右 × モード。余韻の長さで音量が変わらないようにそろえてある)
    gain: [[f32; MODES]; 2],
    decay: f32,
    /// 帰還のローパス(1 サンプルで近づく割合)
    damp: f32,
    /// 遅延線へ入れる前のハイパス(コムは直流でも鳴るので、基本の高さより下を落とす)
    hp: SvfCoeffs,
    mix: f32,
    smooth: f32,
    /// 遅延線 1 本の長さ(2 のべき乗)
    len: u32,
    raw: Raw,
}

impl ResonatorParams {
    pub fn from_map(map: &ParamMap, sample_rate: f32) -> Self {
        let g = |name: &str| get(map, RESONATOR_SPECS, name);
        Self::new(Raw {
            freq_hz: g("freq_hz"),
            inharmonic: g("inharmonic"),
            decay: g("decay"),
            damping_hz: g("damping_hz"),
            stereo: g("stereo"),
            mix: g("mix"),
            gain_db: g("gain_db"),
            sample_rate,
        })
    }

    fn new(raw: Raw) -> Self {
        let tau = std::f32::consts::TAU;
        let sr = raw.sample_rate.max(8000.0);
        let freq = raw.freq_hz.clamp(MIN_HZ, 2000.0);
        let inh = raw.inharmonic.clamp(0.0, 1.0);
        let decay = raw.decay.clamp(0.0, MAX_DECAY);
        let stereo = raw.stereo.clamp(0.0, 1.0);
        let len = Self::line_len(sr);
        let a = (-tau * raw.damping_hz.clamp(500.0, 16_000.0).min(sr * 0.45) / sr).exp();
        // 雑音を通したときの大きさが余韻の長さで変わらないように(コム 1 本の利得は 1/√(1−g²))。
        // 飽和で帰還が 1 に収まるので、余韻を伸ばすほど出力の上限は下がる
        let norm = (1.0 - decay * decay).sqrt()
            * 0.5
            * 10.0_f32.powf(raw.gain_db.clamp(-24.0, 12.0) / 20.0);
        let mut delay = [[0.0; MODES]; 2];
        let mut gain = [[0.0; MODES]; 2];
        for (ch, sign) in [1.0f32, -1.0].into_iter().enumerate() {
            for k in 0..MODES {
                let ratio = HARMONIC[k] + (METAL[k] - HARMONIC[k]) * inh;
                let hz = freq * ratio * (1.0 + DETUNE * stereo * SIDES[k] * sign);
                let w = tau * hz / sr;
                // 帰還のローパスの位相の遅れ(サンプル)
                let lag = (a * w.sin()).atan2(1.0 - a * w.cos()) / w;
                delay[ch][k] = (sr / hz - lag).clamp(2.0, (len - 4) as f32);
                gain[ch][k] = norm * LEVELS[k] * (1.0 - 0.35 * stereo * (1.0 - SIDES[k] * sign));
            }
        }
        ResonatorParams {
            delay,
            gain,
            decay,
            damp: 1.0 - a,
            hp: SvfCoeffs::high_pass(sr, (freq * 0.4).max(15.0)),
            mix: raw.mix.clamp(0.0, 1.0),
            smooth: smooth_coef(sr),
            len: len as u32,
            raw,
        }
    }

    /// 遅延線 1 本の長さ(いちばん低い高さが収まる 2 のべき乗。48kHz で 2048)
    fn line_len(sr: f32) -> usize {
        // 高いレートでは共用のバッファに収まる長さで頭打ち(192kHz でも 30Hz まで入る)
        let need = (sr / MIN_HZ * (1.0 + DETUNE)).ceil() as usize + 8;
        need.next_power_of_two().min(8192)
    }

    /// 要るバッファの長さ(左右 × モードぶん)
    pub fn buf_len(&self) -> usize {
        self.len as usize * MODES * 2
    }

    /// オートメーション: 連続のつまみを上書き(確保しない)
    pub fn set_continuous(&mut self, name: &str, v: f32, sample_rate: f32) -> bool {
        let mut r = self.raw;
        match name {
            "freq_hz" => r.freq_hz = v,
            "inharmonic" => r.inharmonic = v,
            "decay" => r.decay = v,
            "damping_hz" => r.damping_hz = v,
            "stereo" => r.stereo = v,
            "mix" => r.mix = v,
            "gain_db" => r.gain_db = v,
            _ => return false,
        }
        r.sample_rate = sample_rate;
        *self = Self::new(r);
        true
    }
}

/// 振幅を ±1 に収めるなめらかな飽和(tanh の有理式の近似。小さい音はほぼそのまま)
#[inline(always)]
pub(crate) fn soft(x: f32) -> f32 {
    let x = x.clamp(-3.0, 3.0);
    let x2 = x * x;
    x * (27.0 + x2) / (27.0 + 9.0 * x2)
}

/// 小数の遅延の読み出し(4 点の 3 次 Hermite 補間。`at` は次に書く位置)
#[inline(always)]
pub(crate) fn read(line: &[f32], at: usize, delay: f32) -> f32 {
    let mask = line.len() - 1;
    let d0 = delay as usize;
    let t = delay - d0 as f32;
    let i1 = at.wrapping_sub(d0) & mask;
    let y0 = line[(i1 + 1) & mask];
    let y1 = line[i1];
    let y2 = line[i1.wrapping_sub(1) & mask];
    let y3 = line[i1.wrapping_sub(2) & mask];
    let c1 = 0.5 * (y2 - y0);
    let c2 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
    let c3 = 0.5 * (y3 - y0) + 1.5 * (y1 - y2);
    ((c3 * t + c2) * t + c1) * t + y1
}

/// 状態(遅延線は呼ぶ側が持つ)
#[derive(Clone, Debug, Default)]
pub struct ResonatorState {
    idx: usize,
    lp: [[f32; MODES]; 2],
    hp: [SvfState; 2],
    /// いまの遅延と大きさ(つまみの変化をなめらかに追う)
    delay: [[f32; MODES]; 2],
    gain: [[f32; MODES]; 2],
    primed: bool,
    mix: Smoothed,
    decay: Smoothed,
}

impl ResonatorState {
    pub fn process(&mut self, p: &ResonatorParams, buf: &mut [f32], l: f32, r: f32) -> (f32, f32) {
        let (mut l, mut r) = ([l], [r]);
        self.process_block(p, buf, &mut l, &mut r);
        (l[0], r[0])
    }

    /// 区間をまとめて処理する。`buf` が足りなければ素通し
    pub fn process_block(
        &mut self,
        p: &ResonatorParams,
        buf: &mut [f32],
        l: &mut [f32],
        r: &mut [f32],
    ) {
        let len = p.len as usize;
        let Some(buf) = buf.get_mut(..p.buf_len()) else {
            return;
        };
        if !self.primed {
            self.delay = p.delay;
            self.gain = p.gain;
            self.primed = true;
        }
        for (l, r) in l.iter_mut().zip(r) {
            let mix = self.mix.next(p.mix, p.smooth);
            let decay = self.decay.next(p.decay, p.smooth);
            let at = self.idx & (len - 1);
            for (ch, x) in [&mut *l, &mut *r].into_iter().enumerate() {
                let input = self.hp[ch].process(&p.hp, p.smooth, *x);
                let mut wet = 0.0;
                for k in 0..MODES {
                    let d = &mut self.delay[ch][k];
                    *d += (p.delay[ch][k] - *d) * p.smooth;
                    let g = &mut self.gain[ch][k];
                    *g += (p.gain[ch][k] - *g) * p.smooth;
                    let start = (ch * MODES + k) * len;
                    let line = &mut buf[start..start + len];
                    let y = read(line, at, *d);
                    let lp = &mut self.lp[ch][k];
                    *lp += (y - *lp) * p.damp;
                    line[at] = input + soft(*lp * decay);
                    wet += y * *g;
                }
                *x = *x * (1.0 - mix) + wet * mix;
            }
            self.idx = at + 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glaux_core::ParamValue;

    const SR: f32 = 48_000.0;

    fn params(pairs: &[(&str, f64)]) -> ResonatorParams {
        let map: ParamMap = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), ParamValue::Float(*v)))
            .collect();
        ResonatorParams::from_map(&map, SR)
    }

    fn run(p: &ResonatorParams, n: usize, input: impl Fn(usize) -> f32) -> Vec<(f32, f32)> {
        let mut st = ResonatorState::default();
        let mut buf = vec![0.0; p.buf_len()];
        (0..n)
            .map(|i| st.process(p, &mut buf, input(i), input(i)))
            .collect()
    }

    fn noise(i: usize) -> f32 {
        ((i as u32).wrapping_mul(2_654_435_761) >> 8) as f32 / (1u32 << 23) as f32 - 1.0
    }

    /// 周波数 f の成分の大きさ(Hann 窓)
    fn level(x: &[f32], f: f64) -> f64 {
        let (mut re, mut im) = (0.0f64, 0.0f64);
        for (i, v) in x.iter().enumerate() {
            let t = std::f64::consts::TAU * i as f64;
            let w = 0.5 - 0.5 * (t / x.len() as f64).cos();
            re += *v as f64 * w * (t * f / SR as f64).cos();
            im += *v as f64 * w * (t * f / SR as f64).sin();
        }
        (re * re + im * im).sqrt()
    }

    #[test]
    fn a_click_rings_at_the_mode_frequencies() {
        // クリックを入れると、基本の高さと金属の比の所で鳴り、間は鳴らない
        let p = params(&[
            ("freq_hz", 200.0),
            ("inharmonic", 1.0),
            ("decay", 0.97),
            ("stereo", 0.0),
            ("mix", 1.0),
        ]);
        let out: Vec<f32> = run(&p, 48_000, |i| if i == 0 { 0.8 } else { 0.0 })
            .iter()
            .map(|s| s.0)
            .collect();
        for r in METAL {
            let hz = 200.0 * r as f64;
            // ±1% の中でいちばん大きいのが、狙いの高さの ±0.3% にある
            let best = (-20..=20)
                .map(|k| hz * (1.0 + k as f64 * 0.0005))
                .max_by(|a, b| level(&out, *a).total_cmp(&level(&out, *b)))
                .unwrap();
            assert!((best / hz - 1.0).abs() < 0.003, "{hz}: {best}");
            let db = 20.0 * (level(&out, hz) / level(&out, 200.0 * 1.3)).log10();
            assert!(db > 20.0, "{hz}Hz が間より {db:.1} dB しか大きくない");
        }
        // 直流はたまらない
        let dc = out.iter().sum::<f32>() / out.len() as f32;
        assert!(dc.abs() < 1e-3, "{dc}");
    }

    #[test]
    fn it_never_blows_up_and_always_dies_away() {
        // 余韻を上限以上に、共鳴する高さの大きな音を入れ続けても収まり、止めれば消える
        for (freq, damping, inh) in [
            (30.0, 16_000.0, 0.0),
            (120.0, 16_000.0, 0.0),
            (440.0, 16_000.0, 1.0),
            (2000.0, 16_000.0, 0.0),
            (2000.0, 500.0, 0.5),
        ] {
            let p = params(&[
                ("freq_hz", freq),
                ("inharmonic", inh),
                ("decay", 5.0),
                ("damping_hz", damping),
                ("mix", 1.0),
            ]);
            assert_eq!(p.decay, MAX_DECAY);
            let w = std::f32::consts::TAU * freq as f32 / SR;
            for loud in [1.0f32, 8.0] {
                let out = run(&p, 48_000 * 8, |i| {
                    if i < 96_000 {
                        ((i as f32 * w).sin() + noise(i) * 0.5) * loud
                    } else {
                        0.0
                    }
                });
                let peak = out.iter().fold(0.0f32, |m, s| m.max(s.0.abs()));
                assert!(
                    peak.is_finite() && peak < 2.0 * loud,
                    "{freq}Hz ×{loud}: {peak}"
                );
                let tail = out[48_000 * 7..]
                    .iter()
                    .fold(0.0f32, |m, s| m.max(s.0.abs()));
                assert!(tail < peak * 0.05, "{freq}Hz ×{loud}: 余韻 {tail} / {peak}");
            }
        }
    }

    #[test]
    fn stereo_spreads_and_zero_is_mono() {
        let mono = run(&params(&[("stereo", 0.0), ("mix", 1.0)]), 9600, noise);
        assert!(mono.iter().all(|s| s.0 == s.1));
        let wide = run(&params(&[("stereo", 1.0), ("mix", 1.0)]), 9600, noise);
        let diff: f32 = wide.iter().map(|s| (s.0 - s.1).abs()).sum::<f32>() / 9600.0;
        assert!(diff > 0.02, "{diff}");
    }

    #[test]
    fn moving_the_pitch_does_not_click() {
        // 高さを途中で大きく変えても、サンプル間の段差が元の音より極端に大きくならない
        let mut p = params(&[("mix", 1.0), ("damping_hz", 2000.0)]);
        let mut st = ResonatorState::default();
        let mut buf = vec![0.0; p.buf_len()];
        let mut prev = 0.0f32;
        let mut step = [0.0f32; 2];
        for i in 0..48_000 {
            if i == 24_000 {
                assert!(p.set_continuous("freq_hz", 180.0, SR));
            }
            let x = (i as f32 * 0.0157).sin() * 0.3;
            let y = st.process(&p, &mut buf, x, x).0;
            if i > 12_000 {
                let half = usize::from(i >= 24_000);
                step[half] = step[half].max((y - prev).abs());
            }
            prev = y;
        }
        assert!(step[1] < step[0] * 4.0 + 0.02, "{step:?}");
    }
}
