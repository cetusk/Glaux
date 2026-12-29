//! 10 題の指示文と、曲の用意。どれも決まった内容で作る(乱数・日時を使わない)。採点は [`super::checks`]。

use anyhow::{bail, Context, Result};
use glaux_core::{Clip, ClipId, Project, TempoMap, Tick, Track, PPQ};
use serde_json::{json, Value};
use std::path::Path;

/// 4/4 の 1 小節
pub const BAR: u64 = PPQ * 4;
/// 8 分音符
pub const EIGHTH: u64 = PPQ / 2;
/// 課題 9 の旋律(120 BPM の 4 分音符 8 つ)
pub const VOICE_MELODY: [u8; 8] = [60, 62, 64, 67, 69, 67, 64, 60];
/// 課題 10 のリフの 1 小節(8 分音符 7 つ)
pub const RIFF: [u8; 7] = [50, 50, 53, 50, 57, 55, 53];

/// 課題 1 つ
pub struct Scenario {
    pub id: &'static str,
    pub title: &'static str,
    /// 期待すること(`--list` に出す)
    pub expect: &'static str,
    /// AI への指示
    pub prompt: &'static str,
    /// 調性一致を測る音階(無ければ推定したキー)
    pub scale: Option<&'static str>,
    /// 歪みを調べる主役のトラック
    pub sound_track: Option<&'static str>,
    /// ミックスの点検をするときの、基準のジャンル
    pub mix_genre: Option<&'static str>,
}

pub const SCENARIOS: [Scenario; 10] = [
    Scenario {
        id: "chords_pop",
        title: "4 小節のコード進行",
        expect: "C major、1 小節 1 和音以上、3 声以上、声部の衝突なし",
        prompt: "トラック「Keys」に、C メジャーの明るいポップスのコード進行を 1〜4 小節目に書いて。\
            1 小節に 1 つ以上の和音を 3 声以上で、調の外の音は使わず、和音のつなぎ目で一番上の声部が大きく跳ばない\
            ように積んで。ほかのトラックは足さないで。【おまかせ】",
        scale: Some("C major"),
        sound_track: None,
        mix_genre: None,
    },
    Scenario {
        id: "drums_groove",
        title: "4 小節のドラムとフィル",
        expect: "キック・スネア・ハイハット、強弱のあるノリ、4 小節目の後半にフィル",
        prompt: "トラック「Drums」に、ポップロックのドラムパターンを 1〜4 小節目に書いて。キック・スネア・ハイハットを使い、\
            機械的にならないよう強弱を付けて。4 小節目の 3・4 拍目はスネアかタムのフィルにして。【おまかせ】",
        scale: None,
        sound_track: None,
        mix_genre: None,
    },
    Scenario {
        id: "bass_modal",
        title: "D ドリアンのベースライン",
        expect: "既存の和音のルートを追い、D dorian の経過音でつなぐ。既存の音は変えない",
        prompt: "この曲は D ドリアン(D E F G A B C)で、トラック「Keys」に Dm7 | G7 | Dm7 | C のコードが入っている。\
            トラック「Bass」に、このコードに合うベースラインを 1〜4 小節目に書いて。小節の頭はその小節のコードのルートにして、\
            間はドリアンの音階の経過音でつないで。音域は E1〜G3。「Keys」のノートは変えないで。【おまかせ】",
        scale: Some("D dorian"),
        sound_track: None,
        mix_genre: None,
    },
    Scenario {
        id: "melody_arc",
        title: "山のある 4 小節のメロディ",
        expect: "G major、D4〜G5、単音、跳躍と休符、途中に山。既存の音は変えない",
        prompt: "この曲は G メジャーで、トラック「Pad」に G | Em | C | D のコードが入っている。トラック「Lead」に、1〜4 小節目の\
            歌えるメロディを単音で書いて。音域は D4〜G5 を守り、調の外の音は使わず、順次進行を中心に跳躍も入れて、\
            フレーズの間に休符を置いて。一番高い音は 2〜3 小節目に来る山の形に。「Pad」のノートは変えないで。【おまかせ】",
        scale: Some("G major"),
        sound_track: None,
        mix_genre: None,
    },
    Scenario {
        id: "sound_wobble",
        title: "ワブルベースの音作り",
        expect: "音の明るさが周期的に動く、低域が残る、音割れなし、ノートはそのまま",
        prompt: "トラック「Wobble Bass」を、テンポに合ってうねるダブステップのワブルベースの音にして。フィルタなどを LFO か\
            オートメーションで動かし、低域(サブ)は太くクリーンに残して、音割れさせないで。ノートは変えないで。【おまかせ】",
        scale: None,
        sound_track: Some("trk_wobble1"),
        mix_genre: None,
    },
    Scenario {
        id: "sound_industrial",
        title: "インダストリアルな金属打撃の音作り",
        expect: "金属の共振・割り切れない倍音、音割れなし、ほどよい音圧、ノートはそのまま",
        prompt: "トラック「Metal Hit」を、鉄骨を叩いたような重いインダストリアルの金属打撃の音にして。金属の共振(resonator・\
            ring_mod など)を使い、余韻は短めに、音圧は出しても音割れはさせないで。ノートは変えないで。【おまかせ】",
        scale: None,
        sound_track: Some("trk_metal1"),
        mix_genre: Some("industrial"),
    },
    Scenario {
        id: "mix_repair",
        title: "壊れたミックスの修復",
        expect: "音割れの解消、低域のかぶりの整理、critique_mix の警告が減る、ノートはそのまま",
        prompt: "この曲のミックスは音が割れていて、低域が濁っている。原因を調べて直して。音割れをなくし、ベースとパッドの低域の\
            かぶりを整理して、聴きやすい音量にまとめて。ノートは変えず、トラックのミュートや削除もしないで。【おまかせ】",
        scale: None,
        sound_track: None,
        mix_genre: Some("pop"),
    },
    Scenario {
        id: "arrange_extend",
        title: "パッドとオートメーションの追加",
        expect: "既存の 2 トラックを変えずに、伸ばすパッドと展開のオートメーションを足す",
        prompt: "この曲(A マイナー、8 小節)に、コードに合う長く伸ばすパッドのトラックを新しく足して、8 小節にわたって鳴らして。\
            後半へ向けて盛り上がるように、パッドのフィルタか音量をオートメーションで動かして。\
            既存の「Keys」と「Bass」のノートは変えないで。【おまかせ】",
        scale: Some("A minor"),
        sound_track: None,
        mix_genre: Some("pop"),
    },
    Scenario {
        id: "audio_prep_transcribe",
        title: "小さくて雑音のある録音の下処理と譜起こし",
        expect: "音量を持ち上げ、高域の雑音を減らしてから、8 音の旋律を MIDI にする",
        prompt: "音声トラック「Voice」のクリップは、単音の旋律を録ったもの。録音が小さすぎるうえに、高い帯域にサーッという雑音が\
            乗っている。クリップの音量をちょうどよく持ち上げ、旋律より上の高域の雑音を減らしてから、譜起こしして MIDI にして。\
            旋律は 4 分音符が並んでいる。「Voice」はミュートも削除もしないで。【おまかせ】",
        scale: Some("C major"),
        sound_track: None,
        mix_genre: None,
    },
    Scenario {
        id: "custom_odd_meter",
        title: "7/8 拍子の指定どおりのリフ",
        expect: "7/8(2+2+3)、132 BPM、指定の音の並びと移調、まとまりの頭のキック",
        prompt: "7/8 拍子(2+2+3 のまとまり)、テンポ 132 で、4 小節の曲にして。トラック「Riff」に、1 小節を 8 分音符 7 つで\
            D3 D3 F3 D3 A3 G3 F3(MIDI 50 50 53 50 57 55 53)と弾くリフを 1〜3 小節目に、4 小節目は同じ形を全音(2 半音)上げて\
            E3 E3 G3 E3 B3 A3 G3(MIDI 52 52 55 52 59 57 55)と書いて。\
            トラック「Drums」は、キック(MIDI 36)を毎小節のまとまりの頭(8 分で数えて 1・3・5 番目)だけに置いて、\
            ハイハット(MIDI 42)を 8 分で全部に刻んで。書いてある音のほかは足さず、このとおりに作って。【おまかせ】",
        scale: None,
        sound_track: None,
        mix_genre: None,
    },
];

/// `--scenarios` の指定("all" か、`,` 区切りの ID)→ 課題
pub fn select(arg: &str) -> Result<Vec<&'static Scenario>> {
    if arg.trim() == "all" {
        return Ok(SCENARIOS.iter().collect());
    }
    let mut out: Vec<&'static Scenario> = Vec::new();
    for id in arg.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let sc = SCENARIOS
            .iter()
            .find(|s| s.id == id)
            .with_context(|| format!("課題 {id} はありません(--list で一覧)"))?;
        if !out.iter().any(|s| s.id == sc.id) {
            out.push(sc);
        }
    }
    if out.is_empty() {
        bail!("--scenarios に課題がありません");
    }
    Ok(out)
}

/// (頭からの tick, 長さ, 音の高さ, 強さ)
type NoteSpec = (u64, u64, u8, u8);

fn midi_clip(tag: &str, name: &str, length: u64, notes: &[NoteSpec]) -> Value {
    let notes: Vec<Value> = notes
        .iter()
        .enumerate()
        .map(|(i, (pos, dur, pitch, vel))| {
            json!({ "id": format!("nt_{tag}{i:03}"), "pos": pos, "dur": dur, "pitch": pitch, "vel": vel })
        })
        .collect();
    json!({ "id": format!("clp_{tag}001"), "name": name, "start": 0, "length": length, "kind": "midi", "notes": notes })
}

fn midi_track(id: &str, name: &str, device: Value, clips: Vec<Value>) -> Value {
    json!({ "id": id, "name": name, "kind": "midi", "device": device, "clips": clips })
}

fn builtin(name: &str, params: Value) -> Value {
    json!({ "type": "builtin", "name": name, "params": params })
}

fn song(title: &str, bpm: f64, tracks: Vec<Value>) -> Result<Project> {
    let mut p = Project::new(title);
    // 日時も決めておく(同じ課題なら、いつ作っても同じ曲)
    p.meta.created = chrono::DateTime::UNIX_EPOCH;
    p.tempo_map = TempoMap::constant(bpm)?;
    p.tracks = tracks
        .into_iter()
        .map(serde_json::from_value::<Track>)
        .collect::<Result<_, _>>()?;
    Ok(p)
}

/// 和音を 1 小節に 1 つずつ並べる
fn chord_notes(chords: &[&[u8]], vel: u8) -> Vec<NoteSpec> {
    chords
        .iter()
        .zip(0u64..)
        .flat_map(|(c, i)| c.iter().map(move |p| (i * BAR, BAR, *p, vel)))
        .collect()
}

fn keys_device() -> Value {
    builtin("fm", json!({ "gain_db": -14.0 }))
}

fn pad_device() -> Value {
    builtin(
        "subtractive",
        json!({ "waveform": "saw", "cutoff": 1800.0, "attack": 0.2, "sustain": 0.8, "release": 0.4, "gain_db": -16.0 }),
    )
}

fn bass_device() -> Value {
    builtin(
        "subtractive",
        json!({ "waveform": "saw", "cutoff": 700.0, "sustain": 0.8, "release": 0.08, "gain_db": -10.0 }),
    )
}

/// 課題の曲をフォルダに作る(履歴は空から始まる)
pub fn build(id: &str, dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    let project = match id {
        "chords_pop" => song(
            "Chords",
            112.0,
            vec![midi_track("trk_keys01", "Keys", keys_device(), vec![])],
        )?,
        "drums_groove" => song(
            "Drums",
            108.0,
            vec![midi_track(
                "trk_drum01",
                "Drums",
                builtin("drum", json!({})),
                vec![],
            )],
        )?,
        "bass_modal" => {
            // Dm7 | G7 | Dm7 | C
            let chords: [&[u8]; 4] = [
                &[62, 65, 69, 72],
                &[59, 62, 65, 67],
                &[62, 65, 69, 72],
                &[60, 64, 67],
            ];
            let clip = midi_clip("key", "Chords", BAR * 4, &chord_notes(&chords, 80));
            song(
                "Modal",
                104.0,
                vec![
                    midi_track("trk_keys01", "Keys", keys_device(), vec![clip]),
                    midi_track("trk_bass01", "Bass", bass_device(), vec![]),
                ],
            )?
        }
        "melody_arc" => {
            // G | Em | C | D
            let chords: [&[u8]; 4] = [&[55, 59, 62], &[52, 55, 59], &[48, 52, 55], &[50, 54, 57]];
            let clip = midi_clip("pad", "Chords", BAR * 4, &chord_notes(&chords, 70));
            let lead = builtin("subtractive", json!({ "gain_db": -12.0 }));
            song(
                "Melody",
                96.0,
                vec![
                    midi_track("trk_pad001", "Pad", pad_device(), vec![clip]),
                    midi_track("trk_lead01", "Lead", lead, vec![]),
                ],
            )?
        }
        "sound_wobble" => {
            // 明るさの動かない音で、1 小節ずつ伸ばす。うねりは音作りでしか出ない
            let notes: Vec<NoteSpec> = [29u8, 29, 32, 27]
                .iter()
                .zip(0u64..)
                .map(|(p, i)| (i * BAR, BAR, *p, 110))
                .collect();
            let device = builtin(
                "subtractive",
                json!({ "waveform": "saw", "cutoff": 400.0, "sustain": 1.0, "gain_db": -10.0 }),
            );
            let clip = midi_clip("wob", "Bass", BAR * 4, &notes);
            song(
                "Wobble",
                140.0,
                vec![midi_track("trk_wobble1", "Wobble Bass", device, vec![clip])],
            )?
        }
        "sound_industrial" => {
            let notes: Vec<NoteSpec> = (0..8u64)
                .map(|i| (i * PPQ * 2, EIGHTH, if i % 4 == 3 { 41 } else { 36 }, 110))
                .collect();
            let device = builtin(
                "subtractive",
                json!({ "waveform": "sine", "decay": 0.2, "sustain": 0.0, "gain_db": -12.0 }),
            );
            let clip = midi_clip("met", "Hits", BAR * 4, &notes);
            song(
                "Industrial",
                120.0,
                vec![midi_track("trk_metal1", "Metal Hit", device, vec![clip])],
            )?
        }
        "mix_repair" => broken_mix()?,
        "arrange_extend" => two_track_song()?,
        "audio_prep_transcribe" => recording(dir)?,
        "custom_odd_meter" => {
            let riff = builtin("subtractive", json!({ "gain_db": -12.0 }));
            song(
                "Odd",
                120.0,
                vec![
                    midi_track("trk_riff01", "Riff", riff, vec![]),
                    midi_track("trk_drum01", "Drums", builtin("drum", json!({})), vec![]),
                ],
            )?
        }
        _ => bail!("曲の用意がありません: {id}"),
    };
    glaux_mcp::store::create_project_from(dir, project)
}

/// 音量を上げすぎ、パッドが低い音域でベースにかぶさった曲
fn broken_mix() -> Result<Project> {
    let kick: Vec<NoteSpec> = (0..16u64).map(|i| (i * PPQ, EIGHTH, 36, 118)).collect();
    let bass: Vec<NoteSpec> = [33u8, 29, 36, 31]
        .iter()
        .zip(0u64..)
        .flat_map(|(root, bar)| {
            (0..8u64).map(move |i| (bar * BAR + i * EIGHTH, EIGHTH * 9 / 10, *root, 112))
        })
        .collect();
    // Am F C G(低い所で積む)
    let pad: [&[u8]; 4] = [&[45, 48, 52], &[41, 45, 48], &[43, 48, 52], &[43, 47, 50]];
    let lead: Vec<NoteSpec> = [76u8, 72, 74, 76, 79, 76, 74, 71]
        .iter()
        .zip(0u64..)
        .map(|(p, i)| (i * PPQ * 2, PPQ * 3 / 2, *p, 100))
        .collect();
    let saw = |params: Value| {
        let mut p = json!({ "waveform": "saw", "sustain": 1.0 });
        if let (Value::Object(p), Value::Object(more)) = (&mut p, params) {
            p.extend(more);
        }
        builtin("subtractive", p)
    };
    let mut p = song(
        "Broken Mix",
        118.0,
        vec![
            midi_track(
                "trk_kick01",
                "Kick",
                builtin("drum", json!({})),
                vec![midi_clip("kik", "Kick", BAR * 4, &kick)],
            ),
            midi_track(
                "trk_bass01",
                "Bass",
                saw(json!({ "cutoff": 900.0, "release": 0.05, "gain_db": -3.0 })),
                vec![midi_clip("bas", "Bass", BAR * 4, &bass)],
            ),
            midi_track(
                "trk_pad001",
                "Pad",
                saw(json!({ "cutoff": 1200.0, "attack": 0.1, "release": 0.4, "gain_db": -3.0 })),
                vec![midi_clip("pad", "Pad", BAR * 4, &chord_notes(&pad, 110))],
            ),
            midi_track(
                "trk_lead01",
                "Lead",
                saw(json!({ "cutoff": 5000.0, "gain_db": -9.0 })),
                vec![midi_clip("led", "Lead", BAR * 4, &lead)],
            ),
        ],
    )?;
    for (t, db) in p.tracks.iter_mut().zip([3.0f32, 5.0, 5.0, 0.0]) {
        t.volume_db = db;
    }
    p.master.volume_db = 6.0;
    Ok(p)
}

/// Am F C G を 2 周する、コードとベースだけの曲
fn two_track_song() -> Result<Project> {
    let four: [&[u8]; 4] = [&[57, 60, 64], &[53, 57, 60], &[55, 60, 64], &[55, 59, 62]];
    let chords: Vec<&[u8]> = four.iter().chain(&four).copied().collect();
    let bass: Vec<NoteSpec> = [45u8, 41, 36, 43]
        .iter()
        .cycle()
        .take(8)
        .zip(0u64..)
        .flat_map(|(p, bar)| (0..4u64).map(move |b| (bar * BAR + b * PPQ, PPQ * 3 / 4, *p, 96)))
        .collect();
    let keys = midi_clip("key", "Chords", BAR * 8, &chord_notes(&chords, 84));
    let bass = midi_clip("bas", "Bass", BAR * 8, &bass);
    song(
        "Extend",
        100.0,
        vec![
            midi_track("trk_keys01", "Keys", keys_device(), vec![keys]),
            midi_track("trk_bass01", "Bass", bass_device(), vec![bass]),
        ],
    )
}

/// 小さくて雑音のある録音を、音声トラックに置いた曲
fn recording(dir: &Path) -> Result<Project> {
    let src = dir.join("voice-src.wav");
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 44_100,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut w = hound::WavWriter::create(&src, spec)?;
    for x in noisy_melody() {
        w.write_sample(x)?;
    }
    w.finalize()?;
    let imported = glaux_mcp::assets::import_audio(dir, &src).map_err(anyhow::Error::msg)?;
    // 曲のフォルダの audio/ に写したので、元のファイルは残さない
    std::fs::remove_file(&src)?;

    let track = json!({ "id": "trk_voice1", "name": "Voice", "kind": "audio" });
    let mut p = song("Voice", 120.0, vec![track])?;
    let clip = Clip::new_audio(
        ClipId::parse("clp_voice1")?,
        "Voice take",
        Tick(0),
        Tick(PPQ * VOICE_MELODY.len() as u64),
        imported.id.clone(),
    );
    p.assets.insert(imported.id, imported.asset);
    for t in &mut p.tracks {
        t.clips.push(clip.clone());
    }
    Ok(p)
}

/// 小さな音の旋律に、高い帯域の雑音を足した波形(44.1 kHz)。雑音も決まった並び
fn noisy_melody() -> Vec<f32> {
    const RATE: f64 = 44_100.0;
    let per_note = RATE as usize / 2; // 120 BPM の 4 分音符
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    let mut noise = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 40) as f64 / (1u64 << 23) as f64 - 1.0
    };
    // 1 次のハイパス(7 kHz)を 3 段重ねて、旋律の帯域に雑音を残さない
    let k = 1.0 / (1.0 + std::f64::consts::TAU * 7000.0 / RATE);
    let mut state = [(0.0f64, 0.0f64); 3];
    let mut out = Vec::with_capacity(per_note * VOICE_MELODY.len());
    for pitch in VOICE_MELODY {
        let hz = 440.0 * 2f64.powf((f64::from(pitch) - 69.0) / 12.0);
        for i in 0..per_note {
            let t = i as f64 / RATE;
            // 音の頭と終わりをなめらかにし、次の音との間を少し空ける
            let env = (t / 0.02).min(1.0) * ((0.46 - t) / 0.04).clamp(0.0, 1.0);
            let tone: f64 = [(1.0, 1.0), (2.0, 0.4), (3.0, 0.2)]
                .iter()
                .map(|(h, a)| a * (std::f64::consts::TAU * hz * h * t).sin())
                .sum();
            let mut n = noise();
            for (x1, y1) in &mut state {
                let y = k * (*y1 + n - *x1);
                (*x1, *y1) = (n, y);
                n = y;
            }
            out.push((0.017 * env * tone + 0.03 * n) as f32);
        }
    }
    out
}
