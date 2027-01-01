/** 右 +X・奥 +Y・上 +Z、距離は m。配列は列ベクトル、行列は列優先。 */
export type Vec3 = readonly [number, number, number];
export type Mat4 = readonly [number, number, number, number, number, number, number, number, number, number, number, number, number, number, number, number];
export interface Ray3 { origin: Vec3; direction: Vec3 }
export interface Bounds3 { min: Vec3; max: Vec3 }
export const EPSILON = 1e-10;
export const clamp = (x: number, lo: number, hi: number) => Math.min(hi, Math.max(lo, x));
export const finite = (x: number, fallback = 0) => Number.isFinite(x) ? x : fallback;
export const add = (a: Vec3, b: Vec3): Vec3 => [a[0] + b[0], a[1] + b[1], a[2] + b[2]];
export const sub = (a: Vec3, b: Vec3): Vec3 => [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
export const scale = (a: Vec3, n: number): Vec3 => [a[0] * n, a[1] * n, a[2] * n];
export const dot = (a: Vec3, b: Vec3) => a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
export const cross = (a: Vec3, b: Vec3): Vec3 => [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
export const length = (a: Vec3) => Math.hypot(...a);
export const normalize = (a: Vec3): Vec3 => length(a) > EPSILON ? scale(a, 1 / length(a)) : [0, 0, 0];
export const lerp3 = (a: Vec3, b: Vec3, t: number): Vec3 => add(a, scale(sub(b, a), t));
export const distance = (a: Vec3, b: Vec3) => length(sub(a, b));
export const identity4 = (): Mat4 => [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1];
export function multiply4(a: Mat4, b: Mat4): Mat4 {
  const out = Array<number>(16).fill(0);
  for (let c = 0; c < 4; c++) for (let r = 0; r < 4; r++) for (let k = 0; k < 4; k++) out[c * 4 + r] += a[k * 4 + r] * b[c * 4 + k];
  return out as unknown as Mat4;
}
/** 特異行列は null。ピボット選択を行う Gauss–Jordan 法。 */
export function inverse4(m: Mat4): Mat4 | null {
  const rows=Array.from({length:4},(_,r)=>Array.from({length:8},(_,c)=>c<4?m[c*4+r]:Number(c-4===r)));
  for(let c=0;c<4;c++){
    let pivot=c;for(let r=c+1;r<4;r++)if(Math.abs(rows[r][c])>Math.abs(rows[pivot][c]))pivot=r;
    if(Math.abs(rows[pivot][c])<EPSILON)return null;
    [rows[c],rows[pivot]]=[rows[pivot],rows[c]];const value=rows[c][c];for(let k=0;k<8;k++)rows[c][k]/=value;
    for(let r=0;r<4;r++)if(r!==c){const factor=rows[r][c];for(let k=0;k<8;k++)rows[r][k]-=factor*rows[c][k];}
  }
  return Array.from({length:16},(_,i)=>rows[i%4][4+Math.floor(i/4)]) as unknown as Mat4;
}
export function transformPoint(m: Mat4, p: Vec3): Vec3 {
  const w = m[3] * p[0] + m[7] * p[1] + m[11] * p[2] + m[15];
  if (Math.abs(w) < EPSILON) throw new RangeError('無限遠の点は変換できません');
  return [0, 1, 2].map(r => (m[r] * p[0] + m[4 + r] * p[1] + m[8 + r] * p[2] + m[12 + r]) / w) as unknown as Vec3;
}
export interface OrbitCamera { yaw: number; pitch: number; distance: number; target: Vec3; fov: number; near: number; far: number }
export type CameraPreset = 'perspective' | 'top' | 'side' | 'player';
/** 角度はラジアン。真上でも yaw から右方向を決めるので特異点を作らない。 */
export function cameraPreset(preset: CameraPreset, target: Vec3 = [0, 0, 1.1], distance = 5): OrbitCamera {
  const angles: Record<CameraPreset, [number, number]> = { perspective: [0.65, 0.48], top: [0, Math.PI / 2], side: [Math.PI / 2, 0], player: [Math.PI, 0.12] };
  return { yaw: angles[preset][0], pitch: angles[preset][1], distance, target, fov: Math.PI / 4, near: 0.02, far: 100 };
}
export function cameraFrame(c: OrbitCamera) {
  const backward: Vec3 = [Math.sin(c.yaw) * Math.cos(c.pitch), -Math.cos(c.yaw) * Math.cos(c.pitch), Math.sin(c.pitch)];
  const right: Vec3 = [Math.cos(c.yaw), Math.sin(c.yaw), 0];
  return { eye: add(c.target, scale(backward, Math.max(c.near * 2, c.distance))), forward: scale(backward, -1), right, up: cross(backward, right) };
}
/** ビュー空間の前方は +Z、投影後の深度は 0..1。 */
export function cameraMatrices(c:OrbitCamera,aspect:number):{view:Mat4;projection:Mat4;viewProjection:Mat4} {
  if(aspect<=0||c.near<=0||c.far<=c.near)throw new RangeError('カメラの範囲が不正です');
  const {eye,right:r,up:u,forward:f}=cameraFrame(c),k=1/Math.tan(c.fov/2),z=c.far/(c.far-c.near);
  const view:Mat4=[r[0],u[0],f[0],0,r[1],u[1],f[1],0,r[2],u[2],f[2],0,-dot(r,eye),-dot(u,eye),-dot(f,eye),1];
  const projection:Mat4=[k/aspect,0,0,0,0,k,0,0,0,0,z,1,0,0,-c.near*z,0];
  return {view,projection,viewProjection:multiply4(projection,view)};
}
export function orbitCamera(c: OrbitCamera, dx: number, dy: number): OrbitCamera {
  return { ...c, yaw: c.yaw + dx, pitch: clamp(c.pitch + dy, -Math.PI / 2, Math.PI / 2) };
}
export function zoomCamera(c: OrbitCamera, delta: number): OrbitCamera { return { ...c, distance: clamp(c.distance * Math.exp(delta), c.near * 4, c.far / 2) }; }
export function panCamera(c: OrbitCamera, dx: number, dy: number): OrbitCamera {
  const f = cameraFrame(c); return { ...c, target: add(c.target, add(scale(f.right, dx), scale(f.up, dy))) };
}
export function worldToView(p: Vec3, c: OrbitCamera): Vec3 {
  const f = cameraFrame(c), v = sub(p, f.eye); return [dot(v, f.right), dot(v, f.up), dot(v, f.forward)];
}
export interface ScreenPoint { x: number; y: number; depth: number; visible: boolean }
/** 同一カメラ・画面サイズで多数の点を投影するための事前計算プロジェクタ(毎点の cameraFrame/tan 計算を省略) */
export function createProjector(c: OrbitCamera, width: number, height: number): (p: Vec3) => ScreenPoint {
  const { eye, right, up, forward } = cameraFrame(c);
  const k = height / (2 * Math.tan(c.fov / 2));
  const halfW = width * 0.5, halfH = height * 0.5;
  const near = c.near, far = c.far;
  return (p: Vec3): ScreenPoint => {
    const dx = p[0] - eye[0], dy = p[1] - eye[1], dz = p[2] - eye[2];
    const x = dx * right[0] + dy * right[1] + dz * right[2];
    const y = dx * up[0] + dy * up[1] + dz * up[2];
    const z = dx * forward[0] + dy * forward[1] + dz * forward[2];
    const iz = k / (Math.abs(z) < EPSILON ? EPSILON : z);
    return { x: halfW + x * iz, y: halfH - y * iz, depth: z, visible: z >= near && z <= far };
  };
}
export function projectPoint(p: Vec3, c: OrbitCamera, width: number, height: number): ScreenPoint {
  const [x, y, z] = worldToView(p, c), k = height / (2 * Math.tan(c.fov / 2));
  return { x: width / 2 + x * k / (Math.abs(z) < EPSILON ? EPSILON : z), y: height / 2 - y * k / (Math.abs(z) < EPSILON ? EPSILON : z), depth: z, visible: z >= c.near && z <= c.far };
}
export function screenToRay(px: number, py: number, c: OrbitCamera, width: number, height: number): Ray3 {
  if (width <= 0 || height <= 0) throw new RangeError('描画領域が空です');
  const f = cameraFrame(c), k = 2 * Math.tan(c.fov / 2) / height;
  return { origin: f.eye, direction: normalize(add(f.forward, add(scale(f.right, (px - width / 2) * k), scale(f.up, (height / 2 - py) * k)))) };
}
/** CSS 座標と描画バッファ座標を分離する。DPR は呼び出し側の幅・高さに含める。 */
export function eventToCanvas(clientX: number, clientY: number, rect: { left: number; top: number; width: number; height: number }, width: number, height: number) {
  if (rect.width <= 0 || rect.height <= 0) return null;
  return { x: (clientX - rect.left) * width / rect.width, y: (clientY - rect.top) * height / rect.height };
}
export function rayPlane(ray: Ray3, point: Vec3, normal: Vec3): Vec3 | null {
  const den = dot(ray.direction, normal); if (Math.abs(den) < EPSILON) return null;
  const t = dot(sub(point, ray.origin), normal) / den; return t >= 0 ? add(ray.origin, scale(ray.direction, t)) : null;
}
export function raySphere(ray: Ray3, center: Vec3, radius: number): number | null {
  const v = sub(ray.origin, center), a = dot(ray.direction, ray.direction), b = dot(v, ray.direction), d = b * b - a * (dot(v, v) - radius * radius);
  if (d < 0 || a < EPSILON) return null;
  const t = (-b - Math.sqrt(d)) / a, far = (-b + Math.sqrt(d)) / a; return t >= 0 ? t : far >= 0 ? far : null;
}
export function pointRayDistanceSquared(p: Vec3, ray: Ray3) {
  const d = dot(ray.direction, ray.direction); const t = d > EPSILON ? Math.max(0, dot(sub(p, ray.origin), ray.direction) / d) : 0;
  const v = sub(p, add(ray.origin, scale(ray.direction, t))); return dot(v, v);
}
export function closestRaySegment(ray: Ray3, a: Vec3, b: Vec3) {
  const v = sub(b, a), w = sub(a, ray.origin), dd = dot(ray.direction, ray.direction), vv = dot(v, v), dv = dot(ray.direction, v);
  const den = dd * vv - dv * dv;
  let t = den > EPSILON ? clamp((dv * dot(ray.direction, w) - dd * dot(v, w)) / den, 0, 1) : 0;
  if (dot(sub(lerp3(a, b, t), ray.origin), ray.direction) < 0) t = vv > EPSILON ? clamp(-dot(v, w) / vv, 0, 1) : 0;
  const point = lerp3(a, b, t); return { t, point, distance: Math.sqrt(pointRayDistanceSquared(point, ray)) };
}
export function raySegment(ray: Ray3, a: Vec3, b: Vec3, radius = 0.02) { const hit = closestRaySegment(ray, a, b); return hit.distance <= radius ? hit : null; }
/** 曲線全体を走査し各局所極小を細分。射線と重なるパスでは一意解がない。 */
export function actionParamFromRay(ray: Ray3, pointOnPath: (t: number) => Vec3, samples = 128): number {
  const score = (t: number) => pointRayDistanceSquared(pointOnPath(t), ray);
  let best = 0, value = score(0); const values = Array.from({ length: samples + 1 }, (_, i) => score(i / samples));
  for (let i = 0; i <= samples; i++) {
    if (values[i] > (values[i - 1] ?? Infinity) || values[i] > (values[i + 1] ?? Infinity)) continue;
    let lo = Math.max(0, (i - 1) / samples), hi = Math.min(1, (i + 1) / samples);
    for (let n = 0; n < 48; n++) { const l = lo + (hi - lo) / 3, r = hi - (hi - lo) / 3; if (score(l) <= score(r)) hi = r; else lo = l; }
    const t = (lo + hi) / 2, s = score(t); if (s < value) { best = t; value = s; }
  }
  if (values[samples] < value) best = 1; return best;
}
export const MIC_ANGLE_HANDLE_RADIUS = 0.32;
export function micDragHandle(origin: Vec3, distance_m: number, angle_deg: number): Vec3 {
  const a = angle_deg * Math.PI / 180; return add(origin, [-MIC_ANGLE_HANDLE_RADIUS * Math.sin(a), -distance_m + MIC_ANGLE_HANDLE_RADIUS * Math.cos(a), 0]);
}
/** 複合ハンドルは中心の前方。カプセル中心を公転させず DSP の軸回転を逆算する。 */
export function micParamsFromRay(ray: Ray3, origin: Vec3, bounds: Bounds3, mode: 'combined' | 'distance' | 'angle' = 'combined', current = { distance_m: 0.5, angle_deg: 0 }, halfSpacing = 0) {
  const p = rayPlane(ray, origin, [0, 0, 1]); if (!p) return null;
  const a = mode === 'distance' ? current.angle_deg * Math.PI / 180 : mode === 'angle' ? clamp(Math.atan2(origin[0] - p[0], p[1] - (origin[1] - current.distance_m)), -Math.PI / 2, Math.PI / 2) : Math.asin(clamp((origin[0] - p[0]) / MIC_ANGLE_HANDLE_RADIUS, -1, 1));
  const d = mode === 'angle' ? current.distance_m : origin[1] - p[1] + (mode === 'combined' ? MIC_ANGLE_HANDLE_RADIUS * Math.cos(a) : 0);
  const margin = 0.05 + halfSpacing * Math.abs(Math.sin(a));
  return { distance_m: clamp(d, Math.max(0.08, origin[1] - bounds.max[1] + margin), Math.min(2.5, origin[1] - bounds.min[1] - margin)), angle_deg: a * 180 / Math.PI };
}
export type WallId = 'left' | 'right' | 'front' | 'back' | 'floor' | 'ceiling';
export interface ReflectionPath { wall: WallId; points: readonly [Vec3, Vec3, Vec3]; image: Vec3; length: number; delaySeconds: number }
export function firstOrderReflections(source: Vec3, mic: Vec3, bounds: Bounds3): ReflectionPath[] {
  const ids: WallId[] = ['left', 'right', 'front', 'back', 'floor', 'ceiling']; const result: ReflectionPath[] = [];
  for (let axis = 0; axis < 3; axis++) for (let side = 0; side < 2; side++) {
    const plane = (side ? bounds.max : bounds.min)[axis], image = [...source] as [number, number, number]; image[axis] = 2 * plane - source[axis];
    const den = image[axis] - mic[axis]; if (Math.abs(den) < EPSILON) continue;
    const t = (plane - mic[axis]) / den; if (t < 0 || t > 1) continue;
    const p = lerp3(mic, image, t); if (p.some((x, i) => x < bounds.min[i] - EPSILON || x > bounds.max[i] + EPSILON)) continue;
    const len = distance(source, p) + distance(p, mic); result.push({ wall: ids[axis * 2 + side], points: [source, p, mic], image, length: len, delaySeconds: len / 343 });
  }
  return result;
}
