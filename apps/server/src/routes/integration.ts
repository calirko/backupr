import type { Hono } from "hono";
import { rateLimiter } from "hono-rate-limiter";
import { initBackup } from "../backup";
import {
	type IntegrationVariables,
	integrationAuth,
	integrationError,
} from "../lib/api-token";
import { IS_PRODUCTION } from "../lib/env";
import { prisma } from "../lib/prisma";
import { getClientIp } from "../lib/rate-limit";
import { agentRegistry } from "../ws.agent";

/**
 * Integration API v1: read agents, jobs and backups, and start a backup.
 * For other servers (herdr), authenticated with an API token (lib/api-token.ts).
 *
 * Conventions, kept stable for callers:
 * - snake_case fields, ISO dates, sizes as numbers of bytes;
 * - backup status lowercase: pending, in_progress, completed, failed;
 * - errors are `{ error: <code>, message }` with a stable code;
 * - fields are added, never renamed or removed, within v1.
 */
export const INTEGRATION_PREFIX = "/api/integration/v1";

const db = prisma;

// Callers poll a running backup, so allow far more than the panel's limit.
const integrationRateLimit = IS_PRODUCTION
	? rateLimiter({
			windowMs: 15 * 60 * 1000,
			limit: 3000,
			standardHeaders: "draft-6",
			keyGenerator: getClientIp,
			handler: (c) =>
				integrationError(c as never, 429, "rate_limited", "Too many requests"),
		})
	: async (_c: unknown, next: () => Promise<void>) => {
			await next();
		};

type BackupRow = {
	id: string;
	backup_job_id: string;
	status: string;
	size_bytes: bigint | null;
	error: string | null;
	started_at: Date | null;
	completed_at: Date | null;
	triggered_by: { name: string | null; username: string } | null;
	triggered_by_token: { name: string } | null;
};

const backupSelect = {
	id: true,
	backup_job_id: true,
	status: true,
	size_bytes: true,
	error: true,
	started_at: true,
	completed_at: true,
	triggered_by: { select: { name: true, username: true } },
	triggered_by_token: { select: { name: true } },
} as const;

const FINISHED = new Set(["COMPLETED", "FAILED"]);

export function toBackup(b: BackupRow) {
	const finished = FINISHED.has(b.status);
	return {
		id: b.id,
		job_id: b.backup_job_id,
		status: b.status.toLowerCase(),
		size_bytes: b.size_bytes === null ? null : Number(b.size_bytes),
		error: b.error,
		started_at: b.started_at?.toISOString() ?? null,
		// completed_at is @updatedAt, so it only means "finished" once it is.
		completed_at: finished ? (b.completed_at?.toISOString() ?? null) : null,
		triggered_by: b.triggered_by_token
			? { kind: "api_token", name: b.triggered_by_token.name }
			: b.triggered_by
				? { kind: "user", name: b.triggered_by.name ?? b.triggered_by.username }
				: { kind: "schedule", name: null },
	};
}

function isOnline(agentId: string): boolean {
	return agentRegistry.get(agentId)?.status === "online";
}

type JobRow = {
	id: string;
	agent_id: string;
	name: string;
	cron: string;
	files: string[];
	is_active: boolean;
	backups: BackupRow[];
};

function toJob(job: JobRow, lastSuccess: BackupRow | null) {
	const last = job.backups[0] ?? null;
	return {
		id: job.id,
		agent_id: job.agent_id,
		name: job.name,
		cron: job.cron,
		files: job.files,
		is_active: job.is_active,
		last_backup: last ? toBackup(last) : null,
		last_success: lastSuccess ? toBackup(lastSuccess) : null,
	};
}

const jobSelect = {
	id: true,
	agent_id: true,
	name: true,
	cron: true,
	files: true,
	is_active: true,
	backups: { orderBy: { started_at: "desc" }, take: 1, select: backupSelect },
} as const;

async function lastSuccesses(
	jobIds: string[],
): Promise<Map<string, BackupRow>> {
	if (jobIds.length === 0) return new Map();
	const rows = await db.backup.findMany({
		where: { backup_job_id: { in: jobIds }, status: "COMPLETED" },
		orderBy: [{ backup_job_id: "asc" }, { started_at: "desc" }],
		distinct: ["backup_job_id"],
		select: backupSelect,
	});
	return new Map(rows.map((r) => [r.backup_job_id, r]));
}

export default async function integrationRoutes(app: Hono) {
	const api = app.basePath(INTEGRATION_PREFIX) as unknown as Hono<{
		Variables: IntegrationVariables;
	}>;
	api.use("*", integrationRateLimit, integrationAuth);

	// Every agent that is not deleted, with what it last reported about itself.
	api.get("/agents", async (c) => {
		const agents = await db.agent.findMany({
			where: { deleted_at: null },
			orderBy: { name: "asc" },
			select: {
				id: true,
				name: true,
				is_active: true,
				agentSessions: {
					orderBy: { last_seen_at: "desc" },
					take: 1,
					select: { info: true, last_seen_at: true },
				},
			},
		});
		return c.json({
			data: agents.map(({ agentSessions, ...agent }) => {
				const session = agentSessions[0];
				const info = (session?.info ?? {}) as Record<string, unknown>;
				const text = (key: string) =>
					typeof info[key] === "string" ? (info[key] as string) : null;
				return {
					id: agent.id,
					name: agent.name,
					is_active: agent.is_active,
					online: isOnline(agent.id),
					hostname: text("hostname"),
					agent_version: text("agent_version"),
					last_seen_at: session?.last_seen_at.toISOString() ?? null,
				};
			}),
		});
	});

	api.get("/agents/:id/jobs", async (c) => {
		const agentId = c.req.param("id");
		const agent = await db.agent.findFirst({
			where: { id: agentId, deleted_at: null },
			select: { id: true },
		});
		if (!agent)
			return integrationError(c, 404, "agent_not_found", "Agent not found");
		const jobs = await db.backupJob.findMany({
			where: { agent_id: agentId, deleted_at: null },
			orderBy: { name: "asc" },
			select: jobSelect,
		});
		const successes = await lastSuccesses(jobs.map((j) => j.id));
		return c.json({
			data: jobs.map((j) => toJob(j, successes.get(j.id) ?? null)),
		});
	});

	api.get("/jobs/:id", async (c) => {
		const job = await db.backupJob.findFirst({
			where: {
				id: c.req.param("id"),
				deleted_at: null,
				agent: { deleted_at: null },
			},
			select: jobSelect,
		});
		if (!job)
			return integrationError(c, 404, "job_not_found", "Backup job not found");
		const successes = await lastSuccesses([job.id]);
		return c.json({
			...toJob(job, successes.get(job.id) ?? null),
			agent_online: isOnline(job.agent_id),
		});
	});

	// Starts a backup now. The agent queues it behind one already running.
	api.post("/jobs/:id/backups", async (c) => {
		const job = await db.backupJob.findFirst({
			where: {
				id: c.req.param("id"),
				deleted_at: null,
				agent: { deleted_at: null },
			},
			select: {
				id: true,
				agent_id: true,
				is_active: true,
				agent: { select: { is_active: true } },
			},
		});
		if (!job)
			return integrationError(c, 404, "job_not_found", "Backup job not found");
		if (!job.is_active || !job.agent.is_active) {
			return integrationError(
				c,
				409,
				"job_inactive",
				"The backup job or its agent is turned off",
			);
		}
		if (!isOnline(job.agent_id)) {
			return integrationError(
				c,
				409,
				"agent_offline",
				"The job's agent is not connected",
			);
		}

		let backupId: string;
		try {
			({ backupId } = await initBackup(job.id, {
				triggeredByTokenId: c.get("apiToken").id,
			}));
		} catch (err) {
			console.error("[integration] could not start backup:", err);
			return integrationError(
				c,
				500,
				"start_failed",
				err instanceof Error ? err.message : "Could not start the backup",
			);
		}
		const backup = await db.backup.findUniqueOrThrow({
			where: { id: backupId },
			select: backupSelect,
		});
		return c.json(toBackup(backup), 201);
	});

	api.get("/backups/:id", async (c) => {
		const backup = await db.backup.findUnique({
			where: { id: c.req.param("id") },
			select: backupSelect,
		});
		if (!backup)
			return integrationError(c, 404, "backup_not_found", "Backup not found");
		return c.json(toBackup(backup));
	});
}
