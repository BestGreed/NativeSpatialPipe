const std=@import("std");
const Config=@import("desktop_playback.zig").Config;
fn valid() Config{return .{.bridgeDll="C:\\fixture\\bridge.dll",.asioDll="C:\\fixture\\asio.dll",.driver="asio:test"};}

test "Unified slot profile and primary policy require the expected source and format" {
    var value = valid();
    value.unifiedSlotProfile = .dtsxHtCompact;
    try std.testing.expectError(error.UnifiedInputRequired, value.validate());
    value.sourcePolicy = "unified";
    try value.validate();
    try std.testing.expectError(error.CompactSlotsRequireActiveDtsxHt, value.validateSpatialFormat(null));
    try std.testing.expectError(error.CompactSlotsRequireActiveDtsxHt, value.validateSpatialFormat("WindowsSonic"));
    try value.validateSpatialFormat("DTSXForHomeTheater");
    value.unifiedSlotProfile = .standard;
    value.unifiedPrimaryPolicy = .objectCount;
    try value.validateSpatialFormat(null);
    try value.validate();
    value.sourcePolicy = "fixed";
    try std.testing.expectError(error.UnifiedInputRequired, value.validate());
}

test "virtual bass requires notebook rendering and bounded independent settings" {
    var value=valid();value.outputLayout="2.0";value.notebookVirtualBass=.{.enabled=true};
    try std.testing.expectError(error.UnsupportedOutputLayout,value.validate());
    value.outputLayout="7.1.4";
    try std.testing.expectError(error.LsacAdapterRequired,value.validate());
    value=wasapi();
    value.notebookFilterFile="C:/fixture/filters.nbf";
    value.lsac=null;value.notebookVirtualBass=.{.enabled=true};try value.validate();
    value.notebookVirtualBass.?.amount=0.6;try std.testing.expectError(error.InvalidVirtualBass,value.validate());
    value.notebookVirtualBass.?.amount=0.18;value.notebookVirtualBass.?.highpassHz=50;try std.testing.expectError(error.InvalidVirtualBass,value.validate());
    value.notebookVirtualBass.?.highpassHz=130;value.notebookVirtualBass.?.enabled=false;try value.validate();
    value.notebookVirtualBass.?.highpassHz=0;value.notebookVirtualBass.?.enabled=true;try value.validate();
}

test "LIRA and ROAR share the notebook DSP and explicit WASAPI output" {
    var value=Config{.bridgeDll="C:\\fixture\\bridge.dll",.outputBackend="wasapi",.outputLayout="2.0",.wasapi=.{.dllPath="C:\\fixture\\wasapi.dll",.endpointId="{0.0.0.00000000}.{77b2c5f3-cf42-4d93-8770-8528e102135e}"},.renderer="lira",.rendererDll="C:\\fixture\\lira.dll",.notebookFilterFile="C:\\fixture\\same-filters.nbf",.notebookVirtualBass=.{.enabled=true,.amount=0.26,.highpassHz=0},.master=3.2};
    try value.validate();const before=value.processingConfig();
    value.renderer="roar";value.mode="olr";try value.validate();
    try std.testing.expectEqual(before.master,value.processingConfig().master);
    try std.testing.expectEqual(@as(f64,0),value.notebookVirtualBass.?.highpassHz);
}

test "FSA JSON selects explicit shared WASAPI endpoint without ASIO driver" {
    var value=wasapi();
    try value.validate();
    try std.testing.expectEqual(@as(usize,2),value.channelCount());
    try std.testing.expectEqualStrings("2.0",value.deviceLayout());
    try std.testing.expectEqual(@as(u32,714),(try value.preset()).code);
    value.lsac.?.gain=0.5;
    value.lsac.?.limiter=.{.enabled=true,.ceiling=0.8};
    try value.validate();
    try std.testing.expectEqual(@as(f64,0.5),value.processingConfig().master);
    try std.testing.expect(value.processingConfig().limiter);
    try std.testing.expectEqual(@as(f64,0.8),value.processingConfig().ceiling);
    value.wasapi.?.mode="exclusive";value.wasapi.?.periodFrames=480;try value.validate();
    value.wasapi.?.mode="invalid";try std.testing.expectError(error.InvalidWasapiMode,value.validate());
    value.wasapi.?.mode="shared";value.wasapi.?.periodFrames=1;try std.testing.expectError(error.InvalidWasapiPeriod,value.validate());
    value.wasapi.?.periodFrames=480;
    value.wasapi.?.endpointId="default";
    try std.testing.expectError(error.InvalidWasapiEndpoint,value.validate());
    value.wasapi.?.endpointId="{0.0.0.00000000}.{77b2c5f3-cf42-4d93-8770-8528e102135e}";
    value.lsac.?.enabled=false;try std.testing.expectError(error.WasapiRequiresLsac48000,value.validate());
    value.lsac.?.enabled=true;value.sourcePolicy="active";try std.testing.expectError(error.WasapiRequiresFixedSource,value.validate());
    value.sourcePolicy="fixed";value.wasapi=null;try std.testing.expectError(error.WasapiConfigRequired,value.validate());
}

test "FSA playback profile selects native AoIP without ASIO paths" {
    var value=Config{.bridgeDll="C:\\fixture\\bridge.dll",.outputBackend="aoip",.aoip=.{.interfaceIp="192.0.2.1",.masterIp="192.168.50.2",.mac="f0d7afd04b1d"}};
    try value.validate();
    try std.testing.expect(value.asioDll.len==0 and value.driver.len==0);
    value.sourcePolicy="active";try value.validate();
    value.sourcePolicy="unknown";try std.testing.expectError(error.InvalidSourcePolicy,value.validate());value.sourcePolicy="fixed";
    value.driver="asio:test";try value.validate();
    value.asioDll="C:\\fixture\\asio.dll";value.outputBackend="asio";try value.validate();
    value.outputBackend="aoip";value.aoip=null;try std.testing.expectError(error.AoipConfigRequired,value.validate());
}

test "diagnostic archives default off and are independent of playback DSP" {
    var value=valid();try value.validate();
    try std.testing.expect(!value.recording.pcm and !value.recording.telemetrySnapshots);
    value.recording.pcm=true;try value.validate();
    try std.testing.expect(!value.recording.telemetrySnapshots and value.processingConfig().neutral());
    value.recording.pcm=false;value.recording.telemetrySnapshots=true;try value.validate();
    try std.testing.expect(!value.recording.pcm and value.processingConfig().neutral());
}

test "seven layouts share channel counts, routing and DSP dimensions across backends" {
    for(@import("layout_presets.zig").presets) |preset| {
        var value=valid();value.outputLayout=preset.id;
        for([_][]const u8{"roar","lira"}) |backend| {
            value.renderer=backend;value.rendererDll="C:\\fixture\\lira.dll";
            try value.validate();
            try std.testing.expectEqual(preset.labels.len,value.channelCount());
            try std.testing.expectEqual(preset.labels.len,(try value.sources()).len);
            try std.testing.expectEqual(preset.labels.len,(try value.physical()).len);
            try std.testing.expectEqual(preset.labels.len,value.processingConfig().channels);
            const labels=try value.labels();
            for(preset.labels,0..) |label,i| try std.testing.expectEqualStrings(label,labels[i]);
        }
    }
}
test "calibration cardinality, DVS wiring and reserved 6DoF slot fail before startup" {
    var value=valid();value.outputLayout="9.1.6";
    value.outputProcessing=.{.trim=&([_]f64{1} ** 12)};
    try std.testing.expectError(error.InvalidCalibrationChannelCount,value.validate());
    value.outputProcessing=null;value.channelOrder="dvs-speakers";
    try std.testing.expectError(error.DvsOrderRequires714,value.validate());
    value.channelOrder="olr";value.roarCustomLayout=.{.measurementFile="C:\\future\\measurement.json"};try value.validate();
    value.outputLayout="roar-custom-6dof";
    try std.testing.expectError(error.ReservedCustomLayoutNotReady,value.validate());
    value.outputLayout="9.1.6";value.renderer="lira";value.rendererDll="C:\\fixture\\lira.dll";
    try std.testing.expectError(error.RoarOptionsWithLiraBackend,value.validate());
}
test "desktop config separates ROAR backend from its OLR mode and LIRA" {
    var value=valid();try value.validate();value.renderer="lira";
    try std.testing.expectError(error.InvalidDesktopPlaybackPath,value.validate());
    value.rendererDll="C:\\fixture\\lira.dll";try value.validate();
    value.channelOrder="dvs-speakers";value.sourceStream=3;value.sampleRate=96000;value.bufferFrames=128;value.master=0.25;try value.validate();
}
test "legacy OLR selector resolves only to ROAR OLR, not a third backend" {
    const selection=@import("desktop_playback.zig").select;
    const current=try selection("roar","olr");
    const legacy=try selection("olr",null);
    try std.testing.expectEqualStrings("roar",current.backend);
    try std.testing.expectEqualStrings(current.backend,legacy.backend);
    try std.testing.expectEqualStrings(current.mode.?,legacy.mode.?);
    const lira=try selection("lira",null);
    try std.testing.expectEqualStrings("lira",lira.backend);
    try std.testing.expect(lira.mode==null);
    try std.testing.expectError(error.InvalidRendererMode,selection("lira","olr"));
    try std.testing.expectError(error.InvalidRendererMode,selection("roar","obr"));
    try std.testing.expectError(error.InvalidRendererMode,selection("olr","obr"));
    var old=valid();old.renderer="olr";try old.validate();
}
test "invalid playback cannot reach endpoint activation" {
    var value=valid();value.renderer="other";try std.testing.expectError(error.InvalidDesktopPlayback,value.validate());
    value=valid();value.bridgeDll="relative.dll";try std.testing.expectError(error.InvalidDesktopPlaybackPath,value.validate());
    value=valid();value.master=std.math.nan(f64);try std.testing.expectError(error.InvalidDesktopPlayback,value.validate());
    value=valid();value.sourceStream=4;try std.testing.expectError(error.InvalidDesktopPlayback,value.validate());
    value=valid();value.bufferFrames=65537;try std.testing.expectError(error.InvalidDesktopPlayback,value.validate());
    value=valid();value.sampleRate=0;try std.testing.expectError(error.InvalidDesktopPlayback,value.validate());
    value=valid();value.channelOrder="guess";try std.testing.expectError(error.InvalidDesktopPlayback,value.validate());
}

test "legacy JSON defaults and partial DSP preserve the existing processing contract" {
    const text=
        \\{"bridgeDll":"C:\\fixture\\bridge.dll","asioDll":"C:\\fixture\\asio.dll","driver":"asio:test",
        \\"master":0.5,"outputProcessing":{"trim":[0.5,1,1,1,1,1,1,1,1,1,1,1],"delayFrames":[0,2,0,0,0,0,0,0,0,0,0,0],"limiter":{"enabled":true,"ceiling":0.8,"releaseMs":25,"lookaheadFrames":13}}}
    ;
    var parsed=try std.json.parseFromSlice(Config,std.testing.allocator,text,.{});defer parsed.deinit();
    try parsed.value.validate();const p=parsed.value.processingConfig();
    try std.testing.expect(p.master==0.5 and p.trim[0]==0.5 and p.trim[1]==1 and p.delay_frames[1]==2);
    try std.testing.expect(p.channels==12 and p.sample_rate==48000 and p.limiter and p.ceiling==0.8 and p.release_ms==25 and p.lookahead_frames==13);
    const old=valid();try old.validate();const neutral=old.processingConfig();
    try std.testing.expect(!neutral.limiter and neutral.lookahead_frames==0 and neutral.master==1);
    for(0..12) |ch| try std.testing.expect(neutral.trim[ch]==1 and neutral.delay_frames[ch]==0);
}

test "DSP resource limits and malformed arrays reject before session creation" {
    const options=@import("desktop_playback.zig");
    var value=valid();var trims=[_]f64{1} ** 12;var delays=[_]u32{0} ** 12;var dsp=options.OutputProcessing{.trim=&trims,.delayFrames=&delays};
    trims[11]=-1;value.outputProcessing=dsp;try std.testing.expectError(error.InvalidOutputConfig,value.validate());
    trims[11]=1;delays[0]=48001;value.outputProcessing=dsp;try std.testing.expectError(error.InvalidOutputConfig,value.validate());
    delays[0]=0;dsp.limiter.ceiling=0;value.outputProcessing=dsp;try std.testing.expectError(error.InvalidOutputConfig,value.validate());
    dsp.limiter.ceiling=1;dsp.limiter.lookaheadFrames=4801;value.outputProcessing=dsp;try std.testing.expectError(error.InvalidOutputConfig,value.validate());
    const malformed=
        \\{"bridgeDll":"C:\\b.dll","asioDll":"C:\\a.dll","driver":"asio:test","outputProcessing":{"trim":[1,1]}}
    ;
    try std.testing.expectError(error.InvalidCalibrationChannelCount,options.parse(std.testing.allocator,malformed));
}

test "routing addresses physical outputs separately from standard speaker DSP order" {
    const options=@import("desktop_playback.zig");var value=valid();
    value.channelOrder="dvs-speakers";
    value.routing=options.Routing{.physicalChannels=&.{11,10,9,8,7,6,5,4,3,2,1,0}};
    try value.validate();const sources=try value.sources();const physical=try value.physical();const labels=try value.labels();
    try std.testing.expect(sources[1]==2 and physical[1]==10);try std.testing.expectEqualStrings("C",labels[1]);
    value.channelOrder="custom";try std.testing.expectError(error.CustomRoutingRequired,value.validate());
    value.routing.?.sourceChannelIndices=&.{0,0,2,3,4,5,6,7,8,9,10,11};try value.validate(); // Explicit fan-out is allowed.
    value.routing.?.physicalChannels=&.{11,11,9,8,7,6,5,4,3,2,1,0};try std.testing.expectError(error.DuplicatePhysicalChannel,value.validate());
    value.routing.?.physicalChannels=null;value.routing.?.sourceChannelIndices=&.{12,0,2,3,4,5,6,7,8,9,10,11};try std.testing.expectError(error.InvalidSourceChannel,value.validate());
    value.routing=null;value.channelOrder="custom";try std.testing.expectError(error.CustomRoutingRequired,value.validate());
}

test "OLR mapping and existing device policy are explicit and backend scoped" {
    const options=@import("desktop_playback.zig");var value=valid();
    value.positionMapping=options.PositionMapping{.mode="scaled",.reference=2};try value.validate();
    value.renderer="lira";value.rendererDll="C:\\fixture\\lira.dll";try std.testing.expectError(error.OlrOptionsWithLiraBackend,value.validate());
    value.renderer="roar";value.positionMapping.?.mode="direction";try std.testing.expectError(error.InvalidPositionMapping,value.validate());
    value.positionMapping.?.reference=1;value.clockSync=false;value.maxRebuffers=0;value.prebufferFrames=960;try value.validate();
    value.startupTimeoutMs=0;value.rebufferTimeoutMs=0;try value.validate();
    value.startupTimeoutMs=5000;value.rebufferTimeoutMs=1000;value.maxRebuffers=3;try value.validate();
    value.drainTimeoutMs=0;try std.testing.expectError(error.InvalidDesktopPlayback,value.validate());value.drainTimeoutMs=5000;
    value.startupTimeoutMs=5000;value.prebufferFrames=48001;try std.testing.expectError(error.InvalidDesktopPlayback,value.validate());
}

test "JSON bypass is explicit and retained separately from neutral auto bypass" {
    var parsed=try @import("desktop_playback.zig").parse(std.testing.allocator,
        "{\"bridgeDll\":\"C:\\\\b.dll\",\"asioDll\":\"C:\\\\a.dll\",\"driver\":\"asio:test\",\"master\":0.25,\"outputProcessing\":{\"bypass\":true}}");
    defer parsed.deinit();
    const config=parsed.value.processingConfig();
    try std.testing.expect(config.bypass and !config.neutral() and config.master==0.25);
}

test "PCM standby separates input endpoint from physical sink" {
    var value=valid();
    value.pcmCapture=.{.enabled=true,.captureDll="C:/fixture/capture.dll",.ingressDll="C:/fixture/ingress.dll",.inputEndpointId="{0.0.0.00000000}.{aae198db-ab16-4130-aa7d-095c64105833}"};
    try value.validate();
    value.pcmCapture.?.routeToOutput=true;
    try std.testing.expectError(error.PcmOutputRequiresWasapi,value.validate());
    value.pcmCapture.?.enabled=false;
    try std.testing.expectError(error.PcmCaptureDisabled,value.validate());
    value.pcmCapture.?.enabled=true;value.pcmCapture.?.routeToOutput=false;
    value.pcmCapture.?.inputEndpointId="bad";
    try std.testing.expectError(error.InvalidPcmInputEndpoint,value.validate());
    value.outputBackend="wasapi";value.lsac=wasapi().lsac;value.channelOrder="olr";
    value.wasapi=.{.dllPath="C:/fixture/output.dll",.endpointId="{0.0.0.00000000}.{77b2c5f3-cf42-4d93-8770-8528e102135e}"};
    value.pcmCapture.?.inputEndpointId=value.wasapi.?.endpointId;
    try std.testing.expectError(error.PcmInputEqualsOutput,value.validate());
}

fn wasapi() Config {
    return .{
        .bridgeDll="C:/fixture/bridge.dll",.outputBackend="wasapi",.outputLayout="7.1.4",
        .lsac=.{.enabled=true,.filterFile="C:/fixture/filters.nbf"},
        .wasapi=.{.dllPath="C:/fixture/wasapi.dll",.endpointId="{0.0.0.00000000}.{77b2c5f3-cf42-4d93-8770-8528e102135e}"},
    };
}

test "unified WASAPI validates PCM upmix and independent browser binding" {
    var value=wasapi();
    value.sourcePolicy="unified";
    try value.validate();
    value.mediaFoundation=.{.enabled=true};
    try value.validate();
    value.wasapiUpmix=.{.enabled=true,.dllPath="C:/joint.dll",.cpuFallbackDll="C:/cpu.dll",.modelPath="C:/model.onnx",.freeSurroundDll="C:/fs.dll"};
    try std.testing.expectError(error.UpmixRequiresUnifiedPcm714,value.validate());
    value.pcmCapture=.{.enabled=true,.captureDll="C:/capture.dll",.ingressDll="C:/ingress.dll",.inputEndpointId="{0.0.0.00000000}.{aae198db-ab16-4130-aa7d-095c64105833}"};
    try value.validate();
    value.browserIdentity=.{.enabled=true,.nodeExe="C:/node.exe",.agentScript="C:/agent.mjs",.backendExe="C:/browser.exe",.identityFile="C:/identity.bin",.extensionId="abcdefghijklmnopabcdefghijklmnop"};
    try value.validate();
    value.wasapiUpmix.?.enabled=false;value.pcmCapture.?.enabled=false;
    try std.testing.expectError(error.BrowserIdentityRequiresPcm,value.validate());
}

test "unified spatial and ordinary PCM can feed AoIP and ASIO" {
    var value = valid();
    value.sourcePolicy = "unified";
    value.pcmCapture = .{
        .enabled = true,
        .captureDll = "C:/capture.dll",
        .ingressDll = "C:/ingress.dll",
        .inputEndpointId = "{0.0.0.00000000}.{aae198db-ab16-4130-aa7d-095c64105833}",
    };
    value.aoip = .{ .interfaceIp = "192.0.2.1", .mac = "f0d7afd04b1d" };
    for ([_][]const u8{"asio", "aoip"}) |backend| {
        value.outputBackend = backend;
        try value.validate();
        value.wasapiUpmix = .{ .enabled = true, .dllPath = "C:/joint.dll", .modelPath = "C:/model.onnx", .freeSurroundDll = "C:/fs.dll" };
        try value.validate();
        value.outputLayout = "5.1.2";
        try std.testing.expectError(error.UpmixRequiresUnifiedPcm714, value.validate());
        value.outputLayout = "7.1.4";
        value.wasapiUpmix = null;
        value.sourceStream = 1;
        try std.testing.expectError(error.UnifiedInputRequiresRoarStreamZero, value.validate());
        value.sourceStream = 0;
        value.pcmCapture.?.routeToOutput = true;
        try std.testing.expectError(error.UnifiedInputConflictsWithDedicatedPcm, value.validate());
        value.pcmCapture.?.routeToOutput = false;
    }
}


test "Unified PCM saves without an endpoint and resolves it before runtime" {
    var arena = std.heap.ArenaAllocator.init(std.testing.allocator);
    defer arena.deinit();
    var value = valid();
    value.sourcePolicy = "unified";
    value.pcmCapture = .{ .enabled = true, .captureDll = "C:/capture.dll", .ingressDll = "C:/ingress.dll" };
    try value.validate();
    try std.testing.expectError(error.InvalidPcmInputEndpoint, value.validateRuntime());
    const endpoint = "{0.0.0.00000000}.{aae198db-ab16-4130-aa7d-095c64105833}";
    try value.resolvePcmInput(arena.allocator(), endpoint);
    try std.testing.expectEqualStrings(endpoint, value.pcmCapture.?.inputEndpointId);
    try value.validateRuntime();
    value.sourcePolicy = "fixed";
    value.pcmCapture.?.inputEndpointId = "";
    try std.testing.expectError(error.InvalidPcmInputEndpoint, value.validate());
}

test "Unified PCM follows the current session and validates the resolved sink" {
    var arena = std.heap.ArenaAllocator.init(std.testing.allocator);
    defer arena.deinit();
    var value = wasapi();
    value.sourcePolicy = "unified";
    value.pcmCapture = .{ .enabled = true, .captureDll = "C:/capture.dll", .ingressDll = "C:/ingress.dll", .inputEndpointId = value.wasapi.?.endpointId };
    try value.validate();
    try std.testing.expectError(error.PcmInputEqualsOutput, value.validateRuntime());
    const endpoint = "{0.0.0.00000000}.{aae198db-ab16-4130-aa7d-095c64105833}";
    try value.resolvePcmInput(arena.allocator(), endpoint);
    try std.testing.expectEqualStrings(endpoint, value.pcmCapture.?.inputEndpointId);
    try std.testing.expectError(error.PcmInputEqualsOutput, value.resolvePcmInput(arena.allocator(), value.wasapi.?.endpointId));
    try std.testing.expectError(error.InvalidPcmInputEndpoint, value.resolvePcmInput(arena.allocator(), "bad"));
}

test "flows-only AES67 documents validate" {
    const playback = @import("desktop_playback.zig");
    const cfg = @import("aes67_config.zig");
    const allocator = std.testing.allocator;
    const modern = "{\"renderer\":\"roar\",\"mode\":\"olr\",\"outputBackend\":\"aes67\",\"outputLayout\":\"9.1.6\",\"sourcePolicy\":\"fixed\",\"channelOrder\":\"olr\",\"sampleRate\":48000,\"clockSync\":true,\"drainTimeoutMs\":5000,\"bridgeDll\":\"C:/fixture/bridge.dll\",\"aes67\":{\"payloadType\":96,\"srcInterfaceIp\":\"192.0.2.63\",\"ptpDomain\":0,\"flows\":[{\"destIp\":\"239.1.0.1\",\"port\":5004,\"channels\":8,\"channelOffset\":0,\"payloadType\":96,\"srcInterfaceIp\":\"192.0.2.63\"},{\"destIp\":\"239.1.0.2\",\"port\":5004,\"channels\":8,\"channelOffset\":8,\"payloadType\":96,\"srcInterfaceIp\":\"192.0.2.63\"}],\"channelMap\":[6,7,2,3,8,9,4,5,0,1,10,11,14,15,12,13]}}";
    var parsed = try playback.parse(allocator, modern);
    defer parsed.deinit();
    try parsed.value.validate();
    const prepared = try cfg.prepare(parsed.value.aes67.?, parsed.value.channelCount());
    try std.testing.expectEqual(@as(u8, 2), prepared.flow_count);
    try std.testing.expectEqualStrings("239.1.0.1", std.mem.sliceTo(&prepared.flows[0].dest_text, 0));
    try std.testing.expectEqualStrings("239.1.0.2", std.mem.sliceTo(&prepared.flows[1].dest_text, 0));
    try std.testing.expectEqual(@as(u16, 5004), prepared.flows[0].port);
    try std.testing.expectEqual(@as(u16, 5004), prepared.flows[1].port);
    // Fixed transport parameters are applied by prepare(), not the document.
    try std.testing.expectEqual(@as(u32, 48_000), prepared.sample_rate);
    try std.testing.expectEqual(cfg.fixed_ttl, prepared.flows[0].ttl);
    try std.testing.expectEqual(cfg.fixed_ttl, prepared.flows[1].ttl);
    try std.testing.expectEqual(@as(?[4]u8, .{ 192, 0, 2, 63 }), prepared.flows[1].source_ip);
}

test "AES67 pacing parses from the document and defaults to low latency" {
    const playback = @import("desktop_playback.zig");
    const cfg = @import("aes67_config.zig");
    const allocator = std.testing.allocator;
    const document = "{\"renderer\":\"roar\",\"mode\":\"olr\",\"outputBackend\":\"aes67\",\"outputLayout\":\"7.1.4\",\"sourcePolicy\":\"fixed\",\"channelOrder\":\"olr\",\"sampleRate\":48000,\"clockSync\":true,\"drainTimeoutMs\":5000,\"bridgeDll\":\"C:/fixture/bridge.dll\",\"aes67\":{\"srcInterfaceIp\":\"192.0.2.63\",\"groupBase\":\"239.69.0.1\",\"pacing\":\"standard\"}}";
    var parsed = try playback.parse(allocator, document);
    defer parsed.deinit();
    try parsed.value.validate();
    const standard = try cfg.prepare(parsed.value.aes67.?, parsed.value.channelCount());
    try std.testing.expectEqual(cfg.Pacing.standard, standard.pacing);
    const without = "{\"renderer\":\"roar\",\"mode\":\"olr\",\"outputBackend\":\"aes67\",\"outputLayout\":\"7.1.4\",\"sourcePolicy\":\"fixed\",\"channelOrder\":\"olr\",\"sampleRate\":48000,\"clockSync\":true,\"drainTimeoutMs\":5000,\"bridgeDll\":\"C:/fixture/bridge.dll\",\"aes67\":{\"srcInterfaceIp\":\"192.0.2.63\",\"groupBase\":\"239.69.0.1\"}}";
    var defaults = try playback.parse(allocator, without);
    defer defaults.deinit();
    const low_latency = try cfg.prepare(defaults.value.aes67.?, defaults.value.channelCount());
    try std.testing.expectEqual(cfg.Pacing.lowLatency, low_latency.pacing);
}

test "AES67 requires the fixed 48 kHz renderer rate" {
    var value = @import("desktop_playback.zig").Config{
        .bridgeDll = "C:\\fixture\\bridge.dll",
        .outputBackend = "aes67",
        .outputLayout = "5.1.2",
        .sampleRate = 96000,
        .aes67 = .{ .srcInterfaceIp = "192.168.50.1", .flows = &.{.{ .destIp = "192.168.50.20", .channels = 8 }} },
    };
    try std.testing.expectError(error.Aes67Requires48000, value.validate());
    value.sampleRate = 48000;
    try value.validate();
}

test "runtime projection leaves malformed inactive drafts intact in the source" {
    const playback = @import("desktop_playback.zig");
    const a = std.testing.allocator;
    const text =
        \\{"bridgeDll":"C:/b","asioDll":"C:/a","driver":"asio:test","sampleRate":96000,
        \\ "aoip":{"interfaceIp":"192.0.2.10","mac":"xx"},"wasapi":true,
        \\ "aes67":{"flows":[{"port":"oops"}],"futureKey":true}}
    ;
    var doc = try std.json.parseFromSlice(std.json.Value, a, text, .{});
    defer doc.deinit();
    var runtime = try playback.parseValue(a, doc.value);
    defer runtime.deinit();
    try std.testing.expect(runtime.value.aoip == null and runtime.value.aes67 == null and runtime.value.wasapi == null);
    try std.testing.expectEqual(@as(f64, 96000), runtime.value.sampleRate);
    try std.testing.expect(doc.value.object.get("aes67").?.object.contains("futureKey"));
    try doc.value.object.put("outputBackend", .{ .string = "aoip" });
    try std.testing.expectError(error.InvalidAoipConfig, playback.parseValue(a, doc.value));
    try doc.value.object.put("outputBackend", .{ .string = "aes67" });
    try std.testing.expectError(error.UnexpectedToken, playback.parseValue(a, doc.value));
    try doc.value.object.put("outputBackend", .{ .string = "wasapi" });
    try std.testing.expectError(error.UnexpectedToken, playback.parseValue(a, doc.value));
    try std.testing.expectEqualStrings("asio:test", runtime.value.driver);
}

test "backend selection ignores non-ASIO driver fields but keeps shared fields strict" {
    const playback = @import("desktop_playback.zig");
    const a = std.testing.allocator;
    const base =
        \\{"bridgeDll":"C:/b","asioDll":false,"driver":123,"aoip":{"mac":"xx"},
        \\ "aes67":{"groupBase":"192.0.2.20"},"outputBackend":"aes67"
    ;
    var active = try playback.parse(a, "\xef\xbb\xbf" ++ base ++ "}");
    defer active.deinit();
    try std.testing.expect(active.value.driver.len == 0 and active.value.asioDll.len == 0);
    try std.testing.expectError(error.UnknownField, playback.parse(a, base ++ ",\"future\":1}"));
    try std.testing.expectError(error.DuplicateField, playback.parse(a, base ++ ",\"bridgeDll\":\"C:/c\"}"));
    try std.testing.expectError(error.DuplicateField, playback.parse(a, base ++ ",\"recording\":{\"pcm\":true,\"pcm\":false}}"));
    try std.testing.expectError(error.UnexpectedToken, playback.parse(a, base ++ ",\"master\":\"1\"}"));
    try std.testing.expectError(error.UnexpectedToken, playback.parse(a, base ++ ",\"renderer\":[114,111,97,114]}"));
    try std.testing.expectError(error.UnexpectedToken, playback.parse(a, base ++ ",\"sourceStream\":\"0\"}"));
    try std.testing.expectError(error.InvalidNumber, playback.parse(a, base ++ ",\"sourceStream\":1.5}"));
    try std.testing.expectError(error.UnexpectedToken, playback.parse(a, "{\"driver\":false}"));
    try std.testing.expectError(error.UnexpectedToken, playback.parse(a, "{\"outputBackend\":[]}"));
}

test "AoIP and media selectors independently validate only the requested fields" {
    const playback = @import("desktop_playback.zig");
    const a = std.testing.allocator;
    const text = "\xef\xbb\xbf" ++
        \\{"outputBackend":"asio","driver":0,"aoip":{"mac":"bad"},"aes67":false,"mediaFoundation":{"enabled":true}}
    ;
    try std.testing.expect(!try playback.wantsAoip(a, text));
    try std.testing.expect(try playback.mediaEnabled(a, text));
    try std.testing.expect(try playback.wantsAoip(a, "{\"outputBackend\":\"aoip\",\"mediaFoundation\":1}"));
    try std.testing.expect(!try playback.wantsAoip(a, "{\"driver\":123}"));
    try std.testing.expect(!try playback.mediaEnabled(a, "{\"outputBackend\":false}"));
    try std.testing.expect(!try playback.mediaEnabled(a, "{\"mediaFoundation\":null}"));
    try std.testing.expectError(error.UnknownField, playback.mediaEnabled(a, "{\"mediaFoundation\":{\"typo\":1}}"));
    try std.testing.expectError(error.DuplicateField, playback.mediaEnabled(a, "{\"mediaFoundation\":{\"enabled\":false,\"enabled\":true}}"));
    try std.testing.expectError(error.UnexpectedToken, playback.mediaEnabled(a, "{\"mediaFoundation\":{\"enabled\":\"true\"}}"));
    try std.testing.expectError(error.SyntaxError, playback.mediaEnabled(a, "{\"aoip\":[1,]}"));
    try std.testing.expectError(error.SyntaxError, playback.wantsAoip(a, "{}{}"));
}

test "inactive WASAPI endpoint cannot reject PCM capture on ASIO" {
    var config = valid();
    config.wasapi = wasapi().wasapi;
    config.pcmCapture = .{ .enabled = true, .captureDll = "C:/capture", .ingressDll = "C:/ingress", .inputEndpointId = config.wasapi.?.endpointId };
    try config.validateRuntime();
}

const asioPrefix =
    \\{"bridgeDll":"C:/b","asioDll":"C:/a","driver":"asio:test",
;

test "ASIO timing is local to ASIO and never masks common or native AoIP values" {
    const parse = @import("desktop_playback.zig").parse;
    const a = std.testing.allocator;
    const aoip =
        \\{"outputBackend":"aoip","bridgeDll":"C:/b","clockSync":1,"bufferFrames":"bad","prebufferFrames":null,
        \\ "aoip":{"interfaceIp":"192.0.2.20","mac":"f0d7afd04b1d","prebufferFrames":
    ;
    var parsed = try parse(a, aoip ++ "800}}");
    defer parsed.deinit();
    try std.testing.expect(parsed.value.clockSync and parsed.value.prebufferFrames == 0 and parsed.value.bufferFrames == 0);
    try std.testing.expectEqual(@as(u32, 800), parsed.value.aoip.?.prebufferFrames);
    try std.testing.expectError(error.InvalidAoipConfig, parse(a, aoip ++ "5000}}"));
    try std.testing.expectError(error.UnexpectedToken, parse(a, aoip ++ "800},\"drainTimeoutMs\":\"1\"}"));
    try std.testing.expectError(error.AoipRequires48000, parse(a, aoip ++ "800},\"sampleRate\":96000}"));
    try std.testing.expectError(error.UnexpectedToken, parse(a, asioPrefix ++ "\"clockSync\":1}"));
    try std.testing.expectError(error.InvalidDesktopPlayback, parse(a, asioPrefix ++ "\"bufferFrames\":65537}"));
    try std.testing.expectError(error.InvalidDesktopPlayback, parse(a, asioPrefix ++ "\"prebufferFrames\":48001}"));
}

test "disabled modules retain presence and controls but ignore their own draft payload" {
    const parse = @import("desktop_playback.zig").parse;
    const a = std.testing.allocator;
    const text = asioPrefix ++
        \\"lsac":{"filterFile":42,"gain":"draft","enabled":false},
        \\"wasapiUpmix":{"modelPath":true}, "pcmCapture":{"sourcePid":"bad",
        \\ "browserIdentity":{"leaseMs":false},"routeToOutput":false,"enabled":false}}
    ;
    var parsed = try parse(a, text);
    defer parsed.deinit();
    const config = parsed.value;
    try std.testing.expect(!config.lsac.?.enabled and config.lsac.?.gain == null and config.lsac.?.filterFile == null);
    try std.testing.expect(!config.wasapiUpmix.?.enabled and config.wasapiUpmix.?.modelPath == null);
    try std.testing.expect(!config.pcmCapture.?.enabled and config.pcmCapture.?.sourcePid == 0);
    try std.testing.expect(!config.browserBinding().?.enabled and config.browserBinding().?.leaseMs == 500);
    var active = try parse(a, asioPrefix ++
        \\"sourcePolicy":"unified","pcmCapture":{"captureDll":"C:/c","ingressDll":"C:/i",
        \\ "browserIdentity":{"enabled":false,"nodeExe":42},"enabled":true}}
    );
    defer active.deinit();
    try std.testing.expect(active.value.pcmCapture.?.enabled and !active.value.browserBinding().?.enabled);
}

test "disabled module projection never hides bad switches, active payload or conflicts" {
    const parse = @import("desktop_playback.zig").parse;
    const a = std.testing.allocator;
    inline for (.{ "pcmCapture", "lsac", "wasapiUpmix", "browserIdentity" }, .{ "captureDll", "filterFile", "dllPath", "nodeExe" }) |module, field| {
        const key = asioPrefix ++ "\"" ++ module ++ "\":";
        try std.testing.expectError(error.UnexpectedToken, parse(a, key ++ "false}"));
        try std.testing.expectError(error.UnexpectedToken, parse(a, key ++ "{\"enabled\":\"false\"}}"));
        try std.testing.expectError(error.UnknownField, parse(a, key ++ "{\"enabld\":true}}"));
        try std.testing.expectError(error.UnknownField, parse(a, key ++ "{\"enabled\":false,\"unknown\":true}}"));
        try std.testing.expectError(error.DuplicateField, parse(a, key ++ "{\"enabled\":false,\"enabled\":true}}"));
        try std.testing.expectError(error.UnexpectedToken, parse(a, key ++ "{\"" ++ field ++ "\":false,\"enabled\":true}}"));
    }
    try std.testing.expectError(error.PcmCaptureDisabled, parse(a, asioPrefix ++ "\"pcmCapture\":{\"routeToOutput\":true}}"));
    try std.testing.expectError(error.UnexpectedToken, parse(a, asioPrefix ++ "\"pcmCapture\":{\"routeToOutput\":0}}"));
    try std.testing.expectError(error.BrowserIdentityRequiresPcm, parse(a, asioPrefix ++ "\"pcmCapture\":{\"browserIdentity\":{\"enabled\":true}}}"));
    try std.testing.expectError(error.ConflictingBrowserIdentityConfig, parse(a, asioPrefix ++ "\"browserIdentity\":{},\"pcmCapture\":{\"browserIdentity\":{}}}"));
    try std.testing.expectError(error.ConflictingLsacConfig, parse(a, asioPrefix ++ "\"lsac\":{},\"notebookFilterFile\":\"C:/f\"}"));
}

test "active integer fields accept integral JSON numbers without a double rounding step" {
    const parse = @import("desktop_playback.zig").parse;
    const a = std.testing.allocator;
    var parsed = try parse(a, asioPrefix ++ "\"sourceStream\":0.0,\"bufferFrames\":1e0,\"drainTimeoutMs\":4.294967295e9}");
    defer parsed.deinit();
    try std.testing.expectEqual(@as(u32, 1), parsed.value.bufferFrames);
    try std.testing.expectEqual(std.math.maxInt(u32), parsed.value.drainTimeoutMs);
    try std.testing.expectError(error.InvalidNumber, parse(a, asioPrefix ++ "\"sourceStream\":1.00000000000000001}"));
    try std.testing.expectError(error.Overflow, parse(a, asioPrefix ++ "\"drainTimeoutMs\":4294967296.0}"));
}

test "ambiguous keys are document errors even inside an opaque draft" {
    const playback = @import("desktop_playback.zig");
    const a = std.testing.allocator;
    const dormant = asioPrefix ++ "\"aes67\":{\"flows\":[{\"port\":0,\"p\\u006frt\":5004}]}}";
    try std.testing.expectError(error.DuplicateField, playback.parse(a, dormant));
    try std.testing.expectError(error.DuplicateField, playback.parse(a, asioPrefix ++ "\"lsac\":{\"enabled\":false,\"limiter\":{\"ceiling\":1,\"ceiling\":2}}}"));
    // A selector does not load or rewrite the document.
    try std.testing.expect(!try playback.wantsAoip(a, dormant));
    try std.testing.expect(!try playback.mediaEnabled(a, dormant));
}
