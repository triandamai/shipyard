<script lang="ts">
	import type { Snippet } from 'svelte';
	import type { HTMLInputAttributes } from 'svelte/elements';

	interface Props extends Omit<HTMLInputAttributes, 'value' | 'type' | 'class'> {
		value: string;
		type?: string;
		icon?: Snippet;
	}

	let { value = $bindable(), type = 'text', icon, ...rest }: Props = $props();
</script>

{#if icon}
	<div class="ui-textfield-icon-wrap">
		<span class="ui-textfield-icon">{@render icon()}</span>
		<input {...rest} {type} bind:value class="ui-textfield ui-textfield--with-icon" />
	</div>
{:else}
	<input {...rest} {type} bind:value class="ui-textfield" />
{/if}

<style>
	.ui-textfield {
		width: 100%;
		box-sizing: border-box;
		height: 40px;
		padding: 0 14px;
		background: var(--bg-surface);
		border: 1.5px solid var(--border);
		border-radius: var(--radius-sm);
		color: var(--text-primary);
		font-size: 13.5px;
		font-family: var(--font-sans);
		outline: none;
		transition: border-color var(--transition-fast), box-shadow var(--transition-fast), background var(--transition-fast);
	}
	.ui-textfield::placeholder { color: var(--text-dim); }
	.ui-textfield:hover:not(:disabled):not(:focus) { border-color: var(--border-control); }
	.ui-textfield:focus {
		border-color: var(--accent);
		box-shadow: 0 0 0 3px var(--accent-muted);
	}
	.ui-textfield:disabled { opacity: 0.5; cursor: not-allowed; background: var(--md-sys-color-surface-container-low); }
	.ui-textfield:read-only { color: var(--text-muted); background: var(--md-sys-color-surface-container-low); }

	.ui-textfield-icon-wrap { position: relative; display: flex; align-items: center; }
	.ui-textfield-icon {
		position: absolute;
		left: 13px;
		display: flex;
		color: var(--text-dim);
		pointer-events: none;
	}
	.ui-textfield--with-icon { padding-left: 38px; }
	@media (max-width: 639px), (hover: none) and (pointer: coarse) {
		.ui-textfield { font-size: 16px; }
	}
</style>
