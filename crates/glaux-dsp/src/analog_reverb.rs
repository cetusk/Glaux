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
    /// ブロック毎の powf/exp/sin をゼロにする事前焼き込み係数
    damp_a: f32,
    g_fdn: [f32; 8],
    g_sp: [f32; 3],
    spring_lens: [usize; 3],
    lfo_cos: f32,
    lfo_sin: f32,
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
            damp_a: 0.5,
            g_fdn: [0.5; 8],
            g_sp: [0.5; 3],
            spring_lens: [128; 3],
            lfo_cos: 1.0,
            lfo_sin: 0.0,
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
        let sr = self.sample_rate;
        self.low_cut = SvfCoeffs::high_pass(sr, self.low_cut_hz);
        // スプリングタンク特有の 2.2 kHz 付近の金属共鳴と 4.8 kHz 以上の自然な丸み
        self.spring_band = SvfCoeffs::bell(sr, 2150.0, 1.2, 3.2 * self.drip);
        let damp_hz = 1600.0 + (1.0 - self.damping) * (1.0 - self.damping) * 11_000.0;
        self.damp_a = (1.0 - (-TAU * damp_hz.min(0.42 * sr) / sr).exp()).clamp(0.02, 0.99);
        let fdn_lens = self.fdn_lens();
        for (i, &len) in fdn_lens.iter().enumerate() {
            let t = len as f32 / sr;
            self.g_fdn[i] = 10.0_f32.powf(-3.0 * t / self.decay_s).clamp(0.05, 0.985);
        }
        let sc = self.scale();
        let max_sp = fdn_lens[0].max(fdn_lens[2]);
        for (i, &base) in SPRING_BASE_LEN.iter().enumerate() {
            let len = ((base as f32 * sc).round() as usize)
                .max(32)
                .min(max_sp)
                .min(fdn_lens[i]);
            self.spring_lens[i] = len;
            let t = len as f32 / sr;
            self.g_sp[i] = 10.0_f32.powf(-3.0 * t / self.decay_s).clamp(0.05, 0.975);
        }
        let lfo_inc =
            TAU * match self.model {
                AnalogReverbModel::SpringTank => 0.65,
                AnalogReverbModel::EmtPlate => 0.95,
            } / sr;
        let (s, c) = lfo_inc.sin_cos();
        self.lfo_cos = c;
        self.lfo_sin = s;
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
    /// 直交回転 LFO(毎サンプルの sin を廃止)
    lfo_re: f32,
    lfo_im: f32,
    lfo_cnt: u8,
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
        if self.lfo_re == 0.0 && self.lfo_im == 0.0 {
            self.lfo_re = 1.0;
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
        let damp_a = p.damp_a;
        let g_fdn = p.g_fdn;
        let spring_lens = p.spring_lens;
        let g_sp = p.g_sp;
        let disp_a_coef = (0.35 + 0.42 * p.drip).clamp(0.05, 0.82);
        let diff_g = match p.model {
            AnalogReverbModel::SpringTank => 0.48,
            AnalogReverbModel::EmtPlate => 0.52 + 0.22 * p.drip,
        };
        let lfo_cos = p.lfo_cos;
        let lfo_sin = p.lfo_sin;
        let drive_k = p.drive * 2.2;
        let wet_mix = p.mix;
        let dry_mix = 1.0 - wet_mix;
        let width = p.width;

        self.in_hp.settle(&p.low_cut);
        self.spring_eq.settle(&p.spring_band);

        // インデックスをブロック先頭で一度だけ範囲内へ正規化(ループ内 % 除算をゼロにする)
        let mut pw = if self.pre_w < pre_cap {
            self.pre_w
        } else {
            self.pre_w % pre_cap
        };
        for (w, &len) in self.fdn_w.iter_mut().zip(&fdn_lens) {
            if *w >= len {
                *w %= len;
            }
        }
        for (w, &len) in self.diff_w.iter_mut().zip(&diff_lens) {
            if *w >= len {
                *w %= len;
            }
        }

        let n = l.len().min(r.len());
        match p.model {
            AnalogReverbModel::SpringTank => {
                for (w, &len) in self.fdn_w.iter_mut().zip(&spring_lens) {
                    if *w >= len {
                        *w %= len;
                    }
                }
                for i in 0..n {
                    let dry_l = if l[i].is_finite() { l[i] } else { 0.0 };
                    let dry_r = if r[i].is_finite() { r[i] } else { 0.0 };
                    let mut x = self.in_hp.step_settled(0.5 * (dry_l + dry_r));
                    if drive_k > 1e-4 {
                        let d = x * (1.0 + drive_k);
                        x = d / (1.0 + 0.65 * drive_k * d.abs());
                    }

                    buf[pw] = x;
                    let pr = if pw >= pre_d {
                        pw - pre_d
                    } else {
                        pw + pre_cap - pre_d
                    };
                    let pre_out = buf[pr];
                    pw += 1;
                    if pw >= pre_cap {
                        pw = 0;
                    }

                    let mut nr = self.lfo_re * lfo_cos - self.lfo_im * lfo_sin;
                    let mut ni = self.lfo_re * lfo_sin + self.lfo_im * lfo_cos;
                    self.lfo_cnt = self.lfo_cnt.wrapping_add(1);
                    if self.lfo_cnt == 0 {
                        let norm = 1.5 - 0.5 * (nr * nr + ni * ni);
                        nr *= norm;
                        ni *= norm;
                    }
                    self.lfo_re = nr;
                    self.lfo_im = ni;
                    let lfo = ni;

                    let mut d0 = pre_out;
                    let a_mod = (disp_a_coef + 0.03 * lfo).clamp(0.05, 0.86);
                    for ap in &mut self.disp_a {
                        d0 = ap.step(d0, a_mod);
                    }
                    let mut sp = [0.0f32; 3];
                    for (k, slot) in sp.iter_mut().enumerate() {
                        let raw = buf[fdn_off[k] + self.fdn_w[k]];
                        self.damp[k] += damp_a * (raw - self.damp[k]);
                        *slot = self.damp[k];
                    }
                    let avg3 = (sp[0] + sp[1] + sp[2]) * (2.0 / 3.0);
                    const IN_SP: [f32; 3] = [0.58, 0.48, 0.42];
                    for k in 0..3 {
                        let w = self.fdn_w[k];
                        let mut fb = (sp[k] - avg3) * g_sp[k];
                        if k == 0 {
                            let mut s = fb;
                            let a9 = disp_a_coef * 0.9;
                            for ap in self.disp_b.iter_mut().take(6) {
                                s = ap.step(s, a9);
                            }
                            fb = s;
                        }
                        buf[fdn_off[k] + w] = (d0 * IN_SP[k] + fb) / (1.0 + 0.12 * fb.abs());
                        let nw = w + 1;
                        self.fdn_w[k] = if nw >= spring_lens[k] { 0 } else { nw };
                    }
                    let sum_l = 0.55 * sp[0] + 0.45 * sp[1] - 0.25 * sp[2];
                    let sum_r = 0.45 * sp[0] - 0.35 * sp[1] + 0.55 * sp[2];
                    let eq_m = self.spring_eq.step_settled(0.5 * (sum_l + sum_r));
                    let side = 0.5 * (sum_l - sum_r) * width;
                    l[i] = dry_mix * dry_l + wet_mix * (eq_m + side);
                    r[i] = dry_mix * dry_r + wet_mix * (eq_m - side);
                }
            }
            AnalogReverbModel::EmtPlate => {
                const INJ: [f32; 8] = [0.35, -0.35, 0.35, -0.35, 0.35, -0.35, 0.35, -0.35];
                for i in 0..n {
                    let dry_l = if l[i].is_finite() { l[i] } else { 0.0 };
                    let dry_r = if r[i].is_finite() { r[i] } else { 0.0 };
                    let mut x = self.in_hp.step_settled(0.5 * (dry_l + dry_r));
                    if drive_k > 1e-4 {
                        let d = x * (1.0 + drive_k);
                        x = d / (1.0 + 0.65 * drive_k * d.abs());
                    }

                    buf[pw] = x;
                    let pr = if pw >= pre_d {
                        pw - pre_d
                    } else {
                        pw + pre_cap - pre_d
                    };
                    let pre_out = buf[pr];
                    pw += 1;
                    if pw >= pre_cap {
                        pw = 0;
                    }

                    let mut nr = self.lfo_re * lfo_cos - self.lfo_im * lfo_sin;
                    let mut ni = self.lfo_re * lfo_sin + self.lfo_im * lfo_cos;
                    self.lfo_cnt = self.lfo_cnt.wrapping_add(1);
                    if self.lfo_cnt == 0 {
                        let norm = 1.5 - 0.5 * (nr * nr + ni * ni);
                        nr *= norm;
                        ni *= norm;
                    }
                    self.lfo_re = nr;
                    self.lfo_im = ni;
                    let lfo = ni;

                    let mut sig = pre_out;
                    for k in 0..4 {
                        let w = self.diff_w[k];
                        let idx = diff_off[k] + w;
                        let delayed = buf[idx];
                        let y = -diff_g * sig + delayed;
                        buf[idx] = sig + diff_g * y;
                        let nw = w + 1;
                        self.diff_w[k] = if nw >= diff_lens[k] { 0 } else { nw };
                        sig = y;
                    }
                    let mod_even = (2.0 + 1.5 * lfo) as usize;
                    let mod_odd = (2.0 - 1.5 * lfo) as usize;
                    let mut tap = [0.0f32; 8];
                    let mut sum = 0.0f32;
                    for k in 0..8 {
                        let len = fdn_lens[k];
                        let w = self.fdn_w[k];
                        let mt = if k & 1 == 0 { mod_even } else { mod_odd };
                        let mut r_idx = w + mt;
                        if r_idx >= len {
                            r_idx -= len;
                        }
                        let raw = buf[fdn_off[k] + r_idx];
                        self.damp[k] += damp_a * (raw - self.damp[k]);
                        tap[k] = self.damp[k];
                        sum += tap[k];
                    }
                    let m4 = 0.25 * sum;
                    for k in 0..8 {
                        let w = self.fdn_w[k];
                        let h = tap[k] - m4;
                        buf[fdn_off[k] + w] = sig * INJ[k] + h * g_fdn[k];
                        let nw = w + 1;
                        self.fdn_w[k] = if nw >= fdn_lens[k] { 0 } else { nw };
                    }
                    let raw_l = 0.38 * (tap[0] + tap[2] - tap[4] + tap[6]);
                    let raw_r = 0.38 * (tap[1] - tap[3] + tap[5] + tap[7]);
                    let mid = 0.5 * (raw_l + raw_r);
                    let side = 0.5 * (raw_l - raw_r) * width;
                    l[i] = dry_mix * dry_l + wet_mix * (mid + side);
                    r[i] = dry_mix * dry_r + wet_mix * (mid - side);
                }
            }
        }
        self.pre_w = pw;
        // デノーマル除去(ブロックに 1 回だけ)
        self.in_hp.flush_denorm();
        self.spring_eq.flush_denorm();
        for d in &mut self.damp {
            if d.abs() < 1e-24 {
                *d = 0.0;
            }
        }
        for ap in self.disp_a.iter_mut().chain(self.disp_b.iter_mut()) {
            if ap.z.abs() < 1e-24 {
                ap.z = 0.0;
            }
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
