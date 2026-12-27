//! 計画の保存(plans.json / plans.history.jsonl / plans.base.json)の開き直しと復旧。

use glaux_core::plan::{Plan, PlanCommand, PlanSet};
use glaux_core::{Author, EntryNote, PlanId};
use glaux_mcp::plan_store::{
    read_entries, PlanLimits, PlanSession, PlanStore, PLANS_ARCHIVE_FILE, PLANS_BASE_FILE,
    PLANS_FILE, PLANS_HISTORY_FILE,
};
use serde_json::json;
use std::fs;
use std::sync::Arc;

fn plan(id: &PlanId, name: &str) -> Plan {
    Plan {
        patch_base: Default::default(),
        patch: vec![],
        group: None,
        state: None,
        id: id.clone(),
        name: name.into(),
        kind: "melody".into(),
        rev: 1,
        derived_from: None,
        body: json!({ "genre": "house" }),
    }
}

fn note(why: &str) -> EntryNote {
    EntryNote {
        why: why.into(),
        ..Default::default()
    }
}

fn edit(id: &PlanId, rev: u64, seed: u64) -> PlanCommand {
    PlanCommand::Edit {
        id: id.clone(),
        rev,
        ops: vec![
            serde_json::from_value(json!({ "op": "set", "path": "/seed", "value": seed })).unwrap(),
        ],
    }
}

#[test]
fn a_song_without_plans_gets_no_files() {
    let tmp = tempfile::tempdir().unwrap();
    let (_, s) = PlanStore::open(tmp.path()).unwrap();
    assert!(s.doc().plans.is_empty());
    assert!(!tmp.path().join(PLANS_FILE).exists());
    assert!(!tmp.path().join(PLANS_HISTORY_FILE).exists());
}

#[test]
fn plans_and_history_survive_reopening_and_undo() {
    let tmp = tempfile::tempdir().unwrap();
    let id = PlanId::new();
    let (mut store, mut s) = PlanStore::open(tmp.path()).unwrap();
    s.apply_with_note(
        PlanCommand::Create {
            plan: plan(&id, "a"),
        },
        Author::Human,
        "作る",
        note("始める"),
    )
    .unwrap();
    store.save(&s).unwrap();
    for k in 0..3 {
        s.apply_with_note(edit(&id, 2 + k, k), Author::Human, "seed", note("試す"))
            .unwrap();
        store.save(&s).unwrap();
    }
    // undo の後に新しい変更: 履歴は書き直される
    s.undo().unwrap();
    store.save(&s).unwrap();
    s.apply_with_note(edit(&id, 4, 9), Author::Human, "seed", note("別の値"))
        .unwrap();
    store.save(&s).unwrap();
    let (_, again) = PlanStore::open(tmp.path()).unwrap();
    assert_eq!(again.doc(), s.doc());
    assert_eq!(again.history().applied().len(), 4);
    assert_eq!(
        again.history().applied()[3].note.as_ref().unwrap().why,
        "別の値"
    );
    assert_eq!(again.doc().plans[&id].body["seed"], 9);
}

#[test]
fn history_ahead_of_plans_json_wins_and_a_torn_last_line_is_dropped() {
    let tmp = tempfile::tempdir().unwrap();
    let id = PlanId::new();
    let (mut store, mut s) = PlanStore::open(tmp.path()).unwrap();
    s.apply_with_note(
        PlanCommand::Create {
            plan: plan(&id, "a"),
        },
        Author::Human,
        "作る",
        note("x"),
    )
    .unwrap();
    store.save(&s).unwrap();
    let old_plans = fs::read(tmp.path().join(PLANS_FILE)).unwrap();
    s.apply_with_note(edit(&id, 2, 5), Author::Human, "seed", note("y"))
        .unwrap();
    store.save(&s).unwrap();
    // plans.json を書く前に止まった(古いまま)+ 次の行を書きかけで止まった
    fs::write(tmp.path().join(PLANS_FILE), &old_plans).unwrap();
    let mut f = fs::OpenOptions::new()
        .append(true)
        .open(tmp.path().join(PLANS_HISTORY_FILE))
        .unwrap();
    std::io::Write::write_all(&mut f, b"{\"id\":\"hst_zz").unwrap();
    drop(f);
    let (_, again) = PlanStore::open(tmp.path()).unwrap();
    assert_eq!(again.doc(), s.doc());
    let on_disk: PlanSet =
        serde_json::from_str(&fs::read_to_string(tmp.path().join(PLANS_FILE)).unwrap()).unwrap();
    assert_eq!(&on_disk, s.doc());
    // 書きかけの行は取り除いてあり、続けて足した変更も開き直せる(行の途中に足して壊さない)
    let (mut store, mut s) = PlanStore::open(tmp.path()).unwrap();
    s.apply_with_note(edit(&id, 3, 6), Author::Human, "seed", note("z"))
        .unwrap();
    store.save(&s).unwrap();
    let (_, again) = PlanStore::open(tmp.path()).unwrap();
    assert_eq!(again.doc(), s.doc());
    assert_eq!(again.history().applied().len(), 3);
}

/// 計画を 1 つ作り、`edits` 回変えて保存した所
fn edited(dir: &std::path::Path, edits: u64) -> (PlanStore, Arc<PlanSession>, PlanId) {
    let id = PlanId::new();
    let (mut store, mut s) = PlanStore::open(dir).unwrap();
    let create = PlanCommand::Create {
        plan: plan(&id, "a"),
    };
    s.apply_with_note(create, Author::Human, "作る", note("始める"))
        .unwrap();
    store.save(&s).unwrap();
    for k in 0..edits {
        s.apply_with_note(edit(&id, 2 + k, k), Author::Human, "seed", note("試す"))
            .unwrap();
        store.save(&s).unwrap();
    }
    (store, Arc::new(s), id)
}

const SMALL: PlanLimits = PlanLimits {
    at: 10,
    keep: 4,
    bytes: u64::MAX / 8,
};

#[test]
fn a_long_history_is_folded_into_the_base_and_recent_undo_survives() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut store, mut s, id) = edited(tmp.path(), 9);
    // ちょうど目安までは畳まない
    assert!(!store.maybe_compact_with(&mut s, SMALL, |_| false).unwrap());
    let reader = s.clone();
    Arc::make_mut(&mut s)
        .apply_with_note(edit(&id, 11, 9), Author::Human, "seed", note("試す"))
        .unwrap();
    store.save(&s).unwrap();
    let full = read_entries(tmp.path()).unwrap();
    assert_eq!(full.len(), 11);
    // やり直しの並びがある間は畳まない(やり直しを捨てない)
    Arc::make_mut(&mut s).undo().unwrap();
    store.save(&s).unwrap();
    let one_less = PlanLimits { at: 9, ..SMALL };
    assert!(!store
        .maybe_compact_with(&mut s, one_less, |_| false)
        .unwrap());
    Arc::make_mut(&mut s).redo().unwrap();
    store.save(&s).unwrap();

    let doc = s.doc().clone();
    assert!(store.maybe_compact_with(&mut s, SMALL, |_| false).unwrap());
    assert_eq!(s.doc(), &doc, "計画の中身は変わらない");
    assert_eq!(s.history().applied(), &full[7..], "直近の分が残る");
    assert_eq!(reader.history().len(), 10, "読んでいる側の履歴は変わらない");
    assert_eq!(read_entries(tmp.path()).unwrap(), full[7..]);
    let archive = fs::read_to_string(tmp.path().join(PLANS_ARCHIVE_FILE)).unwrap();
    assert_eq!(archive.lines().count(), 7, "畳んだ分は記録に残る");

    // 開き直しても同じで、残した分は取り消せる。続きの変更も足せる
    let (mut store, again) = PlanStore::open(tmp.path()).unwrap();
    assert_eq!(again.doc(), &doc);
    assert_eq!(again.history().applied(), &full[7..]);
    let mut again = Arc::new(again);
    for _ in 0..4 {
        Arc::make_mut(&mut again).undo().unwrap().unwrap();
    }
    assert!(!again.can_undo());
    assert_eq!(again.doc().plans[&id].body["seed"], 5);
    store.save(&again).unwrap();
    let (mut store, mut third) = PlanStore::open(tmp.path()).unwrap();
    assert_eq!(third.doc(), again.doc());
    let rev = third.doc().plans[&id].rev + 1;
    third
        .apply_with_note(edit(&id, rev, 77), Author::Human, "seed", note("続き"))
        .unwrap();
    store.save(&third).unwrap();
    let (_, fourth) = PlanStore::open(tmp.path()).unwrap();
    assert_eq!(fourth.doc(), third.doc());
    assert_eq!(fourth.history().len(), 1);
}

#[test]
fn stopping_in_the_middle_of_folding_loses_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut store, mut s, id) = edited(tmp.path(), 11);
    let history = tmp.path().join(PLANS_HISTORY_FILE);
    let before = fs::read(&history).unwrap();
    assert!(store.maybe_compact_with(&mut s, SMALL, |_| false).unwrap());
    // 起点を書いた後、履歴を書き直す前に止まった
    fs::write(&history, &before).unwrap();
    let (mut store, mut again) = PlanStore::open(tmp.path()).unwrap();
    assert_eq!(again.doc(), s.doc());
    assert_eq!(again.history().applied(), s.history().applied());
    let orphan = format!("{PLANS_HISTORY_FILE}.orphan");
    assert!(!tmp.path().join(orphan).exists());
    // 履歴のファイルも直っていて、続けられる
    assert_eq!(read_entries(tmp.path()).unwrap().len(), 4);
    again
        .apply_with_note(edit(&id, 13, 50), Author::Human, "seed", note("続き"))
        .unwrap();
    store.save(&again).unwrap();
    let (_, third) = PlanStore::open(tmp.path()).unwrap();
    assert_eq!(third.doc(), again.doc());
    assert_eq!(third.history().len(), 5);
}

#[test]
fn a_failed_folding_keeps_the_memory_and_the_files_as_they_were() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut store, mut s, id) = edited(tmp.path(), 11);
    // 起点を書けない(同じ名前のフォルダがある)
    let base = tmp.path().join(PLANS_BASE_FILE);
    fs::create_dir(&base).unwrap();
    assert!(store.maybe_compact_with(&mut s, SMALL, |_| false).is_err());
    assert_eq!(s.history().len(), 12);
    assert_eq!(read_entries(tmp.path()).unwrap().len(), 12);
    fs::remove_dir(&base).unwrap();
    // 次の変更は普通に保存でき、開き直せる
    Arc::make_mut(&mut s)
        .apply_with_note(edit(&id, 13, 50), Author::Human, "seed", note("続き"))
        .unwrap();
    store.save(&s).unwrap();
    let (_, again) = PlanStore::open(tmp.path()).unwrap();
    assert_eq!(again.doc(), s.doc());
    assert_eq!(again.history().len(), 13);
}

#[test]
fn a_heavy_history_is_folded_by_size() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut store, mut s, _) = edited(tmp.path(), 19);
    let path = tmp.path().join(PLANS_HISTORY_FILE);
    let size = fs::metadata(&path).unwrap().len();
    let limits = |bytes| PlanLimits {
        at: 1000,
        keep: 500,
        bytes,
    };
    assert!(!store
        .maybe_compact_with(&mut s, limits(size), |_| false)
        .unwrap());
    assert!(store
        .maybe_compact_with(&mut s, limits(size - 1), |_| false)
        .unwrap());
    let left = fs::metadata(&path).unwrap().len();
    assert!(left <= size / 2 && left > size / 4, "{size} → {left}");
    let (_, again) = PlanStore::open(tmp.path()).unwrap();
    assert_eq!(again.doc(), s.doc());
    assert_eq!(again.history().applied(), s.history().applied());
}

#[test]
fn changes_paired_with_a_song_edit_are_kept_while_the_song_can_undo_them() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut store, mut s, id) = edited(tmp.path(), 4);
    let song = glaux_core::EntryId::new();
    let paired = EntryNote {
        song_entry: Some(song.clone()),
        ..note("採用")
    };
    let m = Arc::make_mut(&mut s);
    m.apply_with_note(edit(&id, 6, 100), Author::Human, "採用", paired)
        .unwrap();
    for k in 0..8 {
        m.apply_with_note(edit(&id, 7 + k, k), Author::Human, "seed", note("試す"))
            .unwrap();
    }
    store.save(&s).unwrap();
    // 曲の側でまだ取り消せる: 一組の項目から後ろを残す
    assert!(store
        .maybe_compact_with(&mut s, SMALL, |e| *e == song)
        .unwrap());
    assert_eq!(s.history().len(), 9);
    assert_eq!(s.history().applied()[0].label, "採用");
    // 目安を大きく超えたら、一組でも畳む
    let m = Arc::make_mut(&mut s);
    for k in 0..40 {
        m.apply_with_note(edit(&id, 15 + k, k), Author::Human, "seed", note("試す"))
            .unwrap();
    }
    store.save(&s).unwrap();
    assert!(store
        .maybe_compact_with(&mut s, SMALL, |e| *e == song)
        .unwrap());
    assert_eq!(s.history().len(), 4);
    let (_, again) = PlanStore::open(tmp.path()).unwrap();
    assert_eq!(again.doc(), s.doc());
}

#[test]
fn a_broken_history_is_set_aside_and_plans_json_becomes_the_start() {
    let tmp = tempfile::tempdir().unwrap();
    let id = PlanId::new();
    let (mut store, mut s) = PlanStore::open(tmp.path()).unwrap();
    s.apply_with_note(
        PlanCommand::Create {
            plan: plan(&id, "a"),
        },
        Author::Human,
        "作る",
        note("x"),
    )
    .unwrap();
    s.apply_with_note(edit(&id, 2, 5), Author::Human, "seed", note("y"))
        .unwrap();
    store.save(&s).unwrap();
    for round in 1..=2 {
        // 途中の行が壊れている
        let path = tmp.path().join(PLANS_HISTORY_FILE);
        fs::write(&path, "garbage\n{}\n").unwrap();
        let (mut store2, mut again) = PlanStore::open(tmp.path()).unwrap();
        assert_eq!(again.doc(), s.doc(), "round {round}");
        assert!(again.history().applied().is_empty());
        assert!(tmp.path().join(PLANS_BASE_FILE).exists());
        let orphan = if round == 1 {
            format!("{PLANS_HISTORY_FILE}.orphan")
        } else {
            format!("{PLANS_HISTORY_FILE}.orphan.2")
        };
        assert!(tmp.path().join(&orphan).exists(), "round {round}");
        // 起点から続けられる
        again
            .apply_with_note(edit(&id, 3, 7), Author::Human, "seed", note("z"))
            .unwrap();
        store2.save(&again).unwrap();
        let (_, third) = PlanStore::open(tmp.path()).unwrap();
        assert_eq!(third.doc(), again.doc());
        assert_eq!(third.history().applied().len(), 1);
        s = again;
    }
}
