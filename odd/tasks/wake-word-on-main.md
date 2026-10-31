# Wake word over main's voice lineage

Branch: `main` (`27fdb20`) receiving a real merge of `feat/wake-word-oye-dot` (`073f7ff`, isolated
worktree `../gentle-dot-wakeword`); delivery: one merge commit on `main`, local only, no push, no PR.
Sources of truth for behaviour: `odd/tasks/voice-input-device.md` (already on `main`) and
`odd/tasks/wake-word-oye-dot.md` (the branch). This document only records how they combine.

## Specs

- S1 — Decision, verbatim: "Merge real en main, base = voz de main". The microphone lineage on `main`
  is the base: `S1-S5` of `voice-input-device` (the `voiceInput` device in `config.json`, CoreAudio UID
  identity, the system-default fallback with a notice, the hot-change message) survive the merge with
  their behaviour unchanged.
- S2 — What is ported from the branch, with its behaviour unchanged: wake-word `S1-S7` — the flag off
  by default in Settings → Voice, the detector on the same `AVAudioEngine` tap (never a second input),
  a detection starting the existing voice-note path, the `.rpw` in the data dir plus `*.rpw` ignored,
  one JSON line per detection and per failure, the auto-stop at 1.5 s of silence / 1 s minimum / 60 s
  cap, threshold 0.45 with `min_scores` 5.
- S3 — One stream, two consumers: the branch's `AudioSink` seam (`Recording` / `Listener`) is kept, but
  arming the listener must not open a second engine, must not steal the device `main` selected, and
  must not leave the microphone open when it disarms.
- S4 — History is honest: `git merge --no-ff feat/wake-word-oye-dot` on `main`, so the branch's two
  commits stay attributable. No squash, no rebase, no force-push, no reset.
- S5 — Nothing replaces the installed app until the user reviews: green Rust and UI checks are the bar
  for asking, not for packaging and installing.
- S6 — Unrelated work stays untouched: the herdr watcher files in this working tree (uncommitted), the
  user's in-progress `runtime-build.ts` changes, and every file outside the voice surface listed under
  Tasks.

## Tasks

- T1 | S1-S6 | parent | this document before the first source write | done | Risk: none
- T2 | S1-S3 | worker | `git merge --no-ff feat/wake-word-oye-dot` in this worktree and resolve the seven conflicts (`config.rs`, `capabilities/default.json`, `voice/{app,fake,machine,mod,macos,pipe}.rs`) with `main`'s voice as the base and the branch's wake-word additions ported on top | pending | Risk: item 4 (one audio stream, two consumers) and item 6 (misses and premature cuts are silent) | no commit; leave the tree staged
- T3 | S2, S3 | worker | checks: `cargo build`, `cargo test`, `cargo clippy --all-targets` in `apps/desktop/src-tauri`; `pnpm typecheck`; `pnpm test` | pending | Risk: none | report the exact counts
- T4 | S5 | parent | report every conflict decision, then ask before packaging and installing | pending | Risk: none

## Log

- L1 — Decision, verbatim: "Merge real en main, base = voz de main", chosen over "wake word ahora, sin
  selector de micrófono" and "dejar la app como está".
- L2 — Evidence read at the decision: `feat/wake-word-oye-dot` is checked out in the worktree
  `../gentle-dot-wakeword` (so it cannot be checked out here), forked from `origin/main` `df52f3f`, two
  commits (`8631b66` detector, `073f7ff` automatic stop), 22 files and ~1947 insertions. The merge on
  `main` conflicted in seven files, all in the voice subsystem plus the Tauri capability list.
- L3 — The branch's own checks, from its Log L7: `cargo test` 447 passed / 0 failed / 4 ignored,
  `cargo clippy` clean except two pre-existing warnings, `pnpm test` 802 passed / 13 skipped. No GUI or
  microphone run on hardware: the auto-stop timing and the real detections remain the user's manual
  check, and they still will after this merge.
- L4 — The installed app at the moment of this decision was built from `main` plus the uncommitted
  herdr watcher, so it has the microphone selector and no wake word; the previous bundle is kept at
  `/tmp/Gentle Dot.app.backup-20261031-112235`.

- L5 — Merge committed as `1cdbcd8` (parents `27fdb20` and `073f7ff`), with the user's uncommitted herdr work excluded from it by applying that one line afterwards. Checks at that commit: `cargo build` ok, `cargo test` 457 passed / 0 failed / 4 ignored, `pnpm typecheck` exit 0, `pnpm test` 838 passed / 13 skipped.
- L6 — Decision on `cargo clippy`, verbatim: "Dejarlo para después". The two `not_unsafe_ptr_arg_deref` errors are in `apps/desktop/src-tauri/src/voice/core_audio.rs` (`select_input`, `opened_input`), unchanged by this merge and already present on `27fdb20`; the agreed fix, when someone picks it up, is marking both `unsafe fn` with a SAFETY note and wrapping their two call sites in `macos.rs`.
- L7 — Decision on delivery, verbatim: "Sí, empaquetá e instalá ya". Packaging leaves the previous bundle at `/tmp/Gentle Dot.app.backup-*`. The audio behaviour (real detections, the 1.5 s cut, the chosen microphone surviving a device change) remains unverified on hardware.

- L8 — Installed after the merge (bundle signed ad hoc, previous bundle at `/tmp/Gentle Dot.app.backup-20261031-115501`). Two findings from the install: (a) `~/.gentle-dot/wake-word/oye-dot.rpw` was missing, so the app logged "The wake word's voice reference is missing…" and could not arm; the model from `../gentle-dot-wakeword-lab/oye-dot.rpw` was copied there and the flag (`wake_word: true`) was already set; (b) the first engine start after a new runtime exceeded the daemon's start timeout once ("agent failed to start: Agent is not ready; retrying") and came up on the retry — a transient of the first launch, not of the merge.
