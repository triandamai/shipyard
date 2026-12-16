<script lang="ts">
	interface Option {
		value: string;
		label: string;
	}

	interface Props {
		value: string;
		options: Option[];
		name: string;
	}

	let { value = $bindable(), options, name }: Props = $props();
</script>

<div class="ui-radio-group">
	{#each options as opt (opt.value)}
		<label class="ui-radio">
			<input type="radio" {name} value={opt.value} bind:group={value} />
			<span class="ui-radio-dot"></span>
			<span class="ui-radio-label">{opt.label}</span>
		</label>
	{/each}
</div>

<style>
	.ui-radio-group { display: flex; flex-direction: column; gap: 10px; }
	.ui-radio {
		display: inline-flex;
		align-items: center;
		gap: 10px;
		cursor: pointer;
		font-size: 13.5px;
		user-select: none;
	}
	.ui-radio input {
		position: absolute;
		opacity: 0;
		width: 0;
		height: 0;
	}
	.ui-radio-dot {
		width: 18px;
		height: 18px;
		border-radius: 50%;
		border: 2px solid var(--border-control);
		background: var(--bg-surface);
		display: inline-flex;
		align-items: center;
		justify-content: center;
		flex-shrink: 0;
		transition: border-color var(--transition-fast), border-width var(--spring-fast), box-shadow var(--transition-fast);
	}
	.ui-radio:hover .ui-radio-dot { box-shadow: 0 0 0 6px var(--accent-muted); }
	.ui-radio input:focus-visible + .ui-radio-dot { outline: 2px solid var(--accent); outline-offset: 2px; }
	.ui-radio input:checked + .ui-radio-dot { border-color: var(--accent); border-width: 6px; }
	.ui-radio-label { color: var(--text-secondary); }
</style>
