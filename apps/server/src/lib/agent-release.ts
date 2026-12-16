// Latest published agent release, from the same GitHub endpoint the agent's
// self-updater uses. Cached so requests never wait on GitHub more than once
// per CACHE_MS (well under GitHub's 60 unauthenticated calls an hour);
// failures are cached briefly and simply mean "unknown".

const GITHUB_API_LATEST =
	"https://api.github.com/repos/calirko/backupr/releases/latest";
const CACHE_MS = 10 * 60_000;
const FAILURE_CACHE_MS = 5 * 60_000;

export interface AgentRelease {
	version: string;
	/** Asset file name -> GitHub download URL. */
	assets: Map<string, string>;
}

let cached: { release: AgentRelease | null; expires: number } | null = null;
let inflight: Promise<AgentRelease | null> | null = null;

async function fetchLatest(): Promise<AgentRelease | null> {
	try {
		const res = await fetch(GITHUB_API_LATEST, {
			headers: {
				Accept: "application/vnd.github+json",
				"X-GitHub-Api-Version": "2022-11-28",
				"User-Agent": "backupr-server",
			},
			signal: AbortSignal.timeout(5000),
		});
		if (!res.ok) throw new Error(`GitHub responded ${res.status}`);
		const body = (await res.json()) as {
			tag_name?: string;
			assets?: { name: string; browser_download_url: string }[];
		};
		if (!body.tag_name) throw new Error("Release has no tag");
		const release: AgentRelease = {
			version: body.tag_name.replace(/^v/, ""),
			assets: new Map(
				(body.assets ?? []).map((a) => [a.name, a.browser_download_url]),
			),
		};
		cached = { release, expires: Date.now() + CACHE_MS };
		return release;
	} catch (err) {
		console.warn("[agent-release] Could not fetch latest agent release:", err);
		cached = { release: null, expires: Date.now() + FAILURE_CACHE_MS };
		return null;
	}
}

export async function getLatestAgentRelease(): Promise<AgentRelease | null> {
	if (cached && cached.expires > Date.now()) return cached.release;
	inflight ??= fetchLatest().finally(() => {
		inflight = null;
	});
	return inflight;
}

export async function getLatestAgentVersion(): Promise<string | null> {
	return (await getLatestAgentRelease())?.version ?? null;
}

/** Parses "v1.2.3" / "1.2.3-beta" the same way the agent does. */
function parseVersion(s: string): [number, number, number] | null {
	const m = s.trim().replace(/^v/, "").match(/^(\d+)\.(\d+)\.(\d+)/);
	return m ? [Number(m[1]), Number(m[2]), Number(m[3])] : null;
}

export function isOutdated(current: string, latest: string): boolean {
	const a = parseVersion(current);
	const b = parseVersion(latest);
	if (!a || !b) return false;
	for (let i = 0; i < 3; i++) {
		if (a[i]! !== b[i]!) return a[i]! < b[i]!;
	}
	return false;
}
