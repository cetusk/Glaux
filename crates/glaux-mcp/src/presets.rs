//! 音色プリセットライブラリ。
//!
//! トラックの「音源(device)+ エフェクトチェーン」をひとまとめのパッチとして
//! `<設定ディレクトリ>/glaux/presets/<名前>.json` に保存し、**曲プロジェクトを
//! またいで**再利用する(docs/HANDOFF.md §8-6)。
//!
//! - エフェクトの `FxId` はプロジェクト固有なので保存しない。適用時に新しい ID を
//!   生成する(コマンドは決定的: ID は呼び出し側 = ここで生成して Command に渡す)。
//! - 適用は 1 つの `Batch`(set_device + 既存エフェクト削除 + 追加 + 層 + マクロ)= 1 回の undo。
//! - 層(重ねる音源)とマクロも持つ。マクロがエフェクトを指すときは、保存時に `fx_slot<番号>`
//!   (プリセットのエフェクトの並びの番号)に置き換え、適用時に新しい ID に戻す。

use glaux_core::{Command, Device, Effect, FxId, ParamMap, PluginSource, Track};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const PRESET_FORMAT: &str = "glaux-preset";
pub const PRESET_VERSION: u32 = 1;

/// 保存されるプリセット本体。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Preset {
    pub format: String,
    pub version: u32,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// 音源(内蔵楽器 + パラメータ)
    pub device: Device,
    /// エフェクトチェーン(ID なし。適用時に採番)
    #[serde(default)]
    pub effects: Vec<PresetEffect>,
    /// 重ねる音源
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub layers: Vec<glaux_core::Layer>,
    /// マクロ(エフェクトの先は `fx_slot<番号>`)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub macros: Vec<glaux_core::Macro>,
    /// RFC3339
    pub created: String,
}

/// プリセットの中のエフェクトの番号を表す仮の ID
fn slot_id(i: usize) -> FxId {
    FxId::parse(&format!("fx_slot{i}")).unwrap_or_else(|_| FxId::new())
}

/// プリセット内のエフェクト(`FxId` を持たない以外は `Effect` と同じ)。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PresetEffect {
    #[serde(flatten)]
    pub source: PluginSource,
    #[serde(default)]
    pub bypass: bool,
    #[serde(default)]
    pub params: ParamMap,
}

/// 一覧表示用の要約。
#[derive(Clone, Debug, Serialize)]
pub struct PresetInfo {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// 音源名(subtractive / drum)
    pub instrument: String,
    /// エフェクト名の一覧(順番どおり)
    pub effects: Vec<String>,
    pub created: String,
}

/// 既定のプリセット置き場(`%APPDATA%\glaux\presets` / `~/.config/glaux/presets`)。
pub fn default_dir() -> PathBuf {
    let base = std::env::var("APPDATA")
        .or_else(|_| std::env::var("XDG_CONFIG_HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            let home = std::env::var("USERPROFILE")
                .or_else(|_| std::env::var("HOME"))
                .unwrap_or_else(|_| ".".to_owned());
            PathBuf::from(home).join(".config")
        });
    base.join("glaux").join("presets")
}

fn source_name(source: &PluginSource) -> String {
    match source {
        PluginSource::Builtin { name } => name.clone(),
        other => format!("{other:?}"),
    }
}

/// ファイル名として安全な名前か検証する。
fn validate_name(name: &str) -> Result<(), String> {
    if name.trim().is_empty() {
        return Err("プリセット名が空です".to_owned());
    }
    if name.starts_with('.') {
        return Err("プリセット名を . で始めることはできません".to_owned());
    }
    if name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|']) {
        return Err(format!(
            "プリセット名に使えない文字が含まれています: {name}"
        ));
    }
    Ok(())
}

fn preset_path(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}.json"))
}

/// トラックの現在の音をプリセットとして保存する。
/// `overwrite: false` で同名が既にあればエラー。
pub fn save(
    dir: &Path,
    track: &Track,
    name: &str,
    description: Option<String>,
    overwrite: bool,
) -> Result<Preset, String> {
    validate_name(name)?;
    let device = track
        .device
        .clone()
        .unwrap_or_else(|| Device::builtin(glaux_dsp::DEFAULT_INSTRUMENT));
    if !matches!(device.source, PluginSource::Builtin { .. }) {
        return Err("内蔵音源のトラックのみプリセット保存できます".to_owned());
    }
    // 鳴っているエフェクトだけを処理の順に(線から外したもの・つながっていないものは音に入らない)。
    // 分岐・合流のつながりは持たず、処理の順の直列として保存する
    let order: Vec<&Effect> =
        glaux_core::model::routing::processing_order(&track.effects, &track.links())
            .iter()
            .filter_map(|id| track.effects.iter().find(|e| &e.id == id))
            .collect();
    // マクロのエフェクトの先は並びの番号に。保存しないエフェクトを指す割り当ては落とす
    let macros: Vec<glaux_core::Macro> = track
        .macros
        .iter()
        .filter_map(|m| {
            let targets: Vec<glaux_core::MacroTarget> = m
                .targets
                .iter()
                .filter_map(|t| {
                    let mut t = t.clone();
                    if let glaux_core::ParamPath::Effect { id, .. } = &mut t.target {
                        let i = order.iter().position(|e| &e.id == id)?;
                        *id = slot_id(i);
                    }
                    Some(t)
                })
                .collect();
            (!targets.is_empty()).then(|| glaux_core::Macro {
                targets,
                ..m.clone()
            })
        })
        .collect();
    let preset = Preset {
        format: PRESET_FORMAT.to_owned(),
        version: PRESET_VERSION,
        name: name.to_owned(),
        description,
        device,
        effects: order
            .iter()
            .map(|e| PresetEffect {
                source: e.source.clone(),
                bypass: e.bypass,
                params: e.params.clone(),
            })
            .collect(),
        layers: track.layers.clone(),
        macros,
        created: chrono::Local::now().to_rfc3339(),
    };

    let path = preset_path(dir, name);
    if path.exists() && !overwrite {
        return Err(format!(
            "同名のプリセットが既にあります(上書きは overwrite: true): {name}"
        ));
    }
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let json = serde_json::to_string_pretty(&preset).map_err(|e| e.to_string())?;
    std::fs::write(&path, json).map_err(|e| e.to_string())?;
    Ok(preset)
}

/// プリセットを読み込む。
pub fn load(dir: &Path, name: &str) -> Result<Preset, String> {
    validate_name(name)?;
    let path = preset_path(dir, name);
    let text = std::fs::read_to_string(&path)
        .map_err(|_| format!("プリセットが見つかりません: {name}"))?;
    let preset: Preset = serde_json::from_str(&text)
        .map_err(|e| format!("プリセットを読み込めません({name}): {e}"))?;
    if preset.format != PRESET_FORMAT {
        return Err(format!("プリセット形式ではありません: {name}"));
    }
    Ok(preset)
}

/// 保存済みプリセットの一覧(名前順)。壊れたファイルは黙って飛ばす。
pub fn list(dir: &Path) -> Vec<PresetInfo> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<PresetInfo> = entries
        .filter_map(|e| e.ok())
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| {
            let text = std::fs::read_to_string(e.path()).ok()?;
            let p: Preset = serde_json::from_str(&text).ok()?;
            (p.format == PRESET_FORMAT).then(|| PresetInfo {
                name: p.name,
                description: p.description,
                instrument: source_name(&p.device.source),
                effects: p.effects.iter().map(|f| source_name(&f.source)).collect(),
                created: p.created,
            })
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// 出荷時プリセット。初回起動時に一度だけ書き込む(ユーザーが削除したら復活させない)。
pub(crate) fn factory_presets() -> Vec<Preset> {
    let float = |v: f64| glaux_core::ParamValue::Float(v);
    let device = |name: &str, params: &[(&str, f64)]| {
        let mut d = Device::builtin(name);
        for (k, v) in params {
            d.params.insert((*k).to_owned(), float(*v));
        }
        d
    };
    let wavetable = |table: &str, params: &[(&str, f64)]| {
        let mut d = device("wavetable", params);
        d.params.insert(
            "table".to_owned(),
            glaux_core::ParamValue::Enum(table.to_owned()),
        );
        d
    };
    // wavetable に選択肢のつまみ(変形・LFO の行き先など)も入れる
    let wavetable_with = |table: &str, params: &[(&str, f64)], enums: &[(&str, &str)]| {
        let mut d = wavetable(table, params);
        for (k, v) in enums {
            d.params.insert(
                (*k).to_owned(),
                glaux_core::ParamValue::Enum((*v).to_owned()),
            );
        }
        d
    };
    // 雑音だけの subtractive(波形を消して、雑音の色を選ぶ)
    let noise_dev = |color: &str, params: &[(&str, f64)]| {
        let mut d = device("subtractive", params);
        d.params.insert("osc_level".to_owned(), float(0.0));
        d.params.insert(
            "noise_color".to_owned(),
            glaux_core::ParamValue::Enum(color.to_owned()),
        );
        d
    };
    let fx = |name: &str, params: &[(&str, f64)]| PresetEffect {
        source: PluginSource::Builtin {
            name: name.to_owned(),
        },
        bypass: false,
        params: params
            .iter()
            .map(|(k, v)| ((*k).to_owned(), float(*v)))
            .collect(),
    };
    // エフェクトに選択肢のつまみ(リバーブの種類・アンプのキャビネットなど)も入れる
    let fx_with = |name: &str, params: &[(&str, f64)], enums: &[(&str, &str)]| {
        let mut e = fx(name, params);
        for (k, v) in enums {
            e.params.insert(
                (*k).to_owned(),
                glaux_core::ParamValue::Enum((*v).to_owned()),
            );
        }
        e
    };
    // 低域を分けて 2 倍の速さで歪ませる distortion(選択肢・オンオフのつまみも入れる)
    let split_dist = |mode: &str, low_cut: f64, params: &[(&str, f64)]| {
        let mut e = fx("distortion", params);
        e.params.insert("low_cut".to_owned(), float(low_cut));
        e.params.insert(
            "mode".to_owned(),
            glaux_core::ParamValue::Enum(mode.to_owned()),
        );
        for k in ["oversample", "auto_gain"] {
            e.params
                .insert(k.to_owned(), glaux_core::ParamValue::Bool(true));
        }
        e
    };
    // subtractive に選択肢のつまみ(波形・フィルタの種類など)も入れる
    let subtractive_with = |params: &[(&str, f64)], enums: &[(&str, &str)]| {
        let mut d = device("subtractive", params);
        for (k, v) in enums {
            d.params.insert(
                (*k).to_owned(),
                glaux_core::ParamValue::Enum((*v).to_owned()),
            );
        }
        d
    };
    // 生楽器の物理モデル(部屋・マイクは楽器ごとの既定)
    let modeled = |name: &str, model: &str, params: &[(&str, f64)]| {
        let mut d = device(name, params);
        d.params.insert(
            "model".to_owned(),
            glaux_core::ParamValue::Enum(model.to_owned()),
        );
        d
    };
    let strings = |model: &str, params: &[(&str, f64)]| modeled("acoustic_string", model, params);
    let bow = |model: &str, params: &[(&str, f64)]| modeled("acoustic_bow", model, params);
    let wind = |model: &str, params: &[(&str, f64)]| modeled("acoustic_wind", model, params);
    let perc = |model: &str, params: &[(&str, f64)]| modeled("acoustic_perc", model, params);
    let elec = |model: &str, params: &[(&str, f64)]| modeled("electric_string", model, params);
    // 層: 名前・移調・音量
    let layer = |name: &str, transpose: i8, volume_db: f32, device: Device| {
        let mut l = glaux_core::Layer::new(device);
        l.name = name.to_owned();
        l.transpose = transpose;
        l.volume_db = volume_db;
        l
    };
    let preset = |name: &str, desc: &str, device: Device, effects: Vec<PresetEffect>| Preset {
        format: PRESET_FORMAT.to_owned(),
        version: PRESET_VERSION,
        name: name.to_owned(),
        description: Some(desc.to_owned()),
        device,
        effects,
        layers: vec![],
        macros: vec![],
        created: chrono::Local::now().to_rfc3339(),
    };

    vec![
        preset(
            "アコースティックギター",
            "pluck 素の弦。アルペジオやストローク系のバッキングに",
            device(
                "pluck",
                &[("decay", 3.5), ("brightness", 0.45), ("pick", 0.45)],
            ),
            vec![fx("reverb", &[("mix", 0.15), ("size", 0.4)])],
        ),
        preset(
            "クリーンエレキ",
            "pluck + アンプ(低ゲイン)。カッティングやクリーントーンのリフに",
            device(
                "pluck",
                &[("decay", 2.2), ("brightness", 0.65), ("pick", 0.7)],
            ),
            vec![fx(
                "amp",
                &[("gain_db", 12.0), ("tone", 0.6), ("level_db", -8.0)],
            )],
        ),
        preset(
            "クランチギター",
            "pluck + アンプ(中ゲイン)。ロックのバッキングに",
            device(
                "pluck",
                &[("decay", 1.8), ("brightness", 0.65), ("pick", 0.8)],
            ),
            vec![fx(
                "amp",
                &[("gain_db", 24.0), ("tone", 0.55), ("level_db", -12.0)],
            )],
        ),
        preset(
            "メタルギター",
            "pluck + アンプ(ハイゲイン)。低音の刻みは palm_mute ノートと組み合わせる",
            device(
                "pluck",
                &[("decay", 1.6), ("brightness", 0.7), ("pick", 0.9)],
            ),
            vec![fx(
                "amp",
                &[
                    ("gain_db", 44.0),
                    ("tone", 0.5),
                    ("presence", 0.45),
                    ("level_db", -16.0),
                ],
            )],
        ),
        preset(
            "ウォブルベース",
            "ダブステップ / ベースミュージックの定番のワブル。声ごとのモジュレーター mod1 をテンポに合わせた 8 分(mod1_rate 2)の\
             wub の形で、カットオフ・position・レゾナンスへ同時に送る(音の頭で揺れ直す)。write_wobble で拍ごとに速さ\
             (1/4・1/8・1/16t …)を切り替えると、しゃべるように表情が変わる",
            wavetable_with(
                "sync",
                &[
                    ("position", 0.3),
                    ("unison", 3.0),
                    ("detune", 10.0),
                    ("cutoff", 1200.0),
                    ("resonance", 0.3),
                    ("drive", 0.2),
                    ("mod1_rate", 2.0),
                    ("mod1_cutoff", 0.55),
                    ("mod1_position", 0.35),
                    ("mod1_res", 0.2),
                    ("attack", 0.003),
                    ("sustain", 1.0),
                    ("release", 0.08),
                    ("gain_db", -10.0),
                ],
                &[("mod1_shape", "wub")],
            ),
            vec![fx(
                "distortion",
                &[("drive_db", 10.0), ("mix", 0.5), ("level_db", -4.0)],
            )],
        ),
        preset(
            "グロウルベース",
            "うなる母音のテーブル(growl)を 2 本の声ごとのモジュレーターで動かすダブステップのグロウル。\
             mod1 = 8 分の yoi の形で position とカットオフ(しゃべる)、mod2 = 2 分の saw_down_curve で変形(FM)の量(うなりが引いていく)。\
             どちらもテンポに合う。write_wobble で mod1 の速さを拍ごとに切り替える",
            wavetable_with(
                "growl",
                &[
                    ("position", 0.3),
                    ("warp_amount", 0.15),
                    ("unison", 2.0),
                    ("detune", 8.0),
                    ("cutoff", 2500.0),
                    ("mod1_rate", 2.0),
                    ("mod1_position", 0.5),
                    ("mod1_cutoff", 0.35),
                    ("mod2_rate", 0.5),
                    ("mod2_warp", 0.4),
                    ("attack", 0.003),
                    ("sustain", 1.0),
                    ("release", 0.08),
                    ("gain_db", -10.0),
                ],
                &[("warp", "fm"), ("mod1_shape", "yoi"), ("mod2_shape", "saw_down_curve")],
            ),
            vec![fx(
                "distortion",
                &[("drive_db", 8.0), ("mix", 0.45), ("level_db", -4.0)],
            )],
        ),
        preset(
            "リースベース",
            "わずかにずらしたノコギリ波を重ねてうねらせる、ドラムンベース・ベースミュージックの太い低音。\
             低めのカットオフをゆっくり揺らす。左右には広げない(低音は真ん中に)",
            wavetable(
                "analog",
                &[
                    ("position", 0.66),
                    ("unison", 3.0),
                    ("detune", 18.0),
                    ("cutoff", 900.0),
                    ("resonance", 0.15),
                    ("lfo1_rate", 0.3),
                    ("lfo1_depth", 0.2),
                    ("attack", 0.005),
                    ("sustain", 1.0),
                    ("release", 0.12),
                    ("gain_db", -10.0),
                ],
            ),
            vec![fx(
                "distortion",
                &[("drive_db", 6.0), ("mix", 0.35), ("level_db", -3.0)],
            )],
        ),
        preset(
            "ニューロベース",
            "ウェーブフォールド(fold)にシンクの変形を掛けた荒れたベース(ニューロファンク)。mod1 = 16 分の階段(stairs)で\
             変形の量と position を刻み、mod2 = 8 分 3 連のランダムでカットオフとドライブを揺らす(どちらもテンポに合う)。\
             position をオートメーションで動かすと表情が変わる",
            wavetable_with(
                "fold",
                &[
                    ("position", 0.5),
                    ("warp_amount", 0.2),
                    ("cutoff", 3500.0),
                    ("mod1_rate", 4.0),
                    ("mod1_warp", 0.5),
                    ("mod1_position", 0.3),
                    ("mod2_rate", 3.0),
                    ("mod2_cutoff", 0.4),
                    ("mod2_drive", 0.3),
                    ("attack", 0.002),
                    ("sustain", 1.0),
                    ("release", 0.06),
                    ("gain_db", -12.0),
                ],
                &[("warp", "sync"), ("mod1_shape", "stairs"), ("mod2_shape", "random")],
            ),
            vec![fx(
                "distortion",
                &[("drive_db", 12.0), ("mix", 0.55), ("level_db", -6.0)],
            )],
        ),
        preset(
            "デジタルリード",
            "量子化したノコギリ(digital)を曲げる変形(bend)で鋭くした、粗いデジタルのリード。左右に広げて付点 8 分のディレイ",
            wavetable_with(
                "digital",
                &[
                    ("position", 0.4),
                    ("warp_amount", 0.3),
                    ("unison", 3.0),
                    ("detune", 12.0),
                    ("spread", 0.6),
                    ("cutoff", 7000.0),
                    ("attack", 0.005),
                    ("sustain", 0.85),
                    ("release", 0.25),
                    ("gain_db", -14.0),
                ],
                &[("warp", "bend")],
            ),
            vec![
                fx("delay", &[("time_ms", 375.0), ("feedback", 0.3), ("mix", 0.18), ("ping_pong", 1.0)]),
                fx("reverb", &[("mix", 0.15), ("size", 0.5)]),
            ],
        ),
        preset(
            "母音パッド",
            "wavetable(vocal)を LFO でゆっくり動かす、しゃべるように変化するパッド",
            wavetable(
                "vocal",
                &[
                    ("position", 0.4),
                    ("lfo_rate", 0.15),
                    ("lfo_depth", 0.5),
                    ("unison", 5.0),
                    ("detune", 18.0),
                    ("attack", 0.6),
                    ("sustain", 0.9),
                    ("release", 1.5),
                    ("gain_db", -12.0),
                ],
            ),
            vec![
                fx("chorus", &[("mix", 0.4)]),
                fx("reverb", &[("mix", 0.35), ("size", 0.8)]),
            ],
        ),
        preset(
            "シンクリード",
            "wavetable(sync)+ pos_env で鳴り始めがギラッと鋭い EDM のリード",
            wavetable(
                "sync",
                &[
                    ("position", 0.2),
                    ("pos_env", 0.5),
                    ("pos_decay", 0.25),
                    ("unison", 5.0),
                    ("detune", 20.0),
                    ("sustain", 0.8),
                    ("release", 0.2),
                    ("gain_db", -12.0),
                ],
            ),
            vec![fx(
                "delay",
                &[("time_ms", 375.0), ("feedback", 0.35), ("mix", 0.25)],
            )],
        ),
        preset(
            "Lo-fi エレピ",
            "fm のエレピ + chorus + tape(レコードのパチパチ込み)。チルホップ/ Lo-fi Hip Hop の揺れてくすんだ鍵盤",
            device(
                "fm",
                &[
                    ("ratio", 1.0),
                    ("index", 2.5),
                    ("index_decay", 0.3),
                    ("decay", 2.0),
                    ("sustain", 0.2),
                    ("release", 0.4),
                ],
            ),
            vec![
                fx(
                    "chorus",
                    &[("rate_hz", 0.6), ("depth_ms", 2.0), ("mix", 0.35)],
                ),
                fx(
                    "tape",
                    &[
                        ("wow", 0.4),
                        ("flutter", 0.25),
                        ("saturation", 0.4),
                        ("tone", 5000.0),
                        ("hiss", 0.25),
                        ("crackle", 0.25),
                    ],
                ),
            ],
        ),
        preset(
            "レコードノイズ",
            "雑音だけ(ピンクノイズを少し + パチパチ)。ローファイの地の音。1 つの長い音(C4 など)を曲の長さぶん置き、\
             音量は -18〜-12dB。低いゴロゴロが要るなら noise_color を brown に",
            noise_dev(
                "pink",
                &[
                    ("noise", 0.12),
                    ("crackle", 0.35),
                    ("cutoff", 7000.0),
                    ("resonance", 0.0),
                    ("attack", 0.05),
                    ("sustain", 1.0),
                    ("release", 0.8),
                    ("filter_env", 0.0),
                    ("gain_db", -6.0),
                ],
            ),
            vec![fx("tape", &[("wow", 0.2), ("saturation", 0.2), ("tone", 6000.0)])],
        ),
        preset(
            "ノイズのライザー",
            "ホワイトノイズの音が立ち上がるにつれてフィルタが開く(ビルドの「シューッ」)。ビルドの長さの音を 1 つ置く。\
             長さに合わせて attack を 2〜8 秒に。止めるときはドロップの頭で切る",
            noise_dev(
                "white",
                &[
                    ("noise", 0.8),
                    ("cutoff", 250.0),
                    ("resonance", 0.35),
                    ("attack", 4.0),
                    ("decay", 3.0),
                    ("sustain", 1.0),
                    ("release", 0.3),
                    ("filter_env", 1.0),
                    ("gain_db", -6.0),
                ],
            ),
            vec![fx("reverb", &[("mix", 0.3), ("size", 0.8)])],
        ),
        preset(
            "風",
            "ブラウンノイズ + 共振で、ヒューと鳴る風・波の環境音。cutoff をオートメーションで動かすと吹き方が変わる",
            noise_dev(
                "brown",
                &[
                    ("noise", 1.0),
                    ("cutoff", 900.0),
                    ("resonance", 0.7),
                    ("attack", 1.5),
                    ("sustain", 1.0),
                    ("release", 2.0),
                    ("filter_env", 0.0),
                    ("gain_db", -3.0),
                ],
            ),
            vec![fx("reverb", &[("mix", 0.35), ("size", 0.9)])],
        ),
        preset(
            "ポンピングパッド",
            "厚いのこぎり波のパッドを 4 分ごとに沈める(volume_shaper。サイドチェイン無しで 4 つ打ちに合わせて呼吸する)。EDM・ハウスのコードに",
            device(
                "subtractive",
                &[
                    ("unison", 5.0),
                    ("detune", 22.0),
                    ("cutoff", 3500.0),
                    ("attack", 0.05),
                    ("sustain", 0.9),
                    ("release", 0.4),
                    ("filter_env", 0.1),
                    ("gain_db", -12.0),
                ],
            ),
            vec![
                fx("volume_shaper", &[("depth_db", 14.0), ("release", 0.55)]),
                fx("reverb", &[("mix", 0.25), ("size", 0.7)]),
            ],
        ),
        preset(
            "トランスゲートのパッド",
            "パッドを 16 分の型(trance)で刻む。伸ばしのコードを置くだけでトランスのリズムになる",
            device(
                "subtractive",
                &[
                    ("unison", 5.0),
                    ("detune", 18.0),
                    ("cutoff", 5000.0),
                    ("attack", 0.01),
                    ("sustain", 1.0),
                    ("release", 0.3),
                    ("filter_env", 0.0),
                    ("gain_db", -12.0),
                ],
            ),
            vec![
                fx("trance_gate", &[("depth", 1.0), ("smooth_ms", 3.0)]),
                fx("delay", &[("time_ms", 375.0), ("feedback", 0.3), ("mix", 0.2), ("duck_db", 4.0)]),
                fx("reverb", &[("mix", 0.2), ("size", 0.6)]),
            ],
        ),
        preset(
            "80 年代のドラム",
            "ドラムに大きく短く切ったリバーブ(ゲートリバーブ)とクリッパー。80 年代のスネアの「バシャッ」",
            device("drum", &[]),
            vec![
                fx("reverb", &[("mix", 0.35), ("size", 0.85), ("gate_ms", 220.0)]),
                fx("clipper", &[("drive_db", 4.0)]),
            ],
        ),
        preset(
            "オートワウ・ギター",
            "pluck のギター + アンプ + 弾いた強さで開くバンドパス(auto_filter の env_amount)。ファンクのカッティングに",
            device(
                "pluck",
                &[("decay", 1.2), ("brightness", 0.7), ("pick", 0.8)],
            ),
            vec![
                fx("amp", &[("gain_db", 14.0), ("tone", 0.6), ("level_db", -9.0)]),
                fx(
                    "auto_filter",
                    &[("cutoff", 500.0), ("resonance", 0.6), ("depth", 0.0), ("env_amount", 2.5)],
                ),
            ],
        ),
        preset(
            "ビットクラッシュ・リード",
            "矩形波のリードをビットとサンプルレートで荒らしたゲーム機風の音",
            {
                let mut d = device(
                    "subtractive",
                    &[("cutoff", 9000.0), ("sustain", 0.8), ("release", 0.1), ("filter_env", 0.2), ("gain_db", -12.0)],
                );
                d.params.insert(
                    "waveform".to_owned(),
                    glaux_core::ParamValue::Enum("square".to_owned()),
                );
                d
            },
            vec![fx("bitcrush", &[("bits", 6.0), ("downsample", 4.0), ("mix", 1.0)])],
        ),
        // ---- 生きた音の手本(広がり・揺らぎ・フィルタの種類とエンベロープ・LFO) ----
        preset(
            "ワイドなスーパーソー",
            "7 声のスーパーソーを左右に広げ(spread)、揺らぎ(analog)で生きた厚みに。モノで聴いても痩せない。\
            EDM・トランスのコード・リード。付点 8 分のディレイとホールの空間付き",
            device(
                "subtractive",
                &[
                    ("unison", 7.0),
                    ("detune", 30.0),
                    ("spread", 0.8),
                    ("analog", 0.3),
                    ("cutoff", 6000.0),
                    ("filter_env", 0.1),
                    ("key_track", 0.4),
                    ("sustain", 0.85),
                    ("release", 0.35),
                    ("gain_db", -15.0),
                ],
            ),
            vec![
                fx("delay", &[("time_ms", 375.0), ("feedback", 0.3), ("mix", 0.18), ("ping_pong", 1.0)]),
                fx("reverb", &[("mix", 0.2), ("size", 0.7)]),
            ],
        ),
        preset(
            "アナログベース",
            "24dB のローパスとドライブで太く、フィルタのエンベロープで頭だけ「ブッ」と開くベース。\
            強く弾くほど明るい。キーで明るさが付いていくので、どの音域でも同じ太さ",
            {
                let mut d = device(
                    "subtractive",
                    &[
                        ("cutoff", 280.0),
                        ("resonance", 0.25),
                        ("drive", 0.35),
                        ("filter_env", 0.65),
                        ("filter_decay", 0.22),
                        ("filter_sustain", 0.1),
                        ("vel_cutoff", 0.4),
                        ("key_track", 0.5),
                        ("sub", 0.35),
                        ("analog", 0.2),
                        ("sustain", 0.9),
                        ("release", 0.08),
                        ("gain_db", -10.0),
                    ],
                );
                d.params.insert(
                    "filter_type".to_owned(),
                    glaux_core::ParamValue::Enum("lp24".to_owned()),
                );
                d
            },
            vec![],
        ),
        preset(
            "プラック",
            "音量は少し伸ばしたまま、フィルタだけ素早く閉じる「ポロン」としたシンセのプラック。\
            ハウス・フューチャーベースのコードやアルペジオに。弱く弾くと丸い",
            device(
                "subtractive",
                &[
                    ("unison", 3.0),
                    ("detune", 14.0),
                    ("spread", 0.5),
                    ("analog", 0.2),
                    ("cutoff", 450.0),
                    ("filter_env", 0.85),
                    ("filter_decay", 0.16),
                    ("vel_cutoff", 0.5),
                    ("key_track", 0.5),
                    ("decay", 0.6),
                    ("sustain", 0.25),
                    ("release", 0.25),
                    ("gain_db", -13.0),
                ],
            ),
            vec![fx("reverb", &[("mix", 0.22), ("size", 0.55)])],
        ),
        preset(
            "ビンテージ・パッド",
            "広げた 5 声のパッドを、揺らぎとゆっくりした LFO(カットオフ)で常に少しずつ動かす。\
            止まった音にならない、古いアナログシンセのような温かいパッド",
            {
                let mut d = device(
                    "subtractive",
                    &[
                        ("unison", 5.0),
                        ("detune", 18.0),
                        ("spread", 0.75),
                        ("analog", 0.45),
                        ("cutoff", 1600.0),
                        ("resonance", 0.1),
                        ("filter_env", 0.15),
                        ("key_track", 0.4),
                        ("lfo1_rate", 0.25),
                        ("lfo1_depth", 0.18),
                        ("attack", 0.7),
                        ("sustain", 0.9),
                        ("release", 1.4),
                        ("gain_db", -15.0),
                    ],
                );
                d.params.insert(
                    "lfo1_target".to_owned(),
                    glaux_core::ParamValue::Enum("cutoff".to_owned()),
                );
                d.params.insert(
                    "lfo1_shape".to_owned(),
                    glaux_core::ParamValue::Enum("triangle".to_owned()),
                );
                d
            },
            vec![fx("chorus", &[("mix", 0.25)]), fx("reverb", &[("mix", 0.3), ("size", 0.8)])],
        ),
        preset(
            "ビブラートのリード",
            "矩形波のリードに軽いドライブと、少し遅れて効くようなビブラート(LFO で音程を 5.5Hz)。\
            歌うような単音のメロディーに",
            {
                let mut d = device(
                    "subtractive",
                    &[
                        ("cutoff", 3800.0),
                        ("drive", 0.25),
                        ("filter_env", 0.2),
                        ("vel_cutoff", 0.3),
                        ("analog", 0.25),
                        ("lfo1_rate", 5.5),
                        ("lfo1_depth", 0.05),
                        ("sustain", 0.85),
                        ("release", 0.15),
                        ("gain_db", -13.0),
                    ],
                );
                d.params.insert(
                    "waveform".to_owned(),
                    glaux_core::ParamValue::Enum("square".to_owned()),
                );
                d.params.insert(
                    "lfo1_target".to_owned(),
                    glaux_core::ParamValue::Enum("pitch".to_owned()),
                );
                d
            },
            vec![fx("delay", &[("time_ms", 300.0), ("feedback", 0.25), ("mix", 0.15)])],
        ),
        preset(
            "動くウェーブテーブル・パッド",
            "wavetable(analog)を左右に広げ、2 本の LFO で position と左右をゆっくり動かすパッド。アンビエント・映画の背景に",
            {
                let mut d = wavetable(
                    "analog",
                    &[
                        ("position", 0.35),
                        ("unison", 5.0),
                        ("detune", 16.0),
                        ("spread", 0.8),
                        ("analog", 0.35),
                        ("cutoff", 5000.0),
                        ("lfo1_rate", 0.12),
                        ("lfo1_depth", 0.5),
                        ("lfo2_rate", 0.07),
                        ("lfo2_depth", 0.35),
                        ("attack", 1.2),
                        ("sustain", 0.9),
                        ("release", 2.0),
                        ("gain_db", -14.0),
                    ],
                );
                for (k, v) in [
                    ("lfo1_target", "position"),
                    ("lfo1_shape", "sine"),
                    ("lfo2_target", "pan"),
                    ("lfo2_shape", "triangle"),
                ] {
                    d.params
                        .insert(k.to_owned(), glaux_core::ParamValue::Enum(v.to_owned()));
                }
                d
            },
            vec![fx("reverb", &[("mix", 0.35), ("size", 0.9)])],
        ),
        // ---- 層とマクロの手本 ----
        {
            let mut p = preset(
                "スーパーソウ + サブ",
                "7 声のスーパーソウに 1 オクターブ下のサインを重ねる(層)。サビのリード・コードを太く。マクロ 1「明るさ」でフィルタ、2「厚み」で声の広がり",
                device(
                    "subtractive",
                    &[
                        ("unison", 7.0),
                        ("detune", 25.0),
                        ("cutoff", 5000.0),
                        ("attack", 0.005),
                        ("sustain", 0.85),
                        ("release", 0.3),
                        ("filter_env", 0.15),
                        ("gain_db", -14.0),
                    ],
                ),
                vec![fx("reverb", &[("mix", 0.18), ("size", 0.6)])],
            );
            let mut sub = glaux_core::Layer::new({
                let mut d = device("subtractive", &[("sustain", 1.0), ("release", 0.2), ("gain_db", -12.0)]);
                d.params.insert(
                    "waveform".to_owned(),
                    glaux_core::ParamValue::Enum("sine".to_owned()),
                );
                d
            });
            sub.name = "サブ".to_owned();
            sub.transpose = -12;
            sub.volume_db = -9.0;
            p.layers = vec![sub];
            p.macros = vec![
                glaux_core::Macro {
                    name: "明るさ".to_owned(),
                    value: 0.6,
                    targets: vec![glaux_core::MacroTarget {
                        target: glaux_core::ParamPath::device("cutoff"),
                        min: 800.0,
                        max: 9000.0,
                        curve: 0.4,
                    }],
                },
                glaux_core::Macro {
                    name: "厚み".to_owned(),
                    value: 0.6,
                    targets: vec![glaux_core::MacroTarget {
                        target: glaux_core::ParamPath::device("detune"),
                        min: 5.0,
                        max: 40.0,
                        curve: 0.0,
                    }],
                },
            ];
            p
        },
        {
            let mut p = preset(
                "キックにサブ",
                "ドラムのキック(35・36)にだけ、短いサインのサブ(約 49Hz)を重ねる(層)。クラブの低域を足したいときに。マクロ 1「サブの量」",
                device("drum", &[("gain_db", -6.0), ("kick_decay", 0.8)]),
                vec![],
            );
            let mut sub = glaux_core::Layer::new({
                let mut d = device(
                    "subtractive",
                    &[("attack", 0.002), ("decay", 0.35), ("sustain", 0.0), ("release", 0.08), ("gain_db", -4.0)],
                );
                d.params.insert(
                    "waveform".to_owned(),
                    glaux_core::ParamValue::Enum("sine".to_owned()),
                );
                d
            });
            sub.name = "サブ".to_owned();
            sub.transpose = -5;
            sub.key_lo = 35;
            sub.key_hi = 36;
            p.layers = vec![sub];
            p.macros = vec![glaux_core::Macro {
                name: "キックの長さ".to_owned(),
                value: 0.4,
                targets: vec![glaux_core::MacroTarget {
                    target: glaux_core::ParamPath::device("kick_decay"),
                    min: 0.4,
                    max: 2.0,
                    curve: 0.3,
                }],
            }];
            p
        },
        {
            let mut p = preset(
                "エレピ + パッド",
                "FM のエレピに、ゆっくり立ち上がるパッドを薄く重ねる(層)。バラード・チルの伴奏に。強く弾いたときだけ明るい鐘の音も鳴る",
                device("fm", &[("ratio", 1.0), ("index", 2.0), ("index_decay", 0.6), ("gain_db", -10.0)]),
                vec![fx("chorus", &[("mix", 0.3)]), fx("reverb", &[("mix", 0.2)])],
            );
            let mut pad = glaux_core::Layer::new(device(
                "subtractive",
                &[("unison", 3.0), ("detune", 12.0), ("cutoff", 1800.0), ("attack", 0.6), ("sustain", 0.8), ("release", 0.8), ("gain_db", -14.0)],
            ));
            pad.name = "パッド".to_owned();
            pad.volume_db = -8.0;
            let mut bell = glaux_core::Layer::new(device(
                "fm",
                &[("ratio", 3.5), ("index", 3.0), ("index_decay", 0.3), ("decay", 0.8), ("sustain", 0.0), ("gain_db", -16.0)],
            ));
            bell.name = "鐘(強いときだけ)".to_owned();
            bell.transpose = 12;
            bell.vel_lo = 100;
            bell.volume_db = -6.0;
            p.layers = vec![pad, bell];
            p
        },
        // ---- 割れない歪み・インダストリアルの金属の手本 ----
        preset(
            "クリーン低域ワブルベース",
            "割れない歪みの手本。distortion が low_cut 120 Hz より下(サブ)を歪ませずに通し、上だけを 2 倍の速さで深く歪ませ、\
            auto_gain で音量を保つ。うねりは mod1 の 8 分(mod1_rate 2)。深くするなら drive_db を、音量は level_db で",
            wavetable_with(
                "analog",
                &[
                    ("position", 0.75),
                    ("unison", 1.0),
                    ("cutoff", 240.0),
                    ("resonance", 0.25),
                    ("mod1_rate", 2.0),
                    ("mod1_cutoff", 0.75),
                    ("attack", 0.002),
                    ("sustain", 1.0),
                    ("release", 0.06),
                    ("gain_db", -9.0),
                ],
                &[("filter_type", "lp24")],
            ),
            vec![split_dist(
                "tanh",
                120.0,
                &[("drive_db", 24.0), ("tone", 7000.0), ("level_db", 0.0)],
            )],
        ),
        {
            let mut p = preset(
                "インダストリアル金属打撃",
                "鉄骨を叩いたような重い一撃。短い雑音のアタック + サインの胴(層)を resonator(割り切れない共振)で鳴らし、\
                歪みと狭い金属の部屋で固める。C1〜C3 を短い音で。胴の太さは層「低域の胴」、響きの高さは resonator の freq_hz",
                noise_dev(
                    "white",
                    &[
                        ("noise", 0.9),
                        ("cutoff", 2600.0),
                        ("resonance", 0.2),
                        ("attack", 0.001),
                        ("decay", 0.07),
                        ("sustain", 0.0),
                        ("release", 0.05),
                        ("filter_env", 0.5),
                        ("gain_db", -4.0),
                    ],
                ),
                vec![
                    fx(
                        "resonator",
                        &[
                            ("freq_hz", 95.0),
                            ("inharmonic", 0.8),
                            ("decay", 0.93),
                            ("damping_hz", 4200.0),
                            ("stereo", 0.35),
                            ("mix", 0.55),
                            ("gain_db", 3.0),
                        ],
                    ),
                    split_dist(
                        "asymmetric",
                        90.0,
                        &[("drive_db", 24.0), ("tone", 6500.0), ("level_db", 2.0)],
                    ),
                    fx(
                        "reverb",
                        &[("mix", 0.16), ("size", 0.22), ("damping", 0.25), ("early", 0.6)],
                    ),
                ],
            );
            let mut body = device(
                "subtractive",
                &[
                    ("attack", 0.001),
                    ("decay", 0.28),
                    ("sustain", 0.0),
                    ("release", 0.1),
                    ("cutoff", 900.0),
                    ("gain_db", -4.0),
                ],
            );
            body.params.insert(
                "waveform".to_owned(),
                glaux_core::ParamValue::Enum("sine".to_owned()),
            );
            p.layers = vec![layer("低域の胴", 0, 0.0, body)];
            p
        },
        preset(
            "金属スクレープ",
            "金属をこする・引きずるような、きしみ続ける音。粗いテーブル(digital)を ring_mod で割り切れない成分に砕き、\
            resonator で胴を鳴らし、折り返して(fold)歪ませる。長い音・グライドで。きしみは ring_mod の lfo_depth",
            wavetable_with(
                "digital",
                &[
                    ("position", 0.55),
                    ("warp_amount", 0.4),
                    ("cutoff", 5200.0),
                    ("lfo1_rate", 0.7),
                    ("lfo1_depth", 0.45),
                    ("attack", 0.03),
                    ("sustain", 0.9),
                    ("release", 0.25),
                    ("gain_db", -12.0),
                ],
                &[("warp", "bend"), ("lfo1_target", "position"), ("lfo1_shape", "random")],
            ),
            vec![
                fx(
                    "ring_mod",
                    &[
                        ("freq_hz", 173.0),
                        ("lfo_rate", 3.7),
                        ("lfo_depth", 0.18),
                        ("stereo_offset", 4.0),
                        ("mix", 0.75),
                    ],
                ),
                fx(
                    "resonator",
                    &[
                        ("freq_hz", 140.0),
                        ("inharmonic", 0.9),
                        ("decay", 0.9),
                        ("damping_hz", 6500.0),
                        ("stereo", 0.6),
                        ("mix", 0.5),
                    ],
                ),
                split_dist(
                    "fold",
                    100.0,
                    &[("drive_db", 16.0), ("tone", 6000.0), ("level_db", 2.0)],
                ),
                fx("reverb", &[("mix", 0.14), ("size", 0.25), ("damping", 0.3)]),
            ],
        ),
        {
            let mut p = preset(
                "重機のクランク",
                "機械の歯車・鎖が噛み合う「ガコン」。割り切れない比の FM を低く短く鳴らし、ring_mod と resonator で鉄の塊に。\
                軽いベルにしないため、比は低く(1.41)余韻は短い。16 分の変則的な刻みやスネアの重ねに。C1〜C3 で",
                device(
                    "fm",
                    &[
                        ("ratio", 1.41),
                        ("index", 7.0),
                        ("index_decay", 0.09),
                        ("index_sustain", 0.15),
                        ("feedback", 0.45),
                        ("attack", 0.001),
                        ("decay", 0.22),
                        ("sustain", 0.0),
                        ("release", 0.06),
                        ("gain_db", -7.0),
                    ],
                ),
                vec![
                    fx("ring_mod", &[("freq_hz", 87.0), ("mix", 0.45)]),
                    fx(
                        "resonator",
                        &[
                            ("freq_hz", 75.0),
                            ("inharmonic", 1.0),
                            ("decay", 0.88),
                            ("damping_hz", 3200.0),
                            ("stereo", 0.3),
                            ("mix", 0.5),
                            ("gain_db", 2.0),
                        ],
                    ),
                    split_dist(
                        "hard",
                        80.0,
                        &[("drive_db", 28.0), ("tone", 5000.0), ("level_db", 4.0)],
                    ),
                    fx("reverb", &[("mix", 0.12), ("size", 0.2), ("gate_ms", 180.0)]),
                ],
            );
            p.layers = vec![layer(
                "鎖の雑音",
                0,
                -8.0,
                noise_dev(
                    "white",
                    &[
                        ("noise", 0.7),
                        ("crackle", 0.4),
                        ("cutoff", 5000.0),
                        ("attack", 0.001),
                        ("decay", 0.12),
                        ("sustain", 0.0),
                        ("release", 0.05),
                        ("gain_db", -8.0),
                    ],
                ),
            )];
            p
        },
        // ---- 母音フィルタ・2 本目のオシレータ・PWM・音程のエンベロープの手本 ----
        {
            let mut p = preset(
                "リディム・トークベース",
                "「ヤ・オ・イ」としゃべるベース。formant フィルタの母音を mod1(3 連の 8 分)で動かし、disperser で粘らせ、\
                multiband の upward(OTT)で細部まで前に出す。サブは層(サイン)で歪ませない。母音の動きは cutoff と mod1_cutoff、\
                刻みは mod1_rate。E1〜C2 を短い音と長い音で",
                wavetable_with(
                    "analog",
                    &[
                        ("position", 0.8),
                        ("unison", 1.0),
                        ("cutoff", 620.0),
                        ("resonance", 0.6),
                        ("filter_env", 0.0),
                        ("key_track", 0.0),
                        ("mod1_rate", 3.0),
                        ("mod1_cutoff", 0.45),
                        ("attack", 0.002),
                        ("sustain", 1.0),
                        ("release", 0.05),
                        ("gain_db", -8.0),
                    ],
                    &[("filter_type", "formant"), ("mod1_shape", "wub")],
                ),
                vec![
                    split_dist(
                        "tanh",
                        120.0,
                        &[("drive_db", 18.0), ("tone", 8000.0), ("level_db", -1.0)],
                    ),
                    fx(
                        "disperser",
                        &[("freq_hz", 180.0), ("pinch", 1.2), ("amount", 12.0)],
                    ),
                    fx(
                        "multiband",
                        &[
                            ("upward", 0.6),
                            ("up_threshold_db", -24.0),
                            ("time", 0.6),
                            ("depth", 0.8),
                        ],
                    ),
                    fx("limiter", &[("input_db", 0.0), ("ceiling_db", -2.0)]),
                ],
            );
            p.layers = vec![layer(
                "サブ",
                0,
                -4.0,
                subtractive_with(
                    &[
                        ("attack", 0.003),
                        ("sustain", 1.0),
                        ("release", 0.05),
                        ("cutoff", 2000.0),
                        ("gain_db", -10.0),
                    ],
                    &[("waveform", "sine")],
                ),
            )];
            p
        },
        preset(
            "クラシック PWM アナログパッド",
            "70〜80 年代のアナログ・ストリングス風のパッド。矩形波のパルス幅を mod1 でゆっくり揺らし(PWM)、少しずらした\
            2 本目の鋸波(osc2)を重ねる。揺れの深さは mod1_pw、太さは osc2_level と osc2_detune。和音を長く",
            subtractive_with(
                &[
                    ("pulse_width", 0.5),
                    ("mod1_hz", 0.35),
                    ("mod1_pw", 0.7),
                    ("osc2_level", 0.6),
                    ("osc2_detune", 9.0),
                    ("cutoff", 1900.0),
                    ("resonance", 0.12),
                    ("filter_env", 0.15),
                    ("attack", 0.5),
                    ("decay", 1.0),
                    ("sustain", 0.85),
                    ("release", 1.2),
                    ("gain_db", -12.0),
                ],
                &[("waveform", "square"), ("osc2_waveform", "saw"), ("filter_type", "lp24")],
            ),
            vec![
                fx("chorus", &[("mix", 0.4)]),
                fx("reverb", &[("mix", 0.25), ("size", 0.7)]),
            ],
        ),
        preset(
            "チップチューン PSG リード",
            "ファミコン・ゲームボーイ風のリード。幅 25% の矩形波(pulse_width 0.25)に、頭で 5 度上から落ちる短い弾み(pitch_env)。\
            細く鼻にかけるなら pulse_width 0.125。C4〜C6 の速いフレーズ・分散和音に。ドラムは noise_color lfsr で",
            subtractive_with(
                &[
                    ("pulse_width", 0.25),
                    ("pitch_env_semi", 7.0),
                    ("pitch_env_decay", 0.025),
                    ("cutoff", 14000.0),
                    ("resonance", 0.0),
                    ("filter_env", 0.0),
                    ("attack", 0.001),
                    ("decay", 0.12),
                    ("sustain", 0.6),
                    ("release", 0.03),
                    ("gain_db", -12.0),
                ],
                &[("waveform", "square")],
            ),
            vec![fx("limiter", &[("input_db", 0.0), ("ceiling_db", -2.0)])],
        ),
        {
            let mut d = subtractive_with(
                &[
                    ("osc_level", 0.35),
                    ("osc2_level", 1.0),
                    ("osc2_semi", 15.0),
                    ("osc2_detune", 0.0),
                    ("pitch_env_semi", -3.0),
                    ("pitch_env_decay", 0.04),
                    ("cutoff", 6500.0),
                    ("resonance", 0.1),
                    ("filter_env", 0.35),
                    ("attack", 0.002),
                    ("decay", 0.4),
                    ("sustain", 0.75),
                    ("release", 0.15),
                    ("gain_db", -7.0),
                ],
                &[("waveform", "saw"), ("osc2_waveform", "saw")],
            );
            d.params.insert(
                "osc2_sync".to_owned(),
                glaux_core::ParamValue::Bool(true),
            );
            let mut p = preset(
                "ハードシンク・リード",
                "ギラつくシンクリード。2 本目の鋸波を元の周期で巻き戻す(osc2_sync)。マクロ「ギラつき」が osc2_semi を動かし、\
                音程は変えずに倍音だけがうねる(オートメーションで上げ下げすると「ギュイーン」)。C3〜C5 のリード・効果音に",
                d,
                vec![
                    fx("delay", &[("mix", 0.18)]),
                    fx("reverb", &[("mix", 0.12), ("size", 0.45)]),
                    fx("limiter", &[("input_db", 0.0), ("ceiling_db", -2.0)]),
                ],
            );
            p.macros = vec![glaux_core::Macro {
                name: "ギラつき".to_owned(),
                value: 0.625,
                targets: vec![glaux_core::MacroTarget {
                    target: glaux_core::ParamPath::device("osc2_semi"),
                    min: 0.0,
                    max: 24.0,
                    curve: 0.0,
                }],
            }];
            p
        },
        // ---- industrial キット・キャビネット・フリーズ・歪み前リバーブの手本 ----
        {
            let mut d = device("drum", &[("kick_punch", 0.7), ("tone", 0.45), ("gain_db", -8.0)]);
            d.params.insert(
                "kit".to_owned(),
                glaux_core::ParamValue::Enum("industrial".to_owned()),
            );
            preset(
                "インダストリアルドラムキット",
                "歪みきったキックと鉄板のスネア・パイプの打楽器。低域を分けて歪ませ、鉄の箱(reverb の metallic)で短く鳴らす。\
                duck で打撃の間だけ響きを沈めるので、頭は埋もれない。write_drums の style industrial と(パイプは 56・60〜68・75〜77)",
                d,
                vec![
                    split_dist(
                        "asymmetric",
                        90.0,
                        &[("drive_db", 9.0), ("tone", 7000.0), ("level_db", -1.0)],
                    ),
                    fx_with(
                        "reverb",
                        &[("mix", 0.18), ("size", 0.35), ("damping", 0.3), ("duck", 0.4)],
                        &[("character", "metallic")],
                    ),
                    fx("limiter", &[("input_db", 0.0), ("ceiling_db", -2.0)]),
                ],
            )
        },
        preset(
            "メタルハイゲインギター",
            "モダンなハイゲイン。amp の cab を modern(深い低域と引っ込んだ中域)にした、メタル・ジェントの刻み。\
            E1〜E3 のパワーコードを articulation palm_mute で。中域で押すなら cab を british に",
            device(
                "pluck",
                &[("decay", 1.4), ("brightness", 0.75), ("pick", 0.9)],
            ),
            vec![
                fx("eq", &[("low_gain_db", -3.0), ("low_freq", 120.0)]),
                fx_with(
                    "amp",
                    &[
                        ("gain_db", 46.0),
                        ("tone", 0.55),
                        ("presence", 0.4),
                        ("level_db", -9.0),
                    ],
                    &[("cab", "modern")],
                ),
                fx("limiter", &[("input_db", 0.0), ("ceiling_db", -2.0)]),
            ],
        ),
        {
            let mut shift = fx(
                "freq_shift",
                &[("shift_hz", 0.0), ("fine_hz", 0.35), ("mix", 0.35)],
            );
            shift.params.insert(
                "stereo_invert".to_owned(),
                glaux_core::ParamValue::Bool(true),
            );
            let mut p = preset(
                "フリーズシネマティックパッド",
                "映画の空気のパッド。freq_shift のごく小さいずれ(左右で逆向き)がゆっくり回り、長いホールの響きへ溶ける。\
                マクロ「フリーズ」を 0.5 以上にすると、そのときの響きが凍って鳴り続ける(和音を鳴らした直後に macro/1 の\
                オートメーションで入れる。初めから入れると無音)。和音を長く",
                subtractive_with(
                    &[
                        ("unison", 5.0),
                        ("detune", 14.0),
                        ("spread", 0.8),
                        ("analog", 0.3),
                        ("cutoff", 1600.0),
                        ("resonance", 0.1),
                        ("filter_env", 0.2),
                        ("attack", 0.8),
                        ("decay", 1.5),
                        ("sustain", 0.8),
                        ("release", 1.8),
                        ("gain_db", -7.0),
                    ],
                    &[("waveform", "saw"), ("filter_type", "lp24")],
                ),
                vec![
                    shift,
                    fx_with(
                        "reverb",
                        &[
                            ("mix", 0.5),
                            ("size", 0.9),
                            ("damping", 0.35),
                            ("modulation", 0.35),
                            ("low_mult", 0.7),
                            ("duck", 0.25),
                        ],
                        &[("character", "hall")],
                    ),
                ],
            );
            p.macros = vec![glaux_core::Macro {
                name: "フリーズ".to_owned(),
                value: 0.0,
                targets: vec![glaux_core::MacroTarget {
                    target: glaux_core::ParamPath::effect(slot_id(1), "freeze"),
                    min: 0.0,
                    max: 1.0,
                    curve: 0.0,
                }],
            }];
            p
        },
        preset(
            "シューゲイザー・歪み前リバーブギター",
            "リバーブを歪みの前に置き、響きごと歪ませて音の壁にする(ふつうの順番と逆)。pluck → 長いホール → amp(cab british)→\
            コーラス。壁の厚さは reverb の mix、濁りは amp の gain_db。2〜3 音の和音を全音符でかき鳴らす",
            device(
                "pluck",
                &[("decay", 4.0), ("brightness", 0.6), ("pick", 0.6)],
            ),
            vec![
                fx_with(
                    "reverb",
                    &[
                        ("mix", 0.55),
                        ("size", 0.75),
                        ("damping", 0.4),
                        ("modulation", 0.4),
                        ("low_mult", 0.6),
                    ],
                    &[("character", "hall")],
                ),
                fx_with(
                    "amp",
                    &[
                        ("gain_db", 34.0),
                        ("tone", 0.45),
                        ("presence", 0.25),
                        ("level_db", -13.0),
                    ],
                    &[("cab", "british")],
                ),
                fx("chorus", &[("mix", 0.35)]),
                fx("limiter", &[("input_db", 0.0), ("ceiling_db", -2.0)]),
            ],
        ),
        preset(
            "グラニュラー・シネマティックパッド",
            "粒になって昇っていく映画のパッド。grain_delay(1 オクターブ上・左右に散る)→ 長いホール。きらめきの量は\
            grain_delay の mix、昇り続ける長さは feedback、暗くするなら pitch -12。和音を 2〜4 小節の長さで。\
            track/cc11 のオートメーションで膨らませると映える",
            subtractive_with(
                &[
                    ("unison", 5.0),
                    ("detune", 12.0),
                    ("spread", 0.7),
                    ("analog", 0.3),
                    ("cutoff", 1400.0),
                    ("resonance", 0.1),
                    ("filter_env", 0.2),
                    ("attack", 0.6),
                    ("decay", 1.5),
                    ("sustain", 0.8),
                    ("release", 1.6),
                    ("gain_db", -7.0),
                ],
                &[("waveform", "saw"), ("filter_type", "lp24")],
            ),
            vec![
                fx("eq", &[("hp_freq", 120.0)]),
                fx(
                    "grain_delay",
                    &[
                        ("delay_ms", 380.0),
                        ("grain_ms", 140.0),
                        ("pitch", 12.0),
                        ("feedback", 0.55),
                        ("spray", 0.4),
                        ("spread", 0.8),
                        ("mix", 0.4),
                    ],
                ),
                fx_with(
                    "reverb",
                    &[
                        ("mix", 0.4),
                        ("size", 0.85),
                        ("damping", 0.4),
                        ("modulation", 0.3),
                        ("low_mult", 0.7),
                    ],
                    &[("character", "hall")],
                ),
            ],
        ),
        preset(
            "グラニュラーグリッチ・プラック",
            "短い音の後ろで、細かい粒がばらばらに散るグリッチ。IDM・ローファイ・映像の電子音に。16 分〜8 分の短い音で、\
            すき間を空けて書く。散り方は grain_delay の spray、粗さは grain_ms(短いほどざらつく)",
            subtractive_with(
                &[
                    ("cutoff", 900.0),
                    ("resonance", 0.25),
                    ("filter_env", 0.6),
                    ("filter_decay", 0.12),
                    ("attack", 0.002),
                    ("decay", 0.25),
                    ("sustain", 0.0),
                    ("release", 0.15),
                    ("gain_db", -3.0),
                ],
                &[("waveform", "saw"), ("filter_type", "lp24")],
            ),
            vec![
                fx(
                    "grain_delay",
                    &[
                        ("delay_ms", 180.0),
                        ("grain_ms", 28.0),
                        ("pitch", 0.0),
                        ("feedback", 0.5),
                        ("spray", 0.85),
                        ("spread", 1.0),
                        ("mix", 0.4),
                    ],
                ),
                fx("reverb", &[("mix", 0.15), ("size", 0.4)]),
            ],
        ),
        preset(
            "ボコーダー・キャリア(ロボット声用)",
            "シンセが喋るロボット声のキャリア(音程を決める側)。**vocoder の source に声のトラックの ID を入れるまでは無音**\
            (set_param path=fx/<id>/source)。和音か歌の旋律を長い音で弾き、言葉は声のトラックに任せる。元の声は音量を下げて隠す。\
            聞き取りにくければ unvoiced、太さは shift",
            subtractive_with(
                &[
                    ("unison", 3.0),
                    ("detune", 10.0),
                    ("spread", 0.3),
                    ("cutoff", 14000.0),
                    ("resonance", 0.0),
                    ("filter_env", 0.0),
                    ("attack", 0.005),
                    ("decay", 0.1),
                    ("sustain", 1.0),
                    ("release", 0.15),
                    ("gain_db", -6.0),
                ],
                &[("waveform", "saw")],
            ),
            vec![
                fx(
                    "vocoder",
                    &[
                        ("bands", 16.0),
                        ("release_ms", 35.0),
                        ("unvoiced", 0.35),
                        ("mix", 1.0),
                    ],
                ),
                fx("limiter", &[("input_db", 0.0), ("ceiling_db", -2.0)]),
            ],
        ),
        preset(
            "モデリング・グランドピアノ",
            "acoustic_string のグランドピアノ。強弱がそのまま表情になり、鍵盤の並びが左右に見える。伴奏・ソロの両方に。\
             和音をつなげるときは device/pedal のオートメーションで踏み替える",
            strings("grand_piano", &[]),
            vec![],
        ),
        preset(
            "モデリング・バラードピアノ",
            "acoustic_string の温かいグランドピアノ。柔らかいハンマーと、多めの共鳴・部屋の響き。ゆっくりした曲の弾き語り・前奏に。\
             ペダルは踏んだまま(pedal 1)なので、和音が変わる所で device/pedal を 0 に戻す",
            strings(
                "grand_piano",
                &[
                    ("hammer_hardness", 0.35),
                    ("sympathetic", 0.6),
                    ("brightness", 0.42),
                    ("room_mic", 0.28),
                    ("pedal", 1.0),
                ],
            ),
            vec![fx("reverb", &[("mix", 0.12), ("size", 0.6)])],
        ),
        preset(
            "モデリング・アップライトピアノ",
            "acoustic_string のレトロなアップライトピアノ。短めで素朴な鳴りと、わずかなうなり・打鍵の音。ポップス・ジャズの刻む伴奏に",
            strings(
                "upright_piano",
                &[("detune_2pol", 0.45), ("noise_detail", 0.55)],
            ),
            vec![],
        ),
        preset(
            "モデリング・フェルトピアノ",
            "acoustic_string のアップライトピアノの弦にフェルトを挟んだ、柔らかく近い音。打鍵・離鍵の音が聞こえる静かな曲・劇伴に。\
             弱め(強さ 30〜70)で弾く",
            strings(
                "upright_piano",
                &[
                    ("hammer_hardness", 0.12),
                    ("brightness", 0.25),
                    ("noise_detail", 0.85),
                    ("distance_m", 0.45),
                    ("preamp", 0.25),
                    ("gain_db", 4.0),
                ],
            ),
            vec![fx("reverb", &[("mix", 0.12), ("size", 0.45)])],
        ),
        preset(
            "モデリング・フォークギター",
            "acoustic_string の鉄弦のアコースティックギター。アルペジオ・ストロークの伴奏に。ノートの奏法 harmonic でハーモニクス、\
             palm_mute で刻み。弾く位置は pluck_pos(0.08 で硬く、0.25 で太く)",
            strings("steel_guitar", &[]),
            vec![],
        ),
        preset(
            "モデリング・クラシックギター",
            "acoustic_string のナイロン弦のギター。丸く温かい、ボサノバの伴奏・独奏に。pluck_pos を上げるほど柔らかい",
            strings("nylon_guitar", &[("room_mic", 0.18)]),
            vec![],
        ),
        preset(
            "モデリング・ウッドベース",
            "acoustic_string のウッドベース(指弾き)。ジャズの 4 ビート・アコースティックな曲の低音に。音域は E1〜G3",
            strings(
                "upright_bass",
                &[("noise_detail", 0.6), ("room_mic", 0.05)],
            ),
            vec![],
        ),
        preset(
            "モデリング・ソロバイオリン",
            "acoustic_bow のバイオリンの独奏。強弱で倍音が変わる、歌う旋律に。2 音目以降に奏法 legato を付けると弓を返さずにつながる。\
             palm_mute でピチカート、harmonic で笛のような高音。音域は G3〜E7",
            bow("violin", &[("vibrato", 0.45), ("gain_db", -2.0)]),
            vec![fx("reverb", &[("mix", 0.1), ("size", 0.55)])],
        ),
        preset(
            "モデリング・ソロビオラ",
            "acoustic_bow のビオラの独奏。くすんだ、内にこもる中域。静かな旋律・チェロとの対話に。音域は C3〜E6",
            bow("viola", &[("vibrato", 0.4), ("gain_db", -2.0)]),
            vec![fx("reverb", &[("mix", 0.1), ("size", 0.55)])],
        ),
        preset(
            "モデリング・ソロチェロ",
            "acoustic_bow のチェロの独奏。温かい低中域で歌う。劇伴の主題・バラードの裏の旋律に。奏法 portamento を大きな跳躍に少しだけ。\
             音域は C2〜C6",
            bow("cello", &[("vibrato", 0.45), ("body_size", 0.55)]),
            vec![fx("reverb", &[("mix", 0.12), ("size", 0.6)])],
        ),
        preset(
            "モデリング・弓のコントラバス",
            "acoustic_bow のコントラバス(弓)。長く伸びる、うなるような低音。劇伴の不穏な低音・弦の土台に。奏法 palm_mute で指弾き。\
             音域は E1〜G4",
            bow("contrabass", &[("rosin_noise", 0.5)]),
            vec![],
        ),
        preset(
            "モデリング・スルポンティチェロ",
            "acoustic_bow のバイオリンを駒のすぐそばで弾いた、ガラスのようにざわつく音。ホラー・緊張の場面の長い音・刻みに",
            bow(
                "violin",
                &[
                    ("bow_position", 1.0),
                    ("rosin_noise", 0.8),
                    ("vibrato", 0.05),
                    ("room_mic", 0.35),
                    ("gain_db", -6.5),
                ],
            ),
            vec![],
        ),
        preset(
            "モデリング・フルート",
            "acoustic_wind のフルート。息の混じる澄んだ旋律に。伸ばした音は少し遅れて揺れる。音域は C4〜C7",
            wind("flute", &[("breath_noise", 0.45)]),
            vec![fx("reverb", &[("mix", 0.12), ("size", 0.55)])],
        ),
        preset(
            "モデリング・クラリネット",
            "acoustic_wind のクラリネット。木の香りのする丸い低音と、澄んだ高音。のどかな旋律・木管の内声に。音域は D3〜G6",
            wind("clarinet", &[]),
            vec![fx("reverb", &[("mix", 0.08), ("size", 0.5)])],
        ),
        preset(
            "モデリング・アルトサックス",
            "acoustic_wind のアルトサックス。ポップス・ジャズの歌うソロに。growl を上げると濁った叫び、奏法 bend でしゃくり上げ。\
             音域は Db3〜A5",
            wind(
                "saxophone",
                &[("vibrato", 0.45), ("breath_noise", 0.5), ("growl", 0.08)],
            ),
            vec![fx("reverb", &[("mix", 0.1), ("size", 0.45)])],
        ),
        preset(
            "モデリング・ファンファーレトランペット",
            "acoustic_wind のトランペット。強く吹く(強さ 100 以上)ほど鋭く輝く。ファンファーレ・ホーンの決めに。奏法 palm_mute で弱音器。\
             音域は E3〜C6",
            wind(
                "trumpet",
                &[("attack", 0.7), ("breath", 0.58), ("bell_flare", 0.6)],
            ),
            vec![fx("reverb", &[("mix", 0.1), ("size", 0.6)])],
        ),
        preset(
            "モデリング・ミュートトランペット",
            "acoustic_wind のトランペットに弱音器。鼻に掛かった細い音で、夜のジャズ・ローファイの旋律に。強さ 40〜80 で吹く",
            wind(
                "trumpet",
                &[
                    ("mute", 1.0),
                    ("vibrato", 0.45),
                    ("distance_m", 0.5),
                    ("gain_db", 6.0),
                ],
            ),
            vec![fx("reverb", &[("mix", 0.12), ("size", 0.45)])],
        ),
        preset(
            "モデリング・ホルン",
            "acoustic_wind のフレンチホルン。後ろの壁から包むように届く、丸く遠い音。壮大な場面の主題・和音の内声に。\
             強く吹くと金属の輝きが出る。音域は B1〜F5",
            wind("french_horn", &[("room_mic", 0.25)]),
            vec![fx("reverb", &[("mix", 0.12), ("size", 0.7)])],
        ),
        preset(
            "モデリング・スネア",
            "acoustic_perc のスネア。強弱・打つ位置・響き線まで物理モデル。ロールやゴーストノートも同じ音の繰り返しにならない。\
             D2 が普通の胴、strike_pos を 1 にするとリムショット、snare_buzz 0 で響き線を外す",
            perc("snare_drum", &[("room_mic", 0.3)]),
            vec![],
        ),
        preset(
            "モデリング・キックとタム",
            "acoustic_perc のキックとタム。音の高さがそのまま太鼓の高さ(C2 でキック、G2 でフロアタム、D3 でハイタム)。\
             フィル・タム回しに",
            perc("kick_tom", &[("room_mic", 0.25), ("tension_drop", 0.5)]),
            vec![],
        ),
        preset(
            "モデリング・シネマティック大太鼓",
            "acoustic_perc の巨大な太鼓。強く叩くほど大きくうなってから下りてくる。劇伴のブーム・場面の転換に。C1〜C2 で",
            perc(
                "kick_tom",
                &[
                    ("tension_drop", 0.9),
                    ("size", 1.0),
                    ("damping", 0.05),
                    ("mallet_hardness", 0.3),
                    ("distance_m", 1.2),
                    ("room_mic", 0.6),
                    ("gain_db", 3.0),
                ],
            ),
            vec![fx("reverb", &[("mix", 0.18), ("size", 0.85)])],
        ),
        preset(
            "モデリング・クラッシュシンバル",
            "acoustic_perc のシンバル。叩いた少し後に高い音が開く。奏法 staccato でノートの終わりに手で掴む(チョーク)。\
             C#3 が普通のクラッシュ、低い音ほど大きいライド寄り",
            perc("cymbal", &[("shimmer", 0.6), ("gain_db", 4.0)]),
            vec![],
        ),
        preset(
            "モデリング・ティンパニ",
            "acoustic_perc のティンパニ。音程のはっきりした、ホールの奥で鳴る太鼓。ロールは 32 分で強弱を付けて。奏法 bend で\
             ペダルのしゃくり。音域は D2〜C4",
            perc("timpani", &[("room_mic", 0.3)]),
            vec![fx("reverb", &[("mix", 0.12), ("size", 0.75)])],
        ),
        preset(
            "モデリング・マリンバ",
            "acoustic_perc のマリンバ。木の音板と共鳴管の、丸く温かい音。ミニマルな反復・かわいい旋律に。音域は F2〜C7",
            perc("marimba_vibe", &[("mallet_hardness", 0.4), ("gain_db", 3.0)]),
            vec![],
        ),
        preset(
            "モデリング・ビブラフォン",
            "acoustic_perc のビブラフォン。長く伸びる金属の音板。夜のジャズ・ローファイの和音に。ノートを離すと止まるので、\
             伸ばしたい音は長く書く。音域は F3〜F6",
            perc(
                "marimba_vibe",
                &[
                    ("material", 1.0),
                    ("mallet_hardness", 0.3),
                    ("damping", 0.15),
                    ("gain_db", 3.0),
                ],
            ),
            vec![fx("reverb", &[("mix", 0.12), ("size", 0.5)])],
        ),
        preset(
            "モデリング・木を叩く音",
            "acoustic_perc で木の塊を叩く、乾いた打撃音。ノックの効果音・ウッドブロック風の刻みに。高い音ほど小さい物になる",
            perc("wood_metal_hit", &[("material", 0.0), ("snare_buzz", 0.0), ("gain_db", 6.0)]),
            vec![],
        ),
        preset(
            "モデリング・割れるガラス",
            "acoustic_perc でガラスを割る効果音。叩いた後に破片が散る。snare_buzz で破片の量、size で器の大きさ",
            perc(
                "wood_metal_hit",
                &[
                    ("material", 0.66),
                    ("snare_buzz", 0.9),
                    ("mallet_hardness", 0.9),
                    ("size", 0.35),
                    ("gain_db", 4.0),
                ],
            ),
            vec![],
        ),
        preset(
            "モデリング・鉄を叩く音",
            "acoustic_perc で鉄の棒や板を叩く、長く尾を引く金属の打撃音。工場の打音・アクションの剣や扉に",
            perc(
                "wood_metal_hit",
                &[
                    ("material", 1.0),
                    ("snare_buzz", 0.0),
                    ("shimmer", 0.7),
                    ("mallet_hardness", 0.8),
                ],
            ),
            vec![],
        ),
        preset(
            "モデリング・砂利を歩く足音",
            "acoustic_perc の足音。1 音が 1 歩(踵から爪先)で、伸ばすと砂利を擦り続ける。material 0 と snare_buzz 0.1 で木の床。\
             強さを 1 歩ごとに変えると自然",
            perc(
                "footstep_scrape",
                &[("material", 0.33), ("snare_buzz", 0.7), ("noise_detail", 0.5)],
            ),
            vec![],
        ),
        preset(
            "モデリング・ラチェットと歯車",
            "acoustic_perc の機械の音。短いノートでスイッチのカチッ、伸ばすと歯車が回り続け、離すと掛け金が戻る。\
             size を下げると速く小さい機械になる",
            perc(
                "mechanical_foley",
                &[("material", 0.6), ("snare_buzz", 0.7), ("gain_db", 6.0)],
            ),
            vec![],
        ),
        preset(
            "エレキ・ストラトクリーン",
            "electric_string のストラト系シングルコイル + 真空管クリーンアンプ(clean_twin) + スプリングリバーブ。澄んだ鈴鳴りのカッティング・アルペジオに",
            elec("strat_single", &[("tone", 0.88)]),
            vec![
                fx_with(
                    "tube_amp",
                    &[
                        ("gain", 0.24),
                        ("bass", 0.55),
                        ("mid", 0.45),
                        ("treble", 0.65),
                        ("master", 0.48),
                        ("room_mic", 0.14),
                    ],
                    &[("amp_model", "clean_twin"), ("room", "wood_room")],
                ),
                fx_with(
                    "analog_reverb",
                    &[
                        ("decay_s", 2.0),
                        ("drip", 0.62),
                        ("damping", 0.42),
                        ("mix", 0.22),
                    ],
                    &[("reverb_model", "spring_tank")],
                ),
            ],
        ),
        preset(
            "エレキ・TSブーストリード",
            "レスポール系ハム + TS 中域ブーストペダル + Brit Plexi + テープエコー＆EMT プレート。太く歌うロックリードソロに",
            elec("les_paul_humbucker", &[("tone", 0.86)]),
            vec![
                fx_with(
                    "pedal_drive",
                    &[
                        ("drive", 0.35),
                        ("tone", 0.62),
                        ("tight", 0.55),
                        ("level_db", 3.0),
                    ],
                    &[("pedal_model", "ts_mid")],
                ),
                fx_with(
                    "tube_amp",
                    &[
                        ("gain", 0.62),
                        ("bass", 0.5),
                        ("mid", 0.66),
                        ("treble", 0.62),
                        ("master", 0.58),
                        ("sag", 0.38),
                        ("room_mic", 0.12),
                    ],
                    &[("amp_model", "brit_plexi"), ("room", "dead_booth")],
                ),
                fx_with(
                    "analog_delay",
                    &[
                        ("time_ms", 380.0),
                        ("feedback", 0.38),
                        ("tone", 0.48),
                        ("wow_flutter", 0.28),
                        ("mix", 0.24),
                    ],
                    &[("delay_model", "tape_echo"), ("head_mode", "dual")],
                ),
                fx_with(
                    "analog_reverb",
                    &[
                        ("decay_s", 2.4),
                        ("damping", 0.45),
                        ("predelay_ms", 24.0),
                        ("mix", 0.18),
                    ],
                    &[("reverb_model", "emt_plate")],
                ),
            ],
        ),
        preset(
            "エレキ・ファズサイケデリック",
            "ストラトシングル + ゲルマニウムファズ + 真空管アンプ + スプリングリバーブ。弱弾きで澄み強弾きで毛羽立つヴィンテージファズ",
            elec("strat_single", &[("tone", 0.78)]),
            vec![
                fx_with(
                    "pedal_drive",
                    &[("drive", 0.76), ("tone", 0.52), ("tight", 0.25)],
                    &[("pedal_model", "fuzz_ge")],
                ),
                fx_with(
                    "tube_amp",
                    &[
                        ("gain", 0.32),
                        ("bass", 0.54),
                        ("mid", 0.58),
                        ("treble", 0.56),
                        ("master", 0.55),
                        ("sag", 0.55),
                        ("output_db", -2.0),
                    ],
                    &[("amp_model", "brit_plexi"), ("room", "wood_room")],
                ),
                fx_with(
                    "analog_reverb",
                    &[("decay_s", 2.3), ("drip", 0.72), ("mix", 0.24)],
                    &[("reverb_model", "spring_tank")],
                ),
            ],
        ),
        preset(
            "エレキ・80sコーラスクリーン",
            "ストラトシングル + LA-2A 光学コンプ + Clean Twin + BBD ステレオコーラス＆プレート。透き通るアルペジオ・ネオソウルに",
            elec("strat_single", &[("tone", 0.9)]),
            vec![
                fx_with(
                    "analog_comp",
                    &[
                        ("threshold_db", -20.0),
                        ("ratio", 4.0),
                        ("color", 0.3),
                        ("makeup_db", 4.5),
                    ],
                    &[("comp_model", "opto_la2a")],
                ),
                fx_with(
                    "tube_amp",
                    &[
                        ("gain", 0.2),
                        ("bass", 0.52),
                        ("mid", 0.48),
                        ("treble", 0.66),
                        ("master", 0.46),
                        ("room_mic", 0.1),
                    ],
                    &[("amp_model", "clean_twin"), ("room", "wood_room")],
                ),
                fx_with(
                    "analog_delay",
                    &[
                        ("time_ms", 260.0),
                        ("wow_flutter", 0.52),
                        ("mod_rate_hz", 0.75),
                        ("tone", 0.68),
                        ("width", 1.0),
                        ("mix", 0.45),
                    ],
                    &[("delay_model", "bbd_chorus")],
                ),
                fx_with(
                    "analog_reverb",
                    &[("decay_s", 2.2), ("predelay_ms", 18.0), ("mix", 0.2)],
                    &[("reverb_model", "emt_plate")],
                ),
            ],
        ),
        preset(
            "エレキ・オルタナRATディストーション",
            "テレキャスターリア + RAT ハードクリップペダル + クラス A 真空管アンプ。ザラついた荒々しいオルタナ／インディーロックに",
            elec("tele_twang", &[("pick_hardness", 0.75), ("tone", 0.85)]),
            vec![
                fx_with(
                    "pedal_drive",
                    &[("drive", 0.68), ("tone", 0.56), ("tight", 0.42)],
                    &[("pedal_model", "rat_hard")],
                ),
                fx_with(
                    "tube_amp",
                    &[
                        ("gain", 0.36),
                        ("bass", 0.52),
                        ("mid", 0.56),
                        ("treble", 0.62),
                        ("master", 0.5),
                        ("output_db", -2.0),
                    ],
                    &[("amp_model", "chime_ac"), ("room", "dead_booth")],
                ),
            ],
        ),
        preset(
            "エレキ・Klonエッジクランチ",
            "テレキャスターリア + Klon クリーンブレンドペダル + クラス A 真空管アンプ + BBD アナログディレイ。コードの分離と立体感が際立つモダンロック・ブルースに",
            elec("tele_twang", &[("pick_hardness", 0.65), ("tone", 0.82)]),
            vec![
                fx_with(
                    "pedal_drive",
                    &[
                        ("drive", 0.46),
                        ("tone", 0.6),
                        ("clean_blend", 0.15),
                        ("level_db", 2.0),
                    ],
                    &[("pedal_model", "klon_clean")],
                ),
                fx_with(
                    "tube_amp",
                    &[
                        ("gain", 0.34),
                        ("bass", 0.5),
                        ("mid", 0.58),
                        ("treble", 0.64),
                        ("master", 0.5),
                        ("output_db", -1.5),
                    ],
                    &[("amp_model", "chime_ac"), ("room", "wood_room")],
                ),
                fx_with(
                    "analog_delay",
                    &[
                        ("time_ms", 310.0),
                        ("feedback", 0.34),
                        ("tone", 0.45),
                        ("wow_flutter", 0.25),
                        ("mix", 0.22),
                    ],
                    &[("delay_model", "bbd_delay"), ("head_mode", "single")],
                ),
            ],
        ),
        preset(
            "エレキ・レスポールクランチ",
            "electric_string のレスポール系ハムバッカー + 真空管ブリティッシュアンプ(brit_plexi)。太く粘るロックリフ・ソロに。奏法 palm_mute でタイトな刻み",
            elec("les_paul_humbucker", &[("tone", 0.84)]),
            vec![fx_with(
                "tube_amp",
                &[
                    ("gain", 0.62),
                    ("tight", 0.35),
                    ("bass", 0.52),
                    ("mid", 0.62),
                    ("treble", 0.62),
                    ("master", 0.58),
                    ("sag", 0.4),
                    ("room_mic", 0.14),
                ],
                &[("amp_model", "brit_plexi"), ("room", "dead_booth")],
            )],
        ),
        preset(
            "エレキ・ハイゲインメタル",
            "electric_string のレスポール系ハムバッカー + 4 段真空管ハイゲインアンプ(modern_highgain / V30 4x12)。奏法 palm_mute でザクザクした低音リフ刻みに",
            elec(
                "les_paul_humbucker",
                &[("pick_hardness", 0.78), ("tone", 0.9)],
            ),
            vec![fx_with(
                "tube_amp",
                &[
                    ("gain", 0.82),
                    ("tight", 0.62),
                    ("bass", 0.54),
                    ("mid", 0.48),
                    ("treble", 0.66),
                    ("presence", 0.62),
                    ("master", 0.52),
                    ("sag", 0.25),
                    ("room_mic", 0.1),
                ],
                &[("amp_model", "modern_highgain"), ("room", "dead_booth")],
            )],
        ),
        preset(
            "エレキ・テレキャスカッティング",
            "electric_string のテレキャスター系リア + クラス A 真空管アンプ(chime_ac)。歯切れのよい鋭いトゥワングでファンク・ロックのコードカッティングに",
            elec("tele_twang", &[("pick_hardness", 0.72)]),
            vec![fx_with(
                "tube_amp",
                &[
                    ("gain", 0.38),
                    ("bass", 0.48),
                    ("mid", 0.58),
                    ("treble", 0.68),
                    ("master", 0.52),
                    ("room_mic", 0.14),
                ],
                &[("amp_model", "chime_ac"), ("room", "dead_booth")],
            )],
        ),
        preset(
            "エレキ・セミアコジャズ",
            "electric_string のセミホロウ系フロント + 真空管クリーンアンプ。トーンを少し絞った温かい箱鳴りでジャズ・ネオソウルに",
            elec("semi_hollow", &[("tone", 0.58), ("body_resonance", 0.6)]),
            vec![
                fx_with(
                    "tube_amp",
                    &[
                        ("gain", 0.18),
                        ("bass", 0.58),
                        ("mid", 0.52),
                        ("treble", 0.46),
                        ("master", 0.42),
                        ("room_mic", 0.16),
                    ],
                    &[("amp_model", "clean_twin"), ("room", "wood_room")],
                ),
                fx("reverb", &[("mix", 0.12), ("size", 0.5)]),
            ],
        ),
        preset(
            "エレキ・ジャズベース",
            "electric_string のジャズベース(2 ピックアップ並列) + SVT 真空管ベースアンプ。輪郭の明瞭な指弾き・スラップの土台に。音域は E1〜G3",
            elec("jazz_bass", &[("pick_hardness", 0.35)]),
            vec![fx_with(
                "tube_amp",
                &[
                    ("gain", 0.36),
                    ("bass", 0.6),
                    ("mid", 0.55),
                    ("treble", 0.55),
                    ("master", 0.52),
                ],
                &[("amp_model", "bass_svt"), ("room", "dry_close")],
            )],
        ),
        preset(
            "エレキ・プレシジョンベース",
            "electric_string のプレシジョンベース(スプリットハム) + 1176 FET コンプ + SVT 真空管ベースアンプ。太く前に出るロック・ポップスの低音に。音域は E1〜G3",
            elec("precision_bass", &[("pick_hardness", 0.58)]),
            vec![
                fx_with(
                    "analog_comp",
                    &[
                        ("threshold_db", -22.0),
                        ("ratio", 6.0),
                        ("attack_ms", 0.5),
                        ("release_ms", 120.0),
                        ("sc_hpf_hz", 90.0),
                        ("color", 0.4),
                        ("makeup_db", 2.0),
                    ],
                    &[("comp_model", "fet_1176")],
                ),
                fx_with(
                    "tube_amp",
                    &[
                        ("gain", 0.46),
                        ("bass", 0.58),
                        ("mid", 0.6),
                        ("treble", 0.58),
                        ("master", 0.54),
                        ("output_db", -1.5),
                    ],
                    &[("amp_model", "bass_svt"), ("room", "dry_close")],
                ),
            ],
        ),
    ]
}

/// 出荷時プリセットの版。上げると次回起動時に同名の出荷時プリセットを更新する
/// (ユーザーが独自に作った別名のプリセットには触れない)。
const FACTORY_VERSION: &str = "v20";

/// 出荷時プリセットを入れたことがあるか([`ensure_factory`] が済んでいるか)
pub(crate) fn has_factory(dir: &Path) -> bool {
    dir.join(".factory-installed").is_file()
}

/// 保存済みのプリセットを中身ごと全部(名前順)。壊れたファイルは黙って飛ばす
pub(crate) fn load_all(dir: &Path) -> Vec<std::sync::Arc<Preset>> {
    list(dir)
        .iter()
        .filter_map(|i| load(dir, &i.name).ok())
        .map(std::sync::Arc::new)
        .collect()
}

/// 出荷時プリセットを導入・更新する(アプリ起動時に呼ぶ)。
/// - マーカーが現行版: 何もしない(ユーザーが削除したものを復活させない)
/// - マーカーが旧版: 同名の出荷時プリセットを新定義で上書きして版を上げる
/// - マーカーなし(初回): 同名の既存ファイルがあれば尊重して残す
pub fn ensure_factory(dir: &Path) {
    let marker = dir.join(".factory-installed");
    let installed = std::fs::read_to_string(&marker).unwrap_or_default();
    if installed.trim() == FACTORY_VERSION {
        return;
    }
    let fresh_install = installed.trim().is_empty();
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    for p in factory_presets() {
        let path = preset_path(dir, &p.name);
        if path.exists() && fresh_install {
            continue; // 初回導入で同名がある = ユーザー作かもしれないので触らない
        }
        if let Ok(json) = serde_json::to_string_pretty(&p) {
            let _ = std::fs::write(&path, json);
        }
    }
    let _ = std::fs::write(&marker, format!("{FACTORY_VERSION}\n"));
}

/// プリセットを削除する。
pub fn remove(dir: &Path, name: &str) -> Result<(), String> {
    validate_name(name)?;
    std::fs::remove_file(preset_path(dir, name))
        .map_err(|_| format!("プリセットが見つかりません: {name}"))
}

/// プリセットをトラックに適用するコマンド列を作る(1 Batch で適用すること)。
/// 音源を差し替え、既存のエフェクトチェーンをプリセットの内容に置き換える。
pub fn apply_commands(track: &Track, preset: &Preset) -> Vec<Command> {
    let mut cmds = vec![Command::SetDevice {
        track: track.id.clone(),
        device: Some(preset.device.clone()),
    }];
    for e in &track.effects {
        cmds.push(Command::RemoveEffect { id: e.id.clone() });
    }
    let mut new_ids = Vec::new();
    for f in &preset.effects {
        let id = FxId::new();
        new_ids.push(id.clone());
        cmds.push(Command::AddEffect {
            track: track.id.clone(),
            effect: Effect {
                id,
                source: f.source.clone(),
                bypass: f.bypass,
                params: f.params.clone(),
                ui: Default::default(),
            },
            index: None,
        });
    }
    // 層とマクロも丸ごと入れ替える(プリセットに無ければ外す)
    if preset.layers != track.layers {
        cmds.push(Command::SetTrackProp {
            id: track.id.clone(),
            prop: glaux_core::TrackProp::Layers(preset.layers.clone()),
        });
    }
    let macros: Vec<glaux_core::Macro> = preset
        .macros
        .iter()
        .map(|m| {
            let mut m = m.clone();
            for t in &mut m.targets {
                if let glaux_core::ParamPath::Effect { id, .. } = &mut t.target {
                    if let Some(i) = (0..new_ids.len()).find(|&i| *id == slot_id(i)) {
                        *id = new_ids[i].clone();
                    }
                }
            }
            m
        })
        .collect();
    if macros != track.macros {
        cmds.push(Command::SetTrackProp {
            id: track.id.clone(),
            prop: glaux_core::TrackProp::Macros(macros),
        });
        // 前のマクロのオートメーション(macro/N)は意味が変わるので消す
        for lane in &track.automation {
            if matches!(lane.target, glaux_core::ParamPath::Macro { .. }) {
                cmds.push(Command::SetAutomationPoints {
                    track: track.id.clone(),
                    target: lane.target.clone(),
                    points: vec![],
                });
            }
        }
    }
    cmds
}

#[cfg(test)]
mod tests {
    use super::*;
    use glaux_core::{TrackId, TrackKind};

    fn track_with_patch() -> Track {
        let mut t = Track::new(TrackId::new(), "Lead", TrackKind::Midi);
        let mut device = Device::builtin("subtractive");
        device
            .params
            .insert("cutoff".to_owned(), glaux_core::ParamValue::Float(1200.0));
        t.device = Some(device);
        t.effects.push(Effect {
            id: FxId::new(),
            source: PluginSource::Builtin {
                name: "distortion".to_owned(),
            },
            bypass: false,
            params: ParamMap::new(),
            ui: Default::default(),
        });
        t
    }

    #[test]
    fn save_list_load_roundtrip() {
        let tmp = tempfile::tempdir().unwrap();
        let track = track_with_patch();
        save(
            tmp.path(),
            &track,
            "メタルリード",
            Some("刻み用".into()),
            false,
        )
        .unwrap();

        let infos = list(tmp.path());
        assert_eq!(infos.len(), 1);
        assert_eq!(infos[0].name, "メタルリード");
        assert_eq!(infos[0].instrument, "subtractive");
        assert_eq!(infos[0].effects, vec!["distortion".to_owned()]);

        let p = load(tmp.path(), "メタルリード").unwrap();
        assert_eq!(p.device, track.device.clone().unwrap());
        assert_eq!(p.effects.len(), 1);

        // 上書き保護
        assert!(save(tmp.path(), &track, "メタルリード", None, false).is_err());
        assert!(save(tmp.path(), &track, "メタルリード", None, true).is_ok());

        remove(tmp.path(), "メタルリード").unwrap();
        assert!(list(tmp.path()).is_empty());
    }

    #[test]
    fn rejects_bad_names() {
        let tmp = tempfile::tempdir().unwrap();
        let track = track_with_patch();
        for bad in ["", "  ", "a/b", "a\\b", "c:", ".hidden", "a*b"] {
            assert!(save(tmp.path(), &track, bad, None, false).is_err(), "{bad}");
        }
        assert!(load(tmp.path(), "../etc/passwd").is_err());
    }

    #[test]
    fn apply_commands_replace_device_and_effects() {
        let tmp = tempfile::tempdir().unwrap();
        let track = track_with_patch();
        let preset = save(tmp.path(), &track, "p", None, false).unwrap();

        // 適用先: 別のエフェクトを 2 つ持つトラック
        let mut dest = track_with_patch();
        dest.effects.push(Effect {
            id: FxId::new(),
            source: PluginSource::Builtin {
                name: "reverb".to_owned(),
            },
            bypass: false,
            params: ParamMap::new(),
            ui: Default::default(),
        });

        let cmds = apply_commands(&dest, &preset);
        // set_device + 既存 2 削除 + プリセット 1 追加
        assert_eq!(cmds.len(), 4);
        assert!(matches!(cmds[0], Command::SetDevice { .. }));
        assert!(matches!(cmds[1], Command::RemoveEffect { .. }));
        assert!(matches!(cmds[2], Command::RemoveEffect { .. }));
        assert!(matches!(cmds[3], Command::AddEffect { .. }));
    }

    #[test]
    fn noise_presets_bake_to_noise_only_subtractive() {
        let all = factory_presets();
        for name in ["レコードノイズ", "ノイズのライザー", "風"] {
            let p = all.iter().find(|p| p.name == name).expect(name);
            let (_, params) = glaux_dsp::bake_instrument(Some(&p.device));
            let glaux_dsp::InstrumentParams::Subtractive(sp) = params else {
                panic!("{name} は subtractive");
            };
            assert_eq!(sp.osc_level, 0.0, "{name}");
            assert!(sp.noise > 0.0);
        }
        let vinyl = all.iter().find(|p| p.name == "レコードノイズ").unwrap();
        let (_, params) = glaux_dsp::bake_instrument(Some(&vinyl.device));
        let glaux_dsp::InstrumentParams::Subtractive(sp) = params else {
            unreachable!()
        };
        assert_eq!(sp.noise_color, glaux_dsp::NoiseColor::Pink);
        assert!(sp.crackle > 0.2);
        // ライザーは長い立ち上がり(上限 10 秒に広げた)
        let riser = all.iter().find(|p| p.name == "ノイズのライザー").unwrap();
        let (_, params) = glaux_dsp::bake_instrument(Some(&riser.device));
        let glaux_dsp::InstrumentParams::Subtractive(sp) = params else {
            unreachable!()
        };
        assert_eq!(sp.attack, 4.0);
    }

    /// ウェーブテーブルの出荷時プリセットは、低い音で鳴らしても無音にならず、割れもしない
    #[test]
    fn wavetable_factory_presets_sound() {
        use glaux_core::{Project, TrackId, TrackKind};
        for preset in factory_presets().into_iter().filter(
            |p| matches!(&p.device.source, PluginSource::Builtin { name } if name == "wavetable"),
        ) {
            let mut project = Project::new("t");
            let track = Track::new(TrackId::new(), "W", TrackKind::Midi);
            project.tracks.push(track.clone());
            for c in apply_commands(&track, &preset) {
                project
                    .apply(&c)
                    .unwrap_or_else(|e| panic!("{}: {e}", preset.name));
            }
            let out = glaux_engine::export::render_track_note(
                &project,
                &track.id,
                45,
                110,
                1.0,
                48_000.0,
                &Default::default(),
            )
            .unwrap();
            let body = &out[out.len() / 8..out.len() / 2];
            let rms = (body.iter().map(|v| v * v).sum::<f32>() / body.len() as f32).sqrt();
            let peak = out.iter().fold(0.0f32, |m, v| m.max(v.abs()));
            assert!(rms > 0.01, "{}: 小さすぎる {rms}", preset.name);
            assert!(peak < 1.0, "{}: 割れる {peak}", preset.name);
        }
    }

    /// 生楽器の物理モデルの手本: 全部の楽器が揃い、弱く弾いても聞こえ、(弾ける楽器は和音で)強く弾いても割れない
    #[test]
    fn modeled_instrument_presets_cover_every_model_and_never_clip() {
        use glaux_core::{Clip, ClipId, Project, Tick, TrackId, TrackKind};
        let mut models = std::collections::BTreeSet::new();
        for preset in factory_presets().into_iter().filter(|p| {
            matches!(&p.device.source, PluginSource::Builtin { name } if name.starts_with("acoustic_"))
        }) {
            let Some(glaux_core::ParamValue::Enum(model)) = preset.device.params.get("model")
            else {
                panic!("{}", preset.name)
            };
            models.insert(model.clone());
            let root = match model.as_str() {
                "upright_bass" | "contrabass" => 33,
                "violin" | "flute" => 62,
                "trumpet" | "saxophone" => 56,
                "snare_drum" | "kick_tom" => 33,
                "cymbal" | "footstep_scrape" => 43,
                "timpani" => 40,
                "marimba_vibe" | "wood_metal_hit" | "mechanical_foley" => 55,
                _ => 48,
            };
            let peak = |pitches: &[u8], vel: u8| {
                let mut project = Project::new("t");
                let mut track = Track::new(TrackId::new(), "S", TrackKind::Midi);
                let mut clip = Clip::new_midi(ClipId::new(), "c", Tick(0), Tick(1920));
                for p in pitches {
                    clip.notes_mut().unwrap().push(
                        serde_json::from_value(serde_json::json!({
                            "id": glaux_core::NoteId::new(),
                            "pos": 0, "dur": 1920, "pitch": p, "vel": vel
                        }))
                        .unwrap(),
                    );
                }
                track.clips.push(clip);
                project.tracks.push(track.clone());
                for c in apply_commands(&track, &preset) {
                    project.apply(&c).unwrap();
                }
                let out =
                    glaux_engine::render_project(&project, 48_000.0, &Default::default()).unwrap();
                out.iter().fold(0.0f32, |m, v| m.max(v.abs()))
            };
            let soft = peak(&[root + 12], 40);
            assert!(soft > 0.004, "{}: 小さすぎる {soft}", preset.name);
            let chord: Vec<u8> = match model.as_str() {
                m if m.ends_with("_piano") || m.ends_with("_guitar") => vec![root, root + 7, root + 12, root + 16],
                // 1 本で 1 つの旋律を弾く楽器
                _ => vec![root + 5],
            };
            let loud = peak(&chord, 110);
            assert!(loud < 0.75, "{}: 大きすぎる {loud}", preset.name);
            assert!(loud > 0.2, "{}: 小さすぎる {loud}", preset.name);
            println!("{}: 弱 {soft:.3} 強 {loud:.3}", preset.name);
        }
        let all: std::collections::BTreeSet<String> = glaux_dsp::ACOUSTIC_STRING_MODELS
            .iter()
            .chain(&glaux_dsp::ACOUSTIC_BOW_MODELS)
            .chain(&glaux_dsp::ACOUSTIC_WIND_MODELS)
            .chain(&glaux_dsp::ACOUSTIC_PERC_MODELS)
            .map(|m| (*m).to_owned())
            .collect();
        assert_eq!(models, all);
    }

    /// エレキ弦の物理モデルの手本: 全 6 モデルが揃い、弱音〜和音強音で割れず鳴る
    #[test]
    fn electric_string_presets_cover_every_model_and_never_clip() {
        use glaux_core::{Clip, ClipId, Project, Tick, TrackId, TrackKind};
        let mut models = std::collections::BTreeSet::new();
        for preset in factory_presets().into_iter().filter(|p| {
            matches!(&p.device.source, PluginSource::Builtin { name } if name == "electric_string")
        }) {
            let Some(glaux_core::ParamValue::Enum(model)) = preset.device.params.get("model")
            else {
                panic!("{}", preset.name)
            };
            models.insert(model.clone());
            let bass = model.contains("bass");
            let root = if bass { 33 } else { 48 };
            let peak = |pitches: &[u8], vel: u8| {
                let mut project = Project::new("t");
                let mut track = Track::new(TrackId::new(), "E", TrackKind::Midi);
                let mut clip = Clip::new_midi(ClipId::new(), "c", Tick(0), Tick(1920));
                for p in pitches {
                    clip.notes_mut().unwrap().push(
                        serde_json::from_value(serde_json::json!({
                            "id": glaux_core::NoteId::new(),
                            "pos": 0, "dur": 1920, "pitch": p, "vel": vel
                        }))
                        .unwrap(),
                    );
                }
                track.clips.push(clip);
                project.tracks.push(track.clone());
                for c in apply_commands(&track, &preset) {
                    project.apply(&c).unwrap();
                }
                let out =
                    glaux_engine::render_project(&project, 48_000.0, &Default::default()).unwrap();
                out.iter().fold(0.0f32, |m, v| m.max(v.abs()))
            };
            let soft = peak(&[root + 12], 40);
            assert!(soft > 0.008, "{}: 小さすぎる {soft}", preset.name);
            let chord: Vec<u8> = if bass {
                vec![root + 5]
            } else {
                vec![root, root + 7, root + 12, root + 16]
            };
            let loud = peak(&chord, 110);
            assert!(loud < 0.85, "{}: 大きすぎる {loud}", preset.name);
            assert!(loud > 0.15, "{}: 小さすぎる {loud}", preset.name);
        }
        let all: std::collections::BTreeSet<String> = glaux_dsp::ELECTRIC_STRING_MODELS
            .iter()
            .map(|m| (*m).to_owned())
            .collect();
        assert_eq!(models, all);
    }

    /// 母音・2 本目のオシレータ・PWM・音程のエンベロープの手本は、狙いのつまみが焼き込まれている
    #[test]
    fn extended_synth_presets_use_the_new_controls() {
        use glaux_dsp::InstrumentParams;
        let all = factory_presets();
        let bake = |name: &str| {
            let p = all.iter().find(|p| p.name == name).expect(name);
            glaux_dsp::bake_instrument(Some(&p.device)).1
        };
        let InstrumentParams::Wavetable(talk) = bake("リディム・トークベース") else {
            panic!("wavetable");
        };
        assert_eq!(talk.tone.filter_type, glaux_dsp::tone::FilterType::Formant);
        let sub = |name: &str| match bake(name) {
            InstrumentParams::Subtractive(p) => p,
            _ => panic!("{name} は subtractive"),
        };
        let pad = sub("クラシック PWM アナログパッド");
        assert!(pad.osc2_level > 0.0 && pad.tone.mods[0].depth[8] > 0.0);
        let chip = sub("チップチューン PSG リード");
        assert!(chip.pulse_width == 0.25 && chip.tone.pitch_env_semi > 0.0);
        assert!(sub("ハードシンク・リード").osc2_sync);
        // どれも選択肢に無い値を書いていない(無い値は黙って既定になる)
        for p in &all {
            for d in std::iter::once(&p.device).chain(p.layers.iter().map(|l| &l.device)) {
                let PluginSource::Builtin { name } = &d.source else {
                    continue;
                };
                for (k, v) in &d.params {
                    let glaux_core::ParamValue::Enum(v) = v else {
                        continue;
                    };
                    let spec = glaux_dsp::instrument_params(name)
                        .and_then(|s| s.iter().find(|s| s.name == k.as_str()))
                        .unwrap_or_else(|| panic!("{}: {k}", p.name));
                    if let glaux_core::ParamRange::Enum { choices, .. } = &spec.range {
                        assert!(choices.contains(&v.as_str()), "{}: {k} = {v}", p.name);
                    }
                }
            }
        }
    }

    /// 新しいつまみの手本が、狙いのつまみを使っている(industrial キット・modern の箱・歪み前のリバーブ)。
    /// フリーズのマクロは、上げると今の響きを凍らせる
    #[test]
    fn industrial_cab_and_freeze_presets_use_the_new_controls() {
        use glaux_dsp::{AmpCab, DrumKit, EffectParams, InstrumentParams};
        let all = factory_presets();
        let get = |name: &str| all.iter().find(|p| p.name == name).expect(name);
        let baked = |track: &Track| -> Vec<EffectParams> {
            (track.effects.iter())
                .map(|e| glaux_dsp::bake_effect(e, 48_000.0, &|_| None).unwrap())
                .collect()
        };
        let track = |name: &str| {
            let mut p = glaux_core::Project::new("t");
            let id = glaux_core::TrackId::new();
            let t = Track::new(id, "M", glaux_core::TrackKind::Midi);
            p.tracks.push(t.clone());
            for c in apply_commands(&t, get(name)) {
                p.apply(&c).unwrap();
            }
            p.tracks[0].clone()
        };
        let kit = track("インダストリアルドラムキット");
        let InstrumentParams::Drum(d) = glaux_dsp::bake_instrument(kit.device.as_ref()).1 else {
            panic!("drum")
        };
        assert_eq!(d.kit, DrumKit::Industrial);
        assert!(baked(&kit)
            .iter()
            .any(|e| matches!(e, EffectParams::Reverb(r) if r.duck > 0.0)));
        let amp = |name: &str| {
            baked(&track(name))
                .into_iter()
                .enumerate()
                .find_map(|(i, e)| match e {
                    EffectParams::Amp(a) => Some((i, a.cab)),
                    _ => None,
                })
        };
        assert_eq!(amp("メタルハイゲインギター"), Some((1, AmpCab::Modern)));
        // 歪みの前にリバーブ
        assert_eq!(
            amp("シューゲイザー・歪み前リバーブギター"),
            Some((1, AmpCab::British))
        );
        let mut pad = track("フリーズシネマティックパッド");
        for (value, want) in [(0.0, false), (1.0, true)] {
            pad.macros[0].value = value;
            let fx = baked(&pad.with_macros_applied());
            assert!(
                matches!(fx[1], EffectParams::Reverb(r) if r.freeze == want),
                "{value}"
            );
        }
    }

    /// ボコーダーのキャリアの手本: source を選ぶまでは無音で、選ぶとその音の形で鳴る(割れない)。
    /// グラニュラーの手本は、粒のディレイの後ろに響きを置く
    #[test]
    fn vocoder_and_granular_presets_follow_their_descriptions() {
        use glaux_core::{Clip, ClipId, Project, Tick, TrackId, TrackKind};
        use glaux_dsp::EffectParams;
        let all = factory_presets();
        let get = |name: &str| all.iter().find(|p| p.name == name).expect(name);
        let pad = get("グラニュラー・シネマティックパッド");
        let names: Vec<String> = pad.effects.iter().map(|e| source_name(&e.source)).collect();
        assert_eq!(names, ["eq", "grain_delay", "reverb"]);

        // 声の代わりに、はじめの 1 秒だけ鳴る音をモジュレーターにする
        let mut project = Project::new("t");
        for (name, len) in [("Voice", 1920u64), ("Carrier", 7680)] {
            let mut t = Track::new(TrackId::new(), name, TrackKind::Midi);
            t.device = Some(Device::builtin("subtractive"));
            let mut clip = Clip::new_midi(ClipId::new(), "c", Tick(0), Tick(7680));
            clip.notes_mut().unwrap().push(
                serde_json::from_value(serde_json::json!({
                    "id": glaux_core::NoteId::new(), "pos": 0, "dur": len, "pitch": 45, "vel": 110
                }))
                .unwrap(),
            );
            t.clips.push(clip);
            project.tracks.push(t);
        }
        let (voice, carrier) = (project.tracks[0].id.clone(), project.tracks[1].clone());
        for c in apply_commands(&carrier, get("ボコーダー・キャリア(ロボット声用)"))
        {
            project.apply(&c).unwrap();
        }
        let fx = project.tracks[1].effects[0].clone();
        assert!(matches!(
            glaux_dsp::bake_effect(&fx, 48_000.0, &|_| None),
            Some(EffectParams::Vocoder(_))
        ));
        // キャリアだけを聴く(ソロでもモジュレーターは届く)
        project.tracks[1].solo = true;
        let level = |p: &Project| {
            let out = glaux_engine::render_project(p, 48_000.0, &Default::default()).unwrap();
            // 終わりの無音は書き出しで切られるので、無い所は 0 とみなす
            let rms = |a: usize, b: usize| {
                let sum: f32 = (a * 2..b * 2)
                    .map(|i| out.get(i).map_or(0.0, |x| x * x))
                    .sum();
                (sum / (2 * (b - a)) as f32).sqrt()
            };
            let peak = out.iter().fold(0.0_f32, |m, x| m.max(x.abs()));
            (rms(12_000, 40_000), rms(110_000, 180_000), peak)
        };
        let (quiet, _, _) = level(&project);
        assert!(quiet < 1e-5, "{quiet}");
        project
            .apply(&Command::SetParam {
                track: carrier.id.clone(),
                path: glaux_core::ParamPath::effect(fx.id.clone(), "source"),
                value: glaux_core::ParamValue::Enum(voice.to_string()),
            })
            .unwrap();
        let (talking, after, peak) = level(&project);
        assert!(talking > 0.02, "{talking}");
        assert!(after < talking * 0.01, "{after} / {talking}");
        assert!(peak < 0.9, "{peak}");
    }

    /// 割れない歪み・金属の手本: 保存した形から読み戻しても同じで、鳴り、0 dBFS を超えず、狙いの音になっている
    #[test]
    fn clean_distortion_and_metal_presets_are_loud_but_never_clip() {
        use glaux_core::{
            Clip, ClipContent, ClipId, Note, NoteId, Project, Tick, TrackId, TrackKind,
        };
        use glaux_engine::distortion::{fx_impact, fx_probe, verdict, Status};
        let tmp = tempfile::tempdir().unwrap();
        ensure_factory(tmp.path());
        for (name, pitch, dur) in [
            ("クリーン低域ワブルベース", 33, 1920u64),
            ("インダストリアル金属打撃", 36, 240),
            ("金属スクレープ", 40, 1920),
            ("重機のクランク", 36, 240),
            ("リディム・トークベース", 33, 1920),
            ("クラシック PWM アナログパッド", 57, 1920),
            ("チップチューン PSG リード", 72, 240),
            ("ハードシンク・リード", 57, 960),
            ("インダストリアルドラムキット", 36, 240),
            ("メタルハイゲインギター", 40, 480),
            ("フリーズシネマティックパッド", 57, 1920),
            ("シューゲイザー・歪み前リバーブギター", 52, 1920),
            ("グラニュラー・シネマティックパッド", 57, 1920),
            ("グラニュラーグリッチ・プラック", 60, 240),
        ] {
            let preset = load(tmp.path(), name).unwrap();
            let mut project = Project::new("t");
            let mut track = Track::new(TrackId::new(), "M", TrackKind::Midi);
            let mut clip = Clip::new_midi(ClipId::new(), "c", Tick(0), Tick(3840));
            if let ClipContent::Midi { notes, .. } = &mut clip.content {
                notes.extend((0..2u64).map(|i| Note {
                    id: NoteId::new(),
                    pos: Tick(i * 1920),
                    dur: Tick(dur),
                    pitch,
                    vel: 120,
                    articulation: Default::default(),
                    pitch_curve: vec![],
                    glide_ms: None,
                    vibrato: None,
                    volume_curve: vec![],
                    brightness_curve: vec![],
                    condition: None,
                    locked: false,
                }));
            }
            track.clips.push(clip);
            project.tracks.push(track.clone());
            for c in apply_commands(&track, &preset) {
                project.apply(&c).unwrap_or_else(|e| panic!("{name}: {e}"));
            }
            let track = project.tracks[0].clone();
            let impact = fx_impact(&project, &track.id, None, &Default::default()).unwrap();
            let probe = fx_probe(&track);
            let v = verdict(Some(&impact), &probe);
            println!(
                "{name}: ピーク {:.1} dBFS / {:.1} LUFS / 倍音 {:.0} % / 折り返し {:.2} % / サブの歪み {:?} % / {:?} {:?}",
                impact.peak_db, impact.with_fx.loudness_lufs, v.thd_pct, v.aliasing_pct,
                probe.sub_thd_pct, v.status, v.problems
            );
            // 粒を重ねるディレイは音程をずらした成分を足すので、倍音の割合は判定に使わない
            // 歪みを挿していない音色は「歪みなし」、ほかは「音楽的な歪み」。ギターアンプは音の全部を
            // 深く歪ませるもの(サブの試験音も割れる)なので、判定は見ずに音量と音割れだけを確かめる
            let has = |fx: &str| {
                (track.effects.iter())
                    .any(|e| matches!(&e.source, PluginSource::Builtin { name } if name == fx))
            };
            if !has("amp") && !has("grain_delay") {
                let want = if has("distortion") {
                    Status::Musical
                } else {
                    Status::Clean
                };
                assert_eq!(v.status, want, "{name}: {v:?}");
            }
            assert_eq!(impact.clip.clipped_samples, 0, "{name}");
            assert!(impact.peak_db < -0.9, "{name}: {}", impact.peak_db);
            assert!(impact.peak_db > -15.0, "{name}: 小さい {}", impact.peak_db);
        }
    }

    #[test]
    fn factory_presets_use_known_effects_and_params() {
        for p in factory_presets() {
            for fx in &p.effects {
                let PluginSource::Builtin { name } = &fx.source else {
                    continue;
                };
                let specs = glaux_dsp::effect_params_spec(name)
                    .unwrap_or_else(|| panic!("{}: 知らないエフェクト {name}", p.name));
                for (key, v) in &fx.params {
                    let spec = (specs.iter().find(|s| s.name == key.as_str()))
                        .unwrap_or_else(|| panic!("{}: {name} に {key} は無い", p.name));
                    // 選択肢に無い値は黙って既定になるので、ここで見つける
                    match (&spec.range, v) {
                        (
                            glaux_core::ParamRange::Enum { choices, .. },
                            glaux_core::ParamValue::Enum(v),
                        ) => assert!(choices.contains(&v.as_str()), "{}: {key} = {v}", p.name),
                        (glaux_core::ParamRange::Enum { .. }, v) => {
                            panic!("{}: {key} は選択肢({v:?})", p.name)
                        }
                        _ => {}
                    }
                }
            }
            // 本体と層の音源のつまみ
            for d in std::iter::once(&p.device).chain(p.layers.iter().map(|l| &l.device)) {
                if let PluginSource::Builtin { name } = &d.source {
                    let specs = glaux_dsp::instrument_params(name).expect("音源");
                    for key in d.params.keys() {
                        assert!(
                            specs.iter().any(|s| s.name == key.as_str()),
                            "{}: {name} に {key} は無い",
                            p.name
                        );
                    }
                }
            }
            glaux_core::check_layers(&p.layers).unwrap_or_else(|e| panic!("{}: {e}", p.name));
            if !p.macros.is_empty() {
                glaux_core::check_macros(&p.macros).unwrap_or_else(|e| panic!("{}: {e}", p.name));
            }
            // マクロの先は本体の音源のつまみ
            for m in &p.macros {
                for t in &m.targets {
                    if let glaux_core::ParamPath::Device { name: key } = &t.target {
                        let PluginSource::Builtin { name } = &p.device.source else {
                            panic!("{}", p.name)
                        };
                        let specs = glaux_dsp::instrument_params(name).unwrap();
                        assert!(
                            specs.iter().any(|s| s.name == key.as_str()),
                            "{}: マクロの先 {key} は {name} に無い",
                            p.name
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn layers_and_macros_travel_with_presets() {
        let tmp = tempfile::tempdir().unwrap();
        let mut t = track_with_patch();
        let fx_id = t.effects[0].id.clone();
        t.layers = vec![glaux_core::Layer::new(Device::builtin("fm"))];
        t.macros = vec![glaux_core::Macro {
            name: "歪み".into(),
            value: 0.3,
            targets: vec![
                glaux_core::MacroTarget {
                    target: glaux_core::ParamPath::effect(fx_id.clone(), "drive"),
                    min: 0.0,
                    max: 1.0,
                    curve: 0.0,
                },
                glaux_core::MacroTarget {
                    target: glaux_core::ParamPath::device("cutoff"),
                    min: 500.0,
                    max: 5000.0,
                    curve: 0.0,
                },
            ],
        }];
        let saved = save(tmp.path(), &t, "層つき", None, false).unwrap();
        // エフェクトの先は並びの番号に
        assert_eq!(
            saved.macros[0].targets[0].target.to_string(),
            "fx/fx_slot0/drive"
        );
        let loaded = load(tmp.path(), "層つき").unwrap();
        let other = Track::new(
            glaux_core::TrackId::new(),
            "Other",
            glaux_core::TrackKind::Midi,
        );
        let cmds = apply_commands(&other, &loaded);
        let new_fx = cmds
            .iter()
            .find_map(|c| match c {
                Command::AddEffect { effect, .. } => Some(effect.id.clone()),
                _ => None,
            })
            .unwrap();
        let macros = cmds
            .iter()
            .find_map(|c| match c {
                Command::SetTrackProp {
                    prop: glaux_core::TrackProp::Macros(m),
                    ..
                } => Some(m.clone()),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            macros[0].targets[0].target,
            glaux_core::ParamPath::effect(new_fx, "drive"),
            "新しいエフェクトの ID に戻る"
        );
        assert!(cmds.iter().any(|c| matches!(
            c,
            Command::SetTrackProp {
                prop: glaux_core::TrackProp::Layers(l),
                ..
            } if l.len() == 1
        )));
        // 層もマクロも無いプリセットを、層のあるトラックに当てると外れる
        let plain = save(tmp.path(), &track_with_patch(), "素", None, false).unwrap();
        let cmds = apply_commands(&t, &plain);
        assert!(cmds.iter().any(|c| matches!(
            c,
            Command::SetTrackProp {
                prop: glaux_core::TrackProp::Layers(l),
                ..
            } if l.is_empty()
        )));
    }
}
