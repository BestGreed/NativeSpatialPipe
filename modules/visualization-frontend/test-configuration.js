import assert from 'node:assert/strict';
import {parseConfigJson,prepare,numeric,finish,setPath,orders,updateSourceSelection,validateAes67,deviceChannels} from './configuration-model.js';
import {aes67Defaults,aes67MaxChannelsPerFlow,isIpv4,proposeAes67Flows,previewAes67Flows,aes67SamplesPerPacket,replanAes67ForLayout,prepareAes67} from './configuration-aes67.js';
for(const raw of [
 '{"driver":1,"driver":2}',
 '{"aes67":{"flows":[{"port":5004,"\\u0070ort":6000}]}}',
 '{"a\\"b":0,"a\\u0022b":1}',
 '{"__proto__":1,"__proto__":2}'
])assert.throws(()=>parseConfigJson(raw),/重复/);
assert.deepEqual(parseConfigJson('\ufeff{"rows":[{"a":1},{"a":"{\\\"a\\\":2}"}],"a":3}'),
 {rows:[{a:1},{a:'{"a":2}'}],a:3});
assert.throws(()=>parseConfigJson('{"broken":}'),SyntaxError);
for(const text of ['0.1','1.0','1e0','0.01230e+2','-0','5e-324','9007199254740992']){
 assert.equal(parseConfigJson('{"master":'+text+'}').master,Number(text));
 assert.equal(numeric(text),Number(text));
}
for(const text of ['1.00000000000000001','9007199254740993','-1e-500','1e400']){
 assert.throws(()=>parseConfigJson('{"aes67":{"future":'+text+'}}'),/无损/);
 assert.throws(()=>numeric(text),/无损/);
}
assert.equal(parseConfigJson('{"name":"9007199254740993"}').name,'9007199254740993');
const original={renderer:'roar',bridgeDll:'C:/bridge.dll',asioDll:'C:/asio.dll',driver:'asio:{test}',startupTimeoutMs:120000};
const prepared=prepare(original,'playback');
assert.equal(original.outputProcessing,undefined);
assert.equal(prepare({},'playback').renderer,'roar');
assert.equal(Object.hasOwn(finish(prepare({},'playback')),'aes67'),false);
assert.equal(prepared.outputProcessing.trim.length,12);
assert.equal(prepared.outputProcessing.limiter.enabled,false);
assert.equal(prepared.startupTimeoutMs,120000);
assert.equal(prepare({...original,renderer:'olr'},'playback').renderer,'roar');
setPath(prepared,'outputProcessing.trim.2',.7);
assert.equal(prepared.outputProcessing.trim[2],.7);
prepared.renderer='lira';prepared.positionMapping={mode:'scaled',reference:1};
assert.equal(finish(prepared).positionMapping,undefined);
assert.equal(prepared.mode,null);
prepared.channelOrder='custom';prepared.routing.sourceChannelIndices=orders['dvs-speakers'].slice();
assert.equal(finish(prepared).routing.sourceChannelIndices.length,12);
prepared.channelOrder='olr';assert.equal(finish(prepared).routing.sourceChannelIndices,undefined);
assert.equal(numeric('0',true),0);assert.equal(numeric('0.5'),.5);
for(const value of ['',' ','NaN','Infinity'])assert.throws(()=>numeric(value));
assert.throws(()=>numeric('1.5',true));
assert.equal(JSON.stringify(prepare({version:1,fullTiming:false},'backend')),JSON.stringify({version:1,fullTiming:false}));
console.log('PASS configuration form defaults, optional fields, renderer/routing conversion and numeric validation');

const {outputLayouts,migrateLayout,layoutFor}=await import('./configuration-model.js');
for(const layout of outputLayouts){
 const value=prepare({...original,outputLayout:layout.id},'playback');
 assert.equal(value.outputProcessing.trim.length,layout.channels.length);
 assert.equal(value.routing.physicalChannels.length,layout.channels.length);
}
let routed=prepare(original,'playback');
routed.outputProcessing.trim[0]=.7;routed.outputProcessing.delayFrames[2]=123;
routed.channelOrder='dvs-speakers';routed.routing.physicalChannels=Array.from({length:12},(_,i)=>i+20);
const wide=migrateLayout(routed,'7.1.4','9.1.6');
assert.equal(wide.outputProcessing.trim[6],.7);
assert.equal(wide.outputProcessing.delayFrames[2],123);
assert.equal(wide.routing.physicalChannels[6],20);
assert.equal(wide.routing.physicalChannels[2],21);
assert.equal(new Set(wide.routing.physicalChannels).size,16);
assert.equal(wide.outputProcessing.trim[0],1);
assert.equal(wide.channelOrder,'olr');
const back=migrateLayout(wide,'9.1.6','7.1.4');
assert.equal(back.outputProcessing.trim[0],.7);
assert.equal(back.routing.physicalChannels[2],21);
assert.equal(layoutFor('9.1.6').channels.length,16);
console.log('PASS seven layouts, speaker-identity calibration migration and collision-free device routing');

const pcm={enabled:true,captureDll:'C:/capture.dll',ingressDll:'C:/ingress.dll',routeToOutput:true};
const mixed={outputBackend:'wasapi',outputLayout:'7.1.4',renderer:'roar',sourcePolicy:'unified',sourceStream:2,
 pcmCapture:{...pcm},wasapiUpmix:{enabled:true,modelPath:'C:/model.onnx'}};
updateSourceSelection(mixed);
assert.equal(mixed.sourceStream,0);
assert.equal(mixed.pcmCapture.routeToOutput,false);
assert.equal(mixed.wasapiUpmix.enabled,true);
mixed.outputBackend='aoip';
updateSourceSelection(mixed,'wasapi');
assert.equal(mixed.sourcePolicy,'unified');
assert.equal(mixed.wasapiUpmix.enabled,true);
assert.equal(mixed.wasapiUpmix.modelPath,'C:/model.onnx');
mixed.outputBackend='asio';
assert.equal(updateSourceSelection(mixed,'aoip').sourcePolicy,'unified');
for(const backend of ['aes67','aoip','asio','wasapi']){
 const network=backend==='aoip';
 assert.equal(prepare({...original,outputBackend:backend},'playback').sourcePolicy,'fixed');
 for(const policy of ['active','fixed','unified']){
  const expected=policy==='active'&&!network?'fixed':policy;
  assert.equal(prepare({...original,outputBackend:backend,sourcePolicy:policy},'playback').sourcePolicy,expected);
  assert.equal(updateSourceSelection({...original,outputBackend:backend,sourcePolicy:policy},backend==='aoip'?'aes67':'aoip').sourcePolicy,expected);
 }
}
assert.equal(updateSourceSelection({...original,outputBackend:'aoip',sourcePolicy:'fixed'},'asio').sourcePolicy,'active');
mixed.outputBackend='wasapi';
mixed.sourcePolicy='unified';
mixed.unifiedSlotProfile='dtsxHtCompact';
mixed.unifiedPrimaryPolicy='objectCount';
mixed.renderer='lira';
assert.equal(updateSourceSelection(mixed).sourcePolicy,'fixed');
assert.equal(mixed.unifiedSlotProfile,undefined);
assert.equal(mixed.unifiedPrimaryPolicy,undefined);
const disabled=finish({renderer:'roar',pcmCapture:{...pcm,enabled:false},
 browserIdentity:{enabled:true,identityFile:'C:/identity.json'},wasapiUpmix:{enabled:true}});
assert.equal(disabled.pcmCapture.captureDll,pcm.captureDll);
assert.equal(disabled.pcmCapture.routeToOutput,false);
assert.equal(disabled.browserIdentity.enabled,false);
assert.equal(disabled.browserIdentity.identityFile,'C:/identity.json');
assert.equal(disabled.wasapiUpmix.enabled,false);
const followsSession=finish({renderer:'roar',sourcePolicy:'unified',pcmCapture:{...pcm,enabled:true}});
assert.equal(followsSession.pcmCapture.inputEndpointId,undefined);
const independent=finish({renderer:'roar',sourcePolicy:'fixed',pcmCapture:{...pcm,enabled:true}});
assert.equal(independent.pcmCapture.inputEndpointId,pcm.inputEndpointId);
console.log('PASS backend source selection, PCM disable, session endpoint following and dependent settings');


// ---- AES67 fourth output backend ----
// Explicit destinations live in aes67.flows. The top-level destIp/port
// mirror is not part of the schema. The rate is 48 kHz and the packet time is 1 or 4 ms.
const aes67={...aes67Defaults,payloadType:96,srcInterfaceIp:'',ptpDomain:0,flows:[{destIp:'192.0.2.222',port:5004,channels:8,channelOffset:0,payloadType:96}]};
const asioBase={renderer:'roar',bridgeDll:'C:/bridge.dll',asioDll:'C:/asio.dll',driver:'asio:{test}',outputBackend:'asio',outputLayout:'5.1.2'};
const aesPrepared=prepare({...asioBase,outputBackend:'aes67'},'playback');
assert.equal(aesPrepared.aes67.destIp,undefined);
assert.equal(aesPrepared.aes67.port,undefined);
assert.equal(aesPrepared.aes67.flows.length,1,'a fresh block seeds one empty flow-1 row');
assert.equal(aesPrepared.aes67.flows[0].destIp,'');
assert.equal(aesPrepared.aes67.flows[0].port,undefined);
for(const [key,value] of Object.entries(aes67Defaults))assert.equal(aesPrepared.aes67[key],value,'scalar default '+key);
assert.equal(deviceChannels({outputBackend:'aes67',outputLayout:'5.1.2'}).length,8);
assert.equal(deviceChannels({outputBackend:'aes67',outputLayout:'7.1.4'}).length,12);
assert.equal(finish({...asioBase,aes67:{...aes67}}).aes67.flows[0].destIp,'192.0.2.222');
assert.equal(finish({...asioBase,aes67:{...aes67Defaults,flows:[{destIp:'',port:5004,channels:8,channelOffset:0,payloadType:96}]}}).aes67.flows.length,1);
assert.deepEqual(validateAes67({...aesPrepared,aes67,outputBackend:'aes67',sourcePolicy:'fixed',sampleRate:48000}),[]);
assert.deepEqual(validateAes67({...aesPrepared,aes67,outputBackend:'aes67',sourcePolicy:'unified',sampleRate:48000}),[]);
assert.ok(validateAes67({...aesPrepared,aes67,outputBackend:'aes67',sourcePolicy:'active',sampleRate:48000}).some(problem=>problem.path==='sourcePolicy'));
const invalidFlow=modifier=>validateAes67({...aesPrepared,aes67:{...aes67,flows:[{...aes67.flows[0],...modifier}]},outputBackend:'aes67',sourcePolicy:'fixed',sampleRate:48000}).some(problem=>problem.path.startsWith('aes67.flows.0'));
assert.ok(!invalidFlow({destIp:'239.1.1.1'}));
assert.ok(invalidFlow({destIp:'240.1.1.1'}));
assert.ok(invalidFlow({destIp:'224.0.0.1'}));
assert.ok(invalidFlow({destIp:'0.0.0.0'}));
assert.ok(!invalidFlow({port:0}));
assert.ok(invalidFlow({port:70000}));
assert.ok(invalidFlow({channels:0}));
assert.ok(invalidFlow({channels:9}));
const invalidScalar=modifier=>validateAes67({...aesPrepared,aes67:{...aes67,...modifier},outputBackend:'aes67',sourcePolicy:'fixed',sampleRate:48000}).some(problem=>problem.path.startsWith('aes67.'));
assert.ok(invalidScalar({payloadType:95}));
// SSRC, multicast TTL and timestamping are protocol-fixed: the web editor no
// longer validates or persists them.
assert.ok(!invalidScalar({ssrc:-1}),'SSRC is not configurable and not validated');
assert.ok(!invalidScalar({ttl:0}),'multicast TTL is protocol-fixed and not validated');
assert.ok(!invalidScalar({ptp:{domain:0,lockTimeoutMs:5000,timestamping:'hardware'}}),'timestamping is fixed to software and not validated');
assert.ok(invalidScalar({srcInterfaceIp:'224.0.0.1'}));
assert.ok(!invalidScalar({srcInterfaceIp:'192.0.2.10'}));
for(const address of [' 192.0.2.1','192.0.2.1 ','   ','192.0.2.1\n']){
 assert.equal(isIpv4(address),false);
 assert.ok(invalidScalar({srcInterfaceIp:address}));
 assert.ok(invalidScalar({groupBase:address}));
 assert.ok(invalidFlow({destIp:address}));
 assert.ok(invalidFlow({srcInterfaceIp:address}));
}
assert.ok(invalidScalar({sapAddress:' 239.0.0.7'}));
assert.ok(invalidScalar({ptpDomain:128}));
assert.ok(validateAes67({...aesPrepared,aes67:{...aes67,flows:[]},outputBackend:'aes67',sourcePolicy:'fixed',sampleRate:48000}).some(problem=>problem.path==='aes67.flows.0.destIp'));
const backendRule=validateAes67({...aesPrepared,aes67,outputBackend:'aes67',sourcePolicy:'fixed',sampleRate:44100}).map(problem=>problem.path);
assert.deepEqual(backendRule,['sampleRate']);
// Packet time: only 1 ms and 4 ms; per-flow width follows the 1440-byte budget.
assert.equal(aes67SamplesPerPacket(48000,1000),48);
assert.equal(aes67SamplesPerPacket(48000,4000),192);
assert.equal(aes67SamplesPerPacket(48000,125),null);
assert.equal(aes67SamplesPerPacket(96000,1000),null);
assert.equal(aes67MaxChannelsPerFlow({ptimeUs:1000}),8);
assert.equal(aes67MaxChannelsPerFlow({ptimeUs:4000}),2);
assert.deepEqual(proposeAes67Flows(16,{destIp:'239.1.0.1'},2).map(flow=>flow.channels),[2,2,2,2,2,2,2,2]);
assert.ok(invalidScalar({ptimeUs:125}));
// 4 ms fits only two L24 channels per flow, so the 8-channel test flow is too wide.
assert.ok(invalidScalar({ptimeUs:4000}));
const fourMs={...aes67,ptimeUs:4000,srcInterfaceIp:'192.0.2.63',flows:proposeAes67Flows(16,{destIp:'239.1.0.1'},2)};

assert.deepEqual(fourMs.flows.map(flow=>flow.channels),[2,2,2,2,2,2,2,2]);
assert.deepEqual(validateAes67({...aesPrepared,outputBackend:'aes67',outputLayout:'9.1.6',sourcePolicy:'fixed',aes67:fourMs}),[]);
// Ports: multicast keeps the shared base port; unicast walks base + 2k.
const twoFlows=(firstPort,secondPort,dest='239.1.0.1')=>[{destIp:dest,port:firstPort,channels:8,channelOffset:0,payloadType:96},{destIp:'239.1.0.2',port:secondPort,channels:8,channelOffset:8,payloadType:96}];
const flowCase=(flows)=>validateAes67({...asioBase,outputBackend:'aes67',outputLayout:'9.1.6',sourcePolicy:'fixed',sampleRate:48000,aes67:{...aes67,srcInterfaceIp:'192.0.2.63',flows}}).map(problem=>problem.path);
assert.ok(!flowCase(twoFlows(5004,5004)).includes('aes67.flows.1.port'),'multicast flows share the base port');
assert.deepEqual(flowCase(twoFlows(5004,5006)),[],'explicit multicast overrides are legal');
assert.ok(flowCase(twoFlows(5005,5007)).some(path=>path==='aes67.flows.0.port'),'odd ports are rejected');
const unicastCase=flows=>validateAes67({...asioBase,outputBackend:'aes67',outputLayout:'9.1.6',sourcePolicy:'fixed',sampleRate:48000,aes67:{...aes67,srcInterfaceIp:'',flows}}).map(problem=>problem.path);
assert.ok(!unicastCase([{destIp:'192.0.2.20',port:5004,channels:8,channelOffset:0,payloadType:96},{destIp:'192.0.2.20',port:5006,channels:8,channelOffset:8,payloadType:96}]).includes('aes67.flows.1.port'),'unicast flow k uses base + 2k');
assert.ok(unicastCase([{destIp:'192.0.2.20',port:5004,channels:8,channelOffset:0,payloadType:96},{destIp:'192.0.2.20',port:5005,channels:8,channelOffset:8,payloadType:96}]).includes('aes67.flows.1.port'));
assert.ok(validateAes67({...asioBase,outputBackend:'aes67',outputLayout:'9.1.6',sourcePolicy:'fixed',sampleRate:48000,aes67:{...aes67,srcInterfaceIp:'',flows:[{destIp:'239.1.0.1',port:5004,channels:8,channelOffset:0,payloadType:96},{destIp:'239.1.0.2',port:5004,channels:8,channelOffset:8,payloadType:96}]}}).some(problem=>problem.path==='aes67.srcInterfaceIp'),'multicast still needs a source interface');
// SSRC, TTL, timestamping and the block sample-rate mirror are protocol-fixed:
// prepare() drops legacy values and never invents new ones.
const fixedParams=prepare({...asioBase,outputBackend:'aes67',outputLayout:'9.1.6',aes67:{...aes67,ssrc:1314082870,ttl:64,sampleRate:44100,ptp:{domain:0,lockTimeoutMs:5000,timestamping:'hardware'},flows:[{destIp:'239.1.0.1',port:5004,channels:8,channelOffset:0,payloadType:96,ssrc:42,ttl:5}]}},'playback');
assert.equal(fixedParams.aes67.ssrc,undefined,'legacy base SSRC is dropped');
assert.equal(fixedParams.aes67.ttl,undefined,'legacy multicast TTL is dropped');
assert.equal(fixedParams.aes67.sampleRate,undefined,'no AES67 block sample-rate mirror');
assert.equal(fixedParams.aes67.ptp.timestamping,undefined,'legacy timestamping mode is dropped');
assert.equal(fixedParams.aes67.flows[0].ssrc,undefined,'legacy per-flow SSRC is dropped');
assert.equal(fixedParams.aes67.flows[0].ttl,undefined,'legacy per-flow TTL is dropped');
const inherited={srcInterfaceIp:'192.0.2.5',basePort:5004,flows:twoFlows(6000,0)};
assert.deepEqual(previewAes67Flows(inherited).map(row=>row.port),[6000,5004]);
assert.deepEqual(flowCase(inherited.flows),[]);
const plan={basePort:5010,srcInterfaceIp:'192.0.2.2',flows:[
 {destIp:'192.0.2.10',port:6000},{},{destIp:'192.0.2.12'},{destIp:'',port:0},{srcInterfaceIp:'192.0.2.42'}
]};
const pristine=structuredClone(plan);
assert.deepEqual(previewAes67Flows(plan).map(row=>row.port),[6000,6002,5010,5010,6008]);
assert.deepEqual(plan,pristine);
plan.srcInterfaceIp='192.0.2.41';
assert.deepEqual(previewAes67Flows(plan).map(row=>row.srcInterfaceIp),Array(4).fill('192.0.2.41').concat('192.0.2.42'));
plan.flows[0].destIp='238.255.255.255';
assert.equal(previewAes67Flows(plan)[1].destIp,'239.0.0.0');
plan.flows[0].destIp='239.255.255.255';
assert.equal(previewAes67Flows(plan)[1].destIp,undefined);
const groupBaseValue=prepare({...asioBase,outputBackend:'aes67',outputLayout:'7.1.4',sampleRate:48000,aes67:{...aes67Defaults,groupBase:'239.69.7.1',srcInterfaceIp:'192.0.2.63'}},'playback');
assert.deepEqual(validateAes67(groupBaseValue),[]);
assert.equal(groupBaseValue.aes67.flows,undefined);
assert.deepEqual(previewAes67Flows(groupBaseValue.aes67,12).map(flow=>[flow.destIp,flow.channels]),[['239.69.7.1',6],['239.69.7.2',6]]);
// A layout change re-plans widths and keeps per-flow overrides.
const beforeReplan={...aes67Defaults,srcInterfaceIp:'192.0.2.63',flows:[{destIp:'239.9.0.1',port:5100,channels:16,channelOffset:0,payloadType:96}]};
const replanned=replanAes67ForLayout(beforeReplan,12);
assert.equal(beforeReplan.flows[0].channels,16,'replanning does not change the source block');
const legacyFlow={flows:[{ssrc:42,ttl:5}]};
assert.equal(prepareAes67(legacyFlow,8).flows[0].ssrc,undefined);
assert.deepEqual(legacyFlow,{flows:[{ssrc:42,ttl:5}]});
assert.deepEqual(replanned.flows.map(flow=>flow.channels),[8,4]);
assert.equal(replanned.flows[0].port,5100,'per-flow port override survives the re-plan');
// Preserve inactive blocks exactly, even when values happen to equal defaults.
for(const block of [null,{flows:[{destIp:'',port:5004,payloadType:96}]},{name:'NSP-Studio',flows:[{port:6012,payloadType:103,srcInterfaceIp:'192.0.2.63'}]}]){
 const before=structuredClone(block);
 assert.deepEqual(finish(prepare({...asioBase,aes67:block},'playback')).aes67,before);
}
// A hidden network plan survives an unrelated WASAPI layout.
const stale=prepare({...asioBase,outputBackend:'wasapi',outputLayout:'7.1.4',sampleRate:48000,aes67:{...aes67Defaults,srcInterfaceIp:'192.0.2.63',flows:[{destIp:'239.1.0.1',port:5004,channels:16,channelOffset:0,payloadType:96}]}},'playback');
assert.deepEqual(stale.aes67.flows.map(flow=>flow.channels),[16]);
assert.deepEqual(validateAes67(stale),[]);
const slow=prepare({...asioBase,outputBackend:'aes67',outputLayout:'7.1.4',aes67:{ptimeUs:4000,groupBase:'239.69.7.1',srcInterfaceIp:'192.0.2.63'}},'playback');
assert.deepEqual(previewAes67Flows(slow.aes67,12).map(flow=>flow.channels),[2,2,2,2,2,2]);
assert.deepEqual(validateAes67(slow),[]);
assert.equal(finish(prepare({...asioBase,outputBackend:'aes67',outputLayout:'5.1.2',aes67},'playback')).aes67.sampleRate,undefined,'the saved block carries no sample-rate mirror');
// The 48 kHz media rate is implicit for AES67/native AoIP/WASAPI; only ASIO
// keeps the device-dependent sample rate.
for(const backend of ['aes67','aoip','wasapi'])assert.equal(prepare({...asioBase,outputBackend:backend,sampleRate:44100},'playback').sampleRate,48000,backend+' is fixed at 48 kHz');
assert.equal(prepare({...asioBase,outputBackend:'asio',sampleRate:96000},'playback').sampleRate,96000,'ASIO keeps the device sample rate');
assert.equal(prepare({...asioBase,outputBackend:'aes67',outputLayout:'5.1.2',aes67},'playback').aes67.ptimeUs,1000,'ptimeUs defaults to 1 ms');
console.log('PASS AES67 defaults, automatic and explicit rows, 1/4 ms packet time, port rules and protocol-fixed parameters');
