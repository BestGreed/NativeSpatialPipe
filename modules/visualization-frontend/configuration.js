import {orders,getPath,setPath,prepare,numeric,finish,outputLayouts,layoutFor,deviceChannels,migrateLayout,supportsActiveSource,updateSourceSelection,validateAes67,problemText,OutputDrafts,parseConfigJson,isOutputField} from './configuration-model.js';
import {renderAes67Fields,handleEmptyAes67Field,requestAes67Plan} from './configuration-aes67-fields.js';
import {translate,uiReady} from './i18n.js';
await uiReady;
const $=id=>document.getElementById(id);
let token='',id='playback',loaded=null,working=null,dirty=false,loading=false,rawDirty=false,routePreview=null;
let page=0,edit=0,syncedAt=0,syncedConfig=null,saving=false,drafts=null,flowPreview=null;
const formats=['WindowsSonic','DTSXForHomeTheater','DolbyAtmosForHomeTheater','DolbyAtmosForHeadphones','DolbyAtmosForSpeakers','DTSHeadphoneX','DTSXUltra'];
function message(text,error=false){$('result').textContent=text.split(/(?<=。)/u).filter(Boolean).map(part=>translate(part)).join(' ');$('result').dataset.error=String(error);}
function markDirty(path=''){
 edit++;dirty=true;$('dirtyState').textContent='有未保存修改';
 if(drafts&&isOutputField(path))drafts.edits.set(working.outputBackend,edit);
}
function updateSave(){ $('save').disabled=loading||saving||!working||Boolean(loaded?.repairError); }
async function api(path,options={}){
 const response=await fetch('/api/web/'+path,{cache:'no-store',...options});
 const data=await response.json();
 if(!response.ok)throw Error(data.error??'HTTP '+response.status);
 // The parsed response may already have rounded a number. Check the file
 // text independently before handing the configuration to the form.
 if(path.startsWith('config/')&&data.config&&typeof data.raw==='string'){
  try{parseConfigJson(data.raw);}
  catch(error){return {...data,config:null,repairError:error.message};}
 }
 return data;
}
function field(container,path,label,type='number',options=null,note='',offset=0){
 const row=document.createElement('label');row.className='config-field';const title=document.createElement('span');title.textContent=label;row.append(title);
 const input=document.createElement(options?'select':'input');input.dataset.path=path;input.dataset.kind=type;
 if(options){for(const value of options){const option=document.createElement('option');option.value=typeof value==='object'?value.value:value;option.textContent=typeof value==='object'?value.label:value;if(value.disabled)option.disabled=true;input.append(option);}}
 else{input.type=type==='integer'?'number':type;if(type==='number')input.step='any';if(type==='integer')input.step='1';}
 const configured=getPath(working,path);
 const suggestion=getPath(loaded?.formDefaults,path);
 const value=(configured===undefined||(configured===null&&path!=='wasapiUpmix.cpuFallbackDll')||configured==='')?suggestion??configured:configured;
 if(type==='checkbox')input.checked=value??false;else input.value=value==null||value===''?'':offset?value+offset:value;
 if(offset){input.dataset.offset=String(offset);input.min=String(offset);input.max='256';}
 if(path==='driver')input.setAttribute('list','asioDrivers');
 input.addEventListener('input',()=>{input.removeAttribute?.('aria-invalid');markDirty(path);if(path.startsWith('routing.'))updateRoutePreview();if(path.startsWith('aes67.'))flowPreview?.();});
 input.addEventListener('change',()=>{
  if(!['outputBackend','renderer','sourcePolicy','channelOrder','outputLayout'].includes(path)){
   if(path.startsWith('routing.'))updateRoutePreview();
   return;
  }
  try{
   markDirty(path);
   if(path==='outputBackend'){
    const previous=collect(true);
    working=drafts.switchTo(previous,input.value);
   }else{
    const next=collect();
    if(path==='outputLayout'){
     migrateLayout(next,working.outputLayout,next.outputLayout);
     if(next.outputBackend==='aes67'&&!replan(next)){
      input.value=working.outputLayout;
      return;
     }
    }
    if(['renderer','sourcePolicy','outputLayout'].includes(path))updateSourceSelection(next);
    working=prepare(next,id);
   }
   render();
  }catch(error){input.value=getPath(working,path);message(error.message,true);}
 });
 row.append(input);if(note){const small=document.createElement('small');small.textContent=note;row.append(small);}container.append(row);
 return input;
}
function readField(value,input,switching=false){
 const {path,kind,offset}=input.dataset;
 if(input.disabled||path==='outputBackend')return;
 if((path==='pcmCapture.enabled'||path==='wasapiUpmix.enabled')&&!input.checked&&getPath(value,path)===undefined)return;
 if(path.startsWith('aes67.')&&handleEmptyAes67Field(value.aes67,path,input.value))return;
 let data=kind==='checkbox'?input.checked:input.value;
 if(kind==='integer'||kind==='number'){
  try{data=numeric(input.value,kind==='integer')-Number(offset??0);}
  catch(error){
   // Unfinished device fields may stay in this draft while another
   // output is selected. Do not let them enter a submitted document.
   if(!switching||!isOutputField(path))throw error;
  }
 }
 setPath(value,path,data);
}
function collect(switching=false){
 if(!working)throw Error('配置尚未加载');
 const value=structuredClone(working);
 for(const input of $('fields').querySelectorAll('[data-path]'))readField(value,input,switching);
 return id==='playback'?finish(drafts.project(value)):value;
}
function replan(value){
 const plan=requestAes67Plan(value.aes67,deviceChannels(value).length);
 if(!plan)return false;
 value.aes67=plan;
 return true;
}
function changePacketDuration(){
 try{
  const next=collect();
  if(!replan(next))return false;
  working=prepare(next,id);markDirty('aes67.ptimeUs');render();
  $('fields').querySelector('details').open=true;
  return true;
 }catch(error){message(error.message,true);return false;}
}
function group(title){const fieldset=document.createElement('fieldset');const legend=document.createElement('legend');legend.textContent=title;fieldset.append(legend);const body=document.createElement('div');body.className='config-fields';fieldset.append(body);$('fields').append(fieldset);return body;}
function render(){
 routePreview=null;flowPreview=null;$('fields').replaceChildren();if(!working)return;
 if(id==='backend'){
  const body=group('后端启动默认值');field(body,'version','配置版本','integer');field(body,'spatialFormat','默认空间格式','text',formats,'这是启动默认值，不会切换当前端点；FSA 启动时可能显式指定格式。');field(body,'fullTiming','完整时序统计','checkbox',null,'保存后需要重启后端服务才能加载。');return;
 }
 const channelLabels=deviceChannels(working);
 const recording=group('诊断录制（默认关闭）');field(recording,'recording.rawStreamStats','原始空间流统计','checkbox',null,'下次启动时启用每路对象和 Bed 声道统计。');field(recording,'recording.pcm','PCM 旁录','checkbox',null,'独立有界录音池，保存 DSP 前音频；磁盘跟不上会丢录音块，不阻塞播放。');field(recording,'recording.telemetrySnapshots','遥测快照存档','checkbox',null,'额外保存 JSONL，可能占用大量磁盘；关闭后实时遥测与可视化仍可使用。');
 let body=group('渲染器与输出设备');field(body,'renderer','渲染后端','text',['roar','lira'],'ROAR 当前使用 OLR 模式；LIRA 是独立渲染后端。');field(body,'outputBackend','输出方式','text',[{value:'aoip',label:'原生 AoIP 网络输出'},{value:'asio',label:'外挂 ASIO 输出'},{value:'wasapi',label:'WASAPI 系统播放端点'},{value:'aes67',label:'AES67 网络输出'}],'更改输出方式后请重启 FSA。保存不会中断当前播放。');if(working.outputBackend==='asio')field(body,'driver','ASIO 驱动标识','text',null,'从本机注册驱动中选择，或输入 asio:{CLSID}。这里只读取注册表，不打开设备。');if(working.outputBackend==='wasapi')field(body,'wasapi.endpointId','WASAPI 输出端点 ID','text',null,'共享模式，当前支持 48 kHz 双声道；保留端点 APO 处理。不会改变默认输入端点。');
 field(body,'outputLayout','核心渲染布局','text',[...outputLayouts.map(p=>({value:p.id,label:p.id+' · '+p.channels.length+' 声道',disabled:working.outputBackend==='wasapi'&&p.id!=='7.1.4'})),...(working.renderer==='lira'?[]:[{value:'roar-custom-6dof',label:'6DoF 测量自定义（预留）',disabled:true}])],working.outputBackend==='wasapi'?'LSAC 将 7.1.4 下混至 WASAPI 设备的 2.0 输出。':'切换布局会按声道名称迁移校准和接线。');
 if(working.outputBackend==='wasapi'){
  const wasapiMode=field(body,'wasapi.mode','WASAPI 输出模式','text',[{value:'shared',label:'共享'},{value:'exclusive',label:'独占'}]);
  if(!wasapiMode.value)wasapiMode.value='shared';
  const wasapiPeriod=field(body,'wasapi.periodFrames','WASAPI 独占周期（帧）','integer',null,'范围 144–1920 帧，默认 480。');
  if(wasapiPeriod.value==='')wasapiPeriod.value='480';
  const updateWasapiPeriod=()=>{wasapiPeriod.disabled=wasapiMode.value!=='exclusive';};
  wasapiMode.addEventListener('change',updateWasapiPeriod);updateWasapiPeriod();
  field(body,'lsac.filterFile','LSAC 实测 FIR 路径','text');
 }
 if(working.outputBackend==='aes67'){
  flowPreview=renderAes67Fields(working.aes67,channelLabels.length,{field,group,readField,markDirty,changePacketDuration});
 }
 const session=working.outputBackend==='aes67'?group('会话与渲染'):body;
 field(session,'mediaFoundation.enabled','启用 Media Foundation 播放适配','checkbox');
 const sourcePolicies=[{value:'fixed',label:'固定源流'},{value:'unified',label:'空间流与普通 PCM 统一输入',disabled:working.renderer==='lira'}];
 if(supportsActiveSource(working.outputBackend))sourcePolicies.unshift({value:'active',label:'自动跟随活动流'});
 field(session,'sourcePolicy','选流方式','text',sourcePolicies,working.outputBackend==='aes67'?'AES67 默认使用固定源流。':'');
 if(working.sourcePolicy==='unified'){
  const slotProfile=field(session,'unifiedSlotProfile','输入槽位配置','text',[
   {value:'standard',label:'标准'},
   {value:'dtsxHtCompact',label:'DTS:X HT 紧凑（测试）'}
  ],'紧凑配置仅供 DTS:X 家庭影院端点使用。Bed 和 PCM 各预热 4 路，最多各 8 路。');
  if(!slotProfile.value)slotProfile.value='standard';
  const primary=field(session,'unifiedPrimaryPolicy','空间主流选举','text',[
   {value:'legacy',label:'沿用当前默认策略'},
   {value:'objectCount',label:'按活跃对象数异步选举（测试）'}
  ],'保存后在下一次会话启动时生效。');
  if(!primary.value)primary.value='legacy';
 }
 if(working.sourcePolicy==='fixed'||(working.outputBackend==='asio'&&working.sourcePolicy!=='unified'))field(session,'sourceStream','固定源流索引（0–3）','integer');
 // AES67, native AoIP and WASAPI run at the protocol-fixed 48 kHz rate; only the
 // ASIO device path exposes a device-dependent sample rate.
 if(working.outputBackend==='asio')field(session,'sampleRate','设备采样率（Hz）','number');
 if(working.outputBackend==='asio'){field(session,'bufferFrames','驱动缓冲（帧，0 为驱动默认）','integer');field(session,'clockSync','匹配设备时钟','checkbox');field(session,'prebufferFrames','预缓冲（源帧，0 为自动）','integer');}
 field(session,'drainTimeoutMs','显式停止时排空超时（ms）','integer');
 body=group('普通 PCM 捕获');
 const pcmEnabled=field(body,'pcmCapture.enabled','启用普通 WASAPI PCM 捕获','checkbox',null,
  '选流方式设为「空间流与普通 PCM 统一输入」时，与空间流合流。');
 const pcmEndpoint=field(body,'pcmCapture.inputEndpointId','PCM 输入端点 ID','text',null,'统一输入在启动时跟随 FSA 会话端点。此字段用于独立 PCM 捕获。');
 const pcmPid=field(body,'pcmCapture.sourcePid','来源进程 PID','integer',null,'0 表示自动选择唯一符合条件的活动流。');
 if(pcmPid.value==='')pcmPid.value='0';
 const pcmCaptureDll=field(body,'pcmCapture.captureDll','PCM 采集 DLL（绝对路径）','text');
 const pcmIngressDll=field(body,'pcmCapture.ingressDll','PCM 入口 DLL（绝对路径）','text');
 function updatePcmFields(){
  const followsSession=working.sourcePolicy==='unified';
  pcmEndpoint.disabled=!pcmEnabled.checked||followsSession;
  if(followsSession){pcmEndpoint.value='';pcmEndpoint.placeholder='跟随 FSA 会话端点';}
  for(const input of [pcmPid,pcmCaptureDll,pcmIngressDll])input.disabled=!pcmEnabled.checked;
 }
 pcmEnabled.addEventListener('change',updatePcmFields);updatePcmFields();
 if(working.outputLayout==='7.1.4'&&working.renderer==='roar'){
  body=group('普通 PCM 上混');
  const upmixEnabled=field(body,'wasapiUpmix.enabled','启用 Joint 上混','checkbox',null,'先选择「空间流与普通 PCM 统一输入」并启用普通 PCM 捕获。');
  const upmixPaths=[
   field(body,'wasapiUpmix.dllPath','Joint DLL（绝对路径）','text',null,'安装位置未检测到文件时，可填自定义路径。'),
   field(body,'wasapiUpmix.modelPath','模型文件（绝对路径）','text'),
   field(body,'wasapiUpmix.freeSurroundDll','FreeSurround DLL（绝对路径）','text'),
   field(body,'wasapiUpmix.cpuFallbackDll','CPU 回退 DLL（可留空）','text')
  ];
  function updateUpmixFields(){
   upmixEnabled.disabled=working.sourcePolicy!=='unified'||!pcmEnabled.checked;
   if(upmixEnabled.disabled)upmixEnabled.checked=false;
   for(const input of upmixPaths)input.disabled=!upmixEnabled.checked;
  }
  pcmEnabled.addEventListener('change',updateUpmixFields);
  upmixEnabled.addEventListener('change',updateUpmixFields);updateUpmixFields();
 }
 if(working.outputBackend==='aoip'){body=group('AoIP 网络模块');field(body,'aoip.interfaceIp','本机发送网卡 IPv4','text');field(body,'aoip.masterIp','主时钟 IPv4','text',null,'留空时自动跟随发送网卡上的 PTPv1 主时钟；填写地址时固定跟随。');field(body,'aoip.mac','设备 MAC（12 位十六进制，无分隔符）','text');field(body,'aoip.name','网络设备名称（ASCII）','text');field(body,'aoip.txLatencyUs','TX 延迟设置（微秒）','integer',null,'默认 4000，即 4 ms；不是发包周期。');field(body,'aoip.framesPerPacket','每包帧数','integer',null,'默认 32；0 按接收端请求，覆盖值需接收端兼容。');field(body,'aoip.prebufferFrames','PCM 预缓冲（帧）','integer',null,'范围 32–4800 帧；默认 960（20 ms），64 帧约 1.33 ms。');}
 body=group('公共 DSP · 渲染输出池内处理');const lsacGain=working.lsac?.enabled&&working.lsac.gain!=null;const limiterPath=working.lsac?.enabled&&working.lsac.limiter?'lsac.limiter':'outputProcessing.limiter';field(body,'outputProcessing.bypass','跳过整个公共 DSP','checkbox',null,'开启后音量、trim、延迟和 limiter 均不处理；中性配置也会自动跳过。');field(body,lsacGain?'lsac.gain':'master','主音量（线性，1 为原值）');field(body,limiterPath+'.enabled','启用 limiter','checkbox');field(body,limiterPath+'.ceiling','峰值上限（0–1）');field(body,limiterPath+'.releaseMs','释放时间（ms）');field(body,limiterPath+'.lookaheadFrames','前视（0–4800 源帧）','integer','', '开启 limiter 时增加相应延迟；源采样率为 48 kHz。');
 if(working.lsac?.enabled){body=group('LSAC 虚拟低音');field(body,'lsac.virtualBass.enabled','启用虚拟低音','checkbox',null,'生成可重放的较高谐波，保留原有空间方向；保存后下次会话生效。');field(body,'lsac.virtualBass.amount','增强强度（0–0.5）','number',null,'首版建议 0.18；0 仅保留低频保护。');field(body,'lsac.virtualBass.highpassHz','低频保护高通（Hz）','number',null,'0 为关闭保护高通；启用范围 80–180Hz。虚拟低音可继续工作。');}
 body=group('声道校准');
 const wrap=document.createElement('div');wrap.className='config-channels';const table=document.createElement('table');const head=document.createElement('tr');for(const title of ['标准声道','Trim（线性）','延迟（源帧）']){const th=document.createElement('th');th.textContent=title;head.append(th);}table.append(head);
 for(let i=0;i<channelLabels.length;i++){const row=document.createElement('tr');const name=document.createElement('th');name.scope='row';name.textContent=channelLabels[i];row.append(name);for(const [key,kind] of [['trim','number'],['delayFrames','integer']]){const cell=document.createElement('td');field(cell,`outputProcessing.${key}.${i}`,`${channelLabels[i]} ${key}`,kind);cell.querySelector('span').hidden=true;row.append(cell);}table.append(row);}wrap.append(table);body.parentElement.append(wrap);
 if(working.outputBackend==='asio'){const route=group('设备路由');field(route,'channelOrder','输出声道排列','text',[{value:'olr',label:'标准顺序'},{value:'dvs-speakers',label:'DVS 扬声器接线顺序（仅 7.1.4）',disabled:working.outputLayout!=='7.1.4'},{value:'custom',label:'自定义顺序'}],'切换后，下方每个输出槽的声道随之变化；设备输出通道号保留。');
 routePreview=document.createElement('p');routePreview.className='route-preview';routePreview.dataset.routePreview='true';routePreview.setAttribute('aria-live','polite');route.parentElement.append(routePreview);
 const standard=channelLabels.map((_,i)=>i);const source=working.channelOrder==='custom'?(working.routing.sourceChannelIndices??standard):working.channelOrder==='olr'?standard:orders[working.channelOrder];
 if(working.channelOrder==='custom')working.routing.sourceChannelIndices??=standard.slice();
 const routeWrap=document.createElement('div');routeWrap.className='config-channels';const routeTable=document.createElement('table');const routeHead=document.createElement('tr');for(const title of ['输出槽','声道','ASIO 设备输出通道（从 1 开始）']){const th=document.createElement('th');th.textContent=title;routeHead.append(th);}routeTable.append(routeHead);
 for(let i=0;i<channelLabels.length;i++){const row=document.createElement('tr');const slot=document.createElement('th');slot.scope='row';slot.textContent=String(i+1);row.append(slot);const speaker=document.createElement('td');
  if(working.channelOrder==='custom')field(speaker,`routing.sourceChannelIndices.${i}`,`输出槽 ${i+1} 的声道`,'integer',channelLabels.map((label,value)=>({value,label})));else speaker.textContent=channelLabels[source?.[i]]??'?';
  row.append(speaker);const device=document.createElement('td');field(device,`routing.physicalChannels.${i}`,`输出槽 ${i+1} 的设备输出通道`,'integer',null,'',1);device.querySelector('span').hidden=true;row.append(device);routeTable.append(row);
 }routeWrap.append(routeTable);route.parentElement.append(routeWrap);}
 if(working.renderer!=='lira'){working.positionMapping??={mode:'scaled',reference:1};body=group('ROAR / OLR 坐标映射');field(body,'positionMapping.mode','半径映射','text',['scaled','direction']);field(body,'positionMapping.reference','半径参考值','number',null,'scaled 保留完整半径并除以参考值；direction 使用单位方向，参考值必须为 1。');}
 if(working.renderer!=='lira'){working.roarCustomLayout??={version:1,measurementFile:null};const slot=group('ROAR · 6DoF 自定义布局插槽（预留）');field(slot,'roarCustomLayout.measurementFile','测量配置路径（可留空）','text',null,'仅保存插槽信息；本轮不加载测量文件，也不启用自定义几何或实时追踪。');}
 body=group('模块路径');field(body,'bridgeDll','ROAR 桥接 DLL（绝对路径）','text');if(working.outputBackend==='asio')field(body,'asioDll','ASIO 输出 DLL（绝对路径）','text');if(working.outputBackend==='wasapi')field(body,'wasapi.dllPath','WASAPI 输出 DLL（绝对路径）','text');field(body,'rendererDll','LIRA DLL（LIRA 时必填）','text');
 updateRoutePreview();
}
function updateRoutePreview(){if(!routePreview)return;try{const value=collect();const channelLabels=layoutFor(value.outputLayout).channels;const source=value.channelOrder==='custom'?value.routing.sourceChannelIndices:value.channelOrder==='olr'?channelLabels.map((_,i)=>i):orders[value.channelOrder];routePreview.textContent='声道排列：'+source.map(index=>channelLabels[index]??'?').join(' → ')+'\n设备输出：'+source.map((index,slot)=>`${channelLabels[index]??'?'} → 第 ${value.routing.physicalChannels[slot]+1} 路`).join(' ｜ ');}catch{routePreview.textContent='请补全有效配置，查看声道与设备输出的对应关系。';}}
const playbackApply='更改输出方式或原生 AoIP 参数后请重启 FSA。其他播放配置下次会话读取。保存不会自动重启。';
function showFile(value){
 $('fileInfo').textContent=translate(value.exists?'文件：':'尚无文件；首次保存会创建并登记：')+' '+value.path;
 $('revisionInfo').textContent=translate('文件修订：')+' '+value.revision+' · '+translate('当前会话是否已加载：未知（不假定保存即生效）');
}
function syncJson(config,raw){
 syncedConfig=config;syncedAt=edit;rawDirty=false;
 $('rawConfig').value=raw??JSON.stringify(config,null,2);
}
function openDraft(config,outputs){
 const next=prepare(config,id);
 drafts=id==='playback'?(outputs??new OutputDrafts(config)):null;
 working=next;render();updateSave();
}
async function load(next=id){
 if(loading)return;
 if(dirty&&!confirm(translate('放弃未保存的修改，重新读取配置？')))return;
 const requestedAt=edit;
 loading=true;updateSave();
 try{
  const value=await api('config/'+next);
  if(requestedAt!==edit){message('读取期间有新修改，已保留当前草稿。');return;}
  // A reload of the same file also starts a new page instance.
  page++;id=next;loaded=value;saving=false;dirty=false;
  working=null;drafts=null;
  if(value.config&&typeof value.config==='object'&&!Array.isArray(value.config)){
   const config=structuredClone(value.config);
   if(value.exists===false&&config.aes67===null)delete config.aes67;
   try{openDraft(config);}catch{working=null;}
  }
  if(!working)render();
  $('configTitle').textContent=id==='playback'?'播放与公共 DSP':'后端默认配置';
  $('playbackTab').setAttribute('aria-pressed',String(id==='playback'));$('backendTab').setAttribute('aria-pressed',String(id==='backend'));
  $('applyInfo').textContent=id==='playback'?playbackApply:'保存后需要后端服务重启；FSA 重启不一定会重启已驻留的后端。';
  showFile(value);$('dirtyState').textContent='';
  syncJson(value.exists?value.config:working??value.config,value.config==null?value.raw:undefined);
  if(value.repairError){message(value.repairError,true);return;}
  message(value.validationError?'当前配置校验：'+value.validationError+'。请修正后保存。':'已读取配置。',Boolean(value.validationError));
 }catch(error){message(error.message,true);}finally{loading=false;updateSave();}
}
$('configForm').addEventListener('submit',async event=>{
 event.preventDefault();
 if(loading||saving||!working||Boolean(loaded?.repairError))return;
 const owner=page,version=edit,submittedDrafts=drafts;
 saving=true;updateSave();
 try{
  if(rawDirty)throw Error('请先将修改的 JSON 应用到表单，再保存。');
  const config=collect();
  const problems=id==='playback'?validateAes67(config):[];
  if(problems.length){const first=problems[0];const input=Array.from($('fields').querySelectorAll('[data-path]')).find(item=>item.dataset.path===first.path);if(input){for(let item=input.parentElement;item;item=item.parentElement){if(item.tag==='details'||item.tagName==='DETAILS'){item.open=true;break;}}input.setAttribute('aria-invalid','true');input.focus?.();input.scrollIntoView?.({block:'center'});}throw Error('配置校验未通过：\n'+problemText(problems));}
  const saved=await api('config/'+id,{
   method:'PUT',headers:{'Content-Type':'application/json','X-NSP-Token':token},
   body:JSON.stringify({revision:loaded.revision,config})
  });
  if(owner!==page)return;
  loaded=saved;showFile(saved);
  if(saved.repairError){
   if(edit===version){
    working=null;drafts=null;render();syncJson(null,saved.raw);
   }
   message(saved.repairError,true);return;
  }
  if(drafts&&submittedDrafts===drafts){
   drafts.saved=saved.config;
   if(drafts.edits.get(config.outputBackend)<=version)drafts.edits.delete(config.outputBackend);
  }
  if(edit!==version){
   dirty=true;$('dirtyState').textContent='有未保存修改';
   message('上一版已保存，当前修改尚未保存。');return;
  }
  // Only the file snapshot was acknowledged. Keep the live DOM, focus,
  // disclosure state, automatic inputs and other output drafts intact.
  dirty=Boolean(drafts?.edits.size);
  $('dirtyState').textContent=dirty?'其他输出仍有未保存修改':'已保存，未自动应用';
  syncJson(saved.config);
  message('校验通过，已保存。'+(id==='playback'?playbackApply:'重启后端服务后加载。'));
 }catch(error){
  if(owner===page)message(error.message==='RevisionConflict'?'文件已被其他入口修改，请重新读取后再编辑。':error.message,true);
 }finally{
  if(owner===page){saving=false;updateSave();}
 }
});
$('playbackTab').onclick=()=>load('playback');$('backendTab').onclick=()=>load('backend');$('reload').onclick=()=>load();
$('toJson').onclick=()=>{
 try{
  const config=collect();
  if(rawDirty&&!confirm(translate('将表单同步到 JSON 会覆盖尚未应用的原文。继续？')))return;
  syncJson(config);
  message('表单已同步到 JSON，尚未保存。');
 }catch(error){message(error.message,true);}
};
$('rawConfig').addEventListener('input',()=>{rawDirty=true;markDirty();});
$('fromJson').onclick=()=>{
 try{
  const value=parseConfigJson($('rawConfig').value);
  const update=working&&drafts?.applyJson(value,working.outputBackend,syncedAt,syncedConfig);
  if(update?.conflicts.length){
   const names=update.conflicts.map(name=>name==='aoip'?'AoIP':name.toUpperCase()).join(', ');
   if(!confirm(translate('应用 JSON 会替换以下输出的未保存草稿。')+' '+names+' · '+translate('继续？')))return;
  }
  openDraft(value,update?.next);
  if(loaded?.repairError){delete loaded.repairError;updateSave();}
  markDirty();
  if(update?.changed)drafts.edits.set(working.outputBackend,edit);
  syncJson(value,$('rawConfig').value);
  message('JSON 已应用到表单，尚未保存。');
 }catch(error){message(error.message,true);}
};
window.addEventListener('beforeunload',event=>{if(dirty){event.preventDefault();event.returnValue='';}});
async function poll(){try{const state=await api('status');const fsa=state.fsa;const code=state.backend?.sessionState??'后端离线 / 未启动';$('runtime').textContent=translate(fsa.known?(fsa.stale?'FSA 状态已过期':'FSA 在线'):'FSA 状态未知')+' · '+translate(code)+(fsa.message?' · '+fsa.message:'');$('endpointInfo').textContent=fsa.endpoint?translate('端点：')+' '+fsa.endpoint:'';$('runtimeConfig').textContent=state.backend?.config?translate('后端当前内存配置：')+' '+JSON.stringify(state.backend.config):translate('读取状态不会启动 NSp。');}catch(error){$('runtime').textContent='状态读取失败：'+error.message;}finally{setTimeout(()=>{if(document.hidden)setTimeout(poll,2000);else poll();},2000);}}
try{const bootstrap=await api('bootstrap');token=bootstrap.token;const listing=await api('drivers');for(const driver of listing.drivers){const option=document.createElement('option');option.value=driver.driver;option.label=driver.name;option.dataset.i18nPreserve='';$('asioDrivers').append(option);}await load();poll();}catch(error){message('无法连接 Web API Host：'+error.message+'。请通过 FSA 的 Web 地址打开此页。',true);}
