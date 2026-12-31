/** 実行: node app/src/lib/soundEditor/acoustic3d/verify.mjs。追加依存なし、生成物は一時領域のみ。 */
import assert from 'node:assert/strict';
import { readFile, writeFile, mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, resolve, join } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import ts from 'typescript';

const dir=dirname(fileURLToPath(import.meta.url)),root=resolve(dir,'../../../../..');
const temp=await mkdtemp(join(tmpdir(),'glaux-acoustic3d-'));
try {
  for(const name of ['math3d','specs','models','scene','index']){
    const input=await readFile(join(dir,`${name}.ts`),'utf8');
    const {outputText}=ts.transpileModule(input,{compilerOptions:{target:ts.ScriptTarget.ES2022,module:ts.ModuleKind.ES2022}});
    await writeFile(join(temp,`${name}.mjs`),outputText.replace(/from '(\.\/[^']+)'/g,"from '$1.mjs'"));
  }
  const api=await import(pathToFileURL(join(temp,'index.mjs')).href);
  const near=(a,b,eps=1e-10)=>assert.ok(Math.abs(a-b)<eps,`${a} != ${b}`);
  const vector=(a,b,eps=1e-10)=>a.forEach((x,i)=>near(x,b[i],eps));
  const rust={};for(const file of ['studio_mic','acoustic_string','acoustic_bow','acoustic_wind','acoustic_perc'])rust[file]=await readFile(join(root,`crates/glaux-dsp/src/${file}.rs`),'utf8');
  const number=s=>Number(s.replaceAll('_','').trim());
  const enumNames={DeadBooth:'dead_booth',WoodRoom:'wood_room',DrumRoom:'drum_room',DryClose:'dry_close',MonoClose:'mono_close',Xy:'xy',Ortf:'ortf',AbSpaced:'ab_spaced',Ms:'ms',Condenser:'condenser',Ribbon:'ribbon',Dynamic:'dynamic',SmallDiaphragm:'small_diaphragm'};
  for(const key of ['HEIGHT','BACK','ROOM_BACK','ROOM_HALF','PROX','PROX_R0'])near(api[key],number(rust.studio_mic.match(new RegExp(`const ${key}: f32 = ([^;]+);`))[1]));
  const roomRows=[...rust.studio_mic.matchAll(/dims: \[([^\]]+)\],\s*rt60: ([^,]+),\s*cut: \[([^\]]+)\],\s*surface: \[([^\]]+)\],\s*late_cut: ([^,]+),/g)];assert.equal(roomRows.length,3);
  for(const [i,ids]of [['dead_booth','dry_close'],['wood_room'],['drum_room']].entries())for(const id of ids){
    const r=api.ROOMS[id],m=roomRows[i];vector(r.dims,m[1].split(',').map(number));near(r.rt60,number(m[2]));vector(r.cut,m[3].split(',').map(number));vector(r.surface,m[4].split(',').map(number));near(r.late_cut,number(m[5]));
  }
  let sourceCount=0;
  for(const model of api.MODEL_IDS){const s=api.INSTRUMENTS[model],file=rust[s.instrument];
    near(api.ROOM_MIC_DEFAULTS[s.instrument],number(file.match(/f\("room_mic",[^\n]+?None,\s*0\.0,\s*1\.0,\s*([^,]+)/)[1]));
    const block=file.match(new RegExp(`static ${s.rustSpec}: Spec = Spec \\{([\\s\\S]*?)\\n\\};`))[1];
    const points=[...block.match(/points: \[([\s\S]*?)\]/)[1].matchAll(/pt\(([^)]+)\)/g)].map(m=>m[1].split(',').map(number));
    assert.equal(points.length,s.sources.length);for(let i=0;i<points.length;i++){vector(s.sources[i].pos,points[i].slice(0,3));near(s.sources[i].directivity_hf,points[i][3]);sourceCount++;}
    const setup=block.match(/studio: \(([\s\S]*?)\)/)[1].split(',').map(s=>s.trim()).filter(Boolean);
    assert.deepEqual([s.studio.room,s.studio.miking,s.studio.mic],setup.slice(0,3).map(v=>enumNames[v.split('::')[1]]));near(s.studio.distance_m,number(setup[3]));
    if(s.action){const key=s.instrument==='acoustic_string'?'pos':s.instrument==='acoustic_bow'?'beta':'place';const actual=block.match(new RegExp(`\\n    ${key}: ([^\\n]+),`))[1];if(key==='place')vector(s.action.reference,actual.replace(/[\[\]]/g,'').split(',').map(number));else near(s.action.reference,number(actual));}
  }
  // 配置角・間隔も Rust の make 呼び出しから取得する。
  for(const [id,rustName]of [['xy','Xy'],['ortf','Ortf'],['ab_spaced','AbSpaced']]){
    const text=rust.studio_mic.match(new RegExp(`Miking::${rustName} => \\[([^\\]]+)\\]`))[1],pairs=[...text.matchAll(/make\(([^,]+), ([^)]+)\)/g)];
    vector([...api.MIKINGS[id].sides,0],[...pairs.map(p=>number(p[1])),0]);vector([...api.MIKINGS[id].openings,0],[...pairs.map(p=>number(p[2])),0]);
  }
  assert.match(rust.studio_mic,/Miking::MonoClose => \[make\(0\.0, 0\.0\); 2\]/);
  assert.match(rust.studio_mic,/alpha: 1\.0,\s*\.\.make\(0\.0, -90\.0\)/);
  let scenes=0,faces=0,vertices=0,maxCoordinate=0;
  for(const model of api.MODEL_IDS)for(const room of api.ROOM_IDS)for(const miking of api.MIKING_IDS){
    const scene=api.buildAcousticScene({model,room,miking});const parts=new Set();
    for(const m of scene.meshes){assert.ok(!parts.has(m.part),`重複 part: ${m.part}`);parts.add(m.part);
      for(const p of m.vertices){assert.equal(p.length,3);assert.ok(p.every(Number.isFinite),`${model}/${m.part} 非有限頂点`);assert.ok(p.every(x=>Math.abs(x)<12));maxCoordinate=Math.max(maxCoordinate,...p.map(Math.abs));vertices++;}
      for(const f of m.faces){assert.ok(f.indices.every(i=>Number.isInteger(i)&&i>=0&&i<m.vertices.length));const [a,b,c]=f.indices.map(i=>m.vertices[i]),normal=api.cross(api.sub(b,a),api.sub(c,a));assert.ok(api.length(normal)>1e-12,`${model}/${m.part} 退化面`);near(api.length(f.normal),1,1e-9);assert.ok(api.dot(normal,f.normal)>0);faces++;}
    }
    assert.equal(scene.emitters.length,3);assert.equal(scene.capsules.length,4);
    const [w,d,h]=api.ROOMS[room].dims;vector(scene.origin,[.43*w,d-.9,1.1]);
    scene.emitters.forEach((e,i)=>vector(e.world,e.pos.map((x,k)=>Math.max(.05,Math.min([w,d,h][k]-.05,scene.origin[k]+x)))));
    const D=scene.state.distance_m,A=scene.state.angle_deg*Math.PI/180;
    scene.capsules.slice(0,2).forEach((c,i)=>{const side=api.MIKINGS[miking].sides[i],open=api.MIKINGS[miking].openings[i]*Math.PI/180;vector(c.pos,[.43*w+Math.cos(A)*side,d-.9-D+Math.sin(A)*side,1.1]);vector(c.axis,[Math.sin(open-A),Math.cos(open-A),0]);});
    scene.capsules.slice(2).forEach((c,i)=>{vector(c.pos,[.43*w+(i===0?-.6:.6),Math.max(.3,d-.9-D-1.8),1.5]);assert.equal(c.polar,'omni');});
    for(const r of scene.reflections){near(api.distance(r.image,r.points[2]),r.length,1e-9);const axis=['left','right'].includes(r.wall)?0:['front','back'].includes(r.wall)?1:2;near(r.points[1][axis],['left','front','floor'].includes(r.wall)?0:[w,d,h][axis]);
      const incoming=api.normalize(api.sub(r.points[1],r.points[0])),outgoing=api.normalize(api.sub(r.points[2],r.points[1]));near(incoming[axis],-outgoing[axis],1e-9);for(let k=0;k<3;k++)if(k!==axis)near(incoming[k],outgoing[k],1e-9);
      assert.equal(r.active,room!=='dry_close');
    }scenes++;
  }
  let micError=0,actionError=0,projectionError=0,micCases=0,actionCases=0;
  for(const room of api.ROOM_IDS)for(const preset of ['perspective','top','player'])for(const d of [.08,.35,.5,1.2,2.5])for(const angle of [-90,-75,-15,0,45,89,90]){
    const origin=api.instrumentOrigin(room),camera=api.cameraPreset(preset,origin,5),p=api.micDragHandle(origin,d,angle),px=api.projectPoint(p,camera,1100,800),ray=api.screenToRay(px.x,px.y,camera,1100,800);
    const value=api.micParamsFromRay(ray,origin,api.roomBounds(room));assert.ok(value);micError=Math.max(micError,Math.abs(d-value.distance_m),Math.abs(angle-value.angle_deg));micCases++;
    const scene=api.buildAcousticScene({model:'flute',room,distance_m:d,angle_deg:angle});
    const angular=api.dragSceneHandle(scene,'mic-angle',ray);micError=Math.max(micError,Math.abs(angle-angular.angle_deg),Math.abs(d-angular.distance_m));
    const center=api.add(origin,[0,-d,0]),screen=api.projectPoint(center,camera,1100,800),dr=api.screenToRay(screen.x,screen.y,camera,1100,800),linear=api.dragSceneHandle(scene,'mic-distance',dr);micError=Math.max(micError,Math.abs(d-linear.distance_m));
  }
  for(const model of api.MODEL_IDS){const s=api.INSTRUMENTS[model];if(!s.action)continue;
    const origin=api.instrumentOrigin('wood_room'),path=t=>api.add(origin,api.pointOnActionPath(model,t));
    for(const preset of ['perspective','player'])for(let i=0;i<=40;i++){
      const t=i/40,p=path(t),camera=api.cameraPreset(preset,origin,4),screen=api.projectPoint(p,camera,1200,900),ray=api.screenToRay(screen.x,screen.y,camera,1200,900),back=api.actionParamFromRay(ray,path);actionError=Math.max(actionError,Math.abs(t-back));actionCases++;
      near(api.actionFromDsp(model,api.actionToDsp(model,t)),t,1e-12);
    }
  }
  for(const preset of ['perspective','top','side','player'])for(const p of [[0,0,1],[.3,.2,.8],[-.4,-.2,1.6]]){const c=api.cameraPreset(preset,[0,0,1],4),s=api.projectPoint(p,c,960,720),ray=api.screenToRay(s.x,s.y,c,960,720);projectionError=Math.max(projectionError,Math.sqrt(api.pointRayDistanceSquared(p,ray)));
    const matrix=api.cameraMatrices(c,960/720).viewProjection,ndc=api.transformPoint(matrix,p),inverse=api.inverse4(matrix);assert.ok(inverse);vector(api.transformPoint(inverse,ndc),p,1e-10);near((ndc[0]+1)*480,s.x,1e-10);near((1-ndc[1])*360,s.y,1e-10);
  }
  assert.equal(api.inverse4(Array(16).fill(0)),null);
  assert.ok(micError<1e-3,`マイク誤差 ${micError}`);assert.ok(actionError<1e-3,`操作位置誤差 ${actionError}`);assert.ok(projectionError<1e-10);
  assert.equal(api.rayPlane({origin:[0,0,0],direction:[1,0,0]},[0,0,1],[0,0,1]),null);
  assert.equal(api.raySphere({origin:[0,0,0],direction:[0,0,-1]},[0,0,2],.5),null);
  near(api.raySphere({origin:[0,0,0],direction:[0,0,1]},[0,0,2],.5),1.5);
  const closest=api.closestRaySegment({origin:[.4,-1,1],direction:[0,1,-1]},[0,0,0],[1,0,0]);near(closest.t,.4);near(closest.distance,0);
  // 指向性の係数も Rust の Polar::alpha から直接読む(選択肢を足しても、ここで食い違いが分かる)。
  const polarNames={omni:'Omni',cardioid:'Cardioid',figure8:'Figure8',supercardioid:'Supercardioid'};
  for(const polar of api.POLAR_IDS)for(const cos of [-1,-.5,0,.5,1]){const alpha=number(rust.studio_mic.match(new RegExp(`Polar::${polarNames[polar]} => ([\\d.]+),`))[1]);near(api.polarGain(polar,cos),1-alpha+alpha*cos);near(api.proximityDb(polar,.5,cos),20*Math.log10(1+.4*alpha*Math.abs(cos)/(.5+.05)));}
  // 全カプセル・極性・端値を別に通す。弓の幾何が操作値で移動することも検証。
  for(const mic of api.MIC_IDS)for(const polar of api.POLAR_IDS)for(const action_pos of [0,1]){const scene=api.buildAcousticScene({model:'violin',mic,polar,action_pos,lid_open:0,room_mic:0,distance_m:NaN,angle_deg:Infinity});assert.ok(scene.meshes.every(m=>m.vertices.every(p=>p.every(Number.isFinite))));}
  const violin0=api.buildAcousticScene({model:'violin',action_pos:0}),violin1=api.buildAcousticScene({model:'violin',action_pos:1});
  assert.notDeepEqual(violin0.meshes.find(m=>m.part==='instrument/bow-stick').vertices,violin1.meshes.find(m=>m.part==='instrument/bow-stick').vertices);
  // Canvas 実装なしで描画契約と有限座標・シェーダー呼び出しを検証。
  let calls=0,shaders=0,restores=0;
  const ctx=new Proxy({},{get:(_,key)=> (...args)=>{if(key==='restore')restores++;for(const x of args)if(typeof x==='number')assert.ok(Number.isFinite(x));calls++;},set:()=>true});
  const theme={background:'Canvas',text:'CanvasText',mutedText:'GrayText',edge:'CanvasText',shadow:'CanvasText',grid:'GrayText',emitter:'Highlight',handle:'Highlight',negativePolar:'Mark',materials:Object.fromEntries(api.MATERIAL_IDS.map(id=>[id,'CanvasText']))};
  for(const preset of ['perspective','top','side','player'])api.renderAcousticScene(ctx,1000,700,violin0,api.cameraPreset(preset,violin0.origin,4),theme,{shaders:{wood:()=>{shaders++;return {fill:'CanvasText'};}}});
  // 近クリップ面が物体を横切る場合も有限に描く。
  api.renderAcousticScene(ctx,1000,700,violin0,{...api.cameraPreset('perspective',violin0.origin,.1),near:.05},theme);
  assert.ok(calls>0&&shaders>0);assert.equal(restores,5);
  console.log(JSON.stringify({scenes,models:api.MODEL_IDS.length,sourcePointsMatched:sourceCount,rustRoomsAndDefaults:'一致',vertices,faces,degenerateFaces:0,maxAbsoluteCoordinate_m:maxCoordinate,micCases,micRoundTripMaxError:micError,actionCases,actionRoundTripMaxError:actionError,projectionMaxError:projectionError,rendererCalls:calls},null,2));
} finally { await rm(temp,{recursive:true,force:true}); }
