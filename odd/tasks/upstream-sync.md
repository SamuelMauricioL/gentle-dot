# Upstream sync: merge upstream/main into the fork

Bring the fork's `main` up to `upstream/main` without losing the fork's 27 own commits, adopting upstream's design where it is better. No PR goes to the original repository; push and merge stay the user's decisions.

## Specs

S1: «no vamos a enviar ningún PR al repo original, si es posible solo rebasarlos y revisar si hay conflictos y hay cambios que crees que el diseño del código que viene es mejor que la implementación que tenemos en ese caso si podríamos tomarlo en cuenta, revisa todo eso y me dices que tanto trabajo es y que ganaríamos»

S2: «si usa odd para no perder nada y hay que darle a todo, me avisas cuando termines»

## Tasks

T1 | S1 | worker | Merge `upstream/main` into `chore/merge-upstream` and resolve the 8 conflicted files | commit: 6a0e380
T2 | S1 | worker | Compile and run the suites (cargo test apps/desktop/src-tauri; vitest ui + daemon) | commit: 649b4d3
T3 | S1 | worker | Re-verify commit f5cfcb5 (lockfile engine guard) against upstream's runtime pins | commit: 6a0e380
T4 | S1 | worker | Port the mic selector onto upstream's device layer (capture_thread / wasapi) keeping macOS behaviour | commit: 649b4d3
T5 | S1 | worker | Adopt upstream's `reasonOf` helper in SettingsPanel and drop `wakeWordReason` | commit: 6a0e380
T6 | S1 | worker | Move `HERDR_WATCH` out of `connectors.ts` into its own module | commit: 3e2d726
T7 | S2 | parent | Close: verify every task, commit the slices, report to the user (no push) | commit: 9ff61cf

## Log

L1: «no vamos a enviar ningún PR al repo original, si es posible solo rebasarlos y revisar si hay conflictos y hay cambios que crees que el diseño del código que viene es mejor que la implementación que tenemos en ese caso si podríamos tomarlo en cuenta, revisa todo eso y me dices que tanto trabajo es y que ganaríamos»
L2: «si usa odd para no perder nada y hay que darle a todo, me avisas cuando termines» — accepts the reported four-step plan: (1) branch + merge upstream/main resolving the 8 files + run suites; (2) re-verify f5cfcb5; (3) port the mic selector onto upstream's WASAPI device layer; (4) adopt `reasonOf` and move `HERDR_WATCH`. Push, PR and merge are not part of this work.
L3: evidence from the read-only assessment (main d6f4257, upstream/main 3068908): fork behind 304 commits, ahead 27; plain merge conflicts in 25 hunks across 8 files (Cargo.lock x2, capabilities/default.json x1, src/config.rs x7, src/shell.rs x2, src/voice/mod.rs x3, SettingsPanel.tsx x7, settings.test.tsx x1, scripts/package/test/lib.test.ts x2); the cherry-pick conflict of 19e116f (Nova voice) was an artefact — `packages/daemon/src/voice.ts`, its test and `docs/design.md` auto-merge; no fork commit is superseded; upstream is better on: shared capture thread + WASAPI device layer, `UNSUPPORTED` wording, `reasonOf(error, fallback)` helper; risk: ~4400 auto-merged lines in `src/voice/app.rs` must compile and pass tests.
L4: f5cfcb5 exists only as a fork commit after d6f4257's ancestry — verified present on `chore/merge-upstream` before the merge (`git log --oneline -1 f5cfcb5`).

L5: merge commit 6a0e380 (parent d6f4257 + upstream 3068908). The worker resolved the 25 hunks keeping both sides; T5 landed there (reasonOf replaces wakeWordReason). The merge also left a duplicated stale copy of three runtime-build tests (the fork's 1.4.0 pins beside upstream's 1.8.0 pins): T3 removed the stale copy and the pre-existing guard test from f5cfcb5 stays; `packages/daemon/test/runtime-build.test.ts` 11 passed. Also in 6a0e380: `apps/desktop/src-tauri/src/voice/app.rs` DesktopConfig fixture gained the new `memory: Ok(MemoryMode::DEFAULT)` field. Slice boundary: this merge commit is the whole 304-commit upstream import, far past the 400-line slice; it stays one merge commit because a merge cannot be split. Suites: `vitest run packages/daemon packages/ui packages/protocol` 1126 passed / 24 skipped, `pnpm typecheck` exit 0.
L6: T6 commit 3e2d726 (HERDR_WATCH moved to extensions/herdr-watch.ts, daemon.ts imports it there); herdr-watch.test.ts + runtime-build.test.ts 46 passed, typecheck exit 0.

L7: T2/T4 commit 649b4d3. Upstream's `load_config()` returns `Result<DesktopConfig, String>` and the fork's `voice/app.rs` treated it as a config: `startup_config`/`stored_input_from` now log the error and fall back (defensive; `shell.rs` exits 1 first). The merged crate did not compile until the fork's `voice::Stream` trait (`select`, `frames`) was implemented on upstream's `CaptureStream`: `CaptureIo` owns the sink slot and the frame counter; `wasapi/device.rs` `WindowsMicrophone::open(device, slot)`. `cargo test` in `apps/desktop/src-tauri`: 668 passed, 0 failed, 4 ignored (lib), 0 doc-tests; `cargo fmt --check` is not a usable gate in this repo (1951 pre-existing hunks, no rustfmt.toml). Windows cfg paths were reviewed by reading only: no Windows target installed.
L8: T7 close. Final suites on chore/merge-upstream: `vitest run packages/daemon packages/ui packages/protocol` — one full run exited 0 (all passed); repeat runs showed 1-3 timing failures, all in `supervisor.test.ts` under full-suite load (isolation: 29/29 passed twice) and `ui test/settings.test.tsx` once; neither file was changed by this work beyond its merge hunks. `pnpm typecheck` exit 0. Commits on the branch: 6a0e380 merge, 3e2d726 T6, 9ff61cf docs, 649b4d3 T2+T4. Nothing pushed; the branch stays local for the user's review.

L9: RDD native review of the candidate (target sha256:26c41d87…795fd5, 152 files / 14626 lines, base d6f4257) was consented (answer granted, binding 6eaf86b9-a2f1-4592-bf3b-13ea3db8dfab) and the provider refused it in preflight: `lens_context_budget_exceeded` — the complete reviewer evidence exceeds the native context budget; no review authority was created, nothing mutated, retrying the same candidate cannot succeed. The provider's continuation: split the change into smaller reviewable candidates and refresh the native next transition. The merge commit 6a0e380 alone carries the 304 upstream commits, so the whole candidate cannot fit; smaller candidates are the fork's own delta (3e2d726 T6, 649b4d3 T4, docs commits) reviewed separately. Decision pending from the user.

L10: The user decided there is nothing else to review and that everything can be merged to origin: «Yo creo que ya no hay nada más que revisar y podemos merdear todo al Origin y terminar con todo esto.» This leaves the RDD review candidate unreviewed on purpose (provider stop: lens_context_budget_exceeded; the human's explicit disposition, not a claim that a review happened). The fork's main fast-forwards to this branch and is pushed to origin; push/merge here are the user's explicit decision.
