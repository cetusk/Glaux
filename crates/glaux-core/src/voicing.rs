//! 和音の積み方(ボイシング)と声部のつながり(MCP の write_chords の中身)。
//!
//! コードごとに、形(密集・開離・ドロップ 2 など)に沿った候補を並べ、進行全体で
//! 「各声部の動きが小さい・一番上の声部が滑らか・平行 5 度 / 8 度が無い・低音域が濁らない」並びを
//! 動的計画法(Viterbi)で選ぶ(Tymoczko 2006 の考え方。決まった手順なので同じ入力なら同じ結果)。

use crate::chord::{Chord, Role};

/// 積み方の形
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    /// 密集(1 オクターブの中に積む)
    Close,
    /// 開離(3 声は真ん中を 1 オクターブ下げる。4 声以上はドロップ 2 と同じ)
    Open,
    /// 上から 2 番目の音を 1 オクターブ下げる(ピアノ・ギターの定番)
    Drop2,
    /// 上から 3 番目の音を 1 オクターブ下げる
    Drop3,
    /// 上から 2 番目と 4 番目を下げる(広く明るい。パッド・ストリングス向き)
    Spread,
    /// 3 度と 7 度だけ(ジャズの左手。低音は根音)
    Shell,
    /// 根音を省く(3・7 度とテンション。低音はベースに任せる)
    Rootless,
    /// 4 度積み(完全 4 度を重ねる。増 4 度と、1 か所までの長 3 度も使う)。明るい・暗いがはっきりしない、
    /// 開けた響き。和音に合うテンション(9・11・13 度)が入る
    Quartal,
}

impl Style {
    pub fn parse(s: &str) -> Option<Style> {
        Some(match s.trim().to_ascii_lowercase().as_str() {
            "close" => Style::Close,
            "open" => Style::Open,
            "drop2" | "drop_2" => Style::Drop2,
            "drop3" | "drop_3" => Style::Drop3,
            "spread" | "wide" => Style::Spread,
            "shell" => Style::Shell,
            "rootless" => Style::Rootless,
            "quartal" => Style::Quartal,
            _ => return None,
        })
    }
}

/// 積み方の条件
#[derive(Clone, Debug)]
pub struct Options {
    pub style: Style,
    /// 上の声部の数(低音は別)
    pub voices: usize,
    /// 上の声部の音域(MIDI 番号、両端を含む)
    pub low: u8,
    pub high: u8,
    /// 一番上の声部を寄せたい高さ(旋律の線を決めたいとき)
    pub top: Option<u8>,
    /// 低音(根音か分数コードの最低音)を別に置く音域。None なら低音を置かない
    pub bass: Option<(u8, u8)>,
}

/// 積んだ和音 1 つ
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Voiced {
    pub bass: Option<u8>,
    /// 上の声部(低い順)
    pub upper: Vec<u8>,
}

/// 進行全体を積む(`chords` の順に 1 つずつ)
pub fn voice_progression(chords: &[Chord], opts: &Options) -> Result<Vec<Voiced>, String> {
    if chords.is_empty() {
        return Ok(vec![]);
    }
    if opts.low >= opts.high || opts.high - opts.low < 10 {
        return Err("音域が狭すぎます(10 半音以上)".to_owned());
    }
    let voices = match opts.style {
        Style::Shell => 2,
        _ => opts.voices.clamp(2, 6),
    };
    // コードごとの候補
    let cands: Vec<Vec<Vec<u8>>> = chords
        .iter()
        .map(|c| {
            let v = candidates(c, opts, voices);
            if v.is_empty() {
                Err(format!(
                    "{} を音域 {}〜{} に {voices} 声で積めません(音域を広げるか声を減らす)",
                    c.name,
                    crate::chord::note_name(opts.low),
                    crate::chord::note_name(opts.high)
                ))
            } else {
                Ok(v)
            }
        })
        .collect::<Result<_, _>>()?;
    // Viterbi
    let center = (opts.low as f64 + opts.high as f64) / 2.0;
    let unary = |v: &[u8]| -> f64 {
        let mean = v.iter().map(|&p| p as f64).sum::<f64>() / v.len() as f64;
        let top = *v.last().expect("空ではない") as f64;
        let mut c = (mean - center).abs() * 0.15;
        if let Some(t) = opts.top {
            c += (top - t as f64).abs() * 0.8;
        }
        // 隣どうしの半音(短 2 度)はぶつかって濁る。一番下の 2 声なら特に
        for (i, w) in v.windows(2).enumerate() {
            if w[1] - w[0] == 1 {
                c += if i == 0 { 5.0 } else { 3.0 };
            }
        }
        c
    };
    let mut cost: Vec<f64> = cands[0].iter().map(|v| unary(v)).collect();
    let mut back: Vec<Vec<usize>> = vec![vec![0; cands[0].len()]];
    for i in 1..cands.len() {
        let mut next = Vec::with_capacity(cands[i].len());
        let mut from = Vec::with_capacity(cands[i].len());
        for b in &cands[i] {
            let u = unary(b);
            let (best_j, best) = cands[i - 1]
                .iter()
                .enumerate()
                .map(|(j, a)| (j, cost[j] + motion(a, b)))
                .min_by(|x, y| x.1.total_cmp(&y.1).then(x.0.cmp(&y.0)))
                .expect("候補がある");
            next.push(best + u);
            from.push(best_j);
        }
        cost = next;
        back.push(from);
    }
    // 最後から戻る(同じ値なら低い並びを選ぶ = 決定的)
    let mut k = cost
        .iter()
        .enumerate()
        .min_by(|x, y| x.1.total_cmp(y.1).then(x.0.cmp(&y.0)))
        .map(|(k, _)| k)
        .expect("候補がある");
    let mut picked = vec![0usize; cands.len()];
    for i in (0..cands.len()).rev() {
        picked[i] = k;
        k = back[i][k];
    }
    // 低音: 進行全体で動きが小さく、音域の真ん中から離れすぎない並びを選ぶ
    let bass = opts.bass.map(|(lo, hi)| bass_line(chords, lo, hi));
    let out = chords
        .iter()
        .enumerate()
        .map(|(i, _)| Voiced {
            bass: bass.as_ref().map(|b| b[i]),
            upper: cands[i][picked[i]].clone(),
        })
        .collect();
    Ok(out)
}

/// 低音の並び(各コードの根音か分数コードの最低音を、音域 lo〜hi のどのオクターブに置くか)
pub fn bass_line(chords: &[Chord], lo: u8, hi: u8) -> Vec<u8> {
    let center = (lo as f64 + hi as f64) / 2.0;
    let opts: Vec<Vec<u8>> = chords
        .iter()
        .map(|c| {
            let v: Vec<u8> = (lo..=hi).filter(|p| p % 12 == c.bass_pc()).collect();
            if v.is_empty() {
                vec![lo]
            } else {
                v
            }
        })
        .collect();
    let away = |p: u8| (p as f64 - center).abs() * 0.2;
    let mut cost: Vec<f64> = opts[0].iter().map(|&p| away(p)).collect();
    let mut back: Vec<Vec<usize>> = vec![vec![0; opts[0].len()]];
    for i in 1..opts.len() {
        let mut next = Vec::new();
        let mut from = Vec::new();
        for &b in &opts[i] {
            let (j, c) = opts[i - 1]
                .iter()
                .enumerate()
                .map(|(j, &a)| (j, cost[j] + (a as f64 - b as f64).abs()))
                .min_by(|x, y| x.1.total_cmp(&y.1).then(x.0.cmp(&y.0)))
                .expect("候補がある");
            next.push(c + away(b));
            from.push(j);
        }
        cost = next;
        back.push(from);
    }
    let mut k = cost
        .iter()
        .enumerate()
        .min_by(|x, y| x.1.total_cmp(y.1).then(x.0.cmp(&y.0)))
        .map(|(k, _)| k)
        .expect("候補がある");
    let mut out = vec![0u8; opts.len()];
    for i in (0..opts.len()).rev() {
        out[i] = opts[i][k];
        k = back[i][k];
    }
    out
}

/// 2 つの積み方の間の動きの重さ
fn motion(a: &[u8], b: &[u8]) -> f64 {
    let n = a.len().min(b.len());
    let mut c = 0.0;
    for i in 0..n {
        c += (a[i] as f64 - b[i] as f64).abs();
    }
    // 声の数が違えば、余った声の分だけ重くする
    c += (a.len() as f64 - b.len() as f64).abs() * 3.0;
    // 一番上の声部(旋律に聞こえる)は特に滑らかに
    c +=
        (*a.last().expect("空ではない") as f64 - *b.last().expect("空ではない") as f64).abs() * 0.5;
    // 平行 5 度・8 度(同じ向きに動いて、同じ完全音程のまま)
    for i in 0..n {
        for j in i + 1..n {
            let ia = (a[j] as i32 - a[i] as i32).rem_euclid(12);
            let ib = (b[j] as i32 - b[i] as i32).rem_euclid(12);
            let di = b[i] as i32 - a[i] as i32;
            let dj = b[j] as i32 - a[j] as i32;
            if ia == ib && (ia == 0 || ia == 7) && di != 0 && di.signum() == dj.signum() {
                c += 4.0;
            }
        }
    }
    c
}

/// 上の声部に使うピッチクラスの組(`voices` 個。重ねる音の選び方ごとに 1 組)
fn pick_tones(chord: &Chord, style: Style, voices: usize) -> Vec<Vec<u8>> {
    let pc = |iv: u8| (chord.root + iv) % 12;
    let by = |r: Role| chord.tones.iter().filter(move |t| t.role == r);
    let mut order: Vec<u8> = Vec::new();
    let push = |p: u8, order: &mut Vec<u8>| {
        if !order.contains(&p) {
            order.push(p);
        }
    };
    if style == Style::Shell {
        // 3 度(か sus)と 7 度(無ければ 6 度、それも無ければ 5 度)
        for t in by(Role::Third).chain(by(Role::Sus)) {
            push(pc(t.interval), &mut order);
        }
        let seventh = by(Role::Seventh)
            .chain(by(Role::Sixth))
            .chain(by(Role::Fifth))
            .next();
        if let Some(t) = seventh {
            push(pc(t.interval), &mut order);
        }
        order.truncate(2);
        while order.len() < 2 {
            order.push(chord.root);
        }
        return vec![order];
    }
    // 大事な順: 3 度(sus)→ 7 度・6 度 → 省けないテンション・変化した 5 度 → 根音 → 5 度 → 省けるテンション
    for t in by(Role::Third).chain(by(Role::Sus)) {
        push(pc(t.interval), &mut order);
    }
    for t in by(Role::Seventh).chain(by(Role::Sixth)) {
        push(pc(t.interval), &mut order);
    }
    for t in chord
        .tones
        .iter()
        .filter(|t| t.role == Role::Tension && !t.optional)
    {
        push(pc(t.interval), &mut order);
    }
    for t in by(Role::Fifth).filter(|t| !t.optional) {
        push(pc(t.interval), &mut order);
    }
    // テンションのある和音は、根音より 5 度を先に(Am9 の 4 声 = C E G B。根音はベースに任せる定番の形)。
    // テンションが無ければ根音が先(三和音・7th)
    let has_tension = chord
        .tones
        .iter()
        .any(|t| t.role == Role::Tension && !t.optional);
    if has_tension {
        for t in by(Role::Fifth).filter(|t| t.optional) {
            push(pc(t.interval), &mut order);
        }
    }
    if style != Style::Rootless {
        push(chord.root, &mut order);
    }
    for t in by(Role::Fifth).filter(|t| t.optional) {
        push(pc(t.interval), &mut order);
    }
    for t in chord
        .tones
        .iter()
        .filter(|t| t.role == Role::Tension && t.optional)
    {
        push(pc(t.interval), &mut order);
    }
    // パワーコードなど 3 度が無い和音
    if order.is_empty() {
        order.push(chord.root);
    }
    let base: Vec<u8> = order.iter().copied().take(voices).collect();
    if base.len() >= voices {
        return vec![base];
    }
    // 足りなければ重ねる。重ねてよいのは根音と 5 度(3 度・7 度・テンションを重ねると響きが偏る)。
    // どれを重ねるかは積み方の候補ごとに変える(根音を重ねた形・5 度を重ねた形)
    let mut doublable: Vec<u8> = vec![chord.root];
    for t in by(Role::Fifth) {
        if !doublable.contains(&pc(t.interval)) {
            doublable.push(pc(t.interval));
        }
    }
    doublable.retain(|p| base.contains(p) || style == Style::Rootless);
    if doublable.is_empty() {
        doublable = base.clone();
    }
    (0..doublable.len())
        .map(|start| {
            let mut v = base.clone();
            let mut k = start;
            while v.len() < voices {
                v.push(doublable[k % doublable.len()]);
                k += 1;
            }
            v
        })
        .collect()
}

/// コード 1 つの候補の積み方(低い順の音の並び)
fn candidates(chord: &Chord, opts: &Options, voices: usize) -> Vec<Vec<u8>> {
    // 分数コードで低音を置かないときは、その音を一番下にする
    let slash_low = if opts.bass.is_none() {
        chord.bass
    } else {
        None
    };
    let has_b9 = chord.tones.iter().any(|t| t.interval == 1);
    if opts.style == Style::Quartal {
        let stacks = quartal(chord, opts, voices, slash_low, has_b9);
        if !stacks.is_empty() {
            return stacks;
        }
    }
    let mut out: Vec<Vec<u8>> = Vec::new();
    // 4 度で積めない和音・音域(ディミニッシュや、声の数に対して狭い音域)は、下の開いた形で積む
    let first = match opts.style {
        Style::Quartal => Style::Drop2,
        s => s,
    };
    for mut tones in pick_tones(chord, opts.style, voices) {
        if let Some(b) = slash_low {
            if !tones.contains(&b) {
                let last = tones.len() - 1;
                tones[last] = b;
            }
        }
        add_candidates(&tones, opts, first, slash_low, has_b9, &mut out);
    }
    // 広げた形が音域に入らないとき(三和音の 4 声の spread は 2 オクターブに広がる)は、
    // spread → open → close の順に狭めて積む
    let narrower: &[Style] = match opts.style {
        Style::Spread => &[Style::Open, Style::Close],
        Style::Open | Style::Drop2 | Style::Drop3 | Style::Quartal => &[Style::Close],
        _ => &[],
    };
    for &fallback in narrower {
        if !out.is_empty() {
            break;
        }
        for mut tones in pick_tones(chord, opts.style, voices) {
            if let Some(b) = slash_low {
                if !tones.contains(&b) {
                    let last = tones.len() - 1;
                    tones[last] = b;
                }
            }
            add_candidates(&tones, opts, fallback, slash_low, has_b9, &mut out);
        }
    }
    out.sort();
    out
}

/// 4 度積みに使う音: 根音からの半音 → 足す重さ(0 = 和音の音、大きいほど遠い色の音)
fn quartal_tones(chord: &Chord) -> [Option<u32>; 12] {
    let mut w = [None; 12];
    for t in &chord.tones {
        w[t.interval as usize % 12] = Some(0);
    }
    w[0] = Some(0);
    let has = |iv: usize| chord.tones.iter().any(|t| t.interval as usize % 12 == iv);
    let third = |iv: u8| (chord.tones.iter()).any(|t| t.role == Role::Third && t.interval == iv);
    let seventh = chord.tones.iter().any(|t| t.role == Role::Seventh);
    // 5 度の変わった和音(dim・m7b5・aug)と、変化したテンションの和音には、ぶつかる色を足さない
    let plain_fifth = !chord.tones.iter().any(|t| t.role == Role::Fifth) || has(7);
    let altered = has(1) || (third(4) && has(3)) || has(8);
    let mut add = |iv: usize, weight: u32| {
        w[iv].get_or_insert(weight);
    };
    if third(3) {
        // 短三和音の系統: 11 度はいつも合い、b7 と 9 度も使える(m7b5 は 11 度だけ)
        add(5, 1);
        if plain_fifth && !altered {
            add(2, 2);
            if !seventh && !has(9) {
                add(10, 2);
            }
        }
    } else if third(4) {
        // 長三和音・属七の系統: 9 度と 13 度(4 度は 3 度とぶつかるので使わない)
        if plain_fifth && !altered {
            add(2, 1);
            add(9, 1);
        }
    } else if plain_fifth && !altered {
        // sus・パワーコード
        add(2, 1);
        add(5, 1);
    }
    w
}

/// 4 度積みの候補。下から 4 度(完全 4 度を主に、増 4 度・1 か所までの長 3 度)で `voices` 個重ね、
/// 和音らしさ(3 度と 7 度が入る・色の音が少ない・完全 4 度が多い)のいちばん良いものと、それに近いものを返す
fn quartal(
    chord: &Chord,
    opts: &Options,
    voices: usize,
    slash_low: Option<u8>,
    has_b9: bool,
) -> Vec<Vec<u8>> {
    let mut tones = quartal_tones(chord);
    let rel = |p: u8| ((p % 12 + 12 - chord.root % 12) % 12) as usize;
    if let Some(b) = slash_low {
        tones[rel(b)].get_or_insert(0);
    }
    let role = |rs: &[Role]| -> Vec<usize> {
        (chord.tones.iter())
            .filter(|t| rs.contains(&t.role))
            .map(|t| t.interval as usize % 12)
            .collect()
    };
    let (thirds, sevenths) = (role(&[Role::Third, Role::Sus]), role(&[Role::Seventh]));
    let mut stacks: Vec<(u32, Vec<u8>)> = Vec::new();
    // 下の音と、途中までの (音, 完全 4 度でない重さ, 長 3 度の数)
    let mut open: Vec<(Vec<u8>, u32, u32)> = (opts.low..=opts.high)
        .filter(|p| tones[rel(*p)].is_some() && slash_low.map_or(true, |b| p % 12 == b))
        .map(|p| (vec![p], 0, 0))
        .collect();
    while let Some((v, bent, majors)) = open.pop() {
        if v.len() < voices {
            let top = *v.last().expect("空ではない");
            for (step, weight) in [(5u8, 0u32), (6, 1), (4, 2)] {
                let p = top + step;
                let third = u32::from(step == 4);
                if p <= opts.high && tones[rel(p)].is_some() && majors + third <= 1 {
                    let mut next = v.clone();
                    next.push(p);
                    open.push((next, bent + weight, majors + third));
                }
            }
            continue;
        }
        if !clean(&v, has_b9) {
            continue;
        }
        let pcs: Vec<usize> = v.iter().map(|p| rel(*p)).collect();
        let mut cost = bent;
        cost += (0..12)
            .filter(|iv| pcs.contains(iv))
            .filter_map(|iv| tones[iv])
            .sum::<u32>();
        let missing = |need: &[usize]| !need.is_empty() && !need.iter().any(|n| pcs.contains(n));
        if missing(&thirds) {
            cost += 4;
        }
        if voices >= 3 && missing(&sevenths) {
            cost += 3;
        }
        // 低音を置かないときは、根音も入っている方がよい
        if opts.bass.is_none() && !pcs.contains(&0) {
            cost += 1;
        }
        stacks.push((cost, v));
    }
    let best = stacks.iter().map(|s| s.0).min().unwrap_or(0);
    let mut out: Vec<Vec<u8>> = (stacks.into_iter())
        .filter(|s| s.0 <= best + 1)
        .map(|s| s.1)
        .collect();
    out.sort();
    out
}

fn add_candidates(
    tones: &[u8],
    opts: &Options,
    style: Style,
    slash_low: Option<u8>,
    has_b9: bool,
    out: &mut Vec<Vec<u8>>,
) {
    for bottom in 0..tones.len() {
        // 密集の形(bottom の音から上へ、重なる音は 1 オクターブ上)
        let b_pc = tones[bottom];
        let mut ds: Vec<i32> = Vec::with_capacity(tones.len());
        for (i, &t) in tones.iter().enumerate() {
            let mut d = (t as i32 - b_pc as i32).rem_euclid(12);
            if i != bottom {
                while ds.contains(&d) || (d == 0) {
                    d += 12;
                }
            }
            ds.push(d);
        }
        ds.sort_unstable();
        // 密集形は、隣どうしの間が 5 度以内(重ねた音だけ 1 オクターブ上に離れた形は密集ではない)。
        // 5 声以上の三和音は根音・5 度を何度も重ねるので、1 オクターブまでの隙間は許す(ギターの 6 弦の和音など)
        let max_gap = if ds.len() >= 5 { 12 } else { 7 };
        if ds.windows(2).any(|w| w[1] - w[0] > max_gap) {
            continue;
        }
        let shapes = shapes_for(&ds, style);
        for shape in shapes {
            let lowest = *shape.iter().min().expect("空ではない");
            let highest = *shape.iter().max().expect("空ではない");
            for base in (opts.low as i32 - lowest)..=(opts.high as i32 - highest) {
                if base.rem_euclid(12) != b_pc as i32 {
                    continue;
                }
                let mut v: Vec<u8> = shape.iter().map(|d| (base + d) as u8).collect();
                v.sort_unstable();
                if !clean(&v, has_b9) {
                    continue;
                }
                if let Some(b) = slash_low {
                    if v[0] % 12 != b {
                        continue;
                    }
                }
                if !out.contains(&v) {
                    out.push(v);
                }
            }
        }
    }
}

/// 密集の形(根からの半音の昇順)から、形の種類に合う並びを作る
fn shapes_for(close: &[i32], style: Style) -> Vec<Vec<i32>> {
    let n = close.len();
    let drop = |idxs: &[usize]| -> Vec<i32> {
        let mut v = close.to_vec();
        for &k in idxs {
            // 上から k 番目(1 始まり)を 1 オクターブ下げる。オクターブで重ねた音があると下の音と同じ高さに
            // なるので、そのときはもう 1 オクターブ下げる(三和音の 5〜6 声)
            if k <= n {
                let i = n - k;
                v[i] -= 12;
                while (0..n).any(|j| j != i && v[j] == v[i]) {
                    v[i] -= 12;
                }
            }
        }
        v.sort_unstable();
        v
    };
    match style {
        Style::Close | Style::Shell | Style::Rootless => vec![close.to_vec()],
        Style::Open => {
            if n >= 3 {
                vec![drop(&[2])]
            } else {
                vec![close.to_vec()]
            }
        }
        Style::Drop2 | Style::Quartal => vec![drop(&[2])],
        Style::Drop3 => {
            if n >= 4 {
                vec![drop(&[3])]
            } else {
                vec![drop(&[2])]
            }
        }
        Style::Spread => {
            if n >= 4 {
                vec![drop(&[2, 4])]
            } else {
                vec![drop(&[2])]
            }
        }
    }
}

/// 低音域で詰まらない・短 9 度(b9 の和音以外)が無い
fn clean(v: &[u8], has_b9: bool) -> bool {
    for w in v.windows(2) {
        let (a, b) = (w[0], w[1]);
        let gap = b - a;
        if gap == 0 {
            return false;
        }
        // 低い音域の 3 度は濁るので避ける。ただし 5 声以上(ギターの 6 弦の和音など)は 2 度だけ避ける
        let low_min = if v.len() >= 5 { 3 } else { 7 };
        if a < 45 && gap < low_min {
            return false;
        }
        if a < 52 && gap < 3 {
            return false;
        }
    }
    if !has_b9 {
        for i in 0..v.len() {
            for j in i + 1..v.len() {
                if v[j] - v[i] == 13 {
                    return false;
                }
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chord::{parse, parse_in_key, Key};

    fn chords(s: &[&str]) -> Vec<Chord> {
        s.iter().map(|c| parse(c).unwrap().unwrap()).collect()
    }

    fn opts(style: Style, voices: usize) -> Options {
        Options {
            style,
            voices,
            low: 52,
            high: 76,
            top: None,
            bass: None,
        }
    }

    fn total_motion(v: &[Voiced]) -> i32 {
        v.windows(2)
            .map(|w| {
                w[0].upper
                    .iter()
                    .zip(&w[1].upper)
                    .map(|(a, b)| (*a as i32 - *b as i32).abs())
                    .sum::<i32>()
            })
            .sum()
    }

    #[test]
    fn close_triads_move_smoothly() {
        // I–IV–V–I の 3 声: 各声部はほとんど動かない(共通音は残る)
        let v = voice_progression(&chords(&["C", "F", "G", "C"]), &opts(Style::Close, 3)).unwrap();
        for x in &v {
            assert_eq!(x.upper.len(), 3);
            assert!(x.upper.iter().all(|p| (52..=76).contains(p)));
        }
        assert!(total_motion(&v) <= 12, "{v:?}");
        // 構成音だけ
        assert!(v[1].upper.iter().all(|p| [5, 9, 0].contains(&(p % 12))));
        // 同じ入力なら同じ結果
        assert_eq!(
            v,
            voice_progression(&chords(&["C", "F", "G", "C"]), &opts(Style::Close, 3)).unwrap()
        );
    }

    #[test]
    fn ii_v_i_keeps_thirds_and_sevenths_and_avoids_parallels() {
        let cs = chords(&["Dm7", "G7", "Cmaj7"]);
        for style in [Style::Close, Style::Drop2, Style::Drop3, Style::Spread] {
            let v = voice_progression(&cs, &opts(style, 4)).unwrap();
            for (c, x) in cs.iter().zip(&v) {
                let pcs: Vec<u8> = x.upper.iter().map(|p| p % 12).collect();
                let third = c.tones.iter().find(|t| t.role == Role::Third).unwrap();
                let seventh = c.tones.iter().find(|t| t.role == Role::Seventh).unwrap();
                assert!(
                    pcs.contains(&((c.root + third.interval) % 12)),
                    "{style:?} {v:?}"
                );
                assert!(
                    pcs.contains(&((c.root + seventh.interval) % 12)),
                    "{style:?} {v:?}"
                );
            }
            assert!(total_motion(&v) <= 14, "{style:?} {v:?}");
        }
        // ギターのような 6 声の open(オクターブで重ねた音を下げても同音にならない)
        let mut g = opts(Style::Open, 6);
        g.low = 40;
        g.high = 72;
        let v = voice_progression(&chords(&["G", "D", "Em", "C"]), &g).unwrap();
        for x in &v {
            assert_eq!(x.upper.len(), 6);
            assert!(x.upper.windows(2).all(|w| w[1] > w[0]), "{v:?}");
        }
        // 三和音の 4 声の spread は 2 オクターブに広がり既定の音域に入らないので、open の形で積む
        let v =
            voice_progression(&chords(&["C", "G", "Am", "F"]), &opts(Style::Spread, 4)).unwrap();
        assert!(v.iter().all(|x| x.upper.len() == 4
            && x.upper.iter().all(|p| (52..=76).contains(p))
            && x.upper.last().unwrap() - x.upper[0] > 12));
        // ドロップ 2 は上 3 声の中に 1 オクターブを越える幅がある(密集より広い)
        let d2 = voice_progression(&cs, &opts(Style::Drop2, 4)).unwrap();
        assert!(d2.iter().all(|x| x.upper.last().unwrap() - x.upper[0] > 12));
    }

    #[test]
    fn shell_and_rootless() {
        let cs = chords(&["Dm7", "G7", "Cmaj7"]);
        let mut o = opts(Style::Shell, 4);
        o.bass = Some((36, 52));
        let v = voice_progression(&cs, &o).unwrap();
        for (c, x) in cs.iter().zip(&v) {
            assert_eq!(x.upper.len(), 2);
            assert_eq!(x.bass.unwrap() % 12, c.root);
        }
        // G7 の上は B と F
        let mut g: Vec<u8> = v[1].upper.iter().map(|p| p % 12).collect();
        g.sort_unstable();
        assert_eq!(g, vec![5, 11]);
        // ルートレス: 根音が上に無い
        let v = voice_progression(&chords(&["Dm9", "G13", "Cmaj9"]), &opts(Style::Rootless, 4))
            .unwrap();
        for (c, x) in chords(&["Dm9", "G13", "Cmaj9"]).iter().zip(&v) {
            assert!(!x.upper.iter().any(|p| p % 12 == c.root), "{v:?}");
        }
    }

    #[test]
    fn top_target_bass_and_slash_chords() {
        // 一番上の声部を E5 付近に
        let mut o = opts(Style::Close, 4);
        o.top = Some(76);
        let v = voice_progression(&chords(&["C", "Am", "F", "G"]), &o).unwrap();
        assert!(v.iter().all(|x| *x.upper.last().unwrap() >= 71), "{v:?}");
        // 低音: 分数コードは指定の音。前の低音の近くに置く
        let mut o = opts(Style::Close, 3);
        o.bass = Some((36, 52));
        let v = voice_progression(&chords(&["C", "G/B", "Am", "C/G"]), &o).unwrap();
        let bass: Vec<u8> = v.iter().map(|x| x.bass.unwrap()).collect();
        assert_eq!(
            bass.iter().map(|b| b % 12).collect::<Vec<_>>(),
            vec![0, 11, 9, 7]
        );
        assert!(
            bass.windows(2)
                .all(|w| (w[0] as i32 - w[1] as i32).abs() <= 5),
            "{bass:?}"
        );
        // 低音を置かないときは、分数コードの音を一番下に
        let v = voice_progression(&chords(&["C/E"]), &opts(Style::Close, 3)).unwrap();
        assert_eq!(v[0].upper[0] % 12, 4);
    }

    #[test]
    fn ninth_chords_drop_the_fifth_before_the_root_and_avoid_clusters() {
        // 4 声の close: 根音を省いて 3・5・7・9(Am9 = C E G B)。半音のぶつかりが無い
        let v = voice_progression(
            &chords(&["Am9", "Fmaj9", "Cmaj9", "G6"]),
            &opts(Style::Close, 4),
        )
        .unwrap();
        let mut am9: Vec<u8> = v[0].upper.iter().map(|p| p % 12).collect();
        am9.sort_unstable();
        assert_eq!(am9, vec![0, 4, 7, 11]);
        for x in &v[..3] {
            assert!(x.upper.windows(2).all(|w| w[1] - w[0] > 1), "{v:?}");
        }
        // 5 声なら根音も入る
        let v = voice_progression(&chords(&["Am9"]), &opts(Style::Close, 5)).unwrap();
        assert!(v[0].upper.iter().any(|p| p % 12 == 9));
    }

    /// 4 度積み: 隣どうしが 4 度(長 3 度は 1 か所まで)。3 度と 7 度が残り、和音に合わない音は入らない
    #[test]
    fn quartal_stacks_fourths_on_any_progression() {
        assert_eq!(Style::parse("Quartal"), Some(Style::Quartal));
        let steps = |x: &Voiced| -> Vec<u8> { x.upper.windows(2).map(|w| w[1] - w[0]).collect() };
        let fourths = |x: &Voiced| {
            let s = steps(x);
            s.iter().all(|d| (4..=6).contains(d)) && s.iter().filter(|d| **d == 4).count() <= 1
        };
        // ii–V–I: 4 声で 3 度と 7 度が入り、音階(ハ長調)から外れない
        let names = ["Dm7", "G7", "Cmaj7", "Am7"];
        let cs = chords(&names);
        let mut o = opts(Style::Quartal, 4);
        o.bass = Some((36, 52));
        let v = voice_progression(&cs, &o).unwrap();
        for (c, x) in cs.iter().zip(&v) {
            assert!(fourths(x), "{} {x:?}", c.name);
            assert_eq!(x.upper.len(), 4);
            let pcs: Vec<u8> = x.upper.iter().map(|p| p % 12).collect();
            assert!(pcs.iter().all(|p| [0, 2, 4, 5, 7, 9, 11].contains(p)));
            for role in [Role::Third, Role::Seventh] {
                let t = c.tones.iter().find(|t| t.role == role).unwrap();
                assert!(
                    pcs.contains(&((c.root + t.interval) % 12)),
                    "{} {x:?}",
                    c.name
                );
            }
        }
        assert!(total_motion(&v) <= 30, "{v:?}");
        assert_eq!(v, voice_progression(&cs, &o).unwrap());
        // 三和音・sus・テンション・分数コードも 4 度で積む
        let names = ["C", "Am", "Fmaj9", "Gsus4", "Em11", "D9", "C/E", "Bb6"];
        for voices in [3, 4] {
            let v = voice_progression(&chords(&names), &opts(Style::Quartal, voices)).unwrap();
            for (n, x) in names.iter().zip(&v) {
                assert!(fourths(x) && x.upper.len() == voices, "{n} {x:?}");
            }
            assert_eq!(v[6].upper[0] % 12, 4);
        }
        // 音域に余裕があれば、Dm7 は D G C F(完全 4 度だけ)
        let mut o = opts(Style::Quartal, 4);
        (o.high, o.top) = (79, Some(77));
        let v = voice_progression(&chords(&["Dm7"]), &o).unwrap();
        assert_eq!(v[0].upper, vec![62, 67, 72, 77]);
        // 長三和音には 4 度(F)を入れない
        let v = voice_progression(&chords(&["C"]), &opts(Style::Quartal, 3)).unwrap();
        assert!(v[0].upper.iter().all(|p| p % 12 != 5), "{v:?}");
        // 4 度で積めない和音・声の数でも、エラーにせず別の形で積む
        for voices in 2..=6 {
            let names = ["Bdim7", "Caug", "G7(b9)", "Bm7b5", "C5", "F#m7", "Cm(maj7)"];
            for n in names {
                let mut o = opts(Style::Quartal, voices);
                (o.low, o.high) = (48, 79);
                let v = voice_progression(&chords(&[n]), &o).unwrap_or_else(|e| panic!("{e}"));
                assert_eq!(v[0].upper.len(), voices, "{n}");
            }
        }
    }

    #[test]
    fn low_register_stays_clear_and_errors_are_explained() {
        // 低い音域でも 3 度で詰まった和音は作らない
        let mut o = opts(Style::Close, 3);
        o.low = 36;
        o.high = 60;
        let v = voice_progression(&chords(&["C", "F"]), &o).unwrap();
        for x in &v {
            for w in x.upper.windows(2) {
                if w[0] < 45 {
                    assert!(w[1] - w[0] >= 7, "{v:?}");
                }
            }
        }
        // 狭すぎる音域はエラー
        let mut o = opts(Style::Close, 4);
        o.high = 58;
        assert!(voice_progression(&chords(&["C"]), &o).is_err());
        // ローマ数字から
        let k = Key::parse("C major").unwrap();
        let cs: Vec<Chord> = ["IVmaj7", "V7", "iii7", "vi"]
            .iter()
            .map(|s| parse_in_key(s, Some(k)).unwrap().unwrap())
            .collect();
        assert_eq!(
            voice_progression(&cs, &opts(Style::Drop2, 4))
                .unwrap()
                .len(),
            4
        );
    }
}
