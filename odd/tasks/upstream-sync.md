# Upstream sync: merge upstream/main into the fork

Bring the fork's `main` up to `upstream/main` without losing the fork's 27 own commits, adopting upstream's design where it is better. No PR goes to the original repository; push and merge stay the user's decisions.

## Specs

S1: «no vamos a enviar ningún PR al repo original, si es posible solo rebasarlos y revisar si hay conflictos y hay cambios que crees que el diseño del código que viene es mejor que la implementación que tenemos en ese caso si podríamos tomarlo en cuenta, revisa todo eso y me dices que tanto trabajo es y que ganaríamos»

S2: «si usa odd para no perder nada y hay que darle a todo, me avisas cuando termines»

## Tasks

T1 | S1 | worker | Merge `upstream/main` into `chore/merge-upstream` and resolve the 8 conflicted files | commit: 6a0e380
T2 | S1 | worker | Compile and run the suites (cargo test apps/desktop/src-tauri; vitest ui + daemon) | commit: pending
T3 | S1 | worker | Re-verify commit f5cfcb5 (lockfile engine guard) against upstream's runtime pins | commit: 6a0e380
T4 | S1 | worker | Port the mic selector onto upstream's device layer (capture_thread / wasapi) keeping macOS behaviour | commit: pending
T5 | S1 | worker | Adopt upstream's `reasonOf` helper in SettingsPanel and drop `wakeWordReason` | commit: 6a0e380
T6 | S1 | worker | Move `HERDR_WATCH` out of `connectors.ts` into its own module | commit: 3e2d726
T7 | S2 | parent | Close: verify every task, commit the slices, report to the user (no push) | commit: pending

## Log

L1: «no vamos a enviar ningún PR al repo original, si es posible solo rebasarlos y revisar si hay conflictos y hay cambios que crees que el diseño del código que viene es mejor que la implementación que tenemos en ese caso si podríamos tomarlo en cuenta, revisa todo eso y me dices que tanto trabajo es y que ganaríamos»
L2: «si usa odd para no perder nada y hay que darle a todo, me avisas cuando termines» — accepts the reported four-step plan: (1) branch + merge upstream/main resolving the 8 files + run suites; (2) re-verify f5cfcb5; (3) port the mic selector onto upstream's WASAPI device layer; (4) adopt `reasonOf` and move `HERDR_WATCH`. Push, PR and merge are not part of this work.
L3: evidence from the read-only assessment (main d6f4257, upstream/main 3068908): fork behind 304 commits, ahead 27; plain merge conflicts in 25 hunks across 8 files (Cargo.lock x2, capabilities/default.json x1, src/config.rs x7, src/shell.rs x2, src/voice/mod.rs x3, SettingsPanel.tsx x7, settings.test.tsx x1, scripts/package/test/lib.test.ts x2); the cherry-pick conflict of 19e116f (Nova voice) was an artefact — `packages/daemon/src/voice.ts`, its test and `docs/design.md` auto-merge; no fork commit is superseded; upstream is better on: shared capture thread + WASAPI device layer, `UNSUPPORTED` wording, `reasonOf(error, fallback)` helper; risk: ~4400 auto-merged lines in `src/voice/app.rs` must compile and pass tests.
L4: f5cfcb5 exists only as a fork commit after d6f4257's ancestry — verified present on `chore/merge-upstream` before the merge (`git log --oneline -1 f5cfcb5`).

L5: merge commit 6a0e380 (parent d6f4257 + upstream 3068908). The worker resolved the 25 hunks keeping both sides; T5 landed there (reasonOf replaces wakeWordReason). The merge also left a duplicated stale copy of three runtime-build tests (the fork's 1.4.0 pins beside upstream's 1.8.0 pins): T3 removed the stale copy and the pre-existing guard test from f5cfcb5 stays; `packages/daemon/test/runtime-build.test.ts` 11 passed. Also in 6a0e380: `apps/desktop/src-tauri/src/voice/app.rs` DesktopConfig fixture gained the new `memory: Ok(MemoryMode::DEFAULT)` field. Slice boundary: this merge commit is the whole 304-commit upstream import, far past the 400-line slice; it stays one merge commit because a merge cannot be split. Suites: `vitest run packages/daemon packages/ui packages/protocol` 1126 passed / 24 skipped, `pnpm typecheck` exit 0.
L6: T6 commit 3e2d726 (HERDR_WATCH moved to extensions/herdr-watch.ts, daemon.ts imports it there); herdr-watch.test.ts + runtime-build.test.ts 46 passed, typecheck exit 0.
