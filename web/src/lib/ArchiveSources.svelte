<script lang="ts">
	import { untrack } from 'svelte';
	import {
		ApiError,
		archiveSources,
		reviewArchiveSources,
		type ArchiveSourceRecord,
		type ArchiveSourceSnapshot,
		type SourceReviewAction,
		type SourceReviewResult,
		type SourceRole,
		type SourceSite
	} from '#lib/api.ts';
	import { clock } from '#lib/format.ts';
	import Icon from '#lib/Icon.svelte';
	import {
		SOURCE_ROLES,
		SOURCE_SITES,
		buildAddSourceTarget,
		buildClearPlaceholderAction,
		buildClearPrimaryAction,
		buildConfirmRoleAction,
		buildRejectAction,
		buildRestoreRejectedAction,
		buildSetPrimaryAction,
		canRoleBePrimary,
		conflictReasonLabel,
		evidenceKindLabel,
		hasSourceAttention,
		isConflictError,
		roleLabel,
		safeSourceHref,
		siteLabel,
		statusLabel,
		untouchedFieldLabel
	} from '#lib/sources.ts';

	interface PendingPreview {
		label: string;
		action: SourceReviewAction;
		expected_image_revision: number;
		expected_source_version: number;
		result: SourceReviewResult;
	}

	let {
		archiveId,
		initialSnapshot = null,
		collapsible = false,
		defaultOpen = true,
		onApplied
	}: {
		archiveId: number;
		initialSnapshot?: ArchiveSourceSnapshot | null;
		collapsible?: boolean;
		defaultOpen?: boolean;
		onApplied?: (result: SourceReviewResult) => void | Promise<void>;
	} = $props();

	let open = $state(untrack(() => !collapsible || defaultOpen));
	let snapshot = $state<ArchiveSourceSnapshot | null>(untrack(() => initialSnapshot));
	let loading = $state(false);
	let loadError = $state('');
	let busy = $state(false);
	let actionError = $state('');
	let conflictMessage = $state('');
	let statusMessage = $state('');
	let pending = $state<PendingPreview | null>(null);
	let roleDrafts = $state<Record<number, SourceRole>>(
		untrack(() => draftsFrom(initialSnapshot?.sources ?? []))
	);

	// 添加来源线索表单状态
	let addOpen = $state(false);
	let addUrl = $state('');
	let addSite = $state<SourceSite>('ehentai');
	let addExternalId = $state('');
	let addRole = $state<SourceRole>('unverified_lead');
	let addConfirm = $state(false);
	let addSetPrimary = $state(false);
	let addNote = $state('');

	let requestSeq = 0;
	let lastIncoming: ArchiveSourceSnapshot | null = untrack(() => initialSnapshot);

	function draftsFrom(records: ArchiveSourceRecord[]): Record<number, SourceRole> {
		const next: Record<number, SourceRole> = {};
		for (const record of records) next[record.id] = record.role;
		return next;
	}

	function applySnapshot(next: ArchiveSourceSnapshot) {
		snapshot = next;
		roleDrafts = draftsFrom(next.sources);
		pending = null;
		conflictMessage = '';
		actionError = '';
		loadError = '';
	}

	function syncFromExternal(next: ArchiveSourceSnapshot) {
		const current = untrack(() => snapshot);
		if (
			!current ||
			current.archive_id !== next.archive_id ||
			next.source_version > current.source_version ||
			next.image_revision > current.image_revision ||
			(next.source_version === current.source_version &&
				next.image_revision === current.image_revision &&
				(current.source_url !== next.source_url ||
					current.source_placeholder !== next.source_placeholder ||
					current.sources.length !== next.sources.length))
		) {
			applySnapshot(next);
		}
	}

	$effect(() => {
		const id = archiveId;
		const incoming = initialSnapshot;
		if (incoming && incoming.archive_id === id && incoming !== lastIncoming) {
			lastIncoming = incoming;
			syncFromExternal(incoming);
			return;
		}
		lastIncoming = incoming;
		const current = untrack(() => snapshot);
		if (current && current.archive_id === id) return;
		if (collapsible && !open) return;
		void reload(false);
	});

	async function reload(announce = true) {
		const id = archiveId;
		const seq = ++requestSeq;
		loading = true;
		loadError = '';
		try {
			const fresh = await archiveSources(fetch, id);
			if (seq !== requestSeq || id !== archiveId) return;
			applySnapshot(fresh);
			if (announce) statusMessage = '已重新加载最新来源状态。';
		} catch (cause) {
			if (seq !== requestSeq || id !== archiveId) return;
			loadError = cause instanceof ApiError ? cause.message : '加载来源信息失败，请检查网络连接';
		} finally {
			if (seq === requestSeq) loading = false;
		}
	}

	function toggleOpen() {
		open = !open;
		if (open && (!snapshot || snapshot.archive_id !== archiveId)) {
			void reload(false);
		}
	}

	function selectedRole(record: ArchiveSourceRecord): SourceRole {
		return roleDrafts[record.id] ?? record.role;
	}

	function onAddRoleChange() {
		if (addRole === 'unverified_lead') {
			addConfirm = false;
			addSetPrimary = false;
		} else if (!canRoleBePrimary(addRole)) {
			addSetPrimary = false;
		}
	}

	async function requestPreview(label: string, action: SourceReviewAction) {
		if (!snapshot || busy) return;
		const current = snapshot;
		const seq = ++requestSeq;
		busy = true;
		actionError = '';
		conflictMessage = '';
		statusMessage = '';
		try {
			const result = await reviewArchiveSources(current.archive_id, {
				expected_image_revision: current.image_revision,
				expected_source_version: current.source_version,
				apply: false,
				action
			});
			if (seq !== requestSeq || current.archive_id !== archiveId) return;
			pending = {
				label,
				action,
				expected_image_revision: current.image_revision,
				expected_source_version: current.source_version,
				result
			};
		} catch (cause) {
			if (seq !== requestSeq || current.archive_id !== archiveId) return;
			if (isConflictError(cause)) {
				pending = null;
				conflictMessage = cause.message;
			} else {
				actionError = cause instanceof ApiError ? cause.message : '预览变更失败，请检查网络连接';
			}
		} finally {
			if (seq === requestSeq) busy = false;
		}
	}

	async function confirmApply() {
		if (!pending || busy) return;
		const currentPending = pending;
		const targetId = currentPending.result.archive_id;
		const propId = archiveId;
		const seq = ++requestSeq;
		busy = true;
		actionError = '';
		conflictMessage = '';
		try {
			const result = await reviewArchiveSources(targetId, {
				expected_image_revision: currentPending.expected_image_revision,
				expected_source_version: currentPending.expected_source_version,
				apply: true,
				action: currentPending.action
			});
			if (seq !== requestSeq || propId !== archiveId) return;
			applySnapshot(result.after);
			statusMessage = `已写入：${currentPending.label}`;
			if (currentPending.action.type === 'add_source') {
				addUrl = '';
				addExternalId = '';
				addRole = 'unverified_lead';
				addConfirm = false;
				addSetPrimary = false;
				addNote = '';
				addOpen = false;
			}
			await onApplied?.(result);
		} catch (cause) {
			if (seq !== requestSeq || propId !== archiveId) return;
			if (isConflictError(cause)) {
				pending = null;
				conflictMessage = cause.message;
			} else {
				actionError = cause instanceof ApiError ? cause.message : '写入变更失败，请检查网络连接';
			}
		} finally {
			if (seq === requestSeq) busy = false;
		}
	}

	function cancelPreview() {
		if (busy) return;
		pending = null;
		actionError = '';
	}

	function handleSetPrimary(record: ArchiveSourceRecord) {
		const role = selectedRole(record);
		void requestPreview(
			`设为当前主来源（${record.key}）`,
			buildSetPrimaryAction(record, role)
		);
	}

	function handleConfirmRole(record: ArchiveSourceRecord) {
		const role = selectedRole(record);
		const built = buildConfirmRoleAction(record, role);
		if ('error' in built) {
			actionError = built.error;
			return;
		}
		const verb = role === 'unverified_lead' ? '退回待核实线索' : `确认关系为「${roleLabel(role)}」`;
		void requestPreview(`${verb}（${record.key}）`, built.action);
	}

	function handleReject(record: ArchiveSourceRecord) {
		void requestPreview(`拒绝候选（${record.key}）`, buildRejectAction(record.id));
	}

	function handleRestore(record: ArchiveSourceRecord) {
		void requestPreview(`撤销拒绝（${record.key}）`, buildRestoreRejectedAction(record.id));
	}

	function handleClearPrimary() {
		void requestPreview('取消主来源', buildClearPrimaryAction());
	}

	function handleClearPlaceholder() {
		void requestPreview('清除历史占位（nogalleryinehentai）', buildClearPlaceholderAction());
	}

	function handleAddSubmit(event: SubmitEvent) {
		event.preventDefault();
		const target = buildAddSourceTarget({
			url: addUrl,
			site: addSite,
			externalId: addExternalId
		});
		if ('error' in target) {
			actionError = target.error;
			return;
		}
		const confirmSelected = addRole !== 'unverified_lead' && addConfirm;
		const primarySelected = canRoleBePrimary(addRole) && addSetPrimary;
		const cleanNote = addNote.trim();
		const action: SourceReviewAction = {
			type: 'add_source',
			url_or_gid: target.value,
			role: addRole,
			status: confirmSelected ? 'confirmed' : 'unverified',
			set_primary: primarySelected,
			...(cleanNote ? { note: cleanNote } : {})
		};
		void requestPreview(`添加来源线索（${target.value}）`, action);
	}

	function beforeRecordFor(
		preview: SourceReviewResult,
		record: ArchiveSourceRecord
	): ArchiveSourceRecord | undefined {
		if (record.id < 0) return undefined;
		return preview.before.sources.find((item) => item.id === record.id);
	}

	function recordStateSummary(record: ArchiveSourceRecord): string {
		const parts = [roleLabel(record.role), statusLabel(record.status)];
		if (record.is_primary) parts.push('主来源');
		if (record.stale_revision) parts.push('文件版本已变更');
		return parts.join(' · ');
	}

	let staleRecords = $derived(snapshot?.sources.filter((record) => record.stale_revision) ?? []);
	let hasStaleWarning = $derived(
		Boolean(
			staleRecords.length > 0 || snapshot?.conflict_reasons.includes('primary_revision_stale')
		)
	);
	let canClearPrimary = $derived(
		Boolean(
			snapshot &&
				(snapshot.primary_source_id !== null ||
					(snapshot.source_url !== null && !snapshot.source_placeholder))
		)
	);
	let hasPrimaryCard = $derived(Boolean(snapshot?.sources.some((record) => record.is_primary)));
	let hasConfirmedCurrentPrimary = $derived(
		Boolean(
			snapshot?.sources.some(
				(record) => record.is_primary && record.status === 'confirmed' && !record.stale_revision
			)
		)
	);
	// Keep at most one solid primary CTA visible across the whole panel at a time.
	let recommendedPrimaryId = $derived.by(() => {
		if (!snapshot || pending || addOpen) return null;
		const eligible = snapshot.sources.filter(
			(record) =>
				record.status !== 'rejected' &&
				(!record.is_primary || record.status !== 'confirmed' || record.stale_revision)
		);
		if (eligible.length === 0) return null;
		const stalePrimary = eligible.find((record) => record.is_primary);
		if (stalePrimary) return stalePrimary.id;
		if (hasConfirmedCurrentPrimary) return null;
		return (
			eligible.find((record) => record.status === 'confirmed' && canRoleBePrimary(record.role))?.id ??
			eligible.find((record) => canRoleBePrimary(record.role))?.id ??
			eligible.find((record) => record.url !== null)?.id ??
			eligible[0].id
		);
	});
	let needsAttention = $derived(snapshot ? hasSourceAttention(snapshot) : false);
	let actionsBlocked = $derived(busy || Boolean(snapshot?.rescan_required));
	let versionTooltip = $derived(
		snapshot ? `文件版本 rev ${snapshot.image_revision} · 来源版本 v${snapshot.source_version}` : undefined
	);
</script>

<section class="sources-panel surface-box" aria-label="来源记录与审核">
	<div class="panel-head">
		{#if collapsible}
			<button
				type="button"
				class="collapse-toggle btn-reset"
				aria-expanded={open}
				title={versionTooltip}
				onclick={toggleOpen}
			>
				<span class="caret" class:open aria-hidden="true"></span>
				<span class="title">来源记录</span>
				{#if snapshot}
					<span class="badge-inline tabular">{snapshot.sources.length}</span>
					{#if snapshot.source_conflict}
						<span class="badge-inline danger">存在冲突</span>
					{/if}
					{#if snapshot.source_placeholder}
						<span class="badge-inline warn">历史占位</span>
					{/if}
					{#if hasStaleWarning}
						<span class="badge-inline warn">版本过期</span>
					{/if}
					{#if !snapshot.source_conflict && !snapshot.source_placeholder && !hasStaleWarning && snapshot.sources.length === 0}
						<span class="muted-sm">暂无来源</span>
					{/if}
				{/if}
			</button>
		{:else}
			<div class="title-row" title={versionTooltip}>
				<span class="title">来源记录</span>
				{#if snapshot}
					<span class="badge-inline tabular">{snapshot.sources.length}</span>
					{#if snapshot.source_conflict}
						<span class="badge-inline danger">存在冲突</span>
					{:else if snapshot.source_placeholder}
						<span class="badge-inline warn">历史占位</span>
					{:else if hasStaleWarning}
						<span class="badge-inline warn">版本过期</span>
					{:else if needsAttention}
						<span class="badge-inline warn">待核实</span>
					{/if}
				{/if}
			</div>
		{/if}
		{#if open}
			<div class="head-meta">
				<button
					type="button"
					class="btn xs"
					title={versionTooltip}
					disabled={loading || busy}
					onclick={() => reload(true)}
				>
					{loading ? '加载中…' : '刷新'}
				</button>
			</div>
		{/if}
	</div>

	{#if open}
		{#if loadError}
			<div class="banner danger" role="alert">
				<span>{loadError}</span>
				<button type="button" class="btn xs" disabled={loading} onclick={() => reload(true)}>
					重新加载
				</button>
			</div>
		{:else if !snapshot}
			<p class="muted-sm tight">{loading ? '正在加载来源记录…' : '暂无来源数据。'}</p>
		{:else}
			<div class="body">
				{#if conflictMessage}
					<div class="banner danger" role="alert">
						<div class="banner-text">
							<strong>审核冲突（409）：审核期间归档文件或来源记录已发生变化</strong>
							<p class="tight">{conflictMessage}</p>
						</div>
						<button type="button" class="btn xs" disabled={loading} onclick={() => reload(true)}>
							{loading ? '重新加载中…' : '重新加载'}
						</button>
					</div>
				{/if}

				{#if actionError}
					<div class="banner danger" role="alert">
						<span>{actionError}</span>
					</div>
				{/if}

				{#if statusMessage}
					<div class="banner ok" role="status">
						<span>{statusMessage}</span>
					</div>
				{/if}

				{#if snapshot.rescan_required}
					<div class="banner warn" role="status">
						<span>该归档标记为待重新扫描，请先在控制台完成扫描并刷新后再进行来源审核。</span>
					</div>
				{/if}

				{#if snapshot.source_placeholder}
					<div class="banner warn" role="status">
						<div class="banner-text">
							<div class="banner-head">
								<span class="badge-inline warn mono">{snapshot.source_placeholder}</span>
								<strong>检测到历史占位来源</strong>
							</div>
							<p class="tight">
								<code>nogalleryinehentai</code> 仅是旧版占位标记，不是有效 URL，也不代表没有外部来源；其他待核实线索已保留且不会自动覆盖主来源。
							</p>
						</div>
						<button
							type="button"
							class="btn xs danger-text"
							disabled={actionsBlocked}
							onclick={handleClearPlaceholder}
						>
							清除历史占位
						</button>
					</div>
				{/if}

				{#if hasStaleWarning}
					<div class="banner warn" role="status">
						<div class="banner-text">
							<strong title="当前 image_revision={snapshot.image_revision}">归档文件在来源确认后已变化</strong>
							<p class="tight" title="当前文件版本 rev {snapshot.image_revision}">
								已确认来源关联的旧文件内容已过期，请核对页面后重新确认或更换来源。
							</p>
						</div>
					</div>
				{/if}

				{#if snapshot.conflict_reasons.length > 0}
					<div class="banner danger" role="status">
						<div class="banner-text">
							<strong>存在未解决的来源冲突</strong>
							<ul class="reason-list">
								{#each snapshot.conflict_reasons as reason (reason)}
									<li>{conflictReasonLabel(reason)}</li>
								{/each}
							</ul>
						</div>
					</div>
				{/if}

				<div class="projection-row">
					<span class="label" title="由已确认主来源记录投影到归档的 source_url 字段">当前来源：</span>
					{#if snapshot.source_placeholder}
						<span class="badge-inline warn mono">{snapshot.source_placeholder}（历史占位）</span>
					{:else if snapshot.source_url}
						{@const projectedHref = safeSourceHref(snapshot.source_url)}
						{#if projectedHref}
							<a
								class="projected-link wrap-any"
								href={projectedHref}
								target="_blank"
								rel="noreferrer"
							>
								{snapshot.source_url}
							</a>
						{:else}
							<span class="mono wrap-any">{snapshot.source_url}</span>
						{/if}
					{:else}
						<span class="muted-sm">无主来源（允许为空）</span>
					{/if}
					{#if canClearPrimary && !hasPrimaryCard}
						<button
							type="button"
							class="btn xs danger-text clear-primary-btn"
							disabled={actionsBlocked}
							onclick={handleClearPrimary}
						>
							取消主来源
						</button>
					{/if}
				</div>

				{#if pending}
					{@const preview = pending.result}
					<div class="preview-card" role="region" aria-label="来源变更预览">
						<div class="preview-head">
							<strong>变更预览：{pending.label}</strong>
							<span class="badge-inline warn">只读预览 · 未写入</span>
						</div>
						<p class="muted-sm tight tabular" title="image_revision={preview.image_revision} · source_version {preview.before.source_version} → {preview.after.source_version}">
							确认后将原子写入以下变更，不影响标签、分类与阅读进度。
						</p>

						<dl class="diff-grid">
							<dt title="变更前 source_url">变更前来源</dt>
							<dd class="mono wrap-any">{preview.diff.old_source_url ?? '（空）'}</dd>
							<dt title="变更后 projected_source_url">变更后来源</dt>
							<dd class="mono wrap-any">
								{preview.diff.new_source_url ?? '（空）'}
								<span class="badge-inline {preview.diff.source_url_changed ? 'accent' : ''}">
									{preview.diff.source_url_changed ? '将更新' : '不变'}
								</span>
							</dd>
							{#if preview.diff.primary_source_changed}
								<dt>主来源记录</dt>
								<dd class="mono">
									{preview.diff.old_primary_source_id !== null
										? `#${preview.diff.old_primary_source_id}`
										: '无'}
									→
									{preview.diff.new_primary_source_id !== null
										? preview.diff.new_primary_source_id < 0
											? '新增记录'
											: `#${preview.diff.new_primary_source_id}`
										: '无'}
								</dd>
							{/if}
							{#if preview.before.source_placeholder || preview.after.source_placeholder}
								<dt>历史占位</dt>
								<dd class="mono">
									{preview.before.source_placeholder ?? '无'} → {preview.after.source_placeholder ?? '无'}
								</dd>
							{/if}
							<dt>冲突状态（变更前 → 变更后）</dt>
							<dd>
								<div class="conflict-compare">
									<span>
										前：{#if preview.before.conflict_reasons.length === 0}
											无冲突
										{:else}
											{preview.before.conflict_reasons.map(conflictReasonLabel).join('；')}
										{/if}
									</span>
									<span>
										后：{#if preview.after.conflict_reasons.length === 0}
											<strong class="ok-text">无冲突</strong>
										{:else}
											{preview.after.conflict_reasons.map(conflictReasonLabel).join('；')}
										{/if}
									</span>
								</div>
							</dd>
						</dl>

						{#if preview.diff.changes.length > 0}
							<div class="diff-section">
								<span class="label">具体变更：</span>
								<ul class="diff-list">
									{#each preview.diff.changes as change, idx (idx)}
										<li class="wrap-any">{change}</li>
									{/each}
								</ul>
							</div>
						{/if}

						<div class="diff-section">
							<span class="label">来源条目对比：</span>
							<ul class="diff-records">
								{#each preview.after.sources as afterRec (afterRec.id + ':' + afterRec.key)}
									{@const beforeRec = beforeRecordFor(preview, afterRec)}
									<li class="wrap-any">
										<span class="mono">
											{afterRec.url ??
												(afterRec.kind === 'eh_gid' ? `GID ${afterRec.key}` : afterRec.key)}
										</span>
										{#if !beforeRec}
											<span class="badge-inline accent">新增</span>
											<span>{recordStateSummary(afterRec)}</span>
										{:else if recordStateSummary(beforeRec) !== recordStateSummary(afterRec) || beforeRec.note !== afterRec.note}
											<span class="badge-inline warn">变更</span>
											<span>{recordStateSummary(beforeRec)} → {recordStateSummary(afterRec)}</span>
										{:else}
											<span class="muted-sm">不变（{recordStateSummary(afterRec)}）</span>
										{/if}
									</li>
								{/each}
							</ul>
						</div>

						{#if preview.diff.untouched.length > 0}
							<p class="muted-sm tight">
								不影响：{preview.diff.untouched.map(untouchedFieldLabel).join('、')}
							</p>
						{/if}

						<div class="preview-actions">
							<button
								type="button"
								class="btn primary"
								disabled={busy}
								onclick={confirmApply}
							>
								{busy ? '正在写入…' : '确认写入'}
							</button>
							<button
								type="button"
								class="btn"
								disabled={busy}
								onclick={cancelPreview}
							>
								取消预览
							</button>
						</div>
					</div>
				{/if}

				{#if snapshot.sources.length === 0}
					<p class="muted-sm tight">当前没有记录任何外部来源（允许无主来源）。</p>
				{:else}
					<ul class="record-list">
						{#each snapshot.sources as record (record.id)}
							{@const href = safeSourceHref(record.url)}
							{@const isRecommendedPrimary = record.id === recommendedPrimaryId}
							<li class="record-card" class:rejected={record.status === 'rejected'} class:primary-card={record.is_primary}>
								<div class="record-top">
									<div class="badges">
										{#if record.is_primary}
											<span class="badge-inline accent">主来源</span>
										{/if}
										{#if record.status === 'confirmed'}
											<span class="badge-inline"><Icon name="check" size={12} />{statusLabel(record.status)}</span>
										{:else if record.status === 'rejected'}
											<span class="badge-inline danger">{statusLabel(record.status)}</span>
										{:else}
											<span class="badge-inline warn">{statusLabel(record.status)}</span>
										{/if}
										<span class="badge-inline">{roleLabel(record.role)}</span>
										<span class="badge-inline">{siteLabel(record.site)}</span>
										{#if record.stale_revision}
											<span class="badge-inline warn">文件版本已变化</span>
										{/if}
									</div>
									<span class="record-id muted-sm tabular">#{record.id}</span>
								</div>

								<div class="record-identity">
									{#if href}
										<a class="record-link wrap-any" {href} target="_blank" rel="noreferrer">
											{record.url}
										</a>
									{:else}
										<span class="mono wrap-any">
											{record.kind === 'eh_gid' ? `GID ${record.key}` : (record.url ?? record.key)}
										</span>
									{/if}
									{#if record.external_id && record.kind === 'url'}
										<span class="badge-inline mono">ID: {record.external_id}</span>
									{/if}
								</div>

								<div class="record-meta muted-sm">
									{#if record.linked_image_revision !== null}
										{#if record.stale_revision}
											<span
												class="stale-text"
												title="关联文件版本 rev {record.linked_image_revision}，当前 rev {snapshot.image_revision}"
											>
												文件已更新，需重新核对
											</span>
										{:else}
											<span title="已关联文件版本 rev {record.linked_image_revision}">已关联当前文件</span>
										{/if}
									{:else}
										<span>尚未绑定文件版本</span>
									{/if}
									{#if record.reviewed_at}
										<span class="meta-item"><span class="sep" aria-hidden="true">·</span>审核于 {clock(record.reviewed_at)}</span>
									{/if}
								</div>

								{#if record.note}
									<p class="record-note wrap-any tight">备注：{record.note}</p>
								{/if}

								<div class="record-actions">
									<label class="role-picker">
										<span class="sr-only">关系角色</span>
										<select
											class="input-box role-select"
											aria-label="来源 #{record.id} 的关系角色"
											value={selectedRole(record)}
											disabled={actionsBlocked}
											onchange={(event) => {
												roleDrafts = {
													...roleDrafts,
													[record.id]: (event.currentTarget as HTMLSelectElement).value as SourceRole
												};
											}}
										>
											{#each SOURCE_ROLES as item (item.value)}
												<option value={item.value}>{item.label}</option>
											{/each}
										</select>
									</label>
									<button
										type="button"
										class="btn xs"
										disabled={actionsBlocked}
										onclick={() => handleConfirmRole(record)}
									>
										确认关系
									</button>
									{#if record.status !== 'rejected' && (!record.is_primary || record.status !== 'confirmed' || record.stale_revision)}
										<button
											type="button"
											class="btn xs"
											class:primary={isRecommendedPrimary}
											disabled={actionsBlocked}
											onclick={() => handleSetPrimary(record)}
										>
											设为当前主来源
										</button>
									{/if}
									{#if record.is_primary}
										<button
											type="button"
											class="btn xs danger-text"
											disabled={actionsBlocked}
											onclick={handleClearPrimary}
										>
											取消主来源
										</button>
									{/if}
									{#if record.status === 'rejected'}
										<button
											type="button"
											class="btn xs"
											disabled={actionsBlocked}
											onclick={() => handleRestore(record)}
										>
											撤销拒绝
										</button>
									{:else}
										<button
											type="button"
											class="btn xs danger-text"
											disabled={actionsBlocked}
											onclick={() => handleReject(record)}
										>
											拒绝候选
										</button>
									{/if}
								</div>

								{#if record.evidence.length > 0}
									<details class="evidence-details">
										<summary>证据记录（{record.evidence.length}）</summary>
										<ul class="evidence-list">
											{#each record.evidence as ev (ev.id)}
												<li class="evidence-item wrap-any">
													<span class="badge-inline">{evidenceKindLabel(ev.kind)}</span>
													{#if ev.ref_label}
														<span class="mono">{ev.ref_label}</span>
													{/if}
													{#if ev.image_revision !== null}
														<span class="muted-sm tabular" title="文件版本 rev {ev.image_revision}"
															>rev {ev.image_revision}</span
														>
													{/if}
													{#if ev.related_archive_id !== null}
														<a class="ev-link" href="/a/{ev.related_archive_id}">
															归档 #{ev.related_archive_id}
														</a>
													{/if}
													{#if ev.summary}
														<span class="ev-summary">{ev.summary}</span>
													{/if}
													{#if ev.created_at > 0}
														<span class="muted-sm tabular">{clock(ev.created_at)}</span>
													{/if}
												</li>
											{/each}
										</ul>
									</details>
								{/if}
							</li>
						{/each}
					</ul>
				{/if}

				<div class="add-wrap">
					<button
						type="button"
						class="btn xs"
						aria-expanded={addOpen}
						disabled={actionsBlocked}
						onclick={() => (addOpen = !addOpen)}
					>
						{addOpen ? '收起添加表单' : '添加来源线索'}
					</button>

					{#if addOpen}
						<form class="add-form" onsubmit={handleAddSubmit}>
							<div class="form-grid">
								<label class="field wide">
									<span>来源 URL（优先使用，或留空改为填写站点与外部 ID）</span>
									<input
										class="input-box"
										type="text"
										inputmode="url"
										bind:value={addUrl}
										placeholder="https://e-hentai.org/g/123456/abcdef1234/"
										spellcheck="false"
										disabled={busy}
									/>
								</label>
								<label class="field">
									<span>站点</span>
									<select class="input-box" bind:value={addSite} disabled={busy}>
										{#each SOURCE_SITES as item (item.value)}
											<option value={item.value}>{item.label}</option>
										{/each}
									</select>
								</label>
								<label class="field">
									<span>外部 ID（如 GID / 条目 ID）</span>
									<input
										class="input-box"
										type="text"
										bind:value={addExternalId}
										placeholder="如 123456"
										spellcheck="false"
										disabled={busy}
									/>
								</label>
								<label class="field">
									<span>关系角色</span>
									<select
										class="input-box"
										bind:value={addRole}
										onchange={onAddRoleChange}
										disabled={busy}
									>
										{#each SOURCE_ROLES as item (item.value)}
											<option value={item.value}>{item.label}</option>
										{/each}
									</select>
								</label>
								<label class="field wide">
									<span>备注（可选，请勿包含 Cookie、凭据或绝对路径）</span>
									<input
										class="input-box"
										type="text"
										maxlength="500"
										bind:value={addNote}
										placeholder="如：核对页数与封面后确认"
										disabled={busy}
									/>
								</label>
							</div>

							{#if addRole !== 'unverified_lead'}
								<div class="add-checks">
									<label class="check-label">
										<input type="checkbox" bind:checked={addConfirm} disabled={busy} />
										直接标记为已确认
									</label>
									{#if canRoleBePrimary(addRole)}
										<label class="check-label">
											<input type="checkbox" bind:checked={addSetPrimary} disabled={busy} />
											同时设为当前主来源
										</label>
									{/if}
								</div>
							{/if}

							<div class="form-actions">
								<button
									type="submit"
									class="btn xs"
									class:primary={!pending}
									disabled={busy || (!addUrl.trim() && !addExternalId.trim())}
								>
									预览添加
								</button>
								<button
									type="button"
									class="btn xs"
									disabled={busy}
									onclick={() => (addOpen = false)}
								>
									取消
								</button>
							</div>
						</form>
					{/if}
				</div>
			</div>
		{/if}
	{/if}
</section>

<style>
	.sources-panel {
		display: grid;
		gap: 0.75rem;
		min-width: 0;
	}

	.panel-head {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: space-between;
		gap: 0.5rem;
	}

	.collapse-toggle,
	.title-row {
		display: inline-flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.45rem;
		min-width: 0;
	}

	.title {
		font-weight: 600;
		font-size: 0.95rem;
	}

	.caret {
		display: inline-block;
		width: 0.45rem;
		height: 0.45rem;
		border-right: 2px solid currentColor;
		border-bottom: 2px solid currentColor;
		transform: rotate(-45deg);
		transition: transform 120ms ease;
	}

	.caret.open {
		transform: rotate(45deg);
	}

	.head-meta {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.4rem;
	}

	.body {
		display: grid;
		gap: 0.75rem;
		min-width: 0;
	}

	.banner {
		display: flex;
		flex-wrap: wrap;
		align-items: flex-start;
		justify-content: space-between;
		gap: 0.5rem 0.75rem;
		padding: 0.65rem 0.75rem;
		border-radius: var(--r-md);
		border: 1px solid var(--border);
		font-size: var(--fs-sm);
		line-height: 1.5;
	}

	.banner.warn {
		border-color: var(--new);
		background: color-mix(in srgb, var(--new) 14%, var(--surface));
	}

	.banner.danger {
		border-color: var(--danger);
		background: color-mix(in srgb, var(--danger) 14%, var(--surface));
	}

	.banner.ok {
		border-color: var(--group);
		background: color-mix(in srgb, var(--group) 14%, var(--surface));
	}

	.banner-text {
		display: grid;
		gap: 0.25rem;
		min-width: 0;
		flex: 1 1 14rem;
	}

	.banner-head {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.4rem;
	}

	.reason-list {
		margin: 0.15rem 0 0;
		padding-left: 1.15rem;
	}

	.projection-row {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.45rem;
		padding: 0.55rem 0.7rem;
		border-radius: var(--r-sm);
		background: var(--sunken);
		font-size: var(--fs-sm);
	}

	.label {
		color: var(--muted);
		font-size: var(--fs-xs);
		font-weight: 600;
	}

	.projected-link,
	.record-link,
	.ev-link {
		color: var(--link);
		text-decoration: none;
	}

	.projected-link,
	.record-link {
		word-break: break-all;
	}

	.projected-link:hover,
	.record-link:hover,
	.ev-link:hover {
		text-decoration: underline;
	}

	.clear-primary-btn {
		margin-left: auto;
	}

	.btn.danger-text {
		border-color: transparent;
		background: transparent;
		color: var(--danger);
	}

	@media (hover: hover) {
		.btn.danger-text:hover:not(:disabled) {
			border-color: var(--danger);
			background: color-mix(in srgb, var(--danger) 12%, transparent);
			color: var(--danger);
		}
	}

	.preview-card {
		display: grid;
		gap: 0.65rem;
		padding: 0.85rem;
		border: 2px solid var(--accent);
		border-radius: var(--r-md);
		background: var(--raised);
		font-size: var(--fs-sm);
		line-height: 1.5;
	}

	.preview-head {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: space-between;
		gap: 0.4rem;
	}

	.diff-grid {
		display: grid;
		grid-template-columns: max-content minmax(0, 1fr);
		gap: 0.35rem 0.75rem;
		margin: 0;
	}

	.diff-grid dt {
		color: var(--muted);
		font-size: var(--fs-xs);
	}

	.diff-grid dd {
		margin: 0;
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.35rem;
	}

	.conflict-compare {
		display: grid;
		gap: 0.15rem;
	}

	.ok-text {
		color: var(--group);
	}

	.diff-section {
		display: grid;
		gap: 0.25rem;
	}

	.diff-list,
	.diff-records {
		margin: 0;
		padding-left: 1.15rem;
		display: grid;
		gap: 0.25rem;
	}

	.diff-records li {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.35rem;
	}

	.preview-actions {
		display: flex;
		flex-wrap: wrap;
		gap: 0.5rem;
		padding-top: 0.25rem;
	}

	.record-list {
		list-style: none;
		margin: 0;
		padding: 0;
		display: grid;
		gap: 0.65rem;
	}

	.record-card {
		display: grid;
		gap: 0.45rem;
		padding: 0.7rem 0.75rem;
		border: 1px solid var(--border);
		border-radius: var(--r-md);
		background: var(--bg);
		min-width: 0;
	}

	.record-card.primary-card {
		border-color: var(--accent);
	}

	.record-card.rejected {
		background: var(--sunken);
	}

	.record-top {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: space-between;
		gap: 0.4rem;
	}

	.badges {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.35rem;
	}

	.record-identity {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.4rem;
		font-size: var(--fs-sm);
	}

	.record-meta {
		display: flex;
		flex-wrap: wrap;
		align-items: baseline;
		row-gap: 0.2rem;
		font-size: var(--fs-xs);
	}

	.meta-item {
		white-space: nowrap;
	}

	.stale-text {
		color: var(--new);
		font-weight: 600;
	}

	.record-note {
		font-size: var(--fs-xs);
		color: var(--muted);
	}

	.record-actions {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.4rem;
		padding-top: 0.2rem;
	}

	.role-picker {
		display: inline-flex;
		align-items: center;
	}

	.role-select {
		width: auto;
		min-width: 8.5rem;
		padding: 0.32rem 1.9rem 0.32rem 0.55rem;
		font-size: var(--fs-xs);
	}

	.evidence-details {
		border-top: 1px solid var(--border);
		padding-top: 0.4rem;
		font-size: 0.8rem;
	}

	.evidence-details > summary {
		cursor: pointer;
		color: var(--muted);
		user-select: none;
	}

	.evidence-list {
		list-style: none;
		margin: 0.45rem 0 0;
		padding: 0;
		display: grid;
		gap: 0.35rem;
	}

	.evidence-item {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.35rem 0.5rem;
		padding: 0.35rem 0.5rem;
		border-radius: 6px;
		background: var(--sunken);
	}

	.ev-summary {
		color: var(--fg);
	}

	.add-wrap {
		display: grid;
		gap: 0.6rem;
		justify-items: start;
	}

	.add-form {
		width: 100%;
		display: grid;
		gap: 0.65rem;
		padding: 0.75rem;
		border: 1px solid var(--border);
		border-radius: 8px;
		background: var(--bg);
	}

	.form-grid {
		display: grid;
		grid-template-columns: repeat(auto-fit, minmax(min(100%, 11rem), 1fr));
		gap: 0.55rem;
	}

	.field {
		display: grid;
		gap: 0.25rem;
		min-width: 0;
	}

	.field.wide {
		grid-column: 1 / -1;
	}

	.field span {
		color: var(--muted);
		font-size: 0.78rem;
	}

	.add-checks {
		display: flex;
		flex-wrap: wrap;
		gap: 0.5rem 1rem;
	}

	.check-label {
		display: inline-flex;
		align-items: center;
		gap: 0.4rem;
		font-size: 0.82rem;
		cursor: pointer;
	}

	.check-label input {
		accent-color: var(--accent);
	}

	.form-actions {
		display: flex;
		flex-wrap: wrap;
		gap: 0.45rem;
	}

	.mono {
		font-family: ui-monospace, 'SF Mono', Menlo, Consolas, monospace;
		font-size: 0.8rem;
	}

	.sr-only {
		position: absolute;
		width: 1px;
		height: 1px;
		padding: 0;
		margin: -1px;
		overflow: hidden;
		clip: rect(0, 0, 0, 0);
		white-space: nowrap;
		border: 0;
	}

	@media (max-width: 599px) {
		.diff-grid {
			grid-template-columns: minmax(0, 1fr);
			gap: 0.2rem;
		}
	}
</style>
