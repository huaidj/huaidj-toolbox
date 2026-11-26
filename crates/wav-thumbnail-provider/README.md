# WAV embedded-artwork thumbnail provider (experimental)

Rust Windows x64 COM DLL, licensed under the workspace's GPL-3.0-or-later.
It reads an `IStream` without writing the WAV, restores the stream cursor and
retains only the embedded JPEG/PNG. It launches no media process and performs no
network or rekordbox database access. It is not installed automatically by 坏DJ工具箱.

## Current acceptance

The independent native consumer renders all nine controlled WAV variants tested
on 2026-10-12. The current product's JPEG cover matches the comparison image's
pixels. Four malformed or missing-artwork fixtures are rejected. Seven
Rust parser tests pass, including bounded metadata reads that skip PCM.

**Explorer integration is not accepted.** Both `Both` and `Apartment` per-user
registration were tested: Windows' normal thumbnail-only image factory returns
`0x80040154` for all nine WAV variants, and Explorer still displays player icons.
JPEG/MP3/FLAC controls display their artwork. Direct registered COM activation,
`BindToHandler(NULL, BHID_ThumbnailHandler)` and cache extraction with the debug
in-process flag work. Default, required and new-instance surrogate paths fail.
All temporary registrations were restored and read back. These results describe
one Windows host, not universal compatibility. Rekordbox display remains untested.

The 2026-10-13 bounded diagnosis confirms that the system thumbnail broker itself
activates successfully. A 64-bit, medium-integrity `dllhost.exe` was observed;
its direct `ICreateObject` requests for this provider's `IUnknown`, stream and
thumbnail interfaces return `0x80040154`, while local requests succeed. A separate
forwarding diagnostic records class-export entry in the local control but no
entry trace in the failed isolated path. These observations narrow the failure
to isolated provider creation; they do not establish a universal cause or fix.

Do not disable process isolation, replace player associations or advertise this
DLL as a finished Explorer solution. The existing local release candidate has not
been repackaged with this experimental component.

## Supported input and bounds

- Classic RIFF/WAVE with `fmt ` and `data` chunks; skip audio payload by seeking.
- Case-insensitive `id3 `/`ID3 ` chunks before or after audio; ID3v2.2 PIC and
  ID3v2.3/v2.4 APIC. Prefer front cover (type 3), then other cover (type 0).
- JPEG/PNG only; reject external URLs, portraits/icons, invalid lengths and
  dimensions. Unsupported compressed/encrypted/grouped image frames are skipped.
- At most 4 ID3 chunks, 4096 RIFF chunks/ID3 frames, 24 MiB per tag, 20 MiB image,
  8192 pixels per edge and 32 million image pixels. Full WIC decode is still
  required for display; header validation alone is not a decoded-image pass.
- Thumbnail requests 1..1024 pixels, preserve aspect ratio, never upscale.
- RF64 and artwork from online searches or sidecars are not supported here.

## Build and independently test

Use the workspace build entry (target and temporary locations are configurable; see `BUILDING.md`)

```powershell
.\build.cmd test -p huaidj-wav-thumbnail-provider --lib --offline --locked
.\build.cmd build -p huaidj-wav-thumbnail-provider --release --offline --locked
.\tools\windows-thumbnail-provider-test\build.cmd
```

The DLL is `HuaiDJWavThumbnail.dll` under the checkout-specific Cargo release
directory. Native consumer contract:

```text
MixtapeProviderProbe.exe DLL INPUT_WAV NEW_OUTPUT_BMP
```

DLL and new output must be explicit canonical paths under the harness's owned
test root. The checked-in probe and `register.py` read that root from the
`MIXTAPE_THUMBNAIL_ROOT` environment variable (example:
`MIXTAPE_THUMBNAIL_ROOT=D:/mixtape-thumbnails`) and refuse to run with a loud
error when it is unset; input is opened read-only. Existing outputs and reparse paths are refused. JSON reports
initialization, thumbnail and bitmap HRESULTs and COM contract checks. Exit 2
means argument rejection; 3 means harness/load/export/lifecycle failure; 0 means
an observation was produced. **Exit 0 alone does not mean artwork exists**:
inspect `thumbnail_available`, `thumbnail_hresult` and `bitmap_export_hresult`.

## Optional developer registration

`tools/windows-thumbnail-provider/register.py` requires 64-bit Windows Python
3.11+. It supports `preview`, `install` and `restore`; 坏DJ工具箱 never runs it on
startup. Preview changes nothing. Install requires the exact DLL SHA-256 and a
new backup JSON under the owned test root (`MIXTAPE_THUMBNAIL_ROOT`). It changes only this component's HKCU class
and the `.wav` thumbnail hook, preserves the prior hook, and sends Shell an
association-change notification. It does not change HKLM, UserChoice or security
settings. Restore accepts only an exact recorded installation or a recognized
interrupted prefix of this tool's ordered writes. It checks all target keys
before the first write and again before later recovery writes. It restores the
prior hook and removes only this component's keys; an already restored state
requires no registry writes. Repeating a successful CLI restore reuses its exact
SHA-bound receipt and succeeds without rewriting the receipt. This comparison
is not a global registry lock.

```powershell
python tools/windows-thumbnail-provider/register.py preview --dll <OWNED_ROOT>\Component\HuaiDJWavThumbnail.dll --sha256 EXACT_SHA256 --state <OWNED_ROOT>\Run\registration.json
python tools/windows-thumbnail-provider/register.py install --dll <OWNED_ROOT>\Component\HuaiDJWavThumbnail.dll --sha256 EXACT_SHA256 --state <OWNED_ROOT>\Run\registration.json
python tools/windows-thumbnail-provider/register.py restore --state <OWNED_ROOT>\Run\registration.json
```

Install is experimental and can temporarily prevent WAV thumbnails until
restoration. A known partial installation automatically rolls back and records
`FAILED_RESTORED` in `BACKUP.failed.json`; the install command still fails. An
unknown concurrent change records `FAILED_RECOVERY_REQUIRED` and preserves the
backup and changed data. Inspect that readback before recovery. A process killed
between writes can be recovered with the same `restore --state` command, provided
the live keys still match a known owned prefix. Do not delete or move the bound
DLL/backup before restoration.

Run the stdlib recovery regression suite independently of Cargo. It substitutes
an in-memory registry and changes no real Windows settings:

```powershell
python tools/windows-thumbnail-provider/test_register.py
```

Twelve tests cover interrupted writes, original hook/default and auxiliary data,
changed keys and children, changes during recovery, malformed backup scope and
legacy `Both` backups. Four controlled native Windows fault-injection cases also
passed on 2026-10-13, with all target keys independently restored and read back.

## API and research provenance

CLSID `{C8B9A14F-E005-4C2B-B18E-157AC212136C}`; exports `DllGetClassObject` and
`DllCanUnloadNow`; implements `IClassFactory`, `IInitializeWithStream` and
`IThumbnailProvider`. Registration is external; no `DllRegisterServer` export.
Rust `windows`/`windows-core` versions are locked at 0.62.2. The image-header
validator is reused from 坏DJ工具箱's existing identity-cover module.

Implementation uses the documented [Microsoft thumbnail interfaces](https://learn.microsoft.com/en-us/windows/win32/shell/thumbnail-providers).
Registration was compared with Microsoft's [Recipe sample](https://github.com/microsoft/Windows-classic-samples/blob/main/Samples/Win7Samples/winui/shell/appshellintegration/RecipeThumbnailProvider/Dll.cpp)
and the MIT/Apache-2.0 [ArcThumb registry implementation](https://github.com/citrussoda-com/ArcThumb/blob/develop/src/registry.rs).
Those sources were consulted for interface/registration behavior; their source
code was not imported. Existing crate notices remain in the root inventory.
