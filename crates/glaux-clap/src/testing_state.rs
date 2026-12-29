//! 試験用: Vital の状態と同じ形の JSON と、それを受け取る側の振る舞い。
//! Vital を入れなくても、状態の書き換え・`.vital` の読み込みを端から端まで試験できる。

use serde_json::{json, Value};

/// 初期化した Vital の状態(配線は無し、LFO は全部三角、オシレーター 1 とフィルター 1 だけが入っている)
pub fn vital_json() -> Value {
    let mut s = serde_json::Map::new();
    let mut put = |k: String, v: f64| s.insert(k, json!(v));
    for i in 1..=3 {
        put(format!("osc_{i}_on"), f64::from(u8::from(i == 1)));
        for (k, v) in [
            ("level", 0.70710676908493),
            ("transpose", 0.0),
            ("tune", 0.0),
            ("wave_frame", 0.0),
            ("unison_voices", 1.0),
        ] {
            put(format!("osc_{i}_{k}"), v);
        }
    }
    for i in 1..=2 {
        put(format!("filter_{i}_on"), f64::from(u8::from(i == 1)));
        for (k, v) in [("cutoff", 60.0), ("resonance", 0.5), ("model", 0.0)] {
            put(format!("filter_{i}_{k}"), v);
        }
        put(format!("filter_{i}_osc1_input"), 1.0);
    }
    for k in ["chorus", "distortion", "reverb", "sample"] {
        put(format!("{k}_on"), 0.0);
    }
    for i in 1..=8 {
        for (k, v) in [
            ("frequency", 1.0),
            ("sync", 1.0),
            ("tempo", 7.0),
            ("sync_type", 0.0),
            ("phase", 0.0),
            ("delay_time", 0.0),
            ("fade_time", 0.0),
            ("stereo", 0.0),
        ] {
            put(format!("lfo_{i}_{k}"), v);
        }
    }
    for i in 1..=64 {
        for k in ["amount", "bipolar", "stereo", "power", "bypass"] {
            put(format!("modulation_{i}_{k}"), 0.0);
        }
    }
    let empty = json!({ "source": "", "destination": "" });
    let triangle = json!({
        "name": "Triangle", "num_points": 3, "points": [0.0, 1.0, 0.5, 0.0, 1.0, 1.0],
        "powers": [0.0, 0.0, 0.0], "smooth": false,
    });
    s.insert("modulations".into(), Value::from(vec![empty; 64]));
    s.insert("lfos".into(), Value::from(vec![triangle; 8]));
    s.insert(
        "wavetables".into(),
        Value::from(vec![vital_table("Init", 1); 3]),
    );
    json!({
        "author": "Glaux", "comments": "", "preset_name": "Init", "preset_style": "",
        "synth_version": "1.5.5", "settings": s, "tuning": { "name": "" },
    })
}

/// Vital のウェーブテーブル(`.vitaltable`)
pub fn vital_table(name: &str, frames: usize) -> Value {
    let keyframes: Vec<Value> = (0..frames)
        .map(|i| json!({ "position": i, "wave_data": "AAAAAAAAgD8=" }))
        .collect();
    json!({
        "author": "", "full_normalize": true, "name": name, "remove_all_dc": true,
        "version": "1.5.5",
        "groups": [{ "components": [{
            "interpolation": 1, "interpolation_style": 1, "type": "Wave Source",
            "keyframes": keyframes,
        }] }],
    })
}

/// Vital が保存する形(JSON の後ろに NUL)
pub fn vital_state(v: &Value) -> Vec<u8> {
    let mut b = v.to_string().into_bytes();
    b.push(0);
    b
}

/// Vital の受け取り方をまねる: 読めないものは黙って無視し(None)、知らないソース・宛先の配線は捨て、
/// 量を範囲に収め、小数を 32 ビットに丸める
pub(crate) fn accept(bytes: &[u8]) -> Option<Vec<u8>> {
    let end = bytes.iter().position(|c| *c == 0).unwrap_or(bytes.len());
    let mut v: Value = serde_json::from_slice(&bytes[..end]).ok()?;
    let s = v.get_mut("settings")?.as_object_mut()?;
    let known: Vec<String> = s.keys().cloned().collect();
    for m in s.get_mut("modulations")?.as_array_mut()? {
        let get = |k: &str| m[k].as_str().unwrap_or("").to_owned();
        let source = get("source");
        let ok = ["lfo_", "env_", "macro_control_", "random_"]
            .iter()
            .any(|p| source.starts_with(p))
            || ["velocity", "note", "mod_wheel"].contains(&source.as_str());
        // つなげられないつまみもある
        let to = get("destination");
        if !ok || !known.contains(&to) || to.ends_with("_on") {
            *m = json!({ "source": "", "destination": "" });
        }
    }
    for (k, x) in s.iter_mut() {
        if let Some(n) = x.as_f64() {
            let n = if k.starts_with("modulation_") && k.ends_with("_amount") {
                n.clamp(-1.0, 1.0)
            } else {
                n
            };
            *x = json!(f64::from(n as f32));
        }
    }
    Some(vital_state(&v))
}
