<script lang="ts" module>
	import type { Anchor } from '@lucide/svelte';

	export interface SegmentedOption {
		id: string;
		label: string;
		icon?: typeof Anchor;
		badge?: string | number;
		disabled?: boolean;
	}
</script>

<script lang="ts">
	interface Props {
		options: SegmentedOption[];
		value: string;
		onChange?: (id: string) => void;
		size?: 'sm' | 'md';
		ariaLabel?: string;
	}

	let {
		options,
		value = $bindable(),
		onChange,
		size = 'md',
		ariaLabel
	}: Props = $props();

	function select(opt: SegmentedOption) {
		if (opt.disabled || opt.id === value) return;
		value = opt.id;
		onChange?.(opt.id);
	}
</script>

<div class="ui-seg ui-seg--{size}" role="group" aria-label={ariaLabel}>
	{#each options as opt (opt.id)}
		{@const Icon = opt.icon}
		{@const selected = opt.id === value}
		<button
			type="button"
			class="ui-seg-item"
			class:ui-seg-item--selected={selected}
			aria-pressed={selected}
			disabled={opt.disabled}
			onclick={() => select(opt)}
		>
			{#if Icon}<Icon size={size === 'sm' ? 13 : 15} />{/if}
			<span class="ui-seg-label">{opt.label}</span>
			{#if opt.badge !== undefined}
				<span class="ui-seg-badge">{opt.badge}</span>
			{/if}
		</button>
	{/each}
</div>

<style>
	.ui-seg {
		display: inline-flex;
		align-items: center;
		gap: 3px;
		padding: 3px;
		background: var(--md-sys-color-surface-container);
		border-radius: var(--radius-full);
		max-width: 100%;
		overflow-x: auto;
		scrollbar-width: none;
	}
	.ui-seg::-webkit-scrollbar { display: none; }

	.ui-seg-item {
		position: relative;
		display: inline-flex;
		align-items: center;
		justify-content: center;
		gap: 6px;
		border: none;
		border-radius: var(--radius-xs);
		background: transparent;
		color: var(--text-secondary);
		font-family: var(--font-sans);
		font-weight: 600;
		cursor: pointer;
		white-space: nowrap;
		transition:
			border-radius var(--spring-fast),
			background var(--transition-fast),
			color var(--transition-fast),
			transform var(--spring-fast);
	}
	.ui-seg-item:first-child { border-top-left-radius: var(--radius-full); border-bottom-left-radius: var(--radius-full); }
	.ui-seg-item:last-child { border-top-right-radius: var(--radius-full); border-bottom-right-radius: var(--radius-full); }
	.ui-seg--sm .ui-seg-item { height: 30px; padding: 0 12px; font-size: 12px; }
	.ui-seg--md .ui-seg-item { height: 34px; padding: 0 14px; font-size: 12.5px; }

	.ui-seg-item:hover:not(:disabled):not(.ui-seg-item--selected) {
		background: var(--md-sys-color-surface-container-high);
		color: var(--text-primary);
	}
	.ui-seg-item:active:not(:disabled) { transform: scale(0.97); }
	.ui-seg-item:disabled { opacity: 0.45; cursor: not-allowed; }
	.ui-seg-item:focus-visible { outline: 2px solid var(--accent); outline-offset: -2px; }

	.ui-seg-item--selected {
		background: var(--md-sys-color-secondary-container);
		color: var(--md-sys-color-on-secondary-container);
		border-radius: var(--radius-full);
		box-shadow: var(--shadow-sm);
	}

	.ui-seg-badge {
		font-size: 10.5px;
		font-weight: 700;
		padding: 1px 6px;
		border-radius: var(--radius-full);
		background: color-mix(in srgb, currentColor 12%, transparent);
		font-variant-numeric: tabular-nums;
	}
</style>
