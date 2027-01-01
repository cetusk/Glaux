//! 楽器の種別ディスパッチ。glaux-engine のボイスプールが保持する型。
//!
//! すべて `Copy` 可能な小さい値型で、`next` / `note_off` / `finished` は
//! アロケーションしない(RT セーフ)。

use crate::acoustic_bow::{AcousticBowParams, AcousticBowVoice};
use crate::acoustic_perc::{AcousticPercParams, AcousticPercVoice};
use crate::acoustic_string::{AcousticStringParams, AcousticStringVoice};
use crate::acoustic_wind::{AcousticWindParams, AcousticWindVoice};
use crate::additive::{AdditiveParams, AdditiveVoice};
use crate::drum::{DrumParams, DrumVoice};
use crate::electric_string::{ElectricStringParams, ElectricStringVoice};
use crate::fm::{FmParams, FmVoice};
use crate::fm4::{Fm4Params, Fm4Voice};
use crate::granular::{GranularParams, GranularVoice};
use crate::multi::{MultiSamplerParams, MultiVoice};
use crate::pluck::{PluckParams, PluckVoice};
use crate::sampler::{SamplerParams, SamplerVoice};
use crate::subtractive::{SubtractiveParams, SubtractiveVoice};
use crate::wavetable::{WavetableParams, WavetableVoice};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum InstrumentKind {
    Subtractive,
    Drum,
    Pluck,
    Sampler,
    Sf2,
    Fm,
    Wavetable,
    Fm4,
    Granular,
    Additive,
    AcousticString,
    AcousticBow,
    AcousticWind,
    AcousticPerc,
    ElectricString,
}

/// トラックごとに焼き込まれたパラメータ。
/// Sampler は波形の `Arc` を持つため Copy ではない(clone は参照カウントのみで
/// アロケーションしないので、オーディオスレッドでも安全)。
/// 大きい種類も Box に入れない(オーディオスレッドで写して、オートメーションの値を当てるため)。
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq)]
pub enum InstrumentParams {
    Subtractive(SubtractiveParams),
    Drum(DrumParams),
    Pluck(PluckParams),
    Sampler(SamplerParams),
    Sf2(MultiSamplerParams),
    Fm(FmParams),
    Wavetable(WavetableParams),
    Fm4(Fm4Params),
    Granular(GranularParams),
    Additive(AdditiveParams),
    AcousticString(AcousticStringParams),
    AcousticBow(AcousticBowParams),
    AcousticWind(AcousticWindParams),
    AcousticPerc(AcousticPercParams),
    ElectricString(ElectricStringParams),
}

impl InstrumentParams {
    /// 波形・テーブルなどの共有データ(`Arc`)を持つか。オーディオスレッドで最後の持ち主として手放すと、
    /// 大きな解放がそこで起きるので、レンダラは別のスレッドへ渡して捨てる
    pub fn holds_shared_data(&self) -> bool {
        matches!(
            self,
            InstrumentParams::Sampler(_)
                | InstrumentParams::Sf2(_)
                | InstrumentParams::Wavetable(_)
                | InstrumentParams::Granular(_)
        )
    }

    /// 音源が CC1(`i` = 0)/ CC11(`i` = 1)に自分の割り当てを持つか(SFZ の `volume_oncc1` など)。
    /// 持たなければ、エンジンが共通のビブラート・音量として効かせる
    pub fn uses_cc(&self, i: usize) -> bool {
        matches!(self, InstrumentParams::Sf2(p) if p.cc.used.get(i).copied().unwrap_or(false))
    }

    /// CC1 / CC11 の今の値を当てた写し。割り当てを持たない・値が無いなら None(そのまま鳴らせばよい)。
    /// 波形は共有したまま写すので、アロケーションしない(オーディオスレッドで呼べる)
    pub fn with_cc(&self, value: [Option<f32>; 2]) -> Option<InstrumentParams> {
        let InstrumentParams::Sf2(p) = self else {
            return None;
        };
        let live: [Option<f32>; 2] = std::array::from_fn(|i| {
            let v = value[i].filter(|_| p.cc.used[i]);
            v.map(|v| v.clamp(0.0, 1.0))
        });
        if live == [None; 2] {
            return None;
        }
        let mut p = p.clone();
        p.cc.value = live;
        Some(InstrumentParams::Sf2(p))
    }
}

impl Default for InstrumentParams {
    /// 作るのは最初の 1 回だけで、後は写すだけ(つまみの名前を組み立てて引くのでヒープを使う。
    /// レンダラがオーディオスレッドで空きを埋めるのに使うため、2 回目からはアロケーションしない)
    fn default() -> Self {
        static DEFAULT: std::sync::OnceLock<InstrumentParams> = std::sync::OnceLock::new();
        DEFAULT
            .get_or_init(|| crate::params::bake_instrument(None).1)
            .clone()
    }
}

/// [`VoiceState::render_block`] の結果
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rendered {
    /// 作ったサンプル数(渡した長さより短ければ、その次のサンプルの前で鳴り終わった)
    pub frames: usize,
    /// 左右の差を書いたか
    pub stereo: bool,
}

/// 発音中の 1 ボイス。
/// 撥弦の弦のバッファは起動時に確保した置き場([`crate::string_pool`])から借りるので、ボイス自体は小さい
/// (借りたバッファを返すため、コピーはできない)。
#[allow(clippy::large_enum_variant)]
#[derive(Debug)]
pub enum VoiceState {
    Subtractive(SubtractiveVoice),
    Drum(DrumVoice),
    Pluck(PluckVoice),
    Fm(FmVoice),
    Wavetable(WavetableVoice),
    Sampler(SamplerVoice),
    Sf2(MultiVoice),
    Fm4(Fm4Voice),
    Granular(GranularVoice),
    Additive(AdditiveVoice),
    AcousticString(AcousticStringVoice),
    AcousticBow(AcousticBowVoice),
    AcousticWind(AcousticWindVoice),
    AcousticPerc(AcousticPercVoice),
    ElectricString(ElectricStringVoice),
}

impl VoiceState {
    pub fn start(
        params: &InstrumentParams,
        freq: f32,
        pitch: u8,
        vel: f32,
        articulation: glaux_core::Articulation,
        sample_rate: f32,
    ) -> VoiceState {
        match params {
            InstrumentParams::Subtractive(p) => VoiceState::Subtractive(SubtractiveVoice::start(
                p,
                freq,
                vel,
                articulation,
                sample_rate,
            )),
            InstrumentParams::Drum(p) => {
                // ドラムは音程楽器ほど奏法の情報がない。アクセントとゴーストノートの強弱を反映する
                let vel = match articulation {
                    glaux_core::Articulation::Accent => (vel * 1.3).min(1.0),
                    glaux_core::Articulation::GhostNote => (vel * 0.38).max(0.04),
                    _ => vel,
                };
                VoiceState::Drum(DrumVoice::start(p, pitch, vel, sample_rate))
            }
            InstrumentParams::Pluck(p) => {
                VoiceState::Pluck(PluckVoice::start(p, freq, vel, articulation, sample_rate))
            }
            InstrumentParams::Fm(p) => {
                VoiceState::Fm(FmVoice::start(p, freq, vel, articulation, sample_rate))
            }
            InstrumentParams::Fm4(p) => {
                VoiceState::Fm4(Fm4Voice::start(p, freq, vel, articulation, sample_rate))
            }
            InstrumentParams::Additive(p) => VoiceState::Additive(AdditiveVoice::start(
                p,
                freq,
                vel,
                articulation,
                sample_rate,
            )),
            InstrumentParams::Granular(p) => VoiceState::Granular(GranularVoice::start(
                p,
                pitch,
                vel,
                articulation,
                sample_rate,
            )),
            InstrumentParams::Wavetable(p) => VoiceState::Wavetable(WavetableVoice::start(
                p,
                freq,
                vel,
                articulation,
                sample_rate,
            )),
            InstrumentParams::Sampler(p) => VoiceState::Sampler(SamplerVoice::start(
                p,
                pitch,
                vel,
                articulation,
                sample_rate,
            )),
            InstrumentParams::Sf2(p) => {
                VoiceState::Sf2(MultiVoice::start(p, pitch, vel, articulation, sample_rate))
            }
            InstrumentParams::AcousticString(p) => VoiceState::AcousticString(
                AcousticStringVoice::start(p, freq, vel, articulation, sample_rate, 0),
            ),
            InstrumentParams::AcousticBow(p) => VoiceState::AcousticBow(AcousticBowVoice::start(
                p,
                freq,
                vel,
                articulation,
                sample_rate,
                0,
            )),
            InstrumentParams::AcousticWind(p) => VoiceState::AcousticWind(
                AcousticWindVoice::start(p, freq, vel, articulation, sample_rate, 0),
            ),
            InstrumentParams::AcousticPerc(p) => VoiceState::AcousticPerc(
                AcousticPercVoice::start(p, freq, vel, articulation, sample_rate, 0),
            ),
            InstrumentParams::ElectricString(p) => VoiceState::ElectricString(
                ElectricStringVoice::start(p, freq, vel, articulation, sample_rate, 0),
            ),
        }
    }

    /// ノートのピッチカーブを付ける(ドラムは無視)。発音直後に呼ぶ。
    pub fn set_curve(&mut self, curve: &crate::expr::PitchCurve) {
        match self {
            VoiceState::Subtractive(v) => v.expr.set_curve(curve),
            VoiceState::Pluck(v) => v.expr.set_curve(curve),
            VoiceState::Fm(v) => v.expr.set_curve(curve),
            VoiceState::Fm4(v) => v.expr.set_curve(curve),
            VoiceState::Granular(v) => v.expr.set_curve(curve),
            VoiceState::Additive(v) => v.expr.set_curve(curve),
            VoiceState::Wavetable(v) => v.expr.set_curve(curve),
            VoiceState::Sampler(v) => v.expr.set_curve(curve),
            VoiceState::Sf2(v) => v.expr.set_curve(curve),
            VoiceState::AcousticString(v) => v.set_curve(curve),
            VoiceState::AcousticBow(v) => v.expr.set_curve(curve),
            VoiceState::AcousticWind(v) => v.expr.set_curve(curve),
            VoiceState::AcousticPerc(v) => v.expr.set_curve(curve),
            VoiceState::ElectricString(v) => v.set_curve(curve),
            VoiceState::Drum(_) => {}
        }
    }

    /// ノートのビブラートの引数を付ける(奏法のビブラートの代わり)
    pub fn set_vibrato(&mut self, spec: &crate::expr::VibratoSpec) {
        match self {
            VoiceState::Subtractive(v) => v.expr.set_vibrato(spec),
            VoiceState::Pluck(v) => v.expr.set_vibrato(spec),
            VoiceState::Fm(v) => v.expr.set_vibrato(spec),
            VoiceState::Fm4(v) => v.expr.set_vibrato(spec),
            VoiceState::Granular(v) => v.expr.set_vibrato(spec),
            VoiceState::Additive(v) => v.expr.set_vibrato(spec),
            VoiceState::Wavetable(v) => v.expr.set_vibrato(spec),
            VoiceState::Sampler(v) => v.expr.set_vibrato(spec),
            VoiceState::Sf2(v) => v.expr.set_vibrato(spec),
            VoiceState::AcousticString(v) => v.expr.set_vibrato(spec),
            VoiceState::AcousticBow(v) => v.expr.set_vibrato(spec),
            VoiceState::AcousticWind(v) => v.expr.set_vibrato(spec),
            VoiceState::AcousticPerc(v) => v.expr.set_vibrato(spec),
            VoiceState::ElectricString(v) => v.expr.set_vibrato(spec),
            VoiceState::Drum(_) => {}
        }
    }

    /// モジュレーションホイール(CC1、0〜1)。上げるほどビブラートが深くなる(ドラムは無視)。
    /// 鳴っている途中で何度呼んでもよい
    pub fn set_mod_wheel(&mut self, wheel: f32) {
        match self {
            VoiceState::Subtractive(v) => v.expr.set_wheel(wheel),
            VoiceState::Pluck(v) => v.expr.set_wheel(wheel),
            VoiceState::Fm(v) => v.expr.set_wheel(wheel),
            VoiceState::Fm4(v) => v.expr.set_wheel(wheel),
            VoiceState::Granular(v) => v.expr.set_wheel(wheel),
            VoiceState::Additive(v) => v.expr.set_wheel(wheel),
            VoiceState::Wavetable(v) => v.expr.set_wheel(wheel),
            VoiceState::Sampler(v) => v.expr.set_wheel(wheel),
            VoiceState::Sf2(v) => v.expr.set_wheel(wheel),
            VoiceState::AcousticString(v) => v.expr.set_wheel(wheel),
            VoiceState::AcousticBow(v) => v.expr.set_wheel(wheel),
            VoiceState::AcousticWind(v) => v.expr.set_wheel(wheel),
            VoiceState::AcousticPerc(v) => v.expr.set_wheel(wheel),
            VoiceState::ElectricString(v) => v.expr.set_wheel(wheel),
            VoiceState::Drum(_) => {}
        }
    }

    /// 1 サンプル生成。`params` はボイス生成時と同じ楽器種であること
    /// (種別が変わるデータ差し替え時はエンジンがボイスを作り直す)。
    pub fn next(&mut self, params: &InstrumentParams) -> f32 {
        match (self, params) {
            (VoiceState::Subtractive(v), InstrumentParams::Subtractive(p)) => v.next(p),
            (VoiceState::Drum(v), InstrumentParams::Drum(p)) => v.next(p),
            (VoiceState::Pluck(v), InstrumentParams::Pluck(p)) => v.next(p),
            (VoiceState::Fm(v), InstrumentParams::Fm(p)) => v.next(p),
            (VoiceState::Fm4(v), InstrumentParams::Fm4(p)) => v.next(p),
            (VoiceState::Granular(v), InstrumentParams::Granular(p)) => v.next(p),
            (VoiceState::Additive(v), InstrumentParams::Additive(p)) => v.next(p),
            (VoiceState::Wavetable(v), InstrumentParams::Wavetable(p)) => v.next(p),
            (VoiceState::Sampler(v), InstrumentParams::Sampler(p)) => v.next(p),
            (VoiceState::Sf2(v), InstrumentParams::Sf2(p)) => v.next(p),
            (VoiceState::AcousticString(v), InstrumentParams::AcousticString(p)) => {
                v.next_stereo(p).0
            }
            (VoiceState::AcousticBow(v), InstrumentParams::AcousticBow(p)) => v.next_stereo(p).0,
            (VoiceState::AcousticWind(v), InstrumentParams::AcousticWind(p)) => v.next_stereo(p).0,
            (VoiceState::AcousticPerc(v), InstrumentParams::AcousticPerc(p)) => v.next_stereo(p).0,
            (VoiceState::ElectricString(v), InstrumentParams::ElectricString(p)) => v.next(p),
            _ => 0.0,
        }
    }

    /// 1 サンプルを (中央, 左右の差) で生成する(L = 中央 + 差、R = 中央 − 差)。
    /// 左右に広げられる音源(減算・ウェーブテーブル・ステレオのサンプラー・グラニュラー・生楽器の物理モデル)以外は差が 0
    pub fn next_stereo(&mut self, params: &InstrumentParams) -> (f32, f32) {
        match (self, params) {
            (VoiceState::Subtractive(v), InstrumentParams::Subtractive(p)) => v.next_stereo(p),
            (VoiceState::Wavetable(v), InstrumentParams::Wavetable(p)) => v.next_stereo(p),
            (VoiceState::Sampler(v), InstrumentParams::Sampler(p)) => v.next_stereo(p),
            (VoiceState::Granular(v), InstrumentParams::Granular(p)) => v.next_stereo(p),
            (VoiceState::AcousticString(v), InstrumentParams::AcousticString(p)) => {
                v.next_stereo(p)
            }
            (VoiceState::AcousticBow(v), InstrumentParams::AcousticBow(p)) => v.next_stereo(p),
            (VoiceState::AcousticWind(v), InstrumentParams::AcousticWind(p)) => v.next_stereo(p),
            (VoiceState::AcousticPerc(v), InstrumentParams::AcousticPerc(p)) => v.next_stereo(p),
            (v, p) => (v.next(p), 0.0),
        }
    }

    /// `mid.len()` サンプルをまとめて作り、`mid` に中央、`side` に左右の差を書く([`Self::next_stereo`] を
    /// 並べたのとビット単位で同じ音)。音源の種類の見分けは 1 回だけなので、1 サンプルずつ呼ぶより速い。
    /// `stop` なら、鳴り終わった([`Self::finished`])サンプルの手前で止める。
    /// 返り値は作ったサンプル数と、`side` を書いたか(書かなければ差は 0)
    pub fn render_block(
        &mut self,
        params: &InstrumentParams,
        mid: &mut [f32],
        side: &mut [f32],
        stop: bool,
    ) -> Rendered {
        let n = mid.len().min(side.len());
        let (mid, side) = (&mut mid[..n], &mut side[..n]);
        let mono = |frames| Rendered {
            frames,
            stereo: false,
        };
        match (self, params) {
            (VoiceState::Subtractive(v), InstrumentParams::Subtractive(p)) => {
                v.render_block(p, mid, side, stop)
            }
            (VoiceState::Wavetable(v), InstrumentParams::Wavetable(p)) => {
                v.render_block(p, mid, side, stop)
            }
            (VoiceState::Sampler(v), InstrumentParams::Sampler(p)) => {
                v.render_block(p, mid, side, stop)
            }
            (VoiceState::Granular(v), InstrumentParams::Granular(p)) => {
                v.render_block(p, mid, side, stop)
            }
            (VoiceState::AcousticString(v), InstrumentParams::AcousticString(p)) => Rendered {
                frames: v.render_block(p, mid, side, stop),
                stereo: true,
            },
            (VoiceState::AcousticBow(v), InstrumentParams::AcousticBow(p)) => Rendered {
                frames: v.render_block(p, mid, side, stop),
                stereo: true,
            },
            (VoiceState::AcousticWind(v), InstrumentParams::AcousticWind(p)) => Rendered {
                frames: v.render_block(p, mid, side, stop),
                stereo: true,
            },
            (VoiceState::AcousticPerc(v), InstrumentParams::AcousticPerc(p)) => Rendered {
                frames: v.render_block(p, mid, side, stop),
                stereo: true,
            },
            (VoiceState::Drum(v), InstrumentParams::Drum(p)) => mono(v.render_block(p, mid, stop)),
            (VoiceState::Pluck(v), InstrumentParams::Pluck(p)) => {
                mono(v.render_block(p, mid, stop))
            }
            (VoiceState::Fm(v), InstrumentParams::Fm(p)) => mono(v.render_block(p, mid, stop)),
            (VoiceState::Fm4(v), InstrumentParams::Fm4(p)) => mono(v.render_block(p, mid, stop)),
            (VoiceState::Additive(v), InstrumentParams::Additive(p)) => {
                mono(v.render_block(p, mid, stop))
            }
            (VoiceState::Sf2(v), InstrumentParams::Sf2(p)) => mono(v.render_block(p, mid, stop)),
            (VoiceState::ElectricString(v), InstrumentParams::ElectricString(p)) => {
                mono(v.render_block(p, mid, stop))
            }
            // 種類の合わない組: 音は出ない(状態も進まない)
            (v, p) => {
                if stop && v.finished(p) {
                    return mono(0);
                }
                mid.fill(0.0);
                mono(n)
            }
        }
    }

    /// レガートでつながれた音: 立ち上がりを飛ばす(エンベロープを持つシンセのみ。
    /// サンプル・撥弦はエンジン側のフェードで立ち上がりを消す)。発音直後に呼ぶ。
    pub fn skip_attack(&mut self, params: &InstrumentParams) {
        match (self, params) {
            (VoiceState::Subtractive(v), InstrumentParams::Subtractive(p)) => v.skip_attack(p),
            (VoiceState::Fm(v), InstrumentParams::Fm(p)) => v.skip_attack(p),
            (VoiceState::Fm4(v), InstrumentParams::Fm4(p)) => v.skip_attack(p),
            (VoiceState::Additive(v), InstrumentParams::Additive(p)) => v.skip_attack(p),
            (VoiceState::Wavetable(v), InstrumentParams::Wavetable(p)) => v.skip_attack(p),
            _ => {}
        }
    }

    /// レガートで、同じ声のまま次の音へ移れる音源か(シンセ系と、弓・息で鳴らし続ける物理モデル。
    /// サンプル・撥弦・ドラムは受け渡しでつなぐ)
    pub fn can_glide(&self) -> bool {
        matches!(
            self,
            VoiceState::Subtractive(_)
                | VoiceState::Wavetable(_)
                | VoiceState::Fm(_)
                | VoiceState::Fm4(_)
                | VoiceState::Additive(_)
                | VoiceState::AcousticString(_)
                | VoiceState::AcousticBow(_)
                | VoiceState::AcousticWind(_)
                | VoiceState::ElectricString(_)
        )
    }

    /// レガートで次の音へ移る(発音し直さず高さだけ変える)。移れない音源なら false
    pub fn glide_to(
        &mut self,
        freq: f32,
        articulation: glaux_core::Articulation,
        sample_rate: f32,
    ) -> bool {
        match self {
            VoiceState::Subtractive(v) => v.glide_to(freq, articulation, sample_rate),
            VoiceState::Wavetable(v) => v.glide_to(freq, articulation, sample_rate),
            VoiceState::Fm(v) => v.glide_to(freq, articulation, sample_rate),
            VoiceState::Fm4(v) => v.glide_to(freq, articulation, sample_rate),
            VoiceState::Additive(v) => v.glide_to(freq, articulation, sample_rate),
            VoiceState::AcousticString(v) => v.glide_to(freq, articulation),
            VoiceState::AcousticBow(v) => v.glide_to(freq, articulation),
            VoiceState::AcousticWind(v) => v.glide_to(freq, articulation),
            VoiceState::ElectricString(v) => v.glide_to(freq, articulation),
            _ => return false,
        }
        true
    }

    /// SF2/SFZ のゾーン選び(ラウンドロビン・乱数)付きで鳴らす。他の楽器は `start` と同じ
    pub fn start_variant(
        params: &InstrumentParams,
        freq: f32,
        pitch: u8,
        vel: f32,
        articulation: glaux_core::Articulation,
        sample_rate: f32,
        variant: u32,
    ) -> VoiceState {
        match params {
            InstrumentParams::Sf2(p) => VoiceState::Sf2(MultiVoice::start_variant(
                p,
                pitch,
                vel,
                articulation,
                sample_rate,
                variant,
            )),
            // 減算・ウェーブテーブルは、揺らぎ(analog)の種に使う(音ごとに少しずつ違う音になる)
            InstrumentParams::Subtractive(p) => VoiceState::Subtractive(
                SubtractiveVoice::start_seeded(p, freq, vel, articulation, sample_rate, variant),
            ),
            InstrumentParams::Wavetable(p) => VoiceState::Wavetable(WavetableVoice::start_seeded(
                p,
                freq,
                vel,
                articulation,
                sample_rate,
                variant,
            )),
            // 加算は部分音の揺らぎ(wobble)の種に使う
            InstrumentParams::Additive(p) => VoiceState::Additive(AdditiveVoice::start_seeded(
                p,
                freq,
                vel,
                articulation,
                sample_rate,
                variant,
            )),
            // FM は声ごとのモジュレーターの乱数の形の種に使う
            InstrumentParams::Fm(p) => VoiceState::Fm(FmVoice::start_seeded(
                p,
                freq,
                vel,
                articulation,
                sample_rate,
                variant,
            )),
            InstrumentParams::Fm4(p) => VoiceState::Fm4(Fm4Voice::start_seeded(
                p,
                freq,
                vel,
                articulation,
                sample_rate,
                variant,
            )),
            // グラニュラーは粒の並び(位置・音程・左右のばらつき)の種に使う
            InstrumentParams::Granular(p) => VoiceState::Granular(GranularVoice::start_seeded(
                p,
                pitch,
                vel,
                articulation,
                sample_rate,
                variant,
            )),
            // 生の弦は、弾く位置・硬さの小さなばらつきと雑音の種に使う
            InstrumentParams::AcousticString(p) => VoiceState::AcousticString(
                AcousticStringVoice::start(p, freq, vel, articulation, sample_rate, variant),
            ),
            // 弓・息の揺れと雑音の種
            InstrumentParams::AcousticBow(p) => VoiceState::AcousticBow(AcousticBowVoice::start(
                p,
                freq,
                vel,
                articulation,
                sample_rate,
                variant,
            )),
            InstrumentParams::AcousticWind(p) => VoiceState::AcousticWind(
                AcousticWindVoice::start(p, freq, vel, articulation, sample_rate, variant),
            ),
            // 打つ位置・硬さ・鳴りの割合の揺れと雑音の種
            InstrumentParams::AcousticPerc(p) => VoiceState::AcousticPerc(
                AcousticPercVoice::start(p, freq, vel, articulation, sample_rate, variant),
            ),
            InstrumentParams::ElectricString(p) => VoiceState::ElectricString(
                ElectricStringVoice::start(p, freq, vel, articulation, sample_rate, variant),
            ),
            _ => Self::start(params, freq, pitch, vel, articulation, sample_rate),
        }
    }

    /// チョークのグループ(SF2/SFZ・ドラムのハイハット。0 = 無し)
    pub fn choke_group(&self) -> u32 {
        self.choke_groups()
            .into_iter()
            .find(|g| *g != 0)
            .unwrap_or(0)
    }

    /// チョークのグループすべて(0 = 無し)。鳴らした直後に、これらで止まる音を止める
    pub fn choke_groups(&self) -> [u32; crate::multi::MAX_LAYERS] {
        match self {
            VoiceState::Sf2(v) => v.groups(),
            VoiceState::Drum(v) => {
                let mut out = [0u32; crate::multi::MAX_LAYERS];
                out[0] = v.group();
                out
            }
            _ => [0; crate::multi::MAX_LAYERS],
        }
    }

    /// グループ `g` が鳴ったら止まる音なら、すばやく止める
    pub fn choke_if(&mut self, g: u32) {
        match self {
            VoiceState::Sf2(v) if v.stopped_by(g) => v.choke(),
            VoiceState::Drum(v) if v.stopped_by(g) => v.choke(),
            _ => {}
        }
    }

    pub fn note_off(&mut self) {
        match self {
            VoiceState::Subtractive(v) => v.note_off(),
            VoiceState::Drum(v) => v.note_off(),
            VoiceState::Pluck(v) => v.note_off(),
            VoiceState::Fm(v) => v.note_off(),
            VoiceState::Fm4(v) => v.note_off(),
            VoiceState::Granular(v) => v.note_off(),
            VoiceState::Additive(v) => v.note_off(),
            VoiceState::Wavetable(v) => v.note_off(),
            VoiceState::Sampler(v) => v.note_off(),
            VoiceState::Sf2(v) => v.note_off(),
            VoiceState::AcousticString(v) => v.note_off(),
            VoiceState::AcousticBow(v) => v.note_off(),
            VoiceState::AcousticWind(v) => v.note_off(),
            VoiceState::AcousticPerc(v) => v.note_off(),
            VoiceState::ElectricString(v) => v.note_off(),
        }
    }

    pub fn finished(&self, params: &InstrumentParams) -> bool {
        match (self, params) {
            (VoiceState::Subtractive(v), _) => v.finished(),
            (VoiceState::Drum(v), InstrumentParams::Drum(p)) => v.finished(p),
            (VoiceState::Drum(_), _) => true,
            (VoiceState::Pluck(v), _) => v.finished(),
            (VoiceState::Fm(v), _) => v.finished(),
            (VoiceState::Fm4(v), _) => v.finished(),
            (VoiceState::Granular(v), _) => v.finished(),
            (VoiceState::Additive(v), _) => v.finished(),
            (VoiceState::Wavetable(v), _) => v.finished(),
            (VoiceState::Sampler(v), _) => v.finished(),
            (VoiceState::Sf2(v), _) => v.finished(),
            (VoiceState::AcousticString(v), _) => v.finished(),
            (VoiceState::AcousticBow(v), _) => v.finished(),
            (VoiceState::AcousticWind(v), _) => v.finished(),
            (VoiceState::AcousticPerc(v), _) => v.finished(),
            (VoiceState::ElectricString(v), _) => v.finished(),
        }
    }
}
