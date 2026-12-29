//! プラグイン独自の形式のプリセット(`.vital`・`.fxp`・`.phaseplant`)の探索と読み込み。
//!
//! CLAP の preset-discovery も `.vstpreset` も使わないプラグイン(Vital・Serum・Sylenth1・Phase Plant など)のためのもの。
//! 作者の決めた標準のフォルダと、ユーザーが足したフォルダから探す。
//!
//! - `.vital`: JSON 1 つ。Vital の状態と同じ形なので、そのまま状態として読ませる
//! - `.fxp`: VST2 のプリセット(数はビッグエンディアン)。`CcnK`・大きさ・種類(`FPCh` = 中身はプラグイン任せの
//!   バイト列 / `FxCk` = つまみの値の並び)・版・プラグインの ID(4 文字)・版・つまみの数・名前 28 バイト・中身
//! - `.phaseplant`: 中身は非公開。そのまま状態として読ませてみる
//!
//! ファイルは他人が作ったものなので、大きさ・個数は信用せず、範囲を確かめてから読む。読ませた後は、
//! プラグインの状態が実際に変わったかを確かめる(読めなくても成功を返すプラグインがあるため)。

use crate::presets::{crawl, PresetEntry, PresetLocation};
use crate::{ClapError, ClapPlugin, PluginInfo};
use serde::Deserialize;
use std::collections::HashSet;
use std::io::Read;
use std::path::{Path, PathBuf};

/// 読むファイルの大きさの上限
const MAX_BYTES: u64 = 64 * 1024 * 1024;
/// `.fxp` の頭(中身の前まで)の長さ。`FPCh` はこの後に大きさの欄が付く
const FXP_HEADER: usize = 56;

fn bad(what: impl Into<String>) -> ClapError {
    ClapError::State(what.into())
}

/// ファイルの種類
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Format {
    Vital,
    Fxp,
    PhasePlant,
}

impl Format {
    const ALL: [Format; 3] = [Format::Vital, Format::Fxp, Format::PhasePlant];

    fn ext(self) -> &'static str {
        match self {
            Format::Vital => "vital",
            Format::Fxp => "fxp",
            Format::PhasePlant => "phaseplant",
        }
    }

    /// 拡張子から。知らないもの(`.vstpreset` など)は None
    pub fn of(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_string_lossy().to_lowercase();
        Self::ALL.into_iter().find(|f| f.ext() == ext)
    }
}

// ---- 知っているプラグイン ----

struct Family {
    /// 名前(英数字だけの小文字)
    names: &'static [&'static str],
    format: Format,
    /// `.fxp` に書かれるプラグインの ID
    fx_ids: &'static [[u8; 4]],
    /// 標準の置き場所
    roots: fn(&Places) -> Vec<Root>,
}

/// 置き場所(フォルダ, 工場出荷のものか)
type Root = (PathBuf, bool);

/// OS の決まったフォルダ
#[derive(Default)]
struct Places {
    documents: Vec<PathBuf>,
    /// アプリごとのデータ(ユーザー)
    user: Vec<PathBuf>,
    /// アプリごとのデータ(全員)
    shared: Vec<PathBuf>,
}

const FAMILIES: [Family; 5] = [
    Family {
        names: &["vital", "vitalium"],
        format: Format::Vital,
        fx_ids: &[],
        roots: |p| {
            let mut out: Vec<Root> = user(&p.documents, "Vital");
            out.extend(user(&p.user, "vital"));
            // 置き場所を変えてあると、設定のファイルに書いてある
            for dir in &p.user {
                let conf = dir.join("vital").join("Vital.config");
                if let Some(d) = data_directory(&conf) {
                    out.push((d, false));
                }
            }
            out
        },
    },
    Family {
        names: &["serum"],
        format: Format::Fxp,
        fx_ids: &[*b"XfsX"],
        roots: |p| {
            let mut out = user(&p.documents, "Xfer/Serum Presets/Presets");
            out.extend(user(&p.shared, "Xfer Records/Serum Presets/Presets"));
            out
        },
    },
    Family {
        names: &["surgext", "surge"],
        format: Format::Fxp,
        fx_ids: &[*b"cjs3"],
        roots: |p| {
            let mut out = user(&p.documents, "Surge XT/Patches");
            for sub in ["patches_factory", "patches_3rdparty"] {
                for dir in &p.shared {
                    out.push((dir.join("Surge XT").join(sub), true));
                }
            }
            out
        },
    },
    Family {
        names: &["sylenth1"],
        format: Format::Fxp,
        fx_ids: &[*b"syl1"],
        roots: |p| {
            let mut out = user(&p.documents, "Sylenth1");
            out.extend(user(&p.user, "LennarDigital/Sylenth1"));
            out
        },
    },
    Family {
        names: &["phaseplant"],
        format: Format::PhasePlant,
        fx_ids: &[],
        roots: |p| {
            let mut out = user(&p.documents, "Kilohearts");
            out.extend(user(&p.user, "Kilohearts"));
            out.extend(p.shared.iter().map(|d| (d.join("Kilohearts"), true)));
            out
        },
    },
];

/// Spire は ID が分からないので、標準の置き場所のものだけを使う
const SPIRE_DIRS: [&str; 2] = ["RevealSound", "Reveal Sound"];

fn user(dirs: &[PathBuf], sub: &str) -> Vec<Root> {
    dirs.iter()
        .map(|d| (sub.split('/').fold(d.clone(), |p, s| p.join(s)), false))
        .collect()
}

/// Vital の設定のファイルに書かれた置き場所
fn data_directory(conf: &Path) -> Option<PathBuf> {
    #[derive(Deserialize)]
    struct Config {
        data_directory: String,
    }
    let bytes = crate::vstpreset::read_limited(conf, 1024 * 1024).ok()?;
    let c: Config = serde_json::from_slice(&bytes).ok()?;
    (!c.data_directory.is_empty()).then(|| PathBuf::from(c.data_directory))
}

impl Places {
    fn here() -> Self {
        let var = |k: &str| {
            std::env::var_os(k)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        };
        let mut p = Places::default();
        if cfg!(windows) {
            // ドキュメントのフォルダは OneDrive に移してあることがある
            p.documents = ["USERPROFILE", "OneDrive"]
                .into_iter()
                .filter_map(var)
                .map(|d| d.join("Documents"))
                .collect();
            p.user = ["APPDATA", "LOCALAPPDATA"]
                .into_iter()
                .filter_map(var)
                .collect();
            p.shared = var("PROGRAMDATA").into_iter().collect();
        } else if let Some(home) = var("HOME") {
            p.documents.push(home.join("Documents"));
            if cfg!(target_os = "macos") {
                p.documents.push(home.join("Music"));
                p.user.push(home.join("Library/Application Support"));
                p.shared.push("/Library/Application Support".into());
                p.shared.push("/Library/Audio/Presets".into());
            } else {
                p.user.push(home.join(".local/share"));
                p.shared.push("/usr/share".into());
                p.shared.push("/usr/local/share".into());
            }
        }
        p
    }
}

/// 名前を比べるため、英数字だけの小文字にする
fn plain(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn family_of_name(name: &str) -> Option<&'static Family> {
    let name = plain(name);
    FAMILIES.iter().find(|f| f.names.contains(&name.as_str()))
}

fn family_of_fx_id(id: &[u8; 4]) -> Option<&'static Family> {
    FAMILIES.iter().find(|f| f.fx_ids.contains(id))
}

/// VST2 から移ったプラグインの VST3 の ID は `VST` + VST2 の ID + 名前の頭、という決まり。そこから VST2 の ID を出す
fn vst2_id(plugin_id: &str) -> Option<[u8; 4]> {
    let text = crate::vst3host::class_id_of(plugin_id)?;
    let rest = text.strip_prefix("565354")?;
    let mut id = [0u8; 4];
    for (i, b) in id.iter_mut().enumerate() {
        *b = u8::from_str_radix(&rest[i * 2..i * 2 + 2], 16).ok()?;
    }
    id.iter().all(u8::is_ascii_graphic).then_some(id)
}

/// `.fxp` がこのプラグインのものか。ID で決まらなければ None(名前の分からないプラグインは、自分の ID だけで見る)
fn owns_fxp(plugin_id: &str, plugin_name: &str, fx_id: &[u8; 4]) -> Option<bool> {
    let family = family_of_name(plugin_name);
    if family.is_some_and(|f| f.fx_ids.contains(fx_id)) || vst2_id(plugin_id) == Some(*fx_id) {
        return Some(true);
    }
    // ほかのプラグインのものと分かっているか、自分の ID が分かっていて違う
    let others = !plugin_name.is_empty() && family_of_fx_id(fx_id).is_some();
    let known = others || vst2_id(plugin_id).is_some();
    known.then_some(false)
}

// ---- .fxp ----

/// `.fxp` の中身
#[derive(Debug, PartialEq)]
pub(crate) enum FxpBody<'a> {
    /// プラグイン任せのバイト列(`FPCh`)
    Chunk(&'a [u8]),
    /// つまみの値(0〜1)の並び(`FxCk`)
    Params(Vec<f32>),
}

#[derive(Debug, PartialEq)]
pub(crate) struct Fxp<'a> {
    /// プラグインの ID(4 文字)
    pub fx_id: [u8; 4],
    pub name: String,
    pub body: FxpBody<'a>,
}

fn array<const N: usize>(b: &[u8], at: usize) -> Option<[u8; N]> {
    b.get(at..at.checked_add(N)?)?.try_into().ok()
}

fn be32(b: &[u8], at: usize) -> Option<usize> {
    array(b, at)
        .map(i32::from_be_bytes)
        .and_then(|n| usize::try_from(n).ok())
}

/// 頭から(中身が `FPCh` か, プラグインの ID, 名前)
fn fxp_header(b: &[u8]) -> Result<(bool, [u8; 4], String), ClapError> {
    let short = || bad(".fxp を読めません: 短すぎます");
    if array(b, 0) != Some(*b"CcnK") {
        return Err(bad(
            ".fxp を読めません: VST2 のプリセットではありません(頭が CcnK でない)",
        ));
    }
    let opaque = match &array::<4>(b, 8).ok_or_else(short)? {
        b"FPCh" => true,
        b"FxCk" => false,
        b"FBCh" | b"FxBk" => return Err(bad("バンク(.fxb の形)には対応していません")),
        _ => return Err(bad(".fxp を読めません: 知らない種類です")),
    };
    let id = array(b, 16).ok_or_else(short)?;
    let name = b.get(28..FXP_HEADER).ok_or_else(short)?;
    let name = &name[..name.iter().position(|c| *c == 0).unwrap_or(name.len())];
    Ok((opaque, id, String::from_utf8_lossy(name).trim().to_owned()))
}

/// `.fxp` を読み解く。大きさ・個数がファイルに合わないものはエラー
pub(crate) fn parse_fxp(b: &[u8]) -> Result<Fxp<'_>, ClapError> {
    let (opaque, fx_id, name) = fxp_header(b)?;
    // 全体の大きさの欄(4 バイト目)は 0 のものがある(Surge XT)ので当てにしない
    let body = if opaque {
        let chunk = be32(b, FXP_HEADER)
            .and_then(|n| b.get(60..60usize.checked_add(n)?))
            .filter(|c| !c.is_empty())
            .ok_or_else(|| bad(".fxp を読めません: 中身の大きさがファイルに合いません"))?;
        FxpBody::Chunk(chunk)
    } else {
        let raw = be32(b, 24)
            .and_then(|n| n.checked_mul(4))
            .and_then(|n| b.get(FXP_HEADER..FXP_HEADER.checked_add(n)?))
            .ok_or_else(|| bad(".fxp を読めません: つまみの数がファイルに合いません"))?;
        let values = raw
            .as_chunks::<4>()
            .0
            .iter()
            .map(|v| f32::from_be_bytes(*v));
        FxpBody::Params(values.collect())
    };
    Ok(Fxp { fx_id, name, body })
}

/// 試験用: 決まりどおりの `.fxp` を組み立てる
#[cfg(test)]
pub(crate) fn build_fxp(fx_id: &[u8; 4], name: &str, chunk: &[u8]) -> Vec<u8> {
    let mut b = b"CcnK".to_vec();
    b.extend_from_slice(&(chunk.len() as u32 + 52).to_be_bytes());
    b.extend_from_slice(b"FPCh");
    b.extend_from_slice(&1u32.to_be_bytes());
    b.extend_from_slice(fx_id);
    b.extend_from_slice(&1u32.to_be_bytes());
    b.extend_from_slice(&1u32.to_be_bytes());
    let mut n = [0u8; 28];
    n[..name.len()].copy_from_slice(name.as_bytes());
    b.extend_from_slice(&n);
    b.extend_from_slice(&(chunk.len() as u32).to_be_bytes());
    b.extend_from_slice(chunk);
    b
}

// ---- 一覧 ----

/// ファイルから読んだ説明
#[derive(Default)]
struct Meta {
    name: Option<String>,
    author: Option<String>,
    comment: String,
    /// 種類(`Bass` など)
    style: Option<String>,
}

fn text(s: String) -> Option<String> {
    let s = s.trim();
    (!s.is_empty()).then(|| s.to_owned())
}

/// `.vital` の説明(大きな波形は読み飛ばす)。Vital のプリセットでなければ None
fn vital_meta(path: &Path) -> Option<Meta> {
    #[derive(Deserialize)]
    struct Preset {
        #[serde(default)]
        preset_name: String,
        #[serde(default)]
        preset_style: String,
        #[serde(default)]
        author: String,
        #[serde(default)]
        comments: String,
        /// あることだけを確かめる
        #[serde(rename = "settings")]
        _settings: serde::de::IgnoredAny,
    }
    let bytes = crate::vstpreset::read_limited(path, MAX_BYTES).ok()?;
    let p: Preset = serde_json::from_slice(&bytes).ok()?;
    Some(Meta {
        name: text(p.preset_name),
        author: text(p.author),
        comment: p.comments.trim().to_owned(),
        style: text(p.preset_style),
    })
}

/// `.fxp` の頭だけを読む。読み込めない種類・形の違うものは None
fn fxp_meta(path: &Path) -> Option<([u8; 4], Meta)> {
    let mut head = Vec::new();
    let f = std::fs::File::open(path).ok()?;
    f.take(4096).read_to_end(&mut head).ok()?;
    let (opaque, id, _) = fxp_header(&head).ok()?;
    if !opaque {
        return None;
    }
    // 名前は 27 文字で切れているので使わない(ファイル名の方が正しい)。Surge の作者は XML の頭にある
    let meta = head
        .get(60..)
        .filter(|c| c.starts_with(b"sub3"))
        .map(|c| String::from_utf8_lossy(c).into_owned())
        .and_then(|t| {
            let from = t.find("<meta ")?;
            let tag = &t[from..=from + t[from..].find('>')?];
            // 開始タグだけなので、閉じた形にして読む
            let tag = format!("{}/>", tag.trim_end_matches(['>', '/']));
            let d = roxmltree::Document::parse(&tag).ok()?;
            let get = |k: &str| d.root_element().attribute(k).unwrap_or("").to_owned();
            Some(Meta {
                name: None,
                author: text(get("author")),
                comment: get("comment"),
                style: None,
            })
        })
        .unwrap_or_default();
    Some((id, meta))
}

/// どこを探すか
struct Search {
    root: PathBuf,
    factory: bool,
    /// ユーザーが足したフォルダか
    added: bool,
}

/// このプラグインの、独自の形式のプリセット。`extra` はユーザーが足したフォルダ(`.vstpreset` も拾う)。
/// `known` は、ほかの方法で見つけてあるもの(同じファイルは除く)
pub fn list_ext_presets(
    info: &PluginInfo,
    extra: &[PathBuf],
    known: &[PresetEntry],
) -> Vec<PresetEntry> {
    list_in(info, &Places::here(), extra, known)
}

fn list_in(
    info: &PluginInfo,
    places: &Places,
    extra: &[PathBuf],
    known: &[PresetEntry],
) -> Vec<PresetEntry> {
    let real = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_owned());
    let mut seen: HashSet<PathBuf> = known
        .iter()
        .filter_map(|p| match &p.location {
            PresetLocation::File(f) => Some(real(f)),
            PresetLocation::Plugin => None,
        })
        .collect();
    let name = plain(&info.name);
    let family = family_of_name(&info.name);
    // 知らないプラグインでも、VST2 からのものなら .fxp がある
    let format = family.map_or(Format::Fxp, |f| f.format);
    let mut searches: Vec<Search> = family
        .map(|f| (f.roots)(places))
        .unwrap_or_default()
        .into_iter()
        .map(|(root, factory)| Search {
            root,
            factory,
            added: false,
        })
        .collect();
    if name.starts_with("spire") {
        let dirs = places.documents.iter().chain(&places.shared);
        searches.extend(dirs.flat_map(|d| {
            SPIRE_DIRS.map(|s| Search {
                root: d.join(s),
                factory: false,
                added: false,
            })
        }));
    }
    searches.extend(extra.iter().map(|root| Search {
        root: root.clone(),
        factory: false,
        added: true,
    }));
    let class_id = crate::vst3host::class_id_of(&info.id);
    let mut out = Vec::new();
    for s in searches {
        let mut exts = vec![format.ext().to_owned()];
        if s.added && class_id.is_some() {
            exts.push("vstpreset".to_owned());
        }
        let mut files = Vec::new();
        crawl(&s.root, &exts, 0, &mut files);
        for file in files {
            if seen.contains(&real(&file)) {
                continue;
            }
            let dirs: Vec<String> = file
                .parent()
                .and_then(|p| p.strip_prefix(&s.root).ok())
                .map(|p| p.iter().map(|c| c.to_string_lossy().into_owned()).collect())
                .unwrap_or_default();
            // 足したフォルダの中では、フォルダの名前でもプラグインを見分ける
            let named_dir = || {
                let top = s.root.file_name().map(|n| n.to_string_lossy().into_owned());
                name.len() >= 4 && dirs.iter().chain(&top).any(|d| plain(d).contains(&name))
            };
            let meta = match Format::of(&file) {
                Some(Format::Vital) => vital_meta(&file),
                Some(Format::PhasePlant) => Some(Meta::default()),
                Some(Format::Fxp) => fxp_meta(&file).and_then(|(id, meta)| {
                    owns_fxp(&info.id, &info.name, &id)
                        .unwrap_or_else(|| !s.added || named_dir())
                        .then_some(meta)
                }),
                None => class_id
                    .as_ref()
                    .is_some_and(|c| crate::vstpreset::is_for(&file, c))
                    .then(Meta::default),
            };
            let Some(meta) = meta else { continue };
            seen.insert(real(&file));
            let stem = file.file_stem().map(|s| s.to_string_lossy().into_owned());
            // 「Presets」という入れ物の名前は、分類としては意味が無い
            let folders: Vec<&str> = dirs
                .iter()
                .map(String::as_str)
                .filter(|d| !d.eq_ignore_ascii_case("presets"))
                .collect();
            let category = if folders.is_empty() {
                meta.style.clone().unwrap_or_default()
            } else {
                folders.join("/")
            };
            out.push(PresetEntry {
                name: meta.name.or(stem).unwrap_or_default(),
                location: PresetLocation::File(file),
                load_key: None,
                category,
                collection: if s.added {
                    s.root
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default()
                } else {
                    format!("{} Presets", info.name)
                },
                factory: s.factory,
                creators: meta.author.into_iter().collect(),
                description: meta.comment,
                features: meta.style.into_iter().collect(),
            });
        }
    }
    out
}

/// Vital のファイルを探すフォルダ(標準の場所 + `extra`)。無いフォルダは除く
pub(crate) fn vital_dirs(extra: &[PathBuf]) -> Vec<PathBuf> {
    (FAMILIES[0].roots)(&Places::here())
        .into_iter()
        .map(|(p, _)| p)
        .chain(extra.iter().cloned())
        .filter(|p| p.is_dir())
        .collect()
}

// ---- 読み込み ----

/// 別のプラグインのものと分かる `.fxp` を断る
pub(crate) fn refuse_foreign(
    plugin: &ClapPlugin,
    path: &Path,
    format: Format,
) -> Result<(), ClapError> {
    if format != Format::Fxp {
        return Ok(());
    }
    let mut head = Vec::new();
    std::fs::File::open(path)
        .and_then(|f| f.take(FXP_HEADER as u64).read_to_end(&mut head))
        .map_err(|e| bad(format!("{}: {e}", path.display())))?;
    let (_, id, _) = fxp_header(&head)?;
    if owns_fxp(&plugin.id, plugin.name(), &id) == Some(false) {
        return Err(bad(format!(
            "別のプラグインのプリセットです(.fxp のプラグイン ID「{}」)",
            id.escape_ascii()
        )));
    }
    Ok(())
}

/// 独自の形式のファイルを、状態として読ませる
pub(crate) fn load(plugin: &mut ClapPlugin, path: &Path, format: Format) -> Result<(), ClapError> {
    let bytes = crate::vstpreset::read_limited(path, MAX_BYTES)?;
    let mut names = Vec::new();
    let candidates: Vec<Vec<u8>> = match format {
        Format::Vital => {
            let v: serde_json::Value = serde_json::from_slice(&bytes)
                .map_err(|e| bad(format!(".vital を読めません: {e}")))?;
            if !v.get("settings").is_some_and(|s| s.is_object()) {
                return Err(bad(".vital を読めません: settings がありません"));
            }
            names.extend(
                v.get("preset_name")
                    .and_then(|n| n.as_str())
                    .filter(|n| !n.is_empty())
                    .map(str::to_owned),
            );
            // Vital は、文字の終わりに NUL を付けた形で保存する
            let mut b = bytes.trim_ascii().to_vec();
            b.push(0);
            vec![b]
        }
        Format::Fxp => {
            let FxpBody::Chunk(chunk) = parse_fxp(&bytes)?.body else {
                return Err(bad(
                    "つまみの値だけの .fxp(FxCk)は、今のプラグインのつまみとの対応が分からないので読み込めません",
                ));
            };
            let mut all = vec![chunk.to_vec()];
            if plugin.is_vst3() {
                // VST2 の状態を引き継ぐ決まりの形(VstW)でしか受け取らないプラグインがある
                let mut b = b"VstW".to_vec();
                for n in [8u32, 1, 0] {
                    b.extend_from_slice(&n.to_be_bytes());
                }
                b.extend_from_slice(&bytes);
                all.push(b);
            }
            all
        }
        Format::PhasePlant => vec![bytes],
    };
    if candidates.iter().all(|c| c.is_empty()) {
        return Err(bad("プリセットのファイルが空です"));
    }
    let before = plugin.save_state()?;
    let mut why = None;
    for c in &candidates {
        if let Err(e) = plugin.load_state(c) {
            why = Some(e);
            continue;
        }
        plugin.poll();
        let taken = |s: &[u8]| s != before || holds(s, c, &names);
        if taken(&plugin.save_state()?)
            || (crate::state_edit::settle(plugin) && taken(&plugin.save_state()?))
        {
            return Ok(());
        }
    }
    // 読めなかった試みで崩れていないよう、元に戻しておく
    let _ = plugin.load_state(&before);
    Err(why.unwrap_or_else(|| {
        bad(format!(
            "プラグインの音色が変わりませんでした。{} の形をこのプラグインが受け付けないか、今と同じ音色です",
            path.display()
        ))
    }))
}

/// 前と変わっていない状態が、読ませたものと同じ音色だからか(中身がそのまま入っているか、同じ名前か)
fn holds(state: &[u8], sent: &[u8], names: &[String]) -> bool {
    let body = sent.strip_suffix(&[0]).unwrap_or(sent);
    // 短いものは、たまたま含まれることがある
    if body.len() >= 16 && state.windows(body.len()).any(|w| w == body) {
        return true;
    }
    let v = crate::inspect_state(state, None);
    v["format"] == "vital" && names.iter().any(|n| v["preset"] == n.as_str())
}

#[cfg(test)]
#[path = "ext_presets_tests.rs"]
mod tests;
