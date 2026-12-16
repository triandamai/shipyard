<script lang="ts">
	import { page } from '$app/state';
	import { onDestroy } from 'svelte';
	import { RefreshCw, Radio } from '@lucide/svelte';
	import { PageHeader, Tabs, Button, Card, Badge } from '$lib/components/ui';

	let { children } = $props();

	const tabs = [
		{ id: '/admin/mqtt/clients',       label: 'Clients',       href: '/admin/mqtt/clients' },
		{ id: '/admin/mqtt/subscriptions', label: 'Subscriptions', href: '/admin/mqtt/subscriptions' },
		{ id: '/admin/mqtt/topics',        label: 'Topics',        href: '/admin/mqtt/topics' }
	];

	let activeTab = $derived(
		tabs.find((t) => page.url.pathname === t.href || page.url.pathname.startsWith(t.href + '/'))?.id ?? tabs[0].id
	);

	let logLines = $state<string[]>([]);
	let logConnected = $state(false);
	let logEs = $state<EventSource | null>(null);
	let logEl = $state<HTMLDivElement | null>(null);

	function openMqttLogs() {
		closeMqttLogs();
		logLines = [];
		logConnected = false;
		const es = new EventSource('/api/admin/mqtt/logs/stream');
		es.onopen = () => { logConnected = true; };
		es.onmessage = (e) => {
			logLines = [...logLines.slice(-499), e.data];
			requestAnimationFrame(() => { if (logEl) logEl.scrollTop = logEl.scrollHeight; });
		};
		es.onerror = () => { logConnected = false; };
		logEs = es;
	}

	function closeMqttLogs() {
		logEs?.close();
		logEs = null;
		logConnected = false;
	}

	function refreshChild() {
		window.location.reload();
	}

	onDestroy(closeMqttLogs);
</script>

<div class="p">
	<PageHeader
		title="MQTT Broker"
		subtitle="Platform-wide broker monitoring — connected clients, subscriptions, topics, and live logs."
	>
		{#snippet actions()}
			<Button variant="secondary" size="sm" onclick={refreshChild}>
				<RefreshCw size={13} />
				Refresh
			</Button>
		{/snippet}
	</PageHeader>

	<div class="toolbar">
		<Tabs {tabs} value={activeTab} variant="pill" ariaLabel="MQTT sections" />
	</div>

	{@render children()}

	<div class="log-section">
		<Card padding="none">
			<div class="log-hdr">
				<div class="log-title-wrap">
					<Radio size={15} class="log-icon" />
					<span class="log-title">Broker Logs</span>
					{#if logEs}
						<Badge tone={logConnected ? 'green' : 'yellow'}>
							{logConnected ? 'Live' : 'Connecting…'}
						</Badge>
					{/if}
				</div>
				<div class="log-actions">
					{#if !logEs}
						<Button variant="primary" size="sm" onclick={openMqttLogs}>Connect Stream</Button>
					{:else}
						<Button variant="secondary" size="sm" onclick={openMqttLogs}>Reconnect</Button>
						<Button variant="ghost" size="sm" onclick={() => { logLines = []; }}>Clear</Button>
						<Button variant="danger" size="sm" onclick={closeMqttLogs}>Disconnect</Button>
					{/if}
				</div>
			</div>
			{#if logEs}
				<div class="log-shell">
					<div class="log-body" bind:this={logEl}>
						{#if logLines.length === 0}
							<div class="log-empty">Waiting for log entries…</div>
						{:else}
							{#each logLines as line}
								<div class="log-line">{line}</div>
							{/each}
						{/if}
					</div>
				</div>
			{:else}
				<div class="log-idle">Stream is disconnected. Click Connect Stream to tail real-time broker events.</div>
			{/if}
		</Card>
	</div>
</div>

<style>
	.p { max-width: 1000px; margin: 0 auto; padding: 12px 8px 36px; width: 100%; }
	.toolbar { margin-bottom: 18px; overflow-x: auto; }

	.log-section { margin-top: 28px; }
	.log-hdr {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 12px;
		padding: 14px 18px;
		flex-wrap: wrap;
	}
	.log-title-wrap {
		display: flex;
		align-items: center;
		gap: 8px;
	}
	:global(.log-icon) { color: var(--accent); }
	.log-title {
		font-size: 13.5px;
		font-weight: 700;
		color: var(--text-primary);
		letter-spacing: -0.01em;
	}
	.log-actions {
		display: flex;
		align-items: center;
		gap: 8px;
	}
	.log-idle {
		padding: 18px;
		border-top: 1px solid var(--border);
		font-size: 12.5px;
		color: var(--text-muted);
		background: var(--md-sys-color-surface-container-low);
	}
	.log-shell {
		background: var(--terminal-bg);
		border-top: 1px solid var(--border);
		overflow: hidden;
	}
	.log-body {
		height: 300px;
		overflow-y: auto;
		padding: 14px 16px;
		font-family: var(--font-mono);
		font-size: 11.5px;
		line-height: 1.6;
	}
	.log-line { color: var(--terminal-fg); white-space: pre-wrap; word-break: break-all; }
	.log-empty { color: var(--terminal-dim); font-style: italic; }

	@media (max-width: 640px) {
		.p { padding: 8px 0 24px; }
	}
</style>
