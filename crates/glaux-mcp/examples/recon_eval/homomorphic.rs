//! フィルタによらない高さの確からしさ(`glaux_engine::homomorphic_pitch`)の評価(`--homomorphic`)。調査文書 13.30 節。
//!
//! 解析に渡すのは曲全体の音(`frames` と `side`)だけ。正解の音符は、手がかりの重みの学習(試す曲は抜く)と採点にだけ使う。
//! `--unseen` の曲(種 2・3 の普通の曲、種 102 のウォブルの曲)は、学習にも値の調整にも使わない

use super::*;
use glaux_engine::homomorphic_pitch as hp;
use glaux_engine::inverse_render as ir;
use glaux_engine::phase_carrier::{self as pc, Cue, EvidenceModel};
use glaux_engine::{notefit::Note as Cand, tensor_fold as tf};

/// 見ていない曲の印([`Case::tags`])
pub const UNSEEN: &str = "unseen:";

struct Song<'a> {
    s: PhaseSong<'a>,
    /// 集計の組
    group: String,
    unseen: bool,
    wobble: bool,
    homo: hp::HomomorphicPitchField,
    /// 今の候補(先頭の `base` 個)と、経路から足した候補
    notes: Vec<Cand>,
    base: usize,
    x: Vec<Vec<f32>>,
    /// 今の候補だけ・全部での、正解の音符に当たったか
    hit: [Vec<bool>; 2],
    carriers: Vec<Cand>,
}

/// 正解の音符を 1 つずつ、いちばん近い候補に当てる
fn hits(truth: &[Vec<NoteSpan>], notes: &[Cand]) -> Vec<bool> {
    let mut by_pitch: BTreeMap<u8, Vec<usize>> = BTreeMap::new();
    for (i, n) in notes.iter().enumerate() {
        by_pitch.entry(n.pitch).or_default().push(i);
    }
    let mut hit = vec![false; notes.len()];
    for t in truth.iter().flatten() {
        let gap = |i: usize| (notes[i].start - t.onset).abs();
        let best = by_pitch
            .get(&t.pitch)
            .into_iter()
            .flatten()
            .filter(|i| !hit[**i] && gap(**i) <= 0.05)
            .min_by(|a, b| gap(**a).total_cmp(&gap(**b)));
        if let Some(i) = best {
            hit[*i] = true;
        }
    }
    hit
}

/// 同じ高さ・同じ時刻(50ms 以内)に別のトラックが重ねた音符を 1 つと数えた数
fn distinct(truth: &[Vec<NoteSpan>]) -> usize {
    let mut v: Vec<(u8, f64)> = truth.iter().flatten().map(|n| (n.pitch, n.onset)).collect();
    v.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)));
    let mut last = (255u8, f64::MIN);
    let mut n = 0;
    for x in v {
        if x.0 != last.0 || x.1 - last.1 > 0.05 {
            n += 1;
            last = x;
        }
    }
    n
}

/// 当たりの候補が外れより大きい値を持つ割合(0.5 = 見分けられない)
fn auc(pos: &[f32], neg: &[f32]) -> f64 {
    let mut all: Vec<(f32, bool)> = pos.iter().map(|x| (*x, true)).collect();
    all.extend(neg.iter().map(|x| (*x, false)));
    all.sort_by(|a, b| a.0.total_cmp(&b.0));
    let (mut sum, mut i) = (0.0, 0);
    while i < all.len() {
        let mut j = i;
        while j < all.len() && all[j].0 == all[i].0 {
            j += 1;
        }
        let rank = 0.5 * (i + j - 1) as f64 + 1.0;
        sum += rank * all[i..j].iter().filter(|x| x.1).count() as f64;
        i = j;
    }
    let (p, n) = (pos.len() as f64, neg.len() as f64);
    (sum - p * (p + 1.0) / 2.0) / (p * n).max(1.0)
}

fn load<'a>(cases: &'a [Case]) -> Vec<Song<'a>> {
    println!(
        "\n== 候補: 当たりの上限 今 → 経路の候補を足す(重ねた音符を 1 つと数えた割合)・時間 =="
    );
    let mut out: Vec<Song> = Vec::new();
    for s in phase_songs(cases, false) {
        let c = s.case;
        let secs = c.frames.len() as f64 / c.sample_rate as f64;
        let t0 = std::time::Instant::now();
        let homo =
            hp::HomomorphicPitchField::new(&c.frames, c.side.as_deref(), c.sample_rate, s.tuning);
        let field_secs = t0.elapsed().as_secs_f64();
        let carriers = hp::carrier_notes(&homo, &s.field);
        let set = &s.sets[3];
        let mut notes = set.notes.clone();
        let base = notes.len();
        for n in &carriers {
            let same = |m: &Cand| m.pitch == n.pitch && (m.start - n.start).abs() <= 0.05;
            if !notes.iter().any(same) {
                notes.push(*n);
            }
        }
        let mut x = set.x.clone();
        x.extend(pc::describe(&s.field, &notes[base..], &s.context()));
        hp::extend_features(&homo, &notes, &mut x);
        let took = t0.elapsed().as_secs_f64();
        // 定理 5.4 の手がかりは、比べるためだけに測る
        for (x, n) in x.iter_mut().zip(&notes) {
            x.extend(hp::describe_carrier(&homo, n));
        }
        let hit = [hits(&s.truth, &notes[..base]), hits(&s.truth, &notes)];
        let n = s.truth.iter().map(|t| t.len()).sum::<usize>();
        let share = |h: &[bool]| h.iter().filter(|h| **h).count() as f64 / n as f64;
        println!(
            "{:<18}正解 {n:>5} 重ねを除く {:.3}  今 {base} ({:.3}) → {} ({:.3})  経路 {}  時間: 場 {:.2}% 全体 {:.2}%",
            c.name,
            distinct(&s.truth) as f64 / n as f64,
            share(&hit[0]),
            notes.len(),
            share(&hit[1]),
            carriers.len(),
            100.0 * field_secs / secs,
            100.0 * took / secs
        );
        let unseen = c.tags.iter().find_map(|t| t.strip_prefix(UNSEEN));
        let wobble = c.tags.iter().any(|t| t == "style:wobble");
        let group = match (unseen, s.real, wobble) {
            (Some(seed), _, _) => format!("未見 種{seed}"),
            (_, true, _) => "自分の曲".into(),
            (_, _, true) => "ウォブル 種101".into(),
            _ => "普通 種1".into(),
        };
        out.push(Song {
            group,
            unseen: unseen.is_some(),
            wobble,
            homo,
            notes,
            base,
            x,
            hit,
            carriers,
            s,
        });
    }
    out
}

/// 比べる組み立て 1 つ
struct Variant {
    name: &'static str,
    /// 新しい手がかりをいくつまで使うか([`hp::FEATURES`]、その後ろに [`hp::CARRIER_FEATURES`])
    count: usize,
    /// 使わない手がかりの番号
    off: Vec<usize>,
    /// ウォブルの曲(種 101)も学習に使う
    wobble: bool,
    /// 経路の候補も足す
    carriers: bool,
}

struct Outcome {
    group: String,
    system: String,
    score: mir_eval::MultiTrackScores,
    row: ReconRow,
}

pub fn eval(cases: &[Case], save: Option<&Path>) {
    let songs = load(cases);
    let mut groups: Vec<String> = Vec::new();
    for s in &songs {
        if !groups.contains(&s.group) {
            groups.push(s.group.clone());
        }
    }

    println!("\n== 手がかり 1 つずつの見分ける力(高さ E4 以下の候補。0.5 = 見分けられない)==");
    print!("{:<44}", "");
    groups.iter().for_each(|g| print!("{g:>16}"));
    println!();
    let old = pc::FEATURES.len();
    let all = [&hp::FEATURES[..], &hp::CARRIER_FEATURES[..]].concat();
    let names = [4usize, 30, 33, 37].into_iter().chain(old..old + all.len());
    for k in names {
        let name = pc::FEATURES.get(k).map_or_else(|| all[k - old], |f| f.0);
        print!("{name:<44}");
        for g in &groups {
            let (mut pos, mut neg) = (Vec::new(), Vec::new());
            for s in songs.iter().filter(|s| s.group == *g) {
                for i in (0..s.base).filter(|i| s.notes[*i].pitch <= 64) {
                    if s.hit[0][i] {
                        pos.push(s.x[i][k]);
                    } else {
                        neg.push(s.x[i][k]);
                    }
                }
            }
            print!("{:>16.3}", auc(&pos, &neg));
        }
        println!();
    }

    let v = |name, count, off: &[usize], wobble, carriers| Variant {
        name,
        count,
        off: off.to_vec(),
        wobble,
        carriers,
    };
    const NEW: usize = hp::FEATURES.len();
    const ALL: usize = NEW + hp::CARRIER_FEATURES.len();
    let mut variants = vec![
        v("L-4 既定", 0, &[], false, false),
        v("+新しい手がかり", NEW, &[], false, false),
        v("+ウォブルで学習", 0, &[], true, false),
        v("+両方", NEW, &[], true, false),
        v("+両方+搬送波", ALL, &[], true, false),
        v("+両方+経路の候補", NEW, &[], true, true),
    ];
    if std::env::var("RECON_ABLATE").is_ok() {
        variants.extend([
            v("  −確からしさ 3 種", NEW, &[0, 1, 2], true, false),
            v("  −間隔・ケプストラム", NEW, &[3, 4], true, false),
            v("  −経路", NEW, &[5, 6], true, false),
            v("  間隔だけ", NEW, &[0, 1, 2, 4, 5, 6], true, false),
            v("  搬送波だけ", ALL, &[0, 1, 2, 3, 4, 5, 6], true, false),
        ]);
    }

    let mut out: Vec<Outcome> = Vec::new();
    let mut push = |s: &Song, name: &str, est: Vec<Vec<NoteSpan>>| {
        let row = ReconRow::new(s.s.case, name, &s.s.truth, &est, &s.s.drums);
        out.push(Outcome {
            group: s.group.clone(),
            system: name.to_owned(),
            score: row.score.clone(),
            row,
        });
    };
    let after = tf::RefineOptions {
        merge: false,
        ..Default::default()
    };
    let cluster = |s: &Song, notes: &[Cand]| -> Vec<Vec<NoteSpan>> {
        tf::refine_and_cluster_with_tensor(&s.s.tensor, notes, &after)
            .tracks()
            .iter()
            .map(|t| t.iter().map(cand_span).collect())
            .collect()
    };
    for var in &variants {
        let keep = |x: &[f32]| -> Vec<f32> {
            let mut x = x.to_vec();
            x.truncate(old + var.count);
            var.off.iter().for_each(|k| x[old + k] = 0.0);
            x
        };
        let xs: Vec<Vec<Vec<f32>>> = songs
            .iter()
            .map(|s| {
                let n = if var.carriers { s.notes.len() } else { s.base };
                s.x[..n].iter().map(|x| keep(x)).collect()
            })
            .collect();
        let fit = |test: Option<usize>, without: &[Cue]| -> EvidenceModel {
            let rows: Vec<(&[f32], bool)> = songs
                .iter()
                .zip(&xs)
                .filter(|(s, _)| !s.unseen && (var.wobble || !s.wobble))
                .filter(|(s, _)| Some(s.s.fold) != test)
                .flat_map(|(s, x)| {
                    let hit = &s.hit[usize::from(var.carriers)];
                    x.iter().map(|x| &x[..]).zip(hit.iter().copied())
                })
                .collect();
            EvidenceModel::fit(&rows, without)
        };
        let mut models: BTreeMap<Option<usize>, EvidenceModel> = BTreeMap::new();
        for (s, x) in songs.iter().zip(&xs) {
            // 学習に使っていない曲は、学習用の曲すべてで学んだ重みで
            let trained = !s.unseen && (var.wobble || !s.wobble);
            let fold = trained.then_some(s.s.fold);
            let m = models.entry(fold).or_insert_with(|| fit(fold, &[]));
            let notes = &s.notes[..x.len()];
            let p: Vec<f32> = x.iter().map(|x| m.probability(x)).collect();
            let q = ir::rescore(&s.s.field, notes, x, &p, &Default::default()).probability;
            let kept = pc::refine_scored(&s.s.field, notes, x, &q, &Default::default());
            push(s, var.name, cluster(s, &kept.notes));
            if var.name == "+両方" {
                // 低い音を経路に替える: 全部 / 搬送波の残り(定理 5.4)がはっきり小さい所だけ
                push(
                    s,
                    "  低い音を全部経路に",
                    cluster(s, &replace_low(s, &kept.notes, false)),
                );
                push(
                    s,
                    "  低い音を残りで選ぶ",
                    cluster(s, &replace_low(s, &kept.notes, true)),
                );
            }
        }
        if let (Some(path), "+両方") = (save, var.name) {
            // 譜起こしのモデルの活性がある場合・無い場合の 2 つ
            let v = [fit(None, &[]), fit(None, &[Cue::Prior, Cue::SidePrior])];
            match serde_json::to_string(&v).map(|s| std::fs::write(path, s + "\n")) {
                Ok(Ok(())) => println!("重みを書き出しました: {}", path.display()),
                e => eprintln!("重みを書き出せません: {e:?}"),
            }
        }
        eprintln!("  {} を測りました", var.name);
    }
    for s in &songs {
        push(s, "経路だけ(今)", {
            let v = pc::track_wobble_carriers(&s.s.field);
            vec![v.iter().map(|n| cand_span(&n.note)).collect()]
        });
        push(
            s,
            "経路だけ(新)",
            vec![s.carriers.iter().map(cand_span).collect()],
        );
    }

    let mut systems: Vec<&str> = Vec::new();
    for o in &out {
        if !systems.contains(&o.system.as_str()) {
            systems.push(&o.system);
        }
    }
    println!("\n== 曲ごと(自分の曲・ウォブル): 振り分ける前 / 後の F ==");
    for s in songs.iter().filter(|s| s.s.real || s.wobble) {
        print!("{:<16}{:<18}", s.group, s.s.case.name);
        for sys in &variants {
            let r = out.iter().find(|o| {
                o.system == sys.name && o.group == s.group && o.row.song == s.s.case.name
            });
            if let Some(r) = r {
                print!("  {:.3}/{:.3}", r.score.pre.f, r.score.post.f);
            }
        }
        println!();
    }
    println!("\n== 組ごとの平均: 前 / 後の F、適合率・再現率(前)、余分(倍音・弾き直し・ドラム・ほか)、L-4 との差(曲ごとの差の平均 ± 標準誤差、上がった曲の数)==");
    for g in &groups {
        let of = |sys: &str| -> Vec<&Outcome> {
            out.iter()
                .filter(|o| o.group == *g && o.system == sys)
                .collect()
        };
        let base = of("L-4 既定");
        for sys in &systems {
            let v = of(sys);
            let n = v.len() as f64;
            let m = |f: &dyn Fn(&Outcome) -> f64| v.iter().map(|o| f(o)).sum::<f64>() / n;
            let extra: Vec<usize> = (0..4)
                .map(|k| v.iter().map(|o| o.row.extra[k]).sum())
                .collect();
            print!(
                "{g:<16}{sys:<22}{:.3} / {:.3}  P {:.3} R {:.3}  {extra:?}",
                m(&|o| o.score.pre.f),
                m(&|o| o.score.post.f),
                m(&|o| o.score.pre.precision),
                m(&|o| o.score.pre.recall),
            );
            let pick: [fn(&Outcome) -> f64; 2] = [|o| o.score.pre.f, |o| o.score.post.f];
            for f in pick {
                let d: Vec<f64> = v.iter().zip(&base).map(|(a, b)| f(a) - f(b)).collect();
                let mean = d.iter().sum::<f64>() / n;
                let var = d.iter().map(|d| (d - mean).powi(2)).sum::<f64>() / (n - 1.0).max(1.0);
                let up = d.iter().filter(|d| **d > 0.0).count();
                print!("  {mean:+.4} ± {:.4}({up}/{n})", (var / n).sqrt());
            }
            println!();
        }
    }
}

/// 低い音(経路の通る範囲)を、経路の音符に替える。`check` なら、経路の音符ごとに、同じ時刻の選び直した音符のどれよりも
/// 搬送波の残りがはっきり(2% 以上)小さいときだけ替える
fn replace_low(s: &Song, kept: &[Cand], check: bool) -> Vec<Cand> {
    const TOP: u8 = 52;
    let mut gone = vec![false; kept.len()];
    let mut added = Vec::new();
    for c in s.carriers.iter().filter(|c| c.pitch <= TOP) {
        let over: Vec<usize> = (0..kept.len())
            .filter(|i| {
                let n = &kept[*i];
                n.pitch <= TOP && n.start < c.end - 0.05 && n.end > c.start + 0.05
            })
            .collect();
        if check && !over.is_empty() {
            let a = s.homo.frame(c.start + 0.06);
            let r = a..(s.homo.frame(c.end).max(a + 2)).min(a + 24);
            let rest = |p: u8| s.homo.carrier_fit(&r, p as f64).filtered;
            let now = over
                .iter()
                .map(|i| rest(kept[*i].pitch))
                .fold(1.0, f32::min);
            if rest(c.pitch) > 0.98 * now {
                continue;
            }
        }
        over.iter()
            .filter(|i| kept[**i].start >= c.start - 0.1)
            .for_each(|i| gone[*i] = true);
        added.push(*c);
    }
    let mut out: Vec<Cand> = kept
        .iter()
        .zip(&gone)
        .filter(|(_, g)| !**g)
        .map(|(n, _)| *n)
        .collect();
    out.extend(added);
    out.sort_by(|a, b| a.start.total_cmp(&b.start));
    out
}
