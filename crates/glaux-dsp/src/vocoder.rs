//! ボコーダー(`vocoder`)。このトラックの音(キャリア。ノコギリ波のパッドなど)を、別のトラック(モジュレーター。声・
//! ドラムなど)の帯域ごとの大きさで形づくる。声を渡すと、シンセが喋っているような音になる。
//!
//! 100〜8000 Hz を対数で並べた 8〜16 本の 2 次バンドパスを、モジュレーターの解析用とキャリアの合成用に 1 組ずつ持つ。
//! 帯域ごとにモジュレーターの大きさ(包絡)を追い、キャリアの同じ帯域に掛けて足す。`shift` は合成側だけを
//! ずらすので、音の高さを変えずに声の太さ(フォルマント)が動く。
//!
//! 帯域の計算は、本数によらずいつも 16 本を並べて行う(使わない帯域は重み 0)。並べて計算できるうえ、
//! 本数・ずらしをオートメーションで動かしても状態が途切れない。オーディオスレッドではアロケーションしない。

use crate::effects::{smooth_coef, time_coef, Smoothed, SvfCoeffs, SvfState};
use crate::modfx::{f, get};
use glaux_core::{ParamMap, ParamRange, ParamSpec, ParamValue};

/// 帯域の数の上限と下限
const BANDS: usize = 16;
const MIN_BANDS: usize = 8;
/// 帯域を並べる範囲(Hz)
const LOW_HZ: f32 = 100.0;
const HIGH_HZ: f32 = 8000.0;
/// 包絡の立ち上がり(ms)。子音の頭が鈍らない速さ
const ATTACK_MS: f32 = 2.0;
/// 歯擦音として混ぜる高さの下端(Hz)
const HISS_HZ: f32 = 5000.0;
/// 出力の大きさの補正。包絡(1 より小さい)を掛けた分の目減りを戻す。
/// ふつうの大きさ(RMS −18 dBFS)のモジュレーターで、キャリアとおよそ同じ大きさになる
const MAKEUP: f32 = 22.0;

pub static VOCODER_SPECS: &[ParamSpec] = &[
    ParamSpec {
        name: "source",
        display_name: "モジュレーターのトラック",
        unit: None,
        range: ParamRange::Enum { choices: &[], default: "" },
        description: "声・ドラムなど、形をもらうトラックの ID(trk_xxxxxx)。このトラックの音(キャリア)がそのトラックの\
            言葉・リズムの形で鳴る。空のままだとボコーダーの音は無音。元の声を聴かせないなら、そのトラックの音量を下げる\
            (形は音量の前から取る)。例: set_param path=fx/<fx_id>/source value=\"trk_voc001\"",
    },
    ParamSpec {
        name: "bands",
        display_name: "バンド数",
        unit: None,
        range: ParamRange::Int { min: MIN_BANDS as i64, max: BANDS as i64, default: BANDS as i64 },
        description: "分ける帯域の数。16 で言葉が聞き取りやすく、8〜10 で粗く古いロボット声。",
    },
    f("shift", "フォルマントのずらし", Some("半音"), -12.0, 12.0, 0.0, "合成側の帯域をずらす量。音程は変えずに声の質だけ変わる。−3〜−7 で太く大きな怪物、+3〜+7 で小さく高い声。"),
    f("release_ms", "リリース", Some("ms"), 5.0, 300.0, 40.0, "帯域の大きさが下がる速さ。10〜30 で言葉がはっきり、40〜80 で自然、150 以上で溶けたパッドのように。"),
    f("unvoiced", "子音の混ぜ", None, 0.0, 1.0, 0.25, "サ行などの歯擦音・子音を、モジュレーターの高域からそのまま足す量。言葉が聞き取りにくいときに上げる(上げすぎると元の声が漏れる)。"),
    f("mix", "ミックス", None, 0.0, 1.0, 1.0, "キャリアの原音とボコーダーの音の割合。1 で完全なロボット声。"),
    f("gain_db", "出力", Some("dB"), -12.0, 24.0, 0.0, "ボコーダーの音の大きさ。モジュレーターが小さい・キャリアの倍音が少ないと小さくなるので、ここで足す。"),
];

pub fn catalog() -> crate::params::InstrumentInfo {
    crate::params::InstrumentInfo {
        name: "vocoder",
        description: "ボコーダー。このトラックの音(キャリア)を、source のトラック(声・ドラム)の帯域ごとの大きさで形づくる。\
            ロボット声・喋るシンセ・リズムで刻まれるパッドに。キャリアは倍音の多い持続音(ノコギリ波の和音・ノイズを少し)が合う。",
        params: VOCODER_SPECS,
        articulations: &[],
    }
}

/// つまみの生の値
#[derive(Clone, Copy, Debug, PartialEq)]
struct Raw {
    bands: f32,
    shift: f32,
    release_ms: f32,
    unvoiced: f32,
    mix: f32,
    gain_db: f32,
}

/// 焼き込み済みの値
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VocoderParams {
    /// モジュレーターのトラック(u32::MAX = 無し)
    pub source_track: u32,
    /// 帯域ごとのフィルタの速さ(解析・合成)と、使う帯域の重み
    g_mod: [f32; BANDS],
    g_car: [f32; BANDS],
    weight: [f32; BANDS],
    /// 帯域の幅(1/Q。本数が少ないほど広い)
    k: f32,
    att: f32,
    rel: f32,
    hiss_hp: SvfCoeffs,
    unvoiced: f32,
    mix: f32,
    gain: f32,
    smooth: f32,
    raw: Raw,
}

impl VocoderParams {
    pub fn from_map(map: &ParamMap, source_track: u32, sample_rate: f32) -> Self {
        let g = |name: &str| get(map, VOCODER_SPECS, name);
        Self::new(
            Raw {
                bands: map
                    .get("bands")
                    .and_then(ParamValue::as_f64)
                    .map_or(BANDS as f32, |v| v as f32),
                shift: g("shift"),
                release_ms: g("release_ms"),
                unvoiced: g("unvoiced"),
                mix: g("mix"),
                gain_db: g("gain_db"),
            },
            source_track,
            sample_rate,
        )
    }

    fn new(raw: Raw, source_track: u32, sr: f32) -> Self {
        let n = (raw.bands.round() as usize).clamp(MIN_BANDS, BANDS);
        let span = HIGH_HZ / LOW_HZ;
        // 隣の帯域との比と、境目が −3dB で重なる幅
        let ratio = span.powf(1.0 / (n - 1) as f32);
        let shift = 2.0_f32.powf(raw.shift.clamp(-12.0, 12.0) / 12.0);
        let hz = |k: usize| LOW_HZ * ratio.powi(k.min(n - 1) as i32);
        VocoderParams {
            source_track,
            g_mod: std::array::from_fn(|k| SvfCoeffs::g_of(sr, hz(k))),
            g_car: std::array::from_fn(|k| SvfCoeffs::g_of(sr, hz(k) * shift)),
            weight: std::array::from_fn(|k| if k < n { 1.0 } else { 0.0 }),
            k: (ratio - 1.0) / ratio.sqrt(),
            att: 1.0 - time_coef(ATTACK_MS, sr),
            rel: 1.0 - time_coef(raw.release_ms.clamp(5.0, 300.0), sr),
            hiss_hp: SvfCoeffs::high_pass(sr, HISS_HZ),
            unvoiced: raw.unvoiced.clamp(0.0, 1.0),
            mix: raw.mix.clamp(0.0, 1.0),
            gain: 10.0_f32.powf(raw.gain_db.clamp(-12.0, 24.0) / 20.0),
            smooth: smooth_coef(sr),
            raw,
        }
    }

    /// オートメーション: 連続のつまみを上書き(確保しない)
    pub fn set_continuous(&mut self, name: &str, v: f32, sample_rate: f32) -> bool {
        let mut r = self.raw;
        match name {
            "bands" => r.bands = v,
            "shift" => r.shift = v,
            "release_ms" => r.release_ms = v,
            "unvoiced" => r.unvoiced = v,
            "mix" => r.mix = v,
            "gain_db" => r.gain_db = v,
            _ => return false,
        }
        *self = Self::new(r, self.source_track, sample_rate);
        true
    }
}

/// 16 本のバンドパスの係数(台形積分の状態変数フィルタ。`g` から求めた値)
#[derive(Clone, Copy, Debug)]
struct BankCoeffs {
    g: [f32; BANDS],
    a1: [f32; BANDS],
    a2: [f32; BANDS],
    a3: [f32; BANDS],
}

impl BankCoeffs {
    fn new(g: [f32; BANDS], k: f32) -> Self {
        let mut c = BankCoeffs {
            g,
            a1: [0.0; BANDS],
            a2: [0.0; BANDS],
            a3: [0.0; BANDS],
        };
        c.refresh(k);
        c
    }

    fn refresh(&mut self, k: f32) {
        for i in 0..BANDS {
            let g = self.g[i];
            self.a1[i] = 1.0 / (1.0 + g * (g + k));
            self.a2[i] = g * self.a1[i];
            self.a3[i] = g * self.a2[i];
        }
    }

    /// 目標へ寄せる(着いていれば何もしない)
    #[inline]
    fn follow(&mut self, target: &[f32; BANDS], k: f32, k_moved: bool, smooth: f32) {
        if self.g == *target && !k_moved {
            return;
        }
        for (g, t) in self.g.iter_mut().zip(target) {
            *g += (t - *g) * smooth;
            if (*g - t).abs() <= 1e-6 * t {
                *g = *t;
            }
        }
        self.refresh(k);
    }
}

/// 16 本のバンドパスの状態
#[derive(Clone, Copy, Debug, Default)]
struct Bank {
    ic1: [f32; BANDS],
    ic2: [f32; BANDS],
}

impl Bank {
    /// 1 サンプル通して、帯域ごとの音を返す(中心で 0dB)
    // 複数の配列を同じ番号で並べて計算する(自動でまとめて計算されるように)
    #[allow(clippy::needless_range_loop)]
    #[inline(always)]
    fn run(&mut self, c: &BankCoeffs, k: f32, x: f32) -> [f32; BANDS] {
        let mut out = [0.0; BANDS];
        for i in 0..BANDS {
            let v3 = x - self.ic2[i];
            let v1 = c.a1[i] * self.ic1[i] + c.a2[i] * v3;
            let v2 = self.ic2[i] + c.a2[i] * self.ic1[i] + c.a3[i] * v3;
            self.ic1[i] = 2.0 * v1 - self.ic1[i];
            self.ic2[i] = 2.0 * v2 - self.ic2[i];
            out[i] = k * v1;
        }
        out
    }
}

/// 状態(大きいので、使うエフェクトだけが箱で持つ)
#[derive(Clone, Debug, Default)]
pub struct VocoderState {
    /// いまの係数(解析・合成)。最初の 1 サンプルで目標から始める
    coeffs: Option<(BankCoeffs, BankCoeffs)>,
    k: Smoothed,
    weight: [f32; BANDS],
    modulator: Bank,
    carrier: [Bank; 2],
    env: [f32; BANDS],
    /// 歯擦音: 高域の取り出しと、高域・全体の大きさ
    hiss: SvfState,
    hiss_env: f32,
    all_env: f32,
    unvoiced: Smoothed,
    mix: Smoothed,
    gain: Smoothed,
}

impl VocoderState {
    /// 1 サンプル処理する。`key` はモジュレーター(モノ)。無ければ 0 を渡す
    // 複数の配列を同じ番号で並べて計算する(自動でまとめて計算されるように)
    #[allow(clippy::needless_range_loop)]
    #[inline]
    pub fn process(&mut self, p: &VocoderParams, l: f32, r: f32, key: f32) -> (f32, f32) {
        let mix = self.mix.next(p.mix, p.smooth);
        let gain = self.gain.next(p.gain, p.smooth);
        let unvoiced = self.unvoiced.next(p.unvoiced, p.smooth);
        let k_moved = !self.k.settled_at(p.k);
        let k = self.k.next(p.k, p.smooth);
        let (cm, cc) = self.coeffs.get_or_insert_with(|| {
            self.weight = p.weight;
            (BankCoeffs::new(p.g_mod, p.k), BankCoeffs::new(p.g_car, p.k))
        });
        cm.follow(&p.g_mod, k, k_moved, p.smooth);
        cc.follow(&p.g_car, k, k_moved, p.smooth);

        // 帯域ごとの大きさ
        let bands = self.modulator.run(cm, k, key);
        for i in 0..BANDS {
            let x = bands[i].abs();
            let c = if x > self.env[i] { p.att } else { p.rel };
            self.env[i] += (x - self.env[i]) * c;
            self.weight[i] += (p.weight[i] - self.weight[i]) * p.smooth;
        }
        // 歯擦音: 高域がその瞬間の音の大半を占めるときだけ通す(声のうなりは通さない)
        let hiss = self.hiss.process(&p.hiss_hp, 1.0, key);
        let follow = |env: &mut f32, x: f32| {
            let c = if x > *env { p.att } else { p.rel };
            *env += (x - *env) * c;
        };
        follow(&mut self.hiss_env, hiss.abs());
        follow(&mut self.all_env, key.abs());
        let share = (self.hiss_env / (self.all_env + 1e-6)).min(1.0);
        let hiss = hiss * share * unvoiced;

        let ch = |bank: &mut Bank, x: f32| {
            let bands = bank.run(cc, k, x);
            let mut y = 0.0;
            for i in 0..BANDS {
                y += bands[i] * self.env[i] * self.weight[i];
            }
            x * (1.0 - mix) + (y * MAKEUP + hiss) * gain * mix
        };
        let [bl, br] = &mut self.carrier;
        (ch(bl, l), ch(br, r))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48_000.0;

    fn params(pairs: &[(&str, f64)]) -> VocoderParams {
        let map: ParamMap = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), ParamValue::Float(*v)))
            .collect();
        VocoderParams::from_map(&map, 0, SR)
    }

    fn noise(i: usize) -> f32 {
        ((i as u32).wrapping_mul(2_654_435_761) >> 8) as f32 / (1u32 << 23) as f32 - 1.0
    }

    fn sine(hz: f32, i: usize) -> f32 {
        (i as f32 * hz * std::f32::consts::TAU / SR).sin()
    }

    /// 110Hz のノコギリ波(ずらしたものを足して、どの帯域にも倍音がある)
    fn saw(i: usize) -> f32 {
        let one = |hz: f32| (i as f32 * hz / SR).fract() * 2.0 - 1.0;
        (one(110.0) + one(55.3) + one(82.7)) * 0.15
    }

    fn run(
        p: &VocoderParams,
        n: usize,
        car: impl Fn(usize) -> f32,
        key: impl Fn(usize) -> f32,
    ) -> Vec<f32> {
        let mut st = VocoderState::default();
        (0..n)
            .map(|i| st.process(p, car(i), car(i), key(i)).0)
            .collect()
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
    }

    /// 周波数 lo〜hi の大きさ(4 次相当のバンドパス)
    fn band(x: &[f32], hz: f32) -> f32 {
        let c = SvfCoeffs::band_pass_q(SR, hz, 4.0);
        let (mut a, mut b) = (SvfState::default(), SvfState::default());
        let y: Vec<f32> = x
            .iter()
            .map(|v| b.process(&c, 1.0, a.process(&c, 1.0, *v)))
            .collect();
        rms(&y[y.len() / 2..])
    }

    #[test]
    fn the_carrier_takes_the_shape_of_the_modulator() {
        // 500Hz だけの声を渡すと、キャリアの 500Hz 付近だけが鳴る。3kHz の声なら 3kHz 付近
        let p = params(&[("unvoiced", 0.0)]);
        let low = run(&p, 48_000, saw, |i| sine(500.0, i) * 0.3);
        let high = run(&p, 48_000, saw, |i| sine(3000.0, i) * 0.3);
        let db = |a: f32, b: f32| 20.0 * (a / b).log10();
        assert!(db(band(&low, 500.0), band(&high, 500.0)) > 12.0);
        assert!(db(band(&high, 3000.0), band(&low, 3000.0)) > 12.0);
    }

    #[test]
    fn a_silent_modulator_leaves_only_the_dry_part() {
        let wet = run(&params(&[]), 9600, saw, |_| 0.0);
        assert!(wet.iter().all(|v| *v == 0.0), "mix 1 なら無音");
        let half = run(&params(&[("mix", 0.4)]), 9600, saw, |_| 0.0);
        for (i, v) in half.iter().enumerate() {
            assert!((v - saw(i) * 0.6).abs() < 1e-6);
        }
        // 声が止まれば、リリースの後は消える
        let tail = run(&params(&[]), 96_000, saw, |i| {
            if i < 24_000 {
                noise(i) * 0.3
            } else {
                0.0
            }
        });
        assert!(rms(&tail[90_000..]) < rms(&tail[12_000..24_000]) * 1e-3);
    }

    #[test]
    fn the_level_stays_close_to_the_carrier() {
        // ふつうの大きさのモジュレーター(ピンクに近い雑音)で、キャリアと大きく違わない音量になる
        let mut lp = 0.0f32;
        let voice: Vec<f32> = (0..96_000)
            .map(|i| {
                lp += (noise(i) - lp) * 0.12;
                lp
            })
            .collect();
        let k = 0.126 / rms(&voice);
        for bands in [8.0, 16.0] {
            let p = params(&[("bands", bands)]);
            let out = run(&p, 96_000, saw, |i| voice[i] * k);
            let car: Vec<f32> = (0..96_000).map(saw).collect();
            let d = 20.0 * (rms(&out[48_000..]) / rms(&car[48_000..])).log10();
            assert!((-6.0..=6.0).contains(&d), "{bands} 本: {d:.1} dB");
        }
    }

    #[test]
    fn shift_moves_the_formant_and_unvoiced_adds_consonants() {
        // 1kHz の声。ずらさなければ 1kHz、+12 半音なら 2kHz の付近が鳴る
        let tilt = |shift: f64| {
            let p = params(&[("shift", shift), ("unvoiced", 0.0)]);
            let out = run(&p, 48_000, saw, |i| sine(1000.0, i) * 0.3);
            band(&out, 2000.0) / band(&out, 1000.0)
        };
        let (flat, up) = (tilt(0.0), tilt(12.0));
        assert!(up > flat * 4.0, "{flat} → {up}");
        // 高い雑音(サ行)は、キャリアが無音でも unvoiced の分だけ通る。低い声は通らない
        let c = SvfCoeffs::high_pass(SR, 7000.0);
        let mut st = SvfState::default();
        let sss: Vec<f32> = (0..24_000)
            .map(|i| st.process(&c, 1.0, noise(i) * 0.3))
            .collect();
        let hiss = |v: f64, key: &dyn Fn(usize) -> f32| {
            let out = run(&params(&[("unvoiced", v)]), 24_000, |_| 0.0, key);
            rms(&out[12_000..])
        };
        assert_eq!(hiss(0.0, &|i| sss[i]), 0.0);
        assert!(hiss(1.0, &|i| sss[i]) > 0.3 * rms(&sss[12_000..]));
        assert!(hiss(1.0, &|i| sine(150.0, i) * 0.3) < 1e-3);
    }

    #[test]
    fn moving_the_knobs_never_blows_up_or_clicks() {
        let mut p = params(&[]);
        let mut st = VocoderState::default();
        let mut peak = 0.0f32;
        for i in 0..96_000 {
            if i % 128 == 0 {
                let x = noise(i / 128 + 7);
                assert!(p.set_continuous("shift", x * 12.0, SR));
                assert!(p.set_continuous("bands", 12.0 + x * 4.0, SR));
                assert!(p.set_continuous("release_ms", 150.0 + x * 140.0, SR));
            }
            let (l, r) = st.process(&p, saw(i), saw(i), noise(i) * 0.3);
            assert!(l.is_finite() && r.is_finite());
            peak = peak.max(l.abs());
        }
        assert!(peak < 8.0, "{peak}");
    }
}
