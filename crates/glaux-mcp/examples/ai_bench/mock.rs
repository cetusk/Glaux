//! 模擬の AI。外部の CLI を使わず、課題ごとに決まった手順で MCP の道具を呼ぶ。
//! 採点・計測・レポートが端から端まで動くことを、お金と時間をかけずに確かめるためのもの
//! (手本の作り方の 1 つであって、AI の点数の上限ではない)。

use super::meter::Client;
use super::scenarios::{EIGHTH, RIFF};
use anyhow::{bail, Context, Result};
use serde_json::{json, Value};

/// apply_commands を呼ぶ
async fn edit(ai: &Client, label: &str, commands: Value) -> Result<Value> {
    ai.call(
        "apply_commands",
        json!({ "commands": commands, "label": label }),
    )
    .await
}

fn effect(track: &str, id: &str, name: &str, params: Value) -> Value {
    json!({ "op": "add_effect", "track": track,
            "effect": { "id": id, "type": "builtin", "name": name, "params": params } })
}

/// 課題を解く
pub async fn solve(ai: &Client, id: &str) -> Result<()> {
    ai.call("get_project", json!({ "note_format": "compact" }))
        .await?;
    match id {
        "chords_pop" => {
            ai.call(
                "write_chords",
                json!({ "track_id": "trk_keys01", "chords": "C | G/B | Am7 | Fmaj7", "key": "C major", "style": "drop2" }),
            )
            .await?;
            ai.call("check_clashes", json!({})).await?;
        }
        "drums_groove" => {
            ai.call(
                "write_drums",
                json!({ "track_id": "trk_drum01", "bars": 4, "style": "pop", "fill": "toms", "fill_every": 4, "seed": 1 }),
            )
            .await?;
            ai.call("analyze_rhythm", json!({})).await?;
        }
        "bass_modal" => {
            ai.call(
                "write_bassline",
                json!({ "track_id": "trk_bass01", "chords": "Dm7 | G7 | Dm7 | C", "key": "D dorian",
                        "pattern": "x...x.5.x...7.5.", "approach": "scale", "range": "E1-G3" }),
            )
            .await?;
            ai.call("check_clashes", json!({})).await?;
        }
        "melody_arc" => {
            edit(
                ai,
                "メロディ",
                json!([{ "op": "add_clip", "track": "trk_lead01", "clip": {
                    "id": "clp_lead01", "name": "Melody", "start": 0, "length": 15360, "kind": "midi",
                    "notes": "1:1 1/4 G4 v88; 1:2 1/8 A4 v84; 1:2.5 1/8 B4 v90; 1:3 1/4. D5 v96; \
                              2:1 1/8 E5 v92; 2:1.5 1/8 D5 v86; 2:2 1/4 B4 v88; 2:3 1/4 E5 v98; 2:4 1/8 F#5 v100; \
                              3:1 1/4 G5 v110; 3:2 1/8 E5 v94; 3:2.5 1/8 D5 v88; 3:3 1/4. C5 v90; \
                              4:1 1/4 D5 v92; 4:2 1/8 C5 v84; 4:2.5 1/8 A4 v82; 4:3 1/4. D5 v90"
                } }]),
            )
            .await?;
            ai.call(
                "critique_melody",
                json!({ "track_id": "trk_lead01", "chords": "G | Em | C | D", "key": "G major" }),
            )
            .await?;
        }
        "sound_wobble" => {
            edit(
                ai,
                "ワブル向きの音源に",
                json!([
                    { "op": "set_device", "track": "trk_wobble1", "device": { "type": "builtin", "name": "subtractive",
                      "params": { "waveform": "saw", "cutoff": 500.0, "resonance": 0.35, "sustain": 1.0, "gain_db": -12.0 } } }
                ]),
            )
            .await?;
            ai.call(
                "write_wobble",
                json!({ "track_id": "trk_wobble1", "start": "1", "bars": 4,
                        "pattern": ["1/4", "1/8", "1/4", "1/8t"], "shape": "sine", "depths": { "cutoff": 0.6 } }),
            )
            .await?;
            ai.call("check_distortion", json!({ "track_id": "trk_wobble1" }))
                .await?;
        }
        "sound_industrial" => {
            edit(
                ai,
                "金属の打撃に",
                json!([
                    { "op": "set_device", "track": "trk_metal1", "device": { "type": "builtin", "name": "fm",
                      "params": { "ratio": 1.41, "index": 7.0, "index_decay": 0.09, "index_sustain": 0.15, "feedback": 0.45,
                                  "attack": 0.001, "decay": 0.22, "sustain": 0.0, "release": 0.06, "gain_db": -4.0 } } },
                    effect("trk_metal1", "fx_ring01", "ring_mod", json!({ "freq_hz": 87.0, "mix": 0.4 })),
                    effect("trk_metal1", "fx_reso01", "resonator",
                           json!({ "freq_hz": 140.0, "inharmonic": 0.9, "decay": 0.88, "damping_hz": 4000.0, "mix": 0.5 })),
                    effect("trk_metal1", "fx_dist01", "distortion",
                           json!({ "drive_db": 24.0, "low_cut": 90.0, "tone": 7000.0, "level_db": -5.0, "oversample": true }))
                ]),
            )
            .await?;
            ai.call(
                "check_distortion",
                json!({ "track_id": "trk_metal1", "genre": "industrial" }),
            )
            .await?;
        }
        "mix_repair" => {
            ai.call("critique_mix", json!({ "genre": "pop" })).await?;
            edit(
                ai,
                "音量を下げて低域を整理",
                json!([
                    { "op": "set_master_volume", "volume_db": 0.0 },
                    { "op": "set_track_prop", "id": "trk_kick01", "prop": "volume_db", "value": -5.0 },
                    { "op": "set_track_prop", "id": "trk_bass01", "prop": "volume_db", "value": -10.0 },
                    { "op": "set_track_prop", "id": "trk_pad001", "prop": "volume_db", "value": -16.0 },
                    { "op": "set_track_prop", "id": "trk_lead01", "prop": "volume_db", "value": -11.0 },
                    effect("trk_pad001", "fx_padeq1", "eq", json!({ "hp_freq": 260.0 })),
                    effect("trk_lead01", "fx_ledeq1", "eq", json!({ "hp_freq": 200.0 }))
                ]),
            )
            .await?;
            ai.call(
                "apply_recipe",
                json!({ "recipe": "kick_bass", "tracks": ["trk_bass01"], "kick": "trk_kick01" }),
            )
            .await?;
            ai.call("critique_mix", json!({ "genre": "pop" })).await?;
        }
        "arrange_extend" => {
            edit(
                ai,
                "パッドのトラック",
                json!([{ "op": "add_track", "track": { "id": "trk_newpad", "name": "Pad", "kind": "midi", "volume_db": -8.0,
                    "device": { "type": "builtin", "name": "subtractive", "params": { "waveform": "saw", "cutoff": 900.0,
                                "attack": 0.4, "sustain": 0.8, "release": 0.8, "gain_db": -14.0 } } } }]),
            )
            .await?;
            ai.call(
                "write_chords",
                json!({ "track_id": "trk_newpad", "chords": "Am | F | C | G", "repeat": 2, "style": "open",
                        "rhythm": "sustain", "name": "Pad" }),
            )
            .await?;
            ai.call(
                "shape_automation",
                json!({ "track_id": "trk_newpad", "target": "device/cutoff", "start": "1", "bars": 8,
                        "shape": "exp", "from": 700.0, "to": 4500.0 }),
            )
            .await?;
            ai.call("check_clashes", json!({})).await?;
        }
        "audio_prep_transcribe" => {
            ai.call(
                "edit_audio_clip",
                json!({ "clip_ids": ["clp_voice1"], "action": "spectral_edit", "mode": "attenuate",
                        "low_hz": 3500, "high_hz": 20000, "gain_db": 60 }),
            )
            .await?;
            ai.call(
                "edit_audio_clip",
                json!({ "clip_ids": ["clp_voice1"], "action": "gain_range", "gain_db": 24 }),
            )
            .await?;
            let r = ai
                .call(
                    "transcribe_audio",
                    json!({ "clip_id": "clp_voice1", "mode": "melody", "quantize_ticks": 240 }),
                )
                .await?;
            let track = r["track_id"].as_str().context("起こしたトラックが無い")?;
            ai.call("get_project", json!({ "track_ids": [track] }))
                .await?;
        }
        "custom_odd_meter" => {
            const LEN: u64 = EIGHTH * 7;
            let note = |pos: u64, pitch: u8, vel: u8| json!({ "pos": pos, "dur": EIGHTH / 2, "pitch": pitch, "vel": vel });
            let mut riff = Vec::new();
            let mut drums = Vec::new();
            for bar in 0..4u64 {
                for (pitch, i) in RIFF.iter().zip(0u64..) {
                    let pos = bar * LEN + i * EIGHTH;
                    let up = if bar == 3 { 2 } else { 0 };
                    let head = matches!(i, 0 | 2 | 4);
                    riff.push(note(pos, pitch + up, if head { 108 } else { 92 }));
                    drums.push(note(pos, 42, if head { 92 } else { 74 }));
                    if head {
                        drums.push(note(pos, 36, 112));
                    }
                }
            }
            let clip = |track: &str, name: &str, notes: Vec<Value>| {
                json!({ "op": "add_clip", "track": track,
                        "clip": { "name": name, "start": 0, "length": LEN * 4, "kind": "midi", "notes": notes } })
            };
            edit(
                ai,
                "7/8 のリフ",
                json!([
                    { "op": "set_time_sig", "events": [{ "tick": 0, "num": 7, "den": 8, "grouping": [2, 2, 3] }] },
                    { "op": "set_tempo", "events": [{ "tick": 0, "bpm": 132.0 }] },
                    clip("trk_riff01", "Riff", riff),
                    clip("trk_drum01", "Drums", drums),
                ]),
            )
            .await?;
        }
        _ => bail!("模擬の手順がありません: {id}"),
    }
    Ok(())
}
