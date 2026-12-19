<script lang="ts">
	import { onMount, onDestroy } from 'svelte';
	import { page } from '$app/state';
	import { api } from '$lib/api/client';
	import { Cpu, MemoryStick, ArrowRightLeft, Clock, HardDrive, Server, RefreshCw, Network, FolderKanban, Layers, Box, ChevronRight } from '@lucide/svelte';
	import {
		SectionLabel,
		StatCard,
		ProgressBar,
		Badge,
		Card,
		Button,
		InlineAlert,
		Skeleton,
		StatusDot
	} from '$lib/components/ui';

	interface DiskInfo { mount: string; total_gb: number; used_gb: number; used_pct: number; }
	interface NetInfo  { iface: string; rx_bytes: number; tx_bytes: number; }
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
		memory_used_pct: number | null;
		swap_total_mb: number | null;
		swap_used_mb: number | null;
		uptime_secs: number | null;
		disks: DiskInfo[];
		networks: NetInfo[];
		agent_task_state?: string | null;
		agent_task_error?: string | null;
	}
	interface ClusterMetricsSummary {
		total_nodes: number;
		live_nodes: number;
		cpu_cores: number;
		cpu_usage_pct: number;
		memory_total_mb: number;
		memory_used_mb: number;
		memory_used_pct: number;
		disk_total_gb: number;
		disk_used_gb: number;
		disk_used_pct: number;
	}
	interface SystemInfo {
		cpu_usage_pct: number;
		memory_total_mb: number;
		memory_used_mb: number;
		memory_used_pct: number;
		swap_total_mb: number;
		swap_used_mb: number;
		uptime_secs: number;
		disks: DiskInfo[];
		networks: NetInfo[];
		cluster?: ClusterMetricsSummary;
		nodes?: NodeMetricsSnapshot[];
	}
	interface CoreContainerUsage {
		id: string;
		name: string;
		image: string;
		state: string;
		status: string;
		cpu_pct: number;
		cpu_host_pct: number;
		mem_used_mb: number;
		mem_limit_mb: number;
		mem_pct: number;
		blkio_read_bytes: number;
		blkio_write_bytes: number;
	}
	interface ServiceResourceUsage {
		service_id: string;
		service_name: string;
		service_slug: string;
		service_type: string;
		project_id: string;
		project_name: string;
		project_slug: string;
		org_id: string;
		org_name: string;
		org_slug: string;
		container_count: number;
		cpu_limit?: number | null;
		cpu_pct: number;
		cpu_host_pct: number;
		mem_used_mb: number;
		mem_limit_mb: number;
		mem_pct: number;
		blkio_read_bytes: number;
		blkio_write_bytes: number;
	}
	interface ProjectResourceUsage {
		project_id: string;
		project_name: string;
		project_slug: string;
		org_id: string;
		org_name: string;
		org_slug: string;
		service_count: number;
		container_count: number;
		cpu_pct: number;
		cpu_host_pct: number;
		mem_used_mb: number;
		top_service_name: string | null;
		services: ServiceResourceUsage[];
	}
	interface ResourceBreakdownTotals {
		apps_cpu_pct: number;
		apps_cpu_host_pct: number;
		apps_mem_used_mb: number;
		apps_container_count: number;
		core_cpu_pct: number;
		core_cpu_host_pct: number;
		core_mem_used_mb: number;
		core_container_count: number;
		other_cpu_pct: number;
		other_cpu_host_pct: number;
		other_mem_used_mb: number;
		other_container_count: number;
		total_cpu_pct: number;
		total_cpu_host_pct: number;
		total_mem_used_mb: number;
		total_container_count: number;
	}
	interface ResourceBreakdownResponse {
		sampled_at: string;
		host_cpu_cores: number;
		totals: ResourceBreakdownTotals;
		core_services: CoreContainerUsage[];
		projects: ProjectResourceUsage[];
		services: ServiceResourceUsage[];
		other_containers: CoreContainerUsage[];
	}

	let sysInfo = $state<SystemInfo | null>(null);
	let sysError = $state('');
	let sysLoading = $state(true);
	let connected = $state(false);

	let breakdown = $state<ResourceBreakdownResponse | null>(null);
	let breakdownLoading = $state(true);
	let breakdownRefreshing = $state(false);
	let breakdownError = $state('');
	let sortBy = $state<'cpu' | 'memory'>('cpu');
	let expandedProjects = $state(new Set<string>());

	let initialNodeParam = $derived(page.url.searchParams.get('node') ?? '');
	let selectedScope = $state<string>('cluster');
	let scopeInitialized = $state(false);
	let reconcilingAgent = $state(false);
	let reconcileMsg = $state('');
	let reconcileErr = $state('');

	let es: EventSource | null = null;
	let breakdownTimer: ReturnType<typeof setInterval> | null = null;

	$effect(() => {
		if (initialNodeParam && sysInfo?.nodes?.some((n) => n.node_id === initialNodeParam)) {
			selectedScope = initialNodeParam;
			scopeInitialized = true;
		}
	});

	function openStream() {
		if (es) { es.close(); es = null; }
		sysError = '';
		connected = false;

		const source = new EventSource('/api/admin/system/stream');
		source.onopen = () => { connected = true; sysError = ''; };
		function applyFrame(raw: string) {
			try {
				const parsed = JSON.parse(raw) as SystemInfo;
				sysInfo = parsed;
				if (!scopeInitialized && parsed.nodes && parsed.nodes.length > 0) {
					if (initialNodeParam && parsed.nodes.some((n) => n.node_id === initialNodeParam)) {
						selectedScope = initialNodeParam;
					} else {
						selectedScope = parsed.nodes.length > 1 ? 'cluster' : parsed.nodes[0].node_id;
					}
					scopeInitialized = true;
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
			if (!sysInfo) {
				sysError = 'Unable to connect to metrics stream — retrying…';
				sysLoading = false;
			}
		};
		es = source;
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

	function fmtUptime(s: number): string {
		const d = Math.floor(s / 86400);
		const h = Math.floor((s % 86400) / 3600);
		const m = Math.floor((s % 3600) / 60);
		return d > 0 ? `${d}d ${h}h` : h > 0 ? `${h}h ${m}m` : `${m}m`;
	}
	function fmtBytes(b: number): string {
		if (b < 1024) return `${b} B`;
		if (b < 1048576) return `${(b / 1024).toFixed(1)} KB`;
		if (b < 1073741824) return `${(b / 1048576).toFixed(1)} MB`;
		return `${(b / 1073741824).toFixed(2)} GB`;
	}
	function fmtMemMb(mb: number): string {
		if (mb >= 1024) return `${(mb / 1024).toFixed(1)} GB`;
		return `${mb.toFixed(0)} MB`;
	}
	function barTone(pct: number): 'red' | 'yellow' | 'green' {
		if (pct > 85) return 'red';
		if (pct > 65) return 'yellow';
		return 'green';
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

	async function loadBreakdown(manual = false) {
		if (manual) breakdownRefreshing = true;
		try {
			const r = await api.get<ResourceBreakdownResponse>('/admin/system/resource-breakdown');
			if (r.data) {
				breakdown = r.data;
				breakdownError = '';
			} else if (r.error) {
				breakdownError = r.error.message ?? 'Failed to load resource breakdown';
			}
		} catch (e: unknown) {
			breakdownError = e instanceof Error ? e.message : 'Failed to load resource breakdown';
		} finally {
			breakdownLoading = false;
			breakdownRefreshing = false;
		}
	}

	function toggleProjectExpand(projectId: string) {
		const next = new Set(expandedProjects);
		if (next.has(projectId)) next.delete(projectId);
		else next.add(projectId);
		expandedProjects = next;
	}

	let sortedProjects = $derived.by(() => {
		if (!breakdown) return [];
		const list = breakdown.projects.map((p) => ({
			...p,
			services: [...p.services].sort((a, b) =>
				sortBy === 'cpu'
					? b.cpu_pct - a.cpu_pct || b.mem_used_mb - a.mem_used_mb
					: b.mem_used_mb - a.mem_used_mb || b.cpu_pct - a.cpu_pct
			)
		}));
		return list.sort((a, b) =>
			sortBy === 'cpu'
				? b.cpu_pct - a.cpu_pct || b.mem_used_mb - a.mem_used_mb
				: b.mem_used_mb - a.mem_used_mb || b.cpu_pct - a.cpu_pct
		);
	});

	let sortedServices = $derived.by(() => {
		if (!breakdown) return [];
		return [...breakdown.services].sort((a, b) =>
			sortBy === 'cpu'
				? b.cpu_pct - a.cpu_pct || b.mem_used_mb - a.mem_used_mb
				: b.mem_used_mb - a.mem_used_mb || b.cpu_pct - a.cpu_pct
		);
	});

	let sortedCoreServices = $derived.by(() => {
		if (!breakdown) return [];
		return [...breakdown.core_services].sort((a, b) =>
			sortBy === 'cpu'
				? b.cpu_pct - a.cpu_pct || b.mem_used_mb - a.mem_used_mb
				: b.mem_used_mb - a.mem_used_mb || b.cpu_pct - a.cpu_pct
		);
	});

	let sortedOtherContainers = $derived.by(() => {
		if (!breakdown) return [];
		return [...breakdown.other_containers].sort((a, b) =>
			sortBy === 'cpu'
				? b.cpu_pct - a.cpu_pct || b.mem_used_mb - a.mem_used_mb
				: b.mem_used_mb - a.mem_used_mb || b.cpu_pct - a.cpu_pct
		);
	});

	let hostOverheadCpuPct = $derived.by(() => {
		if (!breakdown) return 0;
		const hostCpu = sysInfo?.cpu_usage_pct ?? 0;
		const attributed = breakdown.totals.apps_cpu_host_pct + breakdown.totals.core_cpu_host_pct;
		return Math.max(0, hostCpu - attributed);
	});

	function fmtCores(cpuPct: number): string {
		const cores = Math.max(0, cpuPct) / 100;
		if (cores > 0 && cores < 0.01) return '<0.01 vCPU';
		return `${cores.toFixed(2)} vCPU`;
	}

	onMount(() => {
		openStream();
		loadBreakdown();
		breakdownTimer = setInterval(() => loadBreakdown(), 10000);
	});
	onDestroy(() => {
		if (es) { es.close(); es = null; }
		if (breakdownTimer) { clearInterval(breakdownTimer); breakdownTimer = null; }
	});
</script>

<div class="metrics-page">
	<div class="sec-head">
		<div class="sec-head-left">
			<SectionLabel>
				{selectedScope === 'cluster' && streamNodes.length > 1 ? 'Cluster Telemetry' : 'Host Telemetry'}
			</SectionLabel>
			{#if selectedNode}
				<Badge tone={selectedNode.role === 'manager' ? 'blue' : 'neutral'}>{selectedNode.hostname}</Badge>
				{#if !selectedNode.live}
					<Badge tone="yellow">Waiting for agent</Badge>
				{/if}
			{:else if sysInfo?.cluster && streamNodes.length > 1}
				<Badge tone="neutral">{sysInfo.cluster.live_nodes}/{sysInfo.cluster.total_nodes} nodes live</Badge>
			{/if}
		</div>
		<div class="sec-head-right">
			{#if hasUnreportedReadyNodes}
				<Button variant="secondary" size="sm" onclick={reconcileMetricsAgent} disabled={reconcilingAgent}>
					<RefreshCw size={12} />
					{reconcilingAgent ? 'Syncing…' : 'Sync Metrics Agent'}
				</Button>
			{/if}
			<div class="hdr-status">
				<span class="conn-dot" class:conn-ok={connected} class:conn-err={!connected && !sysLoading}></span>
				<span class="conn-label">{connected ? 'Live' : sysLoading ? 'Connecting…' : 'Disconnected'}</span>
			</div>
		</div>
	</div>

	{#if reconcileMsg}
		<InlineAlert tone="success">{reconcileMsg}</InlineAlert>
	{/if}
	{#if reconcileErr}
		<InlineAlert tone="error">{reconcileErr}</InlineAlert>
	{/if}

	{#if streamNodes.length > 1}
		<div class="scope-tabs" role="tablist" aria-label="Metrics scope">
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
			{#each [0, 1, 2, 3] as _}
				<Skeleton variant="card" height="128px" />
			{/each}
		</div>
	{:else if sysInfo}
		{#if selectedScope === 'cluster' && sysInfo.cluster && streamNodes.length > 1}
			{@const cl = sysInfo.cluster}
			<div class="metrics-grid">
				<div class="metric-card">
					<StatCard tone="blue" value="{cl.cpu_usage_pct.toFixed(1)}%" label="Cluster CPU">
						{#snippet icon()}<Cpu size={17} />{/snippet}
					</StatCard>
					<div class="metric-foot">
						<ProgressBar value={cl.cpu_usage_pct} tone={barTone(cl.cpu_usage_pct)} />
						<span class="metric-sub">{cl.cpu_cores} total cores · {cl.live_nodes}/{cl.total_nodes} live</span>
					</div>
				</div>
				<div class="metric-card">
					<StatCard tone="purple" value="{cl.memory_used_pct.toFixed(1)}%" label="Cluster Memory">
						{#snippet icon()}<MemoryStick size={17} />{/snippet}
					</StatCard>
					<div class="metric-foot">
						<ProgressBar value={cl.memory_used_pct} tone={barTone(cl.memory_used_pct)} />
						<span class="metric-sub">{fmtMemMb(cl.memory_used_mb)} / {fmtMemMb(cl.memory_total_mb)}</span>
					</div>
				</div>
				<div class="metric-card">
					<StatCard tone="yellow" value="{cl.disk_used_pct.toFixed(1)}%" label="Cluster Disk">
						{#snippet icon()}<HardDrive size={17} />{/snippet}
					</StatCard>
					<div class="metric-foot">
						<ProgressBar value={cl.disk_used_pct} tone={barTone(cl.disk_used_pct)} />
						<span class="metric-sub">{cl.disk_used_gb.toFixed(1)} / {cl.disk_total_gb.toFixed(1)} GB</span>
					</div>
				</div>
				<div class="metric-card">
					<StatCard tone="green" value="{cl.live_nodes} / {cl.total_nodes}" label="Reporting Nodes">
						{#snippet icon()}<Server size={17} />{/snippet}
					</StatCard>
					<div class="metric-foot metric-foot-text">
						<span class="metric-sub">Select any node pill above to drill down</span>
					</div>
				</div>
			</div>

			<div class="detail-grid">
				<section class="detail-sec">
					<div class="sec-head-left"><SectionLabel><HardDrive size={13} /> Host Disks</SectionLabel></div>
					<Card padding="none">
						{#each sysInfo.disks as d}
							<div class="disk-row">
								<span class="mono disk-mount">{d.mount}</span>
								<div class="disk-bar"><ProgressBar value={d.used_pct} tone={barTone(d.used_pct)} /></div>
								<span class="cell disk-pct">{d.used_pct.toFixed(1)}%</span>
								<span class="muted disk-size">{d.used_gb.toFixed(1)} / {d.total_gb.toFixed(1)} GB</span>
							</div>
						{/each}
					</Card>
				</section>

				<section class="detail-sec">
					<div class="sec-head-left"><SectionLabel><Network size={13} /> Network Interfaces</SectionLabel></div>
					<div class="net-wrap">
						<div class="net-scroll">
							<table class="net-table">
								<thead>
									<tr><th>Interface</th><th>RX Traffic</th><th>TX Traffic</th></tr>
								</thead>
								<tbody>
									{#each sysInfo.networks as n}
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
				</section>
			</div>
		{:else if selectedNode && !selectedNode.live}
			<InlineAlert tone="warning">
				<div>
					No live metrics received from <strong>{selectedNode.hostname}</strong> yet. Shipyard runs a global Swarm service (<code>shipyard-node-metrics</code>) on every node — click <strong>Sync Metrics Agent</strong> if this worker just joined.
					{#if selectedNode.agent_task_state}
						<div style="margin-top: 6px; font-size: 0.8125rem;">
							Agent task status: <code>{selectedNode.agent_task_state}</code>{#if selectedNode.agent_task_error} — <code>{selectedNode.agent_task_error}</code>{/if}
						</div>
					{/if}
				</div>
			</InlineAlert>
			<div class="metrics-grid">
				<div class="metric-card">
					<StatCard tone="blue" value={selectedNode.cpu_cores ? `${selectedNode.cpu_cores} cores` : '—'} label="CPU Capacity">
						{#snippet icon()}<Cpu size={17} />{/snippet}
					</StatCard>
					<div class="metric-foot metric-foot-text">
						<span class="metric-sub">Reported by Docker Swarm</span>
					</div>
				</div>
				<div class="metric-card">
					<StatCard tone="purple" value={selectedNode.memory_total_mb ? fmtMemMb(selectedNode.memory_total_mb) : '—'} label="Memory Capacity">
						{#snippet icon()}<MemoryStick size={17} />{/snippet}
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
					networks: selectedNode.networks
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
					networks: sysInfo.networks
				}}
			<div class="metrics-grid">
				<div class="metric-card">
					<StatCard tone="blue" value="{view.cpu_usage_pct.toFixed(1)}%" label="CPU Usage">
						{#snippet icon()}<Cpu size={17} />{/snippet}
					</StatCard>
					<div class="metric-foot">
						<ProgressBar value={view.cpu_usage_pct} tone={barTone(view.cpu_usage_pct)} />
						<span class="metric-sub">{view.cpu_cores ? `${view.cpu_cores} cores · ` : ''}Updated live</span>
					</div>
				</div>
				<div class="metric-card">
					<StatCard tone="purple" value="{view.memory_used_pct.toFixed(1)}%" label="Memory">
						{#snippet icon()}<MemoryStick size={17} />{/snippet}
					</StatCard>
					<div class="metric-foot">
						<ProgressBar value={view.memory_used_pct} tone={barTone(view.memory_used_pct)} />
						<span class="metric-sub">{fmtMemMb(view.memory_used_mb)} / {fmtMemMb(view.memory_total_mb)}</span>
					</div>
				</div>
				{#if view.swap_total_mb > 0}
					{@const swapPct = view.swap_used_mb / Math.max(view.swap_total_mb, 1) * 100}
					<div class="metric-card">
						<StatCard tone="yellow" value="{swapPct.toFixed(1)}%" label="Swap">
							{#snippet icon()}<ArrowRightLeft size={17} />{/snippet}
						</StatCard>
						<div class="metric-foot">
							<ProgressBar value={swapPct} tone={barTone(swapPct)} />
							<span class="metric-sub">{view.swap_used_mb} / {view.swap_total_mb} MB</span>
						</div>
					</div>
				{/if}
				<div class="metric-card">
					<StatCard tone="green" value={fmtUptime(view.uptime_secs)} label="Uptime">
						{#snippet icon()}<Clock size={17} />{/snippet}
					</StatCard>
					<div class="metric-foot metric-foot-text">
						<span class="metric-sub">Node running time</span>
					</div>
				</div>
				{#if view.disks[0]}
					<div class="metric-card">
						<StatCard tone="blue" value="{view.disks[0].used_pct.toFixed(1)}%" label="Disk ({view.disks[0].mount})">
							{#snippet icon()}<HardDrive size={17} />{/snippet}
						</StatCard>
						<div class="metric-foot">
							<ProgressBar value={view.disks[0].used_pct} tone={barTone(view.disks[0].used_pct)} />
							<span class="metric-sub">{view.disks[0].used_gb.toFixed(1)} / {view.disks[0].total_gb.toFixed(1)} GB</span>
						</div>
					</div>
				{/if}
			</div>

			<div class="detail-grid">
				{#if view.disks.length > 0}
					<section class="detail-sec">
						<div class="sec-head-left"><SectionLabel><HardDrive size={13} /> Disk Mounts</SectionLabel></div>
						<Card padding="none">
							{#each view.disks as d}
								<div class="disk-row">
									<span class="mono disk-mount">{d.mount}</span>
									<div class="disk-bar"><ProgressBar value={d.used_pct} tone={barTone(d.used_pct)} /></div>
									<span class="cell disk-pct">{d.used_pct.toFixed(1)}%</span>
									<span class="muted disk-size">{d.used_gb.toFixed(1)} / {d.total_gb.toFixed(1)} GB</span>
								</div>
							{/each}
						</Card>
					</section>
				{/if}

				{#if view.networks.length > 0}
					<section class="detail-sec">
						<div class="sec-head-left"><SectionLabel><Network size={13} /> Network Interfaces</SectionLabel></div>
						<div class="net-wrap">
							<div class="net-scroll">
								<table class="net-table">
									<thead>
										<tr><th>Interface</th><th>RX Traffic</th><th>TX Traffic</th></tr>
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
					</section>
				{/if}
			</div>
		{/if}
	{:else if sysError}
		<InlineAlert tone="error">{sysError}</InlineAlert>
	{/if}

	<!-- Resource Usage Breakdown (Projects, Apps, Core Shipyard) -->
	<div class="breakdown-divider"></div>

	<section class="breakdown-sec">
		<div class="sec-head">
			<div class="sec-head-left">
				<SectionLabel><Layers size={13} /> Resource Usage Breakdown</SectionLabel>
				{#if breakdown}
					<Badge tone="neutral">{breakdown.host_cpu_cores} host cores</Badge>
					<Badge tone="neutral">{breakdown.totals.total_container_count} running containers</Badge>
				{/if}
			</div>
			<div class="sec-head-right">
				<div class="sort-pills" role="group" aria-label="Sort breakdown by">
					<button
						type="button"
						class="sort-pill"
						class:sort-active={sortBy === 'cpu'}
						onclick={() => (sortBy = 'cpu')}
					>
						Sort: CPU
					</button>
					<button
						type="button"
						class="sort-pill"
						class:sort-active={sortBy === 'memory'}
						onclick={() => (sortBy = 'memory')}
					>
						Sort: Memory
					</button>
				</div>
				<Button variant="secondary" size="sm" onclick={() => loadBreakdown(true)} disabled={breakdownRefreshing}>
					<RefreshCw size={12} />
					{breakdownRefreshing ? 'Sampling…' : 'Refresh'}
				</Button>
			</div>
		</div>

		{#if breakdownError}
			<InlineAlert tone="error">{breakdownError}</InlineAlert>
		{/if}

		{#if breakdownLoading}
			<div class="metrics-grid">
				{#each [0, 1, 2] as _}
					<Skeleton variant="card" height="120px" />
				{/each}
			</div>
		{:else if breakdown}
			{@const t = breakdown.totals}
			<div class="metrics-grid">
				<div class="metric-card">
					<StatCard tone="blue" value="{t.apps_cpu_host_pct.toFixed(1)}%" label="Projects & Apps (Host Share)">
						{#snippet icon()}<FolderKanban size={17} />{/snippet}
					</StatCard>
					<div class="metric-foot">
						<ProgressBar value={t.apps_cpu_host_pct} tone={barTone(t.apps_cpu_host_pct)} />
						<span class="metric-sub">{fmtCores(t.apps_cpu_pct)} · {fmtMemMb(t.apps_mem_used_mb)} RAM · {t.apps_container_count} containers</span>
					</div>
				</div>
				<div class="metric-card">
					<StatCard tone="green" value="{t.core_cpu_host_pct.toFixed(1)}%" label="Core Shipyard (Host Share)">
						{#snippet icon()}<Server size={17} />{/snippet}
					</StatCard>
					<div class="metric-foot">
						<ProgressBar value={t.core_cpu_host_pct} tone={barTone(t.core_cpu_host_pct)} />
						<span class="metric-sub">{fmtCores(t.core_cpu_pct)} · {fmtMemMb(t.core_mem_used_mb)} RAM · {t.core_container_count} containers</span>
					</div>
				</div>
				<div class="metric-card">
					<StatCard tone="yellow" value="{hostOverheadCpuPct.toFixed(1)}%" label="Other & Host Overhead">
						{#snippet icon()}<Box size={17} />{/snippet}
					</StatCard>
					<div class="metric-foot">
						<ProgressBar value={hostOverheadCpuPct} tone={barTone(hostOverheadCpuPct)} />
						<span class="metric-sub">
							{#if t.other_container_count > 0}
								{t.other_container_count} unmanaged ({t.other_cpu_host_pct.toFixed(1)}% host, {fmtMemMb(t.other_mem_used_mb)}) + OS
							{:else}
								Docker daemon, kernel & OS overhead
							{/if}
						</span>
					</div>
				</div>
			</div>

			<!-- Highest Usage Projects -->
			<div class="detail-sec">
				<div class="sec-head-left">
					<SectionLabel><FolderKanban size={13} /> Highest Usage Projects</SectionLabel>
					<Badge tone="neutral">{sortedProjects.length}</Badge>
				</div>
				<div class="net-wrap">
					<div class="net-scroll">
						<table class="net-table">
							<thead>
								<tr>
									<th>Project</th>
									<th>Org</th>
									<th>Apps</th>
									<th>CPU (Host % / vCPU)</th>
									<th>Memory</th>
									<th>Top App</th>
								</tr>
							</thead>
							<tbody>
								{#if sortedProjects.length === 0}
									<tr><td colspan="6" class="muted">No running project app containers on this host.</td></tr>
								{:else}
									{#each sortedProjects as proj (proj.project_id)}
										{@const isOpen = expandedProjects.has(proj.project_id)}
										<tr
											class="expandable-row"
											role="button"
											tabindex="0"
											onclick={() => toggleProjectExpand(proj.project_id)}
											onkeydown={(e) => e.key === 'Enter' && toggleProjectExpand(proj.project_id)}
										>
											<td>
												<span class="proj-name-cell">
													<ChevronRight size={13} class={isOpen ? 'exp-chev exp-chev-open' : 'exp-chev'} />
													<span class="mono">{proj.project_name}</span>
												</span>
											</td>
											<td class="cell">{proj.org_name}</td>
											<td class="cell">{proj.service_count} <span class="muted">({proj.container_count}c)</span></td>
											<td>
												<div class="cpu-bar-cell">
													<div class="cpu-bar-track"><ProgressBar value={proj.cpu_host_pct} tone={barTone(proj.cpu_host_pct)} /></div>
													<span class="mono res-val">{proj.cpu_host_pct.toFixed(1)}%</span>
													<span class="muted cpu-sub">({fmtCores(proj.cpu_pct)})</span>
												</div>
											</td>
											<td class="mono cell">{fmtMemMb(proj.mem_used_mb)}</td>
											<td class="mono cell">{proj.top_service_name ?? '—'}</td>
										</tr>
										{#if isOpen}
											{#each proj.services as child (child.service_id)}
												<tr class="child-row">
													<td class="child-indent">
														<span class="mono">{child.service_name}</span>
														<Badge tone="neutral">{child.service_type}</Badge>
													</td>
													<td class="muted">—</td>
													<td class="muted">{child.container_count} repl</td>
													<td>
														<div class="cpu-bar-cell">
															<div class="cpu-bar-track"><ProgressBar value={child.cpu_host_pct} tone={barTone(child.cpu_host_pct)} /></div>
															<span class="mono res-val">{child.cpu_host_pct.toFixed(1)}%</span>
															<span class="muted cpu-sub">({fmtCores(child.cpu_pct)}{#if child.cpu_limit != null && child.cpu_limit > 0} / {child.cpu_limit} vCPU limit{/if})</span>
														</div>
													</td>
													<td class="mono cell">{fmtMemMb(child.mem_used_mb)}</td>
													<td class="muted">R {fmtBytes(child.blkio_read_bytes)} / W {fmtBytes(child.blkio_write_bytes)}</td>
												</tr>
											{/each}
										{/if}
									{/each}
								{/if}
							</tbody>
						</table>
					</div>
				</div>
			</div>

			<!-- Highest Usage Apps / Services -->
			<div class="detail-sec">
				<div class="sec-head-left">
					<SectionLabel><Layers size={13} /> Highest Usage Apps & Services</SectionLabel>
					<Badge tone="neutral">{sortedServices.length}</Badge>
				</div>
				<div class="net-wrap">
					<div class="net-scroll">
						<table class="net-table">
							<thead>
								<tr>
									<th>App / Service</th>
									<th>Project / Org</th>
									<th>CPU (Host % / vCPU)</th>
									<th>Memory</th>
									<th>Disk I/O</th>
								</tr>
							</thead>
							<tbody>
								{#if sortedServices.length === 0}
									<tr><td colspan="5" class="muted">No running app containers on this host.</td></tr>
								{:else}
									{#each sortedServices as svc (svc.service_id)}
										<tr>
											<td>
												<div class="svc-cell">
													<span class="mono">{svc.service_name}</span>
													<Badge tone="neutral">{svc.service_type}</Badge>
													{#if svc.container_count > 1}
														<Badge tone="blue">{svc.container_count}× replicas</Badge>
													{/if}
												</div>
											</td>
											<td class="cell">{svc.project_name} <span class="muted">/ {svc.org_name}</span></td>
											<td>
												<div class="cpu-bar-cell">
													<div class="cpu-bar-track"><ProgressBar value={svc.cpu_host_pct} tone={barTone(svc.cpu_host_pct)} /></div>
													<span class="mono res-val">{svc.cpu_host_pct.toFixed(1)}%</span>
													<span class="muted cpu-sub">({fmtCores(svc.cpu_pct)}{#if svc.cpu_limit != null && svc.cpu_limit > 0} / {svc.cpu_limit} vCPU limit{/if})</span>
												</div>
											</td>
											<td class="mono cell">
												{fmtMemMb(svc.mem_used_mb)}
												{#if svc.mem_limit_mb > 0}<span class="muted"> / {fmtMemMb(svc.mem_limit_mb)}</span>{/if}
											</td>
											<td class="muted mono">R {fmtBytes(svc.blkio_read_bytes)} · W {fmtBytes(svc.blkio_write_bytes)}</td>
										</tr>
									{/each}
								{/if}
							</tbody>
						</table>
					</div>
				</div>
			</div>

			<!-- Core Shipyard Services -->
			<div class="detail-sec">
				<div class="sec-head-left">
					<SectionLabel><Server size={13} /> Core Shipyard Services</SectionLabel>
					<Badge tone="neutral">{sortedCoreServices.length}</Badge>
				</div>
				<div class="net-wrap">
					<div class="net-scroll">
						<table class="net-table">
							<thead>
								<tr>
									<th>Service</th>
									<th>State</th>
									<th>CPU (Host % / vCPU)</th>
									<th>Memory</th>
									<th>Status</th>
								</tr>
							</thead>
							<tbody>
								{#if sortedCoreServices.length === 0}
									<tr><td colspan="5" class="muted">No running core Shipyard containers detected.</td></tr>
								{:else}
									{#each sortedCoreServices as core (core.id)}
										<tr>
											<td class="mono">{core.name}</td>
											<td><StatusDot status={core.state === 'running' ? 'running' : 'stopped'} /> {core.state}</td>
											<td>
												<div class="cpu-bar-cell">
													<div class="cpu-bar-track"><ProgressBar value={core.cpu_host_pct} tone={barTone(core.cpu_host_pct)} /></div>
													<span class="mono res-val">{core.cpu_host_pct.toFixed(1)}%</span>
													<span class="muted cpu-sub">({fmtCores(core.cpu_pct)})</span>
												</div>
											</td>
											<td class="mono cell">
												{fmtMemMb(core.mem_used_mb)}
												{#if core.mem_limit_mb > 0}<span class="muted"> / {fmtMemMb(core.mem_limit_mb)}</span>{/if}
											</td>
											<td class="muted">{core.status}</td>
										</tr>
									{/each}
								{/if}
							</tbody>
						</table>
					</div>
				</div>
			</div>

			<!-- Other / Unmanaged Containers (only if present) -->
			{#if sortedOtherContainers.length > 0}
				<div class="detail-sec">
					<div class="sec-head-left">
						<SectionLabel><Box size={13} /> Other / Unmanaged Containers</SectionLabel>
						<Badge tone="neutral">{sortedOtherContainers.length}</Badge>
					</div>
					<div class="net-wrap">
						<div class="net-scroll">
							<table class="net-table">
								<thead>
									<tr>
										<th>Container</th>
										<th>Image</th>
										<th>CPU (Host % / vCPU)</th>
										<th>Memory</th>
										<th>Status</th>
									</tr>
								</thead>
								<tbody>
									{#each sortedOtherContainers as c (c.id)}
										<tr>
											<td class="mono">{c.name}</td>
											<td class="muted mono">{c.image}</td>
											<td>
												<div class="cpu-bar-cell">
													<div class="cpu-bar-track"><ProgressBar value={c.cpu_host_pct} tone={barTone(c.cpu_host_pct)} /></div>
													<span class="mono res-val">{c.cpu_host_pct.toFixed(1)}%</span>
													<span class="muted cpu-sub">({fmtCores(c.cpu_pct)})</span>
												</div>
											</td>
											<td class="mono cell">{fmtMemMb(c.mem_used_mb)}</td>
											<td class="muted">{c.status}</td>
										</tr>
									{/each}
								</tbody>
							</table>
						</div>
					</div>
				</div>
			{/if}
		{/if}
	</section>
</div>

<style>
	.metrics-page {
		width: 100%;
		min-width: 0;
		display: flex;
		flex-direction: column;
		gap: 18px;
	}
	.sec-head {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 12px;
		flex-wrap: wrap;
	}
	.sec-head-left { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
	.sec-head-right { display: flex; align-items: center; gap: 12px; }
	.sec-head :global(.ui-section-label),
	.sec-head-left :global(.ui-section-label) { margin-bottom: 0; }

	.hdr-status {
		display: inline-flex;
		align-items: center;
		gap: 6px;
		padding: 4px 10px;
		border-radius: var(--radius-sm);
		background: var(--bg-surface);
		border: 1px solid var(--border);
	}
	.conn-dot { display: inline-block; width: 7px; height: 7px; border-radius: 50%; background: var(--text-dim); flex-shrink: 0; }
	.conn-dot.conn-ok { background: var(--accent-green); box-shadow: 0 0 0 2px var(--accent-green-muted); }
	.conn-dot.conn-err { background: var(--accent-red); }
	.conn-label { font-size: 11.5px; font-weight: 600; color: var(--text-secondary); }

	.scope-tabs { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; }
	.scope-pill {
		display: inline-flex;
		align-items: center;
		gap: 7px;
		padding: 6px 14px;
		border-radius: var(--radius-md);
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

	.metrics-grid {
		display: grid;
		grid-template-columns: repeat(auto-fit, minmax(220px, 1fr));
		gap: 14px;
	}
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
		margin-top: auto;
	}
	.metric-foot-text { padding-top: 11px; }
	.metric-sub { font-size: 11px; color: var(--text-muted); }

	.detail-grid {
		display: grid;
		grid-template-columns: repeat(auto-fit, minmax(min(360px, 100%), 1fr));
		gap: 16px;
	}
	.detail-sec {
		display: flex;
		flex-direction: column;
		gap: 10px;
		min-width: 0;
	}

	.disk-row {
		display: flex;
		align-items: center;
		gap: 12px;
		padding: 12px 18px;
		border-bottom: 1px solid var(--border);
	}
	.disk-row:last-child { border-bottom: none; }
	.disk-mount { flex: 0 0 auto; min-width: 140px; max-width: 220px; font-size: 12px; overflow-wrap: anywhere; }
	.disk-bar { flex: 1; min-width: 80px; }
	.disk-pct { flex: 0 0 48px; text-align: right; font-variant-numeric: tabular-nums; }
	.disk-size { flex: 0 0 auto; text-align: right; font-size: 11.5px; white-space: nowrap; }

	.net-wrap {
		background: var(--bg-surface);
		border: 1px solid var(--border);
		border-radius: var(--radius-lg);
		overflow: hidden;
	}
	.net-scroll { overflow-x: auto; }
	.net-table { width: 100%; border-collapse: collapse; font-size: 12.5px; }
	.net-table thead th {
		text-align: left;
		padding: 10px 18px;
		background: var(--bg-elevated);
		border-bottom: 1px solid var(--border);
		font-size: 10.5px;
		font-weight: 700;
		color: var(--text-dim);
		white-space: nowrap;
	}
	.net-table tbody td { padding: 11px 18px; border-bottom: 1px solid var(--border); }
	.net-table tbody tr:last-child td { border-bottom: none; }
	.net-table tbody tr:hover { background: var(--bg-hover); }

	.mono { font-family: var(--font-mono); color: var(--text-primary); }
	.muted { color: var(--text-muted); }
	.cell { color: var(--text-secondary); }

	.breakdown-divider {
		height: 1px;
		background: var(--border);
		margin: 8px 0 4px;
	}
	.breakdown-sec {
		display: flex;
		flex-direction: column;
		gap: 16px;
	}
	.sort-pills {
		display: inline-flex;
		gap: 4px;
	}
	.sort-pill {
		padding: 5px 10px;
		border-radius: var(--radius-md);
		border: 1px solid var(--border);
		background: var(--bg-surface);
		color: var(--text-secondary);
		font-size: 11.5px;
		font-weight: 500;
		cursor: pointer;
	}
	.sort-pill:hover { color: var(--text-primary); }
	.sort-pill.sort-active {
		border-color: transparent;
		background: var(--md-sys-color-secondary-container);
		color: var(--md-sys-color-on-secondary-container);
		font-weight: 700;
	}
	.expandable-row { cursor: pointer; }
	.proj-name-cell { display: inline-flex; align-items: center; gap: 6px; }
	:global(.exp-chev) { color: var(--text-dim); transition: transform 0.15s; flex-shrink: 0; }
	:global(.exp-chev-open) { transform: rotate(90deg); }
	.child-row td { background: var(--bg-elevated); font-size: 12px; }
	.child-indent { padding-left: 34px !important; display: flex; align-items: center; gap: 8px; }
	.svc-cell { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; }
	.cpu-bar-cell { display: flex; align-items: center; gap: 8px; min-width: 170px; }
	.cpu-bar-track { width: 64px; flex-shrink: 0; }
	.res-val { font-size: 12px; font-weight: 600; font-variant-numeric: tabular-nums; }
	.cpu-sub { font-size: 11px; white-space: nowrap; }

	@media (max-width: 640px) {
		.metrics-grid { grid-template-columns: 1fr 1fr; }
		.detail-grid { grid-template-columns: 1fr; }
		.disk-row { flex-wrap: wrap; gap: 6px; padding: 10px 14px; }
		.disk-mount { min-width: 0; max-width: none; flex: 1 1 100%; }
	}
	@media (max-width: 480px) {
		.metrics-grid { grid-template-columns: 1fr; }
	}
</style>
