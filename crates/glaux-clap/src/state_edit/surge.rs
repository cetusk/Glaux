//! Surge XT の状態(と `.fxp` のパッチ)の中の XML。
//!
//! `<patch><parameters>` の下に、つまみ 1 つにつき 1 つの要素(`<a_filter1_cutoff type="2" value="…">`)がある。
//! `a_` / `b_` はシーン。配線は宛先のつまみの子の `<modrouting source="17" depth="-10.5" muted="0"
//! source_index="0"/>` で、`source` はソースの番号、`depth` は宛先のつまみの単位(カットオフなら半音)。
//! 全体のつまみ(FX など)への配線には、ソースのシーン `source_scene` が付く。

use super::generic::{scalar, XmlEdit};
use super::text::{self, XmlPath};
use super::{similar, snake, Args, Edited, Expect};
use roxmltree::{Document, Node};
use serde_json::{json, Map, Value};

/// ソースの番号順の名前(Surge が保存・OSC で使う名前)
const SOURCES: [&str; 41] = [
    "off",
    "vel",
    "keytrk",
    "pat",
    "at",
    "pb",
    "mw",
    "macro_1",
    "macro_2",
    "macro_3",
    "macro_4",
    "macro_5",
    "macro_6",
    "macro_7",
    "macro_8",
    "aeg",
    "feg",
    "vlfo_1",
    "vlfo_2",
    "vlfo_3",
    "vlfo_4",
    "vlfo_5",
    "vlfo_6",
    "slfo_1",
    "slfo_2",
    "slfo_3",
    "slfo_4",
    "slfo_5",
    "slfo_6",
    "timbre",
    "rel_vel",
    "rand_bi",
    "rand_uni",
    "alt_bi",
    "alt_uni",
    "breath",
    "expr",
    "sus",
    "lowest_key",
    "highest_key",
    "latest_key",
];

/// 小数のつまみの `type`。配線はこれにしか付けられない
const FLOAT: &str = "2";

pub(super) fn is_surge(d: &Document) -> bool {
    let root = d.root_element();
    root.tag_name().name() == "patch"
        && parameters(d).is_some_and(|p| {
            p.children()
                .any(|c| matches!(c.tag_name().name(), "scene_active" | "a_osc1_type"))
        })
}

fn parameters<'a, 'i>(d: &'a Document<'i>) -> Option<Node<'a, 'i>> {
    d.root_element()
        .children()
        .find(|n| n.tag_name().name() == "parameters")
}

fn param<'a, 'i>(d: &'a Document<'i>, name: &str) -> Option<Node<'a, 'i>> {
    parameters(d)?
        .children()
        .find(|n| n.is_element() && n.tag_name().name() == name)
}

fn value<'a>(d: &'a Document, name: &str) -> Option<&'a str> {
    param(d, name)?.attribute("value")
}

fn int(d: &Document, name: &str) -> Option<i64> {
    value(d, name)?.trim().parse::<f64>().ok().map(|v| v as i64)
}

/// 配線 1 本を見分けるもの
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Route {
    /// 宛先のつまみ(`a_filter1_cutoff`)
    param: String,
    source: usize,
    /// ソースの中の番号(式で作る LFO の出力など。ふつうは 0)
    index: i64,
    /// 全体のつまみへの配線のときの、ソースのシーン(0 = A)
    scene: Option<i64>,
}

impl Route {
    pub fn text(&self) -> String {
        format!("{} → {}", source_text(self.source), self.param)
    }

    fn node<'a, 'i>(&self, d: &'a Document<'i>) -> Option<Node<'a, 'i>> {
        let int = |n: &Node, k: &str| n.attribute(k).and_then(|v| v.trim().parse::<i64>().ok());
        param(d, &self.param)?.children().find(|n| {
            n.tag_name().name() == "modrouting"
                && int(n, "source") == Some(self.source as i64)
                && int(n, "source_index").unwrap_or(0) == self.index
                && self
                    .scene
                    .is_none_or(|s| int(n, "source_scene").unwrap_or(0) == s)
        })
    }

    /// この配線の量(無ければ None)
    pub fn depth_in(&self, d: &Document) -> Option<f64> {
        self.node(d)?.attribute("depth")?.trim().parse().ok()
    }
}

fn source_text(n: usize) -> String {
    SOURCES
        .get(n)
        .map_or_else(|| n.to_string(), |s| (*s).to_owned())
}

/// ソースの名前(`LFO 1`・`macro_1`・`filter_eg` など)か番号
fn source_number(s: &str) -> Result<usize, String> {
    let name = snake(s);
    let name = match name.as_str() {
        "velocity" => "vel",
        "keytrack" | "key_track" => "keytrk",
        "poly_aftertouch" => "pat",
        "aftertouch" | "channel_aftertouch" => "at",
        "pitch_bend" | "pitch_wheel" | "pitchbend" => "pb",
        "mod_wheel" | "modwheel" => "mw",
        "amp_eg" | "amp_env" | "env_1" => "aeg",
        "filter_eg" | "filter_env" | "env_2" => "feg",
        "release_velocity" => "rel_vel",
        "random" | "random_bipolar" => "rand_bi",
        "random_unipolar" => "rand_uni",
        "alternate" | "alternate_bipolar" => "alt_bi",
        "alternate_unipolar" => "alt_uni",
        "expression" => "expr",
        "sustain" | "sustain_pedal" => "sus",
        n => n,
    };
    // 番号の前の _ は無くてもよい。ただの LFO は声ごとの LFO
    let spaced = match name.find(|c: char| c.is_ascii_digit()) {
        Some(i) if i > 0 && !name[..i].ends_with('_') => format!("{}_{}", &name[..i], &name[i..]),
        _ => name.to_owned(),
    };
    let spaced = spaced
        .strip_prefix("lfo_")
        .or_else(|| spaced.strip_prefix("voice_lfo_"))
        .map(|n| format!("vlfo_{n}"))
        .or_else(|| {
            spaced
                .strip_prefix("scene_lfo_")
                .map(|n| format!("slfo_{n}"))
        })
        .unwrap_or(spaced);
    SOURCES
        .iter()
        .position(|x| *x == spaced)
        .or_else(|| name.parse().ok())
        .filter(|n| (1..SOURCES.len()).contains(n))
        .ok_or_else(|| {
            format!(
                "Surge XT のソース「{s}」が分かりません(使えるもの: {})",
                SOURCES[1..].join("・")
            )
        })
}

fn scene_letter(n: i64) -> &'static str {
    if n == 1 {
        "B"
    } else {
        "A"
    }
}

/// `scene` の指定(省略なら、いま選ばれているシーン)
fn scene_arg(d: &Document, a: &Args) -> Result<i64, String> {
    match a.str("scene")?.map(|s| s.trim().to_lowercase()).as_deref() {
        None => Ok(int(d, "scene_active").unwrap_or(0).clamp(0, 1)),
        Some("a") => Ok(0),
        Some("b") => Ok(1),
        Some(s) => Err(format!("scene は \"A\" か \"B\" です: {s}")),
    }
}

/// つまみの名前を決める(`filter1_cutoff` ならシーンの頭を付ける)
fn param_name(d: &Document, s: &str, scene: i64) -> Result<String, String> {
    // 大文字の混じる名前(volume_FX1)があるので、区別せずに探す
    let name = s.trim().replace(' ', "_");
    let scoped = format!("{}_{name}", if scene == 1 { "b" } else { "a" });
    let find = |want: &str| {
        parameters(d)?
            .children()
            .map(|n| n.tag_name().name())
            .find(|n| n.eq_ignore_ascii_case(want))
    };
    [scoped, name]
        .iter()
        .find_map(|n| find(n))
        .map(str::to_owned)
        .ok_or_else(|| {
            let all: Vec<&str> = parameters(d)
                .into_iter()
                .flat_map(|p| p.children())
                .map(|n| n.tag_name().name())
                .filter(|n| !n.starts_with(if scene == 1 { "a_" } else { "b_" }))
                .collect();
            format!(
                "Surge XT につまみ「{s}」がありません{}",
                similar(s, all.into_iter())
            )
        })
}

/// 宛先とソースから、配線を決める
fn route(d: &Document, a: &Args) -> Result<Route, String> {
    let scene = scene_arg(d, a)?;
    let param = param_name(d, a.need_str("destination")?, scene)?;
    let global = !param.starts_with("a_") && !param.starts_with("b_");
    let source = match a.get("source") {
        Some(Value::Number(n)) => source_number(&n.to_string())?,
        _ => source_number(a.need_str("source")?)?,
    };
    Ok(Route {
        param,
        source,
        index: a.num("source_index", 0.0, 63.0)?.unwrap_or(0.0) as i64,
        scene: global.then_some(scene),
    })
}

// ---- 調べる ----

/// 配線の一覧
fn routes(d: &Document) -> Vec<Value> {
    let mut out = Vec::new();
    for p in parameters(d).into_iter().flat_map(|p| p.children()) {
        let name = p.tag_name().name();
        for m in p.children().filter(|n| n.tag_name().name() == "modrouting") {
            let num = |k: &str| {
                m.attribute(k)
                    .and_then(|v| v.trim().parse::<f64>().ok())
                    .unwrap_or(0.0)
            };
            let scene = match name.get(..2) {
                Some("a_") => "A".to_owned(),
                Some("b_") => "B".to_owned(),
                _ => format!("global({})", scene_letter(num("source_scene") as i64)),
            };
            let mut v = json!({
                "scene": scene,
                "source": source_text(num("source") as usize),
                "destination": name,
                "depth": num("depth"),
            });
            if num("muted") != 0.0 {
                v["muted"] = json!(true);
            }
            if num("source_index") != 0.0 {
                v["source_index"] = json!(num("source_index") as i64);
            }
            out.push(v);
        }
    }
    out
}

fn short_param(n: Node) -> Value {
    let mut v = json!({ "name": n.tag_name().name(), "value": n.attribute("value") });
    for (k, x) in n
        .attributes()
        .filter(|a| !matches!(a.name(), "type" | "value") && a.value() != "0")
        .map(|a| (a.name(), a.value()))
    {
        v[k] = json!(x);
    }
    v
}

pub(super) fn inspect(d: &Document, filter: Option<&str>) -> Value {
    let meta = d
        .root_element()
        .children()
        .find(|n| n.tag_name().name() == "meta");
    let mut out = json!({
        "format": "surge_xt",
        "preset": meta.and_then(|m| m.attribute("name")),
        "revision": d.root_element().attribute("revision"),
        "scene_active": scene_letter(int(d, "scene_active").unwrap_or(0)),
    });
    let all = routes(d);
    if let Some(f) = filter.map(snake) {
        const MAX: usize = 80;
        let hits: Vec<Node> = parameters(d)
            .into_iter()
            .flat_map(|p| p.children())
            .filter(|n| n.is_element() && n.tag_name().name().to_lowercase().contains(&f))
            .collect();
        out["params_matched"] = json!(hits.len());
        out["params"] = hits.into_iter().take(MAX).map(short_param).collect();
        out["modulations"] = all
            .into_iter()
            .filter(|m| {
                ["source", "destination"].iter().any(|k| {
                    m[*k]
                        .as_str()
                        .is_some_and(|s| s.to_lowercase().contains(&f))
                })
            })
            .collect();
        return out;
    }
    // シーンは、1 つだけ鳴らす設定なら選ばれている方だけ
    let mode = int(d, "scenemode").unwrap_or(0);
    let modes = ["single", "key_split", "dual", "channel_split"];
    out["scene_mode"] = json!(modes.get(mode as usize));
    let active = int(d, "scene_active").unwrap_or(0);
    let num = |name: String| value(d, &name).and_then(|v| v.trim().parse::<f64>().ok());
    out["scenes"] = [(0, "a"), (1, "b")]
        .into_iter()
        .filter(|(n, _)| mode != 0 || *n == active)
        .map(|(n, s)| {
            json!({
                "scene": scene_letter(n),
                "oscillators": (1..=3).map(|i| {
                    let t = int(d, &format!("{s}_osc{i}_type"));
                    let mut o = json!({
                        "osc": i,
                        "type": named(&OSC_TYPES, t),
                        "level": num(format!("{s}_level_o{i}")),
                        "muted": int(d, &format!("{s}_mute_o{i}")) == Some(1),
                    });
                    // ウェーブテーブルの名前は、オシレーターの追加の設定にある
                    if let Some(w) = wavetable_name(d, n, i - 1) {
                        o["wavetable"] = json!(w);
                    }
                    o
                }).collect::<Vec<_>>(),
                "filters": (1..=2).map(|i| json!({
                    "filter": i,
                    "type": named(&FILTER_TYPES, int(d, &format!("{s}_filter{i}_type"))),
                    "cutoff": num(format!("{s}_filter{i}_cutoff")),
                    "resonance": num(format!("{s}_filter{i}_resonance")),
                })).collect::<Vec<_>>(),
            })
        })
        .collect();
    out["fx"] = (1..=16)
        .filter_map(|i| {
            let t = int(d, &format!("fx{i}_type")).filter(|t| *t > 0)?;
            Some(json!({ "slot": i, "type": named(&FX_TYPES, Some(t)) }))
        })
        .collect();
    out["modulations"] = json!(all);
    out
}

fn wavetable_name(d: &Document, scene: i64, osc: i64) -> Option<String> {
    d.root_element()
        .children()
        .find(|n| n.tag_name().name() == "extraoscdata")?
        .children()
        .find(|n| {
            n.attribute("scene").and_then(|v| v.parse().ok()) == Some(scene)
                && n.attribute("osc").and_then(|v| v.parse().ok()) == Some(osc)
        })?
        .attribute("wavetable_display_name")
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// 種類の番号 → 名前(知らない番号なら番号のまま)
fn named(names: &[&str], n: Option<i64>) -> Value {
    let name = n.and_then(|n| names.get(usize::try_from(n).ok()?));
    name.map_or_else(|| json!(n), |s| json!(s))
}

// 種類の番号順の名前(Surge XT 1.3.4 の画面の表示。実物での試験で確かめている)
pub(super) const OSC_TYPES: [&str; 12] = [
    "Classic",
    "Sine",
    "Wavetable",
    "S&H Noise",
    "Audio In",
    "FM3",
    "FM2",
    "Window",
    "Modern",
    "String",
    "Twist",
    "Alias",
];
pub(super) const FILTER_TYPES: [&str; 34] = [
    "Off",
    "LP 12 dB",
    "LP 24 dB",
    "LP Legacy Ladder",
    "HP 12 dB",
    "HP 24 dB",
    "BP 12 dB",
    "N 12 dB",
    "FX Comb +",
    "FX Sample & Hold",
    "LP Vintage Ladder",
    "LP OB-Xd 12 dB",
    "LP OB-Xd 24 dB",
    "LP K35",
    "HP K35",
    "LP Diode Ladder",
    "LP Cutoff Warp",
    "HP Cutoff Warp",
    "N Cutoff Warp",
    "BP Cutoff Warp",
    "HP OB-Xd 12 dB",
    "N OB-Xd 12 dB",
    "BP OB-Xd 12 dB",
    "BP 24 dB",
    "N 24 dB",
    "FX Comb -",
    "FX Allpass",
    "FX Cutoff Warp AP",
    "LP Res Warp",
    "HP Res Warp",
    "N Res Warp",
    "BP Res Warp",
    "FX Res Warp AP",
    "MULTI Tri-pole",
];
pub(super) const FX_TYPES: [&str; 30] = [
    "Off",
    "Delay",
    "Reverb 1",
    "Phaser",
    "Rotary",
    "Distortion",
    "EQ",
    "Freq Shift",
    "Conditioner",
    "Chorus",
    "Vocoder",
    "Reverb 2",
    "Flanger",
    "Ring Mod",
    "Airwindows",
    "Neuron",
    "Graphic EQ",
    "Resonator",
    "CHOW",
    "Exciter",
    "Ensemble",
    "Combulator",
    "Nimbus",
    "Tape",
    "Treemonster",
    "Waveshaper",
    "Mid-Side Tool",
    "Spring Reverb",
    "Bonsai",
    "Audio In",
];

// ---- 書き換える ----

pub(super) fn set_modulation(
    text: &str,
    d: &Document,
    params: &Map<String, Value>,
) -> Result<Edited, String> {
    let known = [
        "scene",
        "source",
        "destination",
        "depth",
        "muted",
        "source_index",
    ];
    if params.contains_key("amount") {
        return Err(
            "Surge XT の量は depth(宛先のつまみの単位。カットオフなら半音、0〜1 のつまみなら 0〜1)で指定してください"
                .into(),
        );
    }
    let a = Args::new(params, &known)?;
    let route = route(d, &a)?;
    let muted = a.flag("muted")?;
    let target = param(d, &route.param).ok_or("宛先のつまみがありません")?;
    if target.attribute("type").is_some_and(|t| t != FLOAT) {
        return Err(format!(
            "{} は段のあるつまみなので、モジュレーションをつなげません",
            route.param
        ));
    }
    let old = route.node(d);
    let depth = match a.num("depth", -1e6, 1e6)? {
        Some(x) => x,
        None => route
            .depth_in(d)
            .ok_or("params に depth を指定してください(宛先のつまみの単位。カットオフなら半音)")?,
    };
    let next = match old {
        Some(n) => {
            let t = text::set_attr(text, n, "depth", &depth.to_string())?;
            match muted {
                None => t,
                Some(m) => {
                    let d = Document::parse(&t).map_err(|e| e.to_string())?;
                    let n = route.node(&d).ok_or("配線が見つかりません")?;
                    text::set_attr(&t, n, "muted", if m { "1" } else { "0" })?
                }
            }
        }
        None => {
            let scene = route
                .scene
                .map(|s| format!(" source_scene=\"{s}\""))
                .unwrap_or_default();
            let child = format!(
                "<modrouting source=\"{}\" depth=\"{depth}\" muted=\"{}\" source_index=\"{}\"{scene} />",
                route.source,
                u8::from(muted.unwrap_or(false)),
                route.index,
            );
            text::add_child(text, target, &child)?
        }
    };
    let summary = json!({ "changed": [{
        "at": route.text(), "from": route.depth_in(d), "to": depth
    }] });
    Ok(Edited {
        text: next,
        summary,
        notes: notes(d, &route),
        expects: vec![Expect::Surge {
            route,
            depth: Some(depth),
        }],
    })
}

/// つないでも聞こえないかもしれないこと
fn notes(d: &Document, route: &Route) -> Vec<String> {
    let mut out = Vec::new();
    let mode = int(d, "scenemode").unwrap_or(0);
    let active = int(d, "scene_active").unwrap_or(0);
    let scene = i64::from(route.param.starts_with("b_"));
    if route.scene.is_none() && mode == 0 && scene != active {
        out.push(format!(
            "いま鳴るのはシーン {} だけです(シーン {} への配線は聞こえません)",
            scene_letter(active),
            scene_letter(scene)
        ));
    }
    let filter = route.param.get(2..).and_then(|p| {
        let n = p.strip_prefix("filter")?.get(..1)?;
        p.contains("_cutoff").then_some(n)
    });
    if let Some(n) = filter {
        let key = format!("{}_filter{n}_type", &route.param[..1]);
        if int(d, &key) == Some(0) {
            out.push(format!(
                "フィルター {n} は Off です(patch で {key} を変えると効きます)"
            ));
        }
    }
    out
}

pub(super) fn remove_modulation(
    text: &str,
    d: &Document,
    params: &Map<String, Value>,
) -> Result<Edited, String> {
    let a = Args::new(params, &["scene", "source", "destination", "source_index"])?;
    let route = route(d, &a)?;
    let node = route.node(d).ok_or_else(|| {
        format!(
            "その配線はありません: {}(inspect の modulations を見てください)",
            route.text()
        )
    })?;
    let summary = json!({ "changed": [{
        "at": route.text(), "from": route.depth_in(d), "to": null
    }] });
    Ok(Edited {
        text: text::remove_node(text, node),
        summary,
        notes: vec![],
        expects: vec![Expect::Surge { route, depth: None }],
    })
}

/// つまみの名前だけなら値を、`名前@temposync` なら属性を、`/` を含むなら XML の場所として書き換える
pub(super) fn patch(
    text: &str,
    d: &Document,
    params: &Map<String, Value>,
) -> Result<Edited, String> {
    let a = Args::new(params, &["set", "scene"])?;
    let scene = scene_arg(d, &a)?;
    let mut e = XmlEdit::new(text);
    for (k, v) in a.set()? {
        let want = scalar(k, v)?;
        if k.contains(['/', '[']) {
            XmlPath::parse(k)?;
            e.set(k, &want)?;
            continue;
        }
        let (name, attr) = k.split_once('@').unwrap_or((k, "value"));
        let name = param_name(d, name, scene)?;
        if attr == "value" && want.trim().parse::<f64>().is_err() {
            return Err(format!("{k} は数で指定してください: {want}"));
        }
        e.set(&format!("parameters/{name}@{attr}"), &want)?;
    }
    Ok(e.finish())
}
