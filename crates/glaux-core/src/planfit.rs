//! 作る道具(write_*)がパートの計画を目安にする。
//!
//! トラックに採用済みのパートの計画があれば、区間ごとに:
//! - 鳴らさない区間(存在の段階 0)と固定の区間には書かない
//! - 音域の帯から外れた音を帯へ寄せる(まず区間の音をまとめてオクターブで動かして旋律の形を保ち、
//!   それでも外れる音だけを 1 つずつオクターブで折り返す)
//! - 存在の段階に合わせて強さを変える([`PRESENCE_GAIN`]。支えが基準。区間の中の強弱の比は保つ)
//!
//! 区間の盛り上がりの形(曲の区間の curve)があれば、区間の中の強さもその形に沿わせる(クレッシェンドなど)。
//! これは曲全体の計画なので、パートの計画の無いトラックにも効く([`fit_curves`])。
//!
//! 推定の計画(state: estimated)と案(state: proposal)は目安にしない(人が確かめた計画だけ)。

use crate::model::{Note, Project, SectionMarker};
use crate::plan::{PartPlan, Plan, PlanSet};
use serde::Serialize;

/// 区間 1 つぶんの合わせた結果
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SectionFit {
    /// 区間の名前
    pub section: String,
    /// 外した音の数(鳴らさない区間・固定の区間)
    #[serde(skip_serializing_if = "is_zero")]
    pub removed: usize,
    /// 外した理由("鳴らさない" / "固定")
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<&'static str>,
    /// 区間の音をまとめて動かしたオクターブ(+ で上)
    #[serde(skip_serializing_if = "is_zero_i")]
    pub octave: i32,
    /// 1 つずつ折り返した音の数
    #[serde(skip_serializing_if = "is_zero")]
    pub folded: usize,
    /// 強さを変えた倍率(区間の音の平均。変えていなければ省略)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub velocity_scale: Option<f64>,
    /// 区間の盛り上がりの形(curve)に沿って強さを変えた
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub velocity_curve: bool,
}

impl SectionFit {
    fn new(section: &str) -> SectionFit {
        SectionFit {
            section: section.to_owned(),
            removed: 0,
            reason: None,
            octave: 0,
            folded: 0,
            velocity_scale: None,
            velocity_curve: false,
        }
    }

    fn changed(&self) -> bool {
        self.removed > 0 || self.octave != 0 || self.folded > 0 || self.velocity_scale.is_some()
    }
}

/// 計画に合わせた結果(応答に載せる)
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PlanFit {
    /// パートの計画(曲の区間の形だけに合わせたときは省略)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    /// 何か変えた区間だけ
    pub sections: Vec<SectionFit>,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

fn is_zero_i(n: &i32) -> bool {
    *n == 0
}

/// トラック `track_id` の、採用済みのパートの計画
pub fn part_plan_for<'a>(plans: &'a PlanSet, track_id: &str) -> Option<(&'a Plan, PartPlan)> {
    plans
        .plans
        .values()
        .filter(|p| p.kind == "part" && p.state.is_none())
        .find_map(|p| {
            let pp: PartPlan = serde_json::from_value(p.body.clone()).ok()?;
            (pp.track.as_deref() == Some(track_id)).then_some((p, pp))
        })
}

/// 曲の区間 1 つと、曲の上の範囲 [start, end)(最後の区間は曲の終わりまで = `u64::MAX`)
struct Span<'a> {
    marker: &'a SectionMarker,
    start: u64,
    end: u64,
}

impl Span<'_> {
    fn is(&self, id: &str) -> bool {
        self.marker.id.as_ref().is_some_and(|x| x.as_str() == id)
    }
}

fn section_spans(project: &Project) -> Vec<Span<'_>> {
    let mut marks: Vec<&SectionMarker> = project.sections.iter().collect();
    marks.sort_by_key(|m| m.tick);
    (0..marks.len())
        .map(|i| Span {
            marker: marks[i],
            start: marks[i].tick.0,
            end: marks.get(i + 1).map_or(u64::MAX, |n| n.tick.0),
        })
        .collect()
}

/// 曲の範囲 [start, end) にかかる区間の計画の音域の帯をまとめたもの(いちばん低い下端・いちばん高い上端)。
/// 範囲を指定されなかった道具が、作るときの音域に使う
pub fn register_for_range(
    project: &Project,
    pp: &PartPlan,
    start: u64,
    end: u64,
) -> Option<(u8, u8)> {
    let spans = section_spans(project);
    let mut out: Option<(u8, u8)> = None;
    for s in &pp.sections {
        let Some([lo, hi]) = s.register else { continue };
        if s.presence == 0 || lo > hi {
            continue;
        }
        let Some(at) = spans.iter().find(|r| r.is(&s.section)) else {
            continue;
        };
        if at.start < end && at.end > start {
            out = Some(out.map_or((lo, hi), |(l, h)| (l.min(lo), h.max(hi))));
        }
    }
    out
}

/// 音を帯 [lo, hi] へオクターブで折り返す(帯が 1 オクターブより狭くて入らなければ、いちばん近い所)
fn fold_into(pitch: u8, lo: u8, hi: u8) -> u8 {
    let mut p = pitch as i32;
    while p < lo as i32 && p + 12 <= 127 {
        p += 12;
    }
    while p > hi as i32 && p - 12 >= 0 {
        p -= 12;
    }
    if p < lo as i32 || p > hi as i32 {
        // 入らないときは、上下のどちらか近い方の候補
        let up = (p + 12).min(127);
        let dist = |q: i32| (q - lo as i32).max(0) + (q - hi as i32).max(0);
        if dist(up) < dist(p) {
            p = up;
        }
    }
    p.clamp(0, 127) as u8
}

/// 曲の範囲 [start, end) の、ドラムなどの音の多さ(0〜1)の目安。区間の盛り上がり(長さで重みを付けた平均。
/// 5 で 0.6 = 計画の無いときの既定)と、パートの計画の存在の段階(1 段 0.05)から。どちらも無ければ None
pub fn intensity_for_range(
    project: &Project,
    pp: Option<&PartPlan>,
    start: u64,
    end: u64,
) -> Option<f64> {
    let (mut energy, mut e_len) = (0.0, 0.0);
    let (mut step, mut p_len) = (0.0, 0.0);
    for s in section_spans(project) {
        let len = s.end.min(end).saturating_sub(s.start.max(start)) as f64;
        if len <= 0.0 {
            continue;
        }
        let part = s.marker.id.as_ref().and_then(|id| pp?.section(id.as_str()));
        // 書かない区間は数えない
        if part.is_some_and(|p| p.presence == 0 || p.locked) {
            continue;
        }
        if let Some(e) = s.marker.energy_mean() {
            energy += e as f64 * len;
            e_len += len;
        }
        if let Some(p) = part {
            step += (p.presence as f64 - 3.0) * len;
            p_len += len;
        }
    }
    if e_len + p_len == 0.0 {
        return None;
    }
    let mean = |sum: f64, len: f64, other: f64| if len > 0.0 { sum / len } else { other };
    let v = 0.3 + 0.06 * mean(energy, e_len, 5.0) + 0.05 * mean(step, p_len, 0.0);
    Some((v.clamp(0.25, 0.95) * 100.0).round() / 100.0)
}

/// 存在の段階 0〜5 ごとの、強さの倍率(支え = 1)。段階の間はおよそ 1〜3 dB。
/// 測る側([`crate::designcheck`])は音量と平均の強さを dB にして段階を決めるので、dB で並べた値を使う。
/// 段階の差のうち強さで出せる分だけで、残り(トラックの音量・音の数)は動かさない
pub const PRESENCE_GAIN: [f64; 6] = [0.0, 0.5, 0.72, 1.0, 1.12, 1.25];

/// 盛り上がりの目盛り 1 つぶんの強さ(dB)と、区間の平均からの差の上限(dB)
const CURVE_DB: f64 = 0.6;
const CURVE_MAX_DB: f64 = 4.0;

/// 盛り上がりの形があるか(点が 2 つ以上で、高低差が 0.5 以上)
fn has_curve(m: &SectionMarker) -> bool {
    let v = || m.curve.iter().map(|p| p[1]);
    m.curve.len() >= 2 && v().fold(f32::MIN, f32::max) - v().fold(f32::MAX, f32::min) >= 0.5
}

/// 区間の中の音 `idx` の強さを、存在の段階の倍率 `gain` と、区間の盛り上がりの形に合わせる。
/// 倍率を掛けるので音どうしの強弱の比は保つ。最も強い音が 127 を超えるなら、区間の全体を同じ割合で抑える
/// (強い音だけが頭打ちになってアクセントが消えないように)。変えたら `fit` に載せる。
///
/// 形は「その位置の値 − 区間の平均」を dB にするので、区間の平均の強さは変わらず、隣の区間の形・境目(join)には
/// 左右されない。境目をつなぐ形では終わりと次の頭の値がそろえてあり、端では形の端の値のまま止まる
fn fit_velocity(
    span: &Span,
    song_end: u64,
    clip_start: u64,
    notes: &mut [Note],
    idx: &[usize],
    gain: f64,
    fit: &mut SectionFit,
) {
    let curve = has_curve(span.marker);
    if idx.is_empty() || (gain == 1.0 && !curve) {
        return;
    }
    let mean = span.marker.energy_mean().unwrap_or(0.0) as f64;
    let len = (span.end.min(song_end).saturating_sub(span.start)).max(1) as f64;
    let mut scale: Vec<f64> = idx
        .iter()
        .map(|&i| {
            let db = if curve {
                let t = (clip_start + notes[i].pos.0 - span.start) as f64 / len;
                let e = span.marker.energy_at(t as f32).map_or(mean, |e| e as f64);
                ((e - mean) * CURVE_DB).clamp(-CURVE_MAX_DB, CURVE_MAX_DB)
            } else {
                0.0
            };
            gain * 10f64.powf(db / 20.0)
        })
        .collect();
    let loudest = idx
        .iter()
        .zip(&scale)
        .map(|(&i, s)| notes[i].vel as f64 * s)
        .fold(0.0, f64::max);
    if loudest > 127.0 {
        for s in &mut scale {
            *s *= 127.0 / loudest;
        }
    }
    let (mut before, mut after, mut changed) = (0.0, 0.0, false);
    for (&i, s) in idx.iter().zip(&scale) {
        let old = notes[i].vel;
        let new = (old as f64 * s).round().clamp(1.0, 127.0) as u8;
        notes[i].vel = new;
        before += old as f64;
        after += new as f64;
        changed |= new != old;
    }
    if changed {
        fit.velocity_scale = Some((after / before.max(1.0) * 100.0).round() / 100.0);
        fit.velocity_curve = curve;
    }
}

/// 曲の終わり(音の並び `notes` を置いた後の、小節の終わり)。最後の区間の長さに使う
fn song_end(project: &Project, clip_start: u64, notes: &[Note]) -> u64 {
    let end = notes
        .iter()
        .map(|n| clip_start + n.pos.0 + n.dur.0.max(1))
        .max()
        .unwrap_or(0)
        .max(project.end().0);
    crate::arrange::bar_grid(project, end.max(1))
        .iter()
        .map(|(s, l)| s + l)
        .find(|&e| e >= end)
        .unwrap_or(end)
}

/// 音 `notes` のうち、区間 `span` の中で始まるものの番号
fn inside(span: &Span, clip_start: u64, notes: &[Note]) -> Vec<usize> {
    (0..notes.len())
        .filter(|&i| (span.start..span.end).contains(&(clip_start + notes[i].pos.0)))
        .collect()
}

/// クリップの頭が `clip_start` の音 `notes`(位置はクリップの頭から)を、パートの計画に合わせる。
/// `register` が false なら音域は動かさない(ドラムなど)
pub fn fit_notes(
    project: &Project,
    plan: &Plan,
    pp: &PartPlan,
    clip_start: u64,
    notes: &mut Vec<Note>,
    register: bool,
) -> PlanFit {
    let end = song_end(project, clip_start, notes);
    let mut sections = Vec::new();
    for span in section_spans(project) {
        let mut fit = SectionFit::new(&span.marker.name);
        let part = span
            .marker
            .id
            .as_ref()
            .and_then(|id| pp.section(id.as_str()));
        if let Some(s) = part.filter(|s| s.presence == 0 || s.locked) {
            let before = notes.len();
            notes.retain(|n| !(span.start..span.end).contains(&(clip_start + n.pos.0)));
            fit.removed = before - notes.len();
            fit.reason = Some(if s.locked {
                "固定"
            } else {
                "鳴らさない"
            });
        } else {
            let idx = inside(&span, clip_start, notes);
            if let (true, Some([lo, hi])) = (register, part.and_then(|s| s.register)) {
                if lo <= hi {
                    fit_register(notes, &idx, lo, hi, &mut fit);
                }
            }
            let gain = part.map_or(1.0, |s| {
                PRESENCE_GAIN[(s.presence as usize).min(PRESENCE_GAIN.len() - 1)]
            });
            fit_velocity(&span, end, clip_start, notes, &idx, gain, &mut fit);
        }
        if fit.changed() {
            sections.push(fit);
        }
    }
    // 折り返しで同じ位置・同じ高さに重なった音は 1 つにする
    notes.sort_by_key(|n| (n.pos, n.pitch));
    notes.dedup_by(|x, y| x.pos == y.pos && x.pitch == y.pitch);
    PlanFit {
        plan_id: Some(plan.id.to_string()),
        plan: Some(plan.name.clone()),
        sections,
    }
}

/// パートの計画の無いトラックの音を、曲の区間の盛り上がりの形(curve)だけに合わせる。
/// 形のある区間に音が無ければ何もせず None
pub fn fit_curves(project: &Project, clip_start: u64, notes: &mut [Note]) -> Option<PlanFit> {
    let end = song_end(project, clip_start, notes);
    let mut sections = Vec::new();
    for span in section_spans(project) {
        let mut fit = SectionFit::new(&span.marker.name);
        let idx = inside(&span, clip_start, notes);
        fit_velocity(&span, end, clip_start, notes, &idx, 1.0, &mut fit);
        if fit.changed() {
            sections.push(fit);
        }
    }
    (!sections.is_empty()).then_some(PlanFit {
        plan_id: None,
        plan: None,
        sections,
    })
}

/// 音 `idx` を帯 [lo, hi] へ寄せる
fn fit_register(notes: &mut [Note], idx: &[usize], lo: u8, hi: u8, fit: &mut SectionFit) {
    // まとめて動かすオクターブ: 帯に入る音がいちばん多いもの(同じなら動かさない方へ)
    let count = |k: i32| {
        idx.iter()
            .filter(|&&i| {
                let p = notes[i].pitch as i32 + 12 * k;
                p >= lo as i32 && p <= hi as i32
            })
            .count()
    };
    let best = (-3..=3).max_by_key(|&k| (count(k), -k.abs())).unwrap_or(0);
    if best != 0 && count(best) > count(0) {
        for &i in idx {
            notes[i].pitch = (notes[i].pitch as i32 + 12 * best).clamp(0, 127) as u8;
        }
        fit.octave = best;
    }
    for &i in idx {
        let p = notes[i].pitch;
        if p < lo || p > hi {
            let q = fold_into(p, lo, hi);
            if q != p {
                notes[i].pitch = q;
                fit.folded += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::id::{NoteId, SectionId};
    use crate::model::SectionMarker;
    use crate::plan::PartSectionPlan;
    use crate::time::Tick;

    fn note(pos: u64, pitch: u8) -> Note {
        Note {
            id: NoteId::new(),
            pos: Tick(pos),
            dur: Tick(240),
            pitch,
            vel: 100,
            articulation: Default::default(),
            pitch_curve: vec![],
            glide_ms: None,
            vibrato: None,
            volume_curve: vec![],
            brightness_curve: vec![],
            condition: None,
            locked: false,
        }
    }

    fn song() -> (Project, Vec<String>) {
        let mut p = Project::new("t");
        let ids: Vec<SectionId> = (0..3).map(|_| SectionId::new()).collect();
        for (i, (id, name)) in ids.iter().zip(["A", "B", "C"]).enumerate() {
            p.sections.push(SectionMarker {
                id: Some(id.clone()),
                tick: Tick(3840 * 4 * i as u64),
                name: name.to_owned(),
                energy: None,
                tracks: vec![],
                note: None,
                curve: vec![],
                join: None,
            });
        }
        (p, ids.iter().map(|i| i.to_string()).collect())
    }

    fn plan(ids: &[String]) -> (Plan, PartPlan) {
        let pp = PartPlan {
            track: Some("trk_bass01".to_owned()),
            function: Some("bass".to_owned()),
            note: None,
            sections: vec![
                PartSectionPlan {
                    section: ids[0].clone(),
                    presence: 0,
                    ..Default::default()
                },
                PartSectionPlan {
                    section: ids[1].clone(),
                    presence: 3,
                    register: Some([28, 48]),
                    ..Default::default()
                },
                PartSectionPlan {
                    section: ids[2].clone(),
                    presence: 4,
                    register: Some([28, 40]),
                    locked: true,
                    ..Default::default()
                },
            ],
        };
        let p = Plan {
            id: crate::id::PlanId::new(),
            name: "Bass".to_owned(),
            kind: "part".to_owned(),
            rev: 1,
            derived_from: None,
            state: None,
            body: serde_json::to_value(&pp).unwrap(),
            patch: vec![],
            patch_base: Default::default(),
            group: None,
        };
        (p, pp)
    }

    #[test]
    fn silent_and_locked_sections_are_left_empty_and_notes_fit_the_band() {
        let (project, ids) = song();
        let (pl, pp) = plan(&ids);
        // 区間 A(鳴らさない)に 2 音、B に 1 オクターブ高すぎる旋律 3 音 + 1 つだけ飛び出す音、C(固定)に 1 音
        let mut notes = vec![
            note(0, 40),
            note(3840, 43),
            note(15360, 57),
            note(15360 + 960, 59),
            note(15360 + 1920, 55),
            note(15360 + 2880, 81),
            note(30720, 40),
        ];
        let fit = fit_notes(&project, &pl, &pp, 0, &mut notes, true);
        let pitches: Vec<(u64, u8)> = notes.iter().map(|n| (n.pos.0, n.pitch)).collect();
        // A と C の音は無くなり、B はまとめて 1 オクターブ下へ(形を保つ)、残りの 1 音は折り返し
        assert_eq!(
            pitches,
            vec![
                (15360, 45),
                (15360 + 960, 47),
                (15360 + 1920, 43),
                (15360 + 2880, 45)
            ]
        );
        let by: std::collections::BTreeMap<&str, &SectionFit> = fit
            .sections
            .iter()
            .map(|s| (s.section.as_str(), s))
            .collect();
        assert_eq!((by["A"].removed, by["A"].reason), (2, Some("鳴らさない")));
        assert_eq!((by["B"].octave, by["B"].folded), (-1, 1));
        assert_eq!((by["C"].removed, by["C"].reason), (1, Some("固定")));
        // 音域を動かさない(ドラム)ときは、区間で外すだけ
        let mut drums = vec![note(0, 36), note(15360, 36)];
        let fit = fit_notes(&project, &pl, &pp, 0, &mut drums, false);
        assert_eq!(drums.len(), 1);
        assert_eq!(fit.sections.len(), 1);
    }

    #[test]
    fn the_plan_register_covers_the_sections_in_range() {
        let (project, ids) = song();
        let (_, pp) = plan(&ids);
        // B だけ → B の帯。B と C → 両方をまとめた帯。A(鳴らさない)だけ → 無し
        assert_eq!(
            register_for_range(&project, &pp, 15360, 30720),
            Some((28, 48))
        );
        assert_eq!(
            register_for_range(&project, &pp, 15360, 46080),
            Some((28, 48))
        );
        assert_eq!(register_for_range(&project, &pp, 0, 15360), None);
    }

    #[test]
    fn only_adopted_part_plans_are_followed() {
        let (_, ids) = song();
        let (mut pl, _) = plan(&ids);
        let mut set = PlanSet::default();
        set.plans.insert(pl.id.clone(), pl.clone());
        assert!(part_plan_for(&set, "trk_bass01").is_some());
        assert!(part_plan_for(&set, "trk_other1").is_none());
        for st in ["estimated", "proposal"] {
            pl.state = Some(st.to_owned());
            set.plans.insert(pl.id.clone(), pl.clone());
            assert!(part_plan_for(&set, "trk_bass01").is_none());
        }
    }

    fn vels(notes: &[Note]) -> Vec<u8> {
        notes.iter().map(|n| n.vel).collect()
    }

    /// 区間 A・B・C の存在の段階だけの計画
    fn presence_plan(ids: &[String], presence: [u8; 3]) -> (Plan, PartPlan) {
        let (mut pl, mut pp) = plan(ids);
        pp.sections = ids
            .iter()
            .zip(presence)
            .map(|(id, p)| PartSectionPlan {
                section: id.clone(),
                presence: p,
                ..Default::default()
            })
            .collect();
        pl.body = serde_json::to_value(&pp).unwrap();
        (pl, pp)
    }

    #[test]
    fn presence_scales_velocity_and_keeps_the_accents() {
        let (project, ids) = song();
        let (pl, pp) = presence_plan(&ids, [1, 3, 5]);
        // どの区間も「強・弱・中」
        let bar = |b: u64| {
            [(0, 90), (960, 60), (1920, 75)].map(|(t, v)| {
                let mut n = note(b * 3840 + t, 60);
                n.vel = v;
                n
            })
        };
        let mut notes: Vec<Note> = [0, 4, 8].into_iter().flat_map(bar).collect();
        let fit = fit_notes(&project, &pl, &pp, 0, &mut notes, true);
        // 気配は半分、支えはそのまま、主役は 1.25 倍。区間の中の比は同じ
        assert_eq!(
            vels(&notes),
            vec![45, 30, 38, 90, 60, 75, 113, 75, 94],
            "{fit:?}"
        );
        let names: Vec<&str> = fit.sections.iter().map(|s| s.section.as_str()).collect();
        assert_eq!(names, ["A", "C"], "変えていない区間は載せない");
        assert_eq!(fit.sections[0].velocity_scale, Some(0.5));
        assert!(!fit.sections[0].velocity_curve);
        // 変えていない項目は応答に出さない
        let v = serde_json::to_value(&fit.sections[0]).unwrap();
        assert_eq!(v.as_object().unwrap().len(), 2, "{v}");
        // もともと強い音は、頭打ちでアクセントが消えないように区間の全体を抑える
        let mut loud = bar(8).to_vec();
        loud[0].vel = 120;
        loud[1].vel = 60;
        fit_notes(&project, &pl, &pp, 0, &mut loud, true);
        assert_eq!((loud[0].vel, loud[1].vel), (127, 64));
        // 段階が上がるほど強い
        assert!(PRESENCE_GAIN.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn a_section_curve_shapes_the_velocity_inside_the_section() {
        let (mut project, ids) = song();
        project.sections[1].curve = vec![[0.0, 2.0], [1.0, 9.0]];
        project.sections[2].curve = vec![[0.0, 8.0], [1.0, 3.0]];
        let (pl, pp) = presence_plan(&ids, [3, 3, 3]);
        let make = || -> Vec<Note> { (0..48).map(|i| note(i * 960, 60)).collect() };
        let mut notes = make();
        let fit = fit_notes(&project, &pl, &pp, 0, &mut notes, true);
        let v = vels(&notes);
        // 形の無い区間は変えない。上がる区間はだんだん強く、下がる区間はだんだん弱く
        assert!(v[..16].iter().all(|&x| x == 100), "{v:?}");
        assert!(v[16..32].windows(2).all(|w| w[0] <= w[1]), "{v:?}");
        assert!(v[32..].windows(2).all(|w| w[0] >= w[1]), "{v:?}");
        assert!(v[31] as i32 - v[16] as i32 >= 25, "{v:?}");
        // 1 音ごとの段差は小さい(なめらか)
        assert!(
            v[16..32].windows(2).all(|w| w[1] - w[0] <= 5),
            "{:?}",
            &v[16..32]
        );
        // 区間の平均の強さはほぼ変わらない
        let mean = |r: &[u8]| r.iter().map(|&x| x as f64).sum::<f64>() / r.len() as f64;
        assert!((mean(&v[16..32]) - 100.0).abs() < 4.0, "{v:?}");
        assert!(fit.sections.iter().all(|s| s.velocity_curve));
        // パートの計画が無くても、形だけは効く(同じ結果)
        let mut alone = make();
        let f = fit_curves(&project, 0, &mut alone).unwrap();
        assert_eq!(vels(&alone), v);
        assert!(f.plan_id.is_none());
        // クリップの途中から始まっても、曲の上の位置で決まる
        let mut late: Vec<Note> = (0..8).map(|i| note(i * 960, 60)).collect();
        fit_curves(&project, 24 * 960, &mut late);
        assert_eq!(vels(&late), v[24..32]);
        // 平らな形・点が 1 つの形・形なしでは何もしない
        for c in [vec![], vec![[0.0, 5.0]], vec![[0.0, 5.0], [1.0, 5.2]]] {
            project.sections[1].curve = c;
            let mut n: Vec<Note> = (16..32).map(|i| note(i * 960, 60)).collect();
            assert!(fit_curves(&project, 0, &mut n).is_none());
            assert!(vels(&n).iter().all(|&x| x == 100));
        }
    }

    #[test]
    fn velocities_stay_in_range_for_extreme_plans() {
        let (mut project, ids) = song();
        for s in &mut project.sections {
            s.curve = vec![[0.0, 0.0], [0.5, 10.0], [1.0, 0.0]];
        }
        for presence in 1..=5 {
            let (pl, pp) = presence_plan(&ids, [presence; 3]);
            let mut notes: Vec<Note> = (0..96)
                .map(|i| {
                    let mut n = note(i * 480, 60);
                    n.vel = [1, 127, 40][i as usize % 3];
                    n
                })
                .collect();
            fit_notes(&project, &pl, &pp, 0, &mut notes, true);
            assert!(notes.iter().all(|n| (1..=127).contains(&n.vel)));
        }
    }

    #[test]
    fn drum_intensity_comes_from_the_energy_and_presence() {
        let (mut project, ids) = song();
        assert_eq!(intensity_for_range(&project, None, 0, 15360), None);
        for (s, e) in project.sections.iter_mut().zip([2.0, 5.0, 10.0]) {
            s.energy = Some(e);
        }
        let at = |pp: Option<&PartPlan>, i: u64| {
            intensity_for_range(&project, pp, i * 15360, (i + 1) * 15360).unwrap()
        };
        // 5 で計画の無いときの既定(0.6)と同じ
        assert_eq!([at(None, 0), at(None, 1), at(None, 2)], [0.42, 0.6, 0.9]);
        // 2 つの区間にまたがれば平均
        assert_eq!(
            intensity_for_range(&project, None, 15360, 46080),
            Some(0.75)
        );
        let (_, pp) = presence_plan(&ids, [0, 1, 5]);
        assert!(at(Some(&pp), 1) < 0.6);
        assert_eq!(at(Some(&pp), 2), 0.95);
        // 鳴らさない区間だけなら決めない
        assert_eq!(intensity_for_range(&project, Some(&pp), 0, 15360), None);
    }

    #[test]
    fn following_the_plan_reduces_the_deviations() {
        use crate::id::{ClipId, TrackId};
        use crate::model::{Clip, Track, TrackKind};
        let (mut project, ids) = song();
        project.sections[1].curve = vec![[0.0, 3.0], [1.0, 8.0]];
        // 気配 → 背景 → 主役
        let tid = TrackId::parse("trk_bass01").unwrap();
        let (pl, mut pp) = presence_plan(&ids, [1, 2, 5]);
        pp.track = Some(tid.to_string());
        let mut plans = PlanSet::default();
        plans.plans.insert(pl.id.clone(), pl.clone());
        let song_with = |notes: Vec<Note>| {
            let mut p = project.clone();
            let mut t = Track::new(tid.clone(), "Pad", TrackKind::Midi);
            t.volume_db = -12.0;
            let mut c = Clip::new_midi(ClipId::new(), "c", Tick(0), Tick(3840 * 12));
            *c.notes_mut().unwrap() = notes;
            t.clips.push(c);
            p.tracks.push(t);
            p
        };
        let raw: Vec<Note> = (0..48)
            .map(|i| {
                let mut n = note(i * 960, 60);
                n.vel = 88;
                n
            })
            .collect();
        let mut fitted = raw.clone();
        fit_notes(&project, &pl, &pp, 0, &mut fitted, true);
        let view = |notes| crate::designcheck::design_view(&song_with(notes), &plans);
        let (before, after) = (view(raw), view(fitted));
        let gap = |v: &crate::designcheck::DesignView| -> i32 {
            v.parts[0]
                .cells
                .iter()
                .map(|c| (c.planned.unwrap() as i32 - c.measured as i32).abs())
                .sum()
        };
        let count = |v: &crate::designcheck::DesignView| {
            v.deviations.iter().filter(|d| d.track.is_some()).count()
        };
        assert!(
            gap(&after) < gap(&before),
            "{} → {}",
            gap(&before),
            gap(&after)
        );
        assert!(
            count(&after) < count(&before),
            "{:?} → {:?}",
            before.deviations,
            after.deviations
        );
    }
}
