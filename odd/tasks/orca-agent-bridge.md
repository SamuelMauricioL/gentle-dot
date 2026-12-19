# Orca agent bridge

Give Gentle Dot two Orca capabilities through the installed Orca CLI: select an agent already open in
Orca so the user sees it, and open another session of itself on the Gentle Dot worktree.

## Specs

S1: "Quiero que a Gendel Doc le agreguemos la capacidad de que pueda seleccionar y colocar a cualquier agente que esté dentro de Orca en primer plano, o sea que yo lo puedo ver. Que esté seleccionado en la UI. No sé si hay alguna forma más técnica de escribir esto, pero eso es lo que necesito."

S2: "Además de eso, en caso de que le pida abre una sesión de pie sobre el work. The project of Gendle dot, and so we have another session of P if I do, if you cier. Basically, I see the selection and selection. Basically, I don't know if it would be a skill that he could use, or if we do directly in the present."

S3: "necesitamos una nueva versión? si es así entonces dale genera e instala y me avisas"

S4: "si dale crea el PR si hubo cambios por mergear a nuestro fork"

## Tasks

T1 (S1, S2) inline extension, daemon wiring, prompt and tests — 2c8d9e3
T2 (S1, S2) docs/orca-agents.md and docs/design.md — abdefaf
T3 (S3) build, smoke and install the signed macOS build — no commit
T4 (S4) branch, PR to origin main — pending

## Log

L1: "Quiero que a Gendel Doc le agreguemos la capacidad de que pueda seleccionar y colocar a cualquier agente que esté dentro de Orca en primer plano, o sea que yo lo puedo ver. Que esté seleccionado en la UI. No sé si hay alguna forma más técnica de escribir esto, pero eso es lo que necesito. Además de eso, en caso de que le pida abre una sesión de pie sobre el work. The project of Gendle dot, and so we have another session of P if I do, if you cier. Basically, I see the selection and selection. Basically, I don't know if it would be a skill that he could use, or if we do directly in the present."

L2: Orca 1.4.314 CLI measured: `window focus main`, `terminal switch --terminal <handle>`,
`worktree activate --worktree id:<id>` (git worktrees only) and `agent launch --focus` work; no CLI
command selects an existing chat tab (`terminal_unsupported_for_agent_session`), so S1 reaches a
chat as window plus workspace in front, with the tab named for the user or clicked by screen control.

L3: Build 1 broke in the bundle: an extension path constant defined inside `src/extensions/` resolved to
`daemon/orca-agents.ts`. The DMG smoke (`package-mac.mjs --check-dmg`) caught it; the constant moved to
`daemon.ts`. Build 2 smoke: ok, installed over `/Applications/Gentle Dot.app` with the same designated
requirement.

L4 (S3): "necesitamos una nueva versión? si es así entonces dale genera e instala y me avisas" ->
version stays 0.1.0 (unreleased); signed with "Gentle Dot Local Signing" to keep macOS grants.

L5 (S4): "si dale crea el PR si hubo cambios por mergear a nuestro fork" -> delivery shape: one PR to
`origin` (`SamuelMauricioL/gentle-dot`) `main`; the human asked for "el PR". Slice boundary: 996
authored lines across 3 commits (2c8d9e3 code+tests+prompt, abdefaf docs, and this document), past the
~400-line advisory because a single behavior carries its tests.

L6: Native review (lineage review-765fa851fa8a80d1, lenses resilience/readability/reliability) returned
correction_required with six blocking findings and a 200-line correction budget; the plan declared 170
diff lines. Corrected: identity.md now gates the Orca paragraph on the tools being available; Windows
PATH lookup no longer selects `.cmd`/`.bat` shims this exec path cannot launch; `showAgent` claims
only confirmed `focused: true` and `activated: true` and reports a missing terminal handle as such;
the per-user macOS bundle path no longer doubles `Applications`.
