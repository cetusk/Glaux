//! オフライン処理(書き出し・解析・聴き比べ・音色合わせ)のスレッドの予算。
//!
//! 再生中のオーディオスレッドを圧迫しないための決まりを 1 か所に集める:
//!
//! - **係の数**: [`workers`]。オーディオスレッドと画面のためにコアを [`RESERVED_CORES`] 個空ける
//! - **入れ子の並列の禁止**: 並列の係の中から呼ばれた [`workers`] は 1 を返す(2 並列 × 全コアのような掛け算にしない)。
//!   並列にするときは [`par_map`] / [`par_ranges`] / [`join`] を使えば、係に印が付く
//! - **重い処理の同時実行の上限**: [`heavy`]。プロセス全体で [`MAX_HEAVY_JOBS`] 個まで。残りは来た順に待つ
//!
//! 行き詰まり(デッドロック)を作らないための約束:
//! - 許可を持っているスレッドと、その係の中では [`heavy`] は数えずに通る(入れ子・再入は待たない)
//! - 許可を持つ処理が自分でスレッドを立てるときは、必ずこのモジュールの関数を使う(係に印が付かないと、係が
//!   許可を待ち、親が係を待つ形になる)
//! - ほかの処理も取るロックを持ったまま [`heavy`] を呼ばない
//!
//! オーディオスレッドからは呼ばない(ロック・待ちがある)。

use std::cell::Cell;
use std::marker::PhantomData;
use std::ops::Range;
use std::sync::{Condvar, Mutex, OnceLock, PoisonError};

/// オーディオスレッドと画面のために空けておくコアの数
pub const RESERVED_CORES: usize = 2;

/// 同時に動かす重い処理の数の上限(1 つにすると、長い書き出しの間に解析が何もできなくなる)
pub const MAX_HEAVY_JOBS: usize = 2;

thread_local! {
    /// このスレッドが並列の係の中か
    static NESTED: Cell<bool> = const { Cell::new(false) };
    /// このスレッドが取っている重い処理の許可の深さ
    static HEAVY_DEPTH: Cell<usize> = const { Cell::new(0) };
}

/// オフライン処理で使ってよいスレッドの数(コア数 − [`RESERVED_CORES`]、最低 1)
pub fn max_workers() -> usize {
    std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .saturating_sub(RESERVED_CORES)
        .max(1)
}

/// 今のスレッドから並列にしてよい係の数(最大 `cap`)。すでに並列の係の中なら 1
pub fn workers(cap: usize) -> usize {
    if is_nested() {
        1
    } else {
        max_workers().min(cap).max(1)
    }
}

/// 今のスレッドが並列の係の中か
pub fn is_nested() -> bool {
    NESTED.with(Cell::get)
}

/// 並列の係の中である印。捨てると前の状態に戻る(panic しても戻る)
struct NestedGuard {
    before: bool,
    /// スレッドごとの印なので、ほかのスレッドへ送らせない
    _local: PhantomData<*const ()>,
}

impl NestedGuard {
    fn enter() -> Self {
        NestedGuard {
            before: NESTED.with(|n| n.replace(true)),
            _local: PhantomData,
        }
    }
}

impl Drop for NestedGuard {
    fn drop(&mut self) {
        NESTED.with(|n| n.set(self.before));
    }
}

/// 並列の係として `f` を呼ぶ(自分でスレッドを立てる所で使う。中では並列にならず、[`heavy`] も待たない)
pub fn as_worker<T>(f: impl FnOnce() -> T) -> T {
    let _nested = NestedGuard::enter();
    f()
}

/// `0..n` を最大 `cap` 人の係で手分けして `f` を呼び、番号の順に返す。手の空いた係が次の番号を取る。
/// 係が 1 人なら今のスレッドで順に呼ぶ(その場合、`f` の中は並列にしてよい)
pub fn par_map<T: Send>(n: usize, cap: usize, f: impl Fn(usize) -> T + Sync) -> Vec<T> {
    let count = workers(cap).min(n);
    if count <= 1 {
        return (0..n).map(f).collect();
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let mut done: Vec<(usize, T)> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..count)
            .map(|_| {
                scope.spawn(|| {
                    as_worker(|| {
                        let mut mine = Vec::new();
                        loop {
                            let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            if i >= n {
                                return mine;
                            }
                            mine.push((i, f(i)));
                        }
                    })
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().unwrap_or_else(|e| std::panic::resume_unwind(e)))
            .collect()
    });
    done.sort_unstable_by_key(|(i, _)| *i);
    done.into_iter().map(|(_, v)| v).collect()
}

/// `0..n` を続いた区間に分けて最大 `cap` 人の係で `f` を呼び、区間の順に返す(`n` が 0 なら空)
pub fn par_ranges<T: Send>(n: usize, cap: usize, f: impl Fn(Range<usize>) -> T + Sync) -> Vec<T> {
    if n == 0 {
        return Vec::new();
    }
    let count = workers(cap).min(n);
    let chunk = n.div_ceil(count);
    let parts = n.div_ceil(chunk);
    par_map(parts, parts, |k| f(k * chunk..((k + 1) * chunk).min(n)))
}

/// 2 つの処理を並べて行う(片方は今のスレッドで)。並列にできなければ順に行う
pub fn join<A: Send, B>(a: impl FnOnce() -> A + Send, b: impl FnOnce() -> B) -> (A, B) {
    if workers(2) < 2 {
        let a = a();
        return (a, b());
    }
    std::thread::scope(|scope| {
        let h = scope.spawn(|| as_worker(a));
        let b = as_worker(b);
        (h.join().unwrap_or_else(|e| std::panic::resume_unwind(e)), b)
    })
}

/// 同時に通す数を絞る門。来た順に通す(短い処理を繰り返す側が、待っている側を追い越し続けない)
struct Gate {
    limit: usize,
    state: Mutex<GateState>,
    freed: Condvar,
}

#[derive(Default)]
struct GateState {
    active: usize,
    /// 次に配る番号と、次に通す番号
    next_ticket: u64,
    serving: u64,
}

impl Gate {
    const fn new(limit: usize) -> Self {
        Gate {
            limit,
            state: Mutex::new(GateState {
                active: 0,
                next_ticket: 0,
                serving: 0,
            }),
            freed: Condvar::new(),
        }
    }

    fn acquire(&self) {
        let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let ticket = s.next_ticket;
        s.next_ticket += 1;
        while s.serving != ticket || s.active >= self.limit {
            s = self.freed.wait(s).unwrap_or_else(PoisonError::into_inner);
        }
        s.serving += 1;
        s.active += 1;
        // 空きがまだあれば、次の番号の人も通れる
        self.freed.notify_all();
    }

    fn release(&self) {
        let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        s.active = s.active.saturating_sub(1);
        self.freed.notify_all();
    }
}

static HEAVY: Gate = Gate::new(if cfg!(test) {
    // このクレートの単体テストは描き出しを何十も並べて走らせるので、待たせない(門そのものの試験は別に作って行う)
    usize::MAX
} else {
    MAX_HEAVY_JOBS
});

/// 重い処理の許可。持っている間だけ数に入る
#[must_use = "変数に入れて、処理が終わるまで持っておくこと"]
pub struct HeavyPermit {
    gate: &'static Gate,
    /// 許可の深さを増やしたか(係の中で数えずに通ったときは false)
    counted: bool,
    /// スレッドごとの深さと組なので、ほかのスレッドへ送らせない(await もまたげない)
    _local: PhantomData<*const ()>,
}

impl Drop for HeavyPermit {
    fn drop(&mut self) {
        if !self.counted {
            return;
        }
        let depth = HEAVY_DEPTH.with(|d| {
            let v = d.get().saturating_sub(1);
            d.set(v);
            v
        });
        if depth == 0 {
            self.gate.release();
        }
    }
}

/// 重い処理(書き出し・全体の解析・聴き比べ・音色合わせ)の許可を取る。[`MAX_HEAVY_JOBS`] 個がすでに動いていれば、
/// どれかが終わるまで待つ。許可を持っているスレッドと並列の係の中では待たない
pub fn heavy() -> HeavyPermit {
    heavy_in(&HEAVY)
}

fn heavy_in(gate: &'static Gate) -> HeavyPermit {
    let counted = !is_nested() || HEAVY_DEPTH.with(Cell::get) > 0;
    if counted {
        if HEAVY_DEPTH.with(Cell::get) == 0 {
            gate.acquire();
        }
        HEAVY_DEPTH.with(|d| d.set(d.get() + 1));
    }
    HeavyPermit {
        gate,
        counted,
        _local: PhantomData,
    }
}

/// rayon を使うライブラリ(cmaes)のための専用のスレッドの組。既定の組は全コアを使うので、この中で動かす。
/// 作れなければ、今のスレッドで(既定の組のまま)動かす
pub(crate) fn in_rayon_pool<T: Send>(f: impl FnOnce() -> T + Send) -> T {
    static POOL: OnceLock<Option<rayon::ThreadPool>> = OnceLock::new();
    let pool = POOL.get_or_init(|| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(max_workers())
            .thread_name(|i| format!("glaux-fit-{i}"))
            .start_handler(|_| NESTED.with(|n| n.set(true)))
            .build()
            .map_err(|e| tracing::warn!("音色合わせのスレッドを用意できません: {e}"))
            .ok()
    });
    match pool {
        Some(p) => p.install(f),
        None => f(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::time::Duration;

    fn leak(limit: usize) -> &'static Gate {
        Box::leak(Box::new(Gate::new(limit)))
    }

    #[test]
    fn workers_leave_cores_for_the_audio_thread() {
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
        assert_eq!(max_workers(), cores.saturating_sub(2).max(1));
        assert!(workers(usize::MAX) <= max_workers());
        assert_eq!(workers(1), 1);
        assert_eq!(workers(0), 1, "0 人にはならない");
    }

    #[test]
    fn nested_parallelism_runs_on_one_thread() {
        // 係の中では 1 人。入れ子の par_map は係のスレッドでそのまま動く
        let inner = par_map(4, 4, |_| {
            let me = std::thread::current().id();
            let ids = par_map(3, 8, |_| std::thread::current().id());
            (workers(8), ids.iter().all(|i| *i == me))
        });
        if max_workers() > 1 {
            assert!(inner.iter().all(|(w, same)| *w == 1 && *same), "{inner:?}");
        }
        let ((a, b), after) = (join(|| workers(8), || workers(8)), workers(8));
        if max_workers() > 1 {
            assert_eq!((a, b), (1, 1), "並べた両方とも入れ子の扱い");
        }
        assert_eq!(after, max_workers().min(8), "終わったら元に戻る");
    }

    #[test]
    fn the_nested_mark_is_restored_after_a_panic() {
        let r = std::panic::catch_unwind(|| as_worker(|| panic!("テスト用の panic")));
        assert!(r.is_err());
        assert!(!is_nested());
    }

    #[test]
    fn results_keep_their_order() {
        assert_eq!(
            par_map(100, 8, |i| i * 2),
            (0..100).map(|i| i * 2).collect::<Vec<_>>()
        );
        for n in [0, 1, 5, 7, 64] {
            let all: Vec<usize> = par_ranges(n, 3, |r| r.collect::<Vec<_>>()).concat();
            assert_eq!(all, (0..n).collect::<Vec<_>>());
        }
    }

    #[test]
    fn the_gate_never_lets_more_than_the_limit_in() {
        let gate = leak(2);
        let (now, peak) = (AtomicUsize::new(0), AtomicUsize::new(0));
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    let _p = heavy_in(gate);
                    peak.fetch_max(now.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(5));
                    now.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });
        assert_eq!(peak.load(Ordering::SeqCst), 2);
        assert_eq!(gate.state.lock().unwrap().active, 0, "全部返した");
    }

    #[test]
    fn reentry_and_workers_do_not_deadlock() {
        let gate = leak(1);
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let outer = heavy_in(gate);
            // 同じスレッドの再入
            let inner = heavy_in(gate);
            // 係の中(別のスレッド)からの再入
            let n = par_map(4, 4, |i| {
                let _p = heavy_in(gate);
                i
            })
            .len();
            let (a, b) = join(|| drop(heavy_in(gate)), || drop(heavy_in(gate)));
            drop(outer);
            assert_eq!(
                gate.state.lock().unwrap().active,
                1,
                "内側が残っている間は返さない"
            );
            drop(inner);
            let _ = tx.send((n, a, b));
        });
        rx.recv_timeout(Duration::from_secs(20))
            .expect("行き詰まらずに終わる");
        assert_eq!(gate.state.lock().unwrap().active, 0);
    }

    #[test]
    fn a_panicking_job_returns_its_permit() {
        let gate = leak(1);
        let r = std::thread::spawn(move || {
            let _p = heavy_in(gate);
            panic!("テスト用の panic");
        })
        .join();
        assert!(r.is_err());
        // 返っていなければここで止まる
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            drop(heavy_in(gate));
            let _ = tx.send(());
        });
        rx.recv_timeout(Duration::from_secs(20)).expect("取れる");
    }

    #[test]
    fn the_fitting_pool_is_bounded_and_marked_as_nested() {
        let (threads, nested) = in_rayon_pool(|| (rayon::current_num_threads(), is_nested()));
        assert_eq!(threads, max_workers());
        assert!(nested);
    }
}
