//! VST3 のつまみの「基準値」と「変調のずれ」の表。オーディオスレッドとプラグインのスレッドで共有する。
//!
//! VST3 には値を書き換えない変調が無いので、ホストが 基準値 + ずれ を 0〜1 に収めて処理側へ送る。
//! すると処理側(と、つまみを処理側と共有するプラグインの画面)には揺れた値しか残らないため、
//! 本当の設定値はここで覚えておき、保存・表示にはこちらを使う。
//!
//! 大きさは起動時に決まり、以後は確保しない。中身はすべて原子的な値で、ロックは無い。

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// 基準値の違いとみなさない差(プラグインの中で f32 に丸められるぶん)
const SAME: f64 = 1e-6;

/// 「この番号のつまみに用がある」の印の集まり
struct Marks(Box<[AtomicU64]>);

impl Marks {
    fn new(n: usize) -> Self {
        Marks((0..n.div_ceil(64)).map(|_| AtomicU64::new(0)).collect())
    }

    fn set(&self, i: usize) {
        // 先に書いた値が、印を見た側から必ず見えるように
        self.0[i / 64].fetch_or(1 << (i % 64), Ordering::Release);
    }

    fn get(&self, i: usize) -> bool {
        self.0[i / 64].load(Ordering::Acquire) & (1 << (i % 64)) != 0
    }

    /// 印を消しながら 1 つずつ渡す(渡した先で同じ印を付け直してもよい。次の回に渡る)
    fn take(&self, mut f: impl FnMut(usize)) {
        for (w, word) in self.0.iter().enumerate() {
            if word.load(Ordering::Relaxed) == 0 {
                continue;
            }
            let mut bits = word.swap(0, Ordering::AcqRel);
            while bits != 0 {
                f(w * 64 + bits.trailing_zeros() as usize);
                bits &= bits - 1;
            }
        }
    }

    fn clear(&self) {
        for w in self.0.iter() {
            w.store(0, Ordering::Release);
        }
    }
}

struct Slot {
    id: u32,
    can_modulate: bool,
    /// プラグインが知らせるだけのもの(メーターなど)。動いても曲の変更ではない
    readonly: bool,
    /// 基準値(つまみの本当の位置)
    base: AtomicU64,
    /// 変調のずれ
    offset: AtomicU64,
    /// これまでのずれの大きさの最大(0 = 変調していない)。プラグインから読んだ値がこの範囲なら、自分の変調とみなす
    reach: AtomicU64,
}

fn load(a: &AtomicU64) -> f64 {
    f64::from_bits(a.load(Ordering::Relaxed))
}

fn store(a: &AtomicU64, v: f64) {
    a.store(v.to_bits(), Ordering::Relaxed);
}

pub(crate) struct ParamTable {
    /// ID の昇順
    slots: Box<[Slot]>,
    /// 画面の側へ基準値を伝える(付けるのはオーディオスレッド)
    to_gui: Marks,
    /// 処理側へ今の値を送り直す(付けるのは両方)
    to_audio: Marks,
    /// 状態の読み込みが済むのを待っていて、基準値がまだ分からない(その間は変調を送らない)
    waiting: AtomicBool,
    /// 待ち始めてからの処理の回数
    blocks: AtomicU64,
}

impl ParamTable {
    /// (ID, 変調できるか, 今の値)から作る。`old` で変調していたもの・送り残しは引き継ぐ
    pub fn new(mut params: Vec<(u32, bool, f64)>, old: Option<&ParamTable>) -> Self {
        params.sort_by_key(|p| p.0);
        params.dedup_by_key(|p| p.0);
        let slots: Box<[Slot]> = params
            .into_iter()
            .map(|(id, can_modulate, value)| Slot {
                id,
                can_modulate,
                readonly: false,
                base: AtomicU64::new(value.to_bits()),
                offset: AtomicU64::new(0),
                reach: AtomicU64::new(0),
            })
            .collect();
        let new = ParamTable {
            to_gui: Marks::new(slots.len()),
            to_audio: Marks::new(slots.len()),
            waiting: AtomicBool::new(false),
            blocks: AtomicU64::new(0),
            slots,
        };
        for (i, s) in new.slots.iter().enumerate() {
            let Some((o, k)) = old.and_then(|o| Some((o, o.index(s.id)?))) else {
                continue;
            };
            let was = &o.slots[k];
            if load(&was.reach) > 0.0 || o.to_audio.get(k) {
                store(&s.base, o.settled(k, load(&s.base)));
                store(&s.offset, load(&was.offset));
                store(&s.reach, load(&was.reach));
                new.to_audio.set(i);
            }
        }
        new
    }

    /// 読み取り専用のつまみの印を付ける(作った直後に)
    pub fn set_readonly(&mut self, ids: &[u32]) {
        for s in self.slots.iter_mut() {
            s.readonly = ids.contains(&s.id);
        }
    }

    pub fn len(&self) -> usize {
        self.slots.len()
    }

    pub fn id(&self, i: usize) -> u32 {
        self.slots[i].id
    }

    pub fn index(&self, id: u32) -> Option<usize> {
        self.slots.binary_search_by_key(&id, |s| s.id).ok()
    }

    pub fn can_modulate(&self, id: u32) -> bool {
        self.index(id).is_some_and(|i| self.slots[i].can_modulate)
    }

    pub fn base(&self, i: usize) -> f64 {
        load(&self.slots[i].base)
    }

    /// 状態の読み込みが済むのを待ち始める / 待ち終える。
    /// 待ち始めるときは、前の状態の値の伝え残しを捨てる(新しい状態に掛けない)
    pub fn set_waiting(&self, on: bool) {
        if on {
            self.to_gui.clear();
            self.to_audio.clear();
        }
        self.blocks.store(0, Ordering::Relaxed);
        self.waiting.store(on, Ordering::Release);
    }

    pub fn is_waiting(&self) -> bool {
        self.waiting.load(Ordering::Acquire)
    }

    /// 処理を 1 回呼んだ
    pub fn count_block(&self) {
        if self.is_waiting() {
            self.blocks.fetch_add(1, Ordering::Release);
        }
    }

    pub fn blocks(&self) -> u64 {
        self.blocks.load(Ordering::Acquire)
    }

    /// 処理側へ送る値(基準値 + ずれを 0〜1 に収める)
    pub fn value(&self, i: usize) -> f64 {
        if self.is_waiting() {
            return self.base(i);
        }
        let s = &self.slots[i];
        (load(&s.base) + load(&s.offset)).clamp(0.0, 1.0)
    }

    pub fn is_modulated(&self, i: usize) -> bool {
        load(&self.slots[i].offset) != 0.0
    }

    /// 基準値を置く(ずれはそのまま)
    pub fn set_base(&self, i: usize, v: f64) {
        if v.is_finite() {
            store(&self.slots[i].base, v.clamp(0.0, 1.0));
        }
    }

    /// ずれを置く(基準値はそのまま)
    pub fn set_offset(&self, i: usize, v: f64) {
        if v.is_finite() {
            let s = &self.slots[i];
            if v.abs() > load(&s.reach) {
                store(&s.reach, v.abs());
            }
            store(&s.offset, v);
        }
    }

    /// プラグインから読んだ値 `v` が表す基準値。自分の変調で動いた範囲か、まだ処理側へ届いていないなら
    /// 覚えている基準値、それを超えて違えば(プラグインの側で変えられた)`v`
    pub fn settled(&self, i: usize, v: f64) -> f64 {
        if self.is_waiting() {
            return v;
        }
        let s = &self.slots[i];
        let (base, reach) = (load(&s.base), load(&s.reach));
        if self.to_audio.get(i) || (reach > 0.0 && (v - base).abs() <= reach + SAME) {
            base
        } else {
            v
        }
    }

    /// プラグインが処理の中で自分から出した値(`outputParameterChanges`)を基準値にし、画面の側へ伝える印を付ける。
    /// 自分の変調の跳ね返り・変わっていない値は何もしない。曲の状態が変わった(読み取り専用でない)なら true。
    /// オーディオスレッドから呼ぶ
    pub fn output(&self, i: usize, v: f64) -> bool {
        // 状態の読み込みを待っている間の値は、前の状態のものかもしれない(済んだら全部読み直す)
        if !v.is_finite() || self.is_waiting() {
            return false;
        }
        let new = self.settled(i, v.clamp(0.0, 1.0));
        if (new - self.base(i)).abs() <= SAME {
            return false;
        }
        self.set_base(i, new);
        self.mark_gui(i);
        // 変調は新しい基準値に掛け直す
        if self.is_modulated(i) {
            self.mark_audio(i);
        }
        !self.slots[i].readonly
    }

    /// 状態を書き出すときに基準値を添えるか(書き出した中身には、揺れた値か送る前の値が入っている)
    pub fn needs_base_in_state(&self, i: usize) -> bool {
        !self.is_waiting() && (load(&self.slots[i].reach) > 0.0 || self.to_audio.get(i))
    }

    pub fn mark_gui(&self, i: usize) {
        self.to_gui.set(i);
    }

    pub fn mark_audio(&self, i: usize) {
        self.to_audio.set(i);
    }

    pub fn take_gui(&self, f: impl FnMut(usize)) {
        self.to_gui.take(f);
    }

    pub fn take_audio(&self, f: impl FnMut(usize)) {
        self.to_audio.take(f);
    }

    /// 状態を読み込んだあと: 全部の基準値をプラグインの値で置き直し、変調中のものは送り直す
    pub fn reload(&self, read: impl Fn(u32) -> f64) {
        self.to_gui.clear();
        self.to_audio.clear();
        for (i, s) in self.slots.iter().enumerate() {
            self.set_base(i, read(s.id));
            store(&s.reach, load(&s.offset).abs());
            if self.is_modulated(i) {
                self.to_audio.set(i);
            }
        }
    }

    /// プラグインが自分で値を変えた知らせのあと: 変わっていた基準値だけを直す
    /// (その間にオーディオスレッドが新しい値を置いていれば、そちらを残す)
    pub fn refresh(&self, read: impl Fn(u32) -> f64) {
        for (i, s) in self.slots.iter().enumerate() {
            let before = s.base.load(Ordering::Relaxed);
            let v = self.settled(i, read(s.id));
            if !v.is_finite() || v == f64::from_bits(before) || self.to_gui.get(i) {
                continue;
            }
            let put = s.base.compare_exchange(
                before,
                v.clamp(0.0, 1.0).to_bits(),
                Ordering::Relaxed,
                Ordering::Relaxed,
            );
            if put.is_ok() && self.is_modulated(i) {
                self.to_audio.set(i);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table() -> ParamTable {
        ParamTable::new(
            vec![(9, true, 0.5), (2, false, 0.1), (400, true, 0.9)],
            None,
        )
    }

    fn taken(t: &ParamTable) -> Vec<usize> {
        let mut v = Vec::new();
        t.take_audio(|i| v.push(i));
        v
    }

    #[test]
    fn value_is_base_plus_offset_within_range() {
        let t = table();
        let i = t.index(9).unwrap();
        assert_eq!((t.id(i), t.index(3)), (9, None));
        assert!(t.can_modulate(9) && !t.can_modulate(2) && !t.can_modulate(3));
        t.set_offset(i, 0.2);
        assert_eq!((t.value(i), t.base(i)), (0.7, 0.5));
        // 基準値を動かしてもずれは残る
        t.set_base(i, 0.6);
        assert!((t.value(i) - 0.8).abs() < 1e-12);
        t.set_offset(i, 0.9);
        assert_eq!(t.value(i), 1.0);
        t.set_offset(i, -2.0);
        assert_eq!(t.value(i), 0.0);
        t.set_offset(i, f64::NAN);
        t.set_base(i, f64::NAN);
        assert_eq!(t.value(i), 0.0);
        t.set_offset(i, 0.0);
        assert_eq!((t.value(i), t.base(i)), (0.6, 0.6));
    }

    #[test]
    fn marks_are_handed_out_once_and_can_be_put_back() {
        let t = ParamTable::new((0..200).map(|i| (i, true, 0.0)).collect(), None);
        for i in [0, 63, 64, 199] {
            t.mark_audio(i);
        }
        assert_eq!(taken(&t), vec![0, 63, 64, 199]);
        assert!(taken(&t).is_empty());
        t.mark_audio(5);
        t.take_audio(|i| t.mark_audio(i));
        assert_eq!(taken(&t), vec![5]);
    }

    #[test]
    fn own_modulation_is_not_mistaken_for_a_new_base() {
        let t = table();
        let i = t.index(9).unwrap();
        // 変調していなければ、読んだ値がそのまま基準値
        assert_eq!(t.settled(i, 0.500_000_1), 0.500_000_1);
        t.set_offset(i, 0.2);
        t.set_offset(i, -0.1);
        // 揺れの幅の中なら自分の変調(読むのが遅れても)。外ならプラグインが変えた
        for v in [0.7, 0.4, 0.5] {
            assert_eq!(t.settled(i, v), 0.5);
        }
        assert_eq!(t.settled(i, 0.95), 0.95);
        t.refresh(|id| if id == 9 { 0.7 } else { 0.3 });
        assert_eq!(t.base(i), 0.5);
        assert_eq!(t.base(t.index(2).unwrap()), 0.3);
        assert!(taken(&t).is_empty());
        t.refresh(|_| 0.95);
        assert_eq!(t.base(i), 0.95);
        assert_eq!(taken(&t), vec![i]);
    }

    #[test]
    fn values_the_plugin_outputs_become_the_base() {
        let mut t = table();
        t.set_readonly(&[2]);
        let (meter, i) = (t.index(2).unwrap(), t.index(9).unwrap());
        let shown = |t: &ParamTable| {
            let mut v = Vec::new();
            t.take_gui(|i| v.push(i));
            v
        };
        assert!(t.output(i, 0.8));
        assert_eq!((t.base(i), shown(&t), taken(&t)), (0.8, vec![i], vec![]));
        // 同じ値・壊れた値は何もしない。範囲の外は収める
        assert!(!t.output(i, 0.8) && !t.output(i, f64::NAN));
        assert!(shown(&t).is_empty());
        assert!(t.output(i, 7.0));
        assert_eq!((t.base(i), shown(&t)), (1.0, vec![i]));
        // 読み取り専用(メーター)は画面へ伝えるだけ
        assert!(!t.output(meter, 0.6));
        assert_eq!((t.base(meter), shown(&t)), (0.6, vec![meter]));
        // 変調中: 跳ね返った揺れは基準値にせず、それを超えて動いたら変調を掛け直す
        t.set_base(i, 0.5);
        t.set_offset(i, 0.1);
        assert!(!t.output(i, 0.6));
        assert!(t.output(i, 0.2));
        assert_eq!((t.base(i), taken(&t)), (0.2, vec![i]));
        // 状態の読み込みを待っている間は受け取らない
        t.set_waiting(true);
        assert!(!t.output(i, 0.9));
        assert_eq!(t.base(i), 0.2);
    }

    #[test]
    fn nothing_is_modulated_while_waiting_for_a_state_to_load() {
        let t = table();
        let i = t.index(9).unwrap();
        t.set_offset(i, 0.2);
        t.mark_audio(i);
        t.set_waiting(true);
        assert!(taken(&t).is_empty(), "前の状態の送り残しは捨てる");
        t.count_block();
        assert_eq!((t.value(i), t.settled(i, 0.6), t.blocks()), (0.5, 0.6, 1));
        assert!(!t.needs_base_in_state(i));
        t.reload(|_| 0.6);
        t.set_waiting(false);
        t.count_block();
        assert!((t.value(i) - 0.8).abs() < 1e-12);
        assert_eq!((taken(&t), t.blocks()), (vec![i], 0));
    }

    #[test]
    fn a_restart_keeps_the_modulated_ones_and_reads_the_rest() {
        let t = table();
        t.set_offset(t.index(9).unwrap(), 0.2);
        // 起動し直したとき、プラグインの 9 番は揺れた値のまま。2 番は 0.6 に変わっていて、7 番が増えた
        let n = ParamTable::new(
            vec![(2, false, 0.6), (7, true, 0.3), (9, true, 0.7)],
            Some(&t),
        );
        let i = n.index(9).unwrap();
        assert_eq!((n.base(i), n.value(i)), (0.5, 0.7));
        assert_eq!(n.base(n.index(2).unwrap()), 0.6);
        assert_eq!(n.base(n.index(7).unwrap()), 0.3);
        assert_eq!(taken(&n), vec![i]);
    }
}
