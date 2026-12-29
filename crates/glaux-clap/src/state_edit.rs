//! プラグインの状態(`save_state` のバイト列)の中身を調べる・書き換える。
//!
//! つまみとして公開されていない設定(モジュレーションの配線・LFO の形・ウェーブテーブル)は、状態の中にしか無い。
//! 中身が JSON(Vital)か XML(Surge XT・JUCE の多くのプラグイン)なら、入れ物(VST3 の `GV3S`・長さの欄・末尾の
//! NUL など)を保ったまま、その文字だけを差し替えられる。読めない形(圧縮・独自のバイナリ)には触らない。
//!
//! 書き換えた状態が本当に使えるかは、プラグインに読ませて保存し直したものを [`StateEdit::verify`] で確かめる
//! (壊れた状態を受け取っても成功を返すプラグインがあるため)。
//!
//! 長さの欄は信用せず、範囲を確かめてから読む。

mod generic;
mod surge;
mod text;
mod vital;

pub use vital::list_wavetables;

use crate::{ClapError, ClapPlugin};
use serde_json::{json, Map, Value};
use std::borrow::Cow;
use std::ops::Range;
use std::path::PathBuf;
use text::{pointer_text, XmlPath};

fn fail(what: impl Into<String>) -> ClapError {
    ClapError::State(what.into())
}

// ---- 入れ物 ----

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Json,
    Xml,
}

impl Kind {
    /// 読み解くための文字(長さと、書き換える場所は元と同じ)
    fn view<'a>(self, t: &'a str) -> Cow<'a, str> {
        match self {
            Kind::Json => Cow::Borrowed(t),
            Kind::Xml => text::xml_view(t),
        }
    }
}

/// 中身の長さで値が決まる 4 バイトの欄(値 = 中身の長さ + `add`)
#[derive(Clone, Debug, PartialEq)]
struct LenField {
    at: usize,
    big_endian: bool,
    add: i64,
}

/// 状態の中の、文字で読める部分
#[derive(Clone, Debug, PartialEq)]
struct Payload {
    kind: Kind,
    range: Range<usize>,
    fields: Vec<LenField>,
    /// 入れ物の名前(外から順)
    container: Vec<&'static str>,
    /// 前に、意味の分からないバイトがあるか
    unknown_prefix: bool,
    /// UTF-8 でなく、1 バイト 1 文字(Latin-1)として読むか(古い Surge のパッチの作者名など)
    latin1: bool,
}

fn u32_at(b: &[u8], at: usize, big_endian: bool) -> Option<usize> {
    let v: [u8; 4] = b.get(at..at.checked_add(4)?)?.try_into().ok()?;
    Some(if big_endian {
        u32::from_be_bytes(v)
    } else {
        u32::from_le_bytes(v)
    } as usize)
}

/// VST3 の状態(`GV3S`)の、音声の部分の範囲と、後ろに添えた基準値(`GV3B`)の個数
fn vst3_parts(b: &[u8]) -> Option<(Range<usize>, usize)> {
    b.strip_prefix(b"GV3S")?;
    let comp = 8..8usize.checked_add(u32_at(b, 4, false)?)?;
    b.get(comp.clone())?;
    let bases = u32_at(b, comp.end, false)
        .and_then(|n| b.get((comp.end + 4).checked_add(n)?..))
        .and_then(|r| r.strip_prefix(b"GV3B"))
        .map_or(0, |r| r.len() / 12);
    Some((comp, bases))
}

fn locate(b: &[u8]) -> Option<Payload> {
    if !b.starts_with(b"GV3S") {
        return locate_in(b, 0..b.len(), 0);
    }
    let (comp, _) = vst3_parts(b)?;
    let mut p = locate_in(b, comp.clone(), 0)?;
    p.wrap("GV3S", 4, false, comp.len());
    Some(p)
}

impl Payload {
    /// 外の入れ物を足す。`at` は、今の値が `len` の長さの欄
    fn wrap(&mut self, name: &'static str, at: usize, big_endian: bool, len: usize) {
        self.container.insert(0, name);
        self.fields.push(LenField {
            at,
            big_endian,
            add: len as i64 - self.range.len() as i64,
        });
    }

    fn text<'a>(&self, b: &'a [u8]) -> Option<Cow<'a, str>> {
        let s = b.get(self.range.clone())?;
        if self.latin1 {
            return Some(Cow::Owned(from_latin1(s)));
        }
        std::str::from_utf8(s).ok().map(Cow::Borrowed)
    }

    /// 中身を `new` に差し替え、長さの欄を直す。ほかのバイトはそのまま
    fn rebuild(&self, b: &[u8], new: &str) -> Result<Vec<u8>, ClapError> {
        let new: Cow<[u8]> = if self.latin1 {
            let one = |c: char| u8::try_from(u32::from(c)).ok();
            let bytes: Option<Vec<u8>> = new.chars().map(one).collect();
            Cow::Owned(bytes.ok_or_else(|| {
                fail("この状態の文字は Latin-1 なので、英数字と西欧の文字しか書けません")
            })?)
        } else {
            Cow::Borrowed(new.as_bytes())
        };
        let mut out = Vec::with_capacity(b.len() + new.len());
        out.extend_from_slice(&b[..self.range.start]);
        out.extend_from_slice(&new);
        out.extend_from_slice(&b[self.range.end..]);
        for f in &self.fields {
            let v = u32::try_from(new.len() as i64 + f.add)
                .map_err(|_| fail("状態が大きくなりすぎます"))?;
            let slot = out
                .get_mut(f.at..f.at + 4)
                .ok_or_else(|| fail("状態の長さの欄が範囲の外です"))?;
            slot.copy_from_slice(&if f.big_endian {
                v.to_be_bytes()
            } else {
                v.to_le_bytes()
            });
        }
        Ok(out)
    }
}

fn from_latin1(b: &[u8]) -> String {
    b.iter().map(|c| char::from(*c)).collect()
}

/// 入れ物の入れ子の深さの上限
const MAX_DEPTH: usize = 4;
/// 中身の始まりを探す範囲と、試す回数の上限
const SCAN_BYTES: usize = 64 * 1024;
const SCAN_TRIES: usize = 64;

/// 範囲 `r` の中の JSON・XML を探す。知っている入れ物なら、その決まりどおりに中へ入る
fn locate_in(b: &[u8], r: Range<usize>, depth: usize) -> Option<Payload> {
    let s = b.get(r.clone())?;
    if depth > MAX_DEPTH {
        return None;
    }
    // 中の範囲(`start` から `len` バイト)。外にはみ出すなら None
    let inner = |start: usize, len: usize| {
        let from = r.start.checked_add(start)?;
        let to = from.checked_add(len)?;
        (to <= r.end).then_some(from..to)
    };
    if s.starts_with(b"VstW") {
        // VST2 の状態を包んだもの: 頭の長さ(BE)のあとに fxp / fxb が続く
        let start = u32_at(s, 4, true)?.checked_add(8)?;
        let mut p = locate_in(b, inner(start, s.len().checked_sub(start)?)?, depth + 1)?;
        p.container.insert(0, "VstW");
        return Some(p);
    }
    if s.starts_with(b"CcnK") {
        let (name, size_at, data_at) = match s.get(8..12)? {
            b"FPCh" => ("FPCh", 56, 60),
            b"FBCh" => ("FBCh", 156, 160),
            _ => return None,
        };
        let len = u32_at(s, size_at, true)?;
        let mut p = locate_in(b, inner(data_at, len)?, depth + 1)?;
        p.wrap(name, r.start + size_at, true, len);
        // 全体の大きさは 0 のままのものがある(Surge XT)。合っているときだけ直す
        if u32_at(s, 4, true) == Some(s.len() - 8) {
            p.fields.push(LenField {
                at: r.start + 4,
                big_endian: true,
                add: s.len() as i64 - 8 - p.range.len() as i64,
            });
        }
        return Some(p);
    }
    if s.starts_with(b"sub3") {
        // Surge のパッチ: sub3 + XML の長さ(LE)+ ウェーブテーブルの長さ 6 個 + XML + ウェーブテーブル
        let len = u32_at(s, 4, false)?;
        let range = inner(32, len)?;
        let t = String::from_utf8(b[range.clone()].to_vec());
        let latin1 = t.is_err();
        let t = t.unwrap_or_else(|e| from_latin1(e.as_bytes()));
        roxmltree::Document::parse(&t).ok()?;
        let mut p = Payload {
            kind: Kind::Xml,
            range,
            fields: vec![],
            container: vec![],
            unknown_prefix: false,
            latin1,
        };
        p.wrap("sub3", r.start + 4, false, len);
        return Some(p);
    }
    scan(b, r)
}

/// 決まりの分からない入れ物: `{"` か `<名前` から始まって最後まで読めるものを探す
fn scan(b: &[u8], r: Range<usize>) -> Option<Payload> {
    let s = &b[r.clone()];
    let mut tries = 0;
    for start in 0..s.len().min(SCAN_BYTES) {
        let found = match s[start] {
            b'{' => {
                let next = s[start + 1..].iter().find(|c| !c.is_ascii_whitespace());
                if next != Some(&b'"') {
                    continue;
                }
                tries += 1;
                json_len(&s[start..]).map(|n| (Kind::Json, n))
            }
            b'<' => {
                let next = s.get(start + 1);
                if !next.is_some_and(|c| matches!(c, b'?' | b'!' | b'_') || c.is_ascii_alphabetic())
                {
                    continue;
                }
                tries += 1;
                xml_len(&s[start..]).map(|n| (Kind::Xml, n))
            }
            _ => continue,
        };
        if let Some((kind, len)) = found {
            let from = r.start + start;
            let range = from..from + len;
            let fields = length_fields(b, &r, &range);
            return Some(Payload {
                kind,
                unknown_prefix: start > 0 && fields.is_empty(),
                container: if start > 0 { vec!["header"] } else { vec![] },
                range,
                fields,
                latin1: false,
            });
        }
        if tries >= SCAN_TRIES {
            break;
        }
    }
    None
}

/// 頭から始まる JSON の長さ
fn json_len(s: &[u8]) -> Option<usize> {
    let mut it = serde_json::Deserializer::from_slice(s).into_iter::<serde::de::IgnoredAny>();
    it.next()?.ok()?;
    let n = it.byte_offset();
    serde_json::from_slice::<Value>(&s[..n]).ok()?;
    Some(n)
}

/// 頭から始まる XML の長さ
fn xml_len(s: &[u8]) -> Option<usize> {
    let s = &s[..s.iter().position(|c| *c == 0).unwrap_or(s.len())];
    let t = match std::str::from_utf8(s) {
        Ok(t) => t,
        Err(e) => std::str::from_utf8(&s[..e.valid_up_to()]).ok()?,
    };
    let ok = |t: &str| roxmltree::Document::parse(&text::xml_view(t)).is_ok();
    let t = t.trim_end();
    if ok(t) {
        return Some(t.len());
    }
    // 後ろに別のものが続いているとき
    let t = &t[..=t.rfind('>')?];
    ok(t).then_some(t.len())
}

/// 中身のすぐ前の 16 バイトにある、長さの欄らしいもの
fn length_fields(b: &[u8], region: &Range<usize>, p: &Range<usize>) -> Vec<LenField> {
    let n = p.len();
    // 短いと、ほかの意味の数とたまたま一致しやすい
    if n < 16 {
        return vec![];
    }
    let nul = b[p.end..region.end].first() == Some(&0);
    let mut out = Vec::new();
    for back in [4, 8, 12, 16] {
        let Some(at) = p.start.checked_sub(back).filter(|a| *a >= region.start) else {
            break;
        };
        // 中身だけ・終わりの NUL まで・残り全部・欄の後ろ全部・全体、のどれかを数えたもの
        let fits = |v: usize| {
            v == n
                || (nul && v == n + 1)
                || v == region.end - p.start
                || v == region.end - (at + 4)
                || v == region.len()
        };
        for big_endian in [false, true] {
            if let Some(v) = u32_at(b, at, big_endian).filter(|v| fits(*v)) {
                out.push(LenField {
                    at,
                    big_endian,
                    add: v as i64 - n as i64,
                });
                break;
            }
        }
    }
    out
}

// ---- 中身 ----

enum Doc<'a> {
    Json(Value),
    Xml(roxmltree::Document<'a>),
}

enum Flavor {
    Vital,
    Surge,
    Json,
    Xml,
}

impl<'a> Doc<'a> {
    fn parse(kind: Kind, text: &'a str) -> Result<Self, ClapError> {
        match kind {
            Kind::Json => serde_json::from_str(text)
                .map(Doc::Json)
                .map_err(|e| fail(format!("状態の JSON を読めません: {e}"))),
            Kind::Xml => roxmltree::Document::parse(text)
                .map(Doc::Xml)
                .map_err(|e| fail(format!("状態の XML を読めません: {e}"))),
        }
    }

    fn flavor(&self) -> Flavor {
        match self {
            Doc::Json(v) if vital::is_vital(v) => Flavor::Vital,
            Doc::Json(_) => Flavor::Json,
            Doc::Xml(d) if surge::is_surge(d) => Flavor::Surge,
            Doc::Xml(_) => Flavor::Xml,
        }
    }
}

fn opaque(b: &[u8]) -> Value {
    let (body, container) = match vst3_parts(b) {
        Some((comp, _)) => (&b[comp], json!(["GV3S"])),
        None => (b, json!([])),
    };
    let head = &body[..body.len().min(16)];
    json!({
        "format": "opaque_binary",
        "container": container,
        "bytes": body.len(),
        "signature": head.iter().map(|c| format!("{c:02X}")).collect::<Vec<_>>().join(" "),
        "signature_text": head
            .iter()
            .map(|c| if c.is_ascii_graphic() { *c as char } else { '.' })
            .collect::<String>(),
    })
}

/// 状態の中身の要約。`filter` は、中の項目の名前での絞り込み(大文字小文字は区別しない)。
/// 読めない形なら `format: "opaque_binary"` と、長さ・先頭のバイトだけを返す
pub fn inspect_state(bytes: &[u8], filter: Option<&str>) -> Value {
    let read = || {
        let p = locate(bytes)?;
        let text = p.text(bytes)?;
        let view = p.kind.view(&text);
        let doc = Doc::parse(p.kind, &view).ok()?;
        let filter = filter.map(str::trim).filter(|f| !f.is_empty());
        let mut v = match (&doc, doc.flavor()) {
            (Doc::Json(v), Flavor::Vital) => vital::inspect(v, filter),
            (Doc::Json(v), _) => generic::inspect_json(v, filter),
            (Doc::Xml(d), Flavor::Surge) => surge::inspect(d, filter),
            (Doc::Xml(d), _) => generic::inspect_xml(d, filter),
        };
        v["bytes"] = json!(bytes.len());
        v["container"] = json!(p.container);
        let bases = vst3_parts(bytes).map_or(0, |(_, n)| n);
        if bases > 0 {
            v["host_base_values"] = json!(bases);
        }
        Some(v)
    };
    read().unwrap_or_else(|| opaque(bytes))
}

/// 状態の書き換えの種類
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StateAction {
    SetModulation,
    RemoveModulation,
    SetLfoShape,
    SetWavetable,
    Patch,
}

/// 書き換えた所が、プラグインが保存し直した状態でどうなっているべきか
#[derive(Clone, Debug)]
enum Expect {
    Json {
        path: Vec<String>,
        want: Value,
        old: Option<Value>,
    },
    Xml {
        path: String,
        want: String,
        old: Option<String>,
    },
    /// Surge の配線。`depth` が None なら、無くなっているべき
    Surge {
        route: surge::Route,
        depth: Option<f64>,
    },
}

/// 書き換えた状態
#[derive(Clone, Debug)]
pub struct StateEdit {
    pub bytes: Vec<u8>,
    /// 何をどう変えたか(AI・画面向け)
    pub summary: Value,
    /// 気を付けること(オシレーターが切ってある、など)
    pub notes: Vec<String>,
    expects: Vec<Expect>,
}

/// 各形式の書き換えが返すもの: 差し替えた後の文字と、確かめること
struct Edited {
    text: String,
    summary: Value,
    notes: Vec<String>,
    expects: Vec<Expect>,
}

/// 状態を書き換える。`wavetable_dirs` は、ウェーブテーブルを名前で探すときに足して探すフォルダ。
/// プラグインに読ませて確かめるまでは、使える状態とは限らない([`StateEdit::verify`])
pub fn edit_state(
    bytes: &[u8],
    action: StateAction,
    params: &Map<String, Value>,
    wavetable_dirs: &[PathBuf],
) -> Result<StateEdit, ClapError> {
    let p = locate(bytes).ok_or_else(|| {
        fail(
            "このプラグインの状態は独自のバイナリ(opaque_binary)で、中身を書き換えられません。\
             つまみ・プリセット・プラグインの画面を使ってください",
        )
    })?;
    let text = p
        .text(bytes)
        .ok_or_else(|| fail("状態の文字を読めません"))?;
    let text = text.as_ref();
    let view = p.kind.view(text);
    let doc = Doc::parse(p.kind, &view)?;
    let edited = match (&doc, doc.flavor(), action) {
        (Doc::Json(v), Flavor::Vital, _) => vital::edit(text, v, action, params, wavetable_dirs),
        (Doc::Xml(d), Flavor::Surge, StateAction::SetModulation) => {
            surge::set_modulation(text, d, params)
        }
        (Doc::Xml(d), Flavor::Surge, StateAction::RemoveModulation) => {
            surge::remove_modulation(text, d, params)
        }
        (Doc::Xml(d), Flavor::Surge, StateAction::Patch) => surge::patch(text, d, params),
        (Doc::Xml(_), Flavor::Surge, _) => Err(
            "Surge XT でできるのは set_modulation・remove_modulation・patch です\
             (LFO の形は patch で a_lfo0_shape などを変える)"
                .to_owned(),
        ),
        (Doc::Json(v), _, StateAction::Patch) => generic::patch_json(text, v, params),
        (Doc::Xml(_), _, StateAction::Patch) => generic::patch_xml(text, params),
        _ => Err("このプラグインでできるのは inspect と patch だけです\
             (配線・LFO・ウェーブテーブルの操作は Vital、配線は Surge XT も)"
            .to_owned()),
    }
    .map_err(fail)?;
    let mut notes = edited.notes;
    if p.unknown_prefix {
        notes.push(
            "状態の頭に意味の分からないバイトがあります。プラグインが読めても、音も確かめてください"
                .to_owned(),
        );
    }
    if vst3_parts(bytes).is_some_and(|(_, n)| n > 0) {
        notes.push(
            "Glaux の modulate で揺らしているつまみは、状態の値より、覚えてある基準値が優先されます"
                .to_owned(),
        );
    }
    Ok(StateEdit {
        bytes: p.rebuild(bytes, &edited.text)?,
        summary: edited.summary,
        notes,
        expects: edited.expects,
    })
}

// ---- 確かめる ----

enum Outcome {
    Same,
    Adjusted(Value),
    Rejected(Value),
}

/// 数として同じとみなせるか(プラグインは 32 ビットの小数に丸めて持つ)
fn close(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-4 * a.abs().max(b.abs()).max(1.0)
}

fn number(v: &Value) -> Option<f64> {
    v.as_f64().or(v.as_bool().map(|b| b as u8 as f64))
}

fn same_json(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(a, b)| same_json(a, b))
        }
        (Value::Object(x), Value::Object(y)) => x
            .iter()
            .all(|(k, a)| y.get(k).is_some_and(|b| same_json(a, b))),
        _ => match (number(a), number(b)) {
            (Some(x), Some(y)) => close(x, y),
            _ => a == b,
        },
    }
}

/// XML の値として同じか(無い属性は、0・空と同じとみなす)
fn same_text(a: Option<&str>, b: Option<&str>) -> bool {
    let num = |s: Option<&str>| match s.map(str::trim) {
        None | Some("") => Some(0.0),
        Some(s) => s.parse::<f64>().ok(),
    };
    a.unwrap_or("") == b.unwrap_or("") || num(a).zip(num(b)).is_some_and(|(x, y)| close(x, y))
}

impl Expect {
    fn place(&self) -> String {
        match self {
            Expect::Json { path, .. } => pointer_text(path),
            Expect::Xml { path, .. } => path.clone(),
            Expect::Surge { route, .. } => route.text(),
        }
    }

    fn check(&self, doc: &Doc) -> Outcome {
        match (self, doc) {
            (Expect::Json { path, want, old }, Doc::Json(v)) => {
                let now = v.pointer(&pointer_text(path));
                match now {
                    Some(n) if same_json(want, n) => Outcome::Same,
                    // 数の変わり方が違うだけなら、範囲に収めた・段にそろえたとみなす
                    Some(n)
                        if number(n).is_some()
                            && number(want).is_some()
                            && !old.as_ref().is_some_and(|o| same_json(o, n)) =>
                    {
                        Outcome::Adjusted(n.clone())
                    }
                    n => Outcome::Rejected(json!(n)),
                }
            }
            (Expect::Xml { path, want, old }, Doc::Xml(d)) => {
                let found = XmlPath::parse(path)
                    .ok()
                    .and_then(|p| p.find(d).map(|n| generic::xml_value(n, &p)));
                let Some(now) = found else {
                    return Outcome::Rejected(Value::Null);
                };
                let numeric = |s: &str| s.trim().parse::<f64>().is_ok();
                if same_text(Some(want), now.as_deref()) {
                    Outcome::Same
                } else if now.as_deref().is_some_and(numeric)
                    && numeric(want)
                    && !same_text(old.as_deref(), now.as_deref())
                {
                    Outcome::Adjusted(json!(now))
                } else {
                    Outcome::Rejected(json!(now))
                }
            }
            (Expect::Surge { route, depth }, Doc::Xml(d)) => match (depth, route.depth_in(d)) {
                (Some(want), Some(now)) if close(*want, now) => Outcome::Same,
                (None, None) => Outcome::Same,
                (_, now) => Outcome::Rejected(json!(now)),
            },
            _ => Outcome::Rejected(Value::Null),
        }
    }
}

impl StateEdit {
    /// 書き換えた状態を `plugin` に読ませ、保存し直したものに残っているかを確かめる([`Self::verify`])
    pub fn try_on(&self, plugin: &mut ClapPlugin) -> Result<Vec<Value>, ClapError> {
        plugin.load_state(&self.bytes)?;
        plugin.poll();
        let first = self.verify(&plugin.save_state()?);
        if first.is_ok() || !settle(plugin) {
            return first;
        }
        self.verify(&plugin.save_state()?)
    }

    /// プラグインに読ませて保存し直した状態 `saved` に、書き換えが残っているかを確かめる。
    /// 残っていなければエラー。プラグインが値を直した(範囲に収めた)ものは一覧で返す
    pub fn verify(&self, saved: &[u8]) -> Result<Vec<Value>, ClapError> {
        let unreadable =
            || fail("プラグインが保存し直した状態を読めないので、編集を取りやめました");
        let p = locate(saved).ok_or_else(unreadable)?;
        let text = p.text(saved).ok_or_else(unreadable)?;
        let view = p.kind.view(&text);
        let doc = Doc::parse(p.kind, &view)?;
        let mut adjusted = Vec::new();
        for e in &self.expects {
            match e.check(&doc) {
                Outcome::Same => {}
                Outcome::Adjusted(v) => adjusted.push(json!({ "at": e.place(), "actual": v })),
                Outcome::Rejected(v) => {
                    return Err(fail(format!(
                        "プラグインが編集を受け付けませんでした: {}(読ませた後の値 {v})。名前と値を確かめてください",
                        e.place()
                    )))
                }
            }
        }
        Ok(adjusted)
    }
}

/// 無音のブロックを少し流す。状態を音声の処理の中で受け取るプラグイン(一度鳴らした後の Surge XT など)があるため。
/// 使用中・動かせないときは何もせず false
pub(crate) fn settle(plugin: &mut ClapPlugin) -> bool {
    if plugin.is_active() {
        return false;
    }
    let Ok(mut proc) = plugin.activate(48_000.0) else {
        return false;
    };
    for _ in 0..8 {
        proc.clear_input(512);
        proc.process(512, &[]);
    }
    proc.stop();
    plugin.deactivate(proc);
    plugin.poll();
    true
}

// ---- 引数 ----

/// 引数の読み取り(形の違うものは黙って捨てず、エラーにする)
struct Args<'a>(&'a Map<String, Value>);

impl<'a> Args<'a> {
    /// 知らない名前があればエラー
    fn new(map: &'a Map<String, Value>, known: &[&str]) -> Result<Self, String> {
        match map.keys().find(|k| !known.contains(&k.as_str())) {
            Some(k) => Err(format!(
                "params に知らない項目があります: {k}(使えるもの: {})",
                known.join("・")
            )),
            None => Ok(Args(map)),
        }
    }

    fn get(&self, key: &str) -> Option<&'a Value> {
        self.0.get(key).filter(|v| !v.is_null())
    }

    fn str(&self, key: &str) -> Result<Option<&'a str>, String> {
        self.get(key)
            .map(|v| {
                v.as_str()
                    .ok_or_else(|| format!("{key} は文字で指定してください"))
            })
            .transpose()
    }

    fn need_str(&self, key: &str) -> Result<&'a str, String> {
        self.str(key)?
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| format!("params に {key} を指定してください"))
    }

    /// 範囲の中の数
    fn num(&self, key: &str, min: f64, max: f64) -> Result<Option<f64>, String> {
        self.get(key)
            .map(|v| {
                v.as_f64()
                    .filter(|x| (min..=max).contains(x))
                    .ok_or_else(|| format!("{key} は {min}〜{max} の数で指定してください: {v}"))
            })
            .transpose()
    }

    /// 1 から `max` までの番号
    fn index(&self, key: &str, max: usize) -> Result<Option<usize>, String> {
        self.get(key)
            .map(|v| {
                v.as_u64()
                    .and_then(|n| usize::try_from(n).ok())
                    .filter(|n| (1..=max).contains(n))
                    .ok_or_else(|| format!("{key} は 1〜{max} の番号で指定してください: {v}"))
            })
            .transpose()
    }

    fn flag(&self, key: &str) -> Result<Option<bool>, String> {
        self.get(key)
            .map(|v| {
                v.as_bool()
                    .ok_or_else(|| format!("{key} は true か false で指定してください"))
            })
            .transpose()
    }

    /// `patch` の `set`(場所 → 値)
    fn set(&self) -> Result<&'a Map<String, Value>, String> {
        let m = self
            .get("set")
            .and_then(Value::as_object)
            .ok_or("params に set({場所: 値})を指定してください")?;
        if m.is_empty() || m.len() > MAX_PATCH {
            return Err(format!("set は 1〜{MAX_PATCH} 個にしてください"));
        }
        Ok(m)
    }
}

/// 1 度に書き換えられる数
const MAX_PATCH: usize = 200;

/// 名前の比較のために、小文字にして空白と - を _ にする
fn snake(s: &str) -> String {
    s.trim().to_lowercase().replace([' ', '-'], "_")
}

/// エラーに添える、`name` に似た候補(語の一致が多い順に 8 個まで)
fn similar<'a>(name: &str, all: impl Iterator<Item = &'a str>) -> String {
    let name = snake(name);
    let words: Vec<&str> = name.split('_').filter(|w| w.len() > 1).collect();
    let mut scored: Vec<(usize, &str)> = all
        .map(|k| (words.iter().filter(|w| k.contains(**w)).count(), k))
        .filter(|(n, _)| *n > 0)
        .collect();
    scored.sort_by_key(|(n, k)| (std::cmp::Reverse(*n), k.len()));
    let list: Vec<&str> = scored.into_iter().take(8).map(|(_, k)| k).collect();
    if list.is_empty() {
        String::new()
    } else {
        format!("(近いもの: {})", list.join("・"))
    }
}

#[cfg(test)]
mod tests;
