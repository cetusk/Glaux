//! 外から使うプラグインの型。中身は CLAP か VST3 のどちらかで、公開のメソッドはすべてそこへ振り分ける
//! (エンジン・MCP・アプリはどちらの形式かを意識しない)。VST3 のプラグイン ID は `vst3:<クラス ID の 16 進>`。
//!
//! - [`ClapPlugin`]: 生成・起動(activate)・状態の保存と復元・画面。`Send` ではないので、
//!   作ったスレッド(= プラグインのメインスレッド)から動かさないこと
//! - [`ClapProcessor`]: `activate` で得る音声処理の窓口。オーディオスレッドへ渡して `process` を呼ぶ。
//!   止めるときはメインスレッドへ戻して [`ClapPlugin::deactivate`] に渡す

use crate::plugin::{ClapImpl, ClapProcImpl};
use crate::vst3host::{Vst3Plugin, Vst3Processor};
use crate::{ClapError, GuiEvent, HostTransport, NoteMsg, ParamInfo};

/// VST3 のプラグイン ID の頭
pub const VST3_PREFIX: &str = "vst3:";

/// プラグイン ID が VST3 のものか
pub fn is_vst3_id(id: &str) -> bool {
    id.starts_with(VST3_PREFIX)
}

enum Inner {
    Clap(Box<ClapImpl>),
    Vst3(Box<Vst3Plugin>),
}

/// メインスレッド側のプラグイン(CLAP か VST3)。
pub struct ClapPlugin {
    pub id: String,
    /// 名前([`Self::from_info`] で作ったときだけ分かる。プリセットの持ち主を見分けるのに使う)
    name: String,
    inner: Inner,
}

enum ProcInner {
    Clap(Box<ClapProcImpl>),
    Vst3(Box<Vst3Processor>),
}

/// オーディオスレッド側の処理窓口(CLAP か VST3)。
pub struct ClapProcessor {
    inner: ProcInner,
}

macro_rules! each {
    ($self:ident, $p:ident => $e:expr) => {
        match &$self.inner {
            Inner::Clap($p) => $e,
            Inner::Vst3($p) => $e,
        }
    };
    (mut $self:ident, $p:ident => $e:expr) => {
        match &mut $self.inner {
            Inner::Clap($p) => $e,
            Inner::Vst3($p) => $e,
        }
    };
}

macro_rules! each_proc {
    ($self:ident, $p:ident => $e:expr) => {
        match &$self.inner {
            ProcInner::Clap($p) => $e,
            ProcInner::Vst3($p) => $e,
        }
    };
    (mut $self:ident, $p:ident => $e:expr) => {
        match &mut $self.inner {
            ProcInner::Clap($p) => $e,
            ProcInner::Vst3($p) => $e,
        }
    };
}

impl ClapPlugin {
    /// `path`(`.clap` か `.vst3`)から `id` のプラグインを作る。呼んだスレッドをメインスレッドとして扱う。
    pub fn new(path: &std::path::Path, id: &str) -> Result<Self, ClapError> {
        #[cfg(any(test, feature = "test-support"))]
        {
            use crate::vst3host::{ducker, fake_synth};
            let fake = match id {
                ducker::DUCKER_ID => Some(ducker::plugin()?),
                ducker::VITAL_ID => Some(ducker::vital()?),
                fake_synth::GENTLE_ID | fake_synth::STEEP_ID => Some(fake_synth::plugin(id)?),
                _ => None,
            };
            if let Some(p) = fake {
                return Ok(ClapPlugin {
                    id: id.to_owned(),
                    name: String::new(),
                    inner: Inner::Vst3(Box::new(p)),
                });
            }
        }
        let inner = if is_vst3_id(id) {
            Inner::Vst3(Box::new(Vst3Plugin::new(path, id)?))
        } else {
            Inner::Clap(Box::new(ClapImpl::new(path, id)?))
        };
        Ok(ClapPlugin {
            id: id.to_owned(),
            name: String::new(),
            inner,
        })
    }

    /// 一覧の情報から作る([`Self::new`] に、名前を添えたもの)
    pub fn from_info(info: &crate::PluginInfo) -> Result<Self, ClapError> {
        let mut p = Self::new(&info.path, &info.id)?;
        p.name.clone_from(&info.name);
        Ok(p)
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// テスト用: 組み立てた VST3 のプラグインを、公開の窓口で使う
    #[cfg(test)]
    pub(crate) fn of_vst3_for_test(p: Vst3Plugin) -> Self {
        ClapPlugin {
            id: format!("{VST3_PREFIX}test"),
            name: String::new(),
            inner: Inner::Vst3(Box::new(p)),
        }
    }

    /// VST3 のプラグインか
    pub fn is_vst3(&self) -> bool {
        matches!(self.inner, Inner::Vst3(_))
    }

    pub fn activate(&mut self, sample_rate: f64) -> Result<ClapProcessor, ClapError> {
        let inner = match &mut self.inner {
            Inner::Clap(p) => ProcInner::Clap(Box::new(p.activate(sample_rate)?)),
            Inner::Vst3(p) => ProcInner::Vst3(Box::new(p.activate(sample_rate)?)),
        };
        Ok(ClapProcessor { inner })
    }

    /// オーディオスレッドから戻ってきた処理窓口を受け取って止める。
    pub fn deactivate(&mut self, processor: ClapProcessor) {
        match (&mut self.inner, processor.inner) {
            (Inner::Clap(p), ProcInner::Clap(q)) => p.deactivate(*q),
            (Inner::Vst3(p), ProcInner::Vst3(q)) => p.deactivate(*q),
            // 形式の違う窓口は来ない(来たらそのまま捨てる)
            _ => {}
        }
    }

    pub fn is_active(&self) -> bool {
        each!(self, p => p.is_active())
    }

    /// 外部サイドチェインの入力(別のトラックの音をキーとして受ける補助の入力)があるか
    pub fn has_sidechain(&mut self) -> bool {
        each!(mut self, p => p.has_sidechain())
    }

    pub fn param_infos(&mut self) -> Vec<ParamInfo> {
        each!(mut self, p => p.param_infos())
    }

    pub fn param_values(&mut self, ids: &[u32]) -> Vec<(u32, f64, String)> {
        each!(mut self, p => p.param_values(ids))
    }

    /// つまみ `id` を `value` にしたときの、プラグインの画面での表示(例 `200 Hz`)。値そのものは変えない。
    /// 答えないプラグインなら None
    pub fn param_value_text(&mut self, id: u32, value: f64) -> Option<String> {
        each!(mut self, p => p.param_value_text(id, value))
    }

    /// 離散のつまみ(32 段まで)の選択肢: (値, 表示)。連続・段の多いつまみは空([`Self::param_scale_samples`] を使う)
    pub fn param_choices(&mut self, id: u32, info: &ParamInfo) -> Vec<(f64, String)> {
        info.choices_with(|v| self.param_value_text(id, v))
    }

    /// 連続・段の多いつまみの目盛り: 範囲の 0・25・50・75・100% の (値, 表示)
    pub fn param_scale_samples(&mut self, id: u32, info: &ParamInfo) -> Vec<(f64, String)> {
        info.scale_with(|v| self.param_value_text(id, v))
    }

    /// 表示(`Comb+`・`200 Hz`・`-6 dB` など)から値を求める。プラグイン自身に聞き、答えを表示に戻して確かめる。
    /// 答えない・合わないときは、離散なら選択肢から、連続なら表示の数の二分探索で探す。決められなければ None
    pub fn param_text_to_value(&mut self, id: u32, info: &ParamInfo, text: &str) -> Option<f64> {
        let native = each!(mut self, p => p.param_native_value(id, text));
        info.value_of_text(text, native, |v| self.param_value_text(id, v))
    }

    pub fn save_state(&mut self) -> Result<Vec<u8>, ClapError> {
        each!(mut self, p => p.save_state())
    }

    pub fn load_state(&mut self, bytes: &[u8]) -> Result<(), ClapError> {
        each!(mut self, p => p.load_state(bytes))
    }

    pub fn can_load_presets(&self) -> bool {
        match &self.inner {
            Inner::Clap(p) => p.can_load_presets(),
            Inner::Vst3(p) => p.can_load_presets(),
        }
    }

    pub fn load_preset_file(
        &mut self,
        path: &std::path::Path,
        load_key: Option<&str>,
    ) -> Result<(), ClapError> {
        self.load_preset(&crate::PresetLocation::File(path.to_owned()), load_key)
    }

    pub fn load_preset(
        &mut self,
        location: &crate::PresetLocation,
        load_key: Option<&str>,
    ) -> Result<(), ClapError> {
        let own = match location {
            crate::PresetLocation::File(p) => {
                crate::ext_presets::Format::of(p).map(|format| (p, format))
            }
            crate::PresetLocation::Plugin => None,
        };
        if let Some((path, format)) = own {
            crate::ext_presets::refuse_foreign(self, path, format)?;
            // 自分で読めるプラグイン(Surge XT)には、まず自分で読ませる
            if let Inner::Clap(p) = &mut self.inner {
                if p.can_load_presets() && p.load_preset(location, load_key).is_ok() {
                    return Ok(());
                }
            }
            return crate::ext_presets::load(self, path, format);
        }
        match &mut self.inner {
            Inner::Clap(p) => p.load_preset(location, load_key),
            Inner::Vst3(p) => p.load_preset(location),
        }
    }

    pub fn take_restart_requested(&self) -> bool {
        each!(self, p => p.take_restart_requested())
    }

    pub fn take_dirty(&mut self) -> bool {
        each!(mut self, p => p.take_dirty())
    }

    pub fn has_gui(&self) -> bool {
        each!(self, p => p.has_gui())
    }

    pub fn is_gui_open(&self) -> bool {
        each!(self, p => p.is_gui_open())
    }

    pub fn open_gui(&mut self, title: &str) -> Result<(), ClapError> {
        each!(mut self, p => p.open_gui(title))
    }

    /// テスト用: 埋め込んだ画面の中身を (幅, 高さ, RGB) で読む(Linux のみ)
    #[cfg(target_os = "linux")]
    #[doc(hidden)]
    pub fn capture_gui_for_test(&self) -> Option<(u32, u32, Vec<u8>)> {
        each!(self, p => p.capture_gui_for_test())
    }

    pub fn close_gui(&mut self) {
        each!(mut self, p => p.close_gui())
    }

    pub fn gui_tick(&mut self) -> GuiEvent {
        each!(mut self, p => p.gui_tick())
    }

    pub fn poll(&mut self) {
        each!(mut self, p => p.poll())
    }
}

impl ClapProcessor {
    pub fn set_transport(&mut self, t: Option<HostTransport>) {
        each_proc!(mut self, p => p.set_transport(t))
    }

    pub fn process(&mut self, frames: usize, notes: &[NoteMsg]) {
        each_proc!(mut self, p => p.process(frames, notes))
    }

    pub fn output(&self) -> Option<(&[f32], &[f32])> {
        each_proc!(self, p => p.output())
    }

    pub fn stop(&mut self) {
        each_proc!(mut self, p => p.stop())
    }

    pub fn input_mut(&mut self) -> Option<(&mut [f32], Option<&mut [f32]>)> {
        each_proc!(mut self, p => p.input_mut())
    }

    /// 外部サイドチェインの入力の左右(起動時に確保済み)。[`Self::process`] の前に、キーにする音か 0 を書く。
    /// 入力が無いプラグインは None、モノラルの入力は右が None
    pub fn sidechain_input_mut(&mut self) -> Option<(&mut [f32], Option<&mut [f32]>)> {
        each_proc!(mut self, p => p.sidechain_input_mut())
    }

    /// 外部サイドチェインの入力があるか
    pub fn has_sidechain(&self) -> bool {
        each_proc!(self, p => p.has_sidechain())
    }

    pub fn latency(&self) -> u32 {
        each_proc!(self, p => p.latency())
    }

    pub fn can_modulate(&self, id: u32) -> bool {
        each_proc!(self, p => p.can_modulate(id))
    }

    pub fn can_modulate_per_note(&self, id: u32) -> bool {
        each_proc!(self, p => p.can_modulate_per_note(id))
    }

    #[doc(hidden)]
    pub fn set_latency_for_test(&mut self, samples: u32) {
        each_proc!(mut self, p => p.set_latency_for_test(samples))
    }

    pub fn frames_processed(&self) -> u64 {
        each_proc!(self, p => p.frames_processed())
    }

    /// 入力(メインと外部サイドチェイン)を無音にする
    pub fn clear_input(&mut self, frames: usize) {
        each_proc!(mut self, p => p.clear_input(frames))
    }

    pub fn accepts_audio(&self) -> bool {
        each_proc!(self, p => p.accepts_audio())
    }

    pub fn accepts_notes(&self) -> bool {
        each_proc!(self, p => p.accepts_notes())
    }

    pub fn has_failed(&self) -> bool {
        each_proc!(self, p => p.has_failed())
    }
}

// ClapProcessor はオーディオスレッドへ渡して使う(同時に 2 つのスレッドから触らない)
const _: fn() = || {
    fn assert_send<T: Send>() {}
    assert_send::<ClapProcessor>();
};
