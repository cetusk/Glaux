import GlauxTheory.TensorFold

/-!
5 定理が使う公理の確かめ。Lean の標準の 3 つ(`propext`・`Classical.choice`・`Quot.sound`)だけに頼る。
`sorryAx` や独自の公理が混ざると、下の期待する出力と食い違って `lake build` が失敗する
-/

/-- info: 'GlauxTheory.theorem_1_1_fold_bijective_energy' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_1_1_fold_bijective_energy

/-- info: 'GlauxTheory.theorem_1_2_depump_exact' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_1_2_depump_exact

/-- info: 'GlauxTheory.theorem_1_3_section_difference' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_1_3_section_difference

/-- info: 'GlauxTheory.theorem_1_4_pan_invariant_mid_side' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_1_4_pan_invariant_mid_side

/-- info: 'GlauxTheory.theorem_1_5_median_majority' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in
#print axioms GlauxTheory.theorem_1_5_median_majority
