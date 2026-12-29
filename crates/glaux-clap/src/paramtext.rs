//! つまみの値と、プラグインの画面に出る表示(`200 Hz`・`Comb+` など)の行き来。
//!
//! CLAP・VST3 のどちらでも同じ計算を使う。プラグインへの問い合わせは「値 → 表示」の関数 `text_of` と、
//! プラグイン自身の「表示 → 値」の答え `native` だけで、ここはプラグインを知らない。
//!
//! 表示 → 値のプラグインの答えは、そのままは信じない。読めない文字を 0 と答えて成功を返すものや、
//! `200 Hz` を 200 と読んで範囲の端に丸めるものがある(JUCE の既定)ので、答えを表示に戻して確かめる。

use crate::ParamInfo;

/// 選択肢を一覧にする段数の上限(超えるものは目盛りで見せる)
const MAX_CHOICE_STEPS: u32 = 32;
/// 表示から値を探すとき、全部の段を見る段数の上限
const MAX_WALK_STEPS: u32 = 64;
/// 連続のつまみで、表示が一方向に変わるかを確かめる区切りの数
const PROBES: u32 = 8;
/// 二分探索の回数の上限
const MAX_BISECT: usize = 20;

type TextOf<'a> = &'a mut dyn FnMut(f64) -> Option<String>;

impl ParamInfo {
    /// 離散のつまみなら段数(値は `段数 + 1` 個)
    pub fn steps(&self) -> Option<u32> {
        (self.stepped && self.step_count > 0).then_some(self.step_count)
    }

    /// 選択肢を一覧にできるつまみか(段の少ない離散のつまみ)
    pub fn has_choices(&self) -> bool {
        self.steps().is_some_and(|n| n <= MAX_CHOICE_STEPS)
    }

    /// 離散のつまみ(32 段まで)の選択肢(値, 表示)。`text_of` は値の表示を答える関数
    pub fn choices_with(
        &self,
        mut text_of: impl FnMut(f64) -> Option<String>,
    ) -> Vec<(f64, String)> {
        choices(self, &mut text_of)
    }

    /// 連続・段の多いつまみの目盛り(値, 表示)
    pub fn scale_with(&self, mut text_of: impl FnMut(f64) -> Option<String>) -> Vec<(f64, String)> {
        scale(self, &mut text_of)
    }

    /// 表示から値を求める。`native` はプラグイン自身の答え(無ければ None)
    pub fn value_of_text(
        &self,
        text: &str,
        native: Option<f64>,
        mut text_of: impl FnMut(f64) -> Option<String>,
    ) -> Option<f64> {
        text_to_value(self, text, native, &mut text_of)
    }

    /// 範囲の中の割合(0〜1)の値
    fn at(&self, t: f64) -> f64 {
        // 端は計算の誤差を入れない
        if t >= 1.0 {
            self.max
        } else {
            self.min + (self.max - self.min) * t
        }
    }

    /// 離散のつまみなら、いちばん近い段の値にそろえる。連続のつまみは範囲に収めるだけ
    pub fn snap(&self, v: f64) -> f64 {
        let v = v.clamp(self.min.min(self.max), self.max.max(self.min));
        let span = self.max - self.min;
        match self.steps() {
            Some(n) if span > 0.0 => {
                let n = f64::from(n);
                self.at(((v - self.min) / span * n).round() / n)
            }
            _ => v,
        }
    }
}

/// 離散のつまみの全部の段(値と表示)。表示の無い段は飛ばす
fn all_steps(info: &ParamInfo, steps: u32, text_of: TextOf) -> Vec<(f64, String)> {
    (0..=steps)
        .filter_map(|k| {
            let v = info.at(f64::from(k) / f64::from(steps));
            Some((v, text_of(v).filter(|t| !t.is_empty())?))
        })
        .collect()
}

/// 離散のつまみの選択肢。同じ表示が続くものは最初の 1 つだけ
fn choices(info: &ParamInfo, text_of: TextOf) -> Vec<(f64, String)> {
    let Some(steps) = info.steps().filter(|n| *n <= MAX_CHOICE_STEPS) else {
        return vec![];
    };
    let mut out: Vec<(f64, String)> = Vec::new();
    for (v, t) in all_steps(info, steps, text_of) {
        if !out.iter().any(|(_, x)| *x == t) {
            out.push((v, t));
        }
    }
    out
}

/// 目盛り: 範囲の 0・25・50・75・100% の値と表示
fn scale(info: &ParamInfo, text_of: TextOf) -> Vec<(f64, String)> {
    if info.has_choices() || !range_is_usable(info) {
        return vec![];
    }
    let mut out: Vec<(f64, String)> = Vec::new();
    for k in 0..=4 {
        let v = info.snap(info.at(f64::from(k) / 4.0));
        if let Some(t) = text_of(v).filter(|t| !t.is_empty()) {
            out.push((v, t));
        }
    }
    out
}

fn range_is_usable(info: &ParamInfo) -> bool {
    info.min.is_finite() && info.max.is_finite() && info.max > info.min
}

/// 表示から値を求める。`native` はプラグイン自身の答え(無ければ None)。
/// 決められないとき(表示に無い・範囲の外・いくつも当てはまる)は None
fn text_to_value(
    info: &ParamInfo,
    text: &str,
    native: Option<f64>,
    text_of: TextOf,
) -> Option<f64> {
    if text.trim().is_empty() || !range_is_usable(info) {
        return None;
    }
    let native = native
        .filter(|v| v.is_finite() && (info.min..=info.max).contains(v))
        .map(|v| info.snap(v));
    match info.steps() {
        Some(n) if n <= MAX_WALK_STEPS => pick_step(info, n, text, native, text_of),
        _ => find_value(info, text, native, text_of).map(|v| info.snap(v)),
    }
}

/// 大文字小文字と空白の違いを無くした形
fn squash(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect()
}

// ---- 離散 ----

fn pick_step(
    info: &ParamInfo,
    steps: u32,
    text: &str,
    native: Option<f64>,
    text_of: TextOf,
) -> Option<f64> {
    let all = all_steps(info, steps, text_of);
    if all.is_empty() {
        return native; // 表示を答えないプラグイン
    }
    let want = squash(text);
    // 同じ表示の段がいくつもあるときは、プラグイン自身の答えを優先する
    if let Some(n) = native {
        if text_of(n).is_some_and(|t| squash(&t) == want) {
            return Some(n);
        }
    }
    if let Some((v, _)) = all.iter().find(|(_, t)| squash(t) == want) {
        return Some(*v);
    }
    // 書き方だけ違う数(-6 dB と -6.0 dB)
    if let Some(goal) = quantity(text) {
        let mut same = all
            .iter()
            .filter(|(_, t)| quantity(t).is_some_and(|q| goal.same_as(&q)));
        if let (Some((v, _)), None) = (same.next(), same.next()) {
            return Some(*v);
        }
    }
    // 言葉の一部。1 つに決まらなければ、語が丸ごと合うものに絞る
    let needle = text.trim().to_lowercase();
    let hits: Vec<(f64, bool)> = all
        .iter()
        .filter_map(|(v, t)| {
            let t = t.to_lowercase();
            let hit = part_of(&t, &needle).or_else(|| part_of(&join_unit(&t), &join_unit(&needle)));
            Some((*v, hit?))
        })
        .collect();
    if let [(v, _)] = hits[..] {
        return Some(v);
    }
    let mut whole = hits.iter().filter(|(_, whole)| *whole);
    match (whole.next(), whole.next()) {
        (Some((v, _)), None) => Some(*v),
        _ => None,
    }
}

/// 数と単位の間の空白を取る(`24 dB` と `24dB` をそろえる)
fn join_unit(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        let after_digit = out.ends_with(|c: char| c.is_ascii_digit());
        if c == ' ' && after_digit && chars.peek().is_some_and(|n| n.is_alphabetic()) {
            continue;
        }
        out.push(c);
    }
    out
}

/// `needle` が語の頭から始まる形で含まれるか。含まれれば、語の終わりまで合うかを返す
/// (「on」が「mono」に、「2」が「12 dB」に当たらないように)
fn part_of(hay: &str, needle: &str) -> Option<bool> {
    let ends_with_digit = needle.ends_with(|c: char| c.is_ascii_digit());
    let mut found = None;
    for (i, _) in hay.match_indices(needle) {
        let before = hay[..i].chars().next_back();
        let after = hay[i + needle.len()..].chars().next();
        if before.is_some_and(char::is_alphanumeric)
            || (ends_with_digit && after.is_some_and(|c| c.is_ascii_digit()))
        {
            continue;
        }
        let whole = !after.is_some_and(char::is_alphanumeric);
        found = Some(found.unwrap_or(false) || whole);
    }
    found
}

// ---- 連続 ----

fn find_value(info: &ParamInfo, text: &str, native: Option<f64>, text_of: TextOf) -> Option<f64> {
    let want = squash(text);
    if let Some(n) = native {
        match text_of(n) {
            None => return Some(n), // 表示を答えないプラグイン(確かめようがない)
            Some(t) if squash(&t) == want => return Some(n),
            Some(_) => {}
        }
    }
    let probes: Vec<(f64, Option<String>)> = (0..=PROBES)
        .map(|k| {
            let v = info.at(f64::from(k) / f64::from(PROBES));
            (v, text_of(v))
        })
        .collect();
    // 端の「Off」「-inf dB」など、数でない表示
    if let Some((v, _)) = probes
        .iter()
        .find(|(_, t)| t.as_deref().is_some_and(|t| squash(t) == want))
    {
        return Some(*v);
    }

    let goal = quantity(text)?;
    let units: Vec<String> = probes
        .iter()
        .filter_map(|(_, t)| Some(quantity(t.as_deref()?)?.written))
        .collect();
    // 単位を省いた数は、表示の単位が 1 つならその単位の数、途中で変わる(Hz → kHz)なら基本の単位の数とみなす
    let as_written = goal.written.is_empty() && units.windows(2).all(|w| w[0] == w[1]);
    let number = |q: &Quantity| if as_written { q.raw } else { q.base };
    let target = number(&goal);
    let read = |t: Option<String>| -> Option<f64> {
        let q = quantity(&t?)?;
        (!units_conflict(q.unit, goal.unit)).then(|| number(&q))
    };
    let error = |r: f64| if r == target { 0.0 } else { (r - target).abs() };

    let native = native.and_then(|n| Some((n, error(read(text_of(n))?))));
    if let Some((n, _)) = native.filter(|(_, e)| *e <= target.abs() * 1e-3) {
        return Some(n);
    }
    let readings: Vec<(f64, Option<f64>)> = probes.into_iter().map(|(v, t)| (v, read(t))).collect();
    let finite = || {
        readings
            .iter()
            .filter_map(|(_, r)| *r)
            .filter(|r| r.is_finite())
    };
    let span = finite().fold(f64::NEG_INFINITY, f64::max) - finite().fold(f64::INFINITY, f64::min);
    let found = bisect(&readings, target, &mut |v| read(text_of(v))).map(|(v, r)| (v, error(r)));
    // 表示の刻みが粗いだけの差は認め、見当違いの答えは捨てる
    let near = target.abs() * 0.1;
    match (native, found) {
        (Some(n), Some(f)) if n.1 <= f.1 => Some(n).filter(|n| n.1 <= near.max(span * 0.02)),
        (_, Some(f)) => Some(f).filter(|f| f.1 <= near.max(span * 0.02)),
        // 探せなかった(範囲の外など)ときのプラグインの答えは、表示が近いときだけ
        (n, None) => n.filter(|n| n.1 <= near),
    }
    .map(|(v, _)| v)
}

/// 表示の数が一方向に変わるつまみで、`target` にいちばん近い値を探す。戻り値は (値, その表示の数)。
/// 一方向でない・範囲の外なら None
fn bisect(
    readings: &[(f64, Option<f64>)],
    target: f64,
    read: &mut dyn FnMut(f64) -> Option<f64>,
) -> Option<(f64, f64)> {
    let known: Vec<f64> = readings.iter().filter_map(|(_, r)| *r).collect();
    let (first, last) = (*known.first()?, *known.last()?);
    if first == last {
        return None;
    }
    let rising = last > first;
    let below = if rising {
        f64::NEG_INFINITY
    } else {
        f64::INFINITY
    };
    // 端の「Off」などは、その先にある数とみなす。途中に数でない表示があるものは扱わない
    let n = readings.len();
    let points: Vec<(f64, f64)> = readings
        .iter()
        .enumerate()
        .map(|(i, (v, r))| {
            let r = match (r, i) {
                (Some(r), _) => *r,
                (None, 0) => below,
                (None, i) if i + 1 == n => -below,
                _ => return None,
            };
            Some((*v, r))
        })
        .collect::<Option<_>>()?;
    let ordered = |a: f64, b: f64| if rising { a <= b } else { a >= b };
    if !points.windows(2).all(|w| ordered(w[0].1, w[1].1)) {
        return None;
    }
    let Some(w) = points
        .windows(2)
        .find(|w| ordered(w[0].1, target) && ordered(target, w[1].1))
    else {
        // 端の表示の丸め(20 kHz と 19.98 kHz)だけは端とみなす
        return [points[0], points[n - 1]]
            .into_iter()
            .find(|(_, r)| (r - target).abs() <= target.abs() * 0.01);
    };
    let (mut lo, mut hi) = (w[0], w[1]);
    let mut best: Option<(f64, f64)> = None;
    let mut consider = |p: (f64, f64)| {
        if p.1.is_finite() && best.is_none_or(|b| (p.1 - target).abs() < (b.1 - target).abs()) {
            best = Some(p);
        }
        best
    };
    consider(lo);
    let mut nearest = consider(hi);
    for _ in 0..MAX_BISECT {
        if nearest.is_some_and(|b| (b.1 - target).abs() <= target.abs() * 1e-9) {
            break;
        }
        let mid = (lo.0 + hi.0) / 2.0;
        let r = match read(mid) {
            Some(r) => r,
            // 「Off」の続き
            None if lo.1.is_infinite() => lo.1,
            None if hi.1.is_infinite() => hi.1,
            None => break,
        };
        nearest = consider((mid, r));
        if ordered(r, target) {
            lo = (mid, r);
        } else {
            hi = (mid, r);
        }
    }
    nearest
}

// ---- 数と単位 ----

/// 種類の分かる単位。違う種類どうしは比べない
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Unit {
    Hz,
    Ms,
    Db,
    Percent,
    /// 単位が無い・知らない単位
    Other,
}

fn units_conflict(a: Unit, b: Unit) -> bool {
    a != b && a != Unit::Other && b != Unit::Other
}

/// 頭に数のある表示
#[derive(Clone, PartialEq, Debug)]
struct Quantity {
    /// 書いてある数(1/8 は 0.125)
    raw: f64,
    /// 基本の単位(Hz・ms)に直した数
    base: f64,
    unit: Unit,
    /// 書いてある単位(小文字)
    written: String,
    /// 数の後ろの全部(空白を除いた小文字)
    tail: String,
}

impl Quantity {
    /// 書き方が違うだけで同じ量か
    fn same_as(&self, other: &Quantity) -> bool {
        let close = |a: f64, b: f64| a == b || (a - b).abs() <= 1e-6 * a.abs().max(b.abs());
        if self.tail.is_empty() || (other.tail.is_empty() && self.unit != Unit::Other) {
            return close(self.raw, other.raw);
        }
        close(self.base, other.base)
            && (self.tail == other.tail
                // 1200 Hz と 1.2 kHz。単位の後ろに言葉が続くもの(12 dB LP)は同じとみなさない
                || (self.unit == other.unit
                    && self.unit != Unit::Other
                    && self.tail == self.written
                    && other.tail == other.written))
    }
}

/// 頭の数と単位を読む(`200 Hz`・`1.2 kHz`・`-6 dB`・`50%`・`1/8`・`-inf dB`)。数で始まらなければ None
fn quantity(text: &str) -> Option<Quantity> {
    let s = text.trim().replace('\u{2212}', "-").to_lowercase();
    let (negative, s) = match s.strip_prefix('-') {
        Some(r) => (true, r.trim_start()),
        None => (false, s.strip_prefix('+').unwrap_or(&s).trim_start()),
    };
    let infinite = ["infinity", "inf", "\u{221e}", "oo"]
        .iter()
        .find_map(|w| s.strip_prefix(w));
    let (mut raw, mut rest) = match infinite {
        Some(rest) => (f64::INFINITY, rest),
        None => leading_number(s)?,
    };
    if let Some((d, r)) = rest.strip_prefix('/').and_then(leading_number) {
        if d > 0.0 {
            (raw, rest) = (raw / d, r);
        }
    }
    if negative {
        raw = -raw;
    }
    let rest = rest.trim_start();
    let end = rest
        .find(|c: char| !(c.is_alphabetic() || c == '%'))
        .unwrap_or(rest.len());
    let written = &rest[..end];
    let (unit, times) = match written {
        "hz" => (Unit::Hz, 1.0),
        "khz" => (Unit::Hz, 1000.0),
        "k" => (Unit::Other, 1000.0),
        "ms" | "msec" => (Unit::Ms, 1.0),
        "s" | "sec" | "secs" | "seconds" => (Unit::Ms, 1000.0),
        "us" | "\u{b5}s" | "\u{3bc}s" => (Unit::Ms, 0.001),
        "db" => (Unit::Db, 1.0),
        "%" => (Unit::Percent, 1.0),
        _ => (Unit::Other, 1.0),
    };
    Some(Quantity {
        raw,
        base: raw * times,
        unit,
        written: written.to_owned(),
        tail: squash(rest),
    })
}

/// 頭の数(符号なし)と残り。3 桁ごとの区切りのカンマは読み飛ばす
fn leading_number(s: &str) -> Option<(f64, &str)> {
    let b = s.as_bytes();
    let digit = |i: usize| b.get(i).is_some_and(u8::is_ascii_digit);
    let (mut i, mut dot) = (0, false);
    let mut digits = String::new();
    while i < b.len() {
        match b[i] {
            c if c.is_ascii_digit() => digits.push(char::from(c)),
            b'.' if !dot => {
                dot = true;
                digits.push('.');
            }
            b',' if !dot
                && i > 0
                && digit(i + 1)
                && digit(i + 2)
                && digit(i + 3)
                && !digit(i + 4) => {}
            _ => break,
        }
        i += 1;
    }
    if !digits.contains(|c: char| c.is_ascii_digit()) {
        return None;
    }
    Some((digits.parse().ok()?, &s[i..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(min: f64, max: f64, step_count: u32) -> ParamInfo {
        ParamInfo {
            id: 1,
            name: "p".into(),
            module: String::new(),
            min,
            max,
            default: min,
            stepped: step_count > 0,
            step_count,
            automatable: true,
            modulatable: true,
            per_note: false,
            hidden: false,
            readonly: false,
        }
    }

    const FILTERS: [&str; 5] = ["Analog 12dB", "Analog 24dB", "Comb+", "Comb-", "Mono"];

    fn names(v: f64) -> Option<String> {
        Some(FILTERS[(v * 4.0).round() as usize].to_owned())
    }

    /// 20 Hz〜20 kHz(1 kHz から kHz で表示する)
    fn freq(v: f64) -> f64 {
        20.0 * 1000f64.powf(v)
    }
    fn freq_text(v: f64) -> Option<String> {
        let f = freq(v);
        Some(if f >= 1000.0 {
            format!("{:.3} kHz", f / 1000.0)
        } else {
            format!("{f:.2} Hz")
        })
    }

    #[test]
    fn choices_cover_every_step_once() {
        let p = info(0.0, 1.0, 4);
        let c = choices(&p, &mut names);
        let values: Vec<f64> = c.iter().map(|(v, _)| *v).collect();
        assert_eq!(values, [0.0, 0.25, 0.5, 0.75, 1.0]);
        assert_eq!(c[2].1, "Comb+");
        assert!(scale(&p, &mut names).is_empty());
        // 同じ表示はまとめる。整数の範囲のつまみは整数の値
        let c = choices(&info(2.0, 5.0, 3), &mut |v| {
            Some(if v < 4.0 { "A" } else { "B" }.into())
        });
        assert_eq!(c, [(2.0, "A".to_owned()), (4.0, "B".to_owned())]);
        // 段が多いものは目盛りで見せ、値は段にそろえる
        let many = info(0.0, 1.0, 127);
        assert!(choices(&many, &mut |v| Some(format!("{v}"))).is_empty());
        let s = scale(&many, &mut |v| Some(format!("{}", (v * 127.0).round())));
        assert_eq!(s.len(), 5);
        assert_eq!(s[1], (32.0 / 127.0, "32".to_owned()));
    }

    #[test]
    fn step_is_picked_by_name() {
        let p = info(0.0, 1.0, 4);
        let get = |t: &str, native| text_to_value(&p, t, native, &mut names);
        assert_eq!(get("Comb+", None), Some(0.5));
        assert_eq!(get(" comb+ ", None), Some(0.5));
        assert_eq!(get("24 dB", None), Some(0.25));
        assert_eq!(get("24dB", None), Some(0.25));
        assert_eq!(get("mono", None), Some(1.0));
        assert_eq!(get("on", None), None, "語の途中には当てない");
        assert_eq!(get("Comb", None), None, "2 つに当たるなら決めない");
        assert_eq!(get("analog", None), None);
        assert_eq!(get("", None), None);
        // 読めない文字を 0 と答えるプラグインに騙されない
        assert_eq!(get("Comb+", Some(0.0)), Some(0.5));
        assert_eq!(get("Notch", Some(0.0)), None);
        assert_eq!(get("Comb-", Some(0.75)), Some(0.75));
    }

    #[test]
    fn numeric_steps_ignore_how_the_number_is_written() {
        let p = info(-12.0, 12.0, 24);
        let mut db = |v: f64| Some(format!("{v:.1} dB"));
        assert_eq!(text_to_value(&p, "-6 dB", None, &mut db), Some(-6.0));
        assert_eq!(text_to_value(&p, "\u{2212}6dB", None, &mut db), Some(-6.0));
        assert_eq!(text_to_value(&p, "3", None, &mut db), Some(3.0));
        assert_eq!(text_to_value(&p, "3 Hz", None, &mut db), None);
        let notes = ["1/4", "1/8", "1/8 T", "1/16"];
        let p = info(0.0, 1.0, 3);
        let mut note = |v: f64| Some(notes[(v * 3.0).round() as usize].to_owned());
        assert_eq!(text_to_value(&p, "1/8", None, &mut note), Some(1.0 / 3.0));
        assert_eq!(text_to_value(&p, "1/8t", None, &mut note), Some(2.0 / 3.0));
        assert_eq!(text_to_value(&p, "1/4 T", None, &mut note), None);
        assert_eq!(text_to_value(&p, "1", None, &mut note), None);
    }

    #[test]
    fn frequency_is_found_on_a_curve() {
        let p = info(0.0, 1.0, 0);
        let near = |text: &str, native, hz: f64| {
            let v = text_to_value(&p, text, native, &mut freq_text)
                .unwrap_or_else(|| panic!("{text} が決まらない"));
            assert!((freq(v) / hz - 1.0).abs() < 1e-3, "{text}: {}", freq(v));
        };
        near("440 Hz", None, 440.0);
        near("440", None, 440.0);
        near("2.5 kHz", None, 2500.0);
        near("2500hz", None, 2500.0);
        near("2.5k", None, 2500.0);
        near("12,000 Hz", None, 12_000.0);
        near("20 kHz", None, 20_000.0);
        // プラグインの答えが正しければそのまま使い、端に丸めた答えは使わない
        let exact = (440.0f64 / 20.0).ln() / 1000f64.ln();
        assert_eq!(
            text_to_value(&p, "440 Hz", Some(exact), &mut freq_text),
            Some(exact)
        );
        near("440 Hz", Some(1.0), 440.0);
        near("440 Hz", Some(0.0), 440.0);
        // 範囲の外・違う単位・数でないものは決めない
        for bad in ["50 kHz", "5 Hz", "-6 dB", "50%", "bright"] {
            assert_eq!(
                text_to_value(&p, bad, Some(0.0), &mut freq_text),
                None,
                "{bad}"
            );
        }
    }

    #[test]
    fn other_displays_are_handled() {
        // 下がっていく表示、ms と s の切り替わり、端の Off と -inf
        let p = info(0.0, 10.0, 0);
        let v = text_to_value(&p, "-30 dB", None, &mut |v| {
            Some(format!("{:.2} dB", -6.0 * v))
        });
        assert!((v.unwrap() - 5.0).abs() < 0.01);
        let mut time = |v: f64| {
            Some(match 4000.0 * (v / 10.0).powi(3) {
                ms if ms <= 0.0 => "Off".to_owned(),
                ms if ms < 1000.0 => format!("{ms:.1} ms"),
                ms => format!("{:.2} s", ms / 1000.0),
            })
        };
        let ms = |v: Option<f64>| 4000.0 * (v.unwrap() / 10.0).powi(3);
        assert!((ms(text_to_value(&p, "120 ms", None, &mut time)) - 120.0).abs() < 0.1);
        assert!((ms(text_to_value(&p, "1.5 s", None, &mut time)) - 1500.0).abs() < 6.0);
        assert!((ms(text_to_value(&p, "2 ms", None, &mut time)) - 2.0).abs() < 0.1);
        assert_eq!(text_to_value(&p, "off", None, &mut time), Some(0.0));
        let mut gain = |v: f64| {
            Some(if v <= 0.0 {
                "-inf dB".to_owned()
            } else {
                format!("{:.2} dB", 20.0 * (v / 10.0).log10())
            })
        };
        assert_eq!(text_to_value(&p, "-inf dB", None, &mut gain), Some(0.0));
        let v = text_to_value(&p, "-6 dB", None, &mut gain).unwrap();
        assert!((v - 5.0119).abs() < 0.01, "{v}");
        // 行って戻る表示(左右のパン)は、プラグインの答えが表示と合うときだけ使う
        let mut pan = |v: f64| {
            let x = (v - 5.0) * 20.0;
            Some(format!(
                "{:.0} {}",
                x.abs(),
                if x < 0.0 { "L" } else { "R" }
            ))
        };
        assert_eq!(text_to_value(&p, "60 R", Some(8.0), &mut pan), Some(8.0));
        assert_eq!(text_to_value(&p, "60 R", None, &mut pan), None);
        // 表示を答えないプラグイン
        assert_eq!(
            text_to_value(&p, "3 Hz", Some(3.0), &mut |_| None),
            Some(3.0)
        );
        assert_eq!(text_to_value(&p, "3 Hz", None, &mut |_| None), None);
        // 範囲の外・数でない答えは使わない
        for bad in [f64::NAN, 11.0] {
            assert_eq!(text_to_value(&p, "3 Hz", Some(bad), &mut |_| None), None);
        }
    }
}
