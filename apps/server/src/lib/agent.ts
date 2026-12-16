const SERVER_URL = process.env.SERVER_URL || "http://localhost:5174";

export function generateAgentCode(): { code: string; encoded: string } {
	const code = crypto.randomUUID();

	const encoded = btoa(
		JSON.stringify({
			serverUrl: SERVER_URL,
			agentCode: code,
		}),
	);

	return { code, encoded };
}

/**
 * One-line PowerShell commands that install, pair and start the agent. No
 * script is downloaded or evaluated: the server's bootstrap exe does all the
 * work (see routes/agent-download.ts), which keeps AV from flagging it.
 *
 * - `install_command`: curl.exe ships with Windows 10 1803+ / Server 2019+.
 * - `install_command_legacy`: anything older (PowerShell 2+, Windows 7 /
 *   Server 2008 R2-2016), with TLS 1.2 switched on by hand.
 */
export function installCommands(encodedCode: string): {
	install_command: string;
	install_command_legacy: string;
} {
	const url = `${SERVER_URL.replace(/\/+$/, "")}/api/i`;
	const exe = "$env:TEMP\\backupr.exe";
	return {
		install_command: `curl.exe -fLo ${exe} ${url}; & ${exe} install ${encodedCode}`,
		install_command_legacy: `[Net.ServicePointManager]::SecurityProtocol=3072; (New-Object Net.WebClient).DownloadFile('${url}', "${exe}"); & ${exe} install ${encodedCode}`,
	};
}

export interface AgentToken {
	serverUrl: string;
	agentId: string;
	agentName: string;
	sessionId: string;
}

// The IDs are visible in the UI, so the random `secret` is what actually
// makes the token unguessable. Agents treat the token as opaque.
export function generateAgentToken({
	agentName,
	agentId,
	sessionId,
}: {
	agentName: string;
	agentId: string;
	sessionId: string;
}): string {
	return btoa(
		JSON.stringify({
			serverUrl: SERVER_URL,
			agentId,
			agentName,
			sessionId,
			secret: Buffer.from(
				crypto.getRandomValues(new Uint8Array(32)),
			).toString("base64url"),
		}),
	);
}
