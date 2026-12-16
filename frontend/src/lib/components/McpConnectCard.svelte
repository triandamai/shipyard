<script lang="ts">
	import { onMount } from 'svelte';
	import { Check, Copy, Cpu, ShieldCheck } from '@lucide/svelte';
	import { Badge, Button, Card, SegmentedButtons } from '$lib/components/ui';
	import type { SegmentedOption } from '$lib/components/ui';

	interface Props {
		mode?: 'integration' | 'org';
		token?: string | null;
	}

	let { mode = 'org', token = null }: Props = $props();

	let origin = $state('https://your-shipyard-host');
	onMount(() => {
		if (typeof window !== 'undefined' && window.location?.origin) {
			origin = window.location.origin;
		}
	});

	let client = $state<'claude' | 'cursor' | 'nomi'>('claude');
	let copied = $state<'url' | 'snippet' | null>(null);

	let mcpUrl = $derived(`${origin}/mcp`);
	let tokenPlaceholder = $derived(
		token?.trim()
			? token.trim()
			: mode === 'integration'
				? '<YOUR_SHIP_INT_KEY>'
				: '<YOUR_SHIP_API_KEY>'
	);

	const clientOptions: SegmentedOption[] = [
		{ id: 'claude', label: 'Claude Code' },
		{ id: 'cursor', label: 'Cursor / IDE' },
		{ id: 'nomi', label: 'Nomi' }
	];

	let snippet = $derived.by(() => {
		if (client === 'claude') {
			return `claude mcp add --transport http shipyard ${mcpUrl} \\\n  --header "Authorization: Bearer ${tokenPlaceholder}"`;
		}
		if (client === 'cursor') {
			return JSON.stringify(
				{
					mcpServers: {
						shipyard: {
							type: 'http',
							url: mcpUrl,
							headers: {
								Authorization: `Bearer ${tokenPlaceholder}`
							}
						}
					}
				},
				null,
				2
			);
		}
		return JSON.stringify(
			{
				transport: 'streamable-http',
				protocolVersion: '2025-03-26',
				url: mcpUrl,
				eventsStream: `${mcpUrl}?pattern=deployment.*,publish.*,container.*,resource.*`,
				headers: {
					Authorization: `Bearer ${tokenPlaceholder}`
				},
				recommendedScopes: mode === 'integration' ? ['manage'] : ['read', 'deploy', 'write']
			},
			null,
			2
		);
	});

	async function copyText(text: string, kind: 'url' | 'snippet') {
		try {
			await navigator.clipboard.writeText(text);
			copied = kind;
			setTimeout(() => {
				if (copied === kind) copied = null;
			}, 1800);
		} catch {
			// ignore clipboard errors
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
						<Badge tone="blue">Streamable HTTP · 2025-03-26</Badge>
					</div>
					<p class="mcp-sub">
						Connect coding agents (Claude Code, Cursor, Antigravity) or Nomi directly to Shipyard tools, multi-line logs, and live watcher events.
					</p>
				</div>
			</div>
			<div class="mcp-url-pill">
				<code>{mcpUrl}</code>
				<Button
					variant="ghost"
					size="sm"
					onclick={() => copyText(mcpUrl, 'url')}
					aria-label="Copy MCP endpoint URL"
				>
					{#if copied === 'url'}<Check size={13} /> Copied{:else}<Copy size={13} /> Copy URL{/if}
				</Button>
			</div>
		</div>

		<div class="mcp-controls">
			<SegmentedButtons
				options={clientOptions}
				value={client}
				size="sm"
				ariaLabel="MCP client format"
				onChange={(id) => (client = id as 'claude' | 'cursor' | 'nomi')}
			/>
			<Button variant="secondary" size="sm" onclick={() => copyText(snippet, 'snippet')}>
				{#if copied === 'snippet'}<Check size={13} /> Copied snippet{:else}<Copy size={13} /> Copy config{/if}
			</Button>
		</div>

		<pre class="mcp-code"><code>{snippet}</code></pre>

		<div class="mcp-foot">
			<ShieldCheck size={14} />
			<span>
				Secret values are never exposed over MCP — agents operate on secret refs and env var names only.
			</span>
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
		min-width: 0;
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
	.mcp-url-pill {
		display: inline-flex;
		align-items: center;
		gap: 6px;
		padding: 4px 6px 4px 10px;
		border-radius: var(--radius-md);
		background: var(--bg-surface);
		border: 1px solid var(--border);
		max-width: 100%;
	}
	.mcp-url-pill code {
		font-family: var(--font-mono);
		font-size: 12px;
		color: var(--text-primary);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.mcp-controls {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 10px;
		flex-wrap: wrap;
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
	.mcp-foot {
		display: flex;
		align-items: center;
		gap: 7px;
		font-size: 12px;
		color: var(--text-muted);
	}
	@media (max-width: 639px) {
		.mcp-url-pill {
			width: 100%;
			justify-content: space-between;
		}
		.mcp-controls {
			gap: 8px;
		}
		.mcp-code {
			max-width: 100%;
			padding: 10px 12px;
		}
	}
</style>
