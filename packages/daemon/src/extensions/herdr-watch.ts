/**
 * herdr watcher, loaded into the engine with `-e` (docs/herdr-agent-events.md, route B).
 *
 * While gentle-dot runs, another pane finishing a job is news the user should hear without asking
 * for it. This extension holds one subscription to herdr's socket, learns each pane's state changes,
 * and when a pane that has been working long enough settles, it hands the engine a turn naming that
 * pane and its session file: the assistant reads the file and answers with what the other agent did.
 *
 * What it deliberately does not do: it never scrapes a terminal, never reports a pane it cannot read,
 * and it says nothing at all when herdr is not running (no socket, no behaviour). A lost connection
 * is retried, because a watcher that goes quiet while looking alive is worse than none.
 */
import { existsSync } from "node:fs";
import { createConnection } from "node:net";
import { join } from "node:path";
import { StringDecoder } from "node:string_decoder";
import { fileURLToPath } from "node:url";
import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";

/** Every notice the watcher injects starts with this, so a notice is recognisable downstream. */
export const NOTICE_PREFIX = "[gentle-dot]";

/**
 * Zero on purpose: the user asked for the watcher to always speak (S5), so every finished run counts.
 * `minRunMs` in the constructors below exists only as a test seam, never to raise a production floor.
 */
export const MIN_RUN_MS = 0;

/** What herdr knows about the pane that just finished. */
export interface HerdrPane {
	paneId: string;
	agent: string;
	title?: string;
	sessionFile: string;
}

/**
 * Turns per-pane state changes into run lengths. herdr reports `working`, `blocked`, `idle` (and
 * `done`, which other agents' detection uses); only a settled pane with a long enough run counts.
 */
export class PaneActivity {
	private readonly running = new Map<string, number>();
	private readonly minRunMs: number;

	constructor(minRunMs: number = MIN_RUN_MS) {
		this.minRunMs = minRunMs;
	}

	/** Records `status` for `paneId`; returns the run length when it just ended after the floor. */
	observe(paneId: string, status: string, at: number): number | undefined {
		if (status === "working") {
			if (!this.running.has(paneId)) this.running.set(paneId, at);
			return undefined;
		}
		const started = this.running.get(paneId);
		if (started === undefined) return undefined;
		// A block or an unknown reading pauses the notice, it does not end the job.
		if (status !== "idle" && status !== "done") return undefined;
		this.running.delete(paneId);
		const elapsed = at - started;
		return elapsed >= this.minRunMs ? elapsed : undefined;
	}
}

/**
 * The turn the engine receives in the user's place (S6). It opens with a marker so it can never be
 * read as something the user wrote, and it asks for the answer rather than guessing it.
 */
export function notificationText(pane: HerdrPane, elapsedMs: number): string {
	// Under a minute the seconds are the honest number; a rounded "1 min" would read as a guess.
	const duration =
		elapsedMs < 60_000
			? `${Math.max(1, Math.round(elapsedMs / 1_000))} s`
			: `${Math.round(elapsedMs / 60_000)} min`;
	const title = pane.title ? ` ("${pane.title}")` : "";
	return (
		`${NOTICE_PREFIX} Pane ${pane.paneId}${title} ran ${pane.agent} for ${duration} and finished. ` +
		`Its Pi session file is ${pane.sessionFile}. ` +
		"Read its last turn and tell the user what that agent did, in two or three sentences."
	);
}

/** herdr answers over a Unix socket in newline-delimited JSON (`herdr api schema --json`). */
interface HerdrSocket {
	write(data: string): unknown;
	on(event: string, listener: (payload?: unknown) => void): unknown;
	destroy(): void;
}

export interface HerdrWatchOptions {
	socketPath: string;
	/** Hands the engine the turn: `pi.sendUserMessage` in production, a spy in tests. */
	notify: (text: string) => void;
	/** The pane the daemon itself runs in, when it runs inside herdr: never reported back to it. */
	ownPaneId?: string;
	/** One line per decision, for the daemon log; the extension is invisible without it. */
	log?: (line: string) => void;
	minRunMs?: number;
	now?: () => number;
	connect?: (path: string) => HerdrSocket;
}

/** Backoff after a dropped connection; a server restart ends, so one retry reaches it. */
const RETRY_MS = [1_000, 2_000, 4_000, 8_000, 16_000, 30_000];
const REQUEST_TIMEOUT_MS = 10_000;

/**
 * One subscription, one pane state machine, one notice.

 * It opens a connection, subscribes, and on every `pane.agent_status_changed` it feeds `PaneActivity`.
 * When a pane settles after a long enough run it asks herdr for that pane's session file and hands
 * the engine a turn. A missing socket ends the watcher (no herdr, no behaviour, S7); any other
 * failure retries, so a restart of herdr's server does not leave it silently deaf.
 */
export class HerdrWatch {
	private readonly activity: PaneActivity;
	/** Requests live on their own short-lived connection, so they are tracked apart. */
	private readonly transient = new Set<(result: unknown) => void>();
	/** One extra connection per pane that appeared after the single subscribe. */
	private readonly carriers = new Set<HerdrSocket>();
	private readonly options: HerdrWatchOptions;
	private readonly decoder = new StringDecoder("utf8");
	private socket: HerdrSocket | undefined;
	private subscribed = new Set<string>();
	private buffer = "";
	private stopped = false;
	private retries = 0;
	private retry: ReturnType<typeof setTimeout> | undefined;
	private nextId = 0;

	constructor(options: HerdrWatchOptions) {
		this.options = options;
		this.activity = new PaneActivity(options.minRunMs);
	}

	start(): void {
		if (this.stopped) return;
		this.say(`watching ${this.options.socketPath}`);
		this.open();
	}

	private say(line: string): void {
		this.options.log?.(line);
	}

	stop(): void {
		this.stopped = true;
		if (this.retry) clearTimeout(this.retry);
		this.retry = undefined;
		this.abandon(this.socket);
		this.socket = undefined;
		for (const carrier of this.carriers) carrier.destroy();
		this.carriers.clear();
		this.subscribed = new Set();
	}

	private open(): void {
		const connect = this.options.connect ?? ((path: string): HerdrSocket => netConnect(path));
		let socket: HerdrSocket;
		try {
			socket = connect(this.options.socketPath);
		} catch {
			this.scheduleRetry();
			return;
		}
		this.socket = socket;
		this.buffer = "";
		socket.on("data", (chunk) => this.onData(socket, chunk));
		socket.on("connect", () => this.onConnect(socket));
		socket.on("error", (error) => this.onFailure(socket, error));
		socket.on("close", () => this.onFailure(socket, undefined));
	}

	private onConnect(socket: HerdrSocket): void {
		if (socket !== this.socket) return;
		this.retries = 0;
		this.subscribed = new Set();
		this.say("connected");
		void this.arm(socket);
	}

	/**
	 * One connection carries exactly one `events.subscribe`: herdr closes the socket on the second
	 * request, whichever it is (proved against the live server). So every pane it already lists goes
	 * in that single array, and a pane that appears later gets its own connection below.
	 */
	private async arm(socket: HerdrSocket): Promise<void> {
		const listed = await this.ask("agent.list", {});
		if (socket !== this.socket) return;
		const now = this.options.now?.() ?? Date.now();
		const panes = listedPanes(listed).filter((pane) => pane.paneId !== this.options.ownPaneId);
		this.say(`herdr lists ${panes.length} pane(s)`);
		for (const pane of panes) this.activity.observe(pane.paneId, pane.status, now);
		const subscriptions: Record<string, unknown>[] = [{ type: "pane.agent_detected" }];
		for (const pane of panes) {
			this.subscribed.add(pane.paneId);
			subscriptions.push({ type: "pane.agent_status_changed", pane_id: pane.paneId });
		}
		this.say(`subscribed to ${[...this.subscribed].join(", ")}`);
		socket.write(
			`${JSON.stringify({
				id: `gentle-dot:${++this.nextId}`,
				method: "events.subscribe",
				params: { subscriptions },
			})}\n`,
		);
	}

	/** A pane seen after the first subscribe needs its own connection: one request per socket. */
	private subscribePane(paneId: string): void {
		// The daemon's own pane is never news to itself, so there is nothing to subscribe to.
		if (this.stopped || paneId === this.options.ownPaneId || this.subscribed.has(paneId)) return;
		const connect = this.options.connect ?? ((path: string): HerdrSocket => createConnection(path));
		let carrier: HerdrSocket;
		try {
			carrier = connect(this.options.socketPath);
		} catch {
			return;
		}
		this.subscribed.add(paneId);
		this.carriers.add(carrier);
		this.say(`subscribed to ${paneId} on its own connection`);
		carrier.on("close", () => this.carriers.delete(carrier));
		carrier.on("error", () => this.carriers.delete(carrier));
		// The pane that appeared later reports here, so this socket is read like the first one.
		const decoder = new StringDecoder("utf8");
		let pending = "";
		carrier.on("data", (chunk) => {
			pending += decoder.write(Buffer.isBuffer(chunk) ? chunk : Buffer.from(String(chunk)));
			for (let index = pending.indexOf("\n"); index >= 0; index = pending.indexOf("\n")) {
				const line = pending.slice(0, index);
				pending = pending.slice(index + 1);
				if (line.trim()) this.onRecord(carrier, line);
			}
		});
		carrier.write(
			`${JSON.stringify({
				id: `gentle-dot:${++this.nextId}`,
				method: "events.subscribe",
				params: { subscriptions: [{ type: "pane.agent_status_changed", pane_id: paneId }] },
			})}\n`,
		);
	}

	private onFailure(socket: HerdrSocket, error: unknown): void {
		if (socket !== this.socket) return;
		this.socket = undefined;
		this.abandon(socket);
		if (this.stopped) return;
		// No socket on disk means herdr is not installed or not running: nothing to wait for.
		const code = (error as { code?: unknown } | undefined)?.code;
		if (code === "ENOENT") {
			this.say(`no socket at ${this.options.socketPath}; the watcher is off`);
			this.stopped = true;
			return;
		}
		this.say(`socket error (${String(code ?? "closed")}); retrying`);
		this.scheduleRetry();
	}

	/** Drops a connection's socket and every request still waiting on it. */
	private abandon(socket: HerdrSocket | undefined): void {
		for (const finish of [...this.transient]) finish(undefined);
		socket?.destroy();
	}

	private scheduleRetry(): void {
		if (this.stopped || this.retry) return;
		const delay = RETRY_MS[Math.min(this.retries, RETRY_MS.length - 1)] ?? 30_000;
		this.retries += 1;
		this.retry = setTimeout(() => {
			this.retry = undefined;
			if (!this.stopped) this.open();
		}, delay);
		this.retry.unref?.();
	}

	/** One request on its own connection, read once and closed, the way herdr tolerates it. */
	private ask(method: string, params: unknown): Promise<unknown> {
		if (this.stopped) return Promise.resolve(undefined);
		const connect = this.options.connect ?? ((path: string): HerdrSocket => createConnection(path));
		let socket: HerdrSocket;
		try {
			socket = connect(this.options.socketPath);
		} catch {
			return Promise.resolve(undefined);
		}
		const id = `gentle-dot:${++this.nextId}`;
		return new Promise((resolve) => {
			const decoder = new StringDecoder("utf8");
			let buffer = "";
			let done = false;
			const finish = (result: unknown) => {
				if (done) return;
				done = true;
				this.transient.delete(finish);
				clearTimeout(timer);
				socket.destroy();
				resolve(result);
			};
			const timer = setTimeout(() => finish(undefined), REQUEST_TIMEOUT_MS);
			timer.unref?.();
			this.transient.add(finish);
			socket.on("data", (chunk) => {
				buffer += decoder.write(Buffer.isBuffer(chunk) ? chunk : Buffer.from(String(chunk)));
				for (let index = buffer.indexOf("\n"); index >= 0; index = buffer.indexOf("\n")) {
					const line = buffer.slice(0, index);
					buffer = buffer.slice(index + 1);
					try {
						const record = JSON.parse(line) as { id?: unknown; result?: unknown };
						if (record.id === id) finish(record.result);
					} catch {}
				}
			});
			socket.on("error", () => finish(undefined));
			socket.on("close", () => finish(undefined));
			// Written before the connection is up: node queues it and sends it on connect.
			socket.write(`${JSON.stringify({ id, method, params })}\n`);
		});
	}

	private onData(socket: HerdrSocket, chunk: unknown): void {
		this.buffer += this.decoder.write(Buffer.isBuffer(chunk) ? chunk : Buffer.from(String(chunk)));
		for (let index = this.buffer.indexOf("\n"); index >= 0; index = this.buffer.indexOf("\n")) {
			const line = this.buffer.slice(0, index);
			this.buffer = this.buffer.slice(index + 1);
			if (line.trim()) this.onRecord(socket, line);
		}
	}

	private onRecord(socket: HerdrSocket, line: string): void {
		let record: Record<string, unknown>;
		try {
			record = JSON.parse(line) as Record<string, unknown>;
		} catch {
			return;
		}
		// The server is inconsistent: `pane_agent_detected` arrives underscored, but
		// `pane.agent_status_changed` arrives dotted (seen live on 2026-11-01). Accept both names.
		const kind = typeof record.event === "string" ? record.event.replace(/_/g, ".") : "";
		if (kind === "pane.agent.detected") this.onDetected(socket, record.data);
		else if (kind === "pane.agent.status.changed") this.onStatus(socket, record.data);
	}

	private onDetected(_socket: HerdrSocket, data: unknown): void {
		const paneId = (data as { pane_id?: unknown } | null)?.pane_id;
		if (typeof paneId === "string") this.subscribePane(paneId);
	}

	private onStatus(socket: HerdrSocket, data: unknown): void {
		const paneId = (data as { pane_id?: unknown } | null)?.pane_id;
		const status = (data as { agent_status?: unknown } | null)?.agent_status;
		if (typeof paneId !== "string" || typeof status !== "string") return;
		if (paneId === this.options.ownPaneId) return;
		// A pane first seen through a status event is subscribed before it can go quiet on us.
		this.subscribePane(paneId);
		const elapsed = this.activity.observe(paneId, status, this.options.now?.() ?? Date.now());
		// Only an ending that produces a notice is worth a line: one per status would flood the log.
		if (elapsed === undefined) return;
		this.say(`${paneId} ${status} after ${Math.round(elapsed / 1000)} s`);
		void this.report(socket, paneId, elapsed);
	}

	private async report(socket: HerdrSocket, paneId: string, elapsedMs: number): Promise<void> {
		const listed = (await this.ask("agent.list", {})) as { agents?: unknown } | undefined;
		const agents = Array.isArray(listed?.agents) ? listed.agents : [];
		const pane = agents.map(toPane).find((candidate) => candidate?.paneId === paneId);
		// A pane whose agent leaves no readable session file would only produce a guess.
		if (!pane) {
			this.say(`${paneId} finished but has no Pi session file; nothing to read`);
			return;
		}
		try {
			this.options.notify(notificationText(pane, elapsedMs));
			this.say(`injected the notice for ${paneId}`);
		} catch (error) {
			// The session may not be up yet; the log is the only witness of a lost notice.
			this.say(`injection failed for ${paneId}: ${error instanceof Error ? error.message : String(error)}`);
		}
	}
}

function netConnect(path: string): HerdrSocket {
	return createConnection(path);
}

/** Every pane herdr lists, whatever agent runs there, with the status it reports. */
function listedPanes(listed: unknown): { paneId: string; status: string }[] {
	const agents = (listed as { agents?: unknown } | null)?.agents;
	if (!Array.isArray(agents)) return [];
	const panes: { paneId: string; status: string }[] = [];
	for (const entry of agents) {
		const record = entry as { pane_id?: unknown; agent_status?: unknown } | null | undefined;
		if (typeof record?.pane_id !== "string") continue;
		panes.push({
			paneId: record.pane_id,
			status: typeof record.agent_status === "string" ? record.agent_status : "unknown",
		});
	}
	return panes;
}

/** The pane as herdr lists it, or undefined when there is no Pi session file to read (S4). */
function toPane(entry: unknown): HerdrPane | undefined {
	const record = entry as
		| { pane_id?: unknown; agent?: unknown; terminal_title?: unknown; agent_session?: unknown }
		| null
		| undefined;
	if (typeof record?.pane_id !== "string" || record.agent !== "pi") return undefined;
	const session = record.agent_session as { kind?: unknown; value?: unknown } | null | undefined;
	if (session?.kind !== "path" || typeof session.value !== "string" || session.value === "") return undefined;
	return {
		paneId: record.pane_id,
		agent: "pi",
		...(typeof record.terminal_title === "string" ? { title: record.terminal_title } : {}),
		sessionFile: session.value,
	};
}

/**
 * Entry point, loaded with `-e` beside the approval guard. The daemon passes the socket path (the
 * engine's `HOME` is isolated, so the default location is never guessed here) and its own pane when
 * it runs inside herdr. Without that env this extension does nothing.
 */
let running: HerdrWatch | undefined;

export default function herdrWatch(pi: ExtensionAPI): void {
	const socketPath = process.env.GENTLE_DOT_HERDR_SOCKET;
	if (!socketPath) return;
	// The engine builds an extension again when it opens another session: keep exactly one watcher,
	// or every pane is subscribed twice and every notice is injected twice.
	running?.stop();
	const ownPaneId = process.env.GENTLE_DOT_HERDR_PANE_ID;
	running = new HerdrWatch({
		socketPath,
		...(ownPaneId ? { ownPaneId } : {}),
		// The daemon reads the engine's stderr, so this is where the watcher becomes visible.
		log: (line) => {
			try {
				process.stderr.write(`[herdr-watch] ${line}\n`);
			} catch {}
		},
		notify: (text) => {
			// A follow-up, never a steer: another pane's news must not cut into the user's own run.
			pi.sendUserMessage(text, { deliverAs: "followUp" });
		},
	});
	running.start();
}

/**
 * The socket herdr listens on, or undefined when herdr is not there at all (S7). The engine runs
 * under an isolated `HOME`, so the daemon resolves this location and passes it along instead.
 */
export function herdrSocketPath(
	env: NodeJS.ProcessEnv,
	home: string,
	exists: (path: string) => boolean = existsSync,
): string | undefined {
	const explicit = env.HERDR_SOCKET_PATH?.trim();
	if (explicit) return exists(explicit) ? explicit : undefined;
	const fallback = join(home, ".config", "herdr", "herdr.sock");
	return exists(fallback) ? fallback : undefined;
}

/** The herdr watcher the daemon loads into the engine when herdr is running. */
export const HERDR_WATCH = fileURLToPath(new URL("./herdr-watch.ts", import.meta.url));
