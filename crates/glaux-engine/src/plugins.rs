//! CLAP プラグイン(外部の音源)をエンジンで鳴らすための管理。
//!
//! スレッド構成(CLAP のスレッド規約に合わせる):
//! - **プラグインのメインスレッド**(`glaux-plugins`): インスタンスの生成・起動・状態の
//!   読み書き・破棄をすべてここで行う([`glaux_clap::ClapPlugin`] は Send でない)
//! - **オーディオスレッド**: レンダラが処理窓口([`Processor`])を受け取って `process` する
//! - **UI スレッド**: [`PluginManager::sync`] がプロジェクトを見て、どのトラックにどの
//!   プラグインを載せるか(スロットと世代)を決め、メインスレッドへ指示する
//!
//! 処理窓口の受け渡しは [`PluginSlot`] の `AtomicPtr` 1 個ずつ(ロック・アロケーションなし)。
//! オーディオスレッドは受け取った窓口を使い終えたら `outgoing` に戻し、メインスレッドが
//! 止めて破棄する(オーディオスレッドでは解放しない)。

use glaux_clap::{ClapPlugin, ClapProcessor, ParamInfo, PluginInfo};
use glaux_core::{FxId, ParamMap, PluginSource, Project, TrackId};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicPtr, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, OnceLock, Weak};

/// プラグインを載せている所(トラックの音源、またはエフェクト)。
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum PluginOwner {
    Track(TrackId),
    Effect(FxId),
}

impl std::fmt::Display for PluginOwner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PluginOwner::Track(t) => write!(f, "{t}"),
            PluginOwner::Effect(e) => write!(f, "{e}"),
        }
    }
}

/// プロジェクトに載っている CLAP プラグイン(トラックの音源と、トラック・マスターのエフェクト。
/// バイパス中のエフェクトも含む = 切り替えで作り直さない)。(持ち主, プラグイン ID, 状態, パラメータ)
pub fn project_plugins(project: &Project) -> Vec<(PluginOwner, &str, Option<&str>, &ParamMap)> {
    let mut out = Vec::new();
    for t in &project.tracks {
        if let Some(d) = &t.device {
            if let PluginSource::Clap { plugin_id, state } = &d.source {
                out.push((
                    PluginOwner::Track(t.id.clone()),
                    plugin_id.as_str(),
                    state.as_deref(),
                    &d.params,
                ));
            }
        }
    }
    let effects = project
        .tracks
        .iter()
        .flat_map(|t| t.effects.iter())
        .chain(project.master.effects.iter());
    for e in effects {
        if let PluginSource::Clap { plugin_id, state } = &e.source {
            out.push((
                PluginOwner::Effect(e.id.clone()),
                plugin_id.as_str(),
                state.as_deref(),
                &e.params,
            ));
        }
    }
    out
}

/// 同時に載せられるプラグイン数
pub const MAX_PLUGINS: usize = 16;

/// オーディオスレッドへ渡す処理窓口(どのインスタンスのものかを世代で見分ける)。
pub struct Processor {
    pub gen: u64,
    pub clap: ClapProcessor,
}

/// パラメータ変更の受け渡し(プラグインのスレッド → オーディオスレッド)。
/// 積むのはプラグインのスレッドだけ、取り出すのはオーディオスレッドだけ(SPSC、ロックなし)。
pub struct ParamQueue {
    ids: Box<[AtomicU32]>,
    values: Box<[AtomicU64]>,
    head: AtomicUsize,
    tail: AtomicUsize,
}

const PARAM_QUEUE_CAP: usize = 512;

impl Default for ParamQueue {
    fn default() -> Self {
        ParamQueue {
            ids: (0..PARAM_QUEUE_CAP).map(|_| AtomicU32::new(0)).collect(),
            values: (0..PARAM_QUEUE_CAP).map(|_| AtomicU64::new(0)).collect(),
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
        }
    }
}

impl ParamQueue {
    /// 積む(満杯なら false)。
    pub fn push(&self, id: u32, value: f64) -> bool {
        let h = self.head.load(Ordering::Relaxed);
        let t = self.tail.load(Ordering::Acquire);
        if h.wrapping_sub(t) >= PARAM_QUEUE_CAP {
            return false;
        }
        let i = h % PARAM_QUEUE_CAP;
        self.ids[i].store(id, Ordering::Relaxed);
        self.values[i].store(value.to_bits(), Ordering::Relaxed);
        self.head.store(h.wrapping_add(1), Ordering::Release);
        true
    }

    /// 取り出す(オーディオスレッド)。
    pub fn pop(&self) -> Option<(u32, f64)> {
        let t = self.tail.load(Ordering::Relaxed);
        if t == self.head.load(Ordering::Acquire) {
            return None;
        }
        let i = t % PARAM_QUEUE_CAP;
        let v = (
            self.ids[i].load(Ordering::Relaxed),
            f64::from_bits(self.values[i].load(Ordering::Relaxed)),
        );
        self.tail.store(t.wrapping_add(1), Ordering::Release);
        Some(v)
    }
}

/// 処理窓口の受け渡し口(スロットごとに 1 つ)。
#[derive(Default)]
pub struct PluginSlot {
    incoming: AtomicPtr<Processor>,
    outgoing: AtomicPtr<Processor>,
    /// この世代の窓口を返してほしい(0 = 要求なし)
    remove_gen: AtomicU64,
    /// AI・画面以外(プロジェクト)からのパラメータ変更
    pub params: ParamQueue,
}

impl PluginSlot {
    fn swap(ptr: &AtomicPtr<Processor>, p: Option<Box<Processor>>) -> Option<Box<Processor>> {
        let new = p.map_or(std::ptr::null_mut(), Box::into_raw);
        let old = ptr.swap(new, Ordering::AcqRel);
        // SAFETY: このスロットに入るのは Box::into_raw した窓口だけで、swap で所有権ごと取り出す
        (!old.is_null()).then(|| unsafe { Box::from_raw(old) })
    }

    /// メインスレッド: 新しい窓口を置く(前に置いてまだ取られていないものがあれば返す)。
    pub fn put_incoming(&self, p: Box<Processor>) -> Option<Box<Processor>> {
        Self::swap(&self.incoming, Some(p))
    }

    /// オーディオスレッド: 置かれた窓口を受け取る。
    pub fn take_incoming(&self) -> Option<Box<Processor>> {
        if self.incoming.load(Ordering::Acquire).is_null() {
            return None;
        }
        Self::swap(&self.incoming, None)
    }

    /// オーディオスレッド: 使い終えた窓口を返す。返却口が埋まっていれば受け取らずに返す。
    pub fn put_outgoing(&self, p: Box<Processor>) -> Result<(), Box<Processor>> {
        let raw = Box::into_raw(p);
        match self.outgoing.compare_exchange(
            std::ptr::null_mut(),
            raw,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => Ok(()),
            // SAFETY: 置けなかったので所有権はこちらに残っている
            Err(_) => Err(unsafe { Box::from_raw(raw) }),
        }
    }

    pub fn outgoing_free(&self) -> bool {
        self.outgoing.load(Ordering::Acquire).is_null()
    }

    /// メインスレッド: 返された窓口を受け取る。
    pub fn take_outgoing(&self) -> Option<Box<Processor>> {
        if self.outgoing.load(Ordering::Acquire).is_null() {
            return None;
        }
        Self::swap(&self.outgoing, None)
    }

    pub fn request_remove(&self, gen: u64) {
        self.remove_gen.store(gen, Ordering::Release);
    }

    pub fn remove_requested(&self) -> u64 {
        self.remove_gen.load(Ordering::Acquire)
    }
}

impl Drop for PluginSlot {
    fn drop(&mut self) {
        drop(Self::swap(&self.incoming, None));
        drop(Self::swap(&self.outgoing, None));
    }
}

pub fn new_slots() -> [PluginSlot; MAX_PLUGINS] {
    std::array::from_fn(|_| PluginSlot::default())
}

/// プラグインの無い曲の書き出し・解析で使う、空の受け渡し口(誰も積まないので、全部の書き出しで共有する)
pub fn no_slots() -> &'static Arc<[PluginSlot; MAX_PLUGINS]> {
    static NONE: OnceLock<Arc<[PluginSlot; MAX_PLUGINS]>> = OnceLock::new();
    NONE.get_or_init(|| Arc::new(new_slots()))
}

// ---- プラグインの一覧 ----

fn catalog_cell() -> &'static Mutex<Option<Vec<PluginInfo>>> {
    static CATALOG: OnceLock<Mutex<Option<Vec<PluginInfo>>>> = OnceLock::new();
    CATALOG.get_or_init(|| Mutex::new(None))
}

/// 探す場所: CLAP の標準パス + `GLAUX_CLAP_PATH`(区切りは OS の PATH と同じ)。
pub fn search_paths() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    // CLAP と VST3 の追加の探し場所(VST3 はバンドルのフォルダを探す)
    for var in ["GLAUX_CLAP_PATH", "GLAUX_VST3_PATH"] {
        if let Some(p) = std::env::var_os(var) {
            dirs.extend(std::env::split_paths(&p));
        }
    }
    dirs.extend(glaux_clap::default_search_paths());
    dirs
}

/// 調べた結果を覚えておくファイル(`<設定ディレクトリ>/glaux/cache/plugins-scan.json`)
fn scan_cache_path() -> Option<PathBuf> {
    // 単体テストは利用者の設定フォルダに書かない
    if cfg!(test) {
        return None;
    }
    crate::sf2::default_dir()
        .parent()
        .map(|glaux| glaux.join("cache").join("plugins-scan.json"))
}

/// 走査は 1 つずつ(重なると、同じプラグインを 2 つのスレッドが同時に読み込んで動かすことになる)
static SCANNING: Mutex<()> = Mutex::new(());

/// 覚えている一覧(まだ探していなければ None)
fn known_catalog() -> Option<Vec<PluginInfo>> {
    catalog_cell()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// 探して覚える([`SCANNING`] を取ってから呼ぶ)
fn scan_now() -> Vec<PluginInfo> {
    let list = glaux_clap::scan(&search_paths(), scan_cache_path().as_deref());
    *catalog_cell().lock().unwrap_or_else(|e| e.into_inner()) = Some(list.clone());
    list
}

/// インストール済みの CLAP プラグイン(初回だけ探す。探し直すなら [`rescan`])。
/// 探し直している間も、前の一覧があればすぐに返す
pub fn catalog() -> Vec<PluginInfo> {
    if let Some(list) = known_catalog() {
        return list;
    }
    let _one = SCANNING.lock().unwrap_or_else(|e| e.into_inner());
    // 待っている間にほかのスレッドが探し終えていれば、それを使う
    known_catalog().unwrap_or_else(scan_now)
}

/// プラグインを探し直す(インストールした後など)。変わっていないものは読み込まない。
pub fn rescan() -> Vec<PluginInfo> {
    let _one = SCANNING.lock().unwrap_or_else(|e| e.into_inner());
    scan_now()
}

fn test_plugins() -> std::sync::MutexGuard<'static, Vec<PluginInfo>> {
    static C: Mutex<Vec<PluginInfo>> = Mutex::new(Vec::new());
    C.lock().unwrap_or_else(|e| e.into_inner())
}

/// テスト用: 入っていないプラグイン(`glaux_clap::testing` の偽のもの)を [`find`] で見つかるようにする。
#[doc(hidden)]
pub fn add_plugin_for_test(info: PluginInfo) {
    let mut list = test_plugins();
    if !list.iter().any(|p| p.id == info.id) {
        list.push(info);
    }
}

pub fn find(id: &str) -> Option<PluginInfo> {
    if let Some(p) = test_plugins().iter().find(|p| p.id == id) {
        return Some(p.clone());
    }
    catalog().into_iter().find(|p| p.id == id)
}

// ---- 同じプラグインを 2 つのスレッドで同時に動かさない ----

/// プラグインのファイルごとの順番待ち
#[derive(Default)]
pub(crate) struct DllLocks {
    /// 調べる仕事(パラメータの一覧・プリセットの一覧・プリセットを読んだ状態作り)は、終わるまで 1 つずつ
    pub(crate) inspect: Mutex<()>,
    /// インスタンスを作る間(初めてなら DLL の読み込みと初期化も)は、再生用のものも含めて 1 つずつ。
    /// 短いので、プラグインのスレッドが長い調べもの(数千のプリセット)を待つことはない
    create: Mutex<()>,
}

pub(crate) fn dll_locks(path: &std::path::Path) -> Arc<DllLocks> {
    static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<DllLocks>>>> = OnceLock::new();
    LOCKS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(path.to_owned())
        .or_default()
        .clone()
}

/// 調べるために、呼んだスレッドで一時的にインスタンスを作る
pub(crate) fn temporary_plugin(info: &PluginInfo, locks: &DllLocks) -> Result<ClapPlugin, String> {
    let _one = locks.create.lock().unwrap_or_else(|e| e.into_inner());
    glaux_clap::mark_main_thread();
    ClapPlugin::from_info(info).map_err(|e| e.to_string())
}

/// 画面を持つスレッドで順番を待つ。待つ間もウィンドウのメッセージを処理する(先に作っているスレッドの
/// プラグインがこのスレッドの画面へ問い合わせて返事を待つと、互いに待って止まるため)。
/// 長く空かなければ None(順番を待たずに進む)
fn lock_pumping(
    m: &Mutex<()>,
    limit: std::time::Duration,
) -> Option<std::sync::MutexGuard<'_, ()>> {
    let start = std::time::Instant::now();
    loop {
        match m.try_lock() {
            Ok(g) => return Some(g),
            Err(std::sync::TryLockError::Poisoned(e)) => return Some(e.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => {}
        }
        if start.elapsed() >= limit {
            return None;
        }
        glaux_clap::pump_gui_events();
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

// ---- プリセット ----

type PresetList = Arc<Vec<glaux_clap::PresetEntry>>;

/// プラグイン ID → (探したときの、ユーザーが足したフォルダ, 一覧)。フォルダが変わっていれば探し直す
type PresetCache = HashMap<String, (Vec<PathBuf>, PresetList)>;

fn preset_cache() -> &'static Mutex<PresetCache> {
    static C: OnceLock<Mutex<PresetCache>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

/// プラグインのプリセット一覧(初回だけ探す。`rescan` で探し直す)。重いので UI スレッドで呼ばないこと。
pub fn presets(plugin_id: &str, rescan: bool) -> Result<Arc<Vec<glaux_clap::PresetEntry>>, String> {
    let added = crate::preset_paths::all();
    let known = || {
        let c = preset_cache().lock().unwrap_or_else(|e| e.into_inner());
        c.get(plugin_id)
            .filter(|(dirs, _)| *dirs == added)
            .map(|(_, list)| list.clone())
    };
    if let Some(v) = known().filter(|_| !rescan) {
        return Ok(v);
    }
    let info =
        find(plugin_id).ok_or_else(|| format!("CLAP プラグインが見つかりません: {plugin_id}"))?;
    let locks = dll_locks(&info.path);
    let _one = locks.inspect.lock().unwrap_or_else(|e| e.into_inner());
    // 待っている間にほかのスレッドが調べ終えていれば、それを使う
    if let Some(v) = known().filter(|_| !rescan) {
        return Ok(v);
    }
    let mut list = glaux_clap::list_presets(&info.path, &info.id).map_err(|e| e.to_string())?;
    // プラグイン独自の形式(.vital・.fxp など)と、ユーザーが足したフォルダのもの
    let own = glaux_clap::list_ext_presets(&info, &added, &list);
    list.extend(own);
    let list = Arc::new(list);
    preset_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(plugin_id.to_owned(), (added, list.clone()));
    Ok(list)
}

/// プロジェクトに書いてある状態(base64)にプリセットを読み込んだ後の状態(base64)を作る。
/// 呼んだスレッドで一時的にプラグインを作る(再生中のプラグインには触らない。
/// 結果をプロジェクトに書けば、再生中のプラグインは同期で読み込み直す)。
pub fn state_with_preset(
    plugin_id: &str,
    state: Option<&str>,
    preset_id: &str,
) -> Result<String, String> {
    let info =
        find(plugin_id).ok_or_else(|| format!("CLAP プラグインが見つかりません: {plugin_id}"))?;
    let locks = dll_locks(&info.path);
    let _one = locks.inspect.lock().unwrap_or_else(|e| e.into_inner());
    let mut p = temporary_plugin(&info, &locks)?;
    if let Some(bytes) = state.and_then(decode_state) {
        p.load_state(&bytes).map_err(|e| e.to_string())?;
    }
    let (loc, key) = glaux_clap::PresetEntry::parse_id(preset_id);
    p.load_preset(&loc, key.as_deref())
        .map_err(|e| e.to_string())?;
    let bytes = p.save_state().map_err(|e| e.to_string())?;
    Ok(encode_state(&bytes))
}

/// プロジェクトに保存する状態(base64)をバイト列に戻す。
pub fn decode_state(s: &str) -> Option<Vec<u8>> {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.decode(s).ok()
}

pub fn encode_state(bytes: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

// ---- パラメータの情報と今の値(AI・UI 向け) ----

/// プロジェクトに書くパラメータのキー(`device/clap:<id>` の `clap:<id>` 部分)。
pub fn param_key(id: u32) -> String {
    format!("clap:{id}")
}

/// `clap:<id>` → id。
pub fn parse_param_key(key: &str) -> Option<u32> {
    key.strip_prefix("clap:")?.parse().ok()
}

/// デバイスの params から CLAP パラメータの上書き値を取り出す。
fn overrides(params: &glaux_core::ParamMap) -> HashMap<u32, f64> {
    params
        .iter()
        .filter_map(|(k, v)| {
            let id = parse_param_key(k)?;
            let v = match v {
                glaux_core::ParamValue::Float(f) => *f,
                glaux_core::ParamValue::Int(i) => *i as f64,
                glaux_core::ParamValue::Bool(b) => *b as i64 as f64,
                _ => return None,
            };
            Some((id, v))
        })
        .collect()
}

/// プラグインの種類ごとに決まっていること(1 度調べて覚える)
#[derive(Clone)]
struct PluginFacts {
    params: Arc<Vec<ParamInfo>>,
    /// 外部サイドチェインの入力があるか
    sidechain: bool,
}

impl PluginFacts {
    fn read(p: &mut ClapPlugin) -> Self {
        PluginFacts {
            params: Arc::new(p.param_infos()),
            sidechain: p.has_sidechain(),
        }
    }
}

fn facts_cache() -> std::sync::MutexGuard<'static, HashMap<String, PluginFacts>> {
    static C: OnceLock<Mutex<HashMap<String, PluginFacts>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// 調べてあるパラメータの一覧
fn known_param_infos(plugin_id: &str) -> Option<Arc<Vec<ParamInfo>>> {
    facts_cache().get(plugin_id).map(|f| f.params.clone())
}

/// プラグインのパラメータの一覧。まだ誰も読み込んでいなければ、呼んだスレッドで一時的に
/// インスタンスを作って調べる(以後はキャッシュ)。
pub fn param_infos(plugin_id: &str) -> Option<Arc<Vec<ParamInfo>>> {
    facts(plugin_id).map(|f| f.params)
}

/// プラグインに外部サイドチェインの入力(別のトラックの音をキーとして受ける)があるか。
/// 読み込めないプラグインは None。[`param_infos`] と同じく、初めてならプラグインを一時的に作って調べる
pub fn has_sidechain(plugin_id: &str) -> Option<bool> {
    facts(plugin_id).map(|f| f.sidechain)
}

fn facts(plugin_id: &str) -> Option<PluginFacts> {
    let known = || facts_cache().get(plugin_id).cloned();
    if let Some(v) = known() {
        return Some(v);
    }
    let info = find(plugin_id)?;
    let locks = dll_locks(&info.path);
    let _one = locks.inspect.lock().unwrap_or_else(|e| e.into_inner());
    // 待っている間にほかのスレッドが調べ終えていれば、それを使う
    if let Some(v) = known() {
        return Some(v);
    }
    let mut p = temporary_plugin(&info, &locks).ok()?;
    let f = PluginFacts::read(&mut p);
    facts_cache().insert(plugin_id.to_owned(), f.clone());
    Some(f)
}

/// AI に見せる・動かせるパラメータか(自動化でき、隠し・読み取り専用でない)
pub fn is_public_param(p: &ParamInfo) -> bool {
    p.automatable && !p.hidden && !p.readonly
}

/// パラメータ ID → (今の値, 表示用の文字列)
pub type ParamValues = HashMap<u32, (f64, String)>;
/// 状態の保存結果: (状態のバイト列, 上書きしているパラメータの今の値)
type SavedState = (Vec<u8>, Vec<(u32, f64)>);

fn live_values_cell() -> &'static Mutex<HashMap<PluginOwner, ParamValues>> {
    static C: OnceLock<Mutex<HashMap<PluginOwner, ParamValues>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

/// トラックのプラグインの今の値(と表示用の文字列)。読み込み・変更のたびにプラグインの
/// スレッドが更新する。まだ無ければ None
pub fn live_values(owner: &PluginOwner) -> Option<ParamValues> {
    live_values_cell()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(owner)
        .cloned()
}

/// 載せなくなったプラグインの今の値を表から消す
fn forget_live_values(owner: &PluginOwner) {
    live_values_cell()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(owner);
}

/// テスト用: 共有表に「プラグインの今の値」を置く。
#[doc(hidden)]
pub fn set_live_values_for_test(owner: &PluginOwner, id: u32, value: f64, text: &str) {
    live_values_cell()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(owner.clone())
        .or_default()
        .insert(id, (value, text.to_owned()));
}

// ---- つまみの表示(選択肢・目盛り・表示 → 値) ----

/// 表示を聞く相手: 曲の中のプラグイン 1 つ
#[derive(Clone, Copy, Debug)]
pub struct PluginSite<'a> {
    pub owner: &'a PluginOwner,
    pub plugin_id: &'a str,
    /// プロジェクトに書いてある状態(base64)。載っていないときに一時的に作るものへ読み込む
    pub state: Option<&'a str>,
}

/// つまみの値の意味
#[derive(Clone, Debug, PartialEq)]
pub enum ParamLabels {
    /// 離散(32 段まで): 選べる値と表示の全部
    Choices(Vec<(f64, String)>),
    /// 連続・段の多いもの: 範囲の 0・25・50・75・100% の値と表示
    Scale(Vec<(f64, String)>),
}

/// 表示の問い合わせ 1 つ
#[derive(Clone, Debug)]
enum Ask {
    /// 値の表示
    Text(u32, f64),
    /// 選択肢か目盛り
    Labels(u32),
    /// 表示 → 値
    Value(u32, String),
}

#[derive(Clone, Debug)]
enum Answer {
    Text(Option<String>),
    Labels(ParamLabels),
    /// 値と、その値の表示
    Value(Option<(f64, Option<String>)>),
}

/// 表示を、プラグインを載せているスレッドにまとめて聞く数(間にほかの仕事を挟めるように分ける)
const ASK_CHUNK: usize = 32;
/// 載っているプラグインの答えを待つ長さ
const ASK_WAIT: std::time::Duration = std::time::Duration::from_secs(5);
/// 画面の表示のために聞くとき(答えが無くても困らない)の待つ長さ
const ASK_WAIT_SHORT: std::time::Duration = std::time::Duration::from_millis(200);

/// 載っているプラグインへの問い合わせ先
struct LiveHost {
    tx: Weak<mpsc::Sender<HostCmd>>,
    gen: u64,
    plugin_id: String,
}

/// 持ち主 → 問い合わせ先([`PluginManager::sync`] が書く)。送り口は弱い参照で持つ
/// (ここに残っていても、[`PluginManager`] を捨てればプラグインのスレッドは終わる)
fn live_hosts() -> std::sync::MutexGuard<'static, HashMap<PluginOwner, LiveHost>> {
    static C: OnceLock<Mutex<HashMap<PluginOwner, LiveHost>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

type TextFn = fn(u32, f64) -> Option<String>;

fn test_texts() -> std::sync::MutexGuard<'static, HashMap<String, TextFn>> {
    static C: OnceLock<Mutex<HashMap<String, TextFn>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// テスト用: 入っていないプラグインのつまみと、値の表示を置く。
#[doc(hidden)]
pub fn set_params_for_test(plugin_id: &str, infos: Vec<ParamInfo>, text: TextFn) {
    facts_cache().insert(
        plugin_id.to_owned(),
        PluginFacts {
            params: Arc::new(infos),
            sidechain: false,
        },
    );
    test_texts().insert(plugin_id.to_owned(), text);
}

fn answer_with(p: &mut ClapPlugin, infos: &[ParamInfo], asks: &[Ask]) -> Vec<Answer> {
    let info = |id: u32| infos.iter().find(|p| p.id == id);
    asks.iter()
        .map(|a| match a {
            Ask::Text(id, v) => Answer::Text(p.param_value_text(*id, *v).filter(|t| !t.is_empty())),
            Ask::Labels(id) => Answer::Labels(match info(*id) {
                Some(i) if i.has_choices() => ParamLabels::Choices(p.param_choices(*id, i)),
                Some(i) => ParamLabels::Scale(p.param_scale_samples(*id, i)),
                None => ParamLabels::Scale(vec![]),
            }),
            Ask::Value(id, text) => {
                let v = info(*id).and_then(|i| p.param_text_to_value(*id, i, text));
                Answer::Value(v.map(|v| (v, p.param_value_text(*id, v))))
            }
        })
        .collect()
}

/// 載っているプラグインに聞く。`Ok(None)` は載っていない、`Err` は忙しくて時間内に答えが無い
fn ask_live(
    site: PluginSite,
    asks: &[Ask],
    wait: std::time::Duration,
) -> Result<Option<Vec<Answer>>, String> {
    let Some((tx, gen)) = live_hosts()
        .get(site.owner)
        .filter(|h| h.plugin_id == site.plugin_id)
        .and_then(|h| Some((h.tx.upgrade()?, h.gen)))
    else {
        return Ok(None);
    };
    let until = std::time::Instant::now() + wait;
    let mut out = Vec::with_capacity(asks.len());
    for part in asks.chunks(ASK_CHUNK) {
        let (reply, rx) = mpsc::channel();
        let ask = HostCmd::Ask {
            gen,
            asks: part.to_vec(),
            reply,
        };
        if tx.send(ask).is_err() {
            return Ok(None);
        }
        match rx.recv_timeout(until.saturating_duration_since(std::time::Instant::now())) {
            Ok(Some(a)) => out.extend(a),
            // 読み込めなかった・外したところ
            Ok(None) | Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(None),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                return Err("プラグインが応答しません(読み込み中かもしれません)".to_owned())
            }
        }
    }
    Ok(Some(out))
}

/// 一時的に作ったプラグインの答えの覚え(作るのに時間がかかるため)。鍵は (プラグイン, 状態, 問い合わせ)
type AnswerCache = HashMap<(String, u64, String), Answer>;
/// 覚える数の上限(超えたら捨てて覚え直す)
const MAX_ANSWERS: usize = 8192;

fn answer_cache() -> std::sync::MutexGuard<'static, AnswerCache> {
    static C: OnceLock<Mutex<AnswerCache>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// 載っていないプラグインを、呼んだスレッドで一時的に作って聞く(プロジェクトの状態を読み込む)
fn ask_temporary(site: PluginSite, asks: &[Ask]) -> Result<Vec<Answer>, String> {
    let sig = hash_str(site.state);
    let key = |a: &Ask| (site.plugin_id.to_owned(), sig, format!("{a:?}"));
    let known = || -> Option<Vec<Answer>> {
        let c = answer_cache();
        asks.iter().map(|a| c.get(&key(a)).cloned()).collect()
    };
    if let Some(v) = known() {
        return Ok(v);
    }
    let missing = || format!("プラグインが見つかりません: {}", site.plugin_id);
    let infos = param_infos(site.plugin_id).ok_or_else(missing)?;
    let info = find(site.plugin_id).ok_or_else(missing)?;
    let locks = dll_locks(&info.path);
    let _one = locks.inspect.lock().unwrap_or_else(|e| e.into_inner());
    // 待っている間にほかのスレッドが聞き終えていれば、それを使う
    if let Some(v) = known() {
        return Ok(v);
    }
    let mut p = temporary_plugin(&info, &locks)?;
    if let Some(bytes) = site.state.and_then(decode_state) {
        p.load_state(&bytes).map_err(|e| e.to_string())?;
    }
    let out = answer_with(&mut p, &infos, asks);
    let mut c = answer_cache();
    if c.len() + out.len() > MAX_ANSWERS {
        c.clear();
    }
    c.extend(asks.iter().map(key).zip(out.iter().cloned()));
    Ok(out)
}

/// 表示を聞く。載っているプラグインがあればそれに(今の状態での表示になる)、無ければ一時的に作って聞く
fn ask(site: PluginSite, asks: &[Ask]) -> Result<Vec<Answer>, String> {
    if asks.is_empty() {
        return Ok(vec![]);
    }
    if let Some(a) = answer_for_test(site, asks) {
        return Ok(a);
    }
    match ask_live(site, asks, ASK_WAIT)? {
        Some(a) => Ok(a),
        None => ask_temporary(site, asks),
    }
}

fn answer_for_test(site: PluginSite, asks: &[Ask]) -> Option<Vec<Answer>> {
    let text = *test_texts().get(site.plugin_id)?;
    let infos = param_infos(site.plugin_id)?;
    let info = |id: &u32| infos.iter().find(|p| p.id == *id);
    let answer = |a: &Ask| match a {
        Ask::Text(id, v) => Answer::Text(text(*id, *v)),
        Ask::Labels(id) => Answer::Labels(match info(id) {
            Some(i) if i.has_choices() => ParamLabels::Choices(i.choices_with(|v| text(*id, v))),
            Some(i) => ParamLabels::Scale(i.scale_with(|v| text(*id, v))),
            None => ParamLabels::Scale(vec![]),
        }),
        Ask::Value(id, t) => {
            let v = info(id).and_then(|i| i.value_of_text(t, None, |v| text(*id, v)));
            Answer::Value(v.map(|v| (v, text(*id, v))))
        }
    };
    Some(asks.iter().map(answer).collect())
}

/// 載っているプラグインに、値の表示を聞く(つまみの ID, 値)の並びの順に返す。
/// 載っていない・忙しいときは全部 None(表示のためだけにプラグインを作ったり、長く待ったりしない)
pub fn live_param_texts(site: PluginSite, values: &[(u32, f64)]) -> Vec<Option<String>> {
    let asks: Vec<Ask> = values.iter().map(|(id, v)| Ask::Text(*id, *v)).collect();
    if asks.is_empty() {
        return vec![];
    }
    let answers = match answer_for_test(site, &asks) {
        Some(a) => Some(a),
        None => ask_live(site, &asks, ASK_WAIT_SHORT).unwrap_or_default(),
    };
    match answers {
        Some(a) => a
            .into_iter()
            .map(|a| match a {
                Answer::Text(t) => t,
                _ => None,
            })
            .collect(),
        None => vec![None; values.len()],
    }
}

/// つまみの選択肢(離散)か目盛り(連続)を、`ids` の順に返す。
/// プラグインを読み込むことがあるので UI スレッドで呼ばないこと
pub fn param_labels(site: PluginSite, ids: &[u32]) -> Result<Vec<ParamLabels>, String> {
    let asks: Vec<Ask> = ids.iter().map(|id| Ask::Labels(*id)).collect();
    Ok(ask(site, &asks)?
        .into_iter()
        .map(|a| match a {
            Answer::Labels(l) => l,
            _ => ParamLabels::Scale(vec![]),
        })
        .collect())
}

/// 画面の表示(`Comb+`・`200 Hz` など)から、つまみの値(プラグインの単位)と、その値の表示を求める。
/// 決められなければ `Ok(None)`。プラグインを読み込むことがあるので UI スレッドで呼ばないこと
pub fn param_text_to_value(
    site: PluginSite,
    id: u32,
    text: &str,
) -> Result<Option<(f64, Option<String>)>, String> {
    match ask(site, &[Ask::Value(id, text.to_owned())])?.pop() {
        Some(Answer::Value(v)) => Ok(v),
        _ => Ok(None),
    }
}

fn hash_str(s: Option<&str>) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

// ---- メインスレッド ----

enum HostCmd {
    Create {
        slot: usize,
        gen: u64,
        owner: PluginOwner,
        info: PluginInfo,
        state: Option<Vec<u8>>,
        params: Vec<(u32, f64)>,
        sample_rate: f64,
    },
    /// 状態を読み込み直してから上書き値を送る(取り消しで上書きが消えたときなど)
    Reload {
        gen: u64,
        state: Option<Vec<u8>>,
        params: Vec<(u32, f64)>,
    },
    SetParams {
        gen: u64,
        params: Vec<(u32, f64)>,
    },
    Destroy {
        slot: usize,
        gen: u64,
    },
    /// 状態と、指定したパラメータの今の値
    SaveState {
        gen: u64,
        ids: Vec<u32>,
        reply: mpsc::Sender<Result<SavedState, String>>,
    },
    OpenGui {
        gen: u64,
        title: String,
        reply: mpsc::Sender<Result<(), String>>,
    },
    CloseGui {
        gen: u64,
    },
    /// つまみの表示(載っていなければ None を返す)
    Ask {
        gen: u64,
        asks: Vec<Ask>,
        reply: mpsc::Sender<Option<Vec<Answer>>>,
    },
}

/// プラグインのスレッドから UI への知らせ。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PluginEvent {
    /// 画面での操作などで状態が変わった(プロジェクトへ保存するとよい)
    Dirty,
    /// 利用者が画面を閉じた
    GuiClosed,
}

struct Live {
    gen: u64,
    slot: usize,
    owner: PluginOwner,
    plugin: ClapPlugin,
    dying: bool,
    /// この時刻を過ぎたら今の値を読み直す(変更がオーディオスレッドで反映されてから)
    refresh_at: Option<std::time::Instant>,
    /// 起動したときのサンプルレート(再起動に使う)
    sample_rate: f64,
    /// 再起動を頼まれ、オーディオスレッドから処理窓口が返ってくるのを待っている
    restarting: bool,
}

impl Live {
    /// パラメータの変更をオーディオスレッドへ送る。
    fn send_params(&mut self, slots: &[PluginSlot; MAX_PLUGINS], params: &[(u32, f64)]) {
        for &(id, v) in params {
            if !slots[self.slot].params.push(id, v) {
                tracing::warn!("パラメータ変更が多すぎるため一部を捨てました");
                break;
            }
        }
        self.schedule_refresh();
    }

    fn schedule_refresh(&mut self) {
        self.refresh_at = Some(std::time::Instant::now() + std::time::Duration::from_millis(120));
    }

    /// 今の値を読み直して共有の表に書く(AI・UI が読む)。
    fn refresh_values(&mut self) {
        self.refresh_at = None;
        if self.dying {
            return; // 片付け待ち。消した値を書き戻さない
        }
        let Some(infos) = known_param_infos(&self.plugin.id) else {
            return;
        };
        let ids: Vec<u32> = infos
            .iter()
            .filter(|p| is_public_param(p))
            .map(|p| p.id)
            .collect();
        let values: HashMap<u32, (f64, String)> = self
            .plugin
            .param_values(&ids)
            .into_iter()
            .map(|(id, v, t)| (id, (v, t)))
            .collect();
        live_values_cell()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(self.owner.clone(), values);
    }
}

fn host_thread(
    rx: mpsc::Receiver<HostCmd>,
    slots: Arc<[PluginSlot; MAX_PLUGINS]>,
    events: Arc<Mutex<Vec<(u64, PluginEvent)>>>,
) {
    // このスレッドはプラグインのイベントループ(タイマー・fd・画面)をこまめに回す
    glaux_clap::mark_event_loop_thread();
    let mut live: Vec<Live> = Vec::new();
    let retire = |live: &mut Vec<Live>, p: Box<Processor>| {
        if let Some(i) = live.iter().position(|l| l.gen == p.gen) {
            live[i].plugin.deactivate(p.clap);
            if live[i].dying {
                live.remove(i);
                return;
            }
            // 再起動: 止めた窓口を起動し直して(遅延を読み直す)、同じ世代のまま渡し直す
            if live[i].restarting {
                live[i].restarting = false;
                let l = &mut live[i];
                match l.plugin.activate(l.sample_rate) {
                    Ok(proc) => {
                        tracing::info!(
                            "CLAP を再起動しました(slot {}、遅延 {} サンプル)",
                            l.slot,
                            proc.latency()
                        );
                        slots[l.slot].request_remove(0);
                        if let Some(old) = slots[l.slot].put_incoming(Box::new(Processor {
                            gen: l.gen,
                            clap: proc,
                        })) {
                            l.plugin.deactivate(old.clap);
                        }
                    }
                    Err(e) => tracing::warn!("CLAP を再起動できません: {e}"),
                }
            }
        }
    };
    loop {
        // 画面を開いている間はウィンドウのメッセージをこまめに処理する(固まらないように)
        let any_gui = live.iter().any(|l| l.plugin.is_gui_open());
        glaux_clap::pump_gui_events();
        let wait = if any_gui { 8 } else { 30 };
        match rx.recv_timeout(std::time::Duration::from_millis(wait)) {
            Ok(HostCmd::Create {
                slot,
                gen,
                owner,
                info,
                state,
                params,
                sample_rate,
            }) => {
                let made = (|| -> Result<(ClapPlugin, ClapProcessor), glaux_clap::ClapError> {
                    let mut plugin = {
                        let locks = dll_locks(&info.path);
                        let limit = std::time::Duration::from_secs(10);
                        let _one = lock_pumping(&locks.create, limit);
                        ClapPlugin::from_info(&info)?
                    };
                    if let Some(bytes) = &state {
                        if let Err(e) = plugin.load_state(bytes) {
                            tracing::warn!("{}: 保存された状態を戻せません: {e}", info.name);
                        }
                    }
                    let proc = plugin.activate(sample_rate)?;
                    Ok((plugin, proc))
                })();
                match made {
                    Ok((mut plugin, proc)) => {
                        if !facts_cache().contains_key(&info.id) {
                            let f = PluginFacts::read(&mut plugin);
                            facts_cache().insert(info.id.clone(), f);
                        }
                        let mut l = Live {
                            gen,
                            slot,
                            owner,
                            plugin,
                            dying: false,
                            refresh_at: None,
                            sample_rate,
                            restarting: false,
                        };
                        // 上書き値は窓口と一緒に届くよう、窓口を置く前に積む
                        l.send_params(&slots, &params);
                        l.schedule_refresh();
                        live.push(l);
                        if let Some(old) =
                            slots[slot].put_incoming(Box::new(Processor { gen, clap: proc }))
                        {
                            // 前に置いた窓口がまだ使われていなかった
                            retire(&mut live, old);
                        }
                        tracing::info!("CLAP を読み込みました: {} (slot {slot})", info.name);
                    }
                    Err(e) => tracing::warn!("CLAP を読み込めません: {e}"),
                }
            }
            Ok(HostCmd::Reload { gen, state, params }) => {
                if let Some(l) = live.iter_mut().find(|l| l.gen == gen) {
                    if let Some(bytes) = &state {
                        if let Err(e) = l.plugin.load_state(bytes) {
                            tracing::warn!("CLAP の状態を戻せません: {e}");
                        }
                    }
                    l.send_params(&slots, &params);
                }
            }
            Ok(HostCmd::SetParams { gen, params }) => {
                if let Some(l) = live.iter_mut().find(|l| l.gen == gen) {
                    l.send_params(&slots, &params);
                }
            }
            Ok(HostCmd::Destroy { slot, gen }) => {
                if let Some(l) = live.iter_mut().find(|l| l.gen == gen) {
                    l.dying = true;
                    // sync が消した後に、このスレッドが書き戻しているかもしれない
                    // (載せ直したものの値は、この後の Create の読み込みで入る)
                    forget_live_values(&l.owner);
                }
                slots[slot].request_remove(gen);
                // まだオーディオスレッドが受け取っていなければ、ここで取り戻して片付ける
                if let Some(p) = slots[slot].take_incoming() {
                    if p.gen == gen {
                        retire(&mut live, p);
                    } else if let Some(other) = slots[slot].put_incoming(p) {
                        retire(&mut live, other);
                    }
                }
                // 一度も起動していない(窓口を渡していない)ものはそのまま消す
                live.retain(|l| !(l.dying && !l.plugin.is_active()));
            }
            Ok(HostCmd::SaveState { gen, ids, reply }) => {
                let r = match live.iter_mut().find(|l| l.gen == gen) {
                    Some(l) => l
                        .plugin
                        .save_state()
                        .map(|bytes| {
                            let values = l
                                .plugin
                                .param_values(&ids)
                                .into_iter()
                                .map(|(id, v, _)| (id, v))
                                .collect();
                            (bytes, values)
                        })
                        .map_err(|e| e.to_string()),
                    None => Err("プラグインが見つかりません".to_owned()),
                };
                let _ = reply.send(r);
            }
            Ok(HostCmd::OpenGui { gen, title, reply }) => {
                let r = match live.iter_mut().find(|l| l.gen == gen) {
                    Some(l) => l.plugin.open_gui(&title).map_err(|e| e.to_string()),
                    None => Err("プラグインがまだ読み込まれていません".to_owned()),
                };
                let _ = reply.send(r);
            }
            Ok(HostCmd::CloseGui { gen }) => {
                if let Some(l) = live.iter_mut().find(|l| l.gen == gen) {
                    l.plugin.close_gui();
                }
            }
            Ok(HostCmd::Ask { gen, asks, reply }) => {
                let r = live
                    .iter_mut()
                    .find(|l| l.gen == gen && !l.dying)
                    .and_then(|l| {
                        let infos = known_param_infos(&l.plugin.id)?;
                        Some(answer_with(&mut l.plugin, &infos, &asks))
                    });
                let _ = reply.send(r);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
        // オーディオスレッドから返ってきた窓口を片付ける
        for s in slots.iter() {
            if let Some(p) = s.take_outgoing() {
                retire(&mut live, p);
            }
        }
        // 再起動の頼み(処理の遅延が変わったときなど): オーディオスレッドに窓口を返してもらう
        // (返ってきたら retire で起動し直す)。まだ受け取られていない窓口なら、ここで取り戻して直す
        let mut back = Vec::new();
        for l in live.iter_mut() {
            if !l.dying
                && !l.restarting
                && l.plugin.is_active()
                && l.plugin.take_restart_requested()
            {
                l.restarting = true;
                slots[l.slot].request_remove(l.gen);
                if let Some(p) = slots[l.slot].take_incoming() {
                    if p.gen == l.gen {
                        back.push(p);
                    } else if let Some(other) = slots[l.slot].put_incoming(p) {
                        // 入れ直す間に別の窓口が置かれた(ふつうは起きない)
                        back.push(other);
                    }
                }
            }
        }
        for p in back {
            retire(&mut live, p);
        }
        let mut ev = Vec::new();
        for l in live.iter_mut() {
            l.plugin.poll();
            if l.plugin.gui_tick() == glaux_clap::GuiEvent::Closed {
                ev.push((l.gen, PluginEvent::GuiClosed));
            }
            if l.plugin.take_dirty() {
                ev.push((l.gen, PluginEvent::Dirty));
                l.schedule_refresh();
            }
            if l.refresh_at.is_some_and(|t| std::time::Instant::now() >= t) {
                l.refresh_values();
            }
        }
        if !ev.is_empty() {
            events.lock().unwrap_or_else(|e| e.into_inner()).extend(ev);
        }
    }
}

// ---- UI スレッド側 ----

#[derive(Clone)]
struct Assigned {
    slot: usize,
    gen: u64,
    plugin_id: String,
    state_sig: u64,
    sample_rate: f64,
    /// 送ってあるパラメータの上書き値
    params: HashMap<u32, f64>,
}

/// どのトラックにどのプラグインを載せているかを管理する(UI スレッドから使う)。
pub struct PluginManager {
    tx: Arc<mpsc::Sender<HostCmd>>,
    events: Arc<Mutex<Vec<(u64, PluginEvent)>>>,
    assigned: Mutex<HashMap<PluginOwner, Assigned>>,
    next_gen: AtomicU64,
}

impl PluginManager {
    pub fn start(slots: Arc<[PluginSlot; MAX_PLUGINS]>) -> Self {
        let (tx, rx) = mpsc::channel();
        let events = Arc::new(Mutex::new(Vec::new()));
        let ev = events.clone();
        std::thread::Builder::new()
            .name("glaux-plugins".into())
            .spawn(move || host_thread(rx, slots, ev))
            .expect("plugin thread spawn");
        PluginManager {
            tx: Arc::new(tx),
            events,
            assigned: Mutex::new(HashMap::new()),
            next_gen: AtomicU64::new(1),
        }
    }

    /// プロジェクトの CLAP トラックに合わせてプラグインを用意・破棄し、
    /// トラック → (スロット, 世代) の対応を返す(再生データの構築に使う)。
    pub fn sync(&self, project: &Project, sample_rate: f64) -> HashMap<PluginOwner, (u32, u64)> {
        let mut assigned = self.assigned.lock().unwrap_or_else(|e| e.into_inner());
        // 持ち主 → (プラグイン, 状態, 上書き値)
        type Wanted<'a> = (PluginInfo, Option<&'a str>, HashMap<u32, f64>);
        let mut wanted: HashMap<PluginOwner, Wanted> = HashMap::new();
        for (owner, plugin_id, state, params) in project_plugins(project) {
            match find(plugin_id) {
                Some(info) => {
                    wanted.insert(owner, (info, state, overrides(params)));
                }
                None => tracing::warn!("CLAP プラグインが見つかりません: {plugin_id}"),
            }
        }
        // 要らなくなった・中身が変わったものを片付ける
        let stale: Vec<PluginOwner> = assigned
            .iter()
            .filter(|(tid, a)| match wanted.get(*tid) {
                None => true,
                Some((info, _, _)) => info.id != a.plugin_id || a.sample_rate != sample_rate,
            })
            .map(|(tid, _)| tid.clone())
            .collect();
        for tid in stale {
            if let Some(a) = assigned.remove(&tid) {
                forget_live_values(&tid);
                live_hosts().remove(&tid);
                let _ = self.tx.send(HostCmd::Destroy {
                    slot: a.slot,
                    gen: a.gen,
                });
            }
        }
        let as_vec = |m: &HashMap<u32, f64>| -> Vec<(u32, f64)> {
            let mut v: Vec<(u32, f64)> = m.iter().map(|(k, v)| (*k, *v)).collect();
            v.sort_by_key(|(k, _)| *k);
            v
        };
        for (tid, (info, state, params)) in wanted {
            let sig = hash_str(state);
            if let Some(a) = assigned.get_mut(&tid) {
                let removed = a.params.keys().any(|k| !params.contains_key(k));
                if a.state_sig != sig || removed {
                    // 状態が外から変わった(取り消し・AI の操作)か、上書きが消えた:
                    // 状態を読み込み直してから残りの上書き値を送る
                    a.state_sig = sig;
                    let _ = self.tx.send(HostCmd::Reload {
                        gen: a.gen,
                        state: state.and_then(decode_state),
                        params: as_vec(&params),
                    });
                } else {
                    let changed: Vec<(u32, f64)> = params
                        .iter()
                        .filter(|(k, v)| a.params.get(k) != Some(v))
                        .map(|(k, v)| (*k, *v))
                        .collect();
                    if !changed.is_empty() {
                        let _ = self.tx.send(HostCmd::SetParams {
                            gen: a.gen,
                            params: changed,
                        });
                    }
                }
                a.params = params;
                continue;
            }
            let used: Vec<usize> = assigned.values().map(|a| a.slot).collect();
            let Some(slot) = (0..MAX_PLUGINS).find(|s| !used.contains(s)) else {
                tracing::warn!("CLAP プラグインは同時に {MAX_PLUGINS} 個までです");
                continue;
            };
            let gen = self.next_gen.fetch_add(1, Ordering::Relaxed);
            let _ = self.tx.send(HostCmd::Create {
                slot,
                gen,
                owner: tid.clone(),
                info: info.clone(),
                state: state.and_then(decode_state),
                params: as_vec(&params),
                sample_rate,
            });
            live_hosts().insert(
                tid.clone(),
                LiveHost {
                    tx: Arc::downgrade(&self.tx),
                    gen,
                    plugin_id: info.id.clone(),
                },
            );
            assigned.insert(
                tid,
                Assigned {
                    slot,
                    gen,
                    plugin_id: info.id.clone(),
                    state_sig: sig,
                    sample_rate,
                    params,
                },
            );
        }
        assigned
            .iter()
            .map(|(tid, a)| (tid.clone(), (a.slot as u32, a.gen)))
            .collect()
    }

    fn gen_of(&self, owner: &PluginOwner) -> Result<u64, String> {
        self.assigned
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(owner)
            .map(|a| a.gen)
            .ok_or_else(|| "CLAP プラグインが載っていません".to_owned())
    }

    /// プラグインの画面を開く(`title` はウィンドウのタイトル)。
    pub fn open_gui(&self, owner: &PluginOwner, title: &str) -> Result<(), String> {
        let gen = self.gen_of(owner)?;
        let (reply, rx) = mpsc::channel();
        self.tx
            .send(HostCmd::OpenGui {
                gen,
                title: title.to_owned(),
                reply,
            })
            .map_err(|_| "プラグインのスレッドが止まっています".to_owned())?;
        rx.recv_timeout(std::time::Duration::from_secs(10))
            .map_err(|_| "プラグインが応答しません".to_owned())?
    }

    pub fn close_gui(&self, owner: &PluginOwner) {
        if let Ok(gen) = self.gen_of(owner) {
            let _ = self.tx.send(HostCmd::CloseGui { gen });
        }
    }

    /// プラグインのスレッドからの知らせを取り出す(持ち主に直して、重複はまとめる)。
    pub fn take_events(&self) -> Vec<(PluginOwner, PluginEvent)> {
        let raw: Vec<(u64, PluginEvent)> =
            std::mem::take(&mut *self.events.lock().unwrap_or_else(|e| e.into_inner()));
        if raw.is_empty() {
            return vec![];
        }
        let assigned = self.assigned.lock().unwrap_or_else(|e| e.into_inner());
        let mut out: Vec<(PluginOwner, PluginEvent)> = Vec::new();
        for (gen, ev) in raw {
            if let Some((tid, _)) = assigned.iter().find(|(_, a)| a.gen == gen) {
                if !out.iter().any(|(t, e)| t == tid && *e == ev) {
                    out.push((tid.clone(), ev));
                }
            }
        }
        out
    }

    /// 載っているプラグインの今の状態(base64)と、上書きしているパラメータの今の値。
    pub fn save_state(&self, owner: &PluginOwner) -> Result<(String, Vec<(u32, f64)>), String> {
        let (gen, ids) = {
            let assigned = self.assigned.lock().unwrap_or_else(|e| e.into_inner());
            let a = assigned
                .get(owner)
                .ok_or_else(|| "CLAP プラグインが載っていません".to_owned())?;
            (a.gen, a.params.keys().copied().collect::<Vec<u32>>())
        };
        let (reply, rx) = mpsc::channel();
        self.tx
            .send(HostCmd::SaveState { gen, ids, reply })
            .map_err(|_| "プラグインのスレッドが止まっています".to_owned())?;
        let (bytes, values) = rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .map_err(|_| "プラグインが応答しません".to_owned())??;
        Ok((encode_state(&bytes), values))
    }

    /// 保存した状態(と上書き値)をプロジェクトに書く前に呼ぶ(同じものを送り直さないように)。
    pub fn note_state_saved(&self, owner: &PluginOwner, state: &str, params: &[(u32, f64)]) {
        if let Some(a) = self
            .assigned
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(owner)
        {
            a.state_sig = hash_str(Some(state));
            for (id, v) in params {
                a.params.insert(*id, *v);
            }
        }
    }
}

// ---- オフライン(書き出し・解析)用 ----

/// プリセットを 1 音ずつ鳴らす設定(プリセット検索の索引作り用)。
#[derive(Clone, Copy, Debug)]
pub struct PresetRenderSpec {
    pub pitch: u8,
    pub velocity: f32,
    /// 鍵盤を押している秒数
    pub hold: f64,
    /// 1 プリセットあたりの長さ(秒。押している間 + 余韻)
    pub total: f64,
    pub sample_rate: f64,
}

/// プラグイン 1 つを持ち回り、状態やつまみを変えながら 1 音ずつ鳴らす(プリセット検索・つまみの自動合わせ用)。
/// 呼んだスレッドでプラグインを作るので、そのスレッドから動かさないこと(`Send` ではない)。
/// 再生中のプラグインには触らない。
pub struct PluginRenderer {
    /// プリセットの読み込み用(止まったまま使う。起動中のインスタンスに直接読ませると鳴らなくなる
    /// プラグインがある: Surge XT)
    loader: ClapPlugin,
    plugin: ClapPlugin,
    proc: Option<ClapProcessor>,
    sample_rate: f64,
}

const RENDER_BLOCK: usize = 512;

impl PluginRenderer {
    pub fn new(plugin_id: &str, sample_rate: f64) -> Result<Self, String> {
        let info = find(plugin_id)
            .ok_or_else(|| format!("CLAP プラグインが見つかりません: {plugin_id}"))?;
        glaux_clap::mark_main_thread();
        glaux_clap::mark_audio_thread();
        let loader = ClapPlugin::from_info(&info).map_err(|e| e.to_string())?;
        let mut plugin = ClapPlugin::from_info(&info).map_err(|e| e.to_string())?;
        let proc = plugin.activate(sample_rate).map_err(|e| e.to_string())?;
        Ok(PluginRenderer {
            loader,
            plugin,
            proc: Some(proc),
            sample_rate,
        })
    }

    /// 状態(`save_state` のバイト列)を読み込む。
    pub fn load_state(&mut self, state: &[u8]) -> Result<(), String> {
        self.plugin.load_state(state).map_err(|e| e.to_string())?;
        self.plugin.poll();
        Ok(())
    }

    /// プリセットを読み込む(読み込み用のインスタンスで読んで状態を移す)。読み込んだ状態を返す。
    pub fn load_preset(&mut self, preset: &glaux_clap::PresetEntry) -> Result<Vec<u8>, String> {
        self.loader
            .load_preset(&preset.location, preset.load_key.as_deref())
            .map_err(|e| e.to_string())?;
        let state = self.loader.save_state().map_err(|e| e.to_string())?;
        self.load_state(&state)?;
        Ok(state)
    }

    /// つまみの情報と今の値(公開されているもの)。
    pub fn params(&mut self) -> Vec<(ParamInfo, f64)> {
        params_with_values(&mut self.plugin, is_public_param)
    }

    /// つまみ `params`(プラグインの単位)を送ってから 1 音鳴らす(モノラル)。前の音の余韻は消してから鳴らす。
    pub fn render(
        &mut self,
        params: &[(u32, f64)],
        spec: PresetRenderSpec,
    ) -> Result<Vec<f32>, String> {
        use glaux_clap::NoteMsg;
        let proc = self.proc.as_mut().ok_or("プラグインが止まっています")?;
        let sr = self.sample_rate;
        // 無音を流す(状態・つまみの反映と、前の音の余韻の消去)。最初のブロックでつまみを送る
        let blocks = ((3.0 * sr) as usize).div_ceil(RENDER_BLOCK);
        let mut quiet = 0;
        for i in 0..blocks {
            let mut msgs = Vec::new();
            if i == 0 {
                msgs.push(NoteMsg::AllOff { time: 0 });
                msgs.extend(params.iter().map(|&(id, value)| NoteMsg::Param {
                    time: 0,
                    id,
                    value,
                }));
            }
            proc.process(RENDER_BLOCK, &msgs);
            let peak = proc
                .output()
                .map(|(l, r)| {
                    l[..RENDER_BLOCK]
                        .iter()
                        .chain(&r[..RENDER_BLOCK])
                        .fold(0.0f32, |m, v| m.max(v.abs()))
                })
                .unwrap_or(0.0);
            quiet = if peak < 1e-4 { quiet + 1 } else { 0 };
            // 読み込み直後の数ブロックは必ず流す(プラグインが次の処理で音色を切り替えることがある)
            if i >= 8 && quiet >= 4 {
                break;
            }
        }
        let hold = (spec.hold * sr) as usize;
        let total = ((spec.total * sr) as usize).max(hold + RENDER_BLOCK);
        let mut out = Vec::with_capacity(total);
        let mut pos = 0;
        while pos < total {
            let n = RENDER_BLOCK.min(total - pos);
            let mut msgs = Vec::new();
            if pos == 0 {
                msgs.push(NoteMsg::On {
                    time: 0,
                    key: spec.pitch,
                    velocity: spec.velocity,
                    note_id: None,
                });
            }
            if hold >= pos && hold < pos + n {
                msgs.push(NoteMsg::Off {
                    time: (hold - pos) as u32,
                    key: spec.pitch,
                });
            }
            proc.process(n, &msgs);
            match proc.output() {
                Some((l, r)) => out.extend(l[..n].iter().zip(&r[..n]).map(|(a, b)| (a + b) * 0.5)),
                None => out.extend(std::iter::repeat_n(0.0, n)),
            }
            pos += n;
        }
        if proc.has_failed() {
            return Err("プラグインの処理に失敗しました".into());
        }
        Ok(out)
    }
}

impl Drop for PluginRenderer {
    fn drop(&mut self) {
        if let Some(mut proc) = self.proc.take() {
            proc.stop();
            self.plugin.deactivate(proc);
        }
    }
}

/// `keep` のつまみの情報と今の値
fn params_with_values(
    plugin: &mut ClapPlugin,
    keep: impl Fn(&ParamInfo) -> bool,
) -> Vec<(ParamInfo, f64)> {
    let infos: Vec<ParamInfo> = plugin.param_infos().into_iter().filter(keep).collect();
    let ids: Vec<u32> = infos.iter().map(|p| p.id).collect();
    let values: HashMap<u32, f64> = plugin
        .param_values(&ids)
        .into_iter()
        .map(|(id, v, _)| (id, v))
        .collect();
    infos
        .into_iter()
        .map(|p| {
            let v = values.get(&p.id).copied().unwrap_or(p.default);
            (p, v)
        })
        .collect()
}

/// 同じプラグイン 1 つでプリセットを順に読み込み、1 音ずつ鳴らす(モノラル)。
/// 呼んだスレッドでプラグインを作る(再生中のプラグインには触らない。別スレッドで呼ぶこと)。
/// `each(何番目か, 結果)` が false を返したらそこでやめる。
pub fn render_presets(
    plugin_id: &str,
    presets: &[glaux_clap::PresetEntry],
    spec: PresetRenderSpec,
    mut each: impl FnMut(usize, Result<Vec<f32>, String>) -> bool,
) -> Result<(), String> {
    let mut r = PluginRenderer::new(plugin_id, spec.sample_rate)?;
    for (i, preset) in presets.iter().enumerate() {
        let result = r.load_preset(preset).and_then(|_| r.render(&[], spec));
        if !each(i, result) {
            break;
        }
    }
    Ok(())
}

/// 書き出しなどのために、呼んだスレッドでプラグインを作って起動する。
/// 戻り値のプラグインは、レンダリングが終わったら [`OfflinePlugins::finish`] で片付ける。
pub struct OfflinePlugins {
    plugins: Vec<(u64, ClapPlugin)>,
}

impl OfflinePlugins {
    /// プロジェクトの CLAP トラックのプラグインを作り、`slots` に窓口を置く。
    pub fn create(
        project: &Project,
        sample_rate: f64,
        slots: &[PluginSlot; MAX_PLUGINS],
    ) -> (Self, HashMap<PluginOwner, (u32, u64)>) {
        glaux_clap::mark_main_thread();
        glaux_clap::mark_audio_thread();
        let mut plugins = Vec::new();
        let mut map = HashMap::new();
        for (owner, plugin_id, state, params) in project_plugins(project) {
            if plugins.len() >= MAX_PLUGINS {
                break;
            }
            let Some(info) = find(plugin_id) else {
                continue;
            };
            let made = (|| -> Result<(ClapPlugin, ClapProcessor), glaux_clap::ClapError> {
                let mut p = ClapPlugin::from_info(&info)?;
                if let Some(bytes) = state.and_then(decode_state) {
                    p.load_state(&bytes)?;
                }
                let proc = p.activate(sample_rate)?;
                Ok((p, proc))
            })();
            match made {
                Ok((p, proc)) => {
                    let slot = plugins.len();
                    let gen = slot as u64 + 1;
                    // プロジェクトの上書き値も最初のブロックで送る
                    for (id, v) in overrides(params) {
                        slots[slot].params.push(id, v);
                    }
                    let _ = slots[slot].put_incoming(Box::new(Processor { gen, clap: proc }));
                    map.insert(owner, (slot as u32, gen));
                    plugins.push((gen, p));
                }
                Err(e) => tracing::warn!("書き出し用に CLAP を用意できません: {e}"),
            }
        }
        (OfflinePlugins { plugins }, map)
    }

    /// 世代 `gen` のプラグインのつまみと今の値(状態を読み込んだ後の値。曲の上書き値は入っていない)
    pub(crate) fn params_of(&mut self, gen: u64) -> Vec<(ParamInfo, f64)> {
        self.plugins
            .iter_mut()
            .find(|(g, _)| *g == gen)
            .map(|(_, p)| params_with_values(p, |_| true))
            .unwrap_or_default()
    }

    /// レンダラから回収した窓口を渡して片付ける。
    pub fn finish(mut self, processors: Vec<Box<Processor>>) {
        for p in processors {
            if let Some((_, plugin)) = self.plugins.iter_mut().find(|(g, _)| *g == p.gen) {
                plugin.deactivate(p.clap);
            }
        }
    }
}

/// 実プラグインを使うテスト。`GLAUX_TEST_CLAP` に音源の `.clap`(例: Surge XT)を
/// 指定したときだけ動く(無ければ何もせず成功扱い)。
#[cfg(test)]
mod tests {
    use super::*;

    /// 載せなくなったプラグインの値は、曲を反映したときに表から消える(ほかの持ち主の値は残る)
    #[test]
    fn live_values_of_removed_plugins_are_forgotten() {
        let manager = PluginManager::start(Arc::new(new_slots()));
        let gone = PluginOwner::Track(TrackId::new());
        let other = PluginOwner::Track(TrackId::new());
        for o in [&gone, &other] {
            set_live_values_for_test(o, 1, 0.5, "半分");
        }
        manager.assigned.lock().unwrap().insert(
            gone.clone(),
            Assigned {
                slot: 0,
                gen: 1,
                plugin_id: "org.example.none".into(),
                state_sig: 0,
                sample_rate: 48_000.0,
                params: HashMap::new(),
            },
        );
        assert!(manager.sync(&Project::new("t"), 48_000.0).is_empty());
        assert!(live_values(&gone).is_none());
        assert!(live_values(&other).is_some());
        forget_live_values(&other);
    }

    /// 同じ DLL は同じ順番待ちになり、画面を持つスレッドは空くのを待つが、待ち続けはしない
    #[test]
    fn plugins_of_the_same_file_wait_for_each_other_but_not_forever() {
        use std::time::Duration;
        let a = dll_locks(std::path::Path::new("test/a.clap"));
        assert!(Arc::ptr_eq(
            &a,
            &dll_locks(std::path::Path::new("test/a.clap"))
        ));
        let b = dll_locks(std::path::Path::new("test/b.clap"));
        let held = a.create.lock().unwrap();
        assert!(lock_pumping(&b.create, Duration::ZERO).is_some());
        assert!(lock_pumping(&a.create, Duration::from_millis(20)).is_none());
        std::thread::scope(|s| {
            let waiting = s.spawn(|| lock_pumping(&a.create, Duration::from_secs(30)).is_some());
            std::thread::sleep(Duration::from_millis(20));
            assert!(!waiting.is_finished(), "空くまで待つ");
            drop(held);
            assert!(waiting.join().unwrap());
        });
    }

    /// 何本のスレッドから同時に聞いても、走査は重ならず、同じ一覧が返る
    #[test]
    fn asking_for_the_catalog_from_many_threads_gives_one_answer() {
        let _serial = serial();
        let want = rescan();
        std::thread::scope(|s| {
            for k in 0..8 {
                let want = &want;
                s.spawn(move || {
                    let got = if k % 4 == 0 { rescan() } else { catalog() };
                    assert_eq!(&got, want);
                });
            }
        });
    }

    /// 実プラグインを使うテストは 1 つずつ回す(テストごとにプラグインのスレッドを立てるので、並べると
    /// JUCE 製など「メッセージのスレッドはプロセスに 1 つ」のプラグインが取り合いになる。探し場所の
    /// 環境変数 GLAUX_CLAP_PATH もテストごとに書き換える)
    fn serial() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: Mutex<()> = Mutex::new(());
        glaux_clap::set_event_loop_support(false);
        LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }
    use crate::data::{build_playback_data, SampleBank};
    use crate::render::{Renderer, Shared};
    use glaux_core::{Clip, ClipContent, ClipId, Device, Note, NoteId, Tick, Track, TrackKind};

    /// テスト用プラグインのある場所を探し先に加え、音源の ID を返す
    fn setup() -> Option<String> {
        let path = PathBuf::from(std::env::var_os("GLAUX_TEST_CLAP")?);
        let dir = path.parent()?.to_owned();
        std::env::set_var("GLAUX_CLAP_PATH", &dir);
        rescan()
            .into_iter()
            .find(|p| p.is_instrument())
            .map(|p| p.id)
    }

    fn project_with_plugin(plugin_id: &str) -> Project {
        let mut project = Project::new("t");
        let mut track = Track::new(TrackId::new(), "Synth", TrackKind::Midi);
        track.device = Some(Device {
            source: PluginSource::Clap {
                plugin_id: plugin_id.to_owned(),
                state: None,
            },
            params: Default::default(),
        });
        let mut clip = Clip::new_midi(ClipId::new(), "c", Tick(0), Tick(3840));
        if let ClipContent::Midi { notes, .. } = &mut clip.content {
            // 0.5 秒目から 0.5 秒の C4(120BPM: 960 tick = 0.5 秒)
            notes.push(Note {
                locked: false,
                id: NoteId::new(),
                pos: Tick(960),
                dur: Tick(960),
                pitch: 60,
                vel: 110,
                articulation: Default::default(),
                pitch_curve: vec![],
                glide_ms: None,
                vibrato: None,
                volume_curve: vec![],
                brightness_curve: vec![],
                condition: None,
            });
        }
        track.clips.push(clip);
        project.tracks.push(track);
        project
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
    }

    /// VST3 のプラグイン(`GLAUX_TEST_VST3` に音源、`GLAUX_TEST_VST3_FX` にエフェクトの `.vst3`)を
    /// 探し場所に足して探し、ID を返す
    fn setup_vst3(var: &str, instrument: bool) -> Option<String> {
        let path = PathBuf::from(std::env::var_os(var)?);
        std::env::set_var("GLAUX_VST3_PATH", path.parent()?);
        rescan()
            .into_iter()
            .find(|p| {
                p.path == path
                    && if instrument {
                        p.is_instrument()
                    } else {
                        p.is_effect()
                    }
            })
            .map(|p| p.id)
    }

    #[test]
    fn vst3_instrument_and_effect_render_offline() {
        let _serial = serial();
        let Some(id) = setup_vst3("GLAUX_TEST_VST3", true) else {
            eprintln!("GLAUX_TEST_VST3 が未設定のためスキップ");
            return;
        };
        assert!(glaux_clap::is_vst3_id(&id));
        let project = project_with_plugin(&id);
        let out = crate::export::render_project(&project, 48_000.0, &SampleBank::default())
            .expect("書き出せる");
        let sec = |a: f64, b: f64| &out[(a * 96_000.0) as usize..(b * 96_000.0) as usize];
        assert!(
            rms(sec(0.1, 0.4)) < 1e-4,
            "ノート前は無音: {}",
            rms(sec(0.1, 0.4))
        );
        assert!(
            rms(sec(0.6, 0.9)) > 1e-3,
            "VST3 の音源で鳴る: {}",
            rms(sec(0.6, 0.9))
        );
        // VST3 のエフェクトを内蔵の音源のトラックに挿しても音が通る
        let Some(fx) = setup_vst3("GLAUX_TEST_VST3_FX", false) else {
            return;
        };
        let mut p = project_with_plugin(&id);
        p.tracks[0].device = Some(Device::builtin("subtractive"));
        p.tracks[0].effects.push(glaux_core::Effect {
            id: glaux_core::FxId::new(),
            source: PluginSource::Clap {
                plugin_id: fx,
                state: None,
            },
            bypass: false,
            params: Default::default(),
            ui: Default::default(),
        });
        let out = crate::export::render_project(&p, 48_000.0, &SampleBank::default())
            .expect("書き出せる");
        let wet = rms(&out[(0.6 * 96_000.0) as usize..(0.9 * 96_000.0) as usize]);
        assert!(wet > 1e-3, "VST3 のエフェクトを通っても鳴る: {wet}");
    }

    #[test]
    fn offline_render_plays_the_plugin() {
        let _serial = serial();
        let Some(id) = setup() else {
            eprintln!("GLAUX_TEST_CLAP が未設定のためスキップ");
            return;
        };
        let project = project_with_plugin(&id);
        let out = crate::export::render_project(&project, 48_000.0, &SampleBank::default())
            .expect("書き出せる");
        // ステレオ interleaved。0.1〜0.4 秒は無音、0.6〜0.9 秒は鳴っている
        let sec = |a: f64, b: f64| &out[(a * 96_000.0) as usize..(b * 96_000.0) as usize];
        assert!(
            rms(sec(0.1, 0.4)) < 1e-4,
            "ノート前は無音: {}",
            rms(sec(0.1, 0.4))
        );
        assert!(
            rms(sec(0.6, 0.9)) > 1e-3,
            "プラグインで鳴る: {}",
            rms(sec(0.6, 0.9))
        );
    }

    #[test]
    fn realtime_path_receives_processor_plays_and_releases() {
        let _serial = serial();
        let Some(id) = setup() else {
            eprintln!("GLAUX_TEST_CLAP が未設定のためスキップ");
            return;
        };
        let mut project = project_with_plugin(&id);
        let tid = project.tracks[0].id.clone();
        let shared = Arc::new(Shared::new(Default::default()));
        let manager = PluginManager::start(shared.plugin_slots.clone());
        let mut bank = SampleBank::default();
        bank.plugin_slots = manager.sync(&project, 48_000.0);
        assert!(bank
            .plugin_slots
            .contains_key(&PluginOwner::Track(tid.clone())));
        shared
            .data
            .store(Arc::new(build_playback_data(&project, 48_000.0, &bank)));

        // オーディオスレッド役: 窓口が届くまで停止中に回す → 再生して 1 秒ぶん鳴らす
        let mut r = Renderer::new(shared.clone());
        let mut buf = vec![0.0f32; 960 * 2];
        for _ in 0..300 {
            r.process(&mut buf, 2);
            if shared.plugin_slots[0].remove_requested() == 0 && r_has_plugin(&mut r) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(r_has_plugin(&mut r), "窓口がオーディオスレッドに届く");
        shared
            .playing
            .store(true, std::sync::atomic::Ordering::Release);
        let mut loud = 0.0f32;
        for _ in 0..50 {
            r.process(&mut buf, 2);
            loud = loud.max(rms(&buf));
        }
        assert!(loud > 1e-3, "再生で鳴る: {loud}");

        // 状態を保存できる
        let state = manager
            .save_state(&PluginOwner::Track(tid.clone()))
            .expect("状態を保存できる");
        assert!(!state.0.is_empty());

        // 音源を外すと窓口が返却される
        project.tracks[0].device = None;
        bank.plugin_slots = manager.sync(&project, 48_000.0);
        assert!(bank.plugin_slots.is_empty());
        shared
            .data
            .store(Arc::new(build_playback_data(&project, 48_000.0, &bank)));
        // 外す指示はプラグインのスレッドを経由して届くので、少し待ちながら回す
        for _ in 0..100 {
            r.process(&mut buf, 2);
            if !r_has_plugin(&mut r) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(!r_has_plugin(&mut r), "外したら窓口を手放す");
    }

    fn r_has_plugin(r: &mut Renderer) -> bool {
        r.has_plugins()
    }

    /// ゼロ交差から周波数を推定(ステレオ interleaved の左)
    fn freq_of(stereo: &[f32], sr: f32) -> f32 {
        let l: Vec<f32> = stereo.iter().step_by(2).copied().collect();
        let c: Vec<usize> = (1..l.len())
            .filter(|&i| l[i - 1] < 0.0 && l[i] >= 0.0)
            .collect();
        if c.len() < 2 {
            return 0.0;
        }
        (c.len() - 1) as f32 * sr / (c[c.len() - 1] - c[0]) as f32
    }

    /// 名前に `needle` を含む、操作できる連続値のパラメータ
    fn find_param(plugin_id: &str, needle: &str) -> Option<ParamInfo> {
        param_infos(plugin_id)?
            .iter()
            .find(|p| is_public_param(p) && !p.stepped && p.name.to_lowercase().contains(needle))
            .cloned()
    }

    /// 表示から値を求め、載っているプラグインに聞いても、一時的に作って聞いても同じ答えになる
    fn check_displayed_texts(id: &str) {
        let infos = param_infos(id).expect("つまみの一覧");
        let public: Vec<&ParamInfo> = infos.iter().filter(|p| is_public_param(p)).collect();
        let modules: std::collections::BTreeSet<&str> =
            public.iter().map(|p| p.module.as_str()).collect();
        eprintln!("{id}: つまみ {} 個、所属 {modules:?}", public.len());
        let project = project_with_plugin(id);
        let owner = PluginOwner::Track(project.tracks[0].id.clone());
        let site = PluginSite {
            owner: &owner,
            plugin_id: id,
            state: None,
        };
        let ids: Vec<u32> = public.iter().map(|p| p.id).collect();
        let started = std::time::Instant::now();
        assert!(ask_live(site, &[Ask::Labels(ids[0])], ASK_WAIT)
            .unwrap()
            .is_none());
        let temporary = param_labels(site, &ids).expect("一時的に作って聞く");
        eprintln!("一時的に作って {:?}", started.elapsed());

        let shared = Arc::new(Shared::new(Default::default()));
        let manager = PluginManager::start(shared.plugin_slots.clone());
        manager.sync(&project, 48_000.0);
        // 読み込みが終わるまで待ってもらう
        while ask_live(site, &[Ask::Labels(ids[0])], ASK_WAIT).is_err() {}
        let started = std::time::Instant::now();
        let live = param_labels(site, &ids).expect("載っているプラグインに聞く");
        eprintln!("載っているものに {:?}", started.elapsed());
        assert_eq!(live.len(), temporary.len());
        let same = live.iter().zip(&temporary).filter(|(a, b)| a == b).count();
        eprintln!("同じ答え {same} / {}", live.len());
        assert!(same * 10 >= live.len() * 9);

        // 選択肢の名前・目盛りの表示をそのまま渡すと、その表示の値に戻る
        let (mut asked, mut wrong) = (0, 0);
        for (p, l) in public.iter().zip(&live) {
            let list = match l {
                ParamLabels::Choices(c) => {
                    assert!(p.has_choices());
                    c
                }
                ParamLabels::Scale(s) => s,
            };
            for (v, t) in list {
                asked += 1;
                let got = param_text_to_value(site, p.id, t).unwrap();
                let squash = |s: &str| s.to_lowercase().replace(' ', "");
                let ok = got
                    .as_ref()
                    .and_then(|(_, shown)| shown.as_deref())
                    .is_some_and(|s| squash(s) == squash(t));
                if !ok {
                    wrong += 1;
                    if wrong <= 20 {
                        eprintln!("  {} / {}: {v} \"{t}\" → {got:?}", p.module, p.name);
                    }
                }
            }
        }
        eprintln!("表示から戻らなかった {wrong} / {asked}");
        assert!(wrong * 20 <= asked, "{wrong} / {asked}");
        // 目盛りに無い周波数も、フィルターのカットオフに直せる
        for (p, l) in public.iter().zip(&live) {
            let ParamLabels::Scale(s) = l else { continue };
            if !p.name.to_lowercase().contains("cutoff")
                || !s.iter().all(|(_, t)| t.ends_with("Hz"))
            {
                continue;
            }
            let (v, shown) = param_text_to_value(site, p.id, "200 Hz").unwrap().unwrap();
            let hz = shown
                .as_deref()
                .and_then(|t| t.split(' ').next()?.parse().ok());
            let hz: f64 = hz.unwrap_or_else(|| panic!("{shown:?}"));
            eprintln!("{} / {}: 200 Hz → {v} {shown:?}", p.module, p.name);
            assert!((hz - 200.0).abs() < 2.0, "{shown:?}");
        }
        // 外すと、載っているものとしては聞けなくなる
        manager.sync(&Project::new("t"), 48_000.0);
        assert!(ask_live(site, &[Ask::Labels(ids[0])], ASK_WAIT)
            .unwrap()
            .is_none());
    }

    #[test]
    fn displayed_texts_of_a_real_clap_turn_back_into_values() {
        let _serial = serial();
        let Some(first) = setup() else {
            eprintln!("GLAUX_TEST_CLAP が未設定のためスキップ");
            return;
        };
        // ほかに入っている音源ではなく、指定したファイルのもの
        let path = std::env::var_os("GLAUX_TEST_CLAP").map(PathBuf::from);
        let id = catalog()
            .into_iter()
            .find(|p| Some(&p.path) == path.as_ref() && p.is_instrument())
            .map_or(first, |p| p.id);
        check_displayed_texts(&id);
    }

    #[test]
    fn displayed_texts_of_a_real_vst3_turn_back_into_values() {
        let _serial = serial();
        let Some(id) = setup_vst3("GLAUX_TEST_VST3", true) else {
            eprintln!("GLAUX_TEST_VST3 が未設定のためスキップ");
            return;
        };
        check_displayed_texts(&id);
    }

    #[test]
    fn project_param_override_reaches_plugin_and_live_values() {
        let _serial = serial();
        let Some(id) = setup() else {
            eprintln!("GLAUX_TEST_CLAP が未設定のためスキップ");
            return;
        };
        let target = find_param(&id, "volume").expect("音量のパラメータがある");
        eprintln!(
            "対象: {} / {} [{}..{}]",
            target.module, target.name, target.min, target.max
        );
        let mut project = project_with_plugin(&id);
        let tid = project.tracks[0].id.clone();
        let shared = Arc::new(Shared::new(Default::default()));
        let manager = PluginManager::start(shared.plugin_slots.clone());
        let mut bank = SampleBank::default();
        let mut r = Renderer::new(shared.clone());
        let mut buf = vec![0.0f32; 480 * 2];
        let mut run = |r: &mut Renderer, ms: u64| {
            let until = std::time::Instant::now() + std::time::Duration::from_millis(ms);
            while std::time::Instant::now() < until {
                r.process(&mut buf, 2);
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        bank.plugin_slots = manager.sync(&project, 48_000.0);
        shared
            .data
            .store(Arc::new(build_playback_data(&project, 48_000.0, &bank)));
        run(&mut r, 600);
        let before =
            live_values(&PluginOwner::Track(tid.clone())).and_then(|m| m.get(&target.id).cloned());
        eprintln!("変更前: {before:?}");
        assert!(before.is_some(), "読み込み後に今の値が共有される");

        // AI の set_param 相当: 上書き値を書いて同期 → オーディオスレッド経由でプラグインへ
        let want = target.min;
        project.tracks[0]
            .device
            .as_mut()
            .unwrap()
            .params
            .insert(param_key(target.id), glaux_core::ParamValue::Float(want));
        bank.plugin_slots = manager.sync(&project, 48_000.0);
        shared
            .data
            .store(Arc::new(build_playback_data(&project, 48_000.0, &bank)));
        run(&mut r, 600);
        let after = live_values(&PluginOwner::Track(tid.clone()))
            .and_then(|m| m.get(&target.id).cloned())
            .unwrap();
        eprintln!("変更後: {after:?}");
        assert!((after.0 - want).abs() < 1e-6, "上書き値がプラグインに届く");

        // 保存すると上書き値の今の値も返る
        let (_, values) = manager
            .save_state(&PluginOwner::Track(tid.clone()))
            .unwrap();
        assert_eq!(values.len(), 1);
        assert!((values[0].1 - want).abs() < 1e-6);
    }

    #[test]
    fn automation_lane_moves_plugin_param_in_export() {
        let _serial = serial();
        let Some(id) = setup() else {
            eprintln!("GLAUX_TEST_CLAP が未設定のためスキップ");
            return;
        };
        let target = find_param(&id, "volume").expect("音量のパラメータがある");
        let mut project = project_with_plugin(&id);
        // 1 小節まるごと鳴らし、音量を 最大 → 最小 に下げていく
        if let ClipContent::Midi { notes, .. } = &mut project.tracks[0].clips[0].content {
            notes[0].pos = Tick(0);
            notes[0].dur = Tick(3840);
        }
        project.tracks[0]
            .automation
            .push(glaux_core::AutomationLane {
                target: glaux_core::ParamPath::device(param_key(target.id)),
                points: vec![
                    glaux_core::AutomationPoint {
                        tick: Tick(0),
                        value: target.max,
                        curve: glaux_core::Curve::Linear,
                    },
                    glaux_core::AutomationPoint {
                        tick: Tick(3840),
                        value: target.min,
                        curve: glaux_core::Curve::Linear,
                    },
                ],
            });
        let out =
            crate::export::render_project(&project, 48_000.0, &SampleBank::default()).unwrap();
        let sec = |a: f64, b: f64| &out[(a * 96_000.0) as usize..(b * 96_000.0) as usize];
        let (head, tail) = (rms(sec(0.2, 0.5)), rms(sec(1.5, 1.9)));
        eprintln!("head {head} tail {tail}");
        assert!(
            head > tail * 3.0,
            "オートメーションで音量が下がる: {head} {tail}"
        );
    }

    #[test]
    fn pitch_curve_bends_plugin_note() {
        let _serial = serial();
        let Some(id) = setup() else {
            eprintln!("GLAUX_TEST_CLAP が未設定のためスキップ");
            return;
        };
        // A4 を 1 小節。後半はピッチカーブで +12 半音(1 オクターブ上)
        let mut project = project_with_plugin(&id);
        if let ClipContent::Midi { notes, .. } = &mut project.tracks[0].clips[0].content {
            notes[0].pos = Tick(0);
            notes[0].dur = Tick(3840);
            notes[0].pitch = 69;
            notes[0].pitch_curve = vec![
                glaux_core::PitchPoint {
                    tick: Tick(0),
                    cents: 0.0,
                    shape: Default::default(),
                },
                glaux_core::PitchPoint {
                    tick: Tick(1800),
                    cents: 0.0,
                    shape: Default::default(),
                },
                glaux_core::PitchPoint {
                    tick: Tick(1920),
                    cents: 1200.0,
                    shape: Default::default(),
                },
            ];
        }
        let out =
            crate::export::render_project(&project, 48_000.0, &SampleBank::default()).unwrap();
        let sec = |a: f64, b: f64| &out[(a * 96_000.0) as usize..(b * 96_000.0) as usize];
        let (f1, f2) = (
            freq_of(sec(0.3, 0.8), 48_000.0),
            freq_of(sec(1.3, 1.8), 48_000.0),
        );
        eprintln!("前半 {f1} Hz / 後半 {f2} Hz");
        assert!(
            f2 > f1 * 1.8,
            "ピッチカーブで 1 オクターブ上がる: {f1} → {f2}"
        );
    }

    #[test]
    fn bend_and_vibrato_articulations_reach_plugin() {
        let _serial = serial();
        let Some(id) = setup() else {
            eprintln!("GLAUX_TEST_CLAP が未設定のためスキップ");
            return;
        };
        let render = |art: glaux_core::Articulation| {
            let mut project = project_with_plugin(&id);
            if let ClipContent::Midi { notes, .. } = &mut project.tracks[0].clips[0].content {
                notes[0].pos = Tick(0);
                notes[0].dur = Tick(3840);
                notes[0].pitch = 69;
                notes[0].articulation = art;
            }
            crate::export::render_project(&project, 48_000.0, &SampleBank::default()).unwrap()
        };
        // 音程は YIN で測る(零交差は発振器の位相で短い区間がぶれる)
        let track = |x: &[f32]| {
            let mono: Vec<f32> = x.chunks(2).map(|c| (c[0] + c[1]) * 0.5).collect();
            crate::timbre::pitch_track(&mono, 48_000.0)
        };
        let median_f0 = |tr: &[crate::timbre::PitchFrame], a: f32, b: f32| {
            let mut v: Vec<f32> = tr
                .iter()
                .filter(|p| p.time >= a && p.time < b && p.f0 > 0.0)
                .map(|p| p.f0)
                .collect();
            v.sort_by(f32::total_cmp);
            v.get(v.len() / 2).copied().unwrap_or(0.0)
        };
        // ベンド: 出だし(全音下から)は後半より低い
        let bend = track(&render(glaux_core::Articulation::Bend));
        let (early, late) = (median_f0(&bend, 0.04, 0.1), median_f0(&bend, 1.0, 1.5));
        eprintln!("ベンド: 出だし {early} Hz / 後半 {late} Hz");
        assert!(early < late * 0.97, "全音下から上がる: {early} → {late}");
        // ビブラート: 後半の音程の揺れ幅(セント)が通常の音より大きい
        let spread = |tr: &[crate::timbre::PitchFrame]| {
            let fs: Vec<f32> = tr
                .iter()
                .filter(|p| p.time >= 1.0 && p.time < 1.8 && p.f0 > 0.0)
                .map(|p| p.f0)
                .collect();
            let max = fs.iter().cloned().fold(0.0f32, f32::max);
            let min = fs.iter().cloned().fold(f32::MAX, f32::min);
            1200.0 * (max / min).log2()
        };
        let (vib, normal) = (
            spread(&track(&render(glaux_core::Articulation::Vibrato))),
            spread(&track(&render(glaux_core::Articulation::Normal))),
        );
        eprintln!("音程の揺れ幅: ビブラート {vib:.0} セント / 通常 {normal:.0} セント");
        assert!(vib > normal + 30.0, "ビブラートで揺れる: {vib} vs {normal}");
    }

    /// レガート・ポルタメントで、先に離した音のプラグイン側の余韻(長いリリース)が choke で切れる(`GLAUX_TEST_CLAP`)。
    #[test]
    fn portamento_chokes_plugin_release_tails() {
        let _serial = serial();
        let Some(id) = setup() else {
            eprintln!("GLAUX_TEST_CLAP が未設定のためスキップ");
            return;
        };
        // アンプのリリースを最大(長い余韻)にする
        let release = {
            let mut r = PluginRenderer::new(&id, 48_000.0).unwrap();
            let params = r.params();
            params
                .into_iter()
                .find(|(p, _)| p.name.to_lowercase().contains("amp eg release"))
                .map(|(p, _)| p)
                .expect("Amp EG Release")
        };
        let render = |art: glaux_core::Articulation| {
            let mut project = project_with_plugin(&id);
            if let Some(d) = project.tracks[0].device.as_mut() {
                d.params.insert(
                    param_key(release.id),
                    glaux_core::ParamValue::Float(release.max),
                );
            }
            if let ClipContent::Midi { notes, .. } = &mut project.tracks[0].clips[0].content {
                // C4 を 0〜0.25 秒弾いて離し、1 秒から G4(直前の音なし → 全音下から滑り込む)
                notes[0].pos = Tick(0);
                notes[0].dur = Tick(480);
                notes[0].pitch = 60;
                let mut g = notes[0].clone();
                g.id = NoteId::new();
                g.pos = Tick(1920);
                g.dur = Tick(960);
                g.pitch = 67;
                g.articulation = art;
                notes.push(g);
            }
            let st =
                crate::export::render_project(&project, 48_000.0, &SampleBank::default()).unwrap();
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
        // 1.1〜1.3 秒の C4(261.6Hz)成分 = 前の音の余韻
        let tail = |x: &[f32]| bin(&x[52_800..62_400], 261.6);
        let (n, p) = (
            tail(&render(glaux_core::Articulation::Normal)),
            tail(&render(glaux_core::Articulation::Portamento)),
        );
        eprintln!("C4 の余韻(Surge): 通常 {n:.4} → ポルタメント {p:.4}");
        assert!(n > 0.01, "リリースが長ければ通常は余韻が残る: {n}");
        assert!(p < n * 0.2, "ポルタメントでは余韻が切れる: {p} vs {n}");
    }

    /// 音ごとの変調と MPE: 1 音ごとの変調を受ける音源(Surge XT など)には、ノート ID を付けた ParamMod を送り、
    /// 2 チャンネル目以降のベンドは 1 音ごとの音程(Tuning)で送る
    #[test]
    fn per_note_modulation_and_mpe_reach_the_plugin() {
        let _serial = serial();
        use glaux_clap::NoteMsg;
        let Some(id) = setup() else {
            eprintln!("GLAUX_TEST_CLAP が未設定のためスキップ");
            return;
        };
        // 1 音ごとに変調できるつまみを 1 つ選ぶ
        let info = rescan().into_iter().find(|p| p.id == id).unwrap();
        let target = std::thread::spawn(move || {
            glaux_clap::mark_main_thread();
            let mut p = glaux_clap::ClapPlugin::from_info(&info).ok()?;
            p.param_infos()
                .into_iter()
                .find(|i| i.per_note && i.modulatable && !i.stepped)
        })
        .join()
        .unwrap();
        let Some(target) = target else {
            eprintln!("1 音ごとに変調できるつまみが無いのでスキップ");
            return;
        };
        let mut project = project_with_plugin(&id);
        project.tracks[0].modulators.push(glaux_core::Modulator {
            target: glaux_core::ParamPath::device(format!("clap:{}", target.id)),
            shape: glaux_core::LfoShape::Sine,
            sync: Some("1/8".into()),
            rate_hz: 0.0,
            depth: (target.max - target.min) * 0.25,
            phase: 0.25,
            range: Some((target.min, target.max)),
            center: Some(target.default),
            per_note: true,
        });
        let shared = Arc::new(Shared::new(Default::default()));
        let manager = PluginManager::start(shared.plugin_slots.clone());
        let mut bank = SampleBank::default();
        bank.plugin_slots = manager.sync(&project, 48_000.0);
        let slot = bank.plugin_slots.values().next().unwrap().0 as usize;
        shared
            .data
            .store(Arc::new(build_playback_data(&project, 48_000.0, &bank)));
        shared
            .live_track
            .store(0, std::sync::atomic::Ordering::Release);
        let mut r = Renderer::new(shared.clone());
        let mut buf = vec![0.0f32; 960 * 2];
        for _ in 0..300 {
            r.process(&mut buf, 2);
            if r.has_plugins() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(r.has_plugins());
        // 再生して、0.5 秒目からのノートに音ごとの変調が付く
        shared
            .playing
            .store(true, std::sync::atomic::Ordering::Release);
        let mut per_note = Vec::new();
        for _ in 0..50 {
            r.process(&mut buf, 2);
            for m in r.plugin_msgs_for_test(slot) {
                if let NoteMsg::ParamMod {
                    id,
                    amount,
                    note: Some((key, _)),
                    ..
                } = *m
                {
                    per_note.push((id, key, amount));
                }
            }
        }
        assert!(!per_note.is_empty(), "音ごとの変調が送られる");
        assert!(per_note.iter().all(|(i, k, _)| *i == target.id && *k == 60));
        let peak = per_note.iter().map(|x| x.2.abs()).fold(0.0, f64::max);
        assert!(peak > (target.max - target.min) * 0.2, "{peak}");
        // MPE: 3 チャンネル目の音に、そのチャンネルのベンドを 1 音ごとの音程で送る
        shared
            .playing
            .store(false, std::sync::atomic::Ordering::Release);
        shared.live.push(crate::midi::LiveEvent::NoteOn {
            track: 0,
            pitch: 64,
            vel: 100,
            ch: 2,
        });
        r.process(&mut buf, 2);
        shared.live.push(crate::midi::LiveEvent::PitchBend {
            ch: 2,
            v: 8192 + 4096,
            range: 48,
        });
        r.process(&mut buf, 2);
        let tuned = r.plugin_msgs_for_test(slot).iter().any(|m| {
            matches!(*m, NoteMsg::Tuning { key: 64, semitones, .. } if (semitones - 24.0).abs() < 1e-6)
        });
        assert!(tuned, "{:?}", r.plugin_msgs_for_test(slot));
    }

    #[test]
    fn live_pitch_bend_reaches_plugin() {
        let _serial = serial();
        let Some(id) = setup() else {
            eprintln!("GLAUX_TEST_CLAP が未設定のためスキップ");
            return;
        };
        let project = project_with_plugin(&id);
        let shared = Arc::new(Shared::new(Default::default()));
        let manager = PluginManager::start(shared.plugin_slots.clone());
        let mut bank = SampleBank::default();
        bank.plugin_slots = manager.sync(&project, 48_000.0);
        shared
            .data
            .store(Arc::new(build_playback_data(&project, 48_000.0, &bank)));
        shared
            .live_track
            .store(0, std::sync::atomic::Ordering::Release);
        let mut r = Renderer::new(shared.clone());
        let mut buf = vec![0.0f32; 960 * 2];
        for _ in 0..300 {
            r.process(&mut buf, 2);
            if r.has_plugins() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(r.has_plugins());
        let mut listen = |r: &mut Renderer| {
            let mut all = Vec::new();
            for _ in 0..25 {
                r.process(&mut buf, 2);
                all.extend_from_slice(&buf);
            }
            freq_of(&all[all.len() / 2..], 48_000.0)
        };
        shared.live.push(crate::midi::LiveEvent::NoteOn {
            track: 0,
            pitch: 69,
            vel: 110,
            ch: 0,
        });
        let f1 = listen(&mut r);
        shared.live.push(crate::midi::LiveEvent::PitchBend {
            ch: 0,
            v: 16383,
            range: 2,
        });
        let f2 = listen(&mut r);
        eprintln!("ベンド前 {f1} Hz / 最大ベンド {f2} Hz");
        assert!(f2 > f1 * 1.05, "ピッチベンドで音が上がる: {f1} → {f2}");
    }

    /// 止めている間、音も残響も消えたら発音・チェーンを省く(`GLAUX_TEST_CLAP`)。
    /// その間もプラグインは毎ブロック処理し、音が出たら(試聴・鍵盤・プラグインの画面の鍵盤)そのブロックから鳴らす
    #[test]
    fn stopped_renderer_rests_after_silence_and_wakes_on_sound() {
        use glaux_clap::NoteMsg;
        let _serial = serial();
        let Some(id) = setup() else {
            eprintln!("GLAUX_TEST_CLAP が未設定のためスキップ");
            return;
        };
        let mut project = project_with_plugin(&id);
        // 残響が途中で切れないこともみる
        project.tracks[0].effects.push(glaux_core::Effect::builtin(
            glaux_core::FxId::new(),
            "reverb",
        ));
        let shared = Arc::new(Shared::new(Default::default()));
        let manager = PluginManager::start(shared.plugin_slots.clone());
        let mut bank = SampleBank::default();
        bank.plugin_slots = manager.sync(&project, 48_000.0);
        shared
            .data
            .store(Arc::new(build_playback_data(&project, 48_000.0, &bank)));
        shared
            .live_track
            .store(0, std::sync::atomic::Ordering::Release);
        let mut r = Renderer::new(shared.clone());
        const N: usize = 480;
        let mut buf = vec![0.0f32; N * 2];
        for _ in 0..300 {
            r.process(&mut buf, 2);
            if r.has_plugins() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(r.has_plugins());
        // 休み始めるまでのブロック数と、休む直前の 1 秒のピーク
        let mut rest = |r: &mut Renderer| -> (usize, f32) {
            let start = r.idle_blocks();
            let mut peaks = Vec::new();
            for _ in 0..4000 {
                r.process(&mut buf, 2);
                if r.idle_blocks() > start {
                    break;
                }
                peaks.push(buf.iter().fold(0.0f32, |m, v| m.max(v.abs())));
            }
            assert!(r.idle_blocks() > start, "休まない");
            let tail = peaks.len().saturating_sub(100);
            (
                peaks.len(),
                peaks[tail..].iter().copied().fold(0.0, f32::max),
            )
        };
        let (blocks, _) = rest(&mut r);
        assert!(blocks >= 390, "4 秒は待つ: {blocks}");
        // 休んでいる間もプラグインと時計は進み、出力は無音
        let mut out = vec![1.0f32; N * 2];
        let (frames, clock, idle) = (
            r.plugin_frames_processed(0).unwrap(),
            r.clock(),
            r.idle_blocks(),
        );
        for _ in 0..50 {
            r.process(&mut out, 2);
            assert!(out.iter().all(|v| *v == 0.0));
        }
        assert_eq!(r.idle_blocks() - idle, 50);
        assert_eq!(
            r.plugin_frames_processed(0).unwrap() - frames,
            50 * N as u64
        );
        assert_eq!(r.clock() - clock, 50 * N as u64);

        // 起こして鳴らし、残響が消えるまで待ってからまた休む
        let sounds = |r: &mut Renderer| -> f32 {
            let mut buf = vec![0.0f32; N * 2];
            let mut m = 0.0f32;
            // 再生では 0.5 秒目のノートまで
            for _ in 0..80 {
                r.process(&mut buf, 2);
                m = m.max(rms(&buf));
            }
            m
        };
        use crate::midi::LiveEvent;
        // MIDI キーボード
        shared.live.push(LiveEvent::NoteOn {
            track: 0,
            pitch: 60,
            vel: 110,
            ch: 0,
        });
        assert!(sounds(&mut r) > 1e-3, "鍵盤で鳴る");
        shared.live.push(LiveEvent::NoteOff { pitch: 60, ch: 0 });
        let (_, tail) = rest(&mut r);
        assert!(tail <= 1e-6, "残響が消えてから休む: {tail}");
        // Glaux を通らない音(プラグインの画面の鍵盤)
        r.poke_plugin(
            0,
            NoteMsg::On {
                time: 0,
                key: 60,
                velocity: 0.8,
                note_id: None,
            },
        );
        let idle = r.idle_blocks();
        assert!(sounds(&mut r) > 1e-3, "プラグインの画面の鍵盤で鳴る");
        assert!(r.idle_blocks() - idle < 5, "鳴っている間は休まない");
        r.poke_plugin(0, NoteMsg::Off { time: 0, key: 60 });
        let (_, tail) = rest(&mut r);
        assert!(tail <= 1e-6, "残響が消えてから休む: {tail}");
        // 再生を始めたら鳴る
        shared
            .playing
            .store(true, std::sync::atomic::Ordering::Release);
        assert!(sounds(&mut r) > 1e-3, "再生で鳴る");
    }

    #[test]
    fn live_sustain_pedal_holds_plugin_notes() {
        let _serial = serial();
        let Some(id) = setup() else {
            eprintln!("GLAUX_TEST_CLAP が未設定のためスキップ");
            return;
        };
        let project = project_with_plugin(&id);
        let shared = Arc::new(Shared::new(Default::default()));
        let manager = PluginManager::start(shared.plugin_slots.clone());
        let mut bank = SampleBank::default();
        bank.plugin_slots = manager.sync(&project, 48_000.0);
        shared
            .data
            .store(Arc::new(build_playback_data(&project, 48_000.0, &bank)));
        shared
            .live_track
            .store(0, std::sync::atomic::Ordering::Release);
        let mut r = Renderer::new(shared.clone());
        let mut buf = vec![0.0f32; 960 * 2];
        for _ in 0..300 {
            r.process(&mut buf, 2);
            if r.has_plugins() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let mut level = |r: &mut Renderer| {
            let mut m = 0.0f32;
            for _ in 0..40 {
                r.process(&mut buf, 2);
                m = rms(&buf);
            }
            m
        };
        use crate::midi::LiveEvent;
        shared.live.push(LiveEvent::Sustain(true));
        shared.live.push(LiveEvent::NoteOn {
            track: 0,
            pitch: 60,
            vel: 110,
            ch: 0,
        });
        let _ = level(&mut r);
        shared.live.push(LiveEvent::NoteOff { pitch: 60, ch: 0 });
        let held = level(&mut r);
        shared.live.push(LiveEvent::Sustain(false));
        let released = level(&mut r);
        eprintln!("ペダル中 {held} / 離した後 {released}");
        assert!(held > 1e-3, "ペダル中は鳴り続ける: {held}");
        assert!(released < held * 0.1, "ペダルを離すと消える: {released}");
    }

    #[test]
    fn renders_presets_one_note_each() {
        let _serial = serial();
        let Some(id) = setup() else {
            eprintln!("GLAUX_TEST_CLAP が未設定のためスキップ");
            return;
        };
        let list = presets(&id, false).unwrap();
        let pick: Vec<_> = list.iter().take(6).cloned().collect();
        let spec = PresetRenderSpec {
            pitch: 60,
            velocity: 0.8,
            hold: 1.0,
            total: 2.0,
            sample_rate: 48_000.0,
        };
        let t0 = std::time::Instant::now();
        let mut got = Vec::new();
        render_presets(&id, &pick, spec, |i, r| {
            let x = r.unwrap();
            let peak = x.iter().fold(0.0f32, |m, v| m.max(v.abs()));
            eprintln!(
                "{} {}: {} samples, peak {peak:.3}",
                i,
                pick[i].name,
                x.len()
            );
            got.push((x.len(), peak));
            true
        })
        .unwrap();
        eprintln!("{} プリセットを {:?}", pick.len(), t0.elapsed());
        assert_eq!(got.len(), pick.len());
        assert!(got.iter().all(|(n, _)| *n == 96_000));
        assert!(got.iter().filter(|(_, p)| *p > 0.01).count() >= pick.len() - 1);
    }

    /// エフェクトプラグイン(`GLAUX_TEST_CLAP_FX`、例: Surge XT Effects。既定は Delay)を
    /// トラック・マスターに挿して書き出すと、短い音の後ろにこだまが残る。
    #[test]
    fn clap_effect_on_track_and_master_is_rendered() {
        let _serial = serial();
        use glaux_core::{Effect, FxId};
        let Some(path) = std::env::var_os("GLAUX_TEST_CLAP_FX").map(PathBuf::from) else {
            eprintln!("GLAUX_TEST_CLAP_FX が未設定のためスキップ");
            return;
        };
        std::env::set_var("GLAUX_CLAP_PATH", path.parent().unwrap());
        let fx_id = rescan()
            .into_iter()
            .find(|p| p.is_effect() && !p.is_instrument())
            .map(|p| p.id)
            .expect("エフェクトがある");
        // 内蔵 subtractive の短い音 1 つ
        let mut project = Project::new("t");
        let mut track = Track::new(TrackId::new(), "Lead", TrackKind::Midi);
        let mut clip = Clip::new_midi(ClipId::new(), "c", Tick(0), Tick(3840));
        if let ClipContent::Midi { notes, .. } = &mut clip.content {
            notes.push(Note {
                locked: false,
                id: NoteId::new(),
                pos: Tick(0),
                dur: Tick(120),
                pitch: 60,
                vel: 110,
                articulation: Default::default(),
                pitch_curve: vec![],
                glide_ms: None,
                vibrato: None,
                volume_curve: vec![],
                brightness_curve: vec![],
                condition: None,
            });
        }
        track.clips.push(clip);
        project.tracks.push(track);
        let bank = SampleBank::default();
        let sr = 48_000.0;
        // 1〜2 秒(音が消えた後)のエネルギー
        let tail = |x: &[f32]| -> f32 {
            x.chunks(2)
                .skip(sr as usize)
                .take(sr as usize)
                .map(|c| c[0] * c[0] + c[1] * c[1])
                .sum::<f32>()
        };
        let dry = crate::export::render_project(&project, sr, &bank).unwrap();
        let clap_fx = |id: FxId| Effect {
            id,
            source: PluginSource::Clap {
                plugin_id: fx_id.clone(),
                state: None,
            },
            bypass: false,
            params: Default::default(),
            ui: Default::default(),
        };
        let mut on_track = project.clone();
        on_track.tracks[0].effects.push(clap_fx(FxId::new()));
        let wet = crate::export::render_project(&on_track, sr, &bank).unwrap();
        let mut on_master = project.clone();
        on_master.master.effects.push(clap_fx(FxId::new()));
        let wet_master = crate::export::render_project(&on_master, sr, &bank).unwrap();
        let mut bypassed = on_track.clone();
        bypassed.tracks[0].effects[0].bypass = true;
        let byp = crate::export::render_project(&bypassed, sr, &bank).unwrap();
        eprintln!(
            "余韻のエネルギー: なし {:.5} / トラック {:.5} / マスター {:.5} / バイパス {:.5}",
            tail(&dry),
            tail(&wet),
            tail(&wet_master),
            tail(&byp)
        );
        // 既定のディレイは控えめだが、余韻がはっきり増える
        assert!(tail(&wet) > tail(&dry) * 1.4, "トラックのディレイが鳴る");
        assert!(
            tail(&wet_master) > tail(&dry) * 1.4,
            "マスターのディレイが鳴る"
        );
        // 音量・パンが中央なのでトラックとマスターで同じ効き方
        assert!((tail(&wet) - tail(&wet_master)).abs() < tail(&wet) * 0.05);
        let diff: f32 = byp.iter().zip(&dry).map(|(a, b)| (a - b).abs()).sum();
        assert!(diff < 1e-3, "バイパスなら素通し: {diff}");
    }

    /// 鳴っていない(停止中・無音)トラックの CLAP エフェクトも、バイパス中のものも、毎ブロック処理される
    /// (処理を呼ばれないと画面を開くときに固まるプラグインがある)。
    #[test]
    fn silent_and_bypassed_clap_effects_keep_processing() {
        let _serial = serial();
        use glaux_core::{Effect, FxId};
        let Some(path) = std::env::var_os("GLAUX_TEST_CLAP_FX").map(PathBuf::from) else {
            eprintln!("GLAUX_TEST_CLAP_FX が未設定のためスキップ");
            return;
        };
        std::env::set_var("GLAUX_CLAP_PATH", path.parent().unwrap());
        let fx_plugin = rescan()
            .into_iter()
            .find(|p| p.is_effect() && !p.is_instrument())
            .unwrap()
            .id;
        let clap_fx = |bypass: bool| Effect {
            id: FxId::new(),
            source: PluginSource::Clap {
                plugin_id: fx_plugin.clone(),
                state: None,
            },
            bypass,
            params: Default::default(),
            ui: Default::default(),
        };
        let mut project = Project::new("t");
        let mut track = Track::new(TrackId::new(), "Lead", TrackKind::Midi);
        let active = clap_fx(false);
        let bypassed = clap_fx(true);
        track.effects = vec![active.clone(), bypassed.clone()];
        project.tracks.push(track);
        let shared = Arc::new(Shared::new(Default::default()));
        let manager = PluginManager::start(shared.plugin_slots.clone());
        let mut bank = SampleBank::default();
        bank.plugin_slots = manager.sync(&project, 48_000.0);
        let slot_of =
            |fx: &Effect| bank.plugin_slots[&PluginOwner::Effect(fx.id.clone())].0 as usize;
        let (sa, sb) = (slot_of(&active), slot_of(&bypassed));
        shared
            .data
            .store(Arc::new(build_playback_data(&project, 48_000.0, &bank)));
        let mut r = Renderer::new(shared.clone());
        let mut buf = vec![0.0f32; 480 * 2];
        // 窓口が届くまで回す(停止中のまま)
        for _ in 0..300 {
            r.process(&mut buf, 2);
            if r.plugin_frames_processed(sa).is_some() && r.plugin_frames_processed(sb).is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let before = (
            r.plugin_frames_processed(sa).unwrap(),
            r.plugin_frames_processed(sb).unwrap(),
        );
        for _ in 0..100 {
            r.process(&mut buf, 2);
        }
        let after = (
            r.plugin_frames_processed(sa).unwrap(),
            r.plugin_frames_processed(sb).unwrap(),
        );
        eprintln!("処理したフレーム数: {before:?} → {after:?}");
        assert_eq!(
            after.0 - before.0,
            48_000,
            "無音のトラックのエフェクトも処理される"
        );
        assert_eq!(
            after.1 - before.1,
            48_000,
            "バイパス中のエフェクトも処理される"
        );
        // 音が消えて発音・チェーンを省くようになってからも、毎ブロック処理される
        for _ in 0..500 {
            r.process(&mut buf, 2);
        }
        assert!(r.idle_blocks() > 0, "休んでいる");
        assert_eq!(
            r.plugin_frames_processed(sa).unwrap() - after.0,
            500 * 480,
            "休んでいる間も処理される"
        );
        assert_eq!(
            r.plugin_frames_processed(sb).unwrap() - after.1,
            500 * 480,
            "休んでいる間も処理される(バイパス中)"
        );
    }

    /// プリセットのつまみを変えた音を目標にし、元のつまみから合わせると近づく(`GLAUX_TEST_CLAP`)。
    #[test]
    fn plugin_params_fit_moves_toward_the_target() {
        let _serial = serial();
        let Some(id) = setup() else {
            eprintln!("GLAUX_TEST_CLAP が未設定のためスキップ");
            return;
        };
        let sr = 44_100.0f32;
        let mut r = PluginRenderer::new(&id, sr as f64).unwrap();
        let params = r.params();
        let chosen = crate::sound_match::choose_plugin_params(&params, &[], None, None).params;
        eprintln!(
            "選んだつまみ: {:?}",
            chosen.iter().map(|p| &p.name).collect::<Vec<_>>()
        );
        assert!(chosen
            .iter()
            .any(|p| p.name.to_lowercase().contains("cutoff")));
        let find = |w: &str| {
            chosen
                .iter()
                .find(|p| p.name.to_lowercase().contains(w))
                .unwrap()
                .clone()
        };
        let (sustain, decay) = (find("amp eg sustain"), find("amp eg decay"));
        // 目標: 伸びる音をプラック(サスティン 0・短いディケイ)にした音
        let spec = PresetRenderSpec {
            pitch: 57,
            velocity: 0.8,
            hold: 0.8,
            total: 1.2,
            sample_rate: sr as f64,
        };
        let target_vals = [
            (sustain.id, sustain.min),
            (decay.id, decay.min + (decay.max - decay.min) * 0.3),
        ];
        let target = r.render(&target_vals, spec).unwrap();
        let start: Vec<(u32, f64)> = chosen.iter().map(|p| (p.id, p.start)).collect();
        let a = r.render(&start, spec).unwrap();
        let b = r.render(&start, spec).unwrap();
        eprintln!(
            "同じ値で 2 回: {:.3} / 目標との差: {:.3}",
            crate::sound_match::compare(&a, sr, &b, sr).total,
            crate::sound_match::compare(&a, sr, &target, sr).total
        );
        let fit =
            crate::sound_match::fit_plugin(&mut r, &target, sr, 57, 0.8, &chosen, 12.0, 1).unwrap();
        let got = fit.values.iter().find(|(i, _)| *i == sustain.id).unwrap().1;
        eprintln!(
            "{:.3} → {:.3}、{} 回、サスティン {:.3} → {got:.3}(目標 {:.3})",
            fit.initial_distance.total,
            fit.distance.total,
            fit.evaluations,
            sustain.start,
            sustain.min
        );
        assert!(fit.distance.total < fit.initial_distance.total * 0.5);
        assert!((got - sustain.min).abs() < (sustain.start - sustain.min).abs() * 0.5);
    }

    /// 遅延のあるエフェクトを挿したトラックに、ほかのトラックが揃う(`GLAUX_TEST_CLAP_FX`)。
    /// プラグインが再起動を頼んだら(遅延の変化)、窓口を取り戻して起動し直し、新しい遅延で遅延補正する。
    /// `GLAUX_TEST_CLAP_SLEEPY` のテスト用エフェクト(遅延 = 10 × そのインスタンスの起動回数、
    /// 最初の process で再起動を頼む)で確かめる
    #[test]
    fn restart_request_reactivates_and_updates_delay_compensation() {
        let _serial = serial();
        use glaux_core::{Effect, FxId};
        let Some(path) = std::env::var_os("GLAUX_TEST_CLAP_SLEEPY").map(PathBuf::from) else {
            eprintln!("GLAUX_TEST_CLAP_SLEEPY が未設定のためスキップ");
            return;
        };
        std::env::set_var("GLAUX_CLAP_PATH", path.parent().unwrap());
        let fx_plugin = rescan()
            .into_iter()
            .find(|p| p.path == path)
            .expect("テスト用エフェクトが見つかる")
            .id;
        let mut project = Project::new("t");
        let mut a = Track::new(TrackId::new(), "A", TrackKind::Midi);
        a.effects.push(Effect {
            id: FxId::new(),
            source: PluginSource::Clap {
                plugin_id: fx_plugin,
                state: None,
            },
            bypass: false,
            params: Default::default(),
            ui: Default::default(),
        });
        project.tracks = vec![a, Track::new(TrackId::new(), "B", TrackKind::Midi)];
        let shared = Arc::new(Shared::new(Default::default()));
        let manager = PluginManager::start(shared.plugin_slots.clone());
        let mut bank = SampleBank::default();
        bank.plugin_slots = manager.sync(&project, 48_000.0);
        shared
            .data
            .store(Arc::new(build_playback_data(&project, 48_000.0, &bank)));
        shared
            .playing
            .store(true, std::sync::atomic::Ordering::Release);
        let mut r = Renderer::new(shared.clone());
        let mut buf = vec![0.0f32; 480 * 2];
        let mut seen: Vec<u32> = Vec::new();
        for _ in 0..400 {
            r.process(&mut buf, 2);
            let d = r.pdc_delay(1);
            if d > 0 && seen.last() != Some(&d) {
                seen.push(d);
            }
            if seen.len() >= 2 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(seen, [10, 20], "起動時は 10、再起動で遅延を読み直して 20");
    }

    /// CLAP のつまみの変調: プラグインが変調を受けるつまみ(テスト用エフェクトの probe = 7)は ParamMod で
    /// ずれだけを、受けないつまみ(8)は値として送る。外したら変調は 0 に、値は元に戻す
    #[test]
    fn clap_modulators_use_param_mod_when_the_plugin_accepts_it() {
        let _serial = serial();
        use glaux_clap::NoteMsg;
        use glaux_core::{Effect, FxId, LfoShape, Modulator, ParamPath};
        let Some(path) = std::env::var_os("GLAUX_TEST_CLAP_SLEEPY").map(PathBuf::from) else {
            eprintln!("GLAUX_TEST_CLAP_SLEEPY が未設定のためスキップ");
            return;
        };
        std::env::set_var("GLAUX_CLAP_PATH", path.parent().unwrap());
        let fx_plugin = rescan()
            .into_iter()
            .find(|p| p.path == path)
            .expect("テスト用エフェクトが見つかる")
            .id;
        let mut project = Project::new("t");
        let mut a = Track::new(TrackId::new(), "A", TrackKind::Midi);
        let fx_id = FxId::new();
        a.effects.push(Effect {
            id: fx_id.clone(),
            source: PluginSource::Clap {
                plugin_id: fx_plugin,
                state: None,
            },
            bypass: false,
            params: Default::default(),
            ui: Default::default(),
        });
        for id in [7, 8] {
            a.modulators.push(Modulator {
                target: ParamPath::Effect {
                    id: fx_id.clone(),
                    name: format!("clap:{id}"),
                },
                shape: LfoShape::Square,
                sync: Some("1/1".into()),
                rate_hz: 0.0,
                depth: 0.25,
                phase: 0.0,
                range: Some((0.0, 1.0)),
                center: Some(0.5),
                per_note: false,
            });
        }
        project.tracks = vec![a];
        let shared = Arc::new(Shared::new(Default::default()));
        let manager = PluginManager::start(shared.plugin_slots.clone());
        let mut bank = SampleBank::default();
        bank.plugin_slots = manager.sync(&project, 48_000.0);
        let slot = bank.plugin_slots.values().next().unwrap().0 as usize;
        let data = build_playback_data(&project, 48_000.0, &bank);
        assert_eq!(data.tracks[0].plugin_mods.len(), 2);
        shared.data.store(Arc::new(data));
        shared
            .playing
            .store(true, std::sync::atomic::Ordering::Release);
        let mut r = Renderer::new(shared.clone());
        let mut buf = vec![0.0f32; 480 * 2];
        let mut mods: Vec<(u32, f64)> = Vec::new();
        let mut values: Vec<(u32, f64)> = Vec::new();
        for _ in 0..300 {
            r.process(&mut buf, 2);
            for m in r.plugin_msgs_for_test(slot) {
                match *m {
                    NoteMsg::ParamMod {
                        id,
                        amount,
                        note: None,
                        ..
                    } => mods.push((id, amount)),
                    NoteMsg::Param { id, value, .. } => values.push((id, value)),
                    _ => {}
                }
            }
            if !mods.is_empty() && !values.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        // 7 は変調(±0.25 のずれ)、8 は値(0.5 ± 0.25)
        assert!(mods.iter().all(|(id, _)| *id == 7), "{mods:?}");
        assert!(
            mods.iter().any(|(_, a)| (a.abs() - 0.25).abs() < 1e-3),
            "{mods:?}"
        );
        assert!(values.iter().all(|(id, _)| *id == 8), "{values:?}");
        assert!(
            values
                .iter()
                .any(|(_, v)| (v - 0.75).abs() < 1e-3 || (v - 0.25).abs() < 1e-3),
            "{values:?}"
        );
        // 変調を外すと、7 は変調 0、8 は元の値(中心)に戻す
        project.tracks[0].modulators.clear();
        shared
            .data
            .store(Arc::new(build_playback_data(&project, 48_000.0, &bank)));
        r.process(&mut buf, 2);
        let msgs = r.plugin_msgs_for_test(slot).to_vec();
        assert!(
            msgs.iter()
                .any(|m| matches!(*m, NoteMsg::ParamMod { id: 7, amount, .. } if amount == 0.0)),
            "{msgs:?}"
        );
        assert!(
            msgs.iter().any(
                |m| matches!(*m, NoteMsg::Param { id: 8, value, .. } if (value - 0.5).abs() < 1e-6)
            ),
            "{msgs:?}"
        );
    }

    #[test]
    fn plugin_delay_compensation_aligns_other_tracks() {
        let _serial = serial();
        use glaux_core::{Effect, FxId};
        let Some(path) = std::env::var_os("GLAUX_TEST_CLAP_FX").map(PathBuf::from) else {
            eprintln!("GLAUX_TEST_CLAP_FX が未設定のためスキップ");
            return;
        };
        std::env::set_var("GLAUX_CLAP_PATH", path.parent().unwrap());
        let fx_plugin = rescan()
            .into_iter()
            .find(|p| p.is_effect() && !p.is_instrument())
            .unwrap()
            .id;
        // 2 本とも同じ短い音。0 本目にだけ CLAP エフェクト。1 本目をソロで聴く
        let mk = |name: &str| {
            let mut t = Track::new(TrackId::new(), name, TrackKind::Midi);
            let mut clip = Clip::new_midi(ClipId::new(), "c", Tick(0), Tick(3840));
            if let ClipContent::Midi { notes, .. } = &mut clip.content {
                notes.push(Note {
                    locked: false,
                    id: NoteId::new(),
                    pos: Tick(960),
                    dur: Tick(480),
                    pitch: 60,
                    vel: 110,
                    articulation: Default::default(),
                    pitch_curve: vec![],
                    glide_ms: None,
                    vibrato: None,
                    volume_curve: vec![],
                    brightness_curve: vec![],
                    condition: None,
                });
            }
            t.clips.push(clip);
            t
        };
        let mut project = Project::new("t");
        let mut a = mk("A");
        a.effects.push(Effect {
            id: FxId::new(),
            source: PluginSource::Clap {
                plugin_id: fx_plugin,
                state: None,
            },
            bypass: false,
            params: Default::default(),
            ui: Default::default(),
        });
        let mut b = mk("B");
        b.solo = true;
        project.tracks = vec![a, b];
        let shared = Arc::new(Shared::new(Default::default()));
        let manager = PluginManager::start(shared.plugin_slots.clone());
        let mut bank = SampleBank::default();
        bank.plugin_slots = manager.sync(&project, 48_000.0);
        let slot = *bank.plugin_slots.values().next().unwrap();
        shared
            .data
            .store(Arc::new(build_playback_data(&project, 48_000.0, &bank)));
        let onset = |latency: u32| {
            let mut r = Renderer::new(shared.clone());
            let mut buf = vec![0.0f32; 480 * 2];
            for _ in 0..300 {
                r.process(&mut buf, 2);
                if r.plugin_frames_processed(slot.0 as usize).is_some() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            r.set_plugin_latency_for_test(slot.0 as usize, latency);
            shared.seek.store(0, std::sync::atomic::Ordering::Release);
            shared
                .playing
                .store(true, std::sync::atomic::Ordering::Release);
            let mut out = Vec::new();
            for _ in 0..200 {
                r.process(&mut buf, 2);
                out.extend(buf.chunks(2).map(|c| c[0]));
            }
            shared
                .playing
                .store(false, std::sync::atomic::Ordering::Release);
            eprintln!("遅延補正: {}", r.pdc_delay(1));
            let at = out.iter().position(|v| v.abs() > 1e-3).unwrap();
            drop(r);
            at
        };
        let base = onset(0);
        let shifted = onset(480);
        eprintln!("B の鳴り始め: 遅延なし {base} / A が 480 サンプル遅延 {shifted}");
        assert_eq!(shifted - base, 480);
    }
}
