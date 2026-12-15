<script lang="ts">
	import type { Snippet } from 'svelte';

	interface Props {
		text: string;
		children: Snippet;
	}

	let { text, children }: Props = $props();
</script>

<span class="ui-tooltip-wrap">
	{@render children()}
	<span class="ui-tooltip" role="tooltip">{text}</span>
</span>

<style>
	.ui-tooltip-wrap {
		position: relative;
		display: inline-flex;
	}
	.ui-tooltip {
		position: absolute;
		bottom: calc(100% + 8px);
		left: 50%;
		transform: translateX(-50%);
		background: var(--text-primary);
		color: var(--bg-surface);
		font-size: 11.5px;
		font-weight: 500;
		padding: 5px 11px;
		border-radius: var(--radius-full);
		white-space: nowrap;
		pointer-events: none;
		opacity: 0;
		transition: opacity var(--transition-fast);
		box-shadow: var(--shadow-md);
		z-index: 100;
	}
	.ui-tooltip-wrap:hover .ui-tooltip,
	.ui-tooltip-wrap:focus-within .ui-tooltip {
		opacity: 1;
	}
</style>
