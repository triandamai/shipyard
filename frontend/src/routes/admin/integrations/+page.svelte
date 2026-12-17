<script lang="ts">
	import { onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import { Blocks, Check, Copy, Plus, RefreshCw, Trash2 } from '@lucide/svelte';
	import {
		Badge,
		Button,
		ConfirmDialog,
		DataTable,
		FormField,
		InlineAlert,
		Modal,
		PageHeader,
		Skeleton,
		Spinner,
		TextField
	} from '$lib/components/ui';
	import api from '$lib/api/client';
	import { formatIntegrationDate } from '$lib/admin/integrationDetailContext';
	import type { AdminWebhook, Integration } from '$lib/api/types';

	interface IntegrationRow {
		id: string;
		name: string;
		created_at: string;
		org_count: number;
		active_keys: number;
		total_keys: number;
		webhook_count: number;
	}

	let integrations = $state<Integration[]>([]);
	let webhooksByIntegration = $state<Record<string, AdminWebhook[]>>({});
	let loading = $state(true);
	let error = $state<string | null>(null);

	// Create Integration Modal
	let showCreateModal = $state(false);
	let newIntegrationName = $state('');
	let creatingIntegration = $state(false);
	let createIntegrationError = $state('');

	// Delete Integration Dialog
	let deleteDialogOpen = $state(false);
	let deleteTarget = $state<{ id: string; name: string } | null>(null);
	let deleteError = $state('');

	// Copy feedback
	let copiedId = $state<string | null>(null);

	let rows = $derived<IntegrationRow[]>(
		integrations.map((i) => ({
			id: i.id,
			name: i.name,
			created_at: i.created_at,
			org_count: i.org_count,
			active_keys: i.keys.filter((k) => !k.revoked_at).length,
			total_keys: i.keys.length,
			webhook_count: (webhooksByIntegration[i.id] ?? []).length
		}))
	);

	onMount(() => {
		void loadData();
	});

	async function loadData() {
		loading = true;
		error = null;
		try {
			const res = await api.getAdminIntegrations();
			if (res.data) {
				integrations = res.data;
				const whResults = await Promise.all(
					res.data.map((item) => api.getAdminIntegrationWebhooks(item.id))
				);
				const map: Record<string, AdminWebhook[]> = {};
				for (let idx = 0; idx < res.data.length; idx++) {
					map[res.data[idx].id] = whResults[idx].data ?? [];
				}
				webhooksByIntegration = map;
			} else {
				error = res.error?.message ?? 'Failed to load integrations';
			}
		} catch (e: unknown) {
			error = e instanceof Error ? e.message : 'Failed to load integrations';
		} finally {
			loading = false;
		}
	}

	async function copyId(text: string, id: string, e: MouseEvent) {
		e.stopPropagation();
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

	function openCreateModal() {
		newIntegrationName = '';
		createIntegrationError = '';
		showCreateModal = true;
	}

	async function handleCreateIntegration() {
		const name = newIntegrationName.trim();
		if (!name) {
			createIntegrationError = 'Name is required';
			return;
		}

		creatingIntegration = true;
		createIntegrationError = '';
		try {
			const res = await api.createAdminIntegration({ name });
			if (res.data) {
				showCreateModal = false;
				await loadData();
			} else {
				createIntegrationError = res.error?.message ?? 'Failed to create integration';
			}
		} catch (e: unknown) {
			createIntegrationError = e instanceof Error ? e.message : 'Failed to create integration';
		} finally {
			creatingIntegration = false;
		}
	}

	function promptDelete(row: IntegrationRow, e: MouseEvent) {
		e.stopPropagation();
		deleteTarget = { id: row.id, name: row.name };
		deleteError = '';
		deleteDialogOpen = true;
	}

	async function confirmDeleteIntegration() {
		if (!deleteTarget) return false;
		deleteError = '';
		try {
			const res = await api.deleteAdminIntegration(deleteTarget.id);
			if (res.error) {
				deleteError = res.error.message;
				return false;
			}
			deleteTarget = null;
			await loadData();
			return true;
		} catch (e: unknown) {
			deleteError = e instanceof Error ? e.message : 'Failed to delete integration';
			return false;
		}
	}
</script>

<PageHeader
	eyebrow="Platform"
	title="Integrations"
	subtitle="Configure external agent orchestrators (like Nomi) that manage organizations, dev databases, and apps."
>
	{#snippet actions()}
		<Badge tone="neutral">{rows.length} total</Badge>
		<Button
			variant="secondary"
			size="sm"
			onclick={loadData}
			disabled={loading}
			aria-label="Refresh integrations list"
		>
			{#if loading}
				<Spinner size={14} />
			{:else}
				<RefreshCw size={14} />
			{/if}
		</Button>
		<Button variant="primary" size="sm" onclick={openCreateModal}>
			<Plus size={14} />
			New Integration
		</Button>
	{/snippet}
</PageHeader>

{#if error}
	<InlineAlert tone="error">{error}</InlineAlert>
{:else if loading && integrations.length === 0}
	<div class="int-skeleton">
		{#each Array(4) as _}
			<Skeleton variant="row" />
		{/each}
	</div>
{:else}
	<DataTable
		items={rows}
		rowKey={(r) => r.id}
		searchFields={['name', 'id']}
		columns={[
			{ key: 'name', label: 'Integration', width: '32%' },
			{ key: 'keys', label: 'Keys', width: '16%' },
			{ key: 'webhooks', label: 'Webhooks', width: '12%' },
			{ key: 'orgs', label: 'Linked Orgs', width: '12%' },
			{ key: 'created', label: 'Created', width: '12%' },
			{ key: 'actions', label: 'Actions', width: '16%' }
		]}
		emptyMessage="No platform integrations yet. Click New Integration to create scoped credentials for external agent orchestrators."
	>
		{#snippet row(item)}
			<tr
				class="int-row"
				onclick={() => goto(`/admin/integrations/${item.id}/keys`)}
			>
				<td>
					<div class="int-name-cell">
						<div class="int-icon">
							<Blocks size={15} />
						</div>
						<div class="int-info">
							<a
								href="/admin/integrations/{item.id}/keys"
								class="int-link"
								onclick={(e) => e.stopPropagation()}
							>
								{item.name}
							</a>
							<button
								type="button"
								class="id-chip"
								onclick={(e) => copyId(item.id, item.id, e)}
								title="Click to copy Integration ID"
							>
								<span>{item.id.slice(0, 8)}…{item.id.slice(-4)}</span>
								{#if copiedId === item.id}
									<Check size={10} class="id-copied" />
								{:else}
									<Copy size={10} />
								{/if}
							</button>
						</div>
					</div>
				</td>
				<td>
					<div class="keys-cell">
						<Badge tone={item.active_keys > 0 ? 'green' : 'neutral'}>
							{item.active_keys} active
						</Badge>
						{#if item.total_keys > item.active_keys}
							<span class="keys-total">/ {item.total_keys}</span>
						{/if}
					</div>
				</td>
				<td>
					<Badge tone={item.webhook_count > 0 ? 'blue' : 'neutral'}>
						{item.webhook_count}
					</Badge>
				</td>
				<td class="num-cell">{item.org_count}</td>
				<td class="date-cell">{formatIntegrationDate(item.created_at)}</td>
				<td>
					<div class="row-actions">
						<Button
							variant="secondary"
							size="sm"
							href="/admin/integrations/{item.id}/keys"
							onclick={(e) => e.stopPropagation()}
						>
							Open
						</Button>
						<Button
							variant="danger-outline"
							size="sm"
							aria-label="Delete integration {item.name}"
							onclick={(e) => promptDelete(item, e)}
						>
							<Trash2 size={13} />
							Delete
						</Button>
					</div>
				</td>
			</tr>
		{/snippet}
	</DataTable>
{/if}

<!-- Create Integration Modal -->
<Modal bind:open={showCreateModal} title="Create Platform Integration">
	<form
		onsubmit={(e) => {
			e.preventDefault();
			void handleCreateIntegration();
		}}
		class="dialog-form"
	>
		{#if createIntegrationError}
			<InlineAlert tone="error">{createIntegrationError}</InlineAlert>
		{/if}

		<FormField
			label="Integration Name"
			hint="e.g. 'nomi', 'deploy-agent', or your platform's name (1–64 characters)."
		>
			<TextField bind:value={newIntegrationName} placeholder="nomi" autofocus />
		</FormField>

		<div class="info-callout">
			<p class="info-callout-title">What is a platform integration?</p>
			<p>
				An integration represents an external orchestrator (like Nomi) that manages tenant organizations, dev databases, and published apps via dedicated <code>ship_int_...</code> credentials.
			</p>
		</div>

		<div class="modal-buttons">
			<Button variant="secondary" onclick={() => (showCreateModal = false)}>Cancel</Button>
			<Button
				variant="primary"
				type="submit"
				disabled={creatingIntegration || !newIntegrationName.trim()}
			>
				{#if creatingIntegration}
					<Spinner size={14} />
				{:else}
					Create Integration
				{/if}
			</Button>
		</div>
	</form>
</Modal>

<!-- Confirm Delete Integration Dialog -->
<ConfirmDialog
	bind:open={deleteDialogOpen}
	title="Delete Platform Integration"
	message="Are you sure you want to delete integration '{deleteTarget?.name}'? All associated integration keys and webhooks will be immediately revoked."
	confirmLabel="Delete Integration"
	danger={true}
	error={deleteError}
	onConfirm={confirmDeleteIntegration}
/>

<style>
	.int-skeleton {
		display: flex;
		flex-direction: column;
		gap: 10px;
		padding: 16px 18px;
		background: var(--bg-surface);
		border: 1px solid var(--border);
		border-radius: var(--radius-lg);
	}

	:global(.int-row) {
		cursor: pointer;
	}

	.int-name-cell {
		display: flex;
		align-items: center;
		gap: 10px;
		min-width: 0;
	}
	.int-icon {
		width: 32px;
		height: 32px;
		border-radius: var(--radius-sm);
		background: var(--bg-elevated);
		border: 1px solid var(--border);
		color: var(--text-primary);
		display: flex;
		align-items: center;
		justify-content: center;
		flex-shrink: 0;
	}
	.int-info {
		display: flex;
		flex-direction: column;
		align-items: flex-start;
		gap: 3px;
		min-width: 0;
	}
	.int-link {
		font-size: 13.5px;
		font-weight: 600;
		color: var(--text-primary);
		text-decoration: none;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.int-link:hover {
		color: var(--accent);
		text-decoration: underline;
	}

	.id-chip {
		display: inline-flex;
		align-items: center;
		gap: 4px;
		padding: 1px 6px;
		font-family: var(--font-mono);
		font-size: 10.5px;
		background: var(--bg-elevated);
		color: var(--text-secondary);
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
		cursor: pointer;
		transition: color var(--transition-fast), border-color var(--transition-fast);
	}
	.id-chip:hover {
		color: var(--text-primary);
		border-color: var(--border-hover);
	}
	:global(.id-copied) {
		color: var(--accent-green);
	}

	.keys-cell {
		display: inline-flex;
		align-items: center;
		gap: 6px;
	}
	.keys-total {
		font-size: 11.5px;
		color: var(--text-dim);
		font-variant-numeric: tabular-nums;
	}
	.num-cell {
		font-variant-numeric: tabular-nums;
		color: var(--text-secondary);
	}
	.date-cell {
		font-size: 12px;
		color: var(--text-muted);
		white-space: nowrap;
	}
	.row-actions {
		display: flex;
		justify-content: flex-end;
		gap: 6px;
		flex-wrap: wrap;
	}

	.dialog-form {
		display: flex;
		flex-direction: column;
		gap: 16px;
	}
	.info-callout {
		padding: 12px 14px;
		border-radius: var(--radius-md);
		background: var(--bg-elevated);
		border: 1px solid var(--border);
		font-size: 12px;
		color: var(--text-muted);
		line-height: 1.5;
	}
	.info-callout-title {
		margin: 0 0 4px;
		font-weight: 600;
		color: var(--text-primary);
	}
	.info-callout p:last-child {
		margin: 0;
	}
	.modal-buttons {
		display: flex;
		justify-content: flex-end;
		gap: 8px;
		padding-top: 4px;
	}
</style>
