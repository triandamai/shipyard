<script lang="ts">
	import type { Snippet } from 'svelte';

	interface Props {
		tone?: 'blue' | 'green' | 'red' | 'yellow' | 'purple' | 'neutral';
		size?: number;
		children: Snippet;
	}

	let { tone = 'blue', size = 34, children }: Props = $props();
</script>

<span class="ui-icon-badge ui-icon-badge--{tone}" style="width:{size}px;height:{size}px">
	{@render children()}
</span>

<style>
	.ui-icon-badge {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		border-radius: var(--radius-md);
		flex-shrink: 0;
	}
	.ui-icon-badge--blue    { background: var(--md-sys-color-primary-container);  color: var(--md-sys-color-on-primary-container); }
	.ui-icon-badge--green   { background: var(--accent-green-muted);               color: var(--accent-green); }
	.ui-icon-badge--red     { background: var(--accent-red-muted);                 color: var(--accent-red); }
	.ui-icon-badge--yellow  { background: var(--accent-yellow-muted);              color: var(--accent-yellow); }
	.ui-icon-badge--purple  { background: var(--accent-purple-muted);              color: var(--accent-purple); }
	.ui-icon-badge--neutral { background: var(--md-sys-color-surface-container-high); color: var(--text-secondary); }
</style>
