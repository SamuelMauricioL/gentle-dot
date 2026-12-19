import { describe, expect, it } from "vitest";
import {
	findAgent,
	findWorktree,
	type OrcaExec,
	openSession,
	orcaCliPath,
	parseEnvelope,
	showAgent,
} from "../src/extensions/orca-agents.ts";

const CLI = "/opt/homebrew/bin/orca";

/** Orca's CLI answers with a JSON envelope on stdout, even when it refuses. */
function json(value: unknown): string {
	return JSON.stringify(value);
}

function envelope(result: unknown): string {
	return json({ id: "1", ok: true, result });
}

function failure(code: string, message: string): string {
	return json({ id: "1", ok: false, error: { code, message } });
}

/**
 * Records every CLI call and answers by command. A call the test did not script is a failure:
 * focus moves the user's screen, so an unexpected one must never pass silently.
 */
function fakeOrca(answers: Record<string, string>) {
	const calls: string[][] = [];
	const exec: OrcaExec = async (_file, args) => {
		calls.push(args);
		const key = args.slice(0, 2).join(" ");
		const answer = answers[key];
		if (answer === undefined) throw new Error(`unexpected orca call: ${args.join(" ")}`);
		return answer;
	};
	return { exec, calls };
}

const chatAgent = {
	orcaSessionId: "dc20c93e-73f1-414b-927a-e0550275a2d4",
	kind: "chat",
	agent: "pi",
	state: "done",
	worktreeId: "600dd21b-a665-4b08-93e4-7741fa23d774::/work/gentle-dot",
	workspace: "main",
	repo: "gentle-dot",
	paneKey: "structured-agent-session-dc20c93e:fa4b4ada",
	title: "este es el fork nuestro del repo original?",
};

const botAgent = {
	orcaSessionId: "76f920ea-86c0-452f-bf29-fb214a4db308",
	kind: "chat",
	agent: "pi",
	state: "done",
	worktreeId: "folder:04a21b14-9923-4876-8de5-fc27f6a377b8",
	workspace: "New bot",
	title: "New bot",
};

const terminalAgent = {
	orcaSessionId: "0a1b2c3d-1111-4222-8333-444455556666",
	kind: "terminal",
	agent: "codex",
	state: "working",
	worktreeId: "600dd21b-a665-4b08-93e4-7741fa23d774::/work/gentle-dot",
	workspace: "main",
	repo: "gentle-dot",
	paneKey: "tab-7:leaf-9",
	title: "arreglar el CI",
};

describe("orcaCliPath", () => {
	it("prefers an explicit path over everything else", () => {
		expect(
			orcaCliPath({
				env: { GENTLE_DOT_ORCA_CLI: "/custom/orca", PATH: "/usr/bin" },
				platform: "darwin",
				isExecutable: () => false,
			}),
		).toBe("/custom/orca");
	});

	it("finds orca on PATH", () => {
		expect(
			orcaCliPath({
				env: { PATH: "/usr/bin:/opt/homebrew/bin" },
				platform: "darwin",
				isExecutable: (path) => path === "/opt/homebrew/bin/orca",
			}),
		).toBe("/opt/homebrew/bin/orca");
	});

	it("falls back to the macOS app bundle when PATH has none", () => {
		expect(
			orcaCliPath({
				env: { PATH: "/usr/bin" },
				platform: "darwin",
				isExecutable: (path) => path === "/Applications/Orca.app/Contents/Resources/bin/orca",
			}),
		).toBe("/Applications/Orca.app/Contents/Resources/bin/orca");
	});

	it("reports nothing when Orca is not installed", () => {
		expect(
			orcaCliPath({ env: { PATH: "/usr/bin" }, platform: "linux", isExecutable: () => false }),
		).toBeUndefined();
	});

	it("finds the per-user macOS bundle without doubling Applications", () => {
		const perUser = "/Users/x/Applications/Orca.app/Contents/Resources/bin/orca";
		expect(
			orcaCliPath({
				env: { PATH: "/usr/bin" },
				platform: "darwin",
				home: "/Users/x",
				isExecutable: (path) => path === perUser,
			}),
		).toBe(perUser);
	});

	it("never selects a Windows batch shim it cannot launch", () => {
		expect(
			orcaCliPath({
				env: { PATH: "/tools" },
				platform: "win32",
				isExecutable: (path) => path === "/tools/orca.cmd" || path === "/tools/orca.bat",
			}),
		).toBeUndefined();
		expect(
			orcaCliPath({
				env: { PATH: "/tools" },
				platform: "win32",
				isExecutable: (path) => path === "/tools/orca.cmd" || path === "/tools/orca.exe",
			}),
		).toBe("/tools/orca.exe");
	});
});

describe("parseEnvelope", () => {
	it("reads a result", () => {
		expect(parseEnvelope(envelope({ agents: [] }))).toEqual({ ok: true, result: { agents: [] } });
	});

	it("keeps the refusal's message", () => {
		expect(parseEnvelope(failure("terminal_handle_stale", "no live terminal"))).toEqual({
			ok: false,
			error: { code: "terminal_handle_stale", message: "no live terminal" },
		});
	});

	it("reports a non-JSON answer instead of crashing", () => {
		const parsed = parseEnvelope("command not found");
		expect(parsed.ok).toBe(false);
		if (!parsed.ok) expect(parsed.error.message).toContain("command not found");
	});
});

describe("findAgent", () => {
	it("finds an agent by its session id, with or without the prefix", () => {
		expect(findAgent([chatAgent, botAgent], "orca_session_id:76f920ea-86c0-452f-bf29-fb214a4db308")).toEqual({
			kind: "one",
			agent: botAgent,
		});
		expect(findAgent([chatAgent, botAgent], "76f920ea-86c0-452f-bf29-fb214a4db308")).toEqual({
			kind: "one",
			agent: botAgent,
		});
	});

	it("prefers an exact title over another title that contains it", () => {
		const wider = { ...chatAgent, orcaSessionId: "other", title: "New bot — pruebas" };
		expect(findAgent([wider, botAgent], "new bot")).toEqual({ kind: "one", agent: botAgent });
	});

	it("finds one agent by a piece of its title", () => {
		expect(findAgent([chatAgent, botAgent], "fork nuestro")).toEqual({ kind: "one", agent: chatAgent });
	});

	it("lists every candidate instead of choosing between them", () => {
		const one = { ...chatAgent, title: "CI roto" };
		const other = { ...chatAgent, orcaSessionId: "other", title: "CI verde" };
		const match = findAgent([one, other], "CI");
		expect(match.kind).toBe("many");
	});

	it("reports no match", () => {
		expect(findAgent([chatAgent, botAgent], "jira")).toEqual({ kind: "none" });
	});
});

describe("findWorktree", () => {
	const rows = [
		{
			worktreeId: "repo::/work/gentle-dot",
			path: "/work/gentle-dot",
			repo: "gentle-dot",
			displayName: "main",
		},
		{
			worktreeId: "repo::/work/gentle-dot-wt",
			path: "/work/gentle-dot-wt",
			repo: "gentle-dot",
			displayName: "fix",
		},
		{ worktreeId: "folder:1", path: "/work/bots/new-bot", repo: "Bots", displayName: "New bot" },
	];

	it("finds the only worktree of a project", () => {
		expect(findWorktree(rows, "New bot")).toEqual({ kind: "one", row: rows[2] });
	});

	it("lists the candidates when a project has several worktrees", () => {
		expect(findWorktree(rows, "gentle-dot").kind).toBe("many");
	});

	it("reports no match", () => {
		expect(findWorktree(rows, "flashplan")).toEqual({ kind: "none" });
	});
});

describe("showAgent", () => {
	it("brings Orca forward for a chat agent and says its tab cannot be selected from the CLI", async () => {
		const { exec, calls } = fakeOrca({
			"agent list": envelope({ agents: [chatAgent, botAgent] }),
			"window focus": envelope({ windowKey: "main", focused: true }),
			"agent show": envelope({ kind: "chat", places: [{ ...chatAgent }] }),
			"worktree activate": envelope({ activated: true }),
		});
		const text = await showAgent("fork nuestro", { cli: CLI, exec });
		expect(calls).toContainEqual(["window", "focus", "main", "--json"]);
		expect(calls).toContainEqual([
			"worktree",
			"activate",
			"--worktree",
			"id:600dd21b-a665-4b08-93e4-7741fa23d774::/work/gentle-dot",
			"--json",
		]);
		expect(calls.some((args) => args[0] === "terminal")).toBe(false);
		expect(text).toContain(chatAgent.title);
		expect(text).toContain("chat tab");
	});

	it("does not claim a folder workspace was switched, because Orca cannot activate one", async () => {
		const { exec, calls } = fakeOrca({
			"agent list": envelope({ agents: [chatAgent, botAgent] }),
			"window focus": envelope({ windowKey: "main", focused: true }),
			"agent show": envelope({ kind: "chat", places: [{ ...botAgent }] }),
		});
		const text = await showAgent("New bot", { cli: CLI, exec });
		expect(calls.some((args) => args[0] === "worktree")).toBe(false);
		expect(text).toContain("New bot");
	});

	it("selects a terminal agent's tab through its handle", async () => {
		const { exec, calls } = fakeOrca({
			"agent list": envelope({ agents: [terminalAgent] }),
			"window focus": envelope({ windowKey: "main", focused: true }),
			"agent show": envelope({
				kind: "terminal",
				places: [{ ...terminalAgent, terminalHandle: "term_abc123" }],
			}),
			"terminal switch": envelope({ navigated: true }),
		});
		const text = await showAgent("arreglar el CI", { cli: CLI, exec });
		expect(calls).toContainEqual(["terminal", "switch", "--terminal", "term_abc123", "--json"]);
		expect(text).toContain(terminalAgent.title);
		expect(text).not.toContain("cannot select");
	});

	it("finds a terminal agent's handle through its paneKey when agent show has none", async () => {
		const { exec, calls } = fakeOrca({
			"agent list": envelope({ agents: [terminalAgent] }),
			"window focus": envelope({ windowKey: "main", focused: true }),
			"agent show": envelope({ kind: "terminal", places: [{ ...terminalAgent }] }),
			"worktree ps": envelope({
				worktrees: [
					{
						worktreeId: terminalAgent.worktreeId,
						path: "/work/gentle-dot",
						repo: "gentle-dot",
						agents: [{ orcaSessionId: terminalAgent.orcaSessionId, paneKey: "tab-7:leaf-9" }],
					},
				],
			}),
			"terminal list": envelope({
				terminals: [{ handle: "term_fromjoin", tabId: "tab-7", leafId: "leaf-9" }],
			}),
			"terminal switch": envelope({ navigated: true }),
		});
		await showAgent("arreglar el CI", { cli: CLI, exec });
		expect(calls).toContainEqual(["terminal", "switch", "--terminal", "term_fromjoin", "--json"]);
	});

	it("moves nothing when several agents match", async () => {
		const { exec, calls } = fakeOrca({
			"agent list": envelope({
				agents: [
					{ ...chatAgent, title: "gentle-dot: CI" },
					{ ...chatAgent, orcaSessionId: "second", title: "gentle-dot: revisión" },
				],
			}),
		});
		const text = await showAgent("gentle-dot", { cli: CLI, exec });
		expect(calls).toEqual([["agent", "list", "--json"]]);
		expect(text).toContain("orca_session_id:dc20c93e-73f1-414b-927a-e0550275a2d4");
		expect(text).toContain("orca_session_id:second");
	});

	it("names the open agents when nothing matches", async () => {
		const { exec, calls } = fakeOrca({ "agent list": envelope({ agents: [botAgent] }) });
		const text = await showAgent("jira", { cli: CLI, exec });
		expect(calls).toEqual([["agent", "list", "--json"]]);
		expect(text).toContain("jira");
		expect(text).toContain("New bot");
	});

	it("reports the CLI refusal instead of pretending it moved", async () => {
		const { exec } = fakeOrca({
			"agent list": failure("orca_not_running", "Orca is not running"),
		});
		const text = await showAgent("New bot", { cli: CLI, exec });
		expect(text).toContain("Orca is not running");
	});

	it("does not claim Orca is in front when the window refuses focus", async () => {
		const { exec } = fakeOrca({
			"agent list": envelope({ agents: [chatAgent] }),
			"window focus": failure("window_unavailable", "no desktop window"),
			"agent show": envelope({ kind: "chat", places: [{ ...chatAgent }] }),
			"worktree activate": envelope({ activated: true }),
		});
		const text = await showAgent("fork nuestro", { cli: CLI, exec });
		expect(text).toContain("did not confirm the focus");
		expect(text).toContain("no desktop window");
		expect(text).not.toContain("Orca is in front");
	});

	it("does not claim the workspace switched when Orca reports no activation", async () => {
		const { exec } = fakeOrca({
			"agent list": envelope({ agents: [chatAgent] }),
			"window focus": envelope({ windowKey: "main", focused: true }),
			"agent show": envelope({ kind: "chat", places: [{ ...chatAgent }] }),
			"worktree activate": envelope({ activated: false }),
		});
		const text = await showAgent("fork nuestro", { cli: CLI, exec });
		expect(text).toContain("did not switch");
	});

	it("names the missing handle when a terminal agent cannot be located", async () => {
		const { exec } = fakeOrca({
			"agent list": envelope({ agents: [terminalAgent] }),
			"window focus": envelope({ windowKey: "main", focused: true }),
			"agent show": envelope({ kind: "terminal", places: [{ ...terminalAgent, paneKey: undefined }] }),
			"worktree ps": envelope({ worktrees: [] }),
			"worktree activate": envelope({ activated: true }),
		});
		const text = await showAgent("arreglar el CI", { cli: CLI, exec });
		expect(text).toContain("no terminal handle");
		expect(text).not.toContain("chat tab");
	});
});

describe("openSession", () => {
	it("opens a Pi session focused on a folder path", async () => {
		const { exec, calls } = fakeOrca({
			"agent launch": envelope({
				outcome: {
					kind: "structured",
					sessionId: "new-1",
					handle: "structured-agent-session-new-1",
					tabId: "structured-agent-session-new-1",
				},
				worktreeId: "repo::/work/gentle-dot",
				receipt: {
					mode: "structured",
					preferred: "structured",
					reason: "user_default",
					detail: "Started a structured chat session, the default for new agent tabs in your settings.",
				},
				operationId: "1797639307561-6848874d079c457789e181b6096650d2",
			}),
		});
		const text = await openSession(
			{ project: "/work/gentle-dot", prompt: "revisa el CI" },
			{ cli: CLI, exec },
		);
		expect(calls).toEqual([
			[
				"agent",
				"launch",
				"--agent",
				"pi",
				"--worktree",
				"path:/work/gentle-dot",
				"--focus",
				"--prompt",
				"revisa el CI",
				"--json",
			],
		]);
		expect(text).toContain("new-1");
		expect(text).toContain("chat");
		expect(text).toContain("path:/work/gentle-dot");
		expect(text).toContain("focused");
	});

	it("resolves a project named by the user against Orca's workspaces", async () => {
		const { exec, calls } = fakeOrca({
			"worktree ps": envelope({
				worktrees: [
					{
						worktreeId: "repo::/work/gentle-dot",
						path: "/work/gentle-dot",
						repo: "gentle-dot",
						displayName: "main",
					},
					{ worktreeId: "folder:1", path: "/work/bots/new-bot", repo: "Bots", displayName: "New bot" },
				],
			}),
			"agent launch": envelope({
				outcome: {
					kind: "structured",
					sessionId: "new-2",
					handle: "structured-agent-session-new-2",
					tabId: "structured-agent-session-new-2",
				},
				worktreeId: "repo::/work/gentle-dot",
			}),
		});
		const text = await openSession({ project: "gentle-dot" }, { cli: CLI, exec });
		expect(calls).toContainEqual([
			"agent",
			"launch",
			"--agent",
			"pi",
			"--worktree",
			"path:/work/gentle-dot",
			"--focus",
			"--json",
		]);
		expect(text).toContain("chat");
		expect(text).toContain("new-2");
	});

	it("asks which one when two worktrees share the name, and starts nothing", async () => {
		const { exec, calls } = fakeOrca({
			"worktree ps": envelope({
				worktrees: [
					{
						worktreeId: "repo::/work/gentle-dot",
						path: "/work/gentle-dot",
						repo: "gentle-dot",
						displayName: "main",
					},
					{
						worktreeId: "repo::/work/gentle-dot-wt",
						path: "/work/gentle-dot-wt",
						repo: "gentle-dot",
						displayName: "fix",
					},
				],
			}),
		});
		const text = await openSession({ project: "gentle-dot" }, { cli: CLI, exec });
		expect(calls).toEqual([["worktree", "ps", "--json"]]);
		expect(text).toContain("/work/gentle-dot");
		expect(text).toContain("/work/gentle-dot-wt");
	});

	it("says so when the project is not in Orca", async () => {
		const { exec, calls } = fakeOrca({ "worktree ps": envelope({ worktrees: [] }) });
		const text = await openSession({ project: "flashplan" }, { cli: CLI, exec });
		expect(calls).toEqual([["worktree", "ps", "--json"]]);
		expect(text).toContain("flashplan");
	});

	it("reports a refused launch", async () => {
		const { exec } = fakeOrca({
			"agent launch": failure("worktree_not_found", "no worktree at that path"),
		});
		const text = await openSession({ project: "/nope" }, { cli: CLI, exec });
		expect(text).toContain("no worktree at that path");
	});
});
