//! 声ごとのモジュレーター(mod1 / mod2)を fm・fm4・additive に掛ける: 深さ 0 なら元の音のまま、掛ければ
//! 行き先ごとの性質(音程・音量・明るさ・母音)が揺れに合わせて動く。まとめて作っても 1 つずつ作っても同じ音。

use glaux_core::{Device, ParamValue};
use glaux_dsp::tone::mod_dests;
use glaux_dsp::{bake_instrument, InstrumentParams, VoiceState};

const SR: f32 = 48_000.0;
const NAMES: [&str; 3] = ["fm", "fm4", "additive"];

fn bake(name: &str, nums: &[(&str, f64)], enums: &[(&str, &str)]) -> InstrumentParams {
    let mut d = Device::builtin(name);
    for (k, v) in nums {
        d.params.insert((*k).into(), ParamValue::Float(*v));
    }
    for (k, v) in enums {
        d.params.insert((*k).into(), ParamValue::Enum((*v).into()));
    }
    bake_instrument(Some(&d)).1
}

fn start(p: &InstrumentParams, freq: f32) -> VoiceState {
    VoiceState::start_variant(p, freq, 45, 0.9, Default::default(), SR, 11)
}

fn render(p: &InstrumentParams, freq: f32, n: usize) -> Vec<f32> {
    let mut v = start(p, freq);
    (0..n).map(|_| v.next(p)).collect()
}

/// 揺れを見やすい、鳴り続ける音色
fn steady(name: &str) -> Vec<(&'static str, f64)> {
    match name {
        "fm" => vec![
            ("index", 4.0),
            ("index_sustain", 1.0),
            ("sustain", 1.0),
            ("attack", 0.001),
        ],
        // アルゴリズム 1(4 → 3 → 2 → 1 の直列)
        "fm4" => vec![
            ("algorithm", 1.0),
            ("feedback", 0.3),
            ("op1_ratio", 1.0),
            ("op2_ratio", 1.0),
            ("op3_ratio", 1.0),
            ("op4_ratio", 1.0),
            ("op1_sustain", 1.0),
            ("op2_sustain", 1.0),
            ("op3_sustain", 1.0),
            ("op4_sustain", 1.0),
            ("op1_level", 1.0),
            ("op2_level", 0.15),
            ("op3_level", 0.1),
            ("op4_level", 0.3),
        ],
        _ => vec![
            ("partials", 32.0),
            ("sustain", 1.0),
            ("attack", 0.001),
            ("formant_db", 18.0),
        ],
    }
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
}

/// 明るさの目安: 差分の大きさ ÷ 音の大きさ(高い成分が多いほど大きい)
fn brightness(x: &[f32]) -> f32 {
    let d: Vec<f32> = x.windows(2).map(|w| w[1] - w[0]).collect();
    rms(&d) / rms(x).max(1e-9)
}

/// 自己相関が最も高いずれ(= 周期、サンプル)
fn period(x: &[f32], lo: usize, hi: usize) -> usize {
    let n = x.len() - hi;
    let at = |l: usize| -> f32 { (0..n).map(|i| x[i] * x[i + l]).sum() };
    (lo..hi)
        .max_by(|a, b| at(*a).total_cmp(&at(*b)))
        .unwrap_or(lo)
}

/// 4Hz のサイン波の、山(1/4 周期)と谷(3/4 周期)のまわりの音。3 周期目。
/// 長さは 110Hz の 6 周期ちょうど(半端に切ると、切り口の違いで値がぶれる)
fn peak_and_valley(x: &[f32]) -> (&[f32], &[f32]) {
    let cycle = SR as usize / 4;
    let at = |ph: f32| {
        let c = 2 * cycle + (cycle as f32 * ph) as usize;
        &x[c - 1309..c + 1309]
    };
    (at(0.25), at(0.75))
}

#[test]
fn zero_depth_is_bit_identical_whatever_the_shape_is() {
    for name in NAMES {
        let nums = steady(name);
        let plain = render(&bake(name, &nums, &[]), 110.0, 20_000);
        let mut with = nums.clone();
        with.extend([("mod1_hz", 7.0), ("mod2_rate", 5.0), ("mod1_phase", 0.3)]);
        let p = bake(
            name,
            &with,
            &[("mod1_shape", "yoi"), ("mod2_retrig", "song")],
        );
        assert!(plain.iter().any(|v| v.abs() > 0.01), "{name}");
        assert_eq!(plain, render(&p, 110.0, 20_000), "{name}");
    }
}

#[test]
fn each_destination_moves_the_sound_over_time() {
    let sr = SR as usize;
    for name in NAMES {
        for dest in mod_dests(name).unwrap() {
            let key = format!("mod1_{dest}");
            let depth = if *dest == "pitch" { 0.5 } else { 0.6 };
            let wave = |depth: f64| {
                let mut nums = steady(name);
                nums.push(("mod1_hz", 4.0));
                nums.push((key.as_str(), depth));
                render(&bake(name, &nums, &[]), 110.0, sr)
            };
            let (moved, still, flipped) = (wave(depth), wave(0.0), wave(-depth));
            // 山 ÷ 谷。揺れなければ 1、逆向きに送れば逆になる
            let ratio = |x: &[f32]| {
                let (a, b) = peak_and_valley(x);
                match *dest {
                    // ±6 半音: 周期は 436 サンプルを挟んで 309〜617
                    "pitch" => period(b, 250, 800) as f32 / period(a, 250, 800) as f32,
                    "amp" => rms(a) / rms(b),
                    _ => brightness(a) / brightness(b),
                }
            };
            let (m, s, f) = (ratio(&moved), ratio(&still), ratio(&flipped));
            assert!((s - 1.0).abs() < 0.03, "{name} {dest}: 揺れなし {s}");
            // フィードバックは控えめな行き先
            let want = if *dest == "feedback" { 1.05 } else { 1.3 };
            assert!(m > want, "{name} {dest}: {m}");
            assert!(f < 1.0 / want, "{name} {dest} 逆向き: {f}");
            if *dest == "pitch" {
                assert!((m - 2.0).abs() < 0.1, "{name}: 1 オクターブの幅 {m}");
            }
        }
    }
}

/// 深さを最大にしても壊れない(発散・不正な値・行き過ぎた大きさにならない)
#[test]
fn full_depth_stays_finite_and_bounded() {
    for name in NAMES {
        let keys: Vec<String> = mod_dests(name)
            .unwrap()
            .iter()
            .flat_map(|d| [format!("mod1_{d}"), format!("mod2_{d}")])
            .collect();
        let mut nums = steady(name);
        nums.extend(keys.iter().map(|k| (k.as_str(), 1.0)));
        nums.extend([("mod1_hz", 40.0), ("mod2_hz", 31.0)]);
        for freq in [30.0, 440.0, 4_000.0] {
            let x = render(
                &bake(name, &nums, &[("mod2_shape", "square")]),
                freq,
                30_000,
            );
            assert!(x.iter().all(|v| v.is_finite() && v.abs() < 8.0), "{name}");
        }
    }
}

#[test]
fn blocks_match_single_samples_even_when_depths_change_midway() {
    for name in NAMES {
        let dest = mod_dests(name).unwrap()[2];
        let mut nums = steady(name);
        nums.extend([("mod2_hz", 9.0)]);
        let base = bake(name, &nums, &[("mod1_shape", "random")]);
        // 512 サンプルごとに、掛ける・外すを切り替える
        let at = |k: usize| {
            let mut p = base.clone();
            let d = if k % 3 == 0 { 0.0 } else { 0.5 };
            assert!(p.set_continuous(&format!("mod1_{dest}"), d));
            assert!(p.set_continuous("mod2_pitch", d * 0.2));
            p
        };
        let mut one = start(&base, 110.0);
        let mut many = start(&base, 110.0);
        for k in 0..40 {
            let p = at(k);
            let want: Vec<f32> = (0..512).map(|_| one.next(&p)).collect();
            let (mut got, mut side) = (vec![0.0f32; 512], vec![0.0f32; 512]);
            let mut i = 0;
            // 32 の倍数でない長さに刻む
            for len in [1, 45, 128, 77, 5, 100, 156] {
                many.render_block(&p, &mut got[i..i + len], &mut side[i..i + len], false);
                i += len;
            }
            assert_eq!(i, 512);
            assert_eq!(want, got, "{name} {k}");
        }
    }
}

/// 曲の拍に固定した揺れは、途中のオートメーションで掛け始めても、最初から掛けていたのと同じ位相になる
#[test]
fn song_locked_wobble_keeps_the_beat_when_switched_on_late() {
    for name in NAMES {
        let mut nums = steady(name);
        nums.extend([("mod1_rate", 2.0), ("mod1_amp", 1.0)]);
        let on = bake(name, &nums, &[("mod1_retrig", "song")]);
        let mut off = on.clone();
        assert!(off.set_continuous("mod1_amp", 0.0));
        let (mut a, mut b) = (start(&on, 110.0), start(&on, 110.0));
        let half = 16_000;
        for _ in 0..half {
            a.next(&on);
            b.next(&off);
        }
        // つなぎの区間の後は、音量の動きがそろう
        let env = |v: &mut VoiceState| -> Vec<f32> {
            let x: Vec<f32> = (0..24_000).map(|_| v.next(&on)).collect();
            x[960..].chunks(960).map(rms).collect()
        };
        for (x, y) in env(&mut a).iter().zip(env(&mut b)) {
            assert!((x - y).abs() < 1e-3, "{name}: {x} {y}");
        }
    }
}
