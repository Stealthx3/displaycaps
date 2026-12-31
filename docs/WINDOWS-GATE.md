# Gate 10.8: DisplayCaps for Windows

31 December 2026. **Passed:** the owner answered "Yes, it's done" the same day. The hardware checklist is still open and
comes before 1.2 is released; the release needs its own yes.

DisplayCaps now runs on Windows and answers the same questions as on Linux: what a display can show, what Windows and
the graphics card pass on, and where something is lost. All seven work steps of phase 10 are merged. Nothing is
released: 1.2 is a separate decision.

## What was checked, and where

| What | Where | Result |
| --- | --- | --- |
| Lints, tests, package, and the tool alone from Command Prompt and PowerShell | GitHub's Windows machine, on every pull request, and the Windows 11 lab guest | Pass |
| Agrees with Windows' own display settings: resolution, refresh rate, bit depth, HDR off, graphics driver | Lab guest, on its desktop | Pass, after three fixes the first run there led to |
| A watch notices display changes | GitHub's machine and the lab guest, with simulated messages | Pass; no real change |
| A capture for bug reports holds no computer name, account name or device id | Both, by searching a real capture | Pass |
| A Windows capture replays on Linux | GitHub's Linux machine, with the lab guest's capture | Pass |
| Linux results are unchanged | Stored Linux results, on every pull request | Pass |

## What was not checked

The lab guest has one virtual display with one mode, no identification data (EDID), no HDR and no real graphics card.
GitHub's machine is much the same. So these have only been tested with made-up data:

- HDR on and off, and automatic colour management
- a real monitor's identification, its cable link and variable refresh
- plugging a display in and out, and changing the resolution, while an app watches
- two monitors, a laptop's own screen, and a laptop with two graphics cards
- which video formats an NVIDIA, AMD or Intel card can decode
- whether a monitor and its HDMI sound share one Windows device id, which IceCaps wants to use

They are the hardware checklist. For the decoder rows, the only file to send back is a `displaycaps capture`.

## Known limits

- Many laptops call their own screen just "internal", so its cable link stays unknown.
- Whether HDR10+ and Dolby Vision reach the screen is answered "unknown", because Windows doesn't say.
- An app that draws with OpenGL or Vulkan has to say which path it uses. OpenGL has no documented HDR path on Windows.
- There is no monitor control over the cable (DDC/CI) on Windows yet.

## The decision

**Is phase 10 done, with the hardware checklist to be run before 1.2 is released?**

- **Yes (recommended).** The code is complete and does what the available machines can show. The checklist needs your
  hardware, and anything it finds is fixed before 1.2.
- **Not yet.** The gate stays open until the hardware checklist has been run.

Either way, 1.2 isn't released without your separate yes.
