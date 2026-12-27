//! 入力の長さごとに最適化した推論計画の使い回し。
//!
//! - 同じ長さを同時に頼まれたら、最適化は 1 回だけ行い、残りは待って同じものを受け取る
//! - 使っていない長さは直近のいくつかだけ残す
//! - しばらく使わなければ [`PlanCache::release_idle`] で解放する(渡したものは受け取った側が持つので、
//!   計算の途中で解放しても影響しない)

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// 使わないまま過ぎたら解放するまでの時間
pub(crate) const IDLE_RELEASE: Duration = Duration::from_secs(5 * 60);

struct Entry<V> {
    len: usize,
    /// 作っている間はここのロックを持つ(同じ長さを頼んだ側はここで待つ)
    slot: Arc<Mutex<Option<V>>>,
    used: Instant,
}

impl<V> Entry<V> {
    /// 作っている・待っている人がいるか(`slot` の複製は表のロックの中でだけ作る)
    fn busy(&self) -> bool {
        Arc::strong_count(&self.slot) > 1
    }
}

pub(crate) struct PlanCache<V> {
    /// 新しく使った順
    entries: Mutex<Vec<Entry<V>>>,
    /// 残しておく数
    keep: usize,
}

impl<V: Clone> PlanCache<V> {
    pub(crate) const fn new(keep: usize) -> Self {
        PlanCache {
            entries: Mutex::new(Vec::new()),
            keep,
        }
    }

    /// 長さ `len` のものを返す。無ければ `make` で作る(失敗は覚えず、次に頼まれたら作り直す)
    pub(crate) fn get<E>(&self, len: usize, make: impl FnOnce() -> Result<V, E>) -> Result<V, E> {
        let slot = {
            let mut all = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
            let mut e = match all.iter().position(|e| e.len == len) {
                Some(i) => all.remove(i),
                None => Entry {
                    len,
                    slot: Arc::new(Mutex::new(None)),
                    used: Instant::now(),
                },
            };
            e.used = Instant::now();
            let slot = e.slot.clone();
            all.insert(0, e);
            // 作っている最中のものは残す(捨てると、同じ長さを頼んだ別の人がもう 1 回作ってしまう)
            let mut kept = 0;
            all.retain(|e| {
                kept += 1;
                kept <= self.keep || e.busy()
            });
            slot
        };
        let mut made = slot.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(v) = made.as_ref() {
            return Ok(v.clone());
        }
        let v = make()?;
        *made = Some(v.clone());
        Ok(v)
    }

    /// `idle` より長く使っていないものを解放する
    pub(crate) fn release_idle(&self, idle: Duration) {
        let mut all = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        let (keep, old): (Vec<_>, Vec<_>) = all
            .drain(..)
            .partition(|e| e.busy() || e.used.elapsed() <= idle);
        *all = keep;
        drop(all);
        drop(old); // 大きな解放はロックの外で
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn the_same_length_is_built_once_even_in_parallel() {
        let cache: PlanCache<Arc<usize>> = PlanCache::new(3);
        let built = AtomicUsize::new(0);
        let all: Vec<Arc<usize>> = std::thread::scope(|s| {
            let hs: Vec<_> = (0..8)
                .map(|k| {
                    let (cache, built) = (&cache, &built);
                    s.spawn(move || {
                        cache
                            .get(k % 2, || {
                                built.fetch_add(1, Ordering::SeqCst);
                                std::thread::sleep(Duration::from_millis(30));
                                Ok::<_, ()>(Arc::new(k % 2))
                            })
                            .unwrap()
                    })
                })
                .collect();
            hs.into_iter().map(|h| h.join().unwrap()).collect()
        });
        assert_eq!(built.load(Ordering::SeqCst), 2, "長さは 2 種類");
        assert!(all.iter().enumerate().all(|(k, v)| **v == k % 2));
    }

    #[test]
    fn unused_plans_are_released_and_failures_are_retried() {
        let cache: PlanCache<Arc<usize>> = PlanCache::new(2);
        assert_eq!(cache.get(1, || Err::<Arc<usize>, _>("失敗")), Err("失敗"));
        let held = cache.get(1, || Ok::<_, ()>(Arc::new(1))).unwrap();
        let old = Arc::downgrade(&held);
        cache.release_idle(Duration::from_secs(60));
        assert_eq!(old.strong_count(), 2, "使ったばかりのものは残す");
        cache.release_idle(Duration::ZERO);
        assert_eq!(old.strong_count(), 1, "表からは消え、使っている側には残る");
        drop(held);
        assert_eq!(old.strong_count(), 0);
        // 残すのは直近の 2 つ
        let weak: Vec<_> = (1..=3)
            .map(|n| Arc::downgrade(&cache.get(n, || Ok::<_, ()>(Arc::new(n))).unwrap()))
            .collect();
        let alive: Vec<_> = weak.iter().map(|w| w.strong_count()).collect();
        assert_eq!(alive, [0, 1, 1]);
    }
}
