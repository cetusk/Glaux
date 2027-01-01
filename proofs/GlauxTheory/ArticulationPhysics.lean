import GlauxTheory.AnalogFx

/-!
# 楽器奏法表現エンジン(Track P)の物理安全性 5 定理

新設の 7 奏法(`GhostNote`・`Slap`・`PinchHarmonic`・`Tremolo`・`Fall`・`Scoop`・`Trill`)と
弦の連続ハンマリング／スライド(`glide_to`)が、**どんな連打・極端な音程変化・強打スラップ・
連続スライドでもゼロ除算・発散・負周期を起こさず、厳密な有界性と安定性を守る**ことを証明する。

* 数はすべて有理数 `Rat`(丸めの無い厳密な計算)。`sorry` と独自の公理は使わない。
-/

namespace GlauxTheory

private theorem rat_div_le_div''' {a b c d : Rat} (hb : 0 < b) (hd : 0 < d) (h : a * d ≤ c * b) :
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

/-! ## 定理 15.1: Scoop(しゃくり)と Fall(フォール)の音程カーブ有界性と端点一致 -/

/-- EaseOut 曲線 `t * (2 - t)` -/
def easeOutQuad (t : Rat) : Rat := t * (2 - t)

/-- Scoop(しゃくり): `-120c` から EaseOut で `0c` へ着地 -/
def scoopCents (t : Rat) : Rat := -120 * (1 - easeOutQuad t)

/-- Fall(フォール): `0c` から EaseIn (`t²`) で `-350c` へ下降 -/
def fallCents (t : Rat) : Rat := -350 * (t * t)

/-- **定理 15.1**:
任意の進行度 `0 ≤ t ≤ 1` に対し、`scoopCents t` は `[-120, 0]` に、`fallCents t` は `[-350, 0]` に
厳密に収まり、`t = 0`・`t = 1` で狙いの開始／終了セント値に完全一致する。 -/
theorem theorem_15_1_scoop_fall_pitch_bounded
    (t : Rat) (ht0 : 0 ≤ t) (ht1 : t ≤ 1) :
    -120 ≤ scoopCents t ∧ scoopCents t ≤ 0 ∧
    scoopCents 0 = -120 ∧ scoopCents 1 = 0 ∧
    -350 ≤ fallCents t ∧ fallCents t ≤ 0 ∧
    fallCents 0 = 0 ∧ fallCents 1 = -350 := by
  have h1mt : 0 ≤ (1 - t) * (1 - t) := Rat.mul_nonneg (by grind) (by grind)
  have h1mt_le : (1 - t) * (1 - t) ≤ 1 := by
    have h1 : (1 - t) * (1 - t) ≤ 1 * (1 - t) := Rat.mul_le_mul_of_nonneg_right (by grind) (by grind)
    grind
  have hease : 1 - easeOutQuad t = (1 - t) * (1 - t) := by
    unfold easeOutQuad; grind
  have ht2_ge : 0 ≤ t * t := Rat.mul_nonneg ht0 ht0
  have ht2_le : t * t ≤ 1 := by
    have h1 : t * t ≤ 1 * t := Rat.mul_le_mul_of_nonneg_right ht1 ht0
    grind
  have hs_lo : -120 ≤ scoopCents t := by unfold scoopCents; rw [hease]; grind
  have hs_hi : scoopCents t ≤ 0 := by unfold scoopCents; rw [hease]; grind
  have hs0 : scoopCents 0 = -120 := by unfold scoopCents easeOutQuad; grind
  have hs1 : scoopCents 1 = 0 := by unfold scoopCents easeOutQuad; grind
  have hf_lo : -350 ≤ fallCents t := by unfold fallCents; grind
  have hf_hi : fallCents t ≤ 0 := by unfold fallCents; grind
  have hf0 : fallCents 0 = 0 := by unfold fallCents; grind
  have hf1 : fallCents 1 = -350 := by unfold fallCents; grind
  exact ⟨hs_lo, hs_hi, hs0, hs1, hf_lo, hf_hi, hf0, hf1⟩

/-! ## 定理 15.2: Trill(トリル)の滑らかな台形往復波の厳密有界性 -/

/-- 区間 `[0, 1]` へクランプした台形波によるトリル変位(セント) -/
def clamp01 (u : Rat) : Rat :=
  if u < 0 then 0 else if 1 < u then 1 else u

def trillCents (span u : Rat) : Rat :=
  span * clamp01 u

/-- **定理 15.2**:
任意のトリル幅 `span ≥ 0`(例: 全音 `200c`) と任意の位相値 `u` に対し、
`trillCents span u` は必ず `[0, span]` に収まり、音程暴走やアンダーシュートを起こさない。 -/
theorem theorem_15_2_trill_trapezoid_bounded
    (span u : Rat) (hspan : 0 ≤ span) :
    0 ≤ trillCents span u ∧ trillCents span u ≤ span := by
  unfold trillCents clamp01
  split
  · grind
  · split
    · grind
    · have h1 : 0 ≤ span * u := Rat.mul_nonneg hspan (by grind)
      have h2 : span * u ≤ span * 1 := Rat.mul_le_mul_of_nonneg_left (by grind) hspan
      grind

/-! ## 定理 15.3: スラップ奏法のフレット衝突クリップの受動性・縮小性 -/

/-- **定理 15.3**:
エレキベース／ギターのスラップ奏法におけるフレット衝突非線形反発 `diodeClip k x` (`k > 0`) は、
任意の弦変位 `x` に対し `|diodeClip k x| ≤ |x|` かつ `|diodeClip k x| < 1/k` を満たす(無条件受動・発散不能)。 -/
theorem theorem_15_3_slap_fret_clip_passive
    (k x : Rat) (hk : 0 < k) :
    -(1 / k) < diodeClip k x ∧ diodeClip k x < 1 / k ∧
    (0 ≤ x → 0 ≤ diodeClip k x ∧ diodeClip k x ≤ x) ∧
    (x ≤ 0 → x ≤ diodeClip k x ∧ diodeClip k x ≤ 0) := by
  have hb := theorem_14_1_pedal_clip_and_klon_blend_bounded k x 0 0 0 1
    hk (by decide) (by decide) (by decide) (by decide) (by decide) (by decide)
  have hpos : 0 ≤ x → 0 ≤ diodeClip k x ∧ diodeClip k x ≤ x := by
    intro hx
    unfold diodeClip
    have hcond : (if 0 ≤ x then x / (1 + k * x) else x / (1 - k * x)) = x / (1 + k * x) := by
      simp [hx]
    rw [hcond]
    have hkx : 0 ≤ k * x := Rat.mul_nonneg (by grind) hx
    have hden : 1 ≤ 1 + k * x := by grind
    have hge : 0 ≤ x / (1 + k * x) := by
      have : (0 : Rat) / 1 ≤ x / (1 + k * x) := rat_div_le_div''' (by decide) (by grind) (by grind)
      grind
    have hle : x / (1 + k * x) ≤ x := by
      have h1 : x / (1 + k * x) ≤ x / 1 := rat_div_le_div''' (by grind) (by decide) (by
        have : 0 ≤ x * (k * x) := Rat.mul_nonneg hx hkx
        grind)
      grind
    exact ⟨hge, hle⟩
  have hneg : x ≤ 0 → x ≤ diodeClip k x ∧ diodeClip k x ≤ 0 := by
    intro hx
    rcases (show x = 0 ∨ x < 0 by grind) with rfl | hxlt
    · unfold diodeClip; grind
    · unfold diodeClip
      have hnot : ¬ (0 ≤ x) := by grind
      have hcond : (if 0 ≤ x then x / (1 + k * x) else x / (1 - k * x)) = x / (1 - k * x) := by
        simp [hnot]
      rw [hcond]
      have hkx : 0 < k * (-x) := Rat.mul_pos hk (by grind)
      have hden : 1 < 1 - k * x := by grind
      have hle : x / (1 - k * x) ≤ 0 := by
        have : x / (1 - k * x) ≤ (0 : Rat) / 1 := rat_div_le_div''' (by grind) (by decide) (by grind)
        grind
      have hge : x ≤ x / (1 - k * x) := by
        have h1 : x / 1 ≤ x / (1 - k * x) := rat_div_le_div''' (by decide) (by grind) (by
          have : 0 < (-x) * (k * (-x)) := Rat.mul_pos (by grind) hkx
          grind)
        grind
      exact ⟨hge, hle⟩
  exact ⟨hb.1, hb.2.1, hpos, hneg⟩

/-! ## 定理 15.4: トレモロピッキング／ドラムロール再励起の不変上限(発散不能) -/

/-- トレモロ／ロールの 1 周期分のエネルギー更新 `r * e + eIn` -/
def tremoloStep (r e eIn : Rat) : Rat := r * e + eIn

/-- **定理 15.4**:
減衰率 `0 ≤ r < 1` の振動体へ最大入力エネルギー `eMax ≥ 0` の連打を無限に続けても、
現在エネルギーが上限 `eMax / (1 - r)` 以下であれば、次ステップのエネルギーも厳密に `eMax / (1 - r)` 以下に留まる。 -/
theorem theorem_15_4_tremolo_reexcitation_bounded
    (r e eIn eMax : Rat)
    (hr0 : 0 ≤ r) (hr1 : r < 1)
    (he0 : 0 ≤ e) (hin0 : 0 ≤ eIn) (hinMax : eIn ≤ eMax)
    (hcap : e ≤ eMax / (1 - r)) :
    0 ≤ tremoloStep r e eIn ∧ tremoloStep r e eIn ≤ eMax / (1 - r) := by
  unfold tremoloStep
  have h1mr : 0 < 1 - r := by grind
  have h1mr0 : 1 - r ≠ 0 := by grind
  have hnonneg : 0 ≤ r * e + eIn := by
    have : 0 ≤ r * e := Rat.mul_nonneg hr0 he0
    grind
  have hmul : r * e ≤ r * (eMax / (1 - r)) := Rat.mul_le_mul_of_nonneg_left hcap hr0
  have hid : r * (eMax / (1 - r)) + eMax = eMax / (1 - r) := by
    have h1 : eMax = (eMax * (1 - r)) / (1 - r) := by
      rw [Rat.div_def, Rat.mul_assoc, Rat.mul_inv_cancel (1 - r) h1mr0, Rat.mul_one]
    have h2 : r * (eMax / (1 - r)) = (r * eMax) / (1 - r) := by
      rw [Rat.div_def, Rat.div_def]; grind
    rw [h2]
    conv => lhs; rhs; rw [h1]
    rw [Rat.div_def, Rat.div_def, Rat.div_def]
    grind
  grind

/-! ## 定理 15.5: レガート／スライド時の弦周期補間の厳密正値性 -/

/-- 開始周期 `p0` から目標周期 `p1` への凸補間 `(1 - a) * p0 + a * p1` -/
def glidePeriod (p0 p1 a : Rat) : Rat := (1 - a) * p0 + a * p1

/-- **定理 15.5**:
ハンマリング・オン／スライドで弦の遅延線周期を `p0 > 0` から `p1 > 0` へ補間するとき(`0 ≤ a ≤ 1`)、
途中すべてのサンプルで周期は `[min p0 p1, max p0 p1]` に収まり、特に常に厳密に正(`> 0`)である。 -/
theorem theorem_15_5_legato_period_interpolation_pos
    (p0 p1 a : Rat) (hp0 : 0 < p0) (hp1 : 0 < p1) (ha0 : 0 ≤ a) (ha1 : a ≤ 1) :
    0 < glidePeriod p0 p1 a ∧
    min p0 p1 ≤ glidePeriod p0 p1 a ∧
    glidePeriod p0 p1 a ≤ max p0 p1 := by
  unfold glidePeriod
  have hlo : min p0 p1 ≤ (1 - a) * p0 + a * p1 := by
    have h1 : (1 - a) * min p0 p1 ≤ (1 - a) * p0 :=
      Rat.mul_le_mul_of_nonneg_left (by grind) (by grind)
    have h2 : a * min p0 p1 ≤ a * p1 :=
      Rat.mul_le_mul_of_nonneg_left (by grind) ha0
    grind
  have hhi : (1 - a) * p0 + a * p1 ≤ max p0 p1 := by
    have h1 : (1 - a) * p0 ≤ (1 - a) * max p0 p1 :=
      Rat.mul_le_mul_of_nonneg_left (by grind) (by grind)
    have h2 : a * p1 ≤ a * max p0 p1 :=
      Rat.mul_le_mul_of_nonneg_left (by grind) ha0
    grind
  have hmin_pos : 0 < min p0 p1 := by grind
  exact ⟨by grind, hlo, hhi⟩

end GlauxTheory
