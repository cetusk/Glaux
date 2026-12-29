//! 採点の材料。曲の前後と、AI が使うのと同じ解析の道具(analyze_harmony・check_clashes・analyze_audio・
//! check_distortion・critique_mix)の結果を集める。採点の呼び出しは計測に入らない別の接続で行う。

use super::meter::Client;
use super::report::{Check, Musical};
use super::scenarios::Scenario;
use anyhow::{Context, Result};
use glaux_core::{ClipContent, Project, Track, TrackKind, PPQ};
use serde_json::json;

/// 鳴る音 1 つ(曲の頭からの tick)
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Sound {
    pub start: u64,
    pub pitch: u8,
    pub dur: u64,
    pub vel: u8,
}

impl Sound {
    pub fn end(&self) -> u64 {
        self.start + self.dur
    }

    pub fn pc(&self) -> u8 {
        self.pitch % 12
    }
}

/// トラックで実際に鳴る音(ループを展開し、時刻の順)
pub fn sounds(track: &Track) -> Vec<Sound> {
    let mut out: Vec<Sound> = track
        .clips
        .iter()
        .flat_map(|c| {
            c.playback_notes().into_iter().map(move |n| Sound {
                start: c.start.0 + n.pos.0,
                pitch: n.pitch,
                dur: n.dur.0,
                vel: n.vel,
            })
        })
        .collect();
    out.sort();
    out
}

pub fn track<'a>(p: &'a Project, id: &str) -> Option<&'a Track> {
    p.tracks.iter().find(|t| t.id.as_str() == id)
}

pub fn is_drum(t: &Track) -> bool {
    t.device.as_ref().is_some_and(|d| d.source.is_drum_kit())
}

/// 主役のトラック: 用意したトラック。AI が別のトラックに作り直していたら、音のある最初の MIDI トラック
pub fn focus<'a>(p: &'a Project, id: &str) -> Option<&'a Track> {
    let usable = |t: &&Track| t.kind == TrackKind::Midi && !t.mute && !sounds(t).is_empty();
    track(p, id)
        .filter(usable)
        .or_else(|| p.tracks.iter().find(usable))
}

/// 用意したトラックの音が、前と同じまま残っているか
pub fn notes_kept(before: &Project, after: &Project, ids: &[&str]) -> bool {
    ids.iter()
        .all(|id| match (track(before, id), track(after, id)) {
            (Some(b), Some(a)) => !a.mute && sounds(a) == sounds(b),
            _ => false,
        })
}

/// 音階に入っている音の割合(長さで重み付け)。音が無ければ None
pub fn in_scale_ratio(notes: &[Sound], scale: &[u8]) -> Option<f64> {
    let total: u64 = notes.iter().map(|n| n.dur).sum();
    let inside: u64 = notes
        .iter()
        .filter(|n| scale.contains(&n.pc()))
        .map(|n| n.dur)
        .sum();
    (total > 0).then(|| inside as f64 / total as f64)
}

/// 音階の名前("D dorian" など)→ ピッチクラス
pub fn scale_of(name: &str) -> Result<Vec<u8>> {
    let (tonic, mode) =
        glaux_core::harmony::parse_scale(name).with_context(|| format!("知らない音階: {name}"))?;
    Ok(glaux_core::harmony::scale_pitch_classes(tonic, mode))
}

/// 2 つの並びの、順番を保って一致する最大の数(最長共通部分列)
pub fn common_len(a: &[u8], b: &[u8]) -> usize {
    let mut prev = vec![0usize; b.len() + 1];
    for x in a {
        let mut cur = vec![0usize; b.len() + 1];
        for (j, y) in b.iter().enumerate() {
            cur[j + 1] = if x == y {
                prev[j] + 1
            } else {
                cur[j].max(prev[j + 1])
            };
        }
        prev = cur;
    }
    prev[b.len()]
}

/// 必須の条件
pub fn need(name: &str, pass: bool, detail: impl Into<String>) -> Check {
    Check {
        name: name.to_owned(),
        pass,
        required: true,
        detail: detail.into(),
    }
}

/// できていると点が上がる条件
pub fn want(name: &str, pass: bool, detail: impl Into<String>) -> Check {
    Check {
        required: false,
        ..need(name, pass, detail)
    }
}

/// 採点の材料
pub struct Evidence<'a> {
    pub before: &'a Project,
    pub after: &'a Project,
    pub musical_before: &'a Musical,
    pub musical: &'a Musical,
    /// 採点用の接続(計測に入らない)
    pub judge: &'a Client,
}

/// 1 本のトラックの音の測定
#[derive(Clone, Copy, Debug)]
pub struct Tone {
    pub peak_db: f64,
    pub crest_db: f64,
    pub centroid_hz: f64,
    /// 低域の割合(0〜1)と、帯域ごとの大きさ(dB。割合 × 全体の大きさ)
    pub low_ratio: f64,
    pub low_db: f64,
    pub low_mid_db: f64,
    pub high_db: f64,
}

/// トラックを単体で測る。鳴っていなければ None
pub async fn tone(judge: &Client, track: &str) -> Option<Tone> {
    tone_in(judge, track, None).await
}

/// 範囲(曲の頭からの tick)を決めて測る
async fn tone_in(judge: &Client, track: &str, range: Option<(u64, u64)>) -> Option<Tone> {
    let mut args = json!({ "track_ids": [track] });
    if let Some((a, b)) = range {
        args["start_tick"] = json!(a);
        args["end_tick"] = json!(b);
    }
    let v = judge.call("analyze_audio", args).await.ok()?;
    let rms = v["rms_db"].as_f64()?;
    let band = |name: &str| v["band_energy"][name].as_f64();
    let level = |share: f64| rms + 10.0 * share.max(1e-9).log10();
    let (low, mid, high) = (band("low")?, band("mid")?, band("high")?);
    Some(Tone {
        peak_db: v["peak_db"].as_f64()?,
        crest_db: v["crest_factor_db"].as_f64()?,
        centroid_hz: v["spectral_centroid_hz"].as_f64()?,
        low_ratio: low,
        low_db: level(low),
        low_mid_db: level(low + mid),
        high_db: level(high),
    })
}

/// 音の明るさがどれだけ動くか(16 分ごとの重心の、大きい方と小さい方の比)。ワブルのうねりを音で確かめる
pub async fn brightness_motion(judge: &Client, track: &str, from: u64, steps: u64) -> Option<f64> {
    const STEP: u64 = PPQ / 4;
    let mut hz = Vec::new();
    for i in 0..steps {
        let a = from + i * STEP;
        // 音の途切れる刻み(音量のゲートなど)は飛ばす
        if let Some(t) = tone_in(judge, track, Some((a, a + STEP))).await {
            hz.push(t.centroid_hz);
        }
    }
    hz.sort_by(f64::total_cmp);
    // 端の 1 つずつは外れ値として除く
    let (lo, hi) = (*hz.get(1)?, *hz.get(hz.len().checked_sub(2)?)?);
    (hz.len() >= 4 && lo > 0.0).then(|| hi / lo)
}

/// 音楽の指標を集める。鳴る音が無いなどで測れないものは None のまま
pub async fn musical(judge: &Client, p: &Project, sc: &Scenario) -> Result<Musical> {
    let mut m = Musical::default();
    let pitched: Vec<Sound> = p
        .tracks
        .iter()
        .filter(|t| t.kind == TrackKind::Midi && !t.mute && !is_drum(t))
        .flat_map(sounds)
        .collect();
    if !pitched.is_empty() {
        if let Ok(h) = judge.call("analyze_harmony", json!({})).await {
            m.key = h["key"]["name"].as_str().map(str::to_owned);
            m.in_key_ratio = h["out_of_key_ratio"].as_f64().map(|r| 1.0 - r);
        }
        if let Some(name) = sc.scale {
            m.in_key_ratio = in_scale_ratio(&pitched, &scale_of(name)?);
        }
        if let Ok(c) = judge.call("check_clashes", json!({})).await {
            let count = |severity: &str| {
                c["clashes"].as_array().map(|a| {
                    a.iter()
                        .filter(|x| x["severity"].as_str() == Some(severity))
                        .count() as u64
                })
            };
            m.clash_warns = count("warn");
            m.clash_infos = count("info");
        }
    }
    let has_audio = |t: &Track| {
        t.clips
            .iter()
            .any(|c| matches!(c.content, ClipContent::Audio { .. }))
    };
    if !p
        .tracks
        .iter()
        .any(|t| !t.mute && (has_audio(t) || !sounds(t).is_empty()))
    {
        return Ok(m);
    }
    if let Ok(a) = judge.call("analyze_audio", json!({})).await {
        m.loudness_lufs = a["loudness_lufs"].as_f64();
        m.true_peak_dbtp = a["true_peak_dbtp"].as_f64();
        m.clipped = a["clipped"].as_bool();
    }
    if let Some(t) = sc.sound_track.and_then(|id| focus(p, id)) {
        if let Ok(d) = judge
            .call("check_distortion", json!({ "track_id": t.id }))
            .await
        {
            m.distortion = d["verdict"]["status"].as_str().map(str::to_owned);
        }
    }
    if let Some(genre) = sc.mix_genre {
        // ジャンルを決めておく(AI が曲の計画に書いたジャンルで基準が変わらないように)
        if let Ok(c) = judge.call("critique_mix", json!({ "genre": genre })).await {
            m.mix_warns = c["warns"].as_u64();
        }
    }
    Ok(m)
}
