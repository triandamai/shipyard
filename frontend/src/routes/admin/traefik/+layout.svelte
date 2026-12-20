<script lang="ts">
	import { page } from '$app/state';
	import { ScrollText } from '@lucide/svelte';
	import { Button, PageHeader, Tabs } from '$lib/components/ui';
	import LogViewerOverlay, { type ParsedLine } from '$lib/components/LogViewerOverlay.svelte';

	let { children } = $props();

	let showLogs = $state(false);

	const tabs = [
		{ id: '/admin/traefik/settings', label: 'Settings', href: '/admin/traefik/settings' },
		{ id: '/admin/traefik/static', label: 'Static File', href: '/admin/traefik/static' },
		{ id: '/admin/traefik/dynamic', label: 'Dynamic Dir', href: '/admin/traefik/dynamic' }
	];

	let activeTab = $derived(
		tabs.find((t) => page.url.pathname === t.href || page.url.pathname.startsWith(t.href + '/'))
			?.id ?? tabs[0].id
	);

	function normalizeLevel(raw: string): ParsedLine['level'] {
		const l = raw.toLowerCase();
		if (l === 'error' || l === 'err' || l === 'fatal' || l === 'panic') return 'error';
		if (l === 'warn' || l === 'warning') return 'warn';
		if (l === 'debug') return 'debug';
		if (l === 'trace') return 'trace';
		return 'info';
	}

	function parseTraefikLine(raw: string): ParsedLine {
		try {
			const j = JSON.parse(raw);
			const ts = j.time ?? j.StartUTC ?? j.timestamp;
			if (j.RequestMethod && j.RequestPath) {
				const status = Number(j.DownstreamStatus ?? j.OriginStatus ?? 0);
				const level: ParsedLine['level'] =
					status >= 500 ? 'error' : status >= 400 ? 'warn' : 'info';
				const ms =
					typeof j.Duration === 'number'
						? ` ${(j.Duration / 1_000_000).toFixed(1)}ms`
						: '';
				return {
					ts,
					level,
					content: `${j.RequestMethod} ${j.RequestHost ?? ''}${j.RequestPath} → ${status || '—'}${ms}${j.RouterName ? ` (${j.RouterName})` : ''}`
				};
			}
			if (j.level || j.msg || j.message) {
				return {
					ts,
					level: normalizeLevel(String(j.level ?? 'info')),
					content: String(j.msg ?? j.message ?? raw)
				};
			}
		} catch {
			// fall through to logfmt parser
		}

		const timeMatch = raw.match(/time="([^"]+)"/);
		const levelMatch = raw.match(/\blevel=(\w+)/);
		const msgMatch = raw.match(/\bmsg="([^"]+)"/);
		if (levelMatch || msgMatch) {
			return {
				ts: timeMatch?.[1],
				level: normalizeLevel(levelMatch?.[1] ?? 'info'),
				content: msgMatch?.[1] ?? raw
			};
		}

		return { level: 'info', content: raw };
	}
</script>

<div class="traefik-shell">
	<PageHeader
		eyebrow="Infrastructure"
		title="Traefik Ingress Proxy"
		subtitle="Configure platform routing parameters, edit static bootstrap YAML, and manage dynamic route rules."
	>
		{#snippet actions()}
			<Button variant="secondary" size="sm" onclick={() => (showLogs = true)}>
				<ScrollText size={14} />
				Live Logs
			</Button>
		{/snippet}
	</PageHeader>

	<div class="traefik-tabs">
		<Tabs {tabs} value={activeTab} variant="pill" ariaLabel="Traefik configuration tabs" />
	</div>

	{@render children()}
</div>

<LogViewerOverlay
	open={showLogs}
	title="Traefik Proxy Logs"
	subtitle="Live stream from shipyard-traefik container"
	streamUrl="/api/settings/traefik/logs/stream"
	parseLine={parseTraefikLine}
	fetchFn={async () => []}
	onClose={() => (showLogs = false)}
/>

<style>
	.traefik-shell {
		width: 100%;
		min-width: 0;
		display: flex;
		flex-direction: column;
	}
	.traefik-tabs {
		margin-bottom: 20px;
		overflow-x: auto;
	}
</style>
