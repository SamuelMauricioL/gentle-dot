import { describe, expect, it, vi } from "vitest";
import {
	type HerdrPane,
	HerdrWatch,
	herdrSocketPath,
	MIN_RUN_MS,
	NOTICE_PREFIX,
	notificationText,
	PaneActivity,
} from "../src/extensions/herdr-watch.ts";

const MINUTE = 60_000;

describe("PaneActivity", () => {
	it("reports a run that ended after the floor", () => {
		const activity = new PaneActivity();
		expect(activity.observe("w6:p2H", "working", 0)).toBeUndefined();
		expect(activity.observe("w6:p2H", "idle", 3 * MINUTE)).toBe(3 * MINUTE);
	});

	it("reports any finished run by default, however short", () => {
		const activity = new PaneActivity();
		activity.observe("w6:p2H", "working", 0);
		expect(activity.observe("w6:p2H", "idle", 20_000)).toBe(20_000);
	});

	it("still honours a floor when a caller sets one", () => {
		const activity = new PaneActivity(MINUTE);
		activity.observe("w6:p2H", "working", 0);
		expect(activity.observe("w6:p2H", "idle", 20_000)).toBeUndefined();
	});

	it("ignores a completion it never saw start", () => {
		const activity = new PaneActivity();
		expect(activity.observe("w6:p2H", "idle", 5 * MINUTE)).toBeUndefined();
	});

	it("keeps the run alive across a block and reports it when it ends", () => {
		const activity = new PaneActivity();
		activity.observe("w6:p2H", "working", 0);
		expect(activity.observe("w6:p2H", "blocked", MINUTE)).toBeUndefined();
		expect(activity.observe("w6:p2H", "idle", 4 * MINUTE)).toBe(4 * MINUTE);
	});

	it("does not start the clock twice while a pane works", () => {
		const activity = new PaneActivity();
		activity.observe("w6:p2H", "working", 0);
		activity.observe("w6:p2H", "working", 2 * MINUTE);
		expect(activity.observe("w6:p2H", "idle", 3 * MINUTE)).toBe(3 * MINUTE);
	});

	it("reports `done` as an ending too", () => {
		const activity = new PaneActivity();
		activity.observe("w6:p2H", "working", 0);
		expect(activity.observe("w6:p2H", "done", 2 * MINUTE)).toBe(2 * MINUTE);
	});

	it("counts each pane on its own", () => {
		const activity = new PaneActivity();
		activity.observe("w6:p2H", "working", 0);
		expect(activity.observe("w7:pA", "idle", MINUTE)).toBeUndefined();
		expect(activity.observe("w6:p2H", "idle", 2 * MINUTE)).toBe(2 * MINUTE);
	});

	it("reports the next run of the same pane again", () => {
		const activity = new PaneActivity();
		activity.observe("w6:p2H", "working", 0);
		expect(activity.observe("w6:p2H", "idle", 2 * MINUTE)).toBe(2 * MINUTE);
		activity.observe("w6:p2H", "working", 5 * MINUTE);
		expect(activity.observe("w6:p2H", "idle", 6 * MINUTE)).toBe(MINUTE);
	});
});

describe("notificationText", () => {
	const pane: HerdrPane = {
		paneId: "w6:p2H",
		agent: "pi",
		title: "π - bac_latam",
		sessionFile: "/Users/someone/.pi/agent/sessions/p/2026-10-29_pane.jsonl",
	};

	it("marks the turn as gentle-dot's notice, never as the user's words", () => {
		const text = notificationText(pane, 4 * MINUTE);
		expect(text.startsWith("[gentle-dot]")).toBe(true);
	});

	it("names the pane, the agent and the run length so the answer can be about a specific job", () => {
		const text = notificationText(pane, 4 * MINUTE);
		expect(text).toContain("w6:p2H");
		expect(text).toContain("pi");
		expect(text).toContain("4 min");
	});

	it("gives the session file to read and asks for what that agent did", () => {
		const text = notificationText(pane, 4 * MINUTE);
		expect(text).toContain(pane.sessionFile);
		expect(text).toMatch(/tell the user what/i);
	});

	it("uses the title when herdr reports one", () => {
		expect(notificationText(pane, MINUTE)).toContain("π - bac_latam");
	});

	it("starts every notice with the marker the daemon looks for, so its answer can be read aloud", () => {
		expect(notificationText(pane, MINUTE).startsWith(NOTICE_PREFIX)).toBe(true);
	});

	it("says nothing about a title it was not given", () => {
		expect(notificationText({ ...pane, title: undefined }, MINUTE)).not.toContain("null");
	});
});

/** A socket the test drives by hand: herdr's side without herdr. */
class FakeSocket {
	readonly written: string[] = [];
	destroyed = false;
	private readonly handlers = new Map<string, ((payload?: unknown) => void)[]>();
	private readonly responder: (request: Request) => unknown;

	constructor(responder: (request: Request) => unknown = () => ({})) {
		this.responder = responder;
	}

	write(data: string): boolean {
		this.written.push(data);
		const request = JSON.parse(data) as Request;
		const result = this.responder(request);
		if (result !== undefined) queueMicrotask(() => this.send({ id: request.id, result }));
		return true;
	}

	on(event: string, listener: (payload?: unknown) => void): this {
		const list = this.handlers.get(event) ?? [];
		list.push(listener);
		this.handlers.set(event, list);
		return this;
	}

	destroy(): void {
		this.destroyed = true;
		this.emit("close");
	}

	emit(event: string, payload?: unknown): void {
		for (const handler of this.handlers.get(event) ?? []) handler(payload);
	}

	/** One NDJSON record from herdr. */
	send(record: unknown): void {
		this.emit("data", Buffer.from(`${JSON.stringify(record)}\n`));
	}

	get requests(): Request[] {
		return this.written.map((line) => JSON.parse(line));
	}

	/** Every subscription the watcher asked for, flattened. */
	get subscriptions(): Record<string, unknown>[] {
		return this.requests
			.filter((request) => request.method === "events.subscribe")
			.flatMap((request) => (request.params as { subscriptions: Record<string, unknown>[] }).subscriptions);
	}
}

type Request = { id: string; method: string; params: Record<string, unknown> };

const PANE = "w6:p2H";
const SESSION_FILE = "/home/u/.pi/agent/sessions/p/2026-10-29_pane.jsonl";

function paneEntry(overrides: Record<string, unknown> = {}) {
	return {
		pane_id: PANE,
		agent: "pi",
		agent_status: "idle",
		terminal_title: "π - bac_latam",
		agent_session: { agent: "pi", kind: "path", source: "herdr:pi", value: SESSION_FILE },
		...overrides,
	};
}

function harness(
	options: { ownPaneId?: string; minRunMs?: number; panes?: unknown[]; notify?: (text: string) => void } = {},
) {
	const sockets: FakeSocket[] = [];
	/** The connection the watcher opened to subscribe on; requests get their own. */
	let carrier: FakeSocket | undefined;
	const lines: string[] = [];
	let clock = 0;
	const notify = vi.fn(options.notify);
	const state = { panes: options.panes ?? [paneEntry()] };
	const watch = new HerdrWatch({
		socketPath: "/tmp/herdr.sock",
		...(options.ownPaneId ? { ownPaneId: options.ownPaneId } : {}),
		minRunMs: options.minRunMs ?? MIN_RUN_MS,
		now: () => clock,
		notify,
		log: (line: string) => lines.push(line),
		connect: () => {
			const socket = new FakeSocket((request) =>
				request.method === "agent.list" ? { type: "agent_list", agents: state.panes } : {},
			);
			sockets.push(socket);
			if (!carrier || carrier.destroyed) carrier = socket;
			return socket;
		},
	});
	return {
		watch,
		notify,
		lines,
		state,
		/** The connection that carries the subscription: herdr closes it on any request. */
		sub: () => {
			if (!carrier) throw new Error("the watcher never connected");
			return carrier;
		},
		all: () => sockets.flatMap((socket) => socket.requests),
		sockets,
		advance: (ms: number) => {
			clock += ms;
		},
	};
}

/** Lets the responder's answers and the watcher's follow-ups run. */
async function settle(): Promise<void> {
	for (let turn = 0; turn < 5; turn += 1) await Promise.resolve();
}

describe("HerdrWatch", () => {
	it("subscribes to the panes herdr lists, because a subscription is per pane", async () => {
		const { watch, sub } = harness();
		watch.start();
		sub().emit("connect");
		await settle();
		expect(sub().subscriptions).toContainEqual({ type: "pane.agent_detected" });
		expect(sub().subscriptions).toContainEqual({ type: "pane.agent_status_changed", pane_id: PANE });
		watch.stop();
	});

	it("subscribes to a pane that appears after it connected", async () => {
		const { watch, sub, sockets } = harness();
		watch.start();
		sub().emit("connect");
		await settle();
		sub().send({ event: "pane_agent_detected", data: { pane_id: "w8:p1" } });
		await settle();
		const subscriptions = sockets.flatMap((socket) => socket.subscriptions);
		expect(subscriptions).toContainEqual({ type: "pane.agent_status_changed", pane_id: "w8:p1" });
		watch.stop();
	});

	it("hears a pane that appeared later, on the connection opened for it", async () => {
		const { watch, sub, state, notify, advance, sockets } = harness();
		watch.start();
		sub().emit("connect");
		await settle();
		sub().send({ event: "pane_agent_detected", data: { pane_id: "w8:p1" } });
		await settle();
		state.panes = [paneEntry({ pane_id: "w8:p1" })];
		const carrier = sockets.find((socket) => socket.subscriptions.some((entry) => entry.pane_id === "w8:p1"));
		if (!carrier) throw new Error("the late pane was never subscribed");
		carrier.send({ event: "pane.agent_status_changed", data: { pane_id: "w8:p1", agent_status: "working" } });
		advance(MINUTE);
		carrier.send({ event: "pane.agent_status_changed", data: { pane_id: "w8:p1", agent_status: "idle" } });
		await vi.waitFor(() => expect(notify).toHaveBeenCalledTimes(1));
		expect(notify.mock.calls[0]?.[0]).toContain(SESSION_FILE);
		watch.stop();
	});

	it("never reports the daemon's own pane, and never subscribes to it", async () => {
		const { watch, sub, notify, advance } = harness({ ownPaneId: PANE });
		watch.start();
		sub().emit("connect");
		await settle();
		sub().send({ event: "pane.agent_status_changed", data: { pane_id: PANE, agent_status: "working" } });
		advance(5 * MINUTE);
		sub().send({ event: "pane.agent_status_changed", data: { pane_id: PANE, agent_status: "idle" } });
		await settle();
		expect(notify).not.toHaveBeenCalled();
		expect(sub().subscriptions).not.toContainEqual({ type: "pane.agent_status_changed", pane_id: PANE });
		watch.stop();
	});

	it("reports a long run with the session file herdr gives for that pane", async () => {
		const { watch, sub, notify, advance } = harness();
		watch.start();
		sub().emit("connect");
		await settle();
		sub().send({ event: "pane.agent_status_changed", data: { pane_id: PANE, agent_status: "working" } });
		advance(5 * MINUTE);
		sub().send({ event: "pane.agent_status_changed", data: { pane_id: PANE, agent_status: "idle" } });
		await vi.waitFor(() => expect(notify).toHaveBeenCalledTimes(1));
		expect(notify.mock.calls[0]?.[0]).toContain(SESSION_FILE);
		watch.stop();
	});

	it("reports a twenty-second run with its seconds, because the default floor is zero", async () => {
		const { watch, sub, notify, advance } = harness();
		watch.start();
		sub().emit("connect");
		await settle();
		sub().send({ event: "pane.agent_status_changed", data: { pane_id: PANE, agent_status: "working" } });
		advance(20_000);
		sub().send({ event: "pane.agent_status_changed", data: { pane_id: PANE, agent_status: "idle" } });
		await vi.waitFor(() => expect(notify).toHaveBeenCalledTimes(1));
		expect(notify.mock.calls[0]?.[0]).toContain("20 s");
		watch.stop();
	});

	it("reports a run that was already under way when it connected", async () => {
		const { watch, sub, notify, advance } = harness({ panes: [paneEntry({ agent_status: "working" })] });
		watch.start();
		sub().emit("connect");
		await settle();
		advance(5 * MINUTE);
		sub().send({ event: "pane.agent_status_changed", data: { pane_id: PANE, agent_status: "idle" } });
		await vi.waitFor(() => expect(notify).toHaveBeenCalledTimes(1));
		watch.stop();
	});

	it("says nothing about a pane whose agent has no session file to read", async () => {
		const { watch, sub, notify, advance } = harness({
			panes: [paneEntry({ agent: "claude", agent_session: null })],
		});
		watch.start();
		sub().emit("connect");
		await settle();
		sub().send({ event: "pane.agent_status_changed", data: { pane_id: PANE, agent_status: "working" } });
		advance(5 * MINUTE);
		sub().send({ event: "pane.agent_status_changed", data: { pane_id: PANE, agent_status: "idle" } });
		await settle();
		expect(notify).not.toHaveBeenCalled();
		watch.stop();
	});

	it("asks herdr nothing more when the run was too short for the floor it was given", async () => {
		const { watch, sub, notify, advance, all } = harness({ minRunMs: MINUTE });
		watch.start();
		sub().emit("connect");
		await settle();
		const listed = all().filter((request) => request.method === "agent.list").length;
		sub().send({ event: "pane.agent_status_changed", data: { pane_id: PANE, agent_status: "working" } });
		advance(20_000);
		sub().send({ event: "pane.agent_status_changed", data: { pane_id: PANE, agent_status: "idle" } });
		await settle();
		expect(notify).not.toHaveBeenCalled();
		expect(all().filter((request) => request.method === "agent.list")).toHaveLength(listed);
		watch.stop();
	});

	it("gives up for good when herdr's socket is not there, without retrying", async () => {
		vi.useFakeTimers();
		const connects: FakeSocket[] = [];
		const watch = new HerdrWatch({
			socketPath: "/tmp/herdr.sock",
			notify: vi.fn(),
			connect: () => {
				const socket = new FakeSocket();
				connects.push(socket);
				return socket;
			},
		});
		watch.start();
		const missing = Object.assign(new Error("connect ENOENT /tmp/herdr.sock"), { code: "ENOENT" });
		connects[0]?.emit("error", missing);
		await vi.advanceTimersByTimeAsync(120_000);
		expect(connects).toHaveLength(1);
		watch.stop();
		vi.useRealTimers();
	});

	it("stays quiet about a status that is not an ending, so the log does not grow with every state", async () => {
		const { watch, sub, lines } = harness();
		watch.start();
		sub().emit("connect");
		await settle();
		lines.length = 0;
		sub().send({ event: "pane.agent_status_changed", data: { pane_id: PANE, agent_status: "working" } });
		await settle();
		expect(lines).toEqual([]);
		watch.stop();
	});

	it("says in the log what it saw and what it injected, so a missing notice can be explained", async () => {
		const { watch, sub, advance, lines } = harness();
		watch.start();
		sub().emit("connect");
		await settle();
		sub().send({ event: "pane.agent_status_changed", data: { pane_id: PANE, agent_status: "working" } });
		advance(5 * MINUTE);
		sub().send({ event: "pane.agent_status_changed", data: { pane_id: PANE, agent_status: "idle" } });
		await vi.waitFor(() => expect(lines).toContain(`injected the notice for ${PANE}`));
		expect(lines).toContain(`subscribed to ${PANE}`);
		expect(lines).toContain(`${PANE} idle after 300 s`);
		watch.stop();
	});

	it("names a failed injection instead of losing it silently", async () => {
		const { watch, sub, advance, lines } = harness({
			notify: () => {
				throw new Error("session not up");
			},
		});
		watch.start();
		sub().emit("connect");
		await settle();
		sub().send({ event: "pane.agent_status_changed", data: { pane_id: PANE, agent_status: "working" } });
		advance(MINUTE);
		sub().send({ event: "pane.agent_status_changed", data: { pane_id: PANE, agent_status: "idle" } });
		await vi.waitFor(() => expect(lines).toContain(`injection failed for ${PANE}: session not up`));
		watch.stop();
	});

	it("says when a finished pane has no Pi session file to read", async () => {
		const { watch, sub, advance, lines } = harness({
			panes: [paneEntry({ agent: "claude", agent_session: null })],
		});
		watch.start();
		sub().emit("connect");
		await settle();
		sub().send({ event: "pane.agent_status_changed", data: { pane_id: PANE, agent_status: "working" } });
		advance(MINUTE);
		sub().send({ event: "pane.agent_status_changed", data: { pane_id: PANE, agent_status: "idle" } });
		await vi.waitFor(() =>
			expect(lines).toContain(`${PANE} finished but has no Pi session file; nothing to read`),
		);
		watch.stop();
	});

	it("accepts the underscored spelling of a status change too, because the server mixes them", async () => {
		const { watch, sub, notify, advance } = harness();
		watch.start();
		sub().emit("connect");
		await settle();
		sub().send({ event: "pane_agent_status_changed", data: { pane_id: PANE, agent_status: "working" } });
		advance(MINUTE);
		sub().send({ event: "pane_agent_status_changed", data: { pane_id: PANE, agent_status: "idle" } });
		await vi.waitFor(() => expect(notify).toHaveBeenCalledTimes(1));
		watch.stop();
	});

	it("says why it stays off when there is no socket", async () => {
		const lines: string[] = [];
		const watch = new HerdrWatch({
			socketPath: "/tmp/missing.sock",
			notify: vi.fn(),
			log: (line) => lines.push(line),
			connect: () => new FakeSocket(),
		});
		const connects: FakeSocket[] = [];
		const watchWithSocket = new HerdrWatch({
			socketPath: "/tmp/missing.sock",
			notify: vi.fn(),
			log: (line) => lines.push(line),
			connect: () => {
				const socket = new FakeSocket();
				connects.push(socket);
				return socket;
			},
		});
		watchWithSocket.start();
		connects[0]?.emit("error", Object.assign(new Error("nope"), { code: "ENOENT" }));
		expect(lines).toContain("no socket at /tmp/missing.sock; the watcher is off");
		watch.stop();
		watchWithSocket.stop();
	});

	it("reconnects and resubscribes after the connection drops", async () => {
		vi.useFakeTimers();
		const { watch, sub, sockets } = harness();
		watch.start();
		sub().emit("connect");
		const first = sub();
		first.emit("error", Object.assign(new Error("reset"), { code: "ECONNRESET" }));
		await vi.advanceTimersByTimeAsync(1_000);
		const second = sub();
		if (second === first) throw new Error("the watcher did not reconnect");
		second.emit("connect");
		await settle();
		expect(second.subscriptions).toContainEqual({ type: "pane.agent_status_changed", pane_id: PANE });
		watch.stop();
		vi.useRealTimers();
	});
});

describe("herdrSocketPath", () => {
	const HOME = "/Users/someone";

	it("uses the socket herdr itself reports, when it exists", () => {
		const path = herdrSocketPath(
			{ HERDR_SOCKET_PATH: "/run/herdr.sock" },
			HOME,
			(candidate) => candidate === "/run/herdr.sock",
		);
		expect(path).toBe("/run/herdr.sock");
	});

	it("falls back to the default location, which the daemon must resolve because the engine's HOME is isolated", () => {
		const path = herdrSocketPath({}, HOME, (candidate) => candidate === `${HOME}/.config/herdr/herdr.sock`);
		expect(path).toBe(`${HOME}/.config/herdr/herdr.sock`);
	});

	it("reports nothing when neither socket exists, so the watcher is never loaded", () => {
		expect(herdrSocketPath({ HERDR_SOCKET_PATH: "/run/herdr.sock" }, HOME, () => false)).toBeUndefined();
		expect(herdrSocketPath({}, HOME, () => false)).toBeUndefined();
	});
});
