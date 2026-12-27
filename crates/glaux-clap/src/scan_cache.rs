//! プラグインの走査結果をディスクに覚えておく(2 回目からは、変わっていないファイルを読み込まない)。
//!
//! プラグインの一覧を作るには中の記述子を読む = DLL を読み込んでプラグインのコードを動かす必要があり、
//! 以前は起動のたびに、使わないものまで全部がプロセスに載ったままになっていた。
//!
//! **読み込んだ DLL を外す(`FreeLibrary`)ことはしない。** プラグインは読み込んだだけで、裏のスレッド・
//! ウィンドウクラス・スレッドごとの後始末(TLS / FLS)・タイマーを登録することがあり、外した後に
//! それらが呼ばれるとプロセスごと落ちる。外してよいかを外から確かめる方法が無いので、
//! 「外す」のではなく「覚えてあるなら最初から読み込まない」で減らす。
//! 新しく入れた(または更新した)プラグインだけが、見つけたその回に限って載ったままになる。
//!
//! 覚えてよいのは、記述子を**そのファイルから**読んだときだけ([`Probed::file`])。読み込み済みの DLL は
//! プロセスの中で使い回すので、ファイルが後から置き換わっていると、読めるのは古い中身になる。

use crate::{ClapError, PluginInfo};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// 覚えの形の版。[`PluginInfo`] の項目や、特徴タグの作り方を変えたら上げる(古い覚えは捨てて読み直す)
const FORMAT: u32 = 1;

/// 読み込める実体は OS と CPU の種類で違うので、別の種類のプロセスの覚えは使わない
fn target() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

/// ファイルの見分け(実体の場所・大きさ・更新時刻)。どれかが変われば読み直す
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct FileKey {
    /// 実体のファイル(バンドルなら中の DLL)
    binary: String,
    size: u64,
    /// 更新時刻(1970 年からのナノ秒)
    modified: i64,
}

impl FileKey {
    /// `path`(`.clap` か `.vst3`)の今の見分け。実体が無い・読めないなら None(覚えない)
    pub(crate) fn of(path: &Path) -> Option<FileKey> {
        let binary = binary_of(path);
        let meta = std::fs::metadata(&binary).ok().filter(|m| m.is_file())?;
        let modified = match meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH) {
            Ok(d) => i64::try_from(d.as_nanos()).ok()?,
            Err(before) => -i64::try_from(before.duration().as_nanos()).ok()?,
        };
        Some(FileKey {
            // 区切りの書き方(`/` と `\\`)の違いを、別のファイルとみなさない
            binary: binary
                .components()
                .collect::<PathBuf>()
                .to_str()?
                .to_owned(),
            size: meta.len(),
            modified,
        })
    }
}

/// 実際に読み込まれるファイル(バンドルのフォルダなら中の実体)
fn binary_of(path: &Path) -> PathBuf {
    if path
        .extension()
        .is_some_and(|x| x.eq_ignore_ascii_case("vst3"))
    {
        return crate::vst3host::bundle_binary(path);
    }
    match path.file_stem() {
        // macOS の CLAP はバンドルのフォルダ
        Some(stem) if path.is_dir() => path.join("Contents").join("MacOS").join(stem),
        _ => path.to_owned(),
    }
}

/// プラグインのファイル 1 つを読み込んで調べた結果
pub(crate) struct Probed {
    pub plugins: Vec<PluginInfo>,
    /// この記述子を読んだファイルの見分け(分からなければ None = 覚えない)
    pub file: Option<FileKey>,
}

/// 覚えの中のプラグイン 1 つ([`PluginInfo`] から場所を除いたもの)
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Known {
    id: String,
    name: String,
    vendor: String,
    version: String,
    features: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Entry {
    file: FileKey,
    plugins: Vec<Known>,
}

#[derive(Serialize, Deserialize)]
struct CacheFile {
    format: u32,
    target: String,
    /// `.clap` / `.vst3` の場所 → 調べた結果
    files: BTreeMap<String, Entry>,
}

/// 走査の覚え(読み込む → [`Self::describe`] を並べる → [`Self::save`])
pub(crate) struct ScanCache {
    /// 置き場所。None ならディスクには残さない
    path: Option<PathBuf>,
    files: BTreeMap<String, Entry>,
    changed: bool,
}

impl ScanCache {
    /// 覚えを読む。無い・壊れている・版や CPU の種類が違うなら空から始める(全部読み直すだけで、失敗にはしない)
    pub(crate) fn load(path: Option<&Path>) -> ScanCache {
        let files = path
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|b| match serde_json::from_slice::<CacheFile>(&b) {
                Ok(c) => Some(c),
                Err(e) => {
                    tracing::warn!("プラグインの一覧の覚えを読めないので、調べ直します: {e}");
                    None
                }
            })
            .filter(|c| c.format == FORMAT && c.target == target())
            .map(|c| c.files)
            .unwrap_or_default();
        ScanCache {
            path: path.map(Path::to_owned),
            files,
            changed: false,
        }
    }

    /// `path` に入っているプラグイン。覚えたときからファイルが変わっていなければ覚えを返し、
    /// そうでなければ `probe`(プラグインを読み込む)で調べて覚える。
    /// 読めなかったものは覚えない(足りなかった部品が後から入ることがあるので、次もまた試す)
    pub(crate) fn describe(
        &mut self,
        path: &Path,
        probe: &mut dyn FnMut(&Path) -> Result<Probed, ClapError>,
    ) -> Result<Vec<PluginInfo>, ClapError> {
        // 文字で表せない場所は覚えられない
        let name = path.to_str();
        let now = FileKey::of(path);
        if let (Some(name), Some(now)) = (name, &now) {
            if let Some(e) = self.files.get(name).filter(|e| e.file == *now) {
                return Ok(e
                    .plugins
                    .iter()
                    .map(|k| PluginInfo {
                        id: k.id.clone(),
                        name: k.name.clone(),
                        vendor: k.vendor.clone(),
                        version: k.version.clone(),
                        path: path.to_owned(),
                        features: k.features.clone(),
                    })
                    .collect());
            }
        }
        if let Some(name) = name {
            self.changed |= self.files.remove(name).is_some();
        }
        let probed = probe(path)?;
        if let (Some(name), Some(now)) = (name, now) {
            if probed.file.as_ref() == Some(&now) {
                let plugins = probed
                    .plugins
                    .iter()
                    .map(|p| Known {
                        id: p.id.clone(),
                        name: p.name.clone(),
                        vendor: p.vendor.clone(),
                        version: p.version.clone(),
                        features: p.features.clone(),
                    })
                    .collect();
                self.files
                    .insert(name.to_owned(), Entry { file: now, plugins });
                self.changed = true;
            }
        }
        Ok(probed.plugins)
    }

    /// 変わったときだけ書き出す。もう無いファイルの覚えは捨てる(今回探さなかった場所のものは、
    /// 探し場所の違うほかのプロセスも使うので、ファイルがある限り残す)。
    /// 書けなくても一覧は使えるので、記録に残すだけ
    pub(crate) fn save(mut self) {
        let Some(path) = self.path.take() else {
            return;
        };
        let before = self.files.len();
        self.files.retain(|p, _| Path::new(p).exists());
        if !self.changed && self.files.len() == before {
            return;
        }
        let file = CacheFile {
            format: FORMAT,
            target: target(),
            files: self.files,
        };
        if let Err(e) = write_atomic(&path, &file) {
            tracing::warn!(
                "プラグインの一覧の覚えを書けません({}): {e}",
                path.display()
            );
        }
    }
}

/// 一時ファイル(PID と連番で、呼ぶたびに違う名前)に書いてから置き換える
/// (アプリと MCP が同時に書いても、読む側は必ずどちらか 1 つの全体を読む)
fn write_atomic(path: &Path, file: &CacheFile) -> std::io::Result<()> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let bytes = serde_json::to_vec_pretty(file)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!("tmp{}-{n}", std::process::id()));
    let done = std::fs::write(&tmp, bytes).and_then(|()| std::fs::rename(&tmp, path));
    if done.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    done
}
