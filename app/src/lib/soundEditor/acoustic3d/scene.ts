import { actionParamFromRay, add, cameraFrame, clamp, distance, dot, finite, firstOrderReflections, micDragHandle, micParamsFromRay, normalize, projectPoint, raySphere, scale, sub, worldToView } from './math3d';
import type { OrbitCamera, Ray3, ReflectionPath, Vec3 } from './math3d';
import { actionFromDsp, actionToDsp, INSTRUMENTS, instrumentOrigin, microphoneRig, MIKINGS, pointOnActionPath, proximityDb, ROOMS, ROOM_MIC_DEFAULTS, roomBounds, roomMicrophones, sourceWorldPosition } from './specs';
import type { CapsulePlacement, InstrumentId, MicId, MikingId, ModelId, PolarId, RoomId, SourcePoint } from './specs';
import { buildInstrumentMeshes, buildPolarMeshes, buildRigMeshes, buildRoomMeshes, lineMesh } from './models';
import type { Face3D, MaterialTag, Mesh3D } from './models';

export interface AcousticSceneState {
  instrument?: InstrumentId; model: ModelId;
  room?: RoomId | 'auto'; miking?: MikingId | 'auto'; mic?: MicId | 'auto'; polar?: PolarId;
  /** 0 または未指定は Rust と同じ auto。 */
  distance_m?: number; angle_deg?: number; room_mic?: number;
  /** 表示上の正規化位置。DSP へ渡すときは actionToDsp を使う。 */
  action_pos?: number; size?: number; material?: number; lid_open?: number;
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
export function buildAcousticScene(input:AcousticSceneState):AcousticScene {
  const state=resolveSceneState(input),{model,room,miking,mic,polar,distance_m,angle_deg}=state,origin=instrumentOrigin(room),spec=INSTRUMENTS[model];
  const close=microphoneRig(room,miking,polar,distance_m,angle_deg),far=roomMicrophones(room,distance_m),capsules=[...close,...far];
  const drawn=[...(miking==='mono_close'?close.slice(0,1):close),...far];
  const meshes=[...buildRoomMeshes(room),...buildInstrumentMeshes(model,origin,state),...buildRigMeshes(drawn,mic),...drawn.flatMap(c=>buildPolarMeshes(c))];
  const emitters=spec.sources.map((s,i)=>({...s,id:`source-${i}`,world:sourceWorldPosition(s,room)}));
  const reflections:SceneReflection[]=[];
  for(const source of emitters)for(const c of drawn)for(const path of firstOrderReflections(source.world,c.pos,roomBounds(room))){
    const active=ROOMS[room].reflections&&(!c.room||state.room_mic>0);reflections.push({...path,sourceId:source.id,capsuleId:c.id,active});
    if(active){const ray=lineMesh(`reflection/${source.id}/${c.id}/${path.wall}`,'ray',path.points);ray.opacity=c.room?.13*state.room_mic:.18;meshes.push(ray);}
  }
  const actionPath=spec.action?(t:number)=>add(origin,pointOnActionPath(model,t)):null;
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
  background:string; text:string; mutedText:string; edge:string; shadow:string; grid:string; emitter:string; handle:string; negativePolar:string;
  materials:Record<MaterialTag,string>; font?:string;
}
export interface FaceShaderContext { mesh:Mesh3D; face:Face3D; center:Vec3; light:number; depth:number; theme:Acoustic3dTheme }
export interface FaceStyle { fill?:string; stroke?:string; opacity?:number; shade?:number; lineWidth?:number }
export type MaterialShader=(input:FaceShaderContext)=>FaceStyle|void;
export interface RenderOptions {
  showRoom?:boolean; showPolar?:boolean; showReflections?:boolean; showMarkers?:boolean; showMetrics?:boolean; showLabels?:boolean;
  cutaway?:boolean; wireframe?:boolean; lightDirection?:Vec3; ambient?:number; markerRadius?:number;
  shaders?:Partial<Record<MaterialTag,MaterialShader>>;
  beforeMesh?:(mesh:Mesh3D)=>boolean|void;
  afterRender?:(ctx:CanvasRenderingContext2D,scene:AcousticScene,project:(p:Vec3)=>ReturnType<typeof projectPoint>)=>void;
}
/** 近・遠クリップ面をまたぐポリゴンも描画できる Sutherland–Hodgman 法。 */
function clipPolygon(points:Vec3[],camera:OrbitCamera):Vec3[]{
  let out=points;for(const [plane,sign]of [[camera.near,1],[camera.far,-1]]){
    const src=out;out=[];for(let i=0;i<src.length;i++){const a=src[i],b=src[(i+1)%src.length],az=worldToView(a,camera)[2],bz=worldToView(b,camera)[2],insideA=(az-plane)*sign>=0,insideB=(bz-plane)*sign>=0;
      if(insideA)out.push(a);if(insideA!==insideB)out.push(add(a,scale(sub(b,a),(plane-az)/(bz-az))));}
  }return out;
}
function clipLine(a:Vec3,b:Vec3,camera:OrbitCamera):Vec3[] {
  const az=worldToView(a,camera)[2],bz=worldToView(b,camera)[2];let lo=0,hi=1;
  if(Math.abs(bz-az)<1e-12)return az>=camera.near&&az<=camera.far?[a,b]:[];
  const t1=(camera.near-az)/(bz-az),t2=(camera.far-az)/(bz-az);lo=Math.max(lo,Math.min(t1,t2));hi=Math.min(hi,Math.max(t1,t2));return lo<=hi?[add(a,scale(sub(b,a),lo)),add(a,scale(sub(b,a),hi))]:[];
}
/** Canvas の CSS 色は必ず呼び出し側で解決したテーマ値を渡す。状態は save/restore で保全。 */
export function renderAcousticScene(ctx:CanvasRenderingContext2D,width:number,height:number,scene:AcousticScene,camera:OrbitCamera,theme:Acoustic3dTheme,opts:RenderOptions={}):void {
  if(width<=0||height<=0)return;
  const frame=cameraFrame(camera),light=normalize(opts.lightDirection??[-.5,-.7,1]),ambient=clamp(opts.ambient??.35,0,1),project=(p:Vec3)=>projectPoint(p,camera,width,height);
  type Draw={mesh:Mesh3D;points:Vec3[];depth:number;face?:Face3D;center:Vec3};const queue:Draw[]=[];
  for(const m of scene.meshes){
    if(opts.beforeMesh?.(m)===false||opts.showRoom===false&&m.part.startsWith('room/')||opts.showPolar===false&&m.material==='polar'||opts.showReflections===false&&m.part.startsWith('reflection/'))continue;
    if(opts.cutaway!==false && m.material==='wall'){
      const [w,d,h]=ROOMS[scene.state.room].dims;
      if(m.part==='room/ceiling'&&frame.eye[2]>h||m.part==='room/front'&&frame.eye[1]<0||m.part==='room/back'&&frame.eye[1]>d||m.part==='room/left'&&frame.eye[0]<0||m.part==='room/right'&&frame.eye[0]>w)continue;
    }
    for(const f of m.faces){const points=f.indices.map(i=>m.vertices[i]),center=scale(add(add(points[0],points[1]),points[2]),1/3);
      if(!m.doubleSided&&dot(f.normal,sub(frame.eye,center))<=0)continue;const clipped=clipPolygon(points,camera);if(clipped.length<3)continue;
      queue.push({mesh:m,points:clipped,depth:clipped.reduce((s,p)=>s+worldToView(p,camera)[2],0)/clipped.length,face:f,center});
    }
    for(const [a,b]of m.edges){const points=clipLine(m.vertices[a],m.vertices[b],camera);if(points.length<2)continue;const center=scale(add(points[0],points[1]),.5);queue.push({mesh:m,points,center,depth:worldToView(center,camera)[2]});}
  }
  queue.sort((a,b)=>b.depth-a.depth);
  ctx.save();try{
    ctx.fillStyle=theme.background;ctx.fillRect(0,0,width,height);ctx.lineJoin='round';ctx.lineCap='round';
    for(const item of queue){const {mesh:m,face,center,depth}=item,pts=item.points.map(project);
      const lambert=face?ambient+(1-ambient)*Math.max(0,m.doubleSided?Math.abs(dot(face.normal,light)):dot(face.normal,light)):1;
      const custom=face?opts.shaders?.[m.material]?.({mesh:m,face,center,depth,light:lambert,theme}):undefined;
      const opacity=clamp(custom?.opacity??m.opacity,0,1);ctx.globalAlpha=opacity;ctx.beginPath();ctx.moveTo(pts[0].x,pts[0].y);for(const p of pts.slice(1))ctx.lineTo(p.x,p.y);
      if(face){ctx.closePath();ctx.fillStyle=custom?.fill??(m.polarity===-1?theme.negativePolar:theme.materials[m.material]);ctx.fill();
        const shade=clamp(custom?.shade??1-lambert,0,1);if(shade>0){ctx.globalAlpha=opacity*shade;ctx.fillStyle=theme.shadow;ctx.fill();ctx.globalAlpha=opacity;}
      }
      if(!face||opts.wireframe||custom?.stroke){ctx.strokeStyle=custom?.stroke??(m.material==='floor'?theme.grid:face?theme.edge:theme.materials[m.material]);ctx.lineWidth=custom?.lineWidth??(face?.6:1);ctx.stroke();}
    }
    ctx.globalAlpha=1;ctx.font=theme.font??'12px sans-serif';
    if(opts.showMarkers!==false){
      const markers=[...scene.emitters.map(e=>({point:e.world,label:e.name,color:theme.emitter})),...scene.handles.map(h=>({point:h.point,label:h.label,color:theme.handle}))];
      for(const m of markers){const p=project(m.point);if(!p.visible)continue;ctx.beginPath();ctx.arc(p.x,p.y,opts.markerRadius??5,0,2*Math.PI);ctx.fillStyle=m.color;ctx.fill();ctx.strokeStyle=theme.background;ctx.lineWidth=1.5;ctx.stroke();if(opts.showLabels!==false){ctx.fillStyle=theme.text;ctx.fillText(m.label,p.x+8,p.y-7);}}
    }
    if(opts.showMetrics!==false){ctx.fillStyle=theme.text;ctx.fillText(`${scene.metrics.distance_m.toFixed(2)} m  /  ${scene.metrics.angle_deg.toFixed(1)}°`,12,height-30);ctx.fillStyle=theme.mutedText;ctx.fillText(`近接 +${scene.metrics.proximity_db.toFixed(1)} dB  /  ${scene.metrics.reflectionsEnabled?`RT60 ${scene.metrics.rt60.toFixed(2)} s`:'反射なし'}`,12,height-12);}
    opts.afterRender?.(ctx,scene,project);
  }finally{ctx.restore();}
}
