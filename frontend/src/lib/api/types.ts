// ─── API Types ─────────────────────────────────────────────────
// Mirror of Rust backend types for type safety across the stack.

// Enums
export type MemberRole = 'owner' | 'admin' | 'member' | 'viewer';
export type ServiceType = 'git' | 'docker' | 'docker_compose' | 'manual' | 'static' | 'database' | 'sandbox_app';
export type ContainerStatus = 'pending' | 'preparing' | 'running' | 'complete' | 'failed' | 'shutdown' | 'rejected' | 'orphan';
export type DeploymentStatus = 'pending' | 'queued' | 'running' | 'success' | 'failed' | 'cancelled';
export type StepStatus = 'pending' | 'running' | 'success' | 'failed' | 'skipped';
export type LogLevel = 'debug' | 'info' | 'warn' | 'error';
export type EdgeType = 'network' | 'depends_on' | 'compose_child' | 'env_ref' | 'domain' | 'volume' | 'connection';

// Traefik file reading
export interface TraefikFileResponse {
	path: string;
	content: string | null;
	exists: boolean;
	error: string | null;
}

export interface TraefikDirEntry {
	name: string;
}

export interface TraefikDynamicResponse {
	dir: string;
	files: TraefikDirEntry[];
	error: string | null;
}

// API Envelope
export interface ApiResponse<T> {
	data: T | null;
	error: ApiError | null;
}

export interface ApiError {
	code: string;
	message: string;
}

// MQTT Payload
export interface MqttPayload {
	event: string;
	timestamp: string;
	level?: LogLevel;
	message?: string;
	meta?: Record<string, unknown>;
}

// Domain Models
export interface User {
	id: string;
	email: string;
	is_superadmin?: boolean;
	staff_permissions?: string[];
	permissions?: string[];
	created_at: string;
	updated_at: string;
}

// ─── Super Admin Types ─────────────────────────────────────────────────────

export interface AdminStats {
	total_orgs: number;
	total_users: number;
	active_nodes: number;
	paid_orgs: number;
}

export interface AdminOrg {
	id: string;
	name: string;
	slug: string;
	tier: string | null;
	sub_status: string | null;
	member_count: number;
	project_count?: number;
	node_count: number;
	created_at: string;
}

// ─── Observability & Logs ──────────────────────────────────────────────────

export interface StoredLog {
	id: number;
	ts: string;
	org_id: string | null;
	project_id: string | null;
	service_id: string | null;
	deployment_id: string | null;
	source: 'app' | 'traefik' | 'postgres' | 'backend' | 'frontend' | 'collector';
	container_id: string | null;
	replica: number | null;
	stream: 'stdout' | 'stderr';
	level: 'trace' | 'debug' | 'info' | 'warn' | 'error' | 'fatal';
	trace_id: string | null;
	span_id: string | null;
	message: string;
	fields: Record<string, unknown> | null;
}

export interface LogPage {
	entries: StoredLog[];
	next_cursor: string | null;
}

export interface LogCountPoint {
	bucket_start: string;
	source: string;
	level: string;
	count: number;
}

export interface LogStatsResult {
	total: number;
	errors: number;
	points: LogCountPoint[];
}

export interface LogQueryParams {
	source?: string;
	level?: string;
	q?: string;
	from?: string;
	to?: string;
	trace_id?: string;
	org_id?: string;
	project_id?: string;
	service_id?: string;
	deployment_id?: string;
	replica?: number;
	container_id?: string;
	cursor?: string;
	limit?: number;
	/** Stats only: `hour` or `day` buckets. */
	bucket?: 'hour' | 'day';
	previous?: boolean;
}

export interface AdminUser {
	id: string;
	email: string;
	is_superadmin: boolean;
	is_suspended: boolean;
	org_count: number;
	created_at: string;
}

export interface AdminNode {
	id: string;
	org_id: string;
	org_name: string;
	name: string;
	provider: string;
	region: string;
	status: string;
	public_ip: string | null;
	created_at: string;
}

export interface Organization {
	id: string;
	name: string;
	slug: string;
	plan_id: string | null;
	created_at: string;
	/** Integration that manages this org (e.g. "nomi"); null for dashboard orgs. */
	integration?: string | null;
	labels?: Labels;
	/** Calling user's direct membership role, or null when accessed via superadmin/staff privileges. */
	my_role?: MemberRole | null;
}

export interface Plan {
	id: string;
	name: string;
	enabled: boolean;
	cpu_cores: number;
	memory_mb: number;
	max_replicas: number;
	node_count: number;
	max_members: number;
	max_projects: number;
	max_orgs: number;
	max_parallel_deployments: number;
	max_git_providers: number;
	/** Days idle before apps sleep; null = never. */
	dormant_after_days: number | null;
	price_monthly: number;
}

export interface PaymentRecord {
	id: string;
	org_id: string | null;
	plan_id: string | null;
	plan_name: string | null;
	stripe_payment_intent_id: string | null;
	amount: number;
	currency: string;
	status: string;
	description: string | null;
	created_at: string;
}

export interface OrgQuota {
	org_id: string;
	plan_id: string | null;
	max_projects: number;
	max_members: number;
	max_replicas: number;
	max_parallel_deployments: number;
	max_git_providers: number;
	max_orgs: number;
	node_count: number;
	cpu_cores: number;
	memory_mb: number;
	/** Per-org idle override: null = inherit plan, -1 = never. */
	dormant_after_days?: number | null;
	projects_used: number;
	members_used: number;
}

export interface OrgMember {
	id: string;
	org_id: string;
	user_id: string;
	email: string;
	role: MemberRole;
	permissions: string[];
	user?: User;
	created_at: string;
}

export interface ProjectAssignment {
	project_id: string;
	permissions: string[];
}

export interface Invitation {
	id: string;
	org_id: string;
	email: string;
	role: MemberRole;
	permissions: string[];
	project_assignments: ProjectAssignment[];
	token: string;
	expires_at: string;
	accepted_at: string | null;
	created_at: string;
}

export interface MemberProjectAssignment {
	project_id: string;
	project_name: string;
	project_slug: string;
	permissions: string[];
}

export interface PublicInvite {
	token: string;
	org_id: string;
	org_name: string;
	email: string;
	role: MemberRole;
	permissions: string[];
	project_assignments: ProjectAssignment[];
	expires_at: string;
	is_expired: boolean;
	is_accepted: boolean;
}

// ─── Permission definitions ───────────────────────────────────────────────────

export interface PermissionDef {
	id: string;   // suffix only: e.g. "settings:read" — prepend "shipyard:<orgId>:" when saving
	label: string;
	description: string;
}

export interface PermissionGroup {
	group: string;
	permissions: PermissionDef[];
}

/**
 * Org-level permission definitions.
 * `id` is the suffix after `shipyard:<orgId>:` — the full string is built at save time.
 * Use `buildOrgPermission(orgId, def.id)` to get the canonical string.
 */
export const PERMISSION_GROUPS: PermissionGroup[] = [
	{
		group: 'Organization',
		permissions: [
			{ id: 'settings:read',   label: 'View settings',   description: 'Read org settings and Traefik config' },
			{ id: 'settings:write',  label: 'Edit settings',   description: 'Modify org settings and domain config' },
			{ id: 'members:read',    label: 'View members',    description: 'See the member list and their roles' },
			{ id: 'members:invite',  label: 'Invite members',  description: 'Send invitations to new members' },
			{ id: 'members:manage',  label: 'Manage members',  description: 'Change roles, set permissions, and remove members' },
		],
	},
	{
		group: 'Projects',
		permissions: [
			{ id: 'projects:read',   label: 'View all projects', description: 'Access any project in the organization' },
			{ id: 'projects:write',  label: 'Manage projects',   description: 'Create and delete projects' },
		],
	},
	{
		group: 'Git Providers',
		permissions: [
			{ id: 'providers:read',  label: 'View providers',   description: 'View connected Git provider accounts and webhook config' },
			{ id: 'providers:write', label: 'Manage providers', description: 'Connect / disconnect GitHub, GitLab, Bitbucket and set webhook secrets' },
		],
	},
	{
		group: 'Deployments',
		permissions: [
			{ id: 'deployments:read',  label: 'View deployments',   description: 'View deployment history and status across all projects' },
			{ id: 'deployments:write', label: 'Manage deployments', description: 'Configure deployment parallelism and settings' },
		],
	},
	{
		group: 'Email (SMTP)',
		permissions: [
			{ id: 'smtp:read',  label: 'View SMTP config',   description: 'View outgoing email configuration' },
			{ id: 'smtp:write', label: 'Manage SMTP config', description: 'Edit and test SMTP / email settings' },
		],
	},
	{
		group: 'Audit',
		permissions: [
			{ id: 'audit:read', label: 'View audit logs', description: 'Read organization activity history' },
		],
	},
	{
		group: 'API Keys',
		permissions: [
			{ id: 'keys:read',  label: 'View API keys',   description: 'List API keys in the organization' },
			{ id: 'keys:write', label: 'Manage API keys', description: 'Create and revoke API keys' },
		],
	},
	{
		group: 'Registry',
		permissions: [
			{ id: 'registry:view',   label: 'View registry',   description: 'Browse namespaces, repositories, and artifacts' },
			{ id: 'registry:manage', label: 'Manage registry', description: 'Delete repositories and artifacts' },
		],
	},
];

/** Build a full org-level shipyard: permission string from a suffix id. */
export function buildOrgPermission(orgId: string, suffixId: string): string {
	return `shipyard:${orgId}:${suffixId}`;
}

/** Extract the suffix id from a full shipyard: org-level permission string. */
export function parseOrgPermissionSuffix(orgId: string, fullPerm: string): string | null {
	const prefix = `shipyard:${orgId}:`;
	return fullPerm.startsWith(prefix) ? fullPerm.slice(prefix.length) : null;
}

/**
 * Project permission tiers used in the UI.
 * - view   → read-only access to services and deployments
 * - deploy → can trigger deploys, restarts, rebuilds
 * - manage → full CRUD: create/edit/delete services, envs, domains, volumes, networks
 */
export const PROJECT_PERM_OPTIONS: { id: ProjectPermTier; label: string; desc: string }[] = [
	{ id: 'view',   label: 'View',   desc: 'Read-only access to services and deployments' },
	{ id: 'deploy', label: 'Deploy', desc: 'Trigger deployments and restarts' },
	{ id: 'manage', label: 'Manage', desc: 'Create, edit, and delete services' },
];

export type ProjectPermTier = 'view' | 'deploy' | 'manage';

/**
 * Expand UI shorthand tiers to the full set of `shipyard:` permission strings
 * stored in `project_members.permissions`. Each tier is additive.
 *
 * Permissions mapped to backend checks:
 *   view   → project:view, service:view (org membership suffices for reads, but stored for clarity)
 *   deploy → + service:deploy
 *   manage → + project:manage, service:write, service:delete,
 *              env:read, env:write, domain:write, volume:write, network:write
 */
export function expandProjectPermissions(
	orgId: string,
	projectId: string,
	tiers: Set<ProjectPermTier> | string[],
): string[] {
	const set = new Set(tiers);
	const base = `shipyard:${orgId}:${projectId}:`;
	const out: string[] = [];

	const hasView   = set.has('view')   || set.has('deploy') || set.has('manage');
	const hasDeploy = set.has('deploy') || set.has('manage');
	const hasManage = set.has('manage');

	if (hasView) {
		out.push(base + 'project:view', base + 'service:view');
	}
	if (hasDeploy) {
		out.push(base + 'service:deploy');
	}
	if (hasManage) {
		out.push(
			base + 'project:manage',
			base + 'service:write',
			base + 'service:delete',
			base + 'env:read',
			base + 'env:write',
			base + 'domain:write',
			base + 'volume:write',
			base + 'network:write',
		);
	}

	return [...new Set(out)].sort();
}

/**
 * Reverse-map a stored permissions array back to the highest UI tier.
 * Returns an empty Set if no recognized tier is present.
 */
export function collapseProjectPermissions(
	orgId: string,
	projectId: string,
	fullPerms: string[],
): Set<ProjectPermTier> {
	const base = `shipyard:${orgId}:${projectId}:`;
	const has = (suffix: string) => fullPerms.includes(base + suffix);
	if (has('project:manage')) return new Set<ProjectPermTier>(['manage']);
	if (has('service:deploy')) return new Set<ProjectPermTier>(['deploy']);
	if (has('project:view'))   return new Set<ProjectPermTier>(['view']);
	return new Set<ProjectPermTier>();
}

export interface Project {
	id: string;
	org_id: string;
	name: string;
	slug: string;
	directory_path: string;
	node_positions: Record<string, { x: number; y: number }> | null;
	created_at: string;
	updated_at: string;
	labels?: Labels;
	/** Set when the environment is asleep (app dormancy). */
	dormant_at?: string | null;
	state?: ProjectState;
	/** The org's idle threshold, for the "no visitors for N days" copy. */
	dormant_after_days?: number | null;
}

export type ProjectState = 'running' | 'dormant' | 'waking';

/** Key/value labels. Keys under `shipyard.io/` are set by Shipyard. */
export type Labels = Record<string, string>;

export interface Service {
	id: string;
	project_id: string;
	name: string;
	slug: string;
	type: ServiceType;
	image: string;
	git_repo_url: string | null;
	git_branch: string;
	auto_deploy: boolean;
	directory_path: string;
	ports: string[];
	status: string;
	replicas: number;
	service_parent_id: string | null;
	git_deploy_strategy: 'push' | 'tag' | 'pull_request';
	git_deploy_branch: string | null;
	git_deploy_tag_pattern: string | null;
	git_provider_id: string | null;
	icon: string | null;
	created_at: string;
	updated_at: string;
	labels?: Labels;
	deploy_strategy?: 'auto' | 'start_first' | 'stop_first';
	healthcheck_path?: string | null;
	healthcheck_port?: number | null;
	healthcheck_interval_secs?: number;
	healthcheck_timeout_secs?: number;
	healthcheck_retries?: number;
	healthcheck_start_period_secs?: number;
	stop_grace_period_secs?: number;
}

export interface ServiceEnv {
	id: string;
	service_id: string;
	key: string;
	value_encrypted: string;
	is_secret: boolean;
	created_at: string;
}

export interface ArtifactSource {
	service_id: string;
	namespace_id: string;
	repo: string;
	tag: string;
	auto_deploy_on_push: boolean;
	updated_at: string;
}

export interface Container {
	id: string;
	docker_container_id: string;
	docker_task_id: string;
	node_id: string;
	replica_index: number;
	status: ContainerStatus;
	status_message: string | null;
	image: string;
	started_at: string | null;
	finished_at: string | null;
	exit_code: number | null;
}

export interface PortBinding {
	container_port: number;
	protocol: string;
	host_ip: string;
	host_port: number;
}

export interface ContainerInspect {
	id: string;
	name: string;
	image: string;
	status: string;
	state: string;
	created: string | null;
	started_at: string | null;
	finished_at: string | null;
	exit_code: number | null;
	restart_count: number;
	platform: string | null;
	port_bindings: PortBinding[];
	env: string[];
	labels: Record<string, string>;
}

export interface Deployment {
	id: string;
	service_id: string;
	project_id?: string;
	triggered_by: string;
	source_ref: string;
	status: DeploymentStatus;
	deployed_image: string | null;
	created_at: string;
	finished_at: string | null;
}

export interface DeploymentStep {
	id: string;
	deployment_id: string;
	name: string;
	status: StepStatus;
	order_index: number;
	started_at: string | null;
	finished_at: string | null;
}

export interface DeploymentLog {
	id: string;
	deployment_id: string;
	step_id: string;
	level: LogLevel;
	message: string;
	timestamp: string;
}

export interface Domain {
	id: string;
	service_id: string;
	hostname: string;
	tls_enabled: boolean;
	traefik_router_name: string;
	cert_provider: string;
	port: number | null;
	created_at: string;
	cloudflare_zone_id: string | null;
	cloudflare_record_id: string | null;
}

export interface DnsCheckResult {
	hostname: string;
	resolves: boolean;
	addresses: string[];
}

// Sandbox Apps
export interface SandboxAppConfig {
	service_id: string;
	runtime: string | null;
	base_image: string | null;
	install_cmd: string | null;
	dev_cmd: string | null;
	port: number | null;
	manifest_source: 'undetected' | 'detected' | 'manifest' | 'pending';
	volume_name: string;
}

export type SandboxTemplate =
	| 'node' | 'python' | 'static' | 'custom'
	| 'react' | 'react-ts'
	| 'vue' | 'vue-ts'
	| 'sveltekit' | 'sveltekit-ts'
	| 'next' | 'next-ts'
	| 'nuxt'
	| 'astro' | 'astro-ts';

export interface SandboxInstance {
	service_id: string;
	status: 'stopped' | 'starting' | 'running';
	container_id: string | null;
	container_name: string | null;
	preview_url: string | null;
	last_heartbeat_at: string | null;
	started_at: string | null;
	pending: boolean;
	last_error: string | null;
}

export interface SandboxFileEntry {
	path: string;
	name: string;
	is_dir: boolean;
}

export interface Volume {
	id: string;
	service_id: string;
	name: string;
	mount_path: string;
	driver: string;
	size_mb: number;
	created_at: string;
}

export interface VolumeAdvice {
	/** False when the image can't be inspected locally yet (never deployed). */
	image_present: boolean;
	image_ref: string;
	/** Image-declared VOLUME paths with no named volume or bind mount configured. */
	unmounted_volume_paths: string[];
}

export interface Network {
	id: string;
	project_id: string;
	name: string;
	driver: string;
	subnet: string;
	created_at: string;
}

// Topology
export interface TopologyNode {
	id: string;
	type: 'service' | 'network' | 'volume' | 'domain' | 'static_site' | 'portal' | 'edge_function' | 'sandbox_app';
	data: Record<string, unknown>;
}

export interface TopologyEdge {
	id: string;
	source: string;
	target: string;
	type: EdgeType;
}

export interface Topology {
	nodes: TopologyNode[];
	edges: TopologyEdge[];
}

// Templates
export interface TemplateEnvSpec {
	key: string;
	default: string;
	required: boolean;
	secret: boolean;
}

export interface TemplateVolumeSpec {
	mount: string;
}

export interface Template {
	id: string;
	name: string;
	description: string | null;
	type: ServiceType;
	image: string | null;
	env: TemplateEnvSpec[];
	volumes: TemplateVolumeSpec[];
	ports: number[];
	icon: string | null;
	is_builtin: boolean;
	created_at: string;
}

export interface ContainerStats {
	cpu_percent: number;
	memory_usage_bytes: number;
	memory_limit_bytes: number;
	memory_percent: number;
	net_rx_bytes: number;
	net_tx_bytes: number;
	block_read_bytes: number;
	block_write_bytes: number;
	pids: number;
	timestamp: string;
}

export interface ImportComposeResponse {
	root_service_id: string;
	services_created: number;
	networks_created: number;
	service_ids: string[];
	warnings: string[];
}

// Pagination
export interface Paginated<T> {
	data: T[];
	page: number;
	per_page: number;
	total: number;
}

// Auth
export interface AuthTokens {
	access_token: string;
	refresh_token?: string;
}

export interface LoginRequest {
	email: string;
	password: string;
}

export interface RegisterRequest {
	email: string;
	password: string;
}

export interface VersionInfo {
	current: string;
	latest: string;
	update_available: boolean;
	release_url: string;
	release_notes: string | null;
}

// Audit log
export interface AuditLogEntry {
	id: string;
	user_id: string | null;
	action: string;
	resource_type: string | null;
	resource_id: string | null;
	ip_address: string | null;
	metadata: Record<string, unknown> | null;
	created_at: string;
}

// Admin deployments view
export interface AdminDeploymentRow {
	id: string;
	service_id: string;
	service_name: string;
	project_id: string;
	project_name: string;
	triggered_by: string;
	source_ref: string;
	status: DeploymentStatus;
	created_at: string;
	finished_at: string | null;
}

export interface AdminDeploymentStats {
	total: number;
	running: number;
	queued: number;
	failed: number;
	success: number;
}

export interface AdminDeploymentsResponse {
	data: AdminDeploymentRow[];
	stats: AdminDeploymentStats;
	page: number;
	per_page: number;
	total: number;
}

// API Key Management
export type ApiKeyScope = 'read' | 'deploy' | 'write' | 'admin' | 'registry:view' | 'registry:manage';

export interface ApiKeyItem {
	id: string;
	name: string;
	key_prefix: string;
	scopes: ApiKeyScope[];
	last_used_at: string | null;
	expires_at: string | null;
	created_at: string;
}

export interface CreatedApiKey {
	id: string;
	name: string;
	key: string;
	key_prefix: string;
	scopes: ApiKeyScope[];
	expires_at: string | null;
	created_at: string;
}

export interface CreateApiKeyRequest {
	name: string;
	scopes: ApiKeyScope[];
	expires_at?: string | null;
}

export interface ConnectionInfo {
	host: string;
	port: number;
	url_template: string;
	driver: string;
}

export interface SwarmNode {
	id: string;
	hostname: string;
	role: string;
	status: string;
	availability: string;
	engine_version: string | null;
	addr: string | null;
}

export interface SwarmJoinTokens {
	worker: string;
	manager: string;
	addr: string;
}

// ─── DB Client ─────────────────────────────────────────────────────────────────

export type DbEngine = 'postgres' | 'mysql' | 'mariadb' | 'redis' | 'mongodb';

export interface DbMeta {
	engine: DbEngine | null;
	host: string | null;
	port: number | null;
	username: string | null;
	/** Prefilled from the service's own env vars (e.g. POSTGRES_PASSWORD). */
	password: string | null;
	/** Prefilled from POSTGRES_DB / MYSQL_DATABASE / etc. */
	database: string | null;
	detected: boolean;
}

export interface DbQueryRequest {
	engine: DbEngine;
	host: string;
	port: number;
	database: string;
	username: string;
	password: string;
	sql: string;
}

export interface DbQueryResult {
	columns: string[];
	rows: (string | number | boolean | null)[][];
	row_count: number;
	truncated: boolean;
	execution_time_ms: number;
}

export interface DbRoleInfo {
	name: string;
	is_superuser: boolean;
	can_login: boolean;
	can_create_db: boolean;
	can_create_role: boolean;
	bypass_rls: boolean;
	conn_limit: number;
	valid_until: string | null;
	member_of: string[];
}

// Static site hosting
export interface StaticSiteConfig {
	service_id:      string;
	source:          'git' | 'upload';
	build_command:   string;
	output_dir:      string;
	node_version:    string;
	install_command: string;
	framework:       string;
	deploy_config:   Record<string, unknown> | null;
	git_deploy_strategy: 'push' | 'tag' | 'pull_request';
	git_deploy_branch:    string | null;
	git_deploy_tag_pattern: string | null;
}

export interface GitProvider {
	id: string;
	org_id: string;
	name: string;
	provider_type: 'github' | 'gitlab' | 'bitbucket' | 'gitea';
	auth_type: 'pat' | 'oauth';
	token: string;
	username: string | null;
	created_at: string;
	updated_at: string;
}

export interface CloudflareConnection {
	id: string;
	org_id: string;
	api_token: string;
	account_id: string;
	account_name: string | null;
	created_at: string;
}

export interface CloudflareZone {
	id: string;
	name: string;
}

export interface CloudflareConnectionStatus {
	id?: string;
	org_id?: string;
	api_token?: string;
	account_id?: string;
	account_name?: string | null;
	created_at?: string;
	zones: CloudflareZone[];
}

export interface SandboxPreviewDnsStatus {
	preview_base_domain: string;
	owner_org_id: string | null;
	cloudflare_zone_id: string | null;
	cloudflare_record_id: string | null;
	proxied: boolean;
}

// ─── SaaS Billing & Nodes ─────────────────────────────────────────

export type SubscriptionTier = 'free' | 'pro' | 'max';
export type NodeStatus =
	| 'provisioning'
	| 'cloud_init_running'
	| 'wireguard_joined'
	| 'active'
	| 'degraded'
	| 'failed'
	| 'stopped';

export interface OrgBilling {
	org_id: string;
	stripe_customer_id: string | null;
	stripe_sub_id: string | null;
	tier: SubscriptionTier;
	sub_status: string;          // 'active' | 'past_due' | 'canceled'
	current_period_end: string | null;
	updated_at: string;
}

export interface ComputeNode {
	id: string;
	org_id: string;
	name: string;
	provider: string;
	provider_vm_id: string | null;
	region: string;
	ip_address: string | null;
	public_ip: string | null;
	status: NodeStatus;
	last_heartbeat_at: string | null;
	cpu_cores: number;
	ram_mb: number;
	provision_error: string | null;
	provision_attempts: number;
	created_at: string;
	updated_at: string;
}

// ─── Platform Integrations ───────────────────────────────────────────────────

export interface IntegrationKey {
	id: string;
	name: string;
	prefix: string;
	scopes: string[];
	created_at: string;
	last_used_at: string | null;
	revoked_at: string | null;
}

export interface LinkedOrg {
	id: string;
	name: string;
	slug: string;
	external_id: string | null;
}

export interface Integration {
	id: string;
	name: string;
	created_at: string;
	org_count: number;
	keys: IntegrationKey[];
	orgs: LinkedOrg[];
}

export interface CreatedIntegrationKey {
	id: string;
	key: string;
	prefix: string;
	scopes: string[];
	note: string;
}

export interface AdminWebhook {
	id: string;
	url: string;
	events: string[];
	enabled: boolean;
	org: string | null;
	created_at: string;
}

export interface CreatedAdminWebhook {
	id: string;
	url: string;
	events: string[];
	org: string | null;
	secret: string;
}

export interface WebhookTestResult {
	ok: boolean;
	status_code?: number;
	message?: string;
	error?: string;
}

export interface PaginatedAdminOrgs {
	items: LinkedOrg[];
	total: number;
	page: number;
	limit: number;
	total_pages: number;
}

// ─── Ownership Transfers ───────────────────────────────────────────────────────

export interface TransferOrgSearchItem {
	id: string;
	name: string;
	slug: string;
}

export interface ProjectTransferItem {
	id: string;
	project_id: string;
	project_name: string;
	project_slug: string;
	source_org_id: string;
	source_org_name: string;
	source_org_slug: string;
	target_org_id: string;
	target_org_name: string;
	target_org_slug: string;
	status: 'in_progress' | 'completed' | 'failed';
	error_message: string | null;
	created_at: string;
	updated_at: string;
}

export interface ServiceTransferItem {
	id: string;
	service_id: string;
	service_name: string;
	service_slug: string;
	source_project_id: string;
	source_project_name: string;
	source_org_id: string;
	source_org_name: string;
	source_org_slug: string;
	target_org_id: string;
	target_org_name: string;
	target_org_slug: string;
	target_project_id: string | null;
	target_project_name: string | null;
	status: 'pending_claim' | 'in_progress' | 'completed' | 'cancelled' | 'rejected' | 'failed';
	error_message: string | null;
	created_at: string;
	updated_at: string;
}

export interface OrgTransfersResponse {
	incoming_service_transfers: ServiceTransferItem[];
	outgoing_service_transfers: ServiceTransferItem[];
	project_transfers: ProjectTransferItem[];
}

export type InstallEventType = 'fresh_install' | 'reinstall' | 'worker_install';
export type InstallEventStatus = 'started' | 'succeeded' | 'failed';

export interface InstallBreakdownBucket {
	label: string;
	count: number;
}

export interface DailyInstallBucket {
	date: string;
	fresh_installs: number;
	reinstalls: number;
	worker_installs: number;
	failed_installs: number;
}

export interface InstallAnalyticsSummary {
	fresh_installs: number;
	reinstalls: number;
	worker_installs: number;
	failed_installs: number;
	failed_shipyard_installs: number;
	failed_worker_installs: number;
	total_events: number;
	by_os: InstallBreakdownBucket[];
	by_version: InstallBreakdownBucket[];
	by_failed_step: InstallBreakdownBucket[];
	daily: DailyInstallBucket[];
}

export interface InstallEventRow {
	id: string;
	install_id: string;
	install_type: InstallEventType;
	status: InstallEventStatus;
	version: string | null;
	os_id: string | null;
	os_version: string | null;
	arch: string | null;
	step: string | null;
	exit_code: number | null;
	error_message: string | null;
	created_at: string;
}

export interface ListInstallEventsResponse {
	items: InstallEventRow[];
	total: number;
	page: number;
	limit: number;
}
