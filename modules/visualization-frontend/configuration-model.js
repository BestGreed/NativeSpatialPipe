import {prepareAes67,aes67BlockProblems} from './configuration-aes67.js';
import {outputLayouts} from './layout-presets.js';
export {outputLayouts};
export const layoutFor=id=>outputLayouts.find(p=>p.id===id)??outputLayouts.find(p=>p.id==='7.1.4');
// ASIO, native AoIP and AES67 are transport-only: the channel count and order
// always follow outputLayout. WASAPI is the only stereo device path.
export const deviceChannels=value=>value.outputBackend==='wasapi'?['L','R']:layoutFor(value.outputLayout).channels;

// Pure form model: preserve existing optional/legacy fields and avoid coercing
// empty/invalid numeric entries into valid zero values.
export const channelLabels=['L','R','C','LFE','Ls','Rs','Lrs','Rrs','Ltf','Rtf','Ltr','Rtr'];
export const orders={olr:[0,1,2,3,4,5,6,7,8,9,10,11],'dvs-speakers':[0,2,1,5,4,7,6,3,10,8,9,11]};
export function getPath(object,path){return path.split('.').reduce((value,key)=>value?.[key],object);}
export function setPath(object,path,value){const keys=path.split('.');let target=object;for(const key of keys.slice(0,-1)){target[key]??={};target=target[key];}target[keys.at(-1)]=value;}
// Compare decimal values, not spelling or binary floating-point accuracy.
// Keep the exponent separate so large exponents never expand into strings.
function decimalKey(text){
 const [mantissa,exponent='0']=text.toLowerCase().split('e');
 const [whole,fraction='']=mantissa.replace(/^[+-]/,'').split('.');
 const digits=(whole+fraction).replace(/^0+/,'');
 if(!digits)return '0';
 let end=digits.length;
 while(digits[end-1]==='0')end--;
 const power=Number(exponent)-fraction.length+digits.length-end;
 return (text.startsWith('-')?'-':'')+digits.slice(0,end)+'e'+power;
}
function checkedNumber(text){
 const number=Number(text);
 const written=String(number);
 if(!Number.isFinite(number)||(text!==written&&decimalKey(text)!==decimalKey(written)))
  throw Error('浏览器无法无损保存该数值，请检查原始输入。 '+text.slice(0,64));
 return number;
}
// Inspect original tokens before using the parsed object. JSON.parse keeps
// only the last duplicate key and rounds numbers to JavaScript precision.
export function parseConfigJson(raw){
 const text=raw.replace(/^\uFEFF/,'');
 const config=JSON.parse(text),objects=[];
 for(const [token,colon] of text.matchAll(/[{}]|"(?:[^"\\]|\\.)*"(\s*:)?|-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?/g)){
  if(token==='{')objects.push(new Set());
  else if(token==='}')objects.pop();
  else if(colon){
   const key=JSON.parse(token.slice(0,-1)),seen=objects.at(-1);
   if(seen.has(key))throw Error('JSON 对象含重复字段，请修正后再应用。');
   seen.add(key);
  }else if(token[0]!=='"')checkedNumber(token);
 }
 if(!config||Array.isArray(config)||typeof config!=='object')throw Error('配置必须是 JSON 对象');
 return config;
}
export const supportsActiveSource=backend=>backend==='aoip';
function normalizeSourcePolicy(value){
 value.sourcePolicy??='fixed';
 if(value.sourcePolicy==='active'&&!supportsActiveSource(value.outputBackend))value.sourcePolicy='fixed';
}
export function updateSourceSelection(value,previousBackend){
 const backend=value.outputBackend;
 // Native AoIP defaults to active when switching from a device backend.
 if(previousBackend&&previousBackend!==backend&&previousBackend!=='aes67'&&!supportsActiveSource(previousBackend)&&
    backend==='aoip'&&value.sourcePolicy==='fixed')value.sourcePolicy='active';
 normalizeSourcePolicy(value);
 if(value.sourcePolicy==='unified'&&value.renderer==='lira')value.sourcePolicy='fixed';
 if(value.sourcePolicy==='unified')value.sourceStream=0;
 else{
  delete value.unifiedSlotProfile;
  delete value.unifiedPrimaryPolicy;
 }
 if(value.pcmCapture?.routeToOutput&&(backend!=='wasapi'||value.sourcePolicy==='unified'))
  value.pcmCapture.routeToOutput=false;
 if(value.wasapiUpmix?.enabled&&(value.sourcePolicy!=='unified'||value.outputLayout!=='7.1.4'))
  value.wasapiUpmix.enabled=false;
 return value;
}
export function prepare(config,id){
 const value=structuredClone(config);
 if(id==='playback'){
  value.outputBackend??='asio';value.renderer??='roar';normalizeSourcePolicy(value);
  if(value.outputBackend==='aoip'){
   value.aoip??={interfaceIp:'',masterIp:'',mac:''};
   value.aoip.name??='NSP Native AoIP';value.aoip.prebufferFrames??=960;
   value.aoip.txLatencyUs??=4000;value.aoip.framesPerPacket??=32;
  }
  value.recording??={};value.recording.pcm??=false;value.recording.telemetrySnapshots??=false;value.recording.rawStreamStats??=false;
  if(value.notebookFilterFile&&!value.lsac){
   value.lsac={enabled:true,filterFile:value.notebookFilterFile,virtualBass:value.notebookVirtualBass,loudness:value.outputProcessing?.loudness};
   delete value.notebookFilterFile;delete value.notebookVirtualBass;
   if(value.outputProcessing)delete value.outputProcessing.loudness;
   if(value.outputLayout==='2.0')value.outputLayout='7.1.4';
  }
  if(value.lsac?.enabled){
   value.lsac.virtualBass??={};
   const bass=value.lsac.virtualBass;bass.enabled??=false;bass.amount??=0.18;bass.highpassHz??=130;
  }
  value.outputLayout??='7.1.4';const count=deviceChannels(value).length;
  // Keep inactive transport settings intact across unrelated layout changes.
  if(value.outputBackend==='aes67')value.aes67=prepareAes67(value.aes67,count);
  if(value.renderer==='olr')value.renderer='roar';
  value.mode=value.renderer==='lira'?null:(value.mode??'olr');value.channelOrder??='olr';value.rendererDll??='';
  value.outputProcessing??={};value.outputProcessing.bypass??=false;
  value.outputProcessing.trim??=Array(count).fill(1);value.outputProcessing.delayFrames??=Array(count).fill(0);
  value.outputProcessing.limiter??={};
  for(const limiter of [value.outputProcessing.limiter,value.lsac?.enabled?value.lsac.limiter:null]){
   if(!limiter)continue;
   limiter.enabled??=false;limiter.ceiling??=1;limiter.releaseMs??=50;limiter.lookaheadFrames??=0;
  }
  value.routing??={};value.routing.physicalChannels??=Array.from({length:count},(_,i)=>i);
  value.sourceStream??=0;value.sampleRate??=48000;value.bufferFrames??=0;value.master??=1;value.clockSync??=true;value.prebufferFrames??=0;value.drainTimeoutMs??=5000;
  // AES67, native AoIP and WASAPI use the fixed 48 kHz media rate; only ASIO
  // follows the device's own clock rate.
  if(['aes67','aoip','wasapi'].includes(value.outputBackend))value.sampleRate=48000;
 }
 if(value.roarCustomLayout?.measurementFile==='')value.roarCustomLayout.measurementFile=null;
 return value;
}
export function numeric(text,integer=false){
 const input=text.trim();
 if(!input)throw Error('数值不能为空');
 if(Number.isNaN(Number(input))||(integer&&!Number.isInteger(Number(input))))throw Error('请输入有效'+(integer?'整数':'数值'));
 return checkedNumber(input);
}
export function finish(value){
 if(value.sourcePolicy==='unified'&&value.pcmCapture?.enabled)delete value.pcmCapture.inputEndpointId;
 // Inactive blocks are opaque, including incomplete rows and unknown keys.
 if(value.pcmCapture?.enabled===false){
  if(value.pcmCapture.routeToOutput)value.pcmCapture.routeToOutput=false;
  if(value.wasapiUpmix?.enabled)value.wasapiUpmix.enabled=false;
  if(value.browserIdentity?.enabled)value.browserIdentity.enabled=false;
  if(value.pcmCapture.browserIdentity?.enabled)value.pcmCapture.browserIdentity.enabled=false;
 }
 if(value.wasapiUpmix?.enabled&&value.wasapiUpmix.cpuFallbackDll==='')value.wasapiUpmix.cpuFallbackDll=null;
 if(value.renderer==='lira'){value.mode=null;delete value.positionMapping;delete value.roarCustomLayout;}else value.mode='olr';
 if(value.channelOrder!=='custom'&&value.routing)delete value.routing.sourceChannelIndices;
 if(value.roarCustomLayout?.measurementFile==='')value.roarCustomLayout.measurementFile=null;
 return value;
}

// One playback.json stores one active layout. Keep incompatible device
// and source settings in page-local drafts. Master gain, recording, media,
// bypass and the main limiter always follow the shared form.
const transportFields={
 asio:['driver','asioDll','bufferFrames','clockSync','prebufferFrames'],
 aoip:['aoip'],aes67:['aes67'],wasapi:['wasapi','lsac']
};
const sessionFields=['sampleRate','renderer','mode','outputLayout','channelOrder','routing',
 'sourcePolicy','sourceStream','unifiedSlotProfile','unifiedPrimaryPolicy','pcmCapture','wasapiUpmix',
 'positionMapping','roarCustomLayout','outputProcessing.trim','outputProcessing.delayFrames'];
export function isOutputField(path){
 return sessionFields.some(key=>path===key||path.startsWith(key+'.'))||
  Object.values(transportFields).some(fields=>fields.includes(path.split('.')[0]));
}
function restoreFields(value,source,fields){
 for(const key of fields){
  const field=getPath(source,key);
  if(field!==undefined)setPath(value,key,structuredClone(field));
  else if(!key.includes('.'))delete value[key];
 }
}
// Object member order is immaterial. Arrays remain ordered and a missing
// field must not compare equal to an explicit null.
function sameJson(a,b){
 if(a===b)return true;
 if(!a||!b||typeof a!=='object'||typeof b!=='object'||Array.isArray(a)!==Array.isArray(b))return false;
 const keys=Object.keys(a);
 return keys.length===Object.keys(b).length&&keys.every(key=>Object.hasOwn(b,key)&&sameJson(a[key],b[key]));
}
export class OutputDrafts{
 constructor(config){
  this.saved=structuredClone(config);
  this.outputs=new Map();
  this.edits=new Map();
 }
 // Restore inactive blocks verbatim, including absent vs null. LSAC must
 // be off on non-WASAPI outputs, but its filter and tuning remain intact.
 project(value){
  for(const [backend,keys] of Object.entries(transportFields)){
   if(backend!==value.outputBackend)restoreFields(value,this.saved,keys);
  }
  if(value.outputBackend!=='wasapi'&&value.lsac?.enabled)value.lsac.enabled=false;
  return value;
 }
 // Applied JSON describes one output. Compare hidden blocks against the
 // file projection, never against the unsaved private draft. Leave this
 // object intact until the user has resolved any conflicts.
 applyJson(config,current,syncedAt,syncedConfig){
  const next=new OutputDrafts(config),conflicts=[];
  const selected=config.outputBackend??'asio';
  const projected=this.project({outputBackend:current});
  for(const [backend,fields] of Object.entries(transportFields)){
   const modified=this.edits.get(backend);
   if(backend===current&&selected===current){
    if(modified>syncedAt)conflicts.push(backend);
    if(modified)next.edits.set(backend,modified);
    restoreFields(next.saved,this.saved,fields);
   }else if(backend===selected||backend===current||fields.some(key=>!sameJson(config[key],projected[key]))){
    if(modified)conflicts.push(backend);
   }else{
    if(this.outputs.has(backend))next.outputs.set(backend,this.outputs.get(backend));
    if(modified)next.edits.set(backend,modified);
   }
  }
  const selectedFields=Object.hasOwn(transportFields,selected)?transportFields[selected]:[];
  const changed=[...sessionFields,...selectedFields].some(key=>!sameJson(getPath(config,key),getPath(syncedConfig,key)));
  return {next,conflicts,changed};
 }
 switchTo(previous,backend){
  const from=previous.outputBackend;
  this.outputs.set(from,previous);
  const next=this.project({...structuredClone(previous),outputBackend:backend});
  const cached=this.outputs.get(backend);
  if(cached){
   restoreFields(next,cached,sessionFields);
   restoreFields(next,cached,transportFields[backend]);
  }else{
   restoreFields(next,this.saved,transportFields[backend]);
   if(backend==='wasapi'){
    migrateLayout(next,previous.outputLayout,'2.0');
    next.outputLayout='7.1.4';next.lsac??={filterFile:''};next.lsac.enabled=true;
    next.renderer='roar';next.mode='olr';next.routing=null;
    next.wasapi??={dllPath:'',endpointId:''};
   }else if(from==='wasapi')migrateLayout(next,'2.0',next.outputLayout);
   updateSourceSelection(next,from);
  }
  return prepare(next,'playback');
 }
}

export function validateAes67(value){
 if(value?.outputBackend!=='aes67')return [];
 const problems=aes67BlockProblems(value.aes67??{},layoutFor(value.outputLayout).channels.length);
 if(value.sampleRate!==48000)problems.push({path:'sampleRate',message:'AES67 固定 48000 Hz'});
 if(!['fixed','unified'].includes(value.sourcePolicy))problems.push({path:'sourcePolicy',message:'AES67 选流方式必须是固定源流或统一输入'});
 return problems;
}
export function problemText(problems,limit=4){
 const lines=problems.slice(0,limit).map(problem=>'· '+problem.message);
 if(problems.length>limit)lines.push('…另有 '+(problems.length-limit)+' 项问题');
 return lines.join('\n');
}

// Migrate only on an explicit layout choice; never silently reshape raw JSON.
export function migrateLayout(value,oldId,newId){
 const channels=id=>id==='2.0'?['L','R']:layoutFor(id).channels;
 const old=channels(oldId),next=channels(newId);
 const indices=value.channelOrder==='custom'?(value.routing?.sourceChannelIndices??old.map((_,i)=>i)):value.channelOrder==='dvs-speakers'?orders['dvs-speakers']:old.map((_,i)=>i);
 const devices=new Map(indices.map((source,slot)=>[old[source],value.routing?.physicalChannels?.[slot]??slot]));
 const used=new Set(next.filter(c=>devices.has(c)).map(c=>devices.get(c)));let available=0;
 const physical=next.map(c=>{if(devices.has(c))return devices.get(c);while(used.has(available))available++;used.add(available);return available++;});
 const trims=value.outputProcessing?.trim??old.map(()=>1),delays=value.outputProcessing?.delayFrames??old.map(()=>0);
 value.outputProcessing??={};value.outputProcessing.trim=next.map(c=>old.includes(c)?trims[old.indexOf(c)]:1);value.outputProcessing.delayFrames=next.map(c=>old.includes(c)?delays[old.indexOf(c)]:0);
 value.outputLayout=newId;value.channelOrder='olr';value.routing={physicalChannels:physical};return value;
}
