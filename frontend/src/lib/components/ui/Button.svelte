<script lang="ts">
	import type { Snippet } from 'svelte';

	interface Props {
		variant?: 'primary' | 'secondary' | 'tonal' | 'ghost' | 'danger' | 'danger-outline' | 'fab';
		size?: 'sm' | 'md' | 'lg' | 'icon';
		type?: 'button' | 'submit';
		disabled?: boolean;
		onclick?: (e: MouseEvent) => void;
		href?: string;
		target?: string;
		rel?: string;
		title?: string;
		children: Snippet;
		'aria-label'?: string;
	}

	let {
		variant = 'primary',
		size = 'md',
		type = 'button',
		disabled = false,
		onclick,
		href,
		target,
		rel,
		title,
		children,
		'aria-label': ariaLabel
	}: Props = $props();
</script>

{#if href}
	<a
		{href}
		{target}
		{rel}
		{title}
		{onclick}
		class="ui-btn ui-btn--{variant} ui-btn--{size}"
		aria-label={ariaLabel}
	>
		{@render children()}
	</a>
{:else}
	<button
		{type}
		{disabled}
		{title}
		class="ui-btn ui-btn--{variant} ui-btn--{size}"
		{onclick}
		aria-label={ariaLabel}
	>
		{@render children()}
	</button>
{/if}

<style>
	.ui-btn {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		gap: 7px;
		border-radius: var(--radius-full);
		font-family: var(--font-sans);
		font-weight: 600;
		letter-spacing: 0.005em;
		cursor: pointer;
		border: 1px solid transparent;
		transition:
			border-radius var(--spring-fast),
			transform var(--spring-fast),
			background var(--transition-fast),
			border-color var(--transition-fast),
			box-shadow var(--transition-fast),
			opacity var(--transition-fast);
		white-space: nowrap;
		position: relative;
		text-decoration: none;
		user-select: none;
	}
	.ui-btn:disabled { opacity: 0.45; cursor: not-allowed; }

	/* M3 Expressive shape morph on press */
	.ui-btn:active:not(:disabled) {
		border-radius: var(--radius-sm);
		transform: scale(0.97);
	}

	/* Sizes */
	.ui-btn--sm { padding: 0 14px; font-size: 12.5px; height: 34px; }
	.ui-btn--md { padding: 0 18px; font-size: 13.5px; height: 40px; }
	.ui-btn--lg { padding: 0 24px; font-size: 14.5px; height: 48px; }
	.ui-btn--icon { padding: 0; width: 38px; height: 38px; }

	@media (max-width: 639px) {
		.ui-btn--icon { width: 42px; height: 42px; }
	}

	/* M3 state layer */
	.ui-btn::after {
		content: '';
		position: absolute;
		inset: 0;
		border-radius: inherit;
		background: currentColor;
		opacity: 0;
		transition: opacity var(--transition-fast);
		pointer-events: none;
	}
	.ui-btn:hover:not(:disabled)::after { opacity: 0.08; }
	.ui-btn:active:not(:disabled)::after { opacity: 0.14; }

	.ui-btn--primary {
		background: var(--accent);
		color: var(--accent-fg);
		border-color: var(--accent);
		box-shadow: var(--shadow-sm);
	}
	.ui-btn--primary:hover:not(:disabled) {
		background: var(--accent-hover);
		border-color: var(--accent-hover);
		box-shadow: var(--shadow-md);
	}

	.ui-btn--tonal {
		background: var(--md-sys-color-secondary-container);
		color: var(--md-sys-color-on-secondary-container);
		border-color: transparent;
	}

	.ui-btn--fab {
		border-radius: var(--radius-md);
		background: var(--md-sys-color-primary-container);
		color: var(--md-sys-color-on-primary-container);
		box-shadow: var(--shadow-md);
	}
	.ui-btn--fab:hover:not(:disabled) { box-shadow: var(--shadow-lg); }
	.ui-btn--fab:active:not(:disabled) { border-radius: var(--radius-xl); }

	.ui-btn--secondary {
		background: var(--bg-surface);
		color: var(--text-primary);
		border-color: var(--border);
	}
	.ui-btn--secondary:hover:not(:disabled) {
		background: var(--md-sys-color-surface-container-low);
		border-color: var(--border-hover);
	}

	.ui-btn--ghost {
		background: transparent;
		color: var(--text-secondary);
	}
	.ui-btn--ghost:hover:not(:disabled) {
		color: var(--text-primary);
	}

	.ui-btn--danger {
		background: var(--accent-red);
		color: #FFFFFF;
		border-color: var(--accent-red);
	}
	:global([data-theme="dark"]) .ui-btn--danger {
		color: #5C0003;
	}

	.ui-btn--danger-outline {
		background: transparent;
		color: var(--accent-red);
		border-color: color-mix(in srgb, var(--accent-red) 55%, var(--border));
	}
	.ui-btn--danger-outline:hover:not(:disabled) {
		background: var(--accent-red-muted);
		border-color: var(--accent-red);
	}
</style>
