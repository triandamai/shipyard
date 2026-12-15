<script lang="ts">
	import { page } from '$app/stores';
	import { goto } from '$app/navigation';
	import { onMount } from 'svelte';
	import { api } from '$lib/api/client';
	import { authStore } from '$lib/stores/auth.store';
	import { setAuthCookies } from '$lib/auth/cookies';
	import type { PublicInvite } from '$lib/api/types';
	import { Anchor, CheckCircle, AlertCircle, Eye, EyeOff, Lock, UserCheck, XCircle } from '@lucide/svelte';
	import { Button, Card, FormField, TextField, InlineAlert, Spinner, Avatar, Badge, IconBadge } from '$lib/components/ui';

	let token = $derived($page.params.token ?? '');

	let invite     = $state<PublicInvite | null>(null);
	let loading    = $state(true);
	let loadError  = $state('');

	let accepting  = $state(false);
	let acceptError = $state('');

	let password   = $state('');
	let password2  = $state('');
	let showPw     = $state(false);
	let submitting = $state(false);
	let submitError = $state('');

	let done = $state(false);
	let declined = $state(false);

	let declining  = $state(false);
	let declineError = $state('');

	const ROLE_LABELS: Record<string, string> = {
		owner: 'Owner', admin: 'Admin', member: 'Member', viewer: 'Viewer',
	};

	let isLoggedIn = $derived(!!$authStore.user);

	onMount(async () => {
		const res = await api.getInvitation(token);
		if (res.data) {
			invite = res.data;
		} else {
			loadError = res.error?.message ?? 'Invitation not found.';
		}
		loading = false;
	});

	async function handleAccept() {
		if (!invite || accepting) return;
		accepting = true;
		acceptError = '';

		const res = await api.acceptInvitation(invite.org_id, token);

		if (res.error) {
			acceptError = res.error.message;
			accepting = false;
			return;
		}

		done = true;
		setTimeout(() => goto('/'), 1500);
	}

	async function handleDecline() {
		if (declining) return;
		declining = true;
		declineError = '';
		const res = await api.rejectInvitation(token);
		if (res.error) {
			declineError = res.error.message;
			declining = false;
			return;
		}
		declined = true;
	}

	async function handleSubmit() {
		if (!password || !password2 || submitting) return;
		if (password !== password2) { submitError = 'Passwords do not match.'; return; }
		if (password.length < 8)   { submitError = 'Password must be at least 8 characters.'; return; }

		submitting = true;
		submitError = '';

		const res = await api.completeInvitation(token, password);

		if (res.error) {
			submitError = res.error.message;
			submitting = false;
			return;
		}

		if (res.data) {
			setAuthCookies(res.data.access_token);
			api.setToken(res.data.access_token);
			authStore.restoreToken(res.data.access_token);
			const me = await api.getMe();
			if (me.data) authStore.setUser(me.data, { access_token: res.data.access_token });
		}

		done = true;
		setTimeout(() => goto('/'), 2000);
	}
</script>

<svelte:head><title>Accept Invitation — Shipyard</title></svelte:head>

<div class="accept-page">
	<div class="accept-wrap">
		<Card padding="0">
			<div class="card-header">
				<div class="logo-mark"><Anchor size={19} strokeWidth={2.4} /></div>
				<div>
					<h1 class="card-title">Shipyard</h1>
					<p class="card-sub">Workspace Invitation</p>
				</div>
			</div>

			{#if loading}
				<div class="state-block">
					<Spinner size={24} />
					<span class="state-text">Loading invitation…</span>
				</div>

			{:else if loadError}
				<div class="state-block">
					<IconBadge tone="red" size={56}><AlertCircle size={28} /></IconBadge>
					<p class="state-title">Invitation not found</p>
					<p class="state-sub">{loadError}</p>
					<Button href="/login">Go to Sign in</Button>
				</div>

			{:else if invite?.is_expired}
				<div class="state-block">
					<IconBadge tone="red" size={56}><AlertCircle size={28} /></IconBadge>
					<p class="state-title">This invitation has expired</p>
					<p class="state-sub">Ask an admin to send a new invite to <strong>{invite.email}</strong>.</p>
					<Button href="/login">Go to Sign in</Button>
				</div>

			{:else if invite?.is_accepted}
				<div class="state-block">
					<IconBadge tone="green" size={56}><CheckCircle size={28} /></IconBadge>
					<p class="state-title">Invitation already accepted</p>
					<p class="state-sub">This link has already been used. Sign in to access <strong>{invite.org_name}</strong>.</p>
					<Button href="/login">Sign in</Button>
				</div>

			{:else if declined}
				<div class="state-block">
					<IconBadge tone="neutral" size={56}><XCircle size={28} /></IconBadge>
					<p class="state-title">Invitation declined</p>
					<p class="state-sub">You have declined the invitation to <strong>{invite?.org_name}</strong>.</p>
					<Button href="/login">Go to Sign in</Button>
				</div>

			{:else if done}
				<div class="state-block" role="status">
					<IconBadge tone="green" size={56}><CheckCircle size={28} /></IconBadge>
					<p class="state-title">Welcome to {invite?.org_name}!</p>
					<p class="state-sub">{isLoggedIn ? 'You now have access.' : 'Your account is ready.'} Redirecting you to the dashboard…</p>
				</div>

			{:else if invite}
				<div class="invite-details">
					<div class="invite-avatar"><Avatar initials={invite.org_name} size={52} /></div>
					<p class="invite-greeting">You've been invited to join</p>
					<h2 class="invite-org">{invite.org_name}</h2>
					<div class="invite-meta">
						<span class="meta-item">
							<span class="meta-label">Email</span>
							<span class="meta-value mono">{invite.email}</span>
						</span>
						<span class="meta-item">
							<span class="meta-label">Role</span>
							<Badge tone="blue">{ROLE_LABELS[invite.role] ?? invite.role}</Badge>
						</span>
						{#if invite.permissions.length > 0}
							<span class="meta-item">
								<span class="meta-label">Permissions</span>
								<span class="meta-value">{invite.permissions.length} granted</span>
							</span>
						{/if}
						{#if Array.isArray(invite.project_assignments) && invite.project_assignments.length > 0}
							<span class="meta-item">
								<span class="meta-label">Projects</span>
								<span class="meta-value">{invite.project_assignments.length} assigned</span>
							</span>
						{/if}
					</div>
				</div>

				{#if isLoggedIn}
					<div class="accept-section">
						<div class="logged-in-note">
							<UserCheck size={15} />
							Signed in as <strong>{$authStore.user?.email}</strong>
						</div>

						{#if acceptError}
							<div role="alert"><InlineAlert tone="error">{acceptError}</InlineAlert></div>
						{/if}

						<div class="full">
							<Button size="lg" onclick={handleAccept} disabled={accepting || declining}>
								{#if accepting}
									<Spinner size={14} tone="current" />Joining…
								{:else}
									<UserCheck size={15} />Accept &amp; join {invite.org_name}
								{/if}
							</Button>
						</div>

						{#if declineError}
							<div role="alert"><InlineAlert tone="error">{declineError}</InlineAlert></div>
						{/if}

						<div class="full">
							<Button variant="ghost" onclick={handleDecline} disabled={accepting || declining}>
								{#if declining}
									<Spinner size={13} tone="current" />Declining…
								{:else}
									<XCircle size={14} />Decline invitation
								{/if}
							</Button>
						</div>
					</div>
				{:else}
					<form class="password-form" onsubmit={(e) => { e.preventDefault(); handleSubmit(); }}>
						<p class="form-label-top">Create a password for your new account</p>

						<FormField label="Password" for="pw">
							<div class="pw-wrap">
								<TextField
									id="pw"
									type={showPw ? 'text' : 'password'}
									placeholder="At least 8 characters"
									bind:value={password}
									autocomplete="new-password"
								>
									{#snippet icon()}<Lock size={14} />{/snippet}
								</TextField>
								<button
									type="button"
									class="pw-toggle"
									onclick={() => showPw = !showPw}
									tabindex="-1"
									aria-label={showPw ? 'Hide password' : 'Show password'}
								>
									{#if showPw}<EyeOff size={15} />{:else}<Eye size={15} />{/if}
								</button>
							</div>
						</FormField>

						<FormField label="Confirm password" for="pw2">
							<TextField
								id="pw2"
								type={showPw ? 'text' : 'password'}
								placeholder="Repeat password"
								bind:value={password2}
								autocomplete="new-password"
							>
								{#snippet icon()}<Lock size={14} />{/snippet}
							</TextField>
						</FormField>

						{#if submitError}
							<div role="alert"><InlineAlert tone="error">{submitError}</InlineAlert></div>
						{/if}

						<div class="full">
							<Button type="submit" size="lg" disabled={!password || !password2 || submitting || declining}>
								{#if submitting}
									<Spinner size={14} tone="current" />Creating account…
								{:else}
									Create account &amp; join {invite.org_name}
								{/if}
							</Button>
						</div>

						{#if declineError}
							<div role="alert"><InlineAlert tone="error">{declineError}</InlineAlert></div>
						{/if}

						<div class="full">
							<Button variant="ghost" onclick={handleDecline} disabled={submitting || declining}>
								{#if declining}
									<Spinner size={13} tone="current" />Declining…
								{:else}
									<XCircle size={14} />Decline invitation
								{/if}
							</Button>
						</div>

						<p class="login-hint">
							Already have an account? <a href="/login">Sign in</a> — then revisit this link to accept.
						</p>
					</form>
				{/if}
			{/if}
		</Card>
	</div>
</div>

<style>
	.accept-page {
		min-height: 100vh;
		display: flex;
		align-items: center;
		justify-content: center;
		background:
			radial-gradient(circle at 12% 10%, color-mix(in srgb, var(--accent) 10%, transparent), transparent 45%),
			var(--bg-base);
		padding: 24px;
	}

	.accept-wrap {
		width: 100%;
		max-width: 460px;
		border-radius: var(--radius-xl);
		overflow: hidden;
		box-shadow: var(--shadow-lg);
	}

	.card-header {
		display: flex;
		align-items: center;
		gap: 12px;
		padding: 20px 24px;
		border-bottom: 1px solid var(--border);
		background: var(--md-sys-color-surface-container-low);
	}

	.logo-mark {
		width: 40px; height: 40px;
		background: var(--accent);
		border-radius: var(--radius-md);
		display: flex; align-items: center; justify-content: center;
		color: var(--accent-fg);
	}

	.card-title { font-size: 16px; font-weight: 700; color: var(--text-primary); margin: 0; }
	.card-sub { font-size: 12px; color: var(--text-muted); margin: 2px 0 0; }

	.state-block {
		display: flex;
		flex-direction: column;
		align-items: center;
		text-align: center;
		padding: 40px 24px;
		gap: 12px;
	}
	.state-text { font-size: 13.5px; color: var(--text-muted); }
	.state-title { font-size: 17px; font-weight: 700; color: var(--text-primary); margin: 0; }
	.state-sub { font-size: 13.5px; color: var(--text-muted); margin: 0; line-height: 1.5; }
	.state-sub strong { color: var(--text-primary); }

	.invite-details { padding: 24px 24px 0; text-align: center; }
	.invite-avatar { display: flex; justify-content: center; margin-bottom: 12px; }
	.invite-greeting { font-size: 13px; color: var(--text-muted); margin: 0 0 4px; }
	.invite-org { font-size: 22px; font-weight: 700; color: var(--text-primary); margin: 0 0 18px; letter-spacing: -0.02em; }

	.invite-meta {
		display: flex;
		flex-direction: column;
		gap: 8px;
		background: var(--md-sys-color-surface-container-low);
		border: 1px solid var(--border);
		border-radius: var(--radius-md);
		padding: 14px 16px;
		text-align: left;
	}
	.meta-item { display: flex; align-items: center; gap: 10px; font-size: 12.5px; }
	.meta-label { width: 84px; flex-shrink: 0; font-weight: 600; color: var(--text-muted); font-size: 11.5px; }
	.meta-value { color: var(--text-primary); font-weight: 500; min-width: 0; overflow-wrap: anywhere; }
	.meta-value.mono { font-family: var(--font-mono); font-size: 12px; }

	.accept-section { display: flex; flex-direction: column; gap: 12px; padding: 20px 24px 26px; }
	.logged-in-note {
		display: flex; align-items: center; gap: 8px;
		font-size: 12.5px; color: var(--text-secondary);
		padding: 10px 14px;
		background: var(--md-sys-color-surface-container-low);
		border: 1px solid var(--border);
		border-radius: var(--radius-md);
	}
	.logged-in-note strong { color: var(--text-primary); }
	.full :global(.ui-btn) { width: 100%; }

	.password-form { display: flex; flex-direction: column; gap: 14px; padding: 20px 24px 26px; }
	.form-label-top { font-size: 13px; color: var(--text-muted); margin: 0; text-align: center; }

	.pw-wrap { position: relative; }
	.pw-wrap :global(.ui-textfield) { padding-right: 40px; }
	.pw-toggle {
		position: absolute; right: 10px; top: 50%; transform: translateY(-50%);
		background: none; border: none; cursor: pointer;
		color: var(--text-muted); padding: 4px;
		display: flex; align-items: center;
	}
	.pw-toggle:hover { color: var(--text-primary); }

	.login-hint { font-size: 12.5px; color: var(--text-muted); text-align: center; margin: 4px 0 0; line-height: 1.5; }
	.login-hint a { font-weight: 600; }
</style>
