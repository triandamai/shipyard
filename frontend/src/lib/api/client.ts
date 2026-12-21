import type {
	ApiResponse,
	User,
	Organization,
	Plan,
	PaymentRecord,
	OrgQuota,
	OrgMember,
	Invitation,
	PublicInvite,
	ProjectAssignment,
	MemberProjectAssignment,
	Project,
	ProjectState,
	Service,
	ServiceEnv,
	ArtifactSource,
	Deployment,
	DeploymentStep,
	DeploymentLog,
	Container,
	ContainerInspect,
	Domain,
	DnsCheckResult,
	Volume,
	Network,
	Topology,
	Template,
	TraefikFileResponse,
	TraefikDynamicResponse,
	ImportComposeResponse,
	AuditLogEntry,
	StaticSiteConfig,
	OrgBilling,
	ComputeNode,
	SandboxAppConfig,
	SandboxInstance,
	SandboxTemplate,
	SandboxFileEntry,
	LogPage,
	LogStatsResult,
	LogQueryParams,
	Integration,
	CreatedIntegrationKey,
	AdminWebhook,
	CreatedAdminWebhook,
	TransferOrgSearchItem,
	OrgTransfersResponse,
	WebhookTestResult,
	PaginatedAdminOrgs,
} from './types';
import { authStore } from '$lib/stores/auth.store';
import { setAuthCookies } from '$lib/auth/cookies';

const API_BASE = '/api';

class ApiClient {
	private baseUrl: string;
	private token: string | null = null;
	private _refreshPromise: Promise<boolean> | null = null;

	constructor(baseUrl: string = API_BASE) {
		this.baseUrl = baseUrl;
	}

	setToken(token: string | null) {
		this.token = token;
	}

	private async _doRefresh(): Promise<boolean> {
		try {
			// The refresh token is an HttpOnly cookie — the browser sends it
			// automatically. No body needed; no JS-readable token to send.
			const res = await fetch(`${this.baseUrl}/auth/refresh`, {
				method: 'POST',
				headers: { 'Content-Type': 'application/json' },
				credentials: 'same-origin',
			});
			if (!res.ok) return false;
			const json = await res.json();
			const newToken: string | undefined = json?.data?.access_token;
			if (!newToken) return false;
			this.token = newToken;
			setAuthCookies(newToken);
			authStore.updateAccessToken(newToken);
			return true;
		} catch {
			return false;
		}
	}

	private _tryRefresh(): Promise<boolean> {
		if (!this._refreshPromise) {
			this._refreshPromise = this._doRefresh().finally(() => {
				this._refreshPromise = null;
			});
		}
		return this._refreshPromise;
	}

	private async request<T>(
		method: string,
		path: string,
		body?: unknown,
		options?: RequestInit,
		_retry = false,
		silent403 = false
	): Promise<ApiResponse<T>> {
		const headers: Record<string, string> = {
			'Content-Type': 'application/json',
			...(options?.headers as Record<string, string>)
		};

		if (this.token) {
			headers['Authorization'] = `Bearer ${this.token}`;
		}

		try {
			const response = await fetch(`${this.baseUrl}${path}`, {
				method,
				headers,
				body: body ? JSON.stringify(body) : undefined,
				...options
			});

			const text = await response.text();

			if (!text) {
				return response.ok
					? { data: null as T, error: null }
					: { data: null, error: { code: 'ERROR', message: `HTTP ${response.status}` } };
			}

			let data: ApiResponse<T>;
			try {
				data = JSON.parse(text);
			} catch {
				return {
					data: null,
					error: {
						code: 'PARSE_ERROR',
						message: `Server returned non-JSON response (${response.status}): ${text.slice(0, 120)}`
					}
				};
			}

			if (response.status === 401) {
				if (!_retry) {
					const refreshed = await this._tryRefresh();
					if (refreshed) {
						return this.request<T>(method, path, body, options, true, silent403);
					}
				}
				// Refresh failed or already retried — session is dead.
				authStore.markSessionExpired();
			}

			if (response.status === 403 && !silent403) {
				authStore.markForbidden();
			}

			return data;
		} catch (error) {
			return {
				data: null,
				error: {
					code: 'NETWORK_ERROR',
					message: error instanceof Error ? error.message : 'Network request failed'
				}
			};
		}
	}

	async get<T>(path: string): Promise<ApiResponse<T>> {
		return this.request<T>('GET', path);
	}

	async post<T>(path: string, body?: unknown): Promise<ApiResponse<T>> {
		return this.request<T>('POST', path, body);
	}

	async put<T>(path: string, body?: unknown): Promise<ApiResponse<T>> {
		return this.request<T>('PUT', path, body);
	}

	async patch<T>(path: string, body?: unknown): Promise<ApiResponse<T>> {
		return this.request<T>('PATCH', path, body);
	}

	async delete<T>(path: string): Promise<ApiResponse<T>> {
		return this.request<T>('DELETE', path);
	}

	async postForm<T>(path: string, form: FormData): Promise<ApiResponse<T>> {
		const headers: Record<string, string> = {};
		if (this.token) headers['Authorization'] = `Bearer ${this.token}`;
		try {
			const response = await fetch(`${this.baseUrl}${path}`, {
				method: 'POST',
				headers,
				body: form,
				credentials: 'same-origin',
			});
			const text = await response.text();
			if (!text) return { data: null as T, error: null };
			try {
				return JSON.parse(text) as ApiResponse<T>;
			} catch {
				return { data: null, error: { code: 'PARSE_ERROR', message: `Non-JSON: ${text.slice(0, 120)}` } };
			}
		} catch (error) {
			return { data: null, error: { code: 'NETWORK_ERROR', message: error instanceof Error ? error.message : 'Network error' } };
		}
	}

	async putRaw<T>(path: string, body: string): Promise<ApiResponse<T>> {
		const headers: Record<string, string> = { 'Content-Type': 'text/plain' };
		if (this.token) headers['Authorization'] = `Bearer ${this.token}`;
		try {
			const response = await fetch(`${this.baseUrl}${path}`, { method: 'PUT', headers, body });
			const text = await response.text();
			if (!text) return { data: null as T, error: null };
			try {
				return JSON.parse(text) as ApiResponse<T>;
			} catch {
				return { data: null, error: { code: 'PARSE_ERROR', message: `Non-JSON: ${text.slice(0, 120)}` } };
			}
		} catch (error) {
			return { data: null, error: { code: 'NETWORK_ERROR', message: error instanceof Error ? error.message : 'Network error' } };
		}
	}

	async downloadFile(path: string, fallbackFilename: string, _retry = false): Promise<string | null> {
		const headers: Record<string, string> = {};
		if (this.token) headers['Authorization'] = `Bearer ${this.token}`;
		try {
			const response = await fetch(`${this.baseUrl}${path}`, {
				method: 'GET',
				headers,
				credentials: 'same-origin'
			});
			if (response.status === 401 && !_retry) {
				const refreshed = await this._tryRefresh();
				if (refreshed) return this.downloadFile(path, fallbackFilename, true);
			}
			if (!response.ok) {
				return `Download failed (HTTP ${response.status})`;
			}
			const blob = await response.blob();
			const url = URL.createObjectURL(blob);
			const a = document.createElement('a');
			a.href = url;
			const disp = response.headers.get('content-disposition');
			const match = disp?.match(/filename="([^"]+)"/);
			a.download = match?.[1] || fallbackFilename;
			document.body.appendChild(a);
			a.click();
			a.remove();
			URL.revokeObjectURL(url);
			return null;
		} catch (error) {
			return error instanceof Error ? error.message : 'Download error';
		}
	}

	// ─── Auth ────────────────────────────────────────────────────────
	async login(
		email: string,
		password: string
	): Promise<ApiResponse<{ access_token: string; user: User }>> {
		return this.post('/auth/login', { email, password });
	}

	async register(
		email: string,
		password: string
	): Promise<ApiResponse<{ id: string; email: string }>> {
		return this.post('/auth/register', { email, password });
	}

	async getMe(): Promise<ApiResponse<User>> {
		return this.get('/auth/me');
	}

	async logout(): Promise<ApiResponse<null>> {
		// No body needed — server reads and clears the HttpOnly refresh cookie.
		return this.post('/auth/logout');
	}

	async changePassword(currentPassword: string, newPassword: string): Promise<ApiResponse<{ message: string }>> {
		return this.put('/auth/me/password', { current_password: currentPassword, new_password: newPassword });
	}

	// ─── Setup ───────────────────────────────────────────────────────
	async getSetupStatus(): Promise<ApiResponse<{ initialized: boolean; step: string }>> {
		return this.get('/setup/status');
	}

	async checkDocker(): Promise<ApiResponse<{ success: boolean; message: string }>> {
		return this.post('/setup/check-docker');
	}

	async setupInit(data: {
		admin_email: string;
		admin_password: string;
		org_name: string;
		org_slug?: string;
		plan_id?: string;
	}): Promise<ApiResponse<unknown>> {
		return this.post('/setup/init', data);
	}

	// ─── Orgs ────────────────────────────────────────────────────────
	async getOrgs(): Promise<ApiResponse<Organization[]>> {
		return this.get('/orgs');
	}

	async getOrg(idOrSlug: string): Promise<ApiResponse<Organization>> {
		return this.get(`/orgs/${idOrSlug}`);
	}

	async createOrg(name: string, slug: string, planId?: string): Promise<ApiResponse<Organization>> {
		return this.post('/orgs', { name, slug, ...(planId ? { plan_id: planId } : {}) });
	}

	async getPlans(): Promise<ApiResponse<Plan[]>> {
		return this.get('/plans');
	}

	// ─── Projects ────────────────────────────────────────────────────
	async getProjects(orgId: string): Promise<ApiResponse<Project[]>> {
		return this.get(`/orgs/${orgId}/projects`);
	}

	async createProject(
		orgId: string,
		name: string,
		slug: string
	): Promise<ApiResponse<Project>> {
		return this.post(`/orgs/${orgId}/projects`, { name, slug });
	}

	async getProject(orgId: string, projectId: string): Promise<ApiResponse<Project>> {
		return this.get(`/orgs/${orgId}/projects/${projectId}`);
	}

	/** Wake a sleeping environment. 202 → waking, 200 → already running. */
	async wakeProject(projectId: string): Promise<ApiResponse<{ state: ProjectState }>> {
		return this.post(`/projects/${projectId}/wake`, {});
	}

	async deleteProject(orgId: string, projectId: string): Promise<ApiResponse<{ message: string }>> {
		return this.delete(`/orgs/${orgId}/projects/${projectId}`);
	}

	async updateProject(orgId: string, projectId: string, name: string): Promise<ApiResponse<Project>> {
		return this.put(`/orgs/${orgId}/projects/${projectId}`, { name });
	}

	async patchNodePositions(
		orgId: string,
		projectId: string,
		positions: Record<string, { x: number; y: number }>
	): Promise<ApiResponse<{ ok: boolean }>> {
		return this.patch(`/orgs/${orgId}/projects/${projectId}/node-positions`, { positions });
	}

	// ─── Services ────────────────────────────────────────────────────
	async getServices(projectId: string): Promise<ApiResponse<Service[]>> {
		return this.get(`/projects/${projectId}/services`);
	}

	async getService(projectId: string, serviceId: string): Promise<ApiResponse<Service>> {
		return this.get(`/projects/${projectId}/services/${serviceId}`);
	}

	async createService(
		projectId: string,
		data: {
			name: string;
			slug: string;
			type: string;
			directory_path?: string;
			replicas?: number;
			git_repo_url?: string | null;
			git_branch?: string;
		}
	): Promise<ApiResponse<Service>> {
		return this.post(`/projects/${projectId}/services`, data);
	}

	async updateService(
		projectId: string,
		serviceId: string,
		data: Partial<{
			name: string;
			replicas: number;
			ports: string[];
			image: string;
			cpu_limit: number | null;
			memory_limit_mb: number | null;
			git_branch: string;
			auto_deploy: boolean;
			git_deploy_strategy: 'push' | 'tag' | 'pull_request';
			git_deploy_branch: string | null;
			git_provider_id:string|null;
			git_deploy_tag_pattern: string | null;
			deploy_strategy: 'auto' | 'start_first' | 'stop_first';
			healthcheck_path: string | null;
			healthcheck_port: number | null;
			healthcheck_interval_secs: number;
			healthcheck_timeout_secs: number;
			healthcheck_retries: number;
			healthcheck_start_period_secs: number;
			stop_grace_period_secs: number;
		}>
	): Promise<ApiResponse<Service>> {
		return this.put(`/projects/${projectId}/services/${serviceId}`, data);
	}

	async deleteService(projectId: string, serviceId: string): Promise<ApiResponse<null>> {
		return this.delete(`/projects/${projectId}/services/${serviceId}`);
	}

	/** Copy a service's configuration into a new, stopped service (same or another project). */
	async duplicateService(
		projectId: string,
		serviceId: string,
		data: { name: string; slug: string; target_project_id?: string }
	): Promise<ApiResponse<DuplicateServiceResult>> {
		return this.post(`/projects/${projectId}/services/${serviceId}/duplicate`, data);
	}

	async getWebhookToken(projectId: string, serviceId: string): Promise<ApiResponse<{ token: string }>> {
		return this.get(`/projects/${projectId}/services/${serviceId}/webhook`);
	}

	async rotateWebhookToken(projectId: string, serviceId: string): Promise<ApiResponse<{ token: string }>> {
		return this.post(`/projects/${projectId}/services/${serviceId}/webhook/rotate`, {});
	}

	async getConnectionInfo(projectId: string, serviceId: string): Promise<ApiResponse<import('./types').ConnectionInfo>> {
		return this.get(`/projects/${projectId}/services/${serviceId}/connection`);
	}

	async revealEnv(projectId: string, serviceId: string, envId: string): Promise<ApiResponse<{ value: string }>> {
		return this.get(`/projects/${projectId}/services/${serviceId}/env/${envId}/reveal`);
	}

	async deployService(serviceId: string): Promise<ApiResponse<Deployment>> {
		return this.post(`/services/${serviceId}/deploy`);
	}

	async stopService(serviceId: string): Promise<ApiResponse<null>> {
		return this.post(`/services/${serviceId}/stop`);
	}

	async redeployService(serviceId: string): Promise<ApiResponse<Deployment>> {
		return this.post(`/services/${serviceId}/redeploy`);
	}

	async rollbackDeployment(serviceId: string, deploymentId: string): Promise<ApiResponse<{ deployment_id: string }>> {
		return this.post(`/services/${serviceId}/deployments/${deploymentId}/rollback`);
	}

	async restartService(serviceId: string): Promise<ApiResponse<unknown>> {
		return this.post(`/services/${serviceId}/restart`);
	}

	// ─── Static Sites ────��────────────────────────────────────────────
	async getStaticConfig(serviceId: string): Promise<ApiResponse<StaticSiteConfig>> {
		return this.get(`/services/${serviceId}/static/config`);
	}

	async updateStaticConfig(serviceId: string, body: Partial<StaticSiteConfig>): Promise<ApiResponse<StaticSiteConfig>> {
		return this.put(`/services/${serviceId}/static/config`, body);
	}

	async uploadStaticSite(serviceId: string, file: File, message?: string): Promise<ApiResponse<{ deployment_id: string }>> {
		const form = new FormData();
		form.append('artifact', file);
		if (message) form.append('message', message);
		return this.postForm(`/services/${serviceId}/static/upload`, form);
	}

	async getStaticLogs(serviceId: string, tail: number = 500): Promise<ApiResponse<string[]>> {
		return this.get(`/services/${serviceId}/static/logs?tail=${tail}`);
	}

	// ─── Env Vars ────────────────────────────────────────────────────
	async getServiceEnvs(serviceId: string): Promise<ApiResponse<ServiceEnv[]>> {
		return this.get(`/services/${serviceId}/env`);
	}

	async upsertEnv(
		serviceId: string,
		data: { key: string; value: string; is_secret: boolean }
	): Promise<ApiResponse<ServiceEnv>> {
		return this.post(`/services/${serviceId}/env`, data);
	}

	async deleteEnv(serviceId: string, envId: string): Promise<ApiResponse<null>> {
		return this.delete(`/services/${serviceId}/env/${envId}`);
	}

	async bulkSetEnvs(
		serviceId: string,
		envs: Array<{ key: string; value: string; is_secret: boolean }>
	): Promise<ApiResponse<ServiceEnv[]>> {
		return this.post(`/services/${serviceId}/env/bulk`, { envs });
	}

	// ─── Artifact Source (Shipyard registry binding) ─────────────────
	async getArtifactSource(serviceId: string): Promise<ApiResponse<ArtifactSource>> {
		return this.get(`/services/${serviceId}/artifact-source`);
	}

	async putArtifactSource(
		serviceId: string,
		data: { namespace_id: string; repo: string; tag?: string; auto_deploy_on_push?: boolean }
	): Promise<ApiResponse<ArtifactSource>> {
		return this.put(`/services/${serviceId}/artifact-source`, data);
	}

	// ─── Deployments ─────────────────────────────────────────────────
	async getDeployments(serviceId: string): Promise<ApiResponse<Deployment[]>> {
		return this.get(`/services/${serviceId}/deployments`);
	}

	async getDeployment(deploymentId: string): Promise<ApiResponse<Deployment>> {
		return this.get(`/deployments/${deploymentId}`);
	}

	async getDeploymentSteps(deploymentId: string): Promise<ApiResponse<DeploymentStep[]>> {
		return this.get(`/deployments/${deploymentId}/steps`);
	}

	async getDeploymentLogs(
		deploymentId: string,
		stepId?: string
	): Promise<ApiResponse<DeploymentLog[]>> {
		const path = stepId
			? `/deployments/${deploymentId}/logs?step_id=${stepId}`
			: `/deployments/${deploymentId}/logs`;
		return this.get(path);
	}

	async cancelDeployment(deploymentId: string): Promise<ApiResponse<Deployment>> {
		return this.post(`/deployments/${deploymentId}/cancel`);
	}

	// ─── Containers ──────────────────────────────────────────────────
	async getServiceContainers(serviceId: string): Promise<ApiResponse<Container[]>> {
		return this.get(`/services/${serviceId}/containers`);
	}

	async getProjectContainers(projectId: string): Promise<ApiResponse<Container[]>> {
		return this.get(`/projects/${projectId}/containers`);
	}

	// ─── Topology ────────────────────────────────────────────────────
	async getTopology(projectId: string): Promise<ApiResponse<Topology>> {
		return this.get(`/projects/${projectId}/topology`);
	}

	// ─── Containers ──────────────────────────────────────────────────
	async deleteContainer(serviceId: string, containerId: string): Promise<ApiResponse<null>> {
		return this.delete(`/services/${serviceId}/containers/${containerId}`);
	}

	async inspectContainer(serviceId: string, containerId: string): Promise<ApiResponse<ContainerInspect>> {
		return this.get(`/services/${serviceId}/containers/${containerId}/inspect`);
	}

	async stopContainer(serviceId: string, containerId: string): Promise<ApiResponse<unknown>> {
		return this.post(`/services/${serviceId}/containers/${containerId}/stop`);
	}

	async restartContainer(serviceId: string, containerId: string): Promise<ApiResponse<unknown>> {
		return this.post(`/services/${serviceId}/containers/${containerId}/restart`);
	}

	// ─── Resources ───────────────────────────────────────────────────
	async getDomains(serviceId: string): Promise<ApiResponse<Domain[]>> {
		return this.get(`/services/${serviceId}/domains`);
	}

	async createDomain(
		serviceId: string,
		data: { hostname: string; tls_enabled: boolean; cert_provider: string; port: number | null }
	): Promise<ApiResponse<Domain>> {
		return this.post(`/services/${serviceId}/domains`, data);
	}

	async deleteDomain(serviceId: string, domainId: string): Promise<ApiResponse<null>> {
		return this.delete(`/services/${serviceId}/domains/${domainId}`);
	}

	async checkDomainDns(serviceId: string, domainId: string): Promise<ApiResponse<DnsCheckResult>> {
		return this.get(`/services/${serviceId}/domains/${domainId}/check-dns`);
	}

	async getVolumes(serviceId: string): Promise<ApiResponse<Volume[]>> {
		return this.get(`/services/${serviceId}/volumes`);
	}

	async getVolumeAdvice(serviceId: string): Promise<ApiResponse<import('./types').VolumeAdvice>> {
		return this.get(`/services/${serviceId}/volumes/advice`);
	}

	async getNetworks(projectId: string): Promise<ApiResponse<Network[]>> {
		return this.get(`/projects/${projectId}/networks`);
	}

	async getProjectVolumes(projectId: string): Promise<ApiResponse<Volume[]>> {
		return this.get(`/projects/${projectId}/volumes`);
	}

	async attachVolumeToService(projectId: string, volumeId: string, serviceId: string): Promise<ApiResponse<unknown>> {
		return this.post(`/projects/${projectId}/volumes/${volumeId}/attach`, { service_id: serviceId });
	}

	async createNetwork(
		projectId: string,
		data: { name: string; driver: string; subnet: string }
	): Promise<ApiResponse<Network>> {
		return this.post(`/projects/${projectId}/networks`, data);
	}

	async attachNetwork(projectId: string, networkId: string, serviceId: string): Promise<ApiResponse<unknown>> {
		return this.post(`/projects/${projectId}/networks/${networkId}/attach`, { service_id: serviceId });
	}

	async detachNetwork(projectId: string, networkId: string, serviceId: string): Promise<ApiResponse<unknown>> {
		return this.delete(`/projects/${projectId}/networks/${networkId}/services/${serviceId}`);
	}

	async getServiceNetworks(serviceId: string): Promise<ApiResponse<Network[]>> {
		return this.get(`/services/${serviceId}/networks`);
	}

	// ─── Templates ───────────────────────────────────────────────────
	async getTemplates(): Promise<ApiResponse<Template[]>> {
		return this.get('/templates');
	}

	async getTemplate(id: string): Promise<ApiResponse<Template>> {
		return this.get(`/templates/${id}`);
	}

	// ─── Members ─────────────────────────────────────────────────────
	async getMembers(orgId: string): Promise<ApiResponse<OrgMember[]>> {
		return this.get(`/orgs/${orgId}/members`);
	}

	async inviteMember(
		orgId: string,
		email: string,
		role: string,
		permissions: string[] = [],
		project_assignments: ProjectAssignment[] = []
	): Promise<ApiResponse<Invitation>> {
		return this.post(`/orgs/${orgId}/members/invite`, { email, role, permissions, project_assignments });
	}

	async changeMemberRole(orgId: string, userId: string, role: string): Promise<ApiResponse<OrgMember>> {
		return this.put(`/orgs/${orgId}/members/${userId}/role`, { role });
	}

	async setMemberPermissions(orgId: string, userId: string, permissions: string[]): Promise<ApiResponse<string[]>> {
		return this.put(`/orgs/${orgId}/members/${userId}/permissions`, { permissions });
	}

	async removeMember(orgId: string, userId: string): Promise<ApiResponse<unknown>> {
		return this.delete(`/orgs/${orgId}/members/${userId}`);
	}

	// ─── Invitations ──────────────────────────────────────────────────
	async getAuditLogs(orgId: string, cursor?: string, limit = 50): Promise<ApiResponse<{ items: AuditLogEntry[]; next_cursor: string | null }>> {
		const qs = cursor
			? `?cursor=${encodeURIComponent(cursor)}&limit=${limit}`
			: `?limit=${limit}`;
		return this.get(`/orgs/${orgId}/audit-logs${qs}`);
	}

	async getInvitations(orgId: string): Promise<ApiResponse<Invitation[]>> {
		return this.get(`/orgs/${orgId}/invitations`);
	}

	async cancelInvitation(orgId: string, invitationId: string): Promise<ApiResponse<unknown>> {
		return this.delete(`/orgs/${orgId}/invitations/${invitationId}`);
	}

	async getMemberProjects(orgId: string, userId: string): Promise<ApiResponse<MemberProjectAssignment[]>> {
		return this.get(`/orgs/${orgId}/members/${userId}/projects`);
	}

	async setMemberProjects(
		orgId: string,
		userId: string,
		assignments: { project_id: string; permissions: string[] }[]
	): Promise<ApiResponse<MemberProjectAssignment[]>> {
		return this.put(`/orgs/${orgId}/members/${userId}/projects`, { assignments });
	}

	// ─── Public Invitations (no auth) ────────────────────────────────
	async getInvitation(token: string): Promise<ApiResponse<PublicInvite>> {
		return this.get(`/invite/${token}`);
	}

	async completeInvitation(
		token: string,
		password: string
	): Promise<ApiResponse<{ access_token: string; user_id: string; email: string }>> {
		return this.post(`/invite/${token}/complete`, { password });
	}

	async rejectInvitation(token: string): Promise<ApiResponse<{ message: string }>> {
		return this.post(`/invite/${token}/reject`, {});
	}

	async acceptInvitation(
		orgId: string,
		token: string
	): Promise<ApiResponse<{ message: string; org_id: string; role: string }>> {
		return this.post(`/orgs/${orgId}/invitations/${token}/accept`, {});
	}

	async getMyMembership(orgId: string): Promise<ApiResponse<OrgMember>> {
		return this.get(`/orgs/${orgId}/members/me`);
	}

	// ─── Docker Compose ──────────────────────────────────────────────
	async importCompose(
		projectId: string,
		composeYaml: string,
		rootName: string,
		rootSlug: string
	): Promise<ApiResponse<ImportComposeResponse>> {
		return this.post(`/projects/${projectId}/compose/import`, {
			compose_yaml: composeYaml,
			root_name: rootName,
			root_slug: rootSlug
		});
	}

	// ─── Traefik Files ────────────────────────────────────────────────
	async getTraefikStatic(): Promise<ApiResponse<TraefikFileResponse>> {
		return this.get('/settings/traefik/static');
	}

	async getTraefikDynamic(): Promise<ApiResponse<TraefikDynamicResponse>> {
		return this.get('/settings/traefik/dynamic');
	}

	async getTraefikDynamicFile(filename: string): Promise<ApiResponse<TraefikFileResponse>> {
		return this.get(`/settings/traefik/dynamic/${encodeURIComponent(filename)}`);
	}

	// ─── Admin ────────────────────────────────────────────────────────
	async checkVersion(): Promise<ApiResponse<import('./types').VersionInfo>> {
		return this.get('/admin/version');
	}

	async getSwarmNodes(orgId: string): Promise<ApiResponse<import('./types').SwarmNode[]>> {
		return this.get(`/admin/docker/nodes?org_id=${orgId}`);
	}

	async getSwarmJoinTokens(orgId: string): Promise<ApiResponse<import('./types').SwarmJoinTokens>> {
		return this.get(`/admin/docker/swarm/join-tokens?org_id=${orgId}`);
	}

	async triggerUpdate(): Promise<ApiResponse<{ message: string; output: string }>> {
		return this.post('/admin/update');
	}

	// ─── Admin Deployments ────────────────────────────────────────────
	async listAllDeployments(orgId: string, params?: { status?: string; page?: number; per_page?: number }): Promise<ApiResponse<import('./types').AdminDeploymentsResponse>> {
		const qs = new URLSearchParams();
		qs.set('org_id', orgId);
		if (params?.status) qs.set('status', params.status);
		if (params?.page) qs.set('page', String(params.page));
		if (params?.per_page) qs.set('per_page', String(params.per_page));
		return this.get(`/admin/deployments?${qs}`);
	}

	// ─── API Key Management ───────────────────────────────────────────
	async listApiKeys(orgId: string): Promise<ApiResponse<import('./types').ApiKeyItem[]>> {
		return this.get(`/admin/api-keys?org_id=${orgId}`);
	}

	async createApiKey(orgId: string, body: import('./types').CreateApiKeyRequest): Promise<ApiResponse<import('./types').CreatedApiKey>> {
		return this.post(`/admin/api-keys?org_id=${orgId}`, body);
	}

	async revokeApiKey(orgId: string, keyId: string): Promise<ApiResponse<null>> {
		return this.delete(`/admin/api-keys/${keyId}?org_id=${orgId}`);
	}

	// ─── DB Client ──────────────────────────────────────────────────────────────

	async getDbMeta(serviceId: string): Promise<ApiResponse<import('./types').DbMeta>> {
		return this.get(`/services/${serviceId}/db/meta`);
	}

	async runDbQuery(serviceId: string, body: import('./types').DbQueryRequest): Promise<ApiResponse<import('./types').DbQueryResult>> {
		return this.post(`/services/${serviceId}/db/query`, body);
	}

	async getAdminDbUsers(): Promise<ApiResponse<import('./types').DbRoleInfo[]>> {
		return this.get('/admin/db/users');
	}

	async runAdminDbQuery(sql: string): Promise<ApiResponse<import('./types').DbQueryResult>> {
		return this.post('/admin/db/query', { sql });
	}

	// ─── Git Providers ──────────────────────────────────────────────────────────
	async listGitProviders(orgId: string): Promise<ApiResponse<import('./types').GitProvider[]>> {
		return this.get(`/orgs/${orgId}/git-providers`);
	}

	async createGitProvider(orgId: string, body: { name: string; provider_type: string; auth_type: string; token: string }): Promise<ApiResponse<import('./types').GitProvider>> {
		return this.post(`/orgs/${orgId}/git-providers`, body);
	}

	async deleteGitProvider(orgId: string, providerId: string): Promise<ApiResponse<null>> {
		return this.delete(`/orgs/${orgId}/git-providers/${providerId}`);
	}

	// ─── Cloudflare ─────────────────────────────────────────────────────────────
	async getCloudflareConnection(orgId: string): Promise<ApiResponse<import('./types').CloudflareConnectionStatus>> {
		return this.get(`/orgs/${orgId}/cloudflare`);
	}

	async connectCloudflare(orgId: string, apiToken: string): Promise<ApiResponse<import('./types').CloudflareConnection>> {
		return this.post(`/orgs/${orgId}/cloudflare`, { api_token: apiToken });
	}

	async disconnectCloudflare(orgId: string): Promise<ApiResponse<null>> {
		return this.delete(`/orgs/${orgId}/cloudflare`);
	}

	async getSandboxPreviewDns(): Promise<ApiResponse<import('./types').SandboxPreviewDnsStatus>> {
		// This endpoint is owner/superadmin-only; a 403 here is expected for most
		// viewers of the org-scoped Cloudflare settings page and must be handled
		// as an ordinary ApiResponse error, not the global "Access Restricted"
		// dialog — hence silent403 (see request()).
		return this.request('GET', `/admin/sandbox/preview-dns`, undefined, undefined, false, true);
	}

	async setSandboxPreviewDnsOwner(orgId: string, proxied: boolean = false): Promise<ApiResponse<null>> {
		return this.put(`/admin/sandbox/preview-dns`, { org_id: orgId, proxied });
	}

	async syncSandboxPreviewDns(): Promise<ApiResponse<import('./types').SandboxPreviewDnsStatus>> {
		return this.post(`/admin/sandbox/preview-dns/sync`, {});
	}

	// ─── Billing ────────────────────────────────────────────────────────────────
	getBilling(orgId: string): Promise<ApiResponse<OrgBilling>> {
		return this.request<OrgBilling>('GET', `/orgs/${orgId}/billing`);
	}

	getBillingHistory(orgId: string): Promise<ApiResponse<PaymentRecord[]>> {
		return this.request<PaymentRecord[]>('GET', `/orgs/${orgId}/billing/history`);
	}

	getOrgQuota(orgId: string): Promise<ApiResponse<OrgQuota>> {
		return this.request<OrgQuota>('GET', `/orgs/${orgId}/quota`);
	}

	createCheckoutSession(orgId: string, tier: 'pro' | 'max', successUrl: string, cancelUrl: string): Promise<ApiResponse<{ url: string }>> {
		return this.request<{ url: string }>('POST', `/orgs/${orgId}/billing/checkout`, {
			tier,
			success_url: successUrl,
			cancel_url: cancelUrl,
		});
	}

	// ─── Compute Nodes ──────────────────────────────────────────────────────────
	listNodes(orgId: string): Promise<ApiResponse<ComputeNode[]>> {
		return this.request<ComputeNode[]>('GET', `/orgs/${orgId}/nodes`);
	}

	getNode(orgId: string, nodeId: string): Promise<ApiResponse<ComputeNode>> {
		return this.request<ComputeNode>('GET', `/orgs/${orgId}/nodes/${nodeId}`);
	}

	migrateNode(orgId: string, nodeId: string): Promise<ApiResponse<{ message: string; deployment_ids: string[] }>> {
		return this.request('POST', `/orgs/${orgId}/nodes/${nodeId}/migrate`);
	}

	// ─── Super Admin ──────────────────────────────────────────────────────────────
	getAdminStats(): Promise<ApiResponse<import('./types').AdminStats>> {
		return this.request('GET', '/admin/stats');
	}

	getAdminOrgs(): Promise<ApiResponse<import('./types').AdminOrg[]>> {
		return this.request('GET', '/admin/orgs');
	}

	patchAdminOrg(orgId: string, body: { sub_status?: string }): Promise<ApiResponse<unknown>> {
		return this.request('PATCH', `/admin/orgs/${orgId}`, body);
	}

	deleteAdminOrg(orgId: string): Promise<ApiResponse<{ deleted: boolean; report?: unknown }>> {
		return this.request('DELETE', `/admin/orgs/${orgId}`);
	}

	deleteAdminProject(projectId: string): Promise<ApiResponse<{ deleted: boolean; report?: unknown }>> {
		return this.request('DELETE', `/admin/projects/${projectId}`);
	}

	getAdminOrgQuota(orgId: string): Promise<ApiResponse<OrgQuota>> {
		return this.request('GET', `/admin/orgs/${orgId}/quota`);
	}

	putAdminOrgQuota(orgId: string, body: Omit<OrgQuota, 'org_id' | 'plan_id' | 'projects_used' | 'members_used'>): Promise<ApiResponse<unknown>> {
		return this.request('PUT', `/admin/orgs/${orgId}/quota`, body);
	}

	getAdminUsers(): Promise<ApiResponse<import('./types').AdminUser[]>> {
		return this.request('GET', '/admin/users');
	}

	patchAdminUser(userId: string, body: { is_superadmin?: boolean; is_suspended?: boolean }): Promise<ApiResponse<unknown>> {
		return this.request('PATCH', `/admin/users/${userId}`, body);
	}

	getAdminNodes(): Promise<ApiResponse<import('./types').AdminNode[]>> {
		return this.request('GET', '/admin/nodes');
	}

	getAdminSwarmNodes(): Promise<ApiResponse<{ id: string; hostname: string; role: string; status: string; availability: string; engine_version: string | null; addr: string | null }[]>> {
		return this.request('GET', '/admin/swarm/nodes');
	}

	getSystemConfig(): Promise<ApiResponse<Record<string, unknown>>> {
		return this.request('GET', '/admin/config');
	}

	patchSystemConfig(key: string, value: unknown): Promise<ApiResponse<unknown>> {
		return this.request('PATCH', `/admin/config/${key}`, { value });
	}

	getAdminAuditLogs(opts: { cursor?: string; page?: number; limit?: number; org_id?: string } = {}): Promise<ApiResponse<{ items: import('./types').AuditLogEntry[]; next_cursor: string | null; total?: number }>> {
		const p = new URLSearchParams();
		if (opts.cursor)  p.set('cursor', opts.cursor);
		if (opts.page !== undefined) p.set('page', String(opts.page));
		if (opts.limit)   p.set('limit', String(opts.limit));
		if (opts.org_id)  p.set('org_id', opts.org_id);
		const qs = p.toString() ? `?${p}` : '';
		return this.request('GET', `/admin/audit-logs${qs}`);
	}

	// ─── Install Analytics ────────────────────────────────────────────

	getAdminInstallSummary(opts: { days?: number } = {}): Promise<ApiResponse<import('./types').InstallAnalyticsSummary>> {
		const p = new URLSearchParams();
		if (opts.days && opts.days > 0) p.set('days', String(opts.days));
		const qs = p.toString() ? `?${p}` : '';
		return this.request('GET', `/admin/telemetry/installs/summary${qs}`);
	}

	getAdminInstallEvents(opts: { page?: number; limit?: number; install_type?: string; status?: string } = {}): Promise<ApiResponse<import('./types').ListInstallEventsResponse>> {
		const p = new URLSearchParams();
		if (opts.page !== undefined) p.set('page', String(opts.page));
		if (opts.limit !== undefined) p.set('limit', String(opts.limit));
		if (opts.install_type) p.set('install_type', opts.install_type);
		if (opts.status) p.set('status', opts.status);
		const qs = p.toString() ? `?${p}` : '';
		return this.request('GET', `/admin/telemetry/installs${qs}`);
	}

	// ─── Observability & Logs ─────────────────────────────────────────

	getAdminLogs(opts: LogQueryParams = {}): Promise<ApiResponse<LogPage>> {
		const p = new URLSearchParams();
		for (const [k, v] of Object.entries(opts)) {
			if (v !== undefined && v !== null && v !== '') p.set(k, String(v));
		}
		const qs = p.toString() ? `?${p}` : '';
		return this.request('GET', `/admin/logs${qs}`);
	}

	getAdminLogStats(opts: LogQueryParams = {}): Promise<ApiResponse<LogStatsResult>> {
		const p = new URLSearchParams();
		for (const [k, v] of Object.entries(opts)) {
			if (v !== undefined && v !== null && v !== '') p.set(k, String(v));
		}
		const qs = p.toString() ? `?${p}` : '';
		return this.request('GET', `/admin/logs/stats${qs}`);
	}

	getOrgLogs(orgId: string, opts: LogQueryParams = {}): Promise<ApiResponse<LogPage>> {
		const p = new URLSearchParams();
		for (const [k, v] of Object.entries(opts)) {
			if (v !== undefined && v !== null && v !== '') p.set(k, String(v));
		}
		const qs = p.toString() ? `?${p}` : '';
		return this.request('GET', `/orgs/${orgId}/logs${qs}`);
	}

	getOrgLogStats(orgId: string, opts: LogQueryParams = {}): Promise<ApiResponse<LogStatsResult>> {
		const p = new URLSearchParams();
		for (const [k, v] of Object.entries(opts)) {
			if (v !== undefined && v !== null && v !== '') p.set(k, String(v));
		}
		const qs = p.toString() ? `?${p}` : '';
		return this.request('GET', `/orgs/${orgId}/logs/stats${qs}`);
	}

	getProjectLogs(projectId: string, opts: LogQueryParams = {}): Promise<ApiResponse<LogPage>> {
		const p = new URLSearchParams();
		for (const [k, v] of Object.entries(opts)) {
			if (v !== undefined && v !== null && v !== '') p.set(k, String(v));
		}
		const qs = p.toString() ? `?${p}` : '';
		return this.request('GET', `/projects/${projectId}/logs${qs}`);
	}

	getServiceLogs(serviceId: string, opts: LogQueryParams = {}): Promise<ApiResponse<LogPage>> {
		const p = new URLSearchParams();
		for (const [k, v] of Object.entries(opts)) {
			if (v !== undefined && v !== null && v !== '') p.set(k, String(v));
		}
		const qs = p.toString() ? `?${p}` : '';
		return this.request('GET', `/services/${serviceId}/logs${qs}`);
	}

	// ─── Sandbox Apps ────────────────────────────────────────────────

	async createSandboxApp(
		projectId: string,
		data: { name: string; slug: string; template: SandboxTemplate }
	): Promise<ApiResponse<{ id: string; project_id: string; name: string; slug: string; type: string }>> {
		return this.post(`/projects/${projectId}/apps`, data);
	}

	async getSandboxInstance(serviceId: string): Promise<ApiResponse<SandboxInstance>> {
		return this.get(`/apps/${serviceId}/sandbox/status`);
	}

	async startSandbox(serviceId: string): Promise<ApiResponse<{ status: string; preview_url: string | null; pending: boolean; last_error: string | null }>> {
		return this.post(`/apps/${serviceId}/sandbox/start`);
	}

	async stopSandbox(serviceId: string): Promise<ApiResponse<{ status: string }>> {
		return this.post(`/apps/${serviceId}/sandbox/stop`);
	}

	async heartbeatSandbox(serviceId: string): Promise<ApiResponse<{ ok: boolean }>> {
		return this.post(`/apps/${serviceId}/sandbox/heartbeat`);
	}

	async getSandboxFileTree(serviceId: string): Promise<ApiResponse<{ entries: SandboxFileEntry[]; truncated: boolean }>> {
		return this.get(`/apps/${serviceId}/files/tree`);
	}

	async readSandboxFile(serviceId: string, path: string): Promise<ApiResponse<string>> {
		return this.get(`/apps/${serviceId}/files/content?path=${encodeURIComponent(path)}`);
	}

	async writeSandboxFile(serviceId: string, path: string, content: string): Promise<ApiResponse<{ path: string }>> {
		return this.putRaw(`/apps/${serviceId}/files/content?path=${encodeURIComponent(path)}`, content);
	}

	async mkdirSandboxFile(serviceId: string, path: string): Promise<ApiResponse<{ path: string }>> {
		return this.post(`/apps/${serviceId}/files/mkdir?path=${encodeURIComponent(path)}`);
	}

	async deleteSandboxFile(serviceId: string, path: string): Promise<ApiResponse<{ deleted: string }>> {
		return this.delete(`/apps/${serviceId}/files/entry?path=${encodeURIComponent(path)}`);
	}

	async renameSandboxFile(serviceId: string, from: string, to: string): Promise<ApiResponse<{ from: string; to: string }>> {
		return this.post(`/apps/${serviceId}/files/rename`, { from, to });
	}

	async mintSandboxExecToken(serviceId: string): Promise<ApiResponse<{ token: string }>> {
		return this.post(`/apps/${serviceId}/exec/token`);
	}

	// ─── Platform Integrations ───────────────────────────────────────

	async getAdminIntegrations(): Promise<ApiResponse<Integration[]>> {
		return this.get('/admin/integrations');
	}

	async createAdminIntegration(body: { name: string }): Promise<ApiResponse<{ id: string; name: string }>> {
		return this.post('/admin/integrations', body);
	}

	async deleteAdminIntegration(integrationId: string): Promise<ApiResponse<{ deleted: string }>> {
		return this.delete(`/admin/integrations/${integrationId}`);
	}

	async createAdminIntegrationKey(
		integrationId: string,
		body: { name: string; scopes: string[] }
	): Promise<ApiResponse<CreatedIntegrationKey>> {
		return this.post(`/admin/integrations/${integrationId}/keys`, body);
	}

	async revokeAdminIntegrationKey(
		integrationId: string,
		keyId: string
	): Promise<ApiResponse<{ revoked: string }>> {
		return this.delete(`/admin/integrations/${integrationId}/keys/${keyId}`);
	}

	async linkAdminIntegrationOrg(
		integrationId: string,
		orgId: string,
		body: { external_id?: string } = {}
	): Promise<ApiResponse<{ org_id: string; external_id: string }>> {
		return this.put(`/admin/integrations/${integrationId}/orgs/${orgId}`, body);
	}

	async unlinkAdminIntegrationOrg(
		integrationId: string,
		orgId: string
	): Promise<ApiResponse<{ released: string }>> {
		return this.delete(`/admin/integrations/${integrationId}/orgs/${orgId}`);
	}

	async getAdminIntegrationOrgs(
		integrationId: string,
		params: { page?: number; limit?: number; search?: string } = {}
	): Promise<ApiResponse<PaginatedAdminOrgs>> {
		const qs = new URLSearchParams();
		if (params.page) qs.set('page', String(params.page));
		if (params.limit) qs.set('limit', String(params.limit));
		if (params.search) qs.set('search', params.search);
		const q = qs.toString();
		return this.get(`/admin/integrations/${integrationId}/orgs${q ? `?${q}` : ''}`);
	}

	async getAdminIntegrationWebhooks(
		integrationId: string
	): Promise<ApiResponse<AdminWebhook[]>> {
		return this.get(`/admin/integrations/${integrationId}/webhooks`);
	}

	async createAdminIntegrationWebhook(
		integrationId: string,
		body: { url: string; events?: string[]; org?: string }
	): Promise<ApiResponse<CreatedAdminWebhook>> {
		return this.post(`/admin/integrations/${integrationId}/webhooks`, body);
	}

	async deleteAdminIntegrationWebhook(
		integrationId: string,
		webhookId: string
	): Promise<ApiResponse<{ deleted: string }>> {
		return this.delete(`/admin/integrations/${integrationId}/webhooks/${webhookId}`);
	}

	async testAdminIntegrationWebhook(
		integrationId: string,
		webhookId: string
	): Promise<ApiResponse<WebhookTestResult>> {
		return this.post(`/admin/integrations/${integrationId}/webhooks/${webhookId}/test`, {});
	}

	// ─── Ownership Transfers ───────────────────────────────────────────────────

	async searchOrganizations(query?: string): Promise<ApiResponse<TransferOrgSearchItem[]>> {
		const q = query ? `?q=${encodeURIComponent(query)}` : '';
		return this.get(`/orgs/search${q}`);
	}

	async transferProject(
		orgId: string,
		projectId: string,
		targetOrgId: string
	): Promise<ApiResponse<{ transfer_id: string; status: string; message: string }>> {
		return this.post(`/orgs/${orgId}/projects/${projectId}/transfer`, { target_org_id: targetOrgId });
	}

	async transferService(
		serviceId: string,
		targetOrgId: string
	): Promise<ApiResponse<{ transfer_id: string; status: string; message: string }>> {
		return this.post(`/services/${serviceId}/transfer`, { target_org_id: targetOrgId });
	}

	async getOrgTransfers(orgId: string): Promise<ApiResponse<OrgTransfersResponse>> {
		return this.get(`/orgs/${orgId}/transfers`);
	}

	async claimServiceTransfer(
		transferId: string,
		targetProjectId: string
	): Promise<ApiResponse<{ transfer_id: string; status: string; message: string }>> {
		return this.post(`/service-transfers/${transferId}/claim`, { target_project_id: targetProjectId });
	}

	async cancelServiceTransfer(
		transferId: string
	): Promise<ApiResponse<{ transfer_id: string; status: string; message: string }>> {
		return this.post(`/service-transfers/${transferId}/cancel`, {});
	}

	async rejectServiceTransfer(
		transferId: string
	): Promise<ApiResponse<{ transfer_id: string; status: string; message: string }>> {
		return this.post(`/service-transfers/${transferId}/reject`, {});
	}
}

export const api = new ApiClient();
export default api;

export interface DuplicateServiceResult {
	service_id: string;
	project_id: string;
	name: string;
	slug: string;
	volumes: number;
	networks_dropped: number;
	domains_not_copied: string[];
}
