//! 音の終わりの決め直し(`glaux_engine::offset_knee`)と、経路全体の最後の比べ(`--offsets`)。調査文書 13.32 節。
//!
//! 解析に渡すのは曲全体の音(`frames` と `side`)だけ。正解の音符は、音符を選ぶ重みの学習(試す曲は抜く)と採点にだけ使う。
//!
//! 音符を選ぶ所までは重いので、曲ごとの音符・骨組み・モデルの活性を `--cache DIR` に置いて使い回す

use super::*;
use glaux_engine::homomorphic_pitch as hp;
use glaux_engine::inverse_render as ir;
use glaux_engine::offset_knee::{self as ok, OffsetModel, Rule};
use glaux_engine::phase_carrier::{self as pc, EvidenceModel, PhaseField, PitchPrior};
use glaux_engine::self_metric as sm;
use glaux_engine::track_partition::{self as tp, PartitionModel};
use glaux_engine::{budget::par_map, notefit::Note as Cand, tensor_fold as tf};

/// 曲の骨組みのうち、起こす経路と採点が使う分
#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Bones {
    duration: f64,
    beats: Vec<f64>,
    downbeats: Vec<f64>,
    bpm: Option<f64>,
    beats_per_bar: Option<u32>,
    tuning: f64,
}

/// 音符を選んだ結果 1 つ(終わりを決め直す前)
#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Kept {
    name: String,
    notes: Vec<Cand>,
    probability: Vec<f32>,
}

/// 曲 1 つの材料
#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Material {
    group: String,
    index: usize,
    fold: usize,
    bones: Bones,
    /// basic-pitch の普通の設定で起こした音符(終わりは決め直したもの)
    base: Vec<Cand>,
    versions: Vec<Kept>,
    /// 譜起こしのモデルの「続き」の活性(0〜255。フレーム × 高さ)
    prior_times: Vec<f64>,
    prior: Vec<u8>,
}

#[derive(Clone, Copy, PartialEq)]
enum Source {
    Own,
    /// 作り方・曲の数・種・SoundFont を使う曲(0 = 使わない、1 = 半分、2 = 全部)
    Synth(Style, usize, u64, u8),
}

/// 測る曲の組。値を決めるのに使ってよいのは、先頭の 4 つだけ(4 つ目は、種 1 と同じ 12 曲を SoundFont で鳴らしたもの)。
/// 種 2 は 13.29 節の値と揃うかの確かめ用。種 6・7・104 は、すべてを決めた後に 1 度だけ測る
const GROUPS: [(&str, Source); 8] = [
    ("自分の曲", Source::Own),
    ("種1", Source::Synth(Style::Plain, 12, 1, 0)),
    ("種101", Source::Synth(Style::Wobble, 16, 101, 0)),
    ("種1SF", Source::Synth(Style::Plain, 12, 1, 2)),
    ("種2", Source::Synth(Style::Plain, 24, 2, 1)),
    ("種6", Source::Synth(Style::Plain, 24, 6, 1)),
    ("種7", Source::Synth(Style::Plain, 24, 7, 1)),
    ("種104", Source::Synth(Style::Wobble, 16, 104, 0)),
];
const TUNING: usize = 4;

struct Paths {
    own: Option<PathBuf>,
    sf2: Option<PathBuf>,
    cache: PathBuf,
}

fn cases_of(g: usize, paths: &Paths) -> Vec<Case> {
    match GROUPS[g].1 {
        Source::Own => {
            let mut dirs: Vec<PathBuf> = paths
                .own
                .as_ref()
                .and_then(|d| std::fs::read_dir(d).ok())
                .map(|r| r.filter_map(|e| e.ok().map(|e| e.path())).collect())
                .unwrap_or_default();
            dirs.retain(|p| p.join("project.json").is_file());
            dirs.sort();
            glaux_engine::budget::par_map(dirs.len(), 7, |i| project_case(&dirs[i], true))
                .into_iter()
                .filter_map(Result::ok)
                .collect()
        }
        Source::Synth(style, n, seed, sf) => glaux_engine::budget::par_map(n, 16, |i| {
            let use_sf = sf == 2 || (sf == 1 && i % 2 == 1);
            synth_case(
                style,
                i,
                seed,
                paths.sf2.as_deref().filter(|_| use_sf),
                true,
            )
        }),
    }
}

/// 音符を選ぶ重みの名前(並びは [`Material::versions`])
const VERSIONS: [&str; 3] = ["L-4", "M-1", "M-1拡充"];

fn wide(s: &PhaseSong) -> Vec<Vec<f32>> {
    let c = s.case;
    let homo =
        hp::HomomorphicPitchField::new(&c.frames, c.side.as_deref(), c.sample_rate, s.tuning);
    let mut x = s.sets[3].x.clone();
    hp::extend_features(&homo, &s.sets[3].notes, &mut x);
    x
}

fn material(
    s: &PhaseSong,
    x: &[Vec<f32>],
    group: &str,
    index: usize,
    models: [&EvidenceModel; 3],
) -> Material {
    let set = &s.sets[3];
    let versions = VERSIONS
        .iter()
        .zip(models)
        .enumerate()
        .map(|(k, (name, m))| {
            let x = if k == 0 { &set.x } else { x };
            let p: Vec<f32> = x.iter().map(|x| m.probability(x)).collect();
            let q = ir::rescore(&s.field, &set.notes, x, &p, &Default::default()).probability;
            let r = pc::refine_scored(&s.field, &set.notes, x, &q, &Default::default());
            Kept {
                name: (*name).to_owned(),
                notes: r.notes,
                probability: r.probability,
            }
        })
        .collect();
    let sk = &s.skeleton;
    Material {
        group: group.to_owned(),
        index,
        fold: s.fold,
        bones: Bones {
            duration: sk.duration_sec,
            beats: sk.beats.clone(),
            downbeats: sk.downbeats.clone(),
            bpm: sk.bpm,
            beats_per_bar: sk.beats_per_bar,
            tuning: s.tuning,
        },
        base: s
            .base
            .iter()
            .map(|n| Cand {
                start: n.start,
                end: n.end,
                pitch: n.pitch,
                vel: n.vel,
            })
            .collect(),
        versions,
        prior_times: s.priors.0.times.clone(),
        prior: s
            .priors
            .0
            .note
            .iter()
            .map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)
            .collect(),
    }
}

/// 値を決めるのに使う曲: 音符を選ぶ重みは、試す曲(の組)を抜いて学ぶ
fn build_tuning(paths: &Paths) -> Vec<Material> {
    let order = [1usize, 2, 3, 0];
    let (mut cases, mut place) = (Vec::new(), Vec::new());
    for g in order {
        let v = cases_of(g, paths);
        place.extend((0..v.len()).map(|i| (g, i)));
        cases.extend(v);
    }
    let songs = phase_songs(&cases, false);
    assert_eq!(songs.len(), cases.len(), "解析できない曲があります");
    let wide: Vec<Vec<Vec<f32>>> = songs.iter().map(wide).collect();
    // 学習に使う組: L-4 は自分の曲と種 1、M-1 はウォブルも、拡充版は種 1 の SoundFont 版も
    let uses: [&[usize]; 3] = [&[0, 1], &[0, 1, 2], &[0, 1, 2, 3]];
    let fit = |test: Option<usize>, k: usize, without: &[pc::Cue]| -> EvidenceModel {
        let rows: Vec<(&[f32], bool)> = songs
            .iter()
            .enumerate()
            .filter(|(i, s)| Some(s.fold) != test && uses[k].contains(&place[*i].0))
            .flat_map(|(i, s)| {
                let x = if k > 0 { &wide[i] } else { &s.sets[3].x };
                x.iter().map(|x| &x[..]).zip(s.sets[3].hit.iter().copied())
            })
            .collect();
        EvidenceModel::fit(&rows, without)
    };
    let mut models: BTreeMap<(Option<usize>, usize), EvidenceModel> = BTreeMap::new();
    // 種 101 は L-4 の学習に使っていないので、抜かなくてよい(13.30 節と同じ)
    let key = |i: usize, s: &PhaseSong, k: usize| -> (Option<usize>, usize) {
        ((k > 0 || place[i].0 != 2).then_some(s.fold), k)
    };
    for (i, s) in songs.iter().enumerate() {
        for k in 0..3 {
            let key = key(i, s, k);
            models.entry(key).or_insert_with(|| fit(key.0, k, &[]));
        }
    }
    // 同梱の `combined_evidence.json`: 譜起こしのモデルの活性がある場合・無い場合
    let all = [
        fit(None, 2, &[]),
        fit(None, 2, &[pc::Cue::Prior, pc::Cue::SidePrior]),
    ];
    if let Ok(t) = serde_json::to_string(&all) {
        std::fs::write(paths.cache.join("combined_evidence.json"), t + "\n").ok();
    }
    songs
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let m = [0, 1, 2].map(|k| &models[&key(i, s, k)]);
            material(s, &wide[i], GROUPS[place[i].0].0, place[i].1, m)
        })
        .collect()
}

/// 確かめにだけ使う曲: 同梱の重み(拡充版は調整用の曲すべてで学んだもの)をそのまま当てる
fn build_unseen(g: usize, paths: &Paths) -> Result<Vec<Material>, String> {
    let text = std::fs::read_to_string(paths.cache.join("combined_evidence.json"))
        .map_err(|e| format!("先に調整用の組を作ってください: {e}"))?;
    let [extended, _]: [EvidenceModel; 2] =
        serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let models = [
        EvidenceModel::builtin(true),
        hp::evidence_model(true),
        extended,
    ];
    let cases = cases_of(g, paths);
    let mut out = Vec::new();
    for part in cases.chunks(8) {
        for s in phase_songs(part, false) {
            let i = out.len();
            let m = [&models[0], &models[1], &models[2]];
            out.push(material(&s, &wide(&s), GROUPS[g].0, i, m));
        }
    }
    assert_eq!(out.len(), cases.len(), "解析できない曲があります");
    Ok(out)
}

fn load(g: usize, paths: &Paths) -> Result<Vec<Material>, String> {
    let name = if g < TUNING { "tuning" } else { GROUPS[g].0 };
    let path = paths.cache.join(format!("{name}.json"));
    let read =
        || -> Option<Vec<Material>> { serde_json::from_slice(&std::fs::read(&path).ok()?).ok() };
    let all = match read() {
        Some(v) => v,
        None => {
            let v = if g < TUNING {
                build_tuning(paths)
            } else {
                build_unseen(g, paths)?
            };
            let f = std::fs::File::create(&path).map_err(|e| e.to_string())?;
            serde_json::to_writer(std::io::BufWriter::new(f), &v).map_err(|e| e.to_string())?;
            v
        }
    };
    Ok(all.into_iter().filter(|m| m.group == GROUPS[g].0).collect())
}

pub fn run(arg: impl Fn(&str) -> Option<String>) {
    let pick = arg("--groups").unwrap_or_else(|| "0,1,2,3".into());
    let groups: Vec<usize> = pick
        .split(',')
        .filter_map(|x| x.parse().ok())
        .filter(|g| *g < GROUPS.len())
        .collect();
    let paths = Paths {
        own: arg("--project").map(PathBuf::from),
        sf2: arg("--unseen-sf2").map(PathBuf::from),
        cache: PathBuf::from(arg("--cache").unwrap_or_else(|| "target/offsets".into())),
    };
    if let Err(e) = std::fs::create_dir_all(&paths.cache) {
        return eprintln!("置き場を作れません: {e}");
    }
    let mut songs: Vec<(Material, Case)> = Vec::new();
    for g in groups {
        match load(g, &paths) {
            Ok(m) => songs.extend(m.into_iter().zip(cases_of(g, &paths))),
            Err(e) => return eprintln!("材料を用意できません: {e}"),
        }
    }
    let labels: serde_json::Value = arg("--labels")
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    let (save, points) = (arg("--offset-save"), arg("--points"));
    evaluate(&songs, &labels, save.as_deref(), points.as_deref());
}

impl Material {
    fn skeleton(&self) -> recon::Skeleton {
        let b = &self.bones;
        recon::Skeleton {
            duration_sec: b.duration,
            beats: b.beats.clone(),
            downbeats: b.downbeats.clone(),
            bpm: b.bpm,
            tempo_map: Vec::new(),
            beats_per_bar: b.beats_per_bar,
            tuning_cents: b.tuning,
            key: None,
            chords: Vec::new(),
            groove: None,
        }
    }

    fn prior(&self) -> PitchPrior {
        PitchPrior {
            times: self.prior_times.clone(),
            lo: 21,
            pitches: self.prior.len() / self.prior_times.len().max(1),
            note: self.prior.iter().map(|v| *v as f32 / 255.0).collect(),
            onset: Vec::new(),
        }
    }
}

/// 音符(始まりの順)ごとの、当たった正解の音符の長さ(音符の始まりから、正解の終わりまで)
fn true_secs(truth: &[Vec<NoteSpan>], notes: &[Cand]) -> Vec<Option<f64>> {
    let label = truth_labels(truth, notes);
    let far = |t: &NoteSpan, n: &Cand| (t.onset - n.start).abs();
    notes
        .iter()
        .zip(label)
        .map(|(n, t)| {
            truth[t?]
                .iter()
                .filter(|x| x.pitch == n.pitch && far(x, n) <= 0.05)
                .min_by(|a, b| far(a, n).total_cmp(&far(b, n)))
                .map(|x| x.offset - n.start)
        })
        .collect()
}

/// 終わりが当たったか([`mir_eval::note_f`] と同じ幅)
fn end_hit(secs: f64, truth: f64) -> bool {
    (secs - truth).abs() <= (0.2 * truth).max(0.05)
}

/// 終わりだけの比べ: 正解に当たった音符のうち、終わりも当たった割合・長すぎる割合
fn end_scores(notes: &[Cand], secs: &[Option<f64>]) -> (f64, f64) {
    let known: Vec<(f64, f64)> = notes
        .iter()
        .zip(secs)
        .filter_map(|(n, t)| Some((n.end - n.start, (*t)?)))
        .collect();
    let n = known.len().max(1) as f64;
    let hit = known.iter().filter(|(e, t)| end_hit(*e, *t)).count() as f64;
    let long = known.iter().filter(|(e, t)| !end_hit(*e, *t) && e > t);
    (hit / n, long.count() as f64 / n)
}

fn sorted(k: &Kept) -> (Vec<Cand>, Vec<f32>) {
    let mut v: Vec<(Cand, f32)> = k
        .notes
        .iter()
        .copied()
        .zip(k.probability.iter().copied())
        .collect();
    v.sort_by(|a, b| {
        a.0.start
            .total_cmp(&b.0.start)
            .then(a.0.pitch.cmp(&b.0.pitch))
    });
    v.into_iter().unzip()
}

/// 音符の列 1 つ(選び方 × 終わりの決め方)の、振り分けの材料
struct Line {
    cues: Vec<tf::NoteCue>,
    probability: Vec<f32>,
    traits: Vec<Vec<f32>>,
    places: Vec<Option<sm::Place>>,
    folded: Vec<usize>,
    label: Vec<Option<usize>>,
    /// 終わりを決めた音符(振り分ける前。トラックは 1 つ)と、和音に足す長い音
    done: recon::SongNotes,
}

struct Ready {
    group: usize,
    fold: usize,
    truth: Vec<Vec<NoteSpan>>,
    /// [選び方][終わりの決め方(以前・新しい)]
    lines: Vec<[Line; 2]>,
    /// 終わりの決め方ごとの (当たり, 長すぎ)
    ends: Vec<(f64, f64)>,
    /// [選び方][終わり(候補のまま・以前・新しい)] の「長短」の組の数え([`long_short`])
    pairs: Vec<[[f64; 6]; 3]>,
    secs: [f64; 3],
}

const RULES: [&str; 6] = [
    "候補のまま",
    "以前の決め方(L-4)",
    "6dB 下がった所",
    "2 直線の折れ点だけ(7.1)",
    "揃い具合の段差だけ(7.2)",
    "**すべての手がかり**",
];

fn prepare(m: &Material, c: &Case, model: &OffsetModel) -> Ready {
    let (mid, side, sr, tuning) = (
        &c.frames[..],
        c.side.as_deref(),
        c.sample_rate,
        m.bones.tuning,
    );
    let clock = std::time::Instant::now();
    let field = PhaseField::new(mid, side, sr, tuning);
    let field_secs = clock.elapsed().as_secs_f64();
    let prior = m.prior();
    let cx = ok::Context {
        prior: Some(&prior),
        heard: &m.base,
    };
    let grid = tf::BarGrid::new(
        &m.bones.beats,
        &m.bones.downbeats,
        m.bones.beats_per_bar.unwrap_or(4) as usize,
    );
    let tensor = tf::analyze(mid, side, sr, tuning, grid, &Default::default());
    let truth: Vec<Vec<NoteSpan>> = recon_truth(c).0.into_iter().map(|t| t.1).collect();
    let base: Vec<recon::RawNote> = m.base.iter().map(raw).collect();
    let mix = recon::MixAudio {
        mid,
        side,
        sample_rate: sr,
    };
    let mut ends = Vec::new();
    let mut knee_secs = 0.0;
    let mut pairs = Vec::new();
    let lines = m
        .versions
        .iter()
        .enumerate()
        .map(|(vi, v)| {
            let (notes, p) = sorted(v);
            let finish = |x: &[Cand], ringing| {
                recon::finish_tracks(&[x.to_vec()], ringing, &base, &mix, tuning)
            };
            let old = finish(&notes, None);
            let clock = std::time::Instant::now();
            let knee = ok::refine_offsets(&field, &notes, &cx, model, Rule::Evidence);
            if vi == 0 {
                knee_secs = clock.elapsed().as_secs_f64();
                let secs = true_secs(&truth, &notes);
                let old: Vec<Cand> = old.tracks[0].iter().map(cand).collect();
                ends = vec![end_scores(&notes, &secs), end_scores(&old, &secs)];
                for r in [Rule::Drop, Rule::Knee, Rule::Coherence] {
                    ends.push(end_scores(
                        &ok::refine_offsets(&field, &notes, &cx, model, r),
                        &secs,
                    ));
                }
                ends.push(end_scores(&knee, &secs));
            }
            let new = finish(&knee, Some(&notes[..]));
            let line = |notes: &[Cand], done: recon::SongNotes| {
                let (cues, probability) = tf::sorted_cues(&tensor, notes, &p);
                let after = tf::RefineOptions {
                    merge: false,
                    ..Default::default()
                };
                let sorted: Vec<Cand> = cues.iter().map(|c| c.note).collect();
                Line {
                    traits: tp::traits_of(&field, &cues),
                    places: sm::places(&tensor, &cues),
                    folded: tf::refine_and_cluster_with_tensor(&tensor, &sorted, &after).source,
                    label: truth_labels(&truth, &sorted),
                    cues,
                    probability,
                    done,
                }
            };
            let lines = [line(&notes, old), line(&knee, new)];
            let same: Vec<recon::RawNote> = notes.iter().map(raw).collect();
            pairs.push([
                long_short(&lines[0], &same, &truth),
                long_short(&lines[0], &lines[0].done.tracks[0], &truth),
                long_short(&lines[1], &lines[1].done.tracks[0], &truth),
            ]);
            lines
        })
        .collect();
    let len = mid.len() as f64 / sr as f64;
    Ready {
        group: GROUPS.iter().position(|g| g.0 == m.group).unwrap_or(0),
        fold: m.fold,
        truth,
        lines,
        ends,
        pairs,
        secs: [len, field_secs, knee_secs],
    }
}

fn raw(n: &Cand) -> recon::RawNote {
    recon::RawNote {
        start: n.start,
        end: n.end,
        pitch: n.pitch,
        vel: n.vel,
    }
}

fn cand(n: &recon::RawNote) -> Cand {
    Cand {
        start: n.start,
        end: n.end,
        pitch: n.pitch,
        vel: n.vel,
    }
}

/// 比べる経路: (名前, 選び方, 終わりの決め方, 振り分け)。先頭が今までの既定
type Way = (&'static str, usize, tp::Ends, tp::Splitter);
const WAYS: [Way; 12] = {
    use tp::Ends::{AfterSplit, BeforeSplit, Raw};
    use tp::Splitter::{Folded, Learned, SelfMetric};
    [
        ("L-4 の既定", 0, Raw, Folded),
        ("L-4 + 終わり(後)", 0, AfterSplit, Folded),
        ("L-4 + 終わり(先)", 0, BeforeSplit, Folded),
        ("M-1", 1, Raw, Folded),
        ("M-1 + 終わり(後)", 1, AfterSplit, Folded),
        ("M-1 + 終わり(先)", 1, BeforeSplit, Folded),
        ("M-1拡充", 2, Raw, Folded),
        ("M-1拡充 + 終わり(後)", 2, AfterSplit, Folded),
        ("M-1拡充 + 終わり(先)", 2, BeforeSplit, Folded),
        ("L-4 + 終わり(先)・学んだ散り方", 0, BeforeSplit, Learned),
        ("L-4 + 終わり(先)・曲内の重み", 0, BeforeSplit, SelfMetric),
        (
            "M-1拡充 + 終わり(先)・曲内の重み",
            2,
            BeforeSplit,
            SelfMetric,
        ),
    ]
};

/// 点の並び。先頭の 6 つの後ろに、パートごとの点(立ち上がり・終わりも)
type Points = BTreeMap<String, f64>;

/// 「長い音と短い音」の組(高さの条件なし)のうち、本当は同じトラックだった割合。
/// (同じトラックの組, 正解の分かる組, 同じトラックの組のうち本当に長短だった組, 組の数)
fn long_short(line: &Line, notes: &[recon::RawNote], truth: &[Vec<NoteSpan>]) -> [f64; 6] {
    let mut cues = line.cues.clone();
    for (c, n) in cues.iter_mut().zip(notes) {
        c.note.end = n.end;
    }
    let input = sm::SongInput {
        cues: &cues,
        traits: &line.traits,
        places: &line.places,
    };
    let loose = sm::ConstraintOptions {
        apart: 0,
        register: 128,
    };
    let pairs = &sm::extract_song_constraints(&input, &loose).cannot[0];
    let flat: Vec<Cand> = cues.iter().map(|c| c.note).collect();
    let secs = true_secs(truth, &flat);
    let mut out = [0f64; 6];
    out[3] = pairs.len() as f64;
    for (a, b) in pairs {
        if let (Some(x), Some(y)) = (line.label[*a], line.label[*b]) {
            out[1] += 1.0;
            if x == y {
                out[0] += 1.0;
                if let (Some(a), Some(b)) = (secs[*a], secs[*b]) {
                    let (long, short) = (a.max(b) > 1.0, a.min(b) < 0.3);
                    out[2] += f64::from(u8::from(long && short));
                    out[4] += f64::from(u8::from(!long));
                    out[5] += f64::from(u8::from(!short));
                }
            }
        }
    }
    out
}

fn measure(
    r: &Ready,
    m: &Material,
    c: &Case,
    way: usize,
    model: &PartitionModel,
    labels: &serde_json::Value,
) -> Points {
    let (_, v, ends, splitter) = WAYS[way];
    // 振り分けに見せる音符と、振り分けた後の音符(終わりだけが違う)
    let line = &r.lines[v][usize::from(ends == tp::Ends::BeforeSplit)];
    let done = &r.lines[v][usize::from(ends != tp::Ends::Raw)].done;
    let source = match splitter {
        tp::Splitter::Folded => line.folded.clone(),
        tp::Splitter::Learned => {
            let notes: Vec<Cand> = line.cues.iter().map(|c| c.note).collect();
            tp::partition(
                &line.traits,
                &notes,
                &line.probability,
                model,
                &Default::default(),
            )
            .source
        }
        tp::Splitter::SelfMetric => {
            let input = sm::SongInput {
                cues: &line.cues,
                traits: &line.traits,
                places: &line.places,
            };
            sm::partition_with_self_metric(&input, &Default::default()).source
        }
    };
    let k = source.iter().max().map_or(0, |m| m + 1);
    let mut tracks = vec![Vec::new(); k];
    for (n, z) in done.tracks[0].iter().zip(&source) {
        tracks[*z].push(*n);
    }
    let mut ring = vec![Vec::new(); if done.ring.is_empty() { 0 } else { k }];
    for (end, z) in done.ring.iter().flatten().zip(&source) {
        ring[*z].push(*end);
    }
    let est: Vec<Vec<NoteSpan>> = tracks
        .iter()
        .map(|t| t.iter().map(raw_span).collect())
        .collect();
    let s = mir_eval::multitrack_f(&r.truth, &est);
    let flat: Vec<NoteSpan> = r.truth.iter().flatten().copied().collect();
    let all: Vec<NoteSpan> = est.iter().flatten().copied().collect();
    let mut out = Points::new();
    out.insert("0 前".into(), s.pre.f);
    out.insert(
        "1 前(終わりも)".into(),
        mir_eval::note_f(&flat, &all, true).f,
    );
    out.insert("2 後".into(), s.post.f);
    out.insert("3 比".into(), s.ratio);
    out.insert("4 漏れ".into(), s.leakage);
    out.insert("5 本数".into(), s.k_estimate as f64);
    let song = recon::SongNotes {
        tracks,
        held: done.held.clone(),
        ring,
    };
    for (name, f) in assigned_scores(c, &m.skeleton(), &song, labels) {
        if name.contains("和声") {
            out.insert(format!("{name} 和声"), f.1);
            if name.starts_with("Role") {
                out.insert(name, f.0);
            }
        } else {
            out.insert(format!("{name} 終わりも"), f.1);
            out.insert(name, f.0);
        }
    }
    out
}

fn mean_se(x: &[f64]) -> (f64, f64) {
    let n = x.len().max(1) as f64;
    let m = x.iter().sum::<f64>() / n;
    let v = x.iter().map(|x| (x - m).powi(2)).sum::<f64>() / (n - 1.0).max(1.0);
    (m, (v / n).sqrt())
}

fn evaluate(
    songs: &[(Material, Case)],
    labels: &serde_json::Value,
    save: Option<&str>,
    out: Option<&str>,
) {
    let tuning = |g: &str| GROUPS[..TUNING].iter().any(|x| x.0 == g);
    // 1. 終わりの重みの学習の材料(調整用の曲だけ)
    let rows: Vec<Vec<ok::Example>> = par_map(songs.len(), 12, |i| {
        let (m, c) = &songs[i];
        if !tuning(&m.group) {
            return Vec::new();
        }
        let field = PhaseField::new(&c.frames, c.side.as_deref(), c.sample_rate, m.bones.tuning);
        let prior = m.prior();
        let cx = ok::Context {
            prior: Some(&prior),
            heard: &m.base,
        };
        let truth: Vec<Vec<NoteSpan>> = recon_truth(c).0.into_iter().map(|t| t.1).collect();
        let (notes, _) = sorted(&m.versions[0]);
        ok::examples(&field, &notes, &true_secs(&truth, &notes), &cx)
    });
    let fit = |skip: Option<usize>| -> Vec<ok::Example> {
        let keep = |i: &usize| Some(songs[*i].0.fold) != skip;
        (0..songs.len())
            .filter(keep)
            .flat_map(|i| rows[i].iter().copied())
            .collect()
    };
    if let Some(path) = save {
        let all = fit(None);
        let models = [OffsetModel::fit(&all), OffsetModel::fit_without_prior(&all)];
        match serde_json::to_string(&models).map(|x| std::fs::write(path, x + "\n")) {
            Ok(Ok(())) => println!("終わりの重みを書き出しました({} 行): {path}", all.len()),
            e => eprintln!("書き出せません: {e:?}"),
        }
    }
    let mut models: BTreeMap<Option<usize>, OffsetModel> = BTreeMap::new();
    models.insert(None, OffsetModel::builtin(true));
    let key = |m: &Material| tuning(&m.group).then_some(m.fold);
    for (m, _) in songs {
        models
            .entry(key(m))
            .or_insert_with(|| OffsetModel::fit(&fit(Some(m.fold))));
    }
    // 2. 音符の列ごとの材料
    let ready: Vec<Ready> = par_map(songs.len(), 12, |i| {
        let (m, c) = &songs[i];
        prepare(m, c, &models[&key(m)])
    });
    // 3. 学んだ散り方: 自分の曲と種 1 から、試す曲の組を抜いて学ぶ(それ以外は同梱の重み)
    let partition = |way: usize, r: &Ready| -> PartitionModel {
        if r.group > 1 && r.group != 3 {
            return PartitionModel::builtin();
        }
        let (_, v, ends, _) = WAYS[way];
        let rows: Vec<tp::Labeled> = ready
            .iter()
            .filter(|x| x.group <= 1 && x.fold != r.fold)
            .map(|x| &x.lines[v][usize::from(ends == tp::Ends::BeforeSplit)])
            .map(|l| tp::Labeled {
                traits: &l.traits,
                label: &l.label,
            })
            .collect();
        PartitionModel::fit(&rows)
    };
    // 4. 経路ごとの点
    let points: Vec<Vec<Points>> = par_map(songs.len(), 12, |i| {
        let (m, c) = &songs[i];
        let r = &ready[i];
        (0..WAYS.len())
            .map(|w| {
                let model = match WAYS[w].3 {
                    tp::Splitter::Learned => partition(w, r),
                    _ => PartitionModel::default(),
                };
                measure(r, m, c, w, &model, labels)
            })
            .collect()
    });
    if let Some(path) = out {
        let rows: Vec<_> = (0..songs.len())
            .flat_map(|i| (0..WAYS.len()).map(move |w| (i, w)))
            .map(|(i, w)| {
                let r = &ready[i];
                serde_json::json!({"group": GROUPS[r.group].0, "song": songs[i].1.name,
                    "way": WAYS[w].0, "points": points[i][w]})
            })
            .collect();
        if let Err(e) = std::fs::write(path, serde_json::Value::from(rows).to_string()) {
            eprintln!("{path} に書けません: {e}");
        }
    }
    let groups: Vec<usize> = (0..GROUPS.len())
        .filter(|g| ready.iter().any(|r| r.group == *g))
        .collect();
    let of =
        |g: usize| -> Vec<usize> { (0..songs.len()).filter(|i| ready[*i].group == g).collect() };
    println!(
        "\n== 終わりだけの比べ: 正解に当たった音符のうち、終わりも当たった割合(長すぎる割合) =="
    );
    println!(
        "| 決め方 | {} |",
        groups
            .iter()
            .map(|g| GROUPS[*g].0)
            .collect::<Vec<_>>()
            .join(" | ")
    );
    println!("|---|{}", "---|".repeat(groups.len()));
    for (k, name) in RULES.iter().enumerate() {
        let cell = |g: &usize| {
            let a: Vec<f64> = of(*g).into_iter().map(|i| ready[i].ends[k].0).collect();
            let b: Vec<f64> = of(*g).into_iter().map(|i| ready[i].ends[k].1).collect();
            format!("{:.3}({:.2})", mean_se(&a).0, mean_se(&b).0)
        };
        println!(
            "| {name} | {} |",
            groups.iter().map(cell).collect::<Vec<_>>().join(" | ")
        );
    }
    println!("\n時間(曲の長さに対する割合): 位相場 / 終わりの決め直し");
    for g in &groups {
        let s = of(*g).into_iter().fold([0f64; 3], |a, i| {
            std::array::from_fn(|k| a[k] + ready[i].secs[k])
        });
        println!(
            "- {}: {:.3}% / {:.4}%",
            GROUPS[*g].0,
            100.0 * s[1] / s[0],
            100.0 * s[2] / s[0]
        );
    }
    for g in &groups {
        println!("\n## {}({} 曲)", GROUPS[*g].0, of(*g).len());
        println!("\n「長い音と短い音」の組のうち、本当は同じトラックだった割合(正解の分かる組 / 組の数。間違いのうち、本当に長短だった・長い方が違った・短い方が違った割合)");
        for (v, version) in VERSIONS.iter().enumerate() {
            for (e, end) in ["候補のまま", "以前", "新しい"].iter().enumerate() {
                let s = of(*g).into_iter().fold([0f64; 6], |a, i| {
                    std::array::from_fn(|k| a[k] + ready[i].pairs[v][e][k])
                });
                let part = |k: usize| s[k] / s[0].max(1.0);
                println!(
                    "- {version}・{end}: {:.3}({:.0} / {:.0}。{:.2}、{:.2}、{:.2})",
                    s[0] / s[1].max(1.0),
                    s[1],
                    s[3],
                    part(2),
                    part(4),
                    part(5)
                );
            }
        }
        let mut names: Vec<String> = of(*g)
            .into_iter()
            .flat_map(|i| points[i][0].keys().cloned())
            .collect();
        names.sort();
        names.dedup();
        for name in &names {
            println!("\n{name}");
            let base: Vec<Option<f64>> = of(*g)
                .into_iter()
                .map(|i| points[i][0].get(name).copied())
                .collect();
            for (w, (label, ..)) in WAYS.iter().enumerate() {
                let v: Vec<Option<f64>> = of(*g)
                    .into_iter()
                    .map(|i| points[i][w].get(name).copied())
                    .collect();
                let known: Vec<f64> = v.iter().flatten().copied().collect();
                let d: Vec<f64> = v
                    .iter()
                    .zip(&base)
                    .filter_map(|(a, b)| Some((*a)? - (*b)?))
                    .collect();
                let (gain, se) = mean_se(&d);
                println!(
                    "  {:.3}  {gain:+.3} ± {se:.3}({} / {})  {label}",
                    mean_se(&known).0,
                    d.iter().filter(|d| **d > 0.0).count(),
                    d.len()
                );
            }
        }
    }
    if groups.contains(&0) {
        println!(
            "\n## 自分の曲の曲ごと(前 / 前〈終わりも〉 / 後。{}・{}・{})",
            WAYS[0].0, WAYS[1].0, WAYS[7].0
        );
        for i in of(0) {
            let cell = |w: usize| {
                let p = &points[i][w];
                format!(
                    "{:.3} / {:.3} / {:.3}",
                    p["0 前"], p["1 前(終わりも)"], p["2 後"]
                )
            };
            println!(
                "| {} | {} |",
                songs[i].1.name,
                [0, 1, 7].map(cell).join(" | ")
            );
        }
    }
}
