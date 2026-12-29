//! 偽の VST3 プラグイン(音声の部分と画面の側)で、つまみの基準値と変調・画面への反映・プリセット・押し込みを確かめる。

use super::*;
use std::alloc::{GlobalAlloc, Layout as MemLayout, System};
use vst3::ComRef;

/// 数えている間の、このスレッドの確保と解放の回数
struct Counting;
thread_local! {
    static WATCH: Cell<bool> = const { Cell::new(false) };
    static COUNT: Cell<usize> = const { Cell::new(0) };
}
fn note_heap_use() {
    if WATCH.try_with(Cell::get).unwrap_or(false) {
        let _ = COUNT.try_with(|c| c.set(c.get() + 1));
    }
}
// SAFETY: 確保と解放は System にそのまま任せ、回数だけ数える
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: MemLayout) -> *mut u8 {
        note_heap_use();
        System.alloc(l)
    }
    unsafe fn dealloc(&self, p: *mut u8, l: MemLayout) {
        note_heap_use();
        System.dealloc(p, l)
    }
}
#[global_allocator]
static ALLOC: Counting = Counting;

/// `f` の間にこのスレッドがヒープを使った回数
fn heap_uses(f: impl FnOnce()) -> usize {
    COUNT.with(|c| c.set(0));
    WATCH.with(|w| w.set(true));
    f();
    WATCH.with(|w| w.set(false));
    COUNT.with(Cell::get)
}

const R: Ordering = Ordering::Relaxed;
const CID: TUID = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
/// つまみの ID。最後の 1 つは読み取り専用
const IDS: [u32; 3] = [10, 20, 30];

/// つまみの値(ID の並び)
#[derive(Default)]
struct Values([AtomicU64; 3]);

impl Values {
    fn get(&self, id: u32) -> f64 {
        let i = IDS.iter().position(|x| *x == id).unwrap();
        f64::from_bits(self.0[i].load(R))
    }
    fn set(&self, id: u32, v: f64) {
        if let Some(i) = IDS.iter().position(|x| *x == id) {
            self.0[i].store(v.to_bits(), R);
        }
    }
    unsafe fn write(&self, s: *mut IBStream) -> tresult {
        let s = ComRef::from_raw(s).unwrap();
        for v in &self.0 {
            let mut b = v.load(R).to_le_bytes();
            s.write(b.as_mut_ptr() as *mut c_void, 8, std::ptr::null_mut());
        }
        kResultOk
    }
    /// 24 バイトそろっていれば読む
    unsafe fn read(&self, s: *mut IBStream) -> tresult {
        let s = ComRef::from_raw(s).unwrap();
        let mut b = [0u8; 24];
        let mut n = 0;
        s.read(b.as_mut_ptr() as *mut c_void, 24, &mut n);
        if n != 24 {
            return kResultFalse;
        }
        for (v, b) in self.0.iter().zip(b.as_chunks::<8>().0) {
            v.store(u64::from_le_bytes(*b), R);
        }
        kResultOk
    }
}

/// プラグインが 1 ブロックで動かすつまみ(ID, 点の並び)
type Moves = (u32, Vec<(i32, f64)>);

/// 音声の部分
struct Sound {
    values: Arc<Values>,
    /// 鳴らしている間に渡された状態は、次の処理のときに入れ替える(Surge XT の作り)
    playing: AtomicBool,
    queued: Values,
    has_queued: AtomicBool,
    /// 最後に届いた押し込み(鍵盤, 強さの bits, ノートの ID)と、届いた数
    pressure: [AtomicU32; 3],
    pressures: AtomicUsize,
    /// 次の処理で自分から出すつまみの値(ID, 点の並び)
    emit: RefCell<Vec<Moves>>,
    /// 答える処理の遅れ
    latency: AtomicU32,
    /// 最後に届いた音ごとの表現(型, 値の bits, ノートの ID)と、届いた数
    expression: [AtomicU64; 3],
    expressions: AtomicUsize,
}

impl Class for Sound {
    type Interfaces = (IComponent, IAudioProcessor);
}

impl IPluginBaseTrait for Sound {
    unsafe fn initialize(&self, _: *mut FUnknown) -> tresult {
        kResultOk
    }
    unsafe fn terminate(&self) -> tresult {
        kResultOk
    }
}

impl IComponentTrait for Sound {
    unsafe fn getControllerClassId(&self, _: *mut TUID) -> tresult {
        kResultFalse
    }
    unsafe fn setIoMode(&self, _: IoMode) -> tresult {
        kResultOk
    }
    unsafe fn getBusCount(&self, _: MediaType, _: BusDirection) -> int32 {
        1
    }
    unsafe fn getBusInfo(
        &self,
        _: MediaType,
        _: BusDirection,
        _: int32,
        _: *mut BusInfo,
    ) -> tresult {
        kResultFalse
    }
    unsafe fn getRoutingInfo(&self, _: *mut RoutingInfo, _: *mut RoutingInfo) -> tresult {
        kResultFalse
    }
    unsafe fn activateBus(&self, _: MediaType, _: BusDirection, _: int32, _: TBool) -> tresult {
        kResultOk
    }
    unsafe fn setActive(&self, on: TBool) -> tresult {
        self.playing.store(on != 0, R);
        kResultOk
    }
    unsafe fn setState(&self, s: *mut IBStream) -> tresult {
        if !self.playing.load(R) {
            return self.values.read(s);
        }
        let r = self.queued.read(s);
        self.has_queued.store(r == kResultOk, R);
        r
    }
    unsafe fn getState(&self, s: *mut IBStream) -> tresult {
        self.values.write(s)
    }
}

impl IAudioProcessorTrait for Sound {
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
        _: *mut SpeakerArrangement,
    ) -> tresult {
        kResultFalse
    }
    unsafe fn canProcessSampleSize(&self, _: int32) -> tresult {
        kResultOk
    }
    unsafe fn getLatencySamples(&self) -> uint32 {
        self.latency.load(R)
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
        if self.has_queued.swap(false, R) {
            for (v, q) in self.values.0.iter().zip(&self.queued.0) {
                v.store(q.load(R), R);
            }
        }
        if let Some(ch) = ComRef::from_raw(d.inputParameterChanges) {
            for i in 0..ch.getParameterCount() {
                let q = ComRef::from_raw(ch.getParameterData(i)).unwrap();
                let (mut o, mut v) = (0, 0.0);
                q.getPoint(q.getPointCount() - 1, &mut o, &mut v);
                self.values.set(q.getParameterId(), v);
            }
        }
        if let Some(ev) = ComRef::from_raw(d.inputEvents) {
            for i in 0..ev.getEventCount() {
                let mut e: Event = std::mem::zeroed();
                ev.getEvent(i, &mut e);
                if e.r#type == Event_::EventTypes_::kPolyPressureEvent as u16 {
                    let p = e.__field0.polyPressure;
                    self.pressure[0].store(p.pitch as u32, R);
                    self.pressure[1].store(p.pressure.to_bits(), R);
                    self.pressure[2].store(p.noteId as u32, R);
                    self.pressures.fetch_add(1, R);
                }
                if e.r#type == Event_::EventTypes_::kNoteExpressionValueEvent as u16 {
                    let x = e.__field0.noteExpressionValue;
                    let (kind, value) = (x.typeId, x.value);
                    self.expression[0].store(u64::from(kind), R);
                    self.expression[1].store(value.to_bits(), R);
                    self.expression[2].store(x.noteId as u64, R);
                    self.expressions.fetch_add(1, R);
                }
            }
        }
        if let Some(out) = ComRef::from_raw(d.outputParameterChanges) {
            for (id, points) in self.emit.borrow().iter() {
                let mut at = 0;
                let Some(q) = ComRef::from_raw(out.addParameterData(id, &mut at)) else {
                    continue;
                };
                for (o, v) in points {
                    q.addPoint(*o, *v, &mut at);
                    self.values.set(*id, *v);
                }
            }
        }
        kResultOk
    }
}

/// 画面の側
struct Editor {
    values: Arc<Values>,
    /// 音声の部分の値。状態を伝えられると、渡された中身ではなくその時点のこの値を写す(JUCE 製の作り)
    sound: Arc<Values>,
    handler: RefCell<Option<ComPtr<IComponentHandler>>>,
    /// ホストから値を置かれるたびに、操作されたかのように知らせ返す(困ったプラグインの再現)
    echo: AtomicBool,
    sets: AtomicUsize,
    state: RefCell<Vec<u8>>,
    /// 受けられる音ごとの表現
    expressions: RefCell<Vec<NoteExpressionTypeInfo>>,
    /// ユニット(ID, 親の ID, 名前)と、つまみの所属(つまみの並び)
    units: RefCell<Vec<(UnitID, UnitID, &'static str)>>,
    unit_of: RefCell<[UnitID; 3]>,
    /// つまみの表示。つまみ 10 は 5 種類のフィルター、20 は 20 Hz〜20 kHz。false なら表示を答えない
    texts: AtomicBool,
    /// 表示 → 値の答え方
    native: Cell<Native>,
}

/// 表示 → 値の答え方
#[derive(Clone, Copy, PartialEq)]
enum Native {
    /// 対応していない
    No,
    /// 正しく答える
    Right,
    /// 読めない文字も、範囲の外の数も、成功として 0 や 1 を答える
    Careless,
}

const FILTERS: [&str; 5] = ["Analog 12dB", "Analog 24dB", "Comb+", "Comb-", "Formant"];

fn hz(v: f64) -> f64 {
    20.0 * 1000f64.powf(v)
}

impl Editor {
    /// 画面でつまみを動かす
    fn turn(&self, id: u32, v: f64) {
        self.values.set(id, v);
        let h = self.handler.borrow().clone().unwrap();
        unsafe {
            h.beginEdit(id);
            h.performEdit(id, v);
            h.endEdit(id);
        }
    }
    /// 知らせだけを出す(プラグインの画面でプリセットを選んだとき)
    fn changed(&self) {
        let h = self.handler.borrow().clone().unwrap();
        unsafe {
            h.restartComponent(RestartFlags_::kParamValuesChanged as int32);
        }
    }
}

impl Class for Editor {
    type Interfaces = (IEditController, INoteExpressionController, IUnitInfo);
}

impl IUnitInfoTrait for Editor {
    unsafe fn getUnitCount(&self) -> int32 {
        self.units.borrow().len() as int32
    }
    unsafe fn getUnitInfo(&self, i: int32, info: *mut UnitInfo) -> tresult {
        let (id, parent, name) = self.units.borrow()[i as usize];
        let info = &mut *info;
        info.id = id;
        info.parentUnitId = parent;
        for (o, c) in info.name.iter_mut().zip(name.encode_utf16()) {
            *o = c;
        }
        kResultOk
    }
    unsafe fn getProgramListCount(&self) -> int32 {
        0
    }
    unsafe fn getProgramListInfo(&self, _: int32, _: *mut ProgramListInfo) -> tresult {
        kResultFalse
    }
    unsafe fn getProgramName(&self, _: ProgramListID, _: int32, _: *mut String128) -> tresult {
        kResultFalse
    }
    unsafe fn getProgramInfo(
        &self,
        _: ProgramListID,
        _: int32,
        _: vst3::Steinberg::Vst::CString,
        _: *mut String128,
    ) -> tresult {
        kResultFalse
    }
    unsafe fn hasProgramPitchNames(&self, _: ProgramListID, _: int32) -> tresult {
        kResultFalse
    }
    unsafe fn getProgramPitchName(
        &self,
        _: ProgramListID,
        _: int32,
        _: int16,
        _: *mut String128,
    ) -> tresult {
        kResultFalse
    }
    unsafe fn getSelectedUnit(&self) -> UnitID {
        0
    }
    unsafe fn selectUnit(&self, _: UnitID) -> tresult {
        kResultFalse
    }
    unsafe fn getUnitByBus(
        &self,
        _: MediaType,
        _: BusDirection,
        _: int32,
        _: int32,
        _: *mut UnitID,
    ) -> tresult {
        kResultFalse
    }
    unsafe fn setUnitProgramData(&self, _: int32, _: int32, _: *mut IBStream) -> tresult {
        kResultFalse
    }
}

impl INoteExpressionControllerTrait for Editor {
    unsafe fn getNoteExpressionCount(&self, _: int32, _: int16) -> int32 {
        self.expressions.borrow().len() as int32
    }
    unsafe fn getNoteExpressionInfo(
        &self,
        _: int32,
        _: int16,
        i: int32,
        info: *mut NoteExpressionTypeInfo,
    ) -> tresult {
        *info = self.expressions.borrow()[i as usize];
        kResultOk
    }
    unsafe fn getNoteExpressionStringByValue(
        &self,
        _: int32,
        _: int16,
        _: NoteExpressionTypeID,
        _: NoteExpressionValue,
        _: *mut String128,
    ) -> tresult {
        kResultFalse
    }
    unsafe fn getNoteExpressionValueByString(
        &self,
        _: int32,
        _: int16,
        _: NoteExpressionTypeID,
        _: *const TChar,
        _: *mut NoteExpressionValue,
    ) -> tresult {
        kResultFalse
    }
}

impl IPluginBaseTrait for Editor {
    unsafe fn initialize(&self, _: *mut FUnknown) -> tresult {
        kResultOk
    }
    unsafe fn terminate(&self) -> tresult {
        kResultOk
    }
}

impl IEditControllerTrait for Editor {
    unsafe fn setComponentState(&self, s: *mut IBStream) -> tresult {
        let r = Values::default().read(s);
        for (v, q) in self.values.0.iter().zip(&self.sound.0) {
            v.store(q.load(R), R);
        }
        r
    }
    unsafe fn setState(&self, s: *mut IBStream) -> tresult {
        let s = ComRef::from_raw(s).unwrap();
        let mut b = [0u8; 64];
        let mut n = 0;
        s.read(b.as_mut_ptr() as *mut c_void, 64, &mut n);
        *self.state.borrow_mut() = b[..n as usize].to_vec();
        kResultOk
    }
    unsafe fn getState(&self, s: *mut IBStream) -> tresult {
        let s = ComRef::from_raw(s).unwrap();
        let mut b = self.state.borrow().clone();
        s.write(
            b.as_mut_ptr() as *mut c_void,
            b.len() as int32,
            std::ptr::null_mut(),
        )
    }
    unsafe fn getParameterCount(&self) -> int32 {
        IDS.len() as int32
    }
    unsafe fn getParameterInfo(&self, i: int32, info: *mut ParameterInfo) -> tresult {
        use ParameterInfo_::ParameterFlags_ as F;
        let info = &mut *info;
        info.id = IDS[i as usize];
        info.flags = if i == 2 {
            (F::kIsReadOnly | F::kCanAutomate) as int32
        } else {
            F::kCanAutomate as int32
        };
        info.unitId = self.unit_of.borrow()[i as usize];
        info.stepCount = if info.id == 10 { 4 } else { 0 };
        kResultOk
    }
    unsafe fn getParamStringByValue(
        &self,
        id: ParamID,
        v: ParamValue,
        out: *mut String128,
    ) -> tresult {
        if !self.texts.load(R) {
            return kResultFalse;
        }
        let text = match id {
            10 => FILTERS[(v * 4.0).round() as usize].to_owned(),
            _ if hz(v) >= 1000.0 => format!("{:.3} kHz", hz(v) / 1000.0),
            _ => format!("{:.2} Hz", hz(v)),
        };
        let out = &mut *out;
        out.fill(0);
        for (o, c) in out.iter_mut().zip(text.encode_utf16()) {
            *o = c;
        }
        kResultOk
    }
    unsafe fn getParamValueByString(
        &self,
        id: ParamID,
        s: *mut TChar,
        out: *mut ParamValue,
    ) -> tresult {
        let text = wstr(std::slice::from_raw_parts(s, 128));
        let number: Option<f64> = text.split(' ').next().and_then(|n| n.parse().ok());
        let v = match (self.native.get(), id) {
            (Native::No, _) => return kResultFalse,
            (Native::Right, 10) => FILTERS
                .iter()
                .position(|f| *f == text)
                .map(|i| i as f64 / 4.0),
            (Native::Right, _) => number.map(|n| (n / 20.0).ln() / 1000f64.ln()),
            (Native::Careless, _) => Some(number.unwrap_or(0.0).clamp(0.0, 1.0)),
        };
        let Some(v) = v else {
            return kResultFalse;
        };
        *out = v;
        kResultOk
    }
    unsafe fn normalizedParamToPlain(&self, _: ParamID, v: ParamValue) -> ParamValue {
        v
    }
    unsafe fn plainParamToNormalized(&self, _: ParamID, v: ParamValue) -> ParamValue {
        v
    }
    unsafe fn getParamNormalized(&self, id: ParamID) -> ParamValue {
        self.values.get(id)
    }
    unsafe fn setParamNormalized(&self, id: ParamID, v: ParamValue) -> tresult {
        self.sets.fetch_add(1, R);
        if self.echo.load(R) {
            // 少し違う値で知らせ返す
            self.turn(id, (v + 0.01).min(1.0));
            self.changed();
        }
        self.values.set(id, v);
        kResultOk
    }
    unsafe fn setComponentHandler(&self, h: *mut IComponentHandler) -> tresult {
        *self.handler.borrow_mut() = ComRef::from_raw(h).map(|h| h.to_com_ptr());
        kResultOk
    }
    unsafe fn createView(&self, _: FIDString) -> *mut IPlugView {
        std::ptr::null_mut()
    }
}

struct Rig {
    sound: ComWrapper<Sound>,
    editor: ComWrapper<Editor>,
    plugin: Vst3Plugin,
    proc: Option<Vst3Processor>,
}

impl Rig {
    /// `separate` なら音声の部分と画面の側が別々に値を持つ。違えば同じ値を共有する(JUCE 製などの作り)
    fn new(separate: bool) -> Rig {
        let values = Arc::new(Values::default());
        for id in IDS {
            values.set(id, 0.5);
        }
        let editor_values = if separate {
            Arc::new(Values::default())
        } else {
            values.clone()
        };
        let sound_values = values.clone();
        let sound = ComWrapper::new(Sound {
            values,
            playing: AtomicBool::new(false),
            queued: Values::default(),
            has_queued: AtomicBool::new(false),
            pressure: Default::default(),
            pressures: AtomicUsize::new(0),
            emit: Default::default(),
            latency: AtomicU32::new(0),
            expression: Default::default(),
            expressions: AtomicUsize::new(0),
        });
        let editor = ComWrapper::new(Editor {
            values: editor_values,
            sound: sound_values,
            handler: RefCell::new(None),
            echo: AtomicBool::new(false),
            sets: AtomicUsize::new(0),
            state: RefCell::new(b"ui".to_vec()),
            expressions: Default::default(),
            units: Default::default(),
            unit_of: Default::default(),
            texts: AtomicBool::new(true),
            native: Cell::new(Native::No),
        });
        let plugin = Vst3Plugin::assemble(
            None,
            CID,
            Host::new(),
            sound.to_com_ptr().unwrap(),
            sound.to_com_ptr().unwrap(),
            editor.to_com_ptr(),
            separate,
        );
        Rig {
            sound,
            editor,
            plugin,
            proc: None,
        }
    }

    fn active(separate: bool) -> Rig {
        let mut r = Rig::new(separate);
        r.activate();
        r
    }

    fn activate(&mut self) {
        self.proc = Some(self.plugin.activate(48_000.0).unwrap());
    }

    fn send(&mut self, notes: &[NoteMsg]) {
        self.proc.as_mut().unwrap().process(128, notes);
    }

    /// 渡した状態が済むまで進める
    fn settle(&mut self) {
        for _ in 0..LOAD_BLOCKS {
            self.send(&[]);
        }
        std::thread::sleep(LOAD_TIME);
        self.plugin.poll();
        self.send(&[]);
    }

    /// 処理側の今の値
    fn heard(&self, id: u32) -> f64 {
        (self.sound.values.get(id) * 1e9).round() / 1e9
    }

    /// 画面の側の今の値
    fn shown(&self, id: u32) -> f64 {
        self.editor.values.get(id)
    }

    /// 最後に届いた音ごとの表現(型, 値, ノートの ID)
    fn expression(&self) -> (u32, f64, u32) {
        let x = &self.sound.expression;
        (
            x[0].load(R) as u32,
            f64::from_bits(x[1].load(R)),
            x[2].load(R) as u32,
        )
    }

    /// ホストが答える値
    fn value(&mut self, id: u32) -> f64 {
        self.plugin.param_values(&[id])[0].1
    }
}

fn param(id: u32, value: f64) -> NoteMsg {
    NoteMsg::Param { time: 0, id, value }
}

fn modulate(id: u32, amount: f64) -> NoteMsg {
    NoteMsg::ParamMod {
        time: 0,
        id,
        amount,
        note: None,
    }
}

#[test]
fn modulation_adds_to_the_base_and_leaves_it_alone() {
    for separate in [true, false] {
        let mut r = Rig::active(separate);
        r.send(&[modulate(10, 0.2)]);
        assert_eq!(r.heard(10), 0.7);
        assert_eq!(r.value(10), 0.5, "基準値は変わらない");
        // 画面で動かしても、オートメーションで動かしても、ずれは残る
        r.editor.turn(10, 0.6);
        r.send(&[]);
        assert_eq!((r.heard(10), r.value(10)), (0.8, 0.6));
        r.send(&[param(10, 0.3)]);
        assert_eq!((r.heard(10), r.value(10)), (0.5, 0.3));
        // 画面へ伝えた基準値で処理側が上書きされても、次のブロックで揺れた値に戻る
        r.plugin.poll();
        assert_eq!(r.shown(10), 0.3);
        r.send(&[]);
        assert_eq!(r.heard(10), 0.5);
        // 範囲に収める
        r.send(&[modulate(10, 0.9)]);
        assert_eq!(r.heard(10), 1.0);
        r.send(&[modulate(10, -0.9)]);
        assert_eq!(r.heard(10), 0.0);
        // 外せば元の値
        r.send(&[modulate(10, 0.0)]);
        assert_eq!((r.heard(10), r.value(10)), (0.3, 0.3));
        // 音ごとの変調・知らないつまみは何もしない
        r.send(&[
            NoteMsg::ParamMod {
                time: 0,
                id: 10,
                amount: 0.4,
                note: Some((60, 1)),
            },
            modulate(99, 0.4),
        ]);
        assert_eq!(r.heard(10), 0.3);
    }
}

#[test]
fn only_automatable_params_can_be_modulated() {
    let mut r = Rig::active(true);
    let p = r.proc.as_ref().unwrap();
    assert!(p.can_modulate(10) && p.can_modulate(20));
    assert!(!p.can_modulate(30), "読み取り専用");
    assert!(!p.can_modulate(99), "無いつまみ");
    assert!(!p.can_modulate_per_note(10));
    let infos: Vec<(bool, bool)> = r
        .plugin
        .param_infos()
        .iter()
        .map(|p| (p.modulatable, p.per_note))
        .collect();
    assert_eq!(infos, vec![(true, false), (true, false), (false, false)]);
}

#[test]
fn automation_reaches_the_editor_once_without_echo_or_dirt() {
    for separate in [true, false] {
        let mut r = Rig::active(separate);
        r.editor.echo.store(true, R);
        r.plugin.take_dirty();
        for v in [0.1, 0.2, 0.9] {
            r.send(&[param(10, v)]);
        }
        let sets = r.editor.sets.load(R);
        r.plugin.poll();
        assert_eq!(r.shown(10), 0.9);
        assert_eq!(r.editor.sets.load(R), sets + 1, "最新の値を 1 回だけ");
        assert!(!r.plugin.take_dirty(), "画面での操作ではない");
        assert!(r.plugin.shared.edits.pop().is_none(), "逆流しない");
        r.plugin.poll();
        assert_eq!(r.editor.sets.load(R), sets + 1);
        r.send(&[]);
        assert_eq!(r.heard(10), 0.9);
        // 本物の操作は今までどおり
        r.editor.turn(20, 0.4);
        assert!(r.plugin.take_dirty());
        r.send(&[]);
        assert_eq!(r.heard(20), 0.4);
    }
}

#[test]
fn state_saved_while_modulated_restores_the_base() {
    for separate in [true, false] {
        let mut r = Rig::active(separate);
        r.send(&[param(10, 0.3), param(20, 0.8)]);
        let plain = r.plugin.save_state().unwrap();
        // 変調していなければ、添え物の無い今までどおりの形
        let (comp, ctrl, bases) = split_state(&plain);
        assert_eq!((comp.len(), ctrl, bases.len()), (24, &b"ui"[..], 0));
        r.send(&[modulate(10, 0.25)]);
        assert_eq!(r.heard(10), 0.55);
        let state = r.plugin.save_state().unwrap();
        // 音を出さないまま読み込んで書き出しても(プリセットの試し読みなど)失われない
        let mut idle = Rig::new(separate);
        idle.plugin.load_state(&state).unwrap();
        assert!(!idle.plugin.take_dirty());
        let state = idle.plugin.save_state().unwrap();
        let mut n = Rig::new(separate);
        n.plugin.load_state(&state).unwrap();
        assert_eq!((n.value(10), n.value(20)), (0.3, 0.8));
        n.activate();
        n.send(&[]);
        assert_eq!((n.heard(10), n.heard(20)), (0.3, 0.8));
        assert_eq!(n.shown(10), 0.3);
    }
}

#[test]
fn restart_and_reload_keep_modulating_from_the_right_base() {
    for separate in [true, false] {
        let mut r = Rig::active(separate);
        let before = r.plugin.save_state().unwrap();
        r.send(&[param(10, 0.3), modulate(10, 0.2)]);
        // 起動し直しても、揺れた値が基準値にならない
        let p = r.proc.take().unwrap();
        r.plugin.deactivate(p);
        r.activate();
        r.send(&[]);
        assert_eq!((r.heard(10), r.value(10)), (0.5, 0.3));
        // 状態を戻すと基準値も戻り、ずれは続く
        r.plugin.load_state(&before).unwrap();
        r.settle();
        assert_eq!((r.heard(10), r.value(10)), (0.7, 0.5));
        // 変調しながら保存した状態を、鳴らしながら読み込む。済むまでの間も、続く変調が値を汚さない
        r.send(&[param(10, 0.3)]);
        let modulated = r.plugin.save_state().unwrap();
        r.send(&[param(10, 0.45), modulate(10, 0.1)]);
        r.plugin.load_state(&modulated).unwrap();
        r.send(&[modulate(10, 0.25)]);
        r.plugin.poll();
        assert_eq!(r.value(10), 0.3);
        let again = r.plugin.save_state().unwrap();
        assert_eq!(parse_bases(split_state(&again).2), vec![(10, 0.3)]);
        r.settle();
        assert_eq!((r.heard(10), r.value(10)), (0.55, 0.3));
    }
}

#[test]
fn values_changed_by_the_plugin_itself_become_the_base() {
    let mut r = Rig::active(false);
    r.send(&[modulate(10, 0.1)]);
    // 自分の変調で動いた値の知らせは、基準値にしない
    r.editor.changed();
    assert_eq!(r.value(10), 0.5);
    // 画面でプリセットを選んだ
    r.editor.values.set(10, 0.2);
    r.editor.values.set(20, 0.9);
    r.editor.changed();
    r.plugin.poll();
    r.send(&[modulate(20, -0.1)]);
    assert_eq!((r.heard(10), r.heard(20)), (0.3, 0.8));
    assert_eq!((r.value(10), r.value(20)), (0.2, 0.9));
    assert!(r.plugin.take_dirty());
}

#[test]
fn pressure_becomes_a_poly_pressure_event() {
    let mut r = Rig::active(true);
    let press = |value| NoteMsg::Pressure {
        time: 5,
        key: 64,
        note_id: 77,
        value,
    };
    r.send(&[press(0.6)]);
    let got = |r: &Rig| {
        let p = &r.sound.pressure;
        (
            p[0].load(R),
            f32::from_bits(p[1].load(R)),
            p[2].load(R),
            r.sound.pressures.load(R),
        )
    };
    assert_eq!(got(&r), (64, 0.6, 77, 1));
    r.send(&[press(3.0)]);
    assert_eq!(got(&r), (64, 1.0, 77, 2), "0〜1 に収める");
}

#[test]
fn presets_load_into_both_parts_and_foreign_ones_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let values = Values::default();
    for (id, v) in IDS.into_iter().zip([0.25, 0.75, 0.0]) {
        values.set(id, v);
    }
    let comp: Vec<u8> = values
        .0
        .iter()
        .flat_map(|v| v.load(R).to_le_bytes())
        .collect();
    let own = preset_class_id(&CID);
    let put = |name: &str, id: &str, chunks: &[(&[u8; 4], &[u8])]| {
        let p = dir.path().join(name);
        std::fs::write(&p, crate::vstpreset::build(id, chunks)).unwrap();
        crate::PresetLocation::File(p)
    };
    let good = put(
        "good.vstpreset",
        &own,
        &[(b"Comp", &comp), (b"Cont", b"new")],
    );
    let plain = put("plain.vstpreset", &own, &[(b"Comp", &comp)]);
    let foreign = put("foreign.vstpreset", &"A".repeat(32), &[(b"Comp", &comp)]);
    let refused = put("refused.vstpreset", &own, &[(b"Comp", b"short")]);
    for separate in [true, false] {
        // 起動する前(試し読み)
        let mut r = Rig::new(separate);
        assert!(r.plugin.can_load_presets());
        r.editor.turn(10, 0.9);
        r.plugin.load_preset(&good).unwrap();
        assert_eq!(*r.editor.state.borrow(), b"new");
        assert_eq!((r.value(10), r.value(20)), (0.25, 0.75));
        assert!(r.plugin.take_dirty());
        r.activate();
        r.send(&[]);
        assert_eq!(r.heard(10), 0.25, "読み込む前の操作は掛からない");
        // 鳴らしながら。変調は新しい基準値から続く
        let mut r = Rig::active(separate);
        r.send(&[modulate(10, 0.1)]);
        r.plugin.load_preset(&plain).unwrap();
        assert_eq!(*r.editor.state.borrow(), b"ui", "Cont が無ければ触らない");
        r.send(&[modulate(10, 0.2)]);
        r.settle();
        assert_eq!((r.heard(10), r.value(10)), (0.45, 0.25));
        // 別のプラグインのもの・プラグインが断ったもの・無いファイルはエラー
        let e = r.plugin.load_preset(&foreign).unwrap_err().to_string();
        assert!(e.contains("別のプラグイン"), "{e}");
        assert!(r.plugin.load_preset(&refused).is_err());
        let none = crate::PresetLocation::File(dir.path().join("none.vstpreset"));
        assert!(r.plugin.load_preset(&none).is_err());
        assert!(r
            .plugin
            .load_preset(&crate::PresetLocation::Plugin)
            .is_err());
        assert_eq!(r.value(10), 0.25);
    }
}

/// 1 ブロックに入りきらないつまみの変化は、次のブロックで届く
#[test]
fn changes_beyond_one_block_arrive_in_the_next() {
    let table = Arc::new(ParamTable::new(
        (0..100).map(|i| (i, true, 0.0)).collect(),
        None,
    ));
    let r = Rig::new(true);
    let layout = Layout {
        ins: vec![2],
        outs: vec![2],
        main_in: Some(0),
        side_in: None,
        main_out: 0,
        events: true,
    };
    let mut p = Vst3Processor::new(
        r.plugin.processor.clone(),
        r.plugin.shared.clone(),
        table,
        layout,
        48_000.0,
        [u32::MAX; 130],
    );
    let notes: Vec<NoteMsg> = (0..100).map(|i| param(i, 0.5)).collect();
    p.process(128, &notes);
    assert_eq!(p.params.used.get(), MAX_PARAM_QUEUES);
    p.process(128, &[]);
    assert_eq!(p.params.used.get(), 100 - MAX_PARAM_QUEUES);
    p.process(128, &[]);
    assert_eq!(p.params.used.get(), 0);
}

#[test]
fn processing_never_touches_the_heap() {
    assert!(heap_uses(|| drop(vec![1u8; 64])) >= 2, "数えられている");
    let mut r = Rig::active(false);
    let mut p = r.proc.take().unwrap();
    let on = NoteMsg::On {
        time: 0,
        key: 60,
        velocity: 0.8,
        note_id: Some(1),
    };
    // プラグインの側からも、つまみとメーターを動かし続ける(点は 1 ブロックに入りきらない数)
    let wave = |a: f64| (0..100).map(|k| (k, a + k as f64 * 1e-3)).collect();
    *r.sound.emit.borrow_mut() = vec![(20, wave(0.1)), (30, wave(0.7)), (99, wave(0.0))];
    p.note_mods = vec![NoteMod::from_info(&note_expression(10, 5, 0, 0.0)).unwrap()];
    let n = heap_uses(|| {
        for k in 0..200 {
            let x = (k % 10) as f64 / 10.0;
            // ホストが 20 番を送るブロックと、プラグインの側だけが動かすブロックを交互に
            if k % 2 == 0 {
                r.plugin.shared.edits.push(20, x);
                r.plugin.shared.table().unwrap().mark_audio(1);
            }
            p.process(
                128,
                &[
                    on,
                    param(10, x),
                    modulate(10, 0.5 - x),
                    NoteMsg::Pressure {
                        time: 9,
                        key: 60,
                        note_id: 1,
                        value: x,
                    },
                    NoteMsg::ParamMod {
                        time: 9,
                        id: 10,
                        amount: x,
                        note: Some((60, 1)),
                    },
                    NoteMsg::Midi {
                        time: 10,
                        data: [0xB0, 1, 64],
                    },
                    NoteMsg::AllOff { time: 100 },
                ],
            );
        }
    });
    assert_eq!(n, 0);
    assert_eq!(r.sound.pressures.load(R), 200);
    assert_eq!(r.sound.expressions.load(R), 200);
    assert!(r.plugin.shared.output_moved.load(R), "メーターだけではない");
}

/// つまみ `param` に結び付いた音ごとの表現
fn note_expression(
    param: u32,
    type_id: NoteExpressionTypeID,
    flags: u32,
    default: f64,
) -> NoteExpressionTypeInfo {
    use NoteExpressionTypeInfo_::NoteExpressionTypeFlags_ as F;
    // SAFETY: C の構造体で、0 埋めが有効な初期値
    let mut i: NoteExpressionTypeInfo = unsafe { std::mem::zeroed() };
    i.typeId = type_id;
    i.flags = (flags | F::kAssociatedParameterIDValid as u32) as int32;
    i.associatedParameterId = param;
    i.valueDesc.defaultValue = default;
    i.valueDesc.maximum = 1.0;
    i
}

/// プラグインが処理の中で自分から動かしたつまみ: 基準値と画面に反映し、落ち着いたら保存する。逆流はしない
#[test]
fn parameters_moved_inside_process_reach_the_base_and_the_editor() {
    for separate in [true, false] {
        let mut r = Rig::active(separate);
        r.editor.echo.store(true, R);
        r.plugin.take_dirty();
        *r.sound.emit.borrow_mut() = vec![(10, vec![(0, 0.6), (64, 0.8)]), (99, vec![(0, 0.1)])];
        r.send(&[]);
        assert_eq!(r.value(10), 0.8, "ブロックの最後の値");
        assert_eq!(r.shown(10), 0.8);
        assert!(r.plugin.shared.edits.pop().is_none(), "逆流しない");
        // 同じ値を出し続けても、画面へは伝え直さない
        let sets = r.editor.sets.load(R);
        for _ in 0..5 {
            r.send(&[]);
            r.plugin.poll();
        }
        assert_eq!(r.editor.sets.load(R), sets);
        // 動いている間は保存を頼まず、落ち着いてから 1 回だけ
        assert!(!r.plugin.take_dirty());
        let later = std::time::Instant::now() + OUTPUT_SETTLE;
        r.plugin.settle_outputs(later);
        assert!(r.plugin.take_dirty());
        r.plugin.settle_outputs(later + OUTPUT_SETTLE);
        assert!(!r.plugin.take_dirty());
        // ホストが同じブロックで送ったつまみは、ホストの値を残す
        r.send(&[param(10, 0.3)]);
        assert_eq!(r.value(10), 0.3);
        // 保存した状態から戻しても同じ値
        r.sound.emit.borrow_mut().clear();
        r.send(&[param(10, 0.3)]);
        let state = r.plugin.save_state().unwrap();
        let mut n = Rig::new(separate);
        n.plugin.load_state(&state).unwrap();
        assert_eq!(n.value(10), 0.3);
    }
}

#[test]
fn modulation_and_meters_are_told_apart_from_outputs() {
    let mut r = Rig::active(true);
    r.send(&[modulate(10, 0.2)]);
    r.plugin.take_dirty();
    // 揺らした値の跳ね返りは基準値にしない
    *r.sound.emit.borrow_mut() = vec![(10, vec![(0, 0.7)])];
    r.send(&[]);
    assert_eq!(r.value(10), 0.5);
    // 揺れの幅を超えて動かしたら新しい基準値になり、変調はそこから続く
    *r.sound.emit.borrow_mut() = vec![(10, vec![(0, 0.1)])];
    r.send(&[]);
    r.sound.emit.borrow_mut().clear();
    r.send(&[]);
    assert_eq!((r.value(10), r.heard(10)), (0.1, 0.3));
    let later = |r: &mut Rig| {
        let now = std::time::Instant::now();
        r.plugin.settle_outputs(now);
        r.plugin.settle_outputs(now + OUTPUT_SETTLE);
        r.plugin.take_dirty()
    };
    assert!(later(&mut r));
    // 読み取り専用(メーター)は画面へ伝えるだけで、曲の変更にしない
    *r.sound.emit.borrow_mut() = vec![(30, vec![(0, 0.9)])];
    r.send(&[]);
    r.plugin.poll();
    assert_eq!(r.shown(30), 0.9);
    assert!(!later(&mut r));
    // 状態の読み込みを待っている間は受け取らない
    let state = r.plugin.save_state().unwrap();
    *r.sound.emit.borrow_mut() = vec![(20, vec![(0, 0.95)])];
    r.plugin.load_state(&state).unwrap();
    r.send(&[]);
    r.sound.emit.borrow_mut().clear();
    r.settle();
    assert!(!later(&mut r));
}

/// 音ごとの表現の値は VST3 の決まりの範囲(音程 ±120 半音・音量は 4 倍まで・明るさ 0〜1)に直して送る
#[test]
fn note_expressions_use_the_ranges_of_the_standard() {
    use NoteExpressionTypeIDs_ as T;
    let mut r = Rig::active(true);
    let (time, note_id) = (3, 77);
    let tuning = |semitones| NoteMsg::Tuning {
        time,
        key: 60,
        note_id,
        semitones,
    };
    let volume = |gain| NoteMsg::Volume {
        time,
        key: 60,
        note_id,
        gain,
    };
    let bright = |value| NoteMsg::Brightness {
        time,
        key: 60,
        note_id,
        value,
    };
    for (msg, kind, value) in [
        (tuning(0.0), T::kTuningTypeID, 0.5),
        (tuning(12.0), T::kTuningTypeID, 0.55),
        (tuning(-120.0), T::kTuningTypeID, 0.0),
        (tuning(500.0), T::kTuningTypeID, 1.0),
        (volume(1.0), T::kVolumeTypeID, 0.25),
        (volume(4.0), T::kVolumeTypeID, 1.0),
        (bright(0.5), T::kBrightnessTypeID, 0.5),
        (bright(-1.0), T::kBrightnessTypeID, 0.0),
    ] {
        r.send(&[msg]);
        let (k, v, id) = r.expression();
        assert_eq!((k, id), (kind as u32, 77), "{msg:?}");
        assert!((v - value).abs() < 1e-12, "{msg:?}: {v}");
    }
}

/// つまみに結び付いた音ごとの表現を持つプラグインには、音ごとの変調を送り分ける
#[test]
fn per_note_modulation_uses_the_associated_expression() {
    use NoteExpressionTypeIDs_ as T;
    use NoteExpressionTypeInfo_::NoteExpressionTypeFlags_ as F;
    let (pan, custom, tune) = (
        T::kPanTypeID as u32,
        T::kCustomStart as u32 + 1,
        T::kTuningTypeID as u32,
    );
    let mut r = Rig::new(true);
    *r.editor.expressions.borrow_mut() = vec![
        // 位置そのものを送る型(番号の順に並んでいない)・両側に振れるずれ・読み取り専用・決まった単位の音程
        note_expression(20, custom, F::kIsAbsolute as u32, 0.0),
        note_expression(10, pan, F::kIsBipolar as u32, 0.5),
        note_expression(30, custom + 1, 0, 0.0),
        note_expression(10, tune, F::kIsBipolar as u32, 0.5),
    ];
    r.activate();
    let p = r.proc.as_ref().unwrap();
    assert!(p.can_modulate_per_note(10) && p.can_modulate_per_note(20));
    assert!(!p.can_modulate_per_note(99));
    let infos = r.plugin.param_infos();
    let per_note: Vec<bool> = infos.iter().map(|p| p.per_note).collect();
    assert_eq!(
        per_note,
        vec![true, true, false],
        "読み取り専用は動かせない"
    );
    let note = |id, amount| NoteMsg::ParamMod {
        time: 0,
        id,
        amount,
        note: Some((60, 5)),
    };
    let mut sent = |msgs: &[NoteMsg]| {
        r.send(msgs);
        let (k, v, id) = r.expression();
        ((k, (v * 1e9).round() / 1e9, id), r.heard(10), r.heard(20))
    };
    // ずれ 0.4 は、両側に振れる表現では中央から 0.2。つまみそのものは動かない
    assert_eq!(sent(&[note(10, 0.4)]), ((pan, 0.7, 5), 0.5, 0.5));
    assert_eq!(sent(&[note(10, -3.0)]), ((pan, 0.0, 5), 0.5, 0.5));
    // 位置そのものを送る型は、今の基準値から
    let moved = [param(20, 0.6), note(20, 0.25)];
    assert_eq!(sent(&moved), ((custom, 0.85, 5), 0.5, 0.6));
    // 一度きりの表現・つまみに結び付いていない表現は使わない
    let mut free = note_expression(10, custom, 0, 0.0);
    free.flags = 0;
    assert_eq!(NoteMod::from_info(&free), None);
    let once = note_expression(10, custom, F::kIsOneShot as u32, 0.0);
    assert_eq!(NoteMod::from_info(&once), None);
}

/// 鳴らしている間に遅れが変わったら、プラグインのスレッドで読み直して処理窓口に伝わる
#[test]
fn a_latency_change_while_running_reaches_the_processor() {
    let mut r = Rig::new(true);
    r.sound.latency.store(64, R);
    r.activate();
    let latency = |r: &Rig| r.proc.as_ref().unwrap().latency();
    assert_eq!(latency(&r), 64);
    r.sound.latency.store(512, R);
    r.plugin.poll();
    assert_eq!(latency(&r), 64, "知らせが来るまでは尋ねない");
    let h = r.editor.handler.borrow().clone().unwrap();
    // SAFETY: プラグインからの知らせの再現
    unsafe { h.restartComponent(RestartFlags_::kLatencyChanged as int32) };
    r.send(&[]);
    assert_eq!(latency(&r), 64, "オーディオスレッドでは尋ねない");
    r.plugin.poll();
    assert_eq!(latency(&r), 512);
    // 決まりどおり、起動し直しも頼む。起動し直した後も新しい値
    assert!(r.plugin.take_restart_requested());
    let p = r.proc.take().unwrap();
    r.plugin.deactivate(p);
    r.sound.latency.store(256, R);
    r.activate();
    assert_eq!(latency(&r), 256);
}

/// ユニットの親子の階層が、つまみの所属になる
#[test]
fn units_become_the_module_of_params() {
    let mut r = Rig::new(true);
    *r.editor.units.borrow_mut() = vec![
        (0, -1, "Root"),
        (7, 0, "Osc 1"),
        (9, 7, "Filter"),
        (12, 9, "Filter"),
    ];
    let modules = |r: &mut Rig, of: [UnitID; 3]| -> Vec<String> {
        *r.editor.unit_of.borrow_mut() = of;
        r.plugin
            .param_infos()
            .into_iter()
            .map(|p| p.module)
            .collect()
    };
    assert_eq!(
        modules(&mut r, [9, 7, 0]),
        ["Osc 1 / Filter", "Osc 1", ""],
        "根は省く"
    );
    // 親と同じ名前は繰り返さない。表に無い所属は空
    assert_eq!(modules(&mut r, [12, 99, -1]), ["Osc 1 / Filter", "", ""]);
    // 親が輪になっていても終わる。根を ID 0 にしていないもの
    *r.editor.units.borrow_mut() = vec![
        (1, 2, "A"),
        (2, 1, "B"),
        (3, -1, "root"),
        (4, 3, "Amp"),
        (5, 5, "Self"),
    ];
    let m = modules(&mut r, [1, 4, 5]);
    assert!(m[0].ends_with("B / A"), "{m:?}");
    assert_eq!(m[1..], ["Amp", "Self"]);
    // ID 0 の下に、もう 1 つ根を置くもの(Surge XT)
    *r.editor.units.borrow_mut() = vec![(0, -1, "Root Unit"), (8, 0, "Root"), (9, 8, "A Filters")];
    assert_eq!(modules(&mut r, [9, 8, 0]), ["A Filters", "", ""]);
    // ユニットを答えないプラグイン
    r.editor.units.borrow_mut().clear();
    assert_eq!(modules(&mut r, [9, 7, 0]), ["", "", ""]);
}

/// 段のあるつまみ(stepCount 4)は 5 個の値を取り、名前から値が決まる
#[test]
fn stepped_params_list_their_choices_and_take_names() {
    let Rig { editor, plugin, .. } = Rig::new(true);
    let mut plugin = crate::ClapPlugin::of_vst3_for_test(plugin);
    let info = plugin.param_infos().remove(0);
    assert_eq!((info.stepped, info.step_count), (true, 4));
    assert_eq!((info.min, info.max), (0.0, 1.0));
    let choices = plugin.param_choices(info.id, &info);
    assert_eq!(
        choices,
        [0.0, 0.25, 0.5, 0.75, 1.0]
            .into_iter()
            .zip(FILTERS.map(str::to_owned))
            .collect::<Vec<_>>()
    );
    for native in [Native::No, Native::Right, Native::Careless] {
        editor.native.set(native);
        assert_eq!(
            plugin.param_text_to_value(info.id, &info, "Comb+"),
            Some(0.5)
        );
        assert_eq!(
            plugin.param_text_to_value(info.id, &info, "formant"),
            Some(1.0)
        );
        assert_eq!(plugin.param_text_to_value(info.id, &info, "Notch"), None);
    }
    // つまみは動いていない
    assert_eq!(editor.values.get(10), 0.5);
    assert_eq!(editor.sets.load(R), 0);
}

/// 連続のつまみは、プラグイン自身の答えでも、表示の二分探索でも、同じ値に決まる
#[test]
fn continuous_params_take_a_displayed_value() {
    let Rig { editor, plugin, .. } = Rig::new(true);
    let mut plugin = crate::ClapPlugin::of_vst3_for_test(plugin);
    let info = plugin.param_infos().remove(1);
    assert_eq!((info.stepped, info.step_count), (false, 0));
    assert!(plugin.param_choices(info.id, &info).is_empty());
    let scale = plugin.param_scale_samples(info.id, &info);
    assert_eq!(scale.len(), 5);
    assert_eq!(scale[0], (0.0, "20.00 Hz".to_owned()));
    assert_eq!(scale[4], (1.0, "20.000 kHz".to_owned()));
    for native in [Native::Right, Native::No, Native::Careless] {
        editor.native.set(native);
        let v = plugin
            .param_text_to_value(info.id, &info, "440 Hz")
            .expect("決まる");
        assert!((hz(v) / 440.0 - 1.0).abs() < 1e-4, "{}", hz(v));
    }
    let v = plugin
        .param_text_to_value(info.id, &info, "12.5 kHz")
        .expect("決まる");
    assert!((hz(v) / 12_500.0 - 1.0).abs() < 1e-4, "{}", hz(v));
    // 範囲の外・違う単位は決めない
    assert_eq!(plugin.param_text_to_value(info.id, &info, "96 kHz"), None);
    assert_eq!(plugin.param_text_to_value(info.id, &info, "-6 dB"), None);
    // 表示を答えないプラグインは、プラグイン自身の答えだけが頼り
    editor.texts.store(false, R);
    editor.native.set(Native::No);
    assert_eq!(plugin.param_text_to_value(info.id, &info, "440 Hz"), None);
    editor.native.set(Native::Right);
    assert!(plugin
        .param_text_to_value(info.id, &info, "440 Hz")
        .is_some());
}

// ---- 外部サイドチェイン(補助の入力バス) ----

use super::ducker::{self, Ducker};

const N: usize = 480;

/// 偽のプラグインを起動する
fn duck(d: Ducker) -> (ComWrapper<Ducker>, Vst3Plugin, Vst3Processor) {
    let d = ComWrapper::new(d);
    let mut plugin = ducker::assemble(&d).unwrap();
    let proc = plugin.activate(48_000.0).unwrap();
    (d, plugin, proc)
}

/// メインに `main`、サイドチェインに `key` を入れて 1 ブロック進め、左の出力の最後の値を返す
fn duck_block(p: &mut Vst3Processor, main: f32, key: f32) -> f32 {
    let fill = |l: &mut [f32], r: Option<&mut [f32]>, v: f32| {
        l[..N].fill(v);
        if let Some(r) = r {
            r[..N].fill(v);
        }
    };
    let (l, r) = p.input_mut().unwrap();
    fill(l, r, main);
    if let Some((l, r)) = p.sidechain_input_mut() {
        fill(l, r, key);
    }
    p.process(N, &[]);
    p.output().unwrap().0[N - 1]
}

#[test]
fn the_sidechain_bus_receives_the_key_and_ducks_the_main_input() {
    let (d, mut plugin, mut p) = duck(Ducker::new(SpeakerArr::kStereo));
    assert!(plugin.has_sidechain() && p.has_sidechain());
    assert!(d.side_active.load(R), "補助のバスが有効になる");
    // キーが無ければそのまま通り、補助のバスには無音の印が付く
    assert_eq!(duck_block(&mut p, 0.5, 0.0), 0.5);
    assert_eq!(d.inputs.load(R), 2);
    assert_eq!(d.side_flags.load(R), 0b11);
    let ducked = duck_block(&mut p, 0.5, 0.5);
    assert!(ducked < 0.1, "キーで沈む: {ducked}");
    assert_eq!(d.side_flags.load(R), 0);
    // 入力を消すと、補助のバスに前の音が残らない
    p.clear_input(N);
    p.process(N, &[]);
    assert_eq!(d.side_flags.load(R), 0b11);
}

#[test]
fn a_plugin_without_a_sidechain_bus_gets_only_the_main_input() {
    let (d, mut plugin, mut p) = duck(Ducker::without_side());
    assert!(!plugin.has_sidechain() && !p.has_sidechain());
    assert!(p.sidechain_input_mut().is_none());
    assert_eq!(duck_block(&mut p, 0.5, 0.5), 0.5);
    assert_eq!(d.inputs.load(R), 1);
}

#[test]
fn sidechain_buses_open_as_stereo_stay_mono_or_are_left_closed() {
    // 既定で閉じている(チャンネルの無い)バスはステレオで開く
    let (_, _, mut p) = duck(Ducker::new(SpeakerArr::kEmpty));
    assert!(p.sidechain_input_mut().unwrap().1.is_some());
    assert!(duck_block(&mut p, 0.5, 0.5) < 0.1);
    // モノラルのバスはモノラルのまま
    let (_, _, mut p) = duck(Ducker::new(SpeakerArr::kMono));
    assert!(p.sidechain_input_mut().unwrap().1.is_none());
    assert!(duck_block(&mut p, 0.5, 0.5) < 0.1);
    // 開くのを断るものは使わず、メインの入力だけで動く
    let (d, _, mut p) = duck(Ducker::locked(SpeakerArr::kEmpty));
    assert!(p.sidechain_input_mut().is_none() && !d.side_active.load(R));
    assert_eq!(duck_block(&mut p, 0.5, 0.5), 0.5);
}

#[test]
fn a_key_keeps_the_plugin_awake_and_wakes_it() {
    let (d, _plugin, mut p) = duck(Ducker::new(SpeakerArr::kStereo));
    let blocks = 5 * 48_000 / N;
    // メインが無音でも、キーに音がある間は休まない
    for _ in 0..blocks {
        duck_block(&mut p, 0.0, 0.3);
    }
    assert!(!p.idle.asleep);
    assert_eq!(d.calls.load(R), blocks);
    for _ in 0..blocks {
        duck_block(&mut p, 0.0, 0.0);
    }
    assert!(p.idle.asleep, "キーも無音なら休む");
    let before = d.calls.load(R);
    duck_block(&mut p, 0.0, 0.3);
    assert!(!p.idle.asleep);
    assert_eq!(d.calls.load(R), before + 1, "同じブロックから処理する");
}

#[test]
fn feeding_the_sidechain_never_touches_the_heap() {
    let (_, _plugin, mut p) = duck(Ducker::new(SpeakerArr::kStereo));
    let n = heap_uses(|| {
        for k in 0..100 {
            duck_block(&mut p, 0.5, (k % 5) as f32 * 0.1);
        }
        p.clear_input(N);
    });
    assert_eq!(n, 0);
}
