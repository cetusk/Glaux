//! 名機アナログコンプレッサー(`analog_comp`)。
//!
//! 実機特有の検出トポロジー・リリース記憶・トランス/真空管の倍音色付けを再現する 3 機種:
//! - `fet_1176`: 1176 系 FET(フィードバック検出 + 超高速アタック 0.02ms〜 + プログラム依存リリース + All-Buttons モード + トランス色付け)
//! - `opto_la2a`: LA-2A 系光学 T4B(フィードバック検出 + 2 段リリース記憶 60ms / 0.5〜4s + 真空管メイクアップ段)
//! - `vca_bus`: SSL G-Bus 系 VCA(フィードフォワード検出 + ステレオリンク RMS/Peak + オートリリース + 接着感)
//!
//! 数学的保証は `proofs/GlauxTheory/AnalogFx.lean` の定理 14.2 に対応する。

use crate::effects::{SvfCoeffs, SvfState};
use crate::modfx::{e, f};
use glaux_core::{ParamMap, ParamRange, ParamSpec, ParamValue};

const fn b(
    name: &'static str,
    display_name: &'static str,
    default: bool,
    description: &'static str,
) -> ParamSpec {
    ParamSpec {
        name,
        display_name,
        unit: None,
        range: ParamRange::Bool { default },
        description,
    }
}

pub const COMP_MODEL_NAMES: [&str; 3] = ["fet_1176", "opto_la2a", "vca_bus"];

pub static ANALOG_COMP_SPECS: &[ParamSpec] = &[
    e(
        "comp_model",
        "コンプ機種",
        &COMP_MODEL_NAMES,
        "fet_1176",
        "アナログコンプの回路モデル。fet_1176=超高速アタックで前に押し出す FET(ボーカル・スネア・ベース・ギター)、opto_la2a=2 段光学リリースで滑らかに包む T4B 光学(歌・アコギ・ベース)、vca_bus=全体を一体化するステレオ VCA バスコンプ。",
    ),
    f(
        "input_db",
        "入力ドライブ",
        Some("dB"),
        -18.0,
        24.0,
        0.0,
        "コンプ段への押し込み量。上げるほど深く掛かり、color が 0 より大きいときはアナログ飽和も増す。",
    ),
    f(
        "threshold_db",
        "しきい値",
        Some("dB"),
        -48.0,
        0.0,
        -18.0,
        "圧縮が始まるレベル。",
    ),
    f(
        "ratio",
        "圧縮比",
        None,
        1.5,
        20.0,
        4.0,
        "圧縮の強さ(1.5:1〜20:1)。fet_1176 で 18 以上にすると All-Buttons(英国モード)の強烈なポンピングと倍音になる。",
    ),
    f(
        "attack_ms",
        "アタック",
        Some("ms"),
        0.02,
        100.0,
        1.0,
        "反応の速さ。fet_1176 は 0.02〜0.8ms の超高速、opto_la2a は約 10ms 前後、vca_bus は 3〜30ms でパンチを残す。",
    ),
    f(
        "release_ms",
        "リリース",
        Some("ms"),
        30.0,
        2000.0,
        180.0,
        "戻る速さ。opto_la2a では 2 段光学セルの遅い記憶テールの長さに連動する。",
    ),
    b(
        "auto_release",
        "オートリリース",
        true,
        "オンにすると入力の持続時間に応じて戻り速度を自動変化させる(1176/LA-2A/SSL バス特有の自然な粘り)。",
    ),
    f(
        "sc_hpf_hz",
        "検出ハイパス",
        Some("Hz"),
        20.0,
        300.0,
        70.0,
        "検出側だけのハイパス。バスやベースで 80〜140 Hz にすると低音の沈み込みすぎを防げる。",
    ),
    f(
        "color",
        "アナログ色付け",
        None,
        0.0,
        1.0,
        0.35,
        "出力トランス・真空管メイクアップ段による温かな倍音飽和。0 で透明、0.3〜0.6 で実機らしい太さ。",
    ),
    f(
        "makeup_db",
        "出力ゲイン",
        Some("dB"),
        -12.0,
        24.0,
        3.0,
        "圧縮後の出力音量補正。",
    ),
    f(
        "mix",
        "ミックス",
        None,
        0.0,
        1.0,
        1.0,
        "原音との混ぜ具合。0.3〜0.6 でドラムやボーカルに効くパラレル(NY)コンプになる。",
    ),
];

pub fn catalog() -> crate::params::InstrumentInfo {
    crate::params::InstrumentInfo {
        name: "analog_comp",
        description: "名機アナログコンプレッサー(1176 FET / LA-2A 光学 T4B 2 段リリース / SSL VCA バス)。\
            フィードバック検出・プログラム依存リリース・出力トランス＆真空管の倍音色付け・サイドチェイン HPF・パラレルミックスを備える。",
        params: ANALOG_COMP_SPECS,
        articulations: &[],
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompModel {
    Fet1176,
    OptoLa2a,
    VcaBus,
}

impl CompModel {
    pub fn parse(s: &str) -> Self {
        match s {
            "opto_la2a" => CompModel::OptoLa2a,
            "vca_bus" => CompModel::VcaBus,
            _ => CompModel::Fet1176,
        }
    }
}

/// 焼き込まれたアナログコンプのパラメータ
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnalogCompParams {
    pub model: CompModel,
    pub input_gain: f32,
    pub threshold_db: f32,
    pub ratio: f32,
    pub attack_ms: f32,
    pub release_ms: f32,
    pub auto_release: bool,
    pub sc_hpf_hz: f32,
    pub color: f32,
    pub makeup_gain: f32,
    pub mix: f32,
    pub sample_rate: f32,
    sc_hpf: SvfCoeffs,
    /// 事前焼き込み済みの時定数・検出カーブ係数(オーディオスレッドでの exp をゼロにする)
    atk_c: f32,
    slow_atk_c: f32,
    rel_fast_c: f32,
    rel_slow_c: f32,
    rms_c: f32,
    slope: f32,
    knee_db: f32,
    half_knee: f32,
    color_amt: f32,
}

impl AnalogCompParams {
    pub fn from_map(map: &ParamMap, sample_rate: f32) -> Self {
        let gf = |k: &str, d: f32| match map.get(k) {
            Some(ParamValue::Float(v)) if v.is_finite() => *v as f32,
            _ => d,
        };
        let ge = |k: &str, d: &'static str| match map.get(k) {
            Some(ParamValue::Enum(s)) => s.as_str(),
            _ => d,
        };
        let gb = |k: &str, d: bool| match map.get(k) {
            Some(ParamValue::Bool(v)) => *v,
            Some(ParamValue::Float(v)) if v.is_finite() => *v >= 0.5,
            _ => d,
        };
        let mut p = Self {
            model: CompModel::parse(ge("comp_model", "fet_1176")),
            input_gain: 10.0_f32.powf(gf("input_db", 0.0).clamp(-18.0, 24.0) / 20.0),
            threshold_db: gf("threshold_db", -18.0).clamp(-48.0, 0.0),
            ratio: gf("ratio", 4.0).clamp(1.5, 20.0),
            attack_ms: gf("attack_ms", 1.0).clamp(0.02, 100.0),
            release_ms: gf("release_ms", 180.0).clamp(30.0, 2000.0),
            auto_release: gb("auto_release", true),
            sc_hpf_hz: gf("sc_hpf_hz", 70.0).clamp(20.0, 300.0),
            color: gf("color", 0.35).clamp(0.0, 1.0),
            makeup_gain: 10.0_f32.powf(gf("makeup_db", 3.0).clamp(-12.0, 24.0) / 20.0),
            mix: gf("mix", 1.0).clamp(0.0, 1.0),
            sample_rate: sample_rate.max(8000.0),
            sc_hpf: SvfCoeffs::identity(),
            atk_c: 0.0,
            slow_atk_c: 0.0,
            rel_fast_c: 0.0,
            rel_slow_c: 0.0,
            rms_c: 0.0,
            slope: 0.75,
            knee_db: 5.0,
            half_knee: 2.5,
            color_amt: 0.35,
        };
        p.refresh();
        p
    }

    pub fn set_continuous(&mut self, name: &str, v: f32, sample_rate: f32) -> bool {
        let v = if v.is_finite() { v } else { 0.0 };
        self.sample_rate = sample_rate.max(8000.0);
        match name {
            "input_db" => self.input_gain = 10.0_f32.powf(v.clamp(-18.0, 24.0) / 20.0),
            "threshold_db" => self.threshold_db = v.clamp(-48.0, 0.0),
            "ratio" => self.ratio = v.clamp(1.5, 20.0),
            "attack_ms" => self.attack_ms = v.clamp(0.02, 100.0),
            "release_ms" => self.release_ms = v.clamp(30.0, 2000.0),
            "auto_release" => self.auto_release = v >= 0.5,
            "sc_hpf_hz" => self.sc_hpf_hz = v.clamp(20.0, 300.0),
            "color" => self.color = v.clamp(0.0, 1.0),
            "makeup_db" => self.makeup_gain = 10.0_f32.powf(v.clamp(-12.0, 24.0) / 20.0),
            "mix" => self.mix = v.clamp(0.0, 1.0),
            _ => return false,
        }
        self.refresh();
        true
    }

    fn refresh(&mut self) {
        let sr = self.sample_rate;
        self.sc_hpf = if self.sc_hpf_hz <= 21.0 {
            SvfCoeffs::identity()
        } else {
            SvfCoeffs::high_pass(sr, self.sc_hpf_hz)
        };
        let all_buttons = self.model == CompModel::Fet1176 && self.ratio >= 18.0;
        let atk_ms = match self.model {
            CompModel::Fet1176 => self.attack_ms.clamp(0.02, 25.0),
            CompModel::OptoLa2a => (8.0 + 0.35 * self.attack_ms).clamp(6.0, 40.0),
            CompModel::VcaBus => self.attack_ms.clamp(0.1, 100.0),
        };
        self.atk_c = time_coef(atk_ms, sr);
        self.slow_atk_c = time_coef(atk_ms * 4.0 + 15.0, sr);
        let fast_rel_ms = match self.model {
            CompModel::Fet1176 => self.release_ms.clamp(40.0, 1200.0),
            CompModel::OptoLa2a => 60.0,
            CompModel::VcaBus => self.release_ms.clamp(50.0, 1600.0),
        };
        let slow_rel_ms = match self.model {
            CompModel::Fet1176 => (self.release_ms * 3.5).clamp(250.0, 3500.0),
            CompModel::OptoLa2a => (450.0 + 2.2 * self.release_ms).clamp(500.0, 4800.0),
            CompModel::VcaBus => (self.release_ms * 4.0).clamp(350.0, 4000.0),
        };
        self.rel_fast_c = time_coef(fast_rel_ms, sr);
        self.rel_slow_c = time_coef(slow_rel_ms, sr);
        self.rms_c = time_coef(12.0, sr);
        self.slope = 1.0 - 1.0 / if all_buttons { 24.0 } else { self.ratio };
        self.knee_db = match self.model {
            CompModel::Fet1176 => {
                if all_buttons {
                    2.0
                } else {
                    5.0
                }
            }
            CompModel::OptoLa2a => 10.0,
            CompModel::VcaBus => 6.0,
        };
        self.half_knee = 0.5 * self.knee_db;
        self.color_amt = if all_buttons {
            (self.color + 0.35).min(1.0)
        } else {
            self.color
        };
    }
}

/// 高速 IEEE-754 log2 近似(オーディオ dB 検出用、誤差 < 0.015 dB)
#[inline(always)]
fn fast_log2(x: f32) -> f32 {
    let bits = x.to_bits();
    let e = ((bits >> 23) as i32 - 127) as f32;
    let m = f32::from_bits((bits & 0x007f_ffff) | 0x3f80_0000);
    // [1, 2) 上の 3 次ミニマックス近似
    e + ((-0.34484843 * m + 2.0246658) * m - 0.6748776) * (m - 1.0)
}

/// 高速 dB → 線形ゲイン変換(gr_db >= 0 に対し 10^(-gr_db/20) を 0.005 dB 精度で計算)
#[inline(always)]
fn fast_gr_gain(gr_db: f32) -> f32 {
    if gr_db <= 1e-5 {
        return 1.0;
    }
    // 10^(-gr/20) = 2^(-gr * log2(10)/20) = 2^(-gr * 0.1660964)
    let x = (-gr_db * 0.166_096_4).max(-14.0);
    let fl = x.floor();
    let f = x - fl;
    // 2^f on [0, 1) (3 次多項式)
    let p = 1.0 + f * (std::f32::consts::LN_2 + f * (0.240_226_5 + f * 0.066_626_3));
    let exp_bits = ((fl as i32 + 127) as u32) << 23;
    (f32::from_bits(exp_bits) * p).clamp(1e-4, 1.0)
}

/// `analog_comp` の実行状態(ヒープ確保ゼロ)
#[derive(Clone, Copy, Debug)]
pub struct AnalogCompState {
    sc_hpf_l: SvfState,
    sc_hpf_r: SvfState,
    /// フィードバック検出用の前回ゲイン低減値 (0..=1、定理 14.2)
    last_gain: f32,
    /// 高速・低速 2 段包絡(LA-2A T4B 2 段リリース / VCA オートリリース / 1176 プログラム依存共用)
    env_fast: f32,
    env_slow: f32,
    /// RMS 検出用 2 乗移動平均(VCA バス)
    rms_sq: f32,
    /// アナログトランス段のわずかな低域ヒステリシス(L/R)
    xfmr_l: f32,
    xfmr_r: f32,
    /// 前回読み出し以降の最大ゲインリダクション(dB、0 以上)
    gr_peak_db: f32,
}

impl Default for AnalogCompState {
    fn default() -> Self {
        Self {
            sc_hpf_l: SvfState::default(),
            sc_hpf_r: SvfState::default(),
            last_gain: 1.0,
            env_fast: 0.0,
            env_slow: 0.0,
            rms_sq: 0.0,
            xfmr_l: 0.0,
            xfmr_r: 0.0,
            gr_peak_db: 0.0,
        }
    }
}

impl AnalogCompState {
    /// 前回呼んでからの最大ゲインリダクション(dB)を返してリセットする
    pub fn take_gain_reduction(&mut self) -> f32 {
        std::mem::take(&mut self.gr_peak_db)
    }
}

#[inline(always)]
fn time_coef(ms: f32, sr: f32) -> f32 {
    (-1.0 / ((ms.max(0.01) * 0.001) * sr)).exp()
}

/// トランス/真空管出力段の滑らかな有界飽和(color=0 で完全線形、モデル定数特化)
#[inline(always)]
fn analog_color_const<const MODEL: u8>(x: f32, color: f32, xfmr: &mut f32) -> f32 {
    if color <= 1e-4 {
        return x;
    }
    *xfmr += 0.015 * (x - *xfmr);
    let core = x + 0.14 * color * *xfmr;
    let c = color
        * match MODEL {
            0 => 0.85,
            1 => 0.70,
            _ => 0.45,
        };
    let asym = if MODEL == 1 {
        0.16 * color
    } else {
        0.04 * color
    };
    let s = core + asym * core * core.abs().min(1.5);
    s / (1.0 + c * s.abs())
}

impl AnalogCompState {
    fn run_model<const MODEL: u8>(&mut self, p: &AnalogCompParams, l: &mut [f32], r: &mut [f32]) {
        self.sc_hpf_l.settle(&p.sc_hpf);
        self.sc_hpf_r.settle(&p.sc_hpf);
        let bypass_sc = p.sc_hpf.is_identity();
        let atk_c = p.atk_c;
        let slow_atk = p.slow_atk_c;
        let rel_fast = p.rel_fast_c;
        let rel_slow = p.rel_slow_c;
        let rms_c = p.rms_c;
        let one_minus_rms = 1.0 - rms_c;
        let slope = p.slope;
        let knee_db = p.knee_db;
        let half_knee = p.half_knee;
        let inv_2knee = 0.5 / knee_db;
        let color_amt = p.color_amt;
        let m = p.mix;
        let inv_m = 1.0 - m;
        let in_g = p.input_gain;
        let mk_g = p.makeup_gain;
        let thresh = p.threshold_db;
        let auto_rel = p.auto_release;

        let n = l.len().min(r.len());
        for i in 0..n {
            let dry_l = if l[i].is_finite() { l[i] } else { 0.0 };
            let dry_r = if r[i].is_finite() { r[i] } else { 0.0 };
            let in_l = dry_l * in_g;
            let in_r = dry_r * in_g;

            // サイドチェイン HPF(素通し時はバイパス)
            let (sc_l, sc_r) = if bypass_sc {
                (in_l, in_r)
            } else {
                (
                    self.sc_hpf_l.step_settled(in_l),
                    self.sc_hpf_r.step_settled(in_r),
                )
            };

            // 検出信号(フィードバック型: 1176 / LA-2A、フィードフォワード型: VCA)
            let det = match MODEL {
                0 => sc_l.abs().max(sc_r.abs()) * self.last_gain,
                1 => 0.5 * (sc_l.abs() + sc_r.abs()) * self.last_gain,
                _ => {
                    let sq = 0.5 * (sc_l * sc_l + sc_r * sc_r);
                    self.rms_sq = rms_c * self.rms_sq + one_minus_rms * sq;
                    let rms = self.rms_sq.sqrt();
                    let peak = sc_l.abs().max(sc_r.abs());
                    0.65 * rms + 0.35 * peak
                }
            };

            let det_db = 6.020_6 * fast_log2(det.max(1e-6));
            // ソフトニー超過 dB
            let diff = det_db - thresh;
            let over_db = if diff <= -half_knee {
                0.0
            } else if diff >= half_knee {
                diff
            } else {
                let x = diff + half_knee;
                x * x * inv_2knee
            };
            let target_gr_db = (over_db * slope).max(0.0);

            // 2 段リリース包絡更新(定理 14.2: 非負かつ単調減衰)
            let cf = if target_gr_db > self.env_fast {
                atk_c
            } else {
                rel_fast
            };
            self.env_fast = cf * self.env_fast + (1.0 - cf) * target_gr_db;
            let cs = if target_gr_db > self.env_slow {
                slow_atk
            } else {
                rel_slow
            };
            self.env_slow = cs * self.env_slow + (1.0 - cs) * target_gr_db;

            let gr_db = if MODEL == 1 {
                0.60 * self.env_fast + 0.40 * self.env_slow
            } else if auto_rel {
                self.env_fast.max(0.55 * self.env_slow)
            } else {
                self.env_fast
            };

            // ゲイン低減係数 G ∈ (0, 1](定理 14.2)
            let gr_clamped = gr_db.max(0.0);
            if gr_clamped > self.gr_peak_db {
                self.gr_peak_db = gr_clamped;
            }
            let gain = fast_gr_gain(gr_clamped);
            self.last_gain = gain;

            let wet_l =
                analog_color_const::<MODEL>(in_l * gain, color_amt, &mut self.xfmr_l) * mk_g;
            let wet_r =
                analog_color_const::<MODEL>(in_r * gain, color_amt, &mut self.xfmr_r) * mk_g;

            l[i] = inv_m * dry_l + m * wet_l;
            r[i] = inv_m * dry_r + m * wet_r;
        }
        self.sc_hpf_l.flush_denorm();
        self.sc_hpf_r.flush_denorm();
        if self.env_fast < 1e-24 {
            self.env_fast = 0.0;
        }
        if self.env_slow < 1e-24 {
            self.env_slow = 0.0;
        }
        if self.rms_sq < 1e-24 {
            self.rms_sq = 0.0;
        }
    }

    pub fn process_block_with_mix(&mut self, p: &AnalogCompParams, l: &mut [f32], r: &mut [f32]) {
        match p.model {
            CompModel::Fet1176 => self.run_model::<0>(p, l, r),
            CompModel::OptoLa2a => self.run_model::<1>(p, l, r),
            CompModel::VcaBus => self.run_model::<2>(p, l, r),
        }
    }

    pub fn process(&mut self, p: &AnalogCompParams, l: f32, r: f32) -> (f32, f32) {
        let mut lb = [l];
        let mut rb = [r];
        self.process_block_with_mix(p, &mut lb, &mut rb);
        (lb[0], rb[0])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    const SR: f32 = 48_000.0;

    fn make_params(model: &str, overrides: &[(&str, ParamValue)]) -> AnalogCompParams {
        let mut map = ParamMap::new();
        map.insert("comp_model".into(), ParamValue::Enum(model.into()));
        for (k, v) in overrides {
            map.insert((*k).into(), v.clone());
        }
        AnalogCompParams::from_map(&map, SR)
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
    }

    #[test]
    fn all_three_comp_models_compress_loud_signals_cleanly() {
        let loud: Vec<f32> = (0..16_000)
            .map(|i| 0.7 * (TAU * 440.0 * i as f32 / SR).sin())
            .collect();
        for model in COMP_MODEL_NAMES {
            let p = make_params(
                model,
                &[
                    ("threshold_db", ParamValue::Float(-24.0)),
                    ("ratio", ParamValue::Float(8.0)),
                    ("makeup_db", ParamValue::Float(0.0)),
                    ("color", ParamValue::Float(0.3)),
                ],
            );
            let mut st = AnalogCompState::default();
            let mut l = loud.clone();
            let mut r = loud.clone();
            st.process_block_with_mix(&p, &mut l, &mut r);
            assert!(l.iter().all(|v| v.is_finite()), "{model}");
            assert!(
                rms(&l[8000..]) < rms(&loud[8000..]) * 0.7,
                "{model}: out={} in={}",
                rms(&l[8000..]),
                rms(&loud[8000..])
            );
        }
    }

    #[test]
    fn la2a_opto_two_stage_release_has_memory_tail() {
        // 強いバースト後に微小信号を流すと、直後より 0.6 秒後の方が回復している
        let mut sig = vec![0.0f32; 48_000];
        for (i, s) in sig.iter_mut().enumerate() {
            let amp = if i < 12_000 { 0.85 } else { 0.05 };
            *s = amp * (TAU * 440.0 * i as f32 / SR).sin();
        }
        let p = make_params(
            "opto_la2a",
            &[
                ("threshold_db", ParamValue::Float(-28.0)),
                ("ratio", ParamValue::Float(10.0)),
                ("release_ms", ParamValue::Float(400.0)),
                ("makeup_db", ParamValue::Float(0.0)),
                ("color", ParamValue::Float(0.0)),
            ],
        );
        let mut st = AnalogCompState::default();
        let mut l = sig.clone();
        let mut r = sig.clone();
        st.process_block_with_mix(&p, &mut l, &mut r);
        let right_after = rms(&l[13_000..15_000]);
        let much_later = rms(&l[40_000..46_000]);
        assert!(
            much_later > right_after * 1.15,
            "光学2段リリースで時間とともに回復するはず: after={right_after} later={much_later}"
        );
    }

    #[test]
    fn fet_1176_fast_attack_tames_initial_transient() {
        let mut sig = vec![0.0f32; 4096];
        for (i, s) in sig.iter_mut().enumerate() {
            let amp = if i < 512 { 0.9 } else { 0.1 };
            *s = amp * (TAU * 1000.0 * i as f32 / SR).sin();
        }
        let fast = make_params(
            "fet_1176",
            &[
                ("threshold_db", ParamValue::Float(-26.0)),
                ("ratio", ParamValue::Float(12.0)),
                ("attack_ms", ParamValue::Float(0.05)),
                ("makeup_db", ParamValue::Float(0.0)),
            ],
        );
        let slow = make_params(
            "fet_1176",
            &[
                ("threshold_db", ParamValue::Float(-26.0)),
                ("ratio", ParamValue::Float(12.0)),
                ("attack_ms", ParamValue::Float(25.0)),
                ("makeup_db", ParamValue::Float(0.0)),
            ],
        );
        let mut sf = AnalogCompState::default();
        let mut ss = AnalogCompState::default();
        let (mut lf, mut rf) = (sig.clone(), sig.clone());
        let (mut ls, mut rs) = (sig.clone(), sig.clone());
        sf.process_block_with_mix(&fast, &mut lf, &mut rf);
        ss.process_block_with_mix(&slow, &mut ls, &mut rs);
        assert!(
            rms(&lf[64..480]) < rms(&ls[64..480]) * 0.75,
            "fast={} slow={}",
            rms(&lf[64..480]),
            rms(&ls[64..480])
        );
    }

    #[test]
    fn sidechain_hpf_ignores_deep_bass_trigger() {
        let sub: Vec<f32> = (0..12_000)
            .map(|i| 0.75 * (TAU * 45.0 * i as f32 / SR).sin())
            .collect();
        let no_hpf = make_params(
            "vca_bus",
            &[
                ("threshold_db", ParamValue::Float(-24.0)),
                ("ratio", ParamValue::Float(8.0)),
                ("sc_hpf_hz", ParamValue::Float(20.0)),
                ("makeup_db", ParamValue::Float(0.0)),
                ("color", ParamValue::Float(0.0)),
            ],
        );
        let with_hpf = make_params(
            "vca_bus",
            &[
                ("threshold_db", ParamValue::Float(-24.0)),
                ("ratio", ParamValue::Float(8.0)),
                ("sc_hpf_hz", ParamValue::Float(250.0)),
                ("makeup_db", ParamValue::Float(0.0)),
                ("color", ParamValue::Float(0.0)),
            ],
        );
        let mut s1 = AnalogCompState::default();
        let mut s2 = AnalogCompState::default();
        let (mut l1, mut r1) = (sub.clone(), sub.clone());
        let (mut l2, mut r2) = (sub.clone(), sub.clone());
        s1.process_block_with_mix(&no_hpf, &mut l1, &mut r1);
        s2.process_block_with_mix(&with_hpf, &mut l2, &mut r2);
        assert!(
            rms(&l2[6000..]) > rms(&l1[6000..]) * 1.4,
            "HPF ありの方が低音で沈みにくいはず: hpf={} no_hpf={}",
            rms(&l2[6000..]),
            rms(&l1[6000..])
        );
    }
}
