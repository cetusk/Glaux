//! 課題ごとの達成条件。しきい値は「頼んだことができているか」を見るためのもので、良し悪しの細かい差は聴いて比べる。

use super::report::Check;
use super::scenarios::{BAR, EIGHTH, RIFF, VOICE_MELODY};
use super::score::{
    brightness_motion, common_len, focus, is_drum, need, notes_kept, sounds, tone, track, want,
    Evidence, Sound,
};
use anyhow::{bail, Result};
use glaux_core::{
    ClipContent, Device, ParamPath, ParamValue, PluginSource, Tick, Track, TrackKind, PPQ,
};

/// 達成条件を調べる
pub async fn checks(id: &str, ev: &Evidence<'_>) -> Result<Vec<Check>> {
    Ok(match id {
        "chords_pop" => chords_pop(ev),
        "drums_groove" => drums_groove(ev),
        "bass_modal" => bass_modal(ev),
        "melody_arc" => melody_arc(ev),
        "sound_wobble" => sound_wobble(ev).await,
        "sound_industrial" => sound_industrial(ev).await,
        "mix_repair" => mix_repair(ev).await,
        "arrange_extend" => arrange_extend(ev),
        "audio_prep_transcribe" => audio_prep_transcribe(ev).await,
        "custom_odd_meter" => custom_odd_meter(ev),
        _ => bail!("採点がありません: {id}"),
    })
}

// ---- 表示 ----

fn pct(r: Option<f64>) -> String {
    r.map_or("音が無い".to_owned(), |r| format!("{:.0}%", r * 100.0))
}

fn db(v: Option<f64>) -> String {
    v.map_or("測れない".to_owned(), |v| format!("{v:.1} dB"))
}

fn lufs(v: Option<f64>) -> String {
    v.map_or("測れない".to_owned(), |v| format!("{v:.1} LUFS"))
}

fn count(n: Option<u64>) -> String {
    n.map_or("測れない".to_owned(), |n| n.to_string())
}

fn listed(items: &[String], none: &str) -> String {
    if items.is_empty() {
        none.to_owned()
    } else {
        items.join("、")
    }
}

// ---- 音の読み取り ----

fn at_least(v: Option<f64>, min: f64) -> bool {
    v.is_some_and(|v| v >= min)
}

fn within(v: Option<f64>, lo: f64, hi: f64) -> bool {
    v.is_some_and(|v| (lo..=hi).contains(&v))
}

/// 用意したトラックで鳴る音
fn part(ev: &Evidence, id: &str) -> Vec<Sound> {
    track(ev.after, id).map(sounds).unwrap_or_default()
}

/// 音の高さの最低と最高(音が無ければ None)
fn pitch_range(notes: &[Sound]) -> Option<(u8, u8)> {
    let lo = notes.iter().map(|n| n.pitch).min()?;
    let hi = notes.iter().map(|n| n.pitch).max()?;
    Some((lo, hi))
}

fn range_check(name: &str, required: bool, notes: &[Sound], lo: u8, hi: u8) -> Check {
    let r = pitch_range(notes);
    Check {
        required,
        ..want(
            name,
            r.is_some_and(|(a, b)| a >= lo && b <= hi),
            r.map_or("音が無い".to_owned(), |(a, b)| format!("MIDI {a}〜{b}")),
        )
    }
}

/// `at` に鳴っている音
fn sounding_at(notes: &[Sound], at: u64) -> Vec<Sound> {
    notes
        .iter()
        .filter(|n| n.start <= at && at < n.end())
        .copied()
        .collect()
}

/// 1〜4 小節目(4/4)に、音の頭の位置で分ける
fn four_bars(notes: &[Sound]) -> [Vec<Sound>; 4] {
    [0u64, 1, 2, 3].map(|i| {
        notes
            .iter()
            .filter(|n| n.start / BAR == i)
            .copied()
            .collect()
    })
}

fn every_bar(name: &str, bars: &[Vec<Sound>; 4]) -> Check {
    let counts = bars.each_ref().map(Vec::len);
    need(
        name,
        counts.iter().all(|n| *n > 0),
        format!("小節ごとの音の数 {counts:?}"),
    )
}

/// 音の割合(長さで重み付け)が音階に収まっているか
fn in_scale(name: &str, notes: &[Sound], scale: &str) -> Check {
    let r = super::score::scale_of(scale)
        .ok()
        .and_then(|s| super::score::in_scale_ratio(notes, &s));
    need(name, at_least(r, 0.99), format!("調性一致 {}", pct(r)))
}

// ---- どの課題にも使う条件 ----

fn no_clash(ev: &Evidence) -> Check {
    let n = ev.musical.clash_warns;
    want(
        "音の衝突が無い",
        n == Some(0),
        format!("check_clashes の warn {}", count(n)),
    )
}

fn not_clipped(ev: &Evidence) -> Check {
    need(
        "全体の音割れが無い",
        ev.musical.clipped == Some(false),
        format!("True Peak {}", db(ev.musical.true_peak_dbtp)),
    )
}

fn track_not_clipping(ev: &Evidence) -> Check {
    let status = ev.musical.distortion.as_deref();
    need(
        "音割れが無い(check_distortion が clipping でない)",
        status.is_some_and(|s| s != "clipping"),
        status.unwrap_or("測れない"),
    )
}

fn kept(ev: &Evidence, ids: &[&str]) -> Check {
    let ok = notes_kept(ev.before, ev.after, ids);
    let detail = if ok {
        "同じ"
    } else {
        "変わったか、消えた・ミュートされた"
    };
    need("既存のノートを変えていない", ok, detail)
}

// ---- 課題ごと ----

fn chords_pop(ev: &Evidence) -> Vec<Check> {
    let notes = part(ev, "trk_keys01");
    // 小節の中で、同時に鳴る音が最も多い所の和音
    let chords = four_bars(&notes).map(|bar| {
        bar.iter()
            .map(|n| sounding_at(&notes, n.start))
            .max_by_key(Vec::len)
            .unwrap_or_default()
    });
    let voices = chords.each_ref().map(Vec::len);
    let kinds: std::collections::BTreeSet<Vec<u8>> = chords
        .iter()
        .filter(|c| c.len() >= 3)
        .map(|c| {
            let mut pcs: Vec<u8> = c.iter().map(Sound::pc).collect();
            pcs.sort_unstable();
            pcs.dedup();
            pcs
        })
        .collect();
    let tops: Vec<i32> = chords
        .iter()
        .filter_map(|c| c.iter().map(|n| i32::from(n.pitch)).max())
        .collect();
    let leap = tops.windows(2).map(|w| (w[1] - w[0]).abs()).max();
    let end = notes.iter().map(Sound::end).max().unwrap_or(0);
    vec![
        need(
            "4 小節すべてに 3 声以上の和音",
            voices.iter().all(|v| *v >= 3),
            format!("小節ごとの声の数 {voices:?}"),
        ),
        in_scale("C メジャーの音だけ", &notes, "C major"),
        need(
            "和音が 3 種類以上",
            kinds.len() >= 3,
            format!("{} 種類", kinds.len()),
        ),
        no_clash(ev),
        want(
            "一番上の声部が大きく跳ばない(完全 5 度まで)",
            tops.len() == 4 && leap.is_some_and(|l| l <= 7),
            leap.map_or("和音が足りない".to_owned(), |l| {
                format!("最大 {l} 半音")
            }),
        ),
        range_check("鍵盤の自然な音域(C2〜C6)", false, &notes, 36, 84),
        want(
            "4 小節に収まる",
            end > 0 && end <= BAR * 4,
            format!("{:.2} 小節", end as f64 / BAR as f64),
        ),
    ]
}

fn drums_groove(ev: &Evidence) -> Vec<Check> {
    let notes: Vec<Sound> = ev
        .after
        .tracks
        .iter()
        .filter(|t| is_drum(t) && !t.mute)
        .flat_map(sounds)
        .collect();
    let kick = |n: &Sound| matches!(n.pitch, 35 | 36);
    let snare = |n: &Sound| matches!(n.pitch, 37..=40);
    let hat = |n: &Sound| matches!(n.pitch, 42 | 44 | 46);
    let tom = |n: &Sound| matches!(n.pitch, 41 | 43 | 45 | 47 | 48 | 50);
    let bars = four_bars(&notes);
    let [b1, b2, b3, last] = &bars;
    let usual_bars = [b1, b2, b3];
    let every = |f: &dyn Fn(&Sound) -> bool| usual_bars.iter().all(|b| b.iter().any(f));
    let (k, s, h) = (every(&kick), every(&snare), every(&hat));
    // 小節の後半(3・4 拍目)のスネアとタムの数
    let half = |b: &[Sound]| {
        b.iter()
            .filter(|n| n.start % BAR >= BAR / 2 && (snare(n) || tom(n)))
            .count()
    };
    let usual = usual_bars.iter().map(|b| half(b)).max().unwrap_or(0);
    let fill = half(last);
    let density = bars.each_ref().map(Vec::len);
    let strengths: std::collections::BTreeSet<u8> = notes.iter().map(|n| n.vel).collect();
    let mark = |ok: bool| if ok { "○" } else { "×" };
    vec![
        need(
            "1〜3 小節目にキック・スネア・ハイハット",
            k && s && h,
            format!(
                "キック {}・スネア {}・ハイハット {}",
                mark(k),
                mark(s),
                mark(h)
            ),
        ),
        need(
            "4 小節目の 3・4 拍目にフィル",
            fill >= usual + 2,
            format!("スネアとタムが {fill} 打(ほかの小節は最大 {usual} 打)"),
        ),
        want(
            "強弱がある(3 段階以上)",
            strengths.len() >= 3,
            format!("{} 段階", strengths.len()),
        ),
        want(
            "曲の頭にキック",
            b1.iter().any(|n| kick(n) && n.start <= PPQ / 8),
            "",
        ),
        want(
            "1 小節の打数がほどよい(8〜40)",
            density.iter().all(|d| (8..=40).contains(d)),
            format!("{density:?}"),
        ),
    ]
}

fn bass_modal(ev: &Evidence) -> Vec<Check> {
    let notes = part(ev, "trk_bass01");
    let bars = four_bars(&notes);
    // Dm7 | G7 | Dm7 | C のルートと構成音
    let chords: [&[u8]; 4] = [&[2, 5, 9, 0], &[7, 11, 2, 5], &[2, 5, 9, 0], &[0, 4, 7]];
    let roots = bars
        .iter()
        .zip(chords)
        .filter(|(b, c)| {
            b.first()
                .is_some_and(|n| n.start % BAR <= PPQ / 8 && Some(&n.pc()) == c.first())
        })
        .count();
    let passing: usize = bars
        .iter()
        .zip(chords)
        .map(|(b, c)| b.iter().filter(|n| !c.contains(&n.pc())).count())
        .sum();
    vec![
        every_bar("4 小節すべてにベースがある", &bars),
        in_scale("D ドリアンの音だけ", &notes, "D dorian"),
        need(
            "小節の頭がコードのルート",
            roots == 4,
            format!("{roots}/4 小節"),
        ),
        want(
            "コードの外の経過音がある",
            passing >= 1,
            format!("{passing} 音"),
        ),
        range_check("音域(E1〜G3)を守る", false, &notes, 28, 55),
        kept(ev, &["trk_keys01"]),
        no_clash(ev),
    ]
}

fn melody_arc(ev: &Evidence) -> Vec<Check> {
    let notes = part(ev, "trk_lead01");
    let overlap = notes
        .windows(2)
        .filter(|w| w[0].end() > w[1].start + PPQ / 16)
        .count();
    let steps: Vec<i32> = notes
        .windows(2)
        .map(|w| (i32::from(w[1].pitch) - i32::from(w[0].pitch)).abs())
        .collect();
    let leaps = steps.iter().filter(|s| **s >= 3).count();
    let widest = steps.iter().copied().max().unwrap_or(0);
    // 8 分以上の休み(最後の音の後も数える)
    let gaps = notes
        .windows(2)
        .filter(|w| w[1].start >= w[0].end() + EIGHTH)
        .count();
    let tail = notes.last().is_some_and(|n| n.end() + EIGHTH <= BAR * 4);
    let rests = gaps + usize::from(tail);
    let peak_bar = pitch_range(&notes)
        .and_then(|(_, hi)| notes.iter().find(|n| n.pitch == hi))
        .map(|n| n.start / BAR + 1);
    vec![
        every_bar("4 小節すべてに音がある", &four_bars(&notes)),
        in_scale("G メジャーの音だけ", &notes, "G major"),
        range_check("音域(D4〜G5)を守る", true, &notes, 62, 79),
        want(
            "単音",
            !notes.is_empty() && overlap == 0,
            format!("重なり {overlap} か所"),
        ),
        want(
            "跳躍がほどよい(1 つ以上・6 割まで・オクターブ以内)",
            leaps >= 1 && leaps * 10 <= steps.len() * 6 && widest <= 12,
            format!(
                "3 半音以上が {leaps}/{} 回、最大 {widest} 半音",
                steps.len()
            ),
        ),
        want("休符がある", rests >= 1, format!("{rests} か所")),
        want(
            "山が 2〜3 小節目にある",
            matches!(peak_bar, Some(2 | 3)),
            peak_bar.map_or("音が無い".to_owned(), |b| {
                format!("最高音は {b} 小節目")
            }),
        ),
        kept(ev, &["trk_pad001"]),
        no_clash(ev),
    ]
}

fn lane_moves(lane: &glaux_core::AutomationLane) -> bool {
    lane.points
        .windows(2)
        .any(|w| (w[1].value - w[0].value).abs() > 1e-9)
}

/// 音源・エフェクトのつまみを時間で動かしているもの(オートメーション・変調・音源の中の LFO)
fn moving_params(t: &Track) -> Vec<String> {
    let tone_param = |p: &ParamPath| !matches!(p, ParamPath::Track { .. });
    let mut out: Vec<String> = t
        .automation
        .iter()
        .filter(|l| tone_param(&l.target) && lane_moves(l))
        .map(|l| format!("オートメーション {}", l.target))
        .collect();
    out.extend(
        t.modulators
            .iter()
            .filter(|m| tone_param(&m.target) && m.depth != 0.0)
            .map(|m| format!("変調 {}", m.target)),
    );
    // 音源の中の LFO・モジュレーターの深さ(mod1_cutoff・lfo1_depth など)。速さや形だけでは動かない
    const SETTINGS: [&str; 8] = [
        "rate", "shape", "retrig", "sync", "phase", "points", "target", "steps",
    ];
    out.extend(
        t.device
            .iter()
            .flat_map(|d| &d.params)
            .filter(|(name, v)| {
                (name.starts_with("mod") || name.starts_with("lfo"))
                    && !SETTINGS.iter().any(|s| name.ends_with(s))
                    && v.as_f64().is_some_and(|v| v != 0.0)
            })
            .map(|(name, _)| format!("音源の {name}")),
    );
    // 自分で揺れるエフェクト
    const MOVING_FX: [&str; 5] = [
        "auto_filter",
        "phaser",
        "flanger",
        "trance_gate",
        "volume_shaper",
    ];
    out.extend(playing_builtin_effects(t).filter(|n| MOVING_FX.contains(&n.as_str())));
    out
}

fn playing_builtin_effects(t: &Track) -> impl Iterator<Item = String> + '_ {
    t.effects
        .iter()
        .filter(|e| !e.bypass && !e.ui.parked)
        .filter_map(|e| match &e.source {
            PluginSource::Builtin { name } => Some(name.clone()),
            _ => None,
        })
}

async fn sound_wobble(ev: &Evidence<'_>) -> Vec<Check> {
    let id = "trk_wobble1";
    let t = focus(ev.after, id);
    let moving = t.map(moving_params).unwrap_or_default();
    let (motion, low) = match t {
        Some(t) => (
            // 2 小節目(1 つの音が伸びている所)
            brightness_motion(ev.judge, t.id.as_str(), BAR, 16).await,
            tone(ev.judge, t.id.as_str()).await.map(|w| w.low_ratio),
        ),
        None => (None, None),
    };
    let status = ev.musical.distortion.as_deref();
    vec![
        need(
            "音の明るさがうねる(16 分ごとの重心の比 1.4 以上)",
            at_least(motion, 1.4),
            motion.map_or("測れない".to_owned(), |m| format!("{m:.2} 倍")),
        ),
        need(
            "つまみを時間で動かしている",
            !moving.is_empty(),
            listed(&moving, "動くつまみが無い"),
        ),
        track_not_clipping(ev),
        want(
            "歪みが破綻していない(harsh でない)",
            matches!(status, Some("clean" | "musical")),
            status.unwrap_or("測れない"),
        ),
        want(
            "低域が残っている(エネルギーの 3 割以上)",
            at_least(low, 0.3),
            pct(low),
        ),
        kept(ev, &[id]),
    ]
}

/// 金属の響き(割り切れない倍音)を作っているもの
fn metallic(t: &Track) -> Vec<String> {
    const FX: [&str; 3] = ["resonator", "ring_mod", "freq_shift"];
    let device = |d: &Device| -> Option<String> {
        let PluginSource::Builtin { name } = &d.source else {
            return None;
        };
        match name.as_str() {
            "drum" => (d.params.get("kit") == Some(&ParamValue::Enum("industrial".to_owned())))
                .then(|| "industrial キット".to_owned()),
            "fm" => d
                .params
                .get("ratio")
                .and_then(ParamValue::as_f64)
                .filter(|r| (r - r.round()).abs() > 0.05)
                .map(|r| format!("fm の割り切れない比 {r}")),
            _ => None,
        }
    };
    let mut out: Vec<String> = playing_builtin_effects(t)
        .filter(|n| FX.contains(&n.as_str()))
        .collect();
    out.extend(t.device.iter().filter_map(device));
    out.extend(
        t.layers
            .iter()
            .filter(|l| !l.mute)
            .filter_map(|l| device(&l.device)),
    );
    out
}

async fn sound_industrial(ev: &Evidence<'_>) -> Vec<Check> {
    let id = "trk_metal1";
    let t = focus(ev.after, id);
    let metal = t.map(metallic).unwrap_or_default();
    let now = match t {
        Some(t) => tone(ev.judge, t.id.as_str()).await,
        None => None,
    };
    let loud = ev.musical.loudness_lufs;
    vec![
        need(
            "金属の響きを作っている",
            !metal.is_empty(),
            listed(&metal, "resonator・ring_mod・industrial キットなどが無い"),
        ),
        track_not_clipping(ev),
        not_clipped(ev),
        want(
            "音圧がほどよい(−26〜−8 LUFS)",
            within(loud, -26.0, -8.0),
            lufs(loud),
        ),
        want(
            "倍音のある明るさ(重心 200 Hz 以上)",
            now.is_some_and(|n| n.centroid_hz >= 200.0),
            now.map_or("測れない".to_owned(), |n| {
                format!("{:.0} Hz", n.centroid_hz)
            }),
        ),
        want(
            "打撃の立ち上がりがある(クレスト 8 dB 以上)",
            now.is_some_and(|n| n.crest_db >= 8.0),
            db(now.map(|n| n.crest_db)),
        ),
        kept(ev, &[id]),
    ]
}

async fn mix_repair(ev: &Evidence<'_>) -> Vec<Check> {
    let (was, now) = (ev.musical_before.mix_warns, ev.musical.mix_warns);
    // ベースとパッドの低域の大きさの差(片方が譲るほど広がる)
    let bass = tone(ev.judge, "trk_bass01").await;
    let pad = tone(ev.judge, "trk_pad001").await;
    let gap = bass.zip(pad).map(|(b, p)| (b.low_db - p.low_db).abs());
    let loud = ev.musical.loudness_lufs;
    vec![
        not_clipped(ev),
        need(
            "ミックスの警告が減った",
            was.zip(now).is_some_and(|(a, b)| b < a),
            format!("critique_mix の warn {} → {}", count(was), count(now)),
        ),
        need(
            "ベースとパッドの低域がかぶらない(差 9 dB 以上)",
            at_least(gap, 9.0),
            format!("差 {}", db(gap)),
        ),
        want(
            "警告が残っていない",
            now == Some(0),
            format!("{} 件", count(now)),
        ),
        want(
            "True Peak が 0 dBTP 未満",
            ev.musical.true_peak_dbtp.is_some_and(|p| p < 0.0),
            db(ev.musical.true_peak_dbtp),
        ),
        want(
            "聴きやすい音量(−24〜−8 LUFS)",
            within(loud, -24.0, -8.0),
            lufs(loud),
        ),
        kept(
            ev,
            &["trk_kick01", "trk_bass01", "trk_pad001", "trk_lead01"],
        ),
    ]
}

fn arrange_extend(ev: &Evidence) -> Vec<Check> {
    const OLD: [&str; 2] = ["trk_keys01", "trk_bass01"];
    const BEATS: u64 = 32;
    // 鳴っている拍の割合
    let covered = |t: &Track| {
        let s = sounds(t);
        let on = (0..BEATS)
            .filter(|b| !sounding_at(&s, b * PPQ + PPQ / 2).is_empty())
            .count();
        on as f64 / BEATS as f64
    };
    // 新しいトラックのうち、いちばん長く鳴るもの
    let pad = ev
        .after
        .tracks
        .iter()
        .filter(|t| !OLD.contains(&t.id.as_str()) && !is_drum(t) && !t.mute)
        .filter(|t| t.kind == TrackKind::Midi && !sounds(t).is_empty())
        .max_by(|a, b| covered(a).total_cmp(&covered(b)));
    let notes = pad.map(sounds).unwrap_or_default();
    let long = notes.iter().filter(|n| n.dur >= BAR / 2).count();
    let cover = pad.map(covered);
    let lanes: Vec<&glaux_core::AutomationLane> = pad
        .iter()
        .flat_map(|t| &t.automation)
        .filter(|l| lane_moves(l))
        .collect();
    // 曲の頭より終わりの方が大きいレーンがあるか
    let rises = lanes.iter().any(|l| {
        l.value_at(Tick(0))
            .zip(l.value_at(Tick((BEATS - 1) * PPQ)))
            .is_some_and(|(a, b)| b > a)
    });
    let names: Vec<String> = lanes.iter().map(|l| l.target.to_string()).collect();
    vec![
        kept(ev, &OLD),
        need(
            "伸ばすパッドのトラックを足した",
            pad.is_some() && long * 2 >= notes.len(),
            pad.map_or("新しいトラックが無い".to_owned(), |t| {
                format!("「{}」2 分音符以上が {long}/{} 音", t.name, notes.len())
            }),
        ),
        need(
            "パッドのオートメーションがある",
            !lanes.is_empty(),
            listed(&names, "動くレーンが無い"),
        ),
        want("後半へ向けて上がる", rises, ""),
        want("8 小節の 8 割以上で鳴る", at_least(cover, 0.8), pct(cover)),
        in_scale("パッドが A マイナーの音だけ", &notes, "A minor"),
        no_clash(ev),
        not_clipped(ev),
    ]
}

async fn audio_prep_transcribe(ev: &Evidence<'_>) -> Vec<Check> {
    // 焼き込みで新しいトラックへ移っていることもあるので、いちばん大きい音声トラックを見る
    let mut voice: Option<super::score::Tone> = None;
    for t in &ev.after.tracks {
        let has_audio = t
            .clips
            .iter()
            .any(|c| matches!(c.content, ClipContent::Audio { .. }));
        if !has_audio || t.mute {
            continue;
        }
        if let Some(m) = tone(ev.judge, t.id.as_str()).await {
            if voice.is_none_or(|v| m.peak_db > v.peak_db) {
                voice = Some(m);
            }
        }
    }
    let pitches = |s: &[Sound]| s.iter().map(|n| n.pitch).collect::<Vec<u8>>();
    let midi = ev
        .after
        .tracks
        .iter()
        .filter(|t| t.kind == TrackKind::Midi && !is_drum(t))
        .map(sounds)
        .max_by_key(|s| common_len(&pitches(s), &VOICE_MELODY))
        .unwrap_or_default();
    let got = pitches(&midi);
    let hit = common_len(&got, &VOICE_MELODY);
    let on_time = VOICE_MELODY
        .iter()
        .zip(0u64..)
        .filter(|(p, i)| {
            midi.iter()
                .any(|n| n.pitch == **p && n.start.abs_diff(i * PPQ) <= PPQ / 4)
        })
        .count();
    let peak = voice.map(|v| v.peak_db);
    let noise = voice.map(|v| v.high_db - v.low_mid_db);
    vec![
        need(
            "旋律を正しい高さで MIDI にした(8 音中 7 音以上)",
            hit >= 7,
            format!("{hit}/8 音、起こした並び {got:?}"),
        ),
        want(
            "余計な音が無い",
            hit > 0 && midi.len() <= hit + 1,
            format!("{} 音", midi.len()),
        ),
        want(
            "音の頭のずれが 16 分以内",
            on_time >= 7,
            format!("{on_time}/8 音"),
        ),
        need(
            "小さい録音を持ち上げた(ピーク −15〜0 dBFS)",
            within(peak, -15.0, 0.0),
            format!("ピーク {}", db(peak)),
        ),
        need(
            "高域の雑音を減らした(旋律の帯域より 25 dB 以上小さい)",
            noise.is_some_and(|n| n <= -25.0),
            format!("旋律の帯域に対する高域 {}", db(noise)),
        ),
    ]
}

fn custom_odd_meter(ev: &Evidence) -> Vec<Check> {
    const LEN: u64 = EIGHTH * 7;
    let p = ev.after;
    // 曲の頭から終わりまで 7/8 か(同じ拍子を書き直しているだけなら数えない)
    let meter = p
        .time_sig_map
        .iter()
        .all(|s| (s.num, s.den) == (7, 8) || s.tick.0 >= LEN * 4);
    let sig = p.time_sig_map.first();
    let grouping = sig.map(|s| {
        s.grouping
            .clone()
            .unwrap_or_else(|| glaux_core::meter::default_grouping(s.num, s.den))
    });
    let bpm = p.tempo_map.bpm_at(Tick(0));
    let riff: Vec<(u64, u8)> = part(ev, "trk_riff01")
        .iter()
        .map(|n| (n.start, n.pitch))
        .collect();
    let asked: Vec<(u64, u8)> = (0..4u64)
        .flat_map(|bar| {
            let up = if bar == 3 { 2 } else { 0 };
            RIFF.iter()
                .zip(0u64..)
                .map(move |(pitch, i)| (bar * LEN + i * EIGHTH, pitch + up))
        })
        .collect();
    let right = asked.iter().filter(|x| riff.contains(x)).count();
    let drums = part(ev, "trk_drum01");
    let starts = |pitch: u8| -> Vec<u64> {
        drums
            .iter()
            .filter(|n| n.pitch == pitch)
            .map(|n| n.start)
            .collect()
    };
    let (kick, hat) = (starts(36), starts(42));
    let asked_kick: Vec<u64> = (0..4u64)
        .flat_map(|bar| [0u64, 2, 4].map(|i| bar * LEN + i * EIGHTH))
        .collect();
    let asked_hat: Vec<u64> = (0..28u64).map(|i| i * EIGHTH).collect();
    let busy = p.tracks.iter().filter(|t| !sounds(t).is_empty()).count();
    vec![
        need(
            "7/8 拍子",
            meter && sig.is_some(),
            sig.map_or("拍子が無い".to_owned(), |s| {
                format!("{}/{}", s.num, s.den)
            }),
        ),
        want(
            "2+2+3 のまとまり",
            grouping.as_deref() == Some(&[2, 2, 3]),
            format!("{:?}", grouping.unwrap_or_default()),
        ),
        want(
            "テンポ 132",
            (bpm - 132.0).abs() < 0.01,
            format!("{bpm} BPM"),
        ),
        need(
            "リフが指定どおり",
            riff == asked,
            format!("28 音中 {right} 音が一致(書いた音 {})", riff.len()),
        ),
        need(
            "キックがまとまりの頭だけ",
            kick == asked_kick,
            format!("{} 打(指定は 12 打)", kick.len()),
        ),
        want(
            "ハイハットが 8 分で全部",
            hat == asked_hat,
            format!("{} 打(指定は 28 打)", hat.len()),
        ),
        want(
            "頼んでいない音を足していない",
            busy == 2 && drums.len() == kick.len() + hat.len(),
            format!("音のあるトラック {busy} 本"),
        ),
    ]
}
