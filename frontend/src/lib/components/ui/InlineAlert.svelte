<script lang="ts">
	import type { Snippet } from 'svelte';

	interface Props {
		tone: 'error' | 'success' | 'warning' | 'info';
		children: Snippet;
	}

	let { tone, children }: Props = $props();
</script>

<div class="ui-alert ui-alert--{tone}">{@render children()}</div>

<style>
	.ui-alert {
		font-size: 13px;
		font-weight: 500;
		padding: 12px 16px;
		border-radius: var(--radius-md);
		border: 1px solid;
		border-left-width: 4px;
		line-height: 1.5;
	}
	.ui-alert--error {
		background: var(--accent-red-muted);
		border-color: color-mix(in srgb, var(--accent-red) 28%, transparent);
		border-left-color: var(--accent-red);
		color: var(--accent-red-text);
	}
	.ui-alert--success {
		background: var(--accent-green-muted);
		border-color: color-mix(in srgb, var(--accent-green) 28%, transparent);
		border-left-color: var(--accent-green);
		color: var(--accent-green-text);
	}
	.ui-alert--warning {
		background: var(--accent-yellow-muted);
		border-color: color-mix(in srgb, var(--accent-yellow) 28%, transparent);
		border-left-color: var(--accent-yellow);
		color: var(--accent-yellow-text);
	}
	.ui-alert--info {
		background: var(--accent-blue-muted);
		border-color: color-mix(in srgb, var(--accent-blue) 28%, transparent);
		border-left-color: var(--accent-blue);
		color: var(--accent-blue-text);
	}
</style>
