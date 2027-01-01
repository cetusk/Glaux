//! 物理スプリング＆プレートリバーブ(`analog_reverb`)。
//!
//! - `spring_tank`: 12 段分散オールパス連鎖(定理 14.3 の全帯域単位利得)による特有の「ドリップ(チャープ)」
//!   ＋ 3 本の非調和スプリング遅延線＋駆動トランス飽和＋スプリング揺らぎ。
//! - `emt_plate`: 鋼板の高速初期拡散＋厳密直交 8×8 Householder FDN(定理 14.4)＋
//!   フェルトダンパー高域減衰＋低域カット。
//!
//! 遅延バッファは `EffectState.buf` を共有し、オーディオスレッドでのヒープ確保はゼロ。

use crate::effects::{SvfCoeffs, SvfState};
use crate::modfx::{e, f};
use glaux_core::{ParamMap, ParamSpec, ParamValue};
use std::f32::consts::TAU;

pub const REVERB_MODEL_NAMES: [&str; 2] = ["spring_tank", "emt_plate"];

/// 48 kHz 基準の 8 本の素数遅延長(プレート FDN / スプリング兼用)
const FDN_BASE_LEN: [usize; 8] = [1487, 1741, 2029, 2347, 2683, 3041, 3413, 3821];
/// スプリング 3 本の基準遅延長(48 kHz)
const SPRING_BASE_LEN: [usize; 3] = [1877, 2411, 2969];
/// プリディレイ最大時間(秒)
const MAX_PREDELAY_S: f32 = 0.12;
/// 初期拡散オールパス長(48 kHz 基準・固定バッファ用に上限設定)
const DIFF_BASE_LEN: [usize; 4] = [113, 179, 263, 353];

pub static ANALOG_REVERB_SPECS: &[ParamSpec] = &[
    e(
        "reverb_model",
        "リバーブ機種",
        &REVERB_MODEL_NAMES,
        "spring_tank",
        "物理残響モデル。spring_tank=分散オールパスによる独特の「ピチャッ(ドリップ)」を持つヴィンテージギターアンプ内蔵スプリング、emt_plate=立ち上がりが速く濃密で滑らかな EMT 140 系鋼板プレート。",
    ),
    f(
        "decay_s",
        "残響の長さ",
        Some("s"),
        0.3,
        8.0,
        2.2,
        "残響が -60 dB まで減衰する目安の時間(RT60)。ギターのスプリングは 1.4〜2.8 s、ボーカル・スネアのプレートは 1.2〜3.5 s。",
    ),
    f(
        "drip",
        "ドリップ / 分散",
        None,
        0.0,
        1.0,
        0.6,
        "spring_tank ではスプリング特有の跳ねる金属チャープ(分散)の強さ、emt_plate では鋼板の初期拡散の濃密さ。",
    ),
    f(
        "damping",
        "高域ダンピング",
        None,
        0.0,
        1.0,
        0.45,
        "高域の減衰の速さ。上げるほど暗くヴィンテージに、下げると煌びやかな金属の伸び。",
    ),
    f(
        "low_cut_hz",
        "低域カット",
        Some("Hz"),
        40.0,
        600.0,
        140.0,
        "残響に入る低域の整理。ギターやボーカルでは 120〜240 Hz にすると濁らず抜ける。",
    ),
    f(
        "predelay_ms",
        "プリディレイ",
        Some("ms"),
        0.0,
        110.0,
        12.0,
        "残響が立ち上がるまでの待ち時間。ボーカルのプレートで 20〜45 ms にすると歌詞が前に出る。",
    ),
    f(
        "drive",
        "タンク駆動飽和",
        None,
        0.0,
        1.0,
        0.22,
        "スプリング／プレートを駆動するトランスと真空管ドライバの温かい飽和感。",
    ),
    f(
        "width",
        "ステレオ幅",
        None,
        0.0,
        1.0,
        0.85,
        "残響の左右の広がり。0 でヴィンテージなモノラルスプリング、1 で広いステレオプレート。",
    ),
    f(
        "mix",
        "ミックス",
        None,
        0.0,
        1.0,
        0.28,
        "原音と残響の混ぜ具合。",
    ),
];

pub fn catalog() -> crate::params::InstrumentInfo {
    crate::params::InstrumentInfo {
        name: "analog_reverb",
        description: "物理スプリング＆プレートリバーブ(12 段分散オールパス・スプリングタンク / 8×8 Householder EMT 鋼板プレート)。\
            ギターアンプ直結の跳ねるスプリング残響から、ボーカル・ドラムに溶け込む濃密なプレート残響まで再現する。",
        params: ANALOG_REVERB_SPECS,
        articulations: &[],
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnalogReverbModel {
    SpringTank,
    EmtPlate,
}

impl AnalogReverbModel {
    pub fn parse(s: &str) -> Self {
        match s {
            "emt_plate" => AnalogReverbModel::EmtPlate,
            _ => AnalogReverbModel::SpringTank,
        }
    }
}

/// 焼き込まれたアナログリバーブのパラメータ
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnalogReverbParams {
    pub model: AnalogReverbModel,
    pub decay_s: f32,
    pub drip: f32,
    pub damping: f32,
    pub low_cut_hz: f32,
    pub predelay_ms: f32,
    pub drive: f32,
    pub width: f32,
    pub mix: f32,
    pub sample_rate: f32,
    low_cut: SvfCoeffs,
    spring_band: SvfCoeffs,
}

impl AnalogReverbParams {
    pub fn from_map(map: &ParamMap, sample_rate: f32) -> Self {
        let gf = |k: &str, d: f32| match map.get(k) {
            Some(ParamValue::Float(v)) if v.is_finite() => *v as f32,
            _ => d,
        };
        let ge = |k: &str, d: &'static str| match map.get(k) {
            Some(ParamValue::Enum(s)) => s.as_str(),
            _ => d,
        };
        let mut p = Self {
            model: AnalogReverbModel::parse(ge("reverb_model", "spring_tank")),
            decay_s: gf("decay_s", 2.2).clamp(0.3, 8.0),
            drip: gf("drip", 0.6).clamp(0.0, 1.0),
            damping: gf("damping", 0.45).clamp(0.0, 1.0),
            low_cut_hz: gf("low_cut_hz", 140.0).clamp(40.0, 600.0),
            predelay_ms: gf("predelay_ms", 12.0).clamp(0.0, 110.0),
            drive: gf("drive", 0.22).clamp(0.0, 1.0),
            width: gf("width", 0.85).clamp(0.0, 1.0),
            mix: gf("mix", 0.28).clamp(0.0, 1.0),
            sample_rate: sample_rate.max(8000.0),
            low_cut: SvfCoeffs::identity(),
            spring_band: SvfCoeffs::identity(),
        };
        p.refresh();
        p
    }

    pub fn set_continuous(&mut self, name: &str, v: f32, sample_rate: f32) -> bool {
        let v = if v.is_finite() { v } else { 0.0 };
        self.sample_rate = sample_rate.max(8000.0);
        match name {
            "decay_s" => self.decay_s = v.clamp(0.3, 8.0),
            "drip" => self.drip = v.clamp(0.0, 1.0),
            "damping" => self.damping = v.clamp(0.0, 1.0),
            "low_cut_hz" => self.low_cut_hz = v.clamp(40.0, 600.0),
            "predelay_ms" => self.predelay_ms = v.clamp(0.0, 110.0),
            "drive" => self.drive = v.clamp(0.0, 1.0),
            "width" => self.width = v.clamp(0.0, 1.0),
            "mix" => self.mix = v.clamp(0.0, 1.0),
            _ => return false,
        }
        self.refresh();
        true
    }

    fn scale(&self) -> f32 {
        (self.sample_rate / 48_000.0).clamp(0.25, 2.0)
    }

    fn predelay_cap(&self) -> usize {
        ((MAX_PREDELAY_S * self.sample_rate).min(12_000.0).ceil() as usize).max(64) + 4
    }

    fn fdn_lens(&self) -> [usize; 8] {
        let s = self.scale();
        FDN_BASE_LEN.map(|n| ((n as f32 * s).round() as usize).max(32))
    }

    fn diff_lens(&self) -> [usize; 4] {
        let s = self.scale();
        DIFF_BASE_LEN.map(|n| ((n as f32 * s).round() as usize).max(16))
    }

    /// `EffectState.buf` に必要な合計スロット数
    pub fn buf_len(&self) -> usize {
        let pre = self.predelay_cap();
        let fdn: usize = self.fdn_lens().iter().sum();
        let diff: usize = self.diff_lens().iter().sum();
        pre + fdn + diff + 16
    }

    fn refresh(&mut self) {
        self.low_cut = SvfCoeffs::high_pass(self.sample_rate, self.low_cut_hz);
        // スプリングタンク特有の 2.2 kHz 付近の金属共鳴と 4.8 kHz 以上の自然な丸み
        self.spring_band = SvfCoeffs::bell(self.sample_rate, 2150.0, 1.2, 3.2 * self.drip);
    }
}

/// 1 次オールパス 1 段(定理 14.3: |a| < 1 で全周波数利得 1)
#[derive(Clone, Copy, Debug, Default)]
struct Ap1 {
    z: f32,
}

impl Ap1 {
    #[inline(always)]
    fn step(&mut self, x: f32, a: f32) -> f32 {
        let y = a * x + self.z;
        self.z = x - a * y;
        y
    }
}

/// `analog_reverb` の実行状態(固定サイズ・ヒープ確保ゼロ)
#[derive(Clone, Copy, Debug, Default)]
pub struct AnalogReverbState {
    pre_w: usize,
    fdn_w: [usize; 8],
    diff_w: [usize; 4],
    /// 12 段分散オールパス × 2 系統(スプリングのチャープ分散・定理 14.3)
    disp_a: [Ap1; 12],
    disp_b: [Ap1; 12],
    /// FDN 各遅延線内のダンピング LPF 状態
    damp: [f32; 8],
    /// 入力低域カット & スプリング共鳴
    in_hp: SvfState,
    spring_eq: SvfState,
    /// LFO 位相(スプリング揺らぎ / プレート変調)
    lfo_phase: f32,
}

impl AnalogReverbState {
    pub fn process_block_with_mix(
        &mut self,
        p: &AnalogReverbParams,
        buf: &mut [f32],
        l: &mut [f32],
        r: &mut [f32],
    ) {
        let pre_cap = p.predelay_cap();
        let fdn_lens = p.fdn_lens();
        let diff_lens = p.diff_lens();
        let needed = pre_cap + fdn_lens.iter().sum::<usize>() + diff_lens.iter().sum::<usize>();
        if buf.len() < needed {
            return;
        }

        // 各領域の先頭オフセットを計算(スライス分割でヒープ確保ゼロ)
        let mut off = pre_cap;
        let mut fdn_off = [0usize; 8];
        for (i, &len) in fdn_lens.iter().enumerate() {
            fdn_off[i] = off;
            off += len;
        }
        let mut diff_off = [0usize; 4];
        for (i, &len) in diff_lens.iter().enumerate() {
            diff_off[i] = off;
            off += len;
        }

        let sr = p.sample_rate;
        let pre_d = ((p.predelay_ms * 0.001 * sr).round() as usize).min(pre_cap.saturating_sub(2));
        // 高域ダンピング 1 次 LPF 係数
        let damp_hz = 1600.0 + (1.0 - p.damping) * (1.0 - p.damping) * 11_000.0;
        let damp_a = (1.0 - (-TAU * damp_hz.min(0.42 * sr) / sr).exp()).clamp(0.02, 0.99);
        // 8 本それぞれの遅延長に応じた減衰係数 g < 1(定理 14.4 の厳密受動条件)
        let mut g_fdn = [0.5f32; 8];
        for (i, &len) in fdn_lens.iter().enumerate() {
            let t = len as f32 / sr;
            g_fdn[i] = 10.0_f32.powf(-3.0 * t / p.decay_s).clamp(0.05, 0.985);
        }
        let spring_lens = SPRING_BASE_LEN.map(|n| {
            ((n as f32 * p.scale()).round() as usize)
                .max(32)
                .min(fdn_lens[0].max(fdn_lens[2]))
        });
        let mut g_sp = [0.5f32; 3];
        for (i, &len) in spring_lens.iter().enumerate() {
            let t = len as f32 / sr;
            g_sp[i] = 10.0_f32.powf(-3.0 * t / p.decay_s).clamp(0.05, 0.975);
        }

        // スプリング分散オールパス係数(|a| < 1、定理 14.3)
        let disp_a_coef = (0.35 + 0.42 * p.drip).clamp(0.05, 0.82);
        let diff_g = match p.model {
            AnalogReverbModel::SpringTank => 0.48,
            AnalogReverbModel::EmtPlate => 0.52 + 0.22 * p.drip,
        };
        let lfo_inc =
            TAU * match p.model {
                AnalogReverbModel::SpringTank => 0.65,
                AnalogReverbModel::EmtPlate => 0.95,
            } / sr;
        let drive_k = p.drive * 2.2;
        let wet_mix = p.mix;
        let dry_mix = 1.0 - wet_mix;
        let width = p.width;

        let n = l.len().min(r.len());
        for i in 0..n {
            let dry_l = if l[i].is_finite() { l[i] } else { 0.0 };
            let dry_r = if r[i].is_finite() { r[i] } else { 0.0 };
            let mono = 0.5 * (dry_l + dry_r);

            // 入力低域カット + タンク駆動トランス飽和
            let mut x = self.in_hp.process(&p.low_cut, 1.0, mono);
            if drive_k > 1e-4 {
                let d = x * (1.0 + drive_k);
                x = d / (1.0 + 0.65 * drive_k * d.abs());
            }

            // プリディレイ
            let pw = self.pre_w % pre_cap;
            buf[pw] = x;
            let pr = (pw + pre_cap - pre_d) % pre_cap;
            let pre_out = buf[pr];
            self.pre_w = (pw + 1) % pre_cap;

            // LFO 更新
            self.lfo_phase += lfo_inc;
            if self.lfo_phase >= TAU {
                self.lfo_phase -= TAU;
            }
            let lfo = self.lfo_phase.sin();

            let (wl, wr) = match p.model {
                AnalogReverbModel::SpringTank => {
                    // 12 段分散オールパス 2 系統でスプリング特有のチャープ(ドリップ)を生成(定理 14.3)
                    let mut d0 = pre_out;
                    let a_mod = (disp_a_coef + 0.03 * lfo).clamp(0.05, 0.86);
                    for ap in &mut self.disp_a {
                        d0 = ap.step(d0, a_mod);
                    }
                    // 3 本の非調和スプリング遅延線(fdn[0..3] を再利用: 書き込む前の w が len サンプル前の値)
                    let mut sp = [0.0f32; 3];
                    for (k, slot) in sp.iter_mut().enumerate() {
                        let len = spring_lens[k].min(fdn_lens[k]);
                        let w = self.fdn_w[k] % len;
                        let raw = buf[fdn_off[k] + w];
                        // スプリングの高域ダンピング
                        self.damp[k] += damp_a * (raw - self.damp[k]);
                        *slot = self.damp[k];
                    }
                    // 3 本のスプリングの厳密直交 3x3 Householder 機械結合(H(v)_i = v_i - (2/3) Σ v_j)
                    let avg3 = (sp[0] + sp[1] + sp[2]) * (2.0 / 3.0);
                    for k in 0..3 {
                        let len = spring_lens[k].min(fdn_lens[k]);
                        let w = self.fdn_w[k] % len;
                        let mixed = sp[k] - avg3;
                        let mut fb = mixed * g_sp[k];
                        // 1 本目のループ内に追加分散を挟み、跳ねる残響(ドリップ)を強化(定理 14.3)
                        if k == 0 {
                            let mut s = fb;
                            for ap in self.disp_b.iter_mut().take(6) {
                                s = ap.step(s, disp_a_coef * 0.9);
                            }
                            fb = s;
                        }
                        // ループ内安全飽和
                        let write_v = (d0 * [0.58, 0.48, 0.42][k] + fb) / (1.0 + 0.12 * fb.abs());
                        buf[fdn_off[k] + w] = write_v;
                        self.fdn_w[k] = (w + 1) % len;
                    }
                    let sum_l = 0.55 * sp[0] + 0.45 * sp[1] - 0.25 * sp[2];
                    let sum_r = 0.45 * sp[0] - 0.35 * sp[1] + 0.55 * sp[2];
                    let eq_m = self
                        .spring_eq
                        .process(&p.spring_band, 1.0, 0.5 * (sum_l + sum_r));
                    let side = 0.5 * (sum_l - sum_r) * width;
                    (eq_m + side, eq_m - side)
                }
                AnalogReverbModel::EmtPlate => {
                    // 4 段初期拡散オールパス(鋼板の瞬時立ち上がり)
                    let mut sig = pre_out;
                    for k in 0..4 {
                        let len = diff_lens[k];
                        let w = self.diff_w[k] % len;
                        let idx = diff_off[k] + w;
                        let delayed = buf[idx];
                        let y = -diff_g * sig + delayed;
                        buf[idx] = sig + diff_g * y;
                        self.diff_w[k] = (w + 1) % len;
                        sig = y;
                    }
                    // 8×8 Householder FDN(定理 14.4 の厳密直交行列: H(v)_i = v_i - (1/4) Σ v_j)
                    let mut tap = [0.0f32; 8];
                    let mut sum = 0.0f32;
                    for k in 0..8 {
                        let len = fdn_lens[k];
                        let w = self.fdn_w[k] % len;
                        // わずかな変調オフセット(len - mod_tap サンプル前を読む)で金属の硬い共鳴をほぐす
                        let mod_tap = if k % 2 == 0 {
                            (2.0 + 1.5 * lfo) as usize
                        } else {
                            (2.0 - 1.5 * lfo) as usize
                        };
                        let r_idx = (w + mod_tap.min(len - 1)) % len;
                        let raw = buf[fdn_off[k] + r_idx];
                        self.damp[k] += damp_a * (raw - self.damp[k]);
                        tap[k] = self.damp[k];
                        sum += tap[k];
                    }
                    let m4 = 0.25 * sum;
                    const INJ: [f32; 8] = [0.35, -0.35, 0.35, -0.35, 0.35, -0.35, 0.35, -0.35];
                    for k in 0..8 {
                        let len = fdn_lens[k];
                        let w = self.fdn_w[k] % len;
                        let h = tap[k] - m4;
                        let v = sig * INJ[k] + h * g_fdn[k];
                        buf[fdn_off[k] + w] = v;
                        self.fdn_w[k] = (w + 1) % len;
                    }
                    let raw_l = 0.38 * (tap[0] + tap[2] - tap[4] + tap[6]);
                    let raw_r = 0.38 * (tap[1] - tap[3] + tap[5] + tap[7]);
                    let mid = 0.5 * (raw_l + raw_r);
                    let side = 0.5 * (raw_l - raw_r) * width;
                    (mid + side, mid - side)
                }
            };

            l[i] = dry_mix * dry_l + wet_mix * wl;
            r[i] = dry_mix * dry_r + wet_mix * wr;
        }
    }

    pub fn process(
        &mut self,
        p: &AnalogReverbParams,
        buf: &mut [f32],
        l: f32,
        r: f32,
    ) -> (f32, f32) {
        let mut lb = [l];
        let mut rb = [r];
        self.process_block_with_mix(p, buf, &mut lb, &mut rb);
        (lb[0], rb[0])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48_000.0;

    fn make_params(model: &str, overrides: &[(&str, ParamValue)]) -> AnalogReverbParams {
        let mut map = ParamMap::new();
        map.insert("reverb_model".into(), ParamValue::Enum(model.into()));
        for (k, v) in overrides {
            map.insert((*k).into(), v.clone());
        }
        AnalogReverbParams::from_map(&map, SR)
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
    }

    #[test]
    fn spring_and_plate_produce_bounded_decaying_tails() {
        let mut imp = vec![0.0f32; 48_000];
        for (i, s) in imp.iter_mut().take(512).enumerate() {
            *s = 0.6 * (TAU * 520.0 * i as f32 / SR).sin();
        }
        for model in REVERB_MODEL_NAMES {
            let p = make_params(
                model,
                &[
                    ("decay_s", ParamValue::Float(1.8)),
                    ("mix", ParamValue::Float(1.0)),
                ],
            );
            let mut st = AnalogReverbState::default();
            let mut buf = vec![0.0f32; p.buf_len()];
            let mut l = imp.clone();
            let mut r = imp.clone();
            st.process_block_with_mix(&p, &mut buf, &mut l, &mut r);
            assert!(l.iter().chain(&r).all(|v| v.is_finite()), "{model}");
            let early = rms(&l[2000..12_000]);
            let late = rms(&l[32_000..46_000]);
            assert!(
                early > 0.01 && late > 0.0005 && late < early,
                "{model}: early={early} late={late}"
            );
        }
    }

    #[test]
    fn higher_damping_darkens_plate_reverb_tail() {
        let mut noise = vec![0.0f32; 36_000];
        for (i, s) in noise.iter_mut().take(2000).enumerate() {
            *s = 0.4 * (TAU * 5800.0 * i as f32 / SR).sin();
        }
        let bright = make_params(
            "emt_plate",
            &[
                ("damping", ParamValue::Float(0.05)),
                ("mix", ParamValue::Float(1.0)),
            ],
        );
        let dark = make_params(
            "emt_plate",
            &[
                ("damping", ParamValue::Float(0.95)),
                ("mix", ParamValue::Float(1.0)),
            ],
        );
        let run = |p: &AnalogReverbParams| {
            let mut st = AnalogReverbState::default();
            let mut buf = vec![0.0f32; p.buf_len()];
            let (mut l, mut r) = (noise.clone(), noise.clone());
            st.process_block_with_mix(p, &mut buf, &mut l, &mut r);
            rms(&l[12_000..30_000])
        };
        assert!(
            run(&dark) < run(&bright) * 0.4,
            "dark={} bright={}",
            run(&dark),
            run(&bright)
        );
    }

    #[test]
    fn spring_drip_changes_dispersive_impulse_response() {
        let mut imp = vec![0.0f32; 12_000];
        imp[100] = 0.9;
        let run = |drip: f64| {
            let p = make_params(
                "spring_tank",
                &[
                    ("drip", ParamValue::Float(drip)),
                    ("mix", ParamValue::Float(1.0)),
                ],
            );
            let mut st = AnalogReverbState::default();
            let mut buf = vec![0.0f32; p.buf_len()];
            let (mut l, mut r) = (imp.clone(), imp.clone());
            st.process_block_with_mix(&p, &mut buf, &mut l, &mut r);
            l
        };
        let a = run(0.05);
        let b = run(0.95);
        let diff: f32 = a.iter().zip(&b).map(|(x, y)| (x - y).abs()).sum();
        assert!(
            diff > 5.0,
            "drip の変化がインパルス応答に効くはず: diff={diff}"
        );
    }

    #[test]
    fn max_decay_and_drive_never_blow_up() {
        let sig: Vec<f32> = (0..48_000)
            .map(|i| 0.5 * (TAU * 330.0 * i as f32 / SR).sin())
            .collect();
        for model in REVERB_MODEL_NAMES {
            let p = make_params(
                model,
                &[
                    ("decay_s", ParamValue::Float(8.0)),
                    ("drive", ParamValue::Float(1.0)),
                    ("damping", ParamValue::Float(0.0)),
                    ("mix", ParamValue::Float(1.0)),
                ],
            );
            let mut st = AnalogReverbState::default();
            let mut buf = vec![0.0f32; p.buf_len()];
            let (mut l, mut r) = (sig.clone(), sig.clone());
            st.process_block_with_mix(&p, &mut buf, &mut l, &mut r);
            let peak = l.iter().chain(&r).fold(0.0f32, |m, v| m.max(v.abs()));
            assert!(peak.is_finite() && peak < 6.0, "{model}: peak={peak}");
        }
    }
}
