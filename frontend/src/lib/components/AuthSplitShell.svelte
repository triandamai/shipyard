<script lang="ts">
	import type { Snippet } from 'svelte';
	import { Anchor, Sun, Moon, ShieldAlert, Layers, GitBranch, Activity, Lock } from '@lucide/svelte';
	import { Button } from '$lib/components/ui';

	interface Props {
		mode?: 'user' | 'admin';
		eyebrow?: string;
		headline?: string;
		tagline?: string;
		children: Snippet;
	}

	let {
		mode = 'user',
		eyebrow,
		headline = 'Shipyard',
		tagline = 'Deploy and orchestrate containerized workloads on infrastructure you control.',
		children
	}: Props = $props();

	let isDark = $state(
		typeof document !== 'undefined'
			? document.documentElement.getAttribute('data-theme') === 'dark'
			: false
	);

	function toggleTheme() {
		isDark = !isDark;
		try {
			localStorage.setItem('shipyard_theme', isDark ? 'dark' : 'light');
		} catch { /* ignore */ }
		document.documentElement.setAttribute('data-theme', isDark ? 'dark' : '');
	}

	const features = [
		{ icon: Layers, text: 'Docker Swarm orchestration & rolling updates' },
		{ icon: GitBranch, text: 'Git-triggered builds with visual topology' },
		{ icon: Activity, text: 'Real-time MQTT telemetry & log streaming' },
		{ icon: Lock, text: 'Role-based org & project permissions' }
	];
</script>

<div class="auth-root" class:auth-root--admin={mode === 'admin'}>
	<aside class="auth-showcase">
		<div class="showcase-blob showcase-blob--a" aria-hidden="true"></div>
		<div class="showcase-blob showcase-blob--b" aria-hidden="true"></div>

		<div class="showcase-top">
			<div class="showcase-brand">
				<span class="showcase-logo">
					{#if mode === 'admin'}
						<ShieldAlert size={22} />
					{:else}
						<Anchor size={22} strokeWidth={2.4} />
					{/if}
				</span>
				<span class="showcase-wordmark">Shipyard</span>
			</div>

			{#if eyebrow}
				<span class="showcase-pill">{eyebrow}</span>
			{/if}

			<h1 class="showcase-headline">{headline}</h1>
			<p class="showcase-tagline">{tagline}</p>

			<ul class="showcase-features">
				{#each features as feat}
					{@const Icon = feat.icon}
					<li>
						<span class="feat-icon"><Icon size={15} /></span>
						<span>{feat.text}</span>
					</li>
				{/each}
			</ul>
		</div>

		<p class="showcase-footer">&copy; {new Date().getFullYear()} Shipyard · Self-hosted PaaS</p>
	</aside>

	<main class="auth-stage">
		<div class="auth-topbar">
			<div class="auth-mobile-brand">
				<span class="showcase-logo showcase-logo--sm">
					{#if mode === 'admin'}<ShieldAlert size={16} />{:else}<Anchor size={16} strokeWidth={2.4} />{/if}
				</span>
				<span class="auth-mobile-name">Shipyard</span>
			</div>
			<Button
				variant="tonal"
				size="icon"
				aria-label={isDark ? 'Switch to light mode' : 'Switch to dark mode'}
				onclick={toggleTheme}
			>
				{#if isDark}<Sun size={16} />{:else}<Moon size={16} />{/if}
			</Button>
		</div>

		<div class="auth-card">
			{@render children()}
		</div>
	</main>
</div>

<style>
	.auth-root {
		display: flex;
		min-height: 100vh;
		min-height: 100dvh;
		background: var(--bg-base);
	}

	.auth-showcase {
		display: none;
		position: relative;
		overflow: hidden;
		flex-direction: column;
		justify-content: space-between;
		width: 460px;
		flex-shrink: 0;
		padding: 44px;
		background:
			radial-gradient(circle at 12% 10%, color-mix(in srgb, var(--accent) 20%, transparent), transparent 55%),
			radial-gradient(circle at 90% 88%, color-mix(in srgb, var(--md-sys-color-tertiary) 18%, transparent), transparent 52%),
			var(--md-sys-color-surface-container);
		border-right: 1px solid var(--border);
	}
	.auth-root--admin .auth-showcase {
		background:
			radial-gradient(circle at 14% 12%, color-mix(in srgb, var(--md-sys-color-tertiary) 22%, transparent), transparent 55%),
			radial-gradient(circle at 92% 86%, color-mix(in srgb, var(--accent) 18%, transparent), transparent 55%),
			var(--md-sys-color-surface-container);
	}

	@media (min-width: 920px) {
		.auth-showcase { display: flex; }
	}

	.showcase-blob {
		position: absolute;
		pointer-events: none;
	}
	.showcase-blob--a {
		right: -60px;
		top: -50px;
		width: 240px;
		height: 240px;
		border-radius: var(--radius-lg);
		transform: rotate(24deg);
		background: color-mix(in srgb, var(--accent) 10%, transparent);
	}
	.showcase-blob--b {
		left: -40px;
		bottom: 72px;
		width: 160px;
		height: 160px;
		border-radius: 50%;
		background: color-mix(in srgb, var(--md-sys-color-tertiary) 10%, transparent);
	}

	.showcase-top {
		position: relative;
		display: flex;
		flex-direction: column;
		gap: 20px;
	}

	.showcase-brand {
		display: flex;
		align-items: center;
		gap: 12px;
	}

	.showcase-logo {
		width: 46px;
		height: 46px;
		border-radius: var(--radius-md);
		background: var(--accent);
		color: var(--accent-fg);
		display: inline-flex;
		align-items: center;
		justify-content: center;
		box-shadow: 0 6px 18px color-mix(in srgb, var(--accent) 30%, transparent);
		flex-shrink: 0;
	}
	.showcase-logo--sm {
		width: 34px;
		height: 34px;
		border-radius: var(--radius-sm);
	}
	.auth-root--admin .showcase-logo {
		background: var(--md-sys-color-tertiary);
		color: var(--md-sys-color-on-tertiary);
		box-shadow: 0 6px 18px color-mix(in srgb, var(--md-sys-color-tertiary) 28%, transparent);
	}

	.showcase-wordmark {
		font-size: 20px;
		font-weight: 700;
		letter-spacing: -0.02em;
		color: var(--text-primary);
	}

	.showcase-pill {
		display: inline-flex;
		align-self: flex-start;
		padding: 4px 12px;
		border-radius: var(--radius-sm);
		background: var(--md-sys-color-primary-container);
		color: var(--md-sys-color-on-primary-container);
		font-size: 11.5px;
		font-weight: 700;
		letter-spacing: 0.02em;
	}
	.auth-root--admin .showcase-pill {
		background: var(--md-sys-color-tertiary-container);
		color: var(--md-sys-color-on-tertiary-container);
	}

	.showcase-headline {
		font-size: 32px;
		font-weight: 700;
		line-height: 1.16;
		letter-spacing: -0.03em;
		color: var(--text-primary);
		margin: 0;
	}

	.showcase-tagline {
		font-size: 15px;
		line-height: 1.6;
		color: var(--text-secondary);
		margin: 0;
		max-width: 36ch;
	}

	.showcase-features {
		list-style: none;
		margin: 12px 0 0;
		padding: 0;
		display: flex;
		flex-direction: column;
		gap: 10px;
	}

	.showcase-features li {
		display: flex;
		align-items: center;
		gap: 12px;
		padding: 10px 14px;
		border-radius: var(--radius-md);
		background: color-mix(in srgb, var(--bg-surface) 78%, transparent);
		border: 1px solid var(--border);
		font-size: 13px;
		font-weight: 500;
		color: var(--text-primary);
	}

	.feat-icon {
		width: 28px;
		height: 28px;
		border-radius: var(--radius-sm);
		background: var(--md-sys-color-primary-container);
		color: var(--md-sys-color-on-primary-container);
		display: inline-flex;
		align-items: center;
		justify-content: center;
		flex-shrink: 0;
	}

	.showcase-footer {
		position: relative;
		font-size: 12px;
		color: var(--text-muted);
		margin: 0;
	}

	/* ── Form Stage ── */
	.auth-stage {
		flex: 1;
		display: flex;
		flex-direction: column;
		align-items: center;
		justify-content: center;
		padding: 24px;
		position: relative;
	}

	.auth-topbar {
		position: absolute;
		top: 20px;
		left: 24px;
		right: 24px;
		display: flex;
		align-items: center;
		justify-content: space-between;
	}

	.auth-mobile-brand {
		display: inline-flex;
		align-items: center;
		gap: 10px;
	}
	@media (min-width: 920px) {
		.auth-mobile-brand { visibility: hidden; }
	}
	.auth-mobile-name {
		font-size: 17px;
		font-weight: 700;
		color: var(--text-primary);
	}

	.auth-card {
		width: 100%;
		max-width: 430px;
		background: var(--bg-surface);
		border: 1px solid var(--border);
		border-radius: var(--radius-xl);
		padding: 36px 32px;
		box-shadow: var(--shadow-md);
		margin-top: 40px;
	}

	@media (max-width: 480px) {
		.auth-stage { padding: 16px; }
		.auth-card { padding: 26px 20px; border-radius: var(--radius-lg); }
	}
</style>
