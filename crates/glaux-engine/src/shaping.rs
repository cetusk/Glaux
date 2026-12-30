//! 聞こえ方の目標から、つまみの動かし方を実測で決める(MCP の shape_sound・set_character の中身)。
//!
//! 「明るさ +0.3」を、つまみの数字ではなく鳴らした音の変化([`crate::perceptual`])でかなえる。流れ:
//! 1. 今の音を 1 音鳴らして測る
//! 2. 候補のつまみ(内蔵は [`crate::perceptual_knobs`] の表、プラグインは名前から
//!    [`crate::plugin_knobs::perceptual_candidates`])を 1 つずつ上下に動かして測り、効き方の曲線を作る。
//!    音が変わらないもの(切ってあるフィルタなど)はここで外れる
//! 3. 目標に近く、ほかの軸を乱さない組み合わせを曲線から解く。曲線の粗い所は測り足す
//! 4. まとめて動かした音を測り、目標から外れていれば 1 回だけ直す
//!
//! 測った値はメモリとディスクに覚える([`Memo`])ので、同じ音への 2 回目からの指示は鳴らし直さない。
//!
//! 効き方の曲線はプラグインごとに違うが、そろえるのは音の変化なので、同じ指示はどの音源でも同じだけ聞こえ方を変える。

use crate::data::SampleBank;
use crate::note_probe::{
    bare_track, default_pitch, plugin_owners, plugin_path, Change, NoteProbe, ProbeNote,
};
use crate::perceptual::{measure_against, Axis, PerceptualVector, N_AXES};
use crate::perceptual_knobs::{effect_rows, instrument_rows, Rows};
use crate::plugins::PluginOwner;
use glaux_core::{
    Command, Effect, FxId, MacroTarget, ParamMap, ParamPath, ParamRange, ParamSpec, ParamValue,
    PluginSource, Project, Track,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// 1 つの軸の目標: 今の音からの変化(1.0 = はっきり大きく)
pub type Goal = (Axis, f32);

/// 軸ごとの変化と、最後に音量の変化(12 dB で 1)
type Delta = [f64; N_AXES + 1];

/// 試しに動かす幅(つまみの位置 0〜1)
const PROBE_STEP: f64 = 0.2;
/// プラグイン 1 つで試すつまみの数の上限(軸が 8 つまで / それより多いとき)
const PLUGIN_KNOBS: [usize; 2] = [28, 44];
/// これより小さい変化しか起こさないつまみは、効いていないものとして外す
const DEAD: f64 = 0.02;
/// 揺れの何倍を超えたら、つまみの効きとみなすか
const NOISE_MARGIN: f64 = 1.3;
/// 目標からのずれがこの割合までなら直さない
const CLOSE_ENOUGH: f64 = 0.07;
/// つまみを作るとき(set_character)に、0 と 100 で起こす変化
pub const MACRO_REACH: f32 = 0.6;

/// 範囲の外の値がそのまま使われる内蔵のつまみ(eq と compressor。ほかは端の値として読まれる)。
/// 抜けがあれば、範囲の外の値を鳴らすテストが落ちる
const NOT_CLAMPED: [&str; 4] = ["hp_freq", "lp_freq", "attack_ms", "release_ms"];

/// つまみの値と位置(0〜1)の対応
#[derive(Clone, Copy, Debug, PartialEq)]
enum Scale {
    Linear,
    /// 比で(周波数・時間)
    Log,
    /// 0 を含む時間など(0 の近くを細かく)
    Cube,
}

/// つまみ 1 つ
#[derive(Clone, Debug)]
struct Member {
    path: ParamPath,
    lo: f64,
    hi: f64,
    scale: Scale,
    /// 段の数(0 = 連続)
    steps: u32,
    /// 整数で書くつまみか
    int: bool,
    /// 範囲の外の値を置いても、端の値として読まれるか(プラグインには、ホストが端の値に直して送る)
    outside_is_clamped: bool,
    cur: f64,
}

impl Member {
    fn position(&self, v: f64) -> f64 {
        let x = ((v - self.lo) / (self.hi - self.lo)).clamp(0.0, 1.0);
        match self.scale {
            Scale::Linear => x,
            Scale::Log => (v.max(self.lo) / self.lo).ln() / (self.hi / self.lo).ln(),
            Scale::Cube => x.cbrt(),
        }
        .clamp(0.0, 1.0)
    }

    /// 位置 `u` の値。段のあるつまみは段に合わせ、連続のつまみは有効数字 5 桁に丸める
    /// (測った値と、曲に書く値を同じにするため)
    fn value(&self, u: f64) -> f64 {
        let u = u.clamp(0.0, 1.0);
        let v = match self.scale {
            Scale::Linear => self.lo + (self.hi - self.lo) * u,
            Scale::Log => self.lo * (self.hi / self.lo).powf(u),
            Scale::Cube => self.lo + (self.hi - self.lo) * u * u * u,
        };
        let v = if self.steps > 0 {
            let n = f64::from(self.steps);
            self.lo + (self.hi - self.lo) * ((v - self.lo) / (self.hi - self.lo) * n).round() / n
        } else if v == 0.0 {
            0.0
        } else {
            let unit = 10f64.powi(4 - v.abs().log10().floor() as i32);
            (v * unit).round() / unit
        };
        v.clamp(self.lo, self.hi)
    }

    fn param_value(&self, v: f64) -> ParamValue {
        if self.int {
            ParamValue::Int(v.round() as i64)
        } else {
            ParamValue::Float(v)
        }
    }

    /// 内蔵のつまみから(数のつまみでなければ None)
    fn builtin(path: ParamPath, spec: &ParamSpec, params: &ParamMap) -> Option<Member> {
        let (lo, hi, default, log, int) = match spec.range {
            ParamRange::Float {
                min,
                max,
                default,
                skew,
            } => {
                // 目盛りの指定が無くても、桁の違う範囲(カットオフなど)は比で動かす
                let wide = min > 0.0 && max / min >= 50.0 && max > 100.0;
                (min, max, default, skew.is_some() || wide, false)
            }
            ParamRange::Int { min, max, default } => {
                (min as f64, max as f64, default as f64, false, true)
            }
            _ => return None,
        };
        let cur = params.get(spec.name).and_then(ParamValue::as_f64);
        Some(Member {
            path,
            lo,
            hi,
            scale: match (log, lo > 0.0) {
                (true, true) => Scale::Log,
                (true, false) => Scale::Cube,
                _ => Scale::Linear,
            },
            steps: if int { (hi - lo) as u32 } else { 0 },
            int,
            outside_is_clamped: !NOT_CLAMPED.contains(&spec.name),
            cur: cur.unwrap_or(default).clamp(lo, hi),
        })
    }
}

/// 効き方の曲線を持った、動かす単位(ふつうはつまみ 1 つ。いくつかを一緒に動かすこともある)
#[derive(Clone, Debug)]
struct Knob {
    members: Vec<Member>,
    label: String,
    /// 今の位置
    start: f64,
    /// 測った点(位置の順。今の位置での変化 0 を含む)
    curve: Vec<(f64, Delta)>,
    /// 動かしてよい範囲(音が消える所は外す)
    from: f64,
    to: f64,
    /// このつまみを候補にした軸と、その軸の本命か(本命でないものは、ほかの性質も変えるので、本命で足りないときに使う)
    roles: Vec<(Axis, bool)>,
}

impl Knob {
    fn new(members: Vec<Member>, label: String, roles: Vec<(Axis, bool)>) -> Option<Knob> {
        let start = members.first().map(|m| m.position(m.cur))?;
        Some(Knob {
            members,
            label,
            start,
            curve: vec![(start, [0.0; N_AXES + 1])],
            from: 0.0,
            to: 1.0,
            roles,
        })
    }

    fn moved(&self, u: f64) -> bool {
        (u - self.start).abs() > 1e-9
            && self
                .members
                .iter()
                .any(|m| self.member_value(m, u) != m.cur)
    }

    fn member_value(&self, m: &Member, u: f64) -> f64 {
        if (u - self.start).abs() <= 1e-9 {
            return m.cur;
        }
        m.value(m.position(m.cur) + u - self.start)
    }

    fn changes(&self, u: f64) -> impl Iterator<Item = Change> + '_ {
        let moved = self.moved(u);
        self.members
            .iter()
            .filter(move |_| moved)
            .map(move |m| (m.path.clone(), self.member_value(m, u)))
    }

    /// 最初に測る位置: 上下に 1 つずつ。端に近くて片側しか無ければ、その側に 2 つ
    fn first_probes(&self) -> Vec<f64> {
        // 段のあるつまみは、少なくとも 1 段は動かす
        let step = self
            .members
            .iter()
            .filter(|m| m.steps > 0)
            .map(|m| 1.0 / f64::from(m.steps))
            .fold(PROBE_STEP, f64::max);
        let s = self.start;
        let up = (s < 0.97).then(|| (s + step).min(1.0));
        let down = (s > 0.03).then(|| (s - step).max(0.0));
        let mut out: Vec<f64> = up.into_iter().chain(down).collect();
        if let [only] = out[..] {
            let far = (s + (only - s) * 2.2).clamp(0.0, 1.0);
            if (far - only).abs() > 0.05 {
                out.push(far);
            }
        }
        out.retain(|u| self.moved(*u));
        out
    }

    fn add_sample(&mut self, u: f64, d: Option<Delta>) {
        match d {
            Some(d) => match self.curve.iter_mut().find(|(x, _)| (x - u).abs() < 1e-9) {
                Some(p) => p.1 = d,
                None => {
                    self.curve.push((u, d));
                    self.curve.sort_by(|a, b| a.0.total_cmp(&b.0));
                }
            },
            // 音が消えた: その手前(今の位置との真ん中)までにする
            None if u > self.start => self.to = self.to.min((u + self.start) * 0.5),
            None => self.from = self.from.max((u + self.start) * 0.5),
        }
    }

    /// 位置 `u` での変化の見込み。測った点の間は直線で、外は端の傾きを少し寝かせて延ばす
    fn predict(&self, u: f64) -> Delta {
        let c = &self.curve;
        let mix = |a: &(f64, Delta), b: &(f64, Delta), damp: f64, from: &(f64, Delta)| -> Delta {
            let w = b.0 - a.0;
            std::array::from_fn(|i| from.1[i] + (b.1[i] - a.1[i]) / w * (u - from.0) * damp)
        };
        if c.len() < 2 {
            return [0.0; N_AXES + 1];
        }
        let last = c.len() - 1;
        if u <= c[0].0 {
            return mix(&c[0], &c[1], 0.7, &c[0]);
        }
        if u >= c[last].0 {
            return mix(&c[last - 1], &c[last], 0.7, &c[last]);
        }
        let k = c.iter().position(|p| p.0 >= u).unwrap_or(last).max(1);
        mix(&c[k - 1], &c[k], 1.0, &c[k - 1])
    }

    fn largest_change(&self) -> f64 {
        let all = self.curve.iter().flat_map(|(_, d)| &d[..N_AXES]);
        all.fold(0.0, |m, x| m.max(x.abs()))
    }

    /// いちばん近い測った点が遠く、見込みが当てにならないか
    fn uncertain_at(&self, u: f64) -> bool {
        let near = self
            .curve
            .iter()
            .map(|(x, _)| (x - u).abs())
            .fold(f64::MAX, f64::min);
        near > 0.012f64.max(0.12 * (u - self.start).abs())
    }
}

/// 1 つのトラックの音を測りながら、つまみの位置を決める台
struct Shaper {
    probe: NoteProbe,
    /// つまみの道 → 覚えるときの名前(ID に寄らない)
    sites: BTreeMap<ParamPath, String>,
    memo: Memo,
    base: PerceptualVector,
    /// 同じ音を何回か鳴らしたときの揺れの幅(プラグインだけ。内蔵は 0)
    noise: Delta,
    knobs: Vec<Knob>,
    renders: usize,
    tried: usize,
}

/// 動かした結果
#[derive(Clone)]
struct Reached {
    /// つまみごとの位置
    at: Vec<f64>,
    vector: PerceptualVector,
    delta: Delta,
}

impl Reached {
    /// 目標に届いていない軸
    fn short_of(&self, goal: &[Goal]) -> Vec<Goal> {
        let short = |g: &&Goal| (self.delta[g.0.index()] as f32) / g.1 < WEAK;
        goal.iter().filter(short).copied().collect()
    }

    fn is_weak(&self, goal: &[Goal]) -> bool {
        !self.short_of(goal).is_empty()
    }
}

fn delta(after: &PerceptualVector, before: &PerceptualVector) -> Delta {
    let d = after.change_from(before);
    std::array::from_fn(|i| {
        f64::from(match d.get(i) {
            Some(v) => *v,
            None => (after.level_db - before.level_db) / 12.0,
        })
    })
}

/// 目標からの遠さ。頼まれた軸のずれと、頼まれていない軸の変化。変化は、目標に届くことより重くならないように、
/// 目標の大きさに合わせた重さ `side` で、小さいものは数えず、大きいものは頭打ちにする
/// (明るくすれば歪みや存在感もいくらか動くのは当たり前なので)
fn cost(d: &Delta, goal: &[Goal], side: f64) -> f64 {
    let size: f64 = goal.iter().map(|(_, g)| f64::from(*g).powi(2)).sum();
    let mut sum = 0.0;
    for (i, x) in d.iter().enumerate() {
        match goal.iter().find(|(a, _)| a.index() == i) {
            Some((_, g)) => sum += (x - f64::from(*g)).powi(2),
            None => sum += side * size * (x.abs() - 0.08).clamp(0.0, 1.0).powi(2),
        }
    }
    sum
}

/// つまみを選ぶときの、ほかの軸の変化の重さと、決めた後に目標へ寄せるときの重さ
const SIDE_CHOOSE: f64 = 0.1;
const SIDE_POLISH: f64 = 0.01;

impl Shaper {
    fn new(
        project: &Project,
        track: &Track,
        pitch: u8,
        bank: &SampleBank,
    ) -> Result<Shaper, String> {
        let note = ProbeNote::standard(pitch);
        let probe = NoteProbe::new(project, track, note, bank)?;
        let mut s = Shaper {
            memo: Memo::open(project, probe.track(), note),
            sites: BTreeMap::new(),
            probe,
            base: PerceptualVector::silent(),
            noise: [0.0; N_AXES + 1],
            knobs: vec![],
            renders: 0,
            tried: 0,
        };
        s.base = s.measure(&[vec![]])?[0];
        if s.base.is_silent() {
            return Err(format!(
                "この音({})では鳴らないので測れません。鳴る高さを pitch で指定するか、音源を確かめてください",
                glaux_core::chord::note_name(pitch)
            ));
        }
        if s.probe.has_plugins() {
            // 発振器の始まる位相などが毎回違うプラグインがある。揺れを小さく見積もると、効かないつまみを効くと誤る。
            // 比べる元の音は、何回か鳴らした平均にする
            let mut all = vec![s.base];
            for i in 0..6 {
                all.push(s.measure_fresh(&format!("again {i}"))?);
            }
            s.base = PerceptualVector::mean(&all);
            let d: Vec<Delta> = all.iter().map(|v| delta(v, &s.base)).collect();
            s.noise = std::array::from_fn(|i| {
                let one = |f: fn(f64, f64) -> f64| d.iter().map(|d| d[i]).fold(0.0, f);
                one(f64::max) - one(f64::min)
            });
        }
        Ok(s)
    }

    /// つまみを変えずにもう一度鳴らす(毎回少し違う音になるプラグインの揺れを知る)
    fn measure_fresh(&mut self, name: &str) -> Result<PerceptualVector, String> {
        if let Some(v) = self.memo.renders.get(name) {
            return Ok(*v);
        }
        let v = measure(&self.probe.render(&[])?, self.probe.note(), self.f0());
        self.renders += 1;
        self.memo.insert(name.to_owned(), v);
        Ok(v)
    }

    /// 倍音を数える基準の高さ(元の音を測った後なら、その高さ)
    fn f0(&self) -> Option<f32> {
        (self.base.f0_hz > 0.0).then_some(self.base.f0_hz)
    }

    fn site(&mut self, path: &ParamPath) -> String {
        if let Some(s) = self.sites.get(path) {
            return s.clone();
        }
        let s = match path {
            ParamPath::Effect { id, name } => {
                let effects = &self.probe.track().effects;
                let i = effects.iter().position(|e| &e.id == id).unwrap_or(999);
                format!("{i}/{name}")
            }
            other => other.to_string(),
        };
        self.sites.insert(path.clone(), s.clone());
        s
    }

    /// つまみの変更ごとに 1 音鳴らして測る(測ったことのあるものは覚えている値)
    fn measure(&mut self, jobs: &[Vec<Change>]) -> Result<Vec<PerceptualVector>, String> {
        let keys: Vec<String> = jobs
            .iter()
            .map(|changes| {
                let mut parts: Vec<String> = changes
                    .iter()
                    .map(|(p, v)| format!("{}={v}", self.site(p)))
                    .collect();
                parts.sort_unstable();
                parts.join(";")
            })
            .collect();
        let mut todo: Vec<usize> = Vec::new();
        for (i, k) in keys.iter().enumerate() {
            if !self.memo.renders.contains_key(k) && !todo.iter().any(|t| &keys[*t] == k) {
                todo.push(i);
            }
        }
        if !todo.is_empty() {
            let part: Vec<Vec<Change>> = todo.iter().map(|&i| jobs[i].clone()).collect();
            let note = self.probe.note();
            let f0 = self.f0();
            let got = self.probe.render_many(&part, |s| measure(s, note, f0))?;
            self.renders += got.len();
            for (i, v) in todo.into_iter().zip(got) {
                self.memo.insert(keys[i].clone(), v);
            }
        }
        Ok(keys
            .iter()
            .filter_map(|k| self.memo.renders.get(k).copied())
            .collect())
    }

    /// 軸 `axes` を動かせそうなつまみを試し、効いたものを候補に加える。`only` があればそのエフェクトのつまみだけ、
    /// `locked` のつまみは動かさない
    fn explore(
        &mut self,
        axes: &[Axis],
        only: Option<&[FxId]>,
        locked: &HashSet<ParamPath>,
    ) -> Result<(), String> {
        let mut fresh = self.candidates(axes, only);
        fresh.retain(|k| {
            let known = |p: &ParamPath| {
                let same = |m: &Member| &m.path == p;
                self.knobs.iter().any(|k| k.members.iter().any(same))
            };
            // 一緒に動かすものと 1 つずつの両方があるときは、組み合わせの並びが違えば別の候補
            let twice = k.members.len() == 1 && known(&k.members[0].path);
            !twice && !k.members.iter().any(|m| locked.contains(&m.path))
        });
        let jobs: Vec<(usize, f64)> = fresh
            .iter()
            .enumerate()
            .flat_map(|(i, k)| k.first_probes().into_iter().map(move |u| (i, u)))
            .collect();
        self.sample(&mut fresh, &jobs)?;
        self.tried += fresh.len();
        fresh.retain(|k| k.largest_change() >= DEAD);
        self.knobs.append(&mut fresh);
        Ok(())
    }

    /// 目標に届かなかった軸のために、つまみを端まで動かした音も測る(小さく動かしただけでは変わらず、
    /// 大きく動かすと変わるものがある)。新しく測ったものがあれば true
    fn explore_far(&mut self) -> Result<bool, String> {
        let mut knobs = std::mem::take(&mut self.knobs);
        let ends: Vec<(usize, f64)> = knobs
            .iter()
            .enumerate()
            .flat_map(|(i, k)| [(i, k.from), (i, k.to)])
            .filter(|&(i, u)| knobs[i].moved(u) && knobs[i].uncertain_at(u))
            .collect();
        let done = self.sample(&mut knobs, &ends);
        self.knobs = knobs;
        done.map(|()| !ends.is_empty())
    }

    /// `knobs` の (番号, 位置) を 1 つずつ測って曲線に足す
    fn sample(&mut self, knobs: &mut [Knob], at: &[(usize, f64)]) -> Result<(), String> {
        let jobs: Vec<Vec<Change>> = at
            .iter()
            .map(|&(i, u)| knobs[i].changes(u).collect())
            .collect();
        let got = self.measure(&jobs)?;
        for (&(i, u), v) in at.iter().zip(got) {
            // 同じ音を鳴らし直しても出る揺れは、つまみの効きに数えない
            let d = (!v.is_silent()).then(|| {
                let d = delta(&v, &self.base);
                std::array::from_fn(|i| {
                    if d[i].abs() > NOISE_MARGIN * self.noise[i] {
                        d[i]
                    } else {
                        0.0
                    }
                })
            });
            knobs[i].add_sample(u, d);
        }
        Ok(())
    }

    /// 候補のつまみ
    fn candidates(&self, axes: &[Axis], only: Option<&[FxId]>) -> Vec<Knob> {
        let track = self.probe.track();
        let mut out: Vec<Knob> = Vec::new();
        let mut builtin = |rows: &Rows,
                           specs: Option<&'static [ParamSpec]>,
                           params: &ParamMap,
                           title: &str,
                           path: &dyn Fn(&str) -> ParamPath| {
            for r in rows.candidates().filter(|r| axes.contains(&r.axis)) {
                let members: Option<Vec<Member>> = r
                    .param
                    .split('+')
                    .map(|name| {
                        let spec = specs?.iter().find(|s| s.name == name)?;
                        Member::builtin(path(name), spec, params)
                    })
                    .collect();
                let label = format!("{title}{}", r.param);
                let role = (r.axis, rows.table().any(|t| t == r));
                if let Some(k) = out.iter_mut().find(|k| k.label == label) {
                    k.roles.push(role);
                    continue;
                }
                out.extend(members.and_then(|m| Knob::new(m, label, vec![role])));
            }
        };
        if only.is_none() {
            if let Some(d) = &track.device {
                if let PluginSource::Builtin { name } = &d.source {
                    builtin(
                        instrument_rows(name),
                        glaux_dsp::instrument_params(name),
                        &d.params,
                        "",
                        &|n| ParamPath::device(n),
                    );
                }
            }
        }
        let live =
            |e: &&Effect| !e.bypass && !e.ui.parked && only.is_none_or(|ids| ids.contains(&e.id));
        for (i, e) in track.effects.iter().enumerate().filter(|(_, e)| live(e)) {
            if let PluginSource::Builtin { name } = &e.source {
                builtin(
                    effect_rows(name),
                    glaux_dsp::effect_params_spec(name),
                    &e.params,
                    // 同じエフェクトが 2 つあっても別の候補にする
                    &format!("{name}#{} ", i + 1),
                    &|n| ParamPath::effect(e.id.clone(), n),
                );
            }
        }
        let limit = PLUGIN_KNOBS[usize::from(axes.len() > 8)];
        for owner in plugin_owners(track).iter().filter(|_| only.is_none()) {
            let title = match owner {
                PluginOwner::Track(_) => "",
                PluginOwner::Effect(_) => "fx ",
            };
            let params = self.probe.plugin_params(owner);
            for (roles, p) in crate::plugin_knobs::perceptual_candidates(&params, axes, limit) {
                let m = Member {
                    path: plugin_path(owner, p.id),
                    lo: p.min,
                    hi: p.max,
                    scale: Scale::Linear,
                    steps: if p.stepped { p.step_count } else { 0 },
                    int: false,
                    outside_is_clamped: true,
                    cur: p.start,
                };
                out.extend(Knob::new(vec![m], format!("{title}{}", p.name), roles));
            }
        }
        out
    }

    /// 今のままの位置
    fn start(&self) -> Vec<f64> {
        self.knobs.iter().map(|k| k.start).collect()
    }

    /// 変化 `d0`(位置 `at` で測ったもの)から始めて、目標にいちばん近い位置を曲線から解く
    fn solve(&self, at: &[f64], d0: &Delta, goal: &[Goal], allowed: &[bool]) -> Vec<f64> {
        let mut us = at.to_vec();
        let mut now = *d0;
        // 動かす量と、本命でないつまみを使うことの重さ(目標の大きさに合わせる)
        let size: f64 = goal.iter().map(|(_, g)| f64::from(*g).powi(2)).sum();
        let effort = |k: usize, u: f64| {
            let kn = &self.knobs[k];
            let main = |(a, main): &(Axis, bool)| *main && goal.iter().any(|g| g.0 == *a);
            let second = if kn.moved(u) && !kn.roles.iter().any(main) {
                0.05
            } else {
                0.0
            };
            size * (0.03 * (u - kn.start).powi(2) + second)
        };
        let at_most = (goal.len() + 2).min(10);
        // k を u に動かしたときの変化
        let with = |now: &Delta, us: &[f64], k: usize, u: f64| -> Delta {
            let (a, b) = (self.knobs[k].predict(us[k]), self.knobs[k].predict(u));
            std::array::from_fn(|i| now[i] + b[i] - a[i])
        };
        // k のいちばん良い位置を探す(粗く → 細かく)
        let best = |now: &Delta, us: &[f64], k: usize, side: f64| -> (f64, f64) {
            let kn = &self.knobs[k];
            let score = |u: f64| cost(&with(now, us, k, u), goal, side) + effort(k, u);
            let mut found = (score(us[k]), us[k]);
            let (mut mid, mut span) = (0.5, 0.5);
            for _ in 0..3 {
                for i in 0..=40 {
                    let u = (mid + span * (f64::from(i) / 20.0 - 1.0)).clamp(kn.from, kn.to);
                    let s = score(u);
                    if s < found.0 - 1e-12 {
                        found = (s, u);
                    }
                }
                (mid, span) = (found.1, span / 12.0);
            }
            found
        };
        let total = |now: &Delta, us: &[f64], side: f64| -> f64 {
            let e: f64 = us.iter().enumerate().map(|(k, u)| effort(k, *u)).sum();
            cost(now, goal, side) + e
        };
        for round in 0..60 {
            let side = if round < 30 { SIDE_CHOOSE } else { SIDE_POLISH };
            let used = |k: usize| self.knobs[k].moved(us[k]);
            let count = (0..us.len()).filter(|&k| used(k)).count();
            let here = total(&now, &us, side);
            let mut pick: Option<(f64, usize, f64)> = None;
            for k in (0..us.len()).filter(|&k| allowed[k]) {
                let known = used(k);
                if !known && (count >= at_most || round >= 30) {
                    continue;
                }
                let (s, u) = best(&now, &us, k, side);
                // その位置だけの点数に、ほかのつまみの動かした量を足して比べる
                let s = s + (here - cost(&now, goal, side) - effort(k, us[k]));
                // 新しいつまみを増やすのは、はっきり良くなるときだけ
                let need = if known {
                    1e-7
                } else {
                    0.002 * size + 0.08 * here
                };
                if here - s > need && pick.is_none_or(|p| s < p.0) {
                    pick = Some((s, k, u));
                }
            }
            match pick {
                Some((_, k, u)) => {
                    now = with(&now, &us, k, u);
                    us[k] = u;
                }
                None if round < 30 => continue,
                None => break,
            }
        }

        us
    }

    /// つまみを位置 `at` に動かした音
    fn listen(&mut self, at: Vec<f64>) -> Result<Reached, String> {
        let changes: Vec<Change> = self.changes(&at);
        // 何も動かさなければ元の音のまま(鳴らし直すと、揺れの分だけ変わったように見えるプラグインがある)
        let vector = if changes.is_empty() {
            self.base
        } else {
            self.measure(&[changes])?[0]
        };
        Ok(Reached {
            delta: delta(&vector, &self.base),
            vector,
            at,
        })
    }

    fn changes(&self, at: &[f64]) -> Vec<Change> {
        // 一緒に動かす組と 1 つずつの両方に同じつまみがあれば、後のものが勝つ
        let mut out: BTreeMap<ParamPath, f64> = BTreeMap::new();
        for (k, u) in self.knobs.iter().zip(at) {
            out.extend(k.changes(*u));
        }
        out.into_iter().collect()
    }

    /// 目標へ動かす: 解く → 粗い所を測り足す → まとめて測る → 外れていれば 1 回だけ直す
    fn reach(&mut self, goal: &[Goal], allowed: &[bool]) -> Result<Reached, String> {
        let start = self.start();
        let zero = [0.0; N_AXES + 1];
        let mut at = self.solve(&start, &zero, goal, allowed);
        for _ in 0..4 {
            let unsure: Vec<(usize, f64)> = (0..at.len())
                .filter(|&k| self.knobs[k].moved(at[k]) && self.knobs[k].uncertain_at(at[k]))
                .map(|k| (k, at[k]))
                .collect();
            if unsure.is_empty() {
                break;
            }
            let mut knobs = std::mem::take(&mut self.knobs);
            let done = self.sample(&mut knobs, &unsure);
            self.knobs = knobs;
            done?;
            at = self.solve(&start, &zero, goal, allowed);
        }
        let first = self.listen(at)?;
        if self.is_close(&first, goal) {
            return Ok(first);
        }
        let score = |r: &Reached| {
            if r.vector.is_silent() {
                f64::MAX
            } else {
                cost(&r.delta, goal, SIDE_POLISH)
            }
        };
        // 直すのは 1 回だけ。動かさない方がましなら(見込みと逆に動いた・ほとんど変わらない)、動かさない
        let better = self.solve(&first.at, &first.delta, goal, allowed);
        let second = self.listen(better)?;
        let best = if score(&second) < score(&first) {
            second
        } else {
            first
        };
        if cost(&best.delta, goal, SIDE_CHOOSE) > 0.9 * cost(&zero, goal, SIDE_CHOOSE) {
            return self.listen(start);
        }
        Ok(best)
    }

    fn is_close(&self, r: &Reached, goal: &[Goal]) -> bool {
        !r.vector.is_silent()
            && goal.iter().all(|(a, g)| {
                let (i, g) = (a.index(), f64::from(*g));
                (r.delta[i] - g).abs() <= (CLOSE_ENOUGH * g.abs()).max(0.01 + self.noise[i])
            })
    }
}

/// 鳴らした音を測る。`f0` は元の音の高さ(元の音そのものを測るときは None)
fn measure(s: &crate::note_probe::Stereo, note: ProbeNote, f0: Option<f32>) -> PerceptualVector {
    measure_against(&s.l, &s.r, note.sample_rate as f32, note.hold as f32, f0)
}

// ---- 音を動かす(shape_sound) ----

/// 動かしたつまみ
#[derive(Clone, Debug)]
pub struct Move {
    pub path: ParamPath,
    /// 人が読む名前(プラグインのつまみの名前など)
    pub label: String,
    pub from: f64,
    pub to: ParamValue,
    /// つまみの範囲
    pub lo: f64,
    pub hi: f64,
}

/// 1 つの軸の結果
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AxisResult {
    pub axis: Axis,
    pub goal: f32,
    /// 実測の変化
    pub got: f32,
}

impl AxisResult {
    /// 目標のどれだけをかなえたか(1 = ぴったり、負 = 逆へ動いた)
    pub fn ratio(&self) -> f32 {
        if self.goal == 0.0 {
            1.0
        } else {
            self.got / self.goal
        }
    }
}

/// [`shape`] の結果
#[derive(Clone, Debug)]
pub struct Shaped {
    pub pitch: u8,
    pub before: PerceptualVector,
    pub after: PerceptualVector,
    pub results: Vec<AxisResult>,
    pub moves: Vec<Move>,
    /// 足すエフェクト(つまみの値は決めてある)と、入れる位置。この順に入れる
    pub added: Vec<(Effect, usize)>,
    /// 試したつまみの数と、そのうち効いた数・新しく鳴らした回数
    pub tried: usize,
    pub live: usize,
    pub renders: usize,
}

/// 動かしてはいけないつまみ: オートメーションが付いているか、時間で動くマクロの割り当て先(置いた値は使われない)
fn locked_params(track: &Track) -> HashSet<ParamPath> {
    let lanes = || track.automation.iter().filter(|l| !l.points.is_empty());
    let mut out: HashSet<ParamPath> = lanes().map(|l| l.target.clone()).collect();
    for l in lanes() {
        if let ParamPath::Macro { index } = l.target {
            let m = track.macros.get(usize::from(index).wrapping_sub(1));
            out.extend(
                m.into_iter()
                    .flat_map(|m| &m.targets)
                    .map(|t| t.target.clone()),
            );
        }
    }
    out
}

/// 目標の割合がこれに届かない軸は「動かせていない」とみなす
const WEAK: f32 = 0.6;
/// 足したエフェクトは、足りない軸のどれかを目標のこの割合だけ近づけなければ入れない
const HELPS: f32 = 0.35;

/// `track` の音を、今より `goal` だけ変えるつまみの動かし方を決める(曲は変えない)。`auto_fx` なら、
/// 今のつまみで動かせない軸のためにエフェクトを足す。プラグインを載せるので、1 つのスレッドで呼び切ること
pub fn shape(
    project: &Project,
    track: &Track,
    bank: &SampleBank,
    goal: &[Goal],
    auto_fx: bool,
    pitch: Option<u8>,
) -> Result<Shaped, String> {
    let _job = crate::budget::heavy();
    let pitch = pitch.unwrap_or_else(|| default_pitch(track));
    let axes: Vec<Axis> = goal.iter().map(|g| g.0).collect();
    let locked = locked_params(track);
    let mut shaper = Shaper::new(project, track, pitch, bank)?;
    let before = shaper.base;
    shaper.explore(&axes, None, &locked)?;
    let all = vec![true; shaper.knobs.len()];
    let mut best = shaper.reach(goal, &all)?;
    if best.is_weak(goal) && shaper.explore_far()? {
        best = shaper.reach(goal, &all)?;
    }
    let mut helpers: Vec<Effect> = Vec::new();
    let (mut renders, mut tried) = (0, 0);
    // 1 番目の手で足りなければ 2 番目の手まで
    for turn in 0..2 {
        let short = best.short_of(goal);
        if !auto_fx || short.is_empty() {
            break;
        }
        let fresh = helper_effects(&short, turn, &helpers);
        if fresh.is_empty() {
            continue;
        }
        let kept = helpers.len();
        let ids: Vec<FxId> = fresh.iter().map(|e| e.id.clone()).collect();
        helpers.extend(fresh);
        let with = with_effects(project, track, &helpers)?;
        let mut next = Shaper::new(project, &with, pitch, bank)?;
        // 足したものは効かない位置から始めるので、前に測った曲線はそのまま使える
        next.knobs = std::mem::take(&mut shaper.knobs);
        let weak_axes: Vec<Axis> = short.iter().map(|g| g.0).collect();
        next.explore(&weak_axes, Some(&ids), &locked)?;
        let all = vec![true; next.knobs.len()];
        let r = next.reach(goal, &all)?;
        let helped = short.iter().any(|(a, g)| {
            let gain = r.delta[a.index()] - best.delta[a.index()];
            gain as f32 / g >= HELPS
        });
        (renders, tried) = (renders + shaper.renders, tried + shaper.tried);
        if helped {
            shaper = next;
            best = r;
        } else {
            // 役に立たないものは入れない(覚えのために、測ったものは残す)
            next.memo.save();
            next.knobs.truncate(best.at.len());
            shaper.knobs = next.knobs;
            (shaper.renders, shaper.tried) = (next.renders, next.tried);
            helpers.truncate(kept);
        }
    }
    renders += shaper.renders;
    tried += shaper.tried;
    shaper.memo.save();

    // つまみの値にする。足したエフェクトのつまみは、エフェクトの中に書いておく
    let mut moves = Vec::new();
    let mut touched: HashSet<FxId> = HashSet::new();
    let values: BTreeMap<ParamPath, f64> = shaper.changes(&best.at).into_iter().collect();
    for k in &shaper.knobs {
        for m in &k.members {
            let Some(&v) = values.get(&m.path) else {
                continue;
            };
            if v == m.cur || moves.iter().any(|x: &Move| x.path == m.path) {
                continue;
            }
            if let ParamPath::Effect { id, name } = &m.path {
                if let Some(e) = helpers.iter_mut().find(|e| &e.id == id) {
                    e.params.insert(name.clone(), m.param_value(v));
                    touched.insert(id.clone());
                    continue;
                }
            }
            let single = k.members.len() == 1;
            moves.push(Move {
                path: m.path.clone(),
                label: match &m.path {
                    ParamPath::Device { name } if !single => name.clone(),
                    _ => k.label.clone(),
                },
                from: m.cur,
                to: m.param_value(v),
                lo: m.lo,
                hi: m.hi,
            });
        }
    }
    helpers.retain(|e| touched.contains(&e.id));
    let placed = with_effects(project, track, &helpers)?;
    let added = placed
        .effects
        .iter()
        .enumerate()
        .filter(|(_, e)| helpers.iter().any(|h| h.id == e.id))
        .map(|(i, e)| (e.clone(), i))
        .collect();
    Ok(Shaped {
        pitch,
        before,
        after: best.vector,
        results: goal
            .iter()
            .map(|&(axis, goal)| AxisResult {
                axis,
                goal,
                got: best.delta[axis.index()] as f32,
            })
            .collect(),
        moves,
        added,
        tried,
        live: shaper.knobs.len(),
        renders,
    })
}

/// `effects` を足したトラック(曲に入れるのと同じ手順で)。残響などの空間のエフェクトより前に入れる
fn with_effects(project: &Project, track: &Track, effects: &[Effect]) -> Result<Track, String> {
    let mut p = Project::new("");
    p.ppq = project.ppq;
    p.assets = project.assets.clone();
    p.tracks = vec![track.clone()];
    let spatial = |e: &Effect| {
        matches!(&e.source, PluginSource::Builtin { name }
            if matches!(name.as_str(), "reverb" | "convolution" | "delay" | "grain_delay"))
    };
    for e in effects {
        let now = &p.tracks[0].effects;
        let index = if spatial(e) {
            now.len()
        } else {
            now.iter().position(spatial).unwrap_or(now.len())
        };
        p.apply(&Command::AddEffect {
            track: track.id.clone(),
            effect: e.clone(),
            index: Some(index),
        })
        .map_err(|e| e.to_string())?;
    }
    Ok(Track::clone(&p.tracks[0]))
}

/// 足すエフェクトの、効かない状態のつまみ
type Neutral = (&'static str, &'static [(&'static str, f64)]);

/// 軸を動かすために足すエフェクト(1 番目・2 番目の手)。値は「入れても音が変わらない」状態
fn helpers_for(axis: Axis, up: bool) -> &'static [Neutral] {
    const EQ: Neutral = (
        "eq",
        &[("low_freq", 300.0), ("mid_freq", 2500.0), ("mid_q", 0.7)],
    );
    const DIST: Neutral = (
        "distortion",
        &[
            ("mix", 0.0),
            ("drive_db", 24.0),
            ("level_db", 0.0),
            ("tone", 9000.0),
        ],
    );
    const CRUSH: Neutral = (
        "bitcrush",
        &[("mix", 0.0), ("bits", 6.0), ("downsample", 4.0)],
    );
    const REVERB: Neutral = ("reverb", &[("mix", 0.0), ("size", 0.6)]);
    const TRANSIENT: Neutral = ("transient", &[]);
    const CHORUS: Neutral = ("chorus", &[("mix", 0.0), ("depth_ms", 3.0)]);
    const RING: Neutral = ("ring_mod", &[("mix", 0.0)]);
    const RESONATOR: Neutral = ("resonator", &[("mix", 0.0), ("inharmonic", 0.8)]);
    const SHIFT: Neutral = ("freq_shift", &[("mix", 0.0), ("shift_hz", 90.0)]);
    const HISS: Neutral = (
        "tape",
        &[
            ("wow", 0.0),
            ("flutter", 0.0),
            ("saturation", 0.0),
            ("hiss", 0.0),
            ("tone", 18_000.0),
        ],
    );
    const TREMOLO: Neutral = ("tremolo", &[("depth", 0.0)]);
    // 1.2 kHz の鋭い山
    const BELL: Neutral = ("eq8", &[("b5_freq", 1200.0), ("b5_q", 5.0)]);
    const SMOOTH: Neutral = ("resonance", &[("depth_db", 0.0)]);
    const COMP: Neutral = ("compressor", &[("threshold_db", 0.0), ("ratio", 4.0)]);
    match (axis, up) {
        (Axis::Brightness, _) => &[EQ],
        (Axis::Air, true) => &[EQ, DIST],
        (Axis::Body | Axis::Presence | Axis::Air, _) => &[EQ],
        (Axis::Grit, true) => &[DIST, CRUSH],
        (Axis::Grit, false) => &[EQ],
        (Axis::Resonance, true) => &[BELL, RESONATOR],
        (Axis::Resonance, false) => &[SMOOTH],
        (Axis::Metallic, true) => &[RING, SHIFT],
        (Axis::Noise, true) => &[HISS, CRUSH],
        (Axis::Attack | Axis::Decay, _) => &[TRANSIENT],
        (Axis::Punch, true) => &[TRANSIENT],
        (Axis::Punch, false) => &[TRANSIENT, COMP],
        (Axis::Release, true) => &[TRANSIENT, REVERB],
        (Axis::Release | Axis::Space, false) => &[TRANSIENT],
        (Axis::Detune, true) => &[CHORUS],
        (Axis::Motion, true) => &[TREMOLO, CHORUS],
        (Axis::Width, true) => &[("width", &[]), CHORUS],
        (Axis::Width, false) => &[("width", &[])],
        (Axis::Space, true) => &[REVERB],
        // 足して減らせるものではない
        (Axis::Metallic | Axis::Noise | Axis::Detune | Axis::Motion, false) => &[],
    }
}

/// 足りない軸 `short` のための、`turn` 番目の手のエフェクト(もう足したもの・重なるものは 1 つに)
fn helper_effects(short: &[Goal], turn: usize, have: &[Effect]) -> Vec<Effect> {
    let mut out: Vec<Effect> = Vec::new();
    for (axis, g) in short {
        let Some((name, params)) = helpers_for(*axis, *g > 0.0).get(turn) else {
            continue;
        };
        let same = |e: &Effect| matches!(&e.source, PluginSource::Builtin { name: n } if n == name);
        if have.iter().chain(&out).any(same) {
            continue;
        }
        let mut e = Effect::builtin(FxId::new(), *name);
        for (k, v) in *params {
            e.params.insert((*k).to_owned(), ParamValue::Float(*v));
        }
        if *name == "distortion" {
            // 音量はそろえて、質感だけを変える
            e.params.insert("auto_gain".into(), ParamValue::Bool(true));
        }
        e.ui.label = Some(axis.info().name.to_owned());
        out.push(e);
    }
    out
}

// ---- つまみを作る(set_character) ----

/// 実測でそろえた 1 つの軸のつまみ
#[derive(Clone, Debug)]
pub struct AxisMacro {
    pub axis: Axis,
    pub targets: Vec<MacroTarget>,
    /// 0 と 100 にしたときの、今の音からの変化(実測)
    pub low: f32,
    pub high: f32,
}

/// [`calibrate_macros`] の結果
#[derive(Clone, Debug)]
pub struct CalibratedMacros {
    pub pitch: u8,
    pub macros: Vec<AxisMacro>,
    /// 動かせるつまみが無かった軸
    pub missing: Vec<Axis>,
    pub tried: usize,
    pub renders: usize,
}

/// 値 `x`(0〜1)で `at` を通るマクロの曲線(`min` → `max`)。届く範囲に収めた曲線
pub fn curve_through(min: f64, max: f64, x: f64, at: f64) -> f64 {
    let r = if (max - min).abs() < 1e-12 {
        return 0.0;
    } else {
        ((at - min) / (max - min)).clamp(1e-6, 1.0 - 1e-6)
    };
    let x = x.clamp(1e-6, 1.0 - 1e-6);
    // 正の曲線は x^(1+3c)、負の曲線は 1-(1-x)^(1-3c)
    let c = if r <= x {
        (r.ln() / x.ln() - 1.0) / 3.0
    } else {
        (1.0 - (1.0 - r).ln() / (1.0 - x).ln()) / 3.0
    };
    (c.clamp(-1.0, 1.0) * 1e5).round() / 1e5
}

/// 軸ごとに、50 で今の音・0 と 100 で [`MACRO_REACH`] だけ変わるマクロの割り当てを、実測で作る。
/// 1 つのつまみは 1 つのマクロだけに割り当てる。`taken` はほかのマクロが使っているつまみ
pub fn calibrate_macros(
    project: &Project,
    track: &Track,
    bank: &SampleBank,
    axes: &[Axis],
    pitch: Option<u8>,
    taken: &HashSet<ParamPath>,
) -> Result<CalibratedMacros, String> {
    let _job = crate::budget::heavy();
    let pitch = pitch.unwrap_or_else(|| default_pitch(track));
    let mut locked = locked_params(track);
    locked.extend(taken.iter().cloned());
    let mut s = Shaper::new(project, track, pitch, bank)?;
    s.explore(axes, None, &locked)?;
    let mut free = vec![true; s.knobs.len()];
    let mut macros: Vec<AxisMacro> = Vec::new();
    // まず、ほかの軸の本命のつまみには手を出さずに作り、作れなかった軸は、残ったつまみで作る
    for spare_others in [true, false] {
        for &axis in axes {
            if macros.iter().any(|m| m.axis == axis) {
                continue;
            }
            // その軸のためのつまみだけを使う(歪みのつまみが残響を動かしたりしない)
            let usable = |k: &Knob| {
                let main = |a: Axis| k.roles.contains(&(a, true));
                k.roles.iter().any(|r| r.0 == axis)
                    && (!spare_others || main(axis) || !axes.iter().any(|a| main(*a)))
            };
            let mine: Vec<bool> = s
                .knobs
                .iter()
                .zip(&free)
                .map(|(k, f)| *f && usable(k))
                .collect();
            let Some(m) = s.axis_macro(axis, &mine)? else {
                continue;
            };
            // 使ったつまみと、それを含む組は、ほかの軸では使わない
            for (k, f) in s.knobs.iter().zip(&mut free) {
                let taken = |x: &Member| m.targets.iter().any(|t| t.target == x.path);
                *f &= !k.members.iter().any(taken);
            }
            macros.push(m);
        }
    }
    let place = |a: Axis| axes.iter().position(|x| *x == a);
    macros.sort_by_key(|m| place(m.axis));
    let made = |a: &&Axis| !macros.iter().any(|m| m.axis == **a);
    let missing = axes.iter().filter(made).copied().collect();
    s.memo.save();
    Ok(CalibratedMacros {
        pitch,
        macros,
        missing,
        tried: s.tried,
        renders: s.renders,
    })
}

/// 50 のときに、どの軸もこれより大きくは今の音からずれないこと
const HOME: f64 = 0.06;

impl AxisMacro {
    /// 0 と 100 が、ねらった変化からどれだけ外れているか
    fn miss(&self) -> f32 {
        (self.high - MACRO_REACH).abs() + (self.low + MACRO_REACH).abs()
    }
}

impl Shaper {
    /// 軸 `axis` のマクロを、`mine` のつまみから作る。動かせなければ None
    fn axis_macro(&mut self, axis: Axis, mine: &[bool]) -> Result<Option<AxisMacro>, String> {
        if !mine.contains(&true) {
            return Ok(None);
        }
        let (up_goal, down_goal) = ([(axis, MACRO_REACH)], [(axis, -MACRO_REACH)]);
        let up = self.reach(&up_goal, mine)?.at;
        let used = |s: &Shaper, at: &[f64]| -> Vec<bool> {
            let moved = |(k, u): (&Knob, &f64)| k.moved(*u);
            s.knobs.iter().zip(at).map(moved).collect()
        };
        let with_up = used(self, &up);
        let down = self.reach(&down_goal, mine)?.at;
        let with_down = used(self, &down);
        // 上げるときと下げるときで違うつまみを使うと、片側しか動かないつまみができて 50 の前後がそろわない。
        // 片側で使ったつまみだけ・両側で使ったつまみだけ・1 つだけ、も作って比べる
        let both: Vec<bool> = with_up
            .iter()
            .zip(&with_down)
            .map(|(a, b)| *a && *b)
            .collect();
        let mut sets = vec![with_up.clone(), with_down.clone(), both];
        let any = |k: usize| with_up[k] || with_down[k];
        for one in (0..mine.len()).filter(|&k| any(k)).take(3) {
            sets.push((0..mine.len()).map(|k| k == one).collect());
        }
        let mut seen: Vec<Vec<bool>> = Vec::new();
        let mut best = self.fit_macro(axis, &down, &up)?.map(|m| (m, down, up));
        for set in sets {
            if best.as_ref().is_some_and(|b| b.0.miss() < 0.15) {
                break;
            }
            if !set.contains(&true) || seen.contains(&set) {
                continue;
            }
            let up = self.reach(&up_goal, &set)?.at;
            let down = self.reach(&down_goal, &set)?.at;
            seen.push(set);
            let made = self.fit_macro(axis, &down, &up)?;
            if let Some(m) = made.filter(|m| best.as_ref().is_none_or(|b| m.miss() < b.0.miss())) {
                best = Some((m, down, up));
            }
        }
        let Some((m, down, up)) = best else {
            return Ok(None);
        };
        if m.miss() < 0.1 {
            return Ok(Some(m));
        }
        // 1 回だけ、行き過ぎ・足りない分だけ幅を直す
        let scaled = |at: &[f64], got: f32, want: f32| -> Vec<f64> {
            let r = if got / want > 0.1 {
                f64::from(want / got).clamp(0.4, 1.8)
            } else {
                1.0
            };
            let one = |(k, u): (&Knob, &f64)| (k.start + (u - k.start) * r).clamp(k.from, k.to);
            self.knobs.iter().zip(at).map(one).collect()
        };
        let (down, up) = (
            scaled(&down, m.low, -MACRO_REACH),
            scaled(&up, m.high, MACRO_REACH),
        );
        let again = self.fit_macro(axis, &down, &up)?;
        Ok(Some(again.filter(|a| a.miss() < m.miss()).unwrap_or(m)))
    }

    /// 0 で位置 `down`、50 で今の音、100 で位置 `up` になる割り当てを作り、本当にそう鳴るかを測って確かめる。
    /// 軸をほとんど動かせなければ None
    fn fit_macro(
        &mut self,
        axis: Axis,
        down: &[f64],
        up: &[f64],
    ) -> Result<Option<AxisMacro>, String> {
        // 今の値が範囲の端にあるつまみは片側にしか動けない。はじめは反対側を範囲の外へ延ばし(50 でぴったり今の値になる)、
        // それで鳴らしてだめなら曲げるだけにし、それでも 50 の音がずれるなら、端にあるつまみは使わない
        for edge in [Edge::Extend, Edge::Bend, Edge::Skip] {
            let mut targets: Vec<MacroTarget> = Vec::new();
            for (i, k) in self.knobs.iter().enumerate() {
                let (a, b) = (down[i], up[i]);
                if k.moved(a) || k.moved(b) {
                    let one = |m: &Member| macro_target(k, m, a, b, edge);
                    targets.extend(k.members.iter().filter_map(one));
                }
            }
            targets.truncate(16);
            if targets.is_empty() {
                continue;
            }
            let at = |x: f64| -> Vec<Change> {
                let one = |t: &MacroTarget| (t.target.clone(), t.map(x));
                targets.iter().map(one).collect()
            };
            let heard = self.measure(&[at(0.0), at(0.5), at(1.0)])?;
            let d: Vec<Delta> = heard.iter().map(|v| delta(v, &self.base)).collect();
            let mut home = d[1][..N_AXES].iter().zip(&self.noise);
            if home.any(|(x, n)| x.abs() > HOME + n) {
                continue;
            }
            let end = |i: usize| {
                if heard[i].is_silent() {
                    0.0
                } else {
                    d[i][axis.index()] as f32
                }
            };
            let (low, high) = (end(0), end(2));
            if high - low >= 0.12 {
                return Ok(Some(AxisMacro {
                    axis,
                    targets,
                    low,
                    high,
                }));
            }
        }
        Ok(None)
    }
}

/// 今の値が範囲の端にあるつまみの扱い
#[derive(Clone, Copy, Debug, PartialEq)]
enum Edge {
    Extend,
    Bend,
    Skip,
}

/// 0 で位置 `a`、50 で今の値、100 で位置 `b` になる割り当て
fn macro_target(k: &Knob, m: &Member, a: f64, b: f64, edge: Edge) -> Option<MacroTarget> {
    let (mut a, mut b) = (a - k.start, b - k.start);
    // 両端が同じ側なら、大きく動く方だけを使う
    if a * b > 0.0 {
        if a.abs() > b.abs() {
            b = 0.0;
        } else {
            a = 0.0;
        }
    }
    let home = m.position(m.cur);
    let value = |d: f64| {
        if d == 0.0 {
            m.cur
        } else {
            m.value(home + d)
        }
    };
    let target = |min: f64, max: f64| MacroTarget {
        target: m.path.clone(),
        min,
        max,
        curve: curve_through(min, max, 0.5, m.cur),
    };
    if (a == 0.0 || b == 0.0) && edge != Edge::Bend {
        let (min, max) = (value(a), value(b));
        // 範囲の外の値を端の値として読むつまみだけ
        let safe = m.outside_is_clamped && edge == Edge::Extend && min != max;
        return safe.then(|| {
            if a == 0.0 {
                target(2.0 * m.cur - max, max)
            } else {
                target(min, 2.0 * m.cur - min)
            }
        });
    }
    // 50 の値が今の値からずれない所まで、動く幅を縮める
    for _ in 0..12 {
        let (min, max) = (value(a), value(b));
        if min == max {
            return None;
        }
        let t = target(min, max);
        if (m.position(t.map(0.5)) - home).abs() <= 0.02 {
            return Some(t);
        }
        // 曲げきれないので、大きく動く側を縮める
        if a.abs() > b.abs() {
            a *= 0.75;
        } else {
            b *= 0.75;
        }
    }
    None
}

// ---- 測った値の覚え ----

/// 測り方・軸の計算を変えたら上げる(古い覚えを使わない)
const MEMO_VERSION: u32 = 1;
/// ディスクに残す覚えの数と、1 つに入れる音の数の上限
const MEMO_FILES: usize = 128;
const MEMO_RENDERS: usize = 4000;
/// メモリに残す覚えの数
const MEMO_IN_MEMORY: usize = 16;

/// 1 つの音(音源・エフェクト・鳴らし方が同じもの)で測った値。つまみの変更の並び → 値
#[derive(Clone, Default, Serialize, Deserialize)]
struct Memo {
    #[serde(default)]
    version: u32,
    #[serde(skip)]
    key: String,
    #[serde(skip)]
    changed: bool,
    renders: BTreeMap<String, PerceptualVector>,
}

fn memos() -> std::sync::MutexGuard<'static, VecDeque<Memo>> {
    static M: Mutex<VecDeque<Memo>> = Mutex::new(VecDeque::new());
    M.lock().unwrap_or_else(|e| e.into_inner())
}

/// 覚えを置くフォルダ。環境変数 `GLAUX_PERCEPTUAL_CACHE` で変えられる(`off` ならディスクに書かない)
fn memo_dir() -> Option<PathBuf> {
    match std::env::var("GLAUX_PERCEPTUAL_CACHE") {
        Ok(v) if v == "off" => None,
        Ok(v) if !v.trim().is_empty() => Some(PathBuf::from(v)),
        // 単体テストは利用者の設定フォルダに書かない
        _ if cfg!(test) => None,
        _ => crate::sf2::default_dir()
            .parent()
            .map(|glaux| glaux.join("cache").join("perceptual")),
    }
}

impl Memo {
    /// `track`([`bare_track`] を通したもの)の覚えを開く(無ければ空)
    fn open(project: &Project, track: &Track, note: ProbeNote) -> Memo {
        let key = memo_key(project, track, note);
        if let Some(m) = memos().iter().find(|m| m.key == key) {
            return m.clone();
        }
        let read = |dir: PathBuf| -> Option<Memo> {
            let text = std::fs::read(dir.join(format!("{key}.json"))).ok()?;
            let m: Memo = serde_json::from_slice(&text).ok()?;
            (m.version == MEMO_VERSION).then_some(m)
        };
        let mut m = memo_dir().and_then(read).unwrap_or_default();
        m.version = MEMO_VERSION;
        m.key = key;
        m
    }

    fn insert(&mut self, key: String, v: PerceptualVector) {
        self.renders.insert(key, v);
        self.changed = true;
    }

    /// メモリとディスクに残す(書けなくても続ける。次に測り直すだけ)
    fn save(&mut self) {
        if !std::mem::take(&mut self.changed) {
            return;
        }
        // 増えすぎたら覚え直す(測っている途中で捨てると、使っている値まで無くなるので、終わりに)
        if self.renders.len() > MEMO_RENDERS {
            self.renders.clear();
        }
        {
            let mut all = memos();
            all.retain(|m| m.key != self.key);
            all.push_front(self.clone());
            all.truncate(MEMO_IN_MEMORY);
        }
        if let Some(dir) = memo_dir() {
            if let Err(e) = self.write(&dir) {
                tracing::debug!("感覚の実測の覚えを書けません: {e}");
            }
        }
    }

    fn write(&self, dir: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        let path = dir.join(format!("{}.json", self.key));
        let tmp = dir.join(format!("{}.{}.tmp", self.key, std::process::id()));
        std::fs::write(&tmp, serde_json::to_vec(self)?)?;
        std::fs::rename(&tmp, &path)?;
        sweep(dir)
    }
}

/// 古い覚えから消して、数を上限に収める
fn sweep(dir: &Path) -> std::io::Result<()> {
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(dir)?
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    files.sort();
    let over = files.len().saturating_sub(MEMO_FILES);
    for (_, p) in &files[..over] {
        std::fs::remove_file(p)?;
    }
    Ok(())
}

/// 音が同じなら同じになる名前: 音源・エフェクト・変調・層の中身(ID・名前・置き場所は除く)、使う音声ファイル、
/// プラグインの版、鳴らし方
fn memo_key(project: &Project, track: &Track, note: ProbeNote) -> String {
    let mut text = format!("{MEMO_VERSION} {} {note:?}\n", env!("CARGO_PKG_VERSION"));
    let mut add = |v: serde_json::Result<String>| {
        text.push_str(&v.unwrap_or_default());
        text.push('\n');
    };
    add(serde_json::to_string(&track.device));
    for e in &track.effects {
        let silent = e.bypass || e.ui.parked;
        add(serde_json::to_string(&(&e.source, silent, &e.params)));
    }
    add(serde_json::to_string(&(
        &track.modulators,
        &track.layers,
        track.glide_ms,
        track.legato_ms,
        &track.fx_links,
        &project.time_sig_map,
    )));
    // エフェクトの ID は置き場所の番号に直す(同じ音の別のトラックでも同じ名前になるように)
    for (i, e) in track.effects.iter().enumerate() {
        text = text.replace(&e.id.to_string(), &format!("#{i}"));
    }
    let assets: Vec<String> = project
        .assets
        .iter()
        .filter(|(id, _)| text.contains(&id.to_string()))
        .map(|(id, a)| format!("{id} {} {}", a.path, a.frames))
        .collect();
    text.push_str(&assets.join("\n"));
    let sources = track
        .device
        .iter()
        .map(|d| &d.source)
        .chain(track.effects.iter().map(|e| &e.source));
    for s in sources {
        if let PluginSource::Clap { plugin_id, .. } = s {
            let version = crate::plugins::find(plugin_id).map(|p| p.version);
            text.push_str(&format!("\n{plugin_id} {version:?}"));
        }
    }
    // FNV-1a(64 bit)を種を変えて 2 回
    let hash = |seed: u64| {
        text.bytes().fold(seed, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
        })
    };
    format!(
        "{:016x}{:016x}",
        hash(0xcbf2_9ce4_8422_2325),
        hash(0x9e37_79b9_7f4a_7c15)
    )
}

/// トラックの今の音を 1 音鳴らして測る
pub fn measure_track(
    project: &Project,
    track: &Track,
    bank: &SampleBank,
    pitch: Option<u8>,
) -> Result<PerceptualVector, String> {
    let pitch = pitch.unwrap_or_else(|| default_pitch(track));
    let note = ProbeNote::standard(pitch);
    let mut probe = NoteProbe::new(project, &bare_track(track), note, bank)?;
    Ok(measure(&probe.render(&[])?, note, None))
}

#[cfg(test)]
#[path = "shaping_tests.rs"]
mod tests;
