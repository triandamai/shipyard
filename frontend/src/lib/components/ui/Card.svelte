<script lang="ts">
	import type { Snippet } from 'svelte';

	interface Props {
		padding?: string;
		tone?: 'default' | 'danger';
		variant?: 'default' | 'filled' | 'elevated' | 'outlined';
		children: Snippet;
	}

	let { padding = '20px', tone = 'default', variant = 'default', children }: Props = $props();
</script>

<div class="ui-card ui-card--{tone} ui-card--{variant}" style="padding:{padding}">
	{@render children()}
</div>

<style>
	.ui-card {
		background: var(--bg-surface);
		border: 1px solid var(--border);
		border-radius: var(--radius-lg);
		box-shadow: var(--shadow-sm);
		transition: border-color var(--transition-fast), box-shadow var(--transition-normal);
	}
	.ui-card--filled {
		background: var(--md-sys-color-surface-container-low);
		border-color: transparent;
		box-shadow: none;
	}
	.ui-card--elevated {
		background: var(--bg-surface);
		border-color: transparent;
		box-shadow: var(--shadow-md);
	}
	.ui-card--danger {
		background: color-mix(in srgb, var(--accent-red) 4%, var(--bg-surface));
		border-color: color-mix(in srgb, var(--accent-red) 45%, var(--border));
	}
</style>
