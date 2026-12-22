# Source provenance

[ModerRAS](https://github.com/ModerRAS) contributed the AES67 sender in
[PR #1](https://github.com/BestGreed/NativeSpatialPipe/pull/1). The public
history retains the original commits through `f895635`. The integration
uses public `9e1a01e` as its starting point and takes the AES67 changes
from development revision `2730dbf`. The capture profile from
[PR #3](https://github.com/BestGreed/NativeSpatialPipe/pull/3) remains in place.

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
