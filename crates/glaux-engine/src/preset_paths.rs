//! プリセットを探すフォルダのうち、ユーザーが足したもの。
//!
//! 環境変数 `GLAUX_PRESET_PATHS`(OS の区切り文字で並べる)と、設定フォルダの `preset_paths.json`
//! (場所の文字列の配列)の両方を使う。画面から足す・外すのはファイルの方。

use std::path::{Path, PathBuf};
use std::sync::Mutex;

const ENV: &str = "GLAUX_PRESET_PATHS";
/// 足せる数の上限
const MAX: usize = 64;

/// 覚えておくファイル(`<設定ディレクトリ>/glaux/preset_paths.json`)。単体テストは利用者の設定に触れない
fn file() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    crate::sf2::default_dir()
        .parent()
        .map(|glaux| glaux.join("preset_paths.json"))
}

fn read(file: &Path) -> Result<Vec<PathBuf>, String> {
    let bytes = match std::fs::read(file) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("{}: {e}", file.display())),
    };
    serde_json::from_slice(&bytes).map_err(|e| {
        format!(
            "{} を読めません(場所の文字列の配列にしてください): {e}",
            file.display()
        )
    })
}

fn write(file: &Path, list: &[PathBuf]) -> Result<(), String> {
    let err = |e: std::io::Error| format!("{}: {e}", file.display());
    let text = serde_json::to_vec_pretty(list).map_err(|e| e.to_string())?;
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(err)?;
    }
    // 途中で落ちても前の内容が残るよう、書き終えてから入れ替える
    let tmp = file.with_extension("json.tmp");
    std::fs::write(&tmp, text).map_err(err)?;
    std::fs::rename(&tmp, file).map_err(err)
}

/// 読んで書き直す間、ほかの書き換えを待たせる
static EDITING: Mutex<()> = Mutex::new(());

fn edit(
    file: &Path,
    change: impl FnOnce(&mut Vec<PathBuf>) -> Result<(), String>,
) -> Result<Vec<PathBuf>, String> {
    let _one = EDITING.lock().unwrap_or_else(|e| e.into_inner());
    let mut list = read(file)?;
    let before = list.clone();
    change(&mut list)?;
    if list != before {
        write(file, &list)?;
    }
    Ok(list)
}

fn add_to(file: &Path, dir: &Path) -> Result<Vec<PathBuf>, String> {
    if !dir.is_absolute() || !dir.is_dir() {
        return Err(format!("フォルダがありません: {}", dir.display()));
    }
    edit(file, |list| {
        if list.iter().any(|d| d == dir) {
            return Ok(());
        }
        if list.len() >= MAX {
            return Err(format!("追加できるフォルダは {MAX} 個までです"));
        }
        list.push(dir.to_owned());
        Ok(())
    })
}

fn no_place() -> String {
    "設定フォルダが分かりません".to_owned()
}

/// 画面で足したフォルダ(`preset_paths.json` の中身)
pub fn list() -> Result<Vec<PathBuf>, String> {
    file().map_or_else(|| Ok(Vec::new()), |f| read(&f))
}

/// フォルダを足す。足した後の一覧を返す
pub fn add(dir: &Path) -> Result<Vec<PathBuf>, String> {
    add_to(&file().ok_or_else(no_place)?, dir)
}

/// フォルダを外す(フォルダの中身には触らない)。外した後の一覧を返す
pub fn remove(dir: &Path) -> Result<Vec<PathBuf>, String> {
    edit(&file().ok_or_else(no_place)?, |list| {
        list.retain(|d| d != dir);
        Ok(())
    })
}

/// 環境変数で足したフォルダ
pub fn from_env() -> Vec<PathBuf> {
    std::env::var_os(ENV)
        .map(|v| std::env::split_paths(&v).collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .filter(|p| !p.as_os_str().is_empty())
        .collect()
}

static FOR_TEST: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// テスト用: この実行の間だけ足す
#[doc(hidden)]
pub fn add_for_test(dir: PathBuf) {
    FOR_TEST.lock().unwrap_or_else(|e| e.into_inner()).push(dir);
}

/// 探すフォルダすべて。設定のファイルが壊れていても、ほかのフォルダは使う
pub fn all() -> Vec<PathBuf> {
    let mut out = from_env();
    out.extend(list().unwrap_or_else(|e| {
        tracing::warn!("追加のプリセットフォルダ: {e}");
        Vec::new()
    }));
    out.extend(FOR_TEST.lock().unwrap_or_else(|e| e.into_inner()).clone());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_are_added_and_removed_in_the_settings_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("conf").join("preset_paths.json");
        let packs = dir.path().join("パック");
        std::fs::create_dir(&packs).unwrap();
        assert!(read(&file).unwrap().is_empty());
        assert_eq!(add_to(&file, &packs).unwrap(), std::slice::from_ref(&packs));
        // 同じものは増えない。無いフォルダ・相対の場所は断る
        assert_eq!(add_to(&file, &packs).unwrap().len(), 1);
        assert!(add_to(&file, &dir.path().join("none")).is_err());
        assert!(add_to(&file, Path::new(".")).is_err());
        assert_eq!(read(&file).unwrap(), std::slice::from_ref(&packs));
        let left = edit(&file, |l| {
            l.retain(|d| *d != packs);
            Ok(())
        });
        assert!(left.unwrap().is_empty());
        // 壊れたファイルは、黙って上書きしない
        std::fs::write(&file, "{").unwrap();
        assert!(add_to(&file, &packs).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), b"{");
        // 単体テストから利用者の設定は変えられない
        assert!(add(&packs).is_err());
    }
}
