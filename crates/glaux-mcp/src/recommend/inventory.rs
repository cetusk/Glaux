//! 今この環境で使える素材の一覧(内蔵音源・Glaux のプリセット・SoundFont・SFZ・CLAP / VST3 とそのプリセット)。
//!
//! 一覧はただのデータで、集める処理([`collect`])と分けてある。試験では好きな環境を作って渡せる。

use super::words::{read, Nature, Role, Tag};
use crate::fx_presets::FxPreset;
use crate::presets::Preset;
use glaux_clap::{PluginInfo, PresetEntry};
use glaux_core::PluginSource;
use glaux_engine::sf2::PresetMeta;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

/// SoundFont 1 つ
#[derive(Clone, Debug)]
pub struct Font {
    pub file: String,
    pub presets: Arc<Vec<PresetMeta>>,
}

/// プラグイン 1 つと、そのプリセット
#[derive(Clone, Debug)]
pub struct Plugin {
    pub info: PluginInfo,
    pub presets: Arc<Vec<PresetEntry>>,
}

/// 使える素材の全部
#[derive(Clone, Debug, Default)]
pub struct Inventory {
    /// 内蔵の音源の名前
    pub instruments: Vec<String>,
    /// Glaux のプリセット(出荷時のものとユーザーが保存したもの)
    pub presets: Vec<Arc<Preset>>,
    /// エフェクト 1 つ分のプリセット(ユーザーが保存したもの)
    pub fx_presets: Vec<Arc<FxPreset>>,
    pub fonts: Vec<Font>,
    pub sfz: Vec<String>,
    pub plugins: Vec<Plugin>,
    /// 読めなかった素材・候補から外した素材の説明
    pub notes: Vec<String>,
}

impl Inventory {
    /// 内蔵だけの環境(出荷時のプリセットは入っている)
    pub fn builtin_only() -> Self {
        Inventory {
            instruments: glaux_dsp::instrument_catalog()
                .iter()
                .map(|i| i.name.to_owned())
                .collect(),
            presets: crate::presets::factory_presets()
                .into_iter()
                .map(Arc::new)
                .collect(),
            ..Default::default()
        }
    }

    pub fn instruments(&self) -> impl Iterator<Item = &Plugin> {
        self.plugins.iter().filter(|p| p.info.is_instrument())
    }

    pub fn effects(&self) -> impl Iterator<Item = &Plugin> {
        self.plugins.iter().filter(|p| p.info.is_effect())
    }
}

/// 比べるための名前(英数字だけの小文字)
pub fn plain(name: &str) -> String {
    name.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// 音色を自分の画面で選ぶ音源(入れただけでは鳴らず、外から中身を選べない)
const PLAYERS: &[&str] = &["kontakt", "sforzando", "decentsampler", "opusplayer"];

/// この PC にある素材を集める。初めてのプラグインは読み込んでプリセットを調べるので重い(別のスレッドで呼ぶこと)。
/// 1 つ読めなくても、残りで続ける
pub fn collect() -> Inventory {
    let mut inv = Inventory::builtin_only();
    let dir = crate::presets::default_dir();
    // 出荷時のプリセットをまだ入れていない環境(アプリを開いたことがない)では、中に持っているものを使う
    if crate::presets::has_factory(&dir) {
        inv.presets = crate::presets::load_all(&dir);
    } else {
        for p in crate::presets::load_all(&dir) {
            inv.presets.retain(|q| q.name != p.name);
            inv.presets.push(p);
        }
    }
    let fx_dir = crate::fx_presets::default_dir();
    inv.fx_presets = crate::fx_presets::list(&fx_dir)
        .iter()
        .filter_map(|i| crate::fx_presets::load(&fx_dir, &i.name).ok())
        .map(Arc::new)
        .collect();
    let font_dir = glaux_engine::sf2::default_dir();
    for file in glaux_engine::sf2::list_files(&font_dir) {
        match font_presets(&font_dir.join(&file)) {
            Ok(presets) => inv.fonts.push(Font { file, presets }),
            Err(e) => inv.notes.push(e),
        }
    }
    inv.sfz = glaux_engine::sfz::list_files(&glaux_engine::sfz::default_dir());
    let mut plugins = Vec::new();
    for info in glaux_engine::plugins::catalog() {
        let name = plain(&info.name);
        if info.is_instrument() && PLAYERS.iter().any(|p| name.starts_with(p)) {
            inv.notes.push(format!(
                "{} は音色を自分の画面で選ぶ音源なので、候補に入れていない",
                info.name
            ));
            continue;
        }
        // エフェクトは、役目の分かるものだけ中まで調べる
        let presets = if info.is_instrument() || super::chain::knows_effect(&info) {
            glaux_engine::plugins::presets(&info.id, false)
        } else {
            Ok(Arc::default())
        };
        match presets {
            Ok(presets) => {
                if info.is_instrument() && presets.is_empty() {
                    inv.notes.push(format!(
                        "{} は、プリセットの一覧を外から読めないので、初期の音としてだけ比べた(音色は画面で選ぶ)",
                        info.name
                    ));
                }
                plugins.push(Plugin { info, presets });
            }
            Err(e) => {
                inv.notes
                    .push(format!("{} のプリセットを読めない({e})", info.name));
                let presets = Arc::default();
                plugins.push(Plugin { info, presets });
            }
        }
    }
    inv.plugins = unique_plugins(plugins);
    inv
}

/// 同じプラグインの CLAP 版と VST3 版があれば 1 つにする(プリセットの多い方。同じ数なら CLAP)
pub fn unique_plugins(all: Vec<Plugin>) -> Vec<Plugin> {
    let mut out: Vec<Plugin> = Vec::new();
    for p in all {
        let same = |q: &Plugin| {
            plain(&q.info.name) == plain(&p.info.name)
                && q.info.is_instrument() == p.info.is_instrument()
        };
        let rank = |q: &Plugin| (q.presets.len(), !q.info.id.starts_with("vst3:"));
        match out.iter_mut().find(|q| same(q)) {
            Some(q) if rank(&p) > rank(q) => *q = p,
            Some(_) => {}
            None => out.push(p),
        }
    }
    out
}

type FontCache = HashMap<PathBuf, (SystemTime, u64, Arc<Vec<PresetMeta>>)>;

/// SoundFont の中のプリセットの一覧。大きなファイル(100MB 超)を毎回読まないよう、変わるまで覚えておく
fn font_presets(path: &Path) -> Result<Arc<Vec<PresetMeta>>, String> {
    static CACHE: Mutex<Option<FontCache>> = Mutex::new(None);
    let meta = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let stamp = (
        meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
        meta.len(),
    );
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let cache = cache.get_or_insert_with(HashMap::new);
    if let Some((at, len, list)) = cache.get(path) {
        if (*at, *len) == stamp {
            return Ok(list.clone());
        }
    }
    let font = glaux_engine::sf2::load_font(path)?;
    let list = Arc::new(glaux_engine::sf2::list_presets(&font));
    cache.insert(path.to_owned(), (stamp.0, stamp.1, list.clone()));
    Ok(list)
}

// ---- 音の特徴 ----

/// 素材の音の特徴。頼みとの近さを測るのに使う
#[derive(Clone, Debug, PartialEq)]
pub struct Profile {
    /// 向いている役割(最初が主)
    pub roles: Vec<Role>,
    pub tags: Vec<Tag>,
    pub nature: Nature,
}

fn merge(into: &mut Vec<Tag>, tags: &[Tag]) {
    for t in tags {
        if !into.contains(t) {
            into.push(*t);
        }
    }
}

/// Glaux のプリセット。役割は名前から(名前で分からなければ説明から)読み、質感は説明も読む
pub fn preset_profile(p: &Preset) -> Profile {
    let name = read(&p.name);
    let about = read(p.description.as_deref().unwrap_or_default());
    let source = match &p.device.source {
        PluginSource::Builtin { name } => name.as_str(),
        _ => "",
    };
    let mut roles = name.roles.clone();
    roles.reverse();
    if roles.is_empty() {
        roles = match source {
            "drum" => vec![Role::Drums],
            _ => about.roles.iter().take(1).copied().collect(),
        };
    }
    let mut tags = name.tags.clone();
    // 説明の楽器の名前は使い道の話(「ピアノに重ねる」)のことがあるので、質感だけ
    let texture: Vec<Tag> = about
        .tags
        .iter()
        .copied()
        .filter(|t| !t.is_instrument() && !name.avoid.contains(t))
        .collect();
    merge(&mut tags, &texture);
    // 弦・管・打楽器の物理モデルとエレキ弦のプリセットは、生と電子の間
    let nature = match source {
        "electric_string" => {
            if roles.contains(&Role::Bass) && !tags.iter().any(|t| t.is_instrument()) {
                tags.push(Tag::ElBass);
            } else if roles.contains(&Role::Guitar) && !tags.iter().any(|t| t.is_instrument()) {
                tags.push(Tag::ElGuitar);
            }
            Nature::Hybrid
        }
        "pluck" | "acoustic_string" | "acoustic_bow" | "acoustic_wind" | "acoustic_perc" => {
            if roles.contains(&Role::Guitar) && !tags.iter().any(|t| t.is_instrument()) {
                tags.push(if tags.contains(&Tag::Distorted) {
                    Tag::ElGuitar
                } else {
                    Tag::AcGuitar
                });
            }
            Nature::Hybrid
        }
        "sampler" => Nature::Hybrid,
        _ => Nature::Electronic,
    };
    Profile {
        roles,
        tags,
        nature,
    }
}

/// GM の番号ごとの役割と特徴
#[rustfmt::skip]
fn gm(program: u16) -> (Role, &'static [Tag], Nature) {
    use Nature::{Acoustic as A, Electronic as E, Hybrid as H};
    use Role::*;
    match program {
        0 => (Keys, &[Tag::Piano, Tag::Warm], A),
        1 => (Keys, &[Tag::Piano, Tag::Bright], A),
        2 => (Keys, &[Tag::Piano, Tag::Digital], H),
        3 => (Keys, &[Tag::Piano, Tag::Vintage], A),
        4 => (Keys, &[Tag::EPiano, Tag::Warm, Tag::Vintage], H),
        5 => (Keys, &[Tag::EPiano, Tag::Fm, Tag::Glassy], E),
        6 | 7 => (Keys, &[Tag::Harpsichord], A),
        8..=10 | 14 => (Keys, &[Tag::Bell], A),
        11..=13 | 108 => (Keys, &[Tag::Mallet], A),
        15 | 104..=107 => (Pluck, &[Tag::FolkString], A),
        16..=20 => (Keys, &[Tag::Organ], H),
        21 | 23 => (Keys, &[Tag::Accordion], A),
        24 | 25 => (Guitar, &[Tag::AcGuitar, Tag::Warm], A),
        26 | 27 => (Guitar, &[Tag::ElGuitar, Tag::Clean], A),
        28 => (Guitar, &[Tag::ElGuitar, Tag::PalmMute], A),
        29 => (Guitar, &[Tag::ElGuitar, Tag::Distorted], A),
        30 => (Guitar, &[Tag::ElGuitar, Tag::Distorted, Tag::Heavy], A),
        31 => (Guitar, &[Tag::ElGuitar], A),
        32 => (Bass, &[Tag::UprightBass, Tag::Warm], A),
        33 | 35 => (Bass, &[Tag::ElBass, Tag::Warm], A),
        34 | 36 | 37 => (Bass, &[Tag::ElBass, Tag::Punchy, Tag::Sharp], A),
        38 | 39 => (Bass, &[Tag::Synth, Tag::Analog], E),
        40 | 110 => (Strings, &[Tag::Violin], A),
        41 => (Strings, &[Tag::Viola], A),
        42 => (Strings, &[Tag::Cello], A),
        43 => (Strings, &[Tag::UprightBass], A),
        44 => (Strings, &[Tag::Ensemble, Tag::Evolving], A),
        45 => (Strings, &[Tag::Pizzicato], A),
        46 => (Pluck, &[Tag::Harp], A),
        47 | 116 => (Percussion, &[Tag::Timpani, Tag::Heavy, Tag::Cinematic], A),
        48 => (Strings, &[Tag::Ensemble], A),
        49 => (Strings, &[Tag::Ensemble, Tag::Soft, Tag::Warm], A),
        50 | 51 => (Strings, &[Tag::Ensemble, Tag::Synth, Tag::Analog], E),
        52 | 53 => (Choir, &[Tag::Voice], A),
        54 => (Choir, &[Tag::Voice, Tag::Synth], E),
        55 => (Percussion, &[Tag::Timpani, Tag::Cinematic, Tag::Punchy], A),
        56 => (Brass, &[Tag::Trumpet], A),
        59 => (Brass, &[Tag::Trumpet, Tag::PalmMute], A),
        57 => (Brass, &[Tag::Trombone], A),
        58 => (Brass, &[Tag::Tuba], A),
        60 => (Brass, &[Tag::Horn, Tag::Warm], A),
        61 => (Brass, &[Tag::BrassSection], A),
        62 | 63 => (Brass, &[Tag::Synth, Tag::Analog], E),
        64..=67 => (Woodwind, &[Tag::Sax], A),
        22 | 68..=71 | 109 | 111 => (Woodwind, &[Tag::Reed], A),
        72..=79 => (Woodwind, &[Tag::Flute, Tag::Soft], A),
        80 => (Lead, &[Tag::Synth, Tag::Chip], E),
        81..=87 => (Lead, &[Tag::Synth], E),
        91 => (Pad, &[Tag::Synth, Tag::Voice], E),
        93 => (Pad, &[Tag::Synth, Tag::Metallic], E),
        88..=95 => (Pad, &[Tag::Synth, Tag::Warm], E),
        96..=103 => (Pad, &[Tag::Synth, Tag::Evolving], E),
        112 => (Keys, &[Tag::Bell, Tag::Metallic], A),
        113 | 114 => (Percussion, &[Tag::Metallic], A),
        115 | 117 => (Percussion, &[], A),
        118 => (Percussion, &[Tag::Synth, Tag::Kit808], E),
        119 => (Sfx, &[Tag::Riser, Tag::Noisy], A),
        _ => (Sfx, &[Tag::Ambience], A),
    }
}

/// SoundFont のプリセット。GM の番号と名前の両方から読む
pub fn sf2_profile(m: &PresetMeta) -> Profile {
    let name = read(&m.name);
    if m.bank >= 120 {
        let electronic = name.electronic || (24..=31).contains(&m.preset);
        return Profile {
            roles: vec![Role::Drums],
            tags: name.tags,
            nature: if electronic {
                Nature::Electronic
            } else {
                Nature::Acoustic
            },
        };
    }
    let (role, tags, mut nature) = gm(m.preset);
    let mut tags = tags.to_vec();
    let mut role = role;
    // GM の並びから外れたもの(変種のバンク)は、名前が別の役割を言っていれば名前を信じる
    if m.bank != 0 && !name.roles.is_empty() && !name.roles.contains(&role) {
        role = name.roles[0];
        tags = Vec::new();
        nature = match (name.acoustic, name.electronic) {
            (_, true) => Nature::Electronic,
            (true, _) => Nature::Acoustic,
            _ => Nature::Hybrid,
        };
    }
    let own_kind = tags.iter().any(|t| t.is_instrument());
    let more: Vec<Tag> = name
        .tags
        .iter()
        .copied()
        .filter(|t| !(own_kind && t.is_instrument()))
        .collect();
    merge(&mut tags, &more);
    Profile {
        roles: vec![role],
        tags,
        nature,
    }
}

/// SFZ の楽器。パスと、取得した音源なら楽器の種類から
pub fn sfz_profile(path: &str) -> Profile {
    let kind = crate::sfz_packs::PACKS
        .iter()
        .find(|p| {
            path.strip_prefix(p.id)
                .is_some_and(|rest| rest.starts_with('/'))
        })
        .map_or("", |p| p.kind);
    let r = read(&format!("{kind} {}", path.trim_end_matches(".sfz")));
    let nature = if r.electronic && !r.acoustic {
        Nature::Electronic
    } else {
        Nature::Acoustic
    };
    Profile {
        roles: r.roles,
        tags: r.tags,
        nature,
    }
}

/// 名前で中身の分かる、生楽器のプラグイン: (名前の頭, 特徴を読む言葉)
const REAL: &[(&str, &str)] = &[
    ("pianoteq", "acoustic piano"),
    ("keyscape", "acoustic piano, electric piano"),
    ("addictivekeys", "acoustic piano"),
    ("noire", "acoustic piano"),
    ("thegrandeur", "acoustic piano"),
    ("bbcsymphonyorchestra", "strings, brass, woodwind"),
    ("eastwest", "strings, brass, woodwind"),
    ("addictivedrums", "acoustic drums"),
    ("superiordrummer", "acoustic drums"),
    ("ezdrummer", "acoustic drums"),
    ("mtpowerdrumkit", "acoustic drums"),
    ("modobass", "electric bass"),
    ("amplebass", "electric bass"),
    ("ampleguitar", "acoustic guitar"),
    ("modelectric", "electric piano"),
];

/// プラグイン自体の特徴(プリセットを選ばないとき)
pub fn plugin_profile(info: &PluginInfo) -> Profile {
    let name = plain(&info.name);
    if let Some((_, words)) = REAL.iter().find(|(k, _)| name.starts_with(k)) {
        let r = read(words);
        return Profile {
            roles: r.roles,
            tags: r.tags,
            nature: Nature::Acoustic,
        };
    }
    let r = read(&info.features.join(", "));
    Profile {
        roles: r.roles,
        tags: r.tags,
        nature: Nature::Electronic,
    }
}

/// プラグインのプリセット。カテゴリ → 名前 → タグの順に役割を読む
pub fn plugin_preset_profile(info: &PluginInfo, p: &PresetEntry) -> Profile {
    let base = plugin_profile(info);
    let [category, name, tagged] = [
        read(&p.category),
        read(&p.name),
        read(&format!("{}, {}", p.features.join(", "), p.description)),
    ];
    let mut roles = Vec::new();
    // カテゴリが当てにならないもの(「FX」や「Sequences」)は、名前が役割を言っていればそちらが主
    let vague = category.roles.first() == Some(&Role::Sfx);
    let order = if vague {
        [&name, &category, &tagged]
    } else {
        [&category, &name, &tagged]
    };
    for r in order {
        for role in r.roles.iter().rev() {
            if !roles.contains(role) {
                roles.push(*role);
            }
        }
        if !roles.is_empty() && !std::ptr::eq(r, order[0]) {
            break;
        }
    }
    if roles.is_empty() && base.nature == Nature::Acoustic {
        roles = base.roles;
    }
    let mut tags = name.tags;
    merge(&mut tags, &category.tags);
    merge(&mut tags, &tagged.tags);
    if base.nature == Nature::Acoustic {
        merge(&mut tags, &base.tags);
    }
    Profile {
        roles,
        tags,
        nature: base.nature,
    }
}

// ---- 内蔵の音源の土台 ----

/// 内蔵の音源で作れる土台
pub struct Base {
    pub key: &'static str,
    pub title: &'static str,
    pub title_en: &'static str,
    /// 使う内蔵音源
    pub instrument: &'static str,
    pub roles: &'static [Role],
    pub tags: &'static [Tag],
    pub nature: Nature,
    pub make: Make,
}

impl Base {
    /// 画面に出す名前(今の表示の言語)
    pub fn label(&self) -> &'static str {
        glaux_core::i18n::t(self.title, self.title_en)
    }
}

/// 土台の作り方
pub enum Make {
    /// design_sound の土台に、頼みの文の質感を足す
    Design(crate::design::Role),
    /// 決まったつまみ
    Params(&'static [(&'static str, f64)]),
    /// 楽器の種類(`model`)と、決まったつまみ
    Model(&'static str, &'static [(&'static str, f64)]),
}

/// 内蔵の音源の土台の一覧
#[rustfmt::skip]
pub const BASES: &[Base] = &{
    use crate::design::Role as D;
    use Make::{Design, Model, Params};
    use Nature::{Electronic as E, Hybrid as H};
    use Role::*;
    const fn b(key: &'static str, (title, title_en): (&'static str, &'static str), instrument: &'static str, roles: &'static [Role], tags: &'static [Tag],
        nature: Nature, make: Make) -> Base {
        Base { key, title, title_en, instrument, roles, tags, nature, make }
    }
    [
        b("bass", ("シンセベース", "Synth bass"), "subtractive", &[Bass], &[Tag::Synth, Tag::Sub, Tag::Analog], E, Design(D::Bass)),
        b("wobble", ("ワブルベース", "Wobble bass"), "wavetable", &[Bass], &[Tag::Synth, Tag::Wobble], E, Design(D::Wobble)),
        b("lead", ("アナログリード", "Analog lead"), "subtractive", &[Lead], &[Tag::Synth, Tag::Analog], E, Design(D::Lead)),
        b("supersaw", ("スーパーソー", "Supersaw"), "subtractive", &[Lead, Pad], &[Tag::Synth, Tag::Supersaw, Tag::Wide, Tag::Bright], E, Design(D::Supersaw)),
        b("pad", ("アナログパッド", "Analog pad"), "subtractive", &[Pad], &[Tag::Synth, Tag::Warm, Tag::Wide, Tag::Wet], E, Design(D::Pad)),
        b("pluck", ("シンセプラック", "Synth pluck"), "subtractive", &[Pluck], &[Tag::Synth, Tag::Punchy], E, Design(D::Pluck)),
        b("epiano", ("FM エレピ", "FM electric piano"), "fm", &[Keys], &[Tag::EPiano, Tag::Fm, Tag::Glassy], H, Design(D::Keys)),
        b("bell", ("FM ベル", "FM bell"), "fm", &[Keys, Pluck], &[Tag::Bell, Tag::Fm, Tag::Glassy], H, Design(D::Bell)),
        b("organ", ("オルガン", "Organ"), "wavetable", &[Keys], &[Tag::Organ], H, Design(D::Organ)),
        b("strings", ("シンセストリングス", "Synth strings"), "subtractive", &[Strings, Pad], &[Tag::Ensemble, Tag::Synth, Tag::Warm], E, Design(D::Strings)),
        b("brass", ("シンセブラス", "Synth brass"), "subtractive", &[Brass], &[Tag::Synth, Tag::Analog], E, Design(D::Brass)),
        b("voice", ("母音のシンセ", "Vowel synth"), "wavetable", &[Choir, Pad], &[Tag::Voice, Tag::Vowel, Tag::Synth], E, Design(D::Vocal)),
        // 弦の物理モデル(生の弦に近い)
        b("string_piano", ("グランドピアノの物理モデル", "Modeled grand piano"), "acoustic_string", &[Keys], &[Tag::Piano, Tag::Warm], H,
            Model("grand_piano", &[])),
        b("string_guitar", ("鉄弦のアコギの物理モデル", "Modeled steel-string guitar"), "acoustic_string", &[Guitar, Pluck], &[Tag::AcGuitar], H,
            Model("steel_guitar", &[])),
        b("string_nylon", ("ナイロン弦のギターの物理モデル", "Modeled nylon-string guitar"), "acoustic_string", &[Guitar, Pluck], &[Tag::AcGuitar, Tag::Warm, Tag::Soft], H,
            Model("nylon_guitar", &[])),
        b("string_upright", ("ウッドベースの物理モデル", "Modeled upright bass"), "acoustic_string", &[Bass], &[Tag::UprightBass, Tag::Warm], H,
            Model("upright_bass", &[])),
        // エレキギター / エレキベースの物理モデル(ピックアップ + RLC 共振)
        b("elec_strat", ("ストラト系エレキギターの物理モデル", "Modeled Strat-style electric guitar"), "electric_string", &[Guitar, Lead], &[Tag::ElGuitar, Tag::Clean, Tag::Bright], H,
            Model("strat_single", &[])),
        b("elec_lespaul", ("レスポール系エレキギターの物理モデル", "Modeled Les Paul-style electric guitar"), "electric_string", &[Guitar, Lead], &[Tag::ElGuitar, Tag::Warm, Tag::Heavy], H,
            Model("les_paul_humbucker", &[])),
        b("elec_tele", ("テレキャス系エレキギターの物理モデル", "Modeled Tele-style electric guitar"), "electric_string", &[Guitar], &[Tag::ElGuitar, Tag::Bright, Tag::Punchy], H,
            Model("tele_twang", &[])),
        b("elec_semihollow", ("セミアコギターの物理モデル", "Modeled semi-hollow electric guitar"), "electric_string", &[Guitar], &[Tag::ElGuitar, Tag::Warm, Tag::Soft], H,
            Model("semi_hollow", &[])),
        b("elec_jbass", ("ジャズベースの物理モデル", "Modeled jazz electric bass"), "electric_string", &[Bass], &[Tag::ElBass, Tag::Punchy, Tag::Bright], H,
            Model("jazz_bass", &[])),
        b("elec_pbass", ("プレシジョンベースの物理モデル", "Modeled precision electric bass"), "electric_string", &[Bass], &[Tag::ElBass, Tag::Warm, Tag::Punchy], H,
            Model("precision_bass", &[])),
        b("string_bass", ("弦の物理モデル(ベース)", "Modeled strings (bass)"), "pluck", &[Bass], &[Tag::ElBass, Tag::Warm], H,
            Params(&[("decay", 3.5), ("brightness", 0.25), ("pick", 0.3), ("gain_db", -4.0)])),
        b("string_harp", ("弦の物理モデル(ハープ)", "Modeled strings (harp)"), "pluck", &[Pluck, Strings], &[Tag::Harp, Tag::Pizzicato, Tag::FolkString], H,
            Params(&[("decay", 4.0), ("brightness", 0.45), ("pick", 0.25), ("gain_db", -6.0)])),
        // 弓の弦と管の物理モデル(独奏)
        b("bow_violin", ("バイオリンの物理モデル", "Modeled violin"), "acoustic_bow", &[Strings, Lead], &[Tag::Violin, Tag::Bright], H,
            Model("violin", &[])),
        b("bow_viola", ("ビオラの物理モデル", "Modeled viola"), "acoustic_bow", &[Strings], &[Tag::Viola, Tag::Warm], H,
            Model("viola", &[])),
        b("bow_cello", ("チェロの物理モデル", "Modeled cello"), "acoustic_bow", &[Strings], &[Tag::Cello, Tag::Warm], H,
            Model("cello", &[])),
        b("bow_bass", ("弓のコントラバスの物理モデル", "Modeled bowed double bass"), "acoustic_bow", &[Strings, Bass], &[Tag::UprightBass, Tag::Dark], H,
            Model("contrabass", &[])),
        b("wind_flute", ("フルートの物理モデル", "Modeled flute"), "acoustic_wind", &[Woodwind, Lead], &[Tag::Flute, Tag::Soft, Tag::Clean], H,
            Model("flute", &[])),
        b("wind_clarinet", ("クラリネットの物理モデル", "Modeled clarinet"), "acoustic_wind", &[Woodwind], &[Tag::Reed, Tag::Warm], H,
            Model("clarinet", &[])),
        b("wind_sax", ("アルトサックスの物理モデル", "Modeled alto sax"), "acoustic_wind", &[Woodwind, Brass, Lead], &[Tag::Sax, Tag::Warm], H,
            Model("saxophone", &[])),
        b("wind_trumpet", ("トランペットの物理モデル", "Modeled trumpet"), "acoustic_wind", &[Brass, Lead], &[Tag::Trumpet, Tag::Bright], H,
            Model("trumpet", &[])),
        b("wind_horn", ("ホルンの物理モデル", "Modeled French horn"), "acoustic_wind", &[Brass], &[Tag::Horn, Tag::Warm, Tag::Soft], H,
            Model("french_horn", &[])),
        // 生の打楽器とフォーリーの物理モデル
        b("perc_snare", ("スネアの物理モデル", "Modeled snare drum"), "acoustic_perc", &[Drums, Percussion], &[Tag::Snare, Tag::Punchy], H,
            Model("snare_drum", &[])),
        b("perc_kick", ("キックとタムの物理モデル", "Modeled kick and toms"), "acoustic_perc", &[Drums, Percussion], &[Tag::Kick, Tag::Warm], H,
            Model("kick_tom", &[])),
        b("perc_cymbal", ("シンバルの物理モデル", "Modeled cymbal"), "acoustic_perc", &[Drums, Percussion], &[Tag::Cymbal, Tag::Bright], H,
            Model("cymbal", &[])),
        b("perc_timpani", ("ティンパニの物理モデル", "Modeled timpani"), "acoustic_perc", &[Percussion], &[Tag::Timpani, Tag::Cinematic, Tag::Heavy], H,
            Model("timpani", &[])),
        b("perc_marimba", ("マリンバの物理モデル", "Modeled marimba"), "acoustic_perc", &[Keys, Percussion], &[Tag::Mallet, Tag::Warm], H,
            Model("marimba_vibe", &[])),
        b("perc_vibes", ("ビブラフォンの物理モデル", "Modeled vibraphone"), "acoustic_perc", &[Keys], &[Tag::Mallet, Tag::Glassy, Tag::Soft], H,
            Model("marimba_vibe", &[("material", 1.0), ("mallet_hardness", 0.35)])),
        b("perc_hit", ("物を叩く音の物理モデル", "Modeled object hit"), "acoustic_perc", &[Percussion, Sfx], &[Tag::Punchy, Tag::Dry], H,
            Model("wood_metal_hit", &[])),
        b("perc_steps", ("足音・擦れの物理モデル", "Modeled footsteps and scrapes"), "acoustic_perc", &[Sfx], &[Tag::Foley, Tag::Dry], H,
            Model("footstep_scrape", &[])),
        b("perc_machine", ("機械の動く音の物理モデル", "Modeled mechanical foley"), "acoustic_perc", &[Sfx], &[Tag::Foley, Tag::Industrial, Tag::Dry], H,
            Model("mechanical_foley", &[])),
        // 笛に近い、倍音の少ない FM
        b("flute", ("FM の笛", "FM flute"), "fm", &[Woodwind, Lead], &[Tag::Flute, Tag::Soft, Tag::Clean], E,
            Params(&[("ratio", 1.0), ("index", 0.6), ("index_decay", 0.2), ("index_sustain", 0.4), ("attack", 0.06), ("decay", 0.5),
                ("sustain", 0.85), ("release", 0.2), ("gain_db", -10.0)])),
        b("clank", ("FM の金属打撃", "FM metal hit"), "fm", &[Percussion], &[Tag::Metallic, Tag::Industrial, Tag::Sharp], E,
            Params(&[("ratio", 7.13), ("index", 7.0), ("index_decay", 0.12), ("index_sustain", 0.05), ("feedback", 0.35), ("attack", 0.001),
                ("decay", 0.35), ("sustain", 0.0), ("release", 0.25), ("gain_db", -10.0)])),
        b("drums", ("ドラム", "Drums"), "drum", &[Drums, Percussion], &[Tag::Punchy, Tag::Synth], H, Params(&[])),
    ]
};

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(bank: u16, preset: u16, name: &str) -> PresetMeta {
        PresetMeta {
            bank,
            preset,
            name: name.into(),
        }
    }

    #[test]
    fn gm_programs_have_a_role_and_nature() {
        for (n, role, tag, nature) in [
            (0, Role::Keys, Tag::Piano, Nature::Acoustic),
            (38, Role::Bass, Tag::Synth, Nature::Electronic),
            (48, Role::Strings, Tag::Ensemble, Nature::Acoustic),
            (73, Role::Woodwind, Tag::Flute, Nature::Acoustic),
        ] {
            let p = sf2_profile(&meta(0, n, "x"));
            assert_eq!(p.roles, [role]);
            assert!(p.tags.contains(&tag) && p.nature == nature, "{n}");
        }
        let kit = sf2_profile(&meta(128, 25, "TR 808"));
        assert_eq!(kit.roles, [Role::Drums]);
        assert_eq!(kit.nature, Nature::Electronic);
        // 変種のバンクは名前を信じる
        let odd = sf2_profile(&meta(11, 0, "Church Organ"));
        assert!(odd.tags.contains(&Tag::Organ) || odd.roles == [Role::Keys]);
    }

    #[test]
    fn preset_names_tell_the_role() {
        let inv = Inventory::builtin_only();
        let of = |n: &str| {
            let p = inv.presets.iter().find(|p| p.name == n).unwrap();
            preset_profile(p)
        };
        assert_eq!(of("クリーン低域ワブルベース").roles[0], Role::Bass);
        assert!(of("クリーン低域ワブルベース").tags.contains(&Tag::Wobble));
        assert_eq!(of("インダストリアル金属打撃").roles[0], Role::Percussion);
        assert_eq!(of("グラニュラー・シネマティックパッド").roles[0], Role::Pad);
        assert_eq!(of("メタルハイゲインギター").roles[0], Role::Guitar);
        assert_eq!(of("エレキ・ハイゲインメタル").nature, Nature::Hybrid);
        assert_eq!(of("エレキ・ハイゲインメタル").roles[0], Role::Guitar);
        assert_eq!(of("エレキ・ジャズベース").nature, Nature::Hybrid);
        assert_eq!(of("エレキ・ジャズベース").roles[0], Role::Bass);
        assert!(of("アコースティックギター").tags.contains(&Tag::AcGuitar));
        assert!(of("ボコーダー・キャリア(ロボット声用)")
            .tags
            .contains(&Tag::NeedsInput));
    }

    #[test]
    fn the_same_plugin_in_two_formats_is_one() {
        let one = |id: &str, n: usize| Plugin {
            info: PluginInfo {
                id: id.into(),
                name: "Surge XT".into(),
                vendor: String::new(),
                version: String::new(),
                path: PathBuf::new(),
                features: vec!["instrument".into()],
            },
            presets: Arc::new(
                (0..n)
                    .map(|i| PresetEntry {
                        name: format!("p{i}"),
                        location: glaux_clap::PresetLocation::Plugin,
                        load_key: None,
                        category: String::new(),
                        collection: String::new(),
                        factory: true,
                        creators: vec![],
                        description: String::new(),
                        features: vec![],
                    })
                    .collect(),
            ),
        };
        let ids = |v: Vec<Plugin>| -> Vec<String> {
            unique_plugins(v).into_iter().map(|p| p.info.id).collect()
        };
        assert_eq!(
            ids(vec![one("vst3:a", 2), one("org.surge", 2)]),
            ["org.surge"]
        );
        assert_eq!(ids(vec![one("vst3:a", 3), one("org.surge", 0)]), ["vst3:a"]);
    }

    #[test]
    fn bases_use_known_knobs() {
        for b in BASES {
            let spec = glaux_dsp::instrument_params(b.instrument).unwrap();
            if let Make::Model(model, _) = &b.make {
                let s = spec.iter().find(|s| s.name == "model").unwrap();
                let glaux_core::ParamRange::Enum { choices, .. } = &s.range else {
                    panic!("{}", b.key)
                };
                assert!(choices.contains(model), "{}: {model}", b.key);
            }
            if let Make::Params(params) | Make::Model(_, params) = &b.make {
                for (k, v) in *params {
                    let s = spec.iter().find(|s| s.name == *k);
                    let s = s.unwrap_or_else(|| panic!("{}: {k}", b.key));
                    if let glaux_core::ParamRange::Float { min, max, .. } = s.range {
                        assert!((min..=max).contains(v), "{}: {k}", b.key);
                    }
                }
            }
        }
    }
}
