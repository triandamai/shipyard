<script lang="ts">
	import { Plus } from '@lucide/svelte';

	interface Props {
		data?: Record<string, unknown>;
		selected?: boolean;
	}

	let { selected = false }: Props = $props();
</script>

<div class="add-resource-node" class:selected>
	<div class="node-icon">
		<Plus size={16} />
	</div>
	<span class="node-name">Add Resource</span>
</div>

<style>
	.add-resource-node {
		background: color-mix(in srgb, var(--bg-surface) 75%, transparent);
		border: 2px dashed var(--border-control);
		border-radius: var(--radius-lg);
		padding: 20px 26px;
		display: flex;
		flex-direction: column;
		align-items: center;
		justify-content: center;
		gap: 10px;
		min-width: 170px;
		min-height: 96px;
		cursor: pointer;
		transition: all var(--spring-fast);
		font-family: var(--font-sans);
		color: var(--text-secondary);
	}

	.add-resource-node:hover {
		border-color: var(--accent);
		color: var(--accent);
		transform: translateY(-2px);
		background: color-mix(in srgb, var(--md-sys-color-primary-container) 35%, var(--bg-surface));
	}

	.add-resource-node.selected {
		border-color: var(--accent);
		box-shadow: 0 0 0 2px color-mix(in srgb, var(--accent) 20%, transparent);
	}

	.node-icon {
		width: 40px;
		height: 40px;
		border-radius: var(--radius-sm);
		background: var(--md-sys-color-primary-container);
		color: var(--md-sys-color-on-primary-container);
		display: flex;
		align-items: center;
		justify-content: center;
		flex-shrink: 0;
		transition: all var(--spring-fast);
	}
	
	.add-resource-node:hover .node-icon {
		background: var(--accent);
		color: var(--accent-fg);
	}

	.node-name {
		font-size: 13px;
		font-weight: 600;
	}
</style>
