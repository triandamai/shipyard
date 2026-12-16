<script lang="ts">
	import { Handle, Position } from '@xyflow/svelte';
	import { Code2 } from '@lucide/svelte';
	import StatusDot from '$lib/components/ui/StatusDot.svelte';

	interface Props {
		data: Record<string, unknown>;
		selected?: boolean;
	}

	let { data, selected = false }: Props = $props();

	let name   = $derived((data.name as string) ?? 'App');
	let slug   = $derived((data.slug as string) ?? '');
	let status = $derived((data.status as string) ?? 'stopped');
</script>

<Handle type="target" position={Position.Left} />

<div class="sandbox-app-node" class:selected>
	<div class="node-header">
		<div class="node-icon"><Code2 size={13} /></div>
		<div class="node-title">
			<span class="node-name" title={name}>{name}</span>
			{#if slug}
				<span class="node-slug">{slug}</span>
			{/if}
		</div>
	</div>
	<StatusDot status={status === 'running' ? 'running' : 'stopped'} />
</div>

<Handle type="source" position={Position.Right} />

<style>
	.sandbox-app-node {
		background: var(--bg-surface);
		border: 1px solid var(--border);
		border-radius: var(--radius-lg);
		padding: 13px 16px;
		min-width: 206px;
		max-width: 266px;
		box-shadow: var(--shadow-sm);
		cursor: pointer;
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 10px;
		font-family: var(--font-sans);
		transition: all var(--spring-fast);
	}
	.sandbox-app-node:hover {
		border-color: var(--accent);
		box-shadow: var(--shadow-md);
		transform: translateY(-2px);
	}
	.sandbox-app-node.selected {
		border-color: var(--accent);
		box-shadow: 0 0 0 2px var(--accent-muted), var(--shadow-md);
	}
	.node-header {
		display: flex;
		align-items: center;
		gap: 10px;
		min-width: 0;
	}
	.node-icon {
		width: 32px;
		height: 32px;
		border-radius: var(--radius-sm);
		background: var(--accent-purple-muted);
		color: var(--accent-purple);
		display: flex;
		align-items: center;
		justify-content: center;
		flex-shrink: 0;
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
	}
	.node-slug {
		font-size: 10px;
		color: var(--text-dim);
		font-family: var(--font-mono);
	}
</style>
