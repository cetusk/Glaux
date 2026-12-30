//! MCP ツール層。
//!
//! ここは「AI が読む API ドキュメント」でもある。ツールの description には
//! いつ使うか・注意点を書く。
//!
//! すべての編集は `glaux_core::Command` に変換して Session アクターに送る。
//! 各レスポンスには `project_version`(版数。編集・undo・redo のたびに増え、戻らない)を含め、
//! AI が自分の把握が古くなっていないか判断できるようにする。

use crate::actor::{Mutated, SessionHandle};
use glaux_core::{Author, Command, EntryId};
use glaux_engine::plugins::PluginSite;
use rmcp::{
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{ServerCapabilities, ServerConfig},
    service::RequestContext,
    tool, tool_handler, tool_router, RoleServer, ServerHandler,
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{json, Value};

/// アプリのチャットで動いている AI のモデル名(アプリが init イベントなどから設定する)
pub type ChatModel = std::sync::Arc<std::sync::RwLock<Option<String>>>;

/// アプリのチャットが MCP の接続先 URL に付ける印(作者名にモデル名を使う)
pub const CHAT_QUERY: &str = "glaux_chat=1";

#[derive(Clone)]
pub struct GlauxServer {
    handle: SessionHandle,
    tool_router: ToolRouter<Self>,
    /// アプリのチャットで今動いている AI のモデル名(履歴の作者名に使う。アプリだけが設定する)
    chat_model: ChatModel,
    /// recommend_sound が選ぶ素材。None なら、この PC にあるものを集める
    inventory: Option<std::sync::Arc<crate::recommend::inventory::Inventory>>,
}

// ---- パラメータ型 -------------------------------------------------------

#[derive(Deserialize, JsonSchema)]
pub struct GetProjectParams {
    /// 指定したトラック ID(`trk_xxxxxx`)だけを返す。省略で全トラック。
    #[serde(default)]
    pub track_ids: Option<Vec<String>>,
    /// false で MIDI クリップの `notes` を空にし、代わりに `note_count` を付ける(まず構造を把握するとき)。既定 true。
    #[serde(default)]
    pub include_notes: Option<bool>,
    /// false にするとトラックの `automation` を省く。既定 true。
    #[serde(default)]
    pub include_automation: Option<bool>,
    /// 指定したクリップ ID(`clp_xxxxxx`)だけを返す(それを含むトラックだけ残る)。
    #[serde(default)]
    pub clip_ids: Option<Vec<String>>,
    /// [start_tick, end_tick) に掛かるクリップとノートだけを返す(そのクリップには `notes_in_range: true` と全体の `note_count` が付く)。
    #[serde(default)]
    pub start_tick: Option<u64>,
    #[serde(default)]
    pub end_tick: Option<u64>,
    /// "compact" でノートを配列 `[id, pos, dur, pitch, vel]` にする(量が約半分。奏法・ピッチカーブなどがあるノートだけ
    /// 6 番目にそれらのオブジェクトが付く)。既定 "full"(オブジェクト)。
    #[serde(default)]
    pub note_format: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct ApplyCommandsParams {
    /// 適用するコマンド(glaux の Command JSON)の配列。
    /// 例: `{"op":"set_track_prop","id":"trk_a1b2c3","prop":"volume_db","value":-6.0}`
    pub commands: Vec<Value>,
    /// この編集のまとまりに付けるラベル(履歴・Undo 単位の名前)。日本語可。
    pub label: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct UndoRedoParams {
    /// 取り消し(やり直し)する回数。省略時 1。
    #[serde(default)]
    pub n: Option<u32>,
}

#[derive(Deserialize, JsonSchema)]
pub struct CheckpointParams {
    /// チェックポイント名。後で `revert_to` に渡す。
    pub label: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct RevertToParams {
    /// 戻り先のチェックポイント名(`checkpoint` で付けたもの)。
    pub label: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct RevertEntryParams {
    /// 取り消す履歴エントリの ID(`hst_xxxxxx`。get_history で確認)。
    pub entry_id: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct ListParamsParams {
    /// 対象トラック ID(`trk_xxxxxx`)。省略で内蔵楽器・エフェクトのカタログ。
    #[serde(default)]
    pub track_id: Option<String>,
    /// プラグインのつまみを名前・所属の部分一致で絞り込む(例 "cutoff"、"filter"、"attack")。
    #[serde(default)]
    pub filter: Option<String>,
    /// CLAP プラグインのつまみを最大何個返すか(既定 80)。
    #[serde(default)]
    pub limit: Option<usize>,
    /// プラグインのつまみに choices(選べる値と表示の全部)・scale(0・25・50・75・100% の値と表示)を付けるか。
    /// 省略で、filter を渡したときと 30 個以下のときだけ付く。
    #[serde(default)]
    pub include_scale: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
pub struct AnalyzeAudioParams {
    /// 解析対象のトラック ID の配列。省略で全トラックのミックス、1 つだけならそのトラックの単体。
    #[serde(default)]
    pub track_ids: Option<Vec<String>>,
    /// 解析範囲の開始 tick。省略で曲頭から。
    #[serde(default)]
    pub start_tick: Option<u64>,
    /// 解析範囲の終了 tick。省略で曲末まで。
    #[serde(default)]
    pub end_tick: Option<u64>,
    /// true で各トラックをソロで描き出した要約(tracks)と masking も返す。
    #[serde(default)]
    pub per_track: Option<bool>,
    /// track_ids を渡したとき、マスターのエフェクトも通すか。既定 false
    #[serde(default)]
    pub master_fx: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
pub struct CheckDistortionParams {
    /// 調べるトラックの ID(そのトラックのエフェクトを調べる)
    pub track_id: String,
    /// 比べる範囲の開始 tick。省略で曲頭から(長い曲は範囲を絞ると速い)
    #[serde(default)]
    pub start_tick: Option<u64>,
    /// 比べる範囲の終了 tick。省略で曲末まで
    #[serde(default)]
    pub end_tick: Option<u64>,
    /// ジャンル(critique_mix と同じ)。dubstep / metal などでは潰れ・濁りを責めすぎない。省略で曲の計画から
    #[serde(default)]
    pub genre: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct ImportIrParams {
    /// インパルス応答(IR)の音声ファイルの絶対パス
    pub path: String,
    /// 畳み込みリバーブを挿すトラックの ID。省略でマスター
    #[serde(default)]
    pub track_id: Option<String>,
    /// 響きの割合(0〜1、既定 0.3。センド用のバスなら 1)
    #[serde(default)]
    pub mix: Option<f64>,
}

#[derive(Deserialize, JsonSchema)]
pub struct RefineByWordsParams {
    /// 追い込むトラックの ID
    pub track_id: String,
    /// 近づけたい音色語(英語か日本語。例 ["warm", "soft"] / ["暖かい"])。辞書の語だけ使える
    #[serde(default)]
    pub toward: Vec<String>,
    /// 遠ざけたい音色語(例 ["harsh", "thin"])
    #[serde(default)]
    pub away: Vec<String>,
    /// 動かすつまみを絞る(`<fx_id>/<name>` か `<name>`。例 ["high_gain_db", "lp_freq"])。省略でトラックの内蔵エフェクトのつまみ全部(最大 10)
    #[serde(default)]
    pub params: Vec<String>,
    /// 評価の回数(1 回 1 秒ほど。既定 30、最大 120)
    #[serde(default)]
    pub max_evals: Option<usize>,
    /// false なら案を返すだけ。既定は true(1 回の undo で戻せる)
    #[serde(default)]
    pub apply: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
pub struct MasterMixParams {
    /// 参照曲の音声ファイルの絶対パス
    #[serde(default)]
    pub reference_file: Option<String>,
    /// 目標の音量: "spotify"(-14 LUFS。既定)/ "youtube"(-14)/ "apple"(-16)/ "loud"(-9)/ "reference"(参照曲と同じ。参照曲があるときの既定)
    #[serde(default)]
    pub target: Option<String>,
    /// 目標の統合ラウドネス(LUFS)を数値で(target より優先)
    #[serde(default)]
    pub target_lufs: Option<f64>,
    /// false なら案を返すだけ。既定は true
    #[serde(default)]
    pub apply: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
pub struct CompareMixParams {
    /// 「前」にするチェックポイントの名前。checkpoint / before_entry / back のどれか 1 つ(無ければ直前の 1 編集の前)
    #[serde(default)]
    pub checkpoint: Option<String>,
    /// 「前」にする履歴エントリ ID(そのエントリを適用する直前)
    #[serde(default)]
    pub before_entry: Option<String>,
    /// 最新から n 個の編集を戻した所を「前」にする
    #[serde(default)]
    pub back: Option<usize>,
    /// 比べるトラック ID の配列。省略で全トラックのミックス
    #[serde(default)]
    pub track_ids: Option<Vec<String>>,
    /// 比べる範囲の開始 tick。省略で曲頭から
    #[serde(default)]
    pub start_tick: Option<u64>,
    /// 比べる範囲の終了 tick。省略で曲末まで
    #[serde(default)]
    pub end_tick: Option<u64>,
}

#[derive(Deserialize, JsonSchema)]
pub struct ReviewEditsParams {
    /// 「前」にするチェックポイントの名前。checkpoint / before_entry / back のどれか 1 つ(無ければ直前の 1 編集の前)
    #[serde(default)]
    pub checkpoint: Option<String>,
    /// 「前」にする履歴エントリ ID(そのエントリを適用する直前)
    #[serde(default)]
    pub before_entry: Option<String>,
    /// 最新から n 個の編集を戻した所を「前」にする
    #[serde(default)]
    pub back: Option<usize>,
    /// true で、変わった範囲を描き出してミックスも比べる(compare_mix と同じ指標。数十秒かかることがある)
    #[serde(default)]
    pub render: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
pub struct AnalyzeHarmonyParams {
    /// 対象トラック ID の配列。省略で全トラック(ドラムは自動で除外される)。
    #[serde(default)]
    pub track_ids: Option<Vec<String>>,
    /// 分析範囲の開始 tick。省略で曲頭から。
    #[serde(default)]
    pub start_tick: Option<u64>,
    /// 分析範囲の終了 tick。省略で曲末まで。
    #[serde(default)]
    pub end_tick: Option<u64>,
}

#[derive(Deserialize, JsonSchema)]
pub struct CheckClashesParams {
    /// 対象トラック ID の配列。省略で全トラック(ドラムは自動で除外)
    #[serde(default)]
    pub track_ids: Option<Vec<String>>,
    /// 範囲の開始 tick。省略で曲頭から
    #[serde(default)]
    pub start_tick: Option<u64>,
    /// 範囲の終了 tick。省略で曲末まで
    #[serde(default)]
    pub end_tick: Option<u64>,
    /// ミュートのトラックも入れる(既定 false = 聞こえている音だけ)
    #[serde(default)]
    pub include_muted: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
pub struct AnalyzeRhythmParams {
    /// 対象トラック ID の配列。省略で全トラック(リズムはドラムも対象)。
    #[serde(default)]
    pub track_ids: Option<Vec<String>>,
    /// 分析範囲の開始 tick。省略で曲頭から。
    #[serde(default)]
    pub start_tick: Option<u64>,
    /// 分析範囲の終了 tick。省略で曲末まで。
    #[serde(default)]
    pub end_tick: Option<u64>,
}

#[derive(Deserialize, JsonSchema)]
pub struct GetHistoryParams {
    /// 作者で絞り込む: "human" | "ai" | "system"。省略で全部。
    #[serde(default)]
    pub author: Option<String>,
    /// この履歴エントリ ID(`hst_xxxxxx`)より後だけを返す。
    #[serde(default)]
    pub since: Option<String>,
    /// 返す最大件数(最新側から数える)。省略時は、since があれば全件、なければ最新 50 件(total に全件数)。
    #[serde(default)]
    pub limit: Option<u32>,
}

#[derive(Deserialize, JsonSchema)]
pub struct ListSoundfontsParams {
    /// 指定するとその .sf2 のプリセット一覧(bank / preset / 名前)を返す。
    /// 省略でライブラリフォルダ内のファイル一覧。
    #[serde(default)]
    pub file: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct SetSoundfontParams {
    /// 音源を設定するトラック ID(`trk_xxxxxx`)。
    pub track_id: String,
    /// ライブラリフォルダ内の .sf2 ファイル名(list_soundfonts で確認)。sfz を使うときは省く。
    #[serde(default)]
    pub soundfont: Option<String>,
    /// バンク番号(GM 音色は 0、GM ドラムキットは 128 が慣例)。
    #[serde(default)]
    pub bank: Option<u16>,
    /// プリセット(プログラム)番号。
    #[serde(default)]
    pub preset: Option<u16>,
    /// SFZ の楽器(list_soundfonts の `sfz` にある相対パス。例 "Piano/piano.sfz")。soundfont の代わりに渡す
    #[serde(default)]
    pub sfz: Option<String>,
    /// SFZ の調整つまみの上書き(CC 番号 → 0〜127。例 {"83": 64, "81": 100})。番号は返り値の controls。空の {} で既定に戻す
    #[serde(default)]
    pub sfz_cc: Option<std::collections::BTreeMap<String, u8>>,
}

#[derive(Deserialize, JsonSchema)]
pub struct ImportSampleParams {
    /// 音源を設定するトラック ID(`trk_xxxxxx`)。
    pub track_id: String,
    /// 音声ファイルの絶対パス(WAV / MP3 / FLAC / OGG / M4A)。
    pub path: String,
    /// サンプル自身の音程(MIDI ノート番号。省略時 60 = C4)。この音で等速再生になる。音程のない素材は 60 のままでよい。
    #[serde(default)]
    pub root: Option<u8>,
    /// 鳴らす音源: "sampler"(既定)/ "granular"(音源がすでに granular なら、ほかのつまみは残して素材だけ差し替える)
    #[serde(default)]
    pub instrument: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct ImportWavetableParams {
    /// トラック ID(`trk_xxxxxx`)。音源が wavetable ならテーブルだけ差し替え、それ以外なら wavetable にする
    pub track_id: String,
    /// 音声ファイルの絶対パス(WAV / MP3 / FLAC / OGG / M4A)。1 周期 2048 点を並べた配布形式のテーブルでもよい
    pub path: String,
    /// 切り出す枚数(2〜256。省略時 16)。多いほど position の変化が細かい。配布形式のテーブルでは効かない
    #[serde(default)]
    pub frames: Option<u32>,
}

#[derive(Deserialize, JsonSchema)]
pub struct MakeWavetableParams {
    /// トラック ID(`trk_xxxxxx`)。音源が wavetable ならテーブルだけ差し替え、それ以外なら wavetable にする
    pub track_id: String,
    /// 元。{kind: "recipe"}(今の作り方から続ける。描いた形・加工の並びを残して keys・edits を足す)/
    /// {kind: "shape", name}(sine_to_saw / sine_to_square / analog / pwm / sync / fm / fm_octave / vowels / growl / fold /
    /// harmonic_sweep / digital / organ)/ {kind: "harmonics", keys: [{pos, amps, phases?}]}(位置 0〜1 ごとの倍音の振幅。
    /// amps[0] が基音、phases は回転数 0〜1。間は補間)/ {kind: "expr", formula}(x = 1 周期の中の位置、t = テーブルの位置、どちらも 0〜1。
    /// 例「sin(2*pi*x) + t*0.5*saw(3*x)」。関数 sin cos tan abs sqrt exp log tanh floor sign saw tri sqr min max pow clamp mix)/
    /// {kind: "audio", path}(声・楽器の 1 音)/ {kind: "library", name}(棚)/ {kind: "current"}(今のテーブルを焼き込んで使う)/ {kind: "asset", id}
    pub source: Value,
    /// 作る枚数(2〜256。省略時 64。current / library / asset では元のまま。変えるなら edits の resize)
    #[serde(default)]
    pub frames: Option<u32>,
    /// 加工の手順(順に当てる)。{op: "normalize", per_frame?} / {op: "remove_dc"} / {op: "tilt", db_per_octave} /
    /// {op: "odd_even", odd, even} / {op: "band", from, to, gain_db} / {op: "lowpass", max} /
    /// {op: "phase", mode: zero | align | random, seed?} / {op: "smooth", amount} / {op: "reverse"} / {op: "resize", frames} /
    /// {op: "select", from, to} / {op: "saturate", drive} / {op: "fold", gain} / {op: "formant_shift", semitones} /
    /// {op: "spectral_blur", amount} / {op: "phase_distort", amount} / {op: "sync", ratio}(1〜8)/
    /// {op: "mix", with: <元>, amount?} / {op: "concat", with: <元>}。
    /// fade: [a, b] を付けると、位置 0 で a・位置 1 で b の効き方(0〜1)になる。source が recipe なら今の加工の後ろに足す
    #[serde(default)]
    pub edits: Option<Vec<Value>>,
    /// 手で描く波形。{pos, points: [[x, y], …]}(1 周期の点の並び。x 0〜1・y −1〜1、間は直線)か {pos, amps, phases?}(倍音)。
    /// 元の並びのその位置に重ねる(前後は blend でなじませる)。source が recipe なら、同じ位置の形は置き換える
    #[serde(default)]
    pub keys: Option<Vec<Value>>,
    /// 描いた形を前後になじませる幅(位置の割合 0〜0.5。省略時 0.15)
    #[serde(default)]
    pub blend: Option<f32>,
    /// 棚にもこの名前で置く(全プロジェクト共通。同じ名前は上書き)
    #[serde(default)]
    pub save_as: Option<String>,
    /// 棚に置くときのメモ
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct DescribeWavetableParams {
    /// トラック ID(その音源の今のテーブル)。library と排他
    #[serde(default)]
    pub track_id: Option<String>,
    /// 棚のテーブルの名前
    #[serde(default)]
    pub library: Option<String>,
    /// 抜き出す枚数(1〜32。省略時 8)
    #[serde(default)]
    pub rows: Option<u32>,
}

#[derive(Deserialize, JsonSchema)]
pub struct WavetableLibraryParams {
    /// list / save(トラックの今のテーブルを棚へ)/ load(棚からトラックへ)/ delete / export(WAV に書き出す)
    pub action: String,
    /// 棚の名前(save / load / delete。export では棚のものを書き出すとき)
    #[serde(default)]
    pub name: Option<String>,
    /// トラック ID(save / load。export ではトラックの今のテーブルを書き出すとき)
    #[serde(default)]
    pub track_id: Option<String>,
    /// export の書き出し先(絶対パス。.wav)
    #[serde(default)]
    pub path: Option<String>,
    /// save のメモ
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct ImportAudioClipParams {
    /// 置き先の音声トラック ID(`trk_xxxxxx`、kind: "audio")。
    pub track_id: String,
    /// 音声ファイルの絶対パス(WAV / MP3 / FLAC / OGG / M4A)。
    pub path: String,
    /// クリップの開始位置(tick)。省略で曲頭(0)。
    #[serde(default)]
    pub start_tick: Option<u64>,
    /// クリップ名。省略でファイル名。
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct TranscribeAudioParams {
    /// 譜起こしする音声クリップ ID(`clp_xxxxxx`、kind: "audio")。
    pub clip_id: String,
    /// ノートを置く MIDI トラック ID。省略すると音声トラックの直後に「<名前> MIDI」を新設。
    #[serde(default)]
    pub dest_track_id: Option<String>,
    /// 開始位置と長さを丸めるグリッド(tick)。既定 240(1/16)。0 で丸めない。
    #[serde(default)]
    pub quantize_ticks: Option<u64>,
    /// これより短いノートは捨てる(ms)。既定 80(poly は 128)。
    #[serde(default)]
    pub min_note_ms: Option<f32>,
    /// 方式: "melody"(既定。鼻歌・歌・単音)/ "poly"(和音・伴奏入りの素材)。
    #[serde(default)]
    pub mode: Option<String>,
}

/// 解析・比較の対象の音(clip_id / file / track_id のどれか 1 つ)。
#[derive(Deserialize, JsonSchema, Clone)]
pub struct SoundSourceParams {
    /// 音声クリップ ID(`clp_xxxxxx`、kind: "audio")。クリップが参照している範囲を使う。
    #[serde(default)]
    pub clip_id: Option<String>,
    /// 音声ファイルのパス(WAV / MP3 / FLAC / OGG / M4A)。
    #[serde(default)]
    pub file: Option<String>,
    /// MIDI トラック ID。そのトラックの音源とエフェクトで 1 音だけ鳴らした音を使う。
    #[serde(default)]
    pub track_id: Option<String>,
    /// track_id のときの音の高さ(MIDI ノート番号。既定 60 = C4)。
    #[serde(default)]
    pub pitch: Option<u8>,
    /// track_id のときのベロシティ(既定 100)。
    #[serde(default)]
    pub velocity: Option<u8>,
    /// track_id のときの鍵盤を押している長さ(ms。既定 1000)。
    #[serde(default)]
    pub duration_ms: Option<u32>,
}

impl SoundSourceParams {
    pub fn to_source(&self) -> Result<crate::sound::SoundSource, String> {
        use crate::sound::SoundSource;
        let n = [
            self.clip_id.is_some(),
            self.file.is_some(),
            self.track_id.is_some(),
        ]
        .iter()
        .filter(|b| **b)
        .count();
        if n != 1 {
            return Err("clip_id / file / track_id のどれか 1 つを指定してください".to_owned());
        }
        if let Some(c) = &self.clip_id {
            return Ok(SoundSource::Clip(
                glaux_core::ClipId::parse(c).map_err(|e| e.to_string())?,
            ));
        }
        if let Some(f) = &self.file {
            return Ok(SoundSource::File(std::path::PathBuf::from(f)));
        }
        let t = self.track_id.as_deref().unwrap_or_default();
        Ok(SoundSource::TrackNote {
            track: glaux_core::TrackId::parse(t).map_err(|e| e.to_string())?,
            pitch: self.pitch.unwrap_or(60).min(127),
            velocity: self.velocity.unwrap_or(100).clamp(1, 127),
            seconds: self.duration_ms.unwrap_or(1000).clamp(50, 8000) as f64 / 1000.0,
        })
    }
}

#[derive(Deserialize, JsonSchema)]
pub struct AnalyzeSoundParams {
    #[serde(flatten)]
    pub source: SoundSourceParams,
}

#[derive(Deserialize, JsonSchema)]
pub struct CompareSoundsParams {
    /// 比べる音 A(基準。clip_id / file / track_id のどれか 1 つ。track_id なら pitch 等も)。
    pub a: SoundSourceParams,
    /// 比べる音 B。
    pub b: SoundSourceParams,
}

#[derive(Deserialize, JsonSchema)]
pub struct MatchSoundParams {
    /// 目標の音: 音声クリップ ID(`clp_xxxxxx`)。
    #[serde(default)]
    pub clip_id: Option<String>,
    /// 目標の音: 音声ファイルのパス。
    #[serde(default)]
    pub file: Option<String>,
    /// 音色を合わせる MIDI トラック ID。
    pub track_id: String,
    /// 合わせる音源: "auto"(既定)/ "subtractive" / "fm" / "wavetable"。
    #[serde(default)]
    pub instrument: Option<String>,
    /// リバーブの量と広さも探し、効きがあれば足す(既定 false)。
    #[serde(default)]
    pub reverb: Option<bool>,
    /// 歪みの深さとトーンも探し、効きがあれば足す(既定 false)。
    #[serde(default)]
    pub distortion: Option<bool>,
    /// コーラスの量と深さも探し、効きがあれば足す(既定 false)。
    #[serde(default)]
    pub chorus: Option<bool>,
    /// 探す時間の上限(秒。既定は instrument が auto なら 30、それ以外 20。最大 120)。長いほど近づく。
    #[serde(default)]
    pub max_seconds: Option<f32>,
    /// 音源が内蔵の subtractive / fm / wavetable 以外でも置き換える(既定 false = エラーにする)。
    #[serde(default)]
    pub replace_device: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
pub struct FindSimilarPresetsParams {
    /// 目標の音: 音声クリップ ID(`clp_xxxxxx`)。
    #[serde(default)]
    pub clip_id: Option<String>,
    /// 目標の音: 音声ファイルのパス。
    #[serde(default)]
    pub file: Option<String>,
    /// CLAP プラグインを音源にしたトラック ID。
    pub track_id: String,
    /// カテゴリ(フォルダ名)の前方一致で絞る(例 "Pads"、"Leads"、"Basses")。絞ると索引作りも速い。
    #[serde(default)]
    pub category: Option<String>,
    /// 何件返すか(既定 5)。
    #[serde(default)]
    pub limit: Option<usize>,
    /// 索引を作り足す時間の上限(秒。既定 60、0 で作らない)。
    #[serde(default)]
    pub index_seconds: Option<u64>,
}

#[derive(Deserialize, JsonSchema)]
pub struct RefinePluginParamsParams {
    /// 目標の音: 音声クリップ ID(`clp_xxxxxx`)。
    #[serde(default)]
    pub clip_id: Option<String>,
    /// 目標の音: 音声ファイルのパス。
    #[serde(default)]
    pub file: Option<String>,
    /// CLAP 音源のトラック ID。
    pub track_id: String,
    /// 動かすつまみの名前の部分一致の並び(例 ["cutoff", "resonance", "amp eg release"])。省略で profile から選ぶ。
    #[serde(default)]
    pub params: Option<Vec<String>>,
    /// 音の役割(動かすつまみの選び方): auto(省略時。目標の音から決める)/ edm_bass / lead / pad / pluck / fx
    #[serde(default)]
    pub profile: Option<String>,
    /// 探す時間の上限(秒。既定 20)。
    #[serde(default)]
    pub max_seconds: Option<f32>,
}

#[derive(Deserialize, JsonSchema)]
pub struct AnalyzeBeatsParams {
    /// 音声クリップ ID(`clp_xxxxxx`、kind: "audio")。クリップが参照している範囲を使う。
    #[serde(default)]
    pub clip_id: Option<String>,
    /// 音声ファイルのパス(WAV / MP3 / FLAC / OGG / M4A)。
    #[serde(default)]
    pub file: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct TranscribeReferenceParams {
    /// 参考曲の音声クリップ ID(参考曲のトラックのクリップ)
    pub clip_id: String,
    /// 起こすパート。name・kind("melody" / "bass" / "poly" / "drums")・program(GM の音色の番号。省略可)・source(そのパートだけを
    /// 分けた音のファイル。省略で参考曲そのもの)。省略で歌・ベース・ピアノ(和音から組み立てる)・ドラム
    #[serde(default)]
    #[schemars(with = "Option<Vec<serde_json::Value>>")]
    pub parts: Option<Vec<crate::recon::PartRequest>>,
    /// 小節頭を何拍ずらすか(推定が半小節ずれていたとき)
    #[serde(default)]
    pub downbeat_shift: Option<i32>,
    /// 拍の取り方(2 = 倍の速さ、0.5 = 半分)
    #[serde(default)]
    pub tempo_factor: Option<f64>,
    /// 1 小節の拍数(省略で推定)
    #[serde(default)]
    pub beats_per_bar: Option<u32>,
    /// 弱起なし(最初の小節頭を 1 小節目にし、前は切る)。省略で、前が静かなら切る
    #[serde(default)]
    pub no_pickup: Option<bool>,
    /// 16 分の格子へ寄せる強さ(0〜1。既定 0.5)
    #[serde(default)]
    pub quantize: Option<f64>,
    /// 音色を参考曲の響きに合わせて選ぶ(既定 true。false なら program・役割の決まった音色)
    #[serde(default)]
    pub auto_timbre: Option<bool>,
    /// 区間の印(イントロ・サビなど)も置く(既定 true)
    #[serde(default)]
    pub sections: Option<bool>,
    /// 今の曲に取り込む(テンポ・拍子は変えず、拍の位置で写す): from_bar・to_bar(参考曲の小節、両端を含む)・at_bar(今の曲の置き始め)・
    /// transpose(半音。省略で今の曲の調へ)・track_id(パートが 1 つのときの置き先。省略で新しいトラック)
    #[serde(default)]
    #[schemars(with = "Option<serde_json::Value>")]
    pub into_song: Option<crate::recon::ImportOptions>,
}

#[derive(Deserialize, JsonSchema)]
pub struct CompareWithReferenceParams {
    /// 参考曲の音声クリップ ID(`clp_xxxxxx`、kind: "audio")。
    #[serde(default)]
    pub clip_id: Option<String>,
    /// 参考曲の音声ファイルのパス(WAV / MP3 / FLAC / OGG / M4A)。
    #[serde(default)]
    pub file: Option<String>,
    /// 参考曲の比べる範囲の開始(秒)。省略で頭から(サビどうしを比べるときなどに)
    #[serde(default)]
    pub ref_start_sec: Option<f64>,
    /// 参考曲の比べる範囲の終了(秒)。省略で終わりまで
    #[serde(default)]
    pub ref_end_sec: Option<f64>,
    /// 自分の曲の比べる範囲の開始 tick。省略で曲頭から
    #[serde(default)]
    pub start_tick: Option<u64>,
    /// 自分の曲の比べる範囲の終了 tick。省略で曲末まで
    #[serde(default)]
    pub end_tick: Option<u64>,
}

#[derive(Deserialize, JsonSchema)]
pub struct ListPluginPresetsParams {
    /// CLAP プラグインを音源にしたトラック ID(`trk_xxxxxx`)。エフェクトなら fx_id を使う。
    #[serde(default)]
    pub track_id: Option<String>,
    /// CLAP プラグインのエフェクト ID(`fx_xxxxxx`。トラック・マスターどちらでも)。
    #[serde(default)]
    pub fx_id: Option<String>,
    /// 名前・カテゴリ・作者・タグの部分一致(例 "pad"、"bass"、"pluck")。
    #[serde(default)]
    pub filter: Option<String>,
    /// カテゴリ(フォルダ名)の前方一致(例 "Pads"、"Leads")。一覧の categories から選ぶ。
    #[serde(default)]
    pub category: Option<String>,
    /// 最大何件返すか(既定 50)。
    #[serde(default)]
    pub limit: Option<usize>,
    /// true でプリセットを探し直す(プリセットを追加した後など)。
    #[serde(default)]
    pub rescan: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
pub struct LoadPluginPresetParams {
    /// CLAP プラグインを音源にしたトラック ID(`trk_xxxxxx`)。エフェクトなら fx_id を使う。
    #[serde(default)]
    pub track_id: Option<String>,
    /// CLAP プラグインのエフェクト ID(`fx_xxxxxx`)。
    #[serde(default)]
    pub fx_id: Option<String>,
    /// list_plugin_presets が返したプリセットの id。
    pub preset: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct PluginStateParams {
    /// プラグインを音源にしたトラック ID。エフェクトなら fx_id を使う。
    #[serde(default)]
    pub track_id: Option<String>,
    /// プラグインのエフェクト ID(`fx_xxxxxx`)。
    #[serde(default)]
    pub fx_id: Option<String>,
    /// inspect / set_modulation / remove_modulation / set_lfo_shape / set_wavetable / list_wavetables / patch
    pub action: String,
    /// inspect・list_wavetables を名前の一部で絞る(例 "filter_1"、"cutoff"、"growl")。
    #[serde(default)]
    pub filter: Option<String>,
    /// action ごとの引数(get_guide clap)。例 {source: "lfo_1", destination: "filter_1_cutoff", amount: 0.4}
    #[serde(default)]
    pub params: Option<serde_json::Map<String, Value>>,
}

#[derive(Deserialize, JsonSchema)]
pub struct ListPluginsParams {
    /// true でプラグインを探し直す(インストールした後など)。
    #[serde(default)]
    pub rescan: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
pub struct SeparateAudioParams {
    /// 分離する音声クリップ ID(`clp_xxxxxx`、kind: "audio")。
    pub clip_id: String,
    /// 方式: "builtin"(既定。打楽器・音程楽器の 2 つ。速い)/ "demucs"(外部ツール。4 つ。高品質だが数十秒〜数分かかる)。
    #[serde(default)]
    pub method: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct EditAudioClipParams {
    /// 対象の音声クリップ ID。
    pub clip_ids: Vec<String>,
    /// "trim_silence" / "silence_range" / "gain_range" / "spectral_edit" / "bake_effects" / "set_warp_markers" / "clear_warp_markers"
    pub action: String,
    /// silence_range・gain_range・spectral_edit の範囲(曲の頭からの tick。start と end は組。省略でクリップ全体)。
    #[serde(default)]
    pub start_tick: Option<u64>,
    #[serde(default)]
    pub end_tick: Option<u64>,
    /// gain_range の増減(dB、-60〜24)。spectral_edit では変える量(既定: attenuate・isolate は 60、boost は 6)。
    #[serde(default)]
    pub gain_db: Option<f32>,
    /// trim_silence で無音とみなす大きさ(dBFS。既定 -48。息や雑音が残るなら上げる)。
    #[serde(default)]
    pub threshold_db: Option<f32>,
    /// trim_silence で音の鳴る位置を変えない(クリップの頭だけ詰める)。既定 false = 音の頭をクリップの頭へ寄せる。
    #[serde(default)]
    pub keep_timing: Option<bool>,
    /// bake_effects の後の元のエフェクト: "auto"(既定)/ "bypass" / "keep"(もう一度掛かる)。
    #[serde(default)]
    pub track_fx: Option<String>,
    /// spectral_edit の帯域(聞こえる高さの Hz。20 以下・20000 以上は端まで含む)。
    #[serde(default)]
    pub low_hz: Option<f32>,
    #[serde(default)]
    pub high_hz: Option<f32>,
    /// spectral_edit: "attenuate"(既定。帯域を下げる)/ "boost" / "isolate"(帯域だけ残す)。
    #[serde(default)]
    pub mode: Option<String>,
    /// set_warp_markers の対応(今のマーカーは置き換わる。最大 256 個)。
    #[serde(default)]
    pub warp: Option<Vec<crate::clip_edit::WarpMove>>,
}

#[derive(Deserialize, JsonSchema)]
pub struct SavePresetParams {
    /// 保存元のトラック ID(`trk_xxxxxx`)。そのトラックの音源 + エフェクトチェーンを保存する。
    pub track_id: String,
    /// プリセット名(ファイル名になる。日本語可。/ \ : * ? " < > | は不可)。
    pub name: String,
    /// 用途メモ(例: 「EDM リード用。unison 7 + distortion」)。
    #[serde(default)]
    pub description: Option<String>,
    /// 同名プリセットがあるとき上書きする。既定 false。
    #[serde(default)]
    pub overwrite: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
pub struct LoadPresetParams {
    /// 適用先のトラック ID(`trk_xxxxxx`)。
    pub track_id: String,
    /// 適用するプリセット名(list_presets で確認)。
    pub name: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct DeletePresetParams {
    /// 削除するプリセット名。
    pub name: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct SaveEffectPresetParams {
    /// 保存元のエフェクトがあるトラック ID(`trk_xxxxxx`)。マスターのエフェクトなら "master"。
    pub target: String,
    /// 保存するエフェクトの ID(`fx_xxxxxx`。get_project の effects[].id)。
    pub fx_id: String,
    /// プリセット名(ファイル名になる。日本語可。/ \ : * ? " < > | は不可)。
    pub name: String,
    /// メモ(どんな音か・何に使うか)。省略でエフェクトに付いているメモ。
    #[serde(default)]
    pub note: Option<String>,
    /// 同名プリセットがあるとき上書きする。既定 false。
    #[serde(default)]
    pub overwrite: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
pub struct LoadEffectPresetParams {
    /// 足す先のトラック ID(`trk_xxxxxx`)。マスターなら "master"。
    pub target: String,
    /// 足すプリセット名(list_effect_presets で確認)。
    pub name: String,
    /// チェーンの何番目に入れるか(0 始まり)。省略で末尾。
    #[serde(default)]
    pub index: Option<usize>,
    /// true なら鳴らさずに「外してある」状態で置く(後で使う候補として)。既定 false。
    #[serde(default)]
    pub parked: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
pub struct WriteWobbleParams {
    /// トラック ID。音源が subtractive / wavetable / fm / fm4 / additive のトラック
    pub track_id: String,
    /// 始まり。"小節" か "小節:拍"(1 始まり)
    pub start: String,
    /// 長さ(小節)
    pub bars: f64,
    /// 揺れの速さの並び(刻みごとに 1 つ。足りなければ繰り返す)。"1/4"・"1/8"・"1/16"・"1/32"・"1/2"・3 連 "1/8t"・付点 "1/8d"、
    /// 拍あたりの回数の数でも可。"." は前と同じ(つなげる)。例 ["1/8", "1/8", "1/16t", "1/4"]
    pub pattern: Vec<String>,
    /// 刻み(拍。既定 1 = 4 分ごとに切り替え。0.5 で 8 分ごと、2 で 2 拍ごと)
    #[serde(default)]
    pub step_beats: Option<f64>,
    /// 使う声ごとのモジュレーター(1 か 2。既定 1)
    #[serde(default, rename = "mod")]
    pub modulator: Option<u8>,
    /// 揺れの形(sine / triangle / square / saw_up / saw_down / random / wub / saw_down_curve / yoi / stairs / custom)。省略で今のまま
    #[serde(default)]
    pub shape: Option<String>,
    /// shape が custom のときの点("x,y[,曲がり]; …")
    #[serde(default)]
    pub points: Option<String>,
    /// note(音の頭で揺れ直す)か song(曲の拍に固定)。既定 song(速さを拍ごとに替えても拍に合う)
    #[serde(default)]
    pub retrig: Option<String>,
    /// 行き先ごとの深さ(−1〜1)。例 {"cutoff": 0.6, "position": 0.5}。行き先: subtractive・wavetable は pitch / cutoff / res / amp /
    /// pan / position / warp / drive、fm は pitch / amp / index、fm4 はそれと feedback、additive は pitch / amp / tilt / formant。
    /// 省略で今のまま。どれも 0 なら主役の行き先(cutoff・index・tilt か formant)に 0.6
    #[serde(default)]
    pub depths: Option<serde_json::Map<String, Value>>,
    /// ベースのノートも書く: 音の並び(音名 "F1" か MIDI 番号。"." は前の音を伸ばす、"-" は休み)。note_beats ごとに 1 つ、足りなければ繰り返す
    #[serde(default)]
    pub pitches: Option<Vec<String>>,
    /// ノートの長さ(拍。既定は step_beats と同じ)
    #[serde(default)]
    pub note_beats: Option<f64>,
    /// ノートの強さ(1〜127。既定 110)
    #[serde(default)]
    pub velocity: Option<u8>,
}

#[derive(Deserialize, JsonSchema)]
pub struct ShapeAutomationParams {
    /// トラック ID。省略でマスター(target は track/volume_db か fx/<マスターのエフェクト ID>/<名前>)。
    #[serde(default)]
    pub track_id: Option<String>,
    /// 動かすもの: "track/volume_db"・"track/pan"・"track/cc1"・"track/cc11"(0〜1)・"device/<つまみ>"(例 device/cutoff)・"fx/<エフェクト ID>/<つまみ>"。
    pub target: String,
    /// 始まり。"小節" か "小節:拍"(1 始まり。例 "9"・"16:3"・"12:2.5")。
    pub start: String,
    /// 終わり("小節:拍"。その位置の頭まで)。bars と どちらか。
    #[serde(default)]
    pub end: Option<String>,
    /// 長さ(小節)。end と どちらか。
    #[serde(default)]
    pub bars: Option<f64>,
    /// 形: linear / exp(初めゆっくり・終わりで急に。ビルドアップ)/ log(初め急に。フェードアウト)/ s_curve /
    /// swell(to へ膨らんで from へ戻る)/ dip(to へ沈んで戻る)/ step(区間の頭で to に切り替えて保つ)/
    /// 周期で揺らす: sine / triangle / saw_up / saw_down(= pump。周期の頭で to に沈み from へ戻る)/ square。
    pub shape: String,
    /// 始まりの値(つまみの単位。track/volume_db なら dB)。周期で揺らす形では揺れの片側。
    pub from: f64,
    /// 終わりの値。swell / dip では山(谷)の値、周期で揺らす形では揺れのもう片側。
    pub to: f64,
    /// 周期で揺らす形の周期(拍)。1 = 4 分ごと(ポンピング)、0.5 = 8 分、4 = 1 小節。既定 1。
    #[serde(default)]
    pub period_beats: Option<f64>,
    /// false で区間の外の点も消してレーン全体をこの区間の点だけにする。既定 true(区間の外は残す)。
    #[serde(default)]
    pub keep_outside: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
pub struct ApplyGrooveParams {
    /// 対象クリップ ID。まとめて掛けるなら clip_ids。
    #[serde(default)]
    pub clip_id: Option<String>,
    /// 対象クリップ ID の配列(ドラム・ベース・コードなど、トラックをまたいでよい)。
    #[serde(default)]
    pub clip_ids: Option<Vec<String>>,
    /// true でループの繰り返しを書き出してから当てる(繰り返しごとに違う揺れになる)。既定 false(揺れも毎回同じ)。
    #[serde(default)]
    pub unroll_loop: Option<bool>,
    /// 型: funk / hiphop / soul / rock / pop / jazz / latin / neworleans / afrobeat / house / techno / trap。
    pub style: String,
    /// 先に 16 分の格子へ寄せる量 0〜1(既定 0 = 今の位置にずれを足す。スウィング済みのノートにも使える)。
    #[serde(default)]
    pub quantize: Option<f64>,
    /// 型のずれの効き 0〜1.5(既定 1.0。1 を超えるのは控えめに)。
    #[serde(default)]
    pub timing: Option<f64>,
    /// 型の強弱の効き 0〜1(既定 0.7)。
    #[serde(default)]
    pub velocity: Option<f64>,
    /// 小さな揺れの標準偏差(ms。既定 0、目安 3〜8、上限 20)。
    #[serde(default)]
    pub humanize_ms: Option<f64>,
    /// 楽器ごとの前ノリ(負)・後ノリ(正)(ms、-30〜30)。例 {"snare": 8, "hat": -4}(レイドバック)。
    #[serde(default)]
    pub pocket_ms: Option<std::collections::HashMap<String, f64>>,
    /// ドラム以外のトラックで使う型の楽器: kick(ベース)/ snare / hat(コードの刻み・アルペジオ。省略時)/ ride。
    #[serde(default)]
    pub as_part: Option<String>,
    /// 揺れの乱数の種(既定 1。同じ値なら同じ結果)。
    #[serde(default)]
    pub seed: Option<u64>,
    /// 対象ノート ID の配列(clip_id を 1 つ指定したときだけ)。省略でクリップ内の全ノート。
    #[serde(default)]
    pub note_ids: Option<Vec<String>>,
}

#[derive(Deserialize, JsonSchema)]
pub struct AddGhostNotesParams {
    /// 対象クリップ ID(ドラムのクリップ)。
    pub clip_id: String,
    /// どの型に倣うか(既定 funk。多い順に neworleans / latin / funk / jazz / afrobeat / soul / rock / hiphop / pop)。
    #[serde(default)]
    pub style: Option<String>,
    /// 型の出現率に掛ける量 0〜2(既定 0.5。1 で型どおり)。
    #[serde(default)]
    pub density: Option<f64>,
    /// 音程(既定 38 = スネア)。
    #[serde(default)]
    pub pitch: Option<u8>,
    /// 強さ(1〜60。省略で型の平均。±4 ほど揺らす)。
    #[serde(default)]
    pub velocity: Option<u8>,
    /// 乱数の種(既定 1)。
    #[serde(default)]
    pub seed: Option<u64>,
}

#[derive(Deserialize, JsonSchema)]
pub struct WriteChordsParams {
    /// 置く MIDI トラックの ID(`trk_xxxxxx`)。新しいクリップを作って置く。
    pub track_id: String,
    /// コード進行。`|` で小節を区切り、小節の中は空白で区切って均等に分ける。`%` は前の小節をもう一度、N.C. は休み。
    /// 記号(Am7 / Fmaj7 / G7(b9) / Bbmaj9 / C/E / F#m7b5)か、key を指定すればローマ数字(vi7 / IVmaj7 / V7/V / bVII)。
    /// 例: "Am7 | Fmaj7 | C G/B | %"
    pub chords: String,
    /// 始まりの小節(既定 1)。
    #[serde(default)]
    pub bar: Option<u32>,
    /// 進行を何回繰り返すか(既定 1)。
    #[serde(default)]
    pub repeat: Option<u32>,
    /// ローマ数字を読むキー("C major" / "A minor" / "F#m")。
    #[serde(default)]
    pub key: Option<String>,
    /// 積み方: close(密集)/ open(開離)/ drop2(ピアノ・ギターの定番)/ drop3 / spread(広い。パッド・ストリングス)/
    /// shell(3 度と 7 度だけ。低音は根音)/ rootless(根音を省く。ベースが別にあるジャズ)/
    /// quartal(4 度積み。テンションが入る開けた響き。ネオソウル・シネマティック・和風モダン)。既定 close。
    #[serde(default)]
    pub style: Option<String>,
    /// 上の声部の数 2〜6(既定 4。shell は 2)。
    #[serde(default)]
    pub voices: Option<u8>,
    /// 上の声部の音域: "low"(A2〜A4)/ "mid"(E3〜E5、既定)/ "high"(C4〜C6)か "E3-C5" の形。
    #[serde(default)]
    pub range: Option<String>,
    /// 一番上の声部を寄せる高さ("E5" など)。旋律の線をそろえたいとき。
    #[serde(default)]
    pub top: Option<String>,
    /// true で低音を C2〜E3 に足す(ピアノの左手)。既定 false。ベースのトラックが別にあるなら false。
    #[serde(default)]
    pub bass: Option<bool>,
    /// リズム: sustain(和音ごとに伸ばす。既定)/ whole / half / quarter / eighth / offbeat(ハウスのスタブ)/
    /// charleston / backbeat / syncopated か、1 小節を等分した文字列(x = 打つ、- = 伸ばす、. = 休み。例 "x..x..x...x..x..")。
    #[serde(default)]
    pub rhythm: Option<String>,
    /// 伸ばさない音の長さの割合 0.1〜1(既定 0.9。スタブを短く切るなら 0.3〜0.5)。
    #[serde(default)]
    pub gate: Option<f64>,
    /// 強さ 1〜127(既定 88。拍の頭は少し強くなる)。
    #[serde(default)]
    pub velocity: Option<u8>,
    /// 下の音から順に遅らせる(ms。ギターのストローク 10〜25、既定 0)。
    #[serde(default)]
    pub strum_ms: Option<f64>,
    /// クリップの名前(既定 "Chords")。
    #[serde(default)]
    pub name: Option<String>,
    /// 和音の音すべてに付ける奏法: palm_mute(刻み)/ staccato(カッティング)/ accent / legato / portamento / vibrato / bend。省略で通常。
    #[serde(default)]
    pub articulation: Option<String>,
    /// 採用済みの計画に沿う(既定 true): 鳴らさない・固定の区間には書かず、音域を帯へ、強さを存在の段階と区間の curve へ
    /// 寄せる(応答の plan)。false で計画を見ない
    #[serde(default)]
    pub follow_plan: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
pub struct WriteArpeggioParams {
    /// 置く MIDI トラックの ID(`trk_xxxxxx`)。新しいクリップを作って置く。
    pub track_id: String,
    /// コード進行(write_chords と同じ書き方)。例 "Am7 | Fmaj7 | C G/B | %"
    pub chords: String,
    /// 始まりの小節(既定 1)。
    #[serde(default)]
    pub bar: Option<u32>,
    /// 進行を何回繰り返すか(既定 1)。
    #[serde(default)]
    pub repeat: Option<u32>,
    /// ローマ数字を読むキー。
    #[serde(default)]
    pub key: Option<String>,
    /// 並べ方(Live のアルペジエーターの 18 の型): up / down / up_down / down_up / up_and_down / down_and_up /
    /// converge / diverge / con_diverge / pinky_up / pinky_up_down / thumb_up / thumb_up_down / play_order / chord /
    /// random / random_other / random_once。既定 up。
    #[serde(default)]
    pub style: Option<String>,
    /// 刻み: 16th(既定)/ 8th / 32nd / quarter / triplet_16th / triplet_8th / dotted_8th か "1/16" "1/8t" "1/8d" の形。
    #[serde(default)]
    pub rate: Option<String>,
    /// 何オクターブに広げるか 1〜4(既定 1)。
    #[serde(default)]
    pub octaves: Option<u8>,
    /// 音の長さ(刻みに対する割合 0.05〜2。既定 0.8。1 を超えると重なってなめらか)。
    #[serde(default)]
    pub gate: Option<f64>,
    /// 強さ 1〜127(既定 85。拍の頭は少し強い)。accents を渡すとそちらを使う。
    #[serde(default)]
    pub velocity: Option<u8>,
    /// 強弱の列(空白区切り。例 "110 70 90 70")。刻みごとに回る。音の並びと長さが違えばポリメーター。
    #[serde(default)]
    pub accents: Option<String>,
    /// リズムの列(x = 鳴らす、. = 休む、- = 前の音を伸ばす。例 "x x . x x . x -")。刻みごとに回る。
    #[serde(default)]
    pub rhythm: Option<String>,
    /// 和音が変わるたびに並びを頭からやり直す(既定 true)。false で位置を持ち越す(流れが続く)。
    #[serde(default)]
    pub retrigger: Option<bool>,
    /// 1 回りするごとに音程をずらす半音(例 12 = 1 回りごとに 1 オクターブ上)と、その段数(shift_steps。既定 0 = ずらさない)。
    #[serde(default)]
    pub shift: Option<i32>,
    #[serde(default)]
    pub shift_steps: Option<u8>,
    /// 和音を積む音域("low" / "mid" / "high" か "C4-C5" の形。既定 mid = E3〜E5)。
    #[serde(default)]
    pub range: Option<String>,
    /// 和音の音の数 3〜6(既定 4。3 和音は根音が重なる)。
    #[serde(default)]
    pub voices: Option<u8>,
    /// random 系の種(同じ種で同じ並び。既定 1)。
    #[serde(default)]
    pub seed: Option<u64>,
    /// クリップの名前(既定 "Arp")。
    #[serde(default)]
    pub name: Option<String>,
    /// 採用済みの計画に沿う(既定 true): 鳴らさない・固定の区間には書かず、音域を帯へ、強さを存在の段階と区間の curve へ
    /// 寄せる(応答の plan)。false で計画を見ない
    #[serde(default)]
    pub follow_plan: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
pub struct WriteBasslineParams {
    /// 置く MIDI トラックの ID(`trk_xxxxxx`)。新しいクリップを作って置く。
    pub track_id: String,
    /// コード進行(write_chords と同じ書き方。伴奏と同じ文字列を渡すと合う)。例 "Am7 | Fmaj7 | C G/B | %"
    pub chords: String,
    /// 始まりの小節(既定 1)。
    #[serde(default)]
    pub bar: Option<u32>,
    /// 進行を何回繰り返すか(既定 1)。
    #[serde(default)]
    pub repeat: Option<u32>,
    /// ローマ数字を読むキー。音階に沿う経過音(approach: "scale")にも使う。"D dorian"・"C ryukyu" のような
    /// 旋法・5 音音階も可(ローマ数字は、短 3 度のある音階なら短調、ほかは長調の度数で読む)。
    #[serde(default)]
    pub key: Option<String>,
    /// 型: root(伸ばし)/ root8(根音の 8 分。既定)/ offbeat(裏拍)/ octave(ディスコ)/ tresillo(3-3-2)/
    /// 808(トラップ。伸ばして滑らせる)/ funk / walking(ジャズ・ローファイ)か、1 小節を等分した文字列
    /// (x = 根音、o = 1 オクターブ上、5 / 3 / 7 = その度数、- = 伸ばす、. = 休み。例 "x..o..x.5.x..7..")。
    #[serde(default)]
    pub pattern: Option<String>,
    /// 音域(既定 "E1-E3"。808 は "C1-C3" くらいまで下げてよい)。
    #[serde(default)]
    pub range: Option<String>,
    /// 次の和音へ近づく経過音: none(既定)/ chromatic(半音)/ scale(音階。key が要る)。walking は既定で chromatic
    /// (key が長調・短調以外なら scale)。
    #[serde(default)]
    pub approach: Option<String>,
    /// キックのクリップ ID。渡すとキックと同じ位置で根音を鳴らす(pattern より優先)。
    #[serde(default)]
    pub follow_kick: Option<String>,
    /// 808 の滑る時間(ms、既定 60)。
    #[serde(default)]
    pub glide_ms: Option<f32>,
    /// 伸ばさない音の長さの割合 0.1〜1(既定 0.85)。
    #[serde(default)]
    pub gate: Option<f64>,
    /// 強さ(既定 96)。
    #[serde(default)]
    pub velocity: Option<u8>,
    /// クリップの名前(既定 "Bass")。
    #[serde(default)]
    pub name: Option<String>,
    /// 採用済みの計画に沿う(既定 true): 鳴らさない・固定の区間には書かず、音域を帯へ、強さを存在の段階と区間の curve へ
    /// 寄せる(応答の plan)。false で計画を見ない
    #[serde(default)]
    pub follow_plan: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
pub struct WriteDrumsParams {
    /// 置くドラムのトラックの ID(内蔵 drum か SoundFont のドラム)。新しいクリップを作って置く。
    pub track_id: String,
    /// 小節数(1〜512)。
    pub bars: u32,
    /// 始まりの小節(既定 1)。
    #[serde(default)]
    pub bar: Option<u32>,
    /// 型: house / techno / trap / hiphop / lofi / funk / rock / pop / dnb / disco / reggaeton / halftime / 2step /
    /// metal(ツーバス。静かな段階はブレイクダウン)/ punk(2 ビート)/ jazz(跳ねは入っている)/ bossanova / afrobeat /
    /// industrial。
    pub style: String,
    /// 音の多さ 0〜1(ハットの細かさとオープンハット)。静かな区間は 0.3、山は 0.8〜1。省くと区間の energy とパートの計画を
    /// 目安に決める(どちらも無ければ 0.6)。
    #[serde(default)]
    pub intensity: Option<f64>,
    /// 小節ごとの変化 0〜1(既定 0.3)。
    #[serde(default)]
    pub variation: Option<f64>,
    /// フィル: snare(既定)/ toms / none。fill_every 小節ごとの最後の小節の 3・4 拍目に入れる。
    #[serde(default)]
    pub fill: Option<String>,
    /// 何小節ごとにフィルを入れるか(既定 8。0 で入れない)。
    #[serde(default)]
    pub fill_every: Option<u32>,
    /// 最初の小節の頭と、フィルの次の小節の頭にクラッシュ(既定 true)。
    #[serde(default)]
    pub crash: Option<bool>,
    /// 最後の何小節をスネアのロールのビルドにするか(既定 0)。
    #[serde(default)]
    pub build_bars: Option<u32>,
    /// 最後の何拍を無音にするか(ドロップ・サビの直前の無音。既定 0)。
    #[serde(default)]
    pub gap_beats: Option<u32>,
    /// 乱数の種(既定 1。同じ値なら同じ結果)。
    #[serde(default)]
    pub seed: Option<u64>,
    /// 置く楽器(省略で全部): kick / snare / hat / tom / cymbal / perc。楽器ごとに別トラックの曲では、トラックごとに parts を変えて
    /// 同じ style・seed で呼ぶ(型がそろう)。
    #[serde(default)]
    pub parts: Option<Vec<String>>,
    /// 4/4 以外の小節の組み立て方: auto(既定)/ group(拍のまとまりの頭にキックとスネアを交互)/ cut(4/4 の型を切るか延ばす)/
    /// stretch(1 小節を 16 等分)。
    #[serde(default)]
    pub odd_meter: Option<String>,
    /// クリップの名前(既定 "Drums")。
    #[serde(default)]
    pub name: Option<String>,
    /// 採用済みの計画に沿う(既定 true): 鳴らさない・固定の区間には書かず、音域を帯へ、強さを存在の段階と区間の curve へ
    /// 寄せる(応答の plan)。false で計画を見ない
    #[serde(default)]
    pub follow_plan: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
pub struct WriteTransitionParams {
    /// つなぐ先: 区間の名前("ドロップ1" など。set_song_plan の名前)か小節番号("25")。その小節の頭が区切り。
    pub to: String,
    /// 区切りの直前の何拍を全トラック無音にするか(0.5〜4。既定 0)。その範囲で始まる音は消し、かかる音は手前で切る。
    #[serde(default)]
    pub gap_beats: Option<f64>,
    /// 無音にしないトラックの名前(ライザー・FX など)。
    #[serde(default)]
    pub keep_tracks: Option<Vec<String>>,
    /// ドラムのトラック ID。
    #[serde(default)]
    pub drum_track_id: Option<String>,
    /// リバースクラッシュを、区切りでちょうど鳴り終わるように置く(既定 true)。
    #[serde(default)]
    pub reverse_crash: Option<bool>,
    /// 区切りの頭にクラッシュとキック(既定 true)。
    #[serde(default)]
    pub crash: Option<bool>,
    /// 区切りの前の何小節をスネアのロールにするか(既定 0。1〜8)。
    #[serde(default)]
    pub roll_bars: Option<u32>,
}

#[derive(Deserialize, JsonSchema)]
pub struct SuggestProgressionParams {
    /// ジャンル(jpop / pop / rock / edm / trance / house / futurebass / trap / hiphop / lofi / jazz / citypop / neosoul /
    /// funk / disco / blues / ballad / cinematic / latin / metal など)。
    #[serde(default)]
    pub genre: Option<String>,
    /// 雰囲気(bright / emotional / sad / dark / chill / epic / dramatic / groovy / dreamy / tense / nostalgic など)。
    #[serde(default)]
    pub mood: Option<String>,
    /// キー("C major" / "A minor" / "F#m")。進行の長短と違えば平行調に読み替える。既定 C major / A minor。
    #[serde(default)]
    pub key: Option<String>,
    /// 候補の数(既定 5)。
    #[serde(default)]
    pub count: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
pub struct CritiqueMelodyParams {
    /// 旋律のトラック ID(トラックのすべてのクリップ)。clip_id でクリップ 1 つだけでもよい。
    #[serde(default)]
    pub track_id: Option<String>,
    #[serde(default)]
    pub clip_id: Option<String>,
    /// しきい値の組: pop(既定。jpop・rock・ballad も)/ edm(house・trance)/ trap(hiphop)/ lofi / jazz / funk(disco)。
    #[serde(default)]
    pub genre: Option<String>,
    /// キー("C major" など)。省略で旋律から推定。
    #[serde(default)]
    pub key: Option<String>,
    /// 下の和音の進行(write_chords と同じ書き方)。省略でほかのトラックから小節ごとに推定する。
    #[serde(default)]
    pub chords: Option<String>,
    /// chords の始まりの小節(既定 1)。
    #[serde(default)]
    pub bar: Option<u32>,
}

/// 変更のきっかけ
#[derive(Deserialize, JsonSchema)]
pub struct PlanTriggerParam {
    /// user(作曲者の言葉)/ finding(点検・分析の指摘)/ listening(聴き比べの結果)/ other
    pub kind: String,
    /// きっかけの中身(作曲者の言葉ならそのまま引用、指摘ならその文)
    pub text: String,
}

/// 変更の前後の測定
#[derive(Deserialize, JsonSchema)]
pub struct PlanMeasureParam {
    /// 測ったもの(例 "Drop 1 の音域の幅(半音)")
    pub name: String,
    #[serde(default)]
    pub before: Option<f64>,
    #[serde(default)]
    pub after: Option<f64>,
}

#[derive(Deserialize, JsonSchema)]
pub struct SavePlanParams {
    /// 置き換える計画の ID(pln_xxxxxx)。省略で新しい計画を作る。
    #[serde(default)]
    pub plan_id: Option<String>,
    /// 計画の名前(新しく作るときは必須。例 "Drop 1 のリード")。
    #[serde(default)]
    pub name: Option<String>,
    /// 計画の種類: melody(既定)/ song(曲全体。1 曲に 1 つ)/ part(パート。トラック 1 本に 1 つ)。
    #[serde(default)]
    pub kind: Option<String>,
    /// 計画の中身(種類ごとの形は説明のとおり)。
    pub body: Value,
    /// estimated(推定した、まだ人が確かめていない計画)/ adopted(採用済み)。省略で、新しい計画は adopted、置き換えは今のまま。
    /// 推定した計画を adopted にするのは人か、人に「推定して採用まで」と頼まれたときだけ。
    #[serde(default)]
    pub state: Option<String>,
    /// 別案として派生する元の計画の ID(その計画の今の版を派生元として記録する)。
    #[serde(default)]
    pub derived_from: Option<String>,
    /// 件名(省略で自動)。
    #[serde(default)]
    pub subject: Option<String>,
    /// なぜ作る・変えるか(必須。計画の履歴に残り、後で経緯を読む)。
    pub why: String,
    #[serde(default)]
    pub trigger: Option<PlanTriggerParam>,
    #[serde(default)]
    pub measures: Option<Vec<PlanMeasureParam>>,
}

#[derive(Deserialize, JsonSchema)]
pub struct EditPlanParams {
    pub plan_id: String,
    /// 編集の列。{"op":"set","path":"/sections/0/register/1/center","value":"E5"} /
    /// {"op":"insert","path":"/sections/0/phrases/2","value":{...}} / {"op":"remove","path":"/sections/0/note"}。
    /// path は計画の中身(body)の中の JSON Pointer。set の path の最後が "-" なら配列の末尾に足す。
    pub ops: Vec<Value>,
    /// 件名(省略で自動)。
    #[serde(default)]
    pub subject: Option<String>,
    /// なぜ変えるか(必須)。
    pub why: String,
    #[serde(default)]
    pub trigger: Option<PlanTriggerParam>,
    #[serde(default)]
    pub measures: Option<Vec<PlanMeasureParam>>,
}

#[derive(Deserialize, JsonSchema)]
pub struct DeletePlanParams {
    pub plan_id: String,
    /// なぜ消すか(必須)。
    pub why: String,
    #[serde(default)]
    pub trigger: Option<PlanTriggerParam>,
}

#[derive(Deserialize, JsonSchema)]
pub struct GetPlanParams {
    /// 計画の ID。省略で一覧。
    #[serde(default)]
    pub plan_id: Option<String>,
    /// 前の版を見る(計画の履歴から取り出す)。
    #[serde(default)]
    pub rev: Option<u64>,
    /// この版との差を返す(同じ計画の別の版)。
    #[serde(default)]
    pub compare_rev: Option<u64>,
    /// この計画との差を返す(別案どうしの比較)。
    #[serde(default)]
    pub compare_plan: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct PlanLogParams {
    /// 計画の ID。省略で全部の計画。
    #[serde(default)]
    pub plan_id: Option<String>,
    /// この道(JSON Pointer。例 "/sections/0/register")に触った変更だけ(blame)。plan_id と一緒に。
    #[serde(default)]
    pub path: Option<String>,
    /// 最大件数(既定 20、新しい順)。
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
pub struct UndoPlanParams {
    /// undo(既定)/ redo / revert(entry_id の変更だけを取り消す。後の変更は残る)。
    #[serde(default)]
    pub action: Option<String>,
    /// undo / redo の回数(既定 1)。
    #[serde(default)]
    pub n: Option<u32>,
    /// revert する計画の履歴のエントリ(plan_log の entry_id)。
    #[serde(default)]
    pub entry_id: Option<String>,
    /// revert の理由(revert では必須)。
    #[serde(default)]
    pub why: Option<String>,
}

/// plan_melody の区間
#[derive(Deserialize, JsonSchema)]
pub struct PlanSectionParam {
    pub name: String,
    /// 始まりの小節(1 始まり)と長さ(小節)
    pub start_bar: u32,
    pub bars: u32,
    /// 盛り上がり 0〜10
    #[serde(default)]
    pub energy: Option<f32>,
}

#[derive(Deserialize, JsonSchema)]
pub struct PlanMelodyParams {
    /// 旋律を置く MIDI トラックの ID。
    pub track_id: String,
    /// 区間の並び。省略すると曲の区間(set_song_plan のマーカーと盛り上がり)の中で bar〜bar+bars に掛かるもの、
    /// マーカーが無ければ bar から bars 小節の 1 区間。
    #[serde(default)]
    pub sections: Option<Vec<PlanSectionParam>>,
    #[serde(default)]
    pub bar: Option<u32>,
    #[serde(default)]
    pub bars: Option<u32>,
    /// ジャンル(pop / edm / trap / lofi / jazz / funk。critique_melody と同じ)。
    #[serde(default)]
    pub genre: Option<String>,
    /// 役割: verse / pre / chorus / hook / lead(音域の既定)。
    #[serde(default)]
    pub role: Option<String>,
    /// キーと和音の進行(省略でほかのトラックから推定)。計画に記録し、realize_melody が使う。
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub chords: Option<String>,
    /// 音域("C5-C6"・low / mid / high。省略で役割の既定)。
    #[serde(default)]
    pub range: Option<String>,
    /// 作曲者の言葉(計画の intent に残す)。
    #[serde(default)]
    pub intent: Option<String>,
    /// 作り方: riff(電子メロディー。短いリフを和音に合わせて繰り返し、句の終わりで変える。edm の既定)/
    /// line(歌のように骨格を経過音でつなぐ。ほかのジャンルの既定)。
    #[serde(default)]
    pub style: Option<String>,
    #[serde(default)]
    pub seed: Option<u64>,
    /// 計画の名前(既定 "<トラック名> の旋律")。
    #[serde(default)]
    pub name: Option<String>,
    /// 保存の理由(省略で intent か「区間と盛り上がりから提案」)。
    #[serde(default)]
    pub why: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct RealizeMelodyParams {
    /// 計画の ID(plan_melody か save_plan で作ったもの)。
    pub plan_id: String,
    /// 置くトラック(省略で計画の track)。
    #[serde(default)]
    pub track_id: Option<String>,
    /// 作る区間の名前(省略で全部)。ほかの区間の音は残す。
    #[serde(default)]
    pub sections: Option<Vec<String>>,
    /// リズムと表面の選び方(省略で計画の seed か 1)。骨格が計画にあれば骨格は変わらない。
    #[serde(default)]
    pub seed: Option<u64>,
    /// 人が手で直した小節も上書きする(既定 false = 残して応答の protected に書く)。人が「手直しも含めて」と言ったときだけ true。
    /// 固定の音はどちらでも残る。
    #[serde(default)]
    pub overwrite_edits: Option<bool>,
    /// 計画に骨格があっても作り直す(既定 false)。
    #[serde(default)]
    pub regenerate_skeleton: Option<bool>,
    /// 作った骨格を計画に書き戻す(既定 true)。
    #[serde(default)]
    pub keep_skeleton: Option<bool>,
    /// 強さ(既定 92)。
    #[serde(default)]
    pub velocity: Option<u8>,
}

#[derive(Deserialize, JsonSchema)]
pub struct ReviseMelodyParams {
    /// 計画の ID(この計画から作ったクリップがあること)。
    pub plan_id: String,
    /// 手: auto / expression / reseed / reskeleton / register / rhythm_family / density / phrase / rephrase。
    pub op: String,
    /// 直す区間の名前(省略で全部の区間)。
    #[serde(default)]
    pub section: Option<String>,
    /// 手の引数(例 expression {"amount":0.8,"feel":"laid_back"}、register {"shift":3} か {"spread":1.5}、
    /// rhythm_family {"value":"sustain"}、density {"scale":0.8}、phrase {"index":2,"offset_beats":-0.5}、reskeleton {"phrase":1})。
    #[serde(default)]
    pub args: Option<Value>,
    /// なぜ直すか(必須。計画の履歴に残る)。
    pub why: String,
    #[serde(default)]
    pub trigger: Option<PlanTriggerParam>,
    /// seed を変える手で試す案の数(既定 4、最大 8)。
    #[serde(default)]
    pub tries: Option<u32>,
    /// improve(既定。良くなった・悪くならなかったときだけ採用)/ always。
    #[serde(default)]
    pub accept: Option<String>,
    /// 人が手で直した小節も上書きする(既定 false = 残して応答の protected に書く)。人が「手直しも含めて」と言ったときだけ true。
    /// 固定の音はどちらでも残る。
    #[serde(default)]
    pub overwrite_edits: Option<bool>,
    /// auto の最大の手数(既定 3、最大 8)。
    #[serde(default)]
    pub steps: Option<u32>,
    /// 置くトラック(省略で計画の track)。
    #[serde(default)]
    pub track_id: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct DevelopMotifParams {
    /// 置く MIDI トラックの ID。新しいクリップを作る。
    pub track_id: String,
    /// 動機(1〜2 小節)。"音名:長さ" を空白で並べる。長さ: w 全 / h 2 分 / q 4 分 / e 8 分 / s 16 分 / t 32 分、
    /// 後ろの . で付点、3 で 3 連。r は休み。例 "E5:q D5:e C5:e E5:q G5:q | G5:w"(| は読み飛ばす)。
    /// または motif_clip_id で既存のクリップの音を動機にする。
    #[serde(default)]
    pub motif: Option<String>,
    #[serde(default)]
    pub motif_clip_id: Option<String>,
    /// 形式: sentence(既定。提示 → 反復 → 断片化 → 終止。サビ・フック)/ period(問い → 答え。A メロ)/ aaba / aab /
    /// call_response / loop(EDM・トラップ。繰り返して最後だけ変える)。または動機の長さごとの操作の並び
    /// "a | adapt vary | frag seq(-1) | adapt cadence"(音: a / adapt / seq(n) / frag / invert / retro / tail / cadence / fill、
    /// リズム: vary(割る・付点・まとめる・休む)/ augment(前半をゆっくり)/ diminish(速く 2 回)/ displace(n)(8 分 n 個ずらす))。
    /// 型にはリズムの変化も入っている(繰り返しの 2 回目以降は vary)。
    #[serde(default)]
    pub form: Option<String>,
    /// 下の和音の進行(write_chords と同じ書き方。足りなければ繰り返す)。省略でほかのトラックから推定。
    #[serde(default)]
    pub chords: Option<String>,
    /// キー。省略で進行か動機から推定。
    #[serde(default)]
    pub key: Option<String>,
    /// 始まりの小節(既定 1)。
    #[serde(default)]
    pub bar: Option<u32>,
    /// 最高音を置く小節(曲の小節番号)。省略で全体の 60〜75% の位置。
    #[serde(default)]
    pub peak_bar: Option<u32>,
    /// 最高音の高さ("A5" など)。省略で展開したままの高さ。
    #[serde(default)]
    pub peak: Option<String>,
    /// 強拍の音を 8 分前へ食わせる割合 0〜1(既定 0.2。EDM は 0.3〜0.5)。
    #[serde(default)]
    pub anticipate: Option<f64>,
    /// 音域(既定は動機の中心から ±10 半音くらい。例 "C4-G5")。
    #[serde(default)]
    pub range: Option<String>,
    /// 点検のしきい値の組(critique_melody の genre)。
    #[serde(default)]
    pub genre: Option<String>,
    /// 強さ(既定 92。強拍は少し強く)。
    #[serde(default)]
    pub velocity: Option<u8>,
    /// 乱数の種(食わせる音の選び方。既定 1)。
    #[serde(default)]
    pub seed: Option<u64>,
    /// クリップの名前(既定 "Melody")。
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct WriteMelodyParams {
    /// 置く MIDI トラックの ID。新しいクリップを作る。
    pub track_id: String,
    /// 役割: verse(A メロ)/ pre(B メロ)/ chorus(サビ。既定)/ hook(短い動機の繰り返し)/ lead(シンセのリード)。
    /// 形式・輪郭・音域・音数の既定が変わる。
    #[serde(default)]
    pub role: Option<String>,
    /// ジャンル(リズムの型と点検のしきい値): pop(既定)/ edm / trap / lofi / jazz / funk(critique_melody と同じ)。
    #[serde(default)]
    pub genre: Option<String>,
    /// 下の和音の進行(write_chords と同じ書き方。足りなければ繰り返す)。省略でほかのトラックから推定。
    #[serde(default)]
    pub chords: Option<String>,
    /// キー。省略で進行から推定。
    #[serde(default)]
    pub key: Option<String>,
    /// 始まりの小節(既定 1)と小節数(既定 8)。
    #[serde(default)]
    pub bar: Option<u32>,
    #[serde(default)]
    pub bars: Option<u32>,
    /// 形式(develop_motif の form)。省略で役割から(案ごとに変える)。
    #[serde(default)]
    pub form: Option<String>,
    /// 動機の輪郭: arch(弧)/ rise / fall / valley / flat_hook(同じ音を叩く)。省略で役割から(案ごとに変える)。
    #[serde(default)]
    pub contour: Option<String>,
    /// 動機のリズムを固定する(16 分 1 つが 1 文字: x 音の頭 / - 伸ばす / . 休み。| は読み飛ばす。1〜2 小節)。
    /// 例 "x-x-x-x-x---x---|x-------x-------"。省略でジャンルの型から選ぶ。
    #[serde(default)]
    pub rhythm: Option<String>,
    /// 動機の小節数 1〜2(既定 2。4 小節以下の区間と、EDM・トラップの loop は 1)。
    #[serde(default)]
    pub motif_bars: Option<u32>,
    /// 音域(例 "E4-G5")。省略で役割から(verse C4-D5、pre D4-F5、chorus・hook E4-G5、lead C5-D6)。
    #[serde(default)]
    pub range: Option<String>,
    /// 最高音を置く小節(曲の小節番号)と高さ。省略で全体の 60〜75% の位置、展開したままの高さ。
    #[serde(default)]
    pub peak_bar: Option<u32>,
    #[serde(default)]
    pub peak: Option<String>,
    /// 強拍の音を 8 分前へ食わせる割合 0〜1(省略でジャンルから。pop 0.2、edm 0.35)。
    #[serde(default)]
    pub anticipate: Option<f64>,
    /// 作る案の数(既定 4、最大 12)。
    #[serde(default)]
    pub candidates: Option<usize>,
    /// 置く案の数 1〜3(既定 1)。2 番目からは複製したトラックにミュートで置く。
    #[serde(default)]
    pub place: Option<usize>,
    /// 足切りの点数(既定 60)。
    #[serde(default)]
    pub gate: Option<u32>,
    /// 選び方: diverse(既定。足切りに通った案を違う順に)/ best(点数の最大から)。
    #[serde(default)]
    pub pick: Option<String>,
    /// 乱数の種(既定は始まりの小節番号)。案 k は seed + k なので、返った seed を candidates: 1 で渡すとその案だけを作り直せる。
    #[serde(default)]
    pub seed: Option<u64>,
    /// 強さ(既定 92)。
    #[serde(default)]
    pub velocity: Option<u8>,
    /// クリップの名前(既定 "Melody")。
    #[serde(default)]
    pub name: Option<String>,
    /// 採用済みの計画に沿う(既定 true): 鳴らさない・固定の区間には書かず、音域を帯へ、強さを存在の段階と区間の curve へ
    /// 寄せる(応答の plan)。false で計画を見ない
    #[serde(default)]
    pub follow_plan: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
pub struct ChangeMeterParams {
    /// 拍子を変える小節(1 始まり)。
    pub bar: u32,
    /// 何小節続けて変えるか(既定 1)。その後は元の拍子に戻る。
    #[serde(default)]
    pub count: Option<u32>,
    /// 新しい拍子("2/4"・"7/8"・"7/8 3+2+2")。beats とどちらか。
    #[serde(default)]
    pub to: Option<String>,
    /// 今の拍子から分母の音符をいくつ足すか(+1 で 1 拍足す、-2 で 2 拍抜く。4/4 の -2 = 2/4)。to とどちらか。
    #[serde(default)]
    pub beats: Option<i32>,
}

#[derive(Deserialize, JsonSchema)]
pub struct WritePolyrhythmParams {
    /// 置く MIDI トラックの ID。新しいクリップを作る。
    pub track_id: String,
    /// "a:b" = 4 分 b 個の長さに a 個を等間隔に(3:2 = 2 拍に 3 つ、4:3 = 3 拍に 4 つ、5:4 = 1 小節に 5 つ)。
    pub ratio: String,
    /// 始まりの小節(既定 1)と小節数(既定 1)。この範囲に a:b の組を並べる(小節線にはそろえない)。
    #[serde(default)]
    pub bar: Option<u32>,
    #[serde(default)]
    pub bars: Option<u32>,
    /// a の側の音(音名 "C5" か MIDI 番号。既定: ドラムのトラックは 37 リム、ほかは C5)。
    #[serde(default)]
    pub pitch: Option<String>,
    /// b の側(4 分の刻み)も置くならその音。省略で置かない。
    #[serde(default)]
    pub pitch2: Option<String>,
    /// 強さ(既定 90)。組の頭は少し強く。
    #[serde(default)]
    pub velocity: Option<u8>,
    /// 音の長さ(間隔に対する割合 0.1〜1、既定 0.5)。
    #[serde(default)]
    pub gate: Option<f64>,
    /// クリップの名前(既定 "Poly a:b")。
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct WritePolymeterParams {
    /// 置く MIDI トラックの ID。新しいクリップを作る。
    pub track_id: String,
    /// 周期の型: X = 強く、x = 普通、. = 休み(1〜64 文字)。または "E(5,16)" / "E(3,8,2)"(2 = 回す数)。
    pub pattern: String,
    /// 1 文字の長さ: 16th(既定)/ 8th / quarter / 8t(3 連の 8 分)/ 16t、または tick の数。
    #[serde(default)]
    pub unit: Option<String>,
    /// 始まりの小節(既定 1)と小節数(既定 4)。
    #[serde(default)]
    pub bar: Option<u32>,
    #[serde(default)]
    pub bars: Option<u32>,
    /// 何小節ごとに型の頭へ戻すか(0 = 戻さない。既定 0)。
    #[serde(default)]
    pub reset_every_bars: Option<u32>,
    /// 音(音名か MIDI 番号。既定: ドラムのトラックは 37 リム、ほかは C5)。
    #[serde(default)]
    pub pitch: Option<String>,
    /// 強さ(既定 90。X は +20)。
    #[serde(default)]
    pub velocity: Option<u8>,
    /// 音の長さ(1 文字に対する割合 0.1〜1、既定 0.5)。
    #[serde(default)]
    pub gate: Option<f64>,
    /// クリップの名前(既定 "Polymeter")。
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct SetMeterFeelParams {
    /// 対象クリップ ID。まとめて掛けるなら clip_ids。
    #[serde(default)]
    pub clip_id: Option<String>,
    #[serde(default)]
    pub clip_ids: Option<Vec<String>>,
    /// 長い拍(3 のまとまり)÷ 短い拍(2 のまとまり)の長さの比 1.2〜1.8(既定 1.5 = 変えない)。
    #[serde(default)]
    pub long_ratio: Option<f64>,
    /// 小節の 2 つ目以降の短い拍 ÷ 最初の短い拍 0.85〜1.0(既定 1.0。バルカンの実測は約 0.92)。
    #[serde(default)]
    pub short_skew: Option<f64>,
}

#[derive(Deserialize, JsonSchema)]
pub struct PitchGestureParams {
    /// 対象クリップ ID。まとめて掛けるなら clip_ids。
    #[serde(default)]
    pub clip_id: Option<String>,
    #[serde(default)]
    pub clip_ids: Option<Vec<String>>,
    /// 表情: shakuri(しゃくり。J-POP の歌の上がり)/ scoop(下からすくう。ジャズの管・歌)/ plop(上から落ちて入る)/
    /// slide_in(下から大きく滑って入る)/ bend(チョーキング)/ prebend_release(上げて弾いて戻す)/
    /// fall(音の終わりで落ちる)/ doit(音の終わりで上へ抜ける)/ kobushi(こぶし。途中で上へ小さく回す)/ shake(速く大きく揺らす)。
    pub kind: String,
    /// 付ける音のノート ID。省略で target の規則で選ぶ。
    #[serde(default)]
    pub note_ids: Option<Vec<String>>,
    /// 規則: phrase_start(句の頭)/ phrase_end(句の終わり)/ leap_up(3 半音以上上がる音と句の頭)/ long(1 拍以上)/ all。
    /// 省略で表情ごとの既定(しゃくり・スクープ・ベンド = leap_up、フォール・ドイト = phrase_end、こぶし・シェイク = long)。
    #[serde(default)]
    pub target: Option<String>,
    /// 規則で選んだ音のうち付ける割合 0〜1(既定 0.7)。
    #[serde(default)]
    pub probability: Option<f64>,
    /// 深さ(セント。100 = 半音)。省略で表情ごとの既定(しゃくり 150、フォール 700、こぶし 80 など)。
    #[serde(default)]
    pub amount_cents: Option<f32>,
    /// 長さ(ms)。省略で表情ごとの既定(しゃくり 120、フォール 250 など)。音の長さの半分までに縮める。
    #[serde(default)]
    pub time_ms: Option<f32>,
    /// fall・doit で音量も下げるか(既定 true)。
    #[serde(default)]
    pub fade_volume: Option<bool>,
    /// 乱数の種(既定 1)。
    #[serde(default)]
    pub seed: Option<u64>,
}

#[derive(Deserialize, JsonSchema)]
pub struct SetVibratoParams {
    /// 対象クリップ ID。まとめて掛けるなら clip_ids。
    #[serde(default)]
    pub clip_id: Option<String>,
    #[serde(default)]
    pub clip_ids: Option<Vec<String>>,
    /// 付ける音のノート ID。省略で min_beats 以上の長さの音。
    #[serde(default)]
    pub note_ids: Option<Vec<String>>,
    /// 型: vocal(既定。5.5Hz・±40 セント・250ms 後から)/ vocal_strong(±80)/ strings(±20)/ guitar / wind / synth。
    #[serde(default)]
    pub style: Option<String>,
    /// 型の値を上書き: 速さ(Hz)・深さ(セント)・始まるまで(ms)・全深度になるまで(ms)・終わりで消す(ms)・終わりの速さ(Hz)。
    #[serde(default)]
    pub rate_hz: Option<f32>,
    #[serde(default)]
    pub depth_cents: Option<f32>,
    #[serde(default)]
    pub delay_ms: Option<f32>,
    #[serde(default)]
    pub fade_in_ms: Option<f32>,
    #[serde(default)]
    pub fade_out_ms: Option<f32>,
    #[serde(default)]
    pub rate_end_hz: Option<f32>,
    /// note_ids を省略したとき、この拍数以上の音だけに付ける(既定 1 = 4 分以上)。
    #[serde(default)]
    pub min_beats: Option<f64>,
    /// 音ごとの揺らぎ 0〜0.3(深さと速さを少しずつ変える。既定 0.1)。
    #[serde(default)]
    pub humanize: Option<f64>,
    /// true でビブラートを外す(奏法の vibrato は残る)。
    #[serde(default)]
    pub remove: Option<bool>,
    /// 乱数の種(既定 1)。
    #[serde(default)]
    pub seed: Option<u64>,
}

#[derive(Deserialize, JsonSchema)]
pub struct AddOrnamentParams {
    /// 対象クリップ ID。まとめて掛けるなら clip_ids。
    #[serde(default)]
    pub clip_id: Option<String>,
    #[serde(default)]
    pub clip_ids: Option<Vec<String>>,
    /// 装飾: acciaccatura(短前打音。前に短く 1 音)/ appoggiatura(長前打音。本音の頭の半分を上の隣で)/
    /// mordent(本音 → 下の隣 → 本音)/ inverted_mordent(本音 → 上の隣 → 本音)/ turn(上 → 本音 → 下 → 本音)/
    /// trill(本音と上の隣を音の長さいっぱいに)/ schleifer(下から 2 音で滑り込む)。
    pub kind: String,
    /// 付ける音のノート ID。省略で target の規則で選ぶ。
    #[serde(default)]
    pub note_ids: Option<Vec<String>>,
    /// 規則: phrase_start / phrase_end / leap_up / long / all(pitch_gesture と同じ)。
    /// 省略で装飾ごとの既定(前打音・シュライファー = leap_up、長前打音 = phrase_end、モルデント・ターン・トリル = long)。
    #[serde(default)]
    pub target: Option<String>,
    /// 規則で選んだ音のうち付ける割合 0〜1(既定 0.5)。
    #[serde(default)]
    pub probability: Option<f64>,
    /// キーか音階("D minor" / "D dorian" など。隣の音を音階で選ぶ)。省略でクリップの音から推定。
    #[serde(default)]
    pub key: Option<String>,
    /// 隣の音を半音の数で決める(1 = 半音、2 = 全音)。省略で音階の隣。
    #[serde(default)]
    pub interval: Option<i32>,
    /// 装飾の音 1 つの長さ(ms)。省略で 8 分の 20%(45〜125ms に収める)。
    #[serde(default)]
    pub grace_ms: Option<f64>,
    /// トリルの速さ(音/秒、4〜16。既定 10)。
    #[serde(default)]
    pub trill_rate: Option<f64>,
    /// トリルの始まり: main(既定。本音から)/ upper(上の隣から。バロック)。
    #[serde(default)]
    pub trill_start: Option<String>,
    /// トリルの終わり: none(既定)/ turn(下の隣 → 本音で閉じる)。
    #[serde(default)]
    pub trill_end: Option<String>,
    /// 装飾の音の強さの割合(既定 0.7)。
    #[serde(default)]
    pub vel_ratio: Option<f64>,
    /// 乱数の種(既定 1)。
    #[serde(default)]
    pub seed: Option<u64>,
}

#[derive(Deserialize, JsonSchema)]
pub struct MelodyLeadParams {
    /// 対象クリップ ID。まとめて掛けるなら clip_ids。
    #[serde(default)]
    pub clip_id: Option<String>,
    #[serde(default)]
    pub clip_ids: Option<Vec<String>>,
    /// どれだけ先に鳴らすか(ms、0〜60。既定 20)。
    #[serde(default)]
    pub lead_ms: Option<f64>,
    /// fixed(既定。一定)/ by_velocity(上の音と他の音の強さの差に比例。差 20 で lead_ms、最大 2 倍)。
    #[serde(default)]
    pub mode: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct NoteDynamicsParams {
    /// 対象クリップ ID。まとめて掛けるなら clip_ids。
    #[serde(default)]
    pub clip_id: Option<String>,
    #[serde(default)]
    pub clip_ids: Option<Vec<String>>,
    /// 動き: swell(音の中でふくらむ)/ fade(終わりへ消える)/ sfz(頭を強く打って落とす)/ fp(強く入ってすぐ弱く)/
    /// pulse(音量の揺れ)/ open(暗くから開く。明るさ)/ close(明るくから閉じる。明るさ)。
    pub kind: String,
    /// 付ける音のノート ID。省略で target の規則で選ぶ。
    #[serde(default)]
    pub note_ids: Option<Vec<String>>,
    /// 規則(pitch_gesture と同じ)。省略で long(1 拍以上の音)。
    #[serde(default)]
    pub target: Option<String>,
    /// 規則で選んだ音のうち付ける割合 0〜1(既定 1)。
    #[serde(default)]
    pub probability: Option<f64>,
    /// 深さ: 音量なら dB(swell 12・fade 24・sfz 9・fp 12・pulse 9)、明るさなら 0〜1(既定 0.7)。
    #[serde(default)]
    pub amount: Option<f32>,
    /// sfz・fp の落ちる長さ・pulse の半周期(ms。既定 150・120・100)。
    #[serde(default)]
    pub time_ms: Option<f32>,
    /// true で音量・明るさの曲線を外す(kind の側だけ)。
    #[serde(default)]
    pub remove: Option<bool>,
    /// 乱数の種(既定 1)。
    #[serde(default)]
    pub seed: Option<u64>,
}

#[derive(Deserialize, JsonSchema)]
pub struct StrumChordParams {
    /// 対象クリップ ID。まとめて掛けるなら clip_ids。
    #[serde(default)]
    pub clip_id: Option<String>,
    #[serde(default)]
    pub clip_ids: Option<Vec<String>>,
    /// 型: guitar(既定。35ms、拍の手前に 2 割、後の弦ほど弱く、上げは低い弦を省く)/ piano(ばらし 120ms、下から)/
    /// harp(200ms、下から)。
    #[serde(default)]
    pub style: Option<String>,
    /// 向き: down(低い音から)/ up(高い音から)/ alternate(拍の頭は下げ、裏は上げ。guitar の既定)。
    #[serde(default)]
    pub direction: Option<String>,
    /// 型の値を上書き: 幅(ms。下げで一番低い弦から一番高い弦まで)・拍の手前に出す割合 0〜1・並びの曲がり −1〜1・
    /// 後の音の強さの変化(1 音ごと)・揺れ(ms)。up_skip_low: false は up_strings: 0 と同じ(以前の引数)。
    #[serde(default)]
    pub span_ms: Option<f64>,
    #[serde(default)]
    pub anchor: Option<f64>,
    #[serde(default)]
    pub tension: Option<f64>,
    #[serde(default)]
    pub vel_slope: Option<f64>,
    #[serde(default)]
    pub up_skip_low: Option<bool>,
    /// 上げのストローク: 鳴らす弦の数(上から。0 で全部。guitar の既定 4)・強さの倍率(既定 0.8)・
    /// 弦ごとの間隔の倍率(既定 0.75。振りが速いので短い)。piano・harp は全部の音・1・1。
    #[serde(default)]
    pub up_strings: Option<usize>,
    #[serde(default)]
    pub up_velocity: Option<f64>,
    #[serde(default)]
    pub up_span: Option<f64>,
    #[serde(default)]
    pub jitter_ms: Option<f64>,
    /// 乱数の種(既定 1)。
    #[serde(default)]
    pub seed: Option<u64>,
}

#[derive(Deserialize, JsonSchema)]
pub struct DrumRudimentParams {
    /// 対象のクリップ ID(ドラムのクリップ)。
    pub clip_id: String,
    /// 種類: flam(装飾音 1 つ)/ drag(2 つ)/ ruff(3 つ)/ ratchet(音の長さを count 回に割る)/
    /// roll(区間を rate で埋める。スネアのロール)/ hat_roll(同じくハット。トラップ)/ buzz(バズロール。ごく細かく弱く)。
    pub kind: String,
    /// flam・drag・ruff・ratchet を付ける音のノート ID。省略で pitch の音すべて(probability で間引く)。
    #[serde(default)]
    pub note_ids: Option<Vec<String>>,
    /// 対象の音程(flam 等: この音程の音に付ける。roll 等: 置く音程。既定 38 スネア、hat_roll は 42)。
    #[serde(default)]
    pub pitch: Option<u8>,
    /// 付ける割合 0〜1(既定 1。note_ids を渡したときは全部)。
    #[serde(default)]
    pub probability: Option<f64>,
    /// 装飾音の間隔(ms。既定 flam 25・drag 20・ruff 18)と強さの割合(既定 0.5)。
    #[serde(default)]
    pub grace_ms: Option<f64>,
    #[serde(default)]
    pub grace_vel: Option<f64>,
    /// ratchet の回数 2〜8(既定 3)。
    #[serde(default)]
    pub count: Option<u32>,
    /// roll・hat_roll・buzz の区間: 小節(曲の小節番号)・拍(1 始まり、小数可。既定 1)・拍数(既定 1)。
    #[serde(default)]
    pub bar: Option<u32>,
    #[serde(default)]
    pub beat: Option<f64>,
    #[serde(default)]
    pub length_beats: Option<f64>,
    /// 刻み: 1/16 / 1/32(roll・hat_roll の既定)/ 1/64(buzz の既定)/ 1/16t / 1/32t、または Hz("24hz")。
    #[serde(default)]
    pub rate: Option<String>,
    /// 強さ(既定: roll 70、buzz 45)と、区間の中での変化 −128〜127(正でだんだん強く。既定 roll 64、ほか 0)。
    #[serde(default)]
    pub velocity: Option<u8>,
    #[serde(default)]
    pub vel_curve: Option<i32>,
    /// 乱数の種(既定 1)。
    #[serde(default)]
    pub seed: Option<u64>,
}

#[derive(Deserialize, JsonSchema)]
pub struct ArticulateNotesParams {
    /// 対象クリップ ID。まとめて掛けるなら clip_ids。
    #[serde(default)]
    pub clip_id: Option<String>,
    #[serde(default)]
    pub clip_ids: Option<Vec<String>>,
    /// 切り方: legato(次の音に少し重ねる)/ tenuto(次の音まで目いっぱい)/ portato(次の音までの 75%)/ staccato(50%)。
    pub style: String,
    /// 対象のノート ID。省略でクリップ内の全ノート。
    #[serde(default)]
    pub note_ids: Option<Vec<String>>,
    /// 次の音までの間隔に対する長さの割合(portato・staccato の上書き。0.1〜1)。
    #[serde(default)]
    pub ratio: Option<f64>,
    /// legato で重ねる長さ(ms、既定 15)と、同じ音が続くときに空ける長さ(ms、既定 30)。
    #[serde(default)]
    pub overlap_ms: Option<f64>,
    #[serde(default)]
    pub repeat_gap_ms: Option<f64>,
    /// legato のとき、句の 2 音目以降に奏法 legato も付ける(弾き直さずにつなぐ。弦・管・シンセのリード)。既定 false。
    #[serde(default)]
    pub slur: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
pub struct TremoloParams {
    /// 対象クリップ ID。
    pub clip_id: String,
    /// 種類: single(同じ音の連打。弦の刻み・マンドリン)/ alternating(上の音と交互。フィンガートレモロ)/ chord(和音の連打)。
    pub kind: String,
    /// 対象のノート ID。省略で min_beats 拍以上の音。
    #[serde(default)]
    pub note_ids: Option<Vec<String>>,
    /// 刻み: 1/16 / 1/32(既定)/ 1/64 / 1/16t / 1/32t。rate_hz を渡すとそれに近い刻み(数えないトレモロ)。
    #[serde(default)]
    pub division: Option<String>,
    #[serde(default)]
    pub rate_hz: Option<f64>,
    /// alternating の上の音: 半音の数(省略でキーの音階の 3 度上)。
    #[serde(default)]
    pub interval: Option<i32>,
    /// キーか音階("D dorian" など。省略でクリップから推定)。
    #[serde(default)]
    pub key: Option<String>,
    /// note_ids 省略時の対象の長さ(拍、既定 1)。
    #[serde(default)]
    pub min_beats: Option<f64>,
}

#[derive(Deserialize, JsonSchema)]
pub struct GlissandoParams {
    /// 対象クリップ ID。
    pub clip_id: String,
    /// グリッサンドを始める音のノート ID(その音から to へ)。
    pub note_ids: Vec<String>,
    /// 行き先の音("C6" か MIDI 番号)。省略で旋律の次の音。
    #[serde(default)]
    pub to: Option<String>,
    /// steps(既定。音を並べる。ピアノ・ハープ)/ continuous(音程の曲線で滑らかに。弦・トロンボーン・シンセ)。
    #[serde(default)]
    pub mode: Option<String>,
    /// 音の選び方(steps): key(既定。キーの音階)/ white(白鍵)/ black(黒鍵)/ chromatic(半音)。
    #[serde(default)]
    pub scale: Option<String>,
    /// キーか音階("D dorian" など。省略でクリップから推定)。
    #[serde(default)]
    pub key: Option<String>,
    /// 始める音の長さのうち、グリッサンドに使う後ろの割合 0.1〜1(既定 steps 1、continuous 0.5)。
    #[serde(default)]
    pub portion: Option<f64>,
}

#[derive(Deserialize, JsonSchema)]
pub struct ShapePhraseParams {
    /// 句の始まりの小節(曲の小節番号)と小節数(既定 4)。
    pub bar: u32,
    #[serde(default)]
    pub bars: Option<u32>,
    /// 弧の大きさ 0〜1(句の半ばへ最大 6% 速く、また戻す。既定 0.5。0 で無し)。
    #[serde(default)]
    pub arc: Option<f64>,
    /// 終わりのリタルダンドの拍数(既定 4。0 で無し)と、最後のテンポの倍率 w(0.2〜1、既定 0.7。曲の終わりなら 0.5〜0.6)。
    #[serde(default)]
    pub ritard_beats: Option<f64>,
    #[serde(default)]
    pub final_tempo: Option<f64>,
    /// 緩み方の形 0.5〜5(既定 2。大きいほど最後に急に緩む)。
    #[serde(default)]
    pub curve: Option<f64>,
    /// 強さもテンポに連動させる(既定 true。ドラムのトラックも含む)。
    #[serde(default)]
    pub couple_dynamics: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
pub struct MetricModulationParams {
    /// 切り替える小節(曲の小節番号)。その小節の頭から新しいテンポ。
    pub bar: u32,
    /// 前のテンポの音価(from)= 新しいテンポの音価(to)。quarter / 8th / 16th / half / whole、dotted_ と triplet_ を前に付けられる。
    /// ratio とどちらか。
    #[serde(default)]
    pub from: Option<String>,
    #[serde(default)]
    pub to: Option<String>,
    /// 新しいテンポ ÷ 前のテンポ("3:2" = 1.5 倍)。
    #[serde(default)]
    pub ratio: Option<String>,
    /// 同じ小節から拍子も変える("6/8"・"7/8 2+2+3")。省略で変えない。
    #[serde(default)]
    pub time_sig: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct HemiolaParams {
    /// 3 拍子の 2 小節の最初の小節(曲の小節番号)。
    pub bar: u32,
    /// アクセントを付け直すクリップ(省略で、その 2 小節に音のある全クリップ)。
    #[serde(default)]
    pub clip_ids: Option<Vec<String>>,
    /// アクセントの強さ 0〜0.5(既定 0.25。2 拍ごとの頭を強く、元の 2 小節目の頭を弱く)。
    #[serde(default)]
    pub accent: Option<f64>,
    /// true で拍子も 1 小節の 6/4(2+2+2)に書き換える。
    #[serde(default)]
    pub rebar: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
pub struct WriteTihaiParams {
    /// 置く MIDI トラックの ID。新しいクリップを作る。
    pub track_id: String,
    /// 句(16 分 1 つが 1 文字: x = 音、- = 伸ばす、. = 休み)。例 "x.x.xx"。3 回繰り返す。
    pub phrase: String,
    /// 句と句の間の休み(ステップ、既定 2)。
    #[serde(default)]
    pub gap_steps: Option<u64>,
    /// 着地する小節(曲の小節番号)。3 回目の最後の音がその小節の頭に来る。
    pub land_bar: u32,
    /// 1 文字の長さ: 16th(既定)/ 8th / 16t。
    #[serde(default)]
    pub unit: Option<String>,
    /// 音(音名か MIDI 番号。既定: ドラムのトラックは 38 スネア、ほかは C5)。
    #[serde(default)]
    pub pitch: Option<String>,
    /// 強さ(既定 90。各回の頭と着地の音は強く)。
    #[serde(default)]
    pub velocity: Option<u8>,
}

#[derive(Deserialize, JsonSchema)]
pub struct SetLayerParams {
    /// 層を重ねる MIDI トラックの ID(`trk_xxxxxx`)。
    pub track_id: String,
    /// 層の番号 1〜3(置き換え・外すとき)。省くと新しい層を足す。
    #[serde(default)]
    pub index: Option<u8>,
    /// true でこの層を外す(index が必要)。
    #[serde(default)]
    pub remove: Option<bool>,
    /// 音源: 内蔵の名前(subtractive / fm / wavetable / pluck / drum)。preset・sfz・soundfont のどれかでもよい。
    #[serde(default)]
    pub instrument: Option<String>,
    /// 内蔵の音源のつまみ(list_params の名前 → 値。例 {"waveform": "sine", "cutoff": 800})。
    #[serde(default)]
    pub params: Option<std::collections::BTreeMap<String, Value>>,
    /// 音色のプリセット(list_presets の名前)の音源部分を使う(エフェクトは使わない)。
    #[serde(default)]
    pub preset: Option<String>,
    /// SFZ の楽器(list_soundfonts の sfz)。
    #[serde(default)]
    pub sfz: Option<String>,
    /// SoundFont(.sf2)と bank / preset 番号。
    #[serde(default)]
    pub soundfont: Option<String>,
    #[serde(default)]
    pub bank: Option<u16>,
    #[serde(default)]
    pub program: Option<u16>,
    /// 層の名前(例 "サブ"・"アタック")。
    #[serde(default)]
    pub name: Option<String>,
    /// 層の音量(dB、-60〜12。既定 0)とパン(-1〜1)。
    #[serde(default)]
    pub volume_db: Option<f32>,
    #[serde(default)]
    pub pan: Option<f32>,
    /// 移調(半音。1 オクターブ下のサブなら -12)。
    #[serde(default)]
    pub transpose: Option<i8>,
    /// 鳴らす鍵盤の範囲("C1-B3" の形。既定は全域)とベロシティの範囲("1-80" の形)。
    #[serde(default)]
    pub key_range: Option<String>,
    #[serde(default)]
    pub vel_range: Option<String>,
    /// true で消音(層を残したまま鳴らさない)。
    #[serde(default)]
    pub mute: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
pub struct MacroTargetArg {
    /// つまみ: 音源のつまみの名前(cutoff)・エフェクトの種類.つまみ(reverb.mix)・fx/<id>/<名前>・track/volume_db・track/pan。
    pub path: String,
    /// マクロが 0 のときと 1 のときの値(逆向きでもよい)。
    pub min: f64,
    pub max: f64,
    /// 曲線 -1〜1(0 = 直線、正 = はじめはゆっくり、負 = はじめに急に)。
    #[serde(default)]
    pub curve: Option<f64>,
}

#[derive(Deserialize, JsonSchema)]
pub struct SetMacroParams {
    /// トラックの ID(`trk_xxxxxx`)。
    pub track_id: String,
    /// マクロの番号 1〜8。省くと新しいマクロを足す。
    #[serde(default)]
    pub index: Option<u8>,
    /// true でこのマクロを外す(index が必要)。
    #[serde(default)]
    pub remove: Option<bool>,
    /// 名前(「明るさ」「広がり」「迫力」のような意味の名前)。
    #[serde(default)]
    pub name: Option<String>,
    /// 値 0〜1(既定: 新しいマクロは 0.5、既存は今のまま)。値だけ変えるなら index と value だけ。
    #[serde(default)]
    pub value: Option<f64>,
    /// 割り当て(1〜16 個。渡すと丸ごと置き換え)。
    #[serde(default)]
    pub targets: Option<Vec<MacroTargetArg>>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct MutateSoundParams {
    /// トラック ID(内蔵の音源のトラック)
    pub track_id: String,
    /// 変種の数(2〜8。既定 5)
    #[serde(default)]
    pub count: Option<usize>,
    /// 揺らす量(0.05〜1。既定 0.3。小さいほど元に近い)
    #[serde(default)]
    pub amount: Option<f64>,
    /// 乱数の種(同じ種・量・数なら同じ変種。既定 1)
    #[serde(default)]
    pub seed: Option<u64>,
    /// 当てる変種の番号(1 始まり)。同じ seed・amount・count で作り直して、その変種をトラックに当てる
    #[serde(default)]
    pub apply: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct DesignSoundParams {
    /// どんな音か(日本語か英語)。例「明るくて広いパッド」「リバーブなしの鋭いリード」
    pub text: String,
    /// 音色を置き換えるトラック。省略すると新しいトラックを末尾に作る
    #[serde(default)]
    pub track_id: Option<String>,
    /// 新しいトラックの名前(省略で役割の名前)
    #[serde(default)]
    pub name: Option<String>,
    /// CLAP のモデルで言葉との近さを測って追い込むか(省略で、モデルがあれば行う。3〜5 秒)
    #[serde(default)]
    pub refine: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SetCharacterParams {
    /// トラック ID
    pub track_id: String,
    /// 明るさ(0〜100。50 = つまみを作ったときの音。上げると明るく抜ける)
    #[serde(default)]
    pub brightness: Option<f64>,
    /// 太さ(上げると低域と厚み)
    #[serde(default)]
    pub body: Option<f64>,
    /// 動き(上げると揺らぎ・うねり)
    #[serde(default)]
    pub motion: Option<f64>,
    /// 広がり(上げると左右に広がる)
    #[serde(default)]
    pub width: Option<f64>,
    /// 空間(上げると響きが増えて遠く。行き先が無ければ控えめのリバーブを足す)
    #[serde(default)]
    pub space: Option<f64>,
    /// アタック(上げると立ち上がりが速く鋭い)
    #[serde(default)]
    pub attack: Option<f64>,
    /// 歪み(上げると倍音が増えてざらつく)
    #[serde(default)]
    pub grit: Option<f64>,
    /// 余韻(上げると離した後も残る)
    #[serde(default)]
    pub release: Option<f64>,
    /// ほかの軸の値(0〜100): presence / air / resonance / metallic / noise / punch / decay / detune
    #[serde(default)]
    pub more: Option<std::collections::BTreeMap<String, f64>>,
    /// 作るつまみ。省略で基本の 8 つ(上の 8 つ)、["all"] で 16 全部、["air", "punch"] のように選んでもよい
    #[serde(default)]
    pub keys: Option<Vec<String>>,
    /// true なら今の音を 50 にしてつまみを作り直す(つまみを作った後に音色を作り変えたとき)
    #[serde(default)]
    pub rebuild: Option<bool>,
    /// 音を鳴らして測り、0 と 100 の変化をどの音源でもそろえるか(既定 true。省略時に測るのは CLAP / VST3 が
    /// あるトラックだけ。内蔵だけの音も測るなら true を渡す。false で決まった幅)
    #[serde(default)]
    pub calibrate: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ShapeSoundParams {
    /// トラック ID
    pub track_id: String,
    /// 軸ごとの、今の音からの変化(-1〜1)。0.1 = わずか、0.3 = はっきり分かる、1 = 別の音。例 {"brightness": 0.3, "space": -0.2}
    pub deltas: std::collections::BTreeMap<String, f64>,
    /// true なら、今のつまみで動かせない軸のために内蔵エフェクトを足す(既定 false)
    #[serde(default)]
    pub auto_fx: Option<bool>,
    /// 測る音の高さ(MIDI ノート番号。省略でクリップの音符の真ん中、無ければ C4)
    #[serde(default)]
    pub pitch: Option<u8>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct RecommendSoundParams {
    /// 欲しい音(例「重くて鋭いワブルベース」「warm acoustic grand piano」「punchy drum bus」)
    pub intent: String,
    /// 役割: bass / lead / pad / pluck / keys / guitar / strings / brass / woodwind / choir / drums / percussion / sfx / fx。省略で intent から。fx = エフェクトだけ
    #[serde(default)]
    pub role: Option<String>,
    /// ジャンル。省略で intent か曲の計画から
    #[serde(default)]
    pub genre: Option<String>,
    /// 仕上げに動かす聞こえ方(軸 → -1〜1。shape_sound の deltas と同じ)
    #[serde(default)]
    pub target_feel: Option<std::collections::BTreeMap<String, f64>>,
    /// 組み立てる先のトラック。apply で省略すると新しいトラックを作る
    #[serde(default)]
    pub track_id: Option<String>,
    /// true なら候補を曲に組み立てる(既定 false = 選ぶだけ)
    #[serde(default)]
    pub apply: Option<bool>,
    /// 組み立てる候補の番号(既定 0 = 一番)
    #[serde(default)]
    pub pick: Option<usize>,
    /// true なら set_character の 8 つのつまみも作る(既定 false)
    #[serde(default)]
    pub setup_character: Option<bool>,
    /// 候補の数(既定 5、上限 10)
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct CritiqueMixParams {
    /// 調べる範囲(tick)。省略すると、曲が 16 小節より長ければノートが最も多い 16 小節
    #[serde(default)]
    pub start_tick: Option<u64>,
    #[serde(default)]
    pub end_tick: Option<u64>,
    /// ジャンル(edm / house / techno / dnb / dubstep / trap / hiphop / industrial / metal / pop / rock / lofi / jazz /
    /// classical / ambient / cinematic など)。潰し具合・帯域・刺さりの基準が変わる。省略で曲の計画から推測、無ければ共通の基準
    #[serde(default)]
    pub genre: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ApplyRecipeParams {
    /// レシピ: send_reverb / send_delay / kick_bass / vocal_chain / supersaw / parallel_drums
    pub recipe: String,
    /// 対象のトラック(ID か名前)。send_reverb・send_delay・parallel_drums は送るトラック、vocal_chain・supersaw は 1 つ
    #[serde(default)]
    pub tracks: Option<Vec<String>>,
    /// send_reverb の響き: room / hall(既定)/ plate
    #[serde(default)]
    pub space: Option<String>,
    /// 送る量(dB。既定はレシピごと: リバーブ -12・ディレイ -16・ボーカル -14・並列コンプ -8)
    #[serde(default)]
    pub level_db: Option<f32>,
    /// send_delay の音符("1/8d" 既定・"1/4"・"1/8t" など。曲の頭のテンポで ms にする)
    #[serde(default)]
    pub note: Option<String>,
    /// kick_bass の方式: duck(既定。ベース全体を短く沈める)/ dynamic_eq(60Hz 付近だけ沈める)
    #[serde(default)]
    pub mode: Option<String>,
    /// kick_bass のキックとベースのトラック(省略で名前と音の高さから推定)
    #[serde(default)]
    pub kick: Option<String>,
    #[serde(default)]
    pub bass: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct ModulateParams {
    /// トラックの ID。
    pub track_id: String,
    /// 揺らすつまみ: 音源のつまみの名前("cutoff"・"position"・"index" など)、エフェクトの "種類.つまみ"
    /// ("auto_filter.cutoff"・"delay.mix"。そのトラックの最初のその種類)か "fx/<id>/<名前>"。remove のときは省略で全部外す。
    #[serde(default)]
    pub target: Option<String>,
    /// 形: sine(既定)/ triangle / square / saw_up / saw_down / random(周期ごとに跳ぶ S&H)。
    #[serde(default)]
    pub shape: Option<String>,
    /// テンポに合わせた周期("1/4"・"1/8d"・"1/8t"・"1/1"・"4/1" = 4 小節)。省略で rate_hz。
    #[serde(default)]
    pub sync: Option<String>,
    /// 周期(Hz。sync が無いとき。既定 1)。
    #[serde(default)]
    pub rate_hz: Option<f32>,
    /// 揺らす幅(つまみの単位で ±。cutoff なら Hz)。省略でつまみの範囲の 1/4。
    #[serde(default)]
    pub depth: Option<f64>,
    /// 始まりの位相 0〜1(0.25 で頂点から)。
    #[serde(default)]
    pub phase: Option<f32>,
    /// true で音ごとに頭から揺らす(CLAP 音源の、受けるつまみだけ)。
    #[serde(default)]
    pub per_note: Option<bool>,
    /// true で外す。
    #[serde(default)]
    pub remove: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
pub struct SustainPedalParams {
    /// 対象クリップ ID。まとめて掛けるなら clip_ids。
    #[serde(default)]
    pub clip_id: Option<String>,
    #[serde(default)]
    pub clip_ids: Option<Vec<String>>,
    /// 踏み替えの位置: chord(既定。和音が変わる所)/ bar(小節の頭)/ half_bar。
    #[serde(default)]
    pub mode: Option<String>,
    /// 踏み替えで離しておく長さ(ms、既定 60。短いほど前の響きが次に残る)。
    #[serde(default)]
    pub lift_ms: Option<f64>,
}

#[derive(Deserialize, JsonSchema)]
pub struct SetNoteConditionParams {
    /// 対象クリップ ID。まとめて掛けるなら clip_ids。
    #[serde(default)]
    pub clip_id: Option<String>,
    #[serde(default)]
    pub clip_ids: Option<Vec<String>>,
    /// 対象のノート ID。省略で pitch の音(pitch も省略ならクリップ内の全ノート)。
    #[serde(default)]
    pub note_ids: Option<Vec<String>>,
    /// 対象の音程(ドラムの 42 = ハットなど)。
    #[serde(default)]
    pub pitch: Option<u8>,
    /// 鳴る確率 0〜1(既定 1)。
    #[serde(default)]
    pub probability: Option<f32>,
    /// "a:b" = b 回の繰り返しのうち a 回目だけ鳴る("4:4" = 最後だけ、"2:2" = 1 回おき)。
    #[serde(default)]
    pub every: Option<String>,
    /// true で条件を外す(いつも鳴る)。
    #[serde(default)]
    pub clear: Option<bool>,
}

/// コード進行を小節と区間に並べたもの(write_chords・write_bassline で共通)
struct Layout {
    /// 鳴らす和音(休みを除く)の並び
    chords: Vec<glaux_core::chord::Chord>,
    /// 区間(クリップの頭から)。chord は `chords` の番号
    spans: Vec<glaux_core::comp::Span>,
    /// 区間ごとの小節番号
    span_bar: Vec<u32>,
    /// クリップの頭からの (小節の頭, 小節の長さ)
    bar_list: Vec<(u64, u64)>,
    clip_start: u64,
    clip_len: u64,
    n_bars: u32,
}

/// トラックのつまみの場所を読む: "cutoff"(音源)/ "reverb.mix"(エフェクトの種類.つまみ)/ "fx/<id>/<名前>" /
/// "device/<名前>" / "track/<名前>"
fn resolve_param_path(track: &glaux_core::Track, t: &str) -> Result<glaux_core::ParamPath, String> {
    if t.starts_with("fx/") || t.starts_with("device/") || t.starts_with("track/") {
        return glaux_core::ParamPath::parse(t).map_err(|e| e.to_string());
    }
    if let Some((kind, name)) = t.split_once('.') {
        let fx = track
            .effects
            .iter()
            .find(
                |e| matches!(&e.source, glaux_core::PluginSource::Builtin { name: n } if n == kind),
            )
            .ok_or_else(|| format!("このトラックに {kind} のエフェクトがありません"))?;
        return Ok(glaux_core::ParamPath::effect(fx.id.clone(), name));
    }
    Ok(glaux_core::ParamPath::device(t))
}

/// 内蔵の音源・エフェクトの数のつまみの範囲(最小, 最大)。track/volume_db・track/pan・track/cc1・track/cc11 も
fn param_range(track: &glaux_core::Track, path: &glaux_core::ParamPath) -> Option<(f64, f64)> {
    use glaux_core::ParamPath;
    let spec = match path {
        ParamPath::Track { name } => return ParamPath::track_range(name),
        ParamPath::Device { name } => {
            let dev = track
                .device
                .as_ref()
                .and_then(|d| match &d.source {
                    glaux_core::PluginSource::Builtin { name } => Some(name.clone()),
                    _ => None,
                })
                .unwrap_or_else(|| glaux_dsp::DEFAULT_INSTRUMENT.to_owned());
            glaux_dsp::instrument_params(&dev)
                .and_then(|ss| ss.iter().find(|s| s.name == name.as_str()))
        }
        ParamPath::Effect { id, name } => track
            .effects
            .iter()
            .find(|e| &e.id == id)
            .and_then(|e| match &e.source {
                glaux_core::PluginSource::Builtin { name } => Some(name.clone()),
                _ => None,
            })
            .and_then(|n| glaux_dsp::effect_params_spec(&n))
            .and_then(|ss| ss.iter().find(|s| s.name == name.as_str())),
        _ => None,
    }?;
    match spec.range {
        glaux_core::ParamRange::Float { min, max, .. } => Some((min, max)),
        glaux_core::ParamRange::Int { min, max, .. } => Some((min as f64, max as f64)),
        _ => None,
    }
}

/// "C1-B3" / "36-59" / "C-1-G9" / "C1〜B3" の形の範囲(オクターブ -1 の "-" があっても、両側が読める区切りを探す)
fn parse_note_range(s: &str) -> Result<(u8, u8), String> {
    let one = |x: &str| -> Option<u8> {
        let x = x.trim();
        x.parse::<u8>()
            .ok()
            .filter(|v| *v <= 127)
            .or_else(|| glaux_core::chord::parse_note(x))
    };
    let seps: Vec<usize> = s
        .char_indices()
        .filter(|(_, c)| matches!(c, '-' | '~' | '〜'))
        .map(|(i, _)| i)
        .collect();
    for i in seps {
        let c = s[i..].chars().next().map_or(1, char::len_utf8);
        if let (Some(lo), Some(hi)) = (one(&s[..i]), one(&s[i + c..])) {
            return Ok((lo.min(hi), lo.max(hi)));
        }
    }
    Err(format!("範囲は \"C1-B3\" か \"36-59\" の形(got: {s})"))
}

fn layers_json(layers: &[glaux_core::Layer]) -> Value {
    json!(layers
        .iter()
        .enumerate()
        .map(|(i, l)| json!({
            "index": i + 1,
            "name": l.name,
            "device": l.device,
            "volume_db": l.volume_db,
            "pan": l.pan,
            "transpose": l.transpose,
            "key_range": format!("{}-{}", glaux_core::chord::note_name(l.key_lo), glaux_core::chord::note_name(l.key_hi)),
            "vel_range": format!("{}-{}", l.vel_lo, l.vel_hi),
            "mute": l.mute,
        }))
        .collect::<Vec<_>>())
}

/// アルペジオの刻み(4 分音符を 1 とした長さ)。"16th" / "triplet_8th" / "dotted_8th" か "1/16" "1/8t" "1/8d" の形
fn arp_rate(s: &str) -> Option<f64> {
    if let Some(v) = glaux_core::meter::note_value(s) {
        return Some(v);
    }
    let t = s.trim().to_ascii_lowercase();
    let (body, mul) = if let Some(b) = t.strip_suffix('t') {
        (b, 2.0 / 3.0)
    } else if let Some(b) = t.strip_suffix('d') {
        (b, 1.5)
    } else {
        (t.as_str(), 1.0)
    };
    let den: f64 = body.strip_prefix("1/")?.parse().ok()?;
    (den > 0.0 && den <= 64.0).then(|| 4.0 / den * mul)
}

/// 計画から旋律を作るための和音・キー・ジャンル・音域(realize_melody と revise_melody で共通)
struct MelPrep {
    genre: &'static glaux_core::melody::Genre,
    key: glaux_core::chord::Key,
    spans: Vec<glaux_core::comp::Span>,
    chords: Vec<glaux_core::chord::Chord>,
    span_start: u64,
    span_len: u64,
    low: u8,
    high: u8,
    grid: Vec<(u64, u64)>,
}

impl MelPrep {
    fn chord_at(&self, t: u64) -> Option<Vec<u8>> {
        let r = t.checked_sub(self.span_start)?;
        self.spans
            .iter()
            .find(|s| s.start <= r && r < s.start + s.len)
            .and_then(|s| s.chord)
            .map(|i| self.chords[i].pitch_classes())
    }

    fn bar_of(&self, t: u64) -> (u64, u64) {
        let i = self.grid.partition_point(|g| g.0 <= t).saturating_sub(1);
        self.grid
            .get(i)
            .copied()
            .unwrap_or((0, 4 * glaux_core::time::PPQ))
    }

    /// 計画の区間(名前・範囲・盛り上がり)
    fn sections(
        &self,
        project: &glaux_core::Project,
        mp: &glaux_core::plan::MelodyPlan,
    ) -> Vec<glaux_core::melody::SectionSpan> {
        mp.sections
            .iter()
            .filter_map(|s| {
                let (a, l) = glaux_core::arrange::bar_range(project, s.start_bar, s.bars)?;
                Some(glaux_core::melody::SectionSpan {
                    name: s.name.clone(),
                    start: a,
                    end: a + l,
                    energy: s.energy,
                })
            })
            .collect()
    }
}

fn mel_prep(
    project: &glaux_core::Project,
    mp: &glaux_core::plan::MelodyPlan,
    tid: &glaux_core::TrackId,
) -> Result<MelPrep, String> {
    use glaux_core::{chord, melgen, melody};
    if mp.sections.is_empty() {
        return Err("計画に区間がありません(edit_plan で sections を足してください)".to_owned());
    }
    let genre = melody::genre(mp.genre.as_deref().unwrap_or("pop"))
        .unwrap_or(melody::genre("pop").ok_or("pop")?);
    let role = melgen::role(mp.role.as_deref().unwrap_or("chorus")).ok_or("役割が不明です")?;
    let first_bar = mp
        .sections
        .iter()
        .map(|s| s.start_bar)
        .min()
        .unwrap_or(1)
        .max(1);
    let last_bar = mp
        .sections
        .iter()
        .map(|s| s.start_bar + s.bars)
        .max()
        .unwrap_or(first_bar + 1);
    let total_bars = last_bar - first_bar;
    let (span_start, span_len) = glaux_core::arrange::bar_range(project, first_bar, total_bars)
        .ok_or("小節を数えられません")?;
    let (spans, chords) = melody_chords(
        project,
        tid,
        mp.chords.as_deref(),
        mp.key.as_deref(),
        first_bar,
        total_bars,
        span_start,
        span_len,
    )?;
    let key = match &mp.key {
        Some(k) => chord::Key::parse(k).ok_or_else(|| format!("計画の key が読めません: {k}"))?,
        None => {
            if chords.is_empty() {
                return Err(
                    "下の和音が見つかりません。計画に key か chords を書いてください(edit_plan)"
                        .to_owned(),
                );
            }
            melody::guess_key(
                &chords
                    .iter()
                    .flat_map(|c| {
                        c.pitch_classes().into_iter().map(|pc| melody::MelNote {
                            pos: 0,
                            dur: 240,
                            pitch: 60 + pc,
                        })
                    })
                    .collect::<Vec<_>>(),
            )
        }
    };
    // 音域: 役割の既定と、計画の音域の軌跡(中心 ± 幅の半分)を合わせたもの
    let (mut low, mut high) = role.range;
    let pts: Vec<(u8, u8)> = mp
        .sections
        .iter()
        .flat_map(|s| s.register.iter())
        .filter_map(|r| chord::parse_note(&r.center).map(|c| (c, r.span.unwrap_or(10))))
        .collect();
    if !pts.is_empty() {
        low = pts
            .iter()
            .map(|&(c, w)| c.saturating_sub(w / 2 + 2))
            .min()
            .unwrap_or(low);
        high = pts
            .iter()
            .map(|&(c, w)| c.saturating_add(w / 2 + 2))
            .max()
            .unwrap_or(high);
    }
    let (low, high) = (low.max(24), high.min(108).max(low.max(24) + 7));
    let grid = glaux_core::arrange::bar_grid(project, span_start + span_len + 1);
    Ok(MelPrep {
        genre,
        key,
        spans,
        chords,
        span_start,
        span_len,
        low,
        high,
        grid,
    })
}

/// 旋律の測定(採否の比べ方: 区間・句の粒度の warn の数 → warn の総数 → 点数)
#[derive(Clone, Debug, serde::Serialize)]
struct MelMeasure {
    score: u32,
    /// [曲] [区間] [句] の warn の数(上の粒度の問題)
    structure_warns: usize,
    warns: usize,
    findings: Vec<glaux_core::critique::Finding>,
    summary: Vec<String>,
    strengths: Vec<String>,
    expression: glaux_core::melexpr::Uniformity,
}

impl MelMeasure {
    /// 小さいほど良い
    fn rank(&self) -> (usize, usize, i64) {
        (self.structure_warns, self.warns, -(self.score as i64))
    }
}

fn measure_melody(
    project: &glaux_core::Project,
    mp: &glaux_core::plan::MelodyPlan,
    prep: &MelPrep,
    notes: &[glaux_core::melody::MelNote],
    raw: &[glaux_core::Note],
    target: &str,
) -> MelMeasure {
    use glaux_core::melody;
    let chord_at = |t: u64| prep.chord_at(t);
    let ctx = melody::Context {
        project,
        chord_at: &chord_at,
        key: Some(prep.key),
        genre: prep.genre,
        sections: prep.sections(project, mp),
        target: target.to_owned(),
    };
    let st = glaux_core::melstruct::analyze(notes, &ctx);
    let crit = melody::critique(notes, &ctx);
    let u = glaux_core::melexpr::uniformity(raw, 0);
    // 電子メロディー(リフ)は同じリズムの反復が型そのもの(調査: 1〜3 小節目のリズムは完全に同じ)。
    // 反復とリズムの一様さの指摘は外す(4 小節目の変化・休み・音域などは見る)。予告の区間(間引いた句と休みだけ)の
    // 音域・輪郭の指摘も外す(不完全に見せるのが目的)
    let riff = mp.style.as_deref() == Some("riff");
    let teasers: Vec<String> = mp
        .sections
        .iter()
        .filter(|s| {
            s.phrases.iter().all(|p| {
                p.label == "-" || p.label == "rest" || p.transform.iter().any(|t| t == "sparse")
            })
        })
        .map(|s| format!("「{}」", s.name))
        .collect();
    let intended = |w: &str| {
        riff && (w.contains("同じリズムの輪郭")
            || w.contains("繰り返しが多すぎる")
            || w.contains("リズムが単調")
            || w.contains("リズムが一様")
            || w.contains("句どうしのリズムがよく似ている")
            // 点検は小節ごとの休みで句を細かく切る(歌の物差し)。リフは 4 小節目の終わりだけ伸ばすのが型
            || w.contains("句の終わりが伸びていない")
            // リフは同じ高さで繰り返すのが型(盛り上がりはリフの差し替え・オクターブで出す)
            || w.contains("音域が動かない")
            || (teasers.iter().any(|t| w.contains(t.as_str()))
                && (w.contains("音域が動かない") || w.contains("密度が変わらない"))))
    };
    let mut findings: Vec<glaux_core::critique::Finding> = st
        .findings
        .iter()
        .cloned()
        .chain(
            crit.findings
                .iter()
                .filter(|f| f.severity == "warn")
                .cloned(),
        )
        .filter(|f| !intended(&f.what))
        .collect();
    for (sev, what, fix) in glaux_core::melexpr::uniformity_findings(&u) {
        findings.push(glaux_core::critique::Finding {
            severity: sev,
            target: target.to_owned(),
            what: format!("[表情] {what}"),
            fix: fix.to_owned(),
        });
    }
    let structure_warns = findings
        .iter()
        .filter(|f| {
            f.severity == "warn"
                && (f.what.starts_with("[曲]")
                    || f.what.starts_with("[区間]")
                    || f.what.starts_with("[句]"))
        })
        .count();
    MelMeasure {
        score: crit.score,
        structure_warns,
        warns: findings.iter().filter(|f| f.severity == "warn").count(),
        findings,
        summary: st.summary,
        strengths: crit.strengths,
        expression: u,
    }
}

/// 作る道具の音を計画に合わせる: パートの計画があればそれに(書かない区間・音域・強さ)、無ければ曲の区間の
/// 盛り上がりの形(curve)に強さだけ。follow_plan: false なら何もしない
fn fit_to_plan(
    project: &glaux_core::Project,
    part: &Option<(glaux_core::plan::Plan, glaux_core::plan::PartPlan)>,
    follow: Option<bool>,
    clip_start: u64,
    notes: &mut Vec<glaux_core::Note>,
    register: bool,
) -> Option<glaux_core::planfit::PlanFit> {
    use glaux_core::planfit;
    match part {
        Some((pl, pp)) => Some(planfit::fit_notes(
            project, pl, pp, clip_start, notes, register,
        )),
        None if follow == Some(false) => None,
        None => planfit::fit_curves(project, clip_start, notes),
    }
}

/// 計画から作った旋律の案(まだ曲に置いていない)
struct MelDraft {
    realized: glaux_core::melplan::Realized,
    /// 計画に書き戻す骨格
    skeleton_ops: Vec<glaux_core::plan::PlanOp>,
    clip_id: glaux_core::ClipId,
    /// クリップを置く・差し替えるコマンド
    command: Command,
    measure: MelMeasure,
    seed: u64,
}

/// 計画から旋律を作り、置いた後の旋律全体(作り直さない区間を含む)を測る。曲も計画も変えない
#[allow(clippy::too_many_arguments)]
fn draft_melody(
    project: &glaux_core::Project,
    mp: &glaux_core::plan::MelodyPlan,
    prep: &MelPrep,
    pid: &glaux_core::PlanId,
    plan_name: &str,
    tid: &glaux_core::TrackId,
    only: Option<&[String]>,
    seed: u64,
    regenerate_skeleton: bool,
    velocity: Option<u8>,
) -> Result<MelDraft, String> {
    use glaux_core::{melody, melplan, plan};
    let track = project.track(tid).ok_or("トラックが見つかりません")?;
    let chord_at = |t: u64| prep.chord_at(t);
    let riff = mp.style.as_deref() == Some("riff");
    let input = melplan::RealizeInput {
        plan: mp,
        only,
        grid: &prep.grid,
        chord_at: &chord_at,
        key: prep.key,
        low: prep.low,
        high: prep.high,
        max_width: prep.genre.range.1,
        seed,
        breath: if prep.genre.breath {
            glaux_core::time::PPQ
        } else {
            glaux_core::time::PPQ / 2
        },
        step: if prep.genre.breath { 480 } else { 240 },
        regenerate_skeleton,
    };
    // 電子メロディー(リフ)は別の作り方(骨格を経過音でつながない)
    let realized = if riff {
        glaux_core::melriff::realize_riff(&input)?
    } else {
        melplan::realize(&input)?
    };
    if realized.notes.is_empty() {
        return Err("音ができませんでした(区間・句の長さを確かめてください)".to_owned());
    }
    let skeleton_ops: Vec<plan::PlanOp> = realized
        .skeletons
        .iter()
        .filter(|sk| mp.sections[sk.section].phrases[sk.phrase].skeleton != sk.skeleton)
        .map(|sk| plan::PlanOp::Set {
            path: format!("/sections/{}/phrases/{}/skeleton", sk.section, sk.phrase),
            value: json!(sk.skeleton),
        })
        .collect();
    // 表情(強さ・切り方・ビブラート・グライド・ノリ)。計画の expression、無ければ既定
    let mut expr = mp.expression.clone().unwrap_or_default();
    if let Some(v) = velocity {
        expr.velocity = v.clamp(1, 127);
    }
    let bar_of = |t: u64| prep.bar_of(t);
    let bpm = project.tempo_map.bpm_at(glaux_core::Tick(prep.span_start));
    let expressed = if riff {
        // 電子楽器の表情(アクセントとリフの頭。歌のビブラート・句の弧は付けない。ビブラートは計画で明示したときだけ)
        let vibrato = mp.expression.as_ref().is_some_and(|e| e.vibrato);
        glaux_core::melexpr::express_riff(
            &realized.notes,
            &realized.accents,
            &realized.statements,
            &bar_of,
            bpm,
            &expr,
            vibrato,
            seed,
        )
    } else {
        glaux_core::melexpr::express(
            &realized.notes,
            &realized.phrase_ranges(),
            &realized.anchor_positions(),
            &bar_of,
            bpm,
            &expr,
            seed,
        )
    };
    // 曲に置く: この計画から作ったクリップがこのトラックにあれば、作った区間だけ差し替える
    let existing = track
        .clips
        .iter()
        .find(|c| project.plan_refs.get(&c.id).is_some_and(|r| &r.id == pid));
    let inside = |t: u64| realized.ranges.iter().any(|&(a, b)| a <= t && t < b);
    let (clip_id, clip, is_new) = match existing {
        Some(c) => {
            // 作り直さない区間の音は、表情ごとそのまま残す
            let old: Vec<(u64, glaux_core::Note)> = c
                .notes()
                .map(|ns| {
                    ns.iter()
                        .map(|n| (c.start.0 + n.pos.0, n.clone()))
                        .filter(|n| !inside(n.0))
                        .collect()
                })
                .unwrap_or_default();
            let start = c.start.0.min(expressed.first().map_or(u64::MAX, |n| n.pos));
            let end = (c.start.0 + c.length.0)
                .max(expressed.iter().map(|n| n.pos + n.dur).max().unwrap_or(0));
            let mut clip = glaux_core::Clip::new_midi(
                c.id.clone(),
                c.name.clone(),
                glaux_core::Tick(start),
                glaux_core::Tick(end - start),
            );
            let mut notes: Vec<glaux_core::Note> = old
                .into_iter()
                .map(|(t, mut n)| {
                    n.pos = glaux_core::Tick(t - start);
                    n
                })
                .chain(expressed.iter().map(|e| expr_note_of(e, start, u64::MAX)))
                .collect();
            notes.sort_by_key(|n| (n.pos, n.pitch));
            if let Some(ns) = clip.notes_mut() {
                *ns = notes;
            }
            (c.id.clone(), clip, false)
        }
        None => {
            let start = realized
                .ranges
                .iter()
                .map(|r| r.0)
                .min()
                .unwrap_or(prep.span_start);
            let end = realized
                .ranges
                .iter()
                .map(|r| r.1)
                .max()
                .unwrap_or(prep.span_start + prep.span_len);
            let id = glaux_core::ClipId::new();
            let mut clip = glaux_core::Clip::new_midi(
                id.clone(),
                plan_name.to_owned(),
                glaux_core::Tick(start),
                glaux_core::Tick(end - start),
            );
            if let Some(ns) = clip.notes_mut() {
                *ns = expressed
                    .iter()
                    .filter(|n| n.pos >= start && n.pos < end)
                    .map(|e| expr_note_of(e, start, end))
                    .collect();
            }
            (id, clip, true)
        }
    };
    // 置いた後の旋律全体を測る
    let raw: Vec<glaux_core::Note> = clip
        .notes()
        .unwrap_or_default()
        .iter()
        .map(|n| {
            let mut n = n.clone();
            n.pos = glaux_core::Tick(clip.start.0 + n.pos.0);
            n
        })
        .collect();
    let mel: Vec<melody::MelNote> = raw
        .iter()
        .map(|n| melody::MelNote {
            pos: n.pos.0,
            dur: n.dur.0,
            pitch: n.pitch,
        })
        .collect();
    let measure = measure_melody(project, mp, prep, &mel, &raw, &track.name);
    let command = if is_new {
        Command::AddClip {
            track: tid.clone(),
            clip,
        }
    } else {
        Command::ReplaceClip {
            id: clip_id.clone(),
            clip,
        }
    };
    Ok(MelDraft {
        realized,
        skeleton_ops,
        clip_id,
        command,
        measure,
        seed,
    })
}

/// 計画から作ったクリップの今の旋律(測る用。位置は曲の頭から)
fn plan_clip_notes(
    project: &glaux_core::Project,
    tid: &glaux_core::TrackId,
    pid: &glaux_core::PlanId,
) -> Option<(Vec<glaux_core::melody::MelNote>, Vec<glaux_core::Note>)> {
    let track = project.track(tid)?;
    let c = track
        .clips
        .iter()
        .find(|c| project.plan_refs.get(&c.id).is_some_and(|r| &r.id == pid))?;
    let raw: Vec<glaux_core::Note> = c
        .notes()?
        .iter()
        .filter(|n| n.pos < c.length)
        .map(|n| {
            let mut n = n.clone();
            n.pos = glaux_core::Tick(c.start.0 + n.pos.0);
            n
        })
        .collect();
    let mel = raw
        .iter()
        .map(|n| glaux_core::melody::MelNote {
            pos: n.pos.0,
            dur: n.dur.0,
            pitch: n.pitch,
        })
        .collect();
    Some((mel, raw))
}

/// 改稿の手を、計画の編集(JSON Pointer)にする。`seed` は seed を変える手で使う
fn revision_ops(
    mp: &glaux_core::plan::MelodyPlan,
    sec: Option<usize>,
    op: &str,
    args: &Value,
    seed: u64,
    prep: &MelPrep,
) -> Result<Vec<glaux_core::plan::PlanOp>, String> {
    use glaux_core::chord::{note_name, parse_note};
    use glaux_core::plan::PlanOp;
    let set = |path: String, value: Value| PlanOp::Set { path, value };
    let targets: Vec<usize> = match sec {
        Some(i) => vec![i],
        None => (0..mp.sections.len()).collect(),
    };
    let clear_skeletons = |ops: &mut Vec<PlanOp>, i: usize, only: Option<usize>| {
        for (k, _) in mp.sections[i].phrases.iter().enumerate() {
            if only.is_none_or(|o| o == k) {
                ops.push(set(
                    format!("/sections/{i}/phrases/{k}/skeleton"),
                    json!([]),
                ));
            }
        }
    };
    let num = |k: &str| args.get(k).and_then(|v| v.as_f64());
    let mut ops = Vec::new();
    match op {
        "expression" => {
            let mut e = serde_json::to_value(mp.expression.clone().unwrap_or_default())
                .map_err(|e| e.to_string())?;
            if let (Some(obj), Some(a)) = (e.as_object_mut(), args.as_object()) {
                for (k, v) in a {
                    obj.insert(k.clone(), v.clone());
                }
            }
            ops.push(set("/expression".to_owned(), e));
        }
        "reseed" => {
            // 骨格は保ち、リズムと表面だけ選び直す(seed は呼び出し側で /seed に書く)
        }
        "reskeleton" => {
            let only = num("phrase").map(|x| x as usize);
            for &i in &targets {
                clear_skeletons(&mut ops, i, only);
            }
        }
        "register" => {
            let shift = num("shift").unwrap_or(0.0);
            let spread = num("spread").unwrap_or(1.0);
            if shift == 0.0 && (spread - 1.0).abs() < 1e-9 {
                return Err("register には shift(半音)か spread(倍)を指定してください".to_owned());
            }
            let pcs = glaux_core::harmony::scale_pitch_classes(
                prep.key.tonic,
                if prep.key.minor { "minor" } else { "major" },
            );
            for &i in &targets {
                let s = &mp.sections[i];
                let cs: Vec<f64> = s
                    .register
                    .iter()
                    .filter_map(|r| parse_note(&r.center).map(|c| c as f64))
                    .collect();
                if cs.is_empty() {
                    continue;
                }
                let mean = cs.iter().sum::<f64>() / cs.len() as f64;
                let mut reg = s.register.clone();
                for r in &mut reg {
                    if let Some(c) = parse_note(&r.center) {
                        let x = mean + (c as f64 - mean) * spread + shift;
                        let snapped = glaux_core::harmony::snap_to_pitch_classes(x.round() as i32, &pcs);
                        r.center = note_name(snapped.clamp(24, 108) as u8);
                    }
                }
                ops.push(set(
                    format!("/sections/{i}/register"),
                    serde_json::to_value(&reg).map_err(|e| e.to_string())?,
                ));
                clear_skeletons(&mut ops, i, None);
            }
        }
        "rhythm_family" => {
            let v = args
                .get("value")
                .and_then(|v| v.as_str())
                .ok_or("rhythm_family には value(sustain / pulse / syncopated / sparse)を指定してください")?;
            for &i in &targets {
                ops.push(set(format!("/sections/{i}/rhythm_family"), json!(v)));
            }
        }
        "density" => {
            let scale = num("scale").ok_or("density には scale(倍)を指定してください")?;
            for &i in &targets {
                let s = &mp.sections[i];
                for (k, ph) in s.phrases.iter().enumerate() {
                    if let Some(d) = ph.density {
                        ops.push(set(
                            format!("/sections/{i}/phrases/{k}/density"),
                            json!(((d * scale).clamp(0.2, 8.0) * 100.0).round() / 100.0),
                        ));
                    }
                }
                let d: Vec<f64> = s
                    .density
                    .iter()
                    .map(|d| ((d * scale).clamp(0.2, 8.0) * 100.0).round() / 100.0)
                    .collect();
                ops.push(set(format!("/sections/{i}/density"), json!(d)));
            }
        }
        "phrase" => {
            let i = sec.ok_or("phrase には section を指定してください")?;
            let k = num("index").ok_or("phrase には index(句の番号、0 始まり)を指定してください")? as usize;
            if k >= mp.sections[i].phrases.len() {
                return Err(format!("区間「{}」に句 {k} がありません", mp.sections[i].name));
            }
            for f in ["bars", "offset_beats", "cadence", "ending_degree", "contour", "density"] {
                if let Some(v) = args.get(f) {
                    ops.push(set(format!("/sections/{i}/phrases/{k}/{f}"), v.clone()));
                }
            }
            if ops.is_empty() {
                return Err("phrase には変える項目(bars・offset_beats・cadence・ending_degree・contour・density)を指定してください".to_owned());
            }
            clear_skeletons(&mut ops, i, Some(k));
        }
        "rephrase" => {
            for &i in &targets {
                let s = &mp.sections[i];
                let spec = glaux_core::melplan::SectionSpec {
                    name: s.name.clone(),
                    start_bar: s.start_bar,
                    bars: s.bars,
                    energy: s.energy,
                    busy: None,
                };
                let fresh = glaux_core::melplan::propose(
                    &[spec],
                    prep.low,
                    prep.high,
                    prep.genre.breath,
                    Some(prep.key),
                    seed,
                );
                if let Some(f) = fresh.into_iter().next() {
                    // 伴奏に合わせた密度(計画の句の密度の平均)に合わせる
                    let old: Vec<f64> = s.phrases.iter().filter_map(|p| p.density).collect();
                    let new: Vec<f64> = f.phrases.iter().filter_map(|p| p.density).collect();
                    let k = if old.is_empty() || new.is_empty() {
                        1.0
                    } else {
                        (old.iter().sum::<f64>() / old.len() as f64) / (new.iter().sum::<f64>() / new.len() as f64)
                    };
                    let phrases: Vec<glaux_core::plan::PhrasePlan> = f
                        .phrases
                        .into_iter()
                        .map(|mut p| {
                            p.density = p.density.map(|d| ((d * k) * 100.0).round() / 100.0);
                            p
                        })
                        .collect();
                    ops.push(set(
                        format!("/sections/{i}/density"),
                        json!(phrases.iter().filter_map(|p| p.density).collect::<Vec<_>>()),
                    ));
                    ops.push(set(
                        format!("/sections/{i}/phrases"),
                        serde_json::to_value(&phrases).map_err(|e| e.to_string())?,
                    ));
                }
            }
        }
        other => {
            return Err(format!(
                "op は auto / expression / reseed / reskeleton / register / rhythm_family / density / phrase / rephrase(got: {other})"
            ))
        }
    }
    Ok(ops)
}

/// auto: 指摘を上の粒度から読み、まだ試していない手を選ぶ。(手, 区間, 引数)
fn pick_revision(
    m: &MelMeasure,
    mp: &glaux_core::plan::MelodyPlan,
    tried: &[(String, Option<String>)],
) -> Option<(String, Option<String>, Value)> {
    let section_of = |what: &str| -> Option<String> {
        let a = what.find('「')?;
        let rest = &what[a + '「'.len_utf8()..];
        let b = rest.find('」')?;
        let name = &rest[..b];
        mp.sections
            .iter()
            .any(|s| s.name == name)
            .then(|| name.to_owned())
    };
    let level = |w: &str| -> u8 {
        if w.starts_with("[曲]") {
            0
        } else if w.starts_with("[区間]") {
            1
        } else if w.starts_with("[句]") {
            2
        } else if w.starts_with("[表情]") {
            4
        } else {
            3
        }
    };
    let mut fs: Vec<&glaux_core::critique::Finding> = m
        .findings
        .iter()
        .filter(|f| f.severity == "warn" || (f.what.starts_with("[表情]") && f.severity == "info"))
        .collect();
    fs.sort_by_key(|f| (level(&f.what), f.severity != "warn"));
    for f in fs {
        let w = f.what.as_str();
        let sec = section_of(w);
        // 指摘ごとの手を、安い(変える範囲の小さい)順に
        let cands: Vec<(&str, Value)> = if w.contains("音域が動かない") {
            vec![
                ("register", json!({ "spread": 1.6 })),
                ("rephrase", json!({})),
            ]
        } else if w.contains("対比が無い") {
            vec![
                ("register", json!({ "shift": 3 })),
                ("register", json!({ "shift": -3 })),
            ]
        } else if w.contains("同じリズムの輪郭") || (w.contains("長さ") && w.contains("同じ位置"))
        {
            vec![("reseed", json!({})), ("rephrase", json!({}))]
        } else if w.contains("間(長い音か休み)を取る句が少ない")
            || w.contains("句の終わりが伸びていない")
            || w.contains("閉じている")
            || w.contains("往復")
            || w.contains("跳躍")
        {
            vec![
                ("reseed", json!({})),
                ("reskeleton", json!({})),
                ("rephrase", json!({})),
            ]
        } else if w.contains("休み") {
            vec![("reseed", json!({})), ("density", json!({ "scale": 0.85 }))]
        } else if w.starts_with("[表情]") {
            vec![("expression", json!({ "amount": 0.75 }))]
        } else {
            vec![("reseed", json!({}))]
        };
        for (op, a) in cands {
            let key = (op.to_owned(), sec.clone());
            if !tried.contains(&key) {
                return Some((op.to_owned(), sec, a));
            }
        }
    }
    None
}

/// 表情を付けた音をクリップのノートにする(`start` はクリップの頭、`end` はクリップの終わり)
fn expr_note_of(e: &glaux_core::melexpr::ExprNote, start: u64, end: u64) -> glaux_core::Note {
    glaux_core::Note {
        locked: false,
        id: glaux_core::NoteId::new(),
        pos: glaux_core::Tick(e.pos - start),
        dur: glaux_core::Tick(e.dur.min(end.saturating_sub(e.pos)).max(1)),
        pitch: e.pitch,
        vel: e.vel,
        articulation: e.articulation,
        pitch_curve: vec![],
        glide_ms: e.glide_ms,
        vibrato: e.vibrato,
        volume_curve: vec![],
        brightness_curve: vec![],
        condition: None,
    }
}

/// 曲の区間(マーカーと盛り上がり)から計画の区間を作る。`bar`〜`bar + bars` に掛かるものだけ。
/// マーカーが無ければその範囲の 1 区間
fn song_sections(
    project: &glaux_core::Project,
    bar: Option<u32>,
    bars: Option<u32>,
) -> Vec<glaux_core::melplan::SectionSpec> {
    let end = project.end().0;
    let grid = glaux_core::arrange::bar_grid(project, end.max(1) + 1);
    let bar_idx = |t: u64| grid.partition_point(|g| g.0 <= t).max(1) as u32;
    let mut marks = project.sections.clone();
    marks.sort_by_key(|m| m.tick);
    let lo = bar.unwrap_or(1).max(1);
    let hi = bars.map(|b| lo + b.max(1));
    if marks.is_empty() {
        let n = bars.unwrap_or(8).max(1);
        return vec![glaux_core::melplan::SectionSpec {
            name: "全体".to_owned(),
            start_bar: lo,
            bars: n,
            energy: None,
            busy: None,
        }];
    }
    let last_bar = bar_idx(end.saturating_sub(1)) + 1;
    marks
        .iter()
        .enumerate()
        .filter_map(|(i, m)| {
            let s = bar_idx(m.tick.0);
            let e = marks.get(i + 1).map_or(last_bar, |n| bar_idx(n.tick.0));
            let (s, e) = (s.max(lo), hi.map_or(e, |h| e.min(h)));
            (e > s).then(|| glaux_core::melplan::SectionSpec {
                name: m.name.clone(),
                start_bar: s,
                bars: e - s,
                energy: m.energy,
                busy: None,
            })
        })
        .collect()
}

/// 区間の中で、旋律の音域(`low`〜`high`)と 5 半音以上重なる伴奏のうち最も細かく刻んでいるトラック。
/// ドラム・ミュート・旋律の計画から作ったクリップのあるトラック(旋律の案)は除く
fn accompaniment_busy(
    project: &glaux_core::Project,
    target: &glaux_core::TrackId,
    start_bar: u32,
    bars: u32,
    low: u8,
    high: u8,
) -> Option<glaux_core::melplan::Busy> {
    let (a, len) = glaux_core::arrange::bar_range(project, start_bar, bars)?;
    let b = a + len;
    let beats = len as f64 / glaux_core::time::PPQ as f64;
    project
        .tracks
        .iter()
        .filter(|t| {
            &t.id != target
                && t.kind == glaux_core::TrackKind::Midi
                && !t.mute
                && !is_drum_track(t)
                && !t
                    .clips
                    .iter()
                    .any(|c| project.plan_refs.contains_key(&c.id))
        })
        .filter_map(|t| {
            let mut onsets = std::collections::BTreeSet::new();
            let mut ps: Vec<u8> = Vec::new();
            for c in &t.clips {
                for n in c.playback_notes() {
                    let at = c.start.0 + n.pos.0;
                    if a <= at && at < b {
                        onsets.insert(at);
                        ps.push(n.pitch);
                    }
                }
            }
            if ps.len() < 4 {
                return None;
            }
            ps.sort_unstable();
            let (lo, hi) = (ps[ps.len() / 10], ps[ps.len() * 9 / 10]);
            let overlap = hi.min(high) as i32 - lo.max(low) as i32;
            (overlap >= 5).then(|| glaux_core::melplan::Busy {
                track: t.name.clone(),
                low: lo,
                high: hi,
                per_beat: onsets.len() as f64 / beats.max(1.0),
            })
        })
        .max_by(|x, y| x.per_beat.total_cmp(&y.per_beat))
}

fn melplan_riff(name: &str, bars: u32, density: f64, seed: u64) -> glaux_core::plan::RiffPlan {
    glaux_core::melriff::make_riff(name, bars, density, seed)
}

/// 計画の見出し(区間ごとに 1 行)
fn plan_outline(p: &glaux_core::plan::MelodyPlan) -> Vec<String> {
    p.sections
        .iter()
        .map(|s| {
            let reg: Vec<String> = s
                .register
                .iter()
                .map(|r| format!("{}小節:{}", r.at, r.center))
                .collect();
            let ph: Vec<String> = s
                .phrases
                .iter()
                .map(|x| {
                    format!(
                        "{}({} 小節{}、{}、{}{})",
                        x.label,
                        x.bars,
                        if x.offset_beats < 0.0 {
                            format!("・弱起 {} 拍", -x.offset_beats)
                        } else if x.offset_beats > 0.0 {
                            format!("・{} 拍遅れ", x.offset_beats)
                        } else {
                            String::new()
                        },
                        x.contour.as_deref().unwrap_or("-"),
                        x.cadence.as_deref().unwrap_or("-"),
                        x.ending_degree
                            .map(|d| format!(" {d} 度"))
                            .unwrap_or_default()
                    )
                })
                .collect();
            format!(
                "「{}」{} 小節目から {} 小節・盛り上がり {}: 音域 {} / 密度 {:?} / {} / 句 {}",
                s.name,
                s.start_bar,
                s.bars,
                s.energy.map_or("-".to_owned(), |e| e.to_string()),
                reg.join(" → "),
                s.density,
                s.rhythm_family.as_deref().unwrap_or("-"),
                ph.join(" ")
            ) + &s
                .like
                .as_ref()
                .map(|l| format!(" / 「{l}」の句を写して発展"))
                .unwrap_or_default()
                + &s.note
                    .as_ref()
                    .map(|n| format!(" / {n}"))
                    .unwrap_or_default()
        })
        .collect()
}

fn parse_plan_id(s: &str) -> Result<glaux_core::PlanId, String> {
    glaux_core::PlanId::parse(s).map_err(|e| e.to_string())
}

/// 計画の履歴の経緯。why は必須
fn plan_note(
    why: &str,
    trigger: Option<PlanTriggerParam>,
    measures: Option<Vec<PlanMeasureParam>>,
) -> Result<glaux_core::EntryNote, String> {
    if why.trim().is_empty() {
        return Err(
            "why(なぜ変えるか)を書いてください。計画の履歴に残り、後で経緯を読むのに使います"
                .to_owned(),
        );
    }
    let trigger = match trigger {
        Some(t) => {
            if !["user", "finding", "listening", "other"].contains(&t.kind.as_str()) {
                return Err(format!(
                    "trigger.kind は user / finding / listening / other(got: {})",
                    t.kind
                ));
            }
            Some(glaux_core::Trigger {
                kind: t.kind,
                text: t.text,
            })
        }
        None => None,
    };
    Ok(glaux_core::EntryNote {
        song_entry: None,
        why: why.trim().to_owned(),
        trigger,
        measures: measures
            .unwrap_or_default()
            .into_iter()
            .map(|m| glaux_core::Measure {
                name: m.name,
                before: m.before,
                after: m.after,
            })
            .collect(),
    })
}

/// 計画の要約と、その計画から作ったクリップの状態
fn plan_summary(plan: &glaux_core::plan::Plan, project: &glaux_core::Project) -> Value {
    let digest = plan.digest();
    let clips: Vec<Value> = project
        .plan_refs
        .iter()
        .filter(|(_, r)| r.id == plan.id)
        .filter_map(|(cid, r)| {
            let (track, _) = project.clip(cid)?;
            let status = if r.digest == digest || (r.digest.is_empty() && r.rev == plan.rev) {
                "up_to_date"
            } else {
                "plan_ahead"
            };
            Some(json!({
                "clip_id": cid,
                "track": track.name,
                "rev": r.rev,
                "status": status,
            }))
        })
        .collect();
    let mut v = json!({
        "plan_id": plan.id,
        "name": plan.name,
        "kind": plan.kind,
        "rev": plan.rev,
        "digest": digest,
        "clips": clips,
    });
    if let Some(d) = &plan.derived_from {
        v["derived_from"] = json!(d);
    }
    if let Some(s) = &plan.state {
        v["state"] = json!(s);
    }
    if plan.kind == "part" {
        if let Some(t) = plan.body.get("track").and_then(|t| t.as_str()) {
            let name = glaux_core::TrackId::parse(t)
                .ok()
                .and_then(|id| project.track(&id).map(|t| t.name.clone()));
            v["track"] = json!(name.unwrap_or_else(|| t.to_owned()));
        }
        v["sections"] = json!(plan
            .body
            .get("sections")
            .and_then(|s| s.as_array())
            .map_or(0, |a| a.len()));
        return v;
    }
    if plan.kind != "melody" {
        return v;
    }
    if let Some(secs) = plan.body.get("sections").and_then(|s| s.as_array()) {
        v["sections"] = json!(secs
            .iter()
            .map(|s| format!(
                "{}({} 小節目から {} 小節、句 {})",
                s.get("name").and_then(|x| x.as_str()).unwrap_or("?"),
                s.get("start_bar").and_then(|x| x.as_u64()).unwrap_or(0),
                s.get("bars").and_then(|x| x.as_u64()).unwrap_or(0),
                s.get("phrases")
                    .and_then(|x| x.as_array())
                    .map_or(0, |a| a.len())
            ))
            .collect::<Vec<_>>());
    }
    v
}

/// 旋律の点検・分析に渡すもの(critique_melody と analyze_melody で共通)
struct MelodyInputs {
    target: String,
    track_id: glaux_core::TrackId,
    notes: Vec<glaux_core::melody::MelNote>,
    /// 表情の測定用のノート(位置は曲の頭から)
    raw: Vec<glaux_core::Note>,
    genre: &'static glaux_core::melody::Genre,
    key: Option<glaux_core::chord::Key>,
    chord_spans: Vec<(u64, u64, Vec<u8>)>,
    sections: Vec<glaux_core::melody::SectionSpan>,
}

impl MelodyInputs {
    fn chord_at(&self, t: u64) -> Option<Vec<u8>> {
        self.chord_spans
            .iter()
            .find(|(a, b, _)| *a <= t && t < *b)
            .map(|(_, _, p)| p.clone())
    }
}

/// 旋律の音・ジャンル・キー・和音・区間を集める。和音は chords(進行)か、ほかのトラック(ドラム以外)から推定
fn melody_inputs(
    project: &glaux_core::Project,
    p: &CritiqueMelodyParams,
) -> Result<MelodyInputs, String> {
    use glaux_core::melody;
    // 旋律の音
    let (track, clips): (&glaux_core::Track, Vec<&glaux_core::Clip>) =
        match (&p.clip_id, &p.track_id) {
            (Some(c), _) => {
                let cid = glaux_core::ClipId::parse(c).map_err(|e| e.to_string())?;
                let (t, clip) = project.clip(&cid).ok_or("クリップが見つかりません")?;
                (t, vec![clip])
            }
            (None, Some(t)) => {
                let tid = glaux_core::TrackId::parse(t).map_err(|e| e.to_string())?;
                let t = project.track(&tid).ok_or("トラックが見つかりません")?;
                (t, t.clips.iter().collect())
            }
            (None, None) => return Err("track_id か clip_id を指定してください".to_owned()),
        };
    let notes: Vec<melody::MelNote> = clips
        .iter()
        .flat_map(|c| {
            c.playback_notes()
                .into_iter()
                .map(move |n| melody::MelNote {
                    pos: c.start.0 + n.pos.0,
                    dur: n.dur.0,
                    pitch: n.pitch,
                })
        })
        .collect();
    let raw: Vec<glaux_core::Note> = clips
        .iter()
        .flat_map(|c| {
            c.notes()
                .unwrap_or_default()
                .iter()
                .filter(|n| n.pos < c.length)
                .map(move |n| {
                    let mut n = n.clone();
                    n.pos = glaux_core::Tick(c.start.0 + n.pos.0);
                    n
                })
        })
        .collect();
    let genre_name = p.genre.as_deref().unwrap_or("pop");
    let genre = melody::genre(genre_name).ok_or_else(|| {
        format!(
            "genre が不明です({genre_name})。使えるもの: {}",
            melody::GENRES
                .iter()
                .map(|g| g.name)
                .collect::<Vec<_>>()
                .join(" / ")
        )
    })?;
    let key = match &p.key {
        Some(k) => Some(
            glaux_core::chord::Key::parse(k)
                .ok_or_else(|| format!("key は \"C major\" / \"A minor\" の形(got: {k})"))?,
        ),
        None => None,
    };
    // 和音: 進行が渡されればそれ、無ければほかのトラック(ドラム以外)から小節ごとに推定
    let chord_spans: Vec<(u64, u64, Vec<u8>)> = match &p.chords {
        Some(ch) => {
            let l = progression_layout(project, ch, p.key.as_deref(), None, p.bar, false)?;
            l.spans
                .iter()
                .filter_map(|s| {
                    s.chord.map(|c| {
                        (
                            l.clip_start + s.start,
                            l.clip_start + s.start + s.len,
                            l.chords[c].pitch_classes(),
                        )
                    })
                })
                .collect()
        }
        None => {
            let others: Vec<glaux_core::TrackId> = project
                .tracks
                .iter()
                .filter(|t| t.id != track.id && !is_drum_track(t))
                .map(|t| t.id.clone())
                .collect();
            let h = glaux_core::harmony::analyze(project, Some(&others), None);
            let mut v: Vec<(u64, u64, Vec<u8>)> = Vec::new();
            for (i, c) in h.chords.iter().enumerate() {
                let end = h.chords.get(i + 1).map_or(u64::MAX, |n| n.tick);
                if let Some(pcs) = glaux_core::harmony::chord_pitch_classes(&c.chord) {
                    v.push((c.tick, end, pcs));
                }
            }
            v
        }
    };
    let mut marks = project.sections.clone();
    marks.sort_by_key(|m| m.tick);
    let end = project.end().0;
    let sections = marks
        .iter()
        .enumerate()
        .map(|(i, m)| melody::SectionSpan {
            name: m.name.clone(),
            start: m.tick.0,
            end: marks.get(i + 1).map_or(end, |n| n.tick.0),
            energy: m.energy,
        })
        .collect();
    Ok(MelodyInputs {
        target: track.name.clone(),
        track_id: track.id.clone(),
        notes,
        raw,
        genre,
        key,
        chord_spans,
        sections,
    })
}

/// コード進行の文字列を読み、小節の中を均等に分けて区間にする。`merge_same` なら同じ和音が続く区間を 1 つにまとめる
fn progression_layout(
    project: &glaux_core::Project,
    chords: &str,
    key: Option<&str>,
    repeat: Option<u32>,
    bar: Option<u32>,
    merge_same: bool,
) -> Result<Layout, String> {
    use glaux_core::{chord, comp};
    let key =
        match key {
            Some(k) => Some(chord::Key::parse(k).ok_or_else(|| {
                format!("key は \"C major\" / \"A minor\" / \"F#m\" の形(got: {k})")
            })?),
            None => None,
        };
    let mut bars_sym = chord::split_progression(chords)?;
    let repeat = repeat.unwrap_or(1).clamp(1, 64) as usize;
    bars_sym = bars_sym
        .iter()
        .cloned()
        .cycle()
        .take(bars_sym.len() * repeat)
        .collect();
    if bars_sym.len() > 512 {
        return Err("小節が多すぎます(512 まで)".to_owned());
    }
    // 記号を読む(読めないものはまとめて知らせる)
    let mut errors = Vec::new();
    let parsed: Vec<Vec<Option<chord::Chord>>> = bars_sym
        .iter()
        .map(|bar| {
            bar.iter()
                .map(|sym| match chord::parse_in_key(sym, key) {
                    Ok(c) => c,
                    Err(e) => {
                        errors.push(e);
                        None
                    }
                })
                .collect()
        })
        .collect();
    if !errors.is_empty() {
        errors.dedup();
        return Err(format!("コードが読めません: {}", errors.join(" / ")));
    }
    // 小節の位置
    let first_bar = bar.unwrap_or(1).max(1);
    let n_bars = bars_sym.len() as u32;
    let (clip_start, clip_len) =
        glaux_core::arrange::bar_range(project, first_bar, n_bars).ok_or("小節を数えられません")?;
    let bar_list: Vec<(u64, u64)> = (0..n_bars)
        .map(|i| {
            glaux_core::arrange::bar_range(project, first_bar + i, 1)
                .map(|(s, l)| (s - clip_start, l))
                .ok_or("小節を数えられません")
        })
        .collect::<Result<_, _>>()?;
    let mut chords_list: Vec<chord::Chord> = Vec::new();
    let mut spans: Vec<comp::Span> = Vec::new();
    let mut span_bar: Vec<u32> = Vec::new();
    let meters = bar_meters_in(project, clip_start, clip_len);
    for (bi, (bar_chords, &(bstart, blen))) in parsed.iter().zip(&bar_list).enumerate() {
        let k = bar_chords.len() as u64;
        // 小節の中の和音の変わり目: 4/4 は等分、変拍子はまとまりの頭(足りなければ 16 分の格子)
        let cuts = chord_cuts(meters.get(bi), blen, k);
        for (ci, c) in bar_chords.iter().enumerate() {
            let start = bstart + cuts[ci];
            let end = bstart + cuts[ci + 1];
            let same_as_prev = merge_same
                && spans.last().is_some_and(|last: &comp::Span| {
                    last.start + last.len == start
                        && match (last.chord, c) {
                            (Some(i), Some(c)) => chords_list[i].name == c.name,
                            (None, None) => true,
                            _ => false,
                        }
                });
            if same_as_prev {
                let last = spans.last_mut().expect("直前がある");
                last.len = end - last.start;
                continue;
            }
            let idx = c.as_ref().map(|c| {
                chords_list.push(c.clone());
                chords_list.len() - 1
            });
            spans.push(comp::Span {
                start,
                len: end - start,
                chord: idx,
            });
            span_bar.push(first_bar + bi as u32);
        }
    }
    if chords_list.is_empty() {
        return Err("鳴らすコードがありません(すべて N.C.)".to_owned());
    }
    Ok(Layout {
        chords: chords_list,
        spans,
        span_bar,
        bar_list,
        clip_start,
        clip_len,
        n_bars,
    })
}

/// 同じ音色・エフェクト・音量のトラックの器(クリップ・オートメーションは空。エフェクトは新しい ID で、つながりも付け替える)
fn copy_track_shell(track: &glaux_core::Track, name: String) -> glaux_core::Track {
    let mut t = duplicate_track(track, name);
    t.mute = true;
    t.clips.clear();
    t.automation.clear();
    t
}

/// トラックの複製(新しい ID。エフェクトの ID を付け替え、つながり・オートメーション・変調・マクロの先もそろえる。
/// クリップとノートも新しい ID で写す)。CLAP の状態もそのまま写す
pub fn duplicate_track(track: &glaux_core::Track, name: String) -> glaux_core::Track {
    use glaux_core::model::routing::FxNode;
    let mut t = track.clone();
    t.id = glaux_core::TrackId::new();
    t.name = name;
    t.solo = false;
    let mut map = std::collections::HashMap::new();
    for e in &mut t.effects {
        let new = glaux_core::FxId::new();
        map.insert(e.id.clone(), new.clone());
        e.id = new;
    }
    if let Some(links) = &mut t.fx_links {
        let remap = |n: &mut FxNode| {
            if let FxNode::Fx(id) = n {
                if let Some(new) = map.get(id) {
                    *id = new.clone();
                }
            }
        };
        for l in links.iter_mut() {
            remap(&mut l.from);
            remap(&mut l.to);
        }
    }
    // オートメーション・変調・マクロのエフェクトの先も新しい ID に
    let remap_path = |p: &mut glaux_core::ParamPath| {
        if let glaux_core::ParamPath::Effect { id, .. } = p {
            if let Some(new) = map.get(id) {
                *id = new.clone();
            }
        }
    };
    for lane in &mut t.automation {
        remap_path(&mut lane.target);
    }
    for m in &mut t.modulators {
        remap_path(&mut m.target);
    }
    for m in &mut t.macros {
        for tg in &mut m.targets {
            remap_path(&mut tg.target);
        }
    }
    for c in &mut t.clips {
        c.id = glaux_core::ClipId::new();
        if let Some(ns) = c.notes_mut() {
            for n in ns.iter_mut() {
                n.id = glaux_core::NoteId::new();
            }
            // 並び (位置, 音程, ID) を保つ
            ns.sort_by(|a, b| (a.pos, a.pitch, &a.id).cmp(&(b.pos, b.pitch, &b.id)));
        }
    }
    t
}

/// 旋律の道具の下の和音(クリップの頭からの区間と、和音の列)。`chords` が無ければほかのトラックから推定する
#[allow(clippy::too_many_arguments)]
fn melody_chords(
    project: &glaux_core::Project,
    tid: &glaux_core::TrackId,
    chords: Option<&str>,
    key: Option<&str>,
    first_bar: u32,
    total_bars: u32,
    clip_start: u64,
    clip_len: u64,
) -> Result<(Vec<glaux_core::comp::Span>, Vec<glaux_core::chord::Chord>), String> {
    use glaux_core::chord;
    if let Some(ch) = chords {
        let prog_bars = chord::split_progression(ch)?.len() as u32;
        let repeat = total_bars.div_ceil(prog_bars.max(1));
        let l = progression_layout(project, ch, key, Some(repeat), Some(first_bar), false)?;
        return Ok((l.spans, l.chords));
    }
    let others: Vec<glaux_core::TrackId> = project
        .tracks
        .iter()
        // ミュート中のトラックと旋律の案(計画から作ったクリップのあるトラック)は和音の材料にしない
        .filter(|t| {
            &t.id != tid
                && !is_drum_track(t)
                && !t.mute
                && !t
                    .clips
                    .iter()
                    .any(|c| project.plan_refs.contains_key(&c.id))
        })
        .map(|t| t.id.clone())
        .collect();
    let h = glaux_core::harmony::analyze(project, Some(&others), None);
    let mut spans = Vec::new();
    let mut list = Vec::new();
    for (i, c) in h.chords.iter().enumerate() {
        let end = h.chords.get(i + 1).map_or(u64::MAX, |n| n.tick);
        if end <= clip_start || c.tick >= clip_start + clip_len {
            continue;
        }
        if let Ok(Some(ch)) = chord::parse(&c.chord) {
            let s0 = c.tick.max(clip_start) - clip_start;
            let s1 = end.min(clip_start + clip_len) - clip_start;
            list.push(ch);
            spans.push(glaux_core::comp::Span {
                start: s0,
                len: s1 - s0,
                chord: Some(list.len() - 1),
            });
        }
    }
    Ok((spans, list))
}

/// 展開した旋律をクリップにする(小節の頭・半ばの音は少し強く)
fn melody_clip(
    out: &[glaux_core::motif::Out],
    clip_start: u64,
    clip_len: u64,
    bar_len: u64,
    vel: u8,
    name: String,
) -> glaux_core::Clip {
    let vel = vel.clamp(1, 127);
    let mut clip = glaux_core::Clip::new_midi(
        glaux_core::ClipId::new(),
        name,
        glaux_core::Tick(clip_start),
        glaux_core::Tick(clip_len),
    );
    if let Some(ns) = clip.notes_mut() {
        *ns = out
            .iter()
            .filter(|o| o.pos < clip_len)
            .map(|o| glaux_core::Note {
                locked: false,
                id: glaux_core::NoteId::new(),
                pos: glaux_core::Tick(o.pos),
                dur: glaux_core::Tick(o.dur.min(clip_len - o.pos)),
                pitch: o.pitch,
                vel: if o.pos % (bar_len / 2).max(1) == 0 {
                    (vel as u16 + 6).min(127) as u8
                } else {
                    vel
                },
                articulation: Default::default(),
                pitch_curve: vec![],
                glide_ms: None,
                vibrato: None,
                volume_curve: vec![],
                brightness_curve: vec![],
                condition: None,
            })
            .collect();
        ns.sort_by(|a, b| (a.pos, a.pitch, &a.id).cmp(&(b.pos, b.pitch, &b.id)));
    }
    clip
}

/// 展開した旋律を点検する(区間のマーカーと下の和音を見る)
fn melody_critique(
    project: &glaux_core::Project,
    target: &str,
    out: &[glaux_core::motif::Out],
    clip_start: u64,
    look: &dyn Fn(u64) -> Option<glaux_core::chord::Chord>,
    key: glaux_core::chord::Key,
    genre: &'static glaux_core::melody::Genre,
) -> glaux_core::melody::MelodyCritique {
    use glaux_core::melody;
    let mel: Vec<melody::MelNote> = out
        .iter()
        .map(|o| melody::MelNote {
            pos: clip_start + o.pos,
            dur: o.dur,
            pitch: o.pitch,
        })
        .collect();
    let abs_look = |t: u64| {
        t.checked_sub(clip_start)
            .and_then(look)
            .map(|c| c.pitch_classes())
    };
    let mut marks = project.sections.clone();
    marks.sort_by_key(|m| m.tick);
    let clip_end = out
        .iter()
        .map(|o| clip_start + o.pos + o.dur)
        .max()
        .unwrap_or(0);
    let end = project.end().0.max(clip_end);
    let sections = marks
        .iter()
        .enumerate()
        .map(|(i, m)| melody::SectionSpan {
            name: m.name.clone(),
            start: m.tick.0,
            end: marks.get(i + 1).map_or(end, |n| n.tick.0),
            energy: m.energy,
        })
        .collect();
    melody::critique(
        &mel,
        &melody::Context {
            project,
            chord_at: &abs_look,
            key: Some(key),
            genre,
            sections,
            target: target.to_owned(),
        },
    )
}

/// `start` から `len` の範囲の小節の拍子(小節の頭は曲の頭からの tick のまま)
fn bar_meters_in(
    project: &glaux_core::Project,
    start: u64,
    len: u64,
) -> Vec<glaux_core::meter::BarMeter> {
    glaux_core::meter::bar_meters(project, start + len)
        .into_iter()
        .filter(|m| m.start >= start && m.start < start + len)
        .collect()
}

/// 小節の中の和音の変わり目(小節の頭からの tick。先頭 0・末尾 `blen` を含む `k + 1` 個)。
/// 4/4 は等分、変拍子はまとまりの頭のうち等分に近いもの(足りなければ 16 分の格子に丸める)
fn chord_cuts(meter: Option<&glaux_core::meter::BarMeter>, blen: u64, k: u64) -> Vec<u64> {
    let k = k.max(1);
    let even: Vec<u64> = (0..=k).map(|i| blen * i / k).collect();
    // 16 分の格子に収まらないほど和音が多いときも等分(格子に丸めると変わり目が小節の外へ出て、
    // 長さの引き算が負にはみ出していた。3/4 の小節に 14 個など)
    let Some(m) = meter
        .filter(|m| !m.is_common())
        .filter(|_| k <= blen / glaux_core::meter::STEP)
    else {
        return even;
    };
    let heads: Vec<u64> = m.groups().iter().map(|g| g.0).filter(|&h| h > 0).collect();
    let mut cuts = vec![0u64];
    for i in 1..k {
        let target = even[i as usize];
        let prev = *cuts.last().unwrap_or(&0);
        let pick = heads
            .iter()
            .copied()
            .filter(|&h| h > prev)
            .min_by_key(|&h| h.abs_diff(target));
        let step = glaux_core::meter::STEP;
        let snapped = (target + step / 2) / step * step;
        cuts.push(match pick {
            // 残りの和音の数だけ頭が残っているときだけ使う
            Some(h) if heads.iter().filter(|&&x| x > h).count() as u64 >= k - 1 - i => h,
            _ => snapped.max(prev + step),
        });
    }
    cuts.push(blen);
    // 念のため、小節の中で並ぶように(変わり目が前後しない・小節の外へ出ない)
    let mut prev = 0;
    for c in &mut cuts {
        *c = (*c).clamp(prev, blen);
        prev = *c;
    }
    cuts
}

#[cfg(test)]
mod chord_cuts_tests {
    use super::chord_cuts;
    use glaux_core::meter::BarMeter;
    use glaux_core::{Tick, TimeSigEvent};

    /// どの拍子・どの和音の数でも、変わり目は小節の中で前後せずに並ぶ(多すぎると負にはみ出して落ちていた)
    #[test]
    fn cuts_stay_inside_the_bar() {
        for (num, den) in [(4u8, 4u8), (3, 4), (5, 4), (7, 8), (6, 8)] {
            let blen = 3840 * num as u64 / den as u64;
            let m = BarMeter::from_sig(&TimeSigEvent::new(Tick(0), num, den), 0, blen);
            for k in 1..=40u64 {
                let c = chord_cuts(Some(&m), blen, k);
                assert_eq!(c.len() as u64, k + 1, "{num}/{den} {k}");
                assert_eq!((c[0], *c.last().unwrap()), (0, blen));
                assert!(c.windows(2).all(|w| w[0] <= w[1]), "{num}/{den} {k}: {c:?}");
            }
        }
    }
}

/// GM のドラムの音程を楽器の分け方に(write_drums の parts)
fn drum_part_of(pitch: u8) -> &'static str {
    match pitch {
        35 | 36 => "kick",
        37..=40 => "snare",
        42 | 44 | 46 => "hat",
        41 | 43 | 45 | 47 | 48 | 50 => "tom",
        49 | 51 | 52 | 53 | 55 | 57 | 59 => "cymbal",
        _ => "perc",
    }
}

/// clip_id と clip_ids をまとめる(重複は除く。どちらも無ければエラー)
fn clip_id_list(one: &Option<String>, many: &Option<Vec<String>>) -> Result<Vec<String>, String> {
    let mut ids: Vec<String> = many.clone().unwrap_or_default();
    if let Some(c) = one {
        if !ids.contains(c) {
            ids.push(c.clone());
        }
    }
    if ids.is_empty() {
        return Err("clip_id か clip_ids を指定してください".to_owned());
    }
    Ok(ids)
}

/// 音名("C5")か MIDI 番号("37")。省略なら `default`
fn parse_pitch(s: Option<&str>, default: u8) -> Result<u8, String> {
    match s.map(str::trim) {
        None | Some("") => Ok(default),
        Some(x) => x
            .parse::<u8>()
            .ok()
            .filter(|n| *n <= 127)
            .or_else(|| glaux_core::chord::parse_note(x))
            .ok_or_else(|| format!("音が読めません: {x}(\"C5\" か 0〜127)")),
    }
}

/// (位置, 長さ, 音, 強さ) の列から MIDI クリップを作る
fn simple_clip(
    name: String,
    start: u64,
    len: u64,
    notes: &[(u64, u64, u8, u8)],
) -> glaux_core::Clip {
    let mut clip = glaux_core::Clip::new_midi(
        glaux_core::ClipId::new(),
        name,
        glaux_core::Tick(start),
        glaux_core::Tick(len),
    );
    if let Some(ns) = clip.notes_mut() {
        *ns = notes
            .iter()
            .map(|&(pos, dur, pitch, vel)| glaux_core::Note {
                locked: false,
                id: glaux_core::NoteId::new(),
                pos: glaux_core::Tick(pos),
                dur: glaux_core::Tick(dur.min(len - pos).max(1)),
                pitch,
                vel,
                articulation: Default::default(),
                pitch_curve: vec![],
                glide_ms: None,
                vibrato: None,
                volume_curve: vec![],
                brightness_curve: vec![],
                condition: None,
            })
            .collect();
        ns.sort_by(|a, b| (a.pos, a.pitch, &a.id).cmp(&(b.pos, b.pitch, &b.id)));
    }
    clip
}

/// "E3-C5" / "low" / "mid" / "high" を音域に
fn parse_range(s: Option<&str>) -> Result<(u8, u8), String> {
    let s = s.unwrap_or("mid").trim();
    match s.to_ascii_lowercase().as_str() {
        "low" => return Ok((45, 69)),
        "mid" => return Ok((52, 76)),
        "high" => return Ok((60, 84)),
        _ => {}
    }
    let (a, b) = s
        .split_once(['-', '~', '〜'])
        .ok_or_else(|| format!("range は low / mid / high か \"E3-C5\" の形(got: {s})"))?;
    let lo = glaux_core::chord::parse_note(a).ok_or_else(|| format!("音名が読めません: {a}"))?;
    let hi = glaux_core::chord::parse_note(b).ok_or_else(|| format!("音名が読めません: {b}"))?;
    Ok((lo.min(hi), lo.max(hi)))
}

#[derive(Deserialize, JsonSchema)]
pub struct SongPlanSection {
    /// 区間の名前(intro / Aメロ / ビルド / ドロップ など)。
    pub name: String,
    /// 小節数(4 / 8 / 16 が基本)。
    pub bars: u32,
    /// 盛り上がり 0〜10(山は 8〜10、静かな区間は 2〜5)。
    #[serde(default)]
    pub energy: Option<f32>,
    /// この区間で鳴らすトラックの名前(トラックを作る前でもよい)。
    #[serde(default)]
    pub tracks: Option<Vec<String>>,
    /// 役割・意図(例「キックとベースを抜いてパッドと旋律だけ」)。
    #[serde(default)]
    pub note: Option<String>,
    /// 区間の ID(`sec_xxxxxx`。get_design の sections)。省略すると、同じ名前の区間の ID を引き継ぐか新しく振る。
    /// パートの計画は区間をこの ID で指すので、名前を変える区間は ID を渡す。
    #[serde(default)]
    pub id: Option<String>,
    /// 区間の中の盛り上がりの形: [位置 0〜1, 値 0〜10] の点の列(位置の昇順、32 点まで)。省略で energy の平ら。
    /// 例: ビルドを上げて最後に落とす [[0, 6.5], [0.85, 8], [1, 2]]。
    #[serde(default)]
    pub curve: Option<Vec<[f32; 2]>>,
    /// 次の区間との境目: smooth(つなぐ。既定)/ step(段差。ビルド → ドロップの落差・ブレイクの入りなど急に変わる所)。
    #[serde(default)]
    pub join: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct AskOption {
    /// 選択肢の名前(短く。例「プログレッシブハウス」)。推測したおすすめは先頭に置き、名前の後に「(おすすめ)」
    pub label: String,
    /// 選んだら何が変わるか(1 文。省略可)
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct AskQuestion {
    /// 質問の文(例「どんなジャンルにしますか?」)
    pub question: String,
    /// 短い見出し(答えの記録に使う。例「ジャンル」「長さ」。12 字まで)
    pub header: String,
    /// 選択肢(2〜4 個)。「その他(自由に書く)」と「おまかせ」は画面が自動で足すので入れない
    pub options: Vec<AskOption>,
    /// 複数選べるか(既定 false)
    #[serde(default)]
    pub multi: bool,
}

#[derive(Deserialize, JsonSchema)]
pub struct AskUserParams {
    /// 質問(1〜4 個)
    pub questions: Vec<AskQuestion>,
    /// なぜ尋ねるか(人に見せる 1 文。例「ジャンルと長さで曲の作りが大きく変わるため」)
    #[serde(default)]
    pub why: Option<String>,
}

/// 作る道具の応答の plan_hint: トラックにパートの計画が無いとき(計画より先に曲ができ、設計画面に音域の帯が出ない)
const NO_PART_PLAN_HINT: &str = "このトラックにはパートの計画がありません。曲を作るときは、書く前に save_plan(kind part)で\
    区間ごとの働き・存在の段階・音域の帯を書く(作る道具はそれに沿い、設計画面に計画と実際が並ぶ)。計画なしで書くなら follow_plan: false";

#[derive(Deserialize, JsonSchema)]
pub struct ProposeDesignParams {
    /// 案の名前(人が聴き比べるときに見る。例「ドロップをハーフタイムに」)。
    pub name: String,
    /// なぜこの案か(必須。計画の履歴に残る)。
    pub why: String,
    #[serde(default)]
    pub trigger: Option<PlanTriggerParam>,
    /// 元にする計画の ID(pln_…)。採用すると、その計画の中身が案の body になる。省略で元の無い案(採用で新しい計画になる)。
    #[serde(default)]
    pub base_plan_id: Option<String>,
    /// 計画の種類(元の計画が無いときは必須: song / part / melody)。
    #[serde(default)]
    pub kind: Option<String>,
    /// 案の計画の中身(省略で元の計画の中身のまま = 音だけの案)。
    #[serde(default)]
    pub body: Option<Value>,
    /// 案の音: 今の曲に当てると案の音になる編集の列(apply_commands と同じ書き方)。人が採用したときだけ曲に当たる。
    #[serde(default)]
    pub commands: Option<Vec<Value>>,
    /// どの問いへの案か(短い名前。例「サビのベース」)。同じ問いの別案には同じ名前を付ける(採用すると同じ問いの案だけ捨てる)。
    /// 1 つの問いへの案だけなら省略してよい
    #[serde(default)]
    pub group: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct GetDesignParams {
    /// 語彙(働き・段階・盛り上がりの型・計画の形)も返す(既定 true。2 回目からは false で短く)。
    #[serde(default)]
    pub vocab: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
pub struct SetSongPlanParams {
    /// 区間の並び(曲の頭から順に。区間のマーカーはこれで置き直す)。
    pub sections: Vec<SongPlanSection>,
    /// 最初の区間の小節(既定 1)。
    #[serde(default)]
    pub start_bar: Option<u32>,
}

#[derive(Deserialize, JsonSchema)]
pub struct TransformNotesParams {
    /// 対象クリップ ID(`clp_xxxxxx`)。
    pub clip_id: String,
    /// 変形: invert(反行。axis を中心に上下を反転)/ retrograde(逆行。範囲の中で時間を逆に)/
    /// transpose(音階の度数で移調。steps)/ sequence(反復進行。steps 度ずつずらして times 回、後ろへ写す)/
    /// stretch(範囲の頭を中心に位置と長さを factor 倍。2 = 拡大、0.5 = 縮小)。
    pub op: String,
    /// transpose / sequence の度数(音階の度数。1 = 2 度上、-2 = 3 度下、7 = 1 オクターブ)。
    #[serde(default)]
    pub steps: Option<i32>,
    /// sequence の回数(1〜16、既定 1)。
    #[serde(default)]
    pub times: Option<u32>,
    /// sequence で 1 回ごとに後ろへずらす量(拍)。省略で選んだ音の長さ(動機の長さ)。
    #[serde(default)]
    pub offset_beats: Option<f64>,
    /// invert の軸(MIDI 番号)。省略で最初の音。
    #[serde(default)]
    pub axis: Option<u8>,
    /// stretch の倍率(0.125〜8)。
    #[serde(default)]
    pub factor: Option<f64>,
    /// 音階: "C major" / "F# minor" / "D dorian" / "A miyako"(都節)など(名前は get_guide workflow)、または
    /// "chromatic"(半音で数える)。省略で曲から推定したキー。
    #[serde(default)]
    pub key: Option<String>,
    /// 対象ノート ID の配列。省略でクリップ内の全ノート。
    #[serde(default)]
    pub note_ids: Option<Vec<String>>,
}

/// "C major" / "D dorian" / "A miyako" → (主音のピッチクラス, 音階の名前)
fn parse_scale(s: &str) -> Result<(u8, &'static str), String> {
    use glaux_core::harmony;
    harmony::parse_scale(s).ok_or_else(|| {
        let names: Vec<&str> = harmony::SCALES.iter().map(|(n, _)| *n).collect();
        format!(
            "key は \"C major\" / \"D dorian\" の形で(got: {s})。音階: {}",
            names.join(" / ")
        )
    })
}

/// "C major" / "D dorian" / "Bb minor" / "chromatic" → 音階
fn parse_key(s: &str) -> Result<glaux_core::transform::Scale, String> {
    if s.trim().eq_ignore_ascii_case("chromatic") {
        return Ok(glaux_core::transform::Scale::chromatic());
    }
    let (tonic, mode) = parse_scale(s)?;
    Ok(glaux_core::transform::Scale::new(
        glaux_core::harmony::scale_pitch_classes(tonic, mode),
    ))
}

/// 推定したキーの (主音のピッチクラス, 音階の名前)
fn key_scale(k: glaux_core::chord::Key) -> (u8, &'static str) {
    (k.tonic, if k.minor { "minor" } else { "major" })
}

/// クリップの範囲の小節の頭(拍子に沿う)を引く関数を作る
fn bar_start_fn(project: &glaux_core::Project, end: u64) -> impl Fn(u64) -> u64 {
    let grid: Vec<u64> = glaux_core::arrange::bar_grid(project, end + 3840)
        .into_iter()
        .map(|(t, _)| t)
        .collect();
    move |t: u64| {
        let i = grid.partition_point(|&b| b <= t);
        grid.get(i.saturating_sub(1)).copied().unwrap_or(0)
    }
}

/// トラックがドラム(音程で楽器を分ける)か
fn is_drum_track(track: &glaux_core::Track) -> bool {
    track
        .device
        .as_ref()
        .is_some_and(|d| d.source.is_drum_kit())
}

/// つまみの一覧(JSON)から、path が一致するつまみの (最小, 最大) を探す
fn find_param_range(v: &Value, path: &str) -> Option<(f64, f64)> {
    match v {
        Value::Object(m) => {
            if m.get("path").and_then(Value::as_str) == Some(path) {
                let r = &m["range"];
                if let (Some(lo), Some(hi)) = (r["min"].as_f64(), r["max"].as_f64()) {
                    return Some((lo, hi));
                }
            }
            m.values().find_map(|x| find_param_range(x, path))
        }
        Value::Array(a) => a.iter().find_map(|x| find_param_range(x, path)),
        _ => None,
    }
}

#[derive(Deserialize, JsonSchema)]
pub struct GetGuideParams {
    /// トピック名(commands / workflow / revise など。ユーザーの定石は user:<名前>)。省略で一覧。
    #[serde(default)]
    pub topic: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct GetChangesParams {
    /// この履歴エントリ ID(`hst_xxxxxx`。apply_commands の entry_id など)より後の変更をまとめる。
    /// 省略で最新 20 件。
    #[serde(default)]
    pub since: Option<String>,
    /// 作者で絞り込む: "human" | "ai" | "system"。
    #[serde(default)]
    pub author: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct DuplicateClipsParams {
    /// 複製するクリップ ID(`clp_xxxxxx`)の配列。
    pub clip_ids: Vec<String>,
    /// 置く位置(tick)。複数なら最初のクリップがここに来て、互いの間隔は保つ。
    #[serde(default)]
    pub to_tick: Option<u64>,
    /// 元の位置からのずらし量(tick。3840 = 4/4 の 1 小節)。to_tick と両方省略すると、選んだ範囲の直後に続けて置く。
    #[serde(default)]
    pub offset_ticks: Option<i64>,
    /// 置くトラック ID。省略で元と同じトラック。
    #[serde(default)]
    pub track_id: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct BounceTrackParams {
    /// 音声にするトラック ID(`trk_xxxxxx`)。MIDI・音声トラック(バスは不可)。
    pub track_id: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct ResampleParams {
    /// 描き出すトラック ID(`trk_xxxxxx`)。MIDI・音声トラック(バスは不可)。
    pub track_id: String,
    /// 範囲の頭(tick)。省略時 0。ここがサンプルの頭になる
    #[serde(default)]
    pub start_tick: Option<u64>,
    /// 範囲の終わり(tick)。省略時は鳴り終わり(無音になる所)まで
    #[serde(default)]
    pub end_tick: Option<u64>,
    /// 置き先の MIDI トラック ID。省略時は元のトラックの直後に新しいトラックを作る
    #[serde(default)]
    pub target_track_id: Option<String>,
    /// サンプラーの root(この鍵盤で元の高さ・速さ)。省略時 60。元のフレーズの最初の音に合わせると弾き直しやすい
    #[serde(default)]
    pub root: Option<u8>,
    /// 音の頭で切ってスライスする数(1〜64。root から半音ずつ並ぶ)。省略時はスライスしない
    #[serde(default)]
    pub slices: Option<u32>,
    /// 元のトラックをミュートする。省略時 false(元も残す)
    #[serde(default)]
    pub mute_source: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
pub struct ExportMidiParams {
    /// 書き出すファイルの絶対パス(MIDI は .mid、譜面は .musicxml)。省略でプロジェクトの export/ に日時付きの名前
    #[serde(default)]
    pub path: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct BarsParams {
    /// 小節番号(1 始まり)。この小節の頭に挿入 / この小節から削除。
    pub bar: u32,
    /// 小節数。
    pub count: u32,
}

#[derive(Deserialize, JsonSchema)]
pub struct TransposeNotesParams {
    /// 対象クリップ ID(`clp_xxxxxx`)。
    pub clip_id: String,
    /// 移動量(半音単位)。正で上、負で下。12 で 1 オクターブ。
    pub semitones: i32,
    /// 対象ノート ID(`nt_xxxxxx`)の配列。省略でクリップ内の全ノート。
    #[serde(default)]
    pub note_ids: Option<Vec<String>>,
}

#[derive(Deserialize, JsonSchema)]
pub struct ShiftNotesParams {
    /// 対象クリップ ID(`clp_xxxxxx`)。
    pub clip_id: String,
    /// 移動量(tick)。正で後ろ、負で前。960 = 4 分音符、3840 = 4/4 の 1 小節。
    pub delta_ticks: i64,
    /// 対象ノート ID の配列。省略でクリップ内の全ノート。
    #[serde(default)]
    pub note_ids: Option<Vec<String>>,
    /// true で小節の中で回す(はみ出した音は同じ小節の頭へ。リフを 8 分ずらして裏から聞かせる、など)。
    #[serde(default)]
    pub wrap_in_bar: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
pub struct QuantizeNotesParams {
    /// 対象クリップ ID(`clp_xxxxxx`)。
    pub clip_id: String,
    /// グリッド間隔(tick)。240 = 1/16、480 = 1/8、960 = 1/4。
    pub grid_ticks: u64,
    /// 掛かり具合 0.0〜1.0(省略時 1.0 = 完全一致)。
    #[serde(default)]
    pub strength: Option<f64>,
    /// 対象ノート ID の配列。省略でクリップ内の全ノート。
    #[serde(default)]
    pub note_ids: Option<Vec<String>>,
}

#[derive(Deserialize, JsonSchema)]
pub struct SwingNotesParams {
    /// 対象クリップ ID。まとめて掛けるなら clip_ids。
    #[serde(default)]
    pub clip_id: Option<String>,
    /// 対象クリップ ID の配列(トラックをまたいでよい)。
    #[serde(default)]
    pub clip_ids: Option<Vec<String>>,
    /// 裏拍の単位(tick)。480 = 8 分(既定)、240 = 16 分。
    #[serde(default)]
    pub grid_ticks: Option<u64>,
    /// スウィング率 0.5〜0.8。0.5 = ストレート、0.58 ≈ 軽め、0.667 ≈ 3 連、0.75 = 付点。mode: jazz_tempo のときは省略できる。
    #[serde(default)]
    pub swing: Option<f64>,
    /// jazz_tempo: テンポから量を決める(遅い曲は 3 連、速い曲ほどまっすぐ)。
    #[serde(default)]
    pub mode: Option<String>,
    /// 掛かり具合 0.0〜1.0(省略時 1.0)。
    #[serde(default)]
    pub strength: Option<f64>,
    /// 対象ノート ID の配列(clip_id を 1 つ指定したときだけ)。省略でクリップ内の全ノート。
    #[serde(default)]
    pub note_ids: Option<Vec<String>>,
}

#[derive(Deserialize, JsonSchema)]
pub struct ScaleVelocityParams {
    /// 対象クリップ ID(`clp_xxxxxx`)。
    pub clip_id: String,
    /// 倍率。vel = round(vel * factor + offset)。省略時 1.0。
    #[serde(default)]
    pub factor: Option<f64>,
    /// 加算量。負で弱く。省略時 0。factor とどちらかは必ず指定する。
    #[serde(default)]
    pub offset: Option<f64>,
    /// 対象ノート ID の配列。省略でクリップ内の全ノート。
    #[serde(default)]
    pub note_ids: Option<Vec<String>>,
}

// ---- ヘルパー -----------------------------------------------------------

type ToolResult = Result<JsonText, String>;

/// apply_commands の Command JSON のうち、省略された新規 ID を振る。
/// 対象: ノート(add_notes / add_clip / add_track の中)・クリップ・トラック・エフェクト・split_clip の new_id。
/// 振った ID は `assigned` に `{command, kind, id}` で積む(同じ呼び出しの中で後から参照するものは、
/// 呼び出し側が自分で ID を付ける)
fn assign_missing_ids(cmd: &mut Value, index: usize, assigned: &mut Vec<Value>) {
    fn fill(obj: &mut Value, kind: &str, index: usize, assigned: &mut Vec<Value>) {
        let Some(map) = obj.as_object_mut() else {
            return;
        };
        if map.get("id").is_some_and(|v| !v.is_null()) {
            return;
        }
        let id = match kind {
            "note" => glaux_core::NoteId::new().to_string(),
            "clip" => glaux_core::ClipId::new().to_string(),
            "track" => glaux_core::TrackId::new().to_string(),
            _ => glaux_core::FxId::new().to_string(),
        };
        map.insert("id".into(), json!(id));
        // ノートは数が多いので返さない(get_project で見られる)
        if kind != "note" {
            assigned.push(json!({ "command": index, "kind": kind, "id": id }));
        }
    }
    fn clip(c: &mut Value, index: usize, assigned: &mut Vec<Value>) {
        fill(c, "clip", index, assigned);
        if let Some(notes) = c.get_mut("notes").and_then(Value::as_array_mut) {
            for n in notes {
                fill(n, "note", index, assigned);
            }
        }
    }
    match cmd.get("op").and_then(Value::as_str) {
        Some("add_notes") => {
            if let Some(notes) = cmd.get_mut("notes").and_then(Value::as_array_mut) {
                for n in notes {
                    fill(n, "note", index, assigned);
                }
            }
        }
        Some("add_clip") => {
            if let Some(c) = cmd.get_mut("clip") {
                clip(c, index, assigned);
            }
        }
        Some("add_track") => {
            if let Some(t) = cmd.get_mut("track") {
                fill(t, "track", index, assigned);
                if let Some(clips) = t.get_mut("clips").and_then(Value::as_array_mut) {
                    for c in clips {
                        clip(c, index, assigned);
                    }
                }
            }
        }
        Some("add_effect") | Some("add_master_effect") => {
            if let Some(e) = cmd.get_mut("effect") {
                fill(e, "effect", index, assigned);
            }
        }
        Some("split_clip") => {
            if cmd.get("new_id").is_none_or(Value::is_null) {
                let id = glaux_core::ClipId::new().to_string();
                cmd["new_id"] = json!(id);
                assigned.push(json!({ "command": index, "kind": "clip", "id": id }));
            }
        }
        Some("batch") => {
            if let Some(cmds) = cmd.get_mut("commands").and_then(Value::as_array_mut) {
                for c in cmds {
                    assign_missing_ids(c, index, assigned);
                }
            }
        }
        _ => {}
    }
}

/// ノートを配列 `[id, pos, dur, pitch, vel]` にする(奏法などがあれば 6 番目にまとめる)
pub(crate) fn compact_note(n: &Value) -> Value {
    let mut a = vec![
        n["id"].clone(),
        n["pos"].clone(),
        n["dur"].clone(),
        n["pitch"].clone(),
        n["vel"].clone(),
    ];
    let mut extra = serde_json::Map::new();
    for key in [
        "articulation",
        "pitch_curve",
        "glide_ms",
        "vibrato",
        "volume_curve",
        "brightness_curve",
        "condition",
    ] {
        match n.get(key) {
            None | Some(Value::Null) => {}
            Some(Value::String(s)) if key == "articulation" && s == "normal" => {}
            Some(Value::Array(x)) if x.is_empty() => {}
            Some(x) => {
                extra.insert(key.to_owned(), x.clone());
            }
        }
    }
    if !extra.is_empty() {
        a.push(Value::Object(extra));
    }
    Value::Array(a)
}

/// get_history で limit も since も無いときに返す件数
const DEFAULT_HISTORY_LIMIT: usize = 50;

/// ツールの結果の JSON。text の内容だけで返す。
/// rmcp の `Json` は同じ JSON を text と structuredContent の両方に入れるので、通信量と
/// クライアント(AI)が受け取る量が 2 倍になる(ノート 1 万の get_project で 1.36MB)
pub struct JsonText(pub Value);

impl rmcp::handler::server::tool::IntoCallToolResult for JsonText {
    fn into_call_tool_result(self) -> Result<rmcp::model::CallToolResponse, rmcp::ErrorData> {
        Ok(
            rmcp::model::CallToolResult::success(vec![rmcp::model::ContentBlock::text(
                self.0.to_string(),
            )])
            .into(),
        )
    }
}

/// CLAP プラグインの持ち主(音源のトラック ID か、エフェクト ID のどちらか)。
fn plugin_owner(
    track_id: Option<&str>,
    fx_id: Option<&str>,
) -> Result<glaux_engine::plugins::PluginOwner, String> {
    use glaux_engine::plugins::PluginOwner;
    match (fx_id, track_id) {
        (Some(f), _) => Ok(PluginOwner::Effect(
            glaux_core::FxId::parse(f).map_err(|e| e.to_string())?,
        )),
        (None, Some(t)) => Ok(PluginOwner::Track(
            glaux_core::TrackId::parse(t).map_err(|e| e.to_string())?,
        )),
        (None, None) => Err("track_id か fx_id を指定してください".to_owned()),
    }
}

type AppliedGenre = Option<(
    &'static glaux_engine::genre::GenreProfile,
    glaux_engine::genre::GenreSource,
)>;

/// 点検に使ったジャンルの目安。source は、引数(argument)・計画のジャンル(plan)・計画の雰囲気(mood)・
/// どれも無くてジャンルによらない従来の基準(default)
fn genre_json(genre: AppliedGenre) -> Value {
    match genre {
        Some((g, source)) => json!({
            "name": g.name,
            "label": g.label,
            "source": source,
            "expectations": g,
        }),
        None => json!({ "name": "general", "label": "共通の基準", "source": "default" }),
    }
}

fn mutated_json(m: &Mutated) -> Value {
    let mut v = json!({
        "changes": m.changes,
        "project_version": m.project_version,
    });
    if let Some(err) = &m.save_error {
        v["save_error"] = json!(err);
    }
    if let Some(a) = &m.aftercare {
        v["aftercare"] = a.clone();
    }
    if !m.locks.is_empty() {
        // 固定の音(人が「変えない」とした音)を守るために外した編集
        v["kept_locked"] = json!(m.locks);
    }
    v
}

/// アクター往復の二重 Result(チャネル断 / CoreError)を平らにする。
fn flatten<T>(r: Result<Result<T, glaux_core::CoreError>, String>) -> Result<T, String> {
    r.and_then(|inner| inner.map_err(|e| e.to_string()))
}

/// `ParamRange` からデフォルト値を JSON で取り出す。
fn range_default(range: &glaux_core::ParamRange) -> Value {
    use glaux_core::ParamRange as R;
    match range {
        R::Float { default, .. } => json!(default),
        R::Int { default, .. } => json!(default),
        R::Bool { default } => json!(default),
        R::Enum { default, .. } => json!(default),
    }
}

/// トラックの音源・エフェクトの「spec + 現在値 + path」ビュー。
/// CLAP の音源のつまみを一覧に載せる数の既定の上限
const CLAP_PARAM_LIMIT: usize = 80;

/// CLAP エフェクトのつまみを一覧に載せる数の上限(多いものは list_params の filter で探す)
const CLAP_EFFECT_PARAM_LIMIT: usize = 64;

/// MCP の `list_params`(track_id 指定)とアプリの音作りビューが共用する。
/// エフェクトチェーンの spec + 現在値 + path(トラック・マスター共用)。
/// エフェクトの一覧(つまみ込み)。`fx_links` はトラック(マスター)のつながりの表(無ければ並び順の直列)。
/// 各エフェクトに `sounding`(入力から出口まで線でたどれて鳴るか)を付ける
pub fn effects_json(
    effects: &[glaux_core::Effect],
    fx_links: Option<&[glaux_core::FxLink]>,
) -> Vec<Value> {
    effects_json_with(effects, fx_links, &PluginParamView::default())
}

/// [`effects_json`] の、プラグインのつまみの見せ方を選べる版
fn effects_json_with(
    effects: &[glaux_core::Effect],
    fx_links: Option<&[glaux_core::FxLink]>,
    view: &PluginParamView,
) -> Vec<Value> {
    let valid = fx_links.filter(|l| glaux_core::model::routing::validate_links(effects, l).is_ok());
    let on = glaux_core::model::routing::sounding(&glaux_core::model::routing::effective_links(
        effects, valid,
    ));
    effects
        .iter()
        .map(|e| {
            let mut v = effect_json(e, view);
            v["sounding"] = json!(on.contains(&e.id));
            // 表示名・外してあるか・メモ・ノード表示での位置
            let ui = &e.ui;
            if let Some(l) = &ui.label {
                v["label"] = json!(l);
            }
            // つながりの表があるときは parked を使わない(つながっているかは sounding と fx_links で分かる)
            if ui.parked && fx_links.is_none() {
                v["parked"] = json!(true);
            }
            if let Some(n) = &ui.note {
                v["note"] = json!(n);
            }
            if let Some(p) = ui.pos {
                v["pos"] = json!(p);
            }
            v
        })
        .collect()
}

fn effect_json(e: &glaux_core::Effect, view: &PluginParamView) -> Value {
    // CLAP エフェクト: プラグインが公開しているつまみ(fx/<id>/clap:<param id>)
    if let glaux_core::PluginSource::Clap { plugin_id, state } = &e.source {
        let list = clap_params_json(
            PluginSite {
                owner: &glaux_engine::plugins::PluginOwner::Effect(e.id.clone()),
                plugin_id,
                state: state.as_deref(),
            },
            &e.params,
            view,
            view.effect_limit.unwrap_or(CLAP_EFFECT_PARAM_LIMIT),
            &format!("fx/{}/", e.id),
        );
        let info = glaux_engine::plugins::find(plugin_id);
        // 外部サイドチェインの入力があるか(読み込めなければ null)と、今のキーのトラック
        let has_sidechain = glaux_engine::plugins::has_sidechain(plugin_id);
        let mut v = json!({
            "id": e.id,
            "name": "clap",
            "plugin_id": plugin_id,
            "plugin_name": info.as_ref().map(|i| i.name.clone()),
            "missing": info.is_none(),
            "bypass": e.bypass,
            "params": list.params,
            "param_total": list.total,
            "modules": list.modules,
            "has_sidechain": has_sidechain,
            "sidechain_source": e.sidechain_source(),
        });
        if has_sidechain == Some(true) {
            v["sidechain_path"] = json!(format!("fx/{}/source", e.id));
        }
        return v;
    }
    let name = match &e.source {
        glaux_core::PluginSource::Builtin { name } => name.clone(),
        other => format!("{other:?}"),
    };
    let fx_params: Vec<Value> = glaux_dsp::effect_params_spec(&name)
        .map(|specs| {
            specs
                .iter()
                .map(|spec| {
                    let current = e
                        .params
                        .get(spec.name)
                        .map(|v| serde_json::to_value(v).unwrap_or(Value::Null))
                        .unwrap_or_else(|| range_default(&spec.range));
                    // アンプの cab は、選べるようになる前のオン・オフを今の名前で見せる
                    let current = if name == "amp" && spec.name == "cab" {
                        json!(glaux_dsp::amp_cab_name(e.params.get("cab")))
                    } else {
                        current
                    };
                    let mut v = serde_json::to_value(spec).expect("ParamSpec serializes");
                    v["path"] = json!(format!("fx/{}/{}", e.id, spec.name));
                    v["current"] = current;
                    v
                })
                .collect()
        })
        .unwrap_or_default();
    json!({
        "id": e.id,
        "name": name,
        "bypass": e.bypass,
        "params": fx_params,
    })
}

pub fn track_params_json(track: &glaux_core::Track) -> Result<Value, String> {
    let view = PluginParamView {
        limit: Some(usize::MAX),
        ..Default::default()
    };
    track_params_json_with(track, &view)
}

/// プラグインのつまみの見せ方
#[derive(Default)]
struct PluginParamView {
    /// 名前・所属の部分一致(大文字小文字を区別しない)
    filter: Option<String>,
    /// 載せる数の上限(省略で音源は [`CLAP_PARAM_LIMIT`]、エフェクトは [`CLAP_EFFECT_PARAM_LIMIT`])
    limit: Option<usize>,
    effect_limit: Option<usize>,
    labels: Labels,
}

/// 選択肢・目盛りを付けるか
#[derive(Default, Clone, Copy, PartialEq)]
enum Labels {
    /// 付けない(画面。プラグインに聞くので時間がかかることがある)
    #[default]
    Off,
    /// 絞り込んだとき・少ないときだけ付ける
    Auto,
    On,
}

/// 絞り込みが無くても選択肢・目盛りを付ける、つまみの数の上限
const LABELS_AUTO_MAX: usize = 30;

/// [`clap_params_json`] の結果
#[derive(Default)]
struct PluginParamList {
    params: Vec<Value>,
    /// 絞り込みに当てはまった数
    total: usize,
    /// 所属ごとの数(絞り込む前の全体)
    modules: Vec<Value>,
}

/// つまみの所属(前後の `/` を除く)
fn param_module(p: &glaux_clap::ParamInfo) -> &str {
    p.module.trim_matches('/')
}

/// つまみの値の取り方。`int` は整数の値だけを取るもの。段があっても整数でないもの(VST3 は 0〜1 を等分した値)は
/// `float` に `step_count` を付ける(`int` にすると、間の段を選べない)
fn param_range_json(p: &glaux_clap::ParamInfo) -> Value {
    let whole = p
        .steps()
        .is_some_and(|n| p.min.fract() == 0.0 && (p.max - p.min - f64::from(n)).abs() <= 1e-6);
    let mut v = json!({
        "kind": if whole { "int" } else { "float" },
        "min": p.min,
        "max": p.max,
        "default": p.default,
    });
    if let Some(n) = p.steps() {
        v["step_count"] = json!(n);
    }
    v
}

/// (値, 表示)の並びを JSON に
fn labels_json(list: &[(f64, String)], digits: Option<i32>) -> Value {
    let round = |v: f64| match digits {
        Some(d) => (v * 10f64.powi(d)).round() / 10f64.powi(d),
        None => v,
    };
    json!(list
        .iter()
        .map(|(v, t)| json!([round(*v), t]))
        .collect::<Vec<_>>())
}

/// CLAP プラグインのパラメータ一覧。
/// 値は「プロジェクトの上書き値 → プラグインの今の値 → 既定値」の順に採る
/// `path_prefix` はパスの頭(音源なら `device/`、エフェクトなら `fx/<id>/`)。
fn clap_params_json(
    site: PluginSite,
    overrides: &glaux_core::ParamMap,
    view: &PluginParamView,
    limit: usize,
    path_prefix: &str,
) -> PluginParamList {
    use glaux_engine::plugins::{self, ParamLabels};
    let Some(infos) = plugins::param_infos(site.plugin_id) else {
        return PluginParamList::default();
    };
    let live = plugins::live_values(site.owner).unwrap_or_default();
    let needle = view.filter.as_ref().map(|f| f.to_lowercase());
    let display_name = |p: &glaux_clap::ParamInfo| match param_module(p) {
        "" => p.name.clone(),
        m => format!("{m} / {}", p.name),
    };
    let public = || infos.iter().filter(|p| plugins::is_public_param(p));
    let mut modules: Vec<(&str, usize)> = Vec::new();
    for p in public() {
        let m = param_module(p);
        match modules.iter_mut().find(|(name, _)| *name == m) {
            Some((_, n)) => *n += 1,
            None => modules.push((m, 1)),
        }
    }
    let matched: Vec<&glaux_clap::ParamInfo> = public()
        .filter(|p| {
            needle.as_ref().is_none_or(|n| {
                p.module.to_lowercase().contains(n) || display_name(p).to_lowercase().contains(n)
            })
        })
        .collect();
    let total = matched.len();
    let shown: Vec<&glaux_clap::ParamInfo> = matched.into_iter().take(limit).collect();

    let overridden = |p: &glaux_clap::ParamInfo| match overrides.get(&plugins::param_key(p.id)) {
        Some(glaux_core::ParamValue::Float(v)) => Some(*v),
        Some(glaux_core::ParamValue::Int(v)) => Some(*v as f64),
        _ => None,
    };
    let arrived = |v: f64, lv: f64| (v - lv).abs() <= 1e-6 * (1.0 + v.abs());
    // 上書き値がまだプラグインに届いていない(届いたことが表に載っていない)つまみは、表示だけ聞く
    let waiting: Vec<(u32, f64)> = shown
        .iter()
        .filter_map(|p| {
            let v = overridden(p)?;
            (!live.get(&p.id).is_some_and(|(lv, _)| arrived(v, *lv))).then_some((p.id, v))
        })
        .collect();
    let waiting_texts: std::collections::HashMap<u32, String> = waiting
        .iter()
        .zip(plugins::live_param_texts(site, &waiting))
        .filter_map(|((id, _), t)| Some((*id, t?)))
        .collect();
    let with_labels = match view.labels {
        Labels::Off => false,
        Labels::On => true,
        Labels::Auto => needle.is_some() || shown.len() <= LABELS_AUTO_MAX,
    };
    let labels = if with_labels {
        let ids: Vec<u32> = shown.iter().map(|p| p.id).collect();
        plugins::param_labels(site, &ids).unwrap_or_else(|e| {
            tracing::warn!("つまみの選択肢・目盛りを読めません: {e}");
            vec![]
        })
    } else {
        vec![]
    };

    let params = shown
        .into_iter()
        .enumerate()
        .map(|(i, p)| {
            let key = glaux_engine::plugins::param_key(p.id);
            let (current, text) = match (overridden(p), live.get(&p.id)) {
                // 上書き値がプラグインに届いていれば、プラグインの表示文字列も返す
                (Some(v), Some((lv, t))) if arrived(v, *lv) => (v, Some(t.clone())),
                (Some(v), _) => (v, waiting_texts.get(&p.id).cloned()),
                (None, Some((lv, t))) => (*lv, Some(t.clone())),
                (None, None) => (p.default, None),
            };
            let mut v = json!({
                "name": key,
                "path": format!("{path_prefix}{key}"),
                "display_name": display_name(p),
                "unit": "",
                "range": param_range_json(p),
                "current": current,
                "current_text": text,
                "description": "CLAP プラグインのパラメータ(値はプラグイン固有の単位。current_text が画面上の表示)",
            });
            match labels.get(i) {
                // 選べる値は、そのまま送り返せるよう丸めない
                Some(ParamLabels::Choices(c)) if !c.is_empty() => v["choices"] = labels_json(c, None),
                Some(ParamLabels::Scale(s)) if !s.is_empty() => v["scale"] = labels_json(s, Some(6)),
                _ => {}
            }
            v
        })
        .collect();
    PluginParamList {
        params,
        total,
        modules: modules
            .into_iter()
            .map(|(name, count)| json!({ "name": name, "count": count }))
            .collect(),
    }
}

/// [`track_params_json`] の、プラグインのつまみの見せ方を選べる版。
fn track_params_json_with(
    track: &glaux_core::Track,
    view: &PluginParamView,
) -> Result<Value, String> {
    // CLAP プラグイン: つまみはプラグインが公開するパラメータ。エフェクトは Glaux 側
    if let Some(d) = &track.device {
        if let glaux_core::PluginSource::Clap { plugin_id, state } = &d.source {
            let list = clap_params_json(
                PluginSite {
                    owner: &glaux_engine::plugins::PluginOwner::Track(track.id.clone()),
                    plugin_id,
                    state: state.as_deref(),
                },
                &d.params,
                view,
                view.limit.unwrap_or(CLAP_PARAM_LIMIT),
                "device/",
            );
            return Ok(json!({
                "device": {
                    "name": "clap",
                    "plugin_id": plugin_id,
                    "is_default_fallback": false,
                    "note": "CLAP プラグインのつまみは set_param {track, path: \"device/clap:<id>\", value}で動かせ(値はプラグインの単位の数か、\
                             画面の表示の文字 \"200 Hz\"・\"Comb+\")、set_automation_points の target にも使える(値は数)。\
                             所属は modules。数が多いので filter で絞り込むこと(choices・scale も付く)",
                },
                "params": list.params,
                "params_total": list.total,
                "modules": list.modules,
                // ビブラート・ベンドは 1 音ごとの音程変化として送る(CLAP のノート表現に対応したプラグインのみ)
                "articulations": glaux_dsp::articulations_for("clap"),
                "effects": effects_json_with(&track.effects, track.fx_links.as_deref(), view),
                "fx_links": track.fx_links,
            }));
        }
    }
    let (device_name, device_params, is_default) = match &track.device {
        Some(d) => match &d.source {
            glaux_core::PluginSource::Builtin { name } => (name.clone(), d.params.clone(), false),
            glaux_core::PluginSource::Sampler { .. } => {
                ("sampler".to_owned(), d.params.clone(), false)
            }
            glaux_core::PluginSource::Sf2 { .. } | glaux_core::PluginSource::Sfz { .. } => {
                ("sf2".to_owned(), d.params.clone(), false)
            }
            other => return Err(format!("このトラックのデバイスは対応外です({other:?})")),
        },
        None => (
            glaux_dsp::DEFAULT_INSTRUMENT.to_owned(),
            Default::default(),
            true,
        ),
    };
    let specs = glaux_dsp::instrument_params(&device_name)
        .ok_or_else(|| format!("未知の内蔵デバイス: {device_name}"))?;

    let param_list: Vec<Value> = specs
        .iter()
        .map(|spec| {
            let current = device_params
                .get(spec.name)
                .map(|v| serde_json::to_value(v).unwrap_or(Value::Null))
                .unwrap_or_else(|| range_default(&spec.range));
            let mut v = serde_json::to_value(spec).expect("ParamSpec serializes");
            v["path"] = json!(format!("device/{}", spec.name));
            v["current"] = current;
            v
        })
        .collect();

    // エフェクトチェーン(spec + current)
    let effects_list = effects_json_with(&track.effects, track.fx_links.as_deref(), view);

    Ok(json!({
        "device": {
            "name": device_name,
            // true なら device 未設定でデフォルト音源が鳴っている状態
            "is_default_fallback": is_default,
        },
        "params": param_list,
        // この楽器で効く奏法(Note.articulation)。載っていないものは no-op
        "articulations": glaux_dsp::articulations_for(&device_name),
        "effects": effects_list,
        "fx_links": track.fx_links,
    }))
}

/// AI が書いた編集の列を読んだもの([`GlauxServer::parse_commands`])
#[derive(Default)]
struct Parsed {
    commands: Vec<Command>,
    /// サーバーが振った ID
    assigned: Vec<Value>,
    /// 画面の表示の文字から値に直した、プラグインのつまみ
    resolved: Vec<crate::plugin_text::Touched>,
}

impl GlauxServer {
    pub fn new(handle: SessionHandle) -> Self {
        GlauxServer {
            handle,
            tool_router: Self::tool_router(),
            chat_model: ChatModel::default(),
            inventory: None,
        }
    }

    /// recommend_sound が選ぶ素材を決めておく(試験や、素材を絞った環境で使う)
    pub fn with_inventory(mut self, inventory: crate::recommend::inventory::Inventory) -> Self {
        self.inventory = Some(std::sync::Arc::new(inventory));
        self
    }

    /// AI が書いた編集の列(JSON)を Command にする(簡潔なノートの書き方の展開・省略した ID の割り当て・
    /// 新しいトラックの初期値・省略表示した CLAP の状態の復元・プラグインのつまみの表示を値に直す)。
    /// apply_commands と propose_design で共通
    async fn parse_commands(&self, values: Vec<Value>) -> Result<Parsed, String> {
        let mut commands = Vec::with_capacity(values.len());
        let mut current: Option<glaux_core::Project> = None;
        let mut assigned: Vec<Value> = Vec::new();
        let mut clip_starts = std::collections::HashMap::new();
        for (i, mut value) in values.into_iter().enumerate() {
            // 簡潔なノートの書き方("5:1 1/8 E4 v96")を、クリップの頭からの tick のノートに直す
            if crate::compact::has_compact(&value) {
                if current.is_none() {
                    current = Some(self.handle.get_project().await?.0);
                }
                if let Some(project) = current.as_ref() {
                    crate::compact::expand_command(&mut value, project, &mut clip_starts)
                        .map_err(|e| format!("commands[{i}]: {e}"))?;
                }
            }
            crate::compact::remember_starts(&value, &mut clip_starts);
            // 新しいトラックの減算・ウェーブテーブルは「生きた音」寄りの初期値で始める(指定があればそちら)
            lively_new_tracks(&mut value);
            // 省略された ID はここで振る(コマンドは決定的なので、apply ではなく作る側 = MCP 層で)
            assign_missing_ids(&mut value, i, &mut assigned);
            let mut cmd: Command = serde_json::from_value(value)
                .map_err(|e| format!("commands[{i}] を Command として解釈できません: {e}"))?;
            // get_project で省略表示した CLAP の状態をそのまま送ってきたら、今の状態に戻す
            if let Command::SetDevice {
                track,
                device:
                    Some(glaux_core::Device {
                        source: glaux_core::PluginSource::Clap { plugin_id, state },
                        ..
                    }),
            } = &mut cmd
            {
                if state
                    .as_deref()
                    .is_some_and(|s| s.starts_with(ELIDED_CLAP_STATE))
                {
                    if current.is_none() {
                        current = Some(self.handle.get_project().await?.0);
                    }
                    *state = current
                        .as_ref()
                        .and_then(|p| p.track(track))
                        .and_then(|t| t.device.as_ref())
                        .and_then(|d| match &d.source {
                            glaux_core::PluginSource::Clap {
                                plugin_id: cur_id,
                                state,
                            } if cur_id == plugin_id => state.clone(),
                            _ => None,
                        });
                }
            }
            // エフェクトの状態も同様(同じ ID のエフェクトの今の状態。無ければ既定の状態)
            let fx_state = match &mut cmd {
                Command::AddEffect { effect, .. } | Command::AddMasterEffect { effect, .. } => {
                    match &mut effect.source {
                        glaux_core::PluginSource::Clap { state, .. } => {
                            Some((effect.id.clone(), state))
                        }
                        _ => None,
                    }
                }
                Command::SetEffectState { id, state } => Some((id.clone(), state)),
                _ => None,
            };
            if let Some((id, state)) = fx_state {
                if state
                    .as_deref()
                    .is_some_and(|s| s.starts_with(ELIDED_CLAP_STATE))
                {
                    if current.is_none() {
                        current = Some(self.handle.get_project().await?.0);
                    }
                    *state = current.as_ref().and_then(|p| {
                        p.tracks
                            .iter()
                            .flat_map(|t| t.effects.iter())
                            .chain(p.master.effects.iter())
                            .find(|e| e.id == id)
                            .and_then(|e| match &e.source {
                                glaux_core::PluginSource::Clap { state, .. } => state.clone(),
                                _ => None,
                            })
                    });
                }
            }
            commands.push(cmd);
        }
        let mut resolved = Vec::new();
        if commands.iter().any(crate::plugin_text::has_text) {
            let project = match current {
                Some(p) => p,
                None => self.handle.get_project().await?.0,
            };
            // プラグインに聞く(初めてなら読み込む)ので別スレッドで
            (commands, resolved) =
                tokio::task::spawn_blocking(move || crate::plugin_text::resolve(commands, project))
                    .await
                    .map_err(|e| e.to_string())??;
        }
        Ok(Parsed {
            commands,
            assigned,
            resolved,
        })
    }

    /// 接続中クライアントの名前から `Author::Ai` を作る。
    /// アプリのチャットの AI のモデル名を共有する(アプリ内 MCP サーバーを作るときに渡す)
    pub fn with_chat_model(mut self, chat_model: ChatModel) -> Self {
        self.chat_model = chat_model;
        self
    }

    /// 履歴の作者。アプリのチャットから起動した AI(接続先の URL に [`CHAT_QUERY`] が付く)なら
    /// そのモデル名、それ以外は接続元の名前(claude-code など)
    /// 点検に使うジャンルの目安。引数 → 曲の計画のジャンル → 計画の雰囲気の順に決める。手がかりが無ければ None
    async fn genre_for(&self, arg: Option<&str>) -> Result<AppliedGenre, String> {
        use glaux_engine::genre;
        if let Some(g) = arg.filter(|g| !g.trim().is_empty()) {
            return match genre::profile(g) {
                Some(p) => Ok(Some((p, genre::GenreSource::Argument))),
                None => Err(format!(
                    "genre は {} のどれか(got: {g})",
                    genre::names().join(" / ")
                )),
            };
        }
        let plans = self.handle.get_plans().await?;
        Ok(glaux_core::plan::current_song_plan(plans.doc())
            .and_then(|(_, s)| genre::infer(s.genre.as_deref(), &s.mood)))
    }

    /// set_character のつまみ `keys` を実測で作る。空間を動かせるものが無ければ、リバーブを `work` に足して測り直す。
    /// 戻り値は (作れたもの, 作れなかったキー, 足したリバーブ)
    async fn calibrate_knobs(
        &self,
        project: &std::sync::Arc<glaux_core::Project>,
        work: &mut glaux_core::Track,
        keys: &[&'static str],
    ) -> Result<
        (
            Vec<glaux_engine::shaping::AxisMacro>,
            Vec<&'static str>,
            Option<glaux_core::Effect>,
        ),
        String,
    > {
        let dir = self.handle.project_dir().await?;
        let (project, track, keys) = (project.clone(), work.clone(), keys.to_vec());
        // プラグインは作ったスレッドから動かせないので、測る間は 1 つのスレッドで
        let (macros, missing, reverb) = tokio::task::spawn_blocking(move || {
            let dir = std::path::Path::new(&dir);
            crate::shape_sound::calibrate_with_space(&project, &track, dir, &keys)
        })
        .await
        .map_err(|e| e.to_string())??;
        work.effects.extend(reverb.clone());
        Ok((macros, missing.iter().map(|a| a.key()).collect(), reverb))
    }

    /// 編集を適用し、ノートが変わったら編集の後の確認(glaux_core::aftercare)を応答に付ける。
    /// 変わったクリップの周りだけを、ノートの上で調べる(音は描き出さない)
    async fn apply_checked(
        &self,
        command: Command,
        author: Author,
        label: String,
    ) -> Result<(EntryId, Mutated), String> {
        let before = self.handle.get_project_shared().await.ok().map(|(p, _)| p);
        let (id, mut m) = flatten(self.handle.apply(command, author, label).await)?;
        let touches_notes = m.changes.iter().any(|c| {
            matches!(
                c,
                glaux_core::Change::NotesChanged { .. } | glaux_core::Change::ClipsChanged { .. }
            )
        });
        if let (true, Some(before)) = (touches_notes, before) {
            if let Ok((after, _)) = self.handle.get_project_shared().await {
                let mut clips: Vec<glaux_core::ClipId> = Vec::new();
                for c in &m.changes {
                    match c {
                        glaux_core::Change::NotesChanged { clip } => clips.push(clip.clone()),
                        glaux_core::Change::ClipsChanged { track } => {
                            for p in [&before, &after] {
                                if let Some(t) = p.track(track) {
                                    clips.extend(t.clips.iter().map(|c| c.id.clone()));
                                }
                            }
                        }
                        _ => {}
                    }
                }
                let a = tokio::task::spawn_blocking(move || {
                    glaux_core::aftercare::check(&before, &after, Some(&clips))
                })
                .await
                .map_err(|e| e.to_string())?;
                if !a.is_empty() {
                    m.aftercare = serde_json::to_value(&a).ok();
                }
            }
        }
        Ok((id, m))
    }

    /// 作り直し(クリップの差し替え)で、人が手で直した小節を残す(`overwrite` なら残さない)。残した所を返す
    async fn protect_remake(
        &self,
        command: Command,
        overwrite: bool,
    ) -> Result<(Command, Vec<glaux_core::made::Protected>), String> {
        if overwrite {
            return Ok((command, vec![]));
        }
        let (project, _) = self.handle.get_project_shared().await?;
        Ok(glaux_core::made::protect_edits(&project, command))
    }

    fn author(&self, ctx: &RequestContext<RoleServer>) -> Author {
        let from_chat = ctx
            .extensions
            .get::<http::request::Parts>()
            .and_then(|p| p.uri.query())
            .is_some_and(|q| q.split('&').any(|kv| kv == CHAT_QUERY));
        if from_chat {
            if let Some(model) = self.chat_model.read().ok().and_then(|m| m.clone()) {
                return Author::Ai { model };
            }
        }
        let model = ctx
            .peer
            .peer_info()
            .map(|info| info.client_info.name.clone())
            .unwrap_or_else(|| "unknown".to_owned());
        Author::Ai { model }
    }

    /// 便利ツール共通: MIDI クリップの現在のノート(と選択部分集合)を読む。
    async fn load_notes(
        &self,
        clip_id: &str,
        note_ids: &Option<Vec<String>>,
    ) -> Result<
        (
            glaux_core::ClipId,
            glaux_core::Tick,
            Vec<glaux_core::Note>,
            usize,
        ),
        String,
    > {
        let id = glaux_core::ClipId::parse(clip_id).map_err(|e| e.to_string())?;
        let (project, version) = self.handle.get_project_shared().await?;
        let (_track, clip) = project
            .clip(&id)
            .ok_or_else(|| format!("clip not found: {id}"))?;
        let notes = clip
            .notes()
            .ok_or_else(|| format!("clip {id} は MIDI クリップではありません"))?;
        let selected: Vec<glaux_core::Note> = match note_ids {
            None => notes.to_vec(),
            Some(list) => {
                let mut out = Vec::with_capacity(list.len());
                let mut seen = std::collections::HashSet::new();
                for s in list {
                    let nid = glaux_core::NoteId::parse(s).map_err(|e| e.to_string())?;
                    if !seen.insert(nid.clone()) {
                        continue; // 重複指定は無視
                    }
                    let n = notes
                        .iter()
                        .find(|n| n.id == nid)
                        .ok_or_else(|| format!("note not found in clip {id}: {s}"))?;
                    out.push(n.clone());
                }
                out
            }
        };
        Ok((id, clip.length, selected, version))
    }

    /// 便利ツール共通: 変更を UpdateNotes 1 コマンドとして適用する。
    /// 変更が空(全部が実質 no-op)なら履歴を汚さず changed: 0 を返す。
    async fn apply_note_changes(
        &self,
        clip: glaux_core::ClipId,
        changes: Vec<glaux_core::NoteChange>,
        clamped: usize,
        label: String,
        version: usize,
        ctx: &RequestContext<RoleServer>,
    ) -> ToolResult {
        if changes.is_empty() {
            return Ok(JsonText(json!({
                "project_version": version,
                "changed": 0,
                "note": "対象ノートはすべて変更不要でした",
            })));
        }
        let changed = changes.len();
        let command = Command::UpdateNotes { clip, changes };
        let author = self.author(ctx);
        let (entry_id, m) = self.apply_checked(command, author, label).await?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        v["changed"] = json!(changed);
        if clamped > 0 {
            // 端に当たって値を丸めたことを AI に知らせる(意図とずれている可能性)
            v["clamped"] = json!(clamped);
        }
        Ok(JsonText(v))
    }
}

/// 作り直しで手直しを残したときの説明(応答の protected_note)
const PROTECTED_NOTE: &str =
    "protected の小節は人が手で直した所なので、作り直さずに残した(測った値は残す前の見積もり)。\
    人に「残した」と伝え、作り直してよいと言われたときだけ overwrite_edits: true でもう一度呼ぶ";

/// get_project で CLAP プラグインの状態を省略したときの表示(apply_commands で元に戻す目印)
pub(crate) const ELIDED_CLAP_STATE: &str = "(省略: CLAP プラグインの状態 ";

#[tool_router]
impl GlauxServer {
    #[tool(
        description = "プロジェクト(トラック・クリップ・パラメータ・テンポ)を JSON で取得する。ノートが多いと巨大になるので、まず \
        include_notes: false で構造を把握し、必要なクリップ(clip_ids)や範囲(start_tick / end_tick)だけを \
        note_format: \"compact\" で読む。返り値の project_version は編集・undo・redo のたびに増える版数。\
        最後に見た値より大きければ、その間に誰かが変更している。"
    )]
    async fn get_project(&self, params: Parameters<GetProjectParams>) -> ToolResult {
        let _activity = self.handle.begin_activity("get_project");
        let p = params.0;
        let (shared, version) = self.handle.get_project_shared().await?;
        // JSON にする処理は大きな曲では重いので、ほかの要求を止めないよう包む
        cpu_bound(move || crate::project_view::project_view(&shared, version, &p).map(JsonText))
    }

    #[tool(
        description = "コマンドを適用してプロジェクトを編集する(基本の編集手段)。commands に Command JSON({\"op\": ...})を並べる。\
        複数渡すと 1 つの Batch になり、1 回の undo で戻る。失敗すると何も変わらず、\
        どのコマンドで失敗したかがエラーに入る(batch failed at command #N)。新規 ID(trk_ / clp_ / nt_ / fx_ + 英数 6 桁。\
        例 trk_a1b2c3)は省略するとサーバーが振り、ノート以外は assigned_ids \
        で返す(同じ呼び出しの中で後から参照するトラック・クリップは自分で付ける)。\
        値は絶対値で送る(現在値を読んで計算する)。相対の編集は transpose_notes / shift_notes / quantize_notes / \
        scale_velocity、構成は duplicate_clips / insert_bars / delete_bars が確実。ノートは {pos, dur, pitch, vel, \
        articulation?}(pos はクリップの頭からの tick、4 分 = 960)か、簡潔な書き方の文字列\"小節:拍 長さ 音 [v強さ] \
        [奏法]\"(例 \"5:1 1/8 E4 v96\"、\"5:2.5 1/16 C4+E4+G4 staccato\"、\"@480 1/4. 60\"。小節・拍は曲の 1 始まりで、\
        拍は拍子の分母の音符(小数可)、@ はクリップの頭からの tick。長さは 1/8・1/4.(付点)・1/8t(3 連)か tick。+ で和音、\
        強さの省略は 100)。notes は文字列の配列か ; 区切りの 1 本で、オブジェクトと混ぜてもよい。\
        長い旋律は文字列が短く確実。主な op: add_track {track, index?}(kind: midi / audio / bus)/ remove_track / \
        move_track / set_track_prop {id, prop, value} / add_clip {track, clip} / move_clip / resize_clip / split_clip / \
        remove_clip / add_notes {clip, notes} / update_notes {clip, changes} / remove_notes / set_param {track, path, \
        value} / unset_param / set_device / add_effect / remove_effect / move_effect / set_effect_bypass / \
        set_effect_prop / set_fx_links / set_send / add_master_effect / set_master_param / set_master_volume / \
        set_clip_loop / set_clip_stretch / set_automation_points / set_master_automation_points / set_tempo {events} / \
        set_time_sig / set_title / set_sections {sections: [{tick, name}]} / set_clip_plan。各 op の引数と、奏法・\
        ピッチカーブ・バスとセンド・fx_links・ループ・オートメーションの書き方は get_guide commands。"
    )]
    async fn apply_commands(
        &self,
        params: Parameters<ApplyCommandsParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("apply_commands");
        let p = params.0;
        if p.commands.is_empty() {
            return Err("commands が空です".to_owned());
        }
        let Parsed {
            commands,
            assigned,
            resolved,
        } = self.parse_commands(p.commands).await?;
        // ソロは聴き方の設定なので履歴に積まない(undo の対象にせず、redo の並びも捨てない)
        let (solo, mut commands) = Command::take_solo(commands);
        let touched = crate::plugin_text::touched(&commands);
        if !solo.is_empty() {
            let m = flatten(self.handle.set_listen(solo).await)?;
            if commands.is_empty() {
                let mut v = mutated_json(&m);
                v["listen_only"] = json!(true);
                v["note"] = json!("ソロは聴き方の設定なので履歴に残さない(undo の対象外)");
                return Ok(JsonText(v));
            }
        }
        let command = if commands.len() == 1 {
            commands.pop().expect("len checked")
        } else {
            Command::batch(p.label.clone(), commands)
        };

        // 区間の置き換えに設計(盛り上がり・形・境目・鳴らすトラック・メモ)が付いていれば、曲全体の計画に書く
        // (曲の履歴には位置と名前だけが残る。設計の無い置き換え〈名前だけ直す など〉は計画を変えない)
        fn last_sections(c: &Command) -> Option<&Vec<glaux_core::SectionMarker>> {
            match c {
                Command::SetSections { sections } => Some(sections),
                Command::Batch { commands, .. } => commands.iter().rev().find_map(last_sections),
                _ => None,
            }
        }
        let with_design = last_sections(&command)
            .filter(|ms| {
                ms.iter().any(|m| {
                    m.energy.is_some()
                        || !m.tracks.is_empty()
                        || m.note.is_some()
                        || !m.curve.is_empty()
                        || m.join.is_some()
                })
            })
            .cloned();
        let author = self.author(&ctx);
        let label = p.label.clone();
        let (entry_id, m) = self.apply_checked(command, author.clone(), p.label).await?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        if let Some(markers) = with_design {
            let (after, _) = self.handle.get_project_shared().await?;
            let design = crate::plan_view::section_design_of(&after, &markers);
            if let Some(e) = crate::plan_view::save_section_design(
                &self.handle,
                author,
                design,
                &label,
                "区間の設計(set_sections)",
                Some(entry_id.clone()),
            )
            .await?
            {
                v["plan_entry_id"] = json!(e);
            }
        }
        if !assigned.is_empty() {
            v["assigned_ids"] = json!(assigned);
        }
        if !touched.is_empty() {
            let (after, _) = self.handle.get_project_shared().await?;
            let set = tokio::task::spawn_blocking(move || {
                crate::plugin_text::confirm(&after, &touched, &resolved)
            })
            .await
            .map_err(|e| e.to_string())?;
            if !set.is_empty() {
                v["plugin_params"] = json!(set);
            }
        }
        Ok(JsonText(v))
    }

    #[tool(
        description = "直前の編集を取り消す(n 回分。既定 1)。apply_commands の 1 呼び出し(Batch)が 1 回分。返り値 undone \
        が実際に取り消せた回数。"
    )]
    async fn undo(&self, params: Parameters<UndoRedoParams>) -> ToolResult {
        let _activity = self.handle.begin_activity("undo");
        let n = params.0.n.unwrap_or(1) as usize;
        let (undone, m) = flatten(self.handle.undo(n).await)?;
        let mut v = mutated_json(&m);
        v["undone"] = json!(undone);
        Ok(JsonText(v))
    }

    #[tool(
        description = "undo で取り消した編集をやり直す(n 回分。既定 1)。返り値 redone が実際にやり直せた回数。"
    )]
    async fn redo(&self, params: Parameters<UndoRedoParams>) -> ToolResult {
        let _activity = self.handle.begin_activity("redo");
        let n = params.0.n.unwrap_or(1) as usize;
        let (redone, m) = flatten(self.handle.redo(n).await)?;
        let mut v = mutated_json(&m);
        v["redone"] = json!(redone);
        Ok(JsonText(v))
    }

    #[tool(
        description = "現在の状態に名前を付ける(git tag 相当)。試行錯誤の前に打っておくと revert_to で一括で戻れる。同名は上書き。\
        新しい編集をすると、それより先(undo した側)にあったチェックポイントは消える。"
    )]
    async fn checkpoint(&self, params: Parameters<CheckpointParams>) -> ToolResult {
        let _activity = self.handle.begin_activity("checkpoint");
        let label = params.0.label;
        let m = self.handle.checkpoint(label.clone()).await?;
        let mut v = mutated_json(&m);
        v["label"] = json!(label);
        Ok(JsonText(v))
    }

    #[tool(
        description = "チェックポイントまで編集を巻き戻す(undo の繰り返し)。巻き戻した分は redo でやり直せる。"
    )]
    async fn revert_to(&self, params: Parameters<RevertToParams>) -> ToolResult {
        let _activity = self.handle.begin_activity("revert_to");
        let m = flatten(self.handle.revert_to(params.0.label).await)?;
        Ok(JsonText(mutated_json(&m)))
    }

    #[tool(
        description = "履歴の途中のエントリを 1 件だけ取り消す(git revert 相当)。undo と違い、それより後の編集は保たれ、取り消し自体も \
        undo できる。「さっきのあの編集だけ戻して」に。返り値の conflicts に ID があれば、\
        後の編集が同じ対象を触っているので get_project で結果を確かめる。"
    )]
    async fn revert(
        &self,
        params: Parameters<RevertEntryParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("revert");
        let id = EntryId::parse(&params.0.entry_id).map_err(|e| e.to_string())?;
        let author = self.author(&ctx);
        let (entry, conflicts, m) = flatten(self.handle.revert_entry(id, author).await)?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry);
        v["conflicts"] = json!(conflicts);
        Ok(JsonText(v))
    }

    #[tool(
        description = "楽器・エフェクトのつまみの仕様(範囲と聴感上の効果)と現在値を返す。track_id \
        を省略すると、内蔵の楽器・エフェクトのカタログと今のマスターのエフェクト(master_effects)。track_id を渡すと、\
        そのトラックの音源とエフェクトの spec + current。path は楽器 \"device/<名前>\"、\
        エフェクト \"fx/<fx_id>/<名前>\" で、set_param で動かす。音源は set_device(例 \
        {\"op\":\"set_device\",\"track\":\"trk_x\",\"device\":{\"type\":\"builtin\",\"name\":\"drum\"}})、エフェクトは \
        add_effect(例 {\"op\":\"add_effect\",\"track\":\"trk_x\",\"effect\":\
        {\"type\":\"builtin\",\"name\":\"reverb\"}})。ドラムのトラックには必ず drum を設定する(未設定は subtractive \
        で鳴る)。プラグインのつまみは \"device/clap:<id>\"・\"fx/<fx_id>/clap:<id>\"。数百個あるので modules(所属)を見て \
        filter で絞る。choices・scale は値と表示の対応。set_param には表示(\"200 Hz\")も渡せる。"
    )]
    async fn list_params(&self, params: Parameters<ListParamsParams>) -> ToolResult {
        let _activity = self.handle.begin_activity("list_params");
        let p = params.0;
        let (project, version) = self.handle.get_project_shared().await?;
        let view = PluginParamView {
            filter: p.filter.filter(|f| !f.trim().is_empty()),
            limit: p.limit,
            effect_limit: p.limit,
            labels: match p.include_scale {
                Some(true) => Labels::On,
                Some(false) => Labels::Off,
                None => Labels::Auto,
            },
        };

        let Some(track_id) = p.track_id else {
            // カタログモード(+ 今のマスターのエフェクトチェーン)
            let master = project.master.clone();
            let master_effects = tokio::task::spawn_blocking(move || {
                effects_json_with(&master.effects, master.fx_links.as_deref(), &view)
            })
            .await
            .map_err(|e| e.to_string())?;
            return Ok(JsonText(json!({
                "project_version": version,
                "instruments": glaux_dsp::instrument_catalog(),
                "effects": glaux_dsp::effect_catalog(),
                "default_instrument": glaux_dsp::DEFAULT_INSTRUMENT,
                "master_effects": master_effects,
            })));
        };

        let track_id = glaux_core::TrackId::parse(&track_id).map_err(|e| e.to_string())?;
        let track = project
            .track(&track_id)
            .ok_or_else(|| format!("track not found: {track_id}"))?;

        let track = track.clone();
        // CLAP のつまみ一覧は初回にプラグインを読み込むことがあるので別スレッドで
        let mut v = tokio::task::spawn_blocking(move || track_params_json_with(&track, &view))
            .await
            .map_err(|e| e.to_string())??;
        v["project_version"] = json!(version);
        v["track_id"] = json!(track_id);
        Ok(JsonText(v))
    }

    #[tool(
        description = "あなたの「耳」。曲を描き出して音響指標を返す(音声そのものは返らない)。編集 → analyze_audio → \
        微調整のループで使う。返る主なもの: loudness_lufs・true_peak_dbtp、crest_factor_db・plr_db・\
        psr_min_db(潰れ具合)、clipped・master_clip(振り切れ)、band_energy・tonal_balance・\
        spectral_centroid_hz(音色の釣り合い)、stereo、short_term_lufs(盛り上がりの推移)、streaming(配信での音量の予測)。\
        track_ids に 1 つだけ渡すと、そのトラックを単体で聴ける(曲の中で聞こえるとおり。マスターのエフェクトは \
        master_fx: true のときだけ通す)。範囲は start_tick / end_tick。per_track: true で各トラックの要約と \
        masking(どのトラックがどの帯域で覆われて聞こえないか)も返る。バランスの相談・「埋もれる」相談ではまずこれを見る。\
        目安の値と直し方は get_guide mix。"
    )]
    async fn analyze_audio(&self, params: Parameters<AnalyzeAudioParams>) -> ToolResult {
        let _activity = self.handle.begin_activity("analyze_audio");
        let p = params.0;
        let (project, version) = self.handle.get_project_shared().await?;

        let track_ids: Option<Vec<glaux_core::TrackId>> = match &p.track_ids {
            None => None,
            Some(ids) => Some(
                ids.iter()
                    .map(|s| glaux_core::TrackId::parse(s).map_err(|e| e.to_string()))
                    .collect::<Result<_, _>>()?,
            ),
        };
        let range = match (p.start_tick, p.end_tick) {
            (None, None) => None,
            (s, e) => {
                let start = s.unwrap_or(0);
                let end = e.unwrap_or(u64::MAX);
                if end <= start {
                    return Err("end_tick は start_tick より大きくすること".to_owned());
                }
                Some((glaux_core::Tick(start), glaux_core::Tick(end)))
            }
        };

        // レンダ + FFT は CPU バウンドなのでブロッキングスレッドで
        let per_track = p.per_track.unwrap_or(false);
        let master_fx = p.master_fx.unwrap_or(false);
        let solo_note = p.track_ids.is_some();
        let project_dir = self.handle.project_dir().await?;
        let (analysis, track_summaries) = tokio::task::spawn_blocking(move || {
            // サンプラー音源の WAV を読み込む(オフライン解析なのでキャッシュなしでよい)
            let bank =
                glaux_engine::SampleBank::for_offline(&project, std::path::Path::new(&project_dir));
            let whole = || {
                glaux_engine::analyze::analyze_project_with(
                    &project,
                    track_ids.as_deref(),
                    range,
                    &bank,
                    master_fx,
                )
            };
            if !per_track {
                return (whole(), None);
            }
            // 全体 → トラックごと の順に。どちらも中で並列にするので、2 つを並べると係が倍になる
            let _job = glaux_engine::budget::heavy();
            let a = whole();
            (a, Some(glaux_engine::analyze_mix(&project, range, &bank)))
        })
        .await
        .map_err(|e| e.to_string())?;
        let analysis = analysis.map_err(|e| format!("解析できません: {e}"))?;

        let mut v = serde_json::to_value(&analysis).map_err(|e| e.to_string())?;
        v["project_version"] = json!(version);
        if solo_note {
            v["listened"] = json!(if master_fx {
                "対象のトラックをソロにして鳴らした(出力先のバスとセンドの響きは入り、サイドチェインはキーとして効く。マスターのエフェクトも通した)"
            } else {
                "対象のトラックをソロにして鳴らした(出力先のバスとセンドの響きは入り、サイドチェインはキーとして効く。マスターのエフェクトは外した)"
            });
        }
        if let Some(mix) = track_summaries {
            let mut tracks = mix.tracks;
            v["masking"] = serde_json::to_value(&mix.masking).map_err(|e| e.to_string())?;
            // うるさい順に並べる(バランス診断で読みやすい)
            tracks.sort_by(|a, b| {
                b.loudness_lufs
                    .partial_cmp(&a.loudness_lufs)
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            v["tracks"] = serde_json::to_value(&tracks).map_err(|e| e.to_string())?;
        }
        Ok(JsonText(v))
    }

    #[tool(
        description = "狙った歪みか、事故の音割れかを数で見分ける(歪み系・コンプ・リミッタを掛けたあとに使う)。verdict.status = \
        clean / musical(歪みは深いが割れていない。そのままでよい)/ harsh(折り返し・低域の割れ)/ clipping(0 dBFS 超え・\
        マスターのクリップ防止を踏む)と直し方。impact = エフェクトありと全部外した音の比較とクリップの指標(peak_db・\
        clipped_samples・max_consecutive_clips・over_soft_clip_db)。probe = 内蔵エフェクトのつながりに試験音を \
        -30〜0 dBFS で通した倍音(thd_pct)・折り返し(aliasing_pct)・相互変調・押さえ込み。読み方は get_guide mix。"
    )]
    async fn check_distortion(&self, params: Parameters<CheckDistortionParams>) -> ToolResult {
        let _activity = self.handle.begin_activity("check_distortion");
        let p = params.0;
        let (project, version) = self.handle.get_project_shared().await?;
        let track_id = glaux_core::TrackId::parse(&p.track_id).map_err(|e| e.to_string())?;
        let track = project
            .track(&track_id)
            .ok_or_else(|| format!("track not found: {track_id}"))?
            .clone();
        let range = match (p.start_tick, p.end_tick) {
            (None, None) => None,
            (s, e) => {
                let start = s.unwrap_or(0);
                let end = e.unwrap_or(u64::MAX);
                if end <= start {
                    return Err("end_tick は start_tick より大きくすること".to_owned());
                }
                Some((glaux_core::Tick(start), glaux_core::Tick(end)))
            }
        };
        let genre = self.genre_for(p.genre.as_deref()).await?;
        let project_dir = self.handle.project_dir().await?;
        let (impact, probe) = tokio::task::spawn_blocking(move || {
            let bank =
                glaux_engine::SampleBank::for_offline(&project, std::path::Path::new(&project_dir));
            let probe = glaux_engine::distortion::fx_probe(&track);
            (
                glaux_engine::distortion::fx_impact(&project, &track_id, range, &bank),
                probe,
            )
        })
        .await
        .map_err(|e| e.to_string())?;
        let verdict = glaux_engine::distortion::verdict_for(
            impact.as_ref().ok(),
            &probe,
            genre.map(|(g, _)| g),
        );
        Ok(JsonText(json!({
            "project_version": version,
            "genre_profile": genre_json(genre),
            "verdict": verdict,
            "impact": match impact {
                Ok(i) => serde_json::to_value(i).map_err(|e| e.to_string())?,
                Err(e) => json!({ "error": e }),
            },
            "probe": probe,
        })))
    }

    #[tool(
        description = "インパルス応答(部屋・ホール・機材の響きを録った音声)を取り込み、トラック(省略でマスター)に畳み込みリバーブ \
        convolution を挿す。本物の空間の質感が欲しいときに。複数のトラックで使うなら、バスに mix 1 で挿して set_send \
        で送るのが軽い。つまみ(mix / wet_db / length)は set_param で変えられる。"
    )]
    async fn import_ir(
        &self,
        params: Parameters<ImportIrParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("import_ir");
        let p = params.0;
        let (project, _) = self.handle.get_project_shared().await?;
        let track = match &p.track_id {
            Some(t) => {
                let id = glaux_core::TrackId::parse(t).map_err(|e| e.to_string())?;
                if project.track(&id).is_none() {
                    return Err(format!("トラックが見つかりません: {id}"));
                }
                Some(id)
            }
            None => None,
        };
        let dir = self.handle.project_dir().await?;
        let imported = import_audio_blocking(dir, p.path.clone()).await?;
        let mut cmds = Vec::new();
        if !project.assets.contains_key(&imported.id) {
            cmds.push(Command::AddAsset {
                id: imported.id.clone(),
                asset: imported.asset.clone(),
            });
        }
        let mut effect = glaux_core::Effect::builtin(glaux_core::FxId::new(), "convolution");
        effect.params.insert(
            "ir".into(),
            glaux_core::ParamValue::Enum(imported.id.to_string()),
        );
        if let Some(m) = p.mix {
            effect.params.insert(
                "mix".into(),
                glaux_core::ParamValue::Float(m.clamp(0.0, 1.0)),
            );
        }
        let name = std::path::Path::new(&p.path)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        effect.ui.label = Some(format!("響き: {name}"));
        let fx_id = effect.id.clone();
        cmds.push(match &track {
            Some(t) => Command::AddEffect {
                track: t.clone(),
                effect,
                index: None,
            },
            None => Command::AddMasterEffect {
                effect,
                index: None,
            },
        });
        let label = glaux_core::tr!(
            "畳み込みリバーブ「{name}」を足す",
            "Add convolution reverb \"{name}\""
        );
        let command = glaux_core::Command::batch(label.clone(), cmds);
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, label).await?;
        Ok(JsonText(json!({
            "fx_id": fx_id.to_string(),
            "asset": imported.id.to_string(),
            "seconds": imported.asset.frames as f64 / imported.asset.sample_rate.max(1) as f64,
            "entry_id": entry_id.to_string(),
            "project_version": m.project_version,
        })))
    }

    #[tool(
        description = "言葉で音を追い込む。内蔵エフェクトのつまみを、音色語(CLAP の辞書の語)に近づく方へ、\
        音量をそろえて聴き比べながら自動で動かす。「もっと暖かく・刺さらないように」なら toward: [\"warm\"], away: \
        [\"harsh\"]。先に必要なエフェクト(eq など)を add_effect で足してから呼び、params で動かすつまみを絞ると速く確実。\
        良くならなければ変えない。返り値: changes、score_before / score_after。エフェクトに分岐・合流のあるトラックと、\
        音色語のモデル(CLAP)が無い環境では使えない。"
    )]
    async fn refine_by_words(
        &self,
        params: Parameters<RefineByWordsParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("refine_by_words");
        let p = params.0;
        let track_id = glaux_core::TrackId::parse(&p.track_id).map_err(|e| e.to_string())?;
        let (project, _) = self.handle.get_project_shared().await?;
        let dir = self.handle.project_dir().await?;
        let outcome = tokio::task::spawn_blocking({
            let project = project.clone();
            let track_id = track_id.clone();
            move || {
                crate::words::refine_by_words(
                    &project,
                    std::path::Path::new(&dir),
                    &track_id,
                    &p.toward,
                    &p.away,
                    &p.params,
                    p.max_evals.unwrap_or(30),
                )
            }
        })
        .await
        .map_err(|e| e.to_string())??;
        let mut v = serde_json::to_value(&outcome).map_err(|e| e.to_string())?;
        if p.apply.unwrap_or(true) && !outcome.changes.is_empty() {
            let cmds: Vec<glaux_core::Command> = outcome
                .changes
                .iter()
                .filter_map(|c| {
                    Some(glaux_core::Command::SetParam {
                        track: track_id.clone(),
                        path: glaux_core::ParamPath::effect(
                            glaux_core::FxId::parse(&c.fx_id).ok()?,
                            c.param.clone(),
                        ),
                        value: glaux_core::ParamValue::Float(c.after),
                    })
                })
                .collect();
            let words: Vec<&str> = outcome
                .toward
                .iter()
                .map(|w| {
                    if glaux_core::i18n::is_en() {
                        w.word.as_str()
                    } else {
                        w.ja.as_str()
                    }
                })
                .collect();
            let name = project
                .track(&track_id)
                .map(|t| t.name.clone())
                .unwrap_or_default();
            let label = if words.is_empty() {
                glaux_core::tr!(
                    "「{name}」のエフェクトを言葉で追い込む",
                    "Shape the effects on \"{name}\" by words"
                )
            } else {
                glaux_core::tr!(
                    "「{name}」を「{}」に寄せる",
                    "Move \"{name}\" toward \"{}\"",
                    words.join(glaux_core::i18n::t("・", ", "))
                )
            };
            let command = glaux_core::Command::batch(label.clone(), cmds);
            let author = self.author(&ctx);
            let (entry_id, m) = self.apply_checked(command, author, label).await?;
            v["applied"] = json!(true);
            v["entry_id"] = json!(entry_id.to_string());
            v["project_version"] = json!(m.project_version);
        } else {
            v["applied"] = json!(false);
        }
        Ok(JsonText(v))
    }

    #[tool(
        description = "マスタリングする。曲を描き出して、マスターの最後に足す EQ → コンプ →(幅)→ リミッタのつまみを決め、\
        既定ではそのまま足す(apply: false なら案だけ)。reference_file があれば、その曲の音色の釣り合い・広がり・\
        音量に寄せる。無ければ曲自身の出っ張り・へこみだけを均し、target の音量にする。True Peak は -1 dBTP 以下に保つ。\
        返り値: effects、master_volume_db、before / after / reference、tonal_error_db(釣り合いの目標とのずれ)、\
        notes(潰しすぎなどの注意)。大きくしすぎない(配信は正規化される)。確認は compare_mix。詳しくは get_guide \
        mastering。"
    )]
    async fn master_mix(
        &self,
        params: Parameters<MasterMixParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("master_mix");
        let p = params.0;
        let reference = p.reference_file.map(std::path::PathBuf::from);
        let target = match (p.target_lufs, p.target.as_deref()) {
            (Some(v), _) => glaux_engine::mastering::LoudnessTarget::Lufs(v.clamp(-30.0, -5.0)),
            (None, Some("spotify" | "youtube")) => {
                glaux_engine::mastering::LoudnessTarget::Lufs(-14.0)
            }
            (None, Some("apple")) => glaux_engine::mastering::LoudnessTarget::Lufs(-16.0),
            (None, Some("loud")) => glaux_engine::mastering::LoudnessTarget::Lufs(-9.0),
            (None, Some("reference")) if reference.is_some() => {
                glaux_engine::mastering::LoudnessTarget::Reference
            }
            (None, None) if reference.is_some() => {
                glaux_engine::mastering::LoudnessTarget::Reference
            }
            (None, None) => glaux_engine::mastering::LoudnessTarget::Lufs(-14.0),
            (None, Some(t)) => {
                return Err(format!(
                    "target「{t}」は分かりません(spotify / youtube / apple / loud / reference)"
                ))
            }
        };
        let (project, _) = self.handle.get_project_shared().await?;
        let dir = self.handle.project_dir().await?;
        let before_volume = project.master.volume_db as f64;
        let plan = tokio::task::spawn_blocking({
            let project = project.clone();
            move || -> Result<glaux_engine::mastering::MasterPlan, String> {
                // 足すエフェクトは今のマスターのエフェクトの後、マスター音量の前に入るので、音量 0dB で描き出す
                let _job = glaux_engine::budget::heavy();
                let mut p = std::sync::Arc::unwrap_or_clone(project);
                p.master.volume_db = 0.0;
                let bank = glaux_engine::SampleBank::for_offline(&p, std::path::Path::new(&dir));
                let mix = glaux_engine::render_project(&p, 48_000.0, &bank)
                    .map_err(|e| format!("曲を描き出せません: {e}"))?;
                let reference = match &reference {
                    Some(path) => {
                        let r = crate::sound::load_stereo_48k(path)?;
                        if r.len() < 48_000 * 2 * 3 {
                            return Err("参照曲が短すぎます(3 秒以上)".to_owned());
                        }
                        Some(r)
                    }
                    None => None,
                };
                if mix.len() < 48_000 * 2 {
                    return Err("曲が短すぎます(1 秒以上)".to_owned());
                }
                Ok(glaux_engine::mastering::plan_master(
                    &mix,
                    reference.as_deref(),
                    target,
                ))
            }
        })
        .await
        .map_err(|e| e.to_string())??;
        let mut v = serde_json::to_value(&plan).map_err(|e| e.to_string())?;
        if p.apply.unwrap_or(true) {
            let mut cmds: Vec<glaux_core::Command> = plan
                .effects
                .iter()
                .map(|e| glaux_core::Command::AddMasterEffect {
                    effect: e.to_effect(),
                    index: None,
                })
                .collect();
            let volume_changed = (plan.master_volume_db - before_volume).abs() > 0.05;
            if volume_changed {
                cmds.push(glaux_core::Command::SetMasterVolume {
                    volume_db: plan.master_volume_db as f32,
                });
            }
            let label = if v["reference"].is_null() {
                glaux_core::i18n::t(
                    "マスタリング(音量と釣り合いを整える)",
                    "Mastering (loudness and balance)",
                )
                .to_owned()
            } else {
                glaux_core::i18n::t(
                    "マスタリング(参照曲に寄せる)",
                    "Mastering (match the reference)",
                )
                .to_owned()
            };
            let command = glaux_core::Command::batch(label.clone(), cmds);
            let author = self.author(&ctx);
            let (entry_id, m) = self.apply_checked(command, author, label).await?;
            v["applied"] = json!(true);
            v["entry_id"] = json!(entry_id.to_string());
            v["project_version"] = json!(m.project_version);
            if volume_changed {
                if let Some(notes) = v["notes"].as_array_mut() {
                    notes.push(json!(format!(
                        "マスター音量を {before_volume:.1} dB から {:.1} dB に変えた",
                        plan.master_volume_db
                    )));
                }
            }
        } else {
            v["applied"] = json!(false);
        }
        Ok(JsonText(v))
    }

    #[tool(
        description = "ある時点からの修正をまとめて振り返る(直した後、報告の前に呼ぶ。今のプロジェクトは変えない)。「前」は checkpoint・\
        before_entry・back のどれか(省略で直前の 1 編集の前)。変わった範囲と、その周りの点検 issues(半音のぶつかり・\
        調の外の音・前後とのつなぎ目・古いままの繰り返し・クリップからのはみ出し・音の数の増減。warn は直す)、\
        範囲の和音と調、構成の点検を返す。render: true でミックスも比べる。checked と結果を報告に添える。"
    )]
    async fn review_edits(&self, params: Parameters<ReviewEditsParams>) -> ToolResult {
        let _activity = self.handle.begin_activity("review_edits");
        let p = params.0;
        let point = match (p.checkpoint, p.before_entry, p.back) {
            (Some(c), None, None) => glaux_core::HistoryPoint::Checkpoint(c),
            (None, Some(e), None) => glaux_core::HistoryPoint::BeforeEntry(
                glaux_core::EntryId::parse(&e).map_err(|e| e.to_string())?,
            ),
            (None, None, Some(n)) => glaux_core::HistoryPoint::Back(n),
            (None, None, None) => glaux_core::HistoryPoint::Back(1),
            _ => {
                return Err(
                    "checkpoint / before_entry / back はどれか 1 つだけ指定すること".to_owned(),
                )
            }
        };
        let (before, after, version, back) = self
            .handle
            .project_at(point)
            .await?
            .map_err(|e| e.to_string())?;
        if back == 0 {
            return Err("「前」が今と同じ地点です(振り返る編集がありません)".to_owned());
        }
        let render = p.render.unwrap_or(false);
        let project_dir = self.handle.project_dir().await?;
        let v = tokio::task::spawn_blocking(move || -> Result<Value, String> {
            let care = glaux_core::aftercare::check(&before, &after, None);
            let mut v = json!({
                "edits_compared": back,
                "project_version": version,
                "ranges": care.ranges,
                "checked": care.checked,
                "issues": care.issues,
            });
            if care.omitted > 0 {
                v["omitted_issues"] = json!(care.omitted);
            }
            if care.is_empty() {
                v["summary"] = json!("ノートの変化はありません(音色・ミックスだけの変化なら compare_mix で比べる)");
                return Ok(v);
            }
            // 変わった範囲(全トラックを通した最初と最後の小節)
            let from = care.ranges.iter().map(|r| r.from_bar).min().unwrap_or(1);
            let to = care.ranges.iter().map(|r| r.to_bar).max().unwrap_or(from);
            let grid = glaux_core::arrange::bar_grid(&after, after.end().0 + glaux_core::PPQ * 8);
            let tick_of = |bar: usize| grid.get(bar.saturating_sub(1)).map_or(0, |(s, _)| *s);
            let range = (
                glaux_core::Tick(tick_of(from)),
                glaux_core::Tick(tick_of(to + 1).max(tick_of(from) + 1)),
            );
            let h = glaux_core::harmony::analyze(&after, None, Some(range));
            let song_key = glaux_core::harmony::analyze(&after, None, None).key;
            v["harmony"] = json!({
                "song_key": song_key.as_ref().map(|k| k.name.clone()),
                "range_key": h.key.as_ref().map(|k| k.name.clone()),
                "out_of_key_ratio": h.out_of_key_ratio,
                "chords": h.chords.iter().map(|c| json!({ "bar": c.bar, "chord": c.chord })).collect::<Vec<_>>(),
            });
            let names: Vec<&str> = care.ranges.iter().map(|r| r.track.as_str()).collect();
            let crit = glaux_core::critique::critique(&after);
            let findings: Vec<&glaux_core::critique::Finding> = crit
                .findings
                .iter()
                .filter(|f| f.severity == "warn")
                // 変わったトラックのものと、曲全体(どのトラックの名前も含まない)のもの
                .filter(|f| {
                    names.iter().any(|n| f.target.contains(n))
                        || !after.tracks.iter().any(|t| f.target.contains(t.name.as_str()))
                })
                .take(10)
                .collect();
            v["arrangement"] = json!(findings);
            if render {
                let dir = std::path::Path::new(&project_dir);
                let bank_before = glaux_engine::SampleBank::for_offline(&before, dir);
                let bank_after = glaux_engine::SampleBank::for_offline(&after, dir);
                match glaux_engine::compare_projects(&before, &after, None, Some(range), &bank_before, &bank_after) {
                    Ok(c) => v["mix"] = serde_json::to_value(&c).unwrap_or(Value::Null),
                    Err(e) => v["mix_error"] = json!(e.to_string()),
                }
            }
            let warns = care.warn_count() + findings.len();
            v["summary"] = json!(format!(
                "{} トラック・{}〜{} 小節が変わった。直すべき所 {} 件、見直す候補 {} 件",
                care.ranges.len(),
                from,
                to,
                warns,
                care.issues.len() - care.warn_count()
            ));
            Ok(v)
        })
        .await
        .map_err(|e| e.to_string())??;
        Ok(JsonText(v))
    }

    #[tool(description = "編集の前と後を同じ条件で描き出して比べる。\
        ミックスの編集が本当に良くなったかの確認に使う(今のプロジェクトは変えない)。「前」は checkpoint・before_entry・\
        back のどれか(省略で直前の 1 編集の前)。【大事】人の耳は 0.5〜1dB 大きいだけで良く感じるので、loudness_diff_db \
        ではなく tonal_balance・stereo・plr_db / psr_min_db・loudness_range_lu で良し悪しを決める。match_gain_db \
        は後の音量を前とそろえる量。notes に目立つ違いの要約。全体(in_mix)と、変わったトラックの単体(solo)\
        の両方を返す。")]
    async fn compare_mix(&self, params: Parameters<CompareMixParams>) -> ToolResult {
        let _activity = self.handle.begin_activity("compare_mix");
        let p = params.0;
        let point = match (p.checkpoint, p.before_entry, p.back) {
            (Some(c), None, None) => glaux_core::HistoryPoint::Checkpoint(c),
            (None, Some(e), None) => glaux_core::HistoryPoint::BeforeEntry(
                glaux_core::EntryId::parse(&e).map_err(|e| e.to_string())?,
            ),
            (None, None, Some(n)) => glaux_core::HistoryPoint::Back(n),
            (None, None, None) => glaux_core::HistoryPoint::Back(1),
            _ => {
                return Err(
                    "checkpoint / before_entry / back はどれか 1 つだけ指定すること".to_owned(),
                )
            }
        };
        let (before, after, version, back) = self
            .handle
            .project_at(point)
            .await?
            .map_err(|e| e.to_string())?;
        if back == 0 {
            return Err("「前」が今と同じ地点です(比べる編集がありません)".to_owned());
        }
        let track_ids: Option<Vec<glaux_core::TrackId>> = match &p.track_ids {
            None => None,
            Some(ids) => Some(
                ids.iter()
                    .map(|s| glaux_core::TrackId::parse(s).map_err(|e| e.to_string()))
                    .collect::<Result<_, _>>()?,
            ),
        };
        let range = match (p.start_tick, p.end_tick) {
            (None, None) => None,
            (s, e) => {
                let start = s.unwrap_or(0);
                let end = e.unwrap_or(u64::MAX);
                if end <= start {
                    return Err("end_tick は start_tick より大きくすること".to_owned());
                }
                Some((glaux_core::Tick(start), glaux_core::Tick(end)))
            }
        };
        let project_dir = self.handle.project_dir().await?;
        // 単体と全体の両方で聴く: トラックを指定したら全体のミックスでも、全体を比べるなら変わったトラックを単体でも比べる
        // (単体で良くなっても全体では埋もれる・ぶつかる、全体では分からない単体の傷がある)
        let changed = changed_tracks(&before, &after);
        let v = tokio::task::spawn_blocking(move || -> Result<Value, String> {
            let dir = std::path::Path::new(&project_dir);
            let _job = glaux_engine::budget::heavy();
            let bank_before = glaux_engine::SampleBank::for_offline(&before, dir);
            let bank_after = glaux_engine::SampleBank::for_offline(&after, dir);
            let compare = |ids: Option<&[glaux_core::TrackId]>| {
                glaux_engine::compare_projects(
                    &before,
                    &after,
                    ids,
                    range,
                    &bank_before,
                    &bank_after,
                )
            };
            let brief = |c: &glaux_engine::Comparison| {
                json!({
                    "loudness_diff_db": c.loudness_diff_db,
                    "match_gain_db": c.match_gain_db,
                    "notes": c.notes,
                })
            };
            let cmp = compare(track_ids.as_deref()).map_err(|e| format!("比べられません: {e}"))?;
            let mut v = serde_json::to_value(&cmp).map_err(|e| e.to_string())?;
            let name = |id: &glaux_core::TrackId| {
                after
                    .tracks
                    .iter()
                    .find(|t| &t.id == id)
                    .map_or_else(|| id.to_string(), |t| t.name.clone())
            };
            match &track_ids {
                Some(ids) => {
                    v["listened"] = json!(format!(
                        "単体({})と全体のミックスの両方",
                        ids.iter().map(name).collect::<Vec<_>>().join("・")
                    ));
                    match compare(None) {
                        Ok(m) => v["in_mix"] = brief(&m),
                        Err(e) => v["in_mix_error"] = json!(e.to_string()),
                    }
                }
                None => {
                    let solo: Vec<Value> = changed
                        .iter()
                        .take(MAX_SOLO_COMPARE)
                        .map(|id| match compare(Some(std::slice::from_ref(id))) {
                            Ok(c) => {
                                let mut b = brief(&c);
                                b["track_id"] = json!(id.to_string());
                                b["track"] = json!(name(id));
                                b
                            }
                            Err(e) => json!({"track": name(id), "error": e.to_string()}),
                        })
                        .collect();
                    v["listened"] = json!(if solo.is_empty() {
                        "全体のミックス(音の変わったトラックは無い)".to_owned()
                    } else {
                        format!(
                            "全体のミックスと、変わったトラックの単体({})",
                            solo.iter()
                                .filter_map(|s| s["track"].as_str())
                                .collect::<Vec<_>>()
                                .join("・")
                        )
                    });
                    if changed.len() > MAX_SOLO_COMPARE {
                        v["solo_omitted"] = json!(changed.len() - MAX_SOLO_COMPARE);
                    }
                    v["solo"] = json!(solo);
                }
            }
            Ok(v)
        })
        .await
        .map_err(|e| e.to_string())??;
        let mut v = v;
        v["edits_compared"] = json!(back);
        v["project_version"] = json!(version);
        Ok(JsonText(v))
    }

    #[tool(
        description = "ノートからキーと小節ごとのコード進行を推定する(ドラムは自動で除外)。作曲・アレンジの前に今の調を確かめ、\
        足す音をキーの音階・その小節の和音から選ぶのに使う。confidence が低い小節は鵜呑みにしない。out_of_key_ratio が \
        0.15 を超えるなら転調・借用和音かもしれない。推定なので、意図的な不協和・転調を「修正」しない。"
    )]
    async fn analyze_harmony(&self, params: Parameters<AnalyzeHarmonyParams>) -> ToolResult {
        let _activity = self.handle.begin_activity("analyze_harmony");
        let p = params.0;
        let (project, version) = self.handle.get_project_shared().await?;
        let track_ids: Option<Vec<glaux_core::TrackId>> = match &p.track_ids {
            None => None,
            Some(ids) => Some(
                ids.iter()
                    .map(|s| glaux_core::TrackId::parse(s).map_err(|e| e.to_string()))
                    .collect::<Result<_, _>>()?,
            ),
        };
        let range = match (p.start_tick, p.end_tick) {
            (None, None) => None,
            (s, e) => Some((
                glaux_core::Tick(s.unwrap_or(0)),
                glaux_core::Tick(e.unwrap_or(u64::MAX)),
            )),
        };
        // 曲全体の和音の推定(小節 × ノートの数で重くなる)
        let analysis =
            cpu_bound(|| glaux_core::harmony::analyze(&project, track_ids.as_deref(), range));
        let mut v = serde_json::to_value(&analysis).map_err(|e| e.to_string())?;
        v["project_version"] = json!(version);
        Ok(JsonText(v))
    }

    #[tool(
        description = "パートどうしの音のぶつかりと耳ざわりな所を曲全体から探す(ドラム・ミュートは除く)。パートを足した・\
        直した後に呼び、warn は直す。読み方は get_guide revise。"
    )]
    async fn check_clashes(&self, params: Parameters<CheckClashesParams>) -> ToolResult {
        let _activity = self.handle.begin_activity("check_clashes");
        let p = params.0;
        let (project, version) = self.handle.get_project_shared().await?;
        let tracks: Option<Vec<glaux_core::TrackId>> = match &p.track_ids {
            None => None,
            Some(ids) => Some(
                ids.iter()
                    .map(|s| glaux_core::TrackId::parse(s).map_err(|e| e.to_string()))
                    .collect::<Result<_, _>>()?,
            ),
        };
        let range = match (p.start_tick, p.end_tick) {
            (None, None) => None,
            (s, e) => {
                let (s, e) = (s.unwrap_or(0), e.unwrap_or(u64::MAX));
                if e <= s {
                    return Err("end_tick は start_tick より大きくすること".to_owned());
                }
                Some((s, e))
            }
        };
        let opts = glaux_core::clash::ClashOptions {
            tracks,
            range,
            include_muted: p.include_muted.unwrap_or(false),
            spans: false,
        };
        let report = cpu_bound(|| glaux_core::clash::check(&project, &opts));
        let mut v = serde_json::to_value(&report).map_err(|e| e.to_string())?;
        v["project_version"] = json!(version);
        Ok(JsonText(v))
    }

    #[tool(
        description = "ノートの位置からノリを推定する: swing_ratio(1.0 = ストレート、1.33 ≈ 3 連のハネ)/ grid(straight | triplet)/ \
        syncopation(裏に乗る割合)/ avg_deviation_ticks(格子からのずれ。0 = 機械的、15〜40 ≈ 人らしい)/ density_per_bar。\
        既存の曲にフレーズを足す前に測り、同じハネ・同じ格子で書く。track_ids でドラムだけ・旋律だけを個別に見られる。"
    )]
    async fn analyze_rhythm(&self, params: Parameters<AnalyzeRhythmParams>) -> ToolResult {
        let _activity = self.handle.begin_activity("analyze_rhythm");
        let p = params.0;
        let (project, version) = self.handle.get_project_shared().await?;
        let track_ids: Option<Vec<glaux_core::TrackId>> = match &p.track_ids {
            None => None,
            Some(ids) => Some(
                ids.iter()
                    .map(|s| glaux_core::TrackId::parse(s).map_err(|e| e.to_string()))
                    .collect::<Result<_, _>>()?,
            ),
        };
        let range = match (p.start_tick, p.end_tick) {
            (None, None) => None,
            (s, e) => Some((
                glaux_core::Tick(s.unwrap_or(0)),
                glaux_core::Tick(e.unwrap_or(u64::MAX)),
            )),
        };
        let analysis =
            cpu_bound(|| glaux_core::rhythm::analyze(&project, track_ids.as_deref(), range));
        let mut v = serde_json::to_value(&analysis).map_err(|e| e.to_string())?;
        v["project_version"] = json!(version);
        Ok(JsonText(v))
    }

    #[tool(
        description = "編集履歴の一覧を返す(古い→新しい。コマンド本体は含まない)。author: \"ai\" で自分の過去の作業だけ、since \
        で前に見たエントリより後だけ。履歴はセッションをまたいで残る。"
    )]
    async fn get_history(&self, params: Parameters<GetHistoryParams>) -> ToolResult {
        let _activity = self.handle.begin_activity("get_history");
        let p = params.0;
        if let Some(a) = p.author.as_deref() {
            if !matches!(a, "human" | "ai" | "system") {
                return Err(format!(
                    "author は human / ai / system のいずれか(got: {a})"
                ));
            }
        }
        let since = match p.since.as_deref() {
            Some(s) => Some(EntryId::parse(s).map_err(|e| e.to_string())?),
            None => None,
        };
        // 何も指定しないと数千件になりうるので、最新 50 件に絞る(total で全件数が分かる)
        let limit = match (p.limit, &since) {
            (Some(n), _) => Some(n as usize),
            (None, Some(_)) => None,
            (None, None) => Some(DEFAULT_HISTORY_LIMIT),
        };
        let page = flatten(self.handle.get_history(p.author, since, limit).await)?;
        Ok(JsonText(
            serde_json::to_value(page).map_err(|e| e.to_string())?,
        ))
    }

    #[tool(
        description = "インストール済みの CLAP / VST3 プラグインを一覧する(VST3 は plugin_id が \"vst3:<クラス ID>\"。使い方は CLAP \
        と同じで type も \"clap\"。値は 0〜1 の正規化値)。音源(instrument: true)は set_device \
        {track, device: {type: \"clap\", plugin_id}}、エフェクト(effect: true)は add_effect / add_master_effect の \
        effect に {type: \"clap\", plugin_id}。音源を差し替えるときは state を付けない。つまみは list_params、使い方は \
        get_guide clap。"
    )]
    async fn list_plugins(&self, params: Parameters<ListPluginsParams>) -> ToolResult {
        let _activity = self.handle.begin_activity("list_plugins");
        let rescan = params.0.rescan.unwrap_or(false);
        let list = tokio::task::spawn_blocking(move || {
            if rescan {
                glaux_engine::plugins::rescan()
            } else {
                glaux_engine::plugins::catalog()
            }
        })
        .await
        .map_err(|e| e.to_string())?;
        Ok(JsonText(json!({
            "plugins": list.iter().map(|p| json!({
                "id": p.id,
                "name": p.name,
                "vendor": p.vendor,
                "instrument": p.is_instrument(),
                "effect": p.is_effect(),
                "features": p.features,
            })).collect::<Vec<_>>(),
            "search_dirs": glaux_engine::plugins::search_paths()
                .iter()
                .map(|d| d.to_string_lossy().into_owned())
                .collect::<Vec<_>>(),
        })))
    }

    #[tool(
        description = "1 つの音(clip_id = 音声クリップ / file / track_id = そのトラックの音源とエフェクトで鳴らした 1 音、のどれか 1 \
        つ)の音色を数値と言葉で返す: envelope(立ち上がり・減衰・持続)/ pitch / spectrum(明るさと時間変化)/ \
        harmonics(倍音・波形の推定)/ labels / words(CLAP で聴いた印象)。サンプルがどんな音かを知る、\
        作った音色を確かめるのに使う(曲全体は analyze_audio)。読み方は get_guide sound_match。"
    )]
    async fn analyze_sound(&self, params: Parameters<AnalyzeSoundParams>) -> ToolResult {
        let _activity = self.handle.begin_activity("analyze_sound");
        let source = params.0.source.to_source()?;
        let (project, _) = self.handle.get_project_shared().await?;
        let dir = self.handle.project_dir().await?;
        let v = tokio::task::spawn_blocking(move || -> Result<Value, String> {
            let sound = crate::sound::load(&project, std::path::Path::new(&dir), &source)?;
            let d = crate::sound::describe(&sound);
            let mut v = serde_json::to_value(&d).map_err(|e| e.to_string())?;
            v["source"] = json!(sound.label);
            if glaux_ml::clap::available() {
                let e = crate::sound::embedding(&sound)?;
                v["words"] = crate::sound::words_json(&e);
            } else {
                v["words"] = Value::Null;
                v["words_note"] = json!(crate::sound::clap_missing_note());
            }
            Ok(v)
        })
        .await
        .map_err(|e| e.to_string())??;
        Ok(JsonText(v))
    }

    #[tool(
        description = "2 つの音を比べる(A を基準に B がどう違うか)。a / b はそれぞれ {clip_id} / {file} / {track_id, pitch, velocity, \
        duration_ms} のどれか。distance.total は 0.15 未満 = ほぼ同じ、0.35 未満 = よく似ている、0.7 以上 = かなり違う。\
        differences に違いと B を A に寄せる手がかり。似せる音作りでは a = 目標、b = 自分のトラックにし、\
        つまみを変えるたびに distance が下がるか確かめる。"
    )]
    async fn compare_sounds(&self, params: Parameters<CompareSoundsParams>) -> ToolResult {
        let _activity = self.handle.begin_activity("compare_sounds");
        let p = params.0;
        let (sa, sb) = (p.a.to_source()?, p.b.to_source()?);
        let (project, _) = self.handle.get_project_shared().await?;
        let dir = self.handle.project_dir().await?;
        let v = tokio::task::spawn_blocking(move || -> Result<Value, String> {
            let dir = std::path::Path::new(&dir);
            let a = crate::sound::load(&project, dir, &sa)?;
            let b = crate::sound::load(&project, dir, &sb)?;
            crate::sound::compare(&a, &b)
        })
        .await
        .map_err(|e| e.to_string())??;
        Ok(JsonText(v))
    }

    #[tool(
        description = "目標の音(音声クリップ・音声ファイル)に似せて、MIDI トラックの内蔵シンセ(subtractive / fm / wavetable。auto \
        は最も近いものを採る)のつまみを自動で合わせる(20〜30 秒)。distortion・chorus・reverb: true でそのエフェクトも探す。返り値: instrument・\
        params・distance(compare_sounds と同じ目安)・verified_distance(トラックのエフェクトも通した距離)・\
        variants_tried。生楽器・サンプル特有の質感は近づくが一致しない(続け方は get_guide sound_match)。音源がこの 3 \
        つ以外のトラックでは replace_device: true が必要。"
    )]
    async fn match_sound(
        &self,
        params: Parameters<MatchSoundParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("match_sound");
        let p = params.0;
        let source = match (&p.clip_id, &p.file) {
            (Some(c), None) => crate::sound::SoundSource::Clip(
                glaux_core::ClipId::parse(c).map_err(|e| e.to_string())?,
            ),
            (None, Some(f)) => crate::sound::SoundSource::File(std::path::PathBuf::from(f)),
            _ => {
                return Err(
                    "目標の音は clip_id / file のどちらか 1 つを指定してください".to_owned(),
                )
            }
        };
        let track_id = glaux_core::TrackId::parse(&p.track_id).map_err(|e| e.to_string())?;
        let (project, _) = self.handle.get_project_shared().await?;
        let track = project
            .track(&track_id)
            .ok_or_else(|| format!("トラックが見つかりません: {track_id}"))?;
        if track.kind != glaux_core::TrackKind::Midi {
            return Err(format!("「{}」は MIDI トラックではありません", track.name));
        }
        let is_synth = match &track.device {
            None => true,
            Some(d) => matches!(
                &d.source,
                glaux_core::PluginSource::Builtin { name }
                    if matches!(name.as_str(), "subtractive" | "fm" | "wavetable")
            ),
        };
        if !is_synth && !p.replace_device.unwrap_or(false) {
            return Err(format!(
                "「{}」の音源は内蔵の subtractive / fm / wavetable ではありません。置き換えてよければ replace_device: true を付けてください",
                track.name
            ));
        }
        let instrument = match p.instrument.as_deref().unwrap_or("auto") {
            "auto" => None,
            other => Some(
                glaux_engine::sound_match::FitInstrument::parse(other).ok_or_else(|| {
                    format!("instrument は auto / subtractive / fm / wavetable: {other}")
                })?,
            ),
        };
        let match_fx = crate::sound::MatchFx {
            distortion: p.distortion.unwrap_or(false),
            chorus: p.chorus.unwrap_or(false),
            reverb: p.reverb.unwrap_or(false),
        };
        let current = track.device.clone();
        let track_name = track.name.clone();
        let dir = self.handle.project_dir().await?;
        let max_seconds = p
            .max_seconds
            .unwrap_or(if instrument.is_none() { 30.0 } else { 20.0 });
        let (outcome, label) = tokio::task::spawn_blocking({
            let project = project.clone();
            let dir = dir.clone();
            let source = source.clone();
            move || -> Result<_, String> {
                let target = crate::sound::load(&project, std::path::Path::new(&dir), &source)?;
                let label = target.label.clone();
                Ok((
                    crate::sound::match_sound(&target, instrument, match_fx, max_seconds),
                    label,
                ))
            }
        })
        .await
        .map_err(|e| e.to_string())??;
        let device = crate::sound::matched_device(&outcome, current.as_ref());
        let mut cmds = vec![glaux_core::Command::SetDevice {
            track: track_id.clone(),
            device: Some(device),
        }];
        for effect in crate::sound::matched_effects(&outcome) {
            cmds.push(glaux_core::Command::AddEffect {
                track: track_id.clone(),
                effect,
                index: None,
            });
        }
        let edit_label = glaux_core::tr!(
            "{label}に似せて「{track_name}」の音色を自動調整",
            "Auto-match the sound of \"{track_name}\" to {label}"
        );
        let command = if cmds.len() == 1 {
            cmds.remove(0)
        } else {
            glaux_core::Command::batch(edit_label.clone(), cmds)
        };
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, edit_label).await?;
        // トラックのエフェクトも通して鳴らし、目標とどれだけ近いか確かめる
        let (project, _) = self.handle.get_project_shared().await?;
        let (pitch, hold) = (outcome.pitch, outcome.hold);
        let verified = tokio::task::spawn_blocking(move || -> Result<f32, String> {
            let dirp = std::path::Path::new(&dir);
            let target = crate::sound::load(&project, dirp, &source)?;
            let mut mine =
                crate::sound::render_note(&project, dirp, &track_id, pitch, 100, hold as f64)?;
            // 目標と同じ長さで比べる(試し鳴らしは余韻の分だけ長い)
            let secs = target.frames.len() as f32 / target.sample_rate;
            mine.frames.truncate((secs * mine.sample_rate) as usize);
            Ok(glaux_engine::sound_match::compare(
                &target.frames,
                target.sample_rate,
                &mine.frames,
                mine.sample_rate,
            )
            .total)
        })
        .await
        .map_err(|e| e.to_string())?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        v["match"] = crate::sound::match_json(&outcome);
        v["target"] = json!(label);
        if let Ok(d) = verified {
            v["verified_distance"] = json!((d as f64 * 1000.0).round() / 1000.0);
        }
        Ok(JsonText(v))
    }

    #[tool(
        description = "目標の音(音声クリップ・音声ファイル)に近い CLAP プラグインのプリセットを探す。プリセットを 1 \
        音ずつ鳴らした索引を使う(初回は数分かかるので index_seconds で区切って作り足す。indexed < total なら、\
        まだ探していないプリセットがある)。category で絞ると速い。候補は load_plugin_preset(id)で読み込み、\
        refine_plugin_params・compare_sounds で詰める。内蔵シンセで作れる音なら match_sound が速い。"
    )]
    async fn find_similar_presets(
        &self,
        params: Parameters<FindSimilarPresetsParams>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("find_similar_presets");
        let p = params.0;
        let source = match (&p.clip_id, &p.file) {
            (Some(c), None) => crate::sound::SoundSource::Clip(
                glaux_core::ClipId::parse(c).map_err(|e| e.to_string())?,
            ),
            (None, Some(f)) => crate::sound::SoundSource::File(std::path::PathBuf::from(f)),
            _ => {
                return Err(
                    "目標の音は clip_id / file のどちらか 1 つを指定してください".to_owned(),
                )
            }
        };
        let track_id = glaux_core::TrackId::parse(&p.track_id).map_err(|e| e.to_string())?;
        let (project, _) = self.handle.get_project_shared().await?;
        let dir = self.handle.project_dir().await?;
        let v = tokio::task::spawn_blocking(move || {
            crate::preset_index::similar_json(
                &project,
                std::path::Path::new(&dir),
                &source,
                &track_id,
                p.category.as_deref(),
                p.limit.unwrap_or(5),
                std::time::Duration::from_secs(p.index_seconds.unwrap_or(60).min(600)),
                &mut |_| {},
            )
        })
        .await
        .map_err(|e| e.to_string())??;
        Ok(JsonText(v))
    }

    #[tool(
        description = "CLAP 音源のつまみを目標の音に自動で合わせる(既定 20 秒)。今の音色から出発して、params(名前の部分一致)\
        か、音の役割 profile(auto / edm_bass / lead / pad / pluck / fx)に応じて選んだつまみを動かす。find_similar_presets → load_plugin_preset の後に詰めるのに使う。返り値: \
        changed・profile・initial_distance → distance・verdict。つまみとして公開されていない設定(LFO のテンポ同期・\
        モジュレーションの割り当て)は変えられない(動きは modulate で付ける)。"
    )]
    async fn refine_plugin_params(
        &self,
        params: Parameters<RefinePluginParamsParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("refine_plugin_params");
        let p = params.0;
        let source = match (&p.clip_id, &p.file) {
            (Some(c), None) => crate::sound::SoundSource::Clip(
                glaux_core::ClipId::parse(c).map_err(|e| e.to_string())?,
            ),
            (None, Some(f)) => crate::sound::SoundSource::File(std::path::PathBuf::from(f)),
            _ => {
                return Err(
                    "目標の音は clip_id / file のどちらか 1 つを指定してください".to_owned(),
                )
            }
        };
        let track_id = glaux_core::TrackId::parse(&p.track_id).map_err(|e| e.to_string())?;
        let (project, _) = self.handle.get_project_shared().await?;
        let dir = self.handle.project_dir().await?;
        let wanted = p.params.unwrap_or_default();
        let profile =
            glaux_engine::sound_match::FitProfile::parse(p.profile.as_deref().unwrap_or("auto"))?;
        let max_seconds = p.max_seconds.unwrap_or(20.0);
        let refined = tokio::task::spawn_blocking({
            let track_id = track_id.clone();
            move || -> Result<_, String> {
                let target = crate::sound::load(&project, std::path::Path::new(&dir), &source)?;
                crate::preset_index::refine_params(
                    &project,
                    &track_id,
                    &target,
                    &wanted,
                    profile,
                    max_seconds,
                )
            }
        })
        .await
        .map_err(|e| e.to_string())??;
        let mut v = refined.json;
        if refined.commands.is_empty() {
            v["note"] = json!("今の値のままが最も近かったため、つまみは変えませんでした");
            return Ok(JsonText(v));
        }
        let label = glaux_core::tr!(
            "「{}」の CLAP のつまみを目標の音に合わせる({} 個)",
            "Match the CLAP knobs of \"{}\" to the target sound ({} params)",
            v["track"].as_str().unwrap_or(""),
            refined.commands.len()
        );
        let author = self.author(&ctx);
        let command = glaux_core::Command::batch(label.clone(), refined.commands);
        let (entry_id, m) = self.apply_checked(command, author, label).await?;
        let mut out = mutated_json(&m);
        out["entry_id"] = json!(entry_id);
        out["refine"] = v;
        Ok(JsonText(out))
    }

    #[tool(
        description = "音声(clip_id か file)のテンポ・拍・小節頭・拍子を推定する(半分 / 倍の候補とテンポの揺れも)。\
        取り込んだ音声を曲のテンポに合わせる・ループの頭をそろえるのに使う。読み方は get_guide reference。"
    )]
    async fn analyze_beats(&self, params: Parameters<AnalyzeBeatsParams>) -> ToolResult {
        let _activity = self.handle.begin_activity("analyze_beats");
        let p = params.0;
        let source = match (&p.clip_id, &p.file) {
            (Some(c), None) => crate::sound::SoundSource::Clip(
                glaux_core::ClipId::parse(c).map_err(|e| e.to_string())?,
            ),
            (None, Some(f)) => crate::sound::SoundSource::File(std::path::PathBuf::from(f)),
            _ => return Err("clip_id / file のどちらか 1 つを指定してください".to_owned()),
        };
        let (project, _) = self.handle.get_project_shared().await?;
        let dir = self.handle.project_dir().await?;
        let v = tokio::task::spawn_blocking(move || -> Result<Value, String> {
            let sound = crate::sound::load(&project, std::path::Path::new(&dir), &source)?;
            let r = crate::sound::beats(&sound)?;
            serde_json::to_value(&r).map_err(|e| e.to_string())
        })
        .await
        .map_err(|e| e.to_string())??;
        Ok(JsonText(v))
    }

    #[tool(
        description = "参考曲(clip_id か file)の構成を解析する: 区間の境目と繰り返し(A・B・C…)、役割(イントロ・サビなど)、\
        区間ごとの音量・明るさ・和音の目安、テンポ・拍子・調。構成と起伏だけを写し、メロディや音は写さない。読み方は \
        get_guide reference。"
    )]
    async fn analyze_reference(&self, params: Parameters<AnalyzeBeatsParams>) -> ToolResult {
        let _activity = self.handle.begin_activity("analyze_reference");
        let p = params.0;
        let source = match (&p.clip_id, &p.file) {
            (Some(c), None) => crate::sound::SoundSource::Clip(
                glaux_core::ClipId::parse(c).map_err(|e| e.to_string())?,
            ),
            (None, Some(f)) => crate::sound::SoundSource::File(std::path::PathBuf::from(f)),
            _ => return Err("clip_id / file のどちらか 1 つを指定してください".to_owned()),
        };
        let (project, _) = self.handle.get_project_shared().await?;
        let dir = self.handle.project_dir().await?;
        let v = tokio::task::spawn_blocking(move || -> Result<Value, String> {
            let sound = crate::sound::load(&project, std::path::Path::new(&dir), &source)?;
            crate::sound::reference_structure(&sound)
        })
        .await
        .map_err(|e| e.to_string())??;
        Ok(JsonText(v))
    }

    #[tool(
        description = "参考曲(clip_id か file)の骨組みを数で読む: テンポの変化・拍子・最初の小節頭・チューニングのずれ・調・\
        小節ごとの和音・ノリ(groove: ハネ・揺れ・密度)。旋律や和音の並びはそのまま写さない。読み方と使い方は get_guide \
        reference。"
    )]
    async fn analyze_reference_skeleton(
        &self,
        params: Parameters<AnalyzeBeatsParams>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("analyze_reference_skeleton");
        let p = params.0;
        let source = match (&p.clip_id, &p.file) {
            (Some(c), None) => crate::sound::SoundSource::Clip(
                glaux_core::ClipId::parse(c).map_err(|e| e.to_string())?,
            ),
            (None, Some(f)) => crate::sound::SoundSource::File(std::path::PathBuf::from(f)),
            _ => return Err("clip_id / file のどちらか 1 つを指定してください".to_owned()),
        };
        let (project, _) = self.handle.get_project_shared().await?;
        let dir = self.handle.project_dir().await?;
        let v = tokio::task::spawn_blocking(move || -> Result<Value, String> {
            let sound = crate::sound::load(&project, std::path::Path::new(&dir), &source)?;
            let sk = crate::recon::analyze(&sound.frames, sound.sample_rate, Default::default())?;
            Ok(crate::recon::skeleton_json(
                &sk,
                &sound.label,
                Some((&sound.frames, sound.sample_rate)),
            ))
        })
        .await
        .map_err(|e| e.to_string())??;
        Ok(JsonText(v))
    }

    #[tool(
        description = "参考曲(参考曲のトラックの音声クリップ)からパートを音符に起こしてトラックにする。曲のテンポ・\
        拍子を参考曲の格子にして区間の印も置く。人が起こすよう頼んだときだけ使う。使い方は get_guide reference。\
        開発中の実験的な機能で、テンポ・和音・音符に間違いが多い(結果を伝えるときはそう添える)。"
    )]
    async fn transcribe_reference(
        &self,
        params: Parameters<TranscribeReferenceParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("transcribe_reference");
        let p = params.0;
        let cid = glaux_core::ClipId::parse(&p.clip_id).map_err(|e| e.to_string())?;
        let parts = p.parts.unwrap_or_else(|| {
            [
                ("歌・旋律", crate::recon::PartKind::Melody, 53),
                ("ベース", crate::recon::PartKind::Bass, 33),
                ("ピアノ", crate::recon::PartKind::Poly, 0),
                ("ドラム", crate::recon::PartKind::Drums, 0),
            ]
            .into_iter()
            .map(|(n, k, pr)| crate::recon::PartRequest {
                spec: crate::recon::PartSpec {
                    name: n.to_owned(),
                    kind: k,
                    program: Some(pr),
                    role: None,
                },
                source: None,
                // 和音は推定した和音から組み立てる(実際の曲で、音符を起こすより和声が合った)
                from_chords: k == crate::recon::PartKind::Poly,
            })
            .collect()
        });
        if parts.is_empty() {
            return Err("parts が空です".to_owned());
        }
        let opts = crate::recon::GridOptions {
            downbeat_shift: p.downbeat_shift.unwrap_or(0),
            tempo_factor: p.tempo_factor.unwrap_or(1.0),
            beats_per_bar: p.beats_per_bar,
            no_pickup: p.no_pickup,
            keep_intro: None,
        };
        let (project, _) = self.handle.get_project_shared().await?;
        let dir = self.handle.project_dir().await?;
        let quantize = p.quantize.unwrap_or(0.5);
        let timbre = crate::recon_timbre::TimbreOptions::resolve(p.auto_timbre, None, &parts);
        let sections = p.sections.unwrap_or(true);
        let n = parts.len();
        let into = p.into_song;
        let importing = into.is_some();
        let (cmds, counts, transpose) =
            tokio::task::spawn_blocking(move || -> Result<_, String> {
                let dir = std::path::Path::new(&dir);
                if let Some(imp) = &into {
                    return crate::recon::import_commands(
                        &project, dir, &cid, &opts, &parts, quantize, &timbre, imp,
                    );
                }
                let (mut cmds, counts) = crate::recon::transcribe_commands(
                    &project, dir, &cid, &opts, &parts, quantize, &timbre,
                )?;
                if sections {
                    let (sk, frames, sr) = crate::recon::clip_skeleton(&project, dir, &cid)?;
                    if let Some((plan, _)) = crate::recon::resolve_grid(&sk, &frames, sr, &opts) {
                        cmds.extend(crate::recon::section_commands(&frames, sr, &plan));
                    }
                }
                Ok((cmds, counts, 0))
            })
            .await
            .map_err(|e| e.to_string())??;
        let label = if importing {
            glaux_core::tr!(
                "参考曲から {n} パートを取り込む",
                "Import {n} parts from the reference"
            )
        } else {
            glaux_core::tr!(
                "参考曲から {n} パートを起こす",
                "Transcribe {n} parts from the reference"
            )
        };
        let author = self.author(&ctx);
        let (entry_id, m) = self
            .apply_checked(
                glaux_core::Command::batch(label.clone(), cmds),
                author,
                label,
            )
            .await?;
        let mut out = mutated_json(&m);
        out["entry_id"] = json!(entry_id);
        out["parts"] = json!(counts);
        if importing {
            out["transpose"] = json!(transpose);
        }
        Ok(JsonText(out))
    }

    #[tool(
        description = "自分の曲を参考曲(clip_id か file)と同じ条件で測って比べる: 音量・音色の釣り合い・広がり・ダイナミクス・ノリ。\
        before = 参考曲、after = 自分の曲。サビどうしなど同じ役割の区間を ref_start_sec / ref_end_sec と start_tick / \
        end_tick で選ぶと確か。読み方は get_guide reference。"
    )]
    async fn compare_with_reference(
        &self,
        params: Parameters<CompareWithReferenceParams>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("compare_with_reference");
        let p = params.0;
        let source = match (&p.clip_id, &p.file) {
            (Some(c), None) => crate::sound::SoundSource::Clip(
                glaux_core::ClipId::parse(c).map_err(|e| e.to_string())?,
            ),
            (None, Some(f)) => crate::sound::SoundSource::File(std::path::PathBuf::from(f)),
            _ => return Err("clip_id / file のどちらか 1 つを指定してください".to_owned()),
        };
        let range = match (p.start_tick, p.end_tick) {
            (None, None) => None,
            (s, e) => {
                let start = s.unwrap_or(0);
                let end = e.unwrap_or(u64::MAX);
                if end <= start {
                    return Err("end_tick は start_tick より大きくすること".to_owned());
                }
                Some((glaux_core::Tick(start), glaux_core::Tick(end)))
            }
        };
        if let (Some(a), Some(b)) = (p.ref_start_sec, p.ref_end_sec) {
            if b <= a {
                return Err("ref_end_sec は ref_start_sec より大きくすること".to_owned());
            }
        }
        let (project, _) = self.handle.get_project_shared().await?;
        let dir = self.handle.project_dir().await?;
        let v = tokio::task::spawn_blocking(move || -> Result<Value, String> {
            let dir = std::path::Path::new(&dir);
            let _job = glaux_engine::budget::heavy();
            let all = crate::sound::load_stereo_source(&project, dir, &source)?;
            let rate = crate::sound::RENDER_RATE;
            let cut = |sec: Option<f64>, default: usize| -> usize {
                sec.map_or(default, |s| {
                    ((s.max(0.0) * rate) as usize * 2).min(all.len())
                })
            };
            let (a, b) = (cut(p.ref_start_sec, 0), cut(p.ref_end_sec, all.len()));
            let reference = &all[a.min(b)..b];
            let bank = glaux_engine::SampleBank::for_offline(&project, dir);
            let song =
                glaux_engine::analyze::render_song_for_analysis(&project, None, range, &bank)
                    .map_err(|e| e.to_string())?;
            let cmp = glaux_engine::analyze::compare_with_reference(reference, &song)
                .map_err(|e| e.to_string())?;
            // ノリ: 参考曲は拍の推定から、自分の曲はテンポの格子から
            let mono: Vec<f32> = reference.chunks(2).map(|c| (c[0] + c[1]) * 0.5).collect();
            let ref_groove = crate::recon::analyze(&mono, rate as f32, Default::default())
                .ok()
                .and_then(|sk| sk.groove);
            let start_sec = range.map_or(0.0, |(s, _)| project.tempo_map.tick_to_seconds(s));
            let song_groove = crate::recon::song_groove(&project, &song, start_sec);
            let mut v = serde_json::to_value(&cmp).map_err(|e| e.to_string())?;
            v["groove"] = json!({"reference": ref_groove, "song": song_groove});
            Ok(v)
        })
        .await
        .map_err(|e| e.to_string())??;
        Ok(JsonText(v))
    }

    #[tool(
        description = "CLAP プラグイン(音源なら track_id、エフェクトなら fx_id)のプリセットを一覧する。filter・category(返り値の \
        categories から)で絞る。つまみに出ない設定(LFO のテンポ同期・モジュレーション)も入っているので、\
        動きのある音はまずここから探して load_plugin_preset で読み込む。0 件なら、人にプリセットのフォルダを\
        設定 → オーディオで足してもらうか、プラグインの画面で選んでもらうか、つまみで作る。"
    )]
    async fn list_plugin_presets(&self, params: Parameters<ListPluginPresetsParams>) -> ToolResult {
        let _activity = self.handle.begin_activity("list_plugin_presets");
        let p = params.0;
        let track_id = plugin_owner(p.track_id.as_deref(), p.fx_id.as_deref())?;
        let (project, _) = self.handle.get_project_shared().await?;
        let v = tokio::task::spawn_blocking(move || {
            crate::clap_presets::list(
                &project,
                &track_id,
                p.filter.as_deref(),
                p.category.as_deref(),
                p.limit.unwrap_or(50),
                p.rescan.unwrap_or(false),
            )
        })
        .await
        .map_err(|e| e.to_string())??;
        Ok(JsonText(v))
    }

    #[tool(
        description = "CLAP プラグイン(音源なら track_id、エフェクトなら fx_id)にプリセットを読み込む。音色が丸ごと入れ替わり、\
        set_param で上書きしていた値は消える。読み込み後は list_params で主なつまみを確かめ、必要なら微調整する。"
    )]
    async fn load_plugin_preset(
        &self,
        params: Parameters<LoadPluginPresetParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("load_plugin_preset");
        let p = params.0;
        let track_id = plugin_owner(p.track_id.as_deref(), p.fx_id.as_deref())?;
        let (project, _) = self.handle.get_project_shared().await?;
        let (command, label, name) = tokio::task::spawn_blocking(move || {
            crate::clap_presets::load_command(&project, &track_id, &p.preset)
        })
        .await
        .map_err(|e| e.to_string())??;
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, label).await?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        v["preset"] = json!(name);
        Ok(JsonText(v))
    }

    #[tool(
        description = "プラグイン(音源なら track_id、エフェクトなら fx_id)の中の、つまみに出ない設定を見る・変える。\
        まず action: \"inspect\" で形式と今の配線を見る。Vital は set_modulation・remove_modulation(LFO などの配線)・\
        set_lfo_shape・set_wavetable・list_wavetables・patch、Surge XT は配線と patch、ほかは中身が JSON / XML なら patch だけ。\
        opaque_binary(Serum など)は変えられない。変更は実際のプラグインに読ませて確かめ、受け付けられなければ\
        エラーで曲は変わらない。履歴 1 件。params の書き方は get_guide clap。"
    )]
    async fn plugin_state(
        &self,
        params: Parameters<PluginStateParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        use crate::plugin_state::{edit_command, inspect, list_wavetables, Action};
        let _activity = self.handle.begin_activity("plugin_state");
        let p = params.0;
        let filter = p.filter.filter(|f| !f.trim().is_empty());
        let action = match Action::parse(&p.action)? {
            Action::ListWavetables => {
                let v = tokio::task::spawn_blocking(move || list_wavetables(filter.as_deref()))
                    .await
                    .map_err(|e| e.to_string())?;
                return Ok(JsonText(v));
            }
            Action::Inspect => None,
            Action::Edit(a) => Some(a),
        };
        let owner = plugin_owner(p.track_id.as_deref(), p.fx_id.as_deref())?;
        let (project, _) = self.handle.get_project_shared().await?;
        let Some(action) = action else {
            let v =
                tokio::task::spawn_blocking(move || inspect(&project, &owner, filter.as_deref()))
                    .await
                    .map_err(|e| e.to_string())??;
            return Ok(JsonText(v));
        };
        let args = p.params.unwrap_or_default();
        let (command, label, info) =
            tokio::task::spawn_blocking(move || edit_command(&project, &owner, action, &args))
                .await
                .map_err(|e| e.to_string())??;
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, label).await?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        if let (Some(v), Value::Object(info)) = (v.as_object_mut(), info) {
            v.extend(info);
        }
        Ok(JsonText(v))
    }

    #[tool(
        description = "SoundFont ライブラリを一覧する。引数なしで .sf2 の一覧と SFZ の楽器(sfz)・取得できる無料の SFZ 音源(packs)、\
        file を渡すとそのプリセット一覧(bank / preset / 名前)。ピアノ・ストリングス・\
        ブラスなど本物っぽい楽器が欲しいときは、まずここを見て set_soundfont_instrument で設定する。.sf2 が無い・packs \
        が installed: false のときは、AI からは取得せず、ユーザーに画面での入れ方を案内する(get_guide instruments)。"
    )]
    async fn list_soundfonts(&self, params: Parameters<ListSoundfontsParams>) -> ToolResult {
        let _activity = self.handle.begin_activity("list_soundfonts");
        let dir = glaux_engine::sf2::default_dir();
        match params.0.file {
            None => {
                // SFZ のフォルダを 4 段まで見て回る(ほかの要求を止めないよう包む)
                let sfz_dir = glaux_engine::sfz::default_dir();
                Ok(JsonText(cpu_bound(|| {
                    json!({
                        "dir": dir.to_string_lossy(),
                        "files": glaux_engine::sf2::list_files(&dir),
                        "sfz_dir": sfz_dir.to_string_lossy(),
                        "sfz": glaux_engine::sfz::list_files(&sfz_dir),
                        "packs": crate::sfz_packs::status(&sfz_dir),
                    })
                })))
            }
            Some(file) => {
                let font = tokio::task::spawn_blocking({
                    let path = dir.join(&file);
                    move || glaux_engine::sf2::load_font(&path)
                })
                .await
                .map_err(|e| e.to_string())??;
                Ok(JsonText(json!({
                    "file": file,
                    "presets": glaux_engine::sf2::list_presets(&font),
                })))
            }
        }
    }

    #[tool(
        description = "トラックの音源を SoundFont のプリセットか SFZ の楽器にする(list_soundfonts で確かめたものを渡す)。GM の目安: 0 \
        = ピアノ、24 / 25 = ギター(ナイロン / スチール)、30 = 歪みギター、32〜39 = ベース、40 = バイオリン、48 = \
        ストリングス、56 = トランペット、73 = フルート。ドラムは bank 128。SFZ は soundfont / bank / preset の代わりに \
        sfz を渡し、返り値の controls(調整つまみ)を sfz_cc で上書きする(sfz を省くと今の SFZ のつまみだけ変える)。"
    )]
    async fn set_soundfont_instrument(
        &self,
        params: Parameters<SetSoundfontParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("set_soundfont_instrument");
        let p = params.0;
        let track_id = glaux_core::TrackId::parse(&p.track_id).map_err(|e| e.to_string())?;
        let (project, _) = self.handle.get_project_shared().await?;
        let track = project
            .track(&track_id)
            .ok_or_else(|| format!("track not found: {track_id}"))?;

        // 今の SFZ(sfz を省いて sfz_cc だけ変えるとき)
        let current = track.device.as_ref().and_then(|d| match &d.source {
            glaux_core::PluginSource::Sfz { instrument, cc } => {
                Some((instrument.clone(), cc.clone(), d.params.clone()))
            }
            _ => None,
        });
        let sfz_target = match (p.sfz, &p.sfz_cc, &current) {
            // 新しく選ぶときは、カタログの音源なら推奨の調整つまみを付ける
            (Some(s), _, _) => {
                let cc = crate::sfz_packs::default_cc(&s);
                Some((s, cc, glaux_core::ParamMap::new()))
            }
            (None, Some(_), Some(c)) => Some(c.clone()),
            (None, Some(_), None) => {
                return Err(
                    "sfz_cc は SFZ の音源のトラックにだけ使えます(sfz も渡してください)".into(),
                )
            }
            _ => None,
        };
        if let Some((sfz, old_cc, params)) = sfz_target {
            let cc: std::collections::BTreeMap<u8, u8> = match &p.sfz_cc {
                Some(m) => m
                    .iter()
                    .map(|(k, v)| {
                        k.trim()
                            .parse::<u8>()
                            .ok()
                            .filter(|n| *n < 128)
                            .map(|n| (n, (*v).min(127)))
                            .ok_or_else(|| format!("sfz_cc の CC 番号が正しくありません: {k}"))
                    })
                    .collect::<Result<_, _>>()?,
                None => old_cc,
            };
            // 事前検証: 読み込めて、鳴らせるゾーンがあること
            let dir = glaux_engine::sfz::default_dir();
            let (zones, controls) = tokio::task::spawn_blocking({
                let (sfz, cc) = (sfz.clone(), cc.clone());
                move || -> Result<_, String> {
                    let z = glaux_engine::sfz::load_instrument(
                        &dir,
                        &sfz,
                        &cc,
                        &mut Default::default(),
                    )?;
                    Ok((z.len(), glaux_engine::sfz::controls(&dir, &sfz)?))
                }
            })
            .await
            .map_err(|e| e.to_string())??;
            let label = if current.as_ref().is_some_and(|c| c.0 == sfz) {
                glaux_core::tr!(
                    "{} の SFZ「{sfz}」の調整つまみを変更",
                    "Change the controls of SFZ \"{sfz}\" on {}",
                    track.name
                )
            } else {
                glaux_core::tr!(
                    "{} の音源を「{sfz}」(SFZ)に変更",
                    "Set the instrument of {} to \"{sfz}\" (SFZ)",
                    track.name
                )
            };
            let command = Command::SetDevice {
                track: track_id,
                device: Some(glaux_core::Device {
                    source: glaux_core::PluginSource::Sfz {
                        instrument: sfz.clone(),
                        cc: cc.clone(),
                    },
                    params,
                }),
            };
            let author = self.author(&ctx);
            let (entry_id, m) = self.apply_checked(command, author, label).await?;
            let mut v = mutated_json(&m);
            v["entry_id"] = json!(entry_id);
            v["sfz"] = json!(sfz);
            v["zones"] = json!(zones);
            v["sfz_cc"] = json!(cc);
            v["controls"] = json!(controls);
            return Ok(JsonText(v));
        }
        let (Some(soundfont), Some(bank), Some(preset)) = (p.soundfont, p.bank, p.preset) else {
            return Err("soundfont・bank・preset の 3 つ(または sfz)を指定してください".into());
        };

        // 事前検証: フォントとプリセットの存在(音が出ない設定を防ぐ)
        let dir = glaux_engine::sf2::default_dir();
        let preset_name = tokio::task::spawn_blocking({
            let path = dir.join(&soundfont);
            move || -> Result<String, String> {
                let font = glaux_engine::sf2::load_font(&path)?;
                glaux_engine::sf2::list_presets(&font)
                    .into_iter()
                    .find(|m| m.bank == bank && m.preset == preset)
                    .map(|m| m.name)
                    .ok_or_else(|| format!("プリセットがありません: bank={bank} preset={preset}"))
            }
        })
        .await
        .map_err(|e| e.to_string())??;

        let label = glaux_core::tr!(
            "{} の音源を「{preset_name}」(SoundFont)に変更",
            "Set the instrument of {} to \"{preset_name}\" (SoundFont)",
            track.name
        );
        let command = Command::SetDevice {
            track: track_id,
            device: Some(glaux_core::Device {
                source: glaux_core::PluginSource::Sf2 {
                    soundfont,
                    bank,
                    preset,
                },
                params: glaux_core::ParamMap::new(),
            }),
        };
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, label).await?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        v["preset_name"] = json!(preset_name);
        Ok(JsonText(v))
    }

    #[tool(
        description = "音声ファイルを取り込み、トラックの音源を sampler にする(ノートは root からのピッチ変換で鳴る。\
        実録の質感が欲しいときに)。音程のある素材は root にサンプルの実音を指定する(例: A3 の単音ギターなら 57)。\
        instrument: \"granular\" で、素材から粒を切り出して重ねるグラニュラー音源にする(声・環境音からパッド・きらめき)。\
        そのまま鳴らす音声は import_audio_clip。"
    )]
    async fn import_sample(
        &self,
        params: Parameters<ImportSampleParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("import_sample");
        let p = params.0;
        let track_id = glaux_core::TrackId::parse(&p.track_id).map_err(|e| e.to_string())?;
        let (project, _) = self.handle.get_project_shared().await?;
        let track = project
            .track(&track_id)
            .ok_or_else(|| format!("track not found: {track_id}"))?;

        let dir = self.handle.project_dir().await?;
        let imported = import_audio_blocking(dir, p.path.clone()).await?;

        let mut params_map = glaux_core::ParamMap::new();
        if let Some(root) = p.root {
            params_map.insert(
                "root".to_owned(),
                glaux_core::ParamValue::Int(root.min(127) as i64),
            );
        }
        // ステレオの素材は左右のまま鳴らす(つまみの既定はモノラルに合算 = 以前に取り込んだ音源の音を変えない)
        if imported.asset.channels >= 2 {
            params_map.insert("stereo".to_owned(), glaux_core::ParamValue::Bool(true));
        }
        let device = match p.instrument.as_deref().unwrap_or("sampler") {
            "sampler" => glaux_core::Device {
                source: glaux_core::PluginSource::Sampler {
                    asset: imported.id.clone(),
                },
                params: params_map,
            },
            "granular" => {
                // 音源がすでに granular なら素材(と root)だけ差し替える
                let mut d = match &track.device {
                    Some(d) if matches!(&d.source, glaux_core::PluginSource::Builtin { name } if name == "granular") => {
                        d.clone()
                    }
                    _ => glaux_core::Device::builtin("granular"),
                };
                if let Some(root) = params_map.get("root") {
                    d.params.insert("root".to_owned(), root.clone());
                }
                d.params.insert(
                    "sample".to_owned(),
                    glaux_core::ParamValue::Enum(imported.id.to_string()),
                );
                d
            }
            other => {
                return Err(format!(
                    "instrument は \"sampler\" か \"granular\" です(指定: {other})"
                ))
            }
        };
        let mut cmds = Vec::new();
        if !project.assets.contains_key(&imported.id) {
            cmds.push(Command::AddAsset {
                id: imported.id.clone(),
                asset: imported.asset.clone(),
            });
        }
        cmds.push(Command::SetDevice {
            track: track_id.clone(),
            device: Some(device),
        });
        let file_name = std::path::Path::new(&p.path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "sample".to_owned());
        let label = glaux_core::tr!(
            "{} にサンプル「{file_name}」を設定",
            "Set sample \"{file_name}\" on {}",
            track.name
        );
        let command = Command::batch(label.clone(), cmds);
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, label).await?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        v["asset_id"] = json!(imported.id);
        v["sample_rate"] = json!(imported.asset.sample_rate);
        v["frames"] = json!(imported.asset.frames);
        Ok(JsonText(v))
    }

    #[tool(
        description = "音声ファイルからウェーブテーブルを作り、トラックの内蔵 wavetable 音源の table にする。声・楽器の 1 音・\
        シンセの音から frames 枚を切り出し、時間とともに変わる音色を position(0 = 頭、1 = 終わり)で行き来できる。1 周期 \
        2048 点の配布形式の WAV はそのまま使う。高さの無い素材(打楽器・雑音)はざらついた音になる。加工するなら \
        make_wavetable。"
    )]
    async fn import_wavetable(
        &self,
        params: Parameters<ImportWavetableParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("import_wavetable");
        let p = params.0;
        let track_id = glaux_core::TrackId::parse(&p.track_id).map_err(|e| e.to_string())?;
        let (project, _) = self.handle.get_project_shared().await?;
        let track = project
            .track(&track_id)
            .ok_or_else(|| format!("track not found: {track_id}"))?;
        if track.kind != glaux_core::TrackKind::Midi {
            return Err(format!("「{}」は MIDI トラックではありません", track.name));
        }
        let dir = self.handle.project_dir().await?;
        let frames = p.frames.unwrap_or(16).clamp(2, 256) as usize;
        let path = p.path.clone();
        let t = tokio::task::spawn_blocking(move || {
            crate::assets::import_wavetable(
                std::path::Path::new(&dir),
                std::path::Path::new(&path),
                frames,
            )
        })
        .await
        .map_err(|e| e.to_string())??;

        // 音源がすでに wavetable なら table だけ差し替える(ほかの音作りは残す)
        let mut device = match &track.device {
            Some(d) if matches!(&d.source, glaux_core::PluginSource::Builtin { name } if name == "wavetable") => {
                d.clone()
            }
            _ => {
                let mut d = glaux_core::Device::builtin("wavetable");
                // 新しく選んだときと同じ「生きた音」寄りの初期値
                d.params
                    .insert("analog".to_owned(), glaux_core::ParamValue::Float(0.2));
                d.params
                    .insert("spread".to_owned(), glaux_core::ParamValue::Float(0.5));
                d
            }
        };
        device.params.insert(
            "table".to_owned(),
            glaux_core::ParamValue::Enum(t.imported.id.to_string()),
        );
        let mut cmds = Vec::new();
        if !project.assets.contains_key(&t.imported.id) {
            cmds.push(Command::AddAsset {
                id: t.imported.id.clone(),
                asset: t.imported.asset.clone(),
            });
        }
        cmds.push(Command::SetDevice {
            track: track_id.clone(),
            device: Some(device),
        });
        let file_name = std::path::Path::new(&p.path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "wavetable".to_owned());
        let label = glaux_core::tr!(
            "{} のウェーブテーブルを「{file_name}」から作る",
            "Build the wavetable of {} from \"{file_name}\"",
            track.name
        );
        let command = Command::batch(label.clone(), cmds);
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, label).await?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        v["asset_id"] = json!(t.imported.id);
        v["frames"] = json!(t.frames);
        v["as_is"] = json!(t.as_is);
        Ok(JsonText(v))
    }

    #[tool(
        description = "ウェーブテーブルを作り込み、トラックの内蔵 wavetable 音源の table にする。source(元: 定番の変化・倍音の設計図・\
        数式・音声・棚・今の作り方)に、keys(手で描く波形)と edits(加工の手順)を順に当てる。結果の \
        summary(位置ごとの明るさ・倍音の数・注意)で仕上がりを確かめる。直すとき・人が作り込んだテーブルを変えるときは \
        source: {kind: \"recipe\"}(描いた形と加工を残して足す)。save_as で棚にも置く。作り方の例は get_guide \
        instruments。"
    )]
    async fn make_wavetable(
        &self,
        params: Parameters<MakeWavetableParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("make_wavetable");
        let p = params.0;
        let track_id = glaux_core::TrackId::parse(&p.track_id).map_err(|e| e.to_string())?;
        let (project, _) = self.handle.get_project_shared().await?;
        let track = project
            .track(&track_id)
            .ok_or_else(|| format!("track not found: {track_id}"))?
            .clone();
        let dir = self.handle.project_dir().await?;
        let continuing = p.source.get("kind").and_then(Value::as_str) == Some("recipe");
        let mut recipe = if continuing {
            // 今のテーブルの作り方から続ける(音色エディタで描いた形・加工の入り切りを残す)
            let id = track
                .device
                .as_ref()
                .and_then(|d| match d.params.get("table") {
                    Some(glaux_core::ParamValue::Enum(v)) => glaux_core::AssetId::parse(v).ok(),
                    _ => None,
                })
                .ok_or("このトラックのテーブルは作ったものではありません(source に shape・builtin などを)")?;
            crate::wavetables::asset_recipe(&project, std::path::Path::new(&dir), &id).ok_or(
                "このトラックのテーブルには作り方が残っていません(source: current で今の形から作り直す)",
            )?
        } else {
            json!({ "source": p.source, "edits": [] })
        };
        if let Some(edits) = p.edits.clone() {
            match recipe.get_mut("edits").and_then(Value::as_array_mut) {
                Some(a) => a.extend(edits),
                None => recipe["edits"] = json!(edits),
            }
        }
        if let Some(f) = p.frames {
            recipe["frames"] = json!(f.clamp(2, 256));
        }
        if let Some(keys) = &p.keys {
            let frames = recipe
                .get("frames")
                .and_then(Value::as_u64)
                .unwrap_or(64)
                .max(2) as f32;
            let near = 0.5 / (frames - 1.0);
            let mut cur: Vec<Value> = recipe
                .get("keys")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            for (i, k) in keys.iter().enumerate() {
                let mut key =
                    crate::wavetables::key_of(k).map_err(|e| format!("keys[{i}]: {e}"))?;
                // 音色エディタと同じ 256 本に(画面で続きを描ける)
                key.amps.truncate(256);
                if let Some(ph) = key.phases.as_mut() {
                    ph.truncate(256);
                }
                cur.retain(|c| {
                    (c.get("pos").and_then(Value::as_f64).unwrap_or(-9.0) as f32 - key.pos).abs()
                        > near
                });
                let mut v = serde_json::to_value(&key).map_err(|e| e.to_string())?;
                v["who"] = json!("ai");
                cur.push(v);
            }
            cur.sort_by(|a, b| {
                let f = |x: &Value| x.get("pos").and_then(Value::as_f64).unwrap_or(0.0);
                f(a).total_cmp(&f(b))
            });
            recipe["keys"] = json!(cur);
        }
        if let Some(b) = p.blend {
            recipe["blend"] = json!(b.clamp(0.0, 0.5));
        }
        let save_as = p.save_as.clone();
        let note = p.note.clone().unwrap_or_default();
        let project2 = project.clone();
        let track2 = track.clone();
        let recipe2 = recipe.clone();
        let (cycles, imported, saved) = tokio::task::spawn_blocking(move || {
            let dir = std::path::Path::new(&dir);
            let ctx = crate::wavetables::Ctx {
                project: &project2,
                project_dir: dir,
                track: Some(&track2),
            };
            let cycles = crate::wavetables::build(&recipe2, &ctx)?;
            let imported = crate::wavetables::write_asset(dir, &cycles, Some(&recipe2))?;
            let saved = match &save_as {
                Some(name) => Some(crate::wavetables::save_library(
                    name,
                    &cycles,
                    &note,
                    Some(recipe2.clone()),
                )?),
                None => None,
            };
            Ok::<_, String>((cycles, imported, saved))
        })
        .await
        .map_err(|e| e.to_string())??;
        let cmds = crate::wavetables::set_table_commands(&project, &track, &imported)?;
        let label = glaux_core::tr!(
            "{} のウェーブテーブルを作る",
            "Build the wavetable of {}",
            track.name
        );
        let command = Command::batch(label.clone(), cmds);
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, label).await?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        v["asset_id"] = json!(imported.id);
        v["summary"] = crate::wavetables::summary_json(&cycles, 8);
        if let Some(s) = saved {
            v["saved_as"] = json!(s.name);
        }
        Ok(JsonText(v))
    }

    #[tool(
        description = "ウェーブテーブルの中身を数値で要約する(耳の代わりに仕上がりを確かめる): 位置ごとの音量・明るさ・倍音の数・\
        前の枚からの変わり方、急に変わる所、注意(notes)、作り方の手順(recipe)。track_id でその音源の今のテーブル、\
        library で棚のもの。定番の変化の一覧(shapes)も返す。"
    )]
    async fn describe_wavetable(&self, params: Parameters<DescribeWavetableParams>) -> ToolResult {
        let _activity = self.handle.begin_activity("describe_wavetable");
        let p = params.0;
        let rows = p.rows.unwrap_or(8).clamp(1, 32) as usize;
        let (project, _) = self.handle.get_project_shared().await?;
        let dir = self.handle.project_dir().await?;
        let dir = std::path::Path::new(&dir);
        // テーブルの WAV の読み込みと要約(ほかの要求を止めないよう包む)
        cpu_bound(|| {
            let (cycles, recipe, from) = match (&p.track_id, &p.library) {
                (Some(t), None) => {
                    let id = glaux_core::TrackId::parse(t).map_err(|e| e.to_string())?;
                    let track = project
                        .track(&id)
                        .ok_or_else(|| format!("track not found: {id}"))?;
                    let c = crate::wavetables::current_cycles(track, &project, dir)?;
                    let recipe = track
                        .device
                        .as_ref()
                        .and_then(|d| match d.params.get("table") {
                            Some(glaux_core::ParamValue::Enum(v)) => {
                                glaux_core::AssetId::parse(v).ok()
                            }
                            _ => None,
                        })
                        .and_then(|a| crate::wavetables::asset_recipe(&project, dir, &a));
                    (c, recipe, json!({ "track_id": t }))
                }
                (None, Some(name)) => {
                    let (c, meta) = crate::wavetables::load_library(name)?;
                    (c, meta.and_then(|m| m.recipe), json!({ "library": name }))
                }
                _ => return Err("track_id か library のどちらか 1 つを指定すること".to_owned()),
            };
            let mut v = crate::wavetables::summary_json(&cycles, rows);
            v["from"] = from;
            if let Some(r) = recipe {
                v["recipe"] = r;
            }
            v["shapes"] = crate::wavetables::shapes_json();
            Ok(JsonText(v))
        })
    }

    #[tool(
        description = "ウェーブテーブルの棚(全プロジェクト共通): list / save(track_id の今のテーブルを name で置く)/ load(name \
        をトラックの音源のテーブルにする)/ delete / export(WAV に書き出す。配布形式なので Serum などでも読める)。"
    )]
    async fn wavetable_library(
        &self,
        params: Parameters<WavetableLibraryParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("wavetable_library");
        let p = params.0;
        let need = |v: &Option<String>, what: &str| {
            v.clone()
                .ok_or_else(|| format!("{} には {what} を指定すること", p.action))
        };
        let (project, _) = self.handle.get_project_shared().await?;
        let dir_s = self.handle.project_dir().await?;
        let dir = std::path::Path::new(&dir_s);
        let track_of = |t: &str| -> Result<glaux_core::Track, String> {
            let id = glaux_core::TrackId::parse(t).map_err(|e| e.to_string())?;
            project
                .track(&id)
                .cloned()
                .ok_or_else(|| format!("track not found: {id}"))
        };
        match p.action.as_str() {
            "list" => Ok(JsonText(json!({
                "dir": crate::wavetables::library_dir().to_string_lossy(),
                "tables": cpu_bound(crate::wavetables::list_library),
            }))),
            "save" => {
                let name = need(&p.name, "name")?;
                let track = track_of(&need(&p.track_id, "track_id")?)?;
                let cycles =
                    cpu_bound(|| crate::wavetables::current_cycles(&track, &project, dir))?;
                let recipe = track
                    .device
                    .as_ref()
                    .and_then(|d| match d.params.get("table") {
                        Some(glaux_core::ParamValue::Enum(v)) => glaux_core::AssetId::parse(v).ok(),
                        _ => None,
                    })
                    .and_then(|a| crate::wavetables::asset_recipe(&project, dir, &a));
                let e = cpu_bound(|| {
                    crate::wavetables::save_library(
                        &name,
                        &cycles,
                        p.note.as_deref().unwrap_or(""),
                        recipe,
                    )
                })?;
                Ok(JsonText(json!({ "saved": e.name, "frames": e.frames })))
            }
            "load" => {
                let name = need(&p.name, "name")?;
                let track = track_of(&need(&p.track_id, "track_id")?)?;
                // 棚の WAV を読んで曲に写す(ほかの要求を止めないよう包む)
                let (cycles, imported) = cpu_bound(|| {
                    let (cycles, meta) = crate::wavetables::load_library(&name)?;
                    let recipe = meta.and_then(|m| m.recipe);
                    let imported = crate::wavetables::write_asset(dir, &cycles, recipe.as_ref())?;
                    Ok::<_, String>((cycles, imported))
                })?;
                let cmds = crate::wavetables::set_table_commands(&project, &track, &imported)?;
                let label = glaux_core::tr!(
                    "{} のウェーブテーブルを棚の「{name}」に",
                    "Set the wavetable of {} to \"{name}\" from the shelf",
                    track.name
                );
                let command = Command::batch(label.clone(), cmds);
                let author = self.author(&ctx);
                let (entry_id, m) = self.apply_checked(command, author, label).await?;
                let mut v = mutated_json(&m);
                v["entry_id"] = json!(entry_id);
                v["asset_id"] = json!(imported.id);
                v["summary"] = crate::wavetables::summary_json(&cycles, 8);
                Ok(JsonText(v))
            }
            "delete" => {
                let name = need(&p.name, "name")?;
                crate::wavetables::delete_library(&name)?;
                Ok(JsonText(json!({ "deleted": name })))
            }
            "export" => {
                let path = need(&p.path, "path")?;
                // テーブルを読んで WAV に書く(ほかの要求を止めないよう包む)
                let cycles = cpu_bound(|| {
                    let cycles = match (&p.track_id, &p.name) {
                        (Some(t), None) => {
                            crate::wavetables::current_cycles(&track_of(t)?, &project, dir)?
                        }
                        (None, Some(n)) => crate::wavetables::load_library(n)?.0,
                        _ => {
                            return Err("export には track_id か name のどちらか 1 つを".to_owned())
                        }
                    };
                    crate::wavetables::export_wav(&cycles, std::path::Path::new(&path))?;
                    Ok(cycles)
                })?;
                Ok(JsonText(json!({
                    "path": path,
                    "frames": glaux_dsp::wtedit::frame_count(&cycles),
                })))
            }
            other => Err(format!(
                "action は list / save / load / delete / export(got: {other})"
            )),
        }
    }

    #[tool(
        description = "音声ファイル(WAV / MP3 / FLAC / OGG / M4A)を音声クリップとして音声トラック(kind: \"audio\")に置く。ボーカル・\
        実録ギター・ループ素材など「そのまま鳴らす」音声はこれ(鍵盤で弾くワンショットは import_sample)。\
        元の速度で鳴る(曲のテンポに合わせるなら、置いた後に set_clip_stretch)。音声トラックがなければ先に \
        apply_commands の add_track で作る。"
    )]
    async fn import_audio_clip(
        &self,
        params: Parameters<ImportAudioClipParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("import_audio_clip");
        let p = params.0;
        let track_id = glaux_core::TrackId::parse(&p.track_id).map_err(|e| e.to_string())?;
        let (project, _) = self.handle.get_project_shared().await?;
        let dir = self.handle.project_dir().await?;
        let imported = import_audio_blocking(dir, p.path.clone()).await?;
        let file_name = std::path::Path::new(&p.path)
            .file_stem()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "audio".to_owned());
        let name = p.name.unwrap_or(file_name);
        let clip_id = glaux_core::ClipId::new();
        let start = glaux_core::Tick(p.start_tick.unwrap_or(0));
        let cmds = crate::assets::audio_clip_commands(
            &project,
            &track_id,
            &imported,
            clip_id.clone(),
            start,
            &name,
        )?;
        let track_name = project
            .track(&track_id)
            .map(|t| t.name.clone())
            .unwrap_or_default();
        let label = glaux_core::tr!(
            "{track_name} に音声クリップ「{name}」を配置",
            "Place audio clip \"{name}\" on {track_name}"
        );
        let command = Command::batch(label.clone(), cmds);
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, label).await?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        v["clip_id"] = json!(clip_id);
        v["asset_id"] = json!(imported.id);
        v["seconds"] = json!(imported.asset.frames as f64 / imported.asset.sample_rate as f64);
        Ok(JsonText(v))
    }

    #[tool(
        description = "音声クリップを譜起こしして、同じ位置・長さの MIDI クリップを作る。mode: \"melody\"(既定。鼻歌・歌・単音)\
        / \"poly\"(ピアノ・ギターの和音や伴奏入り)。ドラムは対象外。起こした後は analyze_harmony でキーを確かめ、\
        オクターブの誤検出や外れた音を整える(get_guide audio)。"
    )]
    async fn transcribe_audio(
        &self,
        params: Parameters<TranscribeAudioParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("transcribe_audio");
        let p = params.0;
        let clip_id = glaux_core::ClipId::parse(&p.clip_id).map_err(|e| e.to_string())?;
        let dest = match &p.dest_track_id {
            Some(id) => Some(glaux_core::TrackId::parse(id).map_err(|e| e.to_string())?),
            None => None,
        };
        let (project, _) = self.handle.get_project_shared().await?;
        let dir = self.handle.project_dir().await?;
        let mut opts = glaux_engine::transcribe::TranscribeOptions::default();
        if let Some(ms) = p.min_note_ms {
            opts.min_note_ms = ms.clamp(20.0, 2000.0);
        }
        // 推論(basic-pitch)は数秒かかるので、非同期の作業スレッドを占有しないよう別スレッドで
        let mode = crate::transcribe::TranscribeMode::parse(p.mode.as_deref())?;
        let quantize = p.quantize_ticks.unwrap_or(240);
        let t = tokio::task::spawn_blocking(move || {
            crate::transcribe::transcribe_clip_commands(
                &project,
                std::path::Path::new(&dir),
                &clip_id,
                dest.as_ref(),
                quantize,
                &opts,
                mode,
            )
        })
        .await
        .map_err(|e| e.to_string())??;
        let label = glaux_core::tr!(
            "音声クリップを譜起こし({} ノート)",
            "Transcribe audio clip ({} notes)",
            t.note_count
        );
        let command = Command::batch(label.clone(), t.commands);
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, label).await?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        v["clip_id"] = json!(t.clip_id);
        v["track_id"] = json!(t.track_id);
        v["created_track"] = json!(t.created_track);
        v["note_count"] = json!(t.note_count);
        Ok(JsonText(v))
    }

    #[tool(
        description = "音声クリップをパートに分け、パートごとの音声トラックを同じ位置・長さで直後に置く(元のトラックはミュート)。\
        method: \"builtin\"(既定。打楽器 / 音程楽器)/ \"demucs\"(ボーカル / ドラム / ベース / その他。\
        外部ツールが必要で、無ければエラーで案内が返る)。ベースだけ分けて譜起こし、ボーカルを抜いてオケにする、などに。"
    )]
    async fn separate_audio(
        &self,
        params: Parameters<SeparateAudioParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("separate_audio");
        let p = params.0;
        let clip_id = glaux_core::ClipId::parse(&p.clip_id).map_err(|e| e.to_string())?;
        let method = crate::stems::SeparateMethod::parse(p.method.as_deref())?;
        let (project, _) = self.handle.get_project_shared().await?;
        let dir = self.handle.project_dir().await?;
        let s = tokio::task::spawn_blocking(move || {
            crate::stems::separate_clip_commands(
                &project,
                std::path::Path::new(&dir),
                &clip_id,
                method,
            )
        })
        .await
        .map_err(|e| e.to_string())??;
        let names: Vec<&str> = s.tracks.iter().map(|(n, _)| n.as_str()).collect();
        let label = glaux_core::tr!(
            "音声クリップをパートに分離({})",
            "Separate audio clip into parts ({})",
            names.join(" / ")
        );
        let command = Command::batch(label.clone(), s.commands);
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, label).await?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        v["tracks"] = json!(s
            .tracks
            .iter()
            .map(|(name, id)| json!({ "part": name, "track_id": id }))
            .collect::<Vec<_>>());
        Ok(JsonText(v))
    }

    #[tool(
        description = "音声クリップの波形を編集する(元の素材は残り、1 回の undo で戻る)。action: trim_silence(頭の無音を切って音の頭を揃える)/ \
        silence_range(区間を無音に。息・雑音・要らない音)/ gain_range(区間だけ gain_db 増減)/ \
        spectral_edit(区間 × low_hz〜high_hz だけを下げる・上げる・そこだけ残す)/ \
        set_warp_markers(タイミング補正。今 from_tick で鳴る音を to_tick へ。間は音程を保って伸縮し、最初より前・最後より後ろも一緒にずれるので、\
        動かさない所は from = to で留める)/ clear_warp_markers / \
        bake_effects(トラックのエフェクトを波形に焼き込む。二重に掛からないよう、トラックの全クリップを焼いたらエフェクトを切り、\
        ほかのクリップが残るならエフェクト無しの新しいトラックへ移す)。クリップ全体の音量・フェードと曲線・伸縮の品質は replace_clip で。"
    )]
    async fn edit_audio_clip(
        &self,
        params: Parameters<EditAudioClipParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("edit_audio_clip");
        let p = params.0;
        let ids = p
            .clip_ids
            .iter()
            .map(|id| glaux_core::ClipId::parse(id).map_err(|e| e.to_string()))
            .collect::<Result<Vec<_>, _>>()?;
        let edit = crate::clip_edit::ClipEdit::parse(&crate::clip_edit::EditRequest {
            action: p.action,
            start_tick: p.start_tick,
            end_tick: p.end_tick,
            gain_db: p.gain_db,
            threshold_db: p.threshold_db,
            keep_timing: p.keep_timing.unwrap_or(false),
            track_fx: p.track_fx,
            low_hz: p.low_hz,
            high_hz: p.high_hz,
            mode: p.mode,
            warp: p.warp.unwrap_or_default(),
        })?;
        let (project, _) = self.handle.get_project_shared().await?;
        let dir = self.handle.project_dir().await?;
        let r = tokio::task::spawn_blocking(move || {
            crate::clip_edit::edit_clips(&project, std::path::Path::new(&dir), &ids, &edit)
        })
        .await
        .map_err(|e| e.to_string())??;
        let command = Command::batch(r.label.clone(), r.commands);
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, r.label).await?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        v["clip_ids"] = json!(r.clips);
        if !r.new_tracks.is_empty() {
            v["new_track_ids"] = json!(r.new_tracks);
        }
        if !r.bypassed.is_empty() {
            v["effects_bypassed_track_ids"] = json!(r.bypassed);
        }
        Ok(JsonText(v))
    }

    // ---- 音色プリセット ----------------------------------------------------
    // 「音源 + エフェクトチェーン」をパッチとして設定ディレクトリに保存し、
    // 曲プロジェクトをまたいで再利用する。

    #[tool(
        description = "保存済みの音色プリセット(音源 + エフェクト一式。全プロジェクト共通)を一覧する。音作りを頼まれたら、\
        まず使える音がないかここを見る。"
    )]
    async fn list_presets(&self) -> ToolResult {
        let _activity = self.handle.begin_activity("list_presets");
        let (_, version) = self.handle.get_project().await?;
        Ok(JsonText(json!({
            "project_version": version,
            "presets": crate::presets::list(&crate::presets::default_dir()),
        })))
    }

    #[tool(
        description = "トラックの今の音(音源 + エフェクト + 層 + マクロ)を名前を付けてプリセットに保存する。別の曲でも load_preset \
        で呼び出せる。description に用途と音の特徴を書く(後で選ぶ手掛かりになる)。"
    )]
    async fn save_preset(&self, params: Parameters<SavePresetParams>) -> ToolResult {
        let _activity = self.handle.begin_activity("save_preset");
        let p = params.0;
        let track_id = glaux_core::TrackId::parse(&p.track_id).map_err(|e| e.to_string())?;
        let (project, version) = self.handle.get_project_shared().await?;
        let track = project
            .track(&track_id)
            .ok_or_else(|| format!("track not found: {track_id}"))?;
        let preset = crate::presets::save(
            &crate::presets::default_dir(),
            track,
            &p.name,
            p.description,
            p.overwrite.unwrap_or(false),
        )?;
        Ok(JsonText(json!({
            "project_version": version,
            "saved": preset.name,
            "instrument": match &preset.device.source {
                glaux_core::PluginSource::Builtin { name } => name.clone(),
                other => format!("{other:?}"),
            },
            "effect_count": preset.effects.len(),
        })))
    }

    #[tool(
        description = "プリセットをトラックに適用する(音源を差し替え、エフェクトチェーンもプリセットの内容で置き換える)。微調整は \
        list_params で現在値を見てから set_param。"
    )]
    async fn load_preset(
        &self,
        params: Parameters<LoadPresetParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("load_preset");
        let p = params.0;
        let track_id = glaux_core::TrackId::parse(&p.track_id).map_err(|e| e.to_string())?;
        let (project, _) = self.handle.get_project_shared().await?;
        let track = project
            .track(&track_id)
            .ok_or_else(|| format!("track not found: {track_id}"))?;
        let preset = crate::presets::load(&crate::presets::default_dir(), &p.name)?;
        let label = glaux_core::tr!(
            "{} にプリセット「{}」を適用",
            "Apply preset \"{1}\" to {0}",
            track.name,
            preset.name
        );
        let cmds = crate::presets::apply_commands(track, &preset);
        let command = Command::batch(label.clone(), cmds);
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, label).await?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        v["applied"] = json!(preset.name);
        Ok(JsonText(v))
    }

    #[tool(
        description = "プリセットをライブラリから削除する(undo できない)。ユーザーに頼まれたときだけ使う。"
    )]
    async fn delete_preset(&self, params: Parameters<DeletePresetParams>) -> ToolResult {
        let _activity = self.handle.begin_activity("delete_preset");
        let name = params.0.name;
        crate::presets::remove(&crate::presets::default_dir(), &name)?;
        Ok(JsonText(json!({ "deleted": name })))
    }

    // ---- エフェクトのプリセット ------------------------------------------
    // エフェクト 1 つ分(種類 + パラメータ + メモ)を曲をまたいで使い回す。

    #[tool(
        description = "保存済みのエフェクトのプリセット(エフェクト 1 つ分。音色のプリセットとは別)を一覧する。エフェクトを足す前に、\
        使える設定がないかここを見る。"
    )]
    async fn list_effect_presets(&self) -> ToolResult {
        let _activity = self.handle.begin_activity("list_effect_presets");
        Ok(JsonText(json!({
            "effect_presets": crate::fx_presets::list(&crate::fx_presets::default_dir()),
        })))
    }

    #[tool(
        description = "トラック(またはマスター)のエフェクト 1 つを、名前を付けてプリセットに保存する。別の曲でも load_effect_preset \
        で呼び出せる。note に音の特徴と用途を書く。"
    )]
    async fn save_effect_preset(&self, params: Parameters<SaveEffectPresetParams>) -> ToolResult {
        let _activity = self.handle.begin_activity("save_effect_preset");
        let p = params.0;
        let target = crate::fx_presets::Target::parse(&p.target)?;
        let fx_id = glaux_core::FxId::parse(&p.fx_id).map_err(|e| e.to_string())?;
        let (project, version) = self.handle.get_project_shared().await?;
        let (effect, owner) = crate::fx_presets::find_effect(&project, &target, &fx_id)?;
        let preset = crate::fx_presets::save(
            &crate::fx_presets::default_dir(),
            effect,
            &p.name,
            p.note,
            Some(owner),
            p.overwrite.unwrap_or(false),
        )?;
        Ok(JsonText(json!({
            "project_version": version,
            "saved": preset.name,
        })))
    }

    #[tool(
        description = "エフェクトのプリセットをトラック(またはマスター)に足す。parked: true なら鳴らさずに「外してある」状態で置く。\
        微調整は list_params で現在値を見てから set_param。"
    )]
    async fn load_effect_preset(
        &self,
        params: Parameters<LoadEffectPresetParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("load_effect_preset");
        let p = params.0;
        let target = crate::fx_presets::Target::parse(&p.target)?;
        let (project, _) = self.handle.get_project_shared().await?;
        let preset = crate::fx_presets::load(&crate::fx_presets::default_dir(), &p.name)?;
        let (command, fx_id) = crate::fx_presets::add_command(
            &project,
            &target,
            &preset,
            p.index,
            p.parked.unwrap_or(false),
            None,
        )?;
        let label = glaux_core::tr!(
            "エフェクトのプリセット「{}」を追加",
            "Add effect preset \"{}\"",
            preset.name
        );
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, label).await?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        v["fx_id"] = json!(fx_id);
        Ok(JsonText(v))
    }

    #[tool(
        description = "エフェクトのプリセットをライブラリから削除する(undo できない)。ユーザーに頼まれたときだけ使う。"
    )]
    async fn delete_effect_preset(&self, params: Parameters<DeletePresetParams>) -> ToolResult {
        let _activity = self.handle.begin_activity("delete_effect_preset");
        let name = params.0.name;
        crate::fx_presets::remove(&crate::fx_presets::default_dir(), &name)?;
        Ok(JsonText(json!({ "deleted": name })))
    }

    #[tool(
        description = "作業の定石・手順・測定値の読み方を読む。その分野の作業を始める前に読む(曲を作るときは最初に workflow)。topic: \
        commands(apply_commands の書き方)/ workflow(曲を作る工程と点検表)/ revise(直し方・案の出し方)/ melody / \
        groove(ノリ・変拍子・動き)/ arrangement(構成と展開)/ instruments(音源の選び方)/ sound_design(音作り)/ genres / \
        expression(奏法と表情)/ mix(エフェクト・バランス・解析の読み方)/ mastering / audio(音声・MIDI・\
        譜面の取り込みと書き出し)/ reference(参考曲)/ sound_match(似た音)/ clap(プラグイン)。user: \
        で始まるトピックはユーザーが書いた定石で、一覧にあればその分野の作業の前に必ず読み、組み込みの定石より優先する。\
        省略で一覧。"
    )]
    async fn get_guide(&self, params: Parameters<GetGuideParams>) -> ToolResult {
        let _activity = self.handle.begin_activity("get_guide");
        let user_dir = crate::guide::user_dir();
        match params.0.topic.as_deref() {
            None => Ok(JsonText(json!({
                "topics": crate::guide::TOPICS
                    .iter()
                    .map(|(name, title, _)| json!({ "topic": name, "title": title }))
                    .chain(
                        crate::guide::user_topics(&user_dir)
                            .into_iter()
                            .map(|(name, title)| json!({ "topic": name, "title": title, "user": true })),
                    )
                    .collect::<Vec<_>>(),
                "user_guides_dir": user_dir.to_string_lossy(),
            }))),
            Some(t) => crate::guide::guide(t)
                .or_else(|| crate::guide::user_guide(&user_dir, t))
                .map(|text| JsonText(json!({ "topic": t, "guide": text })))
                .ok_or_else(|| {
                    let names: Vec<String> = crate::guide::TOPICS
                        .iter()
                        .map(|(n, _, _)| n.to_string())
                        .chain(
                            crate::guide::user_topics(&user_dir)
                                .into_iter()
                                .map(|(n, _)| n),
                        )
                        .collect();
                    format!("topic は {} のいずれか(got: {t})", names.join(" / "))
                }),
        }
    }

    #[tool(
        description = "前に見た位置からの変更を要約する(get_project を読み直して比べずに済む)。since に最後に見た履歴エントリ \
        ID(apply_commands の entry_id など)を渡す。返り値 clips にクリップごとのノートの追加・削除・変更の数と ID(最新 \
        30 個まで)、tracks / effects に操作の種類、global にテンポ・拍子・セクション・マスターの操作。中身は \
        get_project(clip_ids)で読む。"
    )]
    async fn get_changes(&self, params: Parameters<GetChangesParams>) -> ToolResult {
        let _activity = self.handle.begin_activity("get_changes");
        let p = params.0;
        if let Some(a) = p.author.as_deref() {
            if !matches!(a, "human" | "ai" | "system") {
                return Err(format!(
                    "author は human / ai / system のいずれか(got: {a})"
                ));
            }
        }
        let since = match p.since.as_deref() {
            Some(s) => Some(EntryId::parse(s).map_err(|e| e.to_string())?),
            None => None,
        };
        let limit = if since.is_some() { 1000 } else { 20 };
        let entries = flatten(self.handle.get_entries(since, limit).await)?;
        let entries: Vec<&glaux_core::HistoryEntry> = entries
            .iter()
            .filter(|e| match p.author.as_deref() {
                None => true,
                Some("human") => matches!(e.author, Author::Human),
                Some("ai") => matches!(e.author, Author::Ai { .. }),
                Some(_) => matches!(e.author, Author::System),
            })
            .collect();
        let (project, version) = self.handle.get_project_shared().await?;
        let mut v = crate::changes::summarize(&entries, &project);
        v["project_version"] = json!(version);
        Ok(JsonText(v))
    }

    // ---- 構成の編集 ------------------------------------------------------
    // クリップ・ノートを 1 つずつ組み立てずに済むよう、サーバー側で絶対値のコマンド列を作る(Batch 1 件)。

    #[tool(
        description = "クリップを複製する(ID は振り直す)。to_tick(最初のクリップの置き場所)か offset_ticks(ずらし量)で位置を指定。\
        両方省略すると、選んだ範囲の直後に続けて置く(「サビをもう 1 回」は、サビのクリップを全トラックぶん渡すだけ)。\
        返り値 clips に新しいクリップ ID。"
    )]
    async fn duplicate_clips(
        &self,
        params: Parameters<DuplicateClipsParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("duplicate_clips");
        let p = params.0;
        if p.clip_ids.is_empty() {
            return Err("clip_ids が空です".to_owned());
        }
        let ids = p
            .clip_ids
            .iter()
            .map(|s| glaux_core::ClipId::parse(s).map_err(|e| e.to_string()))
            .collect::<Result<Vec<_>, _>>()?;
        let track = match &p.track_id {
            Some(t) => Some(glaux_core::TrackId::parse(t).map_err(|e| e.to_string())?),
            None => None,
        };
        let (project, _) = self.handle.get_project_shared().await?;
        let clips: Vec<_> = project
            .tracks
            .iter()
            .flat_map(|t| t.clips.iter())
            .filter(|c| ids.contains(&c.id))
            .collect();
        if clips.len() != ids.len() {
            return Err("見つからないクリップがあります(get_project で ID を確認)".to_owned());
        }
        let min_start = clips.iter().map(|c| c.start.0).min().unwrap_or(0);
        let max_end = clips.iter().map(|c| c.end().0).max().unwrap_or(0);
        let offset = match (p.to_tick, p.offset_ticks) {
            (Some(to), _) => to as i64 - min_start as i64,
            (None, Some(o)) => o,
            (None, None) => (max_end - min_start) as i64,
        };
        let made = glaux_core::arrange::duplicate_clips(&project, &ids, offset, track.as_ref())?;
        let new_ids: Vec<String> = made.iter().map(|(id, _)| id.to_string()).collect();
        let label = glaux_core::tr!("クリップ {} 個を複製", "Duplicate {} clips", made.len());
        let command = Command::batch(label.clone(), made.into_iter().map(|(_, c)| c).collect());
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, label).await?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        v["clips"] = json!(new_ids);
        Ok(JsonText(v))
    }

    #[tool(
        description = "bar 小節目の頭に count 小節の空白を挿入する。後ろのクリップ・テンポ・拍子・セクション・\
        オートメーションをまとめてずらし、またぐクリップは分割する。「間奏を 4 小節足して」\
        はこれで空けてから中身を書く。"
    )]
    async fn insert_bars(
        &self,
        params: Parameters<BarsParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("insert_bars");
        let p = params.0;
        let (project, _) = self.handle.get_project_shared().await?;
        let (at, len) = glaux_core::arrange::bar_range(&project, p.bar, p.count)
            .ok_or("bar と count は 1 以上")?;
        let cmds = glaux_core::arrange::insert_time(&project, at, len);
        let label = glaux_core::tr!(
            "{} 小節目に {} 小節を挿入",
            "Insert {1} bars at bar {0}",
            p.bar,
            p.count
        );
        self.apply_arrangement(cmds, label, at, len, &ctx).await
    }

    #[tool(
        description = "bar 小節目から count 小節を削除して後ろを詰める。範囲内のクリップとテンポ・拍子・セクション・\
        オートメーションの点は消え、範囲にかかるクリップは外側だけ残る。"
    )]
    async fn delete_bars(
        &self,
        params: Parameters<BarsParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("delete_bars");
        let p = params.0;
        let (project, _) = self.handle.get_project_shared().await?;
        let (from, len) = glaux_core::arrange::bar_range(&project, p.bar, p.count)
            .ok_or("bar と count は 1 以上")?;
        let cmds = glaux_core::arrange::delete_time(&project, from, len);
        let label = glaux_core::tr!(
            "{} 小節目から {} 小節を削除",
            "Delete {1} bars from bar {0}",
            p.bar,
            p.count
        );
        self.apply_arrangement(cmds, label, from, len, &ctx).await
    }

    #[tool(
        description = "トラックを音声にする(フリーズ)。自分のエフェクト・音量・パン・\
        オートメーションとセンド先の響き込みで描き出し(マスターは通さない)、音声トラックとして直後に置き、\
        元のトラックはミュートする。重いトラックを軽くする、CLAP 音源の曲をゲーム(Godot)で鳴らせるようにするのに。\
        時間がかかる。"
    )]
    async fn bounce_track(
        &self,
        params: Parameters<BounceTrackParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("bounce_track");
        let track_id = glaux_core::TrackId::parse(&params.0.track_id).map_err(|e| e.to_string())?;
        let (project, _) = self.handle.get_project_shared().await?;
        let dir = self.handle.project_dir().await?;
        let b = tokio::task::spawn_blocking(move || {
            let dir = std::path::Path::new(&dir);
            let bank = glaux_engine::SampleBank::for_offline(&project, dir);
            crate::bounce::bounce_track(&project, dir, &track_id, &bank)
        })
        .await
        .map_err(|e| e.to_string())??;
        let command = Command::batch(b.label.clone(), b.commands);
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, b.label).await?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        v["new_track"] = json!(b.new_track);
        v["seconds"] = json!((b.seconds * 100.0).round() / 100.0);
        Ok(JsonText(v))
    }

    #[tool(
        description = "トラック(の範囲)を描き出し、内蔵 sampler の音源にする(リサンプリング)。作ったフレーズ・和音を鍵盤で弾き直す、\
        slices でチョップする、ループして伸ばすのに。自分のエフェクト・オートメーション・\
        センド先の響き込み(マスターは通さない)。置き先を省略すると直後に新しい MIDI トラックを作り、\
        元のトラックは残す(mute_source で消音)。元と同じ大きさになるのは、強さ 127 で root を弾いたとき。"
    )]
    async fn resample_to_sampler(
        &self,
        params: Parameters<ResampleParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("resample_to_sampler");
        let p = params.0;
        let track_id = glaux_core::TrackId::parse(&p.track_id).map_err(|e| e.to_string())?;
        let target = p
            .target_track_id
            .as_deref()
            .map(glaux_core::TrackId::parse)
            .transpose()
            .map_err(|e| e.to_string())?;
        let req = crate::bounce::ResampleRequest {
            start: glaux_core::Tick(p.start_tick.unwrap_or(0)),
            end: p.end_tick.map(glaux_core::Tick),
            target,
            root: p.root.unwrap_or(60).min(127),
            slices: p.slices.unwrap_or(0).min(64),
            mute_source: p.mute_source.unwrap_or(false),
        };
        let (project, _) = self.handle.get_project_shared().await?;
        let dir = self.handle.project_dir().await?;
        let r = tokio::task::spawn_blocking(move || {
            let dir = std::path::Path::new(&dir);
            let bank = glaux_engine::SampleBank::for_offline(&project, dir);
            crate::bounce::resample_to_sampler(&project, dir, &track_id, &req, &bank)
        })
        .await
        .map_err(|e| e.to_string())??;
        let command = Command::batch(r.label.clone(), r.commands);
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, r.label).await?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        v["sampler_track"] = json!(r.track);
        v["asset_id"] = json!(r.asset);
        v["seconds"] = json!((r.seconds * 100.0).round() / 100.0);
        Ok(JsonText(v))
    }

    #[tool(
        description = "曲を WAV / FLAC に書き出す(形式・サンプルレート・ビット数・範囲を選べる)。loudness_lufs で音量の目標(配信なら \
        -14。True Peak が -1 dBTP を超える所はリミッタで抑える)、stems: true でトラックごと(マスターを通さない)。\
        返り値の loudness・True Peak・PLR・limiter_db(1 dB 程度を超えるなら目標が大きすぎるか、\
        ミックスのピークが強すぎる)・streaming で音量を確かめて報告する。"
    )]
    async fn export_audio(&self, params: Parameters<crate::export::ExportRequest>) -> ToolResult {
        let _activity = self.handle.begin_activity("export_audio");
        let req = params.0;
        let (project, _) = self.handle.get_project_shared().await?;
        let dir = self.handle.project_dir().await?;
        let v = tokio::task::spawn_blocking(move || {
            let dir = std::path::Path::new(&dir);
            let bank = glaux_engine::SampleBank::for_offline(&project, dir);
            crate::export::run(&project, dir, &req, &bank)
        })
        .await
        .map_err(|e| e.to_string())??;
        Ok(JsonText(v))
    }

    #[tool(
        description = "MIDI ファイル(.mid)を読み込み、パートごとに新しいトラックを末尾に足す(ノート・音色〈GM〉・音量・パン・マーカー)。\
        音源は内蔵の楽器(10ch は drum)か、soundfont を渡すとその GM プリセット。読み込んだら get_project \
        で中身と音源を確かめ、必要なら音色を整える。"
    )]
    async fn import_midi(
        &self,
        params: Parameters<crate::midi::ImportMidiRequest>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("import_midi");
        let req = params.0;
        let (project, _) = self.handle.get_project_shared().await?;
        let imp = tokio::task::spawn_blocking(move || crate::midi::import_file(&project, &req))
            .await
            .map_err(|e| e.to_string())??;
        let command = Command::batch(imp.label.clone(), imp.commands);
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, imp.label).await?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        v["tempo_set"] = json!(imp.tempo_set);
        v["tracks"] = json!(imp
            .tracks
            .iter()
            .map(|(id, name, notes)| json!({ "track_id": id, "name": name, "notes": notes }))
            .collect::<Vec<_>>());
        Ok(JsonText(v))
    }

    #[tool(
        description = "MusicXML(.musicxml / .xml / .mxl)を読み込み、パートごと(段が複数あるパートは段ごと)に新しいトラックを末尾に足す。\
        MIDI より情報が多く、強弱記号・奏法・スラー・移調楽器・リハーサルマーク・拍子のまとまりも移す。\
        繰り返し記号は演奏の順に展開する(expand_repeats)。展開したこと・飛ばしたものは notes に入る。\
        移るものの詳しい一覧は get_guide audio。"
    )]
    async fn import_musicxml(
        &self,
        params: Parameters<crate::midi::ImportMidiRequest>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("import_musicxml");
        let req = params.0;
        let (project, _) = self.handle.get_project_shared().await?;
        let (imp, report) =
            tokio::task::spawn_blocking(move || crate::musicxml_in::import_file(&project, &req))
                .await
                .map_err(|e| e.to_string())??;
        let command = Command::batch(imp.label.clone(), imp.commands);
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, imp.label).await?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        v["tempo_set"] = json!(imp.tempo_set);
        v["tracks"] = json!(imp
            .tracks
            .iter()
            .map(|(id, name, notes)| json!({ "track_id": id, "name": name, "notes": notes }))
            .collect::<Vec<_>>());
        v["notes"] = json!(report);
        Ok(JsonText(v))
    }

    #[tool(
        description = "曲を MusicXML に書き出す(譜面ソフト MuseScore・Dorico などで開ける)。MIDI トラックごとに 1 パート・1 声部で、\
        位置と長さは 32 分の格子にそろえる。拍子の拍のまとまり・テンポ・調号(推定)も入る。"
    )]
    async fn export_musicxml(&self, params: Parameters<ExportMidiParams>) -> ToolResult {
        let _activity = self.handle.begin_activity("export_musicxml");
        let (project, _) = self.handle.get_project_shared().await?;
        let dir = self.handle.project_dir().await?;
        let path = params.0.path.map(|p| {
            if p.ends_with(".mid") {
                p.trim_end_matches(".mid").to_owned() + ".musicxml"
            } else {
                p
            }
        });
        // 全部のノートから組み立ててファイルに書く(ほかの要求を止めないよう包む)
        let v = cpu_bound(|| {
            crate::musicxml::export_file(&project, std::path::Path::new(&dir), path.as_deref())
        })?;
        Ok(JsonText(v))
    }

    #[tool(
        description = "曲を MIDI ファイル(SMF 1)に書き出す(ドラムは 10ch。テンポ・拍子・マーカー・音量・パンも入り、ループは展開する)。\
        ピッチカーブ・奏法・オートメーション・音色そのものは移らない。"
    )]
    async fn export_midi(&self, params: Parameters<ExportMidiParams>) -> ToolResult {
        let _activity = self.handle.begin_activity("export_midi");
        let (project, _) = self.handle.get_project_shared().await?;
        let dir = self.handle.project_dir().await?;
        // 全部のノートから組み立ててファイルに書く(ほかの要求を止めないよう包む)
        let v = cpu_bound(|| {
            crate::midi::export_file(
                &project,
                std::path::Path::new(&dir),
                params.0.path.as_deref(),
            )
        })?;
        Ok(JsonText(v))
    }

    async fn apply_arrangement(
        &self,
        cmds: Vec<Command>,
        label: String,
        start: u64,
        len: u64,
        ctx: &RequestContext<RoleServer>,
    ) -> ToolResult {
        if cmds.is_empty() {
            return Err("変更がありません(その位置より後ろに何もない)".to_owned());
        }
        let command = Command::batch(label.clone(), cmds);
        let author = self.author(ctx);
        let (entry_id, m) = self.apply_checked(command, author, label).await?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        v["start_tick"] = json!(start);
        v["length_ticks"] = json!(len);
        Ok(JsonText(v))
    }

    // ---- ノート便利ツール ------------------------------------------------
    // 「現在値を読んで絶対値に変換」をサーバー側で肩代わりする相対編集。
    // 中身はすべて UpdateNotes 1 コマンド = 1 回の undo で戻せる。

    #[tool(
        description = "クリップ内のノートを半音単位で移調する(+12 で 1 オクターブ上)。転調・オクターブ移動はこれを使い、update_notes \
        を組み立てない。音域(0..127)からはみ出す音は端に丸め、数を clamped で返す(付いたら意図どおりか確認する)。"
    )]
    async fn transpose_notes(
        &self,
        params: Parameters<TransposeNotesParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("transpose_notes");
        let p = params.0;
        let (clip, _len, notes, version) = self.load_notes(&p.clip_id, &p.note_ids).await?;
        if p.semitones == 0 {
            return Err("semitones が 0 です(変更なし)".to_owned());
        }
        let mut clamped = 0usize;
        let changes: Vec<_> = notes
            .iter()
            .map(|n| {
                let raw = n.pitch as i32 + p.semitones;
                let new = raw.clamp(0, 127) as u8;
                if raw != new as i32 {
                    clamped += 1;
                }
                (n, new)
            })
            .filter(|(n, new)| n.pitch != *new)
            .map(|(n, new)| glaux_core::NoteChange::new(n.id.clone()).pitch(new))
            .collect();
        let label = glaux_core::tr!(
            "{:+} 半音移調({} ノート)",
            "Transpose {:+} semitones ({} notes)",
            p.semitones,
            changes.len()
        );
        self.apply_note_changes(clip, changes, clamped, label, version, &ctx)
            .await
    }

    #[tool(
        description = "クリップ内のノートを時間方向に移動する(delta_ticks: 正で後ろ、負で前。960 = 4 分音符)。\
        クリップからはみ出す開始位置は端に丸め、数を clamped で返す(タイミングが崩れていないか確認する)。"
    )]
    async fn shift_notes(
        &self,
        params: Parameters<ShiftNotesParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("shift_notes");
        let p = params.0;
        let (clip, len, notes, version) = self.load_notes(&p.clip_id, &p.note_ids).await?;
        if p.delta_ticks == 0 {
            return Err("delta_ticks が 0 です(変更なし)".to_owned());
        }
        let max_pos = len.0.saturating_sub(1) as i64;
        let mut clamped = 0usize;
        // 小節の中で回す(拍の置き換え)
        let wrap = if p.wrap_in_bar.unwrap_or(false) {
            let cid = glaux_core::ClipId::parse(&p.clip_id).map_err(|e| e.to_string())?;
            let (project, _) = self.handle.get_project_shared().await?;
            let start = project.clip(&cid).map_or(0, |(_, c)| c.start.0);
            Some((
                start,
                glaux_core::meter::bar_meters(&project, start + len.0 + 1),
            ))
        } else {
            None
        };
        let changes: Vec<_> = notes
            .iter()
            .map(|n| {
                if let Some((start, meters)) = &wrap {
                    let abs = start + n.pos.0;
                    if let Some(m) = meters.iter().rev().find(|m| m.start <= abs) {
                        let rel = (abs - m.start) as i64;
                        let r = (rel + p.delta_ticks).rem_euclid(m.len.max(1) as i64);
                        let new = (m.start as i64 + r - *start as i64).clamp(0, max_pos) as u64;
                        return (n, new);
                    }
                }
                let raw = n.pos.0 as i64 + p.delta_ticks;
                let new = raw.clamp(0, max_pos) as u64;
                if raw != new as i64 {
                    clamped += 1;
                }
                (n, new)
            })
            .filter(|(n, new)| n.pos.0 != *new)
            .map(|(n, new)| glaux_core::NoteChange::new(n.id.clone()).pos(glaux_core::Tick(new)))
            .collect();
        let label = glaux_core::tr!(
            "{:+} tick 移動({} ノート)",
            "Move {:+} ticks ({} notes)",
            p.delta_ticks,
            changes.len()
        );
        self.apply_note_changes(clip, changes, clamped, label, version, &ctx)
            .await
    }

    #[tool(
        description = "グルーブの型を当てて打ち込みの機械っぽさを取る(楽器ごと・16 分の位置ごとのずれと強弱)。\
        型は人間のドラマーの集計(funk / hiphop / soul / rock / pop / jazz / latin / neworleans / afrobeat)\
        と電子音楽(house / techno / trap)。clip_ids で曲じゅうのクリップにまとめて当てる。ドラム以外は as_part(ベースは \
        kick、コードの刻みは hat)。誇張は逆効果なので既定値から。swing_notes の後に重ねるなら quantize 0。\
        ジャンルの目安・pocket_ms・humanize_ms・ループの扱い(unroll_loop)は get_guide groove。"
    )]
    async fn apply_groove(
        &self,
        params: Parameters<ApplyGrooveParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("apply_groove");
        let p = params.0;
        let style = glaux_core::groove::style(&p.style).ok_or_else(|| {
            let names: Vec<_> = glaux_core::groove::styles().iter().map(|s| s.0).collect();
            format!(
                "style が不明です({})。使えるもの: {}",
                p.style,
                names.join(" / ")
            )
        })?;
        let mut ids: Vec<String> = p.clip_id.clone().into_iter().collect();
        for c in p.clip_ids.iter().flatten() {
            if !ids.contains(c) {
                ids.push(c.clone());
            }
        }
        if ids.is_empty() {
            return Err("clip_id か clip_ids を指定してください".to_owned());
        }
        if p.note_ids.is_some() && ids.len() > 1 {
            return Err("note_ids は clip_id を 1 つだけ指定したときに使えます".to_owned());
        }
        let unroll = p.unroll_loop.unwrap_or(false);
        let humanize = p.humanize_ms.unwrap_or(0.0).clamp(0.0, 20.0);
        let (project, version) = self.handle.get_project_shared().await?;
        let mut commands = Vec::new();
        let mut clips_out = Vec::new();
        let mut total = 0usize;
        let mut shift_sum = 0.0;
        let mut shift_n = 0usize;
        let mut looped_kept = Vec::new();
        for (i, id) in ids.iter().enumerate() {
            let (clip_id, _, selected, _) = self.load_notes(id, &p.note_ids).await?;
            let (track, clip) = project.clip(&clip_id).ok_or("clip not found")?;
            let start = clip.start.0;
            let len = clip.length.0;
            // ループはほどいてから(繰り返しごとに違う揺れ)か、中身にそのまま当てる
            let mut unrolled_clip = None;
            let notes = match glaux_core::arrange::unroll_loop(clip) {
                Some(flat) if unroll => {
                    let wanted: Option<std::collections::HashSet<_>> = p
                        .note_ids
                        .as_ref()
                        .map(|_| selected.iter().map(|n| n.id.clone()).collect());
                    let notes: Vec<_> = flat
                        .notes()
                        .unwrap_or_default()
                        .iter()
                        .filter(|n| wanted.as_ref().is_none_or(|w| w.contains(&n.id)))
                        .cloned()
                        .collect();
                    unrolled_clip = Some(flat);
                    notes
                }
                Some(_) => {
                    looped_kept.push(clip_id.to_string());
                    selected
                }
                None => selected,
            };
            // ms → tick(クリップの頭のテンポで)
            let ticks_per_ms =
                glaux_core::PPQ as f64 * project.tempo_map.bpm_at(clip.start) / 60_000.0;
            let pocket = p
                .pocket_ms
                .clone()
                .unwrap_or_default()
                .into_iter()
                .map(|(k, v)| (k, v.clamp(-30.0, 30.0) * ticks_per_ms))
                .collect();
            let as_part = match &p.as_part {
                Some(x) => Some(x.clone()),
                None if is_drum_track(track) => None,
                None => Some("hat".to_owned()),
            };
            let opts = glaux_core::groove::GrooveOptions {
                quantize: p.quantize.unwrap_or(0.0),
                timing: p.timing.unwrap_or(1.0),
                velocity: p.velocity.unwrap_or(0.7),
                humanize_ticks: humanize * ticks_per_ms,
                pocket_ticks: pocket,
                as_part,
                // クリップごとに揺れの列を変える(同じ型のクリップが並んでも同じ揺れにならない)
                seed: p.seed.unwrap_or(1).wrapping_add(i as u64 * 7919),
            };
            let meters = glaux_core::meter::bar_meters(&project, start + len + 3840);
            let meter_of = |t: u64| {
                let i = meters.partition_point(|m| m.start <= t).saturating_sub(1);
                meters
                    .get(i)
                    .cloned()
                    .unwrap_or_else(|| glaux_core::meter::BarMeter::common(0))
            };
            let edits = glaux_core::groove::apply(&notes, start, len, style, &opts, &meter_of);
            for e in &edits {
                if let Some(n) = notes.iter().find(|n| n.id == e.id) {
                    shift_sum += (e.pos as f64 - n.pos.0 as f64).abs() / ticks_per_ms;
                    shift_n += 1;
                }
            }
            let changed = edits.len();
            total += changed;
            // 変わる音が無ければループはほどかない(ほどくだけの編集を残さない)
            let unrolled = changed > 0 && unrolled_clip.is_some();
            if let Some(flat) = unrolled_clip.filter(|_| unrolled) {
                commands.push(Command::ReplaceClip {
                    id: clip_id.clone(),
                    clip: flat,
                });
            }
            clips_out.push(json!({ "clip_id": clip_id, "changed": changed, "unrolled": unrolled }));
            if changed > 0 {
                commands.push(Command::UpdateNotes {
                    clip: clip_id,
                    changes: edits
                        .into_iter()
                        .map(|e| {
                            glaux_core::NoteChange::new(e.id)
                                .pos(glaux_core::Tick(e.pos))
                                .vel(e.vel)
                        })
                        .collect(),
                });
            }
        }
        let style_json = json!({ "name": p.style, "from_dataset": !style.handmade, "bpm": style.bpm,
                "locked": style.locked });
        if commands.is_empty() {
            return Ok(JsonText(json!({
                "project_version": version,
                "changed": 0,
                "note": "対象ノートはすべて変更不要でした",
                "style": style_json,
            })));
        }
        let label = if ids.len() == 1 {
            glaux_core::tr!(
                "{} のグルーブ({total} ノート)",
                "Groove: {} ({total} notes)",
                p.style
            )
        } else {
            glaux_core::tr!(
                "{} のグルーブ({} クリップ・{total} ノート)",
                "Groove: {} ({} clips, {total} notes)",
                p.style,
                ids.len()
            )
        };
        let command = if commands.len() == 1 {
            commands.pop().expect("1 つある")
        } else {
            Command::batch(label.clone(), commands)
        };
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, label).await?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        v["changed"] = json!(total);
        v["clips"] = json!(clips_out);
        v["mean_shift_ms"] = json!(if shift_n == 0 {
            0.0
        } else {
            (shift_sum / shift_n as f64 * 10.0).round() / 10.0
        });
        v["style"] = style_json;
        if !looped_kept.is_empty() && humanize > 0.0 {
            v["note"] = json!(format!(
                "ループのクリップ({})はループの中身に当てたので、揺れも毎回同じです。繰り返しごとに変えるなら unroll_loop: true",
                looped_kept.join(", ")
            ));
        }
        Ok(JsonText(v))
    }

    #[tool(
        description = "ドラムのクリップにゴーストノート(16 分の裏のごく弱いスネア)を足す。ファンク・ソウル・R&B・\
        ヒップホップの推進力に。density 0.3〜0.7 から。足した後に apply_groove で強弱とずれをそろえる。"
    )]
    async fn add_ghost_notes(
        &self,
        params: Parameters<AddGhostNotesParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("add_ghost_notes");
        let p = params.0;
        let name = p.style.unwrap_or_else(|| "funk".to_owned());
        let style =
            glaux_core::groove::style(&name).ok_or_else(|| format!("style が不明です({name})"))?;
        let (clip_id, len, notes, version) = self.load_notes(&p.clip_id, &None).await?;
        let (project, _) = self.handle.get_project_shared().await?;
        let (_, clip) = project.clip(&clip_id).ok_or("clip not found")?;
        let start = clip.start.0;
        let pitch = p.pitch.unwrap_or(38);
        let bar_of = bar_start_fn(&project, start + len.0);
        let pos = glaux_core::groove::ghost_positions(
            &notes,
            pitch,
            start,
            len.0,
            style,
            p.density.unwrap_or(0.5).clamp(0.0, 2.0),
            p.velocity.map(|v| v.clamp(1, 60)),
            p.seed.unwrap_or(1),
            &bar_of,
        );
        if pos.is_empty() {
            return Ok(JsonText(json!({ "project_version": version, "added": 0,
                "note": "足せる位置がありませんでした(density を上げるか、別の style を試す)" })));
        }
        let added = pos.len();
        let new_notes: Vec<glaux_core::Note> = pos
            .into_iter()
            .map(|(t, v)| glaux_core::Note {
                locked: false,
                id: glaux_core::NoteId::new(),
                pos: glaux_core::Tick(t),
                dur: glaux_core::Tick(120),
                pitch,
                vel: v,
                articulation: Default::default(),
                pitch_curve: vec![],
                glide_ms: None,
                vibrato: None,
                volume_curve: vec![],
                brightness_curve: vec![],
                condition: None,
            })
            .collect();
        let command = Command::AddNotes {
            clip: clip_id,
            notes: new_notes,
        };
        let label = glaux_core::tr!(
            "ゴーストノートを {added} 個({name} の置き方)",
            "{added} ghost notes ({name} placement)"
        );
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, label).await?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        v["added"] = json!(added);
        Ok(JsonText(v))
    }

    #[tool(
        description = "旋律を変形する(音程を計算して正確に): invert(反行)/ retrograde(逆行)/ transpose(音階の度数で移調)/ \
        sequence(反復進行。新しいノートを後ろへ写す)/ stretch(拡大・縮小)。音階は key に沿い、省略で曲から推定。\
        note_ids で動機だけを選ぶ。クリップの長さを越えるときは先に resize_clip。"
    )]
    async fn transform_notes(
        &self,
        params: Parameters<TransformNotesParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        use glaux_core::transform::{transform, Op};
        let _activity = self.handle.begin_activity("transform_notes");
        let p = params.0;
        let op = match p.op.as_str() {
            "invert" => Op::Invert { axis: p.axis },
            "retrograde" => Op::Retrograde,
            "transpose" => Op::TransposeDiatonic {
                steps: p.steps.ok_or("transpose には steps が要ります")?,
            },
            "sequence" => Op::Sequence {
                steps: p.steps.unwrap_or(0),
                times: p.times.unwrap_or(1),
                offset: p
                    .offset_beats
                    .map(|b| (b.max(0.0) * glaux_core::PPQ as f64).round() as u64),
            },
            "stretch" => Op::Stretch {
                factor: p.factor.ok_or("stretch には factor が要ります")?,
            },
            other => {
                return Err(format!(
                    "op が不正です({other})。invert / retrograde / transpose / sequence / stretch"
                ))
            }
        };
        let (clip_id, len, notes, version) = self.load_notes(&p.clip_id, &p.note_ids).await?;
        let (project, _) = self.handle.get_project_shared().await?;
        let (scale, key_name) = match &p.key {
            Some(k) => (parse_key(k)?, k.clone()),
            None => match cpu_bound(|| glaux_core::harmony::analyze(&project, None, None)).key {
                Some(k) => (
                    glaux_core::transform::Scale::new(glaux_core::harmony::scale_pitch_classes(
                        k.tonic, k.mode,
                    )),
                    format!("{}(推定)", k.name),
                ),
                None => (
                    glaux_core::transform::Scale::chromatic(),
                    "chromatic".to_owned(),
                ),
            },
        };
        let r = transform(&notes, len.0, &op, &scale, &mut glaux_core::NoteId::new)?;
        let n_changed = r.changes.len();
        let n_added = r.added.len();
        if n_changed == 0 && n_added == 0 {
            return Ok(JsonText(
                json!({ "project_version": version, "changed": 0, "note": "変わる音はありませんでした" }),
            ));
        }
        let mut cmds = Vec::new();
        if n_changed > 0 {
            cmds.push(Command::UpdateNotes {
                clip: clip_id.clone(),
                changes: r
                    .changes
                    .into_iter()
                    .map(|(id, pos, dur, pitch)| {
                        glaux_core::NoteChange::new(id)
                            .pos(glaux_core::Tick(pos))
                            .dur(glaux_core::Tick(dur))
                            .pitch(pitch)
                    })
                    .collect(),
            });
        }
        if n_added > 0 {
            cmds.push(Command::AddNotes {
                clip: clip_id,
                notes: r.added,
            });
        }
        let label = glaux_core::tr!(
            "旋律の変形 {}({key_name})",
            "Melody transform {} ({key_name})",
            p.op
        );
        let command = if cmds.len() == 1 {
            cmds.pop().expect("1 件")
        } else {
            Command::batch(label.clone(), cmds)
        };
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, label).await?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        v["changed"] = json!(n_changed);
        v["added"] = json!(n_added);
        v["key"] = json!(key_name);
        Ok(JsonText(v))
    }

    #[tool(
        description = "コード進行から伴奏を書く(新しいクリップを作り clip_id と各和音の実際の音を返す)。進行は記号(Am7 / G7(b9) / C/E)\
        か、key を付けてローマ数字。`|` で小節、空白で小節内を均等に分ける。積み方・声の数・音域に沿って、\
        声部の動きが小さく濁らない並びを計算するので、暗算で和音の MIDI 番号を書かずこれを使う。\
        積み方とリズムのジャンルごとの選び方は get_guide workflow。ずれ・強弱は後から apply_groove。"
    )]
    async fn write_chords(
        &self,
        params: Parameters<WriteChordsParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        use glaux_core::{chord, comp, voicing};
        let _activity = self.handle.begin_activity("write_chords");
        let p = params.0;
        let tid = glaux_core::TrackId::parse(&p.track_id).map_err(|e| e.to_string())?;
        let (project, _) = self.handle.get_project_shared().await?;
        // パートの計画があれば目安にする(鳴らさない・固定の区間には書かず、音域の帯へ寄せる)
        let part = self.part_plan(&p.track_id, p.follow_plan).await?;
        let no_part_plan = part.is_none() && p.follow_plan != Some(false);
        let track = project.track(&tid).ok_or("トラックが見つかりません")?;
        if track.kind != glaux_core::TrackKind::Midi {
            return Err("MIDI トラックを指定してください".to_owned());
        }
        let rhythm = comp::parse_rhythm(p.rhythm.as_deref().unwrap_or("sustain"))?;
        let style = match &p.style {
            Some(s) => voicing::Style::parse(s).ok_or_else(|| {
                format!(
                    "style は close / open / drop2 / drop3 / spread / shell / rootless / quartal(got: {s})"
                )
            })?,
            None => voicing::Style::Close,
        };
        // シェルは左手の音域(上の声部 D3〜G4、低音 E2〜G3)を既定に
        let (low, high) = match (&p.range, style) {
            (None, voicing::Style::Shell) => (50, 67),
            _ => parse_range(p.range.as_deref())?,
        };
        let top = match &p.top {
            Some(t) => {
                Some(chord::parse_note(t).ok_or_else(|| format!("top の音名が読めません: {t}"))?)
            }
            None => None,
        };
        let Layout {
            chords: chords_list,
            spans,
            span_bar,
            bar_list,
            clip_start,
            clip_len,
            n_bars,
        } = progression_layout(
            &project,
            &p.chords,
            p.key.as_deref(),
            p.repeat,
            p.bar,
            rhythm.is_none(),
        )?;
        // 範囲を指定しなければ、パートの計画の音域の帯
        let (low, high) = match (&p.range, &part) {
            (None, Some((_, pp))) => glaux_core::planfit::register_for_range(
                &project,
                pp,
                clip_start,
                clip_start + clip_len,
            )
            .unwrap_or((low, high)),
            _ => (low, high),
        };
        let voices = p.voices.map_or(4, |v| v as usize);
        let opts = voicing::Options {
            style,
            voices,
            low,
            high,
            top,
            bass: (p.bass.unwrap_or(false) || style == voicing::Style::Shell).then_some(
                if style == voicing::Style::Shell {
                    (40, 55)
                } else {
                    (36, 52)
                },
            ),
        };
        let voiced = voicing::voice_progression(&chords_list, &opts)?;
        let notes_per_chord: Vec<Vec<u8>> = voiced
            .iter()
            .map(|v| v.bass.into_iter().chain(v.upper.iter().copied()).collect())
            .collect();
        let ticks_per_ms = glaux_core::PPQ as f64
            * project.tempo_map.bpm_at(glaux_core::Tick(clip_start))
            / 60_000.0;
        let comp_opts = comp::CompOptions {
            gate: p.gate.unwrap_or(0.9).clamp(0.1, 1.0),
            velocity: p.velocity.unwrap_or(88).clamp(1, 127),
            strum_ticks: (p.strum_ms.unwrap_or(0.0).clamp(0.0, 80.0) * ticks_per_ms).round() as u64,
        };
        let articulation: glaux_core::Articulation = match &p.articulation {
            Some(a) => serde_json::from_value(json!(a)).map_err(|_| {
                format!(
                    "articulation は palm_mute / staccato / accent / legato / portamento / vibrato / bend / normal(got: {a})"
                )
            })?,
            None => Default::default(),
        };
        let meters = bar_meters_in(&project, clip_start, clip_len);
        let rendered = comp::render(
            &spans,
            &notes_per_chord,
            rhythm.as_deref(),
            &bar_list,
            &meters,
            &comp_opts,
        );
        let mut plan_fit = None;
        let mut clip = glaux_core::Clip::new_midi(
            glaux_core::ClipId::new(),
            p.name.clone().unwrap_or_else(|| "Chords".to_owned()),
            glaux_core::Tick(clip_start),
            glaux_core::Tick(clip_len),
        );
        let clip_id = clip.id.clone();
        if let Some(ns) = clip.notes_mut() {
            *ns = rendered
                .iter()
                .map(|n| glaux_core::Note {
                    locked: false,
                    id: glaux_core::NoteId::new(),
                    pos: glaux_core::Tick(n.pos),
                    dur: glaux_core::Tick(n.dur),
                    pitch: n.pitch,
                    vel: n.vel,
                    articulation,
                    pitch_curve: vec![],
                    glide_ms: None,
                    vibrato: None,
                    volume_curve: vec![],
                    brightness_curve: vec![],
                    condition: None,
                })
                .collect();
            ns.sort_by(|a, b| (a.pos, a.pitch, &a.id).cmp(&(b.pos, b.pitch, &b.id)));
            plan_fit = fit_to_plan(&project, &part, p.follow_plan, clip_start, ns, true);
        }
        // 返り値: 各和音の実際の音
        let mut summary = Vec::new();
        let mut motion = 0i32;
        let mut changes = 0i32;
        for (si, s) in spans.iter().enumerate() {
            let Some(ci) = s.chord else { continue };
            let v = &voiced[ci];
            if ci > 0 {
                let prev = &voiced[ci - 1];
                motion += prev
                    .upper
                    .iter()
                    .zip(&v.upper)
                    .map(|(a, b)| (*a as i32 - *b as i32).abs())
                    .sum::<i32>();
                changes += 1;
            }
            summary.push(json!({
                "bar": span_bar[si],
                "chord": chords_list[ci].name,
                "notes": v.upper.iter().map(|p| chord::note_name(*p)).collect::<Vec<_>>(),
                "bass": v.bass.map(chord::note_name),
            }));
        }
        let label = glaux_core::tr!(
            "コード進行({} 小節・{} 和音)",
            "Chord progression ({} bars, {} chords)",
            n_bars,
            chords_list.len()
        );
        let command = Command::AddClip { track: tid, clip };
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, label).await?;
        let mut out = mutated_json(&m);
        if let Some(f) = &plan_fit {
            out["plan"] = json!(f);
        }
        if no_part_plan {
            out["plan_hint"] = json!(NO_PART_PLAN_HINT);
        }
        out["entry_id"] = json!(entry_id);
        out["clip_id"] = json!(clip_id);
        out["bars"] = json!(n_bars);
        out["notes"] = json!(rendered.len());
        out["chords"] = json!(summary);
        out["mean_motion"] = json!(if changes == 0 {
            0.0
        } else {
            (motion as f64 / changes as f64 * 10.0).round() / 10.0
        });
        Ok(JsonText(out))
    }

    #[tool(
        description = "コード進行からアルペジオを書く(新しいクリップを作り clip_id を返す)。並べ方は 18 の型(style)。rate で刻み、\
        octaves で広げる。accents(強弱の列)と rhythm(x . - の列)は音の並びと別の長さで回る。進行は write_chords \
        と同じ書き方。シンセのアルペジオ・ハープ・ピアノの分散和音に。"
    )]
    async fn write_arpeggio(
        &self,
        params: Parameters<WriteArpeggioParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        use glaux_core::{arp, chord, voicing};
        let _activity = self.handle.begin_activity("write_arpeggio");
        let p = params.0;
        let tid = glaux_core::TrackId::parse(&p.track_id).map_err(|e| e.to_string())?;
        let (project, _) = self.handle.get_project_shared().await?;
        // パートの計画があれば目安にする(鳴らさない・固定の区間には書かず、音域の帯へ寄せる)
        let part = self.part_plan(&p.track_id, p.follow_plan).await?;
        let no_part_plan = part.is_none() && p.follow_plan != Some(false);
        let track = project.track(&tid).ok_or("トラックが見つかりません")?;
        if track.kind != glaux_core::TrackKind::Midi {
            return Err("MIDI トラックを指定してください".to_owned());
        }
        let style_name = p.style.clone().unwrap_or_else(|| "up".to_owned());
        let style = arp::Style::parse(&style_name).ok_or_else(|| {
            format!(
                "style は {} のどれか(got: {style_name})",
                arp::STYLE_NAMES.join(" / ")
            )
        })?;
        let rate_name = p.rate.clone().unwrap_or_else(|| "16th".to_owned());
        let quarters = arp_rate(&rate_name).ok_or_else(|| {
            format!("rate が読めません: {rate_name}(16th / 8th / triplet_16th / \"1/8t\" など)")
        })?;
        let step = (quarters * glaux_core::PPQ as f64).round().max(1.0) as u64;
        let accents: Vec<u8> = match &p.accents {
            Some(a) => a
                .split(|c: char| c.is_whitespace() || c == ',')
                .filter(|w| !w.is_empty())
                .map(|w| {
                    w.parse::<u8>()
                        .ok()
                        .filter(|v| (1..=127).contains(v))
                        .ok_or_else(|| format!("accents は 1〜127 の数の列です: {w}"))
                })
                .collect::<Result<_, _>>()?,
            None => Vec::new(),
        };
        let rhythm = match &p.rhythm {
            Some(r) => arp::parse_rhythm(r)?,
            None => Vec::new(),
        };
        let (low, high) = parse_range(p.range.as_deref())?;
        let Layout {
            chords: chords_list,
            spans,
            span_bar,
            clip_start,
            clip_len,
            n_bars,
            ..
        } = progression_layout(&project, &p.chords, p.key.as_deref(), p.repeat, p.bar, true)?;
        // 範囲を指定しなければ、パートの計画の音域の帯
        let (low, high) = match (&p.range, &part) {
            (None, Some((_, pp))) => glaux_core::planfit::register_for_range(
                &project,
                pp,
                clip_start,
                clip_start + clip_len,
            )
            .unwrap_or((low, high)),
            _ => (low, high),
        };
        let opts = voicing::Options {
            style: voicing::Style::Close,
            voices: p.voices.map_or(4, |v| v.clamp(3, 6) as usize),
            low,
            high,
            top: None,
            bass: None,
        };
        let voiced = voicing::voice_progression(&chords_list, &opts)?;
        let notes: Vec<Vec<u8>> = voiced.iter().map(|v| v.upper.clone()).collect();
        // 役割の順(根音・3 度・5 度・7 度 …、同じ役割は低い順)
        let order: Vec<Vec<u8>> = notes
            .iter()
            .zip(&chords_list)
            .map(|(ns, c)| {
                let pcs = c.pitch_classes();
                let mut v = ns.clone();
                v.sort_by_key(|p| {
                    (
                        pcs.iter().position(|pc| *pc == p % 12).unwrap_or(pcs.len()),
                        *p,
                    )
                });
                v
            })
            .collect();
        let o = arp::Options {
            style,
            step,
            gate: p.gate.unwrap_or(0.8).clamp(0.05, 2.0),
            octaves: p.octaves.unwrap_or(1).clamp(1, 4),
            accents,
            velocity: p.velocity.unwrap_or(85).clamp(1, 127),
            // 拍の頭(変拍子は拍のまとまりの頭)。小節ごとの拍子から
            accent_ticks: {
                let mut v: Vec<u64> = Vec::new();
                for m in bar_meters_in(&project, clip_start, clip_len) {
                    let base = m.start - clip_start;
                    if m.grouping.iter().all(|&g| g == 1) {
                        let unit = glaux_core::PPQ * 4 / m.den.max(1) as u64;
                        v.extend((0..m.num as u64).map(|k| base + k * unit));
                    } else {
                        v.extend(m.groups().iter().map(|g| base + g.0));
                    }
                }
                v.sort_unstable();
                v.dedup();
                v
            },
            rhythm,
            retrigger: p.retrigger.unwrap_or(true),
            shift: p.shift.unwrap_or(0).clamp(-24, 24),
            shift_steps: p.shift_steps.unwrap_or(0).min(8),
            seed: p.seed.unwrap_or(1),
        };
        let rendered = arp::render(&spans, &notes, &order, &o);
        if rendered.is_empty() {
            return Err(
                "鳴らす音がありません(進行が休みだけか、rhythm に x がありません)".to_owned(),
            );
        }
        let mut plan_fit = None;
        let mut clip = glaux_core::Clip::new_midi(
            glaux_core::ClipId::new(),
            p.name.clone().unwrap_or_else(|| "Arp".to_owned()),
            glaux_core::Tick(clip_start),
            glaux_core::Tick(clip_len),
        );
        let clip_id = clip.id.clone();
        if let Some(ns) = clip.notes_mut() {
            *ns = rendered
                .iter()
                .map(|n| glaux_core::Note {
                    locked: false,
                    id: glaux_core::NoteId::new(),
                    pos: glaux_core::Tick(n.pos),
                    dur: glaux_core::Tick(n.dur),
                    pitch: n.pitch,
                    vel: n.vel,
                    articulation: Default::default(),
                    pitch_curve: vec![],
                    glide_ms: None,
                    vibrato: None,
                    volume_curve: vec![],
                    brightness_curve: vec![],
                    condition: None,
                })
                .collect();
            ns.sort_by(|a, b| (a.pos, a.pitch, &a.id).cmp(&(b.pos, b.pitch, &b.id)));
            plan_fit = fit_to_plan(&project, &part, p.follow_plan, clip_start, ns, true);
        }
        // 返り値: 和音ごとの最初の 8 音
        let summary: Vec<Value> = spans
            .iter()
            .enumerate()
            .filter_map(|(si, s)| {
                let ci = s.chord?;
                let first: Vec<String> = rendered
                    .iter()
                    .filter(|n| n.pos >= s.start && n.pos < s.start + s.len)
                    .take(8)
                    .map(|n| chord::note_name(n.pitch))
                    .collect();
                Some(json!({"bar": span_bar[si], "chord": chords_list[ci].name, "first_notes": first}))
            })
            .collect();
        let label = glaux_core::tr!(
            "アルペジオ({}・{} 小節)",
            "Arpeggio ({}, {} bars)",
            style_name,
            n_bars
        );
        let command = Command::AddClip { track: tid, clip };
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, label).await?;
        let mut out = mutated_json(&m);
        if let Some(f) = &plan_fit {
            out["plan"] = json!(f);
        }
        if no_part_plan {
            out["plan_hint"] = json!(NO_PART_PLAN_HINT);
        }
        out["entry_id"] = json!(entry_id);
        out["clip_id"] = json!(clip_id);
        out["bars"] = json!(n_bars);
        out["notes"] = json!(rendered.len());
        out["step_ticks"] = json!(step);
        out["chords"] = json!(summary);
        Ok(JsonText(out))
    }

    #[tool(
        description = "コード進行からベースラインを書く(新しいクリップを作り clip_id を返す)。pattern は型の名前か、\
        度数とリズムの文字列。approach で次の根音へ近づく経過音、follow_kick でキックと同じ位置に置く。進行は \
        write_chords と同じ書き方(伴奏と同じ文字列を渡すと合う)。ジャンルごとの型は get_guide workflow。ずれ・\
        強弱は後から apply_groove(as_part: kick)。"
    )]
    async fn write_bassline(
        &self,
        params: Parameters<WriteBasslineParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        use glaux_core::{bassline, chord};
        let _activity = self.handle.begin_activity("write_bassline");
        let p = params.0;
        let tid = glaux_core::TrackId::parse(&p.track_id).map_err(|e| e.to_string())?;
        let (project, _) = self.handle.get_project_shared().await?;
        // パートの計画があれば目安にする(鳴らさない・固定の区間には書かず、音域の帯へ寄せる)
        let part = self.part_plan(&p.track_id, p.follow_plan).await?;
        let no_part_plan = part.is_none() && p.follow_plan != Some(false);
        let track = project.track(&tid).ok_or("トラックが見つかりません")?;
        if track.kind != glaux_core::TrackKind::Midi {
            return Err("MIDI トラックを指定してください".to_owned());
        }
        let (pattern, slide) = bassline::parse_pattern(p.pattern.as_deref().unwrap_or("root8"))?;
        // キーの音階。長調・短調以外のときは、和音の記号を読むキーを近い方の長調・短調にする
        let key = p.key.as_deref().map(parse_scale).transpose()?;
        let modal = key.is_some_and(|(_, mode)| !matches!(mode, "major" | "minor"));
        let chord_key = p.key.as_deref().map(|s| {
            let Some((_, mode)) = key.filter(|_| modal) else {
                return s.to_owned();
            };
            let steps = glaux_core::harmony::scale_pitch_classes(0, mode);
            let minor = steps.contains(&3) && !steps.contains(&4);
            let s = s.trim();
            let tonic = chord::parse_pitch_class(s).map_or(s, |(_, used)| &s[..used]);
            format!("{tonic} {}", if minor { "minor" } else { "major" })
        });
        let Layout {
            chords,
            spans,
            span_bar,
            bar_list,
            clip_start,
            clip_len,
            n_bars,
        } = progression_layout(
            &project,
            &p.chords,
            chord_key.as_deref(),
            p.repeat,
            p.bar,
            pattern == bassline::Pattern::Sustain,
        )?;
        let (low, high) = match (&p.range, &part) {
            (None, Some((_, pp))) => glaux_core::planfit::register_for_range(
                &project,
                pp,
                clip_start,
                clip_start + clip_len,
            )
            .map_or_else(|| parse_range(Some("E1-E3")), Ok)?,
            _ => parse_range(Some(p.range.as_deref().unwrap_or("E1-E3")))?,
        };
        let default_approach = if modal && pattern == bassline::Pattern::Walking {
            "scale"
        } else {
            "none"
        };
        let approach = match p.approach.as_deref().unwrap_or(default_approach) {
            "none" => bassline::Approach::None,
            "chromatic" => bassline::Approach::Chromatic,
            "scale" => bassline::Approach::Scale,
            other => {
                return Err(format!(
                    "approach は none / chromatic / scale(got: {other})"
                ))
            }
        };
        let scale = key.map(|(tonic, mode)| glaux_core::harmony::scale_pitch_classes(tonic, mode));
        if approach == bassline::Approach::Scale && scale.is_none() {
            return Err("approach: \"scale\" には key が要ります".to_owned());
        }
        // キックの位置(クリップの頭から)
        let kick: Option<Vec<u64>> = match &p.follow_kick {
            Some(k) => {
                let kid = glaux_core::ClipId::parse(k).map_err(|e| e.to_string())?;
                let (_, kc) = project
                    .clip(&kid)
                    .ok_or("キックのクリップが見つかりません")?;
                let end = clip_start + clip_len;
                let v: Vec<u64> = kc
                    .playback_notes()
                    .into_iter()
                    .filter(|n| matches!(n.pitch, 35 | 36))
                    .map(|n| kc.start.0 + n.pos.0)
                    .filter(|t| (clip_start..end).contains(t))
                    .map(|t| t - clip_start)
                    .collect();
                if v.is_empty() {
                    return Err(
                        "キックのクリップに、この範囲のキック(36 / 35)がありません".to_owned()
                    );
                }
                Some(v)
            }
            None => None,
        };
        let opts = bassline::Options {
            low,
            high,
            gate: p.gate.unwrap_or(0.85).clamp(0.1, 1.0),
            velocity: p.velocity.unwrap_or(96).clamp(1, 127),
            approach,
            scale,
            slide,
            beat: glaux_core::PPQ,
        };
        let meters = bar_meters_in(&project, clip_start, clip_len);
        let notes = bassline::render(
            &spans,
            &chords,
            &bar_list,
            &meters,
            &pattern,
            &opts,
            kick.as_deref(),
        )?;
        let glide = p.glide_ms.unwrap_or(60.0).clamp(5.0, 500.0);
        let mut plan_fit = None;
        let mut clip = glaux_core::Clip::new_midi(
            glaux_core::ClipId::new(),
            p.name.clone().unwrap_or_else(|| "Bass".to_owned()),
            glaux_core::Tick(clip_start),
            glaux_core::Tick(clip_len),
        );
        let clip_id = clip.id.clone();
        if let Some(ns) = clip.notes_mut() {
            *ns = notes
                .iter()
                .map(|n| glaux_core::Note {
                    locked: false,
                    id: glaux_core::NoteId::new(),
                    pos: glaux_core::Tick(n.pos),
                    dur: glaux_core::Tick(n.dur),
                    pitch: n.pitch,
                    vel: n.vel,
                    articulation: if n.slide {
                        glaux_core::Articulation::Portamento
                    } else {
                        Default::default()
                    },
                    pitch_curve: vec![],
                    glide_ms: n.slide.then_some(glide),
                    vibrato: None,
                    volume_curve: vec![],
                    brightness_curve: vec![],
                    condition: None,
                })
                .collect();
            ns.sort_by(|a, b| (a.pos, a.pitch, &a.id).cmp(&(b.pos, b.pitch, &b.id)));
            plan_fit = fit_to_plan(&project, &part, p.follow_plan, clip_start, ns, true);
        }
        let summary: Vec<Value> = spans
            .iter()
            .zip(&span_bar)
            .filter_map(|(s, bar)| {
                let ci = s.chord?;
                let first = notes.iter().find(|n| n.pos >= s.start && n.pos < s.start + s.len)?;
                Some(json!({ "bar": bar, "chord": chords[ci].name, "root": chord::note_name(first.pitch) }))
            })
            .collect();
        let label = glaux_core::tr!("ベースライン({n_bars} 小節)", "Bassline ({n_bars} bars)");
        let command = Command::AddClip { track: tid, clip };
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, label).await?;
        let mut out = mutated_json(&m);
        if let Some(f) = &plan_fit {
            out["plan"] = json!(f);
        }
        if no_part_plan {
            out["plan_hint"] = json!(NO_PART_PLAN_HINT);
        }
        out["entry_id"] = json!(entry_id);
        out["clip_id"] = json!(clip_id);
        out["bars"] = json!(n_bars);
        out["notes"] = json!(notes.len());
        out["chords"] = json!(summary);
        Ok(JsonText(out))
    }

    /// 作る道具が目安にする、トラックの採用済みのパートの計画(follow_plan: false なら無し)
    async fn part_plan(
        &self,
        track_id: &str,
        follow: Option<bool>,
    ) -> Result<Option<(glaux_core::plan::Plan, glaux_core::plan::PartPlan)>, String> {
        if follow == Some(false) {
            return Ok(None);
        }
        let plans = self.handle.get_plans().await?;
        Ok(
            glaux_core::planfit::part_plan_for(plans.doc(), track_id)
                .map(|(p, pp)| (p.clone(), pp)),
        )
    }

    #[tool(
        description = "ジャンルの型でドラムを置く(新しいクリップを作り clip_id を返す)。音の多さ(intensity)・小節ごとの変化・フィル・\
        区切りのクラッシュ・ビルドのロール(build_bars)と直前の無音(gap_beats)まで一度に。区間ごとに intensity \
        を変えて呼び分ける(イントロ 0.3、山 0.9 など)。音程は GM。変拍子は拍のまとまりに沿う(odd_meter)。ずれ・\
        強弱は後から apply_groove。"
    )]
    async fn write_drums(
        &self,
        params: Parameters<WriteDrumsParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        use glaux_core::drums;
        let _activity = self.handle.begin_activity("write_drums");
        let p = params.0;
        let tid = glaux_core::TrackId::parse(&p.track_id).map_err(|e| e.to_string())?;
        let (project, _) = self.handle.get_project_shared().await?;
        // パートの計画があれば目安にする(鳴らさない・固定の区間には書かず、音域の帯へ寄せる)
        let part = self.part_plan(&p.track_id, p.follow_plan).await?;
        let no_part_plan = part.is_none() && p.follow_plan != Some(false);
        let track = project.track(&tid).ok_or("トラックが見つかりません")?;
        if !is_drum_track(track) {
            return Err("ドラムのトラック(音源が内蔵の drum か、SoundFont のドラム(bank 128))を指定してください".to_owned());
        }
        let style = drums::style(&p.style).ok_or_else(|| {
            format!(
                "style が不明です({})。使えるもの: {}",
                p.style,
                drums::STYLES
                    .iter()
                    .map(|s| s.name)
                    .collect::<Vec<_>>()
                    .join(" / ")
            )
        })?;
        if p.bars == 0 || p.bars > 512 {
            return Err("bars は 1〜512".to_owned());
        }
        let fill = match p.fill.as_deref().unwrap_or("snare") {
            "snare" => drums::Fill::Snare,
            "toms" => drums::Fill::Toms,
            "none" => drums::Fill::None,
            other => return Err(format!("fill は snare / toms / none(got: {other})")),
        };
        let first_bar = p.bar.unwrap_or(1).max(1);
        let (clip_start, clip_len) = glaux_core::arrange::bar_range(&project, first_bar, p.bars)
            .ok_or("小節を数えられません")?;
        let bar_list: Vec<(u64, u64)> = (0..p.bars)
            .map(|i| {
                glaux_core::arrange::bar_range(&project, first_bar + i, 1)
                    .map(|(s, l)| (s - clip_start, l))
                    .ok_or("小節を数えられません")
            })
            .collect::<Result<_, _>>()?;
        // 音の多さの指定が無ければ、区間の盛り上がりとパートの計画の存在の段階を目安に
        let planned_intensity = (p.intensity.is_none() && p.follow_plan != Some(false))
            .then(|| {
                glaux_core::planfit::intensity_for_range(
                    &project,
                    part.as_ref().map(|(_, pp)| pp),
                    clip_start,
                    clip_start + clip_len,
                )
            })
            .flatten();
        let opts = drums::Options {
            intensity: p
                .intensity
                .or(planned_intensity)
                .unwrap_or(0.6)
                .clamp(0.0, 1.0),
            variation: p.variation.unwrap_or(0.3).clamp(0.0, 1.0),
            fill,
            fill_every: p.fill_every.unwrap_or(8),
            crash: p.crash.unwrap_or(true),
            build_bars: p.build_bars.unwrap_or(0).min(p.bars),
            gap_beats: p.gap_beats.unwrap_or(0).min(8),
            seed: p.seed.unwrap_or(1),
            odd_meter: match p.odd_meter.as_deref() {
                None => drums::OddMeter::Auto,
                Some(s) => drums::OddMeter::parse(s).ok_or_else(|| {
                    format!("odd_meter は auto / group / cut / stretch(got: {s})")
                })?,
            },
        };
        let meters = bar_meters_in(&project, clip_start, clip_len);
        let mut hits = drums::render(style, &bar_list, &meters, &opts);
        if let Some(parts) = &p.parts {
            for part in parts {
                if !["kick", "snare", "hat", "tom", "cymbal", "perc"].contains(&part.as_str()) {
                    return Err(format!(
                        "parts は kick / snare / hat / tom / cymbal / perc(got: {part})"
                    ));
                }
            }
            hits.retain(|h| parts.iter().any(|x| x == drum_part_of(h.pitch)));
            if hits.is_empty() {
                return Err("その parts の音がこの型にはありません".to_owned());
            }
        }
        let mut plan_fit = None;
        let mut clip = glaux_core::Clip::new_midi(
            glaux_core::ClipId::new(),
            p.name.clone().unwrap_or_else(|| "Drums".to_owned()),
            glaux_core::Tick(clip_start),
            glaux_core::Tick(clip_len),
        );
        let clip_id = clip.id.clone();
        if let Some(ns) = clip.notes_mut() {
            *ns = hits
                .iter()
                .map(|h| glaux_core::Note {
                    locked: false,
                    id: glaux_core::NoteId::new(),
                    pos: glaux_core::Tick(h.pos),
                    dur: glaux_core::Tick(h.dur),
                    pitch: h.pitch,
                    vel: h.vel,
                    articulation: Default::default(),
                    pitch_curve: vec![],
                    glide_ms: None,
                    vibrato: None,
                    volume_curve: vec![],
                    brightness_curve: vec![],
                    condition: None,
                })
                .collect();
            ns.sort_by(|a, b| (a.pos, a.pitch, &a.id).cmp(&(b.pos, b.pitch, &b.id)));
            plan_fit = fit_to_plan(&project, &part, p.follow_plan, clip_start, ns, false);
        }
        let fills: Vec<u32> = if fill == drums::Fill::None || opts.fill_every == 0 {
            vec![]
        } else {
            (1..=p.bars)
                .filter(|b| b % opts.fill_every == 0 && *b <= p.bars - opts.build_bars)
                .map(|b| first_bar + b - 1)
                .collect()
        };
        let label = glaux_core::tr!(
            "ドラム({} の型・{} 小節)",
            "Drums ({} pattern, {} bars)",
            style.name,
            p.bars
        );
        let command = Command::AddClip { track: tid, clip };
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, label).await?;
        let mut out = mutated_json(&m);
        if let Some(f) = &plan_fit {
            out["plan"] = json!(f);
        }
        if no_part_plan {
            out["plan_hint"] = json!(NO_PART_PLAN_HINT);
        }
        out["entry_id"] = json!(entry_id);
        out["clip_id"] = json!(clip_id);
        out["bars"] = json!(p.bars);
        out["notes"] = json!(hits.len());
        if let Some(i) = planned_intensity {
            out["planned_intensity"] = json!(i);
        }
        out["style"] = json!({ "name": style.name, "bpm": style.bpm, "note": style.note });
        out["fill_bars"] = json!(fills);
        Ok(JsonText(out))
    }

    #[tool(
        description = "区間のつなぎを置く(ドロップ・サビ・区間の頭に向けて)。gap_beats \
        で区切りの直前を全トラック無音にし(その範囲の音は消える)、drum_track_id を渡すとリバースクラッシュ・\
        スネアのロール・区切りのクラッシュとキックを新しいクリップで置く。フィルタを開くライザーは shape_automation。"
    )]
    async fn write_transition(
        &self,
        params: Parameters<WriteTransitionParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("write_transition");
        let p = params.0;
        let (project, _) = self.handle.get_project_shared().await?;
        // 区切りの小節
        let to = p.to.trim();
        let bar: u32 = match to.parse::<u32>() {
            Ok(b) if b >= 1 => b,
            _ => {
                let lower = to.to_lowercase();
                let sec = project
                    .sections
                    .iter()
                    .find(|s| s.name.to_lowercase() == lower)
                    .or_else(|| {
                        project
                            .sections
                            .iter()
                            .find(|s| s.name.to_lowercase().contains(&lower))
                    })
                    .ok_or_else(|| {
                        format!(
                            "区間「{to}」が見つかりません(ある区間: {})",
                            project
                                .sections
                                .iter()
                                .map(|s| s.name.as_str())
                                .collect::<Vec<_>>()
                                .join(" / ")
                        )
                    })?;
                let grid = glaux_core::arrange::bar_grid(&project, sec.tick.0 + 1);
                grid.partition_point(|(s, _)| *s <= sec.tick.0) as u32
            }
        };
        let (boundary, _) =
            glaux_core::arrange::bar_range(&project, bar, 1).ok_or("小節を数えられません")?;
        let beat_ticks = |beats: f64| (beats * glaux_core::PPQ as f64).round() as u64;
        let gap = beat_ticks(p.gap_beats.unwrap_or(0.0).clamp(0.0, 16.0));
        let gap_start = boundary.saturating_sub(gap);
        let mut commands = Vec::new();
        let mut silenced = 0usize;
        let mut skipped_audio = Vec::new();
        if gap > 0 {
            let keep_names: Vec<String> = p
                .keep_tracks
                .iter()
                .flatten()
                .map(|n| n.trim().to_lowercase())
                .collect();
            let keep: Vec<glaux_core::TrackId> = project
                .tracks
                .iter()
                .filter(|t| keep_names.contains(&t.name.to_lowercase()))
                .map(|t| t.id.clone())
                .collect();
            let (cmds, n, audio) =
                glaux_core::arrange::silence_range(&project, gap_start, boundary, &keep);
            commands.extend(cmds);
            silenced = n;
            skipped_audio = audio;
        }
        // ドラムのつなぎ
        let mut drum_clip_id = None;
        if let Some(did) = &p.drum_track_id {
            let tid = glaux_core::TrackId::parse(did).map_err(|e| e.to_string())?;
            let track = project
                .track(&tid)
                .ok_or("ドラムのトラックが見つかりません")?;
            if !is_drum_track(track) {
                return Err("drum_track_id にはドラムのトラックを指定してください".to_owned());
            }
            let roll_bars = p.roll_bars.unwrap_or(0).min(8);
            let first_bar = bar.saturating_sub(roll_bars.max(1)).max(1);
            let (clip_start, _) = glaux_core::arrange::bar_range(&project, first_bar, 1)
                .ok_or("小節を数えられません")?;
            let (_, after_len) =
                glaux_core::arrange::bar_range(&project, bar, 1).ok_or("小節を数えられません")?;
            let mut hits: Vec<glaux_core::drums::Hit> = Vec::new();
            if roll_bars > 0 {
                let rel: Vec<(u64, u64)> = (0..roll_bars)
                    .filter_map(|i| {
                        glaux_core::arrange::bar_range(&project, bar - roll_bars + i, 1)
                            .map(|(s, l)| (s - clip_start, l))
                    })
                    .collect();
                hits.extend(
                    glaux_core::drums::snare_roll(&rel)
                        .into_iter()
                        .filter(|h| clip_start + h.pos < gap_start),
                );
            }
            if p.reverse_crash.unwrap_or(true) {
                // 1.6 秒 × ドラムの減衰の倍率で鳴り終わる
                let decay = match track.device.as_ref().and_then(|d| d.params.get("decay")) {
                    Some(glaux_core::ParamValue::Float(v)) => *v,
                    _ => 1.0,
                };
                let secs = 1.6 * decay.clamp(0.25, 4.0);
                let bpm = project.tempo_map.bpm_at(glaux_core::Tick(gap_start));
                let len = (secs * bpm / 60.0 * glaux_core::PPQ as f64).round() as u64;
                let pos = gap_start.saturating_sub(len).max(clip_start);
                hits.push(glaux_core::drums::Hit {
                    pos: pos - clip_start,
                    dur: gap_start - pos,
                    pitch: 55,
                    vel: 100,
                });
            }
            if p.crash.unwrap_or(true) {
                for (pitch, vel) in [(49u8, 110u8), (36, 115)] {
                    hits.push(glaux_core::drums::Hit {
                        pos: boundary - clip_start,
                        dur: glaux_core::PPQ,
                        pitch,
                        vel,
                    });
                }
            }
            if !hits.is_empty() {
                let mut clip = glaux_core::Clip::new_midi(
                    glaux_core::ClipId::new(),
                    "つなぎ",
                    glaux_core::Tick(clip_start),
                    glaux_core::Tick(boundary + after_len - clip_start),
                );
                if let Some(ns) = clip.notes_mut() {
                    *ns = hits
                        .iter()
                        .map(|h| glaux_core::Note {
                            locked: false,
                            id: glaux_core::NoteId::new(),
                            pos: glaux_core::Tick(h.pos),
                            dur: glaux_core::Tick(h.dur.max(1)),
                            pitch: h.pitch,
                            vel: h.vel,
                            articulation: Default::default(),
                            pitch_curve: vec![],
                            glide_ms: None,
                            vibrato: None,
                            volume_curve: vec![],
                            brightness_curve: vec![],
                            condition: None,
                        })
                        .collect();
                    ns.sort_by(|a, b| (a.pos, a.pitch, &a.id).cmp(&(b.pos, b.pitch, &b.id)));
                }
                drum_clip_id = Some(clip.id.clone());
                commands.push(Command::AddClip { track: tid, clip });
            }
        }
        if commands.is_empty() {
            return Err("置くものがありません(gap_beats か drum_track_id を指定)".to_owned());
        }
        let label = glaux_core::tr!("{bar} 小節目へのつなぎ", "Fill into bar {bar}");
        let command = if commands.len() == 1 {
            commands.pop().expect("1 つある")
        } else {
            Command::batch(label.clone(), commands)
        };
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, label).await?;
        let mut out = mutated_json(&m);
        out["entry_id"] = json!(entry_id);
        out["bar"] = json!(bar);
        out["silenced_notes"] = json!(silenced);
        out["drum_clip_id"] = json!(drum_clip_id);
        if !skipped_audio.is_empty() {
            out["note"] = json!(format!(
                "音声のクリップ({})は無音にできませんでした。split_clip で分けて消すか、音量のオートメーションで",
                skipped_audio.join(", ")
            ));
        }
        Ok(JsonText(out))
    }

    #[tool(
        description = "定番のコード進行の候補を返す(読むだけ)。ジャンルと雰囲気で選び、キーに当てたコード名にする。返り値の chords は \
        write_chords / write_bassline にそのまま渡せる。区間ごとに違う進行を選ぶと展開が付く。"
    )]
    async fn suggest_progression(
        &self,
        params: Parameters<SuggestProgressionParams>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("suggest_progression");
        let p = params.0;
        let key = match &p.key {
            Some(k) => Some(glaux_core::chord::Key::parse(k).ok_or_else(|| {
                format!("key は \"C major\" / \"A minor\" / \"F#m\" の形(got: {k})")
            })?),
            None => None,
        };
        let list = glaux_core::progressions::suggest(
            p.genre.as_deref(),
            p.mood.as_deref(),
            key,
            p.count.unwrap_or(5),
        )?;
        let mut out = json!({ "progressions": list });
        if list.is_empty() {
            let (g, m) = glaux_core::progressions::vocabulary();
            out["note"] =
                json!("当てはまる進行がありません。genre / mood を次から選ぶか、省略してください");
            out["genres"] = json!(g);
            out["moods"] = json!(m);
        }
        Ok(JsonText(out))
    }

    #[tool(
        description = "旋律を点検する(旋律を書いたら必ず)。跳躍と戻り・音域・最高音の位置・強拍の和音の音・リズムの単調さ・\
        休みと句の切れ目・繰り返しなどを測り、直し方と一緒に返す。warn は直す。strengths は見つかった良さ。score(0〜100)\
        は欠点が無いだけなら 70 で、案を足切りする目安(最大の点の案が最良とは限らない。聴いて選ぶ)。"
    )]
    async fn critique_melody(&self, params: Parameters<CritiqueMelodyParams>) -> ToolResult {
        use glaux_core::melody;
        let _activity = self.handle.begin_activity("critique_melody");
        let (project, _) = self.handle.get_project_shared().await?;
        // 旋律と曲全体の和音の推定(重い計算は、ほかの要求を止めないよう包む)
        let m = cpu_bound(|| melody_inputs(&project, &params.0))?;
        let chord_at = |t: u64| m.chord_at(t);
        let ctx = melody::Context {
            project: &project,
            chord_at: &chord_at,
            key: m.key,
            genre: m.genre,
            sections: m.sections.clone(),
            target: m.target.clone(),
        };
        let c = melody::critique(&m.notes, &ctx);
        Ok(JsonText(
            serde_json::to_value(&c).map_err(|e| e.to_string())?,
        ))
    }

    #[tool(
        description = "旋律の計画を提案して保存する(上から下へ作る第 1 段)。区間ごとに、音域の軌跡・密度の起伏・句の並び・終止・\
        リズムの系統を決める。区間は sections か、曲の区間(set_song_plan)から。返る plan_id を get_plan で読み、\
        edit_plan で直してから realize_melody で音にする。style: riff(edm の既定。短いリフの繰り返し)/ \
        line(歌のようにつなぐ。ほかの既定)。詳しくは get_guide melody。"
    )]
    async fn plan_melody(
        &self,
        params: Parameters<PlanMelodyParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        use glaux_core::{melgen, melody, melplan, plan};
        let _activity = self.handle.begin_activity("plan_melody");
        let p = params.0;
        let tid = glaux_core::TrackId::parse(&p.track_id).map_err(|e| e.to_string())?;
        let (project, _) = self.handle.get_project_shared().await?;
        let track = project.track(&tid).ok_or("トラックが見つかりません")?;
        let genre_name = p.genre.clone().unwrap_or_else(|| "pop".to_owned());
        let genre = melody::genre(&genre_name).ok_or_else(|| {
            format!("genre は pop / edm / trap / lofi / jazz / funk(got: {genre_name})")
        })?;
        let role_name = p
            .role
            .clone()
            .unwrap_or_else(|| if genre.breath { "chorus" } else { "lead" }.to_owned());
        let role = melgen::role(&role_name).ok_or_else(|| {
            format!("role は verse / pre / chorus / hook / lead(got: {role_name})")
        })?;
        let (low, high) = match &p.range {
            Some(r) => parse_range(Some(r))?,
            None => role.range,
        };
        let sections: Vec<melplan::SectionSpec> = match &p.sections {
            Some(v) if !v.is_empty() => v
                .iter()
                .map(|s| melplan::SectionSpec {
                    name: s.name.clone(),
                    start_bar: s.start_bar.max(1),
                    bars: s.bars.max(1),
                    energy: s.energy,
                    busy: None,
                })
                .collect(),
            _ => song_sections(&project, p.bar, p.bars),
        };
        if sections.is_empty() {
            return Err("区間がありません。sections か bar / bars を指定してください".to_owned());
        }
        let mut sections = sections;
        for s in &mut sections {
            s.busy = accompaniment_busy(&project, &tid, s.start_bar, s.bars, low, high);
        }
        let seed = p.seed.unwrap_or(sections[0].start_bar as u64);
        let body = plan::MelodyPlan {
            track: Some(tid.to_string()),
            genre: Some(genre.name.to_owned()),
            role: Some(role.name.to_owned()),
            key: p.key.clone(),
            chords: p.chords.clone(),
            seed: Some(seed),
            intent: p.intent.clone(),
            expression: None,
            style: None,
            riffs: vec![],
            sections: melplan::propose(
                &sections,
                low,
                high,
                genre.breath,
                p.key.as_deref().and_then(glaux_core::chord::Key::parse),
                seed,
            ),
        };
        let style = p
            .style
            .clone()
            .unwrap_or_else(|| if genre.name == "edm" { "riff" } else { "line" }.to_owned());
        if !glaux_core::plan::STYLES.contains(&style.as_str()) {
            return Err(format!("style は line / riff(got: {style})"));
        }
        let mut body = body;
        if style == "riff" {
            // 電子メロディー: 山の区間の密度でフックのリフ A、疎な対比のリフ B を作り、区間を 4 小節のまとまりに並べる
            let peak = body
                .sections
                .iter()
                .max_by(|a, b| a.energy.unwrap_or(5.0).total_cmp(&b.energy.unwrap_or(5.0)))
                .and_then(|sec| {
                    let d: Vec<f64> = sec.phrases.iter().filter_map(|ph| ph.density).collect();
                    (!d.is_empty()).then(|| d.iter().sum::<f64>() / d.len() as f64)
                })
                .unwrap_or(1.3);
            let bars = if seed % 10 < 7 { 1 } else { 2 };
            body.riffs = vec![
                melplan_riff("A", bars, peak, seed),
                melplan_riff("B", bars, peak * 0.7, seed.wrapping_add(17)),
            ];
            glaux_core::melriff::riff_phrases(
                &mut body.sections,
                p.key.as_deref().and_then(glaux_core::chord::Key::parse),
            );
        }
        body.style = Some(style);
        let name = p
            .name
            .clone()
            .unwrap_or_else(|| format!("{} の旋律", track.name));
        let why = p
            .why
            .clone()
            .or_else(|| p.intent.clone())
            .unwrap_or_else(|| "区間と盛り上がりから提案".to_owned());
        let note = plan_note(&why, None, None)?;
        let plan = plan::Plan {
            patch_base: Default::default(),
            patch: vec![],
            group: None,
            state: None,
            id: glaux_core::PlanId::new(),
            name: name.clone(),
            kind: "melody".to_owned(),
            rev: 1,
            derived_from: None,
            body: serde_json::to_value(&body).map_err(|e| e.to_string())?,
        };
        let id = plan.id.clone();
        let entry = self
            .handle
            .apply_plan(
                plan::PlanCommand::Create { plan },
                self.author(&ctx),
                glaux_core::tr!("計画を提案: {name}", "Propose plan: {name}"),
                note,
            )
            .await?;
        let plans = self.handle.get_plans().await?;
        let saved = plans
            .doc()
            .plans
            .get(&id)
            .ok_or("保存した計画が見つかりません")?;
        let mut out = json!({
            "entry_id": entry,
            "plan": plan_summary(saved, &project),
            "body": saved.body,
        });
        let mut outline = plan_outline(&body);
        for r in &body.riffs {
            outline.push(format!(
                "リフ {}({} 小節): {} 形 {:?}",
                r.name, r.bars, r.rhythm, r.shape
            ));
        }
        out["outline"] = json!(outline);
        Ok(JsonText(out))
    }

    #[tool(
        description = "旋律の計画から音を作る(骨格 → 句ごとのリズム → 表面)。計画に骨格があればそれを使う。sections \
        で一部の区間だけ作り直す(ほかの区間の音は残る)。seed でリズムと表面だけ選び直す。\
        人が手で直した小節は既定で残す(応答の protected)。表情は計画の expression に従う。作った骨格は計画に書き戻し、\
        旋律の分析と点検の点数を返す。詳しくは get_guide melody。"
    )]
    async fn realize_melody(
        &self,
        params: Parameters<RealizeMelodyParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        use glaux_core::plan;
        let _activity = self.handle.begin_activity("realize_melody");
        let p = params.0;
        let pid = parse_plan_id(&p.plan_id)?;
        let plans = self.handle.get_plans().await?;
        let stored = plans
            .doc()
            .plans
            .get(&pid)
            .ok_or_else(|| format!("計画が見つかりません: {pid}"))?
            .clone();
        if stored.kind != "melody" {
            return Err(format!("旋律の計画ではありません(kind: {})", stored.kind));
        }
        let mp: plan::MelodyPlan =
            serde_json::from_value(stored.body.clone()).map_err(|e| e.to_string())?;
        let track_str = p
            .track_id
            .clone()
            .or_else(|| mp.track.clone())
            .ok_or("track_id を指定してください(計画に track がありません)")?;
        let tid = glaux_core::TrackId::parse(&track_str).map_err(|e| e.to_string())?;
        let (project, _) = self.handle.get_project_shared().await?;
        let track = project.track(&tid).ok_or("トラックが見つかりません")?;
        if track.kind != glaux_core::TrackKind::Midi {
            return Err("MIDI トラックを指定してください".to_owned());
        }
        if let Some(only) = &p.sections {
            for n in only {
                if !mp.sections.iter().any(|s| &s.name == n) {
                    return Err(format!("計画に区間「{n}」がありません"));
                }
            }
        }
        let seed = p.seed.or(mp.seed).unwrap_or(1);
        // 和音の推定・旋律の組み立て・測り直し(重い計算は、ほかの要求を止めないよう包む)
        let draft = cpu_bound(|| {
            let prep = mel_prep(&project, &mp, &tid)?;
            draft_melody(
                &project,
                &mp,
                &prep,
                &pid,
                &stored.name,
                &tid,
                p.sections.as_deref(),
                seed,
                p.regenerate_skeleton.unwrap_or(false),
                p.velocity,
            )
        })?;
        // 骨格を計画に書き戻す(計画の履歴に残る)
        let mut plan_ref = stored.reference();
        let mut plan_entry = None;
        if p.keep_skeleton.unwrap_or(true) && !draft.skeleton_ops.is_empty() {
            let note = plan_note(
                &format!("realize_melody で骨格を決めた(seed {seed})。次に作るときはこの骨格から"),
                None,
                None,
            )?;
            let e = self
                .handle
                .apply_plan(
                    plan::PlanCommand::Edit {
                        id: pid.clone(),
                        rev: stored.rev + 1,
                        ops: draft.skeleton_ops.clone(),
                    },
                    self.author(&ctx),
                    glaux_core::tr!("骨格を書き戻す: {}", "Write back skeleton: {}", stored.name),
                    note,
                )
                .await?;
            plan_entry = Some(e);
            let plans = self.handle.get_plans().await?;
            plan_ref = plans
                .doc()
                .plans
                .get(&pid)
                .ok_or("計画が見つかりません")?
                .reference();
        }
        let label = glaux_core::tr!(
            "計画から旋律を作る: {}",
            "Melody from plan: {}",
            stored.name
        );
        let (remake, protected) = self
            .protect_remake(draft.command, p.overwrite_edits.unwrap_or(false))
            .await?;
        let command = Command::Batch {
            commands: vec![
                remake,
                Command::SetClipPlan {
                    clip: draft.clip_id.clone(),
                    plan: Some(plan_ref.clone()),
                },
            ],
            label: label.clone(),
        };
        let (entry_id, m) = self
            .apply_checked(command, self.author(&ctx), label)
            .await?;
        let mut v = mutated_json(&m);
        if !protected.is_empty() {
            v["protected"] = json!(protected);
            v["protected_note"] = json!(PROTECTED_NOTE);
        }
        v["entry_id"] = json!(entry_id);
        v["clip_id"] = json!(draft.clip_id);
        v["plan"] = json!(plan_ref);
        if let Some(e) = plan_entry {
            v["plan_entry_id"] = json!(e);
        }
        v["seed"] = json!(seed);
        v["notes"] = json!(draft.realized.notes.len());
        v["skeletons"] = json!(draft
            .realized
            .skeletons
            .iter()
            .map(|sk| json!({
                "section": mp.sections[sk.section].name,
                "phrase": mp.sections[sk.section].phrases[sk.phrase].label,
                "skeleton": sk.skeleton.join(" "),
            }))
            .collect::<Vec<_>>());
        v["findings"] = json!(draft.measure.findings);
        v["summary"] = json!(draft.measure.summary);
        v["score"] = json!(draft.measure.score);
        v["strengths"] = json!(draft.measure.strengths);
        v["expression"] = json!(draft.measure.expression);
        Ok(JsonText(v))
    }

    #[tool(
        description = "計画から作った旋律を直す。手(op)を当てて作り直し、測って良くなったときだけ採用する(accept: always で必ず採用)。\
        op: auto(指摘を上の粒度から読んで手を選び steps 手まで)/ expression(表情)/ \
        reseed(骨格を保ちリズムと表面だけ選び直す)/ reskeleton(骨格を作り直す)/ register(音域を移す・広げる)/ \
        rhythm_family / density / phrase(句 1 つの形)/ rephrase(句の並びを作り直す)。section で区間を絞る。\
        計画から作ったクリップが無ければ先に realize_melody。感想を手に訳す目安は get_guide melody。"
    )]
    async fn revise_melody(
        &self,
        params: Parameters<ReviseMelodyParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        use glaux_core::plan;
        let _activity = self.handle.begin_activity("revise_melody");
        let p = params.0;
        let pid = parse_plan_id(&p.plan_id)?;
        let tries = p.tries.unwrap_or(4).clamp(1, 8) as u64;
        let always = match p.accept.as_deref().unwrap_or("improve") {
            "improve" => false,
            "always" => true,
            a => return Err(format!("accept は improve / always(got: {a})")),
        };
        let steps = if p.op == "auto" {
            p.steps.unwrap_or(3).clamp(1, 8)
        } else {
            1
        };
        let args = p.args.clone().unwrap_or(json!({}));
        let mut log: Vec<Value> = Vec::new();
        let mut tried_ops: Vec<(String, Option<String>)> = Vec::new();
        let mut last_measure: Option<MelMeasure> = None;
        for _ in 0..steps {
            let plans = self.handle.get_plans().await?;
            let stored = plans
                .doc()
                .plans
                .get(&pid)
                .ok_or_else(|| format!("計画が見つかりません: {pid}"))?
                .clone();
            let mp: plan::MelodyPlan =
                serde_json::from_value(stored.body.clone()).map_err(|e| e.to_string())?;
            let track_str = p
                .track_id
                .clone()
                .or_else(|| mp.track.clone())
                .ok_or("track_id を指定してください(計画に track がありません)")?;
            let tid = glaux_core::TrackId::parse(&track_str).map_err(|e| e.to_string())?;
            let (project, _) = self.handle.get_project_shared().await?;
            let track_name = project
                .track(&tid)
                .ok_or("トラックが見つかりません")?
                .name
                .clone();
            let prep = cpu_bound(|| mel_prep(&project, &mp, &tid))?;
            let (mel, raw) = plan_clip_notes(&project, &tid, &pid).ok_or(
                "この計画から作ったクリップがありません。先に realize_melody で作ってください",
            )?;
            let before =
                cpu_bound(|| measure_melody(&project, &mp, &prep, &mel, &raw, &track_name));
            // 手と区間を決める(auto は指摘を上の粒度から読む)
            let (op, section, op_args) = if p.op == "auto" {
                match pick_revision(&before, &mp, &tried_ops) {
                    Some(x) => x,
                    None => break,
                }
            } else {
                (p.op.clone(), p.section.clone(), args.clone())
            };
            tried_ops.push((op.clone(), section.clone()));
            let sec_idx = match &section {
                Some(n) => Some(
                    mp.sections
                        .iter()
                        .position(|s| &s.name == n)
                        .ok_or_else(|| format!("計画に区間「{n}」がありません"))?,
                ),
                None => None,
            };
            let only: Option<Vec<String>> = sec_idx.map(|i| vec![mp.sections[i].name.clone()]);
            let stochastic = op != "expression";
            let n_try = if stochastic { tries } else { 1 };
            // 候補を作って測る計算は重いので、非同期の処理の外で(cpu_bound)
            let (best, errors) = cpu_bound(|| {
                let mut best: Option<(MelDraft, Vec<plan::PlanOp>)> = None;
                let mut errors = Vec::new();
                for t in 0..n_try {
                    let seed_t = mp
                        .seed
                        .unwrap_or(1)
                        .wrapping_add(101 * (t + 1) + 7 * log.len() as u64);
                    let ops = match revision_ops(&mp, sec_idx, &op, &op_args, seed_t, &prep) {
                        Ok(o) => o,
                        Err(e) => return Err(e),
                    };
                    // 計画に当てて形を確かめる(失敗すれば何も変えない)
                    let mut doc = plan::PlanSet::default();
                    doc.plans.insert(pid.clone(), stored.clone());
                    if let Err(e) = glaux_core::Document::apply_command(
                        &mut doc,
                        &plan::PlanCommand::Edit {
                            id: pid.clone(),
                            rev: stored.rev + 1,
                            ops: ops.clone(),
                        },
                    ) {
                        return Err(format!("計画に当てられません: {e}"));
                    }
                    let mp2: plan::MelodyPlan =
                        serde_json::from_value(doc.plans[&pid].body.clone())
                            .map_err(|e| e.to_string())?;
                    let prep2 = mel_prep(&project, &mp2, &tid)?;
                    match draft_melody(
                        &project,
                        &mp2,
                        &prep2,
                        &pid,
                        &stored.name,
                        &tid,
                        only.as_deref(),
                        seed_t,
                        false,
                        None,
                    ) {
                        Ok(d) => {
                            if best
                                .as_ref()
                                .is_none_or(|(b, _)| d.measure.rank() < b.measure.rank())
                            {
                                best = Some((d, ops));
                            }
                        }
                        Err(e) => errors.push(e),
                    }
                }
                Ok::<_, String>((best, errors))
            })?;
            let Some((draft, ops)) = best else {
                return Err(format!("作り直せませんでした: {}", errors.join(" / ")));
            };
            let accepted = always
                || draft.measure.rank() <= before.rank()
                    && (op != "reseed" || draft.measure.rank() < before.rank());
            let summary = |m: &MelMeasure| json!({ "score": m.score, "structure_warns": m.structure_warns, "warns": m.warns });
            let mut entry = json!({
                "op": op,
                "section": section,
                "args": op_args,
                "tried": n_try,
                "accepted": accepted,
                "before": summary(&before),
                "after": summary(&draft.measure),
                "seed": draft.seed,
            });
            if accepted {
                let mut all_ops = ops;
                all_ops.extend(draft.skeleton_ops.clone());
                all_ops.push(plan::PlanOp::Set {
                    path: "/seed".to_owned(),
                    value: json!(draft.seed),
                });
                let trigger = p.trigger.as_ref().map(|t| PlanTriggerParam {
                    kind: t.kind.clone(),
                    text: t.text.clone(),
                });
                let measures = vec![
                    PlanMeasureParam {
                        name: "点検の点数".to_owned(),
                        before: Some(before.score as f64),
                        after: Some(draft.measure.score as f64),
                    },
                    PlanMeasureParam {
                        name: "[曲][区間][句] の warn".to_owned(),
                        before: Some(before.structure_warns as f64),
                        after: Some(draft.measure.structure_warns as f64),
                    },
                    PlanMeasureParam {
                        name: "warn の総数".to_owned(),
                        before: Some(before.warns as f64),
                        after: Some(draft.measure.warns as f64),
                    },
                ];
                let why = if p.op == "auto" {
                    format!(
                        "{}(auto: {} を {})",
                        p.why.trim(),
                        op,
                        section.as_deref().unwrap_or("全体")
                    )
                } else {
                    p.why.clone()
                };
                let note = plan_note(&why, trigger, Some(measures))?;
                let pe = self
                    .handle
                    .apply_plan(
                        plan::PlanCommand::Edit {
                            id: pid.clone(),
                            rev: stored.rev + 1,
                            ops: all_ops,
                        },
                        self.author(&ctx),
                        glaux_core::tr!(
                            "改稿: {op}({})",
                            "Revise: {op} ({})",
                            section
                                .as_deref()
                                .unwrap_or(glaux_core::i18n::t("全体", "whole"))
                        ),
                        note,
                    )
                    .await?;
                let plans = self.handle.get_plans().await?;
                let plan_ref = plans
                    .doc()
                    .plans
                    .get(&pid)
                    .ok_or("計画が見つかりません")?
                    .reference();
                let label = glaux_core::tr!("旋律の改稿: {op}", "Melody revision: {op}");
                let (remake, protected) = self
                    .protect_remake(draft.command, p.overwrite_edits.unwrap_or(false))
                    .await?;
                if !protected.is_empty() {
                    entry["protected"] = json!(protected);
                    entry["protected_note"] = json!(PROTECTED_NOTE);
                }
                let command = Command::Batch {
                    commands: vec![
                        remake,
                        Command::SetClipPlan {
                            clip: draft.clip_id.clone(),
                            plan: Some(plan_ref),
                        },
                    ],
                    label: label.clone(),
                };
                let (song_entry, _) = self
                    .apply_checked(command, self.author(&ctx), label)
                    .await?;
                entry["plan_entry_id"] = json!(pe);
                entry["entry_id"] = json!(song_entry);
                last_measure = Some(draft.measure);
            } else {
                last_measure = Some(before);
            }
            log.push(entry);
            if p.op != "auto" {
                break;
            }
        }
        let mut v = json!({ "steps": log });
        if let Some(m) = last_measure {
            v["findings"] = json!(m.findings);
            v["summary"] = json!(m.summary);
            v["score"] = json!(m.score);
            v["expression"] = json!(m.expression);
        }
        if v["steps"].as_array().is_none_or(|a| a.is_empty()) {
            v["note"] = json!("直す手がありません(上の粒度の warn と表情の指摘が無い)");
        }
        Ok(JsonText(v))
    }

    #[tool(
        description = "計画を保存する(新しく作る・丸ごと置き換える。一部だけ変えるなら edit_plan)。kind: melody(旋律。既定)/ \
        song(曲全体の狙い。区間 sections は set_song_plan が書き、省くと今のものを引き継ぐ)/ \
        part(パートの区間ごとの働き・存在の段階・音域の帯)。body の形は、song・part は get_design の vocab、melody は \
        get_guide melody(analyze_melody の plan はそのまま渡せる)。計画は曲とは別の履歴を持つ(曲の undo \
        は計画を戻さない)。why は必須で、trigger(きっかけ)と measures(前後の測定)と一緒に残る。"
    )]
    async fn save_plan(
        &self,
        params: Parameters<SavePlanParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        use glaux_core::plan::{Plan, PlanCommand};
        let _activity = self.handle.begin_activity("save_plan");
        let p = params.0;
        let note = plan_note(&p.why, p.trigger, p.measures)?;
        let plans = self.handle.get_plans().await?;
        let kind = p.kind.unwrap_or_else(|| "melody".to_owned());
        let derived_from = match &p.derived_from {
            Some(d) => {
                let id = parse_plan_id(d)?;
                Some(
                    plans
                        .doc()
                        .plans
                        .get(&id)
                        .ok_or_else(|| format!("派生元の計画が見つかりません: {d}"))?
                        .reference(),
                )
            }
            None => None,
        };
        let (command, subject) = match &p.plan_id {
            Some(pid) => {
                let id = parse_plan_id(pid)?;
                let old = plans.doc().plans.get(&id).ok_or_else(|| {
                    format!("計画が見つかりません: {pid}(新しく作るなら plan_id を省略)")
                })?;
                let state = match p.state.as_deref() {
                    None => old.state.clone(),
                    Some("adopted") => None,
                    Some(s) => Some(s.to_owned()),
                };
                // 案のまま直すなら、案の音(編集の列と、出したときの指紋)を引き継ぐ
                let still_proposal = state.as_deref() == Some("proposal");
                let plan = Plan {
                    patch_base: if still_proposal {
                        old.patch_base.clone()
                    } else {
                        Default::default()
                    },
                    patch: if still_proposal {
                        old.patch.clone()
                    } else {
                        vec![]
                    },
                    group: if still_proposal {
                        old.group.clone()
                    } else {
                        None
                    },
                    state,
                    id,
                    name: p.name.unwrap_or_else(|| old.name.clone()),
                    kind,
                    rev: old.rev + 1,
                    derived_from: derived_from.or_else(|| old.derived_from.clone()),
                    body: {
                        // 曲全体の計画で sections(区間の設計)を書かなければ、今の区間の設計を引き継ぐ
                        let mut body = p.body;
                        glaux_core::plan::keep_song_sections(old, &mut body, false);
                        body
                    },
                };
                let subject =
                    glaux_core::tr!("計画を置き換える: {}", "Replace plan: {}", plan.name);
                (PlanCommand::Replace { plan }, subject)
            }
            None => {
                let name = p
                    .name
                    .filter(|n| !n.trim().is_empty())
                    .ok_or("新しい計画には name が要ります")?;
                let plan = Plan {
                    patch_base: Default::default(),
                    patch: vec![],
                    group: None,
                    state: match p.state.as_deref() {
                        None | Some("adopted") => None,
                        Some(s) => Some(s.to_owned()),
                    },
                    id: glaux_core::PlanId::new(),
                    name,
                    kind,
                    rev: 1,
                    derived_from,
                    body: p.body,
                };
                let subject = glaux_core::tr!("計画を作る: {}", "Create plan: {}", plan.name);
                (PlanCommand::Create { plan }, subject)
            }
        };
        let id = command.plan_id().clone();
        let entry = self
            .handle
            .apply_plan(
                command,
                self.author(&ctx),
                p.subject.unwrap_or(subject),
                note,
            )
            .await?;
        let plans = self.handle.get_plans().await?;
        let (project, _) = self.handle.get_project_shared().await?;
        let plan = plans
            .doc()
            .plans
            .get(&id)
            .ok_or("保存した計画が見つかりません")?;
        Ok(JsonText(json!({
            "entry_id": entry,
            "plan": plan_summary(plan, &project),
        })))
    }

    #[tool(
        description = "計画の一部を変える(JSON Pointer の道で set / insert / remove)。変えた所の前後(changed)を返す。why は必須で、\
        trigger と measures(前後の測定)と一緒に計画の履歴に残る。形に合わない値があれば全体を適用しない。\
        上の粒度から直す(区間の register・density・rhythm_family → 句 → 骨格)。"
    )]
    async fn edit_plan(
        &self,
        params: Parameters<EditPlanParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        use glaux_core::plan::{PlanCommand, PlanOp};
        let _activity = self.handle.begin_activity("edit_plan");
        let p = params.0;
        let note = plan_note(&p.why, p.trigger, p.measures)?;
        let id = parse_plan_id(&p.plan_id)?;
        if p.ops.is_empty() {
            return Err("ops が空です".to_owned());
        }
        let ops: Vec<PlanOp> = p
            .ops
            .into_iter()
            .enumerate()
            .map(|(i, v)| {
                serde_json::from_value(v).map_err(|e| {
                    format!("ops[{i}]: {e}(形は {{\"op\":\"set\",\"path\":\"/..\",\"value\":..}} / insert / remove)")
                })
            })
            .collect::<Result<_, _>>()?;
        let plans = self.handle.get_plans().await?;
        let old = plans
            .doc()
            .plans
            .get(&id)
            .ok_or_else(|| format!("計画が見つかりません: {id}"))?
            .clone();
        let subject = p.subject.unwrap_or_else(|| {
            let paths: Vec<&str> = ops.iter().map(|o| o.path()).collect();
            glaux_core::tr!("計画を変える: {}", "Change plan: {}", paths.join(", "))
        });
        let entry = self
            .handle
            .apply_plan(
                PlanCommand::Edit {
                    id: id.clone(),
                    rev: old.rev + 1,
                    ops,
                },
                self.author(&ctx),
                subject,
                note,
            )
            .await?;
        let plans = self.handle.get_plans().await?;
        let (project, _) = self.handle.get_project_shared().await?;
        let plan = plans.doc().plans.get(&id).ok_or("計画が見つかりません")?;
        Ok(JsonText(json!({
            "entry_id": entry,
            "plan": plan_summary(plan, &project),
            "changed": glaux_core::plan::diff(&old.body, &plan.body),
        })))
    }

    #[tool(
        description = "計画を消す(undo_plan で戻せる)。why は必須。この計画から作ったクリップの参照は残る(get_plan で plan_missing \
        と出る)。"
    )]
    async fn delete_plan(
        &self,
        params: Parameters<DeletePlanParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        use glaux_core::plan::PlanCommand;
        let _activity = self.handle.begin_activity("delete_plan");
        let p = params.0;
        let note = plan_note(&p.why, p.trigger, None)?;
        let id = parse_plan_id(&p.plan_id)?;
        let plans = self.handle.get_plans().await?;
        let name = plans
            .doc()
            .plans
            .get(&id)
            .map(|p| p.name.clone())
            .ok_or_else(|| format!("計画が見つかりません: {id}"))?;
        let entry = self
            .handle
            .apply_plan(
                PlanCommand::Delete { id: id.clone() },
                self.author(&ctx),
                glaux_core::tr!("計画を消す: {name}", "Delete plan: {name}"),
                note,
            )
            .await?;
        Ok(JsonText(json!({ "entry_id": entry, "deleted": id })))
    }

    #[tool(
        description = "計画を読む。plan_id を省略すると一覧、渡すと中身(rev で前の版、compare_rev / compare_plan で差)。clips \
        はこの計画から作ったクリップと状態: up_to_date(計画のまま)/ plan_ahead(計画が先に進み、作り直し待ち)。"
    )]
    async fn get_plan(&self, params: Parameters<GetPlanParams>) -> ToolResult {
        let _activity = self.handle.begin_activity("get_plan");
        let p = params.0;
        let plans = self.handle.get_plans().await?;
        let (project, _) = self.handle.get_project_shared().await?;
        let Some(pid) = &p.plan_id else {
            let list: Vec<Value> = plans
                .doc()
                .plans
                .values()
                .map(|plan| plan_summary(plan, &project))
                .collect();
            return Ok(JsonText(json!({
                "plans": list,
                "history": {
                    "entries": plans.history().applied().len(),
                    "redoable": plans.history().redoable().len(),
                },
            })));
        };
        let id = parse_plan_id(pid)?;
        let pick = |rev: u64| {
            glaux_core::plan::plan_at_rev(&plans, &id, rev)
                .ok_or_else(|| format!("計画 {id} の版 {rev} が履歴に見つかりません"))
        };
        let plan = match p.rev {
            Some(r) => pick(r)?,
            None => plans
                .doc()
                .plans
                .get(&id)
                .cloned()
                .ok_or_else(|| format!("計画が見つかりません: {id}"))?,
        };
        let mut out = plan_summary(&plan, &project);
        out["body"] = plan.body.clone();
        if !plan.patch.is_empty() {
            // 案の音: 今の曲に当てると案の音になる編集の列(採用すると当たる)
            out["patch"] = json!(plan.patch);
        }
        if let Some(r) = p.compare_rev {
            let other = pick(r)?;
            out["diff"] = json!({
                "from": { "plan_id": id, "rev": r },
                "items": glaux_core::plan::diff(&other.body, &plan.body),
            });
        }
        if let Some(o) = &p.compare_plan {
            let oid = parse_plan_id(o)?;
            let other = plans
                .doc()
                .plans
                .get(&oid)
                .ok_or_else(|| format!("比べる計画が見つかりません: {o}"))?;
            out["diff"] = json!({
                "from": { "plan_id": oid, "rev": other.rev },
                "items": glaux_core::plan::diff(&other.body, &plan.body),
            });
        }
        Ok(JsonText(out))
    }

    #[tool(
        description = "計画の履歴を新しい順に読む(件名・why・trigger・measures・作者・変えた道)。path を渡すと、\
        その道に触った変更だけ(誰がなぜこの値にしたか)。効果の無かった変更は undo_plan の revert で取り消せる。"
    )]
    async fn plan_log(&self, params: Parameters<PlanLogParams>) -> ToolResult {
        let _activity = self.handle.begin_activity("plan_log");
        let p = params.0;
        let id = p.plan_id.as_deref().map(parse_plan_id).transpose()?;
        if p.path.is_some() && id.is_none() {
            return Err("path は plan_id と一緒に指定してください".to_owned());
        }
        let path = p.path.unwrap_or_default();
        let plans = self.handle.get_plans().await?;
        let limit = p.limit.unwrap_or(20).clamp(1, 200);
        let entries: Vec<Value> = plans
            .history()
            .applied()
            .iter()
            .rev()
            .filter(|e| id.as_ref().is_none_or(|id| e.forward.touches(id, &path)))
            .take(limit)
            .map(crate::plan_view::plan_entry_json)
            .collect();
        Ok(JsonText(json!({
            "entries": entries,
            "redoable": plans.history().redoable().len(),
        })))
    }

    #[tool(
        description = "計画の履歴を動かす。action: undo(既定。n 回)/ redo / revert(entry_id の変更だけを取り消し、後の変更は残す。why \
        は必須)。曲(音符)は変わらない。"
    )]
    async fn undo_plan(
        &self,
        params: Parameters<UndoPlanParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("undo_plan");
        let p = params.0;
        let n = p.n.unwrap_or(1).max(1) as usize;
        match p.action.as_deref().unwrap_or("undo") {
            "undo" => Ok(JsonText(
                json!({ "undone": self.handle.step_plan(n, false).await? }),
            )),
            "redo" => Ok(JsonText(
                json!({ "redone": self.handle.step_plan(n, true).await? }),
            )),
            "revert" => {
                let e = p
                    .entry_id
                    .ok_or("revert には entry_id が要ります(plan_log で確認)")?;
                let id = EntryId::parse(&e).map_err(|e| e.to_string())?;
                let note = plan_note(p.why.as_deref().unwrap_or(""), None, None)?;
                let (entry, conflicts) =
                    self.handle.revert_plan(id, self.author(&ctx), note).await?;
                Ok(JsonText(
                    json!({ "entry_id": entry, "conflicts": conflicts }),
                ))
            }
            a => Err(format!("action は undo / redo / revert(got: {a})")),
        }
    }

    #[tool(
        description = "旋律の構造を曲 → 区間 → 句 → 骨格の層で読む(critique_melody は音と小節の近くを見る)。句の地図(A・A′・B)、\
        区間ごとの音域と密度の曲線、骨格、表情の一様さと、粒度付きの指摘 findings([曲] / [区間] / [句] / [表情])、要約 \
        summary を返す。直すときは上の粒度から。plan は分析から推定した計画で、save_plan の body にそのまま渡せる。"
    )]
    async fn analyze_melody(&self, params: Parameters<CritiqueMelodyParams>) -> ToolResult {
        use glaux_core::melody;
        let _activity = self.handle.begin_activity("analyze_melody");
        let (project, _) = self.handle.get_project_shared().await?;
        // 旋律と曲全体の和音の推定(重い計算は、ほかの要求を止めないよう包む)
        let m = cpu_bound(|| melody_inputs(&project, &params.0))?;
        let chord_at = |t: u64| m.chord_at(t);
        let ctx = melody::Context {
            project: &project,
            chord_at: &chord_at,
            key: m.key,
            genre: m.genre,
            sections: m.sections.clone(),
            target: m.target.clone(),
        };
        let s = cpu_bound(|| glaux_core::melstruct::analyze(&m.notes, &ctx));
        let mut out = serde_json::to_value(&s).map_err(|e| e.to_string())?;
        // 表情の一様さ(強さ・切り方・ビブラートなどが全部同じだと機械的に聞こえる)
        let u = glaux_core::melexpr::uniformity(&m.raw, 0);
        if let Some(f) = out["findings"].as_array_mut() {
            for (sev, what, fix) in glaux_core::melexpr::uniformity_findings(&u) {
                f.push(json!({ "severity": sev, "target": m.target, "what": format!("[表情] {what}"), "fix": fix }));
            }
        }
        out["expression"] = json!(u);
        // 分析から推定した計画(save_plan の body にそのまま渡せる)
        let mut plan = s.to_plan();
        plan.track = Some(m.track_id.to_string());
        out["plan"] = serde_json::to_value(&plan).map_err(|e| e.to_string())?;
        // 骨格は小節・拍と音名で返す(tick より読みやすい)
        let grid = glaux_core::arrange::bar_grid(&project, project.end().0.max(1) + 1);
        out["skeleton"] = json!(s
            .skeleton
            .iter()
            .map(|&(t, p)| {
                let b = grid.partition_point(|(st, _)| *st <= t).saturating_sub(1);
                let beat =
                    (t - grid.get(b).map_or(0, |g| g.0)) as f64 / glaux_core::time::PPQ as f64;
                format!(
                    "{}:{} {}",
                    b + 1,
                    (beat * 100.0).round() / 100.0 + 1.0,
                    glaux_core::chord::note_name(p)
                )
            })
            .collect::<Vec<_>>());
        Ok(JsonText(out))
    }

    #[tool(
        description = "動機(motif か motif_clip_id)を形式に沿って展開して旋律にする(新しいクリップを作る)。全部の音を自分で書くより、\
        動機だけ書いてこれで展開する方が良い。繰り返しはリズムを変え、強拍を和音の音に合わせ、最高音を 1 回だけ置き、\
        終わりは主音で閉じる。critique_melody の結果も返す。seed と form を変えた 2〜3 案を点検と聴き比べで選ぶ。\
        形式の選び方は get_guide melody。"
    )]
    async fn develop_motif(
        &self,
        params: Parameters<DevelopMotifParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        use glaux_core::{chord, melody, motif};
        let _activity = self.handle.begin_activity("develop_motif");
        let p = params.0;
        let tid = glaux_core::TrackId::parse(&p.track_id).map_err(|e| e.to_string())?;
        let (project, _) = self.handle.get_project_shared().await?;
        let track = project.track(&tid).ok_or("トラックが見つかりません")?;
        if track.kind != glaux_core::TrackKind::Midi {
            return Err("MIDI トラックを指定してください".to_owned());
        }
        let first_bar = p.bar.unwrap_or(1).max(1);
        let (clip_start, bar_len) =
            glaux_core::arrange::bar_range(&project, first_bar, 1).ok_or("小節を数えられません")?;
        // 動機
        let notes: Vec<motif::MotifNote> = match (&p.motif, &p.motif_clip_id) {
            (Some(m), _) => motif::parse_motif(&m.replace('|', " "))?,
            (None, Some(c)) => {
                let cid = glaux_core::ClipId::parse(c).map_err(|e| e.to_string())?;
                let (_, clip) = project.clip(&cid).ok_or("動機のクリップが見つかりません")?;
                let ns = clip.playback_notes();
                let first = ns
                    .iter()
                    .map(|n| clip.start.0 + n.pos.0)
                    .min()
                    .ok_or("動機のクリップに音がありません")?;
                let grid = glaux_core::arrange::bar_grid(&project, first + 1);
                let bar0 = grid
                    .iter()
                    .rev()
                    .find(|(s, _)| *s <= first)
                    .map_or(0, |g| g.0);
                ns.iter()
                    .map(|n| motif::MotifNote {
                        offset: clip.start.0 + n.pos.0 - bar0,
                        dur: n.dur.0,
                        pitch: n.pitch,
                    })
                    .collect()
            }
            (None, None) => return Err("motif か motif_clip_id を指定してください".to_owned()),
        };
        let plan = motif::parse_plan(p.form.as_deref().unwrap_or("sentence"))?;
        let motif_end = notes.iter().map(|n| n.offset + n.dur).max().unwrap_or(0);
        let slot_bars = motif_end.div_ceil(bar_len).clamp(1, 4);
        let total_bars = slot_bars as u32 * plan.len() as u32;
        let clip_len = glaux_core::arrange::bar_range(&project, first_bar, total_bars)
            .ok_or("小節を数えられません")?
            .1;
        // 和音(クリップの頭からの tick → 和音)
        // 和音(指定が無ければ曲全体から推定する。重いので、ほかの要求を止めないよう包む)
        let (spans, chords_list) = cpu_bound(|| {
            melody_chords(
                &project,
                &tid,
                p.chords.as_deref(),
                p.key.as_deref(),
                first_bar,
                total_bars,
                clip_start,
                clip_len,
            )
        })?;
        let look = motif::chord_lookup(&spans, &chords_list);
        // キー: 指定 → 進行の最初の和音と動機から推定
        let key = match &p.key {
            Some(k) => {
                chord::Key::parse(k).ok_or_else(|| format!("key は \"C major\" の形(got: {k})"))?
            }
            None => melody::guess_key(
                &notes
                    .iter()
                    .map(|n| melody::MelNote {
                        pos: n.offset,
                        dur: n.dur,
                        pitch: n.pitch,
                    })
                    .chain(chords_list.iter().flat_map(|c| {
                        c.pitch_classes().into_iter().map(|pc| melody::MelNote {
                            pos: 0,
                            dur: 240,
                            pitch: 60 + pc,
                        })
                    }))
                    .collect::<Vec<_>>(),
            ),
        };
        let center = notes.iter().map(|n| n.pitch as i32).sum::<i32>() / notes.len() as i32;
        let (low, high) = match &p.range {
            Some(r) => parse_range(Some(r))?,
            None => (
                (center - 10).clamp(0, 117) as u8,
                (center + 10).clamp(10, 127) as u8,
            ),
        };
        let peak_slot = p
            .peak_bar
            .map(|b| (b.saturating_sub(first_bar) / slot_bars as u32) as usize);
        let peak_pitch = match &p.peak {
            Some(pk) => Some(
                chord::parse_note(pk).ok_or_else(|| format!("peak の音名が読めません: {pk}"))?,
            ),
            None => None,
        };
        let opts = motif::Options {
            key,
            low,
            high,
            peak_slot,
            peak_pitch,
            anticipate: p.anticipate.unwrap_or(0.2).clamp(0.0, 1.0),
            seed: p.seed.unwrap_or(1),
            strong: glaux_core::meter::meter_at(&project, clip_start).strong_ticks(),
            // 歌・管のジャンルは句の終わりに 4 分、それ以外(シンセのリード)は 8 分休む
            breath: if melody::genre(p.genre.as_deref().unwrap_or("pop")).is_some_and(|g| g.breath)
            {
                glaux_core::time::PPQ
            } else {
                glaux_core::time::PPQ / 2
            },
        };
        let out = motif::develop(&notes, &plan, bar_len, &look, &opts)?;
        let clip = melody_clip(
            &out,
            clip_start,
            clip_len,
            bar_len,
            p.velocity.unwrap_or(92),
            p.name.clone().unwrap_or_else(|| "Melody".to_owned()),
        );
        let clip_id = clip.id.clone();
        let genre =
            melody::genre(p.genre.as_deref().unwrap_or("pop")).unwrap_or(&melody::GENRES[0]);
        let crit = melody_critique(&project, &track.name, &out, clip_start, &look, key, genre);
        let label = glaux_core::tr!(
            "旋律の展開({} 小節)",
            "Melody development ({} bars)",
            total_bars
        );
        let command = Command::AddClip { track: tid, clip };
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, label).await?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        v["clip_id"] = json!(clip_id);
        v["bars"] = json!(total_bars);
        v["notes"] = json!(out.len());
        v["key"] = json!(crit.key);
        v["score"] = json!(crit.score);
        v["findings"] = json!(crit.findings);
        v["strengths"] = json!(crit.strengths);
        v["metrics"] = json!(crit.metrics);
        Ok(JsonText(v))
    }

    #[tool(
        description = "旋律を手早く作る(新しいクリップを作る)。役割とジャンルから動機を作って展開し、\
        点検で足切りした案を互いに違う順に並べて先頭を置く。ほかの案の seed・形式・輪郭・点数も返す。place: 2〜3 で 2 \
        番目からの案も複製したトラック(ミュート)に置く。返る motif は手で直して develop_motif に渡せる。\
        区間をまたぐ旋律を上から作るなら plan_melody。"
    )]
    async fn write_melody(
        &self,
        params: Parameters<WriteMelodyParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        use glaux_core::{chord, melgen, melody, motif};
        let _activity = self.handle.begin_activity("write_melody");
        let p = params.0;
        let tid = glaux_core::TrackId::parse(&p.track_id).map_err(|e| e.to_string())?;
        let (project, _) = self.handle.get_project_shared().await?;
        // パートの計画があれば目安にする(鳴らさない・固定の区間には書かず、音域の帯へ寄せる)
        let part = self.part_plan(&p.track_id, p.follow_plan).await?;
        let no_part_plan = part.is_none() && p.follow_plan != Some(false);
        let track = project.track(&tid).ok_or("トラックが見つかりません")?;
        if track.kind != glaux_core::TrackKind::Midi {
            return Err("MIDI トラックを指定してください".to_owned());
        }
        let role_name = p.role.as_deref().unwrap_or("chorus");
        let role = melgen::role(role_name).ok_or_else(|| {
            format!("role は verse / pre / chorus / hook / lead(got: {role_name})")
        })?;
        let genre_name = p.genre.as_deref().unwrap_or("pop");
        let genre = melody::genre(genre_name).ok_or_else(|| {
            format!("genre は pop / edm / trap / lofi / jazz / funk(got: {genre_name})")
        })?;
        let vocab = melgen::vocab(genre_name);
        let first_bar = p.bar.unwrap_or(1).max(1);
        let (bar0, bar_len) =
            glaux_core::arrange::bar_range(&project, first_bar, 1).ok_or("小節を数えられません")?;
        // 拍子(区間の最初の小節。変拍子はまとまりの頭が強拍)
        let meter = glaux_core::meter::meter_at(&project, bar0);
        let step = glaux_core::meter::STEP;
        // 動機のリズム(固定するとき)
        let fixed = match &p.rhythm {
            Some(r) => {
                let (notes, len) = melgen::parse_grid(r, step)?;
                if len > bar_len * 2 {
                    return Err("rhythm は 2 小節まで".to_owned());
                }
                Some((notes, len.div_ceil(bar_len).max(1), r.clone()))
            }
            None => None,
        };
        let forms: Vec<String> = match &p.form {
            Some(f) => vec![f.clone()],
            None => role.forms.iter().map(|f| f.to_string()).collect(),
        };
        for f in &forms {
            motif::parse_plan(f)?;
        }
        let contours: Vec<melgen::Contour> = match &p.contour {
            Some(c) => vec![melgen::Contour::parse(c).ok_or_else(|| {
                format!("contour は arch / rise / fall / valley / flat_hook(got: {c})")
            })?],
            None => role.contours.to_vec(),
        };
        let bars = p.bars.unwrap_or(8).clamp(1, 64);
        // 動機の長さ(案ごとに選ぶ候補)。4 小節以下の偶数小節の区間は 1 小節と 2 小節を案ごとに混ぜる
        // (1 小節の動機は全部同じリズムに、2 小節の動機は繰り返しが無くなりやすい。点検の点数で選ぶ)
        let motif_bar_choices: Vec<u64> = match (&fixed, p.motif_bars) {
            (Some((_, b, _)), _) => vec![*b],
            (None, Some(b)) => vec![b.clamp(1, 2) as u64],
            (None, None) => {
                if bars <= 4 {
                    if bars.is_multiple_of(2) {
                        vec![1, 2]
                    } else {
                        vec![1]
                    }
                } else if !genre.breath && forms.iter().all(|f| f == "loop") {
                    vec![1]
                } else {
                    vec![2]
                }
            }
        };
        let unit = *motif_bar_choices.iter().max().unwrap_or(&1);
        let total_bars = (bars as u64).div_ceil(unit) as u32 * unit as u32;
        let (clip_start, clip_len) =
            glaux_core::arrange::bar_range(&project, first_bar, total_bars)
                .ok_or("小節を数えられません")?;
        // 和音(指定が無ければ曲全体から推定する。重いので、ほかの要求を止めないよう包む)
        let (spans, chords_list) = cpu_bound(|| {
            melody_chords(
                &project,
                &tid,
                p.chords.as_deref(),
                p.key.as_deref(),
                first_bar,
                total_bars,
                clip_start,
                clip_len,
            )
        })?;
        let look = motif::chord_lookup(&spans, &chords_list);
        let key = match &p.key {
            Some(k) => {
                chord::Key::parse(k).ok_or_else(|| format!("key は \"C major\" の形(got: {k})"))?
            }
            None => {
                if chords_list.is_empty() {
                    return Err(
                        "下の和音が見つかりません。chords か key を指定してください".to_owned()
                    );
                }
                melody::guess_key(
                    &chords_list
                        .iter()
                        .flat_map(|c| {
                            c.pitch_classes().into_iter().map(|pc| melody::MelNote {
                                pos: 0,
                                dur: 240,
                                pitch: 60 + pc,
                            })
                        })
                        .collect::<Vec<_>>(),
                )
            }
        };
        let (low, high) = match (&p.range, &part) {
            (Some(r), _) => parse_range(Some(r))?,
            // 範囲を指定しなければ、パートの計画の音域の帯(無ければ役割の既定)
            (None, Some((_, pp))) => glaux_core::planfit::register_for_range(
                &project,
                pp,
                clip_start,
                clip_start + clip_len,
            )
            .unwrap_or(role.range),
            (None, None) => role.range,
        };
        let peak_pitch = match &p.peak {
            Some(pk) => Some(
                chord::parse_note(pk).ok_or_else(|| format!("peak の音名が読めません: {pk}"))?,
            ),
            None => None,
        };
        let anticipate = p.anticipate.unwrap_or(vocab.anticipate).clamp(0.0, 1.0);
        let n = p.candidates.unwrap_or(4).clamp(1, 12);
        // 既定は始まりの小節番号(区間ごとに違う案になる)
        let base_seed = p.seed.unwrap_or(first_bar as u64);
        let start = (low as f64 + (high as f64 - low as f64) * role.start).round() as u8;
        struct Cand {
            seed: u64,
            form: String,
            contour: melgen::Contour,
            rhythm: String,
            motif: Vec<motif::MotifNote>,
            out: Vec<motif::Out>,
            crit: melody::MelodyCritique,
        }
        // 案を作って点検する計算は重いので、非同期の処理の外で(cpu_bound)
        let cands = cpu_bound(|| {
            let mut cands: Vec<Cand> = Vec::new();
            for k in 0..n as u64 {
                let seed = base_seed.wrapping_add(k);
                let form = forms[(seed % forms.len() as u64) as usize].clone();
                let contour =
                    contours[((seed / forms.len() as u64) % contours.len() as u64) as usize];
                let motif_bars = motif_bar_choices[((seed.wrapping_mul(0x9E37_79B9_7F4A_7C15)
                    >> 33)
                    % motif_bar_choices.len() as u64)
                    as usize];
                let slots = (total_bars as u64 / motif_bars) as usize;
                let peak_slot = p
                    .peak_bar
                    .map(|b| (b.saturating_sub(first_bar) as u64 / motif_bars) as usize);
                let (rhythm, rhythm_name) = match &fixed {
                    Some((r, _, name)) => (r.clone(), name.clone()),
                    None => {
                        melgen::pick_rhythm(vocab, role, motif_bars, &meter, genre.breath, seed)
                    }
                };
                let spec = melgen::MotifSpec {
                    key,
                    contour,
                    low,
                    high,
                    start,
                    span: role.span,
                    bar_len,
                    strong: meter.strong_ticks(),
                    chord_at: &look,
                    seed,
                };
                let m = melgen::make_motif(&rhythm, &spec);
                let plan = melgen::fit_form(&motif::parse_plan(&form)?, slots);
                let opts = motif::Options {
                    key,
                    low,
                    high,
                    peak_slot,
                    peak_pitch,
                    anticipate,
                    seed,
                    strong: meter.strong_ticks(),
                    breath: if genre.breath {
                        glaux_core::time::PPQ
                    } else {
                        glaux_core::time::PPQ / 2
                    },
                };
                let out = motif::develop(&m, &plan, bar_len, &look, &opts)?;
                let crit =
                    melody_critique(&project, &track.name, &out, clip_start, &look, key, genre);
                cands.push(Cand {
                    seed,
                    form,
                    contour,
                    rhythm: rhythm_name,
                    motif: m,
                    out,
                    crit,
                });
            }
            Ok::<_, String>(cands)
        })?;
        // 点数は足切りにだけ使い、通った案は互いに違う順に並べる(最大の点の案が良い旋律とは限らない)
        let gate = p.gate.unwrap_or(60).min(100);
        let best_pick = match p.pick.as_deref().unwrap_or("diverse") {
            "diverse" => false,
            "best" => true,
            other => return Err(format!("pick は diverse / best(got: {other})")),
        };
        let infos: Vec<melgen::CandInfo> = cands
            .iter()
            .map(|c| melgen::CandInfo {
                score: c.crit.score,
                form: c.form.clone(),
                contour: c.contour,
                rhythm: c.rhythm.clone(),
                pitches: c.out.iter().map(|o| o.pitch).collect(),
            })
            .collect();
        let (order, passed) = melgen::order_candidates(&infos, gate, best_pick);
        let mut slots: Vec<Option<Cand>> = cands.into_iter().map(Some).collect();
        let cands: Vec<Cand> = order.iter().filter_map(|&i| slots[i].take()).collect();
        let place = p.place.unwrap_or(1).clamp(1, 3).min(cands.len());
        let name = p.name.clone().unwrap_or_else(|| "Melody".to_owned());
        let vel = p.velocity.unwrap_or(92);
        let mut commands = Vec::new();
        let mut placed = Vec::new();
        let mut plan_fit = None;
        for (i, c) in cands.iter().take(place).enumerate() {
            let mut clip = melody_clip(&c.out, clip_start, clip_len, bar_len, vel, name.clone());
            // パートの計画に合わせる(並べる案はどれも同じパートの案)
            if let Some(ns) = clip.notes_mut() {
                let f = fit_to_plan(&project, &part, p.follow_plan, clip_start, ns, true);
                if i == 0 {
                    plan_fit = f;
                }
            }
            let clip_id = clip.id.clone();
            let target = if i == 0 {
                tid.clone()
            } else {
                // 同じ音色のトラックを複製して(ミュートで)置く
                let copy = copy_track_shell(track, format!("{} 案{}", track.name, i + 1));
                let id = copy.id.clone();
                let index = project
                    .tracks
                    .iter()
                    .position(|t| t.id == tid)
                    .map(|x| x + 1);
                commands.push(Command::AddTrack { track: copy, index });
                id
            };
            placed.push(json!({
                "clip_id": clip_id,
                "track_id": target,
                "seed": c.seed,
            }));
            commands.push(Command::AddClip {
                track: target,
                clip,
            });
        }
        let best = &cands[0];
        let summary = |(i, c): (usize, &Cand)| {
            json!({
                "passed": c.crit.score >= gate,
                "placed": i < place,
                "seed": c.seed,
                "form": c.form,
                "contour": c.contour.name(),
                "rhythm": c.rhythm,
                "score": c.crit.score,
                "findings": c.crit.findings.iter().filter(|f| f.severity == "warn").map(|f| f.what.clone()).collect::<Vec<_>>(),
            })
        };
        let label = glaux_core::tr!(
            "旋律を作る({} 小節・{} 案から)",
            "Melody ({} bars, from {} candidates)",
            total_bars,
            cands.len()
        );
        let command = Command::Batch {
            commands,
            label: label.clone(),
        };
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, label).await?;
        let mut v = mutated_json(&m);
        if let Some(f) = &plan_fit {
            v["plan"] = json!(f);
        }
        if no_part_plan {
            v["plan_hint"] = json!(NO_PART_PLAN_HINT);
        }
        v["entry_id"] = json!(entry_id);
        v["placed"] = json!(placed);
        v["clip_id"] = placed[0]["clip_id"].clone();
        v["bars"] = json!(total_bars);
        v["key"] = json!(best.crit.key);
        v["seed"] = json!(best.seed);
        v["form"] = json!(best.form);
        v["contour"] = json!(best.contour.name());
        v["rhythm"] = json!(best.rhythm);
        v["motif"] = json!(melgen::format_motif(&best.motif));
        v["score"] = json!(best.crit.score);
        v["findings"] = json!(best.crit.findings);
        v["strengths"] = json!(best.crit.strengths);
        v["metrics"] = json!(best.crit.metrics);
        v["candidates"] = json!(cands.iter().enumerate().map(summary).collect::<Vec<_>>());
        v["gate"] = json!(gate);
        v["passed"] = json!(passed);
        v["pick"] = json!(if best_pick { "best" } else { "diverse" });
        if passed == 0 {
            v["note"] = json!(format!(
                "足切り({gate} 点)に通った案がありません。点数の最も高い案を置きました。findings を直すか、candidates を増やす・form / contour / rhythm を変えて作り直してください"
            ));
        } else if !best_pick {
            v["note"] = json!(
                "点数は足切りにだけ使い、通った案を互いに違う順に並べています(先頭を置いた)。点数の差より聴いた印象で選び、place: 2〜3 で聴き比べる。使わない案は消す"
            );
        }
        Ok(JsonText(v))
    }

    #[tool(
        description = "小節 1 つ(count で数小節)だけ拍子を変える: 1 拍足す・抜く(サビ前の 2/4、7/8 を 1 小節だけ挟む)。to か beats \
        で指定。延ばすときは小節の終わりに空白を入れ、縮めるときは後ろを削る(消えた音の数は removed_notes)。\
        後ろの内容はずらし、次の小節で元の拍子に戻す。"
    )]
    async fn change_meter(
        &self,
        params: Parameters<ChangeMeterParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("change_meter");
        let p = params.0;
        let (project, _) = self.handle.get_project_shared().await?;
        let (start, _) = glaux_core::arrange::bar_range(&project, p.bar.max(1), 1)
            .ok_or("小節を数えられません")?;
        let cur = glaux_core::meter::meter_at(&project, start);
        let (num, den, grouping) = match (&p.to, p.beats) {
            (Some(t), _) => {
                let t = t.trim();
                let (sig, g) = match t.split_once([' ', '(']) {
                    Some((a, b)) => (a, Some(b.trim_end_matches(')'))),
                    None => (t, None),
                };
                let (n, d) = sig
                    .split_once('/')
                    .ok_or_else(|| format!("to は \"7/8\" の形(got: {t})"))?;
                let n: u8 = n
                    .trim()
                    .parse()
                    .map_err(|_| format!("拍子が読めません: {t}"))?;
                let d: u8 = d
                    .trim()
                    .parse()
                    .map_err(|_| format!("拍子が読めません: {t}"))?;
                let g = match g.map(str::trim).filter(|g| !g.is_empty()) {
                    Some(g) => Some(glaux_core::meter::parse_grouping(g)?),
                    None => None,
                };
                (n, d, g)
            }
            (None, Some(b)) => {
                let n = cur.num as i32 + b;
                if !(1..=64).contains(&n) {
                    return Err(format!("{}/{} に {b} 拍は足せません", cur.num, cur.den));
                }
                (n as u8, cur.den, None)
            }
            (None, None) => return Err("to か beats を指定してください".to_owned()),
        };
        let count = p.count.unwrap_or(1);
        let (cmds, removed) = glaux_core::arrange::change_bar_meter(
            &project,
            p.bar.max(1),
            count,
            num,
            den,
            grouping.clone(),
        )?;
        if cmds.is_empty() {
            return Err("変更がありません".to_owned());
        }
        let label = glaux_core::tr!(
            "{} 小節目{}を {}/{}{} に",
            "Set bar {}{} to {}/{}{}",
            p.bar,
            if count > 1 {
                glaux_core::tr!("から {count} 小節", " (+{count} bars)")
            } else {
                String::new()
            },
            num,
            den,
            grouping
                .as_ref()
                .map(|g| glaux_core::tr!("({})", " ({})", glaux_core::meter::grouping_text(g)))
                .unwrap_or_default()
        );
        let command = Command::batch(label.clone(), cmds);
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, label).await?;
        let (after, _) = self.handle.get_project().await?;
        let meter = glaux_core::meter::meter_at(&after, start);
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        v["meter"] = json!(meter.label());
        v["was"] = json!(cur.label());
        v["bar_ticks"] = json!(meter.len);
        v["removed_notes"] = json!(removed);
        if removed > 0 {
            v["warning"] = json!(format!(
                "縮めた範囲の音 {removed} 個が消えました(戻すなら undo)"
            ));
        }
        Ok(JsonText(v))
    }

    #[tool(
        description = "ポリリズムを置く(新しいクリップ): ratio \"a:b\" = 4 分 b 個の長さに a 個を等間隔に。pitch2 を渡すと b の側(4 \
        分の刻み)も置く。tick で割り切れない誤差は rounding_error_ticks。"
    )]
    async fn write_polyrhythm(
        &self,
        params: Parameters<WritePolyrhythmParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("write_polyrhythm");
        let p = params.0;
        let tid = glaux_core::TrackId::parse(&p.track_id).map_err(|e| e.to_string())?;
        let (project, _) = self.handle.get_project_shared().await?;
        let track = project.track(&tid).ok_or("トラックが見つかりません")?;
        if track.kind != glaux_core::TrackKind::Midi {
            return Err("MIDI トラックを指定してください".to_owned());
        }
        let (a, b) = p
            .ratio
            .split_once(':')
            .and_then(|(a, b)| Some((a.trim().parse::<u32>().ok()?, b.trim().parse::<u32>().ok()?)))
            .filter(|(a, b)| (1..=32).contains(a) && (1..=32).contains(b))
            .ok_or_else(|| format!("ratio は \"3:2\" の形(1〜32。got: {})", p.ratio))?;
        let first_bar = p.bar.unwrap_or(1).max(1);
        let bars = p.bars.unwrap_or(1).clamp(1, 256);
        let (clip_start, clip_len) = glaux_core::arrange::bar_range(&project, first_bar, bars)
            .ok_or("小節を数えられません")?;
        let span = glaux_core::PPQ * b as u64;
        let (pos, err) = glaux_core::meter::polyrhythm(span, a);
        let drum = is_drum_track(track);
        let pitch = parse_pitch(p.pitch.as_deref(), if drum { 37 } else { 72 })?;
        let pitch2 = match &p.pitch2 {
            Some(x) => Some(parse_pitch(Some(x), 42)?),
            None => None,
        };
        let vel = p.velocity.unwrap_or(90).clamp(1, 127);
        let gate = p.gate.unwrap_or(0.5).clamp(0.1, 1.0);
        let spacing = span as f64 / a as f64;
        let mut notes: Vec<(u64, u64, u8, u8)> = Vec::new();
        let mut t = 0u64;
        while t < clip_len {
            for (k, &o) in pos.iter().enumerate() {
                let at = t + o;
                if at >= clip_len {
                    break;
                }
                let v = if k == 0 {
                    (vel as u16 + 12).min(127) as u8
                } else {
                    vel
                };
                notes.push((at, ((spacing * gate).round() as u64).max(1), pitch, v));
            }
            if let Some(p2) = pitch2 {
                for k in 0..b as u64 {
                    let at = t + k * glaux_core::PPQ;
                    if at < clip_len {
                        let v = if k == 0 {
                            vel
                        } else {
                            vel.saturating_sub(12).max(1)
                        };
                        notes.push((at, (glaux_core::PPQ as f64 * gate).round() as u64, p2, v));
                    }
                }
            }
            t += span;
        }
        let name = p.name.clone().unwrap_or_else(|| format!("Poly {a}:{b}"));
        let clip = simple_clip(name, clip_start, clip_len, &notes);
        let clip_id = clip.id.clone();
        let label = glaux_core::tr!(
            "ポリリズム {a}:{b}({bars} 小節)",
            "Polyrhythm {a}:{b} ({bars} bars)"
        );
        let author = self.author(&ctx);
        let (entry_id, m) = flatten(
            self.handle
                .apply(Command::AddClip { track: tid, clip }, author, label)
                .await,
        )?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        v["clip_id"] = json!(clip_id);
        v["notes"] = json!(notes.len());
        v["spacing_ticks"] = json!((spacing * 100.0).round() / 100.0);
        v["rounding_error_ticks"] = json!((err * 100.0).round() / 100.0);
        Ok(JsonText(v))
    }

    #[tool(
        description = "周期の型(\"X..x..x.\" や \"E(5,16)\")を小節線を無視して並べる(新しいクリップ)。元に戻るまでの小節数を \
        realign_bars で返す。ハットやパーカッションに周期の違う型を重ねると、繰り返しでも同じに聞こえにくい。"
    )]
    async fn write_polymeter(
        &self,
        params: Parameters<WritePolymeterParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("write_polymeter");
        let p = params.0;
        let tid = glaux_core::TrackId::parse(&p.track_id).map_err(|e| e.to_string())?;
        let (project, _) = self.handle.get_project_shared().await?;
        let track = project.track(&tid).ok_or("トラックが見つかりません")?;
        if track.kind != glaux_core::TrackKind::Midi {
            return Err("MIDI トラックを指定してください".to_owned());
        }
        let cycle = glaux_core::meter::parse_cycle(&p.pattern)?;
        let unit: u64 = match p.unit.as_deref().unwrap_or("16th").trim() {
            "16th" | "16" => 240,
            "8th" | "8" => 480,
            "quarter" | "4" => 960,
            "8t" => 320,
            "16t" => 160,
            other => other
                .parse::<u64>()
                .ok()
                .filter(|u| (30..=3840).contains(u))
                .ok_or_else(|| {
                    format!("unit は 16th / 8th / quarter / 8t / 16t か tick の数(got: {other})")
                })?,
        };
        let first_bar = p.bar.unwrap_or(1).max(1);
        let bars = p.bars.unwrap_or(4).clamp(1, 256);
        let (clip_start, clip_len) = glaux_core::arrange::bar_range(&project, first_bar, bars)
            .ok_or("小節を数えられません")?;
        let reset = p.reset_every_bars.unwrap_or(0);
        // 頭へ戻す位置(クリップの頭から)
        let mut resets: Vec<u64> = vec![0];
        if reset > 0 {
            let mut b = reset;
            while b < bars {
                if let Some((s, _)) = glaux_core::arrange::bar_range(&project, first_bar + b, 1) {
                    resets.push(s - clip_start);
                }
                b += reset;
            }
        }
        let drum = is_drum_track(track);
        let pitch = parse_pitch(p.pitch.as_deref(), if drum { 37 } else { 72 })?;
        let vel = p.velocity.unwrap_or(90).clamp(1, 107);
        let gate = p.gate.unwrap_or(0.5).clamp(0.1, 1.0);
        let dur = ((unit as f64 * gate).round() as u64).max(1);
        let mut notes: Vec<(u64, u64, u8, u8)> = Vec::new();
        for (ri, &r0) in resets.iter().enumerate() {
            let r1 = resets.get(ri + 1).copied().unwrap_or(clip_len);
            let mut k = 0u64;
            while r0 + k * unit < r1 {
                let c = cycle[(k % cycle.len() as u64) as usize];
                if c != '.' {
                    let v = if c == 'X' { vel + 20 } else { vel };
                    notes.push((r0 + k * unit, dur.min(r1 - (r0 + k * unit)), pitch, v));
                }
                k += 1;
            }
        }
        let cycle_ticks = cycle.len() as u64 * unit;
        let bar_len = glaux_core::meter::meter_at(&project, clip_start).len;
        let realign = glaux_core::meter::lcm(cycle_ticks, bar_len) / bar_len.max(1);
        let name = p.name.clone().unwrap_or_else(|| "Polymeter".to_owned());
        let clip = simple_clip(name, clip_start, clip_len, &notes);
        let clip_id = clip.id.clone();
        let label = glaux_core::tr!(
            "ポリメーター({} ステップの周期、{bars} 小節)",
            "Polymeter ({}-step cycle, {bars} bars)",
            cycle.len()
        );
        let author = self.author(&ctx);
        let (entry_id, m) = flatten(
            self.handle
                .apply(Command::AddClip { track: tid, clip }, author, label)
                .await,
        )?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        v["clip_id"] = json!(clip_id);
        v["notes"] = json!(notes.len());
        v["cycle_steps"] = json!(cycle.len());
        v["cycle"] = json!(cycle.iter().collect::<String>());
        v["realign_bars"] = json!(realign);
        Ok(JsonText(v))
    }

    #[tool(
        description = "変拍子の長い拍・短い拍の比を揺らす(アクサクの揺れ。小節の長さは変えない): long_ratio 1.4 で前へ転がり、1.55 \
        で溜める。拍のまとまりが 2 と 3 の小節(7/8 など)だけが対象。今の位置から計算するので 2 回かけると重なる。"
    )]
    async fn set_meter_feel(
        &self,
        params: Parameters<SetMeterFeelParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("set_meter_feel");
        let p = params.0;
        let long_ratio = p.long_ratio.unwrap_or(1.5);
        let short_skew = p.short_skew.unwrap_or(1.0);
        if !(1.2..=1.8).contains(&long_ratio) {
            return Err(format!("long_ratio は 1.2〜1.8(got: {long_ratio})"));
        }
        if !(0.85..=1.0).contains(&short_skew) {
            return Err(format!("short_skew は 0.85〜1.0(got: {short_skew})"));
        }
        let mut ids: Vec<String> = p.clip_ids.clone().unwrap_or_default();
        if let Some(c) = &p.clip_id {
            if !ids.contains(c) {
                ids.push(c.clone());
            }
        }
        if ids.is_empty() {
            return Err("clip_id か clip_ids を指定してください".to_owned());
        }
        let (project, version) = self.handle.get_project_shared().await?;
        let mut commands = Vec::new();
        let mut total = 0usize;
        let mut touched_bars = std::collections::BTreeSet::new();
        for id in &ids {
            let cid = glaux_core::ClipId::parse(id).map_err(|e| e.to_string())?;
            let (_, clip) = project
                .clip(&cid)
                .ok_or_else(|| format!("クリップが見つかりません: {id}"))?;
            let Some(notes) = clip.notes() else {
                return Err(format!("MIDI クリップではありません: {id}"));
            };
            let start = clip.start.0;
            let meters = glaux_core::meter::bar_meters(&project, start + clip.length.0 + 1);
            let find = |t: u64| {
                let i = meters.partition_point(|m| m.start <= t).checked_sub(1)?;
                meters.get(i)
            };
            let mut changes = Vec::new();
            for n in notes {
                let abs = start + n.pos.0;
                let Some(m) = find(abs) else { continue };
                let Some(segs) = glaux_core::meter::feel_segments(m, long_ratio, short_skew) else {
                    continue;
                };
                let new_abs = m.start + glaux_core::meter::feel_map(&segs, abs - m.start);
                let end = abs + n.dur.0;
                let new_end = if end <= m.start + m.len {
                    m.start + glaux_core::meter::feel_map(&segs, end - m.start)
                } else {
                    end
                };
                let new_pos = new_abs.saturating_sub(start);
                let new_dur = new_end.saturating_sub(new_abs).max(1);
                if new_pos != n.pos.0 || new_dur != n.dur.0 {
                    touched_bars.insert(m.start);
                    changes.push(
                        glaux_core::NoteChange::new(n.id.clone())
                            .pos(glaux_core::Tick(new_pos))
                            .dur(glaux_core::Tick(new_dur)),
                    );
                }
            }
            total += changes.len();
            if !changes.is_empty() {
                commands.push(Command::UpdateNotes { clip: cid, changes });
            }
        }
        if commands.is_empty() {
            return Ok(JsonText(json!({
                "project_version": version,
                "changed": 0,
                "note": "変わる音がありません(拍のまとまりが 2 と 3 の小節が無いか、比が 1.5・1.0)",
            })));
        }
        let label = glaux_core::tr!(
            "拍の揺れ(長い拍 ×{long_ratio:.2}、{total} ノート)",
            "Uneven beats (long beat ×{long_ratio:.2}, {total} notes)"
        );
        let command = Command::batch(label.clone(), commands);
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, label).await?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        v["changed"] = json!(total);
        v["bars"] = json!(touched_bars.len());
        Ok(JsonText(v))
    }

    #[tool(
        description = "旋律に音程の表情を付ける(しゃくり・スクープ・ベンド・フォール・こぶしなどをピッチカーブに展開)。note_ids \
        で選ぶか、target の規則と probability で選ぶ。頭の表情と終わりの表情は重ねられる。歌メロは shakuri を跳躍に、\
        fall を句の終わりに少し。使い分けは get_guide expression。"
    )]
    async fn pitch_gesture(
        &self,
        params: Parameters<PitchGestureParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        use glaux_core::gesture;
        let _activity = self.handle.begin_activity("pitch_gesture");
        let p = params.0;
        let g = gesture::Gesture::parse(&p.kind).ok_or_else(|| {
            format!(
                "kind は shakuri / scoop / plop / slide_in / bend / prebend_release / fall / doit / kobushi / shake(got: {})",
                p.kind
            )
        })?;
        let target = match &p.target {
            Some(t) => gesture::Target::parse(t).ok_or_else(|| {
                format!("target は phrase_start / phrase_end / leap_up / long / all(got: {t})")
            })?,
            None => g.default_target(),
        };
        let (def_amount, def_ms) = g.defaults();
        let amount = p.amount_cents.unwrap_or(def_amount).clamp(0.0, 2400.0);
        let ms = p.time_ms.unwrap_or(def_ms).clamp(10.0, 3000.0);
        let prob = if p.note_ids.is_some() {
            1.0
        } else {
            p.probability.unwrap_or(0.7).clamp(0.0, 1.0)
        };
        let ids = clip_id_list(&p.clip_id, &p.clip_ids)?;
        let (project, version) = self.handle.get_project_shared().await?;
        let mut rng = p.seed.unwrap_or(1).wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        let mut unit = || {
            rng ^= rng >> 12;
            rng ^= rng << 25;
            rng ^= rng >> 27;
            (rng.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11) as f64 / (1u64 << 53) as f64
        };
        let mut commands = Vec::new();
        let mut total = 0usize;
        for id in &ids {
            let cid = glaux_core::ClipId::parse(id).map_err(|e| e.to_string())?;
            let (_, clip) = project
                .clip(&cid)
                .ok_or_else(|| format!("クリップが見つかりません: {id}"))?;
            let notes = clip
                .notes()
                .ok_or_else(|| format!("MIDI クリップではありません: {id}"))?;
            let chosen: Vec<usize> = match &p.note_ids {
                Some(want) => notes
                    .iter()
                    .enumerate()
                    .filter(|(_, n)| want.iter().any(|w| w == n.id.as_str()))
                    .map(|(i, _)| i)
                    .collect(),
                None => gesture::select(notes, target, glaux_core::PPQ)
                    .into_iter()
                    .filter(|_| unit() < prob)
                    .collect(),
            };
            let mut changes = Vec::new();
            for i in chosen {
                let n = &notes[i];
                let abs = clip.start.0 + n.pos.0;
                let bpm = project.tempo_map.bpm_at(glaux_core::Tick(abs));
                let time = (ms as f64 * glaux_core::PPQ as f64 * bpm / 60_000.0).round() as u64;
                let pts = gesture::curve(g, n.dur.0, time, amount);
                let curve = gesture::merge(&n.pitch_curve, &pts);
                if curve != n.pitch_curve {
                    let mut ch = glaux_core::NoteChange::new(n.id.clone()).pitch_curve(curve);
                    // フォール・ドイトは抜けながら消える(音量の曲線が無い音だけ)
                    if matches!(g, gesture::Gesture::Fall | gesture::Gesture::Doit)
                        && p.fade_volume.unwrap_or(true)
                        && n.volume_curve.is_empty()
                    {
                        let start = pts.first().map_or(0, |x| x.0);
                        ch = ch.volume_curve(vec![
                            glaux_core::CurvePoint::new(
                                glaux_core::Tick(start),
                                0.0,
                                glaux_core::CurveShape::EaseIn,
                            ),
                            glaux_core::CurvePoint::new(
                                n.dur,
                                -18.0,
                                glaux_core::CurveShape::Linear,
                            ),
                        ]);
                    }
                    changes.push(ch);
                }
            }
            total += changes.len();
            if !changes.is_empty() {
                commands.push(Command::UpdateNotes { clip: cid, changes });
            }
        }
        if commands.is_empty() {
            return Ok(JsonText(json!({
                "project_version": version,
                "changed": 0,
                "note": "付ける音がありませんでした(target・probability・note_ids を確かめる)",
            })));
        }
        let label = glaux_core::tr!(
            "音程の表情 {}({total} ノート)",
            "Pitch expression {} ({total} notes)",
            p.kind
        );
        let command = Command::batch(label.clone(), commands);
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, label).await?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        v["changed"] = json!(total);
        v["amount_cents"] = json!(amount);
        v["time_ms"] = json!(ms);
        Ok(JsonText(v))
    }

    #[tool(
        description = "伸ばす音にビブラートを付ける(速さ・深さ・始まるまで・終わりの速さ)。style で楽器の型を選び、\
        個々の値で上書きできる。奏法の vibrato より細かく決められ、両方あればこちらが優先。remove: true で外す。"
    )]
    async fn set_vibrato(
        &self,
        params: Parameters<SetVibratoParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("set_vibrato");
        let p = params.0;
        let style = p.style.as_deref().unwrap_or("vocal");
        let mut base = glaux_core::gesture::vibrato_style(style).ok_or_else(|| {
            format!("style は vocal / vocal_strong / strings / guitar / wind / synth(got: {style})")
        })?;
        if let Some(x) = p.rate_hz {
            base.rate_hz = x;
        }
        if let Some(x) = p.depth_cents {
            base.depth_cents = x;
        }
        if let Some(x) = p.delay_ms {
            base.delay_ms = x;
        }
        if let Some(x) = p.fade_in_ms {
            base.fade_in_ms = x;
        }
        if let Some(x) = p.fade_out_ms {
            base.fade_out_ms = x;
        }
        if p.rate_end_hz.is_some() {
            base.rate_end_hz = p.rate_end_hz;
        }
        let remove = p.remove.unwrap_or(false);
        if !remove {
            glaux_core::check_vibrato(&base)?;
        }
        let humanize = p.humanize.unwrap_or(0.1).clamp(0.0, 0.3) as f32;
        let min_len = (p.min_beats.unwrap_or(1.0).max(0.0) * glaux_core::PPQ as f64) as u64;
        let ids = clip_id_list(&p.clip_id, &p.clip_ids)?;
        let (project, version) = self.handle.get_project_shared().await?;
        let mut rng = p.seed.unwrap_or(1).wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        let mut unit = || {
            rng ^= rng >> 12;
            rng ^= rng << 25;
            rng ^= rng >> 27;
            (rng.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11) as f32 / (1u64 << 53) as f32
        };
        let mut commands = Vec::new();
        let mut total = 0usize;
        for id in &ids {
            let cid = glaux_core::ClipId::parse(id).map_err(|e| e.to_string())?;
            let (_, clip) = project
                .clip(&cid)
                .ok_or_else(|| format!("クリップが見つかりません: {id}"))?;
            let notes = clip
                .notes()
                .ok_or_else(|| format!("MIDI クリップではありません: {id}"))?;
            let mut changes = Vec::new();
            for n in notes {
                let chosen = match &p.note_ids {
                    Some(want) => want.iter().any(|w| w == n.id.as_str()),
                    None => n.dur.0 >= min_len,
                };
                if !chosen {
                    continue;
                }
                if remove {
                    if n.vibrato.is_some() {
                        changes.push(glaux_core::NoteChange::new(n.id.clone()).vibrato(
                            glaux_core::Vibrato {
                                depth_cents: 0.0,
                                ..base
                            },
                        ));
                    }
                    continue;
                }
                let mut v = base;
                if humanize > 0.0 {
                    v.depth_cents =
                        (v.depth_cents * (1.0 + humanize * (unit() * 2.0 - 1.0))).clamp(0.0, 300.0);
                    v.rate_hz = (v.rate_hz * (1.0 + humanize * 0.5 * (unit() * 2.0 - 1.0)))
                        .clamp(0.5, 12.0);
                    v.depth_cents = (v.depth_cents * 10.0).round() / 10.0;
                    v.rate_hz = (v.rate_hz * 100.0).round() / 100.0;
                }
                changes.push(glaux_core::NoteChange::new(n.id.clone()).vibrato(v));
            }
            total += changes.len();
            if !changes.is_empty() {
                commands.push(Command::UpdateNotes { clip: cid, changes });
            }
        }
        if commands.is_empty() {
            return Ok(JsonText(json!({
                "project_version": version,
                "changed": 0,
                "note": "付ける音がありませんでした(min_beats・note_ids を確かめる)",
            })));
        }
        let label = if remove {
            glaux_core::tr!(
                "ビブラートを外す({total} ノート)",
                "Remove vibrato ({total} notes)"
            )
        } else {
            glaux_core::tr!(
                "ビブラート {style}({total} ノート)",
                "Vibrato {style} ({total} notes)"
            )
        };
        let command = Command::batch(label.clone(), commands);
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, label).await?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        v["changed"] = json!(total);
        v["vibrato"] = json!(base);
        Ok(JsonText(v))
    }

    #[tool(
        description = "旋律に装飾音(前打音・モルデント・ターン・トリル・シュライファー)を付ける。note_ids で選ぶか、target の規則と \
        probability で選ぶ。短前打音は前の音を短くして置き、短すぎる音は飛ばす。ジャンルごとの使い方は get_guide \
        expression。"
    )]
    async fn add_ornament(
        &self,
        params: Parameters<AddOrnamentParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        use glaux_core::{gesture, melody, ornament};
        let _activity = self.handle.begin_activity("add_ornament");
        let p = params.0;
        let kind = ornament::Ornament::parse(&p.kind).ok_or_else(|| {
            format!(
                "kind は acciaccatura / appoggiatura / mordent / inverted_mordent / turn / trill / schleifer(got: {})",
                p.kind
            )
        })?;
        let target = match &p.target {
            Some(t) => gesture::Target::parse(t).ok_or_else(|| {
                format!("target は phrase_start / phrase_end / leap_up / long / all(got: {t})")
            })?,
            None => match kind {
                ornament::Ornament::Acciaccatura | ornament::Ornament::Schleifer => {
                    gesture::Target::LeapUp
                }
                ornament::Ornament::Appoggiatura => gesture::Target::PhraseEnd,
                _ => gesture::Target::Long,
            },
        };
        let prob = if p.note_ids.is_some() {
            1.0
        } else {
            p.probability.unwrap_or(0.5).clamp(0.0, 1.0)
        };
        let ids = clip_id_list(&p.clip_id, &p.clip_ids)?;
        let (project, version) = self.handle.get_project_shared().await?;
        let mut rng = p.seed.unwrap_or(1).wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        let mut unit = || {
            rng ^= rng >> 12;
            rng ^= rng << 25;
            rng ^= rng >> 27;
            (rng.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11) as f64 / (1u64 << 53) as f64
        };
        let mut commands = Vec::new();
        let mut total = 0usize;
        let mut skipped = 0usize;
        for id in &ids {
            let cid = glaux_core::ClipId::parse(id).map_err(|e| e.to_string())?;
            let (_, clip) = project
                .clip(&cid)
                .ok_or_else(|| format!("クリップが見つかりません: {id}"))?;
            let notes = clip
                .notes()
                .ok_or_else(|| format!("MIDI クリップではありません: {id}"))?;
            if notes.is_empty() {
                continue;
            }
            let (tonic, mode) = match &p.key {
                Some(k) => parse_scale(k)?,
                None => key_scale(melody::guess_key(
                    &notes
                        .iter()
                        .map(|n| melody::MelNote {
                            pos: n.pos.0,
                            dur: n.dur.0,
                            pitch: n.pitch,
                        })
                        .collect::<Vec<_>>(),
                )),
            };
            let scale = glaux_core::transform::Scale::new(
                glaux_core::harmony::scale_pitch_classes(tonic, mode),
            );
            let bpm = project.tempo_map.bpm_at(clip.start);
            let ms_tick = |ms: f64| (ms * glaux_core::PPQ as f64 * bpm / 60_000.0).round() as u64;
            // 8 分の 20%(45〜125ms)
            let eighth_ms = 30_000.0 / bpm;
            let grace_ms = p
                .grace_ms
                .unwrap_or((eighth_ms * 0.2).clamp(45.0, 125.0))
                .clamp(20.0, 250.0);
            let rate = p.trill_rate.unwrap_or(10.0).clamp(4.0, 16.0);
            let opts = ornament::OrnamentOptions {
                grace: ms_tick(grace_ms).max(15),
                trill_step: ms_tick(1000.0 / rate).max(15),
                trill_from_upper: p.trill_start.as_deref() == Some("upper"),
                trill_turn_end: p.trill_end.as_deref() == Some("turn"),
                vel_ratio: p.vel_ratio.unwrap_or(0.7).clamp(0.1, 1.0),
                interval: p.interval,
            };
            let chosen: Vec<usize> = match &p.note_ids {
                Some(want) => notes
                    .iter()
                    .enumerate()
                    .filter(|(_, n)| want.iter().any(|w| w == n.id.as_str()))
                    .map(|(i, _)| i)
                    .collect(),
                None => gesture::select(notes, target, glaux_core::PPQ)
                    .into_iter()
                    .filter(|_| unit() < prob)
                    .collect(),
            };
            let prev = ornament::previous_in_line(notes);
            // 音ごとの新しい (位置, 長さ)(本音の変更と前の音の短縮が重なっても両方効くように)
            let mut moved: std::collections::BTreeMap<usize, (u64, u64)> = Default::default();
            let mut added: Vec<glaux_core::Note> = Vec::new();
            for i in chosen {
                let Some(d) = ornament::decorate(notes, i, prev[i], kind, &scale, &opts) else {
                    skipped += 1;
                    continue;
                };
                total += 1;
                if (d.main_pos, d.main_dur) != (notes[i].pos.0, notes[i].dur.0) {
                    moved.insert(i, (d.main_pos, d.main_dur));
                }
                if let Some((j, len)) = d.shorten_prev {
                    let cur = moved
                        .get(&j)
                        .copied()
                        .unwrap_or((notes[j].pos.0, notes[j].dur.0));
                    let end = notes[j].pos.0 + len;
                    moved.insert(j, (cur.0, end.saturating_sub(cur.0).min(cur.1).max(1)));
                }
                for (pos, dur, pitch, vel) in d.added {
                    added.push(glaux_core::Note {
                        locked: false,
                        id: glaux_core::NoteId::new(),
                        pos: glaux_core::Tick(pos),
                        dur: glaux_core::Tick(dur.max(1)),
                        pitch,
                        vel,
                        articulation: Default::default(),
                        pitch_curve: vec![],
                        glide_ms: None,
                        vibrato: None,
                        volume_curve: vec![],
                        brightness_curve: vec![],
                        condition: None,
                    });
                }
            }
            if !moved.is_empty() {
                commands.push(Command::UpdateNotes {
                    clip: cid.clone(),
                    changes: moved
                        .iter()
                        .map(|(&i, &(pos, dur))| {
                            glaux_core::NoteChange::new(notes[i].id.clone())
                                .pos(glaux_core::Tick(pos))
                                .dur(glaux_core::Tick(dur))
                        })
                        .collect(),
                });
            }
            if !added.is_empty() {
                commands.push(Command::AddNotes {
                    clip: cid,
                    notes: added,
                });
            }
        }
        if commands.is_empty() {
            return Ok(JsonText(json!({
                "project_version": version,
                "changed": 0,
                "skipped": skipped,
                "note": "付けられる音がありませんでした(音が短すぎるか、target・probability・note_ids を確かめる)",
            })));
        }
        let label = glaux_core::tr!(
            "装飾音 {}({total} ノート)",
            "Ornament {} ({total} notes)",
            p.kind
        );
        let command = Command::batch(label.clone(), commands);
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, label).await?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        v["decorated"] = json!(total);
        v["skipped"] = json!(skipped);
        Ok(JsonText(v))
    }

    #[tool(
        description = "旋律を伴奏より少し先(20〜40ms)に鳴らして浮き上がらせる。和音のあるクリップはいちばん上の音だけ、\
        単音の旋律はすべての音を前へ(終わりの位置は変えない)。"
    )]
    async fn melody_lead(
        &self,
        params: Parameters<MelodyLeadParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("melody_lead");
        let p = params.0;
        let lead_ms = p.lead_ms.unwrap_or(20.0);
        if !(0.0..=60.0).contains(&lead_ms) {
            return Err(format!("lead_ms は 0〜60(got: {lead_ms})"));
        }
        let by_velocity = match p.mode.as_deref().unwrap_or("fixed") {
            "fixed" => false,
            "by_velocity" => true,
            other => return Err(format!("mode は fixed / by_velocity(got: {other})")),
        };
        let ids = clip_id_list(&p.clip_id, &p.clip_ids)?;
        let (project, version) = self.handle.get_project_shared().await?;
        let mut commands = Vec::new();
        let mut total = 0usize;
        for id in &ids {
            let cid = glaux_core::ClipId::parse(id).map_err(|e| e.to_string())?;
            let (_, clip) = project
                .clip(&cid)
                .ok_or_else(|| format!("クリップが見つかりません: {id}"))?;
            let notes = clip
                .notes()
                .ok_or_else(|| format!("MIDI クリップではありません: {id}"))?;
            let bpm = project.tempo_map.bpm_at(clip.start);
            let lead = (lead_ms * glaux_core::PPQ as f64 * bpm / 60_000.0).round() as u64;
            let changes: Vec<glaux_core::NoteChange> =
                glaux_core::ornament::melody_lead(notes, lead, by_velocity, 10)
                    .into_iter()
                    .map(|(i, pos)| {
                        let n = &notes[i];
                        glaux_core::NoteChange::new(n.id.clone())
                            .pos(glaux_core::Tick(pos))
                            .dur(glaux_core::Tick(n.dur.0 + (n.pos.0 - pos)))
                    })
                    .collect();
            total += changes.len();
            if !changes.is_empty() {
                commands.push(Command::UpdateNotes { clip: cid, changes });
            }
        }
        if commands.is_empty() {
            return Ok(JsonText(
                json!({ "project_version": version, "changed": 0 }),
            ));
        }
        let label = glaux_core::tr!(
            "旋律を {lead_ms:.0}ms 先に({total} ノート)",
            "Melody {lead_ms:.0}ms ahead ({total} notes)"
        );
        let command = Command::batch(label.clone(), commands);
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, label).await?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        v["changed"] = json!(total);
        Ok(JsonText(v))
    }

    #[tool(
        description = "1 音の中の音量・明るさの動きを付ける: swell / fade / sfz / fp / pulse / open / close。note_ids か target \
        の規則(既定 long = 1 拍以上)で選ぶ。CLAP 音源にも 1 音ごとに届く。トラック全体の動きは shape_automation。"
    )]
    async fn note_dynamics(
        &self,
        params: Parameters<NoteDynamicsParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        use glaux_core::gesture;
        let _activity = self.handle.begin_activity("note_dynamics");
        let p = params.0;
        let d = gesture::Dynamic::parse(&p.kind).ok_or_else(|| {
            format!(
                "kind は swell / fade / sfz / fp / pulse / open / close(got: {})",
                p.kind
            )
        })?;
        let target = match &p.target {
            Some(t) => gesture::Target::parse(t).ok_or_else(|| {
                format!("target は phrase_start / phrase_end / leap_up / long / all(got: {t})")
            })?,
            None => gesture::Target::Long,
        };
        let (def_amount, def_ms) = d.defaults();
        let amount = if d.is_brightness() {
            p.amount.unwrap_or(def_amount).clamp(0.0, 1.0)
        } else {
            p.amount.unwrap_or(def_amount).clamp(0.0, 60.0)
        };
        let ms = p.time_ms.unwrap_or(def_ms.max(1.0)).clamp(10.0, 3000.0);
        let prob = if p.note_ids.is_some() {
            1.0
        } else {
            p.probability.unwrap_or(1.0).clamp(0.0, 1.0)
        };
        let remove = p.remove.unwrap_or(false);
        let ids = clip_id_list(&p.clip_id, &p.clip_ids)?;
        let (project, version) = self.handle.get_project_shared().await?;
        let mut rng = p.seed.unwrap_or(1).wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        let mut unit = || {
            rng ^= rng >> 12;
            rng ^= rng << 25;
            rng ^= rng >> 27;
            (rng.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11) as f64 / (1u64 << 53) as f64
        };
        let mut commands = Vec::new();
        let mut total = 0usize;
        for id in &ids {
            let cid = glaux_core::ClipId::parse(id).map_err(|e| e.to_string())?;
            let (_, clip) = project
                .clip(&cid)
                .ok_or_else(|| format!("クリップが見つかりません: {id}"))?;
            let notes = clip
                .notes()
                .ok_or_else(|| format!("MIDI クリップではありません: {id}"))?;
            let chosen: Vec<usize> = match &p.note_ids {
                Some(want) => notes
                    .iter()
                    .enumerate()
                    .filter(|(_, n)| want.iter().any(|w| w == n.id.as_str()))
                    .map(|(i, _)| i)
                    .collect(),
                None if remove => (0..notes.len()).collect(),
                None => gesture::select(notes, target, glaux_core::PPQ)
                    .into_iter()
                    .filter(|_| unit() < prob)
                    .collect(),
            };
            let bpm = project.tempo_map.bpm_at(clip.start);
            let time = (ms as f64 * glaux_core::PPQ as f64 * bpm / 60_000.0).round() as u64;
            let mut changes = Vec::new();
            for i in chosen {
                let n = &notes[i];
                let curve: Vec<glaux_core::CurvePoint> = if remove {
                    vec![]
                } else {
                    d.curve(n.dur.0, time, amount)
                        .into_iter()
                        .map(|(t, v, sh)| glaux_core::CurvePoint::new(glaux_core::Tick(t), v, sh))
                        .collect()
                };
                let current = if d.is_brightness() {
                    &n.brightness_curve
                } else {
                    &n.volume_curve
                };
                if &curve == current {
                    continue;
                }
                let ch = glaux_core::NoteChange::new(n.id.clone());
                changes.push(if d.is_brightness() {
                    ch.brightness_curve(curve)
                } else {
                    ch.volume_curve(curve)
                });
            }
            total += changes.len();
            if !changes.is_empty() {
                commands.push(Command::UpdateNotes { clip: cid, changes });
            }
        }
        if commands.is_empty() {
            return Ok(JsonText(json!({
                "project_version": version,
                "changed": 0,
                "note": "変わる音がありませんでした(target・note_ids を確かめる)",
            })));
        }
        let label = if remove {
            glaux_core::tr!(
                "音の中の動きを外す {}({total} ノート)",
                "Remove in-note motion {} ({total} notes)",
                p.kind
            )
        } else {
            glaux_core::tr!(
                "音の中の動き {}({total} ノート)",
                "In-note motion {} ({total} notes)",
                p.kind
            )
        };
        let command = Command::batch(label.clone(), commands);
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, label).await?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        v["changed"] = json!(total);
        Ok(JsonText(v))
    }

    #[tool(
        description = "和音をストロークにする(同時に鳴る音を少しずつずらす): style guitar(拍の頭は下げ・裏は上げ)/ piano(ばらし)/ harp。\
        終わりの位置は変えない。write_chords の strum_ms より細かく、読み込んだ MIDI にも掛けられる。"
    )]
    async fn strum_chord(
        &self,
        params: Parameters<StrumChordParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        use glaux_core::technique::{strum, StrumDir, StrumOptions};
        let _activity = self.handle.begin_activity("strum_chord");
        let p = params.0;
        let style = p.style.as_deref().unwrap_or("guitar");
        // (向き, 幅 ms, 手前の割合, 強さの変化, 上げで低い弦を省く)
        let (dir0, span0, anchor0, slope0, skip0) = match style {
            "guitar" => (StrumDir::Alternate, 35.0, 0.2, -0.08, true),
            "piano" => (StrumDir::Down, 120.0, 0.0, 0.0, false),
            "harp" => (StrumDir::Down, 200.0, 0.0, 0.0, false),
            other => return Err(format!("style は guitar / piano / harp(got: {other})")),
        };
        let dir = match &p.direction {
            Some(d) => StrumDir::parse(d)
                .ok_or_else(|| format!("direction は down / up / alternate(got: {d})"))?,
            None => dir0,
        };
        let span_ms = p.span_ms.unwrap_or(span0).clamp(1.0, 1000.0);
        let ids = clip_id_list(&p.clip_id, &p.clip_ids)?;
        let (project, version) = self.handle.get_project_shared().await?;
        let mut commands = Vec::new();
        let (mut chords, mut moved, mut removed) = (0usize, 0usize, 0usize);
        for id in &ids {
            let cid = glaux_core::ClipId::parse(id).map_err(|e| e.to_string())?;
            let (_, clip) = project
                .clip(&cid)
                .ok_or_else(|| format!("クリップが見つかりません: {id}"))?;
            let notes = clip
                .notes()
                .ok_or_else(|| format!("MIDI クリップではありません: {id}"))?;
            let bpm = project.tempo_map.bpm_at(clip.start);
            let tick = |ms: f64| (ms * glaux_core::PPQ as f64 * bpm / 60_000.0).round() as u64;
            let o = StrumOptions {
                dir,
                span: tick(span_ms),
                anchor: p.anchor.unwrap_or(anchor0).clamp(0.0, 1.0),
                tension: p.tension.unwrap_or(0.0).clamp(-1.0, 1.0),
                vel_slope: p.vel_slope.unwrap_or(slope0).clamp(-0.3, 0.3),
                // up_skip_low: false(以前の引数)は全部の弦
                up_strings: match (p.up_strings, p.up_skip_low) {
                    (Some(n), _) => n.min(12),
                    (None, Some(false)) => 0,
                    _ => {
                        if skip0 {
                            4
                        } else {
                            0
                        }
                    }
                },
                up_vel: p.up_velocity.unwrap_or(if skip0 { 0.8 } else { 1.0 }),
                up_span: p.up_span.unwrap_or(if skip0 { 0.75 } else { 1.0 }),
                jitter: tick(p.jitter_ms.unwrap_or(2.0).clamp(0.0, 30.0)),
                beat: glaux_core::PPQ,
                tol: 10,
                seed: p.seed.unwrap_or(1),
            };
            let r = strum(notes, clip.start.0, &o);
            chords += r.chords;
            moved += r.moved.len();
            removed += r.removed.len();
            if !r.moved.is_empty() {
                commands.push(Command::UpdateNotes {
                    clip: cid.clone(),
                    changes: r
                        .moved
                        .iter()
                        .map(|&(i, pos, dur, vel)| {
                            glaux_core::NoteChange::new(notes[i].id.clone())
                                .pos(glaux_core::Tick(pos))
                                .dur(glaux_core::Tick(dur))
                                .vel(vel)
                        })
                        .collect(),
                });
            }
            if !r.removed.is_empty() {
                commands.push(Command::RemoveNotes {
                    clip: cid,
                    ids: r.removed.iter().map(|&i| notes[i].id.clone()).collect(),
                });
            }
        }
        if commands.is_empty() {
            return Ok(JsonText(json!({
                "project_version": version,
                "chords": chords,
                "changed": 0,
                "note": "同時に鳴る和音がありませんでした",
            })));
        }
        let label = glaux_core::tr!(
            "ストローク {style}({chords} 和音)",
            "Strum {style} ({chords} chords)"
        );
        let command = Command::batch(label.clone(), commands);
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, label).await?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        v["chords"] = json!(chords);
        v["changed"] = json!(moved);
        v["removed"] = json!(removed);
        Ok(JsonText(v))
    }

    #[tool(
        description = "ドラムのルーディメントを付ける: flam / drag / ruff / ratchet(音を count 回に割る)は音に付け(note_ids か pitch)、\
        roll / hat_roll(トラップの連打)/ buzz は bar・beat・length_beats の区間を rate \
        で埋める(区間の同じ音程の音は置き換える)。vel_curve で強さを傾ける。1 秒 22 打を超えると warning。"
    )]
    async fn drum_rudiment(
        &self,
        params: Parameters<DrumRudimentParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        use glaux_core::technique::{fill, grace_notes, Rudiment};
        let _activity = self.handle.begin_activity("drum_rudiment");
        let p = params.0;
        let kind_name = p.kind.trim().to_lowercase();
        let kind = Rudiment::parse(&kind_name).ok_or_else(|| {
            format!(
                "kind は flam / drag / ruff / ratchet / roll / hat_roll / buzz(got: {})",
                p.kind
            )
        })?;
        let cid = glaux_core::ClipId::parse(&p.clip_id).map_err(|e| e.to_string())?;
        let (project, _) = self.handle.get_project_shared().await?;
        let (_, clip) = project.clip(&cid).ok_or("クリップが見つかりません")?;
        let notes = clip.notes().ok_or("MIDI クリップではありません")?;
        let bpm = project.tempo_map.bpm_at(clip.start);
        let tick = |ms: f64| (ms * glaux_core::PPQ as f64 * bpm / 60_000.0).round() as u64;
        let new_note = |pos: u64, dur: u64, pitch: u8, vel: u8| glaux_core::Note {
            locked: false,
            id: glaux_core::NoteId::new(),
            pos: glaux_core::Tick(pos),
            dur: glaux_core::Tick(dur.max(1)),
            pitch,
            vel,
            articulation: Default::default(),
            pitch_curve: vec![],
            glide_ms: None,
            vibrato: None,
            volume_curve: vec![],
            brightness_curve: vec![],
            condition: None,
        };
        let mut added: Vec<glaux_core::Note> = Vec::new();
        let mut changes: Vec<glaux_core::NoteChange> = Vec::new();
        let mut remove_ids: Vec<glaux_core::NoteId> = Vec::new();
        let mut warning = None;
        let mut rng = p.seed.unwrap_or(1).wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        let mut unit = || {
            rng ^= rng >> 12;
            rng ^= rng << 25;
            rng ^= rng >> 27;
            (rng.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11) as f64 / (1u64 << 53) as f64
        };
        let mut count_done = 0usize;
        if kind.on_notes() {
            let pitch = p.pitch.unwrap_or(38);
            let prob = if p.note_ids.is_some() {
                1.0
            } else {
                p.probability.unwrap_or(1.0).clamp(0.0, 1.0)
            };
            let targets: Vec<&glaux_core::Note> = match &p.note_ids {
                Some(want) => notes
                    .iter()
                    .filter(|n| want.iter().any(|w| w == n.id.as_str()))
                    .collect(),
                None => notes.iter().filter(|n| n.pitch == pitch).collect(),
            };
            let targets: Vec<&glaux_core::Note> =
                targets.into_iter().filter(|_| unit() < prob).collect();
            for n in targets {
                if kind == Rudiment::Ratchet {
                    let count = p.count.unwrap_or(3).clamp(2, 8) as u64;
                    let slot = n.dur.0 / count;
                    if slot < 15 {
                        continue;
                    }
                    let hits = fill(n.dur.0, slot, n.vel, p.vel_curve.unwrap_or(0), 0.0, 1);
                    changes.push(
                        glaux_core::NoteChange::new(n.id.clone())
                            .dur(glaux_core::Tick((slot * 4 / 5).max(1))),
                    );
                    for &(off, v) in hits.iter().skip(1).take(count as usize - 1) {
                        added.push(new_note(n.pos.0 + off, slot * 4 / 5, n.pitch, v));
                    }
                } else {
                    let default_ms = match kind {
                        Rudiment::Flam => 25.0,
                        Rudiment::Drag => 20.0,
                        _ => 18.0,
                    };
                    let g = tick(p.grace_ms.unwrap_or(default_ms).clamp(5.0, 80.0)).max(1);
                    for (back, v) in
                        grace_notes(kind, n.vel, g, p.grace_vel.unwrap_or(0.5).clamp(0.1, 1.0))
                    {
                        if back > n.pos.0 {
                            continue; // クリップの頭より前には置けない
                        }
                        added.push(new_note(n.pos.0 - back, g.min(120), n.pitch, v));
                    }
                }
                count_done += 1;
            }
        } else {
            let bar = p.bar.ok_or(
                "roll・hat_roll・buzz は bar(と beat・length_beats)で区間を指定してください",
            )?;
            let (bar_start, _) = glaux_core::arrange::bar_range(&project, bar.max(1), 1)
                .ok_or("小節を数えられません")?;
            let start_abs = bar_start
                + ((p.beat.unwrap_or(1.0).max(1.0) - 1.0) * glaux_core::PPQ as f64).round() as u64;
            let len = ((p.length_beats.unwrap_or(1.0).clamp(0.125, 64.0)) * glaux_core::PPQ as f64)
                .round() as u64;
            let (cs, ce) = (clip.start.0, clip.start.0 + clip.length.0);
            if start_abs < cs || start_abs >= ce {
                return Err("区間がクリップの外です(クリップの範囲の小節・拍を指定する)".to_owned());
            }
            let len = len.min(ce - start_abs);
            let pitch = p
                .pitch
                .unwrap_or(if kind_name == "hat_roll" { 42 } else { 38 });
            let default_rate = if kind == Rudiment::Buzz {
                "1/64"
            } else {
                "1/32"
            };
            let rate = p
                .rate
                .as_deref()
                .unwrap_or(default_rate)
                .trim()
                .to_lowercase();
            let step = match rate.as_str() {
                "1/16" => 240,
                "1/32" => 120,
                "1/64" => 60,
                "1/16t" => 160,
                "1/32t" => 80,
                "1/8" => 480,
                r if r.ends_with("hz") => {
                    let hz: f64 = r
                        .trim_end_matches("hz")
                        .trim()
                        .parse()
                        .map_err(|_| format!("rate が読めません: {r}"))?;
                    tick(1000.0 / hz.clamp(1.0, 60.0)).max(10)
                }
                r => {
                    return Err(format!(
                        "rate は 1/16 / 1/32 / 1/64 / 1/16t / 1/32t / 1/8 か \"24hz\"(got: {r})"
                    ))
                }
            };
            let per_sec = 1000.0 / (step as f64 * 60_000.0 / (glaux_core::PPQ as f64 * bpm));
            if per_sec > 22.0 && kind != Rudiment::Buzz {
                warning = Some(format!(
                    "1 秒に {per_sec:.0} 打(人間の叩ける目安 22 打を超える)。機械的に聞かせたいならそのままでよい"
                ));
            }
            let (vel, curve, jitter) = if kind == Rudiment::Buzz {
                (p.velocity.unwrap_or(45), p.vel_curve.unwrap_or(0), 0.15)
            } else {
                (p.velocity.unwrap_or(70), p.vel_curve.unwrap_or(64), 0.05)
            };
            let rel = start_abs - cs;
            // 区間の同じ音程の音は置き換える
            for n in notes {
                if n.pitch == pitch && n.pos.0 >= rel && n.pos.0 < rel + len {
                    remove_ids.push(n.id.clone());
                }
            }
            let dur = if kind == Rudiment::Buzz {
                step
            } else {
                (step / 2).max(10)
            };
            for (off, v) in fill(
                len,
                step,
                vel.clamp(1, 127),
                curve,
                jitter,
                p.seed.unwrap_or(1),
            ) {
                added.push(new_note(rel + off, dur, pitch, v));
            }
            count_done = added.len();
        }
        let mut commands = Vec::new();
        if !remove_ids.is_empty() {
            commands.push(Command::RemoveNotes {
                clip: cid.clone(),
                ids: remove_ids.clone(),
            });
        }
        if !changes.is_empty() {
            commands.push(Command::UpdateNotes {
                clip: cid.clone(),
                changes,
            });
        }
        if !added.is_empty() {
            commands.push(Command::AddNotes {
                clip: cid.clone(),
                notes: added.clone(),
            });
        }
        if commands.is_empty() {
            return Err("付ける音がありません(pitch・note_ids・区間を確かめる)".to_owned());
        }
        let label = glaux_core::tr!("ルーディメント {kind_name}", "Rudiment {kind_name}");
        let command = Command::batch(label.clone(), commands);
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, label).await?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        v["added"] = json!(added.len());
        v["replaced"] = json!(remove_ids.len());
        v["targets"] = json!(count_done);
        if let Some(w) = warning {
            v["warning"] = json!(w);
        }
        Ok(JsonText(v))
    }

    #[tool(
        description = "音の長さ(切り方)をそろえる: legato / tenuto / portato / staccato。長さがばらばら・全部同じで機械っぽいときに。\
        legato + slur で奏法 legato も付け、弾き直さずにつなぐ。"
    )]
    async fn articulate_notes(
        &self,
        params: Parameters<ArticulateNotesParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        use glaux_core::technique::{articulate, ArticStyle};
        let _activity = self.handle.begin_activity("articulate_notes");
        let p = params.0;
        let style = ArticStyle::parse(&p.style).ok_or_else(|| {
            format!(
                "style は legato / tenuto / portato / staccato(got: {})",
                p.style
            )
        })?;
        let ratio = p.ratio.unwrap_or(style.default_ratio()).clamp(0.1, 1.0);
        let slur = p.slur.unwrap_or(false) && style == ArticStyle::Legato;
        let ids = clip_id_list(&p.clip_id, &p.clip_ids)?;
        let (project, version) = self.handle.get_project_shared().await?;
        let mut commands = Vec::new();
        let mut total = 0usize;
        for id in &ids {
            let cid = glaux_core::ClipId::parse(id).map_err(|e| e.to_string())?;
            let (_, clip) = project
                .clip(&cid)
                .ok_or_else(|| format!("クリップが見つかりません: {id}"))?;
            let notes = clip
                .notes()
                .ok_or_else(|| format!("MIDI クリップではありません: {id}"))?;
            let bpm = project.tempo_map.bpm_at(clip.start);
            let tick = |ms: f64| (ms * glaux_core::PPQ as f64 * bpm / 60_000.0).round() as u64;
            let targets: Vec<usize> = match &p.note_ids {
                Some(want) => (0..notes.len())
                    .filter(|&i| want.iter().any(|w| w == notes[i].id.as_str()))
                    .collect(),
                None => (0..notes.len()).collect(),
            };
            let lens = articulate(
                notes,
                &targets,
                style,
                ratio,
                tick(p.overlap_ms.unwrap_or(15.0).clamp(0.0, 200.0)),
                tick(p.repeat_gap_ms.unwrap_or(30.0).clamp(0.0, 200.0)),
            );
            let mut changes: std::collections::BTreeMap<usize, glaux_core::NoteChange> = lens
                .into_iter()
                .map(|(i, d)| {
                    (
                        i,
                        glaux_core::NoteChange::new(notes[i].id.clone()).dur(glaux_core::Tick(d)),
                    )
                })
                .collect();
            if slur {
                let starts = glaux_core::gesture::select(
                    notes,
                    glaux_core::gesture::Target::PhraseStart,
                    glaux_core::PPQ,
                );
                for &i in &targets {
                    if starts.contains(&i)
                        || notes[i].articulation == glaux_core::Articulation::Legato
                    {
                        continue;
                    }
                    let ch = changes
                        .remove(&i)
                        .unwrap_or_else(|| glaux_core::NoteChange::new(notes[i].id.clone()));
                    let mut ch = ch;
                    ch.articulation = Some(glaux_core::Articulation::Legato);
                    changes.insert(i, ch);
                }
            }
            total += changes.len();
            if !changes.is_empty() {
                commands.push(Command::UpdateNotes {
                    clip: cid,
                    changes: changes.into_values().collect(),
                });
            }
        }
        if commands.is_empty() {
            return Ok(JsonText(
                json!({ "project_version": version, "changed": 0 }),
            ));
        }
        let label = glaux_core::tr!(
            "音の切り方 {}({total} ノート)",
            "Articulation {} ({total} notes)",
            p.style
        );
        let command = Command::batch(label.clone(), commands);
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, label).await?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        v["changed"] = json!(total);
        Ok(JsonText(v))
    }

    #[tool(
        description = "音を細かく連打する: single(同じ音。弦の刻み・マンドリン)/ alternating(上の音と交互)/ chord(和音の連打)。刻みは \
        division か rate_hz。note_ids 省略で 1 拍以上の音。"
    )]
    async fn tremolo(
        &self,
        params: Parameters<TremoloParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        use glaux_core::technique::{chord_groups, tremolo_hits, Tremolo};
        let _activity = self.handle.begin_activity("tremolo");
        let p = params.0;
        let kind = Tremolo::parse(&p.kind)
            .ok_or_else(|| format!("kind は single / alternating / chord(got: {})", p.kind))?;
        let cid = glaux_core::ClipId::parse(&p.clip_id).map_err(|e| e.to_string())?;
        let (project, _) = self.handle.get_project_shared().await?;
        let (_, clip) = project.clip(&cid).ok_or("クリップが見つかりません")?;
        let notes = clip.notes().ok_or("MIDI クリップではありません")?;
        let bpm = project.tempo_map.bpm_at(clip.start);
        let step = match (&p.division, p.rate_hz) {
            (_, Some(hz)) => {
                let hz = hz.clamp(4.0, 40.0);
                (glaux_core::PPQ as f64 * bpm / 60.0 / hz).round() as u64
            }
            (d, None) => match d.as_deref().unwrap_or("1/32") {
                "1/16" => 240,
                "1/32" => 120,
                "1/64" => 60,
                "1/16t" => 160,
                "1/32t" => 80,
                other => {
                    return Err(format!(
                        "division は 1/16 / 1/32 / 1/64 / 1/16t / 1/32t(got: {other})"
                    ))
                }
            },
        }
        .max(20);
        let (tonic, mode) = match &p.key {
            Some(k) => parse_scale(k)?,
            None => key_scale(glaux_core::melody::guess_key(
                &notes
                    .iter()
                    .map(|n| glaux_core::melody::MelNote {
                        pos: n.pos.0,
                        dur: n.dur.0,
                        pitch: n.pitch,
                    })
                    .collect::<Vec<_>>(),
            )),
        };
        let scale = glaux_core::transform::Scale::new(glaux_core::harmony::scale_pitch_classes(
            tonic, mode,
        ));
        let min_len = (p.min_beats.unwrap_or(1.0).max(0.0) * glaux_core::PPQ as f64) as u64;
        let chosen = |n: &glaux_core::Note| match &p.note_ids {
            Some(want) => want.iter().any(|w| w == n.id.as_str()),
            None => n.dur.0 >= min_len,
        };
        let targets: Vec<usize> = match kind {
            Tremolo::Chord => chord_groups(notes, 10)
                .into_iter()
                .filter(|g| g.iter().any(|&i| chosen(&notes[i])))
                .flatten()
                .collect(),
            _ => (0..notes.len()).filter(|&i| chosen(&notes[i])).collect(),
        };
        let mut changes = Vec::new();
        let mut added = Vec::new();
        for i in targets {
            let n = &notes[i];
            let hits = tremolo_hits(n.dur.0, step, kind == Tremolo::Alternating);
            if hits.len() < 2 {
                continue;
            }
            let upper = match p.interval {
                Some(iv) => (n.pitch as i32 + iv).clamp(0, 127) as u8,
                None => scale.shift(n.pitch, 2).clamp(0, 127) as u8,
            };
            changes
                .push(glaux_core::NoteChange::new(n.id.clone()).dur(glaux_core::Tick(hits[0].1)));
            for &(off, dur, vr, up) in hits.iter().skip(1) {
                added.push(glaux_core::Note {
                    locked: false,
                    id: glaux_core::NoteId::new(),
                    pos: glaux_core::Tick(n.pos.0 + off),
                    dur: glaux_core::Tick(dur),
                    pitch: if up { upper } else { n.pitch },
                    vel: ((n.vel as f64 * vr).round() as u8).max(1),
                    articulation: Default::default(),
                    pitch_curve: vec![],
                    glide_ms: None,
                    vibrato: None,
                    volume_curve: vec![],
                    brightness_curve: vec![],
                    condition: None,
                });
            }
        }
        if changes.is_empty() {
            return Err(
                "トレモロにできる音がありません(音が短いか、note_ids・min_beats を確かめる)"
                    .to_owned(),
            );
        }
        let count = changes.len();
        let added_n = added.len();
        let label = glaux_core::tr!(
            "トレモロ {}({count} ノート)",
            "Tremolo {} ({count} notes)",
            p.kind
        );
        let command = Command::batch(
            label.clone(),
            vec![
                Command::UpdateNotes {
                    clip: cid.clone(),
                    changes,
                },
                Command::AddNotes {
                    clip: cid,
                    notes: added,
                },
            ],
        );
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, label).await?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        v["notes"] = json!(count);
        v["added"] = json!(added_n);
        v["step_ticks"] = json!(step);
        Ok(JsonText(v))
    }

    #[tool(
        description = "note_ids の音から to(省略で旋律の次の音)へグリッサンドを付ける: steps(音を並べる。ピアノ・ハープ)/ \
        continuous(ピッチカーブで滑らかに。弦・トロンボーン・シンセ)。"
    )]
    async fn glissando(
        &self,
        params: Parameters<GlissandoParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        use glaux_core::technique::glissando_pitches;
        let _activity = self.handle.begin_activity("glissando");
        let p = params.0;
        let continuous = match p.mode.as_deref().unwrap_or("steps") {
            "steps" => false,
            "continuous" => true,
            other => return Err(format!("mode は steps / continuous(got: {other})")),
        };
        let cid = glaux_core::ClipId::parse(&p.clip_id).map_err(|e| e.to_string())?;
        let (project, _) = self.handle.get_project_shared().await?;
        let (_, clip) = project.clip(&cid).ok_or("クリップが見つかりません")?;
        let notes = clip.notes().ok_or("MIDI クリップではありません")?;
        let (tonic, mode) = match &p.key {
            Some(k) => parse_scale(k)?,
            None => key_scale(glaux_core::melody::guess_key(
                &notes
                    .iter()
                    .map(|n| glaux_core::melody::MelNote {
                        pos: n.pos.0,
                        dur: n.dur.0,
                        pitch: n.pitch,
                    })
                    .collect::<Vec<_>>(),
            )),
        };
        let pcs: Vec<u8> = match p.scale.as_deref().unwrap_or("key") {
            "key" => glaux_core::harmony::scale_pitch_classes(tonic, mode),
            "white" => vec![0, 2, 4, 5, 7, 9, 11],
            "black" => vec![1, 3, 6, 8, 10],
            "chromatic" => vec![],
            other => {
                return Err(format!(
                    "scale は key / white / black / chromatic(got: {other})"
                ))
            }
        };
        let portion = p
            .portion
            .unwrap_or(if continuous { 0.5 } else { 1.0 })
            .clamp(0.1, 1.0);
        let to_fixed = match &p.to {
            Some(t) => Some(parse_pitch(Some(t), 60)?),
            None => None,
        };
        let prev_next = {
            // 旋律の次の音(同じ位置は一番上)
            let mut order: Vec<usize> = (0..notes.len()).collect();
            order.sort_by_key(|&i| (notes[i].pos, std::cmp::Reverse(notes[i].pitch)));
            order.dedup_by_key(|i| notes[*i].pos);
            order
        };
        let mut changes = Vec::new();
        let mut added = Vec::new();
        for id in &p.note_ids {
            let Some(i) = notes.iter().position(|n| n.id.as_str() == id) else {
                return Err(format!("ノートが見つかりません: {id}"));
            };
            let n = &notes[i];
            let to = match to_fixed {
                Some(t) => t,
                None => {
                    let k = prev_next.iter().position(|&j| notes[j].pos == n.pos);
                    let nx = k
                        .and_then(|k| prev_next.get(k + 1))
                        .map(|&j| notes[j].pitch);
                    nx.ok_or_else(|| format!("{id} の次の音がありません(to を指定する)"))?
                }
            };
            if to == n.pitch {
                continue;
            }
            let run_len = ((n.dur.0 as f64 * portion).round() as u64).max(1);
            let run_start = n.pos.0 + n.dur.0 - run_len;
            if continuous {
                let cents = ((to as f32 - n.pitch as f32) * 100.0).clamp(-2400.0, 2400.0);
                let mut curve: Vec<glaux_core::PitchPoint> = n
                    .pitch_curve
                    .iter()
                    .filter(|q| q.tick.0 < run_start - n.pos.0)
                    .copied()
                    .collect();
                curve.push(glaux_core::PitchPoint::shaped(
                    glaux_core::Tick(run_start - n.pos.0),
                    0.0,
                    glaux_core::CurveShape::EaseIn,
                ));
                curve.push(glaux_core::PitchPoint::new(n.dur, cents));
                curve.truncate(glaux_core::MAX_PITCH_POINTS);
                changes.push(glaux_core::NoteChange::new(n.id.clone()).pitch_curve(curve));
            } else {
                let ps: Vec<u8> = glissando_pitches(n.pitch, to, &pcs)
                    .into_iter()
                    .filter(|&q| q != to)
                    .collect();
                if ps.is_empty() {
                    continue;
                }
                // 始める音は run_start まで(portion 1 なら 1 音ぶん)、残りを並べる
                let slots = ps.len() as u64 + if portion >= 1.0 { 1 } else { 0 };
                let step = (run_len / slots).max(10);
                let first_len = if portion >= 1.0 {
                    step
                } else {
                    run_start - n.pos.0
                };
                changes.push(
                    glaux_core::NoteChange::new(n.id.clone())
                        .dur(glaux_core::Tick(first_len.max(1))),
                );
                let base = if portion >= 1.0 {
                    n.pos.0 + step
                } else {
                    run_start
                };
                for (k, &q) in ps.iter().enumerate() {
                    let pos = base + k as u64 * step;
                    if pos >= n.pos.0 + n.dur.0 {
                        break;
                    }
                    added.push(glaux_core::Note {
                        locked: false,
                        id: glaux_core::NoteId::new(),
                        pos: glaux_core::Tick(pos),
                        dur: glaux_core::Tick(step.min(n.pos.0 + n.dur.0 - pos)),
                        pitch: q,
                        vel: ((n.vel as f64 * (0.85 + 0.15 * k as f64 / ps.len() as f64)).round()
                            as u8)
                            .max(1),
                        articulation: Default::default(),
                        pitch_curve: vec![],
                        glide_ms: None,
                        vibrato: None,
                        volume_curve: vec![],
                        brightness_curve: vec![],
                        condition: None,
                    });
                }
            }
        }
        if changes.is_empty() {
            return Err(
                "グリッサンドにできる音がありません(行き先が同じ音か、音が見つからない)".to_owned(),
            );
        }
        let mut commands = vec![Command::UpdateNotes {
            clip: cid.clone(),
            changes,
        }];
        let added_n = added.len();
        if !added.is_empty() {
            commands.push(Command::AddNotes {
                clip: cid,
                notes: added,
            });
        }
        let label = glaux_core::tr!(
            "グリッサンド({})",
            "Glissando ({})",
            if continuous {
                glaux_core::i18n::t("滑らか", "smooth")
            } else {
                glaux_core::i18n::t("音を並べる", "stepped")
            }
        );
        let command = Command::batch(label.clone(), commands);
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, label).await?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        v["added"] = json!(added_n);
        Ok(JsonText(v))
    }

    #[tool(
        description = "句に呼吸を付ける: 句の半ばへ少し速く、終わりをリタルダンドで緩め、強さも連動させる。\
        テンポの変化として書く(区間の中のテンポの変更は置き換え、後は元に戻す。ノートの tick は変わらない)。曲の終わり・\
        バラードの句の切れ目・サビ前の溜めに。"
    )]
    async fn shape_phrase(
        &self,
        params: Parameters<ShapePhraseParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("shape_phrase");
        let p = params.0;
        let bars = p.bars.unwrap_or(4).clamp(1, 64);
        let (project, _) = self.handle.get_project_shared().await?;
        let (start, len) = glaux_core::arrange::bar_range(&project, p.bar.max(1), bars)
            .ok_or("小節を数えられません")?;
        let arc = p.arc.unwrap_or(0.5).clamp(0.0, 1.0);
        let ritard = ((p.ritard_beats.unwrap_or(4.0).clamp(0.0, 64.0)) * glaux_core::PPQ as f64)
            .round() as u64;
        let w = p.final_tempo.unwrap_or(0.7).clamp(0.2, 1.0);
        let q = p.curve.unwrap_or(2.0).clamp(0.5, 5.0);
        let shape =
            glaux_core::technique::phrase_tempo(start, len, arc, ritard, w, q, glaux_core::PPQ / 2);
        let end = start + len;
        // テンポ: 区間の中の変更は置き換え、区間の後は元のテンポ
        let events = project.tempo_map.events();
        let base_at = |t: u64| project.tempo_map.bpm_at(glaux_core::Tick(t));
        let mut out: Vec<glaux_core::TempoEvent> = events
            .iter()
            .filter(|e| e.tick.0 < start || e.tick.0 >= end)
            .copied()
            .collect();
        for &(t, m) in &shape {
            out.push(glaux_core::TempoEvent {
                tick: glaux_core::Tick(t),
                bpm: ((base_at(t) * m) * 100.0).round() / 100.0,
            });
        }
        if !events.iter().any(|e| e.tick.0 == end) {
            out.push(glaux_core::TempoEvent {
                tick: glaux_core::Tick(end),
                bpm: base_at(end),
            });
        }
        out.sort_by_key(|e| e.tick);
        out.dedup_by(|b, a| a.bpm == b.bpm);
        let mut commands = vec![Command::SetTempo { events: out }];
        // 強さ: 速い所は強く、緩む所は弱く
        let mut touched = 0usize;
        if p.couple_dynamics.unwrap_or(true) {
            let mult_at = |t: u64| shape.iter().rev().find(|x| x.0 <= t).map_or(1.0, |x| x.1);
            for track in &project.tracks {
                for clip in &track.clips {
                    let Some(notes) = clip.notes() else { continue };
                    if clip.loop_len().is_some() {
                        continue;
                    }
                    let changes: Vec<glaux_core::NoteChange> = notes
                        .iter()
                        .filter_map(|n| {
                            let abs = clip.start.0 + n.pos.0;
                            if abs < start || abs >= end {
                                return None;
                            }
                            let k = 1.0 + 1.5 * (mult_at(abs) - 1.0);
                            let v = ((n.vel as f64 * k).round()).clamp(1.0, 127.0) as u8;
                            (v != n.vel).then(|| glaux_core::NoteChange::new(n.id.clone()).vel(v))
                        })
                        .collect();
                    touched += changes.len();
                    if !changes.is_empty() {
                        commands.push(Command::UpdateNotes {
                            clip: clip.id.clone(),
                            changes,
                        });
                    }
                }
            }
        }
        let label = glaux_core::tr!(
            "句の呼吸({} 小節目から {bars} 小節)",
            "Phrase breathing ({bars} bars from bar {})",
            p.bar
        );
        let command = Command::batch(label.clone(), commands);
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, label).await?;
        let (after, _) = self.handle.get_project().await?;
        let secs = |t: u64| after.tempo_map.tick_to_seconds(glaux_core::Tick(t));
        let before_secs = |t: u64| project.tempo_map.tick_to_seconds(glaux_core::Tick(t));
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        v["tempo_events"] = json!(shape.len());
        v["notes_reweighted"] = json!(touched);
        v["seconds"] = json!({
            "before": ((before_secs(end) - before_secs(start)) * 100.0).round() / 100.0,
            "after": ((secs(end) - secs(start)) * 100.0).round() / 100.0,
        });
        Ok(JsonText(v))
    }

    #[tool(
        description = "前のテンポのある音価を、新しいテンポの別の音価と同じ長さにしてテンポを変える(メトリック・モジュレーション)。\
        from と to(from triplet_8th・to 8th で 1.5 倍)か ratio で指定し、bar の頭にテンポの変更を置く。time_sig \
        で拍子も変えられる。"
    )]
    async fn metric_modulation(
        &self,
        params: Parameters<MetricModulationParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        use glaux_core::meter;
        let _activity = self.handle.begin_activity("metric_modulation");
        let p = params.0;
        let (project, _) = self.handle.get_project_shared().await?;
        let (at, _) = glaux_core::arrange::bar_range(&project, p.bar.max(1), 1)
            .ok_or("小節を数えられません")?;
        let old = project
            .tempo_map
            .bpm_at(glaux_core::Tick(at.saturating_sub(1)));
        let factor = match (&p.ratio, &p.from, &p.to) {
            (Some(r), _, _) => {
                let (a, b) = r
                    .split_once(':')
                    .and_then(|(a, b)| {
                        Some((a.trim().parse::<f64>().ok()?, b.trim().parse::<f64>().ok()?))
                    })
                    .filter(|(a, b)| *a > 0.0 && *b > 0.0)
                    .ok_or_else(|| format!("ratio は \"3:2\" の形(got: {r})"))?;
                a / b
            }
            (None, Some(f), Some(t)) => {
                let fq =
                    meter::note_value(f).ok_or_else(|| format!("from の音価が読めません: {f}"))?;
                let tq =
                    meter::note_value(t).ok_or_else(|| format!("to の音価が読めません: {t}"))?;
                meter::metric_modulation(1.0, fq, tq)
            }
            _ => return Err("from と to か、ratio を指定してください".to_owned()),
        };
        let new = ((old * factor) * 100.0).round() / 100.0;
        if !(20.0..=400.0).contains(&new) {
            return Err(format!("新しいテンポ {new} BPM は範囲の外です(20〜400)"));
        }
        let mut events: Vec<glaux_core::TempoEvent> = project
            .tempo_map
            .events()
            .iter()
            .filter(|e| e.tick.0 != at)
            .copied()
            .collect();
        events.push(glaux_core::TempoEvent {
            tick: glaux_core::Tick(at),
            bpm: new,
        });
        events.sort_by_key(|e| e.tick);
        let mut commands = vec![Command::SetTempo { events }];
        if let Some(ts) = &p.time_sig {
            let ts = ts.trim();
            let (sig, g) = match ts.split_once([' ', '(']) {
                Some((a, b)) => (a, Some(b.trim_end_matches(')'))),
                None => (ts, None),
            };
            let (n, d) = sig
                .split_once('/')
                .and_then(|(n, d)| {
                    Some((n.trim().parse::<u8>().ok()?, d.trim().parse::<u8>().ok()?))
                })
                .ok_or_else(|| format!("time_sig は \"6/8\" の形(got: {ts})"))?;
            let grouping = match g.map(str::trim).filter(|g| !g.is_empty()) {
                Some(g) => Some(meter::parse_grouping(g)?),
                None => None,
            };
            let mut sigs: Vec<glaux_core::TimeSigEvent> = project
                .time_sig_map
                .iter()
                .filter(|e| e.tick.0 != at)
                .cloned()
                .collect();
            sigs.push(glaux_core::TimeSigEvent {
                tick: glaux_core::Tick(at),
                num: n,
                den: d,
                grouping,
            });
            sigs.sort_by_key(|e| e.tick);
            commands.push(Command::SetTimeSig { events: sigs });
        }
        let label = glaux_core::tr!(
            "{} 小節目からテンポ {old} → {new}",
            "Tempo {old} → {new} from bar {}",
            p.bar
        );
        let command = Command::batch(label.clone(), commands);
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, label).await?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        v["bpm_before"] = json!(old);
        v["bpm_after"] = json!(new);
        Ok(JsonText(v))
    }

    #[tool(
        description = "3 拍子の 2 小節を、2 拍ずつのまとまり 3 つに聞かせる(終止の前の定番)。2 拍ごとの頭を強く、元の 2 \
        小節目の頭を弱くする。rebar: true で拍子も 6/4 の 1 小節に書き換える(音の位置は同じ)。"
    )]
    async fn hemiola(
        &self,
        params: Parameters<HemiolaParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("hemiola");
        let p = params.0;
        let (project, _) = self.handle.get_project_shared().await?;
        let (start, len) = glaux_core::arrange::bar_range(&project, p.bar.max(1), 2)
            .ok_or("小節を数えられません")?;
        let m0 = glaux_core::meter::meter_at(&project, start);
        if m0.num != 3 && !(m0.num == 6 && m0.den == 8) {
            return Err(format!(
                "ヘミオラは 3 拍子(3/4・3/8・6/8)の 2 小節に使う(この小節は {})",
                m0.label()
            ));
        }
        let accent = p.accent.unwrap_or(0.25).clamp(0.0, 0.5);
        let two_beats = len / 3; // 2 小節を 3 つに
        let second_bar = start + m0.len;
        let mut commands = Vec::new();
        let mut touched = 0usize;
        for track in &project.tracks {
            for clip in &track.clips {
                if let Some(ids) = &p.clip_ids {
                    if !ids.iter().any(|x| x == clip.id.as_str()) {
                        continue;
                    }
                }
                let Some(notes) = clip.notes() else { continue };
                if clip.loop_len().is_some() {
                    continue;
                }
                let changes: Vec<glaux_core::NoteChange> = notes
                    .iter()
                    .filter_map(|n| {
                        let abs = clip.start.0 + n.pos.0;
                        if abs < start || abs >= start + len {
                            return None;
                        }
                        let rel = abs - start;
                        let k = if rel % two_beats < 30 {
                            1.0 + accent
                        } else if abs.abs_diff(second_bar) < 30 {
                            1.0 - accent
                        } else {
                            return None;
                        };
                        let v = ((n.vel as f64 * k).round()).clamp(1.0, 127.0) as u8;
                        (v != n.vel).then(|| glaux_core::NoteChange::new(n.id.clone()).vel(v))
                    })
                    .collect();
                touched += changes.len();
                if !changes.is_empty() {
                    commands.push(Command::UpdateNotes {
                        clip: clip.id.clone(),
                        changes,
                    });
                }
            }
        }
        if p.rebar.unwrap_or(false) {
            let orig = project
                .time_sig_map
                .iter()
                .rev()
                .find(|e| e.tick.0 <= start)
                .cloned()
                .unwrap_or_else(|| glaux_core::TimeSigEvent::new(glaux_core::Tick(0), 4, 4));
            let mut sigs: Vec<glaux_core::TimeSigEvent> = project
                .time_sig_map
                .iter()
                .filter(|e| e.tick.0 != start && e.tick.0 != second_bar)
                .cloned()
                .collect();
            sigs.push(glaux_core::TimeSigEvent {
                tick: glaux_core::Tick(start),
                num: m0.num * 2,
                den: m0.den,
                // 2 小節を 3 つに等分(3/4 → 6/4 = 2+2+2、3/8 → 6/8 = 2+2+2、6/8 → 12/8 = 4+4+4)
                grouping: Some(vec![(m0.num * 2 / 3) as u8; 3]),
            });
            if !project.time_sig_map.iter().any(|e| e.tick.0 == start + len) {
                sigs.push(glaux_core::TimeSigEvent {
                    tick: glaux_core::Tick(start + len),
                    ..orig
                });
            }
            sigs.sort_by_key(|e| e.tick);
            commands.push(Command::SetTimeSig { events: sigs });
        }
        if commands.is_empty() {
            return Err(
                "アクセントを付け直す音がありません(その 2 小節に音のあるクリップを確かめる)"
                    .to_owned(),
            );
        }
        let label = glaux_core::tr!(
            "ヘミオラ({} 小節目から 2 小節)",
            "Hemiola (2 bars from bar {})",
            p.bar
        );
        let command = Command::batch(label.clone(), commands);
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, label).await?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        v["accented"] = json!(touched);
        Ok(JsonText(v))
    }

    #[tool(
        description = "ティハイ: 同じ句を 3 回、gap_steps の休みを挟んで並べ、最後の音が land_bar \
        の頭に着地するように置く(新しいクリップ)。区間の終わり・ドロップの直前のキメに。"
    )]
    async fn write_tihai(
        &self,
        params: Parameters<WriteTihaiParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("write_tihai");
        let p = params.0;
        let tid = glaux_core::TrackId::parse(&p.track_id).map_err(|e| e.to_string())?;
        let (project, _) = self.handle.get_project_shared().await?;
        let track = project.track(&tid).ok_or("トラックが見つかりません")?;
        if track.kind != glaux_core::TrackKind::Midi {
            return Err("MIDI トラックを指定してください".to_owned());
        }
        let phrase: Vec<char> = p
            .phrase
            .chars()
            .filter(|c| !c.is_whitespace() && *c != '|')
            .collect();
        if phrase.is_empty()
            || phrase.len() > 64
            || phrase.iter().any(|c| !matches!(c, 'x' | 'X' | '-' | '.'))
        {
            return Err("phrase は x - . の 1〜64 文字".to_owned());
        }
        let gap = p.gap_steps.unwrap_or(2).min(32);
        let unit: u64 = match p.unit.as_deref().unwrap_or("16th") {
            "16th" => 240,
            "8th" => 480,
            "16t" => 160,
            other => return Err(format!("unit は 16th / 8th / 16t(got: {other})")),
        };
        let hits = glaux_core::meter::tihai(&phrase, gap).ok_or("phrase に音(x)がありません")?;
        let (land, _) = glaux_core::arrange::bar_range(&project, p.land_bar.max(1), 1)
            .ok_or("小節を数えられません")?;
        let first = hits.first().map_or(0, |h| h.0);
        let first_abs = land as i64 + first * unit as i64;
        if first_abs < 0 {
            return Err(
                "着地が曲の頭に近すぎて、1 回目の句が置けません(land_bar を後ろに)".to_owned(),
            );
        }
        let clip_start = first_abs as u64;
        let clip_len = land + unit - clip_start;
        let drum = is_drum_track(track);
        let pitch = parse_pitch(p.pitch.as_deref(), if drum { 38 } else { 72 })?;
        let vel = p.velocity.unwrap_or(90).clamp(1, 110);
        let last = hits.len() - 1;
        let notes: Vec<(u64, u64, u8, u8)> = hits
            .iter()
            .enumerate()
            .map(|(i, &(off, len, _, head))| {
                let pos = (land as i64 + off * unit as i64) as u64 - clip_start;
                let v = if i == last {
                    (vel + 17).min(127)
                } else if head {
                    (vel + 10).min(127)
                } else {
                    vel
                };
                (pos, (len * unit * 9 / 10).max(1), pitch, v)
            })
            .collect();
        let clip = simple_clip("Tihai".to_owned(), clip_start, clip_len, &notes);
        let clip_id = clip.id.clone();
        let label = glaux_core::tr!(
            "ティハイ({} 小節目に着地)",
            "Tihai (landing on bar {})",
            p.land_bar
        );
        let author = self.author(&ctx);
        let (entry_id, m) = flatten(
            self.handle
                .apply(Command::AddClip { track: tid, clip }, author, label)
                .await,
        )?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        v["clip_id"] = json!(clip_id);
        v["notes"] = json!(notes.len());
        v["start_tick"] = json!(clip_start);
        v["length_steps"] = json!((land - clip_start) / unit + 1);
        Ok(JsonText(v))
    }

    #[tool(
        description = "トラックの音源に別の音源を重ねる(本体と合わせて最大 4 層。鍵盤・ベロシティの範囲に合う層がすべて鳴る)。音源は \
        instrument・preset・sfz・soundfont(+ bank・program)のどれか。index を渡すと置き換え、remove で外す。CLAP \
        は層にできない。キックにサブ、リードに 1 オクターブ下のサインなどの定石は get_guide instruments。"
    )]
    async fn set_layer(
        &self,
        params: Parameters<SetLayerParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("set_layer");
        let p = params.0;
        let tid = glaux_core::TrackId::parse(&p.track_id).map_err(|e| e.to_string())?;
        let (project, _) = self.handle.get_project_shared().await?;
        let track = project.track(&tid).ok_or("トラックが見つかりません")?;
        if track.kind != glaux_core::TrackKind::Midi {
            return Err("MIDI トラックを指定してください".to_owned());
        }
        let removing = p.remove.unwrap_or(false);
        if !removing
            && track
                .device
                .as_ref()
                .is_some_and(|d| matches!(d.source, glaux_core::PluginSource::Clap { .. }))
        {
            return Err("本体が CLAP プラグインのトラックには層を重ねられません(層は内蔵の音源で鳴らすため)".to_owned());
        }
        let mut layers = track.layers.clone();
        let idx = p.index.map(|i| i as usize);
        if let Some(i) = idx {
            if i == 0 || i > layers.len() {
                return Err(format!("index は 1〜{}(今の層の数)", layers.len()));
            }
        }
        let label;
        if p.remove.unwrap_or(false) {
            let i = idx.ok_or("外す層の index を指定してください")?;
            layers.remove(i - 1);
            label = glaux_core::tr!("{} の層 {i} を外す", "Remove layer {i} from {}", track.name);
        } else {
            // 音源(新しい層は必須、置き換えは省けば今のまま)
            let chosen = [
                p.instrument.is_some(),
                p.preset.is_some(),
                p.sfz.is_some(),
                p.soundfont.is_some(),
            ]
            .iter()
            .filter(|b| **b)
            .count();
            if chosen > 1 {
                return Err("音源は instrument・preset・sfz・soundfont のどれか 1 つ".to_owned());
            }
            let device = if let Some(name) = &p.instrument {
                if glaux_dsp::instrument_params(name).is_none()
                    || name == "sf2"
                    || name == "sampler"
                {
                    return Err(format!(
                        "instrument は subtractive / fm / wavetable / pluck / drum(got: {name})"
                    ));
                }
                let mut d = glaux_core::Device::builtin(name.clone());
                for (k, v) in p.params.clone().unwrap_or_default() {
                    let pv: glaux_core::ParamValue = serde_json::from_value(v.clone())
                        .map_err(|_| format!("params.{k} の値が読めません: {v}"))?;
                    d.params.insert(k, pv);
                }
                Some(d)
            } else if let Some(pr) = &p.preset {
                let preset = crate::presets::load(&crate::presets::default_dir(), pr)?;
                Some(preset.device)
            } else if let Some(sfz) = &p.sfz {
                if !glaux_engine::sfz::valid_name(sfz) {
                    return Err(format!("SFZ の名前が正しくありません: {sfz}"));
                }
                Some(glaux_core::Device {
                    source: glaux_core::PluginSource::Sfz {
                        instrument: sfz.clone(),
                        cc: crate::sfz_packs::default_cc(sfz),
                    },
                    params: Default::default(),
                })
            } else if let Some(sf) = &p.soundfont {
                Some(glaux_core::Device {
                    source: glaux_core::PluginSource::Sf2 {
                        soundfont: sf.clone(),
                        bank: p.bank.unwrap_or(0),
                        preset: p.program.unwrap_or(0),
                    },
                    params: Default::default(),
                })
            } else {
                None
            };
            let mut layer =
                match (idx, device) {
                    (Some(i), d) => {
                        let mut l = layers[i - 1].clone();
                        if let Some(d) = d {
                            l.device = d;
                        }
                        l
                    }
                    (None, Some(d)) => glaux_core::Layer::new(d),
                    (None, None) => return Err(
                        "新しい層には音源(instrument・preset・sfz・soundfont)を指定してください"
                            .to_owned(),
                    ),
                };
            if let Some(n) = &p.name {
                layer.name = n.clone();
            }
            if let Some(v) = p.volume_db {
                layer.volume_db = v;
            }
            if let Some(v) = p.pan {
                layer.pan = v;
            }
            if let Some(v) = p.transpose {
                layer.transpose = v;
            }
            if let Some(r) = &p.key_range {
                (layer.key_lo, layer.key_hi) = parse_note_range(r)?;
            }
            if let Some(r) = &p.vel_range {
                let (a, b) = r
                    .split_once(['-', '~', '〜'])
                    .and_then(|(a, b)| {
                        Some((a.trim().parse::<u8>().ok()?, b.trim().parse::<u8>().ok()?))
                    })
                    .ok_or_else(|| format!("vel_range は \"1-80\" の形(got: {r})"))?;
                (layer.vel_lo, layer.vel_hi) = (a.min(b).max(1), a.max(b).min(127));
            }
            if let Some(m) = p.mute {
                layer.mute = m;
            }
            match idx {
                Some(i) => {
                    layers[i - 1] = layer;
                    label = glaux_core::tr!(
                        "{} の層 {i} を変える",
                        "Change layer {i} of {}",
                        track.name
                    );
                }
                None => {
                    layers.push(layer);
                    label = glaux_core::tr!("{} に層を重ねる", "Add a layer to {}", track.name);
                }
            }
            glaux_core::check_layers(&layers)?;
        }
        let command = Command::SetTrackProp {
            id: tid,
            prop: glaux_core::TrackProp::Layers(layers.clone()),
        };
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, label).await?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        v["layers"] = layers_json(&layers);
        Ok(JsonText(v))
    }

    #[tool(
        description = "トラックのマクロ(最大 16 個)を作る・変える。1 つの値(0〜1)で、割り当てた複数のつまみをそれぞれの min〜max \
        の間で動かす(「明るさ」= cutoff と reverb.mix など)。値は macro/N として set_param・\
        オートメーションでも動かせる。割り当てたつまみはマクロが上書きする(元のオートメーションより優先)。CLAP \
        のつまみ(device/clap:<id>・fx/<id>/clap:<id>)は list_params の range を見て min・max を決める。index \
        で既存を変え、remove で外す。"
    )]
    async fn set_macro(
        &self,
        params: Parameters<SetMacroParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("set_macro");
        let p = params.0;
        let tid = glaux_core::TrackId::parse(&p.track_id).map_err(|e| e.to_string())?;
        let (project, _) = self.handle.get_project_shared().await?;
        let track = project.track(&tid).ok_or("トラックが見つかりません")?;
        let mut macros = track.macros.clone();
        let mut clear_macro_lane: Option<u8> = None;
        let idx = p.index.map(|i| i as usize);
        if let Some(i) = idx {
            if i == 0 || i > macros.len() {
                return Err(format!("index は 1〜{}(今のマクロの数)", macros.len()));
            }
        }
        let label;
        if p.remove.unwrap_or(false) {
            let i = idx.ok_or("外すマクロの index を指定してください")?;
            if i != macros.len() {
                // 後ろのマクロの番号(macro/N のオートメーション)がずれるので、最後のものだけ外せる
                return Err(format!(
                    "外せるのは最後のマクロ(macro/{})だけです(番号がずれるため)。値の割り当てを変えるなら targets で置き換える",
                    macros.len()
                ));
            }
            macros.pop();
            label = glaux_core::tr!(
                "{} のマクロ {i} を外す",
                "Remove macro {i} from {}",
                track.name
            );
            // 外したマクロのオートメーション(macro/N)も消す(後から足したマクロを動かさないように)
            if track
                .automation
                .iter()
                .any(|l| l.target == glaux_core::ParamPath::Macro { index: i as u8 })
            {
                clear_macro_lane = Some(i as u8);
            }
        } else {
            let targets = match &p.targets {
                Some(ts) => Some(
                    ts.iter()
                        .map(|t| {
                            let path = resolve_param_path(track, &t.path)?;
                            let (lo, hi) = param_range(track, &path).ok_or_else(|| {
                                format!(
                                    "{} は数のつまみではありません(list_params で名前を確かめる)",
                                    t.path
                                )
                            })?;
                            if !(lo..=hi).contains(&t.min) || !(lo..=hi).contains(&t.max) {
                                return Err(format!(
                                    "{} の min・max は {lo}〜{hi} の範囲で",
                                    t.path
                                ));
                            }
                            Ok(glaux_core::MacroTarget {
                                target: path,
                                min: t.min,
                                max: t.max,
                                curve: t.curve.unwrap_or(0.0),
                            })
                        })
                        .collect::<Result<Vec<_>, String>>()?,
                ),
                None => None,
            };
            let mut m = match idx {
                Some(i) => macros[i - 1].clone(),
                None => glaux_core::Macro {
                    name: p
                        .name
                        .clone()
                        .unwrap_or_else(|| format!("マクロ {}", macros.len() + 1)),
                    value: 0.5,
                    targets: targets
                        .clone()
                        .ok_or("新しいマクロには targets を指定してください")?,
                },
            };
            if let Some(n) = &p.name {
                m.name = n.clone();
            }
            if let Some(v) = p.value {
                m.value = v;
            }
            if let Some(ts) = targets {
                m.targets = ts;
            }
            let n = match idx {
                Some(i) => {
                    macros[i - 1] = m;
                    i
                }
                None => {
                    macros.push(m);
                    macros.len()
                }
            };
            label = glaux_core::tr!(
                "{} のマクロ {n}(macro/{n})",
                "Macro {n} on {} (macro/{n})",
                track.name
            );
            glaux_core::check_macros(&macros)?;
        }
        let mut cmds = vec![Command::SetTrackProp {
            id: tid.clone(),
            prop: glaux_core::TrackProp::Macros(macros.clone()),
        }];
        if let Some(n) = clear_macro_lane {
            cmds.push(Command::SetAutomationPoints {
                track: tid,
                target: glaux_core::ParamPath::Macro { index: n },
                points: vec![],
            });
        }
        let command = Command::batch(label.clone(), cmds);
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, label).await?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        v["macros"] = json!(macros
            .iter()
            .enumerate()
            .map(|(i, m)| json!({
                "index": i + 1,
                "path": format!("macro/{}", i + 1),
                "name": m.name,
                "value": m.value,
                "targets": m.targets.iter().map(|t| json!({
                    "path": t.target.to_string(), "min": t.min, "max": t.max, "curve": t.curve,
                    "now": (t.map(m.value) * 1000.0).round() / 1000.0,
                })).collect::<Vec<_>>(),
            }))
            .collect::<Vec<_>>());
        Ok(JsonText(v))
    }

    #[tool(
        description = "今の音色(内蔵の音源)から、互いに違う変種を count 個作り、違いを言葉で添えて返す。人に聴き比べてもらう道具: \
        words を見せ、気に入った番号を apply(同じ seed・amount・count)で当てる。当ててからもう一度呼ぶと次の世代(amount \
        を下げると近い所を細かく探す)。CLAP 音源は find_similar_presets / refine_plugin_params を使う。"
    )]
    async fn mutate_sound(
        &self,
        params: Parameters<MutateSoundParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("mutate_sound");
        let p = params.0;
        let tid = glaux_core::TrackId::parse(&p.track_id).map_err(|e| e.to_string())?;
        let (project, _) = self.handle.get_project_shared().await?;
        let track = project
            .track(&tid)
            .ok_or("トラックが見つかりません")?
            .clone();
        if track.kind != glaux_core::TrackKind::Midi {
            return Err("音源のある MIDI のトラックで使ってください".into());
        }
        let count = p.count.unwrap_or(5).clamp(2, 8);
        let amount = p.amount.unwrap_or(0.3).clamp(0.05, 1.0);
        let seed = p.seed.unwrap_or(1);
        if let Some(k) = p.apply {
            if k == 0 || k > count {
                return Err(format!("apply は 1〜{count}"));
            }
        }
        let dir = self.handle.project_dir().await?;
        let (pr, tr) = (project.clone(), track.clone());
        let (_, variants) = tokio::task::spawn_blocking(move || {
            let bank = glaux_engine::SampleBank::for_offline(&pr, std::path::Path::new(&dir));
            crate::variants::generate(&pr, &tr, seed, amount, count, &bank)
        })
        .await
        .map_err(|e| e.to_string())??;
        let list: Vec<Value> = variants
            .iter()
            .enumerate()
            .map(|(i, v)| {
                json!({
                    "index": i + 1,
                    "words": v.words,
                    "changes": v.changes.iter().map(|(k, a, b)| json!({ "param": k, "before": a, "after": b })).collect::<Vec<_>>(),
                })
            })
            .collect();
        let Some(k) = p.apply else {
            return Ok(JsonText(json!({
                "track_id": tid.to_string(),
                "seed": seed,
                "amount": amount,
                "count": count,
                "variants": list,
                "next": "聴き比べたい番号を apply で当てる(当てた後に試聴し、気に入らなければ undo して別の番号)",
            })));
        };
        let v = variants
            .get(k - 1)
            .ok_or_else(|| format!("変種は {} 個だけでした", variants.len()))?;
        let mut cmds = vec![Command::SetDevice {
            track: tid.clone(),
            device: Some(v.device.clone()),
        }];
        for (id, name, val) in &v.effect_params {
            cmds.push(Command::SetParam {
                track: tid.clone(),
                path: glaux_core::ParamPath::effect(id.clone(), name),
                value: glaux_core::ParamValue::Float(*val),
            });
        }
        let label = if glaux_core::i18n::is_en() {
            format!("Apply variant {k}")
        } else {
            format!("変種 {k} を当てる({})", v.words.join("・"))
        };
        let command = Command::batch(label.clone(), cmds);
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, label).await?;
        let mut out = mutated_json(&m);
        out["entry_id"] = json!(entry_id);
        out["applied"] = list[k - 1].clone();
        Ok(JsonText(out))
    }

    #[tool(
        description = "文章から音色を作る(「暗くて太いベース、少し揺れる」→ 内蔵の音源 + エフェクト)。役割(ベース・リード・パッド・\
        プラック・ベルなど)と、明るさ・太さ・動き・広がり・空間・歪みの向きを読む。「少し・とても」で強弱、「〜なし・\
        〜くない」で否定。track_id でそのトラックの音色を置き換え(エフェクトも。層・マクロは残す)、省略で新しいトラック。\
        返り値: matched(読み取った言葉)・changes(変えたつまみ)。その後の微調整は set_character。"
    )]
    async fn design_sound(
        &self,
        params: Parameters<DesignSoundParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("design_sound");
        let p = params.0;
        if p.text.trim().is_empty() {
            return Err("text にどんな音かを書いてください".into());
        }
        let (project, _) = self.handle.get_project_shared().await?;
        let target = match &p.track_id {
            Some(t) => {
                let id = glaux_core::TrackId::parse(t).map_err(|e| e.to_string())?;
                let track = project.track(&id).ok_or("トラックが見つかりません")?;
                if track.kind != glaux_core::TrackKind::Midi {
                    return Err("音源を置けるのは MIDI のトラックだけです".into());
                }
                Some(track.clone())
            }
            None => None,
        };
        let intent = crate::design::read(&p.text);
        let do_refine = p.refine.unwrap_or(true);
        let it = intent.clone();
        let (refined, device, effects) = tokio::task::spawn_blocking(move || {
            let refined = if do_refine {
                crate::design::refine(&it, 16)?
            } else {
                None
            };
            let off = refined.as_ref().map_or([0.0; 7], |r| r.offsets);
            let (d, fx) = crate::design::patch(&it, &off);
            Ok::<_, String>((refined, d, fx))
        })
        .await
        .map_err(|e| e.to_string())??;
        let changes = crate::design::describe_changes(&intent, &device, &effects);
        let mut cmds = Vec::new();
        let track_id = match &target {
            Some(t) => {
                cmds.push(Command::SetDevice {
                    track: t.id.clone(),
                    device: Some(device.clone()),
                });
                for e in &t.effects {
                    cmds.push(Command::RemoveEffect { id: e.id.clone() });
                }
                for e in &effects {
                    cmds.push(Command::AddEffect {
                        track: t.id.clone(),
                        effect: e.clone(),
                        index: None,
                    });
                }
                t.id.clone()
            }
            None => {
                let mut t = glaux_core::Track::new(
                    glaux_core::TrackId::new(),
                    p.name
                        .clone()
                        .unwrap_or_else(|| intent.role.name().to_owned()),
                    glaux_core::TrackKind::Midi,
                );
                t.device = Some(device.clone());
                t.effects = effects.clone();
                let id = t.id.clone();
                cmds.push(Command::AddTrack {
                    track: t,
                    index: None,
                });
                id
            }
        };
        let label = glaux_core::tr!("音色を作る「{}」", "Design a sound \"{}\"", p.text.trim());
        let command = Command::batch(label.clone(), cmds);
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, label).await?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        v["track_id"] = json!(track_id.to_string());
        v["role"] = json!(intent.role.name());
        v["matched"] = json!(intent.matched);
        v["changes"] = json!(changes);
        v["refine"] = match &refined {
            Some(r) => json!(r),
            None if !do_refine => json!("しない(refine: false)"),
            None if !glaux_ml::clap::available() => {
                json!("CLAP のモデルが無いので 1 段目だけ(analyze_sound の案内で取得できる)")
            }
            None => json!("測れる音色語が無いので 1 段目だけ"),
        };
        if intent.matched.is_empty() {
            v["note"] = json!("言葉を読み取れなかったので、リードの土台の音色のまま。役割(ベース・パッド…)や感じ(明るい・太い…)を書くと変わる");
        }
        Ok(JsonText(v))
    }

    #[tool(
        description = "音色作りの最初に使う。欲しい音の言葉から、内蔵の音源・Glaux のプリセット・SoundFont・SFZ・入っている CLAP / VST3 と\
        そのプリセットの全部を同じ物差しで比べ、合う順に、合わせるエフェクトのつながり付きで返す。apply: true で pick 番目を track_id に\
        組み立てる(音源とエフェクトを置き換え。target_feel と setup_character まで 1 回の undo)。鳴らして確かめ、だめなら次の候補に回す\
        (skipped)。role: fx や「drum bus」なら、音源は残してエフェクトだけ足す。その後の微調整は、どの音源でも shape_sound か set_character。"
    )]
    async fn recommend_sound(
        &self,
        params: Parameters<RecommendSoundParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        use crate::recommend::{self, build, words::Role};
        use glaux_core::{Track, TrackId, TrackKind};
        let _activity = self.handle.begin_activity("recommend_sound");
        let p = params.0;
        if p.intent.trim().is_empty() {
            return Err("intent にどんな音かを書いてください".into());
        }
        let role = p.role.as_deref().map(Role::parse).transpose()?;
        let feel = p.target_feel.filter(|m| !m.is_empty());
        let goals = match &feel {
            Some(m) => crate::shape_sound::goals(m)?,
            None => vec![],
        };
        let limit = p.limit.unwrap_or(5);
        if !(1..=10).contains(&limit) {
            return Err(format!("limit は 1〜10(got: {limit})"));
        }
        let pick = p.pick.unwrap_or(0);
        if pick >= 10 {
            return Err(format!("pick は 0〜9(got: {pick})"));
        }
        let (apply, knobs) = (p.apply.unwrap_or(false), p.setup_character.unwrap_or(false));
        let (project, _) = self.handle.get_project_shared().await?;
        let target = match &p.track_id {
            Some(t) => {
                let id = TrackId::parse(t).map_err(|e| e.to_string())?;
                Some(
                    project
                        .track(&id)
                        .ok_or("トラックが見つかりません")?
                        .clone(),
                )
            }
            None => None,
        };
        // ジャンル: 引数 → intent の言葉 → 曲の計画
        let given = p.genre.as_deref().map(str::trim).filter(|g| !g.is_empty());
        let genre = match given {
            Some(g) => glaux_engine::genre::infer(Some(g), &[]).map(|g| g.0),
            None => match recommend::genre_in(&p.intent) {
                Some(g) => Some(g),
                None => self.genre_for(None).await?.map(|g| g.0),
            },
        };
        let mut intent = recommend::read_intent(&p.intent, role, genre, &goals);
        // 処理だけの頼みで何の音か書いていなければ、足す先の音から
        if intent.fx_only && intent.role.is_none() {
            intent.role = target.as_ref().and_then(|t| {
                let kit = t.device.as_ref().is_some_and(|d| d.source.is_drum_kit());
                let named = recommend::words::read(&t.name).roles;
                kit.then_some(Role::Drums).or(named.last().copied())
            });
        }
        if apply {
            match &target {
                Some(t) if intent.fx_only => {
                    if t.kind != TrackKind::Midi && (knobs || !goals.is_empty()) {
                        return Err("target_feel と setup_character は、音源のあるトラック(MIDI)だけで使えます".into());
                    }
                }
                Some(t) if t.kind != TrackKind::Midi => {
                    return Err("音源を置けるのは MIDI のトラックだけです(エフェクトだけ足すなら role: \"fx\")".into());
                }
                None if intent.fx_only => {
                    return Err("エフェクトを足すトラックを track_id で指定してください".into());
                }
                _ => {}
            }
        }
        let shown = limit.max(pick + 1);
        let given_inventory = self.inventory.clone();
        let dir = self.handle.project_dir().await?;
        // プラグインは作ったスレッドから動かせないので、集める・組む・測るを 1 つのスレッドで
        let (intent, inv, list, built, skipped) = tokio::task::spawn_blocking(move || {
            let inv = given_inventory
                .unwrap_or_else(|| std::sync::Arc::new(recommend::inventory::collect()));
            // 組めなかったときの替えのために、少し多めに選んでおく
            let list = recommend::recommend(&intent, &inv, if apply { 10 } else { shown });
            let mut skipped: Vec<Value> = Vec::new();
            let mut built = None;
            if apply {
                let is_new = target.is_none();
                let track = target.unwrap_or_else(|| {
                    let name = intent.role.map_or("音色", Role::name);
                    Track::new(TrackId::new(), name, TrackKind::Midi)
                });
                let order = build::Order {
                    track,
                    is_new,
                    goals: &goals,
                    knobs,
                    dir: std::path::Path::new(&dir),
                };
                for (i, c) in list.iter().enumerate().skip(pick) {
                    match build::build(&project, &intent, &order, c) {
                        Ok(b) => {
                            built = Some((i, b));
                            break;
                        }
                        Err(e) => skipped.push(json!({ "pick": i, "title": c.title, "reason": e })),
                    }
                }
            }
            (intent, inv, list, built, skipped)
        })
        .await
        .map_err(|e| e.to_string())?;
        if list.is_empty() {
            return Err("合う素材が見つかりません。role を省くか、別の言葉で書いてください".into());
        }
        let describe = |v: &mut Value, shown: usize| {
            v["intent"] = recommend::intent_json(&intent);
            v["candidates"] = list
                .iter()
                .take(shown)
                .enumerate()
                .map(|(i, c)| recommend::candidate_json(i, c))
                .collect();
            v["compared"] = recommend::inventory_json(&inv);
            if intent.matched.is_empty() {
                v["note"] = json!("言葉を読み取れなかったので、当てずっぽうに近い並び。楽器や役割(ベース・ピアノ…)と質感(暗い・広い・歪んだ…)を書くと絞れる");
            }
            if !inv.notes.is_empty() {
                v["inventory_notes"] = json!(inv.notes);
            }
        };
        if !apply {
            let mut v = json!({});
            describe(&mut v, shown);
            v["next"] =
                json!("apply: true と pick で組み立てる。微調整は shape_sound / set_character");
            return Ok(JsonText(v));
        }
        let Some((used, b)) = built else {
            let why = if skipped.is_empty() {
                format!("pick {pick} の候補はありません(候補は {} 個)", list.len())
            } else {
                format!(
                    "組み立てられる候補がありませんでした(曲は変えていません): {}",
                    json!(skipped)
                )
            };
            return Err(why);
        };
        let c = &list[used];
        let label = glaux_core::tr!(
            "音色を選んで組む「{}」: {}",
            "Recommend a sound \"{}\": {}",
            intent.text,
            c.title
        );
        let command = Command::batch(label.clone(), b.commands);
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, label).await?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        describe(&mut v, shown.min(3));
        let effects: Vec<Value> = b
            .track
            .effects
            .iter()
            .map(|e| {
                json!({
                    "id": e.id,
                    "name": match &e.source {
                        glaux_core::PluginSource::Builtin { name } => name.clone(),
                        glaux_core::PluginSource::Clap { plugin_id, .. } => {
                            glaux_engine::plugins::find(plugin_id).map_or(plugin_id.clone(), |p| p.name)
                        }
                        _ => String::new(),
                    },
                    "added": b.added.contains(&e.id),
                })
            })
            .collect();
        v["applied"] = json!({
            "pick": used,
            "title": c.title,
            "track_id": b.track.id,
            "effects": effects,
            "peak_db": b.peak_db,
        });
        if let Some(s) = &b.shaped {
            let mut shaped = json!({});
            crate::shape_sound::describe(&mut shaped, s, true);
            let mut feel = json!({ "results": shaped["results"] });
            for k in ["short", "note"] {
                if let Some(x) = shaped.get(k) {
                    feel[k] = x.clone();
                }
            }
            v["applied"]["feel"] = feel;
        }
        if knobs {
            v["applied"]["knobs"] = b
                .track
                .macros
                .iter()
                .enumerate()
                .map(|(i, m)| json!({ "macro": format!("macro/{}", i + 1), "name": m.name, "value": m.value * 100.0 }))
                .collect();
            v["applied"]["calibrated"] = json!(!b.knobs.is_empty());
        }
        if !b.notes.is_empty() {
            v["notes"] = json!(b.notes);
        }
        if !skipped.is_empty() {
            v["skipped"] = json!(skipped);
        }
        v["next"] = json!(
            "微調整は、どの音源でも shape_sound(聞こえ方の変化で)か set_character(大きなつまみで)"
        );
        Ok(JsonText(v))
    }

    #[tool(
        description = "どの音色にも効く大きなつまみ(基本の 8 つ: 明るさ・太さ・動き・広がり・空間・アタック・歪み・余韻)を \
        0〜100 で動かす(50 = つまみを作ったときの音)。「もう少し明るく・遠く」は brightness 60〜65・space 60 のように 1〜2 個で。\
        中身はトラックのマクロなので、macro/N のオートメーションで時間でも動かせる。値を渡さないと 50 で作るだけ。CLAP / VST3 の\
        音は鳴らして測り、同じ値でどの音源も同じだけ変わるようにする。音色を作り変えたら rebuild: true。1 回だけ音を変えるなら shape_sound。"
    )]
    async fn set_character(
        &self,
        params: Parameters<SetCharacterParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        use crate::character::{self, name_of, FEELS};
        let _activity = self.handle.begin_activity("set_character");
        let p = params.0;
        let tid = glaux_core::TrackId::parse(&p.track_id).map_err(|e| e.to_string())?;
        let (project, _) = self.handle.get_project_shared().await?;
        let track = project.track(&tid).ok_or("トラックが見つかりません")?;
        if track.kind == glaux_core::TrackKind::Bus {
            return Err("バスには音源が無いので、つまみはエフェクトのものだけになります(音のトラックで使ってください)".into());
        }
        let mut wanted: Vec<(&'static str, f64)> = [
            ("brightness", p.brightness),
            ("body", p.body),
            ("motion", p.motion),
            ("width", p.width),
            ("space", p.space),
            ("attack", p.attack),
            ("grit", p.grit),
            ("release", p.release),
        ]
        .into_iter()
        .filter_map(|(k, v)| v.map(|v| (k, v)))
        .collect();
        for (k, v) in p.more.iter().flatten() {
            let key = character::axis_of(k)?.key();
            if wanted.iter().any(|(w, _)| *w == key) {
                return Err(format!("{key} の値が 2 回あります"));
            }
            wanted.push((key, *v));
        }
        for (k, v) in &wanted {
            if !(0.0..=100.0).contains(v) {
                return Err(format!("{k} は 0〜100(got: {v})"));
            }
        }
        // 作るつまみ: 指定したものか値を渡したもののうち、まだ無いもの(rebuild なら全部)。何も渡さなければ基本の 8 つ
        let rebuild = p.rebuild.unwrap_or(false);
        let named = crate::shape_sound::wanted_keys(p.keys.as_deref().unwrap_or(&[]))?;
        let keys: Vec<&'static str> = FEELS
            .iter()
            .enumerate()
            .filter(|(i, (k, name, _))| {
                let asked = match &named {
                    Some(named) => named.contains(k) || wanted.iter().any(|(w, _)| w == k),
                    None if wanted.is_empty() => *i < character::BASIC,
                    None => wanted.iter().any(|(w, _)| w == k),
                };
                asked && (rebuild || !track.macros.iter().any(|m| m.name == *name))
            })
            .map(|(_, f)| f.0)
            .collect();
        let mut work = track.clone();
        let mut reverb = None;
        let add_reverb = |work: &mut glaux_core::Track| {
            let e = character::space_reverb();
            work.effects.push(e.clone());
            Some(e)
        };
        let has_space = |t: &glaux_core::Track| {
            t.effects.iter().any(|e| {
                matches!(&e.source, glaux_core::PluginSource::Builtin { name }
                    if name == "reverb" || name == "convolution" || name == "delay")
            })
        };
        let mut notes: Vec<String> = Vec::new();
        let mut measured: Vec<glaux_engine::shaping::AxisMacro> = Vec::new();
        let mut table: Option<(Vec<character::Knob>, Vec<&'static str>)> = None;
        let measure = match p.calibrate {
            Some(x) => x,
            None => crate::shape_sound::has_plugin(track),
        } && track.kind == glaux_core::TrackKind::Midi;
        if measure && !keys.is_empty() {
            match self.calibrate_knobs(&project, &mut work, &keys).await {
                Ok((macros, missing, added)) => {
                    reverb = added;
                    let knobs = macros
                        .iter()
                        .map(|m| (m.axis.key(), m.targets.clone()))
                        .collect();
                    measured = macros;
                    table = Some((knobs, missing));
                }
                Err(e) => {
                    work = track.clone();
                    notes.push(format!("測れなかったので、決まった幅で作った({e})"));
                }
            }
        }
        let (knobs, missing) = match table {
            Some(t) => t,
            None => {
                // 空間の行き先(リバーブ・畳み込み・ディレイ)が無ければ、控えめのリバーブを足す
                if keys.contains(&"space") && !has_space(&work) {
                    reverb = add_reverb(&mut work);
                }
                character::table_knobs(&work, &clap_params_of(&work), &keys)
            }
        };
        let mut macros = character::add_knobs(&work, &knobs)?;
        for (k, v) in &wanted {
            if let Some(m) = macros.iter_mut().find(|m| m.name == name_of(k)) {
                m.value = (v / 100.0).clamp(0.0, 1.0);
            }
        }
        glaux_core::check_macros(&macros)?;
        let mut cmds: Vec<Command> = reverb
            .into_iter()
            .map(|effect| Command::AddEffect {
                track: tid.clone(),
                effect,
                index: None,
            })
            .collect();
        cmds.push(Command::SetTrackProp {
            id: tid.clone(),
            prop: glaux_core::TrackProp::Macros(macros.clone()),
        });
        let label = if wanted.is_empty() {
            glaux_core::i18n::t("音のつまみを作る", "Create sound knobs").to_owned()
        } else {
            glaux_core::tr!(
                "音のつまみ: {}",
                "Sound knobs: {}",
                wanted
                    .iter()
                    .map(|(k, v)| {
                        let name = if glaux_core::i18n::is_en() {
                            k
                        } else {
                            name_of(k)
                        };
                        format!("{name} {v:.0}")
                    })
                    .collect::<Vec<_>>()
                    .join(glaux_core::i18n::t("・", ", "))
            )
        };
        let command = Command::batch(label.clone(), cmds);
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, label).await?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        v["knobs"] = FEELS
            .iter()
            .filter_map(|(key, name, desc)| {
                let (i, mc) = macros.iter().enumerate().find(|(_, m)| m.name == *name)?;
                let mut k = json!({
                    "key": key,
                    "name": name,
                    "value": (mc.value * 1000.0).round() / 10.0,
                    "macro": format!("macro/{}", i + 1),
                    "targets": mc.targets.iter().map(|t| t.target.to_string()).collect::<Vec<_>>(),
                    "meaning": desc,
                });
                // 実測した、0 と 100 での変化(shape_sound の deltas と同じ単位)
                if let Some(a) = measured.iter().find(|a| a.axis.key() == *key) {
                    let r = |x: f32| (f64::from(x) * 100.0).round() / 100.0;
                    k["range"] = json!([r(a.low), r(a.high)]);
                }
                Some(k)
            })
            .collect();
        v["made"] = json!(knobs.iter().map(|(k, _)| k).collect::<Vec<_>>());
        v["calibrated"] = json!(!measured.is_empty());
        if !missing.is_empty() {
            v["missing"] = json!(missing);
            notes.push(
                "missing のつまみは、この音源・エフェクトに動かせる行き先が無いので作っていない"
                    .to_owned(),
            );
        }
        if !notes.is_empty() {
            v["note"] = json!(notes.join("。"));
        }
        Ok(JsonText(v))
    }

    #[tool(
        description = "トラックの音を、聞こえ方の変化で指定して作り変える(「もう少し明るく」= {\"brightness\": 0.3})。音を鳴らして測りながら\
        つまみを決めるので、内蔵の音源でも CLAP / VST3(Vital・Serum・Surge XT など)でも、同じ数で同じだけ変わる。効いていない\
        つまみ(切ってあるフィルタなど)は自動で避ける。軸: brightness body presence air / grit resonance metallic noise / \
        attack punch decay release / detune motion width space(get_guide sound_design)。結果の results で目標と実際の変化、\
        side_effects で一緒に動いた軸が分かる。1 回の undo で戻る。"
    )]
    async fn shape_sound(
        &self,
        params: Parameters<ShapeSoundParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        use crate::shape_sound as shape;
        let _activity = self.handle.begin_activity("shape_sound");
        let p = params.0;
        let goal = shape::goals(&p.deltas)?;
        if p.pitch.is_some_and(|x| x > 127) {
            return Err("pitch は 0〜127".into());
        }
        let tid = glaux_core::TrackId::parse(&p.track_id).map_err(|e| e.to_string())?;
        let (project, _) = self.handle.get_project_shared().await?;
        let track = project.track(&tid).ok_or("トラックが見つかりません")?;
        shape::check_track(track)?;
        let track = track.clone();
        let auto_fx = p.auto_fx.unwrap_or(false);
        let dir = self.handle.project_dir().await?;
        let text = goal
            .iter()
            .map(|(a, d)| {
                let i = a.info();
                format!("{} {d:+.2}", glaux_core::i18n::t(i.name, i.en))
            })
            .collect::<Vec<_>>()
            .join(glaux_core::i18n::t("・", ", "));
        // プラグインは作ったスレッドから動かせないので、測る間は 1 つのスレッドで
        let (track, shaped) = tokio::task::spawn_blocking(move || {
            let dir = std::path::Path::new(&dir);
            shape::plan(&project, &track, dir, &goal, auto_fx, p.pitch).map(|s| (track, s))
        })
        .await
        .map_err(|e| e.to_string())??;
        let label = glaux_core::tr!("音を変える: {}", "Shape sound: {}", text);
        let mut v = match shape::command(&track, &shaped, &label) {
            Some(command) => {
                let author = self.author(&ctx);
                let (entry_id, m) = self.apply_checked(command, author, label).await?;
                let mut v = mutated_json(&m);
                v["entry_id"] = json!(entry_id);
                v
            }
            // 動かせるものが無ければ、曲は変えない
            None => json!({ "changes": [] }),
        };
        shape::describe(&mut v, &shaped, auto_fx);
        Ok(JsonText(v))
    }

    #[tool(
        description = "音と混ぜ具合を点検する(音作り・ミックスを変えたら呼ぶ)。トラックごとに描き出して測り、直した方がよいもの(warn)\
        と好みで検討するもの(info)を、直し方の案(fix: {tool, args} か hint)付きで返す。見るもの: 低域の広がり、クリック、\
        キックとベースのぶつかり、True Peak、モノでの減り、刺さり・こもり、かぶり、動かない長い音、空間の無さ、潰れ。\
        genre で基準が変わる(返り値 genre_profile が使った目安)。warn を fix で直し、もう一度呼んで確かめる。"
    )]
    async fn critique_mix(&self, params: Parameters<CritiqueMixParams>) -> ToolResult {
        let _activity = self.handle.begin_activity("critique_mix");
        let p = params.0;
        let (project, _) = self.handle.get_project_shared().await?;
        let dir = self.handle.project_dir().await?;
        let range = match (p.start_tick, p.end_tick) {
            (Some(a), Some(b)) if b > a => Some((glaux_core::Tick(a), glaux_core::Tick(b))),
            (None, None) => None,
            _ => return Err("start_tick と end_tick は両方(end > start)で".to_owned()),
        };
        let kick = crate::recipes::guess_kick(&project).map(|t| t.id.clone());
        let bass = crate::recipes::guess_bass(&project).map(|t| t.id.clone());
        let drums: Vec<glaux_core::TrackId> = project
            .tracks
            .iter()
            .filter(|t| crate::recipes::is_drum(t))
            .map(|t| t.id.clone())
            .collect();
        let genre = self.genre_for(p.genre.as_deref()).await?;
        let profile = genre.map(|(g, _)| g);
        let pr = project.clone();
        let (k2, b2) = (kick.clone(), bass.clone());
        let (check, sub_thd) = tokio::task::spawn_blocking(move || {
            let bank = glaux_engine::SampleBank::for_offline(&pr, std::path::Path::new(&dir));
            let check = glaux_engine::mixcheck::check_mix(
                &pr,
                range,
                &bank,
                &drums,
                k2.as_ref(),
                b2.as_ref(),
            );
            // 低域を厚くするジャンルでは、ベースのエフェクトがサブを割っていないかも
            let sub_thd = profile
                .filter(|g| g.thick_low)
                .and(b2.as_ref().and_then(|id| pr.track(id)))
                .and_then(|t| glaux_engine::distortion::fx_probe(t).sub_thd_pct);
            (check, sub_thd)
        })
        .await
        .map_err(|e| e.to_string())?;
        let check = check.map_err(|e| e.to_string())?;
        let kick_t = kick.as_ref().and_then(|id| project.track(id));
        let bass_t = bass.as_ref().and_then(|id| project.track(id));
        let findings =
            crate::mixcritique::findings(&project, &check, kick_t, bass_t, profile, sub_thd);
        let warns = findings.iter().filter(|f| f["severity"] == "warn").count();
        let bands = &check.mix.band_energy;
        let round2 = |v: f64| (v * 100.0).round() / 100.0;
        Ok(JsonText(json!({
            "range": check.range.map(|(a, b)| json!({
                "start_tick": a,
                "end_tick": b,
                "from": crate::mixcritique::bar_beat(&project, project.tempo_map.tick_to_seconds(glaux_core::Tick(a))),
            })),
            "genre_profile": genre_json(genre),
            "warns": warns,
            "findings": findings,
            "mix": {
                "loudness_lufs": (check.mix.loudness_lufs * 10.0).round() / 10.0,
                "true_peak_dbtp": (check.mix.true_peak_dbtp * 10.0).round() / 10.0,
                "mono_loudness_change_db": (check.mix.stereo.mono_loudness_change_db * 10.0).round() / 10.0,
                "low_correlation": (check.mix.stereo.low_correlation * 100.0).round() / 100.0,
                "plr_db": (check.mix.plr_db * 10.0).round() / 10.0,
                "psr_min_db": check.mix.psr_min_db,
                "crest_db": (check.mix.crest_factor_db * 10.0).round() / 10.0,
                "band_energy": {
                    "low": round2(bands.low),
                    "mid": round2(bands.mid),
                    "high": round2(bands.high),
                },
            },
            "kick_bass_overlap": check.kick_bass_overlap,
            "kick_bass_phase_corr": check.kick_bass_phase_corr,
            "tracks": check.tracks.iter().map(|c| json!({
                "track": c.name,
                "peak_db": (c.peak_db * 10.0).round() / 10.0,
                "centroid_hz": c.centroid_hz.round(),
                "low_side_to_mid_db": c.low_side_to_mid_db.map(|v| (v * 10.0).round() / 10.0),
                "clicks": c.abrupt_starts.len() + c.abrupt_ends.len(),
            })).collect::<Vec<_>>(),
        })))
    }

    #[tool(
        description = "定番の手順を 1 回で組む。send_reverb / send_delay(共有のリバーブ・テンポに合うディレイのバスを作って tracks \
        から送る。同名のバスは使い回す)/ kick_bass(キックが鳴る間だけベースを沈める)/ vocal_chain(EQ → コンプ → \
        歯擦音の抑え → テープ + プレートへ送る)/ supersaw(左右に広げた 7 声 + 1 オクターブ上の層 + 空間)/ \
        parallel_drums(強く潰したバスを混ぜて太く)。返り値 steps に何をしたか。critique_mix \
        の指摘の直し方としても使う。"
    )]
    async fn apply_recipe(
        &self,
        params: Parameters<ApplyRecipeParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("apply_recipe");
        let p = params.0;
        let (project, _) = self.handle.get_project_shared().await?;
        let args = crate::recipes::RecipeArgs {
            tracks: p.tracks.unwrap_or_default(),
            space: p.space,
            level_db: p.level_db,
            note: p.note,
            mode: p.mode,
            kick: p.kick,
            bass: p.bass,
        };
        let r = crate::recipes::build(&project, &p.recipe, &args)?;
        let command = Command::batch(r.label.clone(), r.commands);
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, r.label).await?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        v["steps"] = json!(r.steps);
        Ok(JsonText(v))
    }

    #[tool(
        description = "トラックに LFO を付けて、音源・エフェクト・プラグインのつまみを揺らす(ワブル・うねるパッドなど動きのある音色)。\
        target につまみ(\"cutoff\"・\"auto_filter.cutoff\"・\"fx/<id>/mix\"・\"device/clap:<id>\")、\
        sync(テンポに合う周期)か rate_hz、shape、depth(つまみの単位で ±)。\
        同じつまみのオートメーションがあればその値を中心に揺らす。1 トラック 8 個まで、同じつまみは置き換え、remove \
        で外す。使い方は get_guide instruments。"
    )]
    async fn modulate(
        &self,
        params: Parameters<ModulateParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("modulate");
        let p = params.0;
        let tid = glaux_core::TrackId::parse(&p.track_id).map_err(|e| e.to_string())?;
        let (project, _) = self.handle.get_project_shared().await?;
        let track = project.track(&tid).ok_or("トラックが見つかりません")?;
        // つまみの場所
        let resolve = |t: &str| -> Result<glaux_core::ParamPath, String> {
            if t.starts_with("fx/") || t.starts_with("device/") {
                return glaux_core::ParamPath::parse(t).map_err(|e| e.to_string());
            }
            if let Some((kind, name)) = t.split_once('.') {
                let fx = track
                    .effects
                    .iter()
                    .find(|e| matches!(&e.source, glaux_core::PluginSource::Builtin { name: n } if n == kind))
                    .ok_or_else(|| format!("このトラックに {kind} のエフェクトがありません"))?;
                return Ok(glaux_core::ParamPath::effect(fx.id.clone(), name));
            }
            Ok(glaux_core::ParamPath::device(t))
        };
        let mut mods = track.modulators.clone();
        let label;
        let mut target_json = Value::Null;
        if p.remove.unwrap_or(false) {
            match &p.target {
                Some(t) => {
                    let path = resolve(t)?;
                    let before = mods.len();
                    mods.retain(|m| m.target != path);
                    if mods.len() == before {
                        return Err(format!("{t} の変調はありません"));
                    }
                    label = glaux_core::tr!("変調を外す({t})", "Remove modulation ({t})");
                }
                None => {
                    if mods.is_empty() {
                        return Err("変調はありません".to_owned());
                    }
                    mods.clear();
                    label =
                        glaux_core::i18n::t("変調をすべて外す", "Remove all modulation").to_owned();
                }
            }
        } else {
            let t = p.target.as_deref().ok_or("target を指定してください")?;
            let path = resolve(t)?;
            // CLAP のつまみ: 範囲と今の値をプラグインから読む(Glaux はつまみの範囲を持たないので、変調に付ける)
            // (初めてのプラグインは読み込む。同じスレッドのまま、ほかの要求を逃がす)
            let clap_info = cpu_bound(|| clap_param_range(track, &path));
            // つまみの範囲(depth の既定と確認)
            let spec = match &path {
                _ if clap_info.is_some() => None,
                glaux_core::ParamPath::Device { name } => {
                    let dev = track
                        .device
                        .as_ref()
                        .and_then(|d| match &d.source {
                            glaux_core::PluginSource::Builtin { name } => Some(name.clone()),
                            _ => None,
                        })
                        .unwrap_or_else(|| glaux_dsp::DEFAULT_INSTRUMENT.to_owned());
                    glaux_dsp::instrument_params(&dev)
                        .and_then(|ss| ss.iter().find(|s| s.name == name.as_str()))
                }
                glaux_core::ParamPath::Effect { id, name } => track
                    .effects
                    .iter()
                    .find(|e| &e.id == id)
                    .and_then(|e| match &e.source {
                        glaux_core::PluginSource::Builtin { name } => Some(name.clone()),
                        _ => None,
                    })
                    .and_then(|n| glaux_dsp::effect_params_spec(&n))
                    .and_then(|ss| ss.iter().find(|s| s.name == name.as_str())),
                _ => None,
            };
            let (lo, hi) = match (spec, clap_info) {
                (_, Some((lo, hi, _))) => (lo, hi),
                (Some(spec), None) => match spec.range {
                    glaux_core::ParamRange::Float { min, max, .. } => (min, max),
                    glaux_core::ParamRange::Int { min, max, .. } => (min as f64, max as f64),
                    _ => {
                        return Err(format!(
                            "{t} は数のつまみではありません(選択肢は揺らせない)"
                        ))
                    }
                },
                (None, None) => {
                    return Err(format!(
                        "{t} は揺らせるつまみではありません(list_params で名前を確かめる)"
                    ))
                }
            };
            let shape: glaux_core::LfoShape = match &p.shape {
                Some(sh) => serde_json::from_value(json!(sh)).map_err(|_| {
                    format!(
                        "shape は sine / triangle / square / saw_up / saw_down / random(got: {sh})"
                    )
                })?,
                None => Default::default(),
            };
            let m = glaux_core::Modulator {
                target: path.clone(),
                shape,
                sync: p.sync.clone(),
                rate_hz: p.rate_hz.unwrap_or(1.0),
                depth: p.depth.unwrap_or((hi - lo) / 4.0),
                phase: p.phase.unwrap_or(0.0),
                range: clap_info.map(|(lo, hi, _)| (lo, hi)),
                center: clap_info.map(|(_, _, c)| c),
                per_note: p.per_note.unwrap_or(false),
            };
            mods.retain(|x| x.target != path);
            mods.push(m);
            glaux_core::check_modulators(&mods)?;
            label = glaux_core::tr!("変調 {t}", "Modulation {t}");
            target_json = json!({ "path": path.to_string(), "min": lo, "max": hi });
        }
        let command = Command::SetTrackProp {
            id: tid,
            prop: glaux_core::TrackProp::Modulators(mods.clone()),
        };
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, label).await?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        v["modulators"] = json!(mods);
        v["target"] = target_json;
        Ok(JsonText(v))
    }

    #[tool(
        description = "ピアノのサステインペダルを音の長さに焼き込む(踏み替えの区切りの少し手前まで伸ばす。短くはしない)。分散和音・\
        バラードのピアノの響きがつながる。ループのクリップは飛ばす。"
    )]
    async fn sustain_pedal(
        &self,
        params: Parameters<SustainPedalParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        use glaux_core::technique::{sustain_pedal, PedalMode};
        let _activity = self.handle.begin_activity("sustain_pedal");
        let p = params.0;
        let mode = match p.mode.as_deref() {
            None => PedalMode::Chord,
            Some(m) => PedalMode::parse(m)
                .ok_or_else(|| format!("mode は chord / bar / half_bar(got: {m})"))?,
        };
        let ids = clip_id_list(&p.clip_id, &p.clip_ids)?;
        let (project, version) = self.handle.get_project_shared().await?;
        let mut commands = Vec::new();
        let mut total = 0usize;
        let mut changes_at = 0usize;
        for id in &ids {
            let cid = glaux_core::ClipId::parse(id).map_err(|e| e.to_string())?;
            let (_, clip) = project
                .clip(&cid)
                .ok_or_else(|| format!("クリップが見つかりません: {id}"))?;
            if clip.loop_len().is_some() {
                continue;
            }
            let notes = clip
                .notes()
                .ok_or_else(|| format!("MIDI クリップではありません: {id}"))?;
            let (start, len) = (clip.start.0, clip.length.0);
            let bars: Vec<(u64, u64)> = glaux_core::meter::bar_meters(&project, start + len)
                .into_iter()
                .filter(|m| m.start + m.len > start && m.start < start + len)
                .map(|m| {
                    let s = m.start.max(start);
                    (s - start, m.start + m.len - s)
                })
                .collect();
            let bpm = project.tempo_map.bpm_at(clip.start);
            let lift = (p.lift_ms.unwrap_or(60.0).clamp(0.0, 500.0) * glaux_core::PPQ as f64 * bpm
                / 60_000.0)
                .round() as u64;
            let (ext, cuts) = sustain_pedal(notes, mode, &bars, lift, len);
            changes_at += cuts.len();
            total += ext.len();
            if !ext.is_empty() {
                commands.push(Command::UpdateNotes {
                    clip: cid,
                    changes: ext
                        .into_iter()
                        .map(|(i, d)| {
                            glaux_core::NoteChange::new(notes[i].id.clone())
                                .dur(glaux_core::Tick(d))
                        })
                        .collect(),
                });
            }
        }
        if commands.is_empty() {
            return Ok(JsonText(json!({
                "project_version": version,
                "changed": 0,
                "note": "伸ばす音がありませんでした(もう十分長いか、ループのクリップ)",
            })));
        }
        let label = glaux_core::tr!(
            "サステインペダル({total} ノート)",
            "Sustain pedal ({total} notes)"
        );
        let command = Command::batch(label.clone(), commands);
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, label).await?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        v["changed"] = json!(total);
        v["pedal_changes"] = json!(changes_at);
        Ok(JsonText(v))
    }

    #[tool(
        description = "ループの回ごとに鳴り方を変える: probability(鳴る確率)と every(\"4:4\" = 4 回に 1 回・最後だけ)。\
        再生と書き出しで同じ結果になる。ハットに probability 0.7、4 小節目だけのフィルに every 4:4 など。note_ids か \
        pitch で選び、clear で外す。"
    )]
    async fn set_note_condition(
        &self,
        params: Parameters<SetNoteConditionParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("set_note_condition");
        let p = params.0;
        let cond = if p.clear.unwrap_or(false) {
            glaux_core::NoteCondition {
                probability: 1.0,
                every: None,
            }
        } else {
            let every = match &p.every {
                Some(e) => {
                    let (a, b) = e
                        .split_once(':')
                        .and_then(|(a, b)| {
                            Some((a.trim().parse::<u8>().ok()?, b.trim().parse::<u8>().ok()?))
                        })
                        .ok_or_else(|| format!("every は \"4:4\" の形(got: {e})"))?;
                    Some([a, b])
                }
                None => None,
            };
            let c = glaux_core::NoteCondition {
                probability: p.probability.unwrap_or(1.0),
                every,
            };
            glaux_core::check_condition(&c)?;
            if c.is_always() {
                return Err(
                    "probability か every を指定してください(外すなら clear: true)".to_owned(),
                );
            }
            c
        };
        let ids = clip_id_list(&p.clip_id, &p.clip_ids)?;
        let (project, version) = self.handle.get_project_shared().await?;
        let mut commands = Vec::new();
        let mut total = 0usize;
        for id in &ids {
            let cid = glaux_core::ClipId::parse(id).map_err(|e| e.to_string())?;
            let (_, clip) = project
                .clip(&cid)
                .ok_or_else(|| format!("クリップが見つかりません: {id}"))?;
            let notes = clip
                .notes()
                .ok_or_else(|| format!("MIDI クリップではありません: {id}"))?;
            let changes: Vec<glaux_core::NoteChange> = notes
                .iter()
                .filter(|n| match (&p.note_ids, p.pitch) {
                    (Some(want), _) => want.iter().any(|w| w == n.id.as_str()),
                    (None, Some(pt)) => n.pitch == pt,
                    (None, None) => true,
                })
                .filter(|n| n.condition != (!cond.is_always()).then_some(cond))
                .map(|n| glaux_core::NoteChange::new(n.id.clone()).condition(cond))
                .collect();
            total += changes.len();
            if !changes.is_empty() {
                commands.push(Command::UpdateNotes { clip: cid, changes });
            }
        }
        if commands.is_empty() {
            return Ok(JsonText(
                json!({ "project_version": version, "changed": 0 }),
            ));
        }
        let label = if cond.is_always() {
            glaux_core::tr!(
                "条件を外す({total} ノート)",
                "Remove conditions ({total} notes)"
            )
        } else {
            glaux_core::tr!(
                "条件付きの発音({total} ノート)",
                "Conditional notes ({total} notes)"
            )
        };
        let command = Command::batch(label.clone(), commands);
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, label).await?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        v["changed"] = json!(total);
        Ok(JsonText(v))
    }

    #[tool(
        description = "曲の計画書を書く(曲を作るときの最初の一手)。区間ごとに名前・小節数・盛り上がり・鳴らすトラックの名前・\
        役割を渡すと、区間のマーカーを置き直し、各区間の始まりの小節と曲の長さ(秒)を返す(「3 分の曲」の長さ合わせに)。\
        critique_arrangement が実際の音と突き合わせる。計画を変えたら書き直す。"
    )]
    async fn set_song_plan(
        &self,
        params: Parameters<SetSongPlanParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("set_song_plan");
        let p = params.0;
        let (project, _) = self.handle.get_project_shared().await?;
        let plan: Vec<glaux_core::arrange::PlanSection> = p
            .sections
            .into_iter()
            .map(|s| {
                Ok(glaux_core::arrange::PlanSection {
                    id: s
                        .id
                        .as_deref()
                        .map(glaux_core::SectionId::parse)
                        .transpose()
                        .map_err(|e| e.to_string())?,
                    curve: s.curve.unwrap_or_default(),
                    join: match s.join.as_deref() {
                        None | Some("smooth") => None,
                        Some("step") => Some(glaux_core::SectionJoin::Step),
                        Some(j) => {
                            return Err(format!("join は smooth / step(got: {j})"));
                        }
                    },
                    name: s.name,
                    bars: s.bars,
                    energy: s.energy,
                    tracks: s.tracks.unwrap_or_default(),
                    note: s.note,
                })
            })
            .collect::<Result<_, String>>()?;
        let bars_of: Vec<u32> = plan.iter().map(|s| s.bars).collect();
        let start_bar = p.start_bar.unwrap_or(1);
        let made = glaux_core::arrange::plan_markers(&project, start_bar, &plan)?;
        let end_tick = made.last().map_or(0, |m| m.2);
        let total_bars: u32 = bars_of.iter().sum();
        let seconds = project
            .tempo_map
            .tick_to_seconds(glaux_core::Tick(end_tick));
        let sections_json: Vec<Value> = made
            .iter()
            .zip(&bars_of)
            .map(|((m, bar, _), bars)| {
                json!({ "id": m.id, "name": m.name, "start_bar": bar, "bars": bars, "tick": m.tick,
                    "energy": m.energy, "tracks": m.tracks, "note": m.note,
                    "curve": (!m.curve.is_empty()).then_some(&m.curve), "join": m.join })
            })
            .collect();
        // 今の曲の中身の終わり(計画より長い・短いを知らせる)
        let content_end = project.end().0;
        let content_bars = glaux_core::arrange::bar_grid(&project, content_end.max(1))
            .iter()
            .filter(|(s, _)| *s < content_end)
            .count();
        let label = glaux_core::tr!(
            "曲の計画書({} 区間・{total_bars} 小節)",
            "Song plan ({} sections, {total_bars} bars)",
            made.len()
        );
        let markers: Vec<glaux_core::SectionMarker> = made.into_iter().map(|(m, _, _)| m).collect();
        let command = Command::SetSections {
            sections: markers.clone(),
        };
        let author = self.author(&ctx);
        // 区間の位置と名前は曲(曲の履歴)、盛り上がり・形・境目・鳴らすトラック・メモは曲全体の計画(計画の履歴)。
        // 計画の変更は区間の置き換えと一組にする(曲の側でどこから取り消しても一緒に戻る)
        let (entry_id, m) = self
            .apply_checked(command, author.clone(), label.clone())
            .await?;
        let (after, _) = self.handle.get_project_shared().await?;
        let design = crate::plan_view::section_design_of(&after, &markers);
        let plan_entry = crate::plan_view::save_section_design(
            &self.handle,
            author,
            design,
            &label,
            "曲の計画書(区間ごとの盛り上がり・鳴らすトラック・役割)",
            Some(entry_id.clone()),
        )
        .await?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        if let Some(e) = plan_entry {
            v["plan_entry_id"] = json!(e);
        }
        v["sections"] = json!(sections_json);
        v["total_bars"] = json!(total_bars);
        v["end_bar"] = json!(start_bar + total_bars - 1);
        let whole = seconds.round() as u64;
        v["duration"] = json!(format!("{}:{:02}", whole / 60, whole % 60));
        v["duration_sec"] = json!((seconds * 10.0).round() / 10.0);
        v["content_bars"] = json!(content_bars);
        // 次に書く計画: 曲全体の計画と、パートの計画が無いトラック(曲を書く前に作る。作る道具がそれに沿う)
        if let Ok(plans) = self.handle.get_plans().await {
            let doc = plans.doc();
            let has_song = doc
                .plans
                .values()
                .any(|p| p.kind == "song" && p.state.is_none());
            let missing: Vec<&str> = project
                .tracks
                .iter()
                .filter(|t| t.kind != glaux_core::TrackKind::Bus)
                .filter(|t| glaux_core::planfit::part_plan_for(doc, t.id.as_str()).is_none())
                .map(|t| t.name.as_str())
                .collect();
            if !has_song || !missing.is_empty() {
                v["next"] = json!({
                    "song_plan": !has_song,
                    "tracks_without_part_plan": missing,
                    "hint": "曲を書く前に save_plan で曲全体の計画(kind song)と、トラックごとのパートの計画(kind part: \
                        区間ごとの働き・存在の段階・音域の帯)を書く。作る道具(write_*)はそれに沿い、設計画面に計画と実際が並ぶ。\
                        トラックをまだ作っていなければ、作ってから書く",
                });
            }
        }
        Ok(JsonText(v))
    }

    #[tool(
        description = "人に選択肢付きで質問する。画面のチャットに質問のカードが出るので、\
        呼んだら作業を止めてターンを終える(返答は「質問に答えてください」程度)。\
        答えは次の指示で【質問への答え】として届き、計画(save_plan kind song)に写してから作る。尋ねるのは、新しい曲・\
        大きな作り変えで、決め手(ジャンル・雰囲気・長さ・編成・参考曲など)\
        が指示から読み取れず解釈で曲が大きく変わるときだけ。小さな直し・はっきりした指示・\
        【おまかせ】が付いた指示では尋ねない(自分で選び、選んだものを報告する)。1 回の依頼で原則 1 回。"
    )]
    async fn ask_user(&self, params: Parameters<AskUserParams>) -> ToolResult {
        let _activity = self.handle.begin_activity("ask_user");
        let p = params.0;
        if p.questions.is_empty() || p.questions.len() > 4 {
            return Err("質問は 1〜4 個".to_owned());
        }
        for q in &p.questions {
            if q.question.trim().is_empty() {
                return Err("質問の文が空です".to_owned());
            }
            if !(2..=4).contains(&q.options.len()) {
                return Err(format!(
                    "選択肢は 2〜4 個(「{}」は {} 個)",
                    q.header,
                    q.options.len()
                ));
            }
            if q.header.chars().count() > 12 || q.header.trim().is_empty() {
                return Err(format!("見出し(header)は 1〜12 字(「{}」)", q.header));
            }
            if q.options
                .iter()
                .any(|o| o.label.trim().is_empty() || o.label.chars().count() > 40)
            {
                return Err(format!("選択肢の名前は 1〜40 字(「{}」)", q.header));
            }
        }
        let id = format!(
            "q_{}",
            glaux_core::PlanId::new()
                .to_string()
                .trim_start_matches("pln_")
        );
        let card = json!({
            "id": id,
            "why": p.why,
            "questions": p.questions.iter().map(|q| json!({
                "question": q.question,
                "header": q.header,
                "multi": q.multi,
                "options": q.options.iter().map(|o| json!({ "label": o.label, "description": o.description })).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
        });
        let shown = self.handle.post_question(card) > 0;
        Ok(JsonText(json!({
            "asked": true,
            "id": id,
            "shown_in_app": shown,
            "next": if shown {
                "Glaux の画面に質問のカードを出した。ここで作業を止めてターンを終える(返答は短く)。答えは次の指示で【質問への答え】として届く"
            } else {
                "Glaux の画面が開いていないので、同じ質問(選択肢付き)を文章で示し、ここで作業を止めて人の答えを待つ"
            },
        })))
    }

    #[tool(
        description = "AI の案(枝)を出す。今の曲を直接変えずに、人が設計画面で聴き比べて「採用」「捨てる」を選ぶ。好みが分かれる・\
        大きく変える直しと、人が「案で」「候補を」「曲は変えずに」\
        と頼んだときは必ずこれを使う(ミュートしたトラックや複製したクリップで代用しない)。commands に、\
        今の曲に当てると案の音になる編集の列を入れる(apply_commands と同じ書き方。音色・エフェクト・ミックスの案も \
        set_param・add_effect などで)。固定の音への編集は外す(kept_locked)。複数の案は案ごとに呼ぶ(まとめる指定は無い)。\
        別々の問いに案を並べるときは group に問いの名前を付ける。出したら「案を出したので聴き比べて」と伝えて待つ。\
        詳しくは get_guide revise。"
    )]
    async fn propose_design(
        &self,
        params: Parameters<ProposeDesignParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("propose_design");
        let p = params.0;
        let note = plan_note(&p.why, p.trigger, None)?;
        // 案の中のプラグインのつまみの表示("200 Hz" など)も、ここで値の数に直る
        let Parsed {
            commands, assigned, ..
        } = match p.commands {
            Some(c) if !c.is_empty() => self.parse_commands(c).await?,
            _ => Parsed::default(),
        };
        let mut v = crate::plan_view::propose(
            &self.handle,
            self.author(&ctx),
            p.base_plan_id.as_deref(),
            &p.name,
            p.kind.as_deref(),
            p.body,
            commands,
            p.group.as_deref(),
            note,
        )
        .await?;
        if !assigned.is_empty() {
            v["assigned_ids"] = json!(assigned);
        }
        v["note"] = json!(
            "案は今の曲と計画を変えない。人が設計画面の計画の履歴で「聴き比べる」「採用」「捨てる」を選ぶ。採用まで待つ(勝手に当てない)"
        );
        Ok(JsonText(v))
    }

    #[tool(
        description = "曲の設計(計画)と実際の音を並べて見る。曲全体の計画(song)、区間ごとの盛り上がりの計画と実測、パート × \
        区間の計画と実測(働き・存在の段階・音域)、計画と実際のずれ(deviations)、人のメモ(memos)、\
        クリップの状態(計画どおりか・人が手で直した小節 edited_bars・固定の音)を返す。直す・作り直す前に見て、\
        手で直した小節と固定の音は残す。計画は set_song_plan(区間)と save_plan / edit_plan(kind song・part)で直す。\
        読み方は get_guide revise。"
    )]
    async fn get_design(&self, params: Parameters<GetDesignParams>) -> ToolResult {
        let _activity = self.handle.begin_activity("get_design");
        let p = params.0;
        let (project, version) = self.handle.get_project_shared().await?;
        let plans = self.handle.get_plans().await?;
        let doc = plans.doc().clone();
        let view = tokio::task::spawn_blocking(move || {
            glaux_core::designcheck::design_view(&project, &doc)
        })
        .await
        .map_err(|e| e.to_string())?;
        let mut v = json!(view);
        v["project_version"] = json!(version);
        if p.vocab.unwrap_or(true) {
            use glaux_core::plan::{ARCS, FUNCTIONS, PART_RHYTHMS, PRESENCE};
            v["vocab"] = json!({
                "functions": FUNCTIONS.iter().map(|(k, n)| json!({ "key": k, "name": n })).collect::<Vec<_>>(),
                "presence": PRESENCE,
                "arcs": ARCS.iter().map(|(k, n)| json!({ "key": k, "name": n })).collect::<Vec<_>>(),
                "part_rhythms": PART_RHYTHMS,
                "song_body": "genre・mood(言葉の列)・key・arc・brightness / density / organic(0〜10)・loudness(LUFS)・musts(守ること)・refs・note・memos(人のメモ。target = song / section:<区間 ID> / part:<トラック ID> / cell:<トラック ID>:<区間 ID> / curve など。AI は読むだけ)",
                "part_body": "track(trk_…)・function(既定の働き)・note・sections: [{section(sec_…)・presence 0〜5・function・register [下, 上](MIDI)・density 0〜1・rhythm・note・locked}]",
            });
        }
        Ok(JsonText(v))
    }

    #[tool(
        description = "編曲を楽譜の上で点検する(完了を報告する前に必ず使う)。機械的すぎる(格子どおり・強弱が平ら)・動きが無い・\
        同じ小節の繰り返し・区間の起伏が小さい・低い音域の濁り・計画書(set_song_plan)との食い違いを、直し方(使う道具)\
        と一緒に返す。warn は直してから報告する。トラックごと・区間ごとの数値(energy 0〜10 など)も返す。音の点検は \
        critique_mix。"
    )]
    async fn critique_arrangement(&self) -> ToolResult {
        let _activity = self.handle.begin_activity("critique_arrangement");
        let (project, version) = self.handle.get_project_shared().await?;
        // 曲全体の点検(重いので、ほかの要求を止めないよう包む)
        let c = cpu_bound(|| glaux_core::critique::critique(&project));
        let warns = c.findings.iter().filter(|f| f.severity == "warn").count();
        let mut v = serde_json::to_value(&c).map_err(|e| e.to_string())?;
        v["project_version"] = json!(version);
        v["summary"] = json!(if c.findings.is_empty() {
            "指摘はありません".to_owned()
        } else {
            format!(
                "直した方がよい所 {warns} 件、検討する所 {} 件",
                c.findings.len() - warns
            )
        });
        Ok(JsonText(v))
    }

    #[tool(
        description = "オートメーションを「区間と形」で書く(点は道具が並べる)。ビルドアップのフィルタ、フェード、スウェル、4 \
        分ごとのポンピング、LFO のような揺れに。例: {track_id, target: \"device/cutoff\", start: \"9\", bars: 8, \
        shape: \"exp\", from: 300, to: 12000} / {track_id, target: \"track/volume_db\", start: \"17\", bars: 8, \
        shape: \"pump\", from: 0, to: -8}。値はつまみの単位(範囲は list_params)。区間の外の既存の点は残る。"
    )]
    async fn shape_automation(
        &self,
        params: Parameters<ShapeAutomationParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        use glaux_core::shape::{merge_points, position_to_tick, shape_points, Shape};
        let _activity = self.handle.begin_activity("shape_automation");
        let p = params.0;
        let (project, _) = self.handle.get_project_shared().await?;
        let shape = Shape::parse(&p.shape).ok_or_else(|| {
            format!(
                "shape が不正です({})。linear / exp / log / s_curve / swell / dip / step / sine / triangle / saw_up / saw_down / pump / square",
                p.shape
            )
        })?;
        let target = glaux_core::ParamPath::parse(&p.target).map_err(|e| e.to_string())?;
        let start = position_to_tick(&project, &p.start)?;
        let end = match (&p.end, p.bars) {
            (Some(e), _) => position_to_tick(&project, e)?,
            (None, Some(b)) if b > 0.0 => {
                // 小節数は拍子に沿って数える(始まりが小節の途中なら、終わりも同じだけ途中)
                let start_bar: u32 = p
                    .start
                    .split(':')
                    .next()
                    .and_then(|x| x.trim().parse().ok())
                    .unwrap_or(1);
                let bar0 = glaux_core::arrange::bar_range(&project, start_bar, 1)
                    .ok_or("小節が求められません")?
                    .0;
                let whole = b.floor() as u32;
                let after_whole = glaux_core::arrange::bar_range(&project, start_bar + whole, 1)
                    .ok_or("小節が求められません")?;
                let frac = ((b - whole as f64) * after_whole.1 as f64).round() as u64;
                after_whole.0 + (start - bar0) + frac
            }
            _ => return Err("end か bars(0 より大きい)を指定すること".to_owned()),
        };
        if end <= start {
            return Err("終わりは始まりより後にすること".to_owned());
        }
        // 値の範囲(つまみの一覧から。音量・パンは決まった範囲)
        let (track, lanes) = match &p.track_id {
            Some(id) => {
                let tid = glaux_core::TrackId::parse(id).map_err(|e| e.to_string())?;
                let t = project
                    .track(&tid)
                    .ok_or_else(|| format!("トラックが見つかりません: {id}"))?;
                (Some(t), &t.automation)
            }
            None => (None, &project.master.automation),
        };
        let range = match &target {
            glaux_core::ParamPath::Track { name } => glaux_core::ParamPath::track_range(name),
            _ => {
                let path = p.target.as_str();
                // CLAP のつまみは、初めてのプラグインなら読み込んで調べる(同じスレッドのまま、ほかの要求を逃がす)
                let list = cpu_bound(|| match track {
                    Some(t) => track_params_json(t),
                    None => Ok(
                        json!({ "effects": effects_json(&project.master.effects, project.master.fx_links.as_deref()) }),
                    ),
                })?;
                find_param_range(&list, path)
            }
        };
        let mut clamped = false;
        let mut clamp = |v: f64| match range {
            Some((lo, hi)) if v < lo || v > hi => {
                clamped = true;
                v.clamp(lo, hi)
            }
            _ => v,
        };
        let (from, to) = (clamp(p.from), clamp(p.to));
        let period = ((p.period_beats.unwrap_or(1.0).max(1.0 / 32.0)) * glaux_core::PPQ as f64)
            .round() as u64;
        let pts = shape_points(start, end - start, from, to, shape, period);
        let n = pts.len();
        let existing = lanes
            .iter()
            .find(|l| l.target == target)
            .map(|l| l.points.clone())
            .unwrap_or_default();
        let points = if p.keep_outside.unwrap_or(true) {
            merge_points(&existing, pts, start, end)
        } else {
            pts
        };
        let command = match track {
            Some(t) => Command::SetAutomationPoints {
                track: t.id.clone(),
                target,
                points,
            },
            None => Command::SetMasterAutomationPoints { target, points },
        };
        let who = track.map_or(
            glaux_core::i18n::t("マスター", "Master").to_owned(),
            |t| t.name.clone(),
        );
        let label = glaux_core::tr!(
            "{who} の {} を {} 小節目から{}の形で動かす",
            "Automate {} on {who} from bar {} ({} shape)",
            p.target,
            p.start,
            p.shape
        );
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, label).await?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        v["points"] = json!(n);
        v["range_ticks"] = json!([start, end]);
        if clamped {
            v["note"] = json!(format!(
                "値をつまみの範囲 {:?} に収めました(from {from}, to {to})",
                range.unwrap_or_default()
            ));
        }
        Ok(JsonText(v))
    }

    #[tool(
        description = "ワブルベースの「速さのリズム」を書く: モジュレーター(mod1 / mod2)の速さを step_beats ごとに pattern \
        の順で切り替える(例 [\"1/8\", \"1/8\", \"1/16t\", \"1/4\"])。揺れの形・retrig・行き先ごとの深さ(depths)\
        も一緒に設定でき、pitches を渡すとベースのノートも書く。区間の後は元の速さに戻す。音源は subtractive・wavetable・\
        fm・fm4・additive。区間ごとに pattern を変えて呼ぶ。作り込み方は get_guide instruments。"
    )]
    async fn write_wobble(
        &self,
        params: Parameters<WriteWobbleParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        use glaux_core::{ParamPath, ParamValue};
        let _activity = self.handle.begin_activity("write_wobble");
        let p = params.0;
        let (project, _) = self.handle.get_project_shared().await?;
        let tid = glaux_core::TrackId::parse(&p.track_id).map_err(|e| e.to_string())?;
        let track = project
            .track(&tid)
            .ok_or_else(|| format!("トラックが見つかりません: {}", p.track_id))?;
        let inst = match track.device.as_ref().map(|d| &d.source) {
            Some(glaux_core::PluginSource::Builtin { name }) => name.clone(),
            None => "subtractive".to_owned(),
            _ => String::new(),
        };
        let dests = glaux_dsp::tone::mod_dests(&inst).ok_or_else(|| {
            format!(
                "「{}」の音源は subtractive・wavetable・fm・fm4・additive のどれかにしてください(声ごとのモジュレーターを持つ音源)",
                track.name
            )
        })?;
        let k = p.modulator.unwrap_or(1);
        if !(1..=2).contains(&k) {
            return Err("mod は 1 か 2".to_owned());
        }
        let key = |n: &str| format!("mod{k}_{n}");
        // 区間
        let start = glaux_core::shape::position_to_tick(&project, &p.start)?;
        // 上限が無いと、点を何億も作って確保で落ちていた
        if !(p.bars > 0.0 && p.bars <= 512.0) {
            return Err("bars は 0 より大きく 512 まで".to_owned());
        }
        let start_bar: u32 = p
            .start
            .split(':')
            .next()
            .and_then(|x| x.trim().parse().ok())
            .unwrap_or(1);
        let bar0 = glaux_core::arrange::bar_range(&project, start_bar, 1)
            .ok_or("小節が求められません")?
            .0;
        let whole = p.bars.floor() as u32;
        let after_whole = glaux_core::arrange::bar_range(&project, start_bar + whole, 1)
            .ok_or("小節が求められません")?;
        let end = after_whole.0
            + (start - bar0)
            + ((p.bars - whole as f64) * after_whole.1 as f64).round() as u64;
        let step_beats = p.step_beats.unwrap_or(1.0);
        if !(1.0 / 8.0..=16.0).contains(&step_beats) {
            return Err("step_beats は 0.125〜16".to_owned());
        }
        let step = (step_beats * glaux_core::PPQ as f64).round() as u64;
        // 速さの前後の値(既存のレーンか、置いた値か、既定)
        let target = ParamPath::device(key("rate"));
        let lane = track.automation.iter().find(|l| l.target == target);
        let fixed = track
            .device
            .as_ref()
            .and_then(|d| d.params.get(&key("rate")))
            .and_then(ParamValue::as_f64)
            .unwrap_or(2.0);
        let before = lane
            .and_then(|l| l.value_at(glaux_core::Tick(start.saturating_sub(1))))
            .unwrap_or(fixed);
        let after = lane
            .and_then(|l| l.value_at(glaux_core::Tick(end)))
            .unwrap_or(fixed);
        let pts = crate::wobble::pattern_points(start, end, step, &p.pattern, before, Some(after))?;
        let n_points = pts.len();
        let points = glaux_core::shape::merge_points(
            &lane.map(|l| l.points.clone()).unwrap_or_default(),
            pts,
            start,
            end,
        );
        let mut cmds = Vec::new();
        if track.device.is_none() {
            cmds.push(Command::SetDevice {
                track: tid.clone(),
                device: Some(glaux_core::Device::builtin(&inst)),
            });
        }
        let set = |name: String, value: ParamValue| Command::SetParam {
            track: tid.clone(),
            path: ParamPath::device(name),
            value,
        };
        let retrig = p.retrig.clone().unwrap_or_else(|| "song".to_owned());
        if retrig != "song" && retrig != "note" {
            return Err(format!("retrig は note か song(got: {retrig})"));
        }
        cmds.push(set(key("retrig"), ParamValue::Enum(retrig)));
        if let Some(sh) = &p.shape {
            if !glaux_dsp::tone::MOD_SHAPE_NAMES.contains(&sh.as_str()) {
                return Err(format!(
                    "shape は {} のどれか(got: {sh})",
                    glaux_dsp::tone::MOD_SHAPE_NAMES.join(" / ")
                ));
            }
            cmds.push(set(key("shape"), ParamValue::Enum(sh.clone())));
        }
        if let Some(pt) = &p.points {
            if glaux_dsp::tone::ModCurve::parse(pt).is_none() {
                return Err(format!(
                    "points が読めません: {pt}(\"x,y[,曲がり]; x,y; …\")"
                ));
            }
            cmds.push(set(key("points"), ParamValue::Enum(pt.clone())));
        }
        for (d, v) in p.depths.iter().flatten() {
            if !dests.contains(&d.as_str()) {
                return Err(format!(
                    "{inst} の depths の行き先は {} のどれか(got: {d})",
                    dests.join(" / ")
                ));
            }
            let x = v
                .as_f64()
                .ok_or_else(|| format!("depths.{d} は数(−1〜1)"))?;
            cmds.push(set(key(d), ParamValue::Float(x.clamp(-1.0, 1.0))));
        }
        // 行き先の指定が無く、どこへも送っていなければ、その音源の主役の行き先へ(速さだけ書いても音は揺れない)
        let empty = glaux_core::ParamMap::new();
        let now = track.device.as_ref().map_or(&empty, |d| &d.params);
        let sends = |d: &&str| {
            let name = key(d);
            now.get(&name)
                .and_then(ParamValue::as_f64)
                .is_some_and(|x| x != 0.0)
                || track
                    .automation
                    .iter()
                    .any(|l| l.target == ParamPath::device(name.clone()) && !l.points.is_empty())
        };
        let default_dest = (p.depths.as_ref().is_none_or(|d| d.is_empty())
            && !dests.iter().any(sends))
        .then(|| crate::wobble::main_dest(&inst, now));
        if let Some(d) = default_dest {
            cmds.push(set(key(d), ParamValue::Float(crate::wobble::DEFAULT_DEPTH)));
        }
        cmds.push(Command::SetAutomationPoints {
            track: tid.clone(),
            target,
            points,
        });
        // ベースのノート
        let mut notes_written = 0usize;
        if let Some(pitches) = p.pitches.as_ref().filter(|v| !v.is_empty()) {
            let nb = p.note_beats.unwrap_or(step_beats);
            if !(1.0 / 16.0..=16.0).contains(&nb) {
                return Err("note_beats は 0.0625〜16".to_owned());
            }
            let nlen = (nb * glaux_core::PPQ as f64).round() as u64;
            let vel = p.velocity.unwrap_or(110).clamp(1, 127);
            let mut notes: Vec<(u64, u64, u8, u8)> = Vec::new();
            let mut i = 0usize;
            let mut t = start;
            while t < end {
                let tok = pitches[i % pitches.len()].trim();
                match tok {
                    "-" => {}
                    "." => {
                        if let Some(last) = notes.last_mut() {
                            if last.0 + last.1 == t - start {
                                last.1 += nlen.min(end - t);
                            }
                        }
                    }
                    _ => {
                        let pitch = parse_pitch(Some(tok), 36)?;
                        notes.push((t - start, nlen.min(end - t), pitch, vel));
                    }
                }
                i += 1;
                t += nlen;
            }
            notes_written = notes.len();
            if !notes.is_empty() {
                cmds.push(Command::AddClip {
                    track: tid.clone(),
                    clip: simple_clip("ワブル".to_owned(), start, end - start, &notes),
                });
            }
        }
        let label = glaux_core::tr!(
            "{} のワブルの速さを {} 小節目から {} 小節ぶん書く",
            "Write the wobble rate of {} ({2} bars from bar {1})",
            track.name,
            p.start,
            p.bars
        );
        let command = Command::batch(label.clone(), cmds);
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, label).await?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        v["rate_points"] = json!(n_points);
        if let Some(d) = default_dest {
            v["default_depths"] = json!({ d: crate::wobble::DEFAULT_DEPTH });
        }
        v["range_ticks"] = json!([start, end]);
        v["notes"] = json!(notes_written);
        Ok(JsonText(v))
    }

    #[tool(
        description = "裏拍の音だけを swing の位置へ寄せてハネさせる(0.5 = ストレートに戻す、0.667 ≈ 3 連)。長さは変えず、\
        何度掛けても同じ結果。既存のノリに合わせるなら先に analyze_rhythm(swing_ratio 1.33 ≈ swing 0.667)。\
        ハネだけでは機械的なので、続けて apply_groove(quantize 0)を重ねる。"
    )]
    async fn swing_notes(
        &self,
        params: Parameters<SwingNotesParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("swing_notes");
        let p = params.0;
        let jazz = match p.mode.as_deref() {
            None => false,
            Some("jazz_tempo") => true,
            Some(other) => return Err(format!("mode は jazz_tempo(got: {other})")),
        };
        let fixed = match (jazz, p.swing) {
            (true, _) => None,
            (false, Some(sw)) if (0.5..=0.8).contains(&sw) => Some(sw),
            (false, Some(sw)) => return Err(format!("swing は 0.5〜0.8(got: {sw})")),
            (false, None) => {
                return Err("swing(0.5〜0.8)か mode: jazz_tempo を指定してください".to_owned())
            }
        };
        let mut used_swing = fixed.unwrap_or(0.5);
        let grid = p.grid_ticks.unwrap_or(480);
        if grid < 60 {
            return Err("grid_ticks は 60 以上にすること".to_owned());
        }
        let strength = p.strength.unwrap_or(1.0);
        if !(0.0..=1.0).contains(&strength) {
            return Err(format!("strength は 0.0〜1.0(got: {strength})"));
        }
        let mut ids: Vec<String> = p.clip_id.clone().into_iter().collect();
        for c in p.clip_ids.iter().flatten() {
            if !ids.contains(c) {
                ids.push(c.clone());
            }
        }
        if ids.is_empty() {
            return Err("clip_id か clip_ids を指定してください".to_owned());
        }
        if p.note_ids.is_some() && ids.len() > 1 {
            return Err("note_ids は clip_id を 1 つだけ指定したときに使えます".to_owned());
        }
        let (project, version) = self.handle.get_project_shared().await?;
        let mut commands = Vec::new();
        let mut total = 0usize;
        for id in &ids {
            let (clip, len, notes, _) = self.load_notes(id, &p.note_ids).await?;
            let start = project.clip(&clip).map(|(_, c)| c.start.0).unwrap_or(0);
            let changes: Vec<_> = glaux_core::rhythm::swing_positions(
                &notes,
                start,
                len.0,
                grid,
                {
                    let sw = fixed.unwrap_or_else(|| {
                        glaux_core::technique::jazz_swing_ratio(
                            project.tempo_map.bpm_at(glaux_core::Tick(start)),
                        )
                    });
                    used_swing = sw;
                    sw
                },
                strength,
                &glaux_core::meter::bar_meters(&project, start + len.0),
            )
            .into_iter()
            .map(|(id, pos)| glaux_core::NoteChange::new(id).pos(glaux_core::Tick(pos)))
            .collect();
            total += changes.len();
            if !changes.is_empty() {
                commands.push(Command::UpdateNotes { clip, changes });
            }
        }
        if commands.is_empty() {
            return Ok(JsonText(json!({
                "project_version": version,
                "changed": 0,
                "note": "対象ノートはすべて変更不要でした",
            })));
        }
        let label = if ids.len() == 1 {
            glaux_core::tr!(
                "スウィング {:.0}%(1/{}、{total} ノート)",
                "Swing {:.0}% (1/{}, {total} notes)",
                used_swing * 100.0,
                3840 / grid
            )
        } else {
            glaux_core::tr!(
                "スウィング {:.0}%(1/{}、{} クリップ・{total} ノート)",
                "Swing {:.0}% (1/{}, {} clips, {total} notes)",
                used_swing * 100.0,
                3840 / grid,
                ids.len()
            )
        };
        let command = if commands.len() == 1 {
            commands.pop().expect("1 つある")
        } else {
            Command::batch(label.clone(), commands)
        };
        let author = self.author(&ctx);
        let (entry_id, m) = self.apply_checked(command, author, label).await?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        v["changed"] = json!(total);
        v["next"] = json!(
            "ハネだけでは音が同じ位置にそろって機械的。続けて apply_groove(style はジャンル、quantize 0、同じ clip_ids)で楽器ごとのずれと揺れを付ける"
        );
        Ok(JsonText(v))
    }

    #[tool(
        description = "ノートの開始位置をグリッドに寄せる(長さは変えない)。strength 0.5〜0.8 で人間味を残す。人の打ち込みを直すときは、\
        先にリズムの意図(シャッフル等)がないか確かめる。"
    )]
    async fn quantize_notes(
        &self,
        params: Parameters<QuantizeNotesParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("quantize_notes");
        let p = params.0;
        if p.grid_ticks == 0 {
            return Err("grid_ticks は 1 以上にすること".to_owned());
        }
        let strength = p.strength.unwrap_or(1.0);
        if !(0.0..=1.0).contains(&strength) {
            return Err(format!("strength は 0.0〜1.0(got: {strength})"));
        }
        let (clip, len, notes, version) = self.load_notes(&p.clip_id, &p.note_ids).await?;
        let max_pos = len.0.saturating_sub(1);
        let changes: Vec<_> = notes
            .iter()
            .map(|n| {
                let pos = n.pos.0;
                let target = ((pos as f64 / p.grid_ticks as f64).round() as u64) * p.grid_ticks;
                let new = (pos as f64 + (target as f64 - pos as f64) * strength).round() as u64;
                (n, new.min(max_pos))
            })
            .filter(|(n, new)| n.pos.0 != *new)
            .map(|(n, new)| glaux_core::NoteChange::new(n.id.clone()).pos(glaux_core::Tick(new)))
            .collect();
        let label = glaux_core::tr!(
            "クオンタイズ 1/{}({} ノート)",
            "Quantize 1/{} ({} notes)",
            3840 / p.grid_ticks.max(1),
            changes.len()
        );
        self.apply_note_changes(clip, changes, 0, label, version, &ctx)
            .await
    }

    #[tool(
        description = "ノートの強さをまとめて変える(vel × factor + offset を 1..127 に丸める)。factor 0.8 で弱く、offset +15 で底上げ、\
        factor 0.5 + offset 40 で強弱を圧縮。端に丸めた数は clamped。"
    )]
    async fn scale_velocity(
        &self,
        params: Parameters<ScaleVelocityParams>,
        ctx: RequestContext<RoleServer>,
    ) -> ToolResult {
        let _activity = self.handle.begin_activity("scale_velocity");
        let p = params.0;
        if p.factor.is_none() && p.offset.is_none() {
            return Err("factor と offset のどちらかは指定すること".to_owned());
        }
        let factor = p.factor.unwrap_or(1.0);
        let offset = p.offset.unwrap_or(0.0);
        if !(0.0..=16.0).contains(&factor) {
            return Err(format!("factor は 0.0〜16.0(got: {factor})"));
        }
        let (clip, _len, notes, version) = self.load_notes(&p.clip_id, &p.note_ids).await?;
        let mut clamped = 0usize;
        let changes: Vec<_> = notes
            .iter()
            .map(|n| {
                let raw = (n.vel as f64 * factor + offset).round();
                let new = raw.clamp(1.0, 127.0) as u8;
                if raw != new as f64 {
                    clamped += 1;
                }
                (n, new)
            })
            .filter(|(n, new)| n.vel != *new)
            .map(|(n, new)| glaux_core::NoteChange::new(n.id.clone()).vel(new))
            .collect();
        let label = glaux_core::tr!(
            "ベロシティ調整 ×{factor}{}({} ノート)",
            "Velocity ×{factor}{} ({} notes)",
            if offset != 0.0 {
                format!(" {offset:+}")
            } else {
                String::new()
            },
            changes.len()
        );
        self.apply_note_changes(clip, changes, clamped, label, version, &ctx)
            .await
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for GlauxServer {
    /// 道具の処理の中で panic しても応答を返す。受け止めないと、その要求の処理ごと消えて
    /// 応答が返らず、呼び出し側(AI)がいつまでも待ち続ける。セッションのアクターは別に
    /// 自分で panic から復帰する(`actor.rs`)ので、ここで受け止めるのは道具の層の panic
    async fn call_tool(
        &self,
        request: rmcp::model::CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<rmcp::model::CallToolResponse, rmcp::ErrorData> {
        use futures::FutureExt;
        let name = request.name.to_string();
        // テスト用: 環境変数 GLAUX_TEST_PANIC があり、引数に "__glaux_test_panic": true が
        // あれば panic させる(受け止めて応答が返ることの確認。両方そろわないと何もしない)
        let test_panic = std::env::var_os("GLAUX_TEST_PANIC").is_some()
            && request
                .arguments
                .as_ref()
                .is_some_and(|a| a.get("__glaux_test_panic") == Some(&Value::Bool(true)));
        // 数の引数の範囲を、道具を動かす前に確かめる(とても大きな値で桁あふれ・壊れた音にしない。#68)
        if let Some(Err(msg)) = request
            .arguments
            .as_ref()
            .map(|a| crate::argcheck::check(&name, a))
        {
            return Ok(rmcp::model::CallToolResponse::Complete(
                rmcp::model::CallToolResult::error(vec![rmcp::model::ContentBlock::text(msg)]),
            ));
        }
        let tcc = rmcp::handler::server::tool::ToolCallContext::new(self, request, context);
        let call = async move {
            if test_panic {
                panic!("テスト用の panic");
            }
            self.tool_router.call(tcc).await
        };
        match std::panic::AssertUnwindSafe(call).catch_unwind().await {
            Ok(result) => result,
            Err(payload) => {
                let detail = panic_message(payload.as_ref());
                tracing::error!("道具 {name} の処理中に panic しました: {detail}");
                Ok(rmcp::model::CallToolResponse::Complete(
                    rmcp::model::CallToolResult::error(vec![rmcp::model::ContentBlock::text(
                        format!(
                            "{name} の処理中に内部エラーが起きました({detail})。\
                             途中までの編集が残っていることがあるので get_changes で確かめてください。引数を変えて試すか、不具合として報告してください"
                        ),
                    )]),
                ))
            }
        }
    }

    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build()).with_instructions(
            match crate::guide::standing() {
                // 人が設定で書いた「いつも守らせる指示」は、つないだときに読む(書き直したら、つなぎ直すと効く)
                Some(t) => format!("{}{}", crate::guide::CORE, crate::guide::standing_block(&t)),
                None => crate::guide::CORE.to_owned(),
            },
        )
    }
}

/// panic の値から説明を取り出す(`panic!` の文字列か、取り出せなければ固定の文言)
fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "詳細不明".to_owned())
}

/// 音声ファイルの取り込み(読み込み・変換・コピー)を非同期の処理の外で行う(応答の処理を止めない)
async fn import_audio_blocking(
    dir: String,
    path: String,
) -> Result<crate::assets::ImportedSample, String> {
    tokio::task::spawn_blocking(move || {
        crate::assets::import_audio(std::path::Path::new(&dir), std::path::Path::new(&path))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// CPU を長く使う計算を、マルチスレッドのランタイムなら `block_in_place` で包む
/// (同じ worker に載っているほかの要求を別の worker へ逃がす)。それ以外(テストの
/// current_thread など)ではそのまま呼ぶ
/// compare_mix で単体でも比べるトラックの上限(1 つごとに前後を描き出すため)
const MAX_SOLO_COMPARE: usize = 3;

/// 前と後で音の変わったトラック(ミュート・ソロは聴き方なので見ない)。前に無かった・消えたトラックは除く
fn changed_tracks(
    before: &glaux_core::Project,
    after: &glaux_core::Project,
) -> Vec<glaux_core::TrackId> {
    after
        .tracks
        .iter()
        .filter(|t| {
            before
                .tracks
                .iter()
                .find(|b| b.id == t.id)
                .is_some_and(|b| {
                    let mut b = b.clone();
                    b.mute = t.mute;
                    b.solo = t.solo;
                    b != **t
                })
        })
        .map(|t| t.id.clone())
        .collect()
}

fn cpu_bound<T>(f: impl FnOnce() -> T) -> T {
    match tokio::runtime::Handle::try_current() {
        Ok(h) if h.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(f)
        }
        _ => f(),
    }
}

/// 音源がプラグインなら、公開されているつまみと今の値(set_character が名前から割り当て先を推定するため)
pub(crate) fn clap_params_of(track: &glaux_core::Track) -> Vec<crate::character::ClapParam> {
    use glaux_engine::plugins::{is_public_param, param_infos, param_key};
    let Some(glaux_core::PluginSource::Clap { plugin_id, .. }) =
        track.device.as_ref().map(|d| &d.source)
    else {
        return vec![];
    };
    // 初めてのプラグインは読み込んでつまみを調べる(同じスレッドのまま、ほかの要求を逃がす)
    let infos = cpu_bound(|| param_infos(plugin_id)).unwrap_or_default();
    infos
        .iter()
        .filter(|i| is_public_param(i))
        .filter_map(|i| {
            let path = glaux_core::ParamPath::device(param_key(i.id));
            let (lo, hi, cur) = clap_param_range(track, &path)?;
            Some((i.id, format!("{} {}", i.module, i.name), lo, hi, cur))
        })
        .collect()
}

/// CLAP のつまみ(`device/clap:<id>`・`fx/<id>/clap:<id>`)なら、(最小, 最大, 今の値)。
/// 今の値は「プロジェクトの上書き値 → プラグインの今の値 → 既定値」
fn clap_param_range(
    track: &glaux_core::Track,
    path: &glaux_core::ParamPath,
) -> Option<(f64, f64, f64)> {
    use glaux_engine::plugins::{param_infos, parse_param_key, PluginOwner};
    let (plugin_id, owner, params, key) = match path {
        glaux_core::ParamPath::Device { name } => match &track.device.as_ref()?.source {
            glaux_core::PluginSource::Clap { plugin_id, .. } => (
                plugin_id,
                PluginOwner::Track(track.id.clone()),
                &track.device.as_ref()?.params,
                name,
            ),
            _ => return None,
        },
        glaux_core::ParamPath::Effect { id, name } => {
            let fx = track.effects.iter().find(|e| &e.id == id)?;
            match &fx.source {
                glaux_core::PluginSource::Clap { plugin_id, .. } => (
                    plugin_id,
                    PluginOwner::Effect(fx.id.clone()),
                    &fx.params,
                    name,
                ),
                _ => return None,
            }
        }
        _ => return None,
    };
    let id = parse_param_key(key)?;
    let infos = param_infos(plugin_id)?;
    let info = infos.iter().find(|p| p.id == id)?;
    let current = params
        .get(key.as_str())
        .and_then(glaux_core::ParamValue::as_f64)
        .or_else(|| {
            glaux_engine::plugins::live_values(&owner).and_then(|v| v.get(&id).map(|(x, _)| *x))
        })
        .unwrap_or(info.default);
    Some((info.min, info.max, current))
}

/// 新しく作るトラック(add_track)の初期値: 音源に減算・ウェーブテーブルを指定したトラックは
/// 揺らぎ 0.2・広がり 0.5、加算合成は部分音の揺らぎ 0.15 で始める(音源を省いたトラックはそのまま)。指定された値は変えない。既定値は従来と同じ音のまま(既存の曲は変わらない)。
/// アプリの「トラックを追加」・音源の選択と同じ値(app の instruments.ts の LIVELY_PARAMS)
pub(crate) fn lively_new_tracks(cmd: &mut Value) {
    match cmd.get("op").and_then(Value::as_str) {
        Some("add_track") => {
            let Some(t) = cmd.get_mut("track") else {
                return;
            };
            let midi = t
                .get("kind")
                .and_then(Value::as_str)
                .is_none_or(|k| k == "midi");
            if !midi {
                return;
            }
            let Some(dev) = t.get_mut("device").filter(|d| d.is_object()) else {
                return;
            };
            if dev.get("type").and_then(Value::as_str) != Some("builtin") {
                return;
            }
            // 楽器ごとの初期値(加算合成は部分音の揺らぎ)
            let lively: &[(&str, f64)] = match dev.get("name").and_then(Value::as_str) {
                Some("subtractive" | "wavetable") => &[("analog", 0.2), ("spread", 0.5)],
                Some("additive") => &[("wobble", 0.15)],
                _ => return,
            };
            let params = dev
                .as_object_mut()
                .map(|o| o.entry("params").or_insert_with(|| json!({})));
            if let Some(Value::Object(p)) = params {
                for (k, v) in lively {
                    p.entry(*k).or_insert(json!(v));
                }
            }
        }
        Some("batch") => {
            if let Some(cmds) = cmd.get_mut("commands").and_then(Value::as_array_mut) {
                for c in cmds {
                    lively_new_tracks(c);
                }
            }
        }
        _ => {}
    }
}
