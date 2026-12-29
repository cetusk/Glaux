//! 音声クリップ → MIDI クリップ(譜起こし)のコマンド組み立て。
//! 解析本体は単旋律が `glaux_engine::transcribe`(YIN)、和音が `glaux_ml`(basic-pitch)。
//! UI(Tauri)と MCP ツールが共用する。

use glaux_core::{Clip, ClipId, Command, Project, Track, TrackId, TrackKind};
use glaux_engine::transcribe::{
    to_clip_notes, to_clip_notes_poly, transcribe_mono, TranscribeOptions, TranscribedNote,
};

/// 譜起こしの方式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TranscribeMode {
    /// 単旋律(鼻歌・歌・単音)。YIN。しゃくれ・細切れ対策が効く
    #[default]
    Melody,
    /// 和音(ピアノ・ギター・伴奏入りの素材)。basic-pitch
    Poly,
}

impl TranscribeMode {
    pub fn parse(s: Option<&str>) -> Result<Self, String> {
        match s.unwrap_or("melody") {
            "melody" | "" => Ok(TranscribeMode::Melody),
            "poly" | "chords" => Ok(TranscribeMode::Poly),
            other => Err(format!("mode は melody か poly です: {other}")),
        }
    }
}
use std::path::Path;

pub struct Transcribed {
    pub commands: Vec<Command>,
    pub clip_id: ClipId,
    pub track_id: TrackId,
    pub note_count: usize,
    /// 新しく MIDI トラックを作ったか
    pub created_track: bool,
}

/// `clip_id`(音声クリップ)を譜起こしし、同じ位置・長さの MIDI クリップを置くコマンドを作る。
/// `dest_track` が None なら音声トラックの直後に MIDI トラックを新設する。
pub fn transcribe_clip_commands(
    project: &Project,
    project_dir: &Path,
    clip_id: &ClipId,
    dest_track: Option<&TrackId>,
    quantize_ticks: u64,
    opts: &TranscribeOptions,
    mode: TranscribeMode,
) -> Result<Transcribed, String> {
    let (src_index, src_clip) = project
        .tracks
        .iter()
        .enumerate()
        .find_map(|(i, t)| t.clips.iter().find(|c| &c.id == clip_id).map(|c| (i, c)))
        .ok_or_else(|| format!("クリップが見つかりません: {clip_id}"))?;
    let glaux_core::ClipContent::Audio { asset, .. } = &src_clip.content else {
        return Err(format!("{clip_id} は音声クリップではありません"));
    };
    let asset_meta = project
        .assets
        .get(asset)
        .ok_or_else(|| format!("アセットが見つかりません: {asset}"))?;
    let _job = glaux_engine::budget::heavy();
    let mut data = glaux_engine::load_wav_mono(&project_dir.join(&asset_meta.path))?;
    // ワープしたクリップは、聞こえるとおりの時刻にした波形を解析する(音程のずらしは最後に音符へ掛ける)
    let flat = flatten_warp(project, src_clip, &data, false).map(|(clip, heard)| {
        data = heard;
        clip
    });
    let src_clip = flat.as_ref().unwrap_or(src_clip);
    let glaux_core::ClipContent::Audio {
        offset_samples,
        stretch,
        reverse,
        pitch_semitones,
        ..
    } = &src_clip.content
    else {
        return Err(format!("{clip_id} は音声クリップではありません"));
    };
    // テンポ追従中の素材は元テンポ一定で tick に対応する(素材の秒 ⇔ tick が比例)
    let tempo = match stretch {
        glaux_core::Stretch::Follow { original_bpm } => {
            glaux_core::TempoMap::new(vec![glaux_core::TempoEvent {
                tick: glaux_core::Tick::ZERO,
                bpm: *original_bpm,
            }])
            .map_err(|e| e.to_string())?
        }
        glaux_core::Stretch::None => project.tempo_map.clone(),
    };
    // クリップが参照している範囲だけを解析する
    let secs = tempo.tick_to_seconds(src_clip.start + src_clip.length)
        - tempo.tick_to_seconds(src_clip.start);
    let from = (*offset_samples as usize).min(data.frames.len());
    let to = (from + (secs * data.sample_rate as f64) as usize).min(data.frames.len());
    data.frames = data.frames[from..to].to_vec();
    if *reverse {
        data.frames.reverse();
        // 素材の終わりより長いクリップの逆再生は、足りないぶん無音から始まる(10 分まで)
        let short = (secs * data.sample_rate as f64) as usize - (to - from);
        let lead = short.min((data.sample_rate * 600.0) as usize);
        if lead > 0 {
            data.frames.splice(0..0, std::iter::repeat_n(0.0, lead));
        }
    }

    // 聞こえている大きさで解析する(小さく録れた素材を持ち上げたときに、音の検出のしきい値に効くように)
    shape_level(&mut data, project, src_clip, secs);

    let mut clip_notes = match mode {
        TranscribeMode::Melody => {
            let notes = transcribe_mono(&data, opts);
            to_clip_notes(
                &notes,
                &tempo,
                src_clip.start,
                src_clip.length,
                quantize_ticks,
            )
        }
        TranscribeMode::Poly => {
            // 最短音長は明示されたときだけ使う(既定は basic-pitch の 128ms)
            let mut poly_opts = glaux_ml::PolyOptions::default();
            if opts.min_note_ms != TranscribeOptions::default().min_note_ms {
                poly_opts.min_note_secs = (opts.min_note_ms / 1000.0).max(0.05);
            }
            let notes: Vec<TranscribedNote> =
                glaux_ml::transcribe_poly(&data.frames, data.sample_rate, &poly_opts)
                    .map_err(|e| e.to_string())?
                    .into_iter()
                    .map(|n| TranscribedNote {
                        start_sec: n.start_sec,
                        end_sec: n.end_sec,
                        pitch: n.pitch,
                        vel: (n.amplitude * 127.0).round().clamp(1.0, 127.0) as u8,
                        reattack: false,
                    })
                    .collect();
            to_clip_notes_poly(
                &notes,
                &tempo,
                src_clip.start,
                src_clip.length,
                quantize_ticks,
            )
        }
    };
    // 音程をずらしたクリップは、聞こえている高さで書く(半音に丸める)
    let shift = pitch_semitones.round() as i32;
    clip_notes.retain_mut(|n| match u8::try_from(n.pitch as i32 + shift) {
        Ok(p) if p <= 127 => {
            n.pitch = p;
            true
        }
        _ => false,
    });
    let note_count = clip_notes.len();
    if note_count == 0 {
        return Err("音程のある音を検出できませんでした(音量が小さい、または無音)".to_owned());
    }

    let mut commands = Vec::new();
    let mut created_track = false;
    let track_id = match dest_track {
        Some(id) => {
            let t = project
                .track(id)
                .ok_or_else(|| format!("トラックが見つかりません: {id}"))?;
            if t.kind != TrackKind::Midi {
                return Err(format!("「{}」は MIDI トラックではありません", t.name));
            }
            id.clone()
        }
        None => {
            let id = TrackId::new();
            let src_name = &project.tracks[src_index].name;
            commands.push(Command::AddTrack {
                track: Track::new(id.clone(), format!("{src_name} MIDI"), TrackKind::Midi),
                index: Some(src_index + 1),
            });
            created_track = true;
            id
        }
    };
    let new_clip_id = ClipId::new();
    let mut clip = Clip::new_midi(
        new_clip_id.clone(),
        format!("{} (MIDI)", src_clip.name),
        src_clip.start,
        src_clip.length,
    );
    if let Some(n) = clip.notes_mut() {
        *n = clip_notes;
    }
    commands.push(Command::AddClip {
        track: track_id.clone(),
        clip,
    });
    Ok(Transcribed {
        commands,
        clip_id: new_clip_id,
        track_id,
        note_count,
        created_track,
    })
}

/// ワープしたクリップを、聞こえるとおりの時刻にした波形と、それを頭からそのまま鳴らすクリップに直す
/// (ワープしていなければ None)。逆再生・テンポ追従は波形に済ませてある。音程のずらしは `pitched` のときだけ済ませ、
/// そうでなければクリップに残す
pub(crate) fn flatten_warp(
    project: &Project,
    clip: &Clip,
    src: &glaux_dsp::SampleData,
    pitched: bool,
) -> Option<(Clip, glaux_dsp::SampleData)> {
    let mut flat = clip.clone();
    let mut render = clip.clone();
    if let (
        glaux_core::ClipContent::Audio {
            offset_samples,
            stretch,
            reverse,
            warp_markers,
            pitch_semitones: left,
            ..
        },
        glaux_core::ClipContent::Audio {
            pitch_semitones: done,
            ..
        },
    ) = (&mut flat.content, &mut render.content)
    {
        *offset_samples = 0;
        *stretch = glaux_core::Stretch::None;
        *reverse = false;
        warp_markers.clear();
        *(if pitched { left } else { done }) = 0.0;
    }
    let heard = glaux_engine::warped_clip_sound(project, &render, src)?;
    Some((flat, heard))
}

/// クリップの音量とフェードを、解析する波形に掛ける。`data` は聞こえる向きに並べたクリップの範囲で、
/// `secs` はクリップの長さ(素材の秒数。素材が先に終わるときは波形より長い)。
/// 音量 0 dB・フェード無しなら何も変えない
fn shape_level(data: &mut glaux_dsp::SampleData, project: &Project, clip: &Clip, secs: f64) {
    let glaux_core::ClipContent::Audio {
        gain_db,
        fade_in_ms,
        fade_out_ms,
        fade_in_curve,
        fade_out_curve,
        stretch,
        reverse,
        ..
    } = &clip.content
    else {
        return;
    };
    if *gain_db != 0.0 {
        let gain = glaux_engine::data::db_to_amp(*gain_db);
        data.frames.iter_mut().for_each(|v| *v *= gain);
    }
    if *fade_in_ms <= 0.0 && *fade_out_ms <= 0.0 {
        return;
    }
    let sr = data.sample_rate as f64;
    let total = if *reverse {
        data.frames.len()
    } else {
        (secs * sr) as usize
    };
    // フェードは曲の時間(ms)で決まる。テンポ追従中は、その間に読み進む素材の長さに直す
    let tm = &project.tempo_map;
    let (start, end) = (
        tm.tick_to_seconds(clip.start),
        tm.tick_to_seconds(clip.end()),
    );
    let material = |from: f64, to: f64| -> f64 {
        let ticks = tm.seconds_to_tick_f64(to) - tm.seconds_to_tick_f64(from);
        stretch.follow_seconds(ticks).unwrap_or(to - from) * sr
    };
    let fade_in = material(start, start + *fade_in_ms as f64 * 0.001) as usize;
    let fade_out = material((end - *fade_out_ms as f64 * 0.001).max(0.0), end) as usize;
    for (i, v) in data.frames.iter_mut().enumerate() {
        if i < fade_in {
            *v *= fade_in_curve.gain(i as f32 / fade_in as f32);
        }
        let left = total.saturating_sub(i);
        if left < fade_out {
            *v *= fade_out_curve.gain(left as f32 / fade_out as f32);
        }
    }
}

/// 音声クリップのピークを `target_db`(dBFS)にそろえるクリップの音量(dB)。
/// 測るのは今鳴る範囲(読み始め・長さ・テンポ追従・逆再生・音程のずらしを済ませた波形)で、今の音量とフェードは
/// 掛ける前。左右のある素材は大きい方のチャンネル。目標を超えないよう 0.01 dB 単位で切り捨てる
pub fn clip_normalize_gain(
    project: &Project,
    project_dir: &Path,
    clip_id: &ClipId,
    target_db: f32,
) -> Result<f32, String> {
    if !(-60.0..=0.0).contains(&target_db) {
        return Err(glaux_core::tr!(
            "そろえる音量は -60〜0 dBFS で指定してください: {target_db}",
            "The target level must be between -60 and 0 dBFS: {target_db}"
        ));
    }
    let clip = project
        .tracks
        .iter()
        .find_map(|t| t.clips.iter().find(|c| &c.id == clip_id))
        .ok_or_else(|| format!("クリップが見つかりません: {clip_id}"))?;
    let glaux_core::ClipContent::Audio { asset, .. } = &clip.content else {
        return Err(format!("{clip_id} は音声クリップではありません"));
    };
    let src = match glaux_engine::SampleBank::cached_sample(asset) {
        Some(d) => d,
        None => {
            let meta = project
                .assets
                .get(asset)
                .ok_or_else(|| format!("アセットが見つかりません: {asset}"))?;
            std::sync::Arc::new(glaux_engine::load_wav(&project_dir.join(&meta.path))?)
        }
    };
    let wave = glaux_engine::render_clip_wave(project, clip, &src)
        .ok_or_else(|| format!("{clip_id} は音声クリップではありません"))?;
    let frames = &wave.data.frames;
    let secs = project.tempo_map.tick_to_seconds(clip.start + clip.length)
        - project.tempo_map.tick_to_seconds(clip.start);
    let end = wave.offset + secs * wave.data.sample_rate as f64;
    let from = (wave.offset.max(0.0) as usize).min(frames.len());
    let to = (end.max(0.0).ceil() as usize).clamp(from, frames.len());
    let peak = match &wave.data.side {
        // L = M + S、R = M − S の大きい方 = |M| + |S|
        Some(side) => frames[from..to]
            .iter()
            .zip(&side[from.min(side.len())..])
            .fold(0.0f32, |p, (m, s)| p.max(m.abs() + s.abs())),
        None => frames[from..to].iter().fold(0.0f32, |p, m| p.max(m.abs())),
    };
    // -80 dBFS より小さければ無音とみなす(雑音を持ち上げるだけになる)
    if peak < 1e-4 {
        return Err(glaux_core::tr!(
            "「{}」の鳴る範囲に音がないので、音量をそろえられません",
            "\"{}\" is silent, so its level can't be normalized",
            clip.name
        ));
    }
    Ok(((target_db - 20.0 * peak.log10()) * 100.0).floor() / 100.0)
}

/// 音声クリップの素材の頭から終わりまでの波形ピーク(作業場で、素材の時刻で並ぶ拍・小節線に重ねる。
/// クリップの始まり・伸縮・ワープによらない)。大きさはクリップの音量を掛けた後
pub fn source_peaks(
    project: &Project,
    project_dir: &Path,
    clip_id: &ClipId,
    buckets: usize,
) -> Result<Vec<(f32, f32)>, String> {
    let clip = project
        .tracks
        .iter()
        .find_map(|t| t.clips.iter().find(|c| &c.id == clip_id))
        .ok_or_else(|| format!("クリップが見つかりません: {clip_id}"))?;
    let glaux_core::ClipContent::Audio { asset, gain_db, .. } = &clip.content else {
        return Err(format!("{clip_id} は音声クリップではありません"));
    };
    let meta = project
        .assets
        .get(asset)
        .ok_or_else(|| format!("アセットが見つかりません: {asset}"))?;
    let span = crate::peaks::Span::From {
        offset: 0,
        secs: meta.frames as f64 / meta.sample_rate.max(1) as f64,
    };
    let shape = crate::peaks::Shape {
        gain_db: *gain_db,
        ..Default::default()
    };
    let found = crate::peaks::peaks(project, project_dir, asset, span, shape, buckets)?;
    Ok(found.peaks.clone())
}

/// 音声クリップの波形ピーク(表示用)。クリップが参照している範囲を `buckets` 個に分ける。
/// クリップの音量を掛けた後の大きさ・逆再生なら裏返した並びで返す(1.0 を超えた所は画面が警告の色で見せる)。
pub fn clip_peaks(
    project: &Project,
    project_dir: &Path,
    clip_id: &ClipId,
    buckets: usize,
) -> Result<Vec<(f32, f32)>, String> {
    let clip = project
        .tracks
        .iter()
        .find_map(|t| t.clips.iter().find(|c| &c.id == clip_id))
        .ok_or_else(|| format!("クリップが見つかりません: {clip_id}"))?;
    let glaux_core::ClipContent::Audio {
        asset,
        offset_samples,
        gain_db,
        stretch,
        reverse,
        pitch_semitones,
        ..
    } = &clip.content
    else {
        return Err(format!("{clip_id} は音声クリップではありません"));
    };
    // ワープ中は、区切りの境目(tick で等間隔)がそれぞれ素材のどこに当たるかで描く。伸縮はしないので速い
    let sample_rate = project.assets.get(asset).map_or(0, |a| a.sample_rate) as f64;
    let tempo = &project.tempo_map;
    if let Some(curve) = clip
        .source_curve(tempo, sample_rate)
        .filter(|c| c.is_warped())
    {
        let step = clip.length.0 as f64 / buckets.max(1) as f64;
        let edges: Vec<f64> = (0..=buckets)
            .map(|b| curve.at(clip.natural_samples(tempo, sample_rate, b as f64 * step)))
            .collect();
        let shape = crate::peaks::Shape {
            gain_db: *gain_db,
            ..Default::default()
        };
        let span = crate::peaks::Span::Edges(&edges);
        let found = crate::peaks::peaks(project, project_dir, asset, span, shape, buckets)?;
        return Ok(found.peaks.clone());
    }
    // テンポ追従中は素材の秒数が tick に比例する(タイムライン上の見た目と一致)
    let secs = stretch
        .follow_seconds(clip.length.0 as f64)
        .unwrap_or_else(|| {
            project.tempo_map.tick_to_seconds(clip.start + clip.length)
                - project.tempo_map.tick_to_seconds(clip.start)
        });
    let span = crate::peaks::Span::From {
        offset: *offset_samples,
        secs,
    };
    let shape = crate::peaks::Shape {
        gain_db: *gain_db,
        reverse: *reverse,
        pitch_semitones: *pitch_semitones,
    };
    let found = crate::peaks::peaks(project, project_dir, asset, span, shape, buckets)?;
    Ok(found.peaks.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use glaux_core::{ClipContent, Tick};

    /// 和音(C4 E4 G4、1.2 秒)の WAV を置いた音声クリップを持つプロジェクト
    fn chord_project(dir: &Path) -> (Project, ClipId) {
        let sr = 44_100u32;
        let wav = dir.join("chord.wav");
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: sr,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut w = hound::WavWriter::create(&wav, spec).unwrap();
        for i in 0..(2 * sr) {
            let t = i as f32 / sr as f32;
            let mut x = 0.0;
            if t < 1.2 {
                for p in [60.0f32, 64.0, 67.0] {
                    let f0 = 440.0 * 2f32.powf((p - 69.0) / 12.0);
                    let env = (-t * 1.5).exp() * (1.0 - (-t * 400.0).exp());
                    for h in 1..=6 {
                        x += 0.2 * env * (std::f32::consts::TAU * f0 * h as f32 * t).sin()
                            / (h * h) as f32;
                    }
                }
            }
            w.write_sample((x * 20_000.0) as i16).unwrap();
        }
        w.finalize().unwrap();
        let imported = crate::assets::import_wav(dir, &wav).unwrap();
        let mut project = Project::new("t");
        let track = Track::new(TrackId::new(), "Piano", TrackKind::Audio);
        let tid = track.id.clone();
        project.tracks.push(track);
        let clip_id = ClipId::new();
        for c in crate::assets::audio_clip_commands(
            &project,
            &tid,
            &imported,
            clip_id.clone(),
            Tick(0),
            "chord",
        )
        .unwrap()
        {
            project.apply(&c).unwrap();
        }
        (project, clip_id)
    }

    #[test]
    fn poly_mode_keeps_chord_tones_overlapping() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut project, clip_id) = chord_project(tmp.path());
        let t = transcribe_clip_commands(
            &project,
            tmp.path(),
            &clip_id,
            None,
            240,
            &TranscribeOptions::default(),
            TranscribeMode::Poly,
        )
        .unwrap();
        for c in &t.commands {
            project.apply(c).unwrap();
        }
        let (_, clip) = project.clip(&t.clip_id).unwrap();
        let ClipContent::Midi { notes, .. } = &clip.content else {
            panic!("MIDI クリップのはず");
        };
        for p in [60, 64, 67] {
            let n = notes
                .iter()
                .find(|n| n.pitch == p)
                .unwrap_or_else(|| panic!("{p} が無い: {notes:?}"));
            assert_eq!(n.pos, Tick(0), "和音は同時に始まる");
            assert!(n.dur.0 >= 1920, "和音の音は重なったまま残る: {n:?}");
        }
    }

    /// 音声クリップの設定を変える
    fn edit_audio(project: &mut Project, id: &ClipId, f: impl FnOnce(&mut Clip)) {
        let mut clip = project.clip(id).unwrap().1.clone();
        f(&mut clip);
        project
            .apply(&Command::ReplaceClip {
                id: id.clone(),
                clip,
            })
            .unwrap();
    }

    #[test]
    fn normalizing_brings_the_heard_peak_to_the_target() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut project, id) = chord_project(tmp.path());
        // 逆再生・音程のずらし・頭を切った範囲でも、鳴る波形のピークが目標にそろう
        for (rev, semitones, offset) in [
            (false, 0.0, 0),
            (true, 0.0, 0),
            (true, 0.0, 22_050),
            (false, -5.0, 0),
        ] {
            edit_audio(&mut project, &id, |c| {
                if let ClipContent::Audio {
                    reverse,
                    pitch_semitones,
                    offset_samples,
                    gain_db,
                    ..
                } = &mut c.content
                {
                    *reverse = rev;
                    *pitch_semitones = semitones;
                    *offset_samples = offset;
                    *gain_db = 3.0; // 今の音量は結果に効かない
                }
            });
            let gain = clip_normalize_gain(&project, tmp.path(), &id, -1.0).unwrap();
            edit_audio(&mut project, &id, |c| {
                if let ClipContent::Audio { gain_db, .. } = &mut c.content {
                    *gain_db = gain;
                }
            });
            let bank = glaux_engine::SampleBank::load(&project, tmp.path());
            let data = glaux_engine::build_playback_data(&project, 44_100.0, &bank);
            let ev = &data.audio_events[0];
            let peak = ev.data.frames.iter().fold(0.0f32, |p, v| p.max(v.abs())) * ev.gain;
            let db = 20.0 * peak.log10();
            // 切り出しの範囲の外にもっと大きい音があることもあるので、範囲を絞らない版だけ等号で見る
            if offset == 0 {
                assert!((db + 1.0).abs() < 0.05, "{rev} {semitones}: {db} dB");
            } else {
                assert!(gain > 0.0 && db.is_finite());
            }
        }
    }

    #[test]
    fn normalizing_silence_and_bad_targets_fails() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut project, id) = chord_project(tmp.path());
        assert!(clip_normalize_gain(&project, tmp.path(), &id, 3.0).is_err());
        assert!(clip_normalize_gain(&project, tmp.path(), &id, f32::NAN).is_err());
        assert!(clip_normalize_gain(&project, tmp.path(), &ClipId::new(), -1.0).is_err());
        // 1.2 秒より後ろは無音
        edit_audio(&mut project, &id, |c| {
            if let ClipContent::Audio { offset_samples, .. } = &mut c.content {
                *offset_samples = 60_000;
            }
        });
        let e = clip_normalize_gain(&project, tmp.path(), &id, -1.0).unwrap_err();
        assert!(e.contains("音がない"), "{e}");
    }

    #[test]
    fn transcribing_follows_the_clip_pitch() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut project, id) = chord_project(tmp.path());
        edit_audio(&mut project, &id, |c| {
            if let ClipContent::Audio {
                pitch_semitones, ..
            } = &mut c.content
            {
                *pitch_semitones = 5.0;
            }
        });
        let t = transcribe_clip_commands(
            &project,
            tmp.path(),
            &id,
            None,
            240,
            &TranscribeOptions::default(),
            TranscribeMode::Poly,
        )
        .unwrap();
        for c in &t.commands {
            project.apply(c).unwrap();
        }
        let notes = project.clip(&t.clip_id).unwrap().1.notes().unwrap();
        for p in [65, 69, 72] {
            assert!(notes.iter().any(|n| n.pitch == p), "{p} が無い: {notes:?}");
        }
    }

    /// 単音(A4 → C5、0.6 秒ずつ)を `amp` の大きさで置いた音声クリップ
    fn melody_project(dir: &Path, amp: f32) -> (Project, ClipId) {
        let sr = 44_100u32;
        let wave: Vec<f32> = (0..sr * 2)
            .map(|i| {
                let t = i as f32 / sr as f32;
                let (f, on) = match t {
                    t if t < 0.6 => (440.0, t),
                    t if t < 1.2 => (523.25, t - 0.6),
                    _ => return 0.0,
                };
                let env = (on * 100.0).min(1.0) * ((0.6 - on) * 50.0).min(1.0);
                (1..=4)
                    .map(|h| (std::f32::consts::TAU * f * h as f32 * t).sin() / h as f32)
                    .sum::<f32>()
                    * env
                    * amp
            })
            .collect();
        let wav = dir.join("melody.wav");
        crate::stems::write_wav_ms(&wav, &wave, None, sr).unwrap();
        let imported = crate::assets::import_wav(dir, &wav).unwrap();
        let mut project = Project::new("t");
        let track = Track::new(TrackId::new(), "Voice", TrackKind::Audio);
        let (tid, id) = (track.id.clone(), ClipId::new());
        project.tracks.push(track);
        for c in crate::assets::audio_clip_commands(
            &project,
            &tid,
            &imported,
            id.clone(),
            Tick(0),
            "voice",
        )
        .unwrap()
        {
            project.apply(&c).unwrap();
        }
        (project, id)
    }

    fn melody_of(project: &Project, dir: &Path, id: &ClipId) -> Result<Vec<(u8, u8)>, String> {
        let opts = TranscribeOptions::default();
        let mode = TranscribeMode::Melody;
        let t = transcribe_clip_commands(project, dir, id, None, 240, &opts, mode)?;
        let mut p = project.clone();
        for c in &t.commands {
            p.apply(c).unwrap();
        }
        let notes = p.clip(&t.clip_id).unwrap().1.notes().unwrap();
        Ok(notes.iter().map(|n| (n.pitch, n.vel)).collect())
    }

    #[test]
    fn normalizing_a_quiet_clip_makes_it_detectable() {
        let tmp = tempfile::tempdir().unwrap();
        // ピーク約 −66 dBFS: そのままでは小さすぎて音とみなされない
        let (mut project, id) = melody_project(tmp.path(), 0.0003);
        assert!(melody_of(&project, tmp.path(), &id).is_err());
        let gain = clip_normalize_gain(&project, tmp.path(), &id, -1.0).unwrap();
        assert!(gain > 50.0);
        edit_audio(&mut project, &id, |c| {
            if let ClipContent::Audio { gain_db, .. } = &mut c.content {
                *gain_db = gain;
            }
        });
        let pitches: Vec<u8> = melody_of(&project, tmp.path(), &id)
            .unwrap()
            .iter()
            .map(|n| n.0)
            .collect();
        assert_eq!(pitches, [69, 72]);
    }

    #[test]
    fn fades_and_gain_shape_the_analyzed_wave() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut project, id) = melody_project(tmp.path(), 0.3);
        let shaped = |project: &Project| {
            let clip = project.clip(&id).unwrap().1.clone();
            let mut d = glaux_dsp::SampleData::mono(vec![0.5; 88_200], 44_100.0);
            shape_level(&mut d, project, &clip, 2.0);
            d.frames
        };
        // 0 dB・フェード無しは 1 ビットも変わらない
        assert!(shaped(&project)
            .iter()
            .all(|v| v.to_bits() == 0.5f32.to_bits()));
        for curve in [
            glaux_core::FadeCurve::Linear,
            glaux_core::FadeCurve::EqualPower,
            glaux_core::FadeCurve::Exponential,
            glaux_core::FadeCurve::SCurve,
        ] {
            edit_audio(&mut project, &id, |c| {
                if let ClipContent::Audio {
                    gain_db,
                    fade_in_ms,
                    fade_out_ms,
                    fade_in_curve,
                    fade_out_curve,
                    ..
                } = &mut c.content
                {
                    *gain_db = 6.0;
                    (*fade_in_ms, *fade_out_ms) = (500.0, 1_000.0);
                    (*fade_in_curve, *fade_out_curve) = (curve, curve);
                }
            });
            let y = shaped(&project);
            let g = 0.5 * 10f32.powf(6.0 / 20.0);
            assert_eq!(y[0], 0.0);
            assert!((y[11_025] - g * curve.gain(0.5)).abs() < 1e-3, "{curve:?}");
            assert!((y[30_000] - g).abs() < 1e-5);
            assert!((y[66_150] - g * curve.gain(0.5)).abs() < 1e-3, "{curve:?}");
        }
        // テンポ追従(素材は 60 BPM、曲は 120 BPM = 2 倍速)なら、フェードの間に読む素材も 2 倍
        edit_audio(&mut project, &id, |c| {
            if let ClipContent::Audio {
                stretch,
                fade_in_curve,
                fade_out_ms,
                ..
            } = &mut c.content
            {
                *fade_out_ms = 0.0;
                *stretch = glaux_core::Stretch::Follow { original_bpm: 60.0 };
                *fade_in_curve = glaux_core::FadeCurve::Linear;
            }
        });
        let g = 0.5 * 10f32.powf(6.0 / 20.0);
        assert!((shaped(&project)[22_050] - g * 0.5).abs() < 1e-3);
        // フェードインで小さくなった音は、弱いノートとして書く
        let (mut project, id) = melody_project(tmp.path(), 0.3);
        edit_audio(&mut project, &id, |c| {
            if let ClipContent::Audio {
                fade_in_ms,
                fade_in_curve,
                ..
            } = &mut c.content
            {
                *fade_in_ms = 2_000.0;
                *fade_in_curve = glaux_core::FadeCurve::Exponential;
            }
        });
        let v = melody_of(&project, tmp.path(), &id).unwrap();
        assert!(v[0].1 < v[1].1, "フェードインの頭の音は弱く書く: {v:?}");
    }

    #[test]
    fn source_peaks_ignore_where_the_clip_starts_but_follow_its_gain() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut project, id) = melody_project(tmp.path(), 0.3);
        // 素材は 2 秒で、1.2 秒までが音
        let top = |v: &[(f32, f32)]| v.iter().fold(0.0f32, |m, p| m.max(p.1));
        let whole = source_peaks(&project, tmp.path(), &id, 20).unwrap();
        assert!(
            top(&whole[..12]) > 0.3 && top(&whole[13..]) < 1e-3,
            "{whole:?}"
        );
        // 1.2 秒から先だけを使うクリップでも、素材の頭から描く(大きさはクリップの音量で変わる)
        edit_audio(&mut project, &id, |c| {
            if let ClipContent::Audio {
                offset_samples,
                gain_db,
                ..
            } = &mut c.content
            {
                *offset_samples = 52_920;
                *gain_db = -6.0;
            }
        });
        let cut = source_peaks(&project, tmp.path(), &id, 20).unwrap();
        let ratio = top(&cut[..12]) / top(&whole[..12]);
        assert!((ratio - 0.501).abs() < 0.01, "{ratio}");
        assert!(top(&clip_peaks(&project, tmp.path(), &id, 20).unwrap()) < 1e-3);
    }

    #[test]
    fn mode_parses() {
        assert_eq!(TranscribeMode::parse(None), Ok(TranscribeMode::Melody));
        assert_eq!(
            TranscribeMode::parse(Some("poly")),
            Ok(TranscribeMode::Poly)
        );
        assert!(TranscribeMode::parse(Some("drums")).is_err());
    }
}
