//! 中身が JSON・XML だが、決まりを知らないプラグイン(JUCE で作られた多くのプラグインなど)の状態。
//! 構造の要約・項目の検索と、場所を指定した値の書き換えだけを行う。

use super::text::{self, pointer, pointer_text, XmlPath};
use super::{Args, Edited, Expect};
use roxmltree::{Document, Node};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

/// 絞り込みで返す数の上限
const MAX_HITS: usize = 60;
/// 返す文字の長さの上限(埋め込まれた音声などを返さない)
const MAX_TEXT: usize = 120;

fn short(s: &str) -> Value {
    if s.chars().count() <= MAX_TEXT {
        json!(s)
    } else {
        let head: String = s.chars().take(MAX_TEXT).collect();
        json!(format!("{head}…({} 文字)", s.chars().count()))
    }
}

/// 値の短い説明
pub(super) fn brief(v: &Value) -> Value {
    match v {
        Value::Object(m) => json!({ "type": "object", "keys": m.len() }),
        Value::Array(a) => json!({ "type": "array", "length": a.len() }),
        Value::String(s) => short(s),
        _ => v.clone(),
    }
}

// ---- JSON ----

pub(super) fn inspect_json(v: &Value, filter: Option<&str>) -> Value {
    let mut out = json!({ "format": "json" });
    match filter {
        None => {
            let top: Map<String, Value> = v
                .as_object()
                .into_iter()
                .flatten()
                .take(MAX_HITS)
                .map(|(k, v)| (k.clone(), brief(v)))
                .collect();
            out["keys"] = json!(v.as_object().map_or(0, Map::len));
            out["top"] = Value::Object(top);
        }
        Some(f) => {
            let mut hits = Vec::new();
            search_json(v, &mut Vec::new(), &f.to_lowercase(), &mut hits);
            out["truncated"] = json!(hits.len() > MAX_HITS);
            hits.truncate(MAX_HITS);
            out["matches"] = json!(hits);
        }
    }
    out
}

/// 名前(`needle` に / があれば場所の全体)か、短い文字の値が `needle` を含むもの
fn search_json(v: &Value, path: &mut Vec<String>, needle: &str, out: &mut Vec<Value>) {
    if out.len() > MAX_HITS {
        return;
    }
    if let Some(last) = path.last() {
        let hit = last.to_lowercase().contains(needle)
            || (needle.contains('/') && pointer_text(path).to_lowercase().contains(needle))
            || v.as_str()
                .is_some_and(|s| s.len() <= 4 * MAX_TEXT && s.to_lowercase().contains(needle));
        if hit {
            out.push(json!({ "path": pointer_text(path), "value": brief(v) }));
        }
    }
    let mut go = |k: String, v: &Value| {
        path.push(k);
        search_json(v, path, needle, out);
        path.pop();
    };
    match v {
        Value::Object(m) => m.iter().for_each(|(k, v)| go(k.clone(), v)),
        Value::Array(a) => a.iter().enumerate().for_each(|(i, v)| go(i.to_string(), v)),
        _ => {}
    }
}

pub(super) fn patch_json(
    text: &str,
    v: &Value,
    params: &Map<String, Value>,
) -> Result<Edited, String> {
    let mut e = JsonEdit::new(text, v);
    for (path, want) in Args::new(params, &["set"])?.set()? {
        e.set(pointer(path)?, want.clone())?;
    }
    Ok(e.finish(vec![]))
}

/// JSON の書き換えを順に当て、変えた所を控える
pub(super) struct JsonEdit<'a> {
    text: String,
    base: &'a Value,
    changes: Vec<Value>,
    expects: Vec<Expect>,
}

impl<'a> JsonEdit<'a> {
    pub fn new(text: &str, base: &'a Value) -> Self {
        JsonEdit {
            text: text.to_owned(),
            base,
            changes: vec![],
            expects: vec![],
        }
    }

    /// 書き換えて、変えた所・確かめることに載せる
    pub fn set(&mut self, path: Vec<String>, want: Value) -> Result<(), String> {
        let old = self.base.pointer(&pointer_text(&path));
        // 入れ物(中に値を持つもの)を、うっかりただの値で潰さない
        let kind = |v: &Value| (v.is_object(), v.is_array());
        if old.is_some_and(|o| kind(o) != (false, false) && kind(o) != kind(&want)) {
            return Err(format!(
                "{} は中に値を持つので、別の種類の値には変えられません",
                pointer_text(&path)
            ));
        }
        self.changes.push(json!({
            "at": pointer_text(&path),
            "from": old.map(brief),
            "to": brief(&want),
        }));
        self.replace(&path, &want)?;
        self.expect(path, want);
        Ok(())
    }

    /// 書き換えるだけ(変えた所・確かめることには載せない)
    pub fn replace(&mut self, path: &[String], want: &Value) -> Result<(), String> {
        self.text = text::set_json(&self.text, path, want)?;
        Ok(())
    }

    /// 変えた所だけを足す(大きな値を差し替えたときの、名前など)
    pub fn note_change(&mut self, path: &[String], want: Value) {
        let at = pointer_text(path);
        self.changes.push(json!({
            "at": at, "from": self.base.pointer(&at).map(brief), "to": want
        }));
    }

    /// 確かめることだけを足す
    pub fn expect(&mut self, path: Vec<String>, want: Value) {
        let old = self.base.pointer(&pointer_text(&path)).cloned();
        self.expects.push(Expect::Json { path, want, old });
    }

    pub fn finish(self, notes: Vec<String>) -> Edited {
        Edited {
            summary: json!({ "changed": self.changes }),
            text: self.text,
            notes,
            expects: self.expects,
        }
    }
}

// ---- XML ----

/// 要素を指す場所。`id`・`name` の属性で決まるならそれで、だめなら同じ名前の中の番号で書く
fn node_path(n: Node) -> String {
    let mut parts: Vec<String> = n
        .ancestors()
        .filter(|a| a.is_element() && a.parent_element().is_some())
        .map(|a| {
            let tag = a.tag_name().name();
            let siblings = || {
                a.parent_element()
                    .into_iter()
                    .flat_map(|p| p.children())
                    .filter(move |c| c.is_element() && c.tag_name().name() == tag)
            };
            let by = ["id", "name"].iter().find_map(|k| {
                let v = a
                    .attribute(*k)
                    .filter(|v| !v.contains(['"', '[', ']', '\'']))?;
                let same = siblings().filter(|s| s.attribute(*k) == Some(v)).count();
                (same == 1).then(|| format!("{tag}[@{k}=\"{v}\"]"))
            });
            by.unwrap_or_else(|| match siblings().position(|s| s == a) {
                None | Some(0) => tag.to_owned(),
                Some(i) => format!("{tag}[{}]", i + 1),
            })
        })
        .collect();
    if parts.is_empty() {
        parts.push(n.tag_name().name().to_owned());
    }
    parts.reverse();
    parts.join("/")
}

fn attributes(n: Node) -> Value {
    n.attributes()
        .map(|a| (a.name().to_owned(), short(a.value())))
        .collect::<Map<_, _>>()
        .into()
}

fn own_text<'a>(n: Node<'a, '_>) -> Option<&'a str> {
    if n.children().any(|c| c.is_element()) {
        return None;
    }
    n.text().map(str::trim).filter(|t| !t.is_empty())
}

pub(super) fn inspect_xml(d: &Document, filter: Option<&str>) -> Value {
    let root = d.root_element();
    let mut out = json!({ "format": "xml", "root": root.tag_name().name() });
    match filter {
        None => {
            let mut tags: BTreeMap<&str, usize> = BTreeMap::new();
            for n in root.descendants().filter(Node::is_element) {
                *tags.entry(n.tag_name().name()).or_default() += 1;
            }
            out["attributes"] = attributes(root);
            out["tags_total"] = json!(tags.len());
            out["tags"] = json!(tags.into_iter().take(MAX_HITS).collect::<BTreeMap<_, _>>());
            out["children"] = root
                .children()
                .filter(Node::is_element)
                .take(12)
                .map(|n| json!({ "path": node_path(n), "attributes": attributes(n) }))
                .collect();
        }
        Some(f) => {
            let f = f.to_lowercase();
            let has = |s: &str| s.len() <= 4 * MAX_TEXT && s.to_lowercase().contains(&f);
            let hit = |n: &Node| {
                has(n.tag_name().name())
                    || n.attributes().any(|a| has(a.name()) || has(a.value()))
                    || own_text(*n).is_some_and(has)
            };
            let mut hits: Vec<Value> = root
                .descendants()
                .filter(|n| n.is_element() && hit(n))
                .take(MAX_HITS + 1)
                .map(|n| {
                    let mut v = json!({ "path": node_path(n), "attributes": attributes(n) });
                    if let Some(t) = own_text(n) {
                        v["text"] = short(t);
                    }
                    v
                })
                .collect();
            out["truncated"] = json!(hits.len() > MAX_HITS);
            hits.truncate(MAX_HITS);
            out["matches"] = json!(hits);
        }
    }
    out
}

/// 場所の今の値(属性、または要素の中の文字)
pub(super) fn xml_value(n: Node, p: &XmlPath) -> Option<String> {
    match &p.attr {
        Some(a) => n.attribute(a.as_str()).map(str::to_owned),
        None => Some(n.text().unwrap_or("").to_owned()),
    }
}

/// XML に書く形の値
pub(super) fn scalar(path: &str, v: &Value) -> Result<String, String> {
    match v {
        Value::String(s) => Ok(s.clone()),
        Value::Number(n) => Ok(n.to_string()),
        Value::Bool(b) => Ok((*b as u8).to_string()),
        _ => Err(format!("{path} の値は数か文字で指定してください")),
    }
}

pub(super) fn patch_xml(text: &str, params: &Map<String, Value>) -> Result<Edited, String> {
    let mut e = XmlEdit::new(text);
    for (path, v) in Args::new(params, &["set"])?.set()? {
        e.set(path, &scalar(path, v)?)?;
    }
    Ok(e.finish())
}

/// XML の値の書き換えを順に当て、変えた所を控える
pub(super) struct XmlEdit {
    text: String,
    changes: Vec<Value>,
    expects: Vec<Expect>,
}

impl XmlEdit {
    pub fn new(text: &str) -> Self {
        XmlEdit {
            text: text.to_owned(),
            changes: vec![],
            expects: vec![],
        }
    }

    pub fn set(&mut self, path: &str, want: &str) -> Result<(), String> {
        let p = XmlPath::parse(path)?;
        let view = text::xml_view(&self.text);
        let d = Document::parse(&view).map_err(|e| e.to_string())?;
        let n = p.find(&d).ok_or_else(|| {
            format!("場所が見つかりません: {path}(inspect の filter で探してください)")
        })?;
        let old = xml_value(n, &p);
        let next = match &p.attr {
            Some(a) => text::set_attr(&self.text, n, a, want)?,
            None => text::set_text(&self.text, n, want)?,
        };
        drop(d);
        drop(view);
        self.text = next;
        self.changes.push(json!({
            "at": path, "from": old.as_deref().map(short), "to": short(want)
        }));
        self.expects.push(Expect::Xml {
            path: path.to_owned(),
            want: want.to_owned(),
            old,
        });
        Ok(())
    }

    pub fn finish(self) -> Edited {
        Edited {
            text: self.text,
            summary: json!({ "changed": self.changes }),
            notes: vec![],
            expects: self.expects,
        }
    }
}
