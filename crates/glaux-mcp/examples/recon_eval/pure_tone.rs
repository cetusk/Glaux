//! 倍音の無い音(正弦波のベースなど)を、手がかりの重みがなぜ落とすかの確かめ(`--pure-tone`)。調査文書 13.33 節。
//!
//! 曲は、自動テスト `transcribe_reference_fits_the_grid_and_adds_part_tracks` と同じ作り(ドラム + 正弦波を拍ごと)を、
//! 高さ・減り方・速さを変えて作る。調整に使ってよい曲だけなので、何度測ってもよい

use super::*;
use glaux_engine::homomorphic_pitch as hp;
use glaux_engine::notefit as pc_note;
use glaux_engine::phase_carrier::{self as pc, EvidenceModel};
use glaux_engine::track_partition as tp;

/// (名前, 拍ごとに交互に鳴らす 2 つの高さの Hz, 1 秒あたりの減り方, BPM, 倍音の大きさ)
type Tone = (&'static str, [f64; 2], f64, f64, &'static [f64]);
const TONES: [Tone; 10] = [
    ("自動テストと同じ", [110.0, 164.81], 3.0, 100.0, &[1.0]),
    ("1 オクターブ下", [55.0, 82.41], 3.0, 100.0, &[1.0]),
    ("G1・D2", [49.0, 73.42], 1.0, 120.0, &[1.0]),
    ("伸ばす A1・E2", [55.0, 82.41], 0.3, 90.0, &[1.0]),
    ("短い A2・D3", [110.0, 146.83], 9.0, 128.0, &[1.0]),
    ("C2・F2", [65.41, 87.31], 2.0, 140.0, &[1.0]),
    ("A4・E5 の正弦波", [440.0, 659.26], 3.0, 100.0, &[1.0]),
    ("第 2 倍音 −26dB", [110.0, 164.81], 3.0, 100.0, &[1.0, 0.05]),
    ("第 2 倍音 −14dB", [110.0, 164.81], 3.0, 100.0, &[1.0, 0.2]),
    (
        "倍音あり",
        [110.0, 164.81],
        3.0,
        100.0,
        &[1.0, 0.5, 0.33, 0.25, 0.2],
    ),
];

/// 自動テストと同じドラム(100 ならキック・スネア・ハット)に、正弦波を重ねた 16 小節
fn song(t: &Tone) -> (Vec<f32>, Vec<NoteSpan>) {
    let (_, pitch, decay, bpm, partials) = *t;
    let sr = 44_100.0f64;
    let beat = 60.0 / bpm;
    let n = (64.0 * beat * sr) as usize;
    let mut x = vec![0f64; n];
    let mut seed = 7u32;
    let mut noise = move || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) as f64 / (1u32 << 24) as f64 * 2.0 - 1.0
    };
    let tau = std::f64::consts::TAU;
    for k in 0..128 {
        let s = (k as f64 * beat / 2.0 * sr) as usize;
        let pos = (k / 2) % 4;
        for i in 0..(0.25 * sr) as usize {
            if s + i >= n {
                break;
            }
            let t = i as f64 / sr;
            let mut v = 0.15 * noise() * (-t * 60.0).exp();
            if k % 2 == 0 && pos % 2 == 0 {
                v += 0.9 * (tau * (50.0 + 100.0 * (-t * 30.0).exp()) * t).sin() * (-t * 12.0).exp();
            }
            if k % 2 == 0 && pos % 2 == 1 {
                v += 0.5 * noise() * (-t * 20.0).exp();
            }
            x[s + i] += v;
        }
    }
    let short = |v: f64| ((v.clamp(-1.0, 1.0) * 20000.0) as i16) as f32 / 32768.0;
    let mut out: Vec<f32> = x.iter().map(|v| short(*v)).collect();
    let len = beat * sr;
    for (i, v) in out.iter_mut().enumerate() {
        let k = (i as f64 / len) as usize;
        let f = pitch[k % 2];
        let ph = (i as f64 - k as f64 * len) / sr;
        let y: f64 = partials
            .iter()
            .enumerate()
            .map(|(h, a)| a * (tau * f * (h + 1) as f64 * i as f64 / sr).sin())
            .sum();
        *v += (0.3 * y * (-ph * decay).exp()) as f32;
        *v = ((v.clamp(-1.0, 1.0) * 32767.0) as i16) as f32 / 32768.0;
    }
    let midi = |f: f64| (69.0 + 12.0 * (f / 440.0).log2()).round() as u8;
    let truth = (0..64)
        .map(|k| NoteSpan {
            onset: k as f64 * beat,
            offset: (k + 1) as f64 * beat,
            pitch: midi(pitch[k % 2]),
        })
        .collect();
    (out, truth)
}

/// ベースのパートの (正しい高さで立ち上がりも合った数, 正しい高さの数, 音符の数)
fn score(truth: &[NoteSpan], got: &[recon::RawNote]) -> (usize, usize, usize) {
    let right = |n: &recon::RawNote| truth.iter().any(|t| t.pitch == n.pitch);
    let hit = truth.iter().filter(|t| {
        got.iter()
            .any(|n| n.pitch == t.pitch && (n.start - t.onset).abs() <= 0.05)
    });
    (
        hit.count(),
        got.iter().filter(|n| right(n)).count(),
        got.len(),
    )
}

pub fn run() {
    use tp::{Ends, Evidence};
    let ways = [
        ("L-4", Evidence::Phase, Ends::Raw),
        ("L-4 + 終わり", Evidence::Phase, Ends::AfterSplit),
        (
            "L-4 + 終わり(ベース以外)",
            Evidence::Phase,
            Ends::AfterSplitKeepBass,
        ),
        ("13.30 節", Evidence::Homomorphic, Ends::Raw),
        ("Combined", Evidence::Combined, Ends::Raw),
        ("Combined + 終わり", Evidence::Combined, Ends::AfterSplit),
        (
            "Combined + 終わり(ベース以外)",
            Evidence::Combined,
            Ends::AfterSplitKeepBass,
        ),
    ];
    println!("ベースのパートの、正解 64 音のうち当たった数(正しい高さの数 / 音符の数)");
    println!("| 曲 | {} |", ways.map(|w| w.0).join(" | "));
    println!("|---|{}", "---|".repeat(ways.len()));
    for t in &TONES {
        let (x, truth) = song(t);
        let sk = recon::analyze(&x, 44_100.0, Default::default()).expect("骨組み");
        let mix = recon::MixAudio {
            mid: &x,
            side: None,
            sample_rate: 44_100.0,
        };
        let cell = |w: &(&str, Evidence, Ends)| {
            let s = recon::transcribe_song_with(&sk, &mix, w.1, w.2, tp::Splitter::default())
                .expect("譜起こし");
            // 高い正弦波は旋律のパートで数える
            let kind = if truth[0].pitch >= 60 {
                recon::PartKind::Melody
            } else {
                recon::PartKind::Bass
            };
            let part = recon::PartSpec {
                name: String::new(),
                kind,
                program: None,
                role: None,
            };
            let (a, b, c) = score(&truth, &recon::assign_parts(&sk, &s, &[part])[0]);
            format!("{a}({b} / {c})")
        };
        println!(
            "| {} | {} |",
            t.0,
            ways.iter().map(cell).collect::<Vec<_>>().join(" | ")
        );
    }
    explain(&TONES[0]);
    explain(&TONES[9]);
}

/// 曲全体の音から出した候補と手がかり(`right` だけは答え合わせ用)
struct Candidates {
    field: pc::PhaseField,
    notes: Vec<pc_note::Note>,
    base: Vec<Vec<f32>>,
    wide: Vec<Vec<f32>>,
    right: Vec<bool>,
}

impl Candidates {
    fn new(x: &[f32], truth: &[NoteSpan]) -> Candidates {
        let sk = recon::analyze(x, 44_100.0, Default::default()).expect("骨組み");
        let (given, prior) = recon::candidates_with_prior(x, 44_100.0).expect("候補");
        let field = pc::PhaseField::new(x, None, 44_100.0, sk.tuning_cents);
        let homo = hp::HomomorphicPitchField::new(x, None, 44_100.0, sk.tuning_cents);
        let notes = pc::propose(&field, &given);
        let cx = pc::Context {
            beats: &sk.beats,
            mid: Some(&prior),
            side: None,
        };
        let base = pc::describe(&field, &notes, &cx);
        let mut wide = base.clone();
        hp::extend_features(&homo, &notes, &mut wide);
        let hit = |n: &pc_note::Note, t: &NoteSpan| {
            t.pitch == n.pitch && (n.start - t.onset).abs() <= 0.05
        };
        let right = notes
            .iter()
            .map(|n| truth.iter().any(|t| hit(n, t)))
            .collect();
        Candidates {
            field,
            notes,
            base,
            wide,
            right,
        }
    }
}

/// 手がかりごとの寄与を、正しい候補とそれ以外で平均して並べる
fn explain(t: &Tone) {
    let (x, truth) = song(t);
    let c = Candidates::new(&x, &truth);
    let (notes, base, wide, right) = (&c.notes, &c.base, &c.wide, &c.right);
    let name = |f: usize| {
        pc::FEATURES
            .get(f)
            .map_or_else(|| hp::FEATURES[f - pc::FEATURES.len()], |f| f.0)
    };
    let mean = |m: &EvidenceModel, x: &[Vec<f32>], want: bool| -> (Vec<(usize, f32, f32)>, f32) {
        let ids: Vec<usize> = (0..notes.len()).filter(|i| right[*i] == want).collect();
        let n = ids.len().max(1) as f32;
        let used = m.parts(&x[0]);
        let parts = (0..used.len())
            .map(|j| {
                let s: f32 = ids.iter().map(|i| m.parts(&x[*i])[j].1).sum();
                let v: f32 = ids.iter().map(|i| x[*i][used[j].0]).sum();
                (used[j].0, s / n, v / n)
            })
            .collect();
        let z = ids.iter().map(|i| m.score(&x[*i])).sum::<f32>() / n;
        (parts, z)
    };
    let (old, new) = (EvidenceModel::builtin(true), hp::combined_model(true));
    println!(
        "\n## {}: 候補 {}、正しい候補 {}",
        t.0,
        notes.len(),
        right.iter().filter(|r| **r).count()
    );
    let (a, za) = mean(&old, base, true);
    let (b, zb) = mean(&new, wide, true);
    println!("正しい候補の対数オッズの平均: L-4 {za:+.2}、Combined {zb:+.2}");
    println!("| 手がかり | 値の平均 | L-4 の寄与 | Combined の寄与 | 差 |\n|---|---|---|---|---|");
    let mut rows: Vec<(usize, f32, f32, f32)> = b
        .iter()
        .map(|(f, s, v)| {
            let o = a.iter().find(|x| x.0 == *f).map_or(0.0, |x| x.1);
            (*f, *v, o, *s)
        })
        .collect();
    rows.sort_by(|a, b| (a.3 - a.2).total_cmp(&(b.3 - b.2)));
    let n = rows.len();
    for (k, r) in rows.iter().enumerate() {
        if k < 10 || k + 5 >= n || r.0 >= pc::FEATURES.len() {
            println!(
                "| {} | {:.2} | {:+.2} | {:+.2} | {:+.2} |",
                name(r.0),
                r.1,
                r.2,
                r.3,
                r.3 - r.2
            );
        }
    }
}

/// 曲のベース(3 曲に 1 曲は旋律も)を、倍音の無い正弦波に替える。減り方・伸ばす割合は曲ごとに散らす
pub fn use_sines(project: &mut Project, i: usize, seed: u64) {
    use glaux_core::ParamValue as P;
    let mut rng = Rng::new(seed * 7919 + i as u64);
    for t in &mut project.tracks {
        if !(t.name == "Bass" || t.name == "Lead" && i.is_multiple_of(3)) {
            continue;
        }
        let mut d = Device::builtin("subtractive");
        for (k, v) in [
            ("waveform", P::Enum("sine".into())),
            ("cutoff", P::Float(12000.0)),
            ("resonance", P::Float(0.0)),
            ("decay", P::Float(rng.range(0.1, 0.8))),
            ("sustain", P::Float(rng.range(0.1, 1.0))),
            ("release", P::Float(rng.range(0.03, 0.15))),
        ] {
            d.params.insert(k.into(), v);
        }
        t.device = Some(d);
    }
}

/// 調整用の曲と [`TONES`] の、候補ごとの手がかり・当たりを書き出す(重みの試作用)
pub fn dump(dir: &Path, arg: &impl Fn(&str) -> Option<String>) {
    std::fs::create_dir_all(dir).expect("置き場");
    let paths = offset_knee::Paths::new(arg);
    let (mut cases, mut group) = (Vec::new(), Vec::new());
    for g in [1usize, 2, 3, 8, 0] {
        let v = offset_knee::cases_of(g, &paths);
        group.extend(vec![g; v.len()]);
        cases.extend(v);
    }
    let mut meta = Vec::new();
    let mut save = |name: &str,
                    group: usize,
                    fold: usize,
                    truth: usize,
                    notes: &[pc_note::Note],
                    x: &[Vec<f32>],
                    over: &[[(f32, f32); 5]],
                    hit: &[bool]| {
        let mut out: Vec<u8> = Vec::new();
        for (((n, x), o), h) in notes.iter().zip(x).zip(over).zip(hit) {
            let row = x
                .iter()
                .copied()
                .chain(o.iter().flat_map(|v| [v.0, v.1]))
                .chain([
                    n.start as f32,
                    n.end as f32,
                    n.pitch as f32,
                    f32::from(u8::from(*h)),
                ]);
            row.for_each(|v| out.extend(v.to_le_bytes()));
        }
        let file = format!("{group}-{name}.bin");
        std::fs::write(dir.join(&file), out).expect("書き出し");
        meta.push(
            serde_json::json!({"file": file, "name": name, "group": group, "fold": fold,
            "truth": truth, "rows": notes.len(), "cols": x.first().map_or(0, Vec::len) + 14}),
        );
    };
    let songs = phase_songs(&cases, false);
    assert_eq!(songs.len(), cases.len());
    for (s, g) in songs.iter().zip(&group) {
        let set = &s.sets[3];
        let over: Vec<_> = set.notes.iter().map(|n| s.field.overtones(n)).collect();
        let n = s.truth.iter().map(Vec::len).sum();
        save(
            &s.case.name,
            *g,
            s.fold,
            n,
            &set.notes,
            &offset_knee::wide(s),
            &over,
            &set.hit,
        );
    }
    for (k, t) in TONES.iter().enumerate() {
        let (x, truth) = song(t);
        let c = Candidates::new(&x, &truth);
        let over: Vec<_> = c.notes.iter().map(|n| c.field.overtones(n)).collect();
        save(
            &format!("tone{k}"),
            99,
            99,
            truth.len(),
            &c.notes,
            &c.wide,
            &over,
            &c.right,
        );
    }
    std::fs::write(
        dir.join("meta.json"),
        serde_json::Value::from(meta).to_string(),
    )
    .expect("書き出し");
}
