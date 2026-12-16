<script lang="ts">
	interface Props {
		initials: string;
		tone?: 'blue' | 'green' | 'red' | 'yellow' | 'purple';
		size?: number;
	}

	let { initials, tone = 'blue', size = 34 }: Props = $props();
</script>

<span
	class="ui-avatar ui-avatar--{tone}"
	style="width:{size}px;height:{size}px;font-size:{Math.round(size * 0.38)}px"
>
	{initials.slice(0, 2).toUpperCase()}
</span>

<style>
	.ui-avatar {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		border-radius: var(--radius-md);
		font-weight: 700;
		font-family: var(--font-sans);
		flex-shrink: 0;
		letter-spacing: -0.02em;
	}
	.ui-avatar--blue   { background: var(--md-sys-color-primary-container); color: var(--md-sys-color-on-primary-container); }
	.ui-avatar--green  { background: var(--accent-green-muted);  color: var(--accent-green-text); }
	.ui-avatar--red    { background: var(--accent-red-muted);    color: var(--accent-red-text); }
	.ui-avatar--yellow { background: var(--accent-yellow-muted); color: var(--accent-yellow-text); }
	.ui-avatar--purple { background: var(--accent-purple-muted); color: var(--accent-purple-text); }
</style>
