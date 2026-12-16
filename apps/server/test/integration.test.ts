// Integration API v1 and API token management, against the Postgres of
// compose.test.yml (run through `bun run test` at the repo root).
import { afterAll, beforeAll, describe, expect, test } from "bun:test";
import { Hono } from "hono";
import { handleError } from "../src/lib/errors";
import { prisma } from "../src/lib/prisma";
import { Token } from "../src/lib/token";
import apiTokenRoutes from "../src/routes/api-tokens";
import integrationRoutes from "../src/routes/integration";
import { type AgentState, agentRegistry } from "../src/ws.agent";

const db = prisma;
const app = new Hono();
app.onError(handleError);
apiTokenRoutes(app);
integrationRoutes(app);

let userToken = "";
let userId = "";
let agentId = "";
let offlineAgentId = "";
let jobId = "";
let inactiveJobId = "";
let offlineJobId = "";
const sent: unknown[] = [];

async function call(
	path: string,
	init: { method?: string; body?: unknown; token?: string } = {},
) {
	const headers: Record<string, string> = {};
	if (init.token !== undefined) headers.Authorization = `Bearer ${init.token}`;
	if (init.body !== undefined) headers["Content-Type"] = "application/json";
	const res = await app.request(path, {
		method: init.method ?? "GET",
		headers,
		body: init.body === undefined ? undefined : JSON.stringify(init.body),
	});
	return { status: res.status, json: (await res.json()) as any };
}

async function newApiToken(
	name: string,
): Promise<{ id: string; token: string }> {
	const res = await call("/api/api-tokens", {
		method: "POST",
		body: { name },
		token: userToken,
	});
	expect(res.status).toBe(201);
	return res.json;
}

beforeAll(async () => {
	await db.$executeRawUnsafe(
		`TRUNCATE "backups", "backup_job_policies", "backup_jobs", "agent_status",
		 "agent_sessions", "agent_codes", "agents", "api_tokens", "user_sessions",
		 "push_subscriptions", "users" CASCADE`,
	);
	const user = await db.user.create({
		data: {
			username: "ana",
			email: "ana@example.com",
			name: "Ana",
			password: "x",
		},
	});
	userId = user.id;
	const now = Token.nowInSeconds();
	userToken = await Token.generate({
		user: { id: user.id, name: user.name, email: user.email },
		iat: now,
		nbf: now,
		exp: now + 3600,
		iss: "backupr",
	});
	await db.userSession.create({
		data: {
			token: userToken,
			user_id: user.id,
			expires_at: new Date(Date.now() + 3600_000),
		},
	});

	const agent = await db.agent.create({
		data: { name: "SERVIDOR-FB", created_by_id: userId },
	});
	agentId = agent.id;
	await db.agentSession.create({
		data: {
			agent_id: agentId,
			token: "agent-session",
			info: { hostname: "SRV-DADOS", agent_version: "2.1.2" },
		},
	});
	const offline = await db.agent.create({
		data: { name: "CAIXA-2", created_by_id: userId },
	});
	offlineAgentId = offline.id;

	const job = (name: string, agent: string, is_active = true) =>
		db.backupJob.create({
			data: {
				name,
				cron: "0 3 * * *",
				files: ["C:\\MK\\DADOS.FDB"],
				agent_id: agent,
				created_by_id: userId,
				is_active,
			},
		});
	jobId = (await job("Banco de dados", agentId)).id;
	inactiveJobId = (await job("Desligado", agentId, false)).id;
	offlineJobId = (await job("Caixa", offlineAgentId)).id;

	agentRegistry.set(agentId, {
		agentId,
		sessionId: "s",
		connectionId: "c",
		status: "online",
		lastSeen: new Date(),
		websocket: {
			send: (msg: string) => sent.push(JSON.parse(msg)),
		} as unknown as WebSocket,
	} satisfies AgentState);
});

afterAll(async () => {
	agentRegistry.clear();
	await db.$disconnect();
});

describe("API token management", () => {
	test("a token is shown once, listed by prefix, never stored in clear", async () => {
		const created = await newApiToken("herdr");
		expect(created.token).toMatch(/^bkp_/);

		const list = await call("/api/api-tokens", { token: userToken });
		expect(list.status).toBe(200);
		const row = list.json.data.find((t: { id: string }) => t.id === created.id);
		expect(row.name).toBe("herdr");
		expect(created.token.startsWith(row.prefix)).toBe(true);
		expect(row.token).toBeUndefined();
		expect(row.created_by.username).toBe("ana");
		expect(JSON.stringify(list.json)).not.toContain(created.token);

		const stored = await db.apiToken.findUniqueOrThrow({
			where: { id: created.id },
		});
		expect(stored.token_hash).not.toBe(created.token);
	});

	test("needs a user session, and a name", async () => {
		expect((await call("/api/api-tokens")).status).toBe(401);
		const { token } = await newApiToken("other");
		// An API token is not a user session.
		expect((await call("/api/api-tokens", { token })).status).toBe(401);
		const noName = await call("/api/api-tokens", {
			method: "POST",
			body: {},
			token: userToken,
		});
		expect(noName.status).toBe(400);
	});

	test("a revoked token stops working at once and stays listed", async () => {
		const { id, token } = await newApiToken("to revoke");
		expect((await call("/api/integration/v1/agents", { token })).status).toBe(
			200,
		);

		const revoke = await call(`/api/api-tokens/${id}/revoke`, {
			method: "POST",
			token: userToken,
		});
		expect(revoke.status).toBe(200);
		const after = await call("/api/integration/v1/agents", { token });
		expect(after.status).toBe(401);
		expect(after.json.error).toBe("unauthorized");

		const list = await call("/api/api-tokens", { token: userToken });
		const row = list.json.data.find((t: { id: string }) => t.id === id);
		expect(row.revoked_at).not.toBeNull();
		expect(
			(
				await call("/api/api-tokens/nope/revoke", {
					method: "POST",
					token: userToken,
				})
			).status,
		).toBe(404);
	});
});

describe("integration API v1", () => {
	let token = "";
	beforeAll(async () => {
		token = (await newApiToken("herdr")).token;
	});

	test("refuses missing, malformed, unknown tokens and user sessions", async () => {
		for (const t of [
			undefined,
			"",
			"abc",
			userToken,
			`bkp_${"a".repeat(43)}`,
		]) {
			const res = await call("/api/integration/v1/agents", { token: t });
			expect(res.status).toBe(401);
			expect(res.json.error).toBe("unauthorized");
		}
	});

	test("lists agents with hostname and online state, and records the token's use", async () => {
		const res = await call("/api/integration/v1/agents", { token });
		expect(res.status).toBe(200);
		const byName = Object.fromEntries(
			res.json.data.map((a: { name: string }) => [a.name, a]),
		);
		expect(byName["SERVIDOR-FB"]).toMatchObject({
			id: agentId,
			online: true,
			hostname: "SRV-DADOS",
			agent_version: "2.1.2",
			is_active: true,
		});
		expect(byName["CAIXA-2"]).toMatchObject({ online: false, hostname: null });

		const used = await db.apiToken.findFirstOrThrow({
			where: { name: "herdr", revoked_at: null },
			orderBy: { created_at: "desc" },
		});
		expect(used.last_used_at).not.toBeNull();
	});

	test("lists an agent's jobs and reads one job", async () => {
		const res = await call(`/api/integration/v1/agents/${agentId}/jobs`, {
			token,
		});
		expect(res.status).toBe(200);
		expect(res.json.data.map((j: { name: string }) => j.name)).toEqual([
			"Banco de dados",
			"Desligado",
		]);
		expect(res.json.data[0]).toMatchObject({
			id: jobId,
			agent_id: agentId,
			files: ["C:\\MK\\DADOS.FDB"],
			is_active: true,
			last_backup: null,
			last_success: null,
		});

		const one = await call(`/api/integration/v1/jobs/${jobId}`, { token });
		expect(one.status).toBe(200);
		expect(one.json).toMatchObject({ id: jobId, agent_online: true });

		const missing = await call("/api/integration/v1/agents/nope/jobs", {
			token,
		});
		expect(missing.status).toBe(404);
		expect(missing.json.error).toBe("agent_not_found");
		const noJob = await call("/api/integration/v1/jobs/nope", { token });
		expect(noJob.json.error).toBe("job_not_found");
	});

	test("starts a backup, names the token, and reports it until it completes", async () => {
		sent.length = 0;
		const res = await call(`/api/integration/v1/jobs/${jobId}/backups`, {
			method: "POST",
			token,
		});
		expect(res.status).toBe(201);
		expect(res.json).toMatchObject({
			job_id: jobId,
			status: "pending",
			completed_at: null,
			size_bytes: null,
			triggered_by: { kind: "api_token", name: "herdr" },
		});
		const backupId = res.json.id;
		expect(sent).toHaveLength(1);
		expect(sent[0]).toMatchObject({
			type: "start_backup",
			backupJob: { id: backupId, jobId, files: ["C:\\MK\\DADOS.FDB"] },
		});

		const pending = await call(`/api/integration/v1/backups/${backupId}`, {
			token,
		});
		expect(pending.json.status).toBe("pending");

		await db.backup.update({
			where: { id: backupId },
			data: { status: "IN_PROGRESS" },
		});
		const running = await call(`/api/integration/v1/backups/${backupId}`, {
			token,
		});
		expect(running.json).toMatchObject({
			status: "in_progress",
			completed_at: null,
		});

		await db.backup.update({
			where: { id: backupId },
			data: { status: "COMPLETED", size_bytes: 5_368_709_120n },
		});
		const done = await call(`/api/integration/v1/backups/${backupId}`, {
			token,
		});
		expect(done.json.status).toBe("completed");
		expect(done.json.size_bytes).toBe(5_368_709_120);
		expect(done.json.completed_at).not.toBeNull();

		const job = await call(`/api/integration/v1/jobs/${jobId}`, { token });
		expect(job.json.last_backup.id).toBe(backupId);
		expect(job.json.last_success.id).toBe(backupId);
	});

	test("a failed backup carries its error; other triggers are named", async () => {
		const scheduled = await db.backup.create({
			data: {
				backup_job_id: jobId,
				status: "FAILED",
				error: "disk full",
				started_at: new Date(Date.now() + 1000),
			},
		});
		const byUser = await db.backup.create({
			data: { backup_job_id: jobId, triggered_by_id: userId },
		});
		const failed = await call(`/api/integration/v1/backups/${scheduled.id}`, {
			token,
		});
		expect(failed.json).toMatchObject({
			status: "failed",
			error: "disk full",
			triggered_by: { kind: "schedule", name: null },
		});
		expect(failed.json.completed_at).not.toBeNull();
		const manual = await call(`/api/integration/v1/backups/${byUser.id}`, {
			token,
		});
		expect(manual.json.triggered_by).toEqual({ kind: "user", name: "Ana" });

		const job = await call(`/api/integration/v1/jobs/${jobId}`, { token });
		expect(job.json.last_backup.id).toBe(scheduled.id);
		expect(job.json.last_success.status).toBe("completed");

		const missing = await call("/api/integration/v1/backups/nope", { token });
		expect(missing.status).toBe(404);
		expect(missing.json.error).toBe("backup_not_found");
	});

	test("refuses to start on an inactive job or an offline agent, writing nothing", async () => {
		const before = await db.backup.count();
		const inactive = await call(
			`/api/integration/v1/jobs/${inactiveJobId}/backups`,
			{
				method: "POST",
				token,
			},
		);
		expect(inactive.status).toBe(409);
		expect(inactive.json.error).toBe("job_inactive");
		const offline = await call(
			`/api/integration/v1/jobs/${offlineJobId}/backups`,
			{
				method: "POST",
				token,
			},
		);
		expect(offline.status).toBe(409);
		expect(offline.json.error).toBe("agent_offline");
		const missing = await call("/api/integration/v1/jobs/nope/backups", {
			method: "POST",
			token,
		});
		expect(missing.status).toBe(404);
		expect(await db.backup.count()).toBe(before);
	});

	test("deleted jobs and agents are not visible", async () => {
		await db.backupJob.update({
			where: { id: offlineJobId },
			data: { deleted_at: new Date() },
		});
		await db.agent.update({
			where: { id: offlineAgentId },
			data: { deleted_at: new Date() },
		});
		const agents = await call("/api/integration/v1/agents", { token });
		expect(agents.json.data.map((a: { id: string }) => a.id)).not.toContain(
			offlineAgentId,
		);
		expect(
			(await call(`/api/integration/v1/jobs/${offlineJobId}`, { token }))
				.status,
		).toBe(404);
	});
});
