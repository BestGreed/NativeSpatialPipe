// DOM contract fixture only: does not drive a browser or operate the desktop.
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {validateAes67,problemText} from './configuration-model.js';
class Element {
 constructor(tag='div'){this.tag=tag;this.children=[];this.dataset={};this.listeners={};this.value='';this.checked=false;this.hidden=false;this.attrs={};}
 set value(value){this._value=String(value);}
 get value(){return this._value;}
 append(...children){for(const child of children){child.parentElement=this;this.children.push(child);}}
 replaceChildren(...children){this.children=[];this.append(...children);}
 setAttribute(key,value){this.attrs[key]=value;}
 addEventListener(key,fn){const previous=this.listeners[key];this.listeners[key]=previous?(...args)=>{previous(...args);return fn(...args);}:fn;}
 querySelectorAll(selector){const result=[];for(const child of this.children){if(selector==='[data-path]'?child.dataset.path:child.tag===selector)result.push(child);result.push(...child.querySelectorAll(selector));}return result;}
 querySelector(selector){return this.querySelectorAll(selector)[0]??null;}
}
const elements=new Map();
const element=id=>{if(!elements.has(id))elements.set(id,new Element());return elements.get(id);};
const prior={document:globalThis.document,window:globalThis.window,fetch:globalThis.fetch,setTimeout:globalThis.setTimeout,confirm:globalThis.confirm};
globalThis.document={getElementById:element,createElement:tag=>new Element(tag),hidden:false};
// Mirror the real form hierarchy used by configuration.js.
element('configForm').append(element('fields'));
globalThis.window={addEventListener(){}};globalThis.confirm=()=>true;globalThis.setTimeout=()=>0;
let saves=0;
let playback={renderer:'roar',bridgeDll:'D:/bridge.dll',asioDll:'D:/asio.dll',rendererDll:'D:/lira.dll',driver:'asio:{fixture}',master:1};
const formDefaults={pcmCapture:{captureDll:'D:/capture.dll',ingressDll:'D:/ingress.dll',inputEndpointId:'{0.0.0.00000000}.{aae198db-ab16-4130-aa7d-095c64105833}'},
 wasapiUpmix:{dllPath:'D:/joint.dll',modelPath:'D:/vocals.onnx',freeSurroundDll:'D:/fs.dll',cpuFallbackDll:'D:/cpu.dll'}};
globalThis.fetch=async(url,options={})=>{
 let body;
 if(url.endsWith('/bootstrap'))body={token:'fixture'};
 else if(url.endsWith('/drivers'))body={drivers:[{name:'Fixture driver',driver:'asio:{fixture}'}]};
 else if(url.endsWith('/status'))body={fsa:{known:true,stale:false,message:'fixture',endpoint:'fixture'},backend:null};
 else if(url.endsWith('/config/playback')){if(options.method==='PUT'){const request=JSON.parse(options.body);assert.equal(request.revision,'fixture-revision');
  // Model feedback only. Native parity is covered by scheduler tests.
  const problems=validateAes67(request.config);
  if(problems.length){return {ok:false,status:400,json:async()=>({error:'配置校验未通过：\n'+problemText(problems)})};}
  saves++;playback=request.config;}body={id:'playback',exists:true,path:'D:/fixture.json',revision:'fixture-revision',config:structuredClone(playback),formDefaults};}
 else if(url.endsWith('/config/backend'))body={id:'backend',exists:true,path:'D:/backend.json',revision:'fixture-revision',config:{version:1,spatialFormat:'WindowsSonic',fullTiming:false}};
 else throw Error('Unexpected API '+url);
 return {ok:true,json:async()=>body};
};
try{
 // The stylesheet is a first-class contract too: a tool-truncated line breaks
 // CSS nesting and silently drops every rule after it.
 const css=readFileSync(new URL('./configuration.css',import.meta.url),'utf8');
 assert.ok(!css.includes('line truncated'),'configuration.css carries no truncation marker');
 assert.equal((css.match(/{/g)||[]).length,(css.match(/}/g)||[]).length,'configuration.css braces balance');
 assert.match(css,/\.config-advanced \.aes67-flows/,'advanced flow rows span the whole panel');
 await import(new URL('./configuration.js',import.meta.url).href+'?fixture='+Date.now());
 const input=path=>element('fields').querySelectorAll('[data-path]').find(item=>item.dataset.path===path);
 assert.ok(input('outputProcessing.bypass'));
 assert.equal(input('pcmCapture.captureDll').value,formDefaults.pcmCapture.captureDll);
 assert.equal(input('pcmCapture.captureDll').disabled,true);
 assert.equal(input('wasapiUpmix.enabled').disabled,true);
 assert.equal(input('recording.pcm').checked,false);assert.equal(input('recording.telemetrySnapshots').checked,false);
 input('recording.pcm').checked=true;
 assert.equal(element('asioDrivers').children.length,1);
 const preview=()=>element('fields').querySelectorAll('p').find(item=>item.dataset.routePreview==='true');
 assert.equal(input('routing.physicalChannels.0').value,'1');
 assert.ok(preview().textContent.startsWith('声道排列：L → R → C → LFE'));
 input('master').value='0.75';await element('configForm').listeners.submit({preventDefault(){}});
 assert.equal(saves,1);assert.equal(playback.master,.75);
 assert.equal(playback.pcmCapture,undefined);
 assert.equal(playback.wasapiUpmix,undefined);
 assert.equal(playback.recording.pcm,true);assert.equal(playback.recording.telemetrySnapshots,false);
 assert.equal(playback.outputProcessing.trim.length,12);
 assert.equal(playback.routing.physicalChannels[0],0);
 input('channelOrder').value='dvs-speakers';input('channelOrder').listeners.change();
 assert.ok(preview().textContent.startsWith('声道排列：L → C → R → Rs → Ls → Rrs → Lrs → LFE → Ltr → Ltf → Rtf → Rtr'));
 assert.ok(preview().textContent.includes('C → 第 2 路'));
 input('routing.physicalChannels.1').value='5';input('routing.physicalChannels.1').listeners.input();
 assert.ok(preview().textContent.includes('C → 第 5 路'));
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.equal(playback.channelOrder,'dvs-speakers');assert.equal(playback.routing.physicalChannels[1],4);
 assert.equal(playback.outputProcessing.trim[2],1);
 input('renderer').value='lira';input('renderer').listeners.change();
 assert.equal(input('positionMapping.reference'),undefined);
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.equal(playback.renderer,'lira');assert.equal(playback.mode,null);assert.equal(playback.positionMapping,undefined);
 input('channelOrder').value='custom';input('channelOrder').listeners.change();
 assert.ok(input('routing.sourceChannelIndices.11'));
 input('routing.sourceChannelIndices.0').value='2';input('routing.sourceChannelIndices.0').listeners.change();
 assert.ok(preview().textContent.startsWith('声道排列：C →'));
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.equal(playback.routing.sourceChannelIndices.length,12);
 assert.equal(playback.routing.sourceChannelIndices[0],2);
 element('rawConfig').value='{broken';element('rawConfig').listeners.input();
 const before=saves;await element('configForm').listeners.submit({preventDefault(){}});assert.equal(saves,before);
 element('rawConfig').value=JSON.stringify({...playback,master:.5});element('fromJson').onclick();
 await element('configForm').listeners.submit({preventDefault(){}});assert.equal(playback.master,.5);
 for(const [layout,count] of [['5.1.2',8],['5.1.4',10],['7.1.2',10],['7.1.4',12],['7.1.6',14],['9.1.4',14],['9.1.6',16]]){
  input('outputLayout').value=layout;input('outputLayout').listeners.change();
  assert.ok(input(`outputProcessing.trim.${count-1}`));
  assert.equal(input(`outputProcessing.trim.${count}`),undefined);
  assert.ok(input(`routing.physicalChannels.${count-1}`));
  await element('configForm').listeners.submit({preventDefault(){}});
  assert.equal(playback.outputLayout,layout);
  assert.equal(playback.outputProcessing.trim.length,count);
 }
 input('renderer').value='roar';input('renderer').listeners.change();
 assert.ok(input('roarCustomLayout.measurementFile'));
 assert.ok(input('outputLayout').children.some(o=>o.value==='roar-custom-6dof'&&o.disabled));
 const asioBefore=structuredClone(playback);
 input('outputBackend').value='aoip';input('outputBackend').listeners.change();
 assert.equal(input('sourcePolicy').value,'active');
 assert.equal(input('driver'),undefined);assert.equal(input('routing.physicalChannels.0'),undefined);
 assert.equal(input('sampleRate'),undefined,'native AoIP runs at the fixed 48 kHz rate');
 assert.equal(input('aoip.txLatencyUs').value,'4000');assert.equal(input('aoip.framesPerPacket').value,'32');
 input('aoip.interfaceIp').value='192.168.50.1';input('aoip.masterIp').value='192.168.50.2';input('aoip.mac').value='f0d7afd04b1d';
 input('aoip.txLatencyUs').value='1200';input('aoip.framesPerPacket').value='0';input('sourcePolicy').value='active';
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.equal(playback.outputBackend,'aoip');assert.equal(playback.aoip.txLatencyUs,1200);assert.equal(playback.aoip.framesPerPacket,0);
 assert.equal(playback.driver,asioBefore.driver);assert.equal(JSON.stringify(playback.routing),JSON.stringify(asioBefore.routing));
 input('outputBackend').value='asio';input('outputBackend').listeners.change();
 assert.equal(input('aoip.interfaceIp'),undefined);assert.equal(input('driver').value,asioBefore.driver);
 assert.ok(input('sampleRate'),'ASIO keeps the device-dependent sample-rate field');
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.equal(playback.outputBackend,'asio');assert.equal(playback.aoip.txLatencyUs,1200);assert.equal(playback.sourcePolicy,'fixed');
 input('sourcePolicy').value='unified';input('sourcePolicy').listeners.change();
 assert.equal(input('sourceStream'),undefined);
 assert.equal(input('unifiedSlotProfile').value,'standard');
 input('unifiedSlotProfile').value='dtsxHtCompact';
 assert.equal(input('unifiedPrimaryPolicy').value,'legacy');
 input('unifiedPrimaryPolicy').value='objectCount';
 input('outputBackend').value='aoip';input('outputBackend').listeners.change();
 assert.equal(input('sourcePolicy').value,'active','the saved AoIP choice is independent of ASIO');
 input('sourcePolicy').value='unified';input('sourcePolicy').listeners.change();
 input('unifiedSlotProfile').value='dtsxHtCompact';
 input('unifiedPrimaryPolicy').value='objectCount';
 assert.equal(input('sourceStream'),undefined);
 input('outputLayout').value='7.1.4';input('outputLayout').listeners.change();
 input('pcmCapture.enabled').checked=true;input('pcmCapture.enabled').listeners.change();
 assert.equal(input('pcmCapture.inputEndpointId').value,'');
 assert.equal(input('pcmCapture.inputEndpointId').disabled,true);
 input('pcmCapture.captureDll').value='D:/custom-capture.dll';
 input('wasapiUpmix.enabled').checked=true;input('wasapiUpmix.enabled').listeners.change();
 assert.equal(input('wasapiUpmix.modelPath').value,formDefaults.wasapiUpmix.modelPath);
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.equal(playback.outputBackend,'aoip');assert.equal(playback.sourcePolicy,'unified');assert.equal(playback.sourceStream,0);
 assert.equal(playback.unifiedSlotProfile,'dtsxHtCompact');
 assert.equal(playback.unifiedPrimaryPolicy,'objectCount');
 assert.equal(playback.pcmCapture.inputEndpointId,undefined);
 assert.equal(playback.pcmCapture.captureDll,'D:/custom-capture.dll');
 assert.equal(playback.pcmCapture.ingressDll,formDefaults.pcmCapture.ingressDll);
 assert.equal(playback.wasapiUpmix.modelPath,formDefaults.wasapiUpmix.modelPath);
 input('outputBackend').value='wasapi';input('outputBackend').listeners.change();
 assert.equal(input('driver'),undefined);assert.equal(input('asioDll'),undefined);
 assert.equal(input('outputLayout').value,'7.1.4');
 assert.ok(input('wasapi.endpointId'));assert.ok(input('wasapi.dllPath'));
 assert.equal(input('sampleRate'),undefined,'WASAPI runs at the fixed 48 kHz rate');
 input('wasapi.endpointId').value='{0.0.0.00000000}.{77b2c5f3-cf42-4d93-8770-8528e102135e}';
 input('wasapi.dllPath').value='D:/NSP.WasapiOutput.dll';
 input('lsac.filterFile').value='D:/filters/notebook.nbf';
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.equal(playback.outputBackend,'wasapi');assert.equal(playback.sourcePolicy,'unified');
 assert.equal(playback.outputProcessing.trim.length,2);assert.equal(playback.sampleRate,48000);
 element('rawConfig').value=JSON.stringify({...playback,outputLayout:'2.0',lsac:null,notebookFilterFile:'D:/filters/notebook.nbf'});
 element('rawConfig').listeners.input();await element('fromJson').onclick();
 assert.ok(input('lsac.virtualBass.enabled'));assert.equal(input('lsac.virtualBass.amount').value,'0.18');
 input('lsac.virtualBass.enabled').checked=true;input('lsac.virtualBass.amount').value='0.2';
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.equal(playback.lsac.virtualBass.enabled,true);assert.equal(playback.lsac.virtualBass.amount,0.2);assert.equal(playback.lsac.virtualBass.highpassHz,130);
 // ---- AES67 output backend panel ----
 assert.equal(input('outputBackend').children.some(o=>o.value==='aes67'),true);
 input('outputBackend').value='aes67';input('outputBackend').listeners.change();
 assert.ok(input('aes67.flows.0.destIp'));assert.ok(input('aes67.flows.0.port'));assert.equal(input('aes67.framesPerPacket'),undefined,'the legacy frames key is not a form field');
  // Protocol-fixed AES67 parameters are not exposed: 48 kHz, L24, TTL 32,
  // automatic SSRC, software timestamping and the module-derived PTP GMID.
  assert.equal(input('sampleRate'),undefined,'AES67 runs at the fixed 48 kHz rate');
  assert.equal(input('aes67.ttl'),undefined,'multicast TTL is fixed and hidden');
  assert.equal(input('aes67.ssrc'),undefined,'the base SSRC is not configurable');
  assert.equal(input('aes67.ptp.timestamping'),undefined,'timestamping is fixed to software and hidden');
  assert.equal(input('aes67.ptpGmid'),undefined,'the PTP GMID field does not exist');
  // The read-only note states the protocol-fixed values; the editable fixed
  // parameters (GMID, timestamping mode, per-flow TTL/SSRC) stay hidden.
  const fixedNote=element('fields').querySelectorAll('p').find(item=>item.className==='aes67-fixed-note');
  assert.ok(fixedNote,'the AES67 panel states the protocol-fixed values');
  assert.match(fixedNote.textContent,/48 kHz/);assert.match(fixedNote.textContent,/L24/);
  assert.match(fixedNote.textContent,/TTL 32/);assert.match(fixedNote.textContent,/SSRC 自动生成/);
  assert.match(fixedNote.textContent,/软件时间戳/);
  const helperNote=element('fields').querySelectorAll('p').find(item=>item.className==='aes67-flow-note');
  assert.ok(!/采样率/.test(helperNote.textContent),'the helper no longer points at a sample-rate control');
  assert.match(helperNote.textContent,/自动分配/);
  const packNote=element('fields').querySelectorAll('p').find(item=>item.className==='aes67-flow-note'&&/打包规则/.test(item.textContent));
  assert.ok(packNote,'the panel explains the packing rule');assert.match(packNote.textContent,/条流/);
  // Basic fields stay visible; protocol parameters and clock tuning fold away.
  const insideDetails=node=>{let item=node;while(item){if(item.tag==='details')return true;item=item.parentElement;}return false;};
  assert.equal(element('fields').querySelectorAll('details').length,1,'AES67 builds exactly one advanced-settings disclosure');
  assert.match(element('fields').querySelectorAll('summary')[0].textContent,/高级设置/,'the disclosure is labelled as advanced settings');
  assert.equal(insideDetails(input('aes67.name')),false,'device name is a basic field');
  assert.equal(insideDetails(input('aes67.srcInterfaceIp')),false,'source interface is a basic field');
  assert.equal(insideDetails(input('aes67.ptp.domain')),true,'PTP domain lives under advanced settings');
  assert.equal(insideDetails(input('aes67.ptimeUs')),true,'packet time lives under advanced settings');
  assert.equal(insideDetails(input('aes67.payloadType')),true,'payload type lives under advanced settings');
  assert.equal(insideDetails(input('aes67.flows.0.destIp')),false,'the start group is a basic field');
  assert.equal(insideDetails(input('aes67.flows.0.port')),false,'the flow-1 port is a basic field');
 assert.equal(input('aes67.ptimeUs').value,'1000');
 assert.deepEqual(input('aes67.ptimeUs').children.map(option=>option.value),['1000','4000'],'only 1 ms and 4 ms are offered');
 assert.equal(input('aes67.flowMode'),undefined,'flow packing mode was removed');assert.equal(input('aes67.portPolicy'),undefined,'port policy was removed');
 assert.equal(input('aes67.payloadType').value,'96');
 assert.equal(input('sourcePolicy').value,'unified');
 assert.ok(!input('sourcePolicy').children.some(option=>option.value==='active'));
 assert.equal(input('aes67.ptp.domain').value,'0');
 assert.equal(input('aes67.ptp.lockTimeoutMs').value,'10000');
 const blocked=saves;await element('configForm').listeners.submit({preventDefault(){}});
 assert.equal(saves,blocked,'invalid empty AES67 destination must not be saved');
 assert.match(element('result').textContent,/(校验未通过|validation failed)/i);
 input('aes67.flows.0.destIp').value='192.0.2.222';
 // Automatic unicast continuations stay blank and display the estimated port.
 input('sourcePolicy').value='fixed';input('sourcePolicy').listeners.change();
 assert.ok(input('sourceStream'));
 assert.equal(input('unifiedSlotProfile'),undefined);
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.equal(saves,blocked+1);
 assert.equal(playback.outputBackend,'aes67');
 assert.equal(playback.sourcePolicy,'fixed');
 assert.equal(playback.aes67.ptp.lockTimeoutMs,10000);
 assert.equal(playback.aes67.ptp.timestamping,undefined,'timestamping is not saved');
 await element('configForm').listeners.submit({preventDefault(){}});
 await element('configForm').listeners.submit({preventDefault(){}});
 await element('reload').onclick();
 assert.equal(input('sourcePolicy').value,'fixed');
 assert.ok(input('sourceStream'));
 assert.equal(playback.aes67.destIp,undefined,'E16: no top-level mirror in saved files');
 assert.equal(playback.aes67.port,undefined);
 assert.equal(playback.aes67.ssrc,undefined,'no base SSRC in the saved payload');
 assert.equal(playback.sampleRate,48000);
 assert.equal(playback.aes67.flows.length,2,'a 12ch save persists the universal 8+4 packing');
 assert.equal(playback.aes67.flows[1].destIp,'');
 assert.equal(playback.aes67.flows[1].port,undefined);
 assert.equal(playback.aes67.flows[1].channels,4);
 assert.equal(playback.aes67.flows[1].ssrc,undefined,'per-flow SSRC is not persisted');
 // Destinations are always shown per flow: every layout binds the explicit
 // aes67.flows rows (E16 flows-only).
 assert.ok(element('fields').querySelectorAll('th').some(item=>item.textContent==='流 1'),'every layout renders the flow-1 row');
 const flowHeaders=element('fields').querySelectorAll('th').map(item=>item.textContent);
 assert.ok(!flowHeaders.includes('SSRC'),'per-flow SSRC column was removed');
 assert.ok(!flowHeaders.includes('TTL'),'per-flow TTL column was removed');
  assert.match(element('fields').querySelectorAll('p').find(item=>item.className==='aes67-flow-note'&&/2 条流/.test(item.textContent)).textContent,/2 条流/,'a 12ch layout announces the universal 2-flow packing');
 // A new layout changes row widths but retains automatic destinations.
 input('outputLayout').value='9.1.6';input('outputLayout').listeners.change();
 assert.ok(input('aes67.flows.0.destIp'));assert.ok(input('aes67.flows.1.destIp'));
 assert.equal(input('aes67.flows.0.destIp').value,'192.0.2.222');
 assert.equal(input('aes67.flows.0.port').value,'');
 assert.equal(input('aes67.flows.1.destIp').value,'');
 assert.equal(input('aes67.flows.1.destIp').placeholder,'192.0.2.222');
 assert.equal(input('aes67.flows.1.port').value,'');
 assert.equal(input('aes67.flows.1.port').placeholder,'5006');
 const readonlyCells=element('fields').querySelectorAll('span').filter(item=>item.className==='aes67-flow-readonly').map(item=>item.textContent);
 assert.equal(readonlyCells[0],'192.0.2.222','flow 1 shows its current destination in the per-flow editor');
 assert.equal(readonlyCells[1],'5004','flow 1 shows its current port');
 assert.equal(input('aes67.flows.0.ssrc'),undefined,'the per-flow SSRC input was removed');
 assert.equal(input('aes67.flows.0.ttl'),undefined,'the per-flow TTL input was removed');
 const flowNote=()=>element('fields').querySelectorAll('p').find(item=>item.className==='aes67-flow-note');
 assert.ok(element('fields').querySelectorAll('p').some(item=>item.className==='aes67-flow-note'&&/自动分配/.test(item.textContent)),'multi-flow note explains the auto allocation rule');
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.equal(playback.aes67.flows.length,2);
 assert.equal(playback.aes67.flows[1].port,undefined);
 assert.equal(playback.aes67.channelMap,undefined);
 // A per-flow destination override beats the auto rule and is saved verbatim.
 input('aes67.flows.1.destIp').value='192.0.2.223';
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.equal(playback.aes67.flows[1].destIp,'192.0.2.223');
 assert.equal(playback.aes67.flows[0].destIp,'192.0.2.222');
 assert.equal(playback.aes67.flows[1].ssrc,undefined,'no per-flow SSRC is saved');
 // Multicast auto allocation increments the group and defaults blank ports to 5004.
 input('aes67.flows.0.destIp').value='239.1.0.1';input('aes67.flows.0.port').value='5004';
 input('aes67.srcInterfaceIp').value='192.0.2.63';
 element('fields').querySelectorAll('button').find(item=>item.textContent==='将后续流的地址和端口恢复自动').listeners.click();
 assert.equal(input('aes67.flows.0.destIp').value,'239.1.0.1');
 assert.equal(input('aes67.flows.0.port').value,'5004');
 assert.equal(input('aes67.flows.1.destIp').value,'');
 assert.equal(input('aes67.flows.1.destIp').placeholder,'239.1.0.2');
 assert.equal(input('aes67.flows.1.port').value,'');
 assert.equal(input('aes67.flows.1.port').placeholder,'5004');
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.equal(playback.aes67.flows[1].destIp,'');
 assert.equal(playback.aes67.flows[1].port,undefined);
 assert.equal(playback.aes67.destIp,undefined,'E16: saved files carry flows only');
 assert.equal(playback.aes67.port,undefined);
 assert.equal(playback.aes67.ttl,undefined,'no multicast TTL in the saved payload');
 // Leaving the 16ch layout reshapes the stale split down to its base row
 // while the channel map that no longer fits is dropped.
 input('outputLayout').value='5.1.2';input('outputLayout').listeners.change();
 assert.equal(input('aes67.flows.0.destIp').value,'239.1.0.1','the base row carries over');
 assert.equal(input('aes67.flows.1.destIp'),undefined);
 assert.match(element('fields').querySelectorAll('p').find(item=>item.className==='aes67-flow-note'&&/条流/.test(item.textContent)).textContent,/1 条流/,'a <=8ch layout announces one flow');
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.equal(playback.aes67.flows.length,1);assert.equal(playback.aes67.channelMap,undefined);
 assert.equal(playback.aes67.flows[0].destIp,'239.1.0.1','multicast base destination survives the layout change');
 assert.equal(playback.aes67.flows[0].channels,8);
 // Universal packing on other layouts: 8ch stays one flow row, 10ch derives 8+2.
 input('outputLayout').value='5.1.2';input('outputLayout').listeners.change();
 assert.ok(input('aes67.flows.0.destIp'));
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.equal(playback.outputLayout,'5.1.2');assert.equal(playback.aes67.flows.length,1);
 assert.equal(playback.aes67.flows[0].channels,8);
 input('outputLayout').value='5.1.4';input('outputLayout').listeners.change();
 assert.ok(input('aes67.flows.0.destIp'));assert.ok(input('aes67.flows.1.destIp'));
 assert.equal(input('aes67.flows.1.destIp').value,'');
 assert.equal(input('aes67.flows.1.destIp').placeholder,'239.1.0.2');
 assert.equal(input('aes67.flows.1.port').value,'');
 assert.equal(input('aes67.flows.1.port').placeholder,'5004');
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.equal(playback.aes67.flows.length,2);
 assert.equal(playback.aes67.flows[1].channels,2,'the 10ch layout splits 8+2');
 assert.equal(playback.outputLayout,'5.1.4');
 assert.equal(playback.sourcePolicy,'fixed','layout changes preserve AES67 fixed source');
// Advanced protocol controls: the packet time drives per-flow width. At 4 ms
// each L24 flow fits only two channels, so 16ch becomes eight 2-channel flows.
input('outputLayout').value='9.1.6';input('outputLayout').listeners.change();
input('aes67.ptimeUs').value='4000';input('aes67.ptimeUs').listeners.change();
await element('configForm').listeners.submit({preventDefault(){}});
assert.equal(playback.aes67.ptimeUs,4000);
assert.deepEqual(playback.aes67.flows.map(flow=>flow.channels),[2,2,2,2,2,2,2,2],'4 ms packs two L24 channels per flow');
assert.equal(playback.aes67.framesPerPacket,undefined,'the legacy frames key is not saved');
input('aes67.ptimeUs').value='1000';input('aes67.ptimeUs').listeners.change();
await element('configForm').listeners.submit({preventDefault(){}});
assert.deepEqual(playback.aes67.flows.map(flow=>flow.channels),[8,8]);
 const details=element('fields').querySelectorAll('details')[0];
 details.open=false;
 input('aes67.ptp.domain').value='128';
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.equal(details.open,true,'a failed save opens the advanced section');
 assert.equal(input('aes67.ptp.domain').attrs['aria-invalid'],'true');
 input('aes67.ptp.domain').value='0';
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.equal(playback.aes67.ptp.domain,0);
 input('outputBackend').value='asio';input('outputBackend').listeners.change();
 assert.equal(input('aes67.flows.0.destIp'),undefined);
 assert.equal(input('sourcePolicy').value,'fixed');
 assert.ok(!input('sourcePolicy').children.some(option=>option.value==='active'));
 await element('configForm').listeners.submit({preventDefault(){}});
 assert.equal(playback.outputBackend,'asio');
 assert.equal(playback.sourcePolicy,'fixed');
 assert.equal(playback.aes67.flows[0].destIp,'239.1.0.1','AES67 settings survive a switch back to ASIO');
 input('outputBackend').value='aes67';input('outputBackend').listeners.change();
 assert.equal(input('sourcePolicy').value,'fixed');
 assert.ok(input('sourceStream'));
 input('outputBackend').value='wasapi';input('outputBackend').listeners.change();
 assert.equal(input('sourcePolicy').value,'fixed');
 assert.ok(!input('sourcePolicy').children.some(option=>option.value==='active'));
 // Malformed requests also exercise the stub rejection path.
 const rejected=await globalThis.fetch('/api/web/config/playback',{method:'PUT',headers:{'Content-Type':'application/json'},body:JSON.stringify({revision:'fixture-revision',config:{...playback,outputBackend:'aes67',sampleRate:48000,aes67:{flows:[{destIp:'192.0.2.20',port:5006,channels:8,channelOffset:0}]}}})});
 assert.equal(rejected.ok,false,'the fixture rejects an incomplete playback request');
 await element('backendTab').onclick();assert.ok(input('fullTiming'));assert.equal(input('master'),undefined);
 // Control completion order independently from the normal validation stub.
 const save=()=>element('configForm').listeners.submit({preventDefault(){}});
 const edit=(path,value)=>{const item=input(path);item.value=value;item.listeners.input();};
 const choose=(path,value)=>{edit(path,value);input(path).listeners.change();};
 const select=backend=>choose('outputBackend',backend);
 const base={bridgeDll:'D:/bridge.dll',driver:'asio:{fixture}',asioDll:'D:/asio.dll',sampleRate:96000};
 const response=body=>({ok:true,json:async()=>body});
 const file=(config,revision='revision-1',exists=true)=>({config,revision,exists,path:'D:/fixture.json'});
 const pending=[];
 globalThis.fetch=(url,options={})=>new Promise(resolve=>{
  pending.push({url,request:options.body&&JSON.parse(options.body),
   reply:body=>resolve(response(body)),fail:()=>resolve({ok:false,json:async()=>({error:'RevisionConflict'})})});
 });
 const reload=async(config,revision,exists)=>{
  const done=element('playbackTab').onclick();pending.shift().reply(file(config,revision,exists));await done;
 };
 const accept=async(revision)=>{
  const done=save();const entry=pending.shift();assert.ok(entry,element('result').textContent);
  entry.reply(file(entry.request.config,revision));await done;return entry.request;
 };
 await reload({...base,aes67:null},'new',false);
 assert.equal(input('renderer').value,'roar');
 assert.equal(Object.hasOwn((await accept('revision-1')).config,'aes67'),false);
 const master=input('master');
 edit('master','0.75');const firstSave=save();
 await save();assert.equal(pending.length,1);
 const first=pending.shift();assert.equal(first.request.config.master,0.75);
 edit('master','0.55');first.reply(file(first.request.config,'revision-2'));await firstSave;
 assert.equal(input('master'),master);assert.equal(master.value,'0.55');
 assert.equal(element('dirtyState').textContent,'有未保存修改');
 const second=await accept('revision-3');
 assert.equal(second.revision,'revision-2');assert.equal(second.config.master,0.55);
 assert.equal(input('master'),master);
 const rawSave=save();const rawRequest=pending.shift();
 element('rawConfig').value='{"stillEditing":';element('rawConfig').listeners.input();
 rawRequest.reply(file(rawRequest.request.config,'revision-4'));await rawSave;
 assert.equal(element('rawConfig').value,'{"stillEditing":');await save();assert.equal(pending.length,0);
 element('toJson').onclick();
 const oldSave=save();const old=pending.shift();
 const tab=element('backendTab').onclick();
 pending.shift().reply(file({version:1,spatialFormat:'WindowsSonic',fullTiming:false},'backend-1'));await tab;
 const timing=input('fullTiming');timing.checked=true;timing.listeners.input();
 const backendSave=save();const backend=pending.shift();
 old.reply(file(old.request.config,'obsolete'));await oldSave;
 assert.equal(input('fullTiming'),timing);assert.equal(element('save').disabled,true);
 assert.match(element('revisionInfo').textContent,/backend-1/);
 timing.checked=false;timing.listeners.input();
 backend.reply(file(backend.request.config,'backend-2'));await backendSave;
 assert.equal(input('fullTiming').checked,false);assert.equal(element('dirtyState').textContent,'有未保存修改');
 const staleSave=save();const stale=pending.shift();
 await reload({...base,aes67:null});const current=element('result').textContent;
 stale.fail();await staleSave;assert.equal(element('result').textContent,current);
 const sameSave=save();const same=pending.shift();
 await reload({...base,aes67:null},'latest');const sameInput=input('master');
 same.reply(file(same.request.config,'stale'));await sameSave;
 assert.equal(input('master'),sameInput);assert.match(element('revisionInfo').textContent,/latest/);
 const read=element('backendTab').onclick();
 edit('master','0.25');pending.shift().reply(file({version:1},'backend-3'));await read;
 assert.equal(input('master').value,'0.25');assert.equal(element('save').disabled,false);
 assert.equal((await accept('after-read')).config.aes67,null);
 const inactive={aes67:{name:'Studio',flows:[{port:6012,srcInterfaceIp:'192.0.2.42',payloadType:102,channels:8,channelOffset:0}]},
  aoip:{name:'draft',futureOption:true},wasapi:{periodFrames:'oops'}};
 await reload({...base,...inactive});
 edit('master','0.4');
 const unchanged=(await accept('opaque')).config;
 for(const [key,value] of Object.entries(inactive))assert.deepEqual(unchanged[key],value);
 await reload({...base,outputLayout:'9.1.6',renderer:'lira'});
 choose('channelOrder','custom');edit('routing.physicalChannels.15','20');
 edit('outputProcessing.trim.15','0.35');edit('outputProcessing.delayFrames.15','20');
 select('aoip');edit('aoip.name','unfinished');edit('aoip.txLatencyUs','');
 select('wasapi');edit('wasapi.endpointId','draft endpoint');edit('master','0.65');
 select('aes67');edit('aes67.name','draft session');edit('aes67.flows.0.port','6012');
 select('asio');
 assert.equal(input('sampleRate').value,'96000');
 assert.equal(input('renderer').value,'lira');assert.equal(input('outputLayout').value,'9.1.6');
 assert.equal(input('routing.physicalChannels.15').value,'20');
 assert.equal(input('outputProcessing.trim.15').value,'0.35');assert.equal(input('outputProcessing.delayFrames.15').value,'20');
 const roundTrip=(await accept('round-trip')).config;
 assert.equal(roundTrip.master,0.65);assert.equal(roundTrip.sampleRate,96000);
 for(const key of ['aoip','wasapi','aes67','lsac'])assert.equal(Object.hasOwn(roundTrip,key),false,key);
 assert.equal(element('dirtyState').textContent,'其他输出仍有未保存修改');
 select('aoip');assert.equal(input('aoip.name').value,'unfinished');assert.equal(input('aoip.txLatencyUs').value,'');
 select('wasapi');assert.equal(input('wasapi.endpointId').value,'draft endpoint');
 select('aes67');assert.equal(input('aes67.name').value,'draft session');assert.equal(input('aes67.flows.0.port').value,'6012');
 const legacy={...base,outputBackend:'aes67',sampleRate:48000,aes67:{groupBase:'239.1.0.1',srcInterfaceIp:'192.0.2.42'}};
 await reload(legacy);
 assert.ok(element('fields').querySelectorAll('td').some(cell=>cell.textContent==='6 ch · 偏移 6'));
 const automatic=(await accept('automatic')).config;
 assert.equal(automatic.aes67.groupBase,'239.1.0.1');assert.equal(automatic.aes67.flows,undefined);
 const rows=[{destIp:'239.1.0.1',port:6000,channels:8,channelOffset:0},
  {destIp:'239.1.0.2',port:0,payloadType:105,srcInterfaceIp:'192.0.2.55',channels:4,channelOffset:8}];
 await reload({...legacy,aes67:{srcInterfaceIp:'192.0.2.42',flows:rows}});
 const advanced=element('fields').querySelector('details');advanced.open=true;
 const rowInput=input('aes67.flows.1.port');
 const explicit=(await accept('explicit')).config;
 assert.equal(advanced.open,true);assert.equal(input('aes67.flows.1.port'),rowInput);
 assert.deepEqual(explicit.aes67.flows,rows);
 assert.equal(rowInput.parentElement.querySelector('small').textContent,'→ 5004');
 edit('aes67.basePort','6010');assert.equal(rowInput.parentElement.querySelector('small').textContent,'→ 6010');
 edit('aes67.basePort','');
 const reset=element('fields').querySelector('button');
 globalThis.confirm=()=>false;reset.listeners.click();
 assert.equal(rowInput.value,'0');globalThis.confirm=()=>true;reset.listeners.click();
 assert.equal(rowInput.value,'');assert.equal(rowInput.placeholder,'5004');
 edit('aes67.flows.0.destIp','192.0.2.12');assert.equal(rowInput.placeholder,'6002');
 edit('aes67.srcInterfaceIp','192.0.2.10');
 const retained=(await accept('reset')).config.aes67;
 assert.equal(retained.flows[0].srcInterfaceIp,undefined);
 assert.equal(retained.flows[1].srcInterfaceIp,'192.0.2.55');
 assert.equal(retained.flows[1].payloadType,105);assert.equal(retained.flows[1].port,undefined);
 // Full JSON represents one file. Keep unrelated in-memory drafts.
 const raw=element('rawConfig');
 const applyRaw=text=>{raw.value=text;raw.listeners.input();element('fromJson').onclick();};
 await reload({...base,aes67:{name:'Studio',flows:[{destIp:'',port:6000}]}});
 edit('driver','asio:{draft}');select('aes67');edit('aes67.name','pending');select('aoip');
 element('toJson').onclick();
 let conflicts=[];
 globalThis.confirm=message=>{conflicts.push(message);return false;};
 element('fromJson').onclick();
 const synced=JSON.parse(raw.value);
 applyRaw(JSON.stringify({...synced,master:0.62,aes67:{flows:[{port:6000,destIp:''}],name:'Studio'}}));
 assert.deepEqual(conflicts,[]);
 assert.equal(input('master').value,'0.62');
 select('asio');assert.equal(input('driver').value,'asio:{draft}');
 select('aoip');element('toJson').onclick();
 const conflict=JSON.stringify({...JSON.parse(raw.value),driver:'asio:{replacement}'});
 applyRaw(conflict);
 assert.equal(conflicts.length,1);assert.match(conflicts[0],/ASIO/i);assert.doesNotMatch(conflicts[0],/AES67/i);
 assert.equal(raw.value,conflict);assert.equal(input('outputBackend').value,'aoip');
 await save();assert.equal(pending.length,0);
 select('asio');assert.equal(input('driver').value,'asio:{draft}');select('aoip');
 globalThis.confirm=()=>true;element('fromJson').onclick();
 select('asio');assert.equal(input('driver').value,'asio:{replacement}');
 select('aes67');assert.equal(input('aes67.name').value,'pending');
 select('aoip');element('toJson').onclick();
 const switched=JSON.stringify({...JSON.parse(raw.value),outputBackend:'aes67'});
 globalThis.confirm=message=>{conflicts.push(message);return false;};
 applyRaw(switched);assert.equal(input('outputBackend').value,'aoip');assert.match(conflicts.at(-1),/AES67/i);
 globalThis.confirm=()=>true;
 const bad='{"driver":"x","\\u0064river":"y"}';
 const loadBad=element('reload').onclick();
 pending.shift().reply({...file(null,'repair'),raw:bad,validationError:'DuplicateField'});await loadBad;
 assert.equal(raw.value,bad);assert.equal(element('save').disabled,true);
 element('fromJson').onclick();await save();assert.equal(pending.length,0);assert.equal(raw.value,bad);
 applyRaw(JSON.stringify(base));assert.equal((await accept('fixed')).revision,'repair');
 applyRaw(bad);assert.equal(input('driver').value,base.driver);await save();assert.equal(pending.length,0);
 globalThis.confirm=()=>false;element('toJson').onclick();assert.equal(raw.value,bad);
 globalThis.confirm=()=>true;
 await reload(base);element('toJson').onclick();
 applyRaw(JSON.stringify({...JSON.parse(raw.value),driver:'asio:{raw-edit}'}));
 select('aoip');
 assert.equal((await accept('preserve-private')).config.driver,base.driver);
 assert.equal(element('dirtyState').textContent,'其他输出仍有未保存修改');
 select('asio');assert.equal(input('driver').value,'asio:{raw-edit}');
 assert.equal((await accept('finish-private')).config.driver,'asio:{raw-edit}');
 assert.equal(element('dirtyState').textContent,'已保存，未自动应用');
 const lossy='{"driver":"asio:{fixture}","aes67":{"future":9007199254740993}}';
 const getLossy=element('reload').onclick();
 pending.shift().reply({...file(JSON.parse(lossy),'precise'),raw:lossy});await getLossy;
 assert.equal(element('save').disabled,true);assert.equal(raw.value,lossy);
 assert.match(element('result').textContent,/precision|无损/);assert.match(element('revisionInfo').textContent,/precise/);
 applyRaw('{"sourceStream":1.00000000000000001}');await save();assert.equal(pending.length,0);
 applyRaw(JSON.stringify(base));assert.equal((await accept('repaired')).revision,'precise');
 edit('sourceStream','1.00000000000000001');await save();assert.equal(pending.length,0);
 const ordinary='{"master":0.1,"sampleRate":48000.0,"sourceStream":1e0}';
 const getOrdinary=element('reload').onclick();
 pending.shift().reply({...file(JSON.parse(ordinary)),raw:ordinary});await getOrdinary;
 assert.equal(raw.value,JSON.stringify(JSON.parse(ordinary),null,2));assert.equal(element('save').disabled,false);
 const putLossy=save();pending.shift().reply({...file(JSON.parse(lossy),'post-save'),raw:lossy});await putLossy;
 assert.equal(element('save').disabled,true);assert.equal(raw.value,lossy);
 assert.match(element('revisionInfo').textContent,/post-save/);
 const disabledBlocks={lsac:{enabled:false,limiter:'draft',virtualBass:42},
  pcmCapture:{enabled:false,sourcePid:'oops',inputEndpointId:'saved',captureDll:42},
  wasapiUpmix:{enabled:false,cpuFallbackDll:'',modelPath:['unresolved']}};
 await reload({...base,sourcePolicy:'unified',...disabledBlocks});
 assert.equal(input('driver').value,base.driver);
 edit('master','0.8');
 const kept=(await accept('disabled')).config;
 for(const [key,block] of Object.entries(disabledBlocks))assert.deepEqual(kept[key],block);
 console.log('PASS JSON draft conflicts, duplicate detection, raw repair and disabled module preservation');
 assert.equal(pending.length,0);
 console.log('PASS delayed saves and reads, page ownership, opaque inactive blocks, output drafts, read-only estimates and explicit overrides');
 console.log('PASS configuration page renders fields, submits shared JSON, switches renderer/routing, guards unsynced raw JSON, edits AES67, shows per-flow rows on every layout, derives and overrides multi-flow destinations, preserves AES67 settings across backend switches and loads backend tab');
}finally{for(const [key,value]of Object.entries(prior))globalThis[key]=value;}
