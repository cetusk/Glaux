//! 音声クリップのワープ: 素材の決まった所を、クリップの決まった時刻で鳴らす(間は速さを変えてつなぐ)。
//!
//! 位置の対応は [`SourceCurve`] の 1 か所で決める。再生(glaux-engine)・波形の絵・譜起こし・分割が同じものを使う。

use super::{Clip, ClipContent};
use crate::time::{TempoMap, Tick, MAX_TICK};
use serde::{Deserialize, Serialize};

/// 1 つの音声クリップに置けるワープマーカーの数
pub const MAX_WARP_MARKERS: usize = 256;

/// マーカーがすべて素のままの位置からこれ以内(サンプル)なら、ワープしていないとみなす
/// (置いただけで動かしていないマーカーのために、伸縮の処理を通さない)
const SAME_PLACE: f64 = 2.0;

/// ワープマーカー: 素材の `source_sample` を、クリップの頭から `clip_tick` の所で鳴らす。
///
/// マーカーの間は一定の割合で伸び縮みさせ、最初のマーカーより前と最後のマーカーより後ろは素の速さ
/// (1 倍、テンポ追従中はその速さ)のまま延ばす。マーカーがあるとき、鳴る位置はマーカーだけで決まり、
/// `offset_samples` は使わない(マーカーを全部消したときの読み始めとして残る)。
/// 逆再生は全体を裏返すので、逆再生中に聞こえる位置はクリップの終わりから `clip_tick` 手前になる
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
pub struct WarpMarker {
    /// 素材の中の位置(サンプル。素材の頭から)
    pub source_sample: u64,
    /// クリップの頭からの位置(クリップより後ろでもよい。端を縮めたとき、伸ばせば戻るように残る)
    pub clip_tick: Tick,
}

/// 数の上限と、素材の位置・時刻のどちらも前から順に増えていることを確かめる
pub(crate) fn check_markers(markers: &[WarpMarker]) -> Result<(), String> {
    if markers.len() > MAX_WARP_MARKERS {
        return Err(format!(
            "warp_markers は {MAX_WARP_MARKERS} 個まで: {}",
            markers.len()
        ));
    }
    if let Some(m) = markers.iter().find(|m| m.clip_tick > MAX_TICK) {
        return Err(format!(
            "warp_markers の clip_tick が大きすぎます: {}",
            m.clip_tick.0
        ));
    }
    let rising = markers
        .windows(2)
        .all(|w| w[0].source_sample < w[1].source_sample && w[0].clip_tick < w[1].clip_tick);
    if !rising {
        return Err(
            "warp_markers は source_sample と clip_tick の両方が前から順に増えること(同じ値も不可)"
                .to_owned(),
        );
    }
    Ok(())
}

/// クリップの時刻と素材の位置の対応。時刻は「クリップの頭から、素の速さ(1 倍かテンポ追従)で読み進む
/// サンプル数」で表す([`Clip::natural_samples`] で tick から直す)
#[derive(Clone, PartialEq, Debug)]
pub struct SourceCurve {
    /// (前から鳴らすときの時刻, 素材の位置)。空なら素のまま
    points: Vec<(f64, f64)>,
    offset: f64,
    /// クリップ全体の長さ(素の速さで読み進むサンプル数)
    span: f64,
    reverse: bool,
}

impl SourceCurve {
    /// ワープが効いているか(マーカーが無い・どれも素のままの位置なら false)
    pub fn is_warped(&self) -> bool {
        !self.points.is_empty()
    }

    pub fn span(&self) -> f64 {
        self.span
    }

    /// 効いているマーカーの (時刻, 素材の位置)。どちらも前から鳴らす向きで、前から順に増える
    pub fn points(&self) -> &[(f64, f64)] {
        &self.points
    }

    /// 前から鳴らす向きの時刻 `u` で読む素材の位置(素材の頭より前なら負)
    fn forward(&self, u: f64) -> f64 {
        let p = &self.points;
        let (Some(first), Some(last)) = (p.first(), p.last()) else {
            return self.offset + u;
        };
        if u <= first.0 {
            return first.1 + (u - first.0);
        }
        if u >= last.0 {
            return last.1 + (u - last.0);
        }
        let i = p.partition_point(|q| q.0 <= u);
        let ((u0, s0), (u1, s1)) = (p[i - 1], p[i]);
        s0 + (u - u0) / (u1 - u0) * (s1 - s0)
    }

    /// 聞こえる時刻 `u` で読む素材の位置。逆再生なら時刻とともに減る
    pub fn at(&self, u: f64) -> f64 {
        self.forward(if self.reverse { self.span - u } else { u })
    }

    /// 素材の位置 `s` が聞こえる時刻([`at`](Self::at) の逆)
    pub fn time_of(&self, s: f64) -> f64 {
        let p = &self.points;
        let u = match (p.first(), p.last()) {
            (Some(first), Some(last)) => {
                if s <= first.1 {
                    first.0 + (s - first.1)
                } else if s >= last.1 {
                    last.0 + (s - last.1)
                } else {
                    let i = p.partition_point(|q| q.1 <= s);
                    let ((u0, s0), (u1, s1)) = (p[i - 1], p[i]);
                    u0 + (s - s0) / (s1 - s0) * (u1 - u0)
                }
            }
            _ => s - self.offset,
        };
        if self.reverse {
            self.span - u
        } else {
            u
        }
    }
}

impl Clip {
    /// ワープマーカー(MIDI クリップなら空)
    pub fn warp_markers(&self) -> &[WarpMarker] {
        match &self.content {
            ClipContent::Audio { warp_markers, .. } => warp_markers,
            _ => &[],
        }
    }

    /// クリップの頭から `ticks` 進む間に、素の速さ(1 倍かテンポ追従)で読み進む素材のサンプル数
    pub fn natural_samples(&self, tempo: &TempoMap, sample_rate: f64, ticks: f64) -> f64 {
        let follow = match &self.content {
            ClipContent::Audio { stretch, .. } => stretch.follow_seconds(ticks),
            _ => None,
        };
        let secs = follow.unwrap_or_else(|| {
            tempo.tick_to_seconds_f64(self.start.0 as f64 + ticks)
                - tempo.tick_to_seconds(self.start)
        });
        secs * sample_rate
    }

    /// [`natural_samples`](Self::natural_samples) の逆: 素の速さで `samples` 読み進む tick 数(小数)
    pub fn ticks_for(&self, tempo: &TempoMap, sample_rate: f64, samples: f64) -> f64 {
        let secs = samples / sample_rate;
        match &self.content {
            ClipContent::Audio {
                stretch: super::Stretch::Follow { original_bpm },
                ..
            } => secs * original_bpm * crate::time::PPQ as f64 / 60.0,
            _ => {
                tempo.seconds_to_tick_f64(tempo.tick_to_seconds(self.start) + secs)
                    - self.start.0 as f64
            }
        }
    }

    /// クリップの時刻と素材の位置の対応(音声クリップでなければ None)
    pub fn source_curve(&self, tempo: &TempoMap, sample_rate: f64) -> Option<SourceCurve> {
        let ClipContent::Audio {
            offset_samples,
            reverse,
            warp_markers,
            ..
        } = &self.content
        else {
            return None;
        };
        let length = self.length.0 as f64;
        let span = self.natural_samples(tempo, sample_rate, length);
        let offset = *offset_samples as f64;
        let mut points: Vec<(f64, f64)> = warp_markers
            .iter()
            .map(|m| {
                let at = self.forward_time(tempo, sample_rate, span, m.clip_tick.0 as f64);
                (at, m.source_sample as f64)
            })
            .collect();
        if points
            .iter()
            .all(|(u, s)| (s - (offset + u)).abs() < SAME_PLACE)
        {
            points.clear();
        }
        Some(SourceCurve {
            points,
            offset,
            span,
            reverse: *reverse,
        })
    }

    /// マーカーの位置(tick)を、前から鳴らす向きの時刻に直す。逆再生では、裏返して聞こえる tick
    /// (終わりから `ticks` 手前)が、曲のテンポが途中で変わってもずれないように、そこから測る
    fn forward_time(&self, tempo: &TempoMap, sample_rate: f64, span: f64, ticks: f64) -> f64 {
        if self.is_reversed() {
            let heard = self.length.0 as f64 - ticks;
            span - self.natural_samples(tempo, sample_rate, heard)
        } else {
            self.natural_samples(tempo, sample_rate, ticks)
        }
    }

    fn is_reversed(&self) -> bool {
        matches!(self.content, ClipContent::Audio { reverse: true, .. })
    }

    /// クリップの頭(逆再生では、素材の前側に当たる終わりの端)を `ticks` 切ったときの、
    /// 読み始めとワープマーカー。残る所の鳴り方は変わらない
    pub fn cut_source(
        &self,
        tempo: &TempoMap,
        sample_rate: f64,
        ticks: Tick,
    ) -> Option<(u64, Vec<WarpMarker>)> {
        let curve = self.source_curve(tempo, sample_rate)?;
        let u = self.forward_time(tempo, sample_rate, curve.span, ticks.0 as f64);
        let at = curve.forward(u).round().max(0.0) as u64;
        let markers = self.warp_markers();
        let n = markers.partition_point(|m| m.clip_tick <= ticks);
        let mut rest: Vec<WarpMarker> = markers[n..]
            .iter()
            .map(|m| WarpMarker {
                source_sample: m.source_sample,
                clip_tick: m.clip_tick - ticks,
            })
            .collect();
        // 2 つのマーカーの間で切ったら、切り口にマーカーを置いて間の速さを保つ
        if let (true, Some(next)) = (n > 0, rest.first()) {
            let source_sample = at.min(next.source_sample.saturating_sub(1));
            rest.insert(
                0,
                WarpMarker {
                    source_sample,
                    clip_tick: Tick::ZERO,
                },
            );
        }
        Some((at, rest))
    }
}

/// 終わりを `length` に縮めたときに残すマーカー(範囲の中のものと、範囲の終わりの速さを決める 1 つ先まで)
pub(crate) fn keep_until(markers: &mut Vec<WarpMarker>, length: Tick) {
    let inside = markers.partition_point(|m| m.clip_tick <= length);
    markers.truncate(inside + 1);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::id::{AssetId, ClipId};
    use crate::model::Stretch;
    use crate::time::TempoEvent;

    const SR: f64 = 48_000.0;

    fn clip(markers: &[(u64, u64)], rev: bool, follow: Option<f64>) -> Clip {
        let asset = AssetId::from_sha256_hex("ab12").unwrap();
        let mut c = Clip::new_audio(ClipId::new(), "c", Tick(960), Tick(3840), asset);
        if let ClipContent::Audio {
            offset_samples,
            warp_markers,
            reverse,
            stretch,
            ..
        } = &mut c.content
        {
            *offset_samples = 1_000;
            *warp_markers = markers
                .iter()
                .map(|&(source_sample, t)| WarpMarker {
                    source_sample,
                    clip_tick: Tick(t),
                })
                .collect();
            *reverse = rev;
            if let Some(original_bpm) = follow {
                *stretch = Stretch::Follow { original_bpm };
            }
        }
        c
    }

    fn tempo() -> TempoMap {
        TempoMap::constant(120.0).unwrap()
    }

    /// 聞こえる tick で読む素材の位置
    fn heard(c: &Clip, tm: &TempoMap, tick: f64) -> f64 {
        c.source_curve(tm, SR)
            .unwrap()
            .at(c.natural_samples(tm, SR, tick))
    }

    #[test]
    fn markers_pin_the_source_and_the_outside_keeps_its_speed() {
        let tm = tempo();
        // 120 BPM: 960 tick = 24000 サンプル。960 の所を 10000 サンプル早め、1920 はそのまま
        let c = clip(&[(35_000, 960), (49_000, 1_920)], false, None);
        assert_eq!(heard(&c, &tm, 960.0), 35_000.0);
        assert_eq!(heard(&c, &tm, 1_920.0), 49_000.0);
        assert_eq!(heard(&c, &tm, 1_440.0), 42_000.0, "間は一定の割合");
        assert_eq!(heard(&c, &tm, 0.0), 11_000.0, "手前は 1 倍");
        assert_eq!(heard(&c, &tm, 2_880.0), 73_000.0, "後ろも 1 倍");
        let curve = c.source_curve(&tm, SR).unwrap();
        for s in [11_000.0, 35_000.0, 40_123.0, 73_000.0] {
            assert!((curve.at(curve.time_of(s)) - s).abs() < 1e-6);
        }
        // 60 BPM の素材を追従させると、外側は 2 倍速
        let c = clip(&[(35_000, 960)], false, Some(60.0));
        assert_eq!(heard(&c, &tm, 1_920.0), 35_000.0 + 48_000.0);
        // 置いただけのマーカーは何も変えない(1 サンプル未満の丸めも)
        let c = clip(&[(25_000, 960), (49_001, 1_920)], false, None);
        assert!(!c.source_curve(&tm, SR).unwrap().is_warped());
    }

    #[test]
    fn reversed_markers_are_heard_mirrored_even_across_a_tempo_change() {
        let ev = |t, bpm| TempoEvent { tick: Tick(t), bpm };
        for tm in [
            tempo(),
            TempoMap::new(vec![ev(0, 120.0), ev(2_400, 80.0)]).unwrap(),
        ] {
            let c = clip(&[(30_000, 960), (70_000, 1_920)], true, None);
            assert!((heard(&c, &tm, 2_880.0) - 30_000.0).abs() < 1e-6);
            assert!((heard(&c, &tm, 1_920.0) - 70_000.0).abs() < 1e-6);
            assert!(
                heard(&c, &tm, 0.0) > heard(&c, &tm, 3_840.0),
                "後ろから読む"
            );
        }
    }

    #[test]
    fn cutting_keeps_what_is_heard() {
        let tm = tempo();
        for (rev, follow) in [
            (false, None),
            (false, Some(100.0)),
            (true, None),
            (true, Some(100.0)),
        ] {
            let c = clip(
                &[(35_000, 960), (60_000, 1_920), (71_000, 2_400)],
                rev,
                follow,
            );
            for k in [100u64, 960, 1_500, 2_400, 3_000] {
                let (offset, markers) = c.cut_source(&tm, SR, Tick(k)).unwrap();
                check_markers(&markers).unwrap();
                let mut cut = c.clone();
                cut.length = c.length - Tick(k);
                if !rev {
                    cut.start = c.start + Tick(k);
                }
                if let ClipContent::Audio {
                    offset_samples,
                    warp_markers,
                    ..
                } = &mut cut.content
                {
                    (*offset_samples, *warp_markers) = (offset, markers);
                }
                for h in (0..cut.length.0).step_by(97) {
                    let was = heard(&c, &tm, (h + if rev { 0 } else { k }) as f64);
                    let now = heard(&cut, &tm, h as f64);
                    if was >= 0.0 {
                        assert!(
                            (was - now).abs() <= 1.0,
                            "{rev} {follow:?} {k} {h}: {was} {now}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn bad_markers_are_rejected() {
        let ok = |m: &[(u64, u64)]| clip(m, false, None).check_audio();
        assert!(ok(&[]).is_ok() && ok(&[(5, 1), (6, 2)]).is_ok());
        assert!(ok(&[(5, 1), (5, 2)]).is_err(), "素材の位置が同じ");
        assert!(ok(&[(5, 2), (6, 2)]).is_err(), "時刻が同じ");
        assert!(ok(&[(6, 1), (5, 2)]).is_err(), "後戻り");
        assert!(ok(&[(5, MAX_TICK.0 + 1)]).is_err());
        let many: Vec<(u64, u64)> = (0..257).map(|i| (i, i)).collect();
        assert!(ok(&many[..256]).is_ok() && ok(&many).is_err());
    }
}
