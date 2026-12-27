//! get_project の返り値(絞り込んだ曲の JSON)を作る。
//!
//! 曲の全体を複製して JSON にしてから削ると、ノートやプラグインの状態の多い曲で毎回重い。
//! 共有している曲を参照したまま、返すトラック・クリップ・ノートだけを 1 トラックずつ写して JSON にする。

use crate::server::{compact_note, GetProjectParams, ELIDED_CLAP_STATE};
use glaux_core::{
    Clip, ClipContent, Device, Effect, MasterBus, Note, PluginSource, Project, Track,
};
use serde_json::{json, Value};

/// 絞り込む tick の範囲 `[s, e)`
type Range = Option<(u64, u64)>;

/// 絞り込んだ曲と、その読み方(`note_fields`)。`version` はそのまま `project_version` に載せる
pub(crate) fn project_view(
    project: &Project,
    version: usize,
    p: &GetProjectParams,
) -> Result<Value, String> {
    let compact = match p.note_format.as_deref() {
        None | Some("full") => false,
        Some("compact") => true,
        Some(other) => return Err(format!("note_format は full / compact(got: {other})")),
    };
    let range: Range = match (p.start_tick, p.end_tick) {
        (None, None) => None,
        (s, e) => {
            let (s, e) = (s.unwrap_or(0), e.unwrap_or(u64::MAX));
            if e <= s {
                return Err("end_tick は start_tick より大きくすること".to_owned());
            }
            Some((s, e))
        }
    };

    // トラック以外(トラックは空の配列にしておき、下で 1 つずつ入れる)
    let mut v = serde_json::to_value(without_tracks(project)).map_err(|e| e.to_string())?;
    // 拍子: まとまり(省略時は既定値)・1 小節の tick・16 分の数を添える(AI が拍を数え間違えないように)
    if let Some(arr) = v.get_mut("time_sig_map").and_then(Value::as_array_mut) {
        for (e, sig) in arr.iter_mut().zip(&project.time_sig_map) {
            let len = glaux_core::PPQ * 4 * sig.num as u64 / sig.den.max(1) as u64;
            let m = glaux_core::meter::BarMeter::from_sig(sig, sig.tick.0, len);
            e["meter"] = json!(m.label());
            e["bar_ticks"] = json!(m.len);
            e["steps_16th"] = json!(m.steps());
        }
    }

    let mut tracks = Vec::new();
    for t in &project.tracks {
        let listed = |ids: &Vec<String>| ids.iter().any(|x| x == t.id.as_str());
        if !p.track_ids.as_ref().is_none_or(listed) {
            continue;
        }
        let clips: Vec<&Clip> = t.clips.iter().filter(|c| wanted(c, p, range)).collect();
        if p.clip_ids.is_some() && clips.is_empty() {
            continue;
        }
        tracks.push(track_view(t, &clips, p, range, compact)?);
    }
    v["tracks"] = Value::Array(tracks);

    let mut out = json!({ "project_version": version, "project": v });
    if compact {
        out["note_fields"] = json!(["id", "pos", "dur", "pitch", "vel", "extra?"]);
    }
    Ok(out)
}

fn wanted(c: &Clip, p: &GetProjectParams, range: Range) -> bool {
    p.clip_ids
        .as_ref()
        .is_none_or(|ids| ids.iter().any(|x| x == c.id.as_str()))
        && range.is_none_or(|(s, e)| c.start.0 < e && c.start.0 + c.length.0 > s)
}

fn track_view(
    t: &Track,
    clips: &[&Clip],
    p: &GetProjectParams,
    range: Range,
    compact: bool,
) -> Result<Value, String> {
    let head = without_clips(t, p.include_automation.unwrap_or(true));
    let mut v = serde_json::to_value(head).map_err(|e| e.to_string())?;
    let clips = clips
        .iter()
        .map(|c| clip_view(c, p.include_notes.unwrap_or(true), range, compact))
        .collect::<Result<Vec<_>, _>>()?;
    v["clips"] = Value::Array(clips);
    Ok(v)
}

fn clip_view(c: &Clip, include_notes: bool, range: Range, compact: bool) -> Result<Value, String> {
    let ClipContent::Midi {
        notes,
        looped,
        loop_len,
    } = &c.content
    else {
        return serde_json::to_value(c).map_err(|e| e.to_string());
    };
    // ループクリップは繰り返しの位置が分かりにくいので削らない
    let range = range.filter(|_| c.loop_len().is_none());
    let in_range = |n: &&Note| {
        range.is_none_or(|(s, e)| {
            let a = c.start.0 + n.pos.0;
            a < e && a + n.dur.0 > s
        })
    };
    let head = Clip {
        id: c.id.clone(),
        name: c.name.clone(),
        start: c.start,
        length: c.length,
        content: ClipContent::Midi {
            notes: vec![],
            looped: *looped,
            loop_len: *loop_len,
        },
    };
    let mut v = serde_json::to_value(head).map_err(|e| e.to_string())?;
    let count = notes.iter().filter(in_range).count();
    if count != notes.len() {
        v["notes_in_range"] = json!(true);
        v["note_count"] = json!(notes.len());
    }
    if include_notes {
        let notes = notes
            .iter()
            .filter(in_range)
            .map(|n| {
                let n = serde_json::to_value(n).map_err(|e| e.to_string())?;
                Ok(if compact { compact_note(&n) } else { n })
            })
            .collect::<Result<Vec<_>, String>>()?;
        v["notes"] = Value::Array(notes);
    } else {
        v["note_count"] = json!(count);
    }
    Ok(v)
}

/// CLAP プラグインの状態は巨大な不透明データなので、長さだけを見せる
fn elided(source: &PluginSource) -> PluginSource {
    match source {
        PluginSource::Clap { plugin_id, state } => PluginSource::Clap {
            plugin_id: plugin_id.clone(),
            state: state
                .as_ref()
                .map(|s| format!("{ELIDED_CLAP_STATE}{} 文字)", s.len())),
        },
        other => other.clone(),
    }
}

fn elided_effects(effects: &[Effect]) -> Vec<Effect> {
    effects
        .iter()
        .map(|e| Effect {
            id: e.id.clone(),
            source: elided(&e.source),
            bypass: e.bypass,
            params: e.params.clone(),
            ui: e.ui.clone(),
        })
        .collect()
}

// 欄を足したときに写し忘れるとコンパイルできないよう、すべての欄を並べて写す

fn without_tracks(p: &Project) -> Project {
    Project {
        format: p.format.clone(),
        version: p.version,
        ppq: p.ppq,
        meta: p.meta.clone(),
        tempo_map: p.tempo_map.clone(),
        time_sig_map: p.time_sig_map.clone(),
        tracks: vec![],
        master: MasterBus {
            volume_db: p.master.volume_db,
            effects: elided_effects(&p.master.effects),
            fx_links: p.master.fx_links.clone(),
            fx_io_pos: p.master.fx_io_pos,
            automation: p.master.automation.clone(),
        },
        assets: p.assets.clone(),
        sections: p.sections.clone(),
        plan_refs: p.plan_refs.clone(),
        made: p.made.clone(),
    }
}

fn without_clips(t: &Track, include_automation: bool) -> Track {
    Track {
        id: t.id.clone(),
        name: t.name.clone(),
        kind: t.kind,
        color: t.color.clone(),
        mute: t.mute,
        solo: t.solo,
        volume_db: t.volume_db,
        pan: t.pan,
        device: t.device.as_ref().map(|d| Device {
            source: elided(&d.source),
            params: d.params.clone(),
        }),
        effects: elided_effects(&t.effects),
        fx_links: t.fx_links.clone(),
        fx_io_pos: t.fx_io_pos,
        clips: vec![],
        automation: if include_automation {
            t.automation.clone()
        } else {
            vec![]
        },
        sends: t.sends.clone(),
        output: t.output.clone(),
        glide_ms: t.glide_ms,
        legato_ms: t.legato_ms,
        modulators: t.modulators.clone(),
        layers: t.layers.clone(),
        macros: t.macros.clone(),
        reference: t.reference,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glaux_core::{ClipId, FxId, NoteId, Tick, TrackId, TrackKind};

    /// 変える前の作り方(曲の全体を複製して絞り、JSON にしてから削る)。返る JSON が同じことを確かめる基準
    fn by_trimming_the_whole_json(shared: &Project, version: usize, p: &GetProjectParams) -> Value {
        let mut project = shared.clone();
        let compact = p.note_format.as_deref() == Some("compact");
        let range = match (p.start_tick, p.end_tick) {
            (None, None) => None,
            (s, e) => Some((s.unwrap_or(0), e.unwrap_or(u64::MAX))),
        };
        if let Some(ids) = &p.track_ids {
            project
                .tracks
                .retain(|t| ids.iter().any(|x| x == t.id.as_str()));
        }
        let mut trimmed: std::collections::HashMap<String, usize> = Default::default();
        if p.clip_ids.is_some() || range.is_some() {
            for t in &mut project.tracks {
                t.clips.retain(|c| {
                    let by_id = p
                        .clip_ids
                        .as_ref()
                        .is_none_or(|ids| ids.iter().any(|x| x == c.id.as_str()));
                    let by_range =
                        range.is_none_or(|(s, e)| c.start.0 < e && c.start.0 + c.length.0 > s);
                    by_id && by_range
                });
                if let Some((s, e)) = range {
                    for c in &mut t.clips {
                        let start = c.start.0;
                        let looped = c.loop_len().is_some();
                        let id = c.id.to_string();
                        if let Some(notes) = c.notes_mut() {
                            if looped {
                                continue;
                            }
                            let before = notes.len();
                            notes.retain(|n| {
                                let a = start + n.pos.0;
                                a < e && a + n.dur.0 > s
                            });
                            if notes.len() != before {
                                trimmed.insert(id, before);
                            }
                        }
                    }
                }
            }
            if p.clip_ids.is_some() {
                project.tracks.retain(|t| !t.clips.is_empty());
            }
        }
        let mut v = serde_json::to_value(&project).unwrap();
        for (e, sig) in v["time_sig_map"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .zip(&project.time_sig_map)
        {
            let len = glaux_core::PPQ * 4 * sig.num as u64 / sig.den.max(1) as u64;
            let m = glaux_core::meter::BarMeter::from_sig(sig, sig.tick.0, len);
            e["meter"] = json!(m.label());
            e["bar_ticks"] = json!(m.len);
            e["steps_16th"] = json!(m.steps());
        }
        let include_notes = p.include_notes.unwrap_or(true);
        let elide = |d: &mut Value| {
            if d.get("type").and_then(Value::as_str) != Some("clap") {
                return;
            }
            if let Some(state) = d.get_mut("state") {
                let len = state.as_str().map_or(0, str::len);
                *state = json!(format!("{ELIDED_CLAP_STATE}{len} 文字)"));
            }
        };
        v["master"]["effects"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .for_each(elide);
        for track in v["tracks"].as_array_mut().unwrap() {
            if let Some(d) = track.get_mut("device") {
                elide(d);
            }
            track["effects"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .for_each(elide);
            if !p.include_automation.unwrap_or(true) {
                track["automation"] = json!([]);
            }
            for clip in track["clips"].as_array_mut().unwrap() {
                let id = clip["id"].as_str().unwrap_or_default();
                if let Some(total) = trimmed.get(id) {
                    clip["notes_in_range"] = json!(true);
                    clip["note_count"] = json!(total);
                }
                if compact && include_notes {
                    if let Some(notes) = clip.get_mut("notes").and_then(Value::as_array_mut) {
                        for n in notes.iter_mut() {
                            *n = compact_note(n);
                        }
                    }
                }
                if !include_notes && clip["kind"] == "midi" {
                    let count = clip["notes"].as_array().map_or(0, Vec::len);
                    clip["note_count"] = json!(count);
                    clip["notes"] = json!([]);
                }
            }
        }
        let mut out = json!({ "project_version": version, "project": v });
        if compact {
            out["note_fields"] = json!(["id", "pos", "dur", "pitch", "vel", "extra?"]);
        }
        out
    }

    fn song() -> Project {
        let clap = |n: usize| PluginSource::Clap {
            plugin_id: "org.example.synth".into(),
            state: Some("s".repeat(n)),
        };
        let mut p = Project::new("曲");
        for k in 0..3u64 {
            let mut t = Track::new(TrackId::new(), format!("T{k}"), TrackKind::Midi);
            t.device = Some(Device {
                source: clap(5000 + k as usize),
                params: Default::default(),
            });
            let mut fx = Effect::builtin(FxId::new(), "eq");
            fx.ui.label = Some("こもり取り".into());
            t.effects.push(fx);
            t.effects.push(Effect {
                source: clap(77),
                ..Effect::builtin(FxId::new(), "eq")
            });
            t.automation = vec![serde_json::from_value(json!({
                "target": "track/volume_db",
                "points": [ { "tick": 0, "value": -3.3 }, { "tick": 960, "value": 0.1 } ]
            }))
            .unwrap()];
            for c in 0..3u64 {
                let mut clip =
                    Clip::new_midi(ClipId::new(), format!("C{c}"), Tick(c * 3840), Tick(3840));
                let notes: Vec<Note> = (0..8u64)
                    .map(|i| {
                        let mut n = json!({
                            "id": NoteId::new(), "pos": i * 480, "dur": 600,
                            "pitch": 60 + i, "vel": 90
                        });
                        if i % 3 == 0 {
                            n["articulation"] = json!("staccato");
                        }
                        serde_json::from_value(n).unwrap()
                    })
                    .collect();
                clip.content = ClipContent::Midi {
                    notes,
                    looped: c == 2,
                    loop_len: (c == 2).then_some(Tick(1920)),
                };
                t.clips.push(clip);
            }
            p.tracks.push(t);
        }
        let mut audio = Track::new(TrackId::new(), "Vox", TrackKind::Audio);
        audio.clips.push(Clip::new_audio(
            ClipId::new(),
            "take",
            Tick(960),
            Tick(5000),
            serde_json::from_value(json!(format!("sha256:{}", "ab".repeat(32)))).unwrap(),
        ));
        p.tracks.push(audio);
        p.tracks
            .push(Track::new(TrackId::new(), "Empty", TrackKind::Bus));
        p.master.effects.push(Effect {
            source: clap(1234),
            ..Effect::builtin(FxId::new(), "eq")
        });
        p
    }

    #[test]
    fn the_view_is_the_same_json_as_trimming_the_whole_project() {
        let song = song();
        let track = song.tracks[1].id.to_string();
        let clips = [
            song.tracks[0].clips[1].id.to_string(),
            song.tracks[2].clips[2].id.to_string(),
            song.tracks[3].clips[0].id.to_string(),
        ];
        let flags = [json!(null), json!(false)];
        let formats = [json!(null), json!("compact")];
        let mut checked = 0;
        for tracks in [json!(null), json!([track]), json!([])] {
            for clip_ids in [json!(null), json!(clips), json!([])] {
                for (s, e) in [
                    (json!(null), json!(null)),
                    (json!(1000), json!(4400)),
                    (json!(7000), json!(null)),
                    (json!(null), json!(100)),
                ] {
                    for k in 0..8 {
                        let args = json!({
                            "track_ids": tracks, "clip_ids": clip_ids,
                            "start_tick": s, "end_tick": e,
                            "include_notes": flags[k & 1],
                            "include_automation": flags[k >> 1 & 1],
                            "note_format": formats[k >> 2],
                        });
                        let p: GetProjectParams = serde_json::from_value(args.clone()).unwrap();
                        let got = project_view(&song, 7, &p).unwrap();
                        let want = by_trimming_the_whole_json(&song, 7, &p);
                        // 欄の並びまで同じ文字列になる
                        assert_eq!(got.to_string(), want.to_string(), "{args}");
                        checked += 1;
                    }
                }
            }
        }
        assert_eq!(checked, 3 * 3 * 4 * 8);
    }
}
