//! レンダラの置き場: 書き出し・解析用(曲が使う分だけ)が再生用(上限まで)と同じ音を出し、ずっと小さいこと。
//! 再生用は、金属のレゾネーター・リングモジュレーター・ディスパーサー・周波数シフター・上向きのマルチバンド・
//! 母音とコムのフィルタ・2 倍の速さの歪み・凍らせたリバーブ・アンプのキャビネット・録音スタジオとマイク・生の弦楽器(胴と録音の段)も含めて、鳴らしている間・曲を差し替えたときにオーディオスレッドで確保も解放もしないこと。

use glaux_core::{
    Clip, ClipId, Device, Effect, FxId, NoteId, Project, Tick, Track, TrackId, TrackKind,
};
use glaux_engine::render::{Renderer, Shared};
use glaux_engine::{build_playback_data, plugins, PlaybackData, SampleBank};
use serde_json::json;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::Ordering;
use std::sync::Arc;

/// 数えている間の、このスレッドの確保と解放の回数
struct Counting;
thread_local! {
    static WATCH: Cell<bool> = const { Cell::new(false) };
    static COUNT: Cell<usize> = const { Cell::new(0) };
}
fn note_heap_use() {
    if WATCH.try_with(Cell::get).unwrap_or(false) {
        let _ = COUNT.try_with(|c| c.set(c.get() + 1));
    }
}
// 確保と解放は System にそのまま任せ、回数だけ数える
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        note_heap_use();
        System.alloc(l)
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        note_heap_use();
        System.alloc_zeroed(l)
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        note_heap_use();
        System.realloc(p, l, n)
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        note_heap_use();
        System.dealloc(p, l)
    }
}
#[global_allocator]
static ALLOC: Counting = Counting;

/// `f` の間にこのスレッドがヒープを使った回数
fn heap_uses(f: impl FnOnce()) -> usize {
    COUNT.with(|c| c.set(0));
    WATCH.with(|w| w.set(true));
    f();
    WATCH.with(|w| w.set(false));
    COUNT.with(Cell::get)
}

const SR: f64 = 48_000.0;
const BLOCK: usize = 512;

fn track(name: &str, kind: TrackKind, fx: &[&str]) -> Track {
    let mut t = Track::new(TrackId::new(), name, kind);
    for f in fx {
        t.effects.push(Effect::builtin(FxId::new(), *f));
    }
    t
}

fn playing(name: &str, device: &str, pitches: &[u8], fx: &[&str]) -> Track {
    let mut t = track(name, TrackKind::Midi, fx);
    t.device = Some(Device::builtin(device));
    let mut clip = Clip::new_midi(ClipId::new(), name, Tick(0), Tick(7680));
    let notes = (0..16u64).map(|i| {
        serde_json::from_value(json!({
            "id": NoteId::new(), "pos": i * 480, "dur": 400,
            "pitch": pitches[i as usize % pitches.len()], "vel": 100
        }))
        .unwrap()
    });
    clip.notes_mut().unwrap().extend(notes);
    t.clips.push(clip);
    t
}

/// バス・センド・エフェクトの分岐・オートメーションと、たくさんの種類のエフェクトを通る曲
fn song() -> Project {
    let mut p = Project::new("t");
    let bus = track("Bus", TrackKind::Bus, &["compressor", "eq", "limiter"]);
    let space = track("Space", TrackKind::Bus, &["reverb", "width", "studio_mic"]);
    let mut lead = playing("Lead", "subtractive", &[60, 64, 67], &["chorus", "delay"]);
    // 2 本目のオシレータ(ハードシンク)・PWM・lfsr・音程のエンベロープと、遅延線を置き場から借りるコムのフィルタ
    set_device(
        &mut lead,
        json!({
            "waveform": "square", "pulse_width": 0.25, "mod1_pw": 0.4, "unison": 3, "spread": 0.6,
            "osc2_level": 0.7, "osc2_semi": 7.0, "osc2_sync": true, "noise": 0.1, "noise_color": "lfsr",
            "pitch_env_semi": 12.0, "filter_type": "comb", "cutoff": 261.63, "key_track": 1.0
        }),
    );
    lead.output = Some(bus.id.clone());
    lead.sends =
        vec![serde_json::from_value(json!({ "target": space.id, "level_db": -6.0 })).unwrap()];
    lead.automation = vec![
        serde_json::from_value(json!({
            "target": format!("fx/{}/mix", lead.effects[1].id),
            "points": [ { "tick": 0, "value": 0.1 }, { "tick": 7680, "value": 0.6 } ]
        }))
        .unwrap(),
        serde_json::from_value(json!({
            "target": "track/volume_db",
            "points": [ { "tick": 0, "value": -12.0 }, { "tick": 3840, "value": -3.0 } ]
        }))
        .unwrap(),
        // モジュレーション(ビブラート)とエクスプレッション
        serde_json::from_value(json!({
            "target": "track/cc1",
            "points": [ { "tick": 0, "value": 0.0 }, { "tick": 3840, "value": 1.0 } ]
        }))
        .unwrap(),
        serde_json::from_value(json!({
            "target": "track/cc11",
            "points": [ { "tick": 0, "value": 0.4 }, { "tick": 1920, "value": 1.0 } ]
        }))
        .unwrap(),
    ];
    // 入力 → 歪みと EQ に分かれて出口で合流
    let mut bass = playing("Bass", "fm", &[36, 43], &["distortion", "resonance"]);
    let (a, b) = (bass.effects[0].id.clone(), bass.effects[1].id.clone());
    bass.fx_links = Some(
        serde_json::from_value(json!([
            { "from": "in", "to": a }, { "from": "in", "to": b },
            { "from": a, "to": "out" }, { "from": b, "to": "out" }
        ]))
        .unwrap(),
    );
    // 低域を分けて 2 倍の速さで折り返す歪み
    for (k, v) in [
        ("mode", json!("fold")),
        ("low_cut", json!(120.0)),
        ("oversample", json!(true)),
        ("auto_gain", json!(true)),
    ] {
        let v = serde_json::from_value(v).unwrap();
        bass.effects[0].params.insert(k.into(), v);
    }
    let dynamics = ["transient", "phaser", "gate", "sidechain"];
    let drums = playing("Drums", "drum", &[36, 42, 38, 42], &dynamics);
    let mut pluck = playing(
        "Pluck",
        "pluck",
        &[52, 55, 59],
        &[
            "flanger",
            "amp",
            "ring_mod",
            "disperser",
            "freq_shift",
            "reverb",
        ],
    );
    // 選んだキャビネットと、帰還する周波数シフター・ダッキングする鉄箱のリバーブ
    for (fx, key, v) in [
        (1, "cab", json!("modern")),
        (4, "feedback", json!(0.5)),
        (4, "stereo_invert", json!(true)),
        (5, "character", json!("metallic")),
        (5, "duck", json!(0.6)),
    ] {
        let v = serde_json::from_value(v).unwrap();
        pluck.effects[fx].params.insert(key.into(), v);
    }
    // 生のピアノ(ペダルを踏み替える。共鳴弦・胴・録音はトラックに 1 つの段)と、重ねたアコギ
    let mut piano = playing("Piano", "acoustic_string", &[36, 60, 64, 67, 84], &["eq"]);
    piano.automation = vec![serde_json::from_value(json!({
        "target": "device/pedal",
        "points": [
            { "tick": 0, "value": 1.0, "curve": "hold" },
            { "tick": 1800, "value": 0.0, "curve": "hold" },
            { "tick": 2400, "value": 1.0 }
        ]
    }))
    .unwrap()];
    let mut guitar = Device::builtin("acoustic_string");
    guitar.params =
        serde_json::from_value(json!({ "model": "steel_guitar", "room": "drum_room" })).unwrap();
    let mut guitar = glaux_core::Layer::new(guitar);
    guitar.pan = 0.5;
    piano.layers.push(guitar);
    // 弓の弦と管の重ね(同じ段の置き場を使う)
    let mut strings = playing("Strings", "acoustic_bow", &[55, 62, 71], &[]);
    let mut horn = Device::builtin("acoustic_wind");
    horn.params = serde_json::from_value(json!({ "model": "french_horn" })).unwrap();
    strings.layers.push(glaux_core::Layer::new(horn));
    // 生のスネアと、重ねたシンバル
    let mut kit = playing("Kit", "acoustic_perc", &[38, 38, 40, 38], &[]);
    let mut cymbal = Device::builtin("acoustic_perc");
    cymbal.params = serde_json::from_value(json!({ "model": "cymbal", "shimmer": 0.8 })).unwrap();
    kit.layers.push(glaux_core::Layer::new(cymbal));
    p.tracks = vec![lead, bass, drums, pluck, bus, space, piano, strings, kit];
    p.master.effects = ["multiband", "limiter"]
        .map(|f| Effect::builtin(FxId::new(), f))
        .to_vec();
    // 小さい音の持ち上げ(OTT)
    for (k, v) in [("upward", 0.7), ("depth", 0.8), ("time", 0.5)] {
        let v = serde_json::from_value(json!(v)).unwrap();
        p.master.effects[0].params.insert(k.into(), v);
    }
    p
}

/// 音源のつまみを入れる
fn set_device(t: &mut Track, params: serde_json::Value) {
    t.device.as_mut().unwrap().params = serde_json::from_value(params).unwrap();
}

/// 差し替え後の曲(トラックとエフェクトが増え、種類も変わる)
fn grown() -> Project {
    let mut p = song();
    p.tracks[0]
        .effects
        .insert(0, Effect::builtin(FxId::new(), "reverb"));
    p.tracks[2].effects[1] = Effect::builtin(FxId::new(), "pitch");
    // 鳴っている響きを凍らせる
    let freeze = serde_json::from_value(json!(true)).unwrap();
    p.tracks[3].effects[5]
        .params
        .insert("freeze".into(), freeze);
    let mut extra = playing(
        "Extra",
        "wavetable",
        &[72, 76],
        &[
            "resonator",
            "delay",
            "eq",
            "auto_filter",
            "vocoder",
            "grain_delay",
            "deesser",
            "studio_mic",
        ],
    );
    set_device(
        &mut extra,
        json!({ "filter_type": "formant", "mod1_cutoff": 0.5, "pitch_env_semi": -12.0 }),
    );
    extra.effects[3].params.insert(
        "mode".into(),
        serde_json::from_value(json!("comb")).unwrap(),
    );
    // ドラムの形で刻まれるボコーダー(原音も残す)と、帯域だけの deesser
    for (fx, key, v) in [
        (4, "source", json!(p.tracks[2].id.to_string())),
        (4, "mix", json!(0.6)),
        (6, "split", json!(true)),
        (6, "threshold_db", json!(-50.0)),
        (7, "room", json!("drum_room")),
        (7, "miking", json!("ortf")),
    ] {
        let v = serde_json::from_value(v).unwrap();
        extra.effects[fx].params.insert(key.into(), v);
    }
    // 粒の音程と、マイクの距離(鏡像の計算をオーディオスレッドでやり直す)
    extra.automation = vec![
        serde_json::from_value(json!({
            "target": format!("fx/{}/pitch", extra.effects[5].id),
            "points": [ { "tick": 0, "value": -12.0 }, { "tick": 3840, "value": 19.0 } ]
        }))
        .unwrap(),
        serde_json::from_value(json!({
            "target": format!("fx/{}/distance_m", extra.effects[7].id),
            "points": [ { "tick": 0, "value": 0.1 }, { "tick": 3840, "value": 2.0 } ]
        }))
        .unwrap(),
    ];
    p.tracks.push(extra);
    // CC の割り当てを持つ SFZ の層(本体のシンセは割り当てを持たない)
    let sfz: Device =
        serde_json::from_value(json!({ "type": "sfz", "instrument": "cc.sfz" })).unwrap();
    p.tracks[0].layers.push(glaux_core::Layer::new(sfz));
    p.tracks.push(track("Bus2", TrackKind::Bus, &["reverb"]));
    let bus2 = p.tracks[10].id.clone();
    p.tracks[9].output = Some(bus2);
    // 楽器と録り方が変わり(同じ段を使い続ける)、2 本目が増える
    set_device(
        &mut p.tracks[6],
        json!({ "model": "upright_piano", "miking": "ms", "pedal": 1.0, "decay": 0.5 }),
    );
    let mut wood = playing("Wood", "acoustic_string", &[28, 33, 40], &[]);
    set_device(&mut wood, json!({ "model": "upright_bass" }));
    p.tracks.push(wood);
    // 弓の弦のトラックは管楽器に持ち替える(同じ段のまま)。低い弦を 1 本足す
    p.tracks[7].device = Some(Device::builtin("acoustic_wind"));
    set_device(
        &mut p.tracks[7],
        json!({ "model": "trumpet", "growl": 0.3 }),
    );
    let mut low = playing("Low", "acoustic_bow", &[28, 31], &[]);
    set_device(&mut low, json!({ "model": "contrabass" }));
    p.tracks.push(low);
    // スネアはティンパニに持ち替え、擦り続ける効果音を足す
    set_device(
        &mut p.tracks[8],
        json!({ "model": "timpani", "tension_drop": 1.0 }),
    );
    let mut foley = playing("Foley", "acoustic_perc", &[48, 52], &[]);
    set_device(
        &mut foley,
        json!({ "model": "footstep_scrape", "snare_buzz": 0.9 }),
    );
    p.tracks.push(foley);
    p
}

fn data(p: &Project) -> PlaybackData {
    // CC1 / CC11 の割り当てを持つ SFZ(1 秒ののこぎり波)
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 48_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(dir.join("a.wav"), spec).unwrap();
    for i in 0..48_000 {
        w.write_sample(((i % 160) as i16 - 80) * 100).unwrap();
    }
    w.finalize().unwrap();
    let sfz = "<region> sample=a.wav cutoff=400 cutoff_oncc1=6000 amplitude_oncc11=100";
    std::fs::write(dir.join("cc.sfz"), sfz).unwrap();
    let mut bank = SampleBank::default().with_sfz_dir(dir);
    bank.sync(p, dir);
    build_playback_data(p, SR, &bank)
}

fn run(r: &mut Renderer, blocks: usize) -> Vec<f32> {
    let mut out = vec![0.0; blocks * BLOCK * 2];
    for b in out.chunks_mut(BLOCK * 2) {
        r.process(b, 2);
    }
    out
}

#[test]
fn the_offline_renderer_is_small_and_sounds_exactly_the_same() {
    let (first, second) = (song(), grown());
    let live = Arc::new(Shared::new(data(&first)));
    let offline = Arc::new(Shared::new_offline(
        data(&first),
        plugins::no_slots().clone(),
    ));
    let mut full = Renderer::new(live.clone());
    let mut slim = Renderer::new_offline(offline.clone());
    let sizes = (full.buffer_bytes(), slim.buffer_bytes());
    eprintln!("再生用 {} バイト / 曲の分だけ {} バイト", sizes.0, sizes.1);
    assert!(sizes.1 * 8 < sizes.0, "{sizes:?}");
    // 何も載っていない曲ではさらに小さい
    let empty = Shared::new_offline(data(&Project::new("e")), plugins::no_slots().clone());
    let empty = Renderer::new_offline(Arc::new(empty)).buffer_bytes();
    eprintln!("空の曲 {empty} バイト");
    assert!(empty * 40 < sizes.0, "{empty}");

    for s in [&live, &offline] {
        s.playing.store(true, Ordering::Release);
    }
    let (a, b) = (run(&mut full, 200), run(&mut slim, 200));
    assert!(a.iter().any(|x| x.abs() > 0.01), "鳴っている");
    assert!(a == b, "最初の曲の音が違う");
    // 途中で曲が大きくなっても、足りない分を足して同じ音を出す
    for s in [&live, &offline] {
        s.data.store(Arc::new(data(&second)));
    }
    assert!(
        run(&mut full, 200) == run(&mut slim, 200),
        "差し替え後の音が違う"
    );
    assert!(slim.buffer_bytes() > sizes.1);
    // 戻しても、頭へ戻しても同じ
    for s in [&live, &offline] {
        s.data.store(Arc::new(data(&first)));
        s.seek.store(0, Ordering::Release);
    }
    assert!(
        run(&mut full, 100) == run(&mut slim, 100),
        "戻した後の音が違う"
    );
}

#[test]
fn the_live_renderer_never_touches_the_heap_while_playing_or_swapping_songs() {
    let songs = [song(), grown(), song(), Project::new("e"), grown()].map(|p| Arc::new(data(&p)));
    assert!(
        songs[1].tracks[0].splits_expression(),
        "層の SFZ が CC11 の割り当てを持つ"
    );
    let shared = Arc::new(Shared::new(Default::default()));
    let mut r = Renderer::new(shared.clone());
    let mut out = vec![0.0f32; BLOCK * 2];
    // 最初の 1 回だけは、スレッドごとの準備(arc-swap の記録など)がある
    r.process(&mut out, 2);
    shared.playing.store(true, Ordering::Release);
    let mut heard = false;
    for (k, d) in songs.iter().enumerate() {
        // 差し替えと、古いデータを手放すのは画面の側(ここでは songs が持ち続ける)
        shared.data.store(d.clone());
        for block in 0..300 {
            if block == 150 {
                shared.seek.store(0, Ordering::Release);
            }
            if block == 250 {
                shared.playing.store(false, Ordering::Release);
            }
            let n = heap_uses(|| r.process(&mut out, 2));
            assert_eq!(n, 0, "{k} 番目の曲の {block} 回目");
            heard |= out.iter().any(|x| x.abs() > 0.01);
        }
        shared.playing.store(true, Ordering::Release);
    }
    assert!(heard, "鳴っている");
}

/// プラグインのエフェクトの外部サイドチェインに、キーのトラックの音を送っても確保しない
#[test]
fn feeding_a_plugin_sidechain_never_touches_the_heap() {
    use glaux_clap::testing::{ducker_info, DUCKER_ID};
    plugins::add_plugin_for_test(ducker_info());
    let mut p = Project::new("sc");
    p.tracks = vec![
        playing("Pad", "subtractive", &[57], &["eq"]),
        playing("Key", "subtractive", &[45], &[]),
        track("Bus", TrackKind::Bus, &[]),
    ];
    p.tracks[1].output = Some(p.tracks[2].id.clone());
    // キーは音源のトラックとバスの両方
    for key in [1, 2] {
        let mut fx = Effect::builtin(FxId::new(), "");
        fx.source = glaux_core::PluginSource::Clap {
            plugin_id: DUCKER_ID.into(),
            state: None,
        };
        fx.params.insert(
            "source".into(),
            glaux_core::ParamValue::Enum(p.tracks[key].id.to_string()),
        );
        p.tracks[0].effects.push(fx);
    }
    // 書き出し用のレンダラは鳴らしながらボイスの置き場を伸ばすので、再生用で測る
    let shared = Arc::new(Shared::new(Default::default()));
    let (made, map) = plugins::OfflinePlugins::create(&p, SR, &shared.plugin_slots);
    assert_eq!(map.len(), 2);
    let mut bank = SampleBank::default();
    bank.plugin_slots = map;
    shared
        .data
        .store(Arc::new(build_playback_data(&p, SR, &bank)));
    let mut r = Renderer::new(shared.clone());
    let mut out = vec![0.0f32; BLOCK * 2];
    // 最初の 1 回は、プラグインの処理窓口の受け取りとスレッドごとの準備がある
    r.process(&mut out, 2);
    shared.playing.store(true, Ordering::Release);
    let mut heard = false;
    for block in 0..200 {
        let n = heap_uses(|| r.process(&mut out, 2));
        assert_eq!(n, 0, "{block} 回目");
        heard |= out.iter().any(|x| x.abs() > 0.001);
    }
    assert!(heard, "鳴っている");
    assert!(r.plugin_frames_processed(1).unwrap() > 0);
    made.finish(r.take_plugins());
}
