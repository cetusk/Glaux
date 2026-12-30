//! どの音色にも効く共通の大きなつまみ(MCP の set_character)。
//!
//! 感覚の 16 の軸([`glaux_engine::perceptual::AXES`])を、トラックのマクロ(set_macro と同じ仕組み)として作る。
//! 0〜100 で、50 が「作ったときの音」。AI は「もう少し明るく・遠く」を 30 個のつまみから探さずに 1〜2 個で指示でき、
//! 人には簡単な取っ手になり、オートメーション(macro/N)も 1 本で済む。ふだん作るのは基本の 8 つ([`BASIC`])。
//!
//! 割り当て先の決め方は 2 つ:
//! - 実測([`glaux_engine::shaping::calibrate_macros`]): 0 と 100 の聞こえ方の変化を、どの音源でもそろえる。プラグインが
//!   あるトラックの既定
//! - 表([`feel_targets`]): 音源・エフェクトの種類ごとの決まった動かし方。50 のときに今の値になるよう、マクロの曲線を
//!   合わせる([`centered_target`])。周波数・時間のつまみは比で、ほかは差で動かす。プラグインのつまみは名前から推定する

use glaux_core::{
    Effect, Macro, MacroTarget, ParamPath, ParamRange, ParamValue, PluginSource, Track,
};
use glaux_engine::perceptual::{Axis, AXES, N_AXES};
pub use glaux_engine::perceptual_knobs::Span;
use glaux_engine::perceptual_knobs::{effect_rows, instrument_rows, Row, Rows};

/// つまみの並び。前からある 7 つが先頭(design_sound はこの 7 つだけを使う)、続けて新しい 9 つ
const ORDER: [Axis; N_AXES] = [
    Axis::Brightness,
    Axis::Body,
    Axis::Motion,
    Axis::Width,
    Axis::Space,
    Axis::Attack,
    Axis::Grit,
    Axis::Release,
    Axis::Presence,
    Axis::Air,
    Axis::Resonance,
    Axis::Metallic,
    Axis::Noise,
    Axis::Punch,
    Axis::Decay,
    Axis::Detune,
];

/// 前からある軸の数
pub const CLASSIC: usize = 7;
/// 軸を指定しないときに作る数(前からある 7 つ + 余韻)
pub const BASIC: usize = 8;

/// つまみ: (キー, 名前, 説明)。並びは [`ORDER`]
pub const FEELS: [(&str, &str, &str); N_AXES] = {
    let mut out = [("", "", ""); N_AXES];
    let mut i = 0;
    while i < N_AXES {
        let a = &AXES[ORDER[i] as usize];
        out[i] = (a.key, a.name, a.description);
        i += 1;
    }
    out
};

/// プラグインのつまみの名前から推定する表(実測しないとき): (キー, 名前に含む語, 向き)
const CLAP_WORDS: &[(&str, &[&str], bool)] = &[
    (
        "brightness",
        &["cutoff", "filter freq", "brightness", "tone"],
        true,
    ),
    ("body", &["sub", "detune", "thick"], true),
    (
        "motion",
        &["lfo amount", "lfo depth", "mod depth", "vibrato"],
        true,
    ),
    ("width", &["width", "spread", "stereo"], true),
    ("space", &["reverb", "room", "space", "fx mix"], true),
    ("attack", &["attack"], false),
    ("grit", &["drive", "dist", "saturat", "crush"], true),
    ("release", &["release"], true),
    ("resonance", &["resonance"], true),
    ("noise", &["noise level", "noise mix", "noise"], true),
    ("punch", &["sustain"], false),
    ("decay", &["decay"], true),
    ("detune", &["detune", "unison"], true),
];

/// ParamSpec の (最小, 最大, 既定)。数のつまみでなければ None
fn spec_range(r: &ParamRange) -> Option<(f64, f64, f64)> {
    match *r {
        ParamRange::Float {
            min, max, default, ..
        } => Some((min, max, default)),
        ParamRange::Int { min, max, default } => Some((min as f64, max as f64, default as f64)),
        _ => None,
    }
}

/// 50(マクロの値 0.5)で `cur` になる割り当て先を作る。範囲の端にある値は片側だけ動く
pub fn centered_target(
    path: ParamPath,
    cur: f64,
    lo: f64,
    hi: f64,
    span: Span,
    up: bool,
) -> MacroTarget {
    let cur = cur.clamp(lo, hi);
    let (mut a, mut b) = match span {
        Span::Ratio(oct) if cur > 0.0 => (cur / 2f64.powf(oct), cur * 2f64.powf(oct)),
        Span::Ratio(oct) => (lo, (lo + (hi - lo) * oct.min(1.0) * 0.5).max(cur)),
        Span::Add(d) => (cur - d, cur + d),
    };
    a = a.clamp(lo, hi);
    b = b.clamp(lo, hi);
    // 0.5 で cur になる曲線(r = 中心の位置)。map は min + (max − min) × shaped(0.5)
    let (min, max) = if up { (a, b) } else { (b, a) };
    let r = if (max - min).abs() < 1e-12 {
        0.5
    } else {
        ((cur - min) / (max - min)).clamp(1e-3, 1.0 - 1e-3)
    };
    let curve = if r < 0.5 {
        ((1.0 / r).log2() - 1.0) / 3.0
    } else {
        (1.0 - (1.0 / (1.0 - r)).log2()) / 3.0
    }
    .clamp(-1.0, 1.0);
    MacroTarget {
        target: path,
        min,
        max,
        curve: (curve * 1000.0).round() / 1000.0,
    }
}

/// CLAP のつまみ 1 つ: (id, 名前, 最小, 最大, 今の値)
pub type ClapParam = (u32, String, f64, f64, f64);

/// トラックの、つまみのキーごとの割り当て先(表から。今の値を中心に)。CLAP・VST3 の音源なら `clap` にそのつまみの一覧を渡す
pub fn feel_targets(track: &Track, clap: &[ClapParam]) -> Vec<(&'static str, MacroTarget)> {
    targets_from(track, clap, |r| r.table().collect())
}

/// 前からある 7 つの軸の、前からある割り当て先だけ(design_sound の音を変えないため)
pub fn classic_targets(track: &Track) -> Vec<(&'static str, MacroTarget)> {
    targets_from(track, &[], |r| r.classic.iter().collect())
}

fn targets_from(
    track: &Track,
    clap: &[ClapParam],
    rows_of: fn(&'static Rows) -> Vec<&'static Row>,
) -> Vec<(&'static str, MacroTarget)> {
    let mut out = Vec::new();
    let mut builtin = |rows: &'static Rows,
                       specs: Option<&[glaux_core::ParamSpec]>,
                       params: &glaux_core::ParamMap,
                       path: &dyn Fn(&str) -> ParamPath| {
        for r in rows_of(rows) {
            // 「+」でつないだものは、それぞれを同じだけ動かす
            for pname in r.param.split('+') {
                let spec = specs.unwrap_or(&[]).iter().find(|s| s.name == pname);
                let Some((lo, hi, def)) = spec.and_then(|s| spec_range(&s.range)) else {
                    continue;
                };
                let cur = params
                    .get(pname)
                    .and_then(ParamValue::as_f64)
                    .unwrap_or(def);
                let target = centered_target(path(pname), cur, lo, hi, r.span, r.up);
                out.push((r.axis.key(), target));
            }
        }
    };
    // 音源が未設定のトラックは既定の subtractive で鳴る
    let default = glaux_core::Device::builtin(glaux_dsp::DEFAULT_INSTRUMENT);
    let device = track.device.as_ref().unwrap_or(&default);
    if let PluginSource::Builtin { name } = &device.source {
        builtin(
            instrument_rows(name),
            glaux_dsp::instrument_params(name),
            &device.params,
            &|p| ParamPath::device(p),
        );
    }
    // エフェクト(内蔵、外していないもの)
    for e in track.effects.iter().filter(|e| !e.bypass && !e.ui.parked) {
        if let PluginSource::Builtin { name } = &e.source {
            builtin(
                effect_rows(name),
                glaux_dsp::effect_params_spec(name),
                &e.params,
                &|p| ParamPath::effect(e.id.clone(), p),
            );
        }
    }
    if matches!(device.source, PluginSource::Clap { .. }) {
        for (key, words, up) in CLAP_WORDS {
            let hit = clap.iter().find(|(_, n, ..)| {
                let n = n.to_lowercase();
                words.iter().any(|w| n.contains(w))
            });
            if let Some((id, _, lo, hi, cur)) = hit {
                let path = ParamPath::device(format!("clap:{id}"));
                let span = Span::Add((hi - lo) * 0.25);
                out.push((*key, centered_target(path, *cur, *lo, *hi, span, *up)));
            }
        }
    }
    out
}

/// 空間のつまみの行き先が無いトラックに足すリバーブ(響きは控えめに始める)
pub fn space_reverb() -> Effect {
    let mut e = Effect::builtin(glaux_core::FxId::new(), "reverb");
    e.params.insert("mix".into(), ParamValue::Float(0.15));
    e.params.insert("size".into(), ParamValue::Float(0.5));
    e.ui.label = Some("空間".to_owned());
    e
}

/// キー(英語)か日本語の名前から軸へ
pub fn axis_of(key: &str) -> Result<Axis, String> {
    Axis::parse(key).ok_or_else(|| format!("「{key}」という軸はありません({})", Axis::keys()))
}

/// 新しく作るつまみ 1 つ: キーと割り当て先
pub type Knob = (&'static str, Vec<MacroTarget>);

/// 表から、キーごとの割り当て先を決める。戻り値は (作れるつまみ, 行き先が無くて作れないキー)。
/// 同じつまみを 2 つのマクロに割り当てると後のものしか効かないので、1 つのつまみは 1 つのキーだけに割り当てる
/// (前からある 7 つを先に、行き先の少ないものから)
pub fn table_knobs(
    track: &Track,
    clap: &[ClapParam],
    keys: &[&str],
) -> (Vec<Knob>, Vec<&'static str>) {
    let targets = feel_targets(track, clap);
    let of = |key: &'static str| targets.iter().filter(move |(k, _)| *k == key);
    let mut order: Vec<(bool, usize, usize)> = FEELS
        .iter()
        .enumerate()
        .filter(|(_, f)| keys.contains(&f.0))
        .map(|(i, f)| (i >= CLASSIC, of(f.0).count(), i))
        .collect();
    order.sort_unstable();
    let mut taken: Vec<ParamPath> = kept_targets(track, keys);
    let mut found: Vec<(usize, Vec<MacroTarget>)> = Vec::new();
    for (_, _, i) in order {
        let ts: Vec<MacroTarget> = of(FEELS[i].0)
            .map(|(_, t)| t.clone())
            .filter(|t| !taken.contains(&t.target))
            .take(16)
            .collect();
        taken.extend(ts.iter().map(|t| t.target.clone()));
        found.push((i, ts));
    }
    found.sort_unstable_by_key(|(i, _)| *i);
    let (made, missing): (Vec<_>, Vec<_>) = found.into_iter().partition(|(_, ts)| !ts.is_empty());
    (
        made.into_iter().map(|(i, ts)| (FEELS[i].0, ts)).collect(),
        missing.into_iter().map(|(i, _)| FEELS[i].0).collect(),
    )
}

/// 作り直さない大きなつまみが、もう使っているつまみ(取り合うと片方が効かなくなる)
pub fn kept_targets(track: &Track, keys: &[&str]) -> Vec<ParamPath> {
    track
        .macros
        .iter()
        .filter(|m| {
            let mine = FEELS.iter().find(|f| f.1 == m.name);
            mine.is_some_and(|f| !keys.contains(&f.0))
        })
        .flat_map(|m| m.targets.iter().map(|t| t.target.clone()))
        .collect()
}

/// つまみをマクロにして並びに加える(既にある同名のマクロは作り直す = 今の音を 50 にする)。
/// ほかのマクロ(プリセットのものなど)が同じつまみを動かしていれば、そちらからは外す(後の並びが勝つので、
/// 残すと新しいつまみが効かないことがある)。外すと空になるマクロはそのまま
pub fn add_knobs(track: &Track, knobs: &[Knob]) -> Result<Vec<Macro>, String> {
    let mut macros: Vec<Macro> = track.macros.clone();
    for (key, targets) in knobs {
        let name = name_of(key);
        for m in macros.iter_mut().filter(|m| m.name != name) {
            let free = |t: &MacroTarget| !targets.iter().any(|x| x.target == t.target);
            if m.targets.iter().any(free) {
                m.targets.retain(free);
            }
        }
        let m = Macro {
            name: name.to_owned(),
            value: 0.5,
            targets: targets.clone(),
        };
        match macros.iter_mut().find(|x| x.name == name) {
            Some(x) => *x = m,
            None => macros.push(m),
        }
    }
    if macros.len() > glaux_core::MAX_MACROS {
        return Err(format!(
            "マクロが {} 個になり、上限 {} 個を超えます(作るつまみを絞るか、使っていないマクロを set_macro の remove で外してください)",
            macros.len(),
            glaux_core::MAX_MACROS
        ));
    }
    Ok(macros)
}

/// キーの日本語の名前(マクロの名前)
pub fn name_of(key: &str) -> &'static str {
    FEELS.iter().find(|f| f.0 == key).map_or("", |f| f.1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use glaux_core::{Device, TrackId, TrackKind};

    #[test]
    fn centered_targets_hit_the_current_value_at_fifty() {
        for (cur, lo, hi, span, up) in [
            (1000.0, 40.0, 12000.0, Span::Ratio(1.5), true),
            (0.2, 0.0, 1.0, Span::Add(0.4), true),
            (0.0, 0.0, 1.0, Span::Add(0.4), true),
            (0.005, 0.001, 10.0, Span::Ratio(2.0), false),
            (0.95, 0.0, 1.0, Span::Add(0.3), true),
        ] {
            let t = centered_target(ParamPath::device("x"), cur, lo, hi, span, up);
            let mid = t.map(0.5);
            // 端の値(0.0 など)は片側にしか動けないので、中心からのずれを許す
            let tol = if cur == lo || cur == hi {
                0.05 * (hi - lo)
            } else {
                0.02 * cur.abs().max(1e-3) + 1e-6
            };
            assert!((mid - cur).abs() <= tol, "{cur}: {mid} {t:?}");
            assert!(t.min >= lo - 1e-9 && t.max <= hi + 1e-9 && t.min.min(t.max) >= lo - 1e-9);
            // 向き
            if up {
                assert!(t.map(1.0) >= t.map(0.0));
            } else {
                assert!(t.map(1.0) <= t.map(0.0));
            }
        }
    }

    #[test]
    fn every_feel_has_targets_on_a_synth_with_effects() {
        let mut t = Track::new(TrackId::new(), "Lead", TrackKind::Midi);
        t.device = Some(Device::builtin("subtractive"));
        t.effects
            .push(Effect::builtin(glaux_core::FxId::new(), "reverb"));
        let keys: Vec<&str> = FEELS.iter().map(|f| f.0).collect();
        let keys = &keys[..BASIC];
        let (made, missing) = table_knobs(&t, &[], keys);
        assert_eq!(made.len(), 8, "{missing:?}");
        let macros = add_knobs(&t, &made).unwrap();
        assert_eq!(macros.len(), 8);
        glaux_core::check_macros(&macros).unwrap();
        // 明るさは cutoff を含み、50 で今の値(既定 8000)
        let b = macros.iter().find(|m| m.name == "明るさ").unwrap();
        let cutoff = b
            .targets
            .iter()
            .find(|x| x.target == ParamPath::device("cutoff"))
            .unwrap();
        assert!((cutoff.map(0.5) - 8000.0).abs() < 100.0);
        // 作り直しても数は増えない
        let mut t2 = t.clone();
        t2.macros = macros;
        let (made, _) = table_knobs(&t2, &[], &["brightness"]);
        let m2 = add_knobs(&t2, &made).unwrap();
        assert_eq!(m2.len(), 8);
    }

    /// 16 個全部を作っても、同じつまみを 2 つのマクロが取り合わない
    #[test]
    fn sixteen_knobs_do_not_share_a_param() {
        let mut t = Track::new(TrackId::new(), "Lead", TrackKind::Midi);
        t.device = Some(Device::builtin("subtractive"));
        for name in ["reverb", "eq", "chorus", "ring_mod", "transient"] {
            t.effects
                .push(Effect::builtin(glaux_core::FxId::new(), name));
        }
        let keys: Vec<&str> = FEELS.iter().map(|f| f.0).collect();
        let (made, missing) = table_knobs(&t, &[], &keys);
        assert!(made.len() >= 14, "{missing:?}");
        let macros = add_knobs(&t, &made).unwrap();
        glaux_core::check_macros(&macros).unwrap();
        let mut seen = std::collections::HashSet::new();
        for tg in macros.iter().flat_map(|m| &m.targets) {
            assert!(seen.insert(tg.target.clone()), "{} が重なる", tg.target);
        }
        // 明るさは cutoff を取ったまま
        assert!(macros[0]
            .targets
            .iter()
            .any(|x| x.target == ParamPath::device("cutoff")));
    }

    /// 並びの先頭の 7 つは、design_sound が使う前からの順
    #[test]
    fn the_first_seven_feels_keep_their_order_and_names() {
        let head: Vec<_> = FEELS[..CLASSIC].iter().map(|f| (f.0, f.1)).collect();
        assert_eq!(
            head,
            [
                ("brightness", "明るさ"),
                ("body", "太さ"),
                ("motion", "動き"),
                ("width", "広がり"),
                ("space", "空間"),
                ("attack", "アタック"),
                ("grit", "歪み"),
            ]
        );
        let all: std::collections::HashSet<_> = FEELS.iter().map(|f| f.0).collect();
        assert_eq!(all.len(), N_AXES, "全部の軸が 1 回ずつ");
    }

    /// プリセットのマクロが持っていたつまみは、新しいつまみへ移る(両方にあると片方が効かない)
    #[test]
    fn a_new_knob_takes_the_param_from_other_macros() {
        let mut t = Track::new(TrackId::new(), "Lead", TrackKind::Midi);
        t.device = Some(Device::builtin("subtractive"));
        let target = |p: &str| MacroTarget {
            target: ParamPath::device(p),
            min: 0.0,
            max: 1.0,
            curve: 0.0,
        };
        t.macros.push(Macro {
            name: "フィルター".into(),
            value: 0.5,
            targets: vec![target("cutoff"), target("resonance")],
        });
        let (made, _) = table_knobs(&t, &[], &["brightness"]);
        let macros = add_knobs(&t, &made).unwrap();
        assert_eq!(macros[0].targets.len(), 1, "resonance だけが残る");
        assert_eq!(macros[1].name, "明るさ");
    }

    #[test]
    fn clap_params_are_guessed_by_name() {
        let mut t = Track::new(TrackId::new(), "Synth", TrackKind::Midi);
        t.device = Some(Device {
            source: PluginSource::Clap {
                plugin_id: "x".into(),
                state: None,
            },
            params: Default::default(),
        });
        let params = vec![
            (3, "Filter 1 Cutoff".to_owned(), 0.0, 1.0, 0.6),
            (9, "Amp Attack".to_owned(), 0.0, 1.0, 0.1),
        ];
        let ts = feel_targets(&t, &params);
        assert!(ts
            .iter()
            .any(|(k, x)| *k == "brightness" && x.target == ParamPath::device("clap:3")));
        assert!(ts
            .iter()
            .any(|(k, x)| *k == "attack" && x.target == ParamPath::device("clap:9")));
    }
}
