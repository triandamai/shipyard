<script lang="ts">
	import { page } from '$app/state';
	import { goto } from '$app/navigation';
	import { Home, ArrowLeft, RefreshCw, LogIn } from '@lucide/svelte';
	import { Button, Card, Badge } from '$lib/components/ui';

	let status = $derived(page.status ?? 404);
	let message = $derived(page.error?.message ?? '');

	interface Copy {
		title: string;
		desc: string;
		retry?: boolean;
		signIn?: boolean;
	}

	const COPY: Record<number, Copy> = {
		400: { title: 'That request was not valid', desc: 'Something in the address or the data sent was malformed. Go back and try again.' },
		401: { title: 'Please sign in', desc: 'Your session has ended or you are not signed in yet.', signIn: true },
		403: { title: "You don't have access to this page", desc: 'Ask an owner of this organization to give you access, or sign in with a different account.' },
		404: { title: "This page doesn't exist", desc: 'Check the address, or go back to your organizations. Links to deleted services and projects end up here.' },
		408: { title: 'The request timed out', desc: 'The connection was idle for too long. Try again.', retry: true },
		409: { title: 'That conflicts with the current state', desc: 'Something changed while you were working. Reload to see the latest, then try again.', retry: true },
		429: { title: 'Too many requests', desc: 'You are going faster than the server allows. Wait a few seconds, then try again.', retry: true },
		500: { title: 'Something went wrong on our side', desc: 'The server hit an error handling this request. The message below helps your administrator find the cause.', retry: true },
		502: { title: "Can't reach the Shipyard backend", desc: 'The API is not answering. It may be restarting after an update; this usually clears within a minute.', retry: true },
		503: { title: 'Shipyard is temporarily unavailable', desc: 'The server is starting up or under maintenance. Try again shortly.', retry: true },
		504: { title: 'The server took too long to respond', desc: 'The request did not finish in time. Try again; if it keeps happening, check the backend logs.', retry: true }
	};

	let copy = $derived<Copy>(
		COPY[status] ??
			(status >= 500
				? { title: 'Something went wrong on our side', desc: `The request failed with status ${status}. Try again.`, retry: true }
				: { title: 'That did not work', desc: `The request failed with status ${status}.` })
	);

	function retry() {
		location.reload();
	}

	function goBack() {
		if (typeof history !== 'undefined' && history.length > 1) {
			history.back();
		} else {
			goto('/orgs');
		}
	}
</script>

<svelte:head>
	<title>{status} {copy.title} — Shipyard</title>
</svelte:head>

<main class="err-page">
	<div class="err-wrap">
		<Card padding="40px 36px">
			<div class="err-body">
				<Badge tone={status >= 500 ? 'red' : 'blue'}>HTTP {status}</Badge>
				<p class="code" aria-hidden="true">{status}</p>
				<hr class="rule" />
				<h1 class="title">{copy.title}</h1>
				<p class="desc">{copy.desc}</p>
				{#if message && message !== copy.title}
					<code class="detail">{message}</code>
				{/if}
				<div class="actions">
					{#if copy.signIn}
						<Button href="/login"><LogIn size={14} /> Sign in</Button>
					{:else if copy.retry}
						<Button onclick={retry}><RefreshCw size={14} /> Try again</Button>
					{:else}
						<Button href="/orgs"><Home size={14} /> Go to organizations</Button>
					{/if}
					{#if copy.retry}
						<Button variant="tonal" href="/orgs"><Home size={14} /> Organizations</Button>
					{/if}
					<Button variant="secondary" onclick={goBack}><ArrowLeft size={14} /> Go back</Button>
				</div>
			</div>
		</Card>
	</div>
</main>

<style>
	.err-page {
		min-height: 100vh;
		display: flex;
		align-items: center;
		justify-content: center;
		padding: 32px 24px;
		background:
			radial-gradient(circle at 18% 12%, color-mix(in srgb, var(--accent) 9%, transparent), transparent 45%),
			var(--bg-base);
	}
	.err-wrap {
		width: 100%;
		max-width: 580px;
	}
	.err-body {
		display: flex;
		flex-direction: column;
		align-items: flex-start;
		gap: 14px;
	}
	.code {
		margin: 4px 0 0;
		font-family: var(--font-mono);
		font-size: clamp(64px, 14vw, 108px);
		font-weight: 700;
		line-height: 0.9;
		letter-spacing: -0.04em;
		color: var(--accent);
	}
	.rule {
		width: 48px;
		height: 4px;
		border-radius: var(--radius-full);
		margin: 4px 0;
		border: 0;
		background: var(--md-sys-color-tertiary);
	}
	.title {
		font-size: 24px;
		line-height: 1.25;
		color: var(--text-primary);
	}
	.desc {
		font-size: 14.5px;
		line-height: 1.6;
		color: var(--text-muted);
		max-width: 56ch;
	}
	.detail {
		align-self: flex-start;
		max-width: 100%;
		padding: 10px 14px;
		border: 1px solid var(--border);
		border-radius: var(--radius-md);
		background: var(--md-sys-color-surface-container-low);
		font-size: 12.5px;
		color: var(--text-secondary);
		overflow-wrap: anywhere;
	}
	.actions {
		display: flex;
		flex-wrap: wrap;
		gap: 10px;
		margin-top: 8px;
	}
</style>
