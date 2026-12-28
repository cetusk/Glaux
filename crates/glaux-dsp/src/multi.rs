//! マルチサンプラー音源 `sf2`(SoundFont のゾーンを再生する)。
//!
//! 「音域 × ベロシティごとに別サンプル + ループ点 + 音量エンベロープ」という
//! SoundFont の中身を [`Zone`] の列に落として再生する。ゾーンの解決
//! (.sf2 のパースとプリセット/インストゥルメントの合成)はエンジン側
//! (`glaux-engine/src/sf2.rs`)が行い、dsp は出来上がったゾーン列を鳴らすだけ。
//!
//! 第 2 段でローパスフィルタ(initialFilterFc/Q)、ビブラート LFO、
//! モジュレーション LFO(ピッチ / フィルタ)、モジュレーションエンベロープ
//! (ピッチ / フィルタ)に対応した([`ZoneMod`])。これらは 32 サンプルごとの
//! 制御レートで評価する(pow / tan をサンプルごとに呼ばない)。
//!
//! CC1(モジュレーションホイール)と CC11(エクスプレッション)は、SFZ の opcode で音量・フィルタ・音程が
//! 割り当てられていれば、鳴っている途中でも効く([`ZoneCc`])。トラックにオートメーションが無ければ、
//! 読み込み時に既定値で決めた音のまま(計算も変わらない)。

use crate::expr::PitchExpr;
use glaux_core::Articulation;
use std::sync::Arc;

/// 同時に鳴らすレイヤー数の上限(ステレオペア + 重ね録りを想定)。
pub const MAX_LAYERS: usize = 8;

/// 音量エンベロープ(SF2 の DAHDSR から delay を除いた形)。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ZoneEnv {
    /// 秒
    pub attack: f32,
    pub hold: f32,
    pub decay: f32,
    /// 0..=1(振幅)
    pub sustain: f32,
    pub release: f32,
}

/// ゾーンの変調設定(SF2 ジェネレータ由来)。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ZoneMod {
    /// 初期カットオフ(Hz)。既定 13500 = 実質バイパス
    pub cutoff_hz: f32,
    /// フィルタ Q(dB)
    pub q_db: f32,
    /// ビブラート LFO: ピッチへの深さ(セント)/ 周波数(Hz)/ 開始までの遅延(秒)
    pub vib_to_pitch: f32,
    pub vib_freq: f32,
    pub vib_delay: f32,
    /// モジュレーション LFO: ピッチ(セント)/ フィルタ(セント)/ 周波数(Hz)/ 遅延(秒)
    pub mod_to_pitch: f32,
    pub mod_to_filter: f32,
    pub mod_freq: f32,
    pub mod_delay: f32,
    /// モジュレーションエンベロープ: ピッチ(セント)/ フィルタ(セント)と時間(秒)
    pub env_to_pitch: f32,
    pub env_to_filter: f32,
    pub env_delay: f32,
    pub env_attack: f32,
    pub env_hold: f32,
    pub env_decay: f32,
    /// 0..=1(レベル)
    pub env_sustain: f32,
    pub env_release: f32,
}

impl Default for ZoneMod {
    fn default() -> Self {
        ZoneMod {
            cutoff_hz: 13_500.0,
            q_db: 0.0,
            vib_to_pitch: 0.0,
            vib_freq: 8.2,
            vib_delay: 0.0,
            mod_to_pitch: 0.0,
            mod_to_filter: 0.0,
            mod_freq: 8.2,
            mod_delay: 0.0,
            env_to_pitch: 0.0,
            env_to_filter: 0.0,
            env_delay: 0.0,
            env_attack: 0.001,
            env_hold: 0.0,
            env_decay: 0.001,
            env_sustain: 1.0,
            env_release: 0.001,
        }
    }
}

impl ZoneMod {
    /// 変調もフィルタも効かない(= 処理を省ける)か
    fn is_inert(&self) -> bool {
        self.cutoff_hz >= 13_000.0
            && self.vib_to_pitch == 0.0
            && self.mod_to_pitch == 0.0
            && self.mod_to_filter == 0.0
            && self.env_to_pitch == 0.0
            && self.env_to_filter == 0.0
    }
}

/// 制御レート(サンプル)。LFO / エンベロープ / フィルタ係数をこの間隔で更新する
const CTRL_RATE: u32 = 32;

/// 1 ゾーン = 1 サンプル + 適用範囲 + 再生条件。
#[derive(Clone, Debug)]
pub struct Zone {
    pub key_lo: u8,
    pub key_hi: u8,
    pub vel_lo: u8,
    pub vel_hi: u8,
    /// 波形(16bit)。`start..end` がこのゾーンの鳴らす範囲(SFZ はファイル丸ごとを複数のゾーンで共有し、範囲で切り分ける)
    pub data: Arc<crate::Wave>,
    pub start: usize,
    pub end: usize,
    /// `data` 内のループ区間(開始, 終了。`data` の頭からの位置)。None ならワンショット
    pub loop_range: Option<(f64, f64)>,
    /// true なら note_off 後はループを抜けて末尾まで再生(SF2 mode 3)
    pub loop_until_release: bool,
    /// 実効ルート(セミトーン。coarse/fine チューニング込み)
    pub root: f32,
    /// ゾーン固有のゲイン(initialAttenuation 由来、リニア)
    pub gain: f32,
    pub env: ZoneEnv,
    /// フィルタ・LFO・モジュレーションエンベロープ
    pub modu: ZoneMod,
    /// 鳴らす条件と鳴り方(SFZ の opcode 由来。SoundFont は既定のまま)
    pub play: ZonePlay,
    /// CC1 / CC11 の割り当て(SFZ の `volume_oncc1` など。無ければ None)
    pub cc: Option<Arc<ZoneCc>>,
}

/// 動かせる CC の番号([`ZoneCc`]・[`LiveCc`] の並び)
pub const LIVE_CCS: [u8; 2] = [1, 11];
/// CC の値を焼き込む点の数(0〜127 を等分)
pub const CC_POINTS: usize = 33;

/// ゾーンの、CC1 / CC11 で動く分(SFZ の opcode を値ごとに計算しておいた表。間は直線でつなぐ)
#[derive(Clone, Debug, PartialEq)]
pub struct ZoneCc {
    /// この CC がこのゾーンの音を動かすか
    pub used: [bool; 2],
    /// CC の既定値(0〜1)。片方だけ動かすとき、もう片方はこの値
    pub default: [f32; 2],
    /// CC1 / CC11 の分を除いたゾーンの音量(リニア)
    pub base: f32,
    /// 掛ける音量(リニア)
    pub gain: [[f32; CC_POINTS]; 2],
    /// カットオフのずれ(セント)
    pub cutoff: [[f32; CC_POINTS]; 2],
    /// 既定値からの音程のずれ(セント)
    pub tune: [[f32; CC_POINTS]; 2],
}

impl ZoneCc {
    fn at(table: &[f32; CC_POINTS], v: f32) -> f32 {
        let x = v.clamp(0.0, 1.0) * (CC_POINTS - 1) as f32;
        let i = (x as usize).min(CC_POINTS - 2);
        table[i] + (table[i + 1] - table[i]) * (x - i as f32)
    }

    /// CC の値での (ゾーンの音量, カットオフのずれ, 音程のずれ)
    fn eval(&self, live: &LiveCc) -> (f32, f32, f32) {
        let (mut gain, mut cutoff, mut tune) = (self.base, 0.0, 0.0);
        for i in 0..2 {
            let v = live.value[i].unwrap_or(self.default[i]);
            gain *= Self::at(&self.gain[i], v);
            cutoff += Self::at(&self.cutoff[i], v);
            tune += Self::at(&self.tune[i], v);
        }
        (gain, cutoff, tune)
    }
}

/// トラックのオートメーションで動かす CC1 / CC11 の値
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LiveCc {
    /// いまの値(0〜1)。オートメーションが無ければ None(読み込み時の既定値の音のまま)
    pub value: [Option<f32>; 2],
    /// 音源がこの CC を割り当てているか(割り当てていれば、共通のビブラート・音量の代わりにこちらで鳴らす)
    pub used: [bool; 2],
}

impl LiveCc {
    fn moving(&self) -> bool {
        self.value.iter().any(Option::is_some)
    }
}

/// ゾーンを鳴らす条件と鳴り方(SFZ の seq・rand・group・off_by・one_shot・pitch_keytrack)
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ZonePlay {
    /// ラウンドロビン: 何回に 1 回(seq_length)の何回目(seq_position、1 始まり)。(1, 1) で毎回
    pub seq_length: u8,
    pub seq_position: u8,
    /// 乱数(0〜1)がこの範囲 [lo, hi) のときだけ鳴る
    pub rand_lo: f32,
    pub rand_hi: f32,
    /// チョークのグループ(0 = 無し)と、鳴ったら自分を止めるグループ(0 = 無し。ハイハットのオープンを閉じる)
    pub group: u32,
    pub off_by: u32,
    /// 離しても最後まで鳴らす(ドラム)
    pub one_shot: bool,
    /// キーへの追従(1 = 鍵盤どおりに音程が動く、0 = 動かない)
    pub keytrack: f32,
    /// 追従とは別に足す音程(半音。SFZ の transpose・tune)
    pub tune_semis: f32,
    /// SFZ のベロシティへの追従(0〜1。amp_veltrack / 100)。None なら SoundFont と同じ(ベロシティに比例)
    pub veltrack: Option<f32>,
    /// SFZ のベロシティ曲線(amp_velcurve_N。ベロシティ, 振幅)。先頭 `velcurve_len` 個が有効
    pub velcurve: [(u8, f32); 4],
    pub velcurve_len: u8,
}

impl ZonePlay {
    /// ベロシティ(0〜1)に掛ける音量の補正。SoundFont はベロシティに比例した音量が別に掛かるので 1、
    /// SFZ は (1 − 追従) + 追従 × 曲線(既定は 2 乗)にして、比例の分を割り戻す
    pub fn vel_gain(&self, vel: f32) -> f32 {
        let Some(t) = self.veltrack else {
            return 1.0;
        };
        let v = vel.clamp(1.0 / 127.0, 1.0);
        let curve = if self.velcurve_len > 0 {
            // (0, 0) と (127, 1) を端に、指定の点を直線で結ぶ
            let mut pts = [(0.0f32, 0.0f32); 6];
            let mut n = 0;
            pts[n] = (0.0, 0.0);
            n += 1;
            for &(k, a) in &self.velcurve[..self.velcurve_len as usize] {
                pts[n] = (k as f32 / 127.0, a);
                n += 1;
            }
            if pts[n - 1].0 < 1.0 {
                pts[n] = (1.0, 1.0);
                n += 1;
            }
            let pts = &pts[..n];
            let i = pts.iter().position(|p| p.0 >= v).unwrap_or(n - 1).max(1);
            let (a, b) = (pts[i - 1], pts[i]);
            if b.0 > a.0 {
                a.1 + (b.1 - a.1) * (v - a.0) / (b.0 - a.0)
            } else {
                b.1
            }
        } else {
            v * v
        };
        let t = t.clamp(0.0, 1.0);
        ((1.0 - t) + t * curve) / v
    }
}

impl Default for ZonePlay {
    fn default() -> Self {
        ZonePlay {
            seq_length: 1,
            seq_position: 1,
            rand_lo: 0.0,
            rand_hi: 1.0,
            group: 0,
            off_by: 0,
            one_shot: false,
            keytrack: 1.0,
            tune_semis: 0.0,
            veltrack: None,
            velcurve: [(0, 0.0); 4],
            velcurve_len: 0,
        }
    }
}

impl Zone {
    pub fn contains(&self, key: u8, vel: u8) -> bool {
        self.key_lo <= key && key <= self.key_hi && self.vel_lo <= vel && vel <= self.vel_hi
    }

    /// このゾーンを鳴らすのに要る縮小版の段数。いちばん高い鍵盤(と音程を上げる変調・ベンドの余裕 2 半音)で
    /// 鳴らすときの速さから決める。出力のサンプルレートは 44.1kHz 以上とみなす。
    /// これより高く鳴らすと(ノートのピッチカーブで大きく上げたときなど)、作ってある段で読む
    pub fn mip_levels(&self) -> usize {
        let up_mod = (self.modu.vib_to_pitch.max(0.0)
            + self.modu.mod_to_pitch.max(0.0)
            + self.modu.env_to_pitch.max(0.0))
            / 100.0;
        let semis = (self.key_hi as f32 - self.root) * self.play.keytrack
            + self.play.tune_semis
            + up_mod
            + 2.0;
        let ratio = self.data.sample_rate / 44_100.0 * (semis / 12.0).exp2();
        if ratio <= 1.0 {
            0
        } else {
            (ratio.log2().ceil() as usize).min(crate::wave::MIP_LEVELS)
        }
    }
}

/// 焼き込み済みパラメータ(1 トラック分)。
#[derive(Clone, Debug)]
pub struct MultiSamplerParams {
    pub zones: Arc<Vec<Zone>>,
    /// 全体ゲイン(gain_db から変換済み)
    pub gain: f32,
    /// CC1 / CC11
    pub cc: LiveCc,
}

impl PartialEq for MultiSamplerParams {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.zones, &other.zones) && self.gain == other.gain && self.cc == other.cc
    }
}

const STAGE_ATTACK: u8 = 0;
const STAGE_HOLD: u8 = 1;
const STAGE_DECAY: u8 = 2;
const STAGE_RELEASE: u8 = 3;

/// SoundFont の減衰・リリースの時間は「100dB 変化するまでの時間」(SF2 仕様 8.1.2)。
/// 1 サンプルあたりの振幅の係数にする。以前は時間を時定数(1/e になる時間)として扱っていたので、
/// 余韻が仕様の約 11.5 倍長かった(ストリングスが離鍵後 15 秒鳴り続ける等)
fn sf2_env_coef(seconds: f32, sample_rate: f32) -> f32 {
    (-(1e5f32).ln() / (seconds * sample_rate)).exp()
}

#[derive(Clone, Copy, Debug, Default)]
struct ZonePlayer {
    active: bool,
    /// `MultiSamplerParams::zones` への添字
    zone: u16,
    pos: f64,
    rate: f64,
    env: f32,
    stage: u8,
    hold_left: f32,
    /// 音量エンベロープの 1 サンプルあたりの係数(減衰・リリース。発音時に計算)
    decay_coef: f32,
    release_coef: f32,
    /// ゾーンの音量(ゾーンのゲイン × ベロシティ曲線の補正)。CC で動くときは `gain_to` へ寄せる
    gain: f32,
    gain_to: f32,
    /// ベロシティ曲線の補正だけ(CC で音量を求め直すときに掛ける)
    vel_gain: f32,
    /// CC によるカットオフと音程のずれ(セント)
    cc_cutoff: f32,
    cc_tune: f32,
    /// ワンショット・チョーク(ゾーンの `ZonePlay` から写す)
    one_shot: bool,
    group: u32,
    off_by: u32,
    /// 縮小版の段の計算の覚え(`SampleData::read_cached`)
    level: (f64, f64),
    /// ---- 変調(制御レートで更新)----
    /// LFO / エンベロープ由来のピッチ倍率
    pitch_mul: f64,
    /// フィルタを通すか(カットオフが開き切っていれば省く)
    filter_on: bool,
    /// TPT SVF の係数と状態
    a1: f32,
    a2: f32,
    a3: f32,
    ic1: f32,
    ic2: f32,
    /// モジュレーションエンベロープ
    menv: f32,
    menv_stage: u8,
    menv_hold_left: f32,
}

impl ZonePlayer {
    /// CC1 / CC11 の値から、音量の目標とカットオフ・音程のずれを求める。割り当ての無いゾーンなら false
    fn apply_cc(&mut self, z: &Zone, live: &LiveCc) -> bool {
        let Some(cc) = &z.cc else {
            return false;
        };
        let (gain, cutoff, tune) = cc.eval(live);
        self.gain_to = gain * self.vel_gain;
        self.cc_cutoff = cutoff;
        self.cc_tune = tune;
        true
    }

    /// モジュレーションエンベロープを `dt` 秒ぶん進めて現在値(0..1)を返す。
    fn advance_menv(&mut self, m: &ZoneMod, released: bool, dt: f32) -> f32 {
        if released && self.menv_stage != STAGE_RELEASE {
            self.menv_stage = STAGE_RELEASE;
        }
        match self.menv_stage {
            STAGE_ATTACK => {
                self.menv += dt / m.env_attack.max(0.001);
                if self.menv >= 1.0 {
                    self.menv = 1.0;
                    self.menv_stage = STAGE_HOLD;
                    self.menv_hold_left = m.env_hold;
                }
            }
            STAGE_HOLD => {
                self.menv_hold_left -= dt;
                if self.menv_hold_left <= 0.0 {
                    self.menv_stage = STAGE_DECAY;
                }
            }
            STAGE_DECAY => {
                let coef = (-dt / m.env_decay.max(0.001)).exp();
                self.menv = m.env_sustain + (self.menv - m.env_sustain) * coef;
            }
            _ => {
                let coef = (-dt / m.env_release.max(0.001)).exp();
                self.menv *= coef;
            }
        }
        self.menv
    }

    /// 制御レートの更新: LFO・エンベロープからピッチ倍率とフィルタ係数を決める。
    fn update_control(&mut self, z: &Zone, t: f32, vib: f32, lfo: f32, released: bool, sr: f32) {
        let m = &z.modu;
        let menv = if m.env_to_pitch != 0.0 || m.env_to_filter != 0.0 {
            self.advance_menv(m, released, CTRL_RATE as f32 / sr)
        } else {
            0.0
        };
        let vib = if t >= m.vib_delay { vib } else { 0.0 };
        let lfo = if t >= m.mod_delay { lfo } else { 0.0 };

        let cents =
            vib * m.vib_to_pitch + lfo * m.mod_to_pitch + menv * m.env_to_pitch + self.cc_tune;
        self.pitch_mul = if cents == 0.0 {
            1.0
        } else {
            (2.0_f64).powf(cents as f64 / 1200.0)
        };

        let fc_cents = lfo * m.mod_to_filter + menv * m.env_to_filter + self.cc_cutoff;
        let fc = m.cutoff_hz * (2.0_f32).powf(fc_cents / 1200.0);
        if fc >= 13_000.0 {
            self.filter_on = false;
            return;
        }
        self.filter_on = true;
        let fc = fc.clamp(20.0, sr * 0.45);
        let g = (std::f32::consts::PI * fc / sr).tan();
        // Q(dB)→ 減衰係数 k = 1/Q。0dB で Butterworth 相当
        let q = (10.0_f32).powf(m.q_db.clamp(0.0, 96.0) / 20.0);
        let k = (1.0 / q).clamp(0.05, 2.0);
        self.a1 = 1.0 / (1.0 + g * (g + k));
        self.a2 = g * self.a1;
        self.a3 = g * self.a2;
    }

    /// `out` へ足す(`ratio` はサンプルごとの音程の倍率)。返り値は進めたサンプル数
    /// (途中で鳴り終わったら、それを見つけたサンプルまで。そのサンプルには何も足さない)
    fn render(
        &mut self,
        z: &Zone,
        ratio: &[f64],
        released: bool,
        sr: f32,
        out: &mut [f32],
    ) -> usize {
        let end = z.end.min(z.data.len());
        // ループ(mode 3 はリリース後にループを抜ける)
        let looped = z
            .loop_range
            .filter(|(ls, le)| le > ls && !(z.loop_until_release && released));
        let attack = 1.0 / (z.env.attack.max(0.001) * sr);
        let gain_k = (200.0 / sr).min(1.0);
        for (j, (o, ratio)) in out.iter_mut().zip(ratio).enumerate() {
            if let Some((ls, le)) = looped {
                if self.pos >= le {
                    self.pos = ls + (self.pos - le) % (le - ls);
                }
            }
            if self.pos as usize + 1 >= end {
                self.active = false;
                return j + 1;
            }
            let step = self.rate * ratio * self.pitch_mul;
            // 高く鳴らすときは帯域を制限した縮小版から読む(折り返し雑音を出さない)
            let mut s = z.data.read_cached(self.pos, step, &mut self.level);
            self.pos += step;
            if self.filter_on {
                s = self.filter(s);
            }

            // 音量エンベロープ
            match self.stage {
                STAGE_ATTACK => {
                    self.env += attack;
                    if self.env >= 1.0 {
                        self.env = 1.0;
                        self.stage = STAGE_HOLD;
                    }
                }
                STAGE_HOLD => {
                    self.hold_left -= 1.0;
                    if self.hold_left <= 0.0 {
                        self.stage = STAGE_DECAY;
                    }
                }
                STAGE_DECAY => {
                    self.env = z.env.sustain + (self.env - z.env.sustain) * self.decay_coef;
                    // サスティンほぼ 0 のゾーン(ピアノ等)は減衰しきったら解放
                    if self.env < 1e-4 {
                        self.active = false;
                        return j + 1;
                    }
                }
                _ => {
                    self.env *= self.release_coef;
                    if self.env < 1e-4 {
                        self.active = false;
                        return j + 1;
                    }
                }
            }
            *o += s * self.env * self.gain;
            if self.gain != self.gain_to {
                // CC で動く音量は約 5ms で寄せる
                self.gain += (self.gain_to - self.gain) * gain_k;
                if (self.gain - self.gain_to).abs() < 1e-5 {
                    self.gain = self.gain_to;
                }
            }
        }
        out.len()
    }

    /// TPT 状態変数フィルタ(ローパス出力)。
    #[inline]
    fn filter(&mut self, x: f32) -> f32 {
        let v3 = x - self.ic2;
        let v1 = self.a1 * self.ic1 + self.a2 * v3;
        let v2 = self.ic2 + self.a2 * self.ic1 + self.a3 * v3;
        self.ic1 = 2.0 * v1 - self.ic1;
        self.ic2 = 2.0 * v2 - self.ic2;
        v2
    }
}

#[derive(Clone, Copy, Debug)]
pub struct MultiVoice {
    players: [ZonePlayer; MAX_LAYERS],
    /// 鳴っているゾーンは `players[..live]` の中にある(後ろから鳴り終わった分を縮める。
    /// 1 サンプルごとに空の枠を見ない)
    live: u8,
    /// レイヤー数に応じた等パワー正規化
    layer_norm: f32,
    amp: f32,
    released: bool,
    pub(crate) expr: PitchExpr,
    sample_rate: f32,
    /// 経過サンプル数(制御レートのタイミングと LFO 遅延に使う)
    age: u32,
    /// LFO 位相(0..1)。ビブラート LFO とモジュレーション LFO
    vib_phase: f32,
    mod_phase: f32,
    /// いずれかのゾーンに変調があるか(無ければ制御レート処理を丸ごと省く)
    modulated: bool,
}

impl MultiVoice {
    pub fn start(
        p: &MultiSamplerParams,
        pitch: u8,
        vel: f32,
        articulation: Articulation,
        sample_rate: f32,
    ) -> Self {
        Self::start_variant(p, pitch, vel, articulation, sample_rate, 0)
    }

    /// `variant` の下位 16 ビットは同じ音の何回目か(ラウンドロビン)、上位 16 ビットは決まった乱数(lorand / hirand)
    pub fn start_variant(
        p: &MultiSamplerParams,
        pitch: u8,
        vel: f32,
        articulation: Articulation,
        sample_rate: f32,
        variant: u32,
    ) -> Self {
        let rr = variant & 0xFFFF;
        let rand = (variant >> 16) as f32 / 65_536.0;
        let amp_mul = if articulation == Articulation::Accent {
            1.3
        } else {
            1.0
        };
        let vel_midi = (vel * 127.0).clamp(1.0, 127.0) as u8;
        let mut players = [ZonePlayer::default(); MAX_LAYERS];
        let mut n = 0usize;
        let mut modulated = false;
        for (i, z) in p.zones.iter().enumerate() {
            if n >= MAX_LAYERS {
                break;
            }
            if !z.contains(pitch, vel_midi) {
                continue;
            }
            let pl_cond = &z.play;
            if pl_cond.seq_length > 1
                && (rr % pl_cond.seq_length as u32) + 1 != pl_cond.seq_position as u32
            {
                continue;
            }
            if rand < pl_cond.rand_lo || rand >= pl_cond.rand_hi {
                continue;
            }
            let semis =
                (pitch as f64 - z.root as f64) * z.play.keytrack as f64 + z.play.tune_semis as f64;
            let vel_gain = z.play.vel_gain(vel);
            let mut pl = ZonePlayer {
                active: true,
                zone: i as u16,
                pos: z.start as f64,
                rate: (z.data.sample_rate as f64 / sample_rate as f64)
                    * (2.0_f64).powf(semis / 12.0),
                env: 0.0,
                stage: STAGE_ATTACK,
                hold_left: z.env.hold * sample_rate,
                decay_coef: sf2_env_coef(z.env.decay.max(0.005), sample_rate),
                release_coef: sf2_env_coef(z.env.release.max(0.005), sample_rate),
                pitch_mul: 1.0,
                gain: z.gain * vel_gain,
                gain_to: z.gain * vel_gain,
                vel_gain,
                one_shot: z.play.one_shot,
                group: z.play.group,
                off_by: z.play.off_by,
                ..ZonePlayer::default()
            };
            let by_cc = p.cc.moving() && pl.apply_cc(z, &p.cc);
            if by_cc {
                // 鳴り始めから、いまの CC の値の音量で
                pl.gain = pl.gain_to;
            }
            if by_cc || !z.modu.is_inert() {
                modulated = true;
                pl.update_control(z, 0.0, 0.0, 0.0, false, sample_rate);
            }
            players[n] = pl;
            n += 1;
        }
        MultiVoice {
            players,
            live: n as u8,
            // SoundFont の重ねは数で割って大きさをそろえる。SFZ はマイクの重ね(近く + 部屋など)を
            // 足し合わせる前提で作られているので割らない
            layer_norm: 1.0
                / (players[..n]
                    .iter()
                    .filter(|pl| p.zones[pl.zone as usize].play.veltrack.is_none())
                    .count()
                    .max(1) as f32)
                    .sqrt(),
            amp: vel * amp_mul,
            released: false,
            expr: PitchExpr::new(articulation, sample_rate),
            sample_rate,
            age: 0,
            vib_phase: 0.0,
            mod_phase: 0.0,
            modulated,
        }
    }

    /// 離す。ワンショットのゾーンはそのまま最後まで鳴らす
    pub fn note_off(&mut self) {
        self.released = true;
        for pl in &mut self.players {
            if pl.active && !pl.one_shot {
                pl.stage = STAGE_RELEASE;
            }
        }
    }

    /// チョーク: すばやく(約 10ms で)止める。ワンショットも止まる
    pub fn choke(&mut self) {
        self.released = true;
        let coef = sf2_env_coef(0.01, self.sample_rate);
        for pl in &mut self.players {
            if pl.active {
                pl.stage = STAGE_RELEASE;
                pl.release_coef = coef;
            }
        }
    }

    /// 鳴っているゾーンのチョークのグループ(最初の 1 つ。0 = 無し)
    pub fn group(&self) -> u32 {
        self.groups().into_iter().find(|g| *g != 0).unwrap_or(0)
    }

    /// 鳴っているゾーンのチョークのグループすべて(0 = 無し。1 打鍵で複数のグループが鳴る音源がある)
    pub fn groups(&self) -> [u32; MAX_LAYERS] {
        let mut out = [0u32; MAX_LAYERS];
        for (o, pl) in out.iter_mut().zip(&self.players) {
            if pl.active {
                *o = pl.group;
            }
        }
        out
    }

    /// グループ `g` の音が鳴ったら止まるか
    pub fn stopped_by(&self, g: u32) -> bool {
        g != 0 && self.players.iter().any(|pl| pl.active && pl.off_by == g)
    }

    pub fn finished(&self) -> bool {
        self.players[..self.live as usize]
            .iter()
            .all(|pl| !pl.active)
    }

    /// 1 サンプル作る([`Self::render_block`] の 1 サンプル版)
    pub fn next(&mut self, p: &MultiSamplerParams) -> f32 {
        let mut out = [0.0];
        self.render_block(p, &mut out, false);
        out[0]
    }

    /// `out` をまとめて作る(`stop` なら鳴り終わる手前で止める)。返り値は作ったサンプル数。
    /// 変調を求め直すまでの間(CTRL_RATE サンプルまで)を、ゾーンごとにまとめて鳴らして足す
    pub fn render_block(&mut self, p: &MultiSamplerParams, out: &mut [f32], stop: bool) -> usize {
        let sr = self.sample_rate;
        let bent = self.expr.is_active();
        let mut ratio = [1.0f64; CTRL_RATE as usize];
        let mut at = 0;
        while at < out.len() {
            if stop && self.finished() {
                return at;
            }
            let run = ((CTRL_RATE - self.age % CTRL_RATE) as usize).min(out.len() - at);
            if bent {
                for r in &mut ratio[..run] {
                    *r = self.expr.next_ratio(sr) as f64;
                }
            }
            let moving = p.cc.moving();
            if (self.modulated || moving) && self.age % CTRL_RATE == 0 {
                self.control(p, moving);
            }
            self.age = self.age.wrapping_add(run as u32);

            let seg = &mut out[at..at + run];
            seg.fill(0.0);
            // どのゾーンも鳴り終わるまでの長さ(鳴り終わりを見つけたサンプルも 1 つと数える)
            let mut last = 0;
            for pl in &mut self.players[..self.live as usize] {
                if !pl.active {
                    continue;
                }
                let Some(z) = p.zones.get(pl.zone as usize) else {
                    pl.active = false;
                    last = last.max(1);
                    continue;
                };
                last = last.max(pl.render(z, &ratio[..run], self.released, sr, seg));
            }
            while self.live > 0 && !self.players[self.live as usize - 1].active {
                self.live -= 1;
            }
            for o in seg.iter_mut() {
                *o = *o * self.layer_norm * self.amp * p.gain;
            }
            if stop && self.finished() {
                return at + last;
            }
            at += run;
        }
        out.len()
    }

    /// 制御レート: LFO を進め、各ゾーンのピッチ倍率とフィルタ係数を更新
    fn control(&mut self, p: &MultiSamplerParams, moving: bool) {
        let sr = self.sample_rate;
        let t = self.age as f32 / sr;
        let vib = (self.vib_phase * std::f32::consts::TAU).sin();
        let lfo = (self.mod_phase * std::f32::consts::TAU).sin();
        let (mut vib_freq, mut mod_freq) = (0.0f32, 0.0f32);
        for pl in &mut self.players[..self.live as usize] {
            if !pl.active {
                continue;
            }
            let Some(z) = p.zones.get(pl.zone as usize) else {
                continue;
            };
            let by_cc =
                (moving && pl.apply_cc(z, &p.cc)) || pl.cc_cutoff != 0.0 || pl.cc_tune != 0.0;
            if !by_cc && z.modu.is_inert() {
                continue;
            }
            pl.update_control(z, t, vib, lfo, self.released, sr);
            vib_freq = vib_freq.max(z.modu.vib_freq);
            mod_freq = mod_freq.max(z.modu.mod_freq);
        }
        self.vib_phase = (self.vib_phase + vib_freq * CTRL_RATE as f32 / sr).fract();
        self.mod_phase = (self.mod_phase + mod_freq * CTRL_RATE as f32 / sr).fract();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine_data(freq: f32, secs: f32, sr: f32) -> Arc<crate::Wave> {
        let frames: Vec<f32> = (0..(sr * secs) as usize)
            .map(|i| (i as f32 * freq * std::f32::consts::TAU / sr).sin() * 0.5)
            .collect();
        Arc::new(crate::Wave::from_f32(&frames, sr))
    }

    fn env() -> ZoneEnv {
        ZoneEnv {
            attack: 0.002,
            hold: 0.0,
            decay: 100.0,
            sustain: 1.0,
            release: 0.05,
        }
    }

    fn zone(key_lo: u8, key_hi: u8, root: f32, data: Arc<crate::Wave>) -> Zone {
        Zone {
            key_lo,
            key_hi,
            vel_lo: 0,
            vel_hi: 127,
            start: 0,
            end: data.len(),
            data,
            loop_range: None,
            loop_until_release: false,
            root,
            gain: 1.0,
            env: env(),
            modu: ZoneMod::default(),
            play: ZonePlay::default(),
            cc: None,
        }
    }

    fn rms(v: &[f32]) -> f32 {
        (v.iter().map(|s| s * s).sum::<f32>() / v.len() as f32).sqrt()
    }

    /// SF2 のリリース時間は「100dB 変化するまでの時間」。1 秒なら半分の 0.5 秒で約 -50dB、1 秒で解放
    #[test]
    fn release_time_follows_the_sf2_definition() {
        let sr = 48_000.0;
        let mut z = zone(0, 127, 69.0, sine_data(440.0, 10.0, sr));
        z.env.release = 1.0;
        let p = MultiSamplerParams {
            zones: Arc::new(vec![z]),
            gain: 1.0,
            cc: Default::default(),
        };
        let mut v = MultiVoice::start(&p, 69, 1.0, Articulation::Normal, sr);
        let held: Vec<f32> = (0..9_600).map(|_| v.next(&p)).collect();
        let before = rms(&held[4_800..]);
        v.note_off();
        let _ = (0..(sr * 0.45) as usize).map(|_| v.next(&p)).count();
        let mid: Vec<f32> = (0..(sr * 0.1) as usize).map(|_| v.next(&p)).collect();
        let db = 20.0 * (rms(&mid) / before).log10();
        assert!(
            (-56.0..=-44.0).contains(&db),
            "0.5 秒後 {db:.1}dB(-50dB 前後のはず)"
        );
        let _ = (0..(sr * 0.5) as usize).map(|_| v.next(&p)).count();
        assert!(v.finished(), "1 秒で解放されるはず(以前は約 11.5 秒)");
    }

    /// 鍵盤ごとの調整(key_adjust): 調整した鍵盤だけ音量・長さが変わり、またいだゾーンはほかの鍵盤のまま
    #[test]
    fn key_adjust_changes_only_that_key() {
        let sr = 48_000.0;
        let data = sine_data(220.0, 1.0, sr);
        let zones = Arc::new(vec![zone(30, 50, 38.0, data)]);
        let mut map = glaux_core::ParamMap::new();
        map.insert(
            "key_adjust".into(),
            glaux_core::ParamValue::Enum("38:-6:0:40:100".into()),
        );
        let adj = crate::bake_sf2(&map, zones.clone());
        let plain = crate::bake_sf2(&Default::default(), zones);
        assert_eq!(adj.zones.len(), 3, "38 だけのゾーンに分かれるはず");
        let render = |p: &MultiSamplerParams, key: u8| {
            let mut v = MultiVoice::start(p, key, 1.0, Articulation::Normal, sr);
            (0..(sr as usize)).map(|_| v.next(p)).collect::<Vec<f32>>()
        };
        let (a, b) = (render(&adj, 38), render(&plain, 38));
        let db = 20.0 * (rms(&a[2_400..9_600]) / rms(&b[2_400..9_600])).log10();
        assert!((-7.5..=-4.5).contains(&db), "頭は -6dB 前後のはず: {db:.1}");
        // 長さ 40 %: 0.4 秒より後は鳴らない(元は 1 秒鳴る)
        assert!(
            rms(&a[(sr * 0.42) as usize..]) < 1e-4,
            "40 % の所で消えるはず"
        );
        assert!(rms(&b[(sr * 0.5) as usize..(sr * 0.9) as usize]) > 0.1);
        // ほかの鍵盤はそのまま
        let (c, d) = (render(&adj, 37), render(&plain, 37));
        assert!((rms(&c) - rms(&d)).abs() < 1e-4, "37 は変わらないはず");
    }

    #[test]
    fn key_adjust_parses_and_ignores_bad_items() {
        let a = crate::parse_key_adjust("38:-3:0.5:60:50, x:1, 200:0, 42:2,38:1");
        assert_eq!(a.len(), 2);
        assert_eq!(a[0].key, 42);
        assert_eq!(a[0].length, 1.0);
        assert_eq!(a[1].key, 38);
        assert_eq!(a[1].volume_db, 1.0);
    }

    #[test]
    fn selects_zone_by_key_range() {
        // 低音域と高音域で別サンプル(周波数で見分ける)
        let low = sine_data(110.0, 0.5, 48_000.0);
        let high = sine_data(880.0, 0.5, 48_000.0);
        let p = MultiSamplerParams {
            zones: Arc::new(vec![zone(0, 59, 48.0, low), zone(60, 127, 72.0, high)]),
            gain: 1.0,
            cc: Default::default(),
        };
        let render = |pitch: u8| {
            let mut v = MultiVoice::start(&p, pitch, 1.0, Articulation::Normal, 48_000.0);
            (0..4_800).map(|_| v.next(&p)).collect::<Vec<f32>>()
        };
        let crossings = |v: &[f32]| v.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
        // root で弾けば等速: 低ゾーン 110Hz、高ゾーン 880Hz
        let lo = crossings(&render(48));
        let hi = crossings(&render(72));
        assert!(
            hi as f32 / lo as f32 > 6.0,
            "音域でゾーンが切り替わるはず: lo={lo} hi={hi}"
        );
    }

    #[test]
    fn loop_sustains_long_notes() {
        // 0.1 秒しかないサンプルでも、ループがあれば 1 秒後も鳴っている
        let data = sine_data(220.0, 0.1, 48_000.0);
        let mut looped = zone(0, 127, 57.0, data.clone());
        looped.loop_range = Some((480.0, 4_320.0));
        let p_loop = MultiSamplerParams {
            zones: Arc::new(vec![looped]),
            gain: 1.0,
            cc: Default::default(),
        };
        let p_once = MultiSamplerParams {
            zones: Arc::new(vec![zone(0, 127, 57.0, data)]),
            gain: 1.0,
            cc: Default::default(),
        };
        let late = |p: &MultiSamplerParams| {
            let mut v = MultiVoice::start(p, 57, 1.0, Articulation::Normal, 48_000.0);
            let out: Vec<f32> = (0..48_000).map(|_| v.next(p)).collect();
            rms(&out[43_200..])
        };
        assert!(late(&p_loop) > 0.1, "ループで持続するはず");
        assert!(late(&p_once) < 1e-3, "ループなしは読み切って無音のはず");
    }

    #[test]
    fn release_fades_after_note_off() {
        let data = sine_data(220.0, 0.1, 48_000.0);
        let mut z = zone(0, 127, 57.0, data);
        z.loop_range = Some((480.0, 4_320.0));
        let p = MultiSamplerParams {
            zones: Arc::new(vec![z]),
            gain: 1.0,
            cc: Default::default(),
        };
        let mut v = MultiVoice::start(&p, 57, 1.0, Articulation::Normal, 48_000.0);
        for _ in 0..9_600 {
            v.next(&p);
        }
        v.note_off();
        let mut stopped = false;
        for _ in 0..48_000 {
            v.next(&p);
            if v.finished() {
                stopped = true;
                break;
            }
        }
        assert!(stopped, "リリースで消えるはず");
    }

    /// 明るさの指標: 隣接差分 RMS / RMS(音量に依らない高域の割合)
    fn brightness(v: &[f32]) -> f32 {
        let dd: f32 = v.windows(2).map(|w| (w[1] - w[0]).powi(2)).sum();
        let ss: f32 = v.iter().map(|s| s * s).sum();
        (dd / ss.max(1e-12)).sqrt()
    }

    /// 倍音を含む波形(矩形波)のサンプル
    fn square_data(freq: f32, secs: f32, sr: f32) -> Arc<crate::Wave> {
        let frames: Vec<f32> = (0..(sr * secs) as usize)
            .map(|i| {
                if ((i as f32 * freq / sr).fract()) < 0.5 {
                    0.5
                } else {
                    -0.5
                }
            })
            .collect();
        Arc::new(crate::Wave::from_f32(&frames, sr))
    }

    #[test]
    fn lowpass_filter_darkens_tone() {
        let data = square_data(220.0, 0.5, 48_000.0);
        let mut dark = zone(0, 127, 57.0, data.clone());
        dark.modu.cutoff_hz = 300.0;
        let render = |z: Zone| {
            let p = MultiSamplerParams {
                zones: Arc::new(vec![z]),
                gain: 1.0,
                cc: Default::default(),
            };
            let mut v = MultiVoice::start(&p, 57, 1.0, Articulation::Normal, 48_000.0);
            (0..9_600).map(|_| v.next(&p)).collect::<Vec<f32>>()
        };
        let open = brightness(&render(zone(0, 127, 57.0, data)));
        let closed = brightness(&render(dark));
        assert!(
            closed < open * 0.4,
            "カットオフ 300Hz で高域が落ちるはず: open={open} closed={closed}"
        );
    }

    #[test]
    fn vibrato_lfo_modulates_pitch() {
        let data = sine_data(220.0, 1.0, 48_000.0);
        let mut z = zone(0, 127, 57.0, data);
        z.modu.vib_to_pitch = 100.0; // ±半音
        z.modu.vib_freq = 6.0;
        z.modu.vib_delay = 0.0;
        let p = MultiSamplerParams {
            zones: Arc::new(vec![z]),
            gain: 1.0,
            cc: Default::default(),
        };
        let mut v = MultiVoice::start(&p, 57, 1.0, Articulation::Normal, 48_000.0);
        let out: Vec<f32> = (0..48_000).map(|_| v.next(&p)).collect();
        // ゼロクロス間隔(周期)の最小と最大が半音ぶん(約 6%)以上開く
        let crossings: Vec<usize> = out
            .windows(2)
            .enumerate()
            .filter(|(_, w)| w[0] < 0.0 && w[1] >= 0.0)
            .map(|(i, _)| i)
            .collect();
        let periods: Vec<usize> = crossings.windows(2).map(|w| w[1] - w[0]).collect();
        let (mn, mx) = periods[10..]
            .iter()
            .fold((usize::MAX, 0), |(a, b), &x| (a.min(x), b.max(x)));
        assert!(
            mx as f32 / mn as f32 > 1.06,
            "ビブラートで周期が揺れるはず: min={mn} max={mx}"
        );
    }

    #[test]
    fn mod_envelope_opens_filter_then_closes() {
        let data = square_data(220.0, 1.0, 48_000.0);
        let mut z = zone(0, 127, 57.0, data);
        z.modu.cutoff_hz = 300.0;
        z.modu.env_to_filter = 4800.0; // +4 オクターブ開く
        z.modu.env_attack = 0.005;
        z.modu.env_decay = 0.15;
        z.modu.env_sustain = 0.0;
        let p = MultiSamplerParams {
            zones: Arc::new(vec![z]),
            gain: 1.0,
            cc: Default::default(),
        };
        let mut v = MultiVoice::start(&p, 57, 1.0, Articulation::Normal, 48_000.0);
        let out: Vec<f32> = (0..48_000).map(|_| v.next(&p)).collect();
        let early = brightness(&out[480..4_800]); // 10〜100ms: 開いている
        let late = brightness(&out[38_400..48_000]); // 800ms〜: 閉じた
        assert!(
            early > late * 2.0,
            "エンベロープで開いてから閉じるはず: early={early} late={late}"
        );
    }

    #[test]
    fn layered_zones_play_together() {
        // 同じ音域に 2 ゾーン(ステレオペア相当)→ 両方鳴る
        let a = sine_data(220.0, 0.3, 48_000.0);
        let b = sine_data(220.0, 0.3, 48_000.0);
        let p2 = MultiSamplerParams {
            zones: Arc::new(vec![zone(0, 127, 57.0, a.clone()), zone(0, 127, 57.0, b)]),
            gain: 1.0,
            cc: Default::default(),
        };
        let p1 = MultiSamplerParams {
            zones: Arc::new(vec![zone(0, 127, 57.0, a)]),
            gain: 1.0,
            cc: Default::default(),
        };
        let level = |p: &MultiSamplerParams| {
            let mut v = MultiVoice::start(p, 57, 1.0, Articulation::Normal, 48_000.0);
            let out: Vec<f32> = (0..4_800).map(|_| v.next(p)).collect();
            rms(&out)
        };
        // 等パワー正規化(1/√n)なので、同位相 2 枚は √2 倍まで
        let r = level(&p2) / level(&p1);
        assert!(
            (1.2..1.6).contains(&r),
            "2 レイヤーは √2 倍程度になるはず: {r}"
        );
    }

    #[test]
    fn round_robin_random_one_shot_and_choke() {
        let sr = 48_000.0;
        let a = sine_data(220.0, 0.5, sr);
        let b = sine_data(880.0, 0.5, sr);
        // 同じ鍵盤に 2 つ(ラウンドロビン 1 回目・2 回目)
        let mut z1 = zone(60, 60, 60.0, a.clone());
        z1.play.seq_length = 2;
        z1.play.seq_position = 1;
        let mut z2 = zone(60, 60, 60.0, b.clone());
        z2.play.seq_length = 2;
        z2.play.seq_position = 2;
        let p = MultiSamplerParams {
            zones: Arc::new(vec![z1, z2]),
            gain: 1.0,
            cc: Default::default(),
        };
        let freq = |variant: u32| {
            let mut v = MultiVoice::start_variant(&p, 60, 1.0, Articulation::Normal, sr, variant);
            let x: Vec<f32> = (0..4_800).map(|_| v.next(&p)).collect();
            x.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count()
        };
        assert!(freq(0) < 30 && freq(1) > 60, "{} {}", freq(0), freq(1));
        assert_eq!(freq(0), freq(2));
        // 乱数で選ぶ(下半分と上半分)
        let mut r1 = zone(62, 62, 62.0, a.clone());
        r1.play.rand_hi = 0.5;
        let mut r2 = zone(62, 62, 62.0, b.clone());
        r2.play.rand_lo = 0.5;
        let p2 = MultiSamplerParams {
            zones: Arc::new(vec![r1, r2]),
            gain: 1.0,
            cc: Default::default(),
        };
        let v_low = MultiVoice::start_variant(&p2, 62, 1.0, Articulation::Normal, sr, 0);
        let v_high = MultiVoice::start_variant(&p2, 62, 1.0, Articulation::Normal, sr, 0xC000_0000);
        assert_eq!(v_low.players.iter().filter(|pl| pl.active).count(), 1);
        assert_eq!(v_high.players[0].zone, 1);
        // ワンショットは離しても鳴り続け、チョークのグループで止まる
        let mut open = zone(46, 46, 46.0, a.clone());
        open.play.one_shot = true;
        open.play.off_by = 1;
        let mut closed = zone(42, 42, 42.0, b.clone());
        closed.play.group = 1;
        let p3 = MultiSamplerParams {
            zones: Arc::new(vec![open, closed]),
            gain: 1.0,
            cc: Default::default(),
        };
        let mut v = MultiVoice::start(&p3, 46, 1.0, Articulation::Normal, sr);
        for _ in 0..100 {
            v.next(&p3);
        }
        v.note_off();
        for _ in 0..4_800 {
            v.next(&p3);
        }
        assert!(!v.finished(), "ワンショットは最後まで");
        let c = MultiVoice::start(&p3, 42, 1.0, Articulation::Normal, sr);
        assert_eq!(c.group(), 1);
        assert!(v.stopped_by(1));
        v.choke();
        for _ in 0..2_400 {
            v.next(&p3);
        }
        assert!(v.finished(), "チョークで止まる");
    }

    #[test]
    fn sfz_velocity_curve() {
        let mut play = ZonePlay::default();
        assert_eq!(
            play.vel_gain(0.3),
            1.0,
            "SoundFont はそのまま(比例は別に掛かる)"
        );
        play.veltrack = Some(1.0);
        // 2 乗の曲線: 半分の強さで 1/4
        assert!((play.vel_gain(0.5) * 0.5 - 0.25).abs() < 1e-6);
        // amp_velcurve_63=1: 63 で最大になり、そこから上は 1 のまま
        play.velcurve = [(63, 1.0), (0, 0.0), (0, 0.0), (0, 0.0)];
        play.velcurve_len = 1;
        assert!((play.vel_gain(63.0 / 127.0) * 63.0 / 127.0 - 1.0).abs() < 1e-5);
        assert!((play.vel_gain(0.25) * 0.25 - 0.25 / (63.0 / 127.0)).abs() < 1e-3);
        assert!((play.vel_gain(1.0) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn zone_plays_only_its_range_of_a_shared_wave() {
        let sr = 48_000.0;
        let data = Arc::new(crate::Wave::from_f32(
            &(0..1000).map(|i| i as f32 / 1000.0).collect::<Vec<_>>(),
            sr,
        ));
        let mut z = zone(60, 60, 60.0, data);
        z.start = 200;
        z.end = 600;
        let p = MultiSamplerParams {
            zones: Arc::new(vec![z]),
            gain: 1.0,
            cc: Default::default(),
        };
        let mut v = MultiVoice::start(&p, 60, 1.0, Articulation::Normal, sr);
        let mut n = 0;
        while !v.finished() && n < 2000 {
            v.next(&p);
            n += 1;
        }
        assert!((395..=405).contains(&n), "範囲の 400 サンプルだけ鳴る: {n}");
    }
}
