# Privacy notes

What DisplayCaps exports that could identify a person or a machine, and how it is redacted. The
same notes, for their own data, are in AudioCaps and InputCaps.

## Snapshots

A snapshot holds facts about displays, GPUs and the session. Two kinds of values are marked
sensitive (`Sensitive` in the schema). The application chooses the policy per kind
(`RedactionPolicy`, or `"redact": false` in the C options to export everything in the clear).

| Kind | Default | `hash` | `mask` | `keep` |
| --- | --- | --- | --- | --- |
| `serial` (EDID serial number or serial string, Mutter's monitor serial) | `hash` | `sha256:<16 hex>` | `redacted` | the value |
| `device_name` (a user-named output) | `mask` | `sha256:<16 hex>` | `redacted` | the value |

### The stable hash

`hash` gives the first 16 hex digits (64 bits) of the SHA-256 of the value alone. The point is
stability: an app finds its per-monitor settings again, and DisplayCaps and AudioCaps give the
same display the same key. You should know what that costs:

- **Unsalted.** The hash is the same on every machine and in every app. Two public reports that
  show the same hash show the same device.
- **Short and reversible by guessing.** Serials are short and structured (often a few digits or
  a date-based pattern), so someone who knows the model can hash candidate serials until one
  matches.
- **Not a secret.** Treat a hashed serial like a model name: fine to keep locally, but not
  anonymous.

### The sink key

`sink_key` is `<PNP id>-<product hex>-<serial hash>`, or `<PNP id>-<product hex>` when the EDID
has no serial. It is the value to store settings under.

- Under `hash` and `keep` it keeps the serial's hash, so two monitors of one model get two keys.
- Under `mask` (for serials) it leaves the hash out too, and becomes `<PNP id>-<product hex>`.
  An app that publishes reports should use `mask`, and must accept that two monitors of one model
  then share a key.

### CEC device names

`osd_name` (the on-screen name a CEC device reports, for example `TV` or `AVR`) is exported as
plain text under every policy. The owner decided this on 30 Dec 2026: these names are the
device's own label, usually the maker's default, not something that identifies a person. The
same holds in AudioCaps and InputCaps. A device whose user has renamed it shows that name.

### CEC in a bundle

The CEC query is an opt-in (`cec`) that sends query messages on the HDMI bus. Within one process
DisplayCaps runs one CEC read at a time. AudioCaps and InputCaps can also query CEC, and nothing
keeps three libraries in one process off the same adapter at once. A bundle that links several
of them should turn CEC on in at most one library per probe.

## Captures

`displaycaps capture` saves a system snapshot for bug reports and tests. It is redacted before
anything is written, and the rules are recorded in the capture's `manifest.json`:

- MAC addresses become documentation addresses `00:00:5E:00:53:xx` (RFC 7042), numbered in the
  order they first appear in that capture. One device keeps one number within a capture, and
  nothing links one capture to the next.
- Values under JSON keys containing `serial` become `redacted-serial-<n>`, numbered the same way.
- IPv4 (except loopback) and IPv6 addresses, the host name and the user name are replaced, and
  email addresses become `redacted-email`. A dotted number after a `…version` key is a version
  and is kept.
- UUIDs are zeroed, and PCI subsystem (board) ids are zeroed or not collected.
- EDID serial numbers, serial descriptors and DisplayID product serials are cleared, and the
  checksums fixed. DMI serials, the product UUID and USB serial attributes are never collected.

`displaycaps import` and `displaycaps check` scan a capture before it becomes a fixture. Any
hardware address outside the documentation range, non-loopback IPv4 address, email address or
non-zero PCI subsystem id fails the check.
