//! ノートの展開結果の使い回し([`crate::data::NoteCache`])の鍵。
//!
//! クリップを丸ごと写して覚えておく代わりに、展開に効く欄だけを 128 ビットのハッシュにまとめ、クリップと
//! ノートの数を添えて比べる。鍵の大きさはノートの数によらず、比べるときに前のクリップを読み直さない。
//!
//! 128 ビットなので、違う中身が偶然同じ鍵になる心配は要らない(1 兆回の編集でも 10 の −15 乗程度)。
//! 悪意のある入力への耐性は無いが、手元の曲の変化を見つけるだけなので問題ない。

use glaux_core::{Clip, ClipContent, CurvePoint, CurveShape, Note, NoteCondition, PitchPoint};
use glaux_core::{Tick, Vibrato};

/// トラックのノートの展開に効くもの
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct TrackNotesKey {
    hash: [u64; 2],
    clips: usize,
    notes: usize,
}

impl TrackNotesKey {
    /// `legato_ms`・`glide_ms` はトラックのつなぎの設定、`drum` はドラムの音源か(つながない)
    pub(crate) fn new(
        clips: &[Clip],
        legato_ms: Option<f32>,
        glide_ms: Option<f32>,
        drum: bool,
    ) -> Self {
        let mut h = Mixer::new();
        let (mut midi, mut total) = (0usize, 0usize);
        h.pair(opt(legato_ms), opt(glide_ms));
        for clip in clips {
            // クリップの ID・名前は音に効かない
            let Clip {
                id: _,
                name: _,
                start,
                length,
                content,
            } = clip;
            let ClipContent::Midi {
                notes,
                looped,
                loop_len,
            } = content
            else {
                continue;
            };
            midi += 1;
            total += notes.len();
            h.pair(start.0, length.0);
            h.pair(
                loop_len.map_or(0, |l| l.0),
                notes.len() as u64 | (*looped as u64) << 62 | (loop_len.is_some() as u64) << 63,
            );
            for n in notes {
                note(&mut h, n);
            }
        }
        h.pair(drum as u64, total as u64);
        TrackNotesKey {
            hash: h.0,
            clips: midi,
            notes: total,
        }
    }
}

/// ノート 1 つ。欄を増やしたらここで決めないとコンパイルできないよう、すべて分解して受ける
fn note(h: &mut Mixer, n: &Note) {
    let Note {
        id,
        pos,
        dur,
        pitch,
        vel,
        articulation,
        pitch_curve,
        glide_ms,
        vibrato,
        volume_curve,
        brightness_curve,
        condition,
        // 固定の印は編集の決まりごとで、音には効かない
        locked: _,
    } = n;
    h.pair(pos.0, dur.0);
    // ID は音の揺らぎの種と、条件付きの発音の乱数に使う
    let id = id.as_str().as_bytes();
    let has_curves =
        !(pitch_curve.is_empty() && volume_curve.is_empty() && brightness_curve.is_empty());
    let flags = glide_ms.is_some() as u64
        | (vibrato.is_some() as u64) << 1
        | (condition.is_some() as u64) << 2
        | (has_curves as u64) << 3;
    let head = *pitch as u64
        | (*vel as u64) << 8
        | (*articulation as u64) << 16
        | flags << 24
        | (id.len() as u64) << 32;
    let mut words = id.chunks(8).map(word);
    h.pair(head, words.next().unwrap_or(0));
    while let Some(a) = words.next() {
        h.pair(a, words.next().unwrap_or(0));
    }
    if flags == 0 {
        return;
    }
    if let Some(ms) = glide_ms {
        h.pair(1, bits(*ms));
    }
    if let Some(v) = vibrato {
        let Vibrato {
            rate_hz,
            depth_cents,
            delay_ms,
            fade_in_ms,
            fade_out_ms,
            rate_end_hz,
        } = v;
        h.pair(
            bits(*rate_hz) | bits(*depth_cents) << 32,
            bits(*delay_ms) | bits(*fade_in_ms) << 32,
        );
        h.pair(bits(*fade_out_ms), opt(*rate_end_hz));
    }
    if let Some(c) = condition {
        let NoteCondition { probability, every } = c;
        h.pair(
            bits(*probability),
            every.map_or(0, |[a, b]| 1 << 16 | (a as u64) << 8 | b as u64),
        );
    }
    if has_curves {
        h.pair(
            pitch_curve.len() as u64,
            volume_curve.len() as u64 | (brightness_curve.len() as u64) << 32,
        );
        for PitchPoint { tick, cents, shape } in pitch_curve {
            point(h, *tick, *cents, *shape);
        }
        for CurvePoint { tick, value, shape } in volume_curve.iter().chain(brightness_curve) {
            point(h, *tick, *value, *shape);
        }
    }
}

fn point(h: &mut Mixer, tick: Tick, value: f32, shape: CurveShape) {
    h.pair(tick.0, bits(value) | (shape as u64) << 32);
}

fn bits(v: f32) -> u64 {
    v.to_bits() as u64
}

/// 無いことと 0 を区別する
fn opt(v: Option<f32>) -> u64 {
    v.map_or(0, |v| bits(v) | 1 << 32)
}

/// 最大 8 バイトを 1 語に(足りない所は 0。長さは別に混ぜる)
fn word(b: &[u8]) -> u64 {
    match b.first_chunk::<8>() {
        Some(w) => u64::from_le_bytes(*w),
        None => b
            .iter()
            .enumerate()
            .fold(0, |a, (i, x)| a | (*x as u64) << (8 * i)),
    }
}

/// 2 語ずつ混ぜる 128 ビットのハッシュ。64×64 → 128 ビットの掛け算の上下を重ねる(wyhash と同じ考え方)のを、
/// 別々の定数で 2 本進める
struct Mixer([u64; 2]);

impl Mixer {
    fn new() -> Self {
        Mixer([0x243F_6A88_85A3_08D3, 0x1319_8A2E_0370_7344])
    }

    #[inline(always)]
    fn pair(&mut self, a: u64, b: u64) {
        #[inline(always)]
        fn mum(x: u64, y: u64) -> u64 {
            let m = x as u128 * y as u128;
            m as u64 ^ (m >> 64) as u64
        }
        let [s, t] = self.0;
        self.0 = [
            mum(a ^ 0xA076_1D64_78BD_642F, b ^ s),
            mum(b ^ 0xE703_7ED1_A0B4_28DB, a ^ t),
        ];
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glaux_core::{Articulation, ClipId, NoteId};

    fn base() -> Vec<Clip> {
        let note = |k: u64| Note {
            id: NoteId::parse(&format!("nt_abc{k}")).unwrap(),
            pos: Tick(k * 240),
            dur: Tick(200),
            pitch: 60,
            vel: 100,
            articulation: Articulation::Normal,
            pitch_curve: vec![],
            glide_ms: None,
            vibrato: None,
            volume_curve: vec![],
            brightness_curve: vec![],
            condition: None,
            locked: false,
        };
        let mut a = Clip::new_midi(ClipId::new(), "a", Tick(0), Tick(3840));
        *a.notes_mut().unwrap() = (0..4).map(note).collect();
        let mut b = Clip::new_midi(ClipId::new(), "b", Tick(3840), Tick(3840));
        *b.notes_mut().unwrap() = (4..6).map(note).collect();
        vec![a, b]
    }

    fn key(clips: &[Clip]) -> TrackNotesKey {
        TrackNotesKey::new(clips, None, None, false)
    }

    /// 展開に効くどの欄を変えても鍵が変わり、互いにも違う
    #[test]
    fn every_field_that_matters_changes_the_key() {
        type Edit = fn(&mut Vec<Clip>);
        fn n(c: &mut [Clip]) -> &mut Note {
            &mut c[0].notes_mut().unwrap()[1]
        }
        fn cp(tick: u64, value: f32) -> CurvePoint {
            CurvePoint::new(Tick(tick), value, CurveShape::Linear)
        }
        const VIB: Vibrato = Vibrato {
            rate_hz: 5.0,
            depth_cents: 30.0,
            delay_ms: 0.0,
            fade_in_ms: 0.0,
            fade_out_ms: 0.0,
            rate_end_hz: None,
        };
        fn vib(c: &mut [Clip], v: Vibrato) {
            n(c).vibrato = Some(v);
        }
        fn cond(c: &mut [Clip], probability: f32, every: Option<[u8; 2]>) {
            n(c).condition = Some(NoteCondition { probability, every });
        }
        let edits: Vec<Edit> = vec![
            |_| {},
            |c| c[0].start = Tick(1),
            |c| c[0].length = Tick(3841),
            |c| {
                if let ClipContent::Midi { looped, .. } = &mut c[0].content {
                    *looped = true;
                }
            },
            |c| {
                if let ClipContent::Midi { loop_len, .. } = &mut c[0].content {
                    *loop_len = Some(Tick(960));
                }
            },
            |c| {
                if let ClipContent::Midi { loop_len, .. } = &mut c[0].content {
                    *loop_len = Some(Tick(0));
                }
            },
            |c| n(c).id = NoteId::parse("nt_abc9").unwrap(),
            |c| n(c).id = NoteId::parse("nt_abc10").unwrap(),
            |c| n(c).id = NoteId::parse("nt_abcdefghijklmnopqrstuvw").unwrap(),
            |c| n(c).pos = Tick(241),
            |c| n(c).dur = Tick(201),
            |c| n(c).pitch = 61,
            |c| n(c).vel = 101,
            |c| n(c).articulation = Articulation::Legato,
            |c| n(c).articulation = Articulation::PalmMute,
            |c| n(c).pitch_curve = vec![PitchPoint::new(Tick(0), 0.0)],
            |c| n(c).pitch_curve = vec![PitchPoint::new(Tick(0), 100.0)],
            |c| n(c).pitch_curve = vec![PitchPoint::new(Tick(9), 100.0)],
            |c| n(c).pitch_curve = vec![PitchPoint::shaped(Tick(0), 100.0, CurveShape::EaseIn)],
            |c| n(c).glide_ms = Some(0.0),
            |c| n(c).glide_ms = Some(120.0),
            |c| vib(c, VIB),
            |c| {
                vib(
                    c,
                    Vibrato {
                        rate_hz: 6.0,
                        ..VIB
                    },
                )
            },
            |c| {
                vib(
                    c,
                    Vibrato {
                        depth_cents: 31.0,
                        ..VIB
                    },
                )
            },
            |c| {
                vib(
                    c,
                    Vibrato {
                        delay_ms: 1.0,
                        ..VIB
                    },
                )
            },
            |c| {
                vib(
                    c,
                    Vibrato {
                        fade_in_ms: 1.0,
                        ..VIB
                    },
                )
            },
            |c| {
                vib(
                    c,
                    Vibrato {
                        fade_out_ms: 1.0,
                        ..VIB
                    },
                )
            },
            |c| {
                vib(
                    c,
                    Vibrato {
                        rate_end_hz: Some(5.0),
                        ..VIB
                    },
                )
            },
            |c| n(c).volume_curve = vec![cp(0, 0.5)],
            |c| n(c).volume_curve = vec![cp(0, 0.5), cp(9, 0.5)],
            |c| n(c).brightness_curve = vec![cp(0, 0.5)],
            |c| {
                n(c).volume_curve = vec![cp(0, 0.5)];
                n(c).brightness_curve = vec![cp(9, 0.5)];
            },
            |c| cond(c, 1.0, None),
            |c| cond(c, 0.5, None),
            |c| cond(c, 1.0, Some([1, 4])),
            |c| cond(c, 1.0, Some([4, 4])),
            // ノートの増減・並び・クリップの境目
            |c| c[0].notes_mut().unwrap().clear(),
            |c| {
                c[0].notes_mut().unwrap().pop();
            },
            |c| c[0].notes_mut().unwrap().swap(0, 1),
            |c| {
                let last = c[0].notes_mut().unwrap().pop().unwrap();
                c[1].notes_mut().unwrap().insert(0, last);
            },
            |c| c.swap(0, 1),
            |c| {
                c.pop();
            },
            |c| {
                let copy = c[1].clone();
                c.push(copy);
            },
        ];
        let keys: Vec<TrackNotesKey> = edits
            .iter()
            .map(|f| {
                let mut c = base();
                f(&mut c);
                key(&c)
            })
            .collect();
        for (i, a) in keys.iter().enumerate() {
            for (j, b) in keys.iter().enumerate().skip(i + 1) {
                // 数だけでなく、ハッシュのそれぞれの 64 ビットも違う
                assert!(
                    a.hash[0] != b.hash[0] && a.hash[1] != b.hash[1],
                    "編集 {i} と {j} の鍵が同じ"
                );
            }
        }
        // トラックの設定
        let c = base();
        let all = [
            key(&c),
            TrackNotesKey::new(&c, Some(0.0), None, false),
            TrackNotesKey::new(&c, None, Some(0.0), false),
            TrackNotesKey::new(&c, Some(30.0), None, false),
            TrackNotesKey::new(&c, None, None, true),
        ];
        for (i, a) in all.iter().enumerate() {
            assert!(all.iter().skip(i + 1).all(|b| a != b), "設定 {i}");
        }
    }

    /// 音に効かないもの(名前・クリップの ID・固定の印・音声クリップ)では変わらない
    #[test]
    fn fields_that_do_not_sound_keep_the_key() {
        let c = base();
        let mut d = c.clone();
        d[0].id = ClipId::new();
        d[0].name = "別の名前".into();
        d[0].notes_mut().unwrap()[0].locked = true;
        d.push(Clip::new_audio(
            ClipId::new(),
            "音声",
            Tick(0),
            Tick(960),
            glaux_core::AssetId::from_sha256_hex(&"0".repeat(64)).unwrap(),
        ));
        assert_eq!(key(&c), key(&d));
    }
}
