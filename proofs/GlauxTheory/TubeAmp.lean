import GlauxTheory.ElectricString

/-!
# 多段真空管アンプ・WDF アダプタ・FMV トーンスタック・電源サグ・スピーカーキャビネットの 5 定理

実機級の真空管アンプ＆キャビネット(`tube_amp`)が、**どんなハイゲイン設定・パームミュート強打・
トーン設定・サグ設定でも発散・ゼロ除算・暴走を起こさず、アナログ回路の受動性と有界性を守る**ことを確かめる。
`crates/glaux-dsp/src/tube_amp.rs` の処理と 1 対 1 で対応する。

* 数はすべて有理数 `Rat`(丸めの無い厳密な計算)。`sorry` と独自の公理は使わない。
-/

namespace GlauxTheory

private theorem rat_div_mul_cancel' {a b : Rat} (hb : b ≠ 0) : (a / b) * b = a := by
  rw [Rat.div_def, Rat.mul_assoc, Rat.inv_mul_cancel b hb, Rat.mul_one]

private theorem rat_div_lt_div' {a b c d : Rat} (hb : 0 < b) (hd : 0 < d) (h : a * d < c * b) :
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

private theorem rat_div_le_div' {a b c d : Rat} (hb : 0 < b) (hd : 0 < d) (h : a * d ≤ c * b) :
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

/-! ## 定理 13.1: 三極管グリッド電流バイアスシフトと非対称プレート飽和の有界性 -/

/-- 半波整流(正側のみ通すグリッド導通) -/
def posPart (v : Rat) : Rat := if 0 ≤ v then v else 0

/-- グリッド電流のバイアスシフト包絡の 1 ステップ更新 -/
def gridBiasStep (α b v : Rat) : Rat := (1 - α) * b + α * posPart v

/-- 非対称三極管プレート飽和(正側ソフトクリップ `kPos`、負側カットオフ `kNeg`) -/
def triodePlate (kPos kNeg x : Rat) : Rat :=
  if 0 ≤ x then x / (1 + kPos * x) else x / (1 - kNeg * x)

/-- **定理 13.1(三極管バイアスシフトと非対称プレート飽和は常に有界で偶数次倍音を生む)**
* バイアス平滑係数 `0 < α < 1` に対し、`0 ≤ b ≤ M`・`v ≤ M` なら更新後も `0 ≤ b' ≤ M`
* 正の飽和係数 `kPos, kNeg > 0` に対し、任意の入力 `x` で `-1 / kNeg < triodePlate kPos kNeg x < 1 / kPos`
* `kPos ≠ kNeg` のとき、任意の `x > 0` で `f(x) + f(-x) ≠ 0`(非対称による偶数次倍音が発生) -/
theorem theorem_13_1_triode_grid_bias_bounded (α kPos kNeg : Rat)
    (hα0 : 0 < α) (hα1 : α < 1) (hp : 0 < kPos) (hn : 0 < kNeg) :
    (∀ b v M : Rat, 0 ≤ b → b ≤ M → v ≤ M → 0 ≤ M →
      0 ≤ gridBiasStep α b v ∧ gridBiasStep α b v ≤ M) ∧
    (∀ x : Rat, -(1 / kNeg) < triodePlate kPos kNeg x ∧ triodePlate kPos kNeg x < 1 / kPos) ∧
    (kPos ≠ kNeg → ∀ x : Rat, 0 < x → triodePlate kPos kNeg x + triodePlate kPos kNeg (-x) ≠ 0) := by
  refine ⟨?_, ?_, ?_⟩
  · intro b v M hb hbm hvm hM
    unfold gridBiasStep posPart
    split
    · have h1 := Rat.mul_nonneg (show 0 ≤ 1 - α by grind) hb
      have h2 := Rat.mul_nonneg (show 0 ≤ α by grind) (show 0 ≤ v by grind)
      have h3 := Rat.mul_le_mul_of_nonneg_left hbm (show 0 ≤ 1 - α by grind)
      have h4 := Rat.mul_le_mul_of_nonneg_left hvm (show 0 ≤ α by grind)
      grind
    · have h1 := Rat.mul_nonneg (show 0 ≤ 1 - α by grind) hb
      have h3 := Rat.mul_le_mul_of_nonneg_left hbm (show 0 ≤ 1 - α by grind)
      have h4 := Rat.mul_nonneg (show 0 ≤ α by grind) hM
      grind
  · intro x
    unfold triodePlate
    split
    · rename_i hx
      have hd : 0 < 1 + kPos * x := by
        have := Rat.mul_nonneg (show 0 ≤ kPos by grind) hx; grind
      have hneg_lt : -(1 / kNeg) < 0 := by
        have hpos : 0 < 1 / kNeg := by
          have := rat_div_lt_div' (show 0 < (1 : Rat) by grind) hn (a := 0) (c := 1) (by grind)
          have h0 : (0 : Rat) / 1 = 0 := by rw [Rat.div_def]; grind
          grind
        grind
      have hge0 : 0 ≤ x / (1 + kPos * x) := by
        have := rat_div_le_div' (show 0 < (1 : Rat) by grind) hd (a := 0) (c := x) (by grind)
        have h0 : (0 : Rat) / 1 = 0 := by rw [Rat.div_def]; grind
        grind
      have hup : x / (1 + kPos * x) < 1 / kPos :=
        rat_div_lt_div' hd hp (a := x) (c := 1) (by grind)
      exact ⟨by grind, hup⟩
    · rename_i hx
      have hnegx : 0 < -x := by grind
      have hd : 0 < 1 - kNeg * x := by
        have := Rat.mul_pos hn hnegx; grind
      have hlow : -(1 / kNeg) < x / (1 - kNeg * x) := by
        have h1 := rat_div_lt_div' hn hd (a := -1) (c := x) (by grind)
        have h2 : -(1 / kNeg) = (-1) / kNeg := by rw [Rat.div_def, Rat.div_def]; grind
        rw [h2]; exact h1
      have hle0 : x / (1 - kNeg * x) < 0 := by
        have := rat_div_lt_div' hd (show 0 < (1 : Rat) by grind) (a := x) (c := 0) (by grind)
        have h0 : (0 : Rat) / 1 = 0 := by rw [Rat.div_def]; grind
        grind
      have hpos_up : 0 < 1 / kPos := by
        have := rat_div_lt_div' (show 0 < (1 : Rat) by grind) hp (a := 0) (c := 1) (by grind)
        have h0 : (0 : Rat) / 1 = 0 := by rw [Rat.div_def]; grind
        grind
      exact ⟨hlow, by grind⟩
  · intro hne x hx
    unfold triodePlate
    have h1 : 0 ≤ x := by grind
    have h2 : ¬(0 ≤ -x) := by grind
    simp only [h1, h2, ↓reduceIte]
    have hdp : 0 < 1 + kPos * x := by have := Rat.mul_pos hp hx; grind
    have hdn : 0 < 1 - kNeg * -x := by have := Rat.mul_pos hn hx; grind
    have hdp0 : 1 + kPos * x ≠ 0 := by grind
    have hdn0 : 1 - kNeg * -x ≠ 0 := by grind
    intro heq
    have hmul := congrArg (fun z => z * (1 + kPos * x) * (1 - kNeg * -x)) heq
    have hl1 : (x / (1 + kPos * x) + -x / (1 - kNeg * -x)) * (1 + kPos * x) * (1 - kNeg * -x) =
        ((x / (1 + kPos * x)) * (1 + kPos * x)) * (1 - kNeg * -x) +
        ((-x / (1 - kNeg * -x)) * (1 - kNeg * -x)) * (1 + kPos * x) := by grind
    rw [hl1, rat_div_mul_cancel' hdp0, rat_div_mul_cancel' hdn0] at hmul
    have hdiff : x * (1 - kNeg * -x) + -x * (1 + kPos * x) = x ^ 2 * (kNeg - kPos) := by grind
    rw [hdiff] at hmul
    have hx2 : 0 < x ^ 2 := sq_pos (by grind)
    have : x ^ 2 * (kNeg - kPos) = 0 := by grind
    have hkn : kNeg - kPos = 0 := by
      rcases Rat.mul_eq_zero.mp this with h | h
      · grind
      · exact h
    grind

/-! ## 定理 13.2: WDF(Wave Digital Filter) 2 ポートアダプタの厳密電力保存 -/

/-- ポート抵抗 `R₁, R₂` の WDF 電圧波反射係数 `γ = (R₂ - R₁) / (R₁ + R₂) = (G₁ - G₂) / (G₁ + G₂)` -/
def wdfGamma (R₁ R₂ : Rat) : Rat := (R₂ - R₁) / (R₁ + R₂)

/-- WDF 2 ポートアダプタの散乱(入射波 `a₁, a₂` → 反射波 `b₁, b₂`) -/
def wdfScatter (R₁ R₂ a₁ a₂ : Rat) : Rat × Rat :=
  let γ := wdfGamma R₁ R₂
  (γ * a₁ + (1 - γ) * a₂, (1 + γ) * a₁ - γ * a₂)

/-- **定理 13.2(WDF 2 ポートアダプタは任意の正の素子値で電力を厳密保存する)**
任意の `R₁ > 0, R₂ > 0` に対し:
* 反射係数は `-1 < γ < 1`
* 任意の入射波 `(a₁, a₂)` についてポート電力和が厳密に保存される:
  `b₁² / R₁ + b₂² / R₂ = a₁² / R₁ + a₂² / R₂` -/
theorem theorem_13_2_wdf_adaptor_power_conservation (R₁ R₂ : Rat) (h1 : 0 < R₁) (h2 : 0 < R₂) :
    (-1 < wdfGamma R₁ R₂ ∧ wdfGamma R₁ R₂ < 1) ∧
    (∀ a₁ a₂ : Rat,
      let p := wdfScatter R₁ R₂ a₁ a₂
      p.1 ^ 2 / R₁ + p.2 ^ 2 / R₂ = a₁ ^ 2 / R₁ + a₂ ^ 2 / R₂) := by
  have hsum : 0 < R₁ + R₂ := by grind
  have hsum0 : R₁ + R₂ ≠ 0 := by grind
  have h10 : R₁ ≠ 0 := by grind
  have h20 : R₂ ≠ 0 := by grind
  refine ⟨⟨?_, ?_⟩, ?_⟩
  · unfold wdfGamma
    have h := rat_div_lt_div' (show 0 < (1 : Rat) by grind) hsum (a := -1) (c := R₂ - R₁) (by grind)
    have hneg : (-1 : Rat) / 1 = -1 := by rw [Rat.div_def]; grind
    grind
  · unfold wdfGamma
    have h := rat_div_lt_div' hsum (show 0 < (1 : Rat) by grind) (a := R₂ - R₁) (c := 1) (by grind)
    have hone : (1 : Rat) / 1 = 1 := by rw [Rat.div_def]; grind
    grind
  · intro a₁ a₂
    dsimp only [wdfScatter, wdfGamma]
    have hγ : ((R₂ - R₁) / (R₁ + R₂)) * (R₁ + R₂) = R₂ - R₁ := rat_div_mul_cancel' hsum0
    generalize (R₂ - R₁) / (R₁ + R₂) = γ at hγ ⊢
    have hden0 : R₁ * R₂ ≠ 0 := by
      intro hz; rcases Rat.mul_eq_zero.mp hz with h | h <;> grind
    have hpoly :
        (γ * a₁ + (1 - γ) * a₂) ^ 2 * R₂ + ((1 + γ) * a₁ - γ * a₂) ^ 2 * R₁ =
          a₁ ^ 2 * R₂ + a₂ ^ 2 * R₁ := by
      have h1g : (1 - γ) * (R₁ + R₂) = 2 * R₁ := by grind
      have h2g : (1 + γ) * (R₁ + R₂) = 2 * R₂ := by grind
      have hmul :
          ((γ * a₁ + (1 - γ) * a₂) ^ 2 * R₂ + ((1 + γ) * a₁ - γ * a₂) ^ 2 * R₁) * (R₁ + R₂) ^ 2 =
            (a₁ ^ 2 * R₂ + a₂ ^ 2 * R₁) * (R₁ + R₂) ^ 2 := by
        have l : ((γ * a₁ + (1 - γ) * a₂) ^ 2 * R₂ + ((1 + γ) * a₁ - γ * a₂) ^ 2 * R₁) * (R₁ + R₂) ^ 2 =
            (γ * (R₁ + R₂) * a₁ + (1 - γ) * (R₁ + R₂) * a₂) ^ 2 * R₂ +
            ((1 + γ) * (R₁ + R₂) * a₁ - γ * (R₁ + R₂) * a₂) ^ 2 * R₁ := by grind
        rw [l, hγ, h1g, h2g]
        have k1 : ((R₂ - R₁) ^ 2 + 4 * R₁ * R₂) = (R₁ + R₂) ^ 2 := by grind
        have e :
            ((R₂ - R₁) * a₁ + 2 * R₁ * a₂) ^ 2 * R₂ + (2 * R₂ * a₁ - (R₂ - R₁) * a₂) ^ 2 * R₁ =
              (a₁ ^ 2 * R₂ + a₂ ^ 2 * R₁) * ((R₂ - R₁) ^ 2 + 4 * R₁ * R₂) := by grind
        rw [e, k1]
      have hsq0 : (R₁ + R₂) ^ 2 ≠ 0 := by
        have := sq_pos hsum0; grind
      have hcan := congrArg (fun z => z * ((R₁ + R₂) ^ 2)⁻¹) hmul
      have hc : ∀ z : Rat, z * (R₁ + R₂) ^ 2 * ((R₁ + R₂) ^ 2)⁻¹ = z := fun z => by
        rw [Rat.mul_assoc, Rat.mul_inv_cancel _ hsq0, Rat.mul_one]
      rw [hc, hc] at hcan
      exact hcan
    have hdiv := congrArg (fun z => z / (R₁ * R₂)) hpoly
    have split_div : ∀ u v : Rat, (u * R₂ + v * R₁) / (R₁ * R₂) = u / R₁ + v / R₂ := fun u v => by
      have hmul : ((u * R₂ + v * R₁) / (R₁ * R₂)) * (R₁ * R₂) = (u / R₁ + v / R₂) * (R₁ * R₂) := by
        rw [rat_div_mul_cancel' hden0]
        have r : (u / R₁ + v / R₂) * (R₁ * R₂) = ((u / R₁) * R₁) * R₂ + ((v / R₂) * R₂) * R₁ := by grind
        rw [r, rat_div_mul_cancel' h10, rat_div_mul_cancel' h20]
      have hinv := congrArg (fun z => z * (R₁ * R₂)⁻¹) hmul
      have hc : ∀ z : Rat, z * (R₁ * R₂) * (R₁ * R₂)⁻¹ = z := fun z => by
        rw [Rat.mul_assoc, Rat.mul_inv_cancel _ hden0, Rat.mul_one]
      rw [hc, hc] at hinv
      exact hinv
    rw [split_div, split_div] at hdiv
    exact hdiv

/-! ## 定理 13.3: パッシブ FMV 3 バンドトーンスタックの有界性と全閉無音 -/

/-- 受動 FMV トーンスタックの合成ゲイン(Bass / Mid / Treble の 3 ポット `0..1`) -/
def fmvGain (wB wM wT b m t : Rat) : Rat := wB * b + wM * m + wT * t

/-- **定理 13.3(パッシブ FMV トーンスタックは一切ブースト増幅せず、全 0 で完全無音)**
受動分圧重み `wB, wM, wT ≥ 0`・`wB + wM + wT ≤ 1` に対し:
* 任意のつまみ `b, m, t ∈ [0, 1]` で `0 ≤ fmvGain ≤ 1`
* 全つまみ 0(`b = m = t = 0`)で厳密に `0`(実機 FMV トーンスタック固有の性質)
* Mid を 0 に絞ると中域が完全に抜け、残りは `wB * b + wT * t`(スクープ) -/
theorem theorem_13_3_fmv_tonestack_passive_bounds (wB wM wT : Rat)
    (hb : 0 ≤ wB) (hm : 0 ≤ wM) (ht : 0 ≤ wT) (hsum : wB + wM + wT ≤ 1) :
    (∀ b m t : Rat, 0 ≤ b → b ≤ 1 → 0 ≤ m → m ≤ 1 → 0 ≤ t → t ≤ 1 →
      0 ≤ fmvGain wB wM wT b m t ∧ fmvGain wB wM wT b m t ≤ 1) ∧
    fmvGain wB wM wT 0 0 0 = 0 ∧
    (∀ b t : Rat, fmvGain wB wM wT b 0 t = wB * b + wT * t) := by
  refine ⟨?_, ?_, ?_⟩
  · intro b m t hb0 hb1 hm0 hm1 ht0 ht1
    unfold fmvGain
    have b1 := Rat.mul_nonneg hb hb0
    have m1 := Rat.mul_nonneg hm hm0
    have t1 := Rat.mul_nonneg ht ht0
    have b2 := Rat.mul_le_mul_of_nonneg_left hb1 hb
    have m2 := Rat.mul_le_mul_of_nonneg_left hm1 hm
    have t2 := Rat.mul_le_mul_of_nonneg_left ht1 ht
    grind
  · unfold fmvGain; grind
  · intro b t; unfold fmvGain; grind

/-! ## 定理 13.4: パワー管の電源サグ(B+ 電圧低下)の単調有界性 -/

/-- 電源コンデンサ電圧低下 `s ≥ 0` に対するパワー管供給電圧比 `1 / (1 + κ s)` -/
def sagSupply (κ s : Rat) : Rat := 1 / (1 + κ * s)

/-- **定理 13.4(パワー管電源サグは単調にヘッドルームを下げ、決してゼロ割れも暴走もしない)**
サグ強さ `κ ≥ 0` に対し:
* 任意の負荷 `s ≥ 0` で `0 < sagSupply κ s ≤ 1`
* 負荷が増える(`0 ≤ s₁ ≤ s₂`)ほど供給電圧は単調減少(`sagSupply κ s₂ ≤ sagSupply κ s₁`)
* 無負荷(`s = 0`)では定格電圧 `1` -/
theorem theorem_13_4_power_sag_gain_monotone (κ : Rat) (hκ : 0 ≤ κ) :
    (∀ s : Rat, 0 ≤ s → 0 < sagSupply κ s ∧ sagSupply κ s ≤ 1) ∧
    (∀ s₁ s₂ : Rat, 0 ≤ s₁ → s₁ ≤ s₂ → sagSupply κ s₂ ≤ sagSupply κ s₁) ∧
    sagSupply κ 0 = 1 := by
  refine ⟨?_, ?_, ?_⟩
  · intro s hs
    unfold sagSupply
    have hks : 0 ≤ κ * s := Rat.mul_nonneg hκ hs
    have hd : 0 < 1 + κ * s := by grind
    have hgt0 : 0 < 1 / (1 + κ * s) := by
      have := rat_div_lt_div' (show 0 < (1 : Rat) by grind) hd (a := 0) (c := 1) (by grind)
      have h0 : (0 : Rat) / 1 = 0 := by rw [Rat.div_def]; grind
      grind
    have hle1 : 1 / (1 + κ * s) ≤ 1 := by
      have := rat_div_le_div' hd (show 0 < (1 : Rat) by grind) (a := 1) (c := 1) (by grind)
      have h1 : (1 : Rat) / 1 = 1 := by rw [Rat.div_def]; grind
      grind
    exact ⟨hgt0, hle1⟩
  · intro s₁ s₂ hs1 hle
    unfold sagSupply
    have hs2 : 0 ≤ s₂ := Rat.le_trans hs1 hle
    have hd1 : 0 < 1 + κ * s₁ := by have := Rat.mul_nonneg hκ hs1; grind
    have hd2 : 0 < 1 + κ * s₂ := by have := Rat.mul_nonneg hκ hs2; grind
    have hord : κ * s₁ ≤ κ * s₂ := Rat.mul_le_mul_of_nonneg_left hle hκ
    exact rat_div_le_div' hd2 hd1 (a := 1) (c := 1) (by grind)
  · unfold sagSupply; rw [Rat.div_def]; grind

/-! ## 定理 13.5: スピーカーコーン非線形飽和とキャビネット共振の受動性 -/

/-- スピーカーコーンの変位飽和 `x / (1 + c |x|)` -/
def coneSat (c x : Rat) : Rat := x / (1 + c * x.abs)

/-- **定理 13.5(スピーカーコーン飽和は厳密縮小であり、キャビネット共振 TPT SVF と組んでも発散しない)**
飽和強さ `c > 0` に対し:
* 任意の入力 `x` で `|coneSat c x| ≤ |x|`(エネルギーを増やさない縮小写像)
* 任意の入力 `x` で `|coneSat c x| < 1 / c`(大出力でも頭打ちで有界)
* キャビネット多帯域共振の TPT SVF(`g > 0, k > 0`)は入力 0 でエネルギー単調非増加 -/
theorem theorem_13_5_speaker_cone_passive (c g k : Rat) (hc : 0 < c) (hg : 0 < g) (hk : 0 < k) :
    (∀ x : Rat, (coneSat c x).abs ≤ x.abs ∧ (coneSat c x).abs < 1 / c) ∧
    (∀ ic1 ic2 : Rat,
      let p := tptSvfStep g k ic1 ic2
      svfEnergy p.1 p.2 ≤ svfEnergy ic1 ic2) := by
  refine ⟨fun x => ?_, fun ic1 ic2 => (theorem_12_3_rlc_tone_passive g k hg hk).1 ic1 ic2 |>.2⟩
  unfold coneSat
  have hxa : 0 ≤ x.abs := by unfold Rat.abs; split <;> grind
  have hd : 0 < 1 + c * x.abs := by have := Rat.mul_nonneg (show 0 ≤ c by grind) hxa; grind
  have hya : -x.abs ≤ x ∧ x ≤ x.abs := abs_le_iff.mp (Rat.le_refl (a := x.abs))
  have hdiv_abs : (x / (1 + c * x.abs)).abs = x.abs / (1 + c * x.abs) := by
    have h1 : x / (1 + c * x.abs) ≤ x.abs / (1 + c * x.abs) :=
      rat_div_le_div' hd hd (by have := Rat.mul_le_mul_of_nonneg_right hya.2 (show 0 ≤ 1 + c * x.abs by grind); grind)
    have h2 : -(x.abs / (1 + c * x.abs)) ≤ x / (1 + c * x.abs) := by
      have hm := rat_div_le_div' hd hd (a := -x.abs) (c := x)
        (by have := Rat.mul_le_mul_of_nonneg_right hya.1 (show 0 ≤ 1 + c * x.abs by grind); grind)
      have hneg : -(x.abs / (1 + c * x.abs)) = (-x.abs) / (1 + c * x.abs) := by
        rw [Rat.div_def, Rat.div_def]; grind
      rw [hneg]; exact hm
    have hle : (x / (1 + c * x.abs)).abs ≤ x.abs / (1 + c * x.abs) := abs_le_iff.mpr ⟨h2, h1⟩
    have hge : x.abs / (1 + c * x.abs) ≤ (x / (1 + c * x.abs)).abs := by
      have ha : x.abs = x ∨ x.abs = -x := by
        unfold Rat.abs; split
        · left; rfl
        · right; rfl
      rcases ha with r | r
      · rw [r]
        have := abs_le_iff.mp (Rat.le_refl (a := (x / (1 + c * x.abs)).abs)); grind
      · have hneg : (-x) / (1 + c * x.abs) = -(x / (1 + c * x.abs)) := by
          rw [Rat.div_def, Rat.div_def]; grind
        have hself := abs_le_iff.mp (Rat.le_refl (a := (x / (1 + c * x.abs)).abs))
        have hrhs : x.abs / (1 + c * x.abs) = -(x / (1 + c * x.abs)) := by
          conv => lhs; arg 1; rw [r]
          exact hneg
        grind
    grind
  rw [hdiv_abs]
  constructor
  · have h := rat_div_le_div' hd (show 0 < (1 : Rat) by grind) (a := x.abs) (c := x.abs)
      (by have := Rat.mul_nonneg hxa (show 0 ≤ c * x.abs by exact Rat.mul_nonneg (show 0 ≤ c by grind) hxa); grind)
    have h1 : x.abs / 1 = x.abs := by rw [Rat.div_def]; grind
    grind
  · exact rat_div_lt_div' hd hc (a := x.abs) (c := 1) (by grind)

end GlauxTheory
