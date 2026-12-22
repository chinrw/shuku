<script lang="ts">
	import { untrack } from 'svelte';
	import {
		ApiError,
		deleteArchive,
		updateEditionGroup,
		type EditionGroupDetail,
		type EditionMember
	} from '#lib/api.ts';
	import {
		formatEditionMeta,
		memberDisplayLabel,
		postDeleteSelection,
		type EditionMutationEvent
	} from '#lib/editions.ts';
	import { effectiveProgress } from '#lib/finished.svelte.ts';
	import { bytes } from '#lib/format.ts';
	import { clearLibraryCache } from '#lib/libraryCache.ts';

	type Mode = 'drawer' | 'detail' | 'reader';

	let {
		editions,
		currentId,
		mode = 'drawer',
		onselect,
		onmutated
	}: {
		editions: EditionGroupDetail;
		currentId: number;
		mode?: Mode;
		onselect?: (member: EditionMember, event: MouseEvent) => void;
		onmutated?: (event: EditionMutationEvent) => void | Promise<void>;
	} = $props();

	let managing = $state(false);
	let busy = $state(false);
	let confirmDeleteId = $state<number | null>(null);
	let deleteUnderstood = $state(false);
	let actionError = $state('');
	let errorMemberId = $state<number | null>(null);

	let lastGroupId = untrack(() => editions.group_id);
	$effect(() => {
		const groupId = editions.group_id;
		const memberIds = new Set(editions.members.map((member) => member.id));
		untrack(() => {
			if (groupId !== lastGroupId) {
				lastGroupId = groupId;
				managing = false;
				confirmDeleteId = null;
				deleteUnderstood = false;
				actionError = '';
				errorMemberId = null;
			} else if (confirmDeleteId !== null && !memberIds.has(confirmDeleteId)) {
				confirmDeleteId = null;
				deleteUnderstood = false;
			}
		});
	});

	function toggleManaging() {
		if (busy) return;
		managing = !managing;
		if (!managing) {
			confirmDeleteId = null;
			deleteUnderstood = false;
		}
		actionError = '';
		errorMemberId = null;
	}

	function toggleDeleteConfirm(memberId: number) {
		if (busy) return;
		actionError = '';
		errorMemberId = null;
		if (confirmDeleteId === memberId) {
			confirmDeleteId = null;
			deleteUnderstood = false;
		} else {
			confirmDeleteId = memberId;
			deleteUnderstood = false;
		}
	}

	function cancelDeleteConfirm() {
		if (busy) return;
		confirmDeleteId = null;
		deleteUnderstood = false;
		actionError = '';
		errorMemberId = null;
	}

	async function setPrimary(member: EditionMember) {
		if (busy || member.is_primary) return;
		const groupId = editions.group_id;
		const notify = onmutated;
		busy = true;
		actionError = '';
		errorMemberId = null;
		let updated = false;
		try {
			const result = await updateEditionGroup(fetch, groupId, { primary_id: member.id });
			updated = true;
			clearLibraryCache();
			await notify?.({ kind: 'primary', group: result.group, dissolved: result.dissolved });
		} catch (cause) {
			const message = cause instanceof ApiError ? cause.message : '网络错误';
			actionError = updated ? `已设为默认主版，但刷新失败：${message}` : `未能设为默认主版：${message}`;
		} finally {
			busy = false;
		}
	}

	async function detachMember(member: EditionMember) {
		if (busy) return;
		const groupId = editions.group_id;
		const notify = onmutated;
		busy = true;
		actionError = '';
		errorMemberId = null;
		confirmDeleteId = null;
		deleteUnderstood = false;
		let detached = false;
		try {
			const result = await updateEditionGroup(fetch, groupId, { remove_archive_ids: [member.id] });
			detached = true;
			clearLibraryCache();
			await notify?.({
				kind: 'detached',
				removedId: member.id,
				group: result.group,
				dissolved: result.dissolved
			});
		} catch (cause) {
			const message = cause instanceof ApiError ? cause.message : '网络错误';
			actionError = detached ? `已移出版本组，但刷新失败：${message}` : `未能移出版本组：${message}`;
		} finally {
			busy = false;
		}
	}

	async function confirmDelete(member: EditionMember) {
		if (busy || !member.deletable || !deleteUnderstood) return;
		const snapshot = editions;
		const activeId = currentId;
		const notify = onmutated;
		busy = true;
		actionError = '';
		errorMemberId = null;
		let deleted = false;
		try {
			await deleteArchive(member.id, { file: true });
			deleted = true;
			confirmDeleteId = null;
			deleteUnderstood = false;
			clearLibraryCache();
			const selection = postDeleteSelection(snapshot, activeId, member.id);
			await notify?.({
				kind: 'deleted',
				deletedId: member.id,
				nextId: selection.nextId,
				dissolved: selection.dissolved,
				deletedCurrent: selection.deletedCurrent
			});
		} catch (cause) {
			if (deleted) {
				actionError = `原文件已删除，但列表刷新失败：${cause instanceof Error ? cause.message : '网络错误'}`;
			} else if (cause instanceof ApiError) {
				actionError = `没有删除：${cause.message}`;
				if (cause.status === 409) errorMemberId = member.id;
			} else {
				actionError = '没有删除：网络错误';
			}
		} finally {
			busy = false;
		}
	}
</script>

{#if editions.members.length >= 2}
	<section class="editions-box" class:compact={mode === 'reader'} aria-label="版本切换">
		<div class="editions-head">
			<h3>版本（{editions.members.length}）</h3>
			{#if mode !== 'reader'}
				<button
					type="button"
					class="btn-reset manage-toggle"
					aria-expanded={managing}
					disabled={busy}
					onclick={toggleManaging}
				>
					{managing ? '收起管理' : '管理版本组'}
				</button>
			{/if}
		</div>

		{#if actionError}
			<p class="error tight feedback wrap-any" role="alert">
				{actionError}
				{#if errorMemberId !== null && mode === 'drawer'}
					<a class="detail-fallback" href="/a/{errorMemberId}">前往详情页处理</a>
				{/if}
			</p>
		{/if}

		<ul class="edition-list">
			{#each editions.members as member (member.id)}
				{@const isCurrent = member.id === currentId}
				{@const progress = effectiveProgress(member.id, member.progress, member.page_count)}
				{@const label = memberDisplayLabel(member)}
				{@const showSubTitle = member.title.trim() !== '' && member.title.trim() !== label}
				{@const meta = formatEditionMeta(member, progress)}
				<li class="edition-card" class:current={isCurrent}>
					<div class="edition-row">
						{#if mode === 'drawer'}
							<button
								type="button"
								class="btn-reset edition-select"
								aria-current={isCurrent ? 'true' : undefined}
								onclick={(event) => onselect?.(member, event)}
							>
								<img
									class="edition-thumb"
									src={member.missing ? '/missing-cover.webp' : member.cover_url}
									alt=""
									loading="lazy"
								/>
								<span class="edition-body">
									<span class="edition-title-row">
										<span class="edition-label trunc">{label}</span>
										{#if member.is_primary}<span class="pill primary">主版</span>{/if}
										{#if isCurrent}<span class="pill current">当前</span>{/if}
									</span>
									{#if showSubTitle}
										<span class="edition-sub trunc" title={member.title}>{member.title}</span>
									{/if}
									<span class="edition-meta tabular">{meta}</span>
								</span>
							</button>
						{:else if mode === 'detail'}
							<a
								class="edition-select"
								href="/a/{member.id}"
								aria-current={isCurrent ? 'page' : undefined}
								onclick={(event) => onselect?.(member, event)}
							>
								<img
									class="edition-thumb"
									src={member.missing ? '/missing-cover.webp' : member.cover_url}
									alt=""
									loading="lazy"
								/>
								<span class="edition-body">
									<span class="edition-title-row">
										<span class="edition-label trunc">{label}</span>
										{#if member.is_primary}<span class="pill primary">主版</span>{/if}
										{#if isCurrent}<span class="pill current">当前</span>{/if}
									</span>
									{#if showSubTitle}
										<span class="edition-sub trunc" title={member.title}>{member.title}</span>
									{/if}
									<span class="edition-meta tabular">{meta}</span>
								</span>
							</a>
						{:else if member.missing}
							<div class="edition-select disabled" aria-disabled="true">
								<img class="edition-thumb" src="/missing-cover.webp" alt="" loading="lazy" />
								<span class="edition-body">
									<span class="edition-title-row">
										<span class="edition-label trunc">{label}</span>
										{#if member.is_primary}<span class="pill primary">主版</span>{/if}
										{#if isCurrent}<span class="pill current">当前</span>{/if}
									</span>
									<span class="edition-meta tabular">{meta}</span>
								</span>
							</div>
						{:else}
							<a
								class="edition-select"
								data-sveltekit-preload-data="off"
								href="/a/{member.id}/read"
								aria-current={isCurrent ? 'page' : undefined}
								onclick={(event) => onselect?.(member, event)}
							>
								<img class="edition-thumb" src={member.cover_url} alt="" loading="lazy" />
								<span class="edition-body">
									<span class="edition-title-row">
										<span class="edition-label trunc">{label}</span>
										{#if member.is_primary}<span class="pill primary">主版</span>{/if}
										{#if isCurrent}<span class="pill current">当前</span>{/if}
									</span>
									{#if showSubTitle}
										<span class="edition-sub trunc" title={member.title}>{member.title}</span>
									{/if}
									<span class="edition-meta tabular">{meta}</span>
								</span>
							</a>
						{/if}

						{#if mode !== 'reader'}
							{#if !member.missing}
								<a
									class="edition-read"
									data-sveltekit-preload-data="off"
									href="/a/{member.id}/read"
									aria-label="阅读 {label}"
								>
									阅读
								</a>
							{:else}
								<span class="edition-missing">缺失</span>
							{/if}
						{/if}
					</div>

					{#if mode !== 'reader' && managing}
						<div class="edition-manage">
							<div class="manage-actions">
								{#if !member.is_primary}
									<button
										type="button"
										class="btn xs"
										disabled={busy}
										onclick={() => setPrimary(member)}
									>
										设为默认主版
									</button>
								{/if}
								<button
									type="button"
									class="btn xs"
									disabled={busy}
									onclick={() => detachMember(member)}
								>
									移出版本组
								</button>
								{#if member.deletable}
									<button
										type="button"
										class="btn xs danger"
										disabled={busy}
										aria-expanded={confirmDeleteId === member.id}
										onclick={() => toggleDeleteConfirm(member.id)}
									>
										删除原文件…
									</button>
								{:else}
									<span class="readonly-note">书库只读</span>
								{/if}
							</div>

							{#if confirmDeleteId === member.id && member.deletable}
								<div class="delete-confirm" role="region" aria-label="确认删除 {label}">
									<p class="confirm-text tight">
										确认删除磁盘原文件（{bytes(member.file_size)}）？阅读进度、分类和标签会一起删除，不能恢复。
									</p>
									<label class="confirm-check">
										<input type="checkbox" bind:checked={deleteUnderstood} disabled={busy} />
										<span>我确认永久删除这个版本</span>
									</label>
									<div class="confirm-buttons">
										<button
											type="button"
											class="btn xs fill-danger"
											disabled={!deleteUnderstood || busy}
											onclick={() => confirmDelete(member)}
										>
											{busy ? '正在删除…' : '确认删除'}
										</button>
										<button
											type="button"
											class="btn xs"
											disabled={busy}
											onclick={cancelDeleteConfirm}
										>
											取消
										</button>
									</div>
								</div>
							{/if}
						</div>
					{/if}
				</li>
			{/each}
		</ul>
	</section>
{/if}

<style>
	.editions-box {
		display: grid;
		gap: 0.6rem;
		min-width: 0;
	}

	.editions-head {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: space-between;
		gap: 0.4rem 0.75rem;
		min-width: 0;
	}

	h3 {
		margin: 0;
		font-size: 0.85rem;
		font-weight: 600;
	}

	.manage-toggle {
		min-height: 1.9rem;
		padding: 0.15rem 0.45rem;
		border: 1px solid var(--border);
		border-radius: 5px;
		background: var(--surface);
		color: var(--muted);
		font-size: 0.78rem;
		white-space: nowrap;
	}

	@media (hover: hover) {
		.manage-toggle:hover:not(:disabled) {
			border-color: var(--chip-border);
			color: var(--link);
		}
	}

	.manage-toggle[aria-expanded='true'] {
		border-color: var(--accent);
		color: var(--link);
	}

	.feedback {
		font-size: 0.82rem;
		line-height: 1.45;
	}

	.detail-fallback {
		margin-left: 0.4rem;
		color: var(--link);
	}

	.edition-list {
		display: grid;
		gap: 0.45rem;
		margin: 0;
		padding: 0;
		list-style: none;
		min-width: 0;
	}

	.edition-card {
		display: grid;
		gap: 0.45rem;
		min-width: 0;
		padding: 0.45rem 0.55rem;
		border: 1px solid var(--border);
		border-radius: 8px;
		background: var(--surface);
	}

	.edition-card.current {
		border-color: var(--accent);
		background: color-mix(in srgb, var(--accent) 10%, var(--surface));
	}

	.edition-row {
		display: flex;
		align-items: center;
		gap: 0.5rem;
		min-width: 0;
	}

	.edition-select {
		display: flex;
		flex: 1;
		align-items: center;
		gap: 0.55rem;
		min-width: 0;
		text-align: left;
		text-decoration: none;
		color: inherit;
	}

	.edition-select.disabled {
		opacity: 0.65;
		cursor: default;
	}

	.edition-thumb {
		flex: none;
		width: 34px;
		aspect-ratio: 5 / 7;
		border-radius: 4px;
		object-fit: cover;
		object-position: center top;
		background: var(--chip);
	}

	.compact .edition-thumb {
		width: 28px;
	}

	.edition-body {
		display: flex;
		flex: 1;
		flex-direction: column;
		gap: 0.15rem;
		min-width: 0;
	}

	.edition-title-row {
		display: flex;
		align-items: center;
		gap: 0.35rem;
		min-width: 0;
	}

	.edition-label {
		min-width: 0;
		font-size: 0.85rem;
		font-weight: 600;
		line-height: 1.3;
	}

	.edition-select:not(.disabled):hover .edition-label {
		color: var(--link);
	}

	.edition-sub {
		color: var(--muted);
		font-size: 0.74rem;
		line-height: 1.3;
	}

	.edition-meta {
		color: var(--muted);
		font-size: 0.74rem;
		line-height: 1.3;
		overflow-wrap: anywhere;
	}

	.pill {
		flex: none;
		padding: 0.05rem 0.35rem;
		border-radius: 4px;
		font-size: 0.68rem;
		line-height: 1.35;
		white-space: nowrap;
	}

	.pill.primary {
		background: var(--accent);
		color: var(--on-accent);
		font-weight: 600;
	}

	.pill.current {
		border: 1px solid var(--chip-border);
		background: var(--chip);
		color: var(--fg);
	}

	.edition-read {
		flex: none;
		display: inline-flex;
		align-items: center;
		justify-content: center;
		min-height: 2rem;
		padding: 0.25rem 0.6rem;
		border: 1px solid var(--border);
		border-radius: 6px;
		background: var(--sunken);
		color: var(--fg);
		font-size: 0.8rem;
		font-weight: 500;
		text-decoration: none;
		white-space: nowrap;
	}

	@media (hover: hover) {
		.edition-read:hover {
			border-color: var(--accent);
			color: var(--link);
		}
	}

	.edition-missing {
		flex: none;
		color: var(--faint);
		font-size: 0.76rem;
		white-space: nowrap;
	}

	.edition-manage {
		display: grid;
		gap: 0.45rem;
		padding-top: 0.45rem;
		border-top: 1px solid var(--border);
		min-width: 0;
	}

	.manage-actions {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.4rem;
		min-width: 0;
	}

	.manage-actions .btn.xs {
		min-height: 2rem;
		padding: 0.25rem 0.55rem;
		font-size: 0.78rem;
		white-space: nowrap;
	}

	.readonly-note {
		color: var(--muted);
		font-size: 0.76rem;
		padding: 0.2rem 0.35rem;
	}

	.delete-confirm {
		display: grid;
		gap: 0.45rem;
		padding: 0.55rem 0.65rem;
		border: 1px solid var(--danger);
		border-radius: 6px;
		background: var(--sunken);
		min-width: 0;
	}

	.confirm-text {
		font-size: 0.8rem;
		line-height: 1.5;
		color: var(--fg);
		overflow-wrap: anywhere;
	}

	.confirm-check {
		display: flex;
		align-items: center;
		gap: 0.45rem;
		font-size: 0.8rem;
		cursor: pointer;
	}

	.confirm-buttons {
		display: flex;
		flex-wrap: wrap;
		gap: 0.4rem;
	}

	.confirm-buttons .btn.xs {
		min-height: 2rem;
		padding: 0.25rem 0.6rem;
		font-size: 0.78rem;
	}

	.fill-danger {
		border-color: var(--danger);
		background: var(--danger);
		color: var(--on-accent);
	}

	.compact {
		gap: 0.45rem;
		margin-bottom: 0.75rem;
	}

	.compact .edition-card {
		padding: 0.38rem 0.5rem;
	}

	@media (pointer: coarse) {
		.manage-toggle,
		.edition-read,
		.manage-actions .btn.xs,
		.confirm-buttons .btn.xs {
			min-height: 2.25rem;
		}
	}
</style>
