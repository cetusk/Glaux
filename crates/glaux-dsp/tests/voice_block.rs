//! 音源のブロック生成([`VoiceState::render_block`])は、どこで区切っても 1 サンプルずつ作った音と
//! ビット単位で同じ(レンダラは曲の出来事に合わせて半端な長さで呼ぶ)。
//!
//! [`VoiceState::render_block`]: glaux_dsp::VoiceState::render_block

mod common;

use common::{cases, one_by_one, Case, Rng, LEN, OFF};

/// 区切りの長さを乱数で変えながら鳴らす。`stop` なら鳴り終わりを音源に見つけさせる
fn in_blocks(c: &Case, seed: u32, max: usize) -> Vec<(f32, f32)> {
    let mut rng = Rng(seed);
    let mut v = c.start();
    let mut out = Vec::with_capacity(LEN);
    let (mut mid, mut side) = ([f32::NAN; 700], [f32::NAN; 700]);
    let mut at = 0;
    while at < LEN {
        if at == OFF {
            v.note_off();
        }
        let until = if at < OFF { OFF } else { LEN };
        let n = (1 + rng.below(max)).min(until - at);
        let r = v.render_block(&c.params, &mut mid[..n], &mut side[..n], true);
        for i in 0..r.frames {
            out.push((mid[i], if r.stereo { side[i] } else { 0.0 }));
        }
        at += n;
        if r.frames < n {
            assert!(v.finished(&c.params), "{}: 止めたなら鳴り終わり", c.name);
            break;
        }
    }
    out
}

fn same(c: &Case, want: &[(f32, f32)], got: &[(f32, f32)], how: &str) {
    assert_eq!(want.len(), got.len(), "{} {how}: 長さ", c.name);
    for (i, (w, g)) in want.iter().zip(got).enumerate() {
        // 0 の符号だけは問わない(足しても変わらない)
        assert!(
            w == g || (w.0.is_nan() && g.0.is_nan()),
            "{} {how}: {i} サンプル目 {w:?} と {g:?}",
            c.name
        );
    }
}

#[test]
fn blocks_of_any_length_sound_exactly_like_single_samples() {
    let mut heard = 0;
    for (k, c) in cases(24).iter().enumerate() {
        let want = one_by_one(c);
        assert!(want.iter().all(|v| v.0.is_finite() && v.1.is_finite()));
        heard += want.iter().any(|v| v.0.abs() > 1e-4) as usize;
        for (seed, max) in [(1, 7), (2, 128), (3, 700)] {
            let got = in_blocks(c, seed * 7919 + k as u32, max);
            same(c, &want, &got, &format!("最大 {max}"));
        }
    }
    assert!(heard > 200, "ほとんどの組が鳴っている: {heard}");
}

/// ドラムのチョーク(ハイハット)で消えていく途中も同じ所で止まる
#[test]
fn choked_drums_stop_on_the_same_sample() {
    use glaux_core::Device;
    let (_, params) = glaux_dsp::bake_instrument(Some(&Device::builtin("drum")));
    let start = || {
        let mut v =
            glaux_dsp::VoiceState::start(&params, 440.0, 46, 0.9, Default::default(), common::SR);
        for _ in 0..500 {
            v.next(&params);
        }
        v.choke_if(1);
        v
    };
    let mut v = start();
    let mut want = Vec::new();
    while !v.finished(&params) {
        want.push(v.next(&params));
    }
    assert!((500..4_000).contains(&want.len()), "{}", want.len());
    for n in [1usize, 33, 64, 128, 700] {
        let mut v = start();
        let mut got = Vec::new();
        loop {
            let (mut mid, mut side) = ([0.0; 700], [0.0; 700]);
            let r = v.render_block(&params, &mut mid[..n], &mut side[..n], true);
            got.extend_from_slice(&mid[..r.frames]);
            if r.frames < n {
                break;
            }
        }
        assert_eq!(want, got, "{n} ずつ");
    }
}
