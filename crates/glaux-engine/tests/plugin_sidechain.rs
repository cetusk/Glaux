//! プラグインのエフェクトの外部サイドチェイン(`fx/<id>/source`)が、描き出しで効くこと。
//! プラグインは glaux-clap の試験用の偽のもの(キーの音量で入力を沈める VST3)。

use glaux_clap::testing::{ducker_info, DUCKER_ID};
use glaux_core::{
    Clip, ClipContent, ClipId, Command, Effect, FxId, Note, NoteId, ParamPath, ParamValue,
    PluginSource, Project, Tick, Track, TrackId, TrackKind,
};
use glaux_engine::data::build_playback_data;
use glaux_engine::export::render_project;
use glaux_engine::SampleBank;

const SR: f64 = 48_000.0;

fn note(pos: u64, dur: u64, pitch: u8) -> Note {
    Note {
        locked: false,
        id: NoteId::new(),
        pos: Tick(pos),
        dur: Tick(dur),
        pitch,
        vel: 110,
        articulation: Default::default(),
        pitch_curve: vec![],
        glide_ms: None,
        vibrato: None,
        volume_curve: vec![],
        brightness_curve: vec![],
        condition: None,
    }
}

fn track(name: &str, notes: &[(u64, u64, u8)]) -> Track {
    let mut t = Track::new(TrackId::new(), name, TrackKind::Midi);
    let mut clip = Clip::new_midi(ClipId::new(), name, Tick(0), Tick(3840));
    if let ClipContent::Midi { notes: n, .. } = &mut clip.content {
        *n = notes
            .iter()
            .map(|&(pos, dur, pitch)| note(pos, dur, pitch))
            .collect();
    }
    t.clips.push(clip);
    t
}

fn ducker() -> Effect {
    let mut e = Effect::builtin(FxId::new(), "");
    e.source = PluginSource::Clap {
        plugin_id: DUCKER_ID.into(),
        state: None,
    };
    e
}

/// 2 秒の長い音(0 番。偽のプラグインを挿してある)と、後ろの 1 秒だけ鳴るキー(1 番。聞こえない音量)
fn song() -> Project {
    glaux_engine::plugins::add_plugin_for_test(ducker_info());
    let mut p = Project::new("t");
    let mut pad = track("Pad", &[(0, 3840, 57)]);
    pad.effects.push(ducker());
    let mut key = track("Kick", &[(1920, 1920, 45)]);
    // キーはフェーダーの前の音なので、音量を下げても効く
    key.volume_db = -150.0;
    p.tracks = vec![pad, key];
    p
}

/// サイドチェインの元を選ぶ編集(内蔵のエフェクトと同じ set_param)
fn set_source(p: &Project, on: usize, from: &TrackId) -> Command {
    Command::SetParam {
        track: p.tracks[on].id.clone(),
        path: ParamPath::effect(p.tracks[on].effects[0].id.clone(), "source"),
        value: ParamValue::Enum(from.to_string()),
    }
}

/// 前半(キーが無い)と後半(キーがある)の音量
fn halves(p: &Project) -> (f32, f32) {
    let y = render_project(p, SR, &SampleBank::default()).unwrap();
    let rms = |x: &[f32]| (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt();
    // 左右の並び。0.3〜0.9 秒と 1.3〜1.9 秒
    let at = |s: f64| (s * SR) as usize * 2;
    (rms(&y[at(0.3)..at(0.9)]), rms(&y[at(1.3)..at(1.9)]))
}

#[test]
fn set_param_source_ducks_the_plugin_and_undoes() {
    let mut p = song();
    let before = p.clone();
    let (a, b) = halves(&p);
    assert!(a > 0.01 && b > a * 0.7, "元を選ばなければ沈まない: {a} {b}");
    let key = p.tracks[1].id.clone();
    let done = p.apply(&set_source(&p, 0, &key)).unwrap();
    let (a2, b2) = halves(&p);
    assert!((a2 - a).abs() < a * 1e-3, "キーの無い所は同じ: {a} {a2}");
    assert!(b2 < b * 0.5, "キーのある所は沈む: {b} → {b2}");
    // 元のトラックをミュートすると、沈まない
    let mut muted = p.clone();
    muted.tracks[1].mute = true;
    let (_, b3) = halves(&muted);
    assert!((b3 - b).abs() < b * 1e-3, "{b} {b3}");
    p.apply(&done.inverse).unwrap();
    assert_eq!(p, before);
}

#[test]
fn the_key_still_plays_when_the_ducked_track_is_soloed() {
    let mut p = song();
    let key = p.tracks[1].id.clone();
    p.apply(&set_source(&p, 0, &key)).unwrap();
    let want = halves(&p);
    p.tracks[1].volume_db = 0.0;
    p.tracks[0].solo = true;
    let data = build_playback_data(&p, SR, &SampleBank::default());
    assert!(!data.tracks[1].audible && data.tracks[1].key_only);
    let got = halves(&p);
    assert!(
        (got.0 - want.0).abs() < 1e-3 && (got.1 - want.1).abs() < 1e-3,
        "ソロでも同じに沈み、キーは混ざらない: {want:?} {got:?}"
    );
    // 外したエフェクトの元は鳴らさない
    p.tracks[0].effects[0].bypass = true;
    let data = build_playback_data(&p, SR, &SampleBank::default());
    assert!(!data.tracks[1].plays());
}

#[test]
fn buses_the_master_and_loops_of_keys_work() {
    // キーのトラックを、バスにまとめて使う
    let mut p = song();
    let mut bus = Track::new(TrackId::new(), "Drums", TrackKind::Bus);
    bus.volume_db = -150.0;
    p.tracks[1].volume_db = 0.0;
    p.tracks[1].output = Some(bus.id.clone());
    let bus_id = bus.id.clone();
    p.tracks.push(bus);
    let (_, open) = halves(&p);
    p.apply(&set_source(&p, 0, &bus_id)).unwrap();
    let (_, ducked) = halves(&p);
    assert!(
        ducked < open * 0.5,
        "バスの音がキーになる: {open} → {ducked}"
    );

    // マスターに挿したもの
    let mut p = song();
    let mut fx = p.tracks[0].effects.remove(0);
    fx.params.insert(
        "source".into(),
        ParamValue::Enum(p.tracks[1].id.to_string()),
    );
    p.master.effects.push(fx);
    let (a, b) = halves(&p);
    assert!(b < a * 0.5, "{a} {b}");

    // 互いをキーにしても止まらず、有限の音になる
    let mut p = song();
    p.tracks[1].effects.push(ducker());
    let ids = [p.tracks[0].id.clone(), p.tracks[1].id.clone()];
    p.apply(&set_source(&p, 0, &ids[1])).unwrap();
    p.apply(&set_source(&p, 1, &ids[0])).unwrap();
    let (a, b) = halves(&p);
    assert!(a.is_finite() && b < a * 0.5, "{a} {b}");
    // バスとバスの輪(片方は 1 ブロック前の音になる)
    let mut p = song();
    for name in ["A", "B"] {
        let mut bus = Track::new(TrackId::new(), name, TrackKind::Bus);
        bus.effects.push(ducker());
        p.tracks.push(bus);
    }
    let (pad_to, key_to) = (p.tracks[2].id.clone(), p.tracks[3].id.clone());
    p.tracks[0].output = Some(pad_to.clone());
    p.tracks[1].output = Some(key_to.clone());
    p.tracks[1].volume_db = 0.0;
    p.tracks[3].volume_db = -150.0;
    let (_, open) = halves(&p);
    p.apply(&set_source(&p, 2, &key_to)).unwrap();
    p.apply(&set_source(&p, 3, &pad_to)).unwrap();
    let (_, ducked) = halves(&p);
    assert!(ducked < open * 0.5, "{open} → {ducked}");
}
