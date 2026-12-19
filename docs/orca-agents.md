# Orca agent bridge

The assistant can put an agent that lives in Orca in front of the user, and can open another session
of itself on a project's workspace. Both go through the user's own Orca CLI: nothing here reads
Orca's private files or calls its runtime directly, so an Orca update changes what the CLI offers,
not how this works.

Implemented as `packages/daemon/src/extensions/orca-agents.ts`, loaded into the engine with `-e`
beside the approval guard (`packages/daemon/src/daemon.ts`), copied into the runtime by
`packages/daemon/src/runtime-build.ts`, and pinned by `packages/daemon/test/orca-agents.test.ts`.

## What the two tools do

| Tool | The user asks | Orca command it runs |
|---|---|---|
| `orca_show_agent` | "show me the agent of the CI", "bring the New bot chat forward" | `window focus main`, then `terminal switch --terminal <handle>` or `worktree activate --worktree id:<worktreeId>` |
| `orca_new_session` | "open another session of yours on the Gentle Dot project" | `agent launch --agent pi --worktree path:<folder> --focus [--prompt ...]` |

A query is never guessed:

- An agent is found by its session id (exact, never ambiguous), then an exact title, then one title
  that contains the words, then one whose workspace or repository does. If more than one fits, the
  tool lists them with their `orca_session_id` and moves nothing: the assistant asks which one.
- A project is found by its folder (a path is passed through as `path:<folder>`), or by repository,
  display name or folder name against `orca worktree ps --json`. Several worktrees of the same
  project are listed instead of chosen.

## What Orca can and cannot select (CLI 1.4.314)

Checked against the installed CLI, not assumed:

- **The window**: `orca window focus main` brings the desktop window forward. It is run first,
  because a selected tab behind another app is not something the user sees.
- **A terminal tab or terminal agent**: `orca terminal switch --terminal <handle> --json`. The handle
  comes from `orca agent show <id> --json` when it reports one, and otherwise from the documented
  join: the agent's `paneKey` (`<tabId>:<leafId>`) in `orca worktree ps --json` against
  `orca terminal list --include-visual-layouts --json`.
- **A git workspace**: `orca worktree activate --worktree id:<worktreeId>`. Folder workspaces
  (`folder:…`) cannot be activated from the CLI at all, so the tool does not try and says so.
- **A new session**: `orca agent launch … --focus` selects the new tab, chat or terminal alike.
- **An existing chat tab**: **not possible.** The CLI has no command for it; `terminal switch` refuses
  a chat session with `terminal_unsupported_for_agent_session`, and the app registers `orca://` deep
  links only for bots, pairing, plugins and shared skills. So for a chat the tool focuses the window
  and the workspace and then says plainly that the tab is not selected: the assistant clicks the tab
  with screen control, or tells the user which tab to open. It never claims the tab is selected.

When Orca ships a chat-tab selection command, only `showAgent`'s chat branch changes.

One more limit, measured: an empty chat tab that was just launched does not show up in
`orca agent list --json` until it registers a session, so `orca_show_agent` cannot find a brand-new
idle chat by title. Its id exists only in the launch envelope (`result.outcome.sessionId`), which is
where `orca_new_session` reads it.

## Where the CLI is

`orcaCliPath` resolves it in this order: `GENTLE_DOT_ORCA_CLI` when set, then `orca` (or `orca.exe`
on Windows) on `PATH`, then the macOS app bundle, system-wide or per user
(`~/Applications/Orca.app/Contents/Resources/bin/orca`). Windows batch shims (`orca.cmd`, `.bat`)
are never selected: Node cannot start one without a shell and these tools never use a shell, so a
Windows host whose CLI is only a shim needs `GENTLE_DOT_ORCA_CLI` pointing at an executable. When
none exists the extension registers no tools and the assistant's prompt says nothing about Orca: a
machine without Orca looks exactly as it did before — the shipped identity text is gated on those
tools being available, so it never asks for tools the engine does not have.

`orca_show_agent` only claims what Orca confirmed: `window focus` must report `focused: true` and
`worktree activate` must report `activated: true`; otherwise the text says the window did not
confirm the focus or the workspace did not switch, and the assistant is told to check before
telling the user it is in front. A terminal agent whose handle cannot be found is reported as a
missing terminal handle, never as the chat-tab limit.
