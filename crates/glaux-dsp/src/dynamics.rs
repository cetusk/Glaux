//! マルチバンドコンプとトランジェントシェイパー。
//!
//! - マルチバンドコンプ: Linkwitz-Riley 4 次(バターワース 2 次の 2 段)で低・中・高の 3 帯域に分け、
//!   帯域ごとにコンプ(ソフトニー 6dB、ステレオリンクのピーク検出)を掛けて足し戻す。
//!   低域には高い方の分かれ目のオールパスを掛けて位相をそろえるので、圧縮しなければ
//!   足し戻した音は元の音と同じ大きさ(周波数特性が平ら)になる。
//!   `upward` を上げると、大きい音を抑えるのに加えて小さい音を持ち上げる(OTT 風の上下両方向の圧縮)
//! - トランジェントシェイパー: 速い包絡と遅い包絡の差で「打点(アタック)」と「余韻(サステイン)」を見分け、
//!   それぞれを持ち上げたり下げたりする。音量のしきい値が無いので、どんな音量の素材にも同じように効く
//!
//! どちらもアロケーションなし(`Copy` の状態だけ)。

use crate::effects::{run_svf_chain, time_coef, CompressorParams, SvfCoeffs, SvfLanes, SvfState};

/// 帯域の数
pub const BANDS: usize = 3;
/// 区間の処理で、途中の結果を置く長さ(サンプル。スタックに置く)
const CHUNK: usize = 64;
/// 帯域のコンプの固定のニー(dB)
const BAND_KNEE_DB: f32 = 6.0;
/// 小さい音を持ち上げる強さ(しきい値までの距離のうち、`upward` 1 で埋める割合)と、持ち上げる上限(dB)
const UP_SLOPE: f32 = 0.75;
const UP_MAX_DB: f32 = 24.0;
/// これより小さい音は持ち上げない(無音・ヒスを大きくしない)。その上の幅(dB)でなめらかに効き始める
const UP_FLOOR_DB: f32 = -60.0;
const UP_FADE_DB: f32 = 12.0;

/// 焼き込み前の値(オートメーションで 1 つ変えたときに作り直す用)
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MultibandRaw {
    pub low_freq: f32,
    pub high_freq: f32,
    pub threshold_db: [f32; BANDS],
    pub ratio: [f32; BANDS],
    pub gain_db: [f32; BANDS],
    pub attack_ms: f32,
    pub release_ms: f32,
    /// 小さい音を持ち上げる量 0..=1(0 = しない)と、それより小さい音を持ち上げるしきい値
    pub upward: f32,
    pub up_threshold_db: f32,
    /// 掛かり具合の全体の量 0..=1(1 = いっぱいに掛ける)
    pub depth: f32,
    /// アタックとリリースの時間の倍率(小さいほど速く追う)
    pub time: f32,
    pub sample_rate: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MultibandParams {
    lp1: SvfCoeffs,
    hp1: SvfCoeffs,
    lp2: SvfCoeffs,
    hp2: SvfCoeffs,
    ap2: SvfCoeffs,
    bands: [CompressorParams; BANDS],
    upward: f32,
    up_threshold_db: f32,
    /// 掛けない側の割合(1 − depth)と、それをなめらかに動かす係数
    dry: f32,
    smooth: f32,
    pub raw: MultibandRaw,
}

impl MultibandParams {
    pub fn new(raw: MultibandRaw) -> Self {
        let sr = raw.sample_rate.max(1.0);
        let lo = raw.low_freq.clamp(40.0, 1000.0);
        // 高い方の分かれ目は低い方の 1 オクターブ上より上に
        let hi = raw.high_freq.clamp(lo * 2.0, 12_000.0);
        let time = raw.time.clamp(0.2, 3.0);
        let bands = std::array::from_fn(|b| CompressorParams {
            threshold_db: raw.threshold_db[b].clamp(-60.0, 0.0),
            ratio: raw.ratio[b].clamp(1.0, 20.0),
            knee_db: BAND_KNEE_DB,
            attack_coef: time_coef(raw.attack_ms * time, sr),
            release_coef: time_coef(raw.release_ms * time, sr),
            makeup: 10.0_f32.powf(raw.gain_db[b].clamp(-24.0, 24.0) / 20.0),
            rms: false,
            rms_coef: 0.0,
            sc_hpf: None,
            sc_hpf_hz: 20.0,
            ext: Default::default(),
        });
        MultibandParams {
            lp1: SvfCoeffs::low_pass(sr, lo),
            hp1: SvfCoeffs::high_pass(sr, lo),
            lp2: SvfCoeffs::low_pass(sr, hi),
            hp2: SvfCoeffs::high_pass(sr, hi),
            ap2: SvfCoeffs::all_pass(sr, hi),
            bands,
            upward: raw.upward.clamp(0.0, 1.0),
            up_threshold_db: raw.up_threshold_db.clamp(-60.0, -6.0),
            dry: 1.0 - raw.depth.clamp(0.0, 1.0),
            smooth: 1.0 - time_coef(5.0, sr),
            raw,
        }
    }

    /// 大きさ `db` の音を持ち上げる量(dB)
    #[inline]
    fn boost_db(&self, db: f32) -> f32 {
        let gate = ((db - UP_FLOOR_DB) / UP_FADE_DB).clamp(0.0, 1.0);
        self.upward * ((self.up_threshold_db - db) * UP_SLOPE).clamp(0.0, UP_MAX_DB) * gate
    }
}

/// 1 チャンネル分の分割フィルタ(LR4 = 2 次を 2 段)
#[derive(Clone, Copy, Debug, Default)]
struct Split {
    lp1: [SvfState; 2],
    hp1: [SvfState; 2],
    lp2: [SvfState; 2],
    hp2: [SvfState; 2],
    ap2: SvfState,
}

impl Split {
    /// (低, 中, 高)
    #[inline]
    fn bands(&mut self, p: &MultibandParams, x: f32) -> [f32; BANDS] {
        let two = |st: &mut [SvfState; 2], c: &SvfCoeffs, v: f32| {
            let v = st[0].process(c, 1.0, v);
            st[1].process(c, 1.0, v)
        };
        let low = two(&mut self.lp1, &p.lp1, x);
        let rest = two(&mut self.hp1, &p.hp1, x);
        // 中・高を分けたときの位相の回りを、低域にも同じだけ与える
        let low = self.ap2.process(&p.ap2, 1.0, low);
        let mid = two(&mut self.lp2, &p.lp2, rest);
        let high = two(&mut self.hp2, &p.hp2, rest);
        [low, mid, high]
    }

    /// どのフィルタも係数が落ち着いているか
    fn settled(&self, p: &MultibandParams) -> bool {
        let two = |st: &[SvfState; 2], c: &SvfCoeffs| st.iter().all(|s| s.settled_at(c));
        two(&self.lp1, &p.lp1)
            && two(&self.hp1, &p.hp1)
            && two(&self.lp2, &p.lp2)
            && two(&self.hp2, &p.hp2)
            && self.ap2.settled_at(&p.ap2)
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct MultibandState {
    split: [Split; 2],
    /// 帯域ごとの減衰量の追従(分離したピーク検出の 1 段目・2 段目、dB)
    y1: [f32; BANDS],
    env: [f32; BANDS],
    /// 持ち上げ: 帯域ごとの音の大きさ(ピークを追って、リリースの速さで下がる)と、いま持ち上げている量(dB)
    level: [f32; BANDS],
    up: [f32; BANDS],
    /// いまの「掛けない側の割合」
    dry: f32,
}

/// 持ち上げと抑えの合計 `db`・帯域のゲイン・掛けない側の割合 `dry` から、帯域に掛ける倍率。
/// 掛けない側にも同じ分割フィルタを通った音を使うので、混ぜても位相の打ち消しが起きない
#[inline]
fn extended_gain(db: f32, makeup: f32, dry: f32) -> f32 {
    let g = 10.0_f32.powf(db / 20.0) * makeup;
    if dry > 0.0 {
        g + (1.0 - g) * dry
    } else {
        g
    }
}

impl MultibandState {
    /// 持ち上げ・全体の量を使っているか(戻りきるまでの間も含む)。使っていなければ従来の計算のまま
    #[inline]
    fn is_extended(&self, p: &MultibandParams) -> bool {
        p.upward > 0.0 || p.dry > 0.0 || self.dry != 0.0 || self.up != [0.0; BANDS]
    }

    /// 帯域 `b` の持ち上げる量(dB)を 1 サンプル進める。`peak` はその帯域の今の大きさ
    #[inline]
    fn step_up(&mut self, p: &MultibandParams, b: usize, peak: f32) -> f32 {
        let c = &p.bands[b];
        let want = if p.upward > 0.0 {
            self.level[b] = peak.max(c.release_coef * self.level[b]);
            p.boost_db(20.0 * self.level[b].max(1e-6).log10())
        } else {
            self.level[b] = 0.0;
            0.0
        };
        let up = c.attack_coef * self.up[b] + (1.0 - c.attack_coef) * want;
        self.up[b] = if want == 0.0 && up < 1e-3 { 0.0 } else { up };
        self.up[b]
    }

    /// 「掛けない側の割合」を 1 サンプル進める
    #[inline]
    fn step_dry(&mut self, p: &MultibandParams) -> f32 {
        let d = self.dry + (p.dry - self.dry) * p.smooth;
        self.dry = if (d - p.dry).abs() < 1e-4 { p.dry } else { d };
        self.dry
    }

    #[inline]
    pub fn process(&mut self, p: &MultibandParams, l: f32, r: f32) -> (f32, f32) {
        let bl = self.split[0].bands(p, l);
        let br = self.split[1].bands(p, r);
        let ext = self.is_extended(p);
        let dry = if ext { self.step_dry(p) } else { 0.0 };
        let (mut ol, mut or) = (0.0, 0.0);
        for b in 0..BANDS {
            let c = &p.bands[b];
            let level = bl[b].abs().max(br[b].abs());
            let want = -c.gain_db(20.0 * level.max(1e-6).log10());
            self.y1[b] = want.max(c.release_coef * self.y1[b] + (1.0 - c.release_coef) * want);
            self.env[b] = c.attack_coef * self.env[b] + (1.0 - c.attack_coef) * self.y1[b];
            let mut g = 10.0_f32.powf(-self.env[b] / 20.0) * c.makeup;
            if ext {
                g = extended_gain(self.step_up(p, b, level) - self.env[b], c.makeup, dry);
            }
            ol += bl[b] * g;
            or += br[b] * g;
        }
        (ol, or)
    }

    /// 区間をまとめて処理する([`Self::process`] を 1 サンプルずつ呼ぶのと同じ結果)。
    /// 左右 × 低い側・高い側の 4 本のフィルタを並べて進め、対数と累乗は要るときだけ取る
    pub fn process_block(&mut self, p: &MultibandParams, l: &mut [f32], r: &mut [f32]) {
        let mut i = 0;
        while i < l.len() && !self.split.iter().all(|s| s.settled(p)) {
            (l[i], r[i]) = self.process(p, l[i], r[i]);
            i += 1;
        }
        // これより小さい音は、ニーに届かず減衰が 0(対数を取らずに分かる)
        let floor = p
            .bands
            .map(|c| 10.0_f32.powf((c.threshold_db - 0.5 * c.knee_db) / 20.0) * 0.999);
        for (l, r) in l[i..].chunks_mut(CHUNK).zip(r[i..].chunks_mut(CHUNK)) {
            let mut bands = [[[0.0f32; 2]; CHUNK]; BANDS];
            self.split_block(p, l, r, &mut bands);
            l.fill(0.0);
            r.fill(0.0);
            let ext = self.is_extended(p);
            let mut dry = [0.0f32; CHUNK];
            if ext {
                for d in &mut dry[..l.len()] {
                    *d = self.step_dry(p);
                }
            }
            for (b, band) in bands.iter().enumerate() {
                let c = &p.bands[b];
                let (mut y1, mut env) = (self.y1[b], self.env[b]);
                if ext {
                    for (((l, r), &[x, y]), dry) in
                        l.iter_mut().zip(r.iter_mut()).zip(band).zip(&dry)
                    {
                        let level = x.abs().max(y.abs());
                        let want = if level < floor[b] {
                            0.0
                        } else {
                            -c.gain_db(20.0 * level.max(1e-6).log10())
                        };
                        y1 = want.max(c.release_coef * y1 + (1.0 - c.release_coef) * want);
                        env = c.attack_coef * env + (1.0 - c.attack_coef) * y1;
                        let g = extended_gain(self.step_up(p, b, level) - env, c.makeup, *dry);
                        *l += x * g;
                        *r += y * g;
                    }
                    self.y1[b] = y1;
                    self.env[b] = env;
                    continue;
                }
                for ((l, r), &[x, y]) in l.iter_mut().zip(r.iter_mut()).zip(band) {
                    let level = x.abs().max(y.abs());
                    let want = if level < floor[b] {
                        0.0
                    } else {
                        -c.gain_db(20.0 * level.max(1e-6).log10())
                    };
                    y1 = want.max(c.release_coef * y1 + (1.0 - c.release_coef) * want);
                    env = c.attack_coef * env + (1.0 - c.attack_coef) * y1;
                    // 1e-7 dB 未満の減衰は、f32 では 1 倍と同じ
                    let g = if env < 1e-7 {
                        c.makeup
                    } else {
                        10.0_f32.powf(-env / 20.0) * c.makeup
                    };
                    *l += x * g;
                    *r += y * g;
                }
                self.y1[b] = y1;
                self.env[b] = env;
            }
        }
    }

    /// [`Split::bands`] を左右まとめて区間に通す(どのフィルタも係数が落ち着いていること)
    #[inline(never)]
    fn split_block(
        &mut self,
        p: &MultibandParams,
        l: &[f32],
        r: &[f32],
        out: &mut [[[f32; 2]; CHUNK]; BANDS],
    ) {
        debug_assert!(self.split.iter().all(|s| s.settled(p)));
        let [a, b] = &mut self.split;
        // 低い方の分かれ目・高い方の分かれ目(それぞれ [左の低い側, 右の低い側, 左の高い側, 右の高い側] × 2 段)
        let mut first: [SvfLanes<4>; 2] =
            std::array::from_fn(|k| SvfLanes::load([&a.lp1[k], &b.lp1[k], &a.hp1[k], &b.hp1[k]]));
        let mut second: [SvfLanes<4>; 2] =
            std::array::from_fn(|k| SvfLanes::load([&a.lp2[k], &b.lp2[k], &a.hp2[k], &b.hp2[k]]));
        let mut align = SvfLanes::load([&a.ap2, &b.ap2]);
        let [low, mid, high] = out;
        for ((((l, r), low), mid), high) in l.iter().zip(r).zip(low).zip(mid).zip(high) {
            let x = first[0].step([*l, *r, *l, *r]);
            let [ll, lr, hl, hr] = first[1].step(x);
            *low = align.step([ll, lr]);
            let x = second[0].step([hl, hr, hl, hr]);
            let [ml, mr, hl, hr] = second[1].step(x);
            *mid = [ml, mr];
            *high = [hl, hr];
        }
        for (k, lanes) in first.iter().enumerate() {
            lanes.store([&mut a.lp1[k], &mut b.lp1[k], &mut a.hp1[k], &mut b.hp1[k]]);
        }
        for (k, lanes) in second.iter().enumerate() {
            lanes.store([&mut a.lp2[k], &mut b.lp2[k], &mut a.hp2[k], &mut b.hp2[k]]);
        }
        align.store([&mut a.ap2, &mut b.ap2]);
    }
}

// ========================= トランジェントシェイパー =========================

/// 打点・余韻をどれだけ変えるかの基準(包絡の差がこれだけあれば設定値いっぱいに効く、dB)
const TRANSIENT_REF_DB: f32 = 6.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TransientParams {
    /// 打点の増減(dB、-12..12)
    pub attack_db: f32,
    /// 余韻の増減(dB、-12..12)
    pub sustain_db: f32,
    /// 包絡の係数: 速い追従(立ち上がり 1ms / 戻り 30ms)、遅い立ち上がり(30ms)、遅い戻り(300ms)
    fast_att: f32,
    fast_rel: f32,
    slow_att: f32,
    slow_rel: f32,
    pub sample_rate: f32,
}

impl TransientParams {
    pub fn new(attack_db: f32, sustain_db: f32, sample_rate: f32) -> Self {
        let sr = sample_rate.max(1.0);
        TransientParams {
            attack_db: attack_db.clamp(-12.0, 12.0),
            sustain_db: sustain_db.clamp(-12.0, 12.0),
            fast_att: time_coef(1.0, sr),
            fast_rel: time_coef(30.0, sr),
            slow_att: time_coef(30.0, sr),
            slow_rel: time_coef(300.0, sr),
            sample_rate: sr,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct TransientState {
    /// 速い包絡(立ち上がりも戻りも速い)
    fast: f32,
    /// 速い包絡を立ち上がりだけ遅く追う包絡(下がるときは速い包絡にそろえる)。速い包絡との差 = 打点
    slow_up: f32,
    /// 速い包絡を戻りだけ遅く追う包絡(上がるときは速い包絡にそろえる)。速い包絡との差 = 余韻
    slow_down: f32,
}

impl TransientState {
    #[inline]
    pub fn process(&mut self, p: &TransientParams, l: f32, r: f32) -> (f32, f32) {
        let x = l.abs().max(r.abs());
        // 速い包絡は波形の山を追う。遅い 2 本は速い包絡から作る(波形の山と谷の揺れを打点と取り違えないように)
        let c = if x > self.fast {
            p.fast_att
        } else {
            p.fast_rel
        };
        self.fast = c * self.fast + (1.0 - c) * x;
        // 立ち上がりだけ遅い: 打点の間は速い包絡より下にいる
        self.slow_up = if self.fast > self.slow_up {
            p.slow_att * self.slow_up + (1.0 - p.slow_att) * self.fast
        } else {
            self.fast
        };
        // 戻りだけ遅い: 減衰していく余韻の間は速い包絡より上にいる
        self.slow_down = if self.fast > self.slow_down {
            self.fast
        } else {
            p.slow_rel * self.slow_down + (1.0 - p.slow_rel) * self.fast
        };
        let db = |v: f32| 20.0 * v.max(1e-6).log10();
        let attack = (db(self.fast) - db(self.slow_up)).clamp(0.0, TRANSIENT_REF_DB);
        let sustain = (db(self.slow_down) - db(self.fast)).clamp(0.0, TRANSIENT_REF_DB);
        let g_db = (p.attack_db * attack + p.sustain_db * sustain) / TRANSIENT_REF_DB;
        let g = 10.0_f32.powf(g_db / 20.0);
        (l * g, r * g)
    }
}

// ============================ ダイナミック EQ ============================

/// 係数を作り直す間隔(サンプル)。間は SVF の係数の補間でつなぐ
const DYN_EQ_UPDATE: u32 = 8;

/// 焼き込み前の値
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DynEqRaw {
    pub freq: f32,
    pub q: f32,
    pub threshold_db: f32,
    pub ratio: f32,
    /// 下げる量の上限(dB)
    pub range_db: f32,
    pub attack_ms: f32,
    pub release_ms: f32,
    pub sample_rate: f32,
}

/// ダイナミック EQ(1 バンドのベル)。帯域の音量がしきい値を超えた分だけ、そのベルを下げる。
/// `source_track` を指定すると、その帯域で別のトラックが鳴っている間だけ下げる(帯域を絞ったダッキング。
/// ボーカルが鳴っている間だけ、伴奏の 2〜4kHz を空けるなど)
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DynEqParams {
    pub raw: DynEqRaw,
    /// 検出の帯域通過(ピークで 0dB)
    detect: SvfCoeffs,
    /// 包絡の係数(速い立ち上がり・50ms の戻り)
    env_att: f32,
    env_rel: f32,
    /// 下げる量のアタック / リリース
    attack: f32,
    release: f32,
    /// 検出に使うトラックの index(u32::MAX = 自分の音)
    pub source_track: u32,
}

impl DynEqParams {
    pub fn new(raw: DynEqRaw, source_track: u32) -> Self {
        let sr = raw.sample_rate.max(1.0);
        let freq = raw.freq.clamp(20.0, sr * 0.45);
        let q = raw.q.clamp(0.3, 10.0);
        let k = 1.0 / q;
        DynEqParams {
            raw: DynEqRaw { freq, q, ..raw },
            detect: SvfCoeffs {
                g: (std::f32::consts::PI * freq / sr).tan(),
                k,
                m0: 0.0,
                m1: k,
                m2: 0.0,
            },
            env_att: time_coef(1.0, sr),
            env_rel: time_coef(50.0, sr),
            attack: time_coef(raw.attack_ms, sr),
            release: time_coef(raw.release_ms, sr),
            source_track,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct DynEqState {
    detect: SvfState,
    bell: [SvfState; 2],
    coeffs: Option<SvfCoeffs>,
    env: f32,
    /// いま下げている量(dB、正)
    reduction: f32,
    count: u32,
}

impl DynEqState {
    /// `key` は検出に使う別トラックの音(`source_track` が自分のときは使わない)
    #[inline]
    pub fn process(&mut self, p: &DynEqParams, l: f32, r: f32, key: f32) -> (f32, f32) {
        let input = if p.source_track == u32::MAX {
            0.5 * (l + r)
        } else {
            key
        };
        let band = self.detect.process(&p.detect, 1.0, input).abs();
        let c = if band > self.env {
            p.env_att
        } else {
            p.env_rel
        };
        self.env = c * self.env + (1.0 - c) * band;
        let raw = &p.raw;
        let over = 20.0 * self.env.max(1e-6).log10() - raw.threshold_db;
        let want = (over.max(0.0) * (1.0 - 1.0 / raw.ratio.max(1.0))).min(raw.range_db.max(0.0));
        let c = if want > self.reduction {
            p.attack
        } else {
            p.release
        };
        self.reduction = c * self.reduction + (1.0 - c) * want;
        if self.count == 0 || self.coeffs.is_none() {
            self.coeffs = Some(SvfCoeffs::bell(
                raw.sample_rate,
                raw.freq,
                raw.q,
                -self.reduction,
            ));
        }
        self.count = (self.count + 1) % DYN_EQ_UPDATE;
        let Some(co) = self.coeffs else {
            return (l, r);
        };
        let smooth = 1.0 / DYN_EQ_UPDATE as f32;
        (
            self.bell[0].process(&co, smooth, l),
            self.bell[1].process(&co, smooth, r),
        )
    }

    /// いま下げている量(dB)。テスト用
    #[cfg(test)]
    fn reduction(&self) -> f32 {
        self.reduction
    }
}

// ============================ 低音の倍音(仮想低音) ============================

/// 仮想低音: `freq` より低い音から倍音を作って足す。スマホ・ノート PC のように低音が出ない機器でも、
/// 倍音の並びから耳が基音を補う(ミッシング・ファンダメンタル)ので、低音があるように聞こえる。
/// 低音を 4 次のローパスで取り出し、非対称に歪ませ(tanh(x + x²/2)。偶数・奇数の倍音が出る)、
/// 1.5·`freq`〜4·`freq` を帯域通過させて `amount` だけ足す。`remove_lows` で元の低音を減らせる
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VirtualBassParams {
    pub freq: f32,
    pub amount: f32,
    pub remove_lows: f32,
    pub sample_rate: f32,
    lp: SvfCoeffs,
    hp: SvfCoeffs,
    band_lo: SvfCoeffs,
    band_hi: SvfCoeffs,
    /// 倍音を作る前の持ち上げ(小さな低音でも倍音が出るように)と、その後の戻し
    drive: f32,
}

impl VirtualBassParams {
    pub fn new(freq: f32, amount: f32, remove_lows: f32, sample_rate: f32) -> Self {
        let sr = sample_rate.max(1.0);
        let f = freq.clamp(30.0, 250.0);
        VirtualBassParams {
            freq: f,
            amount: amount.clamp(0.0, 1.0),
            remove_lows: remove_lows.clamp(0.0, 1.0),
            sample_rate: sr,
            lp: SvfCoeffs::low_pass(sr, f),
            hp: SvfCoeffs::high_pass(sr, f),
            band_lo: SvfCoeffs::high_pass(sr, f * 1.5),
            band_hi: SvfCoeffs::low_pass(sr, f * 4.0),
            drive: 4.0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct VirtualBassState {
    /// [ローパス 2 段, 帯域の下 2 段, 帯域の上] × 左右、元の音のハイパス × 左右
    split: [[SvfState; 5]; 2],
    keep: [SvfState; 2],
}

impl VirtualBassState {
    #[inline]
    pub fn process(&mut self, p: &VirtualBassParams, l: f32, r: f32) -> (f32, f32) {
        let mut out = [l, r];
        for (c, x) in out.iter_mut().enumerate() {
            let st = &mut self.split[c];
            // 低音を取り出す(4 次)
            let low = st[0].process(&p.lp, 1.0, *x);
            let low = st[1].process(&p.lp, 1.0, low);
            // 非対称に歪ませて倍音を作る(x² の項が偶数、tanh の丸みが奇数の倍音)
            let d = low * p.drive;
            let h = (d + 0.5 * d * d).tanh() / p.drive;
            // 作った倍音のうち、元の基音より上(1.5〜4 倍)だけを残す(下は 4 次で、基音を漏らさない)
            let h = st[2].process(&p.band_lo, 1.0, h);
            let h = st[3].process(&p.band_lo, 1.0, h);
            let h = st[4].process(&p.band_hi, 1.0, h);
            // 元の低音を減らす(減らした分は倍音が補う)
            let base = if p.remove_lows > 0.0 {
                let hp = self.keep[c].process(&p.hp, 1.0, *x);
                *x * (1.0 - p.remove_lows) + hp * p.remove_lows
            } else {
                *x
            };
            *x = base + h * p.amount * 3.0;
        }
        (out[0], out[1])
    }

    /// 区間をまとめて処理する([`Self::process`] を 1 サンプルずつ呼ぶのと同じ結果)。フィルタは左右を並べて進める
    pub fn process_block(&mut self, p: &VirtualBassParams, l: &mut [f32], r: &mut [f32]) {
        let targets = [p.lp, p.lp, p.band_lo, p.band_lo, p.band_hi];
        let mut i = 0;
        while i < l.len() && !self.settled(p, &targets) {
            (l[i], r[i]) = self.process(p, l[i], r[i]);
            i += 1;
        }
        for (l, r) in l[i..].chunks_mut(CHUNK).zip(r[i..].chunks_mut(CHUNK)) {
            let n = l.len();
            let [a, b] = &mut self.split;
            let mut chain: [SvfLanes<2>; 5] =
                std::array::from_fn(|k| SvfLanes::load([&a[k], &b[k]]));
            let (mut hl, mut hr) = ([0.0f32; CHUNK], [0.0f32; CHUNK]);
            let (hl, hr) = (&mut hl[..n], &mut hr[..n]);
            hl.copy_from_slice(l);
            hr.copy_from_slice(r);
            run_svf_chain(&mut chain[..2], hl, hr);
            for h in hl.iter_mut().chain(hr.iter_mut()) {
                let d = *h * p.drive;
                *h = (d + 0.5 * d * d).tanh() / p.drive;
            }
            run_svf_chain(&mut chain[2..], hl, hr);
            for (k, lanes) in chain.iter().enumerate() {
                lanes.store([&mut a[k], &mut b[k]]);
            }
            if p.remove_lows > 0.0 {
                let [a, b] = &mut self.keep;
                let mut keep = [SvfLanes::load([&*a, &*b])];
                let (mut kl, mut kr) = ([0.0f32; CHUNK], [0.0f32; CHUNK]);
                let (kl, kr) = (&mut kl[..n], &mut kr[..n]);
                kl.copy_from_slice(l);
                kr.copy_from_slice(r);
                run_svf_chain(&mut keep, kl, kr);
                keep[0].store([a, b]);
                for (x, hp) in l.iter_mut().zip(kl).chain(r.iter_mut().zip(kr)) {
                    *x = *x * (1.0 - p.remove_lows) + *hp * p.remove_lows;
                }
            }
            for (x, h) in l.iter_mut().zip(hl).chain(r.iter_mut().zip(hr)) {
                *x += *h * p.amount * 3.0;
            }
        }
    }

    /// 使うフィルタの係数がどれも落ち着いているか
    fn settled(&self, p: &VirtualBassParams, targets: &[SvfCoeffs; 5]) -> bool {
        self.split
            .iter()
            .all(|ch| ch.iter().zip(targets).all(|(s, t)| s.settled_at(t)))
            && (p.remove_lows <= 0.0 || self.keep.iter().all(|s| s.settled_at(&p.hp)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw() -> MultibandRaw {
        MultibandRaw {
            low_freq: 200.0,
            high_freq: 3000.0,
            threshold_db: [0.0; BANDS],
            ratio: [1.0; BANDS],
            gain_db: [0.0; BANDS],
            attack_ms: 10.0,
            release_ms: 100.0,
            upward: 0.0,
            up_threshold_db: -36.0,
            depth: 1.0,
            time: 1.0,
            sample_rate: 48_000.0,
        }
    }

    /// 大きさ `amp` の正弦を通したときの増減(倍率)
    fn sine_gain(p: &MultibandParams, freq: f32, amp: f32) -> f32 {
        let mut st = MultibandState::default();
        let mut sum = 0.0f64;
        let n = 24_000;
        for i in 0..n {
            let x = (i as f32 * freq * std::f32::consts::TAU / 48_000.0).sin() * amp;
            let (l, _) = st.process(p, x, x);
            if i >= n / 2 {
                sum += (l * l) as f64;
            }
        }
        ((sum / (n / 2) as f64) as f32).sqrt() / (amp / std::f32::consts::SQRT_2)
    }

    fn sine_rms_through(p: &MultibandParams, freq: f32) -> f32 {
        sine_gain(p, freq, 0.25)
    }

    /// 小さい音ほど持ち上げ、大きい音と -60dB より小さい音はそのまま。上限は 24dB
    #[test]
    fn upward_lifts_quiet_sounds_but_not_silence() {
        let gain = |upward: f32, up_threshold_db: f32, f: f32, amp_db: f32| {
            let p = MultibandParams::new(MultibandRaw {
                upward,
                up_threshold_db,
                ..raw()
            });
            20.0 * sine_gain(&p, f, 10.0f32.powf(amp_db / 20.0)).log10()
        };
        for f in [60.0, 800.0, 7900.0] {
            // -44dB は -36dB まで 8dB 足りない → 6dB 上がる。upward 0.5 なら半分
            let g = gain(1.0, -36.0, f, -44.0);
            assert!((g - 6.0).abs() < 0.8, "{f}Hz: {g}");
            let g = gain(0.5, -36.0, f, -44.0);
            assert!((g - 3.0).abs() < 0.5, "{f}Hz: {g}");
            // しきい値より大きい音・ノイズゲートの下の音は変わらない
            assert!(gain(1.0, -36.0, f, -20.0).abs() < 0.3);
            assert!(gain(1.0, -36.0, f, -70.0).abs() < 0.3);
            // しきい値を上げても 24dB まで
            let g = gain(1.0, -6.0, f, -46.0);
            assert!(g > 20.0 && g < 24.1, "{f}Hz: {g}");
        }
        assert_eq!(MultibandParams::new(raw()).boost_db(-45.0), 0.0);
    }

    /// OTT の使い方: 大きい所は下がり、小さい所は上がって、差が縮む。depth 0 なら元の音のまま
    #[test]
    fn ott_narrows_the_range_and_depth_blends_it() {
        let ott = |depth: f32| {
            MultibandParams::new(MultibandRaw {
                threshold_db: [-30.0; BANDS],
                ratio: [6.0; BANDS],
                gain_db: [6.0; BANDS],
                upward: 1.0,
                depth,
                ..raw()
            })
        };
        let db = |p: &MultibandParams, amp: f32| 20.0 * sine_gain(p, 800.0, amp).log10();
        let full = ott(1.0);
        let (loud, quiet) = (db(&full, 0.5), db(&full, 0.006));
        assert!(loud < -8.0 && quiet > 8.0, "{loud} / {quiet}");
        let half = ott(0.5);
        assert!(db(&half, 0.5) > loud + 3.0 && db(&half, 0.5) < 0.0);
        assert!(db(&half, 0.006) < quiet - 3.0 && db(&half, 0.006) > 0.0);
        for amp in [0.5, 0.006] {
            assert!(db(&ott(0.0), amp).abs() < 0.15);
        }
    }

    /// 既定(持ち上げなし・全体の量 1・時間の倍率 1)は、新しいつまみの無い計算とビット単位で同じ。
    /// まとめて処理しても 1 つずつでも同じ音で、使った後に切ると従来の計算に戻る
    #[test]
    fn extended_and_plain_paths_agree() {
        let r = MultibandRaw {
            threshold_db: [-30.0, -24.0, -28.0],
            ratio: [4.0, 3.0, 5.0],
            gain_db: [2.0, 0.0, 3.0],
            ..raw()
        };
        let x: Vec<f32> = (0..24_000)
            .map(|i| {
                let t = i as f32 / 48_000.0;
                let a = if (i / 3000) % 2 == 0 { 0.5 } else { 0.004 };
                a * ((t * 500.0).sin() + (t * 5000.0).sin() + (t * 40_000.0).sin())
            })
            .collect();
        // つまみを途中で変えながら、まとめて / 1 つずつ通す
        let run = |sets: &[MultibandRaw], block: bool| {
            let mut st = MultibandState::default();
            let mut out = Vec::new();
            for (k, x) in x.chunks(x.len() / sets.len()).enumerate() {
                let p = MultibandParams::new(sets[k.min(sets.len() - 1)]);
                let (mut l, mut r) = (x.to_vec(), x.iter().map(|v| v * 0.6).collect::<Vec<_>>());
                if block {
                    for (l, r) in l.chunks_mut(100).zip(r.chunks_mut(100)) {
                        st.process_block(&p, l, r);
                    }
                } else {
                    for (l, r) in l.iter_mut().zip(&mut r) {
                        (*l, *r) = st.process(&p, *l, *r);
                    }
                }
                out.extend(l.into_iter().zip(r));
            }
            (out, st)
        };
        let ott = MultibandRaw {
            upward: 0.8,
            depth: 0.7,
            time: 0.5,
            ..r
        };
        let sets = [r, ott, r, MultibandRaw { depth: 0.4, ..r }];
        let (a, _) = run(&sets, false);
        let (b, _) = run(&sets, true);
        assert!(a == b);
        assert!(a.iter().all(|v| v.0.is_finite() && v.0.abs() < 4.0));
        // 使った後に戻すと、状態も従来の計算に戻る
        let (_, st) = run(&[ott, r], true);
        assert!(!st.is_extended(&MultibandParams::new(r)));
        // 持ち上げの計算を通しても、量が 0 なら倍率は従来と同じ
        for env in [0.0f32, 3.7, 12.0] {
            assert_eq!(
                extended_gain(0.0 - env, 1.3, 0.0),
                10.0_f32.powf(-env / 20.0) * 1.3
            );
        }
    }

    /// `time` はアタックとリリースの時間に掛かる(小さいほど速い)
    #[test]
    fn time_scales_attack_and_release() {
        let of = |time: f32| MultibandParams::new(MultibandRaw { time, ..raw() }).bands[0];
        assert_eq!(of(1.0).attack_coef, time_coef(10.0, 48_000.0));
        assert_eq!(of(0.5).attack_coef, time_coef(5.0, 48_000.0));
        assert_eq!(of(2.0).release_coef, time_coef(200.0, 48_000.0));
    }

    #[test]
    fn bands_sum_back_flat_when_not_compressing() {
        let p = MultibandParams::new(raw());
        for f in [50.0, 200.0, 800.0, 3000.0, 9000.0] {
            let g = sine_rms_through(&p, f);
            assert!(
                (20.0 * g.log10()).abs() < 0.1,
                "{f}Hz: {:.2} dB",
                20.0 * g.log10()
            );
        }
    }

    #[test]
    fn compresses_only_the_chosen_band() {
        // 低域だけ強く圧縮: 80Hz は下がり、1kHz・8kHz は変わらない
        let mut r = raw();
        r.threshold_db[0] = -30.0;
        r.ratio[0] = 10.0;
        let p = MultibandParams::new(r);
        let db = |f: f32| 20.0 * sine_rms_through(&p, f).log10();
        assert!(db(80.0) < -6.0, "{:.1}", db(80.0));
        assert!(db(1000.0).abs() < 0.3, "{:.1}", db(1000.0));
        assert!(db(8000.0).abs() < 0.3, "{:.1}", db(8000.0));
        // 帯域の gain_db はその帯域だけ持ち上げる
        let mut r = raw();
        r.gain_db[2] = 6.0;
        let p = MultibandParams::new(r);
        assert!((20.0 * sine_rms_through(&p, 9000.0).log10() - 6.0).abs() < 0.3);
        assert!((20.0 * sine_rms_through(&p, 300.0).log10()).abs() < 0.5);
    }

    /// 減衰する打撃音(立ち上がり 0.5ms、減衰 150ms)を 4 回
    fn hits() -> Vec<f32> {
        (0..48_000)
            .map(|i| {
                let t = (i % 12_000) as f32 / 48_000.0;
                let env = (t / 0.0005).min(1.0) * (-t / 0.15).exp();
                env * (i as f32 * 200.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.5
            })
            .collect()
    }

    fn energies(p: &TransientParams) -> (f32, f32) {
        let mut st = TransientState::default();
        let (mut head, mut tail) = (0.0f32, 0.0f32);
        for (i, x) in hits().into_iter().enumerate() {
            let (y, _) = st.process(p, x, x);
            let t = i % 12_000;
            if i >= 12_000 {
                if t < 480 {
                    head += y * y;
                } else if t > 4_800 {
                    tail += y * y;
                }
            }
        }
        (head, tail)
    }

    fn dyn_raw() -> DynEqRaw {
        DynEqRaw {
            freq: 3000.0,
            q: 1.5,
            threshold_db: -30.0,
            ratio: 4.0,
            range_db: 12.0,
            attack_ms: 5.0,
            release_ms: 100.0,
            sample_rate: 48_000.0,
        }
    }

    #[test]
    fn dynamic_eq_cuts_only_when_the_band_is_loud() {
        let p = DynEqParams::new(dyn_raw(), u32::MAX);
        let tone =
            |f: f32, a: f32, i: usize| (i as f32 * f * std::f32::consts::TAU / 48_000.0).sin() * a;
        // 3kHz が大きい → 下がる。3kHz が小さい・200Hz だけ大きい → 下げない
        let mut st = DynEqState::default();
        for i in 0..24_000 {
            let x = tone(3000.0, 0.5, i);
            st.process(&p, x, x, 0.0);
        }
        assert!(st.reduction() > 6.0, "{}", st.reduction());
        let mut st = DynEqState::default();
        for i in 0..24_000 {
            let x = tone(3000.0, 0.01, i) + tone(200.0, 0.5, i);
            st.process(&p, x, x, 0.0);
        }
        assert!(st.reduction() < 1.0, "{}", st.reduction());
    }

    #[test]
    fn dynamic_eq_ducks_from_another_track() {
        // 別トラック(key)が 3kHz で鳴っている間だけ、自分の 3kHz を下げる
        let p = DynEqParams::new(dyn_raw(), 0);
        let tone = |i: usize| (i as f32 * 3000.0 * std::f32::consts::TAU / 48_000.0).sin();
        let mut st = DynEqState::default();
        let mut rms = |key_on: bool| {
            let mut sum = 0.0f32;
            for i in 0..24_000 {
                let (y, _) = st.process(
                    &p,
                    tone(i) * 0.1,
                    tone(i) * 0.1,
                    if key_on { tone(i) * 0.5 } else { 0.0 },
                );
                if i > 12_000 {
                    sum += y * y;
                }
            }
            (sum / 12_000.0).sqrt()
        };
        let off = rms(false);
        let on = rms(true);
        assert!(20.0 * (on / off).log10() < -6.0, "{off} → {on}");
    }

    #[test]
    fn virtual_bass_adds_harmonics_of_the_lows() {
        // 50Hz のサイン波に、100〜200Hz の倍音が足される。500Hz 以上には何も足さない
        let p = VirtualBassParams::new(80.0, 1.0, 0.0, 48_000.0);
        let mut st = VirtualBassState::default();
        let x: Vec<f32> = (0..48_000)
            .map(|i| (i as f32 * 50.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.3)
            .collect();
        let y: Vec<f32> = x.iter().map(|v| st.process(&p, *v, *v).0).collect();
        let level = |v: &[f32], f: f32| {
            let (mut re, mut im) = (0.0f32, 0.0f32);
            for (k, s) in v.iter().enumerate() {
                let ph = k as f32 * f * std::f32::consts::TAU / 48_000.0;
                re += s * ph.cos();
                im += s * ph.sin();
            }
            (re * re + im * im).sqrt() / v.len() as f32
        };
        let (x, y) = (&x[24_000..], &y[24_000..]);
        assert!(
            level(y, 100.0) > level(x, 100.0) + 0.005,
            "2 倍音が足される"
        );
        assert!(
            level(y, 150.0) > level(x, 150.0) + 0.002,
            "3 倍音が足される"
        );
        assert!(level(y, 800.0) < 0.002, "高い所には足さない");
        // 元の低音を減らす
        let p = VirtualBassParams::new(80.0, 1.0, 1.0, 48_000.0);
        let mut st = VirtualBassState::default();
        let z: Vec<f32> = (0..48_000)
            .map(|i| {
                st.process(
                    &p,
                    (i as f32 * 30.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.3,
                    0.0,
                )
                .0
            })
            .collect();
        assert!(
            level(&z[24_000..], 30.0) < 0.05,
            "元の 30Hz は減る: {}",
            level(&z[24_000..], 30.0)
        );
    }

    #[test]
    fn transient_shaper_moves_attack_and_sustain_separately() {
        let (h0, t0) = energies(&TransientParams::new(0.0, 0.0, 48_000.0));
        let (h1, t1) = energies(&TransientParams::new(9.0, 0.0, 48_000.0));
        let (h2, t2) = energies(&TransientParams::new(0.0, -9.0, 48_000.0));
        let db = |a: f32, b: f32| 10.0 * (a / b).log10();
        assert!(db(h1, h0) > 2.0, "打点が上がる: {:.1}", db(h1, h0));
        assert!(
            db(t1, t0).abs() < 1.0,
            "余韻はほぼそのまま: {:.1}",
            db(t1, t0)
        );
        assert!(db(t2, t0) < -3.0, "余韻が下がる: {:.1}", db(t2, t0));
        assert!(
            db(h2, h0).abs() < 1.5,
            "打点はほぼそのまま: {:.1}",
            db(h2, h0)
        );
    }
}
