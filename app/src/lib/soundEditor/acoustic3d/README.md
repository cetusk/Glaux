# acoustic3d — 実寸 3D 基盤

外部依存なし。`index.ts` が公開入口。DOM・Svelte・音声処理には依存せず、シーン生成は純粋関数です。座標は `[右 +X, 奥 +Y, 上 +Z]`、メートル単位。部屋の左手前床がワールド原点です。

## DSP との対応

- `ROOMS`、`HEIGHT`、`BACK`、`ROOM_BACK`、`ROOM_HALF`、全 66 放射点と高域指向性、22 モデルの `studio` 既定値は Rust 定義を複製しています。
- 楽器のワールド原点は `[0.43 * width, depth - 0.9, 1.1]`。放射点は Rust と同様、各軸を `[0.05, roomDimension - 0.05]` にクランプします。
- `angle_deg` はカプセル軸とバーの回転です。マイク中心は常に `origin + [0, -distance_m, 0]`。楽器の周囲へ公転させません。
- ルームマイクは左右 ±0.6 m、主マイクから手前へ 1.8 m、床から 1.5 m。Y 座標には `max(0.3, …)` があるため、小部屋では距離が縮みます。無指向です。
- `dry_close` も計算用の寸法・RT60 を保持しますが、反射は無効です。`scene.metrics.reflectionsEnabled` を参照してください。
- Rust は楽器外形・実弦長・マイク筐体寸法を定義していません。`dimensionsSource: 'visual_reference'` の外形・操作パス端点・吸音パネル配置は視覚用実寸設計です。ホルンの第 2 放射点は後壁方向の有効放射点で、筐体上の穴ではありません。
- `size` は Rust で共鳴周波数を `1.7 ** (1 - 2 * size)` 倍にします。放射点は移動しないので、シーンでも楽器と放射点を拡縮しません。材質は代表タグに分類し、連続的な質感補間はシェーダーフックで追加できます。
- 現在の `acoustic_*` の録音設定は `polar = cardioid`・`angle_deg = 0` 固定です。この基盤は `studio_mic` の全機能を表現できますが、楽器 UI から角度・指向性・蓋を保存して音にも反映させる場合は、受け側の対応を別途確認してください。

## シーンと描画

```ts
import {
  buildAcousticScene, cameraPreset, renderAcousticScene,
  type Acoustic3dTheme, type AcousticSceneState,
} from './acoustic3d';

const state: AcousticSceneState = { model: 'violin', room: 'auto' };
const scene = buildAcousticScene(state);
const camera = cameraPreset('perspective', scene.origin, 4);
// theme は親 UI の CSS 変数を getComputedStyle で解決して構築する。
function draw(ctx: CanvasRenderingContext2D, theme: Acoustic3dTheme) {
  renderAcousticScene(ctx, ctx.canvas.width, ctx.canvas.height, scene, camera, theme, {
    cutaway: true,
    shaders: {
      wood: ({ light, theme }) => ({ fill: theme.materials.wood, shade: 1 - light }),
    },
    afterRender: (ctx, scene, project) => {
      // ラベル・選択枠・距離線などを追加できる。
    },
  });
}
```

`Mesh3D` は安定した `part` ID、`material`、メートル単位の `vertices`、外向き単位法線付き三角形 `faces`、独立した `edges` を持ちます。全体の色は `Acoustic3dTheme` の引数のみで指定します。Canvas の色に未解決の `var(--...)` を渡さず、親側で CSS 変数を解決してください。

材質別の `shaders` は `fill/stroke/opacity/shade/lineWidth` を返します。`beforeMesh` は部品単位の非表示、`afterRender` はオーバーレイ用です。`showRoom/showPolar/showReflections/showMarkers/showLabels/showMetrics` を個別指定できます。負の figure-8 ローブは `mesh.polarity === -1` で識別します。

描画は背面カリング、近遠クリップ、平均深度による画家アルゴリズム、基本 Lambert 陰影です。交差する透明面の完全な順序保証はありません。マーカーは操作優先で最前面に表示します。解像度・DPR・再描画スケジュール・メッシュのキャッシュは UI が管理します。Canvas は既存変換を尊重するため、渡す幅・高さと同じ座標系で呼び出してください。

## 操作と DSP 値

1. `eventToCanvas(clientX, clientY, canvas.getBoundingClientRect(), width, height)` で CSS 座標から描画座標へ変換。
2. `pickScreenHandle(scene, camera, width, height, x, y)` で操作開始。3D レイで判定する場合は `pickSceneHandle`。
3. `screenToRay(x, y, camera, width, height)` → `dragSceneHandle(scene, handle.id, ray)`。返った差分で state を更新し、シーンを再構築。
4. 操作位置を保存するときは `actionDspPatch(scene)`。既存 DSP 値を読むときは `actionFromDsp(model, value)`。

`mic-distance` は中心の距離、`mic-angle` は前方ハンドルの角度を独立に変更します。`micParamsFromRay` の `combined` モードと `micDragHandle` は双方を同時に逆算するホスト用 API です。距離は 0.08–2.5 m と室内安全範囲、角度は ±90°。水平面と平行なレイは `null` を返すため、直前の値を維持してください。真横視点では上方へ少しオービットするかスライダーを使えます。

`action_pos` は常に **表示用の 0..1** です。

- 撥弦: `pluck_pos = 0.02 + 0.48 * action_pos`。DSP の `0` は auto。初期表示は各モデルの `pos` から解決します。auto を維持したい場合、操作開始までは値を書き戻さないでください。ピアノの音高・揺らぎによる演奏中の位置補正は表示に含めません。
- 擦弦: `bow_position = action_pos`。実際の駒からの距離比は `beta * (x > 0 ? 1.7 : 2.5) ** x`、`x = 2 * (0.5 - action_pos)`。弓本体と操作ハンドルが同じパスを使います。
- 打楽器: `strike_pos = action_pos`。Rust の `place` 三点を 0 / 0.35 / 1 で線形補間。ランダムな打点揺らぎは含めません。
- 管楽器: Rust に位置操作パラメータがないため `actionPath = null`。

レイと操作パスが重なる視点では位置が一意に決まりません。カメラ角度を変えるか、親 UI のスライダーで操作してください。

## 検証

```powershell
app/node_modules/.bin/tsc -p app --noEmit
node app/src/lib/soundEditor/acoustic3d/verify.mjs
cd app
npm run build
```

`verify.mjs` は既存 TypeScript を一時領域へ変換して実行します。Rust から値を直接読み、部屋・全放射点・既定録音設定・操作係数・マイク間隔を比較。440 組のシーンの頂点／法線／退化面、反射の入射反射角、マイクと操作位置の往復精度、全カメラの投影、Canvas 描画契約を検査します。追加 npm パッケージや恒久的な生成物はありません。
