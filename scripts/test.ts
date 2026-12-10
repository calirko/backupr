// Starts compose.test.yml, applies the migrations, runs the server tests,
// tears it down.
//
//   bun run test                 every test
//   bun run test integration     only files matching "integration"
import { $ } from "bun";

const compose = ["docker", "compose", "-f", "compose.test.yml"];
const env = {
	...process.env,
	NODE_ENV: "test",
	DATABASE_URL: "postgresql://backupr:backupr@localhost:55433/backupr_test",
	JWT_SECRET: "test-secret-that-is-at-least-32-characters-long",
};

let exitCode = 1;
try {
	await $`${compose} up -d --wait`;
	await $`bunx prisma migrate deploy`.cwd("apps/server").env(env).quiet();
	const only = process.argv.slice(2);
	const result = await $`bun test ${only}`
		.cwd("apps/server")
		.env(env)
		.nothrow();
	exitCode = result.exitCode;
} finally {
	await $`${compose} down -v`.quiet().nothrow();
}
process.exit(exitCode);
