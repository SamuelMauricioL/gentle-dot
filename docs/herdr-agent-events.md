# Waking the assistant when another pane finishes

Today the user has to ask. When a second agent in another pane or tab (`pi`, `claude`, `codex`,
`opencode`, …) finishes a long job, nothing tells the assistant, and the user carries the news.
This document records the three ways to close that loop, how each one works, what it costs, where it
stops, and when to pick it. Routes A and B are working; C is a design.

Investigated 2026-10-29 against herdr 0.8.0, socket protocol 19, `gentle-pi` 1.4.0 and this repo at
`27fdb20`. A is a command that needs no code; B is implemented in this repo and tracked in
`odd/tasks/herdr-pane-notifications.md`; C is not built.

## What the herdr socket offers

- **Where it is.** `herdr status server` prints `socket: ~/.config/herdr/herdr.sock`, so a process
  outside herdr finds it without inheriting anything. Panes also get `HERDR_ENV=1`,
  `HERDR_SOCKET_PATH`, `HERDR_PANE_ID`, `HERDR_TAB_ID`, `HERDR_WORKSPACE_ID`.
- **Transport.** Newline-delimited JSON requests and responses over that Unix socket:
  `{"id":"…","method":"…","params":{…}}` (`herdr api schema --json` → `schemas.request`).
- **Subscriptions exist, and they are per pane.** `events.subscribe` answers
  `{"result":{"type":"subscription_started"}}` and then streams `subscription_event` envelopes
  (`event` + `data`). A `pane.agent_status_changed` subscription requires a `pane_id` (there is no
  wildcard; `{"subscriptions":[{"type":"pane.agent_status_changed"}]}` is rejected with
  `missing field pane_id`), so a watcher enumerates panes with `agent.list` and subscribes to each.
  `pane.agent_detected` takes no fields, and subscribing to it replays every pane already open and
  then streams new ones.
- **Requests use dotted types, the stream answers with underscored kinds.** `{"type":"pane.agent_status_changed"}`
  arrives as `{"event":"pane_agent_status_changed","data":{"pane_id":…,"agent_status":…}}`, and
  `pane.agent_detected` arrives as `pane_agent_detected`. Verified live on 2026-10-29.
- **A server-side wait exists too.** `events.wait` blocks with
  `{"match_event":{"event":"pane_agent_status_changed","pane_id":"w7:pA","agent_status":"idle"}}`;
  `agent.wait` (`{target, until:[…], timeout_ms}`) blocks the same way per agent. Neither holds the
  process in a polling loop.
- **The status is trustworthy for Pi panes.** herdr's own Pi integration (v8,
  `~/.pi/agent/extensions/herdr-agent-state.ts`) reports `working` / `blocked` / `idle` per pane on
  every turn boundary. A pane that goes `working → idle` has finished its run. `done` does occur in
  `agent.list`, so a watcher must accept both `idle` and `done` as an ending.
- **Two traps.** A subscription is invisible in the state: if the connection drops (a
  `herdr server reload-config`, a restart) the watcher hears nothing while looking alive, so it must
  reconnect and resubscribe. And `agent.list` reports the pane's session file only for Pi
  (`agent_session.kind === "path"`), which is what makes a notice readable instead of a guess.
- `~/.pi/agent/extensions/herdr-agent-state.ts` is also the working reference for the client side
  (~50 lines: `net.createConnection`, write one JSON line, read one line).

## Route A — one shell line: `herdr agent prompt`

**How it works.** `herdr agent prompt <pane> "<text>"` types the text into that pane and submits it,
so the running Pi session receives it as a user turn: it wakes an idle session, and it steers a busy
one. No code in this repo, no socket client, no protocol change. `--wait --until idle` makes it
return only when the target settles, which is enough for a script that wants the answer back.

```sh
herdr agent prompt w7:pA "Pane w6:p2H finished the bac_latam job. Summarise its last output."
```

**Effort.** About 15 minutes: the command, plus deciding what text to send. Nothing to build, test,
or deploy.

**Limits.** The target pane must exist and run Pi; there is no delivery receipt beyond "submitted".
The text arrives looking like something the user typed, which is the point here and the problem in
Route B. A closed pane, a dead session, or herdr not running means the message goes nowhere, and the
caller has to notice. `herdr` must be on the caller's `PATH`.

**When to use it.** Glue today: a Make target, a git hook, a cron job, another agent's final step, or
a first probe before building anything. It is the only route that needs no new code at all.

## Route B — the engine's own watcher (implemented)

Status: implemented as `packages/daemon/src/extensions/herdr-watch.ts`, loaded into the engine with
`-e` beside the approval guard, and tracked in `odd/tasks/herdr-pane-notifications.md`. It runs only
while gentle-dot runs: a pane that finishes while the app is closed produces no notice, and that gap
is the user's decision, not an oversight.

**How it works.** A module in `packages/daemon/src` (one file, e.g. `herdr-watch.ts`) holds one
socket connection for the daemon's lifetime. It subscribes to `pane.agent_status_changed`, ignores
its own pane when `HERDR_PANE_ID` is set, and remembers each pane's previous status so only the
`working → idle` edge counts (dedupe by `pane_id` + `state_change_seq`; the seq is monotonic per
pane). On the edge it injects a turn with the path a client prompt already uses
(`bridge.ts:418`):

```ts
await this.supervisor.request(
  busy ? { type: "prompt", message: text, streamingBehavior: "steer" } : { type: "prompt", message: text },
);
```

Nothing else is needed on the display side: the engine's user-role message triggers
`onMessageStart` (`bridge.ts:1254`), which broadcasts `user_message`, and the answer streams through
the existing `message_delta` / `message_done` frames. The panel, the desktop app and the browser all
show it because they already render those frames.

What the implementation does, concretely: one socket connection for the engine's lifetime; a
subscription to `pane.agent_detected` (which replays the panes already open) plus one
`pane.agent_status_changed` subscription per pane from `agent.list`, still seeded at connect; no floor
on the run length, so every finished run produces a notice (a twenty-second run reports "20 s");
`agent.list` again only when a run qualifies; and `notify` skipped for a pane with no Pi session file to read. The daemon resolves the socket path itself — the engine's `HOME` is
isolated, so `~/.config/herdr/herdr.sock` inside the engine points nowhere — and passes it as
`GENTLE_DOT_HERDR_SOCKET`, plus `GENTLE_DOT_HERDR_PANE_ID` when the daemon runs inside herdr. No
socket on disk means the extension is never loaded and does nothing.

**Effort, as built.** About half a day: ~250 lines of extension (state machine, socket client,
reconnect, session-file lookup), one env-and-args change in `daemon.ts`, and 24 unit tests against a
fake socket. Add about half a day more if the injected turn must be visibly *not* the user's (see the
open decision below), because that touches `packages/protocol` and `packages/ui`.

**Limits as built.** Only Panes running Pi report a session file, so a `claude`, `codex` or
`opencode` pane finishing is silent; announcing it without being able to read it is the noise this
feature exists to remove. It answers in the daemon's own conversation, not in the user's terminal
pane, because the daemon's engine is a separate Pi session (`supervisor.ts`). The injected turn is indistinguishable
from user input in the transcript and in Engram. Steering a busy run can cut into work in progress,
so the contract is: an event delivered to an idle agent becomes a follow-up turn, and steering a run
in progress is opt-in per request, never the default. It only runs while the daemon runs; if the daemon is not running, nothing hears the event.
The socket path must come from `herdr status server` or the default location, and absence must mean
"no herdr", never an error.

**When to use it.** This is the product answer: the assistant tells the user, in the assistant's own
conversation, that another agent finished — with the app open in either UI, and with context to
answer a follow-up.

## Route C — a watcher outside the app, for when the app is closed

**How it works.** A small standalone process (Node script, or a shell loop over
`herdr agent wait <pane> --until idle`) that owns no conversation. It listens with `events.wait` per
pane, and on completion delivers through a surface that does not need the daemon:

- a macOS notification (`osascript -e 'display notification "w6:p2H finished" with title "Gentle Dot"'`);
- or `herdr agent prompt` into a Pi pane that happens to be alive (that pane then answers);
- or a start of the app itself (`open -a "Gentle Dot"`), which then has to be told what happened.

**Effort.** Two to three hours for the notification-only version, including a `launchd` agent so it
survives a reboot. Half a day more if it must hand the event to a freshly started daemon instead of
just announcing it.

**Limits.** No conversation, so no real answer: it can say *that* a pane finished, not *what* it
means. Every delivery surface it adds is another thing to keep working (notification permissions,
`PATH` for `herdr`, whether the pane still exists). Two watchers (this and Route B) must not both
report the same pane, so one of them owns the dedupe.

**When to use it.** Only when the requirement is "tell me even with everything closed". It
complements Route B; it never replaces it.

## How to choose

| | A: shell line | B: engine watcher | C: outside watcher |
|---|---|---|---|
| Time | ~15 min | ~half a day | ~2–3 h |
| Code in this repo | none | one module + wiring | a separate script |
| Answers with context | the target pane's agent, in its own conversation | yes, in the assistant's conversation | no |
| Works with the app closed | only if another Pi pane is alive | no | yes |
| Rendered as the user's message | yes (it *is* user input) | yes (needs protocol work to distinguish) | n/a |

Start with A to prove the loop with the user, then build B as the product path. Keep C for the case
the user names explicitly.

## Open decision

Route B injects a turn the user did not write, and today the UI shows it as their `user_message`.
Marking it as a system notice ("gentle-dot: pane w6:p2H finished") is a product decision with a
protocol and UI cost; until it is made, B's text must be written so it cannot be mistaken for the
user's own words.

## Not verified, and the check that closes each gap

- ~~`events.subscribe` was read from the schema and never exercised live.~~ Exercised on
  2026-10-29: it answers `subscription_started`, `pane.agent_detected` replays the open panes, and
  `agent.list` returns `pane_id`, `agent`, `agent_session.kind` and `agent_status` for every pane.
- A subscription is expected to die on `herdr server reload-config` or a server restart. The
  reconnect-and-resubscribe path is unit-tested against a fake socket; the live reload is not
  exercised. Check: subscribe, run `herdr server reload-config`, and confirm the watcher comes back.
- Whether herdr queues an `agent prompt` sent to a pane whose TUI sits in a tool approval. Check:
  run Route A against such a pane and record whether the text queues, is rejected, or is lost.
- The injection itself (`pi.sendUserMessage` inside an engine started with `-e`) is not exercised
  end to end. Check: with gentle-dot open, run a job longer than a minute in another pane and
  confirm the assistant answers with what that pane did.
- Route A was exercised against a live pane; the result is in the session log, not in this document.
