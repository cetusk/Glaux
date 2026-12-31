# AI 向け手引き: Glaux アドオン(GlauxPlayer)で曲とゲームを同期させる

このファイルは、ゲームのプロジェクトで作業する AI(Claude など)が `addons/glaux` を正しく使うための手引きです。
人間向けの説明は同じフォルダの `README.md` にあります(内容は一致しています)。

## 0. 前提(まず理解すること)

- **曲は Glaux(別アプリの DAW)で作られ、ゲームは読むだけ。** 曲は `.glaux` フォルダ
  (`project.json` と `audio/`)として `res://songs/` などに置かれている。
  **`project.json` を手で書き換えて曲を変えないこと。** 曲を変えたいときは人間に Glaux で直してもらう
  (曲をゲームの `songs/` の中で直接作っていれば保存と同時に反映される。別の場所の曲をコピーして
  使っている場合はコピーし直しが要る)
- `GlauxPlayer`(Node)が曲を鳴らし、**「いま聞こえている位置」の時計**として働く。敵の動き・予兆・判定は
  この時計を基準に作る。`Time.get_ticks_msec()` やフレームの `delta` の積算で拍を数えない(ずれる)
- 時刻の単位はすべて**秒(float)**、曲頭が 0。小節・拍は **1 始まり**
- テンポ・拍子は曲の途中で変わりうる。**`60.0 / bpm` で拍の長さを計算しない。** 拍の時刻は
  `get_beats()` / `get_time_of()` / `get_next_beat_time()` で取る
- 対応: Godot 4.3 以降、Windows。CLAP プラグイン(Surge XT 等)の音源のトラックはゲームでは鳴らない
  (`get_warnings()` に出る。人間に Glaux でそのトラックを「音声にする(フリーズ)」してもらう)
- **ゲームを書き出すには「プロジェクト設定 → プラグイン」で Glaux を有効にしておく**(曲のファイルを .pck に入れる。
  無効だと書き出したゲームで `load_song` が失敗する)。曲を `res://` の外や `.glaux` 以外の名前のフォルダに置かない

## 1. 導入の確認

1. `res://addons/glaux/glaux.gdextension` と `res://addons/glaux/bin/glaux_godot.dll` がある
2. エディタで `GlauxPlayer` をノードとして追加できる(できなければ拡張が読み込まれていない。エディタの再起動、
   DLL の有無、Godot の版を確認)
3. 曲フォルダに `project.json` がある。`load_song()` が true を返す(false なら `get_last_error()`)
4. 使うトラック名は `get_track_names()` で確認する。**推測で書かない**

## 2. API(正確な仕様)

### シグナル

```gdscript
signal beat(bar: int, beat: int, time: float)        # 拍の頭を通り過ぎた。time はその拍の本来の時刻(秒)
signal section(name: String, time: float)            # マーカー(「サビ」など)を通り過ぎた
signal note(track: String, pitch: int, velocity: int, time: float, duration: float)
                                                     # watch_track したトラックの音が鳴った(pitch は MIDI 番号)
signal note_ex(track: String, info: Dictionary)      # note と同時に、表情つき(info は get_notes の 1 要素と同じ)
signal song_finished()                               # 曲が余韻まで鳴り終わった(ループ中は出ない)
signal jumped(from: float, to: float)                # 再生位置が飛んだのが聞こえた(ループの折り返し・queue_section。秒)
```

- シグナルは `_process` の中で、前のフレームから今までに通り過ぎた出来事を**時刻順にまとめて**出す。
  **最大 1 フレーム遅れる**ので、正確さが要る処理は引数の `time` を使う(`get_song_time() - time` が遅れ)
- 再生開始・`seek` の位置ちょうどの出来事(曲頭の 1 拍目など)も出る。`seek` で飛ばした区間の出来事は出ない

### メソッド

| メソッド | 返り値 | 仕様 |
|---|---|---|
| `load_song(path: String)` | `bool` | `.glaux` フォルダのパス(例 `"res://songs/Stage1.glaux"`)。読むと停止状態。失敗理由は `get_last_error()` |
| `get_last_error()` | `String` | 直前の失敗理由 |
| `get_warnings()` | `PackedStringArray` | 読み込み時の注意(CLAP の音源は鳴らない・読めない音声や SoundFont・外したソロ等) |
| `get_load()` | `Dictionary` | 音の処理の重さ `{avg, max}`(前に呼んでから今までの %。100 に近いと途切れる) |
| `get_voice_count()` | `int` | いま鳴っている効果音の数(32 まで) |
| `play()` | − | 曲頭から再生 |
| `play_from(sec: float)` | − | `sec` 秒から再生 |
| `pause()` / `resume()` | − | 一時停止 / 続きから(`pause` → `play` は曲頭から) |
| `stop()` | − | 停止して曲頭へ |
| `seek(sec: float)` | − | 位置を移す(再生中ならそのまま続く) |
| `is_playing()` | `bool` | 再生中か(一時停止・停止・曲の終わりで false) |
| `get_song_time()` | `float` | いま聞こえている位置(秒)。出力の遅れを補正済み。再生中は単調増加。**再生直後は負になりうる** |
| `get_beat_position()` | `float` | 曲頭から何拍目か(小数。例 12.37)。`fmod(x, 1.0)` で拍の中の位置 0〜1 |
| `get_bar()` / `get_beat()` | `int` | いまの小節・小節内の拍(1 始まり) |
| `get_bpm()` | `float` | いまのテンポ |
| `get_next_beat_time()` | `float` | 次の拍の頭の時刻(秒)。無ければ -1 |
| `get_section()` | `String` | いまのマーカー名(無ければ空) |
| `get_time_of(bar: int, beat: int)` | `float` | その小節・拍の頭の時刻(秒)。範囲外なら -1 |
| `get_length()` | `float` | 曲の長さ(秒。最後のクリップ・マーカーまで。余韻は含まない) |
| `get_track_names()` | `PackedStringArray` | トラック名の一覧 |
| `watch_track(track: String)` / `unwatch_track(track)` | − | `note` シグナルを出すトラック(名前か `trk_...` の ID)。同名が複数なら先頭 |
| `get_notes(track: String, from: float, to: float)` | `Array` | `[from, to)` に始まる音。要素は `{time, duration, pitch, velocity, articulation, pitch_curve, glide_ms, vibrato}` の Dictionary。`articulation`: `""`(通常)/ `palm_mute` / `staccato` / `accent` / `vibrato` / `bend` / `legato` / `portamento` / `harmonic`。`pitch_curve`: しゃくり・こぶし・フォールなどの音程の動き `[[音の頭からの秒, セント], …]`(無ければ空。最初の点が負なら下から入る = しゃくり・スクープ)。`glide_ms`: 滑る時間(無ければ null)。`vibrato`: ノートにビブラートがあるか |
| `get_beats(from: float, to: float)` | `Array` | `[from, to)` の拍。要素は `{time, bar, beat, beats_in_bar}` |
| `get_sections()` | `Array` | マーカー全部。要素は `{time, name}` |
| `get_key()` | `Dictionary` | キー `{name, tonic(C=0..B=11), mode("major"/"minor"), confidence}`。ノートが無ければ空 |
| `get_chords()` | `Array` | 小節ごとのコード `{time, bar, chord}`(chord は "Am" / "G7" / "N.C." など。1 小節に 1 つの推定) |
| `get_chord_at(time: float)` | `String` | `time` 秒のコード名 |
| `get_chord_tones(time: float)` | `PackedInt32Array` | `time` 秒のコードの構成音のピッチクラス(C=0..B=11、ルートが先頭。N.C. は空) |
| `get_scale_pitch_classes()` | `PackedInt32Array` | キーのスケールの 7 音のピッチクラス(短調はナチュラルマイナー) |
| `snap_to_scale(pitch: int)` | `int` | MIDI 番号をスケールのいちばん近い音へ(同じ近さなら上) |
| `snap_to_chord(pitch: int, time: float)` | `int` | MIDI 番号を `time` 秒のコードの構成音のいちばん近い音へ(N.C. ならスケールへ) |
| `get_chord_note(time: float, index: int, base: int = 60)` | `int` | `time` 秒のコードの構成音を `base` 以上で下から数えた `index` 番目(使い切ったら +12、負なら下へ) |
| `get_scale_note(index: int, base: int = 60)` | `int` | スケールの音を `base` 以上で下から数えた `index` 番目 |
| `play_note(track: String, pitch: int, velocity: int = 100, duration: float = 0.2)` | `bool` | トラックの音源とエフェクトで 1 音をすぐ鳴らす(曲を再生していなくても鳴る)。鳴らせなければ false |
| `play_note_at(track: String, pitch: int, time: float, velocity: int = 100, duration: float = 0.2)` | `bool` | `time`(`sync_to` の曲の時刻。未設定なら自分の曲)に**聞こえるように**鳴らす。過ぎていればすぐ |
| `play_note_ex(track, pitch, velocity = 100, duration = 0.2, articulation = "", gesture = "", amount = 0.0, gesture_ms = 0.0)` | `bool` | 表情を付けて 1 音をすぐ鳴らす。`gesture`: `shakuri`(しゃくり)/ `scoop` / `plop` / `slide_in` / `bend` / `prebend_release` / `doit` / `fall` / `kobushi`(こぶし)/ `shake`。`amount` は深さ(セント)、`gesture_ms` は長さ(ms)、0 は既定。読めない名前は false |
| `play_note_ex_at(track, pitch, time, velocity = 100, duration = 0.2, articulation = "", gesture = "", amount = 0.0, gesture_ms = 0.0)` | `bool` | `play_note_ex` を時刻指定で(`time` は `play_note_at` と同じ) |
| `release_notes()` | − | 鳴らした音をすべて離す |
| `apply_gesture(track, gesture, from: float, to: float, target = "", amount = 0.0, gesture_ms = 0.0)` | `bool` | 曲の `from`〜`to` 秒に頭がある音に音程の表情を付ける(ゲームの中だけ。ファイルは変えない)。`target`: `phrase_start` / `phrase_end` / `leap_up` / `long` / `all`(`""` で表情ごとの既定)。付ける音が無ければ false |
| `set_tempo(bpm: float)` | `bool` | 曲全体のテンポ(ゲームの中だけ。途中のテンポの変化は消える。秒で指定したループ・予約は指定し直す) |
| `set_track_mute(track: String, mute: bool)` | `bool` | トラックを鳴らさない・鳴らす(音源ごと止まる。ゲームの中だけ) |
| `set_param(track: String, path: String, value)` | `bool` | つまみを変える(`device/cutoff` など。Glaux の list_params と同じパス。ゲームの中だけ) |
| `apply_command(json: String)` | `bool` | Glaux の Command の JSON をそのまま当てる(ゲームの中だけ)。失敗理由は `get_last_error()` |
| `set_loop_section(name: String)` | `bool` | マーカー `name` の区間(次のマーカーか曲の終わりの小節の頭まで)を繰り返す。無ければ false |
| `set_loop(from: float, to: float)` | − | 秒で区間を指定して繰り返す(`to > from`) |
| `clear_loop()` / `is_looping()` | − / `bool` | 繰り返しをやめる / 繰り返し中か |
| `queue_section(name: String, at: String = "bar", loop_it: bool = false)` | `bool` | マーカー `name` の区間の頭へ切り替える予約(1 つだけ。新しい予約で置き換わる)。`at`: `"beat"` 次の拍 / `"bar"` 次の小節の頭 / `"section"` 今の区間の終わり(ループ中はループの終わり)。`loop_it` が true なら切り替えた先を繰り返す。false で今のループの外へ出るならループを外す |
| `cancel_queued_section()` | − | 予約を取り消す(`seek` / `play_from` / `stop` でも消える) |
| `get_queued_section()` | `String` | 予約している切り替え先(無ければ空。切り替わったら空) |
| `set_track_volume_db(track: String, db: float, fade: float = 0.0)` | `bool` | トラックの追加の音量(曲の中の音量に足す。0 で元のまま、-80 以下で無音)。`fade` 秒かけて直線的に変える。曲のファイルは変えない |
| `get_track_volume_db(track: String)` | `float` | 追加の音量の今の値(フェード中は途中の値) |

### プロパティ

| プロパティ | 型 | 仕様 |
|---|---|---|
| `bus` | `StringName` | 出力バス(既定 `Master`)。**`load_song` の前に**設定する |
| `volume_db` | `float` | 音量(いつ変えても反映) |
| `latency_offset_ms` | `float` | 手動の遅れ補正。正で位置・シグナルが遅れる。プレイヤーが調整できる設定項目にする |
| `sync_to` | `GlauxPlayer` | `play_note_at` の `time` の基準にする BGM の `GlauxPlayer`(効果音用のプレイヤーに設定する) |

## 3. 実装パターン

### 3-1. 基本の組み立て

```gdscript
extends Node2D

@onready var music: GlauxPlayer = $GlauxPlayer

func _ready() -> void:
	if not music.load_song("res://songs/Stage1.glaux"):
		push_error("Glaux: " + music.get_last_error())
		return
	for w in music.get_warnings():
		push_warning("Glaux: " + w)
	music.watch_track("Kick")          # 監視は play の前に
	music.beat.connect(_on_beat)
	music.note.connect(_on_note)
	music.section.connect(_on_section)
	music.song_finished.connect(_on_song_finished)
	await get_tree().process_frame     # 起動直後の重いフレームを避けてから鳴らす(最初の拍が遅れない)
	music.play()
```

### 3-2. 拍に合わせて動く(シグナル駆動)

```gdscript
func _on_beat(bar: int, beat: int, time: float) -> void:
	if beat == 1:
		enemy.start_pattern(bar)       # 小節の頭で行動を切り替える
	enemy.step()                       # 毎拍の動き

func _on_note(track: String, pitch: int, velocity: int, time: float, duration: float) -> void:
	if track == "Kick":
		enemy.shoot(velocity / 127.0)  # キックの強さで弾の強さを変える
```

### 3-3. 拍の中で滑らかに動く(毎フレーム)

```gdscript
func _process(_delta: float) -> void:
	var b := music.get_beat_position()
	var phase := fmod(b, 1.0)                        # 拍の中の位置 0〜1
	enemy.scale = Vector2.ONE * (1.0 + 0.15 * pow(1.0 - phase, 3.0))   # 拍の頭で膨らむ
```

`get_beat_position()` は「聞こえている位置」なので、フレームの遅れに関係なく音と合う。
アニメーションはシグナルより毎フレームの位置で作る方がずれない。

### 3-4. 先読みして予兆を出す

```gdscript
const LEAD := 0.5   # 何秒前から予兆を出すか
var telegraphed := {}   # 同じ音に 2 回予兆を出さないため(time をキーにする)

func _process(_delta: float) -> void:
	var now := music.get_song_time()
	for n in music.get_notes("Kick", now, now + LEAD):
		if not telegraphed.has(n.time):
			telegraphed[n.time] = true
			enemy.telegraph(n.time - now)        # あと何秒で来るか
```

### 3-5. 読み込み時に譜面(攻撃パターン)を作る

```gdscript
var attacks: Array = []

func _build_chart() -> void:
	attacks = music.get_notes("Kick", 0.0, music.get_length() + 1.0)   # 曲全体のキック
	var sections := music.get_sections()                               # [{time, name}, ...]
	# 例: 「サビ」の間だけ攻撃を 2 倍にする
	for s in sections:
		if s.name == "サビ":
			pass
```

### 3-6. 入力の判定(ずれを ms で測る)

```gdscript
var next_index := 0

func _unhandled_input(event: InputEvent) -> void:
	if not event.is_action_pressed("hit"):
		return
	var t := music.get_song_time()                  # 入力した瞬間に聞こえていた位置
	# いちばん近い音を探す(attacks は 3-5 で作った一覧、時刻順)
	while next_index < attacks.size() - 1 and attacks[next_index + 1].time <= t:
		next_index += 1
	var best: Dictionary = attacks[next_index]
	if next_index + 1 < attacks.size() and abs(attacks[next_index + 1].time - t) < abs(best.time - t):
		best = attacks[next_index + 1]
	var err_ms: float = (t - best.time) * 1000.0          # 正 = 遅い、負 = 早い
	judge(err_ms)
```

判定は `get_song_time()`(聞こえている位置)と音の `time` の差で行う。シグナルが届いた時刻で判定しない。

### 3-7. 展開(マーカー)で段階を切り替える

```gdscript
func _on_section(name: String, time: float) -> void:
	match name:
		"サビ":
			enemy.enrage()
		"outro":
			enemy.retreat()
```

マーカー名は曲側(Glaux)で決まる。`get_sections()` で実際の名前を確認してから書く。

### 3-7b. 場面に合わせて曲を組み替える(ループ・展開の切り替え・楽器の足し引き)

曲は Glaux 側でマーカー(「探索」「戦闘」「エンディング」など)で区切っておき、ゲーム側で切り替える。

```gdscript
func _ready() -> void:
	music.load_song("res://songs/Stage1.glaux")
	music.jumped.connect(_on_jumped)
	music.set_loop_section("探索")
	music.set_track_volume_db("Drums", -80.0)          # 最初はドラム抜き
	await get_tree().process_frame
	music.play()

func on_enemy_spotted() -> void:
	music.set_track_volume_db("Drums", 0.0, 2.0)       # 2 秒かけて入れる
	music.queue_section("戦闘", "bar", true)           # 次の小節の頭で切り替えて、以後繰り返す

func on_boss_defeated() -> void:
	music.queue_section("エンディング", "section")      # 今の区間の終わりで切り替え、最後まで鳴らす

func _on_jumped(from: float, to: float) -> void:
	pass   # 切り替え・折り返しが聞こえた。拍に合わせた処理の位置合わせはここで作り直す
```

- 切り替えは描き出しの位置(聞こえている位置より少し先)の次の区切りで起きる。区切りの直前に予約すると次の区切りになる
- 切り替わる前の拍・マーカーは切り替え位置の手前まで出て、その後は飛んだ先の `section`・`beat` が出る。
  拍で動くものは `beat` シグナルに従えば自然に続く。`get_song_time()` は飛んだ所で戻る(単調増加ではなくなる)
- 先読み(`get_notes` など)は曲の時間軸のままなので、ループ・切り替えの先は考慮されない。
  予約した直後は `get_queued_section()` を見て、先読みを飛んだ先の区間に切り替える
- 楽器の足し引きは `set_track_volume_db` で。ミュート・ソロの代わりにこれを使う(曲のファイルは変えない)

### 3-8. 効果音を曲のコードに合わせ、拍にぴったり鳴らす(WAV 不要)

効果音は、効果音用の曲(例 `SEKit.glaux`。トラックごとに音色を作ってある。人間が Glaux の「書き出し → 効果音用の曲」で
作れる)を読み込んだ**別の** `GlauxPlayer` で、
1 音ずつ鳴らす。音程は BGM の `GlauxPlayer` に問い合わせて決める。

```gdscript
@onready var music: GlauxPlayer = $Music   # BGM
@onready var sfx: GlauxPlayer = $Sfx       # 効果音(play は呼ばない)

func _ready() -> void:
	music.bus = "BGM"
	sfx.bus = "SFX"                            # bus は load_song の前に
	music.load_song("res://songs/Stage1.glaux")
	sfx.load_song("res://songs/SEKit.glaux")
	sfx.sync_to = music                        # play_note_at の time = BGM の時刻
	await get_tree().process_frame
	music.play()

# ゲーム側が拍に合わせて鳴らす音(敵の攻撃など): 次の拍に、その時のコードの構成音で
func enemy_attack() -> void:
	var t := music.get_next_beat_time()
	sfx.play_note_at("Hit", music.get_chord_note(t, 0, 48), t)

# プレイヤーの入力で鳴らす音: すぐ鳴らす。いまのコードの構成音を、コンボに応じて上っていく
func on_player_hit(combo: int) -> void:
	var now := music.get_song_time()
	sfx.play_note("Blip", music.get_chord_note(now, combo, 72), 110, 0.15)
```

- 音程は `get_chord_note`(コードの構成音を数える)、`snap_to_chord`(決めた音をコードに寄せる)、
  `snap_to_scale` / `get_scale_note`(キーだけで決める)から選ぶ。**時刻には鳴らす時刻**を渡す
  (予約するなら予約した時刻のコード、すぐ鳴らすなら `get_song_time()`)
- `play_note_at` は BGM とサンプル単位でそろう。入力に反応する音は `play_note`(すぐ)でよい
- トラック名は効果音用の曲の `get_track_names()` で確認してから書く


### 3-9. 歌の表情(しゃくりなど)に演出を合わせる・ゲームの中で表情を足す

```gdscript
func _ready() -> void:
	music.watch_track("Vocal")
	music.note_ex.connect(_on_note_ex)

func _on_note_ex(track: String, info: Dictionary) -> void:
	var curve: Array = info["pitch_curve"]
	# 下から入る音(しゃくり・スクープ)は、キャラを少し沈めてから跳ねさせる
	if curve.size() > 0 and curve[0][1] < 0.0:
		character.scoop(info["time"], curve[-1][0])
	if info["articulation"] == "bend":
		guitar_fx.play()

# 盛り上がったら、サビの歌の頭にしゃくりを足す(ゲームの中だけ。ファイルは変えない)
func _on_fever() -> void:
	var t := music.get_time_of(music.get_bar() + 1, 1)
	music.apply_gesture("Vocal", "shakuri", t, t + 16.0, "phrase_start")

# 効果音にも表情を付ける: 下から 1 オクターブすくい上げる
func _on_power_up() -> void:
	sfx.play_note_ex("Lead", 72, 110, 0.4, "", "scoop", 1200.0, 150.0)
```

- `note_ex` は `note` と同じ時に出る。両方つないでも、片方だけでもよい
- `apply_gesture` などの曲を変える関数は、組み直しに 1 ms 前後かかる(音源のつまみを変えると数十 ms のこともある)。毎フレーム呼ばない

## 4. 守ること・落とし穴

- `play()` を `_ready()` で直接呼ばず、`await get_tree().process_frame` の後に呼ぶ
- シグナルの到着時刻を判定や位置合わせに使わない(最大 1 フレーム遅れる)。引数の `time` か `get_song_time()` を使う
- 再生直後の `get_song_time()` は負になりうる。`max(0.0, ...)` で潰さず、負の間は「まだ始まっていない」と扱う
- 拍の長さを BPM から計算しない(テンポ・拍子の変化で壊れる)。`get_beats()` などで取る
- トラック名・マーカー名は `get_track_names()` / `get_sections()` で確認してから使う(曲側の名前に依存する)
- `watch_track` は `play()` の前に
- `bus` は `load_song()` の前に設定
- シーンを切り替えるときは `stop()` してから(`GlauxPlayer` をツリーから外すと音も止まる)
- 曲を切り替えるときは同じ `GlauxPlayer` で `load_song()` し直してよい(前の曲は解放される)
- ループ・切り替えを使うときは、`get_song_time()` が単調増加だと仮定しない(飛んだ所で戻る)。`jumped` で作り直す
- 1 つの `GlauxPlayer` で鳴る曲は 1 つ。同時に別の曲・ジングルを鳴らすなら `GlauxPlayer` をもう 1 つ置く
- 効果音は WAV の `pitch_scale` で音程を変えず、`play_note` / `play_note_at` で鳴らす(音色が崩れない)。
  効果音用の `GlauxPlayer` には `sync_to` に BGM の `GlauxPlayer` を設定する。効果音用のプレイヤーでは `play()` を呼ばない
- `play_note` で鳴らせるのは内蔵音源・SoundFont・サンプラーのトラックだけ(CLAP のトラックは false が返る。
  `get_warnings()` に出る)。効果音用の曲でミュートにしたトラックは鳴らない(ソロは読み込むときに外す)
- 1 つの `GlauxPlayer` で同時に鳴る音は 32 まで(超えると古い音から止まる)、予約は一度に 512 まで
- 効果音のプレイヤーは種類ごとに分けず 1 つでよい(BGM 用 1 つ + 効果音用 1 つが基本)。重さは `get_load()` で確かめる
  (目安: 曲のプレイヤー 1 個で約 1%、効果音 32 音で約 6%。パソコンによる)
- `play_note` の遅れは、Glaux の分が最大 512 サンプル(≒ 11 ms)+ Godot の出力の遅れ(既定 15 ms)。
  拍に合わせる音は `play_note_at` で、時刻を指定して鳴らす
- コードは 1 小節に 1 つの推定。キーの `confidence` が低い(0.3 未満など)曲では、キーよりコードに合わせる方が安全
- 終了時の「ObjectDB instances leaked at exit」、初回の「Native class "GlauxPlayer" not found」は無害

## 5. 動作確認のしかた

- 手早く確かめるには、拍ごとに画面を光らせる・ログを出す(`print(bar, ":", beat, " ", time)`)
- ヘッドレスで自動確認する場合(Godot の実行ファイルのパスは環境に合わせる):
  `Godot_v4.3-stable_win64.exe --headless --path . -- --check` のように引数を渡し、
  スクリプト側で `OS.get_cmdline_user_args()` を見て、数秒鳴らしてから拍・音の数を `print` して `get_tree().quit()` する。
  ヘッドレスでは出力の遅れが 0 として扱われる(実機より音が早い)点に注意
- 音と画面のずれを感じたら、まず `latency_offset_ms` を調整する(正で画面側が遅れる)

## 6. 曲そのものを変えたいとき

- ゲーム側では曲を編集しない。人間に Glaux で直してもらう(ゲームの `songs/` の中の曲を Glaux で開いて直せば、
  コピーなしで反映される)
- 必要なら、欲しい変更を具体的に伝える: 「2 小節目からキックを 8 分で」「サビの前に 1 小節のブレイク」
  「敵の予兆に使うので、ハイハットを別トラック "HiHat" に分けて」など。
  トラックを役割ごとに分けてもらうと `watch_track` で使いやすい
- (任意)Glaux のアプリが同じ PC で起動していれば、Glaux の MCP サーバー(`http://127.0.0.1:41920/mcp`)に
  つないで曲を読んだり直したりできる(`claude mcp add --transport http glaux http://127.0.0.1:41920/mcp`)。
  Glaux で開いている曲がゲームの `songs/` の中のものなら、直した内容はそのままゲームに反映される
