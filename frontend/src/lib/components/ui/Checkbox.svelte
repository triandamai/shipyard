<script lang="ts">
	interface Props {
		checked: boolean;
		label?: string;
		disabled?: boolean;
		onchange?: (checked: boolean) => void;
	}

	let { checked = $bindable(), label, disabled = false, onchange }: Props = $props();
</script>

<label class="ui-checkbox">
	<input type="checkbox" bind:checked {disabled} onchange={() => onchange?.(checked)} />
	<span class="ui-checkbox-box"></span>
	{#if label}<span class="ui-checkbox-label">{label}</span>{/if}
</label>

<style>
	.ui-checkbox {
		display: inline-flex;
		align-items: center;
		gap: 10px;
		cursor: pointer;
		font-size: 13.5px;
		color: var(--text-secondary);
		user-select: none;
	}
	.ui-checkbox:has(input:disabled) { opacity: 0.45; cursor: not-allowed; }
	.ui-checkbox input {
		position: absolute;
		opacity: 0;
		width: 0;
		height: 0;
	}
	.ui-checkbox-box {
		width: 18px;
		height: 18px;
		border-radius: 6px;
		border: 2px solid var(--border-control);
		background: var(--bg-surface);
		display: inline-flex;
		align-items: center;
		justify-content: center;
		flex-shrink: 0;
		transition:
			background var(--transition-fast),
			border-color var(--transition-fast),
			transform var(--spring-fast),
			box-shadow var(--transition-fast);
	}
	.ui-checkbox:hover:not(:has(input:disabled)) .ui-checkbox-box {
		box-shadow: 0 0 0 6px var(--accent-muted);
	}
	.ui-checkbox input:focus-visible + .ui-checkbox-box {
		outline: 2px solid var(--accent);
		outline-offset: 2px;
	}
	.ui-checkbox input:checked + .ui-checkbox-box {
		background: var(--accent);
		border-color: var(--accent);
		transform: scale(1.04);
	}
	.ui-checkbox input:checked + .ui-checkbox-box::after {
		content: '';
		width: 5px;
		height: 9px;
		border: solid var(--accent-fg);
		border-width: 0 2px 2px 0;
		transform: rotate(45deg) translate(-1px, -1px);
	}
	.ui-checkbox-label { color: var(--text-secondary); }
</style>
