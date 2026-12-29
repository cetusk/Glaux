//! Vital の状態(と `.vital` のプリセット)の中身。
//!
//! 全体が 1 つの JSON で、`settings` にすべてのつまみ(`filter_1_cutoff` など)と、つまみに出ないものが入っている:
//! - `modulations`: 配線の枠(64 個)の `source` / `destination`。量などは同じ番号の `modulation_<番号>_amount` など
//! - `lfos`: LFO 8 個の形(`points` は x, y の並び。**y は 0 が上**)と、区間ごとの曲がり `powers`
//! - `wavetables`: オシレーター 3 個のウェーブテーブル(波形は base64)
//!
//! 外へは「0 が下・1 が上」で見せ、ここで上下を入れ替える。

use super::generic::{brief, JsonEdit};
use super::{number, similar, snake, Args, Edited, StateAction};
use crate::presets::crawl;
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

const LFOS: usize = 8;
const OSCS: usize = 3;
/// 配線の枠の数
const SLOTS: usize = 64;
/// LFO の点の数の上限
const MAX_POINTS: usize = 100;
/// ウェーブテーブルのファイルの大きさの上限
const MAX_TABLE_BYTES: u64 = 64 * 1024 * 1024;

const FILTER_MODELS: [&str; 8] = [
    "Analog", "Dirty", "Ladder", "Digital", "Diode", "Formant", "Comb", "Phaser",
];
const EFFECTS: [&str; 9] = [
    "chorus",
    "compressor",
    "delay",
    "distortion",
    "eq",
    "filter_fx",
    "flanger",
    "phaser",
    "reverb",
];
/// LFO のテンポ同期の長さ(`lfo_<番号>_tempo` の値の順。4 分の 4 拍子の 1 小節が 1/1)
const RATES: [&str; 13] = [
    "freeze", "32/1", "16/1", "8/1", "4/1", "2/1", "1/1", "1/2", "1/4", "1/8", "1/16", "1/32",
    "1/64",
];
/// LFO の回り方(`lfo_<番号>_sync_type` の値の順)
const TRIGGERS: [&str; 6] = [
    "trigger",
    "sync",
    "envelope",
    "sustain_envelope",
    "loop_point",
    "loop_hold",
];

pub(super) fn is_vital(v: &Value) -> bool {
    v.get("settings").is_some_and(|s| {
        s.get("modulations").is_some_and(Value::is_array)
            && (v.get("synth_version").is_some() || s.get("lfos").is_some())
    })
}

fn path(parts: &[&str]) -> Vec<String> {
    std::iter::once("settings")
        .chain(parts.iter().copied())
        .map(str::to_owned)
        .collect()
}

fn settings(v: &Value) -> &Value {
    v.get("settings").unwrap_or(&Value::Null)
}

fn value(v: &Value, key: &str) -> Option<f64> {
    settings(v).get(key).and_then(number)
}

fn is_on(v: &Value, key: &str) -> bool {
    value(v, key).is_some_and(|x| x >= 0.5)
}

fn list<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    settings(v)
        .get(key)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

fn name_of<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

/// 使われている配線: (枠の番号(1 から), ソース, 宛先)
fn routes(v: &Value) -> impl Iterator<Item = (usize, &str, &str)> {
    list(v, "modulations")
        .iter()
        .enumerate()
        .map(|(i, m)| (i + 1, name_of(m, "source"), name_of(m, "destination")))
        .filter(|(_, s, d)| !s.is_empty() && !d.is_empty())
}

// ---- 調べる ----

fn route_json(v: &Value, slot: usize, source: &str, destination: &str) -> Value {
    let get = |k: &str| value(v, &format!("modulation_{slot}_{k}")).unwrap_or(0.0);
    let mut out = json!({
        "slot": slot,
        "source": source,
        "destination": destination,
        "amount": get("amount"),
        "bipolar": get("bipolar") >= 0.5,
        "stereo": get("stereo") >= 0.5,
        "power": get("power"),
    });
    if get("bypass") >= 0.5 {
        out["bypass"] = json!(true);
    }
    if list(v, "modulations")
        .get(slot - 1)
        .is_some_and(|m| m.get("line_mapping").is_some())
    {
        out["remapped"] = json!(true);
    }
    out
}

fn rate_text(v: &Value, lfo: usize) -> Value {
    let get = |k: &str| value(v, &format!("lfo_{lfo}_{k}"));
    let tempo = || {
        let i = get("tempo").unwrap_or(0.0).max(0.0) as usize;
        RATES.get(i).copied().unwrap_or("?")
    };
    match get("sync").map(|x| x as i64) {
        Some(0) => json!(format!("{:.3} Hz", get("frequency").unwrap_or(0.0).exp2())),
        Some(1) => json!(tempo()),
        Some(2) => json!(format!("{}.", tempo())),
        Some(3) => json!(format!("{}T", tempo())),
        Some(4) => json!("keytrack"),
        _ => Value::Null,
    }
}

fn lfo_json(v: &Value, lfo: usize) -> Value {
    let shape = &list(v, "lfos")[lfo - 1];
    let trigger = value(v, &format!("lfo_{lfo}_sync_type"))
        .and_then(|x| TRIGGERS.get(x.max(0.0) as usize).copied());
    json!({
        "lfo": lfo,
        "shape": name_of(shape, "name"),
        "points": shape.get("num_points"),
        "smooth": shape.get("smooth"),
        "rate": rate_text(v, lfo),
        "trigger": trigger,
    })
}

pub(super) fn inspect(v: &Value, filter: Option<&str>) -> Value {
    let filter = filter.map(snake);
    let hit = |s: &str| filter.as_ref().is_none_or(|f| s.contains(f.as_str()));
    let used: Vec<(usize, &str, &str)> = routes(v).collect();
    let modulations: Vec<Value> = used
        .iter()
        .filter(|(_, s, d)| hit(s) || hit(d))
        .map(|(i, s, d)| route_json(v, *i, s, d))
        .collect();
    let mut out = json!({
        "format": "vital",
        "preset": name_of(v, "preset_name"),
        "version": name_of(v, "synth_version"),
        "modulations": modulations,
        "modulations_free": SLOTS.saturating_sub(used.len()),
    });
    if let Some(f) = &filter {
        // 絞り込んだときは、宛先・patch に使えるつまみの名前と今の値
        const MAX: usize = 80;
        let all: Vec<(&String, &Value)> = settings(v)
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(k, x)| k.contains(f.as_str()) && number(x).is_some())
            .collect();
        out["settings_matched"] = json!(all.len());
        out["settings"] = all
            .into_iter()
            .take(MAX)
            .map(|(k, x)| (k.clone(), x.clone()))
            .collect::<Map<_, _>>()
            .into();
        return out;
    }
    let get = |k: String| value(v, &k);
    out["oscillators"] = (1..=OSCS)
        .map(|i| {
            let table = list(v, "wavetables").get(i - 1);
            json!({
                "osc": i,
                "on": is_on(v, &format!("osc_{i}_on")),
                "wavetable": table.map(|t| name_of(t, "name")),
                "wave_frame": get(format!("osc_{i}_wave_frame")),
                "level": get(format!("osc_{i}_level")),
                "transpose": get(format!("osc_{i}_transpose")),
                "unison_voices": get(format!("osc_{i}_unison_voices")),
            })
        })
        .collect();
    out["filters"] = (1..=2)
        .map(|i| {
            let model = get(format!("filter_{i}_model")).unwrap_or(-1.0);
            json!({
                "filter": i,
                "on": is_on(v, &format!("filter_{i}_on")),
                "model": FILTER_MODELS.get(model as usize).filter(|_| model >= 0.0),
                "cutoff": get(format!("filter_{i}_cutoff")),
                "resonance": get(format!("filter_{i}_resonance")),
            })
        })
        .collect();
    // 配線で使っているか、既定の三角のままでない LFO だけ
    out["lfos"] = (1..=list(v, "lfos").len().min(LFOS))
        .filter(|i| {
            let source = format!("lfo_{i}");
            used.iter().any(|(_, s, _)| *s == source)
                || name_of(&list(v, "lfos")[i - 1], "name") != "Triangle"
        })
        .map(|i| lfo_json(v, i))
        .collect();
    out["effects_on"] = EFFECTS
        .iter()
        .copied()
        .filter(|e| is_on(v, &format!("{e}_on")))
        .collect();
    out["sample_on"] = json!(is_on(v, "sample_on"));
    out["settings_total"] = json!(settings(v).as_object().map_or(0, Map::len));
    out
}

// ---- 書き換える ----

pub(super) fn edit(
    text: &str,
    v: &Value,
    action: StateAction,
    params: &Map<String, Value>,
    dirs: &[PathBuf],
) -> Result<Edited, String> {
    let mut e = JsonEdit::new(text, v);
    let notes = match action {
        StateAction::SetModulation => set_modulation(&mut e, v, params)?,
        StateAction::RemoveModulation => remove_modulation(&mut e, v, params)?,
        StateAction::SetLfoShape => set_lfo(&mut e, v, params)?,
        StateAction::SetWavetable => set_wavetable(&mut e, v, params, dirs)?,
        StateAction::Patch => patch(&mut e, v, params)?,
    };
    Ok(e.finish(notes))
}

/// 英字と数字の間を `_` で区切る(`lfo1` → `lfo_1`)
fn split_digits(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 4);
    let mut last = '_';
    for c in s.chars() {
        if (last.is_ascii_alphabetic() && c.is_ascii_digit())
            || (last.is_ascii_digit() && c.is_ascii_alphabetic())
        {
            out.push('_');
        }
        out.push(c);
        last = c;
    }
    out
}

/// ソースの名前(`LFO 1`・`macro1`・`env_2` など)を Vital の書き方にする
fn source_name(s: &str) -> Result<String, String> {
    let s = split_digits(&snake(s));
    let s = match s.as_str() {
        "vel" => "velocity".to_owned(),
        "modwheel" => "mod_wheel".to_owned(),
        "pitch_bend" | "pitchwheel" => "pitch_wheel".to_owned(),
        "keytrack" => "note".to_owned(),
        _ => match s.strip_prefix("macro_") {
            Some(n) if !n.starts_with("control") => format!("macro_control_{n}"),
            _ => s,
        },
    };
    for (prefix, max) in [
        ("lfo_", LFOS),
        ("env_", 6),
        ("random_", 4),
        ("macro_control_", 4),
    ] {
        if let Some(n) = s.strip_prefix(prefix) {
            if !n.parse::<usize>().is_ok_and(|n| (1..=max).contains(&n)) {
                return Err(format!("{prefix} の番号は 1〜{max} です: {s}"));
            }
        }
    }
    Ok(s)
}

/// 宛先・つまみの名前を Vital の書き方にする。無ければ似た名前を添えたエラー
fn setting_name(v: &Value, s: &str) -> Result<String, String> {
    let all = settings(v).as_object().ok_or("settings がありません")?;
    let numeric = |k: &str| all.get(k).is_some_and(|x| number(x).is_some());
    let plain = snake(s);
    let split = split_digits(&plain);
    let renamed = ["wavetable_position", "wt_position", "wt_pos", "wt_frame"]
        .iter()
        .fold(split.clone(), |t, k| t.replace(k, "wave_frame"));
    let found = [&plain, &split, &renamed].into_iter().find(|k| numeric(k));
    found.cloned().ok_or_else(|| {
        let near = similar(
            &renamed,
            all.iter()
                .filter(|(k, x)| number(x).is_some() && !k.starts_with("modulation_"))
                .map(|(k, _)| k.as_str()),
        );
        format!("Vital につまみ「{s}」がありません{near}")
    })
}

/// 切ってあるものを指していれば知らせる(`osc_1_on` が 0 のときの `osc_1_…`)
fn off_notes(v: &Value, name: &str) -> Vec<String> {
    settings(v)
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(k, x)| {
            let part = k.strip_suffix("_on")?;
            let inside = name.strip_prefix(part)?.starts_with('_') && name != k;
            (inside && number(x) == Some(0.0))
                .then(|| format!("{part} は切ってあります(鳴らすなら patch で {k} を 1 に)"))
        })
        .collect()
}

fn set_modulation(
    e: &mut JsonEdit,
    v: &Value,
    params: &Map<String, Value>,
) -> Result<Vec<String>, String> {
    let known = [
        "source",
        "destination",
        "amount",
        "bipolar",
        "stereo",
        "power",
        "bypass",
    ];
    let a = Args::new(params, &known)?;
    let source = source_name(a.need_str("source")?)?;
    let destination = setting_name(v, a.need_str("destination")?)?;
    let existing = routes(v).find(|(_, s, d)| *s == source && *d == destination);
    let slot = match existing {
        Some((i, _, _)) => i,
        None => {
            let all = list(v, "modulations");
            // 古い形は枠が少ない。足りなければ後ろに足す
            let free = all.iter().position(|m| {
                name_of(m, "source").is_empty() && name_of(m, "destination").is_empty()
            });
            match free {
                Some(i) => i + 1,
                None if all.len() < SLOTS => all.len() + 1,
                None => {
                    return Err(format!(
                        "配線の枠({SLOTS} 個)がいっぱいです。remove_modulation で空けてください"
                    ))
                }
            }
        }
    };
    let at = (slot - 1).to_string();
    let amount = a.num("amount", -1.0, 1.0)?;
    let power = a.num("power", -10.0, 10.0)?;
    let (mut bipolar, mut stereo) = (a.flag("bipolar")?, a.flag("stereo")?);
    let mut bypass = a.flag("bypass")?;
    let mut fresh = (None, None);
    if existing.is_none() {
        if list(v, "modulations").len() < slot {
            e.replace(&path(&["modulations", &at]), &json!({}))?;
        }
        e.set(path(&["modulations", &at, "source"]), json!(source))?;
        e.set(
            path(&["modulations", &at, "destination"]),
            json!(destination),
        )?;
        // 前に使っていた枠の値が残っていることがあるので、全部を決める。
        // 上下に揺れるソースは、Vital の画面でつないだときと同じく両極にする
        let swings = ["lfo_", "random", "stereo", "pitch"]
            .iter()
            .any(|p| source.starts_with(p));
        bipolar = bipolar.or(Some(swings));
        stereo = stereo.or(Some(false));
        bypass = bypass.or(Some(false));
        fresh = (Some(0.5), Some(0.0));
    }
    for (key, x) in [
        ("amount", amount.or(fresh.0)),
        ("power", power.or(fresh.1)),
        ("bipolar", bipolar.map(|b| b as u8 as f64)),
        ("stereo", stereo.map(|b| b as u8 as f64)),
        ("bypass", bypass.map(|b| b as u8 as f64)),
    ] {
        if let Some(x) = x {
            e.set(path(&[&format!("modulation_{slot}_{key}")]), json!(x))?;
        }
    }
    Ok(off_notes(v, &destination))
}

fn remove_modulation(
    e: &mut JsonEdit,
    v: &Value,
    params: &Map<String, Value>,
) -> Result<Vec<String>, String> {
    let a = Args::new(params, &["source", "destination", "slot"])?;
    let source = a.str("source")?.map(source_name).transpose()?;
    let destination = a
        .str("destination")?
        .map(|d| setting_name(v, d))
        .transpose()?;
    let slot = a.index("slot", SLOTS)?;
    if slot.is_none() && (source.is_none() || destination.is_none()) {
        return Err("source と destination、または slot(inspect の番号)を指定してください".into());
    }
    let mut hit: Vec<usize> = routes(v)
        .filter(|(i, s, d)| {
            slot.is_none_or(|n| n == *i)
                && source.as_deref().is_none_or(|x| x == *s)
                && destination.as_deref().is_none_or(|x| x == *d)
        })
        .map(|(i, _, _)| i)
        .collect();
    if hit.is_empty() {
        return Err("その配線はありません(inspect の modulations を見てください)".into());
    }
    // 外す配線の量を揺らしている配線も、行き先が無くなるので外す
    let direct = hit.len();
    for (i, _, d) in routes(v) {
        let into = |n: &usize| d.starts_with(&format!("modulation_{n}_"));
        if hit.iter().any(into) && !hit.contains(&i) {
            hit.push(i);
        }
    }
    for n in &hit {
        let at = (n - 1).to_string();
        for key in ["source", "destination"] {
            e.set(path(&["modulations", &at, key]), json!(""))?;
        }
        e.set(path(&[&format!("modulation_{n}_amount")]), json!(0.0))?;
    }
    Ok(if hit.len() > direct {
        vec![format!(
            "外した配線の量を揺らしていた配線も {} 本外しました",
            hit.len() - direct
        )]
    } else {
        vec![]
    })
}

// ---- LFO ----

/// 点: (x, y, 次の点までの曲がり)。y は 0 が下・1 が上。曲がりは負で「先に速く動く」、正で「後から速く動く」
type Point = (f64, f64, f64);

/// 名前の付いた形: (点, なめらかにつなぐか)
fn preset_shape(name: &str, steps: Option<&[f64]>) -> Option<(Vec<Point>, bool)> {
    Some(match name {
        "wobble" | "sine" => (
            vec![(0.0, 0.0, 0.0), (0.5, 1.0, 0.0), (1.0, 0.0, 0.0)],
            true,
        ),
        "triangle" => (
            vec![(0.0, 0.0, 0.0), (0.5, 1.0, 0.0), (1.0, 0.0, 0.0)],
            false,
        ),
        // サメのひれ: 立ち上がって頭が丸くなり、すとんと落ちてから尾を引く
        "shark" => (
            vec![(0.0, 0.0, -3.0), (0.5, 1.0, -3.0), (1.0, 0.0, 0.0)],
            false,
        ),
        "pluck" => (vec![(0.0, 1.0, -5.0), (1.0, 0.0, 0.0)], false),
        "ramp_up" => (
            vec![(0.0, 0.0, 0.0), (1.0, 1.0, 0.0), (1.0, 0.0, 0.0)],
            false,
        ),
        "ramp_down" => (
            vec![(0.0, 1.0, 0.0), (1.0, 0.0, 0.0), (1.0, 1.0, 0.0)],
            false,
        ),
        "step" | "square" => {
            let steps = steps.unwrap_or(&[1.0, 0.0]);
            let n = steps.len() as f64;
            let points = steps
                .iter()
                .enumerate()
                .flat_map(|(i, y)| [(i as f64 / n, *y, 0.0), ((i + 1) as f64 / n, *y, 0.0)])
                .collect();
            (points, false)
        }
        _ => return None,
    })
}

const SHAPES: &str = "wobble・shark・pluck・ramp_up・ramp_down・step・triangle";

/// `[[x, y, 曲がり?], …]` を読む。端の点が無ければ足す
fn free_points(v: &Value) -> Result<Vec<Point>, String> {
    let bad = || {
        format!("points は [[x, y, 曲がり?], …](x は 0〜1 で左から順、y は 0〜1、曲がりは -20〜20)で指定してください: {v}")
    };
    let mut out: Vec<Point> = Vec::new();
    for p in v.as_array().ok_or_else(bad)? {
        let p = p.as_array().filter(|p| (2..=3).contains(&p.len()));
        let p = p.ok_or_else(bad)?;
        let get = |i: usize, min: f64, max: f64| {
            p.get(i)
                .map_or(Some(0.0), Value::as_f64)
                .filter(|x| (min..=max).contains(x))
                .ok_or_else(bad)
        };
        let q = (get(0, 0.0, 1.0)?, get(1, 0.0, 1.0)?, get(2, -20.0, 20.0)?);
        if out.last().is_some_and(|l| l.0 > q.0) {
            return Err(bad());
        }
        out.push(q);
    }
    let (first, last) = out
        .first()
        .copied()
        .zip(out.last().copied())
        .ok_or_else(bad)?;
    if first.0 > 0.0 {
        out.insert(0, (0.0, first.1, 0.0));
    }
    if last.0 < 1.0 {
        out.push((1.0, last.1, 0.0));
    }
    if !(2..=MAX_POINTS).contains(&out.len()) {
        return Err(format!("点は 2〜{MAX_POINTS} 個にしてください"));
    }
    Ok(out)
}

/// `1/8`・`1/8T`(3 連)・`1/8.`(付点)を (sync, tempo) の値にする
fn parse_rate(s: &str) -> Result<(f64, f64), String> {
    let t = s.trim().to_lowercase();
    let (body, sync) = match t.strip_suffix(['t', '.', 'd']) {
        Some(b) if t.ends_with('t') => (b.trim_end(), 3.0),
        Some(b) if b.contains('/') => (b.trim_end(), 2.0),
        _ => (t.as_str(), 1.0),
    };
    RATES
        .iter()
        .position(|r| *r == body)
        .map(|i| (sync, i as f64))
        .ok_or_else(|| {
            format!(
                "rate は {} のどれか(3 連は後ろに T、付点は .)で指定してください: {s}",
                RATES.join("・")
            )
        })
}

fn set_lfo(
    e: &mut JsonEdit,
    v: &Value,
    params: &Map<String, Value>,
) -> Result<Vec<String>, String> {
    let known = [
        "lfo", "shape", "points", "steps", "name", "smooth", "rate", "hz", "trigger", "phase",
        "delay", "fade", "stereo",
    ];
    let a = Args::new(params, &known)?;
    let lfo = a
        .index("lfo", LFOS)?
        .ok_or("params に lfo(1〜8)を指定してください")?;
    if list(v, "lfos").len() < lfo {
        return Err(format!("この状態には LFO {lfo} の形がありません"));
    }
    let steps = a
        .get("steps")
        .map(|s| {
            s.as_array()
                .filter(|s| (2..=32).contains(&s.len()))
                .and_then(|s| {
                    s.iter()
                        .map(|x| x.as_f64().filter(|x| (0.0..=1.0).contains(x)))
                        .collect::<Option<Vec<f64>>>()
                })
                .ok_or("steps は 0〜1 の数を 2〜32 個並べてください(例 [1, 0.3, 0.7, 0])")
        })
        .transpose()?;
    let shape = match a.str("shape")?.map(snake) {
        None if steps.is_some() => Some("step".to_owned()),
        s => s,
    };
    if steps.is_some() && !matches!(shape.as_deref(), Some("step" | "square")) {
        return Err("steps は shape: \"step\" のときだけ使えます".into());
    }
    let (points, mut smooth) = match (shape.as_deref(), a.get("points")) {
        (Some(_), Some(_)) => return Err("shape と points はどちらかにしてください".into()),
        (Some(name), None) => {
            let (p, s) = preset_shape(name, steps.as_deref())
                .ok_or_else(|| format!("知らない形です: {name}(使えるもの: {SHAPES})"))?;
            (Some(p), Some(s))
        }
        (None, Some(p)) => (Some(free_points(p)?), Some(false)),
        (None, None) => (None, None),
    };
    smooth = a.flag("smooth")?.or(smooth);
    let at = (lfo - 1).to_string();
    let part = |k: &str| path(&["lfos", &at, k]);
    let named = a
        .str("name")?
        .map(str::to_owned)
        .or_else(|| points.is_some().then(|| shape.unwrap_or("custom".into())));
    let mut touched = false;
    if let Some(p) = points {
        let xy: Vec<f64> = p.iter().flat_map(|(x, y, _)| [*x, 1.0 - y]).collect();
        let powers: Vec<f64> = p.iter().map(|(_, _, c)| *c).collect();
        e.set(part("num_points"), json!(p.len()))?;
        e.set(part("points"), json!(xy))?;
        e.set(part("powers"), json!(powers))?;
        touched = true;
    }
    if let Some(n) = named {
        e.set(part("name"), json!(n))?;
        touched = true;
    }
    if let Some(s) = smooth {
        e.set(part("smooth"), json!(s))?;
        touched = true;
    }
    let mut knobs: Vec<(&str, f64)> = Vec::new();
    match (a.str("rate")?, a.num("hz", 0.01, 500.0)?) {
        (Some(_), Some(_)) => return Err("rate と hz はどちらかにしてください".into()),
        (Some(r), None) => {
            let (sync, tempo) = parse_rate(r)?;
            knobs.extend([("sync", sync), ("tempo", tempo)]);
        }
        // 周波数のつまみは 2 の対数
        (None, Some(hz)) => knobs.extend([("sync", 0.0), ("frequency", hz.log2())]),
        (None, None) => {}
    }
    if let Some(t) = a.str("trigger")?.map(snake) {
        let i = TRIGGERS.iter().position(|x| *x == t);
        let i = i.ok_or_else(|| format!("trigger は {} のどれかです", TRIGGERS.join("・")))?;
        knobs.push(("sync_type", i as f64));
    }
    for (key, knob, min, max) in [
        ("phase", "phase", 0.0, 1.0),
        ("delay", "delay_time", 0.0, 4.0),
        ("fade", "fade_time", 0.0, 8.0),
        ("stereo", "stereo", -0.5, 0.5),
    ] {
        if let Some(x) = a.num(key, min, max)? {
            knobs.push((knob, x));
        }
    }
    if !touched && knobs.is_empty() {
        return Err(format!(
            "shape({SHAPES})・points・rate などを指定してください"
        ));
    }
    for (k, x) in knobs {
        e.set(path(&[&format!("lfo_{lfo}_{k}")]), json!(x))?;
    }
    let source = format!("lfo_{lfo}");
    Ok(if routes(v).any(|(_, s, _)| s == source) {
        vec![]
    } else {
        vec![format!(
            "{source} はまだどこにもつながっていません(set_modulation で宛先へつなぐと動きます)"
        )]
    })
}

// ---- ウェーブテーブル ----

fn read_json(file: &Path) -> Result<Value, String> {
    let bytes = crate::vstpreset::read_limited(file, MAX_TABLE_BYTES).map_err(|e| e.to_string())?;
    serde_json::from_slice(&bytes).map_err(|e| format!("{} を読めません: {e}", file.display()))
}

fn has_ext(p: &Path, ext: &str) -> bool {
    p.extension()
        .is_some_and(|e| e.to_string_lossy().eq_ignore_ascii_case(ext))
}

fn stem(p: &Path) -> String {
    p.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// 手元のウェーブテーブルのファイル(`.vitaltable` が先、`.vital` が後)
fn table_files(dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for ext in ["vitaltable", "vital"] {
        for dir in crate::ext_presets::vital_dirs(dirs) {
            let mut found = Vec::new();
            crawl(&dir, &[ext.to_owned()], 0, &mut found);
            out.extend(found);
        }
    }
    let mut seen = std::collections::HashSet::new();
    out.retain(|p| seen.insert(std::fs::canonicalize(p).unwrap_or_else(|_| p.clone())));
    out
}

/// `.vital` の 3 つのオシレーターのウェーブテーブルの名前(波形は読み飛ばす)
fn table_names(file: &Path) -> Vec<String> {
    #[derive(serde::Deserialize)]
    struct Table {
        #[serde(default)]
        name: String,
    }
    #[derive(serde::Deserialize)]
    struct Settings {
        #[serde(default)]
        wavetables: Vec<Table>,
    }
    #[derive(serde::Deserialize)]
    struct Preset {
        settings: Settings,
    }
    crate::vstpreset::read_limited(file, MAX_TABLE_BYTES)
        .ok()
        .and_then(|b| serde_json::from_slice::<Preset>(&b).ok())
        .map(|p| p.settings.wavetables.into_iter().map(|t| t.name).collect())
        .unwrap_or_default()
}

/// 手元の Vital のウェーブテーブル(`.vitaltable` と、`.vital` のプリセットに入っているもの)の一覧。
/// `dirs` は標準の場所に足して探すフォルダ、`filter` はファイル名・フォルダ名の一部
pub fn list_wavetables(dirs: &[PathBuf], filter: Option<&str>, limit: usize) -> Value {
    let all = table_files(dirs);
    let needle = filter.unwrap_or("").trim().to_lowercase();
    let folder = |p: &Path| {
        p.parent()
            .and_then(Path::file_name)
            .map(|f| f.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    let hits: Vec<&PathBuf> = all
        .iter()
        .filter(|p| {
            stem(p).to_lowercase().contains(&needle) || folder(p).to_lowercase().contains(&needle)
        })
        .collect();
    json!({
        "total": all.len(),
        "matched": hits.len(),
        "wavetables": hits
            .into_iter()
            .take(limit)
            .map(|p| {
                let mut v = json!({
                    "name": stem(p),
                    "path": p.display().to_string(),
                    "folder": folder(p),
                });
                if has_ext(p, "vital") {
                    v["tables"] = json!(table_names(p));
                }
                v
            })
            .collect::<Vec<_>>(),
    })
}

/// 場所か名前からウェーブテーブルのファイルを決める
fn find_table(what: &str, dirs: &[PathBuf]) -> Result<PathBuf, String> {
    let p = PathBuf::from(what);
    if (has_ext(&p, "vitaltable") || has_ext(&p, "vital")) && p.is_file() {
        return Ok(p);
    }
    let name = stem(&p).to_lowercase();
    let all = table_files(dirs);
    let same = all.iter().find(|p| stem(p).to_lowercase() == name);
    let like: Vec<&PathBuf> = all
        .iter()
        .filter(|p| !name.is_empty() && stem(p).to_lowercase().contains(&name))
        .collect();
    match (same, like.as_slice()) {
        (Some(p), _) => Ok(p.clone()),
        (None, [one]) => Ok((*one).clone()),
        (None, []) => Err(format!(
            "ウェーブテーブルが見つかりません: {what}(list_wavetables で探してください)"
        )),
        (None, many) => Err(format!(
            "「{what}」に当たるものが {} 個あります(例: {})。path で指定してください",
            many.len(),
            many.iter()
                .take(5)
                .map(|p| stem(p))
                .collect::<Vec<_>>()
                .join("・")
        )),
    }
}

fn set_wavetable(
    e: &mut JsonEdit,
    v: &Value,
    params: &Map<String, Value>,
    dirs: &[PathBuf],
) -> Result<Vec<String>, String> {
    let a = Args::new(params, &["osc", "wavetable", "index"])?;
    let osc = a
        .index("osc", OSCS)?
        .ok_or("params に osc(1〜3)を指定してください")?;
    let file = find_table(a.need_str("wavetable")?, dirs)?;
    let index = a.index("index", OSCS)?;
    let mut table = read_json(&file)?;
    if has_ext(&file, "vital") {
        // プリセットなら、その中の(指定が無ければ同じ番号の)オシレーターのもの
        let i = index.unwrap_or(osc);
        table = list(&table, "wavetables")
            .get(i - 1)
            .cloned()
            .ok_or_else(|| {
                format!(
                    "{} に {i} 番目のウェーブテーブルがありません",
                    file.display()
                )
            })?;
    }
    if !table.get("groups").is_some_and(Value::is_array) {
        return Err(format!(
            "{} は Vital のウェーブテーブルではありません",
            file.display()
        ));
    }
    if name_of(&table, "name").is_empty() {
        table["name"] = json!(stem(&file));
    }
    let at = (osc - 1).to_string();
    if list(v, "wavetables").len() < osc {
        return Err(format!(
            "この状態にはオシレーター {osc} のウェーブテーブルがありません"
        ));
    }
    let name = name_of(&table, "name").to_owned();
    e.replace(&path(&["wavetables", &at]), &table)?;
    let place = path(&["wavetables", &at, "name"]);
    e.note_change(&place, json!(name));
    e.expect(place, json!(name));
    Ok(off_notes(v, &format!("osc_{osc}_wave_frame")))
}

// ---- つまみ・そのほか ----

fn patch(e: &mut JsonEdit, v: &Value, params: &Map<String, Value>) -> Result<Vec<String>, String> {
    let mut notes = Vec::new();
    for (k, x) in Args::new(params, &["set"])?.set()? {
        if k.starts_with('/') {
            e.set(super::text::pointer(k)?, x.clone())?;
            continue;
        }
        let name = setting_name(v, k)?;
        let n = number(x)
            .filter(|n| n.is_finite())
            .ok_or_else(|| format!("{k} は数で指定してください: {}", brief(x)))?;
        e.set(path(&[&name]), json!(n))?;
        notes.extend(off_notes(v, &name));
    }
    // 同じ編集で入れたもの(osc_2_on など)は知らせない
    notes.retain(|n| {
        !params["set"].as_object().is_some_and(|s| {
            s.keys()
                .any(|k| k.ends_with("_on") && n.starts_with(&k[..k.len() - 3]))
        })
    });
    notes.sort();
    notes.dedup();
    Ok(notes)
}
