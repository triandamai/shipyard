<script lang="ts" module>
	let modalCounter = 0;
</script>

<script lang="ts">
	import type { Snippet } from 'svelte';

	interface Props {
		open: boolean;
		title: string;
		children: Snippet;
		footer?: Snippet;
		/** When false, Escape and scrim clicks do not close the dialog. */
		dismissible?: boolean;
		/** Max width override (e.g. '520px', '480px') */
		maxWidth?: string;
	}

	let { open = $bindable(), title, children, footer, dismissible = true, maxWidth }: Props = $props();

	const titleId = `ui-modal-title-${++modalCounter}`;
	const FOCUSABLE =
		'a[href], button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])';

	let dialogEl: HTMLDivElement | undefined = $state();
	let returnFocusTo: HTMLElement | null = null;

	function close() {
		open = false;
	}

	function onKeydown(e: KeyboardEvent) {
		if (e.key === 'Escape') {
			e.stopPropagation();
			if (dismissible) close();
			return;
		}
		if (e.key !== 'Tab' || !dialogEl) return;
		const items = [...dialogEl.querySelectorAll<HTMLElement>(FOCUSABLE)];
		if (items.length === 0) {
			e.preventDefault();
			dialogEl.focus();
			return;
		}
		const first = items[0];
		const last = items[items.length - 1];
		const active = document.activeElement;
		if (e.shiftKey && (active === first || active === dialogEl)) {
			e.preventDefault();
			last.focus();
		} else if (!e.shiftKey && active === last) {
			e.preventDefault();
			first.focus();
		}
	}

	$effect(() => {
		if (!open) return;
		returnFocusTo = document.activeElement as HTMLElement | null;
		dialogEl?.focus();
		return () => returnFocusTo?.focus();
	});
</script>

{#if open}
	<div class="ui-modal-scrim" role="presentation" onclick={() => { if (dismissible) close(); }}>
		<div
			class="ui-modal"
			role="dialog"
			aria-modal="true"
			aria-labelledby={titleId}
			tabindex="-1"
			style={maxWidth ? `max-width: ${maxWidth};` : undefined}
			bind:this={dialogEl}
			onclick={(e) => e.stopPropagation()}
			onkeydown={onKeydown}
		>
			<div class="ui-modal-header">
				<span id={titleId}>{title}</span>
			</div>
			<div class="ui-modal-body">
				{@render children()}
			</div>
			{#if footer}
				<div class="ui-modal-footer">
					{@render footer()}
				</div>
			{/if}
		</div>
	</div>
{/if}

<style>
	.ui-modal-scrim {
		position: fixed;
		inset: 0;
		background: rgba(13, 17, 24, 0.52);
		backdrop-filter: blur(4px);
		-webkit-backdrop-filter: blur(4px);
		display: flex;
		align-items: center;
		justify-content: center;
		z-index: 500;
		padding: 16px;
		animation: ui-scrim-in var(--transition-fast);
	}
	.ui-modal {
		background: var(--bg-surface);
		border: 1px solid var(--border);
		border-radius: var(--radius-xl);
		width: 100%;
		max-width: 460px;
		box-shadow: var(--shadow-lg);
		outline: none;
		max-height: calc(100vh - 32px);
		max-height: calc(100dvh - 32px);
		display: flex;
		flex-direction: column;
		overflow: hidden;
		animation: ui-modal-in var(--spring-spatial);
	}
	@keyframes ui-scrim-in {
		from { opacity: 0; }
		to   { opacity: 1; }
	}
	@keyframes ui-modal-in {
		from { opacity: 0; transform: scale(0.94) translateY(8px); }
		to   { opacity: 1; transform: scale(1) translateY(0); }
	}
	.ui-modal-header {
		padding: 20px 24px 12px;
		font-size: 18px;
		font-weight: 700;
		letter-spacing: -0.02em;
		color: var(--text-primary);
		flex-shrink: 0;
	}
	.ui-modal-body {
		padding: 4px 24px 20px;
		display: flex;
		flex-direction: column;
		gap: 14px;
		overflow-y: auto;
		flex: 1;
		min-height: 0;
	}
	.ui-modal-footer {
		display: flex;
		justify-content: flex-end;
		align-items: center;
		gap: 10px;
		padding: 14px 24px 20px;
		border-top: 1px solid var(--border);
		background: var(--md-sys-color-surface-container-low);
	}
	@media (max-width: 639px) {
		.ui-modal-scrim { padding: 10px; }
		.ui-modal { border-radius: var(--radius-lg); max-height: calc(100dvh - 20px); }
		.ui-modal-header { padding: 16px 16px 10px; font-size: 16.5px; }
		.ui-modal-body { padding: 4px 16px 16px; }
		.ui-modal-footer { padding: 12px 16px 16px; flex-wrap: wrap; }
	}
</style>
