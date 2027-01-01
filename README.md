<p align="center"><img src="docs/images/glaux-logo.png" alt="Glaux" width="480"></p>

# Glaux: A Lightweight DAW for Making Music with AI

日本語 | [English](README.en.md)

**AI と一緒に曲を作る、シンプルで軽量なデスクトップ DAW** です(Rust + Tauri + Svelte 5)。
チャットで「4 小節のベースを作って」「サビだけ盛り上げて」と頼むと、AI がプロジェクトを直接編集し、タイムラインにすぐ反映されます。

<p align="center">
  <a href="#できること">できること</a> ·
  <a href="#はじめかたwindows">はじめかた</a> ·
  <a href="https://cetusk.github.io/Glaux/">取扱説明書</a> ·
  <a href="#mcp-クライアントからつなぐ">MCP</a> ·
  <a href="#godot-4-で使う">Godot</a> ·
  <a href="#構成">構成</a> ·
  <a href="#同梱物とライセンス">ライセンス</a>
</p>

![タイムラインと AI への指示・履歴](docs/images/screenshot-timeline.png)

> [!NOTE]
> 個人で開発している実験的なプロジェクトです。主に Windows 11 で確認しています(Linux はコアとエンジンのビルド・テストのみ、macOS は未確認)。
> 仕様やファイル形式は予告なく変わることがあります。

## できること

### AI と一緒に作る

相手は Claude(Claude Code)・GPT(Codex CLI)・Gemini(Gemini CLI)。AI は Glaux の道具でプロジェクトを直接編集し、その結果はすぐ画面に出ます。

- **同じ履歴** — 人と AI の編集は 1 本の履歴に並び、AI の 1 ターン分をまとめて取り消せます。どの編集も、その前と今を音量をそろえて聴き比べられます
- **AI の「耳」** — 音量・帯域・キーとコード・リズム・音色・音のぶつかりを AI 自身が測り、確かめてから報告します
- **尋ねてから作る** — 決め手が分からないときは、作る前に選択肢で尋ねます(`/goal` で「おまかせ」にもできます)。送った指示は直して送り直せます(会話も曲も、その指示の前まで戻ります)
- **対象をしぼる** — 区間・パート・クリップを選んでから頼むと、指示はそこだけに効きます
- 画面と AI の返答は日本語と英語を選べます

### 曲を設計する

![設計画面: 曲全体と区間ごとの計画(盛り上がり・パートの音域・役割)を、今の曲の実測と並べて見る](docs/images/screenshot-design.png)

曲全体の計画(ジャンル・雰囲気・盛り上がりの波)と、区間ごとの盛り上がり・パートの音域・パートの役割を、今の曲の実測と並べて見て、その場で直せます。
AI は計画と実際のずれを読んで作り・直し、固定した音や手で直した所は残します。

### 案を聴き比べて選ぶ

![AI の案を、今の曲と音量をそろえて切り替えながら聴き比べる](docs/images/screenshot-proposals.png)

好みが分かれる直しは、AI が曲を変えずに「案」として出します。今と案(4 つまで)を音量をそろえ、同じ位置のまま切り替えて聴き、
気に入った案を採用します。採用はどの画面からでも 1 回で取り消せます。

### 打ち込む・録る

![ピアノロール: ほかのパートを薄く重ねて表示](docs/images/screenshot-pianoroll.png)

- ピアノロール(ほかのパートを重ねて表示・ベロシティ・手で描くピッチカーブ・クオンタイズ・スウィング)、ドラムキット、ギターのフレット盤
- MIDI キーボードからの入力と録音、MIDI ファイルの読み書き
- オーディオの録音、鼻歌の譜起こし、パート分離、テンポ追従

### 音を作る

![音色エディタ: ウェーブテーブルの波形の移り変わりと倍音を見ながら調整する](docs/images/screenshot-sound-editor.png)

- **内蔵シンセ 15 種** — シンセ・FM・4 オペレーター FM・ウェーブテーブル・加算合成・グラニュラー・ドラム・撥弦・生の弦楽器(ピアノ・アコギ・ウッドベースの物理モデル)・擦弦楽器(バイオリン〜コントラバスの物理モデル)・管楽器(フルート・クラリネット・サックス・トランペット・ホルンの物理モデル)・生の打楽器と効果音(スネア・シンバル・ティンパニ・マリンバ・足音などの物理モデル)・エレキギター / ベース(ストラト・レスポール・テレキャス・セミアコ・ジャズベ・プレベの物理モデル)・サンプラー・SoundFont / SFZ
- **音色エディタ** — ウェーブテーブル・加算合成・4 オペレーター FM・グラニュラー・サンプラー・SFZ は、波形・倍音・変調のつなぎ方などを絵で見ながら作り込めます。「もっと太く」のように AI に言葉で頼むこともできます
- **生楽器の音源** — 初めての起動で GM 音源(128 音色の SoundFont)を自動で入れます。無料の SFZ 音源も音源の選択から取得できます
- **プラグイン** — CLAP / VST3 に対応。Surge XT・Dexed・OB-Xf などの無料のプラグインは、「無料のプラグインを入手」から作者の公式の配布を取得して入れられます(Windows)

### 混ぜて仕上げる

![ミキサーとエフェクトのノード表示](docs/images/screenshot-mixer.png)

- **ミキサー** — 全トラックを縦の列で並べて、音量・パン・送り・メーターを見渡せます
- **エフェクト 44 種** — EQ・8 バンド EQ・ダイナミック EQ・共鳴抑制・仮想低音・コンプ・アナログコンプ(1176 FET / LA-2A 光学 / SSL VCA)・マルチバンドコンプ(OTT 風の持ち上げも)・トランジェントシェイパー・リミッタ・クリッパー・ゲート・ディエッサー・サチュレーション・ステレオの幅・リバーブ(金属の箱鳴り・ダッキング・フリーズも)・スプリング / プレートリバーブ・畳み込みリバーブ・ディレイ・テープ / BBD ディレイ・コーラス・フェイザー・トランスゲート・リングモジュレーター・ディスパーサー・周波数シフター・金属レゾネーター・ピッチ補正・ハーモナイザー・ボコーダー・グラニュラーディレイ・真空管アンプ(WDF・キャビネット 5 種)・ドライブペダル(TS / RAT / Fuzz Face / Klon)・録音スタジオとマイク(部屋・立て方・マイクの種類・距離)など
- **ノード表示** — エフェクトはカードを自由に置いて線でつなぎ、分けて混ぜる(原音 + リバーブなど)こともできます。よくできた設定は「エフェクトのプリセット」として別の曲でも使えます
- **モニター** — 左右の広がり(ゴニオメーター・相関)を見て、モノ・サイド・左右入れ替え・ヘッドホン向けのクロスフィードに切り替えて聴けます(書き出しには入りません)
- **書き出し** — WAV / FLAC(曲全体・トラックごと)、配信や放送向けの音量(-14 / -16 / -23 LUFS)、MIDI、ゲーム用、効果音用の曲

### ゲームで鳴らす

Godot 4 の拡張で、曲をゲームの中で鳴らし、敵の動きや判定を拍に同期できます。効果音を BGM のコードに合わせて鳴らすこともできます([下に詳しく](#godot-4-で使う))。

### AI にやさしい設計

プロジェクトは読める JSON のフォルダです。すべての編集が同じコマンドを通り、完全に undo できます。MCP サーバーを内蔵しているので、
ほかの MCP クライアントからも同じ曲を編集できます。AI ができること・作れるジャンルの詳細は [`docs/CAPABILITIES.md`](docs/CAPABILITIES.md) にあります。

## はじめかた(Windows)

### アプリを使う

[Releases](https://github.com/cetusk/Glaux/releases) から、次のどちらかをダウンロードします。必要なのは WebView2 だけです(Windows 10 / 11 に同梱)。

| ファイル | 中身 |
|---|---|
| `Glaux-<版>-windows-x64.exe` | そのまま動く単体の exe(置き場所は自由) |
| `Glaux-<版>-windows-x64-setup.exe` | インストーラー(ユーザーごと・管理者権限なし・スタートメニューに登録) |

署名をしていないので、初めて開くと「Windows によって PC が保護されました」と出ることがあります。「詳細情報」→「実行」で開けます。

初めて起動すると、ピアノ・ストリングス・ブラスなど 128 音色の GM 音源(SoundFont)を自動で取得して入れます。
「はじめの確認」も開き、音の出力・AI のチャット・SoundFont がそろっているかを確かめて、足りないものをその場で用意できます。
デモ曲もここから開けます。
使い方の流れは [`docs/GETTING_STARTED.md`](docs/GETTING_STARTED.md)、全機能の取扱説明書は [オンライン取扱説明書 (GitHub Pages)](https://cetusk.github.io/Glaux/) / [`docs/USER_MANUAL.md`](docs/USER_MANUAL.md)（オフライン HTML 版: [`docs/USER_MANUAL.html`](docs/USER_MANUAL.html)）、困ったときは [`docs/TROUBLESHOOTING.md`](docs/TROUBLESHOOTING.md) にあります。

### 自分でビルドする

```bat
scripts\build-release.bat
```

`release\` に単体の exe とインストーラーができます。

### ソースから動かす

必要なもの: [Rust](https://rustup.rs) 1.89 以上 / [Node.js](https://nodejs.org) LTS

```bat
scripts\glaux-app.bat [C:\path\to\MySong.glaux]
```

### AI チャットの準備

チャットは、PC にインストールしてログイン済みの CLI を使います。チャットパネルの左上で相手を切り替えます。

| 相手 | CLI | 準備 |
|---|---|---|
| Claude | [Claude Code](https://claude.com/claude-code) | インストールしてログイン |
| GPT | [Codex CLI](https://github.com/openai/codex) | `npm i -g @openai/codex` → `codex login` |
| Gemini | [Gemini CLI](https://github.com/google-gemini/gemini-cli) | `npm i -g @google/gemini-cli` → `gemini` を一度起動してログイン |

モデルは選択肢から選びます。まだ並んでいない新しいモデルは、設定の「AI」かチャットの上の「モデル名を入力…」で名前を入れると使えます(設定の「CLI から一覧を取得」で、その CLI が使えるモデルも足せます)。

AI が使えるのは Glaux のツールだけです(PC のファイルの読み書きやコマンドの実行はさせません)。

## MCP クライアントからつなぐ

アプリの起動中は、HTTP の MCP サーバーが `http://127.0.0.1:41920/mcp` で動いています
(Glaux を複数起動したときは 2 つ目以降が 41921…の空いているポートを使います。画面下の「MCP」の表示で確かめられます)。

```bat
claude mcp add --transport http glaux http://127.0.0.1:41920/mcp
```

Codex なら `~/.codex/config.toml` に `[mcp_servers.glaux]` と `url = "http://127.0.0.1:41920/mcp"` を書きます。
アプリなしで使う stdio 版は `scripts\glaux-mcp.bat <曲のフォルダ>` です(同じ曲をアプリと同時には開けません)。

<details>
<summary>ツールの一覧(129 個)</summary>

| 分類 | ツール |
|---|---|
| 基本 | `get_project` `apply_commands` `undo` `redo` `checkpoint` `revert_to` `revert` `get_history` `get_changes` `list_params` `get_guide` `ask_user` |
| 構成 | `set_song_plan` `get_design` `propose_design` `suggest_progression` `write_transition` `duplicate_clips` `insert_bars` `delete_bars` `change_meter` `metric_modulation` `hemiola` `shape_automation` `write_wobble` `bounce_track` `resample_to_sampler` `export_audio` `export_midi` `export_musicxml` |
| 分析 | `critique_arrangement` `critique_mix` `critique_melody` `analyze_melody` `analyze_audio` `check_distortion` `compare_mix` `review_edits` `master_mix` `analyze_harmony` `check_clashes` `analyze_rhythm` `analyze_beats` `analyze_reference` `analyze_reference_skeleton` `compare_with_reference` `transcribe_reference` `infer_physical_performance` `analyze_sound` `compare_sounds` `match_sound` `refine_by_words` |
| ノート | `transpose_notes` `shift_notes` `swing_notes` `quantize_notes` `scale_velocity` `transform_notes` `develop_motif` `write_melody` `write_drums` `write_chords` `write_arpeggio` `write_bassline` `apply_groove` `add_ghost_notes` `write_polyrhythm` `write_polymeter` `set_meter_feel` `pitch_gesture` `set_vibrato` `add_ornament` `melody_lead` `note_dynamics` `strum_chord` `drum_rudiment` `articulate_notes` `tremolo` `glissando` `shape_phrase` `write_tihai` `sustain_pedal` `set_note_condition` |
| 音色 | `recommend_sound` `design_sound` `mutate_sound` `shape_sound` `set_character` `apply_recipe` `modulate` `set_layer` `set_macro` `list_presets` `save_preset` `load_preset` `delete_preset` `find_similar_presets` `list_soundfonts` `set_soundfont_instrument` `make_wavetable` `describe_wavetable` `wavetable_library` |
| エフェクトのプリセット | `list_effect_presets` `save_effect_preset` `load_effect_preset` `delete_effect_preset` |
| CLAP | `list_plugins` `list_plugin_presets` `load_plugin_preset` `plugin_state` `refine_plugin_params` |
| 旋律の計画 | `plan_melody` `realize_melody` `revise_melody` `save_plan` `edit_plan` `delete_plan` `get_plan` `plan_log` `undo_plan` |
| 素材 | `import_sample` `import_wavetable` `import_ir` `import_audio_clip` `import_midi` `import_musicxml` `transcribe_audio` `separate_audio` `edit_audio_clip` |

</details>

## Godot 4 で使う

`GlauxPlayer` ノードで `.glaux` の曲を鳴らし、「いま聞こえている位置」で拍・マーカー・ノートをシグナルとして受け取れます。
効果音を BGM のコードに合わせて鳴らすこともできます。CLAP プラグインや SFZ を使った曲は、
「書き出し → ゲーム用」で、それらを音声にした写しをゲームの `songs/` に書き出せます。[Releases](https://github.com/cetusk/Glaux/releases) の
`glaux-godot-addon-<版>.zip`(Windows・Linux 用)を展開し、`addons/glaux` をゲームのプロジェクトに置くだけで使えます。
自分でビルドするときの手順は [`docs/GODOT.md`](docs/GODOT.md)、
ゲーム側での使い方はアドオンの [`README`](godot/demo/addons/glaux/README.md) を見てください。

## 構成

```
crates/
  glaux-core    プロジェクトモデル・コマンド・履歴・和声とリズムの分析
  glaux-mcp     MCP サーバー・セッション・プリセット
  glaux-engine  リアルタイム再生・録音・MIDI 入力・書き出し・音の解析
  glaux-dsp     内蔵の楽器とエフェクト
  glaux-ml      学習済みモデルの推論(譜起こし・音程・拍・音色)
  glaux-clap    CLAP / VST3 プラグインのホスト
  glaux-godot   Godot 4.3+ の拡張
app/            デスクトップアプリ(Tauri + Svelte 5)
godot/          Godot のデモとアドオンのビルド
```

開発: `cargo test --workspace` / `cargo clippy --workspace --all-targets`。ドキュメント・コメントは日本語で、AI(Claude Code)と共同で開発しています。

## 同梱物とライセンス

ソースコードとドキュメントは **MIT または Apache-2.0** のデュアルライセンスです([LICENSE-MIT](LICENSE-MIT) / [LICENSE-APACHE](LICENSE-APACHE))。

| もの | 扱い | ライセンス |
|---|---|---|
| 学習済みモデル(basic-pitch / SwiftF0 / Beat This!) | 同梱([出典](crates/glaux-ml/models/README.md)) | Apache-2.0 / MIT / MIT |
| 音色語の辞書(LAION-CLAP の言葉側から作成) | 同梱 | Apache-2.0 |
| グルーブの型(Google Magenta の [Groove MIDI Dataset](https://magenta.withgoogle.com/datasets/groove) を集計して改変。`crates/glaux-core/data/grooves.json`) | 同梱 | CC BY 4.0 |
| LAION-CLAP の音声側モデル | 初めて使うときに取得 | Apache-2.0 |
| YourMT3+ 多楽器譜起こしモデル(ONNX) | 必要なときに取得 | Apache-2.0 |
| 画面のアイコン(Lucide) | 同梱([全文](app/LICENSE-lucide.txt)) | ISC(一部 MIT) |
| GM 音源の SoundFont(GeneralUser GS v2.0.3、S. Christian Collins 作) | 同梱しない。初めて起動したときに自動で取得する(はじめの確認からも取得できる) | GeneralUser GS License v2.0 |
| 無料の SFZ 音源([sfzinstruments](https://github.com/sfzinstruments) の 8 つ: Osiris Piano〈Versilian Studios・Karoryfer Samples〉、E-Pianos〈Greg Sullivan〉、Big Rusty Drums・Swagbass・Emilyguitar〈Karoryfer Samples〉、Cello〈Karoryfer Samples・Bigcat Instruments〉、MTG Solo Saxophones〈MTG〉、Ixox Flute〈Xavier Hosxe〉) | 同梱しない。音源の選択から取得できる(作者とライセンスは各フォルダの `CREDITS.txt`) | CC0-1.0 / CC-BY-3.0 / CC-BY-4.0 |
| デモ曲(CyberNeon) | 同梱(内蔵の音源とエフェクトだけで作った曲) | 上と同じ(MIT / Apache-2.0) |
| そのほかの SoundFont・CLAP / VST3 プラグイン・Demucs | 同梱しない(各自で入手。Surge XT・Dexed・OB-Xf・Six Sines・Dragonfly Reverb は、音源を選ぶ画面の「無料のプラグインを入手」から作者の公式の配布を取得して入れられる) | それぞれによる |
| **ロゴ・アイコン** | `assets/` ほか | **上のライセンスの対象外** |

ロゴ・アイコン(Glaux のロゴ、フクロウの図柄、それらから作った画像)は、Glaux を紹介する目的以外で使ったり、改変したり、
自分の製品やフォークのロゴにしたりしないでください。フォークを配布するときは別の名前とロゴにしてください。
使い分けは [`assets/BRAND_GUIDE.md`](assets/BRAND_GUIDE.md) にあります。
