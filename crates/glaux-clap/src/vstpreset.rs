//! VST3 のプリセットのファイル(`.vstpreset`)の読み取りと一覧。
//!
//! 形式(数はすべてリトルエンディアン): 頭の 48 バイトが `VST3`・版(i32)・クラス ID(ASCII の 16 進 32 桁)・
//! 塊の一覧の位置(i64)。一覧は `List`・個数(i32)・個数ぶんの(種類 4 文字・位置 i64・大きさ i64)。
//! 使うのは `Comp`(音声の部分の状態)と `Cont`(画面の側の状態。無いことがある)。
//!
//! ファイルは他人が作ったものなので、位置・大きさ・個数は信用せず、範囲を確かめてから読む。

use crate::presets::{crawl, PresetEntry, PresetLocation};
use crate::ClapError;
use std::io::Read;
use std::path::{Path, PathBuf};

/// 頭の固定の部分の長さ
const HEADER: usize = 48;
/// 塊の一覧の 1 件の長さ
const ENTRY: usize = 20;
/// 読むファイルの大きさの上限(サンプルを抱えたプリセットでも足りる大きさ)
const MAX_BYTES: u64 = 256 * 1024 * 1024;

fn bad(what: &str) -> ClapError {
    ClapError::State(format!(".vstpreset を読めません: {what}"))
}

/// 読み取ったプリセット(中身は元のバイト列を指す)
#[derive(Debug, PartialEq)]
pub(crate) struct VstPreset<'a> {
    /// クラス ID(16 進 32 桁、大文字)
    pub class_id: String,
    /// 音声の部分の状態
    pub comp: &'a [u8],
    /// 画面の側の状態
    pub cont: Option<&'a [u8]>,
}

fn array<const N: usize>(b: &[u8], at: usize) -> Option<[u8; N]> {
    b.get(at..at.checked_add(N)?)?.try_into().ok()
}

/// 頭の部分から(クラス ID、塊の一覧の位置)
fn parse_header(b: &[u8]) -> Result<(String, i64), ClapError> {
    if b.len() < HEADER {
        return Err(bad("短すぎます"));
    }
    if !b.starts_with(b"VST3") {
        return Err(bad("VST3 のプリセットではありません"));
    }
    let id = &b[8..40];
    if !id.iter().all(u8::is_ascii_hexdigit) {
        return Err(bad("クラス ID が 16 進 32 桁ではありません"));
    }
    let id = String::from_utf8_lossy(id).to_ascii_uppercase();
    let list = array(b, 40).map(i64::from_le_bytes);
    Ok((id, list.ok_or_else(|| bad("短すぎます"))?))
}

/// ファイルの中身を読み解く。形の違うもの・範囲の外を指すものはエラー
pub(crate) fn parse(b: &[u8]) -> Result<VstPreset<'_>, ClapError> {
    let (class_id, list_at) = parse_header(b)?;
    let list = usize::try_from(list_at)
        .ok()
        .filter(|at| *at >= HEADER)
        .and_then(|at| b.get(at..))
        .ok_or_else(|| bad("塊の一覧の位置が範囲の外です"))?;
    if !list.starts_with(b"List") {
        return Err(bad("塊の一覧がありません"));
    }
    let count = array(list, 4)
        .map(i32::from_le_bytes)
        .and_then(|n| usize::try_from(n).ok())
        .ok_or_else(|| bad("塊の個数が読めません"))?;
    let entries = &list[8..];
    if count > entries.len() / ENTRY {
        return Err(bad("塊の個数がファイルの長さに合いません"));
    }
    let (mut comp, mut cont) = (None, None);
    for e in entries.as_chunks::<ENTRY>().0.iter().take(count) {
        let slot = match &e[..4] {
            b"Comp" => &mut comp,
            b"Cont" => &mut cont,
            _ => continue,
        };
        let num = |at| {
            array(e, at)
                .map(i64::from_le_bytes)
                .and_then(|n| usize::try_from(n).ok())
        };
        let chunk = num(4)
            .zip(num(12))
            .and_then(|(at, len)| b.get(at..at.checked_add(len)?))
            .ok_or_else(|| bad("塊の位置か大きさがファイルの外を指しています"))?;
        // 同じ種類が 2 つあれば先のもの
        slot.get_or_insert(chunk);
    }
    Ok(VstPreset {
        class_id,
        comp: comp.ok_or_else(|| bad("音声の部分の状態(Comp)がありません"))?,
        cont,
    })
}

/// ファイルを読む(大きすぎるものは読まない)
pub(crate) fn read(path: &Path) -> Result<Vec<u8>, ClapError> {
    read_limited(path, MAX_BYTES)
}

/// `max` バイトまでのファイルを読む
pub(crate) fn read_limited(path: &Path, max: u64) -> Result<Vec<u8>, ClapError> {
    let fail = |e: std::io::Error| ClapError::State(format!("{}: {e}", path.display()));
    let f = std::fs::File::open(path).map_err(fail)?;
    let mut out = Vec::new();
    f.take(max + 1).read_to_end(&mut out).map_err(fail)?;
    if out.len() as u64 > max {
        return Err(ClapError::State(format!(
            "{}: ファイルが大きすぎます",
            path.display()
        )));
    }
    Ok(out)
}

/// ファイルの頭だけを読んで、どのプラグインのものか(クラス ID)を調べる
fn read_class_id(path: &Path) -> Option<String> {
    let mut head = [0u8; HEADER];
    std::fs::File::open(path).ok()?.read_exact(&mut head).ok()?;
    parse_header(&head).ok().map(|(id, _)| id)
}

/// メモリの上のクラス ID を、プリセットに書かれる形(32 桁の 16 進)にする。Windows では COM の GUID の並びなので、
/// 頭の 4・2・2 バイトを数として読む(ほかの OS は並びのまま)
pub(crate) fn class_id_text(cid: &[u8; 16], com_layout: bool) -> String {
    let mut b = *cid;
    if com_layout {
        b[..4].reverse();
        b[4..6].reverse();
        b[6..8].reverse();
    }
    b.iter().map(|x| format!("{x:02X}")).collect()
}

/// 標準の保存場所(フォルダ, 工場出荷・全員共通のものか)。先のものほど優先
fn standard_roots() -> Vec<(PathBuf, bool)> {
    let mut out = Vec::new();
    #[cfg(any(windows, all(unix, not(target_os = "macos"))))]
    let var = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    #[cfg(windows)]
    {
        // ドキュメントのフォルダは OneDrive に移してあることがある
        for k in ["USERPROFILE", "OneDrive"] {
            if let Some(p) = var(k) {
                out.push((p.join("Documents").join("VST3 Presets"), false));
            }
        }
        if let Some(p) = var("APPDATA") {
            out.push((p.join("VST3 Presets"), false));
        }
        if let Some(p) = var("PROGRAMDATA") {
            out.push((p.join("VST3 Presets"), true));
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(p) = var("HOME") {
            out.push((p.join(".vst3").join("presets"), false));
        }
        out.push((PathBuf::from("/usr/share/vst3/presets"), true));
        out.push((PathBuf::from("/usr/local/share/vst3/presets"), true));
    }
    out
}

/// 標準の保存場所にある、このクラス ID のプラグインのプリセット
pub(crate) fn list(class_id: &str) -> Vec<PresetEntry> {
    list_in(&standard_roots(), class_id)
}

/// 頭を読んで、このクラス ID のプラグインのプリセットか
pub(crate) fn is_for(path: &Path, class_id: &str) -> bool {
    read_class_id(path).is_some_and(|id| id.eq_ignore_ascii_case(class_id))
}

fn list_in(roots: &[(PathBuf, bool)], class_id: &str) -> Vec<PresetEntry> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (root, factory) in roots {
        let mut files = Vec::new();
        crawl(root, &["vstpreset".to_owned()], 0, &mut files);
        for file in files {
            if !is_for(&file, class_id) {
                continue;
            }
            // 別の場所が同じフォルダを指していることがある(リンクなど)
            if !seen.insert(std::fs::canonicalize(&file).unwrap_or_else(|_| file.clone())) {
                continue;
            }
            let dirs: Vec<String> = file
                .parent()
                .and_then(|p| p.strip_prefix(root).ok())
                .map(|p| p.iter().map(|c| c.to_string_lossy().into_owned()).collect())
                .unwrap_or_default();
            // 決まりの置き方は「会社/プラグイン/…」。その下のフォルダを分類にする
            let category = dirs.get(2..).unwrap_or(&[]).join("/");
            out.push(PresetEntry {
                name: file
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                location: PresetLocation::File(file),
                load_key: None,
                category,
                collection: "VST3 Presets".to_owned(),
                factory: *factory,
                creators: dirs.into_iter().take(1).collect(),
                description: String::new(),
                features: Vec::new(),
            });
        }
    }
    out
}

/// 試験用: 決まりどおりのファイルを組み立てる
#[cfg(test)]
pub(crate) fn build(class_id: &str, chunks: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
    let mut b = b"VST3".to_vec();
    b.extend_from_slice(&1i32.to_le_bytes());
    b.extend_from_slice(class_id.as_bytes());
    b.extend_from_slice(&[0; 8]);
    let mut list = b"List".to_vec();
    list.extend_from_slice(&(chunks.len() as i32).to_le_bytes());
    for (id, data) in chunks {
        list.extend_from_slice(*id);
        list.extend_from_slice(&(b.len() as i64).to_le_bytes());
        list.extend_from_slice(&(data.len() as i64).to_le_bytes());
        b.extend_from_slice(data);
    }
    let at = b.len() as i64;
    b[40..48].copy_from_slice(&at.to_le_bytes());
    b.extend_from_slice(&list);
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "0123456789ABCDEF0123456789ABCDEF";

    #[test]
    fn chunks_are_extracted_and_unknown_ones_skipped() {
        let b = build(
            ID,
            &[(b"Comp", b"sound"), (b"Info", b"<xml/>"), (b"Cont", b"ui")],
        );
        let p = parse(&b).unwrap();
        assert_eq!(p.class_id, ID);
        assert_eq!((p.comp, p.cont), (&b"sound"[..], Some(&b"ui"[..])));
        // Cont は無くてもよい。小文字の ID も同じもの
        let b = build(&ID.to_lowercase(), &[(b"Comp", b"")]);
        let p = parse(&b).unwrap();
        assert_eq!((p.class_id.as_str(), p.comp, p.cont), (ID, &b""[..], None));
        // Comp が無ければ読めない
        assert!(parse(&build(ID, &[(b"Cont", b"ui")])).is_err());
    }

    #[test]
    fn broken_files_are_errors_not_panics() {
        let good = build(ID, &[(b"Comp", b"sound"), (b"Cont", b"ui")]);
        // どこで切れていても
        for n in 0..good.len() {
            assert!(parse(&good[..n]).is_err(), "{n} バイト");
        }
        let list = i64::from_le_bytes(good[40..48].try_into().unwrap()) as usize;
        let patched = |at: usize, v: &[u8]| {
            let mut b = good.clone();
            b[at..at + v.len()].copy_from_slice(v);
            b
        };
        for bad in [-1i64, 0, 47, good.len() as i64, i64::MAX, i64::MIN] {
            let v = bad.to_le_bytes();
            assert!(parse(&patched(40, &v)).is_err(), "一覧の位置 {bad}");
        }
        for bad in [-1i32, 3, i32::MAX, i32::MIN] {
            let v = bad.to_le_bytes();
            assert!(parse(&patched(list + 4, &v)).is_err(), "個数 {bad}");
        }
        for bad in [-1i64, good.len() as i64 + 1, i64::MAX, i64::MIN] {
            let v = bad.to_le_bytes();
            assert!(parse(&patched(list + 12, &v)).is_err(), "塊の位置 {bad}");
            assert!(parse(&patched(list + 20, &v)).is_err(), "塊の大きさ {bad}");
        }
        assert!(parse(&patched(0, b"VST2")).is_err());
        assert!(parse(&patched(8, b"zz")).is_err());
        assert!(parse(&patched(list, b"Lost")).is_err());
        // 1 バイトずつどう壊しても落ちない
        for i in 0..good.len() {
            for v in [0u8, 0x7F, 0x80, 0xFF] {
                let _ = parse(&patched(i, &[v]));
            }
        }
    }

    #[test]
    fn class_id_text_follows_the_platform_layout() {
        let cid: [u8; 16] = std::array::from_fn(|i| i as u8 + 1);
        assert_eq!(
            class_id_text(&cid, false),
            "0102030405060708090A0B0C0D0E0F10"
        );
        assert_eq!(
            class_id_text(&cid, true),
            "0403020106050807090A0B0C0D0E0F10"
        );
    }

    #[test]
    fn listing_matches_the_class_and_uses_folders_as_categories() {
        let dir = tempfile::tempdir().unwrap();
        let (user, shared) = (dir.path().join("user"), dir.path().join("shared"));
        let put = |root: &Path, path: &str, bytes: &[u8]| {
            let p = root.join(path);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, bytes).unwrap();
        };
        let mine = build(ID, &[(b"Comp", b"x")]);
        let other = build(&"F".repeat(32), &[(b"Comp", b"x")]);
        put(&user, "Acme/Synth/Init.vstpreset", &mine);
        put(&user, "Acme/Synth/Pads/Soft/Warm.vstpreset", &mine);
        put(&user, "Acme/Synth/Pads/Alien.vstpreset", &other);
        put(&user, "Acme/Synth/Pads/broken.vstpreset", b"VST3");
        put(&user, "Acme/Synth/Pads/note.txt", &mine);
        put(&shared, "Acme/Synth/Bass/Deep.VSTPRESET", &mine);
        let missing = dir.path().join("none");
        let roots = [
            (user.clone(), false),
            (missing, false),
            (shared, true),
            (user, true),
        ];
        let found = list_in(&roots, &ID.to_lowercase());
        let got: Vec<(&str, &str, bool)> = found
            .iter()
            .map(|p| (p.name.as_str(), p.category.as_str(), p.factory))
            .collect();
        assert_eq!(
            got,
            vec![
                ("Init", "", false),
                ("Warm", "Pads/Soft", false),
                ("Deep", "Bass", true),
            ]
        );
        assert_eq!(found[0].creators, vec!["Acme".to_owned()]);
        // ID から元のファイルに戻れる
        let (loc, key) = PresetEntry::parse_id(&found[1].id());
        assert_eq!((loc, key), (found[1].location.clone(), None));
    }
}
