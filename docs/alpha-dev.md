# Source provenance

[ModerRAS](https://github.com/ModerRAS) contributed the AES67 sender in
[PR #1](https://github.com/BestGreed/NativeSpatialPipe/pull/1). The public
history retains the original commits through `f895635`. The original integration
started at public `9e1a01e` and incorporated development revision `2730dbf`.
The capture profile from [PR #3](https://github.com/BestGreed/NativeSpatialPipe/pull/3)
remains in place.

The next update builds on public `e5a0fe9` and takes the shared changes from
development revision `33441de`. It separates output drafts in the editor,
keeps inherited settings out of the saved flow overrides and makes AES67
startup cancellable. See the [playback guide](user-guide.md#playback-configuration)
and [sender interface](../modules/aes67/INTERFACE.md).

The [source manifest](core-source-manifest.json) records each shipped file's
SHA-256 after normalizing CRLF to LF. For shared implementation files,
`sourcePath` and `sourceSha256` identify the input before public adaptations.
A file's own `sourceRevision` overrides the default revision. The three
unchanged PCM capture files with that override retain their earlier source
baseline. Development revisions may be unavailable in the public repository.

Public guides and CI are maintained in this repository. Endpoint preparation
uses the Windows-native path. Extra AudioSrv enumeration stays outside the
public build and menus.

See [development](development.md), [CI scope](ci.md),
[release preparation](release.md) and [license scope](../LICENSING.md).
