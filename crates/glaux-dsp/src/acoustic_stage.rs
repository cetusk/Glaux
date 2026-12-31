//! 生楽器の「声の後」の段。トラックに 1 つ置き、弦楽器(`acoustic_string`)・擦弦楽器(`acoustic_bow`)・
//! 管楽器(`acoustic_wind`)・打楽器と効果音(`acoustic_perc`)で同じものを使い回す。
//!
//! 声の合算(楽器の 2 か所の振動)→ 共鳴弦(定理 9.4。管楽器と打楽器には無い)→ 胴・ベルの固有の鳴り(定理 9.5)→
//! 3 個の放射点 → [`StudioMicStage`] で 1 回だけ録る。
//! 楽器の種類が変わっても、係数を入れ替えるだけで確保はしない。

use crate::acoustic_bow::AcousticBowParams;
use crate::acoustic_perc::AcousticPercParams;
use crate::acoustic_string::AcousticStringParams;
use crate::acoustic_wind::AcousticWindParams;
use crate::modfx::choice;
use crate::studio_mic::{
    MicKind, Miking, Polar, RoomKind, SourcePoint, StudioMicSetup, StudioMicStage,
};
use crate::waveguide::decay_gain;
use crate::zerobuf::ZeroBuf;
use glaux_core::{ParamMap, ParamSpec};
use std::f32::consts::{PI, TAU};

/// 胴の固有の鳴り 1 つ: 周波数・鋭さ・放射点ごとの強さ(符号は向き)
pub(crate) type Mode = (f32, f32, [f32; 3]);
pub(crate) const MODES: usize = 16;

/// 楽器の体(胴・響板・ベル)からの出方。楽器の種類ごとの表
pub(crate) struct Radiator {
    /// 2 か所の振動の、固有の鳴りへの入り方(いちばん低い鳴りでの値と、いちばん高い鳴りまでの増え方)
    pub shares: [(f32, f32); 2],
    /// 固有の鳴りのほかに、板・管全体から出る割合(放射点 × 2 か所)
    pub direct: [[f32; 2]; 3],
    /// 高い音ほどよく放射する分: 効き始める周波数(Hz)と、それより上に足す倍率
    pub air: (f32, f32),
    /// 放射の低域の切れ目(Hz)と、放射点ごとの高域の切れ目(Hz)
    pub low_cut: f32,
    pub high_cut: [f32; 3],
    pub modes: [Mode; MODES],
    /// 放射点
    pub points: [SourcePoint; 3],
}

pub(crate) const fn pt(x: f32, y: f32, z: f32, hf: f32) -> SourcePoint {
    SourcePoint {
        pos: [x, y, z],
        directivity_hf: hf,
    }
}

/// 録り方のつまみ(`auto`・0 は楽器の既定に読み替える)。擦弦楽器と管楽器で共通
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StudioKnobs {
    pub room: Option<RoomKind>,
    pub miking: Option<Miking>,
    pub mic: Option<MicKind>,
    /// None = `auto`(単一指向)
    pub polar: Option<Polar>,
    /// 0 = 楽器に合った距離
    pub distance_m: f32,
    /// マイクの正面から見た楽器の向き(度、+ で右)
    pub angle_deg: f32,
    pub room_mic: f32,
    pub preamp: f32,
}

impl StudioKnobs {
    /// 選ぶつまみ(部屋・立て方・マイク・指向性)を読む。数のつまみは [`Self::set`] で入れる
    pub(crate) fn from_map(map: &ParamMap, specs: &'static [ParamSpec]) -> Self {
        StudioKnobs {
            room: match choice(map, specs, "room") {
                "dead_booth" => Some(RoomKind::DeadBooth),
                "wood_room" => Some(RoomKind::WoodRoom),
                "drum_room" => Some(RoomKind::DrumRoom),
                "dry_close" => Some(RoomKind::DryClose),
                _ => None,
            },
            miking: match choice(map, specs, "miking") {
                "mono_close" => Some(Miking::MonoClose),
                "xy" => Some(Miking::Xy),
                "ortf" => Some(Miking::Ortf),
                "ab_spaced" => Some(Miking::AbSpaced),
                "ms" => Some(Miking::Ms),
                _ => None,
            },
            mic: match choice(map, specs, "mic") {
                "condenser" => Some(MicKind::Condenser),
                "ribbon" => Some(MicKind::Ribbon),
                "dynamic" => Some(MicKind::Dynamic),
                "small_diaphragm" => Some(MicKind::SmallDiaphragm),
                _ => None,
            },
            polar: Polar::parse(choice(map, specs, "polar")),
            distance_m: 0.0,
            angle_deg: 0.0,
            room_mic: 0.0,
            preamp: 0.0,
        }
    }

    /// 数のつまみを入れる(範囲に収める)。知らない名前なら false
    pub(crate) fn set(&mut self, name: &str, v: f32) -> bool {
        match name {
            "distance_m" => self.distance_m = v.clamp(0.0, 2.5),
            "angle_deg" => self.angle_deg = v.clamp(-90.0, 90.0),
            "room_mic" => self.room_mic = v.clamp(0.0, 1.0),
            "preamp" => self.preamp = v.clamp(0.0, 1.0),
            _ => return false,
        }
        true
    }

    /// 楽器の既定(部屋・立て方・マイク・距離)と合わせた録り方
    pub(crate) fn setup(
        &self,
        (room, miking, mic, distance): (RoomKind, Miking, MicKind, f32),
    ) -> StudioMicSetup {
        StudioMicSetup {
            room: self.room.unwrap_or(room),
            miking: self.miking.unwrap_or(miking),
            mic: self.mic.unwrap_or(mic),
            polar: self.polar.unwrap_or(Polar::Cardioid),
            distance_m: if self.distance_m > 0.0 {
                self.distance_m
            } else {
                distance
            },
            angle_deg: self.angle_deg,
            room_mic: self.room_mic,
            width: 1.0,
            preamp: self.preamp,
            mix: 1.0,
        }
    }
}

/// 段が鳴らす楽器(焼き込み済みのつまみ)
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AcousticPatch {
    String(AcousticStringParams),
    Bow(AcousticBowParams),
    Wind(AcousticWindParams),
    Perc(AcousticPercParams),
}

impl From<&AcousticStringParams> for AcousticPatch {
    fn from(p: &AcousticStringParams) -> Self {
        AcousticPatch::String(*p)
    }
}

impl From<&AcousticBowParams> for AcousticPatch {
    fn from(p: &AcousticBowParams) -> Self {
        AcousticPatch::Bow(*p)
    }
}

impl From<&AcousticWindParams> for AcousticPatch {
    fn from(p: &AcousticWindParams) -> Self {
        AcousticPatch::Wind(*p)
    }
}

impl From<&AcousticPercParams> for AcousticPatch {
    fn from(p: &AcousticPercParams) -> Self {
        AcousticPatch::Perc(*p)
    }
}

impl AcousticPatch {
    /// この音源の声を受ける段が要る音源なら、そのつまみ
    pub fn of(inst: &crate::InstrumentParams) -> Option<AcousticPatch> {
        match inst {
            crate::InstrumentParams::AcousticString(p) => Some(p.into()),
            crate::InstrumentParams::AcousticBow(p) => Some(p.into()),
            crate::InstrumentParams::AcousticWind(p) => Some(p.into()),
            crate::InstrumentParams::AcousticPerc(p) => Some(p.into()),
            _ => None,
        }
    }

    fn same_model(&self, other: &AcousticPatch) -> bool {
        match (self, other) {
            (AcousticPatch::String(a), AcousticPatch::String(b)) => a.model == b.model,
            (AcousticPatch::Bow(a), AcousticPatch::Bow(b)) => a.model == b.model,
            (AcousticPatch::Wind(a), AcousticPatch::Wind(b)) => a.model == b.model,
            (AcousticPatch::Perc(a), AcousticPatch::Perc(b)) => a.model == b.model,
            _ => false,
        }
    }

    fn radiator(&self) -> &'static Radiator {
        match self {
            AcousticPatch::String(p) => p.model.radiator(),
            AcousticPatch::Bow(p) => p.model.radiator(),
            AcousticPatch::Wind(p) => p.model.radiator(),
            AcousticPatch::Perc(p) => p.model.radiator(),
        }
    }

    fn body_size(&self) -> f32 {
        match self {
            AcousticPatch::String(p) => p.body_size,
            AcousticPatch::Bow(p) => p.body_size,
            AcousticPatch::Wind(p) => p.body_size,
            // 胴の大きさは、鳴りの量ではなく高さで変わる
            AcousticPatch::Perc(_) => 0.5,
        }
    }

    /// 胴の固有の鳴りの高さの倍率
    fn body_scale(&self) -> f32 {
        match self {
            AcousticPatch::Perc(p) => p.body_scale(),
            _ => 1.0,
        }
    }

    fn sympathetic(&self) -> f32 {
        match self {
            AcousticPatch::String(p) => p.sympathetic,
            // 弾き続ける間ずっと入るので、弾いて消えていく弦より控えめに
            AcousticPatch::Bow(p) => 0.3 * p.sympathetic,
            AcousticPatch::Wind(_) | AcousticPatch::Perc(_) => 0.0,
        }
    }

    fn pedal(&self) -> f32 {
        match self {
            AcousticPatch::String(p) => p.pedal,
            _ => 0.0,
        }
    }

    /// 共鳴する弦を持つか
    fn sings(&self) -> bool {
        !matches!(self, AcousticPatch::Wind(_) | AcousticPatch::Perc(_))
    }

    /// `i` 番目の共鳴弦の高さ(MIDI)と長さ(60dB 減るまでの秒)
    fn sympathetic_string(&self, i: usize, pedal: f32, held: u128) -> (f32, f32) {
        match self {
            AcousticPatch::String(p) => p.model.sympathetic_string(i, pedal, held),
            AcousticPatch::Bow(p) => p.model.sympathetic_string(i),
            AcousticPatch::Wind(_) | AcousticPatch::Perc(_) => (60.0, 0.03),
        }
    }

    /// 録り方(`auto` は楽器の既定に)
    pub fn studio(&self) -> StudioMicSetup {
        match self {
            AcousticPatch::String(p) => p.studio(),
            AcousticPatch::Bow(p) => p.studio(),
            AcousticPatch::Wind(p) => p.studio(),
            AcousticPatch::Perc(p) => p.studio(),
        }
    }
}

/// 同時に計算する幅
pub(crate) const LANES: usize = 4;
pub(crate) type Lane = [f32; LANES];

/// 回りながら減る共鳴の集まり(定理 9.4・9.5)。`N` × 4 個
#[derive(Clone, Debug)]
pub(crate) struct Resonators<const N: usize> {
    pub re: [Lane; N],
    pub im: [Lane; N],
    /// 1 サンプルの回転 × 減り(実部・虚部)
    pub turn: [[Lane; 2]; N],
}

impl<const N: usize> Resonators<N> {
    pub fn new() -> Self {
        Resonators {
            re: [[0.0; LANES]; N],
            im: [[0.0; LANES]; N],
            turn: [[[0.0; LANES]; 2]; N],
        }
    }

    /// `i` 番目の周波数(Hz)と 1 サンプルの倍率 `r`(1 未満)
    fn set(&mut self, i: usize, hz: f32, r: f32, sr: f32) {
        let (sin, cos) = (TAU * hz.min(0.45 * sr) / sr).sin_cos();
        let r = r.clamp(0.0, 0.999_999);
        self.turn[i / LANES][0][i % LANES] = r * cos;
        self.turn[i / LANES][1][i % LANES] = r * sin;
    }

    fn clear(&mut self) {
        self.re = [[0.0; LANES]; N];
        self.im = [[0.0; LANES]; N];
    }

    /// 1 サンプル進める(`input` は組ごとの入力)
    #[inline(always)]
    fn step(&mut self, input: impl Fn(usize) -> Lane) {
        self.step_first(N, input);
    }

    /// 初めの `groups` 組だけ 1 サンプル進める
    #[inline(always)]
    pub fn step_first(&mut self, groups: usize, input: impl Fn(usize) -> Lane) {
        for g in 0..groups.min(N) {
            let x = input(g);
            let [c, s] = &self.turn[g];
            let (re, im) = (&mut self.re[g], &mut self.im[g]);
            for k in 0..LANES {
                let a = c[k] * re[k] - s[k] * im[k] + x[k];
                im[k] = s[k] * re[k] + c[k] * im[k];
                re[k] = a;
            }
        }
    }
}

/// 組ごとの値に出口の重みを掛けて足す
#[inline(always)]
pub(crate) fn collect<const O: usize>(v: &[Lane], out: &[[Lane; O]]) -> [f32; O] {
    let mut sum = [[0.0f32; LANES]; O];
    for (v, out) in v.iter().zip(out) {
        for (sum, w) in sum.iter_mut().zip(out) {
            for k in 0..LANES {
                sum[k] += v[k] * w[k];
            }
        }
    }
    sum.map(|s| s[0] + s[1] + s[2] + s[3])
}

/// 共鳴弦の数
pub(crate) const STRINGS: usize = 64;
/// 共鳴弦の数(4 個ずつ)
const BANK: usize = STRINGS / LANES;
/// 胴の固有の鳴りの数(4 個ずつ)
const BODY: usize = MODES / LANES;
/// まとめて計算する長さ(サンプル)
const CHUNK: usize = 64;

/// トラックに 1 つ置く、共鳴弦・胴・録音。声の合算(2 か所の振動)を、録った左右の音に置き換える。
/// [`Self::new`] だけがメモリを確保する
pub struct AcousticStage {
    /// 今の係数を作ったときの値(つまみ・ペダル・押さえている鍵)
    seen: Option<(AcousticPatch, f32, u128)>,
    /// 共鳴弦(管楽器には無い)
    bank_on: bool,
    bank: Resonators<BANK>,
    /// 共鳴弦の、2 か所への出方と、入る強さ
    bank_out: [[Lane; 2]; BANK],
    bank_in: f32,
    body: Resonators<BODY>,
    /// 固有の鳴りの入り方(2 か所)と、放射点ごとの出方
    body_in: [[Lane; 2]; BODY],
    body_out: [[Lane; 3]; BODY],
    direct: [[f32; 2]; 3],
    /// 高い音ほどよく放射する分(係数・倍率と、放射点ごとの状態)
    air: (f32, f32),
    air_s: [f32; 3],
    /// 放射の低域・高域の切れ目(係数と、放射点ごとの状態)
    low: f32,
    low_s: [f32; 3],
    high: [f32; 3],
    high_s: [[f32; 2]; 3],
    mic: StudioMicStage,
    sample_rate: f32,
    awake: bool,
    quiet: u32,
}

impl AcousticStage {
    pub fn new(sample_rate: f32) -> Self {
        Self::with_buf(sample_rate, ZeroBuf::new(Self::buf_len(sample_rate)))
    }

    /// `sample_rate` で使う遅延線の長さ(サンプル)
    pub fn buf_len(sample_rate: f32) -> usize {
        StudioMicStage::buf_len(sample_rate.max(8000.0))
    }

    /// 0 で埋まった `buf`(長さは [`Self::buf_len`] 以上)を遅延線に使って作る
    pub fn with_buf(sample_rate: f32, buf: ZeroBuf) -> Self {
        let sr = sample_rate.max(8000.0);
        AcousticStage {
            seen: None,
            bank_on: false,
            bank: Resonators::new(),
            bank_out: [[[0.0; LANES]; 2]; BANK],
            bank_in: 0.0,
            body: Resonators::new(),
            body_in: [[[0.0; LANES]; 2]; BODY],
            body_out: [[[0.0; LANES]; 3]; BODY],
            direct: [[0.0; 2]; 3],
            air: (0.0, 0.0),
            air_s: [0.0; 3],
            low: 0.0,
            low_s: [0.0; 3],
            high: [0.0; 3],
            high_s: [[0.0; 2]; 3],
            mic: StudioMicStage::with_buf(
                StudioMicSetup::default(),
                &[SourcePoint::CENTER; 3],
                sr,
                buf,
            ),
            sample_rate: sr,
            awake: false,
            quiet: 0,
        }
    }

    /// サンプルレートを合わせる(変わらなければ何もしない)。確保しない。遅延線が足りなければ false(使えない)
    pub fn set_sample_rate(&mut self, sample_rate: f32) -> bool {
        let sr = sample_rate.max(8000.0);
        if sr == self.sample_rate {
            return true;
        }
        if !self.mic.set_sample_rate(sr) {
            return false;
        }
        self.awake = true;
        self.reset();
        self.sample_rate = sr;
        self.seen = None;
        true
    }

    /// 置き場の大きさ(バイト)
    pub fn bytes(&self) -> usize {
        std::mem::size_of::<Self>() - std::mem::size_of::<StudioMicStage>() + self.mic.bytes()
    }

    /// 鳴っている(響きが残っている)か
    pub fn is_awake(&self) -> bool {
        self.awake
    }

    /// つまみ・ペダル(`pedal` は鍵盤で踏んでいるペダル。つまみの `pedal` と大きい方)・押さえている鍵(MIDI の高さの
    /// ビット)を反映する。変わったものだけ計算し直す(確保しない)
    pub fn follow(&mut self, p: impl Into<AcousticPatch>, pedal: f32, held: u128) {
        let p: AcousticPatch = p.into();
        let pedal = p.pedal().max(pedal.clamp(0.0, 1.0));
        let now = (p, pedal, held);
        if self.seen == Some(now) {
            return;
        }
        let was = self.seen.replace(now).filter(|w| w.0.same_model(&p));
        let changed =
            |f: fn(&AcousticPatch) -> f32| was.as_ref().map_or(true, |w| f(&w.0) != f(&p));
        if changed(AcousticPatch::body_size) || changed(AcousticPatch::body_scale) {
            self.set_body(p.radiator(), p.body_size(), p.body_scale());
        }
        if changed(AcousticPatch::sympathetic) {
            self.bank_in = 2.0 * p.sympathetic() / self.sample_rate;
        }
        if was.map_or(true, |w| (w.1, w.2) != (pedal, held)) {
            self.set_bank(&p, pedal, held);
        }
        if was.is_none() {
            self.mic.set_sources(&p.radiator().points);
        }
        if was.map(|w| w.0.studio()) != Some(p.studio()) {
            self.mic.set_setup(p.studio());
        }
    }

    fn set_body(&mut self, s: &Radiator, size: f32, scale: f32) {
        let sr = self.sample_rate;
        // 0.5 で 1 倍
        let amount = 4.0 * size * size;
        for (i, &(hz, q, out)) in s.modes.iter().enumerate() {
            let hz = hz * scale;
            // 幅が hz / q になる減り方。山の高さが 1 になるように入れる
            let r = (-PI * hz / (q * sr)).exp();
            self.body.set(i, hz, r, sr);
            let (g, k) = (i / LANES, i % LANES);
            // 低い鳴りほど・高い鳴りほどよく入る側を分ける
            let x = i as f32 / (MODES - 1) as f32;
            for (side, (base, slope)) in s.shares.into_iter().enumerate() {
                self.body_in[g][side][k] = 2.0 * (1.0 - r) * (base + slope * x) * amount;
            }
            for (o, w) in out.into_iter().enumerate() {
                self.body_out[g][o][k] = w;
            }
        }
        self.direct = s.direct;
        let coef = |hz: f32| 1.0 - (-TAU * hz.min(0.45 * sr) / sr).exp();
        self.air = (coef(s.air.0), s.air.1);
        self.low = coef(s.low_cut);
        self.high = s.high_cut.map(coef);
    }

    /// 共鳴弦の高さと減り方
    fn set_bank(&mut self, p: &AcousticPatch, pedal: f32, held: u128) {
        let sr = self.sample_rate;
        self.bank_on = p.sings();
        if !self.bank_on {
            self.bank.clear();
            return;
        }
        for i in 0..BANK * LANES {
            let (pitch, t) = p.sympathetic_string(i, pedal, held);
            let hz = 440.0 * 2.0_f32.powf((pitch - 69.0) / 12.0);
            self.bank.set(i, hz, decay_gain(1.0, t, sr), sr);
            let x = i as f32 / (BANK * LANES - 1) as f32;
            // 符号はそろえる(鳴らした音と同じ高さの弦が打ち消して、踏むと小さくなる音が出ないように)
            self.bank_out[i / LANES][0][i % LANES] = 1.0 - 0.7 * x;
            self.bank_out[i / LANES][1][i % LANES] = 0.3 + 0.7 * x;
        }
    }

    /// 響きの残りを消して、最初の状態に戻す(確保しない)
    pub fn reset(&mut self) {
        if !self.awake {
            return;
        }
        self.awake = false;
        self.quiet = 0;
        self.bank.clear();
        self.body.clear();
        self.air_s = [0.0; 3];
        self.low_s = [0.0; 3];
        self.high_s = [[0.0; 2]; 3];
        self.mic.reset();
    }

    /// 声の合算(`mid`・`side`)を、録った音に置き換える。[`Self::follow`] の後に呼ぶ
    pub fn process_block(&mut self, mid: &mut [f32], side: &mut [f32]) {
        for (mid, side) in mid.chunks_mut(CHUNK).zip(side.chunks_mut(CHUNK)) {
            let silent = mid.iter().chain(side.iter()).all(|v| *v == 0.0);
            if silent && !self.awake {
                continue;
            }
            self.awake = true;
            let n = mid.len().min(side.len());
            let mut src = [[0.0f32; CHUNK]; 3];
            for (i, (m, s)) in mid.iter().zip(side.iter()).enumerate() {
                let out = self.radiate(m + s, m - s);
                for (s, o) in src.iter_mut().zip(out) {
                    s[i] = o;
                }
            }
            let [a, b, c] = &src;
            let (mut l, mut r) = ([0.0f32; CHUNK], [0.0f32; CHUNK]);
            self.mic
                .process_multi_source(&[&a[..n], &b[..n], &c[..n]], &mut l[..n], &mut r[..n]);
            let mut peak = 0.0f32;
            for (((m, s), l), r) in mid.iter_mut().zip(side.iter_mut()).zip(&l).zip(&r) {
                *m = 0.5 * (l + r);
                *s = 0.5 * (l - r);
                peak = peak.max(l.abs()).max(r.abs());
            }
            // 入力が無く、響きも消えてしばらくたったら休む
            if silent && peak < 1e-6 {
                self.quiet += n as u32;
                if self.quiet as f32 > 0.5 * self.sample_rate {
                    self.reset();
                }
            } else {
                self.quiet = 0;
            }
        }
    }

    /// 2 か所の振動 → 共鳴弦 → 胴 → 3 つの放射点
    #[inline(always)]
    fn radiate(&mut self, a: f32, b: f32) -> [f32; 3] {
        let x = if self.bank_on {
            let u = (a + b) * self.bank_in;
            self.bank.step(|_| [u; LANES]);
            let sung = collect(&self.bank.re, &self.bank_out);
            [a + sung[0], b + sung[1]]
        } else {
            [a, b]
        };
        let input = &self.body_in;
        self.body.step(|g| {
            let [p, q] = &input[g];
            std::array::from_fn(|k| x[0] * p[k] + x[1] * q[k])
        });
        let mut out = collect(&self.body.im, &self.body_out);
        for (j, o) in out.iter_mut().enumerate() {
            let y = self.direct[j][0] * x[0] + self.direct[j][1] * x[1];
            // 板は小さいので、低い音は放射しにくい。高い音は点ごとに減り方が違う
            let low = &mut self.low_s[j];
            *low += self.low * (y - *low);
            let y = y - *low;
            let air = &mut self.air_s[j];
            *air += self.air.0 * (y - *air);
            let mut y = y + self.air.1 * (y - *air);
            for s in &mut self.high_s[j] {
                *s += self.high[j] * (y - *s);
                y = *s;
            }
            *o += y;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::acoustic_trial::{params, rms, Play};
    use crate::{bake_instrument, InstrumentParams};
    use glaux_core::{Device, ParamValue};

    /// 楽器(音源・種類・弾く高さ)
    const CASES: [(&str, &str, u8); 8] = [
        ("acoustic_string", "grand_piano", 60),
        ("acoustic_string", "steel_guitar", 52),
        ("acoustic_bow", "violin", 67),
        ("acoustic_bow", "contrabass", 36),
        ("acoustic_wind", "trumpet", 65),
        ("acoustic_wind", "saxophone", 60),
        ("acoustic_perc", "snare_drum", 38),
        ("acoustic_perc", "kick_tom", 36),
    ];

    fn aimed(inst: &str, model: &str, polar: Option<&str>, angle: Option<f64>) -> InstrumentParams {
        let mut d = Device::builtin(inst);
        let mut set = |k: &str, v| d.params.insert(k.into(), v);
        set("model", ParamValue::Enum(model.into()));
        if let Some(p) = polar {
            set("polar", ParamValue::Enum(p.into()));
        }
        if let Some(a) = angle {
            set("angle_deg", ParamValue::Float(a));
        }
        bake_instrument(Some(&d)).1
    }

    fn studio(p: &InstrumentParams) -> StudioMicSetup {
        AcousticPatch::of(p).unwrap().studio()
    }

    fn record(p: &InstrumentParams, key: u8) -> (Vec<f32>, Vec<f32>) {
        Play {
            secs: 0.4,
            ..Play::new(p, key, 0.8)
        }
        .wet()
    }

    /// 元の音に対する、差の大きさの割合
    fn differs(a: &(Vec<f32>, Vec<f32>), b: &(Vec<f32>, Vec<f32>)) -> f32 {
        let d: Vec<f32> = (a.0.iter().zip(&b.0))
            .chain(a.1.iter().zip(&b.1))
            .map(|(a, b)| a - b)
            .collect();
        rms(&d) / rms(&a.0).max(rms(&a.1)).max(1e-9)
    }

    /// 既定(`auto`・0°)は、つまみを足す前の録り方(単一指向・正面)と 1 ビットも変わらない
    #[test]
    fn default_polar_and_angle_keep_the_old_recording_bit_for_bit() {
        for (inst, model, key) in CASES {
            let old = params(inst, model, &[]);
            let s = studio(&old);
            assert_eq!(s.polar, Polar::Cardioid, "{model}");
            assert_eq!(s.angle_deg.to_bits(), 0.0f32.to_bits(), "{model}");
            let base = record(&old, key);
            for (polar, angle) in [("auto", 0.0), ("cardioid", 0.0)] {
                let p = aimed(inst, model, Some(polar), Some(angle));
                assert_eq!(studio(&p), s, "{model} {polar}");
                assert!(record(&p, key) == base, "{model} {polar}");
            }
        }
    }

    /// 指向性と角度は、4 つの音源の録り方に届いて音を変える
    #[test]
    fn polar_and_angle_change_the_recording() {
        for (inst, model, key) in CASES {
            let base = record(&params(inst, model, &[]), key);
            for (name, polar) in [
                ("omni", Polar::Omni),
                ("figure8", Polar::Figure8),
                ("supercardioid", Polar::Supercardioid),
            ] {
                let p = aimed(inst, model, Some(name), None);
                assert_eq!(studio(&p).polar, polar, "{model}");
                let d = differs(&base, &record(&p, key));
                assert!(d > 0.01, "{model} {name}: {d}");
            }
            let turned = [-60.0, 60.0].map(|a| {
                let p = aimed(inst, model, None, Some(a));
                assert_eq!(studio(&p).angle_deg, a as f32, "{model}");
                let x = record(&p, key);
                let d = differs(&base, &x);
                assert!(d > 0.02, "{model} {a}°: {d}");
                x
            });
            let d = differs(&turned[0], &turned[1]);
            assert!(d > 0.01, "{model} 左右の向き: {d}");
        }
    }

    /// 角度は鳴らしている途中(オートメーション・ドラッグ中の試聴)でも動かせて、範囲に収まる
    #[test]
    fn angle_is_continuous_and_clamped() {
        for (inst, model, _) in CASES {
            let mut p = params(inst, model, &[]);
            for (v, want) in [
                (33.0, 33.0),
                (400.0, 90.0),
                (-400.0, -90.0),
                (f32::NAN, 0.0),
            ] {
                assert!(p.set_continuous("angle_deg", v), "{model}");
                assert_eq!(studio(&p).angle_deg, want, "{model} {v}");
            }
            // 選ぶつまみは連続の値では動かない
            assert!(!p.set_continuous("polar", 1.0), "{model}");
        }
    }
}
