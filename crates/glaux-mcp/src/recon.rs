//! 曲から起こす: 曲の骨組み(拍・小節頭・テンポ・拍子・チューニング・調・和音)の解析。
//!
//! 参考曲の音声から、作業場の最初の手順「格子を合わせる」と、AI が参考曲を読むための材料を作る。
//! 方式は段ごとに選べるようにしておき、評価(`examples/recon_eval.rs`)で比べて既定を決める。

use glaux_engine::mir_eval::ChordSpan;
use serde::Serialize;

/// 拍・小節頭の求め方
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum BeatMethod {
    /// Beat This! の公式の「最小の後処理」(ロジットの極大)
    Minimal,
    /// 動的ベイジアンネットワーク(madmom の移植。拍子と小節頭を小節単位で整合させる)
    #[default]
    Dbn,
}

/// 小節の数え方(3 拍子か 4 拍子か・何拍目が 1 拍目か)の決め方。拍の求め方が [`BeatMethod::Dbn`] のときだけ効く
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum DownbeatMethod {
    /// DBN のまま(拍ごとの小節頭の確率だけ)
    Dbn,
    /// DBN の後、和音とベースが変わる拍を見て、はっきり食い違うときだけ拍子と小節頭を数え直す([`harmonic_bars`])
    #[default]
    Harmony,
}

/// 和音の求め方
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ChordMethod {
    /// 小節ごとのクロマをテンプレートに当てる(構成の解析と同じ。三和音だけ)
    PerBar,
    /// 拍ごとの NNLS クロマ(チューニング補正つき)を和音の形に当て、隠れマルコフモデルでつなぐ
    #[default]
    Nnls,
}

/// 解析の方式
#[derive(Clone, Debug, Default)]
pub struct SkeletonOptions {
    pub beat: BeatMethod,
    pub downbeat: DownbeatMethod,
    pub chord: ChordMethod,
    pub chord_opts: glaux_engine::tonal::ChordOptions,
}

/// 調の推定
#[derive(Clone, Debug, Serialize)]
pub struct KeyGuess {
    /// 主音のピッチクラス(C = 0)
    pub tonic: u8,
    pub minor: bool,
    /// "C major" / "A minor"
    pub name: String,
    pub confidence: f64,
}

/// テンポの区間(この拍から次の区間の頭まで一定)
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct TempoSegment {
    /// 何番目の拍から(0 始まり。`Skeleton::beats` の番号)
    pub beat: usize,
    /// その拍の時刻(秒)
    pub time: f64,
    pub bpm: f64,
}

/// 曲の骨組み
#[derive(Clone, Debug, Serialize)]
pub struct Skeleton {
    pub duration_sec: f64,
    /// ビートの時刻(秒)
    pub beats: Vec<f64>,
    /// 小節頭の時刻(秒)
    pub downbeats: Vec<f64>,
    /// 代表のテンポ(拍の間隔の中央値から)
    pub bpm: Option<f64>,
    /// テンポの変化(最初の拍から。区間の中は一定)。曲の格子にそのまま使える
    pub tempo_map: Vec<TempoSegment>,
    /// 1 小節のビート数
    pub beats_per_bar: Option<u32>,
    /// チューニングのずれ(セント。A = 440Hz からの。-50〜+50)
    pub tuning_cents: f64,
    pub key: Option<KeyGuess>,
    /// 和音の並び(秒。"N" は和音なし)
    pub chords: Vec<ChordSpan>,
    /// ノリ(ハネ具合・揺れ・細かさ・密度)
    pub groove: Option<glaux_engine::feel::Groove>,
}

/// 曲の骨組みを解析する(モノラル音声)
pub fn analyze(
    frames: &[f32],
    sample_rate: f32,
    opts: SkeletonOptions,
) -> Result<Skeleton, String> {
    let _job = glaux_engine::budget::heavy();
    let dur = frames.len() as f64 / sample_rate as f64;
    // 拍と、拍ごとの小節頭の確率(DBN のときだけ)
    let (t, down_prob) = match opts.beat {
        BeatMethod::Dbn => {
            let dbn = glaux_ml::dbn::DbnOptions::default();
            let (beat, down) =
                glaux_ml::beats::activations(frames, sample_rate).map_err(|e| e.to_string())?;
            let t = glaux_ml::beats::from_dbn(&glaux_ml::dbn::decode(&beat, &down, &dbn));
            let at = |b: &f32| -> f32 {
                let k = (*b as f64 * dbn.fps).round() as usize;
                let from = k.saturating_sub(2).min(down.len());
                let to = (k + 3).min(down.len());
                down[from..to].iter().cloned().fold(0.0, f32::max)
            };
            let probs: Vec<f32> = t.beats.iter().map(at).collect();
            (t, Some(probs))
        }
        BeatMethod::Minimal => (
            glaux_ml::beats::track(frames, sample_rate).map_err(|e| e.to_string())?,
            None,
        ),
    };
    let mut bpb = t.beats_per_bar();
    let mut beats: Vec<f64> = t.beats.iter().map(|&b| b as f64).collect();
    let mut downbeats: Vec<f64> = t.downbeats.iter().map(|&b| b as f64).collect();
    let onsets = glaux_engine::feel::onsets(frames, sample_rate);
    let mut groove = glaux_engine::feel::analyze(&onsets, &beats);
    // 8 分の裏が拍の半分より前(逆向きのハネ)なら、拍がハネた裏に乗っている。実際の曲ではまず無いので、
    // 拍をその「裏」の位置(本当の拍の頭)へずらす
    if let Some(p) = groove
        .as_ref()
        .and_then(|g| g.swing_8th_pct)
        .filter(|p| *p < 45.0)
    {
        let shift = |v: &[f64]| -> Vec<f64> {
            v.iter()
                .map(|&x| {
                    let i = beats.partition_point(|b| *b <= x).saturating_sub(1);
                    let ibi = if i + 1 < beats.len() {
                        beats[i + 1] - beats[i]
                    } else if i > 0 {
                        beats[i] - beats[i - 1]
                    } else {
                        0.5
                    };
                    x + ibi * p / 100.0
                })
                .collect()
        };
        downbeats = shift(&downbeats);
        beats = shift(&beats);
        groove = glaux_engine::feel::analyze(&onsets, &beats);
    }
    let tuning = glaux_engine::tonal::estimate_tuning(frames, sample_rate);
    // 区間ごとの鍵の強さ(区間は拍だけで決まる。小節頭を数え直しても同じ)
    let beat_notes = (opts.chord == ChordMethod::Nnls).then(|| {
        let (bounds, _) = beat_segments(&beats, &downbeats, dur);
        glaux_engine::tonal::note_activations(frames, sample_rate, tuning, &bounds)
    });
    if let (DownbeatMethod::Harmony, Some(notes), Some(probs), Some(n)) =
        (opts.downbeat, &beat_notes, &down_prob, bpb)
    {
        // 最初の拍より前の区間を除いて、拍の番号とそろえる
        let (bounds, _) = beat_segments(&beats, &downbeats, dur);
        let first = beats
            .first()
            .and_then(|b| bounds.iter().position(|x| (x.0 - b).abs() < 1e-9));
        let now = downbeats
            .first()
            .and_then(|d| beats.iter().position(|b| (b - d).abs() < 1e-6));
        if let (Some(first), Some(now)) = (first, now) {
            if let Some((n, p)) =
                harmonic_bars(&notes[first..], probs, n as usize, now % n as usize)
            {
                downbeats = beats.iter().skip(p).step_by(n).copied().collect();
                bpb = Some(n as u32);
            }
        }
    }
    // 構成の解析と同じく、小節頭が取れなければビート n 個ごと
    let bars: Vec<f64> = if downbeats.len() >= 4 {
        downbeats.clone()
    } else if beats.len() >= 16 {
        beats
            .iter()
            .step_by(bpb.unwrap_or(4).max(1) as usize)
            .copied()
            .collect()
    } else {
        (0..(dur / 2.0) as usize).map(|i| i as f64 * 2.0).collect()
    };
    let tempo_map = tempo_map(&beats);
    let bpm = median_bpm(&beats);
    let (key, chords) = match opts.chord {
        ChordMethod::PerBar => match glaux_engine::structure::analyze(frames, sample_rate, &bars) {
            Ok(st) => {
                let key = st.key.as_ref().map(|k| KeyGuess {
                    tonic: k.tonic,
                    minor: k.mode == "minor",
                    name: k.name.clone(),
                    confidence: k.confidence,
                });
                let chords = st
                    .bar_bounds
                    .iter()
                    .zip(&st.bar_chords)
                    .map(|(&(start, end), c)| ChordSpan {
                        start,
                        end,
                        symbol: if c == "N.C." {
                            "N".to_owned()
                        } else {
                            c.clone()
                        },
                    })
                    .collect();
                (key, chords)
            }
            Err(_) => (None, Vec::new()),
        },
        ChordMethod::Nnls => {
            let (bounds, pos) = beat_segments(&beats, &downbeats, dur);
            let notes = beat_notes.unwrap_or_default();
            let chords = glaux_engine::tonal::recognize_chords(
                &notes,
                &bounds,
                &pos,
                bpb.unwrap_or(4),
                &opts.chord_opts,
            );
            let key = glaux_engine::tonal::estimate_key(&notes, &bounds).map(
                |(tonic, minor, confidence)| KeyGuess {
                    tonic,
                    minor,
                    name: format!(
                        "{} {}",
                        glaux_core::chord::note_name(tonic + 60)
                            .trim_end_matches(|c: char| c.is_ascii_digit()),
                        if minor { "minor" } else { "major" }
                    ),
                    confidence,
                },
            );
            (key, chords)
        }
    };
    Ok(Skeleton {
        duration_sec: dur,
        beats,
        downbeats,
        bpm,
        tempo_map,
        beats_per_bar: bpb,
        tuning_cents: (tuning * 10.0).round() / 10.0,
        key,
        chords,
        groove,
    })
}

// ---- パートの譜起こし(段階 2) ----------------------------------------------

/// パートの種類(譜起こしの方式の既定を決める)
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PartKind {
    /// 歌・旋律(単音)
    Melody,
    /// ベース(単音・低い)
    Bass,
    /// ピアノ・ギター・その他(和音)
    Poly,
    /// ドラム(キック・スネア・ハイハット・シンバル。GM のドラムの番号で)
    Drums,
}

/// 譜起こしの方式
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoteMethod {
    /// 単音: basic-pitch(単音にまとめる)を基本に、SwiftF0 の方が鳴っている所をはっきり多く覆うときは SwiftF0
    Auto,
    /// 単音: SwiftF0 の音程の列を音符に区切る
    SwiftF0,
    /// 単音: YIN(鼻歌の譜起こしと同じ)
    Yin,
    /// 和音: basic-pitch
    BasicPitch,
    /// ドラム: 打楽器の成分を取り出し、帯域ごとの立ち上がりでキック・スネア・ハイハット・シンバルに分ける(分けたドラムの音から)
    Drums,
    /// ドラム: 分けていない曲そのものから(弱い立ち上がりを候補にしない設定で)
    DrumsMix,
}

impl PartKind {
    pub fn default_method(self) -> NoteMethod {
        match self {
            PartKind::Melody | PartKind::Bass => NoteMethod::Auto,
            PartKind::Poly => NoteMethod::BasicPitch,
            PartKind::Drums => NoteMethod::Drums,
        }
    }

    /// 音域(MIDI)
    fn range(self) -> (f32, f32) {
        match self {
            PartKind::Melody => (40.0, 96.0),
            PartKind::Bass => (24.0, 64.0),
            PartKind::Poly => (21.0, 108.0),
            PartKind::Drums => (35.0, 81.0),
        }
    }
}

/// 起こした音符(秒)
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct RawNote {
    pub start: f64,
    pub end: f64,
    pub pitch: u8,
    pub vel: u8,
}

/// チューニングのずれを打ち消すように音声の高さを変える(長さも少し変わる)。(音声, 新しい時刻 → 元の時刻の倍率)
fn untune(frames: &[f32], sr: f32, cents: f64) -> (Vec<f32>, f64) {
    if cents.abs() < 3.0 {
        return (frames.to_vec(), 1.0);
    }
    // 高さを r 倍にする: 元の 1 サンプルを 1/r サンプルに伸ばす(r < 1 で低く)
    let r = 2f64.powf(-cents / 1200.0);
    let out = glaux_ml::resample(frames, sr, (sr as f64 / r) as f32);
    (out, r)
}

/// パートの音声(分けた音か、ミックス)から音符を起こす。`tuning_cents` は曲のチューニングのずれ(骨組みの解析から)
pub fn transcribe_part(
    frames: &[f32],
    sr: f32,
    kind: PartKind,
    method: NoteMethod,
    tuning_cents: f64,
) -> Result<Vec<RawNote>, String> {
    let (audio, scale) = untune(frames, sr, tuning_cents);
    let (lo, hi) = kind.range();
    let onsets = || -> Vec<f64> {
        glaux_engine::feel::onsets(&audio, sr)
            .iter()
            .filter(|o| o.strength >= 0.15)
            .map(|o| o.time)
            .collect()
    };
    let swift = || -> Result<Vec<RawNote>, String> {
        let pitch = glaux_ml::pitch::track(&audio, sr).map_err(|e| e.to_string())?;
        let on = onsets();
        let mut v = mono_notes(&pitch, &on, &audio, sr, lo, hi);
        snap_to_onsets(&mut v, &on);
        Ok(v)
    };
    let basic = || -> Result<Vec<RawNote>, String> {
        let opts = glaux_ml::PolyOptions {
            min_pitch: lo as u8,
            max_pitch: hi as u8,
            ..Default::default()
        };
        Ok(glaux_ml::transcribe_poly(&audio, sr, &opts)
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|n| RawNote {
                start: n.start_sec,
                end: n.end_sec,
                pitch: n.pitch,
                vel: (40.0 + n.amplitude.clamp(0.0, 1.0) * 87.0) as u8,
            })
            .collect())
    };
    let refine = |v: Vec<RawNote>| refine_note_ends(v, &audio, sr, 0.0);
    let mono = matches!(kind, PartKind::Melody | PartKind::Bass);
    let mut notes = match method {
        NoteMethod::Auto => {
            let a = to_mono(basic()?, kind == PartKind::Bass);
            let b = swift()?;
            // 鳴っている所(音量が最大から 35dB 以内)をどれだけ音符が覆うか。basic-pitch を基本にし、
            // SwiftF0 の方がはっきり多く覆うときだけ替える(basic-pitch が音を拾えない音色)
            // (終わりを決め直す前の音符で比べる。決め直すと短くなり、覆う割合が下がるため)
            let (ca, cb) = (coverage(&a, &audio, sr), coverage(&b, &audio, sr));
            if cb > ca + 0.1 {
                b
            } else {
                refine(a)
            }
        }
        NoteMethod::Drums | NoteMethod::DrumsMix => {
            // 打楽器の成分(分けたドラムの音でも、ほかの楽器の持続音の残りを除ける)
            let perc = glaux_engine::separate::hpss(&audio).percussive;
            let opts = if method == NoteMethod::DrumsMix {
                glaux_engine::drum_transcribe::DrumOptions::mixed()
            } else {
                Default::default()
            };
            glaux_engine::drum_transcribe::transcribe(&perc, sr, &opts)
                .into_iter()
                .map(|h| RawNote {
                    start: h.time,
                    end: h.time + 0.1,
                    pitch: h.kind.gm_note(),
                    vel: h.vel,
                })
                .collect()
        }
        NoteMethod::SwiftF0 => swift()?,
        NoteMethod::Yin => {
            let data = glaux_dsp::SampleData::mono(audio.clone(), sr);
            let opts = glaux_engine::transcribe::TranscribeOptions {
                pitch_lo_hz: 440.0 * 2f32.powf((lo - 69.0) / 12.0),
                pitch_hi_hz: 440.0 * 2f32.powf((hi - 69.0) / 12.0),
                ..Default::default()
            };
            glaux_engine::transcribe::transcribe_mono(&data, &opts)
                .into_iter()
                .map(|n| RawNote {
                    start: n.start_sec,
                    end: n.end_sec,
                    pitch: n.pitch,
                    vel: n.vel,
                })
                .collect()
        }
        NoteMethod::BasicPitch => {
            let v = refine(basic()?);
            if mono {
                to_mono(v, kind == PartKind::Bass)
            } else {
                v
            }
        }
    };
    for n in notes.iter_mut() {
        n.start *= scale;
        n.end *= scale;
    }
    Ok(notes)
}

/// 緩い候補: basic-pitch の最短の長さを 2 フレーム(約 23ms。basic-pitch の時間の分解能の下限)にして、取りこぼしを最小にする。
/// 余分は後の分解(`glaux_engine::notefit`)で落とす前提
pub fn transcribe_candidates(
    frames: &[f32],
    sr: f32,
    kind: PartKind,
) -> Result<Vec<glaux_engine::notefit::Note>, String> {
    let audio = glaux_ml::resample(frames, sr, glaux_ml::MODEL_SAMPLE_RATE);
    let act = glaux_ml::infer(&audio).map_err(|e| e.to_string())?;
    Ok(loose_notes(&act, kind))
}

fn loose_notes(act: &glaux_ml::Activations, kind: PartKind) -> Vec<glaux_engine::notefit::Note> {
    let (lo, hi) = kind.range();
    let popts = glaux_ml::PolyOptions {
        min_pitch: lo as u8,
        max_pitch: hi as u8,
        min_note_secs: 2.0 / 86.0,
        ..Default::default()
    };
    glaux_ml::notes_from_activations(act, &popts)
        .into_iter()
        .map(|n| glaux_engine::notefit::Note {
            start: n.start_sec,
            end: n.end_sec,
            pitch: n.pitch,
            vel: (40.0 + n.amplitude.clamp(0.0, 1.0) * 87.0) as u8,
        })
        .collect()
}

/// 緩い候補([`transcribe_candidates`])と、basic-pitch のフレームごとの活性。活性は、候補が本物かを決める手がかりの 1 つにする
/// (`glaux_engine::phase_carrier`)
pub fn candidates_with_prior(
    frames: &[f32],
    sr: f32,
) -> Result<
    (
        Vec<glaux_engine::notefit::Note>,
        glaux_engine::phase_carrier::PitchPrior,
    ),
    String,
> {
    let audio = glaux_ml::resample(frames, sr, glaux_ml::MODEL_SAMPLE_RATE);
    let act = glaux_ml::infer(&audio).map_err(|e| e.to_string())?;
    let notes = loose_notes(&act, PartKind::Poly);
    let prior = glaux_engine::phase_carrier::PitchPrior {
        times: (0..act.note.len()).map(glaux_ml::frame_to_secs).collect(),
        lo: PartKind::Poly.range().0 as u8,
        pitches: act.note.first().map_or(0, |r| r.len()),
        note: act.note.concat(),
        onset: act.onset.concat(),
    };
    Ok((notes, prior))
}

/// 分けていない曲(ミックス)から、複数のパートをまとめて起こす**以前の方法**(今の経路は [`transcribe_song`] と
/// [`assign_parts`]。評価で比べるために残す)。basic-pitch で 1 回起こし、声部に分ける:
/// 旋律 = 重なっている音のうちいちばん上(G3 以上)、ベース = いちばん下(C4 以下)、和音 = 旋律・ベースに取られなかった残り。
/// `kinds` の順に音符の並びを返す(同じ種類が 2 つあれば、残りを最初の 1 つに入れ、ほかは空)
pub fn transcribe_mix_parts(
    mix: &[f32],
    sr: f32,
    kinds: &[PartKind],
    tuning_cents: f64,
) -> Result<Vec<Vec<RawNote>>, String> {
    let all = transcribe_part(
        mix,
        sr,
        PartKind::Poly,
        NoteMethod::BasicPitch,
        tuning_cents,
    )?;
    Ok(split_voices(&all, kinds))
}

/// 推定した和音の並びから、和音のパートの音符を組み立てる(音符を写すのではなく、和音を積んで小節ごとに鳴らす)。
/// 音色が複雑な曲(ウォブル・ドローン・効果音など)では、曲から音符を起こすより和声が合う。
/// 同じ和音が続く所は 1 つにまとめ、密集の 3〜4 声(G3〜G5)を声部のつながりが滑らかになるよう積む。小節頭ごとに鳴らし直す
pub fn chord_part_notes(sk: &Skeleton) -> Vec<RawNote> {
    // 同じ和音が続く所をまとめる("N" は和音なし)
    let mut spans: Vec<(f64, f64, String)> = Vec::new();
    for c in &sk.chords {
        match spans.last_mut() {
            Some(last) if last.2 == c.symbol && (c.start - last.1).abs() < 0.05 => last.1 = c.end,
            _ => spans.push((c.start, c.end, c.symbol.clone())),
        }
    }
    let parsed: Vec<(f64, f64, glaux_core::chord::Chord)> = spans
        .into_iter()
        .filter_map(|(a, b, sym)| {
            let c = glaux_core::chord::parse(&sym).ok()??;
            Some((a, b, c))
        })
        .collect();
    if parsed.is_empty() {
        return Vec::new();
    }
    let opts = glaux_core::voicing::Options {
        style: glaux_core::voicing::Style::Close,
        voices: 4,
        low: 55,
        high: 79,
        top: None,
        bass: None,
    };
    // 推定した和音には、構成音に無い最低音の分数和音(F#maj7/F など)も出る。積めない和音があると進行全体が失敗するので、
    // そのときは積めない和音を除いて積み直す
    let ok: Vec<bool> = parsed
        .iter()
        .map(|x| glaux_core::voicing::voice_progression(std::slice::from_ref(&x.2), &opts).is_ok())
        .collect();
    let parsed: Vec<_> = parsed
        .into_iter()
        .zip(ok)
        .filter(|(_, k)| *k)
        .map(|(x, _)| x)
        .collect();
    let chords: Vec<glaux_core::chord::Chord> = parsed.iter().map(|x| x.2.clone()).collect();
    let Ok(voiced) = glaux_core::voicing::voice_progression(&chords, &opts) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for ((a, b, _), v) in parsed.iter().zip(&voiced) {
        // 和音の中の小節頭で区切る
        let mut cuts = vec![*a];
        cuts.extend(
            sk.downbeats
                .iter()
                .copied()
                .filter(|d| *d > a + 0.05 && *d < b - 0.05),
        );
        cuts.push(*b);
        for w in cuts.windows(2) {
            for &p in &v.upper {
                out.push(RawNote {
                    start: w[0],
                    end: w[1],
                    pitch: p,
                    vel: 80,
                });
            }
        }
    }
    out
}

/// 曲全体から起こした音符を声部に分ける: 旋律 = 重なっている音のうちいちばん上(G3 以上)、ベース = いちばん下(C4 以下)、
/// 和音 = 旋律・ベースに取られなかった残り。`kinds` の順に音符の並びを返す(同じ種類が 2 つあれば、残りを最初の 1 つに入れ、ほかは空)
pub fn split_voices(all: &[RawNote], kinds: &[PartKind]) -> Vec<Vec<RawNote>> {
    let overlaps = |a: &RawNote, b: &RawNote| -> bool {
        let ov = a.end.min(b.end) - a.start.max(b.start);
        ov > 0.5 * (a.end - a.start).min(0.25)
    };
    let want_melody = kinds.contains(&PartKind::Melody);
    let want_bass = kinds.contains(&PartKind::Bass);
    let mut role = vec![0u8; all.len()]; // 0 = 和音, 1 = 旋律, 2 = ベース
    for (i, n) in all.iter().enumerate() {
        let higher = all.iter().any(|m| m.pitch > n.pitch && overlaps(n, m));
        let lower = all.iter().any(|m| m.pitch < n.pitch && overlaps(n, m));
        if want_bass && !lower && n.pitch <= 60 {
            role[i] = 2;
        } else if want_melody && !higher && n.pitch >= 55 {
            role[i] = 1;
        }
    }
    let pick = |r: u8| -> Vec<RawNote> {
        all.iter()
            .zip(&role)
            .filter(|(_, x)| **x == r)
            .map(|(n, _)| *n)
            .collect()
    };
    let mut used = [false; 3];
    kinds
        .iter()
        .map(|k| {
            let r = match k {
                PartKind::Poly => 0,
                PartKind::Melody => 1,
                PartKind::Bass => 2,
                PartKind::Drums => return Vec::new(),
            };
            if std::mem::replace(&mut used[r as usize], true) {
                return Vec::new();
            }
            let v = pick(r);
            match k {
                PartKind::Poly | PartKind::Drums => v,
                PartKind::Melody => to_mono(v, false),
                PartKind::Bass => to_mono(v, true),
            }
        })
        .collect()
}

/// 和音で起こした音符を単音にまとめる: 立ち上がりが 50ms 以内に重なった音は、ベースなら一番低い音、
/// 旋律なら一番強い音だけを残す(倍音を別の音と取り違えた分を捨てる)。前の音は次の音の頭で切る
fn to_mono(mut notes: Vec<RawNote>, lowest: bool) -> Vec<RawNote> {
    notes.sort_by(|a, b| a.start.total_cmp(&b.start));
    let mut out: Vec<RawNote> = Vec::new();
    let mut i = 0;
    while i < notes.len() {
        let mut j = i + 1;
        while j < notes.len() && notes[j].start - notes[i].start <= 0.05 {
            j += 1;
        }
        let pick = notes[i..j]
            .iter()
            .copied()
            .min_by(|a, b| {
                if lowest {
                    a.pitch.cmp(&b.pitch)
                } else {
                    b.vel.cmp(&a.vel)
                }
            })
            .unwrap_or(notes[i]);
        // 長く伸びた前の音の中で鳴った、前の音の倍音(オクターブ・5 度上)は捨てる
        if let Some(prev) = out.last() {
            let iv = pick.pitch as i32 - prev.pitch as i32;
            if pick.start < prev.end - 0.05 && (iv == 12 || iv == 19 || iv == 24) {
                i = j;
                continue;
            }
        }
        if let Some(prev) = out.last_mut() {
            if prev.end > pick.start {
                prev.end = pick.start;
            }
        }
        if pick.end - pick.start >= 0.04 {
            out.push(pick);
        }
        i = j;
    }
    out
}

/// 音符の頭を、すぐ前(120ms 以内)の立ち上がりへ寄せる(音程が落ち着くまでの遅れを取り戻す)
fn snap_to_onsets(notes: &mut [RawNote], onsets: &[f64]) {
    let mut prev_end = f64::NEG_INFINITY;
    for n in notes.iter_mut() {
        let best = onsets
            .iter()
            .copied()
            .filter(|&o| o <= n.start + 0.02 && o >= n.start - 0.12 && o >= prev_end - 0.01)
            .max_by(|a, b| a.total_cmp(b));
        if let Some(o) = best {
            n.start = o.min(n.start);
        }
        prev_end = n.end;
    }
}

/// basic-pitch の音符の終わりを、音の高さごとの大きさの動きから決め直す: 立ち上がりの直後の最大から
/// END_DROP_DB 下がった所で終える(短くするだけ)。basic-pitch は残響・余韻・ディレイの響きで音符を長く伸ばし、
/// 短く切った音(スタブ・アルペジオ・ベース)の終わりが合わない
fn refine_note_ends(
    mut notes: Vec<RawNote>,
    audio: &[f32],
    sr: f32,
    tuning_cents: f64,
) -> Vec<RawNote> {
    let pe = glaux_engine::tonal::pitch_energy(audio, sr, tuning_cents);
    if pe.db.is_empty() {
        return notes;
    }
    for n in notes.iter_mut() {
        let peak = pe.max(n.pitch, n.start, n.start + 0.06);
        let (i0, i1) = (pe.frame(n.start + 0.03), pe.frame(n.end));
        if let Some(k) = (i0..i1).find(|&k| pe.db[k][n.pitch as usize] < peak - END_DROP_DB) {
            n.end = (k as f64 * pe.hop).max(n.start + 0.03);
        }
    }
    notes
}

/// 音符を終えるとみなす、立ち上がりの直後の最大からの下がり(dB)
const END_DROP_DB: f32 = 12.0;

/// 音が鳴っている所(20ms ごとの音量が最大から 35dB 以内)のうち、どれかの音符が覆っている割合
fn coverage(notes: &[RawNote], audio: &[f32], sr: f32) -> f64 {
    let hop = (0.02 * sr) as usize;
    if hop == 0 || audio.len() < hop {
        return 0.0;
    }
    let db: Vec<f32> = audio
        .chunks(hop)
        .map(|c| {
            10.0 * (c.iter().map(|x| x * x).sum::<f32>() / c.len() as f32)
                .max(1e-12)
                .log10()
        })
        .collect();
    let max = db.iter().cloned().fold(f32::MIN, f32::max);
    let (mut active, mut covered) = (0usize, 0usize);
    for (i, d) in db.iter().enumerate() {
        if *d < max - 35.0 {
            continue;
        }
        active += 1;
        let t = (i as f64 + 0.5) * 0.02;
        if notes.iter().any(|n| n.start <= t && t < n.end) {
            covered += 1;
        }
    }
    if active == 0 {
        0.0
    } else {
        covered as f64 / active as f64
    }
}

/// SwiftF0 の音程の列(16ms ごと)を音符に区切る。
/// 有声のフレームの音程(MIDI、前後 5 フレームの中央値)が、今の音符の音程から 0.7 半音より離れて 2 フレーム続けば次の音符、
/// 2 フレーム以上の無声で音符を閉じる。同じ音程のまま立ち上がり(`onsets`)があれば弾き直しとして分ける。
/// 音程は区間の中央値を四捨五入、強さは立ち上がりの後 50ms の音量から
fn mono_notes(
    pitch: &[glaux_ml::pitch::PitchEstimate],
    onsets: &[f64],
    audio: &[f32],
    sr: f32,
    lo: f32,
    hi: f32,
) -> Vec<RawNote> {
    const HOP: f64 = 0.016;
    const MIN_LEN: f64 = 0.05;
    let raw: Vec<Option<f32>> = pitch
        .iter()
        .map(|p| {
            (p.confidence >= 0.5 && p.f0 > 0.0)
                .then(|| 69.0 + 12.0 * (p.f0 / 440.0).log2())
                .filter(|m| (lo..=hi).contains(m))
        })
        .collect();
    // 有声のフレームだけで中央値(オクターブの飛びを抑える)
    let smooth: Vec<Option<f32>> = (0..raw.len())
        .map(|i| {
            raw[i]?;
            let mut w: Vec<f32> = raw[i.saturating_sub(2)..(i + 3).min(raw.len())]
                .iter()
                .flatten()
                .copied()
                .collect();
            w.sort_by(f32::total_cmp);
            Some(w[w.len() / 2])
        })
        .collect();
    let time = |i: usize| -> f64 { pitch.get(i).map_or(i as f64 * HOP, |p| p.time as f64) };
    // 区切り
    let mut spans: Vec<(usize, usize)> = Vec::new(); // [開始, 終了) フレーム
    let mut cur: Option<(usize, Vec<f32>)> = None;
    let mut gap = 0;
    let mut away = 0;
    for (i, m) in smooth.iter().enumerate() {
        match (m, cur.as_mut()) {
            (None, Some(_)) => {
                gap += 1;
                if gap >= 2 {
                    if let Some((s, _)) = cur.take() {
                        spans.push((s, i + 1 - gap));
                    }
                    gap = 0;
                }
            }
            (None, None) => {}
            (Some(m), None) => {
                cur = Some((i, vec![*m]));
                gap = 0;
                away = 0;
            }
            (Some(m), Some((s, ps))) => {
                gap = 0;
                let mut sorted = ps.clone();
                sorted.sort_by(f32::total_cmp);
                let med = sorted[sorted.len() / 2];
                if (m - med).abs() > 0.7 {
                    away += 1;
                    if away >= 2 {
                        let start = *s;
                        spans.push((start, i - 1));
                        cur = Some((i - 1, vec![*m]));
                        away = 0;
                        continue;
                    }
                } else {
                    away = 0;
                }
                ps.push(*m);
            }
        }
    }
    if let Some((s, _)) = cur {
        spans.push((s, smooth.len()));
    }
    // 区間 [t, t + 30ms) の音量(dB)
    let level = |t: f64| -> f32 {
        let a = ((t.max(0.0) * sr as f64) as usize).min(audio.len());
        let b = (a + (0.03 * sr) as usize).min(audio.len());
        if b <= a {
            return -90.0;
        }
        let e = audio[a..b].iter().map(|x| x * x).sum::<f32>() / (b - a) as f32;
        10.0 * e.max(1e-12).log10()
    };
    // 立ち上がりで弾き直しを分ける。音符の終わりの近く(約 100ms)の立ち上がりは次の音符のものなので分けない。
    // 分けた後ろが前の頭より 6dB 以上小さい・立ち上がりの所で音量が下がっていくなら、弾き直しではなく音を離したときの
    // 音色の変化なので分けない
    // (開始, 終了, 頭が立ち上がりか)
    let mut split: Vec<(usize, usize, bool)> = Vec::new();
    for (s, mut e) in spans {
        let mut start = s;
        let mut attack = true;
        let mut head = level(time(s));
        for &o in onsets {
            let k = ((o / HOP).round() as usize).min(e);
            if k > start + 4 && k + 6 < e {
                let l = level(time(k));
                // 立ち上がりの所で音量が下がっていく = 音を離した所。残りが短ければ余韻なので、音符をそこで終える
                if level(o + 0.01) < level(o - 0.04) - 1.8 {
                    if e - k <= 16 {
                        e = k;
                        break;
                    }
                    continue;
                }
                // 頭より大きく小さい(余韻の中の揺れ)なら分けない
                if l < head - 6.0 {
                    continue;
                }
                split.push((start, k, attack));
                start = k;
                attack = true;
                head = l;
            }
        }
        split.push((start, e, attack));
    }
    // 音程の揺れで分かれた、すき間なく続く同じ音程の区間は 1 つにする(頭が立ち上がりなら弾き直しとして残す)
    let med = |a: usize, b: usize| -> Option<u8> {
        let mut ps: Vec<f32> = smooth[a..b].iter().flatten().copied().collect();
        if ps.is_empty() {
            return None;
        }
        ps.sort_by(f32::total_cmp);
        Some(ps[ps.len() / 2].round().clamp(0.0, 127.0) as u8)
    };
    let onset_at = |k: usize| {
        onsets
            .iter()
            .any(|&o| ((o / HOP).round() as i64 - k as i64).abs() <= 2)
    };
    let mut merged: Vec<(usize, usize, bool)> = Vec::new();
    for seg in split {
        if let Some(last) = merged.last_mut() {
            if last.1 + 1 >= seg.0 && !onset_at(seg.0) && med(last.0, last.1) == med(seg.0, seg.1) {
                last.1 = seg.1;
                continue;
            }
        }
        merged.push(seg);
    }
    let split: Vec<(usize, usize)> = merged.into_iter().map(|(a, b, _)| (a, b)).collect();
    let rms_db = |t: f64| -> f32 {
        let a = ((t * sr as f64) as usize).min(audio.len());
        let b = (a + (0.05 * sr) as usize).min(audio.len());
        if b <= a {
            return -90.0;
        }
        let e = audio[a..b].iter().map(|x| x * x).sum::<f32>() / (b - a) as f32;
        10.0 * e.max(1e-12).log10()
    };
    split
        .into_iter()
        .filter_map(|(s, e)| {
            let mut ps: Vec<f32> = smooth[s..e].iter().flatten().copied().collect();
            if ps.is_empty() {
                return None;
            }
            ps.sort_by(f32::total_cmp);
            let pitch = ps[ps.len() / 2].round().clamp(0.0, 127.0) as u8;
            let (start, end) = (time(s), time(e.saturating_sub(1)) + HOP);
            (end - start >= MIN_LEN).then(|| RawNote {
                start,
                end,
                pitch,
                vel: ((rms_db(start) + 45.0) * 2.2 + 40.0).clamp(20.0, 127.0) as u8,
            })
        })
        .collect()
}

// ---- 格子を曲に写す(段階 2) ---------------------------------------------------

/// 格子を合わせるときの直し(作業場の「格子」の手順のボタン)
#[derive(Clone, Copy, Debug, serde::Deserialize, Serialize)]
pub struct GridOptions {
    /// 小節頭を何拍ずらすか(正 = 後ろへ)
    #[serde(default)]
    pub downbeat_shift: i32,
    /// 拍の取り方: 1 = そのまま、2 = 倍の速さ(拍の間に拍を足す)、0.5 = 半分(1 つおき)
    #[serde(default = "one")]
    pub tempo_factor: f64,
    /// 1 小節の拍数(省略で推定のまま)
    #[serde(default)]
    pub beats_per_bar: Option<u32>,
    /// 弱起なし: 最初の小節頭を 1 小節目にし、その前の音は切る。None なら、前が静か(無音・ノイズ)なら切る
    #[serde(default)]
    pub no_pickup: Option<bool>,
    /// 弱起の小節より前の音(前奏など)を残す(残すなら、その分の小節を前に足す)。None なら切る。
    /// 作業場では、前に音があるかで決める([`resolve_grid`])
    #[serde(default)]
    pub keep_intro: Option<bool>,
}

fn one() -> f64 {
    1.0
}

impl Default for GridOptions {
    fn default() -> Self {
        GridOptions {
            downbeat_shift: 0,
            tempo_factor: 1.0,
            beats_per_bar: None,
            no_pickup: None,
            keep_intro: None,
        }
    }
}

/// 曲に写す格子
#[derive(Clone, Debug, Serialize)]
pub struct GridPlan {
    /// 直した後の拍(音声の秒)
    pub beats: Vec<f64>,
    /// 1 小節の拍数
    pub beats_per_bar: u32,
    /// 最初の拍の前に置く拍の数(弱起・前奏を小節に収める分)。負なら、最初の小節頭の前の拍をその数だけ切った(弱起なし)
    pub lead_beats: i64,
    /// 音声の頭(0 秒)が曲のどの時刻に来るか(秒)。負なら音声の頭を切る
    pub audio_start_sec: f64,
    pub tempo: Vec<glaux_core::time::TempoEvent>,
}

impl GridPlan {
    pub fn tempo_map(&self) -> glaux_core::TempoMap {
        glaux_core::TempoMap::new(self.tempo.clone()).unwrap_or_default()
    }

    /// 音声の時刻(秒)→ 曲の tick
    pub fn tick_of(&self, map: &glaux_core::TempoMap, audio_sec: f64) -> f64 {
        map.seconds_to_tick_f64(self.audio_start_sec + audio_sec)
    }
}

/// 骨組みの拍から、曲のテンポ・拍子の格子を作る。最初の小節頭が小節の頭に来て、音声の頭が曲の 0 秒以降に入るように、
/// 前に拍を足す。拍が 8 つに満たなければ None
pub fn grid_plan(sk: &Skeleton, opts: &GridOptions) -> Option<GridPlan> {
    let ppq = glaux_core::time::PPQ;
    // 拍の取り方
    let mut beats = sk.beats.clone();
    let first_down = sk
        .downbeats
        .first()
        .and_then(|d| beats.iter().position(|b| (b - d).abs() < 1e-3))
        .unwrap_or(0);
    let mut down_idx = first_down;
    if opts.tempo_factor >= 1.5 {
        let mut v = Vec::with_capacity(beats.len() * 2);
        for w in beats.windows(2) {
            v.push(w[0]);
            v.push((w[0] + w[1]) / 2.0);
        }
        if let Some(l) = beats.last() {
            v.push(*l);
        }
        beats = v;
        down_idx *= 2;
    } else if opts.tempo_factor <= 0.75 {
        beats = beats
            .iter()
            .skip(down_idx % 2)
            .step_by(2)
            .copied()
            .collect();
        down_idx /= 2;
    }
    if beats.len() < 8 {
        return None;
    }
    let bpb = opts
        .beats_per_bar
        .or(sk.beats_per_bar)
        .unwrap_or(4)
        .clamp(1, 16);
    // 小節頭をずらす(手で直す)
    let down = (down_idx as i64 + opts.downbeat_shift as i64).rem_euclid(bpb as i64) as u32;
    let map = tempo_map(&beats);
    let first = map.first()?;
    if opts.no_pickup == Some(true) && down > 0 {
        // 弱起なし: 最初の小節頭(down 番目の拍)を曲の 0 にし、その前は切る
        let k = map.iter().rposition(|seg| seg.beat <= down as usize)?;
        let seg = &map[k];
        let t0 = seg.time + (down as usize - seg.beat) as f64 * 60.0 / seg.bpm;
        let mut tempo = vec![glaux_core::time::TempoEvent {
            tick: glaux_core::Tick(0),
            bpm: seg.bpm,
        }];
        for seg in map.iter().skip(k + 1) {
            tempo.push(glaux_core::time::TempoEvent {
                tick: glaux_core::Tick((seg.beat as u64 - down as u64) * ppq),
                bpm: seg.bpm,
            });
        }
        return Some(GridPlan {
            beats,
            beats_per_bar: bpb,
            lead_beats: -(down as i64),
            audio_start_sec: -t0,
            tempo,
        });
    }
    let bpm0 = first.bpm;
    // 最初の拍(beats[0])の前の拍: 最初の小節頭(down 番目の拍)を小節の頭にそろえる
    let mut lead = (bpb - down % bpb) % bpb;
    // 弱起の小節より前にも音(前奏)があるなら、それが曲の 0 秒より後に入るよう 1 小節ずつ足す。無ければその前を切る
    if opts.keep_intro == Some(true) {
        while (lead as f64) * 60.0 / bpm0 < first.time {
            lead += bpb;
        }
    }
    let audio_start_sec = lead as f64 * 60.0 / bpm0 - first.time;
    let mut tempo = vec![glaux_core::time::TempoEvent {
        tick: glaux_core::Tick(0),
        bpm: bpm0,
    }];
    for seg in map.iter().skip(1) {
        tempo.push(glaux_core::time::TempoEvent {
            tick: glaux_core::Tick((seg.beat as u64 + lead as u64) * ppq),
            bpm: seg.bpm,
        });
    }
    let lead = lead as i64;
    Some(GridPlan {
        beats,
        beats_per_bar: bpb,
        lead_beats: lead,
        audio_start_sec,
        tempo,
    })
}

/// 最初の小節頭より前が静か(曲全体より 20dB 以上小さい: 無音・ノイズ・拍の推定のはみ出し)なら、弱起なしにする
pub fn auto_no_pickup(sk: &Skeleton, mix: &[f32], sr: f32) -> bool {
    let Some(&d) = sk.downbeats.first() else {
        return false;
    };
    // 小節頭の拍の推定は 20ms 刻みで少し遅れることがあるので、小節頭の音の立ち上がりを含めないよう 60ms 手前まで
    let n = (((d - 0.06).max(0.0) * sr as f64) as usize).min(mix.len());
    if n < (0.05 * sr) as usize {
        return false;
    }
    let db = |x: &[f32]| {
        10.0 * (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32)
            .max(1e-12)
            .log10()
    };
    db(&mix[..n]) < db(mix) - 20.0
}

/// 格子を作る(弱起の有無が決まっていなければ、`auto_no_pickup` で決める)。決めた弱起の有無も返す
pub fn resolve_grid(
    sk: &Skeleton,
    mix: &[f32],
    sr: f32,
    opts: &GridOptions,
) -> Option<(GridPlan, bool)> {
    let mut o = *opts;
    if o.no_pickup.is_none() {
        o.no_pickup = Some(auto_no_pickup(sk, mix, sr));
    }
    if o.keep_intro.is_none() {
        // 弱起の小節の頭より前に音があるか(曲全体より 20dB 以上小さければ無いとみなす)
        let p = grid_plan(
            sk,
            &GridOptions {
                keep_intro: Some(false),
                ..o
            },
        )?;
        let n = ((((-p.audio_start_sec) - 0.06).max(0.0) * sr as f64) as usize).min(mix.len());
        let db = |x: &[f32]| {
            10.0 * (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32)
                .max(1e-12)
                .log10()
        };
        o.keep_intro = Some(n >= (0.05 * sr) as usize && db(&mix[..n]) >= db(mix) - 20.0);
    }
    let plan = grid_plan(sk, &o)?;
    let cut = plan.lead_beats < 0;
    Some((plan, cut))
}

/// 格子を曲に写すコマンド: テンポ・拍子を置き換え、参考曲のクリップを格子に合う位置・長さへ動かす
pub fn grid_commands(
    project: &glaux_core::Project,
    plan: &GridPlan,
) -> Result<Vec<glaux_core::Command>, String> {
    use glaux_core::{ClipContent, Command, Tick};
    let map = plan.tempo_map();
    let mut cmds = vec![
        Command::SetTempo {
            events: plan.tempo.clone(),
        },
        Command::SetTimeSig {
            events: vec![glaux_core::time::TimeSigEvent::new(
                Tick(0),
                plan.beats_per_bar as u8,
                4,
            )],
        },
    ];
    for t in project.tracks.iter().filter(|t| t.reference) {
        for c in &t.clips {
            // 骨組みは素材の頭(0 秒)から解析している。格子の前を切るときは、素材の読み始めをその分にする
            let ClipContent::Audio { asset, .. } = &c.content else {
                continue;
            };
            let Some(meta) = project.assets.get(asset) else {
                continue;
            };
            let rate = meta.sample_rate.max(1) as f64;
            let offset = (((-plan.audio_start_sec).max(0.0) * rate) as u64).min(meta.frames);
            let secs = meta.frames.saturating_sub(offset) as f64 / rate;
            let start_sec = plan.audio_start_sec.max(0.0);
            let start = map.seconds_to_tick(start_sec);
            let end = map.seconds_to_tick(start_sec + secs);
            let mut clip = c.clone();
            clip.start = start;
            clip.length = Tick(end.0.saturating_sub(start.0).max(1));
            if let ClipContent::Audio {
                offset_samples,
                stretch,
                reverse,
                pitch_semitones,
                warp_markers,
                ..
            } = &mut clip.content
            {
                *offset_samples = offset;
                // 骨組みと音符は素材そのままの音から取っているので、素材を頭からそのままの速さ・向き・高さで置き直す
                // (古い時刻のワープ、元のテンポへの追従などが残ると、格子や起こした音符とずれる)
                *stretch = glaux_core::Stretch::None;
                *reverse = false;
                *pitch_semitones = 0.0;
                warp_markers.clear();
            }
            cmds.push(Command::ReplaceClip {
                id: c.id.clone(),
                clip,
            });
        }
    }
    Ok(cmds)
}

/// 起こすパート(作業場の「パート」の手順)
#[derive(Clone, Debug, serde::Deserialize, Serialize)]
pub struct PartSpec {
    /// トラックの名前
    pub name: String,
    pub kind: PartKind,
    /// GM の音色の番号(GM 音源があれば使う)
    #[serde(default)]
    pub program: Option<u16>,
    /// 電子音楽の役割(伸ばす・刻む・線)。あれば、楽器の譜起こしの代わりに役割を見分けて組み立て、役割の内蔵の音色で鳴らす
    #[serde(default)]
    pub role: Option<crate::roles::Role>,
}

/// パートのトラックを作るコマンド。音符の時刻(音声の秒)を格子で tick にし、`quantize`(0〜1)の強さで 16 分の格子へ寄せる。
/// 音色は `sound`([`crate::recon_timbre`] で決めたもの)
pub fn part_track_commands(
    plan: &GridPlan,
    part: &PartSpec,
    notes: &[RawNote],
    quantize: f64,
    sound: &crate::recon_timbre::Sound,
) -> Vec<glaux_core::Command> {
    let phys: Vec<crate::recon_physics::PhysicalNote> = notes
        .iter()
        .map(|&note| crate::recon_physics::PhysicalNote {
            note,
            articulation: Default::default(),
        })
        .collect();
    part_track_commands_physical(plan, part, &phys, quantize, sound)
}

/// 物理逆推定で奏法が付与されたノート列からトラック作成コマンドを生成する
pub fn part_track_commands_physical(
    plan: &GridPlan,
    part: &PartSpec,
    notes: &[crate::recon_physics::PhysicalNote],
    quantize: f64,
    sound: &crate::recon_timbre::Sound,
) -> Vec<glaux_core::Command> {
    use glaux_core::{
        Clip, ClipContent, ClipId, Command, Note, NoteId, Tick, Track, TrackId, TrackKind,
    };
    let ppq = glaux_core::time::PPQ as f64;
    let map = plan.tempo_map();
    let grid = ppq / 4.0;
    let q = quantize.clamp(0.0, 1.0);
    let snap = |t: f64| -> f64 {
        let g = (t / grid).round() * grid;
        t + (g - t) * q
    };
    let mut out: Vec<Note> = notes
        .iter()
        .filter_map(|pn| {
            let n = pn.note;
            // 曲の頭より前(弱起なしで切った所)の音は捨て、またがる音は頭から
            if plan.audio_start_sec + n.end <= 0.0 {
                return None;
            }
            let a = snap(plan.tick_of(&map, n.start.max(-plan.audio_start_sec))).max(0.0);
            let b = snap(plan.tick_of(&map, n.end)).max(a + if q > 0.5 { grid } else { 30.0 });
            (b > a).then(|| Note {
                locked: false,
                id: NoteId::new(),
                pos: Tick(a.round() as u64),
                dur: Tick((b - a).round().max(1.0) as u64),
                pitch: n.pitch,
                vel: n.vel.clamp(1, 127),
                articulation: pn.articulation,
                pitch_curve: vec![],
                glide_ms: None,
                vibrato: None,
                volume_curve: vec![],
                brightness_curve: vec![],
                condition: None,
            })
        })
        .collect();
    out.sort_by_key(|n| (n.pos, n.pitch));
    // 同じ位置・同じ高さの重なりは 1 つに
    out.dedup_by(|b, a| a.pos == b.pos && a.pitch == b.pitch);
    let bar = ppq * plan.beats_per_bar as f64;
    let last = out.iter().map(|n| n.pos.0 + n.dur.0).max().unwrap_or(0) as f64;
    let length = ((last / bar).ceil().max(1.0) * bar) as u64;
    let tid = TrackId::new();
    let mut track = Track::new(tid.clone(), part.name.clone(), TrackKind::Midi);
    track.device = Some(sound.device.clone());
    track.effects = sound.effects.clone();
    let mut clip = Clip::new_midi(ClipId::new(), part.name.clone(), Tick(0), Tick(length));
    if let ClipContent::Midi { notes: n, .. } = &mut clip.content {
        *n = out;
    }
    vec![
        Command::AddTrack { track, index: None },
        Command::AddClip { track: tid, clip },
    ]
}

// ---- 作業場(画面と AI の道具が共用) ------------------------------------------

/// 参考曲のクリップの素材(頭から最後まで)と骨組み。時刻は素材の頭から(クリップの読み始めに左右されない)
#[derive(Clone)]
pub struct Reference {
    pub skeleton: std::sync::Arc<Skeleton>,
    /// モノラルにした音((L + R) / 2)
    pub frames: std::sync::Arc<Vec<f32>>,
    /// 左右の差((L − R) / 2)。モノラルの素材なら None
    pub side: Option<std::sync::Arc<Vec<f32>>>,
    pub sample_rate: f32,
}

impl Reference {
    fn mix(&self) -> MixAudio<'_> {
        MixAudio {
            mid: &self.frames,
            side: self.side.as_ref().map(|s| &s[..]),
            sample_rate: self.sample_rate,
        }
    }
}

/// 参考曲のクリップの骨組みを解析する。同じ素材は解析し直さない
pub fn clip_skeleton(
    project: &glaux_core::Project,
    dir: &std::path::Path,
    clip_id: &glaux_core::ClipId,
) -> Result<Reference, String> {
    use std::sync::{Arc, Mutex};
    static CACHE: Mutex<Vec<(String, Reference)>> = Mutex::new(Vec::new());
    let clip = project
        .tracks
        .iter()
        .find_map(|t| t.clips.iter().find(|c| &c.id == clip_id))
        .ok_or_else(|| format!("クリップが見つかりません: {clip_id}"))?;
    let glaux_core::ClipContent::Audio { asset, .. } = &clip.content else {
        return Err(format!("{clip_id} は音声クリップではありません"));
    };
    let key = asset.to_string();
    if let Some((_, r)) = CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|e| e.0 == key)
    {
        return Ok(r.clone());
    }
    let meta = project
        .assets
        .get(asset)
        .ok_or_else(|| format!("アセットが見つかりません: {asset}"))?;
    let data = glaux_engine::load_wav(&dir.join(&meta.path))?;
    let sk = analyze(&data.frames, data.sample_rate, Default::default())?;
    let r = Reference {
        skeleton: Arc::new(sk),
        frames: Arc::new(data.frames),
        side: data.side.map(Arc::new),
        sample_rate: data.sample_rate,
    };
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    cache.insert(0, (key, r.clone()));
    cache.truncate(3);
    Ok(r)
}

/// 格子の小節頭の音声の時刻(秒)と小節の番号(1 始まり)。弱起の小節(頭が音声の前にある小節)も含む
pub fn grid_bars(plan: &GridPlan) -> Vec<(u32, f64)> {
    let map = plan.tempo_map();
    let bar = glaux_core::time::PPQ * plan.beats_per_bar.max(1) as u64;
    let end = plan.beats.last().copied().unwrap_or(0.0) + 1.0;
    let mut out = Vec::new();
    for n in 0u32.. {
        let t = map.tick_to_seconds(glaux_core::Tick(n as u64 * bar)) - plan.audio_start_sec;
        if t > end || n > 5000 {
            break;
        }
        let next =
            map.tick_to_seconds(glaux_core::Tick((n as u64 + 1) * bar)) - plan.audio_start_sec;
        if next > 0.0 {
            out.push((n + 1, t));
        }
    }
    out
}

/// 作業場の画面に出す骨組みと格子(拍・小節頭・小節ごとの和音・テンポ)
pub fn workspace_json(sk: &Skeleton, plan: &GridPlan, no_pickup: bool) -> serde_json::Value {
    use serde_json::json;
    let r3 = |v: f64| (v * 1000.0).round() / 1000.0;
    let bars = grid_bars(plan);
    let bounds: Vec<(f64, f64)> = bars
        .iter()
        .enumerate()
        .map(|(k, &(_, t))| {
            let end = bars.get(k + 1).map_or(sk.duration_sec, |b| b.1);
            (t.max(0.0), end)
        })
        .collect();
    let names = bar_chord_names(&sk.chords, &bounds);
    json!({
        "duration_sec": r3(sk.duration_sec),
        "beats": plan.beats.iter().take(4000).map(|b| r3(*b)).collect::<Vec<_>>(),
        "bars": bars.iter().zip(&names).take(1000).map(|(&(n, t), c)| json!({"bar": n, "time": r3(t), "chords": c})).collect::<Vec<_>>(),
        "beats_per_bar": plan.beats_per_bar,
        "lead_beats": plan.lead_beats,
        "no_pickup": no_pickup,
        "audio_start_sec": r3(plan.audio_start_sec),
        "tempo": plan.tempo.iter().map(|e| json!({"tick": e.tick.0, "bpm": e.bpm})).collect::<Vec<_>>(),
        "bpm": sk.bpm,
        "key": sk.key,
        "tuning_cents": sk.tuning_cents,
        "groove": sk.groove,
        "summary": skeleton_json(sk, "", None)["summary"],
    })
}

/// 区間の印(構成の解析から): 格子の小節頭で区切って、区間の頭に役割の名前を置く
pub fn section_commands(frames: &[f32], sr: f32, plan: &GridPlan) -> Vec<glaux_core::Command> {
    let bars = grid_bars(plan);
    let downs: Vec<f64> = bars.iter().map(|b| b.1).filter(|t| *t >= 0.0).collect();
    let Ok(st) = glaux_engine::structure::analyze(frames, sr, &downs) else {
        return Vec::new();
    };
    let map = plan.tempo_map();
    let sections = st
        .sections
        .iter()
        .filter_map(|s| {
            let t = st.bar_bounds.get(s.start_bar - 1)?.0;
            let tick = plan.tick_of(&map, t).round().max(0.0) as u64;
            // 小節の頭へ寄せる
            let bar = glaux_core::time::PPQ * plan.beats_per_bar as u64;
            let tick = (tick + bar / 2) / bar * bar;
            Some(glaux_core::SectionMarker {
                tick: glaux_core::Tick(tick),
                name: if s.role_ja.is_empty() {
                    s.label.clone()
                } else {
                    s.role_ja.to_owned()
                },
                ..Default::default()
            })
        })
        .collect::<Vec<_>>();
    if sections.is_empty() {
        return Vec::new();
    }
    vec![glaux_core::Command::SetSections { sections }]
}

/// 起こすパートの頼み(音の素: None なら参考曲そのもの、Some ならそのパートだけを分けた音のファイル。参考曲の素材と頭がそろっていること)
#[derive(Clone, Debug, serde::Deserialize, Serialize)]
pub struct PartRequest {
    #[serde(flatten)]
    pub spec: PartSpec,
    #[serde(default)]
    pub source: Option<String>,
    /// 和音のパート(poly)を、音符を起こすのではなく、推定した和音から組み立てる(`chord_part_notes`)
    #[serde(default)]
    pub from_chords: bool,
}

/// 参考曲を分離ツール(利用者が入れた Demucs)で分けた音のファイル
#[derive(Clone, Debug, Default, Serialize)]
pub struct SeparatedFiles {
    pub vocals: Option<String>,
    pub drums: Option<String>,
    pub bass: Option<String>,
    pub other: Option<String>,
    /// 旋律を起こす音: 歌があれば歌、ほぼ空(楽器だけの曲)なら「その他」(旋律の楽器はそこに入る)
    pub melody: Option<String>,
}

/// 分けた歌が「その他」よりこれ以上小さければ、歌は無いとみなす(dB)
const NO_VOCALS_DB: f32 = 20.0;

/// 旋律を「その他」から起こすか(分けた歌が「その他」より NO_VOCALS_DB 以上小さい = 楽器だけの曲)
pub fn melody_from_other(vocals: &[f32], other: &[f32]) -> bool {
    let rms = |x: &[f32]| -> f32 {
        let e = x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32;
        10.0 * (e + 1e-12).log10()
    };
    rms(vocals) < rms(other) - NO_VOCALS_DB
}

/// 参考曲のクリップの素材と、それを分けた音の置き場所
fn stem_dir(
    project: &glaux_core::Project,
    dir: &std::path::Path,
    clip_id: &glaux_core::ClipId,
) -> Result<(String, std::path::PathBuf), String> {
    let clip = project
        .tracks
        .iter()
        .find_map(|t| t.clips.iter().find(|c| &c.id == clip_id))
        .ok_or_else(|| format!("クリップが見つかりません: {clip_id}"))?;
    let glaux_core::ClipContent::Audio { asset, .. } = &clip.content else {
        return Err(format!("{clip_id} は音声クリップではありません"));
    };
    let meta = project
        .assets
        .get(asset)
        .ok_or_else(|| format!("アセットが見つかりません: {asset}"))?;
    let out = dir
        .join("cache")
        .join("recon")
        .join(asset.to_string().replace(':', "_"));
    Ok((meta.path.clone(), out))
}

/// 分けた音の名前(`run_demucs` の並び)
const STEMS: [&str; 4] = ["vocals", "drums", "bass", "other"];

/// 参考曲の素材を前に分けた音(4 つそろっていなければ None)。素材が替わる編集(ノーマライズ・エフェクトの焼き込みなど)を
/// した後は、別の素材なので None になる
pub fn separated_files(
    project: &glaux_core::Project,
    dir: &std::path::Path,
    clip_id: &glaux_core::ClipId,
) -> Option<SeparatedFiles> {
    let (_, out) = stem_dir(project, dir, clip_id).ok()?;
    let path = |n: &str| out.join(format!("{n}.wav"));
    if !STEMS.iter().all(|n| path(n).is_file()) {
        return None;
    }
    let p = |n: &str| Some(path(n).to_string_lossy().into_owned());
    let mono = |n: &str| {
        glaux_engine::load_wav_mono(&path(n))
            .map(|d| d.frames)
            .unwrap_or_default()
    };
    let melody = if melody_from_other(&mono("vocals"), &mono("other")) {
        p("other")
    } else {
        p("vocals")
    };
    Some(SeparatedFiles {
        vocals: p("vocals"),
        drums: p("drums"),
        bass: p("bass"),
        other: p("other"),
        melody,
    })
}

/// 参考曲の素材(頭から最後まで)を Demucs で 4 つ(歌・ドラム・ベース・その他)に分け、曲のフォルダの
/// `cache/recon/<素材>/` に置く。一度分けた素材は分け直さない。Demucs が無ければエラー(入れ方の案内つき)
pub fn separate_reference(
    project: &glaux_core::Project,
    dir: &std::path::Path,
    clip_id: &glaux_core::ClipId,
) -> Result<SeparatedFiles, String> {
    if let Some(files) = separated_files(project, dir, clip_id) {
        return Ok(files);
    }
    let (source, out) = stem_dir(project, dir, clip_id)?;
    let data = glaux_engine::load_wav(&dir.join(&source))?;
    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    let stems =
        crate::stems::run_demucs(&data.frames, data.side.as_deref(), data.sample_rate, &out)?;
    // run_demucs は 歌・ドラム・ベース・その他 の順
    for (n, (_, mid, side)) in STEMS.iter().zip(&stems) {
        crate::stems::write_wav_ms(
            &out.join(format!("{n}.wav")),
            mid,
            side.as_deref(),
            data.sample_rate as u32,
        )?;
    }
    separated_files(project, dir, clip_id).ok_or_else(|| "分けた音を読めません".to_owned())
}

/// 分離ツール(Demucs)がこの PC に入っているか
pub fn separator_available() -> bool {
    crate::stems::find_demucs().is_some()
}

/// 起こしたパート 1 つの結果(画面と AI に見せる)
#[derive(Clone, Debug, Serialize)]
pub struct PartReport {
    pub name: String,
    /// 音符の数(0 ならトラックを作っていない)
    pub notes: usize,
    /// 選んだ音色の名前(トラックを作ったときだけ)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sound: Option<String>,
    /// 音色を参考曲の響きに合わせて選んだか(false なら決まった音色)
    pub matched: bool,
    /// 参考曲の中のこのパートの音の特徴(測れたときだけ)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub features: Option<crate::recon_timbre::Features>,
    /// 物理逆問題で除去された偽倍音・混変調ゴースト数
    #[serde(default, skip_serializing_if = "is_zero")]
    pub pruned_ghosts: usize,
    /// 物理逆問題で推定された奏法の内訳（Normal 以外が含まれるときのみ表示）
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub articulations: std::collections::BTreeMap<String, usize>,
}

fn is_zero(v: &usize) -> bool {
    *v == 0
}

impl PartReport {
    fn new(name: &str, notes: usize, sound: Option<&crate::recon_timbre::Sound>) -> Self {
        PartReport {
            name: name.to_owned(),
            notes,
            sound: sound.map(|s| s.label()),
            matched: sound.is_some_and(|s| s.matched),
            features: sound.and_then(|s| s.features.clone()),
            pruned_ghosts: 0,
            articulations: std::collections::BTreeMap::new(),
        }
    }
}

/// 起こした結果: (コマンド, パートごとの結果)
pub type TranscribedParts = (Vec<glaux_core::Command>, Vec<PartReport>);

/// パートごとの音色を決める。音色を測る音は、パートの音の素(分けた音)があればそれ、無ければ、参考曲を分けた音が
/// 前に作ってあればその中の対応する音(`stems`)、無ければ参考曲そのもの
pub fn part_sounds(
    sk: &Skeleton,
    mix: &[f32],
    sr: f32,
    parts: &[PartRequest],
    notes: &[Vec<RawNote>],
    stems: Option<&SeparatedFiles>,
    opts: &crate::recon_timbre::TimbreOptions,
) -> Vec<Option<crate::recon_timbre::Sound>> {
    let soundfont = crate::recon_timbre::gm_soundfont();
    let choices = parts
        .iter()
        .zip(notes)
        .enumerate()
        .map(|(i, (p, n))| {
            if n.is_empty() {
                return None;
            }
            let path = p.source.clone().or_else(|| {
                let s = stems?;
                match p.spec.kind {
                    PartKind::Melody => s.melody.clone(),
                    PartKind::Bass => s.bass.clone(),
                    PartKind::Drums => s.drums.clone(),
                    PartKind::Poly => s.other.clone(),
                }
            });
            // 読めなければ参考曲そのものから(音符はもう起こせているので、音色のために失敗にはしない)
            let stem = path
                .filter(|_| opts.auto)
                .and_then(|f| crate::sound::load_file(std::path::Path::new(&f)).ok());
            let (audio, rate) = match &stem {
                Some(s) => (s.frames.as_slice(), s.sample_rate),
                None => (mix, sr),
            };
            // 曲全体から測るときは、ほかのパートの音符と重なる所を除く
            let others: Vec<RawNote> = if stem.is_none() {
                let pitched = |j: usize| j != i && parts[j].spec.kind != PartKind::Drums;
                (0..parts.len())
                    .filter(|&j| pitched(j))
                    .flat_map(|j| notes[j].iter().copied())
                    .collect()
            } else {
                Vec::new()
            };
            Some(crate::recon_timbre::candidates(
                &p.spec,
                n,
                &others,
                audio,
                rate,
                sk.tuning_cents,
                soundfont.as_deref(),
                opts,
            ))
        })
        .collect();
    crate::recon_timbre::settle(choices, parts, notes, mix, sr)
}

/// 譜起こしエンジンの選択
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum TranscribeEngine {
    /// 既定（basic-pitch + notefit + Common Fate。`GLAUX_USE_YOURMT3=1` で YourMT3+ 優先）
    #[default]
    Auto,
    /// 軽量高速な `basic-pitch + notefit + Common Fate`（エレクトロ密集シンセにも強い）
    BasicPitch,
    /// 多楽器 Neural AMT `YourMT3+`（純 Rust ONNX。生楽器・ギター・ピアノ・ドラムに極めて強い）
    YourMt3,
}

impl TranscribeEngine {
    pub fn parse(s: Option<&str>) -> Result<Self, String> {
        match s.unwrap_or("auto") {
            "" | "auto" => Ok(TranscribeEngine::Auto),
            "basic_pitch" | "basic-pitch" | "legacy" => Ok(TranscribeEngine::BasicPitch),
            "yourmt3" | "yourmt3+" | "ymt3" => Ok(TranscribeEngine::YourMt3),
            other => Err(format!(
                "engine は auto / basic_pitch / yourmt3 のいずれかです: {other}"
            )),
        }
    }
}

/// 参考曲からパートを起こし、格子とトラックを置くコマンドにする。(コマンド, パートごとの音符の数)
pub fn transcribe_commands(
    project: &glaux_core::Project,
    dir: &std::path::Path,
    clip_id: &glaux_core::ClipId,
    opts: &GridOptions,
    parts: &[PartRequest],
    quantize: f64,
    timbre: &crate::recon_timbre::TimbreOptions,
) -> Result<TranscribedParts, String> {
    transcribe_commands_with_engine(
        project,
        dir,
        clip_id,
        opts,
        parts,
        quantize,
        timbre,
        TranscribeEngine::Auto,
    )
}

/// エンジンを明示指定して参考曲からパートを起こす。
#[allow(clippy::too_many_arguments)]
pub fn transcribe_commands_with_engine(
    project: &glaux_core::Project,
    dir: &std::path::Path,
    clip_id: &glaux_core::ClipId,
    opts: &GridOptions,
    parts: &[PartRequest],
    quantize: f64,
    timbre: &crate::recon_timbre::TimbreOptions,
    engine: TranscribeEngine,
) -> Result<TranscribedParts, String> {
    let _job = glaux_engine::budget::heavy();
    let reference = clip_skeleton(project, dir, clip_id)?;
    let (sk, mix, sr) = (
        &reference.skeleton,
        &reference.frames[..],
        reference.sample_rate,
    );
    let (plan, _) = resolve_grid(sk, mix, sr, opts).ok_or("拍が少なすぎて格子を作れません")?;
    let mut cmds = grid_commands(project, &plan)?;

    let mut resolved_parts = parts.to_vec();
    let use_ymt3 = match engine {
        TranscribeEngine::YourMt3 => {
            if !glaux_ml::yourmt3::available() {
                return Err(format!(
                    "YourMT3+ モデルが未導入です（配置先: {}）",
                    glaux_ml::yourmt3::model_dir().display()
                ));
            }
            true
        }
        TranscribeEngine::Auto => {
            glaux_ml::yourmt3::available() && std::env::var_os("GLAUX_USE_YOURMT3").is_some()
        }
        TranscribeEngine::BasicPitch => false,
    };

    let notes = if use_ymt3
        && resolved_parts
            .iter()
            .all(|p| p.source.is_none() && p.spec.role.is_none() && !p.from_chords)
    {
        let (ymt_notes, ymt_progs) =
            transcribe_requests_yourmt3(&reference.mix(), &resolved_parts)?;
        // YourMT3+ が推定した優勢 GM プログラムを未指定パートへ反映（後段の音色選定・物理逆問題へ橋渡し）
        for (p, prog) in resolved_parts.iter_mut().zip(ymt_progs) {
            if p.spec.program.is_none() {
                if let Some(pr) = prog {
                    p.spec.program = Some(pr as u16);
                }
            }
        }
        ymt_notes
    } else {
        transcribe_requests_legacy(sk, &reference.mix(), &resolved_parts)?
    };

    let stems = separated_files(project, dir, clip_id);
    let sounds = part_sounds(sk, mix, sr, &resolved_parts, &notes, stems.as_ref(), timbre);
    let mut counts = Vec::new();
    for ((p, notes), sound) in resolved_parts.iter().zip(&notes).zip(&sounds) {
        let Some(sound) = sound else {
            counts.push(PartReport::new(&p.spec.name, notes.len(), None));
            continue;
        };
        // 物理音源が選ばれたパートでは、物理順シミュレーション逆問題で偽倍音ゴースト除去＋奏法逆推定を適用
        let (phys_notes, pruned_ghosts, articulations) =
            if crate::recon_physics::is_physical_instrument(&sound.device)
                && p.spec.kind != PartKind::Drums
                && !notes.is_empty()
            {
                let stem_path = p.source.clone().or_else(|| {
                    let s = stems.as_ref()?;
                    match p.spec.kind {
                        PartKind::Melody => s.melody.clone(),
                        PartKind::Bass => s.bass.clone(),
                        PartKind::Drums => s.drums.clone(),
                        PartKind::Poly => s.other.clone(),
                    }
                });
                let stem =
                    stem_path.and_then(|f| crate::sound::load_file(std::path::Path::new(&f)).ok());
                let (part_audio, part_sr) = match &stem {
                    Some(s) => (s.frames.as_slice(), s.sample_rate),
                    None => (mix, sr),
                };
                let (pn, _, _, summary) = crate::recon_physics::analyze_physical_performance(
                    notes,
                    part_audio,
                    part_sr,
                    sk.tuning_cents,
                    &sound.device,
                    &sound.effects,
                    false,
                );
                let non_normal = summary.articulation_counts.keys().any(|k| k != "Normal");
                (
                    pn,
                    summary.pruned_ghosts.len(),
                    if non_normal {
                        summary.articulation_counts
                    } else {
                        Default::default()
                    },
                )
            } else {
                (
                    notes
                        .iter()
                        .map(|&note| crate::recon_physics::PhysicalNote {
                            note,
                            articulation: Default::default(),
                        })
                        .collect(),
                    0,
                    Default::default(),
                )
            };
        let mut rep = PartReport::new(&p.spec.name, phys_notes.len(), Some(sound));
        rep.pruned_ghosts = pruned_ghosts;
        rep.articulations = articulations;
        counts.push(rep);
        cmds.extend(part_track_commands_physical(
            &plan,
            &p.spec,
            &phys_notes,
            quantize,
            sound,
        ));
    }
    Ok((cmds, counts))
}

/// 頼まれたパートを起こす(音の素ごとに)。時刻は参考曲の素材の秒。
///
/// 参考曲そのものから起こすパートは、曲全体を 1 回起こしてトラックに振り分け([`transcribe_song`])、パートへ割り当てる
/// YourMT3+ の GM ドラムキーを Glaux 標準ドラムキットの主要キーへ正規化
fn normalize_drum_pitch(p: u8) -> u8 {
    match p {
        35 => 36,           // Acoustic Bass Drum -> Kick
        37 | 40 => 38,      // Side Stick / Electric Snare -> Snare
        44 => 42,           // Pedal Hi-Hat -> Closed Hi-Hat
        52 | 55 | 57 => 49, // Chinese/Splash/Crash 2 -> Crash
        53 | 59 => 51,      // Ride Bell / Ride 2 -> Ride
        _ => p,
    }
}

/// YourMT3+ のパート割り当て結果: `(パートごとのノート列, 各パートの優勢 GM プログラム番号)`
pub type YourMt3Mapped = (Vec<Vec<RawNote>>, Vec<Option<u8>>);

/// YourMT3+ の多楽器ノート列を要求された [`PartRequest`] へ割り当てる。
pub fn map_yourmt3_to_parts(
    mt_notes: &[glaux_ml::yourmt3::MultiTrackNote],
    parts: &[PartRequest],
) -> YourMt3Mapped {
    use glaux_ml::yourmt3::{instrument_group, InstrumentGroup};
    use std::collections::BTreeMap;

    let to_raw = |n: &glaux_ml::yourmt3::MultiTrackNote| RawNote {
        start: n.start_sec,
        end: n.end_sec,
        pitch: if n.is_drum {
            normalize_drum_pitch(n.pitch)
        } else {
            n.pitch
        },
        vel: 100,
    };

    let mut out: Vec<Vec<RawNote>> = vec![Vec::new(); parts.len()];
    let mut dom_prog: Vec<Option<u8>> = vec![None; parts.len()];
    let mut used = vec![false; mt_notes.len()];
    let single_part = parts.len() == 1;

    // 1. ドラム
    for (pi, p) in parts.iter().enumerate() {
        if p.spec.kind == PartKind::Drums && p.spec.role.is_none() {
            for (ni, n) in mt_notes.iter().enumerate() {
                if n.is_drum && !used[ni] {
                    used[ni] = true;
                    out[pi].push(to_raw(n));
                }
            }
            break;
        }
    }

    // 2. ベース（InstrumentGroup::Bass を最優先、無ければ低音域 <= 60、単一パートなら全非ドラム）
    if let Some(pi) = parts
        .iter()
        .position(|p| p.spec.kind == PartKind::Bass && p.spec.role.is_none())
    {
        let mut bass_idx: Vec<usize> = mt_notes
            .iter()
            .enumerate()
            .filter(|&(ni, n)| {
                !used[ni]
                    && !n.is_drum
                    && instrument_group(n.program, false) == InstrumentGroup::Bass
            })
            .map(|(ni, _)| ni)
            .collect();
        if bass_idx.is_empty() {
            bass_idx = mt_notes
                .iter()
                .enumerate()
                .filter(|&(ni, n)| !used[ni] && !n.is_drum && (single_part || n.pitch <= 60))
                .map(|(ni, _)| ni)
                .collect();
        }
        let mut prog_cnt: BTreeMap<u8, usize> = BTreeMap::new();
        let raw: Vec<RawNote> = bass_idx
            .iter()
            .map(|&ni| {
                used[ni] = true;
                *prog_cnt.entry(mt_notes[ni].program).or_insert(0) += 1;
                to_raw(&mt_notes[ni])
            })
            .collect();
        out[pi] = to_mono(raw, true);
        dom_prog[pi] = prog_cnt
            .into_iter()
            .max_by_key(|&(_, c)| c)
            .map(|(pr, _)| pr);
    }

    // 3. メロディ（Vocal / SynthLead / Reed / Pipe / Brass で最有力グループ、無ければ非ベースのトップライン）
    if let Some(pi) = parts
        .iter()
        .position(|p| p.spec.kind == PartKind::Melody && p.spec.role.is_none())
    {
        let mut lead_groups: BTreeMap<u8, Vec<usize>> = BTreeMap::new();
        for (ni, n) in mt_notes.iter().enumerate() {
            if used[ni] || n.is_drum {
                continue;
            }
            let g = instrument_group(n.program, false);
            if matches!(
                g,
                InstrumentGroup::Vocal
                    | InstrumentGroup::SynthLead
                    | InstrumentGroup::Reed
                    | InstrumentGroup::Pipe
                    | InstrumentGroup::Brass
                    | InstrumentGroup::GuitarDist
            ) && (single_part || n.pitch >= 52)
            {
                lead_groups.entry(n.program).or_default().push(ni);
            }
        }
        let mut chosen: Vec<usize> = lead_groups
            .into_values()
            .max_by_key(|v| v.len())
            .filter(|v| v.len() >= 6 || single_part)
            .unwrap_or_default();
        if chosen.is_empty() {
            chosen = mt_notes
                .iter()
                .enumerate()
                .filter(|&(ni, n)| !used[ni] && !n.is_drum && (single_part || n.pitch >= 55))
                .map(|(ni, _)| ni)
                .collect();
        }
        let has_poly = parts
            .iter()
            .any(|p| p.spec.kind == PartKind::Poly && p.spec.role.is_none());
        let mut prog_cnt: BTreeMap<u8, usize> = BTreeMap::new();
        let raw: Vec<RawNote> = chosen
            .iter()
            .map(|&ni| {
                if !has_poly || chosen.len() < mt_notes.len() / 2 {
                    used[ni] = true;
                }
                *prog_cnt.entry(mt_notes[ni].program).or_insert(0) += 1;
                to_raw(&mt_notes[ni])
            })
            .collect();
        out[pi] = to_mono(raw, false);
        dom_prog[pi] = prog_cnt
            .into_iter()
            .max_by_key(|&(_, c)| c)
            .map(|(pr, _)| pr);
    }

    // 4. Poly（残りの全有音程楽器。複数 Poly が要求されていればプログラム別に配分）
    let poly_indices: Vec<usize> = parts
        .iter()
        .enumerate()
        .filter(|(_, p)| p.spec.kind == PartKind::Poly && p.spec.role.is_none())
        .map(|(pi, _)| pi)
        .collect();
    if !poly_indices.is_empty() {
        let mut by_prog: BTreeMap<u8, Vec<usize>> = BTreeMap::new();
        for (ni, n) in mt_notes.iter().enumerate() {
            if !used[ni] && !n.is_drum {
                by_prog.entry(n.program).or_default().push(ni);
            }
        }
        let mut groups: Vec<(u8, Vec<usize>)> = by_prog.into_iter().collect();
        groups.sort_by_key(|(_, v)| std::cmp::Reverse(v.len()));
        for (k, (prog, idxs)) in groups.into_iter().enumerate() {
            let pi = poly_indices.get(k).copied().unwrap_or(poly_indices[0]);
            if dom_prog[pi].is_none() {
                dom_prog[pi] = Some(prog);
            }
            for ni in idxs {
                used[ni] = true;
                out[pi].push(to_raw(&mt_notes[ni]));
            }
        }
    }

    for v in &mut out {
        v.sort_by(|a, b| a.start.total_cmp(&b.start).then(a.pitch.cmp(&b.pitch)));
    }
    (out, dom_prog)
}

/// YourMT3+（純 Rust ONNX）による多楽器一括譜起こし。
pub fn transcribe_requests_yourmt3(
    mix: &MixAudio,
    parts: &[PartRequest],
) -> Result<YourMt3Mapped, String> {
    let mt = glaux_ml::yourmt3::transcribe(mix.mid, mix.sample_rate).map_err(|e| e.to_string())?;
    Ok(map_yourmt3_to_parts(&mt, parts))
}

/// 従来の `basic-pitch + notefit + Common Fate` 経路でパートを起こす（比較ベンチマーク・フォールバック用）。
pub fn transcribe_requests_legacy(
    sk: &Skeleton,
    mix: &MixAudio,
    parts: &[PartRequest],
) -> Result<Vec<Vec<RawNote>>, String> {
    use crate::roles::Role;
    let (mid, sr) = (mix.mid, mix.sample_rate);
    let from_song = |p: &PartRequest| {
        p.source.is_none()
            && p.spec.kind != PartKind::Drums
            && p.spec.role != Some(Role::Sustain)
            && !(p.from_chords && p.spec.kind == PartKind::Poly)
    };
    let song: Vec<PartSpec> = parts
        .iter()
        .filter(|p| from_song(p))
        .map(|p| p.spec.clone())
        .collect();
    let mut from_mix = if song.is_empty() {
        Vec::new()
    } else {
        let song_notes = transcribe_song(sk, mix)?;
        let mut assigned = assign_parts(sk, &song_notes, &song);
        // Common Fate（時間・位相・包絡同期）により、Melody パートが同時発音の偽倍音（+12/+19/+24）を
        // 高音優先で誤吸着した箇所だけを真の基音へ補正（Poly の本物のオクターブ和音は一切削らない）
        if song
            .iter()
            .any(|p| p.role.is_none() && p.kind == PartKind::Melody)
        {
            let all_cands: Vec<RawNote> = song_notes
                .tracks
                .iter()
                .flatten()
                .chain(song_notes.held.iter())
                .copied()
                .collect();
            for (spec, notes) in song.iter().zip(assigned.iter_mut()) {
                if spec.role.is_none() && spec.kind == PartKind::Melody {
                    crate::recon_physics::resolve_melody_common_fate(
                        notes,
                        &all_cands,
                        mix.mid,
                        mix.sample_rate,
                        sk.tuning_cents,
                    );
                }
            }
        }
        assigned
    }
    .into_iter();
    parts
        .iter()
        .map(|p| {
            if from_song(p) {
                return Ok(from_mix.next().unwrap_or_default());
            }
            if p.from_chords && p.spec.kind == PartKind::Poly {
                return Ok(chord_part_notes(sk));
            }
            let stem = match &p.source {
                Some(path) => Some(crate::sound::load_file(std::path::Path::new(path))?),
                None => None,
            };
            let (audio, rate) = stem
                .as_ref()
                .map_or((mid, sr), |s| (&s.frames[..], s.sample_rate));
            if let Some(role) = p.spec.role {
                return crate::roles::transcribe_role(role, audio, rate, sk, stem.is_none())
                    .map(|x| x.1);
            }
            let (method, tuning) = match (&stem, p.spec.kind) {
                (None, PartKind::Drums) => (NoteMethod::DrumsMix, 0.0),
                _ => (p.spec.kind.default_method(), sk.tuning_cents),
            };
            transcribe_part(audio, rate, p.spec.kind, method, tuning)
        })
        .collect()
}

/// 頼まれたパートを起こす（既定は高速・高再現率な `basic-pitch + notefit + Common Fate`、
/// `GLAUX_USE_YOURMT3=1` 指定時は YourMT3+ を優先使用）。
pub fn transcribe_requests(
    sk: &Skeleton,
    mix: &MixAudio,
    parts: &[PartRequest],
) -> Result<Vec<Vec<RawNote>>, String> {
    let can_use_ymt3 = glaux_ml::yourmt3::available()
        && std::env::var_os("GLAUX_USE_YOURMT3").is_some()
        && !parts.is_empty()
        && parts
            .iter()
            .all(|p| p.source.is_none() && p.spec.role.is_none() && !p.from_chords);
    if can_use_ymt3 {
        if let Ok((mut ymt_parts, _)) = transcribe_requests_yourmt3(mix, parts) {
            if ymt_parts.iter().any(|v| !v.is_empty()) {
                if parts.len() == 1 && ymt_parts[0].is_empty() {
                    return transcribe_requests_legacy(sk, mix, parts);
                }
                for v in &mut ymt_parts {
                    v.sort_by(|a, b| a.start.total_cmp(&b.start).then(a.pitch.cmp(&b.pitch)));
                }
                return Ok(ymt_parts);
            }
        }
    }
    transcribe_requests_legacy(sk, mix, parts)
}

/// 曲全体の音
#[derive(Clone, Copy)]
pub struct MixAudio<'a> {
    /// モノラルにした音((L + R) / 2)
    pub mid: &'a [f32],
    /// 左右の差((L − R) / 2)。モノラルなら None(その分の手がかりを使わないだけで、同じ経路を通る)
    pub side: Option<&'a [f32]>,
    pub sample_rate: f32,
}

/// 曲全体から起こした音符([`transcribe_song`])
#[derive(Clone, Debug, Default)]
pub struct SongNotes {
    /// トラック(同じ音色のまとまり)ごとの音符
    pub tracks: Vec<Vec<RawNote>>,
    /// 選び直しでは残らなかった、長く伸びる音。立ち上がりがはっきりしないので音符としては当てにならないが、
    /// 和声の支えになるので、和音のパートにだけ入れる
    pub held: Vec<RawNote>,
    /// 和音のパートに入れるときの終わり(`tracks` と同じ並び。空なら `tracks` の終わりのまま)
    pub ring: Vec<Vec<f64>>,
    /// ベースのパートを作るときの終わり(`tracks` と同じ並び。空なら `tracks` の終わりのまま)。[`SongNotes::keep_bass`] が入れる
    pub low: Vec<Vec<f64>>,
}

impl SongNotes {
    /// ベースのトラックの終わりだけを、別の決め方のもの `plain` に戻す(ほかのトラックは変えない)。
    /// `plain` は `tracks` と同じ音符・同じ並びで、終わりだけが違うもの。
    ///
    /// どのトラックがベースかも、ベースのパートの組み立ても `plain` の長さで決めるので、[`assign_parts`] の作るベースのパートは、
    /// 全部のトラックの終わりが `plain` だったときと同じになる
    pub fn keep_bass(&mut self, plain: &[Vec<RawNote>]) {
        debug_assert!(plain
            .iter()
            .map(Vec::len)
            .eq(self.tracks.iter().map(Vec::len)));
        if let Some(b) = bass_track(plain) {
            self.tracks[b].clone_from(&plain[b]);
        }
        let ends = |t: &Vec<RawNote>| t.iter().map(|n| n.end).collect();
        self.low = plain.iter().map(ends).collect();
    }
}

/// 曲全体の音から音符を起こし、トラック(同じ音色のまとまり)に振り分ける。
/// basic-pitch の緩い候補を、位相・倍音・倍音の間隔・繰り返しの手がかりと、合成して差し引いた残りで選び直し、
/// 音色・左右・音域の近さで振り分けた後、鍵を離した時刻を探して終わりを決め直す
/// (`glaux_engine::track_partition::transcribe`、調査文書 13.29・13.33 節)
pub fn transcribe_song(sk: &Skeleton, mix: &MixAudio) -> Result<SongNotes, String> {
    use glaux_engine::track_partition::{Ends, Evidence, Splitter};
    transcribe_song_with(
        sk,
        mix,
        Evidence::default(),
        Ends::default(),
        Splitter::default(),
    )
}

/// [`transcribe_song`] の、音符を選ぶ手がかり・終わりの決め方・振り分け方を選べる版(評価で比べる用)
pub fn transcribe_song_with(
    sk: &Skeleton,
    mix: &MixAudio,
    evidence: glaux_engine::track_partition::Evidence,
    ends: glaux_engine::track_partition::Ends,
    splitter: glaux_engine::track_partition::Splitter,
) -> Result<SongNotes, String> {
    use glaux_engine::track_partition as tp;
    let (mut candidates, prior) = candidates_with_prior(mix.mid, mix.sample_rate)?;
    let side_prior = match mix.side {
        Some(side) => {
            // 左右に振った音は、差の音の方がよく聞こえる
            let (extra, prior) = candidates_with_prior(side, mix.sample_rate)?;
            let known = candidates.clone();
            candidates.extend(extra.into_iter().filter(|n| {
                !known
                    .iter()
                    .any(|m| m.pitch == n.pitch && (m.start - n.start).abs() <= 0.05)
            }));
            Some(prior)
        }
        None => None,
    };
    let heard = transcribe_part(
        mix.mid,
        mix.sample_rate,
        PartKind::Poly,
        NoteMethod::BasicPitch,
        sk.tuning_cents,
    )?;
    let heard_notes: Vec<glaux_engine::notefit::Note> = heard.iter().map(cand).collect();
    let song = tp::transcribe(
        &tp::Mix {
            mid: mix.mid,
            side: mix.side,
            sample_rate: mix.sample_rate,
            tuning_cents: sk.tuning_cents,
            beats: &sk.beats,
            downbeats: &sk.downbeats,
            beats_per_bar: sk.beats_per_bar.unwrap_or(4) as usize,
            candidates: &candidates,
            mid_prior: Some(&prior),
            side_prior: side_prior.as_ref(),
            heard: &heard_notes,
        },
        evidence,
        ends,
        splitter,
    );
    let tracks = song.partition.tracks(&song.notes);
    let ringing = (ends != tp::Ends::Raw).then_some(&song.ringing[..]);
    let finish =
        |tracks: &[Vec<_>], ringing| finish_tracks(tracks, ringing, &heard, mix, sk.tuning_cents);
    let mut out = finish(&tracks, ringing);
    if ends == tp::Ends::AfterSplitKeepBass {
        // 決め直す前の音符を、同じ振り分けのまま以前の決め方で終える
        let plain = finish(&song.partition.tracks(&song.ringing), None);
        out.keep_bass(&plain.tracks);
    }
    Ok(out)
}

fn cand(n: &RawNote) -> glaux_engine::notefit::Note {
    glaux_engine::notefit::Note {
        start: n.start,
        end: n.end,
        pitch: n.pitch,
        vel: n.vel,
    }
}

/// 和音のパートに足す、長く伸びる音の最短の長さ(秒)
const HELD_SECS: f64 = 0.25;
/// 長く伸びる音のうち、同じ高さの起こした音符が覆っていてよい割合
const HELD_COVER: f64 = 0.5;

/// 振り分けたトラックの音符の終わりと、選び直しで落ちた長い音をそろえる。
/// `heard` は、同じ曲全体の音から basic-pitch の普通の設定で起こした音符([`transcribe_part`])。
///
/// `ringing` が Some なら(既定)、終わりは鍵を離した時刻に決め直してある([`Ends`](glaux_engine::track_partition::Ends))。
/// 中身は決め直す前の音符(終わりは余韻まで伸びている):
///
/// - [`SongNotes::ring`]: `heard` に同じ音符(立ち上がりの差が 50ms 以内)が無ければ、余韻が 12dB 下がるまで。
///   あって、決め直した長さの倍より長ければ、その終わり。起こせていない伸ばす音を余韻が補っていて、
///   和音まで切り詰めると和声が合わなくなるため(調査文書 13.32 節)
/// - [`SongNotes::held`]: `heard` の長い音のうち、同じ音符が無く、同じ高さの起こした音符が半分も覆っていないもの
///
/// `ringing` が None なら: `heard` に同じ音符があればその終わりを使い、無ければ音の減り方で決める。
/// `heard` の長い音は、同じ高さの音符がどのトラックにも重ならないものだけを足す
pub fn finish_tracks(
    tracks: &[Vec<glaux_engine::notefit::Note>],
    ringing: Option<&[glaux_engine::notefit::Note]>,
    heard: &[RawNote],
    mix: &MixAudio,
    tuning_cents: f64,
) -> SongNotes {
    let key = |start: f64, pitch: u8| (start.to_bits(), pitch);
    let raw = |n: &glaux_engine::notefit::Note| RawNote {
        start: n.start,
        end: n.end,
        pitch: n.pitch,
        vel: n.vel,
    };
    let flat: Vec<RawNote> = tracks.iter().flatten().map(raw).collect();
    let mut by_pitch: Vec<Vec<RawNote>> = vec![Vec::new(); 128];
    for n in heard {
        by_pitch[n.pitch.min(127) as usize].push(*n);
    }
    // 余韻が減るまでの終わりと、`heard` の同じ音符の終わり
    let decayed = |notes| refine_note_ends(notes, mix.mid, mix.sample_rate, tuning_cents);
    let heard_end = |n: &RawNote| -> Option<f64> {
        let gap = |m: &RawNote| (m.start - n.start).abs();
        by_pitch[n.pitch.min(127) as usize]
            .iter()
            .filter(|m| gap(m) <= 0.05)
            .min_by(|a, b| gap(a).total_cmp(&gap(b)))
            .map(|m| m.end.max(n.start + 0.03))
    };
    let (notes, ring) = match ringing {
        Some(ringing) => {
            let long: std::collections::BTreeMap<(u64, u8), f64> =
                decayed(ringing.iter().map(raw).collect())
                    .iter()
                    .map(|n| (key(n.start, n.pitch), n.end))
                    .collect();
            let end = |n: &RawNote| match (heard_end(n), long.get(&key(n.start, n.pitch))) {
                (None, Some(end)) => end.max(n.end),
                (Some(end), _)
                    if end - n.start >= HELD_SECS
                        && n.end - n.start < HELD_COVER * (end - n.start) =>
                {
                    end
                }
                _ => n.end,
            };
            let ring = flat.iter().map(end).collect();
            (flat, ring)
        }
        None => {
            let mut notes = decayed(flat);
            for n in &mut notes {
                n.end = heard_end(n).unwrap_or(n.end);
            }
            (notes, Vec::new())
        }
    };
    let mut kept: Vec<Vec<(f64, f64)>> = vec![Vec::new(); 128];
    for n in &notes {
        kept[n.pitch.min(127) as usize].push((n.start, n.end));
    }
    let cover = if ringing.is_some() { HELD_COVER } else { 0.0 };
    let held = heard
        .iter()
        .filter(|n| n.end - n.start >= HELD_SECS)
        .filter(|n| {
            let covered: f64 = kept[n.pitch.min(127) as usize]
                .iter()
                .map(|(a, b)| (b.min(n.end) - a.max(n.start)).max(0.0))
                .sum();
            // 同じ音符の終わりは `ring` で伸ばしてある
            let same = ringing.is_some()
                && kept[n.pitch.min(127) as usize]
                    .iter()
                    .any(|(a, _)| (a - n.start).abs() <= 0.05);
            covered <= cover * (n.end - n.start) && !same
        })
        .copied()
        .collect();
    let split = |i: &mut usize, len: usize| {
        *i += len;
        *i - len..*i
    };
    let mut at = 0;
    let places: Vec<_> = tracks.iter().map(|t| split(&mut at, t.len())).collect();
    SongNotes {
        tracks: places.iter().map(|r| notes[r.clone()].to_vec()).collect(),
        held,
        ring: match ringing {
            Some(_) => places.iter().map(|r| ring[r.clone()].to_vec()).collect(),
            None => Vec::new(),
        },
        low: Vec::new(),
    }
}

/// 同じ高さの音符を、次の音符の頭で切る
fn no_overlap(notes: &mut [RawNote]) {
    notes.sort_by(|a, b| a.pitch.cmp(&b.pitch).then(a.start.total_cmp(&b.start)));
    for i in 1..notes.len() {
        let (a, b) = (notes[i - 1], notes[i]);
        if a.pitch == b.pitch && a.start < b.start {
            notes[i - 1].end = a.end.min(b.start);
        }
    }
}

/// ベースのトラックとみなす、音の高さの中央値の上限
const BASS_MEDIAN: u8 = 54;
/// ベースのトラックとみなすのに要る、鳴っている長さ(低いトラックのうち最も長いものに対する割合)
const BASS_SHARE: f64 = 0.25;
/// 旋律のトラックとみなすのに要る、音符の数
const LINE_NOTES: usize = 16;

/// ベースのトラック: 音の高さの中央値が低いトラックのうち、いちばん低いもの。
/// 鳴っている長さが極端に短いもの(弾き直しの断片が集まったトラックなど)は選ばない
fn bass_track(tracks: &[Vec<RawNote>]) -> Option<usize> {
    let median = |t: usize| -> u8 {
        let mut p: Vec<u8> = tracks[t].iter().map(|n| n.pitch).collect();
        p.sort_unstable();
        p.get(p.len() / 2).copied().unwrap_or(127)
    };
    let sounding = |t: usize| tracks[t].iter().map(|n| n.end - n.start).sum::<f64>();
    let low: Vec<usize> = (0..tracks.len())
        .filter(|t| median(*t) <= BASS_MEDIAN)
        .collect();
    let longest_low = low.iter().map(|t| sounding(*t)).fold(0.0, f64::max);
    low.into_iter()
        .filter(|t| sounding(*t) >= BASS_SHARE * longest_low)
        .min_by_key(|t| median(*t))
}

/// 始まりの順に並んだ音符それぞれが、重なる音のうちいちばん下・いちばん上か
fn edges(all: &[RawNote]) -> Vec<(bool, bool)> {
    let longest = all.iter().map(|n| n.end - n.start).fold(0.0, f64::max);
    all.iter()
        .map(|n| {
            let from = all.partition_point(|m| m.start < n.start - longest);
            let to = all.partition_point(|m| m.start < n.end);
            let (mut lowest, mut highest) = (true, true);
            for m in &all[from..to] {
                let overlap = m.end.min(n.end) - m.start.max(n.start);
                if overlap > 0.5 * (n.end - n.start).min(0.25) {
                    lowest &= m.pitch >= n.pitch;
                    highest &= m.pitch <= n.pitch;
                }
            }
            (lowest, highest)
        })
        .collect()
}

/// 振り分けたトラックを、頼まれたパートへ割り当てる。`parts` の順に音符を返す(割り当てるものが無ければ空):
///
/// - ベース: いちばん低いトラック(単音。断片だけのトラックは除く)。低いトラックが無ければ、重なる音のうちいちばん下の音
/// - 旋律: ベースを除いて、重なる音のいちばん上にいる割合が最も高いトラック(単音)
/// - 役割の刻む・線: 残りのトラックのうち、同時に鳴る音の割合と長さがその役割のもの
/// - 和音: 残り全部。和音のパートが複数あれば、音符の多いトラックから 1 つずつ割り当て、余りは最初のパートに入れる。
///   長く伸びる音([`SongNotes::held`])も最初のパートに足す
///
/// 同じ種類のパートが複数あれば、最初の 1 つに入れる(和音を除く)
pub fn assign_parts(sk: &Skeleton, song: &SongNotes, parts: &[PartSpec]) -> Vec<Vec<RawNote>> {
    use crate::roles::{track_role, Role};
    let tracks = &song.tracks;
    let mut out: Vec<Vec<RawNote>> = vec![Vec::new(); parts.len()];
    let first = |kind: PartKind| {
        parts
            .iter()
            .position(|p| p.role.is_none() && p.kind == kind)
    };
    // ベースのパートを作るときの終わり([`SongNotes::low`])
    let low_end = |t: usize, i: usize| -> Option<f64> { song.low.get(t)?.get(i).copied() };
    let with_low = |t: usize, i: usize| RawNote {
        end: low_end(t, i).unwrap_or(tracks[t][i].end),
        ..tracks[t][i]
    };
    let place = |t: usize| (0..tracks[t].len()).map(move |i| (t, i));
    // (音符, トラック, ベースのパートに入れるときの音符)
    let mut all: Vec<(RawNote, usize, RawNote)> = (0..tracks.len())
        .flat_map(place)
        .map(|(t, i)| (tracks[t][i], t, with_low(t, i)))
        .collect();
    all.sort_by(|a, b| {
        a.0.start
            .total_cmp(&b.0.start)
            .then(a.0.pitch.cmp(&b.0.pitch))
    });
    let edge = edges(&all.iter().map(|n| n.0).collect::<Vec<_>>());
    let low_edge = edges(&all.iter().map(|n| n.2).collect::<Vec<_>>());
    let bass = bass_track(
        &(0..tracks.len())
            .map(|t| place(t).map(|(t, i)| with_low(t, i)).collect())
            .collect::<Vec<_>>(),
    );
    let mut rest: Vec<Option<usize>> = all.iter().map(|n| Some(n.1)).collect();
    // `line` のうち `mono`(単音にまとめたもの)に残った音符を、残りから除く。落とした音は和音の側へ残す
    let take = |rest: &mut Vec<Option<usize>>, line: &[usize], mono: &[RawNote]| {
        let key = |n: &RawNote| (n.start.to_bits(), n.pitch);
        let kept: std::collections::BTreeSet<(u64, u8)> = mono.iter().map(key).collect();
        for &i in line {
            if kept.contains(&key(&all[i].0)) {
                rest[i] = None;
            }
        }
    };
    // ベースも役割も頼まれていなければ、低い音も残りに入れる
    let bass_part = first(PartKind::Bass);
    if bass_part.is_some() || parts.iter().any(|p| p.role.is_some()) {
        let low: Vec<usize> = (0..all.len())
            .filter(|i| {
                let (_, t, n) = &all[*i];
                n.pitch <= 60 && bass.map_or(low_edge[*i].0, |b| b == *t)
            })
            .collect();
        let mono = to_mono(low.iter().map(|i| all[*i].2).collect(), true);
        take(&mut rest, &low, &mono);
        if let Some(i) = bass_part {
            out[i] = mono;
        }
    }
    if let Some(p) = first(PartKind::Melody) {
        let share = |t: usize| -> (f64, usize) {
            let (mut top, mut n) = (0usize, 0usize);
            for i in (0..all.len()).filter(|i| rest[*i] == Some(t)) {
                n += 1;
                top += usize::from(edge[i].1 && all[i].0.pitch >= 55);
            }
            (top as f64 / n.max(1) as f64, n)
        };
        let lead = (0..tracks.len())
            .filter(|t| Some(*t) != bass)
            .map(|t| (t, share(t)))
            .filter(|(_, s)| s.1 >= LINE_NOTES)
            .max_by(|a, b| a.1 .0.total_cmp(&b.1 .0))
            .map(|x| x.0);
        let line: Vec<usize> = (0..all.len())
            .filter(|i| match lead {
                Some(t) => rest[*i] == Some(t),
                // まとまった旋律が無ければ、いちばん上の音
                None => rest[*i].is_some() && edge[*i].1 && all[*i].0.pitch >= 55,
            })
            .collect();
        out[p] = to_mono(line.iter().map(|i| all[*i].0).collect(), false);
        take(&mut rest, &line, &out[p]);
    }
    let left = |t: usize| -> Vec<RawNote> {
        (0..all.len())
            .filter(|i| rest[*i] == Some(t))
            .map(|i| all[i].0)
            .collect()
    };
    let remaining: Vec<Vec<RawNote>> = (0..tracks.len()).map(left).collect();
    if parts.iter().any(|p| p.role.is_some()) {
        let beat = 60.0 / sk.bpm.unwrap_or(120.0);
        for role in [Role::Stab, Role::Line, Role::Sustain] {
            let Some(p) = parts.iter().position(|p| p.role == Some(role)) else {
                continue;
            };
            out[p] = remaining
                .iter()
                .filter(|t| track_role(t, beat) == Some(role))
                .flatten()
                .copied()
                .collect();
            if crate::roles::bars_with(sk, &out[p]) < crate::roles::MIN_BARS {
                out[p].clear();
            }
        }
    }
    let poly: Vec<usize> = (0..parts.len())
        .filter(|i| parts[*i].role.is_none() && parts[*i].kind == PartKind::Poly)
        .collect();
    if !poly.is_empty() {
        let mut order: Vec<usize> = (0..remaining.len()).collect();
        order.sort_by_key(|t| std::cmp::Reverse(remaining[*t].len()));
        let ring: std::collections::BTreeMap<(u64, u8), f64> = tracks
            .iter()
            .zip(&song.ring)
            .flat_map(|(t, r)| t.iter().zip(r))
            .map(|(n, end)| ((n.start.to_bits(), n.pitch), *end))
            .collect();
        for (k, t) in order.into_iter().enumerate() {
            let p = poly.get(k).copied().unwrap_or(poly[0]);
            out[p].extend(remaining[t].iter().map(|n| {
                RawNote {
                    end: ring
                        .get(&(n.start.to_bits(), n.pitch))
                        .map_or(n.end, |r| r.max(n.end)),
                    ..*n
                }
            }));
        }
        if !ring.is_empty() {
            poly.iter().for_each(|p| no_overlap(&mut out[*p]));
        }
        out[poly[0]].extend(song.held.iter().copied());
    }
    for v in &mut out {
        v.sort_by(|a, b| a.start.total_cmp(&b.start).then(a.pitch.cmp(&b.pitch)));
    }
    out
}

// ---- 今の曲に取り込む(段階 3) -------------------------------------------------

/// 取り込み方
#[derive(Clone, Debug, serde::Deserialize, Serialize)]
pub struct ImportOptions {
    /// 参考曲の小節の範囲(1 始まり、両端を含む。格子の小節の番号)
    pub from_bar: u32,
    pub to_bar: u32,
    /// 今の曲のどの小節から置くか(1 始まり)
    pub at_bar: u32,
    /// 移調(半音)。None なら今の曲の調へ合わせる(今の曲に音が無ければそのまま)
    #[serde(default)]
    pub transpose: Option<i32>,
    /// 置き先のトラック(パートが 1 つのとき。None なら新しいトラック)
    #[serde(default)]
    pub track_id: Option<glaux_core::TrackId>,
}

/// 参考曲の素材の秒 → 曲の拍(1 小節目の頭を 0。格子の拍を線形にたどり、端の外は端の拍の長さで延ばす)
fn song_beat(plan: &GridPlan, t: f64) -> f64 {
    let b = &plan.beats;
    let n = b.len();
    let idx = if n < 2 {
        0.0
    } else if t <= b[0] {
        (t - b[0]) / (b[1] - b[0])
    } else if t >= b[n - 1] {
        (n - 1) as f64 + (t - b[n - 1]) / (b[n - 1] - b[n - 2])
    } else {
        let i = b.partition_point(|x| *x <= t) - 1;
        i as f64 + (t - b[i]) / (b[i + 1] - b[i])
    };
    idx + plan.lead_beats as f64
}

/// 参考曲の調を今の曲の調へ移す半音(-5〜+6)。長調と短調が違えば、平行調(短調なら 3 半音下が長調の主音)で合わせる
pub fn auto_transpose(sk: &Skeleton, project: &glaux_core::Project) -> i32 {
    let (Some(r), Some(k)) = (
        sk.key.as_ref(),
        glaux_core::harmony::analyze(project, None, None).key,
    ) else {
        return 0;
    };
    let song_minor = k.mode == "minor";
    // 今の曲の、参考曲と同じ旋法の主音
    let target = match (r.minor, song_minor) {
        (true, false) => (k.tonic + 9) % 12,
        (false, true) => (k.tonic + 3) % 12,
        _ => k.tonic,
    };
    let d = (target as i32 - r.tonic as i32).rem_euclid(12);
    if d > 6 {
        d - 12
    } else {
        d
    }
}

/// 取り込んだ結果: (コマンド, パートごとの結果, 移調した半音)
pub type ImportedParts = (Vec<glaux_core::Command>, Vec<PartReport>, i32);

/// 参考曲の一部のパートを今の曲に取り込むコマンド(今の曲のテンポ・拍子は変えない。拍の位置で写す)。
/// (コマンド, パートごとの結果, 移調した半音)
#[allow(clippy::too_many_arguments)]
pub fn import_commands(
    project: &glaux_core::Project,
    dir: &std::path::Path,
    clip_id: &glaux_core::ClipId,
    grid: &GridOptions,
    parts: &[PartRequest],
    quantize: f64,
    timbre: &crate::recon_timbre::TimbreOptions,
    import: &ImportOptions,
) -> Result<ImportedParts, String> {
    use glaux_core::{Clip, ClipContent, ClipId, Command, Tick, Track, TrackId, TrackKind};
    if import.to_bar < import.from_bar || import.from_bar == 0 || import.at_bar == 0 {
        return Err("小節の範囲が正しくありません(from_bar ≦ to_bar、1 始まり)".to_owned());
    }
    if import.track_id.is_some() && parts.len() != 1 {
        return Err("置き先のトラックを指定するときは、パートを 1 つにしてください".to_owned());
    }
    let _job = glaux_engine::budget::heavy();
    let reference = clip_skeleton(project, dir, clip_id)?;
    let (sk, mix, sr) = (
        &reference.skeleton,
        &reference.frames[..],
        reference.sample_rate,
    );
    let (plan, _) = resolve_grid(sk, mix, sr, grid).ok_or("拍が少なすぎて格子を作れません")?;
    let bpb = plan.beats_per_bar as f64;
    let (b0, b1) = (
        (import.from_bar - 1) as f64 * bpb,
        import.to_bar as f64 * bpb,
    );
    // 置き先の小節の頭(今の曲の拍子で。曲の終わりより先は最後の小節の長さで延ばす)
    let ppq = glaux_core::time::PPQ as f64;
    let grid_bars =
        glaux_core::arrange::bar_grid(project, (import.at_bar as u64 + 1) * 4 * 4 * ppq as u64);
    let at = match grid_bars.get(import.at_bar as usize - 1) {
        Some(&(t, _)) => t,
        None => {
            let (t, len) = grid_bars.last().copied().unwrap_or((0, 4 * ppq as u64));
            t + len * (import.at_bar as u64 - grid_bars.len() as u64)
        }
    };
    let transpose = import
        .transpose
        .unwrap_or_else(|| auto_transpose(sk, project));
    let length = ((b1 - b0) * ppq).round() as u64;
    let q = quantize.clamp(0.0, 1.0);
    let step = ppq / 4.0;
    let snap = |t: f64| -> f64 {
        let g = (t / step).round() * step;
        t + (g - t) * q
    };
    let notes = transcribe_requests(sk, &reference.mix(), parts)?;
    // 音色は取り込む範囲で鳴っている音から(今あるトラックに置くときは、そのトラックの音色のまま)
    let heard: Vec<Vec<RawNote>> = notes
        .iter()
        .map(|v| {
            let inside = |n: &&RawNote| {
                let a = song_beat(&plan, n.start);
                import.track_id.is_none() && a >= b0 - 0.05 && a < b1
            };
            v.iter().filter(inside).copied().collect()
        })
        .collect();
    let stems = separated_files(project, dir, clip_id);
    let sounds = part_sounds(sk, mix, sr, parts, &heard, stems.as_ref(), timbre);
    let mut cmds = Vec::new();
    let mut counts = Vec::new();
    for ((p, raw), sound) in parts.iter().zip(&notes).zip(&sounds) {
        // ドラムの音の番号は打楽器の種類なので移調しない
        let shift = if p.spec.kind == PartKind::Drums {
            0
        } else {
            transpose
        };
        let mut out: Vec<glaux_core::Note> = raw
            .iter()
            .filter_map(|n| {
                let (a, e) = (song_beat(&plan, n.start), song_beat(&plan, n.end));
                // 範囲の頭より前に始まる音は除き、範囲の終わりで切る
                if a < b0 - 0.05 || a >= b1 {
                    return None;
                }
                let pos = snap((a - b0).max(0.0) * ppq);
                let end = snap((e.min(b1) - b0) * ppq).max(pos + if q > 0.5 { step } else { 30.0 });
                let pitch = (n.pitch as i32 + shift).clamp(0, 127) as u8;
                Some(glaux_core::Note {
                    locked: false,
                    id: glaux_core::NoteId::new(),
                    pos: Tick(pos.round() as u64),
                    dur: Tick((end - pos).round().max(1.0) as u64),
                    pitch,
                    vel: n.vel.clamp(1, 127),
                    articulation: Default::default(),
                    pitch_curve: vec![],
                    glide_ms: None,
                    vibrato: None,
                    volume_curve: vec![],
                    brightness_curve: vec![],
                    condition: None,
                })
            })
            .collect();
        out.sort_by_key(|n| (n.pos, n.pitch));
        out.dedup_by(|b, a| a.pos == b.pos && a.pitch == b.pitch);
        counts.push(PartReport::new(&p.spec.name, out.len(), sound.as_ref()));
        // 見つからなかったパート(曲に無い役割、範囲に音が無いなど)は置かない
        if out.is_empty() {
            continue;
        }
        let name = glaux_core::tr!(
            "{}(参考曲 {}〜{} 小節)",
            "{} (reference bars {}–{})",
            p.spec.name,
            import.from_bar,
            import.to_bar
        );
        let mut clip = Clip::new_midi(ClipId::new(), name.clone(), Tick(at), Tick(length.max(1)));
        if let ClipContent::Midi { notes, .. } = &mut clip.content {
            *notes = out;
        }
        let tid = match &import.track_id {
            Some(t) => {
                if project.track(t).is_none_or(|t| t.kind != TrackKind::Midi) {
                    return Err(format!("置き先は MIDI トラックにしてください: {t}"));
                }
                t.clone()
            }
            None => {
                let tid = TrackId::new();
                let mut track = Track::new(tid.clone(), p.spec.name.clone(), TrackKind::Midi);
                if let Some(s) = sound {
                    track.device = Some(s.device.clone());
                    track.effects = s.effects.clone();
                }
                cmds.push(Command::AddTrack { track, index: None });
                tid
            }
        };
        cmds.push(Command::AddClip { track: tid, clip });
    }
    Ok((cmds, counts, transpose))
}

/// 小節(`bounds` の (開始, 終了) 秒)ごとの和音の名前(区間に 1/8 以上かかる和音を順に。"C G/B")。和音が無ければ "N.C."
pub fn bar_chord_names(chords: &[ChordSpan], bounds: &[(f64, f64)]) -> Vec<String> {
    bounds
        .iter()
        .map(|&(s, e)| {
            let min = (e - s) / 8.0;
            let mut names: Vec<&str> = Vec::new();
            for c in chords {
                let ov = e.min(c.end) - s.max(c.start);
                if ov >= min && c.symbol != "N" && names.last() != Some(&c.symbol.as_str()) {
                    names.push(&c.symbol);
                }
            }
            if names.is_empty() {
                "N.C.".to_owned()
            } else {
                names.join(" ")
            }
        })
        .collect()
}

/// 小節の (開始, 終了) 秒。小節頭から(最初の小節頭より前に拍があれば 0 小節目〈弱起〉も)
fn bars_of(sk: &Skeleton) -> Vec<(usize, f64, f64)> {
    let d = &sk.downbeats;
    let mut out = Vec::new();
    if d.is_empty() {
        return out;
    }
    if sk.beats.first().is_some_and(|b| *b < d[0] - 0.05) {
        out.push((0, sk.beats[0].min(d[0]), d[0]));
    }
    for (i, &t) in d.iter().enumerate() {
        let end = d.get(i + 1).copied().unwrap_or_else(|| {
            let len = if i > 0 { t - d[i - 1] } else { 2.0 };
            (t + len).min(sk.duration_sec)
        });
        if end > t {
            out.push((i + 1, t, end));
        }
    }
    out
}

/// 曲の骨組みを AI 向けの JSON にする(小節ごとの和音・テンポの変化を小節と拍の位置で)
/// `audio`(解析した音)を渡すと、小節の番号を作業場の格子と同じ数え方にする(弱起の有無を音から決める)
pub fn skeleton_json(
    sk: &Skeleton,
    source: &str,
    audio: Option<(&[f32], f32)>,
) -> serde_json::Value {
    use serde_json::json;
    let r2 = |v: f64| (v * 100.0).round() / 100.0;
    let r3 = |v: f64| (v * 1000.0).round() / 1000.0;
    let grid = audio.and_then(|(f, sr)| resolve_grid(sk, f, sr, &GridOptions::default()));
    let bars: Vec<(usize, f64, f64)> = match &grid {
        Some((plan, _)) => {
            let g = grid_bars(plan);
            g.iter()
                .enumerate()
                .map(|(k, &(n, t))| {
                    let end = g.get(k + 1).map_or(sk.duration_sec, |b| b.1);
                    (n as usize, t.max(0.0), end)
                })
                .collect()
        }
        None => bars_of(sk),
    };
    let bounds: Vec<(f64, f64)> = bars.iter().map(|b| (b.1, b.2)).collect();
    let names = bar_chord_names(&sk.chords, &bounds);
    // 時刻 → (小節, 拍)
    let bar_beat = |t: f64| -> (usize, usize) {
        let k = bars.iter().rposition(|b| b.1 <= t + 1e-3).unwrap_or(0);
        let start = bars.get(k).map_or(0.0, |b| b.1);
        let beat = sk
            .beats
            .iter()
            .filter(|&&b| b >= start - 1e-3 && b < t - 1e-3)
            .count();
        (bars.get(k).map_or(0, |b| b.0), beat + 1)
    };
    let tempo: Vec<serde_json::Value> = sk
        .tempo_map
        .iter()
        .map(|seg| {
            let (bar, beat) = bar_beat(seg.time);
            json!({"bar": bar, "beat": beat, "time_sec": r3(seg.time), "bpm": seg.bpm})
        })
        .collect();
    const MAX_BARS: usize = 300;
    let bar_list: Vec<serde_json::Value> = bars
        .iter()
        .zip(&names)
        .take(MAX_BARS)
        .map(|(b, n)| json!({"bar": b.0, "start_sec": r2(b.1), "chords": n}))
        .collect();
    let changes = sk.tempo_map.len().saturating_sub(1);
    let summary = format!(
        "{}{}{}{}。{}{}",
        sk.bpm
            .map(|b| format!("約 {b} BPM"))
            .unwrap_or_else(|| "テンポ不明".to_owned()),
        sk.beats_per_bar
            .map(|n| format!("・1 小節 {n} 拍"))
            .unwrap_or_default(),
        sk.key
            .as_ref()
            .map(|k| format!("・{}(確からしさ {:.0}%)", k.name, k.confidence * 100.0))
            .unwrap_or_default(),
        if sk.tuning_cents.abs() >= 5.0 {
            format!("・チューニングが {:+.0} セントずれている", sk.tuning_cents)
        } else {
            String::new()
        },
        if changes == 0 {
            "テンポは一定".to_owned()
        } else if changes <= 3 {
            format!("テンポが {changes} 回変わる")
        } else {
            format!("テンポが細かく揺れる・だんだん変わる({} 区間)", changes + 1)
        },
        sk.groove
            .as_ref()
            .filter(|g| !g.summary.is_empty())
            .map(|g| format!("。ノリ: {}", g.summary))
            .unwrap_or_default(),
    );
    json!({
        "source": source,
        "duration_sec": r2(sk.duration_sec),
        "bpm": sk.bpm,
        "beats_per_bar": sk.beats_per_bar,
        "first_downbeat_sec": sk.downbeats.first().map(|d| r3(*d)),
        "no_pickup": grid.as_ref().map(|g| g.1),
        "tuning_cents": sk.tuning_cents,
        "key": sk.key,
        "tempo_map": tempo,
        "bars": bar_list,
        "bars_total": bars.len(),
        "groove": sk.groove,
        "summary": summary,
    })
}

/// 自分の曲(解析と同じ条件で描き出したステレオ)のノリ。拍は曲のテンポの格子から
pub fn song_groove(
    project: &glaux_core::Project,
    stereo: &[f32],
    start_sec: f64,
) -> Option<glaux_engine::feel::Groove> {
    let mono: Vec<f32> = stereo.chunks(2).map(|c| (c[0] + c[1]) * 0.5).collect();
    let sr = 48_000.0f32;
    let dur = mono.len() as f64 / sr as f64;
    let tm = &project.tempo_map;
    let ppq = glaux_core::time::PPQ;
    let first = (tm.seconds_to_tick_f64(start_sec) / ppq as f64).floor() as u64;
    let beats: Vec<f64> = (first..)
        .map(|b| tm.tick_to_seconds(glaux_core::Tick(b * ppq)) - start_sec)
        .skip_while(|t| *t < 0.0)
        .take_while(|t| *t < dur)
        .collect();
    let onsets = glaux_engine::feel::onsets(&mono, sr);
    glaux_engine::feel::analyze(&onsets, &beats)
}

/// 参考曲と曲の統合ラウドネス(LUFS)を、同じ範囲で測る。範囲は曲の秒(None なら参考曲のクリップの範囲)。
/// 参考曲は、参考曲のトラックの最初の音声クリップ。(曲, 参考曲)。測れなければ None
pub fn reference_loudness(
    project: &glaux_core::Project,
    dir: &std::path::Path,
    range: Option<(f64, f64)>,
) -> Result<(Option<f64>, Option<f64>), String> {
    use glaux_core::ClipContent;
    let clip = project
        .tracks
        .iter()
        .filter(|t| t.reference)
        .flat_map(|t| t.clips.iter())
        .find(|c| matches!(c.content, ClipContent::Audio { .. }))
        .ok_or_else(|| "参考曲のトラックがありません".to_owned())?;
    let tm = &project.tempo_map;
    let (c0, c1) = (
        tm.tick_to_seconds(clip.start),
        tm.tick_to_seconds(clip.start + clip.length),
    );
    let (from, to) = match range {
        Some((a, b)) => (a.max(c0), b.min(c1)),
        None => (c0, c1),
    };
    if to - from < 1.0 {
        return Err("参考曲と重なる範囲が短すぎます(1 秒以上)".to_owned());
    }
    let rate = crate::sound::RENDER_RATE;
    let all = crate::sound::load_stereo_source(
        project,
        dir,
        &crate::sound::SoundSource::Clip(clip.id.clone()),
    )?;
    let a = (((from - c0) * rate) as usize * 2).min(all.len());
    let b = (((to - c0) * rate) as usize * 2).min(all.len());
    let reference = &all[a..b];
    let bank = glaux_engine::SampleBank::for_offline(project, dir);
    let span = (tm.seconds_to_tick(from), tm.seconds_to_tick(to));
    // 曲がまだ空(参考曲しか無い)なら曲側は測れない
    let song =
        glaux_engine::analyze::render_song_for_analysis(project, None, Some(span), &bank).ok();
    let lufs = |x: &[f32]| {
        let v = glaux_engine::export::lufs_at(x, rate as u32);
        v.is_finite().then_some((v * 10.0).round() / 10.0)
    };
    Ok((song.as_deref().and_then(lufs), lufs(reference)))
}

/// 替わり目が、いまの拍子よりもう一方の拍子にそろう度合いがこの倍を超えたら、拍子も改める
const METER_MARGIN: f64 = 1.25;
/// 小節頭の数え直しに要る、いまの数え方との差(対数。0.6 で約 1.8 倍)
const PHASE_MARGIN: f64 = 0.6;

/// 小節の数え方を、和音とベースが替わる拍から確かめる。`notes` は拍ごとの 88 鍵の強さ、`probs` は拍ごとの小節頭の確率、
/// `n` はいまの拍子、`now` はいまの小節頭の位置(拍の番号を `n` で割った余り)。数え直すべきときだけ (拍子, 位置) を返す。
///
/// 小節頭の確率は、SoundFont の音のように学習に無い響きでは 1〜2 拍ずれたり 3 拍子を 4 拍子に数えたりすることがあり、
/// 和音は小節頭で替わることが多い。拍子は、替わり目が何拍ごとにそろうか(同じ位置の平均 ÷ 全体の平均)で比べる。
/// 位置は「小節頭の確率の平均」と「前の拍からの響き・ベースの変わり方の平均の 2 乗」を掛けて比べる
fn harmonic_bars(
    notes: &[Vec<f32>],
    probs: &[f32],
    n: usize,
    now: usize,
) -> Option<(usize, usize)> {
    let len = notes.len().min(probs.len());
    if !(n == 3 || n == 4) || len < 16 {
        return None;
    }
    // (響き E2〜F#6, ベース C1〜E3) の音名ごとの強さ
    let chroma = |v: &[f32], lo: usize, hi: usize| -> [f64; 12] {
        let mut c = [0.0; 12];
        for (i, a) in v.iter().enumerate() {
            let m = i + 21;
            if (lo..=hi).contains(&m) {
                c[m % 12] += *a as f64;
            }
        }
        c
    };
    let change = |a: &[f64; 12], b: &[f64; 12]| -> f64 {
        let dot: f64 = a.iter().zip(b).map(|(x, y)| x * y).sum();
        let norm = |v: &[f64; 12]| v.iter().map(|x| x * x).sum::<f64>().sqrt();
        let m = norm(a) * norm(b);
        if m > 1e-9 {
            1.0 - dot / m
        } else {
            0.0
        }
    };
    let both: Vec<_> = notes[..len]
        .iter()
        .map(|v| (chroma(v, 40, 90), chroma(v, 24, 52)))
        .collect();
    let harmony: Vec<f64> = (0..len)
        .map(|k| match k {
            0 => 0.0,
            _ => change(&both[k - 1].0, &both[k].0) + change(&both[k - 1].1, &both[k].1),
        })
        .collect();
    // `n` 拍ごとの、`p` 番目の位置の平均
    let mean = |v: &dyn Fn(usize) -> f64, n: usize, p: usize| -> f64 {
        let ks = (p..len).step_by(n);
        let count = ks.len().max(1) as f64;
        ks.map(v).sum::<f64>() / count
    };
    let change_at = |n: usize, p: usize| mean(&|k| harmony[k], n, p);
    let all = harmony.iter().sum::<f64>() / len as f64;
    if all < 1e-6 {
        return None;
    }
    let aligned = |n: usize| -> f64 { (0..n).map(|p| change_at(n, p)).fold(0.0, f64::max) / all };
    let other = 7 - n;
    let (here, there) = (aligned(n), aligned(other));
    let to = if there > here * METER_MARGIN {
        other
    } else {
        n
    };
    // 0 に近い値で差が開きすぎないように、少し足してから比べる
    let score = |p: usize| -> f64 {
        (mean(&|k| probs[k] as f64, to, p) + 0.02).ln() + 2.0 * (change_at(to, p) + 0.05).ln()
    };
    let best = (0..to).max_by(|&a, &b| score(a).total_cmp(&score(b)))?;
    if to != n {
        return Some((to, best));
    }
    // 半小節のずれは決めない: 和音が半小節ごとに替わる曲では、1 拍目と 3 拍目を和音の替わり目で見分けられない
    if n == 4 && (best + n - now) % n == 2 {
        return None;
    }
    // 替わり目がこの拍子にそろっていなければ、位置の手がかりにならない
    (best != now && here > there && score(best) > score(now) + PHASE_MARGIN).then_some((n, best))
}

/// 拍ごとの区間(秒)と、区間の頭が小節の何拍目か(0 始まり)。最初の拍の前・最後の拍の後も区間にする
fn beat_segments(
    beats: &[f64],
    downbeats: &[f64],
    dur: f64,
) -> (Vec<(f64, f64)>, Vec<Option<u32>>) {
    let mut bounds = Vec::new();
    let mut pos = Vec::new();
    if beats.is_empty() {
        // 拍が無い: 1 秒ずつ
        let n = dur.ceil().max(1.0) as usize;
        for i in 0..n {
            bounds.push((i as f64, ((i + 1) as f64).min(dur)));
            pos.push(None);
        }
        return (bounds, pos);
    }
    if beats[0] > 0.05 {
        bounds.push((0.0, beats[0]));
        pos.push(None);
    }
    let mut count: Option<u32> = None;
    for (i, &b) in beats.iter().enumerate() {
        let end = beats.get(i + 1).copied().unwrap_or_else(|| {
            // 最後の拍は直前の拍の長さで閉じる
            let ibi = if i > 0 { b - beats[i - 1] } else { 0.5 };
            (b + ibi).min(dur)
        });
        if downbeats.iter().any(|d| (d - b).abs() < 1e-3) {
            count = Some(0);
        } else if let Some(c) = count.as_mut() {
            *c += 1;
        }
        if end > b {
            bounds.push((b, end));
            pos.push(count);
        }
    }
    if let Some(&(_, last)) = bounds.last() {
        if dur - last > 0.05 {
            bounds.push((last, dur));
            pos.push(None);
        }
    }
    (bounds, pos)
}

/// 拍の間隔の中央値からのテンポ
fn median_bpm(beats: &[f64]) -> Option<f64> {
    let mut ibi: Vec<f64> = beats
        .windows(2)
        .map(|w| w[1] - w[0])
        .filter(|d| *d > 0.0)
        .collect();
    if ibi.is_empty() {
        return None;
    }
    ibi.sort_by(f64::total_cmp);
    Some((60.0 / ibi[ibi.len() / 2] * 100.0).round() / 100.0)
}

/// テンポの区間に入れてよい、拍のずれの上限(秒)。拍の当たりの幅(70ms)より十分狭く
const TEMPO_TOL: f64 = 0.045;

/// 拍の時刻から、区間ごとに一定のテンポの並びを作る。区間の中の拍を最小二乗の直線(前の区間の終わりに
/// つなげる。最初の区間だけ切片も合わせる)で表し、ずれが [`TEMPO_TOL`] を超えない限り区間を伸ばす。
/// 演奏の細かな揺れや拍の推定の誤差は 1 つの区間にまとめ、テンポの変化(段差・だんだん遅く)は区間を分けて追う。
/// 区間の境目で時刻が飛ばない(曲のテンポの変化としてそのまま書ける)
pub fn tempo_map(beats: &[f64]) -> Vec<TempoSegment> {
    let n = beats.len();
    if n < 2 {
        return Vec::new();
    }
    // 区間 s..=e を直線で表す。anchor があれば s でその時刻を通る。(s での時刻, 1 拍の秒) とずれの最大
    let fit = |s: usize, e: usize, anchor: Option<f64>| -> Option<(f64, f64, f64)> {
        let (a, m) = match anchor {
            Some(a) => {
                let (mut num, mut den) = (0.0, 0.0);
                for (x, b) in beats[s + 1..=e].iter().enumerate() {
                    let x = (x + 1) as f64;
                    num += x * (b - a);
                    den += x * x;
                }
                (a, num / den)
            }
            None => {
                let cnt = (e - s + 1) as f64;
                let mx = (e - s) as f64 / 2.0;
                let my = beats[s..=e].iter().sum::<f64>() / cnt;
                let (mut sxy, mut sxx) = (0.0, 0.0);
                for (x, b) in beats[s..=e].iter().enumerate() {
                    let x = x as f64 - mx;
                    sxy += x * (b - my);
                    sxx += x * x;
                }
                let m = sxy / sxx;
                (my - m * mx, m)
            }
        };
        if m <= 0.0 {
            return None;
        }
        let worst = (s..=e)
            .map(|k| (beats[k] - (a + (k - s) as f64 * m)).abs())
            .fold(0.0, f64::max);
        Some((a, m, worst))
    };
    let mut out = Vec::new();
    let mut s = 0;
    let mut anchor: Option<f64> = None;
    while s < n - 1 {
        let mut best = None;
        for e in s + 1..n {
            match fit(s, e, anchor) {
                Some((a, m, worst)) if worst <= TEMPO_TOL || e == s + 1 => best = Some((e, a, m)),
                _ => break,
            }
        }
        let Some((e, a, m)) = best else {
            break;
        };
        out.push(TempoSegment {
            beat: s,
            time: (a * 1000.0).round() / 1000.0,
            bpm: (60.0 / m * 100.0).round() / 100.0,
        });
        anchor = Some(a + (e - s) as f64 * m);
        s = e;
    }
    out
}

/// テンポの並びから、`count` 個の拍の時刻を作る(最初の区間の頭から)
pub fn grid_beats(map: &[TempoSegment], count: usize) -> Vec<f64> {
    let mut out = Vec::with_capacity(count);
    let Some(first) = map.first() else {
        return out;
    };
    let mut seg = 0;
    let mut t = first.time;
    for i in first.beat..first.beat + count {
        while seg + 1 < map.len() && map[seg + 1].beat <= i {
            seg += 1;
            // 区間の頭は拍の時刻そのもの(丸めの誤差をためない)
            t = map[seg].time;
        }
        out.push(t);
        t += 60.0 / map[seg].bpm;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::roles::Role;

    /// 120 BPM・4/4 で 4 小節の骨組み
    fn four_bars() -> Skeleton {
        Skeleton {
            duration_sec: 8.0,
            beats: (0..16).map(|i| i as f64 * 0.5).collect(),
            downbeats: vec![0.0, 2.0, 4.0, 6.0],
            bpm: Some(120.0),
            tempo_map: vec![],
            beats_per_bar: Some(4),
            tuning_cents: 0.0,
            key: None,
            chords: vec![],
            groove: None,
        }
    }

    fn raw(start: f64, len: f64, pitch: u8) -> RawNote {
        RawNote {
            start,
            end: start + len,
            pitch,
            vel: 90,
        }
    }

    /// 刻む和音・線・ベース・伸ばす和音の 4 トラック(音符の多い順)
    fn four_tracks() -> Vec<Vec<RawNote>> {
        let beats = || (0..16).map(|i| i as f64 * 0.5);
        vec![
            beats()
                .flat_map(|t| [60, 64, 67].map(|p| raw(t, 0.2, p)))
                .collect(),
            beats()
                .flat_map(|t| [raw(t, 0.2, 84), raw(t + 0.25, 0.2, 86)])
                .collect(),
            beats().map(|t| raw(t, 0.4, 36)).collect(),
            (0..4)
                .flat_map(|b| [72, 76].map(|p| raw(b as f64 * 2.0, 1.9, p)))
                .collect(),
        ]
    }

    fn part(kind: PartKind, role: Option<Role>) -> PartSpec {
        PartSpec {
            name: String::new(),
            kind,
            program: None,
            role,
        }
    }

    #[test]
    fn tracks_go_to_the_parts_that_were_asked_for() {
        let sk = four_bars();
        let mut song = SongNotes {
            tracks: four_tracks(),
            ..Default::default()
        };
        let total: usize = song.tracks.iter().map(Vec::len).sum();
        // 楽器ごと: 和音の 2 つ目のパートには、次に音符の多いトラックが入る
        let got = assign_parts(
            &sk,
            &song,
            &[
                part(PartKind::Melody, None),
                part(PartKind::Bass, None),
                part(PartKind::Poly, None),
                part(PartKind::Poly, None),
            ],
        );
        assert!(got[0].iter().all(|n| n.pitch >= 84) && got[0].len() == 32);
        assert!(got[1].iter().all(|n| n.pitch == 36) && got[1].len() == 16);
        assert!(got[2].iter().all(|n| [60, 64, 67].contains(&n.pitch)));
        assert!(got[3].iter().all(|n| [72, 76].contains(&n.pitch)));
        // どの音符も、ちょうど 1 つのパートに入る
        assert_eq!(got.iter().map(Vec::len).sum::<usize>(), total);
        // 和音だけを頼めば、低い音も残る
        let got = assign_parts(&sk, &song, &[part(PartKind::Poly, None)]);
        assert_eq!(got[0].len(), total);
        assert!(got[0].windows(2).all(|w| w[0].start <= w[1].start));
        // 選び直しで落ちた長い音は、和音のパートにだけ入る
        song.held = vec![raw(1.0, 2.0, 50)];
        let kinds = [
            part(PartKind::Bass, None),
            part(PartKind::Poly, None),
            part(PartKind::Poly, None),
        ];
        let got = assign_parts(&sk, &song, &kinds);
        let has = |v: &[RawNote]| v.iter().any(|n| n.pitch == 50);
        assert!(!has(&got[0]) && has(&got[1]) && !has(&got[2]));
        // 短い断片だけのトラックは、いちばん低くてもベースに選ばない
        let scraps = (0..18).map(|i| raw(i as f64 * 0.4 + 0.3, 0.05, 33));
        song.tracks.push(scraps.collect());
        let got = assign_parts(&sk, &song, &kinds);
        assert!(got[0].len() == 16 && got[0].iter().all(|n| n.pitch == 36));
    }

    #[test]
    fn note_ends_and_held_notes_come_from_the_plain_transcription() {
        let cand = |start: f64, end: f64, pitch: u8| glaux_engine::notefit::Note {
            start,
            end,
            pitch,
            vel: 90,
        };
        // 無音: 音の減り方からは終わりを決められない
        let mix = MixAudio {
            mid: &vec![0f32; 4 * 22_050],
            side: None,
            sample_rate: 22_050.0,
        };
        let tracks = vec![
            vec![cand(0.0, 1.5, 60), cand(2.0, 2.5, 60)],
            vec![cand(0.5, 0.9, 40)],
        ];
        // raw は (始まり, 長さ, 高さ)
        let heard = [
            raw(0.02, 0.48, 60),
            raw(0.6, 0.4, 40),
            raw(1.0, 1.0, 64),
            raw(1.0, 0.1, 67),
        ];
        let got = finish_tracks(&tracks, None, &heard, &mix, 0.0);
        assert_eq!(got.tracks.iter().map(Vec::len).collect::<Vec<_>>(), [2, 1]);
        // 同じ音符があれば、その終わり
        assert!((got.tracks[0][0].end - 0.5).abs() < 1e-9);
        assert_eq!(got.tracks[1][0].start, 0.5);
        // 重なる音符(40)・短い音(67)は足さない
        assert_eq!(got.held.iter().map(|n| n.pitch).collect::<Vec<_>>(), [64]);
        assert!(finish_tracks(&[], None, &[], &mix, 0.0).held.is_empty());
    }

    #[test]
    fn chords_ring_on_where_the_plain_transcription_heard_nothing() {
        let note = |start: f64, end: f64, pitch: u8| glaux_engine::notefit::Note {
            start,
            end,
            pitch,
            vel: 90,
        };
        let mix = MixAudio {
            mid: &vec![0f32; 8 * 22_050],
            side: None,
            sample_rate: 22_050.0,
        };
        // 決め直した終わりと、決め直す前(余韻まで)の終わり
        let tracks = vec![vec![
            note(0.0, 0.2, 60),
            note(0.5, 0.7, 64),
            note(1.0, 1.2, 64),
        ]];
        let ringing = [note(0.0, 1.5, 60), note(0.5, 2.0, 64), note(1.0, 3.0, 64)];
        // raw は (始まり, 長さ, 高さ)
        let heard = [
            raw(0.01, 0.3, 60),
            raw(1.0, 1.0, 64),
            raw(4.0, 1.0, 64),
            raw(0.6, 0.2, 64),
        ];
        let song = finish_tracks(&tracks, Some(&ringing), &heard, &mix, 0.0);
        // 音符の終わりは、決め直したまま
        let ends: Vec<f64> = song.tracks[0].iter().map(|n| n.end).collect();
        assert_eq!(ends, [0.2, 0.7, 1.2]);
        // 普通の設定で同じくらいの長さに聞こえた音は伸ばさず、倍より長く聞こえた音はそこまで、
        // 聞こえなかった音は余韻まで伸ばす
        assert_eq!(song.ring, [[0.2, 2.0, 2.0]]);
        // 長い音は、同じ音符が無く、起こした音符が半分も覆っていなければ足す
        let held: Vec<f64> = song.held.iter().map(|n| n.start).collect();
        assert_eq!(held, [4.0]);

        // 和音のパートだけが余韻まで伸び、同じ高さの次の音符で切れる。旋律は決め直した終わりのまま
        let song = SongNotes {
            held: Vec::new(),
            ..song
        };
        let sk = four_bars();
        let ends = |kind| -> Vec<f64> {
            let got = assign_parts(&sk, &song, &[part(kind, None)]);
            got[0].iter().map(|n| n.end).collect()
        };
        assert_eq!(ends(PartKind::Poly), [0.2, 1.0, 2.0]);
        assert_eq!(ends(PartKind::Melody), [0.2, 0.7, 1.2]);
    }

    /// 終わりを決め直しても、ベースのパートは以前の決め方のときと同じ。ほかのパートは決め直した終わりになる
    #[test]
    fn the_bass_keeps_its_plain_ends() {
        let sk = four_bars();
        let plain = SongNotes {
            tracks: four_tracks(),
            ..Default::default()
        };
        // ベースは半分より短く、ほかは少し短く決め直した
        let mut new = plain.clone();
        for (t, v) in new.tracks.iter_mut().enumerate() {
            v.iter_mut()
                .for_each(|n| n.end = n.start + (n.end - n.start) * if t == 2 { 0.1 } else { 0.7 });
        }
        let cut = new.clone();
        new.keep_bass(&plain.tracks);
        assert_eq!(new.tracks[2], plain.tracks[2]);
        for t in [0, 1, 3] {
            assert_eq!(new.tracks[t], cut.tracks[t]);
        }
        let kinds = [
            part(PartKind::Bass, None),
            part(PartKind::Melody, None),
            part(PartKind::Poly, None),
        ];
        let [a, b, c] = [&plain, &new, &cut].map(|s| assign_parts(&sk, s, &kinds));
        assert_eq!(a[0], b[0]);
        assert_ne!(a[0], c[0]);
        assert_eq!(b[1..], c[1..]);
        // 低いトラックが無く、いちばん下の音からベースを作るときも同じ
        let only = |s: &SongNotes| SongNotes {
            tracks: vec![s.tracks[0].clone(), s.tracks[3].clone()],
            ..Default::default()
        };
        let (high, mut mixed) = (only(&plain), only(&cut));
        mixed.keep_bass(&high.tracks);
        let [a, b] = [&high, &mixed].map(|s| assign_parts(&sk, s, &kinds)[0].clone());
        assert!(!a.is_empty());
        assert_eq!(a, b);
    }

    #[test]
    fn roles_come_from_the_shape_of_each_track() {
        let sk = four_bars();
        let roles = [
            part(PartKind::Bass, None),
            part(PartKind::Poly, Some(Role::Stab)),
            part(PartKind::Poly, Some(Role::Line)),
            part(PartKind::Poly, Some(Role::Sustain)),
        ];
        let song = |tracks| SongNotes {
            tracks,
            ..Default::default()
        };
        let got = assign_parts(&sk, &song(four_tracks()), &roles);
        assert!(got[1].iter().all(|n| [60, 64, 67].contains(&n.pitch)) && got[1].len() == 48);
        assert!(got[2].iter().all(|n| n.pitch >= 84) && got[2].len() == 32);
        assert!(got[3].iter().all(|n| [72, 76].contains(&n.pitch)) && got[3].len() == 8);
        // 1 小節にしか無い役割は、曲に無いとみなす
        let short = vec![vec![raw(0.0, 0.2, 80), raw(0.5, 0.2, 82)]];
        assert!(assign_parts(&sk, &song(short), &roles)
            .iter()
            .all(Vec::is_empty));
        assert!(assign_parts(&sk, &song(Vec::new()), &roles)
            .iter()
            .all(Vec::is_empty));
    }

    #[test]
    fn the_song_is_transcribed_in_stereo_and_in_mono() {
        // 低い音(中央)と、右に寄った高い和音
        let sr = 22_050.0f32;
        let len = (8.0 * sr) as usize;
        let (mut mid, mut side) = (vec![0f32; len], vec![0f32; len]);
        for beat in 0..16 {
            let from = (beat as f32 * 0.5 * sr) as usize;
            for i in 0..(0.4 * sr) as usize {
                let t = i as f32 / sr;
                let env = (t / 0.005).min(1.0) * (-3.0 * t).exp();
                let tone = |hz: f32| -> f32 {
                    (1..=4)
                        .map(|h| (std::f32::consts::TAU * hz * h as f32 * t).sin() / (h * h) as f32)
                        .sum()
                };
                let high = 0.1 * env * (tone(523.25) + tone(659.26) + tone(783.99));
                mid[from + i] += 0.3 * env * tone(110.0) + high;
                side[from + i] -= high;
            }
        }
        let sk = four_bars();
        let parts: Vec<PartRequest> = [PartKind::Bass, PartKind::Poly]
            .into_iter()
            .map(|k| PartRequest {
                spec: part(k, None),
                source: None,
                from_chords: false,
            })
            .collect();
        for side in [Some(&side[..]), None] {
            let mix = MixAudio {
                mid: &mid,
                side,
                sample_rate: sr,
            };
            let got = transcribe_requests(&sk, &mix, &parts).unwrap();
            let low = got[0].iter().filter(|n| n.pitch == 45).count();
            assert!(
                low >= 12 && low as f64 >= 0.8 * got[0].len() as f64,
                "{:?}",
                got[0]
            );
            let high = got[1].iter().filter(|n| [72, 76, 79].contains(&n.pitch));
            assert!(high.count() >= 30, "{:?}", got[1]);
        }
    }

    #[test]
    fn melody_comes_from_other_when_there_are_no_vocals() {
        let tone =
            |a: f32| -> Vec<f32> { (0..4800).map(|i| a * (i as f32 * 0.05).sin()).collect() };
        // 楽器だけの曲: 歌はほぼ空
        assert!(melody_from_other(&tone(0.001), &tone(0.3)));
        // 歌のある曲
        assert!(!melody_from_other(&tone(0.2), &tone(0.3)));
    }

    #[test]
    fn note_ends_follow_the_sound() {
        // 0.1 秒で切れる A4 と、1 秒続く E4(basic-pitch が残響などで長く伸ばした想定で、どちらも終わりを長めに渡す)
        let sr = 22_050.0f32;
        let mut x = vec![0.0f32; (1.6 * sr) as usize];
        for (i, v) in x.iter_mut().enumerate() {
            let t = i as f32 / sr;
            if t < 0.1 {
                *v += 0.4 * (std::f32::consts::TAU * 440.0 * t).sin();
            }
            if (0.4..1.4).contains(&t) {
                *v += 0.4 * (std::f32::consts::TAU * 329.63 * t).sin();
            }
        }
        let notes = vec![
            RawNote {
                start: 0.0,
                end: 0.5,
                pitch: 69,
                vel: 100,
            },
            RawNote {
                start: 0.4,
                end: 1.45,
                pitch: 64,
                vel: 100,
            },
        ];
        let out = refine_note_ends(notes, &x, sr, 0.0);
        // 切れた音は鳴り止んだあたりで終わる
        assert!(out[0].end > 0.08 && out[0].end < 0.2, "{:?}", out[0]);
        // 続く音は鳴っている間は短くしない
        assert!(out[1].end > 1.3, "{:?}", out[1]);
    }

    #[test]
    fn steady_beats_make_one_segment_and_changes_split() {
        // 120 BPM で人の揺れ(±15ms)
        let jit = [0.01, -0.015, 0.0, 0.012, -0.008, 0.015, -0.01, 0.0];
        let beats: Vec<f64> = (0..64).map(|i| 1.0 + i as f64 * 0.5 + jit[i % 8]).collect();
        let m = tempo_map(&beats);
        assert_eq!(m.len(), 1, "{m:?}");
        assert!((m[0].bpm - 120.0).abs() < 0.5);
        // 32 拍目から 100 BPM
        let mut b: Vec<f64> = (0..32).map(|i| i as f64 * 0.5).collect();
        let t0 = 32.0 * 0.5;
        b.extend((0..32).map(|i| t0 + i as f64 * 0.6));
        let m = tempo_map(&b);
        assert_eq!(m.len(), 2, "{m:?}");
        // 32 拍目(16.0 秒)までは 0.5 秒刻み、そこから 0.6 秒刻み
        assert_eq!(m[1].beat, 32);
        assert!((m[0].bpm - 120.0).abs() < 0.5 && (m[1].bpm - 100.0).abs() < 0.5);
        let g = grid_beats(&m, b.len());
        for (x, y) in g.iter().zip(&b) {
            assert!((x - y).abs() < 0.04, "{x} {y}");
        }
    }

    fn skeleton(beats: Vec<f64>, downbeats: Vec<f64>) -> Skeleton {
        Skeleton {
            duration_sec: beats.last().copied().unwrap_or(0.0) + 1.0,
            tempo_map: tempo_map(&beats),
            beats,
            downbeats,
            bpm: Some(120.0),
            beats_per_bar: Some(4),
            tuning_cents: 0.0,
            key: None,
            chords: vec![],
            groove: None,
        }
    }

    #[test]
    fn chord_part_follows_the_estimated_chords() {
        // 2 秒ごとの小節。C が 2 小節(同じ和音が続く所は 1 つにまとめ、小節頭で鳴らし直す)、Am が 1 小節、和音なしが 1 小節
        let beats: Vec<f64> = (0..16).map(|i| i as f64 * 0.5).collect();
        let mut sk = skeleton(beats, vec![0.0, 2.0, 4.0, 6.0]);
        let span = |a: f64, b: f64, s: &str| ChordSpan {
            start: a,
            end: b,
            symbol: s.into(),
        };
        sk.chords = vec![
            span(0.0, 1.0, "C"),
            span(1.0, 4.0, "C"),
            span(4.0, 6.0, "Am"),
            span(6.0, 8.0, "N"),
        ];
        let notes = chord_part_notes(&sk);
        let pcs = |a: f64| -> Vec<u8> {
            let mut v: Vec<u8> = notes
                .iter()
                .filter(|n| (n.start - a).abs() < 1e-9)
                .map(|n| n.pitch % 12)
                .collect();
            v.sort();
            v.dedup();
            v
        };
        assert_eq!(pcs(0.0), vec![0, 4, 7]);
        assert_eq!(pcs(2.0), vec![0, 4, 7]);
        assert_eq!(pcs(4.0), vec![0, 4, 9]);
        // 和音なしの所は鳴らさない。音域は G3〜G5
        assert!(notes.iter().all(|n| n.end <= 6.0 + 1e-9));
        assert!(notes.iter().all(|n| (55..=79).contains(&n.pitch)));
    }

    #[test]
    fn grid_puts_the_first_downbeat_on_a_bar_and_the_audio_inside_the_song() {
        // 120 BPM。音声の 1.3 秒から拍、3 拍目(2.3 秒)が最初の小節頭(弱起 2 拍)
        let beats: Vec<f64> = (0..40).map(|i| 1.3 + i as f64 * 0.5).collect();
        let sk = skeleton(beats.clone(), vec![2.3, 4.3]);
        let plan = grid_plan(&sk, &GridOptions::default()).unwrap();
        let map = plan.tempo_map();
        // 最初の小節頭が小節の頭(tick が 1 小節の倍数)
        let t = plan.tick_of(&map, 2.3);
        assert!((t / 3840.0 - (t / 3840.0).round()).abs() < 0.01, "{t}");
        // 弱起の小節(0.3 秒から)より前は切る(前奏を残すなら小節を足して、音声の頭が曲の 0 秒以降に入る)
        assert!(
            (plan.audio_start_sec + 0.3).abs() < 0.02,
            "{}",
            plan.audio_start_sec
        );
        let keep = grid_plan(
            &sk,
            &GridOptions {
                keep_intro: Some(true),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(keep.audio_start_sec >= 0.0, "{}", keep.audio_start_sec);
        // 拍はどれも拍の格子に乗る
        for b in &beats {
            let t = plan.tick_of(&map, *b);
            assert!((t / 960.0 - (t / 960.0).round()).abs() < 0.03, "{b} → {t}");
        }
        // 弱起の小節(1 小節目)は最初の小節頭の 1 小節前から。番号は 1 から
        let bars = grid_bars(&plan);
        assert_eq!(bars[0].0, 1);
        assert!((bars[0].1 - 0.3).abs() < 0.02, "{bars:?}");
        assert!((bars[1].1 - 2.3).abs() < 0.02, "{bars:?}");
        // 弱起なし: 最初の小節頭(2.3 秒)が曲の頭(1 小節目)。その前は切る
        let cut = grid_plan(
            &sk,
            &GridOptions {
                no_pickup: Some(true),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(
            (cut.audio_start_sec + 2.3).abs() < 0.02,
            "{}",
            cut.audio_start_sec
        );
        assert!(cut.tick_of(&cut.tempo_map(), 2.3).abs() < 20.0);
        let bars = grid_bars(&cut);
        assert_eq!(bars[0].0, 1);
        assert!((bars[0].1 - 2.3).abs() < 0.02, "{bars:?}");
        // 小節頭を 1 拍ずらすと、2.8 秒が小節の頭
        let plan = grid_plan(
            &sk,
            &GridOptions {
                downbeat_shift: 1,
                ..Default::default()
            },
        )
        .unwrap();
        let t = plan.tick_of(&plan.tempo_map(), 2.8);
        assert!((t / 3840.0 - (t / 3840.0).round()).abs() < 0.01, "{t}");
        // 倍の速さに取り直すと 240 BPM
        let plan = grid_plan(
            &sk,
            &GridOptions {
                tempo_factor: 2.0,
                ..Default::default()
            },
        )
        .unwrap();
        assert!((plan.tempo[0].bpm - 240.0).abs() < 1.0, "{:?}", plan.tempo);
    }

    #[test]
    fn notes_become_a_track_on_the_grid() {
        let beats: Vec<f64> = (0..40).map(|i| i as f64 * 0.5).collect();
        let sk = skeleton(beats, vec![0.0, 2.0]);
        let plan = grid_plan(&sk, &GridOptions::default()).unwrap();
        let notes = vec![
            RawNote {
                start: 0.02,
                end: 0.49,
                pitch: 60,
                vel: 90,
            },
            RawNote {
                start: 0.51,
                end: 0.74,
                pitch: 62,
                vel: 90,
            },
        ];
        let part = PartSpec {
            name: "Melody".into(),
            kind: PartKind::Melody,
            program: Some(0),
            role: None,
        };
        let cmds = part_track_commands(
            &plan,
            &part,
            &notes,
            1.0,
            &crate::recon_timbre::Sound::fixed(crate::recon_timbre::fixed_device(
                &part,
                Some("GeneralUser-GS.sf2"),
            )),
        );
        let glaux_core::Command::AddClip { clip, .. } = &cmds[1] else {
            panic!("{cmds:?}");
        };
        let n = clip.notes().unwrap();
        // 1 拍 = 960 tick。0.02〜0.49 秒は 1 拍目の 1 拍分、0.51〜0.74 秒は 2 拍目の 8 分音符
        assert_eq!((n[0].pos.0, n[0].dur.0), (0, 960));
        assert_eq!((n[1].pos.0, n[1].dur.0), (960, 480));
    }

    #[test]
    fn reference_times_map_to_song_beats() {
        let beats: Vec<f64> = (0..40).map(|i| 1.3 + i as f64 * 0.5).collect();
        let sk = skeleton(beats, vec![2.3, 4.3]);
        // 弱起なし: 2.3 秒(最初の小節頭)が 0 拍、2.55 秒は 0.5 拍
        let plan = grid_plan(
            &sk,
            &GridOptions {
                no_pickup: Some(true),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(song_beat(&plan, 2.3).abs() < 1e-9);
        assert!((song_beat(&plan, 2.55) - 0.5).abs() < 1e-9);
        assert!((song_beat(&plan, 6.3) - 8.0).abs() < 1e-9);
        // 前の拍の外側(1.3 秒より前)は最初の拍の長さで延ばす
        assert!((song_beat(&plan, 1.05) - (-2.5)).abs() < 1e-9);
    }

    #[test]
    fn transpose_follows_the_song_key_and_mode() {
        use glaux_core::{
            Clip, ClipContent, ClipId, Note, NoteId, Tick, Track, TrackId, TrackKind,
        };
        // 今の曲: G 長調の音階
        let mut p = glaux_core::Project::new("t");
        let mut t = Track::new(TrackId::new(), "m", TrackKind::Midi);
        let mut c = Clip::new_midi(ClipId::new(), "c", Tick(0), Tick(3840 * 4));
        if let ClipContent::Midi { notes, .. } = &mut c.content {
            for (i, pitch) in [
                55u8, 59, 62, 67, 66, 64, 62, 60, 59, 57, 55, 62, 67, 71, 74, 79,
            ]
            .iter()
            .enumerate()
            {
                notes.push(Note {
                    locked: false,
                    id: NoteId::new(),
                    pos: Tick(i as u64 * 960),
                    dur: Tick(900),
                    pitch: *pitch,
                    vel: 90,
                    articulation: Default::default(),
                    pitch_curve: vec![],
                    glide_ms: None,
                    vibrato: None,
                    volume_curve: vec![],
                    brightness_curve: vec![],
                    condition: None,
                });
            }
        }
        t.clips.push(c);
        p.tracks.push(t);
        let mut sk = skeleton((0..10).map(|i| i as f64 * 0.5).collect(), vec![0.0]);
        // 参考曲が C 長調 → 7 半音上(G)ではなく 5 半音下
        sk.key = Some(KeyGuess {
            tonic: 0,
            minor: false,
            name: "C major".into(),
            confidence: 1.0,
        });
        assert_eq!(auto_transpose(&sk, &p), -5);
        // 参考曲が A 短調 → G 長調の平行調(E 短調)へ: 5 半音下
        sk.key = Some(KeyGuess {
            tonic: 9,
            minor: true,
            name: "A minor".into(),
            confidence: 1.0,
        });
        assert_eq!(auto_transpose(&sk, &p), -5);
        // 今の曲に音が無ければそのまま
        assert_eq!(auto_transpose(&sk, &glaux_core::Project::new("e")), 0);
    }

    /// 32 拍の、`every` 拍ごと(`at` 拍目から)に和音とベースが替わる曲の、拍ごとの鍵の強さ
    fn chords_changing(every: usize, at: usize) -> Vec<Vec<f32>> {
        let roots = [0usize, 9, 5, 7];
        (0..32)
            .map(|k| {
                let r = roots[((k + every - at) / every) % 4];
                let mut v = vec![0.0f32; 88];
                for m in [36 + r, 60 + r, 64 + r, 67 + r] {
                    v[m - 21] = 1.0;
                }
                v
            })
            .collect()
    }

    #[test]
    fn bars_are_recounted_only_when_the_chords_clearly_disagree() {
        // 小節頭の確率は 2 拍目(番号 1)に付いているが、和音は 1 拍目(番号 0)で替わる
        let probs: Vec<f32> = (0..32).map(|k| [0.5, 0.8, 0.1, 0.1][k % 4]).collect();
        assert_eq!(
            harmonic_bars(&chords_changing(4, 0), &probs, 4, 1),
            Some((4, 0))
        );
        // 合っていれば変えない
        assert_eq!(harmonic_bars(&chords_changing(4, 1), &probs, 4, 1), None);
        // 半小節のずれは、和音からは決めない
        assert_eq!(harmonic_bars(&chords_changing(4, 3), &probs, 4, 1), None);
        // 3 拍ごとに替わる曲を 4 拍子に数えていたら、3 拍子に改める
        let flat = vec![0.4f32; 32];
        assert_eq!(
            harmonic_bars(&chords_changing(3, 2), &flat, 4, 0),
            Some((3, 2))
        );
        // 和音が替わらない・短すぎるときは変えない
        assert_eq!(harmonic_bars(&chords_changing(64, 0), &probs, 4, 1), None);
        assert_eq!(
            harmonic_bars(&chords_changing(4, 0)[..8], &probs, 4, 1),
            None
        );
    }

    /// 格子を使うと、参考曲のクリップはワープ・テンポ追従・逆再生・音程の変更の無い、素材そのままの鳴り方になる
    #[test]
    fn the_grid_plays_the_reference_as_its_source() {
        use glaux_core::{Clip, ClipContent, ClipId, Command, Tick, Track, TrackId, TrackKind};
        let mut p = glaux_core::Project::new("t");
        let asset = glaux_core::AssetId::from_sha256_hex(&"a".repeat(64)).unwrap();
        p.assets.insert(
            asset.clone(),
            serde_json::from_value(serde_json::json!({
                "path": "audio/a.wav", "sample_rate": 48_000, "channels": 1, "frames": 48_000 * 20,
            }))
            .unwrap(),
        );
        let mut t = Track::new(TrackId::new(), "ref", TrackKind::Audio);
        t.reference = true;
        let mut clip = Clip::new_audio(ClipId::new(), "ref", Tick(0), Tick(3840), asset);
        if let ClipContent::Audio {
            stretch,
            reverse,
            pitch_semitones,
            gain_db,
            warp_markers,
            ..
        } = &mut clip.content
        {
            *stretch = glaux_core::Stretch::Follow { original_bpm: 90.0 };
            *reverse = true;
            *pitch_semitones = 2.0;
            *gain_db = -3.0;
            *warp_markers = serde_json::from_value(
                serde_json::json!([{ "source_sample": 0, "clip_tick": 0 }, { "source_sample": 48_000, "clip_tick": 960 }]),
            )
            .unwrap();
        }
        t.clips.push(clip);
        p.tracks.push(t);
        let beats: Vec<f64> = (0..40).map(|i| i as f64 * 0.5).collect();
        let sk = skeleton(beats, vec![0.0, 2.0]);
        let plan = grid_plan(&sk, &GridOptions::default()).unwrap();
        let cmds = grid_commands(&p, &plan).unwrap();
        let clip = cmds
            .iter()
            .find_map(|c| match c {
                Command::ReplaceClip { clip, .. } => Some(clip),
                _ => None,
            })
            .unwrap();
        // 20 秒の素材が 120 BPM の曲で 40 拍
        assert_eq!(clip.length, Tick(40 * 960));
        let ClipContent::Audio {
            stretch,
            reverse,
            pitch_semitones,
            gain_db,
            warp_markers,
            ..
        } = &clip.content
        else {
            panic!("音声クリップ")
        };
        assert_eq!(*stretch, glaux_core::Stretch::None);
        assert!(!reverse && *pitch_semitones == 0.0 && warp_markers.is_empty());
        // 音量(ノーマライズ)は残す
        assert_eq!(*gain_db, -3.0);
    }

    #[test]
    fn segments_cover_beats() {
        let (bounds, pos) = beat_segments(&[1.0, 1.5, 2.0, 2.5, 3.0], &[1.0, 3.0], 4.0);
        assert_eq!(bounds.first(), Some(&(0.0, 1.0)));
        assert_eq!(bounds.last(), Some(&(3.5, 4.0)));
        assert_eq!(&pos[1..5], &[Some(0), Some(1), Some(2), Some(3)]);
        assert_eq!(pos[5], Some(0));
    }
}
