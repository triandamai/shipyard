<script lang="ts" module>
	let confirmCounter = 0;
</script>

<script lang="ts">
	import Modal from './Modal.svelte';
	import Button from './Button.svelte';
	import TextField from './TextField.svelte';
	import InlineAlert from './InlineAlert.svelte';

	interface Props {
		open: boolean;
		title: string;
		message: string;
		confirmLabel?: string;
		danger?: boolean;
		confirmText?: string;
		error?: string;
		onConfirm: () => void | boolean | Promise<void | boolean>;
	}

	let {
		open = $bindable(),
		title,
		message,
		confirmLabel = 'Delete',
		danger = true,
		confirmText,
		error,
		onConfirm
	}: Props = $props();

	const inputId = `ui-confirm-type-input-${++confirmCounter}`;

	let typedConfirm = $state('');
	let confirming = $state(false);

	let canConfirm = $derived(
		confirmText === undefined || (confirmText !== '' && typedConfirm === confirmText)
	);

	$effect(() => {
		if (open) typedConfirm = '';
	});

	async function handleConfirm() {
		if (!canConfirm || confirming) return;
		confirming = true;
		try {
			const result = await onConfirm();
			if (result === false) return;
			typedConfirm = '';
			open = false;
		} finally {
			confirming = false;
		}
	}

	function handleCancel() {
		typedConfirm = '';
		open = false;
	}
</script>

<Modal bind:open {title} dismissible={!confirming}>
	<p class="ui-confirm-message">{message}</p>
	{#if confirmText !== undefined}
		<div class="ui-confirm-type-field">
			<label class="ui-confirm-type-label" for={inputId}>
				Type <code class="ui-confirm-code">{confirmText}</code> to confirm
			</label>
			<TextField id={inputId} bind:value={typedConfirm} />
		</div>
	{/if}
	{#if error}
		<div role="alert"><InlineAlert tone="error">{error}</InlineAlert></div>
	{/if}
	{#snippet footer()}
		<Button variant="ghost" disabled={confirming} onclick={handleCancel}>Cancel</Button>
		<Button variant={danger ? 'danger' : 'primary'} disabled={!canConfirm || confirming} onclick={handleConfirm}>
			{confirming ? 'Working…' : confirmLabel}
		</Button>
	{/snippet}
</Modal>

<style>
	.ui-confirm-message {
		font-size: 13.5px;
		color: var(--text-secondary);
		line-height: 1.55;
		margin: 0;
	}
	.ui-confirm-type-field { display: flex; flex-direction: column; gap: 8px; }
	.ui-confirm-type-label { font-size: 12.5px; color: var(--text-muted); }
	.ui-confirm-code {
		font-family: var(--font-mono);
		font-size: 12px;
		font-weight: 600;
		color: var(--text-primary);
		background: var(--md-sys-color-surface-container);
		padding: 2px 7px;
		border-radius: var(--radius-xs);
		border: 1px solid var(--border);
	}
</style>
