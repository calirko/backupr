import {
	AppleLogoIcon,
	ArrowClockwiseIcon,
	BellRingingIcon,
	ChartBarIcon,
	ClipboardIcon,
	DeviceMobileIcon,
	EnvelopeSimpleIcon,
	FloppyDiskIcon,
	HardDrivesIcon,
	KeyIcon,
	LinuxLogoIcon,
	LockSimpleIcon,
	SignOutIcon,
	SlidersIcon,
	UserIcon,
	WindowsLogoIcon,
	XSquareIcon,
} from "@phosphor-icons/react";
import { jwtDecode } from "jwt-decode";
import { useEffect, useState } from "react";
import { toast } from "sonner";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import {
	Card,
	CardContent,
	CardFooter,
	CardHeader,
	CardTitle,
} from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { getGravatarImageUrl } from "@/lib/gravatar";
import { cn } from "@/lib/utils";
import { Dialog, DialogContent, DialogTitle } from "../../ui/dialog";
import {
	getPushState,
	type PushState,
	subscribePush,
	unsubscribePush,
} from "@/lib/push";

const tabs = [
	{ id: "account", label: "Account", icon: UserIcon },
	{ id: "preferences", label: "Preferences", icon: SlidersIcon },
	{ id: "security", label: "Security", icon: LockSimpleIcon },
	{ id: "api-tokens", label: "API tokens", icon: KeyIcon },
] as const;

type TabId = (typeof tabs)[number]["id"];

function AccountPanel() {
	const [user, setUser] = useState({ id: "", name: "", email: "", avatar: "" });
	const [saving, setSaving] = useState(false);
	const [refreshing, setRefreshing] = useState(false);

	useEffect(() => {
		const token = localStorage.getItem("token");
		if (token) {
			const decoded: any = jwtDecode(token);
			setUser({
				id: decoded.user?.id ?? "",
				name: decoded.user?.name ?? "",
				email: decoded.user?.email ?? "",
				avatar: getGravatarImageUrl(decoded.user?.email) ?? "",
			});
		}
	}, []);

	async function handleUsernameChange(e: React.FormEvent<HTMLFormElement>) {
		e.preventDefault();
		const username = (
			new FormData(e.currentTarget).get("username") as string
		)?.trim();
		if (!username) {
			toast.warning("Username is required");
			return;
		}
		setSaving(true);
		try {
			const res = await fetch(`/api/users/${user.id}`, {
				method: "PATCH",
				headers: {
					"Content-Type": "application/json",
					Authorization: `Bearer ${localStorage.getItem("token")}`,
				},
				body: JSON.stringify({ username }),
			});
			if (!res.ok) {
				const err = await res.json();
				toast.error("Failed to update username", { description: err.error });
			} else {
				toast.success("Username updated");
			}
		} catch (err) {
			toast.error("Failed to update username", {
				description: err instanceof Error ? err.message : String(err),
			});
		} finally {
			setSaving(false);
		}
	}

	async function handleRefreshToken() {
		setRefreshing(true);
		try {
			const res = await fetch("/api/auth/refresh", {
				method: "POST",
				headers: { Authorization: `Bearer ${localStorage.getItem("token")}` },
			});
			if (!res.ok) {
				const err = await res.json();
				toast.error("Failed to refresh token", { description: err.error });
			} else {
				const { token } = await res.json();
				localStorage.setItem("token", token);
				toast.success("Token refreshed");
			}
		} catch (err) {
			toast.error("Failed to refresh token", {
				description: err instanceof Error ? err.message : String(err),
			});
		} finally {
			setRefreshing(false);
		}
	}

	return (
		<div className="flex flex-col gap-3">
			{/* User info */}
			<Card size="sm">
				<CardContent className="flex items-center gap-3">
					<div className="size-10 dynround bg-muted flex items-center justify-center shrink-0 overflow-hidden">
						{user.avatar ? (
							<img
								src={user.avatar}
								alt={user.name}
								className="h-full w-full object-cover"
								onError={(e) =>
									((e.currentTarget as HTMLImageElement).style.display = "none")
								}
							/>
						) : (
							<UserIcon className="size-5" />
						)}
					</div>
					<div className="flex flex-col min-w-0">
						<span className="text-sm font-medium leading-none truncate">
							{user.name}
						</span>
						<span className="text-xs text-muted-foreground truncate mt-0.5">
							{user.email}
						</span>
					</div>
				</CardContent>
			</Card>

			{/* Change username */}
			<Card size="sm">
				<CardHeader className="border-b">
					<CardTitle>Username</CardTitle>
				</CardHeader>
				<CardContent>
					<form
						onSubmit={handleUsernameChange}
						id="change-username"
						className="space-y-1.5"
					>
						<Label>New username</Label>
						<Input name="username" placeholder="Enter new username" />
					</form>
				</CardContent>
				<CardFooter className="justify-end">
					<Button
						type="submit"
						form="change-username"
						size="sm"
						disabled={saving}
					>
						<FloppyDiskIcon />
						{saving ? "Saving..." : "Save"}
					</Button>
				</CardFooter>
			</Card>

			{/* Session */}
			<Card size="sm">
				<CardHeader className="border-b">
					<CardTitle>Session</CardTitle>
				</CardHeader>
				<CardContent className="flex flex-col gap-3">
					<div className="flex items-center justify-between gap-4">
						<div className="min-w-0">
							<p className="text-sm font-medium">Refresh Token</p>
							<p className="text-xs text-muted-foreground">
								Invalidate the current session and generate a new token
							</p>
						</div>
						<Button
							variant="outline"
							size="sm"
							onClick={handleRefreshToken}
							disabled={refreshing}
							className="shrink-0"
						>
							<ArrowClockwiseIcon />
							{refreshing ? "Refreshing..." : "Refresh"}
						</Button>
					</div>
					<div className="flex items-center justify-between gap-4">
						<div className="min-w-0">
							<p className="text-sm font-medium">Logout</p>
							<p className="text-xs text-muted-foreground">
								Sign out of your account
							</p>
						</div>
						<Button
							variant="destructive"
							size="sm"
							className="shrink-0"
							onClick={async () => {
								try {
									await unsubscribePush().catch(() => {});
									await fetch("/api/users/me/logout", {
										method: "POST",
										headers: {
											Authorization: `Bearer ${localStorage.getItem("token")}`,
										},
									});
								} finally {
									localStorage.removeItem("token");
									window.location.reload();
								}
							}}
						>
							<SignOutIcon />
							Logout
						</Button>
					</div>
				</CardContent>
			</Card>
		</div>
	);
}

type EmailPreference = "receive_emails" | "receive_weekly_report";

const EMAIL_PREFERENCES: {
	key: EmailPreference;
	label: string;
	description: string;
	enabledToast: string;
	disabledToast: string;
}[] = [
	{
		key: "receive_emails",
		label: "Alerts",
		description:
			"Get an email when a backup fails, and reminders while a job goes 5+ days without a successful backup.",
		enabledToast: "Email alerts enabled",
		disabledToast: "Email alerts disabled",
	},
	{
		key: "receive_weekly_report",
		label: "Weekly report",
		description:
			"A summary every Monday: backups run, success rate, daily activity, agent uptime, job health and storage.",
		enabledToast: "Weekly report enabled",
		disabledToast: "Weekly report disabled",
	},
];

type NotificationStatus = {
	enabled: boolean;
	missing: string[];
	receive_push_alerts: boolean;
	push: { enabled: boolean; missing: string[]; public_key: string | null };
} & Record<EmailPreference, boolean>;

function DesktopNotificationsCard({
	status,
	userId,
	onStatusChange,
}: {
	status: NotificationStatus | null;
	userId: string;
	onStatusChange: (status: NotificationStatus) => void;
}) {
	const [pushState, setPushState] = useState<PushState | null>(null);
	const [busy, setBusy] = useState<"browser" | "alerts" | "test" | null>(null);

	useEffect(() => {
		getPushState()
			.then(setPushState)
			.catch(() => setPushState("unsupported"));
	}, []);

	const serverReady = status?.push.enabled && status.push.public_key;

	async function handleBrowserToggle(value: boolean) {
		if (!status?.push.public_key) return;
		setBusy("browser");
		try {
			if (value) {
				await subscribePush(status.push.public_key);
				toast.success("Desktop notifications enabled on this browser");
			} else {
				await unsubscribePush();
				toast.success("Desktop notifications disabled on this browser");
			}
		} catch (err) {
			toast.error("Failed to update desktop notifications", {
				description: err instanceof Error ? err.message : String(err),
			});
		} finally {
			setPushState(await getPushState().catch(() => null));
			setBusy(null);
		}
	}

	async function handleAlertsToggle(value: boolean) {
		if (!status) return;
		setBusy("alerts");
		try {
			const res = await fetch(`/api/users/${userId}`, {
				method: "PATCH",
				headers: {
					"Content-Type": "application/json",
					Authorization: `Bearer ${localStorage.getItem("token")}`,
				},
				body: JSON.stringify({ receive_push_alerts: value }),
			});
			if (!res.ok) {
				const err = await res.json();
				toast.error("Failed to update notification preferences", {
					description: err.error,
				});
			} else {
				onStatusChange({ ...status, receive_push_alerts: value });
				toast.success(
					value ? "Notification alerts enabled" : "Notification alerts disabled",
				);
			}
		} catch (err) {
			toast.error("Failed to update notification preferences", {
				description: err instanceof Error ? err.message : String(err),
			});
		} finally {
			setBusy(null);
		}
	}

	async function handleTest() {
		setBusy("test");
		try {
			const res = await fetch("/api/notifications/push/test", {
				method: "POST",
				headers: { Authorization: `Bearer ${localStorage.getItem("token")}` },
			});
			const body = await res.json();
			if (!res.ok) {
				toast.error("Failed to send test notification", {
					description: body.error,
				});
			}
			// On success the server's socket message shows the toast; switch to
			// another tab to see the desktop notification instead.
		} catch (err) {
			toast.error("Failed to send test notification", {
				description: err instanceof Error ? err.message : String(err),
			});
		} finally {
			setBusy(null);
		}
	}

	return (
		<Card size="sm">
			<CardHeader className="border-b">
				<CardTitle>Desktop notifications</CardTitle>
			</CardHeader>
			<CardContent className="flex flex-col gap-3">
				<div className="flex items-start gap-2">
					<Checkbox
						id="settings_push_browser"
						checked={pushState === "subscribed"}
						onCheckedChange={(v) => handleBrowserToggle(v === true)}
						disabled={
							!serverReady ||
							pushState === null ||
							pushState === "unsupported" ||
							pushState === "denied" ||
							busy !== null
						}
						className="mb-0 mt-0.5"
					/>
					<div className="min-w-0">
						<Label htmlFor="settings_push_browser" className="cursor-pointer">
							Enable on this browser
						</Label>
						<p className="text-xs text-muted-foreground mt-0.5">
							Show a system notification when something happens while Backupr
							isn't on screen. Backups you start manually always notify you when
							they finish.
						</p>
					</div>
				</div>
				<div className="flex items-start gap-2">
					<Checkbox
						id="settings_receive_push_alerts"
						checked={status?.receive_push_alerts ?? false}
						onCheckedChange={(v) => handleAlertsToggle(v === true)}
						disabled={!status || busy !== null}
						className="mb-0 mt-0.5"
					/>
					<div className="min-w-0">
						<Label
							htmlFor="settings_receive_push_alerts"
							className="cursor-pointer"
						>
							Alerts
						</Label>
						<p className="text-xs text-muted-foreground mt-0.5">
							Also notify me when any backup fails, and while a job goes 5+
							days without a successful backup.
						</p>
					</div>
				</div>
				{status && !status.push.enabled && (
					<p className="text-xs text-muted-foreground">
						Push isn't configured on the server:{" "}
						<code>{status.push.missing?.join(", ")}</code> not set in the
						server's environment. You'll still see in-app toasts.
					</p>
				)}
				{pushState === "unsupported" && (
					<p className="text-xs text-muted-foreground">
						This browser doesn't support push notifications.
					</p>
				)}
				{pushState === "denied" && (
					<p className="text-xs text-muted-foreground">
						Notifications are blocked for this site. Allow them in your
						browser's site settings, then reopen this dialog.
					</p>
				)}
			</CardContent>
			<CardFooter className="justify-end">
				<Button
					variant="outline"
					size="sm"
					onClick={handleTest}
					disabled={pushState !== "subscribed" || busy !== null}
				>
					<BellRingingIcon />
					{busy === "test" ? "Sending..." : "Send test notification"}
				</Button>
			</CardFooter>
		</Card>
	);
}

function PreferencesPanel() {
	const [status, setStatus] = useState<NotificationStatus | null>(null);
	const [userId, setUserId] = useState("");
	const [saving, setSaving] = useState<EmailPreference | null>(null);
	const [sending, setSending] = useState<"test" | "weekly-report" | null>(null);

	useEffect(() => {
		const token = localStorage.getItem("token");
		if (token) {
			const decoded: any = jwtDecode(token);
			setUserId(decoded.user?.id ?? "");
		}
		fetch("/api/notifications/status", {
			headers: { Authorization: `Bearer ${token}` },
		})
			.then((res) => (res.ok ? res.json() : null))
			.then(setStatus)
			.catch(() => setStatus(null));
	}, []);

	async function handleToggle(
		pref: (typeof EMAIL_PREFERENCES)[number],
		value: boolean,
	) {
		if (!status) return;
		setSaving(pref.key);
		try {
			const res = await fetch(`/api/users/${userId}`, {
				method: "PATCH",
				headers: {
					"Content-Type": "application/json",
					Authorization: `Bearer ${localStorage.getItem("token")}`,
				},
				body: JSON.stringify({ [pref.key]: value }),
			});
			if (!res.ok) {
				const err = await res.json();
				toast.error("Failed to update email preferences", {
					description: err.error,
				});
			} else {
				setStatus({ ...status, [pref.key]: value });
				toast.success(value ? pref.enabledToast : pref.disabledToast);
			}
		} catch (err) {
			toast.error("Failed to update email preferences", {
				description: err instanceof Error ? err.message : String(err),
			});
		} finally {
			setSaving(null);
		}
	}

	async function handleSend(kind: "test" | "weekly-report") {
		const label = kind === "test" ? "test email" : "weekly report";
		setSending(kind);
		try {
			const res = await fetch(`/api/notifications/${kind}`, {
				method: "POST",
				headers: { Authorization: `Bearer ${localStorage.getItem("token")}` },
			});
			const body = await res.json();
			if (!res.ok) {
				toast.error(`Failed to send ${label}`, { description: body.error });
			} else {
				toast.success(
					kind === "test" ? "Test email sent" : "Weekly report sent",
					{ description: body.message },
				);
			}
		} catch (err) {
			toast.error(`Failed to send ${label}`, {
				description: err instanceof Error ? err.message : String(err),
			});
		} finally {
			setSending(null);
		}
	}

	return (
		<div className="flex flex-col gap-3">
			<Card size="sm">
				<CardHeader className="border-b">
					<CardTitle>Email</CardTitle>
				</CardHeader>
				<CardContent className="flex flex-col gap-3">
					{EMAIL_PREFERENCES.map((pref) => (
						<div key={pref.key} className="flex items-start gap-2">
							<Checkbox
								id={`settings_${pref.key}`}
								checked={status?.[pref.key] ?? false}
								onCheckedChange={(v) => handleToggle(pref, v === true)}
								disabled={!status || saving !== null}
								className="mb-0 mt-0.5"
							/>
							<div className="min-w-0">
								<Label
									htmlFor={`settings_${pref.key}`}
									className="cursor-pointer"
								>
									{pref.label}
								</Label>
								<p className="text-xs text-muted-foreground mt-0.5">
									{pref.description}
								</p>
							</div>
						</div>
					))}
					{status && !status.enabled && (
						<p className="text-xs text-muted-foreground">
							Email isn't configured on the server:{" "}
							<code>{status.missing?.join(", ")}</code> not set in the server's
							environment. No emails will be sent until they are.
						</p>
					)}
				</CardContent>
				<CardFooter className="justify-end gap-2 flex-wrap">
					<Button
						variant="outline"
						size="sm"
						onClick={() => handleSend("weekly-report")}
						disabled={!status?.enabled || sending !== null}
					>
						<ChartBarIcon />
						{sending === "weekly-report" ? "Sending..." : "Send report now"}
					</Button>
					<Button
						variant="outline"
						size="sm"
						onClick={() => handleSend("test")}
						disabled={!status || sending !== null}
					>
						<EnvelopeSimpleIcon />
						{sending === "test" ? "Sending..." : "Send test email"}
					</Button>
				</CardFooter>
			</Card>
			<DesktopNotificationsCard
				status={status}
				userId={userId}
				onStatusChange={setStatus}
			/>
		</div>
	);
}

interface Session {
	id: string;
	info: { browser?: string; os?: string; ip?: string; user_agent?: string };
	created_at: string;
	expires_at: string;
	is_current: boolean;
}

function SecurityPanel() {
	const [sessions, setSessions] = useState<Session[]>([]);
	const [loading, setLoading] = useState(true);
	const [revoking, setRevoking] = useState<string | null>(null);

	async function fetchSessions() {
		setLoading(true);
		try {
			const res = await fetch("/api/users/me/sessions", {
				headers: { Authorization: `Bearer ${localStorage.getItem("token")}` },
			});
			if (res.ok) setSessions(await res.json());
		} finally {
			setLoading(false);
		}
	}

	async function revokeSession(id: string) {
		setRevoking(id);
		try {
			const res = await fetch(`/api/users/me/sessions/${id}`, {
				method: "DELETE",
				headers: { Authorization: `Bearer ${localStorage.getItem("token")}` },
			});
			if (res.ok) {
				setSessions((prev) => prev.filter((s) => s.id !== id));
				toast.success("Session revoked");
			} else {
				const err = await res.json();
				toast.error("Failed to revoke session", { description: err.error });
			}
		} catch (err) {
			toast.error("Failed to revoke session", {
				description: err instanceof Error ? err.message : String(err),
			});
		} finally {
			setRevoking(null);
		}
	}

	useEffect(() => {
		fetchSessions();
	}, []);

	if (loading) {
		return (
			<div className="text-sm text-muted-foreground">Loading sessions…</div>
		);
	}

	return (
		<div className="flex flex-col gap-3">
			<div>
				<p className="mb-2">Sessions</p>
				<div className="min-h-10 flex items-center justify-center gap-2 flex-col">
					{sessions.map((session) => (
						<Card key={session.id} size="sm" className="w-full">
							<CardContent className="flex items-center justify-between gap-4 w-full">
								<div className="flex gap-4 items-center">
									<div className="dynround bg-accent/50 p-2">
										{session.info.os == "Linux" ? (
											<LinuxLogoIcon size={25} />
										) : session.info.os == "Windows" ? (
											<WindowsLogoIcon size={25} />
										) : session.info.os == "macOS" ? (
											<AppleLogoIcon size={25} />
										) : session.info.os == "iOS" ||
											session.info.os == "Android" ? (
											<DeviceMobileIcon size={25} />
										) : (
											<HardDrivesIcon size={25} />
										)}
									</div>
									<div className="flex flex-col gap-1 min-w-0">
										<div className="flex items-center gap-2">
											<span className="text-sm font-medium">
												{session.info.browser ?? "Unknown browser"} on{" "}
												{session.info.os ?? "Unknown OS"}
											</span>
											{session.is_current && (
												<span className="dynround text-xs bg-primary/10 text-primary px-1.5 py-0.5 rounded-md font-medium shrink-0">
													Current
												</span>
											)}
										</div>
										<span className="text-xs text-muted-foreground">
											{session.info.ip ?? "Unknown IP"} · Signed in{" "}
											{new Date(session.created_at).toLocaleDateString(
												undefined,
												{
													month: "short",
													day: "numeric",
													year: "numeric",
												},
											)}
										</span>
									</div>
								</div>
								<Button
									variant="destructive"
									size="sm"
									className="shrink-0"
									disabled={session.is_current || revoking === session.id}
									onClick={() => revokeSession(session.id)}
								>
									<XSquareIcon />
									{revoking === session.id ? "Revoking…" : "Revoke"}
								</Button>
							</CardContent>
						</Card>
					))}
					{sessions.length === 0 && (
						<div className="text-sm text-muted-foreground">
							No active sessions.
						</div>
					)}
				</div>
			</div>
		</div>
	);
}

type ApiToken = {
	id: string;
	name: string;
	prefix: string;
	created_at: string;
	last_used_at: string | null;
	revoked_at: string | null;
	created_by: { name: string | null; username: string };
};

function formatDate(value: string): string {
	return new Date(value).toLocaleString(undefined, {
		month: "short",
		day: "numeric",
		year: "numeric",
		hour: "2-digit",
		minute: "2-digit",
	});
}

// Tokens for other servers (e.g. herdr) to use /api/integration/v1.
function ApiTokensPanel() {
	const [tokens, setTokens] = useState<ApiToken[]>([]);
	const [loading, setLoading] = useState(true);
	const [name, setName] = useState("");
	const [creating, setCreating] = useState(false);
	const [created, setCreated] = useState<{ name: string; token: string } | null>(
		null,
	);
	const [confirming, setConfirming] = useState<string | null>(null);

	const headers = () => ({
		Authorization: `Bearer ${localStorage.getItem("token")}`,
		"Content-Type": "application/json",
	});

	async function fetchTokens() {
		try {
			const res = await fetch("/api/api-tokens", { headers: headers() });
			if (res.ok) setTokens((await res.json()).data);
		} finally {
			setLoading(false);
		}
	}

	async function createToken(e: React.FormEvent<HTMLFormElement>) {
		e.preventDefault();
		setCreating(true);
		try {
			const res = await fetch("/api/api-tokens", {
				method: "POST",
				headers: headers(),
				body: JSON.stringify({ name }),
			});
			const body = await res.json();
			if (!res.ok) {
				toast.error("Failed to create token", { description: body.error });
				return;
			}
			setCreated({ name: body.name, token: body.token });
			setName("");
			fetchTokens();
		} finally {
			setCreating(false);
		}
	}

	async function revokeToken(id: string) {
		setConfirming(null);
		const res = await fetch(`/api/api-tokens/${id}/revoke`, {
			method: "POST",
			headers: headers(),
		});
		if (res.ok) {
			toast.success("Token revoked");
			fetchTokens();
		} else {
			const err = await res.json();
			toast.error("Failed to revoke token", { description: err.error });
		}
	}

	useEffect(() => {
		fetchTokens();
	}, []);

	return (
		<div className="flex flex-col gap-4">
			<div>
				<p className="mb-1">API tokens</p>
				<p className="text-xs text-muted-foreground">
					Let other servers read agents, jobs and backups, and start backups,
					through /api/integration/v1. Send the token as a Bearer token.
				</p>
			</div>

			<form onSubmit={createToken} className="flex gap-2 items-end">
				<div className="flex flex-col gap-1.5 flex-1">
					<Label htmlFor="api-token-name">Name</Label>
					<Input
						id="api-token-name"
						placeholder="e.g. herdr"
						value={name}
						onChange={(e) => setName(e.target.value)}
					/>
				</div>
				<Button type="submit" disabled={creating || !name.trim()}>
					<KeyIcon />
					{creating ? "Creating…" : "Create token"}
				</Button>
			</form>

			{created && (
				<Card size="sm" className="w-full">
					<CardContent className="flex flex-col gap-2">
						<span className="text-sm font-medium">
							Token for {created.name}
						</span>
						<span className="text-xs text-muted-foreground">
							Copy it now. It is not shown again.
						</span>
						<div className="flex gap-2 items-center">
							<code className="text-xs bg-muted px-2 py-1.5 flex-1 break-all">
								{created.token}
							</code>
							<Button
								type="button"
								variant="outline"
								size="sm"
								onClick={() => {
									navigator.clipboard.writeText(created.token);
									toast.success("Copied to clipboard");
								}}
							>
								<ClipboardIcon />
								Copy
							</Button>
						</div>
						<Button
							type="button"
							variant="ghost"
							size="sm"
							className="self-end"
							onClick={() => setCreated(null)}
						>
							Done
						</Button>
					</CardContent>
				</Card>
			)}

			{loading ? (
				<div className="text-sm text-muted-foreground">Loading tokens…</div>
			) : tokens.length === 0 ? (
				<div className="text-sm text-muted-foreground">No API tokens.</div>
			) : (
				<div className="flex flex-col gap-2">
					{tokens.map((t) => (
						<Card key={t.id} size="sm" className="w-full">
							<CardContent className="flex items-center justify-between gap-4 w-full">
								<div className="flex flex-col gap-1 min-w-0">
									<div className="flex items-center gap-2">
										<span className="text-sm font-medium">{t.name}</span>
										<code className="text-xs text-muted-foreground">
											{t.prefix}…
										</code>
										{t.revoked_at && (
											<span className="text-xs text-destructive">Revoked</span>
										)}
									</div>
									<span className="text-xs text-muted-foreground">
										Created {formatDate(t.created_at)} by{" "}
										{t.created_by.name ?? t.created_by.username} ·{" "}
										{t.last_used_at
											? `Last used ${formatDate(t.last_used_at)}`
											: "Never used"}
									</span>
								</div>
								{!t.revoked_at &&
									(confirming === t.id ? (
										<div className="flex gap-2 shrink-0">
											<Button
												variant="ghost"
												size="sm"
												onClick={() => setConfirming(null)}
											>
												Cancel
											</Button>
											<Button
												variant="destructive"
												size="sm"
												onClick={() => revokeToken(t.id)}
											>
												<XSquareIcon />
												Confirm revoke
											</Button>
										</div>
									) : (
										<Button
											variant="destructive"
											size="sm"
											className="shrink-0"
											onClick={() => setConfirming(t.id)}
										>
											<XSquareIcon />
											Revoke
										</Button>
									))}
							</CardContent>
						</Card>
					))}
				</div>
			)}
		</div>
	);
}

const panels: Record<TabId, React.FC> = {
	account: AccountPanel,
	preferences: PreferencesPanel,
	security: SecurityPanel,
	"api-tokens": ApiTokensPanel,
};

export default function SettingsDialog({
	open,
	onClose,
}: {
	open: boolean;
	onClose: () => void;
}): React.JSX.Element {
	const [activeTab, setActiveTab] = useState<TabId>("account");
	const Panel = panels[activeTab];

	return (
		<Dialog open={open} onOpenChange={onClose}>
			<DialogContent
				className="sm:max-w-4xl sm:min-h-140 overflow-hidden p-0 gap-0"
				showCloseButton={false}
			>
				<div className="flex h-full min-h-72">
					{/* Sidebar */}
					<div className="flex flex-col gap-1 w-44 shrink-0 bg-muted/50 border-r p-3">
						<DialogTitle className="pb-2">Settings</DialogTitle>
						{tabs.map(({ id, label, icon: Icon }) => (
							<Button
								key={id}
								type="button"
								onClick={() => setActiveTab(id)}
								className={cn(
									"text-left justify-start w-full",
									activeTab !== id && "text-muted-foreground",
								)}
								variant={activeTab === id ? "outline" : "ghost"}
							>
								<Icon className="size-4 shrink-0" />
								{label}
							</Button>
						))}
					</div>

					{/* Content */}
					<div className="flex-1 p-4 overflow-y-auto">
						<Panel />
					</div>
				</div>
			</DialogContent>
		</Dialog>
	);
}
