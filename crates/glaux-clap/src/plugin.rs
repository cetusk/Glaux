//! プラグインのインスタンス(メインスレッド側)と音声処理(オーディオスレッド側)。
//!
//! - [`ClapImpl`]: 生成・起動(activate)・状態の保存と復元。`Send` ではないので、
//!   作ったスレッド(= プラグインのメインスレッド)から動かさないこと
//! - [`ClapProcImpl`]: `activate` で得る音声処理の窓口。オーディオスレッドへ渡して
//!   [`process`](ClapProcImpl::process) を呼ぶ。バッファは起動時に確保済みで、
//!   `process` 内ではアロケーションしない。止めるときはメインスレッドへ戻して
//!   [`ClapImpl::deactivate`] に渡す(オーディオスレッドで解放しない)

use crate::host::{GlauxHost, HostMain, HostShared};
use crate::ClapError;
use clack_extensions::audio_ports::{AudioPortFlags, AudioPortInfoBuffer};
use clack_extensions::note_ports::{NoteDialect, NotePortInfoBuffer};
use clack_host::events::event_types::{
    MidiEvent, NoteChokeEvent, NoteExpressionEvent, NoteExpressionType, NoteOffEvent, NoteOnEvent,
    ParamModEvent, ParamValueEvent, TransportEvent, TransportFlags,
};
use clack_host::events::Match;
use clack_host::events::{EventFlags, EventHeader};
use clack_host::prelude::*;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

/// 1 回の `process` で渡せる最大フレーム数。これを超える長さは分割して処理する
pub const MAX_FRAMES: usize = 4096;
/// 1 ブロックに積めるノートイベント数(超えた分は捨てる)
pub const MAX_EVENTS: usize = 512;

/// プラグインへ送るイベント。`time` はブロック先頭からのフレーム位置。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum NoteMsg {
    /// `note_id` を付けると、その音だけに効く表現(ピッチ等)を後から送れる
    On {
        time: u32,
        key: u8,
        velocity: f32,
        note_id: Option<u32>,
    },
    Off {
        time: u32,
        key: u8,
    },
    /// 発音中の音をすべて離す(シーク・停止時)
    AllOff {
        time: u32,
    },
    /// パラメータの値(プラグイン固有の単位)
    Param {
        time: u32,
        id: u32,
        value: f64,
    },
    /// パラメータの変調(値に足すずれ。プラグイン固有の単位)。値そのものは変えない(画面のつまみは動かない)。
    /// `note` があればその 1 音だけ(鍵盤とノートの ID)。変調できないパラメータには送らない
    /// ([`ClapProcImpl::can_modulate`] で確かめてから積む)
    ParamMod {
        time: u32,
        id: u32,
        amount: f64,
        note: Option<(u8, u32)>,
    },
    /// MIDI メッセージ(サステインペダル・ピッチベンド等)。MIDI を受けないプラグインには送らない
    Midi {
        time: u32,
        data: [u8; 3],
    },
    /// その鍵盤の音(リリース中の余韻も)をすぐ止める(レガート・ポルタメントで前の音の余韻を切る)。
    /// CLAP のノートを受けるプラグインだけ。MIDI だけのプラグインには送らない
    Choke {
        time: u32,
        key: u8,
    },
    /// 1 音だけの音程の変化(半音単位、ノートの ID で指す)
    Tuning {
        time: u32,
        key: u8,
        note_id: u32,
        semitones: f64,
    },
    /// 1 音だけの音量(倍率。0〜4、1 = そのまま)
    Volume {
        time: u32,
        key: u8,
        note_id: u32,
        gain: f64,
    },
    /// 1 音だけの明るさ(0〜1。0.5 = そのまま)
    Brightness {
        time: u32,
        key: u8,
        note_id: u32,
        value: f64,
    },
    /// 1 音だけの押し込み(0〜1。MPE のプレッシャー)
    Pressure {
        time: u32,
        key: u8,
        note_id: u32,
        value: f64,
    },
}

impl NoteMsg {
    pub fn time(&self) -> u32 {
        match *self {
            NoteMsg::On { time, .. }
            | NoteMsg::Off { time, .. }
            | NoteMsg::Choke { time, .. }
            | NoteMsg::AllOff { time }
            | NoteMsg::Param { time, .. }
            | NoteMsg::ParamMod { time, .. }
            | NoteMsg::Midi { time, .. }
            | NoteMsg::Tuning { time, .. }
            | NoteMsg::Volume { time, .. }
            | NoteMsg::Brightness { time, .. }
            | NoteMsg::Pressure { time, .. } => time,
        }
    }

    /// 同じ時刻のイベントの並び順(離す → パラメータ → 鳴らす → 表現)
    pub fn order(&self) -> u8 {
        match self {
            NoteMsg::Off { .. } | NoteMsg::Choke { .. } | NoteMsg::AllOff { .. } => 0,
            NoteMsg::Param { .. } | NoteMsg::Midi { .. } => 1,
            NoteMsg::On { .. } => 2,
            // 1 音ごとの変調はノートが鳴ってから(ノートの ID が要る)
            NoteMsg::ParamMod { note: None, .. } => 1,
            NoteMsg::ParamMod { note: Some(_), .. }
            | NoteMsg::Tuning { .. }
            | NoteMsg::Volume { .. }
            | NoteMsg::Brightness { .. }
            | NoteMsg::Pressure { .. } => 3,
        }
    }
}

/// プラグインのパラメータの情報。
#[derive(Clone, Debug, PartialEq)]
pub struct ParamInfo {
    pub id: u32,
    pub name: String,
    /// 所属(CLAP は例 `A/Filter 1`、VST3 はユニットの階層で例 `Osc 1 / Filter`)。無ければ空
    pub module: String,
    pub min: f64,
    pub max: f64,
    pub default: f64,
    /// 決まった段の値だけを取る(選択肢・スイッチ)
    pub stepped: bool,
    /// 段の数。0 は連続、N なら `min + (max - min) × k / N` の N + 1 個の値を取る
    /// (CLAP は整数の値、VST3 は 0〜1 を N 等分した値)
    pub step_count: u32,
    pub automatable: bool,
    /// 非破壊の変調(ParamMod)を受ける / 1 音ごと(ノートの ID)の変調も受ける
    pub modulatable: bool,
    pub per_note: bool,
    /// 画面にも出ない内部用 / 読み取り専用
    pub hidden: bool,
    pub readonly: bool,
}

/// 整数の値を取るつまみの段の数(幅が整数でなければ 0)
fn whole_steps(min: f64, max: f64) -> u32 {
    let span = max - min;
    if span > 0.0 && span <= f64::from(u32::MAX) && span.fract() == 0.0 {
        span as u32
    } else {
        0
    }
}

const HOST_NAME: &str = "Glaux";

fn host_info() -> Result<HostInfo, ClapError> {
    HostInfo::new(
        HOST_NAME,
        "Glaux",
        "https://github.com/cetusk/Glaux",
        env!("CARGO_PKG_VERSION"),
    )
    .map_err(|e| ClapError::Load(e.to_string()))
}

/// メインスレッド側のプラグイン。
pub struct ClapImpl {
    instance: PluginInstance<GlauxHost>,
    pub id: String,
    /// プラグインが申告した処理の遅れ(サンプル)。処理窓口と共有する
    latency: Arc<AtomicU32>,
    /// 画面を開いているか(浮動ウィンドウならプラグイン自身のウィンドウ)
    gui_open: bool,
    /// 画面を入れているホスト側のウィンドウ(埋め込み方式のとき)
    #[cfg(windows)]
    window: Option<crate::window::HostWindow>,
    #[cfg(target_os = "linux")]
    window: Option<crate::window_x11::HostWindow>,
}

/// 画面まわりで起きたこと([`ClapImpl::gui_tick`] の戻り値)。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuiEvent {
    None,
    /// 利用者が画面を閉じた
    Closed,
}

/// 音声ポートの構成(ポートごとのチャンネル数と、使うポートの添字)
struct PortLayout {
    inputs: Vec<u32>,
    outputs: Vec<u32>,
    main_in: Option<usize>,
    /// 外部サイドチェインの入力
    side_in: Option<usize>,
    main_out: usize,
}

impl ClapImpl {
    /// `path` の `.clap` から `id` のプラグインを作る。呼んだスレッドをメインスレッドとして扱う。
    pub fn new(path: &std::path::Path, id: &str) -> Result<Self, ClapError> {
        crate::host::mark_main_thread();
        let entry = crate::load_entry(path)?;
        let c_id = std::ffi::CString::new(id).map_err(|e| ClapError::Load(e.to_string()))?;
        let instance = PluginInstance::<GlauxHost>::new(
            |_| HostShared {
                event_loop: crate::host::runs_event_loop(),
                ..Default::default()
            },
            |_| HostMain::new(),
            &entry,
            &c_id,
            &host_info()?,
        )
        .map_err(|e| ClapError::Load(format!("{id}: {e}")))?;
        Ok(ClapImpl {
            instance,
            id: id.to_owned(),
            latency: Default::default(),
            gui_open: false,
            #[cfg(any(windows, target_os = "linux"))]
            window: None,
        })
    }

    /// 音声処理を始められる状態にし、オーディオスレッドへ渡す処理窓口を返す。
    pub fn activate(&mut self, sample_rate: f64) -> Result<ClapProcImpl, ClapError> {
        // 音声ポート(入出力とも、宣言された全ポートにバッファを用意する必要がある)
        let PortLayout {
            inputs,
            outputs,
            main_in,
            side_in,
            main_out,
        } = self.audio_port_layout();
        let (dialect, midi_ok) = self.note_dialect();
        let config = PluginAudioConfiguration {
            sample_rate,
            min_frames_count: 1,
            max_frames_count: MAX_FRAMES as u32,
        };
        let processor = self
            .instance
            .activate(|_, _| (), config)
            .map_err(|e| ClapError::Activate(format!("{}: {e}", self.id)))?;
        let alloc = |layout: &[u32]| -> Vec<Vec<Vec<f32>>> {
            layout
                .iter()
                .map(|&ch| (0..ch).map(|_| vec![0.0f32; MAX_FRAMES]).collect())
                .collect()
        };
        let total = |layout: &[u32]| layout.iter().sum::<u32>() as usize;
        // 処理の遅延(サンプル)。起動後に問い合わせる(CLAP の決まり)
        self.read_latency();
        // 変調できるパラメータ(オーディオスレッドで二分探索する。ここで確保して渡す)
        let infos = self.param_infos();
        let mut modulatable: Vec<u32> = infos
            .iter()
            .filter(|i| i.modulatable)
            .map(|i| i.id)
            .collect();
        let mut per_note: Vec<u32> = infos.iter().filter(|i| i.per_note).map(|i| i.id).collect();
        modulatable.sort_unstable();
        per_note.sort_unstable();
        let mut ranges: Vec<(u32, f64, f64)> = infos
            .iter()
            .filter(|i| i.min <= i.max)
            .map(|i| (i.id, i.min, i.max))
            .collect();
        ranges.sort_unstable_by_key(|r| r.0);
        Ok(ClapProcImpl {
            ranges,
            latency: self.latency.clone(),
            modulatable,
            per_note,
            processor: Some(processor.into()),
            in_ports: AudioPorts::with_capacity(total(&inputs), inputs.len()),
            out_ports: AudioPorts::with_capacity(total(&outputs), outputs.len()),
            in_bufs: alloc(&inputs),
            out_bufs: alloc(&outputs),
            main_in,
            side_in,
            main_out,
            dialect,
            midi_ok,
            events: EventBuffer::with_capacity(MAX_EVENTS),
            steady: 0,
            transport: None,
            failed: false,
            sleeping: false,
        })
    }

    /// 処理の遅れを尋ね、処理窓口と共有している値に置く(メインスレッドで呼ぶ)
    fn read_latency(&mut self) {
        self.instance
            .access_handler(|h| h.latency_changed.set(false));
        let ext = self
            .instance
            .access_shared_handler(|h| h.latency.get().copied().flatten());
        let latency = ext.map_or(0, |ext| ext.get(&self.instance.plugin_handle()));
        self.latency.store(latency, Ordering::Release);
    }

    /// オーディオスレッドから戻ってきた処理窓口を受け取って止める。
    pub fn deactivate(&mut self, mut processor: ClapProcImpl) {
        if let Some(p) = processor.processor.take() {
            self.instance.deactivate(p.into_stopped());
        }
    }

    pub fn is_active(&self) -> bool {
        self.instance.is_active()
    }

    /// 外部サイドチェインの入力(メインのほかの入力ポート)があるか
    pub fn has_sidechain(&mut self) -> bool {
        self.audio_port_layout().side_in.is_some()
    }

    /// プラグインが宣言した音声ポートを調べる
    fn audio_port_layout(&mut self) -> PortLayout {
        let ext = self
            .instance
            .access_shared_handler(|h| h.audio_ports.get().copied().flatten());
        let Some(ext) = ext else {
            // 拡張が無いプラグインはステレオ出力 1 本とみなす
            return PortLayout {
                inputs: vec![],
                outputs: vec![2],
                main_in: None,
                side_in: None,
                main_out: 0,
            };
        };
        let handle = self.instance.plugin_handle();
        let mut buf = AudioPortInfoBuffer::new();
        let mut list = |is_input: bool| -> Vec<(u32, bool)> {
            (0..ext.count(&handle, is_input))
                .filter_map(|i| {
                    ext.get(&handle, i, is_input, &mut buf).map(|info| {
                        (
                            info.channel_count,
                            info.flags.contains(AudioPortFlags::IS_MAIN),
                        )
                    })
                })
                .collect()
        };
        let ins = list(true);
        let outs = list(false);
        let main_out = outs.iter().position(|(_, main)| *main).unwrap_or(0);
        let main_in = if ins.is_empty() {
            None
        } else {
            Some(ins.iter().position(|(_, main)| *main).unwrap_or(0))
        };
        // メインのほかの、最初の入力ポートを外部サイドチェインとみなす
        let side_in =
            main_in.and_then(|m| (0..ins.len()).find(|&i| i != m && !ins[i].1 && ins[i].0 > 0));
        PortLayout {
            inputs: ins.iter().map(|(c, _)| *c).collect(),
            outputs: outs.iter().map(|(c, _)| *c).collect(),
            main_in,
            side_in,
            main_out,
        }
    }

    /// ノートを送る方式(ノート入力が無ければ None)と、MIDI メッセージを受けるか。
    fn note_dialect(&mut self) -> (Option<NoteDialect>, bool) {
        use clack_extensions::note_ports::NoteDialects;
        let Some(ext) = self
            .instance
            .access_shared_handler(|h| h.note_ports.get().copied().flatten())
        else {
            return (None, false);
        };
        let handle = self.instance.plugin_handle();
        if ext.count(&handle, true) == 0 {
            return (None, false);
        }
        let mut buf = NotePortInfoBuffer::new();
        let Some(info) = ext.get(&handle, 0, true, &mut buf) else {
            return (None, false);
        };
        let midi_ok = info.supported_dialects.contains(NoteDialects::MIDI);
        if info.preferred_dialect == Some(NoteDialect::Clap)
            || info.supported_dialects.contains(NoteDialects::CLAP)
        {
            (Some(NoteDialect::Clap), midi_ok)
        } else {
            (Some(NoteDialect::Midi), midi_ok)
        }
    }

    fn params_ext(&self) -> Option<clack_extensions::params::PluginParams> {
        self.instance
            .access_shared_handler(|h| h.params.get().copied().flatten())
    }

    /// パラメータの一覧(公開されている全部)。
    pub fn param_infos(&mut self) -> Vec<ParamInfo> {
        use clack_extensions::params::{ParamInfoBuffer, ParamInfoFlags};
        let Some(ext) = self.params_ext() else {
            return vec![];
        };
        let handle = self.instance.plugin_handle();
        let mut buf = ParamInfoBuffer::new();
        let text = |b: &[u8]| {
            let end = b.iter().position(|c| *c == 0).unwrap_or(b.len());
            String::from_utf8_lossy(&b[..end]).trim().to_owned()
        };
        (0..ext.count(&handle))
            .filter_map(|i| {
                let info = ext.get_info(&handle, i, &mut buf)?;
                let stepped = info.flags.contains(ParamInfoFlags::IS_STEPPED);
                Some(ParamInfo {
                    id: info.id.get(),
                    name: text(info.name),
                    module: text(info.module),
                    min: info.min_value,
                    max: info.max_value,
                    default: info.default_value,
                    stepped,
                    step_count: if stepped {
                        whole_steps(info.min_value, info.max_value)
                    } else {
                        0
                    },
                    automatable: info.flags.contains(ParamInfoFlags::IS_AUTOMATABLE),
                    modulatable: info.flags.contains(ParamInfoFlags::IS_MODULATABLE),
                    per_note: info
                        .flags
                        .contains(ParamInfoFlags::IS_MODULATABLE_PER_NOTE_ID),
                    hidden: info.flags.contains(ParamInfoFlags::IS_HIDDEN),
                    readonly: info.flags.contains(ParamInfoFlags::IS_READONLY),
                })
            })
            .collect()
    }

    /// 値の表示(例 `1200 Hz`)。値そのものは変えない
    pub fn param_value_text(&mut self, id: u32, value: f64) -> Option<String> {
        let ext = self.params_ext()?;
        let mut buf = [0u8; 256];
        let handle = self.instance.plugin_handle();
        let text = ext
            .value_to_text(&handle, ClapId::from_raw(id)?, value, &mut buf)
            .ok()?;
        Some(String::from_utf8_lossy(text).trim().to_owned())
    }

    /// 表示を値に直す、プラグイン自身の答え(確かめていない。[`crate::paramtext`])
    pub fn param_native_value(&mut self, id: u32, text: &str) -> Option<f64> {
        let ext = self.params_ext()?;
        let text = std::ffi::CString::new(text).ok()?;
        ext.text_to_value(&self.instance.plugin_handle(), ClapId::from_raw(id)?, &text)
    }

    /// パラメータの今の値と表示用の文字列(例 `1200 Hz`)。読めないものは飛ばす。
    pub fn param_values(&mut self, ids: &[u32]) -> Vec<(u32, f64, String)> {
        let Some(ext) = self.params_ext() else {
            return vec![];
        };
        let handle = self.instance.plugin_handle();
        let mut buf = [0u8; 128];
        ids.iter()
            .filter_map(|&id| {
                let cid = ClapId::from_raw(id)?;
                let v = ext.get_value(&handle, cid)?;
                let text = ext
                    .value_to_text(&handle, cid, v, &mut buf)
                    .map(|b| String::from_utf8_lossy(b).trim().to_owned())
                    .unwrap_or_default();
                Some((id, v, text))
            })
            .collect()
    }

    /// プラグインの状態を保存する(不透明なバイト列)。
    pub fn save_state(&mut self) -> Result<Vec<u8>, ClapError> {
        let ext = self
            .instance
            .access_shared_handler(|h| h.state.get().copied().flatten())
            .ok_or_else(|| ClapError::State("状態の保存に対応していないプラグインです".into()))?;
        let mut out = Vec::new();
        ext.save(&self.instance.plugin_handle(), &mut out)
            .map_err(|e| ClapError::State(e.to_string()))?;
        self.instance.access_handler(|h| h.dirty.set(false));
        Ok(out)
    }

    /// 保存しておいた状態を戻す。
    pub fn load_state(&mut self, bytes: &[u8]) -> Result<(), ClapError> {
        let ext = self
            .instance
            .access_shared_handler(|h| h.state.get().copied().flatten())
            .ok_or_else(|| ClapError::State("状態の復元に対応していないプラグインです".into()))?;
        let mut reader = std::io::Cursor::new(bytes);
        ext.load(&self.instance.plugin_handle(), &mut reader)
            .map_err(|e| ClapError::State(e.to_string()))?;
        self.instance.access_handler(|h| h.dirty.set(false));
        Ok(())
    }

    /// プリセットを読み込めるプラグインか(CLAP の preset-load 拡張)。
    pub fn can_load_presets(&self) -> bool {
        self.instance
            .access_shared_handler(|h| h.preset_load.get().copied().flatten())
            .is_some()
    }

    /// プリセットを読み込む([`crate::list_presets`] が返した在りかと load_key)。
    pub fn load_preset(
        &mut self,
        location: &crate::PresetLocation,
        load_key: Option<&str>,
    ) -> Result<(), ClapError> {
        use clack_extensions::preset_discovery::preset_data::Location;
        let ext = self
            .instance
            .access_shared_handler(|h| h.preset_load.get().copied().flatten())
            .ok_or_else(|| {
                ClapError::State("プリセットの読み込みに対応していないプラグインです".into())
            })?;
        let c_path = match location {
            crate::PresetLocation::File(p) => Some(
                std::ffi::CString::new(p.to_string_lossy().as_bytes())
                    .map_err(|e| ClapError::State(e.to_string()))?,
            ),
            crate::PresetLocation::Plugin => None,
        };
        let loc = match &c_path {
            Some(c) => Location::File { path: c },
            None => Location::Plugin,
        };
        let c_key = load_key
            .filter(|k| !k.is_empty())
            .map(std::ffi::CString::new)
            .transpose()
            .map_err(|e| ClapError::State(e.to_string()))?;
        self.instance
            .access_handler(|h| *h.preset_result.borrow_mut() = None);
        ext.load_from_location(&self.instance.plugin_handle(), loc, c_key.as_deref())
            .map_err(|_| ClapError::State(format!("プリセットを読み込めません: {location:?}")))?;
        // プラグインが失敗を知らせてきていればエラー
        match self
            .instance
            .access_handler(|h| h.preset_result.borrow_mut().take())
        {
            Some(Err(msg)) => Err(ClapError::State(msg)),
            _ => Ok(()),
        }
    }

    /// プラグインから「状態が変わった」と知らされていたら true(読むと戻る)。
    /// プラグインが再起動を頼んだか(処理の遅延が変わったときなど。読むと消える)。
    /// 頼まれたらオーディオスレッドから処理窓口を取り戻し、止めて起動し直す(遅延は起動時に読み直す)
    pub fn take_restart_requested(&self) -> bool {
        self.instance
            .access_shared_handler(|h| h.restart_requested.swap(false, Ordering::AcqRel))
    }

    pub fn take_dirty(&mut self) -> bool {
        self.instance.access_handler(|h| h.dirty.replace(false))
    }

    pub fn has_gui(&self) -> bool {
        self.instance
            .access_shared_handler(|h| h.gui.get().copied().flatten())
            .is_some()
    }

    pub fn is_gui_open(&self) -> bool {
        self.gui_open
    }

    /// プラグインの画面を開く(開いていれば前面に出す)。
    pub fn open_gui(&mut self, title: &str) -> Result<(), ClapError> {
        #[cfg(any(windows, target_os = "linux"))]
        if let Some(w) = &self.window {
            w.show();
            return Ok(());
        }
        if self.gui_open {
            return Ok(());
        }
        let gui = self
            .instance
            .access_shared_handler(|h| h.gui.get().copied().flatten())
            .ok_or_else(|| ClapError::Gui("このプラグインには画面がありません".into()))?;
        self.instance
            .access_shared_handler(|h| h.gui_closed.store(false, Ordering::Release));
        self.open_gui_platform(gui, title)?;
        self.gui_open = true;
        Ok(())
    }

    #[cfg(windows)]
    fn open_gui_platform(
        &mut self,
        gui: clack_extensions::gui::PluginGui,
        title: &str,
    ) -> Result<(), ClapError> {
        use clack_extensions::gui::{GuiApiType, GuiConfiguration, Window};
        let handle = self.instance.plugin_handle();
        let embedded = GuiConfiguration {
            api_type: GuiApiType::WIN32,
            is_floating: false,
        };
        if gui.is_api_supported(&handle, embedded) {
            gui.create(&handle, embedded)
                .map_err(|e| ClapError::Gui(format!("{e:?}")))?;
            let size = gui
                .get_size(&handle)
                .unwrap_or(clack_extensions::gui::GuiSize {
                    width: 800,
                    height: 500,
                });
            let resizable = gui.can_resize(&handle);
            let window = crate::window::HostWindow::new(title, size.width, size.height, resizable)
                .map_err(ClapError::Gui)?;
            // SAFETY: ウィンドウは画面を破棄する(close_gui)まで生かしておく
            let set = unsafe {
                gui.set_parent(
                    &handle,
                    Window::from_generic_ptr(GuiApiType::WIN32, window.hwnd()),
                )
            };
            if let Err(e) = set {
                gui.destroy(&handle);
                return Err(ClapError::Gui(format!("{e:?}")));
            }
            let _ = gui.show(&handle);
            window.show();
            self.window = Some(window);
            return Ok(());
        }
        let floating = GuiConfiguration {
            api_type: GuiApiType::WIN32,
            is_floating: true,
        };
        if gui.is_api_supported(&handle, floating) {
            gui.create(&handle, floating)
                .map_err(|e| ClapError::Gui(format!("{e:?}")))?;
            if let Ok(t) = std::ffi::CString::new(title) {
                gui.suggest_title(&handle, &t);
            }
            gui.show(&handle)
                .map_err(|e| ClapError::Gui(format!("{e:?}")))?;
            return Ok(());
        }
        Err(ClapError::Gui(
            "Windows の画面に対応していないプラグインです".into(),
        ))
    }

    #[cfg(target_os = "linux")]
    fn open_gui_platform(
        &mut self,
        gui: clack_extensions::gui::PluginGui,
        title: &str,
    ) -> Result<(), ClapError> {
        use clack_extensions::gui::{GuiApiType, GuiConfiguration, Window};
        let handle = self.instance.plugin_handle();
        let embedded = GuiConfiguration {
            api_type: GuiApiType::X11,
            is_floating: false,
        };
        if gui.is_api_supported(&handle, embedded) {
            gui.create(&handle, embedded)
                .map_err(|e| ClapError::Gui(format!("{e:?}")))?;
            let size = gui
                .get_size(&handle)
                .unwrap_or(clack_extensions::gui::GuiSize {
                    width: 800,
                    height: 500,
                });
            let resizable = gui.can_resize(&handle);
            let window =
                match crate::window_x11::HostWindow::new(title, size.width, size.height, resizable)
                {
                    Ok(w) => w,
                    Err(e) => {
                        gui.destroy(&handle);
                        return Err(ClapError::Gui(e));
                    }
                };
            // SAFETY: ウィンドウは画面を破棄する(close_gui)まで生かしておく
            let set = unsafe { gui.set_parent(&handle, Window::from_x11_handle(window.id())) };
            if let Err(e) = set {
                gui.destroy(&handle);
                return Err(ClapError::Gui(format!("{e:?}")));
            }
            let _ = gui.show(&handle);
            window.show();
            self.window = Some(window);
            return Ok(());
        }
        let floating = GuiConfiguration {
            api_type: GuiApiType::X11,
            is_floating: true,
        };
        if gui.is_api_supported(&handle, floating) {
            gui.create(&handle, floating)
                .map_err(|e| ClapError::Gui(format!("{e:?}")))?;
            if let Ok(t) = std::ffi::CString::new(title) {
                gui.suggest_title(&handle, &t);
            }
            gui.show(&handle)
                .map_err(|e| ClapError::Gui(format!("{e:?}")))?;
            return Ok(());
        }
        Err(ClapError::Gui(
            "X11 の画面に対応していないプラグインです".into(),
        ))
    }

    #[cfg(not(any(windows, target_os = "linux")))]
    fn open_gui_platform(
        &mut self,
        _gui: clack_extensions::gui::PluginGui,
        _title: &str,
    ) -> Result<(), ClapError> {
        Err(ClapError::Gui(
            "この OS ではまだプラグインの画面を開けません(Windows と Linux のみ対応)".into(),
        ))
    }

    /// テスト用: 埋め込んだ画面の中身を (幅, 高さ, RGB) で読む(Linux のみ)
    #[cfg(target_os = "linux")]
    #[doc(hidden)]
    pub fn capture_gui_for_test(&self) -> Option<(u32, u32, Vec<u8>)> {
        self.window.as_ref().and_then(|w| w.capture_rgb())
    }

    /// プラグインの画面を閉じる。
    pub fn close_gui(&mut self) {
        if !self.gui_open {
            return;
        }
        if let Some(gui) = self
            .instance
            .access_shared_handler(|h| h.gui.get().copied().flatten())
        {
            gui.destroy(&self.instance.plugin_handle());
        }
        #[cfg(any(windows, target_os = "linux"))]
        {
            self.window = None;
        }
        self.gui_open = false;
    }

    /// 画面まわりの定期処理(大きさの要求・閉じる操作)。メインスレッドでこまめに呼ぶ。
    pub fn gui_tick(&mut self) -> GuiEvent {
        if !self.gui_open {
            return GuiEvent::None;
        }
        let closed_by_plugin = self
            .instance
            .access_shared_handler(|h| h.gui_closed.swap(false, Ordering::AcqRel));
        #[cfg(windows)]
        let closed_by_user = self
            .window
            .as_ref()
            .is_some_and(|w| w.take_close_requested());
        #[cfg(target_os = "linux")]
        let closed_by_user = self.window.as_mut().is_some_and(|w| {
            w.pump();
            w.take_close_requested()
        });
        #[cfg(not(any(windows, target_os = "linux")))]
        let closed_by_user = false;
        if closed_by_plugin || closed_by_user {
            self.close_gui();
            return GuiEvent::Closed;
        }
        let requested = self
            .instance
            .access_shared_handler(|h| h.requested_size.swap(0, Ordering::AcqRel));
        #[cfg(any(windows, target_os = "linux"))]
        {
            if requested != 0 {
                if let Some(w) = self.window.as_mut() {
                    w.set_client_size((requested >> 32) as u32, (requested & 0xFFFF_FFFF) as u32);
                }
            }
            // 利用者がウィンドウの大きさを変えたらプラグインに伝える
            let resized = self.window.as_mut().and_then(|w| w.take_resized());
            if let Some((width, height)) = resized {
                if let Some(gui) = self
                    .instance
                    .access_shared_handler(|h| h.gui.get().copied().flatten())
                {
                    let handle = self.instance.plugin_handle();
                    if gui.can_resize(&handle) {
                        let size = clack_extensions::gui::GuiSize { width, height };
                        let size = gui.adjust_size(&handle, size).unwrap_or(size);
                        let _ = gui.set_size(&handle, size);
                    }
                }
            }
        }
        #[cfg(not(any(windows, target_os = "linux")))]
        let _ = requested;
        GuiEvent::None
    }

    /// メインスレッドでの定期処理(プラグインが頼んだコールバック・タイマー・fd の見張りを呼ぶ)。
    pub fn poll(&mut self) {
        let requested = self
            .instance
            .access_shared_handler(|h| h.callback_requested.swap(false, Ordering::AcqRel));
        if requested {
            self.instance.call_on_main_thread_callback();
        }
        self.run_timers();
        #[cfg(unix)]
        self.run_fds();
        // 遅れが変わったと知らせてきたら、鳴らしたまま補正に反映する(尋ねてよいのは起動中だけ)
        if self.is_active() && self.instance.access_handler(|h| h.latency_changed.get()) {
            self.read_latency();
        }
    }

    /// 時刻の来たタイマーを呼ぶ(遅れたら次は今から 1 周期後)
    fn run_timers(&mut self) {
        let now = std::time::Instant::now();
        let mut due = [clack_extensions::timer::TimerId(0); 32];
        let n = self.instance.access_handler(|h| {
            let mut n = 0;
            for t in h.timers.borrow_mut().iter_mut() {
                if t.due <= now && n < due.len() {
                    due[n] = t.id;
                    n += 1;
                    t.due = (t.due + t.period).max(now);
                }
            }
            n
        });
        if n == 0 {
            return;
        }
        let Some(ext) = self
            .instance
            .access_shared_handler(|h| h.timer.get().copied().flatten())
        else {
            return;
        };
        let handle = self.instance.plugin_handle();
        for id in &due[..n] {
            ext.on_timer(&handle, *id);
        }
    }

    /// 見張りを頼まれた fd に起きたことを知らせる(待たずに調べるだけ)
    #[cfg(unix)]
    fn run_fds(&mut self) {
        use clack_extensions::posix_fd::FdFlags;
        let fds = self.instance.access_handler(|h| h.fds.borrow().clone());
        if fds.is_empty() {
            return;
        }
        let Some(ext) = self
            .instance
            .access_shared_handler(|h| h.posix_fd.get().copied().flatten())
        else {
            return;
        };
        let mut polls: Vec<libc::pollfd> = fds
            .iter()
            .map(|(fd, f)| libc::pollfd {
                fd: *fd,
                events: (if f.contains(FdFlags::READ) {
                    libc::POLLIN
                } else {
                    0
                }) | (if f.contains(FdFlags::WRITE) {
                    libc::POLLOUT
                } else {
                    0
                }),
                revents: 0,
            })
            .collect();
        // SAFETY: polls は生きている配列で、長さを正しく渡す
        let ready = unsafe { libc::poll(polls.as_mut_ptr(), polls.len() as libc::nfds_t, 0) };
        if ready <= 0 {
            return;
        }
        let handle = self.instance.plugin_handle();
        for p in &polls {
            let mut flags = FdFlags::empty();
            if p.revents & libc::POLLIN != 0 {
                flags |= FdFlags::READ;
            }
            if p.revents & libc::POLLOUT != 0 {
                flags |= FdFlags::WRITE;
            }
            if p.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
                flags |= FdFlags::ERROR;
            }
            if !flags.is_empty() {
                ext.on_fd(&handle, p.fd, flags);
            }
        }
    }
}

impl Drop for ClapImpl {
    fn drop(&mut self) {
        // 画面はインスタンスより先に片付ける
        self.close_gui();
    }
}

/// オーディオスレッド側の処理窓口。
pub struct ClapProcImpl {
    processor: Option<PluginAudioProcessor<GlauxHost>>,
    in_ports: AudioPorts,
    out_ports: AudioPorts,
    /// [ポート][チャンネル][フレーム](起動時に確保)
    in_bufs: Vec<Vec<Vec<f32>>>,
    out_bufs: Vec<Vec<Vec<f32>>>,
    /// メイン入力のポート(エフェクト)。入力の無いプラグイン(音源)は None
    main_in: Option<usize>,
    /// 外部サイドチェインの入力のポート(無ければ None)
    side_in: Option<usize>,
    main_out: usize,
    dialect: Option<NoteDialect>,
    /// MIDI メッセージを受けるか(ペダル・ピッチベンド)
    midi_ok: bool,
    events: EventBuffer,
    steady: u64,
    /// 曲の進み具合(テンポ・拍子・位置)。ブロックの頭でエンジンが渡す。None なら渡さない
    transport: Option<HostTransport>,
    /// プラグインが申告した処理の遅延(サンプル)。変わったらメインスレッドが置き直す
    latency: Arc<AtomicU32>,
    /// 非破壊の変調を受けるパラメータ / 1 音ごとの変調も受けるパラメータ(昇順)
    modulatable: Vec<u32>,
    per_note: Vec<u32>,
    /// パラメータの範囲(ID の順)。範囲の外の値は CLAP の決まりで送れないので、端の値にする
    ranges: Vec<(u32, f64, f64)>,
    /// 処理に失敗した(以後は無音を返す)
    failed: bool,
    /// プラグインが「眠ってよい」と返した。入力が無音でイベントも無い間は process を呼ばない(CPU の節約)
    sleeping: bool,
}

/// プラグインへ渡す曲の進み具合(CLAP のトランスポート)。テンポ同期する LFO・アルペジエーター・ディレイが合うように、
/// エンジンがブロックの頭の値を渡す(ブロックの中のチャンクは、ここから進めた値にする)
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HostTransport {
    pub playing: bool,
    /// BPM
    pub tempo: f64,
    /// 曲の頭からの位置(4 分音符 = 1 拍)
    pub beats: f64,
    /// 曲の頭からの位置(秒)
    pub seconds: f64,
    pub numerator: u16,
    pub denominator: u16,
    /// 今の小節の頭(4 分音符の拍)と小節の番号(0 始まり)
    pub bar_start: f64,
    pub bar_number: i32,
    /// ループ区間(4 分音符の拍と秒)。None ならループなし
    pub loop_beats: Option<(f64, f64)>,
    pub loop_seconds: Option<(f64, f64)>,
    pub sample_rate: f64,
}

impl HostTransport {
    /// `offset` サンプル先の値(再生中だけ進める。テンポはブロックの中では一定とみなす)
    fn advanced(&self, offset: usize) -> HostTransport {
        if !self.playing || offset == 0 {
            return *self;
        }
        let secs = offset as f64 / self.sample_rate.max(1.0);
        HostTransport {
            beats: self.beats + secs * self.tempo / 60.0,
            seconds: self.seconds + secs,
            ..*self
        }
    }

    fn to_event(self) -> TransportEvent {
        use clack_host::utils::FixedPoint;
        let mut flags = TransportFlags::HAS_TEMPO
            | TransportFlags::HAS_BEATS_TIMELINE
            | TransportFlags::HAS_SECONDS_TIMELINE
            | TransportFlags::HAS_TIME_SIGNATURE;
        if self.playing {
            flags |= TransportFlags::IS_PLAYING;
        }
        let (ls, le) = self.loop_beats.unwrap_or((0.0, 0.0));
        let (lss, les) = self.loop_seconds.unwrap_or((0.0, 0.0));
        if self.loop_beats.is_some() {
            flags |= TransportFlags::IS_LOOP_ACTIVE;
        }
        TransportEvent {
            header: EventHeader::new_core(0, EventFlags::empty()),
            flags,
            song_pos_beats: FixedPoint::from_float(self.beats),
            song_pos_seconds: FixedPoint::from_float(self.seconds),
            tempo: self.tempo,
            tempo_inc: 0.0,
            loop_start_beats: FixedPoint::from_float(ls),
            loop_end_beats: FixedPoint::from_float(le),
            loop_start_seconds: FixedPoint::from_float(lss),
            loop_end_seconds: FixedPoint::from_float(les),
            bar_start: FixedPoint::from_float(self.bar_start),
            bar_number: self.bar_number,
            time_signature_numerator: self.numerator,
            time_signature_denominator: self.denominator,
        }
    }
}

impl ClapProcImpl {
    /// 次の process で渡す曲の進み具合(ブロックの頭の値)。None で渡さない
    pub fn set_transport(&mut self, t: Option<HostTransport>) {
        self.transport = t;
    }

    /// `frames` フレームぶん処理する。`notes` は時刻順であること。
    /// 結果はメイン出力の左右([`output`](Self::output))。
    pub fn process(&mut self, frames: usize, notes: &[NoteMsg]) {
        crate::host::mark_audio_thread();
        let mut done = 0;
        let mut next_note = 0;
        while done < frames {
            let n = (frames - done).min(MAX_FRAMES);
            // このチャンクに入るノートを相対時刻に直して積む
            self.events.clear();
            let mut pushed = 0;
            while next_note < notes.len() && (notes[next_note].time() as usize) < done + n {
                if pushed < MAX_EVENTS {
                    self.push_note(notes[next_note], done as u32);
                    pushed += 1;
                }
                next_note += 1;
            }
            self.process_chunk(n, done);
            done += n;
        }
    }

    fn push_note(&mut self, msg: NoteMsg, base: u32) {
        let t = msg.time().saturating_sub(base);
        // パラメータはノート入力の無いプラグイン(エフェクト)にも送る
        if let NoteMsg::Param { id, value, .. } = msg {
            if let Some(cid) = ClapId::from_raw(id) {
                let value = match self.ranges.binary_search_by_key(&id, |r| r.0) {
                    Ok(i) => value.max(self.ranges[i].1).min(self.ranges[i].2),
                    Err(_) => value,
                };
                self.events
                    .push(&ParamValueEvent::new(t, cid, Pckn::match_all(), value));
            }
            return;
        }
        if let NoteMsg::ParamMod {
            id, amount, note, ..
        } = msg
        {
            let Some(cid) = ClapId::from_raw(id) else {
                return;
            };
            let pckn = match note {
                Some((key, note_id)) if self.can_modulate_per_note(id) => {
                    Pckn::new(0u16, 0u16, key as u16, Match::Specific(note_id))
                }
                Some(_) => return,
                None => Pckn::match_all(),
            };
            if self.can_modulate(id) {
                self.events.push(&ParamModEvent::new(t, cid, pckn, amount));
            }
            return;
        }
        if let NoteMsg::Midi { data, .. } = msg {
            if self.midi_ok {
                self.events.push(&MidiEvent::new(t, 0, data));
            }
            return;
        }
        let Some(dialect) = self.dialect else {
            return;
        };
        let nid = |id: Option<u32>| -> Match<u32> { id.map_or(Match::All, Match::Specific) };
        match (dialect, msg) {
            (
                NoteDialect::Clap,
                NoteMsg::On {
                    key,
                    velocity,
                    note_id,
                    ..
                },
            ) => self.events.push(&NoteOnEvent::new(
                t,
                Pckn::new(0u16, 0u16, key as u16, nid(note_id)),
                velocity as f64,
            )),
            (NoteDialect::Clap, NoteMsg::Off { key, .. }) => self.events.push(&NoteOffEvent::new(
                t,
                Pckn::new(0u16, 0u16, key as u16, Match::All),
                0.0,
            )),
            (NoteDialect::Clap, NoteMsg::Choke { key, .. }) => self.events.push(
                &NoteChokeEvent::new(t, Pckn::new(0u16, 0u16, key as u16, Match::All)),
            ),
            (NoteDialect::Clap, NoteMsg::AllOff { .. }) => self.events.push(&NoteOffEvent::new(
                t,
                Pckn::new(0u16, Match::All, Match::All, Match::All),
                0.0,
            )),
            (
                NoteDialect::Clap,
                NoteMsg::Tuning {
                    key,
                    note_id,
                    semitones,
                    ..
                },
            ) => self.events.push(&NoteExpressionEvent::new(
                t,
                Pckn::new(0u16, 0u16, key as u16, note_id),
                NoteExpressionType::Tuning,
                semitones,
            )),
            (
                NoteDialect::Clap,
                NoteMsg::Volume {
                    key, note_id, gain, ..
                },
            ) => self.events.push(&NoteExpressionEvent::new(
                t,
                Pckn::new(0u16, 0u16, key as u16, note_id),
                NoteExpressionType::Volume,
                gain,
            )),
            (
                NoteDialect::Clap,
                NoteMsg::Brightness {
                    key,
                    note_id,
                    value,
                    ..
                },
            ) => self.events.push(&NoteExpressionEvent::new(
                t,
                Pckn::new(0u16, 0u16, key as u16, note_id),
                NoteExpressionType::Brightness,
                value,
            )),
            (
                NoteDialect::Clap,
                NoteMsg::Pressure {
                    key,
                    note_id,
                    value,
                    ..
                },
            ) => self.events.push(&NoteExpressionEvent::new(
                t,
                Pckn::new(0u16, 0u16, key as u16, note_id),
                NoteExpressionType::Pressure,
                value,
            )),
            (_, NoteMsg::On { key, velocity, .. }) => {
                let v = (velocity * 127.0).round().clamp(1.0, 127.0) as u8;
                self.events
                    .push(&MidiEvent::new(t, 0, [0x90, key & 0x7F, v]))
            }
            (_, NoteMsg::Off { key, .. }) => {
                self.events
                    .push(&MidiEvent::new(t, 0, [0x80, key & 0x7F, 0]))
            }
            (_, NoteMsg::AllOff { .. }) => self.events.push(&MidiEvent::new(t, 0, [0xB0, 123, 0])),
            // MIDI だけのプラグインには 1 音ごとの音程は送れない
            _ => {}
        }
    }

    fn process_chunk(&mut self, n: usize, offset: usize) {
        if self.failed {
            self.clear_outputs(n);
            return;
        }
        // 入力のチャンネルごとに「一定の値か」(無音など)。プラグインへ知らせると処理を省ける(constant_mask)
        let constant = |ch: &[f32]| ch.iter().all(|v| *v == ch[0]);
        let input_silent = self
            .in_bufs
            .iter()
            .all(|port| port.iter().all(|ch| ch[..n].iter().all(|v| *v == 0.0)));
        if self.sleeping {
            if self.events.is_empty() && input_silent {
                self.clear_outputs(n);
                self.steady += n as u64;
                return;
            }
            self.sleeping = false;
        }
        let Some(proc) = self.processor.as_mut() else {
            self.clear_outputs(n);
            return;
        };
        let started = match proc.ensure_processing_started() {
            Ok(p) => p,
            Err(_) => {
                self.failed = true;
                self.clear_outputs(n);
                return;
            }
        };
        let inputs = self
            .in_ports
            .with_input_buffers(self.in_bufs.iter_mut().map(|port| AudioPortBuffer {
                latency: Default::default(),
                channels: AudioPortBufferType::f32_input_only(port.iter_mut().map(|ch| {
                    let is_constant = constant(&ch[..n]);
                    InputChannel {
                        buffer: &mut ch[..n],
                        is_constant,
                    }
                })),
            }));
        let mut outputs = self
            .out_ports
            .with_output_buffers(self.out_bufs.iter_mut().map(|port| AudioPortBuffer {
                latency: Default::default(),
                channels: AudioPortBufferType::f32_output_only(
                    port.iter_mut().map(|ch| &mut ch[..n]),
                ),
            }));
        let transport = self.transport.map(|t| t.advanced(offset).to_event());
        let result = started.process(
            &inputs,
            &mut outputs,
            &self.events.as_input(),
            &mut OutputEvents::void(),
            Some(self.steady),
            transport.as_ref(),
        );
        self.steady += n as u64;
        match result {
            Err(_) => {
                self.failed = true;
                self.clear_outputs(n);
            }
            Ok(ProcessStatus::Sleep) => self.sleeping = input_silent,
            Ok(ProcessStatus::ContinueIfNotQuiet) => {
                let quiet = self
                    .out_bufs
                    .iter()
                    .all(|port| port.iter().all(|ch| ch[..n].iter().all(|v| v.abs() < 1e-7)));
                self.sleeping = input_silent && quiet;
            }
            Ok(_) => {}
        }
    }

    fn clear_outputs(&mut self, n: usize) {
        for port in self.out_bufs.iter_mut() {
            for ch in port.iter_mut() {
                ch[..n].fill(0.0);
            }
        }
    }

    /// 直前の `process` のメイン出力(左, 右)。長さは `MAX_FRAMES`(先頭の処理した分が有効)。
    /// モノラル出力のプラグインは左右に同じものを返す。出力が無ければ None
    pub fn output(&self) -> Option<(&[f32], &[f32])> {
        let port = self.out_bufs.get(self.main_out)?;
        let l = port.first()?;
        let r = port.get(1).unwrap_or(l);
        Some((l, r))
    }

    /// 連続処理を止める(オーディオスレッドで呼ぶ。メインスレッドへ返す前に)。
    pub fn stop(&mut self) {
        crate::host::mark_audio_thread();
        if let Some(p) = self.processor.as_mut() {
            if p.is_started() {
                let _ = p.stop_processing();
            }
        }
    }

    /// メイン入力の左右(エフェクトに通す音をここに書いてから [`process`](Self::process) を呼ぶ)。
    /// 長さは `MAX_FRAMES`。モノラル入力のプラグインは左右に同じバッファを返せないので、右は None
    pub fn input_mut(&mut self) -> Option<(&mut [f32], Option<&mut [f32]>)> {
        let port = self.in_bufs.get_mut(self.main_in?)?;
        let (first, rest) = port.split_first_mut()?;
        Some((&mut first[..], rest.first_mut().map(|v| &mut v[..])))
    }

    /// 外部サイドチェインの入力の左右(キーにする音をここに書いてから [`process`](Self::process) を呼ぶ)。
    /// 使わないブロックは 0 で埋めること(前の音が残る)。モノラルの入力なら右は None、入力が無ければ全体が None
    pub fn sidechain_input_mut(&mut self) -> Option<(&mut [f32], Option<&mut [f32]>)> {
        let port = self.in_bufs.get_mut(self.side_in?)?;
        let (first, rest) = port.split_first_mut()?;
        Some((&mut first[..], rest.first_mut().map(|v| &mut v[..])))
    }

    /// 外部サイドチェインの入力があるか
    pub fn has_sidechain(&self) -> bool {
        self.side_in.is_some()
    }

    /// プラグインが申告した処理の遅延(サンプル。起動時に取得)。
    pub fn latency(&self) -> u32 {
        self.latency.load(Ordering::Acquire)
    }

    /// そのパラメータが非破壊の変調(ParamMod)を受けるか
    pub fn can_modulate(&self, id: u32) -> bool {
        self.modulatable.binary_search(&id).is_ok()
    }

    /// そのパラメータが 1 音ごと(ノートの ID)の変調を受けるか
    pub fn can_modulate_per_note(&self, id: u32) -> bool {
        self.per_note.binary_search(&id).is_ok()
    }

    /// テスト用: 遅延の申告を差し替える。
    #[doc(hidden)]
    pub fn set_latency_for_test(&mut self, samples: u32) {
        self.latency.store(samples, Ordering::Release);
    }

    /// これまでに処理したフレーム数(プラグインへ渡している時刻)。
    pub fn frames_processed(&self) -> u64 {
        self.steady
    }

    /// 入力(メインと外部サイドチェイン)を無音にする(入力を使わないブロックで古い音を渡さないように)。
    pub fn clear_input(&mut self, frames: usize) {
        for ch in self.in_bufs.iter_mut().flatten() {
            let n = frames.min(ch.len());
            ch[..n].fill(0.0);
        }
    }

    /// 音声の入力を受けるか(エフェクトか)。
    pub fn accepts_audio(&self) -> bool {
        self.main_in.is_some()
    }

    /// ノートを受け付けるか(音源か)。
    pub fn accepts_notes(&self) -> bool {
        self.dialect.is_some()
    }

    /// 処理に失敗して止まっているか。
    pub fn has_failed(&self) -> bool {
        self.failed
    }
}

// ClapProcImpl はオーディオスレッドへ渡して使う(同時に 2 つのスレッドから触らない)
const _: fn() = || {
    fn assert_send<T: Send>() {}
    assert_send::<ClapProcImpl>();
};
