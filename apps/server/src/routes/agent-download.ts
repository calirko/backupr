// Serves the agent's binaries from this server, so installing never needs a
// GitHub link and the install command stays short:
//
//   GET /api/i                  the bootstrap: the agent build that runs on
//                               every Windows version (32-bit, Windows 7+).
//                               Its `install` command picks the right build
//                               for the machine and fetches it from below.
//   GET /api/agent/dl/:asset    any asset of the latest release (+ ".sig")
//
// Files are mirrored from the latest GitHub release into a local cache on
// first request. They are served as-is: the agent checks every binary against
// the release signing key, so this server (or its cache) cannot slip in a
// modified one.

import { mkdir, readdir, rename, rm, stat } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { Context, Hono } from "hono";
import { getLatestAgentRelease } from "../lib/agent-release";
import { rateLimit } from "../lib/rate-limit";

export const BOOTSTRAP_ASSET = "backupr-agent-i686-win7-windows.exe";

const CACHE_DIR =
	process.env.AGENT_CACHE_DIR ?? join(tmpdir(), "backupr-agent-cache");
const MAX_ASSET_BYTES = 200 * 1024 * 1024;
const DOWNLOAD_TIMEOUT_MS = 2 * 60_000;
/** Release assets only: no paths, nothing GitHub didn't publish. */
const ASSET_NAME = /^[A-Za-z0-9][A-Za-z0-9._-]{0,99}$/;

const inflight = new Map<string, Promise<string>>();

async function exists(path: string): Promise<boolean> {
	try {
		await stat(path);
		return true;
	} catch {
		return false;
	}
}

/** Drops cached files of older releases. */
async function pruneOldVersions(keep: string): Promise<void> {
	try {
		for (const entry of await readdir(CACHE_DIR)) {
			if (entry !== keep) {
				await rm(join(CACHE_DIR, entry), { recursive: true, force: true });
			}
		}
	} catch {
		// Nothing cached yet.
	}
}

async function download(url: string, dest: string): Promise<void> {
	const res = await fetch(url, {
		redirect: "follow",
		headers: { "User-Agent": "backupr-server" },
		signal: AbortSignal.timeout(DOWNLOAD_TIMEOUT_MS),
	});
	if (!res.ok) throw new Error(`GitHub responded ${res.status}`);
	const length = Number(res.headers.get("content-length") ?? 0);
	if (length > MAX_ASSET_BYTES) throw new Error(`Asset too large (${length} bytes)`);

	// Read it all first: the abort signal reliably covers a stalled body read,
	// while streaming a Response into Bun.write could hang for good (seen on
	// Bun 1.3), leaving every later request waiting on that download.
	const bytes = new Uint8Array(await res.arrayBuffer());
	if (bytes.byteLength > MAX_ASSET_BYTES) {
		throw new Error(`Asset too large (${bytes.byteLength} bytes)`);
	}
	const tmp = `${dest}.${crypto.randomUUID()}.part`;
	try {
		await Bun.write(tmp, bytes);
		await rename(tmp, dest);
	} finally {
		await rm(tmp, { force: true });
	}
}

/** Rejects if `promise` takes longer than `ms`, so nothing waits forever. */
function withDeadline<T>(promise: Promise<T>, ms: number, what: string): Promise<T> {
	let timer: ReturnType<typeof setTimeout> | undefined;
	const deadline = new Promise<never>((_, reject) => {
		timer = setTimeout(() => reject(new Error(`${what} timed out`)), ms);
	});
	return Promise.race([promise, deadline]).finally(() => clearTimeout(timer));
}

/** Local path of `asset` from the latest release, mirrored on first use. */
async function cachedAsset(asset: string): Promise<string | null> {
	const release = await getLatestAgentRelease();
	const url = release?.assets.get(asset);
	if (!release || !url) return null;

	const dir = join(CACHE_DIR, release.version);
	const path = join(dir, asset);
	if (await exists(path)) return path;

	const key = `${release.version}/${asset}`;
	let pending = inflight.get(key);
	if (!pending) {
		pending = withDeadline(
			(async () => {
				await mkdir(dir, { recursive: true });
				await pruneOldVersions(release.version);
				await download(url, path);
				return path;
			})(),
			DOWNLOAD_TIMEOUT_MS + 10_000,
			`Mirroring ${asset}`,
		).finally(() => inflight.delete(key));
		inflight.set(key, pending);
	}
	return pending;
}

async function serveAsset(c: Context, asset: string): Promise<Response> {
	if (!ASSET_NAME.test(asset)) return c.json({ error: "Not found" }, 404);

	let path: string | null;
	try {
		path = await cachedAsset(asset);
	} catch (err) {
		console.error(`[agent-download] Could not mirror ${asset}:`, err);
		return c.json({ error: "Agent download unavailable, try again shortly" }, 502);
	}
	if (!path) return c.json({ error: "Not found" }, 404);

	return new Response(Bun.file(path), {
		headers: {
			"Content-Type": "application/octet-stream",
			"Content-Disposition": `attachment; filename="${asset}"`,
			// Short: a new release should reach new installs quickly.
			"Cache-Control": "public, max-age=300",
		},
	});
}

export default function agentDownloadRoutes(app: Hono) {
	app.get("/api/i", rateLimit, (c) => serveAsset(c, BOOTSTRAP_ASSET));
	app.get("/api/agent/dl/:asset", rateLimit, (c) =>
		serveAsset(c, c.req.param("asset") ?? ""),
	);
}
