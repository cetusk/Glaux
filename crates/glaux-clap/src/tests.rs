//! 実プラグインを使うテスト。環境変数 `GLAUX_TEST_CLAP` に音源プラグインの `.clap`
//! (例: Surge XT)を指定したときだけ動く(無ければ何もせず成功扱い)。

use super::*;

fn test_plugin() -> Option<PathBuf> {
    let p = PathBuf::from(std::env::var_os("GLAUX_TEST_CLAP")?);
    p.exists().then_some(p)
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
}

#[test]
fn scan_finds_nothing_in_empty_dir() {
    let tmp = std::env::temp_dir().join("glaux-clap-empty");
    let _ = std::fs::create_dir_all(&tmp);
    assert!(scan(&[tmp], None).is_empty());
}

// ---- 走査の覚え ----

/// にせのプラグイン(中身の文字を名前と ID にする)。`bad` で始まるものは読めない。調べた回数を数える
struct FakeProbe(usize);

impl FakeProbe {
    fn scan(&mut self, dir: &Path, cache: Option<&Path>) -> Vec<String> {
        let list = scan::scan_with(&[dir.to_owned()], cache, &mut |path| {
            self.0 += 1;
            let file = scan_cache::FileKey::of(path);
            let text = std::fs::read_to_string(path).map_err(|e| ClapError::Load(e.to_string()))?;
            if text.starts_with("bad") {
                return Err(ClapError::Load("壊れている".into()));
            }
            Ok(scan_cache::Probed {
                plugins: text
                    .split(',')
                    .map(|n| PluginInfo {
                        id: format!("test.{n}"),
                        name: n.to_owned(),
                        vendor: "作者 \"A\"".into(),
                        version: "1.0".into(),
                        path: path.to_owned(),
                        features: vec!["instrument".into(), "synthesizer".into()],
                    })
                    .collect(),
                file,
            })
        });
        for p in &list {
            assert_eq!(p.vendor, "作者 \"A\"");
            assert!(p.is_instrument() && p.path.starts_with(dir));
        }
        list.into_iter().map(|p| p.name).collect()
    }

    /// 前に聞いてから調べた回数
    fn count(&mut self) -> usize {
        std::mem::take(&mut self.0)
    }
}

#[test]
fn an_unchanged_plugin_is_never_loaded_again() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("plugins");
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    // まだ無いフォルダでも作って書く
    let cache = tmp.path().join("a").join("b").join("plugins-scan.json");
    std::fs::write(dir.join("one.clap"), "alpha,beta").unwrap();
    std::fs::write(dir.join("sub").join("two.vst3"), "gamma").unwrap();

    let mut p = FakeProbe(0);
    assert_eq!(p.scan(&dir, Some(&cache)), ["alpha", "beta", "gamma"]);
    assert_eq!(p.count(), 2, "最初は全部調べる");
    let written = std::fs::metadata(&cache).unwrap().modified().unwrap();
    for _ in 0..3 {
        assert_eq!(p.scan(&dir, Some(&cache)), ["alpha", "beta", "gamma"]);
    }
    assert_eq!(p.count(), 0, "変わっていなければ 1 つも読み込まない");
    assert_eq!(
        std::fs::metadata(&cache).unwrap().modified().unwrap(),
        written,
        "変わらなければ書き直さない"
    );
    // 一時ファイルを残さない
    assert_eq!(
        std::fs::read_dir(cache.parent().unwrap()).unwrap().count(),
        1
    );
    // 覚えない走査は毎回調べる
    p.scan(&dir, None);
    p.scan(&dir, None);
    assert_eq!(p.count(), 4);
}

#[test]
fn updated_added_and_removed_plugins_are_noticed() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("plugins");
    std::fs::create_dir_all(&dir).unwrap();
    let cache = tmp.path().join("plugins-scan.json");
    let (one, two, three) = (dir.join("1.clap"), dir.join("2.clap"), dir.join("3.clap"));
    std::fs::write(&one, "aaa").unwrap();
    std::fs::write(&two, "bbb").unwrap();
    let mut p = FakeProbe(0);
    p.scan(&dir, Some(&cache));
    assert_eq!(p.count(), 2);

    // 大きさが変わった
    std::fs::write(&one, "aaaa").unwrap();
    assert_eq!(p.scan(&dir, Some(&cache)), ["aaaa", "bbb"]);
    assert_eq!(p.count(), 1, "変わったものだけ調べる");

    // 大きさは同じで、更新時刻だけ変わった(過去へ戻った場合も)
    std::fs::write(&two, "BBB").unwrap();
    let f = std::fs::File::options().write(true).open(&two).unwrap();
    f.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(86_400))
        .unwrap();
    drop(f);
    assert_eq!(p.scan(&dir, Some(&cache)), ["aaaa", "BBB"]);
    assert_eq!(p.count(), 1);

    // 増えた
    std::fs::write(&three, "ccc").unwrap();
    assert_eq!(p.scan(&dir, Some(&cache)), ["aaaa", "BBB", "ccc"]);
    assert_eq!(p.count(), 1);

    // 減った(覚えからも消える)
    std::fs::remove_file(&one).unwrap();
    assert_eq!(p.scan(&dir, Some(&cache)), ["BBB", "ccc"]);
    assert_eq!(p.count(), 0);
    assert!(!std::fs::read_to_string(&cache).unwrap().contains("aaaa"));

    // 読めないものは覚えず、次もまた試す
    std::fs::write(&one, "bad").unwrap();
    assert_eq!(p.scan(&dir, Some(&cache)), ["BBB", "ccc"]);
    assert_eq!(p.scan(&dir, Some(&cache)), ["BBB", "ccc"]);
    assert_eq!(p.count(), 2);
}

#[test]
fn a_broken_or_foreign_cache_only_means_scanning_again() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("plugins");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("1.clap"), "aaa").unwrap();
    let cache = tmp.path().join("plugins-scan.json");
    let mut p = FakeProbe(0);
    p.scan(&dir, Some(&cache));
    p.count();
    let good = std::fs::read_to_string(&cache).unwrap();
    let broken = [
        String::new(),
        "{".into(),
        "null".into(),
        "[1, 2, 3]".into(),
        good[..good.len() / 2].to_owned(),
        // 版が違う・ほかの種類の CPU のもの
        good.replacen("\"format\": 1", "\"format\": 999", 1),
        good.replacen(std::env::consts::ARCH, "other", 1),
    ];
    for text in broken {
        assert_ne!(text, good);
        std::fs::write(&cache, &text).unwrap();
        assert_eq!(p.scan(&dir, Some(&cache)), ["aaa"], "{text}");
        assert_eq!(p.count(), 1, "調べ直す: {text}");
        // 書き直してあるので、次は調べない
        assert_eq!(p.scan(&dir, Some(&cache)), ["aaa"]);
        assert_eq!(p.count(), 0);
    }
    // 文字として読めない中身でも
    std::fs::write(&cache, [0xff, 0xfe, 0x00]).unwrap();
    assert_eq!(p.scan(&dir, Some(&cache)), ["aaa"]);
    assert_eq!(p.count(), 1);
    // 書けない場所(フォルダと同じ名前)でも一覧は返る
    assert_eq!(p.scan(&dir, Some(&dir)), ["aaa"]);
}

/// 読み込み済みの DLL から読んだ(= 今のファイルとは限らない)記述子は覚えない
#[test]
fn descriptors_of_a_replaced_file_are_not_remembered() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("1.clap");
    let cache = tmp.path().join("plugins-scan.json");
    std::fs::write(&file, "old").unwrap();
    let old = scan_cache::FileKey::of(&file);
    std::fs::write(&file, "newer").unwrap();
    let mut probes = 0;
    for _ in 0..2 {
        scan::scan_with(&[tmp.path().to_owned()], Some(&cache), &mut |_| {
            probes += 1;
            Ok(scan_cache::Probed {
                plugins: vec![],
                file: old.clone(),
            })
        });
    }
    assert_eq!(probes, 2);
}

/// 本物のプラグイン(`GLAUX_TEST_CLAP`): 覚えから返した一覧は、読み込んで調べた一覧と同じ
#[test]
fn a_real_plugin_comes_back_from_the_cache_unchanged() {
    let Some(path) = test_plugin() else {
        return;
    };
    let tmp = tempfile::tempdir().unwrap();
    let cache = tmp.path().join("plugins-scan.json");
    let dir = path.parent().unwrap().to_owned();
    let first = scan(std::slice::from_ref(&dir), Some(&cache));
    assert!(!first.is_empty());
    let again = scan::scan_with(&[dir], Some(&cache), &mut |p| {
        panic!("読み込もうとした: {}", p.display())
    });
    assert_eq!(first, again);
}

#[test]
fn instrument_plays_notes_and_restores_state() {
    let Some(path) = test_plugin() else {
        eprintln!("GLAUX_TEST_CLAP が未設定のためスキップ");
        return;
    };
    let list = describe(&path).expect("記述子を読める");
    let info = list
        .iter()
        .find(|p| p.is_instrument())
        .expect("音源プラグインが入っている");
    eprintln!(
        "テスト対象: {} ({}) {:?}",
        info.name, info.id, info.features
    );

    let mut plugin = ClapPlugin::new(&path, &info.id).expect("生成できる");
    let state = plugin.save_state().expect("状態を保存できる");
    assert!(!state.is_empty());

    let mut proc = plugin.activate(48_000.0).expect("起動できる");
    assert!(proc.accepts_notes());
    // 別スレッド(オーディオスレッド役)で鳴らす
    let (proc, loud, quiet) = std::thread::spawn(move || {
        proc.process(1024, &[]);
        let quiet = rms(proc.output().unwrap().0);
        proc.process(
            1024,
            &[NoteMsg::On {
                time: 0,
                key: 60,
                velocity: 0.9,
                note_id: None,
            }],
        );
        let mut loud = 0.0f32;
        for _ in 0..10 {
            proc.process(1024, &[]);
            loud = loud.max(rms(&proc.output().unwrap().0[..1024]));
        }
        proc.process(1024, &[NoteMsg::AllOff { time: 0 }]);
        (proc, loud, quiet)
    })
    .join()
    .unwrap();
    assert!(!proc.has_failed());
    assert!(quiet < 1e-4, "ノート前は無音: {quiet}");
    assert!(loud > 1e-3, "ノートで音が出る: {loud}");
    plugin.deactivate(proc);

    // 状態を戻せる(同じ状態を読み込んで保存し直しても壊れない)
    plugin.load_state(&state).expect("状態を戻せる");
    let again = plugin.save_state().unwrap();
    assert!(!again.is_empty());
}

#[test]
fn params_are_listed_and_set_by_events() {
    let Some(path) = test_plugin() else {
        eprintln!("GLAUX_TEST_CLAP が未設定のためスキップ");
        return;
    };
    let info = describe(&path)
        .unwrap()
        .into_iter()
        .find(|p| p.is_instrument())
        .unwrap();
    let mut plugin = ClapPlugin::new(&path, &info.id).unwrap();
    let params = plugin.param_infos();
    let visible: Vec<&ParamInfo> = params
        .iter()
        .filter(|p| p.automatable && !p.hidden && !p.readonly)
        .collect();
    eprintln!(
        "パラメータ {} 個(操作できるもの {} 個)",
        params.len(),
        visible.len()
    );
    assert!(!visible.is_empty());
    for p in visible.iter().take(8) {
        eprintln!(
            "  {} / {} [{}..{}] 既定 {} stepped={}",
            p.module, p.name, p.min, p.max, p.default, p.stepped
        );
    }
    // 連続値のパラメータを 1 つ選び、今と違う端の値にする
    let target = visible
        .iter()
        .find(|p| !p.stepped && p.max > p.min)
        .expect("連続値のパラメータがある");
    eprintln!(
        "対象: {} / {} [{}..{}] 既定 {}",
        target.module, target.name, target.min, target.max, target.default
    );
    let before = plugin.param_values(&[target.id]);
    assert_eq!(before.len(), 1);
    eprintln!("変更前: {:?}", before[0]);

    let mut proc = plugin.activate(48_000.0).unwrap();
    let min = if (before[0].1 - target.min).abs() < 1e-6 {
        target.max
    } else {
        target.min
    };
    let id = target.id;
    let proc = std::thread::spawn(move || {
        proc.process(
            256,
            &[NoteMsg::Param {
                time: 0,
                id,
                value: min,
            }],
        );
        proc.process(256, &[]);
        proc
    })
    .join()
    .unwrap();
    let after = plugin.param_values(&[target.id]);
    eprintln!("変更後: {:?}", after[0]);
    assert!((after[0].1 - min).abs() < 1e-6, "イベントで値が変わる");
    plugin.deactivate(proc);
}

/// `GLAUX_TEST_CLAP_PRESET` にプリセットファイル(Surge XT なら .fxp)を指定したときだけ動く。
#[test]
fn preset_file_loads_and_changes_params() {
    let (Some(path), Some(preset)) = (
        test_plugin(),
        std::env::var_os("GLAUX_TEST_CLAP_PRESET").map(PathBuf::from),
    ) else {
        eprintln!("GLAUX_TEST_CLAP / GLAUX_TEST_CLAP_PRESET が未設定のためスキップ");
        return;
    };
    let info = describe(&path)
        .unwrap()
        .into_iter()
        .find(|p| p.is_instrument())
        .unwrap();
    let mut plugin = ClapPlugin::new(&path, &info.id).unwrap();
    assert!(plugin.can_load_presets());
    let ids: Vec<u32> = plugin
        .param_infos()
        .iter()
        .filter(|p| p.automatable && !p.hidden)
        .map(|p| p.id)
        .collect();
    let before = plugin.param_values(&ids);
    let state_before = plugin.save_state().unwrap();
    plugin
        .load_preset_file(&preset, None)
        .expect("プリセットを読み込める");
    let after = plugin.param_values(&ids);
    let changed = before
        .iter()
        .zip(&after)
        .filter(|(a, b)| (a.1 - b.1).abs() > 1e-9)
        .count();
    eprintln!("プリセットで {changed} 個のつまみが変わった");
    assert!(changed > 0);
    assert_ne!(state_before, plugin.save_state().unwrap());
}

#[test]
fn presets_are_listed_and_loaded_by_id() {
    let Some(path) = test_plugin() else {
        eprintln!("GLAUX_TEST_CLAP が未設定のためスキップ");
        return;
    };
    let info = describe(&path)
        .unwrap()
        .into_iter()
        .find(|p| p.is_instrument())
        .unwrap();
    let list = list_presets(&path, &info.id).expect("一覧を作れる");
    for p in &list {
        eprintln!(
            "[{}] {} / {} ({:?}) by {:?}",
            p.collection,
            p.category,
            p.name,
            p.id(),
            p.creators
        );
    }
    // 置いてあれば(サンドボックスではユーザーフォルダにテスト用のパッチを置いている)読み込める
    let Some(first) = list.first() else {
        eprintln!("プリセットが見つからないため読み込みは確認しない");
        return;
    };
    assert!(!first.name.is_empty());
    let (loc, key) = PresetEntry::parse_id(&first.id());
    assert_eq!(loc, first.location);
    let mut plugin = ClapPlugin::new(&path, &info.id).unwrap();
    plugin
        .load_preset(&loc, key.as_deref())
        .expect("一覧の ID で読み込める");
}

/// エフェクトプラグイン(`GLAUX_TEST_CLAP_FX`、例: Surge XT Effects)に音を通す。
#[test]
fn effect_processes_input_audio() {
    let Some(path) = std::env::var_os("GLAUX_TEST_CLAP_FX").map(PathBuf::from) else {
        eprintln!("GLAUX_TEST_CLAP_FX が未設定のためスキップ");
        return;
    };
    let list = describe(&path).expect("記述子を読める");
    for p in &list {
        eprintln!("{} ({}) {:?}", p.name, p.id, p.features);
    }
    let info = list
        .iter()
        .find(|p| p.is_effect())
        .expect("エフェクトが入っている");
    match list_presets(&path, &info.id) {
        Ok(ps) => eprintln!(
            "プリセット {} 個: {:?}",
            ps.len(),
            ps.iter()
                .take(8)
                .map(|p| (&p.category, &p.name))
                .collect::<Vec<_>>()
        ),
        Err(e) => eprintln!("プリセットなし: {e}"),
    }
    mark_main_thread();
    let mut plugin = ClapPlugin::new(&path, &info.id).expect("生成できる");
    let infos = plugin.param_infos();
    let ids: Vec<u32> = infos.iter().map(|p| p.id).collect();
    for (p, (_, v, t)) in infos.iter().zip(plugin.param_values(&ids)) {
        eprintln!("  {} {} [{}..{}] = {v} ({t})", p.id, p.name, p.min, p.max);
    }
    let mut proc = plugin.activate(48_000.0).expect("起動できる");
    assert!(proc.accepts_audio());
    let n = 512;
    let mut out_rms = 0.0;
    let mut in_rms = 0.0;
    for b in 0..40 {
        let (l, r) = proc.input_mut().expect("入力がある");
        for (i, v) in l[..n].iter_mut().enumerate() {
            let t = (b * n + i) as f32 / 48_000.0;
            *v = (std::f32::consts::TAU * 440.0 * t).sin() * 0.3;
        }
        let copy: Vec<f32> = l[..n].to_vec();
        if let Some(r) = r {
            r[..n].copy_from_slice(&copy);
        }
        in_rms = rms(&copy);
        proc.process(n, &[]);
        let (ol, _) = proc.output().unwrap();
        out_rms = rms(&ol[..n]);
    }
    eprintln!("入力 RMS {in_rms:.4} → 出力 RMS {out_rms:.4}");
    assert!(out_rms > 0.001, "エフェクトを通った音が出る");
    proc.stop();
    plugin.deactivate(proc);
}

/// 眠り(Sleep)と再起動(遅延の変化)の扱い。環境変数 `GLAUX_TEST_CLAP_SLEEPY` に、次のようにふるまう
/// テスト用のステレオのエフェクトを指定したときだけ動く:
/// 出力 = 入力 + 0.001、入力が無音なら Sleep を返す、遅延 = 10 × 起動した回数、最初の process で再起動を頼む
#[test]
fn sleeping_plugin_is_skipped_and_restart_rereads_latency() {
    let Some(path) = std::env::var_os("GLAUX_TEST_CLAP_SLEEPY").map(PathBuf::from) else {
        eprintln!("GLAUX_TEST_CLAP_SLEEPY が未設定のためスキップ");
        return;
    };
    let list = describe(&path).expect("記述子を読める");
    let id = list[0].id.clone();
    let mut plugin = ClapPlugin::new(&path, &id).expect("生成できる");
    let proc = plugin.activate(48_000.0).expect("起動できる");
    assert_eq!(proc.latency(), 10);
    let (proc, first, skipped, woke) = std::thread::spawn(move || {
        let mut proc = proc;
        let run = |proc: &mut ClapProcessor, v: f32| {
            let (l, r) = proc.input_mut().unwrap();
            l[..256].fill(v);
            if let Some(r) = r {
                r[..256].fill(v);
            }
            proc.process(256, &[]);
            proc.output().unwrap().0[0]
        };
        // 無音: 1 回目は処理される(+0.001)が Sleep を返す → 2 回目は呼ばれない(無音のまま)
        let first = run(&mut proc, 0.0);
        let skipped = run(&mut proc, 0.0);
        // 音が来たら起きる
        let woke = run(&mut proc, 0.5);
        (proc, first, skipped, woke)
    })
    .join()
    .unwrap();
    assert!((first - 0.001).abs() < 1e-6, "最初は処理される: {first}");
    assert_eq!(skipped, 0.0, "眠っている間は呼ばない");
    assert!((woke - 0.501).abs() < 1e-6, "音が来たら起きる: {woke}");
    // 再起動を頼まれていて、起動し直すと遅延を読み直す
    assert!(plugin.take_restart_requested());
    assert!(!plugin.take_restart_requested(), "読むと消える");
    plugin.deactivate(proc);
    let proc = plugin.activate(48_000.0).expect("起動し直せる");
    assert_eq!(proc.latency(), 20);
    plugin.deactivate(proc);
}

/// 外部サイドチェインの入力(2 番目の入力ポート)にキーが届き、キーに音がある間は眠らない(`GLAUX_TEST_CLAP_SLEEPY`)
#[test]
fn the_second_input_port_receives_the_sidechain() {
    let Some(path) = std::env::var_os("GLAUX_TEST_CLAP_SLEEPY").map(PathBuf::from) else {
        eprintln!("GLAUX_TEST_CLAP_SLEEPY が未設定のためスキップ");
        return;
    };
    let id = describe(&path).expect("記述子を読める")[0].id.clone();
    let mut plugin = ClapPlugin::new(&path, &id).expect("生成できる");
    assert!(plugin.has_sidechain());
    let proc = plugin.activate(48_000.0).expect("起動できる");
    let (proc, out) = std::thread::spawn(move || {
        let mut proc = proc;
        assert!(proc.has_sidechain());
        let mut run = |v: f32, key: f32| {
            let fill = |(l, r): (&mut [f32], Option<&mut [f32]>), v: f32| {
                l[..256].fill(v);
                if let Some(r) = r {
                    r[..256].fill(v);
                }
            };
            fill(proc.input_mut().unwrap(), v);
            fill(proc.sidechain_input_mut().unwrap(), key);
            proc.process(256, &[]);
            proc.output().unwrap().0[0]
        };
        let out = [
            run(0.5, 0.0),
            run(0.5, 0.45),
            run(0.0, 0.0),
            run(0.0, 0.0),
            run(0.0, 0.45),
        ];
        (proc, out)
    })
    .join()
    .unwrap();
    for (got, want) in out.iter().zip([0.501, 0.051, 0.001, 0.0, 0.001]) {
        assert!((got - want).abs() < 1e-6, "{out:?}");
    }
    plugin.deactivate(proc);
}

/// ホストが曲の進み具合(テンポ・再生中)をプラグインへ渡す。`GLAUX_TEST_CLAP_SLEEPY` のテスト用エフェクトは、
/// 受け取ったテンポ × 1e-6(再生中ならさらに 1e-5)を出力に足す
#[test]
fn transport_reaches_the_plugin() {
    let Some(path) = std::env::var_os("GLAUX_TEST_CLAP_SLEEPY").map(PathBuf::from) else {
        eprintln!("GLAUX_TEST_CLAP_SLEEPY が未設定のためスキップ");
        return;
    };
    let id = describe(&path).expect("記述子を読める")[0].id.clone();
    let mut plugin = ClapPlugin::new(&path, &id).expect("生成できる");
    let proc = plugin.activate(48_000.0).expect("起動できる");
    let (proc, none, stopped, playing) = std::thread::spawn(move || {
        let mut proc = proc;
        let run = |proc: &mut ClapProcessor, t: Option<HostTransport>| {
            proc.set_transport(t);
            let (l, r) = proc.input_mut().unwrap();
            l[..256].fill(0.5);
            if let Some(r) = r {
                r[..256].fill(0.5);
            }
            proc.process(256, &[]);
            proc.output().unwrap().0[0]
        };
        let t = HostTransport {
            playing: false,
            tempo: 128.0,
            beats: 0.0,
            seconds: 0.0,
            numerator: 4,
            denominator: 4,
            bar_start: 0.0,
            bar_number: 0,
            loop_beats: None,
            loop_seconds: None,
            sample_rate: 48_000.0,
        };
        let none = run(&mut proc, None);
        let stopped = run(&mut proc, Some(t));
        let playing = run(&mut proc, Some(HostTransport { playing: true, ..t }));
        (proc, none, stopped, playing)
    })
    .join()
    .unwrap();
    assert!(
        (none - 0.501).abs() < 1e-6,
        "渡さなければ足されない: {none}"
    );
    assert!(
        (stopped - (0.501 + 128e-6)).abs() < 2e-7,
        "テンポが届く: {stopped}"
    );
    assert!(
        (playing - (0.501 + 128e-6 + 1e-5)).abs() < 2e-7,
        "再生中が届く: {playing}"
    );
    plugin.deactivate(proc);
}

/// 非破壊の変調(ParamMod): 値と変調を分けて届け、値は変調で変わらない。テスト用エフェクトの `probe`(id 7)は
/// 出力に 値 × 0.01 + 変調 × 0.1 + 1 音ごとの変調 × 1.0 を足す
#[test]
fn param_mod_reaches_the_plugin_without_changing_the_value() {
    let Some(path) = std::env::var_os("GLAUX_TEST_CLAP_SLEEPY").map(PathBuf::from) else {
        eprintln!("GLAUX_TEST_CLAP_SLEEPY が未設定のためスキップ");
        return;
    };
    let id = describe(&path).expect("記述子を読める")[0].id.clone();
    let mut plugin = ClapPlugin::new(&path, &id).expect("生成できる");
    let info = plugin.param_infos();
    let probe = info.iter().find(|i| i.id == 7).expect("probe がある");
    assert!(probe.modulatable && probe.per_note);
    let proc = plugin.activate(48_000.0).expect("起動できる");
    assert!(proc.can_modulate(7) && proc.can_modulate_per_note(7));
    assert!(!proc.can_modulate(8));
    let (proc, base, value, modded, per_note) = std::thread::spawn(move || {
        let mut proc = proc;
        let run = |proc: &mut ClapProcessor, msgs: &[NoteMsg]| {
            let (l, r) = proc.input_mut().unwrap();
            l[..256].fill(0.5);
            if let Some(r) = r {
                r[..256].fill(0.5);
            }
            proc.process(256, msgs);
            proc.output().unwrap().0[255]
        };
        let base = run(&mut proc, &[]);
        let value = run(
            &mut proc,
            &[NoteMsg::Param {
                time: 0,
                id: 7,
                value: 0.5,
            }],
        );
        let modded = run(
            &mut proc,
            &[NoteMsg::ParamMod {
                time: 0,
                id: 7,
                amount: 0.2,
                note: None,
            }],
        );
        let per_note = run(
            &mut proc,
            &[
                NoteMsg::ParamMod {
                    time: 0,
                    id: 7,
                    amount: 0.03,
                    note: Some((60, 5)),
                },
                // 変調できないパラメータへの変調は送らない
                NoteMsg::ParamMod {
                    time: 0,
                    id: 8,
                    amount: 1.0,
                    note: None,
                },
            ],
        );
        (proc, base, value, modded, per_note)
    })
    .join()
    .unwrap();
    assert!(
        (value - base - 0.005).abs() < 1e-6,
        "値が届く: {base} → {value}"
    );
    assert!((modded - value - 0.02).abs() < 1e-6, "変調が届く: {modded}");
    assert!(
        (per_note - modded - 0.03).abs() < 1e-6,
        "1 音ごとの変調が届く: {per_note}"
    );
    // 値そのものは変調で変わらない
    let v = plugin.param_values(&[7]);
    assert!((v[0].1 - 0.5).abs() < 1e-6, "{v:?}");
    drop(proc);
}

// ---- VST3(環境変数 `GLAUX_TEST_VST3` に音源の `.vst3`、`GLAUX_TEST_VST3_FX` にエフェクトの `.vst3`) ----

fn test_vst3(var: &str) -> Option<PathBuf> {
    let p = PathBuf::from(std::env::var_os(var)?);
    p.exists().then_some(p)
}

#[test]
fn vst3_instrument_scans_plays_and_restores_state() {
    let Some(path) = test_vst3("GLAUX_TEST_VST3") else {
        eprintln!("GLAUX_TEST_VST3 が未設定のためスキップ");
        return;
    };
    // 走査で見つかる(バンドルのフォルダ)
    let found = scan(&[path.parent().unwrap().to_owned()], None);
    let info = found
        .iter()
        .find(|p| p.path == path && p.is_instrument())
        .expect("走査で音源が見つかる")
        .clone();
    eprintln!(
        "テスト対象: {} ({}) {:?}",
        info.name, info.id, info.features
    );
    assert!(crate::is_vst3_id(&info.id));
    // 標準の保存場所のプリセット(ユーザーが置いていれば出る)
    list_presets(&path, &info.id).expect("プリセットを調べられる");

    let mut plugin = ClapPlugin::new(&path, &info.id).expect("生成できる");
    assert!(plugin.is_vst3() && plugin.has_gui());
    let params = plugin.param_infos();
    let target = params
        .iter()
        .find(|p| p.automatable && !p.hidden && !p.readonly && !p.stepped)
        .expect("連続値のパラメータがある")
        .clone();
    eprintln!(
        "パラメータ {} 個。対象: {} 既定 {}",
        params.len(),
        target.name,
        target.default
    );
    let state = plugin.save_state().expect("状態を保存できる");
    assert!(state.starts_with(b"GV3S"));

    let mut proc = plugin.activate(48_000.0).expect("起動できる");
    assert!(proc.accepts_notes());
    let id = target.id;
    let to = if target.default > 0.5 { 0.0 } else { 1.0 };
    let (proc, loud, quiet, after) = std::thread::spawn(move || {
        proc.process(1024, &[]);
        let quiet = rms(proc.output().unwrap().0);
        proc.process(
            1024,
            &[
                NoteMsg::On {
                    time: 0,
                    key: 60,
                    velocity: 0.9,
                    note_id: Some(1),
                },
                NoteMsg::Param {
                    time: 0,
                    id,
                    value: to,
                },
            ],
        );
        let mut loud = 0.0f32;
        for _ in 0..10 {
            proc.process(1024, &[]);
            loud = loud.max(rms(&proc.output().unwrap().0[..1024]));
        }
        proc.process(1024, &[NoteMsg::AllOff { time: 0 }]);
        let mut after = 0.0f32;
        for _ in 0..200 {
            proc.process(1024, &[]);
            after = rms(&proc.output().unwrap().0[..1024]);
        }
        (proc, loud, quiet, after)
    })
    .join()
    .unwrap();
    assert!(!proc.has_failed());
    assert!(quiet < 1e-4, "ノート前は無音: {quiet}");
    assert!(loud > 1e-3, "ノートで音が出る: {loud}");
    assert!(after < loud * 0.1, "すべて離すと消える: {after}");
    eprintln!("遅延 {} サンプル", proc.latency());
    plugin.deactivate(proc);
    // 処理側へ送った値は、状態に入る
    let changed = plugin.save_state().unwrap();
    plugin.load_state(&changed).expect("状態を戻せる");
    let mut fresh = ClapPlugin::new(&path, &info.id).unwrap();
    fresh.load_state(&changed).unwrap();
    let v = fresh.param_values(&[id]);
    eprintln!("変更後の値(読み直したもの): {:?}", v);
    assert!((v[0].1 - to).abs() < 0.02, "{v:?}");
    // 元の状態に戻すと、元の値
    fresh.load_state(&state).unwrap();
    let v0 = fresh.param_values(&[id]);
    assert!((v0[0].1 - to).abs() > 0.1, "{v0:?}");
}

#[test]
fn vst3_effect_passes_audio() {
    let Some(path) = test_vst3("GLAUX_TEST_VST3_FX") else {
        eprintln!("GLAUX_TEST_VST3_FX が未設定のためスキップ");
        return;
    };
    let info = describe(&path)
        .expect("記述子を読める")
        .into_iter()
        .find(|p| p.is_effect())
        .expect("エフェクトが入っている");
    eprintln!(
        "テスト対象: {} ({}) {:?}",
        info.name, info.id, info.features
    );
    let mut plugin = ClapPlugin::new(&path, &info.id).expect("生成できる");
    let mut proc = plugin.activate(48_000.0).expect("起動できる");
    assert!(proc.accepts_audio());
    let (proc, out) = std::thread::spawn(move || {
        let mut out = 0.0f32;
        for b in 0..40 {
            let (l, r) = proc.input_mut().unwrap();
            for (i, s) in l[..512].iter_mut().enumerate() {
                *s = ((b * 512 + i) as f32 * 0.05).sin() * 0.5;
            }
            if let Some(r) = r {
                r[..512].copy_from_slice(&l[..512]);
            }
            proc.process(512, &[]);
            out = out.max(rms(&proc.output().unwrap().0[..512]));
        }
        (proc, out)
    })
    .join()
    .unwrap();
    assert!(out > 1e-3, "音が通る: {out}");
    plugin.deactivate(proc);
}

/// 音が消えて待ち時間を過ぎると処理を休み、次のノートですぐ鳴る(休む前と同じ大きさで)
#[test]
fn vst3_instrument_rests_in_silence_and_plays_again() {
    let Some(path) = test_vst3("GLAUX_TEST_VST3") else {
        eprintln!("GLAUX_TEST_VST3 が未設定のためスキップ");
        return;
    };
    let info = describe(&path)
        .expect("記述子を読める")
        .into_iter()
        .find(|p| p.is_instrument())
        .expect("音源が入っている");
    let mut plugin = ClapPlugin::new(&path, &info.id).expect("生成できる");
    let mut proc = plugin.activate(48_000.0).expect("起動できる");
    // 起動中に届いた「変わった」の知らせを片付ける(エンジンではプラグインのスレッドが回す)
    plugin.poll();
    let (proc, first, second, awake, resting) = std::thread::spawn(move || {
        let mut note = || {
            let on = NoteMsg::On {
                time: 0,
                key: 60,
                velocity: 0.9,
                note_id: Some(1),
            };
            let mut loud = 0.0f32;
            for b in 0..20 {
                proc.process(
                    480,
                    if b == 0 {
                        std::slice::from_ref(&on)
                    } else {
                        &[]
                    },
                );
                loud = loud.max(rms(&proc.output().unwrap().0[..480]));
            }
            proc.process(480, &[NoteMsg::AllOff { time: 0 }]);
            // 音の余韻が消えるのを待ってから、1 秒ずつ測る
            let mut secs = Vec::new();
            for _ in 0..20 {
                let t = std::time::Instant::now();
                for _ in 0..100 {
                    proc.process(480, &[]);
                }
                secs.push(t.elapsed());
            }
            (loud, secs)
        };
        // 起動直後の 1 音目だけは、休ませなくても立ち上がりの大きさが毎回変わる(Surge XT)ので比べない
        note();
        let (first, secs) = note();
        let (second, _) = note();
        (proc, first, second, secs[2], secs[19])
    })
    .join()
    .unwrap();
    eprintln!("1 秒ぶんの処理: 起きている間 {awake:?} / 休んでいる間 {resting:?}");
    assert!(first > 1e-3, "{first}");
    assert!((second / first - 1.0).abs() < 0.1, "{first} → {second}");
    assert!(resting < awake / 2, "{awake:?} → {resting:?}");
    plugin.deactivate(proc);
}

/// 変調は基準値を書き換えず、鳴らしながら保存した状態にも基準値が残る。プリセットのファイルも読み込める
#[test]
fn vst3_instrument_is_modulated_without_losing_its_values_and_loads_presets() {
    let Some(path) = test_vst3("GLAUX_TEST_VST3") else {
        eprintln!("GLAUX_TEST_VST3 が未設定のためスキップ");
        return;
    };
    let info = describe(&path)
        .expect("記述子を読める")
        .into_iter()
        .find(|p| p.is_instrument())
        .expect("音源が入っている");
    let mut plugin = ClapPlugin::new(&path, &info.id).expect("生成できる");
    let id = plugin
        .param_infos()
        .iter()
        .find(|p| p.modulatable && !p.hidden && !p.stepped)
        .expect("変調できるつまみがある")
        .id;
    let mut proc = plugin.activate(48_000.0).expect("起動できる");
    assert!(proc.can_modulate(id) && !proc.can_modulate_per_note(id));
    let mut run = |plugin: &mut ClapPlugin, notes: &[NoteMsg]| {
        proc.process(512, notes);
        for _ in 0..8 {
            std::thread::sleep(std::time::Duration::from_millis(10));
            plugin.poll();
            proc.process(512, &[]);
        }
    };
    let set = |value| NoteMsg::Param { time: 0, id, value };
    let modulate = |amount| NoteMsg::ParamMod {
        time: 0,
        id,
        amount,
        note: None,
    };
    let near = |p: &mut ClapPlugin, want: f64, what: &str| {
        let v = p.param_values(&[id])[0].1;
        assert!((v - want).abs() < 0.01, "{what}: {v}");
    };
    run(&mut plugin, &[set(0.4)]);
    near(&mut plugin, 0.4, "オートメーション");
    let state = plugin.save_state().unwrap();
    run(&mut plugin, &[modulate(0.3)]);
    near(&mut plugin, 0.4, "変調中");
    let modulated = plugin.save_state().unwrap();
    run(&mut plugin, &[set(0.2)]);
    near(&mut plugin, 0.2, "変調中のオートメーション");
    let mut fresh = ClapPlugin::new(&path, &info.id).unwrap();
    fresh.load_state(&modulated).unwrap();
    near(&mut fresh, 0.4, "変調中に保存した状態");

    // 保存した状態の音声の部分を、プリセットのファイルにして読み込む
    let comp = u32::from_le_bytes(state[4..8].try_into().unwrap()) as usize;
    let raw: Vec<u8> = (0..16)
        .map(|i| u8::from_str_radix(&info.id[5 + i * 2..7 + i * 2], 16).unwrap())
        .collect();
    let class = crate::vstpreset::class_id_text(&raw.try_into().unwrap(), cfg!(windows));
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("t.vstpreset");
    std::fs::write(
        &file,
        crate::vstpreset::build(&class, &[(b"Comp", &state[8..8 + comp])]),
    )
    .unwrap();
    plugin.load_preset_file(&file, None).expect("読み込める");
    run(&mut plugin, &[]);
    near(&mut plugin, 0.4, "プリセット");
    run(&mut plugin, &[modulate(0.0)]);
    near(&mut plugin, 0.4, "変調を外した後");
    plugin.deactivate(proc);
    let last = plugin.save_state().unwrap();
    let mut fresh = ClapPlugin::new(&path, &info.id).unwrap();
    fresh.load_state(&last).unwrap();
    near(&mut fresh, 0.4, "最後の状態");
}
