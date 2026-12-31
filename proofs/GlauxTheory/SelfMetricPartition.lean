import GlauxTheory.HomomorphicPitch

/-!
# 曲の中の組から距離を学び、音符をトラックへ分ける段の 5 定理

ほかの曲の答えを使わず、1 曲の中の「同じトラックの組」「違うトラックの組」だけから特徴の重みを決めて、
音符をトラックへ分ける方法の、代数としての正しさを確かめる。
`crates/glaux-engine/src/self_metric.rs` の処理と 1 対 1 で対応する。

* 数はすべて有理数 `Rat`(丸めの無い厳密な計算)。`sorry` と独自の公理は使わない。
* どれも**仮定した模型の中での**性質。組が正しいこと(6.1)は、重ねて鳴らすトラックがあると崩れる。各定理の説明に、
  置いた仮定と、仮定が破れたときに何が起きるかの補題を並べる。
-/

namespace GlauxTheory

/-! ## 準備 -/

/-- 分母が正の割り算の大小 -/
theorem div_lt_div_iff_mul {a b c d : Rat} (hb : 0 < b) (hd : 0 < d) :
    a / b < c / d ↔ a * d < c * b := by
  have e1 : a / b * b = a := by
    rw [Rat.div_def, Rat.mul_assoc, Rat.inv_mul_cancel _ (by grind), Rat.mul_one]
  have e2 : c / d * d = c := by
    rw [Rat.div_def, Rat.mul_assoc, Rat.inv_mul_cancel _ (by grind), Rat.mul_one]
  have hbd := Rat.mul_pos hb hd
  generalize a / b = u at e1 ⊢
  generalize c / d = v at e2 ⊢
  subst e1; subst e2
  constructor
  · intro h
    have := Rat.mul_lt_mul_of_pos_right h hbd
    grind
  · intro h
    apply Classical.byContradiction
    intro hn
    have := Rat.mul_nonneg (show 0 ≤ u - v by grind) (Rat.le_of_lt hbd)
    grind

/-- 組の並びについての和 -/
def pairSum (l : List (Nat × Nat)) (f : Nat → Nat → Rat) : Rat :=
  match l with
  | [] => 0
  | p :: l => f p.1 p.2 + pairSum l f

theorem pairSum_nonneg {l : List (Nat × Nat)} {f : Nat → Nat → Rat} (h : ∀ i j, 0 ≤ f i j) :
    0 ≤ pairSum l f := by
  induction l with
  | nil => exact Rat.le_refl
  | cons p l ih => have := h p.1 p.2; simp only [pairSum]; grind

theorem le_pairSum {l : List (Nat × Nat)} {f : Nat → Nat → Rat} (h : ∀ i j, 0 ≤ f i j)
    {p : Nat × Nat} (hp : p ∈ l) : f p.1 p.2 ≤ pairSum l f := by
  induction l with
  | nil => simp at hp
  | cons q l ih =>
    have h1 := h q.1 q.2
    have h2 := pairSum_nonneg (l := l) h
    simp only [pairSum]
    rcases List.mem_cons.mp hp with e | hp
    · subst e; grind
    · have := ih hp; grind

/-! ## 定理 6.1 -/

/-- 聞こえた音符: 鳴っている区間・セクション・ループの中の位置・音の高さと、測った左右の位置 -/
structure HeardNote where
  start : Rat
  fin : Rat
  sect : Nat
  phase : Nat
  pitch : Nat
  pan : Rat

/-- 2 つの音符が同時に鳴っている時間がある -/
def HeardNote.overlaps (a b : HeardNote) : Prop := a.start < b.fin ∧ b.start < a.fin

/-- 同じ区間のループの、同じ位置・同じ高さ(実装の「繰り返しの組」) -/
def HeardNote.sameCell (a b : HeardNote) : Prop :=
  a.sect = b.sect ∧ a.phase = b.phase ∧ a.pitch = b.pitch

/-- 「同じトラックの組」をたどってつながる音符 -/
inductive Linked (must : Nat → Nat → Prop) : Nat → Nat → Prop
  | refl (i : Nat) : Linked must i i
  | step {i j k : Nat} : Linked must i j → (must j k ∨ must k j) → Linked must i k

theorem linked_same {must : Nat → Nat → Prop} {z : Nat → Nat} (h : ∀ i j, must i j → z i = z j)
    {i j : Nat} (hl : Linked must i j) : z i = z j := by
  induction hl with
  | refl => rfl
  | step _ hm ih =>
    rcases hm with hm | hm
    · rw [ih]; exact h _ _ hm
    · rw [ih]; exact (h _ _ hm).symm

/-- **定理 6.1** 音符 `i` を鳴らした本当のトラックを `z i`、トラック `t` がセクション `s` のループの位置 `φ` で
高さ `p` を鳴らすことを `plays t s φ p` とする。

* **繰り返しの組**: どの (セクション, 位置, 高さ) も鳴らすトラックが 1 本だけなら、同じ位置・同じ高さの 2 音は同じトラック
* **左右の組**: 測った左右の位置が、トラックの本当の位置から `η` 以内なら、`2η` より離れた 2 音は違うトラック
* **長さの組**: 1 本のトラックが同時に鳴らす音の長さの比が `ρ` 以内なら、重なって鳴り、長さが `ρ` 倍を超えて違う 2 音は
  違うトラック
* 同じトラックの組をいくつたどっても同じトラックで、その先に違うトラックの組が 1 つあれば、つながった音符どうしも違うトラック

仮定が破れると組は間違う: 重ねて鳴らすトラック(`layered_tracks_break_must_link`)、自動でパンを動かすトラック、
1 本で長い音と刻みを同時に弾くトラック(ピアノの両手など) -/
theorem theorem_6_1_constraint_soundness (note : Nat → HeardNote) (z : Nat → Nat)
    (plays : Nat → Nat → Nat → Nat → Prop)
    (hplay : ∀ i, plays (z i) (note i).sect (note i).phase (note i).pitch)
    (panOf : Nat → Rat) (η ρ : Rat) :
    ((∀ t u s φ p, plays t s φ p → plays u s φ p → t = u) →
      ∀ i j, (note i).sameCell (note j) → z i = z j) ∧
    ((∀ i, (note i).pan - panOf (z i) ≤ η ∧ panOf (z i) - (note i).pan ≤ η) →
      ∀ i j, 2 * η < (note i).pan - (note j).pan → z i ≠ z j) ∧
    ((∀ i j, z i = z j → (note i).overlaps (note j) →
        (note i).fin - (note i).start ≤ ρ * ((note j).fin - (note j).start)) →
      ∀ i j, (note i).overlaps (note j) →
        ρ * ((note j).fin - (note j).start) < (note i).fin - (note i).start → z i ≠ z j) ∧
    (∀ must cannot : Nat → Nat → Prop,
      (∀ i j, must i j → z i = z j) → (∀ i j, cannot i j → z i ≠ z j) →
      (∀ i j, Linked must i j → z i = z j) ∧
      (∀ i j k l, Linked must i j → cannot j k → Linked must k l → z i ≠ z l)) := by
  refine ⟨?_, ?_, ?_, ?_⟩
  · rintro single i j ⟨h1, h2, h3⟩
    have a := hplay i
    rw [h1, h2, h3] at a
    exact single _ _ _ _ _ a (hplay j)
  · intro h i j hgap heq
    have a := (h i).1
    have b := (h j).2
    rw [← heq] at b
    grind
  · intro h i j ho hlen heq
    have := h i j heq ho
    grind
  · intro must cannot hm hc
    refine ⟨fun i j hl => linked_same hm hl, ?_⟩
    intro i j k l h1 h2 h3 heq
    apply hc j k h2
    rw [← linked_same hm h1, heq, ← linked_same hm h3]

/-- 6.1 の限界: 同じ高さ・同じ時刻を 2 本のトラックが重ねて鳴らすと、繰り返しの組は違うトラックを結びうる -/
theorem layered_tracks_break_must_link :
    ∃ (note : Nat → HeardNote) (z : Nat → Nat) (plays : Nat → Nat → Nat → Nat → Prop),
      (∀ i, plays (z i) (note i).sect (note i).phase (note i).pitch) ∧
      (note 0).sameCell (note 1) ∧ z 0 ≠ z 1 :=
  ⟨fun _ => ⟨0, 1, 0, 0, 60, 0⟩, fun i => i, fun _ _ _ _ => True, fun _ => trivial,
    ⟨rfl, rfl, rfl⟩, by decide⟩

/-! ## 定理 6.2 -/

/-- 特徴 1 つの、曲の中での重み: 違うトラックの組の離れ方 `B` ÷(同じトラックの組の散り方 `W` + `ε`) -/
def axisWeight (B W ε : Rat) : Rat := B / (W + ε)

/-- 等しい重み 1 へ縮めた重み。`c = 0`(組が無い)なら 1、`c = 1` なら曲の中の重みそのもの -/
def shrunk (c w : Rat) : Rat := (1 - c) + c * w

/-- **定理 6.2** `ε > 0` のとき:

* 同じトラックの中で動かず、違うトラックで離れる特徴(`W = 0`・`B > 0`)の重みは `B / ε > 0`
* 違うトラックでも離れない特徴(`B = 0`)の重みは 0 で、上の特徴より必ず小さい
* 離れ方が同じなら、同じトラックの中の散り方が小さい特徴ほど、重みが必ず大きい
* 等しい重みへ縮めても(`0 < c ≤ 1`)大小の順は変わらず、組が無ければ(`c = 0`)どの特徴も重み 1

`B` と `W` は**組から測った値**で、本当のトラックの離れ方・散り方ではない。特徴そのもので組を選ぶと、離れ方は必ず大きく出る
(`selected_axis_always_separates`)ので、実装ではその特徴を、その種類の組からは測らない -/
theorem theorem_6_2_invariant_axis_priority (ε : Rat) (hε : 0 < ε) :
    (∀ B, 0 < B → axisWeight B 0 ε = B / ε ∧ 0 < axisWeight B 0 ε) ∧
    (∀ B W, 0 < B → 0 ≤ W → axisWeight 0 W ε = 0 ∧ axisWeight 0 W ε < axisWeight B 0 ε) ∧
    (∀ B W W', 0 < B → 0 ≤ W → W < W' → axisWeight B W' ε < axisWeight B W ε) ∧
    (∀ c w w', 0 < c → w < w' → shrunk c w < shrunk c w') ∧
    (∀ w, shrunk 0 w = 1) := by
  have pos : ∀ B, 0 < B → axisWeight B 0 ε = B / ε ∧ 0 < axisWeight B 0 ε := by
    intro B hB
    have e : (0 : Rat) + ε = ε := by grind
    refine ⟨by unfold axisWeight; rw [e], ?_⟩
    unfold axisWeight
    rw [e, Rat.div_def]
    exact Rat.mul_pos hB (Rat.inv_pos.mpr hε)
  refine ⟨pos, ?_, ?_, ?_, ?_⟩
  · intro B W hB _
    have h0 : axisWeight 0 W ε = 0 := by unfold axisWeight; rw [Rat.div_def]; grind
    exact ⟨h0, by rw [h0]; exact (pos B hB).2⟩
  · intro B W W' hB hW hlt
    unfold axisWeight
    rw [div_lt_div_iff_mul (by grind) (by grind)]
    have := Rat.mul_lt_mul_of_pos_left (show W + ε < W' + ε by grind) hB
    exact this
  · intro c w w' hc hlt
    have := Rat.mul_lt_mul_of_pos_left hlt hc
    unfold shrunk
    grind
  · intro w; unfold shrunk; grind

/-- 6.2 の限界: ある特徴の差が `g` 以上の組だけを「違うトラック」に選ぶと、その特徴の離れ方の和は、本当のトラックと関係なく
必ず `g × 組の数` 以上になる。組を選んだ特徴の重みを、その組から決めてはいけない -/
theorem selected_axis_always_separates (gap : Nat → Nat → Rat) (g : Rat) (l : List (Nat × Nat))
    (h : ∀ p ∈ l, g ≤ gap p.1 p.2) : g * l.length ≤ pairSum l gap := by
  induction l with
  | nil =>
    have : (([] : List (Nat × Nat)).length : Rat) = 0 := rfl
    rw [this]; simp only [pairSum]; grind
  | cons p l ih =>
    have h1 := ih (fun q hq => h q (List.mem_cons_of_mem _ hq))
    have h2 := h p (List.mem_cons_self ..)
    have h3 : ((p :: l).length : Rat) = (l.length : Rat) + 1 := by
      rw [List.length_cons]; exact Rat.natCast_add _ _
    rw [h3]; simp only [pairSum]; grind

/-! ## 定理 6.3 -/

/-- 特徴 `j` を、曲の中の尺度 `s j` で割る -/
def normalized (x : Nat → Nat → Rat) (s : Nat → Rat) (i j : Nat) : Rat := x i j / s j

/-- 重み付きの距離(2 乗) -/
def weightedDist (D : Nat) (w : Nat → Rat) (y : Nat → Nat → Rat) (a b : Nat) : Rat :=
  sumTo D (fun j => w j * (y a j - y b j) ^ 2)

theorem normalized_scale (x : Nat → Nat → Rat) (s c : Nat → Rat) (hc : ∀ j, 0 < c j) :
    normalized (fun i j => c j * x i j) (fun j => c j * s j) = normalized x s := by
  funext i j
  have h1 : c j * (c j)⁻¹ = 1 := Rat.mul_inv_cancel _ (by have := hc j; grind)
  unfold normalized
  rw [Rat.div_def, Rat.div_def, Rat.inv_mul_rev]
  have : c j * x i j * ((s j)⁻¹ * (c j)⁻¹) = x i j * (s j)⁻¹ * (c j * (c j)⁻¹) := by grind
  rw [this, h1, Rat.mul_one]

/-- **定理 6.3** 特徴ごとに、値と尺度の両方へ同じ正の数 `c j` を掛けても:

* 割った後の差は変わらない
* どんな重みでも、重み付きの距離は変わらない
* 割った後の値から決めるもの(組の散り方・離れ方・重み・分け方)は、どれも変わらない

単位や音量の違いで結果が変わらないことの保証。尺度が値と一緒に `c j` 倍になる(中央値からのずれの中央値のような、
比例する尺度)ことが前提で、実装の「尺度の下限」に掛かった特徴では成り立たない -/
theorem theorem_6_3_scale_invariance (x : Nat → Nat → Rat) (s c : Nat → Rat)
    (_hs : ∀ j, 0 < s j) (hc : ∀ j, 0 < c j) :
    let y := normalized x s
    let y' := normalized (fun i j => c j * x i j) (fun j => c j * s j)
    (∀ a b j, y' a j - y' b j = y a j - y b j) ∧
    (∀ D w a b, weightedDist D w y' a b = weightedDist D w y a b) ∧
    (∀ {β : Type} (F : (Nat → Nat → Rat) → β), F y' = F y) := by
  have h := normalized_scale x s c hc
  refine ⟨?_, ?_, ?_⟩
  · intro a b j; rw [h]
  · intro D w a b; rw [h]
  · intro β F; rw [h]

/-! ## 定理 6.4 -/

/-- 分け方の状態: 割り当て・代表・トラックの数 -/
structure SplitState where
  z : Nat → Nat
  center : Nat → Nat → Rat
  tracks : Nat

/-- 制約つきの分け方の費用: 代表からの散り方 + 離した「同じトラックの組」の罰則 + 一緒にした「違うトラックの組」の罰則 +
トラックの数の罰則 -/
def splitEnergy (n D : Nat) (w : Nat → Rat) (y : Nat → Nat → Rat) (must cannot : List (Nat × Nat))
    (α β lam : Rat) (s : SplitState) : Rat :=
  sumTo n (fun i => sumTo D (fun j => w j * (y i j - s.center (s.z i) j) ^ 2)) +
  α * pairSum must (fun a b => if s.z a = s.z b then 0 else 1) +
  β * pairSum cannot (fun a b => if s.z a = s.z b then 1 else 0) +
  lam * s.tracks

/-- 提案された決め直しを、費用が `δ` 以上下がるときだけ採る -/
def guarded {σ : Type} (E : σ → Rat) (δ : Rat) (propose : σ → σ) (s : σ) : σ :=
  if E (propose s) + δ ≤ E s then propose s else s

/-- **定理 6.4** 重み・罰則が負でなければ、費用は負にならない。代表の決め直し・割り当ての決め直しのどんな提案(`propose`)でも、
費用が `δ > 0` 以上下がるときだけ採れば:

* 費用は、どの回でも上がらない
* 始めの費用を `E₀` として、`E₀ / δ` 回以内に動かなくなり、その後はずっと同じ
* 始めの費用が `α` より小さければ、「同じトラックの組」は最後まで 1 つも離れない

止まった所が最良とは限らない -/
theorem theorem_6_4_constrained_split_converges (n D : Nat) (w : Nat → Rat) (y : Nat → Nat → Rat)
    (must cannot : List (Nat × Nat)) (α β lam δ : Rat) (hw : ∀ j, 0 ≤ w j) (hα : 0 ≤ α)
    (hβ : 0 ≤ β) (hlam : 0 ≤ lam) (hδ : 0 < δ) (propose : SplitState → SplitState) :
    let E := splitEnergy n D w y must cannot α β lam
    let run := fun s₀ => iter (guarded E δ propose) s₀
    (∀ s, 0 ≤ E s) ∧
    (∀ s₀ k, E (run s₀ (k + 1)) ≤ E (run s₀ k) ∧ E (run s₀ k) ≤ E s₀) ∧
    (∀ s₀, ∃ k : Nat, (k : Rat) * δ ≤ E s₀ ∧ (k : Rat) ≤ E s₀ / δ ∧
      ∀ m, run s₀ (k + m) = run s₀ k) ∧
    (∀ s₀, E s₀ < α → ∀ k, ∀ p ∈ must, (run s₀ k).z p.1 = (run s₀ k).z p.2) := by
  intro E run
  have parts : ∀ s : SplitState,
      0 ≤ sumTo n (fun i => sumTo D (fun j => w j * (y i j - s.center (s.z i) j) ^ 2)) ∧
      0 ≤ pairSum must (fun a b => if s.z a = s.z b then (0 : Rat) else 1) ∧
      0 ≤ β * pairSum cannot (fun a b => if s.z a = s.z b then (1 : Rat) else 0) ∧
      0 ≤ lam * s.tracks := by
    intro s
    refine ⟨?_, ?_, ?_, ?_⟩
    · exact sumTo_nonneg (fun i _ => sumTo_nonneg (fun j _ =>
        Rat.mul_nonneg (hw j) (sq_nonneg _)))
    · exact pairSum_nonneg (fun a b => by split <;> decide)
    · exact Rat.mul_nonneg hβ (pairSum_nonneg (fun a b => by split <;> decide))
    · exact Rat.mul_nonneg hlam (by
        have : ((0 : Nat) : Rat) ≤ (s.tracks : Rat) := Rat.natCast_le_natCast.mpr (Nat.zero_le _)
        simpa using this)
  have hE : ∀ s, 0 ≤ E s := by
    intro s
    obtain ⟨h1, h2, h3, h4⟩ := parts s
    have h5 := Rat.mul_nonneg hα h2
    show 0 ≤ splitEnergy n D w y must cannot α β lam s
    unfold splitEnergy
    grind
  have down : ∀ s, E (guarded E δ propose s) ≤ E s := by
    intro s
    unfold guarded
    split <;> grind
  have mono : ∀ s₀ k, E (run s₀ k) ≤ E s₀ := by
    intro s₀ k
    induction k with
    | zero => exact Rat.le_refl
    | succ k ih => exact Rat.le_trans (down (run s₀ k)) ih
  refine ⟨hE, fun s₀ k => ⟨down (run s₀ k), mono s₀ k⟩, ?_, ?_⟩
  · intro s₀
    -- 動かなくなるまでは、1 回ごとに δ 以上下がる
    have key : ∀ m : Nat, (∃ k : Nat, (k : Rat) * δ ≤ E s₀ ∧
        guarded E δ propose (run s₀ k) = run s₀ k) ∨ E (run s₀ m) + m * δ ≤ E s₀ := by
      intro m
      induction m with
      | zero =>
        right
        have : ((0 : Nat) : Rat) = 0 := rfl
        rw [this]
        show E s₀ + 0 * δ ≤ E s₀
        grind
      | succ m ih =>
        rcases ih with h | h
        · exact Or.inl h
        · by_cases hs : E (propose (run s₀ m)) + δ ≤ E (run s₀ m)
          · right
            have e : run s₀ (m + 1) = propose (run s₀ m) := by
              show guarded E δ propose (run s₀ m) = _
              unfold guarded
              exact ite_eq_left hs
            have h3 : ((m + 1 : Nat) : Rat) = (m : Rat) + 1 := Rat.natCast_add _ _
            rw [e, h3]
            grind
          · left
            refine ⟨m, ?_, ?_⟩
            · have := hE (run s₀ m); grind
            · unfold guarded
              rw [ite_eq_right hs]
    obtain ⟨N, hN⟩ := exists_nat_mul_gt (E s₀) hδ
    rcases key N with ⟨k, hk, hfix⟩ | h
    · refine ⟨k, hk, ?_, ?_⟩
      · have e : E s₀ / δ * δ = E s₀ := by
          rw [Rat.div_def, Rat.mul_assoc, Rat.inv_mul_cancel _ (by grind), Rat.mul_one]
        apply Classical.byContradiction
        intro hn
        have := Rat.mul_lt_mul_of_pos_right (show E s₀ / δ < (k : Rat) by grind) hδ
        grind
      · intro m
        induction m with
        | zero => rfl
        | succ m ih =>
          have : run s₀ (k + (m + 1)) = guarded E δ propose (run s₀ (k + m)) := rfl
          rw [this, ih, hfix]
    · have := hE (run s₀ N)
      grind
  · intro s₀ hlt k p hp
    apply Classical.byContradiction
    intro hne
    generalize hs : run s₀ k = s at hne
    have h1 := mono s₀ k
    rw [hs] at h1
    obtain ⟨p1, p2, p3, p4⟩ := parts s
    have one : 1 ≤ pairSum must (fun a b => if s.z a = s.z b then (0 : Rat) else 1) := by
      have := le_pairSum (f := fun a b => if s.z a = s.z b then (0 : Rat) else 1)
        (fun a b => by split <;> decide) hp
      simpa [hne] using this
    have h2 := Rat.mul_nonneg hα (show 0 ≤
      pairSum must (fun a b => if s.z a = s.z b then (0 : Rat) else 1) - 1 by grind)
    have h3 : E s = splitEnergy n D w y must cannot α β lam s := rfl
    unfold splitEnergy at h3
    grind

/-! ## 定理 6.5 -/

/-- 真なら 1、偽なら 0 -/
def ind (b : Bool) : Rat := if b then 1 else 0

theorem ind_nonneg (b : Bool) : 0 ≤ ind b := by cases b <;> decide

theorem ind_le_one (b : Bool) : ind b ≤ 1 := by cases b <;> decide

theorem ind_mono {a b : Bool} (h : a = true → b = true) : ind a ≤ ind b := by
  cases a <;> cases b <;> simp_all <;> decide

/-- 出力のトラック `k` に入れた音符のうち、正解のトラック `T` の音符に当たる数(`A i k` = 音符 `i` をトラック `k` に入れる) -/
def trackHits (n : Nat) (A : Nat → Nat → Bool) (T : Nat → Bool) (k : Nat) : Rat :=
  sumTo n (fun i => ind (A i k && T i))

/-- 出力した音符の数(複製も数える) -/
def outputSize (n K : Nat) (A : Nat → Nat → Bool) : Rat :=
  sumTo n (fun i => sumTo K (fun k => ind (A i k)))

/-- 1 音 1 トラックの割り当て -/
def exclusive (z : Nat → Nat) (i k : Nat) : Bool := z i == k

/-- **定理 6.5** 1 音 1 トラックの割り当て `z`(`K` 本)を、どの音符も元のトラックを含む多重の割り当て `M` に広げると:

* どの正解のトラックと、どの出力のトラックの組でも、当たりは減らない。だから、正解と出力をどう結んでも、当たりの合計は減らない
* 出力の音符の数は、元の `n` 以上、`K × n` 以下(元の割り当てではちょうど `n`)

当たりが増えることは言っていない。複製は出力の数も増やすので、良くなるかは `copies_change_score` の条件で決まる -/
theorem theorem_6_5_multi_membership_bounds (n K : Nat) (z : Nat → Nat) (M : Nat → Nat → Bool)
    (hz : ∀ i, i < n → z i < K) (hM : ∀ i, i < n → M i (z i) = true) :
    (∀ T k, trackHits n (exclusive z) T k ≤ trackHits n M T k) ∧
    (∀ (J : Nat) (T : Nat → Nat → Bool) (π : Nat → Nat),
      sumTo J (fun j => trackHits n (exclusive z) (T j) (π j)) ≤
        sumTo J (fun j => trackHits n M (T j) (π j))) ∧
    outputSize n K (exclusive z) = n ∧
    (n : Rat) ≤ outputSize n K M ∧
    outputSize n K M ≤ K * n := by
  have grow : ∀ i, i < n → ∀ k, exclusive z i k = true → M i k = true := by
    intro i hi k h
    have : z i = k := by simpa [exclusive] using h
    rw [← this]; exact hM i hi
  have hits : ∀ T k, trackHits n (exclusive z) T k ≤ trackHits n M T k := by
    intro T k
    apply sumTo_mono
    intro i hi
    apply ind_mono
    intro h
    have h' := Bool.and_eq_true_iff.mp h
    exact Bool.and_eq_true_iff.mpr ⟨grow i hi k h'.1, h'.2⟩
  -- 1 音 1 トラックなら、どの音符もちょうど 1 つ
  have one : ∀ K c : Nat, sumTo K (fun k => ind (c == k)) = if c < K then 1 else 0 := by
    intro K c
    have i0 : ind false = 0 := rfl
    have i1 : ind true = 1 := rfl
    induction K with
    | zero => rfl
    | succ K ih =>
      simp only [sumTo, ih]
      rcases Nat.lt_trichotomy c K with h | h | h
      · have h1 : (c == K) = false := beq_eq_false_iff_ne.mpr (by omega)
        rw [h1, ite_eq_left h, ite_eq_left (by omega), i0]; grind
      · subst h
        have h1 : (c == c) = true := beq_self_eq_true c
        rw [h1, ite_eq_right (by omega), ite_eq_left (by omega), i1]; grind
      · have h1 : (c == K) = false := beq_eq_false_iff_ne.mpr (by omega)
        rw [h1, ite_eq_right (by omega), ite_eq_right (by omega), i0]; grind
  have exact_n : outputSize n K (exclusive z) = n := by
    rw [← sumTo_one n]
    apply sumTo_congr
    intro i hi
    show sumTo K (fun k => ind (z i == k)) = 1
    rw [one, ite_eq_left (hz i hi)]
  refine ⟨hits, fun J T π => sumTo_mono (fun j _ => hits (T j) (π j)), exact_n, ?_, ?_⟩
  · rw [← exact_n]
    apply sumTo_mono
    intro i hi
    apply sumTo_mono
    intro k _
    exact ind_mono (grow i hi k)
  · have h1 : sumTo n (fun _ => (K : Rat)) = K * n := by rw [sumTo_const]; grind
    rw [← h1]
    apply sumTo_mono
    intro i _
    rw [← sumTo_one K]
    exact sumTo_mono (fun k _ => ind_le_one _)

/-- 6.5 の条件: 今の当たりが `h`、割る数が `s`(適合率なら出力の数、F 値の半分なら出力 + 正解の数)のとき、
`d` 個の複製を足して当たりが `r` 増えたなら、値が下がるのは `r / d < h / s`、上がるのは `h / s < r / d` のとき、かつそのときに限る。

だから、無条件に複製する(当たりが 1 つも増えない、`r = 0`)と、今の当たりがある限り必ず下がる。
**元の値が低い曲ほど、複製が得になる当たりの割合は低い** -/
theorem copies_change_score (h s r d : Rat) (hs : 0 < s) (hd : 0 < d) :
    ((h + r) / (s + d) < h / s ↔ r / d < h / s) ∧
    (h / s < (h + r) / (s + d) ↔ h / s < r / d) ∧
    (0 < h → (h + 0) / (s + d) < h / s) := by
  have hsd : 0 < s + d := by grind
  have a : (h + r) / (s + d) < h / s ↔ r / d < h / s := by
    rw [div_lt_div_iff_mul hsd hs, div_lt_div_iff_mul hd hs]
    constructor <;> intro x <;> grind
  have b : h / s < (h + r) / (s + d) ↔ h / s < r / d := by
    rw [div_lt_div_iff_mul hs hsd, div_lt_div_iff_mul hs hd]
    constructor <;> intro x <;> grind
  refine ⟨a, b, ?_⟩
  intro hh
  rw [div_lt_div_iff_mul hsd hs]
  have := Rat.mul_pos hh hd
  grind

end GlauxTheory
