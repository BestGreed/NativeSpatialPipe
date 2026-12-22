# AES67 output

The development build can send a rendered layout to AES67 receivers over RTP.
The sender follows an external PTPv2 grandmaster. It starts and stops with
the playback session. Use the receiver or network controller to check clock
lock, subscriptions and channel assignments.

## Configure playback

1. Open the playback settings and select **AES67**. Start with the
   [7.1.4 unicast example](../modules/zig-scheduler/playback.aes67.example.json)
   or the [9.1.6 multicast example](../modules/zig-scheduler/playback.aes67.16ch.example.json).
   Keep the installed bridge path and replace the example network addresses.
2. Set `sourcePolicy` to `fixed` for one rendered stream or `unified` for
   mixed input. Select the output layout. The sample rate is 48 kHz.
3. Set `aes67.ptp.domain` to the network's PTP domain. For multicast, supply
   the local sending interface's IPv4 address in `srcInterfaceIp` and use a
   different multicast group for each flow. Check any per-flow interface
   overrides when adapting the examples.
4. Match the receiver's format, packet time and RTP ports. Save and start
   a new session. If switching from resident Inferno AoIP, restart FSA first.

## Plan the flows

The default format is L24 with 1 ms packets. L16 and 4 ms packets are also
supported. A session uses up to eight flows. Each flow carries at most eight
channels within a 1440-byte payload. At 4 ms the limit falls to two channels
for L24 or three for L16.

| Layout at 1 ms | Channels per flow | Example destinations |
| --- | --- | --- |
| 7.1.4 | 8 + 4 | Two unicast flows on UDP 5004 and 5006 |
| 9.1.6 | 8 + 8 | Two multicast groups on UDP 5004 |

Flow offsets start at zero and must cover the layout exactly once.
An optional `channelMap` gives the source index for each transmitted channel.
Check this order against the receiver, especially for the 16-channel example.

If startup times out, check that the sending interface can see the PTPv2
grandmaster in the selected domain. For silent channels, check the receiver's
RTP destinations, format and channel map. The backend publishes session
descriptions through SAP/SDP. See the [module interface](../modules/aes67/INTERFACE.md)
for host integration.
