//! 言葉から、音の役割・生楽器か電子音か・質感を読む(日本語と英語)。
//!
//! 頼みの文(`intent`)と、素材の名前・説明(プリセット名・カテゴリ・タグ)を同じ表で読む。
//! 同じ物差しなので、内蔵の音源もプラグインのプリセットも SoundFont も、同じ土俵で比べられる。

use std::sync::OnceLock;

macro_rules! roles {
    ($($id:ident = $key:literal $name:literal,)*) => {
        /// 音の役割(`Fx` = エフェクトの処理だけで音源は選ばない、`Sfx` = ライザー・風などの効果音)
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum Role { $($id,)* }
        impl Role {
            pub const ALL: &'static [Role] = &[$(Role::$id,)*];
            pub fn key(self) -> &'static str { match self { $(Role::$id => $key,)* } }
            pub fn name(self) -> &'static str { match self { $(Role::$id => $name,)* } }
            /// 画面に出す名前(今の表示の言語)
            pub fn label(self) -> &'static str {
                if glaux_core::i18n::is_en() { self.key() } else { self.name() }
            }
        }
    };
}

roles! {
    Bass = "bass" "ベース",
    Lead = "lead" "リード",
    Pad = "pad" "パッド",
    Pluck = "pluck" "プラック",
    Keys = "keys" "鍵盤",
    Guitar = "guitar" "ギター",
    Strings = "strings" "ストリングス",
    Brass = "brass" "ブラス",
    Woodwind = "woodwind" "木管",
    Choir = "choir" "合唱",
    Drums = "drums" "ドラム",
    Percussion = "percussion" "打楽器",
    Fx = "fx" "エフェクト",
    Sfx = "sfx" "効果音",
}

/// 「PalmMute」→「palm mute」
fn split_words(id: &str) -> String {
    let mut out = String::new();
    for c in id.chars() {
        if c.is_ascii_uppercase() && !out.is_empty() {
            out.push(' ');
        }
        out.push(c.to_ascii_lowercase());
    }
    out
}

impl Role {
    pub fn parse(s: &str) -> Result<Role, String> {
        let k = s.trim().to_lowercase();
        Role::ALL
            .iter()
            .copied()
            .find(|r| r.key() == k || r.name() == k)
            .ok_or_else(|| {
                let keys: Vec<&str> = Role::ALL.iter().map(|r| r.key()).collect();
                format!("role は {} のどれか(got: {s})", keys.join(" / "))
            })
    }

    /// 和音で弾くことが多い役割(1 音の試し鳴らしより大きくなる分、天井を低く見る)
    pub fn is_chordal(self) -> bool {
        use Role::*;
        matches!(self, Pad | Keys | Guitar | Strings | Brass | Choir)
    }
}

/// 生楽器か電子音か
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Nature {
    Acoustic,
    Hybrid,
    Electronic,
}

impl Nature {
    pub fn key(self) -> &'static str {
        match self {
            Nature::Acoustic => "acoustic",
            Nature::Hybrid => "hybrid",
            Nature::Electronic => "electronic",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Nature::Acoustic => "生楽器",
            Nature::Hybrid => "生と電子の中間",
            Nature::Electronic => "電子音",
        }
    }

    /// 画面に出す名前(今の表示の言語)
    pub fn label(self) -> &'static str {
        if glaux_core::i18n::is_en() {
            self.key()
        } else {
            self.name()
        }
    }
}

macro_rules! tags {
    ($($id:ident = $weight:literal $name:literal,)*) => {
        /// 音の特徴。重みが 3 = 楽器の種類、2 = その音を決める特徴、1 = 形容
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum Tag { $($id,)* }
        impl Tag {
            pub fn weight(self) -> u8 { match self { $(Tag::$id => $weight,)* } }
            pub fn name(self) -> &'static str { match self { $(Tag::$id => $name,)* } }
            /// 画面に出す名前(今の表示の言語。英語は識別子を語に分けたもの)
            pub fn label(self) -> String {
                if glaux_core::i18n::is_en() {
                    split_words(match self { $(Tag::$id => stringify!($id),)* })
                } else {
                    self.name().to_owned()
                }
            }
        }
    };
}

tags! {
    Piano = 3 "ピアノ",
    EPiano = 3 "エレピ",
    Organ = 3 "オルガン",
    Harpsichord = 3 "チェンバロ・クラビ",
    Accordion = 3 "アコーディオン",
    Bell = 3 "ベル",
    Mallet = 3 "マレット",
    Ensemble = 3 "弦の合奏",
    Violin = 3 "バイオリン",
    Viola = 3 "ビオラ",
    Cello = 3 "チェロ",
    Pizzicato = 3 "ピチカート",
    Harp = 3 "ハープ",
    FolkString = 3 "民族弦楽器",
    Trumpet = 3 "トランペット",
    Trombone = 3 "トロンボーン",
    Tuba = 3 "チューバ",
    Horn = 3 "ホルン",
    BrassSection = 3 "ブラスの合奏",
    Sax = 3 "サックス",
    Flute = 3 "フルート",
    Reed = 3 "リードの木管",
    AcGuitar = 3 "アコースティックギター",
    ElGuitar = 3 "エレキギター",
    UprightBass = 3 "ウッドベース",
    ElBass = 3 "エレキベース",
    Voice = 3 "声",
    Kick = 3 "キック",
    Snare = 3 "スネア",
    Cymbal = 3 "シンバル",
    Timpani = 3 "ティンパニ・太鼓",
    Foley = 3 "足音・物音",
    Wobble = 2 "ワブル",
    Growl = 2 "グロウル",
    Reese = 2 "リース",
    Supersaw = 2 "スーパーソー",
    Acid = 2 "アシッド",
    Metallic = 2 "金属的",
    Industrial = 2 "インダストリアル",
    Chip = 2 "チップチューン",
    HardSync = 2 "ハードシンク",
    Pwm = 2 "PWM",
    Fm = 2 "FM",
    Sub = 2 "サブ",
    Shoegaze = 2 "シューゲイザー",
    Freeze = 2 "フリーズ",
    Granular = 2 "グラニュラー",
    Gated = 2 "ゲート・刻み",
    Pumping = 2 "ポンピング",
    Lofi = 2 "ローファイ",
    Riser = 2 "ライザー",
    Ambience = 2 "環境音",
    Vowel = 2 "母音",
    Cinematic = 2 "シネマティック",
    PalmMute = 2 "刻み・ミュート",
    Wah = 2 "ワウ",
    Kit808 = 2 "808・909",
    Arp = 2 "シーケンス",
    NeedsInput = 2 "別の入力が要る",
    Warm = 1 "暖かい・太い",
    Bright = 1 "明るい",
    Dark = 1 "暗い",
    Heavy = 1 "重い",
    Sharp = 1 "鋭い",
    Clean = 1 "クリーン",
    Distorted = 1 "歪み",
    Soft = 1 "柔らかい",
    Vintage = 1 "ビンテージ",
    Punchy = 1 "パンチ",
    Glassy = 1 "ガラスのよう",
    Wide = 1 "広い",
    Wet = 1 "深い空間",
    Dry = 1 "ドライ",
    Evolving = 1 "動きがある",
    Digital = 1 "デジタル",
    Analog = 1 "アナログ",
    Noisy = 1 "ノイズ",
    Synth = 1 "シンセ",
    Comp = 1 "コンプレッサー",
    Saturate = 1 "サチュレーション",
    Ott = 1 "OTT",
    Eq = 1 "EQ",
    Delay = 1 "ディレイ",
    Chorus = 1 "コーラス",
    Limit = 1 "リミッター",
    Bus = 1 "バス処理",
    Crush = 1 "ビットクラッシュ",
}

impl Tag {
    /// 楽器の種類(違う楽器なら、似ていても別の音)
    pub fn is_instrument(self) -> bool {
        self.weight() == 3
    }
}

/// エフェクトの処理を頼んでいる強さ
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum FxWord {
    No,
    /// 役割が無ければエフェクトの頼みとみなす(リバーブ・コンプ)
    Weak,
    /// 役割の言葉があってもエフェクトの頼み(ドラムバス・エフェクトチェーン)
    Strong,
}

struct Word {
    words: &'static [&'static str],
    role: Option<Role>,
    tags: &'static [Tag],
    nature: Option<Nature>,
    fx: FxWord,
}

/// ただの言葉
const fn w(words: &'static [&'static str], role: Option<Role>, tags: &'static [Tag]) -> Word {
    Word {
        words,
        role,
        tags,
        nature: None,
        fx: FxWord::No,
    }
}

/// 生楽器の言葉
const fn ac(words: &'static [&'static str], role: Option<Role>, tags: &'static [Tag]) -> Word {
    let mut x = w(words, role, tags);
    x.nature = Some(Nature::Acoustic);
    x
}

/// 電子音の言葉
const fn el(words: &'static [&'static str], role: Option<Role>, tags: &'static [Tag]) -> Word {
    let mut x = w(words, role, tags);
    x.nature = Some(Nature::Electronic);
    x
}

/// エフェクトの言葉
const fn fx(words: &'static [&'static str], role: Option<Role>, tags: &'static [Tag]) -> Word {
    let mut x = w(words, role, tags);
    x.fx = FxWord::Weak;
    x
}

/// はっきりエフェクトの処理を指す言葉
const fn chain(words: &'static [&'static str], role: Option<Role>, tags: &'static [Tag]) -> Word {
    let mut x = w(words, role, tags);
    x.fx = FxWord::Strong;
    x
}

const BASS: Option<Role> = Some(Role::Bass);
const KEYS: Option<Role> = Some(Role::Keys);
const GUITAR: Option<Role> = Some(Role::Guitar);
const STRINGS: Option<Role> = Some(Role::Strings);
const BRASS: Option<Role> = Some(Role::Brass);
const WOOD: Option<Role> = Some(Role::Woodwind);
const DRUMS: Option<Role> = Some(Role::Drums);

/// 言葉の表。長い言葉から照合し、重なった短い言葉は読まない(「ドラムンベース」をドラム・ベースと読まない)。
/// 英字は単語の区切りで照合する("bus" は "busy" に当てない。複数形は読む)
#[rustfmt::skip]
const WORDS: &[Word] = &[
    // ---- 読み違えやすい語(ほかの言葉に当てないために食べる) ----
    w(&["ドラムンベース", "drum and bass", "drum & bass", "drum n bass", "bass music", "ベースミュージック", "bass house",
        "ベースハウス", "future bass", "フューチャーベース", "レベル", "ラベル", "ノベル", "スクリーン", "ブロック"], None, &[]),
    // ---- エフェクトの処理 ----
    chain(&["ドラムバス", "ドラムのバス", "drum bus", "drums bus", "drumbus"], DRUMS, &[Tag::Bus, Tag::Comp]),
    chain(&["バスコンプ", "バスのコンプ", "バスコンプレッサー", "bus comp", "bus compressor", "bus compression", "glue"],
        None, &[Tag::Bus, Tag::Comp]),
    chain(&["バス処理", "バスの処理", "バストラック", "bus processing", "bus", "バスチェーン"], None, &[Tag::Bus]),
    chain(&["エフェクトチェーン", "エフェクト", "effect chain", "effects chain", "fx chain", "effect", "processing", "加工",
        "マスタリング", "mastering"], None, &[]),
    fx(&["コンプレッサー", "コンプレッション", "コンプ", "compressor", "compression", "comp"], None, &[Tag::Comp]),
    fx(&["サチュレーション", "サチュレーター", "saturation", "saturator", "saturated"], None, &[Tag::Saturate]),
    fx(&["ott", "マルチバンド", "multiband"], None, &[Tag::Ott]),
    fx(&["イコライザー", "イコライザ", "equalizer", "eq"], None, &[Tag::Eq]),
    fx(&["ディレイ", "delay", "エコー", "echo", "やまびこ"], None, &[Tag::Delay]),
    fx(&["コーラスエフェクト", "chorus", "モジュレーション"], None, &[Tag::Chorus]),
    fx(&["リミッター", "limiter", "音圧", "loudness"], None, &[Tag::Limit]),
    fx(&["リバーブ", "reverb", "残響", "空間系"], None, &[Tag::Wet]),
    fx(&["ビットクラッシュ", "ビットクラッシャー", "bitcrush", "bitcrushed", "bitcrusher", "bit crush"], None, &[Tag::Crush, Tag::Digital]),
    // ---- ベース ----
    el(&["ワブルベース", "ウォブルベース", "wobble bass", "ダブステップベース", "dubstep bass"], BASS, &[Tag::Wobble]),
    el(&["グロウルベース", "グロールベース", "growl bass", "トークベース", "talking bass"], BASS, &[Tag::Growl]),
    el(&["ニューロベース", "neuro bass", "neurobass", "ニューロ", "neuro"], BASS, &[Tag::Growl, Tag::Reese, Tag::Distorted]),
    el(&["リースベース", "reese bass", "reese"], BASS, &[Tag::Reese]),
    el(&["アシッドベース", "acid bass", "303", "tb 303", "アシッド", "acid"], BASS, &[Tag::Acid]),
    el(&["シンセベース", "synth bass", "synthbass", "syn bass", "synbass"], BASS, &[Tag::Synth]),
    ac(&["ウッドベース", "アップライトベース", "アコースティックベース", "upright bass", "double bass", "acoustic bass",
        "コントラバス", "contrabass"], BASS, &[Tag::UprightBass]),
    ac(&["エレキベース", "エレクトリックベース", "electric bass", "bass guitar", "ベースギター", "finger bass", "fingered bass",
        "指弾き", "picked bass", "pick bass", "slap bass", "スラップベース", "スラップ", "fretless bass", "fretless", "フレットレス"],
        BASS, &[Tag::ElBass]),
    el(&["808 bass", "808 ベース", "808 sub"], BASS, &[Tag::Sub, Tag::Kit808]),
    el(&["サブベース", "sub bass", "subbass", "サブ", "sub", "重低音"], BASS, &[Tag::Sub]),
    w(&["ベース", "bass", "低音"], BASS, &[]),
    el(&["ワブル", "ウォブル", "wobble", "wobbly", "wub", "wubwub", "ワブワブ"], None, &[Tag::Wobble]),
    el(&["グロウル", "グロール", "growl", "growling", "growly", "唸る", "うなる", "リディム", "riddim"], None, &[Tag::Growl]),
    // ---- リード ----
    el(&["スーパーソー", "スーパーソウ", "supersaw", "super saw", "hypersaw", "hyper saw", "トランスリード", "trance lead"],
        None, &[Tag::Supersaw, Tag::Wide]),
    w(&["リード", "lead", "ld"], Some(Role::Lead), &[]),
    el(&["ハードシンク", "hard sync", "hardsync", "シンクリード", "sync"], None, &[Tag::HardSync]),
    el(&["チップチューン", "chiptune", "chip tune", "chip", "8 bit", "8 ビット", "ファミコン", "ゲーム機", "ピコピコ", "nes", "psg"],
        None, &[Tag::Chip, Tag::Digital]),
    // ---- パッド ----
    w(&["パッド", "pad", "背景", "ドローン", "drone", "soundscape", "サウンドスケープ", "atmosphere", "アトモスフィア", "ambiance"],
        Some(Role::Pad), &[]),
    // ---- プラック・ベル ----
    w(&["プラック", "pluck", "plucked", "はじく"], Some(Role::Pluck), &[]),
    w(&["ベル", "bell", "鐘", "チャイム", "chime", "glockenspiel", "グロッケン", "celesta", "チェレスタ", "オルゴール", "music box",
        "musicbox"], KEYS, &[Tag::Bell]),
    // 金属の音板は、木の音板より澄んで伸びる
    ac(&["ビブラフォン", "vibraphone", "vibes", "鉄琴"], KEYS, &[Tag::Mallet, Tag::Glassy]),
    ac(&["マリンバ", "marimba", "木琴", "xylophone", "シロフォン", "カリンバ",
        "kalimba", "マレット", "mallet"], KEYS, &[Tag::Mallet]),
    ac(&["ハープ", "harp"], Some(Role::Pluck), &[Tag::Harp]),
    ac(&["琴", "koto", "三味線", "shamisen", "シタール", "sitar", "バンジョー", "banjo", "ウクレレ", "ukulele", "マンドリン",
        "mandolin", "dulcimer"], Some(Role::Pluck), &[Tag::FolkString]),
    // ---- 鍵盤 ----
    w(&["エレピ", "エレクトリックピアノ", "electric piano", "epiano", "e piano", "el piano", "elec piano", "ep", "ローズ", "rhodes",
        "ウーリッツァー", "ウーリー", "wurlitzer", "wurli", "wurly", "dx piano", "tine"], KEYS, &[Tag::EPiano]),
    ac(&["グランドピアノ", "grand piano", "アップライトピアノ", "upright piano", "アコースティックピアノ", "acoustic piano",
        "生ピアノ", "ピアノ", "piano", "grand", "honky tonk"], KEYS, &[Tag::Piano]),
    w(&["オルガン", "organ", "ハモンド", "hammond", "drawbar", "ドローバー"], KEYS, &[Tag::Organ]),
    ac(&["チェンバロ", "ハープシコード", "harpsichord", "クラビネット", "クラビ", "clavinet", "clavi", "clav"], KEYS, &[Tag::Harpsichord]),
    ac(&["アコーディオン", "accordion", "bandoneon", "バンドネオン"], KEYS, &[Tag::Accordion]),
    w(&["鍵盤", "キーボード", "keyboard", "key", "polysynth"], KEYS, &[]),
    // ---- ギター ----
    ac(&["アコースティックギター", "アコギ", "acoustic guitar", "ac guitar", "ナイロンギター", "nylon guitar", "クラシックギター",
        "classical guitar", "ガットギター", "steel guitar", "フォークギター", "nylon"], GUITAR, &[Tag::AcGuitar]),
    ac(&["メタルギター", "metal guitar", "ハイゲインギター", "high gain guitar", "ハイゲイン", "high gain", "ディストーションギター",
        "distortion guitar", "distorted guitar", "overdriven guitar", "overdrive guitar", "歪みギター", "歪んだギター"],
        GUITAR, &[Tag::ElGuitar, Tag::Distorted, Tag::Heavy]),
    ac(&["クリーンギター", "clean guitar", "クリーンエレキ", "jazz guitar", "ジャズギター"], GUITAR, &[Tag::ElGuitar, Tag::Clean]),
    ac(&["エレキギター", "エレキ", "electric guitar", "クランチギター", "crunch guitar"], GUITAR, &[Tag::ElGuitar]),
    ac(&["ギター", "guitar", "gtr"], GUITAR, &[]),
    ac(&["パームミュート", "palm mute", "palm muted", "muted guitar", "ブリッジミュート", "カッティング"], GUITAR, &[Tag::PalmMute]),
    // ---- 弦 ----
    el(&["シンセストリングス", "synth strings", "syn strings", "synthstrings", "string machine", "ストリングマシン"],
        STRINGS, &[Tag::Ensemble, Tag::Analog, Tag::Synth]),
    ac(&["ストリングス", "ストリングセクション", "string section", "string ensemble", "string", "弦楽", "弦の合奏", "オーケストラ",
        "orchestra", "orchestral"], STRINGS, &[Tag::Ensemble]),
    ac(&["バイオリン", "ヴァイオリン", "violin", "fiddle", "フィドル"], STRINGS, &[Tag::Violin]),
    ac(&["ビオラ", "ヴィオラ", "viola"], STRINGS, &[Tag::Viola]),
    ac(&["チェロ", "cello"], STRINGS, &[Tag::Cello]),
    ac(&["ピチカート", "pizzicato", "pizz"], STRINGS, &[Tag::Pizzicato]),
    // ---- 金管・木管 ----
    el(&["シンセブラス", "synth brass", "syn brass", "synthbrass"], BRASS, &[Tag::Analog, Tag::Synth]),
    ac(&["ブラスセクション", "brass section", "ホーンセクション", "horn section", "ブラス", "brass", "金管"], BRASS, &[Tag::BrassSection]),
    ac(&["トランペット", "trumpet"], BRASS, &[Tag::Trumpet]),
    ac(&["トロンボーン", "trombone"], BRASS, &[Tag::Trombone]),
    ac(&["チューバ", "tuba"], BRASS, &[Tag::Tuba]),
    ac(&["ホルン", "french horn", "フレンチホルン", "horn"], BRASS, &[Tag::Horn]),
    ac(&["サックス", "サクソフォン", "saxophone", "sax"], WOOD, &[Tag::Sax]),
    ac(&["フルート", "flute", "ピッコロ", "piccolo", "リコーダー", "recorder", "オカリナ", "ocarina", "尺八", "shakuhachi", "笛",
        "whistle"], WOOD, &[Tag::Flute]),
    ac(&["クラリネット", "clarinet", "オーボエ", "oboe", "ファゴット", "bassoon", "english horn", "ハーモニカ", "harmonica", "bagpipe",
        "バグパイプ"], WOOD, &[Tag::Reed]),
    ac(&["木管", "woodwind", "winds", "管楽器"], WOOD, &[]),
    // ---- 声 ----
    ac(&["合唱", "クワイア", "クワイヤ", "聖歌隊", "choir", "aah", "ooh"], Some(Role::Choir), &[Tag::Voice]),
    w(&["歌声", "人の声", "声", "vocal", "vox", "voice", "ボーカル", "ヴォーカル"], Some(Role::Choir), &[Tag::Voice]),
    w(&["母音", "vowel", "フォルマント", "formant", "しゃべる", "喋る", "talking", "talk"], None, &[Tag::Vowel]),
    // ---- ドラム・打楽器 ----
    ac(&["生ドラム", "アコースティックドラム", "acoustic drum kit", "acoustic drum", "ドラムセット", "live drum", "brush kit",
        "jazz kit", "standard kit", "room kit"], DRUMS, &[]),
    el(&["ドラムマシン", "drum machine", "リズムマシン", "808 kit", "909 kit", "tr 808", "tr 909", "808", "909", "electronic kit",
        "electronic drum", "電子ドラム"], DRUMS, &[Tag::Kit808]),
    w(&["ドラムキット", "drum kit", "drumkit", "ドラムス", "ドラム", "drum", "ビート", "beat", "kit"], DRUMS, &[]),
    w(&["キック", "kick", "バスドラム", "バスドラ", "bass drum"], DRUMS, &[Tag::Kick]),
    w(&["スネア", "snare", "clap", "クラップ"], DRUMS, &[Tag::Snare]),
    w(&["ハイハット", "hihat", "hi hat", "hat", "シンバル", "cymbal", "crash"], DRUMS, &[Tag::Cymbal]),
    ac(&["ティンパニ", "timpani", "太鼓", "taiko", "オーケストラヒット", "orchestra hit", "orchestral percussion"],
        Some(Role::Percussion), &[Tag::Timpani]),
    w(&["打撃音", "打撃", "打楽器", "パーカッション", "percussion", "perc", "percussive", "hit", "stab", "clank", "クランク", "叩く音",
        "叩いた", "woodblock", "ウッドブロック", "bongo", "conga", "コンガ", "ボンゴ", "shaker", "シェイカー", "tambourine", "タンバリン"],
        Some(Role::Percussion), &[]),
    // ---- 効果音 ----
    el(&["ライザー", "riser", "uplifter", "アップリフター", "ダウンリフター", "downlifter", "sweep", "スイープ", "ビルドアップ", "buildup",
        "build up"], Some(Role::Sfx), &[Tag::Riser, Tag::Noisy]),
    w(&["効果音", "sound effect", "sfx", "インパクト", "impact", "環境音", "風の音", "wind", "雨", "rain", "seashore", "波の音",
        "レコードノイズ", "vinyl noise", "helicopter", "applause"], Some(Role::Sfx), &[Tag::Ambience]),
    w(&["足音", "footstep", "footsteps", "フォーリー", "foley"], Some(Role::Sfx), &[Tag::Foley]),
    w(&["ラチェット", "ratchet", "歯車", "gears"], Some(Role::Sfx), &[Tag::Foley, Tag::Industrial]),
    w(&["fx"], Some(Role::Sfx), &[]),
    // ---- 決め手になる特徴 ----
    w(&["金属的", "金属", "メタリック", "metallic", "metal", "鉄板", "鉄骨", "鉄", "steel", "anvil", "金床", "スクレープ", "scrape", "工具"],
        None, &[Tag::Metallic]),
    el(&["インダストリアル", "industrial", "工場", "重機", "機械的", "機械音", "machine", "factory", "mechanical"], None, &[Tag::Industrial]),
    w(&["ローファイ", "lofi", "lo fi", "チルホップ", "chillhop", "カセット", "cassette", "レコード", "vinyl", "テープ", "tape", "くすんだ"],
        None, &[Tag::Lofi, Tag::Vintage]),
    w(&["シューゲイザー", "shoegaze", "shoegazing", "ドリームポップ", "dream pop", "轟音"], None, &[Tag::Shoegaze, Tag::Wet, Tag::Distorted]),
    el(&["フリーズ", "freeze", "frozen", "凍った"], None, &[Tag::Freeze, Tag::Wet]),
    el(&["グラニュラー", "granular", "grain", "グリッチ", "glitch", "粒子"], None, &[Tag::Granular]),
    el(&["トランスゲート", "trance gate", "gated", "gate", "ゲート", "stutter", "スタッター"], None, &[Tag::Gated]),
    el(&["ポンピング", "pumping", "pump", "サイドチェイン", "sidechain"], None, &[Tag::Pumping]),
    w(&["シネマティック", "シネマチック", "cinematic", "映画", "film", "epic", "壮大", "雄大", "trailer"], None, &[Tag::Cinematic, Tag::Wide]),
    el(&["pwm", "パルス幅"], None, &[Tag::Pwm, Tag::Analog]),
    el(&["fm 音源", "fm", "dx 7", "dx"], None, &[Tag::Fm]),
    w(&["オートワウ", "ワウ", "wah"], None, &[Tag::Wah]),
    el(&["アルペジエーター", "sequence", "seq", "arp", "rhythm", "loop", "シーケンス", "tutorial", "template", "split"], None, &[Tag::Arp]),
    w(&["vocoder", "ボコーダー", "audio in", "external input"], None, &[Tag::NeedsInput]),
    // ---- 形容 ----
    w(&["暖か", "温か", "あたたか", "warm", "warmth", "太い", "太く", "太さ", "fat", "thick", "厚い", "厚み", "rich", "豊か"], None, &[Tag::Warm]),
    w(&["明る", "bright", "brilliant", "きらきら", "キラキラ", "きらびやか", "煌び", "sparkling", "shiny", "airy"], None, &[Tag::Bright]),
    w(&["暗い", "暗く", "暗め", "dark", "moody", "不穏", "不気味", "ominous", "こもった", "mellow"], None, &[Tag::Dark]),
    w(&["重い", "重く", "重厚", "ヘビー", "ヘヴィ", "heavy", "massive", "huge", "big", "激しい", "激しく", "凶暴", "brutal", "aggressive",
        "アグレッシブ", "攻撃的"], None, &[Tag::Heavy]),
    w(&["鋭い", "鋭く", "鋭さ", "尖った", "とがった", "刺さる", "sharp", "edgy", "cutting", "biting", "ギラギラ", "ギラッ", "harsh", "硬い",
        "硬く", "hard", "screech", "scream"], None, &[Tag::Sharp]),
    w(&["クリーン", "clean", "澄んだ", "きれいな", "綺麗な", "透明", "clear", "素直な", "pure"], None, &[Tag::Clean]),
    fx(&["ディストーション", "オーバードライブ", "distortion", "overdrive", "fuzz", "ファズ", "dist"], None, &[Tag::Distorted]),
    w(&["歪み", "歪ん", "歪ま", "distorted", "overdriven", "dirty", "gritty", "crunch", "クランチ", "driven"], None, &[Tag::Distorted]),
    w(&["柔らか", "やわらか", "soft", "gentle", "smooth", "優しい", "やさしい", "まろやか", "なめらか", "slow"], None, &[Tag::Soft]),
    w(&["ビンテージ", "ヴィンテージ", "vintage", "レトロ", "retro", "old", "80s", "80 年代", "70s", "昔の", "古い", "classic"], None, &[Tag::Vintage]),
    w(&["パンチ", "punchy", "punch", "タイト", "tight", "迫力", "アタック感", "snappy", "締まった", "slam"], None, &[Tag::Punchy]),
    w(&["ガラス", "glass", "glassy", "crystal", "氷", "ice", "icy"], None, &[Tag::Glassy]),
    w(&["広い", "広く", "広がり", "広がる", "ワイド", "wide", "stereo", "ステレオ"], None, &[Tag::Wide]),
    w(&["ウェット", "wet", "spacious", "space", "空間", "奥行き", "遠い", "遠く", "幻想的", "浮遊感", "ethereal", "dreamy", "ambient",
        "アンビエント", "hall"], None, &[Tag::Wet]),
    w(&["ドライ", "dry", "デッドな"], None, &[Tag::Dry]),
    w(&["動く", "揺れる", "揺れ", "うねる", "うねり", "evolving", "moving", "motion", "変化する", "morphing", "animated"], None, &[Tag::Evolving]),
    el(&["デジタル", "digital"], None, &[Tag::Digital]),
    el(&["アナログ", "analog", "analogue", "moog", "juno", "jupiter", "prophet", "oberheim"], None, &[Tag::Analog, Tag::Warm]),
    w(&["ノイズ", "noise", "noisy", "ざらざら", "ざらつ", "息っぽい", "breathy"], None, &[Tag::Noisy]),
    // ---- 生か電子か ----
    ac(&["アコースティック", "acoustic", "生楽器", "生の", "生っぽい", "本物", "リアルな", "real", "realistic", "natural", "自然な", "unplugged"],
        None, &[]),
    el(&["シンセサイザー", "シンセ", "synthesizer", "synth", "電子音", "電子的", "エレクトロ", "electronic", "electro"], None, &[Tag::Synth]),
    el(&["edm", "ダブステップ", "dubstep", "テクノ", "techno", "トランス", "trance", "ハウス", "house", "トラップ", "trap"], None, &[]),
];

/// 文を照合する形にそろえる: 小文字にし、記号を空白に、英字の大文字の切れ目・数字の前後・英字とかなの間に空白を入れる
/// (`SuperSaw_Lead01` → `super saw lead 01`)
pub fn normalize(text: &str) -> String {
    #[derive(PartialEq, Clone, Copy)]
    enum K {
        Space,
        Lower,
        Upper,
        Digit,
        Other,
    }
    let mut out = String::with_capacity(text.len() + 16);
    let mut prev = K::Space;
    for c in text.chars() {
        let k = match c {
            'a'..='z' => K::Lower,
            'A'..='Z' => K::Upper,
            '0'..='9' => K::Digit,
            '&' => K::Other,
            c if c.is_ascii() || c.is_whitespace() || "「」()、。/・".contains(c) => K::Space,
            _ => K::Other,
        };
        let split = match (prev, k) {
            (K::Space, _) | (_, K::Space) => false,
            // 大文字の続き(OTT・FM)は 1 つの単語
            (K::Upper, K::Lower | K::Upper) => false,
            (a, b) => a != b,
        };
        if split || (k == K::Space && prev != K::Space) {
            out.push(' ');
        }
        if k != K::Space {
            out.extend(c.to_lowercase());
        }
        prev = k;
    }
    out.trim_end().to_owned()
}

/// 照合する形にそろえた言葉(長い順): (言葉, 英字だけか, 表の番号)
fn index() -> &'static [(String, bool, usize)] {
    static I: OnceLock<Vec<(String, bool, usize)>> = OnceLock::new();
    I.get_or_init(|| {
        let mut all: Vec<(String, bool, usize)> = WORDS
            .iter()
            .enumerate()
            .flat_map(|(i, e)| {
                e.words.iter().map(move |w| {
                    let w = normalize(w);
                    let ascii = w.is_ascii();
                    (w, ascii, i)
                })
            })
            .collect();
        all.sort_by_key(|(w, _, _)| std::cmp::Reverse(w.chars().count()));
        all
    })
}

/// 否定(その言葉の直後・直前)
const NEG_AFTER: &[&str] = &[
    "なし",
    "無し",
    "抜き",
    "ない",
    "なく",
    "のない",
    "の無い",
    "じゃな",
    "ではな",
    "くな",
    "まな",
    "はいらな",
    "は不要",
    "を外",
    "しない",
    "すぎな",
    "less",
    "free",
];
const NEG_BEFORE: &[&str] = &["no", "not", "without", "non", "less", "非"];

/// 読み取ったもの
#[derive(Clone, Debug, Default)]
pub struct Reading {
    /// 出てきた順の役割(最初が主)
    pub roles: Vec<Role>,
    pub tags: Vec<Tag>,
    /// 「〜なし」と書かれた特徴
    pub avoid: Vec<Tag>,
    pub acoustic: bool,
    pub electronic: bool,
    /// エフェクトの処理の言葉があったか(弱い / 強い)
    pub fx_weak: bool,
    pub fx_strong: bool,
    /// 読み取った言葉(出てきた順)
    pub matched: Vec<String>,
}

/// `text` の `end` までの英単語 `word` が、単語の区切りにあるか。複数形なら終わりを伸ばして返す
fn whole_word(text: &str, at: usize, end: usize) -> Option<usize> {
    if at > 0 && text.as_bytes()[at - 1] != b' ' {
        return None;
    }
    let rest = &text[end..];
    let ends = |r: &str| r.is_empty() || r.starts_with(' ');
    if ends(rest) {
        return Some(end);
    }
    ["s", "es"]
        .iter()
        .find(|s| rest.strip_prefix(**s).is_some_and(ends))
        .map(|s| end + s.len())
}

/// 文を読む
pub fn read(text: &str) -> Reading {
    let t = normalize(text);
    let mut hits: Vec<(usize, usize, usize)> = Vec::new();
    for (word, ascii, entry) in index() {
        if word.len() > t.len() {
            continue;
        }
        for (at, _) in t.match_indices(word.as_str()) {
            let end = at + word.len();
            let end = if *ascii {
                match whole_word(&t, at, end) {
                    Some(e) => e,
                    None => continue,
                }
            } else {
                end
            };
            if !hits.iter().any(|(a, b, _)| at < *b && end > *a) {
                hits.push((at, end, *entry));
            }
        }
    }
    hits.sort_unstable();
    let mut out = Reading::default();
    for (at, end, entry) in hits {
        let e = &WORDS[entry];
        let (after, before) = (t[end..].trim_start(), t[..at].trim_end());
        let negated = NEG_AFTER.iter().any(|k| after.starts_with(k))
            || before
                .rsplit(' ')
                .next()
                .is_some_and(|last| NEG_BEFORE.contains(&last));
        let means = e.role.is_some() || !e.tags.is_empty() || e.nature.is_some();
        if means || e.fx != FxWord::No {
            let word = &t[at..end];
            out.matched.push(if negated {
                format!("{word}(なし)")
            } else {
                word.to_owned()
            });
        }
        let into = if negated {
            &mut out.avoid
        } else {
            &mut out.tags
        };
        for t in e.tags {
            if !into.contains(t) {
                into.push(*t);
            }
        }
        if negated {
            continue;
        }
        if let Some(r) = e.role.filter(|r| !out.roles.contains(r)) {
            out.roles.push(r);
        }
        out.acoustic |= e.nature == Some(Nature::Acoustic);
        out.electronic |= e.nature == Some(Nature::Electronic);
        out.fx_weak |= e.fx >= FxWord::Weak;
        out.fx_strong |= e.fx == FxWord::Strong;
    }
    let avoid = out.avoid.clone();
    out.tags.retain(|t| !avoid.contains(t));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifiers_become_english_words() {
        assert_eq!(split_words("PalmMute"), "palm mute");
        assert_eq!(split_words("Wobble"), "wobble");
    }

    #[test]
    fn names_are_split_into_words() {
        assert_eq!(normalize("SuperSaw_Lead01"), "super saw lead 01");
        assert_eq!(normalize("E.PIANO 1"), "e piano 1");
        assert_eq!(normalize("FM音源のOTT"), "fm 音源の ott");
        assert_eq!(normalize("Drum & Bass"), "drum & bass");
    }

    #[test]
    fn words_match_whole_words_and_longest_first() {
        // 英字は単語ごと。複数形は読む
        assert!(read("busy leader padlock").roles.is_empty());
        assert_eq!(read("Basses/Growl").roles, [Role::Bass]);
        // 「ドラムンベース」「レベル」はほかの言葉に当てない
        assert!(read("ドラムンベース").roles.is_empty());
        assert!(read("レベル").tags.is_empty());
        let r = read("重くて鋭いダブステップのワブルベース");
        assert_eq!(r.roles, [Role::Bass]);
        assert_eq!(r.tags, [Tag::Heavy, Tag::Sharp, Tag::Wobble]);
        assert!(r.electronic && !r.acoustic);
    }

    #[test]
    fn negated_words_are_avoided() {
        let r = read("リバーブなしのクリーンなピアノ");
        assert_eq!(r.avoid, [Tag::Wet]);
        assert_eq!(r.tags, [Tag::Clean, Tag::Piano]);
        assert_eq!(read("piano without reverb").avoid, [Tag::Wet]);
        // 「no」で終わる別の単語は否定ではない
        assert!(read("piano reverb").avoid.is_empty());
    }

    #[test]
    fn no_word_is_listed_twice() {
        let mut seen = std::collections::HashMap::new();
        for (w, _, i) in index() {
            assert!(!w.is_empty());
            if let Some(j) = seen.insert(w.clone(), *i) {
                panic!("「{w}」が {j} 番と {i} 番にある");
            }
        }
    }
}
