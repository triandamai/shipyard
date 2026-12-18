<script lang="ts">
	import { onMount, onDestroy } from 'svelte';
	import { goto } from '$app/navigation';
	import { api } from '$lib/api/client';
	import type { SwarmNode, SwarmJoinTokens } from '$lib/api/types';
	import { KeyRound, Eye, EyeOff, Copy, Check, ChevronRight, Server, Container } from '@lucide/svelte';
	import {
		SectionLabel,
		DataTable,
		StatusDot,
		Badge,
		Card,
		Button,
		InlineAlert,
		Skeleton,
		IconBadge
	} from '$lib/components/ui';

	interface CoreServiceStats {
		id: string;
		name: string;
		image: string;
		status: string;
		state: string;
		cpu_pct?: number | null;
		mem_used_mb?: number | null;
		mem_limit_mb?: number | null;
		mem_pct?: number | null;
	}
	interface ContainerRes { cpu_pct: number; mem_used_mb: number; mem_limit_mb: number; mem_pct: number; }
	interface NodeMetricsSnapshot {
		node_id: string;
		hostname: string;
		role: string;
		status: string;
		availability: string;
		addr: string | null;
		engine_version: string | null;
		live: boolean;
		cpu_cores: number | null;
		cpu_usage_pct: number | null;
		memory_total_mb: number | null;
		memory_used_mb: number | null;
		disks: { mount: string; total_gb: number; used_gb: number; used_pct: number }[];
	}

	let coreServices = $state<CoreServiceStats[]>([]);
	let coreLoading = $state(true);
	let coreResStats = $state<Record<string, ContainerRes>>({});

	let nodes = $state<SwarmNode[]>([]);
	let nodesLoading = $state(true);
	let nodesError = $state('');
	let streamNodes = $state<NodeMetricsSnapshot[]>([]);

	let tokens = $state<SwarmJoinTokens | null>(null);
	let showWorker = $state(false);
	let showManager = $state(false);
	let copiedWorker = $state(false);
	let copiedManager = $state(false);

	let es: EventSource | null = null;

	function openStream() {
		if (es) { es.close(); es = null; }
		const source = new EventSource('/api/admin/system/stream');
		const applyFrame = (raw: string) => {
			try {
				const parsed = JSON.parse(raw) as {
					container_stats?: Record<string, ContainerRes>;
					nodes?: NodeMetricsSnapshot[];
				};
				if (parsed.container_stats) coreResStats = parsed.container_stats;
				if (parsed.nodes) streamNodes = parsed.nodes;
			} catch { /* ignore malformed frame */ }
		};
		source.onmessage = (ev) => applyFrame(ev.data);
		source.addEventListener('system', (ev) => applyFrame((ev as MessageEvent).data));
		es = source;
	}

	async function loadNodes() {
		const r = await api.get<SwarmNode[]>('/admin/docker/nodes');
		if (r.data) nodes = r.data;
		else nodesError = r.error?.message ?? 'Failed to load swarm nodes';
		nodesLoading = false;
	}

	async function loadTokens() {
		const r = await api.get<SwarmJoinTokens>('/admin/docker/swarm/join-tokens');
		if (r.data) tokens = r.data;
	}

	async function loadCoreServices() {
		const r = await api.get<CoreServiceStats[]>('/admin/infra/core-services');
		if (r.data) coreServices = Array.isArray(r.data) ? r.data : (r.data as any).items ?? [];
		coreLoading = false;
	}

	async function copyText(text: string, which: 'worker' | 'manager') {
		await navigator.clipboard.writeText(text);
		if (which === 'worker')  { copiedWorker = true;  setTimeout(() => (copiedWorker = false), 2000); }
		if (which === 'manager') { copiedManager = true; setTimeout(() => (copiedManager = false), 2000); }
	}

	function fmtMemMb(mb: number): string {
		if (mb >= 1024) return `${(mb / 1024).toFixed(1)} GB`;
		return `${mb.toFixed(0)} MB`;
	}

	function fmtCores(cpuPct: number): string {
		const cores = Math.max(0, cpuPct) / 100;
		if (cores > 0 && cores < 0.01) return '<0.01 vCPU';
		return `${cores.toFixed(2)} vCPU`;
	}

	function nodeStatusDot(state: string): 'running' | 'stopped' {
		return state === 'ready' ? 'running' : 'stopped';
	}

	function resolveCoreStats(svc: CoreServiceStats): ContainerRes | null {
		const live = coreResStats[svc.name];
		if (live) return live;
		if (svc.cpu_pct != null || svc.mem_used_mb != null) {
			return {
				cpu_pct: svc.cpu_pct ?? 0,
				mem_used_mb: svc.mem_used_mb ?? 0,
				mem_limit_mb: svc.mem_limit_mb ?? 0,
				mem_pct: svc.mem_pct ?? 0
			};
		}
		return null;
	}

	let coreTableItems = $derived(
		coreServices
			.map((svc) => ({ ...svc, name: svc.name.replace(/^\//, '') }))
			.sort((a, b) => {
				const aRun = a.state === 'running' ? 1 : 0;
				const bRun = b.state === 'running' ? 1 : 0;
				if (aRun !== bRun) return bRun - aRun;
				const aCpu = resolveCoreStats(a)?.cpu_pct ?? -1;
				const bCpu = resolveCoreStats(b)?.cpu_pct ?? -1;
				return bCpu - aCpu;
			})
	);

	interface NodeRow {
		id: string;
		hostname: string;
		ip: string;
		role: 'manager' | 'worker';
		state: string;
		engine: string;
		cpu_cores: number | null;
		cpu_usage_pct: number | null;
		memory_used_mb: number | null;
		memory_total_mb: number | null;
		disk_used_pct: number | null;
	}

	let nodeRows = $derived<NodeRow[]>(
		(() => {
			const metricsById = new Map(streamNodes.map((m) => [m.node_id, m]));
			if (nodes.length > 0) {
				return nodes.map((n) => {
					const node = n as any;
					const id = node.id ?? '—';
					const m = metricsById.get(id);
					const rootDisk = m?.disks?.[0];
					return {
						id,
						hostname: m?.hostname ?? node.description?.hostname ?? node.hostname ?? '—',
						ip: m?.addr ?? node.addr ?? node.status?.addr ?? '—',
						role: (node.spec?.role === 'manager' || node.role === 'manager' || m?.role === 'manager') ? 'manager' : 'worker',
						state: m?.status ?? node.status?.state ?? node.state ?? 'unknown',
						engine: m?.engine_version ?? node.description?.engine?.engine_version ?? node.engine_version ?? '—',
						cpu_cores: m?.cpu_cores ?? node.cpu_cores ?? null,
						cpu_usage_pct: m?.cpu_usage_pct ?? null,
						memory_used_mb: m?.memory_used_mb ?? null,
						memory_total_mb: m?.memory_total_mb ?? node.memory_total_mb ?? null,
						disk_used_pct: rootDisk?.used_pct ?? null
					};
				});
			}
			return streamNodes.map((m) => {
				const rootDisk = m.disks?.[0];
				return {
					id: m.node_id,
					hostname: m.hostname,
					ip: m.addr ?? '—',
					role: m.role === 'manager' ? 'manager' : 'worker',
					state: m.status,
					engine: m.engine_version ?? '—',
					cpu_cores: m.cpu_cores,
					cpu_usage_pct: m.cpu_usage_pct,
					memory_used_mb: m.memory_used_mb,
					memory_total_mb: m.memory_total_mb,
					disk_used_pct: rootDisk?.used_pct ?? null
				};
			});
		})()
	);

	onMount(() => {
		openStream();
		loadCoreServices();
		loadNodes();
		loadTokens();
	});
	onDestroy(() => {
		if (es) { es.close(); es = null; }
	});
</script>

<div class="sys-page">
	<!-- Core Services -->
	<section class="sys-sec">
		<div class="sec-head">
			<div class="sec-head-left">
				<SectionLabel><Container size={13} /> Core Services</SectionLabel>
				{#if !coreLoading}<Badge tone="neutral">{coreServices.length}</Badge>{/if}
			</div>
		</div>
		{#if coreLoading}
			<div class="skel-stack"><Skeleton variant="row" /><Skeleton variant="row" /><Skeleton variant="row" /></div>
		{:else}
			<DataTable
				items={coreTableItems}
				rowKey={(c) => c.id}
				searchFields={['name', 'image', 'status']}
				columns={[
					{ key: 'name', label: 'Service', width: '24%' },
					{ key: 'state', label: 'State', width: '14%' },
					{ key: 'cpu', label: 'CPU', width: '14%' },
					{ key: 'memory', label: 'Memory', width: '16%' },
					{ key: 'status', label: 'Status', width: '32%' }
				]}
				emptyMessage="No core service containers detected."
			>
				{#snippet row(svc)}
					{@const res = resolveCoreStats(svc)}
					<tr>
						<td class="mono">{svc.name}</td>
						<td><StatusDot status={svc.state === 'running' ? 'running' : 'stopped'} /> {svc.state}</td>
						<td>{#if res}<span class="res-val">{fmtCores(res.cpu_pct)}</span>{:else}<span class="muted">—</span>{/if}</td>
						<td>{#if res}<span class="res-val">{res.mem_used_mb.toFixed(0)} <span class="muted">MB</span></span>{:else}<span class="muted">—</span>{/if}</td>
						<td class="muted">{svc.status}</td>
					</tr>
				{/snippet}
			</DataTable>
		{/if}
	</section>

	<!-- Swarm Nodes -->
	<section class="sys-sec">
		<div class="sec-head">
			<div class="sec-head-left">
				<SectionLabel><Server size={13} /> Swarm Nodes</SectionLabel>
				<Badge tone="neutral">{nodeRows.length}</Badge>
			</div>
			<Button variant="tonal" size="sm" href="/admin/infra/metrics">
				Open Telemetry <ChevronRight size={13} />
			</Button>
		</div>
		{#if nodesLoading && nodeRows.length === 0}
			<div class="skel-stack"><Skeleton variant="row" /><Skeleton variant="row" /></div>
		{:else if nodesError && nodeRows.length === 0}
			<InlineAlert tone="error">{nodesError}</InlineAlert>
		{:else}
			<DataTable
				items={nodeRows}
				rowKey={(n) => n.id}
				searchFields={['hostname', 'id', 'ip']}
				columns={[
					{ key: 'hostname', label: 'Node', width: '22%' },
					{ key: 'role', label: 'Role', width: '10%' },
					{ key: 'state', label: 'State', width: '12%' },
					{ key: 'cpu', label: 'CPU', width: '15%' },
					{ key: 'memory', label: 'Memory', width: '17%' },
					{ key: 'disk', label: 'Disk', width: '10%' },
					{ key: 'ip', label: 'IP', width: '10%' },
					{ key: 'go', label: '', width: '4%' }
				]}
				emptyMessage="No swarm nodes found."
			>
				{#snippet row(n)}
					<tr
						class="node-row-clickable"
						role="button"
						tabindex="0"
						onclick={() => goto(`/admin/infra/metrics?node=${encodeURIComponent(n.id)}`)}
						onkeydown={(e) => e.key === 'Enter' && goto(`/admin/infra/metrics?node=${encodeURIComponent(n.id)}`)}
					>
						<td>
							<div class="mono">{n.hostname}</div>
							<div class="mono muted node-sub">{n.id.slice(0, 12)}{n.engine !== '—' ? ` · v${n.engine}` : ''}</div>
						</td>
						<td><Badge tone={n.role === 'manager' ? 'blue' : 'neutral'}>{n.role === 'manager' ? 'Manager' : 'Worker'}</Badge></td>
						<td><StatusDot status={nodeStatusDot(n.state)} /> {n.state}</td>
						<td>
							{#if n.cpu_usage_pct !== null}
								<span class="res-val">{n.cpu_usage_pct.toFixed(1)}%</span>
								{#if n.cpu_cores}<span class="muted node-sub"> · {n.cpu_cores}c</span>{/if}
							{:else if n.cpu_cores}
								<span class="muted">{n.cpu_cores}c</span>
							{:else}
								<span class="muted">—</span>
							{/if}
						</td>
						<td>
							{#if n.memory_used_mb !== null && n.memory_total_mb !== null}
								<span class="res-val">{fmtMemMb(n.memory_used_mb)}</span>
								<span class="muted node-sub"> / {fmtMemMb(n.memory_total_mb)}</span>
							{:else if n.memory_total_mb !== null}
								<span class="muted">{fmtMemMb(n.memory_total_mb)}</span>
							{:else}
								<span class="muted">—</span>
							{/if}
						</td>
						<td>
							{#if n.disk_used_pct !== null}
								<span class="res-val">{n.disk_used_pct.toFixed(1)}%</span>
							{:else}
								<span class="muted">—</span>
							{/if}
						</td>
						<td class="mono cell">{n.ip}</td>
						<td class="go-col"><ChevronRight size={14} class="muted" /></td>
					</tr>
				{/snippet}
			</DataTable>
		{/if}
	</section>

	<!-- Join Tokens -->
	{#if tokens}
		<section class="sys-sec">
			<div class="sec-head">
				<div class="sec-head-left">
					<SectionLabel><KeyRound size={13} /> Swarm Join Tokens</SectionLabel>
				</div>
			</div>
			<Card padding="none">
				<div class="token-row">
					<div class="token-head">
						<IconBadge tone="blue" size={28}><KeyRound size={13} /></IconBadge>
						<div>
							<div class="token-label">Worker Join Token</div>
							<div class="token-sub">Use when onboarding compute workers into the Swarm cluster</div>
						</div>
					</div>
					<div class="token-body">
						<code class="token-val">{showWorker ? tokens.worker : '••••••••••••••••••••••••••••••••'}</code>
						<div class="token-actions">
							<Button variant="secondary" size="sm" onclick={() => (showWorker = !showWorker)}>
								{#if showWorker}<EyeOff size={13} /> Hide{:else}<Eye size={13} /> Show{/if}
							</Button>
							<Button variant="secondary" size="sm" onclick={() => copyText(tokens!.worker, 'worker')}>
								{#if copiedWorker}<Check size={13} /> Copied{:else}<Copy size={13} /> Copy{/if}
							</Button>
						</div>
					</div>
				</div>
				<div class="token-divider"></div>
				<div class="token-row">
					<div class="token-head">
						<IconBadge tone="purple" size={28}><KeyRound size={13} /></IconBadge>
						<div>
							<div class="token-label">Manager Join Token</div>
							<div class="token-sub">Elevated control-plane quorum token — store securely</div>
						</div>
					</div>
					<div class="token-body">
						<code class="token-val">{showManager ? tokens.manager : '••••••••••••••••••••••••••••••••'}</code>
						<div class="token-actions">
							<Button variant="secondary" size="sm" onclick={() => (showManager = !showManager)}>
								{#if showManager}<EyeOff size={13} /> Hide{:else}<Eye size={13} /> Show{/if}
							</Button>
							<Button variant="secondary" size="sm" onclick={() => copyText(tokens!.manager, 'manager')}>
								{#if copiedManager}<Check size={13} /> Copied{:else}<Copy size={13} /> Copy{/if}
							</Button>
						</div>
					</div>
				</div>
			</Card>
		</section>
	{/if}
</div>

<style>
	.sys-page {
		width: 100%;
		min-width: 0;
		display: flex;
		flex-direction: column;
		gap: 24px;
	}
	.sys-sec {
		display: flex;
		flex-direction: column;
		gap: 10px;
	}
	.sec-head {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 12px;
		flex-wrap: wrap;
	}
	.sec-head-left { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
	.sec-head :global(.ui-section-label) { margin-bottom: 0; }

	.skel-stack { display: flex; flex-direction: column; gap: 8px; }
	.node-row-clickable { cursor: pointer; }
	.node-sub { font-size: 11px; }
	.mono { font-family: var(--font-mono); color: var(--text-primary); }
	.muted { color: var(--text-muted); }
	.cell { color: var(--text-secondary); }
	.res-val { font-size: 12px; font-weight: 600; font-family: var(--font-mono); color: var(--text-primary); }
	.go-col { text-align: right; }

	.token-row {
		padding: 16px 20px;
		display: flex;
		flex-direction: column;
		gap: 12px;
	}
	.token-divider { height: 1px; background: var(--border); }
	.token-head { display: flex; align-items: center; gap: 10px; }
	.token-label { font-size: 13px; font-weight: 600; color: var(--text-primary); }
	.token-sub { font-size: 11.5px; color: var(--text-muted); }
	.token-body { display: flex; align-items: center; gap: 10px; flex-wrap: wrap; }
	.token-val {
		font-size: 12px;
		font-family: var(--font-mono);
		color: var(--text-secondary);
		background: var(--bg-elevated);
		padding: 7px 12px;
		border-radius: var(--radius-sm);
		word-break: break-all;
		flex: 1;
		border: 1px solid var(--border);
	}
	.token-actions { display: flex; gap: 6px; }
</style>
