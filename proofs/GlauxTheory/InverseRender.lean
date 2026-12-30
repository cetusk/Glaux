import GlauxTheory.PhaseCarrier

/-!
# 鳴らして差し引く逆レンダリングの 5 定理

起こした音符を実際に合成し、元の音から差し引いた残りで音符を足し引きする方法の、代数としての正しさを確かめる。
`crates/glaux-engine/src/inverse_render.rs` の処理と 1 対 1 で対応する。

* 数はすべて有理数 `Rat`(丸めの無い厳密な計算)。`sorry` と独自の公理は使わない。
* スペクトルは「帯域の番号 → 大きさ」の関数。スペクトルの大きさは**足し算になる**と仮定する。実際の音の大きさ・パワーは
  位相しだいで足し算にならない。
* いちばん強い仮定は、**音色の型(倍音の並び)が分かっている**こと。型も自由に選べるなら、オクターブの和音と
  倍音の強い 1 音は区別できない(`octave_ambiguous_if_template_free`)。各定理の説明に、置いた仮定を書く。
-/

namespace GlauxTheory

/-! ## 準備 -/

/-- 帯域 `0..F` の 2 乗の和 -/
def energy (F : Nat) (x : Nat → Rat) : Rat := sumTo F (fun f => x f ^ 2)

/-- 内積 -/
def dot (F : Nat) (x y : Nat → Rat) : Rat := sumTo F (fun f => x f * y f)

/-- 合成 `x` と観測 `y` の差の 2 乗の和 -/
def sqLoss (F : Nat) (x y : Nat → Rat) : Rat := energy F (fun f => y f - x f)

/-- 記述の長さの罰則つきの目的関数: 誤差 + `lam` × 音符の数 -/
def mdl (lam loss : Rat) (notes : Nat) : Rat := loss + lam * notes

theorem energy_nonneg (F : Nat) (x : Nat → Rat) : 0 ≤ energy F x :=
  sumTo_nonneg (fun f _ => sq_nonneg (x f))

theorem energy_zero {F : Nat} {x : Nat → Rat} (h : ∀ f, f < F → x f = 0) : energy F x = 0 := by
  unfold energy
  rw [← sumTo_zero F]
  apply sumTo_congr
  intro f hf
  rw [h f hf]
  grind

theorem energy_scale (F : Nat) (k : Rat) (x : Nat → Rat) :
    energy F (fun f => k * x f) = k ^ 2 * energy F x := by
  unfold energy
  induction F with
  | zero => simp only [sumTo]; grind
  | succ n ih => simp only [sumTo, ih]; grind

/-- 帯域 1 つの 2 乗は、全体の 2 乗の和を超えない -/
theorem sq_le_energy {F : Nat} (x : Nat → Rat) {f : Nat} (hf : f < F) : x f ^ 2 ≤ energy F x := by
  induction F with
  | zero => omega
  | succ n ih =>
    have h1 := sq_nonneg (x n)
    have h2 := energy_nonneg n x
    simp only [energy, sumTo] at ih h2 ⊢
    rcases Nat.lt_or_ge f n with h | h
    · have := ih h
      grind
    · have : f = n := by omega
      subst this
      grind

theorem energy_pos {F : Nat} {x : Nat → Rat} {f : Nat} (hf : f < F) (hx : x f ≠ 0) :
    0 < energy F x := by
  have h1 := sq_pos hx
  have h2 := sq_le_energy x hf
  grind

/-- `‖r − g·v‖² = ‖r‖² − 2g⟨r, v⟩ + g²‖v‖²` -/
theorem energy_sub_scale (F : Nat) (r v : Nat → Rat) (g : Rat) :
    energy F (fun f => r f - g * v f) = energy F r - 2 * g * dot F r v + g ^ 2 * energy F v := by
  unfold energy dot
  induction F with
  | zero => simp only [sumTo]; grind
  | succ n ih => simp only [sumTo, ih]; grind

/-! ## 定理 3.1 -/

/-- 誤差と記述の長さを足した目的関数 -/
def objective {σ : Type} (Loss Cost : σ → Rat) (lam : Rat) (s : σ) : Rat := Loss s + lam * Cost s

/-- `step` を `k` 回 -/
def iter {σ : Type} (step : σ → σ) (s : σ) : Nat → σ
  | 0 => s
  | k + 1 => step (iter step s k)

/-- どの正の刻み `ε` も、足していけばどんな値も超える -/
theorem exists_nat_mul_gt (x : Rat) {ε : Rat} (hε : 0 < ε) : ∃ N : Nat, x < N * ε := by
  refine ⟨(x / ε).ceil.toNat + 1, ?_⟩
  have h1 : x / ε ≤ ((x / ε).ceil : Rat) := Rat.le_ceil
  have h2 : (x / ε).ceil ≤ ((x / ε).ceil.toNat : Int) := Int.self_le_toNat _
  have h3 : ((x / ε).ceil : Rat) ≤ (((x / ε).ceil.toNat : Int) : Rat) := Rat.intCast_le_intCast.mpr h2
  have h4 : x / ε * ε = x := by
    rw [Rat.div_def, Rat.mul_assoc, Rat.inv_mul_cancel _ (by grind), Rat.mul_one]
  have h5 : (((x / ε).ceil.toNat : Int) : Rat) = ((x / ε).ceil.toNat : Rat) := rfl
  have h6 : x / ε < ((x / ε).ceil.toNat : Rat) + 1 := by grind
  have h7 := Rat.mul_lt_mul_of_pos_right h6 hε
  rw [h4] at h7
  have h8 : (((x / ε).ceil.toNat + 1 : Nat) : Rat) = ((x / ε).ceil.toNat : Rat) + 1 :=
    Rat.natCast_add _ _
  rw [h8]
  exact h7

/-- **定理 3.1** 誤差・記述の長さ・罰則の重みが負でなく、1 手ごとに目的関数が `ε > 0` 以上下がる手だけを採るなら、
`k` 手までに下がる量 `k·ε` は最初の目的関数を超えない。だから採れる手の数には上限があり、
「ε 以上下がる手が無ければそのまま」という手順は、必ず有限回で動かなくなる。

どんな候補・どんな誤差の測り方でも成り立つ。**止まった所が最良とは限らない**(貪欲法なので、局所的な行き止まりもある) -/
theorem theorem_3_1_greedy_monotone_finite {σ : Type} (Loss Cost : σ → Rat) (lam ε : Rat)
    (hL : ∀ s, 0 ≤ Loss s) (hC : ∀ s, 0 ≤ Cost s) (hlam : 0 ≤ lam) (hε : 0 < ε) :
    (∀ (S : Nat → σ) (n : Nat),
      (∀ k, k < n → objective Loss Cost lam (S (k + 1)) + ε ≤ objective Loss Cost lam (S k)) →
      ∀ k, k ≤ n → objective Loss Cost lam (S k) + k * ε ≤ objective Loss Cost lam (S 0) ∧
        k * ε ≤ objective Loss Cost lam (S 0)) ∧
    (∀ s₀ : σ, ∃ N : Nat, ∀ (S : Nat → σ) (n : Nat), S 0 = s₀ →
      (∀ k, k < n → objective Loss Cost lam (S (k + 1)) + ε ≤ objective Loss Cost lam (S k)) →
      n < N) ∧
    (∀ (step : σ → σ) (s₀ : σ),
      (∀ s, step s = s ∨ objective Loss Cost lam (step s) + ε ≤ objective Loss Cost lam s) →
      ∃ k, ∀ m, iter step s₀ (k + m) = iter step s₀ k) := by
  have hJ : ∀ s, 0 ≤ objective Loss Cost lam s := by
    intro s
    have h1 := Rat.mul_nonneg hlam (hC s)
    have h2 := hL s
    unfold objective
    grind
  have bound : ∀ (S : Nat → σ) (n : Nat),
      (∀ k, k < n → objective Loss Cost lam (S (k + 1)) + ε ≤ objective Loss Cost lam (S k)) →
      ∀ k, k ≤ n → objective Loss Cost lam (S k) + k * ε ≤ objective Loss Cost lam (S 0) ∧
        k * ε ≤ objective Loss Cost lam (S 0) := by
    intro S n h k hk
    have key : objective Loss Cost lam (S k) + k * ε ≤ objective Loss Cost lam (S 0) := by
      induction k with
      | zero =>
        have : ((0 : Nat) : Rat) = 0 := rfl
        rw [this]; grind
      | succ k ih =>
        have h1 := ih (by omega)
        have h2 := h k (by omega)
        have h3 : ((k + 1 : Nat) : Rat) = (k : Rat) + 1 := Rat.natCast_add _ _
        rw [h3]; grind
    have := hJ (S k)
    exact ⟨key, by grind⟩
  have finite : ∀ s₀ : σ, ∃ N : Nat, ∀ (S : Nat → σ) (n : Nat), S 0 = s₀ →
      (∀ k, k < n → objective Loss Cost lam (S (k + 1)) + ε ≤ objective Loss Cost lam (S k)) →
      n < N := by
    intro s₀
    obtain ⟨N, hN⟩ := exists_nat_mul_gt (objective Loss Cost lam s₀) hε
    refine ⟨N, ?_⟩
    intro S n h0 h
    apply Classical.byContradiction
    intro hn
    have := (bound S n h N (by omega)).2
    rw [h0] at this
    grind
  refine ⟨bound, finite, ?_⟩
  intro step s₀ hstep
  obtain ⟨N, hN⟩ := finite s₀
  -- N 手の中に、動かない手が必ずある
  have hfix : ∃ k, step (iter step s₀ k) = iter step s₀ k := by
    apply Classical.byContradiction
    intro hno
    have h := hN (iter step s₀) N rfl (by
      intro k _
      rcases hstep (iter step s₀ k) with h | h
      · exact absurd ⟨k, h⟩ hno
      · exact h)
    omega
  obtain ⟨k, hk⟩ := hfix
  refine ⟨k, ?_⟩
  intro m
  induction m with
  | zero => rfl
  | succ m ih =>
    have : iter step s₀ (k + (m + 1)) = step (iter step s₀ (k + m)) := rfl
    rw [this, ih, hk]

/-! ## 定理 3.2 -/

/-- **定理 3.2** 観測が親の音 1 つ(倍音の並び `a`、大きさ `γ`)だけでできているとき、正しく合成して差し引いた残りは
どの帯域でも 0。そこへ倍音の位置の偽の音(型 `b`、大きさ `β > 0`)を足すと、誤差はちょうど `β²‖b‖² > 0` に増え、
罰則 `lam ≥ 0` を足した目的関数も必ず悪くなる。さらに `lam > 0` なら、親の大きさをどう決め直しても
(偽の音に合わせて親を弱めても)、親だけの説明に勝てない。

仮定: 親の倍音の並び `a` が分かっている・スペクトルが足し算になる -/
theorem theorem_3_2_ghost_elimination (F : Nat) (a b : Nat → Rat) (γ β lam : Rat)
    (_ha : ∀ f, 0 ≤ a f) (_hγ : 0 < γ) (hβ : 0 < β) (hb : ∃ f, f < F ∧ 0 < b f)
    (hlam : 0 ≤ lam) :
    let Y := fun f => γ * a f
    let R := fun f => Y f - γ * a f
    (∀ f, R f = 0) ∧
    energy F R = 0 ∧
    energy F (fun f => R f - β * b f) = β ^ 2 * energy F b ∧
    0 < β ^ 2 * energy F b ∧
    mdl lam (energy F R) 1 < mdl lam (energy F (fun f => R f - β * b f)) 2 ∧
    (0 < lam → ∀ γ' : Rat,
      mdl lam (energy F R) 1 < mdl lam (sqLoss F (fun f => γ' * a f + β * b f) Y) 2) := by
  have h0 : ∀ f, γ * a f - γ * a f = 0 := by intro f; grind
  have hR : energy F (fun f => γ * a f - γ * a f) = 0 := energy_zero (fun f _ => h0 f)
  have hG : energy F (fun f => (γ * a f - γ * a f) - β * b f) = β ^ 2 * energy F b := by
    rw [energy_sub_scale, hR]
    have : dot F (fun f => γ * a f - γ * a f) b = 0 := by
      unfold dot
      rw [← sumTo_zero F]
      apply sumTo_congr
      intro f _
      show (γ * a f - γ * a f) * b f = 0
      grind
    rw [this]; grind
  obtain ⟨f, hf, hbf⟩ := hb
  have hpos : 0 < β ^ 2 * energy F b :=
    Rat.mul_pos (sq_pos (by grind)) (energy_pos hf (by grind))
  have c1 : ((1 : Nat) : Rat) = 1 := rfl
  have c2 : ((2 : Nat) : Rat) = 2 := rfl
  refine ⟨h0, hR, hG, hpos, ?_, ?_⟩
  · simp only [mdl, hR, hG, c1, c2]; grind
  · intro hl γ'
    have := energy_nonneg F (fun f => γ * a f - (γ' * a f + β * b f))
    simp only [mdl, sqLoss, hR, c1, c2]
    grind

/-! ## 定理 3.3 -/

/-- 帯域 3 つ(`f₀`・`2f₀`・`3f₀`)のスペクトル -/
def spec3 (x y z : Rat) : Nat → Rat
  | 0 => x
  | 1 => y
  | 2 => z
  | _ => 0

theorem energy_three (x : Nat → Rat) : energy 3 x = x 0 ^ 2 + x 1 ^ 2 + x 2 ^ 2 := by
  simp only [energy, sumTo]; grind

/-- **定理 3.3** 親の音(倍音の並び `(a₁, a₂, a₃)`)と、本当に鳴っている 1 オクターブ上の音(`2f₀` にだけ `b₁ > 0`、
奇数の倍音 `f₀`・`3f₀` は 0)の和 `γa + βb` に対して:

* 親だけでは、大きさ `γ'` をどう選んでも、誤差は `(β·b₁)²·a₁² / (a₁² + a₂²) > 0` を下回らない(`f₀` と `2f₀` だけで決まる)
* 2 音で合成すれば誤差は 0
* だから罰則 `lam` がその下限より小さければ、必ず 2 音の説明が選ばれる

仮定: 親の倍音の並びが分かっている。分かっていなければ成り立たない(`octave_ambiguous_if_template_free`) -/
theorem theorem_3_3_true_octave_vs_ghost (a₁ a₂ a₃ b₁ γ β : Rat) (h₁ : 0 < a₁) (_h₂ : 0 ≤ a₂)
    (_h₃ : 0 ≤ a₃) (hb : 0 < b₁) (_hγ : 0 < γ) (hβ : 0 < β) :
    let a := spec3 a₁ a₂ a₃
    let b := spec3 0 b₁ 0
    let Y := fun f => γ * a f + β * b f
    let gap := (β * b₁) ^ 2 * a₁ ^ 2 / (a₁ ^ 2 + a₂ ^ 2)
    0 < gap ∧
    (∀ γ' : Rat, gap ≤ sqLoss 3 (fun f => γ' * a f) Y) ∧
    (∀ γ' : Rat, 0 < sqLoss 3 (fun f => γ' * a f) Y) ∧
    sqLoss 3 (fun f => γ * a f + β * b f) Y = 0 ∧
    (∀ lam : Rat, lam < gap → ∀ γ' : Rat,
      mdl lam (sqLoss 3 (fun f => γ * a f + β * b f) Y) 2 <
        mdl lam (sqLoss 3 (fun f => γ' * a f) Y) 1) := by
  have hN : 0 < a₁ ^ 2 + a₂ ^ 2 := by
    have := sq_pos (x := a₁) (by grind)
    have := sq_nonneg a₂
    grind
  have hc : 0 < (β * b₁) ^ 2 * a₁ ^ 2 :=
    Rat.mul_pos (sq_pos (by have := Rat.mul_pos hβ hb; grind)) (sq_pos (by grind))
  have hgap : 0 < (β * b₁) ^ 2 * a₁ ^ 2 / (a₁ ^ 2 + a₂ ^ 2) := by
    rw [Rat.div_def]; exact Rat.mul_pos hc (Rat.inv_pos.mpr hN)
  have hle : ∀ γ' : Rat, (β * b₁) ^ 2 * a₁ ^ 2 / (a₁ ^ 2 + a₂ ^ 2) ≤
      sqLoss 3 (fun f => γ' * spec3 a₁ a₂ a₃ f)
        (fun f => γ * spec3 a₁ a₂ a₃ f + β * spec3 0 b₁ 0 f) := by
    intro γ'
    simp only [sqLoss, energy_three, spec3]
    -- 平方完成: 誤差 × (a₁² + a₂²) − (β b₁)² a₁² = ((γ − γ')(a₁² + a₂²) + a₂ β b₁)² + (3f₀ の分)
    have s1 := sq_nonneg ((γ - γ') * (a₁ ^ 2 + a₂ ^ 2) + a₂ * (β * b₁))
    have hinv := Rat.inv_pos.mpr hN
    have hi : (a₁ ^ 2 + a₂ ^ 2) * (a₁ ^ 2 + a₂ ^ 2)⁻¹ = 1 := Rat.mul_inv_cancel _ (by grind)
    have s2 := Rat.mul_nonneg s1 (Rat.le_of_lt hinv)
    have s3 := sq_nonneg ((γ - γ') * a₃)
    rw [Rat.div_def]
    generalize hM : (a₁ ^ 2 + a₂ ^ 2)⁻¹ = M at hi s2
    have e : ((γ - γ') * (a₁ ^ 2 + a₂ ^ 2) + a₂ * (β * b₁)) ^ 2 * M =
        ((γ - γ') * a₁) ^ 2 + ((γ - γ') * a₂ + β * b₁) ^ 2 - (β * b₁) ^ 2 * a₁ ^ 2 * M := by
      grind
    grind
  have hzero : sqLoss 3 (fun f => γ * spec3 a₁ a₂ a₃ f + β * spec3 0 b₁ 0 f)
      (fun f => γ * spec3 a₁ a₂ a₃ f + β * spec3 0 b₁ 0 f) = 0 := by
    unfold sqLoss
    exact energy_zero (fun f _ => by grind)
  refine ⟨hgap, hle, fun γ' => ?_, hzero, ?_⟩
  · have := hle γ'
    grind
  · intro lam hl γ'
    have h1 := hle γ'
    have c1 : ((1 : Nat) : Rat) = 1 := rfl
    have c2 : ((2 : Nat) : Rat) = 2 := rfl
    simp only [mdl, hzero, c1, c2]
    grind

/-- 定理 3.3 の限界: 倍音の並びも自由に選べるなら、第 2 倍音の強い 1 音が、オクターブの和音とまったく同じスペクトルを作る。
誤差は 0 で音符も少ないので、罰則が正なら 1 音の方が選ばれてしまう。
**音色を外(ほかの音符・曲の中の繰り返し・音源)から決めておくことが、見分けの条件になる** -/
theorem octave_ambiguous_if_template_free (a₁ a₂ a₃ b₁ γ β : Rat) (hγ : 0 < γ) :
    sqLoss 3 (fun f => γ * spec3 a₁ (a₂ + β * b₁ / γ) a₃ f)
      (fun f => γ * spec3 a₁ a₂ a₃ f + β * spec3 0 b₁ 0 f) = 0 := by
  have h : γ * (β * b₁ / γ) = β * b₁ := by
    rw [Rat.div_def]
    have : γ * γ⁻¹ = 1 := Rat.mul_inv_cancel _ (by grind)
    grind
  simp only [sqLoss, energy_three, spec3]
  grind

/-! ## 定理 3.4 -/

/-- 帯域 4 つ(`f_sub` の 1〜4 倍)のスペクトル -/
def spec4 (w x y z : Rat) : Nat → Rat
  | 0 => w
  | 1 => x
  | 2 => y
  | 3 => z
  | _ => 0

/-- **定理 3.4** 「サブオシレータ付きの音」(基音 `f₀ = 2f_sub` の倍音は `2f_sub`・`4f_sub`、サブは `f_sub` だけ。
`3f_sub` は 0)と、「1 オクターブ下の普通のシンセ」(`3f_sub` に `c₃ > 0`)は、`3f_sub`(= 1.5 f₀)の 1 つの帯域で見分けられる。

* 本当はサブ付きのとき: 1 オクターブ下の仮説は、大きさ `g > 0` をどう選んでも `(g·c₃)² > 0` の誤差(鳴っていない音を説明しすぎる)を
  残し、サブ付きの仮説は誤差 0
* 本当は 1 オクターブ下のとき: サブ付きの仮説は、どう選んでも `(g·c₃)² > 0` の誤差(説明できない残り)を残し、
  1 オクターブ下の仮説は誤差 0

仮定: `3f_sub` に、ほかの音(5 度上の音・雑音)も、歪みで生まれる差の音も無いこと。1 オクターブ下の仮説に矩形波を選んでも `c₃ > 0` だが、
正弦波(`c₃ = 0`)なら見分けられない -/
theorem theorem_3_4_sub_oscillator_vs_octave_down (a₁ a₂ s c₁ c₂ c₃ c₄ g₀ : Rat) (hc : 0 < c₃)
    (hg₀ : 0 < g₀) :
    (let Y := spec4 s (g₀ * a₁) 0 (g₀ * a₂)
     (∀ g : Rat, 0 < g →
        0 < (g * c₃) ^ 2 ∧ (g * c₃) ^ 2 ≤ sqLoss 4 (fun f => g * spec4 c₁ c₂ c₃ c₄ f) Y) ∧
      sqLoss 4 (spec4 s (g₀ * a₁) 0 (g₀ * a₂)) Y = 0) ∧
    (let Y := fun f => g₀ * spec4 c₁ c₂ c₃ c₄ f
     (∀ s' g' : Rat,
        0 < (g₀ * c₃) ^ 2 ∧
        (g₀ * c₃) ^ 2 ≤ sqLoss 4 (spec4 s' (g' * a₁) 0 (g' * a₂)) Y) ∧
      sqLoss 4 (fun f => g₀ * spec4 c₁ c₂ c₃ c₄ f) Y = 0) := by
  refine ⟨⟨?_, ?_⟩, ⟨?_, ?_⟩⟩
  · intro g hg
    refine ⟨sq_pos (by have := Rat.mul_pos hg hc; grind), ?_⟩
    have h := sq_le_energy (F := 4)
      (fun f => spec4 s (g₀ * a₁) 0 (g₀ * a₂) f - g * spec4 c₁ c₂ c₃ c₄ f) (f := 2) (by omega)
    simp only [sqLoss]
    simp only [spec4] at h ⊢
    grind
  · exact energy_zero (fun f _ => by grind)
  · intro s' g'
    refine ⟨sq_pos (by have := Rat.mul_pos hg₀ hc; grind), ?_⟩
    have h := sq_le_energy (F := 4)
      (fun f => g₀ * spec4 c₁ c₂ c₃ c₄ f - spec4 s' (g' * a₁) 0 (g' * a₂) f) (f := 2) (by omega)
    simp only [sqLoss]
    simp only [spec4] at h ⊢
    grind
  · exact energy_zero (fun f _ => by grind)

/-! ## 定理 3.5 -/

/-- 負にならない最良の大きさ `max(0, ⟨r, v⟩ / ‖v‖²)` -/
def bestGain (F : Nat) (r v : Nat → Rat) : Rat :=
  if 0 < dot F r v then dot F r v / energy F v else 0

/-- **定理 3.5** 残り `r` に型 `v ≠ 0` を、負にならない最良の大きさ `γ*` で当てると:

* 誤差は増えない
* `⟨r, v⟩ > 0` なら、ちょうど `⟨r, v⟩² / ‖v‖²` だけ減る(必ず減る)
* `⟨r, v⟩ ≤ 0` なら `γ* = 0` で、何も変わらない
* ほかのどの負でない大きさより悪くならない

音符 1 つの当てはめの話で、いくつもの音符を同時に決めるときは、順に当てても全体の最良とは限らない -/
theorem theorem_3_5_nonneg_projection (F : Nat) (r v : Nat → Rat) (hv : 0 < energy F v) :
    let g := bestGain F r v
    0 ≤ g ∧
    energy F (fun f => r f - g * v f) ≤ energy F r ∧
    (0 < dot F r v →
      energy F (fun f => r f - g * v f) = energy F r - dot F r v ^ 2 / energy F v ∧
      energy F (fun f => r f - g * v f) < energy F r) ∧
    (dot F r v ≤ 0 → g = 0) ∧
    (∀ x : Rat, 0 ≤ x →
      energy F (fun f => r f - g * v f) ≤ energy F (fun f => r f - x * v f)) := by
  simp only [energy_sub_scale, bestGain]
  generalize dot F r v = p
  generalize energy F v = N at hv ⊢
  generalize energy F r = E
  have hi : N * N⁻¹ = 1 := Rat.mul_inv_cancel _ (by grind)
  have hinv : 0 < N⁻¹ := Rat.inv_pos.mpr hv
  generalize hM : N⁻¹ = M at hi hinv
  by_cases hp : 0 < p
  · rw [ite_eq_left hp]
    simp only [Rat.div_def, hM]
    have hpM := Rat.mul_pos hp hinv
    have hdrop : 0 < p ^ 2 * M := Rat.mul_pos (sq_pos (by grind)) hinv
    have hval : E - 2 * (p * M) * p + (p * M) ^ 2 * N = E - p ^ 2 * M := by grind
    refine ⟨by grind, by grind, fun _ => ⟨hval, by grind⟩, fun h => by grind, ?_⟩
    intro x _
    -- (x N − p)² / N ≥ 0
    have h1 := Rat.mul_nonneg (sq_nonneg (x * N - p)) (Rat.le_of_lt hinv)
    have h2 : (x * N - p) ^ 2 * M = x ^ 2 * N - 2 * x * p + p ^ 2 * M := by grind
    grind
  · rw [ite_eq_right hp]
    refine ⟨by grind, by grind, fun h => absurd h hp, fun _ => rfl, ?_⟩
    intro x hx
    have h1 := Rat.mul_nonneg hx (show 0 ≤ -p by grind)
    have h2 := Rat.mul_nonneg (sq_nonneg x) (Rat.le_of_lt hv)
    grind

end GlauxTheory
