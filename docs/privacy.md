# Privacy notes

What DisplayCaps collects, and who censors it.

## The rule

DisplayCaps collects what the application it is bundled with asks for, and nothing else (the
scope and the opt-ins decide). It leaves censoring to the application, or to icereport for bug
reports: the application decides what leaves the machine. The owner set this rule for all the
Caps libraries on 30 Dec 2026. The redaction below already existed and is unchanged; DisplayCaps
adds no further redaction.

## Snapshots

Two kinds of values are marked sensitive (`Sensitive` in the schema). The application chooses the
policy per kind (`RedactionPolicy`, or `"redact": false` in the C options to export everything in
the clear).

| Kind | Default | `hash` | `mask` | `keep` |
| --- | --- | --- | --- | --- |
| `serial` (EDID serial number or serial string, Mutter's monitor serial) | `hash` | `sha256:<16 hex>` | `redacted` | the value |
| `device_name` (a user-named output) | `mask` | `sha256:<16 hex>` | `redacted` | the value |

`dc_snapshot_report_json` applies the default policy to anything the snapshot kept in the clear,
the same report policy as InputCaps.

### What the hash is

`hash` gives the first 16 hex digits (64 bits) of the SHA-256 of the value alone. It is stable, so
an app finds its per-monitor settings again and DisplayCaps and AudioCaps give the same display the
same key. As facts:

- It is unsalted: the same value gives the same hash on every machine and in every app.
- It is short, and serials are short and structured, so it can be reversed by hashing candidate
  serials until one matches.
- Two reports that show the same hash show the same device.

### The X11 cookie

In an X11 session DisplayCaps reads the `.Xauthority` file to connect, as every X11 program does. The
cookie in it goes to the X server only. It is in no snapshot, report, capture, error or log, and the
memory that held the file is overwritten once the connection is made.

In a set-user-ID program someone could swap that file between the check that the real user may read it and
the opening, as with libXau, so such a program should set `XAUTHORITY` itself or not use DisplayCaps in an
X11 session.

### The sink key

`sink_key` is `<PNP id>-<product hex>-<serial hash>`, or `<PNP id>-<product hex>` when the EDID has
no serial, under every policy. It is the value to store settings under, and AudioCaps derives the
same key for the same EDID.

### Windows container ids

On Windows an endpoint's `correlation` can hold `pnp_container`, the Plug and Play container of its monitor. It is
often derived from the serial number and identifies one unit, so it follows the serials policy: a hash by default,
in the clear only when the app opts out. The same hash in InputCaps and DisplayCaps means the same container.

### CEC device names

`osd_name` (the on-screen name a CEC device reports, for example `TV` or `AVR`) is exported as plain
text under every policy, under the same rule: the library collects it when the app opts in to CEC,
and the app or icereport censors it if needed. The same holds in AudioCaps and InputCaps.

### CEC in a bundle

The CEC query is an opt-in (`cec`) that sends query messages on the HDMI bus. Within one process
DisplayCaps runs one CEC read at a time. AudioCaps and InputCaps can also query CEC, and nothing
keeps three libraries in one process off the same adapter at once. A bundle that links several of
them should turn CEC on in at most one library per probe.

## Captures

`displaycaps capture` saves a system snapshot for bug reports and tests. Its existing redaction is
recorded in each capture's `manifest.json` (it also runs the decode check, which is opt-in
everywhere else: that loads each GPU's driver and can wake a sleeping GPU, and decodes nothing): MAC addresses become pseudo addresses
(`02:` and a number); IPv4, IPv6, the host name and the user name are replaced; serials become
`redacted-serial-1`, … wherever a program printed them, the monitor's description included; UUIDs and PCI
subsystem ids are zeroed; and EDID serials are cleared, in files and in printed hex, with the checksums
fixed. A Windows capture also has its device instance ids and monitor container ids replaced by
numbers, board ids zeroed, and the computer, account and profile folder names replaced in any case.
All numbers count from 1 in every capture, so they link no two captures, and a number in one
library's capture says nothing about the same number in another's. Live snapshots keep the hash, by
which the caps libraries join a monitor to its other devices. Captures made by 1.0 and 1.1 (Linux)
have hashes, and can hold a monitor's serial in the output of Mutter, `xrandr`, `wayland-info` or
`wlr-randr`; make a new one before attaching it in public. The monitor's and the GPU's model stay on Linux
and on Windows, because the report needs them. Before a file goes into the archive it is
searched for what the rules should have caught, and one that still holds something is left out with
the reason. A number that happens to equal a serial of digits stays where its format shows it is a number. `displaycaps import` and `displaycaps check` scan for addresses
that weren't replaced. Anything further, for a capture that leaves the machine, is icereport's to
censor.
