import GlauxTheory.AcousticString

/-!
# エレキ弦・磁気ピックアップ・RLC トーン回路・パームミュート・胴結合の 5 定理

エレキギターとエレキベースの物理モデル(`electric_string`)が、**どんなピックアップ・トーン・
パームミュート・強ピッキングでも発散せず、電気回路と力学の仕様どおりに振る舞う**ことを確かめる。
`crates/glaux-dsp/src/electric_string.rs` の処理と 1 対 1 で対応する。

* 数はすべて有理数 `Rat`、複素数は有理数の組 `Cx`(丸めの無い厳密な計算)。`sorry` と独自の公理は使わない。
* 証明しているのは**式そのもの**の性質。`f32` の丸め誤差や実機の周波数チューニングは Rust 側のテストで測る。
-/

namespace GlauxTheory

private theorem rat_div_mul_cancel {a b : Rat} (hb : b ≠ 0) : (a / b) * b = a := by
  rw [Rat.div_def, Rat.mul_assoc, Rat.inv_mul_cancel b hb, Rat.mul_one]

private theorem rat_div_le_div {a b c d : Rat} (hb : 0 < b) (hd : 0 < d) (h : a * d ≤ c * b) :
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

private theorem rat_abs_sq (y : Rat) : y.abs ^ 2 = y ^ 2 := by
  unfold Rat.abs
  split <;> grind

/-! ## 定理 12.1: 磁気ピックアップ非線形誘導の有界性と倍音対称性 -/

/-- ポールピース磁束の奇対称飽和: `y / (1 + α y²)` -/
def fluxMap (α y : Rat) : Rat := y / (1 + α * y ^ 2)

/-- ポールピース近接による微小な非対称成分 `β y²` を含む磁束応答 -/
def asymFlux (α β y : Rat) : Rat := (y + β * y ^ 2) / (1 + α * y ^ 2)

/-- **定理 12.1(磁気ピックアップの誘導出力は任意の弦振幅で有界)**
飽和係数 `α = s²` (`s > 0`) に対して:
* 分母は常に `1` 以上でゼロ除算が起きない
* 任意の弦変位 `y` に対して `|fluxMap (s²) y| ≤ 1 / (2 s)` で有界
* 速度比例の差分 `fluxMap (s²) y₁ - fluxMap (s²) y₀` も `1 / s` 以下で有界
* 奇対称成分は `fluxMap α (-y) = -fluxMap α y`、非対称係数 `β` は 2 次成分 `2 β y² / (1 + α y²)` を生む -/
theorem theorem_12_1_pickup_flux_bounded (s : Rat) (hs : 0 < s) :
    (∀ y : Rat, 1 ≤ 1 + s ^ 2 * y ^ 2) ∧
    (∀ y : Rat, (fluxMap (s ^ 2) y).abs ≤ 1 / (2 * s)) ∧
    (∀ y₀ y₁ : Rat, (fluxMap (s ^ 2) y₁ - fluxMap (s ^ 2) y₀).abs ≤ 1 / s) ∧
    (∀ y : Rat, fluxMap (s ^ 2) (-y) = -fluxMap (s ^ 2) y) ∧
    (∀ β y : Rat,
      asymFlux (s ^ 2) β y + asymFlux (s ^ 2) β (-y) = 2 * β * y ^ 2 / (1 + s ^ 2 * y ^ 2)) := by
  have hden : ∀ y : Rat, 1 ≤ 1 + s ^ 2 * y ^ 2 := fun y => by
    have h1 := sq_nonneg (s * y)
    have h2 : s ^ 2 * y ^ 2 = (s * y) ^ 2 := by grind
    grind
  have hbound : ∀ y : Rat, (fluxMap (s ^ 2) y).abs ≤ 1 / (2 * s) := fun y => by
    have hd : 0 < 1 + s ^ 2 * y ^ 2 := by have := hden y; grind
    have h2s : 0 < 2 * s := by grind
    have hq : 0 ≤ (1 - s * y.abs) ^ 2 := sq_nonneg (1 - s * y.abs)
    have hy2 := rat_abs_sq y
    have hineq : 2 * s * y.abs ≤ 1 + s ^ 2 * y ^ 2 := by
      have : (1 - s * y.abs) ^ 2 = 1 - 2 * s * y.abs + s ^ 2 * y.abs ^ 2 := by grind
      rw [hy2] at this
      grind
    unfold fluxMap
    rw [abs_le_iff]
    have hya : -y.abs ≤ y ∧ y ≤ y.abs := abs_le_iff.mp (Rat.le_refl (a := y.abs))
    have h1 : 2 * s * y ≤ 1 + s ^ 2 * y ^ 2 := by
      have := Rat.mul_le_mul_of_nonneg_left hya.2 (show 0 ≤ 2 * s by grind)
      grind
    have h2 : -(1 + s ^ 2 * y ^ 2) ≤ 2 * s * y := by
      have := Rat.mul_le_mul_of_nonneg_left hya.1 (show 0 ≤ 2 * s by grind)
      grind
    constructor
    · have hlow := rat_div_le_div h2s hd (a := -1) (c := y) (by grind)
      have hneg : -(1 / (2 * s)) = (-1) / (2 * s) := by
        rw [Rat.div_def, Rat.div_def]; grind
      rw [hneg]; exact hlow
    · exact rat_div_le_div hd h2s (a := y) (c := 1) (by grind)
  refine ⟨hden, hbound, ?_, ?_, ?_⟩
  · intro y₀ y₁
    have h0 := hbound y₀
    have h1 := hbound y₁
    have htri := abs_add_le (fluxMap (s ^ 2) y₁) (-fluxMap (s ^ 2) y₀)
    have hneg : (-fluxMap (s ^ 2) y₀).abs = (fluxMap (s ^ 2) y₀).abs := by grind
    have hhalf : 1 / (2 * s) + 1 / (2 * s) = 1 / s := by
      have hs0 : s ≠ 0 := by grind
      have h2s0 : 2 * s ≠ 0 := by grind
      have hmul : (1 / (2 * s) + 1 / (2 * s)) * (2 * s) = (1 / s) * (2 * s) := by
        have l1 : (1 / (2 * s) + 1 / (2 * s)) * (2 * s) = (1 / (2 * s)) * (2 * s) + (1 / (2 * s)) * (2 * s) := by grind
        rw [l1, rat_div_mul_cancel h2s0]
        have r1 : (1 / s) * (2 * s) = ((1 / s) * s) * 2 := by grind
        rw [r1, rat_div_mul_cancel hs0]; grind
      have hinv := congrArg (fun x => x * (2 * s)⁻¹) hmul
      have hcan : ∀ z : Rat, z * (2 * s) * (2 * s)⁻¹ = z := fun z => by
        rw [Rat.mul_assoc, Rat.mul_inv_cancel (2 * s) h2s0, Rat.mul_one]
      rw [hcan, hcan] at hinv
      exact hinv
    have hsub : fluxMap (s ^ 2) y₁ - fluxMap (s ^ 2) y₀ = fluxMap (s ^ 2) y₁ + -fluxMap (s ^ 2) y₀ := by grind
    rw [hsub]; grind
  · intro y
    unfold fluxMap
    have hsq : (-y) ^ 2 = y ^ 2 := by grind
    rw [hsq, Rat.div_def, Rat.div_def]; grind
  · intro β y
    unfold asymFlux
    have hsq : (-y) ^ 2 = y ^ 2 := by grind
    rw [hsq, Rat.div_def, Rat.div_def, Rat.div_def]; grind

/-! ## 定理 12.2: デュアルコイル(ハムバッカー)と並列ハーフトーンの空間コム応答 -/

/-- 間隔 `d` の 2 コイル直列加算の複素周波数応答(位相差 `c + i s`, `c² + s² = 1`) -/
def hbSum (c s : Rat) : Cx := ⟨1 + c, s⟩

/-- 2 ピックアップの重み付き並列混合 -/
def mix2 (w₁ w₂ : Rat) (z₁ z₂ : Cx) : Cx :=
  ⟨w₁ * z₁.re + w₂ * z₂.re, w₁ * z₁.im + w₂ * z₂.im⟩

/-- **定理 12.2(ハムバッカーの +6 dB 最大出力・高域零点キャンセル・並列混合の非クリップ)**
単位円上の位相差 `(c, s)` (`c² + s² = 1`) に対して:
* 直列 2 コイルの 2 乗振幅は常に `2 (1 + c)` であり `0 ≤ |H|² ≤ 4`(最大 2 倍 = +6 dB)
* 同相(`c = 1, s = 0`)で最大 `4`、逆相(`c = -1, s = 0`、波長 `λ = 2d`)で厳密に `0`(高域の落ち込み)
* 非負の重み `w₁ + w₂ = 1` による 2 ピックアップ並列混合は任意の位相差で `|mix|² ≤ 1` -/
theorem theorem_12_2_humbucker_comb_bounds :
    (∀ c s : Rat, c ^ 2 + s ^ 2 = 1 →
      (hbSum c s).normSq = 2 * (1 + c) ∧ 0 ≤ (hbSum c s).normSq ∧ (hbSum c s).normSq ≤ 4) ∧
    (hbSum 1 0).normSq = 4 ∧
    (hbSum (-1) 0).normSq = 0 ∧
    (∀ w₁ w₂ : Rat, 0 ≤ w₁ → 0 ≤ w₂ → w₁ + w₂ = 1 →
      ∀ z₁ z₂ : Cx, z₁.normSq = 1 → z₂.normSq = 1 → (mix2 w₁ w₂ z₁ z₂).normSq ≤ 1) := by
  refine ⟨?_, ?_, ?_, ?_⟩
  · intro c s hcs
    have hnorm : (hbSum c s).normSq = 2 * (1 + c) := by
      unfold hbSum Cx.normSq; grind
    have hc2 : c ^ 2 ≤ 1 ^ 2 := by
      have := sq_nonneg s; grind
    have habs : c.abs ≤ 1 := abs_le_of_sq_le (M := 1) (by grind) hc2
    have hcb : -1 ≤ c ∧ c ≤ 1 := abs_le_iff.mp habs
    exact ⟨hnorm, by grind, by grind⟩
  · unfold hbSum Cx.normSq; grind
  · unfold hbSum Cx.normSq; grind
  · intro w₁ w₂ hw₁ hw₂ hsum z₁ z₂ hz₁ hz₂
    unfold mix2 Cx.normSq at *
    have hdiff : 0 ≤ (z₁.re - z₂.re) ^ 2 + (z₁.im - z₂.im) ^ 2 := by
      have := sq_nonneg (z₁.re - z₂.re)
      have := sq_nonneg (z₁.im - z₂.im)
      grind
    have hcross : z₁.re * z₂.re + z₁.im * z₂.im ≤ 1 := by grind
    have hw : 0 ≤ w₁ * w₂ := Rat.mul_nonneg hw₁ hw₂
    have hprod := Rat.mul_le_mul_of_nonneg_left hcross hw
    have hexp :
        (w₁ * z₁.re + w₂ * z₂.re) ^ 2 + (w₁ * z₁.im + w₂ * z₂.im) ^ 2 =
          w₁ ^ 2 * (z₁.re ^ 2 + z₁.im ^ 2) + w₂ ^ 2 * (z₂.re ^ 2 + z₂.im ^ 2) +
            2 * (w₁ * w₂ * (z₁.re * z₂.re + z₁.im * z₂.im)) := by grind
    have hsq : w₁ ^ 2 + w₂ ^ 2 + 2 * (w₁ * w₂) = (w₁ + w₂) ^ 2 := by grind
    rw [hexp, hz₁, hz₂]
    grind

/-! ## 定理 12.3: ピックアップ RLC 共振＋トーン／ボリューム RC 負荷(TPT SVF)の受動性 -/

/-- 入力 0 の TPT 2 次 SVF(RLC ピックアップ共振回路の双一次離散化)の 1 サンプル更新 -/
def tptSvfStep (g k ic1 ic2 : Rat) : Rat × Rat :=
  let v1 := (ic1 - g * ic2) / (1 + g * (g + k))
  (2 * v1 - ic1, ic2 + 2 * g * v1)

/-- TPT SVF の蓄積エネルギー `ic1² + ic2²` -/
def svfEnergy (ic1 ic2 : Rat) : Rat := ic1 ^ 2 + ic2 ^ 2

/-- **定理 12.3(RLC ピックアップ＋トーン負荷の TPT SVF は全正パラメータで無条件受動)**
カットオフ係数 `g > 0` とダンピング `k > 0`(ボリューム・トーンの負荷が大きいほど `k` が増加) に対して:
* 1 ステップ後のエネルギーは厳密な恒等式
  `E' = E - 4 g k v₁²` に従い、常に `E' ≤ E`
* 状態 `(ic1, ic2)` が `ic1 ≠ g * ic2` のときエネルギーは真に減少する
* 負荷が増大(`k₁ ≤ k₂`)すると、`v₁` が同じなら散逸が増え、共振ピークが抑えられる -/
theorem theorem_12_3_rlc_tone_passive (g k : Rat) (hg : 0 < g) (hk : 0 < k) :
    (∀ ic1 ic2 : Rat,
      let v1 := (ic1 - g * ic2) / (1 + g * (g + k))
      let p := tptSvfStep g k ic1 ic2
      svfEnergy p.1 p.2 = svfEnergy ic1 ic2 - 4 * g * k * v1 ^ 2 ∧
      svfEnergy p.1 p.2 ≤ svfEnergy ic1 ic2) ∧
    (∀ ic1 ic2 : Rat, ic1 ≠ g * ic2 →
      let p := tptSvfStep g k ic1 ic2
      svfEnergy p.1 p.2 < svfEnergy ic1 ic2) ∧
    (∀ k₂ : Rat, k ≤ k₂ → ∀ v1 : Rat, 4 * g * k * v1 ^ 2 ≤ 4 * g * k₂ * v1 ^ 2) := by
  have hd_pos : 0 < 1 + g * (g + k) := by
    have h1 := Rat.mul_pos hg (show 0 < g + k by grind)
    grind
  have hd_ne : 1 + g * (g + k) ≠ 0 := by grind
  have hid : ∀ ic1 ic2 : Rat,
      let v1 := (ic1 - g * ic2) / (1 + g * (g + k))
      let p := tptSvfStep g k ic1 ic2
      svfEnergy p.1 p.2 = svfEnergy ic1 ic2 - 4 * g * k * v1 ^ 2 := fun ic1 ic2 => by
    dsimp only [tptSvfStep, svfEnergy]
    have hv1 : ((ic1 - g * ic2) / (1 + g * (g + k))) * (1 + g * (g + k)) = ic1 - g * ic2 :=
      rat_div_mul_cancel hd_ne
    generalize (ic1 - g * ic2) / (1 + g * (g + k)) = v1 at hv1 ⊢
    have hstep :
        (2 * v1 - ic1) ^ 2 + (ic2 + 2 * g * v1) ^ 2 - (ic1 ^ 2 + ic2 ^ 2) =
          4 * v1 * ((1 + g ^ 2) * v1 - (ic1 - g * ic2)) := by grind
    rw [← hv1] at hstep
    grind
  refine ⟨?_, ?_, ?_⟩
  · intro ic1 ic2
    have h := hid ic1 ic2
    dsimp only at h ⊢
    refine ⟨h, ?_⟩
    generalize (ic1 - g * ic2) / (1 + g * (g + k)) = v1 at h ⊢
    have hloss : 0 ≤ 4 * g * k * v1 ^ 2 := by
      have hgk := Rat.mul_pos hg hk
      have hv := sq_nonneg v1
      have := Rat.mul_nonneg (show 0 ≤ 4 * g * k by grind) hv
      grind
    grind
  · intro ic1 ic2 hne
    have h := hid ic1 ic2
    dsimp only at h ⊢
    have hv1 : ((ic1 - g * ic2) / (1 + g * (g + k))) * (1 + g * (g + k)) = ic1 - g * ic2 :=
      rat_div_mul_cancel hd_ne
    generalize (ic1 - g * ic2) / (1 + g * (g + k)) = v1 at h hv1 ⊢
    have hv1_ne : v1 ≠ 0 := by
      intro h0
      rw [h0] at hv1
      grind
    have hloss : 0 < 4 * g * k * v1 ^ 2 := by
      have hgk := Rat.mul_pos (show 0 < 4 * g by grind) hk
      exact Rat.mul_pos hgk (sq_pos hv1_ne)
    grind
  · intro k₂ hk2 v1
    have hv := sq_nonneg v1
    have hdiff := Rat.mul_nonneg (show 0 ≤ 4 * g * (k₂ - k) by
      have := Rat.mul_nonneg (show 0 ≤ 4 * g by grind) (show 0 ≤ k₂ - k by grind); grind) hv
    grind

/-! ## 定理 12.4: パームミュートによるブリッジ側高域優先減衰と基音残存 -/

/-- **定理 12.4(パームミュートはオープン弦より速く減衰し、高域が先に落ちて低音の芯が残る)**
オープン弦の 1 周減衰 `0 < g < 1` と、パームミュート追加係数 `0 < mHi < mLo < 1` に対して:
* ミュート後の低次・高次減衰はともにオープン弦より真に小さい
* `n` 周後の高次倍音と基音の比は 1 周ごとに真に減少し、高域が先に消えて低音の芯が残る -/
theorem theorem_12_4_palm_mute_damping (g mLo mHi : Rat)
    (hg0 : 0 < g) (hg1 : g < 1) (hhi0 : 0 < mHi) (hord : mHi < mLo) (hlo1 : mLo < 1) :
    g * mHi < g * mLo ∧
    g * mLo < g ∧
    g * mLo < 1 ∧
    (∀ n : Nat, ((g * mHi) ^ (n + 1)) ^ 2 * ((g * mLo) ^ n) ^ 2 <
      ((g * mHi) ^ n) ^ 2 * ((g * mLo) ^ (n + 1)) ^ 2) := by
  have h1 : g * mHi < g * mLo := by
    have := Rat.mul_pos hg0 (show 0 < mLo - mHi by grind); grind
  have h2 : g * mLo < g := by
    have := Rat.mul_pos hg0 (show 0 < 1 - mLo by grind); grind
  refine ⟨h1, h2, by grind, fun n => ?_⟩
  have pa : 0 < g * mHi := Rat.mul_pos hg0 hhi0
  have pb : 0 < g * mLo := Rat.mul_pos hg0 (by grind)
  have pna := pow_pos' pa n
  have pnb := pow_pos' pb n
  have hdiff : 0 < (g * mLo) ^ 2 - (g * mHi) ^ 2 := by
    have := Rat.mul_pos (show 0 < g * mLo - g * mHi by grind) (show 0 < g * mLo + g * mHi by grind)
    grind
  have hpos : 0 < ((g * mHi) ^ n) ^ 2 * ((g * mLo) ^ n) ^ 2 :=
    Rat.mul_pos (sq_pos (by grind)) (sq_pos (by grind))
  have hbig := Rat.mul_pos hpos hdiff
  rw [Rat.pow_succ (q := g * mHi), Rat.pow_succ (q := g * mLo)]
  generalize (g * mHi) ^ n = x at *
  generalize (g * mLo) ^ n = y at *
  grind

/-! ## 定理 12.5: 弦とボディ／ネック共鳴の微小結合の受動性 -/

/-- **定理 12.5(ソリッド／セミホロウボディ共鳴との微小結合は発散せず、必ず減衰する)**
弦の減衰 `0 ≤ g < 1`・ボディ共鳴モードの減衰 `0 ≤ r < 1`・エネルギー保存結合 `c² + s² = 1` に対して、
`n` ステップ後の合計エネルギーは `max(g², r²)ⁿ` 倍以下で厳密に有界かつ減衰する。 -/
theorem theorem_12_5_body_coupling_passive (g r : Rat) (hg0 : 0 ≤ g) (hg1 : g < 1)
    (hr0 : 0 ≤ r) (hr1 : r < 1) :
    ∀ c s u b : Rat, c ^ 2 + s ^ 2 = 1 →
      (turnV g c s u b ^ 2 + turnH r c s u b ^ 2 ≤ larger (g ^ 2) (r ^ 2) * (u ^ 2 + b ^ 2)) ∧
      (∀ n : Nat,
        (turns g r c s u b n).1 ^ 2 + (turns g r c s u b n).2 ^ 2 ≤
          larger (g ^ 2) (r ^ 2) ^ n * (u ^ 2 + b ^ 2)) := by
  have h := theorem_9_1_dual_polarization_passive g r hg0 hg1 hr0 hr1
  intro c s u b hcs
  exact ⟨(h.1 c s u b hcs).1, h.2.1 c s u b hcs⟩

end GlauxTheory
