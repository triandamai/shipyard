<script lang="ts">
	import type { HTMLSelectAttributes } from 'svelte/elements';
	import { ChevronDown } from '@lucide/svelte';

	interface Option {
		value: string;
		label: string;
		disabled?: boolean;
	}

	interface Props extends Omit<HTMLSelectAttributes, 'value' | 'class'> {
		value: string;
		options: Option[];
	}

	let { value = $bindable(), options, ...rest }: Props = $props();
</script>

<div class="ui-select-wrap">
	<select {...rest} bind:value class="ui-select">
		{#each options as opt (opt.value)}
			<option value={opt.value} disabled={opt.disabled}>{opt.label}</option>
		{/each}
	</select>
	<span class="ui-select-chevron" aria-hidden="true"><ChevronDown size={15} /></span>
</div>

<style>
	.ui-select-wrap {
		position: relative;
		display: flex;
		align-items: center;
		width: 100%;
	}
	.ui-select {
		width: 100%;
		box-sizing: border-box;
		height: 40px;
		padding: 0 36px 0 14px;
		background: var(--bg-surface);
		border: 1.5px solid var(--border);
		border-radius: var(--radius-sm);
		color: var(--text-primary);
		font-size: 13.5px;
		font-family: var(--font-sans);
		outline: none;
		cursor: pointer;
		appearance: none;
		-webkit-appearance: none;
		transition: border-color var(--transition-fast), box-shadow var(--transition-fast);
	}
	.ui-select:hover:not(:disabled):not(:focus) { border-color: var(--border-control); }
	.ui-select:disabled { opacity: 0.5; cursor: not-allowed; background: var(--md-sys-color-surface-container-low); }
	.ui-select:focus { border-color: var(--accent); box-shadow: 0 0 0 3px var(--accent-muted); }
	.ui-select-chevron {
		position: absolute;
		right: 12px;
		display: flex;
		color: var(--text-muted);
		pointer-events: none;
	}
	@media (max-width: 639px), (hover: none) and (pointer: coarse) {
		.ui-select { font-size: 16px; }
	}
</style>
