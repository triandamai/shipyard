<script lang="ts">
	import { onMount } from 'svelte';
	import { api } from '$lib/api/client';
	import { RefreshCw, Copy, Check, RotateCcw, Save, Lock } from '@lucide/svelte';
	import {
		Badge,
		Button,
		Card,
		EmptyState,
		InlineAlert,
		Skeleton,
		Spinner
	} from '$lib/components/ui';
	import CodeEditor from '$lib/components/CodeEditor.svelte';
	import { authStore } from '$lib/stores/auth.store';

	interface TraefikFileResponse {
		content: string;
		path: string;
	}

	let staticFile = $state<TraefikFileResponse | null>(null);
	let editorContent = $state('');
	let loading = $state(true);
	let saving = $state(false);
	let error = $state('');
	let successMsg = $state('');
	let copied = $state(false);

	const canManage = $derived(
		$authStore.user?.is_superadmin === true ||
			($authStore.user?.staff_permissions ?? []).includes('shipyard:admin:infra:traefik:manage')
	);

	let hasChanges = $derived(
		staticFile?.content !== undefined && editorContent !== staticFile.content
	);

	let lineCount = $derived(editorContent ? editorContent.split('\n').length : 0);

	async function load() {
		loading = true;
		error = '';
		successMsg = '';
		const r = await api.get<TraefikFileResponse>('/settings/traefik/static');
		if (r.data) {
			staticFile = r.data;
			editorContent = r.data.content ?? '';
		} else {
			error = r.error?.message ?? 'Failed to load static config';
		}
		loading = false;
	}

	function revert() {
		if (staticFile?.content !== undefined) {
			editorContent = staticFile.content;
			error = '';
		}
	}

	async function save() {
		if (!canManage || saving || !hasChanges) return;
		saving = true;
		error = '';
		successMsg = '';
		const r = await api.put<TraefikFileResponse>('/settings/traefik/static', {
			content: editorContent
		});
		if (r.data) {
			staticFile = r.data;
			editorContent = r.data.content ?? '';
			successMsg = 'Static configuration saved to container.';
			setTimeout(() => {
				successMsg = '';
			}, 3500);
		} else {
			error = r.error?.message ?? 'Failed to save configuration';
		}
		saving = false;
	}

	async function copyCode() {
		try {
			await navigator.clipboard.writeText(editorContent);
			copied = true;
			setTimeout(() => (copied = false), 2000);
		} catch {
			// clipboard unavailable
		}
	}

	onMount(load);
</script>

{#if loading}
	<Skeleton variant="card" height="480px" />
{:else if error && !staticFile}
	<div role="alert">
		<InlineAlert tone="error">
			<div class="st-err-row">
				<span>{error}</span>
				<Button variant="ghost" size="sm" onclick={load}>
					<RefreshCw size={13} /> Retry
				</Button>
			</div>
		</InlineAlert>
	</div>
{:else if staticFile}
	<Card padding="0">
		<div class="st-hdr">
			<div class="st-hdr-left">
				<span class="st-path mono">{staticFile.path}</span>
				<Badge tone="neutral">{lineCount} lines</Badge>
				{#if !canManage}
					<Badge tone="neutral"><Lock size={11} /> Read-only</Badge>
				{:else if hasChanges}
					<Badge tone="yellow">Unsaved changes</Badge>
				{/if}
			</div>
			<div class="st-actions">
				<Button type="button" variant="ghost" size="sm" onclick={load}>
					<RefreshCw size={13} /> Refresh
				</Button>
				<Button type="button" variant="secondary" size="sm" onclick={copyCode}>
					{#if copied}<Check size={13} /> Copied{:else}<Copy size={13} /> Copy{/if}
				</Button>
				{#if canManage}
					<Button
						type="button"
						variant="ghost"
						size="sm"
						disabled={!hasChanges || saving}
						onclick={revert}
					>
						<RotateCcw size={13} /> Revert
					</Button>
					<Button
						type="button"
						variant="primary"
						size="sm"
						onclick={save}
						disabled={saving || !hasChanges}
					>
						{#if saving}
							<Spinner size={13} tone="current" /> Saving…
						{:else}
							<Save size={13} /> Save
						{/if}
					</Button>
				{/if}
			</div>
		</div>

		{#if error}
			<div role="alert" class="st-alert">
				<InlineAlert tone="error">{error}</InlineAlert>
			</div>
		{/if}
		{#if successMsg}
			<div role="status" class="st-alert">
				<InlineAlert tone="success">{successMsg}</InlineAlert>
			</div>
		{/if}

		<div class="st-editor">
			<CodeEditor
				value={editorContent}
				onChange={(v) => {
					editorContent = v;
				}}
				onRun={save}
				language="yaml"
				readonly={!canManage}
				height="540px"
			/>
		</div>

		<div class="st-foot">
			<span>YAML syntax is validated by the backend before writing to the Traefik container.</span>
			{#if canManage}<span class="mono">⌘/Ctrl + Enter to save</span>{/if}
		</div>
	</Card>
{:else}
	<EmptyState message="No static config found on server." />
{/if}

<style>
	.st-err-row {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 12px;
		width: 100%;
	}
	.st-hdr {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 12px;
		padding: 12px 16px;
		border-bottom: 1px solid var(--border);
		background: var(--md-sys-color-surface-container-low);
		flex-wrap: wrap;
	}
	.st-hdr-left {
		display: flex;
		align-items: center;
		gap: 8px;
		flex-wrap: wrap;
		min-width: 0;
	}
	.st-path {
		font-size: 12.5px;
		font-weight: 600;
		color: var(--text-primary);
		overflow-wrap: anywhere;
	}
	.st-actions {
		display: flex;
		align-items: center;
		gap: 6px;
		flex-wrap: wrap;
	}
	.st-alert {
		padding: 12px 16px 0;
	}
	.st-editor {
		padding: 12px;
	}
	.st-foot {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 10px;
		padding: 10px 16px;
		border-top: 1px solid var(--border);
		background: var(--md-sys-color-surface-container-low);
		font-size: 11.5px;
		color: var(--text-dim);
		flex-wrap: wrap;
	}
	.mono {
		font-family: var(--font-mono);
	}
</style>
