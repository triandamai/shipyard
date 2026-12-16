<script lang="ts">
	import type { HTMLTextareaAttributes } from 'svelte/elements';

	interface Props extends Omit<HTMLTextareaAttributes, 'value' | 'class'> {
		value: string;
		rows?: number;
	}

	let { value = $bindable(), rows = 3, ...rest }: Props = $props();
</script>

<textarea {...rest} {rows} bind:value class="ui-textarea"></textarea>

<style>
	.ui-textarea {
		width: 100%;
		box-sizing: border-box;
		padding: 10px 14px;
		background: var(--bg-surface);
		border: 1.5px solid var(--border);
		border-radius: var(--radius-sm);
		color: var(--text-primary);
		font-size: 13.5px;
		font-family: var(--font-sans);
		line-height: 1.55;
		outline: none;
		resize: vertical;
		transition: border-color var(--transition-fast), box-shadow var(--transition-fast);
	}
	.ui-textarea::placeholder { color: var(--text-dim); }
	.ui-textarea:hover:not(:disabled):not(:focus) { border-color: var(--border-control); }
	.ui-textarea:focus { border-color: var(--accent); box-shadow: 0 0 0 3px var(--accent-muted); }
	.ui-textarea:disabled { opacity: 0.5; cursor: not-allowed; background: var(--md-sys-color-surface-container-low); }
	@media (max-width: 639px), (hover: none) and (pointer: coarse) {
		.ui-textarea { font-size: 16px; }
	}
</style>
