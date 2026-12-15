<script lang="ts">
	import type { Snippet } from 'svelte';

	interface Props {
		tone?: 'standard' | 'vibrant';
		orientation?: 'horizontal' | 'vertical';
		children: Snippet;
		ariaLabel?: string;
	}

	let {
		tone = 'standard',
		orientation = 'horizontal',
		children,
		ariaLabel
	}: Props = $props();
</script>

<div
	class="ui-floating-toolbar ui-floating-toolbar--{tone} ui-floating-toolbar--{orientation}"
	role="toolbar"
	aria-label={ariaLabel}
>
	{@render children()}
</div>

<style>
	.ui-floating-toolbar {
		display: inline-flex;
		align-items: center;
		gap: 6px;
		padding: 6px 10px;
		border-radius: var(--radius-full);
		border: 1px solid var(--border);
		box-shadow: var(--shadow-lg);
		backdrop-filter: blur(14px);
		-webkit-backdrop-filter: blur(14px);
		transition: transform var(--spring-spatial), box-shadow var(--transition-normal);
	}
	.ui-floating-toolbar--vertical {
		flex-direction: column;
		padding: 10px 6px;
	}
	.ui-floating-toolbar--standard {
		background: color-mix(in srgb, var(--md-sys-color-surface-container-lowest) 90%, transparent);
		color: var(--text-primary);
	}
	.ui-floating-toolbar--vibrant {
		background: color-mix(in srgb, var(--md-sys-color-primary-container) 92%, transparent);
		color: var(--md-sys-color-on-primary-container);
		border-color: color-mix(in srgb, var(--accent) 25%, var(--border));
	}
</style>
