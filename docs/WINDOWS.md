# DisplayCaps for Windows (WS4, release 1.2)

Status: **part of DisplayCaps since 1.2.0.** What it was tested on before the 1.2.0 packages were built is under [Tested before the build](#tested-before-the-build); what came after is in the [release notes](https://github.com/Stealthx3/displaycaps/releases/tag/v1.2.0). The library and the command-line tool build and run on Windows, and
`displaycaps windows-facts` reads the displays. Snapshots list one endpoint per active display, with the sink chain,
host hardware, driver, link and compositor (DWM) layers, and an effective set and path report for each of Windows' presentation paths. Tasks are in [PLAN.md](PLAN.md) (Phase 10).

## What works now

| On Windows | Result |
| --- | --- |
| `displaycaps.exe` | Runs by itself from Command Prompt or PowerShell. The Visual C++ runtime is built in; there is nothing to install |
| `displaycaps windows-facts` | For each active display: name, adapter, connector, resolution, exact refresh rate, bits per channel, signal encoding, whether HDR is on, whether it can be, SDR white level, peak luminance, and whether an EDID was found. Then the sources behind it |
| `displaycaps probe` | A snapshot with the environment (`windows`, the build, AppContainer) and one endpoint per active display, id `win:` and the monitor's Plug and Play instance. The sink chain comes from the EDID (the same parser and sink key as Linux) and host hardware from the DXGI adapter. The link is worked out with the Linux link maths from the signal timing Windows sends; the signal's colour encoding and bit depth come from Windows and are measured, and a DisplayPort link rate stays unknown (it is in the DPCD, as on Linux). The driver layer names the adapter's kernel driver service and its version (SetupAPI); Windows display drivers have no module parameters, so those are `not_exposed`. The driver layer also carries the modes Windows offers (source `os`, exact refresh rates such as 59.940 Hz), apart from the sink chain's modes, which are what the display supports (from the EDID); Windows states no VRR range for a display, so the driver layer's `vrr` is `not_exposed` and the EDID's range stays in the sink chain. KMS is `not_exposed`, the compositor layer is DWM's state, and the decode layer is `not_requested` until the app opts in. Only the layers in scope are read: without the sink chain or the link no EDID is opened, and without the driver layer no driver key |
| `displaycaps sink <edid-file>`, `link`, `replay`, `schema` | As on Linux; they only compute |
| `displaycaps capture`, `import`, `replay` | A capture holds the display facts, masked before they are written: device instance ids become `id1`, `id2`, … (new numbers in every capture), board ids are zeroed, container ids become `container1`, `container2`, …, EDID serials cleared, and the computer's and the user's names replaced. It includes the decode check, which loads each GPU's driver and can wake a sleeping GPU. It replays on every OS |
| `displaycaps.dll` | The same C ABI (ABI 1) and header. In dispatch mode `dc_watch_fd` is an auto-reset event handle cast to `int` |
| `displaycaps watch`, `dc_watch_*` | A watch re-probes when Windows announces a display change (`WM_DISPLAYCHANGE`: resolution or the set of displays) or a device comes or goes (`WM_DEVICECHANGE`), heard by a hidden window, or DXGI's factory goes stale (`IDXGIFactory1::IsCurrent`, Microsoft's sign that an output changed, which covers switching HDR), that is never shown, besides the app's trigger and the timer. The causes are `DisplayChange` and `Hotplug` |
| `--decode`, `dc_*` option `decode_check` | Opt-in: which video profiles each hardware adapter decodes, through Direct3D 11 (DXVA) and Vulkan Video, with bit depths, chroma and size. Nothing is decoded and no decoder is created |

What isn't there: DDC/CI.

## Sources

Everything is read passively. No Direct3D device is created unless the app opts in to the decode check, no mode, colour or HDR setting is changed, and
no output is taken over.

| Fact | Source |
| --- | --- |
| Adapters | `IDXGIFactory1::EnumAdapters1`, `GetDesc1` |
| Desktop colour space, bit depth, chromaticities, luminance | `IDXGIOutput6::GetDesc1` |
| Active paths, source size, connector, exact refresh, timing | `QueryDisplayConfig` (`QDC_ONLY_ACTIVE_PATHS`) |
| Monitor name and device path, Advanced Color state, SDR white level | `DisplayConfigGetDeviceInfo` |
| EDID | SetupAPI: the monitor's `Device Parameters\EDID` in the registry. Snapshots build the sink key from the raw EDID, as on Linux; `windows-facts` clears the serial numbers before printing |
| Monitor container | `CM_Get_DevNode_PropertyW` (`DEVPKEY_Device_ContainerId`), when endpoint identity is in scope |
| Adapter driver: service, version, provider, date | The device the path names, whatever its class. `fallback` in the driver layer means Windows' own Basic Display or Basic Render driver is in use, so no graphics driver for the GPU is. SetupAPI: the display adapter's `SPDRP_SERVICE` and its driver key (`DriverVersion`, `ProviderName`, `DriverDate`); the path's adapter comes from `DisplayConfigGetDeviceInfo` (adapter name) |
| Modes Windows offers | `IDXGIOutput::GetDisplayModeList`, interlaced modes included, one entry per size, rate and scan order. The list is asked for B8G8R8A8 (8 bits) and R10G10B10A2 (10 bits); `windows-facts` notes which formats list each mode, and the snapshot holds the union. Microsoft doesn't document whether the lists can differ; CI prints both counts for the runner's display. A list that grows between the count and the read (`DXGI_ERROR_MORE_DATA`) is read again. A format the output refuses doesn't cost the other's modes: `modes_error` names it and the driver layer is partial. Chosen over `EnumDisplaySettingsEx`, which rounds refresh rates to whole hertz (59.94 Hz reads 59) |
| Decode profiles (opt-in) | A Direct3D 11 device per hardware adapter, which loads its driver and wakes a sleeping GPU: `ID3D11VideoDevice::GetVideoDecoderProfile`, `CheckVideoDecoderFormat`, and `GetVideoDecoderConfigCount` for a list of common sizes. The size given is the largest on that list the driver accepts, as Direct3D 11 has no question for the limit itself |
| Windows build, AppContainer | Registry and `GetTokenInformation` |

A path is joined to its DXGI output by the GDI device name (`\\.\DISPLAY1`), and to its monitor by the
device path's Plug and Play instance ID.

Three points that are easy to get wrong:

- **Advanced Color on isn't HDR on.** Windows also turns it on for automatic colour management on SDR
  displays. HDR counts as on only when the desktop's colour space is PQ (`…_G2084_…`).
- **`allow_tearing` says nothing about the display.** It is DXGI's answer for the system, and a display
  without variable refresh gets it too. Windows has no passive call that states a display's VRR range; the EDID
  gives it.
- **Zero means "not stated"** for bit depth, luminance and chromaticities, so it is reported as unknown.

Limits:

- **Decoder profiles without a name here are left out.** GPU makers have profiles of their own, and newer Windows SDKs
  name more (HEVC 4:2:2, 4:4:4 and 12 bits) than the interface library this is built with. `decode-facts` lists them as `other`.
- **A driver can leave the signal timing unspecified.** Display-only drivers such as Windows' Basic Display have to send a
  marker (`D3DKMDT_FREQUENCY_NOTSPECIFIED`, 4294967294) in place of the pixel and sync rates. `windows-facts` prints what
  Windows sent; everywhere else a marker is "not stated", and the refresh rate comes from the path.
- **A monitor sharing a container with its HDMI audio or USB hub is unverified.** Each endpoint whose monitor
  device has a Plug and Play container carries it as the correlation key `pnp_container` (InputCaps uses the same
  form), so IceCaps can join devices that share it and tell two monitors of one model apart. Whether Windows puts
  a monitor and its HDMI audio in one container is a question for real hardware; it was open when 1.2.0 was built. The computer's own null
  container is never a key. Microsoft documents that the id is often derived from the serial number, so it is
  a sensitive value with the serial kind: the app's redaction policy decides whether the snapshot has it in the
  clear or as a hash, and `windows-facts` always prints the hash.
- **Built-in laptop panels often get no link.** Many drivers report a laptop's own panel only as "internal"
  (`DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL`), which names no interface (eDP, LVDS or DSI), so the link
  layer is `not_exposed` for it. Only a panel reported as embedded DisplayPort gets the DisplayPort link
  maths, and its link rate is still in the DPCD. Whether another passive source tells eDP apart reliably
  (WMI's monitor connection parameters, the EDID's interface field) is a later item; nothing is guessed now.

## Presentation paths

These values are additive in schema 1.2.0. A Windows endpoint gets one effective set for each of them, and none for the Linux paths. Each value describes how an application's frames reach the display, and the effective set (what survives every layer) is worked out per value, as on Linux.

| Value | How the app presents | Effective set |
| --- | --- | --- |
| `dxgi_flip_hdr` | A DXGI flip-model swap chain with an HDR colour space: FP16 scRGB, or R10G10B10A2 with `DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020` (HDR10) | HDR10 and wide colour when Windows HDR is on for the display. When it is off, DWM clips the content to SDR, as Microsoft documents. The set is then SDR, with the finding `HDR_AVAILABLE_NOT_ENABLED`, the code Linux uses for the same case: an HDR sink with the compositor's HDR off |
| `dxgi_flip` | A DXGI flip-model swap chain in sRGB (SDR), windowed or borderless. DWM composes it or flips it directly (independent flip, overlay planes), and the picture is the same either way | SDR. 8 bits while Advanced Color is off, because DWM then composes in 8 bits. With HDR or automatic colour management on it composes in FP16, so a 10-bit swap chain keeps its bits. If Windows doesn't say which, nothing is cut and the set is `partial` |
| `dxgi_exclusive_fullscreen` | Legacy exclusive fullscreen (`SetFullscreenState`) with a flip-model swap chain: the app takes the output and sets the mode itself, like `direct_kms` | HDR only if the app sets an HDR colour space itself, and only with Windows HDR on |
| `gdi` | GDI or blt-model presentation: legacy windows, and DXGI's blt swap effects | SDR, 8 bits. Microsoft documents that HDR formats and colour spaces need the flip model, and are otherwise composed and clipped to SDR |

How the sets are worked out:
- **Another mode switches the whole desktop.** On the composed paths (all but exclusive fullscreen) every mode Windows offers is listed, but the window is shown in the desktop's mode. Using another one means changing the desktop for every window, so a player shouldn't treat 23.976 Hz as simply being there. A recommendation for such a mode has `changes_desktop_mode` set.
- **HDR may have no switch.** Windows can refuse HDR for a display that takes it (an older HDMI port, a KVM, an older GPU, battery power). `hdr_available` in the compositor layer says whether Windows offers it, and `HDR_AVAILABLE_NOT_ENABLED` fires only when it does. Advanced Color alone doesn't settle that: since Windows 11 22H2 an SDR display with automatic colour management supports it too. Newer Windows answers a query that tells them apart (`DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO_2`, declared in the Windows SDK's `wingdi.h` but not described in Microsoft's reference pages). Without it, the EDID has to list HDR10 as well; otherwise the field is unknown with the reason.
- **Modes** are the ones Windows offers (driver layer, source `os`) on every path, as Linux uses KMS' list. The mode the desktop runs is in the compositor layer.
- **The compositor layer** is DWM's state (`CompositorKind` `dwm`): the desktop mode, HDR (a PQ desktop colour space), wide colour, SDR white, bit depth and luminance.
- **Path reports** have the hop `display_driver`, the kernel display driver without KMS (WDDM). Linux keeps `kms_driver`. Past DWM the mode is inferred, because the GPU can scale the desktop to another signal.
- **HDR10+ and Dolby Vision** are left out of the sets, and a content question about them is answered `unknown`: nothing Windows states says whether their dynamic metadata reaches the display.
- **HLG** isn't in the HDR sets: Windows signals HDR as PQ.
- **Not modelled:** a GPU maker's own interface may switch HDR separately in exclusive fullscreen (not verified), and a hybrid laptop, where one GPU draws and another drives the display.
- **Sets are often `partial`:** Windows doesn't say whether variable refresh is on, and a DisplayPort link's rate isn't readable.

### OpenGL and Vulkan

DisplayCaps can't see from outside an app which way it presents, and for OpenGL and Vulkan the documentation doesn't settle it:
- Microsoft documents the DXGI flip and blt models only.
- How an OpenGL (WGL `SwapBuffers`) or Vulkan swap chain reaches DWM is up to the GPU driver. NVIDIA's driver has a "Vulkan/OpenGL present method" setting (native, or layered on a DXGI swap chain). NVAPI's settings header confirms the setting by name, but no NVIDIA document says what each choice does.
- An OpenGL or Vulkan app therefore has to state its path when it asks. DisplayCaps doesn't guess it.

| The app presents with | Path to state |
| --- | --- |
| OpenGL through WGL (`SwapBuffers`) | `gdi`: there is no documented HDR path for WGL on Windows. An app that needs HDR presents through a DXGI swap chain instead (for example by sharing its GL frames with D3D through `WGL_NV_DX_interop2`) and states `dxgi_flip_hdr` |
| Vulkan, SDR swap chain (`VK_COLOR_SPACE_SRGB_NONLINEAR_KHR`) | `dxgi_flip`, if the driver's swap chain is composed like a flip-model one. That depends on the driver, so the app should say which path it relies on |
| Vulkan, HDR colour space (`VK_EXT_swapchain_colorspace`: `HDR10_ST2084` or `EXTENDED_SRGB_LINEAR`) | `dxgi_flip_hdr`: the same colour spaces as DXGI's HDR path, with the same SDR fallback when Windows HDR is off |
| Vulkan exclusive fullscreen (`VK_EXT_full_screen_exclusive`) | `dxgi_exclusive_fullscreen` |

**For IceFin Player (libmpv in Qt Quick through OpenGL):** OpenGL through WGL has no documented HDR path on Windows. HDR needs a DXGI swap chain. Two ways to get one: mpv's own D3D11 output (`--gpu-api=d3d11`, with mpv drawing into its own window), or GL frames shared into a D3D11 flip-model swap chain through `WGL_NV_DX_interop2`. libmpv's render API in Qt Quick draws through OpenGL, so a Qt Quick D3D11 scene alone doesn't change mpv's path. With OpenGL, IceFin Player is on `gdi`, and that path is SDR.

## Next steps

1. Runs on real displays (the [release notes](https://github.com/Stealthx3/displaycaps/releases/tag/v1.2.0) say what has been covered): SDR, HDR10, two monitors, a laptop's built-in panel and a hybrid laptop;
   plugging and unplugging a display and switching HDR during a watch (each should give one event);
   and whether a monitor, its HDMI audio and its USB hub share a `pnp_container`, and two monitors of one model don't.
2. Telling a laptop's eDP panel apart when Windows says only "internal", if a passive source does so reliably.

## Testing on real hardware

`scripts/hardware-test/` is a folder for someone who wants to help: `run-test.cmd` asks simple questions, makes captures
while HDR is switched, a cable is unplugged or a second screen connected, and leaves one file to send back. To hand it
out, `scripts/hardware-test/make-bundle.sh` makes one zip from CI's Windows package. CI runs
it without questions on every pull request.

## Tested before the build

Up to the build of the 1.2.0 packages:

- Unit tests of the facts and the join on every OS, with a made-up HDR TV and SDR monitor.
- GitHub's Windows runner (MSVC): lints, tests, the package, and the CLI alone from Command Prompt and PowerShell.
- The Windows 11 lab guest (MSVC, over SSH): the same checks. Over SSH the process has no interactive desktop, so
  `QueryDisplayConfig` is denied (5) and the endpoint layers report `no_session`.
- The lab guest's signed-in desktop, 31 December 2026, on one virtual display with one mode, no EDID, no HDR and Windows'
  Basic Display adapter: `windows-facts`, `probe`, the decode check, the watch, and a capture that was searched for the
  guest's own names and ids. The capture is a test fixture, so CI replays it on Linux. The guest couldn't show a mode
  change, a link, the presentation paths' sets, a real graphics driver or a decoder list.

A real monitor, HDR in particular, comes after the build, because that test uses the finished package. What it covered is in the
[release notes of 1.2.0](https://github.com/Stealthx3/displaycaps/releases/tag/v1.2.0).
