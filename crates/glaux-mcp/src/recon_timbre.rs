//! 曲から起こしたパートの音色の割り当て(段階 4)。
//!
//! 起こした音符が鳴っている所の、参考曲の音(分けた音があればそれ、無ければ曲全体)から音色の手がかりを測り、
//! 候補の音色で同じ音符を鳴らした音を同じ測り方で比べて、いちばん近いものを選ぶ。
//!
//! 曲全体から測るときは、ほかの楽器の音が混ざる。そこで
//! - 音程のあるパートは、音符の倍音の位置の成分だけを、倍音の間の成分(ほかの音・雑音)を引いて測る
//! - ドラムは、打つ直前の音を引いて測る
//! - 同時に鳴っているほかのパートの音符の倍音と重なる所は、このパートの音とは数えない
//! - 引いた後に残らない所(ほかの音に隠れた所)は「これより小さい」としか分からないので、候補がそれを超えたときだけ差に数える
//!
//! 候補には必ず決まった音色を入れ、はっきり近くなるものだけを残す([`candidates`])。最後に、全部のパートを重ねて鳴らした音が
//! 曲全体の響きに近づく替え方だけを採る([`settle`])。手がかりになる音符が足りなければ決まった音色のまま。
//! 評価は `examples/recon_eval.rs` の `--timbre`、経緯と数字は調査文書 13.25 節。

use crate::recon::{PartKind, PartSpec, RawNote};
use crate::roles::Role;
use glaux_core::{Device, Effect, FxId, ParamValue, PluginSource};
use rustfft::{num_complex::Complex, FftPlanner};
use serde::Serialize;

/// 音色の決め方
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimbreOptions {
    /// 曲の響きに合わせて選ぶ(false なら、パートの種類・役割ごとの決まった音色)
    pub auto: bool,
    /// 電子音楽として内蔵の音源から選ぶ(false なら、GM の SoundFont があればその音色から)
    pub electronic: bool,
}

impl TimbreOptions {
    /// `auto` の既定は true。`electronic` を省いたら、役割(伸ばす・刻む・線)のパートがあれば電子音楽とみなす
    pub fn resolve(
        auto: Option<bool>,
        electronic: Option<bool>,
        parts: &[crate::recon::PartRequest],
    ) -> Self {
        TimbreOptions {
            auto: auto.unwrap_or(true),
            electronic: electronic.unwrap_or_else(|| parts.iter().any(|p| p.spec.role.is_some())),
        }
    }
}

/// 曲の中のパートの音の特徴(選んだ理由の表示用)
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Features {
    /// 明るさの中心(Hz)
    pub centroid_hz: f32,
    /// 帯域の平坦さ(0 = 一部の帯域だけ、1 = 全部の帯域が同じ)
    pub flatness: f32,
    /// いちばん大きくなるまでの時間(ms)
    pub attack_ms: f32,
    /// 200Hz より下の割合(0〜1)
    pub low_ratio: f32,
    /// ほかの音・雑音に対する、このパートの成分の割合(0〜1)
    pub clarity: f32,
    /// 音の高さの中央値(MIDI。ドラムは None)
    pub pitch: Option<u8>,
}

/// 決めた音色
#[derive(Clone, Debug)]
pub struct Sound {
    pub device: Device,
    pub effects: Vec<Effect>,
    /// 曲に合わせて選んだか(false なら決まった音色。手がかりが足りなかったときも)
    pub matched: bool,
    pub features: Option<Features>,
    /// 参考曲の音との差(決まった音色, 選んだ音色)。小さいほど近い
    pub distance: Option<(f32, f32)>,
}

impl Sound {
    /// 決まった音色のまま
    pub fn fixed(device: Device) -> Self {
        Sound {
            device,
            effects: Vec::new(),
            matched: false,
            features: None,
            distance: None,
        }
    }

    /// 画面と AI に見せる音色の名前("GM 33 Electric Bass (finger)"・"subtractive(ノコギリ波)+ reverb")
    pub fn label(&self) -> String {
        let text = |k: &str| match self.device.params.get(k) {
            Some(ParamValue::Enum(v)) => Some(v.as_str()),
            _ => None,
        };
        let mut s = match &self.device.source {
            PluginSource::Sf2 { bank, preset, .. } if *bank == 128 => {
                format!("GM {}", drum_kit_name(*preset))
            }
            PluginSource::Sf2 { preset, .. } => format!(
                "GM {preset} {}",
                crate::midi::GM_NAMES[*preset as usize & 127]
            ),
            PluginSource::Builtin { name } => {
                let detail = match name.as_str() {
                    "subtractive" => Some(match text("waveform") {
                        Some("square") => glaux_core::i18n::t("矩形波", "square").to_owned(),
                        Some("triangle") => glaux_core::i18n::t("三角波", "triangle").to_owned(),
                        Some("sine") => glaux_core::i18n::t("サイン波", "sine").to_owned(),
                        _ => glaux_core::i18n::t("ノコギリ波", "saw").to_owned(),
                    }),
                    "wavetable" => Some(text("table").unwrap_or("analog").to_owned()),
                    "drum" => Some(text("kit").unwrap_or("modern").to_owned()),
                    "electric_string" | "acoustic_string" | "acoustic_bow" | "acoustic_wind"
                    | "acoustic_perc" => text("model").map(str::to_owned),
                    _ => None,
                };
                match detail {
                    Some(d) => glaux_core::tr!("{name}({d})", "{name} ({d})"),
                    None => name.clone(),
                }
            }
            _ => "plugin".to_owned(),
        };
        for e in &self.effects {
            if let PluginSource::Builtin { name } = &e.source {
                s.push_str(" + ");
                s.push_str(name);
            }
        }
        s
    }
}

/// GM(GS)のドラムの音色の名前
fn drum_kit_name(preset: u16) -> &'static str {
    match preset {
        0 => "Standard Kit",
        8 => "Room Kit",
        16 => "Power Kit",
        24 => "Electronic Kit",
        25 => "TR-808 Kit",
        26 => "Dance Kit",
        32 => "Jazz Kit",
        40 => "Brush Kit",
        48 => "Orchestra Kit",
        _ => "Drum Kit",
    }
}

/// 使う GM の SoundFont のファイル名: アプリが取得する GeneralUser GS、無ければ共有のフォルダにある GM の SoundFont
/// (名前に gm・general を含むもの)。無ければ None
pub fn gm_soundfont() -> Option<String> {
    find_gm_soundfont(&glaux_engine::sf2::default_dir())
}

fn find_gm_soundfont(dir: &std::path::Path) -> Option<String> {
    if dir.join(crate::models::SOUNDFONT_FILE).is_file() {
        return Some(crate::models::SOUNDFONT_FILE.to_owned());
    }
    glaux_engine::sf2::list_files(dir).into_iter().find(|f| {
        let l = f.to_lowercase();
        l.contains("gm") || l.contains("general")
    })
}

/// 決まった音色(曲の響きを見ない)。役割があれば役割の内蔵の音色、電子音楽でなく GM の SoundFont と音色の番号があれば
/// その音色、無ければ内蔵の音源
pub fn fixed_device(part: &PartSpec, soundfont: Option<&str>) -> Device {
    if let Some(r) = part.role {
        return crate::roles::role_device(r);
    }
    match (soundfont, part.program) {
        (Some(sf), Some(p)) => gm_device(sf, part.kind, p),
        _ => Device::builtin(match part.kind {
            PartKind::Bass => "subtractive",
            PartKind::Melody => "fm",
            PartKind::Poly => "pluck",
            PartKind::Drums => "drum",
        }),
    }
}

fn gm_device(soundfont: &str, kind: PartKind, preset: u16) -> Device {
    Device {
        source: PluginSource::Sf2 {
            soundfont: soundfont.to_owned(),
            // ドラムは GM のドラムの音色(バンク 128)
            bank: if kind == PartKind::Drums { 128 } else { 0 },
            preset,
        },
        params: Default::default(),
    }
}

/// 同じ種類の楽器の GM の音色(頼まれた番号の楽器の仲間の中だけで選ぶ)
fn gm_family(kind: PartKind, program: u16) -> Vec<u16> {
    let mut v: Vec<u16> = match kind {
        PartKind::Drums => vec![0, 8, 16, 24, 25, 26, 32, 40, 48],
        PartKind::Bass => (32..=39).collect(),
        PartKind::Melody => vec![
            40, 41, 42, 52, 53, 54, 56, 57, 59, 60, 64, 65, 66, 68, 71, 73, 75, 79, 80, 81, 82, 85,
        ],
        PartKind::Poly => match program {
            0..=7 => (0..=6).collect(),
            8..=15 => (8..=15).collect(),
            16..=23 => (16..=23).collect(),
            24..=31 => vec![24, 25, 26, 27, 29, 30],
            32..=79 => vec![
                19, 44, 48, 49, 50, 51, 52, 60, 61, 62, 68, 73, 88, 89, 90, 91,
            ],
            _ => (80..=95).collect(),
        },
    };
    if !v.contains(&program) {
        v.push(program);
    }
    v
}

/// パート 1 つの音色の候補
#[derive(Clone, Debug)]
pub struct Choices {
    /// 決まった音色(曲に合わせる候補が無い・曲に近づかないとき)
    pub base: Sound,
    /// 曲の中の音に近い順の候補(決まった音色よりはっきり近いものだけ)
    pub near: Vec<Sound>,
}

/// パートの音色の候補を挙げる。`notes` は起こした音符(秒)、`audio` は音色を測る音(分けた音か、曲全体)、
/// `tuning_cents` は曲のチューニングのずれ。`others` は同じ音の中で鳴っているほかのパートの音符(分けた音から測るときは空)
#[allow(clippy::too_many_arguments)]
pub fn candidates(
    part: &PartSpec,
    notes: &[RawNote],
    others: &[RawNote],
    audio: &[f32],
    sr: f32,
    tuning_cents: f64,
    soundfont: Option<&str>,
    opts: &TimbreOptions,
) -> Choices {
    let soundfont = soundfont.filter(|_| !(opts.auto && opts.electronic));
    let base = match part.kind {
        PartKind::Bass if opts.auto && opts.electronic => synth_bass(),
        _ => fixed_device(part, soundfont),
    };
    if !opts.auto {
        return Choices {
            base: Sound::fixed(base),
            near: Vec::new(),
        };
    }
    let sf_dir = glaux_engine::sf2::default_dir();
    choose_with(part, notes, others, audio, sr, tuning_cents, base, &sf_dir)
}

/// 電子音楽のベースの出発点(低い所を主にした鋸歯状波)
fn synth_bass() -> Device {
    Cand::builtin(
        "subtractive",
        vec![
            ("waveform", e("saw")),
            ("cutoff", f(450.0)),
            ("filter_env", f(0.15)),
            ("attack", f(0.004)),
            ("decay", f(0.3)),
            ("sustain", f(0.75)),
            ("release", f(0.12)),
        ],
    )
    .device
}

#[allow(clippy::too_many_arguments)]
fn choose_with(
    part: &PartSpec,
    notes: &[RawNote],
    others: &[RawNote],
    audio: &[f32],
    sr: f32,
    tuning_cents: f64,
    base: Device,
    sf_dir: &std::path::Path,
) -> Choices {
    let only = |base: Device, features: Option<Features>, score: Option<f32>| {
        let mut s = Sound::fixed(base);
        s.features = features;
        s.distance = score.map(|d| (d, d));
        Choices {
            base: s,
            near: Vec::new(),
        }
    };
    let drums = part.kind == PartKind::Drums;
    let Some(target) = Target::new(notes, others, audio, sr, tuning_cents, drums) else {
        return only(base, None, None);
    };
    let features = target.features();
    let firsts: Vec<Cand> = match &base.source {
        PluginSource::Sf2 {
            soundfont, preset, ..
        } => gm_family(part.kind, *preset)
            .into_iter()
            .map(|p| Cand::new(gm_device(soundfont, part.kind, p)))
            .collect(),
        _ => builtin_archetypes(part, &features),
    };
    let base = Cand::new(base);
    let mut bank = glaux_engine::SampleBank::default().with_sf2_dir(sf_dir);
    let mut all = vec![base.clone()];
    all.extend(firsts);
    bank.sync(&phrase_project(&all, &[]), std::path::Path::new("."));
    // SoundFont に無い音色(読めない SoundFont も)は候補にしない
    all.retain(|c| match &c.device.source {
        PluginSource::Sf2 {
            soundfont,
            bank: b,
            preset,
        } => bank.get_multi(soundfont, *b, *preset).is_some(),
        _ => true,
    });
    if all.first() != Some(&base) {
        return only(base.device, None, None);
    }
    let fit = Fitter {
        target: &target,
        bank: &bank,
    };
    let mut scored: Vec<(f32, Cand)> = fit.scores(&all).into_iter().zip(all).collect();
    let base_score = scored[0].0;
    if !base_score.is_finite() {
        return only(base.device, None, None);
    }
    scored.sort_by(|a, b| a.0.total_cmp(&b.0));
    scored.truncate(3);
    // 有望なもののつまみを合わせて、決まった音色よりはっきり近いものだけ残す
    let mut near: Vec<(f32, Cand)> = scored
        .into_iter()
        .map(|(s, c)| fit.with_effects(fit.refine(s, c, part.role)))
        .filter(|x| x.0 <= base_score * (1.0 - KEEP_MARGIN))
        .collect();
    near.sort_by(|a, b| a.0.total_cmp(&b.0));
    let near = near
        .into_iter()
        .map(|(score, c)| {
            let c = fit.level_like(c, &base);
            Sound {
                device: c.device,
                effects: c.effects,
                matched: true,
                features: Some(features.clone()),
                distance: Some((base_score, score)),
            }
        })
        .collect();
    Choices {
        near,
        ..only(base.device, Some(features), Some(base_score))
    }
}

/// 候補から音色を決める: 全部のパートを重ねて鳴らした音が、曲全体の響きに近づく替え方だけを採る。
/// 1 つのパートだけを見ると、ほかの楽器の音を自分の音と取り違えて、明るすぎる音色を選ぶことがあるため
pub fn settle(
    choices: Vec<Option<Choices>>,
    parts: &[crate::recon::PartRequest],
    notes: &[Vec<RawNote>],
    mix: &[f32],
    sr: f32,
) -> Vec<Option<Sound>> {
    let pick = |c: Option<Choices>, k: usize| -> Option<Sound> {
        let c = c?;
        match k {
            0 => Some(c.base),
            _ => c.near.into_iter().nth(k - 1).or(Some(c.base)),
        }
    };
    let mut now = vec![0usize; choices.len()];
    if choices.iter().flatten().all(|c| c.near.is_empty()) {
        return choices.into_iter().map(|c| pick(c, 0)).collect();
    }
    let windows = busy_windows(notes, mix.len() as f64 / sr as f64);
    // (パート, 候補の番号) ごとの、窓を並べて鳴らした音
    let jobs: Vec<(usize, usize)> = choices
        .iter()
        .enumerate()
        .flat_map(|(i, c)| {
            let n = c.as_ref().map_or(0, |c| 1 + c.near.len());
            (0..n).map(move |k| (i, k))
        })
        .collect();
    let sf_dir = glaux_engine::sf2::default_dir();
    let rendered = glaux_engine::budget::par_map(jobs.len(), 8, |j| {
        let (i, k) = jobs[j];
        let c = choices[i].as_ref()?;
        let s = if k == 0 { &c.base } else { c.near.get(k - 1)? };
        render_windows(s, &notes[i], &windows, sr, &sf_dir)
    });
    let of = |i: usize, k: usize| -> Option<&Vec<f32>> {
        let j = jobs.iter().position(|x| *x == (i, k))?;
        rendered[j].as_ref()
    };
    let len = (windows.len() as f64 * WINDOW * sr as f64) as usize;
    let want: Vec<f32> = windows
        .iter()
        .flat_map(|w| {
            let from = (w * sr as f64) as usize;
            (from..from + (WINDOW * sr as f64) as usize).map(|i| mix.get(i).copied().unwrap_or(0.0))
        })
        .collect();
    let want = Shape::new(&want, sr);
    let score = |now: &[usize]| -> f32 {
        let mut x = vec![0.0f32; len];
        for (i, k) in now.iter().enumerate() {
            for (a, b) in x.iter_mut().zip(of(i, *k).into_iter().flatten()) {
                *a += b;
            }
        }
        want.distance(&Shape::new(&x, sr))
    };
    let mut best = score(&now);
    loop {
        // 1 つのパートだけを替えた並びの中で、いちばん近づくもの
        let tries: Vec<Vec<usize>> = jobs
            .iter()
            .filter(|(i, k)| now[*i] != *k)
            .map(|&(i, k)| {
                let mut v = now.clone();
                v[i] = k;
                v
            })
            .collect();
        // 替えるパートの余裕を割り引いてから比べる
        let scores = glaux_engine::budget::par_map(tries.len(), 8, |t| {
            let changed = tries[t].iter().zip(&now).position(|(a, b)| a != b);
            let role = changed.is_some_and(|i| parts[i].spec.role.is_some());
            let margin = if role { ROLE_MIX_MARGIN } else { MIX_MARGIN };
            (score(&tries[t]), margin)
        });
        match scores
            .into_iter()
            .zip(tries)
            .filter(|((s, margin), _)| *s < best * (1.0 - margin))
            .map(|((s, _), v)| (s, v))
            .min_by(|a, b| a.0.total_cmp(&b.0))
        {
            Some((s, v)) => (best, now) = (s, v),
            None => break,
        }
    }
    choices
        .into_iter()
        .zip(now)
        .map(|(c, k)| pick(c, k))
        .collect()
}

/// 重ねて確かめるときの 1 か所の長さ(秒)と数
const WINDOW: f64 = 6.0;
const N_WINDOWS: usize = 5;
/// 重ねた音で替えるのに要る、曲全体の響きの差の縮み(割合)
const MIX_MARGIN: f32 = 0.03;
/// 役割(伸ばす・刻む・線)で起こしたパートの余裕。音符の並びが確かでなく、音色の手がかりも弱いので大きくする
const ROLE_MIX_MARGIN: f32 = 0.06;

/// 起こした音符が多いパートで鳴っている所を、曲の中から散らばるように選ぶ(窓の頭の秒)
fn busy_windows(notes: &[Vec<RawNote>], secs: f64) -> Vec<f64> {
    let part = (secs / N_WINDOWS as f64).max(WINDOW);
    let mut out = Vec::new();
    let mut from = 0.0;
    while from + WINDOW <= secs.max(WINDOW) && out.len() < N_WINDOWS {
        let steps = ((part - WINDOW) / 2.0) as usize;
        let busy = |t: f64| -> usize {
            notes
                .iter()
                .filter(|v| v.iter().any(|n| n.start < t + WINDOW && n.end > t))
                .count()
        };
        let mut best = from;
        for k in 1..=steps {
            let t = from + k as f64 * 2.0;
            if busy(t) > busy(best) {
                best = t;
            }
        }
        out.push(best);
        from += part;
    }
    out
}

/// パートを `sound` で、窓ごとに切った音符を並べて鳴らす
fn render_windows(
    sound: &Sound,
    notes: &[RawNote],
    windows: &[f64],
    sr: f32,
    sf_dir: &std::path::Path,
) -> Option<Vec<f32>> {
    use glaux_core::{ClipContent, NoteId, Tick};
    let cand = Cand {
        device: sound.device.clone(),
        effects: sound.effects.clone(),
    };
    let mut p = phrase_project(std::slice::from_ref(&cand), &[]);
    let tick = |t: f64| (t * 2.0 * glaux_core::time::PPQ as f64).round() as u64;
    let total = windows.len() as f64 * WINDOW;
    let clip = p.tracks.first_mut()?.clips.first_mut()?;
    clip.length = Tick(tick(total));
    if let ClipContent::Midi { notes: out, .. } = &mut clip.content {
        let mut seen = std::collections::HashSet::new();
        for (i, w) in windows.iter().enumerate() {
            for (k, n) in notes.iter().enumerate() {
                let (a, b) = (n.start.max(*w), n.end.min(w + WINDOW));
                if b - a < 0.02 {
                    continue;
                }
                let pos = tick(a - w + i as f64 * WINDOW);
                // 打楽器は長さによらず鳴り切るので、窓より前に打ったものは入れない
                if (n.start < *w && n.end - n.start < 0.3) || !seen.insert((pos, n.pitch)) {
                    continue;
                }
                out.push(glaux_core::Note {
                    locked: false,
                    id: NoteId::parse(&format!("nt_mix{i}x{k}")).ok()?,
                    pos: Tick(pos),
                    dur: Tick(tick(b - a).max(1)),
                    pitch: n.pitch,
                    vel: n.vel.clamp(1, 127),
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
        out.sort_by_key(|n| (n.pos, n.pitch));
    }
    let mut bank = glaux_engine::SampleBank::default().with_sf2_dir(sf_dir);
    bank.sync(&p, std::path::Path::new("."));
    let st = glaux_engine::export::render_project(&p, sr as f64, &bank).ok()?;
    let mut x: Vec<f32> = st
        .chunks(2)
        .map(|x| (x[0] + x.get(1).copied().unwrap_or(x[0])) * 0.5)
        .collect();
    x.resize((total * sr as f64) as usize, 0.0);
    Some(x)
}

/// 重ねた音の響き: 1/3 オクターブごとの、時刻ごとの大きさ(dB)と、全体の平均(dB)
struct Shape {
    frames: Vec<[f32; SHAPE_BANDS]>,
    mean: [f32; SHAPE_BANDS],
}

const SHAPE_BANDS: usize = 24;

impl Shape {
    fn new(x: &[f32], sr: f32) -> Shape {
        let n = 4096usize;
        let hop = ((sr * 0.1) as usize).max(1);
        let meter = Meter {
            sr,
            detune: 0.0,
            drums: false,
            planner: std::sync::Mutex::new(FftPlanner::new()),
        };
        let edge = |i: usize| -> usize {
            ((50.0 * 2f32.powf(i as f32 / 3.0)) / sr * n as f32).round() as usize
        };
        let power: Vec<[f32; SHAPE_BANDS]> = (0..x.len().saturating_sub(n) / hop)
            .map(|t| {
                let sp = meter.spectrum(x, (t * hop + n / 2) as f64 / sr as f64, n);
                std::array::from_fn(|b| {
                    let (lo, hi) = (edge(b), edge(b + 1).max(edge(b) + 1));
                    sp.get(lo..hi.min(sp.len()))
                        .map_or(0.0, |v| v.iter().sum::<f32>())
                })
            })
            .collect();
        let count = power.len().max(1) as f32;
        let mean: [f32; SHAPE_BANDS] =
            std::array::from_fn(|b| power.iter().map(|p| p[b]).sum::<f32>() / count);
        // 音量は全体でそろえ、全体の平均から 50dB より下は聞こえないものとする
        let all = (mean.iter().sum::<f32>()).max(1e-12);
        let db = |v: f32| (10.0 * (v / all).max(1e-12).log10()).max(-60.0);
        Shape {
            frames: power.iter().map(|p| p.map(db)).collect(),
            mean: mean.map(db),
        }
    }

    /// 平均の響きの差 + 時刻ごとの響きの差の半分(dB)
    fn distance(&self, other: &Shape) -> f32 {
        let gap = |a: &[f32; SHAPE_BANDS], b: &[f32; SHAPE_BANDS]| -> f32 {
            a.iter().zip(b).map(|(x, y)| (x - y).abs()).sum::<f32>() / SHAPE_BANDS as f32
        };
        let frames = self
            .frames
            .iter()
            .zip(&other.frames)
            .map(|(a, b)| gap(a, b))
            .sum::<f32>()
            / self.frames.len().max(1) as f32;
        gap(&self.mean, &other.mean) + 0.5 * frames
    }
}

/// 既定の音色から替えるのに要る、差の縮み(割合)
const KEEP_MARGIN: f32 = 0.15;
/// エフェクトを足すのに要る、差の縮み(割合)
const FX_MARGIN: f32 = 0.05;

// ---- 候補 --------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
struct Cand {
    device: Device,
    effects: Vec<Effect>,
}

type Setting = Vec<(&'static str, ParamValue)>;

fn f(v: f64) -> ParamValue {
    ParamValue::Float(v)
}

fn e(v: &str) -> ParamValue {
    ParamValue::Enum(v.into())
}

impl Cand {
    fn new(device: Device) -> Self {
        Cand {
            device,
            effects: Vec::new(),
        }
    }

    fn builtin(name: &str, params: Setting) -> Self {
        Cand::new(Device::builtin(name)).with(&params)
    }

    fn with(mut self, params: &Setting) -> Self {
        for (k, v) in params {
            self.device.params.insert((*k).into(), v.clone());
        }
        self
    }

    fn with_effect(mut self, name: &str, params: Setting) -> Self {
        let mut fx = Effect::builtin(FxId::new(), name);
        for (k, v) in params {
            fx.params.insert(k.into(), v);
        }
        self.effects.push(fx);
        self
    }

    fn instrument(&self) -> &str {
        match &self.device.source {
            PluginSource::Builtin { name } => name,
            _ => "",
        }
    }
}

/// 内蔵の音源の出発点(測った明るさ・立ち上がりから、おおよその所に置く。細かくは後で合わせる)
fn builtin_archetypes(part: &PartSpec, ft: &Features) -> Vec<Cand> {
    if part.kind == PartKind::Drums {
        return ["modern", "808", "909", "industrial"]
            .iter()
            .flat_map(|k| {
                [0.3, 0.5, 0.75].map(|t| Cand::builtin("drum", vec![("kit", e(k)), ("tone", f(t))]))
            })
            .collect();
    }
    let sustained = part.role == Some(Role::Sustain);
    let cutoff = (ft.centroid_hz as f64 * 3.0).clamp(200.0, 12_000.0);
    let attack = (ft.attack_ms as f64 / 1000.0 * 0.7).clamp(0.002, 1.0);
    let env = |a: f64| -> Setting {
        if sustained {
            vec![
                ("attack", f(a)),
                ("decay", f(0.5)),
                ("sustain", f(0.85)),
                ("release", f(0.6)),
            ]
        } else {
            vec![
                ("attack", f(a)),
                ("decay", f(0.3)),
                ("sustain", f(0.4)),
                ("release", f(0.15)),
            ]
        }
    };
    let mut v = Vec::new();
    for w in ["saw", "square", "triangle", "sine"] {
        let mut p = env(attack);
        p.extend([
            ("waveform", e(w)),
            ("cutoff", f(cutoff)),
            ("filter_env", f(0.1)),
        ]);
        v.push(Cand::builtin("subtractive", p));
    }
    for (table, pos) in [
        ("analog", 0.7),
        ("pulse", 0.5),
        ("vocal", 0.4),
        ("sync", 0.5),
        ("organ", 0.4),
    ] {
        let mut p = env(attack);
        p.extend([
            ("table", e(table)),
            ("position", f(pos)),
            ("cutoff", f(cutoff)),
        ]);
        v.push(Cand::builtin("wavetable", p));
    }
    for (ratio, index) in [(1.0, 1.0), (1.0, 4.0), (2.0, 2.0)] {
        let mut p = env(attack);
        p.extend([
            ("ratio", f(ratio)),
            ("index", f(index)),
            ("index_sustain", f(0.5)),
        ]);
        v.push(Cand::builtin("fm", p));
    }
    // 弦を弾く音・物理モデルは減衰し続けるので、伸ばす役割・ゆっくり立ち上がる音には使わない
    if !sustained && ft.attack_ms <= 60.0 {
        for b in [0.3, 0.7] {
            v.push(Cand::builtin(
                "pluck",
                vec![("brightness", f(b)), ("decay", f(1.5))],
            ));
        }
        // 物理モデル候補（アコギ・ピアノ・エレキギター＋真空管アンプ・エレキベース＋SVT）
        if part.kind == PartKind::Bass {
            v.push(
                Cand::builtin("electric_string", vec![("model", e("jazz_bass"))]).with_effect(
                    "tube_amp",
                    vec![
                        ("amp_model", e("bass_svt")),
                        ("gain", f(0.32)),
                        ("room", e("dry_close")),
                    ],
                ),
            );
            v.push(Cand::builtin(
                "acoustic_string",
                vec![("model", e("upright_bass"))],
            ));
        } else {
            v.push(
                Cand::builtin("electric_string", vec![("model", e("strat_single"))]).with_effect(
                    "tube_amp",
                    vec![
                        ("amp_model", e("clean_twin")),
                        ("gain", f(0.24)),
                        ("room", e("dry_close")),
                    ],
                ),
            );
            v.push(
                Cand::builtin("electric_string", vec![("model", e("les_paul_humbucker"))])
                    .with_effect(
                        "tube_amp",
                        vec![
                            ("amp_model", e("brit_plexi")),
                            ("gain", f(0.58)),
                            ("room", e("dry_close")),
                        ],
                    ),
            );
            v.push(
                Cand::builtin("electric_string", vec![("model", e("les_paul_humbucker"))])
                    .with_effect(
                        "tube_amp",
                        vec![
                            ("amp_model", e("modern_highgain")),
                            ("gain", f(0.78)),
                            ("room", e("dry_close")),
                        ],
                    ),
            );
            v.push(Cand::builtin(
                "acoustic_string",
                vec![("model", e("grand_piano"))],
            ));
            v.push(Cand::builtin(
                "acoustic_string",
                vec![("model", e("steel_guitar"))],
            ));
        }
    }
    if part.kind == PartKind::Melody {
        v.push(Cand::builtin("acoustic_bow", vec![("model", e("violin"))]));
        v.push(Cand::builtin("acoustic_wind", vec![("model", e("flute"))]));
        v.push(Cand::builtin(
            "acoustic_wind",
            vec![("model", e("saxophone"))],
        ));
        v.push(Cand::builtin(
            "acoustic_wind",
            vec![("model", e("trumpet"))],
        ));
    }
    v
}

/// 音源ごとの、順に合わせるつまみ(1 つの軸の中から、いちばん近いものを採る)
fn axes(instrument: &str, role: Option<Role>) -> Vec<Vec<Setting>> {
    let one = |k: &'static str, v: &[f64]| -> Vec<Setting> {
        v.iter().map(|x| vec![(k, f(*x))]).collect()
    };
    let cutoff = || {
        one(
            "cutoff",
            &[
                250.0, 400.0, 650.0, 1000.0, 1600.0, 2500.0, 4000.0, 6500.0, 10_000.0,
            ],
        )
    };
    let attack = || one("attack", &[0.002, 0.02, 0.06, 0.15, 0.35, 0.8]);
    let decay = || -> Vec<Setting> {
        let pairs: &[(f64, f64)] = if role == Some(Role::Sustain) {
            &[(0.5, 0.6), (0.5, 0.75), (0.5, 0.95)]
        } else {
            &[
                (0.08, 0.0),
                (0.16, 0.0),
                (0.3, 0.0),
                (0.6, 0.0),
                (0.15, 0.3),
                (0.4, 0.4),
                (0.3, 0.7),
                (0.3, 0.95),
            ]
        };
        pairs
            .iter()
            .map(|&(d, s)| vec![("decay", f(d)), ("sustain", f(s))])
            .collect()
    };
    let release = || one("release", &[0.05, 0.15, 0.4, 0.9]);
    let unison = || -> Vec<Setting> {
        [(1, 12.0), (3, 12.0), (5, 18.0)]
            .iter()
            .map(|&(n, d)| vec![("unison", ParamValue::Int(n)), ("detune", f(d))])
            .collect()
    };
    match instrument {
        "subtractive" => vec![
            cutoff(),
            one("filter_env", &[0.0, 0.2, 0.45, 0.7]),
            attack(),
            decay(),
            release(),
            one("resonance", &[0.05, 0.15, 0.35, 0.6]),
            unison(),
            cutoff(),
        ],
        "wavetable" => vec![
            one("position", &[0.0, 0.2, 0.4, 0.6, 0.8, 1.0]),
            cutoff(),
            attack(),
            decay(),
            release(),
            unison(),
            cutoff(),
        ],
        "fm" => vec![
            one("index", &[0.3, 0.7, 1.5, 3.0, 5.0, 8.0]),
            one("index_sustain", &[0.1, 0.4, 0.8]),
            attack(),
            decay(),
            release(),
            one("index", &[0.3, 0.7, 1.5, 3.0, 5.0, 8.0]),
        ],
        "pluck" => vec![
            one("brightness", &[0.1, 0.25, 0.4, 0.55, 0.7, 0.85, 0.95]),
            one("decay", &[0.2, 0.5, 1.0, 2.0, 4.0]),
            one("pick", &[0.2, 0.6, 1.0]),
        ],
        "electric_string" => vec![
            one("tone", &[0.2, 0.45, 0.7, 0.9, 1.0]),
            vec![
                vec![("pickup", e("neck"))],
                vec![("pickup", e("middle"))],
                vec![("pickup", e("bridge"))],
            ],
            one("pick_pos", &[0.08, 0.14, 0.22, 0.30]),
            one("pick_hardness", &[0.2, 0.5, 0.85]),
            one("palm_mute", &[0.0, 0.35, 0.7]),
        ],
        "acoustic_string" => vec![
            one("pluck_pos", &[0.08, 0.16, 0.26]),
            one("hammer_hardness", &[0.25, 0.55, 0.85]),
            one("body_size", &[0.25, 0.5, 0.8]),
            one("distance_m", &[0.25, 0.6, 1.3]),
        ],
        "acoustic_bow" => vec![
            one("bow_position", &[0.15, 0.45, 0.8]),
            one("bow_pressure", &[0.3, 0.6, 0.85]),
            one("distance_m", &[0.35, 0.8, 1.5]),
        ],
        "acoustic_wind" => vec![
            one("breath", &[0.3, 0.55, 0.8]),
            one("mute", &[0.0, 0.45, 0.85]),
            one("distance_m", &[0.35, 0.8, 1.5]),
        ],
        "drum" => vec![
            one("tone", &[0.15, 0.3, 0.45, 0.6, 0.75, 0.9]),
            one("decay", &[0.6, 0.8, 1.0, 1.4]),
            one("kick_decay", &[0.5, 0.75, 1.0, 1.5, 2.2]),
            one("kick_tune", &[-4.0, -2.0, 0.0, 2.0, 4.0]),
            one("snare_snappy", &[0.3, 0.6, 0.85]),
            one("hat_decay", &[0.5, 1.0, 1.8]),
        ],
        // SoundFont は音色の番号だけで選ぶ(明るさの残りの差は EQ で)
        _ => Vec::new(),
    }
}

/// 候補を鳴らして比べる係
struct Fitter<'a> {
    target: &'a Target,
    bank: &'a glaux_engine::SampleBank,
}

impl Fitter<'_> {
    fn render(&self, c: &Cand) -> Option<Vec<f32>> {
        let p = phrase_project(std::slice::from_ref(c), &self.target.groups);
        let st = glaux_engine::export::render_project(&p, self.target.sr as f64, self.bank).ok()?;
        Some(
            st.chunks(2)
                .map(|x| (x[0] + x.get(1).copied().unwrap_or(x[0])) * 0.5)
                .collect(),
        )
    }

    fn scores(&self, cands: &[Cand]) -> Vec<f32> {
        glaux_engine::budget::par_map(cands.len(), 8, |i| match self.render(&cands[i]) {
            Some(x) => self.target.distance(&x),
            None => f32::INFINITY,
        })
    }

    /// つまみを 1 軸ずつ合わせる
    fn refine(&self, mut score: f32, mut cand: Cand, role: Option<Role>) -> (f32, Cand) {
        for axis in axes(cand.instrument(), role) {
            let tries: Vec<Cand> = axis.iter().map(|s| cand.clone().with(s)).collect();
            if let Some((s, c)) = best_of(self.scores(&tries), tries) {
                // 誤差の範囲の差では動かさない
                if s < score * 0.995 {
                    (score, cand) = (s, c);
                }
            }
        }
        (score, cand)
    }

    /// 歪み・EQ・リバーブを、はっきり近くなるときだけ足す
    fn with_effects(&self, (mut score, mut cand): (f32, Cand)) -> (f32, Cand) {
        let drums = self.target.drums;
        let mut stages: Vec<Vec<Cand>> = Vec::new();
        let has_tube_amp = cand
            .effects
            .iter()
            .any(|fx| matches!(&fx.source, PluginSource::Builtin { name } if name == "tube_amp"));
        // 既に tube_amp を持つ物理エレキ弦は distortion を二重掛けせず、アンプの gain / mic_pos / mid を詰める
        if has_tube_amp {
            for (k, vals) in [
                ("gain", &[0.20, 0.40, 0.60, 0.80, 0.92][..]),
                ("mic_pos", &[0.08, 0.35, 0.65, 0.92][..]),
                ("mid", &[0.25, 0.55, 0.80][..]),
                ("treble", &[0.30, 0.60, 0.85][..]),
            ] {
                let tries: Vec<Cand> = vals
                    .iter()
                    .map(|&v| {
                        let mut next = cand.clone();
                        if let Some(amp) = next.effects.iter_mut().find(|fx| {
                            matches!(&fx.source, PluginSource::Builtin { name } if name == "tube_amp")
                        }) {
                            amp.params.insert(k.into(), f(v));
                        }
                        next
                    })
                    .collect();
                if let Some((s, c)) = best_of(self.scores(&tries), tries) {
                    if s < score * 0.99 {
                        (score, cand) = (s, c);
                    }
                }
            }
        }
        // 歪み(内蔵の音源だけ。SoundFont・既に tube_amp を持つ物理エレキ弦は除く)
        if !drums && !cand.instrument().is_empty() && !has_tube_amp {
            stages.push(
                [(6.0, 7000.0), (12.0, 6000.0), (20.0, 5000.0)]
                    .iter()
                    .map(|&(d, t)| {
                        cand.clone().with_effect(
                            "distortion",
                            vec![
                                ("drive_db", f(d)),
                                ("tone", f(t)),
                                ("auto_gain", ParamValue::Bool(true)),
                            ],
                        )
                    })
                    .collect(),
            );
        }
        for stage in stages {
            if let Some((s, c)) = best_of(self.scores(&stage), stage) {
                if s < score * (1.0 - FX_MARGIN) {
                    (score, cand) = (s, c);
                }
            }
        }
        // EQ: 低い方・高い方の残った差を、浅い棚で埋める
        if let Some((low, high)) = self.render(&cand).map(|x| self.target.tilt(&x)) {
            let q = |v: f32| ((v.clamp(-6.0, 6.0) * 2.0).round() / 2.0) as f64;
            if low.abs() >= 2.5 || high.abs() >= 2.5 {
                let c = cand.clone().with_effect(
                    "eq",
                    vec![("low_gain_db", f(q(low))), ("high_gain_db", f(q(high)))],
                );
                if let Some(&s) = self.scores(std::slice::from_ref(&c)).first() {
                    if s < score * (1.0 - FX_MARGIN) {
                        (score, cand) = (s, c);
                    }
                }
            }
        }
        // リバーブ: 音を離した後の響きを測れたときだけ
        if drums || self.target.groups.iter().any(|g| g.tail) {
            let mixes: &[f64] = if drums { &[0.1, 0.2] } else { &[0.12, 0.25] };
            let tries: Vec<Cand> = mixes
                .iter()
                .map(|&m| {
                    cand.clone()
                        .with_effect("reverb", vec![("mix", f(m)), ("size", f(0.5))])
                })
                .collect();
            if let Some((s, c)) = best_of(self.scores(&tries), tries) {
                if s < score * (1.0 - FX_MARGIN) {
                    (score, cand) = (s, c);
                }
            }
        }
        (score, cand)
    }

    /// 音色を替えても音量が変わらないよう、既定の音色で鳴らしたときと同じ大きさにする
    fn level_like(&self, cand: Cand, base: &Cand) -> Cand {
        let db = |c: &Cand| -> Option<f64> {
            let x = self.render(c)?;
            let e = x.iter().map(|v| v * v).sum::<f32>();
            // 余韻の長さで変わらないよう、鳴らしている長さで割る(両方に共通なので省く)
            (e > 0.0).then(|| 10.0 * (e as f64).log10())
        };
        let (Some(a), Some(b)) = (db(base), db(&cand)) else {
            return cand;
        };
        let name = match &cand.device.source {
            PluginSource::Sf2 { .. } => "sf2",
            _ => cand.instrument(),
        };
        let specs = glaux_dsp::instrument_params(name).unwrap_or(&[]);
        let Some(glaux_core::ParamRange::Float {
            min, max, default, ..
        }) = specs.iter().find(|s| s.name == "gain_db").map(|s| &s.range)
        else {
            return cand;
        };
        let now = match cand.device.params.get("gain_db") {
            Some(ParamValue::Float(v)) => *v,
            _ => *default,
        };
        let gain = ((now + a - b).clamp(*min, *max) * 10.0).round() / 10.0;
        cand.with(&vec![("gain_db", f(gain))])
    }
}

fn best_of(scores: Vec<f32>, cands: Vec<Cand>) -> Option<(f32, Cand)> {
    scores
        .into_iter()
        .zip(cands)
        .min_by(|a, b| a.0.total_cmp(&b.0))
}

// ---- 比べるフレーズ -------------------------------------------------------------

/// 音色を測る音符のまとまり(同時に鳴り始める音)
#[derive(Clone, Debug)]
struct Group {
    /// 参考曲の中の時刻(秒)
    start: f64,
    /// 鳴らす長さ(秒)
    hold: f64,
    /// 離した後の響きも測れるか(すぐ次の音が来ない)
    tail: bool,
    /// (高さ, 強さ)
    notes: Vec<(u8, u8)>,
    /// 測る間に鳴っている、ほかのパートの音の高さ
    others: Vec<u8>,
}

/// フレーズの頭の余白(窓が頭からはみ出さないように)
const LEAD: f64 = 0.15;
/// 離した後に測る長さ + 次のまとまりまでのすき間
const GAP: f64 = 0.8;

/// まとまりをフレーズに並べたときの、頭からの秒
fn phrase_starts(groups: &[Group]) -> Vec<f64> {
    let mut t = LEAD;
    groups
        .iter()
        .map(|g| {
            let s = t;
            t += g.hold + GAP;
            s
        })
        .collect()
}

/// 候補ごとに 1 トラックの、まとまりを順に鳴らす曲(120 BPM。1 秒 = 1920 tick)
fn phrase_project(cands: &[Cand], groups: &[Group]) -> glaux_core::Project {
    use glaux_core::{Clip, ClipContent, ClipId, Note, NoteId, Tick, Track, TrackId, TrackKind};
    let mut p = glaux_core::Project::new("");
    let tick = |t: f64| (t * 2.0 * glaux_core::time::PPQ as f64).round() as u64;
    let starts = phrase_starts(groups);
    let mut notes = Vec::new();
    for (i, (g, s)) in groups.iter().zip(&starts).enumerate() {
        for (k, &(pitch, vel)) in g.notes.iter().enumerate() {
            // 音の揺らぎの種は音符の ID から作るので、決まった ID にする(同じ音色は何度測っても同じ音)
            let Ok(id) = NoteId::parse(&format!("nt_timbre{i}x{k}")) else {
                continue;
            };
            notes.push(Note {
                locked: false,
                id,
                pos: Tick(tick(*s)),
                dur: Tick(tick(g.hold).max(1)),
                pitch,
                vel: vel.clamp(1, 127),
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
    let end = tick(starts.last().map_or(1.0, |s| s + 4.0));
    for c in cands {
        let mut t = Track::new(TrackId::new(), "t", TrackKind::Midi);
        t.device = Some(c.device.clone());
        t.effects = c.effects.clone();
        // クリップ防止に掛からないように下げておく
        t.volume_db = -12.0;
        let mut clip = Clip::new_midi(ClipId::new(), "t", Tick(0), Tick(end));
        if let ClipContent::Midi { notes: n, .. } = &mut clip.content {
            *n = notes.clone();
        }
        t.clips.push(clip);
        p.tracks.push(t);
    }
    p
}

// ---- 測り方 -------------------------------------------------------------------

/// 帯域の数(40Hz から 1/2 オクターブずつ、約 17kHz まで)
const N_BANDS: usize = 18;
/// 音の底(いちばん大きい時刻からの dB)
const FLOOR_DB: f32 = -50.0;
/// 1 つの所の差の上限(dB。混ざった音の影響を抑える)
const CAP_DB: f32 = 24.0;

fn band_of(hz: f64) -> Option<usize> {
    if hz < 40.0 {
        return None;
    }
    let b = ((hz / 40.0).log2() * 2.0) as usize;
    (b < N_BANDS).then_some(b)
}

fn band_hz(b: usize) -> f32 {
    40.0 * 2f32.powf((b as f32 + 0.5) / 2.0)
}

/// 1 つの時刻の、帯域ごとの大きさと、見分けられる下限(ほかの音の大きさ)。パワー
#[derive(Clone, Copy, Debug, Default)]
struct Frame {
    e: [f32; N_BANDS],
    limit: [f32; N_BANDS],
    /// このパートの成分がありうる帯域
    used: [bool; N_BANDS],
    /// ほかのパートの音符の倍音と重なる所の大きさ(このパートの音は、これより小さいとしか分からない)
    shared: [f32; N_BANDS],
    shared_used: [bool; N_BANDS],
}

/// ほかのパートの音符の倍音が目立つとみなす数(これより上は弱いので重なりを見ない)
const OTHER_HARMONICS: usize = 30;
/// 測る倍音の数
const MAX_HARMONIC: usize = 20;
/// 倍音の間の成分の何倍までを、ほかの音・雑音とみなすか(パワー)
const NOISE_OVER: f32 = 2.0;

impl Frame {
    fn total(&self) -> f32 {
        self.e.iter().sum()
    }
}

/// 音程のある音を測る時刻(鳴り始めから・離してから。秒)
const PITCHED_TIMES: [f64; 9] = [0.01, 0.04, 0.08, 0.14, 0.22, 0.35, 0.55, 0.8, 1.1];
const TAIL_TIMES: [f64; 3] = [0.08, 0.2, 0.4];
/// ドラムを測る時刻(打ってから)
const DRUM_TIMES: [f64; 8] = [0.01, 0.025, 0.05, 0.08, 0.12, 0.18, 0.27, 0.4];
/// いちばん長く鳴らす長さ(秒)
const MAX_HOLD: f64 = 1.2;

/// FFT で帯域を測る道具
struct Meter {
    sr: f32,
    /// 音の高さのずれ(半音)
    detune: f64,
    drums: bool,
    planner: std::sync::Mutex<FftPlanner<f32>>,
}

impl Meter {
    /// 時刻 `t` を中心にした窓のパワーのスペクトル
    fn spectrum(&self, x: &[f32], t: f64, n: usize) -> Vec<f32> {
        let fft = self
            .planner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .plan_fft_forward(n);
        let from = (t * self.sr as f64).round() as i64 - n as i64 / 2;
        let mut buf: Vec<Complex<f32>> = (0..n)
            .map(|i| {
                let v = usize::try_from(from + i as i64)
                    .ok()
                    .and_then(|k| x.get(k))
                    .copied()
                    .unwrap_or(0.0);
                let w = 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / n as f32).cos();
                Complex::new(v * w, 0.0)
            })
            .collect();
        fft.process(&mut buf);
        // 窓の長さによらない大きさにする(正弦波の振幅の 2 乗)
        let k = (4.0 / n as f32).powi(2);
        buf[..n / 2 + 1].iter().map(|c| c.norm_sqr() * k).collect()
    }

    /// まとまり 1 つを測る(`at` は音の中の鳴り始めの時刻)
    fn measure(&self, x: &[f32], at: f64, g: &Group) -> Vec<Frame> {
        if self.drums {
            return self.measure_drums(x, at, g);
        }
        let lowest = g.notes.iter().map(|n| n.0).min().unwrap_or(60);
        // 低い音は倍音の間が狭いので、窓を長くする
        let secs = if lowest < 45 { 0.17 } else { 0.085 };
        let n = ((self.sr * secs) as usize).next_power_of_two();
        let mut times: Vec<f64> = PITCHED_TIMES
            .iter()
            .copied()
            .filter(|t| *t <= (g.hold - 0.02).max(0.04))
            .collect();
        if g.tail {
            times.extend(TAIL_TIMES.iter().map(|t| g.hold + t));
        }
        times
            .into_iter()
            .map(|t| self.comb(&self.spectrum(x, at + t, n), n, g))
            .collect()
    }

    /// 音符の倍音の位置の成分だけを、倍音の間の成分を引いて測る
    fn comb(&self, spec: &[f32], n: usize, g: &Group) -> Frame {
        let bin = self.sr as f64 / n as f64;
        let mut out = Frame::default();
        let last = spec.len() - 1;
        // `hz` ± `w` の中のいちばん大きい成分
        let peak_in = |hz: f64, w: f64| -> f32 {
            let (lo, hi) = ((hz - w) / bin, (hz + w) / bin);
            let (lo, hi) = (lo.ceil().max(1.0) as usize, hi.max(1.0) as usize);
            spec[lo.min(last)..=hi.max(lo).min(last)]
                .iter()
                .cloned()
                .fold(0.0f32, f32::max)
        };
        let mut seen: Vec<f64> = Vec::new();
        let others = self.other_partials(g);
        for &(p, _) in &g.notes {
            let f0 = 440.0 * 2f64.powf((p as f64 - 69.0 + self.detune) / 12.0);
            for h in 1..=MAX_HARMONIC {
                let hz = f0 * h as f64;
                if hz > (self.sr as f64 * 0.45).min(14_000.0) {
                    break;
                }
                // ほかの音符の倍音と重なる所は 1 回だけ数える
                if seen.iter().any(|s| (s - hz).abs() < bin * 2.0) {
                    continue;
                }
                seen.push(hz);
                let Some(b) = band_of(hz) else { continue };
                // 上の倍音ほど揺れの幅が広がるが、隣の倍音との間には掛からないように
                let w = (hz * 0.012).min(f0 * 0.15).max(bin);
                let peak = peak_in(hz, w);
                if others.iter().any(|o| (o - hz).abs() < w + bin) {
                    out.shared_used[b] = true;
                    out.shared[b] += peak;
                    continue;
                }
                // 倍音の間を、同じ幅で同じように測る(雑音なら両方同じ大きさになる)
                let between = peak_in(hz - f0 * 0.5, w).min(peak_in(hz + f0 * 0.5, w));
                out.used[b] = true;
                out.e[b] += (peak - NOISE_OVER * between).max(0.0);
                out.limit[b] += NOISE_OVER * between;
            }
        }
        out
    }

    /// まとまりが鳴っている間の、ほかのパートの音符の倍音の位置(Hz)
    fn other_partials(&self, g: &Group) -> Vec<f64> {
        g.others
            .iter()
            .flat_map(|&p| {
                let f0 = 440.0 * 2f64.powf((p as f64 - 69.0 + self.detune) / 12.0);
                (1..=OTHER_HARMONICS).map(move |h| f0 * h as f64)
            })
            .collect()
    }

    /// 打つ直前の音を引いて、帯域ごとの大きさを測る
    fn measure_drums(&self, x: &[f32], at: f64, g: &Group) -> Vec<Frame> {
        let n = ((self.sr * 0.021) as usize).next_power_of_two();
        let bin = self.sr as f64 / n as f64;
        // 同時に鳴り始めたほかのパートの倍音がある所
        let others = self.other_partials(g);
        let taken: Vec<bool> = (0..=n / 2)
            .map(|k| {
                let hz = k as f64 * bin;
                others.iter().any(|o| (o - hz).abs() < bin * 1.5)
            })
            .collect();
        // (打楽器だけの所, ほかのパートと重なる所)
        let bands = |t: f64| -> [[f32; N_BANDS]; 2] {
            let mut e = [[0.0f32; N_BANDS]; 2];
            for (k, v) in self.spectrum(x, t, n).iter().enumerate() {
                if let Some(b) = band_of(k as f64 * bin) {
                    e[taken[k] as usize][b] += v;
                }
            }
            e
        };
        let mut used = [[false; N_BANDS]; 2];
        for (k, t) in taken.iter().enumerate().skip(1) {
            if let Some(b) = band_of(k as f64 * bin) {
                used[*t as usize][b] = true;
            }
        }
        let (a, b) = (bands(at - 0.045)[0], bands(at - 0.03)[0]);
        let before: [f32; N_BANDS] = std::array::from_fn(|i| (a[i] + b[i]) * 0.5);
        DRUM_TIMES
            .iter()
            .filter(|t| **t <= g.hold)
            .map(|t| {
                let [now, shared] = bands(at + t);
                Frame {
                    e: std::array::from_fn(|i| (now[i] - 1.5 * before[i]).max(0.0)),
                    limit: std::array::from_fn(|i| 1.5 * before[i]),
                    // ビンより狭い低い帯域は測れない
                    used: used[0],
                    shared,
                    shared_used: used[1],
                }
            })
            .collect()
    }
}

/// 参考曲の中のパートの音(比べる相手)
struct Target {
    sr: f32,
    drums: bool,
    groups: Vec<Group>,
    frames: Vec<Vec<Frame>>,
    meter: Meter,
    /// 同じ測り方で候補を測るための道具(候補は A = 440Hz ちょうどで鳴る)
    plain: Meter,
}

/// 音色を測るまとまりの数
const MAX_GROUPS: usize = 6;
const MAX_DRUM_GROUPS: usize = 10;

impl Target {
    /// 起こした音符から、曲の中ではっきり聞こえるまとまりを選んで測る。足りなければ None
    fn new(
        notes: &[RawNote],
        others: &[RawNote],
        audio: &[f32],
        sr: f32,
        tuning_cents: f64,
        drums: bool,
    ) -> Option<Target> {
        let meter = |detune: f64| Meter {
            sr,
            detune,
            drums,
            planner: std::sync::Mutex::new(FftPlanner::new()),
        };
        let mut t = Target {
            sr,
            drums,
            groups: Vec::new(),
            frames: Vec::new(),
            meter: meter(tuning_cents / 100.0),
            plain: meter(0.0),
        };
        let mut all = group_notes(notes, drums);
        for g in &mut all {
            g.others = sounding(others, g, drums);
        }
        t.groups = if drums {
            pick_drums(all)
        } else {
            t.pick_pitched(all, audio)
        };
        if t.groups.len() < 2 {
            return None;
        }
        t.frames = t
            .groups
            .iter()
            .map(|g| t.meter.measure(audio, g.start, g))
            .collect();
        t.frames
            .iter()
            .any(|v| v.iter().any(|f| f.total() > 1e-10))
            .then_some(t)
    }

    /// 起こした高さの音が実際に鳴っている(基音か 2 倍音が周りより 6dB 以上大きい)まとまりから、
    /// 周りに埋もれていないものを、高さが偏らないように選ぶ
    fn pick_pitched(&self, all: Vec<Group>, audio: &[f32]) -> Vec<Group> {
        // 曲全体から、多すぎない数を等間隔に
        let step = all.len().div_ceil(120).max(1);
        let mut scored: Vec<(f32, Group)> = all
            .into_iter()
            .step_by(step)
            .filter_map(|mut g| {
                let at = g.start + (g.hold * 0.5).min(0.12);
                let n = ((self.sr * 0.17) as usize).next_power_of_two();
                let spec = self.meter.spectrum(audio, at, n);
                let single = |p: (u8, u8)| Group {
                    notes: vec![p],
                    ..g.clone()
                };
                let bin = self.sr as f64 / n as f64;
                let heard = |p: (u8, u8)| -> bool {
                    let f0 = 440.0 * 2f64.powf((p.0 as f64 - 69.0 + self.meter.detune) / 12.0);
                    (1..=2).any(|h| {
                        let hz = f0 * h as f64;
                        let k = (hz / bin).round() as usize;
                        let around = |d: f64| -> f32 {
                            // 低い音は半音の間が窓の分解能より狭いので、少なくとも 3 目盛り離す
                            let gap = (hz * (2f64.powf(d.abs() / 12.0) - 1.0)).max(3.0 * bin);
                            let k = ((hz + gap * d.signum()) / bin).round() as usize;
                            spec.get(k).copied().unwrap_or(0.0)
                        };
                        let peak = (k.saturating_sub(1)..=k + 1)
                            .filter_map(|k| spec.get(k))
                            .cloned()
                            .fold(0.0f32, f32::max);
                        // 半音の間の成分と比べる
                        peak > 1e-9 && peak > 4.0 * around(-0.5).min(around(0.5))
                    })
                };
                let keep: Vec<(u8, u8)> = g.notes.iter().copied().filter(|n| heard(*n)).collect();
                if keep.is_empty() {
                    return None;
                }
                let fr = self.meter.comb(&spec, n, &single(keep[0]));
                // ほかのパートと重なる所が少ない(このパートだけの倍音が見えている)ほどよい
                let hidden: f32 = fr.limit.iter().chain(&fr.shared).sum();
                let snr = fr.total() / (hidden + 1e-12);
                g.notes = keep;
                (fr.total() > 1e-10).then_some((snr, g))
            })
            .collect();
        // 埋もれていない上位半分(少なくとも 12)
        scored.sort_by(|a, b| b.0.total_cmp(&a.0));
        let half = (scored.len() / 2).max(12).min(scored.len());
        scored.truncate(half);
        let mut v: Vec<Group> = scored.into_iter().map(|x| x.1).collect();
        v.sort_by(|a, b| (a.notes[0].0, a.start.to_bits()).cmp(&(b.notes[0].0, b.start.to_bits())));
        spread(v, MAX_GROUPS)
    }

    /// 候補で鳴らしたフレーズとの差(dB 相当。小さいほど近い)
    fn distance(&self, phrase: &[f32]) -> f32 {
        let starts = phrase_starts(&self.groups);
        let mut sum = 0.0;
        for ((g, r), s) in self.groups.iter().zip(&self.frames).zip(&starts) {
            let c = self.plain.measure(phrase, *s, g);
            sum += frames_distance(r, &c);
        }
        sum / self.groups.len() as f32
    }

    /// 候補の音に足りない大きさ(dB): 低い方(200Hz より下)と高い方(5kHz より上)。中ほどを 0 にそろえる
    fn tilt(&self, phrase: &[f32]) -> (f32, f32) {
        let starts = phrase_starts(&self.groups);
        let mut diff: [Vec<f32>; 3] = Default::default();
        for ((g, r), s) in self.groups.iter().zip(&self.frames).zip(&starts) {
            let c = self.plain.measure(phrase, *s, g);
            for cell in cells(r, &c).iter().filter(|c| !c.masked && c.r > -40.0) {
                let hz = band_hz(cell.band);
                let k = if hz < 200.0 {
                    0
                } else if hz < 5000.0 {
                    1
                } else {
                    2
                };
                diff[k].push(cell.r - cell.c);
            }
        }
        let [low, mid, high] = diff;
        let (l, m, h) = (median(low), median(mid), median(high));
        let m = m.unwrap_or(0.0);
        (l.map_or(0.0, |v| v - m), h.map_or(0.0, |v| v - m))
    }

    fn features(&self) -> Features {
        let mut bands = [0.0f32; N_BANDS];
        let mut limit = 0.0f32;
        let mut attacks = Vec::new();
        let times: &[f64] = if self.drums {
            &DRUM_TIMES
        } else {
            &PITCHED_TIMES
        };
        for fr in &self.frames {
            let top = fr.iter().map(Frame::total).fold(0.0f32, f32::max);
            if top <= 0.0 {
                continue;
            }
            for x in fr {
                for (b, e) in bands.iter_mut().zip(&x.e) {
                    *b += e / top;
                }
                limit += x.limit.iter().sum::<f32>() / top;
            }
            // 最大から 3dB 以内になった最初の時刻
            if let Some(i) = fr.iter().position(|x| x.total() >= top * 0.5) {
                attacks.push(times.get(i).copied().unwrap_or(0.0) as f32 * 1000.0);
            }
        }
        let total: f32 = bands.iter().sum::<f32>().max(1e-12);
        let amp: f32 = bands.iter().map(|b| b.sqrt()).sum::<f32>().max(1e-9);
        let centroid = bands
            .iter()
            .enumerate()
            .map(|(b, e)| band_hz(b) * e.sqrt())
            .sum::<f32>()
            / amp;
        let on: Vec<f32> = bands.iter().copied().filter(|b| *b > 0.0).collect();
        let geo = (on.iter().map(|b| b.ln()).sum::<f32>() / on.len().max(1) as f32).exp();
        let mut pitches: Vec<u8> = self
            .groups
            .iter()
            .flat_map(|g| g.notes.iter().map(|n| n.0))
            .collect();
        pitches.sort_unstable();
        let r1 = |v: f32| (v * 10.0).round() / 10.0;
        let r2 = |v: f32| (v * 100.0).round() / 100.0;
        Features {
            centroid_hz: centroid.round(),
            flatness: r2(geo / (total / on.len().max(1) as f32)),
            attack_ms: r1(median(attacks).unwrap_or(0.0)),
            low_ratio: r2(bands
                .iter()
                .enumerate()
                .filter(|(b, _)| band_hz(*b) < 200.0)
                .map(|x| x.1)
                .sum::<f32>()
                / total),
            clarity: r2(total / (total + limit)),
            pitch: (!self.drums)
                .then(|| pitches.get(pitches.len() / 2).copied())
                .flatten(),
        }
    }
}

/// 音符を、同時に鳴り始めるまとまりに分ける
fn group_notes(notes: &[RawNote], drums: bool) -> Vec<Group> {
    let mut v: Vec<RawNote> = notes.to_vec();
    v.sort_by(|a, b| a.start.total_cmp(&b.start));
    let mut out: Vec<Group> = Vec::new();
    let mut ends: Vec<f64> = Vec::new();
    for n in v {
        match (out.last_mut(), ends.last_mut()) {
            (Some(g), Some(end)) if n.start - g.start <= 0.03 => {
                if !g.notes.iter().any(|x| x.0 == n.pitch) && g.notes.len() < 6 {
                    g.notes.push((n.pitch, n.vel));
                }
                *end = end.min(n.end);
            }
            _ => {
                out.push(Group {
                    start: n.start,
                    hold: 0.0,
                    tail: false,
                    notes: vec![(n.pitch, n.vel)],
                    others: Vec::new(),
                });
                ends.push(n.end);
            }
        }
    }
    let starts: Vec<f64> = out.iter().map(|g| g.start).collect();
    for (i, g) in out.iter_mut().enumerate() {
        g.notes.sort_unstable();
        let next = starts.get(i + 1).copied().unwrap_or(f64::INFINITY);
        if drums {
            // 次の音の手前まで(ドラムは音符の長さで止まらない)
            g.hold = (next - g.start - 0.02).min(0.45);
        } else {
            let end = ends[i];
            g.hold = (end.min(next) - g.start).min(MAX_HOLD);
            // 途中で切って鳴らすときは、離した後を比べられない
            g.tail = end - g.start <= MAX_HOLD && next > end + 0.45;
        }
    }
    out.retain(|g| g.hold >= if drums { 0.05 } else { 0.07 });
    out
}

/// まとまりを測る間に鳴っているほかのパートの音の高さ。ドラムは直前の音を引くので、同時に鳴り始めた音だけ
fn sounding(others: &[RawNote], g: &Group, drums: bool) -> Vec<u8> {
    let end = g.start + g.hold + if g.tail { 0.45 } else { 0.0 };
    let mut v: Vec<u8> = others
        .iter()
        .filter(|n| {
            if drums {
                n.start > g.start - 0.05 && n.start < end
            } else {
                // 離した後の余韻も少し見込む
                n.start < end && n.end + 0.1 > g.start
            }
        })
        .map(|n| n.pitch)
        .collect();
    v.sort_unstable();
    v.dedup();
    v
}

/// ドラム: 打った音の組み合わせ(キックだけ・キックとハイハット…)ごとに、よく出るものから順に選ぶ。
/// 同じ組み合わせの中では、次の音まで長く空いているもの
fn pick_drums(all: Vec<Group>) -> Vec<Group> {
    use std::collections::BTreeMap;
    let mut sets: BTreeMap<Vec<u8>, Vec<Group>> = BTreeMap::new();
    for g in all {
        sets.entry(g.notes.iter().map(|n| n.0).collect())
            .or_default()
            .push(g);
    }
    let mut lists: Vec<Vec<Group>> = sets.into_values().collect();
    lists.sort_by_key(|l| std::cmp::Reverse(l.len()));
    lists.truncate(5);
    for l in lists.iter_mut() {
        // ほかのパートが一緒に鳴り始めない打点を先に
        l.sort_by(|a, b| (a.others.len().cmp(&b.others.len())).then(b.hold.total_cmp(&a.hold)));
        let half = l.len().div_ceil(2);
        l.truncate(half);
        l.sort_by(|a, b| a.start.total_cmp(&b.start));
    }
    let per = (MAX_DRUM_GROUPS / lists.len().max(1)).max(2);
    let mut out: Vec<Group> = lists.into_iter().flat_map(|l| spread(l, per)).collect();
    out.truncate(MAX_DRUM_GROUPS);
    out
}

/// 並びから `n` 個を等間隔に選ぶ
fn spread<T>(v: Vec<T>, n: usize) -> Vec<T> {
    let len = v.len();
    if len <= n || n == 0 {
        return v;
    }
    let want: Vec<usize> = (0..n).map(|i| (2 * i + 1) * len / (2 * n)).collect();
    v.into_iter()
        .enumerate()
        .filter(|(i, _)| want.contains(i))
        .map(|x| x.1)
        .collect()
}

fn median(mut v: Vec<f32>) -> Option<f32> {
    if v.is_empty() {
        return None;
    }
    v.sort_by(f32::total_cmp);
    Some(v[v.len() / 2])
}

/// 時刻と帯域の 1 か所の大きさ(dB。それぞれのいちばん大きい時刻から)
struct Cell {
    band: usize,
    r: f32,
    c: f32,
    /// 参考曲の側が、ほかの音に隠れている(r は「これより小さい」の上限)
    masked: bool,
}

fn cells(r: &[Frame], c: &[Frame]) -> Vec<Cell> {
    let top = |v: &[Frame]| v.iter().map(Frame::total).fold(0.0f32, f32::max).max(1e-12);
    let (rt, ct) = (top(r), top(c));
    let db = |v: f32| (10.0 * v.max(1e-12).log10()).max(FLOOR_DB);
    let mut out = Vec::new();
    for (a, b) in r.iter().zip(c) {
        for k in (0..N_BANDS).filter(|&k| a.used[k]) {
            let masked = a.e[k] < a.limit[k];
            // 隠れている所は、見えている分と隠している音の両方までありうる
            let rv = if masked { a.e[k] + a.limit[k] } else { a.e[k] };
            out.push(Cell {
                band: k,
                r: db(rv / rt),
                c: db(b.e[k] / ct),
                masked,
            });
        }
        for k in (0..N_BANDS).filter(|&k| a.shared_used[k]) {
            out.push(Cell {
                band: k,
                r: db(a.shared[k] / rt),
                c: db(b.shared[k] / ct),
                masked: true,
            });
        }
    }
    out
}

/// まとまり 1 つの差。帯域ごとの大きさの差(大きさのずれは中央値で合わせる)と、全体の大きさの動きの差
fn frames_distance(r: &[Frame], c: &[Frame]) -> f32 {
    let cells = cells(r, c);
    let shift = median(
        cells
            .iter()
            .filter(|x| !x.masked && x.r > -30.0 && x.c > FLOOR_DB)
            .map(|x| x.c - x.r)
            .collect(),
    )
    .unwrap_or(0.0)
    .clamp(-12.0, 12.0);
    let (mut sum, mut weight) = (0.0f32, 0.0f32);
    for x in &cells {
        let d = x.c - shift - x.r;
        let d = if x.masked { d.max(0.0) } else { d.abs() };
        // 聞こえる所ほど重く
        let w = ((x.r.max(x.c) - FLOOR_DB) / -FLOOR_DB).clamp(0.05, 1.0);
        sum += w * d.min(CAP_DB);
        weight += w;
    }
    let spectral = sum / weight.max(1e-6);
    let env = |v: &[Frame]| -> Vec<f32> {
        let top = v.iter().map(Frame::total).fold(0.0f32, f32::max).max(1e-12);
        v.iter()
            .map(|x| (10.0 * (x.total() / top).max(1e-12).log10()).max(FLOOR_DB))
            .collect()
    };
    let (a, b) = (env(r), env(c));
    let envelope = a
        .iter()
        .zip(&b)
        .map(|(x, y)| (x - y).abs().min(CAP_DB))
        .sum::<f32>()
        / a.len().max(1) as f32;
    spectral + 0.5 * envelope
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recon::PartRequest;

    const SR: f32 = 44_100.0;

    fn part(kind: PartKind, program: Option<u16>) -> PartRequest {
        PartRequest {
            spec: PartSpec {
                name: "p".into(),
                kind,
                program,
                role: None,
            },
            source: None,
            from_chords: false,
        }
    }

    /// `beat` 秒ごとに `pitches` を順に、`hold` 秒ずつ鳴らす 12 秒の並び
    fn line(pitches: &[u8], beat: f64, hold: f64) -> Vec<RawNote> {
        (0..(12.0 / beat) as usize)
            .map(|i| RawNote {
                start: i as f64 * beat,
                end: i as f64 * beat + hold,
                pitch: pitches[i % pitches.len()],
                vel: 100,
            })
            .collect()
    }

    /// `c` で並びを鳴らした音
    fn play(c: Cand, notes: &[RawNote]) -> Vec<f32> {
        let mut s = Sound::fixed(c.device);
        s.effects = c.effects;
        let dir = glaux_engine::sf2::default_dir();
        render_windows(&s, notes, &[0.0, WINDOW], SR, &dir).expect("鳴らせる")
    }

    fn cand(s: &Sound) -> Cand {
        Cand {
            device: s.device.clone(),
            effects: s.effects.clone(),
        }
    }

    /// 鳴らした音 `x` から決めた音色
    fn assign(p: &PartRequest, notes: &[RawNote], x: &[f32], sf: Option<&str>, el: bool) -> Sound {
        let opts = TimbreOptions {
            auto: true,
            electronic: el,
        };
        let c = candidates(&p.spec, notes, &[], x, SR, 0.0, sf, &opts);
        settle(
            vec![Some(c)],
            std::slice::from_ref(p),
            &[notes.to_vec()],
            x,
            SR,
        )
        .remove(0)
        .expect("音色")
    }

    /// 明るさの中心(Hz)
    fn brightness(x: &[f32]) -> f32 {
        crate::sound::describe(&crate::sound::LoadedSound {
            frames: x.to_vec(),
            sample_rate: SR,
            label: String::new(),
        })
        .spectrum
        .centroid_hz
    }

    /// 明るく鋭い電子音・暗く柔らかいパッド・弦を弾く音に、それぞれ別の、決まった音色より近い音色が付く
    #[test]
    fn different_sounds_get_different_and_closer_timbres() {
        let p = part(PartKind::Poly, Some(0));
        let base = fixed_device(&p.spec, None);
        let bright = Cand::builtin(
            "subtractive",
            vec![
                ("waveform", e("saw")),
                ("cutoff", f(9000.0)),
                ("filter_env", f(0.0)),
                ("attack", f(0.002)),
                ("decay", f(0.3)),
                ("sustain", f(0.7)),
                ("release", f(0.05)),
            ],
        );
        let dark = Cand::builtin(
            "subtractive",
            vec![
                ("waveform", e("triangle")),
                ("cutoff", f(500.0)),
                ("filter_env", f(0.0)),
                ("attack", f(0.3)),
                ("sustain", f(0.95)),
                ("release", f(0.4)),
            ],
        );
        let plucked = Cand::builtin("pluck", vec![("brightness", f(0.4)), ("decay", f(0.6))]);
        let pitches = [57, 62, 60, 67, 64, 55];
        let mut found = Vec::new();
        for (name, truth, hold) in [
            ("明るい", bright, 0.45),
            ("暗い", dark, 0.9),
            ("弦", plucked, 0.45),
        ] {
            let notes = line(&pitches, hold + 0.1, hold);
            let x = play(truth, &notes);
            let got = assign(&p, &notes, &x, None, true);
            let want = Shape::new(&x, SR);
            let near = want.distance(&Shape::new(&play(cand(&got), &notes), SR));
            let fixed = want.distance(&Shape::new(&play(Cand::new(base.clone()), &notes), SR));
            // 弦は決まった音色(pluck)がもう近いので、悪くならないことだけ
            if name == "弦" {
                assert!(near <= fixed + 1e-3, "{name}: {fixed} → {near}");
                assert!(got.features.as_ref().is_some_and(|f| f.attack_ms < 60.0));
            } else {
                assert!(got.matched, "{name}");
                assert!(near < fixed * 0.7, "{name}: {fixed} → {near}");
            }
            let octaves = (brightness(&play(cand(&got), &notes)) / brightness(&x)).log2();
            assert!(
                octaves.abs() < 0.6,
                "{name}: 明るさの差 {octaves} オクターブ"
            );
            found.push((got.label(), got.features.expect("特徴").centroid_hz));
        }
        assert_ne!(found[0].0, found[1].0);
        assert_ne!(found[1].0, found[2].0);
        assert!(found[0].1 > found[1].1 * 2.0, "明るさの測り: {found:?}");
    }

    #[test]
    fn drum_kits_are_told_apart() {
        let p = part(PartKind::Drums, None);
        // キック・ハイハット・スネア・ハイハット
        let notes = line(&[36, 42, 38, 42], 0.3, 0.1);
        for kit in ["808", "industrial"] {
            let x = play(Cand::builtin("drum", vec![("kit", e(kit))]), &notes);
            let got = assign(&p, &notes, &x, None, true);
            assert_eq!(
                got.device.params.get("kit"),
                Some(&e(kit)),
                "{}",
                got.label()
            );
        }
    }

    /// GM の SoundFont があるときは、同じ種類の楽器の音色から選ぶ(無い環境では確かめない)
    #[test]
    fn gm_programs_are_told_apart() {
        let Some(sf) = gm_soundfont() else {
            return;
        };
        let p = part(PartKind::Melody, Some(53));
        let notes = line(&[69, 72, 76, 74, 67, 71], 0.5, 0.42);
        for program in [56, 73] {
            let x = play(Cand::new(gm_device(&sf, PartKind::Melody, program)), &notes);
            let got = assign(&p, &notes, &x, Some(&sf), false);
            assert!(
                matches!(&got.device.source, PluginSource::Sf2 { preset, .. } if *preset == program),
                "{program} → {}",
                got.label()
            );
        }
    }

    #[test]
    fn off_or_no_evidence_keeps_the_fixed_sound() {
        let p = part(PartKind::Bass, Some(38));
        let notes = line(&[40, 45], 0.5, 0.4);
        let x = vec![0.0f32; (12.0 * SR) as usize];
        // 音が無い(測れない)
        let got = assign(&p, &notes, &x, None, false);
        assert!(!got.matched && got.effects.is_empty());
        assert_eq!(got.device, fixed_device(&p.spec, None));
        // 切っているときは、電子音楽でも今までの決まった音色(GM があれば GM)
        let opts = TimbreOptions {
            auto: false,
            electronic: true,
        };
        let c = candidates(&p.spec, &notes, &[], &x, SR, 0.0, Some("gm.sf2"), &opts);
        assert!(c.near.is_empty() && !c.base.matched);
        assert_eq!(c.base.device, gm_device("gm.sf2", PartKind::Bass, 38));
        // SoundFont が無ければ内蔵の音源
        assert_eq!(fixed_device(&p.spec, None), Device::builtin("subtractive"));
    }

    #[test]
    fn electronic_mode_follows_the_parts() {
        let mut parts = vec![part(PartKind::Bass, None)];
        let t = TimbreOptions::resolve(None, None, &parts);
        assert_eq!((t.auto, t.electronic), (true, false));
        parts[0].spec.role = Some(Role::Line);
        assert!(TimbreOptions::resolve(None, None, &parts).electronic);
        assert!(!TimbreOptions::resolve(None, Some(false), &parts).electronic);
        assert!(!TimbreOptions::resolve(Some(false), None, &parts).auto);
    }

    /// 重ねた音が曲から遠ざかる候補は採らず、近づく候補は採る
    #[test]
    fn a_candidate_is_kept_only_when_the_whole_song_gets_closer() {
        let p = part(PartKind::Poly, None);
        let notes = line(&[57, 60, 64], 0.5, 0.4);
        let saw = |cutoff: f64| {
            Cand::builtin(
                "subtractive",
                vec![("waveform", e("saw")), ("cutoff", f(cutoff))],
            )
        };
        let sound = |c: Cand, matched: bool| {
            let mut s = Sound::fixed(c.device);
            s.matched = matched;
            s
        };
        let decide = |truth: f64| -> Sound {
            let c = Choices {
                base: sound(saw(600.0), false),
                near: vec![sound(saw(9000.0), true)],
            };
            let x = play(saw(truth), &notes);
            settle(
                vec![Some(c)],
                std::slice::from_ref(&p),
                std::slice::from_ref(&notes),
                &x,
                SR,
            )
            .remove(0)
            .expect("音色")
        };
        assert!(!decide(600.0).matched);
        assert!(decide(9000.0).matched);
    }

    /// ほかのパートの倍音と重なる所は、このパートの音に数えない
    #[test]
    fn partials_shared_with_other_parts_are_not_counted() {
        let notes = line(&[45], 1.0, 0.8);
        // 低い正弦波のベースと、その倍音に重なる 2 オクターブ上の明るい音
        let sine = Cand::builtin("subtractive", vec![("waveform", e("sine"))]);
        let saw = Cand::builtin(
            "subtractive",
            vec![("waveform", e("saw")), ("cutoff", f(9000.0))],
        );
        let upper = line(&[69], 1.0, 0.8);
        let x: Vec<f32> = play(sine, &notes)
            .iter()
            .zip(play(saw, &upper))
            .map(|(a, b)| a + b)
            .collect();
        let bright = |others: &[RawNote]| {
            Target::new(&notes, others, &x, SR, 0.0, false)
                .expect("測れる")
                .features()
                .centroid_hz
        };
        let (blind, aware) = (bright(&[]), bright(&upper));
        assert!(aware < blind * 0.5, "{blind} → {aware}");
    }
}
