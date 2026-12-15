<script lang="ts">
	import { onMount, onDestroy } from 'svelte';
	import { api } from '$lib/api/client';
	import type { SwarmNode, SwarmJoinTokens } from '$lib/api/types';
	import { Cpu, MemoryStick, ArrowRightLeft, Clock, HardDrive, Server, RefreshCw } from '@lucide/svelte';
	import {
		PageHeader,
		SectionLabel,
		StatCard,
		ProgressBar,
		DataTable,
		StatusDot,
		Badge,
		Card,
		Button,
		InlineAlert,
		Skeleton
	} from '$lib/components/ui';

	interface DiskInfo { mount: string; total_gb: number; used_gb: number; used_pct: number; }
	interface NetInfo  { iface: string; rx_bytes: number; tx_bytes: number; }
	interface NodeMetricsSnapshot {
		node_id:            string;
		hostname:           string;
		role:               string;
		status:             string;
		availability:       string;
		addr:               string | null;
		engine_version:     string | null;
		live:               boolean;
		last_seen_secs_ago: number | null;
		cpu_cores:          number | null;
		cpu_usage_pct:      number | null;
		memory_total_mb:    number | null;
		memory_used_mb:     number | null;
		memory_used_pct:    number | null;
		swap_total_mb:      number | null;
		swap_used_mb:       number | null;
		uptime_secs:        number | null;
		disks:              DiskInfo[];
		networks:           NetInfo[];
	}
	interface ClusterMetricsSummary {
		total_nodes:     number;
		live_nodes:      number;
		cpu_cores:       number;
		cpu_usage_pct:   number;
		memory_total_mb: number;
		memory_used_mb:  number;
		memory_used_pct: number;
		disk_total_gb:   number;
		disk_used_gb:    number;
		disk_used_pct:   number;
	}
	interface SystemInfo {
		cpu_usage_pct:    number;
		memory_total_mb:  number;
		memory_used_mb:   number;
		memory_used_pct:  number;
		swap_total_mb:    number;
		swap_used_mb:     number;
		uptime_secs:      number;
		disks:            DiskInfo[];
		networks:         NetInfo[];
		container_stats?: Record<string, ContainerRes>;
		cluster?:         ClusterMetricsSummary;
		nodes?:           NodeMetricsSnapshot[];
	}

	let sysInfo    = $state<SystemInfo | null>(null);
	let sysError   = $state('');
	let sysLoading = $state(true);
	let connected  = $state(false);

	// Selected metrics scope: 'cluster' for aggregated multi-node view, or a specific Swarm node_id.
	let selectedScope = $state<string>('cluster');
	let scopeInitialized = $state(false);
	let reconcilingAgent = $state(false);
	let reconcileMsg = $state('');
	let reconcileErr = $state('');

	let nodes        = $state<SwarmNode[]>([]);
	let nodesLoading = $state(true);
	let nodesError   = $state('');

	interface CoreServiceStats {
		id: string;
		name: string;
		image: string;
		status: string;
		state: string;
	}
	interface ContainerRes { cpu_pct: number; mem_used_mb: number; mem_limit_mb: number; mem_pct: number; }

	let coreServices  = $state<CoreServiceStats[]>([]);
	let coreLoading   = $state(true);
	let coreResStats  = $state<Record<string, ContainerRes>>({});

	let tokens       = $state<SwarmJoinTokens | null>(null);
	let showWorker   = $state(false);
	let showManager  = $state(false);
	let copiedWorker  = $state(false);
	let copiedManager = $state(false);

	let es: EventSource | null = null;

	function openStream() {
		if (es) { es.close(); es = null; }
		sysError = '';
		connected = false;

		const source = new EventSource('/api/admin/system/stream');
		source.onopen = () => { connected = true; sysError = ''; };
		function applyFrame(raw: string) {
			try {
				const parsed = JSON.parse(raw) as SystemInfo & { container_stats?: Record<string, ContainerRes> };
				sysInfo = parsed;
				if (!scopeInitialized && parsed.nodes && parsed.nodes.length > 0) {
					selectedScope = parsed.nodes.length > 1 ? 'cluster' : parsed.nodes[0].node_id;
					scopeInitialized = true;
				}
				if (parsed.container_stats && Object.keys(parsed.container_stats).length > 0) {
					coreResStats = parsed.container_stats;
				}
				connected = true;
				sysLoading = false;
				sysError = '';
			} catch { /* ignore malformed frame */ }
		}
		source.onmessage = (ev) => applyFrame(ev.data);
		source.addEventListener('system', (ev) => applyFrame((ev as MessageEvent).data));
		source.onerror = () => {
			connected = false;
			if (!sysInfo) { sysError = 'Unable to connect to metrics stream — retrying…'; sysLoading = false; }
		};
		es = source;
	}

	async function loadNodes() {
		const r = await api.get<SwarmNode[]>('/admin/docker/nodes');
		if (r.data) nodes = r.data;
		else nodesError = r.error?.message ?? 'Failed';
		nodesLoading = false;
	}

	async function loadTokens() {
		const r = await api.get<SwarmJoinTokens>('/admin/docker/swarm/join-tokens');
		if (r.data) tokens = r.data;
	}

	async function copyText(text: string, which: 'worker' | 'manager') {
		await navigator.clipboard.writeText(text);
		if (which === 'worker')  { copiedWorker  = true; setTimeout(() => (copiedWorker  = false), 2000); }
		if (which === 'manager') { copiedManager = true; setTimeout(() => (copiedManager = false), 2000); }
	}

	function fmtUptime(s: number): string {
		const d = Math.floor(s / 86400);
		const h = Math.floor((s % 86400) / 3600);
		const m = Math.floor((s % 3600) / 60);
		return d > 0 ? `${d}d ${h}h` : h > 0 ? `${h}h ${m}m` : `${m}m`;
	}
	function fmtBytes(b: number): string {
		if (b < 1024) return `${b} B`;
		if (b < 1048576) return `${(b/1024).toFixed(1)} KB`;
		if (b < 1073741824) return `${(b/1048576).toFixed(1)} MB`;
		return `${(b/1073741824).toFixed(2)} GB`;
	}
	// Same thresholds as the old hand-rolled barColor() (danger >85, warn >65,
	// else ok) — now expressed as ProgressBar's tone enum instead of a CSS color.
	function barTone(pct: number): 'red' | 'yellow' | 'green' {
		if (pct > 85) return 'red';
		if (pct > 65) return 'yellow';
		return 'green';
	}
	// Same three-way state semantics as the old nodeStateColor() (ready=ok,
	// down/disconnected=danger, else=muted) — now expressed as StatusDot's
	// status enum. StatusDot has no dedicated "unknown/muted" status; "stopped"
	// (static --text-dim gray) is the closer match to the old muted-gray
	// fallback than "pending" would be — pending's pulse implies an active
	// transition, which "unknown" explicitly is not (same pulse-vs-static
	// reasoning the nodes page already applies to its own degraded→failed
	// mapping).
	function nodeStatusDot(state: string): 'running' | 'stopped' | 'pending' {
		if (state === 'ready') return 'running';
		if (state === 'down' || state === 'disconnected') return 'stopped';
		return 'stopped';
	}

	async function reconcileMetricsAgent() {
		reconcilingAgent = true;
		reconcileMsg = '';
		reconcileErr = '';
		const r = await api.post<{ service: string; updated: boolean }>('/admin/system/metrics-agent/reconcile', {});
		if (r.error) {
			reconcileErr = r.error.message ?? 'Failed to sync metrics agent';
		} else {
			reconcileMsg = r.data?.updated
				? 'Global metrics agent deployed/updated — worker metrics will appear within ~10s.'
				: 'Global metrics agent is already up to date.';
			setTimeout(() => { reconcileMsg = ''; }, 6000);
		}
		reconcilingAgent = false;
	}

	function fmtMemMb(mb: number): string {
		if (mb >= 1024) return `${(mb / 1024).toFixed(1)} GB`;
		return `${mb.toFixed(0)} MB`;
	}

	let streamNodes = $derived<NodeMetricsSnapshot[]>(sysInfo?.nodes ?? []);
	let selectedNode = $derived<NodeMetricsSnapshot | null>(
		selectedScope === 'cluster'
			? null
			: (streamNodes.find((n) => n.node_id === selectedScope) ?? null)
	);
	let hasUnreportedReadyNodes = $derived(
		streamNodes.some((n) => n.status === 'ready' && !n.live)
	);

	interface NodeRow {
		id: string;
		hostname: string;
		ip: string;
		role: 'manager' | 'worker';
		state: string;
		availability: string;
		engine: string;
		live: boolean;
		cpu_cores: number | null;
		cpu_usage_pct: number | null;
		memory_used_mb: number | null;
		memory_total_mb: number | null;
		memory_used_pct: number | null;
		disk_used_pct: number | null;
		disk_used_gb: number | null;
		disk_total_gb: number | null;
	}
	// Merge live per-node metrics from the SSE stream with `/admin/docker/nodes` inventory.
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
						availability: m?.availability ?? node.spec?.availability ?? node.availability ?? '—',
						engine: m?.engine_version ?? node.description?.engine?.engine_version ?? node.engine_version ?? '—',
						live: m?.live ?? false,
						cpu_cores: m?.cpu_cores ?? node.cpu_cores ?? null,
						cpu_usage_pct: m?.cpu_usage_pct ?? null,
						memory_used_mb: m?.memory_used_mb ?? null,
						memory_total_mb: m?.memory_total_mb ?? node.memory_total_mb ?? null,
						memory_used_pct: m?.memory_used_pct ?? null,
						disk_used_pct: rootDisk?.used_pct ?? null,
						disk_used_gb: rootDisk?.used_gb ?? null,
						disk_total_gb: rootDisk?.total_gb ?? null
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
					availability: m.availability,
					engine: m.engine_version ?? '—',
					live: m.live,
					cpu_cores: m.cpu_cores,
					cpu_usage_pct: m.cpu_usage_pct,
					memory_used_mb: m.memory_used_mb,
					memory_total_mb: m.memory_total_mb,
					memory_used_pct: m.memory_used_pct,
					disk_used_pct: rootDisk?.used_pct ?? null,
					disk_used_gb: rootDisk?.used_gb ?? null,
					disk_total_gb: rootDisk?.total_gb ?? null
				};
			});
		})()
	);

	async function loadCoreServices() {
		const r = await api.get<CoreServiceStats[]>('/admin/infra/core-services');
		if (r.data) coreServices = Array.isArray(r.data) ? r.data : (r.data as any).items ?? [];
		coreLoading = false;
	}
	let coreTableItems = $derived(
		coreServices.map((svc) => ({ ...svc, name: svc.name.replace(/^\//, '') }))
	);

	onMount(() => { openStream(); loadNodes(); loadTokens(); loadCoreServices(); });
	onDestroy(() => { if (es) { es.close(); es = null; } });
</script>

<div class="page-wrap">
	<PageHeader title="System" subtitle="Live platform metrics, swarm nodes, and join tokens.">
		{#snippet actions()}
			<div class="hdr-status">
				<span class="conn-dot" class:conn-ok={connected} class:conn-err={!connected && !sysLoading} title={connected ? 'Streaming' : 'Connecting…'}></span>
				<span class="conn-label">{connected ? 'Live' : sysLoading ? 'Connecting…' : 'Disconnected'}</span>
			</div>
		{/snippet}
	</PageHeader>

	<!-- Core Services — shown first, above disk/system stats -->
	<div class="sec-head">
		<SectionLabel>Core Services</SectionLabel>
		{#if !coreLoading}<Badge tone="neutral">{coreServices.length}</Badge>{/if}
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
				{@const res = coreResStats[svc.name]}
				<tr>
					<td class="mono">{svc.name}</td>
					<td><StatusDot status={svc.state === 'running' ? 'running' : 'stopped'} /> {svc.state}</td>
					<td>{#if res}<span class="res-val">{res.cpu_pct.toFixed(1)}%</span>{:else}<span class="muted">—</span>{/if}</td>
					<td>{#if res}<span class="res-val">{res.mem_used_mb.toFixed(0)} <span class="muted">MB</span></span>{:else}<span class="muted">—</span>{/if}</td>
					<td class="muted">{svc.status}</td>
				</tr>
			{/snippet}
		</DataTable>
	{/if}

	<!-- System Metrics -->
	<div class="sec-head sec-head-top sec-head-between">
		<div class="sec-head-left">
			<SectionLabel>{selectedScope === 'cluster' && streamNodes.length > 1 ? 'Cluster Metrics' : 'Host Metrics'}</SectionLabel>
			{#if selectedNode}
				<Badge tone={selectedNode.role === 'manager' ? 'blue' : 'neutral'}>{selectedNode.hostname}</Badge>
				{#if !selectedNode.live}
					<Badge tone="yellow">Waiting for agent</Badge>
				{/if}
			{:else if sysInfo?.cluster && streamNodes.length > 1}
				<Badge tone="neutral">{sysInfo.cluster.live_nodes}/{sysInfo.cluster.total_nodes} nodes live</Badge>
			{/if}
		</div>
		{#if hasUnreportedReadyNodes}
			<Button variant="secondary" size="sm" onclick={reconcileMetricsAgent} disabled={reconcilingAgent}>
				<RefreshCw size={12} />
				{reconcilingAgent ? 'Syncing…' : 'Sync Metrics Agent'}
			</Button>
		{/if}
	</div>

	{#if reconcileMsg}
		<div class="alert-gap"><InlineAlert tone="success">{reconcileMsg}</InlineAlert></div>
	{/if}
	{#if reconcileErr}
		<div class="alert-gap"><InlineAlert tone="error">{reconcileErr}</InlineAlert></div>
	{/if}

	{#if streamNodes.length > 1}
		<div class="scope-tabs" role="tablist" aria-label="Select Swarm node metrics">
			<button
				type="button"
				role="tab"
				aria-selected={selectedScope === 'cluster'}
				class="scope-pill"
				class:scope-active={selectedScope === 'cluster'}
				onclick={() => (selectedScope = 'cluster')}
			>
				<Server size={12} />
				<span>Cluster ({streamNodes.length})</span>
			</button>
			{#each streamNodes as n (n.node_id)}
				<button
					type="button"
					role="tab"
					aria-selected={selectedScope === n.node_id}
					class="scope-pill"
					class:scope-active={selectedScope === n.node_id}
					onclick={() => (selectedScope = n.node_id)}
				>
					<span class="pill-dot" class:pill-live={n.live} class:pill-wait={!n.live && n.status === 'ready'}></span>
					<span class="mono">{n.hostname}</span>
					<span class="pill-role">{n.role === 'manager' ? 'mgr' : 'wrk'}</span>
				</button>
			{/each}
		</div>
	{/if}

	{#if sysLoading}
		<div class="metrics-grid">
			{#each [0,1,2,3] as _}<Skeleton variant="card" height="112px" />{/each}
		</div>
	{:else if sysInfo}
		{#if selectedScope === 'cluster' && sysInfo.cluster && streamNodes.length > 1}
			{@const cl = sysInfo.cluster}
			<div class="metrics-grid">
				<div class="metric-card">
					<StatCard tone="blue" value="{cl.cpu_usage_pct.toFixed(1)}%" label="Cluster CPU">
						{#snippet icon()}<Cpu size={16} />{/snippet}
					</StatCard>
					<div class="metric-foot">
						<ProgressBar value={cl.cpu_usage_pct} tone={barTone(cl.cpu_usage_pct)} />
						<span class="metric-sub">{cl.cpu_cores} total cores · {cl.live_nodes}/{cl.total_nodes} live</span>
					</div>
				</div>
				<div class="metric-card">
					<StatCard tone="blue" value="{cl.memory_used_pct.toFixed(1)}%" label="Cluster Memory">
						{#snippet icon()}<MemoryStick size={16} />{/snippet}
					</StatCard>
					<div class="metric-foot">
						<ProgressBar value={cl.memory_used_pct} tone={barTone(cl.memory_used_pct)} />
						<span class="metric-sub">{fmtMemMb(cl.memory_used_mb)} / {fmtMemMb(cl.memory_total_mb)}</span>
					</div>
				</div>
				<div class="metric-card">
					<StatCard tone="blue" value="{cl.disk_used_pct.toFixed(1)}%" label="Cluster Disk">
						{#snippet icon()}<HardDrive size={16} />{/snippet}
					</StatCard>
					<div class="metric-foot">
						<ProgressBar value={cl.disk_used_pct} tone={barTone(cl.disk_used_pct)} />
						<span class="metric-sub">{cl.disk_used_gb.toFixed(1)} / {cl.disk_total_gb.toFixed(1)} GB</span>
					</div>
				</div>
				<div class="metric-card">
					<StatCard tone="blue" value="{cl.live_nodes} / {cl.total_nodes}" label="Reporting Nodes">
						{#snippet icon()}<Server size={16} />{/snippet}
					</StatCard>
					<div class="metric-foot metric-foot-text">
						<span class="metric-sub">Select a node above or below to inspect</span>
					</div>
				</div>
			</div>
		{:else if selectedNode && !selectedNode.live}
			<InlineAlert tone="warning">
				No live metrics received from <strong>{selectedNode.hostname}</strong> yet. Shipyard runs a global Swarm service (<code>shipyard-node-metrics</code>) on every node — click <strong>Sync Metrics Agent</strong> if this worker just joined.
			</InlineAlert>
			<div class="metrics-grid metrics-grid-top">
				<div class="metric-card">
					<StatCard tone="blue" value={selectedNode.cpu_cores ? `${selectedNode.cpu_cores} cores` : '—'} label="CPU Capacity">
						{#snippet icon()}<Cpu size={16} />{/snippet}
					</StatCard>
					<div class="metric-foot metric-foot-text">
						<span class="metric-sub">Reported by Docker Swarm</span>
					</div>
				</div>
				<div class="metric-card">
					<StatCard tone="blue" value={selectedNode.memory_total_mb ? fmtMemMb(selectedNode.memory_total_mb) : '—'} label="Memory Capacity">
						{#snippet icon()}<MemoryStick size={16} />{/snippet}
					</StatCard>
					<div class="metric-foot metric-foot-text">
						<span class="metric-sub">Reported by Docker Swarm</span>
					</div>
				</div>
			</div>
		{:else}
			{@const view = selectedNode && selectedNode.live
				? {
					cpu_usage_pct: selectedNode.cpu_usage_pct ?? 0,
					cpu_cores: selectedNode.cpu_cores,
					memory_total_mb: selectedNode.memory_total_mb ?? 0,
					memory_used_mb: selectedNode.memory_used_mb ?? 0,
					memory_used_pct: selectedNode.memory_used_pct ?? 0,
					swap_total_mb: selectedNode.swap_total_mb ?? 0,
					swap_used_mb: selectedNode.swap_used_mb ?? 0,
					uptime_secs: selectedNode.uptime_secs ?? 0,
					disks: selectedNode.disks,
					networks: selectedNode.networks,
				}
				: {
					cpu_usage_pct: sysInfo.cpu_usage_pct,
					cpu_cores: streamNodes[0]?.cpu_cores ?? null,
					memory_total_mb: sysInfo.memory_total_mb,
					memory_used_mb: sysInfo.memory_used_mb,
					memory_used_pct: sysInfo.memory_used_pct,
					swap_total_mb: sysInfo.swap_total_mb,
					swap_used_mb: sysInfo.swap_used_mb,
					uptime_secs: sysInfo.uptime_secs,
					disks: sysInfo.disks,
					networks: sysInfo.networks,
				}}
			<div class="metrics-grid">
				<div class="metric-card">
					<StatCard tone="blue" value="{view.cpu_usage_pct.toFixed(1)}%" label="CPU Usage">
						{#snippet icon()}<Cpu size={16} />{/snippet}
					</StatCard>
					<div class="metric-foot">
						<ProgressBar value={view.cpu_usage_pct} tone={barTone(view.cpu_usage_pct)} />
						<span class="metric-sub">{view.cpu_cores ? `${view.cpu_cores} cores · ` : ''}Updated live</span>
					</div>
				</div>
				<div class="metric-card">
					<StatCard tone="blue" value="{view.memory_used_pct.toFixed(1)}%" label="Memory">
						{#snippet icon()}<MemoryStick size={16} />{/snippet}
					</StatCard>
					<div class="metric-foot">
						<ProgressBar value={view.memory_used_pct} tone={barTone(view.memory_used_pct)} />
						<span class="metric-sub">{fmtMemMb(view.memory_used_mb)} / {fmtMemMb(view.memory_total_mb)}</span>
					</div>
				</div>
				{#if view.swap_total_mb > 0}
					{@const swapPct = view.swap_used_mb / Math.max(view.swap_total_mb, 1) * 100}
					<div class="metric-card">
						<StatCard tone="blue" value="{swapPct.toFixed(1)}%" label="Swap">
							{#snippet icon()}<ArrowRightLeft size={16} />{/snippet}
						</StatCard>
						<div class="metric-foot">
							<ProgressBar value={swapPct} tone={barTone(swapPct)} />
							<span class="metric-sub">{view.swap_used_mb} / {view.swap_total_mb} MB</span>
						</div>
					</div>
				{/if}
				<div class="metric-card">
					<StatCard tone="blue" value={fmtUptime(view.uptime_secs)} label="Uptime">
						{#snippet icon()}<Clock size={16} />{/snippet}
					</StatCard>
					<div class="metric-foot metric-foot-text">
						<span class="metric-sub">Node running time</span>
					</div>
				</div>
				{#if view.disks[0]}
					<div class="metric-card">
						<StatCard tone="blue" value="{view.disks[0].used_pct.toFixed(1)}%" label="Disk ({view.disks[0].mount})">
							{#snippet icon()}<HardDrive size={16} />{/snippet}
						</StatCard>
						<div class="metric-foot">
							<ProgressBar value={view.disks[0].used_pct} tone={barTone(view.disks[0].used_pct)} />
							<span class="metric-sub">{view.disks[0].used_gb.toFixed(1)} / {view.disks[0].total_gb.toFixed(1)} GB</span>
						</div>
					</div>
				{/if}
			</div>

			{#if view.disks.length > 1}
				<div class="sec-head sec-head-top"><SectionLabel>All Disks</SectionLabel></div>
				<Card padding="4px 16px">
					{#each view.disks as d}
						<div class="disk-row">
							<span class="mono disk-mount">{d.mount}</span>
							<div class="disk-bar"><ProgressBar value={d.used_pct} tone={barTone(d.used_pct)} /></div>
							<span class="cell disk-pct">{d.used_pct.toFixed(1)}%</span>
							<span class="muted disk-size">{d.used_gb.toFixed(1)}/{d.total_gb.toFixed(1)} GB</span>
						</div>
					{/each}
				</Card>
			{/if}

			{#if view.networks.length > 0}
				<div class="sec-head sec-head-top"><SectionLabel>Network Interfaces</SectionLabel></div>
				<div class="net-wrap">
					<div class="net-scroll">
						<table class="net-table">
							<thead>
								<tr><th>Interface</th><th>RX</th><th>TX</th></tr>
							</thead>
							<tbody>
								{#each view.networks as n}
									<tr>
										<td class="mono">{n.iface}</td>
										<td class="cell">{fmtBytes(n.rx_bytes)}</td>
										<td class="cell">{fmtBytes(n.tx_bytes)}</td>
									</tr>
								{/each}
							</tbody>
						</table>
					</div>
				</div>
			{/if}
		{/if}
	{:else if sysError}
		<InlineAlert tone="error">{sysError}</InlineAlert>
	{/if}

	<!-- Swarm Nodes -->
	<div class="sec-head sec-head-top">
		<SectionLabel>Swarm Nodes</SectionLabel>
		<Badge tone="neutral">{nodeRows.length}</Badge>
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
				{ key: 'cpu', label: 'CPU', width: '16%' },
				{ key: 'memory', label: 'Memory', width: '18%' },
				{ key: 'disk', label: 'Disk', width: '12%' },
				{ key: 'ip', label: 'IP', width: '10%' }
			]}
			emptyMessage="No swarm nodes found."
		>
			{#snippet row(n)}
				<tr
					class="node-row-clickable"
					class:node-row-selected={selectedScope === n.id}
					onclick={() => (selectedScope = n.id)}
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
				</tr>
			{/snippet}
		</DataTable>
	{/if}

	<!-- Join Tokens -->
	{#if tokens}
		<div class="sec-head sec-head-top"><SectionLabel>Swarm Join Tokens</SectionLabel></div>
		<Card padding="0">
			<div class="token-row">
				<div class="token-label">Worker</div>
				<div class="token-body">
					<code class="token-val">{showWorker ? tokens.worker : '••••••••••••••••••••••••••••••••'}</code>
					<div class="token-actions">
						<Button variant="secondary" size="sm" onclick={() => (showWorker = !showWorker)}>{showWorker ? 'Hide' : 'Show'}</Button>
						<Button variant="secondary" size="sm" onclick={() => copyText(tokens!.worker, 'worker')}>{copiedWorker ? 'Copied!' : 'Copy'}</Button>
					</div>
				</div>
			</div>
			<div class="token-divider"></div>
			<div class="token-row">
				<div class="token-label">Manager</div>
				<div class="token-body">
					<code class="token-val">{showManager ? tokens.manager : '••••••••••••••••••••••••••••••••'}</code>
					<div class="token-actions">
						<Button variant="secondary" size="sm" onclick={() => (showManager = !showManager)}>{showManager ? 'Hide' : 'Show'}</Button>
						<Button variant="secondary" size="sm" onclick={() => copyText(tokens!.manager, 'manager')}>{copiedManager ? 'Copied!' : 'Copy'}</Button>
					</div>
				</div>
			</div>
		</Card>
	{/if}
</div>

<style>
	.page-wrap { max-width: 980px; margin: 0 auto; padding: 40px 36px; width: 100%; min-width: 0; }

	.hdr-status { display: flex; align-items: center; gap: 6px; }
	.conn-dot { display: inline-block; width: 7px; height: 7px; border-radius: 50%; background: var(--text-dim); flex-shrink: 0; }
	.conn-dot.conn-ok { background: var(--accent-green); box-shadow: 0 0 0 2px var(--accent-green-muted); }
	.conn-dot.conn-err { background: var(--accent-red); }
	.conn-label { font-size: 11.5px; color: var(--text-muted); }

	.sec-head { display: flex; align-items: center; gap: 8px; margin-bottom: 10px; }
	.sec-head-between { justify-content: space-between; flex-wrap: wrap; }
	.sec-head-left { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
	.sec-head :global(.ui-section-label) { margin-bottom: 0; }
	.sec-head-top { margin-top: 28px; }
	.alert-gap { margin-bottom: 10px; }

	.scope-tabs { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; margin-bottom: 14px; }
	.scope-pill {
		display: inline-flex;
		align-items: center;
		gap: 7px;
		padding: 6px 14px;
		border-radius: var(--radius-full);
		border: 1px solid var(--border);
		background: var(--bg-surface);
		color: var(--text-secondary);
		font-size: 12px;
		font-weight: 500;
		cursor: pointer;
		transition:
			border-color var(--transition-fast),
			background var(--transition-fast),
			color var(--transition-fast),
			transform var(--spring-fast);
	}
	.scope-pill:hover { background: var(--md-sys-color-surface-container-high); color: var(--text-primary); }
	.scope-pill:active { transform: scale(0.97); }
	.scope-pill.scope-active {
		border-color: transparent;
		background: var(--md-sys-color-secondary-container);
		color: var(--md-sys-color-on-secondary-container);
		font-weight: 700;
	}
	.pill-dot { width: 6px; height: 6px; border-radius: 50%; background: var(--text-dim); flex-shrink: 0; }
	.pill-dot.pill-live { background: var(--accent-green); }
	.pill-dot.pill-wait { background: var(--accent-yellow); }
	.pill-role { font-size: 10px; text-transform: uppercase; letter-spacing: 0.03em; opacity: 0.72; }

	.metrics-grid-top { margin-top: 12px; }
	.node-row-clickable { cursor: pointer; }
	.node-row-selected { background: var(--bg-elevated); }
	.node-sub { font-size: 11px; }

	.skel-stack { display: flex; flex-direction: column; gap: 8px; margin-bottom: 8px; }

	.metrics-grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(210px, 1fr)); gap: 14px; margin-bottom: 8px; }
	.metric-card {
		display: flex;
		flex-direction: column;
		background: var(--bg-surface);
		border: 1px solid var(--border);
		border-radius: var(--radius-lg);
		overflow: hidden;
	}
	.metric-card :global(.ui-stat-card) { border: none; border-radius: 0; }
	.metric-foot {
		background: var(--md-sys-color-surface-container-low);
		border-top: 1px solid var(--md-sys-color-outline-variant, var(--border));
		padding: 10px 18px 12px;
		display: flex;
		flex-direction: column;
		gap: 6px;
	}
	.metric-foot-text { padding-top: 11px; }
	.metric-sub { font-size: 11px; color: var(--text-muted); }

	.disk-row { display: flex; align-items: center; gap: 12px; padding: 10px 0; border-bottom: 1px solid var(--border); }
	.disk-row:last-child { border-bottom: none; }
	.disk-mount { flex: 1.5; font-size: 12px; min-width: 0; overflow-wrap: anywhere; }
	.disk-bar { flex: 3; min-width: 60px; }
	.disk-pct { flex: 1; text-align: right; }
	.disk-size { flex: 1.5; text-align: right; font-size: 11.5px; white-space: nowrap; }

	.net-wrap { background: var(--bg-surface); border: 1px solid var(--border); border-radius: var(--radius-lg); overflow: hidden; margin-bottom: 8px; }
	.net-scroll { overflow-x: auto; }
	.net-table { width: 100%; border-collapse: collapse; font-size: 12.5px; }
	.net-table thead th { text-align: left; padding: 9px 16px; background: var(--bg-elevated); border-bottom: 1px solid var(--border); font-size: 10.5px; font-weight: 700; color: var(--text-dim); white-space: nowrap; }
	.net-table tbody td { padding: 10px 16px; border-bottom: 1px solid var(--border); }
	.net-table tbody tr:last-child td { border-bottom: none; }
	.net-table tbody tr:hover { background: var(--bg-hover); }

	.mono { font-family: var(--font-mono); color: var(--text-primary); }
	.muted { color: var(--text-muted); }
	.cell { color: var(--text-secondary); }
	.res-val { font-size: 12px; font-weight: 600; font-family: var(--font-mono); color: var(--text-primary); }

	.token-row { padding: 14px 16px; display: flex; flex-direction: column; gap: 8px; }
	.token-divider { height: 1px; background: var(--border); }
	.token-label { font-size: 11px; font-weight: 700; color: var(--text-muted); }
	.token-body { display: flex; align-items: center; gap: 10px; flex-wrap: wrap; }
	.token-val { font-size: 11.5px; font-family: var(--font-mono); color: var(--text-secondary); background: var(--bg-elevated); padding: 4px 8px; border-radius: var(--radius-sm); word-break: break-all; flex: 1; border: 1px solid var(--border); }
	.token-actions { display: flex; gap: 6px; }

	@media (max-width: 768px) {
		.page-wrap { padding: 20px 14px; }
	}
	@media (max-width: 640px) {
		.page-wrap { padding: 16px 12px; }
		.metrics-grid { grid-template-columns: 1fr 1fr; }
		.disk-row { flex-wrap: wrap; gap: 6px; }
		.token-body { flex-direction: column; align-items: flex-start; }
		.token-val { width: 100%; }
	}
</style>
