//! 物理シミュレーション逆問題（Analysis-by-Synthesis）による譜起こし・奏法・機材パラメータ逆推定。
//!
//! Glaux の高速・決定論的な物理音源（`electric_string` / `acoustic_string` / `acoustic_bow` /
//! `acoustic_wind` / `acoustic_perc`）と実機系エフェクト（`tube_amp` / `pedal_drive` / `studio_mic`）を
//! 順モデルとして使い、観測音声から以下の逆問題を解く:
//!
//! 1. **倍音・混変調ゴースト除去**（[`prune_physical_ghosts`]）:
//!    歪みアンプの混変調や弦の非調和性から生じるオクターブ上・12度上などの偽ノート候補を、
//!    実モデルで「あり／なし」を順合成して残差比較することで物理的に判別・除去する
//! 2. **ノート単位の奏法（Articulation）逆推定**（[`infer_articulations`]）:
//!    ノート内 F0 軌跡（Bend / Scoop / Fall / Vibrato / Trill）と、実物理モデルによる
//!    Analysis-by-Synthesis（PalmMute / GhostNote / Slap / PinchHarmonic / Tremolo / Harmonic）を
//!    組み合わせて、音高だけでなく生演奏の奏法まで譜面に起こす
//! 3. **弦物理量（非調和性 B・弾く位置）の直接推定**（[`estimate_string_physics`]）
//! 4. **物理音源・アンプ・マイク連続パラメータの逆推定**（[`invert_physical_rig`]）:
//!    座標降下法（粗探索→細探索）で `gain` / `tone` / `bass` / `mid` / `treble` / `mic_pos` /
//!    `pick_pos` / `distance_m` 等を観測音声へ最適化する

use crate::recon::RawNote;
use glaux_core::{
    Articulation, Clip, ClipContent, ClipId, Device, Effect, Note, NoteId, ParamValue,
    PluginSource, Project, Tick, Track, TrackId, TrackKind,
};
use rustfft::{num_complex::Complex, FftPlanner};
use serde::Serialize;
use std::collections::BTreeMap;

/// 物理モデル音源かどうかを判定する
pub fn is_physical_instrument(device: &Device) -> bool {
    matches!(
        &device.source,
        PluginSource::Builtin { name }
            if matches!(
                name.as_str(),
                "electric_string"
                    | "acoustic_string"
                    | "acoustic_bow"
                    | "acoustic_wind"
                    | "acoustic_perc"
            )
    )
}

/// 内蔵音源名を取得する
fn builtin_name(device: &Device) -> &str {
    match &device.source {
        PluginSource::Builtin { name } => name.as_str(),
        _ => "",
    }
}

/// 歪み・アンプ系エフェクトがチェーンに含まれているか
fn has_nonlinear_fx(effects: &[Effect]) -> bool {
    effects.iter().any(|e| {
        matches!(
            &e.source,
            PluginSource::Builtin { name }
                if matches!(
                    name.as_str(),
                    "tube_amp" | "pedal_drive" | "amp" | "distortion" | "saturation" | "clipper"
                )
        )
    })
}

/// 物理逆推定で奏法が付与されたノート
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct PhysicalNote {
    pub note: RawNote,
    pub articulation: Articulation,
}

/// 除去された偽倍音・混変調ゴーストの記録
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PrunedGhost {
    pub start: f64,
    pub end: f64,
    pub pitch: u8,
    pub base_pitch: u8,
    pub interval_semitones: u8,
    pub err_with: f32,
    pub err_without: f32,
}

/// 倍音・混変調ゴースト除去の結果
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct GhostPruneReport {
    pub notes: Vec<RawNote>,
    pub pruned: Vec<PrunedGhost>,
}

/// 弦物理量（非調和性・ピッキング位置）の推定結果
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct StringPhysicsEstimate {
    /// 非調和性係数 B（$f_n \approx n f_0 \sqrt{1 + B n^2}$）
    pub inharmonicity_b: Option<f32>,
    /// 空間コム零点から逆算した弾く位置（弦長比 0.06〜0.45）
    pub estimated_pick_pos: Option<f32>,
    /// 巻線弦（低音弦・太弦）の可能性が高いか
    pub wound_string_likely: bool,
}

/// 機材パラメータ逆推定の結果
#[derive(Clone, Debug, PartialEq)]
pub struct RigInversionReport {
    pub device: Device,
    pub effects: Vec<Effect>,
    pub initial_loss: f32,
    pub final_loss: f32,
    pub improved_ratio: f32,
    pub adjusted_params: Vec<(String, String)>,
}

/// 物理逆問題による総合解析レポート
#[derive(Clone, Debug, Serialize)]
pub struct PhysicalPerformanceSummary {
    pub instrument: String,
    pub original_notes: usize,
    pub kept_notes: usize,
    pub pruned_ghosts: Vec<PrunedGhost>,
    pub articulation_counts: BTreeMap<String, usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub string_physics: Option<StringPhysicsEstimate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rig_initial_loss: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rig_final_loss: Option<f32>,
    pub adjusted_params: Vec<(String, String)>,
}

// =========================== 順シミュレーション ===============================

/// 順合成用ノート（セグメント先頭からの相対秒）
#[derive(Clone, Copy, Debug)]
struct SynthNote {
    start: f64,
    end: f64,
    pitch: u8,
    vel: u8,
    articulation: Articulation,
}

/// 実 DSP エンジン（`glaux_engine::export::render_project`）で短い区間をモノラル順合成する。
/// `AcousticStage`・レガート・`tube_amp` 等の非線形エフェクトを含め本番と完全一致する。
fn render_segment(
    device: &Device,
    effects: &[Effect],
    notes: &[SynthNote],
    total_sec: f64,
    sr: f32,
) -> Option<Vec<f32>> {
    // 120 BPM で 1 秒 = 2 拍 = 2 * PPQ tick
    let tick = |t: f64| -> u64 { (t.max(0.0) * 2.0 * glaux_core::time::PPQ as f64).round() as u64 };
    let mut project = Project::new("phys_inv");
    let mut track = Track::new(TrackId::new(), "p", TrackKind::Midi);
    track.device = Some(device.clone());
    track.effects = effects.to_vec();
    // クリップ防止のため余裕を持たせる（損失関数は振幅不変なので影響しない）
    track.volume_db = -9.0;

    let clip_ticks = tick(total_sec.max(0.08)).max(1);
    let mut clip = Clip::new_midi(ClipId::new(), "c", Tick(0), Tick(clip_ticks));
    if let ClipContent::Midi { notes: out, .. } = &mut clip.content {
        for (idx, n) in notes.iter().enumerate() {
            let Ok(id) = NoteId::parse(&format!("nt_phys{idx}")) else {
                continue;
            };
            let pos = tick(n.start);
            let dur = tick((n.end - n.start).max(0.015)).max(1);
            out.push(Note {
                locked: false,
                id,
                pos: Tick(pos),
                dur: Tick(dur),
                pitch: n.pitch,
                vel: n.vel.clamp(1, 127),
                articulation: n.articulation,
                pitch_curve: vec![],
                glide_ms: None,
                vibrato: None,
                volume_curve: vec![],
                brightness_curve: vec![],
                condition: None,
            });
        }
        out.sort_by_key(|n| (n.pos, n.pitch));
    }
    track.clips.push(clip);
    project.tracks.push(track);

    let bank = glaux_engine::SampleBank::default();
    let stereo = glaux_engine::export::render_project(&project, sr as f64, &bank).ok()?;
    let target_len = (total_sec * sr as f64).round() as usize;
    let mut mono: Vec<f32> = stereo
        .chunks(2)
        .map(|lr| 0.5 * (lr[0] + lr.get(1).copied().unwrap_or(lr[0])))
        .collect();
    mono.resize(target_len, 0.0);
    Some(mono)
}

/// 観測音声から `[start_sec, start_sec + len_sec)` を安全に切り出す
fn slice_audio(audio: &[f32], sr: f32, start_sec: f64, len_sec: f64) -> Vec<f32> {
    let n = (len_sec * sr as f64).round().max(1.0) as usize;
    let start_i = (start_sec * sr as f64).round() as i64;
    let mut out = vec![0.0f32; n];
    for (k, slot) in out.iter_mut().enumerate() {
        let idx = start_i + k as i64;
        if idx >= 0 && (idx as usize) < audio.len() {
            *slot = audio[idx as usize];
        }
    }
    out
}

// ======================= 時間周波数・スペクトル距離 ============================

const N_LOG_BANDS: usize = 24;

#[inline]
fn log_band_edges(sr: f32, fft_n: usize) -> [(usize, usize); N_LOG_BANDS] {
    let bin_hz = sr / fft_n as f32;
    let max_bin = fft_n / 2;
    std::array::from_fn(|b| {
        let f_lo = 50.0 * 2.0f32.powf(b as f32 / 3.0);
        let f_hi = 50.0 * 2.0f32.powf((b + 1) as f32 / 3.0);
        let lo = ((f_lo / bin_hz).floor() as usize).clamp(1, max_bin);
        let hi = ((f_hi / bin_hz).ceil() as usize).clamp(lo + 1, max_bin + 1);
        (lo, hi)
    })
}

/// 窓付きパワースペクトル（長さ `fft_n / 2 + 1`）
fn power_spectrum(
    x: &[f32],
    center: usize,
    fft_n: usize,
    planner: &mut FftPlanner<f32>,
) -> Vec<f32> {
    let fft = planner.plan_fft_forward(fft_n);
    let half = fft_n / 2;
    let mut buf: Vec<Complex<f32>> = (0..fft_n)
        .map(|i| {
            let idx = (center + i).checked_sub(half);
            let v = idx.and_then(|k| x.get(k).copied()).unwrap_or(0.0);
            let w = 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / fft_n as f32).cos();
            Complex::new(v * w, 0.0)
        })
        .collect();
    fft.process(&mut buf);
    let norm = 4.0 / (fft_n as f32 * fft_n as f32);
    buf[..=half].iter().map(|c| c.norm_sqr() * norm).collect()
}

/// 信号を全体 RMS = 1 に正規化（無音ならそのまま返す）
fn normalize_rms(x: &[f32]) -> (Vec<f32>, f32) {
    let rms = (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt();
    if rms < 1e-7 {
        return (vec![0.0; x.len()], 0.0);
    }
    let inv = 1.0 / rms;
    (x.iter().map(|v| v * inv).collect(), rms)
}

/// 音色（24 帯域対数スペクトル）＋時間包絡（RMS dB 推移）＋高域減衰の複合損失（小さいほど一致）
fn multi_res_loss(obs: &[f32], syn: &[f32], sr: f32) -> f32 {
    let n = obs.len().min(syn.len());
    if n < 256 {
        return 100.0;
    }
    let (obs_n, obs_rms) = normalize_rms(&obs[..n]);
    let (syn_n, syn_rms) = normalize_rms(&syn[..n]);
    if obs_rms < 1e-6 || syn_rms < 1e-6 {
        return 60.0;
    }

    // 1. 多フレーム対数帯域スペクトル距離（dB L1）
    let fft_n = ((sr * 0.042) as usize).next_power_of_two().clamp(512, 4096);
    let hop = ((sr * 0.016) as usize).max(128);
    let edges = log_band_edges(sr, fft_n);
    let mut planner = FftPlanner::<f32>::new();

    let mut spec_sum = 0.0f32;
    let mut spec_frames = 0usize;
    let mut obs_hf_early = 0.0f32;
    let mut obs_hf_late = 0.0f32;
    let mut syn_hf_early = 0.0f32;
    let mut syn_hf_late = 0.0f32;

    let mut center = fft_n / 4;
    while center < n {
        let po = power_spectrum(&obs_n, center, fft_n, &mut planner);
        let ps = power_spectrum(&syn_n, center, fft_n, &mut planner);
        let mut frame_err = 0.0f32;
        let mut hf_o = 0.0f32;
        let mut hf_s = 0.0f32;
        for (b, &(lo, hi)) in edges.iter().enumerate() {
            let eo: f32 = po[lo..hi].iter().sum();
            let es: f32 = ps[lo..hi].iter().sum();
            let dbo = (10.0 * eo.max(1e-10).log10()).max(-65.0);
            let dbs = (10.0 * es.max(1e-10).log10()).max(-65.0);
            frame_err += (dbo - dbs).abs().min(30.0);
            if b >= 14 {
                // 約 1.3 kHz 以上
                hf_o += eo;
                hf_s += es;
            }
        }
        spec_sum += frame_err / N_LOG_BANDS as f32;
        let t_sec = center as f32 / sr;
        if t_sec <= 0.045 {
            obs_hf_early += hf_o;
            syn_hf_early += hf_s;
        } else if (0.07..=0.22).contains(&t_sec) {
            obs_hf_late += hf_o;
            syn_hf_late += hf_s;
        }
        spec_frames += 1;
        center += hop;
    }
    let l_spec = if spec_frames > 0 {
        spec_sum / spec_frames as f32
    } else {
        30.0
    };

    // 2. 短窓時間包絡（10ms フレーム RMS dB 推移）
    let env_win = ((sr * 0.010) as usize).max(64);
    let mut env_o = Vec::new();
    let mut env_s = Vec::new();
    let mut peak_o = 1e-10f32;
    let mut peak_s = 1e-10f32;
    let mut pos = 0;
    while pos + env_win <= n {
        let eo = obs_n[pos..pos + env_win].iter().map(|v| v * v).sum::<f32>() / env_win as f32;
        let es = syn_n[pos..pos + env_win].iter().map(|v| v * v).sum::<f32>() / env_win as f32;
        peak_o = peak_o.max(eo);
        peak_s = peak_s.max(es);
        env_o.push(eo);
        env_s.push(es);
        pos += env_win;
    }
    let l_env = if !env_o.is_empty() {
        env_o
            .iter()
            .zip(&env_s)
            .map(|(&eo, &es)| {
                let dbo = (10.0 * (eo / peak_o).max(1e-6).log10()).max(-55.0);
                let dbs = (10.0 * (es / peak_s).max(1e-6).log10()).max(-55.0);
                (dbo - dbs).abs().min(30.0)
            })
            .sum::<f32>()
            / env_o.len() as f32
    } else {
        0.0
    };

    // 3. 高域減衰比（PalmMute / GhostNote と Normal の鋭い識別子）
    let l_hf_decay = if obs_hf_early > 1e-9 && syn_hf_early > 1e-9 {
        let ro = 10.0 * ((obs_hf_late + 1e-10) / (obs_hf_early + 1e-10)).log10();
        let rs = 10.0 * ((syn_hf_late + 1e-10) / (syn_hf_early + 1e-10)).log10();
        (ro - rs).abs().min(24.0)
    } else {
        0.0
    };

    0.50 * l_spec + 0.35 * l_env + 0.15 * l_hf_decay
}

/// 候補ノート `cand_pitch` の基音・倍音帯域に焦点を当てた残差損失（ゴースト除去用）
fn candidate_focused_loss(
    obs: &[f32],
    syn: &[f32],
    sr: f32,
    cand_pitch: u8,
    base_pitch: u8,
    tuning_cents: f64,
) -> f32 {
    let n = obs.len().min(syn.len());
    if n < 512 {
        return 100.0;
    }
    let (obs_n, obs_rms) = normalize_rms(&obs[..n]);
    let (syn_n, syn_rms) = normalize_rms(&syn[..n]);
    if obs_rms < 1e-6 || syn_rms < 1e-6 {
        return 60.0;
    }

    let fft_n = ((sr * 0.085) as usize)
        .next_power_of_two()
        .clamp(1024, 8192);
    let bin_hz = sr as f64 / fft_n as f64;
    let mut planner = FftPlanner::<f32>::new();

    let f_cand = 440.0 * 2.0f64.powf((cand_pitch as f64 - 69.0 + tuning_cents / 100.0) / 12.0);
    let f_base = 440.0 * 2.0f64.powf((base_pitch as f64 - 69.0 + tuning_cents / 100.0) / 12.0);

    let peak_power = |spec: &[f32], hz: f64| -> f32 {
        if hz <= 20.0 || hz >= sr as f64 * 0.45 {
            return 0.0;
        }
        let w = (hz * 0.025).max(bin_hz * 1.5);
        let lo = (((hz - w) / bin_hz).floor().max(1.0) as usize).min(spec.len() - 1);
        let hi = (((hz + w) / bin_hz).ceil().max(1.0) as usize).min(spec.len() - 1);
        spec[lo..=hi].iter().copied().fold(0.0f32, f32::max)
    };

    // 候補ノート区間内の 4 点で、候補の 1〜4 倍音＋ベース基音との相対 dB 差を測る
    let points = [0.18, 0.38, 0.60, 0.80];
    let mut harm_err = 0.0f32;
    let mut count = 0usize;
    for frac in points {
        let center = ((n as f64 * frac) as usize).clamp(fft_n / 4, n.saturating_sub(1));
        let po = power_spectrum(&obs_n, center, fft_n, &mut planner);
        let ps = power_spectrum(&syn_n, center, fft_n, &mut planner);
        let bo = peak_power(&po, f_base).max(1e-9);
        let bs = peak_power(&ps, f_base).max(1e-9);
        for h in 1..=4 {
            let hz = f_cand * h as f64;
            if hz > sr as f64 * 0.42 {
                break;
            }
            // ベース基音に対する相対強度（dB）で比べるため、歪みで生じる倍音比の過不足を正確に捉える
            let ro = (10.0 * (peak_power(&po, hz) / bo).max(1e-6).log10()).max(-48.0);
            let rs = (10.0 * (peak_power(&ps, hz) / bs).max(1e-6).log10()).max(-48.0);
            harm_err += (ro - rs).abs().min(30.0);
            count += 1;
        }
    }
    let l_harm = if count > 0 {
        harm_err / count as f32
    } else {
        30.0
    };
    let l_full = multi_res_loss(&obs_n, &syn_n, sr);
    0.60 * l_harm + 0.40 * l_full
}

// =============== 逆問題 1: 倍音・混変調ゴースト除去 ============================

/// 物理モデル順シミュレーションにより、歪みや弦非調和性で誤検出された倍音・混変調ゴーストを除去する。
///
/// 低いノートと同時発音していて倍音・混変調関係にある候補ノートについて、
/// 実際の物理音源＋アンプチェーンで「含む／除く」の両方を順合成し、
/// 除いた方が観測スペクトルへの一致度が明確に改善する場合のみゴーストとして除去する。
pub fn prune_physical_ghosts(
    notes: &[RawNote],
    audio: &[f32],
    sr: f32,
    tuning_cents: f64,
    device: &Device,
    effects: &[Effect],
) -> GhostPruneReport {
    if notes.len() < 2 || !is_physical_instrument(device) {
        return GhostPruneReport {
            notes: notes.to_vec(),
            pruned: Vec::new(),
        };
    }

    let nonlinear = has_nonlinear_fx(effects);
    // 典型的な倍音・混変調インターバル（半音）
    const HARMONIC_INTERVALS: &[u8] = &[7, 12, 16, 19, 24, 28, 31, 36];

    let mut kept = vec![true; notes.len()];
    let mut pruned = Vec::new();

    // 高い音から順に検査する（2 オクターブ上の偽倍音を先に外すと 1 オクターブ上の判定が安定する）
    let mut order: Vec<usize> = (0..notes.len()).collect();
    order.sort_by(|&a, &b| {
        notes[b]
            .pitch
            .cmp(&notes[a].pitch)
            .then_with(|| notes[a].start.total_cmp(&notes[b].start))
    });

    // 計算量上限（極端に長い曲でも数秒以内に終わるよう、最大 48 候補に絞る）
    let mut evaluated = 0usize;
    for idx in order {
        if evaluated >= 48 {
            break;
        }
        let cand = notes[idx];
        // 同時に鳴っているより低いノートを探す
        let mut lower_base: Option<(usize, u8)> = None;
        for (j, other) in notes.iter().enumerate() {
            if j == idx || !kept[j] || other.pitch >= cand.pitch {
                continue;
            }
            let overlap = cand.end.min(other.end) - cand.start.max(other.start);
            if overlap < 0.035 {
                continue;
            }
            let diff = cand.pitch - other.pitch;
            let suspicious = HARMONIC_INTERVALS.contains(&diff) || (nonlinear && diff >= 12);
            if suspicious && lower_base.is_none_or(|(_, bp)| other.pitch < bp) {
                lower_base = Some((j, other.pitch));
            }
        }
        let Some((_, base_pitch)) = lower_base else {
            continue;
        };
        evaluated += 1;

        let lead = 0.025;
        let win_start = (cand.start - lead).max(0.0);
        let win_end = (cand.end + 0.04).min(cand.start + 0.45);
        let win_len = (win_end - win_start).max(0.10);

        // この窓に重なる現在有効な全ノートを収集
        let cluster: Vec<(usize, SynthNote)> = notes
            .iter()
            .enumerate()
            .filter(|&(j, n)| kept[j] && n.end > win_start && n.start < win_start + win_len)
            .map(|(j, n)| {
                (
                    j,
                    SynthNote {
                        start: (n.start - win_start).max(0.0),
                        end: (n.end - win_start).min(win_len).max(0.02),
                        pitch: n.pitch,
                        vel: n.vel,
                        articulation: Articulation::Normal,
                    },
                )
            })
            .collect();

        let with_notes: Vec<SynthNote> = cluster.iter().map(|(_, s)| *s).collect();
        let without_notes: Vec<SynthNote> = cluster
            .iter()
            .filter(|(j, _)| *j != idx)
            .map(|(_, s)| *s)
            .collect();
        if without_notes.is_empty() {
            continue;
        }

        let obs = slice_audio(audio, sr, win_start, win_len);
        let (Some(syn_with), Some(syn_without)) = (
            render_segment(device, effects, &with_notes, win_len, sr),
            render_segment(device, effects, &without_notes, win_len, sr),
        ) else {
            continue;
        };

        let err_with =
            candidate_focused_loss(&obs, &syn_with, sr, cand.pitch, base_pitch, tuning_cents);
        let err_without =
            candidate_focused_loss(&obs, &syn_without, sr, cand.pitch, base_pitch, tuning_cents);

        // 候補を外した方が残差が 8% 以上はっきり小さくなる場合のみゴーストとして除去（実音保護）
        if err_without < err_with * 0.92 {
            kept[idx] = false;
            pruned.push(PrunedGhost {
                start: cand.start,
                end: cand.end,
                pitch: cand.pitch,
                base_pitch,
                interval_semitones: cand.pitch - base_pitch,
                err_with,
                err_without,
            });
        }
    }

    let kept_notes = notes
        .iter()
        .enumerate()
        .filter(|&(i, _)| kept[i])
        .map(|(_, n)| *n)
        .collect();
    GhostPruneReport {
        notes: kept_notes,
        pruned,
    }
}

// ======= 音色非依存の聴覚情景分析（Common Fate: 時間・位相・包絡同期） ========

/// 聴覚情景分析（Common Fate）による 2 音間の同一音源倍音判定メトリクス（音色テンプレート非依存）。
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct CommonFateMetrics {
    /// 基音帯域と高次倍音帯域の立ち上がり時刻差（ms）
    pub onset_diff_ms: f32,
    /// 重複区間における対数振幅包絡の Pearson 相関係数 (-1..=1)
    pub env_corr: f32,
    /// 複素 STFT 隣接フレーム位相差から得た瞬時周波数比 (f_h / (h * f_1)) の時間標準偏差（セント）
    pub if_std_cents: f32,
    /// 重複区間の前半→後半での高次倍音/基音エネルギー比の変化（dB。自然減衰なら 0 以下）
    pub high_decay_slope_db: f32,
    /// 4 つの時間・位相不変量から「同一音源の倍音（偽ゴースト）」と判定されたか
    pub is_same_source_harmonic: bool,
}

/// 音色テンプレートを一切使わず、複素 STFT の時間発展（オンセット同期・包絡相関・瞬時周波数ロック・
/// 高域自然減衰則）だけから、`cand` が `base` と同一音源の倍音（+12/+19/+24）かを判定する。
pub fn common_fate_coherence(
    audio: &[f32],
    sr: f32,
    tuning_cents: f64,
    base: RawNote,
    cand: RawNote,
) -> Option<CommonFateMetrics> {
    if cand.pitch <= base.pitch {
        return None;
    }
    let diff = cand.pitch - base.pitch;
    let h: usize = match diff {
        12 => 2,
        19 => 3,
        24 => 4,
        _ => return None,
    };
    let overlap_start = base.start.max(cand.start);
    let overlap_end = base.end.min(cand.end);
    let overlap = overlap_end - overlap_start;
    if overlap < 0.045 || (cand.start - base.start).abs() > 0.055 {
        return None;
    }

    let f0 = 440.0 * 2.0f64.powf((base.pitch as f64 - 69.0 + tuning_cents / 100.0) / 12.0);
    let fh = f0 * h as f64;
    if f0 < 30.0 || fh >= sr as f64 * 0.45 {
        return None;
    }

    // 複素 STFT: 5ms ホップで立ち上がり前 (-25ms) から重複終了（最大 320ms）まで追跡
    let fft_n = 2048usize;
    let hop = ((sr * 0.005).round() as usize).max(64);
    let hop_sec = hop as f64 / sr as f64;
    let bin_hz = sr as f64 / fft_n as f64;

    let win_start = (base.start.min(cand.start) - 0.025).max(0.0);
    let win_end = overlap_end.min(overlap_start + 0.30);
    let start_sample = (win_start * sr as f64).round() as usize;
    let end_sample = ((win_end * sr as f64).round() as usize).min(audio.len());
    if end_sample <= start_sample + hop * 4 {
        return None;
    }

    let n_frames = (end_sample - start_sample) / hop;
    if n_frames < 8 {
        return None;
    }

    let mut planner = FftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(fft_n);
    let hann: Vec<f32> = (0..fft_n)
        .map(|i| 0.5 * (1.0 - (std::f32::consts::TAU * i as f32 / fft_n as f32).cos()))
        .collect();
    let mut buf = vec![Complex::new(0.0f32, 0.0f32); fft_n];

    let band_bins = |hz: f64| -> (usize, usize) {
        let w = (hz * 0.035).max(bin_hz * 1.5);
        let lo = (((hz - w) / bin_hz).floor().max(1.0) as usize).min(fft_n / 2 - 1);
        let hi = (((hz + w) / bin_hz).ceil().max(1.0) as usize).min(fft_n / 2 - 1);
        (lo, hi)
    };
    let (lo1, hi1) = band_bins(f0);
    let (loh, hih) = band_bins(fh);

    let mut e1 = Vec::with_capacity(n_frames);
    let mut eh = Vec::with_capacity(n_frames);
    let mut prev_c1: Option<(usize, Complex<f32>)> = None;
    let mut prev_ch: Option<(usize, Complex<f32>)> = None;
    let mut if_cents = Vec::new();
    let mut times = Vec::with_capacity(n_frames);

    for fi in 0..n_frames {
        let center = start_sample + fi * hop;
        let half = fft_n / 2;
        for (i, slot) in buf.iter_mut().enumerate() {
            let idx = (center + i).checked_sub(half);
            let s = idx.and_then(|k| audio.get(k).copied()).unwrap_or(0.0);
            *slot = Complex::new(s * hann[i], 0.0);
        }
        fft.process(&mut buf);

        let peak_bin = |lo: usize, hi: usize| -> (usize, Complex<f32>, f32) {
            let mut bk = lo;
            let mut bn = -1.0f32;
            for (k, c) in buf[lo..=hi].iter().enumerate() {
                let n2 = c.norm_sqr();
                if n2 > bn {
                    bn = n2;
                    bk = lo + k;
                }
            }
            (bk, buf[bk], bn.max(1e-18))
        };

        let (k1, c1, p1) = peak_bin(lo1, hi1);
        let (kh, ch, ph) = peak_bin(loh, hih);
        let db1 = 10.0 * p1.log10();
        let dbh = 10.0 * ph.log10();
        e1.push(db1);
        eh.push(dbh);
        let t_sec = win_start + fi as f64 * hop_sec;
        times.push(t_sec);

        // 重複区間のアクティブフレームでのみ瞬時周波数比を算出（同一ビンの隣接フレーム位相差）
        if t_sec >= overlap_start + 0.015 && p1 > 1e-8 && ph > 1e-8 {
            if let (Some((pk1, pc1)), Some((pkh, pch))) = (prev_c1, prev_ch) {
                if pk1 == k1 && pkh == kh {
                    let inst_hz = |k: usize, cur: Complex<f32>, prev: Complex<f32>| -> f64 {
                        let expected = std::f64::consts::TAU * k as f64 * hop as f64 / fft_n as f64;
                        let prod = cur * prev.conj();
                        let dphi = (prod.im as f64).atan2(prod.re as f64);
                        let mut dev = (dphi - expected) % std::f64::consts::TAU;
                        if dev > std::f64::consts::PI {
                            dev -= std::f64::consts::TAU;
                        } else if dev < -std::f64::consts::PI {
                            dev += std::f64::consts::TAU;
                        }
                        let bin_f =
                            k as f64 + dev * fft_n as f64 / (std::f64::consts::TAU * hop as f64);
                        bin_f * bin_hz
                    };
                    let f1_hat = inst_hz(k1, c1, pc1);
                    let fh_hat = inst_hz(kh, ch, pch);
                    if f1_hat > f0 * 0.85 && fh_hat > fh * 0.85 {
                        let ratio = fh_hat / (h as f64 * f1_hat);
                        let c = 1200.0 * ratio.log2();
                        if c.is_finite() && c.abs() < 150.0 {
                            if_cents.push(c as f32);
                        }
                    }
                }
            }
        }
        prev_c1 = Some((k1, c1));
        prev_ch = Some((kh, ch));
    }

    // 1. サブフレーム・オンセット同期（立ち上がり前後の対数エネルギー最大正勾配時刻差）
    let onset_frame = |env: &[f32]| -> usize {
        let mut best_i = 1usize;
        let mut best_d = f32::NEG_INFINITY;
        for i in 1..env.len().min(14) {
            let d = env[i] - env[i - 1];
            if d > best_d {
                best_d = d;
                best_i = i;
            }
        }
        best_i
    };
    let on1 = onset_frame(&e1);
    let onh = onset_frame(&eh);
    let onset_diff_ms = ((on1 as isize - onh as isize).abs() as f32) * (hop_sec as f32 * 1000.0);

    // 2. 重複区間での対数振幅包絡 Pearson 相関係数
    let act: Vec<usize> = (0..n_frames)
        .filter(|&i| times[i] >= overlap_start)
        .collect();
    if act.len() < 4 {
        return None;
    }
    let m1 = act.iter().map(|&i| e1[i]).sum::<f32>() / act.len() as f32;
    let mh = act.iter().map(|&i| eh[i]).sum::<f32>() / act.len() as f32;
    let mut num = 0.0f32;
    let mut d1 = 0.0f32;
    let mut dh = 0.0f32;
    for &i in &act {
        let a = e1[i] - m1;
        let b = eh[i] - mh;
        num += a * b;
        d1 += a * a;
        dh += b * b;
    }
    let env_corr = if d1 > 1e-4 && dh > 1e-4 {
        (num / (d1 * dh).sqrt()).clamp(-1.0, 1.0)
    } else {
        0.85
    };

    // 3. 瞬時周波数ロック分散（セント）
    let if_std_cents = if if_cents.len() >= 3 {
        let mu = if_cents.iter().sum::<f32>() / if_cents.len() as f32;
        let var = if_cents.iter().map(|&c| (c - mu).powi(2)).sum::<f32>() / if_cents.len() as f32;
        var.sqrt()
    } else {
        12.0
    };

    // 4. 高域自然減衰則（重複前半 vs 後半の (eh - e1) 変化 dB）
    let mid = act.len() / 2;
    let early_diff = act[..mid].iter().map(|&i| eh[i] - e1[i]).sum::<f32>() / mid.max(1) as f32;
    let late_diff =
        act[mid..].iter().map(|&i| eh[i] - e1[i]).sum::<f32>() / (act.len() - mid).max(1) as f32;
    let high_decay_slope_db = late_diff - early_diff;

    let is_same_source_harmonic = onset_diff_ms <= 7.5
        && env_corr >= 0.65
        && if_std_cents <= 22.0
        && high_decay_slope_db <= 2.5
        && cand.end <= base.end + 0.14;

    Some(CommonFateMetrics {
        onset_diff_ms,
        env_corr,
        if_std_cents,
        high_decay_slope_db,
        is_same_source_harmonic,
    })
}

/// メロディ（単音パート）が同時発音の偽倍音（+12/+19/+24）を誤って高音優先で拾ってしまった箇所を、
/// Common Fate（時間・位相・包絡同期）に基づいて真の基音へ戻す。
/// Poly パートの本物のオクターブ和音は一切削らないため、Recall を損なわずオクターブ誤りを解消する。
pub fn resolve_melody_common_fate(
    melody: &mut [RawNote],
    all_candidates: &[RawNote],
    audio: &[f32],
    sr: f32,
    tuning_cents: f64,
) -> usize {
    if melody.is_empty() || all_candidates.is_empty() || audio.len() < 2048 {
        return 0;
    }
    let mut fixed = 0usize;
    for m in melody.iter_mut() {
        let mut base_match: Option<RawNote> = None;
        for &b in all_candidates {
            if b.pitch >= m.pitch {
                continue;
            }
            let diff = m.pitch - b.pitch;
            if !matches!(diff, 12 | 19 | 24) {
                continue;
            }
            if (m.start - b.start).abs() > 0.055 {
                continue;
            }
            if let Some(cf) = common_fate_coherence(audio, sr, tuning_cents, b, *m) {
                if cf.is_same_source_harmonic && base_match.is_none_or(|prev| b.pitch < prev.pitch)
                {
                    base_match = Some(b);
                }
            }
        }
        if let Some(base) = base_match {
            m.pitch = base.pitch;
            fixed += 1;
        }
    }
    fixed
}

// ============== 逆問題 2: ノート単位奏法（Articulation）逆推定 ==================

/// 対数倍音和（Log-Harmonic-Sum）でノート内の F0 軌跡（セント偏差、10ms 刻み）を頑健に追跡する
fn track_note_cents(
    obs: &[f32],
    sr: f32,
    written_pitch: u8,
    tuning_cents: f64,
    note_dur: f64,
) -> Vec<Option<f32>> {
    let f0_ref = 440.0 * 2.0f64.powf((written_pitch as f64 - 69.0 + tuning_cents / 100.0) / 12.0);
    let fft_n = ((sr * 0.046) as usize)
        .next_power_of_two()
        .clamp(1024, 4096);
    let hop = ((sr * 0.010) as usize).max(64);
    let bin_hz = sr as f64 / fft_n as f64;
    let mut planner = FftPlanner::<f32>::new();

    let max_samples = ((note_dur * sr as f64) as usize).min(obs.len());
    let mut out = Vec::new();
    let mut center = ((0.015 * sr) as usize).min(max_samples);

    while center < max_samples {
        let spec = power_spectrum(obs, center, fft_n, &mut planner);
        let frame_e: f32 = spec.iter().sum();
        if frame_e < 1e-9 {
            out.push(None);
            center += hop;
            continue;
        }
        // -420c .. +300c を 10c 刻みで走査し、1〜4 倍音の対数パワー和が最大となるピッチを選ぶ
        let mut best_c = 0.0f32;
        let mut best_score = f32::NEG_INFINITY;
        let mut second_score = f32::NEG_INFINITY;
        let mut step = -42;
        while step <= 30 {
            let cents = step as f32 * 10.0;
            let f = f0_ref * 2.0f64.powf(cents as f64 / 1200.0);
            let mut sum = 0.0f32;
            let mut used = 0;
            for h in 1..=4 {
                let hz = f * h as f64;
                if hz > sr as f64 * 0.42 {
                    break;
                }
                let k_f = hz / bin_hz;
                let k0 = (k_f.floor() as usize).clamp(1, spec.len() - 2);
                let frac = (k_f - k0 as f64) as f32;
                let p = spec[k0] * (1.0 - frac) + spec[k0 + 1] * frac;
                sum += (p + 1e-11).ln();
                used += 1;
            }
            let score = if used > 0 { sum / used as f32 } else { -30.0 };
            if score > best_score {
                second_score = best_score;
                best_score = score;
                best_c = cents;
            } else if score > second_score {
                second_score = score;
            }
            step += 1;
        }
        // ピークが雑音より明確に立っているフレームだけ採用
        if best_score > -20.0 {
            out.push(Some(best_c));
        } else {
            out.push(None);
        }
        center += hop;
    }
    out
}

/// F0 軌跡からピッチ変化系奏法（Trill / Bend / Scoop / Fall / Vibrato）を判定する
fn classify_pitch_gesture(cents: &[Option<f32>]) -> Option<Articulation> {
    let valid: Vec<(usize, f32)> = cents
        .iter()
        .enumerate()
        .filter_map(|(i, &c)| c.map(|v| (i, v)))
        .collect();
    if valid.len() < 8 {
        return None;
    }

    let median_in = |lo: usize, hi: usize| -> Option<f32> {
        let mut vals: Vec<f32> = valid
            .iter()
            .filter(|&&(i, _)| i >= lo && i < hi)
            .map(|&(_, v)| v)
            .collect();
        if vals.is_empty() {
            return None;
        }
        vals.sort_by(f32::total_cmp);
        Some(vals[vals.len() / 2])
    };

    // 1. Trill: 0.04s 以降で 0c 付近と +150〜+250c の間を 2 回以上往復
    if valid.len() >= 18 {
        let mut hi_runs = 0usize;
        let mut lo_runs = 0usize;
        let mut in_hi = false;
        let mut in_lo = false;
        for &(_, c) in valid.iter().filter(|&&(i, _)| i >= 4) {
            if (135.0..=265.0).contains(&c) {
                if !in_hi {
                    hi_runs += 1;
                    in_hi = true;
                    in_lo = false;
                }
            } else if c.abs() <= 60.0 && !in_lo {
                lo_runs += 1;
                in_lo = true;
                in_hi = false;
            }
        }
        if hi_runs >= 2 && lo_runs >= 2 {
            return Some(Articulation::Trill);
        }
    }

    // 2. Bend vs Scoop: 立ち上がりで低く始まり、0c へ上昇して着地
    if let (Some(head), Some(mid), Some(settle)) = (
        median_in(0, 3),
        median_in(8, 14),
        median_in(16, valid.last().map_or(20, |x| x.0 + 1)),
    ) {
        if settle.abs() <= 50.0 {
            if head <= -135.0 && mid < -30.0 && mid > head + 25.0 {
                return Some(Articulation::Bend);
            }
            // Scoop は 85ms で -120c -> 0c へ鋭く EaseOut するため、先頭 0..=2 フレームの最小値で捉える
            let head_min = valid
                .iter()
                .filter(|&&(i, _)| i <= 2)
                .map(|&(_, c)| c)
                .fold(f32::INFINITY, f32::min);
            if head_min.is_finite()
                && (-175.0..=-38.0).contains(&head_min)
                && (settle - head_min) >= 38.0
                && mid.abs() <= 35.0
            {
                return Some(Articulation::Scoop);
            }
        }
    }

    // 3. Fall: 前半は安定し、後半で -150c 以上下降
    let n_frames = cents.len();
    if n_frames >= 22 {
        if let (Some(head), Some(tail)) = (
            median_in(2, 12),
            median_in(n_frames.saturating_sub(10), n_frames),
        ) {
            if head.abs() <= 55.0 && tail <= -150.0 {
                return Some(Articulation::Fall);
            }
        }
    }

    // 4. Vibrato: 0.12s 以降で平均 0c 付近を中心に ±14〜75c で 3 回以上符号反転
    if n_frames >= 32 {
        let late: Vec<f32> = valid
            .iter()
            .filter(|&&(i, _)| i >= 12)
            .map(|&(_, c)| c)
            .collect();
        if late.len() >= 18 {
            let mean = late.iter().sum::<f32>() / late.len() as f32;
            let rms =
                (late.iter().map(|c| (c - mean).powi(2)).sum::<f32>() / late.len() as f32).sqrt();
            let mut crossings = 0usize;
            let mut last_sign = 0i8;
            for &c in &late {
                let d = c - mean;
                if d > 10.0 && last_sign <= 0 {
                    crossings += 1;
                    last_sign = 1;
                } else if d < -10.0 && last_sign >= 0 {
                    crossings += 1;
                    last_sign = -1;
                }
            }
            if mean.abs() <= 45.0 && (14.0..=75.0).contains(&rms) && crossings >= 3 {
                return Some(Articulation::Vibrato);
            }
        }
    }

    None
}

/// 楽器種別ごとに Analysis-by-Synthesis で試す音色・包絡系奏法の候補集合
fn timbre_articulation_candidates(device: &Device, dur: f64) -> Vec<Articulation> {
    let mut cands = vec![Articulation::Normal];
    let is_bass = matches!(
        device.params.get("model"),
        Some(ParamValue::Enum(m)) if m.contains("bass")
    );
    match builtin_name(device) {
        "electric_string" => {
            cands.push(Articulation::PalmMute);
            cands.push(Articulation::GhostNote);
            if is_bass {
                cands.push(Articulation::Slap);
            } else {
                cands.push(Articulation::PinchHarmonic);
            }
            if dur >= 0.24 {
                cands.push(Articulation::Tremolo);
            }
        }
        "acoustic_string" => {
            cands.push(Articulation::PalmMute);
            cands.push(Articulation::GhostNote);
            cands.push(Articulation::Harmonic);
            if dur >= 0.24 {
                cands.push(Articulation::Tremolo);
            }
        }
        "acoustic_bow" => {
            cands.push(Articulation::PalmMute);
            cands.push(Articulation::Slap);
            if dur >= 0.24 {
                cands.push(Articulation::Tremolo);
            }
        }
        "acoustic_wind" => {
            cands.push(Articulation::PalmMute);
            if dur >= 0.24 {
                cands.push(Articulation::Tremolo);
            }
        }
        "acoustic_perc" => {
            cands.push(Articulation::GhostNote);
            cands.push(Articulation::Slap);
            cands.push(Articulation::PalmMute);
            if dur >= 0.24 {
                cands.push(Articulation::Tremolo);
            }
        }
        _ => {}
    }
    cands
}

/// ノートごとに F0 軌跡逆推定 + 実物理モデル Analysis-by-Synthesis で奏法を逆推定する。
///
/// 他のノートと強く重なる箇所（和音の途中など）は安全のため `Normal` を維持し、
/// 単独または明確に聴き取れるノートにのみ奏法を付与する。
pub fn infer_articulations(
    notes: &[RawNote],
    audio: &[f32],
    sr: f32,
    tuning_cents: f64,
    device: &Device,
    effects: &[Effect],
) -> Vec<PhysicalNote> {
    if notes.is_empty() || !is_physical_instrument(device) {
        return notes
            .iter()
            .map(|&note| PhysicalNote {
                note,
                articulation: Articulation::Normal,
            })
            .collect();
    }

    // 同時発音の重なり判定（単独ノートのみ厳密に奏法推定。最大 256 ノートを並列処理）
    let isolated: Vec<bool> = notes
        .iter()
        .enumerate()
        .map(|(i, n)| {
            !notes
                .iter()
                .enumerate()
                .any(|(j, o)| j != i && (n.end.min(o.end) - n.start.max(o.start)) > 0.045)
        })
        .collect();

    let eval_indices: Vec<usize> = (0..notes.len())
        .filter(|&i| isolated[i])
        .take(256)
        .collect();

    // トラック全体の相対エンベロープ減衰比（late / early RMS）を事前計測
    // （別音源・実録音などモデル誤差が大きい場合でも PalmMute と Normal の 3〜5 倍の減衰差を安定識別）
    let note_env_stats = |n: RawNote| -> (f32, f32) {
        let s0 = (n.start * sr as f64).round().max(0.0) as usize;
        let dur = (n.end - n.start).clamp(0.06, 0.45);
        let e1 = s0 + (dur * 0.35 * sr as f64).round() as usize;
        let l0 = s0 + (dur * 0.55 * sr as f64).round() as usize;
        let l1 = s0 + (dur * 0.95 * sr as f64).round() as usize;
        let rms = |a: usize, b: usize| -> f32 {
            let a = a.min(audio.len());
            let b = b.min(audio.len());
            if b <= a {
                return 0.0;
            }
            let ss: f32 = audio[a..b].iter().map(|x| x * x).sum();
            (ss / (b - a) as f32).sqrt()
        };
        let er = rms(s0, e1);
        let lr = rms(l0, l1);
        (er, lr / er.max(1e-6))
    };

    let env_by_eval: Vec<(f32, f32)> = eval_indices
        .iter()
        .map(|&i| note_env_stats(notes[i]))
        .collect();
    let (ref_rms, ref_decay) = if env_by_eval.len() >= 4 {
        let mut rms_v: Vec<f32> = env_by_eval.iter().map(|x| x.0).collect();
        let mut dec_v: Vec<f32> = env_by_eval.iter().map(|x| x.1).collect();
        rms_v.sort_by(f32::total_cmp);
        dec_v.sort_by(f32::total_cmp);
        let med_rms = rms_v[rms_v.len() / 2];
        let p80_dec = dec_v[(dec_v.len() * 4 / 5).min(dec_v.len() - 1)];
        (med_rms, p80_dec)
    } else {
        (0.0, 0.0)
    };

    let inferred = glaux_engine::budget::par_map(eval_indices.len(), 8, |k| {
        let idx = eval_indices[k];
        let n = notes[idx];
        let dur = (n.end - n.start).clamp(0.05, 0.70);
        let win_len = (dur + 0.06).min(0.78);
        let obs = slice_audio(audio, sr, n.start, win_len);

        // Step 1: まず音程変化系奏法（Trill / Bend / Scoop / Fall / Vibrato）を F0 軌跡から判定
        if builtin_name(device) != "acoustic_perc" && dur >= 0.12 {
            let cents = track_note_cents(&obs, sr, n.pitch, tuning_cents, dur);
            if let Some(gesture) = classify_pitch_gesture(&cents) {
                return (idx, gesture);
            }
        }

        // Step 2: 音色・時間包絡系奏法を実物理モデルの順合成比較（Analysis-by-Synthesis）で判定
        let cands = timbre_articulation_candidates(device, dur);
        if cands.len() <= 1 {
            return (idx, Articulation::Normal);
        }
        let has_pm_cand = cands.contains(&Articulation::PalmMute);
        let mut normal_loss = f32::INFINITY;
        let mut best_art = Articulation::Normal;
        let mut best_loss = f32::INFINITY;

        for art in cands {
            let sn = SynthNote {
                start: 0.0,
                end: dur,
                pitch: n.pitch,
                vel: n.vel,
                articulation: art,
            };
            let Some(syn) = render_segment(device, effects, &[sn], win_len, sr) else {
                continue;
            };
            let loss = multi_res_loss(&obs, &syn, sr);
            if art == Articulation::Normal {
                normal_loss = loss;
            }
            if loss < best_loss {
                best_loss = loss;
                best_art = art;
            }
        }

        // Normal より 12% 以上明確にスペクトル＋包絡が一致する場合のみ非 Normal 奏法を採用
        if best_art != Articulation::Normal && best_loss < normal_loss * 0.88 {
            return (idx, best_art);
        }

        // Step 3 (クロスモデル補助): 別音源・実録音等でベースラインのスペクトル誤差が大きい場合でも、
        // トラック内の相対減衰比で明確に短くミュートされている音（かつ GhostNote の極小音ではない）を PalmMute として救済
        if has_pm_cand && dur >= 0.08 && ref_decay >= 0.55 {
            let (er, dec) = env_by_eval[k];
            if dec < 0.42 && dec < ref_decay * 0.52 && er >= ref_rms * 0.35 {
                return (idx, Articulation::PalmMute);
            }
        }

        (idx, Articulation::Normal)
    });

    let mut arts = vec![Articulation::Normal; notes.len()];
    for (idx, art) in inferred {
        arts[idx] = art;
    }

    notes
        .iter()
        .zip(arts)
        .map(|(&note, articulation)| PhysicalNote { note, articulation })
        .collect()
}

// ============== 逆問題 3: 弦物理量（非調和性 B・弾く位置）推定 ==================

/// 観測された単独持続音から、弦の非調和性係数 B と弾く位置 `pick_pos`（空間コム零点）を推定する。
pub fn estimate_string_physics(
    notes: &[RawNote],
    audio: &[f32],
    sr: f32,
    tuning_cents: f64,
) -> Option<StringPhysicsEstimate> {
    // 最もクリアに伸びている単独ノートを最大 4 本選ぶ
    let mut cands: Vec<&RawNote> = notes
        .iter()
        .filter(|n| n.end - n.start >= 0.14 && n.pitch >= 36 && n.pitch <= 84)
        .collect();
    if cands.is_empty() {
        return None;
    }
    cands.sort_by(|a, b| (b.end - b.start).total_cmp(&(a.end - a.start)));
    cands.truncate(4);

    let fft_n = ((sr * 0.17) as usize)
        .next_power_of_two()
        .clamp(4096, 16384);
    let bin_hz = sr as f64 / fft_n as f64;
    let mut planner = FftPlanner::<f32>::new();

    let mut b_samples = Vec::new();
    let mut pick_votes = [0.0f32; 7];
    const PICK_GRID: [f32; 7] = [0.08, 0.12, 0.16, 0.20, 0.25, 0.33, 0.42];
    let mut low_pitches = 0usize;

    for n in &cands {
        if n.pitch <= 55 {
            low_pitches += 1;
        }
        let center_sec = n.start + ((n.end - n.start) * 0.35).clamp(0.05, 0.18);
        let center = (center_sec * sr as f64).round() as usize;
        if center >= audio.len() {
            continue;
        }
        let spec = power_spectrum(audio, center, fft_n, &mut planner);
        let f0_nom = 440.0 * 2.0f64.powf((n.pitch as f64 - 69.0 + tuning_cents / 100.0) / 12.0);

        // 放物線補間で各倍音の実測ピーク周波数と強度を取得
        let mut h_freqs = Vec::new();
        let mut h_amps = [0.0f32; 8];
        for h in 1..=8usize {
            let hz = f0_nom * h as f64;
            if hz > sr as f64 * 0.40 {
                break;
            }
            let w = (hz * 0.03).max(bin_hz * 2.0);
            let lo = (((hz - w) / bin_hz).floor().max(1.0) as usize).min(spec.len() - 2);
            let hi = (((hz + w) / bin_hz).ceil().max(1.0) as usize).min(spec.len() - 2);
            let mut best_k = lo;
            let mut best_v = 0.0f32;
            for (k, &v) in spec[lo..=hi].iter().enumerate() {
                if v > best_v {
                    best_v = v;
                    best_k = lo + k;
                }
            }
            let y0 = spec[best_k - 1].max(1e-12).ln();
            let y1 = spec[best_k].max(1e-12).ln();
            let y2 = spec[best_k + 1].max(1e-12).ln();
            let denom = y0 - 2.0 * y1 + y2;
            let delta = if denom.abs() > 1e-6 {
                (0.5 * (y0 - y2) / denom).clamp(-0.5, 0.5)
            } else {
                0.0
            };
            let f_meas = (best_k as f64 + delta as f64) * bin_hz;
            h_freqs.push((h, f_meas, best_v));
            h_amps[h - 1] = best_v.sqrt();
        }

        // 基音実測値に対する高次倍音の伸びから非調和性 B を最小二乗推定
        if let Some(&(_, f1, _)) = h_freqs.first() {
            if f1 > 30.0 {
                let mut num = 0.0f64;
                let mut den = 0.0f64;
                for &(h, fh, pwr) in h_freqs.iter().skip(1) {
                    if pwr < 1e-10 {
                        continue;
                    }
                    let ratio = fh / (h as f64 * f1);
                    let y = ratio * ratio - 1.0;
                    let x = (h * h - 1) as f64;
                    if (-0.02..=0.25).contains(&y) {
                        num += x * y;
                        den += x * x;
                    }
                }
                if den > 0.0 {
                    let b = (num / den).clamp(0.0, 2.0e-3) as f32;
                    b_samples.push(b);
                }
            }
        }

        // 理論的な弾く位置コム関数 |sin(π h p)| / h と実測倍音振幅の相関で pick_pos へ投票
        let obs_norm = h_amps.iter().map(|a| a * a).sum::<f32>().sqrt();
        if obs_norm > 1e-6 {
            for (pi, &p) in PICK_GRID.iter().enumerate() {
                let mut pred = [0.0f32; 8];
                for (h0, slot) in pred.iter_mut().enumerate() {
                    let h = (h0 + 1) as f32;
                    *slot = (std::f32::consts::PI * h * p).sin().abs() / h;
                }
                let pred_norm = pred.iter().map(|a| a * a).sum::<f32>().sqrt().max(1e-9);
                let cos_sim: f32 = h_amps
                    .iter()
                    .zip(&pred)
                    .map(|(a, b)| (a / obs_norm) * (b / pred_norm))
                    .sum();
                pick_votes[pi] += cos_sim;
            }
        }
    }

    let inharmonicity_b = if !b_samples.is_empty() {
        b_samples.sort_by(f32::total_cmp);
        Some(b_samples[b_samples.len() / 2])
    } else {
        None
    };

    let estimated_pick_pos = pick_votes
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1))
        .filter(|(_, &score)| score > 0.2)
        .map(|(i, _)| PICK_GRID[i]);

    let wound_string_likely =
        inharmonicity_b.is_some_and(|b| b > 7.0e-5) || low_pitches * 2 >= cands.len();

    Some(StringPhysicsEstimate {
        inharmonicity_b,
        estimated_pick_pos,
        wound_string_likely,
    })
}

// =============== 逆問題 4: 物理機材連続パラメータ逆推定 =========================

/// 座標降下軸の定義（対象 = 音源 or エフェクト番号、パラメータ名、候補値列）
struct InvAxis {
    target_fx: Option<usize>,
    name: &'static str,
    values: Vec<ParamValue>,
}

/// 物理音源＋エフェクトチェーンに対する逆推定パラメータ軸を構築する（支配的な機材・歪み軸から順に粗→細の順で並べる）
fn rig_axes(device: &Device, effects: &[Effect]) -> Vec<InvAxis> {
    let fvals = |vs: &[f64]| vs.iter().map(|&v| ParamValue::Float(v)).collect();
    let evals = |vs: &[&str]| vs.iter().map(|&v| ParamValue::Enum(v.into())).collect();

    let mut axes = Vec::new();
    // 1. まず音色の骨格を決めるアンプ・ペダル・マイク軸を優先的に合わせる
    for (fi, fx) in effects.iter().enumerate() {
        let PluginSource::Builtin { name } = &fx.source else {
            continue;
        };
        match name.as_str() {
            "tube_amp" => {
                axes.push(InvAxis {
                    target_fx: Some(fi),
                    name: "amp_model",
                    values: evals(&[
                        "clean_twin",
                        "chime_ac",
                        "brit_plexi",
                        "modern_highgain",
                        "bass_svt",
                    ]),
                });
                axes.push(InvAxis {
                    target_fx: Some(fi),
                    name: "gain",
                    values: fvals(&[0.15, 0.35, 0.55, 0.75, 0.90]),
                });
                axes.push(InvAxis {
                    target_fx: Some(fi),
                    name: "mic_pos",
                    values: fvals(&[0.05, 0.35, 0.65, 0.90]),
                });
                axes.push(InvAxis {
                    target_fx: Some(fi),
                    name: "tight",
                    values: fvals(&[0.0, 0.35, 0.7]),
                });
                axes.push(InvAxis {
                    target_fx: Some(fi),
                    name: "mid",
                    values: fvals(&[0.2, 0.5, 0.8]),
                });
                axes.push(InvAxis {
                    target_fx: Some(fi),
                    name: "treble",
                    values: fvals(&[0.25, 0.55, 0.85]),
                });
            }
            "pedal_drive" => {
                axes.push(InvAxis {
                    target_fx: Some(fi),
                    name: "drive",
                    values: fvals(&[0.15, 0.45, 0.75]),
                });
                axes.push(InvAxis {
                    target_fx: Some(fi),
                    name: "tone",
                    values: fvals(&[0.25, 0.55, 0.85]),
                });
            }
            "studio_mic" => {
                axes.push(InvAxis {
                    target_fx: Some(fi),
                    name: "distance_m",
                    values: fvals(&[0.18, 0.5, 1.1, 1.8]),
                });
                axes.push(InvAxis {
                    target_fx: Some(fi),
                    name: "room_mic",
                    values: fvals(&[0.0, 0.2, 0.5]),
                });
            }
            _ => {}
        }
    }

    // 2. 続いて楽器本体側の物理パラメータ（トーン・ピックアップ・弾く位置・硬さ・ミュート）を詰める
    match builtin_name(device) {
        "electric_string" => {
            axes.push(InvAxis {
                target_fx: None,
                name: "tone",
                values: fvals(&[0.2, 0.4, 0.65, 0.85, 1.0]),
            });
            axes.push(InvAxis {
                target_fx: None,
                name: "pickup",
                values: evals(&["neck", "middle", "bridge"]),
            });
            axes.push(InvAxis {
                target_fx: None,
                name: "pick_pos",
                values: fvals(&[0.08, 0.14, 0.20, 0.28]),
            });
            axes.push(InvAxis {
                target_fx: None,
                name: "pick_hardness",
                values: fvals(&[0.2, 0.45, 0.7, 0.95]),
            });
            axes.push(InvAxis {
                target_fx: None,
                name: "palm_mute",
                values: fvals(&[0.0, 0.35, 0.7]),
            });
        }
        "acoustic_string" => {
            axes.push(InvAxis {
                target_fx: None,
                name: "pluck_pos",
                values: fvals(&[0.08, 0.15, 0.24, 0.35]),
            });
            axes.push(InvAxis {
                target_fx: None,
                name: "hammer_hardness",
                values: fvals(&[0.2, 0.5, 0.8]),
            });
            axes.push(InvAxis {
                target_fx: None,
                name: "body_size",
                values: fvals(&[0.25, 0.5, 0.8]),
            });
            axes.push(InvAxis {
                target_fx: None,
                name: "distance_m",
                values: fvals(&[0.2, 0.5, 1.0, 1.8]),
            });
        }
        "acoustic_bow" => {
            axes.push(InvAxis {
                target_fx: None,
                name: "bow_position",
                values: fvals(&[0.15, 0.45, 0.8]),
            });
            axes.push(InvAxis {
                target_fx: None,
                name: "bow_pressure",
                values: fvals(&[0.25, 0.55, 0.85]),
            });
            axes.push(InvAxis {
                target_fx: None,
                name: "distance_m",
                values: fvals(&[0.3, 0.7, 1.4]),
            });
        }
        "acoustic_wind" => {
            axes.push(InvAxis {
                target_fx: None,
                name: "breath",
                values: fvals(&[0.3, 0.55, 0.8]),
            });
            axes.push(InvAxis {
                target_fx: None,
                name: "mute",
                values: fvals(&[0.0, 0.45, 0.9]),
            });
            axes.push(InvAxis {
                target_fx: None,
                name: "distance_m",
                values: fvals(&[0.3, 0.7, 1.4]),
            });
        }
        _ => {}
    }
    axes
}

/// 観測音声とノート列から、物理音源＋アンプ＋マイクのパラメータを座標降下で逆推定する。
pub fn invert_physical_rig(
    notes: &[PhysicalNote],
    audio: &[f32],
    sr: f32,
    device: &Device,
    effects: &[Effect],
) -> Option<RigInversionReport> {
    if notes.is_empty() || !is_physical_instrument(device) {
        return None;
    }

    // 代表ノートを最大 3 本選び、それぞれ独立窓で評価（和音や曲長に依らず高速・高精度）
    let mut reps: Vec<PhysicalNote> = notes
        .iter()
        .copied()
        .filter(|n| n.note.end - n.note.start >= 0.08)
        .collect();
    if reps.is_empty() {
        reps = notes.iter().take(3).copied().collect();
    } else {
        reps.sort_by(|a, b| (b.note.end - b.note.start).total_cmp(&(a.note.end - a.note.start)));
        reps.truncate(3);
    }

    let targets: Vec<(Vec<f32>, SynthNote, f64)> = reps
        .iter()
        .map(|pn| {
            let dur = (pn.note.end - pn.note.start).clamp(0.08, 0.42);
            let win = dur + 0.06;
            let obs = slice_audio(audio, sr, pn.note.start, win);
            let sn = SynthNote {
                start: 0.0,
                end: dur,
                pitch: pn.note.pitch,
                vel: pn.note.vel,
                articulation: pn.articulation,
            };
            (obs, sn, win)
        })
        .collect();

    let eval_rig = |dev: &Device, fxs: &[Effect]| -> f32 {
        let mut sum = 0.0f32;
        let mut cnt = 0usize;
        for (obs, sn, win) in &targets {
            if let Some(syn) = render_segment(dev, fxs, std::slice::from_ref(sn), *win, sr) {
                sum += multi_res_loss(obs, &syn, sr);
                cnt += 1;
            }
        }
        if cnt > 0 {
            sum / cnt as f32
        } else {
            f32::INFINITY
        }
    };

    let mut best_dev = device.clone();
    let mut best_fx = effects.to_vec();
    let initial_loss = eval_rig(&best_dev, &best_fx);
    if !initial_loss.is_finite() {
        return None;
    }
    let mut best_loss = initial_loss;
    let mut adjusted = Vec::new();

    let axes = rig_axes(&best_dev, &best_fx);
    for axis in axes {
        let cands: Vec<(Device, Vec<Effect>, ParamValue)> = axis
            .values
            .iter()
            .map(|val| {
                let mut d = best_dev.clone();
                let mut f = best_fx.clone();
                if let Some(fi) = axis.target_fx {
                    f[fi].params.insert(axis.name.into(), val.clone());
                } else {
                    d.params.insert(axis.name.into(), val.clone());
                }
                (d, f, val.clone())
            })
            .collect();

        let scores =
            glaux_engine::budget::par_map(cands.len(), 8, |i| eval_rig(&cands[i].0, &cands[i].1));

        if let Some((best_i, &score)) = scores.iter().enumerate().min_by(|a, b| a.1.total_cmp(b.1))
        {
            if score < best_loss * 0.985 {
                let (d, f, val) = &cands[best_i];
                best_dev = d.clone();
                best_fx = f.clone();
                best_loss = score;
                let label = match axis.target_fx {
                    Some(fi) => format!("fx[{fi}].{}", axis.name),
                    None => format!("device.{}", axis.name),
                };
                let val_str = match val {
                    ParamValue::Float(v) => format!("{v:.2}"),
                    ParamValue::Enum(s) => s.clone(),
                    ParamValue::Int(i) => i.to_string(),
                    ParamValue::Bool(b) => b.to_string(),
                };
                adjusted.push((label, val_str));
            }
        }
    }

    let improved_ratio = if initial_loss > 1e-6 {
        ((initial_loss - best_loss) / initial_loss).max(0.0)
    } else {
        0.0
    };

    Some(RigInversionReport {
        device: best_dev,
        effects: best_fx,
        initial_loss,
        final_loss: best_loss,
        improved_ratio,
        adjusted_params: adjusted,
    })
}

/// 初期機材と最終機材のパラメータ差分を人間可読な `(軸名, 値)` リストにまとめる
fn diff_rig_params(
    orig_dev: &Device,
    orig_fx: &[Effect],
    final_dev: &Device,
    final_fx: &[Effect],
) -> Vec<(String, String)> {
    let fmt_val = |v: &ParamValue| match v {
        ParamValue::Float(x) => format!("{x:.2}"),
        ParamValue::Enum(s) => s.clone(),
        ParamValue::Int(i) => i.to_string(),
        ParamValue::Bool(b) => b.to_string(),
    };
    let mut out = Vec::new();
    for (fi, (of, nf)) in orig_fx.iter().zip(final_fx).enumerate() {
        for (k, v) in &nf.params {
            if of.params.get(k) != Some(v) {
                out.push((format!("fx[{fi}].{k}"), fmt_val(v)));
            }
        }
    }
    for (k, v) in &final_dev.params {
        if orig_dev.params.get(k) != Some(v) {
            out.push((format!("device.{k}"), fmt_val(v)));
        }
    }
    out
}

/// 代表ノート群での機材損失のみを評価する（初期リグ vs 最終リグの同一条件比較用）
fn eval_rig_on_notes(
    notes: &[PhysicalNote],
    audio: &[f32],
    sr: f32,
    device: &Device,
    effects: &[Effect],
) -> Option<f32> {
    if notes.is_empty() || !is_physical_instrument(device) {
        return None;
    }
    let mut reps: Vec<PhysicalNote> = notes
        .iter()
        .copied()
        .filter(|n| n.note.end - n.note.start >= 0.08)
        .collect();
    if reps.is_empty() {
        reps = notes.iter().take(3).copied().collect();
    } else {
        reps.sort_by(|a, b| (b.note.end - b.note.start).total_cmp(&(a.note.end - a.note.start)));
        reps.truncate(3);
    }
    let mut sum = 0.0f32;
    let mut cnt = 0usize;
    for pn in &reps {
        let dur = (pn.note.end - pn.note.start).clamp(0.08, 0.42);
        let win = dur + 0.06;
        let obs = slice_audio(audio, sr, pn.note.start, win);
        let sn = SynthNote {
            start: 0.0,
            end: dur,
            pitch: pn.note.pitch,
            vel: pn.note.vel,
            articulation: pn.articulation,
        };
        if let Some(syn) = render_segment(device, effects, std::slice::from_ref(&sn), win, sr) {
            sum += multi_res_loss(&obs, &syn, sr);
            cnt += 1;
        }
    }
    if cnt > 0 {
        Some(sum / cnt as f32)
    } else {
        None
    }
}

/// 総合パイプライン:
/// 1. (任意) 粗い機材逆推定（アンプ種別・歪みを先に合わせ、後段の倍音引き算と奏法 AbS の精度を上げる）
/// 2. 物理倍音引き算によるゴースト除去
/// 3. F0 軌跡 + 実物理モデル AbS による奏法逆推定
/// 4. 弦物理量（インハーモニシティ B・ピッキング位置）推定
/// 5. (任意) 確定ノート・奏法での精密機材逆推定
pub fn analyze_physical_performance(
    notes: &[RawNote],
    audio: &[f32],
    sr: f32,
    tuning_cents: f64,
    device: &Device,
    effects: &[Effect],
    invert_rig: bool,
) -> (
    Vec<PhysicalNote>,
    Device,
    Vec<Effect>,
    PhysicalPerformanceSummary,
) {
    // Step 1: 機材逆推定が有効な場合は、まず初期ノート（Normal 仮定）でアンプ・歪みの骨格を合わせる
    let (mut work_dev, mut work_fx) = (device.clone(), effects.to_vec());
    let mut coarse_done = false;
    if invert_rig && !notes.is_empty() && is_physical_instrument(device) {
        let init_phys: Vec<PhysicalNote> = notes
            .iter()
            .copied()
            .map(|note| PhysicalNote {
                note,
                articulation: Articulation::Normal,
            })
            .collect();
        if let Some(r) = invert_physical_rig(&init_phys, audio, sr, &work_dev, &work_fx) {
            work_dev = r.device;
            work_fx = r.effects;
            coarse_done = true;
        }
    }

    // Step 2: 合わせた機材モデルで物理倍音引き算ゴースト除去
    let prune_rep = prune_physical_ghosts(notes, audio, sr, tuning_cents, &work_dev, &work_fx);

    // Step 3: 合わせた機材モデルで奏法逆推定
    let phys_notes = infer_articulations(
        &prune_rep.notes,
        audio,
        sr,
        tuning_cents,
        &work_dev,
        &work_fx,
    );

    // Step 4: 弦物理量推定
    let string_physics = if matches!(
        builtin_name(&work_dev),
        "electric_string" | "acoustic_string"
    ) {
        estimate_string_physics(&prune_rep.notes, audio, sr, tuning_cents)
    } else {
        None
    };

    // Step 5: 確定したゴースト除去済み＋奏法付きノートで精密リグ逆推定
    let (final_dev, final_fx, rig_init, rig_fin, adjusted_params) = if invert_rig {
        let has_non_normal = phys_notes
            .iter()
            .any(|pn| pn.articulation != Articulation::Normal);
        let init_loss = eval_rig_on_notes(&phys_notes, audio, sr, device, effects);
        let (fdev, ffx, fin_loss) =
            if !coarse_done || !prune_rep.pruned.is_empty() || has_non_normal {
                match invert_physical_rig(&phys_notes, audio, sr, &work_dev, &work_fx) {
                    Some(r) => (r.device, r.effects, Some(r.final_loss)),
                    None => {
                        let fl = eval_rig_on_notes(&phys_notes, audio, sr, &work_dev, &work_fx);
                        (work_dev, work_fx, fl)
                    }
                }
            } else {
                let fl = eval_rig_on_notes(&phys_notes, audio, sr, &work_dev, &work_fx);
                (work_dev, work_fx, fl)
            };
        let adj = diff_rig_params(device, effects, &fdev, &ffx);
        (fdev, ffx, init_loss, fin_loss, adj)
    } else {
        (work_dev, work_fx, None, None, Vec::new())
    };

    let mut articulation_counts = BTreeMap::new();
    for pn in &phys_notes {
        *articulation_counts
            .entry(format!("{:?}", pn.articulation))
            .or_insert(0) += 1;
    }

    let summary = PhysicalPerformanceSummary {
        instrument: builtin_name(device).to_owned(),
        original_notes: notes.len(),
        kept_notes: phys_notes.len(),
        pruned_ghosts: prune_rep.pruned,
        articulation_counts,
        string_physics,
        rig_initial_loss: rig_init,
        rig_final_loss: rig_fin,
        adjusted_params,
    };
    (phys_notes, final_dev, final_fx, summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use glaux_core::FxId;

    const SR: f32 = 48_000.0;

    fn electric_rig(model: &str, amp_model: &str, gain: f64, tone: f64) -> (Device, Vec<Effect>) {
        let mut dev = Device::builtin("electric_string");
        dev.params
            .insert("model".into(), ParamValue::Enum(model.into()));
        dev.params.insert("tone".into(), ParamValue::Float(tone));
        let mut amp = Effect::builtin(FxId::new(), "tube_amp");
        amp.params
            .insert("amp_model".into(), ParamValue::Enum(amp_model.into()));
        amp.params.insert("gain".into(), ParamValue::Float(gain));
        amp.params
            .insert("room".into(), ParamValue::Enum("dry_close".into()));
        (dev, vec![amp])
    }

    #[test]
    fn prunes_distorted_guitar_harmonic_ghosts_while_keeping_real_power_chord() {
        glaux_dsp::string_pool::init();
        let (dev, fxs) = electric_rig("les_paul_humbucker", "modern_highgain", 0.78, 0.85);

        // 真の演奏: 0.05s に単独 E2(40)、0.60s に実パワーコード E2(40) + B2(47)
        let truth = vec![
            SynthNote {
                start: 0.05,
                end: 0.45,
                pitch: 40,
                vel: 105,
                articulation: Articulation::Normal,
            },
            SynthNote {
                start: 0.60,
                end: 1.00,
                pitch: 40,
                vel: 105,
                articulation: Articulation::Normal,
            },
            SynthNote {
                start: 0.60,
                end: 1.00,
                pitch: 47,
                vel: 100,
                articulation: Articulation::Normal,
            },
        ];
        let audio = render_segment(&dev, &fxs, &truth, 1.15, SR).unwrap();

        // 譜起こし候補: 0.05s に偽オクターブ E3(52) と偽12度 B3(59) が混入した状況を再現
        let noisy_cands = vec![
            RawNote {
                start: 0.05,
                end: 0.45,
                pitch: 40,
                vel: 105,
            },
            RawNote {
                start: 0.05,
                end: 0.45,
                pitch: 52, // 偽オクターブゴースト
                vel: 75,
            },
            RawNote {
                start: 0.05,
                end: 0.45,
                pitch: 59, // 偽12度ゴースト
                vel: 65,
            },
            RawNote {
                start: 0.60,
                end: 1.00,
                pitch: 40,
                vel: 105,
            },
            RawNote {
                start: 0.60,
                end: 1.00,
                pitch: 47, // 実パワーコードの5度（残すべき！）
                vel: 100,
            },
        ];

        let rep = prune_physical_ghosts(&noisy_cands, &audio, SR, 0.0, &dev, &fxs);
        println!("pruned={:?}", rep.pruned);
        let pitches: Vec<u8> = rep.notes.iter().map(|n| n.pitch).collect();
        assert!(
            !pitches.contains(&52) && !pitches.contains(&59),
            "偽倍音ゴースト(52, 59)が除去されるはず: kept={pitches:?}"
        );
        assert_eq!(
            pitches,
            vec![40, 40, 47],
            "真のノート(E2, E2+B2)は 100% 保持されるはず"
        );
    }

    #[test]
    fn infers_guitar_articulations_via_f0_and_analysis_by_synthesis() {
        glaux_dsp::string_pool::init();
        let (dev, fxs) = electric_rig("strat_single", "brit_plexi", 0.45, 0.85);

        let truth = vec![
            (0.05, 0.45, 57u8, Articulation::Normal),
            (0.65, 1.05, 57, Articulation::PalmMute),
            (1.25, 1.50, 57, Articulation::GhostNote),
            (1.75, 2.25, 64, Articulation::Bend),
            (2.45, 2.95, 64, Articulation::Fall),
            (3.15, 3.85, 64, Articulation::Trill),
            (4.05, 4.55, 57, Articulation::PinchHarmonic),
        ];
        let synth_notes: Vec<SynthNote> = truth
            .iter()
            .map(|&(s, e, p, a)| SynthNote {
                start: s,
                end: e,
                pitch: p,
                vel: 105,
                articulation: a,
            })
            .collect();
        let audio = render_segment(&dev, &fxs, &synth_notes, 4.75, SR).unwrap();
        let raw_notes: Vec<RawNote> = truth
            .iter()
            .map(|&(s, e, p, _)| RawNote {
                start: s,
                end: e,
                pitch: p,
                vel: 105,
            })
            .collect();

        let inferred = infer_articulations(&raw_notes, &audio, SR, 0.0, &dev, &fxs);
        let mut exact = 0usize;
        for (got, &(_, _, _, want)) in inferred.iter().zip(&truth) {
            println!("want={want:?} got={:?}", got.articulation);
            if got.articulation == want {
                exact += 1;
            }
        }
        assert!(
            exact >= 6,
            "7 奏法中 6 種以上を正確に逆推定できるはず: {exact}/7 ({inferred:?})"
        );
    }

    #[test]
    fn inverts_unknown_tube_amp_and_guitar_tone_parameters() {
        glaux_dsp::string_pool::init();
        // 真の機材: ハイゲイン・暗めトーン・エッジ側マイク位置
        let (true_dev, true_fxs) =
            electric_rig("les_paul_humbucker", "modern_highgain", 0.85, 0.35);
        let mut true_fxs = true_fxs;
        true_fxs[0]
            .params
            .insert("mic_pos".into(), ParamValue::Float(0.85));

        let phrase = vec![
            SynthNote {
                start: 0.05,
                end: 0.42,
                pitch: 45,
                vel: 105,
                articulation: Articulation::Normal,
            },
            SynthNote {
                start: 0.55,
                end: 0.92,
                pitch: 52,
                vel: 105,
                articulation: Articulation::Normal,
            },
        ];
        let audio = render_segment(&true_dev, &true_fxs, &phrase, 1.05, SR).unwrap();

        // 初期仮説: まったく違うクリーンアンプ・明るいトーン・センターマイク
        let (init_dev, init_fxs) = electric_rig("les_paul_humbucker", "clean_twin", 0.15, 0.95);
        let phys_notes: Vec<PhysicalNote> = phrase
            .iter()
            .map(|n| PhysicalNote {
                note: RawNote {
                    start: n.start,
                    end: n.end,
                    pitch: n.pitch,
                    vel: n.vel,
                },
                articulation: n.articulation,
            })
            .collect();

        let rep = invert_physical_rig(&phys_notes, &audio, SR, &init_dev, &init_fxs).unwrap();
        println!(
            "rig inversion: {:.2} -> {:.2} ({:.1}% improved), adjusted={:?}",
            rep.initial_loss,
            rep.final_loss,
            rep.improved_ratio * 100.0,
            rep.adjusted_params
        );
        assert!(
            rep.final_loss < rep.initial_loss * 0.50,
            "物理機材逆推定でスペクトル損失が大きく改善するはず: {} -> {}",
            rep.initial_loss,
            rep.final_loss
        );
        assert!(
            !rep.adjusted_params.is_empty(),
            "少なくとも 1 つ以上の機材パラメータが調整されるはず"
        );
    }

    #[test]
    fn infers_extended_articulations_scoop_vibrato_slap_and_tremolo() {
        glaux_dsp::string_pool::init();
        // ベースで Slap / GhostNote / Normal を識別
        let (bass_dev, bass_fxs) = electric_rig("jazz_bass", "bass_svt", 0.30, 0.85);
        let bass_truth = vec![
            (0.05, 0.45, 40u8, Articulation::Normal),
            (0.65, 1.05, 40, Articulation::Slap),
            (1.25, 1.50, 40, Articulation::GhostNote),
        ];
        let bass_synth: Vec<SynthNote> = bass_truth
            .iter()
            .map(|&(s, e, p, a)| SynthNote {
                start: s,
                end: e,
                pitch: p,
                vel: 110,
                articulation: a,
            })
            .collect();
        let bass_audio = render_segment(&bass_dev, &bass_fxs, &bass_synth, 1.70, SR).unwrap();
        let bass_raw: Vec<RawNote> = bass_truth
            .iter()
            .map(|&(s, e, p, _)| RawNote {
                start: s,
                end: e,
                pitch: p,
                vel: 110,
            })
            .collect();
        let bass_got = infer_articulations(&bass_raw, &bass_audio, SR, 0.0, &bass_dev, &bass_fxs);
        for (g, &(_, _, _, w)) in bass_got.iter().zip(&bass_truth) {
            println!("bass want={w:?} got={:?}", g.articulation);
            assert_eq!(g.articulation, w);
        }

        // ギターで Scoop / Vibrato / Tremolo を識別
        let (gtr_dev, gtr_fxs) = electric_rig("strat_single", "clean_twin", 0.25, 0.88);
        let gtr_truth = vec![
            (0.05, 0.48, 64u8, Articulation::Scoop),
            (0.68, 1.32, 64, Articulation::Vibrato),
            (1.52, 2.12, 64, Articulation::Tremolo),
        ];
        let gtr_synth: Vec<SynthNote> = gtr_truth
            .iter()
            .map(|&(s, e, p, a)| SynthNote {
                start: s,
                end: e,
                pitch: p,
                vel: 105,
                articulation: a,
            })
            .collect();
        let gtr_audio = render_segment(&gtr_dev, &gtr_fxs, &gtr_synth, 2.30, SR).unwrap();
        let gtr_raw: Vec<RawNote> = gtr_truth
            .iter()
            .map(|&(s, e, p, _)| RawNote {
                start: s,
                end: e,
                pitch: p,
                vel: 105,
            })
            .collect();
        let gtr_got = infer_articulations(&gtr_raw, &gtr_audio, SR, 0.0, &gtr_dev, &gtr_fxs);
        let mut hits = 0usize;
        for (g, &(_, _, _, w)) in gtr_got.iter().zip(&gtr_truth) {
            println!("gtr want={w:?} got={:?}", g.articulation);
            if g.articulation == w {
                hits += 1;
            }
        }
        assert!(
            hits >= 2,
            "Scoop/Vibrato/Tremolo 中 2 種以上一致するはず: {hits}/3"
        );
    }

    #[test]
    fn full_pipeline_prunes_ghosts_recovers_articulations_and_inverts_rig() {
        glaux_dsp::string_pool::init();
        let (true_dev, true_fxs) =
            electric_rig("les_paul_humbucker", "modern_highgain", 0.80, 0.50);
        let truth = vec![
            SynthNote {
                start: 0.05,
                end: 0.45,
                pitch: 40,
                vel: 110,
                articulation: Articulation::PalmMute,
            },
            SynthNote {
                start: 0.65,
                end: 1.10,
                pitch: 40,
                vel: 110,
                articulation: Articulation::Normal,
            },
            SynthNote {
                start: 1.30,
                end: 1.80,
                pitch: 52,
                vel: 110,
                articulation: Articulation::Bend,
            },
        ];
        let audio = render_segment(&true_dev, &true_fxs, &truth, 2.00, SR).unwrap();

        // 偽オクターブゴーストを 0.65s に 1 つ混ぜ、機材初期値もわざと外して総合パイプラインを実行
        let noisy = vec![
            RawNote {
                start: 0.05,
                end: 0.45,
                pitch: 40,
                vel: 110,
            },
            RawNote {
                start: 0.65,
                end: 1.10,
                pitch: 40,
                vel: 110,
            },
            RawNote {
                start: 0.65,
                end: 1.10,
                pitch: 52, // 偽オクターブゴースト
                vel: 75,
            },
            RawNote {
                start: 1.30,
                end: 1.80,
                pitch: 52,
                vel: 110,
            },
        ];
        let (init_dev, init_fxs) = electric_rig("les_paul_humbucker", "clean_twin", 0.20, 0.90);
        let (out_notes, _dev, _fx, summary) =
            analyze_physical_performance(&noisy, &audio, SR, 0.0, &init_dev, &init_fxs, true);
        println!("full summary={summary:?}");
        assert_eq!(summary.original_notes, 4);
        assert_eq!(summary.kept_notes, 3, "偽オクターブが 1 つ除去されるはず");
        assert_eq!(out_notes[0].articulation, Articulation::PalmMute);
        assert_eq!(out_notes[1].articulation, Articulation::Normal);
        assert_eq!(out_notes[2].articulation, Articulation::Bend);
        assert!(
            summary.rig_final_loss.unwrap() < summary.rig_initial_loss.unwrap() * 0.65,
            "機材逆推定も同時に効いているはず"
        );
    }

    #[test]
    fn estimates_string_inharmonicity_and_pick_position() {
        glaux_dsp::string_pool::init();
        let mut dev = Device::builtin("acoustic_string");
        dev.params
            .insert("model".into(), ParamValue::Enum("steel_guitar".into()));
        dev.params
            .insert("pluck_pos".into(), ParamValue::Float(0.25));
        dev.params
            .insert("room".into(), ParamValue::Enum("dry_close".into()));
        let notes = vec![SynthNote {
            start: 0.05,
            end: 0.55,
            pitch: 52,
            vel: 100,
            articulation: Articulation::Normal,
        }];
        let audio = render_segment(&dev, &[], &notes, 0.65, SR).unwrap();
        let raw = vec![RawNote {
            start: 0.05,
            end: 0.55,
            pitch: 52,
            vel: 100,
        }];
        let est = estimate_string_physics(&raw, &audio, SR, 0.0).unwrap();
        println!("string_physics={est:?}");
        assert!(est.inharmonicity_b.is_some());
        assert!(est.estimated_pick_pos.is_some());
    }

    #[test]
    fn infers_palm_mute_cross_model_from_distorted_pluck() {
        glaux_dsp::string_pool::init();
        // 実プロジェクト (StS1_BattleWithTheChamp の Chug) と同系統の別音源: pluck + distortion + reverb
        let mut src_dev = Device::builtin("pluck");
        src_dev
            .params
            .insert("brightness".into(), ParamValue::Float(0.7));
        src_dev
            .params
            .insert("decay".into(), ParamValue::Float(1.2));
        let mut dist = Effect::builtin(FxId::new(), "distortion");
        dist.params
            .insert("drive_db".into(), ParamValue::Float(28.0));
        dist.params.insert("mix".into(), ParamValue::Float(1.0));
        let mut rev = Effect::builtin(FxId::new(), "reverb");
        rev.params.insert("mix".into(), ParamValue::Float(0.12));
        rev.params.insert("size".into(), ParamValue::Float(0.35));

        let truth = vec![
            (0.05, 0.35, 36u8, Articulation::Normal),
            (0.50, 0.80, 36, Articulation::PalmMute),
            (0.95, 1.25, 36, Articulation::PalmMute),
            (1.40, 1.70, 36, Articulation::Normal),
            (1.85, 2.15, 36, Articulation::PalmMute),
            (2.30, 2.60, 36, Articulation::Normal),
        ];
        let synth: Vec<SynthNote> = truth
            .iter()
            .map(|&(s, e, p, a)| SynthNote {
                start: s,
                end: e,
                pitch: p,
                vel: 110,
                articulation: a,
            })
            .collect();
        let audio = render_segment(&src_dev, &[dist, rev], &synth, 2.80, SR).unwrap();
        let raw: Vec<RawNote> = truth
            .iter()
            .map(|&(s, e, p, _)| RawNote {
                start: s,
                end: e,
                pitch: p,
                vel: 110,
            })
            .collect();

        // 逆推定側は別の物理音源 (electric_string + tube_amp) を使用（Out-of-Domain 検証）
        let (inv_dev, inv_fx) = electric_rig("les_paul_humbucker", "modern_highgain", 0.75, 0.65);
        let got = infer_articulations(&raw, &audio, SR, 0.0, &inv_dev, &inv_fx);
        for (g, &(_, _, _, w)) in got.iter().zip(&truth) {
            assert_eq!(
                g.articulation, w,
                "クロスモデル PalmMute 識別不一致: {got:?}"
            );
        }
    }

    #[test]
    fn common_fate_distinguishes_single_note_harmonic_from_real_octave_chord() {
        glaux_dsp::string_pool::init();
        // 1. 単独のこぎり波（強い第2倍音あり）: +12 は同一音源の偽倍音と判定されるはず
        let mut synth = Device::builtin("subtractive");
        synth
            .params
            .insert("waveform".into(), ParamValue::Enum("saw".into()));
        synth
            .params
            .insert("cutoff".into(), ParamValue::Float(6000.0));
        synth.params.insert("decay".into(), ParamValue::Float(0.25));
        synth
            .params
            .insert("sustain".into(), ParamValue::Float(0.2));
        let single = vec![SynthNote {
            start: 0.05,
            end: 0.45,
            pitch: 60,
            vel: 105,
            articulation: Articulation::Normal,
        }];
        let single_audio = render_segment(&synth, &[], &single, 0.60, SR).unwrap();
        let base = RawNote {
            start: 0.05,
            end: 0.45,
            pitch: 60,
            vel: 105,
        };
        let ghost_oct = RawNote {
            start: 0.05,
            end: 0.45,
            pitch: 72,
            vel: 85,
        };
        let cf_ghost = common_fate_coherence(&single_audio, SR, 0.0, base, ghost_oct).unwrap();
        println!("single saw +12 cf={cf_ghost:?}");
        assert!(
            cf_ghost.is_same_source_harmonic,
            "単音の+12倍音は Common Fate で同一音源と判定されるはず: {cf_ghost:?}"
        );

        // 2. 本物のオクターブ同時弾き（18ms の自然な打鍵差 + 上側が少し長く伸びる）: 別音として保護されるはず
        let real_oct = vec![
            SynthNote {
                start: 0.05,
                end: 0.35,
                pitch: 60,
                vel: 100,
                articulation: Articulation::Normal,
            },
            SynthNote {
                start: 0.068,
                end: 0.55,
                pitch: 72,
                vel: 100,
                articulation: Articulation::Normal,
            },
        ];
        let oct_audio = render_segment(&synth, &[], &real_oct, 0.65, SR).unwrap();
        let real_base = RawNote {
            start: 0.05,
            end: 0.35,
            pitch: 60,
            vel: 100,
        };
        let real_hi = RawNote {
            start: 0.068,
            end: 0.55,
            pitch: 72,
            vel: 100,
        };
        let cf_real = common_fate_coherence(&oct_audio, SR, 0.0, real_base, real_hi).unwrap();
        println!("real octave chord cf={cf_real:?}");
        assert!(
            !cf_real.is_same_source_harmonic,
            "本物のオクターブ同時弾きは別音として保護されるはず: {cf_real:?}"
        );
    }
}
