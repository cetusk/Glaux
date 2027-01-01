//! 減算方式シンセ `subtractive`。
//!
//! PolyBLEP オシレータ(saw / square はエイリアシング低減済み、triangle は帯域制限した矩形の積分)
//! → SVF(TPT 型)フィルタ → ADSR。フィルタエンベロープでアタック時に
//! カットオフが開く、いわゆる「アナログシンセの基本形」。
//! 2 本目のオシレータ(ずらした音程・ハードシンク)、矩形波のパルス幅(変調も)、音程のエンベロープ、
//! ゲーム機の金属的な雑音(lfsr)を足せる。どれも既定では使わず、計算も飛ばす(従来と同じ音・同じ速さ)。
//! 左右の広がり・揺らぎ・フィルタの種類・LFO などの共通部品は [`crate::tone`]。

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Waveform {
    Saw,
    Square,
    Triangle,
    Sine,
}

impl Waveform {
    pub fn parse(s: &str) -> Waveform {
        match s {
            "square" => Waveform::Square,
            "triangle" => Waveform::Triangle,
            "sine" => Waveform::Sine,
            _ => Waveform::Saw,
        }
    }
}

/// 雑音の色
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NoiseColor {
    /// 全帯域が同じ強さ(シャーッ)
    White,
    /// 高い方ほど弱い(-3dB/オクターブ。雨・テープのヒス)
    Pink,
    /// さらに低い方に寄る(-6dB/オクターブ。風・ゴー)
    Brown,
    /// ゲーム機の音源の、短い周期で繰り返すシフトレジスタの雑音(弾いた高さで鳴る金属的なビー・ジー)
    Lfsr,
}

impl NoiseColor {
    pub fn parse(s: &str) -> NoiseColor {
        match s {
            "pink" => NoiseColor::Pink,
            "brown" => NoiseColor::Brown,
            "lfsr" => NoiseColor::Lfsr,
            _ => NoiseColor::White,
        }
    }
}

/// 焼き込み済みパラメータ(1 トラック分)。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SubtractiveParams {
    pub waveform: Waveform,
    /// Hz
    pub cutoff: f32,
    /// 0..=0.95
    pub resonance: f32,
    /// 秒
    pub attack: f32,
    pub decay: f32,
    /// 0..=1
    pub sustain: f32,
    pub release: f32,
    /// エンベロープでカットオフを開く量 0..=1(1 で約 +3 オクターブ)
    pub filter_env: f32,
    /// ユニゾン本数 1..=7(supersaw)
    pub unison: u8,
    /// ユニゾンのデチューン幅(セント)
    pub detune_cents: f32,
    /// 1 オクターブ下のサブオシレータ量 0..=1
    pub sub: f32,
    /// ノイズ量 0..=1
    pub noise: f32,
    /// ノイズの色
    pub noise_color: NoiseColor,
    /// 元の波形の量 0..=1(0 で雑音とサブだけ。レコードノイズ・風・ライザー)
    pub osc_level: f32,
    /// レコードのパチパチ(まれな短いクリック)の多さ 0..=1
    pub crackle: f32,
    /// リニアゲイン(dB から変換済み)
    pub gain: f32,
    /// 矩形波のパルス幅 0.05..=0.95(0.5 で対称 = 従来)。2 本目のオシレータの矩形波にも効く
    pub pulse_width: f32,
    /// 2 本目のオシレータの量 0..=1(0 = 使わない)
    pub osc2_level: f32,
    pub osc2_waveform: Waveform,
    /// 2 本目の音程のずれ(半音)と、細かいずれ(セント)
    pub osc2_semi: f32,
    pub osc2_detune: f32,
    /// 元の波形の周期ごとに 2 本目の位相を頭に戻す(ハードシンク)
    pub osc2_sync: bool,
    /// 広がり・揺らぎ・フィルタの種類・LFO など(既定値は従来と同じ音)
    pub tone: crate::tone::ToneParams,
}

impl SubtractiveParams {
    /// 2 本目のオシレータの高さの、元の波形に対する比
    fn osc2_ratio(&self) -> f32 {
        ((self.osc2_semi + self.osc2_detune * 0.01) / 12.0).exp2()
    }

    /// 2 本目のオシレータかパルス幅を使っているか(使っていなければ従来の計算のまま)
    fn is_extended(&self) -> bool {
        self.osc2_level > 0.0
            || (self.waveform == Waveform::Square
                && (self.pulse_width != 0.5 || self.tone.mods.iter().any(|m| m.depth[PW] != 0.0)))
    }
}

/// モジュレーターの行き先([`crate::tone::MOD_DEST_NAMES`])のパルス幅の番号
const PW: usize = crate::tone::MOD_DESTS - 1;
/// パルス幅の範囲(これより細いと音が消える)
const PW_RANGE: (f32, f32) = (0.05, 0.95);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum EnvStage {
    Attack,
    Decay,
    Release,
}

const MAX_UNISON: usize = crate::tone::MAX_UNISON;

/// ノート単位の奏法(アーティキュレーション)によるパラメータ倍率。
/// トラック共有の `SubtractiveParams` を書き換えずに、ボイス側で音を変える。
#[derive(Clone, Copy, Debug)]
struct ArtMod {
    cutoff_mul: f32,
    decay_mul: f32,
    sustain_mul: f32,
    release_mul: f32,
    amp_mul: f32,
}

impl ArtMod {
    fn from(a: glaux_core::Articulation) -> ArtMod {
        use glaux_core::Articulation as A;
        match a {
            // レガート・ポルタメントはエンジン側、しゃくり・フォール・トリルは PitchExpr 側で表現する。
            // 物理弦・管・打楽器専用の奏法は通常扱い
            A::Normal
            | A::Staccato
            | A::Vibrato
            | A::Bend
            | A::Legato
            | A::Portamento
            | A::Harmonic
            | A::Slap
            | A::PinchHarmonic
            | A::Tremolo
            | A::Fall
            | A::Scoop
            | A::Trill => ArtMod {
                cutoff_mul: 1.0,
                decay_mul: 1.0,
                sustain_mul: 1.0,
                // スタッカートは音価の短縮(エンジン側)が主。切れ際だけ締める
                release_mul: if a == A::Staccato { 0.5 } else { 1.0 },
                amp_mul: 1.0,
            },
            // ゴーストノート: 軽く短く控えめ
            A::GhostNote => ArtMod {
                cutoff_mul: 0.65,
                decay_mul: 0.35,
                sustain_mul: 0.25,
                release_mul: 0.5,
                amp_mul: 0.42,
            },
            // こもった「ズンズン」: カットオフを絞り、速く減衰しきる
            A::PalmMute => ArtMod {
                cutoff_mul: 0.3,
                decay_mul: 0.18,
                sustain_mul: 0.0,
                release_mul: 0.6,
                amp_mul: 1.0,
            },
            // その音だけ強く・明るく
            A::Accent => ArtMod {
                cutoff_mul: 1.5,
                decay_mul: 1.0,
                sustain_mul: 1.0,
                release_mul: 1.0,
                amp_mul: 1.4,
            },
        }
    }
}

#[derive(Debug)]
pub struct SubtractiveVoice {
    freq: f32,
    amp: f32,
    /// 奏法によるボイス固有の倍率
    art: ArtMod,
    /// ピッチ表現(ビブラート / チョーキング)
    pub(crate) expr: crate::expr::PitchExpr,
    /// ユニゾン各声部の位相
    phases: [f32; MAX_UNISON],
    /// サブオシレータの位相
    sub_phase: f32,
    /// ノイズ用 xorshift 状態
    rng: u32,
    /// ピンク(3 段の 1 次フィルタ)・ブラウン(積分)の状態
    pink: [f32; 3],
    brown: f32,
    /// パチパチの残り(短く減衰するクリック)
    click: f32,
    /// triangle の積分の値(声部ごと)
    tri: [f32; MAX_UNISON],
    /// 2 本目のオシレータの位相と、triangle の積分の値(シンク中は、角の補正の次のサンプルへの持ち越し)
    phases2: [f32; MAX_UNISON],
    aux2: [f32; MAX_UNISON],
    /// パルス幅(制御レートで求めた値の間をなめらかにつなぐ)
    pw: crate::tone::Ramp,
    /// lfsr の雑音: シフトレジスタと、今の段の中の位置 0..1
    lfsr: u16,
    lfsr_pos: f32,
    // ADSR
    stage: EnvStage,
    env: f32,
    /// ベロシティ(カットオフの追従用。amp は奏法の倍率込み)
    vel: f32,
    /// 広がり・揺らぎ・フィルタ・LFO の状態
    tone: crate::tone::ToneVoice,
    /// フィルタの係数(制御レートで更新)と、次の更新までのサンプル数
    coefs: crate::tone::SvfCoefs,
    ctrl: u32,
    /// ユニゾンの声部ごとの周波数の倍率と、それを作ったときの (声部数, デチューン)
    ratios: [f32; MAX_UNISON],
    ratio_key: (usize, u32),
    sample_rate: f32,
}

/// フィルタ係数を更新する間隔(サンプル)。エンベロープによるカットオフの動きはこの粒度で十分なめらか
const CTRL_RATE: u32 = 32;

/// 波形の番号([`SubtractiveVoice::render`] を波形ごとに別のループにするため)
const SAW: u8 = 0;
const SQUARE: u8 = 1;
const TRIANGLE: u8 = 2;
const SINE: u8 = 3;

/// 1 サンプルぶんの包絡の係数
struct EnvCoefs {
    sustain: f32,
    attack: f32,
    decay: f32,
    release: f32,
}

/// t ∈ [0,1) の位相不連続を滑らかにする PolyBLEP 補正(声部ごと)。
/// 分岐なし(声部をまとめて計算できるように。角の前後以外では割り算の結果を捨てる)
#[inline(always)]
fn poly_blep<const N: usize>(t: &[f32; N], dt: &[f32; N]) -> [f32; N] {
    let mut out = [0.0f32; N];
    for i in 0..N {
        let head = t[i] < dt[i];
        let tail = t[i] > 1.0 - dt[i];
        let x = (if head { t[i] } else { t[i] - 1.0 }) / dt[i];
        let a = x + x - x * x - 1.0;
        let b = x * x + x + x + 1.0;
        out[i] = if head {
            a
        } else if tail {
            b
        } else {
            0.0
        };
    }
    out
}

/// 位相 `ph` の矩形波(幅 `pw`。角の折り返しを抑え、幅で変わる直流のずれを引いたもの)
#[inline(always)]
fn pulse<const N: usize>(ph: &[f32; N], dt: &[f32; N], pw: f32) -> [f32; N] {
    // 下がる角からの位相
    let mut fall = [0.0f32; N];
    for i in 0..N {
        fall[i] = if ph[i] + (1.0 - pw) >= 1.0 {
            ph[i] - pw
        } else {
            ph[i] + (1.0 - pw)
        };
    }
    let (a, b) = (poly_blep(ph, dt), poly_blep(&fall, dt));
    let dc = 2.0 * pw - 1.0;
    let mut out = [0.0f32; N];
    for i in 0..N {
        let raw = if ph[i] < pw { 1.0 } else { -1.0 };
        out[i] = raw + a[i] - b[i] - dc;
    }
    out
}

/// 位相 1 周ぶん進める(`dt` は 1 未満)
#[inline(always)]
fn advance<const N: usize>(ph: &mut [f32; N], dt: &[f32; N]) {
    for i in 0..N {
        let next = ph[i] + dt[i];
        ph[i] = next - if next >= 1.0 { 1.0 } else { 0.0 };
    }
}

/// 2 本目のオシレータの、シンクしないときの 1 サンプル(声部ごと)。`tri` は triangle の積分の値
#[inline(always)]
fn free_osc<const N: usize>(
    wave: Waveform,
    ph: &mut [f32; N],
    dt: &[f32; N],
    pw: f32,
    tri: &mut [f32; N],
) -> [f32; N] {
    let mut s = [0.0f32; N];
    match wave {
        Waveform::Saw => {
            let b = poly_blep(ph, dt);
            for i in 0..N {
                s[i] = 2.0 * ph[i] - 1.0 - b[i];
            }
        }
        Waveform::Sine => {
            for i in 0..N {
                s[i] = crate::sine::sin(ph[i] * std::f32::consts::TAU);
            }
        }
        Waveform::Square => s = pulse(ph, dt, pw),
        Waveform::Triangle => {
            let sq = pulse(ph, dt, 0.5);
            for i in 0..N {
                let naive = 4.0 * (ph[i] - 0.5).abs() - 1.0;
                tri[i] = tri[i] * 0.999 + naive * 0.001 - 4.0 * dt[i] * sq[i];
                s[i] = tri[i];
            }
        }
    }
    advance(ph, dt);
    s
}

/// ハードシンクするオシレータ 1 本の 1 サンプル。波形の段差(自分の周期の角と、元の波形の周期での巻き戻し)を
/// 1 つずつ見つけて、前後 1 サンプルずつの帯域制限の補正を掛ける。`carry` は次のサンプルへの補正の持ち越し
struct Synced {
    wave: Waveform,
    pw: f32,
    out: f32,
    carry: f32,
}

impl Synced {
    /// 補正なしの波形の値
    #[inline]
    fn naive(&self, ph: f32) -> f32 {
        match self.wave {
            Waveform::Saw => 2.0 * ph - 1.0,
            Waveform::Square => (if ph < self.pw { 1.0 } else { -1.0 }) - (2.0 * self.pw - 1.0),
            Waveform::Triangle => 4.0 * (ph - 0.5).abs() - 1.0,
            Waveform::Sine => crate::sine::sin(ph * std::f32::consts::TAU),
        }
    }

    /// 今のサンプルから `t`(0..=1)サンプル後に高さ `jump` の段差がある
    #[inline]
    fn step(&mut self, jump: f32, t: f32) {
        let t = t.clamp(0.0, 1.0);
        self.out += jump * (1.0 - t) * (1.0 - t) * 0.5;
        self.carry -= jump * t * t * 0.5;
    }

    /// 位相 `ph` を時刻 `t0` から `span` サンプルぶん進める(途中の自分の角を拾う)
    #[inline]
    fn run(&mut self, ph: f32, dt: f32, t0: f32, span: f32) -> f32 {
        let end = ph + dt * span;
        let square = self.wave == Waveform::Square;
        if square && ph < self.pw && end >= self.pw {
            self.step(-2.0, t0 + (self.pw - ph) / dt);
        }
        if end < 1.0 {
            return end;
        }
        match self.wave {
            Waveform::Saw => self.step(-2.0, t0 + (1.0 - ph) / dt),
            Waveform::Square => self.step(2.0, t0 + (1.0 - ph) / dt),
            _ => {}
        }
        let end = end - 1.0;
        if square && end >= self.pw {
            self.step(-2.0, t0 + (1.0 - ph + self.pw) / dt);
        }
        end
    }
}

/// シンクする 2 本目の 1 サンプル。`master`・`mdt` は元の波形の位相(進める前)と進み
#[inline]
fn synced_osc(
    (wave, pw): (Waveform, f32),
    (master, mdt): (f32, f32),
    ph: &mut f32,
    dt: f32,
    carry: &mut f32,
) -> f32 {
    let mut o = Synced {
        wave,
        pw,
        out: *carry,
        carry: 0.0,
    };
    o.out += o.naive(*ph);
    if master + mdt >= 1.0 {
        let t = ((1.0 - master) / mdt).clamp(0.0, 1.0);
        let end = o.run(*ph, dt, 0.0, t);
        let jump = o.naive(0.0) - o.naive(end);
        o.step(jump, t);
        *ph = o.run(0.0, dt, t, 1.0 - t);
    } else {
        *ph = o.run(*ph, dt, 0.0, 1.0);
    }
    *carry = o.carry;
    o.out
}

/// lfsr の雑音の、1 周の段の数(この周期で繰り返すので、弾いた高さの金属的な音程が付く)
const LFSR_PERIOD: f32 = 93.0;
/// 1 サンプルに進む段の数の上限(高い音で計算が増えすぎないように)
const LFSR_MAX_STEPS: f32 = 4.0;
/// 1 周のうち上がっている段の数・その平均(引いて直流をなくす)・音量を白色雑音にそろえる倍率
const LFSR_ONES: f32 = 16.0;
const LFSR_MEAN: f32 = LFSR_ONES * 2.0 / LFSR_PERIOD - 1.0;
const LFSR_GAIN: f32 = 0.7;

impl SubtractiveVoice {
    /// 短い周期のシフトレジスタの雑音(ファミコンの短周期モード)。`base` の高さで 1 周する。
    /// 1 サンプルの間に変わった値は、長さで重み付けした平均にする(折り返しを抑える)
    fn lfsr_noise(&mut self, base: f32) -> f32 {
        let inc = (base * LFSR_PERIOD / self.sample_rate).clamp(1e-4, LFSR_MAX_STEPS);
        let level = |reg: u16| if reg & 1 == 1 { 1.0f32 } else { -1.0 };
        let (mut left, mut acc) = (inc, 0.0f32);
        while self.lfsr_pos + left >= 1.0 {
            let part = 1.0 - self.lfsr_pos;
            acc += level(self.lfsr) * part;
            left -= part;
            self.lfsr_pos = 0.0;
            let bit = (self.lfsr ^ (self.lfsr >> 6)) & 1;
            self.lfsr = (self.lfsr >> 1) | (bit << 14);
        }
        acc += level(self.lfsr) * left;
        self.lfsr_pos += left;
        (acc / inc - LFSR_MEAN) * LFSR_GAIN
    }

    /// −1〜1 の白色雑音(xorshift32)
    fn white(&mut self) -> f32 {
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng = x;
        (x as f32 / u32::MAX as f32) * 2.0 - 1.0
    }

    pub fn start(
        p: &SubtractiveParams,
        freq: f32,
        vel: f32,
        articulation: glaux_core::Articulation,
        sample_rate: f32,
    ) -> Self {
        Self::start_seeded(p, freq, vel, articulation, sample_rate, freq.to_bits())
    }

    /// 揺らぎの種を渡して鳴らす(音ごとに違う種で、同じ音を繰り返しても少しずつ違う音になる)
    pub fn start_seeded(
        p: &SubtractiveParams,
        freq: f32,
        vel: f32,
        articulation: glaux_core::Articulation,
        sample_rate: f32,
        seed: u32,
    ) -> Self {
        let art = ArtMod::from(articulation);
        // 各声部の初期位相をずらす(揃っていると立ち上がりが位相打ち消しでうねる)
        let mut phases = [0.0f32; MAX_UNISON];
        for (i, ph) in phases.iter_mut().enumerate() {
            *ph = (i as f32 * 0.371) % 1.0;
        }
        let mut tone = crate::tone::ToneVoice::new(seed);
        tone.start_phases(&p.tone, &mut phases);
        // triangle の積分の初期値は、その位相の三角波の値
        let mut tri = [0.0f32; MAX_UNISON];
        for (t, ph) in tri.iter_mut().zip(&phases) {
            *t = 4.0 * (ph - 0.5).abs() - 1.0;
        }
        // 2 本目: シンクするなら元の波形と同じ頭から、しないなら 1/4 周ずらす(重なりすぎも打ち消しもしない)
        let mut phases2 = [0.0f32; MAX_UNISON];
        let mut aux2 = [0.0f32; MAX_UNISON];
        if p.osc2_level > 0.0 {
            let ratio = p.osc2_ratio();
            for i in 0..MAX_UNISON {
                phases2[i] = if p.osc2_sync {
                    (phases[i] * ratio).fract()
                } else {
                    (phases[i] + 0.25).fract()
                };
                if p.osc2_waveform == Waveform::Triangle && !p.osc2_sync {
                    aux2[i] = 4.0 * (phases2[i] - 0.5).abs() - 1.0;
                }
            }
        }
        SubtractiveVoice {
            freq,
            amp: vel * art.amp_mul,
            art,
            expr: crate::expr::PitchExpr::new(articulation, sample_rate),
            phases,
            sub_phase: 0.0,
            rng: (freq.to_bits() | 1).wrapping_mul(0x9e37_79b9),
            pink: [0.0; 3],
            brown: 0.0,
            click: 0.0,
            tri,
            phases2,
            aux2,
            pw: crate::tone::Ramp::new(p.pulse_width),
            lfsr: 1,
            lfsr_pos: 0.0,
            stage: EnvStage::Attack,
            env: 0.0,
            vel,
            tone,
            coefs: crate::tone::SvfCoefs::default(),
            ctrl: 0,
            ratios: [1.0; MAX_UNISON],
            ratio_key: (0, u32::MAX),
            sample_rate,
        }
    }

    /// レガートで次の音へ移る: 発音し直さず(エンベロープ・波の位相・フィルタはそのまま)高さだけを変える。
    /// 音程の表現(奏法のビブラートなど)は次の音のものにする
    pub fn glide_to(
        &mut self,
        freq: f32,
        articulation: glaux_core::Articulation,
        sample_rate: f32,
    ) {
        self.freq = freq;
        self.expr = crate::expr::PitchExpr::new(articulation, sample_rate);
    }

    pub fn note_off(&mut self) {
        self.stage = EnvStage::Release;
    }

    /// レガート: 立ち上がりを飛ばして、鳴り続けている状態(サスティン。減衰しきる音は 0.35)から始める
    pub fn skip_attack(&mut self, p: &SubtractiveParams) {
        self.env = (p.sustain * self.art.sustain_mul).clamp(0.35, 1.0);
        self.stage = EnvStage::Decay;
        self.tone.skip_pitch_env();
    }

    pub fn finished(&self) -> bool {
        self.stage == EnvStage::Release && self.env < 1e-4
    }

    /// 中央の成分だけ(モノで使う所。左右に広げていなければ全体)
    pub fn next(&mut self, p: &SubtractiveParams) -> f32 {
        self.next_stereo(p).0
    }

    /// (中央, 左右の差)。L = 中央 + 差、R = 中央 − 差([`Self::render_block`] の 1 サンプル版)
    pub fn next_stereo(&mut self, p: &SubtractiveParams) -> (f32, f32) {
        let (mut mid, mut side) = ([0.0], [0.0]);
        self.render_block(p, &mut mid, &mut side, false);
        (mid[0], side[0])
    }

    /// (中央, 左右の差) をまとめて作る(`stop` なら鳴り終わる手前で止める)
    pub fn render_block(
        &mut self,
        p: &SubtractiveParams,
        mid: &mut [f32],
        side: &mut [f32],
        stop: bool,
    ) -> crate::voice::Rendered {
        // 波形と声部数の見分けは 1 回だけ。声部は 1・4・8 本ずつまとめて計算する(余った分は捨てる)
        let n = (p.unison as usize).clamp(1, MAX_UNISON);
        macro_rules! by_lanes {
            ($wave:expr, $ext:expr) => {
                match n {
                    1 => self.render::<{ $wave }, 1, { $ext }>(p, mid, side, stop),
                    2..=4 => self.render::<{ $wave }, 4, { $ext }>(p, mid, side, stop),
                    _ => self.render::<{ $wave }, 8, { $ext }>(p, mid, side, stop),
                }
            };
        }
        // 2 本目のオシレータ・パルス幅を使う音だけ別のループにする(使わない音の計算は従来のまま)
        match (p.waveform, p.is_extended()) {
            (Waveform::Saw, false) => by_lanes!(SAW, false),
            (Waveform::Square, false) => by_lanes!(SQUARE, false),
            (Waveform::Triangle, false) => by_lanes!(TRIANGLE, false),
            (Waveform::Sine, false) => by_lanes!(SINE, false),
            (Waveform::Saw, true) => by_lanes!(SAW, true),
            (Waveform::Square, true) => by_lanes!(SQUARE, true),
            (Waveform::Triangle, true) => by_lanes!(TRIANGLE, true),
            (Waveform::Sine, true) => by_lanes!(SINE, true),
        }
    }

    /// ADSR の 1 サンプル(attack は線形、decay/release は指数)
    #[inline(always)]
    fn step_env(&mut self, k: &EnvCoefs) {
        match self.stage {
            EnvStage::Attack => {
                self.env += k.attack;
                if self.env >= 1.0 {
                    self.env = 1.0;
                    self.stage = EnvStage::Decay;
                }
            }
            EnvStage::Decay => {
                self.env = k.sustain + (self.env - k.sustain) * k.decay;
                // サスティン 0(プラック・パームミュート等)で減衰しきったら
                // リリース扱いにして finished でボイスを解放できるようにする
                if self.env < 1e-4 {
                    self.stage = EnvStage::Release;
                }
            }
            EnvStage::Release => self.env -= self.env * k.release,
        }
    }

    /// 変調(制御レート): LFO・揺らぎ・フィルタのエンベロープ → フィルタの係数
    fn control(&mut self, p: &SubtractiveParams) {
        let sr = self.sample_rate;
        let tp = &p.tone;
        self.tone
            .control(tp, CTRL_RATE, sr, self.stage == EnvStage::Release);
        if tp.spread > 0.0 {
            self.tone.layout((p.unison as usize).clamp(1, MAX_UNISON));
        }
        let fc = self
            .tone
            .cutoff(
                tp,
                p.cutoff * self.art.cutoff_mul,
                p.filter_env,
                self.env,
                self.vel,
                self.freq,
            )
            .clamp(40.0, sr * 0.45);
        let res = self.tone.resonance(p.resonance);
        self.coefs = self.tone.coefs(tp, fc, res, sr);
        self.pw.aim(
            (p.pulse_width + self.tone.pw_add).clamp(PW_RANGE.0, PW_RANGE.1),
            false,
        );
    }

    /// 波形 `WAVE`・声部 `LANES` 本(1 / 4 / 8。使うのは unison の数だけ)で作る。
    /// `EXT` は 2 本目のオシレータかパルス幅を使うとき
    fn render<const WAVE: u8, const LANES: usize, const EXT: bool>(
        &mut self,
        p: &SubtractiveParams,
        mid: &mut [f32],
        side: &mut [f32],
        stop: bool,
    ) -> crate::voice::Rendered {
        let sr = self.sample_rate;
        let n = (p.unison as usize).clamp(1, MAX_UNISON);
        // 包絡の係数(奏法の倍率を反映)。つまみが変わらない間は同じ
        let k = EnvCoefs {
            sustain: p.sustain * self.art.sustain_mul,
            attack: 1.0 / (p.attack.max(0.0005) * sr),
            decay: 1.0 - 1.0 / ((p.decay * self.art.decay_mul).max(0.005) * sr),
            // release は fm / wavetable と同じ「その時間でほぼ消える(-60dB)」。
            // 以前は時定数として扱っていて、既定 0.2 秒でも消えるまで約 1.8 秒かかっていた
            release: (6.9 / ((p.release * self.art.release_mul).max(0.005) * sr)).min(1.0),
        };
        // 声部ごとの倍率は、声部数かデチューンが変わったときだけ求め直す(powf を避ける)
        let key = (n, p.detune_cents.to_bits());
        if self.ratio_key != key {
            self.ratio_key = key;
            for (i, r) in self.ratios.iter_mut().enumerate().take(n) {
                // 声部を中心対称にデチューン(-1..+1)
                let spread = if n == 1 {
                    0.0
                } else {
                    (i as f32 / (n - 1) as f32) * 2.0 - 1.0
                };
                *r = (2.0f32).powf(spread * p.detune_cents / 1200.0);
            }
        }
        // 本数で音量が膨らみすぎないよう等パワー正規化
        let norm = (n as f32).sqrt();
        let expr = self.expr.is_active();
        let pitch_env = self.tone.pitch_env_active();
        let bent = expr || pitch_env;
        let env_step = if pitch_env {
            crate::tone::ToneVoice::pitch_env_step(&p.tone, sr)
        } else {
            0.0
        };
        // 2 本目のオシレータの高さの比(量が 0 なら計算しない)
        let osc2 = EXT && p.osc2_level > 0.0;
        let ratio2 = if osc2 { p.osc2_ratio() } else { 1.0 };
        let extras = p.sub > 0.0 || p.noise > 0.0 || p.crackle > 0.0;
        let mut any_stereo = false;

        let len = mid.len();
        let mut at = 0;
        while at < len {
            if stop && self.finished() {
                break;
            }
            // ---- 変調を求め直すまでの間(CTRL_RATE サンプルまで)は、フィルタの係数も音程も同じ ----
            self.step_env(&k);
            if self.ctrl == 0 {
                self.control(p);
                self.ctrl = CTRL_RATE;
            }
            let run = (self.ctrl as usize).min(len - at);
            let stereo = self.tone.stereo;
            if stereo && !any_stereo {
                side[..at].fill(0.0);
                any_stereo = true;
            }
            let detune: [f32; LANES] = std::array::from_fn(|i| {
                if i < n {
                    self.tone.unison_detune(&p.tone, i)
                } else {
                    1.0
                }
            });
            let ratios: [f32; LANES] =
                std::array::from_fn(|i| if i < n { self.ratios[i] } else { 1.0 });
            let pan: [f32; LANES] = std::array::from_fn(|i| {
                if i < n {
                    self.tone.unison_pan(&p.tone, i)
                } else {
                    0.0
                }
            });
            // 1 サンプルの位相の進み
            let steps = |base: f32| -> [f32; LANES] {
                std::array::from_fn(|i| base * ratios[i] * detune[i] / sr)
            };
            let mut base = self.freq * self.tone.pitch_ratio;
            let mut dt = steps(base);
            let mut ph: [f32; LANES] =
                std::array::from_fn(|i| self.phases.get(i).copied().unwrap_or(0.0));
            let mut tri: [f32; LANES] =
                std::array::from_fn(|i| self.tri.get(i).copied().unwrap_or(0.0));
            let mut ph2 = [0.0f32; LANES];
            let mut aux2 = [0.0f32; LANES];
            if osc2 {
                ph2 = std::array::from_fn(|i| self.phases2.get(i).copied().unwrap_or(0.0));
                aux2 = std::array::from_fn(|i| self.aux2.get(i).copied().unwrap_or(0.0));
            }
            // この区間の頭の、制御レートの中の位置
            let ctrl_at = CTRL_RATE - self.ctrl;
            let coefs = self.coefs;
            let amp_mul = self.tone.amp_mul;
            let mut made = run;
            for j in 0..run {
                if j > 0 {
                    if stop && self.finished() {
                        made = j;
                        break;
                    }
                    self.step_env(&k);
                }
                // ---- ピッチ表現(ビブラート / チョーキング)と LFO・揺らぎの音程 ----
                if bent {
                    let ratio = if expr { self.expr.next_ratio(sr) } else { 1.0 };
                    base = self.freq * ratio * self.tone.pitch_ratio;
                    if pitch_env {
                        // 大きく上げても、位相が 1 サンプルに半周を超えて進まないように
                        base = (base * self.tone.next_pitch_env(&p.tone, env_step)).min(sr * 0.45);
                    }
                    dt = steps(base);
                }
                let pw = if EXT {
                    self.pw.at(ctrl_at + j as u32)
                } else {
                    0.5
                };
                // ---- オシレータ(ユニゾン対応) ----
                let mut s = [0.0f32; LANES];
                if EXT && WAVE == SQUARE {
                    s = pulse(&ph, &dt, pw);
                } else if WAVE == SAW {
                    let b = poly_blep(&ph, &dt);
                    for i in 0..LANES {
                        s[i] = 2.0 * ph[i] - 1.0 - b[i];
                    }
                } else if WAVE == SINE {
                    for i in 0..LANES {
                        s[i] = crate::sine::sin(ph[i] * std::f32::consts::TAU);
                    }
                } else {
                    // 半周ずらした所の角
                    let mut half = [0.0f32; LANES];
                    for i in 0..LANES {
                        half[i] = if ph[i] + 0.5 >= 1.0 {
                            ph[i] - 0.5
                        } else {
                            ph[i] + 0.5
                        };
                    }
                    let (a, b) = (poly_blep(&ph, &dt), poly_blep(&half, &dt));
                    for i in 0..LANES {
                        let raw = if ph[i] < 0.5 { 1.0 } else { -1.0 };
                        s[i] = raw + a[i] - b[i];
                    }
                    if WAVE == TRIANGLE {
                        // 帯域制限した矩形を積分する(角の折り返しを抑える)。わずかに漏らして直流のずれを戻す
                        for i in 0..LANES {
                            let naive = 4.0 * (ph[i] - 0.5).abs() - 1.0;
                            tri[i] = tri[i] * 0.999 + naive * 0.001 - 4.0 * dt[i] * s[i];
                            s[i] = tri[i];
                        }
                    }
                }
                // ---- 2 本目のオシレータ(元の波形と量を合わせて、同じ声部の左右の位置に置く) ----
                let mut s2 = [0.0f32; LANES];
                if osc2 {
                    let dt2: [f32; LANES] = std::array::from_fn(|i| (dt[i] * ratio2).min(0.45));
                    if p.osc2_sync {
                        let shape = (p.osc2_waveform, pw);
                        for i in 0..n.min(LANES) {
                            let master = (ph[i], dt[i]);
                            s2[i] = synced_osc(shape, master, &mut ph2[i], dt2[i], &mut aux2[i]);
                        }
                    } else {
                        s2 = free_osc(p.osc2_waveform, &mut ph2, &dt2, pw, &mut aux2);
                    }
                }
                advance(&mut ph, &dt);
                let mut osc = 0.0f32;
                for s in s.iter().take(n) {
                    osc += s;
                }
                osc /= norm;
                let mut sd = 0.0f32;
                if stereo {
                    for (s, pan) in s.iter().zip(&pan).take(n) {
                        sd += s * pan;
                    }
                    sd /= norm;
                }
                if p.osc_level != 1.0 {
                    osc *= p.osc_level;
                    sd *= p.osc_level;
                }
                if osc2 {
                    let (mut o, mut d) = (0.0f32, 0.0f32);
                    for (s, pan) in s2.iter().zip(&pan).take(n) {
                        o += s;
                        d += s * pan;
                    }
                    let g = p.osc2_level / norm;
                    osc += o * g;
                    if stereo {
                        sd += d * g;
                    }
                }
                if extras {
                    osc = self.add_extras(p, osc, base);
                }

                // ---- フィルタ(SVF。係数は上の制御レートで更新済み) ----
                let (m, sd) = self.tone.filter(&p.tone, &coefs, osc, sd);
                let g = self.env * self.amp * p.gain;
                if stereo {
                    let (m, sd) = self.tone.apply_pan(m, sd);
                    mid[at + j] = m * g * amp_mul;
                    side[at + j] = sd * g * amp_mul;
                } else {
                    mid[at + j] = m * g * amp_mul;
                }
            }
            if any_stereo && !stereo {
                side[at..at + made].fill(0.0);
            }
            self.phases[..n].copy_from_slice(&ph[..n]);
            self.tri[..n].copy_from_slice(&tri[..n]);
            if osc2 {
                self.phases2[..n].copy_from_slice(&ph2[..n]);
                self.aux2[..n].copy_from_slice(&aux2[..n]);
            }
            self.ctrl -= made as u32;
            at += made;
            if made < run {
                break;
            }
        }
        crate::voice::Rendered {
            frames: at,
            stereo: any_stereo,
        }
    }

    /// サブ・ノイズ・パチパチを足す(使っているときだけ呼ぶ)
    fn add_extras(&mut self, p: &SubtractiveParams, mut osc: f32, base_freq: f32) -> f32 {
        let sr = self.sample_rate;
        // サブオシレータ(1 オクターブ下のサイン。ベースの土台)
        if p.sub > 0.0 {
            self.sub_phase += base_freq * 0.5 / sr;
            if self.sub_phase >= 1.0 {
                self.sub_phase -= 1.0;
            }
            osc += crate::sine::sin(self.sub_phase * std::f32::consts::TAU) * p.sub;
        }

        // ノイズ(息・ざらつき)。ピンクは Paul Kellet の 3 段の近似、ブラウンは漏れのある積分
        if p.noise > 0.0 && p.noise_color == NoiseColor::Lfsr {
            osc += self.lfsr_noise(base_freq) * p.noise;
        } else if p.noise > 0.0 {
            let w = self.white();
            let v = match p.noise_color {
                NoiseColor::White | NoiseColor::Lfsr => w,
                NoiseColor::Pink => {
                    let b = &mut self.pink;
                    b[0] = 0.99765 * b[0] + w * 0.099_046;
                    b[1] = 0.963 * b[1] + w * 0.296_516_4;
                    b[2] = 0.57 * b[2] + w * 1.052_691_3;
                    (b[0] + b[1] + b[2] + w * 0.1848) * 0.3
                }
                NoiseColor::Brown => {
                    self.brown = (self.brown + 0.02 * w) / 1.02;
                    self.brown * 3.5
                }
            };
            osc += v * p.noise;
        }
        // レコードのパチパチ: 1 秒に最大約 40 回のまれなクリック(強さはばらばら、数サンプルで消える)
        if p.crackle > 0.0 {
            let rate = p.crackle * p.crackle * 40.0 / sr;
            if (self.white() * 0.5 + 0.5) < rate {
                let a = self.white();
                self.click = a.signum() * (0.3 + 0.7 * a.abs()) * (0.5 + p.crackle * 0.5);
            }
            osc += self.click;
            self.click *= 0.55;
        }
        osc
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn default_params() -> SubtractiveParams {
        SubtractiveParams {
            waveform: Waveform::Saw,
            cutoff: 8000.0,
            resonance: 0.15,
            attack: 0.005,
            decay: 0.15,
            sustain: 0.7,
            release: 0.05,
            filter_env: 0.35,
            unison: 1,
            detune_cents: 12.0,
            sub: 0.0,
            noise: 0.0,
            noise_color: NoiseColor::White,
            pulse_width: 0.5,
            osc2_level: 0.0,
            osc2_waveform: Waveform::Saw,
            osc2_semi: 0.0,
            osc2_detune: 7.0,
            osc2_sync: false,
            osc_level: 1.0,
            crackle: 0.0,
            gain: 0.35,
            tone: Default::default(),
        }
    }

    fn rms(v: &[f32]) -> f32 {
        (v.iter().map(|s| s * s).sum::<f32>() / v.len() as f32).sqrt()
    }

    #[test]
    fn produces_sound_then_decays_after_note_off() {
        let p = default_params();
        let mut v =
            SubtractiveVoice::start(&p, 220.0, 1.0, glaux_core::Articulation::Normal, 48_000.0);
        let held: Vec<f32> = (0..4800).map(|_| v.next(&p)).collect();
        assert!(rms(&held) > 0.05, "発音中は音が出るはず");

        v.note_off();
        let mut tail = Vec::new();
        for _ in 0..48_000 {
            tail.push(v.next(&p));
            if v.finished() {
                break;
            }
        }
        assert!(v.finished(), "リリース後に減衰しきるはず");
        assert!(tail.last().unwrap().abs() < 1e-3);
    }

    #[test]
    fn cutoff_darkens_sound() {
        // カットオフを下げると高域が減る → 隣接サンプル差分のエネルギーが小さくなる
        let hf_energy = |cutoff: f32| {
            let p = SubtractiveParams {
                cutoff,
                filter_env: 0.0,
                ..default_params()
            };
            let mut v =
                SubtractiveVoice::start(&p, 220.0, 1.0, glaux_core::Articulation::Normal, 48_000.0);
            let out: Vec<f32> = (0..9600).map(|_| v.next(&p)).collect();
            out.windows(2).map(|w| (w[1] - w[0]).powi(2)).sum::<f32>()
        };
        assert!(
            hf_energy(400.0) < hf_energy(8000.0) * 0.3,
            "低カットオフはこもるはず"
        );
    }

    #[test]
    fn unison_thickens_and_sub_noise_add_energy() {
        let render = |p: SubtractiveParams| {
            let mut v =
                SubtractiveVoice::start(&p, 220.0, 1.0, glaux_core::Articulation::Normal, 48_000.0);
            (0..9600).map(|_| v.next(&p)).collect::<Vec<f32>>()
        };
        let single = render(default_params());
        let super_saw = render(SubtractiveParams {
            unison: 7,
            detune_cents: 25.0,
            ..default_params()
        });
        // デチューンで波形が変わる(単純な一致はしない)
        let diff: f32 = single
            .iter()
            .zip(&super_saw)
            .map(|(a, b)| (a - b).abs())
            .sum();
        assert!(diff > 10.0, "ユニゾンで音が変わるはず");
        assert!(rms(&super_saw) > 0.05);

        let with_sub = render(SubtractiveParams {
            sub: 0.8,
            cutoff: 400.0,
            filter_env: 0.0,
            ..default_params()
        });
        let without = render(SubtractiveParams {
            sub: 0.0,
            cutoff: 400.0,
            filter_env: 0.0,
            ..default_params()
        });
        assert!(
            rms(&with_sub) > rms(&without) * 1.1,
            "サブオシレータで低域が増えるはず"
        );
    }

    #[test]
    fn palm_mute_decays_fast_and_darkens() {
        use glaux_core::Articulation;
        let p = default_params();
        let render = |a: Articulation| {
            let mut v = SubtractiveVoice::start(&p, 110.0, 1.0, a, 48_000.0);
            (0..24_000).map(|_| v.next(&p)).collect::<Vec<f32>>()
        };
        let normal = render(Articulation::Normal);
        let muted = render(Articulation::PalmMute);

        // 0.5 秒経過時点(sustain 継続 vs 減衰しきり)の残エネルギー差
        let late_rms = |v: &[f32]| rms(&v[19_200..]);
        assert!(
            late_rms(&muted) < late_rms(&normal) * 0.2,
            "パームミュートは早く減衰しきるはず: muted={} normal={}",
            late_rms(&muted),
            late_rms(&normal)
        );

        // 立ち上がり(最初の 0.1 秒)は音が出ている(無音になっては困る)
        assert!(rms(&muted[..4_800]) > 0.03, "頭のアタックは鳴るはず");

        // 高域エネルギー(隣接差分)が小さい = こもっている
        let hf = |v: &[f32]| {
            v[..4_800]
                .windows(2)
                .map(|w| (w[1] - w[0]).powi(2))
                .sum::<f32>()
        };
        assert!(hf(&muted) < hf(&normal) * 0.5, "こもった音になるはず");
    }

    #[test]
    fn accent_is_louder() {
        use glaux_core::Articulation;
        let p = default_params();
        let render = |a: Articulation| {
            let mut v = SubtractiveVoice::start(&p, 220.0, 0.6, a, 48_000.0);
            (0..9_600).map(|_| v.next(&p)).collect::<Vec<f32>>()
        };
        assert!(
            rms(&render(Articulation::Accent)) > rms(&render(Articulation::Normal)) * 1.15,
            "アクセントは目立って大きいはず"
        );
    }

    #[test]
    fn vibrato_wobbles_after_onset() {
        use glaux_core::Articulation;
        let p = SubtractiveParams {
            waveform: Waveform::Sine,
            filter_env: 0.0,
            ..default_params()
        };
        let render = |a: Articulation| {
            let mut v = SubtractiveVoice::start(&p, 220.0, 1.0, a, 48_000.0);
            (0..48_000).map(|_| v.next(&p)).collect::<Vec<f32>>()
        };
        let normal = render(Articulation::Normal);
        let vib = render(Articulation::Vibrato);
        // 出だし(揺れる前)はほぼ同じ
        let head_diff: f32 = normal[..2_400]
            .iter()
            .zip(&vib[..2_400])
            .map(|(a, b)| (a - b).abs())
            .sum();
        // 後半は位相がずれて大きく異なる
        let tail_diff: f32 = normal[24_000..]
            .iter()
            .zip(&vib[24_000..])
            .map(|(a, b)| (a - b).abs())
            .sum();
        assert!(
            tail_diff > head_diff * 20.0,
            "後半にかけて揺れが深くなるはず: head={head_diff} tail={tail_diff}"
        );
    }

    #[test]
    fn waveforms_differ() {
        let render = |w: Waveform| {
            let p = SubtractiveParams {
                waveform: w,
                ..default_params()
            };
            let mut v =
                SubtractiveVoice::start(&p, 220.0, 1.0, glaux_core::Articulation::Normal, 48_000.0);
            (0..4800).map(|_| v.next(&p)).collect::<Vec<f32>>()
        };
        let saw = render(Waveform::Saw);
        let sine = render(Waveform::Sine);
        let diff: f32 = saw.iter().zip(&sine).map(|(a, b)| (a - b).abs()).sum();
        assert!(diff > 10.0, "波形で音が変わるはず");
    }

    #[test]
    fn noise_colors_and_crackle_without_the_oscillator() {
        let render = |color: NoiseColor, crackle: f32, noise: f32| {
            let mut p = default_params();
            p.osc_level = 0.0;
            p.noise = noise;
            p.noise_color = color;
            p.crackle = crackle;
            p.cutoff = 12000.0;
            p.filter_env = 0.0;
            p.sustain = 1.0;
            let mut v = SubtractiveVoice::start(&p, 440.0, 1.0, Default::default(), 48_000.0);
            (0..48_000).map(|_| v.next(&p)).collect::<Vec<f32>>()
        };
        // 高い成分の割合(隣どうしの差の大きさ ÷ 大きさ): ホワイト > ピンク > ブラウン
        let hf = |x: &[f32]| {
            let d: f32 = x.windows(2).map(|w| (w[1] - w[0]).abs()).sum();
            let a: f32 = x.iter().map(|v| v.abs()).sum();
            d / a.max(1e-9)
        };
        let w = render(NoiseColor::White, 0.0, 1.0);
        let pk = render(NoiseColor::Pink, 0.0, 1.0);
        let br = render(NoiseColor::Brown, 0.0, 1.0);
        assert!(
            hf(&w) > hf(&pk) && hf(&pk) > hf(&br),
            "{} {} {}",
            hf(&w),
            hf(&pk),
            hf(&br)
        );
        assert!(rms(&br) > 0.01 && rms(&pk) > 0.01);
        // パチパチだけ: まれなクリック(ほとんどの時間は無音に近い)
        let c = render(NoiseColor::White, 0.5, 0.0);
        let loud = c.iter().filter(|v| v.abs() > 0.05).count();
        assert!(loud > 5 && loud < 2000, "{loud}");
        // 波形の量 0 で雑音も無ければ無音
        assert!(rms(&render(NoiseColor::White, 0.0, 0.0)) < 1e-6);
    }

    fn render_st(p: &SubtractiveParams, seed: u32, vel: f32, n: usize) -> Vec<(f32, f32)> {
        let mut v = SubtractiveVoice::start_seeded(
            p,
            220.0,
            vel,
            glaux_core::Articulation::Normal,
            48_000.0,
            seed,
        );
        (0..n).map(|_| v.next_stereo(p)).collect()
    }

    #[test]
    fn spread_widens_without_changing_the_mono_sum() {
        let mut p = default_params();
        p.unison = 5;
        p.detune_cents = 20.0;
        let narrow = render_st(&p, 1, 1.0, 9600);
        p.tone.spread = 0.8;
        let wide = render_st(&p, 1, 1.0, 9600);
        // 中央の成分(モノに畳んだ音)は広げる前と同じ
        let d: f32 = narrow
            .iter()
            .zip(&wide)
            .map(|(a, b)| (a.0 - b.0).abs())
            .sum();
        assert!(d < 1e-3, "{d}");
        // 左右の差は 0 から増える
        assert!(narrow.iter().all(|x| x.1 == 0.0));
        let side: Vec<f32> = wide.iter().map(|x| x.1).collect();
        let mid: Vec<f32> = wide.iter().map(|x| x.0).collect();
        assert!(rms(&side) > rms(&mid) * 0.2, "{} {}", rms(&side), rms(&mid));
    }

    #[test]
    fn analog_varies_by_seed_but_is_repeatable() {
        let mut p = default_params();
        p.unison = 3;
        p.tone.analog = 0.5;
        let a = render_st(&p, 11, 1.0, 9600);
        let b = render_st(&p, 11, 1.0, 9600);
        let c = render_st(&p, 12, 1.0, 9600);
        assert_eq!(a, b, "同じ種なら同じ音");
        let d: f32 = a.iter().zip(&c).map(|(x, y)| (x.0 - y.0).abs()).sum();
        assert!(d > 1.0, "種が違えば少し違う音: {d}");
        // 揺らぎ 0 なら種で変わらない
        p.tone.analog = 0.0;
        assert_eq!(render_st(&p, 11, 1.0, 4800), render_st(&p, 12, 1.0, 4800));
    }

    #[test]
    fn separate_filter_envelope_brightens_only_the_head() {
        let hf = |x: &[(f32, f32)]| x.windows(2).map(|w| (w[1].0 - w[0].0).powi(2)).sum::<f32>();
        let mut p = default_params();
        p.cutoff = 300.0;
        p.sustain = 1.0;
        p.filter_env = 1.0;
        p.tone.filter_decay = 0.08;
        let sep = render_st(&p, 1, 1.0, 48_000);
        // 従来(音量の ADSR に従う。サスティン 1 なので開いたまま)と比べ、後半(0.5 秒〜)は閉じて暗い
        p.tone.filter_decay = 0.0;
        let legacy = render_st(&p, 1, 1.0, 48_000);
        let tail_sep = hf(&sep[24_000..26_400]);
        let tail_legacy = hf(&legacy[24_000..26_400]);
        assert!(tail_sep < tail_legacy * 0.3, "{tail_sep} {tail_legacy}");
        // 頭は同じくらい開いている
        let head_sep = hf(&sep[200..1200]);
        let head_legacy = hf(&legacy[200..1200]);
        assert!(head_sep > head_legacy * 0.3, "{head_sep} {head_legacy}");
    }

    #[test]
    fn velocity_darkens_soft_notes_when_asked() {
        let hf = |x: &[(f32, f32)]| {
            let d: f32 = x.windows(2).map(|w| (w[1].0 - w[0].0).powi(2)).sum();
            let a: f32 = x.iter().map(|v| v.0 * v.0).sum();
            d / a.max(1e-12)
        };
        let mut p = default_params();
        p.filter_env = 0.0;
        p.resonance = 0.0;
        p.cutoff = 4000.0;
        p.tone.vel_cutoff = 0.8;
        let soft = render_st(&p, 1, 0.3, 9600);
        let hard = render_st(&p, 1, 1.0, 9600);
        assert!(hf(&soft) < hf(&hard) * 0.8, "{} {}", hf(&soft), hf(&hard));
    }

    #[test]
    fn lfo_to_pan_and_amp_moves_the_sound() {
        let mut p = default_params();
        p.sustain = 1.0;
        p.tone.lfo[0] = crate::tone::LfoParams {
            rate: 4.0,
            depth: 0.8,
            shape: crate::tone::LfoShape::Sine,
            target: crate::tone::LfoTarget::Pan,
        };
        let out = render_st(&p, 1, 1.0, 24_000);
        // パン: 左右の差が出て、符号が入れ替わる(左右へ揺れる)
        let pos = out.iter().filter(|x| x.1 > 0.01).count();
        let neg = out.iter().filter(|x| x.1 < -0.01).count();
        assert!(pos > 1000 && neg > 1000, "{pos} {neg}");
        // 音量: 包絡が 4Hz で上下する
        p.tone.lfo[0].target = crate::tone::LfoTarget::Amp;
        let out = render_st(&p, 1, 1.0, 24_000);
        let win: Vec<f32> = out
            .chunks(1200)
            .map(|c| rms(&c.iter().map(|x| x.0).collect::<Vec<_>>()))
            .collect();
        let (mn, mx) = win[2..]
            .iter()
            .fold((f32::MAX, 0.0f32), |(a, b), v| (a.min(*v), b.max(*v)));
        assert!(mx > mn * 2.0, "{mn} {mx}");
    }

    #[test]
    fn triangle_aliases_less_than_the_naive_one() {
        // 高い音(3.5kHz)の三角波: 基本波の 11 倍以上(ナイキストの向こう)の折り返しが、素朴な計算より小さい
        let mut p = default_params();
        p.waveform = Waveform::Triangle;
        p.cutoff = 12000.0;
        p.filter_env = 0.0;
        p.sustain = 1.0;
        let sr = 48_000.0;
        // DFT の区切りにちょうど乗る周波数(漏れで比べにくくならないように)
        let f0 = 300.0 * sr / 4096.0;
        let mut v = SubtractiveVoice::start(&p, f0, 1.0, Default::default(), sr);
        let ours: Vec<f32> = (0..8192).map(|_| v.next(&p)).collect();
        let naive: Vec<f32> = (0..8192)
            .map(|i| {
                let t = (i as f32 * f0 / sr).fract();
                4.0 * (t - 0.5).abs() - 1.0
            })
            .collect();
        // 折り返しは基本波の倍音でない周波数に出る: 4.2kHz 付近(13 倍音 45.5kHz の折り返し = 2.5kHz…)を避けて、
        // 倍音以外の成分の割合を DFT で比べる
        let inharmonic = |x: &[f32]| {
            let n = x.len();
            let mut harm = 0.0f64;
            let mut other = 0.0f64;
            for k in 1..n / 2 {
                let f = k as f64 * sr as f64 / n as f64;
                let (mut re, mut im) = (0.0f64, 0.0f64);
                for (i, s) in x.iter().enumerate() {
                    let a = std::f64::consts::TAU * (k * i) as f64 / n as f64;
                    re += *s as f64 * a.cos();
                    im -= *s as f64 * a.sin();
                }
                let pw = re * re + im * im;
                let h = (f / f0 as f64).round();
                if (f - h * f0 as f64).abs() < 30.0 {
                    harm += pw;
                } else {
                    other += pw;
                }
            }
            other / harm
        };
        let a = inharmonic(&ours[4096..]);
        let b = inharmonic(&naive[4096..]);
        assert!(a < b * 0.5, "ours {a} naive {b}");
    }
}
