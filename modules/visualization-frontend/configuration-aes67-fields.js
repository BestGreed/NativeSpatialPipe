import {previewAes67Flows,replanAes67ForLayout,aes67MaxChannelsPerFlow} from './configuration-aes67.js';
import {translate} from './i18n.js';

// Only unset optional fields on the copy the form is collecting. A zero
// port must remain distinct from an empty automatic continuation.
export function handleEmptyAes67Field(aes,path,text){
 if(String(text).trim()!=='')return false;
 if(path==='aes67.name'){delete aes.name;return true;}
 if(path==='aes67.basePort'){delete aes.basePort;return true;}
 const match=/^aes67\.flows\.(\d+)\.(port|payloadType|destIp)$/.exec(path);
 if(!match)return false;
 const [,index,key]=match,row=aes.flows[index];
 if(key==='destIp')return text===''&&row?.destIp===undefined;
 delete row[key];return true;
}

export function requestAes67Plan(aes,count){
 const removed=aes.flows?.slice(Math.ceil(count/aes67MaxChannelsPerFlow(aes)))??[];
 const overrides=removed.some(row=>row?.destIp||row?.port!=null||row?.payloadType!=null||row?.srcInterfaceIp);
 if((overrides||(aes.channelMap&&aes.channelMap.length!==count))&&
    !confirm(translate('新的分流方案将移除不适用的逐流设置或声道映射。继续？')))return null;
 return replanAes67ForLayout(aes,count);
}

function advancedGroup(container,title,note){const details=document.createElement('details');details.className='config-advanced';const summary=document.createElement('summary');summary.textContent=title;details.append(summary);if(note){const help=document.createElement('p');help.className='config-advanced-note';help.textContent=note;details.append(help);}const body=document.createElement('div');body.className='config-fields';details.append(body);container.append(details);return body;}

// Keep form ownership in configuration.js. A duration change asks the page
// to collect all pending edits before replacing the channel split.
export function renderAes67Fields(aes,layoutChannels,{field,group,readField,markDirty,changePacketDuration}){
  const body=group('AES67 网络输出');
  field(body,'aes67.name','设备名（留空自动）','text',null,'留空时使用 NSP-<计算机名>。');
  field(body,'aes67.srcInterfaceIp','源网卡绑定 IP（可空）','text',null,'组播目标时必填；须为本机单播 IPv4。');
  const automatic=aes.flows==null;
  const maxFlowChannels=aes67MaxChannelsPerFlow(aes);
  const flows=previewAes67Flows(aes,layoutChannels);
  const flowNeeded=flows.length;
  field(body,automatic?'aes67.groupBase':'aes67.flows.0.destIp','起始目标地址','text');
  field(body,'aes67.basePort','会话基准端口','integer',null,'留空使用 5004。').placeholder='5004';
  const firstPort=automatic?null:field(body,'aes67.flows.0.port','流 1 RTP 端口','integer',null,'留空或 0 继承会话基准端口。');
  const basicNote=document.createElement('p');basicNote.className='aes67-flow-note';
  basicNote.textContent='高级设置中可预览自动分配的地址和端口。保存只记录输入值。';
  body.parentElement.append(basicNote);
  const packNote=document.createElement('p');packNote.className='aes67-flow-note';
  packNote.textContent='打包规则：每流最多 '+maxFlowChannels+' 声道；当前布局 '+layoutChannels+' 声道拆成 '+flowNeeded+' 条流。';
  body.parentElement.append(packNote);
  const fixedNote=document.createElement('p');fixedNote.className='aes67-fixed-note';
  fixedNote.textContent=aes.codec==='L16'?'固定参数：48 kHz · L16 · 组播 TTL 32 · SSRC 自动生成 · 软件时间戳。':'固定参数：48 kHz · L24 · 组播 TTL 32 · SSRC 自动生成 · 软件时间戳。';
  body.parentElement.append(fixedNote);

  // Advanced settings are collapsed by default: everything that a deployment
  // can tune but does not need to touch for a standard AES67 session.
  const advanced=advancedGroup(body.parentElement,'高级设置（协议、时钟与逐流参数）','对接第三方设备时使用；日常保持默认。');
  const advancedHeading=text=>{const p=document.createElement('p');p.className='config-advanced-heading';p.textContent=text;advanced.append(p);};
  advancedHeading('打包与负载');
  const ptime=field(advanced,'aes67.ptimeUs','打包时长','integer',[{value:1000,label:'1 ms · 48 帧'},{value:4000,label:'4 ms · 192 帧'}],'常规选 1 ms；网络抖动大才选 4 ms。');
  field(advanced,'aes67.pacing','发送节拍模式','text',[{value:'lowLatency',label:'低延迟'},{value:'standard',label:'标准'}],'低延迟：抖动更小、更吃 CPU；标准：更省 CPU、缓冲要更大。');
  field(advanced,'aes67.payloadType','RTP payloadType','integer',null,'动态负载类型范围 96–127，AES67 默认 96。');
  field(advanced,'aes67.sapAddress','SAP 公告组（可空）','text',null,'留空使用 224.2.127.254:9875；也可填自定义组播组。');
  field(advanced,'aes67.sapIntervalMs','SAP 公告间隔（ms）','integer',null,'1000–300000，默认 30000。');
  advancedHeading('PTP 时钟');
  field(advanced,'aes67.ptp.domain','PTP domain（0–127）','integer');
  field(advanced,'aes67.ptp.lockTimeoutMs','PTP 锁定超时（ms）','integer');

  advancedHeading('逐流编辑');
  const flowWrap=document.createElement('div');flowWrap.className='config-channels aes67-flows';
  const flowTable=document.createElement('table');
  const flowHead=document.createElement('tr');for(const title of ['流','目标地址','端口','payloadType','声道']){const th=document.createElement('th');th.textContent=title;flowHead.append(th);}flowTable.append(flowHead);
  const inheritedPorts=[];
  const cells=flows.map((flow,index)=>{
   const row=document.createElement('tr');
   const name=document.createElement('th');name.scope='row';name.textContent='流 '+(index+1);row.append(name);
   const cell=(key,title,kind)=>{
    const td=document.createElement('td');row.append(td);
    if(automatic||(index===0&&key!=='payloadType')){
     const span=document.createElement('span');span.className='aes67-flow-readonly';
     if(!automatic)span.title='流 1 在基础设置中编辑';
     td.append(span);return span;
    }
    const input=field(td,'aes67.flows.'+index+'.'+key,'流 '+(index+1)+' '+title,kind);
    td.querySelector('span').hidden=true;return input;
   };
   const fields={destIp:cell('destIp','目标 IP','text'),port:cell('port','端口','integer'),payloadType:cell('payloadType','payloadType','integer')};
   if(!automatic&&index>0){
    const hint=document.createElement('small');
    fields.port.parentElement.append(hint);inheritedPorts[index]=hint;
   }
   const channelsCell=document.createElement('td');channelsCell.textContent=(flow.channels??'?')+' ch · 偏移 '+(flow.channelOffset??'?');row.append(channelsCell);
   flowTable.append(row);return fields;
  });
  flowWrap.append(flowTable);advanced.append(flowWrap);
  const flowNote=document.createElement('p');flowNote.className='aes67-flow-note';
  flowNote.textContent=automatic?'根据起始地址和布局均分声道。表格仅显示预估值。':
    '空白地址自动分配。端口 0 继承会话基准端口。预估值随输入更新。';
  advanced.append(flowNote);
  // A preview is never collected as input. Invalid or incomplete edits
  // clear stale estimates without rebuilding the advanced disclosure.
  const panel=body.parentElement;
  const flowPreview=()=>{
   const value={aes67:structuredClone(aes)};
   let estimates=[];
   try{
    for(const input of panel.querySelectorAll('[data-path]')){
     if(input.dataset.path.startsWith('aes67.'))readField(value,input);
    }
    estimates=previewAes67Flows(value.aes67,layoutChannels);
   }catch{/* Number currently being edited. */}
   if(firstPort)firstPort.placeholder=String(estimates[0]?.port??'—');
   cells.forEach((fields,index)=>{
    const inherited=inheritedPorts[index];
    if(inherited){
     inherited.hidden=fields.port.value!=='0';
     inherited.textContent='→ '+(estimates[index]?.port??'—');
    }
    for(const [key,control] of Object.entries(fields)){
     const display=estimates[index]?.[key]||'—';
     if(control.dataset.path)control.placeholder=String(display);
     else control.textContent=String(display);
    }
   });
  };
  flowPreview();
  if(!automatic&&flows.length>1){
   const auto=document.createElement('button');auto.type='button';auto.textContent='将后续流的地址和端口恢复自动';
   auto.addEventListener('click',()=>{
    const overrides=cells.slice(1).flatMap(row=>[row.destIp,row.port]).filter(input=>input.value!=='');
    if(!overrides.length||!confirm(translate('清除流 2 及后续流的地址和端口？其他逐流设置将保留。')))return;
    for(const input of overrides){input.value='';input.removeAttribute?.('aria-invalid');}
    markDirty('aes67.flows');flowPreview();
   });
   advanced.append(auto);
  }
  ptime.addEventListener('change',()=>{
   if(!changePacketDuration())ptime.value=aes.ptimeUs;
  });
  return flowPreview;
}
