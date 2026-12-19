# Continuous voice mode

A new opt-in desktop feature: a voice conversation that keeps listening after each reply, instead of a
single wake-word note. Off by default; when on, the chat mic button becomes the session control. Local STT and TTS
only, no new API keys.

## Specs

- S1 — "que esto quede desde la sección de configuración como una nueva feature": Settings has a new
  continuous voice toggle (Voice area), off by default, stored in the desktop config
  (`~/.gentle-dot/config.json`); the browser path is unchanged.
- S2 — "una vez activado pues La opción de micrófono desde el chat se deshabilita para dar paso a este
  nuevo modo": with the mode on, the chat mic button is no longer dictation; it starts a session when
  closed and ends it when active. With the mode off, the mic behaves exactly as today.
- S3 — "poder conversar continuamente": once a session is open (wake word or button), consecutive
  turns need no wake word; after each spoken reply the assistant listens again on its own.
- S4 — "a través de un streaming di audio che se traduce in tiempo real y se le va pasando al
  modello": while the user speaks, partial transcripts update live; when the turn ends (silence of
  about 700 ms) the transcript is sent as a normal chat turn.
- S5 — "Si es así usemos la que tenemos nada más": no new API keys; STT and TTS stay local
  (Parakeet / Apple Speech and macOS `say`); chat keeps using the configured provider.
- S6 — the spoken reply starts while the reply is still streaming (sentence by sentence). The mic is
  not listening while the assistant speaks (no echo), and the reply can be stopped; the session
  then returns to listening.
- S7 — "igual pues vamos a tener ese fallback": if no local recognizer is available, enabling the
  mode is refused with a clear message and the mic keeps its current behaviour.
- S8 — a session closes on its own after a listening period with no speech, and immediately when the
  button (or wake word when it opened one) ends it; no session survives stop.
- S9 — the session state is visible in the chat (`escuchando` / `pensando` / `hablando`) so the user
  knows whether to speak, wait or interrupt.

## Contract (Rust <-> UI)

Rust Tauri commands:
- `voice_continuous_status` -> `{ enabled, available, reason?, silenceMs, idleMs }`
- `voice_continuous_set` arg `{ enabled?, silenceMs?, idleMs? }` -> same status; `Err(reason)` when
  enabling without a local recognizer.
- `voice_session_start` -> starts a listening session (`Err` when unavailable or not enabled).
- `voice_session_stop` -> closes the active session.
- `voice_session_listen` -> after a reply finished speaking: back to listening (fresh turn).

Rust events:
- `voice://session` payload `{ active, phase: "listening"|"waiting"|"closed", reason? }`.
- Existing `voice://partial {text}`, `voice://level {level}`, `voice://transcript {text}`,
  `voice://error {message}`, `voice://state` reused.

Config keys (`~/.gentle-dot/config.json`): `continuous_voice` (bool, false), `continuous_silence_ms`
(default 700), `continuous_idle_ms` (default 20000).

## Tasks

| ID | Specs | Route | Commit |
|----|-------|-------|--------|
| T1 ✅ `733881f` | S1, S5, S7 | Rust config + continuous status/set commands (refuse when unavailable) | `733881f` |
| T2 ✅ `733881f` | S3, S4, S6, S8 | Rust session state machine: continuous capture, live partials, ~700 ms end-of-turn, waiting phase (no listening while speaking), idle close, session events | `733881f` |
| T3 ✅ `733881f` | S2, S3 | Rust: wake word opens a session when continuous mode is on; session owns capture | `733881f` |
| T4 ✅ `9e1b9cc` | S1, S2, S6, S7, S9 | UI: Settings toggle + timings, mic as session control, state label, streaming sentence-chunked TTS, resume listening | `9e1b9cc` |
| T5 ✅ `9e1b9cc` | S1-S9 | Docs (`docs/design.md` voice section, README) | `9e1b9cc` |
| T6 ✅ `733881f`,`9e1b9cc` | S1-S9 | Focused Rust + UI tests, full checks, work-unit commits | both |

## Log

- L1 — User request (verbatim): "Quisiera una propuesta en la que pueda tener una conversación bueno ya
  no bidireccional porque bidireccional sería con text to speech y eso podría interrumpir el canal de
  audio y este. podríamos tener problemas. ... ves si podemos copiar esas mismas este digo, esas
  capacidades para poder conversar continuamente y eso solucionaría al menos la comunicación directa
  que yo podría tener attraverso un streaming di audio che se traduce in tiempo real y se le va
  pasando al modello. Revisa si è suficiente con la API che tengo usando Open Code con el plan Go. con
  el modelo de Dipsic o si necesitamos alguna otra API. Pero primero valida, verifica si puede ser con
  esa API a ver si funciona. Si es así usemos la que tenemos nada más."
- L2 — User decision: "para no ser un cambio demasiado grande ... yo te recomendaría que esto quede
  desde la sección de configuración como una nueva feature. Y este una vez activado pues La opción de
  micrófono desde el chat se deshabilita para dar paso a este nuevo modo."
- L3 — User approved the plan with adjustments: "Sí, las diferencias que me hiciste también ... podemos
  empezar con la implementación. Me avisa cuando termines para probar todo. Y también este cuando
  lances el PR con todos los cambios."
- L4 — User asked to base the work on updated `main` (after their merge of the Orca PR #3). Branch
  `feat/continuous-voice-mode` recreated from `main` at `941e132`.
- L5 — Exploration (Rust, task mxts21ci-5-axoo): `voice/mod.rs` has a single sink slot (`SinkSlot`)
  with `Recording(Sink) | Listener`, no fan-out; `voice/machine.rs` states
  Idle/Starting/Recording/Stopping; `AutoStop` energy VAD; `voice/parakeet.rs` offline recognizer with
  partial every 0.8 s; `speech.rs` `/usr/bin/say` polls the child until exit (blocking call, killable
  via `stop_speaking`), no queue; config in `config.rs` (`wake_word`, `wake_phrase`, `voiceInput`).
- L6 — Exploration (UI, task mxts21cp-6-plw4): `useVoice.ts` phases idle/recording/transcribing;
  Tauri events via `voice-native.ts` (`onNativeVoice`, `speakText`, `stopSpeakingNative`); mic button
  in `Composer.tsx:203-217`; Wake word settings in `SettingsPanel.tsx:429-471` (invoke +
  `voice://state`); browser/daemon voice is separate and untouched.
- L7 — Architecture decision: half-duplex turn-taking, not full-duplex. The session pauses listening
  while the assistant speaks (no AEC needed); TTS is sequenced sentence by sentence from the reply
  stream by the UI awaiting each blocking `speak_text` call, so no speaker queue is required in Rust.
  API check: `opencode-go` (DeepSeek) exposes only text streaming; no audio endpoint. Local STT/TTS
  already exist; no new API key.
- L8 — Implemented by two workers on disjoint surfaces: Rust (T1-T3) and UI + docs (T4-T5).
  Rust: `DesktopConfig` carries `continuous_voice`/`continuous_silence_ms`/`continuous_idle_ms`;
  `voice_continuous_status`/`voice_continuous_set` validate ranges (silence 300..=3000, idle
  5000..=300000) and refuse enabling without a local engine; the session states
  `SessionStarting`/`Session{Listening,Finalizing,Waiting}` reuse the single capture, keep live
  partials, end a turn on `continuous_silence_ms`, ignore frames while waiting, close on
  `continuous_idle_ms` or `user`/`disabled`, and the wake word opens a session when continuous is
  on (one-shot note unchanged when off). New commands registered in `app.rs` COMMANDS, `shell.rs`,
  `build.rs`, `capabilities/default.json` plus generated permission tomls.
- L9 — UI: `voice-native.ts` wrappers and `onVoiceSession`; Settings section after Wake word with
  unavailable reason and the two timings; `speech-chunks.ts` pure sentence splitter; `useVoice.ts`
  speaks the streaming reply sentence by sentence awaiting `speak_text`, keeps the mic quiet while
  waiting, returns to listening via `voice_session_listen`, and never double-speaks the whole reply;
  Composer shows Listening/Thinking/Speaking and the mic becomes start/stop session.
- L10 — Evidence (integrated tree): `cargo test` 686 passed / 4 ignored, `cargo clippy
  --all-targets` exit 0 (only pre-existing warnings); `pnpm typecheck` exit 0; `pnpm test` 103 files
  passed / 1260 tests, 24 skipped. Work-unit commits: `733881f` Rust, `9e1b9cc` UI + docs.
- L11 — Delivery choice: the candidate is ~2675 authored lines, past the ~400-line slice; the user
  asked for one PR with all the changes, so it ships as one PR and the slice boundary is recorded
  here (Rust engine commit vs UI/docs commit) for review.
- L12 — Assess (`gentle_review assess`, committed range vs `941e132`): risk medium, `reviewDue:
  false` (under budget), no native review due; PR #4 opened at
  https://github.com/SamuelMauricioL/gentle-dot/pull/4 (`feat/continuous-voice-mode` -> `main`).
- L13 — Bug found by the user while testing the installed app: live partials show, then after the
  end-of-turn silence the chat shows "I didn't catch anything. Try again." and the session receives
  nothing more. Cause: an empty recognizer final (`final_text = Some("")`) overrode a non-empty
  partial in `finalize_turn`, emitting `Transcript("")` and moving to Waiting; the UI treated the
  empty transcript as `finish(REASONS.empty)` and never called `voice_session_listen`, so the
  session stayed Waiting with the mic ignored. Fix: prefer a non-empty final else the partial;
  never emit an empty transcript; on empty text cancel the feed and return to listening on the same
  capture (via `session_listen`); the UI also treats an empty session transcript by re-listening
  instead of showing the error note. Tests added on both sides.
- L14 — Signing follow-up: the previous session's stable permissions came from a valid ASCII-named
  Apple Development identity (`samuelmauriciolaime@gmail.com`), now expired; the only valid identity
  has an accented CN the packaging script could not pass to codesign by name, so the builds here
  signed with `--sign <sha1>`. Fix: `parseSigningIdentities` in `scripts/package/lib.mjs` reads each
  identity's hash with its name and `package-mac.mjs` signs with the picked identity's hash, so
  plain `pnpm package:mac` keeps one designated requirement (verified: picked the Apple Development
  CN, signs with 09BE27D8C54A7D29B751D29CAE9E3924891A0AA7); 82 package tests pass.
- L15 — Second bug found testing the installed build: after the first turn the chat stays in "Thinking…"
  while the reply is already complete. Cause: a turn with a tool-call preamble assistant message
  (`a1`) followed by the final answer (`a2`) left the streaming speech effect anchored on `a1`
  (`stream.consumed > 0` blocked the retarget), so nothing was spoken for `a2` and
  `voice_session_listen` was never called. Fix: when the streamed message is no longer streaming and
  the newest assistant message is a different one, flush `a1`'s buffered remainder as sentences and
  retarget the stream to `a2` with a fresh consumed/buffer/done state. Tests: preamble then final
  answer speaks both and returns to listening; short unterminated reply flushes and returns; muted
  turn returns to listening silently. Full pnpm test 1265 passed / 24 skipped, typecheck clean.
- L16 — User asked to stop the assistant speaking on every reply as part of continuous mode. Added
  `continuous_speak: bool` (default true) to the desktop config and the continuous status/patch
  (`speak`); no new Tauri command. Settings → Continuous voice mode has a "Speak replies aloud"
  checkbox; with it off (or the header mute on) a continuous session skips streaming and turn-end
  speech but still finishes the turn and calls `voice_session_listen`; the mode-off dictation
  read-aloud path is unchanged. Rust tests 691 passed / 4 ignored, clippy exit 0; pnpm typecheck
  clean, full suite 1270 passed / 24 skipped.
- L17 — User reported continuous mode still spoke after the speak option existed: config.json had no
  `continuous_speak`, so it fell back to the old default `true` (and the setting had never been
  saved). Decision: the continuous mode is silent by default — `DEFAULT_CONTINUOUS_SPEAK = false`
  in Rust, `DEFAULT_SPEAK = false` in the UI and `NO_CONTINUOUS.speak = false`; "Speak replies
  aloud" now turns speech ON from an unchecked start. Tests: default/missing config is silent,
  explicit `speak: true` speaks, session still calls `voice_session_listen`; checkbox initial
  render `checked={continuous?.speak === true}`. cargo test 692 passed / 4 ignored, clippy exit 0;
  pnpm typecheck clean, full suite 1273 passed / 24 skipped.
