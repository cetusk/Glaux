//! 曲の中の組から学ぶ振り分け(`glaux_engine::self_metric`)の評価(`--self-metric`)。調査文書 13.31 節。
//!
//! 解析に渡すのは曲全体の音(`frames` と `side`)だけ。正解の音符は、音符を選ぶ重みの学習(試す曲は抜く)と採点にだけ使う。
//!
//! どの振り分けも**同じ音符の列**から始める。音符を起こす所までは重いので、曲ごとの音符・手がかり・正解を
//! `--cache DIR` に置いて使い回す。安定さを測るために、候補の確率を少し揺らした音符の列と、音符を 5% 落とした列も作っておく

use super::*;
use glaux_engine::homomorphic_pitch as hp;
use glaux_engine::inverse_render as ir;
use glaux_engine::phase_carrier::{self as pc, EvidenceModel};
use glaux_engine::self_metric as sm;
use glaux_engine::track_partition as tp;
use glaux_engine::{notefit::Note as Cand, tensor_fold as tf};

/// 摂動の数(確率の揺れ・音符の抜けのそれぞれ)
const SHAKES: usize = 4;
/// 確率(対数オッズ)に足す揺れの標準偏差
const JITTER: f64 = 0.1;
/// 抜く音符の割合
const DROP: f64 = 0.05;

/// 1 つの音符の列と、その手がかり
#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Version {
    /// "L-4"・"M-1"・"確率 0"・"抜け 0" など
    name: String,
    probability: Vec<f32>,
    cues: Vec<tf::NoteCue>,
    traits: Vec<Vec<f32>>,
    places: Vec<Option<sm::Place>>,
    loop_bars: usize,
    /// 折り畳みの振り分け(今の既定)
    folded: Vec<usize>,
}

/// 曲 1 つの材料
#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Song {
    group: String,
    name: String,
    fold: usize,
    truth: Vec<Vec<NoteSpan>>,
    versions: Vec<Version>,
}

/// 曲の組: 名前と、作り方
#[derive(Clone, Copy, PartialEq)]
enum Source {
    Own,
    Synth(Style, usize, u64),
}

/// 測る曲の組。値を決めるのに使ってよいのは、先頭の 3 つだけ
const GROUPS: [(&str, Source); 9] = [
    ("自分の曲", Source::Own),
    ("種1", Source::Synth(Style::Plain, 12, 1)),
    ("種101", Source::Synth(Style::Wobble, 16, 101)),
    ("種2", Source::Synth(Style::Plain, 24, 2)),
    ("種3", Source::Synth(Style::Plain, 24, 3)),
    ("種102", Source::Synth(Style::Wobble, 16, 102)),
    ("種4", Source::Synth(Style::Plain, 24, 4)),
    ("種5", Source::Synth(Style::Plain, 24, 5)),
    ("種103", Source::Synth(Style::Wobble, 16, 103)),
];
const TUNING: usize = 3;

fn cases_of(source: Source, own: Option<&Path>, sf2: Option<&Path>) -> Vec<Case> {
    match source {
        Source::Own => {
            let mut dirs: Vec<PathBuf> = own
                .and_then(|d| std::fs::read_dir(d).ok())
                .map(|r| r.filter_map(|e| e.ok().map(|e| e.path())).collect())
                .unwrap_or_default();
            dirs.retain(|p| p.join("project.json").is_file());
            dirs.sort();
            dirs.iter()
                .filter_map(|p| project_case(p, false).ok())
                .collect()
        }
        Source::Synth(style, n, seed) => (0..n)
            .map(|i| {
                // 種 1 は重みの学習にも使った曲なので、これまでどおり内蔵の音源だけで鳴らす
                let sf2 = sf2.filter(|_| i % 2 == 1 && style == Style::Plain && seed != 1);
                synth_case(style, i, seed, sf2, true)
            })
            .collect(),
    }
}

fn logit(p: f32) -> f64 {
    let p = (p as f64).clamp(1e-6, 1.0 - 1e-6);
    (p / (1.0 - p)).ln()
}

/// 平均 0・分散 1 の正規乱数
fn normal(rng: &mut Rng) -> f64 {
    (-2.0 * rng.f().max(1e-12).ln()).sqrt() * (std::f64::consts::TAU * rng.f()).cos()
}

/// 音符の列 1 つの手がかりをそろえる
fn version(s: &PhaseSong, name: &str, notes: &[Cand], p: &[f32]) -> Version {
    let (cues, probability) = tf::sorted_cues(&s.tensor, notes, p);
    let after = tf::RefineOptions {
        merge: false,
        ..Default::default()
    };
    let sorted: Vec<Cand> = cues.iter().map(|c| c.note).collect();
    Version {
        name: name.to_owned(),
        probability,
        traits: tp::traits_of(&s.field, &cues),
        places: sm::places(&s.tensor, &cues),
        loop_bars: s.tensor.sections.loop_bars,
        folded: tf::refine_and_cluster_with_tensor(&s.tensor, &sorted, &after).source,
        cues,
    }
}

/// 音符を選ぶ重み(L-4 の既定・M-1 の版)で音符の列を作り、揺らした列も足す
fn song(s: &PhaseSong, group: &str, models: [&EvidenceModel; 2]) -> Song {
    let c = s.case;
    let set = &s.sets[3];
    let mut versions = Vec::new();
    let score = |x: &[Vec<f32>], m: &EvidenceModel| -> Vec<f32> {
        let p: Vec<f32> = x.iter().map(|x| m.probability(x)).collect();
        ir::rescore(&s.field, &set.notes, x, &p, &Default::default()).probability
    };
    let choose = |x: &[Vec<f32>], q: &[f32]| {
        pc::refine_scored(&s.field, &set.notes, x, q, &Default::default())
    };
    let q = score(&set.x, models[0]);
    let base = choose(&set.x, &q);
    versions.push(version(s, "L-4", &base.notes, &base.probability));
    for k in 0..SHAKES {
        let mut rng = Rng::new(9000 + k as u64);
        let shaken: Vec<f32> = q
            .iter()
            .map(|p| {
                let z = logit(*p) + JITTER * normal(&mut rng);
                (1.0 / (1.0 + (-z).exp())) as f32
            })
            .collect();
        let r = choose(&set.x, &shaken);
        versions.push(version(s, &format!("確率 {k}"), &r.notes, &r.probability));
    }
    for k in 0..SHAKES {
        let mut rng = Rng::new(9100 + k as u64);
        let (notes, p): (Vec<Cand>, Vec<f32>) = base
            .notes
            .iter()
            .zip(&base.probability)
            .filter(|_| !rng.chance(DROP))
            .map(|(n, p)| (*n, *p))
            .unzip();
        versions.push(version(s, &format!("抜け {k}"), &notes, &p));
    }
    let homo =
        hp::HomomorphicPitchField::new(&c.frames, c.side.as_deref(), c.sample_rate, s.tuning);
    let mut x = set.x.clone();
    hp::extend_features(&homo, &set.notes, &mut x);
    let q = score(&x, models[1]);
    let r = choose(&x, &q);
    versions.push(version(s, "M-1", &r.notes, &r.probability));
    Song {
        group: group.to_owned(),
        name: c.name.clone(),
        fold: s.fold,
        truth: s.truth.clone(),
        versions,
    }
}

/// 値を決めるのに使う曲: 音符を選ぶ重みは、試す曲(の組)を抜いて学ぶ(13.30 節と同じ組の分け方)
fn build_tuning(own: Option<&Path>) -> Vec<Song> {
    let mut cases = Vec::new();
    // 組の番号を 13.30 節と揃えるため、自動生成の曲を先に並べる
    let mut names = Vec::new();
    for g in [1, 2, 0] {
        let v = cases_of(GROUPS[g].1, own, None);
        names.extend(vec![GROUPS[g].0; v.len()]);
        cases.extend(v);
    }
    let songs = phase_songs(&cases, false);
    assert_eq!(songs.len(), cases.len(), "解析できない曲があります");
    let wide: Vec<Vec<Vec<f32>>> = songs
        .iter()
        .map(|s| {
            let c = s.case;
            let homo = hp::HomomorphicPitchField::new(
                &c.frames,
                c.side.as_deref(),
                c.sample_rate,
                s.tuning,
            );
            let mut x = s.sets[3].x.clone();
            hp::extend_features(&homo, &s.sets[3].notes, &mut x);
            x
        })
        .collect();
    let fit = |test: Option<usize>, homomorphic: bool| -> EvidenceModel {
        let rows: Vec<(&[f32], bool)> = songs
            .iter()
            .enumerate()
            .filter(|(i, s)| Some(s.fold) != test && (homomorphic || names[*i] != "種101"))
            .flat_map(|(i, s)| {
                let x = if homomorphic { &wide[i] } else { &s.sets[3].x };
                x.iter().map(|x| &x[..]).zip(s.sets[3].hit.iter().copied())
            })
            .collect();
        EvidenceModel::fit(&rows, &[])
    };
    let mut models: BTreeMap<(Option<usize>, bool), EvidenceModel> = BTreeMap::new();
    for (s, name) in songs.iter().zip(&names) {
        let plain = (*name != "種101").then_some(s.fold);
        for key in [(plain, false), (Some(s.fold), true)] {
            models.entry(key).or_insert_with(|| fit(key.0, key.1));
        }
    }
    let mut out: Vec<Song> = songs
        .iter()
        .zip(&names)
        .map(|(s, name)| {
            let plain = (*name != "種101").then_some(s.fold);
            song(
                s,
                name,
                [&models[&(plain, false)], &models[&(Some(s.fold), true)]],
            )
        })
        .collect();
    out.sort_by_key(|s| GROUPS.iter().position(|g| g.0 == s.group));
    out
}

/// 確かめにだけ使う曲: 同梱の重みをそのまま当てる
fn build_unseen(group: &str, source: Source, sf2: Option<&Path>) -> Vec<Song> {
    let models = [EvidenceModel::builtin(true), hp::evidence_model(true)];
    let cases = cases_of(source, None, sf2);
    let mut out = Vec::new();
    for part in cases.chunks(6) {
        for s in phase_songs(part, false) {
            out.push(song(&s, group, [&models[0], &models[1]]));
        }
    }
    out
}

/// 材料を読む(無ければ作って置く)
fn load(
    dir: &Path,
    groups: &[usize],
    own: Option<&Path>,
    sf2: Option<&Path>,
) -> Result<Vec<Song>, String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let path = |k: &str| dir.join(format!("{k}.json"));
    let write = |k: &str, v: &[Song]| -> Result<(), String> {
        let f = std::fs::File::create(path(k)).map_err(|e| e.to_string())?;
        serde_json::to_writer(std::io::BufWriter::new(f), v).map_err(|e| e.to_string())
    };
    let read = |k: &str| -> Option<Vec<Song>> {
        serde_json::from_slice(&std::fs::read(path(k)).ok()?).ok()
    };
    let mut out = Vec::new();
    let mut tuning: Option<Vec<Song>> = None;
    for &g in groups {
        let (name, source) = GROUPS[g];
        let songs = if g < TUNING {
            if tuning.is_none() {
                tuning = Some(match read("tuning") {
                    Some(v) => v,
                    None => {
                        let v = build_tuning(own);
                        write("tuning", &v)?;
                        v
                    }
                });
            }
            let all = tuning.iter().flatten();
            all.filter(|s| s.group == name).cloned().collect()
        } else {
            match read(name) {
                Some(v) => v,
                None => {
                    let v = build_unseen(name, source, sf2);
                    write(name, &v)?;
                    v
                }
            }
        };
        out.extend(songs);
    }
    Ok(out)
}

/// 音符ごとに、それを鳴らしている正解のトラックすべて(重ねた音なら 2 つ以上。無ければ余分な音符)
fn owners(truth: &[Vec<NoteSpan>], v: &Version) -> Vec<Vec<usize>> {
    let mut out = vec![Vec::new(); v.cues.len()];
    let start = |i: usize| v.cues[i].note.start;
    for (t, notes) in truth.iter().enumerate() {
        let mut used = vec![false; v.cues.len()];
        for n in notes {
            let gap = |i: usize| (start(i) - n.onset).abs();
            let from = v.cues.partition_point(|c| c.note.start < n.onset - 0.05);
            let to = v.cues.partition_point(|c| c.note.start <= n.onset + 0.05);
            let best = (from..to)
                .filter(|i| !used[*i] && v.cues[*i].note.pitch == n.pitch)
                .min_by(|a, b| gap(*a).total_cmp(&gap(*b)));
            if let Some(i) = best {
                used[i] = true;
                out[i].push(t);
            }
        }
    }
    out
}

/// 音符の複製も入れて、トラックごとに並べる
fn tracks(v: &Version, source: &[usize], copies: &[(usize, usize)]) -> Vec<Vec<NoteSpan>> {
    let all = source.iter().copied().enumerate();
    let all: Vec<(usize, usize)> = all.chain(copies.iter().copied()).collect();
    let mut out = vec![Vec::new(); all.iter().map(|x| x.1 + 1).max().unwrap_or(0)];
    for (i, k) in all {
        out[k].push(cand_span(&v.cues[i].note));
    }
    out
}

/// 2 つの分け方の近さ(調整ランド指数。同じなら 1、でたらめなら 0)
fn rand_index(a: &[usize], b: &[usize]) -> f64 {
    let two = |n: usize| (n * n.saturating_sub(1)) as f64 / 2.0;
    let (mut cells, mut rows, mut cols) = (BTreeMap::new(), BTreeMap::new(), BTreeMap::new());
    for (x, y) in a.iter().zip(b) {
        *cells.entry((x, y)).or_insert(0usize) += 1;
        *rows.entry(x).or_insert(0usize) += 1;
        *cols.entry(y).or_insert(0usize) += 1;
    }
    let sum = |m: &mut dyn Iterator<Item = usize>| m.map(two).sum::<f64>();
    let both = sum(&mut cells.values().copied());
    let (r, c) = (
        sum(&mut rows.values().copied()),
        sum(&mut cols.values().copied()),
    );
    let chance = r * c / two(a.len()).max(1.0);
    let top = 0.5 * (r + c);
    if top - chance < 1e-9 {
        1.0
    } else {
        (both - chance) / (top - chance)
    }
}

/// 比べる振り分け方
#[derive(Clone)]
enum Way {
    /// 折り畳みの振り分け(今の既定)
    Folded,
    /// ほかの曲で学んだ散り方([`tp::Splitter::Learned`])
    Learned,
    /// 曲の中の組から決めた重みと合意
    Own(Box<sm::SelfMetricOptions>),
    /// それに、重ねた音の複製を足す
    Layered(sm::LayerOptions),
    /// それに、**正解で**重なっている音符だけを新しいトラックへ複製する(上限の目安)
    LayeredTruth,
}

/// 主に比べる 4 つと、要素を外した版
fn ways() -> Vec<(&'static str, Way)> {
    let base = sm::SelfMetricOptions::default();
    let own = |f: &dyn Fn(&mut sm::SelfMetricOptions)| {
        let mut o = base.clone();
        f(&mut o);
        Way::Own(Box::new(o))
    };
    // 1 通りだけの分け方(合意の罰則を 0 に近づけて、分け方をそのまま通す)
    let single = |o: &mut sm::SelfMetricOptions| {
        o.drop_axes = false;
        o.track_costs = [0.6; 3];
        o.consensus_cost = 1e-6;
    };
    let section = |rise_db, rise_width, grids| {
        Way::Layered(sm::LayerOptions {
            rise_db,
            rise_width,
            grids,
        })
    };
    vec![
        ("折り畳み(今の既定)", Way::Folded),
        ("学んだ散り方", Way::Learned),
        ("**曲内の重み + 合意**", own(&|_| {})),
        ("+ 重ね音", Way::Layered(sm::LayerOptions::default())),
        (
            "合意なし・等しい重み",
            own(&|o| {
                single(o);
                o.learned = false;
            }),
        ),
        (
            "合意なし・曲内の重み",
            own(&|o| {
                single(o);
                o.equal = false;
            }),
        ),
        (
            "合意なし・重みを縮めない(ε=0.1)",
            own(&|o| {
                single(o);
                o.equal = false;
                o.metric.epsilon = 0.1;
                o.metric.prior_pairs = 0.0;
            }),
        ),
        ("合意・等しい重みだけ", own(&|o| o.learned = false)),
        ("合意・曲内の重みだけ", own(&|o| o.equal = false)),
        ("特徴を外した分け方なし", own(&|o| o.drop_axes = false)),
        ("同じトラックの組でまとめない", own(&|o| o.contract = false)),
        (
            "違うトラックの組に高さの条件なし",
            own(&|o| {
                o.constraints.apart = 0;
                o.constraints.register = 128;
            }),
        ),
        ("斥力 0.1", own(&|o| o.repulsion = 0.1)),
        ("斥力 1", own(&|o| o.repulsion = 1.0)),
        (
            "倍音の並び・減り方も使う",
            own(&|o| o.metric.prior[8..].fill(0.2)),
        ),
        ("重ね音: 大きさだけ", section(10.0, f32::MAX, false)),
        ("重ね音: 広がりだけ", section(f32::MAX, 0.1, false)),
        ("重ね音: 2 つの格子だけ", section(f32::MAX, f32::MAX, true)),
        ("重ね音: 正解を見て複製(上限)", Way::LayeredTruth),
    ]
}

/// 1 つの分け方の点
#[derive(Clone, Copy, Default)]
struct Point {
    pre: f64,
    post: f64,
    ratio: f64,
    leak: f64,
    k: f64,
    /// 揺らす前の L-4 の分け方との近さ
    same: f64,
}

/// 曲 1 つの結果: [分け方][版]
struct Row {
    group: String,
    name: String,
    points: Vec<Vec<Point>>,
    /// 組の種類ごとの (本当に同じトラックだった数, 正解の分かる組の数)。最後はでたらめな組
    pairs: Vec<(f64, f64)>,
    loose: Vec<(f64, f64)>,
    weight: [f64; sm::AXES],
    copies: (usize, usize),
    /// 振り分けにかかった時間(秒)
    secs: f64,
}

fn measure(s: &Song, model: &tp::PartitionModel, ways: &[(&'static str, Way)]) -> Row {
    let mut points = vec![Vec::new(); ways.len()];
    let mut first: Vec<Vec<usize>> = Vec::new();
    let mut row = Row {
        group: s.group.clone(),
        name: s.name.clone(),
        points: Vec::new(),
        pairs: Vec::new(),
        loose: Vec::new(),
        weight: [1.0; sm::AXES],
        copies: (0, 0),
        secs: 0.0,
    };
    for (vi, v) in s.versions.iter().enumerate() {
        let input = sm::SongInput {
            cues: &v.cues,
            traits: &v.traits,
            places: &v.places,
        };
        let own = owners(&s.truth, v);
        let clock = std::time::Instant::now();
        let main = sm::partition_with_self_metric(&input, &Default::default());
        if vi == 0 {
            row.secs = clock.elapsed().as_secs_f64();
            row.weight = main.metric.weight;
            // 組の両方に正解のトラックがあるものだけで、同じトラックを共有していた割合を見る
            let truth = |pairs: &[(usize, usize)]| -> (f64, f64) {
                let known = pairs
                    .iter()
                    .filter(|p| !own[p.0].is_empty() && !own[p.1].is_empty());
                let same = |p: &&(usize, usize)| own[p.0].iter().any(|t| own[p.1].contains(t));
                let hit = known.clone().filter(same).count();
                (hit as f64, known.count() as f64)
            };
            let c = &main.constraints;
            row.pairs = c.must.iter().chain(&c.cannot).map(|p| truth(p)).collect();
            let n = v.cues.len();
            let mut rng = Rng::new(7);
            let any: Vec<(usize, usize)> = (0..20_000)
                .map(|_| ((rng.f() * n as f64) as usize, (rng.f() * n as f64) as usize))
                .filter(|p| p.0 < n && p.1 < n && p.0 != p.1)
                .collect();
            row.pairs.push(truth(&any));
            let loose = sm::ConstraintOptions {
                apart: 0,
                register: 128,
            };
            let c = sm::extract_song_constraints(&input, &loose);
            row.loose = c.cannot.iter().map(|p| truth(p)).collect();
        }
        for (wi, (_, way)) in ways.iter().enumerate() {
            let mut copies = Vec::new();
            let source = match way {
                Way::Folded => v.folded.clone(),
                Way::Learned => {
                    let notes: Vec<Cand> = v.cues.iter().map(|c| c.note).collect();
                    let o = Default::default();
                    tp::partition(&v.traits, &notes, &v.probability, model, &o).source
                }
                Way::Own(o) if **o == sm::SelfMetricOptions::default() => main.source.clone(),
                Way::Own(o) => sm::partition_with_self_metric(&input, o).source,
                Way::Layered(o) => {
                    copies = sm::expand_layered_notes(&input, &main.source, o);
                    main.source.clone()
                }
                Way::LayeredTruth => {
                    copies = (0..own.len())
                        .filter(|i| own[*i].len() > 1)
                        .map(|i| (i, main.count))
                        .collect();
                    main.source.clone()
                }
            };
            if vi == 0 && wi == 3 {
                // 複製した先が、正解でも重なっていた音符か
                let hit = copies.iter().filter(|c| own[c.0].len() > 1).count();
                row.copies = (hit, copies.len());
            }
            let r = mir_eval::multitrack_f(&s.truth, &tracks(v, &source, &copies));
            if vi == 0 {
                first.push(source.clone());
            }
            let place: BTreeMap<(u64, u8), usize> = s.versions[0]
                .cues
                .iter()
                .enumerate()
                .map(|(i, c)| ((c.note.start.to_bits(), c.note.pitch), i))
                .collect();
            let (a, b): (Vec<usize>, Vec<usize>) = v
                .cues
                .iter()
                .zip(&source)
                .filter_map(|(c, z)| {
                    let i = place.get(&(c.note.start.to_bits(), c.note.pitch))?;
                    Some((first[wi][*i], *z))
                })
                .unzip();
            points[wi].push(Point {
                pre: r.pre.f,
                post: r.post.f,
                ratio: r.ratio,
                leak: r.leakage,
                k: r.k_estimate as f64,
                same: rand_index(&a, &b),
            });
        }
    }
    row.points = points;
    row
}

/// 平均と標準誤差
fn mean_se(x: &[f64]) -> (f64, f64) {
    let n = x.len().max(1) as f64;
    let m = x.iter().sum::<f64>() / n;
    let v = x.iter().map(|x| (x - m).powi(2)).sum::<f64>() / (n - 1.0).max(1.0);
    (m, (v / n).sqrt())
}

/// ばらつき(標本の標準偏差)
fn deviation(x: &[f64]) -> f64 {
    let (_, se) = mean_se(x);
    se * (x.len() as f64).sqrt()
}

/// 学習に使う組(自分の曲・種 1)から、試す曲の組を抜いて学んだ散り方。`None` なら同梱の重み
fn learned(songs: &[Song], skip: usize) -> tp::PartitionModel {
    let labels: Vec<Vec<Option<usize>>> = songs
        .iter()
        .map(|s| {
            let notes: Vec<Cand> = s.versions[0].cues.iter().map(|c| c.note).collect();
            truth_labels(&s.truth, &notes)
        })
        .collect();
    let rows: Vec<tp::Labeled> = songs
        .iter()
        .zip(&labels)
        .filter(|(s, _)| s.fold != skip)
        .map(|(s, label)| tp::Labeled {
            traits: &s.versions[0].traits,
            label,
        })
        .collect();
    tp::PartitionModel::fit(&rows)
}

pub fn run(arg: impl Fn(&str) -> Option<String>) {
    let pick = arg("--groups").unwrap_or_else(|| "0,1,2".into());
    let groups: Vec<usize> = pick
        .split(',')
        .filter_map(|x| x.parse().ok())
        .filter(|g| *g < GROUPS.len())
        .collect();
    let (own, sf2) = (
        arg("--project").map(PathBuf::from),
        arg("--unseen-sf2").map(PathBuf::from),
    );
    let dir = PathBuf::from(arg("--cache").unwrap_or_else(|| "target/self-metric".into()));
    let read = |g: &[usize]| load(&dir, g, own.as_deref(), sf2.as_deref());
    let songs = match read(&groups) {
        Ok(s) => s,
        Err(e) => return eprintln!("材料を用意できません: {e}"),
    };
    let mut folds: BTreeMap<usize, tp::PartitionModel> = BTreeMap::new();
    if groups.iter().any(|g| *g < 2) {
        match read(&[0, 1]) {
            Ok(all) => {
                for s in &all {
                    folds.entry(s.fold).or_insert_with(|| learned(&all, s.fold));
                }
            }
            Err(e) => return eprintln!("材料を用意できません: {e}"),
        }
    }
    let builtin = tp::PartitionModel::builtin();
    let ways = ways();
    let rows = glaux_engine::budget::par_map(songs.len(), 16, |i| {
        let s = &songs[i];
        let known = s.group == GROUPS[0].0 || s.group == GROUPS[1].0;
        let model = folds.get(&s.fold).filter(|_| known).unwrap_or(&builtin);
        measure(s, model, &ways)
    });
    report(&groups, &songs, &rows, &ways);
}

fn report(groups: &[usize], songs: &[Song], rows: &[Row], ways: &[(&'static str, Way)]) {
    let of = |g: usize| rows.iter().filter(move |r| r.group == GROUPS[g].0);
    let names: Vec<&str> = songs
        .first()
        .map(|s| s.versions.iter().map(|v| v.name.as_str()).collect())
        .unwrap_or_default();
    let at = |name: &str| names.iter().position(|n| *n == name).unwrap_or(0);
    let shaken: Vec<usize> = (0..names.len())
        .filter(|i| names[*i].contains("確率"))
        .collect();
    let dropped: Vec<usize> = (0..names.len())
        .filter(|i| names[*i].contains("抜け"))
        .collect();
    let mean = |r: &Row, w: usize, f: &dyn Fn(&Point) -> f64| {
        r.points[w].iter().map(f).sum::<f64>() / r.points[w].len().max(1) as f64
    };
    for &g in groups {
        println!("\n## {}({} 曲)", GROUPS[g].0, of(g).count());
        for ver in ["L-4", "M-1"] {
            let v = at(ver);
            println!("\n{ver} の音符の列");
            println!("| 分け方 | 前 | 後 | 比 | 漏れ | K | 後の差 ± 標準誤差 | 上がった曲 |");
            println!("|---|---|---|---|---|---|---|---|");
            for (w, (name, _)) in ways.iter().enumerate() {
                let m = |f: &dyn Fn(&Point) -> f64| {
                    mean_se(&of(g).map(|r| f(&r.points[w][v])).collect::<Vec<_>>()).0
                };
                let d: Vec<f64> = of(g)
                    .map(|r| r.points[w][v].post - r.points[0][v].post)
                    .collect();
                let (gain, se) = mean_se(&d);
                println!(
                    "| {name} | {:.3} | {:.3} | {:.2} | {:.2} | {:.1} | {gain:+.3} ± {se:.3} | {} / {} |",
                    m(&|p| p.pre),
                    m(&|p| p.post),
                    m(&|p| p.ratio),
                    m(&|p| p.leak),
                    m(&|p| p.k),
                    d.iter().filter(|d| **d > 0.0).count(),
                    d.len(),
                );
            }
        }
        println!(
            "\n{} 通りの音符の列の平均と、揺らしたときのばらつき",
            names.len()
        );
        println!("| 分け方 | 後 | 後の差 ± 標準誤差 | 後の揺れ(確率 / 抜け) | 分け方の近さ(確率 / 抜け) |");
        println!("|---|---|---|---|---|");
        for (w, (name, _)) in ways.iter().enumerate() {
            let post: Vec<f64> = of(g).map(|r| mean(r, w, &|p| p.post)).collect();
            let d: Vec<f64> = of(g)
                .zip(&post)
                .map(|(r, p)| p - mean(r, 0, &|p| p.post))
                .collect();
            let (gain, se) = mean_se(&d);
            let over = |vs: &[usize], f: &dyn Fn(&[Point]) -> f64| {
                let x: Vec<f64> = of(g)
                    .map(|r| f(&vs.iter().map(|v| r.points[w][*v]).collect::<Vec<_>>()))
                    .collect();
                mean_se(&x).0
            };
            let sd = |p: &[Point]| deviation(&p.iter().map(|p| p.post).collect::<Vec<_>>());
            let same = |p: &[Point]| mean_se(&p.iter().map(|p| p.same).collect::<Vec<_>>()).0;
            println!(
                "| {name} | {:.3} | {gain:+.3} ± {se:.3} | {:.4} / {:.4} | {:.2} / {:.2} |",
                mean_se(&post).0,
                over(&shaken, &sd),
                over(&dropped, &sd),
                over(&shaken, &same),
                over(&dropped, &same),
            );
        }
        // 組の正しさ: 同じトラックだった割合
        let share = |f: &dyn Fn(&Row) -> (f64, f64)| {
            let (a, b) = of(g).map(f).fold((0.0, 0.0), |s, x| (s.0 + x.0, s.1 + x.1));
            format!("{:.2}({b:.0})", a / f64::max(b, 1.0))
        };
        println!("\n同じトラックだった割合(組の数)");
        let kinds = sm::MUST_KINDS.iter().chain(&sm::CANNOT_KINDS);
        for (i, k) in kinds.chain(&["でたらめな組"]).enumerate() {
            println!("- {k}: {}", share(&|r| r.pairs[i]));
        }
        for (i, k) in sm::CANNOT_KINDS.iter().enumerate() {
            println!("- {k}(高さの条件なし): {}", share(&|r| r.loose[i]));
        }
        println!(
            "- 重ね音の複製のうち、正解でも重なっていた割合: {}",
            share(&|r| (r.copies.0 as f64, r.copies.1 as f64))
        );
        println!("\n曲の中で決めた重み");
        println!("| 曲 | {} |", sm::AXIS_NAMES[..8].join(" | "));
        println!("|---|{}", "---|".repeat(8));
        let line = |name: &str, w: &[f64]| {
            let w: Vec<String> = w[..8].iter().map(|w| format!("{w:.2}")).collect();
            println!("| {name} | {} |", w.join(" | "));
        };
        if g == 0 {
            of(g).for_each(|r| line(&r.name, &r.weight));
        }
        let col = |a: usize| -> Vec<f64> { of(g).map(|r| r.weight[a]).collect() };
        let all: Vec<f64> = (0..sm::AXES).map(|a| mean_se(&col(a)).0).collect();
        line("平均", &all);
        let sd: Vec<f64> = (0..sm::AXES).map(|a| deviation(&col(a))).collect();
        line("曲ごとのばらつき", &sd);
        let secs: Vec<f64> = of(g).map(|r| r.secs).collect();
        println!(
            "\n振り分けの時間: 平均 {:.2} 秒、最大 {:.2} 秒",
            mean_se(&secs).0,
            secs.iter().copied().fold(0.0, f64::max)
        );
    }
    if groups.contains(&0) {
        println!("\n## 自分の曲の曲ごと(前 / 後、K)");
        let main = [0usize, 1, 2, 3];
        for ver in ["L-4", "M-1"] {
            let v = at(ver);
            println!("\n| {ver} | 前 | {} |", main.map(|w| ways[w].0).join(" | "));
            println!("|---|---|{}", "---|".repeat(main.len()));
            for r in of(0) {
                let cell = |w: usize| {
                    let p = &r.points[w][v];
                    format!(
                        "{:.3}(比 {:.2}、漏れ {:.2}、K {:.0})",
                        p.post, p.ratio, p.leak, p.k
                    )
                };
                let pre = r.points[0][v].pre;
                println!("| {} | {pre:.3} | {} |", r.name, main.map(cell).join(" | "));
            }
        }
    }
}
