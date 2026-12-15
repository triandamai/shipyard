<script lang="ts">
	import { ShieldOff, ArrowLeft } from '@lucide/svelte';
	import { Modal, Button, IconBadge } from '$lib/components/ui';

	interface Props {
		open: boolean;
		message?: string;
		onDismiss: () => void;
		onBack?: () => void;
	}

	let {
		open,
		message = "You don't have permission to perform this action.",
		onDismiss,
		onBack,
	}: Props = $props();
</script>

<Modal bind:open={() => open, (v) => { if (!v) onDismiss(); }} title="Access Restricted">
	<div class="pd-content">
		<IconBadge tone="red" size={56}>
			<ShieldOff size={26} />
		</IconBadge>
		<p class="body">{message}</p>
	</div>
	{#snippet footer()}
		{#if onBack}
			<Button variant="secondary" onclick={onBack}>
				<ArrowLeft size={14} />
				Go back
			</Button>
		{/if}
		<Button variant="primary" onclick={onDismiss}>Dismiss</Button>
	{/snippet}
</Modal>

<style>
	.pd-content {
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: 14px;
		padding: 8px 0;
	}

	.body {
		font-size: 13.5px;
		color: var(--text-secondary);
		margin: 0;
		text-align: center;
		line-height: 1.55;
		max-width: 38ch;
	}
</style>
