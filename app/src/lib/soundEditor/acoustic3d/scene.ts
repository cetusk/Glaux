import { actionParamFromRay, add, cameraFrame, clamp, distance, dot, finite, firstOrderReflections, lerp3, micDragHandle, micParamsFromRay, normalize, projectPoint, raySphere, scale, sub } from './math3d';
import type { OrbitCamera, Ray3, ReflectionPath, Vec3, WallId } from './math3d';
import { actionFromDsp, actionToDsp, INSTRUMENTS, instrumentOrigin, microphoneRig, MIKINGS, pointOnActionPath, proximityDb, ROOMS, ROOM_MIC_DEFAULTS, roomBounds, roomMicrophones, sourceWorldPosition } from './specs';
import type { CapsulePlacement, InstrumentId, MicId, MikingId, ModelId, PolarId, RoomId, SourcePoint } from './specs';
import { buildCabMeshes, buildInstrumentMeshes, buildPolarMeshes, buildRigMeshes, buildRoomMeshes, buildSourceMeshes, lineMesh } from './models';
import type { CabId, Face3D, MaterialTag, Mesh3D } from './models';

export interface AcousticSceneState {
  instrument?: InstrumentId; model: ModelId;
  room?: RoomId | 'auto'; miking?: MikingId | 'auto'; mic?: MicId | 'auto'; polar?: PolarId;
  /** 0 または未指定は Rust と同じ auto。 */
  distance_m?: number; angle_deg?: number; room_mic?: number;
  /** 表示上の正規化位置。DSP へ渡すときは actionToDsp を使う。 */
  action_pos?: number; size?: number; material?: number; lid_open?: number;
  /** 'center' は studio_mic のモニタースピーカー、'cab' は tube_amp の実寸キャビネットを描く。 */
  source?: 'instrument' | 'center' | 'cab';
  /** source === 'cab' のときに描くキャビネット種別 */
  cab?: CabId;
}
export interface ResolvedSceneState {
  instrument: InstrumentId; model: ModelId; room: RoomId; miking: MikingId; mic: MicId; polar: PolarId;
  distance_m: number; angle_deg: number; room_mic: number; action_pos: number; size: number; material: number; lid_open: number;
}
export interface SceneHandle { id: 'mic-distance' | 'mic-angle' | 'mic-combined' | 'action'; point: Vec3; radius: number; label: string }
export interface SceneEmitter extends SourcePoint { id: string; world: Vec3 }
export interface SceneReflection extends ReflectionPath { sourceId: string; capsuleId: string; active: boolean }
export interface AcousticScene {
  state: ResolvedSceneState; origin: Vec3; meshes: Mesh3D[]; emitters: SceneEmitter[];
  /** mono_close の DSP の 2 レーンも保持。描画では同位置の複製を省略。 */
  capsules: CapsulePlacement[]; handles: SceneHandle[]; reflections: SceneReflection[];
  actionPath: ((t:number)=>Vec3) | null;
  metrics: { distance_m:number; angle_deg:number; proximity_db:number; rt60:number; reflectionsEnabled:boolean };
}
export function resolveSceneState(s:AcousticSceneState):ResolvedSceneState {
  const spec=INSTRUMENTS[s.model];if(!spec)throw new RangeError('未知の楽器モデルです');
  if(s.instrument && s.instrument!==spec.instrument)throw new RangeError('楽器とモデルが一致しません');
  const unit=(v:number|undefined,f:number)=>clamp(finite(v??f,f),0,1),a=spec.action;
  return {instrument:spec.instrument,model:s.model,room:!s.room||s.room==='auto'?spec.studio.room:s.room,miking:!s.miking||s.miking==='auto'?spec.studio.miking:s.miking,mic:!s.mic||s.mic==='auto'?spec.studio.mic:s.mic,polar:s.polar??'cardioid',distance_m:s.distance_m!==undefined&&s.distance_m>0?clamp(finite(s.distance_m,spec.studio.distance_m),.08,2.5):spec.studio.distance_m,angle_deg:clamp(finite(s.angle_deg??0),-90,90),room_mic:unit(s.room_mic,ROOM_MIC_DEFAULTS[spec.instrument]),action_pos:unit(s.action_pos,a?actionFromDsp(s.model,a.defaultValue):0),size:unit(s.size,.5),material:unit(s.material,0),lid_open:unit(s.lid_open,.75)};
}
/** 直前と同じ形なら作り直さない(マイクのドラッグ中に、動かない楽器・部屋の数千面を毎回組み立てない)。 */
function memoMeshes(size:number){
  const cache=new Map<string,Mesh3D[]>();
  return (key:string,build:()=>Mesh3D[])=>{const hit=cache.get(key);if(hit)return hit;const made=build();cache.set(key,made);if(cache.size>size)cache.delete(cache.keys().next().value!);return made;};
}
const roomMemo=memoMeshes(4),instrumentMemo=memoMeshes(4);
export function buildAcousticScene(input:AcousticSceneState):AcousticScene {
  const state=resolveSceneState(input),{model,room,miking,mic,polar,distance_m,angle_deg}=state,origin=instrumentOrigin(room),spec=INSTRUMENTS[model],center1=input.source==='center'||input.source==='cab',cab=input.cab??'greenback_4x12';
  const points:readonly SourcePoint[]=center1?[{name:input.source==='cab'?'スピーカーコーン':'音源',pos:[0,0,0],directivity_hf:.5}]:spec.sources;
  // 形が変わるのは、擦弦は弓の位置、打楽器は材質、グランドピアノは蓋、アンプはキャビネット種別だけ
  const shape=[model,room,input.source??'instrument',input.source==='cab'&&cab,spec.instrument==='acoustic_bow'&&state.action_pos,spec.instrument==='acoustic_perc'&&state.material,model==='grand_piano'&&state.lid_open].join('|');
  const close=microphoneRig(room,miking,polar,distance_m,angle_deg),far=roomMicrophones(room,distance_m),capsules=[...close,...far];
  const drawn=[...(miking==='mono_close'?close.slice(0,1):close),...far];
  const meshes=[...roomMemo(room,()=>buildRoomMeshes(room)),...instrumentMemo(shape,()=>input.source==='cab'?buildCabMeshes(cab,origin):center1?buildSourceMeshes(origin):buildInstrumentMeshes(model,origin,state)),...buildRigMeshes(drawn,mic),...drawn.flatMap(c=>buildPolarMeshes(c))];
  const emitters=points.map((s,i)=>({...s,id:`source-${i}`,world:sourceWorldPosition(s,room)}));
  const reflections:SceneReflection[]=[];
  for(const source of emitters)for(const c of drawn)for(const path of firstOrderReflections(source.world,c.pos,roomBounds(room))){
    const active=ROOMS[room].reflections&&(!c.room||state.room_mic>0);reflections.push({...path,sourceId:source.id,capsuleId:c.id,active});
    if(active){const ray=lineMesh(`reflection/${source.id}/${c.id}/${path.wall}`,'ray',path.points);ray.opacity=c.room?.13*state.room_mic:.18;meshes.push(ray);}
  }
  const actionPath=spec.action&&!center1?(t:number)=>add(origin,pointOnActionPath(model,t)):null;
  const center=add(origin,[0,-distance_m,0]),combined=micDragHandle(origin,distance_m,angle_deg);
  const handles:SceneHandle[]=[{id:'mic-distance',point:center,radius:.035,label:'距離'},{id:'mic-angle',point:combined,radius:.035,label:'角度'}];
  meshes.push(lineMesh('rig/aim','handle',[center,combined]),lineMesh('rig/distance','ray',[origin,center]));
  if(actionPath){handles.push({id:'action',point:actionPath(state.action_pos),radius:.025,label:spec.action!.parameter});meshes.push(lineMesh('instrument/action-path','handle',Array.from({length:65},(_,i)=>actionPath(i/64))));}
  const r=Math.max(.05,distance(origin,close[0].pos)),cos=clamp(dot(sub(origin,close[0].pos),close[0].axis)/r,-1,1);
  return {state,origin,meshes,emitters,capsules,handles,reflections,actionPath,metrics:{distance_m,angle_deg,proximity_db:proximityDb(close[0].polar,r,cos),rt60:ROOMS[room].rt60,reflectionsEnabled:ROOMS[room].reflections}};
}
export function pickSceneHandle(scene:AcousticScene,ray:Ray3):SceneHandle|null {
  return scene.handles.map(h=>({h,t:raySphere(ray,h.point,h.radius)})).filter((v):v is {h:SceneHandle;t:number}=>v.t!==null).sort((a,b)=>a.t-b.t)[0]?.h??null;
}
/** 画面上で見えるハンドルと同じピクセル半径を使う UI 用ピック。 */
export function pickScreenHandle(scene:AcousticScene,camera:OrbitCamera,width:number,height:number,x:number,y:number,radius=10):SceneHandle|null {
  return scene.handles.map(h=>({h,p:projectPoint(h.point,camera,width,height)})).filter(({p})=>p.visible&&Math.hypot(p.x-x,p.y-y)<=radius).sort((a,b)=>Math.hypot(a.p.x-x,a.p.y-y)-Math.hypot(b.p.x-x,b.p.y-y))[0]?.h??null;
}
export function dragSceneHandle(scene:AcousticScene,id:SceneHandle['id'],ray:Ray3):Partial<AcousticSceneState>|null {
  if(id==='action')return scene.actionPath?{action_pos:actionParamFromRay(ray,scene.actionPath)}:null;
  const half=Math.max(...MIKINGS[scene.state.miking].sides.map(Math.abs));
  return micParamsFromRay(ray,scene.origin,roomBounds(scene.state.room),id==='mic-distance'?'distance':id==='mic-angle'?'angle':'combined',scene.state,half);
}
export function actionDspPatch(scene:AcousticScene):Record<string,number> {
  const action=INSTRUMENTS[scene.state.model].action;return action?{[action.parameter]:actionToDsp(scene.state.model,scene.state.action_pos)}:{};
}

export interface Acoustic3dTheme {
  background:string|CanvasGradient; text:string; mutedText:string; edge:string; shadow:string; grid:string; emitter:string; handle:string; negativePolar:string;
  materials:Record<MaterialTag,string>; font?:string;
}
export interface FaceShaderContext {
  mesh:Mesh3D; face:Face3D; center:Vec3; light:number; depth:number; theme:Acoustic3dTheme;
  /** 見る側へ向けた単位法線・面から視点への単位ベクトル・主光の向き。 */
  normal:Vec3; view:Vec3; lightDirection:Vec3;
  /** 描く多角形の頂点(ワールド座標)。メッシュが同じ間は同じ配列なので、覚える鍵にも使える。 */
  points:readonly Vec3[];
}
export interface FaceStyle {
  fill?:string; stroke?:string; opacity?:number; shade?:number; lineWidth?:number;
  /** 塗りの上に重ねる色(ハイライト・リム光)。 */
  overlays?:readonly {color:string;opacity:number}[];
  /** 面の上の細い線(木目・板の継ぎ目・網)。折れ目の線より先に引く。 */
  lines?:{segments:readonly (readonly [Vec3,Vec3])[];color:string;opacity:number;width?:number};
  /** 折れ目(材の角)の線。 */
  crease?:{color:string;opacity:number;width?:number};
}
export interface LineStyle { stroke?:string; opacity?:number; width?:number; dash?:readonly number[] }
export type MaterialShader=(input:FaceShaderContext)=>FaceStyle|void;
export interface RenderOptions {
  showRoom?:boolean; showPolar?:boolean; showReflections?:boolean; showMarkers?:boolean; showMetrics?:boolean; showLabels?:boolean;
  cutaway?:boolean; wireframe?:boolean; lightDirection?:Vec3; ambient?:number; markerRadius?:number;
  shaders?:Partial<Record<MaterialTag,MaterialShader>>;
  beforeMesh?:(mesh:Mesh3D)=>boolean|void;
  /** 線のメッシュの見た目。 */
  lineStyle?:(mesh:Mesh3D)=>LineStyle|void;
  /** 半径(m)を返した細い棒(弦・フレット)は、面ではなく 1 本の線で描く。 */
  thinRod?:(mesh:Mesh3D)=>number|void;
  /** 手前へ寄せて並べる量(m)。胴に貼り付いた部品が、奥の大きな面に隠れないように。 */
  depthBias?:(mesh:Mesh3D)=>number;
  /** 部屋を描いた後・物を描く前(床の影・目盛り)。 */
  afterRoom?:(ctx:CanvasRenderingContext2D,scene:AcousticScene,project:(p:Vec3)=>ReturnType<typeof projectPoint>)=>void;
  afterRender?:(ctx:CanvasRenderingContext2D,scene:AcousticScene,project:(p:Vec3)=>ReturnType<typeof projectPoint>)=>void;
}

// ---- 描く単位 ----
/** 三角形の組を四角形へまとめ、大きな面を割った物。割ると平均深度の並べ替えが正しくなる。 */
export interface FacePiece { face:Face3D; points:Vec3[]; center:Vec3; /** 辺 i→i+1 が材の角か */ crease:boolean[] }
const MAX_EDGE=.16,CREASE_COS=.6;
/** 輪郭を押し出した広い板。細長い三角形が多く、細かく割ると数千枚になるので粗く割る */
const WIDE=/^instrument\/(rim|soundboard|lid|body|top)$/;
const pieceCache=new WeakMap<Mesh3D,FacePiece[]>();
const centerOf=(points:readonly Vec3[]):Vec3=>scale(points.reduce(add,[0,0,0] as Vec3),1/points.length);
export function facePieces(m:Mesh3D):FacePiece[]{
  const hit=pieceCache.get(m);if(hit)return hit;
  const limit=m.part.startsWith('room/')?Infinity:WIDE.test(m.part)?.4:MAX_EDGE,out:FacePiece[]=[],edges=new Map<string,Vec3[]>(),key=(a:number,b:number)=>a<b?`${a}_${b}`:`${b}_${a}`;
  for(const f of m.faces)f.indices.forEach((a,i)=>{const k=key(a,f.indices[(i+1)%3]),list=edges.get(k);if(list)list.push(f.normal);else edges.set(k,[f.normal]);});
  const crease=(a:number,b:number)=>{const n=edges.get(key(a,b));return !n||n.length!==2||dot(n[0],n[1])<CREASE_COS;};
  const push=(face:Face3D,points:Vec3[],marks:boolean[])=>out.push({face,points,center:centerOf(points),crease:marks});
  const split=(face:Face3D,p:Vec3[],marks:boolean[])=>{
    const len=p.map((a,i)=>distance(a,p[(i+1)%3])),i=len.indexOf(Math.max(...len));if(len[i]<=limit)return void push(face,p,marks);
    const a=p[i],b=p[(i+1)%3],c=p[(i+2)%3],mid=lerp3(a,b,.5);
    split(face,[a,mid,c],[marks[i],false,marks[(i+2)%3]]);split(face,[mid,b,c],[marks[i],marks[(i+1)%3],false]);
  };
  for(let i=0;i<m.faces.length;i++){
    const f=m.faces[i],g=m.faces[i+1],spare=g&&dot(f.normal,g.normal)>.9999?f.indices.findIndex(v=>!g.indices.includes(v)):-1,far=spare>=0?g.indices.filter(v=>!f.indices.includes(v)):[];
    if(far.length===1){
      const ids=[f.indices[spare],f.indices[(spare+1)%3],far[0],f.indices[(spare+2)%3]],q=ids.map(v=>m.vertices[v]);
      const convex=q.every((p,j)=>{const b=q[(j+1)%4],c=q[(j+2)%4],e=sub(b,p),h=sub(c,b);return (e[1]*h[2]-e[2]*h[1])*f.normal[0]+(e[2]*h[0]-e[0]*h[2])*f.normal[1]+(e[0]*h[1]-e[1]*h[0])*f.normal[2]>1e-12;});
      if(convex){
        const marks=ids.map((v,j)=>crease(v,ids[(j+1)%4])),steps=(a:number,b:number)=>Math.max(1,Math.ceil(Math.max(a,b)/limit)),nu=steps(distance(q[0],q[1]),distance(q[3],q[2])),nv=steps(distance(q[1],q[2]),distance(q[0],q[3]));
        const at=(u:number,v:number)=>lerp3(lerp3(q[0],q[1],u/nu),lerp3(q[3],q[2],u/nu),v/nv);
        for(let v=0;v<nv;v++)for(let u=0;u<nu;u++)push(f,[at(u,v),at(u+1,v),at(u+1,v+1),at(u,v+1)],[marks[0]&&v===0,marks[1]&&u===nu-1,marks[2]&&v===nv-1,marks[3]&&u===0]);
        i++;continue;
      }
    }
    split(f,f.indices.map(v=>m.vertices[v]),f.indices.map((v,j)=>crease(v,f.indices[(j+1)%3])));
  }
  pieceCache.set(m,out);return out;
}
/** 外から見るときに外す手前の壁(視点がその壁の外にある)。 */
export function cutawayWalls(scene:AcousticScene,camera:OrbitCamera):Set<WallId>{
  const eye=cameraFrame(camera).eye,dims=ROOMS[scene.state.room].dims,out=new Set<WallId>();
  if(eye[0]<0)out.add('left');if(eye[0]>dims[0])out.add('right');if(eye[1]<0)out.add('front');if(eye[1]>dims[1])out.add('back');if(eye[2]<0)out.add('floor');if(eye[2]>dims[2])out.add('ceiling');
  return out;
}
/** 壁・その壁に付いた吸音パネルや窓が、どの面の物か。 */
function wallOf(m:Mesh3D,dims:Vec3):WallId|null{
  const id=m.part.slice(5);if(['left','right','front','back','ceiling','floor'].includes(id))return id as WallId;
  if(!m.faces.length)return null;const c=centerOf(m.vertices);
  return c[0]<.1?'left':c[0]>dims[0]-.1?'right':c[1]>dims[1]-.1?'back':null;
}
/** ビュー空間(前方 +Z)の多角形を近・遠クリップ面で切る。Sutherland–Hodgman 法。 */
function clipPolygon(points:Vec3[],near:number,far:number):Vec3[]{
  let out=points;for(const [plane,sign]of [[near,1],[far,-1]]){
    const src=out;out=[];for(let i=0;i<src.length;i++){const a=src[i],b=src[(i+1)%src.length],insideA=(a[2]-plane)*sign>=0,insideB=(b[2]-plane)*sign>=0;
      if(insideA)out.push(a);if(insideA!==insideB)out.push(lerp3(a,b,(plane-a[2])/(b[2]-a[2])));}
  }return out;
}
function clipLine(a:Vec3,b:Vec3,near:number,far:number):[Vec3,Vec3]|null {
  const dz=b[2]-a[2];let lo=0,hi=1;
  if(Math.abs(dz)<1e-12)return a[2]>=near&&a[2]<=far?[a,b]:null;
  const t1=(near-a[2])/dz,t2=(far-a[2])/dz;lo=Math.max(lo,Math.min(t1,t2));hi=Math.min(hi,Math.max(t1,t2));return lo<=hi?[lerp3(a,b,lo),lerp3(a,b,hi)]:null;
}
/** 絵の上の多角形を px だけ外へ太らせる。隣の面との継ぎ目に下地が透けないように(線でなぞると、陰や照り返しの色が継ぎ目だけ変わる)。 */
function inflate(pts:readonly {x:number;y:number}[],px:number){
  const n=pts.length,area=pts.reduce((s,p,i)=>{const q=pts[(i+1)%n];return s+p.x*q.y-q.x*p.y;},0),turn=area<0?-1:1;
  const normals=pts.map((p,i)=>{const q=pts[(i+1)%n],dx=q.x-p.x,dy=q.y-p.y,l=Math.hypot(dx,dy)||1;return {x:turn*dy/l,y:-turn*dx/l};});
  return pts.map((p,i)=>{const a=normals[(i+n-1)%n],b=normals[i],k=px/Math.max(.35,1+a.x*b.x+a.y*b.y);return {x:p.x+(a.x+b.x)*k,y:p.y+(a.y+b.y)*k};});
}
/** Canvas の CSS 色は必ず呼び出し側で解決したテーマ値を渡す。状態は save/restore で保全。 */
export function renderAcousticScene(ctx:CanvasRenderingContext2D,width:number,height:number,scene:AcousticScene,camera:OrbitCamera,theme:Acoustic3dTheme,opts:RenderOptions={}):void {
  if(width<=0||height<=0)return;
  const {eye,right,up,forward}=cameraFrame(camera),{near,far}=camera,k=height/(2*Math.tan(camera.fov/2)),light=normalize(opts.lightDirection??[-.5,-.7,1]),ambient=clamp(opts.ambient??.35,0,1);
  const halfW=width*.5,halfH=height*.5;
  const project=(p:Vec3)=>{const dx=p[0]-eye[0],dy=p[1]-eye[1],dz=p[2]-eye[2],x=dx*right[0]+dy*right[1]+dz*right[2],y=dx*up[0]+dy*up[1]+dz*up[2],z=dx*forward[0]+dy*forward[1]+dz*forward[2],iz=k/(Math.abs(z)<1e-10?1e-10:z);return {x:halfW+x*iz,y:halfH-y*iz,depth:z,visible:z>=near&&z<=far};};
  const view=(p:Vec3):Vec3=>{const x=p[0]-eye[0],y=p[1]-eye[1],z=p[2]-eye[2];return [x*right[0]+y*right[1]+z*right[2],x*up[0]+y*up[1]+z*up[2],x*forward[0]+y*forward[1]+z*forward[2]];};
  type P2={x:number;y:number};const flat=(v:Vec3):P2=>({x:halfW+v[0]*k/v[2],y:halfH-v[1]*k/v[2]});
  const outside=(p:readonly P2[])=>{let l=true,r=true,t=true,b=true;for(let i=0;i<p.length;i++){const q=p[i];if(q.x>=0)l=false;if(q.x<=width)r=false;if(q.y>=0)t=false;if(q.y<=height)b=false;if(!l&&!r&&!t&&!b)return false;}return true;};
  /** layer: 0 = 部屋(必ず奥)、1 = 物、2 = 反射の線。rank は部屋の中の順(床・壁 → 目盛り → 壁の部品)。 */
  type Draw={mesh:Mesh3D;pts:P2[];layer:number;rank:number;depth:number;light?:number;style?:FaceStyle|void;crease?:boolean[];width?:number};const queue:Draw[]=[];
  const cut=opts.cutaway===false?new Set<WallId>():cutawayWalls(scene,camera),dims=ROOMS[scene.state.room].dims;
  for(const m of scene.meshes){
    const inRoom=m.part.startsWith('room/'),ray=m.part.startsWith('reflection/');
    if(opts.beforeMesh?.(m)===false||opts.showRoom===false&&inRoom||opts.showPolar===false&&m.material==='polar'||opts.showReflections===false&&ray)continue;
    if(inRoom&&cut.size&&m.part!=='room/floor'){const wall=wallOf(m,dims);if(wall&&cut.has(wall))continue;}
    const layer=inRoom?0:ray?2:1,rank=!inRoom?0:m.edges.length?1:m.material==='wall'||m.material==='floor'?0:2,bias=opts.depthBias?.(m)??0;
    const pushLine=(from:Vec3,to:Vec3,width?:number)=>{const c=clipLine(view(from),view(to),near,far);if(!c)return;const pts=c.map(flat);if(!outside(pts))queue.push({mesh:m,pts,layer,rank,depth:(c[0][2]+c[1][2])/2-bias,width});};
    const rod=opts.thinRod?.(m);
    if(rod&&m.vertices.length>2){
      const a=m.vertices[m.vertices.length-2],b=m.vertices[m.vertices.length-1],n=Math.max(1,Math.ceil(distance(a,b)/MAX_EDGE));
      for(let i=0;i<n;i++)pushLine(lerp3(a,b,i/n),lerp3(a,b,(i+1)/n),Math.max(.7,2*rod*k/Math.max(near,view(lerp3(a,b,(i+.5)/n))[2])));
      continue;
    }
    const shader=opts.shaders?.[m.material];
    for(const piece of facePieces(m)){
      const n=piece.face.normal,p0=piece.points[0];
      const toward=n[0]*(eye[0]-p0[0])+n[1]*(eye[1]-p0[1])+n[2]*(eye[2]-p0[2]);
      if(!m.doubleSided&&toward<=0)continue;
      const plen=piece.points.length;
      let v:Vec3[]=new Array(plen);
      let minZ=Infinity,maxZ=-Infinity,sumZ=0;
      for(let i=0;i<plen;i++){const vp=view(piece.points[i]);v[i]=vp;const z=vp[2];if(z<minZ)minZ=z;if(z>maxZ)maxZ=z;sumZ+=z;}
      let crease:boolean[]|undefined=piece.crease;
      if(minZ<near||maxZ>far){
        v=clipPolygon(v,near,far);crease=undefined;if(v.length<3)continue;
        sumZ=0;for(let i=0;i<v.length;i++)sumZ+=v[i][2];
      }
      const pts:P2[]=new Array(v.length);
      for(let i=0;i<v.length;i++)pts[i]=flat(v[i]);
      if(outside(pts))continue;
      const ndl=n[0]*light[0]+n[1]*light[1]+n[2]*light[2];
      const lambert=ambient+(1-ambient)*Math.max(0,m.doubleSided?Math.abs(ndl):ndl),depth=sumZ/v.length;
      let style:FaceStyle|void=undefined;
      if(shader){
        const vx=eye[0]-piece.center[0],vy=eye[1]-piece.center[1],vz=eye[2]-piece.center[2];
        const vl=Math.hypot(vx,vy,vz),ivl=vl>1e-10?1/vl:0;
        style=shader({mesh:m,face:piece.face,center:piece.center,depth,light:lambert,theme,normal:toward<0?[-n[0],-n[1],-n[2]]:n,view:[vx*ivl,vy*ivl,vz*ivl],lightDirection:light,points:piece.points});
        if(style?.opacity===0)continue;
      }
      queue.push({mesh:m,pts,layer,rank,depth:depth-bias,light:lambert,style,crease});
    }
    for(const [a,b]of m.edges)pushLine(m.vertices[a],m.vertices[b]);
  }
  queue.sort((a,b)=>a.layer-b.layer||a.rank-b.rank||b.depth-a.depth);
  const trace=(pts:readonly P2[])=>{ctx.beginPath();ctx.moveTo(pts[0].x,pts[0].y);for(let i=1;i<pts.length;i++)ctx.lineTo(pts[i].x,pts[i].y);};
  ctx.save();try{
    ctx.fillStyle=theme.background;ctx.fillRect(0,0,width,height);ctx.lineJoin='round';ctx.lineCap='round';
    let roomDone=false;const endRoom=()=>{if(!roomDone){roomDone=true;opts.afterRoom?.(ctx,scene,project);ctx.globalAlpha=1;}};
    for(const item of queue){const {mesh:m,pts,style}=item;if(item.layer>0)endRoom();
      if(item.light===undefined){
        const s=opts.lineStyle?.(m);ctx.globalAlpha=clamp(s?.opacity??m.opacity,0,1);ctx.strokeStyle=s?.stroke??(m.material==='floor'?theme.grid:theme.materials[m.material]);ctx.lineWidth=item.width??s?.width??1;
        if(s?.dash)ctx.setLineDash([...s.dash]);trace(pts);ctx.stroke();if(s?.dash)ctx.setLineDash([]);continue;
      }
      const opacity=clamp(style?.opacity??m.opacity,0,1),fill=style?.fill??(m.polarity===-1?theme.negativePolar:theme.materials[m.material]);
      trace(opacity===1&&!style?.stroke&&!opts.wireframe?inflate(pts,.55):pts);ctx.closePath();ctx.globalAlpha=opacity;ctx.fillStyle=fill;ctx.fill();
      const shade=clamp(style?.shade??1-item.light,0,1);if(shade>0){ctx.globalAlpha=opacity*shade;ctx.fillStyle=theme.shadow;ctx.fill();}
      for(const o of style?.overlays??[])if(o.opacity>.01){ctx.globalAlpha=opacity*clamp(o.opacity,0,1);ctx.fillStyle=o.color;ctx.fill();}
      if(opts.wireframe||style?.stroke){ctx.globalAlpha=opacity;ctx.strokeStyle=style?.stroke??theme.edge;ctx.lineWidth=style?.lineWidth??.6;ctx.stroke();}
      if(style?.lines?.segments.length){
        ctx.beginPath();for(const [a,b]of style.lines.segments){const c=clipLine(view(a),view(b),near,far);if(!c)continue;const p=flat(c[0]),q=flat(c[1]);ctx.moveTo(p.x,p.y);ctx.lineTo(q.x,q.y);}
        ctx.globalAlpha=opacity*style.lines.opacity;ctx.strokeStyle=style.lines.color;ctx.lineWidth=style.lines.width??.7;ctx.stroke();
      }
      if(style?.crease&&item.crease?.includes(true)){
        ctx.beginPath();item.crease.forEach((on,i)=>{if(!on)return;const a=pts[i],b=pts[(i+1)%pts.length];ctx.moveTo(a.x,a.y);ctx.lineTo(b.x,b.y);});
        ctx.globalAlpha=opacity*style.crease.opacity;ctx.strokeStyle=style.crease.color;ctx.lineWidth=style.crease.width??.7;ctx.stroke();
      }
    }
    endRoom();
    ctx.globalAlpha=1;ctx.font=theme.font??'12px sans-serif';
    if(opts.showMarkers!==false){
      const markers=[...scene.emitters.map(e=>({point:e.world,label:e.name,color:theme.emitter})),...scene.handles.map(h=>({point:h.point,label:h.label,color:theme.handle}))];
      for(const m of markers){const p=project(m.point);if(!p.visible)continue;ctx.beginPath();ctx.arc(p.x,p.y,opts.markerRadius??5,0,2*Math.PI);ctx.fillStyle=m.color;ctx.fill();ctx.strokeStyle=theme.background;ctx.lineWidth=1.5;ctx.stroke();if(opts.showLabels!==false){ctx.fillStyle=theme.text;ctx.fillText(m.label,p.x+8,p.y-7);}}
    }
    if(opts.showMetrics!==false){ctx.fillStyle=theme.text;ctx.fillText(`${scene.metrics.distance_m.toFixed(2)} m  /  ${scene.metrics.angle_deg.toFixed(1)}°`,12,height-30);ctx.fillStyle=theme.mutedText;ctx.fillText(`近接 +${scene.metrics.proximity_db.toFixed(1)} dB  /  ${scene.metrics.reflectionsEnabled?`RT60 ${scene.metrics.rt60.toFixed(2)} s`:'反射なし'}`,12,height-12);}
    opts.afterRender?.(ctx,scene,project);
  }finally{ctx.restore();}
}
