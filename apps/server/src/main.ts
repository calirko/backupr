import { Hono } from "hono";
import { websocket } from "hono/bun";
import { bodyLimit } from "hono/body-limit";
import { compress } from "hono/compress";
import { secureHeaders } from "hono/secure-headers";
import { ensureBucket } from "./lib/storage";
import { handleError } from "./lib/errors";
import { scheduler } from "./scheduler";
import { initAgentStatusTracking } from "./agent-status";
import { registerNotificationTasks } from "./notifications";
import upgradeAgentWebSocket from "./ws.agent";
import upgradeWebWebSocket, { initAgentStatusListener } from "./ws.web";
import userRoutes from "./routes/users";
import agentRoutes from "./routes/agents";
import backupPolicyRoutes from "./routes/backup-policies";
import backupJobRoutes from "./routes/backup-jobs";
import backupRoutes from "./routes/backups";
import generalRoutes from "./routes/general";
import notificationRoutes from "./routes/notifications";
import apiTokenRoutes from "./routes/api-tokens";
import integrationRoutes from "./routes/integration";
import agentDownloadRoutes from "./routes/agent-download";

const MAX_BODY_BYTES = 1024 * 1024;

const app = new Hono();

// The API only serves JSON; lock it down and keep responses out of shared caches
app.use(
	"/api/*",
	secureHeaders({
		contentSecurityPolicy: { defaultSrc: ["'none'"], frameAncestors: ["'none'"] },
		xFrameOptions: "DENY",
		referrerPolicy: "no-referrer",
	}),
);
app.use("/api/*", async (c, next) => {
	await next();
	if (!c.res.headers.has("Cache-Control")) {
		c.header("Cache-Control", "no-store");
	}
});

// gzip/deflate JSON responses (WebSocket upgrades carry no body and are skipped)
app.use("/api/*", compress());

// Backups go straight to object storage via presigned URLs; no route needs big bodies
app.use(
	"/api/*",
	bodyLimit({
		maxSize: MAX_BODY_BYTES,
		onError: (c) => c.json({ error: "Request body too large" }, 413),
	}),
);

app.onError(handleError);

app.notFound((c) => c.json({ error: "Not found" }, 404));

userRoutes(app);
agentRoutes(app);
backupPolicyRoutes(app);
backupJobRoutes(app);
backupRoutes(app);
generalRoutes(app);
notificationRoutes(app);
apiTokenRoutes(app);
integrationRoutes(app);
agentDownloadRoutes(app);

app.get("/api/agent/ws", upgradeAgentWebSocket);
app.get("/api/web/ws", upgradeWebWebSocket);

initAgentStatusListener();

ensureBucket().catch((err) =>
	console.error("[storage] Failed to ensure bucket:", err),
);

initAgentStatusTracking();
registerNotificationTasks();
scheduler.start();

export default {
	port: 5174,
	fetch: app.fetch,
	// Bun closes connections idle for 10s by default; the first request for
	// an agent binary waits while it is mirrored from GitHub (routes/agent-download.ts).
	idleTimeout: 120,
	websocket,
	maxRequestBodySize: MAX_BODY_BYTES * 2,
};
