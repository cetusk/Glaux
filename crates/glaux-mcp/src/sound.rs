//! 音色の解析・比較の対象になる「音」を用意する(UI と MCP で共用)。
//!
//! 対象は 3 種類:
//! - 音声クリップ(クリップが参照している範囲。テンポ追従中も素材の範囲を正しく切り出す)
//! - 音声ファイル(WAV / MP3 / FLAC / OGG / M4A)
//! - トラックの音源で鳴らした 1 音(`render_track_note`。CLAP プラグインも鳴る)

use glaux_core::{ClipContent, ClipId, Project, TrackId};
use std::path::{Path, PathBuf};

/// 解析・比較の対象。
#[derive(Clone, Debug)]
pub enum SoundSource {
    Clip(ClipId),
    File(PathBuf),
    TrackNote {
        track: TrackId,
        pitch: u8,
        velocity: u8,
        seconds: f64,
    },
}

/// 読み込んだ音(モノラル)。
pub struct LoadedSound {
    pub frames: Vec<f32>,
    pub sample_rate: f32,
    /// 何の音か(表示用)
    pub label: String,
}

/// 音声ファイルをステレオ 48kHz(インターリーブ)で読む(参照曲用)。
/// モノラルは左右に複製、3ch 以上は最初の 2ch。48kHz 以外は 4 点補間で変換する
pub fn load_stereo_48k(path: &Path) -> Result<Vec<f32>, String> {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let (inter, ch, sr) = if ext == "wav" {
        let mut r = hound::WavReader::open(path)
            .map_err(|e| format!("読み込めません({}): {e}", path.display()))?;
        let spec = r.spec();
        let data: Vec<f32> = match spec.sample_format {
            hound::SampleFormat::Float => r.samples::<f32>().filter_map(Result::ok).collect(),
            hound::SampleFormat::Int => {
                let scale = 1.0 / (1u64 << (spec.bits_per_sample.max(1) - 1)) as f32;
                r.samples::<i32>()
                    .filter_map(Result::ok)
                    .map(|v| v as f32 * scale)
                    .collect()
            }
        };
        (data, spec.channels, spec.sample_rate)
    } else {
        let bytes =
            std::fs::read(path).map_err(|e| format!("読み込めません({}): {e}", path.display()))?;
        crate::assets::decode_audio(bytes, &ext)?
    };
    let ch = ch.max(1) as usize;
    let (l, r): (Vec<f32>, Vec<f32>) = inter
        .chunks(ch)
        .map(|c| (c[0], *c.get(1).unwrap_or(&c[0])))
        .unzip();
    if l.is_empty() {
        return Err(format!("音が入っていません: {}", path.display()));
    }
    Ok(to_stereo_48k(&l, &r, sr as f64))
}

/// 左右の波形を 48kHz のインターリーブにする
fn to_stereo_48k(l: &[f32], r: &[f32], sample_rate: f64) -> Vec<f32> {
    let step = sample_rate / RENDER_RATE;
    // 補間は次のサンプルまで読むので、最後の 1 つの手前まで
    let n = ((l.len().saturating_sub(1)) as f64 / step) as usize;
    let mut out = Vec::with_capacity(n * 2);
    for k in 0..n {
        let pos = k as f64 * step;
        let i = pos as usize;
        let t = (pos - i as f64) as f32;
        out.push(glaux_dsp::hermite(l, i, t));
        out.push(glaux_dsp::hermite(r, i, t));
    }
    out
}

/// 参考曲を 48kHz ステレオ(インターリーブ)で読む。音声クリップならクリップが参照している範囲
pub fn load_stereo_source(
    project: &Project,
    dir: &Path,
    source: &SoundSource,
) -> Result<Vec<f32>, String> {
    match source {
        SoundSource::File(p) => load_stereo_48k(p),
        SoundSource::Clip(clip_id) => {
            let clip = project
                .tracks
                .iter()
                .find_map(|t| t.clips.iter().find(|c| &c.id == clip_id))
                .ok_or_else(|| format!("クリップが見つかりません: {clip_id}"))?;
            let ClipContent::Audio {
                asset,
                offset_samples,
                stretch,
                reverse,
                pitch_semitones,
                stretch_quality,
                ..
            } = &clip.content
            else {
                return Err(format!("{clip_id} は音声クリップではありません"));
            };
            let meta = project
                .assets
                .get(asset)
                .ok_or_else(|| format!("アセットが見つかりません: {asset}"))?;
            if !clip.warp_markers().is_empty() {
                // ワープしたクリップは、聞こえるとおりの時刻にした音
                let src = glaux_engine::load_wav(&dir.join(&meta.path))?;
                if let Some((_, heard)) = crate::transcribe::flatten_warp(project, clip, &src, true)
                {
                    let (l, r) = heard.left_right();
                    return Ok(to_stereo_48k(&l, &r, heard.sample_rate as f64));
                }
            }
            let all = load_stereo_48k(&dir.join(&meta.path))?;
            let secs = stretch
                .follow_seconds(clip.length.0 as f64)
                .unwrap_or_else(|| {
                    project.tempo_map.tick_to_seconds(clip.start + clip.length)
                        - project.tempo_map.tick_to_seconds(clip.start)
                });
            let from =
                (*offset_samples as f64 * RENDER_RATE / meta.sample_rate.max(1) as f64) as usize;
            let from = (from * 2).min(all.len());
            let to = (from + (secs * RENDER_RATE) as usize * 2).min(all.len());
            if !reverse && *pitch_semitones == 0.0 {
                return Ok(all[from..to].to_vec());
            }
            // 逆再生・音程のずらしを済ませた音にする(左右の定位を保つため M と S で)
            let (m, s): (Vec<f32>, Vec<f32>) = all[from..to]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|[l, r]| ((l + r) * 0.5, (l - r) * 0.5))
                .unzip();
            let done = glaux_engine::reverse_and_shift(
                vec![m, s],
                RENDER_RATE as f32,
                *reverse,
                *pitch_semitones,
                *stretch_quality,
            );
            Ok(done[0]
                .iter()
                .zip(&done[1])
                .flat_map(|(m, s)| [m + s, m - s])
                .collect())
        }
        SoundSource::TrackNote { .. } => {
            Err("参考曲には音声クリップか音声ファイルを指定してください".to_owned())
        }
    }
}

/// 試し鳴らしのサンプルレート
pub const RENDER_RATE: f64 = 48_000.0;

/// 音声クリップが参照している範囲をモノラルで読む。
pub fn load_clip(project: &Project, dir: &Path, clip_id: &ClipId) -> Result<LoadedSound, String> {
    let clip = project
        .tracks
        .iter()
        .find_map(|t| t.clips.iter().find(|c| &c.id == clip_id))
        .ok_or_else(|| format!("クリップが見つかりません: {clip_id}"))?;
    let ClipContent::Audio { asset, .. } = &clip.content else {
        return Err(format!("{clip_id} は音声クリップではありません"));
    };
    let meta = project
        .assets
        .get(asset)
        .ok_or_else(|| format!("アセットが見つかりません: {asset}"))?;
    let mut data = glaux_engine::load_wav_mono(&dir.join(&meta.path))?;
    // ワープしたクリップは、聞こえるとおりの時刻にした音
    let flat = crate::transcribe::flatten_warp(project, clip, &data, true).map(|(clip, heard)| {
        data = heard;
        clip
    });
    let clip = flat.as_ref().unwrap_or(clip);
    let ClipContent::Audio {
        offset_samples,
        stretch,
        reverse,
        pitch_semitones,
        stretch_quality,
        ..
    } = &clip.content
    else {
        return Err(format!("{clip_id} は音声クリップではありません"));
    };
    let secs = stretch
        .follow_seconds(clip.length.0 as f64)
        .unwrap_or_else(|| {
            project.tempo_map.tick_to_seconds(clip.start + clip.length)
                - project.tempo_map.tick_to_seconds(clip.start)
        });
    let from = (*offset_samples as usize).min(data.frames.len());
    let to = (from + (secs * data.sample_rate as f64) as usize).min(data.frames.len());
    let frames = glaux_engine::reverse_and_shift(
        vec![data.frames[from..to].to_vec()],
        data.sample_rate,
        *reverse,
        *pitch_semitones,
        *stretch_quality,
    )
    .remove(0);
    Ok(LoadedSound {
        frames,
        sample_rate: data.sample_rate,
        label: glaux_core::tr!("音声クリップ「{}」", "audio clip \"{}\"", clip.name),
    })
}

/// 音声ファイルをモノラルで読む。
pub fn load_file(path: &Path) -> Result<LoadedSound, String> {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let label = glaux_core::tr!(
        "ファイル「{}」",
        "file \"{}\"",
        path.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    );
    if ext == "wav" {
        let d = glaux_engine::load_wav_mono(path)?;
        return Ok(LoadedSound {
            frames: d.frames,
            sample_rate: d.sample_rate,
            label,
        });
    }
    let bytes =
        std::fs::read(path).map_err(|e| format!("読み込めません({}): {e}", path.display()))?;
    let (inter, ch, sr) = crate::assets::decode_audio(bytes, &ext)?;
    let ch = ch.max(1) as usize;
    let frames = inter
        .chunks(ch)
        .map(|c| c.iter().sum::<f32>() / c.len() as f32)
        .collect();
    Ok(LoadedSound {
        frames,
        sample_rate: sr as f32,
        label,
    })
}

/// トラックの音源で 1 音鳴らす。
pub fn render_note(
    project: &Project,
    dir: &Path,
    track: &TrackId,
    pitch: u8,
    velocity: u8,
    seconds: f64,
) -> Result<LoadedSound, String> {
    let t = project
        .track(track)
        .ok_or_else(|| format!("トラックが見つかりません: {track}"))?;
    let bank = glaux_engine::SampleBank::for_offline(project, dir);
    let frames = glaux_engine::render_track_note(
        project,
        track,
        pitch,
        velocity,
        seconds,
        RENDER_RATE,
        &bank,
    )
    .map_err(|e| format!("「{}」の音を鳴らせません(MIDI トラックのみ): {e}", t.name))?;
    Ok(LoadedSound {
        frames,
        sample_rate: RENDER_RATE as f32,
        label: glaux_core::tr!(
            "トラック「{}」の音(MIDI {pitch}、ベロシティ {velocity})",
            "the sound of track \"{}\" (MIDI {pitch}, velocity {velocity})",
            t.name
        ),
    })
}

pub fn load(project: &Project, dir: &Path, source: &SoundSource) -> Result<LoadedSound, String> {
    let s = match source {
        SoundSource::Clip(id) => load_clip(project, dir, id)?,
        SoundSource::File(p) => load_file(p)?,
        SoundSource::TrackNote {
            track,
            pitch,
            velocity,
            seconds,
        } => render_note(project, dir, track, *pitch, *velocity, *seconds)?,
    };
    if s.frames.iter().all(|v| v.abs() < 1e-6) {
        return Err(format!("{} が無音です", s.label));
    }
    Ok(s)
}

/// 音程を推定する。SwiftF0(学習済みモデル)を使い、失敗したら `None`(呼び出し側で内蔵の YIN に任せる)。
pub fn pitch_track(sound: &LoadedSound) -> Option<Vec<glaux_engine::timbre::PitchFrame>> {
    use glaux_engine::timbre::{resample_pitch, PitchFrame};
    let est = glaux_ml::pitch::track(&sound.frames, sound.sample_rate).ok()?;
    let frames: Vec<PitchFrame> = est
        .iter()
        .map(|e| PitchFrame {
            time: e.time,
            f0: if e.confidence >= 0.5 { e.f0 } else { 0.0 },
            confidence: e.confidence,
        })
        .collect();
    Some(resample_pitch(
        &frames,
        sound.frames.len() as f32 / sound.sample_rate,
    ))
}

/// 音色記述子を求める(音程は SwiftF0。使えなければ内蔵の YIN)。
///
/// SwiftF0 は歌や生楽器に強いが、フィルタを掛けた矩形波のような単純な合成音では倍音を拾って
/// 音程の取れるフレームが減ることがある(例: C4 の矩形波を 5 倍音の E6 と判定し、有声率 49%)。
/// SwiftF0 の有声率が低いときは YIN でも求め、明らかに安定して取れていればそちらを使う
pub fn describe(sound: &LoadedSound) -> glaux_engine::timbre::SoundDescriptors {
    let pitch = pitch_track(sound);
    let d = glaux_engine::timbre::describe(&sound.frames, sound.sample_rate, pitch.as_deref());
    if pitch.is_none() {
        return d;
    }
    let ml_ratio = d.pitch.as_ref().map_or(0.0, |p| p.voiced_ratio);
    if ml_ratio < 0.6 {
        let yin = glaux_engine::timbre::describe(&sound.frames, sound.sample_rate, None);
        if yin
            .pitch
            .as_ref()
            .is_some_and(|p| p.voiced_ratio >= ml_ratio + 0.25)
        {
            return yin;
        }
    }
    d
}

/// 音声のビート・小節頭・テンポ(Beat This!)。
#[derive(Clone, Debug, serde::Serialize)]
pub struct BeatReport {
    pub source: String,
    pub duration_sec: f64,
    /// 平均テンポ(BPM、小数 2 桁)。ビートが少なすぎれば null
    pub bpm: Option<f64>,
    /// 半分・倍のテンポ(ビートの取り方の解釈違いの候補)
    pub bpm_alternatives: Vec<f64>,
    /// テンポの揺れ(拍の長さに対する割合)。0.015 未満は打ち込み・クリックに合わせた演奏
    pub tempo_variation: Option<f64>,
    /// 1 小節のビート数(拍子の分子の推定)
    pub beats_per_bar: Option<u32>,
    /// 最初の小節頭の時刻(秒。素材の先頭から)
    pub first_downbeat_sec: Option<f64>,
    pub beat_count: usize,
    pub downbeat_count: usize,
    /// ビートの時刻(秒。先頭から最大 256 個)
    pub beats: Vec<f64>,
    /// 小節頭の時刻(秒。先頭から最大 128 個)
    pub downbeats: Vec<f64>,
    /// 言葉での要約
    pub summary: String,
}

/// ビート・小節頭・テンポを推定する。
pub fn beats(sound: &LoadedSound) -> Result<BeatReport, String> {
    let t = glaux_ml::beats::track(&sound.frames, sound.sample_rate).map_err(|e| e.to_string())?;
    // JSON に f32 の誤差(0.0199999…)が出ないよう f64 で丸める
    let r2 = |v: f32| (v as f64 * 100.0).round() / 100.0;
    let r3 = |v: f32| (v as f64 * 1000.0).round() / 1000.0;
    let bpm = t.bpm().map(r2);
    let variation = t.tempo_variation().map(r3);
    let bpb = t.beats_per_bar();
    let summary = match bpm {
        None => "ビートが見つかりません(拍のはっきりしない音か、短すぎます)".to_owned(),
        Some(b) => {
            let feel = match variation {
                Some(v) if v < 0.015 => "テンポは一定(打ち込み・クリックに合わせた演奏)",
                Some(v) if v < 0.04 => "テンポに人の演奏らしい揺れがある",
                Some(_) => "テンポが大きく揺れる(ルバート・テンポの変化があるか、拍が取りにくい)",
                None => "",
            };
            let meter = bpb.map(|n| format!("、1 小節 {n} 拍")).unwrap_or_default();
            format!("約 {b} BPM{meter}。{feel}")
        }
    };
    Ok(BeatReport {
        source: sound.label.clone(),
        duration_sec: r2(sound.frames.len() as f32 / sound.sample_rate),
        bpm,
        bpm_alternatives: bpm
            .map(|b| {
                [b / 2.0, b * 2.0]
                    .into_iter()
                    .filter(|v| (40.0..=240.0).contains(v))
                    .map(|v| (v * 100.0).round() / 100.0)
                    .collect()
            })
            .unwrap_or_default(),
        tempo_variation: variation,
        beats_per_bar: bpb,
        first_downbeat_sec: t.downbeats.first().copied().map(r3),
        beat_count: t.beats.len(),
        downbeat_count: t.downbeats.len(),
        beats: t.beats.iter().take(256).copied().map(r3).collect(),
        downbeats: t.downbeats.iter().take(128).copied().map(r3).collect(),
        summary,
    })
}

/// 参考曲の構成を解析する(拍の推定で小節に区切ってから)。結果は JSON。
/// 拍・小節頭・調・和音は曲から起こすときの骨組みの解析([`crate::recon`])と同じものを使う
pub fn reference_structure(sound: &LoadedSound) -> Result<serde_json::Value, String> {
    let sk = crate::recon::analyze(&sound.frames, sound.sample_rate, Default::default())?;
    let dur = sound.frames.len() as f64 / sound.sample_rate as f64;
    let bpb = sk.beats_per_bar;
    // 小節頭が取れなければビート 4 つごと、ビートも無ければ 2 秒ごと
    let downbeats: Vec<f64> = if sk.downbeats.len() >= 4 {
        sk.downbeats.clone()
    } else if sk.beats.len() >= 16 {
        sk.beats
            .iter()
            .step_by(bpb.unwrap_or(4).max(1) as usize)
            .copied()
            .collect()
    } else {
        (0..(dur / 2.0) as usize).map(|i| i as f64 * 2.0).collect()
    };
    let mut st = glaux_engine::structure::analyze(&sound.frames, sound.sample_rate, &downbeats)?;
    // 調と和音は骨組みの解析の方が確か(拍ごとの NNLS クロマ・転回形まで)
    st.key = sk.key.as_ref().map(|k| glaux_core::harmony::KeyEstimate {
        name: k.name.clone(),
        tonic: k.tonic,
        mode: if k.minor { "minor" } else { "major" },
        confidence: k.confidence,
    });
    let names = crate::recon::bar_chord_names(&sk.chords, &st.bar_bounds);
    let mut bar = 0;
    for sec in st.sections.iter_mut() {
        sec.chords = names
            .iter()
            .skip(bar)
            .take(sec.bars.min(8))
            .cloned()
            .collect();
        bar += sec.bars;
    }
    let bpm = sk.bpm.map(|b| (b * 10.0).round() / 10.0);
    let loudest = st
        .sections
        .iter()
        .max_by(|a, b| a.energy_db.total_cmp(&b.energy_db))
        .map(|s| {
            if s.role_ja.is_empty() {
                s.label.clone()
            } else {
                s.role_ja.to_owned()
            }
        })
        .unwrap_or_default();
    let quiet = st
        .sections
        .iter()
        .min_by(|a, b| a.energy_db.total_cmp(&b.energy_db))
        .map(|s| s.energy_db)
        .unwrap_or(0.0);
    let summary = format!(
        "{}{}{}。構成: {}。全 {} 小節({:.0} 秒)。いちばん大きいのは{}(静かな区間との差 {:.0} dB)",
        bpm.map(|b| format!("約 {b} BPM"))
            .unwrap_or_else(|| "テンポ不明".to_owned()),
        bpb.map(|n| format!("・1 小節 {n} 拍")).unwrap_or_default(),
        st.key
            .as_ref()
            .map(|k| format!("・{}(確からしさ {:.0}%)", k.name, k.confidence * 100.0))
            .unwrap_or_default(),
        st.form_ja,
        st.bars,
        dur,
        loudest,
        -quiet,
    );
    let mut v = serde_json::to_value(&st).map_err(|e| e.to_string())?;
    v["source"] = serde_json::json!(sound.label);
    v["duration_sec"] = serde_json::json!((dur * 100.0).round() / 100.0);
    v["bpm"] = serde_json::json!(bpm);
    v["beats_per_bar"] = serde_json::json!(bpb);
    v["first_downbeat_sec"] =
        serde_json::json!(downbeats.first().map(|d| (d * 1000.0).round() / 1000.0));
    v["summary"] = serde_json::json!(summary);
    Ok(v)
}

/// 音色語のカテゴリ(表示順)。
pub const WORD_CATEGORIES: [&str; 7] = [
    "instrument",
    "tone",
    "texture",
    "envelope",
    "movement",
    "space",
    "mood",
];

/// CLAP の埋め込み(モデルが無ければエラー)。
pub fn embedding(sound: &LoadedSound) -> Result<Vec<f32>, String> {
    glaux_ml::clap::embed(&sound.frames, sound.sample_rate).map_err(|e| e.to_string())
}

/// 埋め込みを音色語で表す: カテゴリごとに近い 3 語({ja, en, z})。
pub fn words_json(embedding: &[f32]) -> serde_json::Value {
    let words = glaux_ml::clap::describe(embedding, 3);
    let mut obj = serde_json::Map::new();
    for c in WORD_CATEGORIES {
        let list: Vec<serde_json::Value> = words
            .iter()
            .filter(|w| w.category == c)
            .map(|w| {
                serde_json::json!({
                    "ja": w.ja,
                    "en": w.en,
                    "z": (w.z as f64 * 10.0).round() / 10.0,
                })
            })
            .collect();
        obj.insert(c.to_owned(), serde_json::Value::Array(list));
    }
    serde_json::Value::Object(obj)
}

/// CLAP のモデルが無いときに AI・人間に伝える文。
pub fn clap_missing_note() -> String {
    format!(
        "音色を言葉で捉えるモデル(CLAP、約 {} MB)が未取得です。設定の「追加モデル」から取得できます",
        glaux_ml::clap::MODEL_BYTES / 1_000_000
    )
}

// ---- 比べる・似せる ----

/// 距離を言葉にする。
pub fn verdict(total: f32) -> &'static str {
    if total < 0.15 {
        "ほぼ同じ音"
    } else if total < 0.35 {
        "よく似ている"
    } else if total < 0.7 {
        "似ている部分がある"
    } else {
        "かなり違う"
    }
}

/// 2 音の違いを観点ごとに言葉にする(A を基準に B がどうか)。
fn difference_hints(
    a: &glaux_engine::timbre::SoundDescriptors,
    b: &glaux_engine::timbre::SoundDescriptors,
) -> Vec<String> {
    let mut out = Vec::new();
    let ratio = |x: f32, y: f32| y.max(1e-6) / x.max(1e-6);
    let r = ratio(a.spectrum.centroid_hz, b.spectrum.centroid_hz);
    if r > 1.25 {
        out.push(format!(
            "B の方が明るい(明るさの中心 {:.0} → {:.0} Hz)。B を A に寄せるならカットオフを下げる・高域を削る",
            a.spectrum.centroid_hz, b.spectrum.centroid_hz
        ));
    } else if r < 0.8 {
        out.push(format!(
            "B の方が暗い(明るさの中心 {:.0} → {:.0} Hz)。B を A に寄せるならカットオフを上げる・高域を足す",
            a.spectrum.centroid_hz, b.spectrum.centroid_hz
        ));
    }
    let (ea, eb) = (&a.envelope, &b.envelope);
    let att = eb.attack_ms - ea.attack_ms;
    if att.abs() > 10.0_f32.max(ea.attack_ms * 0.5) {
        out.push(format!(
            "B の立ち上がりが{}(アタック {:.0} → {:.0} ms)",
            if att > 0.0 { "遅い" } else { "速い" },
            ea.attack_ms,
            eb.attack_ms
        ));
    }
    if ea.decays_continuously != eb.decays_continuously {
        out.push(if eb.decays_continuously {
            "B は減衰し続ける(A は伸びる)。B を A に寄せるならサスティンを上げる".to_owned()
        } else {
            "B は伸びる(A は減衰し続ける)。B を A に寄せるならサスティンを下げてディケイで減衰させる".to_owned()
        });
    } else if (eb.sustain_db - ea.sustain_db).abs() > 6.0 && !ea.decays_continuously {
        out.push(format!(
            "持続部の音量が違う(サスティン {:.0} → {:.0} dB)",
            ea.sustain_db, eb.sustain_db
        ));
    }
    let len = eb.active_ms - ea.active_ms;
    if len.abs() > 150.0_f32.max(ea.active_ms * 0.3) {
        out.push(format!(
            "B の方が{}(鳴っている長さ {:.0} → {:.0} ms)",
            if len > 0.0 { "長い" } else { "短い" },
            ea.active_ms,
            eb.active_ms
        ));
    }
    let fl = b.spectrum.flatness - a.spectrum.flatness;
    if fl.abs() > 0.1 {
        out.push(format!(
            "B の方がノイズっぽさが{}(平坦さ {:.2} → {:.2})",
            if fl > 0.0 { "強い" } else { "弱い" },
            a.spectrum.flatness,
            b.spectrum.flatness
        ));
    }
    if let (Some(ha), Some(hb)) = (&a.harmonics, &b.harmonics) {
        if ha.waveform_guess != hb.waveform_guess {
            out.push(format!(
                "倍音の並びが違う(波形の推定 {} → {})",
                ha.waveform_guess, hb.waveform_guess
            ));
        }
        if (hb.odd_even_db - ha.odd_even_db).abs() > 6.0 {
            out.push(format!(
                "奇数倍音の多さが違う({:.0} → {:.0} dB。大きいほど矩形波・クラリネット寄り)",
                ha.odd_even_db, hb.odd_even_db
            ));
        }
    }
    match (&a.pitch, &b.pitch) {
        (Some(pa), Some(pb)) => {
            let cents = 1200.0 * (pb.f0_hz / pa.f0_hz).log2();
            if cents.abs() > 30.0 {
                out.push(format!(
                    "音の高さが違う({:.0} → {:.0} Hz、{:+.0} セント)",
                    pa.f0_hz, pb.f0_hz, cents
                ));
            }
            if (pb.vibrato_depth_cents - pa.vibrato_depth_cents).abs() > 15.0 {
                out.push(format!(
                    "ビブラートの深さが違う(± {:.0} → {:.0} セント)",
                    pa.vibrato_depth_cents, pb.vibrato_depth_cents
                ));
            }
        }
        (Some(_), None) => {
            out.push("A には音程があるが、B は音程が取れない(打楽器・ノイズ的)".to_owned())
        }
        (None, Some(_)) => {
            out.push("B には音程があるが、A は音程が取れない(打楽器・ノイズ的)".to_owned())
        }
        _ => {}
    }
    out
}

/// 2 音を比べる: 距離(音色・音量の時間変化)、観点ごとの違い、CLAP での近さ。
pub fn compare(a: &LoadedSound, b: &LoadedSound) -> Result<serde_json::Value, String> {
    use glaux_engine::sound_match;
    let d = sound_match::compare(&a.frames, a.sample_rate, &b.frames, b.sample_rate);
    let (da, db) = (describe(a), describe(b));
    let r3 = |v: f32| (v as f64 * 1000.0).round() / 1000.0;
    let mut v = serde_json::json!({
        "a": a.label,
        "b": b.label,
        "distance": {
            "total": r3(d.total),
            "spectral": r3(d.spectral),
            "envelope": r3(d.envelope),
        },
        "verdict": verdict(d.total),
        "differences": difference_hints(&da, &db),
    });
    if glaux_ml::clap::available() {
        let (ea, eb) = (embedding(a)?, embedding(b)?);
        v["clap_similarity"] = serde_json::json!(r3(glaux_ml::clap::similarity(&ea, &eb)));
    }
    Ok(v)
}

/// 音色合わせで、音源と一緒に探すエフェクト(歪み → コーラス → リバーブの順に通す)。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MatchFx {
    pub distortion: bool,
    pub chorus: bool,
    pub reverb: bool,
}

/// 目標の音に内蔵音源を合わせた結果。
pub struct MatchOutcome {
    pub fit: glaux_engine::sound_match::FitResult,
    /// 目標の音の高さ(MIDI)と、鍵盤を押しておく秒数
    pub pitch: u8,
    pub hold: f32,
    pub descriptors: glaux_engine::timbre::SoundDescriptors,
}

/// 目標の音の高さ(MIDI)。音程が取れない非調和な音(ベル等)はスペクトルの主要な成分から、それも無ければ 60。
/// ベルのように成分の比が非整数の音は、推定が成分の無い低いオクターブ(見かけの基音)になることがあるので、
/// 実際に鳴っているオクターブへ直す
pub fn target_pitch(sound: &LoadedSound, d: &glaux_engine::timbre::SoundDescriptors) -> u8 {
    match d.pitch.as_ref() {
        Some(p) => {
            glaux_engine::timbre::lift_missing_fundamental(&sound.frames, sound.sample_rate, p.midi)
        }
        None => {
            glaux_engine::timbre::dominant_pitch(&sound.frames, sound.sample_rate).unwrap_or(60)
        }
    }
}

/// 鍵盤を押していた秒数の推定: 鳴っている長さ − 余韻(最後の減衰)。
/// 減衰し続ける音でも、鍵盤を離してから減り方が変わる所を余韻の始まりとみなせる。
pub fn estimate_hold(d: &glaux_engine::timbre::SoundDescriptors) -> f32 {
    let e = &d.envelope;
    ((e.active_ms - e.release_ms) / 1000.0).clamp(0.05, 3.0)
}

/// 目標の音に内蔵 subtractive のつまみを合わせる(CMA-ES)。
pub fn match_subtractive(target: &LoadedSound, max_seconds: f32) -> MatchOutcome {
    match_sound(
        target,
        Some(glaux_engine::sound_match::FitInstrument::Subtractive),
        MatchFx::default(),
        max_seconds,
    )
}

/// 目標の音に内蔵音源のつまみを合わせる(CMA-ES)。`instrument` が None なら subtractive / fm / wavetable を
/// 短く探してから近い音源に時間を寄せ、最も近いものを採る。`fx` のエフェクトも一緒に探す。
pub fn match_sound(
    target: &LoadedSound,
    instrument: Option<glaux_engine::sound_match::FitInstrument>,
    fx: MatchFx,
    max_seconds: f32,
) -> MatchOutcome {
    use glaux_engine::sound_match::{fit_auto, FitInstrument, FitOptions};
    let d = describe(target);
    let pitch = target_pitch(target, &d);
    let hold = estimate_hold(&d);
    let secs = max_seconds.clamp(2.0, 120.0);
    let candidates: Vec<FitInstrument> = match instrument {
        Some(i) => vec![i],
        None => vec![
            FitInstrument::Subtractive,
            FitInstrument::Fm,
            FitInstrument::Wavetable,
        ],
    };
    let opts = FitOptions {
        max_seconds: secs,
        distortion: fx.distortion,
        chorus: fx.chorus,
        reverb: fx.reverb,
        ..Default::default()
    };
    let mut results = fit_auto(
        &target.frames,
        target.sample_rate,
        pitch,
        hold,
        &d,
        &candidates,
        opts,
    );
    let mut fit = results.remove(0);
    // 自動選択のとき: 比べた音源ごとの距離も残す
    for other in &results {
        fit.tried.push((
            format!("{}(不採用)", other.instrument.name()),
            other.distance.total,
        ));
        fit.evaluations += other.evaluations;
    }
    MatchOutcome {
        fit,
        pitch,
        hold,
        descriptors: d,
    }
}

/// 合わせた結果の内蔵音源の Device(同じ音源の今の gain_db があれば保つ)。
/// 歪みを挿すときは、gain_db を既定に戻す(歪みの深さは入る音の大きさで変わるので、合わせたときと同じ大きさで入れる)。
pub fn matched_device(
    outcome: &MatchOutcome,
    current: Option<&glaux_core::Device>,
) -> glaux_core::Device {
    let name = outcome.fit.instrument.name();
    let mut device = glaux_core::Device::builtin(name);
    device.params = outcome.fit.params.clone();
    let keep_gain = current.filter(|_| outcome.fit.distortion.is_none());
    let keep_gain = keep_gain.and_then(|d| match &d.source {
        glaux_core::PluginSource::Builtin { name: n } if n == name => {
            d.params.get("gain_db").cloned()
        }
        _ => None,
    });
    if let Some(g) = keep_gain {
        device.params.insert("gain_db".into(), g);
    }
    device
}

/// 内蔵エフェクトを、つまみの値を決めて作る(小数 3 桁)
fn fitted_effect(name: &str, params: [(&str, f32); 2]) -> glaux_core::Effect {
    let mut e = glaux_core::Effect::builtin(glaux_core::FxId::new(), name);
    for (k, v) in params {
        e.params.insert(
            k.into(),
            glaux_core::ParamValue::Float((v as f64 * 1000.0).round() / 1000.0),
        );
    }
    e
}

/// 合わせた歪みを挿すエフェクト(歪みも探して、効きがあるときだけ。浅くてトーンも開いていれば挿さない)。
pub fn matched_distortion(outcome: &MatchOutcome) -> Option<glaux_core::Effect> {
    let (drive, tone) = outcome.fit.distortion?;
    (drive >= 1.0 || tone < 8000.0)
        .then(|| fitted_effect("distortion", [("drive_db", drive), ("tone", tone)]))
}

/// 合わせたコーラスを挿すエフェクト(コーラスも探して、効きがあるときだけ)。
pub fn matched_chorus(outcome: &MatchOutcome) -> Option<glaux_core::Effect> {
    let (mix, depth) = outcome.fit.chorus?;
    (mix >= 0.03).then(|| fitted_effect("chorus", [("mix", mix), ("depth_ms", depth)]))
}

/// 合わせたリバーブを挿すエフェクト(リバーブも探して、効きがあるときだけ)。
pub fn matched_reverb(outcome: &MatchOutcome) -> Option<glaux_core::Effect> {
    let (mix, size) = outcome.fit.reverb?;
    (mix >= 0.03).then(|| fitted_effect("reverb", [("mix", mix), ("size", size)]))
}

/// 合わせたエフェクトを、挿す順(歪み → コーラス → リバーブ)に。
pub fn matched_effects(outcome: &MatchOutcome) -> Vec<glaux_core::Effect> {
    [
        matched_distortion(outcome),
        matched_chorus(outcome),
        matched_reverb(outcome),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// 合わせた結果を AI・UI 向けの JSON にする。
pub fn match_json(o: &MatchOutcome) -> serde_json::Value {
    let r3 = |v: f32| (v as f64 * 1000.0).round() / 1000.0;
    let params: serde_json::Map<String, serde_json::Value> = o
        .fit
        .params
        .iter()
        .map(|(k, v)| {
            let j = match v {
                glaux_core::ParamValue::Float(f) => {
                    serde_json::json!((f * 1000.0).round() / 1000.0)
                }
                other => serde_json::to_value(other).unwrap_or_default(),
            };
            (k.clone(), j)
        })
        .collect();
    serde_json::json!({
        "instrument": o.fit.instrument.name(),
        "params": params,
        "distortion": o.fit.distortion.map(|(drive, tone)| serde_json::json!({ "drive_db": r3(drive), "tone": r3(tone) })),
        "chorus": o.fit.chorus.map(|(mix, depth)| serde_json::json!({ "mix": r3(mix), "depth_ms": r3(depth) })),
        "reverb": o.fit.reverb.map(|(mix, size)| serde_json::json!({ "mix": r3(mix), "size": r3(size) })),
        "pitch": o.pitch,
        "hold_seconds": r3(o.hold),
        "distance": r3(o.fit.distance.total),
        "distance_detail": {
            "spectral": r3(o.fit.distance.spectral),
            "envelope": r3(o.fit.distance.envelope),
        },
        "initial_distance": r3(o.fit.initial_distance.total),
        "verdict": verdict(o.fit.distance.total),
        "variants_tried": o.fit.tried.iter().map(|(w, d)| serde_json::json!({"variant": w, "distance": r3(*d)})).collect::<Vec<_>>(),
        "evaluations": o.fit.evaluations,
        "seconds": (o.fit.seconds * 10.0).round() / 10.0,
    })
}

/// 音声クリップに似せた内蔵シンセのトラックを作るコマンド(クリップのトラックの直後に置き、
/// クリップと同じ位置に目標の高さ・長さの 1 音を置く)。
pub struct MatchClip {
    pub commands: Vec<glaux_core::Command>,
    pub track_id: TrackId,
    pub track_name: String,
    pub outcome: MatchOutcome,
}

pub fn match_clip_commands(
    project: &Project,
    dir: &Path,
    clip_id: &ClipId,
    max_seconds: f32,
) -> Result<MatchClip, String> {
    use glaux_core::{Clip, Command, Note, NoteId, Tick, Track, TrackKind};
    let (index, clip) = project
        .tracks
        .iter()
        .enumerate()
        .find_map(|(i, t)| t.clips.iter().find(|c| &c.id == clip_id).map(|c| (i, c)))
        .ok_or_else(|| format!("クリップが見つかりません: {clip_id}"))?;
    let target = load(project, dir, &SoundSource::Clip(clip_id.clone()))?;
    let fx = MatchFx {
        reverb: true,
        ..Default::default()
    };
    let outcome = match_sound(&target, None, fx, max_seconds);
    let track_id = TrackId::new();
    let track_name = format!("{} の再現", clip.name);
    let mut track = Track::new(track_id.clone(), track_name.clone(), TrackKind::Midi);
    track.device = Some(matched_device(&outcome, None));
    track.effects.extend(matched_effects(&outcome));
    let tm = &project.tempo_map;
    let start_sec = tm.tick_to_seconds(clip.start);
    let end = tm.seconds_to_tick(start_sec + outcome.hold as f64);
    let dur = Tick(end.0.saturating_sub(clip.start.0).max(1));
    let mut midi = Clip::new_midi(
        glaux_core::ClipId::new(),
        track_name.clone(),
        clip.start,
        Tick(dur.0 + glaux_core::time::PPQ),
    );
    if let ClipContent::Midi { notes, .. } = &mut midi.content {
        notes.push(Note {
            locked: false,
            id: NoteId::new(),
            pos: Tick::ZERO,
            dur,
            pitch: outcome.pitch,
            vel: 100,
            articulation: Default::default(),
            pitch_curve: vec![],
            glide_ms: None,
            vibrato: None,
            volume_curve: vec![],
            brightness_curve: vec![],
            condition: None,
        });
    }
    let commands = vec![
        Command::AddTrack {
            track,
            index: Some(index + 1),
        },
        Command::AddClip {
            track: track_id.clone(),
            clip: midi,
        },
    ];
    Ok(MatchClip {
        commands,
        track_id,
        track_name,
        outcome,
    })
}
