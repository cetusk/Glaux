//! CLAP プラグインのプリセットから、目標の音に近いものを探す。
//!
//! 1. 索引: プリセットを 1 つずつ C4 で 1 秒鳴らし(余韻込み 2 秒)、小さな要約
//!    (`sound_match::summary`)と CLAP の埋め込み(モデルがあれば)を設定フォルダのキャッシュに保存する。
//!    一度に作りきれない数でも、時間の上限までで区切って続きは次回に回す(何度でも続きから)。
//! 2. 絞り込み: 目標の要約・埋め込みとの近さの順位を足し合わせ(順位の融合)、上位の候補を選ぶ。
//! 3. 確かめ: 候補を目標と同じ高さ・長さで鳴らし直し、`sound_match::compare` の距離で並べ直す。

use glaux_engine::plugins::{render_presets, PresetRenderSpec};
use glaux_engine::sound_match;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

const INDEX_VERSION: u32 = 1;
const INDEX_PITCH: u8 = 60;
const RENDER_RATE: f64 = 48_000.0;

#[derive(Serialize, Deserialize, Default)]
struct IndexFile {
    version: u32,
    plugin_id: String,
    /// プリセット ID → 要約
    entries: BTreeMap<String, Entry>,
}

#[derive(Serialize, Deserialize, Clone)]
struct Entry {
    name: String,
    category: String,
    summary: Vec<f32>,
    /// CLAP の埋め込み(int8 + base64。値 = q / 127 × 0.35)。モデルが無いときに作った分は None
    #[serde(default, skip_serializing_if = "Option::is_none")]
    clap: Option<String>,
    /// 無音だった(鳴らない・効果音用など)
    #[serde(default)]
    silent: bool,
}

/// 索引の置き場所(`%APPDATA%\glaux\cache\presets\<プラグイン>.json`)。
fn index_path(plugin_id: &str) -> PathBuf {
    let safe: String = plugin_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    crate::presets::default_dir()
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_default()
        .join("cache")
        .join("presets")
        .join(format!("{safe}.json"))
}

/// 読み込んだ索引を持っておくプラグインの数(1 つで数千プリセット分の埋め込みを持つ)
const MAX_LOADED: usize = 16;

/// 読み込んだ索引((プラグイン, ファイルの更新時刻, 索引)。新しく使った順)。検索のたびに JSON を解析し直さない
#[derive(Default)]
struct Loaded(Vec<(String, std::time::SystemTime, std::sync::Arc<IndexFile>)>);

impl Loaded {
    /// 前に読んだもの(ファイルが変わっていなければ)
    fn get(
        &mut self,
        plugin_id: &str,
        mtime: std::time::SystemTime,
    ) -> Option<std::sync::Arc<IndexFile>> {
        let i = self
            .0
            .iter()
            .position(|(id, at, _)| id == plugin_id && *at == mtime)?;
        self.0[..=i].rotate_right(1);
        Some(self.0[0].2.clone())
    }

    fn remove(&mut self, plugin_id: &str) {
        self.0.retain(|(id, _, _)| id != plugin_id);
    }

    /// 覚える(前の版は置き換える)。[`MAX_LOADED`] を超えたら、いちばん使っていないものを捨てる
    fn insert(
        &mut self,
        plugin_id: &str,
        mtime: std::time::SystemTime,
        file: std::sync::Arc<IndexFile>,
    ) {
        self.remove(plugin_id);
        self.0.insert(0, (plugin_id.to_owned(), mtime, file));
        self.0.truncate(MAX_LOADED);
    }
}

static LOADED: std::sync::Mutex<Loaded> = std::sync::Mutex::new(Loaded(Vec::new()));

/// 読むだけの索引(ファイルが変わっていなければ前に読んだものを返す)
fn load_index_shared(plugin_id: &str) -> std::sync::Arc<IndexFile> {
    let mtime = std::fs::metadata(index_path(plugin_id))
        .and_then(|m| m.modified())
        .ok();
    let mut loaded = LOADED.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(f) = mtime.and_then(|t| loaded.get(plugin_id, t)) {
        return f;
    }
    let f = std::sync::Arc::new(load_index(plugin_id));
    match mtime {
        Some(t) => loaded.insert(plugin_id, t, f.clone()),
        None => loaded.remove(plugin_id),
    }
    f
}

fn load_index(plugin_id: &str) -> IndexFile {
    std::fs::read(index_path(plugin_id))
        .ok()
        .and_then(|b| serde_json::from_slice::<IndexFile>(&b).ok())
        .filter(|f| f.version == INDEX_VERSION && f.plugin_id == plugin_id)
        .unwrap_or_else(|| IndexFile {
            version: INDEX_VERSION,
            plugin_id: plugin_id.to_owned(),
            entries: BTreeMap::new(),
        })
}

fn save_index(f: &IndexFile) -> Result<(), String> {
    let path = index_path(&f.plugin_id);
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    // 一時ファイルの名前は書き込みごとに違う(ほかのプロセスが同じ索引を書いていても混ざらない)
    let bytes = serde_json::to_vec(f).map_err(|e| e.to_string())?;
    crate::store::write_atomic(&path, &bytes).map_err(|e| format!("{e:#}"))
}

/// 索引を作っている最中のプラグイン。同じプラグインの索引を 2 つ同時に作ると、同じプリセットを
/// 二重に鳴らすうえ、後から保存したほうが相手の分を消してしまう
struct Building {
    active: Mutex<BTreeSet<String>>,
    freed: Condvar,
}

/// 作っている印。捨てると(失敗しても)次の人が作れる
struct BuildPass<'a> {
    of: &'a Building,
    plugin_id: String,
}

static BUILDING: Building = Building::new();

impl Building {
    const fn new() -> Self {
        Building {
            active: Mutex::new(BTreeSet::new()),
            freed: Condvar::new(),
        }
    }

    /// `plugin_id` の番を取る。ほかで作っていれば `wait` まで待ち、それでも空かなければ None
    fn enter(&self, plugin_id: &str, wait: Duration) -> Option<BuildPass<'_>> {
        let until = Instant::now() + wait;
        let mut active = self.active.lock().unwrap_or_else(PoisonError::into_inner);
        while active.contains(plugin_id) {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            active = self
                .freed
                .wait_timeout(active, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        active.insert(plugin_id.to_owned());
        Some(BuildPass {
            of: self,
            plugin_id: plugin_id.to_owned(),
        })
    }
}

impl Drop for BuildPass<'_> {
    fn drop(&mut self) {
        self.of
            .active
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.plugin_id);
        self.of.freed.notify_all();
    }
}

fn encode_embedding(e: &[f32]) -> String {
    use base64::Engine;
    let q: Vec<u8> = e
        .iter()
        .map(|v| ((v / 0.35 * 127.0).round().clamp(-127.0, 127.0) as i8) as u8)
        .collect();
    base64::engine::general_purpose::STANDARD.encode(q)
}

fn decode_embedding(s: &str) -> Option<Vec<f32>> {
    use base64::Engine;
    let b = base64::engine::general_purpose::STANDARD.decode(s).ok()?;
    Some(b.iter().map(|v| *v as i8 as f32 / 127.0 * 0.35).collect())
}

fn round3(v: &[f32]) -> Vec<f32> {
    v.iter().map(|x| (x * 1000.0).round() / 1000.0).collect()
}

/// 索引の進み具合。
#[derive(Clone, Copy, Debug, Serialize)]
pub struct IndexProgress {
    /// 対象(絞り込み後)のプリセット数と、そのうち索引済みの数
    pub total: usize,
    pub indexed: usize,
    /// 今回新しく鳴らした数
    pub added: usize,
}

/// 対象のプリセットの索引を、`budget` 秒以内で作り足す。
///
/// 同じプラグインの索引をほかで作っている間は待つ(待った時間も `budget` に数える)。待っても
/// 空かなければ、今ある索引の進み具合だけを返す(続きは次に呼んだとき)
pub fn build_index(
    plugin_id: &str,
    category: Option<&str>,
    budget: Duration,
    progress: &mut dyn FnMut(IndexProgress),
) -> Result<IndexProgress, String> {
    let started = Instant::now();
    let list = glaux_engine::plugins::presets(plugin_id, false)?;
    let wanted: Vec<glaux_clap::PresetEntry> = list
        .iter()
        .filter(|p| category_matches(&p.category, category))
        .cloned()
        .collect();
    let pass = BUILDING.enter(plugin_id, budget);
    // 番を取ってから読む(待っている間に、相手が作った分を拾うため)
    let mut index = load_index(plugin_id);
    let missing: Vec<glaux_clap::PresetEntry> = wanted
        .iter()
        .filter(|p| !index.entries.contains_key(&p.id()))
        .cloned()
        .collect();
    let use_clap = glaux_ml::clap::available();
    let spec = PresetRenderSpec {
        pitch: INDEX_PITCH,
        velocity: 0.8,
        hold: 1.0,
        total: 2.0,
        sample_rate: RENDER_RATE,
    };
    let total = wanted.len();
    let mut indexed = total - missing.len();
    let mut added = 0;
    // 作り足すものが無い・番が来なかった・待っている間に時間を使い切った
    if missing.is_empty() || pass.is_none() || (started.elapsed() >= budget && !budget.is_zero()) {
        let p = IndexProgress {
            total,
            indexed,
            added,
        };
        progress(p);
        return Ok(p);
    }
    // 鳴らした音は別スレッドで要約・埋め込みにする(CLAP の推論が鳴らすより遅いため)
    // 推論は 1 つあたり中間データで大きくメモリを使うので並列は 3 まで。待ちの音も上限付き
    // (推論が遅いと鳴らした音が溜まり続け、プリセットが多いと数百 MB になっていた)
    let workers = glaux_engine::budget::workers(3);
    let (tx, rx) =
        std::sync::mpsc::sync_channel::<(glaux_clap::PresetEntry, Vec<f32>)>(workers * 2);
    let rx = std::sync::Arc::new(std::sync::Mutex::new(rx));
    let results = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(String, Entry)>::new()));
    let handles: Vec<_> = (0..workers)
        .map(|_| {
            let rx = rx.clone();
            let results = results.clone();
            std::thread::spawn(move || loop {
                let job = rx.lock().map(|r| r.recv());
                let Ok(Ok((preset, frames))) = job else { break };
                let peak = frames.iter().fold(0.0f32, |m, v| m.max(v.abs()));
                let entry = if peak < 1e-4 {
                    Entry {
                        name: preset.name.clone(),
                        category: preset.category.clone(),
                        summary: Vec::new(),
                        clap: None,
                        silent: true,
                    }
                } else {
                    let clap = if use_clap {
                        glaux_ml::clap::embed(&frames, RENDER_RATE as f32)
                            .ok()
                            .map(|e| encode_embedding(&e))
                    } else {
                        None
                    };
                    Entry {
                        name: preset.name.clone(),
                        category: preset.category.clone(),
                        summary: round3(&sound_match::summary(&frames, RENDER_RATE as f32)),
                        clap,
                        silent: false,
                    }
                };
                if let Ok(mut r) = results.lock() {
                    r.push((preset.id(), entry));
                }
            })
        })
        .collect();
    render_presets(plugin_id, &missing, spec, |i, r| {
        if let Ok(frames) = r {
            let _ = tx.send((missing[i].clone(), frames));
        }
        added += 1;
        indexed += 1;
        if added % 25 == 0 {
            progress(IndexProgress {
                total,
                indexed,
                added,
            });
        }
        started.elapsed() < budget
    })?;
    drop(tx);
    for h in handles {
        let _ = h.join();
    }
    let done = std::mem::take(&mut *results.lock().map_err(|e| e.to_string())?);
    for (id, e) in done {
        index.entries.insert(id, e);
    }
    save_index(&index)?;
    let p = IndexProgress {
        total,
        indexed: wanted
            .iter()
            .filter(|p| index.entries.contains_key(&p.id()))
            .count(),
        added,
    };
    progress(p);
    Ok(p)
}

fn category_matches(category: &str, filter: Option<&str>) -> bool {
    match filter {
        None => true,
        Some(f) => category.to_lowercase().starts_with(&f.to_lowercase()),
    }
}

/// 見つかった候補。
#[derive(Clone, Debug, Serialize)]
pub struct Candidate {
    pub id: String,
    pub name: String,
    pub category: String,
    /// 目標と同じ高さ・長さで鳴らし直して比べた距離(0.15 未満 ほぼ同じ … 0.7 以上 かなり違う)
    pub distance: f32,
    pub spectral: f32,
    pub envelope: f32,
    /// CLAP での印象の近さ(-1〜1。モデルがあるとき)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clap_similarity: Option<f32>,
}

/// 目標の音に近いプリセットを探す(索引済みのものの中から)。`shortlist` 個を鳴らし直して確かめ、`limit` 個返す。
pub fn find_similar(
    plugin_id: &str,
    target: &crate::sound::LoadedSound,
    category: Option<&str>,
    limit: usize,
    shortlist: usize,
) -> Result<Vec<Candidate>, String> {
    let index = load_index_shared(plugin_id);
    let list = glaux_engine::plugins::presets(plugin_id, false)?;
    let _job = glaux_engine::budget::heavy();
    let d = crate::sound::describe(target);
    let pitch = d
        .pitch
        .as_ref()
        .map(|p| p.midi)
        .or_else(|| glaux_engine::timbre::dominant_pitch(&target.frames, target.sample_rate))
        .unwrap_or(INDEX_PITCH);
    let hold = crate::sound::estimate_hold(&d) as f64;
    let target_summary = sound_match::summary(&target.frames, target.sample_rate);
    let target_clap = if glaux_ml::clap::available() {
        Some(crate::sound::embedding(target)?)
    } else {
        None
    };
    // 索引の中で候補を順位づける
    let rows: Vec<(&glaux_clap::PresetEntry, &Entry)> = list
        .iter()
        .filter(|p| category_matches(&p.category, category))
        .filter_map(|p| index.entries.get(&p.id()).map(|e| (p, e)))
        .filter(|(_, e)| !e.silent)
        .collect();
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let by_summary: Vec<f32> = rows
        .iter()
        .map(|(_, e)| sound_match::summary_distance(&target_summary, &e.summary))
        .collect();
    let by_clap: Option<Vec<f32>> = target_clap.as_ref().map(|t| {
        rows.iter()
            .map(|(_, e)| {
                e.clap
                    .as_deref()
                    .and_then(decode_embedding)
                    .map(|v| 1.0 - glaux_ml::clap::similarity(t, &v))
                    .unwrap_or(2.0)
            })
            .collect()
    });
    let rank = |v: &[f32]| -> Vec<usize> {
        let mut idx: Vec<usize> = (0..v.len()).collect();
        idx.sort_by(|a, b| v[*a].total_cmp(&v[*b]));
        let mut r = vec![0; v.len()];
        for (pos, i) in idx.into_iter().enumerate() {
            r[i] = pos;
        }
        r
    };
    // 順位の融合(reciprocal rank fusion)
    let rs = rank(&by_summary);
    let rc = by_clap.as_ref().map(|c| rank(c));
    let mut score: Vec<(usize, f32)> = (0..rows.len())
        .map(|i| {
            let mut s = 1.0 / (60.0 + rs[i] as f32);
            if let Some(rc) = &rc {
                s += 1.0 / (60.0 + rc[i] as f32);
            }
            (i, s)
        })
        .collect();
    score.sort_by(|a, b| b.1.total_cmp(&a.1));
    let picked: Vec<usize> = score
        .iter()
        .take(shortlist.max(limit))
        .map(|(i, _)| *i)
        .collect();
    // 目標と同じ高さ・長さで鳴らし直して確かめる
    let presets: Vec<glaux_clap::PresetEntry> = picked.iter().map(|i| rows[*i].0.clone()).collect();
    let secs = (target.frames.len() as f64 / target.sample_rate as f64).clamp(0.3, 4.0);
    let spec = PresetRenderSpec {
        pitch,
        velocity: 0.8,
        hold,
        total: secs,
        sample_rate: RENDER_RATE,
    };
    let mut out = Vec::new();
    // 目標の特徴は 1 回だけ求める(候補ごとに作り直さない)
    let reference =
        sound_match::Reference::new(&target.frames, target.sample_rate, RENDER_RATE as f32);
    render_presets(plugin_id, &presets, spec, |i, r| {
        if let Ok(frames) = r {
            let dist = reference.compare(&frames);
            let row = rows[picked[i]];
            let clap_similarity = match (&target_clap, &by_clap) {
                (Some(_), Some(c)) if c[picked[i]] < 2.0 => Some(1.0 - c[picked[i]]),
                _ => None,
            };
            out.push(Candidate {
                id: row.0.id(),
                name: row.1.name.clone(),
                category: row.1.category.clone(),
                distance: dist.total,
                spectral: dist.spectral,
                envelope: dist.envelope,
                clap_similarity,
            });
        }
        true
    })?;
    out.sort_by(|a, b| a.distance.total_cmp(&b.distance));
    out.truncate(limit);
    Ok(out)
}

/// 索引を作り足してから近いプリセットを探し、MCP / UI に返す形(JSON)にまとめる。
/// `progress` は索引作りの途中経過(UI の進捗表示用)。
#[allow(clippy::too_many_arguments)]
pub fn similar_json(
    project: &glaux_core::Project,
    dir: &std::path::Path,
    source: &crate::sound::SoundSource,
    track_id: &glaux_core::TrackId,
    category: Option<&str>,
    limit: usize,
    index_budget: std::time::Duration,
    progress: &mut dyn FnMut(IndexProgress),
) -> Result<serde_json::Value, String> {
    use serde_json::json;
    let (_, _, plugin_id, _) = crate::clap_presets::clap_track(project, track_id)?;
    let plugin_id = plugin_id.to_owned();
    let target = crate::sound::load(project, dir, source)?;
    let category = category.filter(|c| !c.is_empty());
    let done = build_index(&plugin_id, category, index_budget, progress)?;
    let results = find_similar(&plugin_id, &target, category, limit.clamp(1, 20), 12)?;
    let r3 = |v: f32| (v as f64 * 1000.0).round() / 1000.0;
    let mut v = json!({
        "target": target.label,
        "index": done,
        "results": results.iter().map(|c| json!({
            "id": c.id,
            "name": c.name,
            "category": c.category,
            "distance": r3(c.distance),
            "verdict": crate::sound::verdict(c.distance),
            "spectral": r3(c.spectral),
            "envelope": r3(c.envelope),
            "clap_similarity": c.clap_similarity.map(r3),
        })).collect::<Vec<_>>(),
    });
    if done.indexed < done.total {
        v["note"] = json!(format!(
            "索引は {} / {} 個。残りのプリセットはまだ探していません。もう一度呼ぶと続きを作ります",
            done.indexed, done.total
        ));
    }
    if !glaux_ml::clap::available() {
        v["clap_note"] = json!(crate::sound::clap_missing_note());
    }
    Ok(v)
}

/// CLAP 音源のつまみを目標の音に合わせた結果。
pub struct Refined {
    /// `set_param`(device/clap:<id>)のまとめ
    pub commands: Vec<glaux_core::Command>,
    pub json: serde_json::Value,
}

/// トラックの CLAP 音源(今の状態 + 上書き値)から出発して、主要なつまみを目標の音に合わせる。
/// 動かすつまみは `wanted`(名前)か、`profile`(音の役割。`None` は目標の音から自動)で選ぶ。
pub fn refine_params(
    project: &glaux_core::Project,
    track_id: &glaux_core::TrackId,
    target: &crate::sound::LoadedSound,
    wanted: &[String],
    profile: Option<sound_match::FitProfile>,
    max_seconds: f32,
) -> Result<Refined, String> {
    use glaux_engine::plugins::{decode_state, param_key, parse_param_key, PluginRenderer};
    let (track, device, plugin_id, state) = crate::clap_presets::clap_track(project, track_id)?;
    let d = crate::sound::describe(target);
    let pitch = crate::sound::target_pitch(target, &d);
    let hold = crate::sound::estimate_hold(&d);
    let mut r = PluginRenderer::new(plugin_id, target.sample_rate as f64)?;
    if let Some(bytes) = state.and_then(decode_state) {
        r.load_state(&bytes)?;
    }
    // プロジェクトの上書き値を今の値として反映
    let overrides: std::collections::HashMap<u32, f64> = device
        .params
        .iter()
        .filter_map(|(k, v)| Some((parse_param_key(k)?, v.as_f64()?)))
        .collect();
    let params: Vec<(glaux_clap::ParamInfo, f64)> = r
        .params()
        .into_iter()
        .map(|(p, v)| {
            let cur = overrides.get(&p.id).copied().unwrap_or(v);
            (p, cur)
        })
        .collect();
    let picked = sound_match::choose_plugin_params(&params, wanted, profile, Some(&d));
    let chosen = picked.params;
    if chosen.is_empty() {
        return Err("合わせるつまみが見つかりません(params で名前を指定してください)".to_owned());
    }
    // 上書き値を送っておく(探索の出発点を今の音にする)
    let base: Vec<(u32, f64)> = overrides.iter().map(|(k, v)| (*k, *v)).collect();
    r.render(
        &base,
        glaux_engine::plugins::PresetRenderSpec {
            pitch,
            velocity: 0.8,
            hold: 0.1,
            total: 0.2,
            sample_rate: target.sample_rate as f64,
        },
    )?;
    let fit = sound_match::fit_plugin(
        &mut r,
        &target.frames,
        target.sample_rate,
        pitch,
        hold,
        &chosen,
        max_seconds.clamp(2.0, 120.0),
        1,
    )?;
    let r3 = |v: f64| (v * 1000.0).round() / 1000.0;
    let mut commands = Vec::new();
    let mut changed = Vec::new();
    for p in &chosen {
        let Some((_, v)) = fit.values.iter().find(|(id, _)| *id == p.id) else {
            continue;
        };
        if (v - p.start).abs() <= (p.max - p.min) * 0.005 {
            continue;
        }
        commands.push(glaux_core::Command::SetParam {
            track: track_id.clone(),
            path: glaux_core::ParamPath::device(param_key(p.id)),
            value: glaux_core::ParamValue::Float(*v),
        });
        changed.push(serde_json::json!({
            "name": p.name,
            "path": format!("device/{}", param_key(p.id)),
            "before": r3(p.start),
            "after": r3(*v),
        }));
    }
    let verdict = |t: f32| {
        if t < 0.15 {
            "ほぼ同じ音"
        } else if t < 0.35 {
            "よく似ている"
        } else if t < 0.7 {
            "似ている部分がある"
        } else {
            "かなり違う"
        }
    };
    let mut json = serde_json::json!({
        "track": track.name,
        "target": target.label,
        "pitch": pitch,
        "params_tried": chosen.iter().map(|p| p.name.clone()).collect::<Vec<_>>(),
        "changed": changed,
        "initial_distance": r3(fit.initial_distance.total as f64),
        "distance": r3(fit.distance.total as f64),
        "verdict": verdict(fit.distance.total),
        "evaluations": fit.evaluations,
        "seconds": (fit.seconds as f64 * 10.0).round() / 10.0,
    });
    if let Some(p) = picked.profile {
        json["profile"] = serde_json::json!(p.name());
        json["profile_auto"] = serde_json::json!(picked.auto);
    }
    Ok(Refined { commands, json })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn loaded_indexes_are_limited_to_the_recently_used() {
        let at = std::time::SystemTime::UNIX_EPOCH;
        let later = at + Duration::from_secs(1);
        let file = || std::sync::Arc::new(load_index("org.example.not-indexed"));
        let mut l = Loaded::default();
        for k in 0..MAX_LOADED {
            l.insert(&format!("p{k}"), at, file());
        }
        // 使ったものは残り、いちばん使っていないものから捨てる
        assert!(l.get("p0", at).is_some());
        l.insert("new", at, file());
        assert_eq!(l.0.len(), MAX_LOADED);
        assert!(l.get("p0", at).is_some() && l.get("new", at).is_some());
        assert!(l.get("p1", at).is_none());
        // ファイルが変わっていれば読み直し、同じプラグインを二重に持たない
        assert!(l.get("p0", later).is_none());
        l.insert("p0", later, file());
        assert_eq!(l.0.iter().filter(|(id, _, _)| id == "p0").count(), 1);
    }

    #[test]
    fn only_one_index_build_per_plugin_at_a_time() {
        let b = Building::new();
        let first = b
            .enter("org.example.a", Duration::ZERO)
            .expect("空いている");
        assert!(b.enter("org.example.a", Duration::ZERO).is_none());
        assert!(
            b.enter("org.example.a", Duration::from_millis(20))
                .is_none(),
            "時間切れで諦める"
        );
        assert!(
            b.enter("org.example.b", Duration::ZERO).is_some(),
            "別のプラグインは待たない"
        );
        // 終われば待っている側が続ける
        std::thread::scope(|s| {
            let (tx, rx) = mpsc::channel();
            let b = &b;
            let waiting = s.spawn(move || {
                let _ = tx.send(());
                b.enter("org.example.a", Duration::from_secs(20)).is_some()
            });
            rx.recv().unwrap();
            drop(first);
            assert!(waiting.join().unwrap());
        });
        assert!(b.active.lock().unwrap().is_empty());
    }

    #[test]
    fn a_failed_build_frees_its_turn() {
        let b = Building::new();
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _pass = b.enter("org.example.a", Duration::ZERO);
            panic!("テスト用の panic");
        }));
        assert!(r.is_err());
        assert!(b.enter("org.example.a", Duration::ZERO).is_some());
    }
}
