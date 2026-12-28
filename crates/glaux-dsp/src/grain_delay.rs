//! グラニュラーディレイ(`grain_delay`)。入ってくる音を遅延線に録りながら、少し前の所から短い粒を切り出して重ねる。
//! 粒ごとに音程を変え、位置と定位を散らし、出てきた音をまた遅延線へ戻す。帰還のたびに音程が上がっていく
//! きらめき(シマー)、壊れた残像、霧のようなアンビエンスになる。
//!
//! - 粒は長さの 1/4 ごとに 1 つ(いつも 4 つ前後が重なる)。窓は足すと一定になる山形なので、`pitch` 0・`spray` 0 では
//!   ふつうのディレイと同じ音になる
//! - 粒の中では読む位置が書く位置に近づく(音程を上げるとき)か離れる(下げるとき)。追い越さない所から始める
//! - 帰還は低域と高域を少し削り、±1 に収めるなめらかな飽和を通すので、上げきっても発散しない
//! - 乱数は決まった種から始まる(同じ音を入れれば毎回同じ音が出る)
//!
//! 遅延線は呼ぶ側が渡す(ほかのディレイ系と共用のバッファ。左右 [`DLY_LEN`] ずつ)。
//! オーディオスレッドではアロケーションしない。

use crate::effects::{smooth_coef, Smoothed, SvfCoeffs, SvfState, DLY_LEN};
use crate::modfx::{f, fs, get};
use crate::resonator::{read, soft};
use glaux_core::{ParamMap, ParamSpec};

/// 同時に鳴る粒の上限
const GRAINS: usize = 16;
/// 重なりの数(粒の長さ ÷ 粒を出す間隔)
const OVERLAP: f32 = 4.0;
/// 読み出しの補間が使う前後の余白(サンプル)
const GUARD: f32 = 4.0;
const SEED: u32 = 0x5EED_6A1D;

pub static GRAIN_DELAY_SPECS: &[ParamSpec] = &[
    fs("delay_ms", "ディレイ時間", Some("ms"), 20.0, 1000.0, 250.0, 0.5, "粒を取り出す所までの遅れ。20〜80 で厚み・にじみ、200〜500 でこだま、700 以上で遠い残像。"),
    fs("grain_ms", "粒の長さ", Some("ms"), 15.0, 250.0, 80.0, 0.5, "1 粒の長さ。15〜40 でざらざらした機械的な質感、60〜120 で自然、150 以上でなめらかなパッドのよう。低い音は長めに。"),
    f("pitch", "ピッチ", Some("半音"), -24.0, 24.0, 12.0, "粒の音程。+12 で 1 オクターブ上のきらめき(帰還のたびにさらに上がる)、+7 で 5 度、−12 で暗く沈む、0 で音程はそのまま。"),
    f("feedback", "フィードバック", None, 0.0, 0.9, 0.45, "出た音を戻す量。0 で 1 回だけ、0.4〜0.6 で尾を引き、0.8 以上で長く雲のように続く(発散はしない)。"),
    f("spray", "散らし", None, 0.0, 1.0, 0.25, "粒の位置と間隔のばらつき。0 で規則正しいディレイ、0.2〜0.4 で自然ににじみ、0.7 以上で粒がばらばらに散る。"),
    f("spread", "左右の広がり", None, 0.0, 1.0, 0.7, "粒ごとの定位のばらつき。0 で元の定位のまま、1 で左右いっぱいに散る。"),
    f("mix", "ミックス", None, 0.0, 1.0, 0.35, "原音と粒の割合。リードやボーカルは 0.15〜0.35、パッドを溶かすなら 0.5 以上、センドのバスでは 1。"),
];

pub fn catalog() -> crate::params::InstrumentInfo {
    crate::params::InstrumentInfo {
        name: "grain_delay",
        description:
            "グラニュラーディレイ。少し前の音から短い粒を切り出し、音程を変えて左右に散らしながら繰り返す。\
            +12 と帰還でシマーのきらめき、短い粒でグリッチ、後ろに reverb を置くと映画的なアンビエンスに。",
        params: GRAIN_DELAY_SPECS,
        articulations: &[],
    }
}

/// つまみの生の値
#[derive(Clone, Copy, Debug, PartialEq)]
struct Raw {
    delay_ms: f32,
    grain_ms: f32,
    pitch: f32,
    feedback: f32,
    spray: f32,
    spread: f32,
    mix: f32,
}

/// 焼き込み済みの値
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GrainDelayParams {
    /// 粒の真ん中での遅れ・粒の長さ(サンプル)
    delay: f32,
    len: f32,
    /// 粒を読む速さ(2 で 1 オクターブ上)
    rate: f32,
    /// 重なりの分の大きさの補正
    norm: f32,
    feedback: f32,
    spray: f32,
    spread: f32,
    mix: f32,
    smooth: f32,
    /// 遅延線に書く前のローパス(速く読むときの折り返しを減らす)
    aa: SvfCoeffs,
    /// 帰還のハイパス・ローパス
    fb_hp: SvfCoeffs,
    fb_lp: SvfCoeffs,
    raw: Raw,
}

impl GrainDelayParams {
    pub fn from_map(map: &ParamMap, sample_rate: f32) -> Self {
        let g = |name: &str| get(map, GRAIN_DELAY_SPECS, name);
        Self::new(
            Raw {
                delay_ms: g("delay_ms"),
                grain_ms: g("grain_ms"),
                pitch: g("pitch"),
                feedback: g("feedback"),
                spray: g("spray"),
                spread: g("spread"),
                mix: g("mix"),
            },
            sample_rate,
        )
    }

    fn new(raw: Raw, sr: f32) -> Self {
        let pitch = raw.pitch.clamp(-24.0, 24.0);
        let rate = 2.0_f32.powf(pitch / 12.0);
        // 粒の間に読む位置と書く位置が動く分は、遅延線の 9 割まで(高いレートでは粒を短くする)
        let room = 0.9 * DLY_LEN as f32;
        let len = (raw.grain_ms.clamp(15.0, 250.0) * 0.001 * sr).min(room / (rate - 1.0).abs());
        GrainDelayParams {
            delay: (raw.delay_ms.clamp(20.0, 1000.0) * 0.001 * sr).min(DLY_LEN as f32 - GUARD),
            len: len.round().max(16.0),
            rate,
            // 音程を変えない粒はそろって足される(4 つで 2 倍)。変えた粒はばらばらに足されて小さくなるので、少し戻す
            norm: 0.5 + 0.2 * (pitch.abs() * 0.5).min(1.0),
            feedback: raw.feedback.clamp(0.0, 0.9),
            spray: raw.spray.clamp(0.0, 1.0),
            spread: raw.spread.clamp(0.0, 1.0),
            mix: raw.mix.clamp(0.0, 1.0),
            smooth: smooth_coef(sr),
            aa: SvfCoeffs::low_pass_q(sr, (0.45 * sr / rate.max(1.0)).min(18_000.0), 0.707),
            fb_hp: SvfCoeffs::high_pass(sr, 100.0),
            fb_lp: SvfCoeffs::low_pass_q(sr, 9000.0_f32.min(0.45 * sr), 0.707),
            raw,
        }
    }

    /// オートメーション: 連続のつまみを上書き(確保しない)
    pub fn set_continuous(&mut self, name: &str, v: f32, sample_rate: f32) -> bool {
        let mut r = self.raw;
        match name {
            "delay_ms" => r.delay_ms = v,
            "grain_ms" => r.grain_ms = v,
            "pitch" => r.pitch = v,
            "feedback" => r.feedback = v,
            "spray" => r.spray = v,
            "spread" => r.spread = v,
            "mix" => r.mix = v,
            _ => return false,
        }
        *self = Self::new(r, sample_rate);
        true
    }
}

/// 鳴っている粒 1 つ(`left` が 0 なら空き)
#[derive(Clone, Copy, Debug, Default)]
struct Grain {
    /// 残りの長さ(サンプル)
    left: u32,
    /// 窓の位置(0〜1)と 1 サンプルの進み
    phase: f32,
    step: f32,
    /// いまの遅れ(サンプル)と、1 サンプルで縮む量
    delay: f32,
    slide: f32,
    /// 左右の大きさ
    gain: [f32; 2],
}

/// 状態(遅延線は呼ぶ側が持つ)
#[derive(Clone, Debug)]
pub struct GrainDelayState {
    grains: [Grain; GRAINS],
    /// 次の粒までの残り(サンプル)
    next: f32,
    idx: usize,
    rng: u32,
    aa: [SvfState; 2],
    fb_hp: [SvfState; 2],
    fb_lp: [SvfState; 2],
    norm: Smoothed,
    feedback: Smoothed,
    mix: Smoothed,
}

impl Default for GrainDelayState {
    fn default() -> Self {
        GrainDelayState {
            grains: Default::default(),
            next: 0.0,
            idx: 0,
            rng: SEED,
            aa: Default::default(),
            fb_hp: Default::default(),
            fb_lp: Default::default(),
            norm: Default::default(),
            feedback: Default::default(),
            mix: Default::default(),
        }
    }
}

impl GrainDelayState {
    /// −1〜1 の乱数(xorshift32)
    fn rand(&mut self) -> f32 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 17;
        self.rng ^= self.rng << 5;
        self.rng as f32 / u32::MAX as f32 * 2.0 - 1.0
    }

    fn spawn(&mut self, p: &GrainDelayParams) {
        // 乱数は、空きが無くても・散らさなくても同じ回数引く(つまみで並びが変わらない)
        let (at, gap, pan) = (self.rand(), self.rand(), self.rand());
        self.next += p.len / OVERLAP * (1.0 + 0.5 * p.spray * gap);
        let Some(g) = self.grains.iter_mut().find(|g| g.left == 0) else {
            return;
        };
        // 粒の真ん中で狙いの遅れになるように始める。最後まで、書く位置を追い越さず・遅延線からはみ出さない
        let slide = p.rate - 1.0;
        let travel = slide * p.len;
        let lo = GUARD + travel.max(0.0);
        let hi = DLY_LEN as f32 - GUARD + travel.min(0.0);
        let delay = p.delay * (1.0 + 0.5 * p.spray * at) + 0.5 * travel;
        let a = (1.0 + pan * p.spread) * std::f32::consts::FRAC_PI_4;
        *g = Grain {
            left: p.len as u32,
            phase: 0.0,
            step: 1.0 / p.len,
            delay: delay.max(lo).min(hi),
            slide,
            gain: [
                a.cos() * std::f32::consts::SQRT_2,
                a.sin() * std::f32::consts::SQRT_2,
            ],
        };
    }

    /// 1 サンプル処理する。`buf` は左右 [`DLY_LEN`] ずつの遅延線(足りなければ素通し)
    pub fn process(&mut self, p: &GrainDelayParams, buf: &mut [f32], l: f32, r: f32) -> (f32, f32) {
        if buf.len() < DLY_LEN * 2 {
            return (l, r);
        }
        let (bl, br) = buf.split_at_mut(DLY_LEN);
        let br = &mut br[..DLY_LEN];
        self.next -= 1.0;
        if self.next <= 0.0 {
            self.spawn(p);
        }
        // 出す音(定位を散らした後)と、戻す音(散らす前)
        let (mut wet, mut back) = ([0.0f32; 2], [0.0f32; 2]);
        for g in self.grains.iter_mut().filter(|g| g.left > 0) {
            // 山形の窓(半分ずらして足すと 1 になる 3 次の曲線)
            let t = 1.0 - (2.0 * g.phase - 1.0).abs();
            let w = t * t * (3.0 - 2.0 * t);
            let (yl, yr) = (read(bl, self.idx, g.delay), read(br, self.idx, g.delay));
            back[0] += yl * w;
            back[1] += yr * w;
            wet[0] += yl * w * g.gain[0];
            wet[1] += yr * w * g.gain[1];
            g.phase += g.step;
            g.delay -= g.slide;
            g.left -= 1;
        }
        let norm = self.norm.next(p.norm, p.smooth);
        let feedback = self.feedback.next(p.feedback, p.smooth);
        let mix = self.mix.next(p.mix, p.smooth);
        for (ch, (x, line)) in [(l, bl), (r, br)].into_iter().enumerate() {
            let y = self.fb_hp[ch].process(&p.fb_hp, 1.0, back[ch] * norm);
            let y = self.fb_lp[ch].process(&p.fb_lp, 1.0, y);
            line[self.idx] = self.aa[ch].process(&p.aa, p.smooth, x + soft(y * feedback));
        }
        self.idx = (self.idx + 1) & (DLY_LEN - 1);
        (
            l * (1.0 - mix) + wet[0] * norm * mix,
            r * (1.0 - mix) + wet[1] * norm * mix,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glaux_core::ParamValue;

    const SR: f32 = 48_000.0;

    fn params(sr: f32, pairs: &[(&str, f64)]) -> GrainDelayParams {
        let map: ParamMap = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), ParamValue::Float(*v)))
            .collect();
        GrainDelayParams::from_map(&map, sr)
    }

    fn run(p: &GrainDelayParams, n: usize, input: impl Fn(usize) -> f32) -> Vec<(f32, f32)> {
        let mut st = GrainDelayState::default();
        let mut buf = vec![0.0; DLY_LEN * 2];
        (0..n)
            .map(|i| st.process(p, &mut buf, input(i), input(i)))
            .collect()
    }

    fn sine(hz: f32, i: usize) -> f32 {
        (i as f32 * hz * std::f32::consts::TAU / SR).sin()
    }

    fn noise(i: usize) -> f32 {
        ((i as u32).wrapping_mul(2_654_435_761) >> 8) as f32 / (1u32 << 23) as f32 - 1.0
    }

    /// 周波数 hz の成分の大きさ(Hann 窓)
    fn level(x: &[f32], hz: f64) -> f64 {
        let (mut re, mut im) = (0.0f64, 0.0f64);
        for (i, v) in x.iter().enumerate() {
            let t = std::f64::consts::TAU * i as f64;
            let w = 0.5 - 0.5 * (t / x.len() as f64).cos();
            re += *v as f64 * w * (t * hz / SR as f64).cos();
            im += *v as f64 * w * (t * hz / SR as f64).sin();
        }
        (re * re + im * im).sqrt()
    }

    /// 前後 ±4% の中のエネルギー(粒の窓で広がった成分も数える)
    fn near(x: &[f32], hz: f64) -> f64 {
        (-20..=20)
            .map(|k| level(x, hz * (1.0 + k as f64 * 0.002)).powi(2))
            .sum::<f64>()
            .sqrt()
    }

    #[test]
    fn grains_come_back_at_the_shifted_pitch() {
        for (pitch, ratio) in [(12.0, 2.0), (7.0, 1.4983), (-12.0, 0.5)] {
            let p = params(
                SR,
                &[
                    ("pitch", pitch),
                    ("feedback", 0.0),
                    ("mix", 1.0),
                    ("spread", 0.0),
                ],
            );
            let out: Vec<f32> = run(&p, 96_000, |i| sine(440.0, i) * 0.5)
                .iter()
                .map(|s| s.0)
                .collect();
            let tail = &out[48_000..];
            let (at, dry) = (near(tail, 440.0 * ratio), near(tail, 440.0));
            assert!(at > dry * 10.0, "{pitch} 半音: {at} / 元の高さ {dry}");
        }
    }

    #[test]
    fn without_pitch_and_spray_it_is_a_plain_delay() {
        // 粒の重なりの足し合わせが一定になる(音量がうねらない)
        let p = params(
            SR,
            &[
                ("pitch", 0.0),
                ("spray", 0.0),
                ("spread", 0.0),
                ("feedback", 0.0),
                ("mix", 1.0),
                ("delay_ms", 100.0),
            ],
        );
        let out = run(&p, 24_000, |i| sine(300.0, i) * 0.5);
        // 折り返し対策のローパスの遅れ(1 サンプル前後)があるので、いちばん合う遅れで比べる
        let err = (4798..=4804)
            .map(|d| {
                (12_000..24_000)
                    .map(|i| (out[i].0 - sine(300.0, i - d) * 0.5).abs())
                    .fold(0.0f32, f32::max)
            })
            .fold(f32::MAX, f32::min);
        assert!(err < 0.02, "{err}");
    }

    #[test]
    fn the_same_input_always_gives_the_same_output() {
        let p = params(SR, &[("spray", 1.0), ("spread", 1.0)]);
        let a = run(&p, 48_000, noise);
        assert_eq!(a, run(&p, 48_000, noise));
        // 散らした粒は左右に広がる。spread 0 なら左右同じ
        assert!(a.iter().any(|s| (s.0 - s.1).abs() > 0.01));
        let mono = run(
            &params(SR, &[("spray", 1.0), ("spread", 0.0)]),
            48_000,
            noise,
        );
        assert!(mono.iter().all(|s| (s.0 - s.1).abs() < 1e-5));
    }

    #[test]
    fn it_never_blows_up_and_always_dies_away() {
        // 帰還を上限以上に、大きな音を入れ続けても収まり、止めれば消える
        for sr in [48_000.0, 192_000.0] {
            for pitch in [-24.0, -12.0, 0.0, 0.1, 12.0, 24.0] {
                for (delay, grain) in [(20.0, 250.0), (1000.0, 250.0), (20.0, 15.0)] {
                    let p = params(
                        sr,
                        &[
                            ("pitch", pitch),
                            ("feedback", 5.0),
                            ("mix", 1.0),
                            ("delay_ms", delay),
                            ("grain_ms", grain),
                        ],
                    );
                    assert_eq!(p.feedback, 0.9);
                    let n = 48_000 * 8;
                    let out = run(&p, n, |i| {
                        if i < 96_000 {
                            sine(220.0, i) + noise(i) * 0.5
                        } else {
                            0.0
                        }
                    });
                    let peak = |x: &[(f32, f32)]| {
                        x.iter()
                            .fold(0.0f32, |m, s| m.max(s.0.abs()).max(s.1.abs()))
                    };
                    let all = peak(&out);
                    assert!(
                        out.iter().all(|s| s.0.is_finite() && s.1.is_finite()) && all < 12.0,
                        "{sr} / {pitch} 半音 / {delay} ms / {grain} ms: {all}"
                    );
                    if sr == 48_000.0 {
                        // 1 秒の遅れに 0.9 の帰還でも、6 秒後には鳴り始めより小さくなっている
                        let tail = peak(&out[n - 48_000..]);
                        assert!(
                            tail < all * 0.8,
                            "{pitch} 半音 / {delay} ms: {tail} / {all}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn moving_the_knobs_keeps_the_reads_inside_the_line() {
        // 粒の途中でつまみが飛び回っても、値は有限のまま・大きさも収まる
        let mut p = params(SR, &[("mix", 1.0), ("feedback", 0.9)]);
        let mut st = GrainDelayState::default();
        let mut buf = vec![0.0; DLY_LEN * 2];
        for i in 0..192_000 {
            if i % 512 == 0 {
                let k = i / 512;
                assert!(p.set_continuous("pitch", noise(k + 1) * 24.0, SR));
                assert!(p.set_continuous("grain_ms", 130.0 + noise(k + 99) * 120.0, SR));
                assert!(p.set_continuous("delay_ms", 500.0 + noise(k + 7) * 490.0, SR));
                assert!(p.set_continuous("spray", noise(k + 5).abs(), SR));
            }
            let (l, r) = st.process(&p, &mut buf, noise(i) * 0.5, noise(i + 9) * 0.5);
            assert!(l.is_finite() && r.is_finite() && l.abs() < 12.0 && r.abs() < 12.0);
        }
    }
}
