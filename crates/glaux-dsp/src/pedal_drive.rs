//! 定番ギタードライブペダル(`pedal_drive`)。
//!
//! 4 倍オーバーサンプリング(Halfband × 2 段)でエイリアシングを抑えつつ、
//! 4 種類の歴史的ペダル回路トポロジーを再現する。
//! - `ts_mid`: TS808/TS9 系(入力 HPF + 帰還ループ対称シリコンソフトクリップ + 中域押し出し)
//! - `rat_hard`: RAT 系(LM308 オペアンプのスルーレート制限 + 対称ハードクリップ + Filter LPF)
//! - `fuzz_ge`: ゲルマニウム Fuzz Face 系(入力レベル依存バイアスシフト + 非対称ゲルマニウム飽和)
//! - `klon_clean`: Klon Centaur 系(デュアルギャング・クリーンブレンド + 1 kHz 押し出しハードクリップ)
//!
//! 数学的保証は `proofs/GlauxTheory/AnalogFx.lean` の定理 14.1 に対応する。

use crate::effects::{SvfCoeffs, SvfState};
use crate::modfx::{e, f};
use crate::oversample::Halfband;
use glaux_core::{ParamMap, ParamSpec, ParamValue};
use std::f32::consts::TAU;

pub const PEDAL_MODEL_NAMES: [&str; 4] = ["ts_mid", "rat_hard", "fuzz_ge", "klon_clean"];

pub static PEDAL_DRIVE_SPECS: &[ParamSpec] = &[
    e(
        "pedal_model",
        "ペダル機種",
        &PEDAL_MODEL_NAMES,
        "ts_mid",
        "歪みペダルの回路モデル。ts_mid=中域が抜ける定番オーバードライブ(アンプ前段ブーストにも)、rat_hard=太く荒々しいハードクリップ歪み、fuzz_ge=入力強弱でクリーン〜毛羽立つゲルマニウムファズ、klon_clean=芯の残るデュアルギャング・クリーンブレンド歪み。",
    ),
    f(
        "drive",
        "ドライブ",
        None,
        0.0,
        1.0,
        0.48,
        "歪み量。0.1〜0.35 でアンプを押し上げるクリーン〜クランチブースト、0.5〜0.85 で濃いリード歪み。",
    ),
    f(
        "tone",
        "トーン",
        None,
        0.0,
        1.0,
        0.55,
        "ペダル固有のトーン回路。上げるほど明るく鋭く、下げると太く丸い高域ロールオフ。",
    ),
    f(
        "tight",
        "タイトさ",
        None,
        0.0,
        1.0,
        0.4,
        "歪み前の低域カット。ハイゲインアンプの前段で上げると低音弦の刻みが締まる。",
    ),
    f(
        "clean_blend",
        "クリーン混ぜ",
        None,
        0.0,
        1.0,
        0.0,
        "歪み回路と並列に原音(クリーン)を足す量。ベースやコードの輪郭を残したいときに 0.15〜0.45。",
    ),
    f(
        "level_db",
        "出力レベル",
        Some("dB"),
        -24.0,
        18.0,
        0.0,
        "ペダルの最終出力レベル。後段の tube_amp を強く押したいときは +3〜+10 dB へ。",
    ),
    f(
        "mix",
        "ミックス",
        None,
        0.0,
        1.0,
        1.0,
        "エフェクト全体の原音ミックス。通常は 1.0。",
    ),
];

pub fn catalog() -> crate::params::InstrumentInfo {
    crate::params::InstrumentInfo {
        name: "pedal_drive",
        description: "定番ギタードライブペダル(4 倍オーバーサンプリング: TS 中域押し出し / RAT ハードクリップ / ゲルマニウムファズ / Klon クリーンブレンド)。\
            tube_amp の前段に挿してブースター・歪み足しにも、単体歪みとしても使える。",
        params: PEDAL_DRIVE_SPECS,
        articulations: &[],
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PedalModel {
    TsMid,
    RatHard,
    FuzzGe,
    KlonClean,
}

impl PedalModel {
    pub fn parse(s: &str) -> Self {
        match s {
            "rat_hard" => PedalModel::RatHard,
            "fuzz_ge" => PedalModel::FuzzGe,
            "klon_clean" => PedalModel::KlonClean,
            _ => PedalModel::TsMid,
        }
    }
}

/// 焼き込まれたドライブペダルのパラメータ
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PedalDriveParams {
    pub model: PedalModel,
    pub drive: f32,
    pub tone: f32,
    pub tight: f32,
    pub clean_blend: f32,
    pub level_gain: f32,
    pub mix: f32,
    pub sample_rate: f32,
    pre_hp: SvfCoeffs,
    mid_focus: SvfCoeffs,
    post_tone: SvfCoeffs,
    post_lp: SvfCoeffs,
    dc_r: f32,
    ge_atk: f32,
    ge_rel: f32,
    slew_max: f32,
}

impl PedalDriveParams {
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
            model: PedalModel::parse(ge("pedal_model", "ts_mid")),
            drive: gf("drive", 0.48).clamp(0.0, 1.0),
            tone: gf("tone", 0.55).clamp(0.0, 1.0),
            tight: gf("tight", 0.4).clamp(0.0, 1.0),
            clean_blend: gf("clean_blend", 0.0).clamp(0.0, 1.0),
            level_gain: 10.0_f32.powf(gf("level_db", 0.0).clamp(-24.0, 18.0) / 20.0),
            mix: gf("mix", 1.0).clamp(0.0, 1.0),
            sample_rate: sample_rate.max(8000.0),
            pre_hp: SvfCoeffs::identity(),
            mid_focus: SvfCoeffs::identity(),
            post_tone: SvfCoeffs::identity(),
            post_lp: SvfCoeffs::identity(),
            dc_r: 0.999,
            ge_atk: 0.01,
            ge_rel: 0.001,
            slew_max: 0.25,
        };
        p.refresh();
        p
    }

    pub fn set_continuous(&mut self, name: &str, v: f32, sample_rate: f32) -> bool {
        let v = if v.is_finite() { v } else { 0.0 };
        self.sample_rate = sample_rate.max(8000.0);
        match name {
            "drive" => self.drive = v.clamp(0.0, 1.0),
            "tone" => self.tone = v.clamp(0.0, 1.0),
            "tight" => self.tight = v.clamp(0.0, 1.0),
            "clean_blend" => self.clean_blend = v.clamp(0.0, 1.0),
            "level_db" => self.level_gain = 10.0_f32.powf(v.clamp(-24.0, 18.0) / 20.0),
            "mix" => self.mix = v.clamp(0.0, 1.0),
            _ => return false,
        }
        self.refresh();
        true
    }

    fn refresh(&mut self) {
        let sr = self.sample_rate;
        match self.model {
            PedalModel::TsMid => {
                // TS 系: 入力低域カット(約 320〜760 Hz で低域の膨らみを締める) + 720 Hz 中域山
                let hp_hz = 180.0 + 560.0 * (0.35 + 0.65 * self.tight);
                self.pre_hp = SvfCoeffs::high_pass(sr, hp_hz);
                self.mid_focus = SvfCoeffs::bell(sr, 760.0, 0.9, 4.2 + 2.0 * self.drive);
                self.post_tone = SvfCoeffs::high_shelf(sr, 2200.0, (self.tone - 0.5) * 11.0);
                self.post_lp =
                    SvfCoeffs::low_pass(sr, (2600.0 + 5200.0 * self.tone).min(0.42 * sr));
            }
            PedalModel::RatHard => {
                // RAT 系: 広い低域〜タイト可変 + 1.1 kHz 押し出し + 特徴的な急峻 LPF
                let hp_hz = 55.0 + 260.0 * self.tight * self.tight;
                self.pre_hp = SvfCoeffs::high_pass(sr, hp_hz);
                self.mid_focus = SvfCoeffs::bell(sr, 1150.0, 0.85, 2.5);
                self.post_tone = SvfCoeffs::high_shelf(sr, 2800.0, (self.tone - 0.5) * 8.0);
                let lp_hz = 1100.0 * (9.5_f32).powf(self.tone);
                self.post_lp = SvfCoeffs::low_pass_q(sr, lp_hz.min(0.42 * sr), 0.78);
            }
            PedalModel::FuzzGe => {
                // ゲルマニウムファズ: 低域を太く残しつつ高域は甘く丸める
                let hp_hz = 32.0 + 140.0 * self.tight * self.tight;
                self.pre_hp = SvfCoeffs::high_pass(sr, hp_hz);
                self.mid_focus = SvfCoeffs::bell(sr, 420.0, 0.75, 2.2);
                self.post_tone = SvfCoeffs::high_shelf(sr, 1800.0, (self.tone - 0.45) * 9.0);
                self.post_lp =
                    SvfCoeffs::low_pass(sr, (1800.0 + 4600.0 * self.tone).min(0.42 * sr));
            }
            PedalModel::KlonClean => {
                // Klon 系: 1 kHz 付近の上品な押し出しと透明感ある高域シェルフ
                let hp_hz = 75.0 + 240.0 * self.tight * self.tight;
                self.pre_hp = SvfCoeffs::high_pass(sr, hp_hz);
                self.mid_focus = SvfCoeffs::bell(sr, 1020.0, 1.0, 3.2 * self.drive);
                self.post_tone = SvfCoeffs::high_shelf(sr, 2600.0, (self.tone - 0.5) * 12.0);
                self.post_lp =
                    SvfCoeffs::low_pass(sr, (4800.0 + 6000.0 * self.tone).min(0.43 * sr));
            }
        }
        let os_sr = sr * 4.0;
        self.dc_r = (-TAU * 16.0 / os_sr).exp();
        self.ge_atk = 1.0 - (-1.0 / (0.003 * os_sr)).exp();
        self.ge_rel = 1.0 - (-1.0 / (0.055 * os_sr)).exp();
        // LM308 スルーレート制限: 高ドライブほど丸く太いエッジに
        self.slew_max = (0.38 - 0.24 * self.drive) * (48_000.0 / sr).clamp(0.4, 2.0);
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct PedalChan {
    pre_hp: SvfState,
    mid_focus: SvfState,
    post_tone: SvfState,
    post_lp: SvfState,
    os1: Halfband,
    os2: [Halfband; 2],
    /// RAT LM308 スルーレート制限用
    slew_y: f32,
    /// ゲルマニウムファズの動的バイアス包絡
    ge_bias: f32,
    /// 出力 DC 除去
    dc_x: f32,
    dc_y: f32,
}

/// `pedal_drive` の実行状態(ヒープ確保ゼロ)
#[derive(Clone, Copy, Debug, Default)]
pub struct PedalDriveState {
    ch: [PedalChan; 2],
}

/// 定理 14.1 の有界ダイオード飽和 `x / (1 + k * |x|)`
#[inline(always)]
fn diode_clip(x: f32, k_pos: f32, k_neg: f32) -> f32 {
    if x >= 0.0 {
        x / (1.0 + k_pos * x)
    } else {
        x / (1.0 - k_neg * x)
    }
}

/// ハードクリップ寄り飽和(RAT / Klon 用: 急峻だが滑らかかつ厳密有界)
#[inline(always)]
fn hard_diode_clip(x: f32, knee: f32) -> f32 {
    let a = x.abs();
    if a <= knee {
        x
    } else {
        let exc = a - knee;
        let lim = knee + exc / (1.0 + 4.5 * exc);
        x.signum() * lim
    }
}

impl PedalChan {
    #[inline]
    fn settle(&mut self, p: &PedalDriveParams) {
        self.pre_hp.settle(&p.pre_hp);
        self.mid_focus.settle(&p.mid_focus);
        self.post_tone.settle(&p.post_tone);
        self.post_lp.settle(&p.post_lp);
    }

    #[inline]
    fn flush_denorm(&mut self) {
        self.pre_hp.flush_denorm();
        self.mid_focus.flush_denorm();
        self.post_tone.flush_denorm();
        self.post_lp.flush_denorm();
        if self.slew_y.abs() < 1e-24 {
            self.slew_y = 0.0;
        }
        if self.ge_bias.abs() < 1e-24 {
            self.ge_bias = 0.0;
        }
        if self.dc_x.abs() < 1e-24 {
            self.dc_x = 0.0;
        }
        if self.dc_y.abs() < 1e-24 {
            self.dc_y = 0.0;
        }
    }

    fn process_block<const MODEL: u8>(&mut self, p: &PedalDriveParams, buf: &mut [f32]) {
        self.settle(p);
        let dc_r = p.dc_r;
        let ge_atk = p.ge_atk;
        let ge_rel = p.ge_rel;
        let slew_max = p.slew_max;
        let d = p.drive;
        let d2 = d * d;
        let clean_blend = p.clean_blend;
        let wet_blend = 1.0 - clean_blend;
        let level_gain = p.level_gain;
        let ts_g = 1.4 + 18.0 * d2;
        let rat_g = 1.8 + 34.0 * d2;
        let fuzz_g = 1.5 + 28.0 * (0.25 * d + 0.75 * d2);
        let fuzz_bias_k = 0.18 + 0.24 * d;
        let klon_g = (1.3 + 22.0 * d2) * 0.75;
        let klon_blend = (0.12 + 0.88 * d).clamp(0.0, 1.0);
        let klon_dry_k = (1.0 - klon_blend) * 1.15;
        let klon_wet_k = klon_blend * 1.25;

        // 64 サンプル単位のスタックバッファで 4 倍レート非線形段をパイプライン化(ヒープ確保ゼロ)
        const CHUNK: usize = 64;
        let mut buf4 = [0.0f32; CHUNK * 4];
        let mut dry_x = [0.0f32; CHUNK];
        for chunk in buf.chunks_mut(CHUNK) {
            let len = chunk.len();
            let len4 = len * 4;

            for (i, &x_in) in chunk.iter().enumerate() {
                let x = if x_in.is_finite() {
                    x_in.clamp(-12.0, 12.0)
                } else {
                    0.0
                };
                dry_x[i] = x;
                let pre = self.pre_hp.step_settled(x);
                let (u0, u1) = self.os1.up(pre);
                let (a0, a1) = self.os2[0].up(u0);
                let (b0, b1) = self.os2[1].up(u1);
                let o = i * 4;
                buf4[o] = a0;
                buf4[o + 1] = a1;
                buf4[o + 2] = b0;
                buf4[o + 3] = b1;
            }

            let mut slew_y = self.slew_y;
            let mut ge_bias = self.ge_bias;
            let mut dc_x = self.dc_x;
            let mut dc_y = self.dc_y;
            for slot in &mut buf4[..len4] {
                let s = *slot;
                let shaped = match MODEL {
                    0 => {
                        let clipped = diode_clip(s * ts_g, 1.35, 1.42);
                        0.18 * s + 0.88 * clipped
                    }
                    1 => {
                        let target = (s * rat_g).clamp(-16.0, 16.0);
                        let diff = (target - slew_y).clamp(-slew_max, slew_max);
                        slew_y += diff;
                        hard_diode_clip(slew_y * 0.55, 0.32) * 1.15
                    }
                    2 => {
                        let driven = s * fuzz_g;
                        let env_in = driven.abs();
                        let c = if env_in > ge_bias { ge_atk } else { ge_rel };
                        ge_bias += c * (env_in - ge_bias);
                        let biased = driven - fuzz_bias_k * ge_bias.min(2.5);
                        diode_clip(biased, 0.95, 2.35) * 1.25
                    }
                    _ => {
                        let wet_clip = hard_diode_clip(s * klon_g, 0.42);
                        klon_dry_k * s + klon_wet_k * wet_clip
                    }
                };
                let dc = dc_r * (dc_y + shaped - dc_x);
                dc_x = shaped;
                dc_y = dc;
                *slot = dc;
            }
            self.slew_y = slew_y;
            self.ge_bias = ge_bias;
            self.dc_x = dc_x;
            self.dc_y = dc_y;

            for (i, sample) in chunk.iter_mut().enumerate() {
                let o = i * 4;
                let y0 = self.os2[0].down(buf4[o], buf4[o + 1]);
                let y1 = self.os2[1].down(buf4[o + 2], buf4[o + 3]);
                let mut y = self.os1.down(y0, y1);

                y = self.mid_focus.step_settled(y);
                y = self.post_tone.step_settled(y);
                y = self.post_lp.step_settled(y);

                let out = wet_blend * y + clean_blend * dry_x[i];
                *sample = out * level_gain;
            }
        }
        self.flush_denorm();
    }

    fn dispatch(&mut self, p: &PedalDriveParams, buf: &mut [f32]) {
        match p.model {
            PedalModel::TsMid => self.process_block::<0>(p, buf),
            PedalModel::RatHard => self.process_block::<1>(p, buf),
            PedalModel::FuzzGe => self.process_block::<2>(p, buf),
            PedalModel::KlonClean => self.process_block::<3>(p, buf),
        }
    }
}

impl PedalDriveState {
    fn process_core(&mut self, p: &PedalDriveParams, l: &mut [f32], r: &mut [f32]) {
        let n = l.len().min(r.len());
        if n == 0 {
            return;
        }
        let l = &mut l[..n];
        let r = &mut r[..n];
        let stereo = l.iter().zip(r.iter()).any(|(&a, &b)| (a - b).abs() > 1e-6);
        if stereo {
            self.ch[0].dispatch(p, l);
            self.ch[1].dispatch(p, r);
        } else {
            self.ch[0].dispatch(p, l);
            r.copy_from_slice(l);
        }
    }

    pub fn process_block_with_mix(&mut self, p: &PedalDriveParams, l: &mut [f32], r: &mut [f32]) {
        if p.mix >= 0.999 {
            self.process_core(p, l, r);
            return;
        }
        let mut dry_l = [0.0f32; 64];
        let mut dry_r = [0.0f32; 64];
        let n = l.len().min(r.len());
        let m = p.mix;
        let inv = 1.0 - m;
        let mut off = 0;
        while off < n {
            let len = (n - off).min(64);
            dry_l[..len].copy_from_slice(&l[off..off + len]);
            dry_r[..len].copy_from_slice(&r[off..off + len]);
            self.process_core(p, &mut l[off..off + len], &mut r[off..off + len]);
            for k in 0..len {
                l[off + k] = inv * dry_l[k] + m * l[off + k];
                r[off + k] = inv * dry_r[k] + m * r[off + k];
            }
            off += len;
        }
    }

    pub fn process(&mut self, p: &PedalDriveParams, l: f32, r: f32) -> (f32, f32) {
        let mut lb = [l];
        let mut rb = [r];
        self.process_block_with_mix(p, &mut lb, &mut rb);
        (lb[0], rb[0])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48_000.0;

    fn make_params(model: &str, overrides: &[(&str, ParamValue)]) -> PedalDriveParams {
        let mut map = ParamMap::new();
        map.insert("pedal_model".into(), ParamValue::Enum(model.into()));
        for (k, v) in overrides {
            map.insert((*k).into(), v.clone());
        }
        PedalDriveParams::from_map(&map, SR)
    }

    fn run(p: &PedalDriveParams, input: &[f32]) -> Vec<f32> {
        let mut st = PedalDriveState::default();
        let mut l = input.to_vec();
        let mut r = input.to_vec();
        st.process_block_with_mix(p, &mut l, &mut r);
        l
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
    }

    #[test]
    fn all_four_pedal_models_stay_bounded_and_audible() {
        let sig: Vec<f32> = (0..8192)
            .map(|i| 0.35 * (TAU * 220.0 * i as f32 / SR).sin())
            .collect();
        for model in PEDAL_MODEL_NAMES {
            let p = make_params(model, &[("drive", ParamValue::Float(0.75))]);
            let out = run(&p, &sig);
            assert!(out.iter().all(|v| v.is_finite()), "{model}");
            let lv = rms(&out[1024..]);
            assert!(lv > 0.08 && lv < 1.5, "{model}: rms={lv}");
        }
    }

    #[test]
    fn ts_mid_emphasizes_midrange_over_deep_sub() {
        let low: Vec<f32> = (0..8192)
            .map(|i| 0.25 * (TAU * 70.0 * i as f32 / SR).sin())
            .collect();
        let mid: Vec<f32> = (0..8192)
            .map(|i| 0.25 * (TAU * 760.0 * i as f32 / SR).sin())
            .collect();
        let p = make_params(
            "ts_mid",
            &[
                ("drive", ParamValue::Float(0.4)),
                ("tight", ParamValue::Float(0.6)),
            ],
        );
        let r_low = rms(&run(&p, &low)[2048..]);
        let r_mid = rms(&run(&p, &mid)[2048..]);
        assert!(r_mid > r_low * 2.0, "mid={r_mid} low={r_low}");
    }

    #[test]
    fn klon_clean_preserves_purity_at_zero_drive_and_saturates_at_high_drive() {
        let sig: Vec<f32> = (0..8192)
            .map(|i| 0.25 * (TAU * 330.0 * i as f32 / SR).sin())
            .collect();
        let clean = make_params("klon_clean", &[("drive", ParamValue::Float(0.0))]);
        let dirty = make_params("klon_clean", &[("drive", ParamValue::Float(0.9))]);
        let out_c = run(&clean, &sig);
        let out_d = run(&dirty, &sig);
        let thd = |x: &[f32]| -> f32 {
            let seg = &x[2048..6144];
            let amp = |hz: f32| -> f32 {
                let w = TAU * hz / SR;
                let (mut re, mut im) = (0.0f32, 0.0f32);
                for (i, &s) in seg.iter().enumerate() {
                    let a = w * i as f32;
                    re += s * a.cos();
                    im -= s * a.sin();
                }
                (re * re + im * im).sqrt()
            };
            (amp(660.0) + amp(990.0)) / amp(330.0).max(1e-9)
        };
        assert!(
            thd(&out_d) > thd(&out_c) * 4.0,
            "c={} d={}",
            thd(&out_c),
            thd(&out_d)
        );
    }

    #[test]
    fn fuzz_ge_cleans_up_on_soft_input_and_thickens_on_hard_input() {
        let soft: Vec<f32> = (0..8192)
            .map(|i| 0.04 * (TAU * 220.0 * i as f32 / SR).sin())
            .collect();
        let hard: Vec<f32> = (0..8192)
            .map(|i| 0.45 * (TAU * 220.0 * i as f32 / SR).sin())
            .collect();
        let p = make_params("fuzz_ge", &[("drive", ParamValue::Float(0.75))]);
        let out_s = run(&p, &soft);
        let out_h = run(&p, &hard);
        // 強打時は強く圧縮飽和してゲイン比が縮む(ソフト入力は線形に近い)
        let ratio_s = rms(&out_s[2048..]) / rms(&soft[2048..]);
        let ratio_h = rms(&out_h[2048..]) / rms(&hard[2048..]);
        assert!(
            ratio_s > ratio_h * 2.0,
            "soft_gain={ratio_s} hard_gain={ratio_h}"
        );
    }

    #[test]
    fn rat_tone_tames_high_frequency_content() {
        let sig: Vec<f32> = (0..8192)
            .map(|i| 0.25 * (TAU * 4200.0 * i as f32 / SR).sin())
            .collect();
        let dark = make_params("rat_hard", &[("tone", ParamValue::Float(0.1))]);
        let bright = make_params("rat_hard", &[("tone", ParamValue::Float(0.95))]);
        assert!(
            rms(&run(&dark, &sig)[2048..]) < rms(&run(&bright, &sig)[2048..]) * 0.45,
            "RAT トーンで高域がしっかり絞れるはず"
        );
    }

    #[test]
    #[ignore = "耳チェック用 Track O-3 ペダル・アナログコンプ・スプリング/プレート・テープ/BBD 試聴WAV生成"]
    fn render_track_o3_analog_fx_demo_reels() {
        use crate::analog_comp::{AnalogCompParams, AnalogCompState};
        use crate::analog_delay::{AnalogDelayParams, AnalogDelayState};
        use crate::analog_reverb::{AnalogReverbParams, AnalogReverbState};
        use crate::electric_string::{ElectricStringParams, ElectricStringVoice};
        use crate::tube_amp::{TubeAmpParams, TubeAmpState};
        use glaux_core::Articulation;
        use std::io::Write;
        use std::path::PathBuf;

        let out_dir = PathBuf::from(
            std::env::var("GLAUX_DEMO_DIR").unwrap_or_else(|_| "target/track_o_demos".to_owned()),
        );
        std::fs::create_dir_all(&out_dir).unwrap();

        let write_wav = |filename: &str, l: &[f32], r: &[f32]| {
            let n = l.len().min(r.len());
            let data_bytes = (n * 4) as u32;
            let mut f = std::fs::File::create(out_dir.join(filename)).unwrap();
            f.write_all(b"RIFF").unwrap();
            f.write_all(&(36 + data_bytes).to_le_bytes()).unwrap();
            f.write_all(b"WAVEfmt ").unwrap();
            f.write_all(&16u32.to_le_bytes()).unwrap();
            f.write_all(&1u16.to_le_bytes()).unwrap();
            f.write_all(&2u16.to_le_bytes()).unwrap();
            f.write_all(&(SR as u32).to_le_bytes()).unwrap();
            f.write_all(&(SR as u32 * 4).to_le_bytes()).unwrap();
            f.write_all(&4u16.to_le_bytes()).unwrap();
            f.write_all(&16u16.to_le_bytes()).unwrap();
            f.write_all(b"data").unwrap();
            f.write_all(&data_bytes.to_le_bytes()).unwrap();
            for i in 0..n {
                let sl = (l[i].clamp(-1.0, 1.0) * 32767.0) as i16;
                let sr = (r[i].clamp(-1.0, 1.0) * 32767.0) as i16;
                f.write_all(&sl.to_le_bytes()).unwrap();
                f.write_all(&sr.to_le_bytes()).unwrap();
            }
            let peak = l.iter().chain(r).fold(0.0f32, |m, v| m.max(v.abs()));
            let lv = rms(l);
            println!(
                "{filename}: peak={:.1} dBFS, rms={:.1} dBFS",
                20.0 * peak.max(1e-6).log10(),
                20.0 * lv.max(1e-6).log10()
            );
        };

        let map_of = |pairs: &[(&str, ParamValue)]| -> ParamMap {
            let mut m = ParamMap::new();
            for (k, v) in pairs {
                m.insert((*k).into(), v.clone());
            }
            m
        };
        let e_val = |s: &str| ParamValue::Enum(s.into());
        let f_val = |v: f64| ParamValue::Float(v);
        let midi_hz = |m: u8| 440.0 * 2.0f32.powf((m as f32 - 69.0) / 12.0);
        type Ev = (f32, f32, u8, f32, Articulation);

        let render_di = |model: &str, ov: &[(&str, ParamValue)], evs: &[Ev], total_sec: f32| {
            let mut gm = map_of(ov);
            gm.insert("model".into(), e_val(model));
            let gp = ElectricStringParams::from_map(&gm);
            let total = (total_sec * SR) as usize;
            let mut di = vec![0.0f32; total];
            for (idx, &(t0, dur, midi, vel, art)) in evs.iter().enumerate() {
                let start = (t0 * SR) as usize;
                let len = (dur * SR) as usize;
                if start >= total {
                    continue;
                }
                let mut v =
                    ElectricStringVoice::start(&gp, midi_hz(midi), vel, art, SR, idx as u32 + 1);
                let tail = (0.45 * SR) as usize;
                let end = (start + len + tail).min(total);
                let note_end = (start + len).min(total);
                let mut tmp = vec![0.0f32; end - start];
                let first = note_end - start;
                v.render_block(&gp, &mut tmp[..first], false);
                v.note_off();
                if end > note_end {
                    v.render_block(&gp, &mut tmp[first..], false);
                }
                for (i, s) in tmp.iter().enumerate() {
                    di[start + i] += *s;
                }
            }
            di
        };

        // 06: Les Paul -> TS Mid -> Brit Plexi -> Tape Echo (Dual) + EMT Plate
        let lead_ev: Vec<Ev> = vec![
            (0.00, 0.35, 57, 0.86, Articulation::Normal),
            (0.38, 0.35, 60, 0.88, Articulation::Normal),
            (0.76, 0.42, 62, 0.92, Articulation::Normal),
            (1.22, 0.55, 64, 0.94, Articulation::Vibrato),
            (1.90, 0.32, 67, 0.90, Articulation::Normal),
            (2.26, 0.32, 64, 0.88, Articulation::Normal),
            (2.62, 1.35, 69, 0.95, Articulation::Vibrato),
        ];
        {
            let di = render_di(
                "les_paul_humbucker",
                &[("tone", f_val(0.86))],
                &lead_ev,
                5.8,
            );
            let (mut l, mut r) = (di.clone(), di);
            let pp = PedalDriveParams::from_map(
                &map_of(&[
                    ("pedal_model", e_val("ts_mid")),
                    ("drive", f_val(0.38)),
                    ("tone", f_val(0.62)),
                    ("tight", f_val(0.55)),
                    ("level_db", f_val(3.0)),
                ]),
                SR,
            );
            PedalDriveState::default().process_block_with_mix(&pp, &mut l, &mut r);
            let ap = TubeAmpParams::from_map(
                &map_of(&[
                    ("amp_model", e_val("brit_plexi")),
                    ("gain", f_val(0.62)),
                    ("mid", f_val(0.66)),
                    ("master", f_val(0.56)),
                    ("output_db", f_val(-2.0)),
                    ("room", e_val("dead_booth")),
                ]),
                SR,
            );
            let mut abuf = vec![0.0f32; ap.buf_len()];
            TubeAmpState::default().process_block_with_mix(&ap, &mut abuf, &mut l, &mut r);
            let dp = AnalogDelayParams::from_map(
                &map_of(&[
                    ("delay_model", e_val("tape_echo")),
                    ("head_mode", e_val("dual")),
                    ("time_ms", f_val(380.0)),
                    ("feedback", f_val(0.42)),
                    ("tone", f_val(0.48)),
                    ("wow_flutter", f_val(0.32)),
                    ("mix", f_val(0.28)),
                ]),
                SR,
            );
            let mut dbuf = vec![0.0f32; dp.buf_len()];
            AnalogDelayState::default().process_block_with_mix(&dp, &mut dbuf, &mut l, &mut r);
            let rp = AnalogReverbParams::from_map(
                &map_of(&[
                    ("reverb_model", e_val("emt_plate")),
                    ("decay_s", f_val(2.4)),
                    ("predelay_ms", f_val(22.0)),
                    ("mix", f_val(0.22)),
                ]),
                SR,
            );
            let mut rbuf = vec![0.0f32; rp.buf_len()];
            AnalogReverbState::default().process_block_with_mix(&rp, &mut rbuf, &mut l, &mut r);
            write_wav("06_ts_plexi_tape_lead.wav", &l, &r);
        }

        // 07: Strat -> Fuzz Ge -> Clean Twin -> Spring Tank (サーフ/サイケデリック)
        let fuzz_ev: Vec<Ev> = vec![
            (0.00, 0.25, 40, 0.45, Articulation::Normal),
            (0.30, 0.25, 47, 0.50, Articulation::Normal),
            (0.60, 0.30, 52, 0.55, Articulation::Normal),
            (1.10, 0.45, 55, 0.94, Articulation::Accent),
            (1.62, 0.35, 52, 0.92, Articulation::Accent),
            (2.02, 0.40, 50, 0.92, Articulation::Accent),
            (2.50, 1.10, 47, 0.96, Articulation::Vibrato),
        ];
        {
            let di = render_di("strat_single", &[("tone", f_val(0.82))], &fuzz_ev, 5.2);
            let (mut l, mut r) = (di.clone(), di);
            let pp = PedalDriveParams::from_map(
                &map_of(&[
                    ("pedal_model", e_val("fuzz_ge")),
                    ("drive", f_val(0.78)),
                    ("tone", f_val(0.55)),
                ]),
                SR,
            );
            PedalDriveState::default().process_block_with_mix(&pp, &mut l, &mut r);
            let ap = TubeAmpParams::from_map(
                &map_of(&[
                    ("amp_model", e_val("clean_twin")),
                    ("gain", f_val(0.3)),
                    ("master", f_val(0.52)),
                    ("output_db", f_val(-3.0)),
                    ("room", e_val("wood_room")),
                ]),
                SR,
            );
            let mut abuf = vec![0.0f32; ap.buf_len()];
            TubeAmpState::default().process_block_with_mix(&ap, &mut abuf, &mut l, &mut r);
            let rp = AnalogReverbParams::from_map(
                &map_of(&[
                    ("reverb_model", e_val("spring_tank")),
                    ("decay_s", f_val(2.4)),
                    ("drip", f_val(0.78)),
                    ("mix", f_val(0.30)),
                ]),
                SR,
            );
            let mut rbuf = vec![0.0f32; rp.buf_len()];
            AnalogReverbState::default().process_block_with_mix(&rp, &mut rbuf, &mut l, &mut r);
            write_wav("07_fuzz_spring_psych.wav", &l, &r);
        }

        // 08: Strat -> LA-2A Opto -> Clean Twin -> BBD Chorus + EMT Plate
        let chorus_ev: Vec<Ev> = vec![
            (0.00, 1.4, 45, 0.78, Articulation::Normal),
            (0.28, 1.2, 52, 0.74, Articulation::Normal),
            (0.56, 1.2, 56, 0.76, Articulation::Normal),
            (0.84, 1.2, 60, 0.80, Articulation::Normal),
            (1.12, 1.3, 64, 0.78, Articulation::Normal),
            (1.65, 1.6, 41, 0.80, Articulation::Normal),
            (1.93, 1.4, 48, 0.76, Articulation::Normal),
            (2.21, 1.4, 52, 0.78, Articulation::Normal),
            (2.49, 1.4, 57, 0.82, Articulation::Normal),
            (2.77, 1.6, 60, 0.80, Articulation::Normal),
        ];
        {
            let di = render_di("strat_single", &[("tone", f_val(0.9))], &chorus_ev, 5.5);
            let (mut l, mut r) = (di.clone(), di);
            let cp = AnalogCompParams::from_map(
                &map_of(&[
                    ("comp_model", e_val("opto_la2a")),
                    ("threshold_db", f_val(-22.0)),
                    ("ratio", f_val(5.0)),
                    ("color", f_val(0.35)),
                    ("makeup_db", f_val(2.5)),
                ]),
                SR,
            );
            AnalogCompState::default().process_block_with_mix(&cp, &mut l, &mut r);
            let ap = TubeAmpParams::from_map(
                &map_of(&[
                    ("amp_model", e_val("clean_twin")),
                    ("gain", f_val(0.22)),
                    ("master", f_val(0.48)),
                    ("room", e_val("wood_room")),
                ]),
                SR,
            );
            let mut abuf = vec![0.0f32; ap.buf_len()];
            TubeAmpState::default().process_block_with_mix(&ap, &mut abuf, &mut l, &mut r);
            let dp = AnalogDelayParams::from_map(
                &map_of(&[
                    ("delay_model", e_val("bbd_chorus")),
                    ("time_ms", f_val(280.0)),
                    ("wow_flutter", f_val(0.58)),
                    ("mod_rate_hz", f_val(0.8)),
                    ("width", f_val(1.0)),
                    ("mix", f_val(0.48)),
                ]),
                SR,
            );
            let mut dbuf = vec![0.0f32; dp.buf_len()];
            AnalogDelayState::default().process_block_with_mix(&dp, &mut dbuf, &mut l, &mut r);
            let rp = AnalogReverbParams::from_map(
                &map_of(&[
                    ("reverb_model", e_val("emt_plate")),
                    ("decay_s", f_val(2.3)),
                    ("predelay_ms", f_val(18.0)),
                    ("mix", f_val(0.22)),
                ]),
                SR,
            );
            let mut rbuf = vec![0.0f32; rp.buf_len()];
            AnalogReverbState::default().process_block_with_mix(&rp, &mut rbuf, &mut l, &mut r);
            write_wav("08_strat_la2a_bbd_chorus.wav", &l, &r);
        }

        // 09: Precision Bass -> 1176 FET -> Bass SVT
        let bass_ev: Vec<Ev> = vec![
            (0.00, 0.35, 28, 0.94, Articulation::Accent),
            (0.38, 0.18, 28, 0.78, Articulation::PalmMute),
            (0.60, 0.25, 31, 0.88, Articulation::Normal),
            (0.88, 0.25, 33, 0.92, Articulation::Accent),
            (1.18, 0.38, 35, 0.94, Articulation::Accent),
            (1.62, 0.20, 40, 0.95, Articulation::Accent),
            (1.88, 0.25, 38, 0.86, Articulation::Normal),
            (2.18, 0.25, 35, 0.88, Articulation::Normal),
            (2.48, 0.35, 33, 0.90, Articulation::Accent),
            (2.88, 0.90, 28, 0.95, Articulation::Accent),
        ];
        {
            let di = render_di(
                "precision_bass",
                &[("pick_hardness", f_val(0.62))],
                &bass_ev,
                4.3,
            );
            let (mut l, mut r) = (di.clone(), di);
            let cp = AnalogCompParams::from_map(
                &map_of(&[
                    ("comp_model", e_val("fet_1176")),
                    ("threshold_db", f_val(-22.0)),
                    ("ratio", f_val(8.0)),
                    ("attack_ms", f_val(0.4)),
                    ("release_ms", f_val(120.0)),
                    ("sc_hpf_hz", f_val(90.0)),
                    ("color", f_val(0.45)),
                    ("makeup_db", f_val(3.0)),
                ]),
                SR,
            );
            AnalogCompState::default().process_block_with_mix(&cp, &mut l, &mut r);
            let ap = TubeAmpParams::from_map(
                &map_of(&[
                    ("amp_model", e_val("bass_svt")),
                    ("gain", f_val(0.46)),
                    ("bass", f_val(0.58)),
                    ("mid", f_val(0.62)),
                    ("treble", f_val(0.58)),
                    ("master", f_val(0.54)),
                    ("output_db", f_val(-2.0)),
                    ("room", e_val("dry_close")),
                ]),
                SR,
            );
            let mut abuf = vec![0.0f32; ap.buf_len()];
            TubeAmpState::default().process_block_with_mix(&ap, &mut abuf, &mut l, &mut r);
            write_wav("09_bass_1176_svt_punch.wav", &l, &r);
        }
    }
}
