//! 楽器の `ParamSpec` 定義と、`ParamMap`(値のみ)からの焼き込み。
//!
//! description は AI が読む唯一の「つまみの説明書」。聴感上の効果を書くこと。

use crate::acoustic_bow::{AcousticBowParams, ACOUSTIC_BOW_SPECS};
use crate::acoustic_perc::{AcousticPercParams, ACOUSTIC_PERC_SPECS};
use crate::acoustic_string::{AcousticStringParams, ACOUSTIC_STRING_SPECS};
use crate::acoustic_wind::{AcousticWindParams, ACOUSTIC_WIND_SPECS};
use crate::additive::{FORMANT_HZ_RANGE, TILT_RANGE};
use crate::drum::DrumParams;
use crate::electric_string::{ElectricStringParams, ELECTRIC_STRING_SPECS};
use crate::fm::FmParams;
use crate::pluck::PluckParams;
use crate::subtractive::{SubtractiveParams, Waveform};
use crate::tone::set_mod_continuous;
use crate::voice::{InstrumentKind, InstrumentParams};
use crate::wavetable::WavetableParams;
use glaux_core::{Device, ParamMap, ParamRange, ParamSpec, ParamValue, PluginSource};

// ---- 共通のつまみ(subtractive・wavetable。crate::tone。既定値は従来と同じ音) ----

const TONE_SPREAD: ParamSpec = ParamSpec {
    name: "spread",
    display_name: "広がり",
    unit: None,
    range: ParamRange::Float {
        min: 0.0,
        max: 1.0,
        default: 0.0,
        skew: None,
    },
    description: "ユニゾンの声部を左右に広げる量。0 で中央(従来)、0.5〜0.8 で広いスーパーソー・パッド。中央の成分は変わらないので、モノで聴いても音は痩せない。ユニゾン 1 声では効かない。ベースは 0 のまま(低域は中央に)。",
};

const TONE_ANALOG: ParamSpec = ParamSpec {
    name: "analog",
    display_name: "揺らぎ",
    unit: None,
    range: ParamRange::Float {
        min: 0.0,
        max: 1.0,
        default: 0.0,
        skew: None,
    },
    description: "アナログシンセのような揺らぎ。声部ごとの小さな音程のずれ、ゆっくり漂う音程と明るさ、音ごとの音量のばらつきが加わり、同じ音を繰り返しても毎回少し違う「生きた音」になる。0.2〜0.4 で自然、0.7 以上で古い機材のように不安定。",
};

const TONE_FILTER_TYPE: ParamSpec = ParamSpec {
    name: "filter_type",
    display_name: "フィルタの種類",
    unit: None,
    range: ParamRange::Enum {
        choices: &crate::tone::FilterType::NAMES,
        default: "lp12",
    },
    description: "lp12 は 12dB のローパス(従来の音)、lp24 はより急に高域を落とす太いローパス(アナログのベース・パッド)、hp は低域を削って細く軽く、bp は中域だけ残す(電話・ラジオ・鼻にかかった音)、notch はカットオフ付近だけ抜く(フェイザーのような抜け)。\
        formant は母音の 3 つの山で、cutoff の高さで あ(200Hz)→え(480)→い(1130)→お(2700)→う(6400)とつながる(mod1_cutoff で揺らすとしゃべるベース。resonance で母音がはっきりする)。\
        comb は cutoff の高さとその整数倍が鳴る金属・弦の共鳴(resonance で余韻。cutoff 261.6・key_track 1・filter_env 0 で弾いた音程に合う)。",
};

const TONE_PITCH_ENV_SEMI: ParamSpec = ParamSpec {
    name: "pitch_env_semi",
    display_name: "音程のエンベロープ",
    unit: Some("semitones"),
    range: ParamRange::Float {
        min: -48.0,
        max: 48.0,
        default: 0.0,
        skew: None,
    },
    description: "発音の頭だけ音程をずらす量。すぐに元の高さへ着地する。+12〜+36 で「ピュン」と落ちるレーザー・キックのような頭、+1〜+5 でチップチューンの弾み、負で下からしゃくり上げる。0 で掛けない。",
};

const TONE_PITCH_ENV_DECAY: ParamSpec = ParamSpec {
    name: "pitch_env_decay",
    display_name: "音程の着地",
    unit: Some("s"),
    range: ParamRange::Float {
        min: 0.005,
        max: 2.0,
        default: 0.05,
        skew: Some(0.3),
    },
    description: "pitch_env_semi のずれが元の高さに戻るまでの時間。0.02〜0.08 で打撃的な頭、0.3 以上で落ちていくのが聞こえる。",
};

const TONE_DRIVE: ParamSpec = ParamSpec {
    name: "drive",
    display_name: "ドライブ",
    unit: None,
    range: ParamRange::Float {
        min: 0.0,
        max: 1.0,
        default: 0.0,
        skew: None,
    },
    description: "フィルタの前で軽く歪ませる量。上げると倍音が増えて太く・押し出しが強くなる(アナログのベース・リード)。0.2〜0.4 で厚み、0.7 以上でざらついた攻撃的な音。",
};

const TONE_VEL_CUTOFF: ParamSpec = ParamSpec {
    name: "vel_cutoff",
    display_name: "ベロシティで明るさ",
    unit: None,
    range: ParamRange::Float {
        min: 0.0,
        max: 1.0,
        default: 0.0,
        skew: None,
    },
    description: "強く弾くほど明るく、弱く弾くほど暗くなる量。生楽器のような表情が出る。0.3〜0.6 が目安(1 で最弱の音が 3 オクターブ暗い)。",
};

const TONE_KEY_TRACK: ParamSpec = ParamSpec {
    name: "key_track",
    display_name: "キーで明るさ",
    unit: None,
    range: ParamRange::Float {
        min: 0.0,
        max: 1.0,
        default: 0.0,
        skew: None,
    },
    description: "高い音ほどカットオフも上がる量。0 だと高い音がこもり低い音がうるさくなりがち。1 で音の高さに比例(どの音域でも同じ明るさ)。0.5 前後が自然。",
};

const TONE_FILTER_ATTACK: ParamSpec = ParamSpec {
    name: "filter_attack",
    display_name: "フィルタの立ち上がり",
    unit: Some("s"),
    range: ParamRange::Float {
        min: 0.001,
        max: 5.0,
        default: 0.003,
        skew: Some(0.3),
    },
    description: "フィルタのエンベロープが開ききるまでの時間(filter_decay が 0 より大きいときだけ効く)。長くすると、音が鳴ってからゆっくり明るくなる(ワウっと開くパッド)。",
};

const TONE_FILTER_DECAY: ParamSpec = ParamSpec {
    name: "filter_decay",
    display_name: "フィルタの減衰",
    unit: Some("s"),
    range: ParamRange::Float {
        min: 0.0,
        max: 5.0,
        default: 0.0,
        skew: Some(0.3),
    },
    description: "フィルタのエンベロープを音量と別にする。0 は音量の ADSR に従う(従来)。0.1〜0.4 で、音量は伸ばしたまま頭だけ明るい「プラック」「ベースのアタック」、1 以上でゆっくり暗くなるパッド。開く量は filter_env。",
};

const TONE_FILTER_SUSTAIN: ParamSpec = ParamSpec {
    name: "filter_sustain",
    display_name: "フィルタの残り",
    unit: None,
    range: ParamRange::Float {
        min: 0.0,
        max: 1.0,
        default: 0.0,
        skew: None,
    },
    description: "フィルタのエンベロープが減衰した後に残る開き具合(filter_decay が 0 より大きいときだけ効く)。0 で減衰後はカットオフの値まで閉じる。",
};

const TONE_LFO1_RATE: ParamSpec = ParamSpec {
    name: "lfo1_rate",
    display_name: "LFO1 速さ",
    unit: Some("Hz"),
    range: ParamRange::Float {
        min: 0.05,
        max: 20.0,
        default: 5.0,
        skew: Some(0.4),
    },
    description: "LFO1 の速さ。音程のビブラートは 4〜6Hz、ワウやウォブルは 1〜8Hz、ゆっくり動くパッドは 0.1〜0.5Hz。",
};

const TONE_LFO1_DEPTH: ParamSpec = ParamSpec {
    name: "lfo1_depth",
    display_name: "LFO1 深さ",
    unit: None,
    range: ParamRange::Float {
        min: 0.0,
        max: 1.0,
        default: 0.0,
        skew: None,
    },
    description: "LFO1 の深さ。0 で掛からない。行き先によって目安が違う: 音程なら 0.05〜0.1(ビブラート)、カットオフなら 0.2〜0.6(ワウ・ウォブル)、音量なら 0.3〜0.7(トレモロ)、パンなら 0.3〜0.8。",
};

const TONE_LFO1_SHAPE: ParamSpec = ParamSpec {
    name: "lfo1_shape",
    display_name: "LFO1 形",
    unit: None,
    range: ParamRange::Enum {
        choices: &["sine", "triangle", "square", "saw", "random"],
        default: "sine",
    },
    description: "LFO1 の形。sine・triangle はなめらかな揺れ、square は 2 値の切り替え(トリル・刻み)、saw は鋸歯(繰り返す上昇・下降)、random は周期ごとに値が飛ぶ(サンプル&ホールド。電子音らしい不規則な動き)。",
};

const TONE_LFO1_TARGET: ParamSpec = ParamSpec {
    name: "lfo1_target",
    display_name: "LFO1 行き先",
    unit: None,
    range: ParamRange::Enum {
        choices: &["pitch", "cutoff", "amp", "pan", "position", "warp"],
        default: "cutoff",
    },
    description: "LFO1 で動かすもの。pitch(ビブラート)、cutoff(ワウ・ウォブル)、amp(トレモロ)、pan(オートパン)、position(ウェーブテーブルの位置。wavetable だけ)、warp(ウェーブテーブルの変形の量。wavetable だけ)。",
};

const TONE_LFO2_RATE: ParamSpec = ParamSpec {
    name: "lfo2_rate",
    display_name: "LFO2 速さ",
    unit: Some("Hz"),
    range: ParamRange::Float {
        min: 0.05,
        max: 20.0,
        default: 2.0,
        skew: Some(0.4),
    },
    description: "LFO2 の速さ(使い方は LFO1 と同じ。2 本目で別の行き先・別の速さを足す)。",
};

const TONE_LFO2_DEPTH: ParamSpec = ParamSpec {
    name: "lfo2_depth",
    display_name: "LFO2 深さ",
    unit: None,
    range: ParamRange::Float {
        min: 0.0,
        max: 1.0,
        default: 0.0,
        skew: None,
    },
    description: "LFO2 の深さ(0 で掛からない)。",
};

const TONE_LFO2_SHAPE: ParamSpec = ParamSpec {
    name: "lfo2_shape",
    display_name: "LFO2 形",
    unit: None,
    range: ParamRange::Enum {
        choices: &["sine", "triangle", "square", "saw", "random"],
        default: "sine",
    },
    description: "LFO2 の形(LFO1 と同じ)。",
};

const TONE_LFO2_TARGET: ParamSpec = ParamSpec {
    name: "lfo2_target",
    display_name: "LFO2 行き先",
    unit: None,
    range: ParamRange::Enum {
        choices: &["pitch", "cutoff", "amp", "pan", "position", "warp"],
        default: "cutoff",
    },
    description: "LFO2 で動かすもの(LFO1 と同じ)。",
};

// ---- 声ごとのモジュレーター 2 本(crate::tone の mods。共通のつまみは fm・fm4・additive も使う。深さが全部 0 なら掛からない = 従来の音) ----

const TONE_MOD1_RATE: ParamSpec = ParamSpec {
    name: "mod1_rate",
    display_name: "MOD1 速さ",
    unit: None,
    range: ParamRange::Float { min: 0.03125, max: 32.0, default: 2.0, skew: Some(0.4) },
    description: "声ごとのモジュレーター 1 の速さ。拍(4 分音符)あたりの回数でテンポに合う: 1/1 = 0.25、1/2 = 0.5、1/4 = 1、1/4d = 0.667、1/8 = 2、1/8d = 1.333、1/8t = 3、1/16 = 4、1/16t = 6、1/32 = 8。オートメーション(write_wobble)で拍ごとに切り替えると、ワブルがしゃべるように速さを変える。mod1_hz が 0 より大きいときはそちら。",
};

const TONE_MOD1_HZ: ParamSpec = ParamSpec {
    name: "mod1_hz",
    display_name: "MOD1 速さ(Hz)",
    unit: None,
    range: ParamRange::Float { min: 0.0, max: 40.0, default: 0.0, skew: Some(0.4) },
    description: "0 より大きくすると、テンポに合わせず Hz で揺らす(mod1_rate より優先)。0 でテンポに合わせる。",
};

const TONE_MOD1_SHAPE: ParamSpec = ParamSpec {
    name: "mod1_shape",
    display_name: "MOD1 形",
    unit: None,
    range: ParamRange::Enum { choices: &crate::tone::MOD_SHAPE_NAMES, default: "sine" },
    description: "揺れの形。sine・triangle はなめらか、square は 2 値の切り替え、saw_up / saw_down は鋸歯、random は周期ごとに値が飛ぶ。wub はすばやく開いてゆっくり閉じる(定番のワブル)、saw_down_curve は開いてから指数的に閉じる(ブォ)、yoi は 1 周期に 2 つの山(ヨイヨイ)、stairs は 4 段の階段。custom は mod1_points で自分で描く。",
};

const TONE_MOD1_POINTS: ParamSpec = ParamSpec {
    name: "mod1_points",
    display_name: "MOD1 カーブ",
    unit: None,
    range: ParamRange::Enum { choices: &[""], default: "" },
    description: "mod1_shape が custom のときの 1 周期の形。「x,y[,曲がり]; x,y; …」(x は 0〜1 の昇順、y は −1〜1、曲がりは −1〜1 で正なら始めゆっくり)。同じ x を続けると段差。最大 16 点。例:「0,-1; 0.1,1,-0.5; 1,-1,0.6」(すばやく開いてゆっくり閉じる)。",
};

const TONE_MOD1_RETRIG: ParamSpec = ParamSpec {
    name: "mod1_retrig",
    display_name: "MOD1 再トリガ",
    unit: None,
    range: ParamRange::Enum { choices: &["note", "song"], default: "note" },
    description: "note = 音の頭で揺れ直す(音ごとに同じ揺れ。短く刻むワブルの基本)、song = 曲の拍に固定(全部の音がそろい、長い音でも拍の頭で揺れがそろう。速さを拍ごとに替えるとき向き)。",
};

const TONE_MOD1_PHASE: ParamSpec = ParamSpec {
    name: "mod1_phase",
    display_name: "MOD1 位相",
    unit: None,
    range: ParamRange::Float {
        min: 0.0,
        max: 1.0,
        default: 0.0,
        skew: None,
    },
    description: "揺れの始まりの位置(0〜1。0.5 で半周期ずらす)。",
};

const TONE_MOD1_PITCH: ParamSpec = ParamSpec {
    name: "mod1_pitch",
    display_name: "MOD1 → pitch",
    unit: None,
    range: ParamRange::Float { min: -1.0, max: 1.0, default: 0.0, skew: None },
    description: "音程へ送る深さ(±1 で ±12 半音)。小さく(0.02〜0.05)でうなり、大きくでピッチが落ちる・跳ぶワブル。0 で送らない。1 本の揺れから複数の行き先へ送れる(変調行列)。",
};

const TONE_MOD1_CUTOFF: ParamSpec = ParamSpec {
    name: "mod1_cutoff",
    display_name: "MOD1 → cutoff",
    unit: None,
    range: ParamRange::Float { min: -1.0, max: 1.0, default: 0.0, skew: None },
    description: "カットオフへ送る深さ(±1 で ±4 オクターブ)。ワブルの「ワウ」の主役。カットオフを低めにして 0.4〜0.8。0 で送らない。1 本の揺れから複数の行き先へ送れる(変調行列)。",
};

const TONE_MOD1_RES: ParamSpec = ParamSpec {
    name: "mod1_res",
    display_name: "MOD1 → res",
    unit: None,
    range: ParamRange::Float { min: -1.0, max: 1.0, default: 0.0, skew: None },
    description: "レゾナンスへ送る深さ(±1 で ±0.9)。開くときに鳴きが強まる。0 で送らない。1 本の揺れから複数の行き先へ送れる(変調行列)。",
};

const TONE_MOD1_AMP: ParamSpec = ParamSpec {
    name: "mod1_amp",
    display_name: "MOD1 → amp",
    unit: None,
    range: ParamRange::Float { min: -1.0, max: 1.0, default: 0.0, skew: None },
    description: "音量へ送る深さ(1 で谷が無音。負で向きが逆)。刻み・ゲートのような動き。0 で送らない。1 本の揺れから複数の行き先へ送れる(変調行列)。",
};

const TONE_MOD1_PAN: ParamSpec = ParamSpec {
    name: "mod1_pan",
    display_name: "MOD1 → pan",
    unit: None,
    range: ParamRange::Float {
        min: -1.0,
        max: 1.0,
        default: 0.0,
        skew: None,
    },
    description:
        "左右へ送る深さ(±1 で端まで)。0 で送らない。1 本の揺れから複数の行き先へ送れる(変調行列)。",
};

const TONE_MOD1_POSITION: ParamSpec = ParamSpec {
    name: "mod1_position",
    display_name: "MOD1 → position",
    unit: None,
    range: ParamRange::Float { min: -1.0, max: 1.0, default: 0.0, skew: None },
    description: "ウェーブテーブルの position へ送る深さ(±1 でテーブルの端から端。wavetable だけ)。しゃべるワブル・グロウルの主役。0 で送らない。1 本の揺れから複数の行き先へ送れる(変調行列)。",
};

const TONE_MOD1_WARP: ParamSpec = ParamSpec {
    name: "mod1_warp",
    display_name: "MOD1 → warp",
    unit: None,
    range: ParamRange::Float { min: -1.0, max: 1.0, default: 0.0, skew: None },
    description: "ウェーブテーブルの変形の量へ送る深さ(±1。wavetable だけ。warp を none 以外にしておく)。0 で送らない。1 本の揺れから複数の行き先へ送れる(変調行列)。",
};

const TONE_MOD1_DRIVE: ParamSpec = ParamSpec {
    name: "mod1_drive",
    display_name: "MOD1 → drive",
    unit: None,
    range: ParamRange::Float { min: -1.0, max: 1.0, default: 0.0, skew: None },
    description: "フィルタの前の歪みへ送る深さ(±1)。開くときに荒れる。0 で送らない。1 本の揺れから複数の行き先へ送れる(変調行列)。",
};

const TONE_MOD2_RATE: ParamSpec = ParamSpec {
    name: "mod2_rate",
    display_name: "MOD2 速さ",
    unit: None,
    range: ParamRange::Float { min: 0.03125, max: 32.0, default: 2.0, skew: Some(0.4) },
    description: "声ごとのモジュレーター 2 の速さ。拍(4 分音符)あたりの回数でテンポに合う: 1/1 = 0.25、1/2 = 0.5、1/4 = 1、1/4d = 0.667、1/8 = 2、1/8d = 1.333、1/8t = 3、1/16 = 4、1/16t = 6、1/32 = 8。オートメーション(write_wobble)で拍ごとに切り替えると、ワブルがしゃべるように速さを変える。mod2_hz が 0 より大きいときはそちら。",
};

const TONE_MOD2_HZ: ParamSpec = ParamSpec {
    name: "mod2_hz",
    display_name: "MOD2 速さ(Hz)",
    unit: None,
    range: ParamRange::Float { min: 0.0, max: 40.0, default: 0.0, skew: Some(0.4) },
    description: "0 より大きくすると、テンポに合わせず Hz で揺らす(mod2_rate より優先)。0 でテンポに合わせる。",
};

const TONE_MOD2_SHAPE: ParamSpec = ParamSpec {
    name: "mod2_shape",
    display_name: "MOD2 形",
    unit: None,
    range: ParamRange::Enum { choices: &crate::tone::MOD_SHAPE_NAMES, default: "sine" },
    description: "揺れの形。sine・triangle はなめらか、square は 2 値の切り替え、saw_up / saw_down は鋸歯、random は周期ごとに値が飛ぶ。wub はすばやく開いてゆっくり閉じる(定番のワブル)、saw_down_curve は開いてから指数的に閉じる(ブォ)、yoi は 1 周期に 2 つの山(ヨイヨイ)、stairs は 4 段の階段。custom は mod2_points で自分で描く。",
};

const TONE_MOD2_POINTS: ParamSpec = ParamSpec {
    name: "mod2_points",
    display_name: "MOD2 カーブ",
    unit: None,
    range: ParamRange::Enum { choices: &[""], default: "" },
    description: "mod2_shape が custom のときの 1 周期の形。「x,y[,曲がり]; x,y; …」(x は 0〜1 の昇順、y は −1〜1、曲がりは −1〜1 で正なら始めゆっくり)。同じ x を続けると段差。最大 16 点。例:「0,-1; 0.1,1,-0.5; 1,-1,0.6」(すばやく開いてゆっくり閉じる)。",
};

const TONE_MOD2_RETRIG: ParamSpec = ParamSpec {
    name: "mod2_retrig",
    display_name: "MOD2 再トリガ",
    unit: None,
    range: ParamRange::Enum { choices: &["note", "song"], default: "note" },
    description: "note = 音の頭で揺れ直す(音ごとに同じ揺れ。短く刻むワブルの基本)、song = 曲の拍に固定(全部の音がそろい、長い音でも拍の頭で揺れがそろう。速さを拍ごとに替えるとき向き)。",
};

const TONE_MOD2_PHASE: ParamSpec = ParamSpec {
    name: "mod2_phase",
    display_name: "MOD2 位相",
    unit: None,
    range: ParamRange::Float {
        min: 0.0,
        max: 1.0,
        default: 0.0,
        skew: None,
    },
    description: "揺れの始まりの位置(0〜1。0.5 で半周期ずらす)。",
};

const TONE_MOD2_PITCH: ParamSpec = ParamSpec {
    name: "mod2_pitch",
    display_name: "MOD2 → pitch",
    unit: None,
    range: ParamRange::Float { min: -1.0, max: 1.0, default: 0.0, skew: None },
    description: "音程へ送る深さ(±1 で ±12 半音)。小さく(0.02〜0.05)でうなり、大きくでピッチが落ちる・跳ぶワブル。0 で送らない。1 本の揺れから複数の行き先へ送れる(変調行列)。",
};

const TONE_MOD2_CUTOFF: ParamSpec = ParamSpec {
    name: "mod2_cutoff",
    display_name: "MOD2 → cutoff",
    unit: None,
    range: ParamRange::Float { min: -1.0, max: 1.0, default: 0.0, skew: None },
    description: "カットオフへ送る深さ(±1 で ±4 オクターブ)。ワブルの「ワウ」の主役。カットオフを低めにして 0.4〜0.8。0 で送らない。1 本の揺れから複数の行き先へ送れる(変調行列)。",
};

const TONE_MOD2_RES: ParamSpec = ParamSpec {
    name: "mod2_res",
    display_name: "MOD2 → res",
    unit: None,
    range: ParamRange::Float { min: -1.0, max: 1.0, default: 0.0, skew: None },
    description: "レゾナンスへ送る深さ(±1 で ±0.9)。開くときに鳴きが強まる。0 で送らない。1 本の揺れから複数の行き先へ送れる(変調行列)。",
};

const TONE_MOD2_AMP: ParamSpec = ParamSpec {
    name: "mod2_amp",
    display_name: "MOD2 → amp",
    unit: None,
    range: ParamRange::Float { min: -1.0, max: 1.0, default: 0.0, skew: None },
    description: "音量へ送る深さ(1 で谷が無音。負で向きが逆)。刻み・ゲートのような動き。0 で送らない。1 本の揺れから複数の行き先へ送れる(変調行列)。",
};

const TONE_MOD2_PAN: ParamSpec = ParamSpec {
    name: "mod2_pan",
    display_name: "MOD2 → pan",
    unit: None,
    range: ParamRange::Float {
        min: -1.0,
        max: 1.0,
        default: 0.0,
        skew: None,
    },
    description:
        "左右へ送る深さ(±1 で端まで)。0 で送らない。1 本の揺れから複数の行き先へ送れる(変調行列)。",
};

const TONE_MOD2_POSITION: ParamSpec = ParamSpec {
    name: "mod2_position",
    display_name: "MOD2 → position",
    unit: None,
    range: ParamRange::Float { min: -1.0, max: 1.0, default: 0.0, skew: None },
    description: "ウェーブテーブルの position へ送る深さ(±1 でテーブルの端から端。wavetable だけ)。しゃべるワブル・グロウルの主役。0 で送らない。1 本の揺れから複数の行き先へ送れる(変調行列)。",
};

const TONE_MOD2_WARP: ParamSpec = ParamSpec {
    name: "mod2_warp",
    display_name: "MOD2 → warp",
    unit: None,
    range: ParamRange::Float { min: -1.0, max: 1.0, default: 0.0, skew: None },
    description: "ウェーブテーブルの変形の量へ送る深さ(±1。wavetable だけ。warp を none 以外にしておく)。0 で送らない。1 本の揺れから複数の行き先へ送れる(変調行列)。",
};

const TONE_MOD2_DRIVE: ParamSpec = ParamSpec {
    name: "mod2_drive",
    display_name: "MOD2 → drive",
    unit: None,
    range: ParamRange::Float { min: -1.0, max: 1.0, default: 0.0, skew: None },
    description: "フィルタの前の歪みへ送る深さ(±1)。開くときに荒れる。0 で送らない。1 本の揺れから複数の行き先へ送れる(変調行列)。",
};

/// 声ごとのモジュレーターの行き先のつまみ(−1〜1、0 で送らない)
macro_rules! mod_depth {
    ($name:literal, $display:literal, $what:literal) => {
        ParamSpec {
            name: $name,
            display_name: $display,
            unit: None,
            range: ParamRange::Float {
                min: -1.0,
                max: 1.0,
                default: 0.0,
                skew: None,
            },
            description: concat!(
                $what,
                "0 で送らない。1 本の揺れから複数の行き先へ送れる(変調行列)。"
            ),
        }
    };
}

pub static SUBTRACTIVE_SPECS: &[ParamSpec] = &[
    ParamSpec {
        name: "waveform",
        display_name: "波形",
        unit: None,
        range: ParamRange::Enum {
            choices: &["saw", "square", "triangle", "sine"],
            default: "saw",
        },
        description: "音の基本キャラクター。saw は明るく厚い、square は木管っぽく中空、\
            triangle は丸く柔らかい、sine は最も澄んだ純音。",
    },
    ParamSpec {
        name: "cutoff",
        display_name: "カットオフ",
        unit: Some("Hz"),
        range: ParamRange::Float {
            min: 40.0,
            max: 12000.0,
            default: 8000.0,
            skew: Some(0.3),
        },
        description: "下げると音がこもって暗くなり、上げると明るく開ける。\
            ベースは 200〜800、パッドは 1000〜3000、リードは 3000 以上が目安。",
    },
    ParamSpec {
        name: "resonance",
        display_name: "レゾナンス",
        unit: None,
        range: ParamRange::Float {
            min: 0.0,
            max: 0.95,
            default: 0.15,
            skew: None,
        },
        description: "カットオフ付近を強調する癖の強さ。上げるとミョンミョンした\
            シンセらしい鳴りになり、上げすぎるとピーキーで耳に刺さる。",
    },
    ParamSpec {
        name: "attack",
        display_name: "アタック",
        unit: Some("s"),
        range: ParamRange::Float {
            min: 0.001,
            max: 10.0,
            default: 0.005,
            skew: Some(0.3),
        },
        description: "音の立ち上がりの速さ。短いとパーカッシブ、長いとふわっと\
            立ち上がるパッド向きになる。",
    },
    ParamSpec {
        name: "decay",
        display_name: "ディケイ",
        unit: Some("s"),
        range: ParamRange::Float {
            min: 0.01,
            max: 3.0,
            default: 0.15,
            skew: Some(0.3),
        },
        description: "立ち上がり後にサスティンレベルへ向かう速さ(時定数。サスティン 0 なら、\
            この値の約 7 倍でほぼ消える)。短いとプラック(はじいた)感が出る。",
    },
    ParamSpec {
        name: "sustain",
        display_name: "サスティン",
        unit: None,
        range: ParamRange::Float {
            min: 0.0,
            max: 1.0,
            default: 0.7,
            skew: None,
        },
        description: "押している間の音量。0 に近いとプラック/スタッカート的、\
            1 に近いとオルガンのように持続する。",
    },
    ParamSpec {
        name: "release",
        display_name: "リリース",
        unit: Some("s"),
        range: ParamRange::Float {
            min: 0.01,
            max: 8.0,
            default: 0.2,
            skew: Some(0.3),
        },
        description: "ノートを離してから消えるまでの長さ(この時間で -60dB)。長いと残響感が出るが、\
            速いフレーズでは音が濁る。",
    },
    ParamSpec {
        name: "filter_env",
        display_name: "フィルターエンベロープ",
        unit: None,
        range: ParamRange::Float {
            min: 0.0,
            max: 1.0,
            default: 0.35,
            skew: None,
        },
        description: "音の出だしでカットオフが一時的に開く量。上げると\
            「ビャッ」というシンセらしいアタック感が付く。",
    },
    ParamSpec {
        name: "unison",
        display_name: "ユニゾン",
        unit: None,
        range: ParamRange::Int {
            min: 1,
            max: 7,
            default: 1,
        },
        description: "同じ音を微妙にピッチをずらして重ねる本数。3〜7 + detune で\
            EDM の分厚い supersaw になる。1 で従来どおり。",
    },
    ParamSpec {
        name: "detune",
        display_name: "デチューン",
        unit: Some("cents"),
        range: ParamRange::Float {
            min: 0.0,
            max: 60.0,
            default: 12.0,
            skew: None,
        },
        description: "ユニゾンの広がり(半音=100)。上げるほど太くうねるが、\
            上げすぎると音程感が薄れる。supersaw は 15〜30 が目安。",
    },
    ParamSpec {
        name: "sub",
        display_name: "サブオシレータ",
        unit: None,
        range: ParamRange::Float {
            min: 0.0,
            max: 1.0,
            default: 0.0,
            skew: None,
        },
        description: "1 オクターブ下のサイン波を混ぜる量。ベースの土台・胸に来る低域。\
            EDM ベースは 0.5〜1.0 が定番。",
    },
    ParamSpec {
        name: "noise",
        display_name: "ノイズ",
        unit: None,
        range: ParamRange::Float {
            min: 0.0,
            max: 1.0,
            default: 0.0,
            skew: None,
        },
        description: "ノイズを混ぜる量。息っぽさ・ざらつき・シュワッとした質感。osc_level 0 と組み合わせると\
            雑音だけの音源(レコードノイズ・風・波・ノイズのライザー)になる。",
    },
    ParamSpec {
        name: "noise_color",
        display_name: "ノイズの色",
        unit: None,
        range: ParamRange::Enum {
            choices: &["white", "pink", "brown", "lfsr"],
            default: "white",
        },
        description: "white は全帯域が同じ強さ(シャーッ、ライザー・ハイハット風)、pink は高い方ほど弱い\
            (雨・テープのヒス・レコードの地の音)、brown はさらに低い方に寄る(風・波・ゴーという響き)。\
            lfsr はゲーム機の短い周期の雑音(弾いた高さで鳴る金属的なビー・ジー。チップチューンのドラム・爆発・機械音)。",
    },
    ParamSpec {
        name: "osc_level",
        display_name: "波形の量",
        unit: None,
        range: ParamRange::Float {
            min: 0.0,
            max: 1.0,
            default: 1.0,
            skew: None,
        },
        description: "元の波形(saw など)の量。0 にすると雑音とサブだけが鳴る(音程の無い効果音・環境音)。",
    },
    ParamSpec {
        name: "crackle",
        display_name: "パチパチ",
        unit: None,
        range: ParamRange::Float {
            min: 0.0,
            max: 1.0,
            default: 0.0,
            skew: None,
        },
        description: "レコードのパチパチ(まれな短いクリック)の多さ。0.2〜0.4 で古いレコード、0.7 以上で焚き火のよう。\
            ローファイのレコードノイズは osc_level 0・noise 0.1・noise_color pink・crackle 0.3 が目安。",
    },
    ParamSpec {
        name: "pulse_width",
        display_name: "パルス幅",
        unit: None,
        range: ParamRange::Float {
            min: 0.05,
            max: 0.95,
            default: 0.5,
            skew: None,
        },
        description: "square の波の上がっている割合。0.5 は中空な矩形波、0.25 はファミコンのリード、0.125 は細く鼻にかかったゲーム機の音\
            (0.75 は 0.25 と同じ音色)。mod1_pw / mod2_pw で揺らすと PWM。",
    },
    ParamSpec {
        name: "osc2_level",
        display_name: "オシレータ 2 の量",
        unit: None,
        range: ParamRange::Float {
            min: 0.0,
            max: 1.0,
            default: 0.0,
            skew: None,
        },
        description: "2 本目の波形を重ねる量。0 で使わない。少しずらして 0.6〜1 で太いアナログ、osc2_semi 7・12 で 5 度・オクターブの重ね。",
    },
    ParamSpec {
        name: "osc2_waveform",
        display_name: "オシレータ 2 の波形",
        unit: None,
        range: ParamRange::Enum {
            choices: &["saw", "square", "triangle", "sine"],
            default: "saw",
        },
        description: "2 本目の波形。square には pulse_width が効く。",
    },
    ParamSpec {
        name: "osc2_semi",
        display_name: "オシレータ 2 の音程",
        unit: Some("semitones"),
        range: ParamRange::Float {
            min: -24.0,
            max: 24.0,
            default: 0.0,
            skew: None,
        },
        description: "2 本目の音程のずれ。-12 で 1 オクターブ下の土台、+7 で 5 度、+12 で輝き。osc2_sync を入れているときは音程でなく音色(ギラつき)が変わる。",
    },
    ParamSpec {
        name: "osc2_detune",
        display_name: "オシレータ 2 のずれ",
        unit: Some("cents"),
        range: ParamRange::Float {
            min: -50.0,
            max: 50.0,
            default: 7.0,
            skew: None,
        },
        description: "2 本目の細かい音程のずれ(半音=100)。5〜12 でゆっくりうねる太さ、0 で固くそろう。",
    },
    ParamSpec {
        name: "osc2_sync",
        display_name: "ハードシンク",
        unit: None,
        range: ParamRange::Bool { default: false },
        description: "元の波形の 1 周ごとに 2 本目を頭から鳴らし直す。音程は元のまま、osc2_semi を上げるほど倍音がギラつく\
            (osc2_semi をオートメーションで動かすと叫ぶようなシンクリード)。osc_level を下げると 2 本目だけが際立つ。",
    },
    ParamSpec {
        name: "gain_db",
        display_name: "ゲイン",
        unit: Some("dB"),
        range: ParamRange::Float {
            min: -24.0,
            max: 6.0,
            default: -9.0,
            skew: None,
        },
        description: "楽器自体の音量。トラック音量と別。和音を弾くと音が重なるので\
            クリップするなら下げる。",
    },
    TONE_SPREAD,
    TONE_ANALOG,
    TONE_FILTER_TYPE,
    TONE_DRIVE,
    TONE_VEL_CUTOFF,
    TONE_KEY_TRACK,
    TONE_FILTER_ATTACK,
    TONE_FILTER_DECAY,
    TONE_FILTER_SUSTAIN,
    TONE_PITCH_ENV_SEMI,
    TONE_PITCH_ENV_DECAY,
    TONE_LFO1_RATE,
    TONE_LFO1_DEPTH,
    TONE_LFO1_SHAPE,
    TONE_LFO1_TARGET,
    TONE_LFO2_RATE,
    TONE_LFO2_DEPTH,
    TONE_LFO2_SHAPE,
    TONE_LFO2_TARGET,
    TONE_MOD1_RATE,
    TONE_MOD1_HZ,
    TONE_MOD1_SHAPE,
    TONE_MOD1_POINTS,
    TONE_MOD1_RETRIG,
    TONE_MOD1_PHASE,
    TONE_MOD1_PITCH,
    TONE_MOD1_CUTOFF,
    TONE_MOD1_RES,
    TONE_MOD1_AMP,
    TONE_MOD1_PAN,
    TONE_MOD1_POSITION,
    TONE_MOD1_WARP,
    TONE_MOD1_DRIVE,
    mod_depth!(
        "mod1_pw",
        "MOD1 → pw",
        "矩形波のパルス幅へ送る深さ(±1 で細い端から太い端まで。waveform か osc2_waveform を square に)。0.2〜0.6 をゆっくりの揺れ(mod1_hz 0.3〜1)で送ると、コーラスのようにうねる PWM のパッドになる。"
    ),
    TONE_MOD2_RATE,
    TONE_MOD2_HZ,
    TONE_MOD2_SHAPE,
    TONE_MOD2_POINTS,
    TONE_MOD2_RETRIG,
    TONE_MOD2_PHASE,
    TONE_MOD2_PITCH,
    TONE_MOD2_CUTOFF,
    TONE_MOD2_RES,
    TONE_MOD2_AMP,
    TONE_MOD2_PAN,
    TONE_MOD2_POSITION,
    TONE_MOD2_WARP,
    TONE_MOD2_DRIVE,
    mod_depth!(
        "mod2_pw",
        "MOD2 → pw",
        "矩形波のパルス幅へ送る深さ(±1 で細い端から太い端まで。waveform か osc2_waveform を square に)。0.2〜0.6 をゆっくりの揺れ(mod2_hz 0.3〜1)で送ると、コーラスのようにうねる PWM のパッドになる。"
    ),
];

pub static DRUM_SPECS: &[ParamSpec] = &[
    ParamSpec {
        name: "gain_db",
        display_name: "ゲイン",
        unit: Some("dB"),
        range: ParamRange::Float {
            min: -24.0,
            max: 6.0,
            default: -6.0,
            skew: None,
        },
        description: "ドラムキット全体の音量。",
    },
    ParamSpec {
        name: "decay",
        display_name: "ディケイ",
        unit: None,
        range: ParamRange::Float {
            min: 0.25,
            max: 4.0,
            default: 1.0,
            skew: Some(0.5),
        },
        description: "全パーツの減衰時間の倍率。下げるとタイトで締まった音、\
            上げるとルーズで残響っぽくなる。",
    },
    ParamSpec {
        name: "tone",
        display_name: "トーン",
        unit: None,
        range: ParamRange::Float {
            min: 0.0,
            max: 1.0,
            default: 0.5,
            skew: None,
        },
        description: "明るさ。上げるとキックのクリックやスネア・ハットの\
            高域成分が増えて抜けが良くなり、下げると丸くローファイになる。",
    },
    ParamSpec {
        name: "tune",
        display_name: "チューニング",
        unit: Some("semitones"),
        range: ParamRange::Float {
            min: -12.0,
            max: 12.0,
            default: 0.0,
            skew: None,
        },
        description: "キット全体の音程(キック・スネア・タム・パーカッション)を半音単位でずらす。",
    },
    ParamSpec {
        name: "kit",
        display_name: "キット",
        unit: None,
        range: ParamRange::Enum {
            choices: &["modern", "808", "909", "industrial"],
            default: "modern",
        },
        description: "キットの種類。modern は今どきの打ち込み(太く歪んだキック・張ったスネア・明るいハット。\
            ポップス・EDM・ロックの打ち込み全般)、808 は TR-808 風(長く伸びる低いキック〈トラップ・ヒップホップの 808〉・\
            細いスネア・金属的なハットとカウベル)、909 は TR-909 風(アタックの強いキック・ノイズの多いスネア・\
            明るいハット。ハウス・テクノ)、industrial は歪みきった長いキック・鉄板を叩いたスネア・暗い金属のハット・\
            パイプの打楽器(インダストリアル・ハードテクノ・映画の打撃)。",
    },
    ParamSpec {
        name: "kick_tune",
        display_name: "キックの音程",
        unit: Some("semitones"),
        range: ParamRange::Float {
            min: -12.0,
            max: 12.0,
            default: 0.0,
            skew: None,
        },
        description: "キックの音程を半音単位で。上げると締まって軽く、下げると重く深い。曲のキーの主音に合わせるとベースとぶつからない(modern の 0 は約 52Hz ≒ G#1、808 は約 48Hz)。",
    },
    ParamSpec {
        name: "kick_decay",
        display_name: "キックの長さ",
        unit: None,
        range: ParamRange::Float {
            min: 0.25,
            max: 4.0,
            default: 1.0,
            skew: Some(0.5),
        },
        description: "キックの胴鳴りの長さの倍率。短くするとタイトで速い曲向き、長くすると 808 のように伸びてベースの役も担う。",
    },
    ParamSpec {
        name: "kick_punch",
        display_name: "キックのパンチ",
        unit: None,
        range: ParamRange::Float {
            min: 0.0,
            max: 1.0,
            default: 0.5,
            skew: None,
        },
        description: "アタックのクリックと歪みの量。上げると小さなスピーカーでも聞こえる硬い立ち上がり、下げると丸く柔らかい。",
    },
    ParamSpec {
        name: "snare_tune",
        display_name: "スネアの音程",
        unit: Some("semitones"),
        range: ParamRange::Float {
            min: -12.0,
            max: 12.0,
            default: 0.0,
            skew: None,
        },
        description: "スネアの胴の音程を半音単位で。上げると皮を張った締まった音(ファンク・ポップス)、下げると太く緩い音(ロックのバラード・ローファイ)。",
    },
    ParamSpec {
        name: "snare_snappy",
        display_name: "スネアの響き線",
        unit: None,
        range: ParamRange::Float {
            min: 0.0,
            max: 1.0,
            default: 0.6,
            skew: None,
        },
        description: "スネアの響き線(ザーッという成分)の量。上げると明るく派手、下げると胴の音が前に出てタムに近づく。",
    },
    ParamSpec {
        name: "hat_decay",
        display_name: "ハイハットの長さ",
        unit: None,
        range: ParamRange::Float {
            min: 0.25,
            max: 4.0,
            default: 1.0,
            skew: Some(0.5),
        },
        description: "ハイハットの減衰の倍率。短くするとチッという締まった刻み、長くするとシャーッと開いた音。",
    },
];

pub static PLUCK_SPECS: &[ParamSpec] = &[
    ParamSpec {
        name: "decay",
        display_name: "ディケイ",
        unit: Some("s"),
        range: ParamRange::Float {
            min: 0.05,
            max: 8.0,
            default: 2.5,
            skew: Some(0.4),
        },
        description: "弦の鳴りの長さ。短いとミュートっぽく歯切れよく、\
            長いとサスティンが伸びてアルペジオが響き合う。",
    },
    ParamSpec {
        name: "brightness",
        display_name: "明るさ",
        unit: None,
        range: ParamRange::Float {
            min: 0.0,
            max: 0.95,
            default: 0.5,
            skew: None,
        },
        description: "弦の明るさ(高域がどれだけ長く残るか)。上げるとスチール弦の\
            ジャキッとした鳴り、下げるとナイロン弦のような丸い音。",
    },
    ParamSpec {
        name: "pick",
        display_name: "ピック",
        unit: None,
        range: ParamRange::Float {
            min: 0.0,
            max: 1.0,
            default: 0.6,
            skew: None,
        },
        description: "ピッキングの硬さ。上げるとアタックが硬くアグレッシブに、\
            下げると指弾きのように柔らかくなる。",
    },
    ParamSpec {
        name: "gain_db",
        display_name: "ゲイン",
        unit: Some("dB"),
        range: ParamRange::Float {
            min: -24.0,
            max: 6.0,
            default: -6.0,
            skew: None,
        },
        description: "楽器自体の音量。トラック音量と別。",
    },
];

pub static FM_SPECS: &[ParamSpec] = &[
    ParamSpec {
        name: "ratio",
        display_name: "周波数比",
        unit: None,
        range: ParamRange::Float {
            min: 0.5,
            max: 16.0,
            default: 1.0,
            skew: Some(0.5),
        },
        description: "モジュレーターの周波数(キャリアの何倍か)。整数(1・2・3)は楽器らしい倍音、1 = ノコギリ寄り・2 = 矩形寄り。非整数(3.5・1.41 など)は金属的・鐘のような響き(ベル・ゴング)。",
    },
    ParamSpec {
        name: "index",
        display_name: "変調の深さ",
        unit: None,
        range: ParamRange::Float {
            min: 0.0,
            max: 12.0,
            default: 3.0,
            skew: Some(0.5),
        },
        description: "倍音の多さ(明るさ・硬さ)。0 で正弦波、2〜4 でエレピ・木琴、6 以上でブラス・ベルの鋭さ。強く弾くほど深くなる。",
    },
    ParamSpec {
        name: "index_decay",
        display_name: "深さの減衰",
        unit: Some("s"),
        range: ParamRange::Float {
            min: 0.005,
            max: 4.0,
            default: 0.4,
            skew: Some(0.3),
        },
        description: "変調の深さが落ち着くまでの時間。短いと鳴り始めだけキラッと硬く、すぐ丸くなる(エレピ・マレット)。長いと明るさが続く。",
    },
    ParamSpec {
        name: "index_sustain",
        display_name: "残る深さ",
        unit: None,
        range: ParamRange::Float {
            min: 0.0,
            max: 1.0,
            default: 0.25,
            skew: None,
        },
        description: "落ち着いた後に残る変調の深さ(割合)。0 で後半はほぼ正弦波(ベルの余韻)、1 で明るさが変わらない(オルガン・ブラス)。",
    },
    ParamSpec {
        name: "feedback",
        display_name: "フィードバック",
        unit: None,
        range: ParamRange::Float {
            min: 0.0,
            max: 1.0,
            default: 0.0,
            skew: None,
        },
        description: "モジュレーターの自己変調。上げるとざらついたノコギリ波寄りの音になる(FM ベース・リード)。",
    },
    ParamSpec {
        name: "attack",
        display_name: "アタック",
        unit: Some("s"),
        range: ParamRange::Float {
            min: 0.001,
            max: 2.0,
            default: 0.002,
            skew: Some(0.3),
        },
        description: "音の立ち上がりの速さ。",
    },
    ParamSpec {
        name: "decay",
        display_name: "ディケイ",
        unit: Some("s"),
        range: ParamRange::Float {
            min: 0.01,
            max: 6.0,
            default: 1.2,
            skew: Some(0.3),
        },
        description: "サスティンまで下がる時間。ベル・エレピは長め、マレットは短め。",
    },
    ParamSpec {
        name: "sustain",
        display_name: "サスティン",
        unit: None,
        range: ParamRange::Float {
            min: 0.0,
            max: 1.0,
            default: 0.3,
            skew: None,
        },
        description: "鍵盤を押している間の音量。0 で減衰し続ける打鍵楽器になる。",
    },
    ParamSpec {
        name: "release",
        display_name: "リリース",
        unit: Some("s"),
        range: ParamRange::Float {
            min: 0.01,
            max: 6.0,
            default: 0.4,
            skew: Some(0.3),
        },
        description: "鍵盤を離した後の余韻。ベルは長め。",
    },
    ParamSpec {
        name: "gain_db",
        display_name: "ゲイン",
        unit: Some("dB"),
        range: ParamRange::Float {
            min: -24.0,
            max: 6.0,
            default: -8.0,
            skew: None,
        },
        description: "楽器自体の音量。トラック音量と別。",
    },
    TONE_MOD1_RATE,
    TONE_MOD1_HZ,
    TONE_MOD1_SHAPE,
    TONE_MOD1_POINTS,
    TONE_MOD1_RETRIG,
    TONE_MOD1_PHASE,
    TONE_MOD1_PITCH,
    TONE_MOD1_AMP,
    mod_depth!(
        "mod1_index",
        "MOD1 → index",
        "変調の深さ(index)へ送る深さ(±1 で ±6。0〜12 に収める)。倍音が開いたり閉じたりする、FM のワブル・グロウルの主役。index_sustain で残る深さを中心に揺れるので、0.3〜0.7 で大きく動く。"
    ),
    TONE_MOD2_RATE,
    TONE_MOD2_HZ,
    TONE_MOD2_SHAPE,
    TONE_MOD2_POINTS,
    TONE_MOD2_RETRIG,
    TONE_MOD2_PHASE,
    TONE_MOD2_PITCH,
    TONE_MOD2_AMP,
    mod_depth!(
        "mod2_index",
        "MOD2 → index",
        "変調の深さ(index)へ送る深さ(±1 で ±6。0〜12 に収める)。倍音が開いたり閉じたりする、FM のワブル・グロウルの主役。index_sustain で残る深さを中心に揺れるので、0.3〜0.7 で大きく動く。"
    ),
];

pub static WAVETABLE_SPECS: &[ParamSpec] = &[
    ParamSpec {
        name: "table",
        display_name: "テーブル",
        unit: None,
        range: ParamRange::Enum {
            choices: crate::wavetable::TABLE_NAMES,
            default: "analog",
        },
        description: "波形の並び(position で行き来する)。analog = 正弦→三角→ノコギリ→矩形、\
            pulse = パルス幅 50%→5%(細く鼻にかかる)、vocal = 母音 あ→え→い→お→う(しゃべるような音)、\
            sync = ハードシンク(ギラついた金属的な変化。EDM のリード・ベース)、\
            organ = 倍音を 1 本ずつ足すドローバー(丸い→きらびやか)、fm = FM の深さ 0→8(ベル→濁ったうなり)、\
            growl = うなる母音 お→あ→え(ダブステップのグロウル)、fold = ウェーブフォールド(折り返すほど荒れる。ニューロ)、\
            harmonic = 明るい倍音の帯が下から上へ動く、digital = ノコギリを 64→2 段に量子化(粗いデジタルの音)。\
            make_wavetable で倍音の設計図・定番の変化・加工から作ったテーブルも素材の ID で入る。\
            import_wavetable で音声から作ったテーブルは素材の ID(sha256:…)が入る(声・楽器の 1 音の時間変化を\
            position で行き来する。頭が 0、終わりが 1)。",
    },
    ParamSpec {
        name: "position",
        display_name: "ポジション",
        unit: None,
        range: ParamRange::Float {
            min: 0.0,
            max: 1.0,
            default: 0.3,
            skew: None,
        },
        description: "テーブルのどの波形を鳴らすか(0〜1)。オートメーションで動かすと音色そのものがうねる\
            (ウォブルベース・変化するパッド)。",
    },
    ParamSpec {
        name: "pos_env",
        display_name: "ポジションのエンベロープ",
        unit: None,
        range: ParamRange::Float {
            min: -1.0,
            max: 1.0,
            default: 0.0,
            skew: None,
        },
        description: "鳴り始めに position をずらす量。減衰しながら position に戻る。\
            正でアタックだけ明るい・硬いプラック、負で後から開く音。",
    },
    ParamSpec {
        name: "pos_decay",
        display_name: "エンベロープの戻り",
        unit: Some("s"),
        range: ParamRange::Float {
            min: 0.005,
            max: 4.0,
            default: 0.3,
            skew: Some(0.3),
        },
        description: "pos_env のずれが戻る時間。短いとパチッとしたアタック、長いとゆっくり音色が変わる。",
    },
    ParamSpec {
        name: "lfo_rate",
        display_name: "LFO 速さ",
        unit: Some("Hz"),
        range: ParamRange::Float {
            min: 0.05,
            max: 16.0,
            default: 2.0,
            skew: Some(0.4),
        },
        description: "position を周期的に揺らす速さ。ウォブルはテンポに合わせる(8 分 = BPM/30 Hz、例 140BPM で 4.67)。",
    },
    ParamSpec {
        name: "lfo_depth",
        display_name: "LFO 深さ",
        unit: None,
        range: ParamRange::Float {
            min: 0.0,
            max: 1.0,
            default: 0.0,
            skew: None,
        },
        description: "position を揺らす幅。0 で揺らさない。0.3〜0.6 でウォブルベース・うねるパッド。",
    },
    ParamSpec {
        name: "unison",
        display_name: "ユニゾン",
        unit: None,
        range: ParamRange::Int {
            min: 1,
            max: 7,
            default: 1,
        },
        description: "同じ音をピッチを少しずらして重ねる本数。3〜7 + detune で分厚く広がる。",
    },
    ParamSpec {
        name: "detune",
        display_name: "デチューン",
        unit: Some("cents"),
        range: ParamRange::Float {
            min: 0.0,
            max: 60.0,
            default: 12.0,
            skew: None,
        },
        description: "ユニゾンの広がり(半音=100)。15〜30 が目安。",
    },
    ParamSpec {
        name: "cutoff",
        display_name: "カットオフ",
        unit: Some("Hz"),
        range: ParamRange::Float {
            min: 40.0,
            max: 20000.0,
            default: 16000.0,
            skew: Some(0.3),
        },
        description: "ローパスフィルタ。音色は主にテーブルと position で作るので普段は開けたまま、\
            こもらせたいときだけ下げる。",
    },
    ParamSpec {
        name: "resonance",
        display_name: "レゾナンス",
        unit: None,
        range: ParamRange::Float {
            min: 0.0,
            max: 0.95,
            default: 0.1,
            skew: None,
        },
        description: "カットオフ付近の強調。",
    },
    ParamSpec {
        name: "attack",
        display_name: "アタック",
        unit: Some("s"),
        range: ParamRange::Float {
            min: 0.001,
            max: 4.0,
            default: 0.005,
            skew: Some(0.3),
        },
        description: "音の立ち上がりの速さ。パッドは 0.3 以上でふわっと。",
    },
    ParamSpec {
        name: "decay",
        display_name: "ディケイ",
        unit: Some("s"),
        range: ParamRange::Float {
            min: 0.01,
            max: 6.0,
            default: 0.4,
            skew: Some(0.3),
        },
        description: "サスティンまで下がる時間。",
    },
    ParamSpec {
        name: "sustain",
        display_name: "サスティン",
        unit: None,
        range: ParamRange::Float {
            min: 0.0,
            max: 1.0,
            default: 0.8,
            skew: None,
        },
        description: "押している間の音量。0 でプラック。",
    },
    ParamSpec {
        name: "release",
        display_name: "リリース",
        unit: Some("s"),
        range: ParamRange::Float {
            min: 0.01,
            max: 8.0,
            default: 0.2,
            skew: Some(0.3),
        },
        description: "離してから消えるまで。パッドは 1 以上。",
    },
    ParamSpec {
        name: "gain_db",
        display_name: "ゲイン",
        unit: Some("dB"),
        range: ParamRange::Float {
            min: -24.0,
            max: 6.0,
            default: -8.0,
            skew: None,
        },
        description: "楽器自体の音量。トラック音量と別。",
    },
    ParamSpec {
        name: "filter_env",
        display_name: "フィルタのエンベロープ",
        unit: None,
        range: ParamRange::Float {
            min: 0.0,
            max: 1.0,
            default: 0.0,
            skew: None,
        },
        description: "鳴り始めにカットオフを開く量(1 で約 +3 オクターブ)。0 は開かない(従来)。filter_decay で開いてから閉じるまでの時間を決める(0 なら音量の ADSR に従う)。",
    },
    ParamSpec {
        name: "warp",
        display_name: "変形",
        unit: None,
        range: ParamRange::Enum {
            choices: crate::wavetable::WARP_NAMES,
            default: "none",
        },
        description: "鳴らすときに波形を変形する(テーブルはそのまま。量は warp_amount)。bend = 山を前に寄せる(明るく鋭く)、\
            squeeze = 前半を細く(パルス幅を変えるような鼻にかかった変化)、sync = 1 周期に何度も読む(ギラつくシンク)、\
            mirror = 左右対称に折り返す(中空の太い音)、quantize = 値を段に丸める(ビットを落とした粗さ)、\
            fm = 同じ高さの正弦で揺らす(ベル・金属的なうなり)。warp_amount をオートメーション・modulate で動かすとうねる。",
    },
    ParamSpec {
        name: "warp_amount",
        display_name: "変形の量",
        unit: None,
        range: ParamRange::Float {
            min: 0.0,
            max: 1.0,
            default: 0.0,
            skew: None,
        },
        description: "変形(warp)の量 0〜1。0 は変形しない。動かすとテーブルの position とは別の軸で音色が変わる\
            (ウォブル・グロウルに 2 つ目の動きを足す)。",
    },
    TONE_SPREAD,
    TONE_ANALOG,
    TONE_FILTER_TYPE,
    TONE_DRIVE,
    TONE_VEL_CUTOFF,
    TONE_KEY_TRACK,
    TONE_FILTER_ATTACK,
    TONE_FILTER_DECAY,
    TONE_FILTER_SUSTAIN,
    TONE_PITCH_ENV_SEMI,
    TONE_PITCH_ENV_DECAY,
    TONE_LFO1_RATE,
    TONE_LFO1_DEPTH,
    TONE_LFO1_SHAPE,
    TONE_LFO1_TARGET,
    TONE_LFO2_RATE,
    TONE_LFO2_DEPTH,
    TONE_LFO2_SHAPE,
    TONE_LFO2_TARGET,
    TONE_MOD1_RATE,
    TONE_MOD1_HZ,
    TONE_MOD1_SHAPE,
    TONE_MOD1_POINTS,
    TONE_MOD1_RETRIG,
    TONE_MOD1_PHASE,
    TONE_MOD1_PITCH,
    TONE_MOD1_CUTOFF,
    TONE_MOD1_RES,
    TONE_MOD1_AMP,
    TONE_MOD1_PAN,
    TONE_MOD1_POSITION,
    TONE_MOD1_WARP,
    TONE_MOD1_DRIVE,
    TONE_MOD2_RATE,
    TONE_MOD2_HZ,
    TONE_MOD2_SHAPE,
    TONE_MOD2_POINTS,
    TONE_MOD2_RETRIG,
    TONE_MOD2_PHASE,
    TONE_MOD2_PITCH,
    TONE_MOD2_CUTOFF,
    TONE_MOD2_RES,
    TONE_MOD2_AMP,
    TONE_MOD2_PAN,
    TONE_MOD2_POSITION,
    TONE_MOD2_WARP,
    TONE_MOD2_DRIVE,
];

pub static FM4_SPECS: &[ParamSpec] = &[
    ParamSpec {
        name: "algorithm",
        display_name: "アルゴリズム",
        unit: None,
        range: ParamRange::Int {
            min: 1,
            max: 8,
            default: 5,
        },
        description: "4 つのオペレーターのつなぎ方(→ は揺らす、[ ] は音として出る)。\
            1 = 4→3→2→[1](直列。ブラス・リード・歪んだベース、倍音がいちばん複雑)、\
            2 = (4+3)→2→[1](弦・ブラスの厚み)、3 = (3→2 + 4)→[1](エレピ・クラビ)、\
            4 = (4→3 + 2)→[1](ベース・木管)、5 = 2→[1] と 4→[3](DX のエレピ・ベル。既定)、\
            6 = 4→[1][2][3](オルガン・ブラス合奏)、7 = 4→[3] と [1][2](オルガン・マリンバ)、\
            8 = [1][2][3][4](正弦波 4 つの足し算。オルガン・笛)。",
    },
    ParamSpec {
        name: "op1_ratio",
        display_name: "OP1 周波数比",
        unit: None,
        range: ParamRange::Float {
            min: 0.5,
            max: 16.0,
            default: 1.0,
            skew: Some(0.5),
        },
        description: "オペレーター 1 の周波数(鳴らす音の高さに対する比)。アルゴリズム 1〜8 のどれでもキャリア(音として出る)。\
            モジュレーターの整数比(1・2・3)は楽器らしい倍音、大きい整数(14 など)は金属的なアタック(エレピの「チン」)、\
            非整数(1.41・3.5)は鐘のような非調和な響き。キャリアの比を変えると音の高さそのものが変わる。",
    },
    ParamSpec {
        name: "op1_level",
        display_name: "OP1 出力",
        unit: None,
        range: ParamRange::Float {
            min: 0.0,
            max: 1.0,
            default: 1.0,
            skew: None,
        },
        description: "オペレーター 1 の出力。キャリアなら音量、モジュレーターなら変調の深さ\
            (上げるほど倍音が増えて明るく・硬く、1 近くでざらついた金属的な音)。0 で使わない。",
    },
    ParamSpec {
        name: "op1_attack",
        display_name: "OP1 アタック",
        unit: Some("s"),
        range: ParamRange::Float {
            min: 0.001,
            max: 5.0,
            default: 0.002,
            skew: Some(0.3),
        },
        description: "オペレーター 1 の立ち上がり。キャリアは音量の立ち上がり、モジュレーターは明るさが\
            ゆっくり増える(ブラスの「ファー」と開く感じは 0.05〜0.2)。",
    },
    ParamSpec {
        name: "op1_decay",
        display_name: "OP1 ディケイ",
        unit: Some("s"),
        range: ParamRange::Float {
            min: 0.01,
            max: 10.0,
            default: 3.0,
            skew: Some(0.3),
        },
        description: "オペレーター 1 が sustain まで下がる時間。モジュレーターを短くすると頭だけ明るく\
            すぐ丸くなる(エレピ・ベル・マレット)。",
    },
    ParamSpec {
        name: "op1_sustain",
        display_name: "OP1 サステイン",
        unit: None,
        range: ParamRange::Float {
            min: 0.0,
            max: 1.0,
            default: 0.0,
            skew: None,
        },
        description: "オペレーター 1 の減衰後の高さ。キャリアが 0 だと押さえていても消える(ピアノ・ベル)、\
            1 近くだと伸びる(オルガン・ブラス・パッド)。",
    },
    ParamSpec {
        name: "op2_ratio",
        display_name: "OP2 周波数比",
        unit: None,
        range: ParamRange::Float {
            min: 0.5,
            max: 16.0,
            default: 1.0,
            skew: Some(0.5),
        },
        description: "オペレーター 2 の周波数(鳴らす音の高さに対する比)。アルゴリズム 5〜8 ではキャリア、1〜4 では 1 を揺らすモジュレーター。\
            モジュレーターの整数比(1・2・3)は楽器らしい倍音、大きい整数(14 など)は金属的なアタック(エレピの「チン」)、\
            非整数(1.41・3.5)は鐘のような非調和な響き。キャリアの比を変えると音の高さそのものが変わる。",
    },
    ParamSpec {
        name: "op2_level",
        display_name: "OP2 出力",
        unit: None,
        range: ParamRange::Float {
            min: 0.0,
            max: 1.0,
            default: 0.45,
            skew: None,
        },
        description: "オペレーター 2 の出力。キャリアなら音量、モジュレーターなら変調の深さ\
            (上げるほど倍音が増えて明るく・硬く、1 近くでざらついた金属的な音)。0 で使わない。",
    },
    ParamSpec {
        name: "op2_attack",
        display_name: "OP2 アタック",
        unit: Some("s"),
        range: ParamRange::Float {
            min: 0.001,
            max: 5.0,
            default: 0.002,
            skew: Some(0.3),
        },
        description: "オペレーター 2 の立ち上がり。キャリアは音量の立ち上がり、モジュレーターは明るさが\
            ゆっくり増える(ブラスの「ファー」と開く感じは 0.05〜0.2)。",
    },
    ParamSpec {
        name: "op2_decay",
        display_name: "OP2 ディケイ",
        unit: Some("s"),
        range: ParamRange::Float {
            min: 0.01,
            max: 10.0,
            default: 1.5,
            skew: Some(0.3),
        },
        description: "オペレーター 2 が sustain まで下がる時間。モジュレーターを短くすると頭だけ明るく\
            すぐ丸くなる(エレピ・ベル・マレット)。",
    },
    ParamSpec {
        name: "op2_sustain",
        display_name: "OP2 サステイン",
        unit: None,
        range: ParamRange::Float {
            min: 0.0,
            max: 1.0,
            default: 0.15,
            skew: None,
        },
        description: "オペレーター 2 の減衰後の高さ。キャリアが 0 だと押さえていても消える(ピアノ・ベル)、\
            1 近くだと伸びる(オルガン・ブラス・パッド)。",
    },
    ParamSpec {
        name: "op3_ratio",
        display_name: "OP3 周波数比",
        unit: None,
        range: ParamRange::Float {
            min: 0.5,
            max: 16.0,
            default: 1.0,
            skew: Some(0.5),
        },
        description: "オペレーター 3 の周波数(鳴らす音の高さに対する比)。アルゴリズム 5〜8 ではキャリア、1〜4 ではモジュレーター。\
            モジュレーターの整数比(1・2・3)は楽器らしい倍音、大きい整数(14 など)は金属的なアタック(エレピの「チン」)、\
            非整数(1.41・3.5)は鐘のような非調和な響き。キャリアの比を変えると音の高さそのものが変わる。",
    },
    ParamSpec {
        name: "op3_level",
        display_name: "OP3 出力",
        unit: None,
        range: ParamRange::Float {
            min: 0.0,
            max: 1.0,
            default: 0.35,
            skew: None,
        },
        description: "オペレーター 3 の出力。キャリアなら音量、モジュレーターなら変調の深さ\
            (上げるほど倍音が増えて明るく・硬く、1 近くでざらついた金属的な音)。0 で使わない。",
    },
    ParamSpec {
        name: "op3_attack",
        display_name: "OP3 アタック",
        unit: Some("s"),
        range: ParamRange::Float {
            min: 0.001,
            max: 5.0,
            default: 0.002,
            skew: Some(0.3),
        },
        description: "オペレーター 3 の立ち上がり。キャリアは音量の立ち上がり、モジュレーターは明るさが\
            ゆっくり増える(ブラスの「ファー」と開く感じは 0.05〜0.2)。",
    },
    ParamSpec {
        name: "op3_decay",
        display_name: "OP3 ディケイ",
        unit: Some("s"),
        range: ParamRange::Float {
            min: 0.01,
            max: 10.0,
            default: 1.2,
            skew: Some(0.3),
        },
        description: "オペレーター 3 が sustain まで下がる時間。モジュレーターを短くすると頭だけ明るく\
            すぐ丸くなる(エレピ・ベル・マレット)。",
    },
    ParamSpec {
        name: "op3_sustain",
        display_name: "OP3 サステイン",
        unit: None,
        range: ParamRange::Float {
            min: 0.0,
            max: 1.0,
            default: 0.0,
            skew: None,
        },
        description: "オペレーター 3 の減衰後の高さ。キャリアが 0 だと押さえていても消える(ピアノ・ベル)、\
            1 近くだと伸びる(オルガン・ブラス・パッド)。",
    },
    ParamSpec {
        name: "op4_ratio",
        display_name: "OP4 周波数比",
        unit: None,
        range: ParamRange::Float {
            min: 0.5,
            max: 16.0,
            default: 14.0,
            skew: Some(0.5),
        },
        description: "オペレーター 4 の周波数(鳴らす音の高さに対する比)。アルゴリズム 8 だけキャリア、ほかはモジュレーター(feedback で自分も揺らせる)。\
            モジュレーターの整数比(1・2・3)は楽器らしい倍音、大きい整数(14 など)は金属的なアタック(エレピの「チン」)、\
            非整数(1.41・3.5)は鐘のような非調和な響き。キャリアの比を変えると音の高さそのものが変わる。",
    },
    ParamSpec {
        name: "op4_level",
        display_name: "OP4 出力",
        unit: None,
        range: ParamRange::Float {
            min: 0.0,
            max: 1.0,
            default: 0.2,
            skew: None,
        },
        description: "オペレーター 4 の出力。キャリアなら音量、モジュレーターなら変調の深さ\
            (上げるほど倍音が増えて明るく・硬く、1 近くでざらついた金属的な音)。0 で使わない。",
    },
    ParamSpec {
        name: "op4_attack",
        display_name: "OP4 アタック",
        unit: Some("s"),
        range: ParamRange::Float {
            min: 0.001,
            max: 5.0,
            default: 0.002,
            skew: Some(0.3),
        },
        description: "オペレーター 4 の立ち上がり。キャリアは音量の立ち上がり、モジュレーターは明るさが\
            ゆっくり増える(ブラスの「ファー」と開く感じは 0.05〜0.2)。",
    },
    ParamSpec {
        name: "op4_decay",
        display_name: "OP4 ディケイ",
        unit: Some("s"),
        range: ParamRange::Float {
            min: 0.01,
            max: 10.0,
            default: 0.15,
            skew: Some(0.3),
        },
        description: "オペレーター 4 が sustain まで下がる時間。モジュレーターを短くすると頭だけ明るく\
            すぐ丸くなる(エレピ・ベル・マレット)。",
    },
    ParamSpec {
        name: "op4_sustain",
        display_name: "OP4 サステイン",
        unit: None,
        range: ParamRange::Float {
            min: 0.0,
            max: 1.0,
            default: 0.0,
            skew: None,
        },
        description: "オペレーター 4 の減衰後の高さ。キャリアが 0 だと押さえていても消える(ピアノ・ベル)、\
            1 近くだと伸びる(オルガン・ブラス・パッド)。",
    },
    ParamSpec {
        name: "feedback",
        display_name: "フィードバック",
        unit: None,
        range: ParamRange::Float {
            min: 0.0,
            max: 1.0,
            default: 0.0,
            skew: None,
        },
        description: "オペレーター 4 が自分自身を揺らす量。上げるとノコギリ波寄りのざらつき(ブラス・ベース)、\
            1 近くでノイズっぽくなる。",
    },
    ParamSpec {
        name: "release",
        display_name: "リリース",
        unit: Some("s"),
        range: ParamRange::Float {
            min: 0.01,
            max: 8.0,
            default: 0.4,
            skew: Some(0.3),
        },
        description: "鍵盤を離してから消えるまでの時間(全オペレーター共通)。ベル・パッドは長く。",
    },
    ParamSpec {
        name: "vel_bright",
        display_name: "強さで明るさ",
        unit: None,
        range: ParamRange::Float {
            min: 0.0,
            max: 1.0,
            default: 0.6,
            skew: None,
        },
        description: "弱く弾いた音ほど変調を浅くする量(弱いと丸く、強いと硬く明るい。エレピ・ピアノらしい強弱)。\
            0 だと強さは音量だけ。",
    },
    ParamSpec {
        name: "gain_db",
        display_name: "ゲイン",
        unit: Some("dB"),
        range: ParamRange::Float {
            min: -24.0,
            max: 6.0,
            default: -8.0,
            skew: None,
        },
        description: "楽器自体の音量。トラック音量と別。",
    },
    TONE_MOD1_RATE,
    TONE_MOD1_HZ,
    TONE_MOD1_SHAPE,
    TONE_MOD1_POINTS,
    TONE_MOD1_RETRIG,
    TONE_MOD1_PHASE,
    TONE_MOD1_PITCH,
    TONE_MOD1_AMP,
    mod_depth!(
        "mod1_index",
        "MOD1 → index",
        "変調の深さ(揺らす側のオペレーターの出力)へ送る深さ(±1 で 0〜2 倍)。倍音が開いたり閉じたりする、FM のワブル・グロウルの主役。揺らす側の level と sustain が高いほどよく効く。0.5〜0.9。アルゴリズム 8 には揺らす側が無いので効かない。"
    ),
    mod_depth!(
        "mod1_feedback",
        "MOD1 → feedback",
        "オペレーター 4 のフィードバックへ送る深さ(±1。0〜1 に収める)。開くときにざらつき・うなりが増える。"
    ),
    TONE_MOD2_RATE,
    TONE_MOD2_HZ,
    TONE_MOD2_SHAPE,
    TONE_MOD2_POINTS,
    TONE_MOD2_RETRIG,
    TONE_MOD2_PHASE,
    TONE_MOD2_PITCH,
    TONE_MOD2_AMP,
    mod_depth!(
        "mod2_index",
        "MOD2 → index",
        "変調の深さ(揺らす側のオペレーターの出力)へ送る深さ(±1 で 0〜2 倍)。倍音が開いたり閉じたりする、FM のワブル・グロウルの主役。揺らす側の level と sustain が高いほどよく効く。0.5〜0.9。アルゴリズム 8 には揺らす側が無いので効かない。"
    ),
    mod_depth!(
        "mod2_feedback",
        "MOD2 → feedback",
        "オペレーター 4 のフィードバックへ送る深さ(±1。0〜1 に収める)。開くときにざらつき・うなりが増える。"
    ),
];

pub static GRANULAR_SPECS: &[ParamSpec] = &[
    ParamSpec {
        name: "sample",
        display_name: "素材",
        unit: None,
        range: ParamRange::Enum {
            choices: &[],
            default: "",
        },
        description: "粒を切り出す音声素材の ID(sha256:…)。import_sample の instrument: \"granular\" で取り込むと入る\
            (プロジェクトにある素材の ID を直接入れてもよい)。声・楽器・環境音・ドラムループなど何でも。空なら無音。",
    },
    ParamSpec {
        name: "root",
        display_name: "ルート音程",
        unit: None,
        range: ParamRange::Int {
            min: 0,
            max: 127,
            default: 60,
        },
        description: "この鍵盤で素材の元の高さ。離れるほど粒の音程が上下する(長さ・密度は変わらない)。",
    },
    ParamSpec {
        name: "position",
        display_name: "位置",
        unit: None,
        range: ParamRange::Float {
            min: 0.0,
            max: 1.0,
            default: 0.3,
            skew: None,
        },
        description: "粒を切り出す場所(素材の頭 0 〜 終わり 1)。声なら母音の所、楽器なら持続している所に置くと\
            その瞬間の音色が伸び続ける(時間を止めた音)。オートメーションで動かすと音色が移り変わる。",
    },
    ParamSpec {
        name: "spray_ms",
        display_name: "位置のばらつき",
        unit: Some("ms"),
        range: ParamRange::Float {
            min: 0.0,
            max: 2000.0,
            default: 40.0,
            skew: Some(0.4),
        },
        description: "粒ごとに切り出す場所を前後にずらす幅。0 だと同じ所の繰り返しで機械的(ブザー・ロボット声)、\
            数十 ms で自然なざわめき、数百 ms 以上で素材のあちこちが混ざった雲になる。",
    },
    ParamSpec {
        name: "grain_ms",
        display_name: "粒の長さ",
        unit: Some("ms"),
        range: ParamRange::Float {
            min: 5.0,
            max: 500.0,
            default: 90.0,
            skew: Some(0.4),
        },
        description: "粒 1 つの長さ。短い(5〜30ms)とザラザラ・ブツブツした質感(音程も曖昧)、\
            50〜150ms で素材の音色が分かるなめらかなパッド、長い(200ms〜)と素材の断片がそのまま聞こえる。",
    },
    ParamSpec {
        name: "density",
        display_name: "密度",
        unit: Some("/s"),
        range: ParamRange::Float {
            min: 1.0,
            max: 200.0,
            default: 30.0,
            skew: Some(0.4),
        },
        description: "1 秒あたりの粒の数。少ない(〜10)と粒が 1 つずつ聞こえるパラパラした音、\
            粒の長さ × 密度が 2 を超えると粒が重なってなめらかな持続音になる。",
    },
    ParamSpec {
        name: "pitch_rand",
        display_name: "音程のばらつき",
        unit: Some("semitones"),
        range: ParamRange::Float {
            min: 0.0,
            max: 12.0,
            default: 0.1,
            skew: Some(0.4),
        },
        description: "粒ごとの音程のずれ(±半音)。0.1〜0.3 でコーラスのような厚み、1〜2 で揺らいだ不安定な響き、\
            12 近くで音程の無いきらめきの雲。",
    },
    ParamSpec {
        name: "spread",
        display_name: "広がり",
        unit: None,
        range: ParamRange::Float {
            min: 0.0,
            max: 1.0,
            default: 0.5,
            skew: None,
        },
        description: "粒を左右に散らばらせる量。0 は中央(モノ)、上げるほど左右いっぱいに広がる。\
            モノに畳んでも音量は変わらない。",
    },
    ParamSpec {
        name: "window",
        display_name: "粒の形",
        unit: None,
        range: ParamRange::Enum {
            choices: &["hann", "triangle", "trapezoid", "perc"],
            default: "hann",
        },
        description: "粒 1 つの音量の形。hann = なめらかな山(柔らかい雲。既定)、triangle = 少しはっきり、\
            trapezoid = 頭と終わりだけ短くフェード(粒の中身がそのまま聞こえる)、perc = 鋭い立ち上がりで減衰\
            (パラパラ・チリチリした打楽器的な粒)。",
    },
    ParamSpec {
        name: "scan",
        display_name: "スキャン",
        unit: None,
        range: ParamRange::Float {
            min: -2.0,
            max: 2.0,
            default: 0.0,
            skew: None,
        },
        description: "押さえている間に切り出す場所を進める速さ(1 = 素材の元の速さ、0.1 なら 10 倍に引き伸ばし、\
            負なら逆向き)。0(既定)は止まった時間。素材の端を越えたら反対の端へ回る。",
    },
    ParamSpec {
        name: "attack",
        display_name: "アタック",
        unit: Some("s"),
        range: ParamRange::Float {
            min: 0.001,
            max: 10.0,
            default: 0.2,
            skew: Some(0.3),
        },
        description: "立ち上がりの時間。パッドは 0.2〜2 秒でふわっと、短くすると粒の雲がいきなり始まる。",
    },
    ParamSpec {
        name: "decay",
        display_name: "ディケイ",
        unit: Some("s"),
        range: ParamRange::Float {
            min: 0.01,
            max: 10.0,
            default: 1.0,
            skew: Some(0.3),
        },
        description: "立ち上がりの後、sustain まで下がる時間。",
    },
    ParamSpec {
        name: "sustain",
        display_name: "サステイン",
        unit: None,
        range: ParamRange::Float {
            min: 0.0,
            max: 1.0,
            default: 1.0,
            skew: None,
        },
        description: "押さえている間の音量。0 にすると decay の後に消える(粒の雲を短い音として使う)。",
    },
    ParamSpec {
        name: "release",
        display_name: "リリース",
        unit: Some("s"),
        range: ParamRange::Float {
            min: 0.01,
            max: 10.0,
            default: 1.0,
            skew: Some(0.3),
        },
        description: "鍵盤を離してから消えるまでの時間。長いと粒の雲が余韻として残る。",
    },
    ParamSpec {
        name: "gain_db",
        display_name: "ゲイン",
        unit: Some("dB"),
        range: ParamRange::Float {
            min: -24.0,
            max: 12.0,
            default: 0.0,
            skew: None,
        },
        description: "楽器自体の音量。トラック音量と別。",
    },
];

pub static ADDITIVE_SPECS: &[ParamSpec] = &[
    ParamSpec {
        name: "partials",
        display_name: "部分音の数",
        unit: None,
        range: ParamRange::Int {
            min: 8,
            max: 64,
            default: 32,
        },
        description: "足す正弦波の数。多いほど高い倍音まで出せて明るく細かい音になるが、処理が重い\
            (64 で減算シンセの数倍)。低い音・明るい音は 48〜64、高い音・丸い音は 16 でも足りる。",
    },
    ParamSpec {
        name: "tilt",
        display_name: "明るさの傾き",
        unit: Some("dB/oct"),
        range: ParamRange::Float {
            min: -24.0,
            max: 3.0,
            default: -6.0,
            skew: None,
        },
        description: "高い部分音ほど弱める量(1 オクターブごと)。-6 でノコギリ波の並び(明るい・弦)、\
            -12 で丸い(フルート・柔らかいパッド)、-18 以下でほぼ正弦波、0 以上はギラギラした硬い音。",
    },
    ParamSpec {
        name: "odd_even",
        display_name: "奇数・偶数",
        unit: None,
        range: ParamRange::Float {
            min: -1.0,
            max: 1.0,
            default: 0.0,
            skew: None,
        },
        description: "部分音の奇数・偶数の釣り合い。-1 で偶数を消す(奇数だけ = 矩形波・クラリネットの空洞な音)、\
            +1 で奇数を消す(基音と偶数 = オクターブが重なった明るく開いた音、オルガンの 8'+4' 風)。0 は全部。",
    },
    ParamSpec {
        name: "formant_hz",
        display_name: "フォルマントの位置",
        unit: Some("Hz"),
        range: ParamRange::Float {
            min: 200.0,
            max: 5000.0,
            default: 1000.0,
            skew: Some(0.4),
        },
        description: "鳴らす高さに関係なく、決まった周波数のあたりを持ち上げる山の位置(formant_db が 0 より大きいとき)。\
            300〜800Hz で「お・あ」、1500〜2500Hz で「え・い」のような声・管楽器らしさ。オートメーションでしゃべる。",
    },
    ParamSpec {
        name: "formant_db",
        display_name: "フォルマントの強さ",
        unit: Some("dB"),
        range: ParamRange::Float {
            min: 0.0,
            max: 24.0,
            default: 0.0,
            skew: None,
        },
        description: "フォルマントの山の高さ。0 で無し。6〜12dB で楽器らしいクセ、18dB 以上で声・トーキングのような強い母音。",
    },
    ParamSpec {
        name: "formant_width",
        display_name: "フォルマントの幅",
        unit: Some("oct"),
        range: ParamRange::Float {
            min: 0.1,
            max: 2.0,
            default: 0.5,
            skew: Some(0.5),
        },
        description: "山の幅(オクターブ)。狭いと鼻にかかった鋭い母音、広いとなだらかな色付け。",
    },
    ParamSpec {
        name: "damping",
        display_name: "高域の減衰",
        unit: None,
        range: ParamRange::Float {
            min: 0.0,
            max: 1.0,
            default: 0.0,
            skew: None,
        },
        description: "高い部分音ほど速く消える量。0 は消えない(オルガン・パッド)、0.3〜0.6 でピアノ・エレピ、\
            1 で撥弦・マレット(明るい頭からすぐ丸い尾へ。k 番目の部分音は 2 番目の k/2 倍の速さで消える)。",
    },
    ParamSpec {
        name: "inharmonic",
        display_name: "非調和",
        unit: None,
        range: ParamRange::Float {
            min: 0.0,
            max: 1.0,
            default: 0.0,
            skew: None,
        },
        description: "上の部分音ほど少しずつ高くずらす量(ピアノの弦の伸び)。0.2〜0.4 でピアノらしい張り、\
            1 近くでベル・金属の響き。",
    },
    ParamSpec {
        name: "wobble",
        display_name: "揺らぎ",
        unit: None,
        range: ParamRange::Float {
            min: 0.0,
            max: 1.0,
            default: 0.0,
            skew: None,
        },
        description: "部分音ごとのゆっくりした音程(±8 セント)・音量(±20%)の漂い。0 は電子的に澄んだ静止した音、\
            0.1〜0.3 でアナログの生きた感じ・合唱のような厚み、1 近くで揺れの大きいテープのような音。\
            音ごとに揺れ方が変わる(同じ曲は何度描き出しても同じ)。新しく作るトラックは 0.15 で始まる。",
    },
    ParamSpec {
        name: "attack",
        display_name: "アタック",
        unit: Some("s"),
        range: ParamRange::Float {
            min: 0.001,
            max: 10.0,
            default: 0.01,
            skew: Some(0.3),
        },
        description: "立ち上がりの時間。パッドは 0.3〜2 秒。",
    },
    ParamSpec {
        name: "decay",
        display_name: "ディケイ",
        unit: Some("s"),
        range: ParamRange::Float {
            min: 0.01,
            max: 10.0,
            default: 1.0,
            skew: Some(0.3),
        },
        description: "立ち上がりの後、sustain まで下がる時間。",
    },
    ParamSpec {
        name: "sustain",
        display_name: "サステイン",
        unit: None,
        range: ParamRange::Float {
            min: 0.0,
            max: 1.0,
            default: 0.8,
            skew: None,
        },
        description: "押さえている間の音量。0 にすると decay の後に消える(打鍵・撥弦)。",
    },
    ParamSpec {
        name: "release",
        display_name: "リリース",
        unit: Some("s"),
        range: ParamRange::Float {
            min: 0.01,
            max: 10.0,
            default: 0.4,
            skew: Some(0.3),
        },
        description: "鍵盤を離してから消えるまでの時間。",
    },
    ParamSpec {
        name: "gain_db",
        display_name: "ゲイン",
        unit: Some("dB"),
        range: ParamRange::Float {
            min: -24.0,
            max: 6.0,
            default: -6.0,
            skew: None,
        },
        description: "楽器自体の音量。トラック音量と別。",
    },
    ParamSpec {
        name: "partial_edits",
        display_name: "手で描いた山",
        unit: None,
        range: ParamRange::Enum { choices: &[""], default: "" },
        description: "部分音の強さへの上乗せ(dB)を手で描いた山。先頭が山の種類(hz = 周波数に付ける山。\
            どの高さで弾いても同じ周波数が強い〈声の母音・胴の響き〉/ idx = 何番目に付ける山。どの高さでも同じ番目が強い)、\
            「|」で山を区切り、山の中は「位置:dB」を「,」で並べる(hz の位置は Hz、idx の位置は 0 からの番目)。\
            例「hz|1800:6,2000:9,2200:6」は 2 kHz あたりを最大 9 dB 持ち上げる山、「idx|6:-12」は 7 番目を 12 dB 下げる。\
            周波数の山は山の中を周波数(対数)でつなぎ、外側は 2 半音かけて 0 に戻る。傾き・フォルマントなどで作った形に掛ける。空なら無し。",
    },
    TONE_MOD1_RATE,
    TONE_MOD1_HZ,
    TONE_MOD1_SHAPE,
    TONE_MOD1_POINTS,
    TONE_MOD1_RETRIG,
    TONE_MOD1_PHASE,
    TONE_MOD1_PITCH,
    TONE_MOD1_AMP,
    mod_depth!(
        "mod1_tilt",
        "MOD1 → tilt",
        "明るさの傾き(tilt)へ送る深さ(±1 で ±12dB/oct)。正で山が明るい。フィルタのように開いて閉じるワブル。0.3〜0.7。"
    ),
    mod_depth!(
        "mod1_formant",
        "MOD1 → formant",
        "フォルマントの位置(formant_hz)へ送る深さ(±1 で ±2 オクターブ。200〜5000Hz に収める)。母音がしゃべるように動く(ワウワウ・ヨイヨイ)。formant_db を 12 以上にしておく(0 だと効かない)。0.3〜0.6。"
    ),
    TONE_MOD2_RATE,
    TONE_MOD2_HZ,
    TONE_MOD2_SHAPE,
    TONE_MOD2_POINTS,
    TONE_MOD2_RETRIG,
    TONE_MOD2_PHASE,
    TONE_MOD2_PITCH,
    TONE_MOD2_AMP,
    mod_depth!(
        "mod2_tilt",
        "MOD2 → tilt",
        "明るさの傾き(tilt)へ送る深さ(±1 で ±12dB/oct)。正で山が明るい。フィルタのように開いて閉じるワブル。0.3〜0.7。"
    ),
    mod_depth!(
        "mod2_formant",
        "MOD2 → formant",
        "フォルマントの位置(formant_hz)へ送る深さ(±1 で ±2 オクターブ。200〜5000Hz に収める)。母音がしゃべるように動く(ワウワウ・ヨイヨイ)。formant_db を 12 以上にしておく(0 だと効かない)。0.3〜0.6。"
    ),
];

pub static SAMPLER_SPECS: &[ParamSpec] = &[
    ParamSpec {
        name: "root",
        display_name: "ルート音程",
        unit: None,
        range: ParamRange::Int {
            min: 0,
            max: 127,
            default: 60,
        },
        description: "サンプル自身の音程(MIDI ノート番号。60 = C4)。この音で等速再生になり、\
            離れるほどピッチ変換で速く/遅く再生される。サンプルの実音に合わせること。",
    },
    ParamSpec {
        name: "release_ms",
        display_name: "リリース",
        unit: Some("ms"),
        range: ParamRange::Float {
            min: 5.0,
            max: 2000.0,
            default: 80.0,
            skew: Some(0.4),
        },
        description: "ノート終了後のフェード時間。短いとブツッと切れず自然に止まり、\
            長いと余韻が重なる。",
    },
    ParamSpec {
        name: "gain_db",
        display_name: "ゲイン",
        unit: Some("dB"),
        range: ParamRange::Float {
            min: -24.0,
            max: 12.0,
            default: 0.0,
            skew: None,
        },
        description: "楽器自体の音量。トラック音量と別。",
    },
    ParamSpec {
        name: "attack_ms",
        display_name: "アタック",
        unit: Some("ms"),
        range: ParamRange::Float {
            min: 0.5,
            max: 5000.0,
            default: 2.0,
            skew: Some(0.3),
        },
        description: "音の立ち上がりの時間。2ms(既定)はサンプルの頭そのままの鋭さ。\
            数十 ms で頭の当たりが丸くなり、数百 ms 以上でふわっと湧き出す(弦・パッド風、逆再生のような膨らみ)。",
    },
    ParamSpec {
        name: "decay_ms",
        display_name: "ディケイ",
        unit: Some("ms"),
        range: ParamRange::Float {
            min: 5.0,
            max: 10000.0,
            default: 1000.0,
            skew: Some(0.3),
        },
        description: "立ち上がりの後、sustain の高さまで下がる時間。sustain が 1 なら効かない。\
            短くして sustain を下げると、長いサンプルも歯切れのよい短い音になる。",
    },
    ParamSpec {
        name: "sustain",
        display_name: "サステイン",
        unit: None,
        range: ParamRange::Float {
            min: 0.0,
            max: 1.0,
            default: 1.0,
            skew: None,
        },
        description: "押さえている間に保つ音量(1 = サンプルのまま)。0 にすると decay_ms の後に消える(ワンショットを短く切る)。",
    },
    ParamSpec {
        name: "loop",
        display_name: "ループ",
        unit: None,
        range: ParamRange::Bool { default: false },
        description: "オンにすると、鍵盤を押さえている間 loop_start〜loop_end を繰り返して音を伸ばす\
            (短いサンプルで長いパッド・持続音。離すとリリースで消える)。オフ(既定)は最後まで 1 回だけ鳴らす。",
    },
    ParamSpec {
        name: "loop_start",
        display_name: "ループ開始",
        unit: None,
        range: ParamRange::Float {
            min: 0.0,
            max: 1.0,
            default: 0.0,
            skew: None,
        },
        description: "ループの開始位置(サンプルの長さに対する割合)。頭のアタックを避けて 0.2〜0.5 あたりの\
            安定した所に置くと自然に伸びる。0 だとつなぎ目のクロスフェードが効かない(頭の手前に素材が無いため)。",
    },
    ParamSpec {
        name: "loop_end",
        display_name: "ループ終わり",
        unit: None,
        range: ParamRange::Float {
            min: 0.0,
            max: 1.0,
            default: 1.0,
            skew: None,
        },
        description: "ループの終わり(割合)。開始との間が短いほど機械的に繰り返す音(短すぎるとブザーのような音程が付く)。\
            減衰しきる前の所にすると、音量が一定に伸びる。",
    },
    ParamSpec {
        name: "loop_xfade_ms",
        display_name: "ループのクロスフェード",
        unit: Some("ms"),
        range: ParamRange::Float {
            min: 0.0,
            max: 1000.0,
            default: 10.0,
            skew: Some(0.4),
        },
        description: "ループのつなぎ目をなめらかにする時間。0 だとつなぎ目でプツッと鳴ることがある。\
            雑音・パッドのような素材は 100ms 以上にすると継ぎ目が聞こえなくなる(音程のはっきりした素材は短めに)。",
    },
    ParamSpec {
        name: "filter_type",
        display_name: "フィルタの種類",
        unit: None,
        range: ParamRange::Enum {
            choices: &["off", "lp12", "lp24", "hp", "bp", "notch"],
            default: "off",
        },
        description: "サンプルに掛けるフィルタ。off(既定)は素通し。lp12 / lp24 は高域を削ってこもらせる\
            (24 はより急)、hp は低域を削って細く軽く、bp は中域だけ(電話・ラジオ)、notch はカットオフ付近だけ抜く。",
    },
    ParamSpec {
        name: "cutoff",
        display_name: "カットオフ",
        unit: Some("Hz"),
        range: ParamRange::Float {
            min: 20.0,
            max: 20000.0,
            default: 20000.0,
            skew: Some(0.25),
        },
        description: "フィルタの効く周波数(filter_type が off 以外のとき)。ローパスなら下げるほど暗く遠く、\
            ハイパスなら上げるほど細く軽くなる。",
    },
    ParamSpec {
        name: "resonance",
        display_name: "レゾナンス",
        unit: None,
        range: ParamRange::Float {
            min: 0.0,
            max: 0.95,
            default: 0.0,
            skew: None,
        },
        description: "カットオフ付近の強調。上げるとクセのある鼻にかかった音、0.8 以上でピーッと鳴きはじめる。",
    },
    ParamSpec {
        name: "vel_cutoff",
        display_name: "ベロシティでカットオフ",
        unit: None,
        range: ParamRange::Float {
            min: 0.0,
            max: 1.0,
            default: 0.0,
            skew: None,
        },
        description: "弱く弾いた音ほどカットオフを下げる量(1 で最弱の音が 3 オクターブ暗い)。\
            強く弾くと明るく、弱く弾くと丸い、生楽器らしい強弱になる。",
    },
    ParamSpec {
        name: "filter_env",
        display_name: "フィルタの包絡",
        unit: None,
        range: ParamRange::Float {
            min: 0.0,
            max: 1.0,
            default: 0.0,
            skew: None,
        },
        description: "音量の包絡(アタック・ディケイ)に合わせてカットオフを開く量(1 で約 +3 オクターブ)。\
            カットオフを低めにしてこれを上げると、頭だけ明るく後がこもる(プラック風)。",
    },
    ParamSpec {
        name: "stereo",
        display_name: "ステレオ",
        unit: None,
        range: ParamRange::Bool { default: false },
        description: "ステレオ素材を左右のまま鳴らす(録音の広がり・定位が残る)。オフ(既定)は中央に合算した\
            モノラル(ほかの音と混ぜやすい・中央にしっかり座る)。モノラル素材では変わらない。",
    },
    ParamSpec {
        name: "key_track",
        display_name: "キー追従",
        unit: None,
        range: ParamRange::Bool { default: true },
        description: "オン(既定)は鍵盤の高さに合わせて音程(と長さ)が変わる。オフにするとどの鍵盤でも\
            元の高さ・長さで鳴る(ドラムのワンショット・効果音・声ネタをリズムだけで並べるとき)。",
    },
    ParamSpec {
        name: "slices",
        display_name: "スライス数",
        unit: None,
        range: ParamRange::Int {
            min: 0,
            max: 64,
            default: 0,
        },
        description: "0 より大きいと、サンプルを音の頭(アタック)で最大この数に切り、root の鍵盤から半音ずつ\
            1 つずつ並べる(ドラムループ・フレーズを切り刻んで並べ替える。チョップ)。各スライスは元の高さで、\
            次の頭まで鳴る。範囲外の鍵盤は鳴らない。頭が少ない素材ではスライスも少なくなる。",
    },
    ParamSpec {
        name: "start",
        display_name: "使う所の始まり",
        unit: None,
        range: ParamRange::Float {
            min: 0.0,
            max: 1.0,
            default: 0.0,
            skew: None,
        },
        description: "素材のどこから鳴らすか(長さに対する割合)。頭の無音・雑音を飛ばすときに上げる。\
            区分に分けるときは、ここが区分 1 の頭になる。",
    },
    ParamSpec {
        name: "end",
        display_name: "使う所の終わり",
        unit: None,
        range: ParamRange::Float {
            min: 0.0,
            max: 1.0,
            default: 1.0,
            skew: None,
        },
        description: "素材のどこまで鳴らすか(長さに対する割合)。終わりの余計な音を切るときに下げる。\
            区分に分けるときは、最後の区分がここで終わる。",
    },
    ParamSpec {
        name: "slice_points",
        display_name: "区分の線",
        unit: None,
        range: ParamRange::Enum { choices: &[""], default: "" },
        description: "区分の線の位置(素材の長さに対する割合を「,」で並べる。例「0.18,0.33,0.52」)。slices が 0 より大きいとき、\
            使う所(start〜end)の中の線で区分に分け、音の頭を自動で探さない(使う所の外の線は使わない)。空なら音の頭で自動に切る。",
    },
    ParamSpec {
        name: "orig_bpm",
        display_name: "元のテンポ",
        unit: Some("BPM"),
        range: ParamRange::Float {
            min: 0.0,
            max: 300.0,
            default: 0.0,
            skew: None,
        },
        description: "サンプル(ループ・フレーズ)の元のテンポ。0 より大きいと、曲の頭のテンポに合わせて\
            音程を変えずに伸び縮みさせる(ドラムループを曲の速さに合わせる)。0(既定)は伸縮しない。\
            曲の途中のテンポの変化には付いていかない。",
    },
];

pub static SF2_SPECS: &[ParamSpec] = &[
    ParamSpec {
        name: "gain_db",
        display_name: "ゲイン",
        unit: Some("dB"),
        range: ParamRange::Float {
            min: -24.0,
            max: 12.0,
            default: 0.0,
            skew: None,
        },
        description: "楽器自体の音量。トラック音量と別。",
    },
    ParamSpec {
        name: "key_adjust",
        display_name: "鍵盤ごとの調整",
        unit: None,
        range: ParamRange::Enum { choices: &[""], default: "" },
        description: "鍵盤 1 つずつの音量・音程・長さ・強さの効き方(ドラムのパーツ・叩く所ごとの調整)。\
            「鍵盤:音量dB:音程半音:長さ%:強さの効き方%」を「,」で並べる。例「38:-3:0.5:60:100,42:2:0:100:50」は\
            鍵盤 38(スネア)を 3 dB 下げて半音の半分上げ、長さを 60 %(後ろを消す)に、鍵盤 42 を 2 dB 上げて\
            弱く叩いたときの小さくなり方を半分にする。長さ 100 %・強さの効き方 100 % が音源のまま。空なら調整しない。",
    },
];

/// 鍵盤 1 つの調整(SoundFont・SFZ の key_adjust の 1 項目)
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KeyAdjust {
    pub key: u8,
    pub volume_db: f32,
    pub tune_semis: f32,
    /// 長さ(0.05〜1。1 = 音源のまま)
    pub length: f32,
    /// 強さの効き方(0〜1。1 = 音源のまま)
    pub veltrack: f32,
}

/// key_adjust の文字列を読む(読めない項目は飛ばす。同じ鍵盤は後のものを使う)
pub fn parse_key_adjust(s: &str) -> Vec<KeyAdjust> {
    let mut out: Vec<KeyAdjust> = Vec::new();
    for item in s.split(',') {
        let f: Vec<&str> = item.trim().split(':').collect();
        let Some(key) = f
            .first()
            .and_then(|k| k.trim().parse::<u8>().ok())
            .filter(|k| *k < 128)
        else {
            continue;
        };
        let n = |i: usize, def: f32| {
            f.get(i)
                .and_then(|v| v.trim().parse::<f32>().ok())
                .filter(|v| v.is_finite())
                .unwrap_or(def)
        };
        let a = KeyAdjust {
            key,
            volume_db: n(1, 0.0).clamp(-48.0, 24.0),
            tune_semis: n(2, 0.0).clamp(-24.0, 24.0),
            length: (n(3, 100.0) / 100.0).clamp(0.05, 1.0),
            veltrack: (n(4, 100.0) / 100.0).clamp(0.0, 1.0),
        };
        out.retain(|x| x.key != key);
        out.push(a);
    }
    out
}

/// ゾーンに鍵盤ごとの調整を掛ける。調整する鍵盤をまたぐゾーンは、その鍵盤だけのゾーンに分ける
fn adjust_zones(zones: &[crate::multi::Zone], adj: &[KeyAdjust]) -> Vec<crate::multi::Zone> {
    let mut out: Vec<crate::multi::Zone> = zones.to_vec();
    for a in adj {
        let mut next = Vec::with_capacity(out.len() + 2);
        for z in out {
            if a.key < z.key_lo || a.key > z.key_hi {
                next.push(z);
                continue;
            }
            if z.key_lo < a.key {
                let mut lo = z.clone();
                lo.key_hi = a.key - 1;
                next.push(lo);
            }
            let mut m = z.clone();
            m.key_lo = a.key;
            m.key_hi = a.key;
            m.gain *= db_to_amp(a.volume_db);
            if let Some(cc) = &mut m.cc {
                std::sync::Arc::make_mut(cc).base *= db_to_amp(a.volume_db);
            }
            m.play.tune_semis += a.tune_semis;
            if a.veltrack < 1.0 {
                m.play.veltrack = Some(m.play.veltrack.unwrap_or(1.0) * a.veltrack);
            }
            // 長さ: 後ろを消す。頭はそのまま鳴らし、切る所の手前(長さの 1/4)で消えていく(ループする音は切らない)
            if a.length < 1.0 && m.loop_range.is_none() && m.end > m.start {
                let frames = ((m.end - m.start) as f32 * a.length).max(1.0) as usize;
                m.end = m.start + frames;
                let secs = frames as f32 / m.data.sample_rate.max(1.0);
                let tail = (secs * 0.25).max(0.005);
                let hold = (secs - tail - m.env.attack).max(0.0);
                // もともと切る所より前に消える音(サスティン 0 で短い減衰)はそのまま
                if m.env.sustain > 0.0 || m.env.attack + m.env.hold + m.env.decay > secs {
                    m.env.hold = hold;
                    m.env.decay = tail;
                    m.env.sustain = 0.0;
                }
            }
            next.push(m);
            if z.key_hi > a.key {
                let mut hi = z;
                hi.key_lo = a.key + 1;
                next.push(hi);
            }
        }
        out = next;
    }
    out
}

/// 奏法(アーティキュレーション)の楽器別説明。
/// 同じ奏法でも楽器によって効き方が違う(または効かない)ので、楽器ごとに持つ。
#[derive(Clone, Debug, serde::Serialize)]
pub struct ArticulationInfo {
    /// JSON に書く値(Note.articulation)
    pub name: &'static str,
    /// ピアノロールのショートカットキー
    pub key: &'static str,
    pub display_name: &'static str,
    /// この楽器での聴感上の効果
    pub description: &'static str,
}

const ART_STACCATO: ArticulationInfo = ArticulationInfo {
    name: "staccato",
    key: "S",
    display_name: "スタッカート",
    description: "音価の半分で切る歯切れのよい発音。",
};
const ART_ACCENT: ArticulationInfo = ArticulationInfo {
    name: "accent",
    key: "A",
    display_name: "アクセント",
    description: "その音だけ強く目立たせる。",
};
const ART_VIBRATO: ArticulationInfo = ArticulationInfo {
    name: "vibrato",
    key: "V",
    display_name: "ビブラート",
    description: "音の後半にかけて深くなるピッチの揺れ。ロングトーンの表情付け。",
};
const ART_BEND: ArticulationInfo = ArticulationInfo {
    name: "bend",
    key: "B",
    display_name: "チョーキング",
    description: "全音下から書かれた音程へ滑り上がる。フレーズの決め音に。",
};
const ART_LEGATO: ArticulationInfo = ArticulationInfo {
    name: "legato",
    key: "T",
    display_name: "レガート",
    description: "同じトラックの直前の音から弾き直さずになめらかにつなぐ(立ち上がりを消し、前の音はつなぎ目で消える)。\
        弦・管・歌のフレーズ、シンセリードのつながったメロディに。前の音との隙間は 0.3 秒まで。",
};
const ART_PORTAMENTO: ArticulationInfo = ArticulationInfo {
    name: "portamento",
    key: "P",
    display_name: "ポルタメント",
    description:
        "レガートでつなぎ、直前の音の高さから約 0.15 秒で滑らせる(直前の音が無いフレーズの頭では\
        全音下から滑り込む)。ストリングスのポルタメント、シンセリードのグライド、808 ベースの滑り。",
};
const ART_GHOST_NOTE: ArticulationInfo = ArticulationInfo {
    name: "ghost_note",
    key: "G",
    display_name: "ゴーストノート",
    description: "ごく弱く短く添える装飾的な音。グルーヴの隙間やリズムのノリを作る。",
};
const ART_FALL: ArticulationInfo = ArticulationInfo {
    name: "fall",
    key: "F",
    display_name: "フォール",
    description:
        "フレーズの終わりなどで音程を下へずり落とす(0c → -350c)。ジャズやロックの決め音の余韻に。",
};
const ART_SCOOP: ArticulationInfo = ArticulationInfo {
    name: "scoop",
    key: "C",
    display_name: "しゃくり",
    description: "音の頭を半音ちょっと下(-120c)から素早くしゃくり上げて着地する。歌い回しやグルーヴのアクセントに。",
};
const ART_TRILL: ArticulationInfo = ArticulationInfo {
    name: "trill",
    key: "X",
    display_name: "トリル",
    description: "書いた音と全音上の音を 11 Hz で素早く往復する装飾奏法。ソロの盛り上がりやクラシックの装飾に。",
};

pub static SUBTRACTIVE_ARTS: &[ArticulationInfo] = &[
    ArticulationInfo {
        name: "palm_mute",
        key: "M",
        display_name: "ミュート",
        description: "カットオフを絞って速く減衰させた、こもった短い音。シンセの刻みに。",
    },
    ART_STACCATO,
    ART_ACCENT,
    ART_VIBRATO,
    ART_BEND,
    ART_LEGATO,
    ART_PORTAMENTO,
    ART_SCOOP,
    ART_FALL,
    ART_TRILL,
];
pub static DRUM_ARTS: &[ArticulationInfo] = &[
    ArticulationInfo {
        name: "accent",
        key: "A",
        display_name: "アクセント",
        description: "そのヒットだけ強く。ゴーストノートとの対比でグルーヴを作る。",
    },
    ART_GHOST_NOTE,
];
pub static PLUCK_ARTS: &[ArticulationInfo] = &[
    ArticulationInfo {
        name: "palm_mute",
        key: "M",
        display_name: "ブリッジミュート",
        description: "掌で弦を押さえた「ズクズク」した刻み。メタルのリフの主役(+amp)。",
    },
    ART_STACCATO,
    ART_ACCENT,
    ART_VIBRATO,
    ART_BEND,
    ArticulationInfo {
        name: "legato",
        key: "T",
        display_name: "ハンマリング / プリング",
        description:
            "弾き直さずに左手だけで音を変える(ピッキングの立ち上がりを消して直前の音からつなぐ)。\
            速いフレーズ・ソロのなめらかさに。",
    },
    ArticulationInfo {
        name: "portamento",
        key: "P",
        display_name: "スライド",
        description:
            "直前の音から弦の上を滑らせて移る(グリッサンド)。直前の音が無ければ全音下から滑り込む。",
    },
    ART_SCOOP,
    ART_FALL,
    ART_TRILL,
];
/// 生の弦楽器(acoustic_string)。ピアノでは、ビブラート・チョーキング・スライドは弾けない奏法だが、効きはする
pub static ACOUSTIC_STRING_ARTS: &[ArticulationInfo] = &[
    ArticulationInfo {
        name: "palm_mute",
        key: "M",
        display_name: "ミュート",
        description:
            "弦を掌で押さえた、短くこもった音。アコギの刻み、ベースの古い録音のような詰まった音、\
            ピアノでは弦に手を置いた「コッ」という音。",
    },
    ArticulationInfo {
        name: "ghost_note",
        key: "G",
        display_name: "ブラッシング",
        description: "左手で弦を軽く止めて弾く「チャッ」という打楽器的ゴーストノート。カッティングやパーカッシブな伴奏に。",
    },
    ArticulationInfo {
        name: "slap",
        key: "D",
        display_name: "スラップ",
        description: "指板へ強く弾き当ててバズ音を生むアタック。アコギのボディヒット風刻みやウッドベースのスラップに。",
    },
    ART_STACCATO,
    ArticulationInfo {
        name: "accent",
        key: "A",
        display_name: "アクセント",
        description: "その音だけ強く、硬く弾く(大きく、立ち上がりが明るい)。",
    },
    ArticulationInfo {
        name: "harmonic",
        key: "O",
        display_name: "ハーモニクス",
        description: "弦の節に軽く触れて弾く、丸く澄んだ鐘のような音。書かれた音程で鳴る(開放弦の 1 オクターブ上などの\
            高めの音に付ける)。フレーズの終わり・静かなイントロに。",
    },
    ArticulationInfo {
        name: "pinch_harmonic",
        key: "H",
        display_name: "人工ハーモニクス",
        description: "弦を弾いた直後に親指で触れて第 3 倍音を鳴らす鋭いハーモニクス。",
    },
    ArticulationInfo {
        name: "tremolo",
        key: "R",
        display_name: "トレモロ奏法",
        description: "約 13 Hz で弦を連続再励起するクラシックギター／マンドリン風のトレモロ連打。",
    },
    ART_VIBRATO,
    ART_BEND,
    ArticulationInfo {
        name: "legato",
        key: "T",
        display_name: "ハンマリング / プリング",
        description: "弦の振動を保ったまま左手だけで音程を移す真のレガート(ピッキング無しで滑らかにつながる)。",
    },
    ArticulationInfo {
        name: "portamento",
        key: "P",
        display_name: "スライド",
        description: "振動中の弦の上を指で滑らせて次の音へ移る。ウッドベースの歌い回し、ギターのスライドに。",
    },
    ART_SCOOP,
    ART_FALL,
    ART_TRILL,
];
/// 擦弦楽器(acoustic_bow)
pub static ACOUSTIC_BOW_ARTS: &[ArticulationInfo] = &[
    ArticulationInfo {
        name: "palm_mute",
        key: "M",
        display_name: "ピチカート",
        description: "弓を置いて、指で弦をはじく。短く丸い「ポン」という音。伴奏の刻み・ジャズのチェロやコントラバスに。",
    },
    ArticulationInfo {
        name: "ghost_note",
        key: "G",
        display_name: "弱音デタシェ",
        description: "弓圧を極端に抜いた静かで繊細なタッチ。伴奏のささやきや弱音のつなぎに。",
    },
    ArticulationInfo {
        name: "slap",
        key: "D",
        display_name: "バルトークピチカート",
        description: "弦を垂直に強く弾き上げて指板にバチッと叩きつける打撃的ピチカート。",
    },
    ART_STACCATO,
    ArticulationInfo {
        name: "accent",
        key: "A",
        display_name: "アクセント",
        description: "その音だけ弓を噛ませて強く入る(大きく、頭が鋭い)。フレーズの頭・リズムの要に。",
    },
    ArticulationInfo {
        name: "harmonic",
        key: "O",
        display_name: "ハーモニクス",
        description: "弦に軽く触れて弾く、口笛のように澄んだ倍音の少ない音。書かれた音程で鳴る。高い音・静かな終わりに。",
    },
    ArticulationInfo {
        name: "pinch_harmonic",
        key: "H",
        display_name: "人工フラジオレット",
        description: "オクターブ上の高次倍音を澄んだフラジオレット音色で鳴らす。",
    },
    ArticulationInfo {
        name: "tremolo",
        key: "R",
        display_name: "弓トレモロ",
        description: "弓先で 12.5 Hz の細かい往復運動を続け、緊張感・映画的な揺らめきを生む。",
    },
    ART_VIBRATO,
    ART_BEND,
    ArticulationInfo {
        name: "legato",
        key: "T",
        display_name: "スラー",
        description: "弓を返さずに左手だけで次の音へ移る。旋律は、弓を返す所のほかの 2 音目以降に付けると歌になる。",
    },
    ArticulationInfo {
        name: "portamento",
        key: "P",
        display_name: "ポルタメント",
        description: "弓を返さずに、弦の上で指を滑らせて次の音へ移る。大きな跳躍・泣きの旋律に少しだけ。",
    },
    ART_SCOOP,
    ART_FALL,
    ART_TRILL,
];
/// 管楽器(acoustic_wind)
pub static ACOUSTIC_WIND_ARTS: &[ArticulationInfo] = &[
    ArticulationInfo {
        name: "palm_mute",
        key: "M",
        display_name: "ミュート",
        description: "その音だけ抑える。トランペットは弱音器、ホルンは手で塞いだ音、木管は息の混じった囁き(サブトーン)。",
    },
    ArticulationInfo {
        name: "ghost_note",
        key: "G",
        display_name: "ゴーストトーン",
        description: "舌を添えて息を抑えたジャズの控えめな装飾音。サックス・トランペットのスウィング感に。",
    },
    ArticulationInfo {
        name: "slap",
        key: "D",
        display_name: "スラップタンギング",
        description: "リードを舌で強く弾き離すパーカッシブな「ポッ」という強いアタック。",
    },
    ART_STACCATO,
    ArticulationInfo {
        name: "accent",
        key: "A",
        display_name: "アクセント",
        description: "その音だけ舌を強く突いて鳴らす(大きく、頭が鋭い)。ホーンの決め・ファンファーレに。",
    },
    ArticulationInfo {
        name: "pinch_harmonic",
        key: "H",
        display_name: "オーバーブロー",
        description: "息圧を強めて 1 オクターブ上のレジスターへ跳ね上げる倍音奏法。",
    },
    ArticulationInfo {
        name: "tremolo",
        key: "R",
        display_name: "フラッタータンギング",
        description: "舌を巻きながら 18 Hz で息を震わせる激しいフラッター奏法。ビッグバンドや劇伴のアクセントに。",
    },
    ART_VIBRATO,
    ART_BEND,
    ArticulationInfo {
        name: "legato",
        key: "T",
        display_name: "スラー",
        description: "舌を突かずに、息を続けたまま指だけで次の音へ移る。旋律の 2 音目以降に付けると歌になる。",
    },
    ArticulationInfo {
        name: "portamento",
        key: "P",
        display_name: "グリッサンド",
        description: "息を続けたまま、直前の音から滑らせて移る。サックスのしゃくり・トランペットの上がり下がりに。",
    },
    ART_SCOOP,
    ArticulationInfo {
        name: "fall",
        key: "F",
        display_name: "フォールオフ",
        description: "フレーズの終端で息を抜きながら音程を下へずり落とすジャズ・ホーン定番の決め。",
    },
    ART_TRILL,
];
/// 打楽器と効果音(acoustic_perc)
pub static ACOUSTIC_PERC_ARTS: &[ArticulationInfo] = &[
    ArticulationInfo {
        name: "palm_mute",
        key: "M",
        display_name: "手で押さえる",
        description: "手や布で押さえて叩いた、詰まった短い音。シンバルでは、ノートの終わりで手で掴んで止める(チョーク)。",
    },
    ArticulationInfo {
        name: "ghost_note",
        key: "G",
        display_name: "ゴーストノート",
        description: "スティックを低く落とした極めて繊細な弱打。スネアの 16 分裏のグルーヴに。",
    },
    ArticulationInfo {
        name: "slap",
        key: "D",
        display_name: "リムショット",
        description: "ヘッドとフープ(縁)を同時に硬く叩く鋭いクラック音。スネアのバックビートやキメに。",
    },
    ArticulationInfo {
        name: "staccato",
        key: "S",
        display_name: "すぐ止める",
        description: "普通に叩いて、ノートの終わりで手で止める。ティンパニの短い音・シンバルのチョーク・ビブラフォンの切った音に。",
    },
    ArticulationInfo {
        name: "accent",
        key: "A",
        display_name: "アクセント",
        description: "その音だけ強く叩く(大きく、明るく、膜の音は高く始まる)。拍の要・ロールの終わりに。",
    },
    ArticulationInfo {
        name: "tremolo",
        key: "R",
        display_name: "ロール",
        description: "ノートを押さえている間、約 16 Hz の連続ロール(左右スティックの微細な強弱ゆらぎ付き)を叩き続ける。",
    },
    ArticulationInfo {
        name: "bend",
        key: "B",
        display_name: "ペダルで上げる",
        description: "全音下から書かれた高さへ滑り上がる。ティンパニのペダル、効果音の上がる動きに。",
    },
];
/// エレキギターとエレキベース(electric_string)
pub static ELECTRIC_STRING_ARTS: &[ArticulationInfo] = &[
    ArticulationInfo {
        name: "palm_mute",
        key: "M",
        display_name: "パームミュート",
        description: "ブリッジ側を手刀で軽く押さえて弾く。高域が素早く消えて低音の芯が残るタイトなロック・メタルの刻みに。",
    },
    ArticulationInfo {
        name: "ghost_note",
        key: "G",
        display_name: "ブラッシング",
        description: "左手で弦を軽く止めて弾く「チャッ・ツク」というパーカッシブ音。ファンクカッティングやスラップの裏拍に。",
    },
    ArticulationInfo {
        name: "slap",
        key: "D",
        display_name: "スラップ",
        description: "親指のサムピング・人差し指のプルによるフレット衝突バズを伴う強烈なアタック。ファンク・フュージョンのベースに。",
    },
    ART_STACCATO,
    ArticulationInfo {
        name: "accent",
        key: "A",
        display_name: "アクセント",
        description: "その音だけ硬く強くピッキングする(立ち上がりが鋭く、後段アンプを深く歪ませる)。",
    },
    ArticulationInfo {
        name: "harmonic",
        key: "O",
        display_name: "ナチュラルハーモニクス",
        description: "弦の節に触れて鳴らす 1 オクターブ上の澄んだ倍音。イントロやフレーズのアクセントに。",
    },
    ArticulationInfo {
        name: "pinch_harmonic",
        key: "H",
        display_name: "ピッキングハーモニクス",
        description: "ピックと親指の腹を同時に当てて第 3 倍音(+1902c)を叫ばせるロック・メタルの決め技(+tube_amp 歪みで本領発揮)。",
    },
    ArticulationInfo {
        name: "tremolo",
        key: "R",
        display_name: "トレモロピッキング",
        description: "13.5 Hz の高速オルタネイトピッキングで弦を連続再励起する。サーフ・メタル・ポストロックの疾走感に。",
    },
    ART_VIBRATO,
    ART_BEND,
    ArticulationInfo {
        name: "legato",
        key: "T",
        display_name: "ハンマリング / プリング",
        description: "弦の振動を保ったまま左手の指タップだけで音程を移す真のレガート。速弾きやブルースのフレーズに。",
    },
    ArticulationInfo {
        name: "portamento",
        key: "P",
        display_name: "スライド",
        description: "振動中の弦の上をフレット擦過音とともに滑らせて移る。ギター・ベースの歌い回しに。",
    },
    ART_SCOOP,
    ART_FALL,
    ART_TRILL,
];
pub static SAMPLER_ARTS: &[ArticulationInfo] = &[
    ART_STACCATO,
    ART_ACCENT,
    ART_VIBRATO,
    ART_BEND,
    ART_LEGATO,
    ART_PORTAMENTO,
    ART_SCOOP,
    ART_FALL,
    ART_TRILL,
];
pub static SF2_ARTS: &[ArticulationInfo] = &[
    ART_STACCATO,
    ART_ACCENT,
    ART_VIBRATO,
    ART_BEND,
    ART_LEGATO,
    ART_PORTAMENTO,
    ART_SCOOP,
    ART_FALL,
    ART_TRILL,
];
pub static FM_ARTS: &[ArticulationInfo] = &[
    ArticulationInfo {
        name: "palm_mute",
        key: "M",
        display_name: "ミュート",
        description: "減衰を 4 倍速くした短い音(ミュートしたエレピ・マレット)。",
    },
    ART_STACCATO,
    ART_ACCENT,
    ART_VIBRATO,
    ART_BEND,
    ART_LEGATO,
    ART_PORTAMENTO,
    ART_SCOOP,
    ART_FALL,
    ART_TRILL,
];
pub static FM4_ARTS: &[ArticulationInfo] = &[
    ArticulationInfo {
        name: "palm_mute",
        key: "M",
        display_name: "ミュート",
        description: "全オペレーターの減衰を 4 倍速くした短い音(ミュートしたエレピ・マレット)。",
    },
    ART_STACCATO,
    ART_ACCENT,
    ART_VIBRATO,
    ART_BEND,
    ART_LEGATO,
    ART_PORTAMENTO,
    ART_SCOOP,
    ART_FALL,
    ART_TRILL,
];
pub static GRANULAR_ARTS: &[ArticulationInfo] = &[
    ART_STACCATO,
    ART_ACCENT,
    ART_VIBRATO,
    ART_BEND,
    ART_LEGATO,
    ART_PORTAMENTO,
    ART_SCOOP,
    ART_FALL,
    ART_TRILL,
];
pub static ADDITIVE_ARTS: &[ArticulationInfo] = &[
    ArticulationInfo {
        name: "palm_mute",
        key: "M",
        display_name: "ミュート",
        description: "減衰(decay と高域の減衰)を 4 倍速くした短い音。",
    },
    ART_STACCATO,
    ART_ACCENT,
    ART_VIBRATO,
    ART_BEND,
    ART_LEGATO,
    ART_PORTAMENTO,
    ART_SCOOP,
    ART_FALL,
    ART_TRILL,
];
pub static WAVETABLE_ARTS: &[ArticulationInfo] = &[
    ArticulationInfo {
        name: "palm_mute",
        key: "M",
        display_name: "ミュート",
        description: "こもらせて速く減衰させた短い音。",
    },
    ART_STACCATO,
    ArticulationInfo {
        name: "accent",
        key: "A",
        display_name: "アクセント",
        description: "強く、position を少し先へ進めて明るく鳴らす。",
    },
    ART_VIBRATO,
    ART_BEND,
    ART_LEGATO,
    ART_PORTAMENTO,
    ART_SCOOP,
    ART_FALL,
    ART_TRILL,
];
/// CLAP 音源: ビブラート・ベンドは 1 音ごとの音程変化として送る(CLAP のノート表現に対応したプラグインのみ。
/// MIDI だけのプラグインには届かない)。アクセントは強く、パームミュートは短く弱く鳴らして近づける
pub static CLAP_ARTS: &[ArticulationInfo] = &[
    ArticulationInfo {
        name: "palm_mute",
        key: "M",
        display_name: "ミュート(短く弱く)",
        description:
            "プラグインへは音価を半分・少し弱くして送る(音色をこもらせるのはプラグインのつまみで)。",
    },
    ART_STACCATO,
    ART_ACCENT,
    ART_VIBRATO,
    ART_BEND,
    ArticulationInfo {
        name: "legato",
        key: "T",
        display_name: "レガート(重ねて送る)",
        description: "前の音をつなぎ目まで伸ばし、次の音と少し重ねて送る。プラグイン側がモノ / レガートモードなら\
            弾き直さずにつながる(ポリのままだと普通に重なるだけ)。",
    },
    ArticulationInfo {
        name: "portamento",
        key: "P",
        display_name: "ポルタメント",
        description: "レガートで送り、直前の音の高さ(無ければ全音下)から滑らせる変化を 1 音ごとの\
            音程の変化として送る(CLAP のノート表現に対応したプラグインのみ)。",
    },
    ART_SCOOP,
    ART_FALL,
    ART_TRILL,
];

/// 楽器名 → 対応する奏法の一覧。載っていない奏法を付けてもエラーにはならないが
/// 音への効果はない(no-op)。
pub fn articulations_for(instrument: &str) -> &'static [ArticulationInfo] {
    match instrument {
        "drum" => DRUM_ARTS,
        "pluck" => PLUCK_ARTS,
        "sampler" => SAMPLER_ARTS,
        "sf2" => SF2_ARTS,
        "fm" => FM_ARTS,
        "fm4" => FM4_ARTS,
        "granular" => GRANULAR_ARTS,
        "additive" => ADDITIVE_ARTS,
        "wavetable" => WAVETABLE_ARTS,
        "acoustic_string" => ACOUSTIC_STRING_ARTS,
        "acoustic_bow" => ACOUSTIC_BOW_ARTS,
        "acoustic_wind" => ACOUSTIC_WIND_ARTS,
        "acoustic_perc" => ACOUSTIC_PERC_ARTS,
        "electric_string" => ELECTRIC_STRING_ARTS,
        "clap" => CLAP_ARTS,
        _ => SUBTRACTIVE_ARTS,
    }
}

/// 楽器カタログの 1 行(MCP の `list_params` がそのまま返す)。
#[derive(Clone, Debug, serde::Serialize)]
pub struct InstrumentInfo {
    pub name: &'static str,
    pub description: &'static str,
    pub params: &'static [ParamSpec],
    /// この楽器で効く奏法(Note.articulation)
    pub articulations: &'static [ArticulationInfo],
}

/// 内蔵楽器の一覧。
pub fn instrument_catalog() -> Vec<InstrumentInfo> {
    vec![
        InstrumentInfo {
            name: "subtractive",
            description: "減算方式シンセ。ベース・リード・パッド・プラックなど\
                メロディ楽器全般に使う。device 未設定トラックの既定音源。",
            params: SUBTRACTIVE_SPECS,
            articulations: SUBTRACTIVE_ARTS,
        },
        InstrumentInfo {
            name: "drum",
            description: "ドラムシンセ(アナログのドラムマシンの作り方。kit で modern / 808 / 909 / industrial)。\
                MIDI ノート番号(GM 配置)で音色が決まる: 35/36=キック, 37=サイドスティック, 38/40=スネア, \
                39=クラップ, 42=クローズドハット, 44=ペダルハット, 46=オープンハット(42・44 で止まる), \
                41〜50=タム, 49/57=クラッシュ, 51/59=ライド, 53=ライドのベル, 52=チャイナ, \
                55=リバースクラッシュ(盛り上がり前のビルドアップに。ノートの開始位置から立ち上がり、\
                鳴り終わりをドロップ頭に合わせる), 54=タンバリン, 56=カウベル, 60/61=ボンゴ, 62〜64=コンガ, \
                65/66=ティンバレス, 67/68=アゴゴ, 69=カバサ, 70/82=マラカス・シェイカー, 75=クラベス, \
                76/77=ウッドブロック, 80/81=トライアングル。強く叩くほど明るい。\
                ドラムトラックには set_device でこれを設定する。",
            params: DRUM_SPECS,
            articulations: DRUM_ARTS,
        },
        InstrumentInfo {
            name: "sf2",
            description: "SoundFont(.sf2)のプリセットを鳴らすマルチサンプラー。\
                音域・ベロシティごとの多段サンプル + ループで、ピアノ・ストリングス・\
                ギター・ブラスなど「本物っぽい楽器一式」が使える。\
                list_soundfonts で置いてある .sf2 とプリセットを確認し、\
                set_soundfont_instrument でトラックに設定する。",
            params: SF2_SPECS,
            articulations: SF2_ARTS,
        },
        InstrumentInfo {
            name: "sampler",
            description: "単一サンプル再生(ワンショット)。WAV を root 基準のピッチ変換で\
                鳴らす。実録の質感(本物のギター、ボーカルチョップ、生ドラムの\
                ワンショット等)はこれを使う。導入は import_sample ツール\
                (UI では音作りビューの「サンプルを読み込み」)。",
            params: SAMPLER_SPECS,
            articulations: SAMPLER_ARTS,
        },
        InstrumentInfo {
            name: "pluck",
            description: "撥弦の物理モデル(Karplus-Strong)。アコースティックギター・\
                ベース・ハープなど「弾く弦」の音はこれを使う。エレキギターは pluck + \
                distortion(メタルの刻みはさらにノートに articulation: palm_mute)。\
                シンセ的なプラックではなく本物の弦の減衰が欲しいときの第一候補。",
            params: PLUCK_SPECS,
            articulations: PLUCK_ARTS,
        },
        InstrumentInfo {
            name: "fm",
            description: "FM シンセ(2 オペレーター + フィードバック)。エレピ(ratio 1、index 3、\
                index_decay 0.3)、ベル・鐘(ratio 3.5 など非整数、sustain 0、長い release)、\
                マレット・木琴(短い decay)、FM ベース(ratio 1、feedback 0.5)など、\
                減算式(subtractive)では出ない金属的・打鍵的な音色に使う。mod1_index で FM のワブル・グロウルになる。",
            params: FM_SPECS,
            articulations: FM_ARTS,
        },
        InstrumentInfo {
            name: "fm4",
            description: "4 オペレーターの FM シンセ(DX21 / TX81Z 系の 8 アルゴリズム、オペレーターごとの\
                エンベロープ)。2 オペレーターの fm より作り込める: DX のエレピ(既定。アルゴリズム 5、OP4 の比 14 で\
                金属的なアタック)、ベル(非整数比・sustain 0・長い release)、ブラス(アルゴリズム 1〜2、\
                モジュレーターの attack を遅く)、オルガン(アルゴリズム 8、比 0.5・1・2・3、sustain 1)、\
                FM ベース(アルゴリズム 1、feedback 0.5。mod1_index でワブル)、マリンバ・木琴(アルゴリズム 7、短い decay)。",
            params: FM4_SPECS,
            articulations: FM4_ARTS,
        },
        InstrumentInfo {
            name: "granular",
            description: "グラニュラー音源。取り込んだ音声素材(sample)から短い粒を次々に切り出して重ね、\
                素材とは別物の持続音・パッド・きらめき・ざわめきを作る。声の母音を止めて伸ばす(position を母音に、\
                spray_ms 少し)、ゆっくり移り変わるパッド(scan 0.05〜0.2)、きらめきの雲(grain_ms 短く、\
                pitch_rand 大きく、spread 1)、パラパラした粒(density 少なく、window perc)。\
                素材は import_sample の instrument: \"granular\" で入れる。",
            params: GRANULAR_SPECS,
            articulations: GRANULAR_ARTS,
        },
        InstrumentInfo {
            name: "additive",
            description: "加算合成(正弦波の部分音を最大 64 本足す)。倍音の並びを直接作る: 澄んだガラスのようなパッド\
                (tilt -12、wobble 0.2)、オルガン(odd_even・sustain 1)、クラリネット風(odd_even -1)、\
                声・トーキング(formant_db 18、mod1_formant で揺らすか formant_hz をオートメーション)、ピアノ・エレピ(damping 0.4、\
                inharmonic 0.3)、ベル(inharmonic 0.9、sustain 0)。部分音が多いほど重い。",
            params: ADDITIVE_SPECS,
            articulations: ADDITIVE_ARTS,
        },
        InstrumentInfo {
            name: "wavetable",
            description: "ウェーブテーブルシンセ。波形の並び(table)を position で行き来して\
                音色そのものを変える。position をオートメーションや LFO(lfo_depth)で動かすと\
                ウォブルベース・グロウル・うねるパッド、pos_env で硬いアタックのプラック。\
                vocal テーブルでしゃべるような音、sync で EDM のギラついたリード、\
                unison + detune で分厚いパッド。",
            params: WAVETABLE_SPECS,
            articulations: WAVETABLE_ARTS,
        },
        InstrumentInfo {
            name: "acoustic_string",
            description: "生の弦楽器の物理モデル。model でグランドピアノ・アップライトピアノ・鉄弦アコギ・ナイロンギター・\
                ウッドベースを選ぶ。強く弾くほど明るくなるハンマー・ピック、弦のうなりと 2 段の減衰、ペダルや開放弦の共鳴、\
                胴の鳴り、部屋とマイクまでを計算し、録音したような左右の広がりで鳴る。生のピアノ・アコギ・ウッドベースが\
                欲しいときの第一候補。ベロシティ(30〜120)で音色が大きく変わるので、強弱を必ず付ける。\
                ピアノのペダルは device/pedal のオートメーション。部屋の響きは中に入っているので、リバーブは控えめに。\
                エレキギターは pluck + amp、ハープ・軽い撥弦は pluck。",
            params: ACOUSTIC_STRING_SPECS,
            articulations: ACOUSTIC_STRING_ARTS,
        },
        InstrumentInfo {
            name: "acoustic_bow",
            description: "弓で弾く弦楽器の物理モデル。model でヴァイオリン・ヴィオラ・チェロ・コントラバスを選ぶ。弓が弦を引っ掛けては\
                滑る動きそのものを計算するので、弓圧・弓の速さ・弓の位置(スル・タスト〜スル・ポンティチェロ)で音色が本物と同じ向きに\
                変わり、伸ばした音が生きて揺れる。胴・部屋・マイクまで入っていて、録音したような音で鳴る。独奏の旋律・内声・低音に。\
                旋律は 2 音目以降に奏法 legato を付けて弓を続け、強弱(40〜115)を必ず付ける。palm_mute はピチカート。\
                1 音に 1 人の独奏の音なので、大きな合奏の厚みには SoundFont の Strings を重ねる。部屋の響きは中に入っているので、\
                リバーブは控えめに。",
            params: ACOUSTIC_BOW_SPECS,
            articulations: ACOUSTIC_BOW_ARTS,
        },
        InstrumentInfo {
            name: "acoustic_wind",
            description: "管楽器の物理モデル。model でフルート・クラリネット・サックス(アルト)・トランペット・ホルンを選ぶ。息とリード・唇・\
                空気の帯と管のやりとりを計算するので、強く吹くほど倍音が増え(金管は鋭く輝く)、息の音・タンギング・滑らかなスラーが\
                自然に出る。管の鳴り・部屋・マイクまで入っている。旋律・合いの手・ホーンセクション(声部ごとに 1 トラック)に。\
                強弱(45〜120)で音色が大きく変わる。旋律は 2 音目以降に奏法 legato。伸ばす音の抑揚は device/breath のオートメーション。\
                1 人が 1 音ずつ吹く楽器なので、和音は人数分のトラックか声部に分ける。息継ぎの休みを入れると本物らしい。",
            params: ACOUSTIC_WIND_SPECS,
            articulations: ACOUSTIC_WIND_ARTS,
        },
        InstrumentInfo {
            name: "acoustic_perc",
            description: "生の打楽器と効果音(フォーリー)の物理モデル。model でスネア・キックとタム・シンバル・ティンパニ・マリンバとビブラフォン、\
                または木〜金属の打撃・足音と擦れ・機械の音を選ぶ。膜や金属板の固有の鳴りを 1 つずつ計算するので、強さ・打つ位置・叩く物の硬さで\
                音色が本物と同じ向きに変わり、同じ音を連打しても 1 打ごとに少しずつ違う。部屋・マイクまで入っていて、録音したような音で鳴る。\
                1 トラックに 1 つの楽器(drum のように 1 つでキット全部は鳴らない)なので、キットはスネア・キックとタム・シンバルを別のトラックに分ける。\
                ノートの高さは kick_tom・timpani・marimba_vibe では音程そのもの、ほかは大きさの違い(スネアは D2、シンバルは C#3、打撃は C4 が普通)。\
                footstep_scrape と mechanical_foley は、音を伸ばすと擦り続ける・回り続ける。生のドラム・劇伴・ゲームと映像の効果音に。\
                電子音楽のドラムには drum や SoundFont の方が向く。",
            params: ACOUSTIC_PERC_SPECS,
            articulations: ACOUSTIC_PERC_ARTS,
        },
        InstrumentInfo {
            name: "electric_string",
            description: "エレキギターとエレキベースの物理モデル(純粋 DI 出力)。model でストラト(strat_single)・レスポール(les_paul_humbucker)・\
                テレキャスター(tele_twang)・セミアコ(semi_hollow)・ジャズベース(jazz_bass)・プレシジョンベース(precision_bass)を選ぶ。\
                鋼弦の導波路と磁気ピックアップ(シングル / ハムバッカー / P-90 / スプリット)、RLC 共振、トーン / ボリューム RC 負荷、\
                パームミュートまで物理計算する。後段に amp / distortion 等のエフェクトを挿してクリーン〜クランチ〜ハイゲインを作る。",
            params: ELECTRIC_STRING_SPECS,
            articulations: ELECTRIC_STRING_ARTS,
        },
    ]
}

/// 楽器名 → ParamSpec 一覧。
pub fn instrument_params(name: &str) -> Option<&'static [ParamSpec]> {
    match name {
        "subtractive" => Some(SUBTRACTIVE_SPECS),
        "drum" => Some(DRUM_SPECS),
        "pluck" => Some(PLUCK_SPECS),
        "sampler" => Some(SAMPLER_SPECS),
        "sf2" => Some(SF2_SPECS),
        "fm" => Some(FM_SPECS),
        "fm4" => Some(FM4_SPECS),
        "granular" => Some(GRANULAR_SPECS),
        "additive" => Some(ADDITIVE_SPECS),
        "wavetable" => Some(WAVETABLE_SPECS),
        "acoustic_string" => Some(ACOUSTIC_STRING_SPECS),
        "acoustic_bow" => Some(ACOUSTIC_BOW_SPECS),
        "acoustic_wind" => Some(ACOUSTIC_WIND_SPECS),
        "acoustic_perc" => Some(ACOUSTIC_PERC_SPECS),
        "electric_string" => Some(ELECTRIC_STRING_SPECS),
        _ => None,
    }
}

fn get_f32(map: &ParamMap, specs: &[ParamSpec], name: &str) -> f32 {
    if let Some(v) = map.get(name).and_then(ParamValue::as_f64) {
        return v as f32;
    }
    match specs.iter().find(|s| s.name == name).map(|s| &s.range) {
        Some(ParamRange::Float { default, .. }) => *default as f32,
        Some(ParamRange::Int { default, .. }) => *default as f32,
        _ => 0.0,
    }
}

fn get_enum<'a>(map: &'a ParamMap, specs: &[ParamSpec], name: &'a str) -> &'a str {
    if let Some(ParamValue::Enum(s)) = map.get(name) {
        return s;
    }
    match specs.iter().find(|s| s.name == name).map(|s| &s.range) {
        Some(ParamRange::Enum { default, .. }) => default,
        _ => "",
    }
}

fn get_bool(map: &ParamMap, specs: &[ParamSpec], name: &str) -> bool {
    if let Some(v) = map.get(name).and_then(ParamValue::as_f64) {
        return v >= 0.5;
    }
    matches!(
        specs.iter().find(|s| s.name == name).map(|s| &s.range),
        Some(ParamRange::Bool { default: true })
    )
}

fn db_to_amp(db: f32) -> f32 {
    10.0_f32.powf(db / 20.0)
}

static EMPTY_PARAMS: ParamMap = ParamMap::new();

/// SoundFont マルチサンプラーの焼き込み(ゾーンはエンジン側で構築して渡す)。
pub fn bake_sf2(
    map: &ParamMap,
    zones: std::sync::Arc<Vec<crate::multi::Zone>>,
) -> crate::multi::MultiSamplerParams {
    let s = SF2_SPECS;
    let adj = parse_key_adjust(get_enum(map, s, "key_adjust"));
    let zones = if adj.is_empty() {
        zones
    } else {
        std::sync::Arc::new(adjust_zones(&zones, &adj))
    };
    // 高く鳴らすときの縮小版(オーディオスレッドの外のここで)。波形ごとに、それを使うゾーンが要る段数の
    // いちばん多い分だけ作る(作ってある段は作り直さない)。波形が多い音源(SFZ・SF2)は重いので並列に
    let mut need: std::collections::HashMap<*const crate::Wave, (&crate::Wave, usize)> =
        Default::default();
    for z in zones.iter() {
        let e = need
            .entry(std::sync::Arc::as_ptr(&z.data))
            .or_insert((&*z.data, 0));
        e.1 = e.1.max(z.mip_levels());
    }
    let todo: Vec<(&crate::Wave, usize)> = need
        .into_values()
        .filter(|(w, n)| w.mip_levels() < *n)
        .collect();
    // オーディオスレッドと画面のためにコアを 2 つ空ける
    let threads = std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .saturating_sub(2)
        .clamp(1, 8);
    if todo.len() < 8 || threads == 1 {
        for (w, n) in &todo {
            w.prepare_mips(*n);
        }
    } else {
        let chunk = todo.len().div_ceil(threads);
        std::thread::scope(|s| {
            for part in todo.chunks(chunk) {
                s.spawn(move || {
                    for (w, n) in part {
                        w.prepare_mips(*n);
                    }
                });
            }
        });
    }
    let used = |i: usize| {
        zones
            .iter()
            .any(|z| z.cc.as_ref().is_some_and(|c| c.used[i]))
    };
    crate::multi::MultiSamplerParams {
        cc: crate::multi::LiveCc {
            value: [None; 2],
            used: [used(0), used(1)],
        },
        zones,
        gain: db_to_amp(get_f32(map, s, "gain_db").clamp(-24.0, 12.0)),
    }
}

/// サンプラーの焼き込み(波形はエンジン側で読み込んで渡す。テンポ追従〈orig_bpm〉の伸縮も
/// エンジン側で済ませた波形を渡す)。スライスの頭はここで見つける(オーディオスレッドの外)。
pub fn bake_sampler(
    map: &ParamMap,
    data: std::sync::Arc<crate::sampler::SampleData>,
    sample_rate: f32,
) -> crate::sampler::SamplerParams {
    let s = SAMPLER_SPECS;
    let release_ms = get_f32(map, s, "release_ms").clamp(5.0, 2000.0);
    // 高く鳴らすときの縮小版(1 回だけ作る。オーディオスレッドの外のここで)
    data.prepare_mips();
    let filter = get_enum(map, s, "filter_type");
    let slices = get_f32(map, s, "slices").round().clamp(0.0, 64.0) as usize;
    // 使う所(始まり・終わり)。狭すぎるときは全部
    let (mut start, mut end) = (
        get_f32(map, s, "start").clamp(0.0, 1.0),
        get_f32(map, s, "end").clamp(0.0, 1.0),
    );
    if end - start < 0.001 {
        (start, end) = (0.0, 1.0);
    }
    let slices: std::sync::Arc<[u32]> = if slices > 0 {
        let n = data.frames.len();
        let at = |f: f32| ((f as f64 * n as f64) as usize).min(n);
        let (s0, e0) = (at(start), at(end).max(at(start) + 1).min(n));
        // 手で決めた線(使う所の中だけ。端に寄りすぎた線は使わない)。無ければ音の頭で自動に切る
        let mut points: Vec<f32> = get_enum(map, s, "slice_points")
            .split(',')
            .filter_map(|t| t.trim().parse::<f32>().ok())
            .filter(|p| p.is_finite() && *p > start + 0.005 && *p < end - 0.005)
            .collect();
        points.sort_by(f32::total_cmp);
        points.dedup();
        if points.is_empty() && get_enum(map, s, "slice_points").trim().is_empty() {
            crate::sampler::detect_slices(&data.frames[s0..e0], data.sample_rate, slices)
                .into_iter()
                .map(|h| h + s0 as u32)
                .collect::<Vec<u32>>()
                .into()
        } else {
            std::iter::once(s0 as u32)
                .chain(points.into_iter().map(|p| at(p) as u32))
                .take(64)
                .collect::<Vec<u32>>()
                .into()
        }
    } else {
        std::sync::Arc::from(Vec::new())
    };
    let tone = crate::tone::ToneParams {
        filter_type: crate::tone::FilterType::parse(filter),
        vel_cutoff: get_f32(map, s, "vel_cutoff").clamp(0.0, 1.0),
        ..Default::default()
    };
    crate::sampler::SamplerParams {
        root: get_f32(map, s, "root").clamp(0.0, 127.0) as u8,
        gain: db_to_amp(get_f32(map, s, "gain_db").clamp(-24.0, 12.0)),
        release_coef: 1.0 / (release_ms * 0.001 * sample_rate),
        attack: get_f32(map, s, "attack_ms").clamp(0.5, 5000.0) * 0.001,
        decay: get_f32(map, s, "decay_ms").clamp(5.0, 10000.0) * 0.001,
        sustain: get_f32(map, s, "sustain").clamp(0.0, 1.0),
        looping: get_bool(map, s, "loop"),
        loop_start: get_f32(map, s, "loop_start").clamp(0.0, 1.0),
        loop_end: get_f32(map, s, "loop_end").clamp(0.0, 1.0),
        loop_xfade: get_f32(map, s, "loop_xfade_ms").clamp(0.0, 1000.0) * 0.001,
        filter_on: filter != "off",
        cutoff: get_f32(map, s, "cutoff").clamp(20.0, 20000.0),
        resonance: get_f32(map, s, "resonance").clamp(0.0, 0.95),
        filter_env: get_f32(map, s, "filter_env").clamp(0.0, 1.0),
        tone,
        stereo: get_bool(map, s, "stereo"),
        key_track: get_bool(map, s, "key_track"),
        slices,
        start,
        end,
        data,
    }
}

/// グラニュラーの焼き込み(素材はエンジン側で読み込んで渡す。無ければ無音)
pub fn bake_granular(
    map: &ParamMap,
    data: Option<std::sync::Arc<crate::sampler::SampleData>>,
) -> crate::granular::GranularParams {
    let s = GRANULAR_SPECS;
    if let Some(d) = &data {
        // 高く鳴らす粒のための縮小版(オーディオスレッドの外のここで)
        d.prepare_mips();
    }
    crate::granular::GranularParams {
        data,
        root: get_f32(map, s, "root").clamp(0.0, 127.0) as u8,
        position: get_f32(map, s, "position").clamp(0.0, 1.0),
        spray: get_f32(map, s, "spray_ms").clamp(0.0, 2000.0) * 0.001,
        grain: get_f32(map, s, "grain_ms").clamp(5.0, 500.0) * 0.001,
        density: get_f32(map, s, "density").clamp(1.0, 200.0),
        pitch_rand: get_f32(map, s, "pitch_rand").clamp(0.0, 12.0),
        spread: get_f32(map, s, "spread").clamp(0.0, 1.0),
        window: crate::granular::GrainWindow::parse(get_enum(map, s, "window")),
        scan: get_f32(map, s, "scan").clamp(-2.0, 2.0),
        attack: get_f32(map, s, "attack").clamp(0.001, 10.0),
        decay: get_f32(map, s, "decay").clamp(0.01, 10.0),
        sustain: get_f32(map, s, "sustain").clamp(0.0, 1.0),
        release: get_f32(map, s, "release").clamp(0.01, 10.0),
        gain: db_to_amp(get_f32(map, s, "gain_db").clamp(-24.0, 12.0)),
    }
}

/// サンプラーの元のテンポ(0 = 追従しない)。エンジンが伸縮の要否を決めるのに使う
pub fn sampler_orig_bpm(map: &ParamMap) -> f64 {
    get_f32(map, SAMPLER_SPECS, "orig_bpm").clamp(0.0, 300.0) as f64
}

impl crate::InstrumentParams {
    /// オートメーション用: 連続パラメータを raw 値(ParamSpec と同じ単位)で上書きする。
    /// `bake_*` と同じクランプ・変換(dB → リニア等)を通すので、
    /// `device/cutoff` 等のレーン値をそのまま渡せばよい。
    /// その楽器に無いパラメータ・連続でないパラメータ(waveform 等)は無視して false。
    /// オーディオスレッドから呼ばれる前提(アロケーションしない)。
    pub fn set_continuous(&mut self, name: &str, value: f32) -> bool {
        use crate::InstrumentParams as I;
        match self {
            I::Subtractive(p) => match name {
                "cutoff" => p.cutoff = value.clamp(40.0, 12000.0),
                "resonance" => p.resonance = value.clamp(0.0, 0.95),
                "attack" => p.attack = value.clamp(0.001, 10.0),
                "decay" => p.decay = value.clamp(0.01, 3.0),
                "sustain" => p.sustain = value.clamp(0.0, 1.0),
                "release" => p.release = value.clamp(0.01, 8.0),
                "filter_env" => p.filter_env = value.clamp(0.0, 1.0),
                "detune" => p.detune_cents = value.clamp(0.0, 60.0),
                "sub" => p.sub = value.clamp(0.0, 1.0),
                "noise" => p.noise = value.clamp(0.0, 1.0),
                "osc_level" => p.osc_level = value.clamp(0.0, 1.0),
                "crackle" => p.crackle = value.clamp(0.0, 1.0),
                "pulse_width" => p.pulse_width = value.clamp(0.05, 0.95),
                "osc2_level" => p.osc2_level = value.clamp(0.0, 1.0),
                "osc2_semi" => p.osc2_semi = value.clamp(-24.0, 24.0),
                "osc2_detune" => p.osc2_detune = value.clamp(-50.0, 50.0),
                "gain_db" => p.gain = db_to_amp(value.clamp(-24.0, 6.0)),
                _ => return p.tone.set_continuous(name, value),
            },
            I::Drum(p) => match name {
                "gain_db" => p.gain = db_to_amp(value),
                "decay" => p.decay = value.clamp(0.25, 4.0),
                "tone" => p.tone = value.clamp(0.0, 1.0),
                "tune" => p.tune = value.clamp(-12.0, 12.0),
                "kick_tune" => p.kick_tune = value.clamp(-12.0, 12.0),
                "kick_decay" => p.kick_decay = value.clamp(0.25, 4.0),
                "kick_punch" => p.kick_punch = value.clamp(0.0, 1.0),
                "snare_tune" => p.snare_tune = value.clamp(-12.0, 12.0),
                "snare_snappy" => p.snare_snappy = value.clamp(0.0, 1.0),
                "hat_decay" => p.hat_decay = value.clamp(0.25, 4.0),
                _ => return false,
            },
            I::Pluck(p) => match name {
                "decay" => p.decay = value.clamp(0.05, 8.0),
                "brightness" => p.brightness = value.clamp(0.0, 0.95),
                "pick" => p.pick = value.clamp(0.0, 1.0),
                "gain_db" => p.gain = db_to_amp(value.clamp(-24.0, 6.0)),
                _ => return false,
            },
            I::AcousticString(p) => return p.set_continuous(name, value),
            I::AcousticBow(p) => return p.set_continuous(name, value),
            I::AcousticWind(p) => return p.set_continuous(name, value),
            I::AcousticPerc(p) => return p.set_continuous(name, value),
            I::ElectricString(p) => return p.set_continuous(name, value),
            I::Sampler(p) => match name {
                "gain_db" => p.gain = db_to_amp(value.clamp(-24.0, 12.0)),
                "attack_ms" => p.attack = value.clamp(0.5, 5000.0) * 0.001,
                "decay_ms" => p.decay = value.clamp(5.0, 10000.0) * 0.001,
                "sustain" => p.sustain = value.clamp(0.0, 1.0),
                "loop_start" => p.loop_start = value.clamp(0.0, 1.0),
                "loop_end" => p.loop_end = value.clamp(0.0, 1.0),
                "loop_xfade_ms" => p.loop_xfade = value.clamp(0.0, 1000.0) * 0.001,
                "cutoff" => p.cutoff = value.clamp(20.0, 20000.0),
                "resonance" => p.resonance = value.clamp(0.0, 0.95),
                "filter_env" => p.filter_env = value.clamp(0.0, 1.0),
                "vel_cutoff" => p.tone.vel_cutoff = value.clamp(0.0, 1.0),
                _ => return false,
            },
            I::Sf2(p) => match name {
                "gain_db" => p.gain = db_to_amp(value.clamp(-24.0, 12.0)),
                // トラックのオートメーション(track/cc1・track/cc11)。割り当てのある音源だけに効く
                "cc1" => p.cc.value[0] = Some(value.clamp(0.0, 1.0)),
                "cc11" => p.cc.value[1] = Some(value.clamp(0.0, 1.0)),
                _ => return false,
            },
            I::Fm(p) => match name {
                "ratio" => p.ratio = value.clamp(0.5, 16.0),
                "index" => p.index = value.clamp(0.0, crate::fm::MAX_INDEX),
                "index_decay" => p.index_decay = value.clamp(0.005, 4.0),
                "index_sustain" => p.index_sustain = value.clamp(0.0, 1.0),
                "feedback" => p.feedback = value.clamp(0.0, 1.0),
                "attack" => p.attack = value.clamp(0.001, 2.0),
                "decay" => p.decay = value.clamp(0.01, 6.0),
                "sustain" => p.sustain = value.clamp(0.0, 1.0),
                "release" => p.release = value.clamp(0.01, 6.0),
                "gain_db" => p.gain = db_to_amp(value.clamp(-24.0, 6.0)),
                _ => {
                    return set_mod_continuous(&mut p.mods, &crate::fm::MOD_DEST_NAMES, name, value)
                }
            },
            I::Fm4(p) => {
                // op1_level などはオペレーターの番号と項目に分けて
                if let Some((n, what)) = name
                    .strip_prefix("op")
                    .and_then(|r| r.split_once('_'))
                    .and_then(|(n, w)| n.parse::<usize>().ok().map(|n| (n, w)))
                {
                    let Some(op) = n.checked_sub(1).and_then(|i| p.ops.get_mut(i)) else {
                        return false;
                    };
                    match what {
                        "ratio" => op.ratio = value.clamp(0.5, 16.0),
                        "level" => op.level = value.clamp(0.0, 1.0),
                        "attack" => op.attack = value.clamp(0.001, 5.0),
                        "decay" => op.decay = value.clamp(0.01, 10.0),
                        "sustain" => op.sustain = value.clamp(0.0, 1.0),
                        _ => return false,
                    }
                } else {
                    match name {
                        "feedback" => p.feedback = value.clamp(0.0, 1.0),
                        "release" => p.release = value.clamp(0.01, 8.0),
                        "vel_bright" => p.vel_bright = value.clamp(0.0, 1.0),
                        "gain_db" => p.gain = db_to_amp(value.clamp(-24.0, 6.0)),
                        _ => {
                            return set_mod_continuous(
                                &mut p.mods,
                                &crate::fm4::MOD_DEST_NAMES,
                                name,
                                value,
                            )
                        }
                    }
                }
            }
            I::Additive(p) => match name {
                "tilt" => p.tilt = value.clamp(TILT_RANGE.0, TILT_RANGE.1),
                "odd_even" => p.odd_even = value.clamp(-1.0, 1.0),
                "formant_hz" => p.formant_hz = value.clamp(FORMANT_HZ_RANGE.0, FORMANT_HZ_RANGE.1),
                "formant_db" => p.formant_db = value.clamp(0.0, 24.0),
                "formant_width" => p.formant_width = value.clamp(0.1, 2.0),
                "damping" => p.damping = value.clamp(0.0, 1.0),
                "inharmonic" => p.inharmonic = value.clamp(0.0, 1.0),
                "wobble" => p.wobble = value.clamp(0.0, 1.0),
                "attack" => p.attack = value.clamp(0.001, 10.0),
                "decay" => p.decay = value.clamp(0.01, 10.0),
                "sustain" => p.sustain = value.clamp(0.0, 1.0),
                "release" => p.release = value.clamp(0.01, 10.0),
                "gain_db" => p.gain = db_to_amp(value.clamp(-24.0, 6.0)),
                _ => {
                    return set_mod_continuous(
                        &mut p.mods,
                        &crate::additive::MOD_DEST_NAMES,
                        name,
                        value,
                    )
                }
            },
            I::Granular(p) => match name {
                "position" => p.position = value.clamp(0.0, 1.0),
                "spray_ms" => p.spray = value.clamp(0.0, 2000.0) * 0.001,
                "grain_ms" => p.grain = value.clamp(5.0, 500.0) * 0.001,
                "density" => p.density = value.clamp(1.0, 200.0),
                "pitch_rand" => p.pitch_rand = value.clamp(0.0, 12.0),
                "spread" => p.spread = value.clamp(0.0, 1.0),
                "scan" => p.scan = value.clamp(-2.0, 2.0),
                "attack" => p.attack = value.clamp(0.001, 10.0),
                "decay" => p.decay = value.clamp(0.01, 10.0),
                "sustain" => p.sustain = value.clamp(0.0, 1.0),
                "release" => p.release = value.clamp(0.01, 10.0),
                "gain_db" => p.gain = db_to_amp(value.clamp(-24.0, 12.0)),
                _ => return false,
            },
            I::Wavetable(p) => match name {
                "position" => p.position = value.clamp(0.0, 1.0),
                "pos_env" => p.pos_env = value.clamp(-1.0, 1.0),
                "pos_decay" => p.pos_decay = value.clamp(0.005, 4.0),
                "lfo_rate" => p.lfo_rate = value.clamp(0.05, 16.0),
                "lfo_depth" => p.lfo_depth = value.clamp(0.0, 1.0),
                "detune" => p.detune_cents = value.clamp(0.0, 60.0),
                "cutoff" => p.cutoff = value.clamp(40.0, 20000.0),
                "resonance" => p.resonance = value.clamp(0.0, 0.95),
                "attack" => p.attack = value.clamp(0.001, 4.0),
                "decay" => p.decay = value.clamp(0.01, 6.0),
                "sustain" => p.sustain = value.clamp(0.0, 1.0),
                "release" => p.release = value.clamp(0.01, 8.0),
                "gain_db" => p.gain = db_to_amp(value.clamp(-24.0, 6.0)),
                "filter_env" => p.filter_env = value.clamp(0.0, 1.0),
                "warp_amount" => p.warp_amount = value.clamp(0.0, 1.0),
                // パルス幅は subtractive だけ
                "mod1_pw" | "mod2_pw" => return false,
                _ => return p.tone.set_continuous(name, value),
            },
        }
        true
    }
}

/// 共通のつまみ(crate::tone)を焼き込む(`dests` はその音源のモジュレーターの行き先の名前)
fn bake_tone(map: &ParamMap, s: &[ParamSpec], dests: &[&str]) -> crate::tone::ToneParams {
    use crate::tone::{FilterType, LfoParams, LfoShape, LfoTarget, ToneParams};
    let lfo = |k: u8| LfoParams {
        rate: get_f32(map, s, if k == 1 { "lfo1_rate" } else { "lfo2_rate" }).clamp(0.05, 20.0),
        depth: get_f32(map, s, if k == 1 { "lfo1_depth" } else { "lfo2_depth" }).clamp(0.0, 1.0),
        shape: LfoShape::parse(get_enum(
            map,
            s,
            if k == 1 { "lfo1_shape" } else { "lfo2_shape" },
        )),
        target: LfoTarget::parse(get_enum(
            map,
            s,
            if k == 1 { "lfo1_target" } else { "lfo2_target" },
        )),
    };
    ToneParams {
        spread: get_f32(map, s, "spread").clamp(0.0, 1.0),
        analog: get_f32(map, s, "analog").clamp(0.0, 1.0),
        filter_type: FilterType::parse(get_enum(map, s, "filter_type")),
        drive: get_f32(map, s, "drive").clamp(0.0, 1.0),
        vel_cutoff: get_f32(map, s, "vel_cutoff").clamp(0.0, 1.0),
        key_track: get_f32(map, s, "key_track").clamp(0.0, 1.0),
        filter_attack: get_f32(map, s, "filter_attack").clamp(0.001, 5.0),
        filter_decay: get_f32(map, s, "filter_decay").clamp(0.0, 5.0),
        filter_sustain: get_f32(map, s, "filter_sustain").clamp(0.0, 1.0),
        pitch_env_semi: get_f32(map, s, "pitch_env_semi").clamp(-48.0, 48.0),
        pitch_env_decay: get_f32(map, s, "pitch_env_decay").clamp(0.005, 2.0),
        lfo: [lfo(1), lfo(2)],
        mods: bake_mods(map, s, dests),
    }
}

/// 声ごとのモジュレーター 2 本を焼き込む(`dests` はその音源の行き先の名前)
fn bake_mods(map: &ParamMap, s: &[ParamSpec], dests: &[&str]) -> [crate::tone::ModParams; 2] {
    [bake_mod(map, s, dests, 1), bake_mod(map, s, dests, 2)]
}

/// 声ごとのモジュレーター `k`(1 か 2)を焼き込む
fn bake_mod(map: &ParamMap, s: &[ParamSpec], dests: &[&str], k: u8) -> crate::tone::ModParams {
    use crate::tone::{ModParams, ModRetrig};
    let key = |name: &str| format!("mod{k}_{name}");
    let mut m = ModParams {
        rate: get_f32(map, s, &key("rate")).clamp(1.0 / 32.0, 32.0),
        hz: get_f32(map, s, &key("hz")).clamp(0.0, 40.0),
        retrig: if get_enum(map, s, &key("retrig")) == "song" {
            ModRetrig::Song
        } else {
            ModRetrig::Note
        },
        phase: get_f32(map, s, &key("phase")).clamp(0.0, 1.0),
        ..ModParams::default()
    };
    for (i, d) in dests.iter().enumerate() {
        m.depth[i] = get_f32(map, s, &key(d)).clamp(-1.0, 1.0);
    }
    let shape = get_enum(map, s, &key("shape")).to_owned();
    let points = get_enum(map, s, &key("points")).to_owned();
    m.set_shape(&shape, &points);
    m
}

/// トラックの `Device` から再生用パラメータを焼き込む。
/// device が無い場合は既定の subtractive。内蔵以外(CLAP / サンプラー)や
/// 未知の名前も当面 subtractive で代用する。
pub fn bake_instrument(device: Option<&Device>) -> (InstrumentKind, InstrumentParams) {
    let (name, map): (&str, &ParamMap) = match device {
        Some(d) => match &d.source {
            PluginSource::Builtin { name } => (name.as_str(), &d.params),
            _ => (crate::DEFAULT_INSTRUMENT, &d.params),
        },
        None => (crate::DEFAULT_INSTRUMENT, &EMPTY_PARAMS),
    };

    match name {
        "acoustic_string" => (
            InstrumentKind::AcousticString,
            InstrumentParams::AcousticString(AcousticStringParams::from_map(map)),
        ),
        "acoustic_bow" => (
            InstrumentKind::AcousticBow,
            InstrumentParams::AcousticBow(AcousticBowParams::from_map(map)),
        ),
        "acoustic_wind" => (
            InstrumentKind::AcousticWind,
            InstrumentParams::AcousticWind(AcousticWindParams::from_map(map)),
        ),
        "acoustic_perc" => (
            InstrumentKind::AcousticPerc,
            InstrumentParams::AcousticPerc(AcousticPercParams::from_map(map)),
        ),
        "electric_string" => (
            InstrumentKind::ElectricString,
            InstrumentParams::ElectricString(ElectricStringParams::from_map(map)),
        ),
        "pluck" => {
            let s = PLUCK_SPECS;
            let p = PluckParams {
                decay: get_f32(map, s, "decay").clamp(0.05, 8.0),
                brightness: get_f32(map, s, "brightness").clamp(0.0, 0.95),
                pick: get_f32(map, s, "pick").clamp(0.0, 1.0),
                gain: db_to_amp(get_f32(map, s, "gain_db").clamp(-24.0, 6.0)),
            };
            (InstrumentKind::Pluck, InstrumentParams::Pluck(p))
        }
        "fm" => {
            let s = FM_SPECS;
            let p = FmParams {
                ratio: get_f32(map, s, "ratio").clamp(0.5, 16.0),
                index: get_f32(map, s, "index").clamp(0.0, crate::fm::MAX_INDEX),
                index_decay: get_f32(map, s, "index_decay").clamp(0.005, 4.0),
                index_sustain: get_f32(map, s, "index_sustain").clamp(0.0, 1.0),
                feedback: get_f32(map, s, "feedback").clamp(0.0, 1.0),
                attack: get_f32(map, s, "attack").clamp(0.001, 2.0),
                decay: get_f32(map, s, "decay").clamp(0.01, 6.0),
                sustain: get_f32(map, s, "sustain").clamp(0.0, 1.0),
                release: get_f32(map, s, "release").clamp(0.01, 6.0),
                gain: db_to_amp(get_f32(map, s, "gain_db").clamp(-24.0, 6.0)),
                mods: bake_mods(map, s, &crate::fm::MOD_DEST_NAMES),
            };
            (InstrumentKind::Fm, InstrumentParams::Fm(p))
        }
        "fm4" => {
            // 正弦の表は初回だけここ(UI スレッド)で作る
            crate::fm4::ensure_sine_table();
            let s = FM4_SPECS;
            let op = |n: usize| {
                let k = |what: &str| format!("op{n}_{what}");
                crate::fm4::Fm4Op {
                    ratio: get_f32(map, s, &k("ratio")).clamp(0.5, 16.0),
                    level: get_f32(map, s, &k("level")).clamp(0.0, 1.0),
                    attack: get_f32(map, s, &k("attack")).clamp(0.001, 5.0),
                    decay: get_f32(map, s, &k("decay")).clamp(0.01, 10.0),
                    sustain: get_f32(map, s, &k("sustain")).clamp(0.0, 1.0),
                }
            };
            let p = crate::fm4::Fm4Params {
                algorithm: (get_f32(map, s, "algorithm").round().clamp(1.0, 8.0) as u8) - 1,
                ops: [op(1), op(2), op(3), op(4)],
                feedback: get_f32(map, s, "feedback").clamp(0.0, 1.0),
                release: get_f32(map, s, "release").clamp(0.01, 8.0),
                vel_bright: get_f32(map, s, "vel_bright").clamp(0.0, 1.0),
                gain: db_to_amp(get_f32(map, s, "gain_db").clamp(-24.0, 6.0)),
                mods: bake_mods(map, s, &crate::fm4::MOD_DEST_NAMES),
            };
            (InstrumentKind::Fm4, InstrumentParams::Fm4(p))
        }
        "additive" => {
            let s = ADDITIVE_SPECS;
            let p = crate::additive::AdditiveParams {
                partials: get_f32(map, s, "partials").round().clamp(8.0, 64.0) as u8,
                tilt: get_f32(map, s, "tilt").clamp(TILT_RANGE.0, TILT_RANGE.1),
                odd_even: get_f32(map, s, "odd_even").clamp(-1.0, 1.0),
                formant_hz: get_f32(map, s, "formant_hz")
                    .clamp(FORMANT_HZ_RANGE.0, FORMANT_HZ_RANGE.1),
                formant_db: get_f32(map, s, "formant_db").clamp(0.0, 24.0),
                formant_width: get_f32(map, s, "formant_width").clamp(0.1, 2.0),
                damping: get_f32(map, s, "damping").clamp(0.0, 1.0),
                inharmonic: get_f32(map, s, "inharmonic").clamp(0.0, 1.0),
                wobble: get_f32(map, s, "wobble").clamp(0.0, 1.0),
                attack: get_f32(map, s, "attack").clamp(0.001, 10.0),
                decay: get_f32(map, s, "decay").clamp(0.01, 10.0),
                sustain: get_f32(map, s, "sustain").clamp(0.0, 1.0),
                release: get_f32(map, s, "release").clamp(0.01, 10.0),
                gain: db_to_amp(get_f32(map, s, "gain_db").clamp(-24.0, 6.0)),
                edits: crate::additive::PartialEdits::parse(get_enum(map, s, "partial_edits")),
                mods: bake_mods(map, s, &crate::additive::MOD_DEST_NAMES),
            };
            (InstrumentKind::Additive, InstrumentParams::Additive(p))
        }
        "granular" => (
            InstrumentKind::Granular,
            InstrumentParams::Granular(bake_granular(map, None)),
        ),
        "wavetable" => {
            // テーブルは初回だけここ(UI スレッド)で作る
            crate::wavetable::ensure_tables();
            let s = WAVETABLE_SPECS;
            let table = get_enum(map, s, "table");
            let p = WavetableParams {
                table: crate::wavetable::TABLE_NAMES
                    .iter()
                    .position(|n| *n == table)
                    .unwrap_or(0) as u8,
                position: get_f32(map, s, "position").clamp(0.0, 1.0),
                pos_env: get_f32(map, s, "pos_env").clamp(-1.0, 1.0),
                pos_decay: get_f32(map, s, "pos_decay").clamp(0.005, 4.0),
                lfo_rate: get_f32(map, s, "lfo_rate").clamp(0.05, 16.0),
                lfo_depth: get_f32(map, s, "lfo_depth").clamp(0.0, 1.0),
                unison: get_f32(map, s, "unison").round().clamp(1.0, 7.0) as u8,
                detune_cents: get_f32(map, s, "detune").clamp(0.0, 60.0),
                cutoff: get_f32(map, s, "cutoff").clamp(40.0, 20000.0),
                resonance: get_f32(map, s, "resonance").clamp(0.0, 0.95),
                attack: get_f32(map, s, "attack").clamp(0.001, 4.0),
                decay: get_f32(map, s, "decay").clamp(0.01, 6.0),
                sustain: get_f32(map, s, "sustain").clamp(0.0, 1.0),
                release: get_f32(map, s, "release").clamp(0.01, 8.0),
                gain: db_to_amp(get_f32(map, s, "gain_db").clamp(-24.0, 6.0)),
                filter_env: get_f32(map, s, "filter_env").clamp(0.0, 1.0),
                tone: bake_tone(map, s, &crate::tone::WAVETABLE_MOD_DEST_NAMES),
                // 音声から作ったテーブル(table が素材の ID)はエンジンが素材から作って入れる
                user: None,
                warp: crate::wavetable::WARP_NAMES
                    .iter()
                    .position(|n| *n == get_enum(map, s, "warp"))
                    .unwrap_or(0) as u8,
                warp_amount: get_f32(map, s, "warp_amount").clamp(0.0, 1.0),
            };
            (InstrumentKind::Wavetable, InstrumentParams::Wavetable(p))
        }
        "drum" => {
            let s = DRUM_SPECS;
            let p = DrumParams {
                gain: db_to_amp(get_f32(map, s, "gain_db")),
                decay: get_f32(map, s, "decay").clamp(0.25, 4.0),
                tone: get_f32(map, s, "tone").clamp(0.0, 1.0),
                tune: get_f32(map, s, "tune").clamp(-12.0, 12.0),
                kit: crate::drum::DrumKit::parse(get_enum(map, s, "kit")),
                kick_tune: get_f32(map, s, "kick_tune").clamp(-12.0, 12.0),
                kick_decay: get_f32(map, s, "kick_decay").clamp(0.25, 4.0),
                kick_punch: get_f32(map, s, "kick_punch").clamp(0.0, 1.0),
                snare_tune: get_f32(map, s, "snare_tune").clamp(-12.0, 12.0),
                snare_snappy: get_f32(map, s, "snare_snappy").clamp(0.0, 1.0),
                hat_decay: get_f32(map, s, "hat_decay").clamp(0.25, 4.0),
            };
            (InstrumentKind::Drum, InstrumentParams::Drum(p))
        }
        _ => {
            let s = SUBTRACTIVE_SPECS;
            let p = SubtractiveParams {
                waveform: Waveform::parse(get_enum(map, s, "waveform")),
                cutoff: get_f32(map, s, "cutoff").clamp(40.0, 12000.0),
                resonance: get_f32(map, s, "resonance").clamp(0.0, 0.95),
                attack: get_f32(map, s, "attack").clamp(0.001, 10.0),
                decay: get_f32(map, s, "decay").clamp(0.01, 3.0),
                sustain: get_f32(map, s, "sustain").clamp(0.0, 1.0),
                release: get_f32(map, s, "release").clamp(0.01, 4.0),
                filter_env: get_f32(map, s, "filter_env").clamp(0.0, 1.0),
                unison: get_f32(map, s, "unison").clamp(1.0, 7.0) as u8,
                detune_cents: get_f32(map, s, "detune").clamp(0.0, 60.0),
                sub: get_f32(map, s, "sub").clamp(0.0, 1.0),
                noise: get_f32(map, s, "noise").clamp(0.0, 1.0),
                noise_color: crate::NoiseColor::parse(get_enum(map, s, "noise_color")),
                osc_level: get_f32(map, s, "osc_level").clamp(0.0, 1.0),
                crackle: get_f32(map, s, "crackle").clamp(0.0, 1.0),
                gain: db_to_amp(get_f32(map, s, "gain_db").clamp(-24.0, 6.0)),
                pulse_width: get_f32(map, s, "pulse_width").clamp(0.05, 0.95),
                osc2_level: get_f32(map, s, "osc2_level").clamp(0.0, 1.0),
                osc2_waveform: Waveform::parse(get_enum(map, s, "osc2_waveform")),
                osc2_semi: get_f32(map, s, "osc2_semi").clamp(-24.0, 24.0),
                osc2_detune: get_f32(map, s, "osc2_detune").clamp(-50.0, 50.0),
                osc2_sync: get_bool(map, s, "osc2_sync"),
                tone: bake_tone(map, s, &crate::tone::MOD_DEST_NAMES),
            };
            (
                InstrumentKind::Subtractive,
                InstrumentParams::Subtractive(p),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bake_defaults_when_no_device() {
        let (kind, params) = bake_instrument(None);
        assert_eq!(kind, InstrumentKind::Subtractive);
        let InstrumentParams::Subtractive(p) = params else {
            panic!("expected subtractive");
        };
        assert_eq!(p.waveform, Waveform::Saw);
        assert!((p.cutoff - 8000.0).abs() < 1e-3);
    }

    #[test]
    fn bake_overrides_and_clamps() {
        let mut device = Device::builtin("subtractive");
        device.params.insert("cutoff".into(), 500.0.into());
        device.params.insert("waveform".into(), "square".into());
        device.params.insert("resonance".into(), 99.0.into()); // clamp される
        let (_, params) = bake_instrument(Some(&device));
        let InstrumentParams::Subtractive(p) = params else {
            panic!()
        };
        assert_eq!(p.waveform, Waveform::Square);
        assert!((p.cutoff - 500.0).abs() < 1e-3);
        assert!(p.resonance <= 0.95);
    }

    #[test]
    fn bake_drum_and_unknown_falls_back() {
        let (kind, _) = bake_instrument(Some(&Device::builtin("drum")));
        assert_eq!(kind, InstrumentKind::Drum);
        let (kind, _) = bake_instrument(Some(&Device::builtin("no_such_synth")));
        assert_eq!(kind, InstrumentKind::Subtractive);
    }

    #[test]
    fn set_continuous_converts_and_clamps() {
        let mut p = InstrumentParams::default();
        assert!(p.set_continuous("cutoff", 500.0));
        assert!(p.set_continuous("gain_db", -6.0));
        assert!(p.set_continuous("resonance", 5.0)); // clamp される
        assert!(!p.set_continuous("waveform", 1.0)); // 連続でないものは no-op
        assert!(!p.set_continuous("no_such", 1.0));
        let InstrumentParams::Subtractive(s) = p else {
            panic!("expected subtractive");
        };
        assert!((s.cutoff - 500.0).abs() < 1e-3);
        assert!((s.gain - db_to_amp(-6.0)).abs() < 1e-6);
        assert!(s.resonance <= 0.95);
    }

    #[test]
    fn catalog_names_resolve() {
        for info in instrument_catalog() {
            assert!(instrument_params(info.name).is_some());
            assert!(!info.params.is_empty());
        }
    }
}
