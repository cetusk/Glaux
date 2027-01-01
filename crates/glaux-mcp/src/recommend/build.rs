//! 選んだ候補を、曲への編集(コマンドの列)にする。
//!
//! 曲の写しに 1 つずつ当てながら作り、途中で実際に鳴らして「音が出るか・割れないか」を確かめる。
//! どこかで失敗したら何も返さないので、曲が半端な状態になることはない(曲へ当てるのは呼び出し側で、1 つの Batch)。
//! プラグインは作ったスレッドから動かせないので、1 つのスレッドで呼び切ること。

use super::chain::{external_source, Slot};
use super::inventory::{Base, Make, BASES};
use super::{Candidate, Intent, Role, Source};
use crate::presets::{Preset, PresetEffect, PRESET_FORMAT, PRESET_VERSION};
use glaux_core::i18n::t;
use glaux_core::tr;
use glaux_core::{
    Command, Device, Effect, EffectUi, FxId, ParamMap, ParamValue, PluginSource, Project, Track,
    TrackId, TrackKind,
};
use glaux_engine::note_probe::{default_pitch, NoteProbe, ProbeNote};
use glaux_engine::perceptual::Axis;
use glaux_engine::shaping::{AxisMacro, Goal, Shaped};
use glaux_engine::SampleBank;
use std::path::Path;

/// 組み立ての注文
pub struct Order<'a> {
    /// 組み立てる先
    pub track: Track,
    /// `track` はまだ曲に無い(足す所から作る)
    pub is_new: bool,
    /// 仕上げに動かす聞こえ方
    pub goals: &'a [Goal],
    /// 大きなつまみ(set_character の基本の 8 つ)も作る
    pub knobs: bool,
    /// 曲のフォルダ(音声ファイルを読む)
    pub dir: &'a Path,
}

/// 組み立てた結果
pub struct Built {
    /// 順に当てる編集
    pub commands: Vec<Command>,
    /// 編集を当てた後のトラック
    pub track: Track,
    /// 足したエフェクト
    pub added: Vec<FxId>,
    pub notes: Vec<String>,
    /// 1 音鳴らしたときの山の大きさ(dBFS)。鳴らして確かめられないトラックでは None
    pub peak_db: Option<f64>,
    pub shaped: Option<Shaped>,
    pub knobs: Vec<AxisMacro>,
}

/// 曲の写しと、そこまでに当てた編集
struct Draft<'a> {
    project: Project,
    id: TrackId,
    dir: &'a Path,
    commands: Vec<Command>,
}

impl Draft<'_> {
    fn push(&mut self, c: Command) -> Result<(), String> {
        self.project.apply(&c).map_err(|e| e.to_string())?;
        self.commands.push(c);
        Ok(())
    }

    fn track(&self) -> Result<&Track, String> {
        self.project
            .track(&self.id)
            .ok_or_else(|| format!("トラックが見つかりません: {}", self.id))
    }

    /// 今の音を 1 音鳴らした山の大きさ
    fn peak(&self, pitch: u8) -> Result<f64, String> {
        let bank = SampleBank::for_offline(&self.project, self.dir);
        let note = ProbeNote::standard(pitch);
        let s = NoteProbe::new(&self.project, self.track()?, note, &bank)?.render(&[])?;
        let peak = s.l.iter().chain(&s.r).fold(0.0_f32, |m, x| m.max(x.abs()));
        if !peak.is_finite() {
            return Err("音が壊れた(無限大か非数)".to_owned());
        }
        Ok(f64::from(peak))
    }

    /// 音の出る高さを探す: (高さ, 山)。どの高さでも鳴らなければ None
    fn audible(&self, role: Option<Role>) -> Result<Option<(u8, f64)>, String> {
        let track = self.track()?;
        let has_notes = track.clips.iter().any(|c| match &c.content {
            glaux_core::ClipContent::Midi { notes, .. } => !notes.is_empty(),
            _ => false,
        });
        let usual = match role {
            _ if has_notes => default_pitch(track),
            Some(Role::Bass) => 40,
            Some(Role::Drums) => 36,
            _ => default_pitch(track),
        };
        let mut tries = vec![usual];
        // ドラムや効果音は、鳴る鍵盤が決まっていることがある
        tries.extend([36, 48, 60, 72].iter().filter(|p| **p != usual));
        for p in tries {
            let peak = self.peak(p)?;
            if peak >= SILENT {
                return Ok(Some((p, peak)));
            }
        }
        Ok(None)
    }
}

/// これより小さければ、音が出ていないとみなす(−60 dBFS)
const SILENT: f64 = 0.001;
/// 1 音の山の上限(−1 dBFS)。和音で弾く役割は、重なる分だけ低く見る(−5 dBFS)
const CEILING: f64 = 0.891;
const CEILING_CHORD: f64 = 0.562;

/// 候補を組み立てる。外部のエフェクトのせいで失敗したら、内蔵だけのつながりでもう一度試す
pub fn build(
    project: &Project,
    intent: &Intent,
    order: &Order,
    c: &Candidate,
) -> Result<Built, String> {
    let first = build_with(project, intent, order, c, &c.chain);
    if c.chain.iter().all(|s| s.external.is_none()) {
        return first;
    }
    first.or_else(|e| {
        let mut b = build_with(project, intent, order, c, &c.builtin_chain)?;
        b.notes.insert(
            0,
            tr!(
                "外部のエフェクトを使えなかったので、内蔵のものに替えた({e})",
                "Couldn't use the external effects, so built-in ones were used ({e})"
            ),
        );
        Ok(b)
    })
}

fn build_with(
    project: &Project,
    intent: &Intent,
    order: &Order,
    c: &Candidate,
    chain: &[Slot],
) -> Result<Built, String> {
    let id = order.track.id.clone();
    let mut d = Draft {
        project: project.clone(),
        id: id.clone(),
        dir: order.dir,
        commands: Vec::new(),
    };
    let mut notes = Vec::new();
    if order.is_new {
        d.push(Command::AddTrack {
            track: order.track.clone(),
            index: None,
        })?;
    }
    let midi = order.track.kind == TrackKind::Midi;
    let sound = sound_patch(project, intent, &c.source, &mut notes)?;
    // エフェクトだけなら、足す前の音と比べる(元から鳴らないトラックを「無音になった」と言わない)
    let before = match &sound {
        None if midi => d.audible(intent.role).ok().flatten(),
        _ => None,
    };
    if let Some(patch) = &sound {
        for cmd in crate::presets::apply_commands(d.track()?, patch) {
            d.push(cmd)?;
        }
    }
    let mut added = Vec::new();
    let effects = match &c.source {
        Source::FxPreset(p) => vec![(crate::fx_presets::to_effect(p), false)],
        _ => chain
            .iter()
            .map(|s| Ok((effect(s)?, s.purpose.is_spatial())))
            .collect::<Result<Vec<_>, String>>()?,
    };
    // 残響より前に入れるのは、つながりの中で先に残響が来ていない(残響を歪ませない)ときだけ
    let mut seen_space = false;
    for (e, spatial) in effects {
        seen_space |= spatial;
        let now = &d.track()?.effects;
        // 最後に割れ止めが置いてあれば、いつもその手前
        let limited = now.last().is_some_and(
            |e| matches!(&e.source, PluginSource::Builtin { name } if name == "limiter"),
        );
        let end = now.len() - usize::from(limited);
        let index = match now.iter().position(is_space) {
            Some(i) if !seen_space => i.min(end),
            _ => end,
        };
        added.push(e.id.clone());
        d.push(Command::AddEffect {
            track: id.clone(),
            effect: e,
            index: Some(index),
        })?;
    }
    check_plugins(&d.project, d.track()?)?;
    if !midi {
        let track = d.track()?.clone();
        return Ok(Built {
            commands: d.commands,
            track,
            added,
            notes,
            peak_db: None,
            shaped: None,
            knobs: vec![],
        });
    }

    // 鳴るか
    let heard = d.audible(intent.role)?;
    let pitch = match (heard, before, &sound) {
        (Some((p, _)), _, _) => p,
        (None, None, None) => {
            notes.push(
                t(
                    "このトラックは今も 1 音では鳴らないので、音は確かめていない",
                    "This track makes no sound on a single note, so the result wasn't checked",
                )
                .to_owned(),
            );
            default_pitch(d.track()?)
        }
        _ => return Err(t("鳴らしてみたが音が出ない", "It made no sound").to_owned()),
    };

    // 聞こえ方を合わせる
    let mut shaped = None;
    if !order.goals.is_empty() {
        let track = d.track()?.clone();
        let s =
            crate::shape_sound::plan(&d.project, &track, d.dir, order.goals, true, Some(pitch))?;
        if let Some(cmd) = crate::shape_sound::command(&track, &s, "") {
            match cmd {
                Command::Batch { commands, .. } => {
                    for c in commands {
                        d.push(c)?;
                    }
                }
                one => d.push(one)?,
            }
        }
        shaped = Some(s);
    }

    // 大きなつまみ
    let mut knobs = Vec::new();
    if order.knobs {
        knobs = add_knobs(&mut d, &mut notes)?;
    }

    // 割れないか。はみ出すなら、最後にリミッターを置く
    let mut peak = d.peak(pitch)?;
    let ceiling = if intent.role.is_some_and(Role::is_chordal) {
        CEILING_CHORD
    } else {
        CEILING
    };
    // エフェクトだけ足すときは、元の音より大きくなった分だけを見る(元から大きい音に、頼まれていない割れ止めを付けない)
    let ceiling = before.map_or(ceiling, |(_, was)| was.max(ceiling));
    if peak > ceiling {
        let mut e = Effect::builtin(FxId::new(), "limiter");
        e.params.insert("input_db".into(), ParamValue::Float(0.0));
        e.params
            .insert("ceiling_db".into(), ParamValue::Float(-1.5));
        added.push(e.id.clone());
        d.push(Command::AddEffect {
            track: id.clone(),
            effect: e,
            index: None,
        })?;
        notes.push(tr!(
            "大きく鳴る音なので({:.1} dBFS)、割れ止めのリミッターを最後に置いた",
            "It's a loud sound ({:.1} dBFS), so a limiter was added at the end",
            20.0 * peak.log10()
        ));
        peak = d.peak(pitch)?;
    }
    if peak > ceiling.max(1.0) {
        return Err(tr!(
            "音が割れる({:.1} dBFS)",
            "It clips ({:.1} dBFS)",
            20.0 * peak.log10()
        ));
    }
    let track = d.track()?.clone();
    Ok(Built {
        commands: d.commands,
        track,
        added,
        notes,
        peak_db: (peak > 0.0).then(|| (200.0 * peak.log10()).round() / 10.0),
        shaped,
        knobs,
    })
}

/// 空間を足すエフェクトか
fn is_space(e: &Effect) -> bool {
    matches!(&e.source, PluginSource::Builtin { name }
        if matches!(name.as_str(), "reverb" | "analog_reverb" | "convolution" | "delay" | "analog_delay" | "grain_delay"))
}

/// 使うプラグインが、入っていて、数の上限に収まるか
fn check_plugins(project: &Project, track: &Track) -> Result<(), String> {
    let sources = track
        .device
        .iter()
        .map(|d| &d.source)
        .chain(track.effects.iter().map(|e| &e.source));
    let ids: Vec<&String> = sources
        .filter_map(|s| match s {
            PluginSource::Clap { plugin_id, .. } => Some(plugin_id),
            _ => None,
        })
        .collect();
    for id in &ids {
        if glaux_engine::plugins::find(id).is_none() {
            return Err(tr!(
                "プラグインが見つからない: {id}",
                "Plugin not found: {id}"
            ));
        }
    }
    let max = glaux_engine::plugins::MAX_PLUGINS;
    let used = glaux_engine::plugins::project_plugins(project).len();
    if !ids.is_empty() && used > max {
        return Err(tr!(
            "同時に使えるプラグインは {max} 個まで(今の曲に足すと {used} 個)",
            "At most {max} plugins can run at once (this would make {used})"
        ));
    }
    Ok(())
}

/// 基本の 8 つのつまみ。測って作り、測れなければ決まった幅で作る
fn add_knobs(d: &mut Draft, notes: &mut Vec<String>) -> Result<Vec<AxisMacro>, String> {
    use crate::character::{self, BASIC, FEELS};
    let mut work = d.track()?.clone();
    // 前から同じ名前のつまみがあれば、それを残す
    let keys: Vec<&'static str> = FEELS[..BASIC]
        .iter()
        .filter(|(_, name, _)| !work.macros.iter().any(|m| m.name == *name))
        .map(|f| f.0)
        .collect();
    let mut measured = Vec::new();
    let knobs = match crate::shape_sound::calibrate_with_space(&d.project, &work, d.dir, &keys) {
        Ok((macros, missing, reverb)) => {
            if let Some(e) = reverb {
                d.push(Command::AddEffect {
                    track: work.id.clone(),
                    effect: e,
                    index: None,
                })?;
                work = d.track()?.clone();
            }
            if !missing.is_empty() {
                let name = |a: &Axis| t(a.info().name, a.info().en);
                let names: Vec<&str> = missing.iter().map(name).collect();
                notes.push(tr!(
                    "この音で動かせない「{}」のつまみは作っていない",
                    "No knob was made for {}: nothing in this sound can change it",
                    names.join(t("・", ", "))
                ));
            }
            let knobs = macros
                .iter()
                .map(|m| (m.axis.key(), m.targets.clone()))
                .collect();
            measured = macros;
            knobs
        }
        Err(e) => {
            notes.push(tr!(
                "測れなかったので、つまみは決まった幅で作った({e})",
                "Couldn't measure the sound, so the knobs use preset ranges ({e})"
            ));
            let params = crate::server::clap_params_of(&work);
            character::table_knobs(&work, &params, &keys).0
        }
    };
    let macros = character::add_knobs(&work, &knobs)?;
    glaux_core::check_macros(&macros)?;
    d.push(Command::SetTrackProp {
        id: work.id.clone(),
        prop: glaux_core::TrackProp::Macros(macros),
    })?;
    Ok(measured)
}

/// 音源ごとの音色(音源 + 元から付いているエフェクト)。エフェクトだけの候補なら None
fn sound_patch(
    project: &Project,
    intent: &Intent,
    source: &Source,
    notes: &mut Vec<String>,
) -> Result<Option<Preset>, String> {
    let patch = |device: Device, effects: Vec<PresetEffect>| Preset {
        format: PRESET_FORMAT.to_owned(),
        version: PRESET_VERSION,
        name: String::new(),
        description: None,
        device,
        effects,
        layers: vec![],
        macros: vec![],
        created: String::new(),
    };
    let device = |source: PluginSource| Device {
        source,
        params: ParamMap::new(),
    };
    Ok(Some(match source {
        Source::Effects | Source::FxPreset(_) => return Ok(None),
        Source::Base(i) => {
            let (device, effects) = base_patch(&BASES[*i], intent);
            let effects = effects
                .into_iter()
                .map(|e| PresetEffect {
                    source: e.source,
                    bypass: false,
                    params: e.params,
                })
                .collect();
            patch(device, effects)
        }
        Source::Preset(p) => {
            let mut p = Preset::clone(p);
            for e in &mut p.effects {
                // 別の曲で保存したときのサイドチェインの元は、この曲には無い
                let gone = match e.params.get("source") {
                    Some(ParamValue::Enum(id)) if !id.is_empty() => {
                        !project.tracks.iter().any(|t| t.id.as_str() == id)
                    }
                    _ => false,
                };
                if gone {
                    e.params.remove("source");
                    notes.push(
                        t(
                            "サイドチェインの元のトラックがこの曲に無いので外した。使うなら source を選び直す",
                            "The sidechain source track isn't in this song, so it was cleared. Pick a source to use it",
                        )
                        .to_owned(),
                    );
                }
            }
            p
        }
        Source::Sf2 {
            soundfont,
            bank,
            preset,
        } => patch(
            device(PluginSource::Sf2 {
                soundfont: soundfont.clone(),
                bank: *bank,
                preset: *preset,
            }),
            vec![],
        ),
        Source::Sfz(s) => patch(
            device(PluginSource::Sfz {
                instrument: s.clone(),
                cc: crate::sfz_packs::default_cc(s),
            }),
            vec![],
        ),
        Source::Plugin { id, preset, .. } => {
            let mut params = ParamMap::new();
            let state = match preset {
                Some((preset_id, name)) => {
                    let key = crate::clap_presets::PRESET_NAME_KEY.to_owned();
                    params.insert(key, ParamValue::Enum(name.clone()));
                    let state = glaux_engine::plugins::state_with_preset(id, None, preset_id)?;
                    Some(state)
                }
                None => None,
            };
            let source = PluginSource::Clap {
                plugin_id: id.clone(),
                state,
            };
            patch(Device { source, params }, vec![])
        }
    }))
}

/// 内蔵の音源の土台を、頼みの文の質感に寄せる
pub fn base_patch(b: &Base, intent: &Intent) -> (Device, Vec<Effect>) {
    match &b.make {
        Make::Design(role) => {
            let mut d = crate::design::read(&intent.text);
            d.role = *role;
            crate::design::patch(&d, &[0.0; crate::character::CLASSIC])
        }
        Make::Params(params) => {
            let mut d = Device::builtin(b.instrument);
            for (k, v) in *params {
                d.params.insert((*k).to_owned(), ParamValue::Float(*v));
            }
            (d, vec![])
        }
        Make::Model(model, params) => {
            let mut d = Device::builtin(b.instrument);
            d.params
                .insert("model".to_owned(), ParamValue::Enum((*model).to_owned()));
            for (k, v) in *params {
                d.params.insert((*k).to_owned(), ParamValue::Float(*v));
            }
            (d, vec![])
        }
    }
}

/// つながりの 1 つを、曲に入れるエフェクトにする
fn effect(s: &Slot) -> Result<Effect, String> {
    let Some(x) = &s.external else {
        let mut e = Effect::builtin(FxId::new(), &s.builtin.0);
        e.params = s.builtin.1.clone();
        return Ok(e);
    };
    let mut params = ParamMap::new();
    let state = match &x.preset {
        Some((id, name)) => {
            let key = crate::clap_presets::PRESET_NAME_KEY.to_owned();
            params.insert(key, ParamValue::Enum(name.clone()));
            Some(glaux_engine::plugins::state_with_preset(
                &x.plugin_id,
                None,
                id,
            )?)
        }
        None => None,
    };
    if x.amount < 1.0 {
        params.extend(amount_param(&x.plugin_id, x.amount));
    }
    Ok(Effect {
        id: FxId::new(),
        source: external_source(x, state),
        bypass: false,
        params,
        ui: EffectUi::default(),
    })
}

/// 効きの量のつまみ(Mix・Depth など)を探して、`amount`(0〜1)に合わせる
fn amount_param(plugin_id: &str, amount: f64) -> Option<(String, ParamValue)> {
    use glaux_engine::plugins::{is_public_param, param_infos, param_key};
    let infos = param_infos(plugin_id)?;
    ["mix", "dry/wet", "dry wet", "wet/dry", "depth", "wet"]
        .iter()
        .find_map(|name| {
            infos.iter().find(|p| {
                p.name.trim().eq_ignore_ascii_case(name)
                    && is_public_param(p)
                    && !p.stepped
                    && p.max > p.min
            })
        })
        .map(|p| {
            let v = p.min + (p.max - p.min) * amount;
            (param_key(p.id), ParamValue::Float(v))
        })
}
