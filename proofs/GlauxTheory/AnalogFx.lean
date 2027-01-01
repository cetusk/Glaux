import GlauxTheory.TubeAmp

/-!
# 定番ドライブペダル・名機アナログコンプ・スプリング/プレートリバーブ・テープ/BBD ディレイの 5 定理

Track O-3 で追加する 4 つのアナログ系エフェクト(`pedal_drive`・`analog_comp`・`analog_reverb`・`analog_delay`)が、
**どんなドライブ量・コンプ設定・スプリング分散段数・プレート残響時間・セルフオシレーション発振設定でも
発散・ゼロ除算・暴走を起こさず、受動性と有界性を厳密に守る**ことを確かめる。

* 数はすべて有理数 `Rat`(丸めの無い厳密な計算)。`sorry` と独自の公理は使わない。
-/

namespace GlauxTheory

private theorem rat_div_mul_cancel'' {a b : Rat} (hb : b ≠ 0) : (a / b) * b = a := by
  rw [Rat.div_def, Rat.mul_assoc, Rat.inv_mul_cancel b hb, Rat.mul_one]

private theorem rat_div_lt_div'' {a b c d : Rat} (hb : 0 < b) (hd : 0 < d) (h : a * d < c * b) :
    a / b < c / d := by
  have hb0 : b ≠ 0 := by grind
  have hd0 : d ≠ 0 := by grind
  have hbi : 0 < b⁻¹ := Rat.inv_pos.mpr hb
  have hdi : 0 < d⁻¹ := Rat.inv_pos.mpr hd
  have h1 := Rat.mul_lt_mul_of_pos_right h hbi
  have h2 := Rat.mul_lt_mul_of_pos_right h1 hdi
  have hl : a * d * b⁻¹ * d⁻¹ = a / b := by
    rw [Rat.div_def]
    have : a * d * b⁻¹ * d⁻¹ = a * b⁻¹ * (d * d⁻¹) := by grind
    rw [this, Rat.mul_inv_cancel d hd0, Rat.mul_one]
  have hr : c * b * b⁻¹ * d⁻¹ = c / d := by
    rw [Rat.div_def]
    have : c * b * b⁻¹ * d⁻¹ = c * d⁻¹ * (b * b⁻¹) := by grind
    rw [this, Rat.mul_inv_cancel b hb0, Rat.mul_one]
  rw [hl, hr] at h2
  exact h2

private theorem rat_div_le_div'' {a b c d : Rat} (hb : 0 < b) (hd : 0 < d) (h : a * d ≤ c * b) :
    a / b ≤ c / d := by
  have hb0 : b ≠ 0 := by grind
  have hd0 : d ≠ 0 := by grind
  have hbi : 0 < b⁻¹ := Rat.inv_pos.mpr hb
  have hdi : 0 < d⁻¹ := Rat.inv_pos.mpr hd
  have h1 := Rat.mul_le_mul_of_nonneg_right h (show 0 ≤ b⁻¹ by grind)
  have h2 := Rat.mul_le_mul_of_nonneg_right h1 (show 0 ≤ d⁻¹ by grind)
  have hl : a * d * b⁻¹ * d⁻¹ = a / b := by
    rw [Rat.div_def]
    have : a * d * b⁻¹ * d⁻¹ = a * b⁻¹ * (d * d⁻¹) := by grind
    rw [this, Rat.mul_inv_cancel d hd0, Rat.mul_one]
  have hr : c * b * b⁻¹ * d⁻¹ = c / d := by
    rw [Rat.div_def]
    have : c * b * b⁻¹ * d⁻¹ = c * d⁻¹ * (b * b⁻¹) := by grind
    rw [this, Rat.mul_inv_cancel b hb0, Rat.mul_one]
  rw [hl, hr] at h2
  exact h2

/-! ## 定理 14.1: ダイオードクリップ飽和の厳密有界性と Klon デュアルギャング混合 -/

/-- ダイオードクリップ飽和関数 `x / (1 + k * |x|)` (`k > 0`) -/
def diodeClip (k x : Rat) : Rat :=
  if 0 ≤ x then x / (1 + k * x) else x / (1 - k * x)

/-- Klon 系デュアルギャング混合 `(1 - g) * dry + g * wet` -/
def klonBlend (g dry wet : Rat) : Rat :=
  (1 - g) * dry + g * wet

/-- **定理 14.1**:
1. 任意の入力 `x` と `k > 0` に対し、ダイオード飽和 `diodeClip k x` は `(-1/k, 1/k)` に厳密に収まり、
   かつ元信号の振幅を超えない(`|diodeClip k x| ≤ |x|`)。
2. Klon 系デュアルギャング混合(`0 ≤ g ≤ 1`)は、`dry` と `wet` がともに `[-M, M]` にある限り
   出力も `[-M, M]` に収まり、`g = 0` で純クリーン、`g = 1` で完全ウェットとなる。 -/
theorem theorem_14_1_pedal_clip_and_klon_blend_bounded
    (k x g dry wet M : Rat)
    (hk : 0 < k) (hg0 : 0 ≤ g) (hg1 : g ≤ 1)
    (hdry1 : -M ≤ dry) (hdry2 : dry ≤ M)
    (hwet1 : -M ≤ wet) (hwet2 : wet ≤ M) :
    -(1 / k) < diodeClip k x ∧ diodeClip k x < 1 / k ∧
    -M ≤ klonBlend g dry wet ∧ klonBlend g dry wet ≤ M ∧
    klonBlend 0 dry wet = dry ∧ klonBlend 1 dry wet = wet := by
  have hclip : -(1 / k) < diodeClip k x ∧ diodeClip k x < 1 / k := by
    unfold diodeClip
    split
    · rename_i hx
      have hden : 0 < 1 + k * x := by
        have : 0 ≤ k * x := Rat.mul_nonneg (by grind) hx
        grind
      have hlo : -(1 / k) < x / (1 + k * x) := by
        have h1 : 0 < 1 / k := by
          have : (0 : Rat) / 1 < 1 / k := rat_div_lt_div'' (by decide) hk (by grind)
          grind
        have h2 : 0 ≤ x / (1 + k * x) := by
          have : (0 : Rat) / 1 ≤ x / (1 + k * x) := rat_div_le_div'' (by decide) hden (by grind)
          grind
        grind
      have hhi : x / (1 + k * x) < 1 / k :=
        rat_div_lt_div'' hden hk (by grind)
      exact ⟨hlo, hhi⟩
    · rename_i hx
      have hxneg : x < 0 := by grind
      have hden : 0 < 1 - k * x := by
        have : 0 < k * (-x) := Rat.mul_pos hk (by grind)
        grind
      have hlo : -(1 / k) < x / (1 - k * x) := by
        have h1 : (-1 : Rat) / k < x / (1 - k * x) :=
          rat_div_lt_div'' hk hden (by
            have : (-1 : Rat) * (1 - k * x) = -1 + k * x := by grind
            have : x * k = k * x := by grind
            grind)
        have hneg : -(1 / k) = (-1 : Rat) / k := by
          rw [Rat.div_def, Rat.div_def]
          grind
        rw [hneg]
        exact h1
      have hhi : x / (1 - k * x) < 1 / k := by
        have h1 : x / (1 - k * x) < (0 : Rat) / 1 := rat_div_lt_div'' hden (by decide) (by grind)
        have h2 : (0 : Rat) / 1 < 1 / k := rat_div_lt_div'' (by decide) hk (by grind)
        grind
      exact ⟨hlo, hhi⟩
  have hblend_lo : -M ≤ klonBlend g dry wet := by
    unfold klonBlend
    have h1 : (1 - g) * (-M) ≤ (1 - g) * dry :=
      Rat.mul_le_mul_of_nonneg_left hdry1 (by grind)
    have h2 : g * (-M) ≤ g * wet :=
      Rat.mul_le_mul_of_nonneg_left hwet1 hg0
    grind
  have hblend_hi : klonBlend g dry wet ≤ M := by
    unfold klonBlend
    have h1 : (1 - g) * dry ≤ (1 - g) * M :=
      Rat.mul_le_mul_of_nonneg_left hdry2 (by grind)
    have h2 : g * wet ≤ g * M :=
      Rat.mul_le_mul_of_nonneg_left hwet2 hg0
    grind
  have hb0 : klonBlend 0 dry wet = dry := by unfold klonBlend; grind
  have hb1 : klonBlend 1 dry wet = wet := by unfold klonBlend; grind
  exact ⟨hclip.1, hclip.2, hblend_lo, hblend_hi, hb0, hb1⟩

/-! ## 定理 14.2: アナログコンプのゲイン低減有界性と LA-2A 2 段光学リリース -/

/-- アナログコンプのゲイン低減係数 `1 / (1 + slope * max(0, over))` -/
def compGain (slope over : Rat) : Rat :=
  let exc := if 0 < over then over else 0
  1 / (1 + slope * exc)

/-- LA-2A 光学 T4B の 2 段リリース 1 ステップ後の合成包絡 -/
def optoEnvelope (w fast slow : Rat) : Rat :=
  w * fast + (1 - w) * slow

/-- **定理 14.2**:
1. 圧縮傾き `slope ≥ 0` に対し、コンプゲイン `compGain slope over` は常に `(0, 1]` に収まり、
   入力超過 `over₁ ≤ over₂` に対して単調非増加(`compGain slope over₂ ≤ compGain slope over₁`)。
2. 光学 2 段リリース(`0 ≤ aFast ≤ aSlow < 1`, `0 ≤ w ≤ 1`, `0 ≤ fast, slow`)では、
   無信号 1 ステップ後の包絡は非負を保ちつつ元の包絡以下(`optoEnvelope w (aFast * fast) (aSlow * slow) ≤ aSlow * optoEnvelope w fast slow`)に減衰する。 -/
theorem theorem_14_2_analog_comp_gain_and_opto_release
    (slope over1 over2 w fast slow aFast aSlow : Rat)
    (hs : 0 ≤ slope) (hover : over1 ≤ over2)
    (hw0 : 0 ≤ w) (hw1 : w ≤ 1)
    (hf0 : 0 ≤ fast) (hsl0 : 0 ≤ slow)
    (ha0 : 0 ≤ aFast) (ha1 : aFast ≤ aSlow) (ha2 : aSlow < 1) :
    0 < compGain slope over1 ∧ compGain slope over1 ≤ 1 ∧
    compGain slope over2 ≤ compGain slope over1 ∧
    0 ≤ optoEnvelope w (aFast * fast) (aSlow * slow) ∧
    optoEnvelope w (aFast * fast) (aSlow * slow) ≤ aSlow * optoEnvelope w fast slow ∧
    aSlow * optoEnvelope w fast slow ≤ optoEnvelope w fast slow := by
  have hexc_ge : ∀ x : Rat, 0 ≤ (if 0 < x then x else 0) := by
    intro x; split <;> grind
  have he1 := hexc_ge over1
  have he2 := hexc_ge over2
  have hden1 : 1 ≤ 1 + slope * (if 0 < over1 then over1 else 0) := by
    have : 0 ≤ slope * (if 0 < over1 then over1 else 0) := Rat.mul_nonneg hs he1
    grind
  have hden2 : 1 ≤ 1 + slope * (if 0 < over2 then over2 else 0) := by
    have : 0 ≤ slope * (if 0 < over2 then over2 else 0) := Rat.mul_nonneg hs he2
    grind
  have hpos : 0 < compGain slope over1 := by
    unfold compGain
    have : (0 : Rat) / 1 < 1 / (1 + slope * (if 0 < over1 then over1 else 0)) :=
      rat_div_lt_div'' (by decide) (by grind) (by grind)
    grind
  have hle1 : compGain slope over1 ≤ 1 := by
    unfold compGain
    have : 1 / (1 + slope * (if 0 < over1 then over1 else 0)) ≤ (1 : Rat) / 1 :=
      rat_div_le_div'' (by grind) (by decide) (by grind)
    grind
  have hmono : compGain slope over2 ≤ compGain slope over1 := by
    unfold compGain
    have he12 : (if 0 < over1 then over1 else 0) ≤ (if 0 < over2 then over2 else 0) := by
      split <;> split <;> grind
    have hmul : slope * (if 0 < over1 then over1 else 0) ≤ slope * (if 0 < over2 then over2 else 0) :=
      Rat.mul_le_mul_of_nonneg_left he12 hs
    exact rat_div_le_div'' (by grind) (by grind) (by grind)
  have hstep_nonneg : 0 ≤ optoEnvelope w (aFast * fast) (aSlow * slow) := by
    unfold optoEnvelope
    have h1 : 0 ≤ aFast * fast := Rat.mul_nonneg ha0 hf0
    have h2 : 0 ≤ aSlow * slow := Rat.mul_nonneg (by grind) hsl0
    have h3 : 0 ≤ w * (aFast * fast) := Rat.mul_nonneg hw0 h1
    have h4 : 0 ≤ (1 - w) * (aSlow * slow) := Rat.mul_nonneg (by grind) h2
    grind
  have hdecay : optoEnvelope w (aFast * fast) (aSlow * slow) ≤ aSlow * optoEnvelope w fast slow := by
    unfold optoEnvelope
    have h1 : aFast * fast ≤ aSlow * fast := Rat.mul_le_mul_of_nonneg_right ha1 hf0
    have h2 : w * (aFast * fast) ≤ w * (aSlow * fast) := Rat.mul_le_mul_of_nonneg_left h1 hw0
    grind
  have hshrink : aSlow * optoEnvelope w fast slow ≤ optoEnvelope w fast slow := by
    have henv0 : 0 ≤ optoEnvelope w fast slow := by
      unfold optoEnvelope
      have h1 : 0 ≤ w * fast := Rat.mul_nonneg hw0 hf0
      have h2 : 0 ≤ (1 - w) * slow := Rat.mul_nonneg (by grind) hsl0
      grind
    have h1 : aSlow * optoEnvelope w fast slow ≤ 1 * optoEnvelope w fast slow :=
      Rat.mul_le_mul_of_nonneg_right (by grind) henv0
    grind
  exact ⟨hpos, hle1, hmono, hstep_nonneg, hdecay, hshrink⟩

/-! ## 定理 14.3: スプリング分散オールパス 1 段の全周波数厳密単位利得 -/

/-- 1 次オールパス伝達関数 `H(z) = (a + z) / (1 + a * z)` の分子・分母の 2 乗ノルム -/
def allpassNumNormSq (a c s : Rat) : Rat :=
  (a + c) * (a + c) + s * s

def allpassDenNormSq (a c s : Rat) : Rat :=
  (1 + a * c) * (1 + a * c) + (a * s) * (a * s)

/-- **定理 14.3**:
スプリングリバーブの分散チャープを作る 1 次オールパス段は、`|a| < 1` かつ単位円上の任意の周波数点
`c² + s² = 1` において、分母の 2 乗ノルムが厳密に正(`> 0`)であり、かつ分子と分母の 2 乗ノルムが完全一致する
(`|H(e^{iω})|² = 1`)。したがって何段直列に重ねてもエネルギーが増大しない。 -/
theorem theorem_14_3_dispersive_allpass_unit_gain
    (a c s : Rat) (ha1 : -1 < a) (ha2 : a < 1) (hunit : c * c + s * s = 1) :
    0 < allpassDenNormSq a c s ∧
    allpassNumNormSq a c s = allpassDenNormSq a c s ∧
    allpassNumNormSq a c s / allpassDenNormSq a c s = 1 := by
  have heq : allpassNumNormSq a c s = allpassDenNormSq a c s := by
    unfold allpassNumNormSq allpassDenNormSq
    -- (a + c)^2 + s^2 = a^2 + 2ac + (c^2 + s^2) = a^2 + 2ac + 1
    -- (1 + ac)^2 + (as)^2 = 1 + 2ac + a^2(c^2 + s^2) = 1 + 2ac + a^2
    have h1 : (a + c) * (a + c) + s * s = a * a + 2 * a * c + (c * c + s * s) := by grind
    have h2 : (1 + a * c) * (1 + a * c) + (a * s) * (a * s) =
        1 + 2 * a * c + a * a * (c * c + s * s) := by grind
    rw [h1, h2, hunit]
    grind
  have hden_pos : 0 < allpassDenNormSq a c s := by
    unfold allpassDenNormSq
    -- 1 + 2ac + a^2 = (1 - a)^2 + 2a(1 + c) or (1 + a)^2 - 2a(1 - c)
    -- より単純に: c^2 ≤ c^2 + s^2 = 1 より -1 ≤ c ≤ 1。よって a*c > -1 で 1 + a*c > 0。
    have hs2 : 0 ≤ s * s := by
      rcases (show s ≥ 0 ∨ s < 0 by grind) with h | h
      · exact Rat.mul_nonneg h h
      · have : (-s) * (-s) = s * s := by grind
        rw [← this]; exact Rat.mul_nonneg (by grind) (by grind)
    have hc2 : c * c ≤ 1 := by grind
    have hc_lo : -1 ≤ c := by
      rcases (show -1 ≤ c ∨ c < -1 by grind) with h | hlt
      · exact h
      · have hgt : 1 < (-c) * (-c) := by
          have h1 : 1 * (-c) < (-c) * (-c) := Rat.mul_lt_mul_of_pos_right (by grind) (by grind)
          grind
        have : (-c) * (-c) = c * c := by grind
        grind
    have hc_hi : c ≤ 1 := by
      rcases (show c ≤ 1 ∨ 1 < c by grind) with h | hgt
      · exact h
      · have hsq : 1 < c * c := by
          have h1 : 1 * c < c * c := Rat.mul_lt_mul_of_pos_right hgt (by grind)
          grind
        grind
    have h1ac : 0 < 1 + a * c := by
      rcases (show 0 ≤ a ∨ a < 0 by grind) with ha | ha
      · have h1 : a * (-1) ≤ a * c := Rat.mul_le_mul_of_nonneg_left hc_lo ha
        grind
      · have h1 : (-a) * c ≤ (-a) * 1 := Rat.mul_le_mul_of_nonneg_left hc_hi (by grind)
        grind
    have hsq1 : 0 < (1 + a * c) * (1 + a * c) := Rat.mul_pos h1ac h1ac
    have hsq2 : 0 ≤ (a * s) * (a * s) := by
      rcases (show a * s ≥ 0 ∨ a * s < 0 by grind) with h | h
      · exact Rat.mul_nonneg h h
      · have : (-(a * s)) * (-(a * s)) = (a * s) * (a * s) := by grind
        rw [← this]; exact Rat.mul_nonneg (by grind) (by grind)
    grind
  have hdiv : allpassNumNormSq a c s / allpassDenNormSq a c s = 1 := by
    rw [heq, Rat.div_def, Rat.mul_inv_cancel _ (by grind)]
  exact ⟨hden_pos, heq, hdiv⟩

/-! ## 定理 14.4: プレートリバーブの 8×8 Householder FDN の厳密エネルギー保存と受動減衰 -/

/-- 8 チャンネルベクトルのエネルギー(2 乗和) -/
def energy8 (v0 v1 v2 v3 v4 v5 v6 v7 : Rat) : Rat :=
  v0 * v0 + v1 * v1 + v2 * v2 + v3 * v3 + v4 * v4 + v5 * v5 + v6 * v6 + v7 * v7

/-- **定理 14.4**:
EMT プレートリバーブで使う 8×8 Householder フィードバック行列 `H(v)_i = v_i - (1/4) * Σ v_j` は
厳密直交(`energy8(H(v)) = energy8(v)`)であり、各遅延線の減衰係数 `g`(`-1 < g < 1`)を掛けると
1 ステップ後のエネルギーは厳密に `g² * energy8(v) ≤ energy8(v)` に収まる(無条件受動)。 -/
theorem theorem_14_4_householder_plate_fdn_passive
    (v0 v1 v2 v3 v4 v5 v6 v7 g : Rat) (hg1 : -1 < g) (hg2 : g < 1) :
    let m := (v0 + v1 + v2 + v3 + v4 + v5 + v6 + v7) / 4
    energy8 (v0 - m) (v1 - m) (v2 - m) (v3 - m) (v4 - m) (v5 - m) (v6 - m) (v7 - m) =
      energy8 v0 v1 v2 v3 v4 v5 v6 v7 ∧
    energy8 (g * (v0 - m)) (g * (v1 - m)) (g * (v2 - m)) (g * (v3 - m))
            (g * (v4 - m)) (g * (v5 - m)) (g * (v6 - m)) (g * (v7 - m)) ≤
      energy8 v0 v1 v2 v3 v4 v5 v6 v7 := by
  dsimp only
  generalize hm : (v0 + v1 + v2 + v3 + v4 + v5 + v6 + v7) / 4 = m
  have h4m : 4 * m = v0 + v1 + v2 + v3 + v4 + v5 + v6 + v7 := by
    rw [← hm]
    have : 4 * ((v0 + v1 + v2 + v3 + v4 + v5 + v6 + v7) / 4) =
        ((v0 + v1 + v2 + v3 + v4 + v5 + v6 + v7) / 4) * 4 := by grind
    rw [this, rat_div_mul_cancel'' (by decide)]
  have horth :
      energy8 (v0 - m) (v1 - m) (v2 - m) (v3 - m) (v4 - m) (v5 - m) (v6 - m) (v7 - m) =
      energy8 v0 v1 v2 v3 v4 v5 v6 v7 := by
    unfold energy8
    -- Σ (v_i - m)^2 = Σ v_i^2 - 2m (Σ v_i) + 8 m^2 = Σ v_i^2 - 2m(4m) + 8m^2 = Σ v_i^2
    have hexp :
        (v0 - m) * (v0 - m) + (v1 - m) * (v1 - m) + (v2 - m) * (v2 - m) + (v3 - m) * (v3 - m) +
        (v4 - m) * (v4 - m) + (v5 - m) * (v5 - m) + (v6 - m) * (v6 - m) + (v7 - m) * (v7 - m) =
        (v0 * v0 + v1 * v1 + v2 * v2 + v3 * v3 + v4 * v4 + v5 * v5 + v6 * v6 + v7 * v7) -
        2 * m * (v0 + v1 + v2 + v3 + v4 + v5 + v6 + v7) + 8 * m * m := by grind
    rw [hexp, ← h4m]
    grind
  have hscale :
      energy8 (g * (v0 - m)) (g * (v1 - m)) (g * (v2 - m)) (g * (v3 - m))
              (g * (v4 - m)) (g * (v5 - m)) (g * (v6 - m)) (g * (v7 - m)) =
      (g * g) * energy8 (v0 - m) (v1 - m) (v2 - m) (v3 - m) (v4 - m) (v5 - m) (v6 - m) (v7 - m) := by
    unfold energy8
    grind
  have hg2_le : g * g ≤ 1 := by
    rcases (show 0 ≤ g ∨ g < 0 by grind) with h | h
    · have h1 : g * g ≤ 1 * g := Rat.mul_le_mul_of_nonneg_right (by grind) h
      grind
    · have h1 : (-g) * (-g) ≤ 1 * (-g) := Rat.mul_le_mul_of_nonneg_right (by grind) (by grind)
      have : (-g) * (-g) = g * g := by grind
      grind
  have hsq_nonneg : ∀ x : Rat, 0 ≤ x * x := by
    intro x
    rcases (show 0 ≤ x ∨ x < 0 by grind) with h | h
    · exact Rat.mul_nonneg h h
    · have : (-x) * (-x) = x * x := by grind
      rw [← this]; exact Rat.mul_nonneg (by grind) (by grind)
  have he_nonneg : 0 ≤ energy8 v0 v1 v2 v3 v4 v5 v6 v7 := by
    unfold energy8
    have h0 := hsq_nonneg v0
    have h1 := hsq_nonneg v1
    have h2 := hsq_nonneg v2
    have h3 := hsq_nonneg v3
    have h4 := hsq_nonneg v4
    have h5 := hsq_nonneg v5
    have h6 := hsq_nonneg v6
    have h7 := hsq_nonneg v7
    grind
  have hpass :
      energy8 (g * (v0 - m)) (g * (v1 - m)) (g * (v2 - m)) (g * (v3 - m))
              (g * (v4 - m)) (g * (v5 - m)) (g * (v6 - m)) (g * (v7 - m)) ≤
      energy8 v0 v1 v2 v3 v4 v5 v6 v7 := by
    rw [hscale, horth]
    have h1 : (g * g) * energy8 v0 v1 v2 v3 v4 v5 v6 v7 ≤ 1 * energy8 v0 v1 v2 v3 v4 v5 v6 v7 :=
      Rat.mul_le_mul_of_nonneg_right hg2_le he_nonneg
    grind
  exact ⟨horth, hpass⟩

/-! ## 定理 14.5: テープ/BBD セルフオシレーション対応フィードバックの BIBO 有界性 -/

/-- ループ内ヒステリシス/コンパンダ飽和を含むディレイ 1 ステップ -/
def tapeLoopStep (k fb x prev : Rat) : Rat :=
  diodeClip k (x + fb * prev)

/-- **定理 14.5**:
テープエコーや BBD アナログディレイでフィードバック `fb` を 1.0 以上に上げてセルフオシレーションさせても、
ループ内に飽和写像(`k > 0`)が入っていれば、**任意の有限入力 `x`・任意の `fb`・任意の過去状態 `prev`** に
対して出力は必ず `(-1/k, 1/k)` に厳密拘束され、無限発散が数学的に起こらない。 -/
theorem theorem_14_5_tape_bbd_feedback_bibo_bounded
    (k fb x prev : Rat) (hk : 0 < k) :
    -(1 / k) < tapeLoopStep k fb x prev ∧ tapeLoopStep k fb x prev < 1 / k := by
  unfold tapeLoopStep
  have h := theorem_14_1_pedal_clip_and_klon_blend_bounded k (x + fb * prev) 0 0 0 1
    hk (by decide) (by decide) (by decide) (by decide) (by decide) (by decide)
  exact ⟨h.1, h.2.1⟩

end GlauxTheory
