<script lang="ts">
	import { X } from '@lucide/svelte';
	import { Button } from '$lib/components/ui';

	interface Props {
		title: string;
		onClose: () => void;
		zIndex?: number;
		children?: import('svelte').Snippet;
	}

	let { title, onClose, zIndex = 60, children }: Props = $props();
</script>

<div
	class="slide-panel"
	style="z-index: {zIndex};"
	role="dialog"
	aria-label={title}
	aria-modal="true"
>
	<div class="panel-header">
		<h2 class="panel-title">{title}</h2>
		<Button variant="ghost" size="icon" aria-label="Close panel" onclick={onClose}>
			<X size={17} />
		</Button>
	</div>

	<div class="panel-body">
		{#if children}
			{@render children()}
		{/if}
	</div>
</div>

<style>
	.slide-panel {
		position: fixed;
		right: 0;
		top: 0;
		width: var(--slide-panel-width);
		height: 100vh;
		height: 100dvh;
		background: var(--bg-surface);
		border-left: 1px solid var(--border);
		border-radius: var(--radius-xl) 0 0 var(--radius-xl);
		display: flex;
		flex-direction: column;
		box-shadow: var(--shadow-lg);
		overflow: hidden;
		animation: panel-slide-in var(--spring-spatial);
	}
	@keyframes panel-slide-in {
		from { transform: translateX(36px); opacity: 0.7; }
		to   { transform: translateX(0); opacity: 1; }
	}

	.panel-header {
		display: flex;
		align-items: center;
		justify-content: space-between;
		padding: 0 18px 0 22px;
		height: 58px;
		background: var(--md-sys-color-surface-container-low);
		border-bottom: 1px solid var(--border);
		flex-shrink: 0;
	}

	.panel-title {
		font-size: 16px;
		font-weight: 700;
		letter-spacing: -0.015em;
		color: var(--text-primary);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}

	.panel-body {
		flex: 1;
		overflow-y: auto;
		overflow-x: hidden;
	}

	@media (max-width: 639px) {
		.slide-panel {
			width: 100%;
			max-width: 100%;
			left: 0;
			border-left: none;
			border-radius: 0;
		}
	}
</style>
