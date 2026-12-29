//! 試験用の偽の VST3 エフェクト: 外部サイドチェイン(補助の入力バス)の音量で、メインの入力を沈める。
//! キーが無音なら入力をそのまま通す。[`DUCKER_ID`] を [`crate::ClapPlugin::new`] に渡しても使える
//! (プラグインを入れなくても、エンジンや MCP の試験で外部サイドチェインを確かめられる)。

use super::*;
use std::sync::Mutex;
use vst3::ComRef;

/// 偽のプラグインの ID(本物のクラス ID とは重ならない)
pub const DUCKER_ID: &str = "vst3:glaux-test-ducker";

/// 状態の中身が Vital と同じ形の、偽のプラグインの ID(音はそのまま通す)
pub const VITAL_ID: &str = "vst3:glaux-test-vital";

const R: Ordering = Ordering::Relaxed;
/// キーの大きさの覚えが 1 サンプルごとに減る割合(48kHz で約 20ms)
const DECAY: f32 = 0.999;

/// 一覧に出る形の情報
pub fn ducker_info() -> PluginInfo {
    PluginInfo {
        id: DUCKER_ID.to_owned(),
        name: "Glaux Test Ducker".to_owned(),
        vendor: "Glaux".to_owned(),
        version: "1".to_owned(),
        path: PathBuf::from("glaux-test-ducker"),
        features: vec!["audio-effect".to_owned()],
    }
}

/// [`VITAL_ID`] の、一覧に出る形の情報
pub fn vital_info() -> PluginInfo {
    PluginInfo {
        id: VITAL_ID.to_owned(),
        name: "Vital".to_owned(),
        path: PathBuf::from("glaux-test-vital"),
        ..ducker_info()
    }
}

/// 状態の中身が Vital と同じ形の偽のプラグインを作る
pub fn vital() -> Result<Vst3Plugin, ClapError> {
    let state = crate::testing_state::vital_state(&crate::testing_state::vital_json());
    assemble(&ComWrapper::new(Ducker {
        state: Some(Mutex::new(state)),
        ..Ducker::new(SpeakerArr::kStereo)
    }))
}

/// 補助のバスがステレオの偽のプラグインを作る
pub fn plugin() -> Result<Vst3Plugin, ClapError> {
    assemble(&ComWrapper::new(Ducker::new(SpeakerArr::kStereo)))
}

/// `d` をホストにつなぐ
pub fn assemble(d: &ComWrapper<Ducker>) -> Result<Vst3Plugin, ClapError> {
    crate::host::mark_main_thread();
    let missing = || err("試験用のプラグインを作れません");
    Ok(Vst3Plugin::assemble(
        None,
        [0; 16],
        Host::new(),
        d.to_com_ptr().ok_or_else(missing)?,
        d.to_com_ptr().ok_or_else(missing)?,
        None,
        false,
    ))
}

pub struct Ducker {
    /// 補助のバスの、今のチャンネルの並び
    side: AtomicU64,
    /// 補助のバスがあるか
    has_side: bool,
    /// 補助のバスを開く(並びを変える)のを断るか
    refuse_open: bool,
    /// 補助のバスを有効にされたか
    pub side_active: AtomicBool,
    /// 処理が呼ばれた回数と、最後に受け取った入力のバスの数・補助のバスの無音の印
    pub calls: AtomicUsize,
    pub inputs: AtomicUsize,
    pub side_flags: AtomicU64,
    /// キーの大きさ(f32 の bits)
    level: AtomicU32,
    /// 保存・復元する状態(無ければ、状態を持たないプラグイン)
    state: Option<Mutex<Vec<u8>>>,
}

impl Ducker {
    /// 補助のバスの既定の並びが `side` のもの
    pub fn new(side: SpeakerArrangement) -> Self {
        Ducker {
            side: AtomicU64::new(side),
            has_side: true,
            refuse_open: false,
            side_active: AtomicBool::new(false),
            calls: AtomicUsize::new(0),
            inputs: AtomicUsize::new(0),
            side_flags: AtomicU64::new(0),
            level: AtomicU32::new(0),
            state: None,
        }
    }

    /// 補助のバスの並びを変えさせないもの
    #[cfg(test)]
    pub fn locked(side: SpeakerArrangement) -> Self {
        Ducker {
            refuse_open: true,
            ..Self::new(side)
        }
    }

    /// 補助のバスの無いもの
    #[cfg(test)]
    pub fn without_side() -> Self {
        Ducker {
            has_side: false,
            ..Self::new(SpeakerArr::kStereo)
        }
    }
}

impl Class for Ducker {
    type Interfaces = (IComponent, IAudioProcessor);
}

impl IPluginBaseTrait for Ducker {
    unsafe fn initialize(&self, _: *mut FUnknown) -> tresult {
        kResultOk
    }
    unsafe fn terminate(&self) -> tresult {
        kResultOk
    }
}

impl IComponentTrait for Ducker {
    unsafe fn getControllerClassId(&self, _: *mut TUID) -> tresult {
        kResultFalse
    }
    unsafe fn setIoMode(&self, _: IoMode) -> tresult {
        kResultOk
    }
    unsafe fn getBusCount(&self, media: MediaType, dir: BusDirection) -> int32 {
        if media != MediaTypes_::kAudio as MediaType {
            0
        } else if dir == BusDirections_::kInput as BusDirection && self.has_side {
            2
        } else {
            1
        }
    }
    unsafe fn getBusInfo(
        &self,
        media: MediaType,
        dir: BusDirection,
        index: int32,
        bus: *mut BusInfo,
    ) -> tresult {
        if index < 0 || index >= self.getBusCount(media, dir) {
            return kResultFalse;
        }
        let b = &mut *bus;
        b.mediaType = media;
        b.direction = dir;
        b.channelCount = 2;
        b.busType = if index == 0 {
            BusTypes_::kMain
        } else {
            BusTypes_::kAux
        } as BusType;
        // 補助のバスは、多くのプラグインと同じく既定では無効
        b.flags = if index == 0 {
            BusInfo_::BusFlags_::kDefaultActive as uint32
        } else {
            0
        };
        kResultOk
    }
    unsafe fn getRoutingInfo(&self, _: *mut RoutingInfo, _: *mut RoutingInfo) -> tresult {
        kResultFalse
    }
    unsafe fn activateBus(
        &self,
        _: MediaType,
        dir: BusDirection,
        index: int32,
        on: TBool,
    ) -> tresult {
        if dir == BusDirections_::kInput as BusDirection && index == 1 {
            self.side_active.store(on != 0, R);
        }
        kResultOk
    }
    unsafe fn setActive(&self, _: TBool) -> tresult {
        kResultOk
    }
    unsafe fn setState(&self, s: *mut IBStream) -> tresult {
        let (Some(own), Some(s)) = (&self.state, ComRef::from_raw(s)) else {
            return kResultOk;
        };
        let (mut all, mut buf) = (Vec::new(), [0u8; 4096]);
        loop {
            let mut n = 0;
            s.read(buf.as_mut_ptr().cast(), buf.len() as int32, &mut n);
            if n <= 0 {
                break;
            }
            all.extend_from_slice(&buf[..n as usize]);
        }
        // 読めないものは、Vital と同じく黙って無視する
        if let Some(b) = crate::testing_state::accept(&all) {
            *own.lock().unwrap_or_else(|e| e.into_inner()) = b;
        }
        kResultOk
    }
    unsafe fn getState(&self, s: *mut IBStream) -> tresult {
        if let (Some(own), Some(s)) = (&self.state, ComRef::from_raw(s)) {
            let mut b = own.lock().unwrap_or_else(|e| e.into_inner()).clone();
            s.write(
                b.as_mut_ptr().cast(),
                b.len() as int32,
                std::ptr::null_mut(),
            );
        }
        kResultOk
    }
}

impl IAudioProcessorTrait for Ducker {
    unsafe fn setBusArrangements(
        &self,
        ins: *mut SpeakerArrangement,
        n_in: int32,
        _: *mut SpeakerArrangement,
        _: int32,
    ) -> tresult {
        if n_in == 2 {
            let side = *ins.add(1);
            if self.refuse_open && side != self.side.load(R) {
                return kResultFalse;
            }
            self.side.store(side, R);
        }
        kResultOk
    }
    unsafe fn getBusArrangement(
        &self,
        dir: BusDirection,
        index: int32,
        arr: *mut SpeakerArrangement,
    ) -> tresult {
        *arr = if dir == BusDirections_::kInput as BusDirection && index == 1 {
            self.side.load(R)
        } else {
            SpeakerArr::kStereo
        };
        kResultOk
    }
    unsafe fn canProcessSampleSize(&self, _: int32) -> tresult {
        kResultOk
    }
    unsafe fn getLatencySamples(&self) -> uint32 {
        0
    }
    unsafe fn setupProcessing(&self, _: *mut ProcessSetup) -> tresult {
        kResultOk
    }
    unsafe fn setProcessing(&self, _: TBool) -> tresult {
        kResultOk
    }
    unsafe fn getTailSamples(&self) -> uint32 {
        0
    }
    unsafe fn process(&self, data: *mut ProcessData) -> tresult {
        let d = &*data;
        self.calls.fetch_add(1, R);
        self.inputs.store(d.numInputs as usize, R);
        let main = (*d.inputs).__field0.channelBuffers32;
        let out = (*d.outputs).__field0.channelBuffers32;
        let side = (d.numInputs > 1 && self.side_active.load(R)).then(|| &*d.inputs.add(1));
        if let Some(s) = side {
            self.side_flags.store(s.silenceFlags as u64, R);
        }
        let mut level = f32::from_bits(self.level.load(R));
        for f in 0..d.numSamples as usize {
            let key = side.map_or(0.0f32, |s| {
                (0..s.numChannels as usize)
                    .map(|c| (*(*s.__field0.channelBuffers32.add(c)).add(f)).abs())
                    .fold(0.0, f32::max)
            });
            level = if level < 1e-6 { 0.0 } else { level * DECAY }.max(key);
            let gain = 1.0 / (1.0 + 20.0 * level);
            for c in 0..2 {
                *(*out.add(c)).add(f) = *(*main.add(c)).add(f) * gain;
            }
        }
        self.level.store(level.to_bits(), R);
        kResultOk
    }
}
