<script lang="ts">
	import { page } from '$app/state';
	import { get } from 'svelte/store';
	import { goto } from '$app/navigation';
	import { Building2, Check, Copy, Plus, Unlink } from '@lucide/svelte';
	import {
		Avatar,
		Button,
		ConfirmDialog,
		DataTable,
		FormField,
		InlineAlert,
		Modal,
		Spinner,
		TextField
	} from '$lib/components/ui';
	import api from '$lib/api/client';
	import { orgStore } from '$lib/stores/org.store';
	import { getIntegrationDetailContext } from '$lib/admin/integrationDetailContext';
	import type { LinkedOrg } from '$lib/api/types';

	const ctx = getIntegrationDetailContext();

	let integrationId = $derived(page.params.id ?? '');
	let integrationName = $derived(ctx.integration?.name ?? '');

	let tableRef: { reload: () => Promise<void> } | undefined = $state();
	let mountedId = '';

	// Link Org Modal
	let showLinkModal = $state(false);
	let selectedOrgId = $state('');
	let externalId = $state('');
	let linking = $state(false);
	let linkError = $state('');

	// Unlink Dialog
	let unlinkOpen = $state(false);
	let unlinkTarget = $state<LinkedOrg | null>(null);
	let unlinkError = $state('');

	let copiedId = $state<string | null>(null);

	let linkableOrgs = $derived.by(() => {
		const linkedIds = new Set((ctx.integration?.orgs ?? []).map((o) => o.id));
		return ctx.allOrgs.filter((org) => !linkedIds.has(org.id));
	});

	$effect(() => {
		const id = integrationId;
		if (!mountedId) {
			mountedId = id;
			return;
		}
		if (id && id !== mountedId) {
			mountedId = id;
			void tableRef?.reload();
		}
	});

	async function fetchOrgsPage({
		page: pageIdx,
		pageSize,
		search
	}: {
		page: number;
		pageSize: number;
		search: string;
	}) {
		const res = await api.getAdminIntegrationOrgs(integrationId, {
			page: pageIdx + 1,
			limit: pageSize,
			search: search.trim() || undefined
		});
		if (!res.data) {
			throw new Error(res.error?.message ?? 'Failed to load linked organizations');
		}
		return {
			rows: res.data.items,
			total: res.data.total
		};
	}

	function openLinkModal() {
		selectedOrgId = linkableOrgs[0]?.id ?? '';
		externalId = '';
		linkError = '';
		showLinkModal = true;
	}

	async function handleLinkOrg() {
		if (!integrationId || !selectedOrgId) {
			linkError = 'Please select an organization';
			return;
		}
		linking = true;
		linkError = '';
		try {
			const res = await api.linkAdminIntegrationOrg(
				integrationId,
				selectedOrgId,
				externalId.trim() ? { external_id: externalId.trim() } : {}
			);
			if (res.data) {
				showLinkModal = false;
				await Promise.all([tableRef?.reload(), ctx.refresh()]);
			} else {
				linkError = res.error?.message ?? 'Failed to link organization';
			}
		} catch (e: unknown) {
			linkError = e instanceof Error ? e.message : 'Failed to link organization';
		} finally {
			linking = false;
		}
	}

	function openUnlinkDialog(org: LinkedOrg) {
		unlinkTarget = org;
		unlinkError = '';
		unlinkOpen = true;
	}

	async function confirmUnlink() {
		if (!integrationId || !unlinkTarget) return false;
		unlinkError = '';
		try {
			const res = await api.unlinkAdminIntegrationOrg(integrationId, unlinkTarget.id);
			if (res.error) {
				unlinkError = res.error.message;
				return false;
			}
			unlinkTarget = null;
			await Promise.all([tableRef?.reload(), ctx.refresh()]);
			return true;
		} catch (e: unknown) {
			unlinkError = e instanceof Error ? e.message : 'Failed to unlink organization';
			return false;
		}
	}

	function openOrg(org: LinkedOrg) {
		const matched = ctx.allOrgs.find((o) => o.id === org.id);
		const st = get(orgStore);
		const existing = st.organizations.find((o) => o.id === org.id);
		if (existing || matched) {
			orgStore.setActiveOrg({
				id: org.id,
				name: org.name,
				slug: org.slug,
				plan_id: existing?.plan_id ?? null,
				created_at: matched?.created_at ?? existing?.created_at ?? new Date().toISOString()
			});
		}
		void goto(`/orgs/${org.slug}`);
	}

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

	const avaTones: Array<'blue' | 'green' | 'red' | 'yellow' | 'purple'> = [
		'blue',
		'purple',
		'green',
		'yellow',
		'red'
	];
	function avaTone(name: string): 'blue' | 'green' | 'red' | 'yellow' | 'purple' {
		return avaTones[(name.charCodeAt(0) || 0) % avaTones.length];
	}
</script>

<DataTable
	bind:this={tableRef}
	fetchPage={fetchOrgsPage}
	rowKey={(o) => o.id}
	pageSize={20}
	columns={[
		{ key: 'org', label: 'Organization', width: '32%' },
		{ key: 'slug', label: 'Slug', width: '22%' },
		{ key: 'external_id', label: 'External ID', width: '24%' },
		{ key: 'actions', label: 'Actions', width: '22%' }
	]}
	emptyMessage="No organizations linked to this integration yet."
>
	{#snippet toolbar()}
		<Button variant="primary" size="sm" onclick={openLinkModal}>
			<Plus size={14} />
			Link Organization
		</Button>
	{/snippet}

	{#snippet row(org)}
		<tr>
			<td>
				<div class="org-cell">
					<Avatar initials={org.name[0] ?? 'O'} tone={avaTone(org.name)} size={28} />
					<span class="org-name" title={org.name}>{org.name}</span>
				</div>
			</td>
			<td>
				<code class="code-val">{org.slug}</code>
			</td>
			<td>
				{#if org.external_id}
					<button
						type="button"
						class="mono-chip"
						onclick={() => copyText(org.external_id!, org.id)}
						title="Click to copy External ID"
					>
						<span>{org.external_id}</span>
						{#if copiedId === org.id}
							<Check size={11} class="copied-icon" />
						{:else}
							<Copy size={11} />
						{/if}
					</button>
				{:else}
					<span class="muted-dash">—</span>
				{/if}
			</td>
			<td>
				<div class="row-actions">
					<Button
						variant="secondary"
						size="sm"
						href="/orgs/{org.slug}"
						onclick={(e) => {
							e?.preventDefault?.();
							openOrg(org);
						}}
					>
						Open
					</Button>
					<Button
						variant="danger-outline"
						size="sm"
						onclick={() => openUnlinkDialog(org)}
					>
						<Unlink size={13} />
						Unlink
					</Button>
				</div>
			</td>
		</tr>
	{/snippet}
</DataTable>

<!-- Link Organization Modal -->
<Modal bind:open={showLinkModal} title={`Link Organization to '${integrationName}'`}>
	<form
		onsubmit={(e) => {
			e.preventDefault();
			void handleLinkOrg();
		}}
		class="dialog-form"
	>
		{#if linkError}
			<InlineAlert tone="error">{linkError}</InlineAlert>
		{/if}

		<div class="info-callout">
			Linking an organization allows this integration's scoped keys (<code>ship_int_...</code>) to orchestrate its dev databases, apps, and environments.
		</div>

		<FormField label="Organization">
			{#if linkableOrgs.length === 0}
				<p class="form-hint-empty">No unlinked organizations found in Shipyard.</p>
			{:else}
				<select class="drydock-select" bind:value={selectedOrgId} required>
					<option value="" disabled>Select an organization…</option>
					{#each linkableOrgs as org}
						<option value={org.id}>{org.name} ({org.slug})</option>
					{/each}
				</select>
			{/if}
		</FormField>

		<FormField
			label="External ID (optional)"
			hint="Identifier your orchestrator uses for this organization (defaults to org slug)."
		>
			<TextField bind:value={externalId} placeholder="e.g. org_2Nf8sK" />
		</FormField>

		<div class="modal-buttons">
			<Button variant="secondary" onclick={() => (showLinkModal = false)}>Cancel</Button>
			<Button variant="primary" type="submit" disabled={linking || !selectedOrgId}>
				{#if linking}
					<Spinner size={14} /> Linking…
				{:else}
					Link Organization
				{/if}
			</Button>
		</div>
	</form>
</Modal>

<!-- Unlink Confirmation Dialog -->
<ConfirmDialog
	bind:open={unlinkOpen}
	title="Unlink Organization"
	message="Are you sure you want to unlink '{unlinkTarget?.name}'? The organization and its projects will remain in Shipyard, but external platform keys will no longer be able to manage it."
	confirmLabel="Unlink Organization"
	danger={true}
	error={unlinkError}
	onConfirm={confirmUnlink}
/>

<style>
	.org-cell {
		display: flex;
		align-items: center;
		gap: 10px;
		min-width: 0;
	}
	.org-name {
		font-weight: 600;
		color: var(--text-primary);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.code-val {
		font-family: var(--font-mono);
		font-size: 11.5px;
		background: var(--bg-elevated);
		padding: 2px 6px;
		border-radius: var(--radius-sm);
		border: 1px solid var(--border);
		color: var(--text-secondary);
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
	.muted-dash {
		color: var(--text-dim);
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
		padding: 10px 12px;
		border-radius: var(--radius-md);
		background: var(--bg-elevated);
		border: 1px solid var(--border);
		font-size: 12px;
		color: var(--text-muted);
		line-height: 1.5;
	}
	.drydock-select {
		width: 100%;
		padding: 8px 10px;
		font-family: var(--font-sans);
		font-size: 13px;
		border-radius: var(--radius-md);
		background: var(--bg-surface);
		border: 1px solid var(--border-control);
		color: var(--text-primary);
	}
	.drydock-select:focus {
		outline: none;
		box-shadow: var(--focus-ring);
	}
	.form-hint-empty {
		font-size: 12px;
		color: var(--text-muted);
		margin: 0;
	}
	.modal-buttons {
		display: flex;
		justify-content: flex-end;
		gap: 8px;
		padding-top: 4px;
	}
</style>
