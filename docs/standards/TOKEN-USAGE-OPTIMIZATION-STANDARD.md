# Token & Usage Optimization Standard (v1.3)

> **Instruction to Claude:** If this file is in a project, the project needs a **usage optimization plan**
> before substantive work begins. Run the planning phase in §2, write the plan to `docs/USAGE-PLAN.md`,
> and follow it for the rest of the project. Nobody has to ask again. If `docs/USAGE-PLAN.md` already
> exists, read it at the start of each session and work to it instead of re-planning. The standard binds
> every child task the project starts (agents, sessions, scheduled tasks): pass it down per §4.1.

---

## 1. What it is

A short, mandatory planning phase that decides **how** the project will spend tokens and usage before it
spends them. It produces one file, `docs/USAGE-PLAN.md`, covering five areas:

| # | Area | Question it answers |
|---|---|---|
| A | Model designation & effort | Which model tier and effort level does each kind of task get? |
| B | Spin-off agents | What gets delegated to subagents, and what stays in the main thread? |
| C | Static tooling | Which repeated tasks become scripts instead of fresh reasoning each time? |
| D | Usage pacing | How is work spread across sessions, limits and cache windows? |
| E | Context narrowing | What does each step actually need to see, and how is the rest kept out? |

The goal is not minimum spend at any cost. It is **the right model, on the right context, doing work
that can't be done more cheaply** — with quality held constant.

## 2. Planning phase (what Claude does, once per project)

1. **Inventory the work.** Read the project brief / `CLAUDE.md` / plan file (`docs/PLAN.md` if the
   Progress Bar Standard is also present). List the task *types* the project contains, not every task
   (e.g. "scaffold", "bulk file edits", "architecture decisions", "test runs", "content generation").
2. **Assign tiers and effort (§3, §3.1).** Put every task type into the routing table with its model tier
   and its default effort level.
3. **Decide delegation (§4).** Mark which task types run as subagents and define those agents, with the
   usage block from §4.1 in each agent file.
4. **Find repeatables (§5).** Flag any task type expected to happen ≥3 times, in this project or across
   projects, and decide whether it becomes a script.
5. **Set pacing (§6, §6.1).** Group work into sessions with an estimated weight and a checkpoint, sized
   to the Max plan's 5-hour windows and weekly limit.
6. **Set context rules (§7).** Write the read/ignore rules and the lean `CLAUDE.md`.
7. **Write `docs/USAGE-PLAN.md`** using the template in §9. Keep it under ~150 lines.
8. **Tell the user** in 3–5 lines: the tier split, agents created, tools planned, and any decision that
   needs their input (e.g. whether to use the top tier at all). Then begin the project.

Keep the planning phase itself cheap: it should take one short pass, not a research project. If the
project is small (≈ one session of work), write a 10-line plan and move on.

## 3. Model designation (A)

Route by **what the task demands**, not by habit. Default every task to the cheapest tier that will do it
correctly on the first try; a failed cheap attempt plus a retry costs more than one correct mid-tier run.

| Tier | Alias | Use for | Don't use for |
|---|---|---|---|
| Light | `haiku` | File search/inventory, renames, formatting, boilerplate from a clear template, log/grep triage, summarizing tool output, simple data transforms, running and reporting tests | Anything with ambiguous requirements or cross-file reasoning |
| Standard | `sonnet` | Most implementation: features, bug fixes with a known cause, refactors within a module, writing tests, docs, routine reviews | Novel architecture, subtle concurrency/security bugs |
| Heavy | `opus` | Architecture and data-model decisions, multi-module refactors, hard debugging, security-sensitive code, writing the plan itself, final review of high-stakes work | Mechanical or repetitive work |
| Frontier | Fable (top tier on Max) | Only when Heavy has demonstrably failed or the task is explicitly research-grade. Requires a note in the plan explaining why; it draws on its own weekly limit (§6.1). | Anything routine |

Rules:
- **Write the routing table per project** in `USAGE-PLAN.md` (task type → tier → reason). One line each.
- **Pin tiers in agent definitions**, not in memory: `.claude/agents/<name>.md` frontmatter `model: haiku`
  / `sonnet` / `opus` / `inherit`. Use aliases, not dated model IDs, so the plan survives model updates.
- **Escalate, don't start high.** If a Standard-tier attempt fails twice on the same problem, slide its
  effort up first (§3.1); if it then fails twice more at the raised effort, escalate that task to Heavy
  and record it in the plan's log. If a task type keeps escalating, re-tier it.
- **De-escalate after decisions.** Once the Heavy tier has made the design call, implementation of that
  design drops back to Standard.
- The main thread's model is the user's choice. Don't switch it silently; recommend a switch when a
  phase's work clearly sits in another tier.

### 3.1 Effort level (sliding scale)

Tier picks the model; **effort** sets how hard that model works on each step (how much it reasons, how
thoroughly it checks). They are set independently: a Light-tier lookup runs at low effort, a Heavy-tier
design review at high. Every task gets both.

**Defaults by kind of work:**

| Kind of work | Effort | Examples |
|---|---|---|
| Evaluation & planning | `high` | Scoping, design, planning, reviews and audits, root-cause analysis |
| Executing planned tasks | `medium` | Building a feature to an agreed design, writing tests to a plan, docs to an outline |
| Mechanical steps | `low` | Lookups, renames, formatting, running a command and reporting the result |

**Slide up one level** (`low` → `medium` → `high` → `xhigh` where the model offers it) when:
- a step **fails twice**;
- the task **turns out to be ambiguous** (requirements unclear, conflicting, or bigger than planned);
- there is **risk** to data, security, money, or anything irreversible (deletes, migrations, credentials,
  payments, force-pushes, production changes).

**Slide back down** to the default once the trigger has passed: the fix has landed, the ambiguity is
resolved and written into the plan, or the risky step is done and verified.

Rules:
- **One level per trigger.** A second trigger while already raised may slide one more level. `max` is
  never a default; reaching it needs a one-line reason in the plan's log.
- **Slide effort before tier.** A higher effort is cheaper than a heavier model; the tier escalation rule
  in §3 applies only after the effort slide has been tried.
- **Log every slide** (up and down) in the plan's log with the trigger, one line each.
- **Re-default, don't drift.** If a task type keeps sliding up, change its default in the routing table
  instead of sliding every time.

**Applying it in Claude Code:**
- **Project default:** set `"effortLevel": "medium"` in the project's `.claude/settings.json` — execution
  is the bulk of most projects. `max` doesn't persist in settings; it is session-only.
- **`/effort` reminders:** Claude can't change the session's effort itself. When the session moves into a
  phase with a different level (planning or review → `high`, execution → `medium`, a run of mechanical
  steps → `low`) or a slide trigger hits, Claude tells the user in one line, e.g.
  "Planning phase — run `/effort high`." The user switches it.
- **Subagent frontmatter:** pin a default in each `.claude/agents/<name>.md` with `effort:` next to
  `model:` (e.g. `model: haiku` + `effort: low` for `scout`). See §4 for the starter set.
- **Spawned agents:** pass the `effort` parameter on the agent spawn when that run's level differs from
  the agent's default (a slide trigger, or an agent with no frontmatter level). This standard counts as
  the explicit instruction to set it.
- **Never set `CLAUDE_CODE_EFFORT_LEVEL`.** It overrides everything — `/effort`, settings, frontmatter and
  spawn parameters — so the scale stops working. If it is exported in a shell profile or set in a
  settings `env` block, remove it and tell the user.

**Applying it in Cowork:**
- Set the `effort` parameter on each agent spawn per the table and slide rules above; this standard
  counts as the explicit instruction to set it. Forked agents ignore it and run at the main thread's
  level, so use a non-fork agent when a different level is needed.
- The main thread's effort is the user's setting. Don't treat it as switchable; recommend a change in
  one line when a phase clearly calls for a different level.

**Recording it:** the routing and agent tables in `docs/USAGE-PLAN.md` carry an **Effort** column next to
the model for every task type and agent (template in §9), and slides go in its log.

## 4. Spin-off agents (B)

Subagents keep large tool output out of the main context and can run in parallel. They also cost a
fresh context, a brief, and a lossy summary on return. Delegate only when that trade wins.

**Delegate when:**
- The task reads many files but only the **conclusion** matters (codebase sweeps, "where is X used",
  dependency audits).
- Tasks are **independent and parallel** (e.g. three unrelated modules to scaffold) — launch them in
  one message.
- The task is **mechanical and well-specified** and can run on a cheaper tier than the main thread.
- An **unanchored review** is wanted: give the reviewer the code, not your conclusion.

**Keep in the main thread when:**
- It's a handful of tool calls or a lookup whose target is already known.
- Each finding shapes the next step (iterative debugging, design work).
- The result has to be understood in detail, not summarized.

Rules:
- **Define reusable agents as files** in `.claude/agents/` with a narrow tool list, a pinned model and a
  pinned effort (§3.1). Starter set for most projects:
  - `scout` — read-only search/inventory, `model: haiku`, `effort: low`, tools: Read, Grep, Glob.
  - `implementer` — scoped edits to named files, `model: sonnet`, `effort: medium`.
  - `reviewer` — read-only review of a diff against stated requirements, `model: opus` for high-stakes
    work, `sonnet` otherwise; `effort: high`.
  - `runner` — runs tests/builds and returns only failures, `model: haiku`, `effort: low`.
- **Brief like a peer.** Every delegation states: goal, files/paths in scope, what's already ruled out,
  output format, and a length cap on the return ("≤ 20 lines; file:line refs, no code dumps").
- **Narrow scope beats big scope.** Three tight agents beat one agent told to "look at everything".
- **Don't duplicate.** Once delegated, wait for the result; don't also do the work in the main thread.
- **No agent fan-out for its own sake.** If the plan shows more than ~5 parallel agents in one step,
  justify it in the plan.

### 4.1 Child tasks inherit this standard

When a project includes this file, **every task it starts is bound by it too**: subagents, spawned or
forked agents, parallel or background sessions, worktree sessions, scheduled tasks, and any agent those
start in turn. A child must not be the place where the plan stops applying.

Don't rely on a child seeing this file or the plan on its own — many start with a fresh context. The
parent carries the rules down:

- **Every brief includes the usage block below**, filled in from `docs/USAGE-PLAN.md`. It replaces
  pasting this standard or the whole plan (§7: scope instructions to the task).
- **Set model and effort on the child itself**, not just in the brief: `model:` and `effort:` in
  `.claude/agents/<name>.md`, or the `model` and `effort` parameters on the spawn (Claude Code and
  Cowork). Values come from the routing table; slides follow §3.1.
- **Agent definition files carry the rules.** Each `.claude/agents/<name>.md` body ends with the usage
  block's standing lines (scope, return format, no further spawning, stay on the plan), so the agent
  follows them even when spawned with a thin brief.
- **Forks** inherit the parent's context, and with it this standard, but also the parent's model and
  effort. Use a non-fork agent when the step needs a different tier or level.
- **Separate sessions** (parallel or background sessions, worktrees, agent teams) start by reading
  `docs/USAGE-PLAN.md`, as §8 requires of any session.
- **Scheduled tasks** start a fresh session with no memory of the project. Their prompt names this
  standard and `docs/USAGE-PLAN.md` by path, sets the lowest viable tier and effort, and asks for a
  one-line summary (§6).
- **Grandchildren.** A child spawns agents of its own only if its brief allows it; when it does, it
  passes the same usage block down with its own scope filled in. Default depth is one level.
- **Children don't re-plan and don't edit the plan.** They report back instead; the parent logs slides,
  escalations and tool candidates in `docs/USAGE-PLAN.md`, so there are no competing writes.
- **Children spend the same budget.** Every child draws on the same Max plan limits (§6.1). The parent
  counts its fan-out when sizing a session, and children never use API keys or usage credits.

**Usage block** (copy into every brief, fill in the `<…>` parts):

```text
Usage rules — TOKEN-USAGE-OPTIMIZATION-STANDARD v1.3, per the parent's docs/USAGE-PLAN.md:
- Model: <tier>. Effort: <level>. Slide effort up one level only if a step fails twice, the task turns
  out ambiguous, or there's risk to data, security, money or anything irreversible; say so in your return.
- Scope: <paths>. Never read: <ignore list>. Search before reading; read line ranges, not whole files.
- Return: at most <N> lines, file:line refs, no dumps. Last line:
  "usage: <model>/<effort> · slides: <none | what and why> · tool candidates: <none | …>"
- Spawn no agents of your own<, unless: …>. If allowed, pass these rules down with your own scope.
- Don't edit docs/USAGE-PLAN.md; the parent logs what you report.
- Stay on the Max plan: no API keys, no usage credits, no paid prompts.
```

## 5. Static tooling (C)

Any reasoning the model does the same way more than twice is a script waiting to be written. A script
costs tokens once; re-deriving the same steps costs tokens every time and drifts.

**Make it a tool when** a task is:
- repeated ≥3 times in this project, **or** likely to recur in other projects;
- deterministic (same input → same output);
- currently done by reading/pasting large output and reasoning over it (parsing logs, diffing configs,
  generating boilerplate, validating file formats, counting/aggregating data).

Rules:
- **Project-local tools** go in `scripts/` with a one-line usage comment at the top and a one-line entry
  in `docs/USAGE-PLAN.md` → *Tools*. Prefer the language already used by the project; otherwise Node
  (`.mjs`) or Python with no unusual dependencies.
- **Cross-project tools** are promoted to the shared assets folder (the folder this file came from) as
  `tools/<name>/` with a `README.md`, and referenced by path from each project. Promote a tool when a
  second project needs it — not speculatively.
- **Tools return small output.** Design them to print a summary and only the lines that need attention
  (e.g. `12 passed, 2 failed:` then the two failures), never full dumps. Add `--json` if another tool
  will consume it.
- **Freeze, don't fork.** Once a tool is shared, copy it verbatim into projects (as the Progress Bar
  Standard does with `progress.mjs`). Improvements go back to the shared copy with a version bump.
- **Skills for procedures, scripts for computation.** If the repeated thing is a *procedure with
  judgment* (a review checklist, a release routine), write it as a skill or a standard `.md` like this
  one. If it's computation, write a script.
- During the project, whenever Claude notices itself repeating a pattern a third time, it stops, writes
  the tool, and logs it — that counts as part of the task, not a detour.

## 6. Usage pacing (D)

Spend evenly and predictably rather than in bursts that hit limits mid-task.

Rules:
- **Size sessions to phases.** Each session in the plan covers a coherent chunk with a clear end state
  and a checkpoint (commit + plan tick). Estimate each as **S / M / L** by expected tool calls and
  files touched. Avoid back-to-back L sessions where limits are tight.
- **Front-load the cheap, back-load the expensive.** Inventory, scaffolding and tooling (Light/Standard)
  come first; Heavy-tier design work is concentrated in a few deliberate sessions, not sprinkled
  throughout.
- **Checkpoint before limits.** At a natural stopping point — or when a session is getting long — commit,
  tick the plan, and write a 3–5 line *handoff note* at the bottom of `USAGE-PLAN.md` (what's done,
  what's next, open questions). A new session starts from that note, not from re-reading the repo.
- **Batch over drip.** Group related edits into one pass; send independent tool calls together; run the
  test suite once after a batch of changes, not after each line.
- **Respect cache windows.** Keep a working session continuous rather than leaving long idle gaps
  mid-task, and keep stable content (`CLAUDE.md`, standards, system context) unchanged during a session
  so it stays cached. For API-driven workloads, use prompt caching for stable prefixes and the Batch API
  for non-urgent bulk jobs.
- **Long-running or unattended work** (scheduled tasks, bulk generation) runs on the lowest viable tier
  and reports a one-line summary, not a narrative.
- **Measure.** At each checkpoint, note rough usage (`/status` in Claude Code, or Settings > Usage; `/cost`
  only applies to API-key billing) against the estimate. If a session type consistently runs over,
  re-tier, delegate, or tool it.

### 6.1 Plan budget: Claude Max

All projects run on the user's **Claude Max** subscription ($100/month). Pace against its limits, not
against an open-ended token budget. Plan facts below were checked on 2026-12-03 against
support.claude.com and claude.com/pricing; re-check them when the plan changes or Anthropic announces a
limit change, and bump this standard's version when you update them.

**What the plan gives:**

| Limit | What it means for pacing |
|---|---|
| **5-hour limit** — 5× Pro's usage per window | The unit of a working session. Size sessions to fit one window. |
| **Weekly limit** — 5× Pro's usage per week, all models, fixed reset time per account | The real budget. Spread project work across the week. |
| **Fable weekly limit** — Fable can use up to half the weekly limit, and uses it faster | The Frontier tier has its own ceiling. Spend it deliberately. |
| **One shared pool** — claude.ai chat, Cowork, Claude Code (terminal and IDE) all count together | Project work competes with everything else the user does in Claude. |

**Budget rules:**
- **Session = one 5-hour window.** Plan at most one **L** session, or two **S/M** sessions, per window.
  When `/status` (or Settings > Usage) shows the window about 80% used, checkpoint: commit, tick the
  plan, write the handoff note. Don't start a new L task late in a window.
- **Weekly headroom.** Plan project work to about 80% of the weekly limit; the rest belongs to the user's
  other use of Claude. Record the account's weekly reset day and time (from Settings > Usage) in the plan
  and schedule Heavy-tier and high-effort sessions early in the week, not just before a reset.
- **When the week runs tight** (over ~70% used with more than two days to reset), cut usage with the
  levers in this standard: drop task types a tier, delegate reads to low-effort Light-tier agents, turn
  repeated steps into tools, and defer Heavy sessions. Never cut by skipping an effort slide-up that a
  risk trigger calls for (§3.1).
- **Fable (Frontier tier)** is used only under the §3 Frontier rule, with the reason in the plan's log,
  and never for unattended or bulk work. If a project would need more than a small share of the Fable
  limit, ask the user first.
- **Stay inside the plan.** Usage credits and API credits are billed at standard API rates. Don't
  accept an API-credit prompt or turn on usage credits without the user's explicit yes; when a limit is
  reached, checkpoint and tell the user when it resets. (If a limit hits mid-step, Claude Code may
  finish that step with a small wrap-up allowance; don't count on it, checkpoint first.)
- **Never set `ANTHROPIC_API_KEY`** in a project or shell where Claude Code runs on the subscription. If
  it is set, Claude Code uses that key instead of the plan and bills API rates. If you find it set, tell
  the user.
- **The plan's monthly API credits** ($100/month) can't be spent in Claude Code or the Claude apps.
  They're for API-driven workloads (scripts, batch jobs) only; use them there with prompt caching and
  the Batch API (§6).
- **Peak hours:** Claude Code on Max no longer has a peak-hour limit reduction, so don't reschedule
  Claude Code work around time of day.

## 7. Context narrowing (E)

Every token in context is paid for on every turn that follows. Keep the working set to what the current
step needs.

Rules:
- **Lean `CLAUDE.md`.** ≤ ~60 lines: what the project is, how to build/test, conventions, and pointers
  (paths) to longer docs. Long reference material lives in separate files read *on demand*.
- **Search before reading.** Grep/Glob to locate, then read the relevant **line range** — not whole
  files. Never read generated, vendored or minified files unless the task is about them.
- **Ignore list.** Record in the plan the paths that are never read by default (e.g. `node_modules/`,
  `dist/`, `build/`, lockfiles, large fixtures, media, logs) and enforce with deny rules in
  `.claude/settings.json` where the tool supports it.
- **Delegate dumps.** Anything that would bring back hundreds of lines (full test logs, large diffs,
  directory trees) goes through a subagent or a tool that summarizes (§4, §5).
- **Reset between phases.** Start a new session (or clear/compact) when moving to an unrelated phase;
  carry state through the handoff note and the plan file, not through conversation history.
- **Don't re-read what you just wrote.** Trust successful edits; verify by running, not by re-reading.
- **Scope instructions to the task.** When briefing an agent, include only the files and facts it needs;
  don't paste the whole plan.
- **Prune standards.** Only standards that apply to the current project should sit in it. Remove ones
  that don't.

## 8. Ongoing obligations (every session after planning)

1. Read `docs/USAGE-PLAN.md` (especially the latest handoff note) before starting work.
2. Route tasks per the tier and effort table; use the defined agents and tools. Slide effort per §3.1,
   remind the user to run `/effort` when the phase changes, and log every slide.
3. Give every child task the §4.1 usage block and set its model and effort; log what children report.
4. When a task type is re-tiered, a new agent is defined, or a new tool is written, update the plan in
   the same commit.
5. At each checkpoint, append a handoff note and a one-line usage observation (share of the 5-hour
   window and of the weekly limit used, from `/status` or Settings > Usage).
6. At project end, list any project-local tools worth promoting to the shared assets folder and tell
   the user.

## 9. `docs/USAGE-PLAN.md` template

```markdown
# Usage Plan — <project name>
_Standard: TOKEN-USAGE-OPTIMIZATION-STANDARD v1.3 · Created <YYYY-MM-DD>_
_Plan: Claude Max · weekly reset <day, time from Settings > Usage> · project share of weekly limit ≈80%_

## Routing (A)
Project default effort (`.claude/settings.json` → `effortLevel`): medium
| Task type | Tier | Effort | Why |
|---|---|---|---|
| Codebase inventory | haiku | low | read-only, conclusion only |
| Feature implementation | sonnet | medium | default build work, executing the plan |
| Data model / architecture | opus | high | decisions are expensive to reverse |

## Agents (B)
| Agent | Model | Effort | Tools | Used for |
|---|---|---|---|---|
| scout | haiku | low | Read, Grep, Glob | locate code, audit deps |
| runner | haiku | low | Bash | run tests, return failures only |

## Tools (C)
| Tool | Path | Scope | Replaces |
|---|---|---|---|
| <name> | scripts/<name>.mjs | project / shared | <manual step it replaces> |
Candidates to watch: <task types that may become tools>

## Pacing (D)
One session per 5-hour window (§6.1); no back-to-back L sessions; Heavy/high-effort sessions early in the week.
| Session | Covers | Size | Checkpoint |
|---|---|---|---|
| 1 | Inventory + tooling | S | tools committed |
| 2 | Core design | M (opus) | design doc committed |

## Context (E)
- Never read by default: <paths>
- On-demand docs: <paths>
- CLAUDE.md line budget: 60

## Log
- <YYYY-MM-DD> — <re-tier / new tool / escalation and why>
- <YYYY-MM-DD> — effort <task> medium → high (<trigger: failed twice / ambiguous / risk>); back to medium (<why>)

## Handoff
<latest 3–5 line note: done, next, open questions>
```

## 10. Anti-patterns (never)

- Running the whole project on the heaviest tier "to be safe".
- Running every step at `high` or `max` effort, or leaving effort raised after the trigger has passed.
- Pinning effort with `CLAUDE_CODE_EFFORT_LEVEL`, which overrides the sliding scale everywhere.
- Accepting API-credit prompts or usage credits without asking, or leaving `ANTHROPIC_API_KEY` set so
  Claude Code bills the API instead of the Max plan.
- Starting a large task late in a 5-hour window, or spending the week's limit on one project.
- Spawning agents for lookups that take one or two tool calls.
- Starting a child task (agent, session or scheduled task) without the §4.1 usage block, or letting it
  inherit a model or effort the plan didn't assign.
- Re-deriving the same parsing/formatting logic by hand in every session.
- Reading entire large files, lockfiles or build output to find one value.
- Pasting long tool output into the conversation instead of summarizing it.
- Letting `CLAUDE.md` grow into a manual.
- Optimizing usage at the expense of correctness — if a cheaper path produces worse work, it isn't
  cheaper.
