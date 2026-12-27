//! 時間のかかる処理の「最新だけを使う」ための世代の番号。
//!
//! 聴き比べの用意(数十秒の書き出し)などは、待っている間に別の聴き比べを頼まれたり、片付けられたり、
//! 曲を切り替えられたりする。始めるときに番号を取り、終わったときに番号が進んでいたら結果を捨てる。

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

/// 番号の置き場。結果の反映と取り消しは順番に行う(古い結果の反映が、取り消しの直後に割り込まないように)
#[derive(Default)]
pub struct Latest {
    current: AtomicU64,
    commit: Mutex<()>,
}

impl Latest {
    /// 新しく始める(前に始めたものは古くなる)。返った番号を [`commit`](Self::commit) に渡す
    pub fn begin(&self) -> u64 {
        self.current.fetch_add(1, Ordering::AcqRel) + 1
    }

    /// その番号がまだ最新か
    pub fn is_current(&self, ticket: u64) -> bool {
        self.current.load(Ordering::Acquire) == ticket
    }

    /// まだ最新なら `apply`(結果の反映)を行って Some、古ければ何もせず None
    pub fn commit<T>(&self, ticket: u64, apply: impl FnOnce() -> T) -> Option<T> {
        let _order = self.commit.lock().unwrap_or_else(PoisonError::into_inner);
        self.is_current(ticket).then(apply)
    }

    /// 途中のものをすべて古くして、`clear`(片付け)を行う
    pub fn cancel<T>(&self, clear: impl FnOnce() -> T) -> T {
        let _order = self.commit.lock().unwrap_or_else(PoisonError::into_inner);
        self.begin();
        clear()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_latest_result_is_used() {
        let l = Latest::default();
        let (first, second) = (l.begin(), l.begin());
        // 後から始めたものが先に終わっても、前のものは上書きしない
        assert_eq!(l.commit(second, || "後"), Some("後"));
        assert!(!l.is_current(first));
        assert_eq!(l.commit(first, || panic!("反映してはいけない")), None::<()>);
        // 同じ番号の間は何度でも確かめられる
        assert!(l.is_current(second));
    }

    #[test]
    fn a_cancelled_result_is_dropped() {
        let l = Latest::default();
        let ticket = l.begin();
        let mut placed = true;
        l.cancel(|| placed = false);
        assert!(l.commit(ticket, || placed = true).is_none());
        assert!(!placed, "片付けた後に、前の結果が戻ってこない");
        // 取り消した後に始めたものは使える
        let next = l.begin();
        assert!(l.commit(next, || ()).is_some());
    }

    #[test]
    fn a_race_between_commit_and_cancel_ends_cleared() {
        for _ in 0..200 {
            let l = Latest::default();
            let placed = std::sync::atomic::AtomicBool::new(false);
            let ticket = l.begin();
            std::thread::scope(|s| {
                s.spawn(|| l.commit(ticket, || placed.store(true, Ordering::SeqCst)));
                s.spawn(|| l.cancel(|| placed.store(false, Ordering::SeqCst)));
            });
            assert!(!placed.load(Ordering::SeqCst));
        }
    }
}
