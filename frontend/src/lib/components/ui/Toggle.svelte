<script lang="ts">
	interface Props {
		checked: boolean;
		disabled?: boolean;
		label?: string;
		onchange?: (checked: boolean) => void;
	}

	let { checked = $bindable(), disabled = false, label, onchange }: Props = $props();
</script>

<button
	type="button"
	role="switch"
	aria-checked={checked}
	aria-label={label}
	{disabled}
	class="ui-toggle"
	class:ui-toggle--on={checked}
	onclick={() => { checked = !checked; onchange?.(checked); }}
>
	<span class="ui-toggle-thumb"></span>
</button>

<style>
	.ui-toggle {
		width: 48px;
		height: 28px;
		border-radius: var(--radius-full);
		border: 2px solid var(--border-control);
		padding: 0;
		background: var(--md-sys-color-surface-container-highest);
		position: relative;
		cursor: pointer;
		transition: background var(--transition-fast), border-color var(--transition-fast);
		flex-shrink: 0;
	}
	.ui-toggle:disabled { opacity: 0.45; cursor: not-allowed; }
	.ui-toggle--on {
		background: var(--accent);
		border-color: var(--accent);
	}

	.ui-toggle-thumb {
		position: absolute;
		top: 50%;
		left: 4px;
		width: 14px;
		height: 14px;
		border-radius: var(--radius-full);
		background: var(--border-control);
		transform: translateY(-50%);
		transition:
			transform var(--spring-fast),
			width var(--spring-fast),
			height var(--spring-fast),
			left var(--spring-fast),
			background var(--transition-fast);
	}
	.ui-toggle:hover:not(:disabled) .ui-toggle-thumb {
		box-shadow: 0 0 0 6px color-mix(in srgb, currentColor 8%, transparent);
	}
	.ui-toggle:active:not(:disabled) .ui-toggle-thumb {
		width: 22px;
		height: 22px;
	}
	.ui-toggle--on .ui-toggle-thumb {
		left: 22px;
		width: 20px;
		height: 20px;
		background: var(--accent-fg);
		box-shadow: var(--shadow-sm);
	}
	.ui-toggle--on:active:not(:disabled) .ui-toggle-thumb {
		left: 18px;
		width: 24px;
		height: 22px;
	}
</style>
