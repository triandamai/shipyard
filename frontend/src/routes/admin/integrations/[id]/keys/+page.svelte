<script lang="ts">
	import { Check, Copy, Eye, EyeOff, Key, Plus } from '@lucide/svelte';
	import {
		Badge,
		Button,
		Checkbox,
		ConfirmDialog,
		DataTable,
		FormField,
		InlineAlert,
		Modal,
		Spinner,
		TextField
	} from '$lib/components/ui';
	import api from '$lib/api/client';
	import McpConnectCard from '$lib/components/McpConnectCard.svelte';
	import {
		formatIntegrationDate,
		getIntegrationDetailContext
	} from '$lib/admin/integrationDetailContext';
	import type { CreatedIntegrationKey, IntegrationKey } from '$lib/api/types';

	const ctx = getIntegrationDetailContext();

	let keys = $derived(ctx.integration?.keys ?? []);
	let integrationId = $derived(ctx.integration?.id ?? '');
	let integrationName = $derived(ctx.integration?.name ?? '');

	// Mint Key Modal
	let showMintModal = $state(false);
	let newKeyName = $state('');
	let keyScopeManage = $state(true);
	let keyScopeReveal = $state(false);
	let minting = $state(false);
	let mintError = $state('');

	// One-time Key Reveal Modal
	let showCreatedModal = $state(false);
	let createdKeyInfo = $state<CreatedIntegrationKey | null>(null);
	let keyRevealed = $state(false);

	// Revoke Key Dialog
	let revokeOpen = $state(false);
	let revokeTarget = $state<IntegrationKey | null>(null);
	let revokeError = $state('');

	// Copy feedback
	let copiedId = $state<string | null>(null);

	async function copyText(text: string, id: string) {
		try {
			await navigator.clipboard.writeText(text);
			copiedId = id;
			setTimeout(() => {
				if (copiedId === id) copiedId = null;
			}, 1800);
		} catch {
			// clipboard unavailable
		}
	}

	function openMintModal() {
		newKeyName = integrationName ? `${integrationName}-agent` : '';
		keyScopeManage = true;
		keyScopeReveal = false;
		mintError = '';
		showMintModal = true;
	}

	async function handleMintKey() {
		if (!integrationId) return;
		const name = newKeyName.trim();
		if (!name) {
			mintError = 'Key name is required';
			return;
		}
		const scopes: string[] = [];
		if (keyScopeManage) scopes.push('manage');
		if (keyScopeReveal) scopes.push('secrets:reveal');
		if (scopes.length === 0) {
			mintError = 'At least one scope must be selected';
			return;
		}

		minting = true;
		mintError = '';
		try {
			const res = await api.createAdminIntegrationKey(integrationId, { name, scopes });
			if (res.data) {
				showMintModal = false;
				createdKeyInfo = res.data;
				keyRevealed = false;
				showCreatedModal = true;
				await ctx.refresh();
			} else {
				mintError = res.error?.message ?? 'Failed to mint key';
			}
		} catch (e: unknown) {
			mintError = e instanceof Error ? e.message : 'Failed to mint key';
		} finally {
			minting = false;
		}
	}

	function openRevokeDialog(key: IntegrationKey) {
		revokeTarget = key;
		revokeError = '';
		revokeOpen = true;
	}

	async function confirmRevokeKey() {
		if (!integrationId || !revokeTarget) return false;
		revokeError = '';
		try {
			const res = await api.revokeAdminIntegrationKey(integrationId, revokeTarget.id);
			if (res.error) {
				revokeError = res.error.message;
				return false;
			}
			revokeTarget = null;
			await ctx.refresh();
			return true;
		} catch (e: unknown) {
			revokeError = e instanceof Error ? e.message : 'Failed to revoke key';
			return false;
		}
	}
</script>

<div class="keys-page">
	<DataTable
		items={keys}
		rowKey={(k) => k.id}
		searchFields={['name', 'prefix']}
		columns={[
			{ key: 'name', label: 'Key Name', width: '22%' },
			{ key: 'prefix', label: 'Prefix', width: '16%' },
			{ key: 'scopes', label: 'Scopes', width: '20%' },
			{ key: 'status', label: 'Status', width: '10%' },
			{ key: 'created', label: 'Created', width: '11%' },
			{ key: 'last_used', label: 'Last Used', width: '11%' },
			{ key: 'actions', label: 'Actions', width: '10%' }
		]}
		emptyMessage="No keys minted yet. Click Mint Key to create scoped credentials."
	>
		{#snippet toolbar()}
			<Button variant="primary" size="sm" onclick={openMintModal}>
				<Plus size={14} />
				Mint Key
			</Button>
			<Badge tone="neutral">Prefix: ship_int_</Badge>
		{/snippet}

		{#snippet row(key)}
			<tr>
				<td>
					<div class="key-name-cell">
						<div class="key-icon">
							<Key size={14} />
						</div>
						<span class="key-name">{key.name}</span>
					</div>
				</td>
				<td>
					<button
						type="button"
						class="mono-chip"
						onclick={() => copyText(key.prefix, key.id)}
						title="Copy key prefix"
					>
						<span>{key.prefix}…</span>
						{#if copiedId === key.id}
							<Check size={11} class="copied-icon" />
						{:else}
							<Copy size={11} />
						{/if}
					</button>
				</td>
				<td>
					<div class="scopes-wrap">
						{#each key.scopes as sc}
							<Badge tone={sc === 'secrets:reveal' ? 'yellow' : 'blue'}>{sc}</Badge>
						{/each}
					</div>
				</td>
				<td>
					{#if key.revoked_at}
						<Badge tone="red">Revoked</Badge>
					{:else}
						<Badge tone="green">Active</Badge>
					{/if}
				</td>
				<td class="date-cell">{formatIntegrationDate(key.created_at)}</td>
				<td class="date-cell">
					{key.last_used_at ? formatIntegrationDate(key.last_used_at) : 'Never'}
				</td>
				<td>
					<div class="row-actions">
						{#if !key.revoked_at}
							<Button
								variant="danger-outline"
								size="sm"
								onclick={() => openRevokeDialog(key)}
							>
								Revoke
							</Button>
						{:else}
							<span class="muted-dash">—</span>
						{/if}
					</div>
				</td>
			</tr>
		{/snippet}
	</DataTable>

	<McpConnectCard mode="integration" token={createdKeyInfo?.key ?? null} />
</div>

<!-- Mint Key Modal -->
<Modal bind:open={showMintModal} title={`Mint Integration Key for '${integrationName}'`}>
	<form
		onsubmit={(e) => {
			e.preventDefault();
			void handleMintKey();
		}}
		class="dialog-form"
	>
		{#if mintError}
			<InlineAlert tone="error">{mintError}</InlineAlert>
		{/if}

		<FormField
			label="Key Identifier / Name"
			hint="Helps identify where this key is stored (e.g. 'nomi-agent', 'nomi-server')."
		>
			<TextField bind:value={newKeyName} placeholder="nomi-agent" autofocus />
		</FormField>

		<div class="scope-fieldset">
			<span class="scope-legend">Key Scopes</span>
			<div class="scope-options">
				<label class="scope-option">
					<Checkbox bind:checked={keyScopeManage} />
					<div class="scope-desc">
						<span class="scope-name">manage</span>
						<p class="scope-sub">
							Full orchestration — create & manage apps, environments, dev databases, publish zips, and domains.
						</p>
					</div>
				</label>
				<label class="scope-option scope-option--bordered">
					<Checkbox bind:checked={keyScopeReveal} />
					<div class="scope-desc">
						<span class="scope-name scope-name--reveal">secrets:reveal</span>
						<p class="scope-sub">
							Secret reveal capability — decrypt and read raw environment variables and database passwords. Recommended for server-side code only.
						</p>
					</div>
				</label>
			</div>
		</div>

		<div class="modal-buttons">
			<Button variant="secondary" onclick={() => (showMintModal = false)}>Cancel</Button>
			<Button
				variant="primary"
				type="submit"
				disabled={minting || !newKeyName.trim() || (!keyScopeManage && !keyScopeReveal)}
			>
				{#if minting}
					<Spinner size={14} />
				{:else}
					Mint Key
				{/if}
			</Button>
		</div>
	</form>
</Modal>

<!-- One-Time Key Reveal Modal -->
<Modal bind:open={showCreatedModal} title="Integration Key Generated">
	{#if createdKeyInfo}
		<div class="dialog-form">
			<InlineAlert tone="warning">
				{createdKeyInfo.note ?? 'Store this key now. It will not be shown again.'}
			</InlineAlert>

			<FormField label="Full API Key">
				<div class="reveal-key-row">
					<input
						type={keyRevealed ? 'text' : 'password'}
						readonly
						value={createdKeyInfo.key}
						class="key-mono-input"
					/>
					<Button
						variant="secondary"
						size="sm"
						onclick={() => (keyRevealed = !keyRevealed)}
						title={keyRevealed ? 'Hide key' : 'Show key'}
						aria-label={keyRevealed ? 'Hide key' : 'Show key'}
					>
						{#if keyRevealed}
							<EyeOff size={14} />
						{:else}
							<Eye size={14} />
						{/if}
					</Button>
					<Button
						variant="primary"
						size="sm"
						onclick={() => copyText(createdKeyInfo!.key, 'created-key')}
					>
						{#if copiedId === 'created-key'}
							<Check size={14} />
							Copied
						{:else}
							<Copy size={14} />
							Copy
						{/if}
					</Button>
				</div>
			</FormField>

			<div class="terminal-snippet">
				<p class="terminal-snippet-title">Quick setup snippet:</p>
				<pre class="terminal-code">SHIPYARD_URL={typeof window !== 'undefined' ? window.location.origin : 'https://your-shipyard.com'}/openapi/v1/integration
SHIPYARD_KEY={createdKeyInfo.key}</pre>
			</div>

			<div class="modal-buttons">
				<Button variant="primary" onclick={() => (showCreatedModal = false)}>
					I Have Stored the Key
				</Button>
			</div>
		</div>
	{/if}
</Modal>

<!-- Confirm Revoke Key Dialog -->
<ConfirmDialog
	bind:open={revokeOpen}
	title="Revoke Integration Key"
	message="Are you sure you want to revoke key '{revokeTarget?.name}'? Any services or agent tools using this key will immediately be denied access."
	confirmLabel="Revoke Key"
	danger={true}
	error={revokeError}
	onConfirm={confirmRevokeKey}
/>

<style>
	.keys-page {
		display: flex;
		flex-direction: column;
		gap: 20px;
		min-width: 0;
	}

	.key-name-cell {
		display: flex;
		align-items: center;
		gap: 10px;
		min-width: 0;
	}
	.key-icon {
		width: 28px;
		height: 28px;
		border-radius: var(--radius-sm);
		background: var(--bg-elevated);
		border: 1px solid var(--border);
		color: var(--text-secondary);
		display: flex;
		align-items: center;
		justify-content: center;
		flex-shrink: 0;
	}
	.key-name {
		font-weight: 600;
		color: var(--text-primary);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}

	.mono-chip {
		display: inline-flex;
		align-items: center;
		gap: 6px;
		font-family: var(--font-mono);
		font-size: 11.5px;
		background: var(--bg-elevated);
		color: var(--text-secondary);
		border: 1px solid var(--border);
		padding: 3px 8px;
		border-radius: var(--radius-sm);
		cursor: pointer;
		transition: color var(--transition-fast), border-color var(--transition-fast), background var(--transition-fast);
	}
	.mono-chip:hover {
		background: var(--bg-hover);
		color: var(--text-primary);
		border-color: var(--border-hover);
	}
	:global(.copied-icon) {
		color: var(--accent-green);
	}

	.scopes-wrap {
		display: flex;
		align-items: center;
		gap: 6px;
		flex-wrap: wrap;
	}
	.date-cell {
		font-size: 12px;
		color: var(--text-muted);
		white-space: nowrap;
	}
	.row-actions {
		display: flex;
		justify-content: flex-end;
	}
	.muted-dash {
		color: var(--text-dim);
	}

	.dialog-form {
		display: flex;
		flex-direction: column;
		gap: 16px;
	}
	.scope-fieldset {
		display: flex;
		flex-direction: column;
		gap: 8px;
	}
	.scope-legend {
		font-size: 12px;
		font-weight: 600;
		color: var(--text-secondary);
	}
	.scope-options {
		display: flex;
		flex-direction: column;
		border: 1px solid var(--border);
		border-radius: var(--radius-md);
		background: var(--bg-elevated);
		overflow: hidden;
	}
	.scope-option {
		display: flex;
		align-items: flex-start;
		gap: 10px;
		padding: 12px;
		cursor: pointer;
		transition: background var(--transition-fast);
	}
	.scope-option:hover {
		background: var(--bg-hover);
	}
	.scope-option--bordered {
		border-top: 1px solid var(--border);
	}
	.scope-desc {
		display: flex;
		flex-direction: column;
		gap: 2px;
	}
	.scope-name {
		font-family: var(--font-mono);
		font-size: 12px;
		font-weight: 600;
		color: var(--accent);
	}
	.scope-name--reveal {
		color: var(--accent-yellow-text);
	}
	.scope-sub {
		margin: 0;
		font-size: 11.5px;
		color: var(--text-muted);
		line-height: 1.4;
	}

	.reveal-key-row {
		display: flex;
		align-items: center;
		gap: 8px;
	}
	.key-mono-input {
		flex: 1;
		min-width: 0;
		font-family: var(--font-mono);
		font-size: 12px;
		padding: 8px 10px;
		border-radius: var(--radius-md);
		border: 1px solid var(--border);
		background: var(--bg-elevated);
		color: var(--text-primary);
	}
	.terminal-snippet {
		padding: 12px;
		border-radius: var(--radius-md);
		background: var(--bg-elevated);
		border: 1px solid var(--border);
		display: flex;
		flex-direction: column;
		gap: 6px;
	}
	.terminal-snippet-title {
		margin: 0;
		font-size: 11.5px;
		font-weight: 600;
		color: var(--text-muted);
	}
	.terminal-code {
		margin: 0;
		font-family: var(--font-mono);
		font-size: 11.5px;
		color: var(--text-primary);
		overflow-x: auto;
	}
	.modal-buttons {
		display: flex;
		justify-content: flex-end;
		gap: 8px;
		padding-top: 4px;
	}
</style>
