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
pub(crate) enum Span<'a> {
    All,
    /// 秒の範囲
    Secs(f64, f64),
    /// サンプル位置から `secs` 秒(クリップが参照している範囲)
    From {
        offset: u64,
        secs: f64,
    },
    /// 区切りの境目の素材の位置(サンプル。区切りの数 + 1 個)。ワープしたクリップ用で、間隔は揃っていない。
    /// 逆再生なら減っていく
    Edges(&'a [f64]),
}

impl Span<'_> {
    /// 値が同じかどうかだけを見る形(浮動小数はビット列で)
    fn key(self) -> (u8, u64, u64) {
        match self {
            Span::All => (0, 0, 0),
            Span::Secs(a, b) => (1, a.to_bits(), b.to_bits()),
            Span::From { offset, secs } => (2, offset, secs.to_bits()),
            Span::Edges(edges) => {
                use std::hash::Hasher;
                let mut h = std::collections::hash_map::DefaultHasher::new();
                edges.iter().for_each(|e| e.to_bits().hash(&mut h));
                (3, h.finish(), edges.len() as u64)
            }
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
            // 範囲ではなく境目ごとに見る([`edge_peaks`])
            Span::Edges(_) => (0, 0),
        };
        let from = from.min(n);
        from..to.min(n).max(from)
    }

    /// `buckets` 個のうち、素材のある所(`len` フレーム)が占める数。クリップが素材の終わりより長いとき、
    /// 波形を引き伸ばさず後ろを無音にするため
    fn filled(self, len: usize, sr: f64, buckets: usize) -> usize {
        let Span::From { secs, .. } = self else {
            return buckets;
        };
        let want = secs * sr;
        // 長さの丸め(1 フレーム未満〜数フレーム)では分けない
        if len == 0 || want <= len as f64 + 2.0 {
            return buckets;
        }
        ((len as f64 / want * buckets as f64).round() as usize).clamp(1, buckets)
    }
}

/// 境目ごとの最小・最大(素材の外は 0)
fn edge_peaks(frames: &[f32], edges: &[f64]) -> Vec<(f32, f32)> {
    let n = frames.len();
    edges
        .windows(2)
        .map(|e| {
            let (lo, hi) = (e[0].min(e[1]), e[0].max(e[1]));
            if hi <= 0.0 || lo >= n as f64 {
                return (0.0, 0.0);
            }
            let from = (lo.max(0.0) as usize).min(n - 1);
            let to = (hi.ceil() as usize).clamp(from + 1, n);
            frames[from..to]
                .iter()
                .fold((f32::MAX, f32::MIN), |(a, b), &v| (a.min(v), b.max(v)))
        })
        .collect()
}

/// 波形の見せ方(クリップの設定)
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Shape {
    /// 音量(dB)。掛けた後の大きさにする(1.0 を超えてもそのまま返す)
    pub gain_db: f32,
    /// 逆再生。左右を裏返す
    pub reverse: bool,
    /// 音程のずらし(半音)。長さは変わらないので絵の形には効かないが、設定が違えば別のものとして覚える
    pub pitch_semitones: f32,
}

impl Shape {
    fn key(self) -> (u32, bool, u32) {
        (
            self.gain_db.to_bits(),
            self.reverse,
            self.pitch_semitones.to_bits(),
        )
    }

    fn apply(self, peaks: &[(f32, f32)]) -> Vec<(f32, f32)> {
        let gain = 10f32.powf(self.gain_db / 20.0);
        let mut out: Vec<(f32, f32)> = peaks.iter().map(|(a, b)| (a * gain, b * gain)).collect();
        if self.reverse {
            out.reverse();
        }
        out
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
    /// 音量・逆再生・音程のずらし
    shape: (u32, bool, u32),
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

/// 素材の `span` を `buckets` 個に分けた最小・最大(`shape` の音量と向きで)
pub(crate) fn peaks(
    project: &Project,
    project_dir: &Path,
    asset: &AssetId,
    span: Span,
    shape: Shape,
    buckets: usize,
) -> Result<Arc<Peaks>, String> {
    let path = asset_path(project, project_dir, asset)?;
    peaks_with(&path, span, shape, buckets, || {
        SampleBank::cached_sample(asset)
    })
}

fn peaks_with(
    path: &Path,
    span: Span,
    shape: Shape,
    buckets: usize,
    loaded: impl FnOnce() -> Option<Arc<SampleData>>,
) -> Result<Arc<Peaks>, String> {
    // 大きさ・更新時刻が分からないファイルは、変わっても気付けないので覚えない
    let key = std::fs::metadata(path).ok().map(|m| Key {
        path: path.to_path_buf(),
        size: m.len(),
        modified: m.modified().ok(),
        span: span.key(),
        shape: shape.key(),
        buckets,
    });
    if let Some(key) = &key {
        let cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(hit) = cache.as_ref().and_then(|c| c.get(key)) {
            return Ok(hit);
        }
    }
    // 読み込みと計算はロックの外で
    let out = if shape == Shape::default() {
        let data = load(path, loaded)?;
        let sr = data.sample_rate.max(1.0) as f64;
        let peaks = if let Span::Edges(edges) = span {
            edge_peaks(&data.frames, edges)
        } else {
            let range = span.frames(data.frames.len(), sr);
            let filled = span.filled(range.len(), sr, buckets);
            let mut peaks = glaux_engine::wave_peaks(&data.frames[range], filled);
            if !peaks.is_empty() {
                peaks.resize(buckets, (0.0, 0.0));
            }
            peaks
        };
        Arc::new(Peaks {
            peaks,
            secs: data.frames.len() as f64 / sr,
        })
    } else {
        // 音量・向きは、素のままの絵(これも覚えておく)から作る。設定を変えるたびに素材を読み直さない
        let plain = peaks_with(path, span, Shape::default(), buckets, loaded)?;
        Arc::new(Peaks {
            peaks: shape.apply(&plain.peaks),
            secs: plain.secs,
        })
    };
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
        let plain = Shape::default();
        let first = peaks_with(&wav, Span::All, plain, 10, || None).unwrap();
        assert_eq!(first.peaks.len(), 10);
        assert_eq!(first.secs, 1.0);
        let again = peaks_with(&wav, Span::All, plain, 10, || {
            panic!("読み直してはいけない")
        })
        .unwrap();
        assert!(Arc::ptr_eq(&first, &again));
        // 範囲・細かさが違えば別のもの
        let part = peaks_with(&wav, Span::Secs(0.0, 0.5), plain, 10, || None).unwrap();
        assert!(!Arc::ptr_eq(&first, &part));
        // ファイルが変わったら求め直す
        write_wav(&wav, 2000, 8192);
        let changed = peaks_with(&wav, Span::All, plain, 10, || None).unwrap();
        assert_eq!(changed.secs, 2.0);
    }

    #[test]
    fn gain_and_reverse_make_their_own_picture_without_rereading() {
        // だんだん大きくなる波形(0 → 1)
        let ramp: Vec<f32> = (0..1000).map(|i| i as f32 / 1000.0).collect();
        let data = Arc::new(SampleData::mono(ramp, 1000.0));
        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("ramp.wav");
        write_wav(&wav, 1000, 1); // 覚えるにはファイルが要る(中身は渡した波形を使う)
        let get = |shape| peaks_with(&wav, Span::All, shape, 10, || Some(data.clone())).unwrap();
        let plain = get(Shape::default());
        let reversed = get(Shape {
            reverse: true,
            ..Default::default()
        });
        let mut want = plain.peaks.clone();
        want.reverse();
        assert_eq!(reversed.peaks, want, "逆再生は左右が裏返る");
        // +6.02 dB は 2 倍。1.0 を超えても切らない(画面が警告の色で見せる)
        let loud = Shape {
            gain_db: 20.0 * 2f32.log10(),
            ..Default::default()
        };
        assert!((get(loud).peaks[9].1 - plain.peaks[9].1 * 2.0).abs() < 1e-4);
        assert!(get(loud).peaks[9].1 > 1.5);
        // 設定ごとに別に覚え、素の絵があれば素材は読まない
        let pitched = Shape {
            pitch_semitones: 3.0,
            ..Default::default()
        };
        let p = peaks_with(&wav, Span::All, pitched, 10, || {
            panic!("読み直してはいけない")
        })
        .unwrap();
        assert!(!Arc::ptr_eq(&p, &plain));
        assert!(Arc::ptr_eq(&p, &get(pitched)));
        assert_eq!(p.peaks, plain.peaks);
    }

    #[test]
    fn a_span_past_the_end_is_silent_there() {
        // 1 秒の素材を 2 秒のクリップに: 前半だけに波形、逆再生なら後半だけ
        let data = Arc::new(SampleData::mono(vec![0.5; 100], 100.0));
        let span = Span::From {
            offset: 0,
            secs: 2.0,
        };
        let get = |reverse| {
            let shape = Shape {
                reverse,
                ..Default::default()
            };
            peaks_with(Path::new("無い.wav"), span, shape, 8, || {
                Some(data.clone())
            })
            .unwrap()
            .peaks
            .iter()
            .map(|p| p.1 > 0.0)
            .collect::<Vec<_>>()
        };
        let (on, off) = ([true; 4], [false; 4]);
        assert_eq!(get(false), [on, off].concat());
        assert_eq!(get(true), [off, on].concat());
    }

    #[test]
    fn warped_edges_are_drawn_where_they_sound() {
        // 100 点の素材の 50〜60 だけが大きい。境目は前半を詰め、後ろは素材の外まで
        let mut x = vec![0.1; 100];
        x[50..60].fill(0.9);
        let data = Arc::new(SampleData::mono(x, 100.0));
        let get = |edges: &[f64]| {
            peaks_with(
                Path::new("無い.wav"),
                Span::Edges(edges),
                Shape::default(),
                edges.len() - 1,
                || Some(data.clone()),
            )
            .unwrap()
            .peaks
            .iter()
            .map(|p| p.1)
            .collect::<Vec<_>>()
        };
        assert_eq!(
            get(&[-20.0, -10.0, 50.0, 60.0, 90.0, 150.0]),
            [0.0, 0.1, 0.9, 0.1, 0.1]
        );
        assert_eq!(get(&[120.0, 110.0, 60.0, 50.0]), [0.0, 0.1, 0.9]);
    }

    #[test]
    fn a_loaded_sample_is_used_without_reading_the_file() {
        // ファイルが無くても、エンジンが持っている波形で描ける
        let data = Arc::new(SampleData::mono(vec![0.25; 100], 100.0));
        let plain = Shape::default();
        let p = peaks_with(Path::new("無い.wav"), Span::All, plain, 4, || {
            Some(data.clone())
        })
        .unwrap();
        assert_eq!(p.secs, 1.0);
        assert!(p.peaks.iter().all(|(lo, hi)| *lo == 0.25 && *hi == 0.25));
        assert!(peaks_with(Path::new("無い.wav"), Span::All, plain, 4, || None).is_err());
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
