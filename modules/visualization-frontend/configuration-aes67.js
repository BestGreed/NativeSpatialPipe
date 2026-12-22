// AES67 RTP/L24 transport defaults, matching modules/zig-scheduler/aes67_config.zig.
// The optional aes67.name field is deliberately
// absent: an unset name means the runtime picks NSP-<COMPUTERNAME>, and saving
// must not inject a default for it. Packetization is driven by aes67.ptimeUs.
export const aes67Defaults={ptimeUs:1000,pacing:'lowLatency',payloadType:96,srcInterfaceIp:'',ptpDomain:0,sapAddress:'',sapIntervalMs:30000};
// aes67.pacing: lowLatency spins through the whole packet interval, standard
// waits on the timer only. Mirrors aes67_config.zig Pacing.
export const aes67Pacings=['lowLatency','standard'];
// Default split for new explicit flow lists. A groupBase-only file uses
// the scheduler's balanced split and stays in that representation.
export const aes67MaxFlowChannels=8;
// The scheduler accepts the 1 ms media profile and the optional 4 ms row only
// (aes67_config.zig supported_packet_times_us).
export const aes67PtimeFrames={1000:48,4000:192};
export const aes67Ptimes=Object.keys(aes67PtimeFrames).map(Number);
export function aes67SamplesPerPacket(rate,ptimeUs){
 const base=aes67PtimeFrames[Number(ptimeUs)];if(!base)return null;
 // The scheduler only runs at the AES67 mandatory 48 kHz.
 if(Number(rate)!==48000)return null;
 return base;
}
// The editor does not expose the codec; the scheduler defaults to L24.
export function aes67CodecBytes(rate,codec){return codec==='L16'?2:3;}
// AES67 media profile: at most 8 channels per flow, lowered by the 1440-byte
// RTP payload budget (4 ms L24 fits only two channels). Mirrors
// aes67_config.zig maxChannelsPerFlow.
export function aes67MaxChannelsPerFlow(aes){
 const samples=aes67SamplesPerPacket(48000,aes?.ptimeUs??1000);
 if(!samples)return aes67MaxFlowChannels;
 return Math.max(1,Math.min(aes67MaxFlowChannels,Math.floor(1440/(samples*aes67CodecBytes(48000,aes?.codec)))));
}
// Optional wire-order permutation example: the 9.1.6 renderer order mapped onto
// the 16ch container order. Transmitted channel k carries source channel
// channelMap[k]; without a map the renderer source order is used.
export const aes67StandardChannelMap916=[6,7,2,3,8,9,4,5,0,1,10,11,14,15,12,13];

// All operations on a draft take only the AES67 block and the channel
// count. The caller owns the original document and decides when to apply
// a new plan. The scheduler remains responsible for runtime resolution.
export function prepareAes67(block,channels){
 const aes={...aes67Defaults,...structuredClone(block)};
 aes.ptp??={};
 if(typeof aes.ptp==='object'&&!Array.isArray(aes.ptp)){
  aes.ptp={domain:aes.ptpDomain,lockTimeoutMs:10000,...aes.ptp};
  delete aes.ptp.timestamping;
 }
 if(aes.flows==null&&!aes.groupBase)
  aes.flows=proposeAes67Flows(channels,{},aes67MaxChannelsPerFlow(aes));
 delete aes.ssrc;delete aes.ttl;delete aes.sampleRate;
 if(Array.isArray(aes.flows))for(const flow of aes.flows){
  if(!flow||typeof flow!=='object')continue;
  delete flow.ssrc;delete flow.ttl;
 }
 return aes;
}

// ---- AES67 transport validation (mirrors modules/zig-scheduler/aes67_config.zig) ----
function parseIpv4(text){
 if(typeof text!=='string')return null;
 const match=/^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$/.exec(text);
 if(!match)return null;
 const parts=match.slice(1).map(Number);
 return parts.every(part=>part<=255)?parts:null;
}
const unicastIpv4=text=>{const parts=parseIpv4(text);return parts!==null&&parts[0]!==0&&parts[0]!==255&&parts[0]<224;};
export const isIpv4=text=>parseIpv4(text)!==null;
export const isPtpGmid=text=>{const value=String(text??'').trim();return value===''||/^[0-9a-fA-F]{2}(-[0-9a-fA-F]{2}){7}$/.test(value);};
// Destination rules mirror aes67_config.zig resolveDestination: class D
// multicast groups (224.0.0.0-239.255.255.255) and ordinary unicast hosts
// (first octet 1-223) are accepted; 0.x, 255.x and reserved 240-255.x are
// rejected by the scheduler before a socket exists.
const multicastIpv4=text=>{const parts=parseIpv4(text);return parts!==null&&parts[0]>=224&&parts[0]<=239;};
export const isAes67Destination=text=>{
 const parts=parseIpv4(text);
 return parts!==null&&parts[0]>=1&&parts[0]<=239&&!(parts[0]===224&&parts[1]===0&&parts[2]===0);
};
// Last-octet increment with carry into the higher octets; null when the
// address would leave the valid IPv4 range.
function incrementIpv4(parts,step){
 const octets=parts.slice();let carry=step;
 for(let index=3;index>=0&&carry>0;index--){const value=octets[index]+carry;octets[index]=value&255;carry=value>>8;}
 return carry>0||octets[0]>239?null:octets;
}
// A fresh form or explicit layout change proposes the minimum split.
export function proposeAes67Flows(channels,first={},maxPerFlow=aes67MaxFlowChannels){
 const width=Number.isInteger(maxPerFlow)&&maxPerFlow>0?maxPerFlow:aes67MaxFlowChannels;
 return Array.from({length:Math.ceil(channels/width)},(_,index)=>({
  ...(index===0?first:{}),
  destIp:index===0?(first.destIp??''):'',
  channels:Math.min(width,channels-index*width),
  channelOffset:index*width,
 }));
}

// Read-only estimates for the table and early feedback. Never write these
// rows into the submitted document. The native adapter resolves the session.
export function previewAes67Flows(aes,channels){
 let rows=aes?.flows;
 if(rows==null&&aes?.groupBase&&Number.isInteger(channels)&&channels>0){
  const count=Math.ceil(channels/aes67MaxChannelsPerFlow(aes));
  const width=Math.floor(channels/count),extra=channels%count;
  rows=Array.from({length:count},(_,index)=>({
   destIp:index===0?aes.groupBase:'',
   channels:width+(index<extra?1:0),channelOffset:width*index+Math.min(extra,index)
  }));
 }
 if(!Array.isArray(rows))return [];
 const first=rows[0],base=parseIpv4(first?.destIp);
 const multicast=multicastIpv4(first?.destIp),sessionPort=aes.basePort??5004;
 const firstPort=first?.port===0?sessionPort:first?.port??sessionPort;
 return rows.map((row,index)=>{
  const automatic=index>0&&(row?.destIp==null||row.destIp==='');
  const address=automatic&&base?(multicast?incrementIpv4(base,index):base)?.join('.'):row?.destIp;
  const fallback=automatic&&!multicast?firstPort+2*index:sessionPort;
  return {channels:8,channelOffset:0,...row,destIp:address,port:row?.port===0?sessionPort:row?.port??fallback,
   srcInterfaceIp:row?.srcInterfaceIp||aes.srcInterfaceIp,payloadType:row?.payloadType??aes.payloadType};
 });
}

// Only an explicit layout or packet-duration edit can change the split.
// Keep overrides (including port 0) without freezing inherited values.
export function replanAes67ForLayout(block,channels){
 const aes=structuredClone(block);
 if(!aes||!Number.isInteger(channels)||channels<=0)return aes;
 if(Array.isArray(aes.flows)){
  const current=aes.flows;
  const proposal=proposeAes67Flows(channels,{},aes67MaxChannelsPerFlow(aes));
  aes.flows=proposal.map((flow,index)=>({...flow,...current[index],channels:flow.channels,channelOffset:flow.channelOffset}));
 }
 if(Array.isArray(aes.channelMap)&&aes.channelMap.length!==channels)delete aes.channelMap;
 return aes;
}
const intRange=(value,min,max)=>Number.isInteger(value)&&value>=min&&value<=max;
export function aes67BlockProblems(aes,channels){
 const problems=[];
 const flows=previewAes67Flows(aes,channels);
 if(aes?.flows!=null&&aes.groupBase&&!isAes67Destination(aes.groupBase))
  problems.push({path:'aes67.groupBase',message:'AES67 groupBase 必须是有效的单播 IPv4 或组播组'});
 if(flows.length>8)problems.push({path:'aes67.flows',message:'AES67 最多支持 8 条流'});
 if(!flows.length)problems.push({path:aes?.flows==null?'aes67.groupBase':'aes67.flows.0.destIp',message:'AES67 至少需要填写流 1 的目标地址'});
 // ptimeUs drives packetization.
 const samples=aes67SamplesPerPacket(48000,aes?.ptimeUs??1000);
 if(samples===null)problems.push({path:'aes67.ptimeUs',message:'打包时长只支持 1 ms 或 4 ms'});
 if(!aes67Pacings.includes(aes?.pacing??'lowLatency'))problems.push({path:'aes67.pacing',message:'发送节拍只支持「低延迟」或「标准」'});
 if(Object.hasOwn(aes??{},'sapAddress')&&String(aes.sapAddress??'')!==''&&(!multicastIpv4(aes.sapAddress)||!isAes67Destination(aes.sapAddress)))problems.push({path:'aes67.sapAddress',message:'AES67 SAP 组必须是空或有效的组播 IPv4'});
 if(Object.hasOwn(aes??{},'sapIntervalMs')&&!intRange(aes.sapIntervalMs,1000,300000))problems.push({path:'aes67.sapIntervalMs',message:'AES67 SAP 间隔必须在 1000–300000 ms'});
 if(!intRange(aes?.payloadType,96,127))problems.push({path:'aes67.payloadType',message:'AES67 payloadType 必须在 96–127'});
 if(String(aes?.srcInterfaceIp??'')!==''&&!unicastIpv4(aes?.srcInterfaceIp))problems.push({path:'aes67.srcInterfaceIp',message:'AES67 源网卡 IP 必须留空或为有效的单播 IPv4'});
 // Optional device name: empty/blank means "omit" (runtime derives
 // NSP-<COMPUTERNAME>); otherwise printable ASCII with spaces, <=63 trimmed.
 if(Object.hasOwn(aes,'name')&&aes.name!==undefined){
  if(typeof aes.name!=='string')problems.push({path:'aes67.name',message:'AES67 设备名无效'});
  else if(aes.name.trim().length>63)problems.push({path:'aes67.name',message:'AES67 设备名最长 63 个字符'});
  else if(!/^[\x20-\x7E]*$/.test(aes.name))problems.push({path:'aes67.name',message:'AES67 设备名只能包含可打印 ASCII 字符（含空格）'});
 }
 if(!intRange(aes?.ptpDomain,0,127))problems.push({path:'aes67.ptpDomain',message:'AES67 PTP domain 必须在 0–127'});
 if(aes?.ptp!=null){
  const ptp=aes.ptp;
  if(typeof ptp!=='object'||Array.isArray(ptp))problems.push({path:'aes67.ptp',message:'AES67 PTP 配置无效'});
  else{
   if(Object.hasOwn(ptp,'domain')&&!intRange(ptp.domain,0,127))problems.push({path:'aes67.ptp.domain',message:'AES67 PTP domain 必须在 0–127'});
   if(Object.hasOwn(ptp,'lockTimeoutMs')&&!intRange(ptp.lockTimeoutMs,100,120000))problems.push({path:'aes67.ptp.lockTimeoutMs',message:'AES67 PTP 锁定超时必须在 100–120000 ms'});
  }
 }
 // Multi-flow rows are validated like the backend does: contiguous channel
 // coverage of the layout, per-flow destination/port ranges and no duplicate
 // (address,port) pair. A multicast destination requires srcInterfaceIp.
 if(flows.length&&Number.isInteger(channels)&&flows.reduce((total,flow)=>total+Number(flow?.channels??0),0)!==channels)problems.push({path:'aes67.flows',message:'AES67 多流声道总数必须等于布局声道数'});
 let offset=0;
 if(aes?.basePort!=null&&(!intRange(aes.basePort,1024,65534)||aes.basePort%2!==0))
  problems.push({path:'aes67.basePort',message:'AES67 基准端口必须是 1024–65534 的偶数'});
 const seen=new Set();
 const seenGroups=new Set();
 flows.forEach((flow,index)=>{
  if(!isAes67Destination(flow?.destIp))problems.push({path:aes.flows==null?'aes67.groupBase':'aes67.flows.'+index+'.destIp',message:'流 '+(index+1)+' 目标 IP 必须是有效的单播 IPv4 或组播组'});
  // Mirror aes67_config.zig: RTP ports are 1024-65534 even.
  if(!intRange(flow?.port,1024,65534)||Number(flow?.port)%2!==0)problems.push({path:'aes67.flows.'+index+'.port',message:'流 '+(index+1)+' 端口必须是 1024–65534 的偶数'});
  if(!intRange(flow?.channels,1,aes67MaxChannelsPerFlow(aes)))problems.push({path:'aes67.flows.'+index+'.channels',message:'流 '+(index+1)+' 声道必须在 1–'+aes67MaxChannelsPerFlow(aes)});
  if(flow?.channelOffset!==offset)problems.push({path:'aes67.flows.'+index+'.channelOffset',message:'声道不能在流之间留空或重复'});
  offset+=Number(flow?.channels??0);
  const address=parseIpv4(flow?.destIp)?.join('.');
  if(!intRange(flow?.payloadType,96,127))problems.push({path:'aes67.flows.'+index+'.payloadType',message:'AES67 payloadType 必须在 96–127'});
  if(multicastIpv4(address)){
   if(seenGroups.has(address))problems.push({path:'aes67.flows.'+index+'.destIp',message:'每条 AES67 组播流必须使用不同的目标组'});
   seenGroups.add(address);
  }
  const key=address+':'+Number(flow?.port??0);
  if(seen.has(key))problems.push({path:'aes67.flows.'+index+'.port',message:'流 '+(index+1)+' 与前面的流地址端口重复'});
  seen.add(key);
 });
 // Multicast egress is resolved per flow: a flow-level override or the
 // session-level value satisfies it; the sender fails closed otherwise.
 const sessionSource=aes?.srcInterfaceIp??'';
 flows.forEach((flow,index)=>{
  const flowSource=flow?.srcInterfaceIp??'';
  if(flowSource!==''&&!unicastIpv4(flowSource))problems.push({path:'aes67.flows.'+index+'.srcInterfaceIp',message:'AES67 源网卡 IP 必须留空或为有效的单播 IPv4'});
  if(multicastIpv4(flow?.destIp)&&flowSource===''&&sessionSource==='')problems.push({path:'aes67.srcInterfaceIp',message:'组播目标必须填写源网卡绑定 IP'});
 });
 return problems;
}
