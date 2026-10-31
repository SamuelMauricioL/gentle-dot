# Wake word configurable sobre main: la línea Parakeet reemplaza al detector fijo

Branch: `main` (`1cdbcd8`) receiving a real merge of `tmp/rebase` (`968b3e1`, worktree
`../gentle-dot-hey-dot`). Delivery: one merge commit on `main`, local only, no push, no PR.
Evidence for the comparison: the mapping run before this document (`voice/wake.rs`, `voice/machine.rs`,
`config.rs`, `Cargo.toml`, `packages/ui/src/components/SettingsPanel.tsx` on both trees).

## Specs

- S1 — Requirement, verbatim: "vamos a hacer merge de esos cambios a main también porque solo con esos
  cambios funcionaba el wake word".
- S2 — The phrase becomes configurable and the fixed-phrase detector goes: `voice/wake.rs` keeps
  `ParakeetWake` + `Phrase::typed/said`, `wake_phrase` lives in `config.json`, `wake_phrase_set` is a
  command, and Settings → Voice offers the field. The `.rpw` model, the `rustpotter` dependency and its
  four tests leave `main`. The default phrase is the branch's own ("oye Doti"), renamed from "oye dot"
  because the detector no longer matches a recorded signature.
- S3 — The audio engine is the branch's: one engine for the app's life (`SinkSlot`, `Stream::select`,
  `frames`, `shutdown`), which is what stopped the mute captures (16 of 18 with per-note opens). The
  microphone list follows the system through `DeviceListener` and `voice://devices`.
- S4 — The microphone selector survives: `voiceInput` with CoreAudio UID identity, the system-default
  fallback and the hot-change message are the same code on both sides. Its two tests are rewritten onto
  the `voice://devices` push model instead of the on-demand poll, because that is the new contract.
- S5 — The silence auto-stop keeps the branch's numbers (1500 ms of silence, 1000 ms minimum, 60 s cap)
  plus its calibrated speech floor. Where the same test name exists on both sides with different bodies,
  the branch's version wins, because it measures the behaviour that ships.
- S6 — The merge is real (`git merge --no-ff`), so the branch's Windows work arrives as history, not as
  a copy. `main`'s temporary seam `apps/desktop/src-tauri/src/daemon_unavailable.rs` is orphaned by it and
  is deleted.
- S7 — Nothing of the herdr watcher is lost: its untracked files never enter the merge, the modified
  daemon files are put aside before the merge and restored after it, and the engine still loads
  `herdr-watch.ts`.
- S8 — Nothing is installed until the user hears it work: green Rust and UI checks are the bar for
  asking, and the real microphone test is the user's.

## Tasks

- T1 | S1-S8 | parent | this document before the first source write | done | Risk: none
- T2 | S2-S7 | worker | `git merge --no-ff tmp/rebase` in this worktree, resolving every conflict in favour of the branch's voice design while keeping the herdr work out of the merge | pending | Risk: item 4 (one audio stream, two consumers) and item 6 (a silent detector or a note that never stops) | no commit
- T3 | S2-S6 | worker | `cargo build`, `cargo test`, `cargo clippy --all-targets`, `pnpm typecheck`, `pnpm test`; delete the orphaned seam and report it | pending | Risk: none | report counts
- T4 | S8 | parent | report the decisions, then package and install only after the user says so | pending | Risk: none

## Log

- L1 — Requirement, verbatim: "vamos a hacer merge de esos cambios a main también porque solo con esos
  cambios funcionaba el wake word".
- L2 — Where that line lived, verbatim answer given before the decision: worktree
  `../gentle-dot-hey-dot`, branch `tmp/rebase` at `968b3e1`; the original attempts are `tmp/squash`
  (`e68cad3`), `tmp/merge-main` (`bf0b98a`) and `tmp/hey-dot` (`3f429ff`). Its default phrase is "oye Doti";
  the `"Hola"` in `~/.gentle-dot/config.json` was typed by the user in that build's Settings field.
- L3 — Mapping evidence: merge base `df52f3f`; the branch brings `f1c5558` (upstream) plus one squash
  commit for 60+ files; `voice/wake.rs`, `machine.rs`, `app.rs`, `mod.rs`, `macos.rs`, `fake.rs`,
  `config.rs`, `shell.rs`, `build.rs`, capabilities and `Cargo.*` are the conflicts; `voice-device.ts` and
  the mic-selector code are the same copy on both sides; the branch also replaces `main`'s Windows seam
  with the real daemon modules.
- L4 — Consequence recorded before merging: `main` loses the rustpotter detector and its `.rpw`; the file
  left at `~/.gentle-dot/wake-word/oye-dot.rpw` becomes unused, and the branch downloads the Parakeet
  model at runtime instead (already present on this machine from the earlier build).
