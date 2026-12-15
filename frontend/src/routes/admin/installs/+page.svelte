<script lang="ts">
	import { onMount } from 'svelte';
	import { api } from '$lib/api/client';
	import type {
		InstallAnalyticsSummary,
		InstallEventRow,
		InstallEventType,
		InstallEventStatus
	} from '$lib/api/types';
	import {
		Download,
		Server,
		AlertTriangle,
		RefreshCw,
		RotateCcw
	} from '@lucide/svelte';
	import {
		PageHeader,
		StatCard,
		SectionLabel,
		Card,
		Badge,
		Button,
		DataTable,
		Skeleton,
		InlineAlert
	} from '$lib/components/ui';

	let days = $state<number>(30);
	let summary = $state<InstallAnalyticsSummary | null>(null);
	let loadingSummary = $state(true);
	let summaryError = $state<string | null>(null);

	let typeFilter = $state<string>('');
	let statusFilter = $state<string>('');
	let refreshNonce = $state(0);

	async function loadSummary() {
		loadingSummary = true;
		summaryError = null;
		const res = await api.getAdminInstallSummary({ days: days === 0 ? undefined : days });
		if (res.data) summary = res.data;
		else summaryError = res.error?.message ?? 'Failed to load install analytics';
		loadingSummary = false;
	}

	onMount(() => {
		loadSummary();
	});

	function selectWindow(nextDays: number) {
		days = nextDays;
		loadSummary();
	}

	function refreshAll() {
		loadSummary();
		refreshNonce += 1;
	}

	async function fetchEvents(params: { page: number; pageSize: number; search: string }) {
		const res = await api.getAdminInstallEvents({
			page: params.page,
			limit: params.pageSize,
			install_type: typeFilter || undefined,
			status: statusFilter || undefined
		});
		if (!res.data) throw new Error(res.error?.message ?? 'Failed to load install events');
		return { rows: res.data.items, total: res.data.total };
	}

	function typeLabel(t: InstallEventType): string {
		switch (t) {
			case 'fresh_install':
				return 'Fresh Install';
			case 'reinstall':
				return 'Reinstall';
			case 'worker_install':
				return 'Worker Install';
		}
	}

	function typeTone(t: InstallEventType): 'blue' | 'yellow' | 'neutral' {
		switch (t) {
			case 'fresh_install':
				return 'blue';
			case 'reinstall':
				return 'yellow';
			case 'worker_install':
				return 'neutral';
		}
	}

	function statusTone(s: InstallEventStatus): 'green' | 'red' | 'neutral' {
		switch (s) {
			case 'succeeded':
				return 'green';
			case 'failed':
				return 'red';
			default:
				return 'neutral';
		}
	}

	let maxDaily = $derived(
		summary
			? Math.max(
					1,
					...summary.daily.map(
						(d) => d.fresh_installs + d.reinstalls + d.worker_installs + d.failed_installs
					)
				)
			: 1
	);

	let tableKey = $derived(`${typeFilter}|${statusFilter}|${refreshNonce}`);
</script>

<PageHeader
	title="Install Analytics"
	subtitle="Anonymous telemetry from Shipyard and worker install scripts."
>
	{#snippet actions()}
		<div class="window-pills">
			{#each [
				{ label: '7d', value: 7 },
				{ label: '30d', value: 30 },
				{ label: '90d', value: 90 },
				{ label: 'All time', value: 0 }
			] as opt}
				<button
					type="button"
					class="pill"
					class:pill-active={days === opt.value}
					onclick={() => selectWindow(opt.value)}
				>
					{opt.label}
				</button>
			{/each}
			<Button variant="ghost" size="sm" onclick={refreshAll}>
				<RefreshCw size={13} />
				Refresh
			</Button>
		</div>
	{/snippet}
</PageHeader>

{#if loadingSummary}
	<div class="stat-grid">
		{#each Array(4) as _}
			<Skeleton variant="card" height="96px" />
		{/each}
	</div>
{:else if summaryError}
	<InlineAlert tone="error">{summaryError}</InlineAlert>
{:else if summary}
	<div class="stat-grid">
		<StatCard tone="green" value={summary.fresh_installs} label="Fresh Installs">
			{#snippet icon()}<Download size={16} />{/snippet}
		</StatCard>
		<StatCard tone="blue" value={summary.worker_installs} label="Worker Installs">
			{#snippet icon()}<Server size={16} />{/snippet}
		</StatCard>
		<StatCard tone="red" value={summary.failed_installs} label="Failed Installs">
			{#snippet icon()}<AlertTriangle size={16} />{/snippet}
		</StatCard>
		<StatCard tone="yellow" value={summary.reinstalls} label="Reinstalls">
			{#snippet icon()}<RotateCcw size={16} />{/snippet}
		</StatCard>
	</div>

	<div class="section-spacer"></div>

	<section>
		<SectionLabel>Daily Installs ({summary.daily.length} days)</SectionLabel>
		<Card>
			<div class="daily-legend">
				<span class="legend-item"><span class="dot dot-fresh"></span>Fresh</span>
				<span class="legend-item"><span class="dot dot-worker"></span>Worker</span>
				<span class="legend-item"><span class="dot dot-reinstall"></span>Reinstall</span>
				<span class="legend-item"><span class="dot dot-failed"></span>Failed</span>
			</div>
			<div class="daily-chart" role="img" aria-label="Daily install counts">
				{#each summary.daily as day}
					{@const total =
						day.fresh_installs + day.reinstalls + day.worker_installs + day.failed_installs}
					<div
						class="bar-col"
						title="{day.date}: {day.fresh_installs} fresh, {day.worker_installs} worker, {day.reinstalls} reinstall, {day.failed_installs} failed"
					>
						<div class="bar-stack" style="height: {Math.max(total > 0 ? 6 : 2, (total / maxDaily) * 100)}%">
							{#if day.failed_installs > 0}
								<div
									class="seg seg-failed"
									style="flex-grow: {day.failed_installs}"
								></div>
							{/if}
							{#if day.reinstalls > 0}
								<div
									class="seg seg-reinstall"
									style="flex-grow: {day.reinstalls}"
								></div>
							{/if}
							{#if day.worker_installs > 0}
								<div
									class="seg seg-worker"
									style="flex-grow: {day.worker_installs}"
								></div>
							{/if}
							{#if day.fresh_installs > 0}
								<div
									class="seg seg-fresh"
									style="flex-grow: {day.fresh_installs}"
								></div>
							{/if}
						</div>
					</div>
				{/each}
			</div>
			<div class="daily-axis">
				<span>{summary.daily[0]?.date ?? ''}</span>
				<span>{summary.daily[summary.daily.length - 1]?.date ?? ''}</span>
			</div>
		</Card>
	</section>

	<div class="section-spacer"></div>

	<div class="breakdown-grid">
		<Card>
			<div class="card-title">By Operating System</div>
			{#if summary.by_os.length === 0}
				<div class="muted-empty">No data yet.</div>
			{:else}
				<ul class="breakdown-list">
					{#each summary.by_os as item}
						<li>
							<span class="mono">{item.label}</span>
							<span class="count">{item.count}</span>
						</li>
					{/each}
				</ul>
			{/if}
		</Card>

		<Card>
			<div class="card-title">By Shipyard Version</div>
			{#if summary.by_version.length === 0}
				<div class="muted-empty">No data yet.</div>
			{:else}
				<ul class="breakdown-list">
					{#each summary.by_version as item}
						<li>
							<span class="mono">{item.label}</span>
							<span class="count">{item.count}</span>
						</li>
					{/each}
				</ul>
			{/if}
		</Card>

		<Card>
			<div class="card-title">Top Failed Steps</div>
			{#if summary.by_failed_step.length === 0}
				<div class="muted-empty">No failures recorded.</div>
			{:else}
				<ul class="breakdown-list">
					{#each summary.by_failed_step as item}
						<li>
							<span class="step-label">{item.label}</span>
							<span class="count count-red">{item.count}</span>
						</li>
					{/each}
				</ul>
			{/if}
		</Card>
	</div>
{/if}

<div class="section-spacer"></div>

<section>
	<div class="events-header">
		<SectionLabel>Recent Install Events</SectionLabel>
		<div class="filters">
			<select class="filter-select" bind:value={typeFilter} aria-label="Filter by install type">
				<option value="">All types</option>
				<option value="fresh_install">Fresh Install</option>
				<option value="worker_install">Worker Install</option>
				<option value="reinstall">Reinstall</option>
			</select>
			<select class="filter-select" bind:value={statusFilter} aria-label="Filter by status">
				<option value="">All statuses</option>
				<option value="succeeded">Succeeded</option>
				<option value="failed">Failed</option>
			</select>
		</div>
	</div>

	{#key tableKey}
		<DataTable
			fetchPage={fetchEvents}
			rowKey={(ev: InstallEventRow) => ev.id}
			searchable={false}
			columns={[
				{ key: 'install_type', label: 'Type', width: '15%' },
				{ key: 'status', label: 'Status', width: '11%' },
				{ key: 'version', label: 'Version', width: '11%' },
				{ key: 'os', label: 'OS / Arch', width: '18%' },
				{ key: 'step', label: 'Step / Error', width: '27%' },
				{ key: 'created_at', label: 'Time', width: '18%' }
			]}
			emptyMessage="No install events recorded yet."
		>
			{#snippet row(ev: InstallEventRow)}
				<tr>
					<td>
						<Badge tone={typeTone(ev.install_type)}>{typeLabel(ev.install_type)}</Badge>
					</td>
					<td>
						<Badge tone={statusTone(ev.status)}>{ev.status}</Badge>
					</td>
					<td class="mono">{ev.version ?? '—'}</td>
					<td class="mono trunc">
						{ev.os_id ?? 'unknown'}{ev.os_version ? ` ${ev.os_version}` : ''}{ev.arch ? ` (${ev.arch})` : ''}
					</td>
					<td class="trunc">
						{#if ev.status === 'failed'}
							<span class="err-text" title={ev.error_message ?? ev.step ?? ''}>
								{ev.step ?? 'unknown'}{ev.exit_code !== null ? ` (exit ${ev.exit_code})` : ''}{ev.error_message ? ` — ${ev.error_message}` : ''}
							</span>
						{:else}
							<span class="muted">{ev.step ?? 'completed'}</span>
						{/if}
					</td>
					<td class="time-cell">{new Date(ev.created_at).toLocaleString()}</td>
				</tr>
			{/snippet}
		</DataTable>
	{/key}
</section>

<style>
	.window-pills {
		display: flex;
		align-items: center;
		gap: 6px;
		flex-wrap: wrap;
	}
	.pill {
		padding: 5px 10px;
		font-size: 12px;
		font-weight: 500;
		color: var(--text-secondary);
		background: var(--bg-surface);
		border: 1px solid var(--border);
		border-radius: var(--radius-md);
		cursor: pointer;
		transition: border-color var(--transition-fast), color var(--transition-fast), background var(--transition-fast);
	}
	.pill:hover {
		border-color: var(--accent);
		color: var(--text-primary);
	}
	.pill-active {
		background: var(--accent-muted);
		border-color: var(--accent);
		color: var(--accent);
	}

	.stat-grid {
		display: grid;
		grid-template-columns: repeat(auto-fill, minmax(200px, 1fr));
		gap: 12px;
	}

	.section-spacer {
		height: 24px;
	}

	.daily-legend {
		display: flex;
		gap: 16px;
		font-size: 11.5px;
		color: var(--text-muted);
		margin-bottom: 12px;
	}
	.legend-item {
		display: inline-flex;
		align-items: center;
		gap: 6px;
	}
	.dot {
		width: 8px;
		height: 8px;
		border-radius: 2px;
		display: inline-block;
	}
	.dot-fresh, .seg-fresh { background: var(--accent-green-text, #22c55e); }
	.dot-worker, .seg-worker { background: var(--accent-blue-text, #3b82f6); }
	.dot-reinstall, .seg-reinstall { background: var(--accent-yellow-text, #eab308); }
	.dot-failed, .seg-failed { background: var(--accent-red-text, #ef4444); }

	.daily-chart {
		display: flex;
		align-items: flex-end;
		gap: 3px;
		height: 110px;
		padding: 4px 0;
	}
	.bar-col {
		flex: 1;
		height: 100%;
		display: flex;
		align-items: flex-end;
		min-width: 4px;
	}
	.bar-stack {
		width: 100%;
		display: flex;
		flex-direction: column;
		border-radius: 2px 2px 0 0;
		overflow: hidden;
		background: var(--bg-hover);
	}
	.seg {
		width: 100%;
		min-height: 2px;
	}
	.daily-axis {
		display: flex;
		justify-content: space-between;
		font-size: 11px;
		color: var(--text-dim);
		font-variant-numeric: tabular-nums;
		margin-top: 6px;
	}

	.breakdown-grid {
		display: grid;
		grid-template-columns: repeat(auto-fit, minmax(240px, 1fr));
		gap: 12px;
	}
	.card-title {
		font-size: 12.5px;
		font-weight: 600;
		color: var(--text-primary);
		margin-bottom: 10px;
	}
	.muted-empty {
		font-size: 12px;
		color: var(--text-dim);
	}
	.breakdown-list {
		list-style: none;
		margin: 0;
		padding: 0;
		display: flex;
		flex-direction: column;
		gap: 6px;
	}
	.breakdown-list li {
		display: flex;
		justify-content: space-between;
		align-items: center;
		font-size: 12px;
		color: var(--text-secondary);
		gap: 8px;
	}
	.step-label {
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.count {
		font-variant-numeric: tabular-nums;
		font-weight: 600;
		color: var(--text-primary);
	}
	.count-red {
		color: var(--accent-red-text, #ef4444);
	}

	.events-header {
		display: flex;
		justify-content: space-between;
		align-items: center;
		gap: 12px;
		margin-bottom: 10px;
		flex-wrap: wrap;
	}
	.filters {
		display: flex;
		gap: 8px;
	}
	.filter-select {
		padding: 5px 10px;
		font-size: 12px;
		background: var(--bg-surface);
		color: var(--text-primary);
		border: 1px solid var(--border);
		border-radius: var(--radius-md);
	}

	.mono {
		font-family: var(--font-mono);
		font-size: 11.5px;
	}
	.trunc {
		text-overflow: ellipsis;
		white-space: nowrap;
		overflow: hidden;
		max-width: 0;
	}
	.err-text {
		color: var(--accent-red-text, #ef4444);
		font-size: 12px;
	}
	.muted {
		color: var(--text-muted);
		font-size: 12px;
	}
	.time-cell {
		font-variant-numeric: tabular-nums;
		white-space: nowrap;
		color: var(--text-dim);
		font-size: 11.5px;
	}
</style>
