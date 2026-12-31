# DisplayCaps for Windows (WS4, release 1.2)

Status: **started 30 Dec 2026.** The library and the command-line tool build and run on Windows, and
`displaycaps windows-facts` reads the displays. Snapshots list one endpoint per active display, with the sink chain,
host hardware, driver and link layers. Nothing is released. Tasks are in [PLAN.md](PLAN.md) (Phase 10).

## What works now

| On Windows | Result |
| --- | --- |
| `displaycaps.exe` | Runs by itself from Command Prompt or PowerShell. The Visual C++ runtime is built in; there is nothing to install |
| `displaycaps windows-facts` | For each active display: name, adapter, connector, resolution, exact refresh rate, bits per channel, signal encoding, whether HDR is on, whether it can be, SDR white level, peak luminance, and whether an EDID was found. Then the sources behind it |
| `displaycaps probe` | A snapshot with the environment (`windows`, the build, AppContainer) and one endpoint per active display, id `win:` and the monitor's Plug and Play instance. The sink chain comes from the EDID (the same parser and sink key as Linux) and host hardware from the DXGI adapter. The link is worked out with the Linux link maths from the signal timing Windows sends; the signal's colour encoding and bit depth come from Windows and are measured, and a DisplayPort link rate stays unknown (it is in the DPCD, as on Linux). The driver layer names the adapter's kernel driver service and its version (SetupAPI); Windows display drivers have no module parameters, so those are `not_exposed`. The driver layer also carries the modes Windows offers (source `os`, exact refresh rates such as 59.940 Hz), apart from the sink chain's modes, which are what the display supports (from the EDID); Windows states no VRR range for a display, so the driver layer's `vrr` is `not_exposed` and the EDID's range stays in the sink chain. KMS is `not_exposed`, and the compositor and decode layers aren't read yet. Only the layers in scope are read: without the sink chain or the link no EDID is opened, and without the driver layer no driver key |
| `displaycaps sink <edid-file>`, `link`, `replay`, `schema` | As on Linux; they only compute |
| `displaycaps.dll` | The same C ABI (ABI 1) and header. In dispatch mode `dc_watch_fd` is an auto-reset event handle cast to `int` |
| `displaycaps watch`, `dc_watch_*` | A watch re-probes when Windows announces a display change (`WM_DISPLAYCHANGE`: resolution or the set of displays) or a device comes or goes (`WM_DEVICECHANGE`), heard by a hidden window, or DXGI's factory goes stale (`IDXGIFactory1::IsCurrent`, Microsoft's sign that an output changed, which covers switching HDR), that is never shown, besides the app's trigger and the timer. The causes are `DisplayChange` and `Hotplug` |
| Vulkan Video (`--decode`) | The Vulkan reader builds on Windows; the decode layer isn't attached there yet |

What isn't there: the compositor (DWM) and decode layers and presentation paths in snapshots, `displaycaps capture`, DDC/CI, and decode through DXVA.

## Sources

Everything is read passively. No Direct3D device is created, no mode, colour or HDR setting is changed, and
no output is taken over.

| Fact | Source |
| --- | --- |
| Adapters | `IDXGIFactory1::EnumAdapters1`, `GetDesc1` |
| Desktop colour space, bit depth, chromaticities, luminance | `IDXGIOutput6::GetDesc1` |
| Active paths, source size, connector, exact refresh, timing | `QueryDisplayConfig` (`QDC_ONLY_ACTIVE_PATHS`) |
| Monitor name and device path, Advanced Color state, SDR white level | `DisplayConfigGetDeviceInfo` |
| EDID | SetupAPI: the monitor's `Device Parameters\EDID` in the registry. Snapshots build the sink key from the raw EDID, as on Linux; `windows-facts` clears the serial numbers before printing |
| Adapter driver: service, version, provider, date | SetupAPI: the display adapter's `SPDRP_SERVICE` and its driver key (`DriverVersion`, `ProviderName`, `DriverDate`); the path's adapter comes from `DisplayConfigGetDeviceInfo` (adapter name) |
| Modes Windows offers | `IDXGIOutput::GetDisplayModeList`, interlaced modes included, one entry per size, rate and scan order. The list is asked for B8G8R8A8 (8 bits) and R10G10B10A2 (10 bits); `windows-facts` notes which formats list each mode, and the snapshot holds the union. Microsoft doesn't document whether the lists can differ; CI prints both counts for the runner's display. A list that grows between the count and the read (`DXGI_ERROR_MORE_DATA`) is read again. Chosen over `EnumDisplaySettingsEx`, which rounds refresh rates to whole hertz (59.94 Hz reads 59) |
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

- **Built-in laptop panels often get no link.** Many drivers report a laptop's own panel only as "internal"
  (`DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL`), which names no interface (eDP, LVDS or DSI), so the link
  layer is `not_exposed` for it. Only a panel reported as embedded DisplayPort gets the DisplayPort link
  maths, and its link rate is still in the DPCD. Whether another passive source tells eDP apart reliably
  (WMI's monitor connection parameters, the EDID's interface field) is a later item; nothing is guessed now.

## Next steps

1. The desktop compositor's
   layer (DWM) and Windows' presentation paths need new schema values; the Linux ones don't fit.
2. `displaycaps capture`, with redaction, and Windows fixtures that replay on every OS.
3. Decode through DXVA, opt-in.
4. A run on real displays: SDR, HDR10, two monitors, a laptop's built-in panel and a hybrid laptop;
   plugging and unplugging a display and switching HDR during a watch (each should give one event).
5. Telling a laptop's eDP panel apart when Windows says only "internal", if a passive source does so reliably.

## Tested so far

- Unit tests of the facts and the join on every OS, with a made-up HDR TV and SDR monitor.
- GitHub's Windows runner (MSVC): lints, tests, the package, and the CLI alone from Command Prompt and PowerShell.
- The Windows 11 lab guest (MSVC, over SSH): the same checks. Over SSH the process has no interactive desktop, so
  `QueryDisplayConfig` is denied (5) and the endpoint layers report `no_session`; the live reader still needs a run
  from a signed-in session.
- **Not tested: a real monitor on Windows**, HDR in particular.
