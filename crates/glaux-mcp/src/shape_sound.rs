//! 聞こえ方の変化で音を動かす(MCP の shape_sound と、set_character の実測)。
//!
//! 測る・つまみを決めるのは [`glaux_engine::shaping`]。ここでは引数を読み、決まった動かし方を 1 つの Batch にし、
//! 結果を返り値の形にする。曲への適用はツールの側([`crate::server`])で行う。

use crate::character::{axis_of, FEELS};
use glaux_core::{Command, Macro, ParamPath, ParamValue, PluginSource, Project, Track, TrackKind};
use glaux_engine::perceptual::{Axis, PerceptualVector};
use glaux_engine::shaping::{self, AxisResult, CalibratedMacros, Goal, Move, Shaped};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::path::Path;

/// 引数の `deltas` を目標にする。0 は「変えない」なので落とす
pub fn goals(deltas: &BTreeMap<String, f64>) -> Result<Vec<Goal>, String> {
    let mut out: Vec<Goal> = Vec::new();
    for (key, d) in deltas {
        let axis = axis_of(key)?;
        if !(-1.0..=1.0).contains(d) {
            return Err(format!("{key} は -1〜1(got: {d})"));
        }
        if out.iter().any(|(a, _)| *a == axis) {
            return Err(format!("{key} が 2 回あります"));
        }
        if *d != 0.0 {
            out.push((axis, *d as f32));
        }
    }
    if out.is_empty() {
        return Err(format!(
            "deltas に動かす軸を渡してください(例 {{\"brightness\": 0.3}}。軸: {})",
            Axis::keys()
        ));
    }
    out.sort_unstable_by_key(|(a, _)| *a);
    Ok(out)
}

/// 音を測れるトラックか
pub fn check_track(track: &Track) -> Result<(), String> {
    if track.kind != TrackKind::Midi {
        return Err("音源のあるトラック(MIDI)だけで使えます".to_owned());
    }
    Ok(())
}

/// 測って、つまみの動かし方を決める(重いので、呼び出し側が別のスレッドで)。音声ファイルは `dir` から読む
pub fn plan(
    project: &Project,
    track: &Track,
    dir: &Path,
    goal: &[Goal],
    auto_fx: bool,
    pitch: Option<u8>,
) -> Result<Shaped, String> {
    let bank = glaux_engine::SampleBank::for_offline(project, dir);
    shaping::shape(project, track, &bank, goal, auto_fx, pitch)
}

/// つまみを作るための実測(set_character)
pub fn calibrate(
    project: &Project,
    track: &Track,
    dir: &Path,
    axes: &[Axis],
    taken: &[ParamPath],
) -> Result<CalibratedMacros, String> {
    let bank = glaux_engine::SampleBank::for_offline(project, dir);
    let taken = taken.iter().cloned().collect();
    shaping::calibrate_macros(project, track, &bank, axes, None, &taken)
}

/// [`calibrate_with_space`] の結果: (作れたつまみ, 動かせなかった軸, 足したリバーブ)
pub type Calibrated = (
    Vec<shaping::AxisMacro>,
    Vec<Axis>,
    Option<glaux_core::Effect>,
);

/// set_character のつまみ `keys` を実測で作る。空間を動かせるものが無ければ、リバーブを最後に足した形で測り直す
/// (足すかどうかは呼び出し側が、返したリバーブで決める)
pub fn calibrate_with_space(
    project: &Project,
    track: &Track,
    dir: &Path,
    keys: &[&str],
) -> Result<Calibrated, String> {
    let axes: Vec<Axis> = keys.iter().filter_map(|k| Axis::parse(k)).collect();
    let mut taken = crate::character::kept_targets(track, keys);
    let first = calibrate(project, track, dir, &axes, &taken)?;
    let (mut macros, mut missing) = (first.macros, first.missing);
    let mut reverb = None;
    if missing.contains(&Axis::Space) {
        let e = crate::character::space_reverb();
        let mut t = track.clone();
        t.effects.push(e.clone());
        let targets = macros.iter().flat_map(|m| &m.targets);
        taken.extend(targets.map(|t| t.target.clone()));
        let more = calibrate(project, &t, dir, &[Axis::Space], &taken)?;
        if !more.macros.is_empty() {
            missing.retain(|a| *a != Axis::Space);
            macros.extend(more.macros);
            reverb = Some(e);
        }
    }
    Ok((macros, missing, reverb))
}

/// トラックの音源かエフェクトに、外部のプラグインがあるか
pub fn has_plugin(track: &Track) -> bool {
    !glaux_engine::note_probe::plugin_owners(track).is_empty()
}

/// 決まった動かし方を、1 回で戻せる編集にする。何も動かさないなら None
pub fn command(track: &Track, shaped: &Shaped, label: &str) -> Option<Command> {
    let mut cmds = Vec::new();
    // 音源が未設定のトラックは既定の音源で鳴っている。つまみを書けるように、その音源をはっきり置く
    let device_moves = shaped
        .moves
        .iter()
        .any(|m| matches!(m.path, ParamPath::Device { .. }));
    if track.device.is_none() && device_moves {
        cmds.push(Command::SetDevice {
            track: track.id.clone(),
            device: Some(glaux_core::Device::builtin(glaux_dsp::DEFAULT_INSTRUMENT)),
        });
    }
    cmds.extend(shaped.moves.iter().map(|m| Command::SetParam {
        track: track.id.clone(),
        path: m.path.clone(),
        value: m.to.clone(),
    }));
    cmds.extend(shaped.added.iter().map(|(e, i)| Command::AddEffect {
        track: track.id.clone(),
        effect: e.clone(),
        index: Some(*i),
    }));
    if let Some(macros) = follow_macros(track, &shaped.moves) {
        cmds.push(Command::SetTrackProp {
            id: track.id.clone(),
            prop: glaux_core::TrackProp::Macros(macros),
        });
    }
    (!cmds.is_empty()).then(|| Command::batch(label.to_owned(), cmds))
}

/// 動かしたつまみを受け持つマクロを、今のマクロの値のまま新しい値になるように直す
/// (マクロの割り当ては元のつまみの値より優先されるので、直さないと動かしても音が変わらない)
fn follow_macros(track: &Track, moves: &[Move]) -> Option<Vec<Macro>> {
    let mut macros = track.macros.clone();
    for m in &mut macros {
        let x = m.value;
        for t in &mut m.targets {
            let Some(mv) = moves.iter().find(|mv| mv.path == t.target) else {
                continue;
            };
            let Some(v) = mv.to.as_f64() else { continue };
            let near = |t: &glaux_core::MacroTarget| {
                (t.map(x) - v).abs() <= 1e-3 * (mv.hi - mv.lo).min(v.abs().max(1e-3) * 10.0)
            };
            // まず曲げるだけで通す。だめなら幅を保って動かし(範囲の端で切れたら曲げ)、それでも通らなければその値で止める
            t.curve = shaping::curve_through(t.min, t.max, x, v);
            if near(t) {
                continue;
            }
            let width = t.max - t.min;
            t.min = (v - width * x).clamp(mv.lo, mv.hi);
            t.max = (v + width * (1.0 - x)).clamp(mv.lo, mv.hi);
            t.curve = shaping::curve_through(t.min, t.max, x, v);
            if !near(t) {
                (t.min, t.max, t.curve) = (v, v, 0.0);
            }
        }
    }
    (macros != track.macros).then_some(macros)
}

fn round(x: f32, digits: i32) -> f64 {
    let k = 10f64.powi(digits);
    (f64::from(x) * k).round() / k
}

/// 16 の軸の値(軸の並び)
fn vector_json(v: &PerceptualVector) -> Value {
    let axes: Map<String, Value> = Axis::ALL
        .iter()
        .map(|a| (a.key().to_owned(), json!(round(v.get(*a), 2))))
        .collect();
    Value::Object(axes)
}

fn value_json(v: &ParamValue) -> Value {
    serde_json::to_value(v).unwrap_or(Value::Null)
}

/// この割合に届かなかった軸は、返り値の `short` に出す
const REACHED: f32 = 0.75;

/// 返り値(編集の結果 `v` に書き足す)
pub fn describe(v: &mut Value, shaped: &Shaped, auto_fx: bool) {
    let asked = |a: Axis| shaped.results.iter().any(|r| r.axis == a);
    let results: Map<String, Value> = shaped
        .results
        .iter()
        .map(|r| {
            let one = json!({
                "goal": round(r.goal, 3),
                "got": round(r.got, 3),
                "percent": (r.ratio() * 100.0).round(),
            });
            (r.axis.key().to_owned(), one)
        })
        .collect();
    v["results"] = Value::Object(results);
    v["changed"] = shaped
        .moves
        .iter()
        .map(
            |m| json!({ "path": m.path, "name": m.label, "from": m.from, "to": value_json(&m.to) }),
        )
        .collect();
    if !shaped.added.is_empty() {
        v["added_fx"] = shaped
            .added
            .iter()
            .map(|(e, _)| {
                let name = match &e.source {
                    PluginSource::Builtin { name } => name.as_str(),
                    _ => "",
                };
                json!({ "id": e.id, "name": name, "params": e.params })
            })
            .collect();
    }
    v["before"] = vector_json(&shaped.before);
    v["after"] = vector_json(&shaped.after);
    // 頼まれていないのに大きく動いた軸
    let d = shaped.after.change_from(&shaped.before);
    let side: Map<String, Value> = Axis::ALL
        .iter()
        .filter(|a| !asked(**a) && d[a.index()].abs() >= 0.25)
        .map(|a| (a.key().to_owned(), json!(round(d[a.index()], 2))))
        .collect();
    if !side.is_empty() {
        v["side_effects"] = Value::Object(side);
    }
    let level = shaped.after.level_db - shaped.before.level_db;
    v["level_change_db"] = json!(round(level, 1));
    v["measured"] = json!({
        "pitch": shaped.pitch,
        "tried": shaped.tried,
        "live": shaped.live,
        "renders": shaped.renders,
    });
    let short: Vec<&AxisResult> = shaped
        .results
        .iter()
        .filter(|r| r.ratio() < REACHED)
        .collect();
    let mut notes: Vec<String> = Vec::new();
    if !short.is_empty() {
        let names: Vec<&str> = short.iter().map(|r| r.axis.info().name).collect();
        v["short"] = json!(short.iter().map(|r| r.axis.key()).collect::<Vec<_>>());
        notes.push(format!(
            "{}は目標に届いていない(つまみの限界か、動かせるつまみが無い){}",
            names.join("・"),
            if auto_fx {
                ""
            } else {
                "。auto_fx: true なら足りない分をエフェクトで補う"
            }
        ));
    }
    if level.abs() >= 2.0 {
        notes.push(format!(
            "音量が {level:+.1} dB 変わった。混ぜ具合を保つならトラックの音量で戻す"
        ));
    }
    if !notes.is_empty() {
        v["note"] = json!(notes.join("。"));
    }
}

/// 引数の `keys` を、作るつまみのキーにする(空なら `None`)。`"all"` で 16 個全部
pub fn wanted_keys(keys: &[String]) -> Result<Option<Vec<&'static str>>, String> {
    if keys.is_empty() {
        return Ok(None);
    }
    if keys.iter().any(|k| k.trim().eq_ignore_ascii_case("all")) {
        return Ok(Some(FEELS.iter().map(|f| f.0).collect()));
    }
    let mut out: Vec<&'static str> = Vec::new();
    for k in keys {
        let key = axis_of(k)?.key();
        if !out.contains(&key) {
            out.push(key);
        }
    }
    Ok(Some(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use glaux_core::{Device, MacroTarget, TrackId};

    fn moved(path: ParamPath, to: f64, lo: f64, hi: f64) -> Move {
        Move {
            path,
            label: String::new(),
            from: 0.0,
            to: ParamValue::Float(to),
            lo,
            hi,
        }
    }

    #[test]
    fn goals_are_checked_and_sorted() {
        let map = |x: &[(&str, f64)]| x.iter().map(|(k, v)| ((*k).to_owned(), *v)).collect();
        let g = goals(&map(&[("space", 0.2), ("brightness", -0.3), ("grit", 0.0)])).unwrap();
        assert_eq!(g, [(Axis::Brightness, -0.3), (Axis::Space, 0.2)]);
        assert_eq!(
            goals(&map(&[("明るさ", 0.1)])).unwrap()[0].0,
            Axis::Brightness
        );
        for bad in [
            &[("brightness", 1.5)][..],
            &[("shiny", 0.1)],
            &[("grit", 0.0)],
            &[],
        ] {
            assert!(goals(&map(bad)).is_err(), "{bad:?}");
        }
    }

    /// つまみを動かしたら、それを受け持つマクロも、今のマクロの値で新しい値になる
    #[test]
    fn macros_follow_the_moved_params() {
        let mut t = Track::new(TrackId::new(), "x", TrackKind::Midi);
        t.device = Some(Device::builtin("subtractive"));
        let path = ParamPath::device("cutoff");
        for x in [0.0, 0.2, 0.5, 1.0] {
            t.macros = vec![Macro {
                name: "明るさ".into(),
                value: x,
                targets: vec![MacroTarget {
                    target: path.clone(),
                    min: 500.0,
                    max: 4000.0,
                    curve: 0.4,
                }],
            }];
            for v in [40.0, 700.0, 3900.0, 9000.0, 12_000.0] {
                let ms = follow_macros(&t, &[moved(path.clone(), v, 40.0, 12_000.0)]).unwrap();
                let got = ms[0].targets[0].map(x);
                assert!((got - v).abs() <= v * 0.02, "値 {x}: {v} のはずが {got}");
                glaux_core::check_macros(&ms).unwrap();
            }
        }
        let other = moved(ParamPath::device("drive"), 0.5, 0.0, 1.0);
        assert!(follow_macros(&t, &[other]).is_none());
    }

    #[test]
    fn keys_can_be_all_or_names() {
        assert_eq!(wanted_keys(&[]).unwrap(), None);
        assert_eq!(wanted_keys(&["all".into()]).unwrap().unwrap().len(), 16);
        let two = wanted_keys(&["air".into(), "空気感".into(), "punch".into()]);
        assert_eq!(two.unwrap().unwrap(), ["air", "punch"]);
        assert!(wanted_keys(&["shiny".into()]).is_err());
    }
}
