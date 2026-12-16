<script lang="ts">
	import { Handle, Position } from '@xyflow/svelte';
	import BrandLogo from '$lib/components/BrandLogo.svelte';
	import StatusDot from '$lib/components/ui/StatusDot.svelte';
	import type { DotStatus } from '$lib/utils/status';

	interface Props {
		data: Record<string, unknown>;
		selected?: boolean;
	}

	let { data, selected = false }: Props = $props();

	let name         = $derived((data.name as string)         ?? 'Static Site');
	let slug         = $derived((data.slug as string)         ?? '');
	let deployStatus = $derived((data.deploy_status as string) ?? 'none');
	let source       = $derived((data.source as string)       ?? 'git');
	let domains      = $derived(Array.isArray(data.domains) ? (data.domains as string[]) : []);

	function deployDotStatus(s: string): DotStatus {
		if (s === 'success')                             return 'running';
		if (s === 'running')                             return 'deploying';
		if (s === 'pending' || s === 'queued')           return 'pending';
		if (s === 'need_attention')                      return 'warning';
		if (s === 'failed')                              return 'failed';
		return 'stopped';
	}

	function deployStatusLabel(s: string): string {
		return ({
			success:        'Live',
			running:        'Deploying',
			deploying:      'Deploying',
			pending:        'Queued',
			queued:         'Queued',
			need_attention: 'Need attention',
			failed:         'Failed',
			none:           'Not deployed'
		} as Record<string, string>)[s] ?? s;
	}
</script>

<Handle type="target" position={Position.Left} />

<div class="static-node" class:selected>
	<div class="node-header">
		<BrandLogo icon={data.icon as string | null} type="static" size={24} iconSize={13} class="node-icon" />
		<div class="node-title">
			<span class="node-name" title={name}>{name}</span>
			{#if slug}
				<span class="node-slug">{slug}</span>
			{/if}
		</div>
	</div>

	<div class="node-body">
		<div class="node-status">
			<StatusDot status={deployDotStatus(deployStatus)} />
			<span class="status-text">{deployStatusLabel(deployStatus)}</span>
		</div>

		<div class="node-meta">
			<span class="meta-chip source-chip">{source}</span>
		</div>

		{#if domains.length > 0}
			<div class="domain-row">
				{#each domains.slice(0, 2) as d (d)}
					<span class="domain-chip" title={d}>{d}</span>
				{/each}
				{#if domains.length > 2}
					<span class="domain-more">+{domains.length - 2}</span>
				{/if}
			</div>
		{/if}
	</div>
</div>

<Handle type="source" position={Position.Right} />

<style>
	.static-node {
		background: var(--bg-surface);
		border: 1px solid var(--border);
		border-radius: var(--radius-lg);
		padding: 13px 16px;
		min-width: 206px;
		max-width: 266px;
		box-shadow: var(--shadow-sm);
		cursor: pointer;
		transition: all var(--spring-fast);
		font-family: var(--font-sans);
	}

	.static-node:hover {
		border-color: var(--accent);
		box-shadow: var(--shadow-md);
		transform: translateY(-2px);
	}

	.static-node.selected {
		border-color: var(--accent);
		box-shadow: 0 0 0 2px var(--accent-muted), var(--shadow-md);
	}

	.node-header {
		display: flex;
		align-items: flex-start;
		gap: 8px;
		margin-bottom: 8px;
	}

	.node-title {
		display: flex;
		flex-direction: column;
		gap: 1px;
		min-width: 0;
	}

	.node-name {
		font-size: 13px;
		font-weight: 600;
		color: var(--text-primary);
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
		line-height: 1.3;
	}

	.node-slug {
		font-size: 10px;
		color: var(--text-dim);
		font-family: var(--font-mono);
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
	}

	.node-body {
		display: flex;
		flex-direction: column;
		gap: 6px;
	}

	.node-status {
		display: flex;
		align-items: center;
		gap: 5px;
	}

	.status-text {
		font-size: 11px;
		color: var(--text-muted);
	}

	.node-meta {
		display: flex;
		align-items: center;
		gap: 4px;
	}

	.meta-chip {
		font-size: 10px;
		font-weight: 500;
		padding: 1px 6px;
		border-radius: 100px;
		background: var(--bg-elevated);
		color: var(--text-muted);
		border: 1px solid var(--border);
		text-transform: capitalize;
	}

	.source-chip {
		background: color-mix(in srgb, var(--accent-green) 10%, transparent);
		color: var(--accent-green);
		border-color: color-mix(in srgb, var(--accent-green) 25%, transparent);
	}

	.domain-row {
		display: flex;
		align-items: center;
		gap: 4px;
		flex-wrap: wrap;
		margin-top: 2px;
	}

	.domain-chip {
		font-size: 10px;
		font-weight: 500;
		font-family: var(--font-mono);
		padding: 1px 6px;
		border-radius: 4px;
		background: color-mix(in srgb, var(--accent-green) 8%, transparent);
		color: var(--accent-green);
		border: 1px solid color-mix(in srgb, var(--accent-green) 25%, transparent);
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
		max-width: 120px;
	}

	.domain-more {
		font-size: 10px;
		color: var(--text-dim);
	}
</style>
