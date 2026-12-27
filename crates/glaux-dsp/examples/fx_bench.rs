//! 内蔵エフェクトの重さの計測: 既定のつまみで 10 秒のステレオを通し、1 サンプル(左右 1 組)あたりの時間を出す。
//! `cargo run --release -p glaux-dsp --example fx_bench`
//!
//! 「区間」は 128 サンプルずつ `process_block` で(エンジンの使い方)、「1 つずつ」は `process` で通した時間。
//! どれも 3 回のうちいちばん速い回。48kHz では 1 サンプルの持ち時間が約 20800ns で、1 つのエフェクトが
//! 100ns なら、その 0.5%。
//!
//! 畳み込みリバーブは平均のほかに、1 回の処理(128 / 512 サンプル)の最悪の時間も出す(計算が 1 か所に
//! 固まるとここが大きくなる)。同じ位置の区間を 5 回測った最小を取り、OS の割り込みを除く。

use glaux_core::{Effect, FxId};
use std::time::Instant;

fn main() {
    let sr = 48_000.0f32;
    let n = (sr * 10.0) as usize;
    let input: Vec<(f32, f32)> = (0..n)
        .map(|i| {
            let t = i as f32 / sr;
            let x = (t * 220.0 * std::f32::consts::TAU).sin() * 0.3
                + (t * 3311.0 * std::f32::consts::TAU).sin() * 0.1;
            (x, x * 0.8)
        })
        .collect();
    let names: Vec<&str> = glaux_dsp::effect_catalog().iter().map(|e| e.name).collect();
    println!(
        "{:<14} {:>8} {:>10}  (1 サンプルあたり ns、既定のつまみ)",
        "effect", "区間", "1 つずつ"
    );
    let left: Vec<f32> = input.iter().map(|s| s.0).collect();
    let right: Vec<f32> = input.iter().map(|s| s.1).collect();
    for name in names {
        let e = Effect::builtin(FxId::new(), name);
        let Some(p) = glaux_dsp::bake_effect(&e, sr, &|_| None) else {
            continue;
        };
        if matches!(p, glaux_dsp::EffectParams::Convolution(_)) {
            continue;
        }
        let (mut block, mut single) = (f64::MAX, f64::MAX);
        let mut sink = 0.0f32;
        for _ in 0..3 {
            let mut st = glaux_dsp::EffectState::default();
            st.ensure_kind(&p);
            let (mut l, mut r) = (left.clone(), right.clone());
            let t = Instant::now();
            for (l, r) in l.chunks_mut(128).zip(r.chunks_mut(128)) {
                st.process_block(&p, l, r, None);
            }
            block = block.min(t.elapsed().as_nanos() as f64 / n as f64);
            sink += l[n - 1] + r[n - 1];
            let mut st = glaux_dsp::EffectState::default();
            st.ensure_kind(&p);
            let t = Instant::now();
            for &(l, r) in &input {
                let (a, b) = st.process(&p, l, r, 0.0);
                sink += a + b;
            }
            single = single.min(t.elapsed().as_nanos() as f64 / n as f64);
        }
        println!(
            "{name:<14} {block:>8.1} {single:>10.1}  {}",
            if sink.is_nan() { "!" } else { "" }
        );
    }
    // 畳み込みリバーブ(本体は再生データが持つので別に測る)。IR の長さごと
    for secs in [1.0f32, 3.0, 6.0] {
        let ir: Vec<f32> = (0..(sr * secs) as usize)
            .map(|i| {
                (-(i as f32) / (sr * secs / 5.0)).exp()
                    * (((i * 7919) % 1000) as f32 / 1000.0 - 0.5)
            })
            .collect();
        let eng = glaux_dsp::convolver::ConvEngine::new(&ir, &ir, sr, sr, 1.0);
        for block in [128usize, 512] {
            let mut mean = f64::MAX;
            let mut each = vec![f64::MAX; n / block];
            for _ in 0..5 {
                eng.clear();
                let (mut l, mut r) = (left.clone(), right.clone());
                let mut total = 0.0;
                for ((l, r), best) in l
                    .chunks_exact_mut(block)
                    .zip(r.chunks_exact_mut(block))
                    .zip(&mut each)
                {
                    let t = Instant::now();
                    eng.process_block(l, r, 0.3, 1.0);
                    let dt = t.elapsed().as_nanos() as f64;
                    total += dt;
                    *best = best.min(dt);
                }
                mean = mean.min(total / n as f64);
            }
            let worst = each.iter().copied().fold(0.0, f64::max) / 1000.0;
            println!(
                "convolution {secs:.0}s / {block} ずつ: {mean:>6.1} ns/サンプル  最悪 {worst:>6.1} µs"
            );
        }
    }
}
