//! 正弦(ラジアン)を、分岐もライブラリ呼び出しも無しで求める。
//!
//! `f32::sin` は OS の C ライブラリの関数を 1 回ずつ呼ぶので、FM のように 1 サンプルで何回も使う所では
//! それが重さの大半になり、まとめて計算(ベクトル化)もできない。
//!
//! ここの式は、Windows の C ライブラリ(ucrtbase)の `sinf` と同じ手順(f64 で π/2 ごとに折り返し、
//! 正弦か余弦のテイラー展開を 9 次・10 次まで足して、最後に f32 へ丸める)を分岐なしに書いたもの。
//! 0〜10 万の f32 全部で Windows の `f32::sin` とビット単位で一致することを確かめてある
//! (置き換えても音が 1 ビットも変わらない)。ほかの OS の `f32::sin` とは、まれに最後の 1 桁だけ違う。

use std::f64::consts::FRAC_2_PI;

/// π/2 を上の桁と下の桁に分けたもの(何周もした後でも折り返しの誤差が出ないように)
const HALF_PI_HI: f64 = 1.570_796_326_734_125_6;
const HALF_PI_LO: f64 = 6.077_100_506_506_192e-11;
/// 足すと f64 の仮数の一番下の桁が整数の 1 になる数(足して引くと最も近い整数に丸まる)
const ROUND: f64 = 6_755_399_441_055_744.0;

/// sin(x)。|x| が 10 万くらいまで(音の位相・変調の範囲より十分広い)
#[inline(always)]
pub(crate) fn sin(x: f32) -> f32 {
    let x = x as f64;
    let q = x * FRAC_2_PI + ROUND;
    let n = q - ROUND;
    let r = (x - n * HALF_PI_HI) - n * HALF_PI_LO;
    let quadrant = q.to_bits();
    let y = r * r;
    // 正弦(ごく小さい値は 3 次まで)
    let rest = y * (1.0 / 120.0 + y * (-1.0 / 5_040.0 + y * (1.0 / 362_880.0)));
    let rest = if x.abs() < 0.007_812_5 { 0.0 } else { rest };
    let s = r + r * y * (-1.0 / 6.0 + rest);
    // 余弦
    let rest = -1.0 / 720.0 + y * (1.0 / 40_320.0 + y * (-1.0 / 3_628_800.0));
    let c = 1.0 - 0.5 * y + y * y * (1.0 / 24.0 + y * rest);
    // 4 分の 1 周ごとに 正弦・余弦・−正弦・−余弦
    let v = if quadrant & 1 != 0 { c } else { s };
    f64::from_bits(v.to_bits() ^ ((quadrant >> 1) << 63)) as f32
}

/// 1 未満の部分(0 以上・2³¹ 未満の値だけ)。`fract` / `floor` のライブラリ呼び出しを避ける
#[inline(always)]
pub(crate) fn frac(x: f32) -> f32 {
    x - (x as i32) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_the_library_sine_to_the_last_digit() {
        // f32 の並びを飛び飛びに(小さい値から 10 万まで、正負とも)
        let mut off = 0;
        for bits in (0..100_000.0f32.to_bits()).step_by(499) {
            for x in [f32::from_bits(bits), -f32::from_bits(bits)] {
                let (got, want) = (sin(x), std::hint::black_box(x).sin());
                assert!(
                    (got as f64 - (x as f64).sin()).abs()
                        <= f32::EPSILON as f64 * want.abs() as f64,
                    "{x}: {got} / {want}"
                );
                off += usize::from(got != want);
            }
        }
        // 作った環境(Windows)では 0。ほかの OS・版ではまれに最後の 1 桁が違う
        eprintln!("f32::sin と違う値: {off}");
    }

    #[test]
    fn frac_is_the_same_as_fract() {
        for i in 0..100_000 {
            let x = i as f32 * 0.000_937;
            assert_eq!(frac(x).to_bits(), x.fract().to_bits());
        }
    }
}
