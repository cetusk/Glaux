import GlauxTheory.InverseRender

/-!
# 音符をトラックへ振り分ける段の 5 定理

選び直した音符をトラックへ分ける方法の、代数としての正しさを確かめる。
`crates/glaux-engine/src/track_partition.rs` の処理と対応する。

* 数はすべて有理数 `Rat`(丸めの無い厳密な計算)。`sorry` と独自の公理は使わない。
* どれも**仮定した模型の中での**性質。特に 4.4 は「違うトラックを 1 つに潰すと、必ず罰則より大きく悪くなる」という
  仮定が要で、実際の曲では同じ音域・同じ位置・同じ音色のトラックで崩れる。各定理の説明に、置いた仮定を書く。
-/

namespace GlauxTheory

/-! ## 準備: 有限和 -/

theorem sumTo_mono {n : Nat} {f g : Nat → Rat} (h : ∀ i, i < n → f i ≤ g i) :
    sumTo n f ≤ sumTo n g := by
  induction n with
  | zero => exact Rat.le_refl
  | succ n ih =>
    have h1 := ih (fun i hi => h i (Nat.lt_succ_of_lt hi))
    have h2 := h n (Nat.lt_succ_self n)
    simp only [sumTo]
    grind

theorem sumTo_add_fun (n : Nat) (f g : Nat → Rat) :
    sumTo n (fun i => f i + g i) = sumTo n f + sumTo n g := by
  induction n with
  | zero => simp only [sumTo]; grind
  | succ n ih => simp only [sumTo, ih]; grind

/-- 足す順を入れ替えても和は同じ -/
theorem sumTo_comm (m n : Nat) (f : Nat → Nat → Rat) :
    sumTo m (fun i => sumTo n (fun j => f i j)) = sumTo n (fun j => sumTo m (fun i => f i j)) := by
  induction m with
  | zero =>
    simp only [sumTo]
    exact (sumTo_zero n).symm
  | succ m ih =>
    simp only [sumTo]
    rw [ih, sumTo_add_fun]

theorem sumTo_one (n : Nat) : sumTo n (fun _ => 1) = n := by
  induction n with
  | zero => rfl
  | succ n ih =>
    have h : ((n + 1 : Nat) : Rat) = (n : Rat) + 1 := Rat.natCast_add _ _
    simp only [sumTo, ih, h]

/-- 負でない数の和は、どの 1 つよりも小さくない -/
theorem le_sumTo {n : Nat} {f : Nat → Rat} (h : ∀ i, i < n → 0 ≤ f i) {k : Nat} (hk : k < n) :
    f k ≤ sumTo n f := by
  induction n with
  | zero => omega
  | succ n ih =>
    have h0 := sumTo_nonneg (fun i hi => h i (Nat.lt_succ_of_lt hi))
    have h1 := h n (Nat.lt_succ_self n)
    simp only [sumTo]
    rcases Nat.lt_or_ge k n with hk' | hk'
    · have := ih (fun i hi => h i (Nat.lt_succ_of_lt hi)) hk'
      grind
    · have : k = n := by omega
      subst this
      grind

/-- 負でない数の和は、違う 2 つの和より小さくない -/
theorem add_le_sumTo {n : Nat} {f : Nat → Rat} (h : ∀ i, i < n → 0 ≤ f i) {j k : Nat}
    (hjk : j < k) (hk : k < n) : f j + f k ≤ sumTo n f := by
  induction n with
  | zero => omega
  | succ n ih =>
    have h1 := h n (Nat.lt_succ_self n)
    simp only [sumTo]
    rcases Nat.lt_or_ge k n with hk' | hk'
    · have := ih (fun i hi => h i (Nat.lt_succ_of_lt hi)) hk'
      grind
    · have hkn : k = n := by omega
      subst hkn
      have := le_sumTo (fun i hi => h i (Nat.lt_succ_of_lt hi)) hjk
      grind

/-! ## 定理 4.1 -/

/-- 調波の割合 `H / (H + P)` -/
def harmonicRatio (H P : Rat) : Rat := H / (H + P)

/-- **定理 4.1** 調波の層 `H > 0` と打楽器の層 `P ≥ 0` の和 `X = H + P` から:

* 打楽器の層をちょうど差し引けば、残りは調波の層そのもので、調波の割合は 1
* `P > 0` なら、差し引く前の割合は 1 より小さい(だから必ず良くなる)
* `P = 0` なら、差し引いても何も変わらない
* 打楽器の層の一部 `0 < Q ≤ P` しか差し引けなくても、割合は必ず上がる

仮定: エネルギーが足し算になり、**打楽器の層を(多くても `P` まで)正しく見積もれる**こと。
調波の層まで削る見積もり(`Q > P`)では、割合が上がっても調波の音は失われる(`over_subtraction_loses_harmonic`)。
音の立ち上がりは打楽器と同じ形をしているので、実際の音ではこれが起きる。曲で測ると、先に差し引いても余分な音符の
総数は減らず、当たりが減ったので、曲から起こす経路では使っていない(調査文書 13.29 節) -/
theorem theorem_4_1_percussive_subtraction (H P : Rat) (hH : 0 < H) (hP : 0 ≤ P) :
    let X := H + P
    X - P = H ∧
    (X - P) / (X - P) = 1 ∧
    (0 < P → harmonicRatio H P < 1 ∧ harmonicRatio H P < (X - P) / (X - P)) ∧
    (P = 0 → X - P = X ∧ harmonicRatio H P = 1) ∧
    (∀ Q : Rat, 0 < Q → Q ≤ P → harmonicRatio H P < H / (X - Q)) := by
  have hX : H + P - P = H := by grind
  have hone : H / H = 1 := by rw [Rat.div_def]; exact Rat.mul_inv_cancel _ (by grind)
  have hsum : 0 < H + P := by grind
  -- 分母が小さくなれば、割合は上がる
  have key : ∀ d : Rat, 0 < d → d < H + P → H / (H + P) < H / d := by
    intro d hd hlt
    have i1 := Rat.inv_pos.mpr hd
    have i2 := Rat.inv_pos.mpr hsum
    have e1 : d * d⁻¹ = 1 := Rat.mul_inv_cancel _ (by grind)
    have e2 : (H + P) * (H + P)⁻¹ = 1 := Rat.mul_inv_cancel _ (by grind)
    rw [Rat.div_def, Rat.div_def]
    generalize d⁻¹ = u at i1 e1 ⊢
    generalize (H + P)⁻¹ = v at i2 e2 ⊢
    generalize H + P = s at hlt e2 hsum
    have h1 := Rat.mul_pos (Rat.mul_pos (show 0 < s - d by grind) i1) i2
    have h2 : (s - d) * u * v = u - v := by grind
    rw [h2] at h1
    have h3 := Rat.mul_pos hH h1
    grind
  refine ⟨hX, by rw [hX]; exact hone, ?_, ?_, ?_⟩
  · intro hp
    have := key H hH (by grind)
    rw [hone] at this
    refine ⟨this, ?_⟩
    rw [hX, hone]
    exact this
  · intro h0
    subst h0
    refine ⟨by grind, ?_⟩
    have : H + 0 = H := by grind
    unfold harmonicRatio
    rw [this]
    exact hone
  · intro Q hQ hQP
    exact key (H + P - Q) (by grind) (by grind)

/-- 定理 4.1 の限界: 打楽器の層より多く差し引くと、残りは調波の層より必ず小さくなる -/
theorem over_subtraction_loses_harmonic (H P Q : Rat) (h : P < Q) : H + P - Q < H := by grind

/-! ## 定理 4.2 -/

/-- **定理 4.2** トラックの中では、どの音符も同じ倍音の比 `r = a₂ / a₁` を持つとする。

* その音だけが鳴っている区間の観測 `(Y₁, Y₂) = (γ a₁, γ a₂)` から、`r` は音の大きさ `γ` によらず 1 つに決まる
* 同じトラックの別の音(大きさ `γ'`)に、大きさ `β ≥ 0` のオクターブ上の音が重なったとき、
  トラックの比で説明した残り `Y₂' − r Y₁'` はちょうど `β b₁`。だから、残りが正なのはオクターブ上の音が鳴っているときだけで、
  鳴っていなければ(= 自分の倍音しか無ければ)ちょうど 0

3.3 の限界(倍音の並びを自由に選べるなら見分けられない)を、並びをトラックで 1 つに縛ることで外している。
仮定: 倍音の比がトラックの中で変わらない(強さ・音域・フィルタの動きで変わる音色では崩れる)、
どこかに 1 音だけの区間がある、そのビンにほかのトラックの音が無い -/
theorem theorem_4_2_shared_timbre_octave (a₁ a₂ b₁ γ γ' β : Rat) (h₁ : 0 < a₁) (hb : 0 < b₁)
    (hγ : 0 < γ) (hβ : 0 ≤ β) :
    let r := (γ * a₂) / (γ * a₁)
    let Y₁' := γ' * a₁
    let Y₂' := γ' * a₂ + β * b₁
    r = a₂ / a₁ ∧
    (∀ r' : Rat, r' * (γ * a₁) = γ * a₂ ↔ r' = r) ∧
    Y₂' - r * Y₁' = β * b₁ ∧
    (0 < Y₂' - r * Y₁' ↔ 0 < β) ∧
    (Y₂' - r * Y₁' = 0 ↔ β = 0) := by
  have hga := Rat.mul_pos hγ h₁
  have e0 : a₁ * a₁⁻¹ = 1 := Rat.mul_inv_cancel _ (by grind)
  have e1 : (γ * a₁) * (γ * a₁)⁻¹ = 1 := Rat.mul_inv_cancel _ (by grind)
  have hr : (γ * a₂) / (γ * a₁) = a₂ / a₁ := by
    rw [Rat.div_def, Rat.div_def]
    generalize (γ * a₁)⁻¹ = v at e1
    generalize a₁⁻¹ = u at e0 ⊢
    -- γ a₂ v = a₂ u (γ a₁ v) = a₂ u
    have : γ * a₂ * v = a₂ * u * (γ * a₁ * v) + a₂ * γ * v * (1 - a₁ * u) := by grind
    rw [this, e1, e0]
    grind
  have hres : γ' * a₂ + β * b₁ - (γ * a₂) / (γ * a₁) * (γ' * a₁) = β * b₁ := by
    rw [hr, Rat.div_def]
    generalize a₁⁻¹ = u at e0 ⊢
    have : a₂ * u * (γ' * a₁) = γ' * a₂ * (a₁ * u) := by grind
    rw [this, e0]
    grind
  have hzero : β * b₁ = 0 → β = 0 := by
    intro h
    rcases Rat.mul_eq_zero.mp h with h | h
    · exact h
    · grind
  refine ⟨hr, ?_, hres, ?_, ?_⟩
  · intro r'
    constructor
    · intro h
      rw [Rat.div_def, ← h, Rat.mul_assoc, e1]
      grind
    · intro h
      rw [h, Rat.div_def, Rat.mul_assoc, Rat.mul_comm (γ * a₁)⁻¹, e1]
      grind
  · rw [hres]
    constructor
    · intro h
      apply Classical.byContradiction
      intro hn
      have : β = 0 := by grind
      rw [this] at h
      grind
    · intro h; exact Rat.mul_pos h hb
  · rw [hres]
    constructor
    · exact hzero
    · intro h; rw [h]; grind

/-! ## 定理 4.3 -/

/-- **定理 4.3** 代表の決め直し(`μ`)と割り当ての決め直し(`z`)を交互に繰り返す。目的関数 `J ≥ 0` が、
どちらの決め直しでも増えないなら:

* 目的関数は、繰り返しを通して増えない
* どの回も `ε > 0` 以上良くなっている間だけ続けるなら、回数 `n` は `n·ε ≤ J₀` を満たす
* だから回数には、始めの割り当てと代表だけで決まる上限がある

止まった所が最良とは限らない(始めの割り当てに左右される)。実装は回数の上限も別に持つ -/
theorem theorem_4_3_alternating_finite {ζ ξ : Type} (J : ζ → ξ → Rat) (ε : Rat)
    (hJ : ∀ z μ, 0 ≤ J z μ) (hε : 0 < ε) :
    (∀ (z : Nat → ζ) (μ : Nat → ξ) (n : Nat),
      (∀ k, k < n → J (z k) (μ (k + 1)) ≤ J (z k) (μ k)) →
      (∀ k, k < n → J (z (k + 1)) (μ (k + 1)) ≤ J (z k) (μ (k + 1))) →
      (∀ k, k ≤ n → J (z k) (μ k) ≤ J (z 0) (μ 0)) ∧
      ((∀ k, k < n → J (z (k + 1)) (μ (k + 1)) + ε ≤ J (z k) (μ k)) →
        n * ε ≤ J (z 0) (μ 0))) ∧
    (∀ (z₀ : ζ) (μ₀ : ξ), ∃ N : Nat, ∀ (z : Nat → ζ) (μ : Nat → ξ) (n : Nat),
      z 0 = z₀ → μ 0 = μ₀ →
      (∀ k, k < n → J (z (k + 1)) (μ (k + 1)) + ε ≤ J (z k) (μ k)) → n < N) := by
  have bound : ∀ (z : Nat → ζ) (μ : Nat → ξ) (n : Nat),
      (∀ k, k < n → J (z (k + 1)) (μ (k + 1)) + ε ≤ J (z k) (μ k)) →
      J (z n) (μ n) + n * ε ≤ J (z 0) (μ 0) := by
    intro z μ n h
    induction n with
    | zero =>
      have : ((0 : Nat) : Rat) = 0 := rfl
      rw [this]; grind
    | succ n ih =>
      have h1 := ih (fun k hk => h k (Nat.lt_succ_of_lt hk))
      have h2 := h n (Nat.lt_succ_self n)
      have h3 : ((n + 1 : Nat) : Rat) = (n : Rat) + 1 := Rat.natCast_add _ _
      rw [h3]; grind
  refine ⟨?_, ?_⟩
  · intro z μ n hμ hz
    refine ⟨?_, ?_⟩
    · intro k hk
      induction k with
      | zero => exact Rat.le_refl
      | succ k ih =>
        have h1 := ih (by omega)
        have h2 := hμ k (by omega)
        have h3 := hz k (by omega)
        grind
    · intro h
      have h1 := bound z μ n h
      have h2 := hJ (z n) (μ n)
      grind
  · intro z₀ μ₀
    obtain ⟨N, hN⟩ := exists_nat_mul_gt (J z₀ μ₀) hε
    refine ⟨N, ?_⟩
    intro z μ n hz hμ h
    apply Classical.byContradiction
    intro hn
    have h1 := bound z μ N (fun k hk => h k (by omega))
    have h2 := hJ (z N) (μ N)
    rw [hz, hμ] at h1
    grind

/-! ## 定理 4.4 -/

open Classical in
/-- 音符 `0..n` のうち、振り分け先が `c` で本当のトラックが `j` のものがあれば 1、無ければ 0 -/
noncomputable def meets (n : Nat) (z t : Nat → Nat) (c j : Nat) : Rat :=
  if ∃ i, i < n ∧ z i = c ∧ t i = j then 1 else 0

/-- 振り分け先 `c` に混ざった、余分な本当のトラックの数(1 つだけなら 0) -/
noncomputable def excess (n Ks : Nat) (z t : Nat → Nat) (c : Nat) : Rat :=
  sumTo Ks (meets n z t c) - 1

theorem meets_nonneg (n : Nat) (z t : Nat → Nat) (c j : Nat) : 0 ≤ meets n z t c j := by
  unfold meets
  split <;> decide

theorem meets_eq_one {n : Nat} {z t : Nat → Nat} {i : Nat} (hi : i < n) :
    meets n z t (z i) (t i) = 1 := by
  unfold meets
  rw [ite_eq_left ⟨i, hi, rfl, rfl⟩]

/-- 本当のトラックが `Ks` 個、振り分け先が `K` 個なら、混ざった余分は合わせて `Ks − K` 個以上 -/
theorem total_excess_ge (n K Ks : Nat) (z t : Nat → Nat) (hz : ∀ i, i < n → z i < K)
    (ht : ∀ j, j < Ks → ∃ i, i < n ∧ t i = j) :
    (Ks : Rat) - K ≤ sumTo K (excess n Ks z t) := by
  have h1 : sumTo K (excess n Ks z t) = sumTo K (fun c => sumTo Ks (meets n z t c)) - K := by
    have h := sumTo_add_fun K (excess n Ks z t) (fun _ => 1)
    rw [sumTo_one] at h
    have h' : sumTo K (fun c => excess n Ks z t c + 1) =
        sumTo K (fun c => sumTo Ks (meets n z t c)) := by
      apply sumTo_congr
      intro c _
      unfold excess
      grind
    grind
  have h2 : (Ks : Rat) ≤ sumTo Ks (fun j => sumTo K (fun c => meets n z t c j)) := by
    rw [← sumTo_one Ks]
    apply sumTo_mono
    intro j hj
    obtain ⟨i, hi, hij⟩ := ht j hj
    have h3 := le_sumTo (f := fun c => meets n z t c j) (fun c _ => meets_nonneg n z t c j) (hz i hi)
    have h4 := meets_eq_one (z := z) (t := t) hi
    rw [hij] at h4
    simp only [h4] at h3
    exact h3
  rw [h1, sumTo_comm]
  grind

/-- 空の振り分け先が無ければ、余分は負にならない -/
theorem excess_nonneg {n Ks : Nat} {z t : Nat → Nat} {c : Nat} (ht : ∀ i, i < n → t i < Ks)
    (hc : ∃ i, i < n ∧ z i = c) : 0 ≤ excess n Ks z t c := by
  obtain ⟨i, hi, rfl⟩ := hc
  have h1 := le_sumTo (f := meets n z t (z i)) (fun j _ => meets_nonneg n z t (z i) j) (ht i hi)
  rw [meets_eq_one hi] at h1
  unfold excess
  grind

/-- **定理 4.4** 音符 `0..n` の本当のトラックが `t`(`Ks` 個。どれにも音符がある)、振り分けが `z`(`K` 個。空のものは無い)。
まとまりの中の費用 `D` について:

* 本当の振り分けの費用は `D₀`(ばらつきが無ければ 0)
* 1 つの振り分け先に余分な本当のトラックが混ざるごとに、費用が `Δ` 以上増える。
  混ざりが無ければ `D₀` を下回らない(1 つのトラックを割っても得をしない)

とする。トラック 1 つの罰則 `α` が `0 < α < Δ` なら、`費用 + α × トラックの数` は、トラックの数が `Ks` のとき、
しかも違うトラックを混ぜていないときにだけ最小になる。

仮定が強い: 実際の曲では、同じ音域・同じ位置・似た音色のトラックは潰してもほとんど費用が増えず(`Δ` が小さい)、
1 つのトラックを割ると費用は少し減る。どちらも `α` で釣り合わせるしかなく、`Ks` はぴったりとは求まらない -/
theorem theorem_4_4_track_count_recovery (n Ks : Nat) (t : Nat → Nat) (D : Nat → (Nat → Nat) → Rat)
    (D₀ Δ α : Rat) (hα : 0 < α) (hαΔ : α < Δ)
    (htlt : ∀ i, i < n → t i < Ks) (ht : ∀ j, j < Ks → ∃ i, i < n ∧ t i = j)
    (htrue : D Ks t = D₀)
    (hmerge : ∀ K z, (∀ i, i < n → z i < K) → (∀ c, c < K → ∃ i, i < n ∧ z i = c) →
      D₀ + Δ * sumTo K (excess n Ks z t) ≤ D K z) :
    ∀ K z, (∀ i, i < n → z i < K) → (∀ c, c < K → ∃ i, i < n ∧ z i = c) →
      D Ks t + α * Ks ≤ D K z + α * K ∧
      (K ≠ Ks → D Ks t + α * Ks < D K z + α * K) ∧
      ((∃ i j, i < n ∧ j < n ∧ z i = z j ∧ t i ≠ t j) → D Ks t + α * Ks < D K z + α * K) := by
  intro K z hz hc
  have hD := hmerge K z hz hc
  have hE := total_excess_ge n K Ks z t hz ht
  have hnn : ∀ c, c < K → 0 ≤ excess n Ks z t c := fun c h => excess_nonneg htlt (hc c h)
  have hE0 := sumTo_nonneg hnn
  have hΔ : 0 < Δ := by grind
  have hmix : (∃ i j, i < n ∧ j < n ∧ z i = z j ∧ t i ≠ t j) →
      1 ≤ sumTo K (excess n Ks z t) := by
    rintro ⟨i, j, hi, hj, hzz, hne⟩
    have two : 2 ≤ sumTo Ks (meets n z t (z i)) := by
      have a := meets_eq_one (z := z) (t := t) hi
      have b := meets_eq_one (z := z) (t := t) hj
      rw [← hzz] at b
      have nn : ∀ k, k < Ks → 0 ≤ meets n z t (z i) k := fun k _ => meets_nonneg n z t (z i) k
      rcases Nat.lt_or_gt_of_ne hne with h | h
      · have := add_le_sumTo nn h (htlt j hj)
        grind
      · have := add_le_sumTo nn h (htlt i hi)
        grind
    have h1 : 1 ≤ excess n Ks z t (z i) := by unfold excess; grind
    have h2 := le_sumTo hnn (hz i hi)
    grind
  rw [htrue]
  generalize sumTo K (excess n Ks z t) = E at hD hE hE0 hmix
  have p1 := Rat.mul_nonneg (show 0 ≤ Δ - α by grind) hE0
  have p2 := Rat.mul_nonneg (Rat.le_of_lt hα) (show 0 ≤ E - ((Ks : Rat) - K) by grind)
  -- (Δ − α) E ≥ 0 と α (E − (Ks − K)) ≥ 0 を足す
  refine ⟨by grind, ?_, ?_⟩
  · intro hne
    rcases Nat.lt_or_gt_of_ne hne with h | h
    · have hlt : (K : Rat) < Ks := Rat.natCast_lt_natCast.mpr h
      have := Rat.mul_pos (show 0 < Δ - α by grind) (show 0 < E by grind)
      grind
    · have hlt : (Ks : Rat) < K := Rat.natCast_lt_natCast.mpr h
      have q1 := Rat.mul_pos hα (show 0 < (K : Rat) - Ks by grind)
      have q2 := Rat.mul_nonneg (Rat.le_of_lt hΔ) hE0
      grind
  · intro h
    have := hmix h
    have := Rat.mul_pos (show 0 < Δ - α by grind) (show 0 < E by grind)
    grind

/-! ## 定理 4.5 -/

/-- 音符(始まり・終わり・音の高さ) -/
structure NoteEvent where
  start : Rat
  fin : Rat
  pitch : Nat

/-- 使える音符: 始まりが終わりより前で、音の高さが MIDI の範囲 -/
def NoteEvent.valid (n : NoteEvent) : Prop := n.start < n.fin ∧ n.pitch ≤ 127

instance (n : NoteEvent) : Decidable n.valid := by unfold NoteEvent.valid; infer_instance

/-- 前の音符の終わりを、つなぐ音符の終わりまで延ばす(縮めない) -/
def NoteEvent.extend (a b : NoteEvent) : NoteEvent :=
  { a with fin := if a.fin ≤ b.fin then b.fin else a.fin }

/-- 続く音符を、`glue` が真なら 1 つにつなぐ -/
def joinNotes (glue : NoteEvent → NoteEvent → Bool) (a : NoteEvent) :
    List NoteEvent → List NoteEvent
  | [] => [a]
  | b :: l => if glue a b then joinNotes glue (a.extend b) l else a :: joinNotes glue b l

def joinSelected (glue : NoteEvent → NoteEvent → Bool) : List NoteEvent → List NoteEvent
  | [] => []
  | a :: l => joinNotes glue a l

/-- 音符をトラック `0..K` に分け、空のトラックを除く -/
def toTracks (K : Nat) (z : NoteEvent → Nat) (l : List NoteEvent) : List (List NoteEvent) :=
  ((List.range K).map (fun k => l.filter (fun n => z n == k))).filter (fun t => !t.isEmpty)

/-- 選ぶ → つなぐ → 音符ごとに直す(`fix`)→ 使えない音符を除く → トラックに分ける -/
def pipeline (keep : NoteEvent → Bool) (glue : NoteEvent → NoteEvent → Bool)
    (fix : NoteEvent → NoteEvent) (K : Nat) (z : NoteEvent → Nat) (l : List NoteEvent) :
    List (List NoteEvent) :=
  toTracks K z (((joinSelected glue (l.filter keep)).map fix).filter (fun n => decide n.valid))

theorem extend_valid {a : NoteEvent} (b : NoteEvent) (h : a.valid) : (a.extend b).valid := by
  unfold NoteEvent.valid NoteEvent.extend at *
  refine ⟨?_, h.2⟩
  have := h.1
  show a.start < if a.fin ≤ b.fin then b.fin else a.fin
  split <;> grind

theorem joinNotes_valid (glue : NoteEvent → NoteEvent → Bool) (l : List NoteEvent) :
    ∀ a : NoteEvent, a.valid → (∀ n ∈ l, n.valid) → ∀ n ∈ joinNotes glue a l, n.valid := by
  induction l with
  | nil =>
    intro a ha _ n hn
    simp only [joinNotes, List.mem_singleton] at hn
    rw [hn]; exact ha
  | cons b l ih =>
    intro a ha hl n hn
    have hb := hl b (by simp)
    have hl' : ∀ n ∈ l, n.valid := fun n h => hl n (by simp [h])
    simp only [joinNotes] at hn
    split at hn
    · exact ih _ (extend_valid b ha) hl' n hn
    · rcases List.mem_cons.mp hn with h | h
      · rw [h]; exact ha
      · exact ih b hb hl' n h

theorem joinNotes_length (glue : NoteEvent → NoteEvent → Bool) (l : List NoteEvent) :
    ∀ a : NoteEvent, (joinNotes glue a l).length ≤ l.length + 1 := by
  induction l with
  | nil => intro a; simp [joinNotes]
  | cons b l ih =>
    intro a
    simp only [joinNotes]
    split
    · have := ih (a.extend b); simp only [List.length_cons]; omega
    · have := ih b; simp only [List.length_cons]; omega

/-- トラックに分けても、音符の総数は増えない -/
theorem toTracks_total (K : Nat) (z : NoteEvent → Nat) (l : List NoteEvent) :
    ((toTracks K z l).map List.length).sum ≤ l.length := by
  -- 空のトラックを除いても、長さの和は変わらない
  have drop : ∀ ts : List (List NoteEvent),
      ((ts.filter (fun t => !t.isEmpty)).map List.length).sum = (ts.map List.length).sum := by
    intro ts
    induction ts with
    | nil => rfl
    | cons t ts ih =>
      cases t with
      | nil => simp [ih]
      | cons a t => simp [ih]
  have count : ((List.range K).map (fun k => (l.filter (fun n => z n == k)).length)).sum =
      (l.filter (fun n => decide (z n < K))).length := by
    clear drop
    induction K with
    | zero =>
      have : l.filter (fun n => decide (z n < 0)) = [] := by
        apply List.filter_eq_nil_iff.mpr
        intro n _
        simp
      rw [this]; rfl
    | succ K ih =>
      rw [List.range_succ, List.map_append, List.sum_append, ih]
      simp only [List.map_cons, List.map_nil, List.sum_cons, List.sum_nil, Nat.add_zero]
      clear ih
      induction l with
      | nil => rfl
      | cons a l ih =>
        rcases Nat.lt_trichotomy (z a) K with h | h | h
        · have h1 : decide (z a < K) = true := decide_eq_true h
          have h2 : (z a == K) = false := beq_eq_false_iff_ne.mpr (by omega)
          have h3 : decide (z a < K + 1) = true := decide_eq_true (by omega)
          rw [List.filter_cons_of_pos (by exact h1), List.filter_cons_of_neg (by simp [h2]),
            List.filter_cons_of_pos (by exact h3)]
          simp only [List.length_cons]
          omega
        · have h1 : decide (z a < K) = false := decide_eq_false (by omega)
          have h2 : (z a == K) = true := beq_iff_eq.mpr h
          have h3 : decide (z a < K + 1) = true := decide_eq_true (by omega)
          rw [List.filter_cons_of_neg (by simp [h1]), List.filter_cons_of_pos (by exact h2),
            List.filter_cons_of_pos (by exact h3)]
          simp only [List.length_cons]
          omega
        · have h1 : decide (z a < K) = false := decide_eq_false (by omega)
          have h2 : (z a == K) = false := beq_eq_false_iff_ne.mpr (by omega)
          have h3 : decide (z a < K + 1) = false := decide_eq_false (by omega)
          rw [List.filter_cons_of_neg (by simp [h1]), List.filter_cons_of_neg (by simp [h2]),
            List.filter_cons_of_neg (by simp [h3])]
          exact ih
  unfold toTracks
  rw [drop, List.map_map]
  show ((List.range K).map (fun k => (l.filter (fun n => z n == k)).length)).sum ≤ l.length
  rw [count]
  exact List.length_filter_le _ _

/-- **定理 4.5** 選ぶ・つなぐ・音符を直す・トラックに分ける、のどれを通っても、出てくるものは壊れていない:

* どのトラックも空でない
* どの音符も、始まりが終わりより前で、音の高さが 127 以下
* 音符の総数は、入力の候補の数を超えない
* 使える候補だけを渡し、`fix` が使える音符を使える音符へ写すなら、途中で落とす音符は無い(つないだ後の数と同じ)

選び方(`keep`)・つなぎ方(`glue`)・直し方(`fix`)・分け方(`z`)が何であっても成り立つ。
音符が**合っている**ことは何も言っていない -/
theorem theorem_4_5_pipeline_sound (keep : NoteEvent → Bool) (glue : NoteEvent → NoteEvent → Bool)
    (fix : NoteEvent → NoteEvent) (K : Nat) (z : NoteEvent → Nat) (l : List NoteEvent) :
    (∀ t ∈ pipeline keep glue fix K z l, t ≠ []) ∧
    (∀ t ∈ pipeline keep glue fix K z l, ∀ n ∈ t, n.start < n.fin ∧ n.pitch ≤ 127) ∧
    ((pipeline keep glue fix K z l).map List.length).sum ≤ l.length ∧
    ((∀ n ∈ l, n.valid) → (∀ n : NoteEvent, n.valid → (fix n).valid) →
      ((joinSelected glue (l.filter keep)).map fix).filter (fun n => decide n.valid) =
        (joinSelected glue (l.filter keep)).map fix) := by
  have joined : (joinSelected glue (l.filter keep)).length ≤ l.length := by
    have h1 := List.length_filter_le keep l
    generalize l.filter keep = m at h1
    cases m with
    | nil => simp [joinSelected]
    | cons a m =>
      have := joinNotes_length glue m a
      simp only [joinSelected, List.length_cons] at *
      omega
  refine ⟨?_, ?_, ?_, ?_⟩
  · intro t ht h
    unfold pipeline toTracks at ht
    have := (List.mem_filter.mp ht).2
    rw [h] at this
    simp at this
  · intro t ht n hn
    unfold pipeline toTracks at ht
    have h1 := (List.mem_filter.mp ht).1
    obtain ⟨k, _, rfl⟩ := List.mem_map.mp h1
    have h2 := (List.mem_filter.mp hn).1
    have h3 := (List.mem_filter.mp h2).2
    exact of_decide_eq_true h3
  · have h1 := toTracks_total K z
      (((joinSelected glue (l.filter keep)).map fix).filter (fun n => decide n.valid))
    have h2 := List.length_filter_le (fun n => decide n.valid) ((joinSelected glue (l.filter keep)).map fix)
    rw [List.length_map] at h2
    unfold pipeline
    omega
  · intro hl hfix
    apply List.filter_eq_self.mpr
    intro n hn
    obtain ⟨m, hm, rfl⟩ := List.mem_map.mp hn
    apply decide_eq_true
    apply hfix
    have hk : ∀ n ∈ l.filter keep, n.valid := fun n h => hl n (List.mem_filter.mp h).1
    generalize l.filter keep = q at hm hk
    cases q with
    | nil => simp [joinSelected] at hm
    | cons a q =>
      exact joinNotes_valid glue q a (hk a (by simp)) (fun n h => hk n (by simp [h])) m hm

end GlauxTheory
