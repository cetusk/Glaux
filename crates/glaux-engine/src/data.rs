//! `Project` からエンジン用の再生データを組み立てる。
//!
//! - **UI(非オーディオ)スレッドで**構築し、`ArcSwap` でオーディオスレッドに渡す。
//!   オーディオスレッドはこのデータを読むだけで、一切アロケーションしない。
//! - ノートは絶対サンプル位置に展開してソート済み。テンポは構築時に焼き込む
//!   (テンポ変更があればデータごと作り直す)。再生位置はサンプルで保持するが、
//!   テンポ区間表([`TempoSeg`])も焼き込んであり、レンダラは差し替え時に
//!   音楽的位置(tick)を保ったままサンプル位置を換算し直す。

use crate::note_key::TrackNotesKey;
use glaux_core::{AssetId, ClipContent, Curve, Effect, ParamPath, Project, Tick};
use glaux_dsp::{EffectParams, InstrumentParams, SampleData};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// エフェクト状態プールのスロット数(エンジン起動時に固定確保)。
/// これを超えたエフェクトは無視される(構築時に警告)。
pub const MAX_EFFECT_SLOTS: usize = 64;
/// エフェクト・ミックス処理の対象になる最大トラック数。
/// 超過分のトラックはエフェクトなしで直接マスターへ送られる。
pub const MAX_TRACKS: usize = 64;

/// 焼き込み済みエフェクト + 状態プールのスロット番号。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BakedEffect {
    /// CLAP エフェクトは `EffectParams::External`
    pub params: EffectParams,
    pub slot: u32,
    /// CLAP エフェクト: プラグインの (スロット, 世代)。ブロック単位で処理する
    pub plugin: Option<(u32, u64)>,
    /// プラグインの外部サイドチェインに送るトラックの添字(`source`)。内蔵エフェクトは `params` が持つ
    pub plugin_key: Option<u32>,
}

impl BakedEffect {
    /// 音をキーに使うトラックの添字(サイドチェイン。内蔵エフェクトとプラグインの両方)
    #[inline]
    pub fn key_source(&self) -> Option<u32> {
        self.plugin_key.or_else(|| self.params.key_source())
    }
}

/// 1 本のトラック(かマスター)の中で、つながりの順にエフェクトを通すための段取り。
/// `effects[i]` に入る音と出口に入る音を、(元, 量(リニア))の並びで持つ。元 0 = 入力、k + 1 = `effects[k]` の出力。
/// バイパス中・用意できていないエフェクトは素通しとして前後に畳み込み済み
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FxGraphPlan {
    pub inputs: Vec<Vec<(u16, f32)>>,
    pub output: Vec<(u16, f32)>,
}

/// つながりを処理できるエフェクトの最大数(1 トラック分。超えた分は素通し)
pub const MAX_GRAPH_NODES: usize = 32;

/// サンプル位置に焼き込んだオートメーション点。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AutoPoint {
    pub sample: u64,
    pub value: f32,
    pub curve: Curve,
}

/// 1 ノート分の再生イベント。サンプル位置は曲頭からの絶対値。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NoteEvent {
    pub start: u64,
    pub end: u64,
    /// 周波数(Hz)。ピッチから変換済み
    pub freq: f32,
    /// MIDI ノート番号(ドラムシンセの音色選択に使う)
    pub pitch: u8,
    /// ベロシティ由来の振幅 0.0..=1.0
    pub amp: f32,
    /// `PlaybackData::tracks` への添字
    pub track: u32,
    /// 奏法(パームミュート等)。ボイス起動時に音色へ反映する
    pub articulation: glaux_core::Articulation,
    /// ノートの表情(`PlaybackData::exprs` の添字。無ければ [`NO_EXPR`])。
    /// 引くときは [`PlaybackData::expr`]
    pub expr: u32,
    /// レガートのつなぎ: 鳴り始めをこのサンプル数かけて立ち上げる(0 = そのまま)
    pub fade_in: u32,
    /// レガートのつなぎ: end で離さずにこのサンプル数かけて消す(0 = 通常のリリース)。
    /// CLAP 音源へは end + fade_out で離す(次の音と重ねて送り、プラグインのレガートを効かせる)
    pub fade_out: u32,
    /// ノート個別のポルタメントの滑る時間(秒。0 ならトラックの設定)
    pub glide: f32,
    /// レガート・ポルタメント: 同じトラックで先に離された音の余韻を、このサンプル数で消す(0 = 消さない)。
    /// 押さえたままの音(和音の伴奏など)には触れない
    pub choke: u32,
    /// レガート・ポルタメントでつながった直前の音の音程(つながっていなければ [`NO_LEGATO`])。
    /// シンセ系の音源は、その音の声のまま次の高さへ移る(発音し直さない)
    pub legato_prev: u8,
    /// SF2/SFZ のゾーン選び: 下位 16 ビット = 同じトラック・同じ音高の何回目か(ラウンドロビン)、
    /// 上位 16 ビット = ノートごとに決まった乱数
    pub variant: u32,
}

/// 表情を持たないノートの `NoteEvent::expr`
pub const NO_EXPR: u32 = u32::MAX;

/// レガートでつながっていないノートの `NoteEvent::legato_prev`
pub const NO_LEGATO: u8 = u8::MAX;

/// ノートの表情(ピッチカーブ・ビブラート・音量と明るさの曲線)。1 つで約 500 バイトあり、
/// ほとんどのノートは持たないので、イベントの外に置いて添字で引く(イベントを小さく保つ)
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NoteExpr {
    /// 連続ピッチカーブ(ノート先頭からのサンプル数, セント)。空なら無し
    pub curve: glaux_dsp::PitchCurve,
    /// ノートのビブラート(サンプル単位。深さ 0 なら無し。あれば奏法のビブラートの代わり)
    pub vibrato: glaux_dsp::VibratoSpec,
    /// ノートの音量・明るさの曲線(サンプル単位。空なら無し)
    pub shape: glaux_dsp::NoteShape,
}

impl NoteExpr {
    /// 何もしない表情
    pub const NONE: NoteExpr = NoteExpr {
        curve: glaux_dsp::PitchCurve::EMPTY,
        vibrato: glaux_dsp::VibratoSpec::NONE,
        shape: glaux_dsp::NoteShape::NONE,
    };

    fn is_none(&self) -> bool {
        self.curve.is_empty() && !self.vibrato.is_active() && !self.shape.is_active()
    }
}

static EMPTY_EXPR: NoteExpr = NoteExpr::NONE;

/// トラックごとのつなぎの設定(秒)。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LegatoSettings {
    /// つなぎ目の長さ
    pub xfade: f64,
    /// ポルタメントで滑る時間
    pub glide: f64,
}

impl Default for LegatoSettings {
    fn default() -> Self {
        LegatoSettings {
            xfade: LEGATO_XFADE_SEC,
            glide: PORTAMENTO_SEC,
        }
    }
}

/// レガートのつなぎ目の長さの既定(秒)。前の音が消え、次の音が立ち上がる
pub const LEGATO_XFADE_SEC: f64 = 0.03;
/// レガートでつなぐ直前の音を探す範囲(前の音の終わりから、この秒数までの隙間なら「つながっている」)
pub const LEGATO_GAP_SEC: f64 = 0.3;
/// 直前の音が無いポルタメント(フレーズの頭)は、この半音数だけ下から滑り込む
pub const PORTAMENTO_SCOOP_SEMITONES: f32 = 2.0;
/// ポルタメントで滑る時間の既定(秒。音がそれより短ければ音の終わりまでかけて滑る)
pub const PORTAMENTO_SEC: f64 = 0.15;

/// レガート・ポルタメントのノートを同じトラックの直前の音とつなぐ(`events` は開始順)。
/// 直前の音 = そのノートより前に始まり、終わりが開始の手前 `LEGATO_GAP_SEC` 以内(または次の音の
/// 前半に少し重なるまで)のもののうち、最も後に始まったもの(同時なら音程の近いもの)。
/// 次の音より長く鳴り続ける音(押さえたままの伴奏)はつながない。前の音はつなぎ目で消え、次の音は立ち上がりを消す。
/// ポルタメントはさらに前の音の高さから滑らせる(ノートに自前のピッチカーブがあればそちらを優先)。
/// 直前の音が無いポルタメントは全音下から滑り込む(レガートは直前の音が無ければ普通に鳴る)。
/// `settings(track)` がそのトラックのつなぎの設定、None のトラック(ドラム)はつながない。
/// 滑る時間はノート個別の `glide` があればそちらを使う。
pub fn link_legato(
    events: &mut [NoteEvent],
    exprs: &mut Vec<NoteExpr>,
    sample_rate: f64,
    settings: &dyn Fn(u32) -> Option<LegatoSettings>,
) {
    use glaux_core::Articulation as A;
    if !events
        .iter()
        .any(|e| matches!(e.articulation, A::Legato | A::Portamento))
    {
        return;
    }
    let gap = (LEGATO_GAP_SEC * sample_rate) as u64;
    let mut by_track: std::collections::HashMap<u32, Vec<usize>> = Default::default();
    for (i, e) in events.iter().enumerate() {
        by_track.entry(e.track).or_default().push(i);
    }
    for (track, idx) in by_track {
        let Some(set) = settings(track) else {
            continue;
        };
        let xf = ((set.xfade * sample_rate) as u64).max(1);
        for (k, &i) in idx.iter().enumerate() {
            let e = events[i];
            if !matches!(e.articulation, A::Legato | A::Portamento) {
                continue;
            }
            let mut prev: Option<usize> = None;
            for &j in idx[..k].iter().rev() {
                let p = &events[j];
                // 開始順に並んでいるので、十分前(1 分以上)まで遡ったら打ち切る
                // (下の「つながない音」の判定より前に見ないと、遠い過去の音で打ち切りに届かず O(n²) になる)
                if e.start.saturating_sub(p.start) > (60.0 * sample_rate) as u64 {
                    break;
                }
                // 直前の音 = 開始の手前 gap 以内に終わる音か、少しだけ重なって終わる音(次の音の半分まで)。
                // それより長く鳴り続ける音(押さえたままの伴奏など)はつながない
                let overlap_limit = e.start + (e.end - e.start) / 2;
                if p.start >= e.start || p.end + gap < e.start || p.end > overlap_limit {
                    continue;
                }
                prev = match prev {
                    None => Some(j),
                    Some(q) => {
                        let pq = &events[q];
                        let closer = (p.pitch as i32 - e.pitch as i32).abs()
                            < (pq.pitch as i32 - e.pitch as i32).abs();
                        if p.start > pq.start || (p.start == pq.start && closer) {
                            Some(j)
                        } else {
                            Some(q)
                        }
                    }
                };
            }
            // 滑り始めの高さ: 直前の音があればその音程、無ければ(フレーズの頭のポルタメント)全音下から
            let from_pitch = match prev {
                Some(j) => {
                    // 前の音はつなぎ目から消え始め、次の音の立ち上がりと同じ長さで入れ替わる
                    // (CLAP 音源へは fade_out の分だけ離すのを遅らせ、重ねて送る)
                    events[j].end = e.start;
                    events[j].fade_out = xf as u32;
                    events[i].fade_in = xf as u32;
                    events[i].legato_prev = events[j].pitch;
                    Some(events[j].pitch as f32)
                }
                None if e.articulation == A::Portamento => {
                    Some(e.pitch as f32 - PORTAMENTO_SCOOP_SEMITONES)
                }
                None => None,
            };
            let Some(from_pitch) = from_pitch else {
                continue;
            };
            // 先に離された音の余韻(リリースの長いパッド・弦など)がつながった音に重ならないよう消す
            events[i].choke = xf as u32;
            let has_curve = exprs
                .get(e.expr as usize)
                .is_some_and(|x| !x.curve.is_empty());
            if e.articulation == A::Portamento && !has_curve && from_pitch != e.pitch as f32 {
                let secs = if e.glide > 0.0 {
                    e.glide as f64
                } else {
                    set.glide
                };
                let glide = ((secs * sample_rate) as u64).min(e.end - e.start).max(1) as f32;
                let cents = (from_pitch - e.pitch as f32) * 100.0;
                // 減速しながら到達する形(前半で 7 割進む)
                let curve = glaux_dsp::PitchCurve::from_points(&[
                    (0.0, cents),
                    (glide * 0.4, cents * 0.3),
                    (glide, 0.0),
                ]);
                match exprs.get_mut(e.expr as usize) {
                    Some(x) => x.curve = curve,
                    None => {
                        events[i].expr = exprs.len() as u32;
                        exprs.push(NoteExpr {
                            curve,
                            ..NoteExpr::NONE
                        });
                    }
                }
            }
        }
    }
}

/// 音声クリップ 1 つ分の再生イベント。サンプル位置は曲頭からの絶対値。
#[derive(Clone, Debug)]
pub struct AudioEvent {
    pub start: u64,
    pub end: u64,
    /// `PlaybackData::tracks` への添字
    pub track: u32,
    /// モノラル化済みの波形(ネイティブレート)
    pub data: Arc<SampleData>,
    /// 波形内の再生開始位置(ネイティブレートのフレーム)。負なら、波形の頭に届くまで無音
    pub offset: f64,
    /// 1 出力サンプルあたりの進み(ネイティブレート / エンジンレート)
    pub rate: f64,
    /// リニアゲイン(clip.gain_db 由来)
    pub gain: f32,
    /// フェードイン / アウト(出力サンプル数)
    pub fade_in: u64,
    pub fade_out: u64,
    /// フェードの曲線
    pub fade_in_curve: glaux_core::FadeCurve,
    pub fade_out_curve: glaux_core::FadeCurve,
}

impl PartialEq for AudioEvent {
    fn eq(&self, other: &Self) -> bool {
        self.start == other.start
            && self.end == other.end
            && self.track == other.track
            && Arc::ptr_eq(&self.data, &other.data)
            && self.offset == other.offset
    }
}

/// トラックのミックス設定(音量・パン・mute/solo を反映済み)。
#[derive(Clone, Debug, PartialEq)]
pub struct TrackMix {
    pub gain_l: f32,
    pub gain_r: f32,
    /// mute / solo 判定の結果。false なら発音しない(`key_only` なら発音だけする)
    pub audible: bool,
    /// ソロで外れたが、ほかのトラックのサイドチェイン(sidechain・dynamic_eq・vocoder・gate・プラグインの source)の元なので、
    /// 発音してキーとしてだけ使う(ミックス・センド・エフェクトには入れない)。ソロにしてもダッキングが残る
    pub key_only: bool,
    /// 静的な音量(リニア)とパン。オートメーションと組み合わせるときに使う
    pub base_amp: f32,
    pub base_pan: f32,
    /// track/volume_db のオートメーション(dB 値)。空ならフェーダー値を使う。
    /// レーンがあるときは**フェーダーより優先**(一般的な DAW と同じ)
    pub vol_db_auto: Vec<AutoPoint>,
    /// track/pan のオートメーション(-1..1)。空ならフェーダー値を使う
    pub pan_auto: Vec<AutoPoint>,
    /// track/cc1(モジュレーション)と track/cc11(エクスプレッション)のオートメーション(0〜1)。
    /// プラグインには MIDI の CC として送り、内蔵の音源ではビブラートと音量(SFZ に割り当てがあればその動き)になる
    pub cc_auto: [Vec<AutoPoint>; 2],
    /// device/<param> のオートメーション(raw 値)。ブロックレートで
    /// `InstrumentParams::set_continuous` に流し込む(フィルタスイープ等)
    pub device_auto: Vec<(String, Vec<AutoPoint>)>,
    /// fx/<id>/<param> のオートメーション(エフェクトの状態スロット, パラメータ名, 点列)。
    /// ブロックレートで `EffectParams::set_continuous` に流し込む
    pub fx_auto: Vec<(u32, String, Vec<AutoPoint>)>,
    /// 焼き込み済みの楽器パラメータ(glaux-dsp)
    pub instrument: InstrumentParams,
    /// 重ねる音源(焼き込み済み。本体と同じノートで範囲に合うものが鳴る)
    pub layers: Vec<LayerMix>,
    /// エフェクトチェーン(鳴るものだけ・焼き込み済み・処理の順)。楽器 → チェーン → 音量/パン の順
    pub effects: Vec<BakedEffect>,
    /// エフェクトのつながりに分岐・合流・線の音量があるとき。`None` なら `effects` を順に通す
    pub fx_graph: Option<FxGraphPlan>,
    /// CLAP プラグインで鳴らすトラック: (スロット, 世代)。内蔵楽器の代わりにプラグインへ
    /// ノートを送り、その出力(ステレオ)をエフェクト → 音量/パンに通す
    pub plugin: Option<(u32, u64)>,
    /// CLAP プラグインのパラメータのオートメーション(`device/clap:<id>`、プラグインの単位)
    pub plugin_auto: Vec<(u32, Vec<AutoPoint>)>,
    /// CLAP のつまみ(音源・エフェクト)の変調
    pub plugin_mods: Vec<PluginMod>,
    /// バス(リターン)トラック: 自分の音は持たず、センドで受けた音をチェーン → 音量/パンに通す
    pub is_bus: bool,
    /// センド(送り先のバスの添字・量(リニア)・フェーダー前か)。バスからほかのバスへも送れる
    pub sends: Vec<SendMix>,
    /// 出力先のバス(グループ)の添字。`None` ならマスター
    pub output: Option<u32>,
    /// ステレオの素材(音声クリップ)を含む: パンは左右バランスとして掛ける
    pub stereo: bool,
    /// トラックの識別子(トラック ID と楽器の種類のハッシュ)。再生中にデータを差し替えたとき、
    /// 並びが変わっても同じトラックを見つけるのに使う
    pub ident: u64,
    /// 発音内容(このトラックのノートイベントと楽器の種類)のハッシュ。差し替えの前後で同じなら、
    /// 鳴っている音を切らずにそのまま鳴らし続ける
    pub content: u64,
}

impl TrackMix {
    /// 発音するか(聞こえるか、サイドチェインのキーとしてだけ鳴らす)
    #[inline]
    pub fn plays(&self) -> bool {
        self.audible || self.key_only
    }

    /// CC1(`i` = 0)/ CC11(`i` = 1)のオートメーションを、音源の割り当て(SFZ)で鳴らすか
    #[inline]
    pub fn cc_in_instrument(&self, i: usize) -> bool {
        !self.cc_auto[i].is_empty() && self.instrument.uses_cc(i)
    }

    /// 鳴っている途中で音源のつまみが動くか(レンダラは値を当てた写しを読む)
    #[inline]
    pub fn moves_instrument(&self) -> bool {
        !self.device_auto.is_empty() || self.cc_in_instrument(0) || self.cc_in_instrument(1)
    }

    /// CC11 を自分の割り当てで鳴らす音源と、共通の音量で鳴らす音源が、本体と層で混ざっているか。
    /// 混ざっていれば、共通の音量はトラックの合算ではなく、割り当てを持たない声にだけ掛ける
    #[inline]
    pub fn splits_expression(&self) -> bool {
        !self.cc_auto[1].is_empty() && self.plugin.is_none() && {
            let body = self.instrument.uses_cc(1);
            self.layers.iter().any(|l| l.instrument.uses_cc(1) != body)
        }
    }
}

/// 焼き込み済みの層(重ねる音源)。
#[derive(Clone, Debug, PartialEq)]
pub struct LayerMix {
    pub instrument: InstrumentParams,
    /// 層の出口の中央成分と左右差成分の倍率(音量とパンから)
    pub mid: f32,
    pub side: f32,
    pub transpose: i8,
    pub key: (u8, u8),
    pub vel: (u8, u8),
}

impl LayerMix {
    pub fn plays(&self, pitch: u8, vel: u8) -> bool {
        (self.key.0..=self.key.1).contains(&pitch) && (self.vel.0..=self.vel.1).contains(&vel)
    }
}

/// 焼き込み済みのセンド。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SendMix {
    /// `PlaybackData::tracks` への添字(バス)
    pub target: u32,
    pub amp: f32,
    pub pre_fader: bool,
}

/// テンポ区間(サンプル位置 ⇔ tick の相互変換用)。`sample` 昇順。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TempoSeg {
    pub sample: u64,
    pub tick: u64,
    pub samples_per_tick: f64,
}

/// オーディオスレッドが読む再生データ一式。イミュータブル。
#[derive(Clone, Debug, Default)]
pub struct PlaybackData {
    /// `start` 昇順。ノートに関わらない作り直しでは前のものを共有する([`NoteCache`])
    pub events: Arc<Vec<NoteEvent>>,
    /// ノートの表情(`NoteEvent::expr` で引く)
    pub exprs: Arc<Vec<NoteExpr>>,
    /// 音声クリップ。`start` 昇順
    pub audio_events: Vec<AudioEvent>,
    pub tracks: Vec<TrackMix>,
    /// マスターバスのエフェクトチェーン
    pub master_effects: Vec<BakedEffect>,
    /// マスターのエフェクトのつながり(分岐・合流があるとき)
    pub master_fx_graph: Option<FxGraphPlan>,
    pub master_amp: f32,
    /// マスター音量のオートメーション(dB)。空ならフェーダー値(`master_amp`)
    pub master_vol_auto: Vec<AutoPoint>,
    /// マスターのエフェクトのオートメーション(スロット, パラメータ名, 点列)
    pub master_fx_auto: Vec<(u32, String, Vec<AutoPoint>)>,
    /// 最後のノートが終わるサンプル位置(自動停止に使う)
    pub end_sample: u64,
    pub sample_rate: f64,
    /// テンポマップの焼き込み。データ差し替え時に「音楽的位置(tick)」を
    /// 保ったままサンプル位置を換算し直すために使う(空なら換算しない)
    pub tempo: Vec<TempoSeg>,
    /// 拍子イベント(tick, 分子, 分母)。メトロノームの拍・小節頭の判定に使う
    pub sigs: Vec<(u64, u8, u8)>,
    /// 畳み込みリバーブの本体(`EffectParams::Convolution` の `index` で引く)。
    /// 同じ IR なら作り直しの間で使い回す(響きが途切れない)
    pub conv: Vec<Arc<glaux_dsp::convolver::ConvEngine>>,
    /// トラックを処理する順(`tracks` の添字。先頭 [`MAX_TRACKS`] 本)。送る側を受ける側より先に並べる。
    /// 空なら「通常のトラック → バス」の順(手で組んだテスト用のデータ)
    pub order: Vec<u32>,
    /// 参考曲の音(`start` 昇順)。曲の音には混ぜず、聴き比べ([`crate::render::RefMode`])のときだけ鳴る。
    /// 書き出し・解析は聴き比べをしないので入らない。マスターのエフェクトも通さない
    pub reference: Vec<RefClip>,
    /// ゲインリダクションを測れるエフェクト(コンプ・サイドチェイン・リミッター・ゲート)の、スロットと ID。
    /// 画面が値([`crate::render::FxReductions`])をエフェクトに対応付けるのに使う(オーディオスレッドは読まない)
    pub gr_effects: Vec<(u32, glaux_core::FxId)>,
}

/// 参考曲のトラックの音声クリップ 1 つ
#[derive(Clone, Debug)]
pub struct RefClip {
    pub start: u64,
    pub end: u64,
    pub data: Arc<SampleData>,
    /// 素材の読み始め(素材のサンプル)。負なら、素材の頭に届くまで無音
    pub offset: f64,
    /// 素材のサンプルレート ÷ 再生のサンプルレート
    pub rate: f64,
    pub gain: f32,
}

impl RefClip {
    /// 位置 `pos` の左右の値(範囲の外は無音)
    #[inline]
    pub fn frame(&self, pos: u64) -> (f32, f32) {
        if pos < self.start || pos >= self.end {
            return (0.0, 0.0);
        }
        let x = self.offset + (pos - self.start) as f64 * self.rate;
        if x < 0.0 {
            return (0.0, 0.0);
        }
        let i = x as usize;
        let t = (x - i as f64) as f32;
        let m = &self.data.frames;
        if i + 1 >= m.len() {
            return (0.0, 0.0);
        }
        let mid = m[i] + (m[i + 1] - m[i]) * t;
        let side = self
            .data
            .side
            .as_ref()
            .map_or(0.0, |s| s[i] + (s[i + 1] - s[i]) * t);
        ((mid + side) * self.gain, (mid - side) * self.gain)
    }
}

/// 畳み込みリバーブの本体の使い回し(エフェクト ID → (条件のハッシュ, 本体))。
/// 再生エンジンの bank では同じ本体を作り直しの間で使い回す(響きが途切れない)。
/// 複製(書き出し・解析用)では、渡すたびに IR のスペクトルだけ共有した状態がまっさらな本体を作る
/// (同じ本体を 2 つのレンダラが同時に回さないように。IR の FFT はやり直さない)
#[derive(Default)]
pub struct ConvCache {
    #[allow(clippy::type_complexity)]
    map: std::sync::Mutex<HashMap<glaux_core::FxId, (u64, Arc<glaux_dsp::convolver::ConvEngine>)>>,
    fresh: bool,
}

impl Clone for ConvCache {
    fn clone(&self) -> Self {
        let map = self.map.lock().unwrap_or_else(|p| p.into_inner());
        ConvCache {
            map: std::sync::Mutex::new(map.clone()),
            fresh: true,
        }
    }
}

impl ConvCache {
    /// 曲にもう無い(消された・別の種類になった)エフェクトの本体を捨てる(1 つで最大 9MB ほどになる)。
    /// 鳴っている本体は再生データも持っているので、ここで捨ててもオーディオスレッドでは解放されない。
    /// バイパス中のものは残す(戻したときに IR の FFT をやり直さない)
    fn retain_used(&mut self, project: &Project) {
        let used: std::collections::HashSet<&glaux_core::FxId> = project
            .tracks
            .iter()
            .flat_map(|t| t.effects.iter())
            .chain(project.master.effects.iter())
            .filter(|e| is_convolution(e))
            .map(|e| &e.id)
            .collect();
        self.map
            .get_mut()
            .unwrap_or_else(|p| p.into_inner())
            .retain(|id, _| used.contains(id));
    }
}

/// 畳み込みリバーブか
fn is_convolution(e: &Effect) -> bool {
    matches!(&e.source, glaux_core::PluginSource::Builtin { name } if name == "convolution")
}

/// 焼き込みの間に作る畳み込みリバーブの本体
struct ConvBuild<'a> {
    bank: &'a SampleBank,
    out: std::cell::RefCell<Vec<Arc<glaux_dsp::convolver::ConvEngine>>>,
}

impl ConvBuild<'_> {
    /// エフェクトの畳み込みの本体を用意して番号を返す(IR が無ければ None)
    fn engine(&self, e: &Effect, sample_rate: f32) -> Option<glaux_dsp::ConvParams> {
        let Some(glaux_core::ParamValue::Enum(ir)) = e.params.get("ir") else {
            return None;
        };
        let asset = glaux_core::AssetId::parse(ir).ok()?;
        let data = self.bank.get(&asset)?;
        let length = glaux_dsp::convolution_length(&e.params);
        let key = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            ir.hash(&mut h);
            length.to_bits().hash(&mut h);
            sample_rate.to_bits().hash(&mut h);
            h.finish()
        };
        let mut cache = self.bank.conv.map.lock().unwrap_or_else(|p| p.into_inner());
        let eng = match cache.get(&e.id) {
            Some((k, eng)) if *k == key && self.bank.conv.fresh => Arc::new(eng.fresh()),
            Some((k, eng)) if *k == key => eng.clone(),
            _ => {
                let (l, r) = data.left_right();
                let eng = Arc::new(glaux_dsp::convolver::ConvEngine::new(
                    &l,
                    &r,
                    data.sample_rate,
                    sample_rate,
                    length,
                ));
                cache.insert(e.id.clone(), (key, eng.clone()));
                eng
            }
        };
        let mut out = self.out.borrow_mut();
        let latency = eng.latency();
        out.push(eng);
        Some(glaux_dsp::ConvParams::from_map(
            &e.params,
            (out.len() - 1) as u32,
            latency,
        ))
    }
}

/// メトロノームの次のクリック。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Beat {
    pub sample: u64,
    pub downbeat: bool,
}

impl PlaybackData {
    /// ノートの表情(持たないノートは何もしない表情)
    pub fn expr(&self, e: &NoteEvent) -> &NoteExpr {
        self.exprs.get(e.expr as usize).unwrap_or(&EMPTY_EXPR)
    }

    /// `sample` での 1 拍(4 分音符)の秒数。テンポが無ければ None
    pub fn secs_per_beat(&self, sample: u64) -> Option<f64> {
        let idx = self.tempo.partition_point(|s| s.sample <= sample);
        let seg = idx.checked_sub(1).and_then(|i| self.tempo.get(i))?;
        Some(seg.samples_per_tick * glaux_core::PPQ as f64 / self.sample_rate.max(1.0))
    }

    /// サンプル位置 → tick(小数)。区分線形。
    pub fn sample_to_tick(&self, sample: u64) -> f64 {
        let idx = self.tempo.partition_point(|s| s.sample <= sample);
        let Some(seg) = idx.checked_sub(1).and_then(|i| self.tempo.get(i)) else {
            return 0.0;
        };
        seg.tick as f64 + (sample - seg.sample) as f64 / seg.samples_per_tick
    }

    /// `pos`(サンプル)での曲の進み具合(CLAP プラグインへ渡すトランスポート)。
    /// `loop_range` はループ区間(サンプル)。テンポが無ければ None
    pub fn transport_at(
        &self,
        pos: u64,
        playing: bool,
        loop_range: Option<(u64, u64)>,
    ) -> Option<glaux_clap::HostTransport> {
        let ppq = glaux_core::PPQ as f64;
        let sr = self.sample_rate;
        let idx = self.tempo.partition_point(|s| s.sample <= pos);
        let seg = idx.checked_sub(1).and_then(|i| self.tempo.get(i))?;
        let tick = seg.tick as f64 + (pos - seg.sample) as f64 / seg.samples_per_tick;
        let tempo = 60.0 * sr / (seg.samples_per_tick * ppq);
        // 小節の番号と頭: 拍子の区間ごとに小節を数える
        let mut bars = 0i64;
        let mut cur = (0u64, 4u8, 4u8);
        for (i, &(t, num, den)) in self.sigs.iter().enumerate() {
            if (t as f64) > tick {
                break;
            }
            if i > 0 {
                let len = 3840.0 * cur.1.max(1) as f64 / cur.2.max(1) as f64;
                // 拍子の表が並んでいない曲(手で書いた project.json)でも負にはみ出さない
                bars += (t.saturating_sub(cur.0) as f64 / len).ceil() as i64;
            }
            cur = (t, num, den);
        }
        let bar_len = 3840.0 * cur.1.max(1) as f64 / cur.2.max(1) as f64;
        let in_sig = ((tick - cur.0 as f64) / bar_len).floor().max(0.0);
        let bar_start_tick = cur.0 as f64 + in_sig * bar_len;
        let to_beats = |s: u64| self.sample_to_tick(s) / ppq;
        Some(glaux_clap::HostTransport {
            playing,
            tempo,
            beats: tick / ppq,
            seconds: pos as f64 / sr.max(1.0),
            numerator: cur.1.max(1) as u16,
            denominator: cur.2.max(1) as u16,
            bar_start: bar_start_tick / ppq,
            bar_number: (bars + in_sig as i64) as i32,
            loop_beats: loop_range.map(|(a, b)| (to_beats(a), to_beats(b))),
            loop_seconds: loop_range.map(|(a, b)| (a as f64 / sr, b as f64 / sr)),
            sample_rate: sr,
        })
    }

    /// `pos`(サンプル)以降で最初に来る拍。テンポ・拍子が無ければ None。
    pub fn next_beat(&self, pos: u64) -> Option<Beat> {
        if self.tempo.is_empty() {
            return None;
        }
        let tick = self.sample_to_tick(pos);
        let (sig_tick, num, den) = self
            .sigs
            .iter()
            .rev()
            .find(|(t, _, _)| (*t as f64) <= tick)
            .copied()
            .or_else(|| self.sigs.first().copied())
            .unwrap_or((0, 4, 4));
        let beat_len = (3840.0 / den.max(1) as f64).max(1.0);
        let idx = ((tick - sig_tick as f64) / beat_len).floor().max(0.0);
        // 今の拍がちょうど pos 以上なら今の拍、そうでなければ次の拍
        for k in 0..2 {
            let i = idx + k as f64;
            let beat_tick = sig_tick as f64 + i * beat_len;
            let sample = self.tick_to_sample(beat_tick);
            if sample >= pos {
                return Some(Beat {
                    sample,
                    downbeat: (i as u64).is_multiple_of(num.max(1) as u64),
                });
            }
        }
        None
    }

    /// tick(小数)→ サンプル位置。
    pub fn tick_to_sample(&self, tick: f64) -> u64 {
        let idx = self.tempo.partition_point(|s| (s.tick as f64) <= tick);
        let Some(seg) = idx.checked_sub(1).and_then(|i| self.tempo.get(i)) else {
            return 0;
        };
        seg.sample + ((tick - seg.tick as f64) * seg.samples_per_tick).round() as u64
    }
}

/// 読み込み済みサンプルの置き場(サンプラー音源用)。
/// UI(非オーディオ)スレッドで構築し、`Arc` で `PlaybackData` に焼き込む。
/// 編集のたびに WAV をデコードし直さないよう、アセット ID ごとにキャッシュする。
#[derive(Clone)]
pub struct SampleBank {
    map: HashMap<AssetId, Arc<SampleData>>,
    /// SoundFont ライブラリフォルダ(既定は `sf2::default_dir()`)
    sf2_dir: PathBuf,
    /// パース済み SoundFont(ファイル名 → フォント)
    fonts: HashMap<String, Arc<rustysynth::SoundFont>>,
    /// 使われなくなったフォントのうち最近の [`RECENT_FONTS`] 個(新しい順)。プリセットを戻したときに
    /// パースし直さない(パースだけで約 0.3 秒)。変換済みの波形は持たない
    recent_fonts: Vec<(String, Arc<rustysynth::SoundFont>)>,
    /// 構築済みゾーン列((ファイル名, bank, preset) → zones)
    multis: HashMap<(String, u16, u16), Arc<Vec<glaux_dsp::Zone>>>,
    /// フォントごとの変換済み波形(ゾーン・プリセットの間で共有する)
    waves: HashMap<String, crate::sf2::WaveCache>,
    /// SFZ ライブラリフォルダ(既定は `sfz::default_dir()`)
    sfz_dir: PathBuf,
    /// 構築済みの SFZ 楽器(ライブラリからの相対パス → zones。読めなかったものは None)
    /// (楽器, 調整つまみの上書き) → zones。読めなかったものは、その時の .sfz の更新時刻(無ければ None)を覚え、
    /// ファイルが現れた・変わったときに読み直す(音源を後から取得した場合など)
    #[allow(clippy::type_complexity)]
    sfz: HashMap<
        (String, std::collections::BTreeMap<u8, u8>),
        Result<Arc<Vec<glaux_dsp::Zone>>, Option<std::time::SystemTime>>,
    >,
    /// SFZ の切り出した波形(楽器の間で共有する)
    sfz_waves: crate::sfz::WaveCache,
    /// 作り直した波形で鳴らす音声クリップ(テンポ追従・逆再生・音程のずらし)の波形
    /// (クリップ ID → (条件のハッシュ, 波形))。波形は素材のサンプルレートのまま
    stretched: HashMap<glaux_core::ClipId, (u64, ClipWave)>,
    /// テンポ追従するサンプラー(元のテンポ orig_bpm)の伸縮済み波形
    /// ((素材, 元のテンポ) → (曲のテンポ, 波形))。曲の頭のテンポに合わせる
    sampler_stretched: HashMap<(AssetId, u64), (u64, Arc<SampleData>)>,
    /// 音声から作ったウェーブテーブル(素材 → テーブル)。wavetable の `table` が素材の ID のとき
    tables: HashMap<AssetId, Arc<glaux_dsp::UserTable>>,
    /// CLAP プラグインの持ち主(トラック・エフェクト)→ (スロット, 世代)。[`crate::plugins`] が決める
    pub plugin_slots: HashMap<crate::plugins::PluginOwner, (u32, u64)>,
    /// 畳み込みリバーブの本体の使い回し(複製には渡さない)
    conv: ConvCache,
}

/// 音声クリップを、テンポ追従・逆再生・音程のずらしを済ませた波形([`render_clip_wave`])
#[derive(Clone, Debug)]
pub struct ClipWave {
    pub data: Arc<SampleData>,
    /// クリップの頭で読む位置(`data` のフレーム)。負なら、その長さだけ無音から始まる
    pub offset: f64,
}

/// 使われなくなっても残しておく SoundFont の数。大きなものは 1 つで 150〜250MB あるので 1 つだけ
/// (試しに替えて戻す、の往復には 1 つで足りる)
const RECENT_FONTS: usize = 1;

/// 再生エンジンの bank([`SampleBank::for_offline`] 用。エンジンが終われば無効になる)
static ENGINE_BANK: std::sync::Mutex<Option<std::sync::Weak<std::sync::Mutex<SampleBank>>>> =
    std::sync::Mutex::new(None);

/// 登録されている再生エンジンの bank(エンジンが無い・終わっていれば None)
fn engine_bank() -> Option<Arc<std::sync::Mutex<SampleBank>>> {
    ENGINE_BANK
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(std::sync::Weak::upgrade)
}

/// エンジンが無いときの使い回しの bank(プロジェクトフォルダ, bank, 最後に使った時刻)
#[allow(clippy::type_complexity)]
static OFFLINE_BANK: std::sync::Mutex<Option<(PathBuf, SampleBank, std::time::Instant)>> =
    std::sync::Mutex::new(None);
/// 使い回しの bank を、使わないまま過ぎたら解放するまでの時間(SFZ・SoundFont で数百 MB になりうる)
const OFFLINE_BANK_IDLE: std::time::Duration = std::time::Duration::from_secs(5 * 60);

/// 使い回しの bank の見張りを(1 回だけ)立てる: 1 分ごとに、しばらく使っていなければ解放する
/// (使っている最中のレンダは自分の複製を持つので影響しない)
fn watch_offline_bank() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        let _ = std::thread::Builder::new()
            .name("glaux-bank-release".into())
            .spawn(|| loop {
                std::thread::sleep(std::time::Duration::from_secs(60));
                let mut cache = OFFLINE_BANK.lock().unwrap_or_else(|e| e.into_inner());
                if cache
                    .as_ref()
                    .is_some_and(|(_, _, t)| t.elapsed() > OFFLINE_BANK_IDLE)
                {
                    *cache = None;
                }
            });
    });
}

impl Default for SampleBank {
    fn default() -> Self {
        SampleBank {
            map: HashMap::new(),
            sf2_dir: crate::sf2::default_dir(),
            fonts: HashMap::new(),
            recent_fonts: Vec::new(),
            multis: HashMap::new(),
            waves: HashMap::new(),
            sfz_dir: crate::sfz::default_dir(),
            sfz: HashMap::new(),
            sfz_waves: Default::default(),
            stretched: HashMap::new(),
            sampler_stretched: HashMap::new(),
            tables: HashMap::new(),
            plugin_slots: HashMap::new(),
            conv: ConvCache::default(),
        }
    }
}

impl SampleBank {
    pub fn get(&self, id: &AssetId) -> Option<&Arc<SampleData>> {
        self.map.get(id)
    }

    /// 作り直した波形で鳴らす音声クリップ(テンポ追従・逆再生・音程のずらし)の波形。
    /// 素材をそのまま鳴らすクリップと、まだ用意していない(条件が変わった)ときは None
    pub fn get_stretched(&self, project: &Project, clip: &glaux_core::Clip) -> Option<&ClipWave> {
        let key = stretch_key(project, clip)?;
        self.stretched
            .get(&clip.id)
            .filter(|(k, _)| *k == key)
            .map(|(_, d)| d)
    }

    /// テスト・特殊環境用: SoundFont ライブラリフォルダを差し替える。
    pub fn with_sf2_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.sf2_dir = dir.into();
        self
    }

    /// テスト・特殊環境用: SFZ ライブラリフォルダを差し替える。
    pub fn with_sfz_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.sfz_dir = dir.into();
        self
    }

    pub fn get_sfz(
        &self,
        instrument: &str,
        cc: &std::collections::BTreeMap<u8, u8>,
    ) -> Option<&Arc<Vec<glaux_dsp::Zone>>> {
        self.sfz
            .get(&(instrument.to_owned(), cc.clone()))
            .and_then(|z| z.as_ref().ok())
    }

    /// プロジェクトが使っている SFZ の楽器を読み込む(読み込み済み・読めなかったものは読み直さない)
    fn sync_sfz(&mut self, project: &Project, evict: bool) {
        let used: std::collections::HashSet<(String, std::collections::BTreeMap<u8, u8>)> = project
            .tracks
            .iter()
            .flat_map(|t| t.device.iter().chain(t.layers.iter().map(|l| &l.device)))
            .filter_map(|d| match &d.source {
                glaux_core::PluginSource::Sfz { instrument, cc } => {
                    Some((instrument.clone(), cc.clone()))
                }
                _ => None,
            })
            .collect();
        if evict {
            self.sfz.retain(|k, _| used.contains(k));
        }
        for key in used {
            let name = key.0.as_str();
            let mtime = std::fs::metadata(self.sfz_dir.join(name))
                .and_then(|m| m.modified())
                .ok();
            match self.sfz.get(&key) {
                Some(Ok(_)) => continue,
                Some(Err(t)) if *t == mtime => continue,
                _ => {}
            }
            let zones =
                match crate::sfz::load_instrument(&self.sfz_dir, name, &key.1, &mut self.sfz_waves)
                {
                    Ok(z) => Ok(z),
                    Err(e) => {
                        tracing::warn!("SFZ を読み込めません({name}): {e}");
                        Err(mtime)
                    }
                };
            self.sfz.insert(key, zones);
        }
        // どの楽器からも使われなくなった切り出しを捨てる
        if evict {
            crate::sfz::retain_used(&mut self.sfz_waves);
        }
    }

    pub fn get_multi(
        &self,
        soundfont: &str,
        bank: u16,
        preset: u16,
    ) -> Option<&Arc<Vec<glaux_dsp::Zone>>> {
        self.multis.get(&(soundfont.to_owned(), bank, preset))
    }

    /// プロジェクトの全アセットと SoundFont プリセットを読み込む
    /// (読み込み済みは再利用、使われなくなったものは破棄)。
    pub fn sync(&mut self, project: &Project, project_dir: &Path) {
        self.sync_files(project, project_dir, true);
    }

    /// [`sync`](Self::sync) の、使われなくなったものを捨てない版(読み足すだけ)。書き出し・解析で、
    /// 元の bank が持っている音源を残したまま足りないものを読むとき用
    pub fn sync_without_evict(&mut self, project: &Project, project_dir: &Path) {
        self.sync_files(project, project_dir, false);
    }

    fn sync_files(&mut self, project: &Project, project_dir: &Path, evict: bool) {
        // まだ読んでいない使う素材を先に並列で読む(sync_with は読み込み済みを飛ばす)
        let used = used_assets(project);
        let missing: Vec<(AssetId, String)> = project
            .assets
            .iter()
            .filter(|(id, _)| used.contains(*id) && !self.map.contains_key(*id))
            .map(|(id, a)| (id.clone(), a.path.clone()))
            .collect();
        if missing.len() >= 2 {
            // 読む途中の panic(壊れたファイル)は、そのファイルだけの失敗にする
            let loaded = crate::budget::par_map(missing.len(), 8, |i| {
                std::panic::catch_unwind(|| load_wav(&project_dir.join(&missing[i].1)).ok())
                    .unwrap_or_default()
            });
            for ((id, _), d) in missing.into_iter().zip(loaded) {
                if let Some(d) = d {
                    self.map.insert(id, Arc::new(d));
                }
            }
        }
        let sf2_dir = self.sf2_dir.clone();
        self.sync_impl(
            project,
            &mut |rel| load_wav(&project_dir.join(rel)),
            &mut |file| crate::sf2::load_font(&sf2_dir.join(file)),
            evict,
        );
    }

    /// [`sync`](Self::sync) の読み込み方を差し替えられる版。`wav` はプロジェクト内の相対パス
    /// (`audio/xxx.wav`)、`font` は SoundFont のファイル名を受け取る。ゲームエンジンのパック内の
    /// ファイルなど、OS のパスで開けない場所から読むときに使う。
    pub fn sync_with(
        &mut self,
        project: &Project,
        wav: &mut dyn FnMut(&str) -> Result<SampleData, String>,
        font: &mut dyn FnMut(&str) -> Result<Arc<rustysynth::SoundFont>, String>,
    ) {
        self.sync_impl(project, wav, font, true);
    }

    /// 同期の本体。`evict` は、使われなくなったものを捨てるか
    fn sync_impl(
        &mut self,
        project: &Project,
        wav: &mut dyn FnMut(&str) -> Result<SampleData, String>,
        font: &mut dyn FnMut(&str) -> Result<Arc<rustysynth::SoundFont>, String>,
        evict: bool,
    ) {
        // 使われている素材だけを読む(消したクリップの録音・分離の stems なども assets には残るため。
        // undo で戻せば、その時に読み込む)
        let used = used_assets(project);
        if evict {
            self.map
                .retain(|id, _| project.assets.contains_key(id) && used.contains(id));
        }
        for (id, asset) in &project.assets {
            if self.map.contains_key(id) || !used.contains(id) {
                continue;
            }
            match wav(&asset.path) {
                Ok(data) => {
                    self.map.insert(id.clone(), Arc::new(data));
                }
                Err(e) => {
                    tracing::warn!("サンプルを読み込めません({}): {e}", asset.path);
                }
            }
        }

        // テンポ追従・逆再生・音程のずらしのあるクリップ: 条件(テンポ・位置・長さ・元テンポ等)が変わったものだけ
        // 作り直す。クリップごとの処理は互いに独立なので並列に(最大 8 スレッド。数は crate::budget に従う)
        let mut used_clips = std::collections::HashSet::new();
        let mut todo: Vec<(&glaux_core::Clip, u64, &SampleData)> = Vec::new();
        for clip in project.tracks.iter().flat_map(|t| t.clips.iter()) {
            let Some(key) = stretch_key(project, clip) else {
                continue;
            };
            used_clips.insert(clip.id.clone());
            if self.stretched.get(&clip.id).is_some_and(|(k, _)| *k == key) {
                continue;
            }
            let ClipContent::Audio { asset, .. } = &clip.content else {
                continue;
            };
            let Some(src) = self.map.get(asset) else {
                continue;
            };
            todo.push((clip, key, src));
        }
        let done = crate::budget::par_map(todo.len(), 8, |i| {
            let (clip, key, src) = todo[i];
            Some((clip.id.clone(), key, render_clip_wave(project, clip, src)?))
        });
        for (id, key, wave) in done.into_iter().flatten() {
            self.stretched.insert(id, (key, wave));
        }
        if evict {
            self.stretched.retain(|id, _| used_clips.contains(id));
        }
        self.sync_sampler_stretch(project, evict);
        self.sync_tables(project, evict);

        // SoundFont: プロジェクトが参照しているプリセットのゾーンを構築
        let mut used: std::collections::HashSet<(String, u16, u16)> =
            std::collections::HashSet::new();
        for d in project
            .tracks
            .iter()
            .flat_map(|t| t.device.iter().chain(t.layers.iter().map(|l| &l.device)))
        {
            {
                if let glaux_core::PluginSource::Sf2 {
                    soundfont,
                    bank,
                    preset,
                } = &d.source
                {
                    used.insert((soundfont.clone(), *bank, *preset));
                }
            }
        }
        if evict {
            self.multis.retain(|k, _| used.contains(k));
        }
        if evict {
            let used_fonts: std::collections::HashSet<&String> =
                used.iter().map(|(f, _, _)| f).collect();
            let recent = &mut self.recent_fonts;
            self.fonts.retain(|f, font| {
                let keep = used_fonts.contains(f);
                if !keep {
                    recent.retain(|(g, _)| g != f);
                    recent.insert(0, (f.clone(), font.clone()));
                }
                keep
            });
            recent.truncate(RECENT_FONTS);
            // 使われなくなったフォントの波形と、どのゾーンからも参照されなくなった波形を捨てる
            self.waves.retain(|f, _| used_fonts.contains(f));
            for cache in self.waves.values_mut() {
                cache.retain(|_, d| Arc::strong_count(d) > 1);
            }
        }
        for (file, bank, preset) in used {
            if self.multis.contains_key(&(file.clone(), bank, preset)) {
                continue;
            }
            let recent = self
                .recent_fonts
                .iter()
                .position(|(f, _)| *f == file)
                .map(|i| self.recent_fonts.remove(i).1);
            let font = match self.fonts.get(&file).cloned().or(recent) {
                Some(f) => {
                    self.fonts.insert(file.clone(), f.clone());
                    f
                }
                None => match font(&file) {
                    Ok(f) => {
                        self.fonts.insert(file.clone(), f.clone());
                        f
                    }
                    Err(e) => {
                        tracing::warn!("{e}");
                        continue;
                    }
                },
            };
            let cache = self.waves.entry(file.clone()).or_default();
            match crate::sf2::build_zones_shared(&font, bank, preset, cache) {
                Some(zones) => {
                    self.multis.insert((file.clone(), bank, preset), zones);
                }
                None => {
                    tracing::warn!(
                        "SoundFont にプリセットがありません: {file} bank={bank} preset={preset}"
                    );
                }
            }
        }
        self.sync_sfz(project, evict);
        if evict {
            self.conv.retain_used(project);
        }
    }

    /// テンポ追従するサンプラー(orig_bpm > 0)の波形を、曲の頭のテンポに合わせて伸縮しておく
    /// (音程は保つ。素材に合わせて WSOLA かフェーズボコーダ)。テンポが同じものは伸縮しない
    fn sync_sampler_stretch(&mut self, project: &Project, evict: bool) {
        let song = project.tempo_map.bpm_at(glaux_core::Tick(0));
        let mut used = std::collections::HashSet::new();
        for d in project
            .tracks
            .iter()
            .flat_map(|t| t.device.iter().chain(t.layers.iter().map(|l| &l.device)))
        {
            let glaux_core::PluginSource::Sampler { asset } = &d.source else {
                continue;
            };
            let orig = glaux_dsp::sampler_orig_bpm(&d.params);
            if orig <= 0.0 {
                continue;
            }
            let key = (asset.clone(), orig.to_bits());
            if (orig - song).abs() < 1e-6 {
                // 曲のテンポが元のテンポと同じ: 伸縮しない(前のテンポで伸縮したものを使わせない)
                self.sampler_stretched.remove(&key);
                continue;
            }
            used.insert(key.clone());
            if self
                .sampler_stretched
                .get(&key)
                .is_some_and(|(b, _)| *b == song.to_bits())
            {
                continue;
            }
            let Some(src) = self.map.get(asset) else {
                continue;
            };
            let data = stretch_by_tempo(src, orig, song);
            self.sampler_stretched
                .insert(key, (song.to_bits(), Arc::new(data)));
        }
        if evict {
            self.sampler_stretched.retain(|k, _| used.contains(k));
        }
    }

    /// 音声から作ったウェーブテーブルを用意する(素材の波形 = 1 周期 2048 点の並び。読めないものは飛ばす)
    fn sync_tables(&mut self, project: &Project, evict: bool) {
        let mut used = std::collections::HashSet::new();
        for d in project
            .tracks
            .iter()
            .flat_map(|t| t.device.iter().chain(t.layers.iter().map(|l| &l.device)))
        {
            let Some(asset) = wavetable_asset(d) else {
                continue;
            };
            used.insert(asset.clone());
            if self.tables.contains_key(&asset) {
                continue;
            }
            let Some(src) = self.map.get(&asset) else {
                continue;
            };
            match glaux_dsp::UserTable::from_cycles(&src.frames) {
                Some(t) => {
                    self.tables.insert(asset, Arc::new(t));
                }
                None => tracing::warn!(
                    "ウェーブテーブルにできません(長さが 2048 の倍数でない・無音): {asset}"
                ),
            }
        }
        if evict {
            self.tables.retain(|k, _| used.contains(k));
        }
    }

    /// 音声から作ったウェーブテーブル
    pub fn get_table(&self, asset: &AssetId) -> Option<&Arc<glaux_dsp::UserTable>> {
        self.tables.get(asset)
    }

    /// テンポ追従するサンプラーの伸縮済み波形(伸縮が要らない・まだ無いなら None)
    pub fn get_sampler_stretched(
        &self,
        asset: &AssetId,
        orig_bpm: f64,
    ) -> Option<&Arc<SampleData>> {
        self.sampler_stretched
            .get(&(asset.clone(), orig_bpm.to_bits()))
            .map(|(_, d)| d)
    }

    /// 再生エンジンが使っている bank を登録する([`Self::for_offline`] で使い回す)。
    pub fn register_engine_bank(bank: &Arc<std::sync::Mutex<SampleBank>>) {
        *ENGINE_BANK.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::downgrade(bank));
    }

    /// 書き出し・解析・1 音のレンダに使う bank。毎回 WAV と SoundFont を読み直すと重い
    /// (SoundFont のパースだけで約 0.3 秒、メモリも再生用と二重になる)ので使い回す:
    /// 再生エンジンがあればその bank を、無ければ(stdio の MCP サーバー)プロジェクトごとの
    /// 使い回しの bank を、差分だけ読み込んで([`Self::sync`])複製して返す(複製は Arc の参照だけ)。
    ///
    /// エンジンの bank のロックは、複製と読み足した分を戻す間しか持たない。読み込みの間も持つと、
    /// 書き出し・解析の準備の間、編集の反映(エンジンの同期)が止まるため。
    pub fn for_offline(project: &Project, project_dir: &Path) -> SampleBank {
        if let Some(bank) = engine_bank() {
            return Self::offline_from_engine(&bank, |b| {
                b.sync_without_evict(project, project_dir)
            });
        }
        watch_offline_bank();
        let mut cache = OFFLINE_BANK.lock().unwrap_or_else(|e| e.into_inner());
        match cache.as_mut() {
            Some((dir, bank, used)) if dir == project_dir => {
                *used = std::time::Instant::now();
                bank.sync(project, project_dir);
                bank.clone()
            }
            _ => {
                // 前のプロジェクトのものは先に手放す(読み込みの間に 2 つ分を抱えない)
                *cache = None;
                let bank = SampleBank::load(project, project_dir);
                *cache = Some((
                    project_dir.to_path_buf(),
                    bank.clone(),
                    std::time::Instant::now(),
                ));
                bank
            }
        }
    }

    /// エンジンの bank を複製し、ロックの外で `load`(足りないものの読み込み)をして、読んだ分だけを戻す
    fn offline_from_engine(
        engine: &std::sync::Mutex<SampleBank>,
        load: impl FnOnce(&mut SampleBank),
    ) -> SampleBank {
        let mut bank = engine.lock().unwrap_or_else(|e| e.into_inner()).clone();
        load(&mut bank);
        engine
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .merge_missing(&bank);
        bank
    }

    /// `other` だけが持つ読み込み済みのものを足す(参照を写すだけで、読み込みも解放もしない。
    /// すでに持っているものは変えない)。次の [`sync`](Self::sync) で、使わないものは片付く
    fn merge_missing(&mut self, other: &SampleBank) {
        fn add<K: Clone + Eq + std::hash::Hash, V: Clone>(
            to: &mut HashMap<K, V>,
            from: &HashMap<K, V>,
        ) {
            for (k, v) in from {
                if !to.contains_key(k) {
                    to.insert(k.clone(), v.clone());
                }
            }
        }
        add(&mut self.map, &other.map);
        add(&mut self.fonts, &other.fonts);
        add(&mut self.multis, &other.multis);
        for (font, waves) in &other.waves {
            add(self.waves.entry(font.clone()).or_default(), waves);
        }
        for (k, zones) in &other.sfz {
            // 読めなかった印は写さない(読めたものは、こちらの「読めなかった」を置き換える)
            if zones.is_ok() && !matches!(self.sfz.get(k), Some(Ok(_))) {
                self.sfz.insert(k.clone(), zones.clone());
            }
        }
        add(&mut self.sfz_waves, &other.sfz_waves);
        add(&mut self.stretched, &other.stretched);
        add(&mut self.sampler_stretched, &other.sampler_stretched);
        add(&mut self.tables, &other.tables);
    }

    /// 再生エンジンが読み込み済みの素材の波形(エンジンが無い・まだ読んでいなければ None)。
    /// ファイルは読まない。画面の波形の表示などで、WAV をデコードし直さないため
    pub fn cached_sample(asset: &AssetId) -> Option<Arc<SampleData>> {
        let bank = engine_bank()?;
        // エンジンが読み込みの最中(ロック中)なら待たない(呼ぶ側はファイルから読む)
        let bank = match bank.try_lock() {
            Ok(b) => b,
            Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return None,
        };
        bank.get(asset).cloned()
    }

    /// 使い捨て(オフラインレンダ・解析用)に全アセットを読み込む。
    /// 繰り返し使うなら [`Self::for_offline`]。
    pub fn load(project: &Project, project_dir: &Path) -> SampleBank {
        let mut bank = SampleBank::default();
        bank.sync(project, project_dir);
        bank
    }
}

/// クリップを伸縮する元のテンポ。伸縮が要らない(追従しない、またはクリップ全体でテンポが元テンポと同じ)なら None
fn follow_tempo(project: &Project, clip: &glaux_core::Clip) -> Option<f64> {
    let ClipContent::Audio {
        stretch: glaux_core::Stretch::Follow { original_bpm },
        ..
    } = &clip.content
    else {
        return None;
    };
    let tm = &project.tempo_map;
    let end = clip.start + clip.length;
    let same_tempo = tm.bpm_at(clip.start) == *original_bpm
        && tm
            .events()
            .iter()
            .all(|e| e.tick <= clip.start || e.tick >= end || e.bpm == *original_bpm);
    (!same_tempo).then_some(*original_bpm)
}

/// 波形を作り直す条件のハッシュ。素材をそのまま鳴らせる(伸縮・ワープ・逆再生・音程のずらしが無い)なら None。
fn stretch_key(project: &Project, clip: &glaux_core::Clip) -> Option<u64> {
    use std::hash::{Hash, Hasher};
    let ClipContent::Audio {
        asset,
        offset_samples,
        reverse,
        pitch_semitones,
        stretch_quality,
        ..
    } = &clip.content
    else {
        return None;
    };
    let tm = &project.tempo_map;
    let end = clip.start + clip.length;
    let follow = follow_tempo(project, clip);
    let sample_rate = project.assets.get(asset).map_or(0, |a| a.sample_rate);
    let warp = clip
        .source_curve(tm, sample_rate as f64)
        .filter(|c| c.is_warped());
    if follow.is_none() && !reverse && *pitch_semitones == 0.0 && warp.is_none() {
        return None;
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    asset.as_str().hash(&mut h);
    match &warp {
        // ワープ中の鳴る位置はマーカーだけで決まる(読み始めを変えても作り直さない)
        Some(curve) => {
            for (at, source) in curve.points() {
                at.to_bits().hash(&mut h);
                source.to_bits().hash(&mut h);
            }
        }
        None => offset_samples.hash(&mut h),
    }
    reverse.hash(&mut h);
    pitch_semitones.to_bits().hash(&mut h);
    stretch_quality.hash(&mut h);
    let Some(original_bpm) = follow else {
        // 伸縮しないクリップの波形は、鳴る秒数だけで決まる(動かしただけでは作り直さない)
        (tm.tick_to_seconds(end) - tm.tick_to_seconds(clip.start))
            .to_bits()
            .hash(&mut h);
        return Some(h.finish());
    };
    clip.start.0.hash(&mut h);
    clip.length.0.hash(&mut h);
    original_bpm.to_bits().hash(&mut h);
    // 伸縮した波形が依存するのは、クリップの頭のテンポと範囲内の変化だけ(範囲外のテンポを変えても伸縮し直さない)
    tm.bpm_at(clip.start).to_bits().hash(&mut h);
    for e in tm
        .events()
        .iter()
        .filter(|e| e.tick > clip.start && e.tick < end)
    {
        e.tick.0.hash(&mut h);
        e.bpm.to_bits().hash(&mut h);
    }
    Some(h.finish())
}

/// `range` の中で `reached` が初めて真になる所(単調に偽 → 真と変わるもの。無ければ終わり)
fn first_reached(range: std::ops::Range<usize>, reached: impl Fn(usize) -> bool) -> usize {
    let (mut lo, mut hi) = (range.start, range.end);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if reached(mid) {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    lo
}

/// 音声クリップを、鳴らす形の波形にする: テンポ追従とワープの伸縮(音程は保つ)・逆再生・音程のずらし(長さは保つ)。
/// 波形は素材のサンプルレートで、音量とフェードは掛けない。素材をそのまま鳴らせるクリップは写しを返す。
/// 音声クリップでなければ None。
///
/// 出力の各時刻 → テンポマップで tick → 元テンポで素材の位置(追従しなければ時刻がそのまま素材の位置)。
/// 逆再生は、裏返した素材を頭から読むのと同じ
pub fn render_clip_wave(
    project: &Project,
    clip: &glaux_core::Clip,
    src: &SampleData,
) -> Option<ClipWave> {
    let ClipContent::Audio {
        offset_samples,
        stretch,
        reverse,
        pitch_semitones,
        stretch_quality,
        ..
    } = &clip.content
    else {
        return None;
    };
    let quality = *stretch_quality;
    let tm = &project.tempo_map;
    let sr = src.sample_rate as f64;
    let start_sec = tm.tick_to_seconds(clip.start);
    let secs = tm.tick_to_seconds(clip.start + clip.length) - start_sec;
    let start_tick = clip.start.0 as f64;
    let follow = follow_tempo(project, clip).is_some();
    // クリップの頭から `t` サンプル後に読む素材の位置(読み始めから)
    let material = |t: f64| {
        if follow {
            let rel = tm.seconds_to_tick_f64(start_sec + t / sr) - start_tick;
            stretch.follow_seconds(rel).unwrap_or(0.0) * sr
        } else {
            t
        }
    };
    // 読み始めの位置。逆再生は裏返した素材での位置(素材の終わりを越えて指していれば負 = 先頭が無音)
    let src_len = src.frames.len();
    let base = if *reverse {
        let span = if follow {
            stretch.follow_seconds(clip.length.0 as f64).unwrap_or(0.0) * sr
        } else {
            secs * sr
        };
        src_len as f64 - *offset_samples as f64 - span
    } else {
        *offset_samples as f64
    };
    // ワープ中は、素の速さで読み進む位置をマーカーの対応で素材の位置に直す
    let warp = clip.source_curve(tm, sr).filter(|c| c.is_warped());
    let flip = |x: &[f32]| -> Vec<f32> { x.iter().rev().copied().collect() };
    let make = |mut out: Vec<Vec<f32>>, offset: f64| {
        let side = (out.len() > 1).then(|| out.remove(1));
        ClipWave {
            data: Arc::new(SampleData {
                frames: out.pop().unwrap_or_default(),
                sample_rate: src.sample_rate,
                side,
                mips: Default::default(),
            }),
            offset,
        }
    };
    // ステレオは左右差成分も同じ位置で処理する(位置は M で決める)
    let sources = || std::iter::once(&src.frames).chain(&src.side);
    let shift = pitch_semitones.clamp(
        *glaux_core::PITCH_SEMITONES_RANGE.start(),
        *glaux_core::PITCH_SEMITONES_RANGE.end(),
    );

    if !follow && shift == 0.0 && warp.is_none() {
        // 速さも音程も変えない: 読む範囲を切り出すだけ(補間のために前後 1 サンプル余分に持つ)
        let from = (base.max(0.0) as usize).saturating_sub(1).min(src_len);
        let to = ((base + secs * sr).max(0.0).ceil() as usize)
            .saturating_add(2)
            .clamp(from, src_len);
        let cut = |x: &Vec<f32>| {
            if *reverse {
                flip(&x[x.len() - to..x.len() - from])
            } else {
                x[from..to].to_vec()
            }
        };
        return Some(make(sources().map(cut).collect(), base - from as f64));
    }

    let src_pos = |t: f64| match &warp {
        None => base + material(t),
        Some(curve) if *reverse => src_len as f64 - curve.at(material(t)),
        Some(curve) => curve.at(material(t)),
    };
    // マーカーの所は、決めた時刻からずらさない
    let mut anchors: Vec<f64> = warp.iter().flat_map(|c| c.points()).map(|p| p.1).collect();
    if *reverse {
        anchors.reverse();
        anchors.iter_mut().for_each(|s| *s = src_len as f64 - *s);
    }
    // 素材の外は無音なので作らない(クリップだけ長くすると、その長さの確保で落ちていた。編集のたびに通るので、
    // 開き直しても落ち続ける)。素材の位置は時間とともに増えるので、頭と尽きる所を二分探索で探す
    let out_len = (secs * sr).max(0.0) as usize;
    let first = first_reached(0..out_len, |i| src_pos(i as f64) >= 0.0);
    let last = first_reached(first..out_len, |i| src_pos(i as f64) >= src_len as f64);
    let out_len = (last + 1).min(out_len) - first;
    // 標準は素材に合わせて方法を選ぶ(和音・持続音はフェーズボコーダ、打楽器は WSOLA)
    let at = |i: usize| src_pos((first + i) as f64);
    let out = if !*reverse && shift == 0.0 && warp.is_none() {
        let channels: Vec<&[f32]> = sources().map(|x| x.as_slice()).collect();
        glaux_dsp::stretch::stretch_with(quality, &channels, src.sample_rate, out_len, at, &[])
    } else {
        // 伸縮は 1 フレーム(4096 点)より短い素材を扱えず、終わりぎわも読み残すので、後ろに無音を足す
        let padded: Vec<Vec<f32>> = sources()
            .map(|x| {
                let mut x = if *reverse { flip(x) } else { x.clone() };
                x.resize(x.len() + 4096, 0.0);
                x
            })
            .collect();
        let channels: Vec<&[f32]> = padded.iter().map(|x| x.as_slice()).collect();
        if shift == 0.0 {
            glaux_dsp::stretch::stretch_with(
                quality,
                &channels,
                src.sample_rate,
                out_len,
                at,
                &anchors,
            )
        } else {
            let ratio = 2f64.powf(shift as f64 / 12.0);
            glaux_dsp::stretch::pitch_shift_channels(
                quality,
                &channels,
                src.sample_rate,
                ratio,
                out_len,
                |t| src_pos(first as f64 + t),
                &anchors,
            )
        }
    };
    Some(make(out, -(first as f64)))
}

/// ワープしたクリップの、クリップの頭から鳴り終わりまでの波形(素材のサンプルレート。音量とフェードは掛けない)。
/// 解析(譜起こし・音色の測定)に、聞こえるとおりの時刻で渡すためのもの。ワープしていなければ None
/// (そのときは素材の範囲をそのまま読めば足りる)
pub fn warped_clip_sound(
    project: &Project,
    clip: &glaux_core::Clip,
    src: &SampleData,
) -> Option<SampleData> {
    let sr = src.sample_rate as f64;
    let curve = clip.source_curve(&project.tempo_map, sr)?;
    if !curve.is_warped() {
        return None;
    }
    let wave = render_clip_wave(project, clip, src)?;
    // 先頭の無音(素材の頭より前から始まるとき)。クリップだけがとても長いときに確保しすぎないよう 10 分まで
    let lead = (-wave.offset).clamp(0.0, sr * 600.0) as usize;
    let pad = |x: &Vec<f32>| -> Vec<f32> {
        let mut y = vec![0.0; lead];
        y.extend_from_slice(x);
        y
    };
    Some(SampleData {
        frames: pad(&wave.data.frames),
        side: wave.data.side.as_ref().map(pad),
        sample_rate: src.sample_rate,
        mips: Default::default(),
    })
}

/// 音声クリップの逆再生と音程のずらしを、切り出した素材に掛ける(テンポ追従の伸縮はしない。解析用)。
/// `channels` は同じ長さの、中央(M)と、あれば左右差(S)
pub fn reverse_and_shift(
    channels: Vec<Vec<f32>>,
    sample_rate: f32,
    reverse: bool,
    semitones: f32,
    quality: glaux_core::StretchQuality,
) -> Vec<Vec<f32>> {
    let mut channels = channels;
    if reverse {
        channels.iter_mut().for_each(|x| x.reverse());
    }
    let len = channels.first().map_or(0, Vec::len);
    if semitones == 0.0 || len == 0 {
        return channels;
    }
    for x in &mut channels {
        // 短い素材・終わりぎわのため、後ろに無音を足す(render_clip_wave と同じ)
        x.resize(len + 4096, 0.0);
    }
    let refs: Vec<&[f32]> = channels.iter().map(|x| x.as_slice()).collect();
    let ratio = 2f64.powf(semitones as f64 / 12.0);
    glaux_dsp::stretch::pitch_shift_channels(quality, &refs, sample_rate, ratio, len, |t| t, &[])
}

/// 素材を、元のテンポ `orig` から曲のテンポ `song` の速さに伸縮する(音程は保つ)
fn stretch_by_tempo(src: &SampleData, orig: f64, song: f64) -> SampleData {
    let ratio = song / orig;
    let out_len = (src.frames.len() as f64 / ratio).round() as usize;
    let mut channels: Vec<&[f32]> = vec![&src.frames];
    if let Some(side) = &src.side {
        channels.push(side);
    }
    let mut out = glaux_dsp::stretch::stretch_channels(&channels, src.sample_rate, out_len, |i| {
        i as f64 * ratio
    });
    let side = (out.len() > 1).then(|| out.remove(1));
    let frames = out.remove(0);
    SampleData {
        frames,
        sample_rate: src.sample_rate,
        side,
        mips: Default::default(),
    }
}

/// 波形の縮小表示用ピーク列: 区間ごとの (最小, 最大)。`buckets` 個に分ける。
pub fn wave_peaks(frames: &[f32], buckets: usize) -> Vec<(f32, f32)> {
    if frames.is_empty() || buckets == 0 {
        return vec![];
    }
    let per = frames.len() as f64 / buckets as f64;
    (0..buckets)
        .map(|b| {
            let s = (b as f64 * per) as usize;
            let e = (((b + 1) as f64 * per) as usize).clamp(s + 1, frames.len());
            frames[s..e]
                .iter()
                .fold((f32::MAX, f32::MIN), |(lo, hi), &v| (lo.min(v), hi.max(v)))
        })
        .collect()
}

/// WAV をモノラル f32 に読み込む(ステレオは平均で合算)。
pub fn load_wav_mono(path: &Path) -> Result<SampleData, String> {
    let mut d = load_wav(path)?;
    d.side = None;
    Ok(d)
}

/// WAV を読む。ステレオ(2 ch)なら左右差成分(`side`)も持つ。3 ch 以上はモノラルに合算する。
pub fn load_wav(path: &Path) -> Result<SampleData, String> {
    decode_wav(hound::WavReader::open(path).map_err(|e| e.to_string())?)
}

/// バイト列の WAV を読む([`load_wav`] と同じ規則。パスで開けない場所のファイル用)。
pub fn load_wav_bytes(bytes: &[u8]) -> Result<SampleData, String> {
    decode_wav(hound::WavReader::new(std::io::Cursor::new(bytes)).map_err(|e| e.to_string())?)
}

fn decode_wav<R: std::io::Read>(mut reader: hound::WavReader<R>) -> Result<SampleData, String> {
    let spec = reader.spec();
    // サンプルレート 0 の壊れた WAV は読まない(長さの計算・音色や構造の解析・リサンプルが 0 で割り、
    // 巨大な確保や終わらない繰り返しになる)
    if spec.sample_rate == 0 {
        return Err("サンプルレートが 0 の WAV です".to_owned());
    }
    let channels = spec.channels.max(1) as usize;
    let raw: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => reader
            .samples::<f32>()
            .collect::<Result<_, _>>()
            .map_err(|e| e.to_string())?,
        hound::SampleFormat::Int => {
            // 壊れた見出し(1〜32 ビット以外)はシフトが桁あふれするのではじく
            if !(1..=32).contains(&spec.bits_per_sample) {
                return Err(format!(
                    "対応していないビット数です: {}",
                    spec.bits_per_sample
                ));
            }
            let scale = 1.0 / (1i64 << (spec.bits_per_sample - 1)) as f32;
            reader
                .samples::<i32>()
                .map(|s| s.map(|v| v as f32 * scale))
                .collect::<Result<_, _>>()
                .map_err(|e| e.to_string())?
        }
    };
    let sr = spec.sample_rate as f32;
    if channels == 2 {
        let (l, r): (Vec<f32>, Vec<f32>) =
            raw.as_chunks::<2>().0.iter().map(|c| (c[0], c[1])).unzip();
        // 実はモノラル(左右が同じ)なら side を持たない
        if l.iter().zip(&r).all(|(a, b)| (a - b).abs() < 1e-6) {
            return Ok(SampleData::mono(l, sr));
        }
        return Ok(SampleData::stereo(&l, &r, sr));
    }
    let frames = raw
        .chunks_exact(channels)
        .map(|c| c.iter().sum::<f32>() / channels as f32)
        .collect();
    Ok(SampleData::mono(frames, sr))
}

/// symphonia で音声をデコードする。戻り値は (インターリーブ f32, チャンネル数, サンプルレート)。
pub fn decode_audio(bytes: Vec<u8>, ext: &str) -> Result<(Vec<f32>, u16, u32), String> {
    use symphonia::core::audio::SampleBuffer;
    use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_NULL};
    use symphonia::core::errors::Error;
    use symphonia::core::formats::FormatOptions;
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::MetadataOptions;
    use symphonia::core::probe::Hint;

    let mss = MediaSourceStream::new(Box::new(std::io::Cursor::new(bytes)), Default::default());
    let mut hint = Hint::new();
    hint.with_extension(ext);
    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|e| format!("この形式は読めません({ext}): {e}"))?;
    let mut format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or("音声トラックがありません")?;
    let track_id = track.id;
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|e| format!("デコーダを作れません: {e}"))?;

    let mut out = Vec::new();
    let mut channels = 0u16;
    let mut rate = 0u32;
    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(Error::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(Error::ResetRequired) => break,
            Err(e) => return Err(format!("読み込み中にエラー: {e}")),
        };
        if packet.track_id() != track_id {
            continue;
        }
        match decoder.decode(&packet) {
            Ok(buf) => {
                let spec = *buf.spec();
                channels = spec.channels.count() as u16;
                rate = spec.rate;
                let mut sb = SampleBuffer::<f32>::new(buf.capacity() as u64, spec);
                sb.copy_interleaved_ref(buf);
                out.extend_from_slice(sb.samples());
            }
            // 壊れたフレームは飛ばして続ける(mp3 の先頭などでよくある)
            Err(Error::DecodeError(_)) => continue,
            Err(e) => return Err(format!("デコードに失敗: {e}")),
        }
    }
    if channels == 0 || rate == 0 {
        return Err("音声データが空です".to_owned());
    }
    Ok((out, channels, rate))
}

/// 音声ファイルを読む。WAV は hound、それ以外(FLAC・Ogg など)は symphonia で。
pub fn load_audio_file(path: &Path) -> Result<SampleData, String> {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if ext == "wav" {
        if let Ok(d) = load_wav(path) {
            return Ok(d);
        }
    }
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let (inter, ch, sr) = decode_audio(bytes, &ext)?;
    let ch = ch.max(1) as usize;
    if ch == 2 {
        let (l, r): (Vec<f32>, Vec<f32>) = inter
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| (c[0], c[1]))
            .unzip();
        return Ok(SampleData::stereo(&l, &r, sr as f32));
    }
    let frames = inter
        .chunks_exact(ch)
        .map(|c| c.iter().sum::<f32>() / ch as f32)
        .collect();
    Ok(SampleData::mono(frames, sr as f32))
}

/// ノートごとに決まった乱数(上位 16 ビット。SFZ の lorand / hirand で使う)
fn variant_hash(id: &glaux_core::NoteId, start: u64) -> u32 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in id.as_str().bytes().chain(start.to_le_bytes()) {
        h = (h ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3);
    }
    h ^= h >> 29;
    ((h as u32) >> 16) << 16
}

/// 内蔵の wavetable が、音声から作ったテーブル(`table` が素材の ID)を使っていればその素材
fn wavetable_asset(d: &glaux_core::Device) -> Option<AssetId> {
    match (&d.source, d.params.get("table")) {
        (glaux_core::PluginSource::Builtin { name }, Some(glaux_core::ParamValue::Enum(table)))
            if name == "wavetable" =>
        {
            AssetId::parse(table).ok()
        }
        _ => None,
    }
}

/// 内蔵の granular が粒を切り出す素材(`sample`)
fn granular_asset(d: &glaux_core::Device) -> Option<AssetId> {
    match (&d.source, d.params.get("sample")) {
        (
            glaux_core::PluginSource::Builtin { name },
            Some(glaux_core::ParamValue::Enum(sample)),
        ) if name == "granular" => AssetId::parse(sample).ok(),
        _ => None,
    }
}

/// 再生に使われている素材(音声クリップ・サンプラーの音源〈層を含む〉・音声から作ったウェーブテーブル・
/// グラニュラーの素材・畳み込みリバーブの残響)
fn used_assets(project: &Project) -> std::collections::HashSet<AssetId> {
    let mut used = std::collections::HashSet::new();
    let ir_of = |e: &Effect| match e.params.get("ir") {
        Some(glaux_core::ParamValue::Enum(ir)) => AssetId::parse(ir).ok(),
        _ => None,
    };
    for t in &project.tracks {
        for c in &t.clips {
            if let ClipContent::Audio { asset, .. } = &c.content {
                used.insert(asset.clone());
            }
        }
        for d in t.device.iter().chain(t.layers.iter().map(|l| &l.device)) {
            if let glaux_core::PluginSource::Sampler { asset } = &d.source {
                used.insert(asset.clone());
            }
            used.extend(wavetable_asset(d));
            used.extend(granular_asset(d));
        }
        used.extend(t.effects.iter().filter_map(ir_of));
    }
    used.extend(project.master.effects.iter().filter_map(ir_of));
    used
}

/// トラックの音源を焼き込む(サンプラーは SampleBank から波形を解決)。
fn bake_track_instrument(
    t: &glaux_core::Track,
    bank: &SampleBank,
    sample_rate: f32,
) -> InstrumentParams {
    match &t.device {
        Some(d) => bake_device_instrument(d, bank, sample_rate),
        None => glaux_dsp::bake_instrument(None).1,
    }
}

/// 音源 1 つを焼き込む(サンプラー・SoundFont・SFZ は SampleBank から波形を解決)。
fn bake_device_instrument(
    d: &glaux_core::Device,
    bank: &SampleBank,
    sample_rate: f32,
) -> InstrumentParams {
    match &d.source {
        glaux_core::PluginSource::Sampler { asset } => {
            // テンポ追従するなら伸縮済みの波形(同期で用意してある)
            let orig = glaux_dsp::sampler_orig_bpm(&d.params);
            let stretched = (orig > 0.0)
                .then(|| bank.get_sampler_stretched(asset, orig))
                .flatten();
            if let Some(data) = stretched.or_else(|| bank.get(asset)) {
                return InstrumentParams::Sampler(glaux_dsp::bake_sampler(
                    &d.params,
                    data.clone(),
                    sample_rate,
                ));
            }
            tracing::warn!("サンプル未読込のため subtractive で代用: {asset}");
        }
        glaux_core::PluginSource::Sfz { instrument, cc } => {
            if let Some(zones) = bank.get_sfz(instrument, cc) {
                return InstrumentParams::Sf2(glaux_dsp::bake_sf2(&d.params, zones.clone()));
            }
            tracing::warn!("SFZ 未読込のため subtractive で代用: {instrument}");
        }
        glaux_core::PluginSource::Sf2 {
            soundfont,
            bank: b,
            preset,
        } => {
            if let Some(zones) = bank.get_multi(soundfont, *b, *preset) {
                return InstrumentParams::Sf2(glaux_dsp::bake_sf2(&d.params, zones.clone()));
            }
            tracing::warn!("SoundFont 未読込のため subtractive で代用: {soundfont}");
        }
        glaux_core::PluginSource::Builtin { name } if name == "granular" => {
            // 粒を切り出す素材(無い・読めなければ無音)
            let data = granular_asset(d).and_then(|a| {
                let data = bank.get(&a).cloned();
                if data.is_none() {
                    tracing::warn!("グラニュラーの素材が未読込のため無音: {a}");
                }
                data
            });
            return InstrumentParams::Granular(glaux_dsp::bake_granular(&d.params, data));
        }
        glaux_core::PluginSource::Builtin { .. } => {
            // 音声から作ったウェーブテーブル(読めなければ内蔵の analog で鳴らす)
            if let Some(asset) = wavetable_asset(d) {
                let mut p = glaux_dsp::bake_instrument(Some(d)).1;
                match (&mut p, bank.get_table(&asset)) {
                    (InstrumentParams::Wavetable(w), Some(t)) => {
                        w.user = Some(glaux_dsp::UserTableRef(t.clone()));
                    }
                    _ => tracing::warn!("ウェーブテーブル未読込のため analog で代用: {asset}"),
                }
                return p;
            }
        }
        _ => {}
    }
    glaux_dsp::bake_instrument(Some(d)).1
}

pub fn db_to_amp(db: f32) -> f32 {
    10.0_f32.powf(db / 20.0)
}

pub fn pitch_to_freq(pitch: u8) -> f32 {
    440.0 * 2.0_f32.powf((pitch as f32 - 69.0) / 12.0)
}

/// 等パワーパン(モノラルの音を左右に置く)。pan は -1.0(L) ..= 1.0(R)。中央は左右とも -3dB
pub fn pan_gains(pan: f32) -> (f32, f32) {
    let t = (pan.clamp(-1.0, 1.0) + 1.0) * std::f32::consts::FRAC_PI_4;
    (t.cos(), t.sin())
}

/// バランス(ステレオの音の左右の釣り合い)。pan は -1.0(L) ..= 1.0(R)。
/// 中央は左右とも 0dB で、振った側はそのまま、反対側だけを下げる(半分で -3dB、端で無音)。
/// ステレオの音に等パワーのパンを使って中央を 0dB に持ち上げると、振った側が +3dB 大きくなってしまう
pub fn balance_gains(pan: f32) -> (f32, f32) {
    let p = pan.clamp(-1.0, 1.0);
    let down = |x: f32| (x * std::f32::consts::FRAC_PI_2).cos();
    if p >= 0.0 {
        (down(p), 1.0)
    } else {
        (1.0, down(-p))
    }
}

/// エフェクトを 1 つ焼き込む(CLAP は用意できたものだけ。無ければ None = 素通し)
fn bake_one(
    e: &Effect,
    sample_rate: f32,
    next_slot: &mut u32,
    resolve_track: &dyn Fn(&str) -> Option<u32>,
    plugin_slots: &HashMap<crate::plugins::PluginOwner, (u32, u64)>,
    conv: &ConvBuild,
) -> Option<BakedEffect> {
    if e.bypass {
        return None;
    }
    let plugin = match &e.source {
        glaux_core::PluginSource::Clap { .. } => {
            Some(*plugin_slots.get(&crate::plugins::PluginOwner::Effect(e.id.clone()))?)
        }
        _ => None,
    };
    let is_conv = is_convolution(e);
    let params = match plugin {
        Some(_) => EffectParams::External,
        // 畳み込みは本体を用意する(IR が無ければ素通し)
        None if is_conv => EffectParams::Convolution(conv.engine(e, sample_rate)?),
        None => glaux_dsp::bake_effect(e, sample_rate, resolve_track)?,
    };
    if *next_slot as usize >= MAX_EFFECT_SLOTS {
        tracing::warn!(
            "エフェクトが多すぎます({MAX_EFFECT_SLOTS} 超)。{} を無視",
            e.id
        );
        return None;
    }
    let slot = *next_slot;
    *next_slot += 1;
    let plugin_key = plugin
        .and_then(|_| e.sidechain_source())
        .and_then(resolve_track);
    Some(BakedEffect {
        params,
        slot,
        plugin,
        plugin_key,
    })
}

/// エフェクトのつながりを焼き込み、状態プールのスロットを割り当てる。
/// 鳴るエフェクトを処理の順に返し(ID 付き。オートメーションのスロット解決用)、
/// 分岐・合流・線の音量があれば、その段取りも返す(ただの直列なら None)。
fn bake_fx_plan(
    effects: &[Effect],
    links: &[glaux_core::FxLink],
    sample_rate: f32,
    next_slot: &mut u32,
    resolve_track: &dyn Fn(&str) -> Option<u32>,
    plugin_slots: &HashMap<crate::plugins::PluginOwner, (u32, u64)>,
    conv: &ConvBuild,
) -> (Vec<(glaux_core::FxId, BakedEffect)>, Option<FxGraphPlan>) {
    use glaux_core::model::routing::{processing_order, sounding};
    use glaux_core::FxNode;
    let order = processing_order(effects, links);
    let on = sounding(links);
    let mut baked: Vec<(glaux_core::FxId, BakedEffect)> = Vec::new();
    // 鳴るエフェクトの行き先: Some(k) = baked[k]、None = 素通し
    let mut real: HashMap<glaux_core::FxId, Option<usize>> = HashMap::new();
    for id in &order {
        let Some(e) = effects.iter().find(|e| &e.id == id) else {
            continue;
        };
        let b = if baked.len() < MAX_GRAPH_NODES {
            bake_one(e, sample_rate, next_slot, resolve_track, plugin_slots, conv)
        } else {
            tracing::warn!("つながったエフェクトが多すぎます({MAX_GRAPH_NODES} 超)。{id} は素通し");
            None
        };
        real.insert(id.clone(), b.as_ref().map(|_| baked.len()));
        if let Some(b) = b {
            baked.push((id.clone(), b));
        }
    }
    // ある口に入る音(素通しのものは、その先へ畳み込む)。重なった元は足し合わせる
    fn feeds(
        to: &FxNode,
        links: &[glaux_core::FxLink],
        on: &std::collections::HashSet<glaux_core::FxId>,
        real: &HashMap<glaux_core::FxId, Option<usize>>,
        memo: &mut HashMap<FxNode, Vec<(u16, f32)>>,
    ) -> Vec<(u16, f32)> {
        if let Some(v) = memo.get(to) {
            return v.clone();
        }
        let mut acc: Vec<(u16, f32)> = Vec::new();
        let mut add = |src: u16, amp: f32| match acc.iter_mut().find(|(s, _)| *s == src) {
            Some((_, a)) => *a += amp,
            None => acc.push((src, amp)),
        };
        for l in links.iter().filter(|l| &l.to == to) {
            let amp = db_to_amp(l.gain_db);
            match &l.from {
                FxNode::Input => add(0, amp),
                FxNode::Fx(id) if on.contains(id) => match real.get(id) {
                    Some(Some(k)) => add(*k as u16 + 1, amp),
                    Some(None) => {
                        for (src, a) in feeds(&l.from, links, on, real, memo) {
                            add(src, a * amp);
                        }
                    }
                    None => {}
                },
                // 入力から来ていない(鳴らない)ものや出口からの線は音を運ばない
                _ => {}
            }
        }
        memo.insert(to.clone(), acc.clone());
        acc
    }
    let mut memo = HashMap::new();
    let plan = FxGraphPlan {
        inputs: baked
            .iter()
            .map(|(id, _)| feeds(&FxNode::Fx(id.clone()), links, &on, &real, &mut memo))
            .collect(),
        output: feeds(&FxNode::Output, links, &on, &real, &mut memo),
    };
    // ただの直列(i 番目に入るのは i 番目の元だけ・量 1)なら、今までどおり順に通す
    let serial = plan
        .inputs
        .iter()
        .enumerate()
        .all(|(i, v)| v.as_slice() == [(i as u16, 1.0)])
        && plan.output.as_slice() == [(baked.len() as u16, 1.0)];
    (baked, (!serial).then_some(plan))
}

/// トラックの変調(LFO)を、オートメーションのレーンに焼き込む(同じつまみのレーンがあればその値を中心に揺らす)。
/// 1 周期 16 点以上の直線のレーンにし、つまみの範囲に収める。範囲の分からないつまみの変調は飛ばす。
/// CLAP のつまみは焼き込まない(値を書き換えない変調として [`PluginMod`] で送る)
pub fn modulated_lanes(
    t: &glaux_core::Track,
    project: &Project,
) -> Vec<glaux_core::AutomationLane> {
    use glaux_core::{AutomationLane, AutomationPoint, Curve};
    let mut lanes = t.automation.clone();
    for (target, (lo, hi, fixed)) in modulated_targets(t) {
        // CLAP のつまみは値を書き換えず、変調として別に送る([`plugin_mods`])
        if is_clap_path(&target) {
            continue;
        }
        let lane = lanes.iter().find(|l| l.target == target).cloned();
        let base = |tick: u64| {
            lane.as_ref()
                .and_then(|l| l.value_at(glaux_core::Tick(tick)))
                .unwrap_or(fixed)
        };
        let mods: Vec<&glaux_core::Modulator> =
            t.modulators.iter().filter(|m| m.target == target).collect();
        let points = lfo_offsets(&mods, project, false)
            .into_iter()
            .map(|(tick, off)| AutomationPoint {
                tick: glaux_core::Tick(tick),
                value: (base(tick) + off).clamp(lo, hi),
                curve: Curve::Linear,
            })
            .collect();
        lanes.retain(|l| l.target != target);
        lanes.push(AutomationLane { target, points });
    }
    lanes
}

/// CLAP のつまみ(`device/clap:<id>`・`fx/<id>/clap:<id>`)か
fn is_clap_path(p: &ParamPath) -> bool {
    matches!(p, ParamPath::Device { name } | ParamPath::Effect { name, .. } if name.starts_with("clap:"))
}

/// 変調の付いたつまみと、その範囲・置いた値(範囲の分からないつまみは除く)
fn modulated_targets(t: &glaux_core::Track) -> Vec<(ParamPath, (f64, f64, f64))> {
    use glaux_core::{ParamRange, ParamValue};
    let mut out: Vec<(ParamPath, (f64, f64, f64))> = Vec::new();
    for m in &t.modulators {
        let target = &m.target;
        if out.iter().any(|(p, _)| p == target) {
            continue;
        }
        // CLAP のつまみは Glaux が範囲を知らないので、変調に付けた範囲と中心を使う
        let clap_range = t
            .modulators
            .iter()
            .filter(|m| &m.target == target)
            .find_map(|m| m.range.map(|r| (r, m.center)));
        // つまみの説明(範囲・既定値)と、置いた値
        let (spec, set) = match target {
            ParamPath::Device { name } if name.starts_with("clap:") => {
                (None, t.device.as_ref().and_then(|d| d.params.get(name)))
            }
            ParamPath::Device { name } => {
                let dev = t
                    .device
                    .as_ref()
                    .and_then(|d| match &d.source {
                        glaux_core::PluginSource::Builtin { name } => Some(name.as_str()),
                        _ => None,
                    })
                    .unwrap_or(glaux_dsp::DEFAULT_INSTRUMENT);
                let spec = glaux_dsp::instrument_params(dev)
                    .and_then(|ss| ss.iter().find(|s| s.name == name.as_str()));
                (spec, t.device.as_ref().and_then(|d| d.params.get(name)))
            }
            ParamPath::Effect { id, name } => {
                let Some(fx) = t.effects.iter().find(|e| &e.id == id) else {
                    continue;
                };
                match &fx.source {
                    glaux_core::PluginSource::Builtin { name: fx_name } => {
                        let spec = glaux_dsp::effect_params_spec(fx_name)
                            .and_then(|ss| ss.iter().find(|s| s.name == name.as_str()));
                        (spec, fx.params.get(name))
                    }
                    _ if name.starts_with("clap:") => (None, fx.params.get(name)),
                    _ => continue,
                }
            }
            ParamPath::Track { .. } | ParamPath::Macro { .. } => continue,
        };
        let (lo, hi, default) = match (spec, clap_range) {
            (Some(spec), _) => match spec.range {
                ParamRange::Float {
                    min, max, default, ..
                } => (min, max, default),
                ParamRange::Int { min, max, default } => (min as f64, max as f64, default as f64),
                _ => continue,
            },
            (None, Some(((lo, hi), center))) => (lo, hi, center.unwrap_or(0.5 * (lo + hi))),
            (None, None) => continue,
        };
        let fixed = set.and_then(ParamValue::as_f64).unwrap_or(default);
        out.push((target.clone(), (lo, hi, fixed)));
    }
    out
}

/// 変調(LFO)を曲の頭から一定間隔で評価した (tick, ずれ)。`skip_per_note` なら音ごとの変調は足さない
fn lfo_offsets(
    mods: &[&glaux_core::Modulator],
    project: &Project,
    skip_per_note: bool,
) -> Vec<(u64, f64)> {
    let end = project.end().0 + glaux_core::PPQ * 8;
    let bpm0 = project.tempo_map.bpm_at(glaux_core::Tick(0));
    let mods: Vec<&glaux_core::Modulator> = mods
        .iter()
        .copied()
        .filter(|m| !(skip_per_note && m.per_note))
        .collect();
    // 周期(tick)。Hz は曲の頭のテンポで
    let period = |m: &glaux_core::Modulator| match &m.sync {
        Some(s) => glaux_core::meter::sync_ticks(s),
        None => glaux_core::PPQ as f64 * bpm0 / 60.0 / (m.rate_hz as f64).max(0.01),
    };
    let step = mods
        .iter()
        .map(|m| (period(m) / 16.0).max(10.0))
        .fold(f64::MAX, f64::min)
        .min(glaux_core::PPQ as f64) as u64;
    let mut points = Vec::new();
    let mut tick = 0u64;
    while tick <= end {
        let secs = project.tempo_map.tick_to_seconds(glaux_core::Tick(tick));
        let mut v = 0.0;
        for m in &mods {
            let cycles = match &m.sync {
                Some(_) => tick as f64 / period(m),
                None => secs * m.rate_hz as f64,
            } + m.phase as f64;
            v += m.depth * m.shape.at(cycles.fract(), cycles.floor() as i64);
        }
        points.push((tick, v));
        if mods.is_empty() {
            break;
        }
        tick += step.max(1);
    }
    points
}

/// 1 音ごとに頭から揺らす LFO(ノートの頭からの秒で評価する)
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NoteLfo {
    pub shape: glaux_core::LfoShape,
    /// 周期(Hz。テンポ同期は曲の頭のテンポで Hz にしたもの)
    pub hz: f32,
    pub depth: f32,
    pub phase: f32,
}

impl NoteLfo {
    /// ノートの頭から `secs` 秒のずれ
    pub fn at(&self, secs: f32) -> f32 {
        let cycles = (secs * self.hz + self.phase) as f64;
        (self.depth as f64 * self.shape.at(cycles.fract(), cycles.floor() as i64)) as f32
    }
}

/// CLAP のつまみの変調(焼き込み済み)。プラグインが非破壊の変調を受けるなら ParamMod でずれだけを送り、
/// 受けないなら 値(オートメーションか置いた値)+ ずれ を値として送る
#[derive(Clone, Debug, PartialEq)]
pub struct PluginMod {
    /// None = トラックの音源のプラグイン、Some = CLAP エフェクトの状態スロット
    pub fx_slot: Option<u32>,
    pub id: u32,
    /// トラック全体のずれ(サンプル位置ごと。音ごとの分は含めない)
    pub offsets: Vec<AutoPoint>,
    /// 音ごとに頭から揺らす分
    pub per_note: Vec<NoteLfo>,
    /// 値として送るときの元(オートメーションの点列。空なら `fixed`)と範囲
    pub base: Vec<AutoPoint>,
    pub fixed: f32,
    pub lo: f32,
    pub hi: f32,
}

/// トラックの CLAP のつまみの変調を焼き込む。`fx_slot` は CLAP エフェクトの ID → 状態スロット
fn plugin_mods(
    t: &glaux_core::Track,
    project: &Project,
    to_sample: &dyn Fn(Tick) -> u64,
    fx_slot: &dyn Fn(&glaux_core::FxId) -> Option<u32>,
) -> Vec<PluginMod> {
    let bpm0 = project.tempo_map.bpm_at(glaux_core::Tick(0));
    let mut out = Vec::new();
    for (target, (lo, hi, fixed)) in modulated_targets(t) {
        let (slot, name) = match &target {
            ParamPath::Device { name } if name.starts_with("clap:") => (None, name),
            ParamPath::Effect { id, name } if name.starts_with("clap:") => match fx_slot(id) {
                Some(s) => (Some(s), name),
                None => continue,
            },
            _ => continue,
        };
        let Some(id) = crate::plugins::parse_param_key(name) else {
            continue;
        };
        let mods: Vec<&glaux_core::Modulator> =
            t.modulators.iter().filter(|m| m.target == target).collect();
        // 音ごとの変調はプラグインの音源だけ(エフェクトにはノートが無いのでトラック全体で揺らす)
        let per_note_ok = slot.is_none();
        let offsets = lfo_offsets(&mods, project, per_note_ok)
            .into_iter()
            .map(|(tick, v)| AutoPoint {
                sample: to_sample(Tick(tick)),
                value: v as f32,
                curve: glaux_core::Curve::Linear,
            })
            .collect();
        let per_note = if per_note_ok {
            mods.iter()
                .filter(|m| m.per_note)
                .map(|m| NoteLfo {
                    shape: m.shape,
                    hz: match &m.sync {
                        Some(s) => {
                            (bpm0 / 60.0 * glaux_core::PPQ as f64
                                / glaux_core::meter::sync_ticks(s).max(1.0))
                                as f32
                        }
                        None => m.rate_hz,
                    },
                    depth: m.depth as f32,
                    phase: m.phase,
                })
                .collect()
        } else {
            vec![]
        };
        let base = t
            .automation
            .iter()
            .find(|l| l.target == target)
            .map(|l| {
                let mut pts: Vec<AutoPoint> = l
                    .points
                    .iter()
                    .map(|p| AutoPoint {
                        sample: to_sample(p.tick),
                        value: p.value as f32,
                        curve: p.curve,
                    })
                    .collect();
                pts.sort_by_key(|p| p.sample);
                pts
            })
            .unwrap_or_default();
        out.push(PluginMod {
            fx_slot: slot,
            id,
            offsets,
            per_note,
            base,
            fixed: fixed as f32,
            lo: lo as f32,
            hi: hi as f32,
        });
    }
    out
}

/// 1 トラック分のノートの展開(開始順・ラウンドロビン・レガートのつなぎと、発音内容のハッシュの途中経過)。
/// イベントの `track` は 0(1 列に並べるときに今の添字に書き換える)、`expr` はこのトラックの `exprs` の添字
#[derive(Clone)]
struct TrackNotes {
    events: Vec<NoteEvent>,
    exprs: Vec<NoteExpr>,
    content: std::collections::hash_map::DefaultHasher,
}

/// MIDI クリップのノートを、トラック 1 本分の再生イベントに展開する。`drum` のトラックはレガートでつながない
fn build_track_notes(
    project: &Project,
    sample_rate: f64,
    track: &glaux_core::Track,
    drum: bool,
) -> TrackNotes {
    let to_sample =
        |tick: Tick| -> u64 { (project.tempo_map.tick_to_seconds(tick) * sample_rate) as u64 };
    let mut events = Vec::new();
    let mut exprs: Vec<NoteExpr> = Vec::new();
    for clip in &track.clips {
        if !matches!(clip.content, ClipContent::Midi { .. }) {
            continue;
        }
        // クリップ外の切り捨て・ループの繰り返し展開は core の playback_notes に任せる
        for note in &clip.playback_notes() {
            let dur = note.dur;
            let start_tick = clip.start + note.pos;
            let start = to_sample(start_tick);
            let mut end = to_sample(start_tick + dur).max(start + 1);
            // スタッカートは音価の半分で切る(歯切れの表現)
            if note.articulation == glaux_core::Articulation::Staccato {
                end = start + ((end - start) / 2).max(1);
            }
            // ピッチカーブ: 相対 tick → ノート先頭からのサンプル数(テンポ考慮)
            let curve_pts: Vec<(f32, f32, glaux_core::CurveShape)> = note
                .pitch_curve
                .iter()
                .map(|p| {
                    let at = to_sample(start_tick + p.tick).saturating_sub(start) as f32;
                    (at, p.cents, p.shape)
                })
                .collect();
            // 音量・明るさの曲線: 相対 tick → ノート先頭からのサンプル数
            let expr_curve = |c: &[glaux_core::CurvePoint]| {
                let pts: Vec<(f32, f32, glaux_core::CurveShape)> = c
                    .iter()
                    .map(|p| {
                        let at = to_sample(start_tick + p.tick).saturating_sub(start) as f32;
                        (at, p.value, p.shape)
                    })
                    .collect();
                glaux_dsp::PitchCurve::from_shaped(&pts)
            };
            // ビブラート: ms → サンプル
            let ms = |x: f32| (x as f64 * 0.001 * sample_rate) as f32;
            let vibrato = note
                .vibrato
                .map_or(Default::default(), |v| glaux_dsp::VibratoSpec {
                    cents: v.depth_cents,
                    rate: v.rate_hz,
                    rate_end: v.rate_end_hz.unwrap_or(v.rate_hz),
                    delay: ms(v.delay_ms),
                    fade_in: ms(v.fade_in_ms),
                    fade_out: ms(v.fade_out_ms),
                    len: (end - start) as f32,
                });
            let x = NoteExpr {
                curve: glaux_dsp::PitchCurve::from_shaped(&curve_pts),
                vibrato,
                shape: glaux_dsp::NoteShape::new(
                    expr_curve(&note.volume_curve),
                    expr_curve(&note.brightness_curve),
                ),
            };
            let expr = if x.is_none() {
                NO_EXPR
            } else {
                exprs.push(x);
                (exprs.len() - 1) as u32
            };
            events.push(NoteEvent {
                start,
                end,
                freq: pitch_to_freq(note.pitch),
                pitch: note.pitch,
                amp: note.vel as f32 / 127.0,
                track: 0,
                articulation: note.articulation,
                expr,
                fade_in: 0,
                fade_out: 0,
                glide: note.glide_ms.map_or(0.0, |ms| ms / 1000.0),
                choke: 0,
                legato_prev: NO_LEGATO,
                variant: variant_hash(&note.id, start),
            });
        }
    }
    events.sort_by_key(|e| e.start);
    // ラウンドロビン: 同じ音高の何回目か(曲の頭から数える。書き出しでも同じになる)
    {
        let mut count: HashMap<u8, u32> = HashMap::new();
        for e in events.iter_mut() {
            let c = count.entry(e.pitch).or_insert(0);
            e.variant = (e.variant & 0xFFFF_0000) | (*c & 0xFFFF);
            *c += 1;
        }
    }
    let settings = (!drum).then(|| LegatoSettings {
        xfade: track
            .legato_ms
            .map_or(LEGATO_XFADE_SEC, |ms| ms as f64 / 1000.0),
        glide: track
            .glide_ms
            .map_or(PORTAMENTO_SEC, |ms| ms as f64 / 1000.0),
    });
    link_legato(&mut events, &mut exprs, sample_rate, &|_| settings);
    // 発音内容のハッシュ(再生中の編集で、変わっていないトラックの音を切らないため)
    let mut content = std::collections::hash_map::DefaultHasher::new();
    {
        use std::hash::Hash;
        let h = &mut content;
        for e in &events {
            (e.start, e.end, e.pitch, e.freq.to_bits(), e.amp.to_bits()).hash(h);
            (
                e.articulation as u8,
                e.fade_in,
                e.fade_out,
                e.glide.to_bits(),
                e.choke,
            )
                .hash(h);
            let curve = &exprs.get(e.expr as usize).unwrap_or(&EMPTY_EXPR).curve;
            for (t, c) in &curve.pts[..curve.len as usize] {
                (t.to_bits(), c.to_bits()).hash(h);
            }
        }
    }
    TrackNotes {
        events,
        exprs,
        content,
    }
}

type ContentHashers = Vec<std::collections::hash_map::DefaultHasher>;

/// トラックごとの展開を 1 列に並べる: 開始順、同じなら上のトラックから(全部を並べてから
/// 安定ソートしたのと同じ順)。イベントの `track` を今の添字に、表情の添字を通しの番号に直す
fn merge_notes(parts: &[&TrackNotes]) -> (Vec<NoteEvent>, Vec<NoteExpr>, ContentHashers) {
    use std::cmp::Reverse;
    let total: usize = parts.iter().map(|p| p.events.len()).sum();
    let mut events = Vec::with_capacity(total);
    let mut exprs = Vec::with_capacity(parts.iter().map(|p| p.exprs.len()).sum());
    let mut offsets = Vec::with_capacity(parts.len());
    for p in parts {
        offsets.push(exprs.len() as u32);
        exprs.extend_from_slice(&p.exprs);
    }
    // (開始, トラック, そのトラックの中の番号) の小さい順
    let mut heap: std::collections::BinaryHeap<Reverse<(u64, usize, usize)>> = parts
        .iter()
        .enumerate()
        .filter_map(|(t, p)| p.events.first().map(|e| Reverse((e.start, t, 0))))
        .collect();
    while let Some(Reverse((_, t, k))) = heap.pop() {
        let mut e = parts[t].events[k];
        e.track = t as u32;
        if e.expr != NO_EXPR {
            e.expr += offsets[t];
        }
        events.push(e);
        if let Some(next) = parts[t].events.get(k + 1) {
            heap.push(Reverse((next.start, t, k + 1)));
        }
    }
    let content = parts.iter().map(|p| p.content.clone()).collect();
    (events, exprs, content)
}

/// MIDI クリップのノートを再生イベントに展開する(トラックごとに展開して並べる)。
/// 返すのは (イベント, 表情, トラックごとの発音内容のハッシュの途中経過)
fn build_notes(
    project: &Project,
    sample_rate: f64,
    tracks: &[TrackMix],
) -> (Vec<NoteEvent>, Vec<NoteExpr>, ContentHashers) {
    let parts: Vec<TrackNotes> = project
        .tracks
        .iter()
        .zip(tracks)
        .map(|(t, m)| build_track_notes(project, sample_rate, t, is_drum(m)))
        .collect();
    merge_notes(&parts.iter().collect::<Vec<_>>())
}

/// ノートの展開結果の使い回し。トラックごとに覚え、クリップ・つなぎの設定が変わったトラックだけ
/// 展開し直す(テンポ・サンプルレートが変われば全部)。ノートに関わらない変更(フェーダー・パン・
/// エフェクトなど)では、並べた後のイベント列もそのまま共有する。
/// 再生エンジンが 1 つ持つ([`build_playback_data_cached`])
#[derive(Default)]
pub struct NoteCache {
    /// 全トラックの展開に効くもの(サンプルレート, ppq, テンポマップ)
    global: Option<(f64, u64, glaux_core::TempoMap)>,
    /// トラック ID → (展開に効くものの鍵, 展開)。クリップそのものは持たない
    tracks: HashMap<glaux_core::TrackId, (TrackNotesKey, Arc<TrackNotes>)>,
    /// 最後に並べたもの(並べた元のトラックの展開, イベント, 表情, ハッシュ)
    merged: Option<MergedNotes>,
}

struct MergedNotes {
    parts: Vec<Arc<TrackNotes>>,
    events: Arc<Vec<NoteEvent>>,
    exprs: Arc<Vec<NoteExpr>>,
    content: ContentHashers,
}

fn is_drum(m: &TrackMix) -> bool {
    matches!(m.instrument, glaux_dsp::InstrumentParams::Drum(_))
}

impl NoteCache {
    fn get(
        &mut self,
        project: &Project,
        sample_rate: f64,
        tracks: &[TrackMix],
    ) -> (Arc<Vec<NoteEvent>>, Arc<Vec<NoteExpr>>, ContentHashers) {
        let same_global = self.global.as_ref().is_some_and(|(sr, ppq, tempo)| {
            *sr == sample_rate && *ppq == project.ppq && *tempo == project.tempo_map
        });
        if !same_global {
            self.global = Some((sample_rate, project.ppq, project.tempo_map.clone()));
            self.tracks.clear();
            self.merged = None;
        }
        let parts: Vec<Arc<TrackNotes>> = project
            .tracks
            .iter()
            .zip(tracks)
            .map(|(t, m)| {
                let drum = is_drum(m);
                let key = TrackNotesKey::new(&t.clips, t.legato_ms, t.glide_ms, drum);
                if let Some((k, notes)) = self.tracks.get(&t.id) {
                    if *k == key {
                        return notes.clone();
                    }
                }
                let notes = Arc::new(build_track_notes(project, sample_rate, t, drum));
                self.tracks.insert(t.id.clone(), (key, notes.clone()));
                notes
            })
            .collect();
        // 消えたトラックの分は忘れる
        if self.tracks.len() > project.tracks.len() {
            let ids: std::collections::HashSet<&glaux_core::TrackId> =
                project.tracks.iter().map(|t| &t.id).collect();
            self.tracks.retain(|id, _| ids.contains(id));
        }
        // どのトラックの展開も並べ順も同じなら、並べたものをそのまま使う
        if let Some(m) = &self.merged {
            if m.parts.len() == parts.len()
                && m.parts.iter().zip(&parts).all(|(a, b)| Arc::ptr_eq(a, b))
            {
                return (m.events.clone(), m.exprs.clone(), m.content.clone());
            }
        }
        let (events, exprs, content) = merge_notes(&parts.iter().map(|p| &**p).collect::<Vec<_>>());
        let m = MergedNotes {
            parts,
            events: Arc::new(events),
            exprs: Arc::new(exprs),
            content,
        };
        let out = (m.events.clone(), m.exprs.clone(), m.content.clone());
        self.merged = Some(m);
        out
    }
}

pub fn build_playback_data(project: &Project, sample_rate: f64, bank: &SampleBank) -> PlaybackData {
    build_inner(project, sample_rate, bank, None)
}

/// [`build_playback_data`] の、ノートの展開結果を `cache` と使い回す版(再生エンジン用)
pub fn build_playback_data_cached(
    project: &Project,
    sample_rate: f64,
    bank: &SampleBank,
    cache: &mut NoteCache,
) -> PlaybackData {
    build_inner(project, sample_rate, bank, Some(cache))
}

fn build_inner(
    project: &Project,
    sample_rate: f64,
    bank: &SampleBank,
    note_cache: Option<&mut NoteCache>,
) -> PlaybackData {
    let any_solo = project.tracks.iter().any(|t| t.solo);
    let to_sample =
        |tick: Tick| -> u64 { (project.tempo_map.tick_to_seconds(tick) * sample_rate) as u64 };

    // サイドチェインの source(トラック ID)→ index 解決
    let resolve_track = |id: &str| -> Option<u32> {
        project
            .tracks
            .iter()
            .position(|t| t.id.as_str() == id)
            .map(|i| i as u32)
    };

    // track/volume_db・track/pan のレーンをサンプル位置に焼き込む
    let bake_lane = |t: &glaux_core::Track, name: &str| -> Vec<AutoPoint> {
        let mut points: Vec<AutoPoint> = t
            .automation
            .iter()
            .find(|lane| matches!(&lane.target, ParamPath::Track { name: n } if n == name))
            .map(|lane| {
                lane.points
                    .iter()
                    .map(|p| AutoPoint {
                        sample: to_sample(p.tick),
                        value: p.value as f32,
                        curve: p.curve,
                    })
                    .collect()
            })
            .unwrap_or_default();
        points.sort_by_key(|p| p.sample);
        points
    };

    // device/<param> のレーンをまとめて焼き込む(値は raw のまま。適用は再生時)
    let bake_device_lanes = |t: &glaux_core::Track| -> Vec<(String, Vec<AutoPoint>)> {
        t.automation
            .iter()
            .filter_map(|lane| {
                let ParamPath::Device { name } = &lane.target else {
                    return None;
                };
                // CLAP プラグインのパラメータは別に扱う(plugin_auto)
                if lane.points.is_empty() || name.starts_with("clap:") {
                    return None;
                }
                let mut points: Vec<AutoPoint> = lane
                    .points
                    .iter()
                    .map(|p| AutoPoint {
                        sample: to_sample(p.tick),
                        value: p.value as f32,
                        curve: p.curve,
                    })
                    .collect();
                points.sort_by_key(|p| p.sample);
                Some((name.clone(), points))
            })
            .collect()
    };

    // fx/<id>/<param> のレーンを、焼いたエフェクトのスロットに解決する
    // (バイパス中・未知のエフェクトのレーンは鳴らさない)
    let bake_fx_lanes = |lanes: &[glaux_core::AutomationLane],
                         chain: &[(glaux_core::FxId, BakedEffect)]|
     -> Vec<(u32, String, Vec<AutoPoint>)> {
        lanes
            .iter()
            .filter_map(|lane| {
                let ParamPath::Effect { id, name } = &lane.target else {
                    return None;
                };
                let (_, baked) = chain.iter().find(|(fid, _)| fid == id)?;
                if lane.points.is_empty() {
                    return None;
                }
                let mut points: Vec<AutoPoint> = lane
                    .points
                    .iter()
                    .map(|p| AutoPoint {
                        sample: to_sample(p.tick),
                        value: p.value as f32,
                        curve: p.curve,
                    })
                    .collect();
                points.sort_by_key(|p| p.sample);
                Some((baked.slot, name.clone(), points))
            })
            .collect()
    };

    let mut next_slot: u32 = 0;
    let mut gr_effects = Vec::new();
    let conv = ConvBuild {
        bank,
        out: std::cell::RefCell::new(Vec::new()),
    };
    let routing_ok = glaux_core::routing_error(&project.tracks).is_none();
    // 送り・出力先に使えるバスの添字(先頭 MAX_TRACKS 本のうち)
    let bus_index = |id: &glaux_core::TrackId| -> Option<usize> {
        project
            .tracks
            .iter()
            .position(|x| &x.id == id && x.kind == glaux_core::TrackKind::Bus)
            .filter(|i| *i < MAX_TRACKS)
    };
    // ソロにしたバスへ流れ込むトラック(上流をたどる)も鳴らす
    let solo_upstream: std::collections::HashSet<usize> = {
        let mut set: std::collections::HashSet<usize> = project
            .tracks
            .iter()
            .enumerate()
            .filter(|(_, t)| t.solo && t.kind == glaux_core::TrackKind::Bus)
            .map(|(i, _)| i)
            .collect();
        if routing_ok {
            loop {
                let before = set.len();
                for (i, t) in project.tracks.iter().enumerate() {
                    let feeds = t
                        .output
                        .iter()
                        .chain(t.sends.iter().map(|s| &s.target))
                        .filter_map(&bus_index)
                        .any(|b| set.contains(&b));
                    if feeds {
                        set.insert(i);
                    }
                }
                if set.len() == before {
                    break;
                }
            }
        }
        set
    };
    // サイドチェインの元のトラック(sidechain・dynamic_eq・vocoder・gate とプラグインの source。外したエフェクトは除く)
    let key_sources: std::collections::HashSet<usize> = project
        .tracks
        .iter()
        .flat_map(|t| t.effects.iter())
        .chain(project.master.effects.iter())
        .filter(|e| !e.bypass && !e.ui.parked)
        .filter(|e| match &e.source {
            glaux_core::PluginSource::Builtin { name } => {
                ["sidechain", "dynamic_eq", "vocoder", "gate"].contains(&name.as_str())
            }
            glaux_core::PluginSource::Clap { .. } => true,
            _ => false,
        })
        .filter_map(|e| resolve_track(e.sidechain_source()?).map(|i| i as usize))
        .collect();
    let mut tracks: Vec<TrackMix> = project
        .tracks
        .iter()
        .enumerate()
        .map(|(ti, t)| {
            // マクロを焼き込み、変調(LFO)をオートメーションのレーンに焼き込んだトラック(無ければそのまま)。
            // ここ(設定側)ではノートを使わないので、クリップは写さない
            let with_macros = t.with_macros_applied();
            let t: &glaux_core::Track = &with_macros;
            let modulated;
            let t = if t.modulators.is_empty() {
                t
            } else {
                modulated = glaux_core::Track {
                    automation: modulated_lanes(t, project),
                    ..t.shell()
                };
                &modulated
            };
            let (pl, pr) = pan_gains(t.pan);
            let gain = db_to_amp(t.volume_db);
            let instrument = bake_track_instrument(t, bank, sample_rate as f32);
            let layers: Vec<LayerMix> = t
                .layers
                .iter()
                .filter(|l| !l.mute)
                .map(|l| {
                    let g = db_to_amp(l.volume_db);
                    let (bl, br) = balance_gains(l.pan);
                    LayerMix {
                        instrument: bake_device_instrument(&l.device, bank, sample_rate as f32),
                        mid: g * (bl + br) * 0.5,
                        side: g * (bl - br) * 0.5,
                        transpose: l.transpose,
                        key: (l.key_lo, l.key_hi),
                        vel: (l.vel_lo, l.vel_hi),
                    }
                })
                .collect();
            let (chain, fx_graph) = bake_fx_plan(
                &t.effects,
                &t.links(),
                sample_rate as f32,
                &mut next_slot,
                &resolve_track,
                &bank.plugin_slots,
                &conv,
            );
            note_gr_effects(&mut gr_effects, &chain);
            let fx_auto = bake_fx_lanes(&t.automation, &chain);
            let plugin_mods = plugin_mods(t, project, &to_sample, &|id| {
                chain
                    .iter()
                    .find(|(f, b)| f == id && b.plugin.is_some())
                    .map(|(_, b)| b.slot)
            });
            // バスはソロの影響を受けない(ソロにしたトラックのリバーブが消えないように)
            let audible = !t.mute
                && !t.reference
                && (!any_solo
                    || t.solo
                    || t.kind == glaux_core::TrackKind::Bus
                    || solo_upstream.contains(&ti));
            TrackMix {
                gain_l: gain * pl,
                gain_r: gain * pr,
                audible,
                key_only: !audible
                    && !t.mute
                    && t.kind != glaux_core::TrackKind::Bus
                    && key_sources.contains(&ti),
                base_amp: gain,
                base_pan: t.pan,
                vol_db_auto: bake_lane(t, "volume_db"),
                pan_auto: bake_lane(t, "pan"),
                cc_auto: [bake_lane(t, "cc1"), bake_lane(t, "cc11")],
                device_auto: bake_device_lanes(t),
                fx_auto,
                instrument,
                layers,
                effects: chain.into_iter().map(|(_, b)| b).collect(),
                fx_graph,
                is_bus: t.kind == glaux_core::TrackKind::Bus,
                stereo: false,
                // ルーティングが壊れている(古いファイルなどで輪になっている)ときは、出力はマスターへ、
                // バスからの送りは無しにして鳴らす
                sends: if t.kind == glaux_core::TrackKind::Bus && !routing_ok {
                    vec![]
                } else {
                    t.sends
                        .iter()
                        .filter_map(|snd| {
                            let target = bus_index(&snd.target)?;
                            (target != ti).then_some(SendMix {
                                target: target as u32,
                                amp: db_to_amp(snd.level_db),
                                pre_fader: snd.pre_fader,
                            })
                        })
                        .collect()
                },
                output: t
                    .output
                    .as_ref()
                    .filter(|_| routing_ok)
                    .and_then(&bus_index)
                    .filter(|b| *b != ti)
                    .map(|b| b as u32),
                plugin: bank
                    .plugin_slots
                    .get(&crate::plugins::PluginOwner::Track(t.id.clone()))
                    .copied(),
                plugin_auto: t
                    .automation
                    .iter()
                    .filter_map(|lane| {
                        let ParamPath::Device { name } = &lane.target else {
                            return None;
                        };
                        let id = crate::plugins::parse_param_key(name)?;
                        let mut points: Vec<AutoPoint> = lane
                            .points
                            .iter()
                            .map(|p| AutoPoint {
                                sample: to_sample(p.tick),
                                value: p.value as f32,
                                curve: p.curve,
                            })
                            .collect();
                        points.sort_by_key(|p| p.sample);
                        (!points.is_empty()).then_some((id, points))
                    })
                    .take(crate::render::MAX_PLUGIN_LANES)
                    .collect(),
                plugin_mods,
                ident: 0,
                content: 0,
            }
        })
        .collect();
    let (master_chain, master_fx_graph) = bake_fx_plan(
        &project.master.effects,
        &project.master.links(),
        sample_rate as f32,
        &mut next_slot,
        &resolve_track,
        &bank.plugin_slots,
        &conv,
    );
    note_gr_effects(&mut gr_effects, &master_chain);
    let master_fx_auto = bake_fx_lanes(&project.master.automation, &master_chain);
    let master_vol_auto: Vec<AutoPoint> = {
        let mut points: Vec<AutoPoint> = project
            .master
            .automation
            .iter()
            .find(|l| matches!(&l.target, ParamPath::Track { name } if name == "volume_db"))
            .map(|l| {
                l.points
                    .iter()
                    .map(|p| AutoPoint {
                        sample: to_sample(p.tick),
                        value: p.value as f32,
                        curve: p.curve,
                    })
                    .collect()
            })
            .unwrap_or_default();
        points.sort_by_key(|p| p.sample);
        points
    };
    let master_effects: Vec<BakedEffect> = master_chain.into_iter().map(|(_, b)| b).collect();

    let mut audio_events = Vec::new();
    let mut reference = Vec::new();
    for (ti, track) in project.tracks.iter().enumerate() {
        if track.reference {
            // 参考曲は曲の音に混ぜない(聴き比べのときだけレンダラが別に鳴らす)
            if track.mute {
                continue;
            }
            for clip in &track.clips {
                if let ClipContent::Audio {
                    asset,
                    offset_samples,
                    gain_db,
                    reverse,
                    pitch_semitones,
                    ..
                } = &clip.content
                {
                    let Some(data) = bank.get(asset) else {
                        continue;
                    };
                    // 逆再生・音程のずらし・ワープは作り直した波形で(テンポ追従だけなら、参考曲は元の速さのまま)
                    let warped = clip
                        .source_curve(&project.tempo_map, data.sample_rate as f64)
                        .is_some_and(|c| c.is_warped());
                    let plain = !reverse && *pitch_semitones == 0.0 && !warped;
                    let (data, offset) = match bank.get_stretched(project, clip) {
                        Some(w) if !plain => (&w.data, w.offset),
                        _ => (data, *offset_samples as f64),
                    };
                    let start = to_sample(clip.start);
                    reference.push(RefClip {
                        start,
                        end: to_sample(clip.start + clip.length).max(start + 1),
                        data: data.clone(),
                        offset,
                        rate: data.sample_rate as f64 / sample_rate,
                        gain: db_to_amp(*gain_db) * db_to_amp(track.volume_db),
                    });
                }
            }
            continue;
        }
        for clip in &track.clips {
            if let ClipContent::Audio {
                asset,
                offset_samples,
                gain_db,
                fade_in_ms,
                fade_out_ms,
                fade_in_curve,
                fade_out_curve,
                ..
            } = &clip.content
            {
                let Some(data) = bank.get(asset) else {
                    tracing::warn!("音声クリップの波形が未読込のため鳴らしません: {asset}");
                    continue;
                };
                // テンポ追従・逆再生・音程のずらし: 作り直した波形をクリップ先頭から鳴らす
                let (data, offset) = match bank.get_stretched(project, clip) {
                    Some(w) => (&w.data, w.offset),
                    None => (data, *offset_samples as f64),
                };
                let start = to_sample(clip.start);
                let end = to_sample(clip.start + clip.length).max(start + 1);
                audio_events.push(AudioEvent {
                    start,
                    end,
                    track: ti as u32,
                    data: data.clone(),
                    offset,
                    rate: data.sample_rate as f64 / sample_rate,
                    gain: db_to_amp(*gain_db),
                    fade_in: (*fade_in_ms as f64 * 0.001 * sample_rate) as u64,
                    fade_out: (*fade_out_ms as f64 * 0.001 * sample_rate) as u64,
                    fade_in_curve: *fade_in_curve,
                    fade_out_curve: *fade_out_curve,
                });
            }
        }
    }
    let (events, exprs, content) = match note_cache {
        Some(cache) => cache.get(project, sample_rate, &tracks),
        None => {
            let (events, exprs, content) = build_notes(project, sample_rate, &tracks);
            (Arc::new(events), Arc::new(exprs), content)
        }
    };
    // トラックの識別子と発音内容のハッシュ(再生中の編集で、変わっていないトラックの音を切らないため)
    {
        use std::hash::{Hash, Hasher};
        for ((m, t), mut c) in tracks.iter_mut().zip(&project.tracks).zip(content) {
            let kind = std::mem::discriminant(&m.instrument);
            let mut h = std::collections::hash_map::DefaultHasher::new();
            (&t.id, kind).hash(&mut h);
            m.ident = h.finish();
            kind.hash(&mut c);
            // 層が変われば鳴らし直す(鳴っている層のボイスは層の番号で楽器を引くため)
            for l in &m.layers {
                (
                    std::mem::discriminant(&l.instrument),
                    l.transpose,
                    l.key,
                    l.vel,
                )
                    .hash(&mut c);
            }
            // ソロ・ミュートで聞こえる・聞こえないが変わったら鳴らし直す(聞こえなくなったトラックの
            // 鳴っている音を短いフェードで止め、聞こえるようになったトラックは位置をまたぐ音を途中から鳴らす)
            m.audible.hash(&mut c);
            m.key_only.hash(&mut c);
            m.content = c.finish();
        }
    }
    audio_events.sort_by_key(|e| e.start);
    for ev in &audio_events {
        if ev.data.side.is_some() {
            if let Some(t) = tracks.get_mut(ev.track as usize) {
                t.stereo = true;
            }
        }
    }
    // ステレオで鳴らすサンプラー(ステレオ素材)と、左右のマイクで録った音の生楽器も、
    // 音声クリップと同じくパンを左右バランスとして掛ける
    for t in tracks.iter_mut() {
        t.stereo |= match &t.instrument {
            InstrumentParams::Sampler(p) => p.stereo && p.data.side.is_some(),
            InstrumentParams::AcousticString(_)
            | InstrumentParams::AcousticBow(_)
            | InstrumentParams::AcousticWind(_)
            | InstrumentParams::AcousticPerc(_) => true,
            _ => false,
        };
    }
    let end_sample = events
        .iter()
        .map(|e| e.end)
        .chain(audio_events.iter().map(|e| e.end))
        .max()
        .unwrap_or(0);

    let tempo = project
        .tempo_map
        .events()
        .iter()
        .map(|ev| TempoSeg {
            sample: to_sample(ev.tick),
            tick: ev.tick.0,
            samples_per_tick: sample_rate * 60.0 / (ev.bpm * project.ppq as f64),
        })
        .collect();

    let sigs = project
        .time_sig_map
        .iter()
        .map(|e| (e.tick.0, e.num, e.den))
        .collect();

    let data = PlaybackData {
        events,
        exprs,
        audio_events,
        master_effects,
        master_fx_graph,
        master_amp: db_to_amp(project.master.volume_db),
        master_vol_auto,
        master_fx_auto,
        end_sample,
        sample_rate,
        tempo,
        sigs,
        conv: conv.out.into_inner(),
        order: routing_order(&tracks),
        tracks,
        reference,
        gr_effects,
    };
    let strings = crate::render::string_owners(&data).count();
    if strings > crate::render::MAX_STRING_STAGES {
        tracing::warn!(
            "生楽器(acoustic_string・acoustic_bow・acoustic_wind・acoustic_perc)のトラック・層が {strings} 個あります。{} 個を越えた分は、胴とマイクを通さない音で鳴ります",
            crate::render::MAX_STRING_STAGES
        );
    }
    data
}

/// ゲインリダクションを測れるエフェクトのスロットと ID を控える
fn note_gr_effects(
    out: &mut Vec<(u32, glaux_core::FxId)>,
    chain: &[(glaux_core::FxId, BakedEffect)],
) {
    out.extend(
        chain
            .iter()
            .filter(|(_, b)| b.params.has_gain_reduction())
            .map(|(id, b)| (b.slot, id.clone())),
    );
}

/// トラックを処理する順を決める(先頭 [`MAX_TRACKS`] 本)。出力先・送り先のバスは送る側より後、
/// サイドチェインのキーにバスを使うトラックはそのバスより後(できる範囲で。輪になるならキーの順は諦めて
/// 1 ブロック前の音を使う)。同じ条件なら元の並び(通常のトラックはバスより先)
pub fn routing_order(tracks: &[TrackMix]) -> Vec<u32> {
    let n = tracks.len().min(MAX_TRACKS);
    let feed = |t: &TrackMix| -> Vec<usize> {
        t.output
            .iter()
            .chain(t.sends.iter().map(|s| &s.target))
            .map(|b| *b as usize)
            .filter(|b| *b < n)
            .collect()
    };
    let keys = |t: &TrackMix| -> Vec<usize> {
        t.effects
            .iter()
            .filter_map(BakedEffect::key_source)
            .map(|k| k as usize)
            .filter(|k| *k < n && tracks[*k].is_bus)
            .collect()
    };
    let sort = |with_keys: bool| -> Option<Vec<u32>> {
        // edges[a] に b があれば a を b より先に
        let mut edges: Vec<Vec<usize>> = vec![vec![]; n];
        for (i, t) in tracks.iter().take(n).enumerate() {
            edges[i].extend(feed(t));
            if with_keys {
                for k in keys(t) {
                    if k != i {
                        edges[k].push(i);
                    }
                }
            }
        }
        let mut indeg = vec![0usize; n];
        for e in &edges {
            for &b in e {
                indeg[b] += 1;
            }
        }
        let mut done = vec![false; n];
        let mut out = Vec::with_capacity(n);
        while out.len() < n {
            // 入ってくる線の無いもののうち、通常のトラックを先に、その中では元の並び順で
            let next = (0..n)
                .filter(|&i| !done[i] && indeg[i] == 0)
                .min_by_key(|&i| (tracks[i].is_bus, i))?;
            done[next] = true;
            out.push(next as u32);
            for &b in &edges[next] {
                indeg[b] -= 1;
            }
        }
        Some(out)
    };
    sort(true)
        .or_else(|| sort(false))
        .unwrap_or_else(|| default_order(tracks))
}

/// 既定の処理順: 通常のトラック → バス(送り・出力先の無い古いデータと同じ)
pub fn default_order(tracks: &[TrackMix]) -> Vec<u32> {
    let n = tracks.len().min(MAX_TRACKS) as u32;
    (0..n)
        .filter(|&i| !tracks[i as usize].is_bus)
        .chain((0..n).filter(|&i| tracks[i as usize].is_bus))
        .collect()
}

#[cfg(test)]
mod tests {

    #[test]
    fn transport_follows_tempo_bars_and_meter_changes() {
        // 120 BPM(4 分 = 0.5 秒 = 24000 サンプル、1 tick = 25 サンプル)、2 小節の 4/4 の後に 3/4
        let d = PlaybackData {
            tempo: vec![TempoSeg {
                sample: 0,
                tick: 0,
                samples_per_tick: 25.0,
            }],
            sigs: vec![(0, 4, 4), (7680, 3, 4)],
            sample_rate: 48_000.0,
            ..Default::default()
        };
        let t = d.transport_at(48_000, true, None).unwrap();
        assert!((t.tempo - 120.0).abs() < 1e-9);
        assert!((t.beats - 2.0).abs() < 1e-9);
        assert!((t.seconds - 1.0).abs() < 1e-9);
        assert_eq!((t.numerator, t.denominator, t.bar_number), (4, 4, 0));
        // 3/4 の 2 小節目の途中(tick 7680 + 2880 + 960 = 11520)
        let t = d
            .transport_at(11_520 * 25, false, Some((0, 96_000)))
            .unwrap();
        assert_eq!((t.numerator, t.denominator), (3, 4));
        assert_eq!(t.bar_number, 3);
        assert!((t.bar_start - (7680.0 + 2880.0) / 960.0).abs() < 1e-9);
        assert_eq!(t.loop_beats, Some((0.0, 4.0)));
        assert!(!t.playing);
        // テンポが無ければ渡さない
        assert!(PlaybackData::default()
            .transport_at(0, true, None)
            .is_none());
    }
    use super::*;

    #[test]
    fn balance_keeps_the_panned_side_and_lowers_the_other() {
        // 中央は左右とも 0dB、振った側は 0dB のまま(+3dB にならない)、反対側だけ下がる
        assert_eq!(balance_gains(0.0), (1.0, 1.0));
        let (l, r) = balance_gains(-1.0);
        assert!((l - 1.0).abs() < 1e-6 && r.abs() < 1e-6);
        let (l, r) = balance_gains(0.5);
        assert!((r - 1.0).abs() < 1e-6);
        assert!((20.0 * l.log10() + 3.01).abs() < 0.05, "半分で -3dB: {l}");
        // モノラルの等パワーのパンは、どこに置いても左右の和のパワーが同じ
        for p in [-1.0, -0.3, 0.0, 0.7] {
            let (l, r) = pan_gains(p);
            assert!((l * l + r * r - 1.0).abs() < 1e-5);
        }
    }
    use glaux_core::{Clip, ClipId, NoteId, Track, TrackId, TrackKind};

    fn note(pos: u64, dur: u64, pitch: u8, vel: u8) -> glaux_core::Note {
        glaux_core::Note {
            locked: false,
            articulation: Default::default(),
            pitch_curve: vec![],
            id: NoteId::new(),
            pos: Tick(pos),
            dur: Tick(dur),
            pitch,
            vel,
            glide_ms: None,
            vibrato: None,
            volume_curve: vec![],
            brightness_curve: vec![],
            condition: None,
        }
    }

    fn project_with_notes(notes: Vec<glaux_core::Note>) -> Project {
        let mut project = Project::new("t");
        let mut track = Track::new(TrackId::new(), "T1", TrackKind::Midi);
        let mut clip = Clip::new_midi(ClipId::new(), "c", Tick(0), Tick(3840));
        if let ClipContent::Midi { notes: n, .. } = &mut clip.content {
            *n = notes;
        }
        track.clips.push(clip);
        project.tracks.push(track);
        project
    }

    /// ソロにしたトラックのサイドチェイン(ダッキング)は、元のトラックがソロで外れても効く(元はキーとしてだけ鳴らす)
    #[test]
    fn solo_keeps_the_sidechain_key_without_mixing_it() {
        use crate::export::render_project;
        // パッド(長い音)と、拍ごとの短い音(キー)。パッドに sidechain(source = キー)
        let mut project = project_with_notes(vec![note(0, 3840, 57, 100)]);
        let mut key = Track::new(TrackId::new(), "Kick", TrackKind::Midi);
        let mut clip = Clip::new_midi(ClipId::new(), "k", Tick(0), Tick(3840));
        if let ClipContent::Midi { notes, .. } = &mut clip.content {
            *notes = (0..4).map(|b| note(b * 960, 120, 36, 127)).collect();
        }
        key.clips.push(clip);
        let mut sc = glaux_core::Effect::builtin(glaux_core::FxId::new(), "sidechain");
        sc.params.insert(
            "source".into(),
            glaux_core::ParamValue::Enum(key.id.to_string()),
        );
        sc.params
            .insert("duck_db".into(), glaux_core::ParamValue::Float(18.0));
        project.tracks[0].effects.push(sc);
        project.tracks.push(key);
        let bank = SampleBank::default();
        // 比べる相手: キーのトラックを聞こえない大きさにした(キーはフェーダー前なので効く)もの
        let mut quiet = project.clone();
        quiet.tracks[1].volume_db = -150.0;
        let reference = render_project(&quiet, 48_000.0, &bank).unwrap();
        // サイドチェインが効いている(外すと音が変わる)ことを先に確かめる
        let mut plain = quiet.clone();
        plain.tracks[0].effects.clear();
        let dry = render_project(&plain, 48_000.0, &bank).unwrap();
        let m = dry.len().min(reference.len());
        let ducked = (0..m)
            .map(|i| (dry[i] - reference[i]).abs())
            .fold(0.0f32, f32::max);
        assert!(
            ducked > 0.05,
            "テストの曲でダッキングが効いていない: {ducked}"
        );
        let mut solo = project.clone();
        solo.tracks[0].solo = true;
        let got = render_project(&solo, 48_000.0, &bank).unwrap();
        let n = reference.len().min(got.len());
        let diff = (0..n)
            .map(|i| (reference[i] - got[i]).abs())
            .fold(0.0f32, f32::max);
        assert!(
            diff < 1e-3,
            "ソロでもダッキングが同じ・キーは混ざらない: {diff}"
        );
        let data = build_playback_data(&solo, 48_000.0, &bank);
        assert!(!data.tracks[1].audible && data.tracks[1].key_only);
        // キーの元を外す(ミュート)とダッキングも消える
        let mut muted = solo.clone();
        muted.tracks[1].mute = true;
        assert!(!build_playback_data(&muted, 48_000.0, &bank).tracks[1].key_only);
    }

    /// 1 つのトラックに、値の決まった `track/<name>` のオートメーションを付ける
    fn with_track_lane(mut project: Project, name: &str, points: &[(u64, f64)]) -> Project {
        project.tracks[0]
            .automation
            .push(glaux_core::AutomationLane {
                target: ParamPath::track(name),
                points: points
                    .iter()
                    .map(|&(t, value)| glaux_core::AutomationPoint {
                        tick: Tick(t),
                        value,
                        curve: glaux_core::Curve::Linear,
                    })
                    .collect(),
            });
        project
    }

    /// ボコーダー: source のトラックが鳴っている間だけキャリアが鳴り、キャリアをソロにしても同じに鳴る
    #[test]
    fn vocoder_is_driven_by_its_source_even_when_soloed() {
        use crate::export::render_project;
        // キャリア(2 秒の長い音)と、頭の 1 秒だけ鳴る声
        let mut project = project_with_notes(vec![note(0, 3840, 45, 110)]);
        let mut voice = Track::new(TrackId::new(), "Voice", TrackKind::Midi);
        let mut clip = Clip::new_midi(ClipId::new(), "v", Tick(0), Tick(3840));
        if let ClipContent::Midi { notes, .. } = &mut clip.content {
            *notes = vec![note(0, 1440, 57, 120)];
        }
        voice.clips.push(clip);
        let mut fx = glaux_core::Effect::builtin(glaux_core::FxId::new(), "vocoder");
        fx.params.insert(
            "source".into(),
            glaux_core::ParamValue::Enum(voice.id.to_string()),
        );
        project.tracks[0].effects.push(fx);
        project.tracks.push(voice);
        let bank = SampleBank::default();
        // 声そのものは聞こえない大きさに(キーはフェーダー前なので効く)
        project.tracks[1].volume_db = -150.0;
        let mixed = render_project(&project, 48_000.0, &bank).unwrap();
        let (on, off) = (
            rms_of(&mixed[24_000..60_000]),
            rms_of(&mixed[130_000..150_000]),
        );
        assert!(on > 0.005 && off < on * 0.02, "声あり {on} / 声なし {off}");
        let mut solo = project.clone();
        solo.tracks[0].solo = true;
        let data = build_playback_data(&solo, 48_000.0, &bank);
        assert!(!data.tracks[1].audible && data.tracks[1].key_only);
        let got = render_project(&solo, 48_000.0, &bank).unwrap();
        let diff = mixed
            .iter()
            .zip(&got)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f32, f32::max);
        assert!(diff < 1e-3, "ソロでも同じに鳴り、声は混ざらない: {diff}");
        // source が無ければ(mix 1)無音
        let mut lost = project.clone();
        lost.tracks[0].effects[0].params.remove("source");
        let lost = render_project(&lost, 48_000.0, &bank).unwrap();
        assert!(rms_of(&lost) < 1e-6);
    }

    /// ノイズゲート: source のトラックが鳴っている間だけ開き、ゲートのトラックをソロにしても同じに鳴る
    #[test]
    fn gate_is_opened_by_its_source_even_when_soloed() {
        use crate::export::render_project;
        // パッド(2 秒の長い音)と、頭の 1 秒だけ鳴るキー
        let mut project = project_with_notes(vec![note(0, 3840, 57, 100)]);
        let mut key = Track::new(TrackId::new(), "Key", TrackKind::Midi);
        let mut clip = Clip::new_midi(ClipId::new(), "k", Tick(0), Tick(3840));
        if let ClipContent::Midi { notes, .. } = &mut clip.content {
            *notes = vec![note(0, 1440, 45, 120)];
        }
        key.clips.push(clip);
        // キーそのものは聞こえない大きさに(キーはフェーダー前なので効く)
        key.volume_db = -150.0;
        let mut fx = glaux_core::Effect::builtin(glaux_core::FxId::new(), "gate");
        fx.params.insert(
            "source".into(),
            glaux_core::ParamValue::Enum(key.id.to_string()),
        );
        project.tracks[0].effects.push(fx);
        project.tracks.push(key);
        let bank = SampleBank::default();
        let mixed = render_project(&project, 48_000.0, &bank).unwrap();
        let (on, off) = (
            rms_of(&mixed[24_000..60_000]),
            rms_of(&mixed[110_000..130_000]),
        );
        assert!(on > 0.005 && off < on * 0.1, "開 {on} / 閉 {off}");
        let mut solo = project.clone();
        solo.tracks[0].solo = true;
        let data = build_playback_data(&solo, 48_000.0, &bank);
        assert!(!data.tracks[1].audible && data.tracks[1].key_only);
        let got = render_project(&solo, 48_000.0, &bank).unwrap();
        let diff = mixed
            .iter()
            .zip(&got)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f32, f32::max);
        assert!(diff < 1e-3, "ソロでも同じに鳴り、キーは混ざらない: {diff}");
        // 外した(バイパスした)ゲートの source は、キーとして鳴らさない
        solo.tracks[0].effects[0].bypass = true;
        let data = build_playback_data(&solo, 48_000.0, &bank);
        assert!(!data.tracks[1].plays());
    }

    /// track/cc11 は楽器の音量(値の 2 乗)、track/cc1 はビブラート。どちらも 1・0 なら元の音のまま
    #[test]
    fn cc_lanes_shape_the_builtin_instruments() {
        use crate::export::render_project;
        let bank = SampleBank::default();
        for device in [
            "subtractive",
            "wavetable",
            "fm",
            "fm4",
            "additive",
            "pluck",
            "acoustic_string",
            "acoustic_bow",
            "acoustic_wind",
            "acoustic_perc",
            "drum",
        ] {
            let mut base = project_with_notes(vec![note(0, 3840, 45, 110)]);
            base.tracks[0].device = Some(glaux_core::Device::builtin(device));
            let render = |p: &Project| render_project(p, 48_000.0, &bank).unwrap();
            let plain = render(&base);
            // 中立の値では音が変わらない(ビット単位)
            let neutral = with_track_lane(base.clone(), "cc11", &[(0, 1.0)]);
            let neutral = with_track_lane(neutral, "cc1", &[(0, 0.0)]);
            assert!(render(&neutral) == plain, "{device}");
            // 半分の値は −12dB。0 なら無音
            let half = render(&with_track_lane(base.clone(), "cc11", &[(0, 0.5)]));
            // 小さい音ほど書き出しの終わりの無音が早く切られるので、長さをそろえて比べる
            let n = half.len().min(plain.len());
            let db = 20.0 * (rms_of(&half[..n]) / rms_of(&plain[..n])).log10();
            assert!((db + 12.04).abs() < 0.05, "{device}: {db}");
            let mute = render(&with_track_lane(base.clone(), "cc11", &[(0, 0.0)]));
            assert!(rms_of(&mute) < 1e-6, "{device}");
            // ホイールを上げると音程が揺れる(ドラムは何もしない)
            let wheel = render(&with_track_lane(base.clone(), "cc1", &[(0, 1.0)]));
            assert_eq!(wheel == plain, device == "drum", "{device}");
            assert!(
                (rms_of(&wheel) / rms_of(&plain) - 1.0).abs() < 0.3,
                "{device}"
            );
        }
    }

    /// 生の弦楽器: 低い音は左・高い音は右に寄り、ペダルのオートメーションで鍵を離した後も鳴り続ける
    #[test]
    fn acoustic_strings_spread_across_the_keyboard_and_follow_the_pedal() {
        use crate::export::render_project;
        let bank = SampleBank::default();
        let song = |pitch: u8| {
            let mut p = project_with_notes(vec![note(0, 960, pitch, 100)]);
            p.tracks[0].device = Some(glaux_core::Device::builtin("acoustic_string"));
            p
        };
        let side = |out: &[f32], ch: usize| {
            let one: Vec<f32> = out.iter().skip(ch).step_by(2).copied().collect();
            rms_of(&one)
        };
        let balance = |pitch: u8| {
            let out = render_project(&song(pitch), 48_000.0, &bank).unwrap();
            20.0 * (side(&out, 1) / side(&out, 0)).log10()
        };
        let (low, high) = (balance(36), balance(84));
        assert!(high > low + 3.0, "左右: 低 {low} dB / 高 {high} dB");
        // 1〜1.5 秒(鍵を離したのは 0.5 秒)
        let tail = |p: &Project| {
            let out = render_project(p, 48_000.0, &bank).unwrap();
            rms_of(&out[96_000.min(out.len())..144_000.min(out.len())])
        };
        let mut held = song(48);
        held.tracks[0].automation.push(glaux_core::AutomationLane {
            target: ParamPath::device("pedal"),
            points: vec![glaux_core::AutomationPoint {
                tick: Tick(0),
                value: 1.0,
                curve: glaux_core::Curve::Hold,
            }],
        });
        let (on, off) = (tail(&held), tail(&song(48)));
        assert!(on > off * 10.0, "ペダル: {on} / {off}");
    }

    /// 描いた CC11 が、なめらかに・狙いの位置で効く(だんだん大きくなる弦の抑揚)
    #[test]
    fn cc11_ramps_follow_the_drawn_curve() {
        use crate::export::render_project;
        let bank = SampleBank::default();
        let mut base = project_with_notes(vec![note(0, 3840, 57, 110)]);
        let mut d = glaux_core::Device::builtin("subtractive");
        d.params.insert("sustain".into(), 1.0.into());
        d.params.insert("filter_env".into(), 0.0.into());
        base.tracks[0].device = Some(d);
        let ramp = with_track_lane(base.clone(), "cc11", &[(0, 0.0), (3840, 1.0)]);
        let data = build_playback_data(&ramp, 48_000.0, &bank);
        assert_eq!(data.tracks[0].cc_auto[1].len(), 2);
        let (a, b) = (
            render_project(&base, 48_000.0, &bank).unwrap(),
            render_project(&ramp, 48_000.0, &bank).unwrap(),
        );
        for at in [24_000usize, 48_000, 72_000] {
            let w = at * 2 - 2400..at * 2 + 2400;
            let got = rms_of(&b[w.clone()]) / rms_of(&a[w]);
            let want = (at as f32 / 96_000.0).powi(2);
            assert!((got / want - 1.0).abs() < 0.08, "{at}: {got} / {want}");
        }
    }

    #[test]
    fn expands_notes_to_samples_at_120bpm() {
        // 120bpm: 960 tick = 0.5s = 24000 samples @48k
        let project = project_with_notes(vec![note(960, 960, 69, 127)]);
        let data = build_playback_data(&project, 48_000.0, &SampleBank::default());
        assert_eq!(data.events.len(), 1);
        let e = &data.events[0];
        assert_eq!(e.start, 24_000);
        assert_eq!(e.end, 48_000);
        assert!((e.freq - 440.0).abs() < 1e-3);
        assert!((e.amp - 1.0).abs() < 1e-6);
        assert_eq!(data.end_sample, 48_000);
    }

    #[test]
    fn loop_clip_repeats_in_playback() {
        use glaux_core::ClipContent;
        // 1 拍ぶんのパターン(頭に 1 音)を 1 小節のクリップでループ → 4 回鳴る
        let mut project = project_with_notes(vec![note(0, 240, 60, 100)]);
        if let ClipContent::Midi {
            looped, loop_len, ..
        } = &mut project.tracks[0].clips[0].content
        {
            *looped = true;
            *loop_len = Some(Tick(960));
        }
        let data = build_playback_data(&project, 48_000.0, &SampleBank::default());
        let starts: Vec<u64> = data.events.iter().map(|e| e.start).collect();
        // 120bpm: 960 tick = 24000 サンプル。クリップ長 3840 の中で 4 回
        assert_eq!(starts, vec![0, 24_000, 48_000, 72_000]);
    }

    #[test]
    fn staccato_halves_note_length() {
        let mut n = note(960, 960, 69, 127);
        n.articulation = glaux_core::Articulation::Staccato;
        let data = build_playback_data(&project_with_notes(vec![n]), 48_000.0, &Default::default());
        let e = &data.events[0];
        assert_eq!(e.start, 24_000);
        assert_eq!(e.end, 36_000, "音価の半分で切れるはず");
        assert_eq!(e.articulation, glaux_core::Articulation::Staccato);
    }

    #[test]
    fn truncates_notes_at_clip_end_and_sorts() {
        let project = project_with_notes(vec![
            note(3000, 5000, 60, 100), // クリップ長 3840 で切り詰め
            note(0, 480, 64, 100),
        ]);
        let data = build_playback_data(&project, 48_000.0, &SampleBank::default());
        assert_eq!(data.events.len(), 2);
        assert!(data.events[0].start <= data.events[1].start);
        // 3840 tick = 2.0s = 96000 samples が終端
        assert_eq!(data.end_sample, 96_000);
    }

    #[test]
    fn routing_order_puts_feeders_first_and_ignores_broken_routing() {
        use glaux_core::{Track, TrackId, TrackKind};
        let mut p = Project::new("r");
        // 並び: バスB, バスA, トラック。トラック → A → B、B を最後に処理する
        let b = Track::new(TrackId::new(), "B", TrackKind::Bus);
        let mut a = Track::new(TrackId::new(), "A", TrackKind::Bus);
        let mut t = Track::new(TrackId::new(), "T", TrackKind::Midi);
        a.output = Some(b.id.clone());
        t.output = Some(a.id.clone());
        p.tracks = vec![b, a, t];
        let d = build_playback_data(&p, 48_000.0, &SampleBank::default());
        assert_eq!(d.order, vec![2, 1, 0]);
        assert_eq!(d.tracks[2].output, Some(1));
        assert_eq!(d.tracks[1].output, Some(0));
        // 輪になっている(古いファイルなど)ときは出力をマスターへ戻して鳴らす
        let mut broken = p.clone();
        broken.tracks[0].output = Some(broken.tracks[1].id.clone());
        let d = build_playback_data(&broken, 48_000.0, &SampleBank::default());
        assert!(d.tracks.iter().all(|t| t.output.is_none()));
        assert_eq!(d.order, vec![2, 0, 1]);
        // バスをソロにすると、そこへ流れ込むトラックも鳴る(ほかのトラックは止まる)
        let mut solo = p.clone();
        solo.tracks[0].solo = true;
        solo.tracks
            .push(Track::new(TrackId::new(), "U", TrackKind::Midi));
        let d = build_playback_data(&solo, 48_000.0, &SampleBank::default());
        assert!(d.tracks[2].audible);
        assert!(!d.tracks[3].audible);
    }

    #[test]
    fn mute_and_solo_control_audibility() {
        let mut project = project_with_notes(vec![note(0, 480, 60, 100)]);
        let mut t2 = Track::new(TrackId::new(), "T2", TrackKind::Midi);
        t2.solo = true;
        project.tracks.push(t2);

        let data = build_playback_data(&project, 48_000.0, &SampleBank::default());
        // T2 が solo なので T1 は聞こえない
        assert!(!data.tracks[0].audible);
        assert!(data.tracks[1].audible);

        project.tracks[1].solo = false;
        project.tracks[0].mute = true;
        let data = build_playback_data(&project, 48_000.0, &SampleBank::default());
        assert!(!data.tracks[0].audible);
        assert!(data.tracks[1].audible);
    }

    /// ソロ・ミュートを切り替えると発音内容のハッシュが変わる(再生中の差し替えで、聞こえなくなった
    /// トラックの鳴っている音を止める)。聞こえ方の変わらないトラックはそのまま
    #[test]
    fn solo_change_alters_content_of_affected_tracks_only() {
        let mut project = project_with_notes(vec![note(0, 480, 60, 100)]);
        project
            .tracks
            .push(Track::new(TrackId::new(), "T2", TrackKind::Midi));
        project
            .tracks
            .push(Track::new(TrackId::new(), "T3", TrackKind::Midi));
        project.tracks[1].solo = true;
        let before = build_playback_data(&project, 48_000.0, &SampleBank::default());
        project.tracks[2].solo = true;
        let after = build_playback_data(&project, 48_000.0, &SampleBank::default());
        // T1 は聞こえないまま・T2 は聞こえるまま → 変わらない。T3 は聞こえるようになった → 変わる
        assert_eq!(before.tracks[0].content, after.tracks[0].content);
        assert_eq!(before.tracks[1].content, after.tracks[1].content);
        assert_ne!(before.tracks[2].content, after.tracks[2].content);
    }

    #[test]
    fn bakes_effect_chains_with_slots() {
        use glaux_core::{Effect, FxId};
        let mut project = project_with_notes(vec![note(0, 480, 60, 100)]);
        let mut rv = Effect::builtin(FxId::new(), "reverb");
        rv.params.insert("mix".into(), 0.5.into());
        let mut bypassed = Effect::builtin(FxId::new(), "eq");
        bypassed.bypass = true;
        // 線から外して、わきに置いてあるもの(ノード表示)も鳴らさない
        let mut parked = Effect::builtin(FxId::new(), "distortion");
        parked.ui.parked = true;
        project.tracks[0].effects = vec![rv, bypassed, parked];
        project
            .master
            .effects
            .push(Effect::builtin(FxId::new(), "compressor"));

        let data = build_playback_data(&project, 48_000.0, &SampleBank::default());
        // bypass と外してあるものは除外され、スロットは通しで振られる
        assert_eq!(data.tracks[0].effects.len(), 1);
        assert_eq!(data.tracks[0].effects[0].slot, 0);
        assert_eq!(data.master_effects.len(), 1);
        assert_eq!(data.master_effects[0].slot, 1);
    }

    #[test]
    fn bakes_branching_links_into_a_graph_plan() {
        use glaux_core::{Effect, FxId, FxLink, FxNode};
        let mut project = project_with_notes(vec![note(0, 480, 60, 100)]);
        let (eq, rv, lone) = (
            Effect::builtin(FxId::new(), "eq"),
            Effect::builtin(FxId::new(), "reverb"),
            Effect::builtin(FxId::new(), "tape"),
        );
        let n = |e: &Effect| FxNode::Fx(e.id.clone());
        let links = vec![
            FxLink::new(FxNode::Input, n(&eq)),
            FxLink::new(n(&eq), FxNode::Output),
            FxLink {
                from: n(&eq),
                to: n(&rv),
                gain_db: -6.0,
            },
            FxLink::new(n(&rv), FxNode::Output),
            // 入力から来ていないものは鳴らさない
            FxLink::new(n(&lone), FxNode::Output),
        ];
        // 並び順では reverb が先だが、処理はつながりの順(eq → reverb)
        project.tracks[0].effects = vec![rv.clone(), eq.clone(), lone.clone()];
        project.tracks[0].fx_links = Some(links.clone());
        let data = build_playback_data(&project, 48_000.0, &SampleBank::default());
        let t = &data.tracks[0];
        assert_eq!(t.effects.len(), 2);
        let g = t.fx_graph.as_ref().expect("分岐があるので段取りを持つ");
        assert_eq!(g.inputs[0], vec![(0, 1.0)]);
        assert_eq!(g.inputs[1].len(), 1);
        assert_eq!(g.inputs[1][0].0, 1);
        assert!((g.inputs[1][0].1 - db_to_amp(-6.0)).abs() < 1e-6);
        assert_eq!(g.output, vec![(1, 1.0), (2, 1.0)]);

        // バイパスした eq は素通し: reverb の入口と出口に入力が直接つながる
        project.tracks[0].effects[1].bypass = true;
        let data = build_playback_data(&project, 48_000.0, &SampleBank::default());
        let g = data.tracks[0].fx_graph.clone().unwrap();
        assert_eq!(data.tracks[0].effects.len(), 1);
        assert_eq!(g.inputs[0][0].0, 0);
        assert_eq!(g.output, vec![(0, 1.0), (1, 1.0)]);

        // ただの直列(表があっても)は、今までどおり順に通す
        project.tracks[0].effects[1].bypass = false;
        project.tracks[0].fx_links = Some(vec![
            FxLink::new(FxNode::Input, n(&eq)),
            FxLink::new(n(&eq), n(&rv)),
            FxLink::new(n(&rv), FxNode::Output),
        ]);
        let data = build_playback_data(&project, 48_000.0, &SampleBank::default());
        assert!(data.tracks[0].fx_graph.is_none());
        assert_eq!(data.tracks[0].effects.len(), 2);
    }

    #[test]
    fn link_gain_and_unconnected_output_change_the_sound() {
        use crate::export::render_project;
        use glaux_core::{FxLink, FxNode};
        let peak = |p: &Project| {
            render_project(p, 48_000.0, &Default::default())
                .unwrap()
                .iter()
                .fold(0.0f32, |m, v| m.max(v.abs()))
        };
        let dry = project_with_notes(vec![note(0, 960, 60, 100)]);
        let base = peak(&dry);
        assert!(base > 0.01);
        // 入力 → 出口の線を -6 dB に: 約半分
        let mut half = dry.clone();
        half.tracks[0].fx_links = Some(vec![FxLink {
            from: FxNode::Input,
            to: FxNode::Output,
            gain_db: -6.0206,
        }]);
        let r = peak(&half) / base;
        assert!((r - 0.5).abs() < 0.05, "半分になるはず: {r:.3}");
        // 出口に何もつながっていなければ鳴らない
        let mut cut = dry.clone();
        cut.tracks[0].fx_links = Some(vec![]);
        assert!(peak(&cut) < 1e-4, "出口につながっていないのに鳴った");
    }

    #[test]
    fn reverb_effect_extends_render_tail() {
        use crate::export::render_project;
        use glaux_core::{Effect, FxId};
        let dry_project = project_with_notes(vec![note(0, 480, 72, 100)]);
        let mut wet_project = dry_project.clone();
        let mut rv = Effect::builtin(FxId::new(), "reverb");
        rv.params.insert("mix".into(), 0.6.into());
        rv.params.insert("size".into(), 0.9.into());
        wet_project.tracks[0].effects.push(rv);

        let dry = render_project(&dry_project, 48_000.0, &Default::default()).unwrap();
        let wet = render_project(&wet_project, 48_000.0, &Default::default()).unwrap();
        assert!(
            wet.len() > dry.len(),
            "残響で音の長さが伸びるはず({} vs {})",
            wet.len(),
            dry.len()
        );
    }

    #[test]
    fn fm_instrument_renders_and_inharmonic_ratio_sounds_metallic() {
        use crate::export::render_project;
        let render = |ratio: f64| {
            let mut p = project_with_notes(vec![note(0, 1920, 60, 110)]);
            let mut d = glaux_core::Device::builtin("fm");
            d.params.insert("ratio".into(), ratio.into());
            d.params.insert("index".into(), 4.0.into());
            d.params.insert("index_sustain".into(), 1.0.into());
            d.params.insert("sustain".into(), 1.0.into());
            p.tracks[0].device = Some(d);
            let st = render_project(&p, 48_000.0, &Default::default()).unwrap();
            let mono: Vec<f32> = st.chunks(2).map(|c| (c[0] + c[1]) * 0.5).collect();
            mono
        };
        let harmonic = render(1.0);
        let metallic = render(3.5);
        let peak = harmonic.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(peak > 0.02, "鳴る: {peak}");
        let dh = crate::timbre::describe(&harmonic[..48_000], 48_000.0, None);
        let dm = crate::timbre::describe(&metallic[..48_000], 48_000.0, None);
        let (ih, im) = (
            dh.harmonics
                .as_ref()
                .map(|h| h.inharmonicity)
                .unwrap_or(0.0),
            dm.harmonics
                .as_ref()
                .map(|h| h.inharmonicity)
                .unwrap_or(1.0),
        );
        eprintln!("非調和性: 比 1 = {ih:.3} / 比 3.5 = {im:.3}");
        assert!(im > ih, "非整数比の方が非調和: {im} vs {ih}");
    }

    fn with_art(mut n: glaux_core::Note, a: glaux_core::Articulation) -> glaux_core::Note {
        n.articulation = a;
        n
    }

    #[test]
    fn legato_links_to_the_previous_note_on_the_same_track() {
        use glaux_core::Articulation as A;
        let project = project_with_notes(vec![
            note(0, 1920, 60, 100),
            with_art(note(1920, 960, 64, 100), A::Portamento),
            // 0.3 秒より大きく空いた音はつながない
            with_art(note(3840 - 480, 480, 67, 100), A::Legato),
        ]);
        let data = build_playback_data(&project, 48_000.0, &SampleBank::default());
        let e = &data.events;
        assert_eq!(e.len(), 3);
        let xf = (LEGATO_XFADE_SEC * 48_000.0) as u64;
        assert_eq!(e[0].end, e[1].start, "前の音はつなぎ目から消える");
        assert_eq!(e[0].fade_out as u64, xf);
        assert_eq!(e[1].fade_in as u64, xf);
        // ポルタメント: 4 半音下(-400 セント)から滑る
        assert_eq!(data.expr(&e[1]).curve.cents_at(0.0), -400.0);
        assert_eq!(data.expr(&e[1]).curve.cents_at(48_000.0), 0.0);
        // 2 つ目(1.5 秒で終わる)と 3 つ目(1.75 秒から)は 0.25 秒差なのでつながる
        assert_eq!(e[2].fade_in as u64, xf);
        assert!(
            data.expr(&e[2]).curve.is_empty(),
            "レガートは音程を滑らせない"
        );
    }

    #[test]
    fn note_cache_is_shared_until_notes_or_tempo_change() {
        use glaux_core::Articulation as A;
        let mut project = project_with_notes(vec![
            note(0, 960, 60, 100),
            with_art(note(960, 960, 64, 100), A::Portamento),
        ]);
        let bank = SampleBank::default();
        let mut cache = NoteCache::default();
        let a = build_playback_data_cached(&project, 48_000.0, &bank, &mut cache);
        // 音量だけ変えた: 同じイベント列を共有し、発音内容のハッシュも同じ(鳴っている音を切らない)
        project.tracks[0].volume_db = -6.0;
        let b = build_playback_data_cached(&project, 48_000.0, &bank, &mut cache);
        assert!(Arc::ptr_eq(&a.events, &b.events));
        assert!(Arc::ptr_eq(&a.exprs, &b.exprs));
        assert_eq!(a.tracks[0].content, b.tracks[0].content);
        assert_ne!(a.tracks[0].gain_l, b.tracks[0].gain_l);
        // 使い回さないときと同じ結果
        let fresh = build_playback_data(&project, 48_000.0, &bank);
        assert_eq!(*b.events, *fresh.events);
        assert_eq!(*b.exprs, *fresh.exprs);
        assert_eq!(b.tracks[0].content, fresh.tracks[0].content);
        // テンポ・ノート・ポルタメントの長さが変われば作り直す
        project.tempo_map = glaux_core::TempoMap::constant(90.0).unwrap();
        let c = build_playback_data_cached(&project, 48_000.0, &bank, &mut cache);
        assert!(!Arc::ptr_eq(&b.events, &c.events));
        assert_eq!(
            *c.events,
            *build_playback_data(&project, 48_000.0, &bank).events
        );
        project.tracks[0].clips[0].notes_mut().unwrap()[0].pitch = 62;
        let d = build_playback_data_cached(&project, 48_000.0, &bank, &mut cache);
        assert_eq!(d.events[0].pitch, 62);
        project.tracks[0].glide_ms = Some(400.0);
        let e = build_playback_data_cached(&project, 48_000.0, &bank, &mut cache);
        assert_ne!(*d.exprs, *e.exprs);
        // 表情を持つのはポルタメントの 1 音だけ(持たないノートは場所を取らない)
        assert_eq!(e.exprs.len(), 1);
        assert_eq!(e.events[0].expr, NO_EXPR);
    }

    /// 表情・条件・ループなど、音に効く欄を 1 つ変えるたびに、使い回さないときと同じ結果になる
    #[test]
    fn note_cache_follows_every_kind_of_note_edit() {
        let mut project = project_with_notes(vec![
            note(0, 480, 60, 100),
            note(480, 480, 64, 100),
            note(960, 480, 67, 100),
        ]);
        project.tracks[0].clips[0].length = Tick(3840);
        let bank = SampleBank::default();
        let mut cache = NoteCache::default();
        let _ = build_playback_data_cached(&project, 48_000.0, &bank, &mut cache);
        type Edit = fn(&mut glaux_core::Track);
        fn n(t: &mut glaux_core::Track) -> &mut glaux_core::Note {
            &mut t.clips[0].notes_mut().unwrap()[1]
        }
        let edits: Vec<Edit> = vec![
            |t| n(t).id = NoteId::new(),
            |t| n(t).vel = 40,
            |t| n(t).dur = Tick(400),
            |t| n(t).articulation = glaux_core::Articulation::Portamento,
            |t| n(t).glide_ms = Some(80.0),
            |t| t.glide_ms = Some(90.0),
            |t| t.legato_ms = Some(60.0),
            |t| n(t).pitch_curve = vec![glaux_core::PitchPoint::new(Tick(10), 50.0)],
            |t| {
                n(t).vibrato = Some(glaux_core::Vibrato {
                    rate_hz: 5.0,
                    depth_cents: 40.0,
                    delay_ms: 0.0,
                    fade_in_ms: 0.0,
                    fade_out_ms: 0.0,
                    rate_end_hz: None,
                })
            },
            |t| {
                if let ClipContent::Midi {
                    looped, loop_len, ..
                } = &mut t.clips[0].content
                {
                    *looped = true;
                    *loop_len = Some(Tick(1440));
                }
            },
            |t| {
                n(t).condition = Some(glaux_core::NoteCondition {
                    probability: 1.0,
                    every: Some([2, 2]),
                })
            },
            |t| t.clips[0].start = Tick(960),
        ];
        for (i, edit) in edits.iter().enumerate() {
            edit(&mut project.tracks[0]);
            let got = build_playback_data_cached(&project, 48_000.0, &bank, &mut cache);
            let fresh = build_playback_data(&project, 48_000.0, &bank);
            assert_eq!(*got.events, *fresh.events, "編集 {i}");
            assert_eq!(*got.exprs, *fresh.exprs, "編集 {i}");
            assert_eq!(got.tracks[0].content, fresh.tracks[0].content, "編集 {i}");
        }
    }

    #[test]
    fn note_cache_rebuilds_only_the_changed_track() {
        use glaux_core::Articulation as A;
        let mut project = project_with_notes(vec![
            note(0, 960, 60, 100),
            with_art(note(960, 960, 64, 100), A::Portamento),
        ]);
        // 2 本目: 同じ時刻に始まる音(並べ順は上のトラックから)と、表情のある音
        let mut t2 = Track::new(TrackId::new(), "T2", TrackKind::Midi);
        let mut clip = Clip::new_midi(ClipId::new(), "c", Tick(0), Tick(3840));
        let mut bent = note(960, 480, 67, 90);
        bent.pitch_curve = vec![glaux_core::PitchPoint {
            tick: Tick(0),
            cents: -100.0,
            shape: Default::default(),
        }];
        *clip.notes_mut().unwrap() = vec![note(0, 480, 48, 80), bent];
        t2.clips.push(clip);
        project.tracks.push(t2);
        let bank = SampleBank::default();
        let mut cache = NoteCache::default();
        let a = build_playback_data_cached(&project, 48_000.0, &bank, &mut cache);
        assert_eq!(
            *a.events,
            *build_playback_data(&project, 48_000.0, &bank).events
        );
        // 同時に始まる音は上のトラックから
        assert_eq!((a.events[0].track, a.events[1].track), (0, 1));
        let first_track = cache.tracks.get(&project.tracks[0].id).unwrap().1.clone();
        // 2 本目のノートだけ変える: 1 本目の展開は使い回し、結果は使い回さないときと同じ
        project.tracks[1].clips[0].notes_mut().unwrap()[0].pitch = 50;
        let b = build_playback_data_cached(&project, 48_000.0, &bank, &mut cache);
        assert!(Arc::ptr_eq(
            &first_track,
            &cache.tracks.get(&project.tracks[0].id).unwrap().1
        ));
        let fresh = build_playback_data(&project, 48_000.0, &bank);
        assert_eq!(*b.events, *fresh.events);
        assert_eq!(*b.exprs, *fresh.exprs);
        assert_eq!(
            b.tracks[0].content, a.tracks[0].content,
            "変えていないトラックの音は切らない"
        );
        assert_ne!(b.tracks[1].content, a.tracks[1].content);
        // トラックの並べ替え: 展開はそのまま、イベントのトラックの添字は今の並びに
        project.tracks.swap(0, 1);
        let c = build_playback_data_cached(&project, 48_000.0, &bank, &mut cache);
        assert_eq!(
            *c.events,
            *build_playback_data(&project, 48_000.0, &bank).events
        );
        assert!(Arc::ptr_eq(
            &first_track,
            &cache.tracks.get(&project.tracks[1].id).unwrap().1
        ));
    }

    #[test]
    fn portamento_without_a_previous_note_scoops_from_a_whole_step_below() {
        use glaux_core::Articulation as A;
        let project = project_with_notes(vec![
            // フレーズの頭のポルタメント(直前の音なし)
            with_art(note(0, 960, 64, 100), A::Portamento),
            // 直前の音から 0.3 秒より離れたポルタメントも直前の音なし扱い
            with_art(note(2880, 960, 67, 100), A::Portamento),
            // 直前の音が無いレガートは普通に鳴る
            // (1.0〜1.125 秒。前後とも 0.3 秒より離れている)
            with_art(note(1920, 240, 60, 100), A::Legato),
        ]);
        let data = build_playback_data(&project, 48_000.0, &SampleBank::default());
        let e = &data.events;
        let head = e.iter().find(|x| x.pitch == 64).unwrap();
        assert_eq!(data.expr(head).curve.cents_at(0.0), -200.0, "全音下から");
        assert_eq!(
            data.expr(head).curve.cents_at(7200.0),
            0.0,
            "既定 0.15 秒で到達"
        );
        assert_eq!(head.fade_in, 0, "フレーズの頭は普通に立ち上がる");
        let late = e.iter().find(|x| x.pitch == 67).unwrap();
        assert_eq!(data.expr(late).curve.cents_at(0.0), -200.0);
        let leg = e.iter().find(|x| x.pitch == 60).unwrap();
        assert!(data.expr(leg).curve.is_empty());
        assert_eq!(leg.fade_in, 0);
    }

    #[test]
    fn portamento_cuts_release_tails_but_keeps_held_notes() {
        use crate::export::render_project;
        use glaux_core::Articulation as A;
        // リリース 4 秒(4 秒で -60dB)のサイン波。C4 を 0.25 秒弾いて離し、1 秒から G4 をポルタメント(直前の音なし → 全音下から)。
        // 伴奏の C3 は 0〜2 秒ずっと押さえたまま
        let render = |a: A| {
            let mut p = project_with_notes(vec![
                note(0, 480, 60, 100),
                note(0, 3840, 48, 100),
                with_art(note(1920, 960, 67, 100), a),
            ]);
            let mut d = glaux_core::Device::builtin("subtractive");
            d.params.insert(
                "waveform".into(),
                glaux_core::ParamValue::Enum("sine".into()),
            );
            d.params.insert("sustain".into(), 1.0.into());
            d.params.insert("release".into(), 4.0.into());
            p.tracks[0].device = Some(d);
            let st = render_project(&p, 48_000.0, &Default::default()).unwrap();
            st.chunks(2).map(|c| c[0] + c[1]).collect::<Vec<f32>>()
        };
        let bin = |x: &[f32], f: f32| {
            let (mut re, mut im) = (0.0f64, 0.0f64);
            for (i, v) in x.iter().enumerate() {
                let w = std::f64::consts::TAU * f as f64 * i as f64 / 48_000.0;
                re += *v as f64 * w.cos();
                im += *v as f64 * w.sin();
            }
            ((re * re + im * im).sqrt() * 2.0 / x.len() as f64) as f32
        };
        // 1.1〜1.3 秒(G4 が鳴っている間)
        let win = |x: &[f32]| x[52_800..62_400].to_vec();
        let normal = win(&render(A::Normal));
        let porta = win(&render(A::Portamento));
        let (tail_n, tail_p) = (bin(&normal, 261.6), bin(&porta, 261.6));
        let (held_n, held_p) = (bin(&normal, 130.8), bin(&porta, 130.8));
        eprintln!("C4 の余韻: 通常 {tail_n:.4} → ポルタメント {tail_p:.4} / 伴奏 C3: {held_n:.4} → {held_p:.4}");
        assert!(tail_n > 0.05, "通常は余韻が残る: {tail_n}");
        assert!(
            tail_p < tail_n * 0.05,
            "ポルタメントでは余韻が消える: {tail_p}"
        );
        assert!(
            (held_p - held_n).abs() < held_n * 0.05,
            "押さえたままの伴奏は変わらない"
        );
    }

    #[test]
    fn legato_settings_come_from_the_track_and_the_note() {
        use glaux_core::Articulation as A;
        let mut slow = with_art(note(1920, 960, 64, 100), A::Portamento);
        slow.glide_ms = Some(400.0);
        let mut project = project_with_notes(vec![
            note(0, 960, 60, 100),
            with_art(note(960, 960, 62, 100), A::Portamento),
            slow,
        ]);
        project.tracks[0].glide_ms = Some(80.0);
        project.tracks[0].legato_ms = Some(60.0);
        let data = build_playback_data(&project, 48_000.0, &SampleBank::default());
        let e = &data.events;
        assert_eq!(e[1].fade_in, 2880, "つなぎ目 60ms");
        // トラックの 80ms で到達(その手前ではまだ滑っている)
        assert_eq!(data.expr(&e[1]).curve.cents_at(3840.0), 0.0);
        assert!(data.expr(&e[1]).curve.cents_at(3000.0) < 0.0);
        // ノート個別の 400ms が優先
        assert!(data.expr(&e[2]).curve.cents_at(3840.0) < 0.0);
        assert_eq!(data.expr(&e[2]).curve.cents_at(19_200.0), 0.0);
    }

    /// 8 分音符(0.25 秒)の上行ポルタメントで、つなぎ目から `at` 秒後の高さ(Hz)
    fn porta_freq_at(glide_ms: f32, at: f64) -> f32 {
        use crate::export::render_project;
        use glaux_core::Articulation as A;
        let mut p = project_with_notes(vec![
            note(0, 480, 60, 100),
            with_art(note(480, 480, 72, 100), A::Portamento),
        ]);
        p.tracks[0].glide_ms = Some(glide_ms);
        let mut d = glaux_core::Device::builtin("subtractive");
        d.params.insert(
            "waveform".into(),
            glaux_core::ParamValue::Enum("sine".into()),
        );
        d.params.insert("sustain".into(), 1.0.into());
        p.tracks[0].device = Some(d);
        let st = render_project(&p, 48_000.0, &Default::default()).unwrap();
        let x: Vec<f32> = st.chunks(2).map(|c| c[0] + c[1]).collect();
        let s = 12_000 + (at * 48_000.0) as usize;
        let w = &x[s..s + 960];
        let c: Vec<usize> = (1..w.len())
            .filter(|&i| w[i - 1] < 0.0 && w[i] >= 0.0)
            .collect();
        (c.len() - 1) as f32 * 48_000.0 / (c[c.len() - 1] - c[0]) as f32
    }

    #[test]
    fn glide_time_is_audible_on_short_notes() {
        // 8 分音符でも 80ms と 400ms で滑り方がはっきり違う(以前は音の長さの半分で頭打ちだった)
        let fast = porta_freq_at(80.0, 0.12);
        let slow = porta_freq_at(400.0, 0.12);
        eprintln!("0.12 秒後: 80ms → {fast:.0}Hz / 400ms → {slow:.0}Hz(C5 = 523Hz)");
        assert!((fast - 523.3).abs() < 15.0, "{fast}");
        // 400ms は音の終わり(0.25 秒)までかけて滑るので、まだ 2 半音以上低い
        assert!(slow < 466.0, "{slow}");
    }

    #[test]
    fn legato_removes_the_attack_and_portamento_glides() {
        use crate::export::render_project;
        use glaux_core::Articulation as A;
        let render = |a: A| {
            let mut p = project_with_notes(vec![
                note(0, 1920, 60, 100),
                with_art(note(1920, 1920, 64, 100), a),
            ]);
            let mut d = glaux_core::Device::builtin("subtractive");
            d.params.insert("sustain".into(), 0.4.into());
            d.params.insert("decay".into(), 0.2.into());
            p.tracks[0].device = Some(d);
            let st = render_project(&p, 48_000.0, &Default::default()).unwrap();
            st.chunks(2).map(|c| c[0] + c[1]).collect::<Vec<f32>>()
        };
        let rms = |x: &[f32]| (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt();
        let joint = 48_000usize;
        // つなぎ目直後の山(新しい音の立ち上がり)÷ 落ち着いた後の音量
        let bump = |x: &[f32]| {
            let peak = (0..30)
                .map(|k| rms(&x[joint + k * 480..joint + (k + 1) * 480]))
                .fold(0.0f32, f32::max);
            peak / rms(&x[joint + 38_400..joint + 43_200])
        };
        let normal = render(A::Normal);
        let legato = render(A::Legato);
        let (bn, bl) = (bump(&normal), bump(&legato));
        eprintln!("立ち上がりの山: 通常 {bn:.2} / レガート {bl:.2}");
        assert!(bn > 1.5, "通常は弾き直しの山がある: {bn}");
        assert!(bl < 1.2, "レガートは山がない: {bl}");
        // ポルタメント: つなぎ目の直後は前の音(C4 = 261.6Hz)寄り、0.3 秒後には E4(329.6Hz)
        let porta = render(A::Portamento);
        let freq = |x: &[f32]| {
            let c: Vec<usize> = (1..x.len())
                .filter(|&i| x[i - 1] < 0.0 && x[i] >= 0.0)
                .collect();
            (c.len() - 1) as f32 * 48_000.0 / (c[c.len() - 1] - c[0]) as f32
        };
        // つなぎ目の入れ替わり(30ms)の後、滑っている途中(約 30〜60ms)
        let early = freq(&porta[joint + 1500..joint + 2900]);
        let late = freq(&porta[joint + 14_400..joint + 24_000]);
        eprintln!("ポルタメント: {early:.1}Hz → {late:.1}Hz");
        assert!(early > 262.0 && early < 315.0, "{early}");
        assert!((late - 329.6).abs() < 4.0, "{late}");
    }

    #[test]
    fn wavetable_position_changes_brightness_and_lfo_moves_it() {
        use crate::export::render_project;
        let render = |position: f64, lfo_depth: f64| {
            let mut p = project_with_notes(vec![note(0, 3840, 48, 110)]);
            let mut d = glaux_core::Device::builtin("wavetable");
            d.params.insert("position".into(), position.into());
            d.params.insert("lfo_depth".into(), lfo_depth.into());
            d.params.insert("lfo_rate".into(), 2.0.into());
            p.tracks[0].device = Some(d);
            let st = render_project(&p, 48_000.0, &Default::default()).unwrap();
            let mono: Vec<f32> = st.chunks(2).map(|c| (c[0] + c[1]) * 0.5).collect();
            crate::timbre::describe(&mono[..96_000], 48_000.0, None)
        };
        let dark = render(0.0, 0.0);
        let bright = render(1.0, 0.0);
        eprintln!(
            "重心: {} → {}",
            dark.spectrum.centroid_hz, bright.spectrum.centroid_hz
        );
        assert!(bright.spectrum.centroid_hz > dark.spectrum.centroid_hz * 2.0);
        // LFO で揺らすと明るさが時間とともに上下する
        let spread = |d: &crate::timbre::SoundDescriptors| {
            let c = &d.spectrum.centroid_curve_hz;
            c.iter().cloned().fold(f32::MIN, f32::max) - c.iter().cloned().fold(f32::MAX, f32::min)
        };
        let still = render(0.5, 0.0);
        let wobble = render(0.5, 0.8);
        assert!(
            spread(&wobble) > spread(&still) * 2.0 + 50.0,
            "{} vs {}",
            spread(&wobble),
            spread(&still)
        );
    }

    #[test]
    fn sends_feed_a_shared_reverb_bus() {
        use crate::export::render_project;
        use glaux_core::{Effect, FxId, Send, Track, TrackId, TrackKind};
        // 短い音 + リバーブを挿したバス(リバーブ 100% wet)
        let mut project = project_with_notes(vec![note(0, 240, 72, 110)]);
        let bus_id = TrackId::new();
        let mut bus = Track::new(bus_id.clone(), "Reverb", TrackKind::Bus);
        let mut rv = Effect::builtin(FxId::new(), "reverb");
        rv.params.insert("mix".into(), 1.0.into());
        rv.params.insert("size".into(), 0.9.into());
        bus.effects.push(rv);
        project.tracks.push(bus);
        let sr = 48_000.0;
        // 音が消えた後(0.5〜1.5 秒)のエネルギー
        let tail = |x: &[f32]| -> f32 {
            x.chunks(2)
                .skip((0.5 * sr) as usize)
                .take(sr as usize)
                .map(|c| c[0] * c[0] + c[1] * c[1])
                .sum()
        };
        let render = |p: &Project| render_project(p, sr, &Default::default()).unwrap();
        let dry = render(&project);
        let with_send = |db: f32, pre: bool, vol: f32| {
            let mut p = project.clone();
            p.tracks[0].volume_db = vol;
            p.tracks[0].sends.push(Send {
                target: bus_id.clone(),
                level_db: db,
                pre_fader: pre,
            });
            p
        };
        let wet = render(&with_send(0.0, false, 0.0));
        assert!(
            tail(&wet) > tail(&dry) * 100.0 + 1e-3,
            "{} vs {}",
            tail(&wet),
            tail(&dry)
        );
        // フェーダー後のセンドは元の音量に追従: 元を -60dB にするとほぼ消える
        let post_quiet = render(&with_send(0.0, false, -60.0));
        assert!(tail(&post_quiet) < tail(&wet) * 1e-2);
        // フェーダー前なら元を絞ってもバスには同じだけ届く
        let pre_quiet = render(&with_send(0.0, true, -60.0));
        assert!(
            tail(&pre_quiet) > tail(&wet) * 0.2,
            "{} vs {}",
            tail(&pre_quiet),
            tail(&wet)
        );
        // 元のトラックをソロにしてもバスは鳴る(ソロの影響を受けない)
        let mut solo = with_send(0.0, false, 0.0);
        solo.tracks[0].solo = true;
        assert!((tail(&render(&solo)) - tail(&wet)).abs() < tail(&wet) * 0.01);
        // バスをミュートすれば消える
        let mut muted = with_send(0.0, false, 0.0);
        muted.tracks[1].mute = true;
        let m = tail(&render(&muted));
        assert!(
            (m - tail(&dry)).abs() <= tail(&dry) * 0.01 + 1e-9,
            "{m} vs {}",
            tail(&dry)
        );
    }

    #[test]
    fn volume_automation_fades_and_overrides_fader() {
        use crate::export::render_project;
        use glaux_core::{AutomationLane, AutomationPoint, Curve, ParamPath};

        // フェーダーは -60dB(ほぼ無音)だが、レーンが -60 → 0dB のフェードインを描く
        let mut project = project_with_notes(vec![note(0, 3840, 69, 127)]);
        project.tracks[0].volume_db = -60.0;
        project.tracks[0].automation.push(AutomationLane {
            target: ParamPath::track("volume_db"),
            points: vec![
                AutomationPoint {
                    tick: Tick(0),
                    value: -60.0,
                    curve: Curve::Linear,
                },
                AutomationPoint {
                    tick: Tick(1920), // 1 秒でフェード完了、残り 1 秒は 0dB
                    value: 0.0,
                    curve: Curve::Linear,
                },
            ],
        });
        let out = render_project(&project, 48_000.0, &Default::default()).unwrap();
        let rms = |sl: &[f32]| (sl.iter().map(|s| s * s).sum::<f32>() / sl.len() as f32).sqrt();
        // ステレオ interleaved: 秒 → サンプル対
        let sec = |a: f64, b: f64| &out[(a * 96_000.0) as usize..(b * 96_000.0) as usize];
        let head = rms(sec(0.0, 0.4));
        let tail = rms(sec(1.2, 1.8)); // フェード完了後・ノート内
        assert!(
            tail > head * 4.0,
            "フェードインするはず: head={head} tail={tail}"
        );
        assert!(
            tail > 0.06,
            "レーンがフェーダー(-60dB)より優先されるはず: {tail}"
        );
    }

    #[test]
    fn device_automation_lane_is_baked() {
        use glaux_core::{AutomationLane, AutomationPoint, Curve, ParamPath};
        let mut project = project_with_notes(vec![note(0, 480, 60, 100)]);
        project.tracks[0].automation.push(AutomationLane {
            target: ParamPath::device("cutoff"),
            points: vec![AutomationPoint {
                tick: Tick(960),
                value: 200.0,
                curve: Curve::Linear,
            }],
        });
        let data = build_playback_data(&project, 48_000.0, &SampleBank::default());
        assert_eq!(data.tracks[0].device_auto.len(), 1);
        let (name, points) = &data.tracks[0].device_auto[0];
        assert_eq!(name, "cutoff");
        assert_eq!(points[0].sample, 24_000); // 120bpm: 960 tick = 0.5s
        assert!((points[0].value - 200.0).abs() < 1e-6);
    }

    /// ゲルツェルで周波数 `f` の大きさ
    fn tone_level(x: &[f32], sr: f32, f: f32) -> f32 {
        let w = 2.0 * std::f32::consts::PI * f / sr;
        let (mut s1, mut s2) = (0.0f32, 0.0f32);
        for &v in x {
            let s0 = v + 2.0 * w.cos() * s1 - s2;
            s2 = s1;
            s1 = s0;
        }
        (s1 * s1 + s2 * s2 - 2.0 * w.cos() * s1 * s2).sqrt() / x.len() as f32
    }

    #[test]
    fn layers_sound_with_transpose_range_and_pan() {
        use crate::export::render_project;
        use glaux_core::{Device, Layer, ParamValue};
        let sine = || {
            let mut d = Device::builtin("subtractive");
            d.params
                .insert("waveform".into(), ParamValue::Enum("sine".into()));
            d
        };
        let mut project = project_with_notes(vec![note(0, 1920, 60, 100)]);
        project.tracks[0].device = Some(sine());
        let render = |p: &Project| {
            let st = render_project(p, 48_000.0, &SampleBank::default()).unwrap();
            let l: Vec<f32> = st.iter().step_by(2).take(24_000).copied().collect();
            let r: Vec<f32> = st.iter().skip(1).step_by(2).take(24_000).copied().collect();
            (l, r)
        };
        let c3 = 130.81;
        let (l0, r0) = render(&project);
        assert!(
            tone_level(&l0, 48_000.0, c3) < 0.002,
            "層が無ければ C3 は無い"
        );
        // 1 オクターブ下を重ねる
        let mut sub = Layer::new(sine());
        sub.transpose = -12;
        project.tracks[0].layers = vec![sub.clone()];
        let (l1, r1) = render(&project);
        assert!(tone_level(&l1, 48_000.0, c3) > 0.02, "C3 が鳴る");
        assert!(tone_level(&l1, 48_000.0, 261.63) > 0.02, "本体の C4 も鳴る");
        // 範囲外(鍵盤 0〜59)なら鳴らない
        project.tracks[0].layers[0].key_hi = 59;
        let (l2, _) = render(&project);
        assert!(tone_level(&l2, 48_000.0, c3) < 0.002);
        // 左に振ると、層の音は左だけ
        project.tracks[0].layers[0].key_hi = 127;
        project.tracks[0].layers[0].pan = -1.0;
        let (l3, r3) = render(&project);
        assert!(tone_level(&l3, 48_000.0, c3) > tone_level(&r3, 48_000.0, c3) * 10.0);
        // 本体は左右同じ(層なし・層ありとも)
        assert!(
            (tone_level(&l0, 48_000.0, 261.63) - tone_level(&r0, 48_000.0, 261.63)).abs() < 1e-3
        );
        assert!(
            (tone_level(&l1, 48_000.0, 261.63) - tone_level(&r1, 48_000.0, 261.63)).abs() < 1e-3
        );
        // 消音した層は鳴らない
        project.tracks[0].layers[0].mute = true;
        let (l4, _) = render(&project);
        assert!(tone_level(&l4, 48_000.0, c3) < 0.002);
    }

    #[test]
    fn layers_work_on_a_drum_track() {
        use crate::export::render_project;
        use glaux_core::{Device, Layer, ParamValue};
        let mut project = project_with_notes(vec![note(0, 120, 36, 112)]);
        project.tracks[0].device = Some(Device::builtin("drum"));
        let lvl = |p: &Project| {
            let st = render_project(p, 48_000.0, &SampleBank::default()).unwrap();
            let l: Vec<f32> = st.iter().step_by(2).take(12_000).copied().collect();
            tone_level(&l, 48_000.0, 49.0)
        };
        let before = lvl(&project);
        let mut sub = Layer::new({
            let mut d = Device::builtin("subtractive");
            d.params
                .insert("waveform".into(), ParamValue::Enum("sine".into()));
            d
        });
        sub.transpose = -5;
        sub.key_lo = 35;
        sub.key_hi = 36;
        project.tracks[0].layers = vec![sub];
        let after = lvl(&project);
        assert!(after > before * 1.5, "before={before} after={after}");
    }

    /// 重ねた層の SFZ も、CC1 / CC11 の割り当て(カットオフ・音量)で動く。本体と割り当ての有無が違えば、
    /// 共通の音量(値の 2 乗)は割り当てを持たない側にだけ掛かる
    #[test]
    fn layered_sfz_follows_its_own_cc_assignments() {
        use crate::export::render_project;
        use glaux_core::{Device, Layer, ParamValue, PluginSource};
        let dir = tempfile::tempdir().unwrap();
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 48_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut w = hound::WavWriter::create(dir.path().join("a.wav"), spec).unwrap();
        for i in 0..96_000 {
            w.write_sample(((i % 160) as i16 - 80) * 50).unwrap();
        }
        w.finalize().unwrap();
        std::fs::write(
            dir.path().join("cc.sfz"),
            "<region> sample=a.wav cutoff=400 cutoff_oncc1=6000 amplitude_oncc11=100",
        )
        .unwrap();
        std::fs::write(dir.path().join("plain.sfz"), "<region> sample=a.wav").unwrap();
        let sfz = |file: &str| Device {
            source: PluginSource::Sfz {
                instrument: file.into(),
                cc: Default::default(),
            },
            params: Default::default(),
        };
        let mut sine = Device::builtin("subtractive");
        sine.params
            .insert("waveform".into(), ParamValue::Enum("sine".into()));
        let song = |body: &Device, layers: &[&Device], cc1: f64, cc11: &[(u64, f64)]| {
            let mut p = project_with_notes(vec![note(0, 960, 60, 90), note(1440, 960, 64, 90)]);
            p.tracks[0].device = Some(body.clone());
            p.tracks[0].layers = layers.iter().map(|d| Layer::new((*d).clone())).collect();
            let p = with_track_lane(p, "cc1", &[(0, cc1)]);
            with_track_lane(p, "cc11", cc11)
        };
        let ramp: &[(u64, f64)] = &[(0, 0.2), (1920, 1.0), (2400, 0.5)];
        let (cc, plain) = (sfz("cc.sfz"), sfz("plain.sfz"));
        let mut bank = SampleBank::default().with_sfz_dir(dir.path());
        bank.sync(&song(&cc, &[&plain], 0.0, ramp), dir.path());
        let render = |p: &Project| render_project(p, 48_000.0, &bank).unwrap();
        // 2 つの音の和との差(聞こえる音の大きさに対する割合)
        let off = |got: &[f32], a: &[f32], b: &[f32]| {
            let at = |x: &[f32], i: usize| x.get(i).copied().unwrap_or(0.0);
            let n = got.len().max(a.len()).max(b.len());
            let d: Vec<f32> = (0..n).map(|i| at(got, i) - at(a, i) - at(b, i)).collect();
            rms_of(&d) / rms_of(got)
        };
        for cc1 in [0.0, 1.0] {
            let alone = |d: &Device| render(&song(d, &[], cc1, ramp));
            let (s, c, p) = (alone(&sine), alone(&cc), alone(&plain));
            // 層だけが割り当てを持つ・本体だけが持つ・両方持つ・どちらも持たない
            for (body, layer, a, b) in [
                (&sine, &cc, &s, &c),
                (&cc, &sine, &c, &s),
                (&cc, &plain, &c, &p),
                (&cc, &cc, &c, &c),
                (&sine, &plain, &s, &p),
            ] {
                let e = off(&render(&song(body, &[layer], cc1, ramp)), a, b);
                assert!(e < 1e-3, "cc1={cc1}: {:?} + {:?}: {e}", body, layer);
            }
        }
        // CC1 で層のフィルタが開く
        let open = |cc1| render(&song(&sine, &[&cc], cc1, &[(0, 1.0)]));
        let moved = off(&open(1.0), &open(0.0), &[]);
        assert!(moved > 0.05, "{moved}");
        // 声ごとに音量を掛けるのは、割り当ての有無が混ざるときだけ
        let splits = |body, layer| {
            let data = build_playback_data(&song(body, &[layer], 0.0, ramp), 48_000.0, &bank);
            data.tracks[0].splits_expression()
        };
        assert!(splits(&sine, &cc) && splits(&cc, &plain));
        assert!(!splits(&cc, &cc) && !splits(&sine, &plain));
    }

    #[test]
    fn sfz_that_failed_is_retried_when_the_file_appears() {
        use glaux_core::{Device, PluginSource};
        let dir = tempfile::tempdir().unwrap();
        let mut project = project_with_notes(vec![note(0, 960, 60, 100)]);
        project.tracks[0].device = Some(Device {
            source: PluginSource::Sfz {
                instrument: "later/inst.sfz".into(),
                cc: Default::default(),
            },
            params: Default::default(),
        });
        let mut bank = SampleBank::default().with_sfz_dir(dir.path());
        bank.sync(&project, dir.path());
        assert!(bank
            .get_sfz("later/inst.sfz", &Default::default())
            .is_none());
        // 後から音源を入れる
        std::fs::create_dir_all(dir.path().join("later")).unwrap();
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 48_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut w = hound::WavWriter::create(dir.path().join("later/a.wav"), spec).unwrap();
        for i in 0..4800 {
            w.write_sample(((i % 100) as i16 - 50) * 200).unwrap();
        }
        w.finalize().unwrap();
        std::fs::write(dir.path().join("later/inst.sfz"), "<region> sample=a.wav").unwrap();
        bank.sync(&project, dir.path());
        assert!(
            bank.get_sfz("later/inst.sfz", &Default::default())
                .is_some(),
            "読み直す"
        );
    }

    #[test]
    fn only_used_assets_are_loaded() {
        use glaux_core::{AssetId, Device, PluginSource};
        let mut project = project_with_notes(vec![]);
        let a = AssetId::from_sha256_hex(&"aa".repeat(32)).unwrap();
        let b = AssetId::from_sha256_hex(&"bb".repeat(32)).unwrap();
        project.tracks[0].device = Some(Device {
            source: PluginSource::Sampler { asset: a.clone() },
            params: Default::default(),
        });
        let used = used_assets(&project);
        assert!(used.contains(&a), "サンプラーの音源は使っている");
        assert!(!used.contains(&b), "どこからも参照されない素材は読まない");
    }

    #[test]
    fn macros_move_their_targets() {
        use glaux_core::{AutomationLane, AutomationPoint, Curve, Macro, MacroTarget, ParamPath};
        let mut project = project_with_notes(vec![note(0, 3840, 60, 100)]);
        project.tracks[0].device = Some(glaux_core::Device::builtin("subtractive"));
        project.tracks[0].macros = vec![Macro {
            name: "明るさ".into(),
            value: 0.5,
            targets: vec![
                MacroTarget {
                    target: ParamPath::device("cutoff"),
                    min: 200.0,
                    max: 2200.0,
                    curve: 0.0,
                },
                MacroTarget {
                    target: ParamPath::track("volume_db"),
                    min: -12.0,
                    max: 0.0,
                    curve: 0.0,
                },
            ],
        }];
        // 今の値(0.5)がつまみに写る
        let data = build_playback_data(&project, 48_000.0, &SampleBank::default());
        match &data.tracks[0].instrument {
            InstrumentParams::Subtractive(p) => {
                assert!((p.cutoff - 1200.0).abs() < 1.0, "{}", p.cutoff)
            }
            other => panic!("{other:?}"),
        }
        assert!((data.tracks[0].base_amp - db_to_amp(-6.0)).abs() < 1e-3);
        // macro/1 のオートメーションは、割り当て先のオートメーションになる
        project.tracks[0].automation.push(AutomationLane {
            target: ParamPath::Macro { index: 1 },
            points: vec![
                AutomationPoint {
                    tick: Tick(0),
                    value: 0.0,
                    curve: Curve::Linear,
                },
                AutomationPoint {
                    tick: Tick(1920),
                    value: 1.0,
                    curve: Curve::Linear,
                },
            ],
        });
        let data = build_playback_data(&project, 48_000.0, &SampleBank::default());
        let (name, points) = &data.tracks[0].device_auto[0];
        assert_eq!(name, "cutoff");
        assert!((points[0].value - 200.0).abs() < 1e-6);
        assert!((points.last().unwrap().value - 2200.0).abs() < 1e-6);
        let mid = points.iter().find(|p| p.sample >= 24_000).unwrap();
        assert!((mid.value - 1200.0).abs() < 20.0, "{}", mid.value);
        assert!(
            !data.tracks[0].vol_db_auto.is_empty(),
            "音量もオートメーションになる"
        );
    }

    #[test]
    fn clap_params_take_modulators_and_macros() {
        use glaux_core::{LfoShape, Macro, MacroTarget, Modulator, ParamPath, PluginSource};
        let mut project = project_with_notes(vec![note(0, 3840, 60, 100)]);
        let t = &mut project.tracks[0];
        t.device = Some(glaux_core::Device {
            source: PluginSource::Clap {
                plugin_id: "test.synth".into(),
                state: None,
            },
            params: Default::default(),
        });
        // 変調: 範囲 0〜1、中心 0.5 で ±0.25(4 分の周期)
        t.modulators.push(Modulator {
            target: ParamPath::device("clap:7"),
            shape: LfoShape::Sine,
            sync: Some("1/4".into()),
            rate_hz: 0.0,
            depth: 0.25,
            phase: 0.0,
            range: Some((0.0, 1.0)),
            center: Some(0.5),
            per_note: false,
        });
        // マクロ: clap:9 を 0.2〜0.8 で(値 0.5 → 0.5)
        t.macros.push(Macro {
            name: "明るさ".into(),
            value: 0.5,
            targets: vec![MacroTarget {
                target: ParamPath::device("clap:9"),
                min: 0.2,
                max: 0.8,
                curve: 0.0,
            }],
        });
        glaux_core::check_modulators(&t.modulators).unwrap();
        glaux_core::check_macros(&t.macros).unwrap();
        let data = build_playback_data(&project, 48_000.0, &SampleBank::default());
        let auto = &data.tracks[0].plugin_auto;
        let lane = |id: u32| auto.iter().find(|(i, _)| *i == id).map(|(_, p)| p);
        // 変調は値を書き換えず、ずれ(±0.25)として別に持つ(プラグインが受けなければ値 = 中心 + ずれで送る)
        assert!(lane(7).is_none());
        let m = &data.tracks[0].plugin_mods[0];
        assert_eq!((m.id, m.fx_slot), (7, None));
        assert_eq!((m.fixed, m.lo, m.hi), (0.5, 0.0, 1.0));
        let at = |sample: u64| m.offsets.iter().find(|p| p.sample >= sample).unwrap().value;
        assert!(at(0).abs() < 1e-3);
        assert!((at(6_000) - 0.25).abs() < 0.02, "{}", at(6_000));
        assert!(m.per_note.is_empty());
        assert!((lane(9).unwrap()[0].value - 0.5).abs() < 1e-6);
        // 音ごと: 音源のつまみは頭から揺らす LFO として持ち、トラック全体のずれには入れない
        let mut poly = project.clone();
        poly.tracks[0].modulators[0].per_note = true;
        let data = build_playback_data(&poly, 48_000.0, &SampleBank::default());
        let m = &data.tracks[0].plugin_mods[0];
        assert_eq!(m.per_note.len(), 1);
        assert!(
            (m.per_note[0].hz - 2.0).abs() < 1e-4,
            "120 BPM の 4 分 = 2Hz"
        );
        assert!((m.per_note[0].at(0.125) - 0.25).abs() < 1e-3);
        assert!(m.offsets.iter().all(|p| p.value == 0.0));
        // 範囲の無い CLAP の変調は通らない
        let mut bad = project.tracks[0].modulators.clone();
        bad[0].range = None;
        assert!(glaux_core::check_modulators(&bad).is_err());
    }

    #[test]
    fn modulators_bake_into_automation_lanes() {
        use glaux_core::{LfoShape, Modulator, ParamPath};
        let mut project = project_with_notes(vec![note(0, 3840, 60, 100)]);
        project.tracks[0].modulators.push(Modulator {
            target: ParamPath::device("cutoff"),
            shape: LfoShape::Sine,
            sync: Some("1/4".into()),
            rate_hz: 0.0,
            depth: 2000.0,
            phase: 0.0,
            range: None,
            center: None,
            per_note: false,
        });
        let data = build_playback_data(&project, 48_000.0, &SampleBank::default());
        let (name, points) = &data.tracks[0].device_auto[0];
        assert_eq!(name, "cutoff");
        // 既定 8000Hz を中心に ±2000、4 分(0.5 秒 = 24000 サンプル)の周期
        let at = |sample: u64| points.iter().find(|p| p.sample >= sample).unwrap().value;
        assert!((at(0) - 8000.0).abs() < 1.0);
        assert!((at(6_000) - 10_000.0).abs() < 50.0, "{}", at(6_000));
        assert!((at(18_000) - 6_000.0).abs() < 50.0, "{}", at(18_000));
        assert!((at(30_000) - 10_000.0).abs() < 50.0);
        // 範囲(40〜12000)に収める
        project.tracks[0].modulators[0].depth = 9000.0;
        let data = build_playback_data(&project, 48_000.0, &SampleBank::default());
        let (_, points) = &data.tracks[0].device_auto[0];
        assert!(points.iter().all(|p| (40.0..=12000.0).contains(&p.value)));
        // 既存のオートメーションがあれば、その値を中心に揺らす
        project.tracks[0].modulators[0].depth = 100.0;
        project.tracks[0]
            .automation
            .push(glaux_core::AutomationLane {
                target: ParamPath::device("cutoff"),
                points: vec![glaux_core::AutomationPoint {
                    tick: Tick(0),
                    value: 1000.0,
                    curve: Default::default(),
                }],
            });
        let data = build_playback_data(&project, 48_000.0, &SampleBank::default());
        assert_eq!(data.tracks[0].device_auto.len(), 1);
        let (_, points) = &data.tracks[0].device_auto[0];
        assert!(points.iter().all(|p| (900.0..=1100.0).contains(&p.value)));
    }

    #[test]
    fn cutoff_automation_sweeps_brightness() {
        use crate::export::render_project;
        use glaux_core::{AutomationLane, AutomationPoint, Curve, ParamPath};

        // 低カットオフ → 高カットオフのスイープ。後半ほど高域(隣接差分)が増える
        let mut project = project_with_notes(vec![note(0, 3840, 45, 110)]);
        let mut device = glaux_core::Device::builtin("subtractive");
        device.params.insert("sustain".into(), 1.0.into());
        device.params.insert("release".into(), 0.05.into());
        device.params.insert("filter_env".into(), 0.0.into()); // スイープはレーンだけで
        project.tracks[0].device = Some(device);
        project.tracks[0].automation.push(AutomationLane {
            target: ParamPath::device("cutoff"),
            points: vec![
                AutomationPoint {
                    tick: Tick(0),
                    value: 150.0,
                    curve: Curve::Hold, // 1 秒間こもったまま
                },
                AutomationPoint {
                    tick: Tick(1920), // 1 秒で全開に
                    value: 9000.0,
                    curve: Curve::Linear,
                },
            ],
        });
        let out = render_project(&project, 48_000.0, &Default::default()).unwrap();
        // 左 ch の「隣接差分 RMS / RMS」= 音量に依らない高域の割合で前半と後半を比較
        let brightness = |a: f64, b: f64| -> f32 {
            let s = (a * 48_000.0) as usize;
            let e = (b * 48_000.0) as usize;
            let (mut dd, mut ss) = (0.0f32, 0.0f32);
            for i in s..e {
                let d = out[(i + 1) * 2] - out[i * 2];
                dd += d * d;
                ss += out[i * 2] * out[i * 2];
            }
            (dd / ss.max(1e-12)).sqrt()
        };
        let head = brightness(0.2, 0.6);
        let tail = brightness(1.4, 1.9);
        assert!(
            tail > head * 2.0,
            "スイープで高域の割合が増えるはず: head={head} tail={tail}"
        );
    }

    #[test]
    fn effect_param_automation_changes_output() {
        use crate::export::render_project;
        use glaux_core::{AutomationLane, AutomationPoint, Curve, Effect, FxId, ParamPath};
        // 歪みの出力レベルを -24dB → +6dB に上げていく。後半ほど大きくなるはず
        let mut project = project_with_notes(vec![note(0, 3840, 57, 110)]);
        let fx_id = FxId::new();
        let mut dist = Effect::builtin(fx_id.clone(), "distortion");
        dist.params.insert("level_db".into(), (-24.0).into());
        project.tracks[0].effects.push(dist);
        project.tracks[0].automation.push(AutomationLane {
            target: ParamPath::effect(fx_id, "level_db"),
            points: vec![
                AutomationPoint {
                    tick: Tick(0),
                    value: -24.0,
                    curve: Curve::Linear,
                },
                AutomationPoint {
                    tick: Tick(3840),
                    value: 6.0,
                    curve: Curve::Linear,
                },
            ],
        });
        let data = build_playback_data(&project, 48_000.0, &SampleBank::default());
        assert_eq!(data.tracks[0].fx_auto.len(), 1);
        let out = render_project(&project, 48_000.0, &Default::default()).unwrap();
        let rms = |a: f64, b: f64| {
            let sl = &out[(a * 96_000.0) as usize..(b * 96_000.0) as usize];
            (sl.iter().map(|s| s * s).sum::<f32>() / sl.len() as f32).sqrt()
        };
        let head = rms(0.1, 0.4);
        let tail = rms(1.5, 1.9);
        assert!(
            tail > head * 5.0,
            "レベルが上がっていくはず: head={head} tail={tail}"
        );

        // バイパスしたエフェクトのレーンは無視される
        project.tracks[0].effects[0].bypass = true;
        let data = build_playback_data(&project, 48_000.0, &SampleBank::default());
        assert!(data.tracks[0].fx_auto.is_empty());
    }

    #[test]
    fn master_automation_fades_volume_and_moves_effect_param() {
        use crate::export::render_project;
        use glaux_core::{AutomationLane, AutomationPoint, Curve, Effect, FxId, ParamPath};
        let lin = |tick: u64, value: f64| AutomationPoint {
            tick: Tick(tick),
            value,
            curve: Curve::Linear,
        };
        // マスター音量: -60 → 0dB のフェードイン
        let mut project = project_with_notes(vec![note(0, 3840, 69, 127)]);
        project.master.automation.push(AutomationLane {
            target: ParamPath::track("volume_db"),
            points: vec![lin(0, -60.0), lin(1920, 0.0)],
        });
        let out = render_project(&project, 48_000.0, &Default::default()).unwrap();
        let rms = |out: &[f32], a: f64, b: f64| {
            let sl = &out[(a * 96_000.0) as usize..(b * 96_000.0) as usize];
            (sl.iter().map(|s| s * s).sum::<f32>() / sl.len() as f32).sqrt()
        };
        let (head, tail) = (rms(&out, 0.0, 0.4), rms(&out, 1.2, 1.8));
        assert!(
            tail > head * 4.0,
            "マスターでフェードインするはず: {head} {tail}"
        );

        // マスターのエフェクトのパラメータ: 歪みの出力を -24 → +6dB
        let mut project = project_with_notes(vec![note(0, 3840, 57, 110)]);
        let fx_id = FxId::new();
        let mut dist = Effect::builtin(fx_id.clone(), "distortion");
        dist.params.insert("level_db".into(), (-24.0).into());
        project.master.effects.push(dist);
        project.master.automation.push(AutomationLane {
            target: ParamPath::effect(fx_id, "level_db"),
            points: vec![lin(0, -24.0), lin(3840, 6.0)],
        });
        let data = build_playback_data(&project, 48_000.0, &SampleBank::default());
        assert_eq!(data.master_fx_auto.len(), 1);
        let out = render_project(&project, 48_000.0, &Default::default()).unwrap();
        let (head, tail) = (rms(&out, 0.1, 0.4), rms(&out, 1.5, 1.9));
        assert!(
            tail > head * 5.0,
            "マスターの歪みが大きくなるはず: {head} {tail}"
        );
    }

    /// 音色のオートメーションは細かく(約 2.7ms ごとに)評価され、書き出しで階段にならない
    /// (以前は処理単位の頭で 1 回だけ評価し、書き出しでは 4096 フレーム = 85ms 刻みだった)
    #[test]
    fn device_automation_is_smooth_in_export() {
        use crate::export::render_project;
        use glaux_core::{AutomationLane, AutomationPoint, Curve, ParamPath};

        // 440Hz の純粋なサイン波(うなりが出ないように、ユニゾン・サブ・ノイズ・フィルタを外す)
        let mut project = project_with_notes(vec![note(0, 3840, 69, 110)]);
        let mut d = glaux_core::Device::builtin("subtractive");
        d.params.insert(
            "waveform".into(),
            glaux_core::ParamValue::Enum("sine".into()),
        );
        for (k, v) in [
            ("sustain", 1.0),
            ("unison", 1.0),
            ("detune", 0.0),
            ("sub", 0.0),
            ("noise", 0.0),
            ("filter_env", 0.0),
            ("cutoff", 12000.0),
        ] {
            d.params.insert(k.into(), v.into());
        }
        project.tracks[0].device = Some(d);
        project.tracks[0].automation.push(AutomationLane {
            target: ParamPath::device("gain_db"),
            points: vec![
                AutomationPoint {
                    tick: Tick(0),
                    value: -24.0,
                    curve: Curve::Linear,
                },
                AutomationPoint {
                    tick: Tick(3840),
                    value: 6.0,
                    curve: Curve::Linear,
                },
            ],
        });
        let out = render_project(&project, 48_000.0, &Default::default()).unwrap();
        // 25ms(440Hz のちょうど 11 周期)ごとの RMS(dB)を、0.2〜1.8 秒で見る
        let db: Vec<f32> = out
            .chunks(1200 * 2)
            .map(|c| {
                let e = c.iter().map(|v| v * v).sum::<f32>() / c.len() as f32;
                10.0 * e.max(1e-12).log10()
            })
            .collect();
        let steps: Vec<f32> = db[8..72].windows(2).map(|w| w[1] - w[0]).collect();
        let max = steps.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        let min = steps.iter().fold(f32::MAX, |m, v| m.min(*v));
        // 30dB / 2 秒 = 25ms で 0.375dB ずつ滑らかに上がる。85ms の階段だと、0dB の区間と 1.3dB の段差が交互に出る
        eprintln!("25ms ごとの変化: 最小 {min:.3} / 最大 {max:.3}dB");
        assert!(
            max < 0.6 && min > 0.15,
            "段差あり: 最小 {min:.3} / 最大 {max:.3}dB"
        );
    }

    #[test]
    fn pan_automation_moves_left_to_right() {
        use crate::export::render_project;
        use glaux_core::{AutomationLane, AutomationPoint, Curve, ParamPath};

        let mut project = project_with_notes(vec![note(0, 3840, 69, 110)]);
        project.tracks[0].automation.push(AutomationLane {
            target: ParamPath::track("pan"),
            points: vec![
                AutomationPoint {
                    tick: Tick(0),
                    value: -1.0,
                    curve: Curve::Linear,
                },
                AutomationPoint {
                    tick: Tick(3840),
                    value: 1.0,
                    curve: Curve::Linear,
                },
            ],
        });
        let out = render_project(&project, 48_000.0, &Default::default()).unwrap();
        let n = out.len() / 2;
        let energy = |range: std::ops::Range<usize>, ch: usize| -> f32 {
            range.map(|i| out[i * 2 + ch].powi(2)).sum()
        };
        let head_l = energy(0..n / 4, 0);
        let head_r = energy(0..n / 4, 1);
        let tail_l = energy(n / 2..n * 3 / 4, 0);
        let tail_r = energy(n / 2..n * 3 / 4, 1);
        assert!(head_l > head_r * 5.0, "冒頭は左寄りのはず");
        assert!(tail_r > tail_l * 2.0, "後半は右寄りのはず");
    }

    #[test]
    fn tempo_segments_convert_both_ways() {
        use glaux_core::{TempoEvent, TempoMap};
        // 0〜3840 tick は 120bpm(25 samples/tick)、以降 60bpm(50 samples/tick)
        let mut project = project_with_notes(vec![]);
        project.tempo_map = TempoMap::new(vec![
            TempoEvent {
                tick: Tick(0),
                bpm: 120.0,
            },
            TempoEvent {
                tick: Tick(3840),
                bpm: 60.0,
            },
        ])
        .unwrap();
        let data = build_playback_data(&project, 48_000.0, &SampleBank::default());
        assert_eq!(data.tempo.len(), 2);
        assert_eq!(data.tempo[1].sample, 96_000);
        assert!((data.sample_to_tick(48_000) - 1920.0).abs() < 1e-9);
        assert!((data.sample_to_tick(96_000 + 50_000) - 4840.0).abs() < 1e-9);
        assert_eq!(data.tick_to_sample(1920.0), 48_000);
        assert_eq!(data.tick_to_sample(4840.0), 146_000);
    }

    #[test]
    fn next_beat_follows_time_signature() {
        use glaux_core::TimeSigEvent;
        let mut project = project_with_notes(vec![]);
        project.time_sig_map = vec![
            TimeSigEvent {
                tick: Tick(0),
                num: 4,
                den: 4,
                grouping: None,
            },
            TimeSigEvent {
                tick: Tick(3840),
                num: 7,
                den: 8,
                grouping: None,
            },
        ];
        let data = build_playback_data(&project, 48_000.0, &SampleBank::default());
        // 120bpm: 1 拍(4 分)= 24000 サンプル
        let b0 = data.next_beat(0).unwrap();
        assert_eq!((b0.sample, b0.downbeat), (0, true));
        let b1 = data.next_beat(1).unwrap();
        assert_eq!((b1.sample, b1.downbeat), (24_000, false));
        // 2 小節目(tick 3840 = 96000)からは 8 分拍 = 12000 サンプル、7 拍で小節
        let b = data.next_beat(96_001).unwrap();
        assert_eq!((b.sample, b.downbeat), (108_000, false));
        let bar3 = data.next_beat(96_000 + 12_000 * 7).unwrap();
        assert!(bar3.downbeat);
    }

    #[test]
    fn tempo_change_keeps_musical_position() {
        use crate::render::{Renderer, Shared};
        use glaux_core::{TempoEvent, TempoMap};
        use std::sync::atomic::Ordering;
        use std::sync::Arc;

        let mk = |bpm: f64| {
            let mut p = project_with_notes(vec![note(0, 3840 * 4, 60, 100)]);
            p.tempo_map = TempoMap::new(vec![TempoEvent { tick: Tick(0), bpm }]).unwrap();
            build_playback_data(&p, 48_000.0, &SampleBank::default())
        };
        let shared = Arc::new(Shared::new(mk(120.0)));
        shared.playing.store(true, Ordering::Release);
        let mut r = Renderer::new(shared.clone());
        let mut buf = vec![0.0f32; 4800 * 2];
        for _ in 0..10 {
            r.process(&mut buf, 2); // 1 秒 = tick 1920 @120bpm
        }
        assert_eq!(shared.pos.load(Ordering::Acquire), 48_000);

        // 60bpm に差し替え: tick 1920 は 2 秒 = 96000 サンプルに相当する
        shared.data.store(Arc::new(mk(60.0)));
        r.process(&mut buf, 2);
        assert_eq!(
            shared.pos.load(Ordering::Acquire),
            96_000 + 4800,
            "テンポ変更後も音楽的位置(tick)が保たれるはず"
        );
    }

    /// 1 秒のサイン波 WAV を書き、それを音声クリップとして置いたプロジェクトを作る
    fn audio_clip_project(dir: &std::path::Path, clip_start: u64, clip_len: u64) -> Project {
        use glaux_core::{Asset, AssetId, TrackKind};
        std::fs::create_dir_all(dir.join("audio")).unwrap();
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 48_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut w = hound::WavWriter::create(dir.join("audio/tone.wav"), spec).unwrap();
        for i in 0..48_000 {
            let s = (i as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin();
            w.write_sample((s * 20_000.0) as i16).unwrap();
        }
        w.finalize().unwrap();

        let mut project = Project::new("a");
        let asset_id = AssetId::from_sha256_hex("abcd").unwrap();
        project.assets.insert(
            asset_id.clone(),
            Asset {
                path: "audio/tone.wav".into(),
                sample_rate: 48_000,
                channels: 1,
                frames: 48_000,
            },
        );
        let mut track = Track::new(TrackId::new(), "Gt", TrackKind::Audio);
        track.clips.push(Clip::new_audio(
            ClipId::new(),
            "take",
            Tick(clip_start),
            Tick(clip_len),
            asset_id,
        ));
        project.tracks.push(track);
        project
    }

    #[test]
    fn offline_loading_keeps_the_engine_bank_unlocked_and_evicts_nothing() {
        use glaux_core::{Asset, AssetId};
        let tmp = tempfile::tempdir().unwrap();
        // エンジンは曲 A を持っている。書き出すのは、別の素材を使う曲 B
        let a = audio_clip_project(tmp.path(), 0, 1920);
        let id_a = a.assets.keys().next().unwrap().clone();
        let id_b = AssetId::from_sha256_hex("beef").unwrap();
        let mut b = a.clone();
        let asset: Asset = b.assets.remove(&id_a).unwrap();
        b.assets.insert(id_b.clone(), asset);
        if let ClipContent::Audio { asset, .. } = &mut b.tracks[0].clips[0].content {
            *asset = id_b.clone();
        }
        let engine = std::sync::Mutex::new(SampleBank::load(&a, tmp.path()));
        let playing = engine.lock().unwrap().get(&id_a).unwrap().clone();

        let got = SampleBank::offline_from_engine(&engine, |bank| {
            assert!(engine.try_lock().is_ok(), "読み込みの間はロックを持たない");
            bank.sync_without_evict(&b, tmp.path());
        });
        assert!(got.get(&id_b).is_some(), "足りないものを読む");
        let mut e = engine.lock().unwrap();
        assert!(
            Arc::ptr_eq(e.get(&id_a).unwrap(), &playing),
            "再生中の曲の音源を追い出さない・入れ替えない"
        );
        assert!(
            Arc::ptr_eq(e.get(&id_b).unwrap(), got.get(&id_b).unwrap()),
            "読んだ分は次から使い回す(二重に持たない)"
        );
        // エンジン自身の同期では、使わないものが片付く
        e.sync(&a, tmp.path());
        assert!(e.get(&id_a).is_some() && e.get(&id_b).is_none());
    }

    #[test]
    fn merging_never_replaces_what_the_engine_loaded_meanwhile() {
        let tmp = tempfile::tempdir().unwrap();
        let p = audio_clip_project(tmp.path(), 0, 1920);
        let id = p.assets.keys().next().unwrap().clone();
        let engine = std::sync::Mutex::new(SampleBank::default());
        let got = SampleBank::offline_from_engine(&engine, |bank| {
            bank.sync_without_evict(&p, tmp.path());
            // 読んでいる間に、エンジンも同じ素材を読んだ
            engine.lock().unwrap().sync(&p, tmp.path());
        });
        let e = engine.lock().unwrap();
        assert!(!Arc::ptr_eq(e.get(&id).unwrap(), got.get(&id).unwrap()));
        assert_eq!(e.map.len(), 1);
    }

    #[test]
    fn granular_plays_grains_from_an_asset() {
        use crate::export::render_project;
        use glaux_core::{Device, ParamValue};
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        // 1 秒の 440Hz を素材に、2 秒の音(素材より長く伸びる)
        let base = audio_clip_project(dir, 0, 1920);
        let asset = base.assets.keys().next().unwrap().clone();
        let mut project = project_with_notes(vec![note(0, 3840, 60, 127)]);
        project.assets = base.assets.clone();
        let mut d = Device::builtin("granular");
        d.params
            .insert("sample".into(), ParamValue::Enum(asset.to_string()));
        project.tracks[0].device = Some(d);
        assert!(used_assets(&project).contains(&asset));
        let bank = SampleBank::load(&project, dir);
        let InstrumentParams::Granular(p) =
            bake_track_instrument(&project.tracks[0], &bank, 48_000.0)
        else {
            panic!("granular のはず");
        };
        assert!(p.data.is_some(), "素材を読んで渡す");
        let out = render_project(&project, 48_000.0, &bank).unwrap();
        // 1.2〜1.8 秒(素材の長さを超えた所)も鳴っていて、左右に広がっている(既定の spread 0.5)
        let seg = &out[2 * 57_600..2 * 86_400];
        let (mut l, mut r, mut diff) = (0.0f32, 0.0f32, 0.0f32);
        for c in seg.chunks(2) {
            l += c[0] * c[0];
            r += c[1] * c[1];
            diff += (c[0] - c[1]) * (c[0] - c[1]);
        }
        assert!(l > 1.0 && r > 1.0, "鳴り続ける: {l} {r}");
        assert!(diff > (l + r) * 0.01, "左右に広がる");
        // 素材が無ければ無音(落ちない)
        let InstrumentParams::Granular(p) =
            bake_track_instrument(&project.tracks[0], &SampleBank::default(), 48_000.0)
        else {
            panic!("granular のはず");
        };
        assert!(p.data.is_none());
    }

    #[test]
    fn wavetable_plays_a_table_made_from_audio() {
        use glaux_core::{Asset, AssetId, Device, ParamValue};
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        std::fs::create_dir_all(dir.join("audio")).unwrap();
        // 1 周期 2048 点のノコギリ波を 2 枚並べた WAV(浮動小数)
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 48_000,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        let mut w = hound::WavWriter::create(dir.join("audio/table.wav"), spec).unwrap();
        for i in 0..4096 {
            w.write_sample(1.0 - 2.0 * (i % 2048) as f32 / 2048.0)
                .unwrap();
        }
        w.finalize().unwrap();
        let mut project = Project::new("wt");
        let asset = AssetId::from_sha256_hex(&"ab".repeat(32)).unwrap();
        project.assets.insert(
            asset.clone(),
            Asset {
                path: "audio/table.wav".into(),
                sample_rate: 48_000,
                channels: 1,
                frames: 4096,
            },
        );
        let mut track = Track::new(TrackId::new(), "Wt", glaux_core::TrackKind::Midi);
        let mut d = Device::builtin("wavetable");
        d.params
            .insert("table".into(), ParamValue::Enum(asset.to_string()));
        track.device = Some(d);
        project.tracks.push(track);
        assert!(used_assets(&project).contains(&asset));
        let bank = SampleBank::load(&project, dir);
        assert_eq!(bank.get_table(&asset).map(|t| t.frames()), Some(2));
        let InstrumentParams::Wavetable(p) =
            bake_track_instrument(&project.tracks[0], &bank, 48_000.0)
        else {
            panic!("wavetable のはず");
        };
        assert!(p.user.is_some(), "音声から作ったテーブルで鳴らす");
        // 素材が無いときは内蔵の analog で鳴らす(落ちない)
        let InstrumentParams::Wavetable(p) =
            bake_track_instrument(&project.tracks[0], &SampleBank::default(), 48_000.0)
        else {
            panic!("wavetable のはず");
        };
        assert!(p.user.is_none());
    }

    #[test]
    fn sampler_follows_the_song_tempo() {
        use glaux_core::{Device, ParamValue, PluginSource};
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let mut project = audio_clip_project(dir, 0, 1920);
        let asset = project.assets.keys().next().unwrap().clone();
        // 音声クリップは外して、同じ素材(1 秒)をサンプラーの音源にする。元のテンポは曲の倍
        project.tracks[0].clips.clear();
        let song = project.tempo_map.bpm_at(Tick(0));
        let mut device = Device {
            source: PluginSource::Sampler {
                asset: asset.clone(),
            },
            params: Default::default(),
        };
        device
            .params
            .insert("orig_bpm".into(), ParamValue::Float(song * 2.0));
        project.tracks[0].device = Some(device);
        let mut bank = SampleBank::load(&project, dir);
        let st = bank
            .get_sampler_stretched(&asset, song * 2.0)
            .expect("伸縮してある")
            .clone();
        assert!(
            (st.frames.len() as i64 - 96_000).abs() < 50,
            "曲が元の半分の速さなら倍の長さ: {}",
            st.frames.len()
        );
        let InstrumentParams::Sampler(p) =
            bake_track_instrument(&project.tracks[0], &bank, 48_000.0)
        else {
            panic!("サンプラーのはず");
        };
        assert!(Arc::ptr_eq(&p.data, &st), "伸縮した波形で鳴らす");
        // 元のテンポを曲と同じにすると伸縮しない(元の波形)
        project.tracks[0]
            .device
            .as_mut()
            .unwrap()
            .params
            .insert("orig_bpm".into(), ParamValue::Float(song));
        bank.sync(&project, dir);
        assert!(bank.get_sampler_stretched(&asset, song).is_none());
        let InstrumentParams::Sampler(p) =
            bake_track_instrument(&project.tracks[0], &bank, 48_000.0)
        else {
            panic!("サンプラーのはず");
        };
        assert_eq!(p.data.frames.len(), 48_000);
    }

    #[test]
    fn stereo_audio_clip_keeps_left_and_right() {
        use crate::export::render_project;
        use glaux_core::{Asset, AssetId, TempoEvent, TempoMap, TrackKind};
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        std::fs::create_dir_all(dir.join("audio")).unwrap();
        // 左だけ鳴るステレオの WAV(1 秒)
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: 48_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut w = hound::WavWriter::create(dir.join("audio/left.wav"), spec).unwrap();
        for i in 0..48_000 {
            let s = (i as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin();
            w.write_sample((s * 20_000.0) as i16).unwrap();
            w.write_sample(0i16).unwrap();
        }
        w.finalize().unwrap();
        let loaded = load_wav(&dir.join("audio/left.wav")).unwrap();
        assert!(loaded.side.is_some());
        assert!(load_wav_mono(&dir.join("audio/left.wav"))
            .unwrap()
            .side
            .is_none());

        let mut project = Project::new("st");
        let asset_id = AssetId::from_sha256_hex("abce").unwrap();
        project.assets.insert(
            asset_id.clone(),
            Asset {
                path: "audio/left.wav".into(),
                sample_rate: 48_000,
                channels: 2,
                frames: 48_000,
            },
        );
        let mut track = Track::new(TrackId::new(), "St", TrackKind::Audio);
        track.clips.push(Clip::new_audio(
            ClipId::new(),
            "take",
            Tick(0),
            Tick(1920),
            asset_id,
        ));
        project.tracks.push(track);
        let lr = |p: &Project| -> (f32, f32) {
            let bank = SampleBank::load(p, dir);
            let out = render_project(p, 48_000.0, &bank).unwrap();
            let e = |ch: usize| {
                out.chunks(2)
                    .take(40_000)
                    .map(|c| c[ch] * c[ch])
                    .sum::<f32>()
            };
            (e(0), e(1))
        };
        let (l, r) = lr(&project);
        assert!(l > 100.0 * r.max(1e-6), "左だけ鳴る: {l} / {r}");
        // パンは左右バランス: 中央で左の音量はモノラル素材と同じ(√2 補正)、右へ振ると左が下がる
        let mut right = project.clone();
        right.tracks[0].pan = 0.8;
        let (l2, _) = lr(&right);
        assert!(l2 < l * 0.5, "右へ振ると左が小さくなる: {l2} vs {l}");
        // テンポ追従で伸縮しても左右は保たれる
        let mut follow = project.clone();
        follow.tempo_map = TempoMap::new(vec![TempoEvent {
            tick: Tick(0),
            bpm: 100.0,
        }])
        .unwrap();
        if let glaux_core::ClipContent::Audio { stretch, .. } =
            &mut follow.tracks[0].clips[0].content
        {
            *stretch = glaux_core::Stretch::Follow {
                original_bpm: 120.0,
            };
        }
        let (l3, r3) = lr(&follow);
        assert!(l3 > 100.0 * r3.max(1e-6), "伸縮後も左だけ: {l3} / {r3}");
    }

    #[test]
    fn audio_clip_plays_in_its_region_only() {
        use crate::export::render_project;
        let tmp = tempfile::tempdir().unwrap();
        // クリップは 0.5 秒(tick 960)から 1 小節(2 秒)だが波形は 1 秒しかない
        let project = audio_clip_project(tmp.path(), 960, 3840);
        let bank = SampleBank::load(&project, tmp.path());
        let data = build_playback_data(&project, 48_000.0, &bank);
        assert_eq!(data.audio_events.len(), 1);
        assert_eq!(data.audio_events[0].start, 24_000);
        assert_eq!(data.end_sample, 24_000 + 96_000);

        let out = render_project(&project, 48_000.0, &bank).unwrap();
        let rms = |a: f64, b: f64| {
            let e = ((b * 96_000.0) as usize).min(out.len());
            let sl = &out[(a * 96_000.0) as usize..e];
            (sl.iter().map(|s| s * s).sum::<f32>() / sl.len() as f32).sqrt()
        };
        assert!(rms(0.0, 0.4) < 1e-4, "クリップ前は無音");
        assert!(rms(0.6, 1.4) > 0.2, "クリップ区間は鳴る");
        assert!(rms(1.6, 1.9) < 1e-4, "波形を読み切ったら止まる");
    }

    /// 参考曲のトラックは曲の音(書き出し・解析)に入らず、聴き比べのときだけ鳴る。遅い再生は音程を変えずに遅くなる
    #[test]
    fn reference_track_plays_only_when_listening_and_slow_playback_keeps_pitch() {
        use crate::render::{RefMode, Renderer, Shared};
        use std::sync::atomic::Ordering;
        let tmp = tempfile::tempdir().unwrap();
        // 0.5 秒から 1 秒の 440Hz
        let mut project = audio_clip_project(tmp.path(), 960, 1920);
        project.tracks[0].reference = true;
        let bank = SampleBank::load(&project, tmp.path());
        let data = build_playback_data(&project, 48_000.0, &bank);
        assert!(data.audio_events.is_empty());
        assert_eq!(data.reference.len(), 1);
        assert_eq!(data.end_sample, 0, "曲の長さに入らない");
        // 書き出しは無音
        let out = crate::export::render_project(&project, 48_000.0, &bank).unwrap_or_default();
        assert!(out.iter().all(|v| v.abs() < 1e-6));

        let shared = Arc::new(Shared::new(data));
        let play = |mode: RefMode, speed: f32, secs: f64| -> (Vec<f32>, u64) {
            shared.ref_mode.store(mode.code(), Ordering::Release);
            shared.speed.store(speed.to_bits(), Ordering::Release);
            shared.seek.store(0, Ordering::Release);
            shared.playing.store(true, Ordering::Release);
            let mut r = Renderer::new(shared.clone());
            let mut out = Vec::new();
            let mut buf = vec![0.0f32; 512 * 2];
            for _ in 0..(secs * 48_000.0 / 512.0) as usize {
                r.process(&mut buf, 2);
                out.extend(buf.chunks(2).map(|c| c[0]));
            }
            (out, shared.pos.load(Ordering::Acquire))
        };
        let rms = |x: &[f32]| (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt();
        let (off, _) = play(RefMode::Off, 1.0, 1.0);
        assert!(rms(&off[26_000..46_000]) < 1e-4, "ふつうの再生では鳴らない");
        let (on, _) = play(RefMode::Reference, 1.0, 1.0);
        assert!(rms(&on[26_000..46_000]) > 0.2, "参考曲を聴くと鳴る");
        // 半分の速さ: 1.4 秒で曲の位置は約 0.7 秒。0.5 秒からの参考曲が約 1 秒(倍の時間)後から鳴り、音程は 440Hz のまま
        let (slow, pos) = play(RefMode::Reference, 0.5, 1.6);
        assert!(
            (pos as f64 / 48_000.0 - 0.8).abs() < 0.1,
            "位置 {}",
            pos as f64 / 48_000.0
        );
        assert!(rms(&slow[..40_000]) < 0.05, "まだ鳴らない");
        let mid = &slow[56_000..72_000];
        assert!(rms(mid) > 0.2, "伸ばした参考曲が鳴る");
        let crossings = mid.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count();
        let freq = crossings as f64 / (mid.len() as f64 / 48_000.0);
        assert!((freq - 440.0).abs() < 10.0, "{freq} Hz");
    }

    /// テンポ追従のクリップだけを長くしても、素材の尽きた先は作らない(クリップの長さの確保で落ちていた)
    #[test]
    fn long_follow_clip_stops_where_the_source_ends() {
        use glaux_core::Stretch;
        let tmp = tempfile::tempdir().unwrap();
        // 1 秒の素材を、長さ 3.8 億 tick(120BPM で約 55 時間)のクリップに置く
        let mut project = audio_clip_project(tmp.path(), 0, 380_000_000);
        if let ClipContent::Audio { stretch, .. } = &mut project.tracks[0].clips[0].content {
            *stretch = Stretch::Follow {
                original_bpm: 100.0,
            };
        }
        let bank = SampleBank::load(&project, tmp.path());
        let data = build_playback_data(&project, 48_000.0, &bank);
        let n = data.audio_events[0].data.frames.len();
        // 100BPM の素材を 120BPM で鳴らす → 1 秒の素材は約 0.83 秒
        assert!((39_000..=41_000).contains(&n), "{n}");
    }

    #[test]
    fn follow_clip_stretches_with_tempo_and_keeps_pitch() {
        use crate::export::render_project;
        use glaux_core::{Stretch, TempoEvent, TempoMap};
        let tmp = tempfile::tempdir().unwrap();
        // 1 秒の 440Hz を 120BPM の素材(= 2 拍)として置き、プロジェクトを 60BPM にする
        // → 2 拍 = 2 秒に伸びる(音程は 440Hz のまま)
        let mut project = audio_clip_project(tmp.path(), 0, 1920);
        let clip = &mut project.tracks[0].clips[0];
        if let ClipContent::Audio { stretch, .. } = &mut clip.content {
            *stretch = Stretch::Follow {
                original_bpm: 120.0,
            };
        }
        project.tempo_map = TempoMap::new(vec![TempoEvent {
            tick: Tick(0),
            bpm: 60.0,
        }])
        .unwrap();
        let mut bank = SampleBank::load(&project, tmp.path());
        let data = build_playback_data(&project, 48_000.0, &bank);
        let ev = &data.audio_events[0];
        assert_eq!(ev.end, 96_000, "クリップは 2 秒");
        assert_eq!(ev.data.frames.len(), 96_000, "伸縮済み波形も 2 秒");
        assert_eq!(ev.offset, 0.0);

        let out = render_project(&project, 48_000.0, &bank).unwrap();
        let left: Vec<f32> = out.iter().step_by(2).copied().collect();
        let body = &left[4_800..86_400];
        let rms = (body.iter().map(|v| v * v).sum::<f32>() / body.len() as f32).sqrt();
        assert!(rms > 0.2, "伸ばした区間ずっと鳴る: {rms}");
        let crossings: Vec<usize> = (1..body.len())
            .filter(|&i| body[i - 1] < 0.0 && body[i] >= 0.0)
            .collect();
        let freq = (crossings.len() - 1) as f32 * 48_000.0
            / (crossings[crossings.len() - 1] - crossings[0]) as f32;
        assert!((freq - 440.0).abs() < 3.0, "音程は変わらない: {freq}");

        // 同じ条件なら作り直さない(Arc が同じ)/ テンポを元に戻すと伸縮しない
        let before = ev.data.clone();
        bank.sync(&project, tmp.path());
        let again = build_playback_data(&project, 48_000.0, &bank);
        assert!(Arc::ptr_eq(&before, &again.audio_events[0].data));
        project.tempo_map = TempoMap::new(vec![TempoEvent {
            tick: Tick(0),
            bpm: 120.0,
        }])
        .unwrap();
        bank.sync(&project, tmp.path());
        let same = build_playback_data(&project, 48_000.0, &bank);
        assert_eq!(
            same.audio_events[0].data.frames.len(),
            48_000,
            "元の素材をそのまま使う"
        );
    }

    /// 0 秒から 1 秒まで 440Hz、だんだん大きくなる(前後の向きが音量で分かる)素材を置いたプロジェクト
    fn swell_project(dir: &std::path::Path, clip_len: u64) -> Project {
        let project = audio_clip_project(dir, 0, clip_len);
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 48_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut w = hound::WavWriter::create(dir.join("audio/tone.wav"), spec).unwrap();
        for i in 0..48_000 {
            let t = i as f32 / 48_000.0;
            let s = (t * 440.0 * std::f32::consts::TAU).sin() * t;
            w.write_sample((s * 20_000.0) as i16).unwrap();
        }
        w.finalize().unwrap();
        project
    }

    /// 音声クリップの逆再生・音程・テンポ追従・読み始めを変える
    fn set_audio(clip: &mut Clip, rev: bool, semitones: f32, follow: Option<f64>, from: u64) {
        let ClipContent::Audio {
            reverse,
            pitch_semitones,
            stretch,
            offset_samples,
            ..
        } = &mut clip.content
        else {
            panic!("音声クリップのはず")
        };
        *reverse = rev;
        *pitch_semitones = semitones;
        *offset_samples = from;
        *stretch = follow.map_or(glaux_core::Stretch::None, |original_bpm| {
            glaux_core::Stretch::Follow { original_bpm }
        });
    }

    /// 書き出した左チャンネル
    fn left_of(project: &Project, dir: &std::path::Path) -> Vec<f32> {
        let bank = SampleBank::load(project, dir);
        crate::export::render_project(project, 48_000.0, &bank)
            .unwrap()
            .iter()
            .step_by(2)
            .copied()
            .collect()
    }

    fn rms_of(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
    }

    fn pitch_of(x: &[f32]) -> f32 {
        let up: Vec<usize> = (1..x.len())
            .filter(|&i| x[i - 1] < 0.0 && x[i] >= 0.0)
            .collect();
        (up.len() - 1) as f32 * 48_000.0 / (up[up.len() - 1] - up[0]) as f32
    }

    #[test]
    fn reversed_clip_plays_its_slice_backwards() {
        let tmp = tempfile::tempdir().unwrap();
        // 0.25 秒から 0.5 秒ぶん(120BPM で 960 tick)
        let mut project = swell_project(tmp.path(), 960);
        set_audio(&mut project.tracks[0].clips[0], false, 0.0, None, 12_000);
        let forward = left_of(&project, tmp.path());
        set_audio(&mut project.tracks[0].clips[0], true, 0.0, None, 12_000);
        let backward = left_of(&project, tmp.path());
        // 逆再生は、同じ範囲を裏返したもの(24000 サンプル。補間の端は除く)
        for i in 10..23_990 {
            assert!(
                (backward[i] - forward[23_999 - i]).abs() < 1e-3,
                "{i}: {} / {}",
                backward[i],
                forward[23_999 - i]
            );
        }
        // フェードインは再生の時間に掛かる(逆再生の頭が静かになる)
        if let ClipContent::Audio { fade_in_ms, .. } = &mut project.tracks[0].clips[0].content {
            *fade_in_ms = 100.0;
        }
        let faded = left_of(&project, tmp.path());
        assert!(rms_of(&faded[..480]) < rms_of(&backward[..480]) * 0.2);
        assert!((faded[10_000] - backward[10_000]).abs() < 1e-5);
    }

    #[test]
    fn fades_follow_the_chosen_curve() {
        use glaux_core::FadeCurve;
        let tmp = tempfile::tempdir().unwrap();
        // 1 秒ちょうどのクリップ。入り 200ms・終わり 400ms
        let mut project = audio_clip_project(tmp.path(), 0, 1920);
        let plain = left_of(&project, tmp.path());
        let mut set = |curve: FadeCurve| {
            if let ClipContent::Audio {
                fade_in_ms,
                fade_out_ms,
                fade_in_curve,
                fade_out_curve,
                ..
            } = &mut project.tracks[0].clips[0].content
            {
                (*fade_in_ms, *fade_out_ms) = (200.0, 400.0);
                (*fade_in_curve, *fade_out_curve) = (curve, curve);
            }
            left_of(&project, tmp.path())
        };
        // 直線は、曲線を選べるようになる前の式と 1 ビットも違わない
        let old_gain = |i: usize| {
            let mut amp = 1.0f32;
            if i < 9_600 {
                amp *= i as f32 / 9_600.0;
            }
            if 48_000 - i < 19_200 {
                amp *= (48_000 - i) as f32 / 19_200.0;
            }
            amp
        };
        let linear = set(FadeCurve::Linear);
        for i in 0..linear.len().min(47_990) {
            assert!((linear[i] - plain[i] * old_gain(i)).abs() < 1e-6, "{i}");
        }
        // 音量の比(元の波形に対する倍率)が、選んだ曲線になる
        let at =
            |y: &[f32], i: usize| rms_of(&y[i - 240..i + 240]) / rms_of(&plain[i - 240..i + 240]);
        for curve in [
            FadeCurve::Linear,
            FadeCurve::EqualPower,
            FadeCurve::Exponential,
            FadeCurve::SCurve,
        ] {
            let y = set(curve);
            for x in [0.25f32, 0.5, 0.75] {
                let head = at(&y, (x * 9_600.0) as usize);
                let tail = at(&y, 48_000 - (x * 19_200.0) as usize);
                assert!((head - curve.gain(x)).abs() < 0.01, "{curve:?} {x}: {head}");
                assert!((tail - curve.gain(x)).abs() < 0.01, "{curve:?} {x}: {tail}");
            }
            assert!((at(&y, 19_200) - 1.0).abs() < 1e-3);
        }
    }

    /// ワープマーカーを置く((素材のサンプル, クリップの tick))
    fn set_warp(clip: &mut Clip, markers: &[(u64, u64)]) {
        if let ClipContent::Audio { warp_markers, .. } = &mut clip.content {
            *warp_markers = markers
                .iter()
                .map(|&(source_sample, t)| glaux_core::WarpMarker {
                    source_sample,
                    clip_tick: Tick(t),
                })
                .collect();
        }
    }

    /// `at` に 1 サンプルの打点(左だけ大きい)を並べた 2 秒の素材
    fn clicks_project(dir: &std::path::Path, at: &[usize]) -> Project {
        let project = audio_clip_project(dir, 0, 3_840);
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: 48_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut w = hound::WavWriter::create(dir.join("audio/tone.wav"), spec).unwrap();
        for i in 0..96_000 {
            let v = if at.contains(&i) { 24_000 } else { 0 };
            w.write_sample(v).unwrap();
            w.write_sample(v / 4).unwrap();
        }
        w.finalize().unwrap();
        project
    }

    /// 大きい所の位置(サンプル)
    fn hits(x: &[f32]) -> Vec<usize> {
        let mut out: Vec<usize> = Vec::new();
        for (i, v) in x.iter().enumerate() {
            if v.abs() > 0.2 && out.last().is_none_or(|l| i - l > 500) {
                out.push(i);
            }
        }
        out
    }

    #[test]
    fn warp_markers_move_the_hits_to_the_given_time() {
        use glaux_core::StretchQuality;
        let tmp = tempfile::tempdir().unwrap();
        // 打点 0.5・1.0・1.5 秒。真ん中だけ 0.1 秒遅らせる(120BPM: 1 秒 = 1920 tick)
        let mut project = clicks_project(tmp.path(), &[24_000, 48_000, 72_000]);
        let plain = left_of(&project, tmp.path());
        assert_eq!(hits(&plain), [24_000, 48_000, 72_000]);
        for (rev, semitones, quality) in [
            (false, 0.0, StretchQuality::Standard),
            (false, 0.0, StretchQuality::Hq),
            (true, 0.0, StretchQuality::Standard),
            (true, 0.0, StretchQuality::Hq),
            (false, -5.0, StretchQuality::Standard),
        ] {
            let clip = &mut project.tracks[0].clips[0];
            set_audio(clip, rev, semitones, None, 0);
            if let ClipContent::Audio {
                stretch_quality, ..
            } = &mut clip.content
            {
                *stretch_quality = quality;
            }
            set_warp(clip, &[(24_000, 960), (48_000, 2_112), (72_000, 2_880)]);
            let bank = SampleBank::load(&project, tmp.path());
            let out = crate::export::render_project(&project, 48_000.0, &bank).unwrap();
            let side = |c: usize| -> Vec<f32> { out.iter().skip(c).step_by(2).copied().collect() };
            let (l, r) = (side(0), side(1));
            let mut want = vec![24_000, 52_800, 72_000];
            if rev {
                want = want.iter().rev().map(|t| 96_000 - t).collect();
            }
            let got = hits(&l);
            assert_eq!(got.len(), 3, "{rev} {semitones} {quality:?}: {got:?}");
            for (g, w) in got.iter().zip(&want) {
                // 音程をずらすと打点の前後に響きが付くので、少し広く見る
                let near = if semitones == 0.0 { 2 } else { 40 };
                assert!(
                    g.abs_diff(*w) <= near,
                    "{rev} {semitones} {quality:?}: {got:?} / {want:?}"
                );
                // 左右の大きさの比(定位)はそのまま
                let around = |x: &[f32]| rms_of(&x[g - 200..g + 200]);
                assert!((around(&r) / around(&l) - 0.25).abs() < 0.01);
            }
        }
        // マーカーを消す・置いただけで動かさないと、元の音に 1 ビットも違わず戻る
        for markers in [&[][..], &[(24_000, 960), (48_000, 1_920)]] {
            let clip = &mut project.tracks[0].clips[0];
            set_audio(clip, false, 0.0, None, 0);
            set_warp(clip, markers);
            assert_eq!(left_of(&project, tmp.path()), plain);
        }
    }

    #[test]
    fn warping_a_tone_keeps_its_pitch_and_follows_the_tempo() {
        use glaux_core::{TempoEvent, TempoMap};
        let tmp = tempfile::tempdir().unwrap();
        // 1 秒の 440Hz を、頭と終わりのマーカーで 1.5 秒に伸ばす
        let mut project = audio_clip_project(tmp.path(), 0, 2_880);
        set_warp(&mut project.tracks[0].clips[0], &[(0, 0), (48_000, 2_880)]);
        let mut bank = SampleBank::load(&project, tmp.path());
        let wave = |p: &Project, bank: &SampleBank| {
            build_playback_data(p, 48_000.0, bank).audio_events[0]
                .data
                .clone()
        };
        let out = left_of(&project, tmp.path());
        assert!(rms_of(&out[60_000..68_000]) > 0.2, "伸ばした所も鳴る");
        assert!((pitch_of(&out[4_800..66_000]) - 440.0).abs() < 2.0);
        // 同じ条件なら作り直さず、マーカーを動かすと作り直す
        let first = wave(&project, &bank);
        bank.sync(&project, tmp.path());
        assert!(Arc::ptr_eq(&first, &wave(&project, &bank)));
        set_warp(&mut project.tracks[0].clips[0], &[(0, 0), (48_000, 2_400)]);
        bank.sync(&project, tmp.path());
        assert!(!Arc::ptr_eq(&first, &wave(&project, &bank)));
        // 追従していなくても、マーカーの間は拍に付いていく(60BPM なら倍の長さ)
        project.tempo_map = TempoMap::new(vec![TempoEvent {
            tick: Tick(0),
            bpm: 60.0,
        }])
        .unwrap();
        let slow = left_of(&project, tmp.path());
        assert!(rms_of(&slow[100_000..115_000]) > 0.2);
        // 解析に渡す波形は、クリップの頭から聞こえる長さぶん
        let src = load_wav(&tmp.path().join("audio/tone.wav")).unwrap();
        let clip = &mut project.tracks[0].clips[0];
        set_warp(clip, &[(0, 480), (24_000, 960)]);
        let clip = project.tracks[0].clips[0].clone();
        let heard = warped_clip_sound(&project, &clip, &src).unwrap();
        assert!(
            rms_of(&heard.frames[..23_900]) < 1e-6,
            "素材の頭より前は無音"
        );
        assert!(rms_of(&heard.frames[26_000..40_000]) > 0.2);
        let mut plain = clip;
        set_warp(&mut plain, &[]);
        assert!(warped_clip_sound(&project, &plain, &src).is_none());
    }

    #[test]
    fn stretch_quality_switches_the_wave_and_keeps_the_stereo_image() {
        use glaux_core::StretchQuality;
        let tmp = tempfile::tempdir().unwrap();
        // 左右で違う音(左 440Hz、右 660Hz)を 2 倍に伸ばす
        let mut project = audio_clip_project(tmp.path(), 0, 3840);
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: 48_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut w = hound::WavWriter::create(tmp.path().join("audio/tone.wav"), spec).unwrap();
        for i in 0..48_000 {
            for f in [440.0, 660.0] {
                let s = (i as f32 / 48_000.0 * f * std::f32::consts::TAU).sin();
                w.write_sample((s * 12_000.0) as i16).unwrap();
            }
        }
        w.finalize().unwrap();
        set_audio(&mut project.tracks[0].clips[0], false, 0.0, Some(240.0), 0);
        let mut bank = SampleBank::load(&project, tmp.path());
        let wave = |bank: &SampleBank, project: &Project| {
            build_playback_data(project, 48_000.0, bank).audio_events[0]
                .data
                .clone()
        };
        let standard = wave(&bank, &project);
        if let ClipContent::Audio {
            stretch_quality, ..
        } = &mut project.tracks[0].clips[0].content
        {
            *stretch_quality = StretchQuality::Hq;
        }
        bank.sync(&project, tmp.path());
        let hq = wave(&bank, &project);
        assert!(!Arc::ptr_eq(&standard, &hq), "作り直す");
        assert_eq!(standard.frames.len(), hq.frames.len());
        let side = hq.side.as_ref().expect("ステレオのまま");
        let pick = |sign: f32| -> Vec<f32> {
            (9_600..86_400)
                .map(|i| hq.frames[i] + sign * side[i])
                .collect()
        };
        // 左右それぞれの音程と大きさが保たれ、混ざらない
        for (x, f) in [(pick(1.0), 440.0), (pick(-1.0), 660.0)] {
            assert!((pitch_of(&x) - f).abs() < 2.0, "{} Hz", pitch_of(&x));
            assert!((rms_of(&x) - 12_000.0 / 32_768.0 * 0.5f32.sqrt()).abs() < 0.01);
        }
    }

    #[test]
    fn reversed_clip_longer_than_its_source_starts_silent_and_resumes_after_seek() {
        use crate::render::{Renderer, Shared};
        use std::sync::atomic::Ordering;
        let tmp = tempfile::tempdir().unwrap();
        // 1 秒の素材を 2 秒のクリップに: 前半は無音、1 秒から大きい方が先に鳴る
        let mut project = swell_project(tmp.path(), 3840);
        set_audio(&mut project.tracks[0].clips[0], true, 0.0, None, 0);
        let out = left_of(&project, tmp.path());
        assert!(rms_of(&out[..47_900]) < 1e-5, "前半は無音");
        assert!(rms_of(&out[48_100..60_000]) > rms_of(&out[80_000..95_000]) * 2.0);
        // 無音の間へシークしても、鳴り出しがそろう
        let bank = SampleBank::load(&project, tmp.path());
        let shared = Arc::new(Shared::new(build_playback_data(&project, 48_000.0, &bank)));
        let mut r = Renderer::new(shared.clone());
        shared.seek.store(40_000, Ordering::Release);
        shared.playing.store(true, Ordering::Release);
        let mut buf = vec![0.0f32; 7_000 * 2];
        r.process(&mut buf, 2);
        assert!(rms_of(&buf) < 1e-5, "まだ無音");
        r.process(&mut buf, 2);
        assert!(rms_of(&buf[4_000..]) > 0.1, "素材の終わりから鳴る");
    }

    #[test]
    fn pitched_clip_keeps_its_length() {
        let tmp = tempfile::tempdir().unwrap();
        let mut project = audio_clip_project(tmp.path(), 0, 1920);
        for (semitones, rev) in [(12.0f32, false), (-7.0, false), (3.0, true)] {
            set_audio(&mut project.tracks[0].clips[0], rev, semitones, None, 0);
            let out = left_of(&project, tmp.path());
            let body = &out[6_000..42_000];
            let want = 440.0 * 2f32.powf(semitones / 12.0);
            let f = pitch_of(body);
            assert!((f - want).abs() < want * 0.01, "{semitones}: {f} / {want}");
            assert!(rms_of(body) > 0.2, "長さいっぱい鳴る");
        }
    }

    #[test]
    fn pitch_and_reverse_work_with_tempo_follow() {
        use glaux_core::{TempoEvent, TempoMap};
        let tmp = tempfile::tempdir().unwrap();
        // 120BPM の 1 秒の素材(2 拍)を 60BPM で → 2 秒。1 オクターブ上で逆再生
        let mut project = swell_project(tmp.path(), 1920);
        project.tempo_map = TempoMap::new(vec![TempoEvent {
            tick: Tick(0),
            bpm: 60.0,
        }])
        .unwrap();
        set_audio(&mut project.tracks[0].clips[0], true, 12.0, Some(120.0), 0);
        let out = left_of(&project, tmp.path());
        let f = pitch_of(&out[10_000..40_000]);
        assert!((f - 880.0).abs() < 9.0, "{f}");
        // だんだん大きくなる素材の逆なので、だんだん小さくなる
        assert!(rms_of(&out[8_000..20_000]) > rms_of(&out[70_000..82_000]) * 2.0);
    }

    #[test]
    fn splitting_a_reversed_clip_sounds_the_same() {
        let tmp = tempfile::tempdir().unwrap();
        // 素材より長いクリップ(先頭が無音)を、無音の中・音の中で分ける
        for at in [700u64, 2400, 3000] {
            let mut project = swell_project(tmp.path(), 3840);
            set_audio(&mut project.tracks[0].clips[0], true, 0.0, None, 4_800);
            let whole = left_of(&project, tmp.path());
            let id = project.tracks[0].clips[0].id.clone();
            project
                .apply(&glaux_core::Command::SplitClip {
                    id,
                    at: Tick(at),
                    new_id: ClipId::new(),
                })
                .unwrap();
            let split = left_of(&project, tmp.path());
            // 分け目(1 サンプルの補間の端)の周りだけ除いて同じ
            let cut = (at * 25) as usize;
            for (i, (a, b)) in whole.iter().zip(&split).enumerate() {
                if i.abs_diff(cut) > 4 {
                    assert!((a - b).abs() < 2e-3, "{at} tick, {i}: {a} / {b}");
                }
            }
        }
    }

    #[test]
    fn clip_waves_are_rebuilt_only_when_the_sound_changes() {
        let tmp = tempfile::tempdir().unwrap();
        let mut project = audio_clip_project(tmp.path(), 0, 1920);
        let mut bank = SampleBank::default();
        let mut wave = |p: &Project| {
            bank.sync(p, tmp.path());
            bank.get_stretched(p, &p.tracks[0].clips[0])
                .map(|w| w.data.clone())
        };
        assert!(wave(&project).is_none(), "そのまま鳴らすクリップは作らない");
        set_audio(&mut project.tracks[0].clips[0], true, 0.0, None, 0);
        let rev = wave(&project).unwrap();
        // 動かす・音量やフェードを変えるだけでは作り直さない
        project.tracks[0].clips[0].start = Tick(9600);
        if let ClipContent::Audio { gain_db, .. } = &mut project.tracks[0].clips[0].content {
            *gain_db = -6.0;
        }
        assert!(Arc::ptr_eq(&rev, &wave(&project).unwrap()));
        // 音程・向き・読み始めを変えたら別の波形
        set_audio(&mut project.tracks[0].clips[0], true, 2.0, None, 0);
        let pitched = wave(&project).unwrap();
        assert!(!Arc::ptr_eq(&rev, &pitched));
        set_audio(&mut project.tracks[0].clips[0], false, 2.0, None, 0);
        assert!(!Arc::ptr_eq(&pitched, &wave(&project).unwrap()));
        set_audio(&mut project.tracks[0].clips[0], false, 0.0, None, 0);
        assert!(wave(&project).is_none());
    }

    /// 逆再生・音程のずらしのクリップだけを長くしても、素材の外は作らない
    #[test]
    fn long_reversed_and_pitched_clips_do_not_allocate_the_silence() {
        let tmp = tempfile::tempdir().unwrap();
        let mut project = audio_clip_project(tmp.path(), 0, 380_000_000);
        for (rev, semitones) in [(true, 0.0), (true, 5.0), (false, -5.0)] {
            set_audio(&mut project.tracks[0].clips[0], rev, semitones, None, 0);
            let bank = SampleBank::load(&project, tmp.path());
            let data = build_playback_data(&project, 48_000.0, &bank);
            let ev = &data.audio_events[0];
            assert!(
                (47_990..=48_010).contains(&ev.data.frames.len()),
                "{}",
                ev.data.frames.len()
            );
            assert_eq!(ev.offset < 0.0, rev, "逆再生は先頭が無音");
        }
    }

    #[test]
    fn audio_clip_resumes_mid_clip_after_seek_and_pause() {
        use crate::render::{Renderer, Shared};
        use std::sync::atomic::Ordering;
        use std::sync::Arc;
        let tmp = tempfile::tempdir().unwrap();
        let project = audio_clip_project(tmp.path(), 0, 3840);
        let bank = SampleBank::load(&project, tmp.path());
        let shared = Arc::new(Shared::new(build_playback_data(&project, 48_000.0, &bank)));
        let mut r = Renderer::new(shared.clone());
        let mut buf = vec![0.0f32; 4800 * 2];
        let rms = |b: &[f32]| (b.iter().map(|s| s * s).sum::<f32>() / b.len() as f32).sqrt();

        // クリップ途中(0.5 秒)へシークして再生 → 鳴る
        shared.seek.store(24_000, Ordering::Release);
        shared.playing.store(true, Ordering::Release);
        r.process(&mut buf, 2);
        assert!(rms(&buf) > 0.2, "途中からでも鳴るはず");

        // 一時停止 → 無音、再開 → 続きから鳴る
        shared.playing.store(false, Ordering::Release);
        r.process(&mut buf, 2);
        assert!(rms(&buf) < 1e-6);
        shared.playing.store(true, Ordering::Release);
        r.process(&mut buf, 2);
        assert!(rms(&buf) > 0.2, "再開後も鳴るはず");
    }

    #[test]
    fn pan_and_volume_shape_gains() {
        let mut project = project_with_notes(vec![]);
        project.tracks[0].pan = -1.0; // full L
        project.tracks[0].volume_db = -6.0;
        let data = build_playback_data(&project, 48_000.0, &SampleBank::default());
        let t = &data.tracks[0];
        assert!(t.gain_l > 0.0);
        assert!(t.gain_r.abs() < 1e-6);
        // -6dB ≒ 0.5012
        assert!((t.gain_l - db_to_amp(-6.0)).abs() < 1e-6);
    }
}
