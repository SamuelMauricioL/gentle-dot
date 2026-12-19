/**
 * Orca agents bridge, loaded into the engine with `-e` (docs/orca-agents.md).
 *
 * Two tools, both through the Orca CLI the user already has installed, so nothing here reads Orca's
 * private files or calls its runtime directly:
 *
 * - `orca_show_agent` brings an agent that is already open in Orca to the front and selects it.
 *   Orca's CLI can select a terminal tab (`terminal switch --terminal <handle>`) and can focus the
 *   window (`window focus main`) and a git workspace (`worktree activate`). It cannot select a chat
 *   tab, and it cannot activate a folder workspace; when that is what the user asked for, the tool
 *   says exactly how far it got and never claims the tab is selected. The assistant has screen
 *   control to finish a chat tab, or the user clicks it.
 * - `orca_new_session` starts a Pi (or another installed agent) session on a named project or folder
 *   with `--focus`, which does select the new tab, chat or terminal alike.
 *
 * A query is never guessed: when several agents or workspaces match, the tool lists them and moves
 * nothing. The extension registers nothing when the Orca CLI is not on this machine.
 *
 * This file has no dependencies besides Node, so the engine loads it as is.
 */
import { execFile } from "node:child_process";
import { accessSync, constants, statSync } from "node:fs";
import { homedir } from "node:os";
import { basename, delimiter, join } from "node:path";
import { promisify } from "node:util";
import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";

/** The user's escape hatch when Orca's CLI lives somewhere this lookup does not know. */
export const ORCA_CLI_ENV = "GENTLE_DOT_ORCA_CLI";

const BUNDLE_CLI = "/Applications/Orca.app/Contents/Resources/bin/orca";
const CALL_TIMEOUT_MS = 30_000;

/** Runs the Orca CLI and returns its stdout, refusing or not. */
export type OrcaExec = (file: string, args: string[]) => Promise<string>;

export type OrcaEnvelope =
	| { ok: true; result: unknown }
	| { ok: false; error: { code?: string; message: string } };

export interface OrcaDeps {
	cli: string;
	exec?: OrcaExec;
}

export interface OrcaAgent {
	orcaSessionId?: string;
	kind?: string;
	agent?: string;
	state?: string;
	worktreeId?: string;
	workspace?: string;
	repo?: string;
	title?: string;
	paneKey?: string;
}

export interface WorktreeRow {
	worktreeId?: string;
	path?: string;
	repo?: string;
	displayName?: string;
}

export type AgentMatch =
	| { kind: "one"; agent: OrcaAgent }
	| { kind: "many"; agents: OrcaAgent[] }
	| { kind: "none" };

export type WorktreeMatch =
	| { kind: "one"; row: WorktreeRow }
	| { kind: "many"; rows: WorktreeRow[] }
	| { kind: "none" };

export interface OrcaCliOptions {
	env?: NodeJS.ProcessEnv;
	platform?: NodeJS.Platform;
	home?: string;
	isExecutable?: (path: string) => boolean;
}

function executableFile(path: string): boolean {
	try {
		accessSync(path, constants.X_OK);
		return statSync(path).isFile();
	} catch {
		return false;
	}
}

/**
 * Where the Orca CLI is: the documented override first, then PATH (how an installed Orca puts it
 * there), then the macOS app bundle for a Mac where the launcher was never linked into PATH.
 */
export function orcaCliPath(options: OrcaCliOptions = {}): string | undefined {
	const env = options.env ?? process.env;
	const explicit = env[ORCA_CLI_ENV]?.trim();
	if (explicit) return explicit;
	const isExecutable = options.isExecutable ?? executableFile;
	const platform = options.platform ?? process.platform;
	// Batch shims are left out on purpose: Node cannot start a `.cmd` or `.bat` without a shell,
	// and these tools never run the CLI through one.
	const names = platform === "win32" ? ["orca.exe", "orca"] : ["orca"];
	const searchPath = env.PATH ?? env.Path ?? "";
	for (const folder of searchPath.split(delimiter)) {
		const trimmed = folder.trim().replace(/^"|"$/g, "");
		if (trimmed === "") continue;
		for (const name of names) {
			const candidate = join(trimmed, name);
			if (isExecutable(candidate)) return candidate;
		}
	}
	if (platform === "darwin") {
		const home = options.home ?? homedir();
		for (const candidate of [
			join(home, "Applications", "Orca.app", "Contents", "Resources", "bin", "orca"),
			BUNDLE_CLI,
		]) {
			if (isExecutable(candidate)) return candidate;
		}
	}
	return undefined;
}

/** Orca answers with a JSON envelope on stdout; anything else is reported, never thrown. */
export function parseEnvelope(stdout: string): OrcaEnvelope {
	let parsed: unknown;
	try {
		parsed = JSON.parse(stdout);
	} catch {
		const text = stdout.trim();
		return { ok: false, error: { message: text === "" ? "Orca printed nothing" : text } };
	}
	const record = asRecord(parsed);
	if (record.ok === true) return { ok: true, result: record.result };
	const error = asRecord(record.error);
	const message = asString(error.message) ?? asString(record.message) ?? "Orca refused the command";
	const code = asString(error.code);
	return { ok: false, error: { ...(code ? { code } : {}), message } };
}

async function execOrca(file: string, args: string[]): Promise<string> {
	try {
		const { stdout } = await promisify(execFile)(file, args, {
			timeout: CALL_TIMEOUT_MS,
			maxBuffer: 8 * 1024 * 1024,
			windowsHide: true,
		});
		return stdout;
	} catch (error) {
		// A refusal still prints the envelope; only a missing binary or a broken pipe has none.
		const failure = error as { stdout?: unknown; stderr?: unknown; message?: string };
		if (typeof failure.stdout === "string" && failure.stdout.trim() !== "") return failure.stdout;
		const stderr = typeof failure.stderr === "string" ? failure.stderr.trim() : "";
		return JSON.stringify({ ok: false, error: { message: stderr || failure.message || `${file} failed` } });
	}
}

async function run(exec: OrcaExec, cli: string, args: string[]): Promise<OrcaEnvelope> {
	try {
		return parseEnvelope(await exec(cli, args));
	} catch (error) {
		return { ok: false, error: { message: error instanceof Error ? error.message : String(error) } };
	}
}

function asRecord(value: unknown): Record<string, unknown> {
	return typeof value === "object" && value !== null ? (value as Record<string, unknown>) : {};
}

function asString(value: unknown): string | undefined {
	return typeof value === "string" && value !== "" ? value : undefined;
}

function records(value: unknown): unknown[] {
	return Array.isArray(value) ? value : [];
}

function agentsOf(envelope: OrcaEnvelope, field: string): OrcaAgent[] {
	if (!envelope.ok) return [];
	return records(asRecord(envelope.result)[field]).map((entry) => asRecord(entry) as OrcaAgent);
}

/**
 * The agent the user means: its session id first (exact, never ambiguous), then an exact title, then
 * one agent whose title contains the words, then one agent whose workspace or repository does.
 * Anything that fits more than one agent comes back as a list to ask about.
 */
export function findAgent(agents: OrcaAgent[], query: string): AgentMatch {
	const text = query.trim().toLowerCase();
	if (text === "") return { kind: "none" };
	const session = text.replace(/^orca_session_id:/, "");
	const bySession = agents.find((agent) => (agent.orcaSessionId ?? "").toLowerCase() === session);
	if (bySession) return { kind: "one", agent: bySession };
	const title = (agent: OrcaAgent) => (agent.title ?? "").toLowerCase();
	const place = (agent: OrcaAgent) => `${agent.workspace ?? ""} ${agent.repo ?? ""}`.toLowerCase();
	for (const pick of [
		(agent: OrcaAgent) => title(agent) === text,
		(agent: OrcaAgent) => title(agent).includes(text),
		(agent: OrcaAgent) => place(agent).includes(text),
	]) {
		const matches = agents.filter(pick);
		const first = matches[0];
		if (matches.length === 1 && first) return { kind: "one", agent: first };
		if (matches.length > 1) return { kind: "many", agents: matches };
	}
	return { kind: "none" };
}

/** The workspace the user names, by repository, display name, folder name, or a piece of one. */
export function findWorktree(rows: WorktreeRow[], query: string): WorktreeMatch {
	const text = query.trim().toLowerCase();
	if (text === "") return { kind: "none" };
	const names = (row: WorktreeRow) =>
		[row.repo, row.displayName, row.path ? basename(row.path) : undefined]
			.filter((value): value is string => typeof value === "string" && value !== "")
			.map((value) => value.toLowerCase());
	for (const pick of [
		(row: WorktreeRow) => names(row).includes(text),
		(row: WorktreeRow) => names(row).some((name) => name.includes(text)),
	]) {
		const matches = rows.filter(pick);
		const first = matches[0];
		if (matches.length === 1 && first) return { kind: "one", row: first };
		if (matches.length > 1) return { kind: "many", rows: matches };
	}
	return { kind: "none" };
}

function describeAgent(agent: OrcaAgent): string {
	const where = [agent.workspace, agent.state].filter(Boolean).join(", ");
	return `- "${agent.title ?? "(untitled)"}"${where ? ` (${where})` : ""} — orca_session_id:${agent.orcaSessionId ?? "?"}`;
}

function describeWorktree(row: WorktreeRow): string {
	const label = [row.repo, row.displayName].filter(Boolean).join(" — ");
	return `- ${label || "(unnamed)"} — ${row.path ?? "?"}`;
}

/** The terminal handle `agent show` reports for a terminal agent, wherever it puts it. */
function terminalHandleIn(places: unknown[]): string | undefined {
	for (const place of places) {
		for (const value of Object.values(asRecord(place))) {
			if (typeof value === "string" && value.startsWith("term_")) return value;
		}
	}
	return undefined;
}

/** The documented join when `agent show` has no handle: paneKey to `terminal list` tab and leaf. */
async function handleFromPaneKey(exec: OrcaExec, cli: string, agent: OrcaAgent): Promise<string | undefined> {
	let paneKey = asString(agent.paneKey);
	const ps = await run(exec, cli, ["worktree", "ps", "--json"]);
	if (ps.ok) {
		for (const row of records(asRecord(ps.result).worktrees)) {
			for (const entry of records(asRecord(row).agents)) {
				const record = asRecord(entry);
				const found = asString(record.paneKey);
				if (found && asString(record.orcaSessionId) === agent.orcaSessionId) paneKey = found;
			}
		}
	}
	if (!paneKey) return undefined;
	const list = await run(exec, cli, ["terminal", "list", "--include-visual-layouts", "--json"]);
	if (!list.ok) return undefined;
	for (const row of records(asRecord(list.result).terminals)) {
		const record = asRecord(row);
		const handle = asString(record.handle);
		if (handle && `${asString(record.tabId) ?? ""}:${asString(record.leafId) ?? ""}` === paneKey)
			return handle;
	}
	return undefined;
}

/**
 * Brings the Orca agent the user named to the front and selects it. Returns the text the model
 * reads: what was selected, what Orca would not select, or which candidates to ask about.
 */
export async function showAgent(query: string, deps: OrcaDeps): Promise<string> {
	const exec = deps.exec ?? execOrca;
	const listed = await run(exec, deps.cli, ["agent", "list", "--json"]);
	if (!listed.ok) return `Orca could not list its agents: ${listed.error.message}`;
	const agents = agentsOf(listed, "agents");
	const match = findAgent(agents, query);
	if (match.kind === "none") {
		const open = agents.map(describeAgent).join("\n");
		return `No agent in Orca matches "${query}".${open ? ` Open agents:\n${open}` : " Orca has no open agents."}`;
	}
	if (match.kind === "many") {
		return `Several agents in Orca match "${query}". Ask the user which one they mean, then call this tool again with that agent's session id:\n${match.agents.map(describeAgent).join("\n")}`;
	}
	const agent = match.agent;
	const id = agent.orcaSessionId ?? "";
	const title = agent.title ?? id;
	// Without this the selected tab can stay behind another app, so it is said only when confirmed.
	const focus = await run(exec, deps.cli, ["window", "focus", "main", "--json"]);
	const focused = focus.ok && asRecord(focus.result).focused === true;
	const front = focused
		? "Orca is in front"
		: `Orca's window did not confirm the focus${focus.ok ? "" : `: ${focus.error.message}`}`;

	if (agent.kind === "terminal") {
		const shown = await run(exec, deps.cli, ["agent", "show", `orca_session_id:${id}`, "--json"]);
		const places = shown.ok ? records(asRecord(shown.result).places) : [];
		const handle = terminalHandleIn(places) ?? (await handleFromPaneKey(exec, deps.cli, agent));
		if (handle) {
			const switched = await run(exec, deps.cli, ["terminal", "switch", "--terminal", handle, "--json"]);
			if (switched.ok && asRecord(switched.result).navigated !== false) {
				return focused
					? `Orca is in front with the terminal agent "${title}" selected (${handle}).`
					: `${front}, but the terminal agent "${title}" was selected (${handle}). Check that Orca is visible before telling the user.`;
			}
			const why = switched.ok ? "no Orca window confirmed the switch" : switched.error.message;
			return `Orca could not show the terminal agent "${title}" (${handle}): ${why}.`;
		}
	}

	const worktreeId = agent.worktreeId ?? "";
	let workspace: string;
	if (worktreeId.startsWith("folder:")) {
		workspace = "Orca's CLI cannot activate a folder workspace";
	} else if (worktreeId !== "") {
		const activated = await run(exec, deps.cli, [
			"worktree",
			"activate",
			"--worktree",
			`id:${worktreeId}`,
			"--json",
		]);
		if (activated.ok && asRecord(activated.result).activated === true) workspace = "Orca is on its workspace";
		else {
			const why = activated.ok ? "Orca reported no activation" : activated.error.message;
			workspace = `its workspace did not switch (${why})`;
		}
	} else {
		workspace = "the agent names no workspace";
	}
	if (agent.kind === "terminal") {
		return `${front}, ${workspace}, but the terminal agent "${title}" (orca_session_id:${id}) has no terminal handle Orca will report, so it could not be selected: tell the user the terminal tab is "${title}". Never say it is selected.`;
	}
	return `${front}, ${workspace}, and the agent "${title}" (orca_session_id:${id}) lives there, but Orca's CLI cannot select a chat tab: tell the user the tab titled "${title}" is the one to open, or click it with screen control. Never say the tab is selected.`;
}

export interface OpenSessionInput {
	project: string;
	prompt?: string;
	agent?: string;
}

function folderSelector(project: string): string | undefined {
	const trimmed = project.trim();
	const stripped = trimmed.startsWith("path:") ? trimmed.slice("path:".length) : trimmed;
	if (stripped.startsWith("~")) return `path:${join(homedir(), stripped.slice(1))}`;
	const absolute =
		stripped.startsWith("/") ||
		stripped.startsWith("./") ||
		stripped.startsWith("../") ||
		/^[A-Za-z]:[\\/]/.test(stripped);
	return absolute ? `path:${stripped}` : undefined;
}

/**
 * Starts a session in Orca on the project the user named and asks Orca to focus it. `--focus` is the
 * one switch Orca offers for both chat and terminal tabs, which is why a new session can be selected
 * while an existing chat tab cannot.
 */
export async function openSession(input: OpenSessionInput, deps: OrcaDeps): Promise<string> {
	const exec = deps.exec ?? execOrca;
	const project = input.project.trim();
	if (project === "") return "Tell me which project or folder the new session should open in.";
	let selector = folderSelector(project);
	if (!selector) {
		const ps = await run(exec, deps.cli, ["worktree", "ps", "--json"]);
		if (!ps.ok) return `Orca could not list its workspaces: ${ps.error.message}`;
		const rows: WorktreeRow[] = records(asRecord(ps.result).worktrees).map(
			(entry) => asRecord(entry) as WorktreeRow,
		);
		const match = findWorktree(rows, project);
		if (match.kind === "none") return `No Orca workspace matches "${project}". Pass its folder path instead.`;
		if (match.kind === "many") {
			return `Several Orca workspaces match "${project}". Ask the user which one they mean:\n${match.rows.map(describeWorktree).join("\n")}`;
		}
		const path = asString(match.row.path);
		if (!path) return `The Orca workspace "${project}" has no folder path to start a session in.`;
		selector = `path:${path}`;
	}
	const args = ["agent", "launch", "--agent", input.agent?.trim() || "pi", "--worktree", selector, "--focus"];
	if (input.prompt?.trim()) args.push("--prompt", input.prompt.trim());
	args.push("--json");
	const launched = await run(exec, deps.cli, args);
	if (!launched.ok) return `Orca could not start the session: ${launched.error.message}`;
	const result = asRecord(launched.result);
	// Real shape: result.outcome.{kind,sessionId,handle,tabId}. The launch.* and result.sessionId
	// reads are defensive extras for older or differing envelopes.
	const outcome = asRecord(result.outcome);
	const launch = asRecord(result.launch);
	const launchOutcome = asRecord(launch.outcome);
	const kindWord = asString(outcome.kind) ?? asString(launchOutcome.kind);
	const kind = kindWord === "structured" ? "chat" : (kindWord ?? "agent");
	const id =
		asString(outcome.sessionId) ??
		asString(outcome.handle) ??
		asString(outcome.tabId) ??
		asString(launchOutcome.sessionId) ??
		asString(launchOutcome.handle) ??
		asString(result.sessionId) ??
		asString(launch.sessionId) ??
		"";
	return `Orca started a new ${kind} session on ${selector} and focused it${id ? ` (${id})` : ""}.`;
}

/** `orca_show_agent`: select the agent the user names in Orca, or list the ones that match. */
export const SHOW_AGENT_TOOL = {
	name: "orca_show_agent",
	label: "Show an Orca agent",
	description:
		"Bring an agent that is already open in Orca to the front and select its tab. Pass its name (the tab title), its workspace, or its Orca session id. When several agents match it lists them instead of choosing.",
	promptGuidelines: [
		"When the user asks to see, open or switch to an agent in Orca, call orca_show_agent with the name or session id they mean. Never guess between the candidates it lists: ask which one. If it says Orca cannot select a chat tab, use screen control to click that tab or tell the user which one to open, and never say it is selected.",
	],
	parameters: {
		type: "object",
		properties: {
			agent: { type: "string", description: "The agent's tab title, workspace, or Orca session id." },
		},
		required: ["agent"],
		additionalProperties: false,
	},
} as const;

/** `orca_new_session`: a new Pi session on a project's workspace, focused. */
export const NEW_SESSION_TOOL = {
	name: "orca_new_session",
	label: "Open a new Orca session",
	description:
		"Start a new agent session in Orca on a project's workspace and select it. Pass the Orca project name or the folder path; Pi is the agent unless another installed id is given. When two workspaces share the name it lists them instead of choosing.",
	promptGuidelines: [
		"When the user asks to open another session on a project in Orca (for example another session of mine on this project), call orca_new_session with that project's name or folder. Ask which one when it lists candidates.",
	],
	parameters: {
		type: "object",
		properties: {
			project: { type: "string", description: "The Orca project name or the folder path of its workspace." },
			prompt: { type: "string", description: "Optional brief the new session starts with." },
			agent: { type: "string", description: "An installed Orca agent id; Pi by default." },
		},
		required: ["project"],
		additionalProperties: false,
	},
} as const;

export interface OrcaAgentsOptions {
	cli?: string;
	exec?: OrcaExec;
	cliOptions?: OrcaCliOptions;
}

/**
 * Entry point, loaded with `-e`. Nothing is registered when Orca is not installed on this machine, so
 * the model sees no tool it cannot use and no prompt line about an app the user does not have.
 */
export default function orcaAgents(pi: ExtensionAPI, options: OrcaAgentsOptions = {}): void {
	const cli = options.cli ?? orcaCliPath(options.cliOptions);
	if (!cli) return;
	const deps: OrcaDeps = { cli, ...(options.exec ? { exec: options.exec } : {}) };
	pi.registerTool({
		...SHOW_AGENT_TOOL,
		promptGuidelines: [...SHOW_AGENT_TOOL.promptGuidelines],
		parameters: SHOW_AGENT_TOOL.parameters as never,
		async execute(_toolCallId, params) {
			const query = asString(asRecord(params).agent) ?? "";
			return { content: [{ type: "text", text: await showAgent(query, deps) }], details: {} };
		},
	});
	pi.registerTool({
		...NEW_SESSION_TOOL,
		promptGuidelines: [...NEW_SESSION_TOOL.promptGuidelines],
		parameters: NEW_SESSION_TOOL.parameters as never,
		async execute(_toolCallId, params) {
			const input = asRecord(params);
			const project = asString(input.project) ?? "";
			const prompt = asString(input.prompt);
			const agent = asString(input.agent);
			return {
				content: [
					{
						type: "text",
						text: await openSession(
							{ project, ...(prompt ? { prompt } : {}), ...(agent ? { agent } : {}) },
							deps,
						),
					},
				],
				details: {},
			};
		},
	});
}
