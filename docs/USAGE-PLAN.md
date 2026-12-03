# Usage Plan — DisplayCaps
_Standard: TOKEN-USAGE-OPTIMIZATION-STANDARD v1.3 · Created 2026-11-21 · Modelled on AudioCaps' plan_
_Plan: Claude Max · weekly reset Wednesday ~21:00 Pacific · project share per IceSuite/SUITE-USAGE-PLAN.md_

## Routing (A)
Project default effort (`.claude/settings.json` → `effortLevel`): medium. Planning, reviews and audits `high`; executing planned work `medium`; mechanical steps `low` (§3.1).
| Task type | Tier | Effort | Why |
|---|---|---|---|
| Data model, schema v1, API shape, crate boundaries (task 1.4) | opus (highest tier in this plan) | high | every later phase builds on it; expensive to reverse |
| Link-budget maths design (TMDS/FRL/DP/DSC), path-report algebra, rule engine changes | opus | high | cross-layer reasoning, silent-loss bugs are subtle |
| Copying AudioCaps v1.0.0 code, renames, provenance headers | sonnet | medium | mechanical but must stay faithful; tests catch drift |
| EDID/CTA/DisplayID block parsers | sonnet | medium | spec-driven, oracle- and fuzz-checked; escalate oracle disagreements to opus |
| Backends (sysfs, KMS, Wayland, Mutter, RandR, VA-API, Vulkan) | sonnet | medium | known APIs; escalate passivity or concurrency bugs to opus |
| Rule pack entries, quirk data, fixtures | sonnet | medium | mechanical once the engine exists |
| Docs, changelog, decision-log entries | sonnet | medium | routine writing |
| Lab build/test runs, oracle runs, fuzz triage | haiku | low | report failures only |
| Codebase inventory, dependency/license audit | haiku | low | conclusion only |
| Gate review before each phase hand-off | opus | high | high-stakes, unanchored review |

The main thread runs on whatever model the maintainer picks; work tiered below it is delegated to the agents
below when it is large enough to be worth a brief.

## Agents (B)
| Agent | Model | Effort | Tools | Used for |
|---|---|---|---|---|
| scout | haiku | low | Read, Grep, Glob | locate code, inventory fixtures, audit deps |
| runner | haiku | low | Bash | `scripts/lab.sh run` builds/tests; returns failures only |
| reviewer | opus | high | Read, Grep, Glob, Bash | gate review of a phase diff against its gate |

Defined in `.claude/agents/`. Small lookups stay in the main thread.

## Tools (C)
| Tool | Path | Scope | Replaces |
|---|---|---|---|
| progress | scripts/progress.mjs | shared (verbatim) | hand-written progress page |
| repo-check | scripts/repo-check.mjs | shared (verbatim) | manual repo audits, README progress block, log entries |
| lab | scripts/lab.sh | shared (verbatim, master v1.2; AudioCaps' local `put` addition not taken) | raw virsh/ssh for builds and tests |
| phone-alerts | scripts/phone-alerts.mjs | shared (verbatim) | manual notification setup |
| postmortem | scripts/postmortem.mjs | shared (verbatim) | hand-assembled post-mortem |
| gate | scripts/gate.sh | project (from AudioCaps) | fmt + clippy + test + deny + fuzz build + SPDX + provenance in one lab call |
| scan-history | scripts/scan-history.sh | project (from AudioCaps) | checking git history for IPs, MACs, plan docs, captures, unredacted EDIDs |
| lab-sync-back | scripts/lab-sync-back.sh | project (from AudioCaps) | copying generated files (lockfile, schema, fmt output, goldens) back from the guest |
| oracles | scripts/oracles.sh | project | building and running edid-decode / di-edid-decode in the lab |
| parity | scripts/parity-audiocaps.sh | project | regenerating AudioCaps' sink keys for the shared EDID vectors |
Candidates to watch: capture diffing, fixture redaction check, oracle-diff summariser (phase 2).

## Pacing (D)
| Session | Covers | Size | Checkpoint |
|---|---|---|---|
| P1-S1 | Git, standards, lab VM, workspace, copied code, model + schema, capture, oracles | L | phase 1 gate summary |
| P2 | EDID video parser (split by block family if long) | L ×2 | 2.3 and 2.7 |
| P3–P9 | One or two sessions per phase | M | each gate |
Never two L sessions back to back where limits are tight; Phase 2 is the largest step.
- §6.1: one L or two S/M sessions per 5-hour window; checkpoint (commit, tick the plan, handoff) at about 80% of a window.
- The weekly rules (plan to ~80% of the weekly limit; cut back when over ~70% with more than two days to reset) apply after the owner's 2–9 Dec usage check; budgets are suspended until then.

## Context (E)
- Never read by default: `target/`, `Cargo.lock`, `schema/*.json` (generated), `tests/fixtures/**`, `docs/progress/`, `docs/plan/*.pdf` (diagrams only), the AudioCaps repo outside its `v1.0.0` export in the scratchpad
- On-demand docs: `docs/plan/*`, `docs/standards/*`, `docs/architecture.md`, `docs/LAB.md`
- CLAUDE.md line budget: ~130 (project rules are dense; standards are referenced, not inlined)

## Log
- 2026-11-21 — Plan created from AudioCaps' plan. Task 1.4 (data model and schema v1) runs in the main thread on the top tier.
- 2026-11-21 — Copying the backends/rules/cli/ffi crates was delegated to one sonnet agent (≈290k tokens, 11 min); it worked from a scratchpad export of AudioCaps v1.0.0 and its own lab directory.
- 2026-11-21 — Gate review by the opus reviewer agent (≈100k tokens) found 11 issues, including two the gate scripts couldn't see (passive checker blind to hex paths; device UUID in a fixture). Keep it for every gate.
- 2026-11-21 — Phase 2: three sonnet implementer agents in parallel on disjoint parser files (timing/tables ≈234k tokens, CTA video ≈132k, DisplayID ≈187k), against a layout set in the main thread; integration, sink mapping and the differential harness in the main thread. The differential test found 3 real bugs the agents' own oracle checks missed (VIC 39, CTA-in-DisplayID, VIC 0) and 4 extractor gaps.
- 2026-11-26 — Phase 3 in the main thread (sysfs, KMS, watch, lab checks); one opus gate review (≈84k tokens) found 3 passivity risks the strace check couldn't see (session ≠ DRM master per card, a default KMS poll, a `count_modes = 0` path in the drm crate) and 8 smaller issues; all fixed before the gate. New tool: kms-diff.sh.
- 2026-11-26 — Phase 4 in the main thread (link maths and policy are top-tier work); one opus gate review (≈68k tokens) found 4 high findings (overconfident GPU limits, nvidia-drm name, unknowns turned into guesses, made-up DP results) and 9 smaller; all fixed. New tool: `displaycaps link`.
- 2026-11-26 — Phase 5 in the main thread; one gate review (≈93k tokens) found 3 high findings (wrong joins with 0-based X names, duplicate endpoints, serials in captured descriptions) and 14 smaller; all fixed or logged. New tools: compositor-facts, compositor-diff/-gate/-passive/-watch-check, compositor-oracle.py; the SSH agent refused twice mid-run (maintainer unlocked it).
- 2026-11-26 — Phase 6 in the main thread; one gate review (≈80k tokens) found no FFI faults and 5 medium findings (false driver gaps on missing device permissions, VA result guessed from directories, libva variables read from the wrong environment, a new reader per probe after a timeout, sleeping GPUs woken) and 7 smaller; fixed or logged. Real-hardware check in a podman container on the workstation's NVIDIA GPU (maintainer's one-time OK). New tools: decode-facts, decode-diff.py.
- 2026-11-29 — Phase 6 commit finished (review fixes, GPU models replaced by placeholders) and Phase 7 in the main thread (path algebra and rules are top-tier work); one gate review (≈127k tokens) found 3 high findings (no link check in content queries, SINK_NOT_PRESENT on a sink out of scope, 59.94 Hz CE modes missed) and 13 smaller; all fixed or logged. New tools: probe --content, the analyze fuzz target.
- 2026-11-21 — New tools: oracles.sh, parity-vectors.mjs, parity-audiocaps.sh, check-passive.sh (DRM rules), desktop-session.sh.

- 2026-11-30 — Phases 6 and 7 approved and merged (PRs 1 and 2, via the coordinating session). Phase 8 in the main thread: DDC/CI and CEC readers, one unanchored gate review (1 high, 3 medium, 8 low; all fixed), and two finds outside the review: SystemRoot's /dev guard made the decode layer's live device checks always fail (fixed forward) and the provenance headers cited a commit AudioCaps no longer has (now 24ef6cd). The lab guest's disk filled (old subagent target dirs) and its cloud kernel lacks vivid (standard kernel installed in the guest).

- 2026-11-30 — Phase 8 approved and merged (PR 3). Phase 9 in the main thread: content queries in the C ABI, examples in four languages with an identical-output gate, the consumer guide (mpv and SDL3 names checked against their docs by a fetch subagent), packaging templates, the portable build and the sandbox gate across three guests (desktop for Flatpak; a new Ubuntu guest for the snap). Two library fixes came from the gate. One unanchored gate review.
- 2026-12-03 — adopted v1.3 (effort column, Max-plan pacing, child-task usage block; `effortLevel: medium`; agent frontmatter effort).

## Handoff
Phase 9 at its gate on `feat/phase-9-abi-docs-packaging`: the Linux 1.0 roadmap is complete (41/41). `dc_snapshot_can_show` and `dc_snapshot_best_mode`; `docs/consumers.md` with C, C++, Python and .NET examples (`scripts/gate-examples.sh`) and mpv and SDL3 mappings; `packaging/` templates; `scripts/build-portable.sh` and `scripts/gate-sandbox.sh` (Flatpak on GNOME, Plasma and Sway; strict snap on Ubuntu); a Rust CI workflow. Waits for the maintainer. Releasing 1.0 (tag, release notes, artifacts) is the maintainer's call; Windows and macOS follow on the same core.
