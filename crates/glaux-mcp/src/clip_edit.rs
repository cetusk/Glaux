//! 音声クリップの編集: 頭の無音を切る・区間を無音にする・区間の音量を変える・トラックのエフェクトを焼き込む。
//!
//! どれも素材のファイルは書き換えない。音を変える編集は、変えた音を新しい素材(内容ハッシュの WAV)として
//! `audio/` に置き、クリップの指す先を差し替える。呼ぶ側が 1 つの Batch で適用するので、1 回の undo で元に戻る。
//! UI(Tauri)と MCP ツールが共用する。

use crate::assets::{import_wav, ImportedSample};
use glaux_core::routing::{sounding, FxLink, FxNode};
use glaux_core::{
    AssetId, AutomationLane, Clip, ClipContent, ClipId, Command, FadeCurve, ParamPath, ParamValue,
    PluginSource, Project, Stretch, StretchQuality, Tick, Track, TrackId, TrackKind,
};
use glaux_dsp::SampleData;
use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

/// 頭の無音とみなす大きさの既定(dBFS。クリップの音量を掛けた後)
pub const SILENCE_DB: f32 = -48.0;
/// 音の頭の手前に残す長さ(秒)。立ち上がりの始まりを切らないように
const HEAD_MARGIN_SECS: f64 = 0.005;
/// 区間の書き換えの境目をなめらかにする長さ(秒)
const EDGE_SECS: f64 = 0.005;
/// 書き換えた素材に、クリップの外側も残しておく長さ(秒)。後で端を伸ばせるように
const KEEP_SECS: f64 = 10.0;
/// 焼き込みで残す余韻(残響など)の上限(秒)と、余韻とみなす大きさ(−60 dBFS)
const TAIL_SECS: f64 = 10.0;
const TAIL_LEVEL: f32 = 1e-3;
/// これより短い余韻(EQ の響きなど)は残さない(秒)。小節で切ったループの長さが半端になって、
/// 並べて複製できなくなるほうが困る
const TAIL_MIN_SECS: f64 = 0.03;

/// 焼き込んだ後の、元のトラックのエフェクトの扱い
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BakedFx {
    /// 二重に掛からないようにする: トラックのクリップを全部焼き込んだならエフェクトを切り、
    /// ほかのクリップが残るなら、焼き込んだクリップをエフェクト無しの新しいトラックへ移す
    #[default]
    Auto,
    /// 元のトラックのエフェクトを切る(残りのクリップにも掛からなくなる)
    Bypass,
    /// そのまま(焼き込んだ音に、もう一度掛かる)
    Keep,
}

impl BakedFx {
    pub fn parse(s: Option<&str>) -> Result<Self, String> {
        match s.unwrap_or("auto") {
            "auto" | "" => Ok(BakedFx::Auto),
            "bypass" => Ok(BakedFx::Bypass),
            "keep" => Ok(BakedFx::Keep),
            other => Err(format!("track_fx は auto / bypass / keep です: {other}")),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ClipEdit {
    /// 頭の無音を切る。`keep_timing` が false なら音の頭をクリップの頭へ寄せ、true なら音の鳴る位置を変えない
    TrimSilence {
        threshold_db: f32,
        keep_timing: bool,
    },
    /// 区間(曲の頭からの tick。None でクリップ全体)の音量を変える。`db` が None なら無音
    Gain {
        range: Option<(Tick, Tick)>,
        db: Option<f32>,
    },
    /// トラックのエフェクトを焼き込む
    BakeEffects { track_fx: BakedFx },
}

impl ClipEdit {
    /// 名前と引数から(MCP・画面の共通の入口)
    pub fn parse(
        action: &str,
        range: (Option<u64>, Option<u64>),
        gain_db: Option<f32>,
        threshold_db: Option<f32>,
        keep_timing: bool,
        track_fx: Option<&str>,
    ) -> Result<Self, String> {
        let span = || match range {
            (None, None) => Ok(None),
            (Some(a), Some(b)) if a < b => Ok(Some((Tick(a), Tick(b)))),
            (Some(_), Some(_)) => Err("end_tick は start_tick より後にしてください".to_owned()),
            _ => Err("start_tick と end_tick は両方渡してください(省略でクリップ全体)".to_owned()),
        };
        match action {
            "trim_silence" => {
                let threshold_db = threshold_db.unwrap_or(SILENCE_DB);
                if !(-100.0..=0.0).contains(&threshold_db) {
                    return Err(format!("threshold_db は -100〜0 です: {threshold_db}"));
                }
                Ok(ClipEdit::TrimSilence {
                    threshold_db,
                    keep_timing,
                })
            }
            "silence_range" => Ok(ClipEdit::Gain {
                range: span()?,
                db: None,
            }),
            "gain_range" => {
                let db = gain_db.ok_or("gain_range には gain_db が必要です")?;
                if !(-60.0..=24.0).contains(&db) {
                    return Err(format!("gain_db は -60〜24 です: {db}"));
                }
                Ok(ClipEdit::Gain {
                    range: span()?,
                    db: Some(db),
                })
            }
            "bake_effects" => Ok(ClipEdit::BakeEffects {
                track_fx: BakedFx::parse(track_fx)?,
            }),
            other => Err(format!(
                "action は trim_silence / silence_range / gain_range / bake_effects です: {other}"
            )),
        }
    }
}

/// 編集の結果。`commands` を 1 つの Batch で適用する
pub struct ClipEdited {
    pub commands: Vec<Command>,
    pub label: String,
    /// 変えたクリップ
    pub clips: Vec<ClipId>,
    /// 焼き込みでクリップを移した新しいトラック
    pub new_tracks: Vec<TrackId>,
    /// 焼き込みでエフェクトを切ったトラック
    pub bypassed: Vec<TrackId>,
}

/// `ids` の音声クリップを編集するコマンドを作る。変える所の無いクリップは飛ばし、1 つも無ければエラー。
/// 描き出し(焼き込み)を伴うことがあるので、別スレッドで呼ぶ
pub fn edit_clips(
    project: &Project,
    project_dir: &Path,
    ids: &[ClipId],
    edit: &ClipEdit,
) -> Result<ClipEdited, String> {
    let mut seen = HashSet::new();
    let mut targets: Vec<&Clip> = Vec::new();
    for id in ids {
        if !seen.insert(id) {
            continue;
        }
        let (_, clip) = project
            .clip(id)
            .ok_or_else(|| format!("クリップが見つかりません: {id}"))?;
        if clip.is_midi() {
            return Err(format!("{id} は音声クリップではありません"));
        }
        targets.push(clip);
    }
    if targets.is_empty() {
        return Err("clip_ids に音声クリップを 1 つ以上渡してください".to_owned());
    }
    let mut w = Writer {
        project,
        dir: project_dir,
        commands: Vec::new(),
        added: HashSet::new(),
    };
    if let ClipEdit::BakeEffects { track_fx } = edit {
        return bake(w, &targets, *track_fx);
    }
    let mut clips = Vec::new();
    for clip in &targets {
        let new = match edit {
            ClipEdit::TrimSilence {
                threshold_db,
                keep_timing,
            } => trim_silence(&w, clip, *threshold_db, *keep_timing)?,
            ClipEdit::Gain { range, db } => change_gain(&mut w, clip, *range, *db)?,
            ClipEdit::BakeEffects { .. } => None,
        };
        if let Some(new) = new {
            clips.push(clip.id.clone());
            w.commands.push(Command::ReplaceClip {
                id: clip.id.clone(),
                clip: new,
            });
        }
    }
    let what = match clips.as_slice() {
        [one] => targets
            .iter()
            .find(|c| &c.id == one)
            .map(|c| c.name.clone())
            .unwrap_or_default(),
        many => glaux_core::tr!("音声クリップ {} 個", "{} audio clips", many.len()),
    };
    let label = match edit {
        ClipEdit::TrimSilence { .. } => {
            glaux_core::tr!(
                "{what} の頭の無音を切る",
                "Trim the leading silence of {what}"
            )
        }
        ClipEdit::Gain { db: None, .. } => {
            glaux_core::tr!("{what} の区間を無音にする", "Silence a range of {what}")
        }
        ClipEdit::Gain { db: Some(db), .. } => glaux_core::tr!(
            "{what} の区間の音量を {db:+} dB",
            "Change the level of a range of {what} by {db:+} dB"
        ),
        ClipEdit::BakeEffects { .. } => String::new(),
    };
    if clips.is_empty() {
        return Err(match edit {
            ClipEdit::TrimSilence { .. } => glaux_core::tr!(
                "切る無音がありません(頭から音が鳴っています)",
                "There is no leading silence to trim"
            ),
            _ => glaux_core::tr!(
                "選んだ範囲に、このクリップの音がありません",
                "The selected range has no audio from this clip"
            ),
        });
    }
    Ok(ClipEdited {
        commands: w.commands,
        label,
        clips,
        new_tracks: Vec::new(),
        bypassed: Vec::new(),
    })
}

/// 新しい素材を書き、コマンドを貯める
struct Writer<'a> {
    project: &'a Project,
    dir: &'a Path,
    commands: Vec<Command>,
    added: HashSet<AssetId>,
}

impl Writer<'_> {
    /// M(と S)を素材として取り込む(曲にまだ無ければ登録のコマンドも足す)
    fn add_wave(
        &mut self,
        mid: &[f32],
        side: Option<&[f32]>,
        sample_rate: u32,
    ) -> Result<AssetId, String> {
        let cache = self.dir.join("cache");
        std::fs::create_dir_all(&cache).map_err(|e| e.to_string())?;
        let tmp = cache.join(format!("clip-edit-{}.wav", ClipId::new()));
        let written = crate::stems::write_wav_ms(&tmp, mid, side, sample_rate)
            .and_then(|_| import_wav(self.dir, &tmp));
        let _ = std::fs::remove_file(&tmp);
        let ImportedSample { id, asset, .. } = written?;
        if !self.project.assets.contains_key(&id) && self.added.insert(id.clone()) {
            self.commands.push(Command::AddAsset {
                id: id.clone(),
                asset,
            });
        }
        Ok(id)
    }

    /// クリップの素材(再生エンジンが読み込み済みならそれを使う)
    fn source(&self, asset: &AssetId) -> Result<Arc<SampleData>, String> {
        if let Some(d) = glaux_engine::SampleBank::cached_sample(asset) {
            return Ok(d);
        }
        let meta = self
            .project
            .assets
            .get(asset)
            .ok_or_else(|| format!("アセットが見つかりません: {asset}"))?;
        glaux_engine::load_wav(&self.dir.join(&meta.path)).map(Arc::new)
    }
}

/// クリップの頭から曲の `at` までに読み進む素材の秒数(テンポ追従中は素材の元のテンポで数える)
fn material_secs(project: &Project, clip: &Clip, stretch: &Stretch, at: Tick) -> f64 {
    let at = at.max(clip.start);
    stretch
        .follow_seconds((at - clip.start).0 as f64)
        .unwrap_or_else(|| {
            project.tempo_map.tick_to_seconds(at) - project.tempo_map.tick_to_seconds(clip.start)
        })
}

/// クリップの頭から素材を `secs` 秒読み進んだ所の、曲の位置(tick、小数)
fn tick_after(project: &Project, clip: &Clip, stretch: &Stretch, secs: f64) -> f64 {
    let start = clip.start.0 as f64;
    match stretch {
        Stretch::Follow { original_bpm } => {
            start + secs * original_bpm * glaux_core::PPQ as f64 / 60.0
        }
        Stretch::None => project
            .tempo_map
            .seconds_to_tick_f64(project.tempo_map.tick_to_seconds(clip.start) + secs),
    }
}

/// 頭の無音を切ったクリップ(切る所が無ければ None)。素材は変えず、読み始めと長さだけを変える
fn trim_silence(
    w: &Writer,
    clip: &Clip,
    threshold_db: f32,
    keep_timing: bool,
) -> Result<Option<Clip>, String> {
    let ClipContent::Audio {
        asset,
        offset_samples,
        gain_db,
        stretch,
        reverse,
        ..
    } = &clip.content
    else {
        return Ok(None);
    };
    let data = w.source(asset)?;
    let sr = data.sample_rate as f64;
    let offset = *offset_samples as usize;
    let span = (material_secs(w.project, clip, stretch, clip.end()) * sr) as usize;
    let threshold = 10f32.powf((threshold_db - gain_db) / 20.0);
    // 聞こえる順に、最初に大きくなる所まで(素材の終わりより先は無音)
    let len = data.frames.len();
    let loud = |i: usize| data.frames[i].abs() + side_at(&data, i) >= threshold;
    let end = offset.saturating_add(span);
    let lead = if *reverse {
        (offset..end.min(len))
            .rev()
            .find(|&i| loud(i))
            .map(|i| end - 1 - i)
    } else {
        (offset..end.min(len))
            .find(|&i| loud(i))
            .map(|i| i - offset)
    };
    let Some(lead) = lead else {
        return Err(glaux_core::tr!(
            "「{}」の鳴る範囲に {threshold_db} dBFS を超える音がありません",
            "\"{}\" has no audio above {threshold_db} dBFS",
            clip.name
        ));
    };
    let cut = lead.saturating_sub((HEAD_MARGIN_SECS * sr) as usize);
    // 1ms より短い無音は切らない
    if (cut as f64) < 0.001 * sr {
        return Ok(None);
    }
    let mut new = clip.clone();
    let cut = if keep_timing {
        // 音の位置は動かさない: 始まりを tick に丸め、その分だけ読み始めを進める(終わりはそのまま)
        let at = tick_after(w.project, clip, stretch, cut as f64 / sr).floor() as u64;
        new.start = Tick(at.clamp(clip.start.0, clip.end().0 - 1));
        new.length = clip.end() - new.start;
        (material_secs(w.project, clip, stretch, new.start) * sr).round() as usize
    } else {
        // 音の頭をクリップの頭へ。終わりに鳴っていた所で終わるように、切った分だけ短くする
        let rest = (span - cut) as f64 / sr;
        let at = tick_after(w.project, clip, stretch, rest).round() as u64;
        new.length = Tick(at.saturating_sub(clip.start.0).max(1));
        cut
    };
    if let ClipContent::Audio { offset_samples, .. } = &mut new.content {
        // 逆再生は素材の後ろから読む: 短くした長さの分だけ、後ろ側が切れる(読み始めは素材の頭側なので変わらない)
        if !reverse {
            *offset_samples += cut as u64;
        }
    }
    Ok(Some(new))
}

fn side_at(data: &SampleData, i: usize) -> f32 {
    data.side
        .as_ref()
        .and_then(|s| s.get(i))
        .map_or(0.0, |s| s.abs())
}

/// 区間の音量を変えたクリップ(区間に素材が無ければ None)。`db` が None なら無音
fn change_gain(
    w: &mut Writer,
    clip: &Clip,
    range: Option<(Tick, Tick)>,
    db: Option<f32>,
) -> Result<Option<Clip>, String> {
    let ClipContent::Audio {
        asset,
        offset_samples,
        stretch,
        reverse,
        ..
    } = &clip.content
    else {
        return Ok(None);
    };
    let (from, to) = range.map_or((clip.start, clip.end()), |(a, b)| {
        (a.max(clip.start), b.min(clip.end()))
    });
    if from >= to {
        return Ok(None);
    }
    let data = w.source(asset)?;
    let sr = data.sample_rate as f64;
    let offset = *offset_samples as f64;
    let secs = |t: Tick| material_secs(w.project, clip, stretch, t) * sr;
    let span = secs(clip.end());
    // 素材の中の範囲と、それぞれの端がクリップの途中か(途中ならなめらかにつなぐ)
    let (inner_a, inner_b) = (from > clip.start, to < clip.end());
    let (a, b, soft_a, soft_b) = if *reverse {
        (
            offset + span - secs(to),
            offset + span - secs(from),
            inner_b,
            inner_a,
        )
    } else {
        (offset + secs(from), offset + secs(to), inner_a, inner_b)
    };
    let len = data.frames.len();
    let a = (a.max(0.0).round() as usize).min(len);
    let b = (b.max(0.0).round() as usize).min(len);
    if a >= b {
        return Ok(None);
    }
    let target = db.map_or(0.0, |db| 10f32.powf(db / 20.0));
    let ramp = ((EDGE_SECS * sr) as usize).min((b - a) / 2).max(1);
    let smooth = |k: usize| {
        let x = ((k as f32 + 0.5) / ramp as f32).min(1.0);
        x * x * (3.0 - 2.0 * x)
    };
    let gain = |i: usize| {
        let mut x = 1.0f32;
        if soft_a {
            x = x.min(smooth(i - a));
        }
        if soft_b {
            x = x.min(smooth(b - 1 - i));
        }
        1.0 + (target - 1.0) * x
    };
    // クリップの前後 10 秒だけ残して書く(長い曲から短く切ったクリップで、曲全体を書かない)
    let keep = (KEEP_SECS * sr) as usize;
    let lo = (*offset_samples as usize).min(len).saturating_sub(keep);
    let hi = ((offset + span) as usize).saturating_add(keep).min(len);
    let apply = |x: &[f32]| -> Vec<f32> {
        (lo..hi)
            .map(|i| {
                if (a..b).contains(&i) {
                    x[i] * gain(i)
                } else {
                    x[i]
                }
            })
            .collect()
    };
    let mid = apply(&data.frames);
    let side = data.side.as_deref().map(apply);
    let id = w.add_wave(&mid, side.as_deref(), sr.round() as u32)?;
    let mut new = clip.clone();
    if let ClipContent::Audio {
        asset,
        offset_samples,
        ..
    } = &mut new.content
    {
        *asset = id;
        *offset_samples -= lo as u64;
    }
    Ok(Some(new))
}

/// 焼き込んだ 1 クリップ
struct BakedClip {
    clip: Clip,
    stereo: bool,
}

/// トラックのエフェクトを焼き込む
fn bake(mut w: Writer, targets: &[&Clip], track_fx: BakedFx) -> Result<ClipEdited, String> {
    let project = w.project;
    let bank = glaux_engine::SampleBank::for_offline(project, w.dir);
    let (mut clips, mut new_tracks, mut bypassed) = (Vec::new(), Vec::new(), Vec::new());
    let mut names = Vec::new();
    for (index, track) in project.tracks.iter().enumerate() {
        let mine: Vec<&Clip> = targets
            .iter()
            .copied()
            .filter(|c| track.clips.iter().any(|x| x.id == c.id))
            .collect();
        if mine.is_empty() {
            continue;
        }
        let fx = active_effects(track);
        if fx.is_empty() {
            return Err(glaux_core::tr!(
                "「{}」に、効いているエフェクトがありません",
                "\"{}\" has no active effects",
                track.name
            ));
        }
        if track.reference {
            return Err(glaux_core::tr!(
                "参考曲のトラックには焼き込めません",
                "Effects can't be baked on a reference track"
            ));
        }
        let rest = track.clips.len() > mine.len();
        let own_track = rest && track_fx == BakedFx::Auto;
        let is_stereo = |c: &Clip| {
            matches!(&c.content, ClipContent::Audio { asset, .. }
                if bank.get(asset).is_some_and(|d| d.side.is_some()))
        };
        let mut baked = Vec::new();
        for clip in &mine {
            // 余韻でクリップを伸ばせるのは、置き先のトラックで次のクリップが始まるまで
            let limit = track
                .clips
                .iter()
                .filter(|c| c.start >= clip.end() && c.id != clip.id)
                .filter(|c| !own_track || mine.iter().any(|m| m.id == c.id))
                .map(|c| c.start)
                .min();
            baked.push(bake_clip(&mut w, track, clip, limit, &bank)?);
        }
        // 音量・パンの前後が変わらないように: モノラルのトラックは中央で −3 dB のパン、ステレオは 0 dB の釣り合い。
        // 焼き込みでモノラル ⇔ ステレオが変わったら、その差をクリップの音量で打ち消す
        let before = track.clips.iter().any(is_stereo);
        let after = baked.iter().any(|b| b.stereo)
            || (!own_track
                && track
                    .clips
                    .iter()
                    .filter(|c| mine.iter().all(|m| m.id != c.id))
                    .any(is_stereo));
        let comp = pan_law_db(track.pan, before) - pan_law_db(track.pan, after);
        let dest = own_track.then(TrackId::new);
        if let Some(id) = &dest {
            w.commands.push(Command::AddTrack {
                track: dry_copy(track, id.clone()),
                index: Some(index + 1 + new_tracks.len()),
            });
        }
        for BakedClip { mut clip, .. } in baked {
            if let ClipContent::Audio { gain_db, .. } = &mut clip.content {
                *gain_db = comp;
            }
            if let Some(id) = &dest {
                w.commands.push(Command::MoveClip {
                    id: clip.id.clone(),
                    start: clip.start,
                    track: Some(id.clone()),
                });
            }
            clips.push(clip.id.clone());
            w.commands.push(Command::ReplaceClip {
                id: clip.id.clone(),
                clip,
            });
        }
        if let Some(id) = dest {
            new_tracks.push(id);
        } else if track_fx != BakedFx::Keep {
            if track.fx_links.is_some() {
                // 線の表があるトラックは、入力を出口へ直につなぐ(分岐のあるつなぎ方でバイパスにすると、
                // 分かれた数だけ原音が重なる)。エフェクトの設定は残る
                w.commands.push(Command::SetFxLinks {
                    track: Some(track.id.clone()),
                    links: Some(vec![FxLink::new(FxNode::Input, FxNode::Output)]),
                });
            } else {
                w.commands
                    .extend(fx.iter().map(|id| Command::SetEffectBypass {
                        id: id.clone(),
                        bypass: true,
                    }));
            }
            bypassed.push(track.id.clone());
        }
        names.push(track.name.clone());
    }
    Ok(ClipEdited {
        commands: w.commands,
        label: glaux_core::tr!(
            "「{}」のエフェクトをクリップに焼き込む",
            "Bake the effects of \"{}\" into the clip",
            names.join("・")
        ),
        clips,
        new_tracks,
        bypassed,
    })
}

/// 効いている(切ってなく、入力から出口までつながっている)エフェクト
fn active_effects(track: &Track) -> Vec<glaux_core::FxId> {
    let on = sounding(&track.links());
    track
        .effects
        .iter()
        .filter(|e| !e.bypass && !e.ui.parked && on.contains(&e.id))
        .map(|e| e.id.clone())
        .collect()
}

/// パンのかけ方による、左右を合わせた音量の違い(dB)。モノラルは等パワー(左右の 2 乗の和が 1)、
/// ステレオは左右の釣り合い(中央で 2)
fn pan_law_db(pan: f32, stereo: bool) -> f32 {
    if !stereo {
        return 0.0;
    }
    let far = (pan.abs().min(1.0) * std::f32::consts::FRAC_PI_2).cos();
    10.0 * (1.0 + far * far).log10()
}

/// エフェクトの無い、同じ音量・パン・送り・出力先のトラック(クリップは写さない)
fn dry_copy(track: &Track, id: TrackId) -> Track {
    // マクロが音量・パンを動かしていれば、その値で
    let src = track.with_macros_applied();
    let mut t = Track::new(
        id,
        glaux_core::tr!("{}(焼き込み)", "{} (baked)", track.name),
        TrackKind::Audio,
    );
    t.color = src.color.clone();
    t.mute = src.mute;
    t.solo = src.solo;
    t.volume_db = src.volume_db;
    t.pan = src.pan;
    t.sends = src.sends.clone();
    t.output = src.output.clone();
    t.automation = src
        .automation
        .iter()
        .filter(|l: &&AutomationLane| matches!(l.target, ParamPath::Track { .. }))
        .cloned()
        .collect();
    t
}

/// 1 クリップだけをトラックのエフェクトに通し、フェーダーの前の音を新しい素材にする
fn bake_clip(
    w: &mut Writer,
    track: &Track,
    clip: &Clip,
    limit: Option<Tick>,
    bank: &glaux_engine::SampleBank,
) -> Result<BakedClip, String> {
    let ClipContent::Audio { asset, stretch, .. } = &clip.content else {
        return Err(format!("{} は音声クリップではありません", clip.id));
    };
    let project = w.project;
    let tm = &project.tempo_map;
    let source_rate = project.assets.get(asset).map_or(48_000, |a| a.sample_rate);
    // 素材のサンプルレートのまま描く(読み替えの劣化が無い)。極端なレートはエフェクトが想定していない
    let rate = if (44_100..=96_000).contains(&source_rate) {
        source_rate
    } else {
        48_000
    };
    let solo = isolated(project, track, clip)?;
    let sr = rate as f64;
    let from = (tm.tick_to_seconds(clip.start) * sr) as u64;
    let end_secs = tm.tick_to_seconds(clip.end());
    let end = (end_secs * sr) as u64;
    let to = match limit {
        Some(t) => end.max((tm.tick_to_seconds(t) * sr) as u64),
        None => u64::MAX,
    }
    .min(end + (TAIL_SECS * sr) as u64);
    let out = glaux_engine::render_prefader(&solo, &track.id, sr, bank, from, to)
        .map_err(|e| format!("「{}」を描き出せません: {e}", clip.name))?;
    let (pairs, _) = out.as_chunks::<2>();
    let body = (end - from) as usize;
    let last = pairs
        .iter()
        .rposition(|[l, r]| l.abs().max(r.abs()) > TAIL_LEVEL)
        .map_or(0, |i| i + 1);
    let tail = last.saturating_sub(body);
    let mut new = clip.clone();
    let frames = if tail as f64 > TAIL_MIN_SECS * sr {
        let at = tm.seconds_to_tick(end_secs + tail as f64 / sr);
        new.length = limit.map_or(at, |l| at.min(l)).max(clip.end()) - clip.start;
        body + tail
    } else {
        body
    };
    // 補間が次の点まで読むので、少し余分に持つ
    let pairs = &pairs[..(frames + 4).min(pairs.len())];
    let stereo = pairs.iter().any(|[l, r]| (l - r).abs() >= 1e-6);
    let mid: Vec<f32> = pairs.iter().map(|[l, r]| (l + r) * 0.5).collect();
    let side: Option<Vec<f32>> = stereo.then(|| pairs.iter().map(|[l, r]| (l - r) * 0.5).collect());
    let id = w.add_wave(&mid, side.as_deref(), rate)?;
    // 焼き込んだ音は今のテンポで鳴る形。テンポ追従のクリップは、クリップの間でテンポが変わらなければ
    // 今のテンポを元のテンポとして追従を続ける
    let bpm = tm.bpm_at(clip.start);
    let steady = tm
        .events()
        .iter()
        .all(|e| e.tick <= clip.start || e.tick >= new.end() || e.bpm == bpm);
    let follow =
        matches!(stretch, Stretch::Follow { .. }) && steady && Stretch::BPM_RANGE.contains(&bpm);
    new.content = ClipContent::Audio {
        asset: id,
        offset_samples: 0,
        gain_db: 0.0,
        fade_in_ms: 0.0,
        fade_out_ms: 0.0,
        fade_in_curve: FadeCurve::Linear,
        fade_out_curve: FadeCurve::Linear,
        stretch: if follow {
            Stretch::Follow { original_bpm: bpm }
        } else {
            Stretch::None
        },
        stretch_quality: StretchQuality::Standard,
        reverse: false,
        pitch_semitones: 0.0,
    };
    Ok(BakedClip { clip: new, stereo })
}

/// `clip` だけがトラックのエフェクトを通って鳴る曲。サイドチェインの元のトラックは、キーとしてだけ残す
fn isolated(project: &Project, track: &Track, clip: &Clip) -> Result<Project, String> {
    let on: HashSet<_> = active_effects(track).into_iter().collect();
    let mut keys = HashSet::new();
    for e in track.effects.iter().filter(|e| on.contains(&e.id)) {
        let (PluginSource::Builtin { .. }, Some(ParamValue::Enum(src))) =
            (&e.source, e.params.get("source"))
        else {
            continue;
        };
        let Some(key) = project.tracks.iter().find(|t| t.id.as_str() == src) else {
            continue;
        };
        if key.kind == TrackKind::Bus {
            return Err(glaux_core::tr!(
                "バス「{}」をサイドチェインの元にしたエフェクトは焼き込めません(元をトラックにするか、そのエフェクトを切ってください)",
                "Effects keyed from the bus \"{}\" can't be baked (use a track as the key, or bypass that effect)",
                key.name
            ));
        }
        keys.insert(key.id.clone());
    }
    let mut p = Project::new("");
    p.ppq = project.ppq;
    p.tempo_map = project.tempo_map.clone();
    p.time_sig_map = project.time_sig_map.clone();
    p.assets = project.assets.clone();
    for t in &project.tracks {
        if t.id == track.id {
            let mut t = track.shell();
            t.mute = false;
            t.solo = true;
            t.sends.clear();
            t.output = None;
            t.clips = vec![clip.clone()];
            p.tracks.push(t);
        } else if keys.contains(&t.id) {
            let mut t = t.clone();
            t.solo = false;
            t.sends.clear();
            t.output = None;
            p.tracks.push(t);
        }
    }
    Ok(p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use glaux_core::{Author, Effect, FxId, Session};
    use std::slice::from_ref as one;

    const SR: u32 = 48_000;

    /// 16bit に丸めずに書く(比べやすいように)
    fn wav(dir: &Path, name: &str, mid: &[f32], side: Option<&[f32]>) -> ImportedSample {
        let path = dir.join(name);
        crate::stems::write_wav_ms(&path, mid, side, SR).unwrap();
        import_wav(dir, &path).unwrap()
    }

    fn sine(freq: f32, amp: f32, secs: f32) -> Vec<f32> {
        (0..(SR as f32 * secs) as usize)
            .map(|i| amp * (std::f32::consts::TAU * freq * i as f32 / SR as f32).sin())
            .collect()
    }

    /// `at` に素材を置いた曲。`length` は tick
    fn place(s: &mut Session, track: &TrackId, a: &ImportedSample, at: u64, length: u64) -> ClipId {
        let id = ClipId::new();
        if !s.project().assets.contains_key(&a.id) {
            let add = Command::AddAsset {
                id: a.id.clone(),
                asset: a.asset.clone(),
            };
            s.apply(add, Author::Human, "a").unwrap();
        }
        let clip = Clip::new_audio(id.clone(), "voice", Tick(at), Tick(length), a.id.clone());
        let add = Command::AddClip {
            track: track.clone(),
            clip,
        };
        s.apply(add, Author::Human, "c").unwrap();
        id
    }

    fn session() -> (Session, TrackId) {
        let mut p = Project::new("t");
        let track = Track::new(TrackId::new(), "Voice", TrackKind::Audio);
        let id = track.id.clone();
        p.tracks.push(track);
        (Session::new(p), id)
    }

    fn set(s: &mut Session, id: &ClipId, f: impl FnOnce(&mut Clip)) {
        let mut clip = s.project().clip(id).unwrap().1.clone();
        f(&mut clip);
        let id = id.clone();
        s.apply(Command::ReplaceClip { id, clip }, Author::Human, "e")
            .unwrap();
    }

    fn edit(s: &mut Session, dir: &Path, ids: &[ClipId], e: &ClipEdit) -> ClipEdited {
        let r = edit_clips(s.project(), dir, ids, e).unwrap();
        s.apply(
            Command::batch(r.label.clone(), r.commands.clone()),
            Author::Human,
            r.label.clone(),
        )
        .unwrap();
        r
    }

    /// 曲の音(ステレオ)。`secs` の長さに揃える
    fn heard(p: &Project, dir: &Path, secs: f64) -> Vec<[f32; 2]> {
        let bank = glaux_engine::SampleBank::for_offline(p, dir);
        let mut y =
            glaux_engine::export::render(p, SR as f64, &bank, Some((0.0, secs)), false).unwrap();
        y.resize((secs * SR as f64) as usize * 2, 0.0);
        y.as_chunks::<2>().0.to_vec()
    }

    /// `b` を基準にした、`a` との差の大きさ(dB)
    fn diff_db(a: &[[f32; 2]], b: &[[f32; 2]]) -> f64 {
        let (mut d, mut r) = (0.0f64, 0.0f64);
        for (x, y) in a.iter().zip(b) {
            for c in 0..2 {
                d += ((x[c] - y[c]) as f64).powi(2);
                r += (y[c] as f64).powi(2);
            }
        }
        10.0 * (d.max(1e-30) / r.max(1e-30)).log10()
    }

    fn offset_of(c: &Clip) -> u64 {
        match &c.content {
            ClipContent::Audio { offset_samples, .. } => *offset_samples,
            _ => panic!(),
        }
    }

    fn trim(keep_timing: bool) -> ClipEdit {
        ClipEdit::TrimSilence {
            threshold_db: SILENCE_DB,
            keep_timing,
        }
    }

    /// 最初に鳴った位置(秒)
    fn onset(y: &[[f32; 2]]) -> f64 {
        y.iter().position(|f| f[0].abs() > 0.01).unwrap() as f64 / SR as f64
    }

    /// 頭 200ms が無音(小さな雑音入り)で、1 秒鳴る素材
    fn late_voice(dir: &Path) -> ImportedSample {
        let mut x: Vec<f32> = (0..9_600)
            .map(|i| if i % 2 == 0 { 0.0005 } else { -0.0005 })
            .collect();
        x.extend((0..48_000).map(|i| 0.5 * (i as f32 * 0.06 + 1.0).sin()));
        wav(dir, "late.wav", &x, None)
    }

    #[test]
    fn trimming_removes_exactly_the_leading_silence() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut s, t) = session();
        let a = late_voice(tmp.path());
        // 120 BPM: 1 拍 = 0.5 秒。1.2 秒の素材を 2 拍目から
        let id = place(&mut s, &t, &a, 960, 2_304);
        let before = s.project().clone();
        edit(&mut s, tmp.path(), one(&id), &trim(false));
        let c = s.project().clip(&id).unwrap().1.clone();
        // 200ms から余裕の 5ms を引いた 195ms を切る。頭の位置はそのままで、終わりは同じ音で終わる
        assert_eq!(offset_of(&c), 9_600 - 240);
        assert_eq!(c.start, Tick(960));
        assert!(
            (c.length.0 as i64 - (2_304 - 374)).abs() <= 1,
            "{:?}",
            c.length
        );
        let y = heard(s.project(), tmp.path(), 2.5);
        assert!((onset(&y) - 0.505).abs() < 0.0005, "{}", onset(&y));
        s.undo().unwrap();
        assert_eq!(*s.project(), before);

        // 位置をそのままにすると、鳴り方は変わらずクリップの頭だけが詰まる
        let was = heard(s.project(), tmp.path(), 2.5);
        edit(&mut s, tmp.path(), one(&id), &trim(true));
        let c = s.project().clip(&id).unwrap().1.clone();
        assert!(c.start > Tick(1_320) && c.end() == Tick(960 + 2_304));
        let now = heard(s.project(), tmp.path(), 2.5);
        assert!((onset(&now) - 0.7).abs() < 0.0005);
        assert!(diff_db(&now, &was) < -40.0, "{}", diff_db(&now, &was));

        // もう切る所が無い
        assert!(edit_clips(s.project(), tmp.path(), &[id], &trim(false)).is_err());
    }

    #[test]
    fn trimming_works_on_reversed_and_tempo_synced_clips() {
        let tmp = tempfile::tempdir().unwrap();
        // 逆再生: 素材の後ろの 200ms の無音が、聞こえる頭の無音になる
        let mut x: Vec<f32> = (0..48_000).map(|i| 0.5 * (i as f32 * 0.06).sin()).collect();
        x.extend(vec![0.0; 9_600]);
        let a = wav(tmp.path(), "tail.wav", &x, None);
        let (mut s, t) = session();
        let id = place(&mut s, &t, &a, 0, 2_304);
        set(&mut s, &id, |c| {
            if let ClipContent::Audio { reverse, .. } = &mut c.content {
                *reverse = true;
            }
        });
        assert!((onset(&heard(s.project(), tmp.path(), 2.0)) - 0.2).abs() < 0.001);
        edit(&mut s, tmp.path(), one(&id), &trim(false));
        let y = heard(s.project(), tmp.path(), 2.0);
        assert!((onset(&y) - 0.005).abs() < 0.001, "{}", onset(&y));
        // 最後まで鳴って終わる(素材の頭が鳴り終わり)
        let last = y.iter().rposition(|f| f[0].abs() > 0.01).unwrap() as f64 / SR as f64;
        assert!((last - 1.005).abs() < 0.005, "{last}");

        // テンポ追従: 60 BPM の素材を 120 BPM の曲で(2 倍速)。無音は聞こえる 100ms 分
        let a = late_voice(tmp.path());
        let (mut s, t) = session();
        let id = place(&mut s, &t, &a, 0, 1_152);
        set(&mut s, &id, |c| {
            if let ClipContent::Audio { stretch, .. } = &mut c.content {
                *stretch = Stretch::Follow { original_bpm: 60.0 };
            }
        });
        edit(&mut s, tmp.path(), one(&id), &trim(false));
        let c = s.project().clip(&id).unwrap().1;
        assert_eq!(offset_of(c), 9_600 - 240);
        assert!(
            (c.length.0 as i64 - (1_152 - 187)).abs() <= 1,
            "{:?}",
            c.length
        );
    }

    #[test]
    fn a_quiet_clip_is_trimmed_by_its_heard_level() {
        let tmp = tempfile::tempdir().unwrap();
        let a = late_voice(tmp.path());
        let (mut s, t) = session();
        let id = place(&mut s, &t, &a, 0, 2_304);
        // 雑音(−66 dBFS)を +24 dB 持ち上げると −42 dBFS で、しきい値を超える
        set(&mut s, &id, |c| {
            if let ClipContent::Audio { gain_db, .. } = &mut c.content {
                *gain_db = 24.0;
            }
        });
        assert!(edit_clips(s.project(), tmp.path(), one(&id), &trim(false)).is_err());
        let loose = ClipEdit::TrimSilence {
            threshold_db: -30.0,
            keep_timing: false,
        };
        edit(&mut s, tmp.path(), one(&id), &loose);
        assert_eq!(offset_of(s.project().clip(&id).unwrap().1), 9_600 - 240);
    }

    #[test]
    fn silencing_and_gain_change_only_the_range() {
        let tmp = tempfile::tempdir().unwrap();
        // 左右で違う音(M/S)
        let a = wav(
            tmp.path(),
            "st.wav",
            &sine(220.0, 0.3, 2.0),
            Some(&sine(330.0, 0.2, 2.0)),
        );
        for reversed in [false, true] {
            let (mut s, t) = session();
            let id = place(&mut s, &t, &a, 0, 3_840);
            set(&mut s, &id, |c| {
                if let ClipContent::Audio { reverse, .. } = &mut c.content {
                    *reverse = reversed;
                }
            });
            let before = s.project().clone();
            let was = heard(&before, tmp.path(), 2.0);
            let quiet = 10f32.powf(-12.0 / 20.0);
            for (db, k) in [(None, 0.0), (Some(-12.0), quiet)] {
                // 0.5〜1.0 秒
                let e = ClipEdit::Gain {
                    range: Some((Tick(960), Tick(1_920))),
                    db,
                };
                let r = edit(&mut s, tmp.path(), one(&id), &e);
                assert_eq!(r.commands.len(), 2, "素材の登録とクリップの差し替え");
                let now = heard(s.project(), tmp.path(), 2.0);
                let part = |y: &[[f32; 2]], a: usize, b: usize| y[a..b].to_vec();
                // 範囲の外は変わらない
                for (a, b) in [(0, 23_990), (48_010, 95_000)] {
                    let d = diff_db(&part(&now, a, b), &part(&was, a, b));
                    assert!(d < -80.0, "{d}");
                }
                // 範囲の中(境目の 5ms を除く)は左右とも同じ倍率
                for i in 24_300..47_700 {
                    for c in 0..2 {
                        assert!((now[i][c] - was[i][c] * k).abs() < 1e-3, "{i}");
                    }
                }
                // 境目に段差が無い: 隣のサンプルとの差が、元の波形の最大の傾きから大きく外れない
                let step = |y: &[[f32; 2]]| {
                    y[100..95_000]
                        .windows(2)
                        .map(|w| (w[1][0] - w[0][0]).abs())
                        .fold(0.0f32, f32::max)
                };
                assert!(
                    step(&now) < step(&was) * 1.3,
                    "{} {}",
                    step(&now),
                    step(&was)
                );
                s.undo().unwrap();
                assert_eq!(*s.project(), before);
                assert_eq!(heard(s.project(), tmp.path(), 2.0), was);
            }
            // 範囲を省くとクリップ全体
            edit(
                &mut s,
                tmp.path(),
                one(&id),
                &ClipEdit::Gain {
                    range: None,
                    db: Some(-12.0),
                },
            );
            let now = heard(s.project(), tmp.path(), 2.0);
            let want: Vec<_> = was.iter().map(|f| f.map(|v| v * quiet)).collect();
            assert!(diff_db(&now, &want) < -60.0);
            // クリップに掛からない範囲
            let away = ClipEdit::Gain {
                range: Some((Tick(9_600), Tick(10_000))),
                db: None,
            };
            assert!(edit_clips(s.project(), tmp.path(), &[id], &away).is_err());
        }
    }

    #[test]
    fn rewriting_keeps_only_the_neighborhood_of_the_clip() {
        let tmp = tempfile::tempdir().unwrap();
        let a = wav(tmp.path(), "long.wav", &sine(220.0, 0.3, 40.0), None);
        let (mut s, t) = session();
        let id = place(&mut s, &t, &a, 0, 1_920);
        set(&mut s, &id, |c| {
            if let ClipContent::Audio { offset_samples, .. } = &mut c.content {
                *offset_samples = 20 * SR as u64;
            }
        });
        let was = heard(s.project(), tmp.path(), 1.0);
        let e = ClipEdit::Gain {
            range: Some((Tick(960), Tick(1_920))),
            db: None,
        };
        edit(&mut s, tmp.path(), one(&id), &e);
        let c = s.project().clip(&id).unwrap().1;
        assert_eq!(offset_of(c), 10 * SR as u64);
        let ClipContent::Audio { asset, .. } = &c.content else {
            panic!()
        };
        assert_eq!(s.project().assets[asset].frames, 21 * SR as u64);
        let now = heard(s.project(), tmp.path(), 1.0);
        assert!(diff_db(&now[..23_900], &was[..23_900]) < -80.0);
    }

    fn fx(name: &str, params: &[(&str, f64)]) -> Effect {
        let mut e = Effect::builtin(FxId::new(), name);
        for (k, v) in params {
            e.params.insert((*k).into(), ParamValue::Float(*v));
        }
        e
    }

    fn with_fx(s: &mut Session, track: &TrackId, effects: Vec<Effect>) {
        let mut p = s.project().clone();
        let t = p.tracks.iter_mut().find(|t| &t.id == track).unwrap();
        t.effects = effects;
        *s = Session::new(p);
    }

    fn bake_as(track_fx: BakedFx) -> ClipEdit {
        ClipEdit::BakeEffects { track_fx }
    }

    /// `b` が `a` より何サンプル遅れているか
    fn lag_of(a: &[[f32; 2]], b: &[[f32; 2]]) -> usize {
        let part = 24_000..34_000;
        (0..2_000)
            .min_by(|&x, &y| {
                let d = |k: usize| diff_db(&b[part.start + k..part.end + k], &a[part.clone()]);
                d(x).total_cmp(&d(y))
            })
            .unwrap()
    }

    #[test]
    fn baking_takes_out_the_lookahead_delay() {
        let tmp = tempfile::tempdir().unwrap();
        let a = wav(tmp.path(), "m.wav", &sine(220.0, 0.2, 1.0), None);
        let (mut s, t) = session();
        let id = place(&mut s, &t, &a, 960, 1_920);
        let plain = heard(s.project(), tmp.path(), 2.0);
        // 何も抑えないリミッタ: 先読みで遅れるだけなので、焼き込むと元の音とぴったり重なる
        let limiter = fx("limiter", &[("input_db", 0.0), ("ceiling_db", 0.0)]);
        with_fx(&mut s, &t, vec![limiter]);
        assert!(diff_db(&heard(s.project(), tmp.path(), 2.0), &plain) > -20.0);
        edit(&mut s, tmp.path(), &[id], &bake_as(BakedFx::Auto));
        let d = diff_db(&heard(s.project(), tmp.path(), 2.0), &plain);
        assert!(d < -45.0, "{d}");
    }

    #[test]
    fn baking_sounds_the_same_and_undoes() {
        let tmp = tempfile::tempdir().unwrap();
        let mono = wav(tmp.path(), "m.wav", &sine(220.0, 0.3, 1.0), None);
        let stereo = wav(
            tmp.path(),
            "s.wav",
            &sine(220.0, 0.3, 1.0),
            Some(&sine(330.0, 0.2, 1.0)),
        );
        let chains: [(&str, Vec<Effect>); 3] = [
            (
                "eq",
                vec![fx("eq", &[("low_gain_db", 9.0), ("low_freq", 250.0)])],
            ),
            // 先読みの遅れ・モノラルからステレオへの広がり・余韻
            (
                "limiter",
                vec![fx("limiter", &[("input_db", 12.0), ("ceiling_db", -6.0)])],
            ),
            (
                "reverb",
                vec![fx("reverb", &[("mix", 0.4), ("modulation", 0.0)])],
            ),
        ];
        for (name, chain) in chains {
            for (source, pan) in [(&mono, 0.0), (&mono, -0.4), (&stereo, 0.3)] {
                let (mut s, t) = session();
                let id = place(&mut s, &t, source, 960, 1_920);
                with_fx(&mut s, &t, chain.clone());
                let mut p = s.project().clone();
                (p.tracks[0].pan, p.tracks[0].volume_db) = (pan, -3.0);
                s = Session::new(p);
                set(&mut s, &id, |c| {
                    if let ClipContent::Audio {
                        gain_db,
                        fade_in_ms,
                        fade_in_curve,
                        ..
                    } = &mut c.content
                    {
                        (*gain_db, *fade_in_ms) = (-4.0, 80.0);
                        *fade_in_curve = FadeCurve::SCurve;
                    }
                });
                let before = s.project().clone();
                let was = heard(&before, tmp.path(), 4.0);
                let r = edit(&mut s, tmp.path(), one(&id), &bake_as(BakedFx::Auto));
                assert_eq!(r.bypassed, one(&t));
                assert!(r.new_tracks.is_empty());
                assert!(s.project().tracks[0].effects.iter().all(|e| e.bypass));
                let now = heard(s.project(), tmp.path(), 4.0);
                // 先読みのあるエフェクトは、元の書き出しでは曲全体が遅れの分だけ後ろにずれている
                let lag = if name == "limiter" {
                    lag_of(&now, &was)
                } else {
                    0
                };
                // 終わりの 30ms 以内の短い響きは残さない(クリップの長さを変えないため)
                let end = if name == "reverb" {
                    now.len() - lag
                } else {
                    71_990
                };
                let d = diff_db(&now[..end], &was[lag..lag + end]);
                // モノラルの素材を左右に広げる残響は、パンの掛かり方(等パワー → 釣り合い)が変わる分だけ
                // 端に寄せたときに差が出る
                let limit = if name == "reverb" && pan != 0.0 {
                    -12.0
                } else {
                    -45.0
                };
                println!("{name} pan {pan}: 差 {d:.1} dB(遅れ {lag})");
                assert!(d < limit, "{name} pan {pan}: {d}");
                if name == "reverb" {
                    assert!(s.project().clip(&id).unwrap().1.end() > Tick(2_880), "余韻");
                }
                s.undo().unwrap();
                assert_eq!(*s.project(), before);
                assert_eq!(heard(s.project(), tmp.path(), 4.0), was);
            }
        }
    }

    #[test]
    fn baking_one_of_several_clips_moves_it_to_a_dry_track() {
        let tmp = tempfile::tempdir().unwrap();
        let a = wav(tmp.path(), "m.wav", &sine(220.0, 0.3, 1.0), None);
        let (mut s, t) = session();
        let first = place(&mut s, &t, &a, 0, 1_920);
        let second = place(&mut s, &t, &a, 3_840, 1_920);
        with_fx(
            &mut s,
            &t,
            vec![fx("eq", &[("low_gain_db", 9.0), ("low_freq", 250.0)])],
        );
        let before = s.project().clone();
        let was = heard(&before, tmp.path(), 4.0);
        let r = edit(&mut s, tmp.path(), one(&first), &bake_as(BakedFx::Auto));
        // 元のトラックのエフェクトはそのままで、焼き込んだクリップはエフェクトの無いトラックへ
        assert!(r.bypassed.is_empty());
        let p = s.project();
        assert_eq!(p.tracks.len(), 2);
        assert_eq!(p.tracks[1].id, r.new_tracks[0]);
        assert!(p.tracks[1].effects.is_empty() && !p.tracks[0].effects[0].bypass);
        assert_eq!(p.clip(&first).unwrap().0.id, r.new_tracks[0]);
        assert_eq!(p.clip(&second).unwrap().0.id, t);
        let now = heard(p, tmp.path(), 4.0);
        let d = diff_db(&now[..47_990], &was[..47_990]);
        assert!(d < -45.0, "{d}");
        assert!(diff_db(&now[90_000..], &was[90_000..]) < -80.0);
        s.undo().unwrap();
        assert_eq!(*s.project(), before);

        // keep はエフェクトに触らない(もう一度掛かる)、bypass は残りのクリップごと切る
        let r = edit_clips(&before, tmp.path(), one(&first), &bake_as(BakedFx::Keep)).unwrap();
        assert!(r.new_tracks.is_empty() && r.bypassed.is_empty());
        let r = edit_clips(&before, tmp.path(), &[first], &bake_as(BakedFx::Bypass)).unwrap();
        assert_eq!(r.bypassed, [t]);
    }

    #[test]
    fn baking_a_branched_chain_leaves_one_dry_path() {
        let tmp = tempfile::tempdir().unwrap();
        let a = wav(tmp.path(), "m.wav", &sine(220.0, 0.2, 1.0), None);
        let (mut s, t) = session();
        let id = place(&mut s, &t, &a, 0, 1_920);
        let (x, y) = (
            fx("eq", &[("low_gain_db", 9.0)]),
            fx("eq", &[("high_gain_db", 6.0)]),
        );
        let links = vec![
            FxLink::new(FxNode::Input, FxNode::Fx(x.id.clone())),
            FxLink::new(FxNode::Input, FxNode::Fx(y.id.clone())),
            FxLink::new(FxNode::Fx(x.id.clone()), FxNode::Output),
            FxLink::new(FxNode::Fx(y.id.clone()), FxNode::Output),
        ];
        with_fx(&mut s, &t, vec![x, y]);
        let mut p = s.project().clone();
        p.tracks[0].fx_links = Some(links);
        let mut s = Session::new(p);
        let before = s.project().clone();
        let was = heard(&before, tmp.path(), 2.0);
        edit(&mut s, tmp.path(), &[id], &bake_as(BakedFx::Auto));
        let d = diff_db(
            &heard(s.project(), tmp.path(), 2.0)[..47_990],
            &was[..47_990],
        );
        assert!(d < -45.0, "{d}");
        s.undo().unwrap();
        assert_eq!(*s.project(), before);
    }

    #[test]
    fn wrong_requests_are_explained() {
        let tmp = tempfile::tempdir().unwrap();
        let a = wav(tmp.path(), "m.wav", &sine(220.0, 0.2, 1.0), None);
        let (mut s, t) = session();
        let id = place(&mut s, &t, &a, 0, 1_920);
        let run = |ids: &[ClipId], e: &ClipEdit| edit_clips(s.project(), tmp.path(), ids, e).err();
        assert!(
            run(one(&id), &bake_as(BakedFx::Auto)).is_some(),
            "エフェクト無し"
        );
        assert!(run(&[], &trim(false)).is_some());
        assert!(run(&[ClipId::new()], &trim(false)).is_some());
        let parse = |action, range, gain| ClipEdit::parse(action, range, gain, None, false, None);
        assert!(parse("gain_range", (None, None), None).is_err());
        assert!(parse("silence_range", (Some(0), None), None).is_err());
        assert!(parse("silence_range", (Some(9), Some(9)), None).is_err());
        assert!(parse("explode", (None, None), None).is_err());
        assert_eq!(parse("trim_silence", (None, None), None), Ok(trim(false)));
    }
}
