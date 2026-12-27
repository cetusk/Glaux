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
    type Interfaces = (IEditController,);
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
        });
        let editor = ComWrapper::new(Editor {
            values: editor_values,
            sound: sound_values,
            handler: RefCell::new(None),
            echo: AtomicBool::new(false),
            sets: AtomicUsize::new(0),
            state: RefCell::new(b"ui".to_vec()),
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
        main_out: 0,
        events: true,
    };
    let mut p = Vst3Processor::new(
        r.plugin.processor.clone(),
        r.plugin.shared.clone(),
        table,
        layout,
        48_000.0,
        0,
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
    let n = heap_uses(|| {
        for k in 0..200 {
            let x = (k % 10) as f64 / 10.0;
            r.plugin.shared.edits.push(20, x);
            r.plugin.shared.table().unwrap().mark_audio(1);
            p.process(
                128,
                &[
                    on,
                    param(10, x),
                    modulate(10, 0.5 - x),
                    modulate(20, x),
                    NoteMsg::Pressure {
                        time: 9,
                        key: 60,
                        note_id: 1,
                        value: x,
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
}
