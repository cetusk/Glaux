//! VST3 のホスト(バインディングは `vst3` クレート。MIT OR Apache-2.0。VST3 SDK のヘッダーも MIT)。
//!
//! CLAP と同じ使い方になるよう、[`crate::ClapPlugin`] / [`crate::ClapProcessor`] の中身として使う。
//! - プラグイン ID は `vst3:<クラス ID の 32 桁の 16 進>`。パスは `.vst3` のバンドル(か中の実体)
//! - パラメータは正規化値(0〜1)をそのまま「プラグインの単位」として扱う
//! - 値を書き換えない変調は規格に無いので、つまみの基準値とずれを自分で持ち、合わせた値を処理側へ送る([`ParamTable`])。
//!   オートメーションで動いた基準値は、プラグインのスレッドから画面の側(setParamNormalized)へも伝える
//! - プラグインが処理の中で自分から動かした値(`outputParameterChanges`)も基準値にし、同じ道で画面の側へ伝える
//! - 音ごとの変調は、つまみに結び付いたノートエクスプレッションがあるプラグインにだけ送る([`NoteMod`])
//! - 画面での操作(performEdit)はホストが処理側へ渡す決まりなので、ロックの無い輪状の列でオーディオスレッドへ送る
//! - オーディオスレッドでは確保しない(イベント列・パラメータの列・バッファは起動時に確保して使い回す)
//! - 入力も出力も無音が続き、送るノート・パラメータも無いあいだは処理を休む([`Idle`])。CLAP の `Sleep` に当たる
//! - Linux の画面は X11 に埋め込み、プラグインが頼む fd とタイマー(Linux::IRunLoop)をプラグインのスレッドで回す

// VST3 の列挙の型は OS で違う(Windows は i32、ほかは u32)ので、同じ型への変換も残しておく
#![allow(clippy::unnecessary_cast)]

use crate::vst3param::ParamTable;
use crate::{
    ClapError, GuiEvent, HostTransport, NoteMsg, ParamInfo, PluginInfo, MAX_EVENTS, MAX_FRAMES,
};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::{c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
#[cfg(target_os = "linux")]
use vst3::ComRef;
use vst3::Steinberg::Vst::*;
use vst3::Steinberg::*;
use vst3::{Class, ComPtr, ComWrapper, Interface};

// ---- 文字列 ----

fn cstr_field(b: &[char8]) -> String {
    let bytes: Vec<u8> = b
        .iter()
        .take_while(|c| **c != 0)
        .map(|c| *c as u8)
        .collect();
    String::from_utf8_lossy(&bytes).trim().to_owned()
}

fn wstr(b: &[TChar]) -> String {
    let end = b.iter().position(|c| *c == 0).unwrap_or(b.len());
    String::from_utf16_lossy(&b[..end]).trim().to_owned()
}

fn hex_id(cid: &TUID) -> String {
    cid.iter().map(|b| format!("{:02X}", *b as u8)).collect()
}

fn parse_id(id: &str) -> Option<TUID> {
    let h = id.strip_prefix(crate::backend::VST3_PREFIX)?;
    if h.len() != 32 {
        return None;
    }
    let mut out: TUID = [0; 16];
    for (i, o) in out.iter_mut().enumerate() {
        *o = u8::from_str_radix(&h[i * 2..i * 2 + 2], 16).ok()? as i8;
    }
    Some(out)
}

/// プリセットのファイルに書かれる形のクラス ID
fn preset_class_id(cid: &TUID) -> String {
    crate::vstpreset::class_id_text(&cid.map(|b| b as u8), cfg!(windows))
}

/// プラグイン ID(`vst3:…`)から、プリセットのファイルに書かれる形のクラス ID
pub(crate) fn class_id_of(id: &str) -> Option<String> {
    parse_id(id).map(|cid| preset_class_id(&cid))
}

/// 標準の保存場所にある、このプラグインのプリセット(`.vstpreset`)
pub(crate) fn list_presets(id: &str) -> Vec<crate::PresetEntry> {
    parse_id(id).map_or_else(Vec::new, |cid| {
        crate::vstpreset::list(&preset_class_id(&cid))
    })
}

fn err(what: &str) -> ClapError {
    ClapError::Load(format!("VST3: {what}"))
}

// ---- ユニット(つまみの所属) ----

/// ユニットの数の上限(おかしな数を答えるプラグインのため)
const MAX_UNITS: i32 = 4096;
/// 階層の深さの上限(親が輪になっているプラグインのため)
const MAX_UNIT_DEPTH: usize = 16;

/// ユニットの表: ID → (親の ID, 名前)
#[derive(Default)]
struct Units(HashMap<UnitID, (UnitID, String)>);

impl Units {
    /// 画面の側から読む(対応していなければ空)
    fn read(c: &ComPtr<IEditController>) -> Units {
        let Some(u) = c.cast::<IUnitInfo>() else {
            return Units::default();
        };
        let mut out = HashMap::new();
        // SAFETY: 読み取りだけ
        unsafe {
            for i in 0..u.getUnitCount().min(MAX_UNITS) {
                let mut info: UnitInfo = std::mem::zeroed();
                if u.getUnitInfo(i, &mut info) == kResultOk {
                    out.insert(info.id, (info.parentUnitId, wstr(&info.name)));
                }
            }
        }
        Units(out)
    }

    /// 根から `id` までの名前を ` / ` でつないだもの。根(全体を表すだけ)と、親と同じ名前の繰り返しは省く
    fn path(&self, id: UnitID) -> String {
        let mut names: Vec<&str> = Vec::new();
        let mut at = id;
        for _ in 0..MAX_UNIT_DEPTH {
            if at == kRootUnitId {
                break;
            }
            let Some((parent, name)) = self.0.get(&at) else {
                break;
            };
            if !name.is_empty() && names.last() != Some(&name.as_str()) {
                names.push(name);
            }
            if *parent == at || *parent == kNoParentUnitId {
                break;
            }
            at = *parent;
        }
        // ID 0 の下に、もう 1 つ根の名前のユニットを置くプラグインがある(Surge XT)
        let is_root = |n: &&str| ["root", "root unit"].contains(&n.to_lowercase().as_str());
        if names.last().is_some_and(is_root) {
            names.pop();
        }
        names.reverse();
        names.join(" / ")
    }
}

// ---- モジュール(.vst3 の読み込み) ----

struct Module {
    _lib: libloading::Library,
    factory: ComPtr<IPluginFactory>,
}

// SAFETY: モジュールは読み込んだまま使い回す(解放しない)。ファクトリは作るときにだけ使い、
// プラグインの作成はメインスレッドで行う
unsafe impl Send for Module {}
unsafe impl Sync for Module {}

/// バンドルの中の実体のファイル(ファイルが渡されたらそのまま)
pub fn bundle_binary(path: &Path) -> PathBuf {
    if !path.is_dir() {
        return path.to_owned();
    }
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let contents = path.join("Contents");
    #[cfg(target_os = "windows")]
    let candidates = [contents.join("x86_64-win").join(format!("{stem}.vst3"))];
    #[cfg(target_os = "macos")]
    let candidates = [contents.join("MacOS").join(&stem)];
    #[cfg(all(unix, not(target_os = "macos")))]
    let candidates = [
        contents
            .join(format!("{}-linux", std::env::consts::ARCH))
            .join(format!("{stem}.so")),
        contents.join("x86_64-linux").join(format!("{stem}.so")),
    ];
    for c in &candidates {
        if c.is_file() {
            return c.clone();
        }
    }
    // 名前が違うときは、その場所にある最初の実体
    #[cfg(all(unix, not(target_os = "macos")))]
    if let Ok(rd) = std::fs::read_dir(contents.join(format!("{}-linux", std::env::consts::ARCH))) {
        for e in rd.flatten() {
            if e.path().extension().is_some_and(|x| x == "so") {
                return e.path();
            }
        }
    }
    candidates[0].clone()
}

/// 読み込んだ `.vst3` をプロセス内で使い回す(外さない理由は [`crate::scan_cache`])。
fn load_module(path: &Path) -> Result<Arc<Module>, ClapError> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, Arc<Module>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut map = cache.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(m) = map.get(path) {
        return Ok(m.clone());
    }
    let m = crate::load_noted(path, || open_module(path)).map(Arc::new)?;
    map.insert(path.to_owned(), m.clone());
    Ok(m)
}

fn open_module(path: &Path) -> Result<Module, ClapError> {
    let bin = bundle_binary(path);
    // SAFETY: ユーザーが入れた VST3 のプラグインを読み込む(プラグインのコードを実行する)
    let lib = unsafe { load_library(&bin) }
        .map_err(|e| err(&format!("{} を読み込めません: {e}", bin.display())))?;
    // SAFETY: VST3 の決まりの入口(GetPluginFactory はファクトリを参照 1 つ付きで返す)
    let factory = unsafe {
        let get: libloading::Symbol<unsafe extern "system" fn() -> *mut IPluginFactory> = lib
            .get(b"GetPluginFactory\0")
            .map_err(|e| err(&format!("GetPluginFactory がありません: {e}")))?;
        ComPtr::from_raw(get()).ok_or_else(|| err("ファクトリを作れません"))?
    };
    Ok(Module { _lib: lib, factory })
}

/// 実体を読み込み、OS ごとの初期化(Linux は ModuleEntry、Windows は InitDll)を呼ぶ
unsafe fn load_library(bin: &Path) -> Result<libloading::Library, String> {
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let lib = libloading::os::unix::Library::open(
            Some(bin),
            libloading::os::unix::RTLD_NOW | libloading::os::unix::RTLD_LOCAL,
        )
        .map_err(|e| e.to_string())?;
        let handle = lib.into_raw();
        let lib = libloading::os::unix::Library::from_raw(handle);
        if let Ok(entry) = lib.get::<unsafe extern "C" fn(*mut c_void) -> bool>(b"ModuleEntry\0") {
            if !entry(handle) {
                return Err("ModuleEntry が失敗しました".into());
            }
        }
        Ok(lib.into())
    }
    #[cfg(not(all(unix, not(target_os = "macos"))))]
    {
        let lib = libloading::Library::new(bin).map_err(|e| e.to_string())?;
        #[cfg(windows)]
        if let Ok(init) = lib.get::<unsafe extern "system" fn() -> bool>(b"InitDll\0") {
            init();
        }
        Ok(lib)
    }
}

/// `.vst3` 1 つに入っているプラグイン(音声のモジュール)の一覧。
pub fn describe(path: &Path) -> Result<Vec<PluginInfo>, ClapError> {
    let m = load_module(path)?;
    let f = &m.factory;
    // SAFETY: ファクトリの読み取りだけ(構造体は 0 埋めで渡す)
    unsafe {
        let mut finfo: PFactoryInfo = std::mem::zeroed();
        let factory_vendor = if f.getFactoryInfo(&mut finfo) == kResultOk {
            cstr_field(&finfo.vendor)
        } else {
            String::new()
        };
        let f2 = f.cast::<IPluginFactory2>();
        let mut out = Vec::new();
        for i in 0..f.countClasses() {
            let (cid, category, name, vendor, version, subs) = match &f2 {
                Some(f2) => {
                    let mut c: PClassInfo2 = std::mem::zeroed();
                    if f2.getClassInfo2(i, &mut c) != kResultOk {
                        continue;
                    }
                    (
                        c.cid,
                        cstr_field(&c.category),
                        cstr_field(&c.name),
                        cstr_field(&c.vendor),
                        cstr_field(&c.version),
                        cstr_field(&c.subCategories),
                    )
                }
                None => {
                    let mut c: PClassInfo = std::mem::zeroed();
                    if f.getClassInfo(i, &mut c) != kResultOk {
                        continue;
                    }
                    (
                        c.cid,
                        cstr_field(&c.category),
                        cstr_field(&c.name),
                        String::new(),
                        String::new(),
                        String::new(),
                    )
                }
            };
            if category != "Audio Module Class" {
                continue;
            }
            out.push(PluginInfo {
                id: format!("{}{}", crate::backend::VST3_PREFIX, hex_id(&cid)),
                name,
                vendor: if vendor.is_empty() {
                    factory_vendor.clone()
                } else {
                    vendor
                },
                version,
                path: path.to_owned(),
                features: features_of(&subs),
            });
        }
        Ok(out)
    }
}

/// VST3 の subCategories(`Instrument|Synth`・`Fx|Delay`)を CLAP の特徴タグに
fn features_of(subs: &str) -> Vec<String> {
    let parts: Vec<String> = subs
        .split('|')
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    let mut out = vec!["vst3".to_owned()];
    if parts.iter().any(|p| p.starts_with("instrument")) {
        out.push("instrument".into());
    }
    if parts.iter().any(|p| p == "fx" || p.starts_with("fx")) {
        out.push("audio-effect".into());
    }
    if !out.iter().any(|f| f == "instrument" || f == "audio-effect") {
        out.push("audio-effect".into());
    }
    for p in parts {
        if !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

// ---- ホストとプラグインの間で共有する状態 ----

/// 画面での操作をオーディオスレッドへ送る列(ロック無し。積むのはメインスレッド、取るのはオーディオスレッド)
struct ParamRing {
    ids: Box<[AtomicU32]>,
    values: Box<[AtomicU64]>,
    head: AtomicUsize,
    tail: AtomicUsize,
}

const RING: usize = 1024;

impl ParamRing {
    fn new() -> Self {
        ParamRing {
            ids: (0..RING).map(|_| AtomicU32::new(0)).collect(),
            values: (0..RING).map(|_| AtomicU64::new(0)).collect(),
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
        }
    }

    fn push(&self, id: u32, v: f64) {
        let h = self.head.load(Ordering::Relaxed);
        if h.wrapping_sub(self.tail.load(Ordering::Acquire)) >= RING {
            return;
        }
        self.ids[h % RING].store(id, Ordering::Relaxed);
        self.values[h % RING].store(v.to_bits(), Ordering::Relaxed);
        self.head.store(h.wrapping_add(1), Ordering::Release);
    }

    fn pop(&self) -> Option<(u32, f64)> {
        let t = self.tail.load(Ordering::Relaxed);
        if t == self.head.load(Ordering::Acquire) {
            return None;
        }
        let id = self.ids[t % RING].load(Ordering::Relaxed);
        let v = f64::from_bits(self.values[t % RING].load(Ordering::Relaxed));
        self.tail.store(t.wrapping_add(1), Ordering::Release);
        Some((id, v))
    }
}

struct Shared {
    edits: ParamRing,
    /// つまみの基準値と変調のずれ(起動時か、状態を読み込んだときに作る)。
    /// 差し替えと取り出しはプラグインのスレッドだけ(オーディオスレッドは起動時に受け取ったものを使う)
    table: RwLock<Option<Arc<ParamTable>>>,
    /// ホストから画面の側へ値を伝えている最中(その間のプラグインからの知らせは、画面での操作ではない)
    syncing: AtomicBool,
    /// プラグインが自分で値を変えたので、基準値を読み直す
    reread: AtomicBool,
    dirty: AtomicBool,
    /// プラグインが処理の中で自分のつまみを動かした(落ち着いてから `dirty` にする)
    output_moved: AtomicBool,
    restart: AtomicBool,
    /// プラグインが申告した処理の遅れ(サンプル)。プラグインのスレッドが読んで置き、処理窓口が毎ブロック見る
    latency: AtomicU32,
    /// 遅れが変わったと知らせてきたので読み直す
    latency_stale: AtomicBool,
    /// プラグインが頼んだ画面の大きさ(幅 << 32 | 高さ。0 = なし)
    requested_size: AtomicU64,
    /// 画面を開いている(画面の鍵盤はホストを通らずに鳴り、処理が来ないと固まるものもあるので、休ませない)
    gui: AtomicBool,
    /// 休ませない操作(状態の読み書き)の最中の数
    holds: AtomicU32,
    /// 休んでいたら起こす(操作のあと、処理側が読んで消す)
    wake: AtomicBool,
    /// プラグインが申告した残響の長さ(`getTailSamples`。0 = なし・未申告、`kInfiniteTail` = 終わらない)。
    /// オーディオスレッドから尋ねないよう、プラグインのスレッドで読んでおく
    tail: AtomicU32,
    /// パラメータを送ったので残響の長さを読み直す(読み直すまでは休ませない)
    tail_stale: AtomicBool,
}

impl Shared {
    fn new() -> Self {
        Shared {
            edits: ParamRing::new(),
            table: RwLock::new(None),
            syncing: AtomicBool::new(false),
            reread: AtomicBool::new(false),
            dirty: AtomicBool::new(false),
            output_moved: AtomicBool::new(false),
            restart: AtomicBool::new(false),
            latency: AtomicU32::new(0),
            latency_stale: AtomicBool::new(false),
            requested_size: AtomicU64::new(0),
            gui: AtomicBool::new(false),
            holds: AtomicU32::new(0),
            wake: AtomicBool::new(false),
            tail: AtomicU32::new(0),
            tail_stale: AtomicBool::new(false),
        }
    }

    fn table(&self) -> Option<Arc<ParamTable>> {
        self.table.try_read().ok().and_then(|t| t.clone())
    }

    fn set_table(&self, t: Arc<ParamTable>) {
        *self.table.write().unwrap_or_else(|e| e.into_inner()) = Some(t);
    }

    /// ホストから画面の側へ値を伝える間の印を付けて `f` を呼ぶ
    fn while_syncing(&self, f: impl FnOnce()) {
        self.syncing.store(true, Ordering::Release);
        f();
        self.syncing.store(false, Ordering::Release);
    }

    /// 戻り値を持っているあいだ、処理を休ませない
    fn keep_awake(&self) -> KeepAwake<'_> {
        self.holds.fetch_add(1, Ordering::AcqRel);
        KeepAwake(self)
    }
}

struct KeepAwake<'a>(&'a Shared);

impl Drop for KeepAwake<'_> {
    fn drop(&mut self) {
        self.0.wake.store(true, Ordering::Release);
        self.0.holds.fetch_sub(1, Ordering::AcqRel);
    }
}

/// 残響の長さを尋ねて覚える(プラグインのスレッドで呼ぶ)
fn read_tail(processor: &ComPtr<IAudioProcessor>, shared: &Shared) {
    // 尋ねている間に送ったパラメータは、次の読み直しで拾う
    shared.tail_stale.store(false, Ordering::Release);
    // SAFETY: 読み取りだけ
    let tail = unsafe { processor.getTailSamples() };
    shared.tail.store(tail, Ordering::Release);
}

/// 処理の遅れを尋ねて覚える(プラグインのスレッドで呼ぶ)
fn read_latency(processor: &ComPtr<IAudioProcessor>, shared: &Shared) {
    // 尋ねている間に届いた知らせは、次の読み直しで拾う
    shared.latency_stale.store(false, Ordering::Release);
    // SAFETY: 読み取りだけ
    let latency = unsafe { processor.getLatencySamples() };
    shared.latency.store(latency, Ordering::Release);
}

// ---- ホスト側の COM のオブジェクト ----

#[cfg(target_os = "linux")]
#[derive(Default)]
struct RunLoop {
    fds: Vec<(ComPtr<Linux::IEventHandler>, i32)>,
    timers: Vec<(
        ComPtr<Linux::ITimerHandler>,
        std::time::Duration,
        std::time::Instant,
    )>,
}

/// ホストの窓口(IHostApplication・IComponentHandler・IPlugFrame)
struct HostContext {
    shared: Arc<Shared>,
}

impl Class for HostContext {
    type Interfaces = (IHostApplication, IComponentHandler, IPlugFrame);
}

/// イベントループを回すスレッド(エンジンのプラグインのスレッド)で作ったインスタンスの画面の枠:
/// IPlugFrame に加えて Linux::IRunLoop を出し、プラグインが頼む fd とタイマーをそのスレッドで回す。
/// 回さないスレッドのインスタンスには出さない(出すと JUCE 製などが自前のメッセージのスレッドを使わず、処理が止まる)
#[cfg(target_os = "linux")]
struct LoopFrame {
    shared: Arc<Shared>,
    run_loop: Mutex<RunLoop>,
}

#[cfg(target_os = "linux")]
impl Class for LoopFrame {
    type Interfaces = (IPlugFrame, Linux::IRunLoop);
}

/// プラグインが頼んだ画面の大きさを覚える(実際の大きさは gui_tick で変える)
fn request_resize(shared: &Shared, new_size: *mut ViewRect) -> tresult {
    // SAFETY: プラグインが渡した矩形を読むだけ
    let Some(r) = (unsafe { new_size.as_ref() }) else {
        return kInvalidArgument;
    };
    let w = (r.right - r.left).max(1) as u64;
    let h = (r.bottom - r.top).max(1) as u64;
    shared
        .requested_size
        .store((w << 32) | h, Ordering::Release);
    kResultOk
}

#[cfg(target_os = "linux")]
impl IPlugFrameTrait for LoopFrame {
    unsafe fn resizeView(&self, _view: *mut IPlugView, new_size: *mut ViewRect) -> tresult {
        request_resize(&self.shared, new_size)
    }
}

fn copy_wstring(src: &str, dst: &mut [TChar]) {
    let mut n = 0;
    for (d, s) in dst.iter_mut().zip(src.encode_utf16()) {
        *d = s;
        n += 1;
    }
    if let Some(z) = dst.get_mut(n.min(dst.len().saturating_sub(1))) {
        *z = 0;
    }
}

/// 作ったオブジェクトから、頼まれたインターフェースを取り出して渡す
unsafe fn hand_out(unk: ComPtr<FUnknown>, iid: *const TUID, obj: *mut *mut c_void) -> tresult {
    let p = unk.as_ptr();
    ((*(*p).vtbl).queryInterface)(p, iid, obj)
}

impl IHostApplicationTrait for HostContext {
    unsafe fn getName(&self, name: *mut String128) -> tresult {
        copy_wstring("Glaux", &mut *name);
        kResultOk
    }

    unsafe fn createInstance(
        &self,
        cid: *mut TUID,
        iid: *mut TUID,
        obj: *mut *mut c_void,
    ) -> tresult {
        let cid = *(cid as *const vst3::com_scrape_types::Guid);
        if cid == IMessage::IID {
            if let Some(u) = ComWrapper::new(HostMessage::new()).to_com_ptr::<FUnknown>() {
                return hand_out(u, iid, obj);
            }
        } else if cid == IAttributeList::IID {
            if let Some(u) = ComWrapper::new(HostAttributes::default()).to_com_ptr::<FUnknown>() {
                return hand_out(u, iid, obj);
            }
        }
        *obj = std::ptr::null_mut();
        kResultFalse
    }
}

impl IComponentHandlerTrait for HostContext {
    unsafe fn beginEdit(&self, _id: ParamID) -> tresult {
        kResultOk
    }

    unsafe fn performEdit(&self, id: ParamID, value: ParamValue) -> tresult {
        // ホストが伝えた値をそのまま知らせ返すプラグインがある。操作として積むと、古い値が処理側へ戻ってしまう
        if self.shared.syncing.load(Ordering::Acquire) {
            return kResultOk;
        }
        if let Some(t) = self.shared.table() {
            if let Some(i) = t.index(id) {
                t.set_base(i, value);
            }
        }
        self.shared.edits.push(id, value);
        self.shared.dirty.store(true, Ordering::Release);
        kResultOk
    }

    unsafe fn endEdit(&self, _id: ParamID) -> tresult {
        if self.shared.syncing.load(Ordering::Acquire) {
            return kResultOk;
        }
        self.shared.dirty.store(true, Ordering::Release);
        kResultOk
    }

    unsafe fn restartComponent(&self, flags: int32) -> tresult {
        let f = flags as u32;
        // 中身が変わった知らせなので、休んでいたら起こして残響の長さも読み直す
        self.shared.tail_stale.store(true, Ordering::Release);
        self.shared.wake.store(true, Ordering::Release);
        let restart = (RestartFlags_::kLatencyChanged
            | RestartFlags_::kReloadComponent
            | RestartFlags_::kIoChanged) as u32;
        if f & RestartFlags_::kLatencyChanged as u32 != 0 {
            // 決まりでは起動し直してから尋ねるが、もう新しい値を答えるなら先に反映する
            self.shared.latency_stale.store(true, Ordering::Release);
        }
        if f & restart != 0 {
            self.shared.restart.store(true, Ordering::Release);
        }
        if f & RestartFlags_::kParamValuesChanged as u32 != 0
            && !self.shared.syncing.load(Ordering::Acquire)
        {
            self.shared.reread.store(true, Ordering::Release);
            self.shared.dirty.store(true, Ordering::Release);
        }
        kResultOk
    }
}

impl IPlugFrameTrait for HostContext {
    unsafe fn resizeView(&self, _view: *mut IPlugView, new_size: *mut ViewRect) -> tresult {
        request_resize(&self.shared, new_size)
    }
}

#[cfg(target_os = "linux")]
impl Linux::IRunLoopTrait for LoopFrame {
    unsafe fn registerEventHandler(
        &self,
        handler: *mut Linux::IEventHandler,
        fd: Linux::FileDescriptor,
    ) -> tresult {
        let Some(h) = ComRef::from_raw(handler) else {
            return kInvalidArgument;
        };
        let mut rl = self.run_loop.lock().unwrap_or_else(|e| e.into_inner());
        rl.fds.push((h.to_com_ptr(), fd));
        kResultOk
    }

    unsafe fn unregisterEventHandler(&self, handler: *mut Linux::IEventHandler) -> tresult {
        let mut rl = self.run_loop.lock().unwrap_or_else(|e| e.into_inner());
        rl.fds.retain(|(h, _)| h.as_ptr() != handler);
        kResultOk
    }

    unsafe fn registerTimer(
        &self,
        handler: *mut Linux::ITimerHandler,
        milliseconds: Linux::TimerInterval,
    ) -> tresult {
        let Some(h) = ComRef::from_raw(handler) else {
            return kInvalidArgument;
        };
        let period = std::time::Duration::from_millis(milliseconds.max(1));
        let mut rl = self.run_loop.lock().unwrap_or_else(|e| e.into_inner());
        rl.timers
            .push((h.to_com_ptr(), period, std::time::Instant::now() + period));
        kResultOk
    }

    unsafe fn unregisterTimer(&self, handler: *mut Linux::ITimerHandler) -> tresult {
        let mut rl = self.run_loop.lock().unwrap_or_else(|e| e.into_inner());
        rl.timers.retain(|(h, _, _)| h.as_ptr() != handler);
        kResultOk
    }
}

/// プラグインどうしのやりとり(IConnectionPoint)に使う伝言(IMessage)
struct HostMessage {
    id: Mutex<CString>,
    attrs: ComWrapper<HostAttributes>,
}

impl HostMessage {
    fn new() -> Self {
        HostMessage {
            id: Mutex::new(CString::default()),
            attrs: ComWrapper::new(HostAttributes::default()),
        }
    }
}

impl Class for HostMessage {
    type Interfaces = (IMessage,);
}

impl IMessageTrait for HostMessage {
    unsafe fn getMessageID(&self) -> FIDString {
        self.id.lock().unwrap_or_else(|e| e.into_inner()).as_ptr()
    }

    unsafe fn setMessageID(&self, id: FIDString) {
        if !id.is_null() {
            *self.id.lock().unwrap_or_else(|e| e.into_inner()) = CStr::from_ptr(id).to_owned();
        }
    }

    unsafe fn getAttributes(&self) -> *mut IAttributeList {
        self.attrs
            .as_com_ref::<IAttributeList>()
            .map_or(std::ptr::null_mut(), |r| r.as_ptr())
    }
}

enum Attr {
    Int(i64),
    Float(f64),
    Str(Vec<u16>),
    Bin(Vec<u8>),
}

#[derive(Default)]
struct HostAttributes {
    map: Mutex<HashMap<CString, Attr>>,
}

impl Class for HostAttributes {
    type Interfaces = (IAttributeList,);
}

unsafe fn attr_key(id: IAttributeList_::AttrID) -> Option<CString> {
    (!id.is_null()).then(|| CStr::from_ptr(id).to_owned())
}

impl IAttributeListTrait for HostAttributes {
    unsafe fn setInt(&self, id: IAttributeList_::AttrID, value: int64) -> tresult {
        let Some(k) = attr_key(id) else {
            return kInvalidArgument;
        };
        self.map
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(k, Attr::Int(value));
        kResultOk
    }

    unsafe fn getInt(&self, id: IAttributeList_::AttrID, value: *mut int64) -> tresult {
        let Some(k) = attr_key(id) else {
            return kInvalidArgument;
        };
        match self.map.lock().unwrap_or_else(|e| e.into_inner()).get(&k) {
            Some(Attr::Int(v)) => {
                *value = *v;
                kResultOk
            }
            _ => kResultFalse,
        }
    }

    unsafe fn setFloat(&self, id: IAttributeList_::AttrID, value: f64) -> tresult {
        let Some(k) = attr_key(id) else {
            return kInvalidArgument;
        };
        self.map
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(k, Attr::Float(value));
        kResultOk
    }

    unsafe fn getFloat(&self, id: IAttributeList_::AttrID, value: *mut f64) -> tresult {
        let Some(k) = attr_key(id) else {
            return kInvalidArgument;
        };
        match self.map.lock().unwrap_or_else(|e| e.into_inner()).get(&k) {
            Some(Attr::Float(v)) => {
                *value = *v;
                kResultOk
            }
            _ => kResultFalse,
        }
    }

    unsafe fn setString(&self, id: IAttributeList_::AttrID, string: *const TChar) -> tresult {
        let Some(k) = attr_key(id) else {
            return kInvalidArgument;
        };
        if string.is_null() {
            return kInvalidArgument;
        }
        let mut v = Vec::new();
        let mut i = 0;
        while *string.add(i) != 0 {
            v.push(*string.add(i));
            i += 1;
        }
        v.push(0);
        self.map
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(k, Attr::Str(v));
        kResultOk
    }

    unsafe fn getString(
        &self,
        id: IAttributeList_::AttrID,
        string: *mut TChar,
        size_in_bytes: uint32,
    ) -> tresult {
        let Some(k) = attr_key(id) else {
            return kInvalidArgument;
        };
        match self.map.lock().unwrap_or_else(|e| e.into_inner()).get(&k) {
            Some(Attr::Str(v)) => {
                let n = (size_in_bytes as usize / 2).min(v.len());
                if n == 0 {
                    return kResultFalse;
                }
                std::ptr::copy_nonoverlapping(v.as_ptr(), string, n);
                *string.add(n - 1) = 0;
                kResultOk
            }
            _ => kResultFalse,
        }
    }

    unsafe fn setBinary(
        &self,
        id: IAttributeList_::AttrID,
        data: *const c_void,
        size_in_bytes: uint32,
    ) -> tresult {
        let Some(k) = attr_key(id) else {
            return kInvalidArgument;
        };
        let bytes = if data.is_null() {
            vec![]
        } else {
            std::slice::from_raw_parts(data as *const u8, size_in_bytes as usize).to_vec()
        };
        self.map
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(k, Attr::Bin(bytes));
        kResultOk
    }

    unsafe fn getBinary(
        &self,
        id: IAttributeList_::AttrID,
        data: *mut *const c_void,
        size_in_bytes: *mut uint32,
    ) -> tresult {
        let Some(k) = attr_key(id) else {
            return kInvalidArgument;
        };
        match self.map.lock().unwrap_or_else(|e| e.into_inner()).get(&k) {
            // 中身は属性の一覧が生きている間そのまま(差し替えるまで動かない)
            Some(Attr::Bin(v)) => {
                *data = v.as_ptr() as *const c_void;
                *size_in_bytes = v.len() as u32;
                kResultOk
            }
            _ => kResultFalse,
        }
    }
}

/// 状態の読み書きに使うメモリの流れ(IBStream)
#[derive(Default)]
struct MemStream {
    data: RefCell<Vec<u8>>,
    pos: Cell<usize>,
}

impl Class for MemStream {
    type Interfaces = (IBStream,);
}

impl IBStreamTrait for MemStream {
    unsafe fn read(&self, buffer: *mut c_void, num_bytes: int32, num_read: *mut int32) -> tresult {
        let data = self.data.borrow();
        let pos = self.pos.get().min(data.len());
        let n = (num_bytes.max(0) as usize).min(data.len() - pos);
        std::ptr::copy_nonoverlapping(data.as_ptr().add(pos), buffer as *mut u8, n);
        self.pos.set(pos + n);
        if !num_read.is_null() {
            *num_read = n as int32;
        }
        kResultOk
    }

    unsafe fn write(
        &self,
        buffer: *mut c_void,
        num_bytes: int32,
        num_written: *mut int32,
    ) -> tresult {
        let n = num_bytes.max(0) as usize;
        let mut data = self.data.borrow_mut();
        let pos = self.pos.get();
        if data.len() < pos + n {
            data.resize(pos + n, 0);
        }
        std::ptr::copy_nonoverlapping(buffer as *const u8, data.as_mut_ptr().add(pos), n);
        self.pos.set(pos + n);
        if !num_written.is_null() {
            *num_written = n as int32;
        }
        kResultOk
    }

    unsafe fn seek(&self, pos: int64, mode: int32, result: *mut int64) -> tresult {
        let len = self.data.borrow().len() as i64;
        let base = match mode as u32 {
            m if m == IBStream_::IStreamSeekMode_::kIBSeekCur as u32 => self.pos.get() as i64,
            m if m == IBStream_::IStreamSeekMode_::kIBSeekEnd as u32 => len,
            _ => 0,
        };
        let p = (base + pos).max(0);
        self.pos.set(p as usize);
        if !result.is_null() {
            *result = p;
        }
        kResultOk
    }

    unsafe fn tell(&self, pos: *mut int64) -> tresult {
        if !pos.is_null() {
            *pos = self.pos.get() as int64;
        }
        kResultOk
    }
}

fn stream_with(bytes: &[u8]) -> ComWrapper<MemStream> {
    ComWrapper::new(MemStream {
        data: RefCell::new(bytes.to_vec()),
        pos: Cell::new(0),
    })
}

fn stream_ptr(s: &ComWrapper<MemStream>) -> *mut IBStream {
    s.as_com_ref::<IBStream>()
        .map_or(std::ptr::null_mut(), |r| r.as_ptr())
}

// ---- 処理に渡すイベント列・パラメータの列(オーディオスレッドで確保しない) ----

struct EventList {
    events: RefCell<Vec<Event>>,
}

impl Class for EventList {
    type Interfaces = (IEventList,);
}

impl IEventListTrait for EventList {
    unsafe fn getEventCount(&self) -> int32 {
        self.events.borrow().len() as int32
    }

    unsafe fn getEvent(&self, index: int32, e: *mut Event) -> tresult {
        match self.events.borrow().get(index.max(0) as usize) {
            Some(ev) if !e.is_null() => {
                *e = *ev;
                kResultOk
            }
            _ => kInvalidArgument,
        }
    }

    unsafe fn addEvent(&self, e: *mut Event) -> tresult {
        let mut v = self.events.borrow_mut();
        if e.is_null() || v.len() >= v.capacity() {
            return kResultFalse;
        }
        v.push(*e);
        kResultOk
    }
}

const MAX_PARAM_QUEUES: usize = 64;
const MAX_POINTS: usize = 64;

struct ParamQueue {
    id: Cell<u32>,
    points: RefCell<Vec<(i32, f64)>>,
    /// 点がいっぱいのとき、断らずに最後の点を新しい値に置き換える(最後の値だけが要る、プラグインからの出力用)
    keep_last: bool,
}

impl Class for ParamQueue {
    type Interfaces = (IParamValueQueue,);
}

impl IParamValueQueueTrait for ParamQueue {
    unsafe fn getParameterId(&self) -> ParamID {
        self.id.get()
    }

    unsafe fn getPointCount(&self) -> int32 {
        self.points.borrow().len() as int32
    }

    unsafe fn getPoint(&self, index: int32, offset: *mut int32, value: *mut ParamValue) -> tresult {
        match self.points.borrow().get(index.max(0) as usize) {
            Some((o, v)) => {
                *offset = *o;
                *value = *v;
                kResultOk
            }
            None => kInvalidArgument,
        }
    }

    unsafe fn addPoint(&self, offset: int32, value: ParamValue, index: *mut int32) -> tresult {
        let mut p = self.points.borrow_mut();
        if p.len() >= MAX_POINTS {
            return match p.last_mut().filter(|l| self.keep_last && l.0 <= offset) {
                Some(last) => {
                    *last = (offset, value);
                    if !index.is_null() {
                        *index = (MAX_POINTS - 1) as int32;
                    }
                    kResultOk
                }
                None => kResultFalse,
            };
        }
        // 位置の順に並べる(同じ位置なら後の値で上書き)
        match p.iter().position(|(o, _)| *o >= offset) {
            Some(i) if p[i].0 == offset => p[i].1 = value,
            Some(i) => p.insert(i, (offset, value)),
            None => p.push((offset, value)),
        }
        if !index.is_null() {
            *index = (p.len() - 1) as int32;
        }
        kResultOk
    }
}

struct ParamChanges {
    queues: Vec<ComWrapper<ParamQueue>>,
    used: Cell<usize>,
}

impl Class for ParamChanges {
    type Interfaces = (IParameterChanges,);
}

impl ParamChanges {
    /// `keep_last` = プラグインからの出力用([`ParamQueue::keep_last`])
    fn new(keep_last: bool) -> Self {
        ParamChanges {
            queues: (0..MAX_PARAM_QUEUES)
                .map(|_| {
                    ComWrapper::new(ParamQueue {
                        id: Cell::new(0),
                        points: RefCell::new(Vec::with_capacity(MAX_POINTS)),
                        keep_last,
                    })
                })
                .collect(),
            used: Cell::new(0),
        }
    }

    fn clear(&self) {
        for q in &self.queues[..self.used.get()] {
            q.points.borrow_mut().clear();
        }
        self.used.set(0);
    }

    /// 点を足す。列か点の数がいっぱいで入らなければ false
    fn add(&self, id: u32, offset: i32, value: f64) -> bool {
        let n = self.used.get();
        let q = match self.queues[..n].iter().find(|q| q.id.get() == id) {
            Some(q) => q,
            None if n < self.queues.len() => {
                self.queues[n].id.set(id);
                self.used.set(n + 1);
                &self.queues[n]
            }
            None => return false,
        };
        // SAFETY: 自分のキューに点を足すだけ
        unsafe { q.addPoint(offset, value.clamp(0.0, 1.0), std::ptr::null_mut()) == kResultOk }
    }
}

impl IParameterChangesTrait for ParamChanges {
    unsafe fn getParameterCount(&self) -> int32 {
        self.used.get() as int32
    }

    unsafe fn getParameterData(&self, index: int32) -> *mut IParamValueQueue {
        if index < 0 || index as usize >= self.used.get() {
            return std::ptr::null_mut();
        }
        self.queues[index as usize]
            .as_com_ref::<IParamValueQueue>()
            .map_or(std::ptr::null_mut(), |r| r.as_ptr())
    }

    unsafe fn addParameterData(
        &self,
        id: *const ParamID,
        index: *mut int32,
    ) -> *mut IParamValueQueue {
        if id.is_null() {
            return std::ptr::null_mut();
        }
        let n = self.used.get();
        let i = match self.queues[..n].iter().position(|q| q.id.get() == *id) {
            Some(i) => i,
            None if n < self.queues.len() => {
                self.queues[n].id.set(*id);
                self.used.set(n + 1);
                n
            }
            None => return std::ptr::null_mut(),
        };
        if !index.is_null() {
            *index = i as int32;
        }
        self.getParameterData(i as int32)
    }
}

// ---- プラグイン(メインスレッド側) ----

/// バスの構成(各バスのチャンネル数と、メインのバス)
#[derive(Clone)]
struct Layout {
    ins: Vec<u32>,
    outs: Vec<u32>,
    main_in: Option<usize>,
    /// 外部サイドチェインの入力(補助のバス)
    side_in: Option<usize>,
    main_out: usize,
    events: bool,
}

/// 入力の音声バスから、(メイン, 外部サイドチェイン = 最初の補助のバス)を選ぶ。
/// メインの入力が無いもの(音源など)の補助のバスは使わない
fn pick_inputs(infos: &[Option<BusInfo>]) -> (Option<usize>, Option<usize>) {
    let find = |kind: i32| {
        infos
            .iter()
            .position(|b| b.as_ref().is_some_and(|b| b.busType == kind))
    };
    let main = find(BusTypes_::kMain as i32);
    (main, main.and_then(|_| find(BusTypes_::kAux as i32)))
}

/// プラグインに渡すホストの窓口の一式
struct Host {
    shared: Arc<Shared>,
    context: ComWrapper<HostContext>,
    #[cfg(target_os = "linux")]
    loop_frame: Option<ComWrapper<LoopFrame>>,
}

impl Host {
    fn new() -> Self {
        let shared = Arc::new(Shared::new());
        Host {
            context: ComWrapper::new(HostContext {
                shared: shared.clone(),
            }),
            #[cfg(target_os = "linux")]
            loop_frame: crate::host::runs_event_loop().then(|| {
                ComWrapper::new(LoopFrame {
                    shared: shared.clone(),
                    run_loop: Mutex::new(RunLoop::default()),
                })
            }),
            shared,
        }
    }
}

/// 鳴らしている間に渡した状態が、プラグインの中で済むのを待っている
struct Loading {
    /// 状態の中身より優先する基準値
    bases: Vec<(u32, f64)>,
    since: std::time::Instant,
}

/// 渡した状態が済んだとみなすまでの、処理の回数と時間。受け取るだけ受け取って、次の処理のときに中身を
/// 入れ替えるプラグイン(Surge XT など)があり、渡した直後に読める値はまだ前のもの
const LOAD_BLOCKS: u64 = 3;
const LOAD_TIME: std::time::Duration = std::time::Duration::from_millis(50);

/// プラグインが処理の中で動かしたつまみが、これだけ止まったら「状態が変わった」とする。
/// 鳴っている間ずっと動かし続けるものがあり、動くたびに保存すると曲の履歴があふれる
const OUTPUT_SETTLE: std::time::Duration = std::time::Duration::from_millis(500);

/// つまみに結び付いたノートエクスプレッション。1 音ごとの変調は、これを通して送る
#[derive(Clone, Copy, Debug, PartialEq)]
struct NoteMod {
    param: u32,
    type_id: NoteExpressionTypeID,
    /// 何もしない値と、範囲
    default: f64,
    min: f64,
    max: f64,
    /// 値がつまみの位置そのもの(違えば、つまみの位置からのずれ)
    absolute: bool,
    /// ずれ 1.0 あたりの値の動き(両側に振れるものは中央から半分ずつ)
    scale: f64,
}

impl NoteMod {
    /// `i` = プラグインが答えた情報。つまみに結び付いていない・途中で動かせない・決まった単位を持つものは使わない
    fn from_info(i: &NoteExpressionTypeInfo) -> Option<NoteMod> {
        use NoteExpressionTypeInfo_::NoteExpressionTypeFlags_ as F;
        let has =
            |f: NoteExpressionTypeInfo_::NoteExpressionTypeFlags| i.flags as u32 & f as u32 != 0;
        // 音程(±120 半音)と音量(4 倍まで)は値の意味が決まっていて、つまみの位置とは合わない
        let fixed = [
            NoteExpressionTypeIDs_::kTuningTypeID as NoteExpressionTypeID,
            NoteExpressionTypeIDs_::kVolumeTypeID as NoteExpressionTypeID,
        ];
        if !has(F::kAssociatedParameterIDValid) || has(F::kIsOneShot) || fixed.contains(&i.typeId) {
            return None;
        }
        let d = &i.valueDesc;
        // 範囲を書かないプラグインは 0〜1 とみなす
        let (min, max) = if d.minimum < d.maximum {
            (d.minimum.clamp(0.0, 1.0), d.maximum.clamp(0.0, 1.0))
        } else {
            (0.0, 1.0)
        };
        Some(NoteMod {
            param: i.associatedParameterId,
            type_id: i.typeId,
            default: if d.defaultValue.is_finite() {
                d.defaultValue
            } else {
                0.0
            },
            min,
            max,
            absolute: has(F::kIsAbsolute),
            scale: if has(F::kIsBipolar) { 0.5 } else { 1.0 },
        })
    }

    /// つまみの基準値 `base` から `amount` ずらす値
    fn value(&self, base: f64, amount: f64) -> f64 {
        let v = if self.absolute {
            base + amount
        } else {
            self.default + amount * self.scale
        };
        v.clamp(self.min, self.max)
    }
}

pub struct Vst3Plugin {
    /// 読み込んだ `.vst3`(使っている間は手放さない。試験の偽のプラグインには無い)
    _module: Option<Arc<Module>>,
    cid: TUID,
    /// プラグインが参照する窓口(画面の枠・Linux の run loop にも使う)
    #[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
    host: ComWrapper<HostContext>,
    shared: Arc<Shared>,
    component: ComPtr<IComponent>,
    processor: ComPtr<IAudioProcessor>,
    controller: Option<ComPtr<IEditController>>,
    /// 処理と編集が別のオブジェクトのとき、互いにつないだ点
    connection: Option<(ComPtr<IConnectionPoint>, ComPtr<IConnectionPoint>)>,
    separate_controller: bool,
    loading: Option<Loading>,
    /// プラグインが処理の中でつまみを最後に動かした時刻(落ち着くのを待っている間だけ)
    output_since: Option<std::time::Instant>,
    /// イベントループのスレッドで作ったときの画面の枠(Linux::IRunLoop を出す)
    #[cfg(target_os = "linux")]
    loop_frame: Option<ComWrapper<LoopFrame>>,
    active: bool,
    view: Option<ComPtr<IPlugView>>,
    #[cfg(windows)]
    window: Option<crate::window::HostWindow>,
    #[cfg(target_os = "linux")]
    window: Option<crate::window_x11::HostWindow>,
    gui_open: bool,
}

impl Vst3Plugin {
    pub fn new(path: &Path, id: &str) -> Result<Self, ClapError> {
        crate::host::mark_main_thread();
        let module = load_module(path)?;
        let cid = parse_id(id).ok_or_else(|| err(&format!("ID の形が違います: {id}")))?;
        let host = Host::new();
        let host_unk = host
            .context
            .as_com_ref::<FUnknown>()
            .ok_or_else(|| err("ホストの窓口を作れません"))?
            .as_ptr();
        // SAFETY: VST3 の生成の手順(参照の数は ComPtr が持つ)
        unsafe {
            let component: ComPtr<IComponent> =
                create(&module.factory, &cid).ok_or_else(|| err("音声の部分を作れません"))?;
            if component.initialize(host_unk) != kResultOk {
                return Err(err("音声の部分を初期化できません"));
            }
            let processor = component
                .cast::<IAudioProcessor>()
                .ok_or_else(|| err("IAudioProcessor がありません"))?;
            // 編集の部分: 同じオブジェクトか、別のクラス
            let mut separate = false;
            let controller = match component.cast::<IEditController>() {
                Some(c) => Some(c),
                None => {
                    let mut ccid: TUID = [0; 16];
                    if component.getControllerClassId(&mut ccid) == kResultOk {
                        match create::<IEditController>(&module.factory, &ccid) {
                            Some(c) if c.initialize(host_unk) == kResultOk => {
                                separate = true;
                                Some(c)
                            }
                            _ => None,
                        }
                    } else {
                        None
                    }
                }
            };
            Ok(Self::assemble(
                Some(module),
                cid,
                host,
                component,
                processor,
                controller,
                separate,
            ))
        }
    }

    /// 作って初期化した部品どうしと、ホストの窓口をつなぐ
    fn assemble(
        module: Option<Arc<Module>>,
        cid: TUID,
        host: Host,
        component: ComPtr<IComponent>,
        processor: ComPtr<IAudioProcessor>,
        controller: Option<ComPtr<IEditController>>,
        separate: bool,
    ) -> Self {
        let mut connection = None;
        // SAFETY: VST3 の生成の手順の続き(つなぐ → 窓口を渡す → 状態を伝える)
        unsafe {
            if let Some(ctrl) = &controller {
                if separate {
                    if let (Some(a), Some(b)) = (
                        component.cast::<IConnectionPoint>(),
                        ctrl.cast::<IConnectionPoint>(),
                    ) {
                        a.connect(b.as_ptr());
                        b.connect(a.as_ptr());
                        connection = Some((a, b));
                    }
                }
                if let Some(h) = host.context.as_com_ref::<IComponentHandler>() {
                    ctrl.setComponentHandler(h.as_ptr());
                }
                // 編集の部分に音声の部分の状態を伝える
                if separate {
                    tell_component_state(&component, ctrl);
                }
            }
        }
        Vst3Plugin {
            _module: module,
            cid,
            host: host.context,
            shared: host.shared,
            component,
            processor,
            controller,
            connection,
            separate_controller: separate,
            loading: None,
            output_since: None,
            #[cfg(target_os = "linux")]
            loop_frame: host.loop_frame,
            active: false,
            view: None,
            #[cfg(any(windows, target_os = "linux"))]
            window: None,
            gui_open: false,
        }
    }

    /// `media`・`dir` のバスの情報(答えないバスは None)
    unsafe fn bus_infos(&self, media: u32, dir: u32) -> Vec<Option<BusInfo>> {
        let c = &self.component;
        let n = c.getBusCount(media as MediaType, dir as BusDirection);
        (0..n.max(0))
            .map(|i| {
                let mut b: BusInfo = std::mem::zeroed();
                (c.getBusInfo(media as MediaType, dir as BusDirection, i, &mut b) == kResultOk)
                    .then_some(b)
            })
            .collect()
    }

    /// 外部サイドチェインの入力(補助の入力バス)があるか
    pub fn has_sidechain(&mut self) -> bool {
        // SAFETY: 生成済みのプラグインにバスの情報を尋ねるだけ
        let ins =
            unsafe { self.bus_infos(MediaTypes_::kAudio as u32, BusDirections_::kInput as u32) };
        pick_inputs(&ins).1.is_some()
    }

    /// バスを調べ、メインのバスをステレオにする
    unsafe fn setup_buses(&self) -> Layout {
        let c = &self.component;
        let (audio, input, output) = (
            MediaTypes_::kAudio as u32,
            BusDirections_::kInput as u32,
            BusDirections_::kOutput as u32,
        );
        let in_infos = self.bus_infos(audio, input);
        let out_infos = self.bus_infos(audio, output);
        let (n_in, n_out) = (in_infos.len() as i32, out_infos.len() as i32);
        let (main_in, side_in) = pick_inputs(&in_infos);
        let main_out = pick_inputs(&out_infos).0.unwrap_or(0);
        // メインをステレオ、ほかはプラグインの既定のまま
        let arr = |d: u32, i: i32| {
            let mut a: SpeakerArrangement = 0;
            c.cast::<IAudioProcessor>()
                .map(|p| p.getBusArrangement(d as BusDirection, i, &mut a))
                .filter(|r| *r == kResultOk)
                .map(|_| a)
                .unwrap_or(SpeakerArr::kStereo)
        };
        let mut ins: Vec<SpeakerArrangement> = (0..n_in).map(|i| arr(input, i)).collect();
        let mut outs: Vec<SpeakerArrangement> = (0..n_out).map(|i| arr(output, i)).collect();
        if let Some(m) = main_in {
            ins[m] = SpeakerArr::kStereo;
        }
        if let Some(o) = outs.get_mut(main_out) {
            *o = SpeakerArr::kStereo;
        }
        // サイドチェインのバスはプラグインの既定のまま。閉じている(チャンネルが無い)ものだけステレオで開く
        let closed_side = side_in.filter(|&s| ins[s] == 0);
        if let Some(s) = closed_side {
            ins[s] = SpeakerArr::kStereo;
        }
        let mut arrange = |ins: &mut [SpeakerArrangement]| {
            self.processor
                .setBusArrangements(ins.as_mut_ptr(), n_in, outs.as_mut_ptr(), n_out)
                == kResultOk
        };
        let mut accepted = arrange(&mut ins);
        if let (false, Some(s)) = (accepted, closed_side) {
            ins[s] = 0;
            accepted = arrange(&mut ins);
        }
        if !accepted {
            // 断られたらプラグインの既定のまま
            ins = (0..n_in).map(|i| arr(input, i)).collect();
            outs = (0..n_out).map(|i| arr(output, i)).collect();
        }
        let mut side_in = side_in.filter(|&s| ins[s] != 0);
        let channels = |a: SpeakerArrangement| a.count_ones().max(1);
        // メインとサイドチェインのバスと、既定で有効なバスを有効にする
        let default_active = BusInfo_::BusFlags_::kDefaultActive as u32;
        for (i, b) in in_infos.iter().enumerate() {
            let on = Some(i) == main_in
                || Some(i) == side_in
                || b.as_ref().is_some_and(|b| b.flags & default_active != 0);
            let done = c.activateBus(
                audio as MediaType,
                input as BusDirection,
                i as i32,
                on as TBool,
            );
            if Some(i) == side_in && done != kResultOk {
                side_in = None;
            }
        }
        for (i, b) in out_infos.iter().enumerate() {
            let on = i == main_out || b.as_ref().is_some_and(|b| b.flags & default_active != 0);
            c.activateBus(
                audio as MediaType,
                output as BusDirection,
                i as i32,
                on as TBool,
            );
        }
        let events = c.getBusCount(MediaTypes_::kEvent as MediaType, input as BusDirection) > 0;
        if events {
            c.activateBus(
                MediaTypes_::kEvent as MediaType,
                input as BusDirection,
                0,
                1,
            );
        }
        Layout {
            ins: ins.into_iter().map(channels).collect(),
            outs: outs.into_iter().map(channels).collect(),
            main_in,
            side_in,
            main_out,
            events,
        }
    }

    pub fn activate(&mut self, sample_rate: f64) -> Result<Vst3Processor, ClapError> {
        // SAFETY: 起動の手順(バス → setupProcessing → setActive)
        unsafe {
            let layout = self.setup_buses();
            let mut setup = ProcessSetup {
                processMode: ProcessModes_::kRealtime as int32,
                symbolicSampleSize: SymbolicSampleSizes_::kSample32 as int32,
                maxSamplesPerBlock: MAX_FRAMES as int32,
                sampleRate: sample_rate,
            };
            if self.processor.setupProcessing(&mut setup) != kResultOk {
                return Err(ClapError::Activate(
                    "VST3: setupProcessing が失敗しました".into(),
                ));
            }
            if self.component.setActive(1) != kResultOk {
                return Err(ClapError::Activate("VST3: setActive が失敗しました".into()));
            }
            self.active = true;
            read_latency(&self.processor, &self.shared);
            read_tail(&self.processor, &self.shared);
            // MIDI のコントローラー(ペダル・ベンドなど)が割り当てられたパラメータ
            let mut midi_map = [u32::MAX; 130];
            if let Some(mm) = self
                .controller
                .as_ref()
                .and_then(|c| c.cast::<IMidiMapping>())
            {
                for (cc, slot) in midi_map.iter_mut().enumerate() {
                    let mut pid: ParamID = 0;
                    if mm.getMidiControllerAssignment(0, 0, cc as CtrlNumber, &mut pid) == kResultOk
                    {
                        *slot = pid;
                    }
                }
            }
            let mut p = Vst3Processor::new(
                self.processor.clone(),
                self.shared.clone(),
                self.renew_table(),
                layout,
                sample_rate,
                midi_map,
            );
            p.note_mods = self.note_mods();
            Ok(p)
        }
    }

    pub fn deactivate(&mut self, mut processor: Vst3Processor) {
        processor.stop();
        drop(processor);
        if self.active {
            // SAFETY: 起動していたものを止める
            unsafe {
                self.component.setActive(0);
            }
            self.active = false;
        }
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    /// 1 音ごとに動かせるつまみ(ID の昇順。同じつまみに複数あれば先のもの)
    fn note_mods(&self) -> Vec<NoteMod> {
        let Some(c) = self
            .controller
            .as_ref()
            .and_then(|c| c.cast::<INoteExpressionController>())
        else {
            return vec![];
        };
        // SAFETY: 読み取りだけ(ノートはいつも 1 つ目のバスの 1 チャンネル目へ送る)
        let mut mods: Vec<NoteMod> = unsafe {
            (0..c.getNoteExpressionCount(0, 0))
                .filter_map(|i| {
                    let mut info: NoteExpressionTypeInfo = std::mem::zeroed();
                    (c.getNoteExpressionInfo(0, 0, i, &mut info) == kResultOk)
                        .then(|| NoteMod::from_info(&info))
                        .flatten()
                })
                .collect()
        };
        mods.sort_by_key(|m| m.param);
        mods.dedup_by_key(|m| m.param);
        mods
    }

    /// つまみの基準値の表を今のつまみの並びで作り直す(変調していたものは引き継ぐ)
    fn renew_table(&mut self) -> Arc<ParamTable> {
        self.sync_controller();
        let infos = self.infos();
        let params = self.controller.as_ref().map_or_else(Vec::new, |c| {
            infos
                .iter()
                // SAFETY: 読み取りだけ
                .map(|p| (p.id, p.modulatable, unsafe { c.getParamNormalized(p.id) }))
                .collect()
        });
        let mut t = ParamTable::new(params, self.shared.table().as_deref());
        let readonly: Vec<u32> = infos.iter().filter(|p| p.readonly).map(|p| p.id).collect();
        t.set_readonly(&readonly);
        let t = Arc::new(t);
        if let Some(l) = &mut self.loading {
            l.since = std::time::Instant::now();
            t.set_waiting(true);
        }
        self.shared.set_table(t.clone());
        t
    }

    /// オーディオスレッドで動いた基準値を画面の側へ伝え、プラグインが自分で変えた値を読み直す
    /// (プラグインのスレッドで、こまめに呼ぶ)
    fn sync_controller(&mut self) {
        let Some(t) = self.shared.table() else {
            return;
        };
        let loaded = |l: &mut Loading| t.blocks() >= LOAD_BLOCKS && l.since.elapsed() >= LOAD_TIME;
        if let Some(l) = self.loading.take_if(loaded) {
            // 渡した直後の画面の側は、まだ前の値を音声の部分から写していることがある
            if let Some(c) = self
                .controller
                .as_ref()
                .filter(|_| self.separate_controller)
            {
                self.shared
                    .while_syncing(|| tell_component_state(&self.component, c));
            }
            self.finish_load(&l.bases);
        }
        let Some(c) = &self.controller else {
            return;
        };
        self.shared.while_syncing(|| {
            t.take_gui(|i| {
                // SAFETY: 画面の側に値を置くだけ
                unsafe { c.setParamNormalized(t.id(i), t.base(i)) };
                // 音声と画面が同じ物なら、いま置いた基準値で処理側の揺れた値も上書きされている
                if !self.separate_controller && t.is_modulated(i) {
                    t.mark_audio(i);
                }
            });
        });
        // 状態の読み込みを待っている間は、済んだときに全部読み直す
        if self.shared.reread.swap(false, Ordering::AcqRel) && self.loading.is_none() {
            // SAFETY: 読み取りだけ
            t.refresh(|id| unsafe { c.getParamNormalized(id) });
        }
    }

    /// プラグインが処理の中で動かしたつまみが落ち着いたら、状態が変わったことにする
    fn settle_outputs(&mut self, now: std::time::Instant) {
        if self.shared.output_moved.swap(false, Ordering::AcqRel) {
            self.output_since = Some(now);
        }
        let settled = |t: &mut std::time::Instant| now.duration_since(*t) >= OUTPUT_SETTLE;
        if self.output_since.take_if(settled).is_some() {
            self.shared.dirty.store(true, Ordering::Release);
        }
    }

    pub fn param_infos(&mut self) -> Vec<ParamInfo> {
        self.infos()
    }

    fn infos(&self) -> Vec<ParamInfo> {
        let Some(c) = &self.controller else {
            return vec![];
        };
        let note_mods = self.note_mods();
        let units = Units::read(c);
        // SAFETY: 読み取りだけ
        unsafe {
            (0..c.getParameterCount())
                .filter_map(|i| {
                    let mut p: ParameterInfo = std::mem::zeroed();
                    if c.getParameterInfo(i, &mut p) != kResultOk {
                        return None;
                    }
                    let flags = p.flags as u32;
                    let has = |f: ParameterInfo_::ParameterFlags| flags & f as u32 != 0;
                    let automatable = has(ParameterInfo_::ParameterFlags_::kCanAutomate);
                    let readonly = has(ParameterInfo_::ParameterFlags_::kIsReadOnly);
                    let modulatable = automatable && !readonly;
                    Some(ParamInfo {
                        id: p.id,
                        name: wstr(&p.title),
                        module: units.path(p.unitId),
                        min: 0.0,
                        max: 1.0,
                        default: p.defaultNormalizedValue,
                        stepped: p.stepCount > 0,
                        step_count: p.stepCount.max(0) as u32,
                        automatable,
                        modulatable,
                        per_note: modulatable && note_mods.iter().any(|m| m.param == p.id),
                        hidden: has(ParameterInfo_::ParameterFlags_::kIsHidden),
                        readonly,
                    })
                })
                .collect()
        }
    }

    /// 値の表示(例 `1200 Hz`)。値そのものは変えない
    pub fn param_value_text(&mut self, id: u32, value: f64) -> Option<String> {
        let c = self.controller.as_ref()?;
        let mut s: String128 = [0; 128];
        // SAFETY: 文字列を書いてもらうだけ
        let r = unsafe { c.getParamStringByValue(id, value, &mut s) };
        (r == kResultOk).then(|| wstr(&s))
    }

    /// 表示を値に直す、プラグイン自身の答え(確かめていない。[`crate::paramtext`])
    pub fn param_native_value(&mut self, id: u32, text: &str) -> Option<f64> {
        let c = self.controller.as_ref()?;
        // 128 文字の配列として読むプラグインがあるので、その長さは必ず取る
        let mut s: Vec<TChar> = text.encode_utf16().collect();
        s.resize(s.len().max(127) + 1, 0);
        let mut v = f64::NAN;
        // SAFETY: 0 で終わる文字列を読んでもらい、値を書いてもらうだけ
        let r = unsafe { c.getParamValueByString(id, s.as_mut_ptr(), &mut v) };
        (r == kResultOk).then_some(v)
    }

    /// 今の値(変調で揺れているものは、揺れる前の基準値)
    pub fn param_values(&mut self, ids: &[u32]) -> Vec<(u32, f64, String)> {
        self.sync_controller();
        let table = self.shared.table();
        let loading = self.loading.as_ref().map_or(&[][..], |l| &l.bases);
        let Some(c) = &self.controller else {
            return vec![];
        };
        // SAFETY: 読み取りだけ
        unsafe {
            ids.iter()
                .map(|&id| {
                    let v = c.getParamNormalized(id);
                    let slot = table.as_ref().and_then(|t| Some((t, t.index(id)?)));
                    let v = match (loading.iter().find(|b| b.0 == id), slot) {
                        (Some(b), _) => b.1,
                        (None, Some((t, i))) => t.settled(i, v),
                        (None, None) => v,
                    };
                    let mut s: String128 = [0; 128];
                    let text = if c.getParamStringByValue(id, v, &mut s) == kResultOk {
                        wstr(&s)
                    } else {
                        format!("{v:.3}")
                    };
                    (id, v, text)
                })
                .collect()
        }
    }

    /// 状態: `GV3S` + 音声の部分の長さ(u32 LE)+ 中身 + 編集の部分の長さ + 中身。
    /// 変調したつまみがあれば、中身には揺れた値が入っているので、後ろに基準値を添える([`push_bases`])
    pub fn save_state(&mut self) -> Result<Vec<u8>, ClapError> {
        self.sync_controller();
        let _awake = self.shared.keep_awake();
        // SAFETY: 自前の流れに書いてもらう
        unsafe {
            let comp = ComWrapper::new(MemStream::default());
            if self.component.getState(stream_ptr(&comp)) != kResultOk {
                return Err(ClapError::State("VST3: 状態を読めません".into()));
            }
            let ctrl = ComWrapper::new(MemStream::default());
            if let Some(c) = &self.controller {
                c.getState(stream_ptr(&ctrl));
            }
            let (a, b) = (comp.data.borrow(), ctrl.data.borrow());
            let mut out = b"GV3S".to_vec();
            out.extend_from_slice(&(a.len() as u32).to_le_bytes());
            out.extend_from_slice(&a);
            out.extend_from_slice(&(b.len() as u32).to_le_bytes());
            out.extend_from_slice(&b);
            if let Some(l) = &self.loading {
                push_bases(&mut out, &l.bases);
            } else if let (Some(c), Some(t)) = (&self.controller, self.shared.table()) {
                let bases: Vec<(u32, f64)> = (0..t.len())
                    .filter(|&i| t.needs_base_in_state(i))
                    .map(|i| (t.id(i), t.settled(i, c.getParamNormalized(t.id(i)))))
                    .collect();
                push_bases(&mut out, &bases);
            }
            self.shared.dirty.store(false, Ordering::Release);
            Ok(out)
        }
    }

    pub fn load_state(&mut self, bytes: &[u8]) -> Result<(), ClapError> {
        let (comp, ctrl, bases) = split_state(bytes);
        self.apply_state(
            comp,
            (!ctrl.is_empty()).then_some(ctrl),
            &parse_bases(bases),
        )?;
        self.shared.dirty.store(false, Ordering::Release);
        Ok(())
    }

    pub fn can_load_presets(&self) -> bool {
        true
    }

    /// プリセット(`.vstpreset`)を読み込む
    pub fn load_preset(&mut self, location: &crate::PresetLocation) -> Result<(), ClapError> {
        match location {
            crate::PresetLocation::File(p) => self.load_preset_file(p),
            crate::PresetLocation::Plugin => Err(ClapError::State(
                "VST3 のプリセットはファイル(.vstpreset)で指定してください".into(),
            )),
        }
    }

    pub fn load_preset_file(&mut self, path: &Path) -> Result<(), ClapError> {
        let bytes = crate::vstpreset::read(path)?;
        let preset = crate::vstpreset::parse(&bytes)?;
        let own = preset_class_id(&self.cid);
        if preset.class_id != own {
            return Err(ClapError::State(format!(
                "別のプラグインのプリセットです(プリセットのクラス ID {}、このプラグインは {own})",
                preset.class_id
            )));
        }
        self.apply_state(preset.comp, preset.cont, &[])?;
        self.shared.dirty.store(true, Ordering::Release);
        Ok(())
    }

    /// 音声の部分と画面の側に状態を渡し、つまみの基準値を読み直す。`bases` は状態の中身より優先する値
    fn apply_state(
        &mut self,
        comp: &[u8],
        ctrl: Option<&[u8]>,
        bases: &[(u32, f64)],
    ) -> Result<(), ClapError> {
        let shared = self.shared.clone();
        let _awake = shared.keep_awake();
        // 鳴らしているなら、渡す前から古い基準値を送らないようにしておく
        let playing = shared.table().filter(|_| self.active);
        if let Some(t) = &playing {
            t.set_waiting(true);
        }
        // SAFETY: 自前の流れから読んでもらう
        unsafe {
            let s = stream_with(comp);
            if self.component.setState(stream_ptr(&s)) != kResultOk {
                // 前に渡した状態を待っている途中なら、そちらは待ち続ける
                if let Some(t) = playing.filter(|_| self.loading.is_none()) {
                    t.set_waiting(false);
                }
                return Err(ClapError::State("VST3: 状態を戻せません".into()));
            }
            if let Some(c) = &self.controller {
                if self.separate_controller {
                    let s = stream_with(comp);
                    c.setComponentState(stream_ptr(&s));
                }
                if let Some(ctrl) = ctrl {
                    let s = stream_with(ctrl);
                    c.setState(stream_ptr(&s));
                }
            }
        }
        shared.tail_stale.store(true, Ordering::Release);
        self.loading = None;
        match playing {
            Some(_) => {
                self.loading = Some(Loading {
                    bases: bases.to_vec(),
                    since: std::time::Instant::now(),
                });
            }
            None => {
                // 前の状態への操作の残りを、起動したときに新しい状態へ掛けない
                while shared.edits.pop().is_some() {}
                if !bases.is_empty() && shared.table().is_none() {
                    self.renew_table();
                }
                self.finish_load(bases);
            }
        }
        Ok(())
    }

    /// プラグインに状態が入ったあと: `bases` を置き、残りの基準値をプラグインから読み直す
    fn finish_load(&self, bases: &[(u32, f64)]) {
        let shared = &self.shared;
        if let (Some(c), Some(t)) = (&self.controller, shared.table()) {
            shared.while_syncing(|| {
                // SAFETY: 画面の側の値の読み書きだけ
                unsafe {
                    for &(id, v) in bases {
                        c.setParamNormalized(id, v);
                    }
                    t.reload(|id| c.getParamNormalized(id));
                }
            });
            for &(id, v) in bases {
                if let Some(i) = t.index(id) {
                    t.set_base(i, v);
                    t.mark_audio(i);
                }
            }
            shared.reread.store(false, Ordering::Release);
            t.set_waiting(false);
        }
    }

    pub fn take_restart_requested(&self) -> bool {
        self.shared.restart.swap(false, Ordering::AcqRel)
    }

    pub fn take_dirty(&mut self) -> bool {
        self.shared.dirty.swap(false, Ordering::AcqRel)
    }

    pub fn has_gui(&self) -> bool {
        self.controller.is_some()
    }

    pub fn is_gui_open(&self) -> bool {
        self.gui_open
    }

    pub fn open_gui(&mut self, title: &str) -> Result<(), ClapError> {
        #[cfg(any(windows, target_os = "linux"))]
        if let Some(w) = &self.window {
            w.show();
            return Ok(());
        }
        if self.gui_open {
            return Ok(());
        }
        let ctrl = self
            .controller
            .clone()
            .ok_or_else(|| ClapError::Gui("このプラグインには画面がありません".into()))?;
        // 画面を作る前から処理を続けさせる(作る間に処理を待つプラグインがある)
        self.shared.gui.store(true, Ordering::Release);
        if let Err(e) = self.open_gui_platform(&ctrl, title) {
            self.shared.gui.store(false, Ordering::Release);
            return Err(e);
        }
        self.gui_open = true;
        Ok(())
    }

    #[cfg(any(windows, target_os = "linux"))]
    fn open_gui_platform(
        &mut self,
        ctrl: &ComPtr<IEditController>,
        title: &str,
    ) -> Result<(), ClapError> {
        #[cfg(target_os = "linux")]
        let kind = kPlatformTypeX11EmbedWindowID;
        #[cfg(windows)]
        let kind = kPlatformTypeHWND;
        // SAFETY: 画面の手順(作る → 枠を渡す → 親の窓に付ける)。窓は画面を外すまで生かす
        unsafe {
            let view = ComPtr::from_raw(ctrl.createView(vst3::Steinberg::Vst::ViewType::kEditor))
                .ok_or_else(|| ClapError::Gui("画面を作れません".into()))?;
            if view.isPlatformTypeSupported(kind) != kResultOk {
                return Err(ClapError::Gui(
                    "この OS の画面に対応していないプラグインです".into(),
                ));
            }
            let mut rect: ViewRect = std::mem::zeroed();
            let (w, h) = if view.getSize(&mut rect) == kResultOk {
                (
                    (rect.right - rect.left).max(1) as u32,
                    (rect.bottom - rect.top).max(1) as u32,
                )
            } else {
                (800, 500)
            };
            let resizable = view.canResize() == kResultOk;
            #[cfg(target_os = "linux")]
            let window = crate::window_x11::HostWindow::new(title, w, h, resizable)
                .map_err(ClapError::Gui)?;
            #[cfg(windows)]
            let window =
                crate::window::HostWindow::new(title, w, h, resizable).map_err(ClapError::Gui)?;
            #[cfg(target_os = "linux")]
            let frame = match &self.loop_frame {
                Some(l) => l.as_com_ref::<IPlugFrame>(),
                None => self.host.as_com_ref::<IPlugFrame>(),
            };
            #[cfg(not(target_os = "linux"))]
            let frame = self.host.as_com_ref::<IPlugFrame>();
            if let Some(f) = frame {
                view.setFrame(f.as_ptr());
            }
            #[cfg(target_os = "linux")]
            let parent = window.id() as *mut c_void;
            #[cfg(windows)]
            let parent = window.hwnd() as *mut c_void;
            if view.attached(parent, kind) != kResultOk {
                view.setFrame(std::ptr::null_mut());
                return Err(ClapError::Gui("画面を窓に付けられません".into()));
            }
            window.show();
            self.view = Some(view);
            self.window = Some(window);
        }
        Ok(())
    }

    #[cfg(not(any(windows, target_os = "linux")))]
    fn open_gui_platform(
        &mut self,
        _ctrl: &ComPtr<IEditController>,
        _title: &str,
    ) -> Result<(), ClapError> {
        Err(ClapError::Gui(
            "この OS ではまだ VST3 の画面を開けません(Windows と Linux のみ対応)".into(),
        ))
    }

    #[cfg(target_os = "linux")]
    pub fn capture_gui_for_test(&self) -> Option<(u32, u32, Vec<u8>)> {
        self.window.as_ref().and_then(|w| w.capture_rgb())
    }

    pub fn close_gui(&mut self) {
        if let Some(v) = self.view.take() {
            // SAFETY: 付けた画面を外してから手放す
            unsafe {
                v.removed();
                v.setFrame(std::ptr::null_mut());
            }
        }
        #[cfg(any(windows, target_os = "linux"))]
        {
            self.window = None;
        }
        self.gui_open = false;
        self.shared.wake.store(true, Ordering::Release);
        self.shared.gui.store(false, Ordering::Release);
    }

    pub fn gui_tick(&mut self) -> GuiEvent {
        if !self.gui_open {
            return GuiEvent::None;
        }
        self.sync_controller();
        #[cfg(any(windows, target_os = "linux"))]
        {
            #[cfg(target_os = "linux")]
            let closed = self.window.as_mut().is_some_and(|w| {
                w.pump();
                w.take_close_requested()
            });
            #[cfg(windows)]
            let closed = self
                .window
                .as_ref()
                .is_some_and(|w| w.take_close_requested());
            if closed {
                self.close_gui();
                return GuiEvent::Closed;
            }
            let req = self.shared.requested_size.swap(0, Ordering::AcqRel);
            let mut new_size = None;
            if req != 0 {
                let (w, h) = ((req >> 32) as u32, (req & 0xFFFF_FFFF) as u32);
                if let Some(win) = self.window.as_mut() {
                    win.set_client_size(w, h);
                }
                new_size = Some((w, h));
            } else if let Some(s) = self.window.as_mut().and_then(|w| w.take_resized()) {
                new_size = Some(s);
            }
            if let (Some((w, h)), Some(view)) = (new_size, &self.view) {
                // SAFETY: 付いている画面に大きさを伝える
                unsafe {
                    let mut r = ViewRect {
                        left: 0,
                        top: 0,
                        right: w as i32,
                        bottom: h as i32,
                    };
                    view.checkSizeConstraint(&mut r);
                    view.onSize(&mut r);
                }
            }
        }
        GuiEvent::None
    }

    /// 画面の側へのつまみの値の反映、遅れと残響の長さの読み直しと、プラグインが頼んだタイマーと fd の見張り(Linux)を回す
    pub fn poll(&mut self) {
        self.sync_controller();
        self.settle_outputs(std::time::Instant::now());
        if self.active && self.shared.latency_stale.load(Ordering::Acquire) {
            read_latency(&self.processor, &self.shared);
        }
        if self.active && self.shared.tail_stale.load(Ordering::Acquire) {
            read_tail(&self.processor, &self.shared);
        }
        #[cfg(target_os = "linux")]
        {
            use Linux::{IEventHandlerTrait, ITimerHandlerTrait};
            let Some(frame) = &self.loop_frame else {
                return;
            };
            let now = std::time::Instant::now();
            let (due, fds) = {
                let mut rl = frame.run_loop.lock().unwrap_or_else(|e| e.into_inner());
                let mut due = Vec::new();
                for (h, period, at) in rl.timers.iter_mut() {
                    if *at <= now {
                        due.push(h.clone());
                        *at = (*at + *period).max(now);
                    }
                }
                let fds: Vec<(ComPtr<Linux::IEventHandler>, i32)> = rl.fds.clone();
                (due, fds)
            };
            // SAFETY: プラグインのコールバックをメインスレッドで呼ぶ(ロックは外してから)
            unsafe {
                for h in due {
                    h.onTimer();
                }
                if !fds.is_empty() {
                    let mut polls: Vec<libc::pollfd> = fds
                        .iter()
                        .map(|(_, fd)| libc::pollfd {
                            fd: *fd,
                            events: libc::POLLIN,
                            revents: 0,
                        })
                        .collect();
                    if libc::poll(polls.as_mut_ptr(), polls.len() as libc::nfds_t, 0) > 0 {
                        for (p, (h, fd)) in polls.iter().zip(&fds) {
                            if p.revents != 0 {
                                h.onFDIsSet(*fd);
                            }
                        }
                    }
                }
            }
        }
    }
}

/// 音声の部分の今の状態を、別に作られた画面の側に伝える
fn tell_component_state(component: &ComPtr<IComponent>, controller: &ComPtr<IEditController>) {
    let s = ComWrapper::new(MemStream::default());
    // SAFETY: 自前の流れに書いてもらい、頭に戻して読んでもらう
    unsafe {
        if component.getState(stream_ptr(&s)) == kResultOk {
            s.pos.set(0);
            controller.setComponentState(stream_ptr(&s));
        }
    }
}

/// 状態を(音声の部分, 画面の側, 後ろに添えた基準値の区画)に分ける
fn split_state(bytes: &[u8]) -> (&[u8], &[u8], &[u8]) {
    fn block(b: &[u8]) -> Option<(&[u8], &[u8])> {
        let (len, rest) = b.split_first_chunk::<4>()?;
        rest.split_at_checked(u32::from_le_bytes(*len) as usize)
    }
    match bytes.strip_prefix(b"GV3S").and_then(block) {
        Some((comp, rest)) => {
            let (ctrl, rest) = block(rest).unwrap_or((&[], &[]));
            (comp, ctrl, rest)
        }
        None => (bytes, &[], &[]),
    }
}

/// 変調したつまみの基準値の区画: `GV3B` + (ID u32 LE, 値 f64 LE)の並び。無ければ何も足さない
fn push_bases(out: &mut Vec<u8>, bases: &[(u32, f64)]) {
    if bases.is_empty() {
        return;
    }
    out.extend_from_slice(b"GV3B");
    for (id, v) in bases {
        out.extend_from_slice(&id.to_le_bytes());
        out.extend_from_slice(&v.to_le_bytes());
    }
}

fn parse_bases(b: &[u8]) -> Vec<(u32, f64)> {
    let mut out = Vec::new();
    let (entries, _) = b.strip_prefix(b"GV3B").unwrap_or(&[]).as_chunks::<12>();
    for [a, b, c, d, v @ ..] in entries {
        let v = f64::from_le_bytes(*v);
        if v.is_finite() {
            out.push((u32::from_le_bytes([*a, *b, *c, *d]), v.clamp(0.0, 1.0)));
        }
    }
    out
}

/// ファクトリからクラスを作る
unsafe fn create<I: Interface>(f: &ComPtr<IPluginFactory>, cid: &TUID) -> Option<ComPtr<I>> {
    let mut obj: *mut c_void = std::ptr::null_mut();
    let r = f.createInstance(
        cid.as_ptr() as FIDString,
        I::IID.as_ptr() as FIDString,
        &mut obj,
    );
    if r != kResultOk {
        return None;
    }
    ComPtr::from_raw(obj as *mut I)
}

impl Drop for Vst3Plugin {
    fn drop(&mut self) {
        self.close_gui();
        // SAFETY: 作ったときの逆の順で片付ける
        unsafe {
            if self.active {
                self.component.setActive(0);
            }
            if let Some((a, b)) = &self.connection {
                a.disconnect(b.as_ptr());
                b.disconnect(a.as_ptr());
            }
            if let Some(c) = &self.controller {
                c.setComponentHandler(std::ptr::null_mut());
                if self.separate_controller {
                    c.terminate();
                }
            }
            self.component.terminate();
        }
    }
}

// ---- 処理窓口(オーディオスレッド側) ----

/// これより小さい音は無音とみなす(CLAP の側と同じ。約 -140dB)
const QUIET: f32 = 1e-7;
/// 残響の長さが未申告(0)のときや短いときも、これだけ無音が続くまでは休ませない(秒)
const IDLE_GRACE_SECS: f64 = 4.0;
/// 残響が「終わらない」と申告したときの待ち時間(秒)
const IDLE_ENDLESS_SECS: f64 = 10.0;
/// 休んでいる間も、この間隔で 1 ブロックだけ処理を呼ぶ(秒)。処理が来ないと固まるプラグインへの備えと、
/// ホストの知らないところで鳴り出した音を拾うため
const IDLE_BEAT_SECS: f64 = 0.1;
/// 曲の位置がこれより大きくずれたら「飛んだ」とみなす(拍)
const JUMP_BEATS: f64 = 0.05;

/// 処理を休むかどうかの判断。入力も出力も無音で、送るものも無い時間を数え、
/// 残響の長さ(と安全側の待ち時間)を過ぎたら休む。送るものができたブロックから処理に戻る
struct Idle {
    /// 何も起きず無音だった長さ(サンプル)
    quiet: u64,
    /// 休んでから、最後に処理を呼んでからの長さ(サンプル)
    since_beat: u64,
    asleep: bool,
    /// 前のブロックの (再生中か, このブロックの頭にいるはずの拍)
    song: (bool, f64),
}

impl Idle {
    fn new() -> Self {
        Idle {
            quiet: 0,
            since_beat: 0,
            asleep: false,
            song: (false, 0.0),
        }
    }

    fn wake(&mut self) {
        self.quiet = 0;
        self.asleep = false;
    }
}

fn is_quiet(x: &[f32]) -> bool {
    // NaN は無音とみなさない
    x.iter().all(|v| v.abs() < QUIET)
}

pub struct Vst3Processor {
    processor: ComPtr<IAudioProcessor>,
    shared: Arc<Shared>,
    /// つまみの基準値と変調のずれ
    table: Arc<ParamTable>,
    layout: Layout,
    /// [バス][チャンネル][フレーム](起動時に確保)
    in_bufs: Vec<Vec<Vec<f32>>>,
    out_bufs: Vec<Vec<Vec<f32>>>,
    in_ptrs: Vec<Vec<*mut f32>>,
    out_ptrs: Vec<Vec<*mut f32>>,
    in_bus: Vec<AudioBusBuffers>,
    out_bus: Vec<AudioBusBuffers>,
    events: ComWrapper<EventList>,
    params: ComWrapper<ParamChanges>,
    /// プラグインが自分から動かしたつまみを書いてもらう列
    out_params: ComWrapper<ParamChanges>,
    /// 1 音ごとに動かせるつまみ(ID の昇順)
    note_mods: Vec<NoteMod>,
    context: ProcessContext,
    transport: Option<HostTransport>,
    sample_rate: f64,
    steady: u64,
    processing: bool,
    failed: bool,
    /// 鳴らしている鍵盤(すべて離すときに使う)
    held: [bool; 128],
    /// MIDI のコントローラー番号(0〜127、128 = アフタータッチ、129 = ピッチベンド)→ パラメータ(u32::MAX = なし)
    midi_map: [u32; 130],
    idle: Idle,
}

// SAFETY: 処理窓口はオーディオスレッドへ渡して 1 つのスレッドからだけ使う(COM の参照の数は原子的に数える)
unsafe impl Send for Vst3Processor {}

impl Vst3Processor {
    fn new(
        processor: ComPtr<IAudioProcessor>,
        shared: Arc<Shared>,
        table: Arc<ParamTable>,
        layout: Layout,
        sample_rate: f64,
        midi_map: [u32; 130],
    ) -> Self {
        let alloc = |chs: &[u32]| -> Vec<Vec<Vec<f32>>> {
            chs.iter()
                .map(|&c| (0..c).map(|_| vec![0.0f32; MAX_FRAMES]).collect())
                .collect()
        };
        let mut in_bufs = alloc(&layout.ins);
        let mut out_bufs = alloc(&layout.outs);
        let ptrs = |b: &mut Vec<Vec<Vec<f32>>>| -> Vec<Vec<*mut f32>> {
            b.iter_mut()
                .map(|bus| bus.iter_mut().map(|c| c.as_mut_ptr()).collect())
                .collect()
        };
        let mut in_ptrs = ptrs(&mut in_bufs);
        let mut out_ptrs = ptrs(&mut out_bufs);
        let bus = |p: &mut Vec<Vec<*mut f32>>| -> Vec<AudioBusBuffers> {
            p.iter_mut()
                .map(|chs| AudioBusBuffers {
                    numChannels: chs.len() as int32,
                    silenceFlags: 0,
                    __field0: AudioBusBuffers__type0 {
                        channelBuffers32: chs.as_mut_ptr(),
                    },
                })
                .collect()
        };
        let in_bus = bus(&mut in_ptrs);
        let out_bus = bus(&mut out_ptrs);
        // SAFETY: ProcessContext は C の構造体で、0 埋めが有効な初期値
        let context: ProcessContext = unsafe { std::mem::zeroed() };
        Vst3Processor {
            processor,
            shared,
            table,
            layout,
            in_bufs,
            out_bufs,
            in_ptrs,
            out_ptrs,
            in_bus,
            out_bus,
            events: ComWrapper::new(EventList {
                events: RefCell::new(Vec::with_capacity(MAX_EVENTS)),
            }),
            params: ComWrapper::new(ParamChanges::new(false)),
            out_params: ComWrapper::new(ParamChanges::new(true)),
            note_mods: Vec::new(),
            context,
            transport: None,
            sample_rate,
            steady: 0,
            processing: false,
            failed: false,
            held: [false; 128],
            midi_map,
            idle: Idle::new(),
        }
    }

    pub fn set_transport(&mut self, t: Option<HostTransport>) {
        self.transport = t;
    }

    fn push_event(&self, e: Event) {
        let mut v = self.events.events.borrow_mut();
        if v.len() < v.capacity() {
            v.push(e);
        }
    }

    fn note_event(offset: i32, kind: Event_::EventTypes, field: Event__type0) -> Event {
        Event {
            busIndex: 0,
            sampleOffset: offset,
            ppqPosition: 0.0,
            flags: Event_::EventFlags_::kIsLive as u16,
            r#type: kind as u16,
            __field0: field,
        }
    }

    fn expression(&self, offset: i32, type_id: NoteExpressionTypeID, note_id: u32, value: f64) {
        self.push_event(Self::note_event(
            offset,
            Event_::EventTypes_::kNoteExpressionValueEvent,
            Event__type0 {
                noteExpressionValue: NoteExpressionValueEvent {
                    typeId: type_id,
                    noteId: note_id as i32,
                    value: value.clamp(0.0, 1.0),
                },
            },
        ));
    }

    /// つまみの基準値を変える。`from_host` なら画面の側へも伝える
    fn set_param(&self, id: u32, offset: i32, value: f64, from_host: bool) {
        let Some(i) = self.table.index(id) else {
            self.params.add(id, offset, value);
            return;
        };
        self.table.set_base(i, value);
        if from_host {
            self.table.mark_gui(i);
        }
        self.send_param(i, offset);
    }

    /// 今の値(基準値 + ずれ)を積む。いっぱいで入らなければ次のブロックで送る
    fn send_param(&self, i: usize, offset: i32) {
        if !self
            .params
            .add(self.table.id(i), offset, self.table.value(i))
        {
            self.table.mark_audio(i);
        }
    }

    fn note_mod(&self, id: u32) -> Option<&NoteMod> {
        let i = self.note_mods.binary_search_by_key(&id, |m| m.param).ok()?;
        self.note_mods.get(i)
    }

    /// 1 音ごとの変調を、つまみに結び付いたノートエクスプレッションで送る
    fn modulate_note(&self, offset: i32, id: u32, note_id: u32, amount: f64) {
        let (Some(m), Some(i)) = (self.note_mod(id), self.table.index(id)) else {
            return;
        };
        // 基準値が分からない間は、つまみの位置そのものを送る型では送れない
        if !amount.is_finite() || (m.absolute && self.table.is_waiting()) {
            return;
        }
        self.expression(
            offset,
            m.type_id,
            note_id,
            m.value(self.table.base(i), amount),
        );
    }

    /// プラグインが処理の中で自分から動かしたつまみを受け取る(確保しない)。
    /// このブロックでホストが値を送ったつまみは、ホストの値を残す(送った値の跳ね返りで戻さない)
    fn take_outputs(&self) {
        let sent = &self.params.queues[..self.params.used.get()];
        let mut moved = false;
        for q in &self.out_params.queues[..self.out_params.used.get()] {
            let id = q.id.get();
            // 1 ブロックの中で動いた最後の値だけでよい(処理の側にはもう入っている)
            let Some(&(_, v)) = q.points.borrow().last() else {
                continue;
            };
            if sent.iter().any(|p| p.id.get() == id) {
                continue;
            }
            if let Some(i) = self.table.index(id) {
                moved |= self.table.output(i, v);
            }
        }
        if moved {
            self.shared.output_moved.store(true, Ordering::Release);
        }
    }

    fn note_off(&mut self, offset: i32, key: u8) {
        self.held[key as usize & 0x7F] = false;
        self.push_event(Self::note_event(
            offset,
            Event_::EventTypes_::kNoteOffEvent,
            Event__type0 {
                noteOff: NoteOffEvent {
                    channel: 0,
                    pitch: key as i16,
                    velocity: 0.0,
                    noteId: -1,
                    tuning: 0.0,
                },
            },
        ));
    }

    /// ノート・パラメータを積み、ブロックをまとめて処理する(確保しない)
    pub fn process(&mut self, frames: usize, notes: &[NoteMsg]) {
        crate::host::mark_audio_thread();
        let frames = frames.min(MAX_FRAMES);
        if self.failed {
            self.clear_outputs(frames);
            return;
        }
        // SAFETY: 起動済みのプラグインの処理を、自前で確保した列とバッファで呼ぶ
        unsafe {
            if !self.processing {
                self.processor.setProcessing(1);
                self.processing = true;
            }
            self.events.events.borrow_mut().clear();
            self.params.clear();
            self.out_params.clear();
            // 画面での操作
            while let Some((id, v)) = self.shared.edits.pop() {
                self.set_param(id, 0, v, false);
            }
            // 送り直し(状態の読み込み・画面の側への反映・前のブロックで入りきらなかったぶん)
            self.table.take_audio(|i| self.send_param(i, 0));
            for msg in notes {
                let t = (msg.time() as usize).min(frames.saturating_sub(1)) as i32;
                match *msg {
                    NoteMsg::On {
                        key,
                        velocity,
                        note_id,
                        ..
                    } => {
                        self.held[key as usize & 0x7F] = true;
                        self.push_event(Self::note_event(
                            t,
                            Event_::EventTypes_::kNoteOnEvent,
                            Event__type0 {
                                noteOn: NoteOnEvent {
                                    channel: 0,
                                    pitch: key as i16,
                                    tuning: 0.0,
                                    velocity: velocity as f32,
                                    length: 0,
                                    noteId: note_id.map_or(-1, |i| i as i32),
                                },
                            },
                        ));
                    }
                    NoteMsg::Off { key, .. } | NoteMsg::Choke { key, .. } => self.note_off(t, key),
                    NoteMsg::AllOff { .. } => {
                        for k in 0..128u8 {
                            if self.held[k as usize] {
                                self.note_off(t, k);
                            }
                        }
                    }
                    NoteMsg::Param { id, value, .. } => self.set_param(id, t, value, true),
                    NoteMsg::ParamMod {
                        id,
                        amount,
                        note: Some((_, note_id)),
                        ..
                    } => self.modulate_note(t, id, note_id, amount),
                    NoteMsg::ParamMod { id, amount, .. } => {
                        if let Some(i) = self.table.index(id) {
                            self.table.set_offset(i, amount);
                            // 基準値が分かるまでは送らない(済んだら、変調中のものは送り直しの印が付く)
                            if !self.table.is_waiting() {
                                self.send_param(i, t);
                            }
                        }
                    }
                    NoteMsg::Midi { data, .. } => {
                        // MIDI のコントローラーは、プラグインが割り当てたパラメータへ
                        let (slot, v) = match data[0] & 0xF0 {
                            0xB0 => (data[1] as usize & 0x7F, data[2] as f64 / 127.0),
                            0xD0 => (128, data[1] as f64 / 127.0),
                            0xE0 => (
                                129,
                                (((data[2] as u16 & 0x7F) << 7) | (data[1] as u16 & 0x7F)) as f64
                                    / 16383.0,
                            ),
                            _ => continue,
                        };
                        let pid = self.midi_map[slot];
                        if pid != u32::MAX {
                            self.set_param(pid, t, v, false);
                        }
                    }
                    // 1 音ごとの表現(VST3 の決まりの正規化: 音程は ±120 半音、音量は 0.25 = そのまま)
                    NoteMsg::Tuning {
                        note_id, semitones, ..
                    } => self.expression(
                        t,
                        NoteExpressionTypeIDs_::kTuningTypeID as NoteExpressionTypeID,
                        note_id,
                        0.5 + semitones / 240.0,
                    ),
                    NoteMsg::Volume { note_id, gain, .. } => self.expression(
                        t,
                        NoteExpressionTypeIDs_::kVolumeTypeID as NoteExpressionTypeID,
                        note_id,
                        gain / 4.0,
                    ),
                    NoteMsg::Brightness { note_id, value, .. } => self.expression(
                        t,
                        NoteExpressionTypeIDs_::kBrightnessTypeID as NoteExpressionTypeID,
                        note_id,
                        value,
                    ),
                    NoteMsg::Pressure {
                        key,
                        note_id,
                        value,
                        ..
                    } => self.push_event(Self::note_event(
                        t,
                        Event_::EventTypes_::kPolyPressureEvent,
                        Event__type0 {
                            polyPressure: PolyPressureEvent {
                                channel: 0,
                                pitch: key as i16,
                                pressure: value.clamp(0.0, 1.0) as f32,
                                noteId: note_id as i32,
                            },
                        },
                    )),
                }
            }
            // 出力は前のブロックの音が残らないように消してから
            for bus in self.out_bufs.iter_mut() {
                for ch in bus.iter_mut() {
                    ch[..frames].fill(0.0);
                }
            }
            if self.rest(frames) {
                self.steady += frames as u64;
                return;
            }
            self.fill_context();
            let mut data = ProcessData {
                processMode: ProcessModes_::kRealtime as int32,
                symbolicSampleSize: SymbolicSampleSizes_::kSample32 as int32,
                numSamples: frames as int32,
                numInputs: self.in_bus.len() as int32,
                numOutputs: self.out_bus.len() as int32,
                inputs: if self.in_bus.is_empty() {
                    std::ptr::null_mut()
                } else {
                    self.in_bus.as_mut_ptr()
                },
                outputs: if self.out_bus.is_empty() {
                    std::ptr::null_mut()
                } else {
                    self.out_bus.as_mut_ptr()
                },
                inputParameterChanges: self
                    .params
                    .as_com_ref::<IParameterChanges>()
                    .map_or(std::ptr::null_mut(), |r| r.as_ptr()),
                outputParameterChanges: self
                    .out_params
                    .as_com_ref::<IParameterChanges>()
                    .map_or(std::ptr::null_mut(), |r| r.as_ptr()),
                inputEvents: if self.layout.events {
                    self.events
                        .as_com_ref::<IEventList>()
                        .map_or(std::ptr::null_mut(), |r| r.as_ptr())
                } else {
                    std::ptr::null_mut()
                },
                outputEvents: std::ptr::null_mut(),
                processContext: &mut self.context,
            };
            let _ = self.processor.process(&mut data);
            self.take_outputs();
            self.table.count_block();
        }
        // パラメータで残響の長さが変わりうるので、プラグインが受け取ったあとに読み直してもらう
        if self.params.used.get() > 0 {
            self.shared.tail_stale.store(true, Ordering::Release);
        }
        self.listen_for_silence(frames);
        self.steady += frames as u64;
    }

    /// 入力の無音の印(`silenceFlags`)を付け、処理を休んでよいブロックなら true(確保しない)。
    /// ノートとパラメータを積んだあとに呼ぶ
    fn rest(&mut self, frames: usize) -> bool {
        for b in self.out_bus.iter_mut() {
            b.silenceFlags = 0;
        }
        let mut silent = true;
        for (bus, b) in self.in_bufs.iter().zip(self.in_bus.iter_mut()) {
            b.silenceFlags = 0;
            for (c, ch) in bus.iter().enumerate() {
                // 印は「本当に 0」のときだけ(決まりでは、印を付けたバッファの中身も 0 でなければならない)
                if ch[..frames].iter().all(|v| *v == 0.0) {
                    if c < 64 {
                        b.silenceFlags |= 1 << c;
                    }
                } else {
                    silent &= is_quiet(&ch[..frames]);
                }
            }
        }
        let params = self.params.used.get() > 0;
        // 短絡で読み飛ばさないよう、状態を持つものは先に見る
        let moved = self.song_moved(frames);
        let woken = self.shared.wake.load(Ordering::Acquire)
            && self.shared.wake.swap(false, Ordering::AcqRel);
        if moved
            || woken
            || params
            || !silent
            || !self.events.events.borrow().is_empty()
            || self.held.contains(&true)
            || self.shared.gui.load(Ordering::Acquire)
            || self.shared.holds.load(Ordering::Acquire) > 0
        {
            self.idle.wake();
        }
        if !self.idle.asleep {
            return false;
        }
        self.idle.since_beat += frames as u64;
        if self.idle.since_beat < (IDLE_BEAT_SECS * self.sample_rate) as u64 {
            return true;
        }
        self.idle.since_beat = 0;
        false
    }

    /// 再生の開始・停止か、(音源なら)再生中に曲の位置が飛んだか。曲に合わせて自分で鳴る音源があるため
    fn song_moved(&mut self, frames: usize) -> bool {
        let Some(t) = self.transport else {
            return std::mem::replace(&mut self.idle.song, (false, 0.0)).0;
        };
        let (playing, expected) = self.idle.song;
        let step = if t.playing {
            frames as f64 / self.sample_rate * t.tempo / 60.0
        } else {
            0.0
        };
        self.idle.song = (t.playing, t.beats + step);
        t.playing != playing
            || (self.layout.events && t.playing && (t.beats - expected).abs() > JUMP_BEATS)
    }

    /// 処理したブロックの出力を見て、無音が十分に続いたら次のブロックから休む
    fn listen_for_silence(&mut self, frames: usize) {
        if frames == 0 {
            return;
        }
        if !self
            .out_bufs
            .iter()
            .flatten()
            .all(|ch| is_quiet(&ch[..frames]))
        {
            self.idle.wake();
            return;
        }
        self.idle.quiet = self.idle.quiet.saturating_add(frames as u64);
        if self.idle.asleep || self.shared.tail_stale.load(Ordering::Acquire) {
            return;
        }
        let secs = |s: f64| (s * self.sample_rate) as u64;
        let tail = self.shared.tail.load(Ordering::Acquire);
        let wait = if tail != kInfiniteTail {
            u64::from(tail).max(secs(IDLE_GRACE_SECS))
        } else if self.layout.events && self.idle.song.0 {
            // 終わらないと言う音源は、再生中はいつ鳴り出してもおかしくない
            return;
        } else {
            secs(IDLE_ENDLESS_SECS)
        };
        if self.idle.quiet >= wait + u64::from(self.latency()) {
            self.idle.asleep = true;
            self.idle.since_beat = 0;
        }
    }

    fn fill_context(&mut self) {
        use ProcessContext_::StatesAndFlags_ as F;
        let c = &mut self.context;
        c.sampleRate = self.sample_rate;
        c.continousTimeSamples = self.steady as i64;
        let Some(t) = self.transport else {
            c.state = 0;
            return;
        };
        let mut state =
            F::kTempoValid | F::kTimeSigValid | F::kProjectTimeMusicValid | F::kBarPositionValid;
        if t.playing {
            state |= F::kPlaying;
        }
        if let Some((a, b)) = t.loop_beats {
            state |= F::kCycleActive | F::kCycleValid;
            c.cycleStartMusic = a;
            c.cycleEndMusic = b;
        }
        c.state = state as u32;
        c.tempo = t.tempo;
        c.projectTimeMusic = t.beats;
        c.barPositionMusic = t.bar_start;
        c.projectTimeSamples = (t.seconds * self.sample_rate) as i64;
        c.timeSigNumerator = t.numerator as i32;
        c.timeSigDenominator = t.denominator as i32;
    }

    fn clear_outputs(&mut self, frames: usize) {
        for bus in self.out_bufs.iter_mut() {
            for ch in bus.iter_mut() {
                ch[..frames].fill(0.0);
            }
        }
    }

    pub fn output(&self) -> Option<(&[f32], &[f32])> {
        let bus = self.out_bufs.get(self.layout.main_out)?;
        let l = bus.first()?;
        let r = bus.get(1).unwrap_or(l);
        Some((l, r))
    }

    pub fn stop(&mut self) {
        if self.processing {
            // SAFETY: 処理を止めるだけ
            unsafe {
                self.processor.setProcessing(0);
            }
            self.processing = false;
        }
        self.idle = Idle::new();
    }

    pub fn input_mut(&mut self) -> Option<(&mut [f32], Option<&mut [f32]>)> {
        let bus = self.in_bufs.get_mut(self.layout.main_in?)?;
        let (first, rest) = bus.split_first_mut()?;
        Some((&mut first[..], rest.first_mut().map(|v| &mut v[..])))
    }

    /// 外部サイドチェインの入力の左右(使わないブロックは 0 で埋めること)。モノラルなら右は None
    pub fn sidechain_input_mut(&mut self) -> Option<(&mut [f32], Option<&mut [f32]>)> {
        let bus = self.in_bufs.get_mut(self.layout.side_in?)?;
        let (first, rest) = bus.split_first_mut()?;
        Some((&mut first[..], rest.first_mut().map(|v| &mut v[..])))
    }

    pub fn has_sidechain(&self) -> bool {
        self.layout.side_in.is_some()
    }

    /// プラグインが申告した処理の遅れ(サンプル)。鳴らしている間に変わることがある
    pub fn latency(&self) -> u32 {
        self.shared.latency.load(Ordering::Acquire)
    }

    /// 規格に変調は無いが、ホストが基準値とずれを分けて持つので、自動化できるつまみなら受けられる
    pub fn can_modulate(&self, id: u32) -> bool {
        self.table.can_modulate(id)
    }

    /// 1 音ごとに送り分けられるか(つまみに結び付いたノートエクスプレッションがあるものだけ)
    pub fn can_modulate_per_note(&self, id: u32) -> bool {
        self.note_mod(id).is_some()
    }

    pub fn set_latency_for_test(&mut self, samples: u32) {
        self.shared.latency.store(samples, Ordering::Release);
    }

    pub fn frames_processed(&self) -> u64 {
        self.steady
    }

    pub fn clear_input(&mut self, frames: usize) {
        for ch in self.in_bufs.iter_mut().flatten() {
            let n = frames.min(ch.len());
            ch[..n].fill(0.0);
        }
    }

    pub fn accepts_audio(&self) -> bool {
        self.layout.main_in.is_some()
    }

    pub fn accepts_notes(&self) -> bool {
        self.layout.events
    }

    pub fn has_failed(&self) -> bool {
        self.failed
    }
}

impl Drop for Vst3Processor {
    fn drop(&mut self) {
        // 確保したポインタの持ち主(in_ptrs / out_ptrs)は構造体と一緒に消える
        let _ = (&self.in_ptrs, &self.out_ptrs);
    }
}

/// 試験用の、外部サイドチェインで音を沈める偽のプラグイン
#[cfg(any(test, feature = "test-support"))]
#[path = "vst3host_ducker.rs"]
pub(crate) mod ducker;

/// 試験用の、つまみの効き方だけが違う偽のシンセ 2 種
#[cfg(any(test, feature = "test-support"))]
#[path = "vst3host_synth.rs"]
pub(crate) mod fake_synth;

#[cfg(test)]
#[path = "vst3host_tests.rs"]
mod plugin_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use vst3::ComRef;

    #[test]
    fn ids_roundtrip_and_state_splits() {
        let cid: TUID = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, -1, -128];
        let id = format!("vst3:{}", hex_id(&cid));
        assert_eq!(id, "vst3:0102030405060708090A0B0C0D0EFF80");
        assert_eq!(parse_id(&id), Some(cid));
        assert_eq!(parse_id("vst3:12"), None);
        let mut s = b"GV3S".to_vec();
        s.extend_from_slice(&3u32.to_le_bytes());
        s.extend_from_slice(b"abc");
        s.extend_from_slice(&2u32.to_le_bytes());
        s.extend_from_slice(b"xy");
        assert_eq!(split_state(&s), (&b"abc"[..], &b"xy"[..], &b""[..]));
        assert_eq!(split_state(b"raw"), (&b"raw"[..], &b""[..], &b""[..]));
        // 後ろに添えた基準値(無ければ 1 バイトも足さない)
        let plain = s.clone();
        push_bases(&mut s, &[]);
        assert_eq!(s, plain);
        push_bases(&mut s, &[(7, 0.25), (u32::MAX, 1.0)]);
        let (comp, ctrl, bases) = split_state(&s);
        assert_eq!((comp, ctrl), (&b"abc"[..], &b"xy"[..]));
        assert_eq!(parse_bases(bases), vec![(7, 0.25), (u32::MAX, 1.0)]);
        assert_eq!(parse_bases(&bases[..bases.len() - 1]), vec![(7, 0.25)]);
        // 長さの壊れた状態でも落ちない
        for n in 0..s.len() {
            split_state(&s[..n]);
        }
    }

    // ---- 無音のあいだ処理を休む ----

    const SR: f64 = 48_000.0;
    const BLOCK: usize = 480;

    /// 偽のプラグイン: 入力をそのまま通し、ノート・パラメータを受け取ると、
    /// `gap` サンプルの無音のあと `ring` サンプルのあいだ 0.5 を足す
    #[derive(Default)]
    struct Fake {
        calls: AtomicUsize,
        tail: AtomicU32,
        gap: AtomicUsize,
        ring: AtomicUsize,
        /// 鳴り出すまで・鳴り終わるまでの残り
        wait: AtomicUsize,
        left: AtomicUsize,
        /// ホストの知らないところで鳴らす(画面の鍵盤の代わり)
        poke: AtomicBool,
        /// 最後に受け取った入力の無音の印
        flags: AtomicU64,
        notes: AtomicUsize,
        params: AtomicUsize,
    }

    impl Class for Fake {
        type Interfaces = (IAudioProcessor,);
    }

    impl IAudioProcessorTrait for Fake {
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
            self.tail.load(Ordering::Relaxed)
        }
        unsafe fn process(&self, data: *mut ProcessData) -> tresult {
            const R: Ordering = Ordering::Relaxed;
            self.calls.fetch_add(1, R);
            let d = &*data;
            let mut hit = None;
            if let Some(ev) = ComRef::from_raw(d.inputEvents) {
                for i in 0..ev.getEventCount() {
                    let mut e: Event = std::mem::zeroed();
                    ev.getEvent(i, &mut e);
                    if e.r#type == Event_::EventTypes_::kNoteOnEvent as u16 {
                        hit = Some(e.sampleOffset as usize);
                    }
                    self.notes.fetch_add(1, R);
                }
            }
            if let Some(ch) = ComRef::from_raw(d.inputParameterChanges) {
                if ch.getParameterCount() > 0 {
                    self.params.fetch_add(1, R);
                    hit = hit.or(Some(0));
                }
            }
            if self.poke.swap(false, R) {
                hit = Some(0);
            }
            let input = &*d.inputs;
            self.flags.store(input.silenceFlags as u64, R);
            let (ib, ob) = (
                input.__field0.channelBuffers32,
                (*d.outputs).__field0.channelBuffers32,
            );
            for f in 0..d.numSamples as usize {
                if hit == Some(f) {
                    self.wait.store(self.gap.load(R), R);
                    self.left.store(self.ring.load(R), R);
                }
                let mut add = 0.0;
                if self.wait.load(R) > 0 {
                    self.wait.fetch_sub(1, R);
                } else if self.left.load(R) > 0 {
                    self.left.fetch_sub(1, R);
                    add = 0.5;
                }
                for c in 0..2 {
                    *(*ob.add(c)).add(f) = *(*ib.add(c)).add(f) + add;
                }
            }
            kResultOk
        }
    }

    struct Rig {
        fake: ComWrapper<Fake>,
        ptr: ComPtr<IAudioProcessor>,
        shared: Arc<Shared>,
        p: Vst3Processor,
    }

    impl Rig {
        fn new(events: bool, tail: u32) -> Rig {
            let fake = ComWrapper::new(Fake::default());
            fake.tail.store(tail, Ordering::Relaxed);
            fake.ring.store(1000, Ordering::Relaxed);
            let ptr = fake.to_com_ptr::<IAudioProcessor>().unwrap();
            let shared = Arc::new(Shared::new());
            read_tail(&ptr, &shared);
            let layout = Layout {
                ins: vec![2],
                outs: vec![2],
                main_in: Some(0),
                side_in: None,
                main_out: 0,
                events,
            };
            let table = Arc::new(ParamTable::new(vec![(3, true, 0.0)], None));
            let p = Vst3Processor::new(
                ptr.clone(),
                shared.clone(),
                table,
                layout,
                SR,
                [u32::MAX; 130],
            );
            Rig {
                fake,
                ptr,
                shared,
                p,
            }
        }

        /// 1 ブロック進め、左の出力を返す
        fn block(&mut self, input: f32, notes: &[NoteMsg]) -> Vec<f32> {
            if let Some((l, r)) = self.p.input_mut() {
                l[..BLOCK].fill(input);
                if let Some(r) = r {
                    r[..BLOCK].fill(input);
                }
            }
            self.p.process(BLOCK, notes);
            self.p.output().unwrap().0[..BLOCK].to_vec()
        }

        /// 無音で進め、その間に処理が呼ばれた回数を返す
        fn silence(&mut self, secs: f64) -> usize {
            let before = self.calls();
            for _ in 0..(secs * SR) as usize / BLOCK {
                self.block(0.0, &[]);
            }
            self.calls() - before
        }

        fn calls(&self) -> usize {
            self.fake.calls.load(Ordering::Relaxed)
        }

        fn asleep(&self) -> bool {
            self.p.idle.asleep
        }
    }

    fn on(time: u32) -> NoteMsg {
        NoteMsg::On {
            time,
            key: 60,
            velocity: 0.8,
            note_id: None,
        }
    }

    fn song(playing: bool, beats: f64) -> Option<HostTransport> {
        Some(HostTransport {
            playing,
            tempo: 120.0,
            beats,
            seconds: beats / 2.0,
            numerator: 4,
            denominator: 4,
            bar_start: 0.0,
            bar_number: 0,
            loop_beats: None,
            loop_seconds: None,
            sample_rate: SR,
        })
    }

    #[test]
    fn silence_puts_the_plugin_to_sleep_and_input_wakes_it_without_loss() {
        let mut rig = Rig::new(false, 0);
        assert_eq!(rig.block(0.25, &[]), vec![0.25; BLOCK]);
        assert_eq!(rig.fake.flags.load(Ordering::Relaxed), 0);
        // 待ち時間(4 秒)のあいだは毎ブロック処理する。無音の印も渡す
        assert_eq!(rig.silence(3.9), 390);
        assert_eq!(rig.fake.flags.load(Ordering::Relaxed), 0b11);
        assert!(!rig.asleep());
        rig.silence(0.2);
        assert!(rig.asleep());
        // 休んでいる間は約 0.1 秒に 1 回だけ。処理したフレーム数は進み続ける
        let steady = rig.p.steady;
        let calls = rig.silence(10.0);
        assert!((99..=101).contains(&calls), "{calls} 回");
        assert_eq!(rig.p.steady - steady, 480_000);
        assert!(rig.block(0.0, &[]).iter().all(|v| *v == 0.0));
        // 音が来たブロックの最初のサンプルから鳴る
        assert_eq!(rig.block(0.25, &[]), vec![0.25; BLOCK]);
        assert!(!rig.asleep());
        assert_eq!(rig.silence(1.0), 100);
    }

    #[test]
    fn only_true_zero_is_flagged_as_silent() {
        let mut rig = Rig::new(false, 0);
        rig.block(1e-9, &[]);
        assert_eq!(rig.fake.flags.load(Ordering::Relaxed), 0);
        // 聞こえない大きさの残りかすが続いても休める
        for _ in 0..450 {
            rig.block(1e-9, &[]);
        }
        assert!(rig.asleep());
        rig.block(f32::NAN, &[]);
        assert!(!rig.asleep());
    }

    #[test]
    fn notes_params_and_edits_wake_it_in_the_same_block() {
        let mut rig = Rig::new(true, 0);
        rig.silence(5.0);
        assert!(rig.asleep());
        // ノート: 書いた位置のサンプルから鳴る
        let out = rig.block(0.0, &[on(100)]);
        assert!(out[..100].iter().all(|v| *v == 0.0) && out[100..].iter().all(|v| *v == 0.5));
        // 押したままの間は、無音が続いても休まない
        rig.silence(8.0);
        assert!(!rig.asleep());
        rig.block(0.0, &[NoteMsg::AllOff { time: 0 }]);
        assert_eq!(rig.fake.notes.load(Ordering::Relaxed), 2);
        rig.silence(5.0);
        assert!(rig.asleep());
        // パラメータ
        let msg = NoteMsg::Param {
            time: 0,
            id: 3,
            value: 0.5,
        };
        assert_eq!(rig.block(0.0, &[msg]), vec![0.5; BLOCK]);
        assert_eq!(rig.fake.params.load(Ordering::Relaxed), 1);
        // 残響の長さを読み直すまでは休まない
        rig.silence(8.0);
        assert!(!rig.asleep());
        read_tail(&rig.ptr, &rig.shared);
        rig.silence(0.1);
        assert!(rig.asleep());
        // 画面での操作
        rig.shared.edits.push(3, 0.7);
        assert_eq!(rig.block(0.0, &[]), vec![0.5; BLOCK]);
        assert_eq!(rig.fake.params.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn a_declared_tail_is_played_to_the_end() {
        // 6 秒の無音のあとに鳴るエコー。残響の長さ 7 秒を申告しているので最後まで待つ
        let mut rig = Rig::new(true, (7.0 * SR) as u32);
        rig.fake.gap.store((6.0 * SR) as usize, Ordering::Relaxed);
        rig.block(0.0, &[on(0), NoteMsg::AllOff { time: 10 }]);
        let mut heard = 0;
        for _ in 0..700 {
            heard += rig.block(0.0, &[]).iter().filter(|v| **v == 0.5).count();
        }
        assert_eq!(heard, 1000);
        rig.silence(6.9);
        assert!(rig.asleep());
    }

    #[test]
    fn an_endless_tail_waits_longer_and_never_sleeps_a_playing_instrument() {
        let mut fx = Rig::new(false, kInfiniteTail);
        fx.silence(9.0);
        assert!(!fx.asleep());
        fx.silence(1.1);
        assert!(fx.asleep());
        let mut inst = Rig::new(true, kInfiniteTail);
        let step = BLOCK as f64 / SR * 2.0;
        for i in 0..1500 {
            inst.p.set_transport(song(true, i as f64 * step));
            inst.block(0.0, &[]);
        }
        assert!(!inst.asleep());
        inst.p.set_transport(song(false, 0.0));
        inst.silence(10.1);
        assert!(inst.asleep());
    }

    #[test]
    fn transport_changes_wake_it() {
        let mut rig = Rig::new(true, 0);
        let step = BLOCK as f64 / SR * 2.0;
        rig.p.set_transport(song(false, 0.0));
        rig.silence(5.0);
        assert!(rig.asleep());
        for i in 0..500 {
            rig.p.set_transport(song(true, i as f64 * step));
            rig.block(0.0, &[]);
            assert!(i > 0 || !rig.asleep(), "再生の開始で起きる");
        }
        assert!(rig.asleep(), "曲が進むだけなら休める");
        rig.p.set_transport(song(true, 0.0));
        rig.block(0.0, &[]);
        assert!(!rig.asleep(), "位置が飛んだら起きる");
    }

    #[test]
    fn an_open_window_and_state_access_keep_it_awake() {
        let mut rig = Rig::new(true, 0);
        rig.shared.gui.store(true, Ordering::Release);
        assert_eq!(rig.silence(6.0), 600);
        rig.shared.gui.store(false, Ordering::Release);
        rig.silence(4.1);
        assert!(rig.asleep());
        let shared = rig.shared.clone();
        {
            let _awake = shared.keep_awake();
            assert_eq!(rig.silence(6.0), 600);
        }
        // 終わったあとも、待ち時間のあいだは処理する
        assert_eq!(rig.silence(3.9), 390);
        rig.silence(0.2);
        assert!(rig.asleep());
    }

    #[test]
    fn a_sound_the_host_did_not_ask_for_wakes_it() {
        let mut rig = Rig::new(true, 0);
        rig.fake.ring.store(4800, Ordering::Relaxed);
        rig.silence(5.0);
        rig.fake.poke.store(true, Ordering::Relaxed);
        let mut heard = 0;
        for _ in 0..30 {
            heard += rig.block(0.0, &[]).iter().filter(|v| **v == 0.5).count();
        }
        assert_eq!(heard, 4800);
        assert!(!rig.asleep());
    }

    #[test]
    fn stopping_forgets_the_sleep() {
        let mut rig = Rig::new(true, 0);
        rig.silence(5.0);
        assert!(rig.asleep());
        rig.p.stop();
        assert_eq!(rig.silence(3.9), 390);
    }

    #[test]
    fn features_from_sub_categories() {
        let f = features_of("Instrument|Synth");
        assert!(f.contains(&"instrument".to_owned()) && !f.contains(&"audio-effect".to_owned()));
        let f = features_of("Fx|Reverb");
        assert!(f.contains(&"audio-effect".to_owned()));
    }

    #[test]
    fn param_changes_sort_points_and_reuse_queues() {
        let pc = ParamChanges::new(false);
        pc.add(7, 100, 0.5);
        pc.add(7, 10, 0.2);
        pc.add(9, 0, 2.0);
        unsafe {
            assert_eq!(pc.getParameterCount(), 2);
            let q = ComRef::from_raw(pc.getParameterData(0)).unwrap();
            assert_eq!(q.getParameterId(), 7);
            let (mut o, mut v) = (0, 0.0);
            q.getPoint(0, &mut o, &mut v);
            assert_eq!((o, v), (10, 0.2));
            let q = ComRef::from_raw(pc.getParameterData(1)).unwrap();
            q.getPoint(0, &mut o, &mut v);
            assert_eq!(v, 1.0, "0〜1 に収める");
        }
        pc.clear();
        unsafe {
            assert_eq!(pc.getParameterCount(), 0);
        }
    }
}
