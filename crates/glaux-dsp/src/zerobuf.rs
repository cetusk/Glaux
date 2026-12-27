//! 0 で始まる大きなバッファ。1 つの大きな領域から切り出して配る。
//!
//! 大きな領域は OS が「0 のページ」をまとめて予約するだけなので、触るまで実メモリにならない。
//! 小さな `Vec` を 1 つずつ確保すると、Windows では確保した時点で 0 が書き込まれて全部が実メモリになる
//! (1 つが 1MB 未満のとき。再生用のレンダラ 1 体で約 75MB が、使わないエフェクトの分まで実体化していた)。
//!
//! 切り出した分は互いに重ならず、領域は最後の 1 つが無くなったときにまとめて解放する。
//! 解放はオーディオスレッドで起こさないこと(持ち主のレンダラごと、外のスレッドで捨てる)。

use std::ops::{Deref, DerefMut};
use std::ptr::NonNull;
use std::sync::Arc;

/// 切り出しの区切り(サンプル。1 ページ = 4KB。隣のバッファに触れても巻き込まれないように)
const ALIGN: usize = 1024;

/// 切り出し元の領域
struct Slab {
    ptr: NonNull<[f32]>,
}

// SAFETY: `ptr` は `Box<[f32]>` を分解したもので、この型だけが解放する。中身へは重ならない
// `ZeroBuf` を通してしか触れないので、`Box<[f32]>` と同じくスレッドをまたいで渡せる
unsafe impl Send for Slab {}
unsafe impl Sync for Slab {}

impl Drop for Slab {
    fn drop(&mut self) {
        // SAFETY: `ZeroPool::new` で `Box::into_raw` したものを、最後の持ち主が 1 回だけ戻す
        drop(unsafe { Box::from_raw(self.ptr.as_ptr()) });
    }
}

/// 領域からバッファを順に切り出す
pub struct ZeroPool {
    slab: Arc<Slab>,
    len: usize,
    used: usize,
}

impl ZeroPool {
    /// `total` サンプル分の領域を用意する(切り出す長さは [`Self::size_of`] で足し合わせておく)
    pub fn new(total: usize) -> Self {
        let raw = Box::into_raw(vec![0.0f32; total].into_boxed_slice());
        // SAFETY: `Box::into_raw` は null を返さない
        let ptr = unsafe { NonNull::new_unchecked(raw) };
        ZeroPool {
            slab: Arc::new(Slab { ptr }),
            len: total,
            used: 0,
        }
    }

    /// 長さ `len` のバッファ 1 つが領域の中で占める長さ
    pub fn size_of(len: usize) -> usize {
        len.div_ceil(ALIGN) * ALIGN
    }

    /// 長さ `len` のバッファを切り出す。残りが足りなければ別に確保する
    pub fn take(&mut self, len: usize) -> ZeroBuf {
        if len == 0 {
            return ZeroBuf::default();
        }
        if self.used + len > self.len {
            return ZeroBuf::new(len);
        }
        // SAFETY: `used + len <= self.len` なので領域の中を指す
        let ptr =
            unsafe { NonNull::new_unchecked(self.slab.ptr.as_ptr().cast::<f32>().add(self.used)) };
        self.used += Self::size_of(len);
        ZeroBuf {
            ptr,
            len,
            _owner: Some(self.slab.clone()),
        }
    }
}

/// 0 で始まる固定長のバッファ(`Box<[f32]>` と同じように使う)
pub struct ZeroBuf {
    ptr: NonNull<f32>,
    len: usize,
    /// 領域の持ち主(空のバッファは持たない)
    _owner: Option<Arc<Slab>>,
}

// SAFETY: 指す範囲はこの値だけのもの(`ZeroPool::take` が重ならないように切り出す)なので、
// `Box<[f32]>` と同じ扱いでよい
unsafe impl Send for ZeroBuf {}
unsafe impl Sync for ZeroBuf {}

impl Default for ZeroBuf {
    fn default() -> Self {
        ZeroBuf {
            ptr: NonNull::dangling(),
            len: 0,
            _owner: None,
        }
    }
}

impl ZeroBuf {
    /// 1 つだけで確保する
    pub fn new(len: usize) -> Self {
        ZeroPool::new(len).take(len)
    }
}

impl Deref for ZeroBuf {
    type Target = [f32];

    #[inline]
    fn deref(&self) -> &[f32] {
        // SAFETY: `ptr` から `len` 個は初期化済みで、この値だけが持つ(空なら dangling でよい)
        unsafe { std::slice::from_raw_parts(self.ptr.as_ptr(), self.len) }
    }
}

impl DerefMut for ZeroBuf {
    #[inline]
    fn deref_mut(&mut self) -> &mut [f32] {
        // SAFETY: 同上。`&mut self` なので重なる参照は無い
        unsafe { std::slice::from_raw_parts_mut(self.ptr.as_ptr(), self.len) }
    }
}

impl std::fmt::Debug for ZeroBuf {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ZeroBuf({})", self.len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buffers_start_at_zero_do_not_overlap_and_outlive_the_pool() {
        let lens = [5usize, 0, ALIGN, ALIGN + 1, 3];
        let mut pool = ZeroPool::new(lens.iter().map(|l| ZeroPool::size_of(*l)).sum());
        let mut bufs: Vec<ZeroBuf> = lens.iter().map(|l| pool.take(*l)).collect();
        drop(pool);
        for (k, b) in bufs.iter_mut().enumerate() {
            assert_eq!(b.len(), lens[k]);
            assert!(b.iter().all(|v| *v == 0.0), "{k}: 0 で始まる");
            b.fill(k as f32 + 1.0);
        }
        let last = bufs.pop().expect("5 つ");
        for (k, b) in bufs.iter().enumerate() {
            assert!(b.iter().all(|v| *v == k as f32 + 1.0), "{k}: 重ならない");
        }
        drop(bufs);
        assert!(last.iter().all(|v| *v == 5.0), "ほかを捨てても残る");
    }

    #[test]
    fn running_out_of_the_pool_allocates_separately() {
        let mut pool = ZeroPool::new(ALIGN);
        let a = pool.take(10);
        let mut b = pool.take(ALIGN);
        b.fill(1.0);
        assert_eq!((a.len(), b.len()), (10, ALIGN));
        assert!(a.iter().all(|v| *v == 0.0));
    }
}
