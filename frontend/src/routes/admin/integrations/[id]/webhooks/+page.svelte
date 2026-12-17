<script lang="ts">
	import { Check, Copy, Eye, EyeOff, Plus, Radio, Send, Trash2 } from '@lucide/svelte';
	import {
		Badge,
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
	import {
		formatIntegrationDate,
		getIntegrationDetailContext
	} from '$lib/admin/integrationDetailContext';
	import type { AdminWebhook, CreatedAdminWebhook, WebhookTestResult } from '$lib/api/types';

	const ctx = getIntegrationDetailContext();

	let webhooks = $derived(ctx.webhooks);
	let integrationId = $derived(ctx.integration?.id ?? '');
	let integrationName = $derived(ctx.integration?.name ?? '');

	// Register Webhook Modal
	let showCreateModal = $state(false);
	let webhookUrl = $state('');
	let webhookEventsPattern = $state('*');
	let webhookOrgExternalId = $state('');
	let creatingWebhook = $state(false);
	let createWebhookError = $state('');

	// One-time Webhook Secret Reveal Modal
	let showCreatedModal = $state(false);
	let createdWebhookInfo = $state<CreatedAdminWebhook | null>(null);
	let secretRevealed = $state(false);

	// Test Webhook Outcome Modal
	let testingWebhookId = $state<string | null>(null);
	let showTestModal = $state(false);
	let testResult = $state<WebhookTestResult | null>(null);
	let testWebhookUrl = $state('');

	// Delete Webhook Dialog
	let deleteOpen = $state(false);
	let deleteTarget = $state<AdminWebhook | null>(null);
	let deleteError = $state('');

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

	function openCreateModal() {
		webhookUrl = '';
		webhookEventsPattern = '*';
		webhookOrgExternalId = '';
		createWebhookError = '';
		showCreateModal = true;
	}

	async function handleCreateWebhook() {
		if (!integrationId) return;
		const url = webhookUrl.trim();
		if (!url) {
			createWebhookError = 'Endpoint URL is required';
			return;
		}

		creatingWebhook = true;
		createWebhookError = '';
		try {
			const events = webhookEventsPattern
				.split(',')
				.map((s) => s.trim())
				.filter(Boolean);

			const res = await api.createAdminIntegrationWebhook(integrationId, {
				url,
				events: events.length > 0 ? events : ['*'],
				org: webhookOrgExternalId.trim() || undefined
			});

			if (res.data) {
				showCreateModal = false;
				createdWebhookInfo = res.data;
				secretRevealed = false;
				showCreatedModal = true;
				await ctx.refresh();
			} else {
				createWebhookError = res.error?.message ?? 'Failed to register webhook';
			}
		} catch (e: unknown) {
			createWebhookError = e instanceof Error ? e.message : 'Failed to register webhook';
		} finally {
			creatingWebhook = false;
		}
	}

	async function handleTestWebhook(webhook: AdminWebhook) {
		if (!integrationId) return;
		testingWebhookId = webhook.id;
		testWebhookUrl = webhook.url;
		try {
			const res = await api.testAdminIntegrationWebhook(integrationId, webhook.id);
			if (res.data) {
				testResult = res.data;
			} else {
				testResult = {
					ok: false,
					error: res.error?.message ?? 'Request failed'
				};
			}
			showTestModal = true;
		} catch (e: unknown) {
			testResult = {
				ok: false,
				error: e instanceof Error ? e.message : 'Network error while triggering test'
			};
			showTestModal = true;
		} finally {
			testingWebhookId = null;
		}
	}

	function openDeleteDialog(webhook: AdminWebhook) {
		deleteTarget = webhook;
		deleteError = '';
		deleteOpen = true;
	}

	async function confirmDeleteWebhook() {
		if (!integrationId || !deleteTarget) return false;
		deleteError = '';
		try {
			const res = await api.deleteAdminIntegrationWebhook(integrationId, deleteTarget.id);
			if (res.error) {
				deleteError = res.error.message;
				return false;
			}
			deleteTarget = null;
			await ctx.refresh();
			return true;
		} catch (e: unknown) {
			deleteError = e instanceof Error ? e.message : 'Failed to delete webhook';
			return false;
		}
	}
</script>

<DataTable
	items={webhooks}
	rowKey={(w) => w.id}
	searchFields={['url', 'org']}
	columns={[
		{ key: 'url', label: 'Endpoint URL', width: '32%' },
		{ key: 'events', label: 'Events', width: '20%' },
		{ key: 'org', label: 'Org Scope', width: '14%' },
		{ key: 'status', label: 'Status', width: '10%' },
		{ key: 'created', label: 'Created', width: '10%' },
		{ key: 'actions', label: 'Actions', width: '14%' }
	]}
	emptyMessage="No outbound webhooks registered yet. Click Register Webhook to send signed lifecycle events."
>
	{#snippet toolbar()}
		<Button variant="primary" size="sm" onclick={openCreateModal}>
			<Plus size={14} />
			Register Webhook
		</Button>
	{/snippet}

	{#snippet row(webhook)}
		<tr>
			<td>
				<div class="wh-url-cell">
					<div class="wh-icon">
						<Radio size={14} />
					</div>
					<span class="wh-url" title={webhook.url}>{webhook.url}</span>
					<button
						type="button"
						class="copy-btn"
						onclick={() => copyText(webhook.url, webhook.id)}
						title="Copy webhook URL"
						aria-label="Copy webhook URL"
					>
						{#if copiedId === webhook.id}
							<Check size={12} class="copied-icon" />
						{:else}
							<Copy size={12} />
						{/if}
					</button>
				</div>
			</td>
			<td>
				<div class="events-wrap">
					{#each webhook.events as evt}
						<Badge tone="blue">{evt}</Badge>
					{/each}
				</div>
			</td>
			<td>
				{#if webhook.org}
					<code class="code-val">{webhook.org}</code>
				{:else}
					<span class="muted-scope">All linked orgs</span>
				{/if}
			</td>
			<td>
				{#if webhook.enabled}
					<Badge tone="green">Enabled</Badge>
				{:else}
					<Badge tone="neutral">Disabled</Badge>
				{/if}
			</td>
			<td class="date-cell">{formatIntegrationDate(webhook.created_at)}</td>
			<td>
				<div class="row-actions">
					<Button
						variant="secondary"
						size="sm"
						disabled={testingWebhookId === webhook.id}
						onclick={() => handleTestWebhook(webhook)}
						title="Send signed test ping from Shipyard"
					>
						{#if testingWebhookId === webhook.id}
							<Spinner size={12} />
							Testing…
						{:else}
							<Send size={12} />
							Send Test
						{/if}
					</Button>
					<Button
						variant="danger-outline"
						size="sm"
						onclick={() => openDeleteDialog(webhook)}
						title="Delete webhook"
						aria-label="Delete webhook {webhook.url}"
					>
						<Trash2 size={13} />
					</Button>
				</div>
			</td>
		</tr>
	{/snippet}
</DataTable>

<!-- Register Webhook Modal -->
<Modal bind:open={showCreateModal} title={`Register Outbound Webhook for '${integrationName}'`}>
	<form
		onsubmit={(e) => {
			e.preventDefault();
			void handleCreateWebhook();
		}}
		class="dialog-form"
	>
		{#if createWebhookError}
			<InlineAlert tone="error">{createWebhookError}</InlineAlert>
		{/if}

		<div class="info-callout">
			Shipyard will send HTTP <code>POST</code> events (signed with an HMAC-SHA256 secret) to this receiver whenever publish, deployment, or database events occur.
		</div>

		<FormField label="Receiver URL" hint="e.g. https://nomi.example.com/api/webhooks/shipyard">
			<TextField
				bind:value={webhookUrl}
				placeholder="https://nomi.example.com/api/webhooks/shipyard"
				autofocus
			/>
		</FormField>

		<FormField label="Subscribed Events" hint="Comma-separated patterns: '*' for all events, or 'publish.*,deployment.*'">
			<TextField bind:value={webhookEventsPattern} placeholder="*" />
		</FormField>

		<FormField
			label="Limit to Organization (Optional)"
			hint="Leave empty to subscribe to all organizations linked to this integration."
		>
			<TextField bind:value={webhookOrgExternalId} placeholder="e.g. org_2Nf8sK (or org slug)" />
		</FormField>

		<div class="modal-buttons">
			<Button variant="secondary" onclick={() => (showCreateModal = false)}>Cancel</Button>
			<Button variant="primary" type="submit" disabled={creatingWebhook || !webhookUrl.trim()}>
				{#if creatingWebhook}
					<Spinner size={14} /> Registering…
				{:else}
					Register Webhook
				{/if}
			</Button>
		</div>
	</form>
</Modal>

<!-- One-Time Webhook Secret Reveal Modal -->
<Modal bind:open={showCreatedModal} title="Webhook Registered — Secret Key">
	{#if createdWebhookInfo}
		<div class="dialog-form">
			<InlineAlert tone="warning">
				Store this webhook signing secret now. It is shown only once and will not be displayed again.
			</InlineAlert>

			<FormField label="Signing Secret (HMAC-SHA256)">
				<div class="reveal-key-row">
					<input
						type={secretRevealed ? 'text' : 'password'}
						readonly
						value={createdWebhookInfo.secret}
						class="key-mono-input"
					/>
					<Button
						variant="secondary"
						size="sm"
						onclick={() => (secretRevealed = !secretRevealed)}
						title={secretRevealed ? 'Hide secret' : 'Show secret'}
						aria-label={secretRevealed ? 'Hide secret' : 'Show secret'}
					>
						{#if secretRevealed}
							<EyeOff size={14} />
						{:else}
							<Eye size={14} />
						{/if}
					</Button>
					<Button
						variant="primary"
						size="sm"
						onclick={() => copyText(createdWebhookInfo!.secret, 'webhook-secret')}
					>
						{#if copiedId === 'webhook-secret'}
							<Check size={14} /> Copied
						{:else}
							<Copy size={14} /> Copy
						{/if}
					</Button>
				</div>
			</FormField>

			<div class="terminal-snippet">
				<p class="terminal-snippet-title">Environment configuration:</p>
				<pre class="terminal-code">SHIPYARD_WEBHOOK_SECRET={createdWebhookInfo.secret}</pre>
			</div>

			<div class="modal-buttons">
				<Button variant="primary" onclick={() => (showCreatedModal = false)}>
					I Have Stored the Webhook Secret
				</Button>
			</div>
		</div>
	{/if}
</Modal>

<!-- Webhook Test Result Modal -->
<Modal bind:open={showTestModal} title="Webhook Test Outcome">
	{#if testResult}
		<div class="dialog-form">
			<div class="test-target-info">
				Target: <code>{testWebhookUrl}</code>
			</div>

			{#if testResult.ok}
				<InlineAlert tone="success">
					<strong>Ping Delivered Successfully:</strong>
					{testResult.message ?? `Endpoint responded with HTTP ${testResult.status_code}.`}
				</InlineAlert>
				<p class="test-explainer">
					Shipyard dispatched a signed test <code>ping</code> event with valid <code>Shipyard-Signature</code> and <code>Shipyard-Event-Id</code> headers. Your endpoint responded with a 2xx success code.
				</p>
			{:else}
				<InlineAlert tone="error">
					<strong>Delivery Failed:</strong>
					{testResult.error ?? 'The endpoint did not respond successfully.'}
					{#if testResult.status_code}
						(HTTP {testResult.status_code})
					{/if}
				</InlineAlert>
				<p class="test-explainer">
					Verify that your endpoint is publicly reachable, accepts HTTP POST requests with <code>content-type: application/json</code>, and returns a 2xx status code within 10 seconds.
				</p>
			{/if}

			<div class="modal-buttons">
				<Button variant="primary" onclick={() => (showTestModal = false)}>Close</Button>
			</div>
		</div>
	{/if}
</Modal>

<!-- Delete Webhook Confirm Dialog -->
<ConfirmDialog
	bind:open={deleteOpen}
	title="Delete Webhook Endpoint"
	message="Are you sure you want to delete the webhook '{deleteTarget?.url}'? Shipyard will stop delivering platform events to this endpoint."
	confirmLabel="Delete Webhook"
	danger={true}
	error={deleteError}
	onConfirm={confirmDeleteWebhook}
/>

<style>
	.wh-url-cell {
		display: flex;
		align-items: center;
		gap: 8px;
		min-width: 0;
	}
	.wh-icon {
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
	.wh-url {
		font-family: var(--font-mono);
		font-size: 12px;
		color: var(--text-primary);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
		max-width: 340px;
	}
	.copy-btn {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		padding: 4px;
		border-radius: var(--radius-xs);
		border: 1px solid transparent;
		background: transparent;
		color: var(--text-muted);
		cursor: pointer;
		flex-shrink: 0;
		transition: color var(--transition-fast), background var(--transition-fast);
	}
	.copy-btn:hover {
		color: var(--text-primary);
		background: var(--bg-hover);
	}
	:global(.copied-icon) {
		color: var(--accent-green);
	}

	.events-wrap {
		display: flex;
		align-items: center;
		gap: 6px;
		flex-wrap: wrap;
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
	.muted-scope {
		font-size: 12px;
		color: var(--text-dim);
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
		padding: 10px 12px;
		border-radius: var(--radius-md);
		background: var(--bg-elevated);
		border: 1px solid var(--border);
		font-size: 12px;
		color: var(--text-muted);
		line-height: 1.5;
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
	.test-target-info {
		font-size: 12px;
		color: var(--text-muted);
	}
	.test-target-info code {
		font-family: var(--font-mono);
		color: var(--text-primary);
		word-break: break-all;
	}
	.test-explainer {
		margin: 0;
		font-size: 12px;
		color: var(--text-muted);
		line-height: 1.5;
	}
	.modal-buttons {
		display: flex;
		justify-content: flex-end;
		gap: 8px;
		padding-top: 4px;
	}
</style>
