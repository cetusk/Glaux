//! 旋律の計画の保存(曲のフォルダの中の `plans.json` / `plans.history.jsonl` / `plans.base.json`)。
//!
//! 曲の保存([`crate::store`])と同じ考え方で、計画だけの別の履歴を持つ。
//! - `plans.json`: 今の全計画(作業ツリー)
//! - `plans.history.jsonl`: 計画のコマンドと逆コマンド、経緯(1 行 1 件、コミットの列)
//! - `plans.base.json`: 履歴の起点(無ければ空)。履歴を読めないときは今の `plans.json` を起点にし直す
//!
//! 計画は小さいので、書き込みはその場で行う(裏の書き込みは持たない)。
//! 履歴が [`LIMITS`] を超えたら古い分を起点(`plans.base.json`)に畳み、直近の分だけを残す
//! (undo は残した分だけできる)。畳んだ分は `plans.history.archive.jsonl` に記録として残す。
//! 起点には「最初に残した項目」の ID も書くので、起点を書いてから履歴を書き直すまでの間に止まっても、
//! 開くときに起点より前の項目を飛ばして元に戻せる。
//! 書く順は「履歴 → plans.json」。途中で止まったら、開くときに履歴の再生の結果を正とする。
//! 計画が 1 つも無い曲ではファイルを作らない。

use anyhow::{Context, Result};
use glaux_core::plan::{PlanCommand, PlanSet};
use glaux_core::{EntryId, History, HistoryEntry, Session};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const PLANS_FILE: &str = "plans.json";
pub const PLANS_HISTORY_FILE: &str = "plans.history.jsonl";
pub const PLANS_BASE_FILE: &str = "plans.base.json";
pub const PLANS_ARCHIVE_FILE: &str = "plans.history.archive.jsonl";

/// 履歴を畳む目安
#[derive(Clone, Copy, Debug)]
pub struct PlanLimits {
    /// この件数を超えたら畳む
    pub at: usize,
    /// 畳んだ後に残す直近の件数
    pub keep: usize,
    /// 件数に関わらず、`plans.history.jsonl` がこの大きさを超えたら畳む(後ろからこの半分までを残す)
    pub bytes: u64,
}

/// 普段の目安。計画の 1 件は逆コマンドに計画の中身を持つことがあるので、大きさでも見る
pub const LIMITS: PlanLimits = PlanLimits {
    at: 1000,
    keep: 500,
    bytes: 8 << 20,
};
/// 目安のこの倍を超えたら、曲の編集と一組の項目([`PlanStore::maybe_compact`])が古い側にあっても畳む
const HARD_FACTOR: usize = 4;

pub type PlanSession = Session<PlanSet>;

pub struct PlanStore {
    dir: PathBuf,
    /// 履歴のファイルに書いてある行の (エントリの ID, 行の終わりのバイト位置)。先頭から順。
    /// これと今の適用済みの列の先頭が同じなら追記で済む。書き込みに失敗して中身が分からなければ None
    /// (次の保存で全部を書き直す)
    saved: Option<Vec<(EntryId, u64)>>,
}

/// 起点のファイルの中身: 計画の全体と、履歴に最初に残した項目の ID(畳んだときだけ)
fn write_base(base: &PlanSet, first_entry: Option<&EntryId>) -> Result<Vec<u8>> {
    let mut v = serde_json::to_value(base)?;
    if let Some(id) = first_entry {
        v["first_entry"] = serde_json::json!(id);
    }
    Ok(serde_json::to_vec(&v)?)
}

fn read_base(text: &str) -> Option<(PlanSet, Option<EntryId>)> {
    #[derive(serde::Deserialize)]
    struct First {
        #[serde(default)]
        first_entry: Option<EntryId>,
    }
    let base: PlanSet = serde_json::from_str(text).ok()?;
    let first: First = serde_json::from_str(text).ok()?;
    Some((base, first.first_entry))
}

/// 履歴の行をつなげた文字列と、各行の (ID, 終わりの位置)。位置は `start` から数える
fn lines_of(
    entries: &[HistoryEntry<PlanCommand>],
    start: u64,
) -> Result<(String, Vec<(EntryId, u64)>)> {
    let mut text = String::new();
    let mut ends = Vec::with_capacity(entries.len());
    for e in entries {
        text.push_str(&serde_json::to_string(e)?);
        text.push('\n');
        ends.push((e.id.clone(), start + text.len() as u64));
    }
    Ok((text, ends))
}

impl PlanStore {
    /// 曲のフォルダから計画を開く。無ければ空
    pub fn open(dir: impl Into<PathBuf>) -> Result<(PlanStore, PlanSession)> {
        let dir = dir.into();
        let plans_path = dir.join(PLANS_FILE);
        let history_path = dir.join(PLANS_HISTORY_FILE);
        let base_path = dir.join(PLANS_BASE_FILE);
        let current: Option<PlanSet> = match fs::read_to_string(&plans_path) {
            Ok(t) => Some(
                serde_json::from_str(&t)
                    .with_context(|| format!("{} を読めません", plans_path.display()))?,
            ),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => {
                return Err(e).with_context(|| format!("{} を読めません", plans_path.display()))
            }
        };
        let base = fs::read_to_string(&base_path)
            .ok()
            .and_then(|t| read_base(&t));
        let text = fs::read_to_string(&history_path).unwrap_or_default();
        // 最後の行が書きかけなら捨てる
        let mut entries: Vec<HistoryEntry<PlanCommand>> = Vec::new();
        let mut broken = None;
        // 書きかけの行の後ろに追記すると履歴の途中が壊れるので、末尾が揃っていなければ書き直す
        let mut repair = !text.is_empty() && !text.ends_with('\n');
        let mut ends: Vec<u64> = Vec::new();
        let mut pos = 0u64;
        let lines: Vec<(&str, u64)> = text
            .split_inclusive('\n')
            .map(|l| {
                pos += l.len() as u64;
                (l, pos)
            })
            .filter(|(l, _)| !l.trim().is_empty())
            .collect();
        for (i, (l, end)) in lines.iter().enumerate() {
            match serde_json::from_str(l) {
                Ok(e) => {
                    entries.push(e);
                    ends.push(*end);
                }
                Err(e) if i + 1 == lines.len() => {
                    tracing::warn!("{PLANS_HISTORY_FILE} の最後の行を読めないので捨てます: {e}");
                    repair = true;
                }
                Err(e) => {
                    broken = Some(format!("{} 行目を読めない: {e}", i + 1));
                    break;
                }
            }
        }
        let base_ok = base.is_some() || !base_path.exists();
        let (base, first) = base.unwrap_or_default();
        // 畳む途中で止まって、起点に畳んだ項目が履歴に残っていれば飛ばす
        if let Some(k) = first.and_then(|id| entries.iter().position(|e| e.id == id)) {
            if k > 0 {
                tracing::warn!("起点に畳んだ計画の履歴 {k} 件が残っていたので飛ばします");
                entries.drain(..k);
                repair = true;
            }
        }
        let had_entries = !entries.is_empty();
        let replayed = match (&broken, base_ok) {
            (None, true) => Session::replay(base, entries).ok(),
            _ => None,
        };
        let mut store = PlanStore {
            dir: dir.clone(),
            saved: Some(vec![]),
        };
        match replayed {
            Some(s) => {
                let applied = s.history().applied();
                if repair {
                    if let Err(e) = store.write_history(applied) {
                        tracing::warn!(
                            "計画の履歴を直して書けません(次の保存で書き直します): {e:#}"
                        );
                    }
                } else {
                    store.saved = Some(applied.iter().map(|e| e.id.clone()).zip(ends).collect());
                }
                if current.as_ref() != Some(s.doc()) && (current.is_some() || had_entries) {
                    // 履歴の方が先に進んでいる(plans.json を書く前に止まった)。履歴を正として書き直す
                    if current.is_some() {
                        tracing::warn!(
                            "{PLANS_FILE} が履歴と合わないので、履歴の再生の結果で書き直します"
                        );
                    }
                    store.write_plans(s.doc())?;
                }
                Ok((store, s))
            }
            None => {
                // 履歴を使えない: 今の plans.json を起点にし直し、履歴は退避する(上書きしない)
                let reason = broken.unwrap_or_else(|| "起点または再生に失敗".to_owned());
                let slot = (1..)
                    .map(|k: u32| {
                        if k == 1 {
                            ".orphan".to_owned()
                        } else {
                            format!(".orphan.{k}")
                        }
                    })
                    .find(|suf| !dir.join(format!("{PLANS_HISTORY_FILE}{suf}")).exists())
                    .unwrap_or_else(|| ".orphan".to_owned());
                tracing::warn!(
                    "{PLANS_HISTORY_FILE} を使えません({reason})。{PLANS_HISTORY_FILE}{slot} に退避します"
                );
                if history_path.exists() {
                    fs::rename(
                        &history_path,
                        dir.join(format!("{PLANS_HISTORY_FILE}{slot}")),
                    )
                    .context("計画の履歴の退避に失敗")?;
                }
                if base_path.exists() {
                    let _ = fs::rename(&base_path, dir.join(format!("{PLANS_BASE_FILE}{slot}")));
                }
                let start = current.unwrap_or_default();
                crate::store::write_atomic(&base_path, &write_base(&start, None)?)?;
                Ok((store, Session::new(start)))
            }
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn write_plans(&self, plans: &PlanSet) -> Result<()> {
        crate::store::write_atomic(
            &self.dir.join(PLANS_FILE),
            &serde_json::to_vec_pretty(plans)?,
        )
    }

    /// 履歴を全部書き直す
    fn write_history(&mut self, applied: &[HistoryEntry<PlanCommand>]) -> Result<()> {
        self.saved = None;
        let (text, ends) = lines_of(applied, 0)?;
        crate::store::write_atomic(&self.dir.join(PLANS_HISTORY_FILE), text.as_bytes())?;
        self.saved = Some(ends);
        Ok(())
    }

    /// 変更のあとに保存する。履歴は先頭が同じなら追記、違えば(undo の後の新しい変更・undo)書き直す
    pub fn save(&mut self, session: &PlanSession) -> Result<()> {
        let applied = session.history().applied();
        // 書いている間は None にしておき、途中で失敗したら次に全部を書き直す
        let saved = self.saved.take().filter(|saved| {
            applied.len() >= saved.len()
                && applied.iter().zip(saved).all(|(e, (id, _))| &e.id == id)
        });
        match saved {
            Some(mut saved) => {
                if applied.len() > saved.len() {
                    let history_path = self.dir.join(PLANS_HISTORY_FILE);
                    let start = saved.last().map_or(0, |(_, end)| *end);
                    let (text, ends) = lines_of(&applied[saved.len()..], start)?;
                    fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(&history_path)
                        .and_then(|mut f| {
                            f.write_all(text.as_bytes())?;
                            f.sync_all()
                        })
                        .with_context(|| format!("書き込み失敗: {}", history_path.display()))?;
                    saved.extend(ends);
                }
                self.saved = Some(saved);
            }
            None => self.write_history(applied)?,
        }
        self.write_plans(session.doc())
    }

    /// 履歴が長くなりすぎていれば、古い分を起点に畳む([`LIMITS`])。畳んだら true。
    ///
    /// `in_song` は曲の履歴(取り消し・やり直しのできる範囲)にその項目があるか。曲の編集と一組の計画の変更は、
    /// 曲の側で取り消すと一緒に戻すので、曲の側でまだ動かせるうちは畳まない(目安を大きく超えたときは畳む)
    pub fn maybe_compact(
        &mut self,
        session: &mut Arc<PlanSession>,
        in_song: impl Fn(&EntryId) -> bool,
    ) -> Result<bool> {
        self.maybe_compact_with(session, LIMITS, in_song)
    }

    /// 目安を指定して畳む(テスト用)
    #[doc(hidden)]
    pub fn maybe_compact_with(
        &mut self,
        session: &mut Arc<PlanSession>,
        limits: PlanLimits,
        in_song: impl Fn(&EntryId) -> bool,
    ) -> Result<bool> {
        let Some(keep) = self.keep_count(session, limits, in_song) else {
            return Ok(false);
        };
        // 複製の上で畳み、ファイルを書き終えてから差し替える(途中で失敗しても、今の状態とファイルは元のまま)
        let mut next = PlanSession::clone(session);
        let Some((base, dropped)) = next
            .compact(keep)
            .context("計画の履歴を畳めません(逆コマンドの適用に失敗)")?
        else {
            return Ok(false);
        };
        let base_path = self.dir.join(PLANS_BASE_FILE);
        let old_base = fs::read(&base_path).ok();
        let first = next.history().applied().first().map(|e| &e.id);
        crate::store::write_atomic(&base_path, &write_base(&base, first)?)?;
        let old_archive = self.archive(&dropped);
        let before = self.saved.clone();
        if let Err(e) = self.write_history(next.history().applied()) {
            // 履歴は元のまま残っているので、起点と記録も元に戻す
            let _ = match old_base {
                Some(b) => crate::store::write_atomic(&base_path, &b),
                None => fs::remove_file(&base_path).map_err(Into::into),
            };
            if let Some((f, len)) = old_archive {
                let _ = f.set_len(len);
            }
            self.saved = before;
            return Err(e);
        }
        tracing::info!(
            "計画の履歴を畳みました({} 件を退避、{} 件を保持)",
            dropped.len(),
            next.history().len()
        );
        *session = Arc::new(next);
        Ok(true)
    }

    /// 畳むなら、残す件数
    fn keep_count(
        &self,
        session: &PlanSession,
        limits: PlanLimits,
        in_song: impl Fn(&EntryId) -> bool,
    ) -> Option<usize> {
        let applied = session.history().applied();
        let lines = self.saved.as_ref()?;
        let n = applied.len();
        // やり直しの並びがある間は畳まない(畳むと捨てることになる)
        if lines.len() != n || !session.history().redoable().is_empty() {
            return None;
        }
        let total = lines.last()?.1;
        let mut keep = n;
        if n > limits.at {
            keep = limits.keep;
        }
        if total > limits.bytes {
            let cut = total - limits.bytes / 2;
            // cut より前から始まる行を捨てる(またいでいる行も)
            let first_kept = lines.partition_point(|(_, end)| *end < cut) + 1;
            keep = keep.min(n.saturating_sub(first_kept).max(1));
        }
        if keep >= n {
            return None;
        }
        let far_over = n > limits.at * HARD_FACTOR || total > limits.bytes * HARD_FACTOR as u64;
        if !far_over {
            let linked = applied.iter().position(|e| {
                let song = e.note.as_ref().and_then(|n| n.song_entry.as_ref());
                song.is_some_and(&in_song)
            });
            if let Some(i) = linked {
                keep = keep.max(n - i);
            }
        }
        (keep < n).then_some(keep)
    }

    /// 畳んだ項目を記録として残す(失敗しても畳むこと自体は成立させる)。
    /// 返り値は、元に戻すときのためのファイルと、足す前の長さ
    fn archive(&self, dropped: &[HistoryEntry<PlanCommand>]) -> Option<(fs::File, u64)> {
        let add = || -> Result<(fs::File, u64)> {
            let (text, _) = lines_of(dropped, 0)?;
            let mut f = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(self.dir.join(PLANS_ARCHIVE_FILE))?;
            let len = f.metadata()?.len();
            f.write_all(text.as_bytes())?;
            Ok((f, len))
        };
        add()
            .map_err(|e| tracing::warn!("{PLANS_ARCHIVE_FILE} への追記に失敗: {e:#}"))
            .ok()
    }
}

/// 履歴の JSONL を読む(試験・調査用)
pub fn read_entries(dir: &Path) -> Result<Vec<HistoryEntry<PlanCommand>>> {
    let text = fs::read_to_string(dir.join(PLANS_HISTORY_FILE)).unwrap_or_default();
    Ok(History::<PlanCommand>::entries_from_jsonl(&text)?)
}
