import { add, cross, dot, length, lerp3, normalize, scale, sub } from './math3d';
import type { Vec3 } from './math3d';
import { CAPSULES, HEIGHT, INSTRUMENTS, ROOMS, pointOnActionPath, polarGain } from './specs';
import type { CapsulePlacement, MicId, ModelId, RoomId } from './specs';

export const MATERIAL_IDS = ['wood','spruce','ebony','brass','steel','membrane','felt','glass','stone','wall','panel','floor','mic_body','mic_grille','stand','polar','ray','emitter','handle'] as const;
export type MaterialTag = typeof MATERIAL_IDS[number];
export interface Face3D { indices: readonly [number,number,number]; normal: Vec3 }
export interface Mesh3D {
  part: string; material: MaterialTag; vertices: Vec3[]; faces: Face3D[];
  /** 線はポリゴンと分離し、ゼロ面積の擬似面を作らない。 */
  edges: (readonly [number,number])[];
  opacity: number; doubleSided: boolean; polarity?: 1 | -1;
}
export interface ModelOptions { action_pos: number; lid_open: number; size: number; material: number }
export function mesh(part: string, material: MaterialTag, opacity = 1, doubleSided = false): Mesh3D { return {part,material,vertices:[],faces:[],edges:[],opacity,doubleSided}; }
function triangle(m: Mesh3D, a: number, b: number, c: number, outward?: Vec3) {
  let n = cross(sub(m.vertices[b],m.vertices[a]),sub(m.vertices[c],m.vertices[a]));
  if (length(n)<1e-12) return;
  if (outward && dot(n,outward)<0) { [b,c]=[c,b]; n=scale(n,-1); }
  m.faces.push({indices:[a,b,c],normal:normalize(n)});
}
function quad(m: Mesh3D,a:number,b:number,c:number,d:number,outward?:Vec3) { triangle(m,a,b,c,outward); triangle(m,a,c,d,outward); }
export function lineMesh(part: string, material: MaterialTag, points: readonly Vec3[], closed=false): Mesh3D {
  const m=mesh(part,material); m.vertices=[...points]; for(let i=1;i<points.length;i++)m.edges.push([i-1,i]); if(closed && points.length>2)m.edges.push([points.length-1,0]); return m;
}
export function boxMesh(part:string,material:MaterialTag,center:Vec3,size:Vec3):Mesh3D {
  const m=mesh(part,material);
  for(let z=-1;z<=1;z+=2)for(let y=-1;y<=1;y+=2)for(let x=-1;x<=1;x+=2)m.vertices.push(add(center,[x*size[0]/2,y*size[1]/2,z*size[2]/2]));
  quad(m,0,1,3,2,[0,0,-1]);quad(m,4,5,7,6,[0,0,1]);quad(m,0,1,5,4,[0,-1,0]);quad(m,2,3,7,6,[0,1,0]);quad(m,0,2,6,4,[-1,0,0]);quad(m,1,3,7,5,[1,0,0]);return m;
}
/** 各輪の中心と半径を渡す掃引管。開口ベルでは caps=false。 */
export function tubeMesh(part:string,material:MaterialTag,points:readonly Vec3[],radii:number|readonly number[],segments=12,caps=true):Mesh3D {
  const m=mesh(part,material); let previous:Vec3|undefined;
  for(let i=0;i<points.length;i++) {
    const axis=normalize(sub(points[Math.min(points.length-1,i+1)],points[Math.max(0,i-1)]));
    let u=previous?normalize(sub(previous,scale(axis,dot(previous,axis)))):normalize(cross(axis,Math.abs(axis[2])<.9?[0,0,1]:[0,1,0]));
    if(length(u)<.5)u=normalize(cross(axis,[1,0,0])); const v=cross(axis,u);previous=u;
    const r=typeof radii==='number'?radii:radii[i];
    for(let j=0;j<segments;j++){const a=2*Math.PI*j/segments;m.vertices.push(add(points[i],add(scale(u,r*Math.cos(a)),scale(v,r*Math.sin(a)))));}
  }
  for(let i=0;i<points.length-1;i++)for(let j=0;j<segments;j++) {
    const a=i*segments+j,b=i*segments+(j+1)%segments,c=b+segments,d=a+segments;
    const outward=sub(lerp3(m.vertices[a],m.vertices[b],.5),points[i]);quad(m,a,b,c,d,outward);
  }
  if(caps)for(const i of [0,points.length-1]) {
    const at=m.vertices.push(points[i])-1, outward=normalize(sub(points[i],points[i===0?1:i-1]));
    for(let j=0;j<segments;j++)triangle(m,at,i*segments+j,i*segments+(j+1)%segments,outward);
  }
  return m;
}
/** Z 軸回転体。極は一点へ集約し、退化した四角形を作らない。 */
export function latheMesh(part:string,material:MaterialTag,center:Vec3,profile:readonly (readonly [number,number])[],segments=32):Mesh3D {
  const m=mesh(part,material),rings:number[][]=[];
  for(const [r,z] of profile) {
    const ring:number[]=[]; for(let i=0;i<(r===0?1:segments);i++){const a=i*2*Math.PI/segments;ring.push(m.vertices.push(add(center,[r*Math.cos(a),r*Math.sin(a),z]))-1);}rings.push(ring);
  }
  for(let k=0;k<rings.length-1;k++)for(let i=0;i<segments;i++){
    const a=rings[k],b=rings[k+1],j=(i+1)%segments;
    // 輪郭は下端から上端へ並べる。面法線は外側へ。
    if(a.length===1)triangle(m,a[0],b[j],b[i]);else if(b.length===1)triangle(m,a[i],a[j],b[0]);else quad(m,a[i],a[j],b[j],b[i]);
  }
  return m;
}
export function transformMesh(m:Mesh3D,transform:(p:Vec3)=>Vec3):Mesh3D {
  const out={...m,vertices:m.vertices.map(transform),faces:[] as Face3D[]};
  const zero=transform([0,0,0]),x=sub(transform([1,0,0]),zero),y=sub(transform([0,1,0]),zero),z=sub(transform([0,0,1]),zero),mirrored=dot(cross(x,y),z)<0;
  for(const f of m.faces){const [a,b,c]=f.indices;triangle(out,a,mirrored?c:b,mirrored?b:c);}return out;
}
type V2=readonly [number,number];
function triangulate(poly:readonly V2[]):number[][] {
  const cross2=(a:V2,b:V2,c:V2)=>(b[0]-a[0])*(c[1]-a[1])-(b[1]-a[1])*(c[0]-a[0]);
  const area=poly.reduce((s,p,i)=>s+p[0]*poly[(i+1)%poly.length][1]-p[1]*poly[(i+1)%poly.length][0],0);
  const ids=poly.map((_,i)=>i);if(area<0)ids.reverse();const faces:number[][]=[];
  while(ids.length>3){let found=false;for(let i=0;i<ids.length;i++){
    const a=ids[(i+ids.length-1)%ids.length],b=ids[i],c=ids[(i+1)%ids.length];if(cross2(poly[a],poly[b],poly[c])<=1e-12)continue;
    if(ids.some(p=>p!==a&&p!==b&&p!==c&&cross2(poly[a],poly[b],poly[p])>=0&&cross2(poly[b],poly[c],poly[p])>=0&&cross2(poly[c],poly[a],poly[p])>=0))continue;
    faces.push([a,b,c]);ids.splice(i,1);found=true;break;
  }if(!found)throw new Error('自己交差した輪郭です');}faces.push(ids);return faces;
}
/** XY 輪郭を Z 方向へ押し出す。凹形状の面は耳切り法で三角形化。 */
export function extrudeMesh(part:string,material:MaterialTag,outline:readonly V2[],bottom:number,top:number):Mesh3D {
  const m=mesh(part,material),n=outline.length;
  m.vertices=[...outline.map(([x,y]):Vec3=>[x,y,bottom]),...outline.map(([x,y]):Vec3=>[x,y,top])];
  for(const [a,b,c]of triangulate(outline)){triangle(m,a,b,c,[0,0,-1]);triangle(m,a+n,b+n,c+n,[0,0,1]);}
  const signed=outline.reduce((s,p,i)=>s+p[0]*outline[(i+1)%n][1]-p[1]*outline[(i+1)%n][0],0);
  for(let i=0;i<n;i++){const j=(i+1)%n,dx=outline[j][0]-outline[i][0],dy=outline[j][1]-outline[i][1];quad(m,i,j,j+n,i+n,scale([dy,-dx,0],Math.sign(signed)));}return m;
}
function smoothOutline(points:readonly V2[],steps=4):V2[]{
  const out:V2[]=[];for(let i=0;i<points.length;i++)for(let k=0;k<steps;k++){
    const t=k/steps,p0=points[(i+points.length-1)%points.length],p1=points[i],p2=points[(i+1)%points.length],p3=points[(i+2)%points.length];
    out.push([0,1].map(j=>.5*((2*p1[j])+(-p0[j]+p2[j])*t+(2*p0[j]-5*p1[j]+4*p2[j]-p3[j])*t*t+(-p0[j]+3*p1[j]-3*p2[j]+p3[j])*t*t*t)) as unknown as V2);
  }return out;
}
function rod(part:string,mat:MaterialTag,a:Vec3,b:Vec3,r=.008){return tubeMesh(part,mat,[a,b],r,8);}
function stand(part:string,at:Vec3):Mesh3D[]{
  const base:Vec3=[at[0],at[1],.04],out=[rod(`${part}/shaft`,'stand',base,at,.012)];
  for(let i=0;i<3;i++){const a=i*2*Math.PI/3;out.push(rod(`${part}/foot-${i}`,'stand',add(base,[0,0,.1]),add(base,[.24*Math.cos(a),.24*Math.sin(a),-.02]),.012));}return out;
}
export function buildRoomMeshes(room:RoomId):Mesh3D[]{
  const {dims:[w,d,h],panelCount}=ROOMS[room];const out=[boxMesh('room/floor','floor',[w/2,d/2,-.025],[w,d,.05])];
  const walls:[string,Vec3,Vec3][]=[['left',[0,d/2,h/2],[.015,d,h]],['right',[w,d/2,h/2],[.015,d,h]],['front',[w/2,0,h/2],[w,.015,h]],['back',[w/2,d,h/2],[w,.015,h]],['ceiling',[w/2,d/2,h],[w,d,.015]]];
  for(const [id,c,s]of walls){const m=boxMesh(`room/${id}`,'wall',c,s);m.opacity=.09;m.doubleSided=true;out.push(m);}
  for(let x=0;x<=w;x+=.5)out.push(lineMesh(`room/grid-x-${x}`,'floor',[[x,0,.002],[x,d,.002]]));
  for(let y=0;y<=d;y+=.5)out.push(lineMesh(`room/grid-y-${y}`,'floor',[[0,y,.002],[w,y,.002]]));
  for(let i=0;i<panelCount;i++){
    const side=i%2,n=Math.floor(i/2),count=Math.ceil(panelCount/2),y=(n+1)*d/(count+1);
    out.push(boxMesh(`room/panel-${i}`,'panel',[side?w-.05:.05,y,h*.58],[.08,Math.min(.7,d/(count+1)*.7),Math.min(1.2,h*.48)]));
  }
  // 調整室の窓(見た目だけ。計算用の仮想室には置かない)
  if(panelCount){const ww=Math.min(1.4,w*.3),x=w*.77;out.push(boxMesh('room/window-frame','wood',[x,d-.02,1.55],[ww+.12,.025,.92]),boxMesh('room/window','glass',[x,d-.038,1.55],[ww,.01,.8]));}
  out.push(lineMesh('room/reference-height','stand',[[.15,d-.15,0],[.15,d-.15,HEIGHT],[.3,d-.15,HEIGHT]]));return out;
}
function piano(model:ModelId,opts:ModelOptions):Mesh3D[]{
  const grand=model==='grand_piano',out:Mesh3D[]=[];
  if(grand){
    const outline=smoothOutline([[-.72,-.65],[.72,-.65],[.68,-.2],[.35,.3],[.18,.78],[-.4,.82],[-.7,.55]],5);
    // 響板に隠れる側板の上面は作らず、縁だけを輪にする(ほぼ同じ高さの面が重なると、描く順が決まらない)
    const inner=outline.map(([x,y]):V2=>[x*.93,.05+(y-.05)*.93]),rim=extrudeMesh('instrument/rim','ebony',outline,-.23,0),cap=mesh('instrument/rim-top','ebony'),n=outline.length;
    rim.faces=rim.faces.filter(f=>f.normal[2]<.9);
    cap.vertices=[...outline,...inner].map(([x,y]):Vec3=>[x,y,0]);for(let i=0;i<n;i++)quad(cap,i,(i+1)%n,(i+1)%n+n,i+n,[0,0,1]);
    out.push(rim,cap,extrudeMesh('instrument/soundboard','spruce',inner,-.02,0),boxMesh('instrument/plate','brass',[0,-.53,.007],[1.28,.07,.006]));
    const lid=extrudeMesh('instrument/lid','ebony',outline,0,.025),a=opts.lid_open*.65;
    out.push(transformMesh(lid,([x,y,z])=>[-.72+(x+.72)*Math.cos(a),y,.03+z+(x+.72)*Math.sin(a)]));
    out.push(rod('instrument/lid-prop','wood',[.45,.05,0],[.45,.05,.03+1.17*Math.sin(a)],.012));
    for(const [i,[x,y]]of ([[-.62,-.55],[.62,-.55],[-.2,.65]] as V2[]).entries())out.push(boxMesh(`instrument/leg-${i}`,'ebony',[x,y,-.67],[.09,.09,.86]));
    for(let i=0;i<20;i++)out.push(rod(`instrument/string-${i}`,'steel',[-.6+i*.06,-.5,.01],[-.6+i*.043,.68-i*.032,.01],.001));
  }else{
    out.push(boxMesh('instrument/cabinet','wood',[0,.12,-.38],[1.5,.33,1.45]),boxMesh('instrument/front-board','spruce',[0,-.055,-.1],[1.38,.018,.55]),boxMesh('instrument/keyboard-bed','ebony',[0,-.24,-.35],[1.45,.4,.07]));
  }
  const keyZ=grand?-.18:-.30,y=grand?-.72:-.29;
  for(let i=0;i<36;i++){const x=-.65+i*.037;out.push(boxMesh(`instrument/key-white-${i}`,'membrane',[x,y,keyZ],[.034,.18,.025]));if(![2,6].includes(i%7))out.push(boxMesh(`instrument/key-black-${i}`,'ebony',[x+.018,y+.04,keyZ+.025],[.021,.1,.025]));}
  for(let i=0;i<3;i++)out.push(boxMesh(`instrument/pedal-${i}`,'brass',[(i-1)*.07,-.6,-1.02],[.04,.14,.025]));return out;
}
function strings(model:ModelId,opts:ModelOptions):Mesh3D[]{
  const s=INSTRUMENTS[model],guitar=model.includes('guitar'),[w,d,h]=s.dimensions,bow=s.instrument==='acoustic_bow';const out:Mesh3D[]=[];
  const outline=smoothOutline([[-.28,-.48],[-.48,-.28],[-.34,-.02],[-.28,.1],[-.39,.3],[-.2,.5],[.2,.5],[.39,.3],[.28,.1],[.34,-.02],[.48,-.28],[.28,-.48]],4);
  const bodyLength=guitar?.48:h*.58,bodyWidth=guitar?h:w;
  const body=extrudeMesh('instrument/body','wood',outline.map(([x,z])=>[x*bodyWidth,z*bodyLength]),-d/2,d/2);
  body.faces=body.faces.filter(f=>f.normal[2]>-.9); // 表は表板が覆う
  const orient=(p:Vec3):Vec3=>guitar?[.06-p[1],p[2],p[0]]:[p[0],p[2],p[1]-.04];
  out.push(transformMesh(body,orient));
  const face=extrudeMesh('instrument/top','spruce',outline.map(([x,z])=>[x*bodyWidth,z*bodyLength]),-d/2-.004,-d/2);out.push(transformMesh(face,orient));
  const a=s.action!,bridge=a.bridge,end=a.end;
  // 指板は弦のすぐ裏、ネックはその裏に付く
  const flat=.35,boardR=guitar?.026:w*.07,neckR=guitar?.022:w*.08,boardY=bridge[1]+.002+boardR*flat,neckY=boardY+boardR*flat+neckR*.7;
  const neckStart:Vec3=guitar?[-.15,neckY,.043]:[0,neckY,bodyLength*.42];
  const neckEnd:Vec3=guitar?[-.52,neckY,.15]:[0,neckY,h*.63];
  out.push(tubeMesh('instrument/neck','wood',[neckStart,neckEnd],[neckR*1.1,neckR*.9],8));
  const thin=(m:Mesh3D,y:number)=>transformMesh(m,p=>[p[0],y+(p[1]-y)*flat,p[2]]),along=normalize(sub(neckEnd,neckStart)),across:Vec3=guitar?normalize([-along[2],0,along[0]]):[1,0,0];
  out.push(thin(rod('instrument/fingerboard','ebony',[neckStart[0],boardY,neckStart[2]],[neckEnd[0],boardY,neckEnd[2]],boardR),boardY));
  const headLength=guitar?.17:h*.1,headEnd=add(neckEnd,scale(along,headLength));
  out.push(guitar?thin(tubeMesh('instrument/headstock','wood',[neckEnd,headEnd],[.034,.042],4),neckY):tubeMesh('instrument/headstock','wood',[neckEnd,headEnd,add(headEnd,[0,neckR*.9,-neckR*.3])],[neckR*.9,neckR*.7,neckR*.9],10));
  out.push(boxMesh('instrument/bridge','wood',bridge,guitar?[.035,.028,.12]:[w*.3,.035,.035]));
  const n=guitar?6:4;for(let i=0;i<n;i++){const off=(i-(n-1)/2)*(guitar?.012:w*.025),v:Vec3=guitar?[0,-.002,off]:[off,-.002,0];out.push(rod(`instrument/string-${i}`,'steel',add(bridge,v),add(end,v),.0007));}
  if(guitar){out.push(tubeMesh('instrument/soundhole','ebony',[[0,-d/2-.008,0],[0,-d/2-.01,0]],.047,24));
    for(let i=0;i<16;i++){const t=1-2**(-i/12),p=lerp3(end,bridge,t);out.push(rod(`instrument/fret-${i}`,'steel',add(p,[0,0,-.027]),add(p,[0,0,.027]),.001));}
  }else{
    for(const side of [-1,1]){const points=Array.from({length:18},(_,i):Vec3=>{const t=i/17;return [side*(w*.22+Math.sin(t*2*Math.PI)*w*.04),-d/2-.008,(t-.5)*bodyLength*.42-.03];});out.push(tubeMesh(`instrument/f-hole-${side}`,'ebony',points,w*.012,6));}
    if(h>1)out.push(rod('instrument/endpin','steel',[0,0,-bodyLength*.5],[0,0,-HEIGHT],.006));
  }
  for(let i=0;i<n;i++){const side=i%2*2-1,reach=guitar?.05:w*.17,p=add(neckEnd,scale(along,headLength*(.2+.3*Math.floor(i/2))));out.push(rod(`instrument/tuner-${i}`,guitar?'steel':'ebony',p,add(p,scale(across,side*reach)),guitar?.005:w*.02));}
  if(bow){const p=pointOnActionPath(model,opts.action_pos),len=model==='contrabass'?.65:model==='cello'?.72:.74;
    out.push(rod('instrument/bow-stick','wood',add(p,[-len/2,-.025,.012]),add(p,[len/2,-.025,.012]),.004),rod('instrument/bow-hair','membrane',add(p,[-len/2,0,0]),add(p,[len/2,0,0]),.0025),boxMesh('instrument/bow-frog','ebony',add(p,[-len*.42,-.014,.005]),[.045,.028,.02]));
  }return out;
}
function wind(model:ModelId):Mesh3D[]{
  const out:Mesh3D[]=[],tube=(id:string,pts:Vec3[],r:number|number[],mat:MaterialTag='brass',caps=true)=>out.push(tubeMesh(`instrument/${id}`,mat,pts,r,16,caps));
  if(model==='flute'){
    tube('tube',[[-.3,0,.055],[.35,0,-.05]],.01,'steel');out.push(boxMesh('instrument/lip-plate','steel',[-.25,-.015,.05],[.035,.02,.018]));
    for(let i=0;i<12;i++){const p=lerp3([-.2,0,.04],[.31,0,-.045],i/12);tube(`key-${i}`,[add(p,[0,-.011,0]),add(p,[0,-.017,0])],.012,'steel');}
  }else if(model==='clarinet'){
    tube('bore',[[0,0,.3],[0,-.13,-.24]],[.012,.019],'ebony');tube('bell',[[0,-.13,-.24],[0,-.145,-.28],[0,-.16,-.34]],[.019,.026,.046],'ebony',false);
    tube('mouthpiece',[[0,0,.3],[0,.01,.34]],[.012,.006],'ebony');
    for(let i=0;i<9;i++){const p=lerp3([0,0,.22],[0,-.12,-.22],i/9);tube(`key-${i}`,[add(p,[0,-.016,0]),add(p,[0,-.025,0])],.009,'steel');}
  }else if(model==='saxophone'){
    tube('mouthpiece',[[0,.06,.29],[0,.12,.31]],.012,'ebony');tube('neck',[[0,.06,.29],[-.02,.02,.25],[0,.04,.19]],[.012,.014,.018]);
    tube('J-bore',[[0,.04,.19],[.025,.03,-.1],[.04,0,-.24],[.075,-.07,-.29],[.1,-.12,-.24],[.1,-.12,-.16]],[.018,.027,.032,.035,.042,.05]);
    tube('bell',[[.1,-.12,-.16],[.1,-.12,-.1],[.1,-.14,-.05]],[.05,.065,.09],'brass',false);
    for(let i=0;i<8;i++)tube(`key-${i}`,[[.025,.002,.15-i*.04],[.025,-.02,.15-i*.04]],.012);
  }else if(model==='trumpet'){
    tube('leadpipe',[[.04,.46,.03],[.04,.06,.03]],.008);
    tube('main-loop',[[.04,.06,.03],[.04,.01,0],[.04,.04,-.045],[.04,.32,-.045],[.04,.36,0],[.04,.3,.04]],.01);
    tube('bell',[[0,.3,0],[0,.12,0],[0,.045,0],[0,0,0]],[.012,.02,.035,.065],'brass',false);
    for(let i=0;i<3;i++){const y=.16+i*.045;tube(`valve-${i}`,[[.025,y,-.06],[.025,y,.07]],.012);tube(`button-${i}`,[[.025,y,.07],[.025,y,.09]],.017);tube(`slide-${i}`,[[.025,y,-.02],[.085,y,-.02],[.1,y,-.05],[.025,y,-.05]],.007);}
    tube('mouthpiece',[[.04,.46,.03],[.04,.5,.03]],[.008,.018]);
  }else{
    const coil=Array.from({length:85},(_,i):Vec3=>{const t=i/84,a=t*Math.PI*4.8,r=.08+.1*t;return [r*Math.cos(a),.04,r*Math.sin(a)];});tube('spiral',coil,.012);
    tube('leadpipe',[[0,-.2,.2],[-.12,-.1,.19],[-.19,.02,.1]],.008);
    tube('backward-bell',[[.12,.04,-.12],[.21,.12,-.1],[.25,.25,-.1]],[.018,.06,.145],'brass',false);
    for(let i=0;i<3;i++)tube(`rotor-${i}`,[[i*.035-.04,-.02,0],[i*.035-.04,.06,0]],.02);
  }return out;
}
function percussion(model:ModelId,opts:ModelOptions):Mesh3D[]{
  const out:Mesh3D[]=[],material:MaterialTag=opts.material<1/6?'wood':opts.material<.5?'stone':opts.material<5/6?'glass':'steel';
  if(model==='snare_drum'||model==='kick_tom'){
    const kick=model==='kick_tom',r=kick?.26:.18,lo=kick?0:-.1,hi=kick?.35:.1;
    const shell=latheMesh('instrument/shell',kick||opts.material<.5?'wood':'steel',[0,0,0],[[r,lo],[r,hi]],32);shell.doubleSided=true;
    const orient=(p:Vec3):Vec3=>kick?[p[0],p[2],-p[1]]:p;out.push(transformMesh(shell,orient));
    for(const [name,z]of [['batter',lo],['resonant',hi]] as const){out.push(transformMesh(latheMesh(`instrument/${name}`,'membrane',[0,0,0],z===lo?[[0,z],[r,z]]:[[r,z],[0,z]],32),orient));out.push(transformMesh(latheMesh(`instrument/rim-${name}`,'steel',[0,0,0],[[r-.006,z-.008],[r+.008,z-.008],[r+.008,z+.008],[r-.006,z+.008]],32),orient));}
    for(let i=0;i<10;i++){const a=i*2*Math.PI/10;out.push(rod(`instrument/lug-${i}`,'steel',orient([r*Math.cos(a),r*Math.sin(a),lo]),orient([r*Math.cos(a),r*Math.sin(a),hi]),.006));}
    if(kick){out.push(rod('instrument/beater-arm','steel',[0,-.16,-.2],[0,-.045,0],.006),boxMesh('instrument/beater','felt',[0,-.035,0],[.045,.035,.055]));}
    else for(let i=0;i<10;i++)out.push(rod(`instrument/snappy-${i}`,'steel',[-.028+i*.006,-.16,-.106],[-.028+i*.006,.16,-.106],.001));
  }else if(model==='cymbal'){
    out.push(latheMesh('instrument/cymbal','brass',[0,0,0],[[.23,0],[.18,.005],[.07,.012],[.035,.04],[.006,.04]],40));out[0].doubleSided=true;
  }else if(model==='timpani'){
    const profile=Array.from({length:13},(_,i):[number,number]=>{const a=i/12*Math.PI/2;return [.33*Math.sin(a),.1-.46*Math.cos(a)];});
    out.push(latheMesh('instrument/kettle','brass',[0,0,0],profile,32),latheMesh('instrument/head','membrane',[0,0,0],[[.33,.1],[0,.1]],32),boxMesh('instrument/pedal','steel',[0,-.3,-.95],[.12,.2,.035]));
  }else if(model==='marimba_vibe'){
    out.push(boxMesh('instrument/frame','wood',[0,0,-.04],[1.3,.54,.06]));
    for(let i=0;i<19;i++){const x=-.6+i*.066,l=.55-i*.014;out.push(boxMesh(`instrument/bar-${i}`,opts.material<.5?'wood':'steel',[x,0,.085],[.058,l,.03]),tubeMesh(`instrument/resonator-${i}`,'brass',[[x,0,.02],[x,0,-.72+i*.025]],.024,12,false));}
  }else if(model==='wood_metal_hit'){
    out.push(boxMesh('instrument/struck-object',material,[0,0,-.04],[.38,.22,opts.material<.5?.08:.018]),boxMesh('instrument/rest','felt',[0,0,-.16],[.3,.18,.1]));
  }else if(model==='footstep_scrape'){
    for(let i=0;i<7;i++)out.push(boxMesh(`instrument/floorboard-${i}`,material,[-.3+i*.1,0,-.18],[.096,.5,.16]));
    out.push(boxMesh('instrument/shoe-sole','ebony',[0,0,-.085],[.1,.27,.025]),boxMesh('instrument/shoe-upper','felt',[0,.01,-.035],[.105,.25,.08]));
  }else{
    out.push(boxMesh('instrument/housing','steel',[0,.04,-.04],[.3,.16,.16]));
    const gear:V2[]=Array.from({length:64},(_,i)=>{const a=i*2*Math.PI/64,r=i%4<2?.082:.069;return [Math.cos(a)*r,Math.sin(a)*r];});
    out.push(transformMesh(extrudeMesh('instrument/ratchet','brass',gear,-.01,.01),([x,y,z])=>[x,z-.055,y]));
    out.push(rod('instrument/axle','steel',[0,-.1,0],[0,.12,0],.012),rod('instrument/pawl','steel',[.075,-.07,.01],[.13,-.07,.07],.012));
  }
  // 録音基準高さを維持する台。足音の放射点も DSP では床そのものではなく HEIGHT 基準。
  const under:Partial<Record<ModelId,number>>={snare_drum:-.11,kick_tom:-.26,cymbal:0,wood_metal_hit:-.21,footstep_scrape:-.26,mechanical_foley:-.12};
  const at:Vec3=[0,model==='kick_tom'?.18:0,under[model]??-.35];
  out.push(...stand('instrument/support',add(at,[0,0,HEIGHT])).map(m=>transformMesh(m,p=>add(p,[0,0,-HEIGHT]))));return out;
}
/** size は DSP で共鳴周波数のみを変えるため、放射点も外形も勝手に拡縮しない。 */
export function buildInstrumentMeshes(model:ModelId,origin:Vec3,opts:ModelOptions):Mesh3D[]{
  const s=INSTRUMENTS[model];let out:Mesh3D[];
  if(model.includes('piano'))out=piano(model,opts);else if(s.instrument==='acoustic_string'||s.instrument==='acoustic_bow')out=strings(model,opts);else if(s.instrument==='acoustic_wind')out=wind(model);else out=percussion(model,opts);
  return out.map(m=>transformMesh(m,p=>add(p,origin)));
}
/** エフェクト(studio_mic)の音源。左右の和を 1 点から鳴らして録るので、楽器ではなくモニタースピーカーで表す。 */
export function buildSourceMeshes(origin:Vec3):Mesh3D[]{
  const out=[boxMesh('instrument/cabinet','ebony',[0,.1,-.02],[.24,.2,.38]),boxMesh('instrument/baffle','wood',[0,-.004,-.02],[.226,.01,.366])];
  for(const [id,z,r]of [['woofer',-.08,.082],['tweeter',.1,.03]] as const)out.push(tubeMesh(`instrument/${id}-ring`,'steel',[[0,-.008,z],[0,-.016,z]],r,24),tubeMesh(`instrument/${id}`,'membrane',[[0,-.015,z],[0,-.019,z]],[r*.86,r*.3],24));
  return [...out,...stand('instrument/support',[0,.1,HEIGHT-.21]).map(m=>transformMesh(m,p=>add(p,[0,0,-HEIGHT])))].map(m=>transformMesh(m,p=>add(p,origin)));
}
export type CabId = 'open_2x12' | 'alnico_2x12' | 'greenback_4x12' | 'v30_4x12' | 'bass_8x10' | 'bypass';
/** エフェクト(tube_amp)のギター/ベースキャビネットと真空管ヘッドの実寸 3D 造形。 */
export function buildCabMeshes(cab:CabId,origin:Vec3):Mesh3D[]{
  if(cab==='bypass')return buildSourceMeshes(origin);
  const out:Mesh3D[]=[];
  const floorZ=-HEIGHT;
  // スピーカーはバッフル前面(yFront)より完全に手前へ並べてペインター法の面重なりを防ぐ
  const speaker=(id:string,x:number,yFront:number,z:number,r:number)=>{
    out.push(
      tubeMesh(`instrument/${id}-frame`,'steel',[[x,yFront-.006,z],[x,yFront-.018,z]],r,20),
      tubeMesh(`instrument/${id}-cone`,'membrane',[[x,yFront-.016,z],[x,yFront-.022,z]],[r*.86,r*.30],20),
      tubeMesh(`instrument/${id}-cap`,'ebony',[[x,yFront-.022,z],[x,yFront-.032,z]],[r*.30,r*.10],14),
    );
  };
  const headUnit=(zBase:number,w:number,d:number,h:number,brassPanel:boolean)=>{
    const yC=.20,yF=yC-d/2;
    out.push(
      boxMesh('instrument/amp-head','ebony',[0,yC,zBase+h/2],[w,d,h]),
      boxMesh('instrument/amp-panel',brassPanel?'brass':'steel',[0,yF-.008,zBase+h*.40],[w*.88,.012,h*.30]),
      boxMesh('instrument/amp-vent','panel',[0,yF-.006,zBase+h*.76],[w*.82,.008,h*.18]),
    );
    for(let i=0;i<6;i++){
      const kx=-w*.32+i*(w*.64/5);
      out.push(tubeMesh(`instrument/knob-${i}`,'brass',[[kx,yF-.014,zBase+h*.40],[kx,yF-.034,zBase+h*.40]],.012,10));
    }
  };
  const roadCase=(zTop:number,w:number,d:number,yC:number)=>{
    // 床(floorZ)からキャビネット底(zTop)までのどっしりしたアンプ用ロードケース台座＋キャスター
    const casterH=.05,caseH=Math.max(.08,zTop-(floorZ+casterH));
    out.push(
      boxMesh('instrument/riser','panel',[0,yC,floorZ+casterH+caseH/2],[w*.98,d*.96,caseH]),
      boxMesh('instrument/riser-trim','steel',[0,yC-d*.48-.005,floorZ+casterH+caseH/2],[w*.98,.008,.024]),
    );
    for(const [cx,cy] of [[-w*.42,yC-d*.38],[w*.42,yC-d*.38],[-w*.42,yC+d*.38],[w*.42,yC+d*.38]] as const){
      out.push(boxMesh(`instrument/caster-${cx}-${cy}`,'ebony',[cx,cy,floorZ+casterH/2],[.055,.055,casterH]));
    }
  };
  if(cab==='open_2x12'||cab==='alnico_2x12'){
    // コンボ 2x12(アンプ台座の上でスピーカー中心がマイク高さ z=0 に合う)
    const w=.72,d=.30,h=.56,yC=.18,yF=yC-d/2,z0=-.26;
    const bodyMat=cab==='alnico_2x12'?'wood':'ebony';
    roadCase(z0-.005,w*.94,d*.94,yC);
    out.push(
      boxMesh('instrument/cabinet',bodyMat,[0,yC,z0+h/2],[w,d,h]),
      boxMesh('instrument/grille','panel',[0,yF-.003,z0+h*.43],[w*.90,.005,h*.70]),
      boxMesh('instrument/amp-panel',cab==='alnico_2x12'?'brass':'steel',[0,yF-.008,z0+h*.88],[w*.90,.012,h*.14]),
    );
    for(let i=0;i<5;i++){
      const kx=-.24+i*.12;
      out.push(tubeMesh(`instrument/knob-${i}`,'brass',[[kx,yF-.014,z0+h*.88],[kx,yF-.032,z0+h*.88]],.011,10));
    }
    speaker('sp-l',-.168,yF-.006,z0+h*.43,.142);
    speaker('sp-r',.168,yF-.006,z0+h*.43,.142);
  }else if(cab==='greenback_4x12'||cab==='v30_4x12'){
    // 4x12 ハーフスタック(ロードケース台座 + 4x12 キャビネット + 上に載る真空管ヘッド)
    const w=.76,d=.36,h=.76,yC=.20,yF=yC-d/2,z0=-.38;
    roadCase(z0-.005,w,d,yC);
    out.push(
      boxMesh('instrument/cabinet','ebony',[0,yC,z0+h/2],[w,d,h]),
      boxMesh('instrument/grille','panel',[0,yF-.003,z0+h/2],[w*.90,.005,h*.88]),
      boxMesh('instrument/trim','brass',[0,yF-.007,z0+h*.95],[w*.92,.008,.014]),
    );
    for(const [ix,sx] of [[-.175,'l'],[.175,'r']] as const)for(const [iz,sz] of [[-.175,'b'],[.175,'t']] as const){
      speaker(`sp-${sx}${sz}`,ix,yF-.006,z0+h/2+iz,.142);
    }
    headUnit(z0+h+.006,.72,.26,.28,cab==='greenback_4x12');
  }else{
    // 8x10 冷蔵庫ベースキャビネット(床に直置き + 上に載る SVT 真空管ヘッド)
    const w=.66,d=.40,h=1.08,yC=.22,yF=yC-d/2,z0=floorZ+.05;
    for(const [cx,cy] of [[-.26,yC-.14],[.26,yC-.14],[-.26,yC+.14],[.26,yC+.14]] as const){
      out.push(boxMesh(`instrument/caster-${cx}-${cy}`,'ebony',[cx,cy,floorZ+.025],[.06,.06,.05]));
    }
    out.push(
      boxMesh('instrument/cabinet','ebony',[0,yC,z0+h/2],[w,d,h]),
      boxMesh('instrument/grille','panel',[0,yF-.003,z0+h/2],[w*.88,.005,h*.90]),
    );
    for(let row=0;row<4;row++)for(const [ix,sx] of [[-.145,'l'],[.145,'r']] as const){
      speaker(`sp-${sx}${row}`,ix,yF-.006,z0+.16+row*.255,.112);
    }
    headUnit(z0+h+.006,.62,.30,.28,false);
  }
  return out.map(m=>transformMesh(m,p=>add(p,origin)));
}
export function buildMicrophoneMeshes(capsule:CapsulePlacement,kind:MicId):Mesh3D[]{
  const {pos,axis,id}=capsule,s=CAPSULES[kind],back=add(pos,scale(axis,-s.bodyLength)),out:Mesh3D[]=[];
  if(kind==='ribbon'){
    const right:Vec3=[axis[1],-axis[0],0];const orient=(p:Vec3)=>add(pos,add(scale(right,p[0]),add(scale(axis,p[1]),[0,0,p[2]])));
    out.push(transformMesh(boxMesh(`${id}/body`,'mic_body',[0,-s.bodyLength/2,0],[.045,s.bodyLength,.035]),orient),transformMesh(boxMesh(`${id}/grille`,'mic_grille',[0,-.025,0],[.048,.05,.038]),orient));
  }else{
    out.push(tubeMesh(`${id}/body`,'mic_body',[back,add(pos,scale(axis,-.035))],[s.bodyRadius*.75,s.bodyRadius],16));
    out.push(tubeMesh(`${id}/grille`,'mic_grille',[add(pos,scale(axis,-.035)),pos],[s.bodyRadius,s.bodyRadius*(kind==='dynamic'?1.25:1)],16));
  }
  out.push(...stand(`${id}/stand`,back),rod(`${id}/mount`,'stand',back,add(pos,scale(axis,-.04)),.007));return out;
}
/** 半径は |gain|、負ローブの符号は polarity に保持。零点の面は生成しない。 */
export function buildPolarMeshes(capsule:CapsulePlacement,radius=.28):Mesh3D[]{
  const out:Mesh3D[]=[],axis=capsule.axis,u=normalize(cross(axis,[0,0,1])),v=cross(axis,u);
  for(const sign of [1,-1] as const){const m=mesh(`${capsule.id}/polar-${sign}`,'polar',.12,true);m.polarity=sign;
    const rows:number[][]=[];for(let j=0;j<=24;j++){const theta=j*Math.PI/24,gain=polarGain(capsule.polar,Math.cos(theta));
      if(Math.abs(gain)>1e-12&&Math.sign(gain)!==sign){rows.push([]);continue;}
      if(Math.abs(gain)<1e-12||j===0||j===24){const at=m.vertices.push(add(capsule.pos,scale(axis,radius*Math.abs(gain)*Math.cos(theta))))-1;rows.push(Array<number>(32).fill(at));continue;}
      const row:number[]=[];for(let i=0;i<32;i++){const phi=i*2*Math.PI/32,dir=add(scale(axis,Math.cos(theta)),scale(add(scale(u,Math.cos(phi)),scale(v,Math.sin(phi))),Math.sin(theta)));row.push(m.vertices.push(add(capsule.pos,scale(dir,radius*Math.abs(gain))))-1);}rows.push(row);
    }
    for(let j=0;j<24;j++){const a=rows[j],b=rows[j+1];if(!a.length||!b.length)continue;for(let i=0;i<32;i++){const k=(i+1)%32;quad(m,a[i],a[k],b[k],b[i]);if(i%4===0&&a[i]!==b[i])m.edges.push([a[i],b[i]]);if(j%4===0&&a[i]!==a[k])m.edges.push([a[i],a[k]]);}}
    if(m.faces.length)out.push(m);
  }return out;
}
export function buildRigMeshes(capsules:readonly CapsulePlacement[],kind:MicId):Mesh3D[]{
  const out=capsules.flatMap(c=>buildMicrophoneMeshes(c,c.room?'small_diaphragm':kind));
  const close=capsules.filter(c=>!c.room);if(close.length>1){const a=add(close[0].pos,scale(close[0].axis,-.08)),b=add(close[1].pos,scale(close[1].axis,-.08));if(length(sub(a,b))>.001)out.push(rod('rig/stereo-bar','stand',a,b,.008));}return out;
}
