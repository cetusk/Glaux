import GlauxTheory.AcousticString

/-!
# 弓・リード・空気の帯・唇の 5 定理

音を出し続ける生楽器(擦弦楽器・管楽器)の物理モデルの部品が、**どんなつまみ・どんな弾き方の変化でも発散しない**ことを確かめる。
`crates/glaux-dsp/src/acoustic_bow.rs`・`acoustic_wind.rs`(と、両方が使う `waveguide.rs`・`player.rs`)の式に対応する。

* 数はすべて有理数 `Rat`(丸めの無い厳密な計算)。`sorry` と独自の公理は使わない。
* 弦と管は「過去に書いた波を、損をして読み戻し、励起を足して書く」輪として扱う。読み戻しは `Returns g`(線にある波の
  最大の `g` 倍を超えない)だけを仮定するので、遅れが時刻ごとに変わっても、直線補間で読んでも、ならしても成り立つ。
* 証明しているのは**式そのもの**の性質。`f32` の丸め、音程合わせ、3 次の補間での読み出し(波の大きさは増やさないが、瞬間の
  最大はわずかに超えうる)、縦と横の振れの混ざり(エネルギーは定理 9.1)、耳での自然さは対象外で、実装側のテストで測る。
-/

namespace GlauxTheory

/-! ## 準備: 輪と読み出し -/

/-- 2 つの値の間 -/
def lerp (a b t : Rat) : Rat := (1 - t) * a + t * b

theorem lerp_bounded {a b t B : Rat} (h0 : 0 ≤ t) (h1 : t ≤ 1) (ha : a.abs ≤ B) (hb : b.abs ≤ B) :
    (lerp a b t).abs ≤ B := by
  have ⟨a1, a2⟩ := abs_le_iff.mp ha
  have ⟨b1, b2⟩ := abs_le_iff.mp hb
  have s0 : 0 ≤ 1 - t := by grind
  have p1 := Rat.mul_nonneg s0 (show 0 ≤ B - a by grind)
  have p2 := Rat.mul_nonneg h0 (show 0 ≤ B - b by grind)
  have q1 := Rat.mul_nonneg s0 (show 0 ≤ B + a by grind)
  have q2 := Rat.mul_nonneg h0 (show 0 ≤ B + b by grind)
  unfold lerp
  rw [abs_le_iff]
  constructor <;> grind

/-- 間の値の 2 乗は、2 乗の間の値を超えない(混ぜてもエネルギーは増えない) -/
theorem lerp_sq_le {t : Rat} (h0 : 0 ≤ t) (h1 : t ≤ 1) (a b : Rat) :
    lerp a b t ^ 2 ≤ lerp (a ^ 2) (b ^ 2) t := by
  have p := Rat.mul_nonneg (Rat.mul_nonneg h0 (show 0 ≤ 1 - t by grind)) (sq_nonneg (a - b))
  unfold lerp
  grind

/-- 線に書いた波 `y` の、`d + 1` サンプル前(書く前は 0) -/
def past (y : Nat → Rat) (d n : Nat) : Rat := if d + 1 ≤ n then y (n - (d + 1)) else 0

/-- 前後 2 点の直線での読み出し(実装の `tap`) -/
def tapLine (y : Nat → Rat) (d : Nat) (t : Rat) (n : Nat) : Rat := lerp (past y d n) (past y (d + 1) n) t

/-- `r` は `y` の過去だけから決まり、過去の最大の `g` 倍を超えない -/
def Returns (g : Rat) (y r : Nat → Rat) : Prop :=
  ∀ (n : Nat) (B : Rat), 0 ≤ B → (∀ k, k < n → (y k).abs ≤ B) → (r n).abs ≤ g * B

theorem past_bounded {y : Nat → Rat} {n : Nat} {B : Rat} (hB : 0 ≤ B)
    (h : ∀ k, k < n → (y k).abs ≤ B) (d : Nat) : (past y d n).abs ≤ B := by
  unfold past
  split
  · exact h _ (by omega)
  · rw [Rat.abs_zero]; exact hB

theorem abs_mul_le_mul {c x g B : Rat} (hc : c.abs ≤ g) (hx : x.abs ≤ B) : (c * x).abs ≤ g * B := by
  have hB : 0 ≤ B := Rat.le_trans Rat.abs_nonneg hx
  have k := Rat.mul_le_mul_of_nonneg_right hc hB
  rcases Rat.le_total (a := 0) (b := c) with p | p
  · rw [abs_mul_of_nonneg p]
    rw [Rat.abs_of_nonneg p] at k
    exact Rat.le_trans (Rat.mul_le_mul_of_nonneg_left hx p) k
  · have p' : 0 ≤ -c := by grind
    rw [show c * x = -(-c * x) by grind, Rat.abs_neg, abs_mul_of_nonneg p']
    rw [Rat.abs_of_nonpos p] at k
    exact Rat.le_trans (Rat.mul_le_mul_of_nonneg_left hx p') k

/-- 時刻ごとに違う遅れ・補間・倍率(向きの反転も)で読んでも、`Returns g` -/
theorem tapLine_returns {g : Rat} (y : Nat → Rat) (d : Nat → Nat) (t c : Nat → Rat)
    (h0 : ∀ n, 0 ≤ t n) (h1 : ∀ n, t n ≤ 1) (hc : ∀ n, (c n).abs ≤ g) :
    Returns g y (fun n => c n * tapLine y (d n) (t n) n) := by
  intro n B hB h
  exact abs_mul_le_mul (hc n)
    (lerp_bounded (h0 n) (h1 n) (past_bounded hB h (d n)) (past_bounded hB h (d n + 1)))

/-- 輪の落ち着く高さ `U / (1 − g)` -/
theorem level_eq {g U : Rat} (hU : 0 ≤ U) (h1 : g < 1) :
    0 ≤ U / (1 - g) ∧ g * (U / (1 - g)) + U = U / (1 - g) := by
  have hi := Rat.inv_pos.mpr (show 0 < 1 - g by grind)
  have hc := Rat.mul_inv_cancel (1 - g) (by grind)
  rw [Rat.div_def]
  generalize (1 - g)⁻¹ = w at hi hc
  refine ⟨Rat.mul_nonneg hU (by grind), ?_⟩
  have : U * ((1 - g) * w) = U := by rw [hc]; grind
  grind

/-- 損のある輪は、1 サンプルに足される大きさが `U` 以下なら `U / (1 − g)` を超えない -/
theorem loop_bounded {g U : Rat} {y r : Nat → Rat} (hU : 0 ≤ U) (h1 : g < 1) (hr : Returns g y r)
    (hy : ∀ n, (y n).abs ≤ (r n).abs + U) : ∀ n, (y n).abs ≤ U / (1 - g) := by
  have ⟨hB, e⟩ := level_eq hU h1
  intro n
  induction n using Nat.strongRecOn with
  | ind n ih =>
    have a := hr n _ hB ih
    have b := hy n
    grind

/-! ## 定理 10.1 -/

/-- 滑る速さ `u ≥ 0` での摩擦の係数。止まっているとき `S`、速く滑るほど `s` へ近づく -/
def friction (s S k u : Rat) : Rat := s + (S - s) * (k / (k + u))

/-- 弓の速さと弦の速さの差 `Δ`、押し付ける力 `F` のときの、滑っている間の摩擦(弦を弓の向きへ引く) -/
def slide (s S k F Δ : Rat) : Rat :=
  if 0 ≤ Δ then F * friction s S k Δ else -(F * friction s S k (-Δ))

/-- くっついている間の摩擦: 差を埋めるだけ引く。静止摩擦 `S F` まで -/
def stick (S F d : Rat) : Rat := if d ≤ -(S * F) then -(S * F) else if S * F ≤ d then S * F else d

theorem friction_bounds {s S k u : Rat} (hS : s ≤ S) (hk : 0 < k) (hu : 0 ≤ u) :
    s ≤ friction s S k u ∧ friction s S k u ≤ S := by
  have hi := Rat.inv_pos.mpr (show 0 < k + u by grind)
  have hc := Rat.mul_inv_cancel (k + u) (by grind)
  unfold friction
  rw [Rat.div_def]
  generalize (k + u)⁻¹ = w at hi hc
  have a := Rat.mul_nonneg (show 0 ≤ S - s by grind) (Rat.mul_nonneg (show 0 ≤ k by grind) (show 0 ≤ w by grind))
  have b := Rat.mul_nonneg (show 0 ≤ S - s by grind) (Rat.mul_nonneg hu (show 0 ≤ w by grind))
  have e : (S - s) * (k * w) + (S - s) * (u * w) = S - s := by
    have : (S - s) * ((k + u) * w) = S - s := by rw [hc]; grind
    grind
  constructor <;> grind

theorem slide_bounded {s S k F : Rat} (h0 : 0 ≤ s) (hS : s ≤ S) (hk : 0 < k) (hF : 0 ≤ F) (Δ : Rat) :
    (slide s S k F Δ).abs ≤ S * F ∧ 0 ≤ slide s S k F Δ * Δ := by
  unfold slide
  split
  · rename_i h
    have ⟨a, b⟩ := friction_bounds hS hk h
    have p := Rat.mul_nonneg hF (show 0 ≤ friction s S k Δ by grind)
    have q := Rat.mul_nonneg hF (show 0 ≤ S - friction s S k Δ by grind)
    refine ⟨?_, Rat.mul_nonneg p h⟩
    rw [Rat.abs_of_nonneg p]; grind
  · rename_i h
    have h' : 0 ≤ -Δ := by grind
    have ⟨a, b⟩ := friction_bounds hS hk h'
    have p := Rat.mul_nonneg hF (show 0 ≤ friction s S k (-Δ) by grind)
    have q := Rat.mul_nonneg hF (show 0 ≤ S - friction s S k (-Δ) by grind)
    have r := Rat.mul_nonneg p h'
    refine ⟨?_, by grind⟩
    rw [Rat.abs_neg, Rat.abs_of_nonneg p]; grind

theorem stick_bounded {S F : Rat} (h : 0 ≤ S * F) (d : Rat) : (stick S F d).abs ≤ S * F := by
  unfold stick
  rw [abs_le_iff]
  split
  · constructor <;> grind
  · split <;> constructor <;> grind

/-- **定理 10.1(弓で弾く弦は発散せず、弓を離すと減る)** 摩擦が `0 ≤ s ≤ S`・`k > 0`、押し付ける力が `0 ≤ F` のとき:

* 摩擦の係数はいつも `s` 以上 `S` 以下。滑る摩擦も、くっつく摩擦も、大きさは `S F` 以下で、滑る摩擦は必ず差を縮める向き
* 弓で 2 つに分かれた弦(指板側 `a`・駒側 `b`)に、同じ摩擦 `p n`(`|p n| ≤ P`)が加わり、駒で `g < 1` 倍以下、
  指では増えずに跳ね返るなら、弓圧・弓の速さ・音の高さがどう変わっても、波はいつまでも
  `|a| ≤ P (1 + g) / (1 − g)`・`|b| ≤ 2 P / (1 − g)`
* 弓を離す(`m` から後の `p` が 0)と、1 周(両側の長さの和)前のちょうど `g` 倍になり、鳴っていれば真に小さくなる -/
theorem theorem_10_1_bowed_string_bounded :
    (∀ s S k F : Rat, 0 ≤ s → s ≤ S → 0 < k → 0 ≤ F →
      (∀ u, 0 ≤ u → s ≤ friction s S k u ∧ friction s S k u ≤ S) ∧
      (∀ Δ, (slide s S k F Δ).abs ≤ S * F ∧ 0 ≤ slide s S k F Δ * Δ) ∧
      (∀ d, (stick S F d).abs ≤ S * F)) ∧
    (∀ (g P : Rat) (a b ra rb p : Nat → Rat), 0 ≤ g → g < 1 → (∀ n, (p n).abs ≤ P) →
      Returns g b rb → Returns 1 a ra → (∀ n, a n = rb n + p n) → (∀ n, b n = ra n + p n) →
      ∀ n, (a n).abs ≤ P * (1 + g) / (1 - g) ∧ (b n).abs ≤ 2 * P / (1 - g)) ∧
    (∀ (g : Rat) (da db m : Nat) (a b p : Nat → Rat), 0 ≤ g → g < 1 → (∀ n, m ≤ n → p n = 0) →
      (∀ n, a n = -(g * past b db n) + p n) → (∀ n, b n = -past a da n + p n) →
      ∀ n, m ≤ n →
        a (n + (da + db + 2)) = g * a n ∧
        (∀ j, a (n + j * (da + db + 2)) = g ^ j * a n) ∧
        (a n ≠ 0 → (a (n + (da + db + 2))).abs < (a n).abs)) := by
  refine ⟨?_, ?_, ?_⟩
  · intro s S k F h0 hS hk hF
    exact ⟨fun u hu => friction_bounds hS hk hu, slide_bounded h0 hS hk hF,
      stick_bounded (Rat.mul_nonneg (by grind) hF)⟩
  · intro g P a b ra rb p g0 g1 hp hb ha ea eb
    have hP : 0 ≤ P := Rat.le_trans Rat.abs_nonneg (hp 0)
    have ⟨a0, e1⟩ := level_eq (g := g) (U := P * (1 + g)) (Rat.mul_nonneg hP (by grind)) g1
    have ⟨b0, e2⟩ := level_eq (g := g) (U := 2 * P) (by grind) g1
    have e3 : 2 * P / (1 - g) = P * (1 + g) / (1 - g) + P := by
      have hc := Rat.mul_inv_cancel (1 - g) (by grind)
      rw [Rat.div_def, Rat.div_def]
      generalize (1 - g)⁻¹ = w at hc
      have : P * ((1 - g) * w) = P := by rw [hc]; grind
      grind
    generalize 2 * P / (1 - g) = B at *
    generalize P * (1 + g) / (1 - g) = A at *
    intro n
    induction n using Nat.strongRecOn with
    | ind n ih =>
      have x := hb n B b0 (fun k hk => (ih k hk).2)
      have y := ha n A a0 (fun k hk => (ih k hk).1)
      have t1 := abs_add_le (rb n) (p n)
      have t2 := abs_add_le (ra n) (p n)
      have q := hp n
      rw [ea n, eb n]
      have e4 : g * B + P = A := by rw [e3]; grind
      constructor <;> grind
  · intro g da db m a b p g0 g1 hp ea eb
    have once : ∀ n, m ≤ n → a (n + (da + db + 2)) = g * a n := by
      intro n hn
      have h1 := ea (n + (da + db + 2))
      have h2 := eb (n + (da + 1))
      rw [hp _ (by omega)] at h1 h2
      have c1 : past b db (n + (da + db + 2)) = b (n + (da + 1)) := by
        unfold past
        rw [ite_eq_left (by omega)]
        congr 1; omega
      have c2 : past a da (n + (da + 1)) = a n := by
        unfold past
        rw [ite_eq_left (by omega)]
        congr 1; omega
      rw [c1, h2, c2] at h1
      rw [h1]; grind
    intro n hn
    refine ⟨once n hn, ?_, ?_⟩
    · intro j
      induction j with
      | zero => rw [Rat.pow_zero]; simp only [Nat.zero_mul, Nat.add_zero]; grind
      | succ j ih =>
        have s := once (n + j * (da + db + 2)) (by omega)
        rw [show n + (j + 1) * (da + db + 2) = n + j * (da + db + 2) + (da + db + 2) by
          rw [Nat.succ_mul]; omega, s, ih, Rat.pow_succ]
        grind
    · intro hne
      have pz : 0 < (a n).abs := by
        have := Rat.abs_nonneg (x := a n)
        apply Classical.byContradiction
        intro h
        have := abs_le_iff.mp (show (a n).abs ≤ 0 by grind)
        grind
      rw [once n hn, abs_mul_of_nonneg g0]
      have := Rat.mul_pos (show 0 < 1 - g by grind) pz
      grind

/-! ## 定理 10.2 -/

/-- リードの開き。圧力差 `d` が閉じる圧力 `pc` に近づくほど閉じる(実装は `pc = 1`) -/
def reedOpen (pc d : Rat) : Rat :=
  if 1 - d / pc ≤ 0 then 0 else if 1 ≤ 1 - d / pc then 1 else 1 - d / pc

theorem div_mul_self' {d pc : Rat} (h : 0 < pc) : d / pc * pc = d := by
  have hc := Rat.mul_inv_cancel pc (by grind)
  rw [Rat.div_def]
  generalize pc⁻¹ = w at hc
  have : d * (pc * w) = d := by rw [hc]; grind
  grind

/-- 圧力差が正なら、流れは `pc / 4` 以下 -/
theorem reed_flow_le {pc d : Rat} (h : 0 < pc) (hd : 0 ≤ d) :
    0 ≤ reedOpen pc d * d ∧ reedOpen pc d * d ≤ pc / 4 := by
  have e := div_mul_self' (d := d) h
  have q : 0 ≤ pc / 4 := by grind
  unfold reedOpen
  generalize d / pc = x at e
  split
  · constructor <;> grind
  · rename_i h1
    have x1 : 0 ≤ 1 - x := by grind
    split
    · have : x ≤ 0 := by grind
      have := Rat.mul_nonneg (show 0 ≤ -x by grind) (show 0 ≤ pc by grind)
      constructor <;> grind
    · refine ⟨Rat.mul_nonneg x1 hd, ?_⟩
      have := Rat.mul_nonneg (show 0 ≤ pc by grind) (sq_nonneg (2 * x - 1))
      rw [← e]; grind

/-- 弁を通った後に管へ書く波は、戻ってきた波より `z (M + pc / 4)` しか大きくならない -/
theorem reed_junction {pc z M m b d : Rat} (h : 0 < pc) (z0 : 0 ≤ z) (z1 : z ≤ 1) (hm : m.abs ≤ M)
    (hd : d = m - 2 * b - z * (reedOpen pc d * d)) :
    (b + z * (reedOpen pc d * d)).abs ≤ b.abs + z * (M + pc / 4) := by
  have ⟨m1, m2⟩ := abs_le_iff.mp hm
  have ⟨b1, b2⟩ := abs_le_iff.mp (Rat.le_refl (a := b.abs))
  have hM : 0 ≤ M := by grind
  have hzM := Rat.mul_nonneg z0 hM
  rcases Rat.le_total (a := 0) (b := d) with p | p
  · have ⟨f0, f1⟩ := reed_flow_le h p
    have k0 := Rat.mul_nonneg z0 f0
    have k1 := Rat.mul_le_mul_of_nonneg_left f1 z0
    rw [abs_le_iff]
    constructor <;> grind
  · -- 逆向きの圧力差では開いたまま: 流れは圧力差に比例し、口の圧力と戻った波の間に入る
    have o : reedOpen pc d = 1 := by
      have e := div_mul_self' (d := d) h
      have x0 : d / pc ≤ 0 := by
        apply Classical.byContradiction
        intro hn
        have := Rat.mul_pos (show 0 < d / pc by grind) h
        grind
      unfold reedOpen
      rw [ite_eq_right (by grind), ite_eq_left (by grind)]
    rw [o] at hd ⊢
    have hq := Rat.mul_nonneg z0 (show 0 ≤ pc by grind)
    have hzb := Rat.mul_nonneg z0 (show 0 ≤ b.abs by exact Rat.abs_nonneg)
    have hzz := Rat.mul_nonneg z0 hzM
    have s0 : 0 < 1 + z := by grind
    -- (1 + z) 倍して比べる
    have go : (1 + z) * (b + z * (1 * d)) = (1 - z) * b + z * m := by grind
    have w1 := Rat.mul_nonneg (show 0 ≤ 1 - z by grind) (show 0 ≤ b.abs - b by grind)
    have w2 := Rat.mul_nonneg (show 0 ≤ 1 - z by grind) (show 0 ≤ b.abs + b by grind)
    have w3 := Rat.mul_nonneg z0 (show 0 ≤ M - m by grind)
    have w4 := Rat.mul_nonneg z0 (show 0 ≤ M + m by grind)
    have hup : b + z * (1 * d) ≤ b.abs + z * M := by
      apply Classical.byContradiction
      intro hn
      have := Rat.mul_pos s0 (show 0 < b + z * (1 * d) - (b.abs + z * M) by grind)
      grind
    have hlo : -(b.abs + z * M) ≤ b + z * (1 * d) := by
      apply Classical.byContradiction
      intro hn
      have := Rat.mul_pos s0 (show 0 < -(b.abs + z * M) - (b + z * (1 * d)) by grind)
      grind
    rw [abs_le_iff]
    constructor <;> grind

/-- **定理 10.2(リードは閉じきり、管の中の圧力は必ず収まる)** 閉じる圧力 `pc > 0` のとき:

* リードの開きは、どんな圧力差でも 0 以上 1 以下。`pc` 以上ではちょうど 0(閉じきる)、0 以下ではちょうど 1
* 圧力差が正の間の流れは 0 以上 `pc / 4` 以下
* 流れと圧力差を同時に解いた(遅れの無い)弁を、`g < 1` の跳ね返りの管につなぐと、口の圧力が `|m| ≤ M`、
  流れやすさが `0 ≤ z ≤ Z ≤ 1` のどんな吹き方でも、管の波は `Z (M + pc / 4) / (1 − g)` 以下 -/
theorem theorem_10_2_reed_valve_bounded (pc : Rat) (h : 0 < pc) :
    (∀ d, 0 ≤ reedOpen pc d ∧ reedOpen pc d ≤ 1 ∧ (pc ≤ d → reedOpen pc d = 0) ∧
      (d ≤ 0 → reedOpen pc d = 1)) ∧
    (∀ d, 0 ≤ d → 0 ≤ reedOpen pc d * d ∧ reedOpen pc d * d ≤ pc / 4) ∧
    (∀ (g M Z : Rat) (y r m d z : Nat → Rat), 0 ≤ g → g < 1 → Z ≤ 1 → (∀ n, 0 ≤ z n) →
      (∀ n, z n ≤ Z) → (∀ n, (m n).abs ≤ M) → Returns g y r →
      (∀ n, d n = m n - 2 * r n - z n * (reedOpen pc (d n) * d n)) →
      (∀ n, y n = r n + z n * (reedOpen pc (d n) * d n)) →
      ∀ n, (y n).abs ≤ Z * (M + pc / 4) / (1 - g)) := by
  refine ⟨?_, fun d hd => reed_flow_le h hd, ?_⟩
  · intro d
    have e := div_mul_self' (d := d) h
    unfold reedOpen
    generalize d / pc = x at e
    refine ⟨?_, ?_, ?_, ?_⟩
    · split
      · exact Rat.le_refl
      · split <;> grind
    · split
      · grind
      · split <;> grind
    · intro hd
      have : 1 ≤ x := by
        apply Classical.byContradiction
        intro hn
        have := Rat.mul_pos (show 0 < 1 - x by grind) h
        grind
      rw [ite_eq_left (by grind)]
    · intro hd
      have : x ≤ 0 := by
        apply Classical.byContradiction
        intro hn
        have := Rat.mul_pos (show 0 < x by grind) h
        grind
      rw [ite_eq_right (by grind), ite_eq_left (by grind)]
  · intro g M Z y r m d z g0 g1 hZ z0 zZ hm hr hd hy
    have hM : 0 ≤ M := Rat.le_trans Rat.abs_nonneg (hm 0)
    have hq : 0 ≤ M + pc / 4 := by grind
    have hZ0 : 0 ≤ Z := Rat.le_trans (z0 0) (zZ 0)
    refine loop_bounded (Rat.mul_nonneg hZ0 hq) g1 hr ?_
    intro n
    have j := reed_junction h (z0 n) (Rat.le_trans (zZ n) hZ) (hm n) (hd n)
    have k := Rat.mul_le_mul_of_nonneg_right (zZ n) hq
    rw [hy n]
    exact Rat.le_trans j (by grind)

/-- 円すい管(サックス)の形: 吹き口が 2 本の管の間にあり、両側へ同じ流れが入る。2 本とも `g < 1` で跳ね返るなら、
定理 10.2 と同じ高さに収まる -/
theorem cone_bore_bounded {pc g M Z : Rat} {a b ra rb m d z : Nat → Rat} (h : 0 < pc) (g1 : g < 1)
    (hZ : Z ≤ 1) (z0 : ∀ n, 0 ≤ z n) (zZ : ∀ n, z n ≤ Z) (hm : ∀ n, (m n).abs ≤ M)
    (ha : Returns g a ra) (hb : Returns g b rb)
    (hd : ∀ n, d n = m n - ra n - rb n - z n * (reedOpen pc (d n) * d n))
    (ea : ∀ n, a n = rb n + z n * (reedOpen pc (d n) * d n))
    (eb : ∀ n, b n = ra n + z n * (reedOpen pc (d n) * d n)) :
    ∀ n, (a n).abs ≤ Z * (M + pc / 4) / (1 - g) ∧ (b n).abs ≤ Z * (M + pc / 4) / (1 - g) := by
  have hM : 0 ≤ M := Rat.le_trans Rat.abs_nonneg (hm 0)
  have hq : 0 ≤ M + pc / 4 := by grind
  have ⟨hB, e⟩ := level_eq (g := g) (Rat.mul_nonneg (Rat.le_trans (z0 0) (zZ 0)) hq) g1
  generalize Z * (M + pc / 4) / (1 - g) = B at *
  intro n
  induction n using Nat.strongRecOn with
  | ind n ih =>
    have ⟨x1, x2⟩ := abs_le_iff.mp (ha n B hB (fun k hk => (ih k hk).1))
    have ⟨y1, y2⟩ := abs_le_iff.mp (hb n B hB (fun k hk => (ih k hk).2))
    have j := reed_junction (b := (ra n + rb n) / 2) (d := d n) h (z0 n) (Rat.le_trans (zZ n) hZ) (hm n)
      (by have := hd n; grind)
    have k := Rat.mul_le_mul_of_nonneg_right (zZ n) hq
    rw [ea n, eb n]
    generalize z n * (reedOpen pc (d n) * d n) = f at *
    generalize z n * (M + pc / 4) = zq at *
    -- 平均の大きさ + 差の半分は、2 つの大きい方
    have t : ((ra n + rb n) / 2 + f).abs ≤ ((ra n + rb n) / 2).abs + (B - g * B) := by grind
    have ⟨t1, t2⟩ := abs_le_iff.mp t
    generalize ra n = u at *
    generalize rb n = v at *
    rcases Rat.le_total (a := 0) (b := (u + v) / 2) with p | p
    · rw [Rat.abs_of_nonneg p] at t1 t2
      constructor <;> rw [abs_le_iff] <;> constructor <;> grind
    · rw [Rat.abs_of_nonpos p] at t1 t2
      constructor <;> rw [abs_le_iff] <;> constructor <;> grind

/-! ## 定理 10.3 -/

/-- 空気の帯が、歌口の角で管の内と外へ分かれる割合 -/
def jet (x : Rat) : Rat := x / (1 + x ^ 2)

theorem jet_abs_le (x : Rat) : (jet x).abs ≤ 1 / 2 := by
  have p := sq_nonneg x
  have hi := Rat.inv_pos.mpr (show 0 < 1 + x ^ 2 by grind)
  have hc := Rat.mul_inv_cancel (1 + x ^ 2) (by grind)
  unfold jet
  rw [Rat.div_def x]
  generalize (1 + x ^ 2)⁻¹ = w at hi hc
  have a := Rat.mul_nonneg (show 0 ≤ w by grind) (sq_nonneg (1 - x))
  have b := Rat.mul_nonneg (show 0 ≤ w by grind) (sq_nonneg (1 + x))
  have ea : w * (1 - x) ^ 2 = 1 - 2 * (x * w) := by rw [← hc]; grind
  have eb : w * (1 + x) ^ 2 = 1 + 2 * (x * w) := by rw [← hc]; grind
  rw [abs_le_iff]
  constructor <;> grind

theorem jet_neg (x : Rat) : jet (-x) = -jet x := by
  unfold jet
  rw [show (-x) ^ 2 = x ^ 2 by grind, Rat.div_def, Rat.div_def]
  grind

/-- **定理 10.3(空気の帯は飽和し、笛は必ず収まる)**

* `jet 0 = 0`、`jet (−x) = −jet x`、どんなに強く振れても `|jet x| ≤ 1/2`(`x = 1` でちょうど `1/2`)
* 開いた管(1 周で `g < 1` 倍以下)に、息の強さ `|A n| ≤ A` と帯の寄り `β` で帯を吹き込むと、帯がどれだけ遅れて
  角へ届いても(`x n` が何でも)、管の波はいつまでも `A / (1 − g)` 以下。帯の揺れが管の波自身の読み戻しでもよい -/
theorem theorem_10_3_air_jet_bounded :
    (jet 0 = 0 ∧ jet 1 = 1 / 2 ∧ (∀ x, jet (-x) = -jet x) ∧ ∀ x, (jet x).abs ≤ 1 / 2) ∧
    (∀ (g A β : Rat) (y r x a : Nat → Rat), 0 ≤ g → g < 1 → (∀ n, (a n).abs ≤ A) → Returns g y r →
      (∀ n, y n = r n + a n * (jet (x n) - jet β)) → ∀ n, (y n).abs ≤ A / (1 - g)) ∧
    (∀ (g A β : Rat) (y a v : Nat → Rat) (d e : Nat → Nat), 0 ≤ g → g < 1 → (∀ n, (a n).abs ≤ A) →
      (∀ n, y n = g * past y (d n) n + a n * (jet (β - v n * past y (e n) n) - jet β)) →
      ∀ n, (y n).abs ≤ A / (1 - g)) := by
  have main : ∀ (g A β : Rat) (y r x a : Nat → Rat), 0 ≤ g → g < 1 → (∀ n, (a n).abs ≤ A) →
      Returns g y r → (∀ n, y n = r n + a n * (jet (x n) - jet β)) →
      ∀ n, (y n).abs ≤ A / (1 - g) := by
    intro g A β y r x a g0 g1 ha hr hy
    refine loop_bounded (Rat.le_trans Rat.abs_nonneg (ha 0)) g1 hr ?_
    intro n
    have ⟨p1, p2⟩ := abs_le_iff.mp (jet_abs_le (x n))
    have ⟨q1, q2⟩ := abs_le_iff.mp (jet_abs_le β)
    have d1 : (jet (x n) - jet β).abs ≤ 1 := by rw [abs_le_iff]; constructor <;> grind
    have k := abs_mul_le_mul (ha n) d1
    have t := abs_add_le (r n) (a n * (jet (x n) - jet β))
    rw [hy n]; grind
  refine ⟨⟨by unfold jet; rw [Rat.div_def]; grind, by unfold jet; grind, jet_neg, jet_abs_le⟩, main, ?_⟩
  intro g A β y a v d e g0 g1 ha hy
  refine main g A β y (fun n => g * past y (d n) n) (fun n => β - v n * past y (e n) n) a g0 g1 ha ?_ hy
  intro n B hB h
  exact abs_mul_le_mul (by rw [Rat.abs_of_nonneg g0]; exact Rat.le_refl) (past_bounded hB h (d n))

/-! ## 定理 10.4 -/

theorem sumTo_le_sumTo {f h : Nat → Rat} (n : Nat) (hle : ∀ i, f i ≤ h i) : sumTo n f ≤ sumTo n h := by
  induction n with
  | zero => exact Rat.le_refl
  | succ n ih => have := hle n; simp only [sumTo]; grind

theorem sumTo_add_const (f : Nat → Rat) (c : Rat) (n : Nat) :
    sumTo n (fun i => f i + c) = sumTo n f + n * c := by
  induction n with
  | zero => simp only [sumTo]; grind
  | succ n ih =>
    have e : ((n + 1 : Nat) : Rat) = (n : Rat) + 1 := Rat.natCast_add _ _
    simp only [sumTo, ih, e]; grind

/-- **定理 10.4(ベルは音を増やさず、強く吹いた金管も収まる)**

* 跳ね返り `R` と外へ出る割合 `T` が `R² + T² ≤ 1` なら、2 つのエネルギーの和は入ってきた分を超えない
  (`R² + T² = 1` ならちょうど同じ)
* 唇の開き `0 ≤ t ≤ 1` で、戻った波 `r`(`g < 1` 倍以下)を口の圧力 `|m| ≤ M` へ寄せる輪では、吹き方がどう変わっても
  管の波は `M` を超えない
* 跳ね返りをエネルギーでだけ抑えた輪(直流を逃がす穴のように、瞬間の最大は抑えないもの)でも、`N` サンプルの
  1 周ごとのエネルギーは `N M² / (1 − g²)` を超えない
* 圧力の高い所ほど前へ進む(読み出しの遅れが音そのもので動く)波の突っ立ちは、線の中の最大を超えない -/
theorem theorem_10_4_brass_bell_passive :
    (∀ R T x : Rat, (R ^ 2 + T ^ 2 ≤ 1 → (R * x) ^ 2 + (T * x) ^ 2 ≤ x ^ 2) ∧
      (R ^ 2 + T ^ 2 = 1 → (R * x) ^ 2 + (T * x) ^ 2 = x ^ 2)) ∧
    (∀ (g M : Rat) (y r m t : Nat → Rat), g < 1 → Returns g y r → (∀ n, (m n).abs ≤ M) →
      (∀ n, 0 ≤ t n) → (∀ n, t n ≤ 1) → (∀ n, y n = lerp (r n) (m n) (t n)) →
      ∀ n, (y n).abs ≤ M) ∧
    (∀ (g M : Rat) (N : Nat) (y r m t : Nat → Nat → Rat), 0 ≤ g → g < 1 →
      (∀ k i, (m k i).abs ≤ M) → (∀ k i, 0 ≤ t k i) → (∀ k i, t k i ≤ 1) → (∀ i, y 0 i = 0) →
      (∀ k, sumTo N (fun i => r k i ^ 2) ≤ g ^ 2 * sumTo N (fun i => y k i ^ 2)) →
      (∀ k i, y (k + 1) i = lerp (r k i) (m k i) (t k i)) →
      ∀ k, sumTo N (fun i => y k i ^ 2) ≤ N * M ^ 2 / (1 - g ^ 2)) ∧
    (∀ (B : Rat) (y : Nat → Rat) (n : Nat), 0 ≤ B → (∀ k, k < n → (y k).abs ≤ B) →
      ∀ (d : Rat → Nat) (t : Rat → Rat), (∀ x, 0 ≤ t x) → (∀ x, t x ≤ 1) →
        ∀ x, (tapLine y (d x) (t x) n).abs ≤ B) := by
  refine ⟨?_, ?_, ?_, ?_⟩
  · intro R T x
    constructor
    · intro h
      have := Rat.mul_nonneg (show 0 ≤ 1 - (R ^ 2 + T ^ 2) by grind) (sq_nonneg x)
      grind
    · intro h
      have : (R ^ 2 + T ^ 2) * x ^ 2 = x ^ 2 := by rw [h]; grind
      grind
  · intro g M y r m t g1 hr hm t0 t1 hy
    have hM : 0 ≤ M := Rat.le_trans Rat.abs_nonneg (hm 0)
    intro n
    induction n using Nat.strongRecOn with
    | ind n ih =>
      have a := hr n M hM ih
      have b := Rat.mul_nonneg (show 0 ≤ 1 - g by grind) hM
      rw [hy n]
      exact lerp_bounded (t0 n) (t1 n) (by grind) (hm n)
  · intro g M N y r m t g0 g1 hm t0 t1 y0 hr hy
    have g2 : g ^ 2 < 1 := by have := Rat.mul_nonneg g0 (show 0 ≤ 1 - g by grind); grind
    have hN : (0 : Rat) ≤ N * M ^ 2 := by
      have : (0 : Rat) ≤ (N : Rat) := by
        have := (Rat.natCast_le_natCast (a := 0) (b := N)).mpr (Nat.zero_le N)
        simpa using this
      exact Rat.mul_nonneg this (sq_nonneg M)
    have ⟨w0, e⟩ := level_eq hN g2
    generalize (N : Rat) * M ^ 2 / (1 - g ^ 2) = W at w0 e
    intro k
    induction k with
    | zero =>
      have z : sumTo N (fun i => y 0 i ^ 2) = 0 := by
        have : ∀ n, sumTo n (fun i => y 0 i ^ 2) = 0 := by
          intro n
          induction n with
          | zero => rfl
          | succ n ih => simp only [sumTo, y0]; grind
        exact this N
      rw [z]; exact w0
    | succ k ih =>
      have step : sumTo N (fun i => y (k + 1) i ^ 2) ≤ sumTo N (fun i => r k i ^ 2 + M ^ 2) := by
        apply sumTo_le_sumTo
        intro i
        have a := lerp_sq_le (t0 k i) (t1 k i) (r k i) (m k i)
        have b := sq_le_of_abs_le (hm k i)
        have c := Rat.mul_nonneg (t0 k i) (sq_nonneg (r k i))
        have d := Rat.mul_le_mul_of_nonneg_left b (t0 k i)
        have f := Rat.mul_nonneg (show 0 ≤ 1 - t k i by have := t1 k i; grind) (sq_nonneg M)
        show y (k + 1) i ^ 2 ≤ r k i ^ 2 + M ^ 2
        rw [hy k i]
        unfold lerp at a ⊢
        grind
      rw [sumTo_add_const] at step
      have q := hr k
      have s := Rat.mul_le_mul_of_nonneg_left ih (sq_nonneg g)
      grind
  · intro B y n hB h d t t0 t1 x
    exact lerp_bounded (t0 x) (t1 x) (past_bounded hB h (d x)) (past_bounded hB h (d x + 1))

/-! ## 定理 10.5 -/

/-- **定理 10.5(音をつなぐ間も、滑らせる間も、収まったまま)** 混ぜ具合 `0 ≤ t ≤ 1` のとき:

* `lerp a b 0 = a`、`lerp a b 1 = b`(両端で段差が無い)。両端が `[−B, B]` にあれば間もその中にあり、エネルギーは両端の
  大きい方を超えない
* 鳴らしたまま、1 周の倍率を `g₁` から `g₂`(どちらも `G < 1` 以下)へ、励起を `u₁` から `u₂`(どちらも大きさ `U` 以下)へ、
  弦や管の長さ(遅れ `d n` と端数 `f n`)を好きなように動かしても、波はいつまでも `U / (1 − G)` 以下 -/
theorem theorem_10_5_legato_glide_bounded :
    (∀ a b : Rat, lerp a b 0 = a ∧ lerp a b 1 = b) ∧
    (∀ a b t B : Rat, 0 ≤ t → t ≤ 1 → a.abs ≤ B → b.abs ≤ B →
      (-B ≤ lerp a b t ∧ lerp a b t ≤ B) ∧ lerp a b t ^ 2 ≤ larger (a ^ 2) (b ^ 2)) ∧
    (∀ (G U : Rat) (y g₁ g₂ u₁ u₂ t f : Nat → Rat) (d : Nat → Nat), G < 1 →
      (∀ n, 0 ≤ t n) → (∀ n, t n ≤ 1) → (∀ n, 0 ≤ f n) → (∀ n, f n ≤ 1) →
      (∀ n, (g₁ n).abs ≤ G) → (∀ n, (g₂ n).abs ≤ G) → (∀ n, (u₁ n).abs ≤ U) → (∀ n, (u₂ n).abs ≤ U) →
      (∀ n, y n = lerp (g₁ n) (g₂ n) (t n) * tapLine y (d n) (f n) n + lerp (u₁ n) (u₂ n) (t n)) →
      ∀ n, (y n).abs ≤ U / (1 - G)) := by
  refine ⟨?_, ?_, ?_⟩
  · intro a b
    unfold lerp
    constructor <;> grind
  · intro a b t B t0 t1 ha hb
    refine ⟨abs_le_iff.mp (lerp_bounded t0 t1 ha hb), ?_⟩
    have ⟨m1, m2⟩ := le_larger (a ^ 2) (b ^ 2)
    have c := lerp_sq_le t0 t1 a b
    generalize larger (a ^ 2) (b ^ 2) = m at m1 m2
    have p := Rat.mul_nonneg (show 0 ≤ 1 - t by grind) (show 0 ≤ m - a ^ 2 by grind)
    have q := Rat.mul_nonneg t0 (show 0 ≤ m - b ^ 2 by grind)
    refine Rat.le_trans c ?_
    unfold lerp
    grind
  · intro G U y g₁ g₂ u₁ u₂ t f d hG t0 t1 f0 f1 h1 h2 hu1 hu2 hy
    refine loop_bounded (Rat.le_trans Rat.abs_nonneg (hu1 0)) hG
      (tapLine_returns y d f (fun n => lerp (g₁ n) (g₂ n) (t n)) f0 f1
        (fun n => lerp_bounded (t0 n) (t1 n) (h1 n) (h2 n))) ?_
    intro n
    have a := abs_add_le (lerp (g₁ n) (g₂ n) (t n) * tapLine y (d n) (f n) n) (lerp (u₁ n) (u₂ n) (t n))
    have b := lerp_bounded (t0 n) (t1 n) (hu1 n) (hu2 n)
    rw [← hy n] at a
    show (y n).abs ≤ (lerp (g₁ n) (g₂ n) (t n) * tapLine y (d n) (f n) n).abs + U
    grind

end GlauxTheory
