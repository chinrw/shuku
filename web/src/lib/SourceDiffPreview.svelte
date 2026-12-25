<script lang="ts">
	import type { ArchiveSourceRecord, SourceReviewResult } from '#lib/api.ts';
	import {
		conflictReasonLabel,
		roleLabel,
		statusLabel,
		untouchedFieldLabel
	} from '#lib/sources.ts';

	let {
		label,
		preview,
		busy,
		onconfirm,
		oncancel
	}: {
		label: string;
		preview: SourceReviewResult;
		busy: boolean;
		onconfirm: () => void;
		oncancel: () => void;
	} = $props();

	function beforeRecordFor(record: ArchiveSourceRecord): ArchiveSourceRecord | undefined {
		if (record.id < 0) return undefined;
		return preview.before.sources.find((item) => item.id === record.id);
	}

	function recordStateSummary(record: ArchiveSourceRecord): string {
		const parts = [roleLabel(record.role), statusLabel(record.status)];
		if (record.is_primary) parts.push('主来源');
		if (record.stale_revision) parts.push('文件版本已变更');
		return parts.join(' · ');
	}
</script>

<div class="preview-card" role="region" aria-label="来源变更预览">
	<div class="preview-head">
		<strong>变更预览：{label}</strong>
		<span class="badge-inline warn">只读预览 · 未写入</span>
	</div>
	<p
		class="muted-sm tight tabular"
		title="image_revision={preview.image_revision} · source_version {preview.before.source_version} → {preview.after.source_version}"
	>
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
				{@const beforeRec = beforeRecordFor(afterRec)}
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
		<button type="button" class="btn primary" disabled={busy} onclick={onconfirm}>
			{busy ? '正在写入…' : '确认写入'}
		</button>
		<button type="button" class="btn" disabled={busy} onclick={oncancel}>
			取消预览
		</button>
	</div>
</div>

<style>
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

	.label {
		color: var(--muted);
		font-size: var(--fs-xs);
		font-weight: 600;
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

	.mono {
		font-family: ui-monospace, 'SF Mono', Menlo, Consolas, monospace;
		font-size: 0.8rem;
	}

	@media (max-width: 599px) {
		.diff-grid {
			grid-template-columns: minmax(0, 1fr);
			gap: 0.2rem;
		}
	}
</style>
