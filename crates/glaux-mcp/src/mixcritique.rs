//! 音と混ぜ具合の点検(MCP の critique_mix)。エンジンの測定([`glaux_engine::mixcheck`])と、
//! つまみの設定から分かること(止まった音・広げられるユニゾン・空間が無い)から、指摘と直し方を組み立てる。
//!
//! 指摘は `{severity: warn | info, kind, track?, message, fix?}`。fix は直し方の道具と引数の案
//! (`{tool, args}`)か、文章の案(`hint`)。warn は直した方がよいもの、info は好みで検討するもの。
//! ジャンルの目安([`glaux_engine::genre`])があれば、それに合わせて見る所と基準を変える(無ければ従来の基準)。

use glaux_core::{ParamValue, PluginSource, Project, Track, TrackKind};
use glaux_engine::distortion::{HARD_CLIP_RUN, SUB_THD_BAD_PCT};
use glaux_engine::genre::GenreProfile;
use glaux_engine::mixcheck::MixCheck;
use serde_json::{json, Value};

/// キックとベースの低域を「打ち消し合っている」とみなす、重なりの割合の下限と、相関の上限
const PHASE_MIN_OVERLAP: f64 = 0.3;
const PHASE_BAD_CORR: f64 = -0.15;

/// 曲の頭からの秒 → "小節:拍"(1 始まり)
pub fn bar_beat(project: &Project, secs: f64) -> String {
    let tick = project.tempo_map.seconds_to_tick_f64(secs).max(0.0) as u64;
    let grid = glaux_core::arrange::bar_grid(project, tick + 1);
    let k = grid.partition_point(|(s, _)| *s <= tick).saturating_sub(1);
    let (start, _) = grid.get(k).copied().unwrap_or((0, 3840));
    let den = project
        .time_sig_map
        .iter()
        .filter(|s| s.tick.0 <= start)
        .max_by_key(|s| s.tick)
        .map_or(4, |s| s.den.max(1)) as f64;
    let beat = (tick - start) as f64 / (3840.0 / den) + 1.0;
    format!("{}:{}", k + 1, (beat * 10.0).round() / 10.0)
}

fn num(t: &Track, name: &str) -> Option<f64> {
    t.device
        .as_ref()?
        .params
        .get(name)
        .and_then(ParamValue::as_f64)
}

fn builtin(t: &Track) -> Option<&str> {
    match &t.device.as_ref()?.source {
        PluginSource::Builtin { name } => Some(name.as_str()),
        _ => None,
    }
}

/// ベースらしいトラックか(名前・低い音)
fn is_bassy(t: &Track) -> bool {
    let n = t.name.to_lowercase();
    if n.contains("bass") || n.contains("ベース") || n.contains("sub") || n.contains("サブ") {
        return true;
    }
    let mut p: Vec<u8> = t
        .clips
        .iter()
        .filter_map(|c| c.notes())
        .flat_map(|ns| ns.iter().map(|n| n.pitch))
        .collect();
    p.sort_unstable();
    p.get(p.len() / 2).is_some_and(|m| *m < 48)
}

/// 平均の音の長さ(tick)
fn mean_note_len(t: &Track) -> f64 {
    let ls: Vec<u64> = t
        .clips
        .iter()
        .filter_map(|c| c.notes())
        .flat_map(|ns| ns.iter().map(|n| n.dur.0))
        .collect();
    if ls.is_empty() {
        0.0
    } else {
        ls.iter().sum::<u64>() as f64 / ls.len() as f64
    }
}

/// 測定と設定から指摘を組み立てる。`kick`・`bass` は低域の重なりを測ったトラック。
/// `genre` を渡すと、そのジャンルの目安(潰し具合・帯域の割合・刺さり)で見る。`sub_thd_pct` はベースの
/// エフェクトにサブの試験音を通した歪み率(低域を厚くするジャンルのときだけ測る)
pub fn findings(
    project: &Project,
    check: &MixCheck,
    kick: Option<&Track>,
    bass: Option<&Track>,
    genre: Option<&GenreProfile>,
    sub_thd_pct: Option<f64>,
) -> Vec<Value> {
    let mut out = Vec::new();
    let track_by_id = |id: &str| project.tracks.iter().find(|t| t.id.to_string() == id);

    // ---- トラックごと(描き出しの測定) ----
    for c in &check.tracks {
        let Some(t) = track_by_id(&c.track_id) else {
            continue;
        };
        if let Some(db) = c.low_side_to_mid_db {
            // −6dB を超えたら直した方がよい。−12〜−6dB は、生楽器のステレオ録音やホールの響きなら自然なので好みで
            if db > -12.0 {
                let severity = if db > -6.0 { "warn" } else { "info" };
                let msg = format!(
                    "「{}」の低域(150Hz 以下)が左右に広がっている(左右の差が中央の {db:.0}dB)。モノで聴くと減り、クラブでは低音が揺れる",
                    t.name
                );
                let synth_spread = num(t, "spread").unwrap_or(0.0) > 0.0;
                out.push(json!({
                    "severity": severity,
                    "kind": "wide_low_end",
                    "track": t.name,
                    "track_id": t.id.to_string(),
                    "message": msg,
                    "fix": if synth_spread && is_bassy(t) {
                        json!({ "tool": "apply_commands", "args": { "commands": [
                            { "op": "set_param", "track": t.id.to_string(), "path": "device/spread", "value": 0.0 }
                        ], "label": "ベースの広がりを止める" }, "hint": "ベースは spread 0(低域は中央に)" })
                    } else {
                        json!({ "tool": "apply_commands", "args": { "commands": [
                            { "op": "add_effect", "track": t.id.to_string(),
                              "effect": { "type": "builtin", "name": "width", "params": { "width": 1.0, "mono_below_hz": 150.0 } } }
                        ], "label": "低域をモノに" }, "hint": "width の mono_below_hz 120〜150 で低域だけ中央に" })
                    },
                }));
            }
        }
        if !c.abrupt_starts.is_empty() || !c.abrupt_ends.is_empty() {
            let at: Vec<String> = c
                .abrupt_starts
                .iter()
                .chain(&c.abrupt_ends)
                .take(4)
                .map(|s| bar_beat(project, *s))
                .collect();
            let (what, fix) = match (t.kind, builtin(t)) {
                (TrackKind::Audio, _) => (
                    "音声クリップの頭・終わりが切れている",
                    json!({ "hint": "クリップの頭と終わりに数 ms のフェード(fade_in_ms・fade_out_ms)" }),
                ),
                (_, Some("subtractive" | "wavetable" | "fm")) => (
                    "立ち上がり・離しが速すぎる",
                    json!({ "tool": "apply_commands", "args": { "commands": [
                        { "op": "set_param", "track": t.id.to_string(), "path": "device/attack", "value": 0.004 },
                        { "op": "set_param", "track": t.id.to_string(), "path": "device/release", "value": 0.03 }
                    ], "label": "クリックを消す" }, "hint": "attack 3〜5ms、release 20ms 以上" }),
                ),
                _ => (
                    "音の頭・終わりが段差になっている",
                    json!({ "hint": "サンプルの頭の無音を詰めすぎていないか、release を長く" }),
                ),
            };
            out.push(json!({
                "severity": "warn",
                "kind": "clicks",
                "track": t.name,
                "track_id": t.id.to_string(),
                "message": format!(
                    "「{}」で音の頭 {} か所・終わり {} か所にクリック(プツッという音)。{what}。例: {}",
                    t.name, c.abrupt_starts.len(), c.abrupt_ends.len(), at.join("、")
                ),
                "fix": fix,
            }));
        }
    }

    // ---- キックとベース ----
    if let (Some(k), Some(b), Some(ov)) = (kick, bass, check.kick_bass_overlap) {
        let separated = b.effects.iter().any(|e| {
            // プラグインは、外部サイドチェインにキックを選んでいれば沈めているとみなす
            let ducks = match &e.source {
                PluginSource::Builtin { name } => name == "sidechain" || name == "dynamic_eq",
                PluginSource::Clap { .. } => true,
                _ => false,
            };
            ducks && e.sidechain_source() == Some(k.id.as_str())
        });
        if ov >= 0.5 && !separated {
            out.push(json!({
                "severity": "warn",
                "kind": "kick_bass",
                "track": b.name,
                "track_id": b.id.to_string(),
                "message": format!(
                    "キック「{}」が鳴る時間の {:.0}% で、ベース「{}」も 40〜120Hz で強く鳴っている(低音がぶつかって濁る・音圧が出ない)",
                    k.name, ov * 100.0, b.name
                ),
                "fix": { "tool": "apply_recipe", "args": { "recipe": "kick_bass", "kick": k.id.to_string(), "bass": b.id.to_string() },
                         "hint": "ベースをキックで沈める(サイドチェイン)か、キックの音程を主音に合わせる" },
            }));
        }
        // 同時に鳴っている間の波形の向き。逆向きなら、音量を上げても低音が出ない
        if let Some(corr) = check.kick_bass_phase_corr {
            if ov >= PHASE_MIN_OVERLAP && corr < PHASE_BAD_CORR {
                let tune = if builtin(k) == Some("drum") {
                    "device/kick_tune を ±1〜2 半音"
                } else {
                    "キックの音程を ±1〜2 半音"
                };
                out.push(json!({
                    "severity": if corr < -0.4 { "warn" } else { "info" },
                    "kind": "kick_bass_phase",
                    "track": b.name,
                    "track_id": b.id.to_string(),
                    "message": format!(
                        "キック「{}」とベース「{}」の低域(40〜120 Hz)が逆相で打ち消し合っている(相関 {corr:.2}、キックの {:.0}% の時間で重なる。上げても低音が太くならない)",
                        k.name, b.name, ov * 100.0
                    ),
                    "fix": { "tool": "apply_recipe", "args": { "recipe": "kick_bass", "kick": k.id.to_string(), "bass": b.id.to_string() },
                             "hint": format!(
                                 "どれか 1 つ: (1) キックが鳴る間だけベースを沈める(サイドチェイン) (2) {tune}動かす (3) ベースの音の頭を 5〜10ms(10〜20 tick)後ろへ (4) ベースの eq の hp_freq を 30〜45 Hz で動かす(位相が回る)。直したら critique_mix で相関を測り直す"
                             ) },
                }));
            }
        }
    }

    // ---- 潰れ(打楽器のクレスト。歪ませるジャンルでは、低いのが普通なので基準を下げる) ----
    let drum_crest_min = genre.map_or(9.0, |g| g.drum_crest_min_db);
    for c in &check.tracks {
        let Some(t) = track_by_id(&c.track_id) else {
            continue;
        };
        if crate::recipes::is_drum(t)
            && c.peak_db > -40.0
            && c.crest_db > 0.0
            && c.crest_db < drum_crest_min
        {
            out.push(json!({
                "severity": "info",
                "kind": "squashed_drums",
                "track": t.name,
                "track_id": t.id.to_string(),
                "message": format!("「{}」のクレスト(ピーク − RMS)が {:.1} dB(打楽器はふつう 12 以上。音の頭が潰れて前に出ない)", t.name, c.crest_db),
                "fix": { "tool": "check_distortion", "args": { "track_id": t.id.to_string() },
                         "hint": "歪み・コンプ・リミッタを弱める(コンプは attack を 10〜30ms に)。check_distortion で、エフェクトを外した音と比べる" },
            }));
        }
    }

    let mix = &check.mix;
    // ---- 歪ませるジャンル: 低いクレストの代わりに、事故の張り付きを見る ----
    if genre.is_some_and(|g| g.heavy) {
        for c in check
            .tracks
            .iter()
            .filter(|c| c.max_consecutive_clips >= HARD_CLIP_RUN)
        {
            out.push(json!({
                "severity": "warn",
                "kind": "track_clipping",
                "track": c.name,
                "track_id": c.track_id,
                "message": format!(
                    "「{}」が 0 dBFS に {} サンプル続けて張り付いている(ピーク {:+.1} dBFS。狙った歪みと別の、硬い音割れ)",
                    c.name, c.max_consecutive_clips, c.peak_db
                ),
                "fix": { "tool": "check_distortion", "args": { "track_id": c.track_id },
                         "hint": "歪みの深さはそのままで、最後のエフェクトの出力(level_db など)か音源の gain_db を下げる" },
            }));
        }
    }
    // ---- 低域を厚くするジャンル: 量ではなく、左右の位相とサブの割れを見る ----
    if genre.is_some_and(|g| g.thick_low) {
        let corr = mix.stereo.low_correlation;
        if mix.band_energy.low >= 0.3 && corr < 0.8 {
            out.push(json!({
                "severity": "warn",
                "kind": "low_phase",
                "message": format!("250Hz 以下の左右の相関が {corr:.2}(厚い低域は 0.9 以上がほしい。クラブ・モノで低音が痩せる)"),
                "fix": { "hint": "ベースの spread・chorus を止めるか、width の mono_below_hz を 120〜150 に。サブは中央の別トラックで" },
            }));
        }
        if let (Some(b), Some(thd)) = (bass, sub_thd_pct.filter(|v| *v >= SUB_THD_BAD_PCT)) {
            // サブを担っていないベース(中域だけの層)なら、割れていても土台は消えない
            let carries_sub = check
                .tracks
                .iter()
                .any(|c| c.track_id == b.id.to_string() && c.low_share >= 0.3);
            out.push(json!({
                "severity": if carries_sub { "warn" } else { "info" },
                "kind": "sub_distortion",
                "track": b.name,
                "track_id": b.id.to_string(),
                "message": format!("「{}」のエフェクトがサブ(50Hz)を {thd:.0}% 歪ませている(土台が倍音に化けて、低音の芯が細くなる)", b.name),
                "fix": { "tool": "check_distortion", "args": { "track_id": b.id.to_string() },
                         "hint": "distortion の low_cut を 80〜150 に(低域を歪ませずに通す)か、サブを別のトラックに分ける" },
            }));
        }
    }

    // ---- 曲全体 ----
    if let Some(mc) = &mix.master_clip {
        if mc.max_reduction_db >= 1.0 || mc.pre_clip_peak_db > 0.0 {
            out.push(json!({
                "severity": "warn",
                "kind": "master_clip",
                "message": format!(
                    "マスターの最後のクリップ防止で最大 {:.1} dB 押さえ込まれている(防止の前のピーク {:+.1} dBFS、時間の {:.1}%)。ピークが潰れて歪む",
                    mc.max_reduction_db, mc.pre_clip_peak_db, mc.engaged_ratio * 100.0
                ),
                "fix": { "tool": "master_mix", "args": {}, "hint": "マスターの音量か、大きいトラックの音量を下げる。音圧が要るなら master_mix の limiter で(クリップ防止に頼らない)" },
            }));
        }
    }
    if let Some(g) = genre {
        let label = g.label;
        let plr_min = g.plr_min_db;
        if mix.plr_db.is_finite() && mix.plr_db < plr_min {
            out.push(json!({
                "severity": if mix.plr_db < plr_min - 2.0 { "warn" } else { "info" },
                "kind": "genre_plr",
                "message": format!("PLR が {:.1} dB({label}の目安は {plr_min:.1} 以上。下回ると潰しすぎで、正規化される配信では小さく聞こえる)", mix.plr_db),
                "fix": { "hint": "マスターのリミッタ・クリッパの量を減らす(input_db・drive を下げる)。check_distortion で潰れの元を探す" },
            }));
        } else {
            // 曲全体の PLR は足りていても、いちばん詰まった所・平均の大きさでは潰れていることがある
            let psr = mix.psr_min_db.filter(|v| *v < g.psr_min_db);
            let crest = Some(mix.crest_factor_db).filter(|v| *v > 0.0 && *v < g.crest_db.0);
            let what = match (psr, crest) {
                (Some(v), _) => Some(format!(
                    "いちばん詰まった所の PSR が {v:.1} dB({label}の目安は {:.1} 以上)",
                    g.psr_min_db
                )),
                (None, Some(v)) => Some(format!(
                    "クレストが {v:.1} dB({label}の目安は {:.0} 以上)",
                    g.crest_db.0
                )),
                _ => None,
            };
            if let Some(what) = what {
                out.push(json!({
                    "severity": "info",
                    "kind": "genre_dynamics",
                    "message": format!("{what}。山が平らで、強弱が聞こえにくい"),
                    "fix": { "hint": "盛り上がる所のリミッタ・コンプの掛かりを浅くする。analyze_audio の short_term_lufs で詰まった所を探す" },
                }));
            }
        }
        let (lo, hi) = g.low;
        let low = mix.band_energy.low;
        if low < lo || low > hi {
            out.push(json!({
                "severity": "info",
                "kind": "genre_low",
                "message": format!(
                    "250Hz 以下の割合が {:.2}({label}の目安は {lo:.2}〜{hi:.2}。{})",
                    low,
                    if low < lo { "低音が足りず軽い" } else { "低音が多くこもる・ほかが埋もれる" }
                ),
                "fix": { "hint": if low < lo { "キック・ベースを上げるか、ベースに倍音(saturation)を足す" } else { "ベース以外にハイパス、ベースとキックの重なりを sidechain で" } },
            }));
        }
        let (lo, hi) = g.mid;
        let mid = mix.band_energy.mid;
        if mid < lo || mid > hi {
            out.push(json!({
                "severity": "info",
                "kind": "genre_mid",
                "message": format!(
                    "250Hz〜4kHz の割合が {mid:.2}({label}の目安は {lo:.2}〜{hi:.2}。{})",
                    if mid < lo { "メロディ・コード・ベースの倍音が奥に引っ込む" } else { "中域に固まって狭い" }
                ),
                "fix": { "hint": if mid < lo { "主役の音を上げるか、ベースに倍音を足す(saturation・multiband の upward)" } else { "中域の重なるパートの音域・定位をずらすか、EQ で譲る" } },
            }));
        }
        let (lo, hi) = g.high;
        let high = mix.band_energy.high;
        if high < lo || high > hi {
            out.push(json!({
                "severity": "info",
                "kind": "genre_high",
                "message": format!(
                    "4kHz より上の割合が {high:.2}({label}の目安は {lo:.2}〜{hi:.2}。{})",
                    if high < lo { "こもって抜けない" } else { "シャリついて疲れる" }
                ),
                "fix": { "hint": if high < lo { "ハット・シンバルを上げるか、マスターの EQ で 8kHz から上を +1〜2dB" } else { "ハット・ノイズ・歪みの高域を EQ・lowpass で抑える" } },
            }));
        }
    }
    if mix.true_peak_dbtp > -1.0 {
        out.push(json!({
            "severity": "warn",
            "kind": "true_peak",
            "message": format!("True Peak が {:.1} dBTP(-1 を超えると配信の変換で歪む)", mix.true_peak_dbtp),
            "fix": { "tool": "master_mix", "args": {}, "hint": "マスターに limiter(ceiling -1)か master_mix" },
        }));
    }
    if mix.stereo.mono_loudness_change_db < -2.5 {
        out.push(json!({
            "severity": "warn",
            "kind": "mono_compat",
            "message": format!(
                "モノで聴くと {:.1}dB 小さくなる(左右で打ち消し合う成分が多い。スマホ・店内放送で痩せる)",
                mix.stereo.mono_loudness_change_db
            ),
            "fix": { "hint": "広げすぎの音(spread・width・chorus)を控えめに、逆相の重なりを確かめる" },
        }));
    }
    let dev = |lo: u32, hi: u32| {
        mix.tonal_balance
            .deviations
            .iter()
            .filter(|(hz, _)| (lo..=hi).contains(hz))
            .map(|(_, d)| *d)
            .fold(f64::MIN, f64::max)
    };
    // 歪ませるジャンルは、耳に痛い 3〜5kHz の突出を厳しめに見る
    let ((harsh_lo, harsh_hi), harsh_max) =
        genre.map_or(((2000, 5000), 4.0), |g| (g.harsh_hz, g.harsh_max_db));
    let harsh = dev(harsh_lo, harsh_hi);
    if harsh > harsh_max {
        // 高域の多いトラックを疑う
        let suspect = check
            .tracks
            .iter()
            .filter(|c| c.peak_db > -40.0)
            .filter_map(|c| track_by_id(&c.track_id))
            .max_by(|a, b| centroid(check, a).total_cmp(&centroid(check, b)));
        out.push(json!({
            "severity": "warn",
            "kind": "harsh",
            "track": suspect.map(|t| t.name.clone()),
            "message": format!("{}〜5kHz が全体の傾きより {harsh:.1}dB 出ている(耳に痛い・疲れる)", harsh_lo / 1000),
            "fix": match suspect {
                Some(t) => json!({ "tool": "apply_commands", "args": { "commands": [
                    { "op": "add_effect", "track": t.id.to_string(), "effect": { "type": "builtin", "name": "resonance" } }
                ], "label": "刺さる共鳴を抑える" }, "hint": format!("「{}」に resonance(共鳴抑制)か、EQ で 3kHz 付近を -2〜3dB", t.name) }),
                None => json!({ "hint": "刺さるトラックに resonance か、EQ で 3kHz 付近を下げる" }),
            },
        }));
    }
    let mud = dev(200, 400);
    if mud > 4.0 {
        out.push(json!({
            "severity": "info",
            "kind": "muddy",
            "message": format!("200〜400Hz が全体の傾きより {mud:.1}dB 出ている(こもり・濁り)"),
            "fix": { "hint": "パッド・ギター・ピアノの 250〜400Hz を EQ で -2〜3dB、ベース以外にハイパス" },
        }));
    }
    for m in check.masking.iter().take(3) {
        out.push(json!({
            "severity": "info",
            "kind": "masking",
            "track": m.track,
            "message": format!(
                "「{}」の {}〜{}Hz が「{}」に隠れている(時間の {:.0}%)",
                m.track, m.band_hz.0, m.band_hz.1, m.masked_by, m.time_ratio * 100.0
            ),
            "fix": { "hint": format!("「{}」のその帯域を EQ で -{:.1}dB、または片方の音域・定位をずらす", m.masked_by, m.suggest_cut_db) },
        }));
    }

    // ---- 設定から分かること(止まった音・空間) ----
    for t in &project.tracks {
        let Some(name) = builtin(t) else { continue };
        if !matches!(name, "subtractive" | "wavetable") || t.kind == TrackKind::Bus {
            continue;
        }
        let unison = num(t, "unison").unwrap_or(1.0);
        let spread = num(t, "spread").unwrap_or(0.0);
        if unison >= 3.0 && spread == 0.0 && !is_bassy(t) {
            out.push(json!({
                "severity": "info",
                "kind": "narrow_unison",
                "track": t.name,
                "track_id": t.id.to_string(),
                "message": format!("「{}」はユニゾン {} 声だが中央に重なっている(広げると厚みが増す。モノでは変わらない)", t.name, unison),
                "fix": { "tool": "apply_commands", "args": { "commands": [
                    { "op": "set_param", "track": t.id.to_string(), "path": "device/spread", "value": 0.6 }
                ], "label": "ユニゾンを広げる" } },
            }));
        }
        let moving = num(t, "analog").unwrap_or(0.0) > 0.0
            || num(t, "lfo1_depth").unwrap_or(0.0) > 0.0
            || num(t, "lfo2_depth").unwrap_or(0.0) > 0.0
            || !t.modulators.is_empty()
            || t.automation.iter().any(|l| l.points.len() > 1);
        if !moving && mean_note_len(t) >= glaux_core::PPQ as f64 * 2.0 {
            out.push(json!({
                "severity": "info",
                "kind": "static_sound",
                "track": t.name,
                "track_id": t.id.to_string(),
                "message": format!("「{}」の長い音がまったく動かない(止まった音は打ち込みっぽく聞こえる)", t.name),
                "fix": { "tool": "apply_commands", "args": { "commands": [
                    { "op": "set_param", "track": t.id.to_string(), "path": "device/analog", "value": 0.3 }
                ], "label": "揺らぎを足す" }, "hint": "analog 0.2〜0.4、ゆっくりした LFO(cutoff 0.2Hz・深さ 0.15)、modulate" },
            }));
        }
    }
    let playing: Vec<&Track> = project
        .tracks
        .iter()
        .filter(|t| {
            t.kind != TrackKind::Bus
                && !t.reference
                && t.clips
                    .iter()
                    .any(|c| c.notes().is_none_or(|n| !n.is_empty()))
        })
        .collect();
    let has_space = project.tracks.iter().any(|t| {
        t.effects.iter().any(|e| {
            matches!(&e.source, PluginSource::Builtin { name } if name == "reverb" || name == "convolution" || name == "delay")
        })
    });
    if playing.len() >= 3 && !has_space {
        out.push(json!({
            "severity": "info",
            "kind": "no_space",
            "message": "どのトラックにもリバーブ・ディレイが無い(音が近く平面的に聞こえる)",
            "fix": { "tool": "apply_recipe", "args": { "recipe": "send_reverb", "tracks": playing.iter().filter(|t| !crate::recipes::is_drum(t)).map(|t| t.id.to_string()).collect::<Vec<_>>() } },
        }));
    }
    out.sort_by_key(|f| if f["severity"] == "warn" { 0 } else { 1 });
    out
}

/// トラックのスペクトルの重心(高いほど刺さりやすい)
fn centroid(check: &MixCheck, t: &Track) -> f64 {
    check
        .tracks
        .iter()
        .find(|c| c.track_id == t.id.to_string())
        .map_or(f64::MIN, |c| c.centroid_hz)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bar_beat_counts_from_one() {
        let p = Project::new("t");
        // 120 BPM: 2 秒 = 4 拍 = 2 小節目の頭
        assert_eq!(bar_beat(&p, 0.0), "1:1");
        assert_eq!(bar_beat(&p, 2.0), "2:1");
        assert_eq!(bar_beat(&p, 2.75), "2:2.5");
    }

    /// 指摘の種類と重さだけを取り出す
    fn kinds(v: &[Value]) -> Vec<(String, String)> {
        v.iter()
            .map(|f| {
                let get = |k: &str| f[k].as_str().unwrap_or_default().to_owned();
                (get("kind"), get("severity"))
            })
            .collect()
    }

    /// キックとベースの低域が逆相なら、重なっているときだけ、打ち消しの指摘と直し方を出す
    #[test]
    fn opposite_kick_and_bass_phase_is_pointed_out() {
        let (p, mut check) = crushed();
        let mut find = |overlap: f64, corr: Option<f64>| {
            check.kick_bass_overlap = Some(overlap);
            check.kick_bass_phase_corr = corr;
            findings(
                &p,
                &check,
                Some(&p.tracks[0]),
                Some(&p.tracks[1]),
                None,
                None,
            )
            .into_iter()
            .find(|f| f["kind"] == "kick_bass_phase")
        };
        let bad = find(0.8, Some(-0.7)).expect("逆相は指摘する");
        assert_eq!(bad["severity"], "warn");
        assert_eq!(bad["track_id"], json!(p.tracks[1].id.to_string()));
        assert_eq!(bad["fix"]["tool"], "apply_recipe");
        assert_eq!(
            bad["fix"]["args"]["kick"],
            json!(p.tracks[0].id.to_string())
        );
        let hint = bad["fix"]["hint"].as_str().unwrap();
        assert!(hint.contains("kick_tune") && !hint.contains("  "), "{hint}");
        assert_eq!(find(0.8, Some(-0.25)).unwrap()["severity"], "info");
        // 正相・ほぼ無関係・重なりが短い・測れないときは何も言わない
        for (overlap, corr) in [
            (0.8, Some(0.9)),
            (0.8, Some(-0.05)),
            (0.1, Some(-0.9)),
            (0.8, None),
        ] {
            assert!(find(overlap, corr).is_none(), "{overlap} {corr:?}");
        }
    }

    /// 強く歪ませて潰したベースとドラムの曲(ピークは 0 dBFS の手前)
    fn crushed() -> (Project, MixCheck) {
        use glaux_core::{Clip, ClipId, Device, Effect, FxId, NoteId, Tick, TrackId};
        let mut p = Project::new("t");
        for (name, device, pitch, drive) in [
            ("Drums", "drum", 36u8, 24.0),
            ("Bass", "subtractive", 33, 30.0),
        ] {
            let mut t = Track::new(TrackId::new(), name, TrackKind::Midi);
            t.device = Some(Device::builtin(device));
            let mut fx = Effect::builtin(FxId::new(), "clipper");
            fx.params
                .insert("drive_db".into(), ParamValue::Float(drive));
            fx.params
                .insert("mode".into(), ParamValue::Enum("hard".into()));
            fx.params
                .insert("ceiling_db".into(), ParamValue::Float(-9.0));
            t.effects.push(fx);
            let mut clip = Clip::new_midi(ClipId::new(), name, Tick(0), Tick(15_360));
            clip.notes_mut().unwrap().extend((0..32u64).map(|i| {
                serde_json::from_value::<glaux_core::Note>(json!({
                    "id": NoteId::new(), "pos": i * 480, "dur": 440, "pitch": pitch, "vel": 120
                }))
                .unwrap()
            }));
            t.clips.push(clip);
            p.tracks.push(t);
        }
        let check = glaux_engine::mixcheck::check_mix(
            &p,
            None,
            &glaux_engine::SampleBank::default(),
            &[],
            None,
            None,
        )
        .unwrap();
        (p, check)
    }

    /// 同じ潰れた音でも、ジャズなら warn、ダブステップなら潰れを責めない。ジャンル無しは従来の指摘だけ
    #[test]
    fn crushed_sound_is_judged_by_the_genre() {
        let (p, mut check) = crushed();
        check.mix.plr_db = 5.5;
        check.mix.psr_min_db = Some(5.0);
        check.mix.crest_factor_db = 5.5;
        for c in &mut check.tracks {
            c.crest_db = 6.0;
        }
        let of = |g: Option<&str>| {
            let g = g.map(|g| glaux_engine::genre::profile(g).unwrap());
            kinds(&findings(&p, &check, None, None, g, None))
        };
        let has = |v: &[(String, String)], k: &str, s: &str| v.iter().any(|x| x.0 == k && x.1 == s);
        for g in ["dubstep", "industrial", "metal"] {
            let v = of(Some(g));
            let about_dynamics = ["genre_plr", "genre_dynamics", "squashed_drums"];
            assert!(
                !v.iter().any(|x| about_dynamics.contains(&x.0.as_str())),
                "{g}: {v:?}"
            );
        }
        for g in ["jazz", "classical", "ambient"] {
            let v = of(Some(g));
            assert!(has(&v, "genre_plr", "warn"), "{g}: {v:?}");
            assert!(has(&v, "squashed_drums", "info"), "{g}: {v:?}");
        }
        // ジャンル無し: ジャンルの指摘は出ず、打楽器の潰れは従来どおり
        let v = of(None);
        assert!(!v.iter().any(|x| x.0.starts_with("genre_")), "{v:?}");
        assert!(has(&v, "squashed_drums", "info"), "{v:?}");
        // PLR は足りても、いちばん詰まった所で潰れていれば言う
        check.mix.plr_db = 13.0;
        check.mix.crest_factor_db = 13.0;
        let jazz = glaux_engine::genre::profile("jazz");
        let v = kinds(&findings(&p, &check, None, None, jazz, None));
        assert!(has(&v, "genre_dynamics", "info"), "{v:?}");
        assert!(!v.iter().any(|x| x.0 == "genre_plr"), "{v:?}");
    }

    /// 歪ませるジャンルでは、代わりに張り付き・3〜5kHz の突出・サブの割れ・低域の位相を見る
    #[test]
    fn heavy_genres_watch_clipping_harshness_and_subs() {
        let (p, mut check) = crushed();
        check.tracks[1].max_consecutive_clips = 40;
        check.tracks[1].low_share = 0.8;
        check.mix.stereo.low_correlation = 0.5;
        check.mix.band_energy = glaux_engine::analyze::BandEnergy {
            low: 0.62,
            mid: 0.34,
            high: 0.04,
        };
        check.mix.tonal_balance.deviations = vec![(4000, 3.5)];
        let bass = Some(&p.tracks[1]);
        let of = |g: Option<&str>| {
            let g = g.map(|g| glaux_engine::genre::profile(g).unwrap());
            kinds(&findings(&p, &check, None, bass, g, Some(60.0)))
        };
        let has = |v: &[(String, String)], k: &str| v.iter().any(|x| x.0 == k && x.1 == "warn");
        let v = of(Some("dubstep"));
        for k in ["track_clipping", "harsh", "low_phase", "sub_distortion"] {
            assert!(has(&v, k), "{k}: {v:?}");
        }
        // 厚い低域そのものは責めない。ポップスなら多すぎる
        assert!(!v.iter().any(|x| x.0 == "genre_low"), "{v:?}");
        assert!(of(Some("pop")).iter().any(|x| x.0 == "genre_low"));
        // 従来の基準では、どれも出ない(3.5dB の出っ張りは 4dB まで許す)
        let v = of(None);
        for k in ["track_clipping", "harsh", "low_phase", "sub_distortion"] {
            assert!(!v.iter().any(|x| x.0 == k), "{k}: {v:?}");
        }
        // メタルはサブの確かめをしない(低域を厚くするジャンルではない)が、張り付きは見る
        let v = of(Some("metal"));
        assert!(has(&v, "track_clipping") && !has(&v, "sub_distortion"));
    }
}
