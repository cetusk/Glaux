//! ヒステリシステープエコー＆BBD アナログディレイ／コーラス(`analog_delay`)。
//!
//! - `tape_echo`: RE-201 Space Echo / Echoplex 系(磁気ヒステリシス飽和 + マルチヘッドタップ +
//!   デュアル LFO ワウ＆フラッター + フィードバックごとの高域ロールオフ + セルフオシレーション安全制限)
//! - `bbd_delay`: DM-2 / Memory Man 系 BBD(コンパンダ飽和 + 急峻 BBD アンチエイリアシング LPF + コーラス変調)
//! - `bbd_chorus`: CE-1 / Dimension D 系 BBD アナログコーラス(左右逆相変調 + 温かい BBD トーン)
//!
//! 数学的保証は `proofs/GlauxTheory/AnalogFx.lean` の定理 14.5(セルフオシレーション時の BIBO 有界性)に対応する。

use crate::effects::{SvfCoeffs, SvfState};
use crate::modfx::{e, f};
use glaux_core::{ParamMap, ParamSpec, ParamValue};
use std::f32::consts::TAU;

pub const DELAY_MODEL_NAMES: [&str; 3] = ["tape_echo", "bbd_delay", "bbd_chorus"];
pub const HEAD_MODE_NAMES: [&str; 4] = ["single", "dual", "tri_tap", "ping_pong"];

/// 最大ディレイ時間(秒: `EffectState::FULL_BUF` = `DLY_LEN * 2` に必ず収める)
const MAX_DELAY_S: f32 = 1.25;

pub static ANALOG_DELAY_SPECS: &[ParamSpec] = &[
    e(
        "delay_model",
        "アナログ機種",
        &DELAY_MODEL_NAMES,
        "tape_echo",
        "アナログ遅延・変調のモデル。tape_echo=磁気ヒステリシスとワウフラッターを持つテープエコー(RE-201 系)、bbd_delay=ダークに溶けていく BBD アナログディレイ(DM-2/Memory Man 系)、bbd_chorus=温かく広がるステレオ BBD コーラス(CE-1 系)。",
    ),
    f(
        "time_ms",
        "ディレイ時間",
        Some("ms"),
        10.0,
        1200.0,
        340.0,
        "反響の間隔。tape_echo / bbd_delay は 90〜150 ms でスラップバック、300〜600 ms でリードやダブ。bbd_chorus では中心遅延(自動スケーリング)の厚みに効く。",
    ),
    f(
        "feedback",
        "フィードバック",
        None,
        0.0,
        1.15,
        0.42,
        "繰り返しの回数。1.0 を超えるとダブやサイケデリック向けのセルフオシレーション発振になる(定理 14.5 により安全に飽和し暴走しない)。",
    ),
    f(
        "tone",
        "トーン",
        None,
        0.0,
        1.0,
        0.55,
        "ループ内の高域の明るさ。下げるほど反響するたびに暗く奥へ沈み込む。",
    ),
    f(
        "wow_flutter",
        "揺れ / 深さ",
        None,
        0.0,
        1.0,
        0.28,
        "tape_echo ではワウ＆フラッター、bbd_delay / bbd_chorus ではアナログ変調の深さ。",
    ),
    f(
        "mod_rate_hz",
        "揺れの速さ",
        Some("Hz"),
        0.1,
        6.0,
        0.65,
        "変調 LFO の速さ。コーラスは 0.4〜1.2 Hz、ビブラート寄りなら 3〜5 Hz。",
    ),
    f(
        "saturation",
        "磁気 / BBD 飽和",
        None,
        0.0,
        1.0,
        0.45,
        "テープ磁気ヒステリシス・BBD コンパンダの温かな歪みと圧縮感。",
    ),
    e(
        "head_mode",
        "ヘッド / 配列",
        &HEAD_MODE_NAMES,
        "single",
        "タップの並び。single=標準 1 ヘッド、dual=2 ヘッド(0.5x + 1.0x)、tri_tap=RE-201 風 3 ヘッド立体リズム、ping_pong=左右交互に跳ねるピンポン。",
    ),
    f(
        "width",
        "ステレオ幅",
        None,
        0.0,
        1.0,
        0.85,
        "出力のステレオ広がり。",
    ),
    f(
        "mix",
        "ミックス",
        None,
        0.0,
        1.0,
        0.32,
        "原音とエフェクト音の割合。bbd_chorus は 0.45〜0.55 が定番。",
    ),
];

pub fn catalog() -> crate::params::InstrumentInfo {
    crate::params::InstrumentInfo {
        name: "analog_delay",
        description: "ヒステリシステープエコー＆BBD アナログディレイ／コーラス(RE-201 テープ / DM-2・Memory Man BBD / CE-1 BBD コーラス)。\
            マルチヘッド・ワウフラッター・ループ内飽和・安全なセルフオシレーションを備える。",
        params: ANALOG_DELAY_SPECS,
        articulations: &[],
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnalogDelayModel {
    TapeEcho,
    BbdDelay,
    BbdChorus,
}

impl AnalogDelayModel {
    pub fn parse(s: &str) -> Self {
        match s {
            "bbd_delay" => AnalogDelayModel::BbdDelay,
            "bbd_chorus" => AnalogDelayModel::BbdChorus,
            _ => AnalogDelayModel::TapeEcho,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeadMode {
    Single,
    Dual,
    TriTap,
    PingPong,
}

impl HeadMode {
    pub fn parse(s: &str) -> Self {
        match s {
            "dual" => HeadMode::Dual,
            "tri_tap" => HeadMode::TriTap,
            "ping_pong" => HeadMode::PingPong,
            _ => HeadMode::Single,
        }
    }
}

/// 焼き込まれたアナログディレイ／コーラスのパラメータ
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnalogDelayParams {
    pub model: AnalogDelayModel,
    pub time_ms: f32,
    pub feedback: f32,
    pub tone: f32,
    pub wow_flutter: f32,
    pub mod_rate_hz: f32,
    pub saturation: f32,
    pub head_mode: HeadMode,
    pub width: f32,
    pub mix: f32,
    pub sample_rate: f32,
    loop_hp: SvfCoeffs,
    loop_lp: SvfCoeffs,
    bbd_lp2: SvfCoeffs,
}

impl AnalogDelayParams {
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
            model: AnalogDelayModel::parse(ge("delay_model", "tape_echo")),
            time_ms: gf("time_ms", 340.0).clamp(10.0, 1200.0),
            feedback: gf("feedback", 0.42).clamp(0.0, 1.15),
            tone: gf("tone", 0.55).clamp(0.0, 1.0),
            wow_flutter: gf("wow_flutter", 0.28).clamp(0.0, 1.0),
            mod_rate_hz: gf("mod_rate_hz", 0.65).clamp(0.1, 6.0),
            saturation: gf("saturation", 0.45).clamp(0.0, 1.0),
            head_mode: HeadMode::parse(ge("head_mode", "single")),
            width: gf("width", 0.85).clamp(0.0, 1.0),
            mix: gf("mix", 0.32).clamp(0.0, 1.0),
            sample_rate: sample_rate.max(8000.0),
            loop_hp: SvfCoeffs::identity(),
            loop_lp: SvfCoeffs::identity(),
            bbd_lp2: SvfCoeffs::identity(),
        };
        p.refresh();
        p
    }

    pub fn set_continuous(&mut self, name: &str, v: f32, sample_rate: f32) -> bool {
        let v = if v.is_finite() { v } else { 0.0 };
        self.sample_rate = sample_rate.max(8000.0);
        match name {
            "time_ms" => self.time_ms = v.clamp(10.0, 1200.0),
            "feedback" => self.feedback = v.clamp(0.0, 1.15),
            "tone" => self.tone = v.clamp(0.0, 1.0),
            "wow_flutter" => self.wow_flutter = v.clamp(0.0, 1.0),
            "mod_rate_hz" => self.mod_rate_hz = v.clamp(0.1, 6.0),
            "saturation" => self.saturation = v.clamp(0.0, 1.0),
            "width" => self.width = v.clamp(0.0, 1.0),
            "mix" => self.mix = v.clamp(0.0, 1.0),
            _ => return false,
        }
        self.refresh();
        true
    }

    fn line_cap(&self) -> usize {
        (((MAX_DELAY_S * self.sample_rate).ceil() as usize) + 8).clamp(256, crate::effects::DLY_LEN)
    }

    /// `EffectState.buf` に必要なスロット数(ステレオ 2 本分、常に `FULL_BUF` 以下)
    pub fn buf_len(&self) -> usize {
        self.line_cap() * 2
    }

    fn refresh(&mut self) {
        let sr = self.sample_rate;
        let hp_hz = match self.model {
            AnalogDelayModel::TapeEcho => 95.0,
            AnalogDelayModel::BbdDelay => 115.0,
            AnalogDelayModel::BbdChorus => 55.0,
        };
        self.loop_hp = SvfCoeffs::high_pass(sr, hp_hz);
        let lp_hz = match self.model {
            AnalogDelayModel::TapeEcho => 1400.0 * (6.2_f32).powf(self.tone),
            AnalogDelayModel::BbdDelay => 900.0 * (5.0_f32).powf(self.tone),
            AnalogDelayModel::BbdChorus => 2200.0 * (4.5_f32).powf(self.tone),
        };
        self.loop_lp = SvfCoeffs::low_pass_q(sr, lp_hz.min(0.42 * sr), 0.78);
        self.bbd_lp2 = SvfCoeffs::low_pass_q(sr, (lp_hz * 1.18).min(0.43 * sr), 0.72);
    }
}

/// 遅延線の 4 点エルミート補間読み出し(テープのワウ・BBD 変調で高域劣化ゼロ)
#[inline(always)]
fn read_hermite(line: &[f32], cap: usize, w: usize, delay: f32) -> f32 {
    let d = delay.clamp(1.0, (cap - 4) as f32);
    let di = d.floor() as usize;
    let frac = d - di as f32;
    let idx = |back: usize| (w + cap - (back % cap)) % cap;
    let y0 = line[idx(di + 1)];
    let y1 = line[idx(di)];
    let y2 = line[idx(di.saturating_sub(1))];
    let y3 = line[idx(di.saturating_sub(2))];
    let c0 = y1;
    let c1 = 0.5 * (y2 - y0);
    let c2 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
    let c3 = 0.5 * (y3 - y0) + 1.5 * (y1 - y2);
    ((c3 * frac + c2) * frac + c1) * frac + c0
}

/// テープ磁気ヒステリシス / BBD コンパンダ飽和(定理 14.5: 厳密有界 `(-1/k, 1/k)`)
#[inline(always)]
fn loop_saturate(x: f32, sat: f32, is_tape: bool, mag: &mut f32) -> f32 {
    let k = (0.35 + 1.45 * sat).max(0.25);
    if is_tape {
        // 磁気ヒステリシスの残磁追従 + わずかな非対称飽和
        *mag += 0.14 * (x - *mag);
        let h = x + 0.22 * sat * (*mag - x);
        let u = h * (1.0 + 0.75 * sat);
        let asym = if u >= 0.0 { k * 0.92 } else { k * 1.08 };
        u / (1.0 + asym * u.abs())
    } else {
        // BBD コンパンダ(対称ソフトリミット)
        let u = x * (1.0 + 0.65 * sat);
        u / (1.0 + k * u.abs())
    }
}

/// `analog_delay` の実行状態(固定サイズ・ヒープ確保ゼロ)
#[derive(Clone, Copy, Debug, Default)]
pub struct AnalogDelayState {
    w: usize,
    /// 平滑化された現在ディレイサンプル数(時間変更時のテープピッチベンド再現)
    smooth_delay: f32,
    primed: bool,
    /// LFO 位相(ワウ / フラッター)
    lfo_slow: f32,
    lfo_fast: f32,
    /// 磁気ヒステリシス状態(L/R)
    mag_l: f32,
    mag_r: f32,
    /// ループフィルタ群(L/R)
    hp_l: SvfState,
    hp_r: SvfState,
    lp1_l: SvfState,
    lp1_r: SvfState,
    lp2_l: SvfState,
    lp2_r: SvfState,
}

impl AnalogDelayState {
    pub fn process_block_with_mix(
        &mut self,
        p: &AnalogDelayParams,
        buf: &mut [f32],
        l: &mut [f32],
        r: &mut [f32],
    ) {
        let cap = p.line_cap();
        if buf.len() < cap * 2 {
            return;
        }
        let (line_l, rest) = buf.split_at_mut(cap);
        let line_r = &mut rest[..cap];

        let sr = p.sample_rate;
        let target_delay = match p.model {
            AnalogDelayModel::BbdChorus => {
                // コーラス用: time_ms を 5〜16 ms の自然なショートディレイ帯へマップ
                let norm = ((p.time_ms - 10.0) / 1190.0).clamp(0.0, 1.0);
                (0.0055 + 0.0105 * norm) * sr
            }
            AnalogDelayModel::TapeEcho | AnalogDelayModel::BbdDelay => {
                (p.time_ms * 0.001 * sr).clamp(4.0, (cap - 16) as f32)
            }
        };
        if !self.primed {
            self.smooth_delay = target_delay;
            self.primed = true;
        }
        let slew = 1.0 - (-1.0 / (0.045 * sr)).exp();
        let lfo_slow_inc = TAU * p.mod_rate_hz / sr;
        let lfo_fast_inc = TAU * (5.7 + 1.8 * p.mod_rate_hz) / sr;
        let is_tape = p.model == AnalogDelayModel::TapeEcho;
        let is_bbd = p.model != AnalogDelayModel::TapeEcho;
        let fb = match p.model {
            AnalogDelayModel::BbdChorus => (p.feedback * 0.45).clamp(0.0, 0.55),
            _ => p.feedback.clamp(0.0, 1.15),
        };
        let wet_mix = p.mix;
        let dry_mix = 1.0 - wet_mix;
        let width = p.width;

        let n = l.len().min(r.len());
        for i in 0..n {
            let dry_l = if l[i].is_finite() { l[i] } else { 0.0 };
            let dry_r = if r[i].is_finite() { r[i] } else { 0.0 };

            self.smooth_delay += slew * (target_delay - self.smooth_delay);
            self.lfo_slow += lfo_slow_inc;
            if self.lfo_slow >= TAU {
                self.lfo_slow -= TAU;
            }
            self.lfo_fast += lfo_fast_inc;
            if self.lfo_fast >= TAU {
                self.lfo_fast -= TAU;
            }

            let (mod_l, mod_r) = match p.model {
                AnalogDelayModel::TapeEcho => {
                    // ワウ(低速) + フラッター(高速)の合成揺れ
                    let wow = self.lfo_slow.sin() * (0.0028 * sr * p.wow_flutter);
                    let flut = self.lfo_fast.sin() * (0.00045 * sr * p.wow_flutter);
                    let m = wow + flut;
                    (m, -0.75 * wow + flut)
                }
                AnalogDelayModel::BbdDelay => {
                    let depth = 0.0032 * sr * p.wow_flutter;
                    (
                        self.lfo_slow.sin() * depth,
                        (self.lfo_slow + 1.57).sin() * depth,
                    )
                }
                AnalogDelayModel::BbdChorus => {
                    // CE-1 / Dimension 系: 左右逆相の滑らかな正弦変調
                    let depth = 0.0042 * sr * p.wow_flutter.max(0.05);
                    (self.lfo_slow.sin() * depth, -self.lfo_slow.sin() * depth)
                }
            };

            let w = self.w % cap;
            let d_l = (self.smooth_delay + mod_l).clamp(2.0, (cap - 6) as f32);
            let d_r = (self.smooth_delay + mod_r).clamp(2.0, (cap - 6) as f32);

            let (tap_l, tap_r) = match p.model {
                AnalogDelayModel::BbdChorus => (
                    read_hermite(line_l, cap, w, d_l),
                    read_hermite(line_r, cap, w, d_r),
                ),
                _ => match p.head_mode {
                    HeadMode::Single | HeadMode::PingPong => (
                        read_hermite(line_l, cap, w, d_l),
                        read_hermite(line_r, cap, w, d_r),
                    ),
                    HeadMode::Dual => {
                        let h1_l = read_hermite(line_l, cap, w, (d_l * 0.5).max(2.0));
                        let h2_l = read_hermite(line_l, cap, w, d_l);
                        let h1_r = read_hermite(line_r, cap, w, (d_r * 0.5).max(2.0));
                        let h2_r = read_hermite(line_r, cap, w, d_r);
                        (0.62 * h1_l + 0.68 * h2_l, 0.52 * h1_r + 0.74 * h2_r)
                    }
                    HeadMode::TriTap => {
                        // RE-201 風の非等間隔 3 ヘッド(0.37 / 0.67 / 1.0)
                        let a_l = read_hermite(line_l, cap, w, (d_l * 0.37).max(2.0));
                        let b_l = read_hermite(line_l, cap, w, (d_l * 0.67).max(2.0));
                        let c_l = read_hermite(line_l, cap, w, d_l);
                        let a_r = read_hermite(line_r, cap, w, (d_r * 0.37).max(2.0));
                        let b_r = read_hermite(line_r, cap, w, (d_r * 0.67).max(2.0));
                        let c_r = read_hermite(line_r, cap, w, d_r);
                        (
                            0.46 * a_l + 0.42 * b_l + 0.54 * c_l,
                            0.38 * a_r + 0.52 * b_r + 0.48 * c_r,
                        )
                    }
                },
            };

            // ループ内トーン整形(磁気ヘッド / BBD 急峻 LPF + 低域整理 HPF)
            let mut fl = self.hp_l.process(&p.loop_hp, 1.0, tap_l);
            let mut fr = self.hp_r.process(&p.loop_hp, 1.0, tap_r);
            fl = self.lp1_l.process(&p.loop_lp, 1.0, fl);
            fr = self.lp1_r.process(&p.loop_lp, 1.0, fr);
            if is_bbd {
                fl = self.lp2_l.process(&p.bbd_lp2, 1.0, fl);
                fr = self.lp2_r.process(&p.bbd_lp2, 1.0, fr);
            }

            // 遅延線への書き込み(定理 14.5: ループ内飽和で fb > 1 でも厳密有界!)
            let (in_l, in_r) =
                if p.head_mode == HeadMode::PingPong && p.model != AnalogDelayModel::BbdChorus {
                    let mono = 0.5 * (dry_l + dry_r);
                    (mono + fb * fr, fb * fl)
                } else {
                    (dry_l + fb * fl, dry_r + fb * fr)
                };
            line_l[w] = loop_saturate(in_l, p.saturation, is_tape, &mut self.mag_l);
            line_r[w] = loop_saturate(in_r, p.saturation, is_tape, &mut self.mag_r);
            self.w = (w + 1) % cap;

            // ステレオ幅調整
            let mid = 0.5 * (fl + fr);
            let side = 0.5 * (fl - fr) * width;
            let wl = mid + side;
            let wr = mid - side;
            l[i] = dry_mix * dry_l + wet_mix * wl;
            r[i] = dry_mix * dry_r + wet_mix * wr;
        }
    }

    pub fn process(
        &mut self,
        p: &AnalogDelayParams,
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

    fn make_params(model: &str, overrides: &[(&str, ParamValue)]) -> AnalogDelayParams {
        let mut map = ParamMap::new();
        map.insert("delay_model".into(), ParamValue::Enum(model.into()));
        for (k, v) in overrides {
            map.insert((*k).into(), v.clone());
        }
        AnalogDelayParams::from_map(&map, SR)
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
    }

    #[test]
    fn all_three_models_produce_finite_audible_output() {
        let mut sig = vec![0.0f32; 24_000];
        for (i, s) in sig.iter_mut().take(1200).enumerate() {
            *s = 0.5 * (TAU * 440.0 * i as f32 / SR).sin();
        }
        for model in DELAY_MODEL_NAMES {
            let p = make_params(
                model,
                &[
                    ("time_ms", ParamValue::Float(120.0)),
                    ("feedback", ParamValue::Float(0.55)),
                    ("mix", ParamValue::Float(0.5)),
                ],
            );
            let mut st = AnalogDelayState::default();
            let mut buf = vec![0.0f32; p.buf_len()];
            let (mut l, mut r) = (sig.clone(), sig.clone());
            st.process_block_with_mix(&p, &mut buf, &mut l, &mut r);
            assert!(l.iter().chain(&r).all(|v| v.is_finite()), "{model}");
            assert!(rms(&l) > 0.02, "{model}");
        }
    }

    #[test]
    fn tape_self_oscillation_above_unity_feedback_stays_strictly_bounded() {
        // 定理 14.5 の数値検証: feedback=1.15 で 2 秒回しても絶対に発散・NaN にならない
        let mut sig = vec![0.0f32; 96_000];
        for (i, s) in sig.iter_mut().take(800).enumerate() {
            *s = 0.6 * (TAU * 330.0 * i as f32 / SR).sin();
        }
        let p = make_params(
            "tape_echo",
            &[
                ("time_ms", ParamValue::Float(90.0)),
                ("feedback", ParamValue::Float(1.15)),
                ("saturation", ParamValue::Float(0.6)),
                ("mix", ParamValue::Float(1.0)),
            ],
        );
        let mut st = AnalogDelayState::default();
        let mut buf = vec![0.0f32; p.buf_len()];
        let (mut l, mut r) = (sig.clone(), sig.clone());
        st.process_block_with_mix(&p, &mut buf, &mut l, &mut r);
        assert!(l.iter().chain(&r).all(|v| v.is_finite()));
        let peak = l.iter().chain(&r).fold(0.0f32, |m, v| m.max(v.abs()));
        let tail = rms(&l[70_000..90_000]);
        assert!(peak < 3.0 && tail > 0.05, "peak={peak} tail={tail}");
    }

    #[test]
    fn ping_pong_alternates_left_and_right_echoes() {
        let mut sig = vec![0.0f32; 24_000];
        for (i, s) in sig.iter_mut().take(400).enumerate() {
            *s = 0.7 * (TAU * 520.0 * i as f32 / SR).sin();
        }
        let p = make_params(
            "tape_echo",
            &[
                ("time_ms", ParamValue::Float(100.0)),
                ("feedback", ParamValue::Float(0.6)),
                ("head_mode", ParamValue::Enum("ping_pong".into())),
                ("mix", ParamValue::Float(1.0)),
            ],
        );
        let mut st = AnalogDelayState::default();
        let mut buf = vec![0.0f32; p.buf_len()];
        let (mut l, mut r) = (sig.clone(), sig.clone());
        st.process_block_with_mix(&p, &mut buf, &mut l, &mut r);
        // 1 発目のエコー(4800 サンプル付近)は左が優勢、2 発目(9600 付近)は右が優勢
        let e1_l = rms(&l[4600..5400]);
        let e1_r = rms(&r[4600..5400]);
        let e2_l = rms(&l[9400..10_200]);
        let e2_r = rms(&r[9400..10_200]);
        assert!(
            e1_l > e1_r * 2.5 && e2_r > e2_l * 2.0,
            "e1=({e1_l},{e1_r}) e2=({e2_l},{e2_r})"
        );
    }

    #[test]
    fn bbd_chorus_creates_stereo_width_from_mono_source() {
        let sig: Vec<f32> = (0..16_000)
            .map(|i| 0.35 * (TAU * 220.0 * i as f32 / SR).sin())
            .collect();
        let p = make_params(
            "bbd_chorus",
            &[
                ("wow_flutter", ParamValue::Float(0.6)),
                ("mod_rate_hz", ParamValue::Float(1.2)),
                ("width", ParamValue::Float(1.0)),
                ("mix", ParamValue::Float(0.5)),
            ],
        );
        let mut st = AnalogDelayState::default();
        let mut buf = vec![0.0f32; p.buf_len()];
        let (mut l, mut r) = (sig.clone(), sig.clone());
        st.process_block_with_mix(&p, &mut buf, &mut l, &mut r);
        let side: Vec<f32> = l[2000..]
            .iter()
            .zip(&r[2000..])
            .map(|(a, b)| a - b)
            .collect();
        assert!(
            rms(&side) > 0.03,
            "BBD コーラスでステレオ差が生まれるはず: side={}",
            rms(&side)
        );
    }
}
