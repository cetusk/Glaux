//! 素材の波形の絵(ピーク)の計算と、その使い回し。
//!
//! タイムラインや音色エディタは、拡大・スクロールのたびに同じクリップの波形を何度も求める。
//! そのたびに WAV をデコードし直さないよう、次の順で済ませる:
//!
//! 1. 前に求めた結果([`CAPACITY`] 件まで。古いものから捨てる)
//! 2. 再生エンジンが読み込み済みの波形([`SampleBank::cached_sample`]。ファイルは読まない)
//! 3. WAV を読む

use glaux_core::{AssetId, Project};
use glaux_dsp::SampleData;
use glaux_engine::SampleBank;
use std::collections::{HashMap, VecDeque};
use std::hash::Hash;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

/// 覚えておく結果の数
const CAPACITY: usize = 256;

/// 素材のどこを絵にするか
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Span {
    All,
    /// 秒の範囲
    Secs(f64, f64),
    /// サンプル位置から `secs` 秒(クリップが参照している範囲)
    From {
        offset: u64,
        secs: f64,
    },
}

impl Span {
    /// 値が同じかどうかだけを見る形(浮動小数はビット列で)
    fn key(self) -> (u8, u64, u64) {
        match self {
            Span::All => (0, 0, 0),
            Span::Secs(a, b) => (1, a.to_bits(), b.to_bits()),
            Span::From { offset, secs } => (2, offset, secs.to_bits()),
        }
    }

    /// `n` フレームの波形の中の範囲
    fn frames(self, n: usize, sr: f64) -> std::ops::Range<usize> {
        let (from, to) = match self {
            Span::All => (0, n),
            Span::Secs(a, b) => ((a.max(0.0) * sr) as usize, (b.max(0.0) * sr) as usize),
            Span::From { offset, secs } => {
                let from = (offset as usize).min(n);
                (from, from.saturating_add((secs * sr) as usize))
            }
        };
        let from = from.min(n);
        from..to.min(n).max(from)
    }
}

/// 求めた波形の絵
#[derive(Debug)]
pub(crate) struct Peaks {
    /// 区切りごとの最小・最大
    pub peaks: Vec<(f32, f32)>,
    /// 素材全体の長さ(秒)
    pub secs: f64,
}

/// ファイルの中身が変わったら別のものとして扱う
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Key {
    path: PathBuf,
    size: u64,
    modified: Option<SystemTime>,
    span: (u8, u64, u64),
    buckets: usize,
}

/// 上限付きの置き場(先に入れたものから捨てる)
struct Fifo<K, V> {
    capacity: usize,
    map: HashMap<K, V>,
    order: VecDeque<K>,
}

impl<K: Clone + Eq + Hash, V: Clone> Fifo<K, V> {
    fn new(capacity: usize) -> Self {
        Fifo {
            capacity,
            map: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    fn get(&self, key: &K) -> Option<V> {
        self.map.get(key).cloned()
    }

    fn insert(&mut self, key: K, value: V) {
        if self.map.insert(key.clone(), value).is_none() {
            self.order.push_back(key);
        }
        while self.order.len() > self.capacity {
            if let Some(old) = self.order.pop_front() {
                self.map.remove(&old);
            }
        }
    }
}

static CACHE: Mutex<Option<Fifo<Key, Arc<Peaks>>>> = Mutex::new(None);

/// 素材の波形。再生エンジンが読み込み済みならそれを、無ければファイルを読む
pub(crate) fn sample(
    project: &Project,
    project_dir: &Path,
    asset: &AssetId,
) -> Result<Arc<SampleData>, String> {
    let path = asset_path(project, project_dir, asset)?;
    load(&path, || SampleBank::cached_sample(asset))
}

fn load(
    path: &Path,
    loaded: impl FnOnce() -> Option<Arc<SampleData>>,
) -> Result<Arc<SampleData>, String> {
    match loaded() {
        Some(d) => Ok(d),
        None => glaux_engine::load_wav_mono(path).map(Arc::new),
    }
}

fn asset_path(project: &Project, project_dir: &Path, asset: &AssetId) -> Result<PathBuf, String> {
    let meta = project
        .assets
        .get(asset)
        .ok_or_else(|| format!("アセットが見つかりません: {asset}"))?;
    Ok(project_dir.join(&meta.path))
}

/// 素材の `span` を `buckets` 個に分けた最小・最大
pub(crate) fn peaks(
    project: &Project,
    project_dir: &Path,
    asset: &AssetId,
    span: Span,
    buckets: usize,
) -> Result<Arc<Peaks>, String> {
    let path = asset_path(project, project_dir, asset)?;
    peaks_with(&path, span, buckets, || SampleBank::cached_sample(asset))
}

fn peaks_with(
    path: &Path,
    span: Span,
    buckets: usize,
    loaded: impl FnOnce() -> Option<Arc<SampleData>>,
) -> Result<Arc<Peaks>, String> {
    // 大きさ・更新時刻が分からないファイルは、変わっても気付けないので覚えない
    let key = std::fs::metadata(path).ok().map(|m| Key {
        path: path.to_path_buf(),
        size: m.len(),
        modified: m.modified().ok(),
        span: span.key(),
        buckets,
    });
    if let Some(key) = &key {
        let cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(hit) = cache.as_ref().and_then(|c| c.get(key)) {
            return Ok(hit);
        }
    }
    // 読み込みと計算はロックの外で
    let data = load(path, loaded)?;
    let sr = data.sample_rate.max(1.0) as f64;
    let range = span.frames(data.frames.len(), sr);
    let out = Arc::new(Peaks {
        peaks: glaux_engine::wave_peaks(&data.frames[range], buckets),
        secs: data.frames.len() as f64 / sr,
    });
    if let Some(key) = key {
        CACHE
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_or_insert_with(|| Fifo::new(CAPACITY))
            .insert(key, out.clone());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_wav(path: &Path, frames: usize, value: i16) {
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 1000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut w = hound::WavWriter::create(path, spec).unwrap();
        for _ in 0..frames {
            w.write_sample(value).unwrap();
        }
        w.finalize().unwrap();
    }

    #[test]
    fn the_second_request_does_not_touch_the_sample() {
        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("a.wav");
        write_wav(&wav, 1000, 16384);
        let first = peaks_with(&wav, Span::All, 10, || None).unwrap();
        assert_eq!(first.peaks.len(), 10);
        assert_eq!(first.secs, 1.0);
        let again = peaks_with(&wav, Span::All, 10, || panic!("読み直してはいけない")).unwrap();
        assert!(Arc::ptr_eq(&first, &again));
        // 範囲・細かさが違えば別のもの
        let part = peaks_with(&wav, Span::Secs(0.0, 0.5), 10, || None).unwrap();
        assert!(!Arc::ptr_eq(&first, &part));
        // ファイルが変わったら求め直す
        write_wav(&wav, 2000, 8192);
        let changed = peaks_with(&wav, Span::All, 10, || None).unwrap();
        assert_eq!(changed.secs, 2.0);
    }

    #[test]
    fn a_loaded_sample_is_used_without_reading_the_file() {
        // ファイルが無くても、エンジンが持っている波形で描ける
        let data = Arc::new(SampleData::mono(vec![0.25; 100], 100.0));
        let p = peaks_with(Path::new("無い.wav"), Span::All, 4, || Some(data.clone())).unwrap();
        assert_eq!(p.secs, 1.0);
        assert!(p.peaks.iter().all(|(lo, hi)| *lo == 0.25 && *hi == 0.25));
        assert!(peaks_with(Path::new("無い.wav"), Span::All, 4, || None).is_err());
    }

    #[test]
    fn spans_stay_inside_the_sample() {
        assert_eq!(Span::All.frames(100, 10.0), 0..100);
        assert_eq!(Span::Secs(-1.0, 2.0).frames(100, 10.0), 0..20);
        assert_eq!(Span::Secs(5.0, 2.0).frames(100, 10.0), 50..50);
        let from = |offset, secs| Span::From { offset, secs }.frames(100, 10.0);
        assert_eq!(from(30, 2.0), 30..50);
        assert_eq!(from(500, 2.0), 100..100);
        assert_eq!(from(30, 1e300), 30..100);
    }

    #[test]
    fn the_cache_forgets_the_oldest_first() {
        let mut c = Fifo::new(3);
        for i in 0..5 {
            c.insert(i, i * 10);
        }
        c.insert(4, 41);
        assert_eq!((c.map.len(), c.order.len()), (3, 3));
        assert_eq!(
            [c.get(&1), c.get(&2), c.get(&4)],
            [None, Some(20), Some(41)]
        );
    }
}
