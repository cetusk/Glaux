//! 録音スタジオとマイク(`studio_mic`)の実測: 部屋ごとの残響時間・反射の割合、立て方ごとの左右の相関と
//! モノラルにしたときの減り、近接効果、処理の重さ、置き場の大きさ。
//! `cargo run --release -p glaux-dsp --example studio_mic_report`

use glaux_dsp::{
    EffectState, MicKind, Miking, Polar, RoomKind, SourcePoint, StudioMicParams, StudioMicSetup,
    StudioMicStage, StudioMicState, SvfCoeffs, SvfState,
};
use std::time::Instant;

const SR: f32 = 48_000.0;
const ROOMS: [(&str, RoomKind); 4] = [
    ("dead_booth", RoomKind::DeadBooth),
    ("wood_room", RoomKind::WoodRoom),
    ("drum_room", RoomKind::DrumRoom),
    ("dry_close", RoomKind::DryClose),
];
const MIKINGS: [(&str, Miking); 5] = [
    ("mono_close", Miking::MonoClose),
    ("xy", Miking::Xy),
    ("ortf", Miking::Ortf),
    ("ab_spaced", Miking::AbSpaced),
    ("ms", Miking::Ms),
];

fn run(s: StudioMicSetup, x: &[f32]) -> (Vec<f32>, Vec<f32>) {
    let p = StudioMicParams::new(s, SR);
    let mut st = StudioMicState::default();
    let mut buf = vec![0.0; p.buf_len()];
    let (mut l, mut r) = (x.to_vec(), x.to_vec());
    for (l, r) in l.chunks_mut(128).zip(r.chunks_mut(128)) {
        st.process_block(&p, &mut buf, l, r);
    }
    (l, r)
}

fn energy(x: &[f32]) -> f64 {
    x.iter().map(|v| (*v as f64).powi(2)).sum()
}

fn db(x: f64) -> f64 {
    10.0 * x.max(1e-30).log10()
}

fn noise(n: usize) -> Vec<f32> {
    let mut s = 0x2545_F491u32;
    (0..n)
        .map(|_| {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            (s as f32 / u32::MAX as f32 - 0.5) * 0.5
        })
        .collect()
}

/// 後ろから足したエネルギーが -5 → `to` dB になるまでの時間から、60dB 減る時間を求める
fn decay(ir: &[f32], to: f64) -> f64 {
    let mut left = energy(ir);
    let total = left;
    let (mut a, mut b) = (0, 0);
    for (i, v) in ir.iter().enumerate() {
        let level = db(left / total);
        if level > -5.0 {
            a = i;
        }
        if level > to {
            b = i;
        }
        left -= (*v as f64).powi(2);
    }
    (b - a) as f64 * 60.0 / (-5.0 - to) / SR as f64
}

fn band(x: &[f32], hz: f32) -> Vec<f32> {
    let c = SvfCoeffs::band_pass_q(SR, hz, 1.4);
    let mut st = SvfState::default();
    x.iter().map(|v| st.process(&c, 1.0, *v)).collect()
}

/// 10 秒を 128 サンプルずつ通す時間(ミリ秒。5 回のうちいちばん速い回)
fn time(mut f: impl FnMut()) -> f64 {
    (0..5)
        .map(|_| {
            let t = Instant::now();
            f();
            t.elapsed().as_secs_f64() * 1000.0
        })
        .fold(f64::MAX, f64::min)
}

fn main() {
    let base = StudioMicSetup::default();
    println!("■ 部屋の響き(無指向 1 本・1.5m・直接音の後ろ)");
    let mut click = vec![0.0; 72_000];
    click[0] = 1.0;
    for (name, room) in &ROOMS[..3] {
        let s = StudioMicSetup {
            room: *room,
            polar: Polar::Omni,
            miking: Miking::MonoClose,
            distance_m: 1.5,
            preamp: 0.0,
            room_mic: 0.0,
            ..base
        };
        let ir = run(s, &click).0;
        let tail = &ir[48..];
        let t30: Vec<String> = [250.0, 500.0, 1000.0, 2000.0, 4000.0]
            .iter()
            .map(|hz| format!("{:.2}", decay(&band(tail, *hz), -35.0)))
            .collect();
        println!(
            "{name:<11} T30(250/500/1k/2k/4kHz) {} 秒  全帯域 T20 {:.2} 秒  20ms までの反射 {:+.1} dB  その後 {:+.1} dB(直接音に対して)",
            t30.join(" / "),
            decay(tail, -25.0),
            db(energy(&ir[48..960]) / energy(&ir[..48])),
            db(energy(&ir[960..]) / energy(&ir[..48])),
        );
    }

    println!("\n■ 立て方ごとの左右の相関(正面のモノラルの雑音・1m・cardioid・部屋のマイク無し)と、モノラルにしたときの大きさ");
    let x = noise(96_000);
    for (name, miking) in MIKINGS {
        print!("{name:<11}");
        for (room_name, room) in ROOMS {
            let s = StudioMicSetup {
                room,
                miking,
                distance_m: 1.0,
                room_mic: 0.0,
                ..base
            };
            let (l, r) = run(s, &x);
            let (l, r) = (&l[4800..], &r[4800..]);
            let cross: f64 = l.iter().zip(r).map(|(a, b)| *a as f64 * *b as f64).sum();
            let mono: Vec<f32> = l.iter().zip(r).map(|(a, b)| 0.5 * (a + b)).collect();
            print!(
                "  {room_name} {:.3} ({:+.1} dB)",
                cross / (energy(l) * energy(r)).sqrt(),
                db(2.0 * energy(&mono) / (energy(l) + energy(r)))
            );
        }
        println!();
    }

    println!(
        "\n■ 近接効果(80Hz と 1.5kHz の差、dB。dry_close・1 本・small_diaphragm、1.5m を 0 とする)"
    );
    for (name, polar) in [
        ("omni", Polar::Omni),
        ("cardioid", Polar::Cardioid),
        ("figure8", Polar::Figure8),
    ] {
        let tilt = |distance_m: f32| {
            let level = |hz: f32| {
                let w = std::f32::consts::TAU * hz / SR;
                let x: Vec<f32> = (0..48_000).map(|i| (i as f32 * w).sin() * 0.25).collect();
                let s = StudioMicSetup {
                    room: RoomKind::DryClose,
                    miking: Miking::MonoClose,
                    mic: MicKind::SmallDiaphragm,
                    polar,
                    distance_m,
                    preamp: 0.0,
                    ..base
                };
                db(energy(&run(s, &x).0[24_000..]))
            };
            level(80.0) - level(1500.0)
        };
        let far = tilt(1.5);
        print!("{name:<9}");
        for d in [0.08, 0.1, 0.2, 0.5, 1.0, 1.5] {
            print!("  {d}m {:+.2}", tilt(d) - far);
        }
        println!();
    }

    println!("\n■ 処理の重さ(48kHz ステレオ 10 秒)");
    let x = noise(480_000);
    for (name, room, miking) in [
        ("既定(wood_room・xy)", RoomKind::WoodRoom, Miking::Xy),
        ("drum_room・ortf", RoomKind::DrumRoom, Miking::Ortf),
        (
            "wood_room・mono_close",
            RoomKind::WoodRoom,
            Miking::MonoClose,
        ),
        ("dry_close・xy", RoomKind::DryClose, Miking::Xy),
    ] {
        let s = StudioMicSetup {
            room,
            miking,
            ..base
        };
        let ms = time(|| {
            std::hint::black_box(run(s, &x));
        });
        println!(
            "effect {name}: {ms:.1} ms(1 サンプル {:.0} ns、実時間の {:.2}%)",
            ms / 0.48,
            ms / 100.0
        );
    }
    let points = [
        SourcePoint {
            pos: [-0.3, 0.0, 0.1],
            directivity_hf: 0.4,
        },
        SourcePoint {
            pos: [0.2, 0.0, 0.0],
            directivity_hf: 0.2,
        },
        SourcePoint {
            pos: [0.0, 0.3, 0.2],
            directivity_hf: 0.0,
        },
    ];
    let s = StudioMicSetup {
        miking: Miking::Ortf,
        ..base
    };
    for n in 1..=3 {
        let mut stage = StudioMicStage::new(s, &points[..n], SR);
        let (mut l, mut r) = ([0.0; 128], [0.0; 128]);
        let ms = time(|| {
            for c in x.chunks_exact(128) {
                stage.process_multi_source(&[c, c, c][..n], &mut l, &mut r);
            }
        });
        println!(
            "放射点 {n} 個: {ms:.1} ms(1 サンプル {:.0} ns)  置き場 {} KB",
            ms / 0.48,
            stage.bytes() / 1024
        );
    }

    println!("\n■ 置き場");
    let p = glaux_dsp::EffectParams::StudioMic(StudioMicParams::new(base, SR));
    println!(
        "この種類だけの状態 {} バイト(うち遅延線 {})  状態の箱 {} バイト  全種類の状態 {} バイト  焼き込み済みの値 {} / {} バイト",
        EffectState::for_params(&p).bytes(),
        EffectState::buf_needed(&p, false) * 4,
        std::mem::size_of::<StudioMicState>(),
        EffectState::default().bytes(),
        std::mem::size_of::<StudioMicParams>(),
        std::mem::size_of::<glaux_dsp::EffectParams>(),
    );
}
