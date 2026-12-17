<script lang="ts">
	import { onDestroy, onMount } from 'svelte';
	import { api } from '$lib/api/client';
	import {
		PageHeader,
		StatCard,
		Tabs,
		Card,
		Button,
		FormField,
		TextField,
		Select,
		Checkbox,
		Badge,
		InlineAlert,
		DataTable,
		ConfirmDialog,
		Modal,
		StatusDot,
		Spinner
	} from '$lib/components/ui';
	import {
		ArrowRightLeft,
		ShieldAlert,
		Lock,
		Unlock,
		Download,
		Upload,
		KeyRound,
		RefreshCw,
		CheckCircle2,
		AlertTriangle,
		XCircle,
		Trash2,
		FileText,
		Copy,
		Check,
		Play,
		Database,
		Server,
		FolderKanban
	} from '@lucide/svelte';

	interface MigrationCounts {
		users: number;
		organizations: number;
		projects: number;
		services: number;
		dormant_projects: number;
		domains: number;
		volumes: number;
	}

	interface MigrationLogEntry {
		ts: string;
		level: string;
		message: string;
	}

	interface MigrationJobRecord {
		id: string;
		direction: string;
		transport: string;
		status: string;
		scope_project_id: string | null;
		storage_key: string | null;
		size_bytes: number;
		checksum_sha256: string | null;
		manifest: Record<string, unknown>;
		logs: MigrationLogEntry[];
		error_message: string | null;
		started_at: string;
		finished_at: string | null;
		created_at: string;
	}

	interface MigrationStatusResponse {
		maintenance_mode: boolean;
		maintenance_reason: string | null;
		secret_key_fingerprint: string;
		registry_backend: string;
		s3_configured: boolean;
		data_dir: string;
		swarm_ready: boolean;
		swarm_nodes: number;
		counts: MigrationCounts;
		migrations_dir_size_bytes: number;
		active_job: MigrationJobRecord | null;
	}

	interface ReconcileServiceReport {
		service_id: string;
		project_id: string;
		service_name: string;
		service_type: string;
		action: string;
		image: string | null;
		message: string | null;
	}

	interface ReconcileResponse {
		migration_id: string;
		dry_run: boolean;
		total: number;
		reconciled: number;
		skipped_dormant: number;
		skipped_stopped: number;
		missing_images: number;
		failed: number;
		services: ReconcileServiceReport[];
	}

	interface VerifyCheck {
		name: string;
		status: 'pass' | 'warn' | 'fail';
		detail: string;
	}

	interface VerifyResponse {
		ok: boolean;
		maintenance_mode: boolean;
		secret_key_fingerprint: string;
		counts: MigrationCounts;
		swarm_nodes: number;
		swarm_services: number;
		checks: VerifyCheck[];
	}

	interface AdminProjectOption {
		id: string;
		name: string;
		slug: string;
		org_id: string;
		org_name: string;
		org_slug: string;
	}

	interface AdminOrgOption {
		id: string;
		name: string;
		slug: string;
	}

	interface ImportProjectResponse {
		migration_id: string;
		project_id: string;
		project_name: string;
		project_slug: string;
		services_imported: number;
		envs_reencrypted: number;
		volumes_restored: number;
		domains_created: number;
		domains_skipped: string[];
		warnings: string[];
	}

	let activeTab = $state('export');
	let status = $state<MigrationStatusResponse | null>(null);
	let jobs = $state<MigrationJobRecord[]>([]);
	let projects = $state<AdminProjectOption[]>([]);
	let orgs = $state<AdminOrgOption[]>([]);
	let loading = $state(true);
	let pageError = $state('');
	let actionMessage = $state('');
	let copyNotice = $state('');

	// Maintenance dialog
	let maintenanceDialogOpen = $state(false);
	let maintenanceTargetEnabled = $state(true);
	let maintenanceError = $state('');

	// Full Export form
	let exportPassphrase = $state('');
	let exportPassphraseConfirm = $state('');
	let exportIncludeVolumes = $state(true);
	let exportIncludeDevDb = $state(true);
	let exportIncludeStatic = $state(true);
	let exportIncludeEdge = $state(true);
	let exportIncludeTraefik = $state(true);
	let exportIncludeRegistry = $state(true);
	let exportEnableMaint = $state(true);
	let exportUploadS3 = $state(false);
	let exportUseCustomS3 = $state(false);
	let exportS3Endpoint = $state('');
	let exportS3Bucket = $state('');
	let exportS3AccessKey = $state('');
	let exportS3SecretKey = $state('');
	let exportS3Region = $state('us-east-1');
	let exportSubmitting = $state(false);
	let exportError = $state('');
	let activeExportJob = $state<MigrationJobRecord | null>(null);

	// Token modal
	let tokenModalOpen = $state(false);
	let tokenJobId = $state('');
	let tokenTtlMinutes = $state('30');
	let tokenLoading = $state(false);
	let tokenError = $state('');
	let tokenCopied = $state(false);
	let generatedToken = $state<{ token: string; expires_at: string; pull_path: string } | null>(null);

	// Portable Project Export
	let projExportId = $state('');
	let projExportPassphrase = $state('');
	let projExportIncludeVolumes = $state(true);
	let projExportSubmitting = $state(false);
	let projExportError = $state('');
	let projExportResult = $state<MigrationJobRecord | null>(null);

	// Full Import form
	let importSource = $state<'http_pull' | 'local' | 's3'>('http_pull');
	let importPullUrl = $state('');
	let importPassphrase = $state('');
	let importExpectedSha = $state('');
	let importFile = $state<File | null>(null);
	let importUploadedStorageKey = $state('');
	let importUploadedId = $state('');
	let importUploadBusy = $state(false);
	let importS3Endpoint = $state('');
	let importS3Bucket = $state('');
	let importS3AccessKey = $state('');
	let importS3SecretKey = $state('');
	let importS3Region = $state('us-east-1');
	let importS3Key = $state('');
	let importUseCustomS3 = $state(false);
	let importRestoreDb = $state(true);
	let importRestoreFiles = $state(true);
	let importRestoreDevDb = $state(true);
	let importOverwritePlatformConfig = $state(false);
	let importAllowKeyMismatch = $state(false);
	let importAutoReconcile = $state(true);
	let importRebuildGit = $state(false);
	let importSourceRegistryUrl = $state('');
	let importSourceRegistryUser = $state('');
	let importSourceRegistryPass = $state('');
	let importConfirmOpen = $state(false);
	let importSubmitting = $state(false);
	let importError = $state('');
	let activeImportJob = $state<MigrationJobRecord | null>(null);

	// Reconcile state
	let reconcileRebuildGit = $state(false);
	let reconcileSourceRegistryUrl = $state('');
	let reconcileSourceRegistryUser = $state('');
	let reconcileSourceRegistryPass = $state('');
	let reconcileBusy = $state(false);
	let reconcileError = $state('');
	let reconcileReport = $state<ReconcileResponse | null>(null);

	// Portable Project Import
	let projImportFile = $state<File | null>(null);
	let projImportStorageKey = $state('');
	let projImportOrgId = $state('');
	let projImportPassphrase = $state('');
	let projImportSlug = $state('');
	let projImportName = $state('');
	let projImportIncludeVolumes = $state(true);
	let projImportReconcile = $state(false);
	let projImportBusy = $state(false);
	let projImportError = $state('');
	let projImportResult = $state<ImportProjectResponse | null>(null);

	// Verify state
	let verifyBusy = $state(false);
	let verifyError = $state('');
	let verifyReport = $state<VerifyResponse | null>(null);

	// Graceful origin decommission state
	interface DecommissionResponse {
		migration_id: string;
		maintenance_mode: boolean;
		services_stopped: number;
		tokens_revoked: number;
		bundles_removed: number;
		data_preserved: boolean;
		cli_teardown_command: string;
	}
	let decommStopWorkloads = $state(true);
	let decommRevokeTokens = $state(true);
	let decommCleanupBundles = $state(false);
	let decommConfirmOpen = $state(false);
	let decommError = $state('');
	let decommResult = $state<DecommissionResponse | null>(null);

	// Logs / Delete modals for Job History
	let logModalOpen = $state(false);
	let logModalJob = $state<MigrationJobRecord | null>(null);
	let deleteConfirmOpen = $state(false);
	let deleteTargetId = $state('');
	let deleteError = $state('');

	let pollHandle: ReturnType<typeof setInterval> | null = null;

	const mainTabs = [
		{ id: 'export', label: 'Export' },
		{ id: 'import', label: 'Import & Reconcile' },
		{ id: 'verify', label: 'Verify & Cutover' },
		{ id: 'jobs', label: 'Job History' }
	];

	function formatBytes(bytes: number): string {
		if (!bytes) return '0 B';
		const units = ['B', 'KB', 'MB', 'GB', 'TB'];
		let idx = 0;
		let val = bytes;
		while (val >= 1024 && idx < units.length - 1) {
			val /= 1024;
			idx++;
		}
		return `${val.toFixed(idx === 0 ? 0 : 1)} ${units[idx]}`;
	}

	function mapJobStatusDot(s: string): 'running' | 'pending' | 'warning' | 'failed' | 'stopped' {
		switch (s) {
			case 'completed':
				return 'running';
			case 'running':
				return 'warning';
			case 'failed':
				return 'failed';
			case 'pending':
				return 'pending';
			default:
				return 'stopped';
		}
	}

	async function copyText(text: string, label: string): Promise<boolean> {
		let copied = false;
		if (typeof navigator !== 'undefined' && navigator.clipboard && window.isSecureContext) {
			try {
				await navigator.clipboard.writeText(text);
				copied = true;
			} catch {
				copied = false;
			}
		}
		if (!copied && typeof document !== 'undefined') {
			const textarea = document.createElement('textarea');
			textarea.value = text;
			textarea.setAttribute('readonly', '');
			textarea.style.position = 'fixed';
			textarea.style.top = '0';
			textarea.style.left = '0';
			textarea.style.opacity = '0';
			textarea.style.pointerEvents = 'none';
			document.body.appendChild(textarea);
			try {
				textarea.focus();
				textarea.select();
				textarea.setSelectionRange(0, text.length);
				copied = document.execCommand('copy');
			} catch {
				copied = false;
			} finally {
				document.body.removeChild(textarea);
			}
		}
		copyNotice = copied
			? `${label} copied`
			: 'Clipboard unavailable — select the URL and press Ctrl+C / Cmd+C';
		if (copied) {
			setTimeout(() => (copyNotice = ''), 2500);
		}
		return copied;
	}

	async function copyPullTokenUrl(url: string) {
		const ok = await copyText(url, 'Pull URL');
		if (ok) {
			tokenCopied = true;
			setTimeout(() => (tokenCopied = false), 2500);
		}
	}

	function normalizePullUrlInput(raw: string): { url: string; error: string | null } {
		let cleaned = raw.trim();
		while (
			(cleaned.startsWith('"') && cleaned.endsWith('"')) ||
			(cleaned.startsWith("'") && cleaned.endsWith("'")) ||
			(cleaned.startsWith('`') && cleaned.endsWith('`'))
		) {
			cleaned = cleaned.slice(1, -1).trim();
		}
		cleaned = cleaned.replace(/\s+/g, '');

		if (!cleaned) {
			return { url: '', error: 'Enter the one-time Pull URL from the source server.' };
		}
		if (cleaned.startsWith('/') || cleaned.startsWith('ship_mig_')) {
			return {
				url: cleaned,
				error:
					'Invalid Pull URL: missing source server host. Paste the full URL starting with https:// or http:// (e.g. https://old-server.example.com/api/migration/pull/ship_mig_...).'
			};
		}
		if (!cleaned.startsWith('http://') && !cleaned.startsWith('https://')) {
			if (!cleaned.includes('://')) {
				return {
					url: cleaned,
					error: `Invalid Pull URL: missing 'https://' or 'http://' prefix. Try 'https://${cleaned}' (or 'http://${cleaned}' if not using HTTPS).`
				};
			}
			return { url: cleaned, error: "Invalid Pull URL: scheme must be 'https://' or 'http://'." };
		}
		try {
			const parsed = new URL(cleaned);
			if (!parsed.pathname.includes('/migration/pull/ship_mig_')) {
				return {
					url: cleaned,
					error:
						"Invalid Pull URL: path must point to '/api/migration/pull/ship_mig_...'. Generate a One-Time Pull URL on the source server."
				};
			}
			return { url: parsed.toString(), error: null };
		} catch {
			return {
				url: cleaned,
				error: 'Invalid Pull URL format. Paste the full URL generated on the source server.'
			};
		}
	}

	async function loadAll() {
		loading = true;
		pageError = '';
		const [stRes, jobsRes, projRes, orgRes] = await Promise.all([
			api.get<MigrationStatusResponse>('/admin/migration/status'),
			api.get<MigrationJobRecord[]>('/admin/migration/jobs'),
			api.get<{ items: AdminProjectOption[]; total: number }>('/admin/projects?page=1&limit=200'),
			api.getAdminOrgs()
		]);
		if (stRes.error) {
			pageError = stRes.error.message;
		} else {
			status = stRes.data;
		}
		if (jobsRes.data) {
			jobs = jobsRes.data;
			const latestExp =
				jobs.find((j) => j.direction === 'export' && j.status === 'running') ??
				jobs.find((j) => j.direction === 'export' && j.status === 'completed');
			if (latestExp && (!activeExportJob || activeExportJob.status !== 'running')) {
				activeExportJob = latestExp;
			}
			const runningImp = jobs.find((j) => j.direction === 'import' && j.status === 'running');
			if (runningImp) activeImportJob = runningImp;
		}
		if (projRes.data?.items) {
			projects = projRes.data.items;
			if (!projExportId && projects.length > 0) projExportId = projects[0].id;
		}
		if (orgRes.data) {
			orgs = orgRes.data.map((o) => ({ id: o.id, name: o.name, slug: o.slug }));
			if (!projImportOrgId && orgs.length > 0) projImportOrgId = orgs[0].id;
		}
		ensurePolling();
		loading = false;
	}

	function ensurePolling() {
		const needsPoll =
			activeExportJob?.status === 'running' ||
			activeImportJob?.status === 'running' ||
			jobs.some((j) => j.status === 'running');
		if (needsPoll && !pollHandle) {
			pollHandle = setInterval(pollActiveJobs, 2000);
		} else if (!needsPoll && pollHandle) {
			clearInterval(pollHandle);
			pollHandle = null;
		}
	}

	async function pollActiveJobs() {
		if (activeExportJob?.status === 'running') {
			const res = await api.get<MigrationJobRecord>(`/admin/migration/jobs/${activeExportJob.id}`);
			if (res.data) activeExportJob = res.data;
		}
		if (activeImportJob?.status === 'running') {
			const res = await api.get<MigrationJobRecord>(`/admin/migration/jobs/${activeImportJob.id}`);
			if (res.data) activeImportJob = res.data;
		}
		const [stRes, jobsRes] = await Promise.all([
			api.get<MigrationStatusResponse>('/admin/migration/status'),
			api.get<MigrationJobRecord[]>('/admin/migration/jobs')
		]);
		if (stRes.data) status = stRes.data;
		if (jobsRes.data) jobs = jobsRes.data;
		ensurePolling();
	}

	onMount(loadAll);
	onDestroy(() => {
		if (pollHandle) clearInterval(pollHandle);
	});

	function openMaintenanceConfirm(enable: boolean) {
		maintenanceTargetEnabled = enable;
		maintenanceError = '';
		maintenanceDialogOpen = true;
	}

	async function confirmToggleMaintenance() {
		maintenanceError = '';
		const res = await api.post('/admin/migration/maintenance', {
			enabled: maintenanceTargetEnabled,
			reason: maintenanceTargetEnabled ? 'Server migration in progress' : null
		});
		if (res.error) {
			maintenanceError = res.error.message;
			return false;
		}
		await loadAll();
		actionMessage = maintenanceTargetEnabled
			? 'Read-only maintenance mode enabled.'
			: 'Maintenance mode disabled; writes restored.';
		return true;
	}

	async function handleStartExport() {
		exportError = '';
		if (exportPassphrase.length < 12) {
			exportError = 'Passphrase must be at least 12 characters.';
			return;
		}
		if (exportPassphrase !== exportPassphraseConfirm) {
			exportError = 'Passphrase confirmation does not match.';
			return;
		}
		const s3Payload =
			exportUploadS3 && (!status?.s3_configured || exportUseCustomS3)
				? {
						endpoint: exportS3Endpoint.trim(),
						bucket: exportS3Bucket.trim(),
						access_key: exportS3AccessKey.trim(),
						secret_key: exportS3SecretKey.trim(),
						region: exportS3Region.trim() || 'us-east-1'
					}
				: null;

		exportSubmitting = true;
		const res = await api.post<MigrationJobRecord>('/admin/migration/export', {
			passphrase: exportPassphrase,
			include_volumes: exportIncludeVolumes,
			include_dev_db: exportIncludeDevDb,
			include_static: exportIncludeStatic,
			include_edge: exportIncludeEdge,
			include_traefik: exportIncludeTraefik,
			include_registry: exportIncludeRegistry,
			enable_maintenance: exportEnableMaint,
			upload_to_s3: exportUploadS3,
			s3: s3Payload
		});
		exportSubmitting = false;

		if (res.error || !res.data) {
			exportError = res.error?.message || 'Failed to start export';
			return;
		}
		activeExportJob = res.data;
		await loadAll();
	}

	async function handleDownloadBundle(jobId: string) {
		const err = await api.downloadFile(
			`/admin/migration/jobs/${jobId}/download`,
			`shipyard-migration-${jobId}.shpmig`
		);
		if (err) pageError = err;
	}

	function openTokenModal(jobId: string) {
		tokenJobId = jobId;
		tokenTtlMinutes = '30';
		tokenError = '';
		tokenCopied = false;
		copyNotice = '';
		generatedToken = null;
		tokenModalOpen = true;
	}

	async function handleCreateToken() {
		tokenError = '';
		tokenCopied = false;
		copyNotice = '';
		tokenLoading = true;
		const ttl = parseInt(tokenTtlMinutes, 10) || 30;
		const res = await api.post<{ token: string; expires_at: string; pull_path: string }>(
			`/admin/migration/jobs/${tokenJobId}/token`,
			{ ttl_minutes: ttl }
		);
		tokenLoading = false;
		if (res.error || !res.data) {
			tokenError = res.error?.message || 'Failed to create pull token';
			return;
		}
		generatedToken = res.data;
	}

	async function handleExportProject() {
		projExportError = '';
		if (!projExportId) {
			projExportError = 'Select a project to export.';
			return;
		}
		if (projExportPassphrase.length < 12) {
			projExportError = 'Passphrase must be at least 12 characters.';
			return;
		}
		projExportSubmitting = true;
		const res = await api.post<MigrationJobRecord>(
			`/admin/migration/projects/${projExportId}/export`,
			{
				passphrase: projExportPassphrase,
				include_volumes: projExportIncludeVolumes
			}
		);
		projExportSubmitting = false;
		if (res.error || !res.data) {
			projExportError = res.error?.message || 'Failed to export project';
			return;
		}
		projExportResult = res.data;
		await loadAll();
	}

	async function handleUploadImportFile(e: Event) {
		const target = e.currentTarget as HTMLInputElement;
		const file = target.files?.[0];
		if (!file) return;
		importFile = file;
		importError = '';
		importUploadBusy = true;
		const form = new FormData();
		form.append('file', file);
		const res = await api.postForm<{ migration_id: string; storage_key: string }>(
			'/admin/migration/upload',
			form
		);
		importUploadBusy = false;
		if (res.error || !res.data) {
			importError = res.error?.message || 'Upload failed';
			return;
		}
		importUploadedId = res.data.migration_id;
		importUploadedStorageKey = res.data.storage_key;
	}

	function validateAndPromptImport() {
		importError = '';
		if (importPassphrase.length < 12) {
			importError = 'Passphrase must be at least 12 characters.';
			return;
		}
		if (importSource === 'http_pull') {
			const normalized = normalizePullUrlInput(importPullUrl);
			importPullUrl = normalized.url;
			if (normalized.error) {
				importError = normalized.error;
				return;
			}
		}
		if (importSource === 'local' && !importUploadedStorageKey) {
			importError = 'Upload a .shpmig bundle file first.';
			return;
		}
		if (importSource === 's3' && !importS3Key.trim()) {
			importError = 'Enter the S3 object key to restore from.';
			return;
		}
		importConfirmOpen = true;
	}

	async function confirmStartImport() {
		importError = '';
		importSubmitting = true;
		const s3Payload =
			importSource === 's3' && (!status?.s3_configured || importUseCustomS3)
				? {
						endpoint: importS3Endpoint.trim(),
						bucket: importS3Bucket.trim(),
						access_key: importS3AccessKey.trim(),
						secret_key: importS3SecretKey.trim(),
						region: importS3Region.trim() || 'us-east-1'
					}
				: null;

		const res = await api.post<MigrationJobRecord>('/admin/migration/import', {
			source: importSource,
			passphrase: importPassphrase,
			pull_url: importSource === 'http_pull' ? importPullUrl.trim() : null,
			storage_key: importSource === 'local' ? importUploadedStorageKey : null,
			migration_id: importSource === 'local' && importUploadedId ? importUploadedId : null,
			s3_key: importSource === 's3' ? importS3Key.trim() : null,
			s3: s3Payload,
			expected_sha256: importExpectedSha.trim() || null,
			restore_db: importRestoreDb,
			restore_files: importRestoreFiles,
			restore_dev_db: importRestoreDevDb,
			overwrite_platform_config: importOverwritePlatformConfig,
			allow_secret_key_mismatch: importAllowKeyMismatch,
			auto_reconcile: importAutoReconcile,
			rebuild_missing_git_images: importRebuildGit,
			source_registry_url: importSourceRegistryUrl.trim() || null,
			source_registry_username: importSourceRegistryUser.trim() || null,
			source_registry_password: importSourceRegistryPass || null
		});
		importSubmitting = false;

		if (res.error || !res.data) {
			importError = res.error?.message || 'Import failed to start';
			return false;
		}
		activeImportJob = res.data;
		await loadAll();
		return true;
	}

	async function runReconcile(dryRun: boolean) {
		reconcileError = '';
		reconcileBusy = true;
		const res = await api.post<ReconcileResponse>('/admin/migration/reconcile', {
			dry_run: dryRun,
			rebuild_missing_git_images: reconcileRebuildGit,
			source_registry_url: reconcileSourceRegistryUrl.trim() || null,
			source_registry_username: reconcileSourceRegistryUser.trim() || null,
			source_registry_password: reconcileSourceRegistryPass || null
		});
		reconcileBusy = false;
		if (res.error || !res.data) {
			reconcileError = res.error?.message || 'Reconcile failed';
			return;
		}
		reconcileReport = res.data;
		await loadAll();
	}

	async function handleUploadProjectFile(e: Event) {
		const target = e.currentTarget as HTMLInputElement;
		const file = target.files?.[0];
		if (!file) return;
		projImportFile = file;
		projImportError = '';
		projImportBusy = true;
		const form = new FormData();
		form.append('file', file);
		const res = await api.postForm<{ storage_key: string }>('/admin/migration/upload', form);
		projImportBusy = false;
		if (res.error || !res.data) {
			projImportError = res.error?.message || 'Upload failed';
			return;
		}
		projImportStorageKey = res.data.storage_key;
	}

	async function handleImportProject() {
		projImportError = '';
		if (!projImportStorageKey) {
			projImportError = 'Upload a project .shpmig file first.';
			return;
		}
		if (!projImportOrgId) {
			projImportError = 'Select a target organization.';
			return;
		}
		if (projImportPassphrase.length < 12) {
			projImportError = 'Passphrase must be at least 12 characters.';
			return;
		}
		projImportBusy = true;
		const res = await api.post<ImportProjectResponse>('/admin/migration/projects/import', {
			storage_key: projImportStorageKey,
			passphrase: projImportPassphrase,
			target_org_id: projImportOrgId,
			new_project_slug: projImportSlug.trim() || null,
			new_project_name: projImportName.trim() || null,
			include_volumes: projImportIncludeVolumes,
			reconcile: projImportReconcile
		});
		projImportBusy = false;
		if (res.error || !res.data) {
			projImportError = res.error?.message || 'Project import failed';
			return;
		}
		projImportResult = res.data;
		await loadAll();
	}

	async function handleVerify() {
		verifyError = '';
		verifyBusy = true;
		const res = await api.post<VerifyResponse>('/admin/migration/verify', {});
		verifyBusy = false;
		if (res.error || !res.data) {
			verifyError = res.error?.message || 'Verification failed';
			return;
		}
		verifyReport = res.data;
	}

	async function confirmDecommission() {
		decommError = '';
		const res = await api.post<DecommissionResponse>('/admin/migration/decommission', {
			confirm_phrase: 'DECOMMISSION',
			stop_workloads: decommStopWorkloads,
			revoke_pull_tokens: decommRevokeTokens,
			cleanup_migration_bundles: decommCleanupBundles
		});
		if (res.error || !res.data) {
			decommError = res.error?.message || 'Graceful decommission failed';
			return false;
		}
		decommResult = res.data;
		await loadAll();
		return true;
	}

	function openLogsModal(job: MigrationJobRecord) {
		logModalJob = job;
		logModalOpen = true;
	}

	function openDeleteJob(id: string) {
		deleteTargetId = id;
		deleteError = '';
		deleteConfirmOpen = true;
	}

	async function confirmDeleteJob() {
		deleteError = '';
		const res = await api.delete(`/admin/migration/jobs/${deleteTargetId}`);
		if (res.error) {
			deleteError = res.error.message;
			return false;
		}
		await loadAll();
		return true;
	}

	const projectOptions = $derived(
		projects.length > 0
			? projects.map((p) => ({ value: p.id, label: `${p.name} (${p.org_slug}/${p.slug})` }))
			: [{ value: '', label: 'No projects available', disabled: true }]
	);

	const orgOptions = $derived(
		orgs.length > 0
			? orgs.map((o) => ({ value: o.id, label: `${o.name} (${o.slug})` }))
			: [{ value: '', label: 'No organizations found', disabled: true }]
	);
</script>

<PageHeader
	eyebrow="Infrastructure"
	title="Server Migration"
	subtitle="Export, transfer, restore, and reconcile the entire Shipyard platform or portable individual projects."
>
	{#snippet actions()}
		<div style="display:flex;align-items:center;gap:8px;">
			{#if copyNotice}
				<Badge tone="green">{copyNotice}</Badge>
			{/if}
			<Button variant="secondary" size="sm" onclick={loadAll} disabled={loading}>
				<RefreshCw size={14} /> Refresh
			</Button>
			{#if status}
				<Button
					variant={status.maintenance_mode ? 'primary' : 'danger-outline'}
					size="sm"
					onclick={() => openMaintenanceConfirm(!status?.maintenance_mode)}
				>
					{#if status.maintenance_mode}
						<Unlock size={14} /> Disable Maintenance
					{:else}
						<Lock size={14} /> Enable Maintenance
					{/if}
				</Button>
			{/if}
		</div>
	{/snippet}
</PageHeader>

{#if pageError}
	<div style="margin-bottom:16px;"><InlineAlert tone="error">{pageError}</InlineAlert></div>
{/if}
{#if actionMessage}
	<div style="margin-bottom:16px;"><InlineAlert tone="success">{actionMessage}</InlineAlert></div>
{/if}

{#if status?.maintenance_mode}
	<div style="margin-bottom:16px;">
		<Card tone="danger" padding="14px 16px">
			<div style="display:flex;align-items:center;justify-content:space-between;gap:12px;flex-wrap:wrap;">
				<div style="display:flex;align-items:center;gap:10px;">
					<ShieldAlert size={18} style="color:var(--accent-yellow-text);" />
					<div>
						<div style="font-size:13px;font-weight:600;color:var(--text-primary);">
							Read-Only Maintenance Mode Active
						</div>
						<div style="font-size:12px;color:var(--text-muted);">
							Mutating API requests, deploys, webhooks, and dormancy transitions are paused (HTTP 503).
							{#if status.maintenance_reason}Reason: {status.maintenance_reason}{/if}
						</div>
					</div>
				</div>
				<Button size="sm" onclick={() => openMaintenanceConfirm(false)}>Disable Maintenance Mode</Button>
			</div>
		</Card>
	</div>
{/if}

{#if loading && !status}
	<Card padding="32px">
		<div style="display:flex;align-items:center;gap:10px;justify-content:center;color:var(--text-muted);">
			<Spinner size={18} /> Loading migration status…
		</div>
	</Card>
{:else if status}
	<div class="mig-stats">
		<StatCard
			tone={status.maintenance_mode ? 'yellow' : 'green'}
			value={status.maintenance_mode ? 'Locked' : 'Normal'}
			label="Maintenance Mode"
		>
			{#snippet icon()}<ShieldAlert size={18} />{/snippet}
		</StatCard>
		<StatCard
			tone="blue"
			value={`${status.counts.projects} / ${status.counts.services}`}
			label={`Projects / Services (${status.counts.dormant_projects} dormant)`}
		>
			{#snippet icon()}<Database size={18} />{/snippet}
		</StatCard>
		<StatCard
			tone={status.s3_configured ? 'green' : 'yellow'}
			value={status.registry_backend.toUpperCase()}
			label={`Registry (${status.swarm_nodes} Swarm node${status.swarm_nodes === 1 ? '' : 's'})`}
		>
			{#snippet icon()}<Server size={18} />{/snippet}
		</StatCard>
		<StatCard
			tone="blue"
			value={status.secret_key_fingerprint}
			label="SECRET_KEY Fingerprint"
		>
			{#snippet icon()}<KeyRound size={18} />{/snippet}
		</StatCard>
	</div>

	<div style="display:flex;justify-content:flex-end;margin-top:6px;margin-bottom:14px;">
		<Button
			variant="ghost"
			size="sm"
			onclick={() => copyText(status?.secret_key_fingerprint || '', 'SECRET_KEY fingerprint')}
		>
			<Copy size={13} /> Copy Fingerprint
		</Button>
	</div>

	<Tabs tabs={mainTabs} bind:value={activeTab} ariaLabel="Server Migration Sections" />

	<div style="margin-top:16px;display:flex;flex-direction:column;gap:16px;">
		<!-- TAB 1: EXPORT -->
		{#if activeTab === 'export'}
			<div class="mig-grid">
				<Card padding="20px">
					<div class="mig-card-hdr">
						<div>
							<h3 class="mig-card-title">Full Server Export</h3>
							<p class="mig-card-sub">
								Packages PostgreSQL, persistent volumes, static sites, edge functions, and Traefik dynamic configs into a passphrase-encrypted <code>.shpmig</code> bundle.
							</p>
						</div>
					</div>

					{#if !status.s3_configured}
						<div style="margin-bottom:14px;">
							<InlineAlert tone="warning">
								Registry is currently <strong>local</strong>. Configure S3/R2 or check "Include local registry" below if git-built images must travel inside the archive.
							</InlineAlert>
						</div>
					{/if}

					{#if exportError}
						<div style="margin-bottom:14px;"><InlineAlert tone="error">{exportError}</InlineAlert></div>
					{/if}

					<div class="mig-form-col">
						<div class="mig-two-col">
							<FormField label="Bundle Passphrase (min 12 chars)" for="exp-pass">
								<TextField id="exp-pass" type="password" bind:value={exportPassphrase} placeholder="Strong encryption passphrase" />
							</FormField>
							<FormField label="Confirm Passphrase" for="exp-pass-conf">
								<TextField id="exp-pass-conf" type="password" bind:value={exportPassphraseConfirm} placeholder="Repeat passphrase" />
							</FormField>
						</div>

						<div class="mig-toggles">
							<Checkbox bind:checked={exportIncludeVolumes} label="Include persistent volumes & managed git sources" />
							<Checkbox bind:checked={exportIncludeDevDb} label="Include tenant dev databases (pg_dumpall)" />
							<Checkbox bind:checked={exportIncludeStatic} label={`Include static sites (${status.data_dir}/static)`} />
							<Checkbox bind:checked={exportIncludeEdge} label={`Include edge function artifacts (${status.data_dir}/edge)`} />
							<Checkbox bind:checked={exportIncludeTraefik} label="Include Traefik dynamic route files (target server keeps its own shipyard.yml by default on import)" />
							<Checkbox bind:checked={exportIncludeRegistry} label="Include latest service images & registry artifacts (recommended when migrating to a new server/registry)" />
							<Checkbox bind:checked={exportEnableMaint} label="Enable read-only maintenance mode before dump (recommended)" />
							<Checkbox bind:checked={exportUploadS3} label="Also upload bundle to S3 / Cloudflare R2" />
						</div>

						{#if exportUploadS3 && !status.s3_configured}
							<div class="mig-s3-box">
								<div class="mig-two-col">
									<FormField label="S3 Endpoint URL" for="exp-s3-ep">
										<TextField id="exp-s3-ep" bind:value={exportS3Endpoint} placeholder="https://<account>.r2.cloudflarestorage.com" />
									</FormField>
									<FormField label="Bucket" for="exp-s3-bkt">
										<TextField id="exp-s3-bkt" bind:value={exportS3Bucket} placeholder="shipyard-migrations" />
									</FormField>
									<FormField label="Access Key" for="exp-s3-ak">
										<TextField id="exp-s3-ak" bind:value={exportS3AccessKey} />
									</FormField>
									<FormField label="Secret Key" for="exp-s3-sk">
										<TextField id="exp-s3-sk" type="password" bind:value={exportS3SecretKey} />
									</FormField>
									<FormField label="Region" for="exp-s3-reg">
										<TextField id="exp-s3-reg" bind:value={exportS3Region} placeholder="auto" />
									</FormField>
								</div>
							</div>
						{/if}

						<div style="display:flex;justify-content:flex-end;gap:8px;">
							<Button onclick={handleStartExport} disabled={exportSubmitting || activeExportJob?.status === 'running'}>
								{#if exportSubmitting || activeExportJob?.status === 'running'}
									<Spinner size={14} tone="current" /> Exporting…
								{:else}
									<Download size={14} /> Start Full Export
								{/if}
							</Button>
						</div>
					</div>

					{#if activeExportJob}
						<div class="mig-job-box">
							<div style="display:flex;justify-content:space-between;align-items:center;gap:8px;flex-wrap:wrap;">
								<div style="display:flex;align-items:center;gap:8px;">
									<StatusDot status={mapJobStatusDot(activeExportJob.status)} />
									<span style="font-size:13px;font-weight:600;">Job {activeExportJob.id.slice(0, 8)}</span>
									<Badge tone={activeExportJob.status === 'completed' ? 'green' : activeExportJob.status === 'failed' ? 'red' : 'yellow'}>
										{activeExportJob.status}
									</Badge>
									{#if activeExportJob.size_bytes > 0}
										<span style="font-size:12px;color:var(--text-muted);">{formatBytes(activeExportJob.size_bytes)}</span>
									{/if}
								</div>
								{#if activeExportJob.status === 'completed'}
									<div style="display:flex;gap:8px;">
										<Button variant="secondary" size="sm" onclick={() => handleDownloadBundle(activeExportJob!.id)}>
											<Download size={13} /> Download .shpmig
										</Button>
										<Button size="sm" onclick={() => openTokenModal(activeExportJob!.id)}>
											<KeyRound size={13} /> Generate One-Time Pull URL
										</Button>
									</div>
								{/if}
							</div>
							{#if activeExportJob.error_message}
								<div style="margin-top:8px;"><InlineAlert tone="error">{activeExportJob.error_message}</InlineAlert></div>
							{/if}
							{#if activeExportJob.logs?.length}
								<pre class="mig-logs">{activeExportJob.logs.map((l) => `[${l.level}] ${l.message}`).join('\n')}</pre>
							{/if}
						</div>
					{/if}
				</Card>

				<Card padding="20px">
					<div class="mig-card-hdr">
						<div>
							<h3 class="mig-card-title">Portable Single-Project Export</h3>
							<p class="mig-card-sub">
								Move one project safely between independent Shipyard servers (even with different <code>SECRET_KEY</code> values). Encrypted env vars are unlocked into the passphrase-protected archive and re-encrypted on import.
							</p>
						</div>
					</div>

					{#if projExportError}
						<div style="margin-bottom:12px;"><InlineAlert tone="error">{projExportError}</InlineAlert></div>
					{/if}

					<div class="mig-form-col">
						<div class="mig-two-col">
							<FormField label="Select Project" for="proj-exp-id">
								<Select id="proj-exp-id" bind:value={projExportId} options={projectOptions} />
							</FormField>
							<FormField label="Bundle Passphrase (min 12 chars)" for="proj-exp-pass">
								<TextField id="proj-exp-pass" type="password" bind:value={projExportPassphrase} placeholder="Passphrase for target import" />
							</FormField>
						</div>
						<Checkbox bind:checked={projExportIncludeVolumes} label="Include project volume data & static files" />
						<div style="display:flex;justify-content:space-between;align-items:center;gap:8px;flex-wrap:wrap;">
							{#if projExportResult}
								<Button variant="secondary" size="sm" onclick={() => handleDownloadBundle(projExportResult!.id)}>
									<Download size={14} /> Download Project Bundle ({formatBytes(projExportResult.size_bytes)})
								</Button>
							{:else}
								<span></span>
							{/if}
							<Button onclick={handleExportProject} disabled={projExportSubmitting || !projExportId}>
								{#if projExportSubmitting}<Spinner size={14} tone="current" /> Exporting…{:else}<FolderKanban size={14} /> Export Project{/if}
							</Button>
						</div>
					</div>
				</Card>
			</div>

		<!-- TAB 2: IMPORT & RECONCILE -->
		{:else if activeTab === 'import'}
			<div class="mig-grid">
				<Card padding="20px">
					<div class="mig-card-hdr">
						<div>
							<h3 class="mig-card-title">Full Server Import / Restore</h3>
							<p class="mig-card-sub">
								Pull directly from the source server using a one-time token URL, upload a <code>.shpmig</code> file, or fetch from S3.
							</p>
						</div>
					</div>

					{#if importError}
						<div style="margin-bottom:12px;"><InlineAlert tone="error">{importError}</InlineAlert></div>
					{/if}

					<div class="mig-form-col">
						<div class="mig-two-col">
							<FormField label="Transport Source" for="imp-src">
								<Select
									id="imp-src"
									bind:value={importSource}
									options={[
										{ value: 'http_pull', label: 'One-Time Pull URL (from source server)' },
										{ value: 'local', label: 'Upload Encrypted .shpmig File' },
										{ value: 's3', label: 'S3 / Cloudflare R2 Object' }
									]}
								/>
							</FormField>
							<FormField label="Decryption Passphrase" for="imp-pass">
								<TextField id="imp-pass" type="password" bind:value={importPassphrase} placeholder="Source bundle passphrase" />
							</FormField>
						</div>

						{#if importSource === 'http_pull'}
							<FormField label="One-Time Pull URL" for="imp-pull-url">
								<TextField id="imp-pull-url" bind:value={importPullUrl} placeholder="https://old-shipyard.example.com/api/migration/pull/ship_mig_..." />
							</FormField>
						{:else if importSource === 'local'}
							<FormField label="Upload .shpmig Bundle" for="imp-file">
								<input id="imp-file" type="file" accept=".shpmig" onchange={handleUploadImportFile} class="mig-file-input" />
								{#if importUploadBusy}
									<div style="font-size:12px;color:var(--text-muted);display:flex;align-items:center;gap:6px;"><Spinner size={12} /> Uploading…</div>
								{:else if importUploadedStorageKey}
									<div style="font-size:12px;color:var(--accent-green-text);">Uploaded cleanly ({importUploadedStorageKey})</div>
								{/if}
							</FormField>
						{:else}
							<div class="mig-two-col">
								<FormField label="S3 Object Key" for="imp-s3-key">
									<TextField id="imp-s3-key" bind:value={importS3Key} placeholder="migrations/<job-id>.shpmig" />
								</FormField>
								<FormField label="Expected SHA-256 (optional)" for="imp-sha">
									<TextField id="imp-sha" bind:value={importExpectedSha} placeholder="Optional integrity check" />
								</FormField>
							</div>
							{#if !status.s3_configured || importUseCustomS3}
								<div class="mig-s3-box">
									<div class="mig-two-col">
										<FormField label="S3 Endpoint" for="imp-s3-ep"><TextField id="imp-s3-ep" bind:value={importS3Endpoint} /></FormField>
										<FormField label="Bucket" for="imp-s3-bkt"><TextField id="imp-s3-bkt" bind:value={importS3Bucket} /></FormField>
										<FormField label="Access Key" for="imp-s3-ak"><TextField id="imp-s3-ak" bind:value={importS3AccessKey} /></FormField>
										<FormField label="Secret Key" for="imp-s3-sk"><TextField id="imp-s3-sk" type="password" bind:value={importS3SecretKey} /></FormField>
										<FormField label="Region" for="imp-s3-reg"><TextField id="imp-s3-reg" bind:value={importS3Region} /></FormField>
									</div>
								</div>
							{:else}
								<Checkbox bind:checked={importUseCustomS3} label="Override server S3 credentials" />
							{/if}
						{/if}

						<div class="mig-toggles">
							<Checkbox bind:checked={importRestoreDb} label="Restore PostgreSQL database (replaces existing data)" />
							<Checkbox bind:checked={importRestoreFiles} label="Restore persistent volumes, static sites, edge & app Traefik route files" />
							<Checkbox bind:checked={importRestoreDevDb} label="Restore tenant dev databases (if present in bundle)" />
							<Checkbox bind:checked={importAutoReconcile} label="Automatically reconcile Docker Swarm services after restore" />
							<Checkbox bind:checked={importRebuildGit} label="Rebuild missing Git images when absent from registry" />
							<Checkbox bind:checked={importOverwritePlatformConfig} label="Overwrite this server's platform routing (shipyard.yml & main domain) with source server config (leave unchecked to keep this server's domain & registry)" />
							<Checkbox bind:checked={importAllowKeyMismatch} label="Allow SECRET_KEY mismatch (emergency only; encrypted envs won't decrypt)" />
						</div>

						{#if importAutoReconcile}
							<div class="mig-s3-box">
								<div style="font-size:12px;color:var(--text-muted);margin-bottom:8px;">
									Optional Source Registry Mirror: if migrated images are missing from this server's registry, pull their latest images from the old server's registry and mirror them here automatically.
								</div>
								<div class="mig-two-col">
									<FormField label="Old Server Registry URL (optional)" for="imp-src-reg">
										<TextField id="imp-src-reg" bind:value={importSourceRegistryUrl} placeholder="https://registry.old-server.com" />
									</FormField>
									<FormField label="Registry Username (optional)" for="imp-src-user">
										<TextField id="imp-src-user" bind:value={importSourceRegistryUser} placeholder="Optional" />
									</FormField>
									<FormField label="Registry Password / Token (optional)" for="imp-src-pass">
										<TextField id="imp-src-pass" type="password" bind:value={importSourceRegistryPass} placeholder="Optional" />
									</FormField>
								</div>
							</div>
						{/if}

						<div style="display:flex;justify-content:flex-end;">
							<Button variant="danger" onclick={validateAndPromptImport} disabled={importSubmitting || activeImportJob?.status === 'running'}>
								<Upload size={14} /> Import & Restore Server
							</Button>
						</div>
					</div>

					{#if activeImportJob}
						<div class="mig-job-box">
							<div style="display:flex;align-items:center;gap:8px;">
								<StatusDot status={mapJobStatusDot(activeImportJob.status)} />
								<span style="font-size:13px;font-weight:600;">Import Job {activeImportJob.id.slice(0, 8)}</span>
								<Badge tone={activeImportJob.status === 'completed' ? 'green' : activeImportJob.status === 'failed' ? 'red' : 'yellow'}>
									{activeImportJob.status}
								</Badge>
							</div>
							{#if activeImportJob.error_message}
								<div style="margin-top:8px;"><InlineAlert tone="error">{activeImportJob.error_message}</InlineAlert></div>
							{/if}
							{#if activeImportJob.logs?.length}
								<pre class="mig-logs">{activeImportJob.logs.map((l) => `[${l.level}] ${l.message}`).join('\n')}</pre>
							{/if}
						</div>
					{/if}
				</Card>

				<Card padding="20px">
					<div class="mig-card-hdr">
						<div>
							<h3 class="mig-card-title">Docker Swarm Cluster Reconcile</h3>
							<p class="mig-card-sub">
								Recreates overlay networks, volume bindings, Traefik dynamic routes, static nginx configs, and Swarm services on this cluster while preserving dormant apps as stopped.
							</p>
						</div>
					</div>
					{#if reconcileError}
						<div style="margin-bottom:12px;"><InlineAlert tone="error">{reconcileError}</InlineAlert></div>
					{/if}
					<div class="mig-s3-box" style="margin-bottom:12px;">
						<div style="font-size:12px;color:var(--text-muted);margin-bottom:8px;">
							Optional: if migrated apps are missing from this server's registry, pull their latest images from the old server's registry and mirror them into this server's registry automatically.
						</div>
						<div class="mig-two-col">
							<FormField label="Old Server Registry URL (optional)" for="rec-src-reg">
								<TextField id="rec-src-reg" bind:value={reconcileSourceRegistryUrl} placeholder="https://registry.old-server.com" />
							</FormField>
							<FormField label="Registry Username (optional)" for="rec-src-user">
								<TextField id="rec-src-user" bind:value={reconcileSourceRegistryUser} placeholder="Optional" />
							</FormField>
							<FormField label="Registry Password / Token (optional)" for="rec-src-pass">
								<TextField id="rec-src-pass" type="password" bind:value={reconcileSourceRegistryPass} placeholder="Optional" />
							</FormField>
						</div>
					</div>
					<div style="display:flex;justify-content:space-between;align-items:center;gap:12px;flex-wrap:wrap;margin-bottom:14px;">
						<Checkbox bind:checked={reconcileRebuildGit} label="Rebuild missing git images if absent from registry" />
						<div style="display:flex;gap:8px;">
							<Button variant="secondary" onclick={() => runReconcile(true)} disabled={reconcileBusy}>
								Dry Run Preview
							</Button>
							<Button onclick={() => runReconcile(false)} disabled={reconcileBusy}>
								{#if reconcileBusy}<Spinner size={14} tone="current" /> Reconciling…{:else}<Play size={14} /> Reconcile Cluster{/if}
							</Button>
						</div>
					</div>

					{#if reconcileReport}
						<div style="display:flex;gap:8px;flex-wrap:wrap;margin-bottom:12px;">
							<Badge tone="neutral">Total: {reconcileReport.total}</Badge>
							<Badge tone="green">{reconcileReport.dry_run ? 'Would Reconcile' : 'Reconciled'}: {reconcileReport.reconciled}</Badge>
							<Badge tone="blue">Dormant (Preserved): {reconcileReport.skipped_dormant}</Badge>
							<Badge tone="neutral">Stopped/Children: {reconcileReport.skipped_stopped}</Badge>
							{#if reconcileReport.missing_images > 0}
								<Badge tone="yellow">Missing Images: {reconcileReport.missing_images}</Badge>
							{/if}
							{#if reconcileReport.failed > 0}
								<Badge tone="red">Failed: {reconcileReport.failed}</Badge>
							{/if}
						</div>
						<DataTable
							items={reconcileReport.services}
							rowKey={(r) => r.service_id}
							searchable={false}
							columns={[
								{ key: 'name', label: 'Service' },
								{ key: 'type', label: 'Type' },
								{ key: 'action', label: 'Result' },
								{ key: 'msg', label: 'Detail' }
							]}
							emptyMessage="No services in database."
						>
							{#snippet row(r)}
								<tr>
									<td style="font-weight:500;">{r.service_name}</td>
									<td><code>{r.service_type}</code></td>
									<td>
										<Badge tone={r.action === 'failed' ? 'red' : r.action === 'missing_image' ? 'yellow' : r.action.startsWith('skipped') ? 'blue' : 'green'}>
											{r.action}
										</Badge>
									</td>
									<td style="font-size:12px;color:var(--text-muted);">{r.message || r.image || 'OK'}</td>
								</tr>
							{/snippet}
						</DataTable>
					{/if}
				</Card>

				<Card padding="20px">
					<div class="mig-card-hdr">
						<div>
							<h3 class="mig-card-title">Portable Single-Project Import</h3>
							<p class="mig-card-sub">
								Imports an exported project bundle into a target organization and re-encrypts all environment variables using this server's own <code>SECRET_KEY</code>.
							</p>
						</div>
					</div>
					{#if projImportError}
						<div style="margin-bottom:12px;"><InlineAlert tone="error">{projImportError}</InlineAlert></div>
					{/if}
					{#if projImportResult}
						<div style="margin-bottom:12px;">
							<InlineAlert tone="success">
								Imported project <strong>{projImportResult.project_name}</strong> (<code>{projImportResult.project_slug}</code>):
								{projImportResult.services_imported} services, {projImportResult.envs_reencrypted} re-encrypted env vars,
								{projImportResult.volumes_restored} volumes restored, {projImportResult.domains_created} domains.
								{#if projImportResult.domains_skipped.length > 0}
									Skipped colliding domains: {projImportResult.domains_skipped.join(', ')}.
								{/if}
							</InlineAlert>
						</div>
					{/if}
					<div class="mig-form-col">
						<div class="mig-two-col">
							<FormField label="Project .shpmig Bundle" for="pimp-file">
								<input id="pimp-file" type="file" accept=".shpmig" onchange={handleUploadProjectFile} class="mig-file-input" />
								{#if projImportStorageKey}
									<div style="font-size:12px;color:var(--accent-green-text);">Staged: {projImportStorageKey}</div>
								{/if}
							</FormField>
							<FormField label="Target Organization" for="pimp-org">
								<Select id="pimp-org" bind:value={projImportOrgId} options={orgOptions} />
							</FormField>
							<FormField label="Bundle Passphrase" for="pimp-pass">
								<TextField id="pimp-pass" type="password" bind:value={projImportPassphrase} />
							</FormField>
							<FormField label="Override Project Slug (optional)" for="pimp-slug">
								<TextField id="pimp-slug" bind:value={projImportSlug} placeholder="Leave blank to keep original" />
							</FormField>
						</div>
						<div class="mig-toggles">
							<Checkbox bind:checked={projImportIncludeVolumes} label="Restore volume files" />
							<Checkbox bind:checked={projImportReconcile} label="Reconcile Swarm services immediately after import" />
						</div>
						<div style="display:flex;justify-content:flex-end;">
							<Button onclick={handleImportProject} disabled={projImportBusy || !projImportStorageKey}>
								{#if projImportBusy}<Spinner size={14} tone="current" /> Importing…{:else}<Upload size={14} /> Import Portable Project{/if}
							</Button>
						</div>
					</div>
				</Card>
			</div>

		<!-- TAB 3: VERIFY & CUTOVER -->
		{:else if activeTab === 'verify'}
			<div class="mig-grid">
				<Card padding="20px">
					<div style="display:flex;justify-content:space-between;align-items:center;gap:12px;margin-bottom:14px;flex-wrap:wrap;">
						<div>
							<h3 class="mig-card-title">Post-Migration Verification</h3>
							<p class="mig-card-sub">Checks PostgreSQL, Docker Swarm nodes, service replica health, dormant routes, and storage readiness.</p>
						</div>
						<Button onclick={handleVerify} disabled={verifyBusy}>
							{#if verifyBusy}<Spinner size={14} tone="current" /> Checking…{:else}<CheckCircle2 size={14} /> Run Verification Checks{/if}
						</Button>
					</div>

					{#if verifyError}
						<InlineAlert tone="error">{verifyError}</InlineAlert>
					{/if}

					{#if verifyReport}
						<div style="display:flex;flex-direction:column;gap:8px;">
							{#each verifyReport.checks as chk}
								<div class="mig-check-row">
									<div style="display:flex;align-items:center;gap:10px;">
										{#if chk.status === 'pass'}
											<CheckCircle2 size={16} style="color:var(--accent-green-text);" />
										{:else if chk.status === 'warn'}
											<AlertTriangle size={16} style="color:var(--accent-yellow-text);" />
										{:else}
											<XCircle size={16} style="color:var(--accent-red-text);" />
										{/if}
										<div>
											<div style="font-size:13px;font-weight:600;">{chk.name}</div>
											<div style="font-size:12px;color:var(--text-muted);">{chk.detail}</div>
										</div>
									</div>
									<Badge tone={chk.status === 'pass' ? 'green' : chk.status === 'warn' ? 'yellow' : 'red'}>
										{chk.status.toUpperCase()}
									</Badge>
								</div>
							{/each}
						</div>
					{/if}
				</Card>

				<Card padding="20px">
					<h3 class="mig-card-title">Cutover & Rollback Checklist</h3>
					<ol class="mig-checklist">
						<li><strong>Ensure S3 / R2 registry & matching <code>SECRET_KEY</code></strong> on the new host so encrypted secrets and built images carry cleanly.</li>
						<li><strong>Run verification above</strong> and confirm every active service has running replicas and all dormant projects stay stopped.</li>
						<li><strong>Re-join any external worker nodes</strong> using <code>scripts/worker-setup.sh --token ... --manager NEW_IP:2377 --advertise-addr WORKER_IP</code>.</li>
						<li><strong>Update DNS / Cloudflare Origin IP</strong> (if using Cloudflare Proxy, update A/AAAA records; otherwise lower TTL before switch).</li>
						<li><strong>Disable Maintenance Mode</strong> on this server once traffic arrives cleanly (keep the old server untouched for fast rollback).</li>
					</ol>
					{#if status.maintenance_mode}
						<div style="margin-top:12px;">
							<Button onclick={() => openMaintenanceConfirm(false)}>
								<Unlock size={14} /> Disable Maintenance Mode Now
							</Button>
						</div>
					{/if}
				</Card>

				<Card tone="danger" padding="20px">
					<div class="mig-card-hdr">
						<div>
							<h3 class="mig-card-title">Origin Server Safety &amp; Graceful Decommission</h3>
							<p class="mig-card-sub">
								Migration operations are strictly non-destructive on the source server whether they succeed or fail. Only retire this origin server after DNS cutover is verified on the target host.
							</p>
						</div>
					</div>

					<div style="margin-bottom:14px;">
						<InlineAlert tone="info">
							Failed exports auto-revert maintenance mode. 2-pass SSH sync rolls back scaled replicas on error. Database records and disk volumes remain completely untouched until you explicitly retire this host.
						</InlineAlert>
					</div>

					{#if decommError}
						<div style="margin-bottom:12px;"><InlineAlert tone="error">{decommError}</InlineAlert></div>
					{/if}

					{#if decommResult}
						<div style="margin-bottom:14px;display:flex;flex-direction:column;gap:10px;">
							<InlineAlert tone="success">
								Origin server gracefully drained: {decommResult.services_stopped} services scaled to 0,
								{decommResult.tokens_revoked} pull tokens revoked, {decommResult.bundles_removed} cached bundles cleaned.
								Database and persistent volumes remain preserved on disk.
							</InlineAlert>
							<div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap;background:var(--bg-elevated);padding:10px 12px;border-radius:var(--radius-md);border:1px solid var(--border);">
								<span style="font-size:12px;color:var(--text-muted);">To stop containers &amp; save a final backup dump on the host CLI:</span>
								<code style="font-size:12px;">{decommResult.cli_teardown_command}</code>
								<Button variant="ghost" size="sm" onclick={() => copyText(decommResult?.cli_teardown_command || '', 'CLI command')}>
									<Copy size={12} /> Copy
								</Button>
							</div>
						</div>
					{/if}

					<div class="mig-toggles" style="margin-bottom:14px;">
						<Checkbox bind:checked={decommStopWorkloads} label="Scale origin Swarm workloads to 0 and mark stopped (keeps DB/volumes intact)" />
						<Checkbox bind:checked={decommRevokeTokens} label="Revoke all unused one-time migration pull tokens" />
						<Checkbox bind:checked={decommCleanupBundles} label="Remove cached .shpmig archive files in migrations directory" />
					</div>

					<div style="display:flex;justify-content:flex-end;">
						<Button variant="danger-outline" onclick={() => { decommError = ''; decommConfirmOpen = true; }}>
							<Lock size={14} /> Gracefully Decommission Origin Server
						</Button>
					</div>
				</Card>
			</div>

		<!-- TAB 4: JOB HISTORY -->
		{:else if activeTab === 'jobs'}
			<Card padding="20px">
				<DataTable
					items={jobs}
					rowKey={(j) => j.id}
					searchable={false}
					columns={[
						{ key: 'dir', label: 'Operation' },
						{ key: 'transport', label: 'Transport' },
						{ key: 'status', label: 'Status' },
						{ key: 'size', label: 'Size' },
						{ key: 'time', label: 'Created' },
						{ key: 'actions', label: 'Actions' }
					]}
					emptyMessage="No migration jobs recorded yet."
				>
					{#snippet row(j)}
						<tr>
							<td style="font-weight:600;"><code>{j.direction}</code></td>
							<td>{j.transport}</td>
							<td>
								<div style="display:flex;align-items:center;gap:6px;">
									<StatusDot status={mapJobStatusDot(j.status)} />
									<span>{j.status}</span>
								</div>
							</td>
							<td>{j.size_bytes ? formatBytes(j.size_bytes) : '—'}</td>
							<td style="font-size:12px;color:var(--text-muted);">{new Date(j.created_at).toLocaleString()}</td>
							<td>
								<div style="display:flex;gap:6px;flex-wrap:wrap;">
									<Button variant="ghost" size="sm" onclick={() => openLogsModal(j)}>
										<FileText size={13} /> Logs
									</Button>
									{#if (j.direction === 'export' || j.direction === 'project_export') && j.status === 'completed'}
										<Button variant="ghost" size="sm" onclick={() => handleDownloadBundle(j.id)}>
											<Download size={13} /> Download
										</Button>
									{/if}
									{#if j.direction === 'export' && j.status === 'completed'}
										<Button variant="secondary" size="sm" onclick={() => openTokenModal(j.id)}>
											<KeyRound size={13} /> Pull URL
										</Button>
									{/if}
									{#if j.status !== 'running'}
										<Button variant="ghost" size="sm" onclick={() => openDeleteJob(j.id)}>
											<Trash2 size={13} />
										</Button>
									{/if}
								</div>
							</td>
						</tr>
					{/snippet}
				</DataTable>
			</Card>
		{/if}
	</div>
{/if}

<ConfirmDialog
	bind:open={maintenanceDialogOpen}
	title={maintenanceTargetEnabled ? 'Enable Maintenance Mode?' : 'Disable Maintenance Mode?'}
	message={maintenanceTargetEnabled
		? 'All mutating API routes, new deployments, webhooks, and dormancy transitions will return 503 MAINTENANCE_MODE while reads stay online.'
		: 'Normal write traffic, deployment scheduling, and dormancy automation will resume immediately.'}
	confirmLabel={maintenanceTargetEnabled ? 'Enable Maintenance Mode' : 'Disable Maintenance Mode'}
	danger={maintenanceTargetEnabled}
	error={maintenanceError}
	onConfirm={confirmToggleMaintenance}
/>

<ConfirmDialog
	bind:open={importConfirmOpen}
	title="Restore Server From Bundle?"
	message="Restoring Postgres will overwrite existing database rows with the contents of the migration bundle and enable maintenance mode until complete."
	confirmLabel="Start Restore"
	danger={true}
	error={importError}
	onConfirm={confirmStartImport}
/>

<ConfirmDialog
	bind:open={deleteConfirmOpen}
	title="Delete Migration Record?"
	message="This removes the migration history record and any locally cached .shpmig archive file for this job."
	confirmLabel="Delete"
	danger={true}
	error={deleteError}
	onConfirm={confirmDeleteJob}
/>

<ConfirmDialog
	bind:open={decommConfirmOpen}
	title="Gracefully Decommission Origin Server?"
	message="This puts the origin server into maintenance mode, optionally scales origin Swarm workloads to 0 and revokes unused pull tokens. Persistent volumes and PostgreSQL records stay intact on disk so nothing is lost."
	confirmLabel="Decommission Origin"
	confirmText="DECOMMISSION"
	danger={true}
	error={decommError}
	onConfirm={confirmDecommission}
/>

<Modal bind:open={tokenModalOpen} title="Generate One-Time Pull URL" maxWidth="540px">
	{#if tokenError}
		<div style="margin-bottom:12px;"><InlineAlert tone="error">{tokenError}</InlineAlert></div>
	{/if}
	{#if !generatedToken}
		<FormField label="Token Expiration (minutes, 5–1440)" for="tok-ttl">
			<TextField id="tok-ttl" type="number" bind:value={tokenTtlMinutes} />
		</FormField>
		<p style="font-size:12px;color:var(--text-muted);margin-top:8px;">
			The generated URL can only be downloaded once and expires automatically. The bundle itself stays encrypted with your passphrase.
		</p>
	{:else}
		{@const fullUrl = `${window.location.origin}${generatedToken.pull_path}`}
		<InlineAlert tone="success">One-time pull token generated. Expires {new Date(generatedToken.expires_at).toLocaleString()}.</InlineAlert>
		<div style="margin-top:12px;">
			<FormField label="Paste this URL on the target server (Setup Wizard or Admin → Migration → Import)" for="tok-url">
				<TextField id="tok-url" value={fullUrl} readonly />
			</FormField>
		</div>
		<div style="margin-top:10px;display:flex;align-items:center;justify-content:space-between;gap:12px;">
			<div style="font-size:12px;color:var(--text-warning, #b45309);">
				{#if !tokenCopied && copyNotice.startsWith('Clipboard')}
					{copyNotice}
				{/if}
			</div>
			<Button variant="secondary" size="sm" onclick={() => copyPullTokenUrl(fullUrl)}>
				{#if tokenCopied}
					<Check size={13} /> Copied!
				{:else}
					<Copy size={13} /> Copy Full Pull URL
				{/if}
			</Button>
		</div>
	{/if}
	{#snippet footer()}
		<Button variant="ghost" onclick={() => (tokenModalOpen = false)}>Close</Button>
		{#if !generatedToken}
			<Button onclick={handleCreateToken} disabled={tokenLoading}>
				{#if tokenLoading}<Spinner size={14} tone="current" /> Creating…{:else}Create Token{/if}
			</Button>
		{/if}
	{/snippet}
</Modal>

<Modal bind:open={logModalOpen} title={logModalJob ? `Migration Job ${logModalJob.id.slice(0, 8)}` : 'Job Logs'} maxWidth="680px">
	{#if logModalJob}
		<div style="display:flex;flex-direction:column;gap:10px;">
			<div style="display:flex;gap:8px;flex-wrap:wrap;">
				<Badge tone="neutral">{logModalJob.direction}</Badge>
				<Badge tone="blue">{logModalJob.transport}</Badge>
				<Badge tone={logModalJob.status === 'completed' ? 'green' : logModalJob.status === 'failed' ? 'red' : 'yellow'}>{logModalJob.status}</Badge>
			</div>
			{#if logModalJob.checksum_sha256}
				<div style="font-size:12px;color:var(--text-muted);word-break:break-all;">
					SHA-256: <code>{logModalJob.checksum_sha256}</code>
				</div>
			{/if}
			{#if logModalJob.error_message}
				<InlineAlert tone="error">{logModalJob.error_message}</InlineAlert>
			{/if}
			<pre class="mig-logs">{(logModalJob.logs || []).length > 0 ? logModalJob.logs.map((l) => `[${l.level}] ${l.message}`).join('\n') : JSON.stringify(logModalJob.manifest, null, 2)}</pre>
		</div>
	{/if}
</Modal>

<style>
	.mig-stats {
		display: grid;
		grid-template-columns: repeat(auto-fit, minmax(min(210px, 100%), 1fr));
		gap: 12px;
	}
	.mig-grid {
		display: flex;
		flex-direction: column;
		gap: 16px;
	}
	.mig-card-hdr {
		display: flex;
		justify-content: space-between;
		align-items: flex-start;
		margin-bottom: 14px;
	}
	.mig-card-title {
		font-size: 15px;
		font-weight: 700;
		margin: 0 0 4px 0;
		color: var(--text-primary);
	}
	.mig-card-sub {
		font-size: 12.5px;
		color: var(--text-muted);
		margin: 0;
		line-height: 1.5;
	}
	.mig-form-col {
		display: flex;
		flex-direction: column;
		gap: 14px;
	}
	.mig-two-col {
		display: grid;
		grid-template-columns: repeat(auto-fit, minmax(min(230px, 100%), 1fr));
		gap: 12px;
	}
	.mig-toggles {
		display: grid;
		grid-template-columns: repeat(auto-fit, minmax(min(280px, 100%), 1fr));
		gap: 10px;
		padding: 12px;
		border-radius: var(--radius-md);
		background: var(--bg-elevated);
		border: 1px solid var(--border);
	}
	.mig-s3-box {
		padding: 12px;
		border-radius: var(--radius-md);
		background: var(--bg-elevated);
		border: 1px dashed var(--border);
	}
	.mig-job-box {
		margin-top: 16px;
		padding: 12px;
		border-radius: var(--radius-md);
		background: var(--bg-elevated);
		border: 1px solid var(--border);
	}
	.mig-logs {
		margin: 10px 0 0 0;
		padding: 10px;
		background: var(--bg-base);
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
		font-size: 11.5px;
		max-height: 240px;
		overflow: auto;
		white-space: pre-wrap;
		color: var(--text-secondary);
	}
	.mig-file-input {
		font-size: 12.5px;
		color: var(--text-secondary);
		padding: 6px;
		border-radius: var(--radius-md);
		border: 1px solid var(--border-control);
		background: var(--bg-elevated);
	}
	.mig-check-row {
		display: flex;
		justify-content: space-between;
		align-items: center;
		gap: 12px;
		padding: 10px 12px;
		border-radius: var(--radius-md);
		background: var(--bg-elevated);
		border: 1px solid var(--border);
	}
	.mig-checklist {
		margin: 8px 0 0 18px;
		padding: 0;
		display: flex;
		flex-direction: column;
		gap: 8px;
		font-size: 13px;
		color: var(--text-secondary);
		line-height: 1.5;
	}
</style>
