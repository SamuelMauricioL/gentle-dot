#!/usr/bin/env node
// PoC: watch Orca agents through its CLI and print a notice when one finishes or needs a person.
// Orca has no subscription; states are polled and diffed by fingerprint (id + state + updatedAt).
import { execFile } from "node:child_process";
import { promisify } from "node:util";

const run = promisify(execFile);
const ORCA = "/Applications/Orca.app/Contents/Resources/bin/orca";
const INTERVAL_MS = 2000;
const POLL_TIMEOUT_MS = 10_000;
const NOTIFYING = new Set(["done", "blocked", "waiting"]);

async function listAgents() {
	const { stdout } = await run(ORCA, ["agent", "list", "--json"], { maxBuffer: 4 << 20, timeout: POLL_TIMEOUT_MS });
	const parsed = JSON.parse(stdout);
	if (!parsed.ok) throw new Error(parsed.error?.message ?? "orca agent list failed");
	return parsed.result.agents ?? [];
}

const seen = new Map();

function diff(agents) {
	const notices = [];
	for (const agent of agents) {
		const id = agent.orcaSessionId;
		const key = `${agent.state}:${agent.updatedAt}`;
		const previous = seen.get(id);
		seen.set(id, key);
		if (previous === undefined || previous === key) continue;
		if (!NOTIFYING.has(agent.state)) continue;
		const title = agent.title ?? agent.paneKey ?? id;
		notices.push(`[orca] ${title} -> ${agent.state}`);
	}
	return notices;
}

async function tick() {
	try {
		for (const line of diff(await listAgents())) console.log(line);
		return true;
	} catch (error) {
		console.error(`[orca-watch] ${error.message}`);
		return false;
	}
}

const healthy = await tick();
if (process.argv.includes("--once")) {
	process.exitCode = healthy ? 0 : 1;
} else {
	const scheduleNext = () => {
		setTimeout(async () => {
			await tick();
			scheduleNext();
		}, INTERVAL_MS);
	};
	scheduleNext();
}
