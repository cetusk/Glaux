//! 曲全体のステレオの音を「小節 × 小節の中の位置 × 音の高さ」に折り畳み、音色の名前に頼らない手がかり
//! (拍に張り付いた音量の変調・ステレオの位置・セクションごとの出入り・ループの繰り返し)で、
//! 起こした音符を決め直してトラックへ振り分ける(曲から起こす機能の試作。調査文書 13.26 節)。
//!
//! 入力は曲全体の音(と、左右の差)だけ。分離ツールの音も、楽器の名前も使わない。
//!
//! 処理は `proofs/GlauxTheory/TensorFold.lean` で証明した 5 つの定理に対応する:
//!
//! | 定理 | 中身 | 対応する処理 |
//! |---|---|---|
//! | 1.1 | 折り畳みは往復で元に戻り、エネルギーの和が変わらない | [`fold_index`]・[`unfold_index`]・[`BarPhaseTensor::fold`] |
//! | 1.2 | 拍に張り付いた共通のゲインは、比の中央値で厳密に求まり、割れば変動が消える | [`estimate_beat_pump`]・[`depump`] |
//! | 1.3 | トラックを足したセクションとの差は、足したトラックそのもの | [`SectionTomography`] |
//! | 1.4 | 左右のパワーの比は、時変フィルタによらずパンだけで決まる | [`Cross::pan`] |
//! | 1.5 | 過半数の小節で同じ値なら、中央値はほかの小節の値によらずその値 | [`median`] |
//!
//! 定理は仮定した模型の中での性質で、実際の音では近似にしかならない:
//! - 1.2 は、ゲインがどの帯域・どの小節でも同じで、元の音が伸ばしている間は一定、という仮定。実際には減衰する音が混ざるので、
//!   中央値を取り、拍ごとの効き具合([`BeatPumpProfile::amount`])を別に測る
//! - 1.3 は、パワーが足し算になるという仮定。複素数の振幅では厳密だが、パワーでは位相が無関係なときの平均でしか成り立たない
//! - 1.4 は、そのセルで鳴る音源が 1 つで、左右の違いがゲインだけという仮定。位相を変えて広げる音は [`Cross::coherence`] で見る
//!
//! オフライン処理(UI・MCP のスレッドで呼ぶ)。

use crate::budget;
use crate::notefit::Note;
use rustfft::{num_complex::Complex, FftPlanner};

/// 同時に使うスレッドの上限
const THREADS: usize = 8;
/// 0 での割り算を避ける値
const EPS: f32 = 1e-12;

// ---- 定理 1.1: 折り畳み ---------------------------------------------------

/// 時刻の番号を (小節, 小節の中の位置) に折り畳む(定理 1.1 の `fold`)
pub fn fold_index(t: usize, slots: usize) -> (usize, usize) {
    (t / slots, t % slots)
}

/// (小節, 小節の中の位置) を時刻の番号に戻す(定理 1.1 の `unfold`)
pub fn unfold_index(bar: usize, slot: usize, slots: usize) -> usize {
    bar * slots + slot
}

// ---- 定理 1.5: 中央値 -----------------------------------------------------

/// 中央値 `sorted[M / 2]`(個数が偶数なら上側。定理 1.5 の `median`)。空なら 0
pub fn median(v: &mut [f32]) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    let k = v.len() / 2;
    *v.select_nth_unstable_by(k, f32::total_cmp).1
}

// ---- 定理 1.4: ステレオの位置 ----------------------------------------------

/// Mid = (L + R) / 2 と Side = (L − R) / 2 から左右へ戻す(定理 1.4)。Side が無ければ左右は同じ
pub fn left_right(mid: &[f32], side: Option<&[f32]>) -> (Vec<f32>, Vec<f32>) {
    let at = |i: usize| side.and_then(|s| s.get(i)).copied().unwrap_or(0.0);
    mid.iter()
        .enumerate()
        .map(|(i, m)| (m + at(i), m - at(i)))
        .unzip()
}

/// 左右のパワーと、左右の積(クロススペクトル)の平均
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Cross {
    /// |L|²
    pub ll: f32,
    /// |R|²
    pub rr: f32,
    /// L・conj(R) の実部
    pub re: f32,
    /// L・conj(R) の虚部
    pub im: f32,
}

impl Cross {
    pub fn add(&mut self, o: &Cross, w: f32) {
        self.ll += o.ll * w;
        self.rr += o.rr * w;
        self.re += o.re * w;
        self.im += o.im * w;
    }

    /// (|L|² + |R|²) / 2
    pub fn power(&self) -> f32 {
        0.5 * (self.ll + self.rr)
    }

    /// 左右の位置(+1 = 左だけ、−1 = 右だけ)。単一の音源なら、時変フィルタによらずパンだけで決まる(定理 1.4)
    pub fn pan(&self) -> f32 {
        (self.ll - self.rr) / (self.ll + self.rr + EPS)
    }

    /// 左右の揃い具合(1 = 同じ波形のゲイン違い、0 = 無関係)。1 つのフレームの 1 つのビンではいつも 1 なので、
    /// 時間と周波数で足し合わせてから求める
    pub fn coherence(&self) -> f32 {
        ((self.re * self.re + self.im * self.im).sqrt() / ((self.ll * self.rr).sqrt() + EPS))
            .min(1.0)
    }

    /// 広がり(全体のうち Side のパワーの割合。0 = 中央だけ、0.5 = 左右が無関係か片側だけ、1 = 逆相)
    pub fn width(&self) -> f32 {
        let sum = self.ll + self.rr;
        (0.5 * (sum - 2.0 * self.re) / (sum + EPS)).clamp(0.0, 1.0)
    }
}

/// 折り畳みの設定
#[derive(Clone, Copy, Debug)]
pub struct TensorOptions {
    /// 1 拍を分ける数(4 なら 4 拍子で 1 小節 16)
    pub slots_per_beat: usize,
    /// 拍の中の変調を測るときの、1 拍を分ける数
    pub pump_slots_per_beat: usize,
    /// 半音あたりの刻み
    pub bins_per_semi: usize,
    /// 音の高さの範囲(MIDI)
    pub lo: u8,
    pub hi: u8,
}

impl Default for TensorOptions {
    fn default() -> Self {
        TensorOptions {
            slots_per_beat: 4,
            pump_slots_per_beat: 24,
            bins_per_semi: 2,
            lo: 24,
            hi: 108,
        }
    }
}

/// STFT の刻み(秒)
const HOP_SECS: f64 = 0.01;
/// これより低い音は長い窓(約 170ms)、高い音は短い窓(約 85ms)で見る。低い音は半音の間が狭く、高い音は時間の細かさが要る
const LONG_BELOW_MIDI: f32 = 55.0;

/// 音の高さの格子に並べた、ステレオの STFT(フレーム × 刻み)
pub struct StereoSpectrum {
    pub hop: f64,
    pub bins: usize,
    pub frames: usize,
    lo: u8,
    bins_per_semi: usize,
    cells: Vec<Cross>,
}

impl StereoSpectrum {
    /// `mid`(と `side`)から左右を戻して STFT を求める。`tuning_cents` だけずらした音の高さに刻みを合わせる
    pub fn new(
        mid: &[f32],
        side: Option<&[f32]>,
        sr: f32,
        tuning_cents: f64,
        opts: &TensorOptions,
    ) -> StereoSpectrum {
        let (left, right) = left_right(mid, side);
        let hop_n = ((sr as f64 * HOP_SECS) as usize).max(1);
        let frames = mid.len().div_ceil(hop_n);
        let bps = opts.bins_per_semi.max(1);
        let bins = opts.hi.saturating_sub(opts.lo) as usize * bps + 1;
        let long = ((sr as f64 * 0.17) as usize).next_power_of_two();
        let split = (((LONG_BELOW_MIDI - opts.lo as f32).max(0.0) * bps as f32) as usize).min(bins);
        let mut cells = vec![Cross::default(); frames * bins];
        for (n, range) in [(long, 0..split), (long / 2, split..bins)] {
            if range.is_empty() {
                continue;
            }
            let part = cross_spectrum(&left, &right, sr, n, hop_n, range.clone(), |b| {
                let m = opts.lo as f64 + b / bps as f64 + tuning_cents / 100.0;
                440.0 * 2f64.powf((m - 69.0) / 12.0)
            });
            let w = range.len();
            for (t, row) in part.chunks(w).enumerate().take(frames) {
                cells[t * bins + range.start..t * bins + range.end].copy_from_slice(row);
            }
        }
        StereoSpectrum {
            hop: hop_n as f64 / sr as f64,
            bins,
            frames,
            lo: opts.lo,
            bins_per_semi: bps,
            cells,
        }
    }

    pub fn row(&self, frame: usize) -> &[Cross] {
        &self.cells[frame * self.bins..(frame + 1) * self.bins]
    }

    /// 時刻のフレーム
    pub fn frame(&self, t: f64) -> usize {
        ((t / self.hop).round().max(0.0) as usize).min(self.frames.saturating_sub(1))
    }

    /// 音の高さ(MIDI、小数)の刻みの番号
    pub fn bin(&self, midi: f32) -> Option<usize> {
        let b = ((midi - self.lo as f32) * self.bins_per_semi as f32).round();
        (b >= 0.0 && (b as usize) < self.bins).then_some(b as usize)
    }

    /// 刻みの音の高さ(MIDI)
    pub fn midi(&self, bin: usize) -> f32 {
        self.lo as f32 + bin as f32 / self.bins_per_semi as f32
    }
}

/// 左右の STFT を、`range` の刻みごとのクロススペクトルにまとめる(フレーム × 刻み)。
/// 左を実部・右を虚部に入れた 1 回の FFT から両方を取り出す
fn cross_spectrum(
    left: &[f32],
    right: &[f32],
    sr: f32,
    n: usize,
    hop_n: usize,
    range: std::ops::Range<usize>,
    center: impl Fn(f64) -> f64,
) -> Vec<Cross> {
    let frames = left.len().div_ceil(hop_n);
    let fft = FftPlanner::<f32>::new().plan_fft_forward(n);
    let hann: Vec<f32> = (0..n)
        .map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / n as f32).cos())
        .collect();
    let norm = 1.0 / hann.iter().sum::<f32>();
    let bin_hz = sr as f64 / n as f64;
    // 刻みごとの、足し合わせる FFT の番号と重み(範囲が空なら近くの 2 つの間を補う)
    let parts: Vec<Vec<(usize, f32)>> = range
        .map(|b| {
            let lo = (center(b as f64 - 0.5) / bin_hz).ceil() as usize;
            let hi = (center(b as f64 + 0.5) / bin_hz).floor() as usize;
            if hi >= lo {
                (lo..=hi).map(|k| (k, 1.0)).collect()
            } else {
                let fk = center(b as f64) / bin_hz;
                let k = fk.floor();
                let w = (fk - k) as f32;
                vec![(k as usize, 1.0 - w), (k as usize + 1, w)]
            }
        })
        .collect();
    budget::par_ranges(frames, THREADS, |r| {
        let mut buf = vec![Complex::new(0.0f32, 0.0); n];
        let mut out = Vec::with_capacity(r.len() * parts.len());
        for t in r {
            let first = (t * hop_n) as isize - (n / 2) as isize;
            for (i, c) in buf.iter_mut().enumerate() {
                let k = first + i as isize;
                *c = if k >= 0 && (k as usize) < left.len() {
                    let w = hann[i] * norm;
                    Complex::new(left[k as usize] * w, right[k as usize] * w)
                } else {
                    Complex::new(0.0, 0.0)
                };
            }
            fft.process(&mut buf);
            out.extend(parts.iter().map(|p| {
                let mut c = Cross::default();
                for &(k, w) in p.iter().filter(|x| x.0 > 0 && x.0 < n / 2) {
                    let (a, b) = (buf[k], buf[n - k].conj());
                    let l = (a + b) * 0.5;
                    let d = (a - b) * 0.5;
                    let r = Complex::new(d.im, -d.re);
                    let x = l * r.conj();
                    c.add(
                        &Cross {
                            ll: l.norm_sqr(),
                            rr: r.norm_sqr(),
                            re: x.re,
                            im: x.im,
                        },
                        w,
                    );
                }
                c
            }));
        }
        out
    })
    .concat()
}

// ---- 小節の格子 -----------------------------------------------------------

/// 小節の格子(テンポが動いても、小節ごとに伸び縮みさせて位置を揃える)
#[derive(Clone, Debug)]
pub struct BarGrid {
    /// 小節の (頭, 終わり)(秒)
    pub bars: Vec<(f64, f64)>,
    pub beats_per_bar: usize,
}

impl BarGrid {
    /// 小節頭の並びから作る。小節頭が 2 つ未満なら、拍を `beats_per_bar` 個ずつまとめる
    pub fn new(beats: &[f64], downbeats: &[f64], beats_per_bar: usize) -> BarGrid {
        let bpb = beats_per_bar.max(1);
        let heads: Vec<f64> = if downbeats.len() >= 2 {
            downbeats.to_vec()
        } else {
            beats.iter().copied().step_by(bpb).collect()
        };
        let mut bars: Vec<(f64, f64)> = heads
            .windows(2)
            .filter(|w| w[1] > w[0] + 1e-3)
            .map(|w| (w[0], w[1]))
            .collect();
        if let Some(&(a, b)) = bars.last() {
            bars.push((b, b + (b - a)));
        }
        BarGrid {
            bars,
            beats_per_bar: bpb,
        }
    }

    /// 時刻の (小節, 小節の中の位置 0〜1)。格子の外なら None
    pub fn locate(&self, t: f64) -> Option<(usize, f64)> {
        let m = self.bars.partition_point(|b| b.0 <= t).checked_sub(1)?;
        let (a, b) = self.bars[m];
        (t < b).then(|| (m, (t - a) / (b - a)))
    }

    /// 時刻の (小節, 位置の番号)。`slots` は 1 小節を分ける数。いちばん近い位置へ丸める(小節の終わり際は次の小節の頭)
    pub fn slot(&self, t: f64, slots: usize) -> Option<(usize, usize)> {
        let (m, x) = self.locate(t)?;
        let (m, s) = fold_index(
            unfold_index(m, (x * slots as f64).round() as usize, slots),
            slots,
        );
        (m < self.bars.len()).then_some((m, s))
    }

    /// (小節, 小節の中の位置 0〜1) の時刻
    pub fn time(&self, bar: usize, x: f64) -> f64 {
        let (a, b) = self.bars[bar];
        a + (b - a) * x
    }
}

// ---- 折り畳んだテンソル ---------------------------------------------------

/// テンソルのセル
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Cell {
    pub power: f32,
    pub pan: f32,
    pub coherence: f32,
}

/// 小節 × 小節の中の位置 × 音の高さ に折り畳んだテンソル
#[derive(Clone, Debug)]
pub struct BarPhaseTensor {
    pub bars: usize,
    pub slots: usize,
    pub bins: usize,
    pub beats_per_bar: usize,
    /// 刻み 0 の音の高さ(MIDI)と、半音あたりの刻み
    pub lo: u8,
    pub bins_per_semi: usize,
    cells: Vec<Cell>,
}

impl BarPhaseTensor {
    /// スペクトログラムを小節の格子に折り畳む(1 拍を `slots_per_beat` に分け、その間のフレームを平均する)
    pub fn fold(spec: &StereoSpectrum, grid: &BarGrid, slots_per_beat: usize) -> BarPhaseTensor {
        let slots = grid.beats_per_bar * slots_per_beat.max(1);
        let bars = grid.bars.len();
        let bins = spec.bins;
        let rows = budget::par_map(bars * slots, THREADS, |i| {
            let (m, s) = fold_index(i, slots);
            let mut acc = vec![Cross::default(); bins];
            if spec.frames == 0 {
                return acc;
            }
            let edge = |x: usize| {
                (grid.time(m, x as f64 / slots as f64) / spec.hop)
                    .round()
                    .max(0.0) as usize
            };
            let (a, b) = (edge(s), edge(s + 1).max(edge(s) + 1));
            // 曲の終わりを越えた位置は無音のまま
            let n = b - a;
            for t in a..b.min(spec.frames) {
                for (x, c) in acc.iter_mut().zip(spec.row(t)) {
                    x.add(c, 1.0 / n as f32);
                }
            }
            acc
        });
        let cells = rows
            .iter()
            .flatten()
            .map(|c| Cell {
                power: c.power(),
                pan: c.pan(),
                coherence: c.coherence(),
            })
            .collect();
        BarPhaseTensor {
            bars,
            slots,
            bins,
            beats_per_bar: grid.beats_per_bar,
            lo: spec.lo,
            bins_per_semi: spec.bins_per_semi,
            cells,
        }
    }

    /// 値を直に渡して作る(試験と、ほかの観測から作るとき)。`f(小節, 位置, 刻み)`
    pub fn from_fn(
        bars: usize,
        slots: usize,
        bins: usize,
        beats_per_bar: usize,
        opts: &TensorOptions,
        f: impl Fn(usize, usize, usize) -> Cell,
    ) -> BarPhaseTensor {
        let mut cells = Vec::with_capacity(bars * slots * bins);
        for m in 0..bars {
            for s in 0..slots {
                cells.extend((0..bins).map(|b| f(m, s, b)));
            }
        }
        BarPhaseTensor {
            bars,
            slots,
            bins,
            beats_per_bar,
            lo: opts.lo,
            bins_per_semi: opts.bins_per_semi,
            cells,
        }
    }

    pub fn row(&self, bar: usize, slot: usize) -> &[Cell] {
        let i = unfold_index(bar, slot, self.slots) * self.bins;
        &self.cells[i..i + self.bins]
    }

    pub fn cell(&self, bar: usize, slot: usize, bin: usize) -> &Cell {
        &self.row(bar, slot)[bin]
    }

    fn bin_of(&self, midi: f32) -> usize {
        (((midi - self.lo as f32).max(0.0) * self.bins_per_semi as f32) as usize).min(self.bins)
    }

    fn slots_per_beat(&self) -> usize {
        (self.slots / self.beats_per_bar.max(1)).max(1)
    }

    fn max_power(&self) -> f32 {
        self.cells.iter().map(|c| c.power).fold(0.0, f32::max)
    }
}

// ---- 定理 1.2: 拍に張り付いた共通の変調 -------------------------------------

/// 変調を測る音の高さの下限(MIDI)。キックそのものが混ざる低い帯域は見ない
const PUMP_LO_MIDI: f32 = 52.0;
/// 補正の上限(dB)。谷の底の雑音を持ち上げすぎない
const PUMP_MAX_DB: f32 = 12.0;
/// 変調とみなす深さの下限(dB)。STFT の窓と拍のずれで、変調の無い音でも 1dB ほどは揺れて見える
const PUMP_MIN_DB: f32 = 2.0;

/// 変調を測るセルの大きさの下限(曲の中の最大に対するパワーの比)
const PUMP_FLOOR: f32 = 1e-5;
/// 鳴り続けているとみなす、基準の位置に対するパワーの下限(−20dB。補正の上限より深い谷は、音が切れたとみなす)
const HELD: f32 = 0.01;

/// 拍の中の位置に張り付いた、帯域に共通のゲイン(サイドチェイン・音量のポンピング)
#[derive(Clone, Debug, Default)]
pub struct BeatPumpProfile {
    /// 拍の中の位置ごとのゲイン(パワー。拍の後ろの、戻った所を 1 にする)
    pub gain: Vec<f32>,
    /// 深さ(dB)
    pub depth_db: f32,
    /// 拍ごと(小節 × 拍)の効き具合(0 = 変調なし、1 = `gain` のとおり)
    pub amount: Vec<f32>,
    pub beats_per_bar: usize,
    /// サイドチェインの形(拍の前半で沈み、後ろで戻る)で、深さが十分か。false なら補正しない
    pub significant: bool,
}

impl BeatPumpProfile {
    /// 拍ごとの効き具合が半分を超える拍の割合
    pub fn support(&self) -> f32 {
        let n = self.amount.iter().filter(|a| **a > 0.5).count();
        n as f32 / self.amount.len().max(1) as f32
    }

    /// 小節の中の位置(0〜1)のゲイン(パワー)。補正の上限までで切る
    pub fn gain_at(&self, bar: usize, x: f64) -> f32 {
        if !self.significant || self.gain.is_empty() {
            return 1.0;
        }
        let pos = x.clamp(0.0, 1.0 - 1e-9) * self.beats_per_bar as f64;
        let beat = pos as usize;
        let Some(&a) = self.amount.get(bar * self.beats_per_bar + beat) else {
            return 1.0;
        };
        // 位置の中心の間を直線で補う(拍をまたいで巡回)
        let n = self.gain.len();
        let y = (pos - beat as f64) * n as f64 - 0.5;
        let k = y.floor();
        let w = (y - k) as f32;
        let at = |i: f64| self.gain[(i as i64).rem_euclid(n as i64) as usize];
        self.limit(at(k) * (1.0 - w) + at(k + 1.0) * w, a)
    }

    fn limit(&self, g: f32, amount: f32) -> f32 {
        g.max(EPS)
            .powf(amount)
            .clamp(10f32.powf(-PUMP_MAX_DB / 10.0), 1.0)
    }
}

/// 拍の位相に張り付いた共通のゲインを、観測だけから推定する(定理 1.2)。
///
/// 拍の最後の位置を基準にして、拍・音の高さごとに基準との比を取り、その中央値をゲインとする。音の大きさは比で消えるので、
/// 伸ばしている音が過半数なら、中央値は共通のゲインになる(定理 1.5)。減衰する音は逆の形(頭が大きく後ろが小さい)になる
pub fn estimate_beat_pump(x: &BarPhaseTensor) -> BeatPumpProfile {
    let per = x.slots_per_beat();
    let beats = x.bars * x.beats_per_bar;
    let floor = x.max_power() * PUMP_FLOOR;
    let lo = x.bin_of(PUMP_LO_MIDI);
    let none = BeatPumpProfile {
        gain: vec![1.0; per],
        amount: vec![0.0; beats],
        beats_per_bar: x.beats_per_bar,
        ..Default::default()
    };
    if per < 2 || floor <= 0.0 {
        return none;
    }
    // 拍ごとの、位置ごとの比(音の高さの向き)
    let ratios: Vec<Vec<Vec<f32>>> = (0..beats)
        .map(|k| {
            let (m, b) = fold_index(k, x.beats_per_bar);
            let base = b * per;
            let reference = x.row(m, base + per - 1);
            // 拍をまたいで鳴り続けている音だけを見る(前の拍の終わりにも鳴っていて、拍の中で消えない)。
            // 拍の途中で始まる音・切れる音は、共通のゲインではなく、その音の始まりと終わりを測ってしまう
            let held: Vec<usize> = (lo..x.bins)
                .filter(|&f| {
                    let r = reference[f].power;
                    let before = k.checked_sub(1).map_or(r, |j| {
                        let (m, b) = fold_index(j, x.beats_per_bar);
                        x.cell(m, b * per + per - 1, f).power
                    });
                    r > floor
                        && before > HELD * r
                        && (0..per).all(|p| x.cell(m, base + p, f).power > HELD * r)
                })
                .collect();
            (0..per)
                .map(|p| {
                    let row = x.row(m, base + p);
                    held.iter()
                        .map(|&f| row[f].power / reference[f].power)
                        .collect()
                })
                .collect()
        })
        .collect();
    let used = ratios.iter().filter(|r| !r[0].is_empty()).count();
    if used * 4 < beats {
        return none;
    }
    let mut gain: Vec<f32> = (0..per)
        .map(|p| {
            let mut v: Vec<f32> = ratios.iter().flat_map(|r| r[p].iter().copied()).collect();
            median(&mut v)
        })
        .collect();
    // 沈みきった所(拍の前半のいちばん低い所)と、戻った所(拍の後ろ 1/3 の中央値)。拍の頭と終わりの位置は、
    // STFT の窓に次の音の立ち上がり(キックなど)が入って大きく見えるので、戻った所の代表には使わない
    let low = (0..per.div_ceil(2))
        .min_by(|a, b| gain[*a].total_cmp(&gain[*b]))
        .unwrap_or(0);
    let recovered = median(&mut gain[per - per.div_ceil(3)..].to_vec());
    if recovered <= 0.0 || gain[low] <= 0.0 {
        return none;
    }
    for g in gain.iter_mut() {
        *g = (*g / recovered).min(1.0);
    }
    let db = |g: f32| 10.0 * g.max(EPS).log10();
    let depth_db = -db(gain[low]);
    // 拍ごとの効き具合: その拍だけの比(音の高さの中央値)の対数を、全体の形へ当てはめた係数
    let shape: Vec<f32> = gain.iter().map(|g| db(*g) - db(gain[per - 1])).collect();
    let energy: f32 = shape.iter().map(|s| s * s).sum();
    let amount: Vec<f32> = ratios
        .into_iter()
        .map(|mut r| {
            if energy <= 1e-6 || r[0].is_empty() {
                return 0.0;
            }
            let dot: f32 = r
                .iter_mut()
                .zip(&shape)
                .map(|(v, s)| db(median(v)) * s)
                .sum();
            (dot / energy).clamp(0.0, 1.0)
        })
        .collect();
    BeatPumpProfile {
        gain,
        depth_db,
        amount,
        beats_per_bar: x.beats_per_bar,
        significant: depth_db >= PUMP_MIN_DB,
    }
}

/// 逆サイドチェイン補正: テンソルのパワーを推定したゲインで割る(定理 1.2)。左右の位置は変わらない(定理 1.4)
pub fn depump(x: &BarPhaseTensor, pump: &BeatPumpProfile) -> BarPhaseTensor {
    let mut out = x.clone();
    if !pump.significant {
        return out;
    }
    let same = pump.gain.len() == x.slots_per_beat();
    for i in 0..x.bars * x.slots {
        let (m, s) = fold_index(i, x.slots);
        let g = if same {
            // 同じ細かさなら、補わずにそのままの値で割る(仮定が成り立つ音では、変動がちょうど消える)
            let (b, p) = fold_index(s, pump.gain.len());
            let a = pump.amount.get(m * x.beats_per_bar + b).copied();
            pump.limit(pump.gain[p], a.unwrap_or(0.0))
        } else {
            pump.gain_at(m, (s as f64 + 0.5) / x.slots as f64)
        };
        for c in &mut out.cells[i * x.bins..(i + 1) * x.bins] {
            c.power /= g;
        }
    }
    out
}

// ---- 定理 1.3: セクションの間の差分 -----------------------------------------

/// 小節の特徴に使う帯域の幅(半音)
const BAND_SEMIS: usize = 6;
/// 小節の特徴の床(曲の中の最大からの dB)
const SECTION_FLOOR_DB: f32 = 40.0;
/// 続く小節・離れた区間を同じまとまりとみなす類似度
const SECTION_SIMILARITY: f32 = 0.93;
/// セクションの最短(小節)
const MIN_SECTION_BARS: usize = 2;
/// 差分の層とみなす、増えた分・減った分の割合(片方だけが増えているとき、足されたトラックの差とみなす)
const LAYER_GAIN: f32 = 0.2;

/// 続いた小節のまとまり
#[derive(Clone, Debug, PartialEq)]
pub struct SectionSpan {
    pub bars: std::ops::Range<usize>,
    /// 似たセクションの番号(離れた所に戻ってきた同じ編成は同じ番号)
    pub group: usize,
}

/// 差分の層: まとまり `from` に音を足すと `to` になる(定理 1.3 の `X_B − X_A`)
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layer {
    pub from: usize,
    pub to: usize,
    /// 増えた分の割合(`to` のパワーに対して)
    pub gain: f32,
}

/// セクションごとの代表のテンソルと、その差分
#[derive(Clone, Debug)]
pub struct SectionTomography {
    pub sections: Vec<SectionSpan>,
    pub groups: usize,
    /// ループの長さ(小節)
    pub loop_bars: usize,
    pub layers: Vec<Layer>,
    slots: usize,
    bins: usize,
    /// まとまり × ループの中の小節 × 位置 × 刻み のパワー(小節をまたいだ中央値)
    templates: Vec<f32>,
}

fn cosine(a: &[f32], b: &[f32]) -> f32 {
    let dot: f32 = a.iter().zip(b).map(|(x, y)| x * y).sum();
    let n = |v: &[f32]| v.iter().map(|x| x * x).sum::<f32>().sqrt();
    let d = n(a) * n(b);
    if d <= EPS {
        // どちらも無音なら同じ、片方だけなら別
        return if n(a) + n(b) <= EPS { 1.0 } else { 0.0 };
    }
    dot / d
}

impl SectionTomography {
    pub fn new(x: &BarPhaseTensor) -> SectionTomography {
        Self::with_sections(x, sections_of(x))
    }

    /// 区切りが分かっているとき(区切りは `x` の小節の中に収まっていること)
    pub fn with_sections(x: &BarPhaseTensor, sections: Vec<SectionSpan>) -> SectionTomography {
        let groups = sections.iter().map(|s| s.group + 1).max().unwrap_or(0);
        let loop_bars = loop_length(x);
        let row = x.slots * x.bins;
        // まとまり × ループの中の小節 ごとの、小節をまたいだ中央値(定理 1.5)
        let templates = budget::par_map(groups * loop_bars, THREADS, |i| {
            let (g, l) = fold_index(i, loop_bars);
            let member = |m: &usize| sections.iter().any(|s| s.group == g && s.bars.contains(m));
            let all: Vec<usize> = (0..x.bars).filter(member).collect();
            let same: Vec<usize> = all.iter().copied().filter(|m| m % loop_bars == l).collect();
            // ループのその小節がこのまとまりに無ければ、まとまり全体で代える
            let bars = if same.is_empty() { &all } else { &same };
            let mut v = vec![0f32; bars.len()];
            (0..row)
                .map(|c| {
                    for (y, &m) in v.iter_mut().zip(bars) {
                        *y = x.cells[m * row + c].power;
                    }
                    median(&mut v)
                })
                .collect::<Vec<f32>>()
        })
        .concat();
        let mut out = SectionTomography {
            sections,
            groups,
            loop_bars,
            layers: Vec::new(),
            slots: x.slots,
            bins: x.bins,
            templates,
        };
        for a in 0..groups {
            for b in (0..groups).filter(|b| *b != a) {
                let up = out.gain(a, b);
                let down = out.gain(b, a);
                if up >= LAYER_GAIN && down < 0.5 * LAYER_GAIN {
                    out.layers.push(Layer {
                        from: a,
                        to: b,
                        gain: up,
                    });
                }
            }
        }
        out
    }

    fn template(&self, group: usize) -> &[f32] {
        let n = self.loop_bars * self.slots * self.bins;
        &self.templates[group * n..(group + 1) * n]
    }

    /// 正の差分 `max(0, X_to − X_from)`(ループの中の小節 × 位置 × 刻み)
    pub fn difference(&self, from: usize, to: usize) -> Vec<f32> {
        self.template(to)
            .iter()
            .zip(self.template(from))
            .map(|(b, a)| (b - a).max(0.0))
            .collect()
    }

    /// 正の差分の、`to` に対する割合
    fn gain(&self, from: usize, to: usize) -> f32 {
        let up: f32 = self.difference(from, to).iter().sum();
        let all: f32 = self.template(to).iter().sum();
        up / (all + EPS)
    }

    /// (小節, 位置, 刻み) のセルの、まとまりごとの鳴り具合(0〜1)。`power` はその小節で実際に鳴っている大きさ。
    /// 同じ位置に同じ大きさ以上があれば 1、12dB 以上小さければ 0
    pub fn activity(&self, bar: usize, slot: usize, bin: usize, power: f32) -> Vec<f32> {
        let i = unfold_index(bar % self.loop_bars.max(1), slot, self.slots) * self.bins + bin;
        (0..self.groups)
            .map(|g| {
                let r = 10.0 * ((self.template(g)[i] + EPS) / (power + EPS)).log10();
                (1.0 + r / 12.0).clamp(0.0, 1.0)
            })
            .collect()
    }

    /// 小節が入るまとまり
    pub fn group_of(&self, bar: usize) -> Option<usize> {
        self.sections
            .iter()
            .find(|s| s.bars.contains(&bar))
            .map(|s| s.group)
    }
}

/// 小節ごとの帯域 × 拍の大きさ(床からの dB)で、続く小節をまとめ、離れた似たまとまりに同じ番号を付ける
fn sections_of(x: &BarPhaseTensor) -> Vec<SectionSpan> {
    if x.bars == 0 {
        return Vec::new();
    }
    let width = BAND_SEMIS * x.bins_per_semi;
    let per = x.slots_per_beat();
    let bands = x.bins.div_ceil(width);
    let mut feats: Vec<Vec<f32>> = (0..x.bars)
        .map(|m| {
            let mut v = vec![0f32; bands * x.beats_per_bar];
            for s in 0..x.slots {
                for (b, c) in x.row(m, s).iter().enumerate() {
                    v[(s / per).min(x.beats_per_bar - 1) * bands + b / width] += c.power;
                }
            }
            v
        })
        .collect();
    let top = feats.iter().flatten().copied().fold(EPS, f32::max);
    for y in feats.iter_mut().flatten() {
        *y = (10.0 * (*y / top + EPS).log10() + SECTION_FLOOR_DB).max(0.0);
    }
    let mean = |r: &std::ops::Range<usize>| -> Vec<f32> {
        let mut v = vec![0f32; feats[0].len()];
        for f in &feats[r.clone()] {
            for (a, b) in v.iter_mut().zip(f) {
                *a += b / r.len() as f32;
            }
        }
        v
    };
    // 隣り合うまとまりを、似ている順に併合する。短すぎるまとまりは、似ていなくても近い方へ寄せる
    let mut spans: Vec<(std::ops::Range<usize>, Vec<f32>)> =
        (0..x.bars).map(|m| (m..m + 1, feats[m].clone())).collect();
    while spans.len() > 1 {
        let sims: Vec<f32> = spans.windows(2).map(|w| cosine(&w[0].1, &w[1].1)).collect();
        let best = |ok: &dyn Fn(usize) -> bool| {
            (0..sims.len())
                .filter(|i| ok(*i))
                .max_by(|a, b| sims[*a].total_cmp(&sims[*b]))
        };
        let short = |i: usize| spans[i].0.len() < MIN_SECTION_BARS;
        let i = match best(&|i| sims[i] >= SECTION_SIMILARITY)
            .or_else(|| best(&|i| short(i) || short(i + 1)))
        {
            Some(i) => i,
            None => break,
        };
        let r = spans[i].0.start..spans[i + 1].0.end;
        let f = mean(&r);
        spans[i] = (r, f);
        spans.remove(i + 1);
    }
    // 離れたまとまり: いちばん似たまとまりの代表へ
    let mut reps: Vec<Vec<f32>> = Vec::new();
    spans
        .into_iter()
        .map(|(bars, f)| {
            let near = reps
                .iter()
                .enumerate()
                .map(|(i, r)| (i, cosine(r, &f)))
                .max_by(|a, b| a.1.total_cmp(&b.1))
                .filter(|x| x.1 >= SECTION_SIMILARITY);
            let group = near.map_or_else(
                || {
                    reps.push(f);
                    reps.len() - 1
                },
                |x| x.0,
            );
            SectionSpan { bars, group }
        })
        .collect()
}

/// ループの長さ(1・2・4・8 小節): 半音 × 位置の並びが、何小節後にいちばん似るか。ほぼ同じなら短い方
fn loop_length(x: &BarPhaseTensor) -> usize {
    let bps = x.bins_per_semi;
    let feats: Vec<Vec<f32>> = (0..x.bars)
        .map(|m| {
            (0..x.slots)
                .flat_map(|s| {
                    x.row(m, s)
                        .chunks(bps)
                        .map(|c| c.iter().map(|c| c.power).sum::<f32>().sqrt())
                })
                .collect()
        })
        .collect();
    // 曲を通して同じ分(小節をまたいだ中央値)を引いてから比べる。引かないと、鳴り続ける音のために、どの間隔でも似て見える
    let mut feats = feats;
    let mut column = vec![0f32; x.bars];
    for c in 0..feats.first().map_or(0, Vec::len) {
        for (y, f) in column.iter_mut().zip(&feats) {
            *y = f[c];
        }
        let base = median(&mut column);
        for f in feats.iter_mut() {
            f[c] -= base;
        }
    }
    let mut best = (1, f32::MIN);
    for lag in [1usize, 2, 4, 8] {
        if x.bars < 2 * lag {
            break;
        }
        // フィルや効果音の入った小節に引かれないよう、似ている度合いも中央値で見る
        let mut sims: Vec<f32> = (0..x.bars - lag)
            .map(|m| cosine(&feats[m], &feats[m + lag]))
            .collect();
        let s = median(&mut sims);
        if s > best.1 + 0.02 {
            best = (lag, s);
        }
    }
    best.0
}

// ---- 音符の決め直しと振り分け ----------------------------------------------

/// 音符の決め直し・振り分けの設定
#[derive(Clone, Copy, Debug)]
pub struct RefineOptions {
    pub tensor: TensorOptions,
    /// 逆サイドチェイン補正を使う
    pub depump: bool,
    /// 偽の弾き直しをつなぐ
    pub merge: bool,
    /// 同じ高さの音符をつなぐ、すき間の上限(秒)
    pub max_gap: f64,
    /// 補正した大きさがこれだけ(dB)上がっていれば、本当の弾き直しとみなす
    pub reattack_db: f32,
    /// ステレオの位置・セクションの出入りを振り分けに使う
    pub stereo: bool,
    pub sections: bool,
    /// 重なる音の中での位置(いちばん下・上)と、同時に始まる音の数を振り分けに使う
    pub voices: bool,
    /// トラックの数の上限
    pub max_sources: usize,
    /// トラックを 1 つ増やす重み(音符 1 つあたりの、手がかりのばらつきの減り方と釣り合わせる)
    pub source_cost: f64,
}

impl Default for RefineOptions {
    fn default() -> Self {
        RefineOptions {
            tensor: TensorOptions::default(),
            depump: true,
            merge: true,
            max_gap: 0.12,
            // 自動生成の曲で、1dB も上がっていない音符は 1 割しか当たっておらず、それより上がっていればおおむね 5 割以上が当たっていた
            reattack_db: 1.0,
            stereo: true,
            sections: true,
            voices: true,
            max_sources: 6,
            // 自分の曲 7 曲で、1 曲を抜いた交差検証のどの回でも選ばれた値(調査文書 13.26 節)
            source_cost: 0.6,
        }
    }
}

/// 音符 1 つの手がかり
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct NoteCue {
    pub note: Note,
    pub pan: f32,
    pub coherence: f32,
    pub width: f32,
    /// 基音に対する上の倍音の大きさ(dB)
    pub brightness: f32,
    /// セクションのまとまりごとの鳴り具合
    pub activity: Vec<f32>,
    /// 重なる音のうち、下にある音の割合(0 = いちばん下、1 = いちばん上。1 音だけなら 0.5)
    pub height: f32,
    /// 同時に始まる、ほかの音の数
    pub chord: usize,
    /// 同じ高さが同じ位置で鳴る小節の割合(同じまとまりの、ループの同じ小節の中で)
    pub repetition: f32,
}

/// 曲全体のステレオの広がりの統計(パワーで重み付け)
#[derive(Clone, Copy, Debug, Default)]
pub struct StereoStats {
    /// |pan| の平均
    pub pan: f32,
    /// Side のパワーの割合
    pub width: f32,
    pub coherence: f32,
}

/// 決め直した結果
#[derive(Clone, Debug)]
pub struct TensorResult {
    /// 決め直した音符(振り分ける前)
    pub notes: Vec<NoteCue>,
    /// 音符ごとのトラックの番号
    pub source: Vec<usize>,
    /// トラックの数
    pub sources: usize,
    /// トラックの数ごとの振り分け(1 から。評価で数の選び方を確かめる用)
    pub levels: Vec<Level>,
    /// つないだ音符の数
    pub merged: usize,
    pub pump: BeatPumpProfile,
    pub sections: SectionTomography,
    pub stereo: StereoStats,
}

/// トラックの数 1 つ分の振り分け
#[derive(Clone, Debug)]
pub struct Level {
    pub k: usize,
    /// 音符 1 つあたりの、手がかりのまとまりの中のばらつき
    pub spread: f64,
    pub source: Vec<usize>,
}

impl TensorResult {
    /// トラックごとの音符
    pub fn tracks(&self) -> Vec<Vec<Note>> {
        let mut out = vec![Vec::new(); self.sources];
        for (n, &z) in self.notes.iter().zip(&self.source) {
            out[z].push(n.note);
        }
        out
    }
}

/// 補正した大きさに残る、推定したゲインの誤差(補正で消えた分に対する割合)
const PUMP_ERROR: f32 = 0.25;

/// 音の高さの帯(基音と 2 倍音)の、補正した大きさ(dB)の時間の動きを見る窓口
struct Envelope<'a> {
    spec: &'a StereoSpectrum,
    grid: &'a BarGrid,
    pump: &'a BeatPumpProfile,
    depump: bool,
}

impl Envelope<'_> {
    fn db(&self, pitch: u8, frame: usize, depump: bool) -> f32 {
        let row = self.spec.row(frame);
        let mut p = 0.0;
        for h in [0.0, 12.0] {
            if let Some(b) = self.spec.bin(pitch as f32 + h) {
                let from = b.saturating_sub(1);
                p += row[from..(b + 2).min(row.len())]
                    .iter()
                    .map(Cross::power)
                    .fold(0.0, f32::max);
            }
        }
        if depump {
            if let Some((m, x)) = self.grid.locate(frame as f64 * self.spec.hop) {
                p /= self.pump.gain_at(m, x);
            }
        }
        10.0 * (p + EPS).log10()
    }

    /// 時刻 `t` での上がり方(dB): すぐ前(80ms)のいちばん低い所から、直後(80ms)のいちばん高い所まで
    fn rise(&self, pitch: u8, t: f64, depump: bool) -> f32 {
        let at = |a: f64, b: f64| {
            (self.spec.frame(a)..=self.spec.frame(b)).map(|k| self.db(pitch, k, depump))
        };
        let low = at(t - 0.08, t).fold(f32::MAX, f32::min);
        let high = at(t, t + 0.08).fold(f32::MIN, f32::max);
        high - low
    }
}

/// 同じ高さで続く音符のうち、補正した大きさが上がっていないもの(= サイドチェインの谷などで途切れただけのもの)をつなぐ。
/// 戻り値はつないだ数
fn merge_reattacks(notes: &mut Vec<Note>, env: &Envelope, opts: &RefineOptions) -> usize {
    notes.sort_by(|a, b| a.pitch.cmp(&b.pitch).then(a.start.total_cmp(&b.start)));
    let before = notes.len();
    let mut out: Vec<Note> = Vec::with_capacity(before);
    for n in notes.drain(..) {
        if let Some(prev) = out.last_mut().filter(|p| p.pitch == n.pitch) {
            let t = n.start;
            if t - prev.end <= opts.max_gap && t > prev.start + 0.05 {
                let raw = env.rise(n.pitch, t, false);
                let rise = if env.depump {
                    env.rise(n.pitch, t, true)
                } else {
                    raw
                };
                // 補正で消えた分が大きいほど、推定したゲインの誤差も大きい
                let slack = PUMP_ERROR * (raw - rise).max(0.0);
                if rise < opts.reattack_db + slack {
                    prev.end = prev.end.max(n.end);
                    prev.vel = prev.vel.max(n.vel);
                    continue;
                }
            }
        }
        out.push(n);
    }
    out.sort_by(|a, b| a.start.total_cmp(&b.start).then(a.pitch.cmp(&b.pitch)));
    *notes = out;
    before - notes.len()
}

/// 音符ごとの手がかりを測る
fn note_cues(
    notes: &[Note],
    spec: &StereoSpectrum,
    grid: &BarGrid,
    tensor: &BarPhaseTensor,
    tomo: &SectionTomography,
) -> Vec<NoteCue> {
    // (小節, 位置, 高さ) に音符の頭があるか
    let heads: std::collections::BTreeSet<(usize, usize, u8)> = notes
        .iter()
        .filter_map(|n| {
            grid.slot(n.start, tensor.slots)
                .map(|(m, s)| (m, s, n.pitch))
        })
        .collect();
    const PARTIALS: [f32; 4] = [0.0, 12.0, 19.02, 24.0];
    let longest = notes.iter().map(|n| n.end - n.start).fold(0.0, f64::max);
    budget::par_map(notes.len(), THREADS, |i| {
        let n = notes[i];
        // 同時に鳴るほかの音符の部分音と重なる刻みは避ける(1 つのセルに音源が 1 つ、という定理 1.4 の仮定に近づける)
        let from = notes.partition_point(|m| m.start < n.start - longest);
        let to = notes.partition_point(|m| m.start < n.end);
        let mut busy = vec![false; spec.bins];
        let (mut below, mut above, mut chord) = (0usize, 0usize, 0usize);
        for m in &notes[from..to] {
            if m.pitch != n.pitch && m.end > n.start {
                // 声部の分け方と同じく、短い方の半分を超えて重なる音だけを比べる
                let overlap = m.end.min(n.end) - m.start.max(n.start);
                if overlap > 0.5 * (n.end - n.start).min(0.25) {
                    if m.pitch < n.pitch {
                        below += 1;
                    } else {
                        above += 1;
                    }
                }
                chord += usize::from((m.start - n.start).abs() <= 0.03);
                for h in PARTIALS {
                    if let Some(b) = spec.bin(m.pitch as f32 + h) {
                        busy[b] = true;
                    }
                }
            }
        }
        let (a, b) = (
            spec.frame(n.start + 0.01),
            spec.frame(n.end.min(n.start + 0.6)),
        );
        let mut free = Cross::default();
        let mut all = Cross::default();
        let mut part = [0f32; 4];
        for t in a..=b.max(a) {
            let row = spec.row(t);
            for (k, h) in PARTIALS.iter().enumerate() {
                if let Some(b) = spec.bin(n.pitch as f32 + h) {
                    all.add(&row[b], 1.0);
                    part[k] += row[b].power();
                    if !busy[b] {
                        free.add(&row[b], 1.0);
                    }
                }
            }
        }
        // 重ならない刻みに音がほとんど無ければ、重なる刻みも使う
        let c = if free.power() > 0.05 * all.power() {
            free
        } else {
            all
        };
        let upper: f32 = part[1..].iter().sum();
        let (activity, repetition) =
            match (grid.slot(n.start, tensor.slots), spec.bin(n.pitch as f32)) {
                (Some((m, s)), Some(bin)) => {
                    let act = tomo.activity(m, s, bin, tensor.cell(m, s, bin).power);
                    let g = tomo.group_of(m);
                    let peers: Vec<usize> = (0..tensor.bars)
                        .filter(|x| {
                            *x != m
                                && x % tomo.loop_bars == m % tomo.loop_bars
                                && tomo.group_of(*x) == g
                        })
                        .collect();
                    let same = peers.iter().filter(|x| heads.contains(&(**x, s, n.pitch)));
                    let rep = same.count() as f32 / peers.len().max(1) as f32;
                    (act, rep)
                }
                _ => (vec![0.5; tomo.groups], 0.0),
            };
        NoteCue {
            note: n,
            pan: c.pan(),
            coherence: c.coherence(),
            width: c.width(),
            brightness: 10.0 * ((upper + EPS) / (part[0] + EPS)).log10(),
            height: if below + above == 0 {
                0.5
            } else {
                below as f32 / (below + above) as f32
            },
            chord,
            activity,
            repetition,
        }
    })
}

/// 手がかりの物差し: 1 つのトラックの中で普通に散る幅。これで割ってから距離を測る
/// (曲の中のばらつきで割ると、全部が中央にある曲で、雑音のような左右の差が膨らむ)
const PAN_SCALE: f32 = 0.2;
const WIDTH_SCALE: f32 = 0.12;
const PITCH_SCALE: f32 = 9.0;
const LENGTH_SCALE: f32 = 1.5;
const BRIGHT_SCALE: f32 = 12.0;
const ACTIVITY_SCALE: f32 = 0.5;
const REPEAT_SCALE: f32 = 0.5;
const HEIGHT_SCALE: f32 = 0.5;
const CHORD_SCALE: f32 = 2.0;
/// 距離を測る前にまとめる、細かいまとまりの数
const MICRO: usize = 48;

fn features(c: &NoteCue, opts: &RefineOptions) -> Vec<f32> {
    let mut v = vec![
        c.note.pitch as f32 / PITCH_SCALE,
        ((c.note.end - c.note.start).max(0.02) as f32).log2() / LENGTH_SCALE,
        c.brightness.clamp(-30.0, 30.0) / BRIGHT_SCALE,
    ];
    if opts.stereo {
        v.push(c.pan / PAN_SCALE);
        v.push(c.width / WIDTH_SCALE);
        v.push((1.0 - c.coherence) / (2.0 * WIDTH_SCALE));
    }
    if opts.voices {
        v.push(c.height / HEIGHT_SCALE);
        v.push(c.chord.min(6) as f32 / CHORD_SCALE);
    }
    if opts.sections {
        // まとまりの数によらず、出入りの全部で 1 つ分の重さにする
        let w = (c.activity.len().max(1) as f32).sqrt() * ACTIVITY_SCALE;
        v.extend(c.activity.iter().map(|a| a / w));
        v.push(c.repetition / REPEAT_SCALE);
    }
    v
}

fn dist2(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| (x - y) * (x - y)).sum()
}

/// 手がかりの近い音符をまとめる: 細かいまとまり(k-means)を作り、ばらつきの増え方がいちばん小さい組から併合する(Ward 法)。
/// 乱数は使わない(同じ入力なら同じ結果)。トラックの数 1〜`max_sources` の振り分けを返す
fn cluster(cues: &[NoteCue], opts: &RefineOptions) -> Vec<Level> {
    let x: Vec<Vec<f32>> = cues.iter().map(|c| features(c, opts)).collect();
    let n = x.len();
    if n == 0 {
        return Vec::new();
    }
    let dim = x[0].len();
    let mean = |ids: &mut dyn Iterator<Item = usize>| -> (Vec<f32>, usize) {
        let (mut m, mut c) = (vec![0f32; dim], 0usize);
        for i in ids {
            for (a, b) in m.iter_mut().zip(&x[i]) {
                *a += b;
            }
            c += 1;
        }
        m.iter_mut().for_each(|a| *a /= c.max(1) as f32);
        (m, c)
    };
    // 始めの中心: 全体の平均にいちばん近い点から、今の中心からいちばん遠い点を順に取る
    let (center, _) = mean(&mut (0..n));
    let nearest = |c: &[f32]| (0..n).min_by(|a, b| dist2(&x[*a], c).total_cmp(&dist2(&x[*b], c)));
    let mut centers = vec![x[nearest(&center).unwrap_or(0)].clone()];
    let mut far: Vec<f32> = x.iter().map(|v| dist2(v, &centers[0])).collect();
    while centers.len() < MICRO.min(n) {
        let i = (0..n)
            .max_by(|a, b| far[*a].total_cmp(&far[*b]))
            .unwrap_or(0);
        if far[i] <= 1e-9 {
            break;
        }
        centers.push(x[i].clone());
        for (f, v) in far.iter_mut().zip(&x) {
            *f = f.min(dist2(v, &x[i]));
        }
    }
    let mut z = vec![0usize; n];
    for _ in 0..15 {
        for (k, v) in z.iter_mut().zip(&x) {
            *k = (0..centers.len())
                .min_by(|a, b| dist2(v, &centers[*a]).total_cmp(&dist2(v, &centers[*b])))
                .unwrap_or(0);
        }
        for (k, c) in centers.iter_mut().enumerate() {
            let (m, count) = mean(&mut (0..n).filter(|i| z[*i] == k));
            if count > 0 {
                *c = m;
            }
        }
    }
    // Ward 法で併合する
    let mut nodes: Vec<(Vec<f32>, usize, Vec<usize>)> = (0..centers.len())
        .map(|k| {
            let (m, c) = mean(&mut (0..n).filter(|i| z[*i] == k));
            (m, c, vec![k])
        })
        .filter(|x| x.1 > 0)
        .collect();
    let mut levels = Vec::new();
    loop {
        if nodes.len() <= opts.max_sources.max(1) {
            // 音符の多い順に番号を付ける
            let mut order: Vec<usize> = (0..nodes.len()).collect();
            order.sort_by_key(|k| {
                (
                    std::cmp::Reverse(nodes[*k].1),
                    nodes[*k].2.iter().min().copied(),
                )
            });
            let mut label = vec![0usize; centers.len()];
            for (new, &k) in order.iter().enumerate() {
                for &c in &nodes[k].2 {
                    label[c] = new;
                }
            }
            let source: Vec<usize> = z.iter().map(|k| label[*k]).collect();
            let spread = source
                .iter()
                .zip(&x)
                .map(|(s, v)| dist2(v, &nodes[order[*s]].0) as f64)
                .sum::<f64>()
                / n as f64;
            levels.push(Level {
                k: nodes.len(),
                spread,
                source,
            });
        }
        if nodes.len() <= 1 {
            break;
        }
        let mut best = (f32::MAX, 0, 1);
        for i in 0..nodes.len() {
            for j in i + 1..nodes.len() {
                let (a, b) = (nodes[i].1 as f32, nodes[j].1 as f32);
                let d = a * b / (a + b) * dist2(&nodes[i].0, &nodes[j].0);
                if d < best.0 {
                    best = (d, i, j);
                }
            }
        }
        let b = nodes.remove(best.2);
        let a = &mut nodes[best.1];
        let (wa, wb) = (a.1 as f32, b.1 as f32);
        for (p, q) in a.0.iter_mut().zip(&b.0) {
            *p = (*p * wa + q * wb) / (wa + wb);
        }
        a.1 += b.1;
        a.2.extend(b.2);
    }
    levels.reverse();
    levels
}

/// 曲全体の音の折り畳み(スペクトログラム・格子・テンソル・変調・セクション)。同じ曲に何度も使い回せる
pub struct TensorAnalysis {
    pub spectrum: StereoSpectrum,
    pub grid: BarGrid,
    pub pump: BeatPumpProfile,
    /// 逆サイドチェイン補正をしたテンソル
    pub tensor: BarPhaseTensor,
    pub sections: SectionTomography,
    pub stereo: StereoStats,
}

/// 曲全体の音(`side` は (L − R) / 2。モノラルなら None)を折り畳んで調べる
pub fn analyze(
    mid: &[f32],
    side: Option<&[f32]>,
    sr: f32,
    tuning_cents: f64,
    grid: BarGrid,
    opts: &TensorOptions,
) -> TensorAnalysis {
    let _job = budget::heavy();
    let spectrum = StereoSpectrum::new(mid, side, sr, tuning_cents, opts);
    let pump = estimate_beat_pump(&BarPhaseTensor::fold(
        &spectrum,
        &grid,
        opts.pump_slots_per_beat,
    ));
    let raw = BarPhaseTensor::fold(&spectrum, &grid, opts.slots_per_beat);
    let tensor = depump(&raw, &pump);
    let sections = SectionTomography::new(&tensor);
    let mut total = 0f64;
    let mut sum = [0f64; 3];
    for c in &spectrum.cells {
        let p = c.power() as f64;
        total += p;
        sum[0] += p * c.pan().abs() as f64;
        sum[1] += p * c.width() as f64;
    }
    for c in &raw.cells {
        sum[2] += (c.power * c.coherence) as f64;
    }
    let folded: f64 = raw.cells.iter().map(|c| c.power as f64).sum();
    let stereo = StereoStats {
        pan: (sum[0] / total.max(1e-30)) as f32,
        width: (sum[1] / total.max(1e-30)) as f32,
        coherence: (sum[2] / folded.max(1e-30)) as f32,
    };
    TensorAnalysis {
        spectrum,
        grid,
        pump,
        tensor,
        sections,
        stereo,
    }
}

/// 音符を始まりの順(同時なら低い順)に並べ、手がかりを測る。`probability` も同じ順に並べ替えて返す
pub fn sorted_cues(
    x: &TensorAnalysis,
    notes: &[Note],
    probability: &[f32],
) -> (Vec<NoteCue>, Vec<f32>) {
    if x.spectrum.frames == 0 {
        return Default::default();
    }
    let mut order: Vec<usize> = (0..notes.len()).collect();
    order.sort_by(|a, b| {
        let (a, b) = (&notes[*a], &notes[*b]);
        a.start.total_cmp(&b.start).then(a.pitch.cmp(&b.pitch))
    });
    let notes: Vec<Note> = order.iter().map(|i| notes[*i]).collect();
    let p = order
        .iter()
        .map(|i| probability.get(*i).copied().unwrap_or(1.0))
        .collect();
    let cues = note_cues(&notes, &x.spectrum, &x.grid, &x.tensor, &x.sections);
    (cues, p)
}

/// 曲全体の音から起こした候補の音符を、折り畳んだテンソルの手がかりで決め直し、トラックへ振り分ける。
///
/// 1. 補正した大きさが上がっていない、同じ高さの続きの音符(偽の弾き直し)をつなぐ
/// 2. ステレオの位置・セクションの出入り・繰り返し・音域・長さ・倍音の大きさの近い音符をまとめる
pub fn refine_and_cluster_with_tensor(
    x: &TensorAnalysis,
    candidates: &[Note],
    opts: &RefineOptions,
) -> TensorResult {
    let mut notes = candidates.to_vec();
    notes.sort_by(|a, b| a.start.total_cmp(&b.start).then(a.pitch.cmp(&b.pitch)));
    let mut merged = 0;
    if opts.merge && x.spectrum.frames > 0 {
        let env = Envelope {
            spec: &x.spectrum,
            grid: &x.grid,
            pump: &x.pump,
            depump: opts.depump,
        };
        merged = merge_reattacks(&mut notes, &env, opts);
    }
    let cues = if x.spectrum.frames > 0 {
        note_cues(&notes, &x.spectrum, &x.grid, &x.tensor, &x.sections)
    } else {
        Vec::new()
    };
    let levels = cluster(&cues, opts);
    let best = levels.iter().min_by(|a, b| {
        let cost = |l: &Level| l.spread + opts.source_cost * l.k as f64;
        cost(a).total_cmp(&cost(b))
    });
    let (sources, source) = best.map_or((0, Vec::new()), |l| (l.k, l.source.clone()));
    TensorResult {
        notes: cues,
        source,
        sources,
        levels,
        merged,
        pump: x.pump.clone(),
        sections: x.sections.clone(),
        stereo: x.stereo,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 22050.0;

    fn hz(midi: f32) -> f32 {
        440.0 * 2f32.powf((midi - 69.0) / 12.0)
    }

    /// 120 BPM・4 拍子の格子
    fn grid(bars: usize) -> BarGrid {
        let heads: Vec<f64> = (0..bars).map(|m| m as f64 * 2.0).collect();
        BarGrid::new(&[], &heads, 4)
    }

    fn note(start: f64, end: f64, pitch: u8) -> Note {
        Note {
            start,
            end,
            pitch,
            vel: 90,
        }
    }

    /// 倍音つきの音を [a, b) に足す。`gain(t)` は音量、パンは (左, 右) のゲイン
    fn add(
        out: &mut (Vec<f32>, Vec<f32>),
        (a, b): (f64, f64),
        midi: f32,
        (pl, pr): (f32, f32),
        gain: impl Fn(f32) -> f32,
    ) {
        for i in (a * SR as f64) as usize..((b * SR as f64) as usize).min(out.0.len()) {
            let t = i as f32 / SR;
            let edge = ((t - a as f32) / 0.005)
                .min((b as f32 - t) / 0.005)
                .clamp(0.0, 1.0);
            let x: f32 = (1..=4)
                .map(|h| (std::f32::consts::TAU * hz(midi) * h as f32 * t).sin() / (h * h) as f32)
                .sum::<f32>()
                * 0.1
                * edge
                * gain(t);
            out.0[i] += pl * x;
            out.1[i] += pr * x;
        }
    }

    fn silence(secs: f64) -> (Vec<f32>, Vec<f32>) {
        let n = (secs * SR as f64) as usize;
        (vec![0.0; n], vec![0.0; n])
    }

    fn mid_side(x: &(Vec<f32>, Vec<f32>)) -> (Vec<f32>, Vec<f32>) {
        x.0.iter()
            .zip(&x.1)
            .map(|(l, r)| ((l + r) * 0.5, (l - r) * 0.5))
            .unzip()
    }

    /// 定理 1.1: 折り畳みは往復で戻り、エネルギーの和が変わらない
    #[test]
    fn folding_round_trips_and_keeps_energy() {
        let slots = 16;
        let x: Vec<u64> = (0..slots as u64 * 9).map(|i| (i * 37) % 101).collect();
        let mut folded = vec![vec![0u64; slots]; 9];
        for (t, v) in x.iter().enumerate() {
            let (m, s) = fold_index(t, slots);
            assert_eq!(unfold_index(m, s, slots), t);
            folded[m][s] = *v;
        }
        let e = |v: &[u64]| v.iter().map(|x| x * x).sum::<u64>();
        assert_eq!(folded.iter().map(|r| e(r)).sum::<u64>(), e(&x));
        // 小節の格子でも、位置 → 時刻 → 位置 で戻る(テンポが変わっても)
        let g = BarGrid::new(&[], &[0.5, 2.5, 4.0, 6.5], 4);
        for m in 0..g.bars.len() {
            for s in 0..slots {
                let t = g.time(m, s as f64 / slots as f64) + 1e-6;
                assert_eq!(g.slot(t, slots), Some((m, s)));
            }
        }
        assert_eq!(g.slot(0.1, slots), None);
    }

    /// 定理 1.2: 拍に張り付いた共通のゲインが観測だけから求まり、割ると位置の方向の変動が消える
    #[test]
    fn depump_removes_beat_locked_gain_exactly() {
        let opts = TensorOptions::default();
        let g = [0.1f32, 0.2, 0.6, 1.0];
        let x = BarPhaseTensor::from_fn(8, 16, 169, 4, &opts, |_, s, b| Cell {
            power: g[s % 4] * (1.0 + (b % 7) as f32),
            pan: 0.3,
            coherence: 1.0,
        });
        let p = estimate_beat_pump(&x);
        assert!(p.significant, "{p:?}");
        assert!((p.depth_db - 10.0).abs() < 1e-3, "{p:?}");
        assert!(p.support() > 0.99);
        let y = depump(&x, &p);
        for m in 0..8 {
            for b in 0..169 {
                let base = y.cell(m, 0, b).power;
                for s in 1..16 {
                    assert!((y.cell(m, s, b).power / base - 1.0).abs() < 1e-4);
                }
                assert_eq!(y.cell(m, 5, b).pan, 0.3);
            }
        }
    }

    /// 減衰する音の連なり(頭が大きく、後ろほど小さい)は、サイドチェインとみなさない
    #[test]
    fn decaying_notes_are_not_a_pump() {
        let g = [1.0f32, 0.6, 0.35, 0.2];
        let x = BarPhaseTensor::from_fn(8, 16, 169, 4, &TensorOptions::default(), |_, s, _| Cell {
            power: g[s % 4],
            ..Default::default()
        });
        assert!(!estimate_beat_pump(&x).significant);
    }

    /// 定理 1.3: トラックを 1 本足したセクションとの差は、足したトラックそのもの(整数なので丸めも無い)
    #[test]
    fn section_difference_recovers_the_added_track() {
        let opts = TensorOptions::default();
        let lead = |s: usize, b: usize| {
            if b == 100 && s.is_multiple_of(2) {
                64.0f32
            } else {
                0.0
            }
        };
        let backing = |s: usize, b: usize| {
            let chord = if [20, 60, 100].contains(&b) {
                32.0f32
            } else {
                0.0
            };
            chord
                + if b == 10 && s.is_multiple_of(4) {
                    128.0
                } else {
                    0.0
                }
        };
        let x = BarPhaseTensor::from_fn(16, 16, 169, 4, &opts, |m, s, b| Cell {
            power: backing(s, b) + if m >= 8 { lead(s, b) } else { 0.0 },
            ..Default::default()
        });
        let t = SectionTomography::new(&x);
        // 足した音が 1 つの帯域だけだと小節の形はあまり変わらないので、区切りは固定して差分だけを確かめる
        let fixed = SectionTomography::with_sections(
            &x,
            vec![
                SectionSpan {
                    bars: 0..8,
                    group: 0,
                },
                SectionSpan {
                    bars: 8..16,
                    group: 1,
                },
            ],
        );
        assert_eq!(t.loop_bars, 1);
        let d = fixed.difference(0, 1);
        for s in 0..16 {
            for b in 0..169 {
                assert_eq!(d[s * 169 + b], lead(s, b));
            }
        }
        assert!(fixed.difference(1, 0).iter().all(|v| *v == 0.0));
        assert_eq!(fixed.layers.len(), 1);
        assert_eq!((fixed.layers[0].from, fixed.layers[0].to), (0, 1));
        // 足した音だけのセルは、足す前のセクションでは鳴っていない
        let a = fixed.activity(9, 0, 10, 128.0);
        assert_eq!(a, vec![1.0, 1.0]);
    }

    /// 定理 1.4: 時変フィルタ(ワブル)が掛かっても、左右の位置はパンだけで決まる
    #[test]
    fn pan_ignores_a_wobbling_filter() {
        let mut x = silence(4.0);
        let (pl, pr) = (0.9f32, 0.4f32);
        add(&mut x, (0.0, 4.0), 45.0, (pl, pr), |t| {
            0.1 + 0.9 * (std::f32::consts::TAU * 4.0 * t).sin().abs()
        });
        let (mid, side) = mid_side(&x);
        let (l, r) = left_right(&mid, Some(&side));
        for i in (0..l.len()).step_by(97) {
            assert!((l[i] - x.0[i]).abs() < 1e-6 && (r[i] - x.1[i]).abs() < 1e-6);
            let e = mid[i] * mid[i] + side[i] * side[i];
            assert!((e - 0.5 * (l[i] * l[i] + r[i] * r[i])).abs() < 1e-6);
        }
        let s = StereoSpectrum::new(&mid, Some(&side), SR, 0.0, &TensorOptions::default());
        let want = (pl * pl - pr * pr) / (pl * pl + pr * pr);
        let b = s.bin(45.0).unwrap();
        for t in (20..380).step_by(7) {
            let c = s.row(t)[b];
            assert!((c.pan() - want).abs() < 0.01, "{t}: {} {want}", c.pan());
            assert!(c.coherence() > 0.99);
        }
        // モノラルなら中央
        let s = StereoSpectrum::new(&mid, None, SR, 0.0, &TensorOptions::default());
        let c = s.row(100)[b];
        assert!(c.pan().abs() < 1e-4 && c.width() < 1e-4);
    }

    /// 定理 1.5: 過半数が同じ値なら、外れ値がどれだけ大きくても中央値は変わらない
    #[test]
    fn median_ignores_outlier_bars() {
        assert_eq!(median(&mut [9e9, 2.0, 2.0, -5.0, 2.0]), 2.0);
        assert_eq!(median(&mut [9e9, 7e9, 2.0, 2.0, 2.0]), 2.0);
        assert_eq!(median(&mut []), 0.0);
        // 16 小節のうち 4 小節に大きな外れ値(フィル・効果音)があっても、代表のテンソルは元のループのまま
        let loop_of = |s: usize, b: usize| ((s * 3 + b) % 5) as f32 + 1.0;
        let x =
            BarPhaseTensor::from_fn(16, 16, 169, 4, &TensorOptions::default(), |m, s, b| Cell {
                power: loop_of(s, b) + if [2, 3, 6, 11].contains(&m) { 1e4 } else { 0.0 },
                ..Default::default()
            });
        let t = SectionTomography::with_sections(
            &x,
            vec![SectionSpan {
                bars: 0..16,
                group: 0,
            }],
        );
        assert_eq!(t.loop_bars, 1);
        for s in 0..16 {
            for b in 0..169 {
                assert_eq!(t.template(0)[s * 169 + b], loop_of(s, b));
            }
        }
    }

    /// サイドチェインの谷で途切れた、伸ばしている和音をつなぎ、本当の弾き直しは残す
    #[test]
    fn pumped_chord_is_joined_and_real_restarts_stay() {
        let bars = 8;
        let secs = bars as f64 * 2.0;
        // 拍(0.5 秒)の頭で 12dB 沈み、0.3 秒かけて戻る
        let duck = |t: f32| {
            let x = (t % 0.5) / 0.3;
            0.25 + 0.75 * x.min(1.0)
        };
        let mut x = silence(secs);
        for m in [60.0, 64.0, 67.0] {
            add(&mut x, (0.0, secs), m, (1.0, 1.0), duck);
        }
        // 弾き直す音: 1 拍ごとに短く切って鳴らす
        for k in 0..bars * 4 {
            let a = k as f64 * 0.5;
            add(&mut x, (a, a + 0.25), 76.0, (1.0, 1.0), |_| 1.0);
        }
        let (mid, _) = mid_side(&x);
        let mut cands = Vec::new();
        for k in 0..bars * 4 {
            let a = k as f64 * 0.5;
            for p in [60u8, 64, 67] {
                // 谷で切れ、戻りかけで弾き直したように見える
                cands.push(note(a + 0.12, a + 0.52, p));
            }
            cands.push(note(a, a + 0.45, 76));
        }
        let opts = RefineOptions::default();
        let a = analyze(&mid, None, SR, 0.0, grid(bars), &opts.tensor);
        assert!(a.pump.significant, "{:?}", a.pump);
        let r = refine_and_cluster_with_tensor(&a, &cands, &opts);
        let count = |p: u8| r.notes.iter().filter(|n| n.note.pitch == p).count();
        for p in [60, 64, 67] {
            assert_eq!(count(p), 1, "{p}");
        }
        assert_eq!(count(76), bars * 4);
        assert_eq!(r.merged, 3 * (bars * 4 - 1));
        // 補正しなければ、谷からの戻りを弾き直しと取り違えて残す
        let r = refine_and_cluster_with_tensor(
            &a,
            &cands,
            &RefineOptions {
                depump: false,
                ..opts
            },
        );
        assert!(r.merged < 3 * (bars * 4 - 1) / 2, "{}", r.merged);
    }

    /// 音域も音色も同じ 2 つの楽器を、左右の位置で分ける
    #[test]
    fn same_register_parts_split_by_pan() {
        let bars = 8;
        let mut x = silence(bars as f64 * 2.0);
        let mut cands = Vec::new();
        let mut left = Vec::new();
        for k in 0..bars * 4 {
            let a = k as f64 * 0.5;
            let (p, q) = (60 + (k % 3) as u8 * 2, 61 + (k % 4) as u8 * 2);
            add(&mut x, (a, a + 0.22), p as f32, (1.0, 0.2), |_| 1.0);
            add(&mut x, (a + 0.25, a + 0.47), q as f32, (0.2, 1.0), |_| 1.0);
            cands.push(note(a, a + 0.22, p));
            left.push(a);
            cands.push(note(a + 0.25, a + 0.47, q));
        }
        let (mid, side) = mid_side(&x);
        let opts = RefineOptions::default();
        let a = analyze(&mid, Some(&side), SR, 0.0, grid(bars), &opts.tensor);
        assert!(!a.pump.significant, "{:?}", a.pump);
        let r = refine_and_cluster_with_tensor(&a, &cands, &opts);
        assert_eq!(r.sources, 2);
        for (n, z) in r.notes.iter().zip(&r.source) {
            let is_left = left.contains(&n.note.start);
            assert_eq!(n.pan > 0.0, is_left, "{n:?}");
            assert_eq!(*z == r.source[0], is_left, "{n:?}");
        }
    }

    /// 後半のセクションで足されたリードは、前半では鳴っていないと分かる
    #[test]
    fn lead_added_in_a_later_section_has_its_own_activity() {
        let bars = 16;
        let secs = bars as f64 * 2.0;
        let mut x = silence(secs);
        let mut cands = Vec::new();
        for m in 0..bars {
            let a = m as f64 * 2.0;
            for p in [48u8, 55] {
                add(&mut x, (a, a + 1.9), p as f32, (1.0, 1.0), |_| 1.0);
                cands.push(note(a, a + 1.9, p));
            }
            if m >= 8 {
                for k in 0..4 {
                    let (t, p) = (a + k as f64 * 0.5, 82 + k as u8 * 2);
                    add(&mut x, (t, t + 0.4), p as f32, (1.0, 1.0), |_| 2.0);
                    cands.push(note(t, t + 0.4, p));
                }
            }
        }
        let (mid, side) = mid_side(&x);
        let opts = RefineOptions::default();
        let a = analyze(&mid, Some(&side), SR, 0.0, grid(bars), &opts.tensor);
        assert_eq!(a.sections.groups, 2, "{:?}", a.sections.sections);
        assert_eq!(a.sections.sections[0].bars, 0..8);
        assert!(a.sections.layers.iter().any(|l| (l.from, l.to) == (0, 1)));
        let r = refine_and_cluster_with_tensor(&a, &cands, &opts);
        for n in &r.notes {
            assert!(n.activity[1] > 0.9, "{n:?}");
            assert_eq!(n.activity[0] < 0.2, n.note.pitch >= 82, "{n:?}");
        }
        let z = |lead: bool| -> std::collections::BTreeSet<usize> {
            r.notes
                .iter()
                .zip(&r.source)
                .filter(|(n, _)| (n.note.pitch >= 82) == lead)
                .map(|(_, z)| *z)
                .collect()
        };
        assert!(z(true).is_disjoint(&z(false)));
    }

    /// 音・音符・拍が無くても落ちない
    #[test]
    fn empty_input_is_fine() {
        let opts = RefineOptions::default();
        for (audio, beats) in [(vec![], vec![]), (vec![0.0; 40_000], vec![0.0, 1.0])] {
            let g = BarGrid::new(&beats, &beats, 4);
            let a = analyze(&audio, None, SR, 0.0, g, &opts.tensor);
            assert!(!a.pump.significant);
            let r = refine_and_cluster_with_tensor(&a, &[], &opts);
            assert_eq!((r.sources, r.merged), (0, 0));
            let r = refine_and_cluster_with_tensor(&a, &[note(0.1, 0.4, 60)], &opts);
            assert_eq!(r.tracks().len(), r.sources);
        }
    }
}
