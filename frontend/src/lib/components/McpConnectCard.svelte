<script lang="ts">
	import { onMount } from 'svelte';
	import { Check, Copy, Cpu, ShieldCheck } from '@lucide/svelte';
	import { Badge, Button, Card } from '$lib/components/ui';

	interface Props {
		mode?: 'integration' | 'org';
		token?: string | null;
	}

	type ClientId =
		| 'claude-code'
		| 'claude-desktop'
		| 'antigravity'
		| 'hermes'
		| 'openbot'
		| 'opencode'
		| 'cursor'
		| 'vscode'
		| 'windsurf'
		| 'codex'
		| 'gemini-cli'
		| 'cline'
		| 'sse'
		| 'nomi';

	interface ClientDef {
		id: ClientId;
		label: string;
		configPath: string;
		format: string;
		tip: string;
	}

	let { mode = 'org', token = null }: Props = $props();

	let origin = $state('https://your-shipyard-host');
	onMount(() => {
		if (typeof window !== 'undefined' && window.location?.origin) {
			origin = window.location.origin;
		}
	});

	let client = $state<ClientId>('claude-code');
	let copied = $state<'url' | 'sse' | 'snippet' | null>(null);

	let mcpUrl = $derived(`${origin}/mcp`);
	let sseUrl = $derived(`${origin}/mcp/sse`);
	let tokenPlaceholder = $derived(
		token?.trim()
			? token.trim()
			: mode === 'integration'
				? '<YOUR_SHIP_INT_KEY>'
				: '<YOUR_SHIP_API_KEY>'
	);

	const clients: ClientDef[] = [
		{
			id: 'claude-code',
			label: 'Claude Code',
			configPath: 'Terminal CLI',
			format: 'CLI',
			tip: 'Run this once in your terminal (add `-s user` to enable across all repos).'
		},
		{
			id: 'claude-desktop',
			label: 'Claude Desktop',
			configPath: 'claude_desktop_config.json',
			format: 'JSON',
			tip: 'Paste into Claude Desktop Settings -> Developer -> Edit Config, then restart Claude.'
		},
		{
			id: 'antigravity',
			label: 'Antigravity',
			configPath: '~/.gemini/antigravity/mcp_config.json',
			format: 'JSON',
			tip: 'Add under `mcpServers` in Antigravity MCP config (`serverUrl` + Bearer header).'
		},
		{
			id: 'hermes',
			label: 'Hermes',
			configPath: '~/.hermes/config.yaml',
			format: 'YAML',
			tip: 'Reload mid-session with `/reload-mcp` or verify via `hermes mcp test shipyard`.'
		},
		{
			id: 'openbot',
			label: 'OpenBot / OpenClaw',
			configPath: '~/.openclaw/openclaw.json',
			format: 'JSON',
			tip: 'Add to `mcp.servers` or run `openclaw mcp set shipyard \'{"transport":"streamable-http",...}\'`.'
		},
		{
			id: 'opencode',
			label: 'OpenCode',
			configPath: 'opencode.json',
			format: 'JSON',
			tip: 'Save to project `opencode.json` or `~/.config/opencode/opencode.json`.'
		},
		{
			id: 'cursor',
			label: 'Cursor',
			configPath: '.cursor/mcp.json',
			format: 'JSON',
			tip: 'Save to project `.cursor/mcp.json` or `~/.cursor/mcp.json`.'
		},
		{
			id: 'vscode',
			label: 'VS Code',
			configPath: '.vscode/mcp.json',
			format: 'JSON',
			tip: 'Works natively with GitHub Copilot Chat agent mode in VS Code.'
		},
		{
			id: 'windsurf',
			label: 'Windsurf',
			configPath: '~/.codeium/windsurf/mcp_config.json',
			format: 'JSON',
			tip: 'Paste into Windsurf MCP Marketplace -> Manage -> View raw config.'
		},
		{
			id: 'codex',
			label: 'Codex CLI',
			configPath: '~/.codex/config.toml',
			format: 'TOML',
			tip: 'Append to `~/.codex/config.toml` for OpenAI Codex CLI.'
		},
		{
			id: 'gemini-cli',
			label: 'Gemini CLI',
			configPath: '~/.gemini/settings.json',
			format: 'JSON',
			tip: 'Add under `mcpServers` in `~/.gemini/settings.json` using `httpUrl`.'
		},
		{
			id: 'cline',
			label: 'Cline / Roo',
			configPath: 'cline_mcp_settings.json',
			format: 'JSON',
			tip: 'Open Cline / Roo Code -> MCP Servers -> Configure MCP Servers.'
		},
		{
			id: 'sse',
			label: 'Legacy SSE',
			configPath: 'HTTP+SSE (2024-11-05)',
			format: 'SSE',
			tip: 'For older SSE-only agents (n8n, LangChain, CrewAI, AutoGen). Headerless clients can use `?api_key=...`.'
		},
		{
			id: 'nomi',
			label: 'Nomi',
			configPath: 'Streamable HTTP + Events',
			format: 'JSON',
			tip: 'Recommended integration setup for Nomi with live `shipyard-watcher` event streaming.'
		}
	];

	let activeClient = $derived(clients.find((c) => c.id === client) ?? clients[0]);

	let snippet = $derived.by(() => {
		const auth = `Bearer ${tokenPlaceholder}`;

		switch (client) {
			case 'claude-code':
				return `claude mcp add --transport http shipyard ${mcpUrl} \\\n  --header "Authorization: ${auth}"`;

			case 'claude-desktop':
				return JSON.stringify(
					{
						mcpServers: {
							shipyard: {
								command: 'npx',
								args: ['-y', 'mcp-remote', mcpUrl, '--header', `Authorization:${auth}`]
							}
						}
					},
					null,
					2
				);

			case 'antigravity':
			case 'windsurf':
				return JSON.stringify(
					{
						mcpServers: {
							shipyard: {
								serverUrl: mcpUrl,
								headers: {
									Authorization: auth
								}
							}
						}
					},
					null,
					2
				);

			case 'hermes':
				return [
					'mcp_servers:',
					'  shipyard:',
					`    url: "${mcpUrl}"`,
					'    headers:',
					`      Authorization: "${auth}"`
				].join('\n');

			case 'openbot':
				return JSON.stringify(
					{
						mcp: {
							servers: {
								shipyard: {
									transport: 'streamable-http',
									url: mcpUrl,
									headers: {
										Authorization: auth
									}
								}
							}
						}
					},
					null,
					2
				);

			case 'opencode':
				return JSON.stringify(
					{
						mcp: {
							shipyard: {
								type: 'remote',
								url: mcpUrl,
								enabled: true,
								headers: {
									Authorization: auth
								}
							}
						}
					},
					null,
					2
				);

			case 'cursor':
				return JSON.stringify(
					{
						mcpServers: {
							shipyard: {
								url: mcpUrl,
								headers: {
									Authorization: auth
								}
							}
						}
					},
					null,
					2
				);

			case 'vscode':
				return JSON.stringify(
					{
						servers: {
							shipyard: {
								type: 'http',
								url: mcpUrl,
								headers: {
									Authorization: auth
								}
							}
						}
					},
					null,
					2
				);

			case 'codex':
				return [
					'[mcp_servers.shipyard]',
					`url = "${mcpUrl}"`,
					'',
					'[mcp_servers.shipyard.http_headers]',
					`Authorization = "${auth}"`
				].join('\n');

			case 'gemini-cli':
				return JSON.stringify(
					{
						mcpServers: {
							shipyard: {
								httpUrl: mcpUrl,
								headers: {
									Authorization: auth
								}
							}
						}
					},
					null,
					2
				);

			case 'cline':
				return JSON.stringify(
					{
						mcpServers: {
							shipyard: {
								type: 'streamableHttp',
								url: mcpUrl,
								headers: {
									Authorization: auth
								}
							}
						}
					},
					null,
					2
				);

			case 'sse':
				return JSON.stringify(
					{
						mcpServers: {
							shipyard: {
								transport: 'sse',
								url: sseUrl,
								headers: {
									Authorization: auth
								},
								headerlessUrlFallback: `${sseUrl}?api_key=${tokenPlaceholder}`
							}
						}
					},
					null,
					2
				);

			case 'nomi':
				return JSON.stringify(
					{
						transport: 'streamable-http',
						protocolVersion: '2025-03-26',
						url: mcpUrl,
						sseUrl,
						eventsStream: `${mcpUrl}?pattern=deployment.*,publish.*,container.*,resource.*`,
						headers: {
							Authorization: auth
						},
						recommendedScopes: mode === 'integration' ? ['manage'] : ['read', 'deploy', 'write']
					},
					null,
					2
				);
		}
	});

	async function copyText(text: string, kind: 'url' | 'sse' | 'snippet') {
		let ok = false;
		if (typeof navigator !== 'undefined' && navigator.clipboard?.writeText) {
			try {
				await navigator.clipboard.writeText(text);
				ok = true;
			} catch {
				ok = false;
			}
		}
		if (!ok && typeof document !== 'undefined') {
			try {
				const ta = document.createElement('textarea');
				ta.value = text;
				ta.setAttribute('readonly', '');
				ta.style.position = 'fixed';
				ta.style.opacity = '0';
				document.body.appendChild(ta);
				ta.select();
				ok = document.execCommand('copy');
				document.body.removeChild(ta);
			} catch {
				ok = false;
			}
		}
		if (ok) {
			copied = kind;
			setTimeout(() => {
				if (copied === kind) copied = null;
			}, 1800);
		}
	}
</script>

<Card variant="filled" padding="18px">
	<div class="mcp-card">
		<div class="mcp-head">
			<div class="mcp-title-group">
				<div class="mcp-icon">
					<Cpu size={18} />
				</div>
				<div>
					<div class="mcp-title-row">
						<h3>Model Context Protocol (MCP)</h3>
						<Badge tone="blue">Streamable HTTP + Legacy SSE</Badge>
					</div>
					<p class="mcp-sub">
						Connect Claude, Antigravity, Hermes, OpenBot/OpenClaw, Cursor, VS Code, Codex, Gemini CLI, OpenCode, or Nomi to Shipyard tools, logs, and watcher events.
					</p>
				</div>
			</div>
			<div class="mcp-endpoints">
				<div class="mcp-url-pill">
					<span class="mcp-ep-tag">HTTP</span>
					<code>{mcpUrl}</code>
					<Button
						variant="ghost"
						size="sm"
						onclick={() => copyText(mcpUrl, 'url')}
						aria-label="Copy Streamable HTTP MCP URL"
					>
						{#if copied === 'url'}<Check size={13} /> Copied{:else}<Copy size={13} /> Copy{/if}
					</Button>
				</div>
				<div class="mcp-url-pill">
					<span class="mcp-ep-tag">SSE</span>
					<code>{sseUrl}</code>
					<Button
						variant="ghost"
						size="sm"
						onclick={() => copyText(sseUrl, 'sse')}
						aria-label="Copy Legacy SSE MCP URL"
					>
						{#if copied === 'sse'}<Check size={13} /> Copied{:else}<Copy size={13} /> Copy{/if}
					</Button>
				</div>
			</div>
		</div>

		<div class="mcp-client-bar">
			<div class="mcp-client-pills" role="group" aria-label="MCP client presets">
				{#each clients as item (item.id)}
					<button
						type="button"
						class="mcp-pill"
						class:active={client === item.id}
						aria-pressed={client === item.id}
						onclick={() => (client = item.id)}
					>
						{item.label}
					</button>
				{/each}
			</div>
		</div>

		<div class="mcp-snippet-bar">
			<div class="mcp-snippet-meta">
				<Badge tone="neutral">{activeClient.format}</Badge>
				<code>{activeClient.configPath}</code>
			</div>
			<Button variant="secondary" size="sm" onclick={() => copyText(snippet, 'snippet')}>
				{#if copied === 'snippet'}<Check size={13} /> Copied config{:else}<Copy size={13} /> Copy config{/if}
			</Button>
		</div>

		<pre class="mcp-code"><code>{snippet}</code></pre>

		<div class="mcp-foot-col">
			<div class="mcp-tip">{activeClient.tip}</div>
			<div class="mcp-foot">
				<ShieldCheck size={14} />
				<span>
					Secret values are never exposed over MCP — agents operate on secret refs and env var names only.
				</span>
			</div>
		</div>
	</div>
</Card>

<style>
	.mcp-card {
		display: flex;
		flex-direction: column;
		gap: 14px;
	}
	.mcp-head {
		display: flex;
		align-items: flex-start;
		justify-content: space-between;
		gap: 14px;
		flex-wrap: wrap;
	}
	.mcp-title-group {
		display: flex;
		align-items: flex-start;
		gap: 12px;
		min-width: 240px;
		flex: 1;
	}
	.mcp-icon {
		width: 36px;
		height: 36px;
		border-radius: var(--radius-md);
		background: var(--md-sys-color-primary-container);
		color: var(--md-sys-color-on-primary-container);
		display: inline-flex;
		align-items: center;
		justify-content: center;
		flex-shrink: 0;
	}
	.mcp-title-row {
		display: flex;
		align-items: center;
		gap: 8px;
		flex-wrap: wrap;
	}
	.mcp-title-row h3 {
		margin: 0;
		font-size: 14.5px;
		font-weight: 650;
		color: var(--text-primary);
	}
	.mcp-sub {
		margin: 4px 0 0;
		font-size: 12.5px;
		color: var(--text-muted);
		line-height: 1.45;
	}
	.mcp-endpoints {
		display: flex;
		flex-direction: column;
		gap: 6px;
		max-width: 100%;
	}
	.mcp-url-pill {
		display: inline-flex;
		align-items: center;
		gap: 6px;
		padding: 3px 6px 3px 9px;
		border-radius: var(--radius-md);
		background: var(--bg-surface);
		border: 1px solid var(--border);
		max-width: 100%;
	}
	.mcp-ep-tag {
		font-size: 10.5px;
		font-weight: 700;
		letter-spacing: 0.04em;
		color: var(--text-muted);
		flex-shrink: 0;
	}
	.mcp-url-pill code {
		font-family: var(--font-mono);
		font-size: 12px;
		color: var(--text-primary);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.mcp-client-bar {
		display: flex;
		align-items: center;
		gap: 10px;
	}
	.mcp-client-pills {
		display: flex;
		flex-wrap: wrap;
		gap: 6px;
	}
	.mcp-pill {
		appearance: none;
		border: 1px solid var(--border);
		background: var(--bg-surface);
		color: var(--text-muted);
		font-size: 12px;
		font-weight: 550;
		padding: 5px 11px;
		border-radius: 999px;
		cursor: pointer;
		transition: background-color 120ms ease, color 120ms ease, border-color 120ms ease;
	}
	.mcp-pill:hover {
		color: var(--text-primary);
		border-color: var(--text-muted);
	}
	.mcp-pill.active {
		background: var(--md-sys-color-primary-container);
		color: var(--md-sys-color-on-primary-container);
		border-color: transparent;
		font-weight: 650;
	}
	.mcp-snippet-bar {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 10px;
		flex-wrap: wrap;
	}
	.mcp-snippet-meta {
		display: inline-flex;
		align-items: center;
		gap: 8px;
		min-width: 0;
		flex-wrap: wrap;
	}
	.mcp-snippet-meta code {
		font-family: var(--font-mono);
		font-size: 12px;
		color: var(--text-muted);
	}
	.mcp-code {
		margin: 0;
		padding: 12px 14px;
		border-radius: var(--radius-md);
		background: var(--bg-surface);
		border: 1px solid var(--border);
		font-family: var(--font-mono);
		font-size: 12px;
		line-height: 1.5;
		color: var(--text-primary);
		overflow-x: auto;
	}
	.mcp-foot-col {
		display: flex;
		flex-direction: column;
		gap: 6px;
	}
	.mcp-tip {
		font-size: 12px;
		color: var(--text-muted);
	}
	.mcp-foot {
		display: flex;
		align-items: center;
		gap: 7px;
		font-size: 12px;
		color: var(--text-muted);
	}
	@media (max-width: 639px) {
		.mcp-endpoints {
			width: 100%;
		}
		.mcp-url-pill {
			width: 100%;
			justify-content: space-between;
		}
		.mcp-code {
			max-width: 100%;
			padding: 10px 12px;
		}
	}
</style>
