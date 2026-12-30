//! 試験用の偽の VST3 シンセ 2 種: 音の仕組みは同じで、つまみの名前と効き方の曲線だけが違う。
//! 「同じ指示で、プラグインが違っても同じだけ聞こえ方が変わる」ことを、プラグインを入れずに確かめるためのもの。
//!
//! - [`GENTLE_ID`]: つまみの効きが緩やか(カットオフは全体で 5 オクターブ)
//! - [`STEEP_ID`]: つまみの効きが急で曲がっている(カットオフは真ん中では動かず、上の方で急に開く)。
//!   切ってある 2 つ目のフィルタ・アンプのつまみ(動かしても音は変わらない)が、本物より先に並ぶ

use super::*;
use std::sync::Mutex;
use vst3::ComRef;

/// 効きの緩やかな偽のシンセの ID
pub const GENTLE_ID: &str = "vst3:glaux-test-synth-gentle";
/// 効きの急な偽のシンセの ID
pub const STEEP_ID: &str = "vst3:glaux-test-synth-steep";

const R: Ordering = Ordering::Relaxed;

/// つまみの働き
#[derive(Clone, Copy, PartialEq)]
enum Role {
    /// 切ってある機能のつまみ(音は変わらない)
    Dead,
    Cutoff,
    Drive,
    Attack,
    Release,
    Reverb,
    Detune,
}

/// つまみ: (ID, 名前, 既定値, 働き)
type Knob = (u32, &'static str, f64, Role);

const GENTLE: &[Knob] = &[
    (1, "Filter 1 Cutoff", 0.5, Role::Cutoff),
    (2, "Distortion Drive", 0.3, Role::Drive),
    (3, "Envelope 1 Attack", 0.25, Role::Attack),
    (4, "Envelope 1 Release", 0.25, Role::Release),
    (5, "Reverb Mix", 0.1, Role::Reverb),
    (6, "Osc 1 Unison Detune", 0.1, Role::Detune),
    (7, "Filter 2 Cutoff", 0.6, Role::Dead),
];

const STEEP: &[Knob] = &[
    (20, "Fil B Cutoff", 0.4, Role::Dead),
    (21, "Fil B Drive", 0.2, Role::Dead),
    (22, "Env2 Atk", 0.3, Role::Dead),
    (23, "Fil A Cutoff", 0.8, Role::Cutoff),
    (24, "Dist Drive", 0.4, Role::Drive),
    (25, "Env1 Atk", 0.6, Role::Attack),
    (26, "Env1 Rel", 0.6, Role::Release),
    (27, "Verb Wet", 0.25, Role::Reverb),
    (28, "A Uni Det", 0.3, Role::Detune),
];

fn info(id: &str, name: &str) -> PluginInfo {
    PluginInfo {
        id: id.to_owned(),
        name: name.to_owned(),
        vendor: "Glaux".to_owned(),
        version: "1".to_owned(),
        path: PathBuf::from(id.trim_start_matches("vst3:")),
        features: vec!["instrument".to_owned()],
    }
}

/// [`GENTLE_ID`] の、一覧に出る形の情報
pub fn gentle_info() -> PluginInfo {
    info(GENTLE_ID, "Glaux Test Gentle")
}

/// [`STEEP_ID`] の、一覧に出る形の情報
pub fn steep_info() -> PluginInfo {
    info(STEEP_ID, "Glaux Test Steep")
}

/// 偽のシンセを作る
pub fn plugin(id: &str) -> Result<Vst3Plugin, ClapError> {
    crate::host::mark_main_thread();
    let missing = || err("試験用のプラグインを作れません");
    let d = ComWrapper::new(Synth::new(id == STEEP_ID));
    Ok(Vst3Plugin::assemble(
        None,
        [0; 16],
        Host::new(),
        d.to_com_ptr().ok_or_else(missing)?,
        d.to_com_ptr().ok_or_else(missing)?,
        d.to_com_ptr(),
        false,
    ))
}

/// 残響のくし形フィルタの長さ(48kHz のサンプル。左右で変えて広げる)
const COMBS: [[usize; 4]; 2] = [[1557, 1617, 1491, 1422], [1580, 1640, 1514, 1445]];

struct Voice {
    freq: f32,
    held: bool,
    env: f32,
    phase: [f32; 2],
    lp: [f32; 2],
    combs: [[Vec<f32>; 4]; 2],
    at: usize,
}

struct Synth {
    steep: bool,
    knobs: &'static [Knob],
    values: Vec<AtomicU64>,
    rate: AtomicU32,
    voice: Mutex<Voice>,
}

impl Synth {
    fn new(steep: bool) -> Self {
        let knobs = if steep { STEEP } else { GENTLE };
        Synth {
            steep,
            knobs,
            values: knobs
                .iter()
                .map(|k| AtomicU64::new(k.2.to_bits()))
                .collect(),
            rate: AtomicU32::new(48_000f32.to_bits()),
            voice: Mutex::new(Voice {
                freq: 0.0,
                held: false,
                env: 0.0,
                phase: [0.0, 0.37],
                lp: [0.0; 2],
                combs: COMBS.map(|c| c.map(|n| vec![0.0; n])),
                at: 0,
            }),
        }
    }

    fn slot(&self, id: u32) -> Option<&AtomicU64> {
        let i = self.knobs.iter().position(|k| k.0 == id)?;
        self.values.get(i)
    }

    /// 働き `role` のつまみの値(0〜1)
    fn value(&self, role: Role) -> f32 {
        self.knobs
            .iter()
            .position(|k| k.3 == role)
            .map_or(0.0, |i| f64::from_bits(self.values[i].load(R)) as f32)
    }

    /// 働きの単位にした値: (カットオフ Hz, 歪みの倍率, 立ち上がり 秒, 余韻 秒, 残響の割合, ずれ セント)
    fn sound(&self) -> (f32, f32, f32, f32, f32, f32) {
        let v = |r| self.value(r);
        let (c, d, a, r, w, u) = (
            v(Role::Cutoff),
            v(Role::Drive),
            v(Role::Attack),
            v(Role::Release),
            v(Role::Reverb),
            v(Role::Detune),
        );
        if self.steep {
            (
                40.0 * 2f32.powf(9.5 * c * c * c),
                1.0 + 80.0 * d * d * d,
                0.001 * 2000f32.powf(a),
                0.002 * 2000f32.powf(r),
                0.8 * w * w,
                60.0 * u * u,
            )
        } else {
            (
                200.0 * 2f32.powf(5.0 * c),
                1.0 + 12.0 * d,
                0.002 + 0.4 * a,
                0.002 + 0.8 * r,
                0.5 * w,
                25.0 * u,
            )
        }
    }
}

impl Class for Synth {
    type Interfaces = (IComponent, IAudioProcessor, IEditController);
}

impl IPluginBaseTrait for Synth {
    unsafe fn initialize(&self, _: *mut FUnknown) -> tresult {
        kResultOk
    }
    unsafe fn terminate(&self) -> tresult {
        kResultOk
    }
}

impl IComponentTrait for Synth {
    unsafe fn getControllerClassId(&self, _: *mut TUID) -> tresult {
        kResultFalse
    }
    unsafe fn setIoMode(&self, _: IoMode) -> tresult {
        kResultOk
    }
    unsafe fn getBusCount(&self, media: MediaType, dir: BusDirection) -> int32 {
        // 音の出口と、ノートの入口が 1 つずつ
        let out = dir == BusDirections_::kOutput as BusDirection;
        (out == (media == MediaTypes_::kAudio as MediaType)) as int32
    }
    unsafe fn getBusInfo(
        &self,
        media: MediaType,
        dir: BusDirection,
        index: int32,
        bus: *mut BusInfo,
    ) -> tresult {
        if index != 0 || self.getBusCount(media, dir) == 0 {
            return kResultFalse;
        }
        let b = &mut *bus;
        b.mediaType = media;
        b.direction = dir;
        b.channelCount = 2;
        b.busType = BusTypes_::kMain as BusType;
        b.flags = BusInfo_::BusFlags_::kDefaultActive as uint32;
        kResultOk
    }
    unsafe fn getRoutingInfo(&self, _: *mut RoutingInfo, _: *mut RoutingInfo) -> tresult {
        kResultFalse
    }
    unsafe fn activateBus(&self, _: MediaType, _: BusDirection, _: int32, _: TBool) -> tresult {
        kResultOk
    }
    unsafe fn setActive(&self, _: TBool) -> tresult {
        kResultOk
    }
    /// 状態は、つまみの値を並びの順に 8 バイトずつ
    unsafe fn setState(&self, s: *mut IBStream) -> tresult {
        let Some(s) = ComRef::from_raw(s) else {
            return kResultFalse;
        };
        for v in &self.values {
            let (mut b, mut n) = ([0u8; 8], 0);
            s.read(b.as_mut_ptr().cast(), 8, &mut n);
            if n < 8 {
                break;
            }
            v.store(u64::from_le_bytes(b), R);
        }
        kResultOk
    }
    unsafe fn getState(&self, s: *mut IBStream) -> tresult {
        if let Some(s) = ComRef::from_raw(s) {
            for v in &self.values {
                let mut b = v.load(R).to_le_bytes();
                s.write(b.as_mut_ptr().cast(), 8, std::ptr::null_mut());
            }
        }
        kResultOk
    }
}

impl IEditControllerTrait for Synth {
    unsafe fn setComponentState(&self, _: *mut IBStream) -> tresult {
        kResultOk
    }
    unsafe fn setState(&self, _: *mut IBStream) -> tresult {
        kResultOk
    }
    unsafe fn getState(&self, _: *mut IBStream) -> tresult {
        kResultOk
    }
    unsafe fn getParameterCount(&self) -> int32 {
        self.knobs.len() as int32
    }
    unsafe fn getParameterInfo(&self, i: int32, info: *mut ParameterInfo) -> tresult {
        let Some(k) = self.knobs.get(i as usize) else {
            return kResultFalse;
        };
        let info = &mut *info;
        info.id = k.0;
        info.title.fill(0);
        for (o, c) in info.title.iter_mut().zip(k.1.encode_utf16()) {
            *o = c as TChar;
        }
        info.defaultNormalizedValue = k.2;
        info.stepCount = 0;
        info.unitId = kRootUnitId;
        info.flags = ParameterInfo_::ParameterFlags_::kCanAutomate as int32;
        kResultOk
    }
    unsafe fn getParamStringByValue(
        &self,
        _: ParamID,
        _: ParamValue,
        _: *mut String128,
    ) -> tresult {
        kResultFalse
    }
    unsafe fn getParamValueByString(
        &self,
        _: ParamID,
        _: *mut TChar,
        _: *mut ParamValue,
    ) -> tresult {
        kResultFalse
    }
    unsafe fn normalizedParamToPlain(&self, _: ParamID, v: ParamValue) -> ParamValue {
        v
    }
    unsafe fn plainParamToNormalized(&self, _: ParamID, v: ParamValue) -> ParamValue {
        v
    }
    unsafe fn getParamNormalized(&self, id: ParamID) -> ParamValue {
        self.slot(id).map_or(0.0, |v| f64::from_bits(v.load(R)))
    }
    unsafe fn setParamNormalized(&self, id: ParamID, v: ParamValue) -> tresult {
        if let Some(s) = self.slot(id) {
            s.store(v.to_bits(), R);
        }
        kResultOk
    }
    unsafe fn setComponentHandler(&self, _: *mut IComponentHandler) -> tresult {
        kResultOk
    }
    unsafe fn createView(&self, _: FIDString) -> *mut IPlugView {
        std::ptr::null_mut()
    }
}

/// 折り返しを抑えたノコギリ波の 1 サンプル
fn saw(phase: &mut f32, step: f32) -> f32 {
    *phase = (*phase + step).fract();
    let (t, x) = (*phase, 2.0 * *phase - 1.0);
    if t < step {
        let u = t / step;
        x - (u + u - u * u - 1.0)
    } else if t > 1.0 - step {
        let u = (t - 1.0) / step;
        x - (u * u + u + u + 1.0)
    } else {
        x
    }
}

impl IAudioProcessorTrait for Synth {
    unsafe fn setBusArrangements(
        &self,
        _: *mut SpeakerArrangement,
        _: int32,
        _: *mut SpeakerArrangement,
        _: int32,
    ) -> tresult {
        kResultOk
    }
    unsafe fn getBusArrangement(
        &self,
        _: BusDirection,
        _: int32,
        arr: *mut SpeakerArrangement,
    ) -> tresult {
        *arr = SpeakerArr::kStereo;
        kResultOk
    }
    unsafe fn canProcessSampleSize(&self, _: int32) -> tresult {
        kResultOk
    }
    unsafe fn getLatencySamples(&self) -> uint32 {
        0
    }
    unsafe fn setupProcessing(&self, s: *mut ProcessSetup) -> tresult {
        self.rate.store(((*s).sampleRate as f32).to_bits(), R);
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
        if let Some(ch) = ComRef::from_raw(d.inputParameterChanges) {
            for i in 0..ch.getParameterCount() {
                let Some(q) = ComRef::from_raw(ch.getParameterData(i)) else {
                    continue;
                };
                let (mut at, mut v) = (0, 0.0);
                if q.getPoint(q.getPointCount() - 1, &mut at, &mut v) == kResultOk {
                    self.setParamNormalized(q.getParameterId(), v);
                }
            }
        }
        let mut events: Vec<(usize, Option<i16>)> = Vec::new();
        if let Some(ev) = ComRef::from_raw(d.inputEvents) {
            for i in 0..ev.getEventCount() {
                let mut e: Event = std::mem::zeroed();
                ev.getEvent(i, &mut e);
                let at = e.sampleOffset.max(0) as usize;
                if e.r#type == Event_::EventTypes_::kNoteOnEvent as u16 {
                    events.push((at, Some(e.__field0.noteOn.pitch)));
                } else if e.r#type == Event_::EventTypes_::kNoteOffEvent as u16 {
                    events.push((at, None));
                }
            }
        }
        let sr = f32::from_bits(self.rate.load(R));
        let (cutoff, drive, attack, release, wet, cents) = self.sound();
        // 2 次のローパス(状態変数)と、エンベロープの 1 サンプルの動き
        let g = (std::f32::consts::PI * (cutoff / sr).min(0.45)).tan();
        let k = 1.2;
        let a1 = 1.0 / (1.0 + g * (g + k));
        let up = 1.0 / (attack * sr).max(1.0);
        let down = (-6.9 / (release * sr).max(1.0)).exp();
        let ratio = [cents, -cents].map(|c| 2f32.powf(c / 1200.0));
        let norm = 0.3 / drive.powf(0.5);
        let out = (*d.outputs).__field0.channelBuffers32;
        let mut guard = self.voice.lock().unwrap_or_else(|e| e.into_inner());
        let v = &mut *guard;
        for f in 0..d.numSamples as usize {
            for (_, note) in events.iter().filter(|e| e.0 == f) {
                match note {
                    Some(p) => {
                        v.freq = 440.0 * 2f32.powf((f32::from(*p) - 69.0) / 12.0);
                        v.phase = [0.0, 0.37];
                        v.held = true;
                    }
                    None => v.held = false,
                }
            }
            if v.held {
                v.env = (v.env + up).min(1.0);
            } else {
                v.env *= down;
            }
            let mut x = 0.0;
            if v.env > 1e-6 {
                for (p, r) in v.phase.iter_mut().zip(ratio) {
                    x += 0.5 * saw(p, v.freq * r / sr);
                }
            }
            let hp = (x - (g + k) * v.lp[0] - v.lp[1]) * a1;
            let bp = g * hp + v.lp[0];
            let lp = g * bp + v.lp[1];
            v.lp = [g * hp + bp, g * bp + lp];
            let dry = (lp * drive).tanh() * norm * v.env;
            for c in 0..2 {
                let mut echo = 0.0;
                for line in v.combs[c].iter_mut() {
                    let i = v.at % line.len();
                    echo += line[i];
                    line[i] = dry + line[i] * 0.82;
                }
                *(*out.add(c)).add(f) = dry * (1.0 - wet) + echo * 0.25 * wet;
            }
            v.at = v.at.wrapping_add(1);
        }
        kResultOk
    }
}
