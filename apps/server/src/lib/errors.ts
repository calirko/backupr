import type { Context } from "hono";
import { Prisma } from "../../prisma/generated/prisma/client";
import { QueryError } from "./query";
import { HttpError } from "./validate";

/** The app's error handler: known errors become JSON with their status. */
export function handleError(err: Error, c: Context) {
	if (err instanceof HttpError) {
		return c.json({ error: err.message }, err.status);
	}
	if (err instanceof QueryError) {
		return c.json({ error: err.message }, 400);
	}
	if (err instanceof Prisma.PrismaClientKnownRequestError) {
		switch (err.code) {
			case "P2025":
				return c.json({ error: "Not found" }, 404);
			case "P2002":
				return c.json(
					{ error: "A record with that value already exists" },
					409,
				);
			case "P2003":
				return c.json({ error: "Referenced record does not exist" }, 400);
		}
	}
	if (err instanceof Prisma.PrismaClientValidationError) {
		return c.json({ error: "Invalid request" }, 400);
	}

	console.error(`[http] ${c.req.method} ${c.req.path} failed:`, err);
	return c.json({ error: "Internal server error" }, 500);
}
