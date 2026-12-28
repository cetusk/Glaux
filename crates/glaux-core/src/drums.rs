//! ドラムの型(MCP の write_drums の中身)。ジャンルの型を、音の多さ・小節ごとの変化・フィル・ビルドのロールと一緒に置く。
//!
//! 型は 4/4 の 16 ステップの文字列: `X` = 強く、`x` = 普通、`g` = ゴースト(ごく弱く)、`r` = 32 分 2 つ、
//! `t` = 3 連の 32 分(トラップのハットのロール)、`s` = 跳ねた裏(拍の頭から 2 つ目の 8 分に置くと 3 連の 3 つ目で鳴る)、
//! `h` = 跳ねた裏のゴースト、`.` = 休み。
//! 4/4 以外の小節([`OddMeter`]): 分母 8 以上(7/8・6/8 など)は拍のまとまりから組み立て(まとまりの頭にキックと
//! スネアを交互、ハットはまとまりごとに刻み直す)、分母 4 以下(3/4・5/4 など)は 4/4 の型を 16 分の格子で切るか延ばす。
//! 音程は GM(キック 36・スネア 38・クラップ 39・リム 37・クローズハット 42・オープンハット 46・ライド 51・
//! クラッシュ 49・タム 50 / 47 / 45 / 43)。乱数は `seed` から作る(同じ入力なら同じ結果)。

/// 楽器ごとの型
pub struct Style {
    pub name: &'static str,
    /// 目安のテンポ
    pub bpm: u32,
    pub note: &'static str,
    /// キック(最初が基本。ほかは小節ごとの変化)
    pub kick: &'static [&'static str],
    /// スネアかクラップの線 (音程, 型)
    pub snare: &'static [(u8, &'static str)],
    /// ハット(音の少ない順に 3 段階)
    pub hats: [&'static str; 3],
    /// オープンハット(音の多さが中以上で)
    pub open_hat: Option<&'static str>,
    /// `hats` を鳴らす音程(ライドで刻む型は 51)
    pub hat_pitch: u8,
    /// 偶数番目の小節のスネアの線(2 小節でひと回りの型。空なら毎小節 `snare`)
    pub snare_answer: Lines,
    /// 足しの線 (音程, 型, 鳴り始める音の多さの段階 0〜2)。シェイカー・チャイナ・金属の打楽器など
    pub perc: &'static [(u8, &'static str, usize)],
    /// 音の多さがいちばん下の段階のときの、キックとスネアの型(半分の速さのブレイクダウンなど)
    pub sparse: Option<(&'static [&'static str], Lines)>,
}

/// (音程, 型)の線
pub type Lines = &'static [(u8, &'static str)];

/// 足しの線などを使わない型の、残りの値
const PLAIN: Style = Style {
    name: "",
    bpm: 120,
    note: "",
    kick: &[],
    snare: &[],
    hats: [""; 3],
    open_hat: None,
    hat_pitch: 42,
    snare_answer: &[],
    perc: &[],
    sparse: None,
};

impl Style {
    /// 跳ねる型か(フィルも 3 連の裏に置く。後からスウィングを掛けない)
    pub fn swung(&self) -> bool {
        self.hats.iter().any(|h| h.contains('s'))
    }

    /// 音の多さの段階 `level` のキックの型
    fn kicks(&self, level: usize) -> &'static [&'static str] {
        match self.sparse {
            Some((k, _)) if level == 0 => k,
            _ => self.kick,
        }
    }

    /// `i` 番目(0 から)の小節のスネアの線
    fn snares(&self, level: usize, i: usize) -> Lines {
        match self.sparse {
            Some((_, s)) if level == 0 => s,
            _ if i % 2 == 1 && !self.snare_answer.is_empty() => self.snare_answer,
            _ => self.snare,
        }
    }
}

pub const STYLES: &[Style] = &[
    Style {
        name: "house",
        bpm: 124,
        note: "4 つ打ち・2 と 4 にクラップ・裏のオープンハット",
        kick: &["X...X...X...X..."],
        snare: &[(39, "....X.......X...")],
        hats: ["................", "x.x.x.x.x.x.x.x.", "xxxxxxxxxxxxxxxx"],
        open_hat: Some("..x...x...x...x."),
        ..PLAIN
    },
    Style {
        name: "techno",
        bpm: 130,
        note: "4 つ打ち・16 分のハット・裏のオープンハット",
        kick: &["X...X...X...X...", "X...X...X...X.g.", "X...X...X..gX..."],
        snare: &[(37, "....x.......x...")],
        hats: ["..x...x...x...x.", "x.x.x.x.x.x.x.x.", "xxxxxxxxxxxxxxxx"],
        open_hat: Some("..x...x...x...x."),
        ..PLAIN
    },
    Style {
        name: "trap",
        bpm: 140,
        note: "ハーフタイム(スネアは 3 拍目)・ハットの連打",
        kick: &["X......X..X.....", "X.....X...X...X.", "X..X......X....."],
        snare: &[(38, "........X.......")],
        hats: ["x.x.x.x.x.x.x.x.", "xxxxxxxxxxxxxtxx", "xxxxrxxxxxxtxxrx"],
        open_hat: None,
        ..PLAIN
    },
    Style {
        name: "hiphop",
        bpm: 90,
        note: "ブームバップ: 2 と 4 のスネア・8 分のハット",
        kick: &["X.........X.X...", "X......X..X.....", "X.......X.X....."],
        snare: &[(38, "....X.......X...")],
        hats: ["x...x...x...x...", "x.x.x.x.x.x.x.x.", "x.xxx.x.x.xxx.x."],
        open_hat: None,
        ..PLAIN
    },
    Style {
        name: "lofi",
        bpm: 80,
        note: "ゆったり・少し欠けたハット(スウィングを後から)",
        kick: &["X.......x.X.....", "X......x..X.....", "X.........x.X..."],
        snare: &[(38, "....X.......X...")],
        hats: ["x...x...x...x...", "x.x.x.x.x.x.xxx.", "x.xxx.x.x.xxx.xx"],
        open_hat: None,
        ..PLAIN
    },
    Style {
        name: "funk",
        bpm: 105,
        note: "16 分のシンコペーションのキック・ゴースト入りのスネア",
        kick: &["X..X..X...X..X..", "X..X...X..X..X..", "X.X...X...X..X.."],
        snare: &[(38, "....X..g.g..X..g")],
        hats: ["X.x.X.x.X.x.X.x.", "XxXxXxXxXxXxXxXx", "XxXxXxXxXxXxXxXx"],
        open_hat: Some("..............x."),
        ..PLAIN
    },
    Style {
        name: "rock",
        bpm: 120,
        note: "8 ビート",
        kick: &["X.......X.X.....", "X.X.....X.......", "X......XX.X....."],
        snare: &[(38, "....X.......X...")],
        hats: ["X...X...X...X...", "X.x.X.x.X.x.X.x.", "XxxxXxxxXxxxXxxx"],
        open_hat: None,
        ..PLAIN
    },
    Style {
        name: "pop",
        bpm: 100,
        note: "ポップの 8 ビート",
        kick: &["X.....X.X.......", "X.....X.X.X.....", "X.......X.....X."],
        snare: &[(38, "....X.......X...")],
        hats: ["x...x...x...x...", "x.x.x.x.x.x.x.x.", "xxxxxxxxxxxxxxxx"],
        open_hat: Some("..............x."),
        ..PLAIN
    },
    Style {
        name: "dnb",
        bpm: 174,
        note: "ドラムンベース: 2 と 4 のスネア・細かいキック",
        kick: &["X.........X.....", "X.X.......X.....", "X.........XX...."],
        snare: &[(38, "....X.......X...")],
        hats: ["x.x.x.x.x.x.x.x.", "xxxxxxxxxxxxxxxx", "xxxxxxxxxxxxxxxx"],
        open_hat: None,
        ..PLAIN
    },
    Style {
        name: "disco",
        bpm: 120,
        note: "4 つ打ち・2 と 4 のスネア・裏のオープンハット",
        kick: &["X...X...X...X..."],
        snare: &[(38, "....X.......X...")],
        hats: ["x.x.x.x.x.x.x.x.", "x.x.x.x.x.x.x.x.", "xxxxxxxxxxxxxxxx"],
        open_hat: Some("..X...X...X...X."),
        ..PLAIN
    },
    Style {
        name: "reggaeton",
        bpm: 95,
        note: "デンボウ: 4 つ打ちと 3-3-2 のスネア",
        kick: &["X...X...X...X..."],
        snare: &[(38, "...X..X....X..X.")],
        hats: ["x.x.x.x.x.x.x.x.", "x.x.x.x.x.x.x.x.", "xxxxxxxxxxxxxxxx"],
        open_hat: None,
        ..PLAIN
    },
    Style {
        name: "halftime",
        bpm: 140,
        note: "ハーフタイム(ダブステップ・フューチャーベース): スネアは 3 拍目",
        kick: &["X.........X.....", "X......X..X.....", "X.........X...x."],
        snare: &[(38, "........X.......")],
        hats: ["x...x...x...x...", "x.x.x.x.x.x.x.x.", "xxxxxxxxxxxxxxxx"],
        open_hat: None,
        ..PLAIN
    },
    Style {
        name: "2step",
        bpm: 130,
        note: "2 ステップ: 2・4 拍目のキックを抜いた 4 つ打ち(スウィングを後から)",
        kick: &["X.........X..X..", "X.......X.X.....", "X.........X....."],
        snare: &[(38, "....X.......X...")],
        hats: ["..x...x...x...x.", "x.x.x.x.x.x.x.x.", "xxxxxxxxxxxxxxxx"],
        open_hat: None,
        ..PLAIN
    },
    Style {
        name: "metal",
        bpm: 160,
        note: "ツーバスの 16 分・ライドの刻み・山でチャイナ。intensity 0.3 以下は半分の速さのブレイクダウン",
        kick: &["XxxxXxxxXxxxXxxx", "X.xxX.xxX.xxX.xx", "XxxxXxxxX.x.XxxX"],
        snare: &[(38, "....X.......X...")],
        hats: ["................", "X.x.X.x.X.x.X.x.", "X.x.X.x.X.x.X.x."],
        hat_pitch: 51,
        perc: &[(52, "X.......X.......", 2)],
        sparse: Some((
            &["X..X..X...X..X..", "X..X..X...XX.X..", "XX.X..X...X..XXX"],
            &[(38, "........X......."), (52, "X...X...X...X...")],
        )),
        ..PLAIN
    },
    Style {
        name: "punk",
        bpm: 180,
        note: "疾走する 2 ビート(ドン・タン・ドド・タン)。intensity 0.3 以下は 8 ビート",
        kick: &["X...X...X...X...", "X..xX...X..xX...", "X...X..xX...X..x"],
        snare: &[(38, "..X...X...X...X.")],
        hats: ["X.x.X.x.X.x.X.x.", "X.x.X.x.X.x.X.x.", "X.X.X.X.X.X.X.X."],
        perc: &[(46, "X...X...X...X...", 2)],
        sparse: Some((
            &["X.......X.X.....", "X.X.....X.X....."],
            &[(38, "....X.......X...")],
        )),
        ..PLAIN
    },
    Style {
        name: "jazz",
        bpm: 140,
        note: "スウィングのライド・2 と 4 のペダルハット・ごく弱い 4 つのキック・合いの手のスネア(跳ねはもう入っている)",
        kick: &["g...g...g...g...", "g...g...g...g.s.", "g...g.h.g...g..."],
        snare: &[(38, "......h.........")],
        hats: ["x...X...x...X...", "x...X.s.x...X.s.", "x...X.s.x.s.X.s."],
        hat_pitch: 51,
        snare_answer: &[(38, "..h.......h...h.")],
        perc: &[(44, "....x.......x...", 0)],
        ..PLAIN
    },
    Style {
        name: "bossanova",
        bpm: 130,
        note: "ボサノバ: 2 小節でひと回りのリムのクラーベ・1 と 3 拍に裏から入るキック・細かいシェイカー",
        kick: &["X.....x.X.....x."],
        snare: &[(37, "x.....x.....x...")],
        hats: ["....g.......g...", "x.x.x.x.x.x.x.x.", "xgxgxgxgxgxgxgxg"],
        snare_answer: &[(37, "....x.....x.....")],
        perc: &[(70, "xgxgxgxgxgxgxgxg", 0)],
        ..PLAIN
    },
    Style {
        name: "afrobeat",
        bpm: 110,
        note: "アフロビート: 食い込むキック・裏のスネアとリム・ベルとシェイカーとコンガの掛け合い(2 小節でひと回り)",
        kick: &["X..X..x...X.x...", "X.....X..X..x...", "X..x..X...X..X.."],
        snare: &[(38, "....x..g......x."), (37, "..x.......x.....")],
        hats: ["x.x.x.x.x.x.x.x.", "x.xxx.xxx.xxx.xx", "xxXxxxXxxxXxxxXx"],
        open_hat: Some("......x........."),
        snare_answer: &[(38, "....x.....g.x..."), (37, "..x...x.......x.")],
        perc: &[
            (82, "xgxgxgxgxgxgxgxg", 0),
            (56, "x..x..x...x.x...", 1),
            (64, "......x...x.....", 2),
            (63, "............x.xx", 2),
        ],
        ..PLAIN
    },
    Style {
        name: "industrial",
        bpm: 125,
        note: "重い 4 つ打ちとつんのめるアクセント・裏の金属の打撃(drum の kit は industrial)",
        kick: &["X...X...X...X...", "X...X..xX...X.x.", "X..xX...X.x.X..x"],
        snare: &[(38, "....X.......X...")],
        hats: ["..x...x...x...x.", "x.x.x.x.x.x.x.x.", "XxxxXxxxXxxxXxxx"],
        perc: &[
            (56, "..x...x...x...x.", 0),
            (64, "...x..x....x..x.", 1),
            (37, "......X..x....Xx", 2),
            (52, "..........X.....", 2),
        ],
        ..PLAIN
    },
];

pub fn style(name: &str) -> Option<&'static Style> {
    STYLES
        .iter()
        .find(|s| s.name.eq_ignore_ascii_case(name.trim()))
}

/// フィルの種類
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fill {
    None,
    /// 3・4 拍目にスネアの 16 分(だんだん強く)
    Snare,
    /// 3・4 拍目にタムを高い方から
    Toms,
}

/// 4/4 以外の小節の組み立て方
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OddMeter {
    /// 分母 8 以上は Group、4 以下は Cut
    Auto,
    /// まとまり(7/8 の 2+2+3 など)の頭にキックとスネアを交互。ハットはまとまりごとに刻み直す
    Group,
    /// 4/4 の型を 16 分の格子のまま切るか延ばす(7/8 = 4/4 から最後の 8 分を抜く)
    Cut,
    /// 1 小節を 16 等分して 4/4 の型を当てる(以前の動き。16 分の格子から外れる)
    Stretch,
}

impl OddMeter {
    pub fn parse(s: &str) -> Option<OddMeter> {
        Some(match s.trim().to_lowercase().as_str() {
            "auto" => OddMeter::Auto,
            "group" => OddMeter::Group,
            "cut" => OddMeter::Cut,
            "stretch" => OddMeter::Stretch,
            _ => return None,
        })
    }
}

/// 置き方
#[derive(Clone, Debug)]
pub struct Options {
    /// 音の多さ 0〜1(ハットの細かさ・オープンハット)
    pub intensity: f64,
    /// 小節ごとの変化の度合い 0〜1(キックの型を入れ替える割合)
    pub variation: f64,
    pub fill: Fill,
    /// 何小節ごとにフィルを入れるか(0 で入れない)
    pub fill_every: u32,
    /// 最初の小節の頭と、フィルの次の小節の頭にクラッシュ
    pub crash: bool,
    /// 最後の何小節をスネアのロールのビルドにするか(0 で無し)
    pub build_bars: u32,
    /// 最後の何拍(4 分)を無音にするか(ドロップ直前の無音)
    pub gap_beats: u32,
    pub seed: u64,
    pub odd_meter: OddMeter,
}

/// ドラムのノート 1 つ(クリップの頭から)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hit {
    pub pos: u64,
    pub dur: u64,
    pub pitch: u8,
    pub vel: u8,
}

/// 同じ seed から同じ列を作る小さな乱数
struct Rng(u64);
impl Rng {
    fn unit(&mut self) -> f64 {
        let mut x = self.0.max(1);
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        (x.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// 跳ねた裏の遅れ(ステップ)。8 分の裏(拍の頭から 2 ステップ)を、3 連の 3 つ目まで遅らせる
const SWING: f64 = 2.0 / 3.0;

/// 跳ねる型のフィルで、`k` 番目のステップ(拍の頭から数えて `k % 4`)を鳴らす位置。鳴らさないなら None
fn swung_step(k: usize) -> Option<f64> {
    match k % 4 {
        0 => Some(k as f64),
        2 => Some(k as f64 + SWING),
        _ => None,
    }
}

/// 1 小節の型の文字列をノートにする(`from`〜`to` のステップだけ)
fn line(
    out: &mut Vec<Hit>,
    pat: &str,
    pitch: u8,
    bar: u64,
    len: u64,
    range: std::ops::Range<usize>,
) {
    let chars: Vec<char> = pat.chars().collect();
    let n = chars.len().max(1) as u64;
    let at = |k: f64| bar + (k * len as f64 / n as f64).round() as u64;
    for (k, &c) in chars.iter().enumerate() {
        if !range.contains(&k) {
            continue;
        }
        let k = k as f64;
        let mut push = |pos: u64, vel: u8| {
            out.push(Hit {
                pos,
                dur: (len / n / 2).max(30),
                pitch,
                vel,
            })
        };
        match c {
            'X' => push(at(k), 112),
            'x' => push(at(k), 88),
            'g' => push(at(k), 34),
            's' => push(at(k + SWING), 72),
            'h' => push(at(k + SWING), 38),
            'r' => {
                push(at(k), 76);
                push(at(k + 0.5), 62);
            }
            't' => {
                push(at(k), 76);
                push(at(k + 1.0 / 3.0), 64);
                push(at(k + 2.0 / 3.0), 70);
            }
            _ => {}
        }
    }
}

/// `bars`(クリップの頭からの (小節の頭, 小節の長さ))に、型を置く。`meters` は小節ごとの拍子(同じ順。
/// 足りない・4/4 の小節は 4/4 の型のまま)
pub fn render(
    style: &Style,
    bars: &[(u64, u64)],
    meters: &[crate::meter::BarMeter],
    opts: &Options,
) -> Vec<Hit> {
    let mut rng = Rng(opts.seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xD5A1);
    let level = if opts.intensity < 0.34 {
        0
    } else if opts.intensity < 0.67 {
        1
    } else {
        2
    };
    let n = bars.len();
    let build_from = n.saturating_sub(opts.build_bars as usize);
    let mut out = Vec::new();
    for (i, &(bar, len)) in bars.iter().enumerate() {
        let in_build = opts.build_bars > 0 && i >= build_from;
        // フィル: fill_every 小節ごとの最後の小節の後半(ビルドの小節には入れない)
        let fill_here = opts.fill != Fill::None
            && opts.fill_every > 0
            && (i + 1) % opts.fill_every as usize == 0
            && !in_build;
        let body = if fill_here { 0..8 } else { 0..16 };
        // キック: 小節ごとに変化(最初の小節と区切りの次は基本の型)
        let kicks = style.kicks(level);
        let kick = if i > 0 && kicks.len() > 1 && rng.unit() < opts.variation {
            kicks[1 + (rng.unit() * (kicks.len() - 1) as f64) as usize % (kicks.len() - 1)]
        } else {
            kicks[0]
        };
        let snares = style.snares(level, i);
        // ライドで刻む型には、変化のオープンハットを入れない
        let opens = opts.variation > 0.0 && i % 2 == 1 && !fill_here && style.hat_pitch == 42;
        // 4/4 以外の小節
        let odd = meters
            .get(i)
            .filter(|m| !m.is_common() && opts.odd_meter != OddMeter::Stretch);
        if let Some(m) = odd {
            let extra_open = opens && rng.unit() < opts.variation * 0.5;
            odd_bar(
                &mut out, style, kick, snares, level, bar, m, opts, fill_here, in_build, extra_open,
            );
            continue;
        }
        line(
            &mut out,
            kick,
            36,
            bar,
            len,
            if fill_here { 0..12 } else { 0..16 },
        );
        if in_build {
            continue;
        }
        for &(pitch, pat) in snares {
            line(&mut out, pat, pitch, bar, len, body.clone());
        }
        line(
            &mut out,
            style.hats[level],
            style.hat_pitch,
            bar,
            len,
            body.clone(),
        );
        for &(pitch, pat, from) in style.perc {
            if level >= from {
                line(&mut out, pat, pitch, bar, len, body.clone());
            }
        }
        if level >= 1 {
            if let Some(oh) = style.open_hat {
                line(&mut out, oh, 46, bar, len, body.clone());
            }
        }
        // 変化: 奇数小節の最後の裏にオープンハット(ハットがある型だけ)
        if opens && rng.unit() < opts.variation * 0.5 {
            line(&mut out, "..............x.", 46, bar, len, 0..16);
        }
        if fill_here {
            let at = |k: u64| -> Option<u64> {
                if style.swung() {
                    return swung_step(k as usize)
                        .map(|k| bar + (k * len as f64 / 16.0).round() as u64);
                }
                Some(bar + k * len / 16)
            };
            match opts.fill {
                Fill::Snare => {
                    for (j, k) in (8..16).enumerate() {
                        if k == 9 || k == 11 {
                            continue;
                        }
                        let Some(pos) = at(k) else {
                            continue;
                        };
                        out.push(Hit {
                            pos,
                            dur: len / 32,
                            pitch: 38,
                            vel: (70 + j * 6).min(120) as u8,
                        });
                    }
                }
                Fill::Toms => {
                    for (j, (k, pitch)) in [
                        (8, 50),
                        (9, 50),
                        (10, 47),
                        (11, 47),
                        (12, 45),
                        (13, 45),
                        (14, 43),
                        (15, 43),
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        let Some(pos) = at(k) else {
                            continue;
                        };
                        out.push(Hit {
                            pos,
                            dur: len / 32,
                            pitch,
                            vel: (80 + j * 5).min(120) as u8,
                        });
                    }
                }
                Fill::None => {}
            }
        }
    }
    // ビルド: スネアのロール
    if opts.build_bars > 0 {
        out.extend(snare_roll(&bars[build_from..]));
    }
    // クラッシュ: 最初と、フィルの次の小節の頭
    if opts.crash {
        for (i, &(bar, len)) in bars.iter().enumerate() {
            let after_fill = i > 0
                && opts.fill != Fill::None
                && opts.fill_every > 0
                && i % opts.fill_every as usize == 0;
            // ビルドの小節には置かない(build_from はビルドが無ければ小節の数)
            if (i == 0 || after_fill) && i < build_from {
                out.push(Hit {
                    pos: bar,
                    dur: len / 2,
                    pitch: 49,
                    vel: 100,
                });
            }
        }
    }
    // ドロップ直前の無音
    if opts.gap_beats > 0 {
        if let Some(&(last, len)) = bars.last() {
            let end = last + len;
            // 4 分の数(4/4 なら len / 4 と同じ)
            let _ = len;
            let cut = end.saturating_sub(opts.gap_beats as u64 * crate::time::PPQ);
            out.retain(|h| h.pos < cut);
            for h in &mut out {
                if h.pos + h.dur > cut {
                    h.dur = cut - h.pos;
                }
            }
        }
    }
    out.sort_by_key(|h| (h.pos, h.pitch));
    out.dedup_by(|a, b| a.pos == b.pos && a.pitch == b.pitch);
    out
}

/// 16 分の格子で型を置く(`chars` は小節の頭からのステップ。`range` のステップだけ)
fn line_steps(
    out: &mut Vec<Hit>,
    chars: &[char],
    pitch: u8,
    bar: u64,
    range: std::ops::Range<usize>,
) {
    let step = crate::meter::STEP as f64;
    let at = |k: f64| bar + (k * step).round() as u64;
    for (k, &c) in chars.iter().enumerate() {
        if !range.contains(&k) {
            continue;
        }
        let k = k as f64;
        let mut push = |pos: u64, vel: u8| {
            out.push(Hit {
                pos,
                dur: crate::meter::STEP / 2,
                pitch,
                vel,
            })
        };
        match c {
            'X' => push(at(k), 112),
            'x' => push(at(k), 88),
            'g' => push(at(k), 34),
            's' => push(at(k + SWING), 72),
            'h' => push(at(k + SWING), 38),
            'r' => {
                push(at(k), 76);
                push(at(k + 0.5), 62);
            }
            't' => {
                push(at(k), 76);
                push(at(k + 1.0 / 3.0), 64);
                push(at(k + 2.0 / 3.0), 70);
            }
            _ => {}
        }
    }
}

/// 4 つ打ち(キックの基本の型が 4 分ごと)か
fn four_on_floor(kick: &str) -> bool {
    let k: Vec<char> = kick.chars().collect();
    [0, 4, 8, 12]
        .iter()
        .all(|&i| k.get(i).is_some_and(|c| *c != '.'))
}

/// 4/4 以外の小節 1 つ
#[allow(clippy::too_many_arguments)]
fn odd_bar(
    out: &mut Vec<Hit>,
    style: &Style,
    kick: &str,
    snares: Lines,
    level: usize,
    bar: u64,
    m: &crate::meter::BarMeter,
    opts: &Options,
    fill_here: bool,
    in_build: bool,
    extra_open: bool,
) {
    let steps = m.steps() as usize;
    let step = crate::meter::STEP;
    let mode = match opts.odd_meter {
        OddMeter::Auto if m.den <= 4 => OddMeter::Cut,
        OddMeter::Auto => OddMeter::Group,
        other => other,
    };
    // まとまり(ステップ)
    let groups: Vec<(usize, usize)> = m
        .groups()
        .iter()
        .map(|&(s, l)| ((s / step) as usize, (l.div_ceil(step)) as usize))
        .collect();
    // フィルは最後のまとまり(1 拍に満たなければ最後の 4 ステップ)から。分母 4 以下は後半の 2 拍
    let fill_start = if mode == OddMeter::Cut {
        steps.saturating_sub(8.min(steps / 2))
    } else {
        match groups.last() {
            Some(&(h, l)) if l >= 4 => h,
            _ => steps.saturating_sub(4),
        }
    };
    let body = if fill_here { 0..fill_start } else { 0..steps };
    let kick_end = if fill_here {
        fill_start + (steps - fill_start) / 2
    } else {
        steps
    };
    let tile = |pat: &str| -> Vec<char> {
        let c: Vec<char> = pat.chars().collect();
        (0..steps).map(|k| c[k % c.len().max(1)]).collect()
    };
    match mode {
        OddMeter::Cut | OddMeter::Stretch | OddMeter::Auto => {
            line_steps(out, &tile(kick), 36, bar, 0..kick_end);
            if !in_build {
                for &(pitch, pat) in snares {
                    line_steps(out, &tile(pat), pitch, bar, body.clone());
                }
                line_steps(
                    out,
                    &tile(style.hats[level]),
                    style.hat_pitch,
                    bar,
                    body.clone(),
                );
                if level >= 1 {
                    if let Some(oh) = style.open_hat {
                        line_steps(out, &tile(oh), 46, bar, body.clone());
                    }
                }
            }
        }
        OddMeter::Group => {
            // キック: 偶数番目のまとまりの頭(4 つ打ちの型はすべての頭と、長いまとまりの 4 分ごと)
            let base = style.kicks(level)[0];
            let floor = four_on_floor(base);
            // 頭の強さは型の頭にそろえる(ごく弱く踏むジャズは弱いまま)
            let head = base.chars().next().unwrap_or('X');
            let mut k = vec!['.'; steps];
            for (gi, &(h, l)) in groups.iter().enumerate() {
                if floor {
                    let mut t = h;
                    while t < h + l && t < steps {
                        k[t] = head;
                        t += 4;
                    }
                } else if gi % 2 == 0 {
                    k[h] = head;
                }
            }
            // 変化の型のときは、最後の長いまとまりの最後の 8 分にもキック
            if kick != base && !floor {
                if let Some(&(h, l)) = groups.iter().rev().find(|g| g.1 >= 6) {
                    if h + l >= 2 && k[h + l - 2] == '.' {
                        k[h + l - 2] = 'x';
                    }
                }
            }
            line_steps(out, &k, 36, bar, 0..kick_end);
            if !in_build {
                // スネア: 奇数番目のまとまりの頭(ハーフタイムの型は小節の半ばに近い頭に 1 つ)
                for &(pitch, pat) in snares {
                    let hits = pat.chars().filter(|c| *c == 'X' || *c == 'x').count();
                    let strong = match (pat.contains('X'), hits) {
                        (true, _) => 'X',
                        // ゴーストだけの線(ジャズの合いの手)は弱いまま
                        (_, 0) => 'g',
                        _ => 'x',
                    };
                    let mut sn = vec!['.'; steps];
                    if hits == 1 && groups.len() > 1 {
                        if let Some(&(h, _)) = groups
                            .iter()
                            .skip(1)
                            .min_by_key(|g| (g.0 as i64 - steps as i64 / 2).abs())
                        {
                            sn[h] = strong;
                        }
                    } else {
                        for (gi, &(h, _)) in groups.iter().enumerate() {
                            if gi % 2 == 1 {
                                sn[h] = strong;
                            }
                        }
                    }
                    line_steps(out, &sn, pitch, bar, body.clone());
                }
                // ハット: 4/4 の型の 1 拍ぶんを、まとまりごとに頭から刻み直す(頭は強く)
                let regroup = |pat: &str, accent: bool| -> Vec<char> {
                    let cell: Vec<char> = pat.chars().take(4).collect();
                    let mut v = vec!['.'; steps];
                    for &(h, l) in &groups {
                        for j in 0..l {
                            if h + j < steps {
                                v[h + j] = cell[j % cell.len().max(1)];
                            }
                        }
                        if accent && h < steps && v[h] == 'x' {
                            v[h] = 'X';
                        }
                    }
                    v
                };
                line_steps(
                    out,
                    &regroup(style.hats[level], true),
                    style.hat_pitch,
                    bar,
                    body.clone(),
                );
                if level >= 1 {
                    if let Some(oh) = style.open_hat {
                        line_steps(out, &regroup(oh, false), 46, bar, body.clone());
                    }
                }
            }
        }
    }
    if in_build {
        return;
    }
    // 足しの線は、4/4 の型を 16 分の格子のまま切るか延ばす
    for &(pitch, pat, from) in style.perc {
        if level >= from {
            line_steps(out, &tile(pat), pitch, bar, body.clone());
        }
    }
    if extra_open && steps >= 2 {
        let mut v = vec!['.'; steps];
        v[steps - 2] = 'x';
        line_steps(out, &v, 46, bar, 0..steps);
    }
    if fill_here {
        let n = steps - fill_start;
        for j in 0..n {
            let mut pos = bar + (fill_start + j) as u64 * step;
            if style.swung() {
                match swung_step(j) {
                    Some(k) => pos = bar + ((fill_start as f64 + k) * step as f64).round() as u64,
                    None => continue,
                }
            }
            match opts.fill {
                Fill::Snare => {
                    if j == 1 || j == 3 {
                        continue;
                    }
                    out.push(Hit {
                        pos,
                        dur: step / 2,
                        pitch: 38,
                        vel: (70 + j * 6).min(120) as u8,
                    });
                }
                Fill::Toms => {
                    const TOMS: [u8; 4] = [50, 47, 45, 43];
                    out.push(Hit {
                        pos,
                        dur: step / 2,
                        pitch: TOMS[(j * 4 / n.max(1)).min(3)],
                        vel: (80 + j * 5).min(120) as u8,
                    });
                }
                Fill::None => {}
            }
        }
    }
}

/// スネアのロール(ビルド・区間のつなぎ)。小節ごとに細かく(最後の 4 小節が 4 分 → 8 分 → 16 分 → 32 分)、
/// だんだん強く。`bars` はロールにする小節(クリップの頭から)
pub fn snare_roll(bars: &[(u64, u64)]) -> Vec<Hit> {
    let n = bars.len();
    let divs = [4u64, 8, 16, 32];
    let mut out = Vec::new();
    for (i, &(bar, len)) in bars.iter().enumerate() {
        // 最後の小節が 32 分になるように、後ろからそろえる
        let div = divs[(divs.len() + i).saturating_sub(n).min(3)];
        // 音価(4 分・8 分・16 分・32 分)で刻む。7/8 などの小節でも格子から外れない
        let note = (crate::time::PPQ * 4 / div).max(1);
        let count = len.div_ceil(note);
        for k in 0..count {
            let progress = i as f64 + k as f64 / count as f64;
            let vel = 50.0 + 70.0 * progress / n.max(1) as f64;
            out.push(Hit {
                pos: bar + k * note,
                dur: (note / 2).max(20).min(len - k * note),
                pitch: 38,
                vel: vel.round().clamp(1.0, 127.0) as u8,
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const BAR: u64 = 3840;

    fn bars(n: u64) -> Vec<(u64, u64)> {
        (0..n).map(|b| (b * BAR, BAR)).collect()
    }

    fn opts() -> Options {
        Options {
            intensity: 0.6,
            variation: 0.0,
            fill: Fill::Snare,
            fill_every: 4,
            crash: true,
            build_bars: 0,
            gap_beats: 0,
            seed: 1,
            odd_meter: OddMeter::Auto,
        }
    }

    fn at(h: &[Hit], pitch: u8) -> Vec<u64> {
        h.iter()
            .filter(|x| x.pitch == pitch)
            .map(|x| x.pos)
            .collect()
    }

    #[test]
    fn every_style_parses_and_has_16_steps() {
        for s in STYLES {
            let sparse = s.sparse.map_or((&[][..], &[][..]), |(k, l)| (k, l));
            let lines = [s.snare, s.snare_answer, sparse.1].concat();
            let pats = (s.kick.iter().chain(sparse.0).chain(&s.hats))
                .chain(&s.open_hat)
                .copied()
                .chain(lines.iter().map(|l| l.1))
                .chain(s.perc.iter().map(|l| l.1));
            for p in pats {
                assert_eq!(p.chars().count(), 16, "{} {p}", s.name);
                assert!(p.chars().all(|c| "Xxgrtsh.".contains(c)), "{} {p}", s.name);
            }
            assert!(s.perc.iter().all(|p| p.2 <= 2));
        }
        assert!(style("House").is_some());
        assert!(style("polka").is_none());
    }

    #[test]
    fn house_four_on_the_floor_with_fills_and_crashes() {
        let h = render(style("house").unwrap(), &bars(4), &[], &opts());
        // 4 つ打ち(4 小節目の後半はフィルなのでキックは 3 拍目まで)
        let kicks = at(&h, 36);
        assert_eq!(kicks.len(), 4 + 4 + 4 + 3);
        // クラップは 2・4 拍(フィルの小節は 2 拍目だけ)
        assert_eq!(at(&h, 39).len(), 2 + 2 + 2 + 1);
        // 4 小節目の後半にスネアのフィル
        assert!(at(&h, 38).iter().all(|p| *p >= 3 * BAR + BAR / 2));
        assert!(at(&h, 38).len() >= 5);
        // クラッシュは最初だけ(4 小節で次が無い)
        assert_eq!(at(&h, 49), vec![0]);
        // 同じ入力なら同じ結果
        assert_eq!(h, render(style("house").unwrap(), &bars(4), &[], &opts()));
    }

    #[test]
    fn intensity_variation_and_rolls() {
        // 音の多さで、ハットが 8 分 → 16 分
        let mut o = opts();
        o.fill = Fill::None;
        o.intensity = 0.5;
        let mid = at(&render(style("rock").unwrap(), &bars(1), &[], &o), 42).len();
        o.intensity = 0.9;
        let high = at(&render(style("rock").unwrap(), &bars(1), &[], &o), 42).len();
        assert!(high > mid, "{mid} {high}");
        // 変化: キックの型が小節で変わる
        o.variation = 1.0;
        let h = render(style("rock").unwrap(), &bars(8), &[], &o);
        let per_bar: Vec<Vec<u64>> = (0..8)
            .map(|b| {
                at(&h, 36)
                    .into_iter()
                    .filter(|p| p / BAR == b)
                    .map(|p| p % BAR)
                    .collect()
            })
            .collect();
        assert!(
            per_bar.iter().skip(1).any(|k| *k != per_bar[0]),
            "{per_bar:?}"
        );
        // トラップのハットのロール(3 連の 32 分)
        o.intensity = 0.9;
        let t = render(style("trap").unwrap(), &bars(1), &[], &o);
        let hats = at(&t, 42);
        assert!(hats.windows(2).any(|w| w[1] - w[0] < 100), "{hats:?}");
    }

    /// 1 小節目(0 から)の、音程 `pitch` のステップ(16 分。跳ねた裏は小数)
    fn steps(h: &[Hit], pitch: u8, bar: u64) -> Vec<f64> {
        at(h, pitch)
            .into_iter()
            .filter(|p| p / BAR == bar)
            .map(|p| ((p % BAR) as f64 / 240.0 * 100.0).round() / 100.0)
            .collect()
    }

    fn groove(name: &str, intensity: f64) -> Vec<Hit> {
        let o = Options {
            intensity,
            fill: Fill::None,
            crash: false,
            ..opts()
        };
        render(style(name).unwrap(), &bars(2), &[], &o)
    }

    #[test]
    fn metal_and_punk_run_and_break_down() {
        let h = groove("metal", 0.9);
        // ツーバスの 16 分と、ライドの 8 分・チャイナ
        assert_eq!(steps(&h, 36, 0).len(), 16);
        assert_eq!(steps(&h, 51, 0).len(), 8);
        assert_eq!(steps(&h, 38, 0), vec![4.0, 12.0]);
        assert!(!at(&h, 52).is_empty() && at(&h, 42).is_empty());
        // 静かな段階は、半分の速さのブレイクダウン(スネアは 3 拍目だけ、チャイナの 4 分)
        let h = groove("metal", 0.2);
        assert_eq!(steps(&h, 38, 0), vec![8.0]);
        assert_eq!(steps(&h, 52, 0), vec![0.0, 4.0, 8.0, 12.0]);
        assert!(steps(&h, 36, 0).len() < 8 && at(&h, 51).is_empty());
        // パンク: キックとスネアが 8 分で交互、ハットは 8 分
        let h = groove("punk", 0.6);
        assert_eq!(steps(&h, 36, 0), vec![0.0, 4.0, 8.0, 12.0]);
        assert_eq!(steps(&h, 38, 0), vec![2.0, 6.0, 10.0, 14.0]);
        assert_eq!(steps(&h, 42, 0).len(), 8);
        assert_eq!(steps(&groove("punk", 0.2), 38, 0), vec![4.0, 12.0]);
    }

    #[test]
    fn jazz_swings_softly() {
        let h = groove("jazz", 0.6);
        // チン・チキ・チン: 2・4 拍の裏は 3 連の 3 つ目
        assert_eq!(steps(&h, 51, 0), vec![0.0, 4.0, 6.67, 8.0, 12.0, 14.67]);
        assert_eq!(steps(&h, 44, 0), vec![4.0, 12.0]);
        // キックは 4 つともごく弱く、スネアは合いの手のゴースト(2 小節で違う)
        assert_eq!(steps(&h, 36, 0), vec![0.0, 4.0, 8.0, 12.0]);
        let soft = |p| h.iter().filter(|x| x.pitch == p).all(|x| x.vel < 50);
        assert!(soft(36) && soft(38));
        assert_ne!(steps(&h, 38, 0), steps(&h, 38, 1));
        assert!(style("jazz").unwrap().swung() && !style("rock").unwrap().swung());
        // 変化を付けても、ライドの刻みに変化のオープンハットは入らない。フィルも跳ねる
        let o = Options {
            variation: 1.0,
            crash: false,
            ..opts()
        };
        for fill in [Fill::Snare, Fill::Toms] {
            let o = Options { fill, ..o };
            let h = render(style("jazz").unwrap(), &bars(4), &[], &o);
            assert!(at(&h, 46).is_empty());
            assert!(h.iter().all(|x| {
                let beat = x.pos % 960;
                beat == 0 || beat == 640
            }));
            let filled = h.iter().filter(|x| x.pos >= 3 * BAR + BAR / 2);
            assert!(filled.filter(|x| x.vel > 60).count() >= 4);
        }
        // 7/8 でも、頭は弱く踏む
        let (b, m) = meters(7, 8, None, 2);
        let o = Options {
            fill: Fill::None,
            ..o
        };
        let h = render(style("jazz").unwrap(), &b, &m, &o);
        assert!(h.iter().filter(|x| x.pitch == 36).all(|x| x.vel < 80));
    }

    #[test]
    fn latin_african_and_industrial_grooves() {
        // ボサノバ: 2 小節のクラーベ(3-2)、1 拍目・3 拍目とその手前の 8 分のキック、シェイカーの 16 分
        let h = groove("bossanova", 0.6);
        assert_eq!(steps(&h, 37, 0), vec![0.0, 6.0, 12.0]);
        assert_eq!(steps(&h, 37, 1), vec![4.0, 10.0]);
        assert_eq!(steps(&h, 36, 0), vec![0.0, 6.0, 8.0, 14.0]);
        assert_eq!(steps(&h, 70, 0).len(), 16);
        assert!(at(&h, 38).is_empty());
        // アフロビート: 頭以外に食い込むキック、裏のリム、ベルとシェイカー。上げるとコンガが加わる
        let h = groove("afrobeat", 0.6);
        assert!(steps(&h, 36, 0).iter().filter(|s| *s % 4.0 != 0.0).count() >= 3);
        assert!(steps(&h, 37, 0).iter().all(|s| s % 4.0 == 2.0));
        assert!(!at(&h, 56).is_empty() && !at(&h, 82).is_empty() && at(&h, 64).is_empty());
        assert!(!at(&groove("afrobeat", 0.9), 64).is_empty());
        // インダストリアル: 4 つ打ちと裏の金属(どの段階でも)、上げると鉄の打撃が増える
        for i in [0.2, 0.6, 0.9] {
            let h = groove("industrial", i);
            assert_eq!(steps(&h, 36, 0), vec![0.0, 4.0, 8.0, 12.0]);
            assert_eq!(steps(&h, 56, 0), vec![2.0, 6.0, 10.0, 14.0]);
        }
        assert!(groove("industrial", 0.9).len() > groove("industrial", 0.6).len() + 10);
    }

    /// どの型も、どの拍子・段階でも小節をはみ出さず、同じ位置に同じ音が重ならない
    #[test]
    fn every_style_fits_every_meter() {
        for s in STYLES {
            for (num, den) in [(4, 4), (3, 4), (5, 4), (6, 8), (7, 8)] {
                let (b, m) = meters(num, den, None, 8);
                let end = b.last().map_or(0, |(s, l)| s + l);
                for intensity in [0.1, 0.5, 1.0] {
                    let o = Options {
                        intensity,
                        variation: 0.7,
                        ..opts()
                    };
                    let h = render(s, &b, &m, &o);
                    assert!(!h.is_empty() && h.iter().all(|x| x.pos < end && x.vel > 0));
                    assert!(!at(&h, 36).is_empty(), "{} {num}/{den}", s.name);
                    let mut keys: Vec<_> = h.iter().map(|x| (x.pos, x.pitch)).collect();
                    keys.dedup();
                    assert_eq!(keys.len(), h.len(), "{} {num}/{den}", s.name);
                }
            }
        }
    }

    #[test]
    fn build_roll_and_gap_before_the_drop() {
        let mut o = opts();
        o.build_bars = 4;
        o.gap_beats = 1;
        o.fill = Fill::None;
        let h = render(style("house").unwrap(), &bars(4), &[], &o);
        // ロール: 1 小節目は 4 分、4 小節目は 32 分(最後の 1 拍は無音)
        let snares = at(&h, 38);
        assert_eq!(snares.iter().filter(|p| **p < BAR).count(), 4);
        assert!(snares.iter().filter(|p| **p >= 3 * BAR).count() >= 24);
        // だんだん強く
        let v: Vec<u8> = h.iter().filter(|x| x.pitch == 38).map(|x| x.vel).collect();
        assert!(v.last().unwrap() > v.first().unwrap());
        // 最後の 1 拍は何も鳴らない
        assert!(h.iter().all(|x| x.pos < 4 * BAR - BAR / 4));
        // タムのフィル
        let mut o = opts();
        o.fill = Fill::Toms;
        let h = render(style("rock").unwrap(), &bars(4), &[], &o);
        assert_eq!(at(&h, 50).len(), 2);
        assert_eq!(at(&h, 43).len(), 2);
    }

    fn meters(
        num: u8,
        den: u8,
        grouping: Option<Vec<u8>>,
        n: u64,
    ) -> (Vec<(u64, u64)>, Vec<crate::meter::BarMeter>) {
        let sig = crate::time::TimeSigEvent {
            tick: crate::time::Tick(0),
            num,
            den,
            grouping,
        };
        let len = 3840 * num as u64 / den as u64;
        let bars: Vec<(u64, u64)> = (0..n).map(|b| (b * len, len)).collect();
        let ms = bars
            .iter()
            .map(|&(s, l)| crate::meter::BarMeter::from_sig(&sig, s, l))
            .collect();
        (bars, ms)
    }

    #[test]
    fn odd_meters_follow_the_groups() {
        let mut o = opts();
        o.fill = Fill::None;
        o.crash = false;
        // 7/8 (2+2+3): キックは 1・3 番目のまとまりの頭、スネアは 2 番目の頭、ハットは 8 分
        let (b, m) = meters(7, 8, None, 1);
        let h = render(style("rock").unwrap(), &b, &m, &o);
        assert_eq!(at(&h, 36), vec![0, 1920]);
        assert_eq!(at(&h, 38), vec![960]);
        assert_eq!(at(&h, 42), vec![0, 480, 960, 1440, 1920, 2400, 2880]);
        assert!(h.iter().all(|x| x.pos < 3360 && x.pos % 240 == 0), "{h:?}");
        // 3+2+2 にすると頭の位置が変わる
        let (b, m) = meters(7, 8, Some(vec![3, 2, 2]), 1);
        let h = render(style("rock").unwrap(), &b, &m, &o);
        assert_eq!(at(&h, 36), vec![0, 2400]);
        assert_eq!(at(&h, 38), vec![1440]);
        // 4 つ打ちは全部の頭
        let (b, m) = meters(7, 8, None, 1);
        let h = render(style("house").unwrap(), &b, &m, &o);
        assert_eq!(at(&h, 36), vec![0, 960, 1920, 2880]);
        // ハーフタイムのスネアは小節の半ばに近い頭に 1 つ
        let h = render(style("trap").unwrap(), &b, &m, &o);
        assert_eq!(at(&h, 38), vec![1920]);
        // 6/8 は 3+3: キック 1 拍目、スネア 4 つ目の 8 分
        let (b, m) = meters(6, 8, None, 1);
        let h = render(style("rock").unwrap(), &b, &m, &o);
        assert_eq!(at(&h, 36), vec![0]);
        assert_eq!(at(&h, 38), vec![1440]);
        // 3/4 は 4/4 の型を切る
        let (b, m) = meters(3, 4, None, 1);
        let h = render(style("rock").unwrap(), &b, &m, &o);
        assert_eq!(at(&h, 36), vec![0, 1920, 2400]);
        assert_eq!(at(&h, 38), vec![960]);
        // stretch は以前の動き(16 等分)
        o.odd_meter = OddMeter::Stretch;
        let (b, m) = meters(7, 8, None, 1);
        let h = render(style("rock").unwrap(), &b, &m, &o);
        assert!(h.iter().any(|x| x.pos % 240 != 0));
    }

    #[test]
    fn odd_meter_fills_rolls_and_common_bars() {
        let o = opts();
        // 7/8 の 4 小節目: 最後のまとまり(3)からフィル
        let (b, m) = meters(7, 8, None, 4);
        let h = render(style("rock").unwrap(), &b, &m, &o);
        let fill: Vec<u64> = at(&h, 38).into_iter().filter(|p| *p >= 3 * 3360).collect();
        assert!(fill.iter().any(|p| *p >= 3 * 3360 + 1920), "{fill:?}");
        assert!(fill.iter().all(|p| *p < 4 * 3360));
        // ロールは音価で刻む(7/8 の 32 分 = 28 個)
        let r = snare_roll(&b[3..]);
        assert_eq!(r.len(), 28);
        assert!(r.iter().all(|x| x.pos % 120 == 0));
        // 4/4 の小節は拍子を渡しても同じ
        let common: Vec<crate::meter::BarMeter> = bars(4)
            .iter()
            .map(|&(s, _)| crate::meter::BarMeter::common(s))
            .collect();
        assert_eq!(
            render(style("funk").unwrap(), &bars(4), &common, &o),
            render(style("funk").unwrap(), &bars(4), &[], &o)
        );
        assert_eq!(OddMeter::parse("group"), Some(OddMeter::Group));
        assert_eq!(OddMeter::parse("x"), None);
    }
}
