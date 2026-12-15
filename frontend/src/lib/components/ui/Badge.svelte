<script lang="ts">
	import type { Snippet } from 'svelte';

	interface Props {
		tone?: 'green' | 'red' | 'yellow' | 'blue' | 'purple' | 'neutral';
		children: Snippet;
	}

	let { tone = 'neutral', children }: Props = $props();
</script>

<span class="ui-badge ui-badge--{tone}">{@render children()}</span>

<style>
	.ui-badge {
		display: inline-flex;
		align-items: center;
		gap: 5px;
		padding: 3px 10px;
		border-radius: var(--radius-full);
		font-size: 11.5px;
		font-weight: 600;
		font-family: var(--font-sans);
		white-space: nowrap;
		line-height: 1.3;
	}
	.ui-badge--green   { background: var(--accent-green-muted);  color: var(--accent-green-text); }
	.ui-badge--red     { background: var(--accent-red-muted);    color: var(--accent-red-text); }
	.ui-badge--yellow  { background: var(--accent-yellow-muted); color: var(--accent-yellow-text); }
	.ui-badge--blue    { background: var(--accent-blue-muted);   color: var(--accent-blue-text); }
	.ui-badge--purple  { background: var(--accent-purple-muted); color: var(--accent-purple-text); }
	.ui-badge--neutral { background: var(--md-sys-color-surface-container-high); color: var(--text-secondary); }
</style>
