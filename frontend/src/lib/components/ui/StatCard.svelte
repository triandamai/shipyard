<script lang="ts">
	import type { Snippet } from 'svelte';
	import IconBadge from './IconBadge.svelte';

	interface Props {
		icon: Snippet;
		tone?: 'blue' | 'green' | 'red' | 'yellow' | 'purple';
		value: string | number;
		label: string;
		sub?: string;
	}

	let { icon, tone = 'blue', value, label, sub }: Props = $props();
</script>

<div class="ui-stat-card">
	<div class="ui-stat-top">
		<IconBadge {tone} size={40}>{@render icon()}</IconBadge>
	</div>
	<div class="ui-stat-body">
		<span class="ui-stat-value">{value}</span>
		<span class="ui-stat-label">{label}</span>
		{#if sub}<span class="ui-stat-sub">{sub}</span>{/if}
	</div>
</div>

<style>
	.ui-stat-card {
		background: var(--bg-surface);
		border: 1px solid var(--border);
		border-radius: var(--radius-lg);
		padding: 18px 20px;
		display: flex;
		flex-direction: column;
		gap: 14px;
		box-shadow: var(--shadow-sm);
		transition:
			border-color var(--transition-fast),
			transform var(--spring-fast),
			box-shadow var(--transition-normal);
	}
	.ui-stat-top {
		display: flex;
		align-items: center;
		justify-content: space-between;
	}
	.ui-stat-body {
		display: flex;
		flex-direction: column;
		gap: 3px;
	}
	.ui-stat-value {
		font-size: 26px;
		font-weight: 700;
		line-height: 1.15;
		color: var(--text-primary);
		letter-spacing: -0.025em;
		font-variant-numeric: tabular-nums;
	}
	.ui-stat-label {
		font-size: 12.5px;
		font-weight: 500;
		color: var(--text-muted);
	}
	.ui-stat-sub {
		font-size: 11.5px;
		color: var(--text-dim);
	}
</style>
