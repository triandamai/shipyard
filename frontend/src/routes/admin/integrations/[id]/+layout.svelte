<script lang="ts">
	import { page } from '$app/state';
	import { goto } from '$app/navigation';
	import {
		ArrowLeft,
		Building2,
		Check,
		Copy,
		Key,
		Radio,
		RefreshCw,
		Trash2
	} from '@lucide/svelte';
	import {
		Button,
		ConfirmDialog,
		EmptyState,
		InlineAlert,
		PageHeader,
		Skeleton,
		Spinner,
		Tabs,
		type TabItem
	} from '$lib/components/ui';
	import api from '$lib/api/client';
	import {
		formatIntegrationDate,
		setIntegrationDetailContext
	} from '$lib/admin/integrationDetailContext';
	import type { AdminOrg, AdminWebhook, Integration } from '$lib/api/types';

	let { children } = $props();

	let integrationId = $derived(page.params.id ?? '');

	let integration = $state<Integration | null>(null);
	let webhooks = $state<AdminWebhook[]>([]);
	let allOrgs = $state<AdminOrg[]>([]);
	let loading = $state(true);
	let error = $state<string | null>(null);

	let copiedId = $state(false);
	let deleteOpen = $state(false);
	let deleteError = $state('');

	let loadSeq = 0;

	async function loadDetail(id: string) {
		if (!id) return;
		const seq = ++loadSeq;
		loading = true;
		error = null;
		try {
			const [intRes, whRes, orgsRes] = await Promise.all([
				api.getAdminIntegrations(),
				api.getAdminIntegrationWebhooks(id),
				api.getAdminOrgs()
			]);
			if (seq !== loadSeq) return;

			if (intRes.data) {
				integration = intRes.data.find((item) => item.id === id) ?? null;
			} else {
				error = intRes.error?.message ?? 'Failed to load integration';
				integration = null;
			}

			if (whRes.data) {
				webhooks = whRes.data;
			} else if (!integration) {
				webhooks = [];
			}

			if (orgsRes.data) {
				allOrgs = orgsRes.data;
			}
		} catch (e: unknown) {
			if (seq !== loadSeq) return;
			error = e instanceof Error ? e.message : 'Failed to load integration';
		} finally {
			if (seq === loadSeq) loading = false;
		}
	}

	$effect(() => {
		const id = integrationId;
		if (id) {
			void loadDetail(id);
		}
	});

	setIntegrationDetailContext({
		get integration() {
			return integration;
		},
		get webhooks() {
			return webhooks;
		},
		get allOrgs() {
			return allOrgs;
		},
		get loading() {
			return loading;
		},
		get error() {
			return error;
		},
		refresh: () => loadDetail(integrationId)
	});

	let tabs = $derived<TabItem[]>([
		{
			id: 'keys',
			label: 'Keys',
			href: `/admin/integrations/${integrationId}/keys`,
			icon: Key,
			badge: integration ? String(integration.keys.length) : undefined
		},
		{
			id: 'webhooks',
			label: 'Webhooks',
			href: `/admin/integrations/${integrationId}/webhooks`,
			icon: Radio,
			badge: integration ? String(webhooks.length) : undefined
		},
		{
			id: 'orgs',
			label: 'Linked Orgs',
			href: `/admin/integrations/${integrationId}/orgs`,
			icon: Building2,
			badge: integration ? String(integration.org_count) : undefined
		}
	]);

	let activeTab = $derived.by(() => {
		const pathname = page.url.pathname;
		if (pathname.endsWith('/webhooks') || pathname.includes('/webhooks/')) return 'webhooks';
		if (pathname.endsWith('/orgs') || pathname.includes('/orgs/')) return 'orgs';
		return 'keys';
	});

	async function copyIntegrationId() {
		if (!integration) return;
		try {
			await navigator.clipboard.writeText(integration.id);
			copiedId = true;
			setTimeout(() => {
				copiedId = false;
			}, 1800);
		} catch {
			// clipboard unavailable
		}
	}

	async function confirmDeleteIntegration() {
		if (!integration) return false;
		deleteError = '';
		try {
			const res = await api.deleteAdminIntegration(integration.id);
			if (res.error) {
				deleteError = res.error.message;
				return false;
			}
			await goto('/admin/integrations');
			return true;
		} catch (e: unknown) {
			deleteError = e instanceof Error ? e.message : 'Failed to delete integration';
			return false;
		}
	}
</script>

<div class="int-detail-shell">
	<PageHeader
		eyebrow="Platform / Integrations"
		title={integration?.name ?? (loading ? 'Loading integration…' : 'Integration not found')}
		subtitle={integration
			? `Integration ID: ${integration.id} · Created ${formatIntegrationDate(integration.created_at)}`
			: undefined}
	>
		{#snippet actions()}
			<Button variant="secondary" size="sm" href="/admin/integrations">
				<ArrowLeft size={14} />
				Back to Integrations
			</Button>
			{#if integration}
				<Button
					variant="secondary"
					size="sm"
					onclick={copyIntegrationId}
					title="Copy Integration ID"
				>
					{#if copiedId}
						<Check size={14} />
						Copied ID
					{:else}
						<Copy size={14} />
						Copy ID
					{/if}
				</Button>
			{/if}
			<Button
				variant="secondary"
				size="sm"
				onclick={() => loadDetail(integrationId)}
				disabled={loading}
				aria-label="Refresh integration details"
			>
				{#if loading}
					<Spinner size={14} />
				{:else}
					<RefreshCw size={14} />
				{/if}
			</Button>
			{#if integration}
				<Button
					variant="danger-outline"
					size="sm"
					onclick={() => {
						deleteError = '';
						deleteOpen = true;
					}}
				>
					<Trash2 size={14} />
					Delete
				</Button>
			{/if}
		{/snippet}
	</PageHeader>

	<div class="int-tabs">
		<Tabs {tabs} value={activeTab} variant="pill" ariaLabel="Integration sections" />
	</div>

	{#if error}
		<InlineAlert tone="error">{error}</InlineAlert>
	{:else if loading && !integration}
		<div class="int-loading">
			{#each Array(4) as _}
				<Skeleton variant="row" />
			{/each}
		</div>
	{:else if !integration}
		<div class="int-not-found">
			<EmptyState
				message="Integration not found"
				sub="This platform integration does not exist or may have been deleted."
			/>
			<div class="int-not-found-cta">
				<Button variant="primary" size="sm" href="/admin/integrations">
					<ArrowLeft size={14} />
					Return to Integrations
				</Button>
			</div>
		</div>
	{:else}
		{@render children()}
	{/if}
</div>

{#if integration}
	<ConfirmDialog
		bind:open={deleteOpen}
		title={`Delete Integration — ${integration.name}`}
		message={`Are you sure you want to delete integration "${integration.name}"? All associated integration keys and outbound webhooks will be revoked immediately.`}
		confirmLabel="Delete Integration"
		danger={true}
		error={deleteError}
		onConfirm={confirmDeleteIntegration}
	/>
{/if}

<style>
	.int-detail-shell {
		width: 100%;
		min-width: 0;
		display: flex;
		flex-direction: column;
		gap: 20px;
	}
	.int-detail-shell :global(.ui-page-header) {
		margin-bottom: 0;
	}
	.int-tabs {
		overflow-x: auto;
	}
	.int-loading {
		display: flex;
		flex-direction: column;
		gap: 10px;
		padding: 16px;
		background: var(--bg-surface);
		border: 1px solid var(--border);
		border-radius: var(--radius-lg);
	}
	.int-not-found {
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: 14px;
		padding: 32px 16px;
		background: var(--bg-surface);
		border: 1px solid var(--border);
		border-radius: var(--radius-lg);
	}
	.int-not-found-cta {
		display: flex;
		justify-content: center;
	}
</style>
