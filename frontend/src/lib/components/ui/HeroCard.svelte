<script lang="ts">
	import type { Snippet } from 'svelte';

	interface Props {
		eyebrow?: string;
		title: string;
		subtitle?: string;
		actions?: Snippet;
		leading?: Snippet;
		trailing?: Snippet;
	}

	let { eyebrow, title, subtitle, actions, leading, trailing }: Props = $props();
</script>

<section class="ui-hero">
	<div class="ui-hero-shape ui-hero-shape--a" aria-hidden="true"></div>
	<div class="ui-hero-shape ui-hero-shape--b" aria-hidden="true"></div>
	<div class="ui-hero-inner">
		<div class="ui-hero-main">
			{#if leading}
				<div class="ui-hero-leading">{@render leading()}</div>
			{/if}
			<div class="ui-hero-content">
				{#if eyebrow}<div class="ui-hero-eyebrow">{eyebrow}</div>{/if}
				<h2 class="ui-hero-title">{title}</h2>
				{#if subtitle}<p class="ui-hero-subtitle">{subtitle}</p>{/if}
				{#if actions}
					<div class="ui-hero-actions">{@render actions()}</div>
				{/if}
			</div>
		</div>
		{#if trailing}
			<div class="ui-hero-trailing">{@render trailing()}</div>
		{/if}
	</div>
</section>

<style>
	.ui-hero {
		position: relative;
		overflow: hidden;
		border-radius: var(--radius-xl);
		padding: 26px 28px;
		background:
			radial-gradient(circle at 92% 12%, color-mix(in srgb, var(--md-sys-color-tertiary) 18%, transparent), transparent 48%),
			linear-gradient(
				135deg,
				color-mix(in srgb, var(--md-sys-color-primary-container) 78%, var(--bg-surface)) 0%,
				var(--bg-surface) 72%
			);
		border: 1px solid color-mix(in srgb, var(--accent) 20%, var(--border));
		box-shadow: var(--shadow-sm);
	}
	.ui-hero-shape {
		position: absolute;
		pointer-events: none;
	}
	.ui-hero-shape--a {
		right: -36px;
		top: -54px;
		width: 190px;
		height: 190px;
		border-radius: 42%;
		transform: rotate(22deg);
		background: color-mix(in srgb, var(--accent) 11%, transparent);
	}
	.ui-hero-shape--b {
		right: 90px;
		bottom: -48px;
		width: 120px;
		height: 120px;
		border-radius: 50%;
		background: color-mix(in srgb, var(--md-sys-color-tertiary) 10%, transparent);
	}
	.ui-hero-inner {
		position: relative;
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 20px;
		flex-wrap: wrap;
	}
	.ui-hero-main {
		display: flex;
		align-items: flex-start;
		gap: 16px;
		min-width: 0;
		flex: 1;
	}
	.ui-hero-leading { flex-shrink: 0; padding-top: 2px; }
	.ui-hero-content { min-width: 0; flex: 1; }
	.ui-hero-eyebrow {
		display: inline-flex;
		align-items: center;
		padding: 3px 10px;
		border-radius: var(--radius-sm);
		background: var(--md-sys-color-primary-container);
		color: var(--md-sys-color-on-primary-container);
		font-size: 11px;
		font-weight: 700;
		letter-spacing: 0.02em;
	}
	.ui-hero-title {
		font-size: 24px;
		font-weight: 700;
		color: var(--text-primary);
		margin: 8px 0 0;
		letter-spacing: -0.025em;
		line-height: 1.2;
	}
	.ui-hero-subtitle {
		font-size: 13.5px;
		color: var(--text-secondary);
		margin: 6px 0 0;
		line-height: 1.5;
		max-width: 64ch;
	}
	.ui-hero-actions {
		display: flex;
		flex-wrap: wrap;
		gap: 10px;
		margin-top: 18px;
	}
	.ui-hero-trailing { flex-shrink: 0; }

	@media (max-width: 639px) {
		.ui-hero { padding: 20px; border-radius: var(--radius-lg); }
		.ui-hero-title { font-size: 20px; }
		.ui-hero-shape--a {
			right: 0;
			top: -36px;
			width: 130px;
			height: 130px;
			transform: none;
		}
	}
</style>
