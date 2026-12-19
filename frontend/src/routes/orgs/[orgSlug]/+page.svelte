<script lang="ts">
	import { page } from '$app/state';
	import { goto } from '$app/navigation';
	import { api } from '$lib/api/client';
	import { authStore } from '$lib/stores/auth.store';
	import { orgStore } from '$lib/stores/org.store';
	import { projectStore } from '$lib/stores/project.store';
	import OrgSwitcher from '$lib/components/OrgSwitcher.svelte';
	import {
		FolderOpen,
		Server,
		Activity,
		Users,
		Plus,
		ArrowRight,
		Zap,
		GitBranch,
		Box,
		Settings,
		ChevronRight,
		CheckCircle2,
		XCircle,
		Clock,
		LayoutGrid,
		ShieldAlert
	} from '@lucide/svelte';
	import {
		StatCard,
		Card,
		ListRow,
		ActivityList,
		Button,
		EmptyState,
		Badge,
		Avatar,
		Skeleton,
		Spinner,
		SectionLabel,
		IconBadge,
		LabelChips,
		SearchInput
	} from '$lib/components/ui';
	import type { Deployment, Project, Service } from '$lib/api/types';

	let orgSlug = $derived(page.params.orgSlug ?? '');
	let org = $derived($orgStore.activeOrg);
	let allOrgs = $derived($orgStore.organizations);
	let myMembership = $derived($orgStore.myMembership);
	let isSuperadmin = $derived($authStore.user?.is_superadmin === true);
	let projects = $derived($projectStore.projects);

	type RichDeployment = Deployment & {
		serviceName: string;
		projectName: string;
		projectSlug: string;
	};

	let recentDeployments = $state<RichDeployment[]>([]);
	let allServices = $state<Service[]>([]);
	let memberCount = $state(0);
	let servicesByProject = $state<Record<string, Service[]>>({});
	let loading = $state(true);
	let projectSearch = $state('');

	let fetchToken = 0;

	let totalServices = $derived(allServices.length);
	let runningServices = $derived(allServices.filter((s) => s.status === 'running').length);
	let failedServices = $derived(allServices.filter((s) => s.status === 'failed').length);
	let successDeploys = $derived(recentDeployments.filter((d) => d.status === 'success').length);

	let isSuperadminBypass = $derived(
		isSuperadmin &&
			(!org?.my_role ||
				!myMembership?.id ||
				myMembership.id === '00000000-0000-0000-0000-000000000000')
	);

	let showSwitcher = $derived(allOrgs.length > 1 || isSuperadmin);

	const ROLE_LABELS: Record<string, string> = {
		owner: 'Owner',
		admin: 'Admin',
		member: 'Member',
		viewer: 'Viewer'
	};

	let effectiveRoleLabel = $derived.by(() => {
		if (org?.my_role) return ROLE_LABELS[org.my_role] ?? org.my_role;
		if (isSuperadminBypass) return 'Superadmin Access';
		if (myMembership?.role) return ROLE_LABELS[myMembership.role] ?? myMembership.role;
		return null;
	});

	let filteredProjects = $derived.by(() => {
		const q = projectSearch.trim().toLowerCase();
		if (!q) return projects;
		return projects.filter(
			(p) => p.name.toLowerCase().includes(q) || p.slug.toLowerCase().includes(q)
		);
	});

	async function fetchStats(activeOrgId: string, projectsList: Project[]) {
		const token = ++fetchToken;
		loading = true;
		allServices = [];
		recentDeployments = [];
		servicesByProject = {};
		memberCount = 0;

		try {
			const membersRes = await api.getMembers(activeOrgId);
			if (token !== fetchToken) return;
			if (membersRes.data) memberCount = membersRes.data.length;

			const svcs: Service[] = [];
			const deploys: RichDeployment[] = [];
			const byProject: Record<string, Service[]> = {};

			await Promise.all(
				projectsList.slice(0, 12).map(async (p: Project) => {
					const svcsRes = await api.getServices(p.id);
					if (token !== fetchToken) return;
					const pSvcs = svcsRes.data ?? [];
					svcs.push(...pSvcs);
					byProject[p.id] = pSvcs;

					await Promise.all(
						pSvcs.slice(0, 4).map(async (svc) => {
							const depRes = await api.getDeployments(svc.id);
							if (token !== fetchToken) return;
							const recent = (depRes.data ?? []).slice(0, 2);
							deploys.push(
								...recent.map((d) => ({
									...d,
									serviceName: svc.name,
									projectName: p.name,
									projectSlug: p.slug
								}))
							);
						})
					);
				})
			);

			if (token !== fetchToken) return;
			allServices = svcs;
			servicesByProject = byProject;
			recentDeployments = deploys
				.sort((a, b) => new Date(b.created_at).getTime() - new Date(a.created_at).getTime())
				.slice(0, 8);
		} catch (err) {
			if (token !== fetchToken) return;
			console.error('Failed to fetch homepage stats:', err);
		} finally {
			if (token === fetchToken) {
				loading = false;
			}
		}
	}

	$effect(() => {
		const activeOrgId = org?.id;
		const projectsList = projects;
		if (activeOrgId) {
			void fetchStats(activeOrgId, projectsList);
		} else {
			loading = true;
		}
	});

	function statusTone(status: string): 'green' | 'red' | 'blue' | 'yellow' {
		switch (status) {
			case 'success':
				return 'green';
			case 'failed':
				return 'red';
			case 'running':
				return 'blue';
			default:
				return 'yellow';
		}
	}

	function timeAgo(dateStr: string | null | undefined): string {
		if (!dateStr) return '';
		const diff = Date.now() - new Date(dateStr).getTime();
		const m = Math.floor(diff / 60000);
		if (m < 1) return 'just now';
		if (m < 60) return `${m}m ago`;
		const h = Math.floor(m / 60);
		if (h < 24) return `${h}h ago`;
		return `${Math.floor(h / 24)}d ago`;
	}

	const AVATAR_TONES = ['blue', 'green', 'yellow', 'red', 'purple'] as const;
	function projectTone(name: string) {
		let h = 0;
		for (let i = 0; i < name.length; i++) h = (h * 31 + name.charCodeAt(i)) & 0xffff;
		return AVATAR_TONES[h % AVATAR_TONES.length];
	}
</script>

<div class="dash">
	<div class="dash-inner">
		<!-- Expressive Workspace Banner -->
		<section class="ws-hero" aria-label="Organization workspace summary">
			<div class="ws-hero-bg" aria-hidden="true"></div>
			<div class="ws-hero-content">
				<div class="ws-hero-top">
					<div class="ws-hero-identity">
						<Avatar
							initials={org?.name?.charAt(0) ?? '?'}
							tone={projectTone(org?.name ?? 'Org')}
							size={52}
						/>
						<div class="ws-hero-titles">
							<div class="ws-eyebrow-row">
								<span class="ws-eyebrow">Organization Overview</span>
								{#if effectiveRoleLabel}
									<Badge tone={isSuperadminBypass ? 'yellow' : 'blue'}>
										{#if isSuperadminBypass}<ShieldAlert size={11} />{/if}
										{effectiveRoleLabel}
									</Badge>
								{/if}
								{#if org?.slug}
									<span class="ws-slug">{org.slug}</span>
								{/if}
							</div>
							<h1 class="ws-title">{org?.name ?? 'Organization'}</h1>
							<p class="ws-subtitle">
								{projects.length} project{projects.length !== 1 ? 's' : ''}
								· {loading ? '…' : totalServices} service{totalServices !== 1 ? 's' : ''}
								{#if !loading && runningServices > 0}
									· {runningServices} running
								{/if}
								{#if !loading && failedServices > 0}
									· <span class="ws-failed">{failedServices} failed</span>
								{/if}
							</p>
							{#if org?.labels || org?.integration}
								<div class="ws-labels">
									<LabelChips labels={org?.labels} integration={org?.integration} compact />
								</div>
							{/if}
						</div>
					</div>

					{#if showSwitcher}
						<div class="ws-switcher-wrap">
							<span class="ws-switcher-caption">Switch workspace</span>
							<OrgSwitcher variant="hero" preserveSection />
						</div>
					{/if}
				</div>

				<div class="ws-hero-actions">
					<Button href="/orgs/{orgSlug}/projects?new=1">
						<Plus size={15} />
						New Project
					</Button>
					<Button variant="tonal" href="/orgs/{orgSlug}/logs">
						<Activity size={15} />
						Live Logs
					</Button>
					<Button variant="secondary" href="/orgs/{orgSlug}/settings">
						<Settings size={15} />
						Settings
					</Button>
					{#if showSwitcher}
						<Button variant="ghost" href="/orgs">
							<LayoutGrid size={15} />
							All Workspaces ({allOrgs.length})
						</Button>
					{/if}
				</div>
			</div>
		</section>

		<!-- Stat cards -->
		<div class="stats-grid">
			<a class="stat-link" href="/orgs/{orgSlug}/projects">
				<StatCard tone="blue" value={projects.length} label="Projects" sub="Active workspaces">
					{#snippet icon()}<FolderOpen size={18} />{/snippet}
				</StatCard>
			</a>

			<StatCard
				tone="green"
				value={loading ? '—' : totalServices}
				label="Services"
				sub={loading
					? 'Loading…'
					: `${runningServices} running${failedServices > 0 ? ` · ${failedServices} failed` : ''}`}
			>
				{#snippet icon()}<Server size={18} />{/snippet}
			</StatCard>

			<a class="stat-link" href="/orgs/{orgSlug}/settings/deployments">
				<StatCard
					tone="yellow"
					value={loading ? '—' : recentDeployments.length}
					label="Recent Deployments"
					sub={loading ? 'Loading…' : `${successDeploys} succeeded`}
				>
					{#snippet icon()}<Activity size={18} />{/snippet}
				</StatCard>
			</a>

			<a class="stat-link" href="/orgs/{orgSlug}/settings/members" aria-label="Members: manage team">
				<StatCard
					tone="purple"
					value={loading ? '—' : memberCount}
					label="Team Members"
					sub="Manage roles & access"
				>
					{#snippet icon()}<Users size={18} />{/snippet}
				</StatCard>
			</a>
		</div>

		<!-- Main grid -->
		<div class="main-grid">
			<!-- Projects showcase -->
			<Card padding="0">
				<div class="panel-header">
					<div class="panel-header-left">
						<span class="panel-title">
							<IconBadge tone="blue" size={28}><FolderOpen size={14} /></IconBadge>
							Projects
						</span>
						<Badge tone="neutral">{projects.length}</Badge>
					</div>
					<div class="panel-header-right">
						{#if projects.length > 4}
							<search class="proj-search" aria-label="Filter projects">
								<SearchInput
									bind:value={projectSearch}
									placeholder="Filter projects…"
								/>
							</search>
						{/if}
						<Button variant="tonal" size="sm" href="/orgs/{orgSlug}/projects">
							View all <ArrowRight size={13} />
						</Button>
					</div>
				</div>

				{#if projects.length === 0}
					<EmptyState
						message="No projects yet"
						sub="Create your first project to deploy services, databases, or static sites."
					>
						{#snippet icon()}<FolderOpen size={26} />{/snippet}
						{#snippet action()}
							<Button size="sm" href="/orgs/{orgSlug}/projects?new=1">
								<Plus size={14} /> Create first project
							</Button>
						{/snippet}
					</EmptyState>
				{:else if filteredProjects.length === 0}
					<EmptyState
						message="No matching projects"
						sub="Try a different search term."
					/>
				{:else}
					<div class="project-grid">
						{#each filteredProjects.slice(0, 8) as project (project.id)}
							{@const pSvcs = servicesByProject[project.id] ?? []}
							{@const running = pSvcs.filter((s) => s.status === 'running').length}
							{@const failed = pSvcs.filter((s) => s.status === 'failed').length}
							<a class="project-card" href="/orgs/{orgSlug}/projects/{project.slug}">
								<div class="project-card-top">
									<Avatar
										initials={project.name
											.split(/\s+/)
											.map((w) => w[0])
											.join('')
											.slice(0, 2)}
										tone={projectTone(project.name)}
										size={36}
									/>
									<span class="project-chevron"><ChevronRight size={15} /></span>
								</div>
								<div class="project-card-body">
									<span class="project-name">{project.name}</span>
									<span class="project-slug">{project.slug}</span>
								</div>
								<div class="project-card-footer">
									<span class="project-stat">
										<Box size={12} />
										{loading ? '…' : pSvcs.length} service{pSvcs.length !== 1 ? 's' : ''}
									</span>
									<div class="project-badges">
										{#if failed > 0}
											<Badge tone="red">{failed} failed</Badge>
										{/if}
										{#if running > 0}
											<Badge tone="green">{running} up</Badge>
										{/if}
									</div>
								</div>
							</a>
						{/each}
					</div>
					{#if filteredProjects.length > 8}
						<div class="proj-more-foot">
							<a href="/orgs/{orgSlug}/projects" class="proj-more-link">
								View all {filteredProjects.length} projects <ArrowRight size={13} />
							</a>
						</div>
					{/if}
				{/if}
			</Card>

			<!-- Right column -->
			<div class="right-col">
				<section>
					<div class="section-head">
						<SectionLabel><Activity size={13} /> Recent Deployments</SectionLabel>
						{#if loading}<Spinner size={14} />{/if}
					</div>

					{#if loading}
						<div class="skeleton-list">
							{#each [1, 2, 3, 4] as _}
								<Skeleton variant="row" />
							{/each}
						</div>
					{:else if recentDeployments.length === 0}
						<Card padding="0">
							<EmptyState message="No deployments yet" sub="Deploy a service to see activity here.">
								{#snippet icon()}<Activity size={24} />{/snippet}
							</EmptyState>
						</Card>
					{:else}
						<ActivityList>
							{#each recentDeployments as dep (dep.id)}
								<ListRow
									iconTone={statusTone(dep.status)}
									title={dep.serviceName}
									meta="{dep.projectName} · {dep.source_ref}"
									onclick={() => goto(`/orgs/${orgSlug}/projects/${dep.projectSlug}`)}
								>
									{#snippet icon()}
										{#if dep.status === 'success'}<CheckCircle2 size={15} />
										{:else if dep.status === 'failed'}<XCircle size={15} />
										{:else if dep.status === 'running'}<Activity size={15} />
										{:else}<Clock size={15} />{/if}
									{/snippet}
									{#snippet trailing()}
										<span class="dep-right">
											<Badge tone={statusTone(dep.status)}>{dep.status}</Badge>
											<span class="dep-time">{timeAgo(dep.created_at)}</span>
										</span>
									{/snippet}
								</ListRow>
							{/each}
						</ActivityList>
					{/if}
				</section>

				<section>
					<SectionLabel><Zap size={13} /> Quick Actions</SectionLabel>
					<div class="qa-grid">
						<a class="qa-tile" href="/orgs/{orgSlug}/projects?new=1">
							<IconBadge tone="blue" size={34}><Plus size={16} /></IconBadge>
							<span class="qa-title">New Project</span>
							<span class="qa-desc">Launch a service canvas</span>
						</a>
						<a class="qa-tile" href="/orgs/{orgSlug}/settings/members">
							<IconBadge tone="purple" size={34}><Users size={16} /></IconBadge>
							<span class="qa-title">Invite Member</span>
							<span class="qa-desc">Grant team permissions</span>
						</a>
						<a class="qa-tile" href="/orgs/{orgSlug}/settings/providers">
							<IconBadge tone="green" size={34}><GitBranch size={16} /></IconBadge>
							<span class="qa-title">Git Providers</span>
							<span class="qa-desc">GitHub &amp; GitLab OAuth</span>
						</a>
						<a class="qa-tile" href="/orgs/{orgSlug}/settings">
							<IconBadge tone="yellow" size={34}><Settings size={16} /></IconBadge>
							<span class="qa-title">Org Settings</span>
							<span class="qa-desc">Domains, keys &amp; audit</span>
						</a>
					</div>
				</section>
			</div>
		</div>
	</div>
</div>

<style>
	.dash {
		padding: 24px 28px 44px;
		height: 100%;
		overflow-y: auto;
		overflow-x: hidden;
		width: 100%;
		max-width: 100%;
		min-width: 0;
	}
	.dash-inner {
		width: 100%;
		max-width: 1360px;
		margin: 0 auto;
		display: flex;
		flex-direction: column;
		gap: 20px;
	}

	/* ── Hero ────────────────────────────────────────────── */
	.ws-hero {
		position: relative;
		overflow: hidden;
		border-radius: var(--radius-lg);
		padding: 22px 24px;
		background: linear-gradient(
			135deg,
			color-mix(in srgb, var(--md-sys-color-primary-container) 62%, var(--bg-surface)) 0%,
			var(--bg-surface) 74%
		);
		border: 1px solid color-mix(in srgb, var(--accent) 18%, var(--border));
		box-shadow: var(--shadow-sm);
	}
	.ws-hero-bg {
		position: absolute;
		right: -40px;
		top: -60px;
		width: 220px;
		height: 220px;
		border-radius: 36%;
		transform: rotate(18deg);
		background: color-mix(in srgb, var(--accent) 8%, transparent);
		pointer-events: none;
	}
	.ws-hero-content {
		position: relative;
		display: flex;
		flex-direction: column;
		gap: 18px;
	}
	.ws-hero-top {
		display: flex;
		align-items: flex-start;
		justify-content: space-between;
		gap: 18px;
		flex-wrap: wrap;
	}
	.ws-hero-identity {
		display: flex;
		align-items: flex-start;
		gap: 16px;
		min-width: 0;
		flex: 1;
	}
	.ws-hero-titles {
		min-width: 0;
		flex: 1;
		display: flex;
		flex-direction: column;
		gap: 4px;
	}
	.ws-eyebrow-row {
		display: flex;
		align-items: center;
		gap: 8px;
		flex-wrap: wrap;
	}
	.ws-eyebrow {
		display: inline-flex;
		align-items: center;
		padding: 2px 8px;
		border-radius: var(--radius-xs);
		background: var(--md-sys-color-primary-container);
		color: var(--md-sys-color-on-primary-container);
		font-size: 11px;
		font-weight: 700;
		letter-spacing: 0.02em;
	}
	.ws-slug {
		font-family: var(--font-mono);
		font-size: 11.5px;
		color: var(--text-muted);
	}
	.ws-title {
		margin: 2px 0 0;
		font-size: 24px;
		font-weight: 700;
		color: var(--text-primary);
		letter-spacing: -0.025em;
		line-height: 1.2;
		text-wrap: balance;
	}
	.ws-subtitle {
		margin: 0;
		font-size: 13.5px;
		color: var(--text-secondary);
		line-height: 1.45;
	}
	.ws-failed {
		color: var(--accent-red-text);
		font-weight: 600;
	}
	.ws-labels {
		margin-top: 4px;
	}
	.ws-switcher-wrap {
		display: flex;
		flex-direction: column;
		align-items: flex-end;
		gap: 5px;
		flex-shrink: 0;
		max-width: 100%;
	}
	.ws-switcher-caption {
		font-size: 10.5px;
		font-weight: 700;
		letter-spacing: 0.04em;
		text-transform: uppercase;
		color: var(--text-muted);
	}
	.ws-hero-actions {
		display: flex;
		align-items: center;
		flex-wrap: wrap;
		gap: 8px;
	}

	/* ── Stats ───────────────────────────────────────────── */
	.stats-grid {
		display: grid;
		grid-template-columns: repeat(4, minmax(0, 1fr));
		gap: 14px;
	}
	@media (max-width: 960px) {
		.stats-grid {
			grid-template-columns: repeat(2, minmax(0, 1fr));
		}
	}
	.stat-link {
		text-decoration: none;
		display: block;
		border-radius: var(--radius-lg);
	}
	.stat-link:hover :global(.ui-stat-card) {
		border-color: var(--accent);
		transform: translateY(-2px);
		box-shadow: var(--shadow-md);
	}

	/* ── Main Grid ───────────────────────────────────────── */
	.main-grid {
		display: grid;
		grid-template-columns: minmax(0, 1fr) 390px;
		gap: 20px;
		align-items: start;
	}
	@media (max-width: 1100px) {
		.main-grid {
			grid-template-columns: minmax(0, 1fr);
		}
	}
	.right-col {
		display: flex;
		flex-direction: column;
		gap: 20px;
		min-width: 0;
	}

	.panel-header {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 12px;
		padding: 14px 18px;
		border-bottom: 1px solid var(--border);
		flex-wrap: wrap;
	}
	.panel-header-left {
		display: flex;
		align-items: center;
		gap: 10px;
	}
	.panel-header-right {
		display: flex;
		align-items: center;
		gap: 10px;
		flex-wrap: wrap;
	}
	.proj-search {
		display: block;
		width: 220px;
		max-width: 100%;
	}
	.panel-title {
		display: flex;
		align-items: center;
		gap: 10px;
		font-size: 15px;
		font-weight: 700;
		color: var(--text-primary);
	}

	.section-head {
		display: flex;
		align-items: center;
		justify-content: space-between;
	}
	.skeleton-list {
		display: flex;
		flex-direction: column;
		gap: 8px;
	}

	.project-grid {
		display: grid;
		grid-template-columns: repeat(auto-fill, minmax(220px, 1fr));
		gap: 12px;
		padding: 16px;
	}
	.project-card {
		display: flex;
		flex-direction: column;
		gap: 12px;
		padding: 16px;
		border: 1px solid var(--border);
		border-radius: var(--radius-lg);
		background: var(--md-sys-color-surface-container-low);
		text-decoration: none;
		color: inherit;
		min-width: 0;
		transition:
			background var(--transition-fast),
			border-color var(--transition-fast),
			transform var(--spring-fast),
			box-shadow var(--transition-fast);
	}
	.project-card:hover {
		background: var(--bg-surface);
		border-color: var(--accent);
		transform: translateY(-2px);
		box-shadow: var(--shadow-md);
	}
	.project-card-top {
		display: flex;
		align-items: center;
		justify-content: space-between;
	}
	.project-chevron {
		width: 28px;
		height: 28px;
		border-radius: var(--radius-sm);
		display: inline-flex;
		align-items: center;
		justify-content: center;
		color: var(--text-dim);
		transition: background var(--transition-fast), color var(--transition-fast);
	}
	.project-card:hover .project-chevron {
		background: var(--md-sys-color-primary-container);
		color: var(--md-sys-color-on-primary-container);
	}
	.project-card-body {
		display: flex;
		flex-direction: column;
		gap: 2px;
		min-width: 0;
	}
	.project-name {
		font-size: 14.5px;
		font-weight: 700;
		color: var(--text-primary);
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
	}
	.project-slug {
		font-family: var(--font-mono);
		font-size: 11px;
		color: var(--text-muted);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.project-card-footer {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 6px;
		margin-top: auto;
	}
	.project-stat {
		display: flex;
		align-items: center;
		gap: 5px;
		font-size: 12px;
		color: var(--text-muted);
		font-weight: 500;
	}
	.project-badges {
		display: flex;
		align-items: center;
		gap: 4px;
		flex-wrap: wrap;
	}
	.proj-more-foot {
		padding: 12px 16px;
		border-top: 1px solid var(--border);
		display: flex;
		justify-content: flex-end;
	}
	.proj-more-link {
		display: inline-flex;
		align-items: center;
		gap: 6px;
		font-size: 12.5px;
		font-weight: 600;
		color: var(--accent);
		text-decoration: none;
	}
	.proj-more-link:hover {
		text-decoration: underline;
	}

	.dep-right {
		display: flex;
		flex-direction: column;
		align-items: flex-end;
		gap: 4px;
	}
	.dep-time {
		font-size: 11px;
		color: var(--text-dim);
	}

	.qa-grid {
		display: grid;
		grid-template-columns: 1fr 1fr;
		gap: 10px;
	}
	.qa-tile {
		display: flex;
		flex-direction: column;
		gap: 6px;
		padding: 14px;
		border-radius: var(--radius-lg);
		background: var(--bg-surface);
		border: 1px solid var(--border);
		text-decoration: none;
		box-shadow: var(--shadow-sm);
		transition:
			border-color var(--transition-fast),
			transform var(--spring-fast),
			box-shadow var(--transition-fast);
	}
	.qa-tile:hover {
		border-color: var(--accent);
		transform: translateY(-2px);
		box-shadow: var(--shadow-md);
	}
	.qa-title {
		font-size: 13px;
		font-weight: 700;
		color: var(--text-primary);
		margin-top: 2px;
	}
	.qa-desc {
		font-size: 11.5px;
		color: var(--text-muted);
	}

	@media (max-width: 720px) {
		.ws-switcher-wrap {
			align-items: flex-start;
			width: 100%;
		}
		.proj-search {
			width: 100%;
		}
	}
	@media (max-width: 639px) {
		.dash {
			padding: 16px 14px 32px;
		}
		.ws-hero {
			padding: 18px;
		}
		.ws-title {
			font-size: 20px;
		}
		.stats-grid {
			grid-template-columns: 1fr 1fr;
		}
		.qa-grid {
			grid-template-columns: 1fr;
		}
	}
</style>
