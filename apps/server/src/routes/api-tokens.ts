import type { Hono } from "hono";
import { generateApiToken } from "../lib/api-token";
import { auth } from "../lib/auth";
import { prisma } from "../lib/prisma";
import { rateLimit } from "../lib/rate-limit";
import { field, param, readJson } from "../lib/validate";

const db = prisma;

/**
 * Managing API tokens for the integration API (see routes/integration.ts).
 * Every user sees and manages every token: backupr has no roles.
 */
export default async function apiTokenRoutes(app: Hono) {
	app.get("/api/api-tokens", rateLimit, auth, async (c) => {
		const tokens = await db.apiToken.findMany({
			orderBy: [
				{ revoked_at: { sort: "desc", nulls: "first" } },
				{ created_at: "desc" },
			],
			select: {
				id: true,
				name: true,
				prefix: true,
				created_at: true,
				last_used_at: true,
				revoked_at: true,
				created_by: { select: { id: true, name: true, username: true } },
			},
		});
		return c.json({ data: tokens });
	});

	// The token itself is in this response only; it cannot be read again.
	app.post("/api/api-tokens", rateLimit, auth, async (c) => {
		const json = await readJson(c);
		const name = field.string(json, "name", { required: true, max: 100 })!;
		const { token, hash, prefix } = generateApiToken();
		const created = await db.apiToken.create({
			data: { name, token_hash: hash, prefix, created_by_id: c.get("user").id },
			select: { id: true, name: true, prefix: true, created_at: true },
		});
		return c.json({ ...created, token }, 201);
	});

	// Revoking keeps the row, so backups it started still name it.
	app.post("/api/api-tokens/:id/revoke", rateLimit, auth, async (c) => {
		const id = param(c, "id");
		const found = await db.apiToken.findUnique({ where: { id } });
		if (!found) return c.json({ error: "API token not found" }, 404);
		if (!found.revoked_at) {
			await db.apiToken.update({
				where: { id },
				data: { revoked_at: new Date() },
			});
		}
		return c.json({ message: "API token revoked" });
	});
}
