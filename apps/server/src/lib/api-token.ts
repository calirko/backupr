import { createHash, randomBytes } from "node:crypto";
import type { Context, Next } from "hono";
import { prisma } from "./prisma";

/**
 * API tokens give other servers (e.g. herdr) access to /api/integration/v1.
 * A token is `bkp_` plus 32 random bytes in base64url. Only its SHA-256 is
 * stored, so a leaked database does not leak usable tokens.
 */
const TOKEN_PREFIX = "bkp_";
const TOKEN_PATTERN = /^bkp_[A-Za-z0-9_-]{43}$/;
/** How much of the token the list shows (prefix plus a few characters). */
const SHOWN_CHARS = 12;
/** `last_used_at` is written at most this often per token. */
const TOUCH_INTERVAL_MS = 60_000;

export function generateApiToken(): {
	token: string;
	hash: string;
	prefix: string;
} {
	const token = TOKEN_PREFIX + randomBytes(32).toString("base64url");
	return {
		token,
		hash: hashApiToken(token),
		prefix: token.slice(0, SHOWN_CHARS),
	};
}

export function hashApiToken(token: string): string {
	return createHash("sha256").update(token).digest("hex");
}

export function looksLikeApiToken(value: string): boolean {
	return TOKEN_PATTERN.test(value);
}

export type ApiTokenIdentity = { id: string; name: string };

export type IntegrationVariables = { apiToken: ApiTokenIdentity };

/** Integration API errors carry a stable code and a readable message. */
export function integrationError(
	c: Context,
	status: 400 | 401 | 404 | 409 | 429 | 500,
	error: string,
	message: string,
) {
	return c.json({ error, message }, status);
}

/**
 * Accepts `Authorization: Bearer bkp_...` for a token that exists and is not
 * revoked. Never accepts a user session: integration routes are only for
 * API tokens, and user routes never accept API tokens.
 */
export const integrationAuth = async (
	c: Context<{ Variables: IntegrationVariables }>,
	next: Next,
) => {
	const header = c.req.header("Authorization") ?? "";
	const token = header.startsWith("Bearer ") ? header.slice(7).trim() : "";
	if (!looksLikeApiToken(token)) {
		return integrationError(
			c,
			401,
			"unauthorized",
			"Missing or malformed API token",
		);
	}

	const found = await prisma.apiToken.findUnique({
		where: { token_hash: hashApiToken(token) },
		select: { id: true, name: true, revoked_at: true, last_used_at: true },
	});
	if (!found || found.revoked_at) {
		return integrationError(
			c,
			401,
			"unauthorized",
			"Unknown or revoked API token",
		);
	}

	const now = Date.now();
	if (
		!found.last_used_at ||
		now - found.last_used_at.getTime() > TOUCH_INTERVAL_MS
	) {
		await prisma.apiToken
			.update({
				where: { id: found.id },
				data: { last_used_at: new Date(now) },
			})
			.catch((err) => console.warn("[api-token] could not record use:", err));
	}

	c.set("apiToken", { id: found.id, name: found.name });
	await next();
};
