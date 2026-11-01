# Voice language: one source of truth

The Settings language selector decides the language of every reading path (native `say`, the browser, OpenAI).
Engine order (OpenAI first, else the system voice) stays as it is.

## Specs

S1. Engine order is untouched: "el orden de motores ya esta bien (OpenAI primero, si no el TTS del sistema), no se toca."

S2. The Settings language selector is the only source of truth: "el selector de idioma de Ajustes tiene que ser la UNICA fuente de verdad del idioma de voz".

S3. Every reading path speaks that language: "todos los caminos de lectura (nativo, web y OpenAI) tienen que hablar en ese idioma" — `speak_text { locale }` for the native voice, `utterance.lang` for `speechSynthesis`, and `instructions` for OpenAI (the speech model has no language parameter).

S4. The language of the reply's text never decides: "Hoy el usuario lo tiene en espanol, asi que todo tiene que sonar en espanol." With `es-ES` chosen, an English-looking answer is still read in Spanish.

S5. `""` (Automatic) keeps following the system language (`navigator.language`), so the selector still decides that case.

S6. A test fixes that the chosen language wins over automatic detection, and the app compiles and installs: "con test que fije que el idioma elegido manda sobre cualquier deteccion automatica, compila, instala".

## Tasks

| ID | Specs | Route | Commit |
| --- | --- | --- | --- |
| T1 | S2, S3, S4, S6 | inline: RED tests (ui, protocol, daemon, speech.rs) | 201f68e |
| T2 | S2, S3, S5 | inline: `speechLanguage()` + both panel reading paths, drop `guessLanguage` | 201f68e |
| T3 | S3 | inline: `voice_speak { locale? }` in the protocol, bridge, and OpenAI `instructions` | 201f68e |
| T4 | S3, S4 | inline: `speech.rs` prefers the language's voice for the exact region, then its shipped voices (Mónica, Paulina) over a novelty voice of the same region | 201f68e |
| T5 | S2, S3 | inline: Settings label and `docs/design.md` describe the one source | 201f68e |
| T6 | S6 | inline: vitest (921 passed), cargo test (15 speech tests), typecheck, lint | 201f68e |
| T7 | S6 | inline: build and install the app | 201f68e |

## Log

L1 (user, verbatim): "Decision del usuario sobre lo que encontraste: el orden de motores ya esta bien (OpenAI primero, si no el TTS del sistema), no se toca. Lo unico a unificar es el idioma: el selector de idioma de Ajustes tiene que ser la UNICA fuente de verdad del idioma de voz, y todos los caminos de lectura (nativo, web y OpenAI) tienen que hablar en ese idioma. Hoy el usuario lo tiene en espanol, asi que todo tiene que sonar en espanol. Implementalo, con test que fije que el idioma elegido manda sobre cualquier deteccion automatica, compila, instala y contame en tres lineas."

L2 (evidence, read-only investigation before this task): the three reading paths are `packages/daemon/src/voice.ts` (`gpt-4o-mini-tts`, voice `alloy`, no language), `apps/desktop/src-tauri/src/speech.rs` (`say -v`), and `packages/ui/src/useVoice.ts:177` (`speechSynthesis`). The language came from `guessLanguage()` (a stopword heuristic) with `navigator.language` as fallback, and `voiceLanguage()` fed only the recognizer: `SettingsPanel.tsx:329` said "the language macOS speech listens in".

L3 (implementation, 201f68e): the selector resolves the language once in `speechLanguage()`; the panel sends it on all three paths and `guessLanguage` is gone. On this machine `say -v ?` lists Eddy (es_ES) before Mónica, so `pick_voice` now checks the language's own voice for the exact region before the installed order; `es_MX` still reads with Paulina.
L4 (installed): `pnpm package:mac` built and signed the app; `/Applications/Gentle Dot.app` was replaced by swapping the bundle (a `ditto` over the running bundle leaves an invalid seal). The installed `cli.mjs` carries the `instructions` line. The running app keeps the old build until it restarts.
