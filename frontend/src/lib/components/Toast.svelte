<script lang="ts">
	import { toastStore, type Toast } from '$lib/stores/toast.store';
	import { fly, fade } from 'svelte/transition';
	import { Check, X, TriangleAlert, Info } from '@lucide/svelte';
	import { Button, IconBadge } from '$lib/components/ui';

	const icons: Record<Toast['type'], typeof Check> = {
		success: Check,
		error: X,
		warning: TriangleAlert,
		info: Info
	};

	const tones: Record<Toast['type'], 'green' | 'red' | 'yellow' | 'blue'> = {
		success: 'green',
		error: 'red',
		warning: 'yellow',
		info: 'blue'
	};
</script>

{#if $toastStore.length > 0}
	<div class="toast-container" role="region" aria-label="Notifications" aria-live="polite">
		{#each $toastStore as toast (toast.id)}
			{@const Icon = icons[toast.type]}
			<div
				class="toast toast--{toast.type}"
				in:fly={{ y: -20, duration: 220 }}
				out:fade={{ duration: 150 }}
			>
				<IconBadge tone={tones[toast.type]} size={30}><Icon size={15} /></IconBadge>
				<div class="toast__body">
					<span class="toast__title">{toast.title}</span>
					{#if toast.message}
						<span class="toast__msg">{toast.message}</span>
					{/if}
				</div>
				<Button variant="ghost" size="icon" onclick={() => toastStore.remove(toast.id)} aria-label="Dismiss">
					<X size={14} />
				</Button>
			</div>
		{/each}
	</div>
{/if}

<style>
	.toast-container {
		position: fixed;
		top: 1.25rem;
		left: 50%;
		transform: translateX(-50%);
		z-index: 9999;
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: 0.5rem;
		width: max-content;
		max-width: min(440px, calc(100vw - 2rem));
		pointer-events: none;
	}

	.toast {
		display: flex;
		align-items: center;
		gap: 12px;
		padding: 10px 10px 10px 14px;
		border-radius: var(--radius-xl);
		background: var(--bg-surface);
		border: 1px solid var(--border);
		box-shadow: var(--shadow-lg);
		font-size: 13px;
		pointer-events: all;
		width: 100%;
	}

	.toast__body {
		flex: 1;
		display: flex;
		flex-direction: column;
		gap: 2px;
	}

	.toast__title {
		font-weight: 600;
		color: var(--text-primary);
	}

	.toast__msg {
		color: var(--text-muted);
		font-size: 12px;
		line-height: 1.4;
	}
</style>
