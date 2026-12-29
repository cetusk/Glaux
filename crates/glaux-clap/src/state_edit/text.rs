//! JSON・XML の文字の一部だけを差し替える部品。
//!
//! 読み取って書き直すと、キーの順・数の書き方・空白が変わる。プラグインの状態は他人の形式なので、
//! 触った所のほかは 1 バイトも変えないよう、値の範囲を見つけてそこだけを置き換える。

use roxmltree::{Document, Node};
use serde_json::Value;
use std::borrow::Cow;
use std::ops::Range;

// ---- JSON ----

/// JSON ポインタ(`/settings/lfos/0/name`)を部分に分ける
pub(crate) fn pointer(path: &str) -> Result<Vec<String>, String> {
    let rest = path
        .strip_prefix('/')
        .ok_or_else(|| format!("JSON の場所は / で始めてください(例 /settings/volume): {path}"))?;
    Ok(rest
        .split('/')
        .map(|s| s.replace("~1", "/").replace("~0", "~"))
        .collect())
}

/// 部分の並びを JSON ポインタに戻す
pub(crate) fn pointer_text(path: &[String]) -> String {
    path.iter()
        .map(|s| format!("/{}", s.replace('~', "~0").replace('/', "~1")))
        .collect()
}

fn skip_ws(b: &[u8], mut i: usize) -> usize {
    while b.get(i).is_some_and(u8::is_ascii_whitespace) {
        i += 1;
    }
    i
}

/// `i` の `"` から始まる文字列の終わり(閉じる `"` の次)
fn string_end(b: &[u8], i: usize) -> Option<usize> {
    let mut i = i + 1;
    loop {
        match b.get(i)? {
            b'"' => return Some(i + 1),
            b'\\' => i += 2,
            _ => i += 1,
        }
    }
}

/// `i` から始まる値の終わり
fn value_end(b: &[u8], i: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut i = i;
    loop {
        match b.get(i)? {
            b'"' => i = string_end(b, i)?,
            b'{' | b'[' => {
                depth += 1;
                i += 1;
            }
            b'}' | b']' => {
                depth = depth.checked_sub(1)?;
                i += 1;
            }
            b',' | b':' | b' ' | b'\t' | b'\r' | b'\n' => i += 1,
            _ => {
                while b.get(i).is_some_and(|c| {
                    !matches!(c, b',' | b'}' | b']' | b' ' | b'\t' | b'\r' | b'\n')
                }) {
                    i += 1;
                }
            }
        }
        if depth == 0 {
            return Some(i);
        }
    }
}

/// 入れ物の中で見つかったもの
enum Found {
    Value(usize),
    /// 無い。足すならここへ(入れ物が空なら true)
    Missing(usize, bool),
}

/// `at` の入れ物(オブジェクト・配列)の中の `key` を探す
fn member(b: &[u8], at: usize, key: &str) -> Result<Found, String> {
    let broken = || "JSON の形が読めません".to_owned();
    let is_object = match b.get(at) {
        Some(b'{') => true,
        Some(b'[') => false,
        _ => return Err(format!("「{key}」の親は、中に値を持てません")),
    };
    let index = if is_object {
        0
    } else {
        key.parse::<usize>()
            .map_err(|_| format!("配列の番号(0 から)を指定してください: {key}"))?
    };
    let mut i = skip_ws(b, at + 1);
    let mut last = at + 1;
    let mut n = 0;
    while !matches!(b.get(i), Some(b'}' | b']')) {
        let hit = if is_object {
            let end = string_end(b, i).ok_or_else(broken)?;
            let name: String = serde_json::from_slice(&b[i..end]).map_err(|_| broken())?;
            i = skip_ws(b, end);
            if b.get(i) != Some(&b':') {
                return Err(broken());
            }
            i = skip_ws(b, i + 1);
            name == key
        } else {
            n == index
        };
        if hit {
            return Ok(Found::Value(i));
        }
        last = value_end(b, i).ok_or_else(broken)?;
        i = skip_ws(b, last);
        n += 1;
        match b.get(i) {
            Some(b',') => i = skip_ws(b, i + 1),
            Some(b'}' | b']') => {}
            _ => return Err(broken()),
        }
    }
    if !is_object && index != n {
        return Err(format!("配列の番号が範囲の外です: {index}(個数 {n})"));
    }
    Ok(Found::Missing(last, n == 0))
}

/// `path` の値を `value` に差し替える。最後のキーが無ければ足す(途中のキーが無ければエラー)
pub(crate) fn set_json(text: &str, path: &[String], value: &Value) -> Result<String, String> {
    let b = text.as_bytes();
    let new = serde_json::to_string(value).map_err(|e| e.to_string())?;
    let mut at = skip_ws(b, 0);
    for (i, key) in path.iter().enumerate() {
        at = match member(b, at, key)? {
            Found::Value(v) => v,
            Found::Missing(insert, empty) if i + 1 == path.len() => {
                // 配列の親なら番号は書かない
                let is_array = b.get(at) == Some(&b'[');
                let name = if is_array {
                    String::new()
                } else {
                    format!("{}:", Value::from(key.as_str()))
                };
                let comma = if empty { "" } else { "," };
                return Ok(splice(text, insert..insert, &format!("{comma}{name}{new}")));
            }
            Found::Missing(..) => {
                return Err(format!(
                    "場所が見つかりません: {}",
                    pointer_text(&path[..=i])
                ))
            }
        };
    }
    let end = value_end(b, at).ok_or("JSON の形が読めません")?;
    Ok(splice(text, at..end, &new))
}

/// `r` を `new` に置き換える
fn splice(text: &str, r: Range<usize>, new: &str) -> String {
    let mut out = String::with_capacity(text.len() + new.len());
    out.push_str(&text[..r.start]);
    out.push_str(new);
    out.push_str(&text[r.end..]);
    out
}

// ---- XML ----

/// 要素の選び方
#[derive(Clone, Debug, PartialEq)]
enum Pick {
    /// 同じ名前のうちの何番目か(1 から)
    Nth(usize),
    /// 属性がこの値のもの
    Attr(String, String),
}

/// 読み解くための XML。JUCE は、バイト列の属性を `base64:名前` と書く(名前空間の宣言が無く、XML としては読めない)
/// ので、同じ長さの `base64_名前` にして読む
pub fn xml_view(t: &str) -> Cow<'_, str> {
    if t.contains(" base64:") {
        Cow::Owned(t.replace(" base64:", " base64_"))
    } else {
        Cow::Borrowed(t)
    }
}

/// XML の中の場所: `PARAM[@id="cutoff"]@value`・`Group[2]/Item@x`。`@` が無ければ要素の中の文字、
/// `@` から始まれば根の属性
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct XmlPath {
    steps: Vec<(String, Pick)>,
    pub attr: Option<String>,
}

impl XmlPath {
    pub fn parse(path: &str) -> Result<Self, String> {
        let bad = || {
            format!(
                "XML の場所を読めません: {path}(例 PARAM[@id=\"cutoff\"]@value、Group[2]/Item@x)"
            )
        };
        // 角かっこの中の / と @ は区切りにしない
        let (mut parts, mut cur, mut inside) = (Vec::new(), String::new(), false);
        let mut attr = None;
        for c in path.trim().trim_start_matches('/').chars() {
            match c {
                '[' if !inside => inside = true,
                ']' if inside => inside = false,
                '/' if !inside && attr.is_none() => {
                    parts.push(std::mem::take(&mut cur));
                    continue;
                }
                '@' if !inside && attr.is_none() => {
                    attr = Some(String::new());
                    continue;
                }
                _ => {}
            }
            attr.as_mut().unwrap_or(&mut cur).push(c);
        }
        if !cur.is_empty() {
            parts.push(cur);
        }
        if inside
            || (parts.is_empty() && attr.is_none())
            || attr.as_ref().is_some_and(|a| !is_name(a))
        {
            return Err(bad());
        }
        let steps = parts
            .iter()
            .map(|p| {
                let (tag, pick) = match p.split_once('[') {
                    None => (p.as_str(), Pick::Nth(1)),
                    Some((tag, rest)) => {
                        let rest = rest.strip_suffix(']')?;
                        let pick = match rest.strip_prefix('@') {
                            Some(cond) => {
                                let (k, v) = cond.split_once('=')?;
                                let v = v.trim().trim_matches(['"', '\'']);
                                Pick::Attr(k.trim().to_owned(), v.to_owned())
                            }
                            None => Pick::Nth(rest.trim().parse().ok().filter(|n| *n > 0)?),
                        };
                        (tag, pick)
                    }
                };
                is_name(tag).then(|| (tag.to_owned(), pick))
            })
            .collect::<Option<Vec<_>>>()
            .ok_or_else(bad)?;
        Ok(XmlPath { steps, attr })
    }

    /// 指す要素。先頭の名前は根でも根の子でもよい。1 段だけなら、どの深さにあっても見つける
    pub fn find<'a, 'i>(&self, doc: &'a Document<'i>) -> Option<Node<'a, 'i>> {
        let root = doc.root_element();
        let steps = match self.steps.split_first() {
            Some(((tag, _), rest)) if tag == root.tag_name().name() => rest,
            _ => &self.steps[..],
        };
        let mut at = root;
        for (i, (tag, pick)) in steps.iter().enumerate() {
            at = match choose(at.children(), tag, pick) {
                Some(n) => n,
                None if i == 0 && steps.len() == 1 => choose(root.descendants(), tag, pick)?,
                None => return None,
            };
        }
        Some(at)
    }
}

fn is_name(s: &str) -> bool {
    !s.is_empty()
        && !s
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '\'' | '=' | '&' | '/'))
}

fn choose<'a, 'i: 'a>(
    nodes: impl Iterator<Item = Node<'a, 'i>>,
    tag: &str,
    pick: &Pick,
) -> Option<Node<'a, 'i>> {
    let mut same = nodes.filter(|n| n.is_element() && n.tag_name().name() == tag);
    match pick {
        Pick::Nth(n) => same.nth(n - 1),
        Pick::Attr(k, v) => same.find(|n| n.attribute(k.as_str()) == Some(v.as_str())),
    }
}

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\n' | '\r' | '\t' => out.push_str(&format!("&#{};", c as u32)),
            // XML に書けない文字は落とす
            c if (c as u32) < 0x20 => {}
            c => out.push(c),
        }
    }
    out
}

/// 開始タグの終わり(`>` の次)と、中身の無い形(`/>`)か
fn open_tag(text: &str, node: Node) -> Option<(usize, bool)> {
    let b = text.as_bytes();
    let mut i = node.range().start + 1;
    let mut quote = None;
    loop {
        let c = *b.get(i)?;
        match (quote, c) {
            (Some(q), _) if q == c => quote = None,
            (None, b'"' | b'\'') => quote = Some(c),
            (None, b'>') => return Some((i + 1, b[i - 1] == b'/')),
            _ => {}
        }
        i += 1;
    }
}

const BROKEN_XML: &str = "XML の形が読めません";

/// 属性を書き換える(無ければ足す)
pub(crate) fn set_attr(text: &str, node: Node, name: &str, value: &str) -> Result<String, String> {
    if let Some(a) = node.attribute_node(name) {
        return Ok(splice(text, a.range_value(), &escape(value)));
    }
    let (end, closed) = open_tag(text, node).ok_or(BROKEN_XML)?;
    let mut at = end - if closed { 2 } else { 1 };
    while text.as_bytes()[at - 1].is_ascii_whitespace() {
        at -= 1;
    }
    Ok(splice(
        text,
        at..at,
        &format!(" {name}=\"{}\"", escape(value)),
    ))
}

/// 要素の中の文字を書き換える(子の要素があればエラー)
pub(crate) fn set_text(text: &str, node: Node, value: &str) -> Result<String, String> {
    if node.children().any(|c| c.is_element()) {
        return Err(format!(
            "<{}> は子の要素を持つので、中の文字は書き換えられません(属性なら …@名前)",
            node.tag_name().name()
        ));
    }
    let (end, closed) = open_tag(text, node).ok_or(BROKEN_XML)?;
    if closed {
        return open_up(text, node, end, &escape(value));
    }
    let close = text[..node.range().end].rfind("</").ok_or(BROKEN_XML)?;
    Ok(splice(text, end..close, &escape(value)))
}

/// 中身の無い形(`<x/>`)を開いて `inner` を入れる
fn open_up(text: &str, node: Node, end: usize, inner: &str) -> Result<String, String> {
    let b = text.as_bytes();
    let from = node.range().start + 1;
    let len = b[from..]
        .iter()
        .position(|c| c.is_ascii_whitespace() || matches!(c, b'/' | b'>'))
        .ok_or(BROKEN_XML)?;
    let tag = &text[from..from + len];
    Ok(splice(text, end - 2..end, &format!(">{inner}</{tag}>")))
}

/// 子の要素を先頭に足す
pub(crate) fn add_child(text: &str, node: Node, child: &str) -> Result<String, String> {
    let (end, closed) = open_tag(text, node).ok_or(BROKEN_XML)?;
    if closed {
        open_up(text, node, end, child)
    } else {
        Ok(splice(text, end..end, child))
    }
}

/// 要素を取り除く
pub(crate) fn remove_node(text: &str, node: Node) -> String {
    splice(text, node.range(), "")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn set(text: &str, path: &str, v: Value) -> Result<String, String> {
        set_json(text, &pointer(path).unwrap(), &v)
    }

    #[test]
    fn json_edits_touch_only_the_value() {
        let t = r#"{ "b": 1.0, "a" : {"x":[1, {"y":"}\"]"} ], "z":{}} , "e":[] }"#;
        assert_eq!(
            set(t, "/b", json!(2.5)).unwrap(),
            r#"{ "b": 2.5, "a" : {"x":[1, {"y":"}\"]"} ], "z":{}} , "e":[] }"#
        );
        assert_eq!(
            set(t, "/a/x/1/y", json!("é\"")).unwrap(),
            r#"{ "b": 1.0, "a" : {"x":[1, {"y":"é\""} ], "z":{}} , "e":[] }"#
        );
        // 無いキー・配列の末尾は足す
        for (path, want) in [
            ("/new", json!({"p": [1]})),
            ("/a/z/k", json!({"p": [1]})),
            ("/a/x/2", json!({"p": [1]})),
            ("/e/0", json!({"p": [1]})),
        ] {
            let s = set(t, path, want.clone()).unwrap();
            let v: Value = serde_json::from_str(&s).unwrap();
            assert_eq!(v.pointer(path), Some(&want), "{path}: {s}");
        }
        for path in ["/no/x", "/b/x", "/a/x/9", "/a/x/k"] {
            assert!(set(t, path, json!(1)).is_err(), "{path}");
        }
        assert!(pointer("b").is_err());
        assert_eq!(pointer("/a~1b/c~0d").unwrap(), ["a/b", "c~d"]);
        assert_eq!(pointer_text(&["a/b".into(), "c~d".into()]), "/a~1b/c~0d");
    }

    #[test]
    fn broken_json_is_an_error_not_a_panic() {
        let t = r#"{"a":{"b":[1,"x\\"]},"c":true}"#;
        for n in 0..t.len() {
            for p in ["/a/b/1", "/c", "/d"] {
                let _ = set(&t[..n], p, json!(1));
            }
        }
    }

    const X: &str = r#"<?xml version="1.0"?><S a="1"><P id="cut/off" value="0.5"/><P id="r"  value='x&amp;y' /><G><P id="d">t</P></G></S>"#;

    fn with(path: &str, f: impl Fn(&Document, Node) -> Result<String, String>) -> String {
        let doc = Document::parse(X).unwrap();
        let p = XmlPath::parse(path).unwrap();
        let s = f(&doc, p.find(&doc).unwrap()).unwrap();
        Document::parse(&s).unwrap();
        s
    }

    #[test]
    fn xml_edits_touch_only_the_place() {
        let s = with("P[@id=\"cut/off\"]@value", |_, n| {
            set_attr(X, n, "value", "a<\"b")
        });
        assert_eq!(s, X.replace("0.5", "a&lt;&quot;b"));
        let s = with("S/P[2]", |_, n| set_attr(X, n, "value", "2"));
        assert_eq!(s, X.replace("x&amp;y", "2"));
        let s = with("P[2]", |_, n| set_attr(X, n, "new", "1"));
        assert_eq!(s, X.replace("'x&amp;y' />", "'x&amp;y' new=\"1\" />"));
        // 1 段だけなら深い所でも見つかる
        let s = with("P[@id=d]", |_, n| set_text(X, n, "u&"));
        assert_eq!(s, X.replace(">t<", ">u&amp;<"));
        let s = with("P[1]", |_, n| add_child(X, n, "<m/>"));
        assert_eq!(s, X.replace("\"0.5\"/>", "\"0.5\"><m/></P>"));
        let s = with("G", |_, n| add_child(X, n, "<m/>"));
        assert_eq!(s, X.replace("<G>", "<G><m/>"));
        let s = with("G", |_, n| Ok(remove_node(X, n)));
        assert_eq!(s, X.replace("<G><P id=\"d\">t</P></G>", ""));
        for bad in ["", "@", "P[", "P[0]", "P[@id]", "a b", "P@", "P@a=b"] {
            assert!(XmlPath::parse(bad).is_err(), "{bad}");
        }
        let doc = Document::parse(X).unwrap();
        for none in ["Q", "G/Q", "P[9]", "P[@id=zz]"] {
            assert!(XmlPath::parse(none).unwrap().find(&doc).is_none(), "{none}");
        }
    }
}
