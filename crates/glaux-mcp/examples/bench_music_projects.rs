//! 実プロジェクト (`Desktop/music/*.glaux`) の最新状態を WAV に描き出し、
//! Glaux の自動譜起こし (`recon`) と物理逆問題 (`recon_physics`) で
//! 元の打ち込み譜面がどこまで復元できるかを定量評価するベンチマーク。
//!
//! 元のプロジェクトフォルダは完全に読み取り専用で、書き出し WAV は一時出力先に保存する。

use glaux_core::{
    Articulation, ClipContent, Device, Effect, FxId, ParamValue, PluginSource, Project, Tick,
    Track, TrackKind,
};
use glaux_mcp::recon::{self, MixAudio, PartKind, PartRequest, PartSpec, RawNote, SkeletonOptions};
use glaux_mcp::recon_physics;
use glaux_mcp::recon_timbre::TimbreOptions;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const SR: f64 = 44_100.0;
const WINDOW_SECS: f64 = 24.0;

#[derive(Clone, Copy, Debug)]
struct TruthNote {
    start: f64,
    end: f64,
    pitch: u8,
    art: Articulation,
}

#[derive(Clone, Copy, Debug, Default)]
struct MatchMetrics {
    n_truth: usize,
    n_est: usize,
    tp_onset: usize,
    tp_pitch: usize,
    tp_pc: usize,
    octave_errs: usize,
    oct_up: usize,
    oct_down: usize,
    ghost_fp: usize,
    ghost_12: usize,
    ghost_19: usize,
    ghost_24: usize,
}

impl MatchMetrics {
    fn prf(tp: usize, est: usize, truth: usize) -> (f64, f64, f64) {
        let p = if est > 0 { tp as f64 / est as f64 } else { 0.0 };
        let r = if truth > 0 {
            tp as f64 / truth as f64
        } else {
            0.0
        };
        let f1 = if p + r > 0.0 {
            2.0 * p * r / (p + r)
        } else {
            0.0
        };
        (p * 100.0, r * 100.0, f1 * 100.0)
    }
}

/// 二部マッチング（貪欲・時間差順）でノート評価を行う（オンセット許容 ±65ms）
fn evaluate_notes(truth: &[TruthNote], est: &[RawNote], tol_sec: f64) -> MatchMetrics {
    let mut m = MatchMetrics {
        n_truth: truth.len(),
        n_est: est.len(),
        ..Default::default()
    };

    // 1. 完全ピッチ一致 (±tol_sec, pitch == pitch)
    let mut used_t = vec![false; truth.len()];
    let mut used_e = vec![false; est.len()];
    let mut pairs: Vec<(f64, usize, usize)> = Vec::new();
    for (ei, e) in est.iter().enumerate() {
        for (ti, t) in truth.iter().enumerate() {
            if e.pitch == t.pitch {
                let dt = (e.start - t.start).abs();
                if dt <= tol_sec {
                    pairs.push((dt, ei, ti));
                }
            }
        }
    }
    pairs.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (_, ei, ti) in pairs {
        if !used_e[ei] && !used_t[ti] {
            used_e[ei] = true;
            used_t[ti] = true;
            m.tp_pitch += 1;
        }
    }

    // 2. ピッチクラス一致 (オクターブ不変)
    let mut used_t_pc = vec![false; truth.len()];
    let mut used_e_pc = vec![false; est.len()];
    let mut pc_pairs: Vec<(f64, bool, usize, usize)> = Vec::new();
    for (ei, e) in est.iter().enumerate() {
        for (ti, t) in truth.iter().enumerate() {
            if e.pitch % 12 == t.pitch % 12 {
                let dt = (e.start - t.start).abs();
                if dt <= tol_sec {
                    pc_pairs.push((dt, e.pitch != t.pitch, ei, ti));
                }
            }
        }
    }
    pc_pairs.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.total_cmp(&b.0)));
    for (_, is_oct, ei, ti) in pc_pairs {
        if !used_e_pc[ei] && !used_t_pc[ti] {
            used_e_pc[ei] = true;
            used_t_pc[ti] = true;
            m.tp_pc += 1;
            if is_oct {
                m.octave_errs += 1;
                if est[ei].pitch > truth[ti].pitch {
                    m.oct_up += 1;
                } else {
                    m.oct_down += 1;
                }
            }
        }
    }

    // 3. オンセット一致（ピッチ不問・ドラム等にも有用）
    let mut used_t_on = vec![false; truth.len()];
    let mut used_e_on = vec![false; est.len()];
    let mut on_pairs: Vec<(f64, usize, usize)> = Vec::new();
    for (ei, e) in est.iter().enumerate() {
        for (ti, t) in truth.iter().enumerate() {
            let dt = (e.start - t.start).abs();
            if dt <= tol_sec {
                on_pairs.push((dt, ei, ti));
            }
        }
    }
    on_pairs.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (_, ei, ti) in on_pairs {
        if !used_e_on[ei] && !used_t_on[ti] {
            used_e_on[ei] = true;
            used_t_on[ti] = true;
            m.tp_onset += 1;
        }
    }

    // 4. 偽倍音ゴースト率（完全一致しなかった誤検出のうち、同時発音の別音より +12/+19/+24 半音上のもの）
    for (ei, e) in est.iter().enumerate() {
        if used_e[ei] {
            continue;
        }
        let mut harm_iv = 0u8;
        for (ej, o) in est.iter().enumerate() {
            if ej != ei
                && e.pitch > o.pitch
                && matches!(e.pitch - o.pitch, 12 | 19 | 24)
                && (e.end.min(o.end) - e.start.max(o.start)) > 0.03
            {
                harm_iv = e.pitch - o.pitch;
                break;
            }
        }
        if harm_iv > 0 {
            m.ghost_fp += 1;
            match harm_iv {
                12 => m.ghost_12 += 1,
                19 => m.ghost_19 += 1,
                24 => m.ghost_24 += 1,
                _ => {}
            }
        }
    }

    m
}

fn is_drum_track(t: &Track) -> bool {
    if let Some(dev) = &t.device {
        if let PluginSource::Builtin { name } = &dev.source {
            if name == "drum" || name == "acoustic_perc" {
                return true;
            }
        }
    }
    let lo = t.name.to_ascii_lowercase();
    lo.contains("kick")
        || lo.contains("snare")
        || lo.contains("hat")
        || lo.contains("drum")
        || lo.contains("clap")
        || lo.contains("perc")
        || lo.contains("cymbal")
        || lo.contains("crash")
        || lo.contains("ノイズ")
}

fn is_bass_track(t: &Track) -> bool {
    let lo = t.name.to_ascii_lowercase();
    lo.contains("bass") || lo.contains("sub") || lo.contains("808") || lo.contains("reese")
}

fn collect_track_notes(project: &Project, track: &Track, from: f64, to: f64) -> Vec<TruthNote> {
    if track.mute || track.kind != TrackKind::Midi {
        return Vec::new();
    }
    let mut out = Vec::new();
    for c in &track.clips {
        if let ClipContent::Midi { notes, .. } = &c.content {
            for n in notes {
                let s = project.tempo_map.tick_to_seconds(Tick(c.start.0 + n.pos.0));
                let e = project
                    .tempo_map
                    .tick_to_seconds(Tick(c.start.0 + n.pos.0 + n.dur.0));
                if s >= from && s < to - 0.05 {
                    out.push(TruthNote {
                        start: s - from,
                        end: (e - from).min(to - from),
                        pitch: n.pitch,
                        art: n.articulation,
                    });
                }
            }
        }
    }
    out.sort_by(|a, b| a.start.total_cmp(&b.start).then(a.pitch.cmp(&b.pitch)));
    out
}

/// 曲の中で有音程ノート密度が最も高い代表区間 `[from, from + WINDOW_SECS)` を小節頭に合わせて選ぶ
fn pick_busy_window(project: &Project) -> (f64, f64) {
    let bpm = project.tempo_map.events().first().map_or(120.0, |e| e.bpm);
    let bar_sec = 4.0 * 60.0 / bpm;
    let mut all_starts = Vec::new();
    let mut max_sec = 0.0f64;
    for t in &project.tracks {
        if t.mute || t.kind != TrackKind::Midi || is_drum_track(t) {
            continue;
        }
        for c in &t.clips {
            if let ClipContent::Midi { notes, .. } = &c.content {
                for n in notes {
                    let s = project.tempo_map.tick_to_seconds(Tick(c.start.0 + n.pos.0));
                    all_starts.push(s);
                    if s > max_sec {
                        max_sec = s;
                    }
                }
            }
        }
    }
    if max_sec <= WINDOW_SECS + 1.0 {
        return (0.0, max_sec.max(8.0));
    }
    let mut best_start = 0.0;
    let mut best_cnt = 0usize;
    let mut cur = 0.0;
    while cur + WINDOW_SECS <= max_sec + 0.5 {
        let cnt = all_starts
            .iter()
            .filter(|&&s| s >= cur && s < cur + WINDOW_SECS)
            .count();
        if cnt > best_cnt {
            best_cnt = cnt;
            best_start = cur;
        }
        cur += bar_sec * 4.0;
    }
    (best_start, best_start + WINDOW_SECS)
}

fn write_stereo_wav(path: &Path, stereo: &[f32], sr: u32) -> Result<(), String> {
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
    }
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: sr,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(path, spec).map_err(|e| e.to_string())?;
    for &s in stereo {
        let q = (s.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        w.write_sample(q).map_err(|e| e.to_string())?;
    }
    w.finalize().map_err(|e| e.to_string())
}

fn split_ms(stereo: &[f32]) -> (Vec<f32>, Vec<f32>) {
    let mut mid = Vec::with_capacity(stereo.len() / 2);
    let mut side = Vec::with_capacity(stereo.len() / 2);
    for lr in stereo.as_chunks::<2>().0 {
        mid.push(0.5 * (lr[0] + lr[1]));
        side.push(0.5 * (lr[0] - lr[1]));
    }
    (mid, side)
}

fn make_solo_project(project: &Project, target_idx: usize) -> Project {
    let mut p = project.clone();
    for (i, t) in p.tracks.iter_mut().enumerate() {
        if t.kind == TrackKind::Midi || t.kind == TrackKind::Audio {
            t.mute = i != target_idx;
        }
    }
    p
}

fn bench_project(proj_dir: &Path, wav_out_dir: &Path) -> Result<(), String> {
    let pj_path = proj_dir.join("project.json");
    let raw =
        std::fs::read_to_string(&pj_path).map_err(|e| format!("{}: {e}", pj_path.display()))?;
    let project: Project =
        serde_json::from_str(&raw).map_err(|e| format!("{}: {e}", pj_path.display()))?;
    let name = proj_dir
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("unknown");
    let true_bpm = project.tempo_map.events().first().map_or(120.0, |e| e.bpm);
    let (from, to) = pick_busy_window(&project);

    println!("\n======================================================================");
    println!(
        "Project: {}  (title='{}', true BPM={:.2}, window={:.1}s..{:.1}s)",
        name, project.meta.title, true_bpm, from, to
    );
    println!("======================================================================");

    let bank = glaux_engine::SampleBank::load(&project, proj_dir);
    let t0 = std::time::Instant::now();
    let stereo = glaux_engine::export::render_project_range(&project, SR, &bank, from, to)
        .map_err(|e| format!("render failed: {e}"))?;
    let wav_path = wav_out_dir.join(format!("{name}_mix.wav"));
    write_stereo_wav(&wav_path, &stereo, SR as u32)?;
    let (mid, side) = split_ms(&stereo);
    println!(
        "[Render] {:.1}s stereo -> {} ({:.2}s)",
        to - from,
        wav_path.display(),
        t0.elapsed().as_secs_f64()
    );

    // ---- Test 1: フルミックスからの自動譜起こし ----
    let t1 = std::time::Instant::now();
    let sk = recon::analyze(&mid, SR as f32, SkeletonOptions::default())?;
    let est_bpm = sk.bpm.unwrap_or(0.0);
    let bpm_ratio = if true_bpm > 0.0 {
        est_bpm / true_bpm
    } else {
        0.0
    };
    let bpm_err_norm = [1.0, 2.0, 0.5]
        .iter()
        .map(|&k| ((est_bpm / k - true_bpm) / true_bpm).abs() * 100.0)
        .fold(f64::INFINITY, f64::min);
    println!(
        "[Skeleton] est BPM={:.2} (ratio={:.3}x, norm_err={:.2}%), key={:?}, tuning={:+.1}c ({:.2}s)",
        est_bpm,
        bpm_ratio,
        bpm_err_norm,
        sk.key.as_ref().map(|k| &k.name),
        sk.tuning_cents,
        t1.elapsed().as_secs_f64()
    );

    let parts = vec![
        PartRequest {
            spec: PartSpec {
                name: "Drums".into(),
                kind: PartKind::Drums,
                program: None,
                role: None,
            },
            source: None,
            from_chords: false,
        },
        PartRequest {
            spec: PartSpec {
                name: "Bass".into(),
                kind: PartKind::Bass,
                program: Some(33),
                role: None,
            },
            source: None,
            from_chords: false,
        },
        PartRequest {
            spec: PartSpec {
                name: "Poly".into(),
                kind: PartKind::Poly,
                program: Some(0),
                role: None,
            },
            source: None,
            from_chords: false,
        },
        PartRequest {
            spec: PartSpec {
                name: "Melody".into(),
                kind: PartKind::Melody,
                program: Some(80),
                role: None,
            },
            source: None,
            from_chords: false,
        },
    ];
    let mix = MixAudio {
        mid: &mid,
        side: Some(&side),
        sample_rate: SR as f32,
    };
    let t2 = std::time::Instant::now();
    let est_parts = recon::transcribe_requests_legacy(&sk, &mix, &parts)?;
    let sounds = recon::part_sounds(
        &sk,
        &mid,
        SR as f32,
        &parts,
        &est_parts,
        None,
        &TimbreOptions::resolve(Some(true), None, &parts),
    );
    println!(
        "[FullMix Legacy (BasicPitch + notefit + CommonFate)] done in {:.2}s",
        t2.elapsed().as_secs_f64()
    );

    // 正解ノートをカテゴリ別に集計
    let mut truth_drums = Vec::new();
    let mut truth_bass = Vec::new();
    let mut truth_pitched = Vec::new();
    let mut truth_nonbass = Vec::new();
    for t in &project.tracks {
        let ns = collect_track_notes(&project, t, from, to);
        if ns.is_empty() {
            continue;
        }
        if is_drum_track(t) {
            truth_drums.extend(ns);
        } else {
            truth_pitched.extend(ns.iter().copied());
            if is_bass_track(t) {
                truth_bass.extend(ns);
            } else {
                truth_nonbass.extend(ns);
            }
        }
    }

    // 全体 Pitched (Bass + Poly + Melody)
    let mut est_pitched_all = Vec::new();
    for part in est_parts.iter().take(4).skip(1) {
        est_pitched_all.extend(part.iter().copied());
    }

    let m_drums = evaluate_notes(&truth_drums, &est_parts[0], 0.050);
    let m_bass = evaluate_notes(&truth_bass, &est_parts[1], 0.065);
    let m_poly = evaluate_notes(&truth_nonbass, &est_parts[2], 0.065);
    let m_mel = evaluate_notes(&truth_nonbass, &est_parts[3], 0.065);
    let m_all = evaluate_notes(&truth_pitched, &est_pitched_all, 0.065);

    let print_m = |label: &str, m: MatchMetrics, snd: Option<&str>| {
        let (op, or_, of1) = MatchMetrics::prf(m.tp_onset, m.n_est, m.n_truth);
        let (pp, pr, pf1) = MatchMetrics::prf(m.tp_pitch, m.n_est, m.n_truth);
        let (_, _, pcf1) = MatchMetrics::prf(m.tp_pc, m.n_est, m.n_truth);
        println!(
            "  {:<10} truth={:4} est={:4} | OnsetF1={:5.1}% | Pitch P/R/F1={:5.1}/{:5.1}/{:5.1}% | PC-F1={:5.1}% | octErr={:3} ghostFP={:3} | sound={}",
            label,
            m.n_truth,
            m.n_est,
            of1,
            pp,
            pr,
            pf1,
            pcf1,
            m.octave_errs,
            m.ghost_fp,
            snd.unwrap_or("-")
        );
        let _ = (op, or_);
    };

    let slabel = |i: usize| sounds[i].as_ref().map(|s| s.label());
    print_m("Drums", m_drums, slabel(0).as_deref());
    print_m("Bass", m_bass, slabel(1).as_deref());
    print_m("Poly", m_poly, slabel(2).as_deref());
    print_m("Melody", m_mel, slabel(3).as_deref());
    print_m("ALL-PITCH", m_all, None);

    // ---- Test 1B: YourMT3+ (純 Rust tract-onnx) による多楽器一括譜起こし比較 ----
    if glaux_ml::yourmt3::available() {
        let ty = std::time::Instant::now();
        match recon::transcribe_requests_yourmt3(&mix, &parts) {
            Ok((ymt_parts, ymt_progs)) => {
                println!(
                    "[FullMix YourMT3+ (Pure Rust tract-onnx)] done in {:.2}s, dom_progs={:?}",
                    ty.elapsed().as_secs_f64(),
                    ymt_progs
                );
                let mut ymt_pitched_all = Vec::new();
                for part in ymt_parts.iter().take(4).skip(1) {
                    ymt_pitched_all.extend(part.iter().copied());
                }
                let ym_drums = evaluate_notes(&truth_drums, &ymt_parts[0], 0.050);
                let ym_bass = evaluate_notes(&truth_bass, &ymt_parts[1], 0.065);
                let ym_poly = evaluate_notes(&truth_nonbass, &ymt_parts[2], 0.065);
                let ym_mel = evaluate_notes(&truth_nonbass, &ymt_parts[3], 0.065);
                let ym_all = evaluate_notes(&truth_pitched, &ymt_pitched_all, 0.065);
                print_m("YMT-Drums", ym_drums, None);
                print_m("YMT-Bass", ym_bass, None);
                print_m("YMT-Poly", ym_poly, None);
                print_m("YMT-Mel", ym_mel, None);
                print_m("YMT-ALL", ym_all, None);
            }
            Err(e) => println!("[FullMix YourMT3+] ERROR: {e}"),
        }
    }

    // 物理音源が選ばれたパートについて、物理逆問題（ゴースト除去＋奏法推定）の効果をフルミックス上で確認
    for (i, p) in parts.iter().enumerate() {
        if p.spec.kind == PartKind::Drums || est_parts[i].is_empty() {
            continue;
        }
        if let Some(snd) = &sounds[i] {
            if recon_physics::is_physical_instrument(&snd.device) {
                let (pnotes, _, _, sum) = recon_physics::analyze_physical_performance(
                    &est_parts[i],
                    &mid,
                    SR as f32,
                    sk.tuning_cents,
                    &snd.device,
                    &snd.effects,
                    false,
                );
                let after_raw: Vec<RawNote> = pnotes.iter().map(|pn| pn.note).collect();
                let truth_ref = if p.spec.kind == PartKind::Bass {
                    &truth_bass
                } else {
                    &truth_nonbass
                };
                let mb = evaluate_notes(truth_ref, &est_parts[i], 0.065);
                let ma = evaluate_notes(truth_ref, &after_raw, 0.065);
                let (_, _, bf1) = MatchMetrics::prf(mb.tp_pitch, mb.n_est, mb.n_truth);
                let (_, _, af1) = MatchMetrics::prf(ma.tp_pitch, ma.n_est, ma.n_truth);
                println!(
                    "  [Track R on {} ({})] pruned={} | PitchF1 {:5.1}% -> {:5.1}% | arts={:?}",
                    p.spec.name,
                    snd.label(),
                    sum.pruned_ghosts.len(),
                    bf1,
                    af1,
                    sum.articulation_counts
                );
            }
        }
    }

    // ---- Test 2: 代表トラック単体（ステム）からの譜起こし精度 ----
    // ノートが多い有音程トラックを最大 3 本選んで単体テスト
    let mut pitched_tracks: Vec<(usize, usize, bool)> = project
        .tracks
        .iter()
        .enumerate()
        .filter_map(|(i, t)| {
            if t.mute || t.kind != TrackKind::Midi || is_drum_track(t) {
                return None;
            }
            let ns = collect_track_notes(&project, t, from, to);
            if ns.len() < 12 {
                return None;
            }
            let has_arts = ns.iter().any(|n| n.art != Articulation::Normal);
            Some((i, ns.len(), has_arts))
        })
        .collect();
    // 奏法付きトラックを最優先、次にノート数順
    pitched_tracks.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| b.1.cmp(&a.1)));
    pitched_tracks.truncate(3);

    println!("[Stem Single-Track Transcription]");
    for (ti, _, _) in pitched_tracks {
        let trk = &project.tracks[ti];
        let truth = collect_track_notes(&project, trk, from, to);
        let solo_proj = make_solo_project(&project, ti);
        let Ok(st) = glaux_engine::export::render_project_range(&solo_proj, SR, &bank, from, to)
        else {
            continue;
        };
        let (smid, sside) = split_ms(&st);
        let pk = if is_bass_track(trk) {
            PartKind::Bass
        } else {
            // 同時発音が多ければ Poly、あるいは低音リフ (平均ピッチ < 55) は Melody の G3 下限に引っかかるため Poly
            let poly_cnt = truth
                .windows(2)
                .filter(|w| (w[1].start - w[0].start).abs() < 0.03)
                .count();
            let avg_pitch =
                truth.iter().map(|n| n.pitch as f64).sum::<f64>() / truth.len().max(1) as f64;
            if poly_cnt * 6 >= truth.len() || avg_pitch < 55.0 {
                PartKind::Poly
            } else {
                PartKind::Melody
            }
        };
        let req = vec![PartRequest {
            spec: PartSpec {
                name: trk.name.clone(),
                kind: pk,
                program: None,
                role: None,
            },
            source: None,
            from_chords: false,
        }];
        let smix = MixAudio {
            mid: &smid,
            side: Some(&sside),
            sample_rate: SR as f32,
        };
        let Ok(res) = recon::transcribe_requests_legacy(&sk, &smix, &req) else {
            continue;
        };
        let est = &res[0];
        let m = evaluate_notes(&truth, est, 0.065);
        let (pp, pr, pf1) = MatchMetrics::prf(m.tp_pitch, m.n_est, m.n_truth);
        let (_, _, pcf1) = MatchMetrics::prf(m.tp_pc, m.n_est, m.n_truth);
        let (_, _, of1) = MatchMetrics::prf(m.tp_onset, m.n_est, m.n_truth);
        let dev_tag = trk
            .device
            .as_ref()
            .map(|d| match &d.source {
                PluginSource::Builtin { name } => format!("builtin:{name}"),
                PluginSource::Sf2 { .. } => "sf2".into(),
                _ => "other".into(),
            })
            .unwrap_or_else(|| "none".into());
        println!(
            "  Stem {:<14} [{:<18} {:<6}] truth={:4} est={:4} | OnsetF1={:5.1}% | Pitch P/R/F1={:5.1}/{:5.1}/{:5.1}% | PC-F1={:5.1}% | octErr={:3}(+{}/-{}) ghostFP={:3}(12:{}/19:{}/24:{})",
            trk.name,
            dev_tag,
            format!("{pk:?}"),
            m.n_truth,
            m.n_est,
            of1,
            pp,
            pr,
            pf1,
            pcf1,
            m.octave_errs,
            m.oct_up,
            m.oct_down,
            m.ghost_fp,
            m.ghost_12,
            m.ghost_19,
            m.ghost_24
        );
        if glaux_ml::yourmt3::available() {
            if let Ok((yres, yprogs)) = recon::transcribe_requests_yourmt3(&smix, &req) {
                let ym = evaluate_notes(&truth, &yres[0], 0.065);
                let (ypp, ypr, ypf1) = MatchMetrics::prf(ym.tp_pitch, ym.n_est, ym.n_truth);
                let (_, _, ypcf1) = MatchMetrics::prf(ym.tp_pc, ym.n_est, ym.n_truth);
                let (_, _, yof1) = MatchMetrics::prf(ym.tp_onset, ym.n_est, ym.n_truth);
                println!(
                    "    -> YourMT3+     [prog={:<14}] truth={:4} est={:4} | OnsetF1={:5.1}% | Pitch P/R/F1={:5.1}/{:5.1}/{:5.1}% | PC-F1={:5.1}% | octErr={:3}(+{}/-{}) ghostFP={:3}(12:{}/19:{}/24:{})",
                    format!("{:?}", yprogs[0]),
                    ym.n_truth,
                    ym.n_est,
                    yof1,
                    ypp,
                    ypr,
                    ypf1,
                    ypcf1,
                    ym.octave_errs,
                    ym.oct_up,
                    ym.oct_down,
                    ym.ghost_fp,
                    ym.ghost_12,
                    ym.ghost_19,
                    ym.ghost_24
                );
            }
        }

        // ---- Test 3: 奏法付きトラック（例: StS1 Chug の PalmMute 等）に対する Out-of-Domain 物理逆推定 ----
        let truth_arts: BTreeMap<String, usize> = truth
            .iter()
            .filter(|n| n.art != Articulation::Normal)
            .fold(BTreeMap::new(), |mut acc, n| {
                *acc.entry(format!("{:?}", n.art)).or_insert(0) += 1;
                acc
            });
        if !truth_arts.is_empty() {
            // 歪み系トラックには electric_string + tube_amp 逆モデルを当ててクロスモデル検証！
            let has_dist = trk.effects.iter().any(|e| {
                matches!(&e.source, PluginSource::Builtin { name } if name == "distortion" || name == "tube_amp" || name == "saturation")
            });
            let mut inv_dev = Device::builtin("electric_string");
            inv_dev.params.insert(
                "model".into(),
                ParamValue::Enum(if is_bass_track(trk) {
                    "jazz_bass".into()
                } else {
                    "les_paul_humbucker".into()
                }),
            );
            let mut inv_fx = Vec::new();
            if has_dist {
                let mut amp = Effect::builtin(FxId::new(), "tube_amp");
                amp.params.insert(
                    "amp_model".into(),
                    ParamValue::Enum("modern_highgain".into()),
                );
                amp.params.insert("gain".into(), ParamValue::Float(0.70));
                amp.params
                    .insert("room".into(), ParamValue::Enum("dry_close".into()));
                inv_fx.push(amp);
            }
            // (a) 正解ノート時刻でのクロスモデル奏法逆推定（純粋な奏法判別力）
            let truth_raw: Vec<RawNote> = truth
                .iter()
                .map(|n| RawNote {
                    start: n.start,
                    end: n.end,
                    pitch: n.pitch,
                    vel: 100,
                })
                .collect();
            let (pnotes, _, _, sum) = recon_physics::analyze_physical_performance(
                &truth_raw, &smid, SR as f32, 0.0, &inv_dev, &inv_fx, true,
            );
            let mut art_exact = 0usize;
            let mut pm_tp = 0usize;
            let mut pm_fp = 0usize;
            let mut pm_fn = 0usize;
            for (t, p) in truth.iter().zip(&pnotes) {
                if t.art == p.articulation {
                    art_exact += 1;
                }
                match (
                    t.art == Articulation::PalmMute,
                    p.articulation == Articulation::PalmMute,
                ) {
                    (true, true) => pm_tp += 1,
                    (false, true) => pm_fp += 1,
                    (true, false) => pm_fn += 1,
                    _ => {}
                }
            }
            // 観測音声上での PalmMute vs Normal の実測減衰比を診断出力
            let note_decay = |n: &TruthNote| -> f32 {
                let s0 = (n.start * SR).round() as usize;
                let dur_s = (n.end - n.start).clamp(0.06, 0.45);
                let early_end = s0 + (dur_s * 0.35 * SR).round() as usize;
                let late_start = s0 + (dur_s * 0.55 * SR).round() as usize;
                let late_end = s0 + (dur_s * 0.95 * SR).round() as usize;
                let rms = |a: usize, b: usize| -> f32 {
                    let a = a.min(smid.len());
                    let b = b.min(smid.len());
                    if b <= a {
                        return 0.0;
                    }
                    let ss: f32 = smid[a..b].iter().map(|x| x * x).sum();
                    (ss / (b - a) as f32).sqrt()
                };
                let e = rms(s0, early_end).max(1e-6);
                let l = rms(late_start, late_end);
                l / e
            };
            let mut pm_dec: Vec<f32> = truth
                .iter()
                .filter(|n| n.art == Articulation::PalmMute)
                .map(note_decay)
                .collect();
            let mut nm_dec: Vec<f32> = truth
                .iter()
                .filter(|n| n.art == Articulation::Normal)
                .map(note_decay)
                .collect();
            pm_dec.sort_by(f32::total_cmp);
            nm_dec.sort_by(f32::total_cmp);
            if !pm_dec.is_empty() && !nm_dec.is_empty() {
                println!(
                    "    -> Acoustic Decay(late/early) median: PalmMute={:.3} (n={}) vs Normal={:.3} (n={})",
                    pm_dec[pm_dec.len() / 2],
                    pm_dec.len(),
                    nm_dec[nm_dec.len() / 2],
                    nm_dec.len()
                );
            }
            println!(
                "    -> Cross-Model Articulation (truth={truth_arts:?}): exact={}/{}, est={:?}, PalmMute(TP={pm_tp}, FP={pm_fp}, FN={pm_fn}), rig_loss={:.2?}=>{:.2?}",
                art_exact,
                truth.len().min(pnotes.len()),
                sum.articulation_counts,
                sum.rig_initial_loss,
                sum.rig_final_loss
            );
        }
    }

    Ok(())
}

fn main() {
    glaux_dsp::string_pool::init();
    let mut wav_out = std::env::temp_dir().join("glaux_bench_wavs");
    let mut targets = Vec::new();
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        if arg == "--wav-dir" {
            if let Some(d) = it.next() {
                wav_out = PathBuf::from(d);
            }
        } else {
            targets.push(PathBuf::from(arg));
        }
    }

    if targets.is_empty() {
        eprintln!(
            "使い方: cargo run --release --example bench_music_projects -p glaux-mcp -- [--wav-dir DIR] <project.glaux> ..."
        );
        return;
    }

    for dir in targets {
        if !dir.exists() {
            eprintln!("Skip missing: {}", dir.display());
            continue;
        }
        if let Err(e) = bench_project(&dir, &wav_out) {
            eprintln!("ERROR {}: {e}", dir.display());
        }
    }
}
